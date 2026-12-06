//! Input actions, shared by the MCP tools and the control socket: each is checked,
//! performed on the compositor thread through the agent layer, and settled.

use std::time::{Duration, Instant};

use smithay::{
    backend::input::{Axis, ButtonState, KeyState},
    input::keyboard::Keycode,
    utils::Point,
};

use super::{Driver, Stopped};
use crate::{
    MouseButton, WindowId,
    agent::{Agent, InputError, Position},
};

/// How long inserting text waits for the focused text field to enable text input,
/// and how often it checks.
const TEXT_INPUT_WAIT: Duration = Duration::from_millis(500);
const TEXT_INPUT_POLL: Duration = Duration::from_millis(20);

/// The time between the steps of a drag.
const DRAG_STEP_DELAY: Duration = Duration::from_millis(10);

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
    /// Scrolls `steps` wheel clicks, negative for up or left.
    Scroll {
        window: WindowId,
        at: Option<Position>,
        axis: Axis,
        steps: i32,
        modifiers: Option<String>,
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
            | Self::InsertText { window, .. }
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
            Self::Move { to, .. } => state.check_position(id, *to),
            Self::Button { at, .. } => check_at(state, at),
            Self::Type { text, .. } => Ok(crate::check_text(text)?),
            Self::Key { combos, .. } => {
                for combo in combos {
                    parse_key_combo(state, combo)?;
                }
                Ok(())
            }
            Self::HoldKey { combo, .. } => parse_key_combo(state, combo).map(|_| ()),
            // Whether a text field takes the text shows only once the window has focus
            Self::InsertText { .. } => Ok(()),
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
                modifiers,
            } => {
                run.input(window, move |state| {
                    let modifiers = parse_modifiers(state, &modifiers)?;
                    state.point_at(window, at)?;
                    press_keys(state, &modifiers)?;
                    let result = state.tessera_mut().pointer_scroll(axis, steps);
                    release_keys(state, &modifiers);
                    Ok(result?)
                })
                .await
            }
            Input::Type { window, text } => {
                run.input(window, move |state| {
                    state.focus_window(window)?;
                    Ok(state.tessera_mut().type_text(&text)?)
                })
                .await
            }
            Input::InsertText { window, text } => run.insert_text(window, text).await,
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
    /// it has one, and commits the text through the input method.
    async fn insert_text(&self, id: WindowId, text: String) -> Result<Outcome, Stopped> {
        let focused = self.driver.run(move |state| state.focus_window(id)).await?;
        if let Err(err) = focused {
            return Ok(Err(err.to_string()));
        }
        // A client enables text input in response to getting focus
        let deadline = Instant::now() + TEXT_INPUT_WAIT;
        while Instant::now() < deadline {
            let active = self
                .driver
                .run(move |state| state.text_input_window() == Some(id))
                .await?;
            if active {
                break;
            }
            tokio::time::sleep(TEXT_INPUT_POLL).await;
        }
        self.input(id, move |state| state.insert_text(id, &text))
            .await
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
            tokio::time::sleep(DRAG_STEP_DELAY).await;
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
