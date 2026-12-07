//! Capturing what started apps write to stdout and stderr.
//!
//! Each app's two streams are pipes, read by a thread each, which copies the bytes to
//! the compositor's stderr (its log) and keeps the text in the app's
//! [`OutputBuffer`], for [`crate::Tessera::app_output`].

use std::{
    collections::VecDeque,
    io::{self, PipeReader, Read, Write},
    sync::{Arc, Mutex},
    thread,
};

/// How much of an app's output is kept, in bytes: the newest.
pub const OUTPUT_LIMIT: usize = 1024 * 1024;

/// One of an app's output streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputStream {
    Stdout,
    Stderr,
}

/// A piece of an app's output, all from one stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputChunk {
    pub stream: OutputStream,
    /// Where it starts in the app's output: the bytes of both streams' text before
    /// it, in the order they arrived.
    pub offset: u64,
    pub text: String,
}

impl OutputChunk {
    fn end(&self) -> u64 {
        self.offset + self.text.len() as u64
    }
}

/// What an app has written, from [`crate::Tessera::app_output`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppOutput {
    /// In the order they arrived; consecutive chunks are from different streams.
    pub chunks: Vec<OutputChunk>,
    /// The offset just after the last byte written so far.
    pub end: u64,
    /// Whether both streams are closed: every process of the app has exited (or
    /// closed them), so nothing more will come.
    pub closed: bool,
}

impl AppOutput {
    /// Keeps only the last `lines` lines (a line ends with `\n`, or with the end of
    /// the output). Returns whether there were more.
    pub fn tail(&mut self, lines: usize) -> bool {
        if lines == 0 {
            let had = !self.chunks.is_empty();
            self.chunks.clear();
            return had;
        }
        // Counting newlines back from the end, after the last line's own
        let mut newlines = 0;
        let mut last = true;
        for index in (0..self.chunks.len()).rev() {
            let text = &self.chunks[index].text;
            let mut end = text.len();
            if last && text.ends_with('\n') {
                end -= 1;
            }
            last = last && text.is_empty();
            if let Some((at, _)) = text[..end].rmatch_indices('\n').nth(lines - 1 - newlines) {
                let chunk = &mut self.chunks[index];
                chunk.text.drain(..=at);
                chunk.offset += at as u64 + 1;
                self.chunks.drain(..index);
                self.chunks.retain(|chunk| !chunk.text.is_empty());
                return true;
            }
            newlines += text[..end].matches('\n').count();
        }
        false
    }
}

/// An app's output as it arrives, shared with the threads reading it.
#[derive(Debug, Default)]
pub(crate) struct OutputBuffer {
    chunks: VecDeque<OutputChunk>,
    end: u64,
    /// The bytes in `chunks`.
    kept: usize,
    /// How many of the two streams are still open.
    open: u8,
}

impl OutputBuffer {
    /// Adds text that arrived on a stream.
    fn push(&mut self, stream: OutputStream, text: &str) {
        if text.is_empty() {
            return;
        }
        match self.chunks.back_mut() {
            Some(last) if last.stream == stream => last.text.push_str(text),
            _ => self.chunks.push_back(OutputChunk {
                stream,
                offset: self.end,
                text: text.to_owned(),
            }),
        }
        self.end += text.len() as u64;
        self.kept += text.len();
        // Forget the oldest text, at a character boundary
        while self.kept > OUTPUT_LIMIT {
            let excess = self.kept - OUTPUT_LIMIT;
            let first = self.chunks.front_mut().expect("kept text is in chunks");
            let mut cut = excess.min(first.text.len());
            while !first.text.is_char_boundary(cut) {
                cut += 1;
            }
            if cut == first.text.len() {
                self.kept -= cut;
                self.chunks.pop_front();
                continue;
            }
            first.text.drain(..cut);
            first.offset += cut as u64;
            self.kept -= cut;
        }
    }

