//! The clipboard and the primary selection: one of each per seat, so shared by all
//! windows.
//!
//! [`Tessera::set_clipboard`] puts text on one, owned by the compositor, and
//! [`Tessera::request_clipboard`] asks for its text, whoever owns it. Data goes
//! through pipes, written and read on other threads, so a client that reads or
//! writes slowly doesn't block the compositor.

use std::{
    fmt,
    fs::File,
    io::{self, Read, Write},
    os::fd::OwnedFd,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use smithay::{
    reexports::rustix::{
        event::{PollFd, PollFlags, Timespec, poll},
        fs::{OFlags, fcntl_getfl, fcntl_setfl},
        io::Errno,
        pipe::{PipeFlags, pipe_with},
    },
    wayland::selection::{
        SelectionSource, SelectionTarget,
        data_device::{
            self, current_data_device_selection_userdata, request_data_device_client_selection,
            set_data_device_selection,
        },
        primary_selection::{
            self, current_primary_selection_userdata, request_primary_client_selection,
            set_primary_selection,
        },
    },
};

use crate::Tessera;

/// The MIME types of text, best first. The compositor offers all of them; the
/// X11-style names matter for Xwayland and some toolkits.
const TEXT_TYPES: [&str; 5] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "TEXT",
    "STRING",
];

/// Which selection: the clipboard (copy with ctrl+c, paste with ctrl+v) or the
/// primary selection (select text to copy it, middle click to paste).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Selection {
    #[default]
    Clipboard,
    Primary,
}

impl fmt::Display for Selection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Clipboard => "the clipboard",
            Self::Primary => "the primary selection",
        })
    }
}

impl From<SelectionTarget> for Selection {
    fn from(target: SelectionTarget) -> Self {
        match target {
            SelectionTarget::Clipboard => Self::Clipboard,
            SelectionTarget::Primary => Self::Primary,
        }
    }
}

/// Why a selection's text can't be read.
#[derive(Debug)]
pub enum ClipboardError {
    /// Nothing is on the selection.
    Empty(Selection),
    /// What is on the selection isn't text. Holds the MIME types it is offered as.
    NotText(Selection, Vec<String>),
    /// The app that owns the selection didn't send it in time.
    Timeout,
    Io(io::Error),
}

