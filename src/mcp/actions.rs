//! The input actions, shared by the standalone input tools and `run_actions`.
//!
//! Each action is parsed into an [`Action`], which can be checked without changing
//! anything ([`Action::validate`], for batches) and performed ([`Server::perform`]),
//! as the driver's [`Input`] (shared with the control socket), except `wait`.

use std::time::Duration;

use rmcp::{
    ErrorData as McpError,
    model::{CallToolResult, ContentBlock},
};
use schemars::JsonSchema;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use smithay::{
    backend::input::{Axis, ButtonState},
    utils::Point,
};

use super::{Server, tool_error};
use crate::{
    MouseButton, WindowId,
    agent::{Agent, Position},
    driver::{Input, Outcome, ScrollStyle},
};

/// Steps of the pointer between the ends of a drag.
const DRAG_STEPS: u32 = 10;

/// The longest `hold_key` and `wait`, in seconds, as in the computer use tool.
const MAX_DURATION: f64 = 300.0;

/// The most actions in one `run_actions` call.
pub(super) const MAX_BATCH: usize = 20;

pub(super) type Coordinate = [u32; 2];

#[derive(Deserialize, JsonSchema)]
pub(super) struct MouseButtonParams {
    /// The window ID, from list_windows.
    window_id: u64,
    /// Also return a screenshot of the window, taken after the action has settled.
    #[serde(default)]
    screenshot: bool,
}

#[derive(Deserialize, JsonSchema)]
pub(super) struct HoldKeyParams {
    /// The window ID, from list_windows.
    window_id: u64,
    /// A key or '+'-joined combination, as for key: 'shift', 'Right', 'ctrl+a'.
    text: String,
    /// How long to hold it, in seconds (more than 0, at most 300).
    #[schemars(range(min = 0, max = 300))]
    duration: f64,
    /// Also return a screenshot of the window, taken after the keys are released and
    /// the window has settled.
    #[serde(default)]
    screenshot: bool,
}

#[derive(Deserialize, JsonSchema)]
pub(super) struct WaitParams {
    /// How long to wait, in seconds (more than 0, at most 300).
    #[schemars(range(min = 0, max = 300))]
    duration: f64,
}

#[derive(Deserialize, JsonSchema)]
pub(super) struct ClickParams {
    /// The window ID, from list_windows.
    window_id: u64,
    /// [x, y] in the pixel space of this window's latest screenshot. If omitted, clicks
    /// at the pointer's current position in the window.
    coordinate: Option<Coordinate>,
    /// Modifier keys to hold: shift, ctrl, alt, super, or a '+'-joined combination
    /// such as 'ctrl+shift'.
    text: Option<String>,
    /// Also return a screenshot of the window, taken after the action has settled.
    #[serde(default)]
    screenshot: bool,
}

#[derive(Deserialize, JsonSchema)]
pub(super) struct DragParams {
    /// The window ID, from list_windows.
    window_id: u64,
    /// [x, y] where the drag starts, in the pixel space of this window's latest
    /// screenshot.
    start_coordinate: Coordinate,
    /// [x, y] where the drag ends, in the pixel space of this window's latest
    /// screenshot.
    coordinate: Coordinate,
    /// Modifier keys to hold: shift, ctrl, alt, super, or a '+'-joined combination
    /// such as 'ctrl+shift'.
    text: Option<String>,
    /// Also return a screenshot of the window, taken after the action has settled.
    #[serde(default)]
    screenshot: bool,
}

#[derive(Deserialize, JsonSchema)]
pub(super) struct MouseMoveParams {
    /// The window ID, from list_windows.
    window_id: u64,
    /// [x, y] in the pixel space of this window's latest screenshot.
    coordinate: Coordinate,
    /// Also return a screenshot of the window, taken after the action has settled.
    #[serde(default)]
    screenshot: bool,
}

