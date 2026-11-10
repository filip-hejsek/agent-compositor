# Tasks

Planned work, one file per task, each with enough detail to be done on its own. The
short list is in [../TODO.md](../TODO.md); decisions already made are in
[../DECISIONS.md](../DECISIONS.md).

Most of these come from a design proposal for the MCP tools ("per-window computer
use"), which adapts Anthropic's computer use tool (`computer_toolset_20260801`) to
windows instead of one global screen. The basic input tools are done; these tasks
cover the rest. Each task restates what it needs from the proposal.

| Task | Depends on | Size |
| --- | --- | --- |
| [01 Wait for apps to settle after actions](01-settle-after-actions.md) | | M |
| [02 More input tools](02-more-input-tools.md) | | M |
| [03 `zoom`](03-zoom.md) | | M |
| [04 Window info and management](04-window-info-and-management.md) | | M |
| [05 Report window and app events](05-window-and-app-events.md) | 01 helps | M |
| [06 `run_actions` batches](06-run-actions.md) | 01, 02, 05 | L |
| [07 Clipboard](07-clipboard.md) | | M |
| [08 Configurable output and screenshot limits](08-output-size-and-image-limits.md) | 03 helps | M |
| [09 Accessibility tree (spike)](09-accessibility-tree.md) | | L, research |

The numbers are a suggested order: 01 makes everything after it easier to test, and
06 builds on most of the others.

Not planned:

- A seat per window (separate pointer and keyboard focus for each window). Toolkit
  support for several seats is uneven; see DECISIONS.md.
- Security guardrails (prompt-injection filtering of tool results). That is the
  host's job; the server only sets tool annotations.

## Sources

- Computer use tool:
  https://platform.claude.com/docs/en/agents-and-tools/tool-use/computer-use-tool
- Client toolsets reference (`computer_toolset_20260801`):
  https://platform.claude.com/docs/en/agents-and-tools/tool-use/tool-reference#client-toolsets
- MCP 2025-06-18 changelog, which removed JSON-RPC batching:
  https://modelcontextprotocol.io/specification/2025-06-18/changelog

The tool names and parameters are copied from those docs (as of Nov 2026). Anthropic
doesn't publish its own tool descriptions, so ours are written from scratch. When
the toolset gets a new version, compare names and parameters again.

## For every task

- Read [../../CLAUDE.md](../../CLAUDE.md): checks to run before committing, and how
  to keep the planning files current. When a task is done, delete its file, remove
  it from this table and from TODO.md, and record its decisions in DECISIONS.md.
- Library first: compositor behaviour goes into `Tessera` (in `src/`) with a small,
  documented API; `src/mcp/mod.rs` only maps tools onto it. The stdin example
  (`examples/stdin.rs`) must keep building.
- Tool names and parameters follow the computer use tool where one exists, because
  Claude is trained on them. Keep descriptions short: every tool definition costs
  tokens in every request. For scale, the computer use tool's 17 members cost about
  4.5k tokens, system prompt included; this server's tools should cost about the
  same once all tasks are done. Check with `testing/mcp_client.py` (`tools()`).
- Errors the agent can act on are tool errors (`isError: true`) with a message that
  says what to do next; see `InputError` in `src/input.rs`.
- Test end to end with [../../testing/](../../testing/README.md) (MCP client, GTK and
  Chromium test apps, `smoke_test.py`). Add checks to `smoke_test.py` for new tools,
  and extend the test apps when they lack something to test against.
- Update the tool table in README.md and the server instructions (`INSTRUCTIONS` in
  `src/mcp/mod.rs`) when tools change.
