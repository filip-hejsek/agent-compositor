//! Input for agents: positions in screenshot pixels, and checks for mistakes.
//!
//! Pointer positions ([`Position`]) are given in the pixel space of the window's
//! last screenshot ([`Agent::screenshot`], for the MCP tools), of a screenshot kept by
//! ID ([`Agent::keep_screenshot`], for scripts), or in logical coordinates. Each
//! window remembers where the pointer last was in it. The window an action addresses
//! gets the keyboard focus and the pointer ([`Agent::point_at`]).
//!
//! While a mouse button is pressed, the pointer stays in its window: Smithay's implicit
//! grab keeps sending motion to the surface where the button went down, in the
//! coordinate space of that window; so does a touchpad gesture in progress, which
//! Smithay cancels when the pointer leaves its surface. While keys are held with [`Agent::hold_keys`],
//! the keyboard focus stays in its window, so the releases go where the presses went.
//! Pressing a pressed button and releasing a released one are errors too.

use std::{error::Error, fmt, ops::Range};

use smithay::{
    backend::input::{ButtonState, KeyState},
    input::keyboard::{Keycode, Keysym, xkb},
    utils::{Logical, Physical, Point, Scale, Size},
};

use super::{Agent, ScreenshotId};
use crate::{Gesture, GestureKind, InputDevice, MouseButton, WindowId};

/// A position in a window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Position {
    /// In the pixel space of the window's latest screenshot ([`Agent::screenshot`]).
    Latest(Point<f64, Physical>),
    /// In the pixel space of a screenshot kept with [`Agent::keep_screenshot`].
    Screenshot(ScreenshotId, Point<f64, Physical>),
    /// In logical coordinates relative to the window geometry's top-left corner, as
    /// the core takes them.
    Logical(Point<f64, Logical>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputError {
    NoSuchWindow(WindowId),
    /// The seat has no device of this kind.
    NoDevice(InputDevice),
    /// No touch point with this ID is down.
    NoTouchPoint(u32),
    /// The touch point is down already.
    TouchPointDown(u32),
    /// The touch point is down in another window.
    TouchPointElsewhere {
        id: u32,
        window: WindowId,
    },
    /// A position was given, but there is no screenshot it could refer to.
    NoScreenshot,
    /// The window changed size or scale since its last screenshot.
    Resized,
    /// The position is outside the last screenshot.
    OutOfBounds {
        width: u32,
        height: u32,
    },
    /// No screenshot was kept with this ID, or its window has closed.
    NoSuchScreenshot(ScreenshotId),
    /// The screenshot is of another window.
    OtherWindow {
        screenshot: ScreenshotId,
        window: WindowId,
    },
    /// A logical position is outside the window and its popups, of this logical
    /// size; zero if the window hasn't drawn yet.
    OutsideWindow {
        width: u32,
        height: u32,
    },
    /// The pointer was never in the window, so it has no position to return to.
    NoPointer,
    UnknownKey(String),
    /// The key exists, but the keyboard has no key that produces it.
    KeyNotOnKeyboard(String),
    /// Text contains a control character that can't be typed.
    ControlCharacter(char),
    /// No text field in the window takes text from the input method now.
    NoTextInput,
    /// The pointer can't leave this window while a mouse button is pressed in it.
    ButtonHeld(WindowId),
    /// The keyboard focus can't leave this window while keys are held in it.
    KeysHeld(WindowId),
    /// The button is pressed already.
    ButtonPressed(MouseButton),
    /// The button isn't pressed, so it can't be released.
    ButtonNotPressed(MouseButton),
    /// No touchpad gesture is in progress.
    NoGesture,
    /// A touchpad gesture of this kind is in progress.
    GestureInProgress(GestureKind),
    /// The pointer can't leave this window while a touchpad gesture is in progress
    /// in it.
    GestureHeld(WindowId),
    /// The gesture in progress has another number of fingers.
    GestureFingers {
        kind: GestureKind,
        fingers: u32,
    },
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSuchWindow(id) => write!(f, "no window with ID {id}"),
            Self::NoDevice(device) => write!(f, "no {device} is plugged in"),
            Self::NoTouchPoint(id) => write!(f, "touch point {id} is not down"),
            Self::TouchPointDown(id) => write!(f, "touch point {id} is down already"),
            Self::TouchPointElsewhere { id, window } => {
                write!(f, "touch point {id} is down in window {window}")
            }
            Self::NoScreenshot => {
                write!(
                    f,
                    "no screenshot of the window yet; take one to get coordinates"
                )
            }
            Self::Resized => write!(
                f,
                "the window was resized since its last screenshot; take a new screenshot"
            ),
            Self::OutOfBounds { width, height } => write!(
                f,
                "position is outside the window's last screenshot ({width}×{height})"
            ),
            Self::NoSuchScreenshot(id) => write!(
                f,
                "no screenshot with ID {id} (screenshots of closed windows are forgotten)"
            ),
            Self::OtherWindow { screenshot, window } => {
                write!(f, "screenshot {screenshot} is of window {window}")
            }
            Self::OutsideWindow { width: 0, .. } => {
                write!(f, "the window hasn't drawn yet")
            }
            Self::OutsideWindow { width, height } => write!(
                f,
                "position is outside the window ({width}×{height} logical pixels)"
            ),
            Self::NoPointer => write!(
                f,
                "the pointer has not been in this window yet; move it there first"
            ),
            Self::UnknownKey(name) => write!(f, "unknown key {name:?}"),
            Self::KeyNotOnKeyboard(name) => write!(f, "key {name:?} is not on the keyboard"),
            Self::ControlCharacter(c) => write!(f, "cannot type control character {c:?}"),
            Self::NoTextInput => write!(
                f,
                "no text field in the window takes text from an input method: none is \
                 focused, or the app doesn't support text input; use type instead"
            ),
            Self::ButtonHeld(id) => write!(
                f,
                "a mouse button is pressed in window {id}; release it there first"
            ),
            Self::KeysHeld(id) => write!(
                f,
                "keys are held in window {id}; wait until they are released"
            ),
            Self::ButtonPressed(button) => {
                write!(f, "the {} button is pressed already", button.name())
            }
            Self::ButtonNotPressed(button) => {
                write!(f, "the {} button isn't pressed", button.name())
            }
            Self::NoGesture => write!(f, "no touchpad gesture is in progress"),
            Self::GestureInProgress(kind) => write!(f, "a {kind} gesture is in progress"),
            Self::GestureHeld(id) => write!(
                f,
                "a touchpad gesture is in progress in window {id}; end it there first"
            ),
            Self::GestureFingers { kind, fingers } => {
                write!(f, "the {kind} gesture in progress has {fingers} fingers")
            }
        }
    }
}

