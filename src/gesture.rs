//! Touchpad gestures (`zwp_pointer_gestures_v1`): swiping with several fingers,
//! pinching and holding fingers still.
//!
//! Gestures come from the pointer, and go to the surface under it, as a touchpad's do.
//! A touchpad has one gesture at a time, so [`Tessera::pointer_gesture`] keeps track
//! of the one in progress ([`Tessera::gesture`]) and rejects events that don't fit
//! it: beginning a gesture while one is in progress, or an update or end without
//! one of its kind.

use std::fmt;

use smithay::{
    input::pointer::{
        GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent, GesturePinchEndEvent,
        GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
        GestureSwipeUpdateEvent,
    },
    utils::{Logical, Point, SERIAL_COUNTER},
};

use crate::{InputDevice, InputError, Tessera};

/// A kind of touchpad gesture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureKind {
    /// Fingers moving together, usually three or four (two scroll instead).
    Swipe,
    /// Fingers moving apart or together, and maybe turning, usually two.
    Pinch,
    /// Fingers resting on the touchpad without moving, such as to stop kinetic
    /// scrolling.
    Hold,
}

impl GestureKind {
    /// `swipe`, `pinch` or `hold`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Swipe => "swipe",
            Self::Pinch => "pinch",
            Self::Hold => "hold",
        }
    }
}

impl fmt::Display for GestureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// An event of a touchpad gesture, for [`Tessera::pointer_gesture`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gesture {
    /// Fingers touch the touchpad and a gesture begins, on the surface under the
    /// pointer.
    Begin { kind: GestureKind, fingers: u32 },
    /// The fingers of a swipe moved: their center by `delta` logical pixels since the
    /// last update.
    SwipeUpdate { delta: Point<f64, Logical> },
    /// The fingers of a pinch moved: their center by `delta` logical pixels since the
    /// last update. `scale` is the distance between them relative to the start, so
    /// more than 1 when they spread (zooming in), and `rotation` how far they turned
    /// since the last update, in degrees clockwise.
    PinchUpdate {
        delta: Point<f64, Logical>,
        scale: f64,
        rotation: f64,
    },
    /// The gesture ends: the fingers lift, or it is cancelled (`cancelled`), as when
    /// a finger is added or the gesture turns into another, and apps undo it.
    End { cancelled: bool },
}

/// The gesture in progress ([`Tessera::gesture`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActiveGesture {
    pub kind: GestureKind,
    pub fingers: u32,
    /// For a pinch, the scale of its last update (1 before the first).
    pub scale: f64,
}

impl Tessera {
    /// Sends an event of a touchpad gesture to the surface under the pointer, with
    /// the clock's time, as [`Tessera::pointer_axis`] does.
    ///
    /// Fails without sending anything if there is no pointer, if a gesture begins
    /// while one is in progress ([`InputError::GestureInProgress`]), or if an update
    /// or end has no gesture of its kind to go with ([`InputError::NoGesture`], or
    /// `GestureInProgress` if another kind is in progress). Moving the pointer to
    /// another surface cancels the gesture, as clients see it.
    pub fn pointer_gesture(&mut self, gesture: Gesture) -> Result<(), InputError> {
        self.require_device(InputDevice::Pointer)?;
        let active = self.gesture;
        let expect = |kind: GestureKind| match active {
            Some(active) if active.kind == kind => Ok(active),
            Some(active) => Err(InputError::GestureInProgress(active.kind)),
            None => Err(InputError::NoGesture),
        };
        let pointer = self.seat.get_pointer().unwrap();
        let time = self.input_time();
        match gesture {
            Gesture::Begin { kind, fingers } => {
                if let Some(active) = active {
                    return Err(InputError::GestureInProgress(active.kind));
                }
                let serial = SERIAL_COUNTER.next_serial();
                match kind {
                    GestureKind::Swipe => pointer.gesture_swipe_begin(
                        self,
                        &GestureSwipeBeginEvent {
                            serial,
                            time,
                            fingers,
                        },
                    ),
                    GestureKind::Pinch => pointer.gesture_pinch_begin(
                        self,
                        &GesturePinchBeginEvent {
                            serial,
                            time,
                            fingers,
                        },
                    ),
                    GestureKind::Hold => pointer.gesture_hold_begin(
                        self,
                        &GestureHoldBeginEvent {
                            serial,
                            time,
                            fingers,
                        },
                    ),
                }
                self.gesture = Some(ActiveGesture {
                    kind,
                    fingers,
                    scale: 1.0,
                });
            }
            Gesture::SwipeUpdate { delta } => {
                expect(GestureKind::Swipe)?;
                pointer.gesture_swipe_update(self, &GestureSwipeUpdateEvent { time, delta });
            }
            Gesture::PinchUpdate {
                delta,
                scale,
                rotation,
            } => {
                let active = expect(GestureKind::Pinch)?;
                let event = GesturePinchUpdateEvent {
                    time,
                    delta,
                    scale,
                    rotation,
                };
                pointer.gesture_pinch_update(self, &event);
                self.gesture = Some(ActiveGesture { scale, ..active });
            }
            Gesture::End { cancelled } => {
                let kind = active.ok_or(InputError::NoGesture)?.kind;
                let serial = SERIAL_COUNTER.next_serial();
                match kind {
                    GestureKind::Swipe => pointer.gesture_swipe_end(
                        self,
                        &GestureSwipeEndEvent {
                            serial,
                            time,
                            cancelled,
                        },
                    ),
                    GestureKind::Pinch => pointer.gesture_pinch_end(
                        self,
                        &GesturePinchEndEvent {
                            serial,
                            time,
                            cancelled,
                        },
                    ),
                    GestureKind::Hold => pointer.gesture_hold_end(
                        self,
                        &GestureHoldEndEvent {
                            serial,
                            time,
                            cancelled,
                        },
                    ),
                }
                self.gesture = None;
            }
        }
        Ok(())
    }

    /// The touchpad gesture in progress, if any.
    pub fn gesture(&self) -> Option<ActiveGesture> {
        self.gesture
    }
}
