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

The `tessera` CLI and its socket are built (see DECISIONS.md), with `windows`,
`clients`, `run`, `screenshot`, `events` and `wait`. Next:

- Window and input commands (close, resize, click, key, type, ...). Coordinates are
  logical unless they name a screenshot (`--screenshot ID`, the ID printed by
  `screenshot`), never the window's latest screenshot implicitly. Needs the agent
  layer to keep screenshot frames by ID.
- The core's testing features: devices, touch, scroll sources, decoration mode,
  text input and preedit, commit reports (in `events`), recording (a PNG per frame
  plus a JSON line with its damage and time).
- App output: `run` could write the app's stdout and stderr to a file; today they
  go to the compositor's log, which the agent can't see.
- Later: a single `tessera` MCP tool (a command line in, text out) on the same
  requests, for hosts without a shell.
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
