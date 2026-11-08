# agent-compositor

A Wayland compositor for AI agents. It runs graphical applications with no physical
screen or input devices, and is meant to let an agent see and drive them through an
embedded [MCP](https://modelcontextprotocol.io) server.

It is built for agents only. Anything a human-facing desktop needs but an agent
doesn't (real displays, hardware input, window decorations, a window manager) is left
out.

> **Status:** early development. The compositor runs apps and takes screenshots,
> driven by commands on stdin. The MCP server and input don't exist yet.

## Design

- **Headless.** There is a single virtual output (1280×720), with no real screen
  behind it.
- **No window manager.** Each toplevel window is laid out on its own, together with
  its subsurfaces and popups. Windows don't overlap, stack or move.
- **Normal from the app's point of view.** Apps should behave as they would on a
  regular desktop compositor, including popups such as menus and tooltips.
- **Software rendering.** Windows are rendered on the CPU with Pixman, so no GPU is
  needed, and saved as PNG images.
- **Embedded MCP server** (planned), through which an agent launches apps, looks at
  their windows and sends input.

The compositor part is called **Tessera**, after the small tiles of a mosaic: each
window is a separate piece.

## Building

Requires Rust 1.90 or newer, `libxkbcommon` and `libpixman`.

```sh
cargo build --release
```

## Running

The compositor is a library; the `agent-compositor` binary is a simple driver that
reads commands from stdin, one per line, and writes replies and events to stdout, one
per line. It exits when stdin is closed.

| Command | Effect |
| --- | --- |
| `start <program> [args...]` | Starts a program in the compositor. Arguments are split on whitespace (no quoting). |
| `screenshot <window-id> <path>` | Saves a PNG of the window, including its popups. |

Example session (`>` marks input):

```
ready display="wayland-1"
> start weston-terminal
started pid=4242
window-created id=1 pid=4242 app_id="org.freedesktop.weston.wayland-terminal" title="Terminal"
> screenshot 1 term.png
screenshot id=1 width=724 height=422 path="term.png"
window-title id=1 title="..."
window-destroyed id=1
exited pid=4242 code=0
```

Errors are reported as `error <message>`. Strings are quoted and escaped like Rust
string literals.

`XDG_RUNTIME_DIR` must be set, because the Wayland socket is created there.
Programs started by the compositor get `WAYLAND_DISPLAY` pointing at it. Their stdin
is `/dev/null` and their stdout goes to the compositor's stderr.

Logs go to stderr. Set `RUST_LOG` (for example `RUST_LOG=debug`) to control them.

## Acknowledgements

Built with [Smithay](https://github.com/Smithay/smithay). The code started as a copy of
Smithay's `smallvil` example compositor.

## License

[MIT](LICENSE). Code derived from `smallvil` keeps Smithay's copyright notice, which is
included in the same file.
