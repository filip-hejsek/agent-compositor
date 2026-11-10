//! A headless Wayland compositor for AI agents.
//!
//! [`Tessera`] is the compositor state. A driver creates it on a calloop event loop,
//! runs the loop, and after each batch of events calls [`Tessera::refresh`] and reads
//! [`Tessera::take_events`].

#![allow(irrefutable_let_patterns)]

mod handlers;

pub mod mcp;

mod output;
mod render;
mod screenshot;
mod state;

pub use screenshot::{Screenshot, ScreenshotError};
pub use state::{ClientState, Event, Tessera, WindowId, WindowInfo};