impl fmt::Display for ClipboardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty(selection) => write!(f, "{selection} is empty"),
            Self::NotText(selection, types) => write!(
                f,
                "{selection} holds no text, only these types: {}",
                types.join(", ")
            ),
            Self::Timeout => write!(f, "the app that owns it didn't send its text in time"),
            Self::Io(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for ClipboardError {}

impl From<io::Error> for ClipboardError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Text read from a selection by [`read_clipboard`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardText {
    pub text: String,
    /// Whether the selection held more than the limit, so `text` is only its start.
    pub truncated: bool,
    /// Whether the data wasn't valid UTF-8, so invalid parts were replaced with
    /// U+FFFD.
    pub lossy: bool,
}

/// The selections' state in [`Tessera`].
#[derive(Debug, Default)]
pub(crate) struct Clipboard {
    /// The MIME types of the selection a client set last, for the clipboard and the
    /// primary selection. Only meaningful while a client owns that selection.
    client_types: [Vec<String>; 2],
}

impl Clipboard {
    fn client_types(&mut self, selection: Selection) -> &mut Vec<String> {
        &mut self.client_types[selection as usize]
    }
}

impl Tessera {
    /// Puts text on a selection, owned by the compositor, offered as the usual MIME
    /// types of text. Apps paste it as they would any other.
    pub fn set_clipboard(&mut self, selection: Selection, text: &str) {
        self.clipboard.client_types(selection).clear();
        let data: Arc<[u8]> = Arc::from(text.as_bytes());
        let types = TEXT_TYPES.iter().map(|&ty| ty.to_owned()).collect();
        let dh = &self.display_handle;
        match selection {
            Selection::Clipboard => set_data_device_selection(dh, &self.seat, types, data),
            Selection::Primary => set_primary_selection(dh, &self.seat, types, data),
        }
    }

    /// Asks for a selection's text, and returns the read end of a pipe that receives
    /// it. Read it with [`read_clipboard`], on another thread: if a client owns the
    /// selection, it only writes once the compositor has flushed the request to it,
    /// after this event loop iteration.
    pub fn request_clipboard(&mut self, selection: Selection) -> Result<OwnedFd, ClipboardError> {
        let (read, write) = pipe_with(PipeFlags::CLOEXEC).map_err(io::Error::from)?;
        let data = match selection {
            Selection::Clipboard => {
                current_data_device_selection_userdata(&self.seat).map(|data| data.clone())
            }
            Selection::Primary => {
                current_primary_selection_userdata(&self.seat).map(|data| data.clone())
            }
        };
        if let Some(data) = data {
            write_in_background(write, data);
            return Ok(read);
        }
        let types = self.clipboard.client_types(selection);
        if types.is_empty() {
            return Err(ClipboardError::Empty(selection));
        }
        let ty = best_text_type(types)
            .ok_or_else(|| ClipboardError::NotText(selection, types.clone()))?
            .to_owned();
        let requested = match selection {
            Selection::Clipboard => request_data_device_client_selection(&self.seat, ty, write)
                .map_err(|err| match err {
                    data_device::SelectionRequestError::NoSelection => None,
                    err => Some(io::Error::other(err)),
                }),
            Selection::Primary => {
                request_primary_client_selection(&self.seat, ty, write).map_err(|err| match err {
                    primary_selection::SelectionRequestError::NoSelection => None,
                    err => Some(io::Error::other(err)),
                })
            }
        };
        match requested {
            Ok(()) => Ok(read),
            Err(None) => Err(ClipboardError::Empty(selection)),
            Err(Some(err)) => Err(ClipboardError::Io(err)),
        }
    }

    /// A client set or cleared a selection.
    pub(crate) fn client_selection(
        &mut self,
        selection: Selection,
        source: Option<SelectionSource>,
    ) {
        let types = source.map(|s| s.mime_types()).unwrap_or_default();
        tracing::debug!(?selection, ?types, "selection set by a client");
        *self.clipboard.client_types(selection) = types;
    }

    /// A client pastes a selection the compositor owns.
    pub(crate) fn send_clipboard(
        &mut self,
        selection: Selection,
        mime_type: &str,
        fd: OwnedFd,
        data: &Arc<[u8]>,
    ) {
        tracing::debug!(?selection, mime_type, len = data.len(), "selection pasted");
        write_in_background(fd, data.clone());
    }
}

/// The best text type among a selection's MIME types, as spelled there.
fn best_text_type(types: &[String]) -> Option<&str> {
    let normalize = |ty: &str| ty.to_ascii_lowercase().replace(' ', "");
    TEXT_TYPES.iter().find_map(|&wanted| {
        let wanted = normalize(wanted);
        types
            .iter()
            .find(|ty| normalize(ty) == wanted)
            .map(String::as_str)
    })
}

/// Writes data to a pipe on a new thread, until done or the reader closes it. A
/// closed pipe is an `EPIPE` error rather than a fatal `SIGPIPE`, since Rust programs
/// ignore `SIGPIPE`.
fn write_in_background(fd: OwnedFd, data: Arc<[u8]>) {
    let write = move || -> io::Result<()> {
        // The client's pipe may be non-blocking; this thread can wait
        let flags = fcntl_getfl(&fd)?;
        fcntl_setfl(&fd, flags - OFlags::NONBLOCK)?;
        File::from(fd).write_all(&data)
    };
    let spawned = thread::Builder::new()
        .name("clipboard".into())
        .spawn(move || match write() {
            Ok(()) => {}
            // The reader stopped reading, which is its right
            Err(err) if err.kind() == io::ErrorKind::BrokenPipe => {}
            Err(err) => tracing::warn!("cannot write a selection: {err}"),
        });
    if let Err(err) = spawned {
        tracing::warn!("cannot start a thread to write a selection: {err}");
    }
}

/// Reads text from the pipe [`Tessera::request_clipboard`] returned, until the writer
/// closes it, at most `limit` bytes, waiting at most `timeout` in all. Blocks, so
/// call it off the compositor thread.
pub fn read_clipboard(
    fd: OwnedFd,
    limit: usize,
    timeout: Duration,
) -> Result<ClipboardText, ClipboardError> {
    let deadline = Instant::now() + timeout;
    let mut data = Vec::new();
    let mut buffer = [0; 64 * 1024];
    let mut file = File::from(fd);
    let truncated = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let left = Timespec::try_from(left).map_err(io::Error::other)?;
        let mut fds = [PollFd::new(&file, PollFlags::IN)];
        match poll(&mut fds, Some(&left)) {
            Ok(0) => return Err(ClipboardError::Timeout),
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(err) => return Err(io::Error::from(err).into()),
        }
        let n = match file.read(&mut buffer) {
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err.into()),
        };
        if n == 0 {
            break false;
        }
        data.extend_from_slice(&buffer[..n]);
        if data.len() > limit {
            data.truncate(limit);
            break true;
        }
    };
    Ok(decode(data, truncated))
}

