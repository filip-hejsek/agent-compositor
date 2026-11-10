# Decisions

Decisions already made, with their reasons, and rejected alternatives worth
remembering. Plans and open questions are in [TODO.md](TODO.md), known bugs in
[BUGS.md](BUGS.md).

## Overall

- Built for agents only. Anything a human-facing desktop needs but an agent doesn't
  (real displays, hardware input, window decorations, a window manager) is left out.
- The code started as a copy of Smithay's `smallvil` example, stripped down: no winit
  backend, no input handling, no stacking window manager.
- The compositor (`Tessera`) is a library with a small API: `command()`,
  `take_events()`, `window_info()`, `screenshot()` and `refresh()`. Drivers (the MCP
  server, `examples/stdin.rs`) are built only on that API.

## Compositor

- A single virtual output, 1280×720. The size is arbitrary.
- No window manager: each toplevel is laid out on its own at the output's top-left
  corner, together with its subsurfaces and popups. Windows don't overlap, stack or
  move. Apps should still behave as they would on a regular desktop compositor.
- Popups are kept inside the output, treating each window's geometry as if its
  top-left corner were at the output's top-left corner. So a popup is never to the
  left of or above its window's geometry.
- Window IDs are assigned by the compositor (`u64`, starting at 1) and never reused.
- `WindowCreated` is reported at the window's first commit, not when the toplevel is
  created, so that its title and app ID are already known. Windows that never commit
  are never announced, and neither is their destruction.

## Rendering and screenshots

- Software rendering with Pixman, so no GPU is needed. The renderer is created on
  the first screenshot. `render_window()` works with any Smithay renderer.
- A screenshot covers the window geometry (so it leaves out client-side shadows),
  extended right and down to fit open popups, and clipped to the output.
- Screenshots are unpremultiplied RGBA, encoded as PNG with the `png` crate.

## MCP server

- stdio transport only, because it was the simplest to start with. HTTP is an open
  question in TODO.md.
- The compositor runs on calloop (as Smithay expects) on the main thread, and the
  MCP server (`rmcp`, which is async) on a current-thread tokio runtime on a second
  thread. Tool calls are sent to the compositor as closures over a calloop channel,
  and results come back over a tokio oneshot channel.
- The compositor stops when the MCP client disconnects (the job channel closes).
- `screenshot` returns the PNG inline as base64 image content, rather than saving it
  to a path: the agent sees the image directly, without a separate file read, and
  the client doesn't need to share a filesystem with the compositor.
- PNG encoding runs in `spawn_blocking`, because it is slow for big windows.
- Failures the agent can act on (a program that can't be started, a missing window,
  a window with no content yet) are tool errors (`isError: true`), not protocol
  errors.

## Apps

- Started apps get `WAYLAND_DISPLAY` pointing at the compositor. Their stdin is
  `/dev/null` and their stdout goes to the compositor's stderr, because the
  compositor's stdin and stdout belong to the driver (the MCP connection).
- A thread per app waits for it to exit, so it doesn't linger as a zombie.

## stdin driver

- Kept as `examples/stdin.rs` for debugging, once the MCP server became the main
  binary.
- stdin is read on a separate thread, because that works for any kind of stdin (a
  pipe, a terminal, a regular file), unlike polling it.