impl Error for InputError {}

impl From<crate::InputError> for InputError {
    fn from(err: crate::InputError) -> Self {
        match err {
            crate::InputError::NoSuchWindow(id) => Self::NoSuchWindow(id),
            crate::InputError::NoDevice(device) => Self::NoDevice(device),
            crate::InputError::NoTouchPoint(id) => Self::NoTouchPoint(id),
            crate::InputError::ControlCharacter(c) => Self::ControlCharacter(c),
            crate::InputError::NoTextInput => Self::NoTextInput,
            crate::InputError::NoGesture => Self::NoGesture,
            crate::InputError::GestureInProgress(kind) => Self::GestureInProgress(kind),
        }
    }
}

/// Input state of one window.
#[derive(Debug, Default)]
pub(super) struct WindowInput {
    /// The window as it was at its last screenshot.
    pub(super) screenshot: Option<ScreenshotFrame>,
    /// The pointer's last position in the window, relative to the top-left corner of
    /// the window geometry.
    pointer: Option<Point<f64, Logical>>,
}

/// What screenshot coordinates of a window refer to.
#[derive(Debug, Clone, Copy)]
pub(super) struct ScreenshotFrame {
    pub(super) image_size: Size<i32, Physical>,
    pub(super) geometry_size: Size<i32, Logical>,
    /// The output's scale when the screenshot was taken.
    pub(super) output_scale: f64,
    /// Screenshot pixels per logical pixel, on each axis: the output's scale, times
    /// the factor the screenshot was scaled down by.
    pub(super) scale: Scale<f64>,
}

