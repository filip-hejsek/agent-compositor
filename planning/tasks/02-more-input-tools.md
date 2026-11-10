# 02 More input tools

## Goal

Add the remaining members of the computer use tool, except `zoom` (task 03):
`cursor_position`, `left_mouse_down`, `left_mouse_up`, `hold_key` and `wait`. Names
and parameters follow the computer use tool, plus `window_id` (except for `wait`).

## Background

- Existing input tools and helpers are in `src/mcp/mod.rs`: `point_at`, `press_keys`,
  `release_keys`, `input_result`. The library side is `src/input.rs`.
- `Tessera` remembers each window's last pointer position (`WindowInput::pointer`,
  relative to the window geometry, in logical pixels). Screenshot pixels are logical
  pixels times the output scale.
- rmcp runs each request in its own task, so tool calls can overlap: a `hold_key`
  can be in progress while another tool runs. Keep that safe.
- Single seat: one pointer and one keyboard focus, moved to whichever window an
  action addresses (DECISIONS.md, Input).

## Tools

| Tool | Parameters | Result |
| --- | --- | --- |
| `cursor_position` | `window_id` | `X=512, Y=384` in screenshot pixels |
| `left_mouse_down` | `window_id` | `OK`; presses at the pointer's position in the window |
| `left_mouse_up` | `window_id` | `OK`; releases at the pointer's position in the window |
| `hold_key` | `window_id`, `text` (key or combo), `duration` (seconds, number, 0 < d ≤ 300) | `OK` after releasing |
| `wait` | `duration` (seconds, number, 0 < d ≤ 300) | `OK` |

Details:

- `cursor_position`: error `NoPointer` when the pointer was never in the window.
  Mark it `read_only_hint = true`. Add `Tessera::pointer_position(id) ->
  Option<Point<f64, Physical>>` (position times output scale), rounded to integers
  in the result.
- `left_mouse_down` / `left_mouse_up`: "move it with `mouse_move` first", as in the
  computer use tool. Use `focus_window` + `pointer_reenter` + `pointer_button`.
  `left_mouse_up` without a held button: send the release anyway? No: return a tool
  error ("the left button isn't pressed"), so mistakes are visible.
- A held button changes how the pointer works: Smithay's implicit grab keeps
  sending motion to the surface where the button went down, and the pointer's
  location is in the coordinate space of the window it is in. Moving to another
  window while the button is down would send that surface coordinates from the
  wrong window. So, while a button is held, pointer actions on other windows fail
  with a clear error ("release the mouse button in window N first"). Track the held
  button and its window in `Tessera` (Smithay's `PointerHandle` has no public list
  of pressed buttons outside a grab).
- `hold_key`: parse with `parse_keys`, press in one job, `tokio::time::sleep`,
  release in another job. The release must happen even if the window closed
  meanwhile (key release doesn't need the window). Clients repeat held keys
  themselves (repeat info: 25/s after 200 ms, set in `Tessera::new`), which is the
  point of holding.
  - Other calls during the hold: keyboard actions on the same window are fine
    (holding Shift while clicking is a use case). Keyboard actions on another window
    would move focus while keys are down, and the keys' releases would then go to
    the wrong window. Reject them with an error while a hold is active, like the
    held mouse button.
  - Note in the description that MCP hosts may time out long calls; the 300 s limit
    is the computer use tool's.
- `wait`: `tokio::time::sleep`. No window. Annotate `read_only_hint = true`.
- Validate ranges in code too (`schemars(range)` only documents them). Durations
  are floats in the computer use tool (`duration: 0.5` is valid).

## Testing

- Smoke test additions (`testing/smoke_test.py`):
  - `cursor_position` after a click returns the click's coordinates; error in a
    fresh window.
  - `left_mouse_down`, `mouse_move`, `left_mouse_up` selects text in Chromium, like
    `left_click_drag`.
  - `hold_key` with `Right` for 1 s in the GTK entry with text moves the cursor
    several positions (key repeat), or in Chromium logs repeated `key=ArrowRight`.
  - Errors: mouse up without down; acting on window B while a button is held in A.
- Unit tests for the held-button / held-key bookkeeping if it has logic of its own.

## Done when

- The five tools exist, are documented in README.md, and the smoke test covers them.
- DECISIONS.md records the held-button and held-key rules.
