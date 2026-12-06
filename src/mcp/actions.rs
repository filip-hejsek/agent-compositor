//! The input actions, shared by the standalone input tools and `run_actions`.
//!
//! Each action is parsed into an [`Action`], which can be checked without changing
//! anything ([`Action::validate`], for batches) and performed ([`Server::perform`]).

use std::time::{Duration, Instant};

use rmcp::{
    ErrorData as McpError,
    model::{CallToolResult, ContentBlock},
};
use schemars::JsonSchema;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use smithay::{
    backend::input::{Axis, ButtonState, KeyState},
    input::keyboard::Keycode,
    utils::{Physical, Point},
};

use super::{Server, tool_error};
use crate::{
    MouseButton, WindowId,
    agent::{Agent, InputError},
};

/// How long insert_text waits for the focused text field to enable text input, and
/// how often it checks.
const TEXT_INPUT_WAIT: Duration = Duration::from_millis(500);
const TEXT_INPUT_POLL: Duration = Duration::from_millis(20);

/// Steps of the pointer between the ends of a drag, and the time between them.
const DRAG_STEPS: u32 = 10;
const DRAG_STEP_DELAY: Duration = Duration::from_millis(10);

/// The longest `hold_key` and `wait`, in seconds, as in the computer use tool.
const MAX_DURATION: f64 = 300.0;

/// The most actions in one `run_actions` call.
pub(super) const MAX_BATCH: usize = 20;

