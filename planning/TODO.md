# TODO

Plans and open questions. Decisions already made are in
[DECISIONS.md](DECISIONS.md), known bugs in [BUGS.md](BUGS.md).

## Input

- Popup grabs: `xdg_popup.grab` is ignored. Chromium's menus work without them
  (clicking outside closes them); GTK menus are untested and likely need them.
- More tools from the design proposal: `zoom`, `cursor_position`, `hold_key`,
  `left_mouse_down`/`left_mouse_up`, `wait`, and `run_actions` for ordered batches.
- Waiting for a window to settle (commit a frame or go idle) after an action, instead
  of the agent taking screenshots until the change shows.
- Report windows opened or closed by an action in the action's result, so the agent
  doesn't have to call `list_windows`.
- Typing characters that aren't on the keyboard switches the client to a temporary
  keymap. Clients with `text-input-v3` could get the text through an input method
  instead.

## MCP server

- Tell the agent when an app exits, and with which code or signal. Now it is only
  logged, so if an app fails at startup the agent sees no window and keeps calling
  `list_windows`.
- `start_app` reports a stopped compositor as a tool error; the other tools report
  it as a protocol error. Make them consistent.
- PIDs are `u32` in `start_app` results and `Option<i32>` in `list_windows`.
- Open question: an HTTP transport, in addition to stdio.

## Apps

- `mcp::start_app` and the stdin example's `start` duplicate the spawn code (stdin to
  `/dev/null`, stdout to stderr, reaping). It could be a helper on `Tessera`.

## Compositor

- Open question: make the output size configurable (1280×720 is arbitrary).
