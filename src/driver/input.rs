//! Input actions, shared by the MCP tools and the control socket: each is checked,
//! performed on the compositor thread through the agent layer, and settled.

use std::{
    ops::Range,
    time::{Duration, Instant},
};

use smithay::{
    backend::input::{Axis, ButtonState, KeyState},
    input::keyboard::Keycode,
    utils::{Logical, Point},
};

use super::{Driver, Stopped};
use crate::{
    AxisScroll, Gesture, GestureKind, MouseButton, Scroll, ScrollSource, WindowId,
    agent::{Agent, InputError, Position, TouchChange},
};

/// How long inserting text waits for the focused text field to enable text input,
/// and how often it checks.
const TEXT_INPUT_WAIT: Duration = Duration::from_millis(500);
const TEXT_INPUT_POLL: Duration = Duration::from_millis(20);

/// The time between the steps of a drag or swipe, between the frames of finger and
/// continuous scrolling, and between the updates of touchpad gestures.
const STEP_DELAY: Duration = Duration::from_millis(10);

/// The distance of one wheel click, in logical pixels, and in 120ths of a click.
const CLICK_PIXELS: f64 = 15.0;
const CLICK_V120: i32 = 120;

/// The result of an input action: an error message the agent can act on, or success.
pub(crate) type Outcome = Result<(), String>;

/// An input action in a window. Modifiers are key combinations to hold meanwhile,
/// such as `ctrl+shift`.
pub(crate) enum Input {
    /// Clicks `count` times, at a position or where the pointer last was.
    Click {
        window: WindowId,
        at: Option<Position>,
        button: MouseButton,
        count: u32,
        modifiers: Option<String>,
    },
    /// Presses a button at `from`, moves in `steps` steps to `to` and releases it.
    Drag {
        window: WindowId,
        from: Position,
        to: Position,
        button: MouseButton,
        steps: u32,
        modifiers: Option<String>,
    },
    Move {
        window: WindowId,
        to: Position,
    },
    /// Presses or releases a button, at a position or where the pointer last was.
    Button {
        window: WindowId,
        at: Option<Position>,
        button: MouseButton,
        state: ButtonState,
    },
    /// Scrolls `steps` wheel clicks, negative for up or left, or as far with another
    /// source.
    Scroll {
        window: WindowId,
        at: Option<Position>,
        axis: Axis,
        steps: i32,
        style: ScrollStyle,
        modifiers: Option<String>,
    },
    /// Changes touch points in one frame.
    Touch {
        window: WindowId,
        changes: Vec<TouchChange>,
    },
    /// Taps with one finger `count` times.
    Tap {
        window: WindowId,
        at: Position,
        count: u32,
    },
    /// Puts a finger down at `from`, moves it in `steps` steps to `to` and lifts it.
    Swipe {
        window: WindowId,
        from: Position,
        to: Position,
        steps: u32,
    },
    /// A touchpad gesture, begun at a position or where the pointer last was, or
    /// continued if one of its kind is in progress.
    Gesture {
        window: WindowId,
        at: Option<Position>,
        style: GestureStyle,
    },
    /// Types text as key presses.
    Type {
        window: WindowId,
        text: String,
    },
    /// Inserts text through the input method.
    InsertText {
        window: WindowId,
        text: String,
    },
    /// Shows text being composed through the input method, with a cursor or
    /// selection as a byte range of it.
    Preedit {
        window: WindowId,
        text: String,
        cursor: Option<Range<usize>>,
    },
    /// Presses each key combination in turn, the whole sequence `repeat` times.
    Key {
        window: WindowId,
        combos: Vec<String>,
        repeat: u32,
    },
    /// Holds a key combination down for a while.
    HoldKey {
        window: WindowId,
        combo: String,
        duration: Duration,
    },
}

impl Input {
    pub(crate) fn window(&self) -> WindowId {
        match *self {
            Self::Click { window, .. }
            | Self::Drag { window, .. }
            | Self::Move { window, .. }
            | Self::Button { window, .. }
            | Self::Scroll { window, .. }
            | Self::Type { window, .. }
            | Self::Touch { window, .. }
            | Self::Tap { window, .. }
            | Self::Swipe { window, .. }
            | Self::Gesture { window, .. }
            | Self::InsertText { window, .. }
            | Self::Preedit { window, .. }
            | Self::Key { window, .. }
            | Self::HoldKey { window, .. } => window,
        }
    }