#[derive(Deserialize, JsonSchema, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum ScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Deserialize, JsonSchema)]
pub(super) struct ScrollParams {
    /// The window ID, from list_windows.
    window_id: u64,
    scroll_direction: ScrollDirection,
    /// How far to scroll, in mouse wheel clicks.
    #[schemars(range(min = 1, max = 100))]
    scroll_amount: u32,
    /// [x, y] to scroll at, in the pixel space of this window's latest screenshot. If
    /// omitted, scrolls at the pointer's current position in the window.
    coordinate: Option<Coordinate>,
    /// Modifier keys to hold: shift, ctrl, alt, super, or a '+'-joined combination
    /// such as 'ctrl+shift'.
    text: Option<String>,
    /// Also return a screenshot of the window, taken after the action has settled.
    #[serde(default)]
    screenshot: bool,
}

#[derive(Deserialize, JsonSchema)]
pub(super) struct TypeParams {
    /// The window ID, from list_windows.
    window_id: u64,
    /// The text to type. Newlines are typed as Return and tabs as Tab.
    text: String,
    /// Also return a screenshot of the window, taken after the action has settled.
    #[serde(default)]
    screenshot: bool,
}

#[derive(Deserialize, JsonSchema)]
pub(super) struct InsertTextParams {
    /// The window ID, from list_windows.
    window_id: u64,
    /// The text to insert, exactly as it is, newlines included.
    text: String,
    /// Also return a screenshot of the window, taken after the action has settled.
    #[serde(default)]
    screenshot: bool,
}

#[derive(Deserialize, JsonSchema)]
pub(super) struct KeyParams {
    /// The window ID, from list_windows.
    window_id: u64,
    /// A key or '+'-joined combination, with X keysym names: 'Return', 'Tab',
    /// 'ctrl+s', 'ctrl+shift+t', 'alt+F4'. Modifiers are shift, ctrl, alt and super.
    text: String,
    /// How many times to press it (default 1).
    #[schemars(range(min = 1, max = 100))]
    repeat: Option<u32>,
    /// Also return a screenshot of the window, taken after the action has settled.
    #[serde(default)]
    screenshot: bool,
}

#[derive(Deserialize, JsonSchema)]
pub(super) struct RunActionsParams {
    #[schemars(length(min = 1, max = 20))]
    actions: Vec<BatchStep>,
    #[serde(default = "default_true")]
    screenshot_after: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize, JsonSchema)]
struct BatchStep {
    action: ActionName,
    /// That action's parameters, exactly as for the standalone tool, including
    /// window_id.
    input: Map<String, Value>,
}

// The actions `run_actions` can run, named as the standalone tools (a plain comment,
// to keep it out of the schema)
#[derive(Deserialize, JsonSchema, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum ActionName {
    LeftClick,
    RightClick,
    MiddleClick,
    DoubleClick,
    TripleClick,
    LeftClickDrag,
    MouseMove,
    LeftMouseDown,
    LeftMouseUp,
    Scroll,
    Type,
    InsertText,
    Key,
    HoldKey,
    Wait,
}

impl ActionName {
    fn as_str(self) -> &'static str {
        match self {
            Self::LeftClick => "left_click",
            Self::RightClick => "right_click",
            Self::MiddleClick => "middle_click",
            Self::DoubleClick => "double_click",
            Self::TripleClick => "triple_click",
            Self::LeftClickDrag => "left_click_drag",
            Self::MouseMove => "mouse_move",
            Self::LeftMouseDown => "left_mouse_down",
            Self::LeftMouseUp => "left_mouse_up",
            Self::Scroll => "scroll",
            Self::Type => "type",
            Self::InsertText => "insert_text",
            Self::Key => "key",
            Self::HoldKey => "hold_key",
            Self::Wait => "wait",
        }
    }
}

/// An input action with its parameters.
pub(super) enum Action {
    Click(ClickParams, MouseButton, u32),
    Drag(DragParams),
    MouseMove(MouseMoveParams),
    MouseButton(MouseButtonParams, ButtonState),
    Scroll(ScrollParams),
    Type(TypeParams),
    InsertText(InsertTextParams),
    Key(KeyParams),
    HoldKey(HoldKeyParams),
    Wait(WaitParams),
}

