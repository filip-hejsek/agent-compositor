# TODO

Plans and open questions. Decisions already made are in
[DECISIONS.md](DECISIONS.md), known bugs in [BUGS.md](BUGS.md).

Priority: input, so agents can drive apps and not just look at them.

## Input

- Pointer and keyboard input, sent through the MCP server. The seat already
  advertises a keyboard and a pointer, but nothing sends events to them.
- Popup grabs: `xdg_popup.grab` is ignored.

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