    /// Checks everything that can be checked before anything runs, without changing
    /// anything: that the window exists, key names, text, and positions against the
    /// screenshots they refer to. Failures that depend on earlier actions, such as a
    /// held mouse button, show only when the action runs.
    pub(crate) fn validate(&self, state: &mut Agent) -> Result<(), InputError> {
        let id = self.window();
        if state.tessera().window(id).is_none() {
            return Err(InputError::NoSuchWindow(id));
        }
        let check_at = |state: &Agent, at: &Option<Position>| match *at {
            Some(position) => state.check_position(id, position),
            None => Ok(()),
        };
        match self {
            Self::Click { at, modifiers, .. } | Self::Scroll { at, modifiers, .. } => {
                parse_modifiers(state, modifiers)?;
                check_at(state, at)
            }
            Self::Drag {
                from,
                to,
                modifiers,
                ..
            } => {
                parse_modifiers(state, modifiers)?;
                state.check_position(id, *from)?;
                state.check_position(id, *to)
            }
            Self::Move { to, .. } | Self::Tap { at: to, .. } => state.check_position(id, *to),
            Self::Swipe { from, to, .. } => {
                state.check_position(id, *from)?;
                state.check_position(id, *to)
            }
            Self::Touch { changes, .. } => state.check_touch(id, changes),
            Self::Button { at, .. } => check_at(state, at),
            Self::Gesture { at, style, .. } => {
                if let Some(active) = state.tessera().gesture()
                    && active.kind != style.kind
                {
                    return Err(InputError::GestureInProgress(active.kind));
                }
                check_at(state, at)
            }
            Self::Type { text, .. } => Ok(crate::check_text(text)?),
            Self::Key { combos, .. } => {
                for combo in combos {
                    parse_key_combo(state, combo)?;
                }
                Ok(())
            }
            Self::HoldKey { combo, .. } => parse_key_combo(state, combo).map(|_| ()),
            // Whether a text field takes the text shows only once the window has focus
            Self::InsertText { .. } | Self::Preedit { .. } => Ok(()),
        }
    }
}