/// The state of the seat's pointer and keyboard that limits where input can go,
/// besides the pressed buttons, which the core knows ([`crate::Tessera::pressed_buttons`]).
#[derive(Debug, Default)]
pub(super) struct SeatInput {
    /// The window the pointer is in, where the pressed buttons are pressed.
    pointer_window: Option<WindowId>,
    /// The window keys are held in by [`Agent::hold_keys`], and how many holds there
    /// are.
    key_holds: Option<(WindowId, u32)>,
}

impl SeatInput {
    /// Whether the pointer can move to a window, with these buttons pressed and
    /// maybe a touchpad gesture in progress.
    fn check_pointer(
        &self,
        id: WindowId,
        pressed: &[MouseButton],
        gesture: bool,
    ) -> Result<(), InputError> {
        match self.pointer_window {
            Some(window) if window != id && !pressed.is_empty() => {
                Err(InputError::ButtonHeld(window))
            }
            Some(window) if window != id && gesture => Err(InputError::GestureHeld(window)),
            _ => Ok(()),
        }
    }

    /// Whether the keyboard focus can move to a window.
    fn check_focus(&self, id: WindowId) -> Result<(), InputError> {
        match self.key_holds {
            Some((window, _)) if window != id => Err(InputError::KeysHeld(window)),
            _ => Ok(()),
        }
    }

    fn add_key_hold(&mut self, id: WindowId) {
        match &mut self.key_holds {
            Some((_, count)) => *count += 1,
            None => self.key_holds = Some((id, 1)),
        }
    }

    fn remove_key_hold(&mut self) {
        if let Some((_, count)) = &mut self.key_holds {
            *count -= 1;
            if *count == 0 {
                self.key_holds = None;
            }
        }
    }
}

impl Agent {
    /// Remembers what a screenshot of a window covered, so later pointer positions
    /// can be mapped to it: an image of `image_size` showing `logical_size` of the
    /// window.
    pub(super) fn record_screenshot(
        &mut self,
        id: WindowId,
        image_size: Size<i32, Physical>,
        logical_size: Size<f64, Logical>,
    ) {
        let Some(frame) = self.screenshot_frame_for(id, image_size, logical_size) else {
            return;
        };
        // Windows that are gone don't need their state any more
        let tessera = &self.tessera;
        self.windows.retain(|&id, _| tessera.window(id).is_some());
        self.windows.entry(id).or_default().screenshot = Some(frame);
    }

    /// What coordinates in a screenshot of a window refer to: an image of
    /// `image_size` showing `logical_size` of the window.
    pub(super) fn screenshot_frame_for(
        &self,
        id: WindowId,
        image_size: Size<i32, Physical>,
        logical_size: Size<f64, Logical>,
    ) -> Option<ScreenshotFrame> {
        let window = self.tessera.window(id)?;
        Some(ScreenshotFrame {
            image_size,
            geometry_size: window.geometry().size,
            output_scale: self.output_scale(),
            scale: Scale {
                x: image_size.w as f64 / logical_size.w,
                y: image_size.h as f64 / logical_size.h,
            },
        })
    }

    /// Releases the mouse buttons pressed in the pointer's window if it was destroyed,
    /// so the pointer can move on. (The core forgets a gesture there by itself.)
    fn release_buttons_of_closed_window(&mut self) {
        let Some(id) = self.seat.pointer_window else {
            return;
        };
        if self.tessera.window(id).is_none() {
            for button in self.tessera.pressed_buttons().to_vec() {
                let _ = self.tessera.pointer_button(button, ButtonState::Released);
            }
            self.seat.pointer_window = None;
        }
    }

    pub(super) fn check_window(&self, id: WindowId) -> Result<(), InputError> {
        match self.tessera.window(id) {
            Some(_) => Ok(()),
            None => Err(InputError::NoSuchWindow(id)),
        }
    }

    /// Gives a window keyboard focus. Keys go to whatever has focus inside it.
    ///
    /// Fails while keys are held in another window.
    pub fn focus_window(&mut self, id: WindowId) -> Result<(), InputError> {
        self.check_window(id)?;
        self.seat.check_focus(id)?;
        Ok(self.tessera.focus_window(id)?)
    }

