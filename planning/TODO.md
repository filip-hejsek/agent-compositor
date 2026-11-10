# TODO

Plans and open questions. Decisions already made are in
[DECISIONS.md](DECISIONS.md), known bugs in [BUGS.md](BUGS.md). Larger planned work
has detailed instructions in [tasks/](tasks/README.md).

## Tasks

1. [Wait for apps to settle after actions](tasks/01-settle-after-actions.md)
2. [More input tools](tasks/02-more-input-tools.md): `cursor_position`,
   `left_mouse_down`/`up`, `hold_key`, `wait`
3. [`zoom`](tasks/03-zoom.md)
4. [Window info and management](tasks/04-window-info-and-management.md): more
   `list_windows` fields, `close_window`, `resize_window`, PID types, stopped
   compositor errors
5. [Report window and app events](tasks/05-window-and-app-events.md) in tool
   results, including app exits; one spawn helper
6. [`run_actions` batches](tasks/06-run-actions.md)
7. [Clipboard](tasks/07-clipboard.md)
8. [Configurable output and screenshot limits](tasks/08-output-size-and-image-limits.md)
9. [Accessibility tree (spike)](tasks/09-accessibility-tree.md)

## Input

- Popup grabs: `xdg_popup.grab` is ignored. Menus in GTK 3 and Chromium work
  without them (clicking items, arrow keys, Escape, clicking elsewhere in the same
  window). Without grabs, a click in another window doesn't close a menu.
- Typing characters that aren't on the keyboard switches the client to a temporary
  keymap. Clients with `text-input-v3` could get the text through an input method
  instead.
- Primary selection (select to copy, middle click to paste), after the clipboard
  task.

## MCP server

- Open question: an HTTP transport, in addition to stdio.