impl Driver {
    /// Performs an input action, and then, if it succeeded and `settle` is set, waits
    /// for its window to settle.
    pub(crate) async fn perform(&self, input: Input, settle: bool) -> Result<Outcome, Stopped> {
        let run = Run {
            driver: self,
            settle,
        };
        match input {
            Input::Click {
                window,
                at,
                button,
                count,
                modifiers,
            } => {
                run.input(window, move |state| {
                    let modifiers = parse_modifiers(state, &modifiers)?;
                    state.point_at(window, at)?;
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
            Input::Drag {
                window,
                from,
                to,
                button,
                steps,
                modifiers,
            } => run.drag(window, from, to, button, steps, modifiers).await,
            Input::Move { window, to } => {
                run.input(window, move |state| state.point_at(window, Some(to)))
                    .await
            }
            Input::Button {
                window,
                at,
                button,
                state: button_state,
            } => {
                run.input(window, move |state| {
                    state.point_at(window, at)?;
                    state.pointer_button(button, button_state)
                })
                .await
            }
            Input::Scroll {
                window,
                at,
                axis,
                steps,
                style,
                modifiers,
            } => {
                let frames = style.frames(axis, steps);
                let delay = match style.source {
                    ScrollSource::Wheel | ScrollSource::WheelTilt => Duration::ZERO,
                    ScrollSource::Finger | ScrollSource::Continuous => STEP_DELAY,
                };
                run.scroll(window, at, frames, delay, modifiers).await
            }
            Input::Touch { window, changes } => {
                run.input(window, move |state| state.touch(window, &changes))
                    .await
            }
            Input::Tap { window, at, count } => {
                run.input(window, move |state| {
                    let id = state.free_touch_id();
                    for _ in 0..count {
                        state.touch(window, &[TouchChange::Down { id, at }])?;
                        state.touch(window, &[TouchChange::Up { id }])?;
                    }
                    Ok(())
                })
                .await
            }
            Input::Swipe {
                window,
                from,
                to,
                steps,
            } => run.swipe(window, from, to, steps).await,
            Input::Gesture { window, at, style } => run.gesture(window, at, style).await,
            Input::Type { window, text } => {
                run.input(window, move |state| {
                    state.focus_window(window)?;
                    Ok(state.tessera_mut().type_text(&text)?)
                })
                .await
            }
            Input::InsertText { window, text } => {
                run.text_input(window, move |state| state.insert_text(window, &text))
                    .await
            }
            Input::Preedit {
                window,
                text,
                cursor,
            } => {
                run.text_input(window, move |state| {
                    state.set_preedit(window, &text, cursor)
                })
                .await
            }
            Input::Key {
                window,
                combos,
                repeat,
            } => {
                run.input(window, move |state| {
                    let keys = (combos.iter())
                        .map(|combo| parse_key_combo(state, combo))
                        .collect::<Result<Vec<_>, _>>()?;
                    state.focus_window(window)?;
                    for _ in 0..repeat {
                        for keys in &keys {
                            press_keys(state, keys)?;
                            release_keys(state, keys);
                        }
                    }
                    Ok(())
                })
                .await
            }
            Input::HoldKey {
                window,
                combo,
                duration,
            } => run.hold_key(window, combo, duration).await,
        }
    }
}

/// An input action being performed.
struct Run<'a> {
    driver: &'a Driver,
    settle: bool,
}

impl Run<'_> {
    /// Runs input for a window on the compositor thread, then waits for the window to
    /// settle if the input succeeded.
    async fn input(
        &self,
        id: WindowId,
        f: impl FnOnce(&mut Agent) -> Result<(), InputError> + Send + 'static,
    ) -> Result<Outcome, Stopped> {
        let (result, commits) = self
            .driver
            .run(move |state| (f(state), state.tessera().commits(id)))
            .await?;
        if result.is_ok() && self.settle {
            self.driver.settle(id, commits).await?;
        }
        Ok(result.map_err(|err| err.to_string()))
    }

    /// Focuses the window, waits for its focused text field to enable text input, if
    /// it has one, and then runs `f`, which sends to it through the input method.
    async fn text_input(
        &self,
        id: WindowId,
        f: impl FnOnce(&mut Agent) -> Result<(), InputError> + Send + 'static,
    ) -> Result<Outcome, Stopped> {
        if let Err(err) = self.driver.focus_text_input(id).await? {
            return Ok(Err(err));
        }
        self.input(id, f).await
    }

    /// Scrolls with `frames`, `delay` apart, holding modifiers meanwhile.
    async fn scroll(
        &self,
        id: WindowId,
        at: Option<Position>,
        frames: Vec<Scroll>,
        delay: Duration,
        modifiers: Option<String>,
    ) -> Result<Outcome, Stopped> {
        let mut frames = frames.into_iter();
        // Frames without a delay all go at once, with the modifiers released after
        let first: Vec<Scroll> = match delay.is_zero() {
            true => frames.by_ref().collect(),
            false => frames.by_ref().take(1).collect(),
        };
        let all_at_once = frames.len() == 0;
        let started = self
            .driver
            .run(move |state| {
                let modifiers = parse_modifiers(state, &modifiers)?;
                state.point_at(id, at)?;
                press_keys(state, &modifiers)?;
                let mut result = Ok(());
                for frame in first {
                    result = state.tessera_mut().pointer_axis(frame);
                    if result.is_err() {
                        break;
                    }
                }
                if result.is_err() || all_at_once {
                    release_keys(state, &modifiers);
                }
                result?;
                Ok::<_, InputError>((modifiers, state.tessera().commits(id)))
            })
            .await?;
        let (modifiers, mut commits) = match started {
            Ok(started) => started,
            Err(err) => return Ok(Err(err.to_string())),
        };
        let mut result = Ok(());
        if !all_at_once {
            for frame in frames {
                tokio::time::sleep(delay).await;
                result = self
                    .driver
                    .run(move |state| state.tessera_mut().pointer_axis(frame))
                    .await?;
                if result.is_err() {
                    break;
                }
            }
            commits = self
                .driver
                .run(move |state| {
                    release_keys(state, &modifiers);
                    state.tessera().commits(id)
                })
                .await?;
        }
        if result.is_ok() && self.settle {
            self.driver.settle(id, commits).await?;
        }
        Ok(result.map_err(|err| InputError::from(err).to_string()))
    }

    /// Puts a finger down at `from`, moves it in steps to `to`, and lifts it.
    async fn swipe(
        &self,
        id: WindowId,
        from: Position,
        to: Position,
        steps: u32,
    ) -> Result<Outcome, Stopped> {
        let down = self
            .driver
            .run(move |state| {
                // Interpolated in logical coordinates, which every position maps to
                let start = state.logical_position(id, from)?;
                let end = state.logical_position(id, to)?;
                let point = state.free_touch_id();
                state.touch(
                    id,
                    &[TouchChange::Down {
                        id: point,
                        at: from,
                    }],
                )?;
                Ok::<_, InputError>((point, start, end))
            })
            .await?;
        let (point, start, end) = match down {
            Ok(down) => down,
            Err(err) => return Ok(Err(err.to_string())),
        };
        let mut result = Ok(());
        for step in 1..=steps.max(1) {
            tokio::time::sleep(STEP_DELAY).await;
            let t = f64::from(step) / f64::from(steps.max(1));
            let at = Position::Logical(Point::from((
                start.x + (end.x - start.x) * t,
                start.y + (end.y - start.y) * t,
            )));
            result = self
                .driver
                .run(move |state| state.touch(id, &[TouchChange::Motion { id: point, at }]))
                .await?;
            if result.is_err() {
                break;
            }
        }
        let commits = self
            .driver
            .run(move |state| {
                // Fails only if the window or the touchscreen is gone, which lifted it
                let _ = state.touch(id, &[TouchChange::Up { id: point }]);
                state.tessera().commits(id)
            })
            .await?;
        if result.is_ok() && self.settle {
            self.driver.settle(id, commits).await?;
        }
        Ok(result.map_err(|err| err.to_string()))
    }

    /// Begins a touchpad gesture, or continues the one in progress if it is of the
    /// same kind, sends its updates in steps, waits, and ends it if asked to.
    async fn gesture(
        &self,
        id: WindowId,
        at: Option<Position>,
        style: GestureStyle,
    ) -> Result<Outcome, Stopped> {
        let begun = self
            .driver
            .run(move |state| {
                let active = state.tessera().gesture();
                if let Some(active) = active {
                    if active.kind != style.kind {
                        return Err(InputError::GestureInProgress(active.kind));
                    }
                    if style.fingers.is_some_and(|n| n != active.fingers) {
                        return Err(InputError::GestureFingers {
                            kind: active.kind,
                            fingers: active.fingers,
                        });
                    }
                }
                state.point_at(id, at)?;
                match active {
                    Some(active) => Ok(active.scale),
                    None => {
                        let gesture = Gesture::Begin {
                            kind: style.kind,
                            fingers: style.fingers(),
                        };
                        state.pointer_gesture(id, gesture)?;
                        Ok(1.0)
                    }
                }
            })
            .await?;
        let start_scale = match begun {
            Ok(scale) => scale,
            Err(err) => return Ok(Err(err.to_string())),
        };
        let mut result = Ok(());
        for update in style.updates(start_scale) {
            tokio::time::sleep(STEP_DELAY).await;
            result = self
                .driver
                .run(move |state| state.pointer_gesture(id, update))
                .await?;
            if result.is_err() {
                break;
            }
        }
        if result.is_ok() {
            tokio::time::sleep(style.wait).await;
        }
        let commits = self
            .driver
            .run(move |state| {
                // Also after a failed update, in case the gesture is still on; the
                // first error is the one reported
                if let Some(cancelled) = style.end {
                    let ended = state.pointer_gesture(id, Gesture::End { cancelled });
                    if result.is_ok() {
                        result = ended;
                    }
                }
                (result, state.tessera().commits(id))
            })
            .await?;
        let (result, commits) = commits;
        if result.is_ok() && self.settle {
            self.driver.settle(id, commits).await?;
        }
        Ok(result.map_err(|err| err.to_string()))
    }

    async fn drag(
        &self,
        id: WindowId,
        from: Position,
        to: Position,
        button: MouseButton,
        steps: u32,
        modifiers: Option<String>,
    ) -> Result<Outcome, Stopped> {
        let pressed = self
            .driver
            .run(move |state| {
                let modifiers = parse_modifiers(state, &modifiers)?;
                // Interpolated in logical coordinates, which every position maps to
                let end = state.logical_position(id, to)?;
                state.focus_window(id)?;
                state.pointer_move(id, from)?;
                let start = state.pointer_logical(id)?;
                press_keys(state, &modifiers)?;
                if let Err(err) = state.pointer_button(button, ButtonState::Pressed) {
                    release_keys(state, &modifiers);
                    return Err(err);
                }
                Ok((modifiers, start, end))
            })
            .await?;
        let (modifiers, start, end) = match pressed {
            Ok(pressed) => pressed,
            Err(err) => return Ok(Err(err.to_string())),
        };

        // Move in steps, with time in between, so the app sees a drag (and has time to
        // start drag and drop) rather than a jump
        let mut result = Ok(());
        for step in 1..=steps.max(1) {
            tokio::time::sleep(STEP_DELAY).await;
            let t = f64::from(step) / f64::from(steps.max(1));
            result = self
                .driver
                .run(move |state| {
                    let position = Point::from((
                        start.x + (end.x - start.x) * t,
                        start.y + (end.y - start.y) * t,
                    ));
                    state.pointer_move(id, Position::Logical(position))
                })
                .await?;
            if result.is_err() {
                break;
            }
        }

        let commits = self
            .driver
            .run(move |state| {
                // Fails only if the window closed, which released the button
                let _ = state.pointer_button(button, ButtonState::Released);
                release_keys(state, &modifiers);
                state.tessera().commits(id)
            })
            .await?;
        if result.is_ok() && self.settle {
            self.driver.settle(id, commits).await?;
        }
        Ok(result.map_err(|err| err.to_string()))
    }

    async fn hold_key(
        &self,
        id: WindowId,
        combo: String,
        duration: Duration,
    ) -> Result<Outcome, Stopped> {
        let held = self
            .driver
            .run(move |state| {
                let keys = parse_key_combo(state, &combo)?;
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
        let driver = self.driver.clone();
        let commits = tokio::spawn(async move {
            tokio::time::sleep(duration).await;
            driver
                .run(move |state| {
                    state.release_held_keys(&keys);
                    state.tessera().commits(id)
                })
                .await
        })
        .await
        .map_err(|_| Stopped)??;
        if self.settle {
            self.driver.settle(id, commits).await?;
        }
        Ok(Ok(()))
    }
}

impl Driver {
    /// Gives a window keyboard focus and waits up to 500 ms for its focused text
    /// field, if it has one, to enable text input: clients do so after getting focus.
    pub(crate) async fn focus_text_input(&self, id: WindowId) -> Result<Outcome, Stopped> {
        let focused = self.run(move |state| state.focus_window(id)).await?;
        if let Err(err) = focused {
            return Ok(Err(err.to_string()));
        }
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
        Ok(Ok(()))
    }
}

/// How to scroll ([`Input::Scroll`]), beyond whole clicks of a mouse wheel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ScrollStyle {
    pub(crate) source: ScrollSource,
    /// Frames per click for wheels, as a high-resolution wheel sends them, or in all
    /// for finger and continuous scrolling (sent 10 ms apart).
    pub(crate) frames: u32,
    /// For finger and continuous scrolling: the distance in logical pixels, if not
    /// 15 per click.
    pub(crate) pixels: Option<f64>,
    /// For finger and continuous scrolling: whether to end with a stop (the fingers
    /// lifting).
    pub(crate) stop: bool,
    /// Natural scrolling: the content moves the other way than the fingers or wheel.
    pub(crate) inverted: bool,
}

impl Default for ScrollStyle {
    /// Whole wheel clicks.
    fn default() -> Self {
        Self {
            source: ScrollSource::Wheel,
            frames: 1,
            pixels: None,
            stop: true,
            inverted: false,
        }
    }
}

impl ScrollStyle {
    /// The frames of scrolling `clicks` on an axis, negative for up or left.
    fn frames(&self, axis: Axis, clicks: i32) -> Vec<Scroll> {
        let sign = f64::from(clicks.signum());
        let count = self.frames.max(1) as i32;
        let frame = |distance: f64, v120: i32, stop: bool| {
            let values = AxisScroll {
                distance,
                v120,
                stop,
            };
            let (horizontal, vertical) = match axis {
                Axis::Horizontal => (values, AxisScroll::default()),
                Axis::Vertical => (AxisScroll::default(), values),
            };
            Scroll {
                source: self.source,
                horizontal,
                vertical,
                inverted: self.inverted,
            }
        };
        match self.source {
            ScrollSource::Wheel | ScrollSource::WheelTilt => {
                // Each click split into frames whose 120ths add up to 120
                let click: Vec<Scroll> = (0..count)
                    .map(|i| {
                        let v120 = CLICK_V120 * (i + 1) / count - CLICK_V120 * i / count;
                        let distance = CLICK_PIXELS * f64::from(v120) / f64::from(CLICK_V120);
                        frame(distance * sign, v120 * clicks.signum(), false)
                    })
                    .collect();
                (0..clicks.unsigned_abs())
                    .flat_map(|_| click.iter().copied())
                    .collect()
            }
            ScrollSource::Finger | ScrollSource::Continuous => {
                let distance =
                    (self.pixels).unwrap_or(CLICK_PIXELS * f64::from(clicks.unsigned_abs()));
                let mut frames = Vec::new();
                if distance > 0.0 {
                    let total = f64::from(count);
                    frames.extend((0..count).map(|i| {
                        let i = f64::from(i);
                        let step = distance * (i + 1.0) / total - distance * i / total;
                        frame(step * sign, 0, false)
                    }));
                }
                if self.stop {
                    frames.push(frame(0.0, 0, true));
                }
                frames
            }
        }
    }
}

/// How to perform a touchpad gesture ([`Input::Gesture`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct GestureStyle {
    pub(crate) kind: GestureKind,
    /// How many fingers: by default 3 for a swipe (fewer scroll) and 2 otherwise.
    /// A gesture that goes on must have as many as it began with.
    pub(crate) fingers: Option<u32>,
    /// How far the fingers' center moves, in logical pixels (swipes and pinches).
    pub(crate) delta: Point<f64, Logical>,
    /// The factor a pinch scales by, from where this command starts.
    pub(crate) scale: f64,
    /// How far a pinch turns, in degrees clockwise.
    pub(crate) rotation: f64,
    /// Updates, 10 ms apart. A swipe or pinch that doesn't move sends none, nor does
    /// a hold.
    pub(crate) steps: u32,
    /// How long to wait after the updates, before the end.
    pub(crate) wait: Duration,
    /// Whether to end the gesture, and whether as cancelled.
    pub(crate) end: Option<bool>,
}

impl GestureStyle {
    /// A gesture that doesn't move, with the default fingers, 10 steps, no wait,
    /// and lifting at the end.
    pub(crate) fn new(kind: GestureKind) -> Self {
        Self {
            kind,
            fingers: None,
            delta: Point::default(),
            scale: 1.0,
            rotation: 0.0,
            steps: 10,
            wait: Duration::ZERO,
            end: Some(false),
        }
    }

