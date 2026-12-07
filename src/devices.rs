//! The seat's input devices, which can be plugged in and unplugged while clients run.
//!
//! The one seat has at most one device of each kind ([`InputDevice`]), as clients see
//! it: `wl_seat` only says whether there is a pointer, a keyboard and a touchscreen.
//! [`Config::devices`](crate::Config::devices) lists the devices at the start, and
//! [`Tessera::add_device`] and [`Tessera::remove_device`] change them, which clients
//! see as a change of the seat's capabilities. Input for a device that isn't there
//! is an error ([`InputError::NoDevice`]).

use std::fmt;

use smithay::{
    backend::input::{ButtonState, KeyState},
    input::{
        Seat,
        touch::{
            DownEvent, GrabStartData, MotionEvent, OrientationEvent, ShapeEvent, TouchGrab,
            TouchInnerHandle, UpEvent,
        },
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point},
};

use crate::{Gesture, InputError, Tessera};

/// A kind of input device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InputDevice {
    /// A mouse or touchpad: a pointer with buttons and scrolling.
    Pointer,
    /// A keyboard with a US layout.
    Keyboard,
    /// A touchscreen, with any number of touch points.
    Touch,
}

impl InputDevice {
    /// `pointer`, `keyboard` or `touch`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Pointer => "pointer",
            Self::Keyboard => "keyboard",
            Self::Touch => "touch",
        }
    }
}

impl fmt::Display for InputDevice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Adds a device to the seat, replacing one of the same kind.
pub(crate) fn plug(seat: &mut Seat<Tessera>, device: InputDevice) {
    match device {
        InputDevice::Pointer => {
            seat.add_pointer();
        }
        InputDevice::Keyboard => {
            // A US layout, with key repeat after 200 ms at 25 keys per second
            seat.add_keyboard(Default::default(), 200, 25).unwrap();
        }
        InputDevice::Touch => {
            seat.add_touch_with_default_grab(|| Box::new(TouchPoints));
        }
    }
}

impl Tessera {
    /// Checks that the seat has a device, for input meant for it.
    pub(crate) fn require_device(&self, device: InputDevice) -> Result<(), InputError> {
        match self.has_device(device) {
            true => Ok(()),
            false => Err(InputError::NoDevice(device)),
        }
    }

    /// Whether the seat has a device of this kind.
    pub fn has_device(&self, device: InputDevice) -> bool {
        match device {
            InputDevice::Pointer => self.seat.get_pointer().is_some(),
            InputDevice::Keyboard => self.seat.get_keyboard().is_some(),
            InputDevice::Touch => self.seat.get_touch().is_some(),
        }
    }

    /// Plugs in a device. If there is one of this kind already, it is unplugged first
    /// ([`Tessera::remove_device`]), so clients see it replaced.
    ///
    /// A new keyboard has no focus until [`Tessera::focus_window`], and a new pointer
    /// is in no window until [`Tessera::pointer_move`].
    pub fn add_device(&mut self, device: InputDevice) {
        self.remove_device(device);
        plug(&mut self.seat, device);
    }

    /// Unplugs a device, if the seat has one of this kind. As when a real device is
    /// unplugged (libinput does this), what is held on it is let go first: pressed
    /// buttons and keys are released, a touchpad gesture cancelled and touch points
    /// lifted. Then clients see the seat lose the capability.
    pub fn remove_device(&mut self, device: InputDevice) {
        match device {
            InputDevice::Pointer => {
                if self.seat.get_pointer().is_none() {
                    return;
                }
                if self.gesture.is_some() {
                    let _ = self.pointer_gesture(Gesture::End { cancelled: true });
                }
                for button in self.pressed_buttons.clone() {
                    let _ = self.pointer_button(button, ButtonState::Released);
                }
                self.seat.remove_pointer();
                self.pointer_location = None;
            }
            InputDevice::Keyboard => {
                let Some(keyboard) = self.seat.get_keyboard() else {
                    return;
                };
                let mut pressed: Vec<_> = keyboard.pressed_keys().into_iter().collect();
                pressed.sort_by_key(|key| key.raw());
                for key in pressed {
                    let _ = self.key(key, KeyState::Released);
                }
                self.seat.remove_keyboard();
            }
            InputDevice::Touch => {
                if self.seat.get_touch().is_none() {
                    return;
                }
                self.touch_up_all();
                self.seat.remove_touch();
            }
        }
    }
}

/// The touchscreen's default grab: each touch point goes to the surface it went down
/// on, in its own window, and points in different windows don't interfere.
///
/// Smithay's default grab instead sends all points to the surface of the first one
/// until they are all lifted, which would put points in other windows at positions
/// in the first window's space.
struct TouchPoints;

impl TouchGrab<Tessera> for TouchPoints {
    fn down(
        &mut self,
        data: &mut Tessera,
        handle: &mut TouchInnerHandle<'_, Tessera>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &DownEvent,
    ) {
        handle.down(data, focus, event);
    }

    fn up(
        &mut self,
        data: &mut Tessera,
        handle: &mut TouchInnerHandle<'_, Tessera>,
        event: &UpEvent,
    ) {
        handle.up(data, event);
    }

    fn motion(
        &mut self,
        data: &mut Tessera,
        handle: &mut TouchInnerHandle<'_, Tessera>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(data, focus, event);
    }

    fn frame(&mut self, data: &mut Tessera, handle: &mut TouchInnerHandle<'_, Tessera>) {
        handle.frame(data);
    }

    fn cancel(&mut self, data: &mut Tessera, handle: &mut TouchInnerHandle<'_, Tessera>) {
        handle.cancel(data);
    }

    fn shape(
        &mut self,
        data: &mut Tessera,
        handle: &mut TouchInnerHandle<'_, Tessera>,
        event: &ShapeEvent,
    ) {
        handle.shape(data, event);
    }

    fn orientation(
        &mut self,
        data: &mut Tessera,
        handle: &mut TouchInnerHandle<'_, Tessera>,
        event: &OrientationEvent,
    ) {
        handle.orientation(data, event);
    }

    fn start_data(&self) -> &GrabStartData<Tessera> {
        // Only active grabs have start data; this is the default grab
        unreachable!("the default touch grab has no start data")
    }

    fn unset(&mut self, _data: &mut Tessera) {}
}
