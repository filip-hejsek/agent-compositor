//! Pointer and keyboard input to windows.
//!
//! There is one seat, so one pointer and one keyboard focus, shared by all windows.
//! Drivers move them to the window they act on: [`Tessera::focus_window`] for the
//! keyboard, [`Tessera::pointer_move`] or [`Tessera::pointer_reenter`] for the pointer.
//! Buttons, scrolling and keys then go to whatever has focus, like real input devices.
//!
//! Pointer positions are given in the pixel space of the window's last screenshot.
//!
//! While a mouse button is pressed, the pointer stays in its window: Smithay's implicit
//! grab keeps sending motion to the surface where the button went down, in the
//! coordinate space of that window. While keys are held with [`Tessera::hold_keys`],
//! the keyboard focus stays in its window, so the releases go where the presses went.

use std::{error::Error, fmt};

use smithay::{
    backend::input::{Axis, AxisSource, ButtonState, InputTime, KeyState},
    desktop::{Window, WindowSurfaceType},
    input::{
        keyboard::{FilterResult, Keycode, Keysym, xkb},
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
    },
    utils::{Logical, Physical, Point, SERIAL_COUNTER, Scale, Size},
};

use crate::{Tessera, WindowId};

/// Scroll distance of one wheel click, in logical pixels (the usual libinput value).
const SCROLL_STEP: f64 = 15.0;

/// Most keysyms [`smithay::input::keyboard::KeyboardHandle::inject_text_keysyms`]
/// handles in one call (it has one spare keycode for each).
const MAX_INJECTED_KEYSYMS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

impl MouseButton {
    fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }

    /// The Linux input event code (`BTN_LEFT` and so on).
    fn code(self) -> u32 {
        match self {
            Self::Left => 0x110,
            Self::Right => 0x111,
            Self::Middle => 0x112,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputError {
    NoSuchWindow(WindowId),
    /// A position was given, but there is no screenshot it could refer to.
    NoScreenshot,
    /// The window changed size or scale since its last screenshot.
    Resized,
    /// The position is outside the last screenshot.
    OutOfBounds {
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
    /// The pointer can't leave this window while a mouse button is pressed in it.
    ButtonHeld(WindowId),
    /// The keyboard focus can't leave this window while keys are held in it.
    KeysHeld(WindowId),
    /// The button is pressed already.
    ButtonPressed(MouseButton),
    /// The button isn't pressed, so it can't be released.
    ButtonNotPressed(MouseButton),
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSuchWindow(id) => write!(f, "no window with ID {id}"),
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
            Self::NoPointer => write!(
                f,
                "the pointer has not been in this window yet; move it there first"
            ),
            Self::UnknownKey(name) => write!(f, "unknown key {name:?}"),
            Self::KeyNotOnKeyboard(name) => write!(f, "key {name:?} is not on the keyboard"),
            Self::ControlCharacter(c) => write!(f, "cannot type control character {c:?}"),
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
        }
    }
}

impl Error for InputError {}

/// Input state of one window.
#[derive(Debug, Default)]
pub(crate) struct WindowInput {
    /// The window as it was at its last screenshot.
    screenshot: Option<ScreenshotFrame>,
    /// The pointer's last position in the window, relative to the top-left corner of
    /// the window geometry.
    pointer: Option<Point<f64, Logical>>,
}

/// What screenshot coordinates of a window refer to.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScreenshotFrame {
    pub(crate) image_size: Size<i32, Physical>,
    geometry_size: Size<i32, Logical>,
    /// The output's scale when the screenshot was taken.
    output_scale: f64,
    /// Screenshot pixels per logical pixel, on each axis: the output's scale, times
    /// the factor the screenshot was scaled down by.
    pub(crate) scale: Scale<f64>,
}

/// The state of the seat's pointer and keyboard that limits where input can go.
#[derive(Debug, Default)]
pub(crate) struct SeatInput {
    /// The window the pointer is in.
    pointer_window: Option<WindowId>,
    /// Mouse buttons that are pressed, in the pointer's window.
    pressed: Vec<MouseButton>,
    /// The window keys are held in by [`Tessera::hold_keys`], and how many holds there
    /// are.
    key_holds: Option<(WindowId, u32)>,
}