    fn fingers(&self) -> u32 {
        self.fingers.unwrap_or(match self.kind {
            GestureKind::Swipe => 3,
            GestureKind::Pinch | GestureKind::Hold => 2,
        })
    }

    /// The updates, for a pinch from scale `start`.
    fn updates(&self, start: f64) -> Vec<Gesture> {
        let moves = self.delta != Point::default();
        let steps = self.steps.max(1);
        let total = f64::from(steps);
        let delta = Point::from((self.delta.x / total, self.delta.y / total));
        match self.kind {
            GestureKind::Swipe if moves => {
                (0..steps).map(|_| Gesture::SwipeUpdate { delta }).collect()
            }
            GestureKind::Pinch if moves || self.scale != 1.0 || self.rotation != 0.0 => (1..=steps)
                .map(|step| Gesture::PinchUpdate {
                    delta,
                    // The fingers' distance changes evenly
                    scale: start * (1.0 + (self.scale - 1.0) * f64::from(step) / total),
                    rotation: self.rotation / total,
                })
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// The modifier keys to hold for an action.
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
    use super::*;

    /// (distance, v120, stop) of each frame's vertical scroll.
    fn vertical(frames: &[Scroll]) -> Vec<(f64, i32, bool)> {
        (frames.iter())
            .map(|frame| {
                let v = frame.vertical;
                (v.distance, v.v120, v.stop)
            })
            .collect()
    }

    #[test]
    fn gesture_updates() {
        let pinch = GestureStyle {
            delta: Point::from((4.0, -2.0)),
            scale: 2.0,
            rotation: 90.0,
            steps: 2,
            ..GestureStyle::new(GestureKind::Pinch)
        };
        assert_eq!(pinch.fingers(), 2);
        assert_eq!(
            pinch.updates(1.5),
            [
                Gesture::PinchUpdate {
                    delta: Point::from((2.0, -1.0)),
                    scale: 2.25,
                    rotation: 45.0
                },
                Gesture::PinchUpdate {
                    delta: Point::from((2.0, -1.0)),
                    scale: 3.0,
                    rotation: 45.0
                },
            ]
        );
        // Turning alone is an update too
        let turn = GestureStyle {
            delta: Point::default(),
            scale: 1.0,
            steps: 1,
            ..pinch
        };
        assert_eq!(turn.updates(1.0).len(), 1);
        let swipe = GestureStyle {
            kind: GestureKind::Swipe,
            ..pinch
        };
        assert_eq!(swipe.fingers(), 3);
        assert_eq!(
            swipe.updates(1.0),
            [Gesture::SwipeUpdate {
                delta: Point::from((2.0, -1.0))
            }; 2]
        );
        // Without moving, or holding, nothing
        let still = GestureStyle {
            delta: Point::default(),
            ..swipe
        };
        assert_eq!(still.updates(1.0), []);
        let hold = GestureStyle {
            kind: GestureKind::Hold,
            ..pinch
        };
        assert_eq!(hold.updates(1.0), []);
    }

    #[test]
    fn scroll_frames() {
        let wheel = ScrollStyle::default();
        assert_eq!(
            vertical(&wheel.frames(Axis::Vertical, -2)),
            [(-15.0, -120, false), (-15.0, -120, false)]
        );
        // A high-resolution wheel's click
        let hires = ScrollStyle { frames: 3, ..wheel };
        assert_eq!(
            vertical(&hires.frames(Axis::Vertical, 1)),
            [(5.0, 40, false), (5.0, 40, false), (5.0, 40, false)]
        );
        let finger = ScrollStyle {
            source: ScrollSource::Finger,
            frames: 2,
            pixels: Some(50.0),
            inverted: true,
            ..wheel
        };
        let frames = finger.frames(Axis::Vertical, 1);
        assert_eq!(
            vertical(&frames),
            [(25.0, 0, false), (25.0, 0, false), (0.0, 0, true)]
        );
        assert!(frames.iter().all(|frame| frame.inverted
            && frame.source == ScrollSource::Finger
            && frame.horizontal == AxisScroll::default()));
        // 15 pixels a click, without a stop
        let frames = ScrollStyle {
            pixels: None,
            stop: false,
            ..finger
        }
        .frames(Axis::Horizontal, -2);
        let distances: Vec<f64> = frames.iter().map(|f| f.horizontal.distance).collect();
        assert_eq!(distances, [-15.0, -15.0]);
        // Just the stop
        let frames = ScrollStyle {
            pixels: Some(0.0),
            ..finger
        }
        .frames(Axis::Vertical, 1);
        assert_eq!(vertical(&frames), [(0.0, 0, true)]);
    }
}