impl Action {
    /// Parses a step of a batch. Unknown parameters are an error, and so is
    /// `screenshot`, since the batch ends with one.
    fn parse(name: ActionName, input: Map<String, Value>) -> Result<Self, String> {
        Ok(match name {
            ActionName::LeftClick => Self::Click(parse(input)?, MouseButton::Left, 1),
            ActionName::RightClick => Self::Click(parse(input)?, MouseButton::Right, 1),
            ActionName::MiddleClick => Self::Click(parse(input)?, MouseButton::Middle, 1),
            ActionName::DoubleClick => Self::Click(parse(input)?, MouseButton::Left, 2),
            ActionName::TripleClick => Self::Click(parse(input)?, MouseButton::Left, 3),
            ActionName::LeftClickDrag => Self::Drag(parse(input)?),
            ActionName::MouseMove => Self::MouseMove(parse(input)?),
            ActionName::LeftMouseDown => Self::MouseButton(parse(input)?, ButtonState::Pressed),
            ActionName::LeftMouseUp => Self::MouseButton(parse(input)?, ButtonState::Released),
            ActionName::Scroll => Self::Scroll(parse(input)?),
            ActionName::Type => Self::Type(parse(input)?),
            ActionName::InsertText => Self::InsertText(parse(input)?),
            ActionName::Key => Self::Key(parse(input)?),
            ActionName::HoldKey => Self::HoldKey(parse(input)?),
            ActionName::Wait => Self::Wait(parse(input)?),
        })
    }

    /// The window the action is for, if any.
    pub(super) fn window(&self) -> Option<WindowId> {
        let id = match self {
            Self::Click(params, ..) => params.window_id,
            Self::Drag(params) => params.window_id,
            Self::MouseMove(params) => params.window_id,
            Self::MouseButton(params, _) => params.window_id,
            Self::Scroll(params) => params.window_id,
            Self::Type(params) => params.window_id,
            Self::InsertText(params) => params.window_id,
            Self::Key(params) => params.window_id,
            Self::HoldKey(params) => params.window_id,
            Self::Wait(_) => return None,
        };
        Some(WindowId(id))
    }

    /// Whether the standalone tool should return a screenshot.
    pub(super) fn screenshot(&self) -> bool {
        match self {
            Self::Click(params, ..) => params.screenshot,
            Self::Drag(params) => params.screenshot,
            Self::MouseMove(params) => params.screenshot,
            Self::MouseButton(params, _) => params.screenshot,
            Self::Scroll(params) => params.screenshot,
            Self::Type(params) => params.screenshot,
            Self::InsertText(params) => params.screenshot,
            Self::Key(params) => params.screenshot,
            Self::HoldKey(params) => params.screenshot,
            Self::Wait(_) => false,
        }
    }

    /// Checks the parameters that don't depend on the compositor's state.
    fn check_params(&self) -> Outcome {
        match self {
            Self::Scroll(params) if !(1..=100).contains(&params.scroll_amount) => {
                Err("scroll_amount must be from 1 to 100".into())
            }
            Self::Key(params) if !(1..=100).contains(&params.repeat.unwrap_or(1)) => {
                Err("repeat must be from 1 to 100".into())
            }
            Self::HoldKey(HoldKeyParams { duration, .. }) | Self::Wait(WaitParams { duration }) => {
                checked_duration(*duration).map(|_| ())
            }
            _ => Ok(()),
        }
    }

    /// Checks everything that can be checked before anything runs, without changing
    /// anything ([`Input::validate`]).
    fn validate(&self, state: &mut Agent) -> Outcome {
        self.check_params()?;
        match self.input() {
            Some(input) => input.validate(state).map_err(|err| err.to_string()),
            None => Ok(()),
        }
    }

