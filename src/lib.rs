//! A headless Wayland compositor for AI agents.
//!
//! [`Tessera`] is the compositor state. A driver creates it on a calloop event loop,
//! runs the loop, and after each batch of events calls [`Tessera::refresh`] and reads
//! [`Tessera::take_events`].
//!
//! Tessera itself is exact and unopinionated, for testing GUI apps: positions are in
//! logical coordinates, input is sent as asked, and screenshots are at full
//! resolution. The agent layer ([`agent::Agent`]) adds what an agent looking at
//! screenshots needs on top, and the MCP server ([`mcp`]) is built on it, with the
//! control socket and `tessera` CLI ([`control`]) next to it.
//!
//! Apps are started with [`Tessera::spawn`], which reports their exits as events,
//! captures their output ([`Tessera::app_output`]) and lets [`Tessera::app_window`]
//! find their windows.
//!
//! Input goes to one window at a time: [`Tessera::focus_window`] gives it keyboard
//! focus and [`Tessera::pointer_move`] puts the pointer in it. Buttons, scrolling and
//! keys then go wherever the focus is. Touch points ([`Tessera::touch`]) each go
//! down in a window of their own. The seat's devices ([`InputDevice`]) can be
//! plugged in and unplugged.
//!
//! All windows share one clipboard and one primary selection ([`Selection`]):
//! [`Tessera::set_clipboard`] puts text on one, and [`Tessera::request_clipboard`]
//! with [`read_clipboard`] reads its text.

#![allow(irrefutable_let_patterns)]

pub mod agent;
mod app_output;
mod apps;
mod clients;
mod clipboard;
mod commits;
mod config;
pub mod control;
mod decorations;
mod devices;
mod driver;
mod foreign;
mod gesture;
mod handlers;
mod input;
mod manage;

pub mod mcp;

mod output;
mod record;
mod render;
mod screenshot;
mod state;
mod text_input;
mod touch;

pub use app_output::{AppOutput, OUTPUT_LIMIT, OutputChunk, OutputStream};
pub use apps::AppInfo;
pub use clients::{ClientId, ClientInfo, ClientState};
pub use clipboard::{ClipboardError, ClipboardText, Selection, read_clipboard};
pub use commits::{BufferChange, Commit, Damage, SurfaceBuffer, SurfaceRole, Viewport};
pub use config::{Config, FrameClock};
pub use decorations::DecorationMode;
pub use devices::InputDevice;
pub use gesture::{ActiveGesture, Gesture, GestureKind};
pub use input::{
    AxisScroll, InputError, KeyOnKeyboard, MouseButton, Scroll, ScrollSource, check_text,
};
pub use manage::WindowError;
pub use proctree::run_shim_if_requested;
pub use record::Frame;
pub use screenshot::{Screenshot, ScreenshotError};
pub use state::{Commits, Event, Tessera, WindowId, WindowInfo};
pub use text_input::TextInputInfo;
pub use touch::TouchEvent;
