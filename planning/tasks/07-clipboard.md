# 07 Clipboard

## Goal

Tools to read and write the clipboard, so the agent can move text in and out of apps
without typing it or reading it from pixels.

- `get_clipboard`: returns the clipboard's text. `read_only_hint = true`.
- `set_clipboard` (`text`): puts text on the clipboard. Apps paste it with their usual
  shortcut (the agent sends `key ctrl+v`).

## Background

- One seat, so one clipboard shared by all windows; say so in the descriptions.
- `src/handlers/mod.rs` already sets up the data device: `SelectionHandler` with
  `SelectionUserData = ()`, and `focus_changed` calls `set_data_device_focus`, so
  the client with keyboard focus receives the current selection. Clients only see
  the clipboard while focused, which the input tools already ensure.
- Smithay API (`smithay::wayland::selection::data_device`):
  - `set_data_device_selection(dh, seat, mime_types, user_data)`: the compositor
    owns the selection. When a client pastes, `SelectionHandler::send_selection(ty,
    mime_type, fd, seat, user_data)` is called; write the data to `fd`.
  - `request_data_device_client_selection(seat, mime_type, fd)`: asks the client
    that owns the selection to write it to `fd`.
  - `current_data_device_selection_userdata(seat)`: the user data if the compositor
    owns the selection.
  - `SelectionHandler::new_selection(ty, source, seat)`: a client set (or cleared)
    the selection; `source` lists its MIME types.

## Design

- `SelectionUserData` becomes the clipboard bytes, e.g. `Arc<[u8]>`.
- `set_clipboard`: offer `text/plain;charset=utf-8`, `text/plain`, `UTF8_STRING`,
  `TEXT`, `STRING` (X11-style names matter for Xwayland and some toolkits).
  In `send_selection`, write on a separate thread (or a calloop source): the
  client reads at its own pace and a big text would block the compositor thread.
  Set the fd to blocking for the writer thread; ignore `EPIPE`.
- `get_clipboard`:
  - Compositor-owned: return the stored text.
  - Client-owned: pick a text MIME type from the source's list (remember it in
    `new_selection`), create a pipe, call `request_data_device_client_selection`
    with the write end on the compositor thread, drop the write end, and read the
    read end in `spawn_blocking` until EOF, with a timeout (2 s) and a size limit
    (say 1 MiB; report truncation). The client only writes after the request is
    flushed, which happens after the job (the event loop flushes after every
    iteration), so never read on the compositor thread.
  - Empty clipboard or no text type: a tool error saying so.
  - Invalid UTF-8: decode lossily and say so.
- Library API in `Tessera`, e.g. `set_clipboard(&mut self, text: &str)` and
  `request_clipboard(&mut self) -> Result<OwnedFd /* read end */, ClipboardError>`.
- Only the regular clipboard. The primary selection (select to copy, middle click to
  paste) needs `zwp_primary_selection`; leave it in TODO.md as a follow-up.

## Testing

- GTK entry: type text, `ctrl+a`, `ctrl+c`, then `get_clipboard` returns it.
- `set_clipboard`, click the Chromium entry, `ctrl+v`: the title shows the text.
- Copy in GTK, paste in Chromium (two apps, one clipboard).
- A large text (100 kB) both ways, to check nothing blocks.
- Add to `smoke_test.py`.

## Done when

- Both tools work, are in README.md, and DECISIONS.md records the single shared
  clipboard and the limits.