    /// The output from offset `since` on, or from the oldest text kept if that is
    /// later.
    pub(crate) fn read(&self, since: u64) -> AppOutput {
        let chunks = (self.chunks.iter())
            .filter(|chunk| chunk.end() > since)
            .map(|chunk| {
                let mut chunk = chunk.clone();
                if chunk.offset < since {
                    let mut cut = (since - chunk.offset) as usize;
                    while !chunk.text.is_char_boundary(cut) {
                        cut += 1;
                    }
                    chunk.text.drain(..cut);
                    chunk.offset += cut as u64;
                }
                chunk
            })
            .filter(|chunk| !chunk.text.is_empty())
            .collect();
        AppOutput {
            chunks,
            end: self.end,
            closed: self.open == 0,
        }
    }
}

/// Reads the two pipes of an app's output on threads of their own, until they close.
pub(crate) fn capture(stdout: PipeReader, stderr: PipeReader) -> Arc<Mutex<OutputBuffer>> {
    let buffer = Arc::new(Mutex::new(OutputBuffer {
        open: 2,
        ..OutputBuffer::default()
    }));
    for (stream, pipe) in [
        (OutputStream::Stdout, stdout),
        (OutputStream::Stderr, stderr),
    ] {
        let buffer = buffer.clone();
        let spawned = thread::Builder::new()
            .name("app output".into())
            .spawn(move || read_stream(stream, pipe, &buffer));
        if let Err(err) = spawned {
            // The pipe is dropped, so the app gets EPIPE when it writes
            tracing::warn!(%err, "cannot start a thread to read an app's output");
        }
    }
    buffer
}

fn read_stream(stream: OutputStream, mut pipe: PipeReader, buffer: &Mutex<OutputBuffer>) {
    let mut decoder = Utf8Decoder::default();
    let mut bytes = vec![0; 64 * 1024];
    loop {
        let read = match pipe.read(&mut bytes) {
            Ok(0) => break,
            Ok(read) => read,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                tracing::warn!(%err, "cannot read an app's output");
                break;
            }
        };
        // Into the log too, as it was before it was captured
        let _ = io::stderr().write_all(&bytes[..read]);
        let text = decoder.decode(&bytes[..read]);
        buffer.lock().unwrap().push(stream, &text);
    }
    let mut buffer = buffer.lock().unwrap();
    buffer.push(stream, &decoder.finish());
    buffer.open -= 1;
}

/// Decodes UTF-8 that arrives in pieces, which may split characters. Invalid bytes
/// become U+FFFD.
#[derive(Debug, Default)]
struct Utf8Decoder {
    /// The start of a character whose other bytes haven't arrived yet.
    pending: Vec<u8>,
}

impl Utf8Decoder {
    fn decode(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut text = String::new();
        let mut rest = &self.pending[..];
        loop {
            match std::str::from_utf8(rest) {
                Ok(valid) => {
                    text.push_str(valid);
                    rest = &[];
                    break;
                }
                Err(err) => {
                    let (valid, after) = rest.split_at(err.valid_up_to());
                    text.push_str(std::str::from_utf8(valid).expect("checked"));
                    match err.error_len() {
                        Some(len) => {
                            text.push(char::REPLACEMENT_CHARACTER);
                            rest = &after[len..];
                        }
                        // Cut off at the end; the rest may come next
                        None => {
                            rest = after;
                            break;
                        }
                    }
                }
            }
        }
        self.pending = rest.to_vec();
        text
    }

