//! Touch input for agents: positions as for the pointer ([`Position`]), and checks for
//! mistakes, such as moving a point that isn't down.

use super::{Agent, InputError, Position};
use crate::{InputDevice, TouchEvent, WindowId};

/// A change of a touch point in a window, for [`Agent::touch`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TouchChange {
    /// A point goes down. It must not be down already.
    Down { id: u32, at: Position },
    /// A point that is down in the window moves.
    Motion { id: u32, at: Position },
    /// A point that is down in the window lifts.
    Up { id: u32 },
}

impl Agent {
    /// Sends changes of touch points in a window as one frame ([`Tessera::touch`]).
    /// Putting a point down gives the window keyboard focus, as a click does.
    ///
    /// Checks all changes first, and sends nothing if one is wrong: positions as for
    /// [`Agent::pointer_move`], a point put down while it is down, or a point moved or
    /// lifted that isn't down in this window.
    ///
    /// [`Tessera::touch`]: crate::Tessera::touch
    pub fn touch(&mut self, id: WindowId, changes: &[TouchChange]) -> Result<(), InputError> {
        let events = self.touch_events(id, changes)?;
        if (changes.iter()).any(|change| matches!(change, TouchChange::Down { .. })) {
            self.focus_window(id)?;
        }
        Ok(self.tessera.touch(&events)?)
    }

    /// Checks touch changes as [`Agent::touch`] would, without sending them.
    pub fn check_touch(&self, id: WindowId, changes: &[TouchChange]) -> Result<(), InputError> {
        self.touch_events(id, changes).map(|_| ())
    }

    /// The lowest touch point ID that isn't down.
    pub fn free_touch_id(&self) -> u32 {
        let down: Vec<u32> = self.tessera.touch_points().map(|(id, _)| id).collect();
        (0..).find(|id| !down.contains(id)).unwrap()
    }

    /// The core's events for touch changes, if they are valid.
    fn touch_events(
        &self,
        id: WindowId,
        changes: &[TouchChange],
    ) -> Result<Vec<TouchEvent>, InputError> {
        self.check_window(id)?;
        self.tessera.require_device(InputDevice::Touch)?;
        // The points that are down, as the changes go on
        let mut down: Vec<(u32, WindowId)> = self.tessera.touch_points().collect();
        let check_down = |down: &[(u32, WindowId)], point: u32| match down
            .iter()
            .find(|&&(other, _)| other == point)
        {
            Some(&(_, window)) if window == id => Ok(()),
            Some(&(_, window)) => Err(InputError::TouchPointElsewhere { id: point, window }),
            None => Err(InputError::NoTouchPoint(point)),
        };
        let mut events = Vec::new();
        for change in changes {
            events.push(match *change {
                TouchChange::Down { id: point, at } => {
                    if down.iter().any(|&(other, _)| other == point) {
                        return Err(InputError::TouchPointDown(point));
                    }
                    down.push((point, id));
                    TouchEvent::Down {
                        id: point,
                        window: id,
                        position: self.logical_position(id, at)?,
                    }
                }
                TouchChange::Motion { id: point, at } => {
                    check_down(&down, point)?;
                    TouchEvent::Motion {
                        id: point,
                        position: self.logical_position(id, at)?,
                    }
                }
                TouchChange::Up { id: point } => {
                    check_down(&down, point)?;
                    down.retain(|&(other, _)| other != point);
                    TouchEvent::Up { id: point }
                }
            });
        }
        Ok(events)
    }
}
