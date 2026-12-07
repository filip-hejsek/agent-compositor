//! Pointer and keyboard input to windows.
//!
//! There is one seat, so one pointer and one keyboard focus, shared by all windows.
//! Input for a device the seat doesn't have ([`crate::InputDevice`]) is an error.
//! [`Tessera::focus_window`] moves the keyboard focus to a window and
//! [`Tessera::pointer_move`] the pointer to a position in one, in logical coordinates
//! relative to the window geometry's top-left corner. Buttons, scrolling and keys then
//! go to whatever has focus, like real input devices.
//!
//! Input is sent as asked, without checking for mistakes: pressing a pressed button
//! sends a second press, and moving the pointer to another window while a button is
//! pressed leaves Smithay's implicit grab sending motion to the surface where the
//! button went down. The agent layer ([`crate::agent`]) adds those checks.

use std::{error::Error, fmt};

use smithay::{
    backend::input::{Axis, AxisRelativeDirection, AxisSource, ButtonState, InputTime, KeyState},
    desktop::WindowSurfaceType,
    input::{
        keyboard::{FilterResult, Keycode, Keysym, xkb},
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
    },
    utils::{Logical, Point, SERIAL_COUNTER},
};

use crate::{GestureKind, InputDevice, Tessera, WindowId};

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
    /// `left`, `right` or `middle`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }

    /// The Linux input event code (`BTN_LEFT` and so on).
    pub fn code(self) -> u32 {
        match self {
            Self::Left => 0x110,
            Self::Right => 0x111,
            Self::Middle => 0x112,
        }
    }
}

/// Where a scroll comes from, which tells clients how it will go on
/// (`wl_pointer.axis_source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollSource {
    /// A mouse wheel: steps, each 120 in [`AxisScroll::v120`] (less on high-resolution
    /// wheels).
    #[default]
    Wheel,
    /// Fingers on a touchpad: any distance, ended with [`AxisScroll::stop`] when they
    /// lift, after which clients may go on scrolling kinetically.
    Finger,
    /// Continuous scrolling without steps, such as scrolling by moving a trackpoint
    /// while a button is held; also ended with a stop.
    Continuous,
    /// Tilting a mouse wheel sideways.
    WheelTilt,
}

/// Scrolling along one axis, in one [`Scroll`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AxisScroll {
    /// Distance in logical pixels, positive down or right (`wl_pointer.axis`). Zero
    /// sends none.
    pub distance: f64,
    /// Wheel steps, in 120ths of a step (`wl_pointer.axis_value120`; clients older
    /// than version 8 get whole steps as `axis_discrete`). Zero sends none.
    pub v120: i32,
    /// Whether scrolling on this axis stopped (`wl_pointer.axis_stop`).
    pub stop: bool,
}

/// One frame of scrolling, for [`Tessera::pointer_axis`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Scroll {
    pub source: ScrollSource,
    pub horizontal: AxisScroll,
    pub vertical: AxisScroll,
    /// Whether the content moves the other way than the fingers or the wheel, as with
    /// natural scrolling (`wl_pointer.axis_relative_direction`). Distances are
    /// unaffected.
    pub inverted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputError {
    NoSuchWindow(WindowId),
    /// The seat has no device of this kind.
    NoDevice(InputDevice),
    /// No touch point with this ID is down.
    NoTouchPoint(u32),
    /// Text contains a control character that can't be typed.
    ControlCharacter(char),
    /// No text field takes text from the input method now
    /// ([`Tessera::text_input`]).
    NoTextInput,
    /// No touchpad gesture is in progress.
    NoGesture,
    /// A touchpad gesture of this kind is in progress.
    GestureInProgress(GestureKind),
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSuchWindow(id) => write!(f, "no window with ID {id}"),
            Self::NoDevice(device) => write!(f, "no {device} is plugged in"),
            Self::NoTouchPoint(id) => write!(f, "touch point {id} is not down"),
            Self::ControlCharacter(c) => write!(f, "cannot type control character {c:?}"),
            Self::NoTextInput => write!(f, "no text field takes text from an input method"),
            Self::NoGesture => write!(f, "no touchpad gesture is in progress"),
            Self::GestureInProgress(kind) => write!(f, "a {kind} gesture is in progress"),
        }
    }
}