    /// The window whose focused text field takes text from the input method, if any.
    pub fn text_input_window(&self) -> Option<WindowId> {
        self.tessera.text_input()?.window
    }

    /// Inserts text literally into the focused text field of a window that has
    /// keyboard focus, as an input method does ([`Tessera::commit_text`]).
    ///
    /// Fails with [`InputError::NoTextInput`] if no text field there takes text from
    /// the input method.
    ///
    /// [`Tessera::commit_text`]: crate::Tessera::commit_text
    pub fn insert_text(&mut self, id: WindowId, text: &str) -> Result<(), InputError> {
        self.check_window(id)?;
        if self.text_input_window() != Some(id) {
            return Err(InputError::NoTextInput);
        }
        Ok(self.tessera.commit_text(text)?)
    }

    /// Shows text being composed in the focused text field of a window that has
    /// keyboard focus, as an input method does ([`Tessera::set_preedit`]), with a
    /// cursor or selection as a byte range of it. Empty text removes it.
    ///
    /// Fails with [`InputError::NoTextInput`] if no text field there takes text from
    /// the input method.
    ///
    /// [`Tessera::set_preedit`]: crate::Tessera::set_preedit
    pub fn set_preedit(
        &mut self,
        id: WindowId,
        text: &str,
        cursor: Option<Range<usize>>,
    ) -> Result<(), InputError> {
        self.check_window(id)?;
        if self.text_input_window() != Some(id) {
            return Err(InputError::NoTextInput);
        }
        Ok(self.tessera.set_preedit(text, cursor)?)
    }

    /// Gives a window keyboard focus and puts the pointer in it: at `position` (as for
    /// [`Agent::pointer_move`]), or back where it last was in the window.
    pub fn point_at(&mut self, id: WindowId, position: Option<Position>) -> Result<(), InputError> {
        self.focus_window(id)?;
        match position {
            Some(position) => self.pointer_move(id, position),
            None => self.pointer_reenter(id),
        }
    }

    /// Moves the pointer to a position in a window.
    ///
    /// Fails while a mouse button is pressed in another window.
    pub fn pointer_move(&mut self, id: WindowId, position: Position) -> Result<(), InputError> {
        self.check_window(id)?;
        self.release_buttons_of_closed_window();
        self.check_pointer(id)?;
        let position = self.logical_position(id, position)?;
        self.move_pointer(id, position)
    }

    /// Checks a position as [`Agent::pointer_move`] would, without moving anything:
    /// the window exists, and the position is inside the screenshot it refers to,
    /// which is still valid, or inside the window.
    pub fn check_position(&self, id: WindowId, position: Position) -> Result<(), InputError> {
        self.logical_position(id, position).map(|_| ())
    }

    /// A position in a window as a logical one, if it is valid (as for
    /// [`Agent::check_position`]).
    pub fn logical_position(
        &self,
        id: WindowId,
        position: Position,
    ) -> Result<Point<f64, Logical>, InputError> {
        self.check_window(id)?;
        let (frame, position) = match position {
            Position::Latest(position) => (self.screenshot_frame(id)?, position),
            Position::Screenshot(shot, position) => (self.kept_frame(id, shot)?, position),
            Position::Logical(position) => {
                let size = (self.tessera.screenshot_size(id)).map_or_else(Size::default, |size| {
                    size.to_f64().to_logical(self.output_scale())
                });
                if position.x < 0.0
                    || position.y < 0.0
                    || position.x >= size.w
                    || position.y >= size.h
                {
                    return Err(InputError::OutsideWindow {
                        width: size.w.ceil() as u32,
                        height: size.h.ceil() as u32,
                    });
                }
                return Ok(position);
            }
        };
        let size = frame.image_size.to_f64();
        if position.x < 0.0 || position.y < 0.0 || position.x >= size.w || position.y >= size.h {
            return Err(InputError::OutOfBounds {
                width: frame.image_size.w as u32,
                height: frame.image_size.h as u32,
            });
        }
        Ok(position.to_logical(frame.scale))
    }

