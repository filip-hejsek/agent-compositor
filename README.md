# agent-compositor

A Wayland compositor for AI agents. It runs graphical applications with no physical
screen or input devices, and is meant to let an agent see and drive them through an
embedded [MCP](https://modelcontextprotocol.io) server.

It is built for agents only. Anything a human-facing desktop needs but an agent
doesn't (real displays, hardware input, window decorations, a window manager) is left
out.

> **Status:** early development. The compositor runs and accepts clients, but
> rendering and the MCP server don't exist yet.

## Design

- **Headless.** There is a single virtual output (1280×720), with no real screen
  behind it.
- **No window manager.** Each toplevel window is laid out on its own, together with
  its subsurfaces and popups. Windows don't overlap, stack or move.
- **Normal from the app's point of view.** Apps should behave as they would on a
  regular desktop compositor, including popups such as menus and tooltips.
- **Software rendering** (planned). Windows will be rendered on the CPU with Pixman,
  so no GPU is needed, and saved as PNG images.
- **Embedded MCP server** (planned), through which an agent launches apps, looks at
  their windows and sends input.

The compositor part is called **Tessera**, after the small tiles of a mosaic: each
window is a separate piece.

## Building

Requires Rust 1.90 or newer and `libxkbcommon`. Once rendering is used, it will also
need `libpixman`.

```sh
cargo build --release
```

## Running

```sh
agent-compositor                   # starts weston-terminal inside the compositor
agent-compositor -c <program>      # starts <program> instead
```

`XDG_RUNTIME_DIR` must be set, because the Wayland socket is created there.
Programs started by the compositor get `WAYLAND_DISPLAY` pointing at it.

Set `RUST_LOG` (for example `RUST_LOG=debug`) to control log output.

## Acknowledgements

Built with [Smithay](https://github.com/Smithay/smithay). The code started as a copy of
Smithay's `smallvil` example compositor.

## License

[MIT](LICENSE). Code derived from `smallvil` keeps Smithay's copyright notice, which is
included in the same file.
