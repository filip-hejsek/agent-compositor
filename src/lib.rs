//! A headless Wayland compositor for AI agents.
//!
//! [`Tessera`] is the compositor state. A driver creates it on a calloop event loop,
//! runs the loop, and after each batch of events calls [`Tessera::refresh`] and reads
//! [`Tessera::take_events`].
//!
//! Input goes to one window at a time: [`Tessera::focus_window`] gives it keyboard
//! focus and [`Tessera::pointer_move`] puts the pointer in it, at a position in the
//! window's last screenshot. Buttons, scrolling and keys then go wherever the focus is.

#![allow(irrefutable_let_patterns)]

mod handlers;
mod input;

pub mod mcp;

mod output;
mod render;
mod screenshot;
mod state;
mod zoom;

pub use input::{InputError, MouseButton};
pub use screenshot::{Screenshot, ScreenshotError};
pub use state::{ClientState, Commits, Event, Tessera, WindowId, WindowInfo};
pub use zoom::{MAX_ZOOM, Zoom, ZoomError};