/// The result of an action: an error message the agent can act on, or success.
pub(super) type Outcome = Result<(), String>;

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
    /// anything: parameters, that the window exists, key names, text, and coordinates
    /// against the window's last screenshot. Failures that depend on earlier actions,
    /// such as a held mouse button, show only when the action runs.
    fn validate(&self, state: &mut Agent) -> Outcome {
        self.check_params()?;
        let Some(id) = self.window() else {
            return Ok(());
        };
        let check = |state: &mut Agent| -> Result<(), InputError> {
            if state.tessera().window(id).is_none() {
                return Err(InputError::NoSuchWindow(id));
            }
            match self {
                Self::Click(params, ..) => {
                    parse_modifiers(state, &params.text)?;
                    check_coordinate(state, id, params.coordinate)
                }
                Self::Drag(params) => {
                    parse_modifiers(state, &params.text)?;
                    check_coordinate(state, id, Some(params.start_coordinate))?;
                    check_coordinate(state, id, Some(params.coordinate))
                }
                Self::MouseMove(params) => check_coordinate(state, id, Some(params.coordinate)),
                Self::Scroll(params) => {
                    parse_modifiers(state, &params.text)?;
                    check_coordinate(state, id, params.coordinate)
                }
                Self::Type(params) => Ok(crate::check_text(&params.text)?),
                Self::Key(KeyParams { text, .. }) | Self::HoldKey(HoldKeyParams { text, .. }) => {
                    parse_key_combo(state, text).map(|_| ())
                }
                // Whether a text field takes the text shows only once the window has
                // focus
                Self::MouseButton(..) | Self::InsertText(_) | Self::Wait(_) => Ok(()),
            }
        };
        check(state).map_err(|err| err.to_string())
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
        match action {
            Action::Click(params, button, count) => self.click(params, button, count).await,
            Action::Drag(params) => self.drag(params).await,
            Action::MouseMove(params) => {
                let id = WindowId(params.window_id);
                self.input(id, move |state| {
                    state.point_at(id, Some(to_point(params.coordinate)))
                })
                .await
            }
            Action::MouseButton(params, button_state) => {
                let id = WindowId(params.window_id);
                self.input(id, move |state| {
                    state.point_at(id, None)?;
                    state.pointer_button(MouseButton::Left, button_state)
                })
                .await
            }
            Action::Scroll(params) => self.scroll_wheel(params).await,
            Action::Type(params) => {
                let id = WindowId(params.window_id);
                self.input(id, move |state| {
                    state.focus_window(id)?;
                    Ok(state.tessera_mut().type_text(&params.text)?)
                })
                .await
            }
            Action::InsertText(params) => self.commit_text_input(params).await,
            Action::Key(params) => {
                let id = WindowId(params.window_id);
                let repeat = params.repeat.unwrap_or(1);
                self.input(id, move |state| {
                    let keys = parse_key_combo(state, &params.text)?;
                    state.focus_window(id)?;
                    for _ in 0..repeat {
                        press_keys(state, &keys)?;
                        release_keys(state, &keys);
                    }
                    Ok(())
                })
                .await
            }
            Action::HoldKey(params) => self.hold_key_for(params).await,
            Action::Wait(params) => {
                if let Ok(duration) = checked_duration(params.duration) {
                    tokio::time::sleep(duration).await;
                }
                Ok(Ok(()))
            }
        }
    }

    /// Runs input for a window on the compositor thread, then waits for the window to
    /// settle if the input succeeded.
    async fn input(
        &self,
        id: WindowId,
        f: impl FnOnce(&mut Agent) -> Result<(), InputError> + Send + 'static,
    ) -> Result<Outcome, McpError> {
        let (result, commits) = self
            .run(move |state| (f(state), state.tessera().commits(id)))
            .await?;
        if result.is_ok() {
            self.settle(id, commits).await?;
        }
        Ok(result.map_err(|err| err.to_string()))
    }

    /// Focuses the window, waits for its focused text field to enable text input, if
    /// it has one, and commits the text through the input method.
    async fn commit_text_input(&self, params: InsertTextParams) -> Result<Outcome, McpError> {
        let id = WindowId(params.window_id);
        let focused = self.run(move |state| state.focus_window(id)).await?;
        if let Err(err) = focused {
            return Ok(Err(err.to_string()));
        }
        // A client enables text input in response to getting focus
        let deadline = Instant::now() + TEXT_INPUT_WAIT;
        while Instant::now() < deadline {
            let active = self
                .run(move |state| state.text_input_window() == Some(id))
                .await?;
            if active {
                break;
            }
            tokio::time::sleep(TEXT_INPUT_POLL).await;
        }
        self.input(id, move |state| state.insert_text(id, &params.text))
            .await
    }

    async fn click(
        &self,
        params: ClickParams,
        button: MouseButton,
        count: u32,
    ) -> Result<Outcome, McpError> {
        let id = WindowId(params.window_id);
        self.input(id, move |state| {
            let modifiers = parse_modifiers(state, &params.text)?;
            state.point_at(id, params.coordinate.map(to_point))?;
            press_keys(state, &modifiers)?;
            let mut result = Ok(());
            for _ in 0..count {
                result = state
                    .pointer_button(button, ButtonState::Pressed)
                    .and_then(|()| state.pointer_button(button, ButtonState::Released));
                if result.is_err() {
                    break;
                }
            }
            release_keys(state, &modifiers);
            result
        })
        .await
    }

    async fn drag(&self, params: DragParams) -> Result<Outcome, McpError> {
        let id = WindowId(params.window_id);
        let start = to_point(params.start_coordinate);
        let end = to_point(params.coordinate);
        let pressed = self
            .run(move |state| {
                let modifiers = parse_modifiers(state, &params.text)?;
                state.focus_window(id)?;
                state.pointer_move(id, start)?;
                press_keys(state, &modifiers)?;
                if let Err(err) = state.pointer_button(MouseButton::Left, ButtonState::Pressed) {
                    release_keys(state, &modifiers);
                    return Err(err);
                }
                Ok(modifiers)
            })
            .await?;
        let modifiers = match pressed {
            Ok(modifiers) => modifiers,
            Err(err) => return Ok(Err(err.to_string())),
        };

        // Move in steps, with time in between, so the app sees a drag (and has time to
        // start drag and drop) rather than a jump
        let mut result = Ok(());
        for step in 1..=DRAG_STEPS {
            tokio::time::sleep(DRAG_STEP_DELAY).await;
            let t = f64::from(step) / f64::from(DRAG_STEPS);
            let position = Point::from((
                start.x + (end.x - start.x) * t,
                start.y + (end.y - start.y) * t,
            ));
            result = self
                .run(move |state| state.pointer_move(id, position))
                .await?;
            if result.is_err() {
                break;
            }
        }

        let commits = self
            .run(move |state| {
                // Fails only if the window closed, which released the button
                let _ = state.pointer_button(MouseButton::Left, ButtonState::Released);
                release_keys(state, &modifiers);
                state.tessera().commits(id)
            })
            .await?;
        if result.is_ok() {
            self.settle(id, commits).await?;
        }
        Ok(result.map_err(|err| err.to_string()))
    }

    async fn scroll_wheel(&self, params: ScrollParams) -> Result<Outcome, McpError> {
        let id = WindowId(params.window_id);
        let (axis, sign) = match params.scroll_direction {
            ScrollDirection::Up => (Axis::Vertical, -1),
            ScrollDirection::Down => (Axis::Vertical, 1),
            ScrollDirection::Left => (Axis::Horizontal, -1),
            ScrollDirection::Right => (Axis::Horizontal, 1),
        };
        let steps = sign * params.scroll_amount as i32;
        self.input(id, move |state| {
            let modifiers = parse_modifiers(state, &params.text)?;
            state.point_at(id, params.coordinate.map(to_point))?;
            press_keys(state, &modifiers)?;
            let result = state.tessera_mut().pointer_scroll(axis, steps);
            release_keys(state, &modifiers);
            Ok(result?)
        })
        .await
    }

    async fn hold_key_for(&self, params: HoldKeyParams) -> Result<Outcome, McpError> {
        let id = WindowId(params.window_id);
        let duration = match checked_duration(params.duration) {
            Ok(duration) => duration,
            Err(message) => return Ok(Err(message)),
        };
        let held = self
            .run(move |state| {
                let keys = parse_key_combo(state, &params.text)?;
                state.hold_keys(id, &keys)?;
                Ok::<_, InputError>(keys)
            })
            .await?;
        let keys = match held {
            Ok(keys) => keys,
            Err(err) => return Ok(Err(err.to_string())),
        };
        // In a task of its own, so the keys are released even if this call is
        // cancelled
        let server = self.clone();
        let commits = tokio::spawn(async move {
            tokio::time::sleep(duration).await;
            server
                .run(move |state| {
                    state.release_held_keys(&keys);
                    state.tessera().commits(id)
                })
                .await
        })
        .await
        .map_err(|err| McpError::internal_error(err.to_string(), None))??;
        self.settle(id, commits).await?;
        Ok(Ok(()))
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

fn to_point([x, y]: Coordinate) -> Point<f64, Physical> {
    Point::from((f64::from(x), f64::from(y)))
}

fn check_coordinate(
    state: &Agent,
    id: WindowId,
    coordinate: Option<Coordinate>,
) -> Result<(), InputError> {
    match coordinate {
        Some(coordinate) => state.check_position(id, to_point(coordinate)),
        None => Ok(()),
    }
}

/// The modifier keys to hold for an action, from its optional `text`.
fn parse_modifiers(state: &mut Agent, text: &Option<String>) -> Result<Vec<Keycode>, InputError> {
    state.parse_keys(text.as_deref().unwrap_or_default())
}

/// The keys of a key or combination that must not be empty.
fn parse_key_combo(state: &mut Agent, text: &str) -> Result<Vec<Keycode>, InputError> {
    let keys = state.parse_keys(text)?;
    if keys.is_empty() {
        return Err(InputError::UnknownKey(text.into()));
    }
    Ok(keys)
}

fn press_keys(state: &mut Agent, keys: &[Keycode]) -> Result<(), InputError> {
    for &key in keys {
        state.tessera_mut().key(key, KeyState::Pressed)?;
    }
    Ok(())
}

/// Releases keys pressed with [`press_keys`]. Without a keyboard, its keys were
/// released when it was unplugged.
fn release_keys(state: &mut Agent, keys: &[Keycode]) {
    for &key in keys.iter().rev() {
        let _ = state.tessera_mut().key(key, KeyState::Released);
    }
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