impl Error for InputError {}

/// A key that produces a keysym ([`Tessera::find_key`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyOnKeyboard {
    pub keycode: Keycode,
    /// Whether Shift must be held for the keysym.
    pub shift: bool,
}

/// A step of typing text.
enum TypeStep {
    /// A key on the keyboard, and whether Shift must be held for it.
    Key(KeyOnKeyboard),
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
    /// Gives a window keyboard focus. Keys go to whatever has focus inside it.
    pub fn focus_window(&mut self, id: WindowId) -> Result<(), InputError> {
        self.require_device(InputDevice::Keyboard)?;
        let window = self.window(id).ok_or(InputError::NoSuchWindow(id))?;
        let surface = window.toplevel().unwrap().wl_surface().clone();
        let keyboard = self.seat.get_keyboard().unwrap();
        if keyboard.current_focus().as_ref() != Some(&surface) {
            keyboard.set_focus(self, Some(surface), SERIAL_COUNTER.next_serial());
        }
        Ok(())
    }

    /// Moves the pointer to a position in a window, relative to the top-left corner
    /// of its geometry, and sends motion to the surface under it (or a leave event,
    /// if there is none).
    ///
    /// Each window is its own little screen, so the position is in the space of the
    /// window the pointer is in. While a button is pressed, Smithay's implicit grab
    /// keeps sending motion to the surface where it went down, even in another window.
    /// Leaving a surface cancels a touchpad gesture in progress ([`Tessera::gesture`]).
    pub fn pointer_move(
        &mut self,
        id: WindowId,
        position: Point<f64, Logical>,
    ) -> Result<(), InputError> {
        self.require_device(InputDevice::Pointer)?;
        let window = self.window(id).ok_or(InputError::NoSuchWindow(id))?.clone();
        let location = position + window.geometry().loc.to_f64();
        let focus = window
            .surface_under(location, WindowSurfaceType::ALL)
            .map(|(surface, origin)| (surface, origin.to_f64()));
        let pointer = self.seat.get_pointer().unwrap();
        let event = MotionEvent {
            location,
            serial: SERIAL_COUNTER.next_serial(),
            time: self.input_time(),
        };
        let before = pointer.current_focus();
        pointer.motion(self, focus, &event);
        pointer.frame(self);
        // Smithay cancels the gesture for the surface it left
        if pointer.current_focus() != before {
            self.gesture = None;
        }
        self.pointer_location = Some((id, position));
        Ok(())
    }

    /// The window the pointer is in, and its position there, relative to the top-left
    /// corner of the window geometry. `None` before the pointer was moved, and after
    /// its window was destroyed.
    pub fn pointer_location(&self) -> Option<(WindowId, Point<f64, Logical>)> {
        self.pointer_location
    }

    /// Presses or releases a mouse button, wherever the pointer is.
    pub fn pointer_button(
        &mut self,
        button: MouseButton,
        state: ButtonState,
    ) -> Result<(), InputError> {
        self.require_device(InputDevice::Pointer)?;
        let pointer = self.seat.get_pointer().unwrap();
        let pressed = &mut self.pressed_buttons;
        match state {
            ButtonState::Pressed if !pressed.contains(&button) => pressed.push(button),
            ButtonState::Pressed => {}
            ButtonState::Released => pressed.retain(|&b| b != button),
        }
        let event = ButtonEvent {
            serial: SERIAL_COUNTER.next_serial(),
            time: self.input_time(),
            button: button.code(),
            state,
        };
        pointer.button(self, &event);
        pointer.frame(self);
        Ok(())
    }