impl SeatInput {
    /// Whether the pointer can move to a window.
    fn check_pointer(&self, id: WindowId) -> Result<(), InputError> {
        match self.pointer_window {
            Some(window) if window != id && !self.pressed.is_empty() => {
                Err(InputError::ButtonHeld(window))
            }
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

    /// Records a button press or release, or says why it can't happen.
    fn button(&mut self, button: MouseButton, state: ButtonState) -> Result<(), InputError> {
        let index = self.pressed.iter().position(|&b| b == button);
        match (state, index) {
            (ButtonState::Pressed, None) => self.pressed.push(button),
            (ButtonState::Pressed, Some(_)) => return Err(InputError::ButtonPressed(button)),
            (ButtonState::Released, Some(index)) => {
                self.pressed.remove(index);
            }
            (ButtonState::Released, None) => return Err(InputError::ButtonNotPressed(button)),
        }
        Ok(())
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

/// A step of typing text.
enum TypeStep {
    /// A key on the keyboard, and whether Shift must be held for it.
    Key(Keycode, bool),
    /// Keysyms that aren't on the keyboard.
    Inject(Vec<Keysym>),
}

/// Checks that [`Tessera::type_text`] can type a text: it has no control characters
/// other than newlines and tabs.
pub fn check_text(text: &str) -> Result<(), InputError> {
    match text
        .chars()
        .find(|&c| c.is_control() && c != '\n' && c != '\t')
    {
        Some(c) => Err(InputError::ControlCharacter(c)),
        None => Ok(()),
    }
}

impl Tessera {
    /// Remembers what a screenshot of a window covered, so later pointer positions
    /// can be mapped to it: an image of `image_size` showing `logical_size` of the
    /// window.
    pub(crate) fn record_screenshot(
        &mut self,
        id: WindowId,
        image_size: Size<i32, Physical>,
        logical_size: Size<f64, Logical>,
    ) {
        let Some(window) = self.window(id) else {
            return;
        };
        let frame = ScreenshotFrame {
            image_size,
            geometry_size: window.geometry().size,
            output_scale: self.output.current_scale().fractional_scale(),
            scale: Scale {
                x: image_size.w as f64 / logical_size.w,
                y: image_size.h as f64 / logical_size.h,
            },
        };
        self.window_input.entry(id).or_default().screenshot = Some(frame);
    }

    /// Forgets the input state of a destroyed window, and releases the mouse buttons
    /// pressed in it, so the pointer can move on.
    pub(crate) fn forget_window_input(&mut self, id: WindowId) {
        self.window_input.remove(&id);
        if self.seat_input.pointer_window == Some(id) {
            for button in std::mem::take(&mut self.seat_input.pressed) {
                self.send_button(button, ButtonState::Released);
            }
            self.seat_input.pointer_window = None;
        }
    }

    fn existing_window(&self, id: WindowId) -> Result<Window, InputError> {
        self.window(id).cloned().ok_or(InputError::NoSuchWindow(id))
    }

    /// Gives a window keyboard focus. Keys go to whatever has focus inside it.
    ///
    /// Fails while keys are held in another window.
    pub fn focus_window(&mut self, id: WindowId) -> Result<(), InputError> {
        let window = self.existing_window(id)?;
        self.seat_input.check_focus(id)?;
        let surface = window.toplevel().unwrap().wl_surface().clone();
        let keyboard = self.seat.get_keyboard().unwrap();
        if keyboard.current_focus().as_ref() != Some(&surface) {
            keyboard.set_focus(self, Some(surface), SERIAL_COUNTER.next_serial());
        }
        Ok(())
    }

    /// Moves the pointer to a position in a window, in the pixel space of the window's
    /// last screenshot.
    ///
    /// Fails while a mouse button is pressed in another window.
    pub fn pointer_move(
        &mut self,
        id: WindowId,
        position: Point<f64, Physical>,
    ) -> Result<(), InputError> {
        let window = self.existing_window(id)?;
        self.seat_input.check_pointer(id)?;
        let frame = self.checked_frame(id, &window, position)?;
        self.move_pointer(id, &window, position.to_logical(frame.scale));
        Ok(())
    }

    /// Checks a position as [`Tessera::pointer_move`] would, without moving anything:
    /// the window exists, and the position is inside its last screenshot, which is
    /// still valid.
    pub fn check_position(
        &self,
        id: WindowId,
        position: Point<f64, Physical>,
    ) -> Result<(), InputError> {
        let window = self.existing_window(id)?;
        self.checked_frame(id, &window, position).map(|_| ())
    }

    /// The window's last screenshot, if it is still valid and contains `position`.
    fn checked_frame(
        &self,
        id: WindowId,
        window: &Window,
        position: Point<f64, Physical>,
    ) -> Result<ScreenshotFrame, InputError> {
        let frame = self.screenshot_frame(id, window)?;
        let size = frame.image_size.to_f64();
        if position.x < 0.0 || position.y < 0.0 || position.x >= size.w || position.y >= size.h {
            return Err(InputError::OutOfBounds {
                width: frame.image_size.w as u32,
                height: frame.image_size.h as u32,
            });
        }
        Ok(frame)
    }

    /// The window's last screenshot, if coordinates in it are still valid: the window
    /// hasn't changed size or scale since.
    pub(crate) fn screenshot_frame(
        &self,
        id: WindowId,
        window: &Window,
    ) -> Result<ScreenshotFrame, InputError> {
        let frame = self
            .window_input
            .get(&id)
            .and_then(|input| input.screenshot)
            .ok_or(InputError::NoScreenshot)?;
        let scale = self.output.current_scale().fractional_scale();
        if window.geometry().size != frame.geometry_size || scale != frame.output_scale {
            return Err(InputError::Resized);
        }
        Ok(frame)
    }

    /// Moves the pointer back to where it last was in a window, for example after it
    /// was used in another window.
    ///
    /// Fails while a mouse button is pressed in another window.
    pub fn pointer_reenter(&mut self, id: WindowId) -> Result<(), InputError> {
        let window = self.existing_window(id)?;
        self.seat_input.check_pointer(id)?;
        let position = self
            .window_input
            .get(&id)
            .and_then(|input| input.pointer)
            .ok_or(InputError::NoPointer)?;
        // Also picks the surface under the pointer again, in case it changed
        self.move_pointer(id, &window, position);
        Ok(())
    }

    /// `position` is relative to the top-left corner of the window geometry.
    fn move_pointer(&mut self, id: WindowId, window: &Window, position: Point<f64, Logical>) {
        // Each window is its own little screen with the toplevel surface at (0, 0),
        // and the pointer's location is in the space of whichever window it is in
        let location = position + window.geometry().loc.to_f64();
        let focus = window
            .surface_under(location, WindowSurfaceType::ALL)
            .map(|(surface, origin)| (surface, origin.to_f64()));
        let pointer = self.seat.get_pointer().unwrap();
        let event = MotionEvent {
            location,
            serial: SERIAL_COUNTER.next_serial(),
            time: InputTime::now(),
        };
        pointer.motion(self, focus, &event);
        pointer.frame(self);
        self.window_input.entry(id).or_default().pointer = Some(position);
        self.seat_input.pointer_window = Some(id);
    }

    /// The pointer's last position in a window, in the pixel space of the window's
    /// last screenshot.
    pub fn pointer_position(&self, id: WindowId) -> Result<Point<f64, Physical>, InputError> {
        self.existing_window(id)?;
        let input = self.window_input.get(&id);
        let position = input
            .and_then(|input| input.pointer)
            .ok_or(InputError::NoPointer)?;
        // The pointer is only moved in screenshot coordinates, so there is a screenshot
        let scale = input.and_then(|input| input.screenshot).map_or_else(
            || self.output.current_scale().fractional_scale().into(),
            |frame| frame.scale,
        );
        Ok(position.to_physical(scale))
    }

    /// Presses or releases a mouse button, wherever the pointer is.
    ///
    /// Fails if the button is pressed already, or released but not pressed.
    pub fn pointer_button(
        &mut self,
        button: MouseButton,
        state: ButtonState,
    ) -> Result<(), InputError> {
        self.seat_input.button(button, state)?;
        self.send_button(button, state);
        Ok(())
    }

    fn send_button(&mut self, button: MouseButton, state: ButtonState) {
        let pointer = self.seat.get_pointer().unwrap();
        let event = ButtonEvent {
            serial: SERIAL_COUNTER.next_serial(),
            time: InputTime::now(),
            button: button.code(),
            state,
        };
        pointer.button(self, &event);
        pointer.frame(self);
    }

    /// Scrolls by `steps` wheel clicks, wherever the pointer is. Positive steps scroll
    /// down or right.
    pub fn pointer_scroll(&mut self, axis: Axis, steps: i32) {
        let pointer = self.seat.get_pointer().unwrap();
        // One frame per click, as a real wheel sends them
        for _ in 0..steps.unsigned_abs() {
            let sign = steps.signum();
            let frame = AxisFrame::new(InputTime::now())
                .source(AxisSource::Wheel)
                .value(axis, SCROLL_STEP * sign as f64)
                .v120(axis, 120 * sign);
            pointer.axis(self, frame);
            pointer.frame(self);
        }
    }

    /// The keys to press, in order, for a key or a combination like `ctrl+shift+t`.
    ///
    /// Keys are X keysym names such as `Return`, `Tab` or `a`, or single characters.
    /// Modifiers are `shift`, `ctrl`, `alt` and `super`. Shift is added when a key
    /// needs it, so `A` is Shift and the A key. An empty string has no keys.
    pub fn parse_keys(&mut self, combo: &str) -> Result<Vec<Keycode>, InputError> {
        let shift = self.find_key(Keysym::Shift_L).map(|(keycode, _)| keycode);
        let mut keys = Vec::new();
        for name in key_names(combo) {
            let keysym = keysym_from_name(name)?;
            let (keycode, needs_shift) = self
                .find_key(keysym)
                .ok_or_else(|| InputError::KeyNotOnKeyboard(name.into()))?;
            let shift = shift.filter(|_| needs_shift);
            for key in shift.into_iter().chain([keycode]) {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        Ok(keys)
    }

    /// Presses or releases a key, sending it to the window with keyboard focus.
    pub fn key(&mut self, keycode: Keycode, state: KeyState) {
        let keyboard = self.seat.get_keyboard().unwrap();
        keyboard.input(
            self,
            keycode,
            state,
            SERIAL_COUNTER.next_serial(),
            InputTime::now(),
            |_, _, _| FilterResult::<()>::Forward,
        );
    }

    /// Gives a window keyboard focus and presses keys in it, until
    /// [`Tessera::release_held_keys`]. Meanwhile the keyboard focus can't move to
    /// another window, so the releases go to the same window as the presses. Holds in
    /// the same window can overlap.
    pub fn hold_keys(&mut self, id: WindowId, keys: &[Keycode]) -> Result<(), InputError> {
        self.focus_window(id)?;
        for &key in keys {
            self.key(key, KeyState::Pressed);
        }
        self.seat_input.add_key_hold(id);
        Ok(())
    }

    /// Releases keys pressed with [`Tessera::hold_keys`], in reverse order, even if
    /// their window has closed since.
    pub fn release_held_keys(&mut self, keys: &[Keycode]) {
        for &key in keys.iter().rev() {
            self.key(key, KeyState::Released);
        }
        self.seat_input.remove_key_hold();
    }

    /// Types text into the window with keyboard focus.
    ///
    /// Characters on the keyboard are typed with their keys (and Shift if needed);
    /// others, including those only on keys above 255, are sent with a temporary
    /// keymap made for them. Newlines are typed as
    /// Return and tabs as Tab; other control characters are an error, and then nothing
    /// is typed.
    pub fn type_text(&mut self, text: &str) -> Result<(), InputError> {
        check_text(text)?;
        let shift = self.find_key(Keysym::Shift_L).map(|(keycode, _)| keycode);
        let mut steps = Vec::new();
        for c in text.chars() {
            let keysym = match c {
                '\n' => Keysym::Return,
                '\t' => Keysym::Tab,
                c if c.is_control() => return Err(InputError::ControlCharacter(c)),
                c => xkb::utf32_to_keysym(c as u32),
            };
            let key = self
                .find_key(keysym)
                .filter(|(keycode, _)| keycode.raw() <= 255);
            match (key, steps.last_mut()) {
                (Some((keycode, needs_shift)), _) => {
                    steps.push(TypeStep::Key(keycode, needs_shift))
                }
                (None, Some(TypeStep::Inject(keysyms))) if keysyms.len() < MAX_INJECTED_KEYSYMS => {
                    keysyms.push(keysym)
                }
                (None, _) => steps.push(TypeStep::Inject(vec![keysym])),
            }
        }

        let keyboard = self.seat.get_keyboard().unwrap();
        for step in steps {
            match step {
                TypeStep::Key(keycode, needs_shift) => {
                    let shift = shift.filter(|_| needs_shift);
                    if let Some(shift) = shift {
                        self.key(shift, KeyState::Pressed);
                    }
                    self.key(keycode, KeyState::Pressed);
                    self.key(keycode, KeyState::Released);
                    if let Some(shift) = shift {
                        self.key(shift, KeyState::Released);
                    }
                }
                TypeStep::Inject(keysyms) => {
                    keyboard.inject_text_keysyms(self, &keysyms, InputTime::now());
                }
            }
        }
        Ok(())
    }

    /// Finds the key that produces a keysym, and whether Shift must be held for it.
    fn find_key(&mut self, keysym: Keysym) -> Option<(Keycode, bool)> {
        let keyboard = self.seat.get_keyboard().unwrap();
        keyboard.with_xkb_state(self, |context| {
            let xkb = context.xkb().lock().unwrap();
            // SAFETY: the reference doesn't outlive `xkb`
            let keymap = unsafe { xkb.keymap() };
            find_key_in(keymap, xkb.active_layout().0, keysym)
        })
    }
}

/// Finds the key that produces a keysym in a layout, and whether Shift must be held
/// for it.
///
/// Keys with keycodes up to 255 are preferred, because some clients ignore the others
/// (X11 has no higher keycodes); then keys that need no Shift.
fn find_key_in(
    keymap: &xkb::Keymap,
    layout: xkb::LayoutIndex,
    keysym: Keysym,
) -> Option<(Keycode, bool)> {
    let shift_mask = 1 << keymap.mod_get_index(xkb::MOD_NAME_SHIFT);
    let mut candidates = Vec::new();
    for raw in keymap.min_keycode().raw()..=keymap.max_keycode().raw() {
        let keycode = Keycode::new(raw);
        for level in 0..keymap.num_levels_for_key(keycode, layout) {
            if !keymap
                .key_get_syms_by_level(keycode, layout, level)
                .contains(&keysym)
            {
                continue;
            }
            let mut masks = [0; 8];
            let count = keymap.key_get_mods_for_level(keycode, layout, level, &mut masks);
            let masks = &masks[..count];
            if masks.contains(&0) {
                candidates.push((keycode, false));
            } else if masks.contains(&shift_mask) {
                candidates.push((keycode, true));
            }
        }
    }
    candidates
        .into_iter()
        .min_by_key(|&(keycode, needs_shift)| (keycode.raw() > 255, needs_shift))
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
        let mut seat = SeatInput {
            pointer_window: Some(a),
            ..Default::default()
        };
        assert_eq!(seat.check_pointer(b), Ok(()));
        seat.button(MouseButton::Left, ButtonState::Pressed)
            .unwrap();
        assert_eq!(seat.check_pointer(a), Ok(()));
        assert_eq!(seat.check_pointer(b), Err(InputError::ButtonHeld(a)));
        assert_eq!(
            seat.button(MouseButton::Left, ButtonState::Pressed),
            Err(InputError::ButtonPressed(MouseButton::Left))
        );
        seat.button(MouseButton::Right, ButtonState::Pressed)
            .unwrap();
        seat.button(MouseButton::Left, ButtonState::Released)
            .unwrap();
        assert_eq!(seat.check_pointer(b), Err(InputError::ButtonHeld(a)));
        seat.button(MouseButton::Right, ButtonState::Released)
            .unwrap();
        assert_eq!(seat.check_pointer(b), Ok(()));
        assert_eq!(
            seat.button(MouseButton::Left, ButtonState::Released),
            Err(InputError::ButtonNotPressed(MouseButton::Left))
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
    fn keys_in_default_keymap() {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(
            &context,
            "",
            "",
            "us",
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .unwrap();
        let find = |keysym| find_key_in(&keymap, 0, keysym).map(|(k, shift)| (k.raw(), shift));
        // Evdev keycodes plus 8
        assert_eq!(find(Keysym::a), Some((38, false)));
        assert_eq!(find(Keysym::A), Some((38, true)));
        assert_eq!(find(Keysym::Return), Some((36, false)));
        // Also on a key above 255 that needs no Shift
        assert_eq!(find(Keysym::dollar), Some((13, true)));
        assert_eq!(find(Keysym::ecaron), None);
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
