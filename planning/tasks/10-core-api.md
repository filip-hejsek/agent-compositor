# 10 Core API for testing

## Goal

Separate Tessera's mechanism from the agent policy built into it, so Tessera can grow
features for GUI app testing (precise damage, recording, richer input, more
protocols) without the MCP tools getting in the way, and without them changing.

The users of the core API for now are in-process Rust tests (`tests/`). An agent
interface to the new features comes later, once it's clear what agents need from
them; the MCP tools keep working as they do, rebuilt on the core API.

## The split

- **Core (`Tessera`)**: exact and unopinionated. Logical (or surface) coordinates,
  raw input events without mistake checks, explicit control over things that are
  fixed today, and detailed output (commits, damage).
- **Agent layer** (a module between `Tessera` and `src/mcp/`, e.g. `src/agent/`):
  what the MCP tools need on top. It owns the current agent-specific behaviour:
  - Screenshot-pixel coordinates: `ScreenshotFrame`, the stale-screenshot and
    out-of-bounds checks, `pointer_move`/`check_position`/`pointer_position` in
    screenshot pixels, per-window remembered pointer positions (`src/input.rs`).
  - Image limits: `ImageLimits` and downscaling in screenshots, `screenshot_size`,
    `preview`, `zoom` (`src/config.rs`, `src/screenshot.rs`, `src/preview.rs`,
    `src/zoom.rs`).
  - Focus following the addressed window, and the mistake checks (`ButtonHeld`,
    `KeysHeld`, pressing a pressed button).
  - Probably settling (now in `src/mcp/mod.rs`), if it is useful outside MCP.

  Core screenshots are then full-resolution renders in logical-to-buffer scale, and
  the agent layer scales them down.

## Approach

Don't design the whole API up front. Let the first test-oriented features shape it,
and move only what they need out of the way:

1. A shared test harness in `tests/` (e.g. `tests/common/`): create a `Tessera`,
   connect a `wayland-client` client on a socketpair, run both until a condition
   holds. Each test file repeats this today.
2. Pick the first features, for example:
   - precise damage tracking: per-commit, per-surface damage, reported as events;
   - a controllable clock: frame callbacks and presentation times driven by the
     test instead of the 60 Hz timer, so frames are deterministic;
   - recording: a window's content after every commit (or every frame), with its
     damage;
   - input devices as explicit objects (seats, pointer, keyboard, touch), which
     touch, gestures and hotplug build on.
3. For each, add the core API with tests, and move the agent behaviour it collides
   with into the agent layer.

Keep the MCP server and `examples/stdin.rs` working throughout: `cargo test` and
`testing/smoke_test.py` must pass after each step.

## Open questions

- One crate with modules, or a workspace (`tessera` + `agent-compositor`)? Modules
  first; a crate split only if the boundary proves stable.
- How tests wait: driving the calloop loop themselves (as `tests/` do now) or a
  harness helper that runs the loop until a predicate holds.
- Whether the one-seat decision changes for the core: explicit seats make it
  possible, but toolkit multi-seat support is uneven (see DECISIONS.md).

## Deliverable

- The agent layer, with the MCP tools unchanged in behaviour.
- The core API for the first features, documented, with tests.
- DECISIONS.md updated: the decisions about coordinates, image limits and input
  checks recorded as the agent layer's.