    /// The window's last screenshot, if coordinates in it are still valid: the window
    /// exists and hasn't changed size or scale since.
    pub(super) fn screenshot_frame(&self, id: WindowId) -> Result<ScreenshotFrame, InputError> {
        let frame = self
            .windows
            .get(&id)
            .and_then(|input| input.screenshot)
            .ok_or(InputError::NoScreenshot)?;
        self.check_frame(id, frame)
    }

    /// A kept screenshot of a window, if coordinates in it are still valid.
    pub(super) fn kept_frame(
        &self,
        id: WindowId,
        shot: ScreenshotId,
    ) -> Result<ScreenshotFrame, InputError> {
        let &(window, frame) = (self.kept.get(&shot)).ok_or(InputError::NoSuchScreenshot(shot))?;
        if window != id {
            return Err(InputError::OtherWindow {
                screenshot: shot,
                window,
            });
        }
        self.check_frame(id, frame)
    }

    /// The frame, if the window exists and hasn't changed size or scale since.
    fn check_frame(
        &self,
        id: WindowId,
        frame: ScreenshotFrame,
    ) -> Result<ScreenshotFrame, InputError> {
        let window = self
            .tessera
            .window(id)
            .ok_or(InputError::NoSuchWindow(id))?;
        if window.geometry().size != frame.geometry_size
            || self.output_scale() != frame.output_scale
        {
            return Err(InputError::Resized);
        }
        Ok(frame)
    }

    /// Moves the pointer back to where it last was in a window, for example after it
    /// was used in another window.
    ///
    /// Fails while a mouse button is pressed in another window.
    pub fn pointer_reenter(&mut self, id: WindowId) -> Result<(), InputError> {
        self.check_window(id)?;
        self.release_buttons_of_closed_window();
        self.check_pointer(id)?;
        let position = self
            .windows
            .get(&id)
            .and_then(|input| input.pointer)
            .ok_or(InputError::NoPointer)?;
        // Also picks the surface under the pointer again, in case it changed
        self.move_pointer(id, position)
    }

    /// Whether the pointer can move to a window: not while a mouse button is pressed
    /// or a touchpad gesture is in progress in another.
    fn check_pointer(&self, id: WindowId) -> Result<(), InputError> {
        let gesture = self.tessera.gesture().is_some();
        (self.seat).check_pointer(id, self.tessera.pressed_buttons(), gesture)
    }

    /// Sends an event of a touchpad gesture ([`Tessera::pointer_gesture`]) where the
    /// pointer is in a window, which must be the pointer's window: put it there first
    /// with [`Agent::point_at`]. While the gesture is in progress, the pointer can't
    /// leave the window.
    ///
    /// [`Tessera::pointer_gesture`]: crate::Tessera::pointer_gesture
    pub fn pointer_gesture(&mut self, id: WindowId, gesture: Gesture) -> Result<(), InputError> {
        self.check_window(id)?;
        self.tessera.require_device(InputDevice::Pointer)?;
        match self.seat.pointer_window {
            Some(window) if window == id => {}
            Some(window) if self.tessera.gesture().is_some() => {
                return Err(InputError::GestureHeld(window));
            }
            _ => return Err(InputError::NoPointer),
        }
        Ok(self.tessera.pointer_gesture(gesture)?)
    }

    /// `position` is relative to the top-left corner of the window geometry.
    fn move_pointer(
        &mut self,
        id: WindowId,
        position: Point<f64, Logical>,
    ) -> Result<(), InputError> {
        self.tessera.pointer_move(id, position)?;
        self.windows.entry(id).or_default().pointer = Some(position);
        self.seat.pointer_window = Some(id);
        Ok(())
    }

    /// The pointer's last position in a window, in the pixel space of the window's
    /// last screenshot (or at the output's scale, if it has none).
    pub fn pointer_position(&self, id: WindowId) -> Result<Point<f64, Physical>, InputError> {
        let position = self.pointer_logical(id)?;
        let scale = (self.windows.get(&id))
            .and_then(|input| input.screenshot)
            .map_or_else(|| self.output_scale().into(), |frame| frame.scale);
        Ok(position.to_physical(scale))
    }