    /// The mouse buttons that are pressed, in the order they went down.
    pub fn pressed_buttons(&self) -> &[MouseButton] {
        &self.pressed_buttons
    }

    /// Scrolls by `steps` clicks of a mouse wheel, wherever the pointer is: one frame
    /// per click, as a real wheel sends them. Positive steps scroll down or right.
    pub fn pointer_scroll(&mut self, axis: Axis, steps: i32) -> Result<(), InputError> {
        self.require_device(InputDevice::Pointer)?;
        let click = AxisScroll {
            distance: SCROLL_STEP * steps.signum() as f64,
            v120: 120 * steps.signum(),
            stop: false,
        };
        let scroll = match axis {
            Axis::Horizontal => Scroll {
                horizontal: click,
                ..Default::default()
            },
            Axis::Vertical => Scroll {
                vertical: click,
                ..Default::default()
            },
        };
        for _ in 0..steps.unsigned_abs() {
            self.pointer_axis(scroll)?;
        }
        Ok(())
    }

    /// Sends one frame of scrolling, wherever the pointer is.
    ///
    /// A scroll gesture on a touchpad is a series of these, as the fingers move, with
    /// [`ScrollSource::Finger`] and the distance moved since the last one, then one
    /// with [`AxisScroll::stop`] when they lift. Their times come from the clock, so
    /// with [`FrameClock::Manual`](crate::FrameClock::Manual) advance it between
    /// frames, as clients use the speed for kinetic scrolling.
    pub fn pointer_axis(&mut self, scroll: Scroll) -> Result<(), InputError> {
        self.require_device(InputDevice::Pointer)?;
        let pointer = self.seat.get_pointer().unwrap();
        let source = match scroll.source {
            ScrollSource::Wheel => AxisSource::Wheel,
            ScrollSource::Finger => AxisSource::Finger,
            ScrollSource::Continuous => AxisSource::Continuous,
            ScrollSource::WheelTilt => AxisSource::WheelTilt,
        };
        let direction = match scroll.inverted {
            false => AxisRelativeDirection::Identical,
            true => AxisRelativeDirection::Inverted,
        };
        let mut frame = AxisFrame::new(self.input_time()).source(source);
        for (axis, values) in [
            (Axis::Horizontal, scroll.horizontal),
            (Axis::Vertical, scroll.vertical),
        ] {
            frame = frame.relative_direction(axis, direction);
            if values.distance != 0.0 {
                frame = frame.value(axis, values.distance);
            }
            if values.v120 != 0 {
                frame = frame.v120(axis, values.v120);
            }
            if values.stop {
                frame = frame.stop(axis);
            }
        }
        pointer.axis(self, frame);
        pointer.frame(self);
        Ok(())
    }

    /// Presses or releases a key, sending it to the window with keyboard focus.
    pub fn key(&mut self, keycode: Keycode, state: KeyState) -> Result<(), InputError> {
        self.require_device(InputDevice::Keyboard)?;
        let keyboard = self.seat.get_keyboard().unwrap();
        let time = self.input_time();
        keyboard.input(
            self,
            keycode,
            state,
            SERIAL_COUNTER.next_serial(),
            time,
            |_, _, _| FilterResult::<()>::Forward,
        );
        Ok(())
    }