/// Decodes text as UTF-8. If it was truncated, a character cut off at the end is
/// dropped rather than replaced.
fn decode(mut data: Vec<u8>, truncated: bool) -> ClipboardText {
    if truncated
        && let Err(err) = std::str::from_utf8(&data)
        && err.error_len().is_none()
    {
        data.truncate(err.valid_up_to());
    }
    let (text, lossy) = match String::from_utf8(data) {
        Ok(text) => (text, false),
        Err(err) => (String::from_utf8_lossy(err.as_bytes()).into_owned(), true),
    };
    ClipboardText {
        text,
        truncated,
        lossy,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_types() {
        let types = |list: &[&str]| list.iter().map(|&t| t.to_owned()).collect::<Vec<_>>();
        let firefox = types(&["text/html", "text/plain;charset=utf-8", "text/plain"]);
        assert_eq!(best_text_type(&firefox), Some("text/plain;charset=utf-8"));
        let upper = types(&["TEXT", "text/plain; charset=UTF-8"]);
        assert_eq!(best_text_type(&upper), Some("text/plain; charset=UTF-8"));
        assert_eq!(best_text_type(&types(&["STRING", "TEXT"])), Some("TEXT"));
        assert_eq!(best_text_type(&types(&["image/png"])), None);
    }

    #[test]
    fn decoding() {
        let text = decode("héllo".into(), false);
        assert_eq!((text.text.as_str(), text.lossy), ("héllo", false));
        // Cut in the middle of "é"
        let text = decode("hé".as_bytes()[..2].to_vec(), true);
        assert_eq!((text.text.as_str(), text.lossy), ("h", false));
        let text = decode(b"a\xffb".to_vec(), false);
        assert_eq!((text.text.as_str(), text.lossy), ("a\u{fffd}b", true));
    }

    #[test]
    fn pipe_roundtrip() {
        let (read, write) = pipe_with(PipeFlags::CLOEXEC).unwrap();
        let data: Arc<[u8]> = vec![b'x'; 300_000].into();
        write_in_background(write, data);
        let text = read_clipboard(read, 200_000, Duration::from_secs(5)).unwrap();
        assert_eq!(text.text.len(), 200_000);
        assert!(text.truncated);

        let (read, _write) = pipe_with(PipeFlags::CLOEXEC).unwrap();
        let err = read_clipboard(read, 10, Duration::from_millis(50)).unwrap_err();
        assert!(matches!(err, ClipboardError::Timeout));
    }
}