    /// The pointer's last position in a window, in logical coordinates.
    pub fn pointer_logical(&self, id: WindowId) -> Result<Point<f64, Logical>, InputError> {
        self.check_window(id)?;
        (self.windows.get(&id))
            .and_then(|input| input.pointer)
            .ok_or(InputError::NoPointer)
    }

    /// A logical position in a window, in the pixel space of a kept screenshot of it.
    pub fn to_screenshot(
        &self,
        id: WindowId,
        shot: ScreenshotId,
        position: Point<f64, Logical>,
    ) -> Result<Point<f64, Physical>, InputError> {
        Ok(position.to_physical(self.kept_frame(id, shot)?.scale))
    }

    /// Presses or releases a mouse button, wherever the pointer is.
    ///
    /// Fails if the button is pressed already, or released but not pressed.
    pub fn pointer_button(
        &mut self,
        button: MouseButton,
        state: ButtonState,
    ) -> Result<(), InputError> {
        self.release_buttons_of_closed_window();
        let pressed = self.tessera.pressed_buttons().contains(&button);
        match (state, pressed) {
            (ButtonState::Pressed, true) => return Err(InputError::ButtonPressed(button)),
            (ButtonState::Released, false) => return Err(InputError::ButtonNotPressed(button)),
            _ => {}
        }
        Ok(self.tessera.pointer_button(button, state)?)
    }

    /// The keys to press, in order, for a key or a combination like `ctrl+shift+t`.
    ///
    /// Keys are X keysym names such as `Return`, `Tab` or `a`, or single characters,
    /// or aliases such as `ctrl` and `enter`, as in the computer use tool. Modifiers
    /// are `shift`, `ctrl`, `alt` and `super`. Shift is added when a key needs it, so
    /// `A` is Shift and the A key. An empty string has no keys.
    pub fn parse_keys(&mut self, combo: &str) -> Result<Vec<Keycode>, InputError> {
        let shift = self
            .tessera
            .find_key(Keysym::Shift_L)
            .map(|key| key.keycode);
        let mut keys = Vec::new();
        for name in key_names(combo) {
            let keysym = keysym_from_name(name)?;
            let key = self
                .tessera
                .find_key(keysym)
                .ok_or_else(|| InputError::KeyNotOnKeyboard(name.into()))?;
            let shift = shift.filter(|_| key.shift);
            for keycode in shift.into_iter().chain([key.keycode]) {
                if !keys.contains(&keycode) {
                    keys.push(keycode);
                }
            }
        }
        Ok(keys)
    }

    /// Gives a window keyboard focus and presses keys in it, until
    /// [`Agent::release_held_keys`]. Meanwhile the keyboard focus can't move to
    /// another window, so the releases go to the same window as the presses. Holds in
    /// the same window can overlap.
    pub fn hold_keys(&mut self, id: WindowId, keys: &[Keycode]) -> Result<(), InputError> {
        self.focus_window(id)?;
        for &key in keys {
            self.tessera.key(key, KeyState::Pressed)?;
        }
        self.seat.add_key_hold(id);
        Ok(())
    }

    /// Releases keys pressed with [`Agent::hold_keys`], in reverse order, even if
    /// their window has closed since.
    pub fn release_held_keys(&mut self, keys: &[Keycode]) {
        for &key in keys.iter().rev() {
            // Without a keyboard, its keys were released when it was unplugged
            let _ = self.tessera.key(key, KeyState::Released);
        }
        self.seat.remove_key_hold();
    }
}

/// Splits a key combination like `ctrl+shift+t` into key names. A `+` at the end is
/// the plus key, so `ctrl++` is Ctrl and plus.
fn key_names(combo: &str) -> Vec<&str> {
    let (modifiers, key) = if combo == "+" {
        ("", "+")
    } else if let Some(modifiers) = combo.strip_suffix("++") {
        (modifiers, "+")
    } else {
        combo.rsplit_once('+').unwrap_or(("", combo))
    };
    modifiers
        .split('+')
        .chain([key])
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect()
}

