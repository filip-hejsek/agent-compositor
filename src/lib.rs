//! A headless Wayland compositor for AI agents.
//!
//! [`Tessera`] is the compositor state. A driver creates it on a calloop event loop,
//! runs the loop, and after each batch of events calls [`Tessera::refresh`] and reads
//! [`Tessera::take_events`].
//!
//! Apps are started with [`Tessera::spawn`], which reports their exits as events and
//! lets [`Tessera::app_window`] find their windows.
//!
//! Input goes to one window at a time: [`Tessera::focus_window`] gives it keyboard
//! focus and [`Tessera::pointer_move`] puts the pointer in it, at a position in the
//! window's last screenshot. Buttons, scrolling and keys then go wherever the focus is.
//!
//! All windows share one clipboard and one primary selection ([`Selection`]):
//! [`Tessera::set_clipboard`] puts text on one, and [`Tessera::request_clipboard`]
//! with [`read_clipboard`] reads its text.

#![allow(irrefutable_let_patterns)]

mod apps;
mod clients;
mod clipboard;
mod config;
mod handlers;
mod input;
mod manage;

pub mod mcp;

mod output;
mod preview;
mod render;
mod resample;
mod screenshot;
mod state;
mod zoom;

pub use clients::{ClientId, ClientInfo, ClientState};
pub use clipboard::{ClipboardError, ClipboardText, Selection, read_clipboard};
pub use config::{Config, ImageLimits};
pub use input::{InputError, MouseButton, check_text};
pub use manage::WindowError;
pub use preview::{PREVIEW_SIZE, Preview};
pub use screenshot::{Screenshot, ScreenshotError, WindowScreenshot};
pub use state::{Commits, Event, Tessera, WindowId, WindowInfo};
pub use zoom::{MAX_ZOOM, Zoom, ZoomError};
