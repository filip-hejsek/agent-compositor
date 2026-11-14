# 06 `run_actions` batches

## Goal

A tool that runs a short sequence of actions in order and stops at the first failure,
ending with a screenshot. MCP has no batching semantics: when Claude makes several
tool calls in one turn, the host decides how to run them (possibly concurrently, and
without stopping after a failure). So ordered batches have to be a tool.

Input tools already wait for the window to settle (`Server::settle`), and every tool
result gets notes about events since the last one (`Notes` in `src/mcp/mod.rs`), so
the batch's result gets them too (see DECISIONS.md).

## Spec

```jsonc
{
  "name": "run_actions",
  "description": "Run a sequence of actions in order. Stops at the first failure; later actions are not executed. Use for short sequences like click, type, key Return. Ends with a screenshot of the last window acted on unless screenshot_after is false.",
  "inputSchema": {
    "type": "object",
    "properties": {
      "actions": {
        "type": "array", "minItems": 1, "maxItems": 20,
        "items": {
          "type": "object",
          "properties": {
            "action": { "type": "string", "enum": ["left_click", "right_click", "middle_click", "double_click", "triple_click", "left_click_drag", "mouse_move", "left_mouse_down", "left_mouse_up", "scroll", "type", "key", "hold_key", "wait"] },
            "input":  { "type": "object", "description": "That action's parameters, exactly as for the standalone tool, including window_id." }
          },
          "required": ["action", "input"],
          "additionalProperties": false
        }
      },
      "screenshot_after": { "type": "boolean", "default": true }
    },
    "required": ["actions"],
    "additionalProperties": false
  }
}
```

Result: one text block, then the screenshot (if any):

```
1. left_click (window 3): OK
2. type (window 3): OK
3. key (window 3): ERROR: no window with ID 3
4. key (window 3): Not executed: an earlier action in this batch failed.
New window: id=7 ...            <- event notes (Notes::attach)
```

The "Not executed" wording mirrors the computer use tool's halt text (`Not executed:
an earlier computer action in this turn failed.`).

## Design

- **Keep the standalone tools.** The model is better at single calls; the batch is
  the guaranteed-ordered path.
- **One implementation per action.** Refactor `src/mcp/mod.rs` so each action is a
  function taking its params struct (`ClickParams`, `KeyParams`, ...) and returning
  `Result<(), String>` or a richer error, used by both the standalone tool and the
  batch. An `enum Action` with one variant per action, parsed from `{action, input}`
  with `serde_json::from_value` into the existing structs, works well.
- **Schema size.** Deriving the schema from the enum (`#[serde(tag = "action",
  content = "input")]`) would inline every action's schema: precise but thousands of
  tokens in every request. Use the loose schema above (hand-written, or a small
  struct with `input: serde_json::Map`), and validate in code.
- **Validate the whole batch first**, before running anything: parse every input,
  check window IDs exist, parse key names, check coordinates against the last
  screenshots (a pure check on the compositor thread, without moving anything). A
  half-executed batch should only happen through runtime failures. Report a
  validation failure in the same numbered format, with the bad step marked and the
  rest "Not executed".
- Coordinates in later steps refer to the screenshot taken before the batch. If an
  earlier step resizes the window, the stale-screenshot check fails that step; that
  is correct.
- **Settle between steps** for steps that change state (`Server::settle`); `wait`
  steps just sleep. GTK 3 ignores a click on a menu item within about 0.5 s of the
  menu opening, which settling alone doesn't cover: a batch that opens a menu and
  clicks an item needs a `wait` in between, or keyboard navigation.
- **No `screenshot`, `zoom` or `cursor_position` inside a batch**: only the final
  screenshot comes back anyway. Reject the input tools' own `screenshot` parameter
  in batch steps too (`screenshot_after` covers it). The standalone tools' `screenshot`
  parameter stays for single actions; reuse `Server::with_screenshot` for the final
  screenshot.
- **Final screenshot**: of the last window acted on (`wait` doesn't count). It is a
  real screenshot: it records the frame, so the agent can click from it. If that
  window is gone, skip the image and say so.
- Max 20 actions. Overlapping tool calls can interleave with a batch; document,
  don't lock.

## Testing

- Chromium: click the entry, type, `key Return`, in one batch; the title shows all
  three and the screenshot shows the result.
- Failure in the middle (unknown key in step 2 fails validation; a window closed by
  step 1 fails at runtime in step 2), with the expected numbered result.
- `screenshot_after: false` returns text only.
- Add to `smoke_test.py`.

## Done when

- `run_actions` works as specified, INSTRUCTIONS mention it ("for short sequences,
  use run_actions"), README.md lists it, and DECISIONS.md records the schema choice.
