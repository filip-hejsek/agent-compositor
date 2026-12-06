//! Touchscreen input: touch points that go down in a window, move and lift.
//!
//! Each touch point has an ID, chosen by the caller, and stays in the window it went
//! down in, as a finger on a real touchscreen keeps touching the surface it landed
//! on. Like the pointer, its positions are in the window's own space. Points in
//! different windows don't interfere. [`Tessera::touch`] sends changes of several
//! points as one frame, as a touchscreen reports fingers that move together.

use std::collections::BTreeMap;

use smithay::{
    desktop::WindowSurfaceType,
    input::touch::{DownEvent, MotionEvent, UpEvent},
    utils::{Logical, Point, SERIAL_COUNTER},
};

use crate::{InputDevice, InputError, Tessera, WindowId};

/// A change of one touch point, for [`Tessera::touch`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TouchEvent {
    /// A touch point goes down in a window, at a position relative to the top-left
    /// corner of its geometry. Its surface is the one under that position, and keeps
    /// getting the point's events until it lifts.
    Down {
        id: u32,
        window: WindowId,
        position: Point<f64, Logical>,
    },
    /// A touch point moves, to a position in the window it went down in.
    Motion {
        id: u32,
        position: Point<f64, Logical>,
    },
    /// A touch point lifts.
    Up { id: u32 },
}

/// A touch point that is down.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TouchPoint {
    /// The window it went down in.
    window: WindowId,
    /// Where it is, relative to the window geometry.
    position: Point<f64, Logical>,
}

/// The touch points that are down, by ID.
pub(crate) type TouchPoints = BTreeMap<u32, TouchPoint>;

impl Tessera {
    /// Sends changes of touch points, then a frame, so that clients handle them
    /// together.
    ///
    /// Events are sent as asked: putting down a point that is down already sends a
    /// second down. Fails without sending anything if there is no touchscreen, a
    /// window doesn't exist, or a point that moves isn't down.
    pub fn touch(&mut self, events: &[TouchEvent]) -> Result<(), InputError> {
        self.check_touch(events)?;
        if events.is_empty() {
            return Ok(());
        }
        self.send_touch(events);
        self.seat.get_touch().unwrap().frame(self);
        Ok(())
    }

    /// Cancels all touch points (`wl_touch.cancel`), as a compositor does when it
    /// takes over a touch sequence for a gesture of its own. Clients then undo what
    /// the points did.
    ///
    /// Each point first moves to where it is: Smithay only cancels points with events
    /// since the last frame.
    pub fn touch_cancel(&mut self) -> Result<(), InputError> {
        self.require_device(InputDevice::Touch)?;
        let events: Vec<_> = (self.touch_points.iter())
            .map(|(&id, point)| TouchEvent::Motion {
                id,
                position: point.position,
            })
            .collect();
        if events.is_empty() {
            return Ok(());
        }
        // Points in windows that are gone can't move, but their clients are gone too
        let events: Vec<_> = (events.into_iter())
            .filter(|event| self.check_touch(&[*event]).is_ok())
            .collect();
        self.send_touch(&events);
        self.seat.get_touch().unwrap().cancel(self);
        self.touch_points.clear();
        Ok(())
    }

    /// The touch points that are down, by ID, with the window each went down in.
    pub fn touch_points(&self) -> impl Iterator<Item = (u32, WindowId)> + '_ {
        (self.touch_points.iter()).map(|(&id, point)| (id, point.window))
    }

    /// Checks that [`Tessera::touch`] can send events.
    fn check_touch(&self, events: &[TouchEvent]) -> Result<(), InputError> {
        self.require_device(InputDevice::Touch)?;
        let mut windows: BTreeMap<_, _> = (self.touch_points.iter())
            .map(|(&id, point)| (id, point.window))
            .collect();
        for event in events {
            match *event {
                TouchEvent::Down { id, window, .. } => {
                    self.window(window)
                        .ok_or(InputError::NoSuchWindow(window))?;
                    windows.insert(id, window);
                }
                TouchEvent::Motion { id, .. } => {
                    let window = *windows.get(&id).ok_or(InputError::NoTouchPoint(id))?;
                    self.window(window)
                        .ok_or(InputError::NoSuchWindow(window))?;
                }
                TouchEvent::Up { id } => {
                    windows.remove(&id);
                }
            }
        }
        Ok(())
    }

    /// Sends touch events checked with [`Tessera::check_touch`], without a frame.
    fn send_touch(&mut self, events: &[TouchEvent]) {
        let touch = self.seat.get_touch().unwrap();
        for event in events {
            let time = self.input_time();
            match *event {
                TouchEvent::Down {
                    id,
                    window,
                    position,
                } => {
                    let found = self.window(window).unwrap();
                    let location = position + found.geometry().loc.to_f64();
                    let focus = found
                        .surface_under(location, WindowSurfaceType::ALL)
                        .map(|(surface, origin)| (surface, origin.to_f64()));
                    let event = DownEvent {
                        slot: Some(id).into(),
                        location,
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                    };
                    touch.down(self, focus, &event);
                    self.touch_points
                        .insert(id, TouchPoint { window, position });
                }
                TouchEvent::Motion { id, position } => {
                    // The point's surface was picked when it went down
                    let point = self.touch_points.get_mut(&id).unwrap();
                    point.position = position;
                    let window = point.window;
                    let window = self.window(window).unwrap();
                    let location = position + window.geometry().loc.to_f64();
                    let event = MotionEvent {
                        slot: Some(id).into(),
                        location,
                        time,
                    };
                    touch.motion(self, None, &event);
                }
                TouchEvent::Up { id } => {
                    let event = UpEvent {
                        slot: Some(id).into(),
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                    };
                    touch.up(self, &event);
                    self.touch_points.remove(&id);
                }
            }
        }
    }

    /// Lifts all touch points, in one frame.
    pub(crate) fn touch_up_all(&mut self) {
        let ids: Vec<_> = self.touch_points.keys().copied().collect();
        let events: Vec<_> = ids.into_iter().map(|id| TouchEvent::Up { id }).collect();
        let _ = self.touch(&events);
    }
}
