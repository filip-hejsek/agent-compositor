# 01 Wait for apps to settle after actions

## Goal

Input tools return as soon as their events are sent, before the app has reacted. A
screenshot taken right after can show the old state, and a batch of actions (task 06)
can race the UI: step 2 lands before step 1's menu has opened. Make every input tool
wait, briefly and with a bound, until the window has redrawn and gone quiet.

## Background

- Input tools are in `src/mcp/mod.rs` (`click`, `left_click_drag`, `scroll`, `type_text`,
  `key`, `mouse_move`); they run closures on the compositor thread through
  `Server::run` / `Server::input`.
- Frame callbacks go to every window at 60 Hz (`Tessera::send_frames` in
  `src/state.rs`), so clients may draw whenever they need to.
- Commits arrive in `CompositorHandler::commit` (`src/handlers/compositor.rs`). It
  finds the root of subsurfaces with `get_parent`, but popups aren't subsurfaces:
  their toplevel is found with `smithay::desktop::find_popup_root_surface`. A menu
  opening is a commit on a popup surface and must count for its window.
- The proposal's wording: "The compositor knows when a client commits a new buffer.
  Offer a `wait_for_frame` tool, or a settle option on actions, that waits until the
  window has committed a frame or has been idle for N ms."

## Design

Settle on every input tool, built in; no new tool and no parameter, unless testing
shows agents need control.

1. Per window, count commits and remember the time of the last one, for all surfaces
   of the window: toplevel, subsurfaces and popups (including nested popups).
   Store it with the other per-window state (`window_input` in `Tessera`, or a
   sibling map).
2. Library API, for example `Tessera::commit_count(id) -> Option<u64>` and
   `Tessera::last_commit(id) -> Option<Instant>`, or one struct with both.
3. In the MCP server, after an action's job:
   - read the count in the same job as the action, so nothing is missed;
   - poll (a job every ~10 ms, with `tokio::time::sleep` in between) until either
     - the window committed at least once since the action and has then been idle
       for `SETTLE_IDLE` (start with 100 ms), or
     - nothing was committed within `SETTLE_FIRST_COMMIT` (start with 300 ms): the
       action probably changed nothing visible, or
     - `SETTLE_MAX` passed (start with 1 s): the window is animating.
   - The window disappearing ends the wait (not an error).
4. Waiting must not block the compositor thread; only the tool's async task waits.

Polling is simplest. A notification (a tokio `watch` per window, signalled from the
commit handler) avoids the 10 ms granularity, but needs the library to hand out
channels; only do it if polling turns out too coarse.

Edge cases to decide while implementing and record in DECISIONS.md:

- The action opens a new window (a dialog). The target window may not commit at
  all; settling ends after `SETTLE_FIRST_COMMIT`. Task 05 reports the new window.
- Blinking text cursors commit about twice a second (GTK: every ~600 ms after a
  delay). They shouldn't extend the wait beyond `SETTLE_MAX`, and idle detection
  ends before the next blink. Check with the GTK test app's entry focused.
- Chromium may commit an unchanged frame. That's fine: the screenshot is then
  correct anyway.

Tune the constants by measuring in both test apps: the time from action to the first
commit, and how long until quiet. Typical clicks should add well under 300 ms.

## Testing

- `testing/test-page.html`: add a button that changes the page after a delay
  (`setTimeout(..., 150)`) and one that starts an endless CSS animation. Check that
  a screenshot straight after the click shows the change, and that the animated one
  returns after about `SETTLE_MAX`.
- Measure added latency for an action that changes nothing (expect
  `SETTLE_FIRST_COMMIT`), and document it.
- Remove the `time.sleep` calls after actions in `testing/smoke_test.py` (keep the
  ones after `start_app`), and remove the related pitfall from `testing/README.md`.
- Unit test: commits on a popup count for its toplevel's window. If that is hard to
  test without a client, test the root-finding helper on its own.

## Done when

- All input tools settle; screenshots right after actions show their effect.
- The constants and the reasons for them are in DECISIONS.md; the TODO entry is
  removed.
