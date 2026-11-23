# 10 Core API for testing

## Goal

Separate Tessera's mechanism from the agent policy built into it, so Tessera can grow
features for GUI app testing (precise damage, recording, richer input, more
protocols) without the MCP tools getting in the way, and without them changing.

The users of the core API for now are in-process Rust tests (`tests/`). An agent
interface to the new features comes later, once it's clear what agents need from
them; the MCP tools keep working as they do, rebuilt on the core API.

## The split (done)

- **Core (`Tessera`)**: exact and unopinionated. Logical (or surface) coordinates,
  raw input events without mistake checks, explicit control over things that are
  fixed today, and detailed output (commits, damage).
- **Agent layer** (`src/agent/`, `Agent`, which owns the `Tessera`): what the MCP
  tools need on top: screenshot-pixel coordinates, image limits, the mistake checks,
  key combinations. Settling stayed in `src/mcp/`. See DECISIONS.md.

## Approach

Don't design the whole API up front. Let the first test-oriented features shape it,
and move only what they need out of the way. Tests use the harness in
`tests/common/` (see DECISIONS.md); extend it with the interfaces they need.

1. Pick the first features, for example:
   - precise damage tracking: per-commit, per-surface damage, reported as events
     (done: `Event::Committed`);
   - a controllable clock: frame callbacks and presentation times driven by the
     test instead of the 60 Hz timer, so frames are deterministic (frame callbacks
     done: `FrameClock::Manual`; presentation times need `wp_presentation`, which
     isn't supported yet);
   - recording: a window's content after every commit (or every frame), with its
     damage (done: `Tessera::record_window`; changes without a commit, such as a
     popup destroyed, still wait for the next commit);
   - input devices as explicit objects (seats, pointer, keyboard, touch), which
     touch, gestures and hotplug build on.
2. For each, add the core API with tests, and move the agent behaviour it collides
   with into the agent layer.

Keep the MCP server and `examples/stdin.rs` working throughout: `cargo test` and
`testing/smoke_test.py` must pass after each step. Tests of the agent layer use
`Harness::agent`.

## Open questions

- One crate with modules, or a workspace (`tessera` + `agent-compositor`)? Modules
  first; a crate split only if the boundary proves stable.
- Whether the one-seat decision changes for the core: explicit seats make it
  possible, but toolkit multi-seat support is uneven (see DECISIONS.md).

## Deliverable

- The agent layer, with the MCP tools unchanged in behaviour (done).
- The core API for the first features, documented, with tests.
- DECISIONS.md updated: the decisions about coordinates, image limits and input
  checks recorded as the agent layer's (done).
