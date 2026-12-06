# TODO

Plans and open questions. Decisions already made are in
[DECISIONS.md](DECISIONS.md), known bugs in [BUGS.md](BUGS.md). Larger planned work
has detailed instructions in [tasks/](tasks/README.md).

## Tasks

9. [Accessibility tree (spike)](tasks/09-accessibility-tree.md)

## Core API for testing

The split between Tessera and the agent layer is done (see DECISIONS.md); the core
grows with features for testing GUI apps, each with in-process tests (`tests/`, with
`Harness::agent` for the agent layer), moving agent behaviour it collides with into
the agent layer. Next candidates:

- Touchpad gestures (`zwp_pointer_gestures_v1`: swipe, pinch, hold), which Smithay
  supports; GTK uses pinch for zooming.
- Open question: whether the one-seat decision changes for the core, now that
  devices are explicit; toolkit multi-seat support is uneven.
- Open question: one crate with modules, or a workspace (`tessera` +
  `agent-compositor`)? Modules until the boundary proves stable.

## Control CLI

Agreed design (not built) for giving agents the core's testing features (devices,
touch, scroll sources, decoration mode, text input and preedit, commit reports,
recording) without more MCP tools: each tool costs tokens in every request, and tool
calls can't be scripted (build, then test, in one shell command).

- The compositor listens on a control socket,
  `$XDG_RUNTIME_DIR/agent-compositor/<pid>.sock` (mode 0600), speaking JSON lines
  (`{cmd, args}` in, `{ok, result | error}` out). Commands go through one
  dispatcher: a serde params struct, a handler run on the compositor thread over
  the job channel, and a description for `help`. A `tessera` CLI (the same binary,
  `agent-compositor ctl`) is a thin client, run from the agent's shell; a Python
  client for `testing/` is easy too.
- The CLI covers everything, the basics too (`run`, `screenshot -o FILE`, input),
  so a script needs no MCP. Window IDs are shared with the MCP tools, which stay
  the curated set; `INSTRUCTIONS` gets one sentence pointing at `tessera help` (a
  line per command; `help <cmd>` for details), so unused commands cost nothing.
- Made for scripts: errors exit non-zero with the message on stderr; short text
  output, `--json` for `jq`; acting commands settle like the MCP tools
  (`--no-wait`); `wait window|idle|exit` for synchronisation; `events --follow`;
  images and recordings (a PNG per frame plus a JSON line with its damage and
  time) are written to files.
- Coordinates are logical unless they name a screenshot (`--screenshot ID`, the ID
  printed by `screenshot`), never the window's latest screenshot implicitly: a
  screenshot added to a script for debugging would change what later coordinates
  mean. Needs the agent layer to keep screenshot frames by ID.
- Finding the instance: `$TESSERA_SOCKET` (set for started apps), else the instance
  whose parent (the MCP host) is an ancestor of the CLI (Claude Code is the parent
  of both its shells and its MCP servers), else the only one; otherwise an error
  listing them. A shell sandboxed apart from the MCP server, unable to reach the
  socket, is unsupported: the server runs arbitrary programs anyway.
- clap, now that there are about 20 subcommands.
- Order: socket, discovery, dispatcher, `help`, `windows`, `run`, `screenshot`,
  `events`, `wait`; then the core's testing features.
- Later: a single `tessera` MCP tool (a command line in, text out) on the same
  dispatcher, for hosts without a shell.
- Rejected: more MCP tools, or tool profiles (tokens, not scriptable); an embedded
  scripting language such as Rhai or Lua (one more language, and it can't run the
  build); MCP over the socket with the CLI as an MCP client (small clients get much
  harder than with JSON lines).

Related:

- Standalone mode (`agent-compositor serve`): the control socket without MCP, for
  scripts and CI. Would replace `examples/stdin.rs`.
- The manual clock for agents: `FrameClock::Manual` is chosen at startup today.
  Open: switching at runtime (`tessera clock manual|timer`), or a startup option
  for scripted runs only. MCP settling doesn't work under the manual clock, since
  apps draw only on `send_frames`.

## Input

- Popup grabs: `xdg_popup.grab` is ignored. Menus in GTK 3 and Chromium work
  without them (clicking items, arrow keys, Escape, clicking elsewhere in the same
  window). Without grabs, a click in another window doesn't close a menu.
- A tool for dismissing a window's popups explicitly (sending `popup_done`).
- Touch drag and drop: cancelled today, since it needs a touch grab with start
  data; could install Smithay's `TouchDownGrab` for the drag's point only.
- Touch point shape and orientation (`wl_touch.shape`, `orientation`), which
  Smithay can send.
- One seat per client (Wayland connection), each visible only to its client, so
  interleaved actions in windows of different clients don't interfere (focus,
  held keys and buttons, popup grabs). Each client still sees one seat, so
  toolkit multi-seat support doesn't matter. Needs Smithay's seat global to be
  filterable per client (`SeatGlobalData` has no `can_view` filter; upstream a
  filter option). To investigate: sharing one clipboard and primary selection
  between the seats, which the protocol allows when each client sees only one
  seat, but Smithay's selection state is per seat.
- MCP tools for the rest of text input: which kind of field is focused (purpose,
  such as password), and composing text (preedit) as an input method does.

## MCP server

- Open question: an HTTP transport, in addition to stdio.
- An agent portal: a file chooser that skips the dialog and asks the agent for the
  path. Agreed design (not built): Tessera owns `org.freedesktop.portal.Desktop` on
  its private session bus (task 09's) with zbus and serves `FileChooser` itself, no
  stock `xdg-desktop-portal` (needs systemd activation, the document portal's FUSE
  mount and the permission store); calls are matched to clients by the caller's
  PID; MCP tools answer or cancel pending dialogs. Nothing on the bus is
  activated: Tessera starts `at-spi-bus-launcher` itself, under `proctree`;
  dbus-broker with Tessera as its controller only once something needs activation.
  Later: the Settings portal (color scheme) for testing. Open: a private
  `XDG_RUNTIME_DIR` per instance, and `GSETTINGS_BACKEND=memory` for apps.
- Open question: should new windows start at the output size (configured
  maximized-like)? Today apps pick their own size, usually small, which works;
  `resize_window` enlarges one when needed.