    /// The action as the driver's input, or `None` for `wait`.
    fn input(&self) -> Option<Input> {
        let at = |coordinate: Option<Coordinate>| coordinate.map(position);
        Some(match self {
            Self::Click(params, button, count) => Input::Click {
                window: WindowId(params.window_id),
                at: at(params.coordinate),
                button: *button,
                count: *count,
                modifiers: params.text.clone(),
            },
            Self::Drag(params) => Input::Drag {
                window: WindowId(params.window_id),
                from: position(params.start_coordinate),
                to: position(params.coordinate),
                button: MouseButton::Left,
                steps: DRAG_STEPS,
                modifiers: params.text.clone(),
            },
            Self::MouseMove(params) => Input::Move {
                window: WindowId(params.window_id),
                to: position(params.coordinate),
            },
            Self::MouseButton(params, state) => Input::Button {
                window: WindowId(params.window_id),
                at: None,
                button: MouseButton::Left,
                state: *state,
            },
            Self::Scroll(params) => {
                let (axis, sign) = match params.scroll_direction {
                    ScrollDirection::Up => (Axis::Vertical, -1),
                    ScrollDirection::Down => (Axis::Vertical, 1),
                    ScrollDirection::Left => (Axis::Horizontal, -1),
                    ScrollDirection::Right => (Axis::Horizontal, 1),
                };
                Input::Scroll {
                    window: WindowId(params.window_id),
                    at: at(params.coordinate),
                    axis,
                    steps: sign * params.scroll_amount as i32,
                    style: ScrollStyle::default(),
                    modifiers: params.text.clone(),
                }
            }
            Self::Type(params) => Input::Type {
                window: WindowId(params.window_id),
                text: params.text.clone(),
            },
            Self::InsertText(params) => Input::InsertText {
                window: WindowId(params.window_id),
                text: params.text.clone(),
            },
            Self::Key(params) => Input::Key {
                window: WindowId(params.window_id),
                combos: vec![params.text.clone()],
                repeat: params.repeat.unwrap_or(1),
            },
            Self::HoldKey(params) => Input::HoldKey {
                window: WindowId(params.window_id),
                combo: params.text.clone(),
                // Checked by check_params
                duration: checked_duration(params.duration).unwrap_or_default(),
            },
            Self::Wait(_) => return None,
        })
    }
}

/// Parses a batch step's input into an action's parameters.
fn parse<T: DeserializeOwned + JsonSchema>(input: Map<String, Value>) -> Result<T, String> {
    if input.contains_key("screenshot") {
        return Err("screenshot can't be used in run_actions; use screenshot_after".into());
    }
    let schema = schemars::schema_for!(T);
    let known = schema.get("properties").and_then(Value::as_object);
    for key in input.keys() {
        if !known.is_some_and(|known| known.contains_key(key)) {
            return Err(format!("unknown parameter {key:?}"));
        }
    }
    serde_json::from_value(Value::Object(input)).map_err(|err| format!("invalid input: {err}"))
}

impl Server {
    /// Runs an input action as a standalone tool: performs it, and adds a screenshot
    /// if the action's parameters ask for one.
    pub(super) async fn act(&self, action: Action) -> Result<CallToolResult, McpError> {
        let window = action.window();
        let screenshot = action.screenshot();
        let result = match self.perform(action).await? {
            Ok(()) => CallToolResult::success(vec![ContentBlock::text("OK")]),
            Err(message) => tool_error(message),
        };
        match window {
            Some(id) => self.with_screenshot(result, id, screenshot).await,
            None => Ok(result),
        }
    }

    /// Performs an action, and waits for its window to settle if it succeeded.
    pub(super) async fn perform(&self, action: Action) -> Result<Outcome, McpError> {
        if let Err(message) = action.check_params() {
            return Ok(Err(message));
        }
        match action.input() {
            Some(input) => Ok(self.driver.perform(input, true).await?),
            None => {
                if let Action::Wait(params) = action
                    && let Ok(duration) = checked_duration(params.duration)
                {
                    tokio::time::sleep(duration).await;
                }
                Ok(Ok(()))
            }
        }
    }

