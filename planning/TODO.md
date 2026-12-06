# TODO

Plans and open questions. Decisions already made are in
[DECISIONS.md](DECISIONS.md), known bugs in [BUGS.md](BUGS.md). Larger planned work
has detailed instructions in [tasks/](tasks/README.md).

## Core API for testing

The split between Tessera and the agent layer is done (see DECISIONS.md); the core
grows with features for testing GUI apps, each with in-process tests (`tests/`, with
`Harness::agent` for the agent layer), moving agent behaviour it collides with into
the agent layer. Next candidates:

- Touchpad gestures (`zwp_pointer_gestures_v1`: swipe, pinch, hold), which Smithay
  supports; GTK uses pinch for zooming.
- Open question: whether the one-seat decision changes for the core, now that
  devices are explicit; toolkit multi-seat support is uneven.
- An agent interface (MCP tools) to commit reports, recordings and the manual clock,
  once it's clear what agents need from them. Likewise for touch, the scroll sources
  and plugging devices in and out, which only the core has.
- Open question: one crate with modules, or a workspace (`tessera` +
  `agent-compositor`)? Modules until the boundary proves stable.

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
- Typing characters that aren't on the keyboard switches the client to a temporary
  keymap. Committing them through text input instead (`Tessera::commit_text`)
  reorders mixed text in GTK 3, which applies commits before earlier key events;
  it would need to wait for the client to handle the keys first.
- An agent interface (MCP tools) for text input: which kind of field is focused,
  and committing or composing text as an input method.

## Accessibility

The `accessibility_tree` tool is a prototype from the task 09 spike (see
DECISIONS.md). Follow-ups:

- Check GTK 4 bounds with a newer GTK (4.16+), Qt and Firefox, and Electron apps.
- A hint when a Chromium window has no page content (started without
  `--force-renderer-accessibility`); today the tree just has no document.
- Combo boxes show no selected value (Chromium's `<select>`); read it from the
  child menu or the `Value`/`Text` interface.
- Popups (menus) are separate surfaces; check that their elements' bounds map to the
  screenshot, which includes popups.
- Maybe `click_element` through `Action.DoAction`, if bounds prove unreliable.
- Filters (only interactive elements, a subtree, a depth limit) if trees of real
  apps get too big. `MAX_ELEMENTS` (3000) caps what is read.

## MCP server

- Open question: an HTTP transport, in addition to stdio.
- Portal: the Settings portal (color scheme, and so GTK stops warning that it
  can't read the settings), maybe OpenURI. Open: a private `XDG_RUNTIME_DIR` per
  instance, and `GSETTINGS_BACKEND=memory` for apps.
- File dialogs are reported only once the app has asked the portal, which GTK
  does after a few D-Bus round trips that settling doesn't wait for, so the note
  can come with the next tool call. Maybe settle should also wait a little for
  the portal after input.
- Open question: should new windows start at the output size (configured
  maximized-like)? Today apps pick their own size, usually small, which works;
  `resize_window` enlarges one when needed.