/// Aliases for keys whose keysym names are hard to guess.
const KEY_ALIASES: &[(&str, Keysym)] = &[
    ("shift", Keysym::Shift_L),
    ("ctrl", Keysym::Control_L),
    ("control", Keysym::Control_L),
    ("alt", Keysym::Alt_L),
    ("super", Keysym::Super_L),
    ("meta", Keysym::Super_L),
    ("win", Keysym::Super_L),
    ("cmd", Keysym::Super_L),
    ("enter", Keysym::Return),
    ("esc", Keysym::Escape),
    ("del", Keysym::Delete),
    ("ins", Keysym::Insert),
    ("pageup", Keysym::Page_Up),
    ("pagedown", Keysym::Page_Down),
    ("pgup", Keysym::Page_Up),
    ("pgdn", Keysym::Page_Down),
];

fn keysym_from_name(name: &str) -> Result<Keysym, InputError> {
    if let Some((_, keysym)) = KEY_ALIASES
        .iter()
        .find(|(alias, _)| alias.eq_ignore_ascii_case(name))
    {
        return Ok(*keysym);
    }
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Ok(xkb::utf32_to_keysym(c as u32));
    }
    [xkb::KEYSYM_NO_FLAGS, xkb::KEYSYM_CASE_INSENSITIVE]
        .into_iter()
        .map(|flags| xkb::keysym_from_name(name, flags))
        .find(|keysym| keysym.raw() != 0)
        .ok_or_else(|| InputError::UnknownKey(name.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_button_keeps_pointer_in_window() {
        let (a, b) = (WindowId(1), WindowId(2));
        let seat = SeatInput {
            pointer_window: Some(a),
            ..Default::default()
        };
        assert_eq!(seat.check_pointer(b, &[], false), Ok(()));
        let pressed = [MouseButton::Left];
        assert_eq!(seat.check_pointer(a, &pressed, false), Ok(()));
        assert_eq!(
            seat.check_pointer(b, &pressed, false),
            Err(InputError::ButtonHeld(a))
        );
        // So does a touchpad gesture
        assert_eq!(seat.check_pointer(a, &[], true), Ok(()));
        assert_eq!(
            seat.check_pointer(b, &[], true),
            Err(InputError::GestureHeld(a))
        );
    }

    #[test]
    fn held_keys_keep_focus_in_window() {
        let (a, b) = (WindowId(1), WindowId(2));
        let mut seat = SeatInput::default();
        assert_eq!(seat.check_focus(b), Ok(()));
        seat.add_key_hold(a);
        seat.add_key_hold(a);
        assert_eq!(seat.check_focus(a), Ok(()));
        assert_eq!(seat.check_focus(b), Err(InputError::KeysHeld(a)));
        seat.remove_key_hold();
        assert_eq!(seat.check_focus(b), Err(InputError::KeysHeld(a)));
        seat.remove_key_hold();
        assert_eq!(seat.check_focus(b), Ok(()));
    }

    #[test]
    fn combos() {
        assert_eq!(key_names("Return"), ["Return"]);
        assert_eq!(key_names("ctrl+shift+t"), ["ctrl", "shift", "t"]);
        assert_eq!(key_names("ctrl + s"), ["ctrl", "s"]);
        assert_eq!(key_names("+"), ["+"]);
        assert_eq!(key_names("ctrl++"), ["ctrl", "+"]);
        assert_eq!(key_names(""), [] as [&str; 0]);
    }

    #[test]
    fn keysym_names() {
        assert_eq!(keysym_from_name("Return"), Ok(Keysym::Return));
        assert_eq!(keysym_from_name("return"), Ok(Keysym::Return));
        assert_eq!(keysym_from_name("Enter"), Ok(Keysym::Return));
        assert_eq!(keysym_from_name("ctrl"), Ok(Keysym::Control_L));
        assert_eq!(keysym_from_name("a"), Ok(Keysym::a));
        assert_eq!(keysym_from_name("A"), Ok(Keysym::A));
        assert_eq!(keysym_from_name("+"), Ok(Keysym::plus));
        assert_eq!(keysym_from_name("F5"), Ok(Keysym::F5));
        assert_eq!(keysym_from_name("Page_Down"), Ok(Keysym::Page_Down));
        assert_eq!(
            keysym_from_name("NoSuchKey"),
            Err(InputError::UnknownKey("NoSuchKey".into()))
        );
    }
}