    /// Runs a batch of actions in order, stopping at the first failure, and returns a
    /// numbered line for each, and a screenshot if asked for.
    pub(super) async fn run_batch(
        &self,
        params: RunActionsParams,
    ) -> Result<CallToolResult, McpError> {
        let steps = params.actions;
        if steps.is_empty() || steps.len() > MAX_BATCH {
            return Ok(tool_error(format!(
                "actions must have from 1 to {MAX_BATCH} items"
            )));
        }
        let labels: Vec<String> = steps
            .iter()
            .enumerate()
            .map(|(i, step)| {
                let mut label = format!("{}. {}", i + 1, step.action.as_str());
                if let Some(id) = step.input.get("window_id").and_then(Value::as_u64) {
                    label += &format!(" (window {id})");
                }
                label
            })
            .collect();
        let parsed: Vec<Result<Action, String>> = steps
            .into_iter()
            .map(|step| Action::parse(step.action, step.input))
            .collect();

        // Validate everything first, so a batch stops halfway only through failures
        // that couldn't be foreseen
        let (parsed, checks) = self
            .run(move |state| {
                let checks: Vec<Outcome> = parsed
                    .iter()
                    .map(|action| match action {
                        Ok(action) => action.validate(state),
                        Err(message) => Err(message.clone()),
                    })
                    .collect();
                (parsed, checks)
            })
            .await?;
        let windows: Vec<Option<WindowId>> = parsed
            .iter()
            .map(|action| action.as_ref().ok().and_then(Action::window))
            .collect();

        let mut lines = Vec::new();
        // The index of the step that failed or was invalid, if any
        let failed = if let Some(first_invalid) = checks.iter().position(Result::is_err) {
            for (label, check) in labels.iter().zip(&checks) {
                lines.push(match check {
                    Ok(()) => format!(
                        "{label}: Not executed: an action in this batch is invalid, so none \
                         were run."
                    ),
                    Err(message) => format!("{label}: ERROR: {message}"),
                });
            }
            Some(first_invalid)
        } else {
            let mut failed = None;
            for (i, action) in parsed.into_iter().map(Result::unwrap).enumerate() {
                let label = &labels[i];
                if failed.is_some() {
                    lines.push(format!(
                        "{label}: Not executed: an earlier action in this batch failed."
                    ));
                    continue;
                }
                match self.perform(action).await? {
                    Ok(()) => lines.push(format!("{label}: OK")),
                    Err(message) => {
                        lines.push(format!("{label}: ERROR: {message}"));
                        failed = Some(i);
                    }
                }
            }
            failed
        };

        let mut content = vec![ContentBlock::text(lines.join("\n"))];
        // The last window acted on, up to the failure
        let last = failed.unwrap_or(windows.len() - 1);
        let window = windows[..=last].iter().rev().find_map(|&window| window);
        if params.screenshot_after
            && let Some(id) = window
        {
            match self.take_screenshot(id).await? {
                Ok(screenshot) => content.extend(screenshot),
                Err(message) => {
                    content.push(ContentBlock::text(format!("No screenshot: {message}")))
                }
            }
        }
        Ok(if failed.is_some() {
            CallToolResult::error(content)
        } else {
            CallToolResult::success(content)
        })
    }
}

/// A duration in seconds for `hold_key` or `wait`, if it is in range.
fn checked_duration(seconds: f64) -> Result<Duration, String> {
    if seconds > 0.0 && seconds <= MAX_DURATION {
        Ok(Duration::from_secs_f64(seconds))
    } else {
        Err(format!(
            "duration must be more than 0 and at most {MAX_DURATION} seconds"
        ))
    }
}

/// A coordinate in the window's latest screenshot.
fn position([x, y]: Coordinate) -> Position {
    Position::Latest(Point::from((f64::from(x), f64::from(y))))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn input(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn parses_steps() {
        let key: KeyParams = parse(input(json!({"window_id": 3, "text": "Return"}))).unwrap();
        assert_eq!((key.window_id, key.text.as_str()), (3, "Return"));
        let err = parse::<KeyParams>(input(json!({"window_id": 3, "txt": "a"})))
            .err()
            .unwrap();
        assert_eq!(err, "unknown parameter \"txt\"");
        let err = parse::<KeyParams>(input(
            json!({"window_id": 3, "text": "a", "screenshot": false}),
        ))
        .err()
        .unwrap();
        assert!(err.contains("screenshot_after"));
        let err = parse::<KeyParams>(input(json!({"window_id": 3})))
            .err()
            .unwrap();
        assert!(
            err.starts_with("invalid input: missing field `text`"),
            "{err}"
        );
    }
}
