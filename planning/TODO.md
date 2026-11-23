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

- Input devices as explicit objects (seats, pointer, keyboard, touch), which touch,
  gestures and hotplug build on. Open question: whether the one-seat decision changes
  for the core, since explicit seats make several possible, but toolkit multi-seat
  support is uneven.
- Frames of recorded windows for changes without a commit (a popup or subsurface
  destroyed), which now wait for the window's next commit.
- An agent interface (MCP tools) to commit reports, recordings and the manual clock,
  once it's clear what agents need from them.
- Open question: one crate with modules, or a workspace (`tessera` +
  `agent-compositor`)? Modules until the boundary proves stable.

## Input

- Popup grabs: `xdg_popup.grab` is ignored. Menus in GTK 3 and Chromium work
  without them (clicking items, arrow keys, Escape, clicking elsewhere in the same
  window). Without grabs, a click in another window doesn't close a menu.
- A tool for dismissing a window's popups explicitly (sending `popup_done`).
- One seat per client (Wayland connection), each visible only to its client, so
  interleaved actions in windows of different clients don't interfere (focus,
  held keys and buttons, popup grabs). Each client still sees one seat, so
  toolkit multi-seat support doesn't matter. Needs Smithay's seat global to be
  filterable per client (`SeatGlobalData` has no `can_view` filter; upstream a
  filter option). To investigate: sharing one clipboard and primary selection
  between the seats, which the protocol allows when each client sees only one
  seat, but Smithay's selection state is per seat.
- Typing characters that aren't on the keyboard switches the client to a temporary
  keymap. Clients with `text-input-v3` could get the text through an input method
  instead.

## MCP server

- Open question: an HTTP transport, in addition to stdio.
- An agent portal: an xdg-desktop-portal backend whose file chooser skips the
  dialog and asks the agent for the path.
- Open question: should new windows start at the output size (configured
  maximized-like)? Today apps pick their own size, usually small, which works;
  `resize_window` enlarges one when needed.