    /// Types text into the window with keyboard focus.
    ///
    /// Characters on the keyboard are typed with their keys (and Shift if needed);
    /// others, including those only on keys above 255, are sent with a temporary
    /// keymap made for them. Newlines are typed as
    /// Return and tabs as Tab; other control characters are an error, and then nothing
    /// is typed.
    pub fn type_text(&mut self, text: &str) -> Result<(), InputError> {
        self.require_device(InputDevice::Keyboard)?;
        check_text(text)?;
        let shift = self.find_key(Keysym::Shift_L).map(|key| key.keycode);
        let mut steps = Vec::new();
        for c in text.chars() {
            let keysym = match c {
                '\n' => Keysym::Return,
                '\t' => Keysym::Tab,
                c if c.is_control() => return Err(InputError::ControlCharacter(c)),
                c => xkb::utf32_to_keysym(c as u32),
            };
            let key = self.find_key(keysym).filter(|key| key.keycode.raw() <= 255);
            match (key, steps.last_mut()) {
                (Some(key), _) => steps.push(TypeStep::Key(key)),
                (None, Some(TypeStep::Inject(keysyms))) if keysyms.len() < MAX_INJECTED_KEYSYMS => {
                    keysyms.push(keysym)
                }
                (None, _) => steps.push(TypeStep::Inject(vec![keysym])),
            }
        }

        let keyboard = self.seat.get_keyboard().unwrap();
        for step in steps {
            match step {
                TypeStep::Key(key) => {
                    let shift = shift.filter(|_| key.shift);
                    if let Some(shift) = shift {
                        self.key(shift, KeyState::Pressed)?;
                    }
                    self.key(key.keycode, KeyState::Pressed)?;
                    self.key(key.keycode, KeyState::Released)?;
                    if let Some(shift) = shift {
                        self.key(shift, KeyState::Released)?;
                    }
                }
                TypeStep::Inject(keysyms) => {
                    let time = self.input_time();
                    keyboard.inject_text_keysyms(self, &keysyms, time);
                }
            }
        }
        Ok(())
    }

    /// Finds the key that produces a keysym in the seat's keymap (US), and whether
    /// Shift must be held for it. `None` if there is no such key, or no keyboard.
    ///
    /// Keys with keycodes up to 255 are preferred, because some clients ignore the
    /// others (X11 has no higher keycodes); then keys that need no Shift.
    pub fn find_key(&mut self, keysym: Keysym) -> Option<KeyOnKeyboard> {
        let keyboard = self.seat.get_keyboard()?;
        keyboard.with_xkb_state(self, |context| {
            let xkb = context.xkb().lock().unwrap();
            // SAFETY: the reference doesn't outlive `xkb`
            let keymap = unsafe { xkb.keymap() };
            find_key_in(keymap, xkb.active_layout().0, keysym)
        })
    }

    /// The time for an input event: the compositor's clock.
    pub(crate) fn input_time(&self) -> InputTime {
        InputTime::from_micros(self.now().as_micros() as u64)
    }
}

/// Finds the key that produces a keysym in a layout, as [`Tessera::find_key`] does.
fn find_key_in(
    keymap: &xkb::Keymap,
    layout: xkb::LayoutIndex,
    keysym: Keysym,
) -> Option<KeyOnKeyboard> {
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
                candidates.push(KeyOnKeyboard {
                    keycode,
                    shift: false,
                });
            } else if masks.contains(&shift_mask) {
                candidates.push(KeyOnKeyboard {
                    keycode,
                    shift: true,
                });
            }
        }
    }
    candidates
        .into_iter()
        .min_by_key(|key| (key.keycode.raw() > 255, key.shift))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let find =
            |keysym| find_key_in(&keymap, 0, keysym).map(|key| (key.keycode.raw(), key.shift));
        // Evdev keycodes plus 8
        assert_eq!(find(Keysym::a), Some((38, false)));
        assert_eq!(find(Keysym::A), Some((38, true)));
        assert_eq!(find(Keysym::Return), Some((36, false)));
        // Also on a key above 255 that needs no Shift
        assert_eq!(find(Keysym::dollar), Some((13, true)));
        assert_eq!(find(Keysym::ecaron), None);
    }

    #[test]
    fn text_checks() {
        assert_eq!(check_text("a\tb\nc"), Ok(()));
        assert_eq!(
            check_text("a\u{7}"),
            Err(InputError::ControlCharacter('\u{7}'))
        );
    }
}
