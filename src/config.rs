//! Compositor settings ([`Config`]).

use smithay::utils::{Logical, Physical, Size};

use crate::InputDevice;

/// Settings for [`Tessera::new`](crate::Tessera::new).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// The output's size in logical pixels, the largest a window can be.
    pub output_size: Size<i32, Logical>,
    /// The output's scale: pixels per logical pixel, which clients draw their buffers
    /// at. Only integer scales: fractional ones would need `wp_fractional_scale_v1`.
    pub scale: i32,
    /// When windows are told to draw, and what the compositor's clock shows.
    pub frame_clock: FrameClock,
    /// The input devices plugged in at the start.
    pub devices: &'static [InputDevice],
    /// Whether the compositor says it draws window decorations (title bars and
    /// borders), as KDE does, so apps that support it leave theirs out. It draws
    /// none, so such windows have no title bar in screenshots. Off by default: apps
    /// draw their own, as on GNOME. On adds the `xdg-decoration` and KDE
    /// `server-decoration` protocols, which then default to server-side; clients that
    /// ask for client-side decorations get them, unless
    /// [`Tessera::set_decoration_mode`](crate::Tessera::set_decoration_mode) says
    /// otherwise for the window.
    pub server_side_decorations: bool,
    /// Whether to start a private D-Bus session bus for the started apps
    /// ([`Tessera::command`](crate::Tessera::command) connects them to it). Nothing
    /// on it is started on demand (D-Bus activation): only what the compositor
    /// starts itself is there. Needs `dbus-daemon`; without it, apps get no bus.
    pub session_bus: bool,
}

impl Default for Config {
    /// A 1280×720 output at scale 1, with frames on a timer ([`FrameClock::Timer`]),
    /// a pointer and a keyboard, client-side decorations, and no session bus.
    fn default() -> Self {
        Self {
            output_size: (1280, 720).into(),
            scale: 1,
            frame_clock: FrameClock::Timer,
            devices: &[InputDevice::Pointer, InputDevice::Keyboard],
            server_side_decorations: false,
            session_bus: false,
        }
    }
}

impl Config {
    /// The output's size in pixels: its logical size times its scale.
    pub fn pixel_size(&self) -> Size<i32, Physical> {
        self.output_size.to_physical(self.scale)
    }
}

/// How the compositor's clock ([`Tessera::now`](crate::Tessera::now)) runs, and when
/// windows get frame callbacks. Frame callbacks, presentation feedback
/// (`wp_presentation`, which says the clock is `CLOCK_MONOTONIC`) and input events
/// carry the clock's time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameClock {
    /// Frame callbacks go to all windows on a timer at the output's refresh rate
    /// (60 Hz), as if a real screen were refreshing, and the clock is the system's
    /// monotonic clock (`CLOCK_MONOTONIC`).
    Timer,
    /// Frame callbacks go out only when the driver calls
    /// [`Tessera::send_frames`](crate::Tessera::send_frames), and the clock starts at
    /// zero and moves only with [`Tessera::advance_clock`](crate::Tessera::advance_clock),
    /// so that frames and times are the same on every run. Apps that compare
    /// presentation times with their own clock see them far in the past.
    Manual,
}