    /// What is left at the end: a character that was never finished.
    fn finish(&mut self) -> String {
        let pending = std::mem::take(&mut self.pending);
        String::from_utf8_lossy(&pending).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use OutputStream::{Stderr, Stdout};

    fn chunk(stream: OutputStream, offset: u64, text: &str) -> OutputChunk {
        OutputChunk {
            stream,
            offset,
            text: text.to_owned(),
        }
    }

    #[test]
    fn decodes_split_characters() {
        let mut decoder = Utf8Decoder::default();
        let bytes = "ř€".as_bytes();
        assert_eq!(decoder.decode(&bytes[..1]), "");
        assert_eq!(decoder.decode(&bytes[1..3]), "ř");
        assert_eq!(decoder.decode(&bytes[3..]), "€");
        assert_eq!(decoder.decode(b"a\xffb\xe2\x82"), "a\u{fffd}b");
        assert_eq!(decoder.finish(), "\u{fffd}");
        assert_eq!(decoder.finish(), "");
    }

    #[test]
    fn keeps_chunks_by_stream() {
        let mut buffer = OutputBuffer::default();
        buffer.push(Stdout, "a\n");
        buffer.push(Stdout, "b\n");
        buffer.push(Stderr, "error\n");
        buffer.push(Stdout, "c");
        let output = buffer.read(0);
        assert_eq!(
            output.chunks,
            [
                chunk(Stdout, 0, "a\nb\n"),
                chunk(Stderr, 4, "error\n"),
                chunk(Stdout, 10, "c")
            ]
        );
        assert_eq!(output.end, 11);
        assert!(output.closed);
        assert_eq!(
            buffer.read(6).chunks,
            [chunk(Stderr, 6, "ror\n"), chunk(Stdout, 10, "c")]
        );
        assert!(buffer.read(11).chunks.is_empty());
    }

    #[test]
    fn forgets_the_oldest() {
        const LIMIT: u64 = OUTPUT_LIMIT as u64;
        let mut buffer = OutputBuffer::default();
        buffer.push(Stdout, "ř");
        buffer.push(Stderr, &"x".repeat(OUTPUT_LIMIT - 2));
        assert_eq!(buffer.read(0).chunks.len(), 2);
        // One byte over: the whole character goes
        buffer.push(Stderr, "a");
        let output = buffer.read(0);
        assert_eq!(output.chunks.len(), 1);
        assert_eq!(output.chunks[0].offset, 2);
        assert_eq!(output.end, LIMIT + 1);
        assert_eq!(buffer.read(LIMIT).chunks, [chunk(Stderr, LIMIT, "a")]);
        // From within a character: from its end
        buffer.push(Stdout, "€");
        assert!(buffer.read(LIMIT + 2).chunks.is_empty());
        assert_eq!(
            buffer.read(LIMIT + 1).chunks,
            [chunk(Stdout, LIMIT + 1, "€")]
        );
        buffer.push(Stdout, &"y".repeat(OUTPUT_LIMIT));
        let output = buffer.read(0);
        assert_eq!(output.chunks.len(), 1);
        assert_eq!(output.chunks[0].offset, LIMIT + 4);
        assert_eq!(output.chunks[0].text.len(), OUTPUT_LIMIT);
        assert_eq!(output.end, 2 * LIMIT + 4);
    }

    #[test]
    fn tails() {
        let output = AppOutput {
            chunks: vec![
                chunk(Stdout, 0, "a\nb"),
                chunk(Stderr, 3, "c\n"),
                chunk(Stdout, 5, "d\ne\n"),
            ],
            end: 9,
            closed: false,
        };
        let tail = |lines| {
            let mut output = output.clone();
            let cut = output.tail(lines);
            (cut, output.chunks)
        };
        assert_eq!(tail(1), (true, vec![chunk(Stdout, 7, "e\n")]));
        assert_eq!(tail(2), (true, vec![chunk(Stdout, 5, "d\ne\n")]));
        assert_eq!(
            tail(3),
            (
                true,
                vec![
                    chunk(Stdout, 2, "b"),
                    chunk(Stderr, 3, "c\n"),
                    chunk(Stdout, 5, "d\ne\n")
                ]
            )
        );
        assert_eq!(tail(4), (false, output.chunks.clone()));
        assert_eq!(tail(0), (true, vec![]));
        // An unfinished last line counts
        let mut unfinished = AppOutput {
            chunks: vec![chunk(Stdout, 0, "a\nb")],
            ..AppOutput::default()
        };
        assert!(unfinished.tail(1));
        assert_eq!(unfinished.chunks, [chunk(Stdout, 2, "b")]);
    }
}
