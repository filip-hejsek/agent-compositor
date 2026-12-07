//! The control socket's protocol, shared by the server and the `tessera` CLI.
//!
//! A client connects, sends one [`Request`] as a line of JSON, such as
//! `{"cmd": "screenshot", "args": {"window": 3, "output": "/tmp/a.png"}}`, and reads
//! [`Response`] lines back: `{"event": ...}` for each event of a streaming command,
//! then `{"ok": result}` or `{"error": "message"}`. Closing the connection cancels
//! the request. Paths are used as they are, so clients should make them absolute.
//!
//! The requests double as the CLI's subcommands (clap), so their doc comments are
//! the CLI's help.

use std::{fmt::Write, path::PathBuf};

use clap::{Args, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A request to the compositor.
#[derive(Subcommand, Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "cmd", content = "args", rename_all = "kebab-case")]
pub enum Request {
    /// List the open windows, one per line
    Windows,
    /// List the clients (Wayland connections), one per line
    Clients,
    /// Start a program and wait for its first window to draw and settle
    ///
    /// Prints the process ID and the window. Fails if the program exits
    /// unsuccessfully or opens no window in time. The program runs in this
    /// directory; logs prints what it writes to stdout and stderr.
    Run(RunArgs),
    /// List the apps started in the compositor, one per line
    ///
    /// Each one's process ID, whether it is running or how it exited, its first
    /// window, and its command line.
    Apps,
    /// Print what an app started in the compositor wrote to stdout and stderr
    ///
    /// Both streams together, in the order the text arrived, exactly as written
    /// (invalid UTF-8 as U+FFFD). Includes what processes the app started wrote.
    /// Only the last MiB of each app's output is kept.
    Logs(LogsArgs),
    /// Save a screenshot of a window, with its popups, as a PNG file
    ///
    /// Full resolution (the output's scale) unless --fit is given. Prints the
    /// screenshot's ID, for --screenshot in input commands, the path and the size.
    /// Doesn't change which screenshot the MCP tools' coordinates refer to.
    Screenshot(ScreenshotArgs),
    /// Close, resize or focus a window, dismiss its popups, or set its decorations
    #[command(subcommand)]
    Window(WindowRequest),
    /// Click in a window
    ///
    /// Positions are logical pixels from the window's top-left corner, or pixels of
    /// a screenshot given with --screenshot. Without --at, input goes where the
    /// pointer last was in the window. Input commands wait for the window to settle
    /// (at most about a second) unless --no-wait is given.
    Click(ClickArgs),
    /// Move the pointer in a window
    Move(MoveArgs),
    /// Drag with a mouse button held, from one position to another
    Drag(DragArgs),
    /// Scroll with the mouse wheel, or with fingers on a touchpad
    ///
    /// Wheel clicks go at once, each in --steps frames (a high-resolution wheel's).
    /// Finger and continuous scrolling move by --pixels (15 per click by default)
    /// in --steps frames 10 ms apart, then stop, as fingers lifting; apps may then
    /// scroll on by themselves (kinetic scrolling).
    Scroll(ScrollArgs),
    /// Press or release a mouse button, or print where the pointer is
    #[command(subcommand)]
    Mouse(MouseRequest),
    /// Touchpad gestures: swipe with several fingers, pinch, or rest fingers still
    ///
    /// They go to the window under the pointer: at --at, or where it last was in the
    /// window. A command begins a gesture and ends it, unless --no-end leaves the
    /// fingers on the touchpad; then the next command of the same kind goes on with
    /// it, and other input can come in between, but the pointer can't leave the
    /// window. Distances are logical pixels. Apps that don't support
    /// gestures ignore them. Needs a pointer.
    #[command(subcommand)]
    PointerGesture(PointerGestureRequest),
    /// Touchscreen input: tap, swipe, or put touch points down, move and lift them
    ///
    /// Points stay down between commands, so a gesture can take several, and each
    /// stays in the window it went down in. Putting one down gives the window
    /// keyboard focus. Needs a touchscreen (device add touch).
    #[command(subcommand)]
    Touch(TouchRequest),
    /// List the input devices, or plug one in or out
    ///
    /// The seat has at most one pointer, keyboard and touchscreen; apps see them come
    /// and go. Unplugging releases what is held on it.
    #[command(subcommand)]
    Device(DeviceRequest),
    /// Type text as key presses (newlines as Return, tabs as Tab)
    Type(TextArgs),
    /// Press keys or combinations in turn (`ctrl+a Delete Return`), or hold one down
    ///
    /// Names are X keysym names (Return, Tab, F5, a) or single characters, with
    /// modifiers shift, ctrl, alt and super joined by '+'. With --hold, the one key
    /// or combination stays down for that long.
    Key(KeyArgs),
    /// Input method: insert text, show text being composed, or print the text field
    #[command(subcommand)]
    Ime(ImeRequest),
    /// Read or set the clipboard, which all windows share
    #[command(subcommand)]
    Clipboard(ClipboardRequest),
    /// Print events as they happen, until interrupted or --timeout
    ///
    /// window-created, title-changed, window-closed and app-exited, one per line,
    /// and committed with --commits.
    Events(EventsArgs),
    /// Wait for a window, for a window to stop drawing or close, or for an app to
    /// exit
    #[command(subcommand)]
    Wait(WaitFor),
}

/// What to do with a window.
#[derive(Subcommand, Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "do", rename_all = "kebab-case")]
pub enum WindowRequest {
    /// Ask a window to close, as its close button would
    ///
    /// Prints whether it closed. The app may ask first in a dialog, or ignore it.
    Close(CloseArgs),
    /// Ask a window to change its size, in logical pixels (at most the output)
    ///
    /// Prints the size asked for. The app may pick another size.
    Resize(ResizeArgs),
    /// Give a window keyboard focus
    Focus(FocusArgs),
    /// Dismiss a window's popups (menus, tooltips), as a click elsewhere would
    ///
    /// Sends them popup_done, which asks the app to close them. Prints how many
    /// were dismissed, and `popups` if the window still has some after settling.
    /// Tessera ignores popup grabs, so a click in another window leaves menus open.
    DismissPopups(DismissPopupsArgs),
    /// Print who draws a window's title bar and borders, or set it
    ///
    /// client (the app), server (the compositor, which draws nothing, so the window
    /// has none), or none if the app uses no decoration protocol. Setting it needs
    /// the compositor started with --server-side-decorations; app goes back to
    /// what the app asks for.
    Decorations(DecorationsArgs),
}

/// What to do with the mouse, beyond clicks, moves, drags and scrolling.
#[derive(Subcommand, Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "do", rename_all = "kebab-case")]
pub enum MouseRequest {
    /// Press a mouse button, and keep it pressed until mouse up
    Down(ButtonArgs),
    /// Release a mouse button pressed with mouse down
    Up(ButtonArgs),
    /// Print where the pointer last was in a window, and the cursor the app chose
    Position(PointerArgs),
}

/// Touchscreen input.
#[derive(Subcommand, Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "do", rename_all = "kebab-case")]
pub enum TouchRequest {
    /// Tap with one finger
    Tap(TapArgs),
    /// Swipe with one finger, from one position to another
    Swipe(SwipeArgs),
    /// Put touch points down, move them and lift them, all in one frame
    ///
    /// Each change is down:ID@X,Y, move:ID@X,Y or up:ID, with IDs of your choice.
    Points(TouchArgs),
    /// Cancel all touch points, as a compositor does when it takes over a gesture
    ///
    /// Apps then undo what the points did.
    Cancel,
}

/// What to do through the input method.
#[derive(Subcommand, Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "do", rename_all = "kebab-case")]
pub enum ImeRequest {
    /// Insert text literally through the input method, without key presses
    ///
    /// Fails if no text field in the window takes text from an input method. It
    /// replaces text being composed (preedit), if any.
    Insert(TextArgs),
    /// Show text being composed in a text field, as an input method does before a
    /// word is picked (preedit)
    ///
    /// The app shows it at its cursor, usually underlined, without changing its
    /// text; ime insert then puts the final text in its place, and an empty text
    /// removes it. Fails like ime insert.
    Preedit(PreeditArgs),
    /// Print the text field that takes text from the input method, if any: its
    /// window, and what kind of text it wants
    ///
    /// With a window, gives it keyboard focus first, and waits up to 500 ms for its
    /// focused text field to enable text input. Prints none if no field does.
    Status(TextInputArgs),
}

/// What to do with the clipboard.
#[derive(Subcommand, Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "do", rename_all = "kebab-case")]
pub enum ClipboardRequest {
    /// Print the clipboard's text exactly, without a newline added
    Get(ClipboardGetArgs),
    /// Put text on the clipboard, for apps to paste with ctrl+v
    Set(ClipboardSetArgs),
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ClipboardGetArgs {
    /// The primary selection (the text last selected) instead of the clipboard
    #[arg(long)]
    #[serde(default)]
    pub primary: bool,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ClipboardSetArgs {
    /// The text; read from stdin if omitted
    pub text: Option<String>,
    /// The primary selection, which middle-click pastes, instead of the clipboard
    #[arg(long)]
    #[serde(default)]
    pub primary: bool,
}

/// A touchpad gesture.
#[derive(Subcommand, Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "gesture", rename_all = "kebab-case")]
pub enum PointerGestureRequest {
    /// Swipe with several fingers, moving them by --by in --steps updates 10 ms apart
    Swipe(GestureSwipeArgs),
    /// Pinch: spread the fingers (--scale above 1, which zooms in) or bring them
    /// together, turn them and move them, in --steps updates 10 ms apart
    Pinch(PinchArgs),
    /// Rest fingers on the touchpad for --seconds, which stops kinetic scrolling in
    /// some apps
    ///
    /// --cancel ends it as when the fingers start to move (into a scroll, say).
    Hold(HoldArgs),
}

/// What all pointer-gesture commands take.
#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct GestureArgs {
    /// The window ID
    pub window: u64,
    #[command(flatten)]
    #[serde(flatten)]
    pub at: At,
    /// How many fingers [default: 3 for swipe, 2 for pinch and hold]; for a
    /// gesture that goes on, as many as it began with
    #[arg(long, value_name = "N")]
    #[serde(default)]
    pub fingers: Option<u32>,
    /// Don't end the gesture (the fingers stay on the touchpad), so another command
    /// can go on with it
    #[arg(long)]
    #[serde(default)]
    pub no_end: bool,
    /// End the gesture cancelled, as when a finger is added; apps undo it
    #[arg(long, conflicts_with = "no_end")]
    #[serde(default)]
    pub cancel: bool,
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct GestureSwipeArgs {
    #[command(flatten)]
    #[serde(flatten)]
    pub gesture: GestureArgs,
    /// How far the fingers move, as DX,DY; 0,0 sends no updates
    #[arg(long, value_name = "DX,DY", value_parser = parse_point, allow_hyphen_values = true)]
    #[serde(default)]
    pub by: Option<[f64; 2]>,
    /// Updates on the way, 10 ms apart
    #[arg(long, default_value_t = 10)]
    #[serde(default = "ten")]
    pub steps: u32,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PinchArgs {
    #[command(flatten)]
    #[serde(flatten)]
    pub gesture: GestureArgs,
    /// The factor the fingers' distance changes by: above 1 spreads them (zooming
    /// in), below 1 brings them together. For a pinch that goes on, from where it is
    #[arg(long, default_value_t = 1.0)]
    #[serde(default = "one_f64")]
    pub scale: f64,
    /// How far the fingers turn, in degrees clockwise
    #[arg(
        long,
        value_name = "DEGREES",
        default_value_t = 0.0,
        allow_hyphen_values = true
    )]
    #[serde(default)]
    pub rotate: f64,
    /// How far the fingers' center moves, as DX,DY
    #[arg(long, value_name = "DX,DY", value_parser = parse_point, allow_hyphen_values = true)]
    #[serde(default)]
    pub by: Option<[f64; 2]>,
    /// Updates on the way, 10 ms apart; none if the fingers don't move
    #[arg(long, default_value_t = 10)]
    #[serde(default = "ten")]
    pub steps: u32,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct HoldArgs {
    #[command(flatten)]
    #[serde(flatten)]
    pub gesture: GestureArgs,
    /// How long the fingers rest before they lift (or the command returns, with
    /// --no-end)
    #[arg(long, default_value_t = 0.5)]
    #[serde(default = "half")]
    pub seconds: f64,
}

/// What to do with input devices.
#[derive(Subcommand, Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "do", rename_all = "kebab-case")]
pub enum DeviceRequest {
    /// Print the devices plugged in, one per line
    List,
    /// Plug a device in, replacing one of its kind
    Add(DeviceArgs),
    /// Unplug a device
    Remove(DeviceArgs),
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct DeviceArgs {
    #[arg(value_enum)]
    pub device: Device,
}

/// A kind of input device.
#[derive(ValueEnum, Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Device {
    Pointer,
    Keyboard,
    Touch,
}

/// Whether to wait for the window to settle after acting.
#[derive(Args, Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Default)]
pub struct Settle {
    /// Return at once, without waiting for the window to settle
    #[arg(long)]
    #[serde(default)]
    pub no_wait: bool,
}

/// An optional position, and the screenshot it is in.
#[derive(Args, Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Default)]
pub struct At {
    /// Where, as X,Y; default: where the pointer last was in the window
    #[arg(long, value_name = "X,Y", value_parser = parse_point)]
    #[serde(default)]
    pub at: Option<[f64; 2]>,
    /// Take X,Y in the pixels of this screenshot (an ID that screenshot printed)
    #[arg(short, long, value_name = "ID", requires = "at")]
    #[serde(default)]
    pub screenshot: Option<u64>,
}

#[derive(ValueEnum, Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

#[derive(ValueEnum, Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct CloseArgs {
    /// The window ID
    pub window: u64,
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct DismissPopupsArgs {
    /// The window ID
    pub window: u64,
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ResizeArgs {
    /// The window ID
    pub window: u64,
    /// The size, as WxH in logical pixels
    #[arg(value_name = "WxH", value_parser = parse_size)]
    pub size: [u32; 2],
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct FocusArgs {
    /// The window ID
    pub window: u64,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ClickArgs {
    /// The window ID
    pub window: u64,
    #[command(flatten)]
    #[serde(flatten)]
    pub at: At,
    #[arg(long, value_enum, default_value_t)]
    #[serde(default)]
    pub button: Button,
    /// How many clicks, such as 2 for a double click
    #[arg(long, default_value_t = 1)]
    #[serde(default = "one")]
    pub count: u32,
    /// Modifier keys to hold, such as ctrl or ctrl+shift
    #[arg(long, value_name = "KEYS")]
    #[serde(default)]
    pub mods: Option<String>,
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct MoveArgs {
    /// The window ID
    pub window: u64,
    /// Where, as X,Y
    #[arg(long, value_name = "X,Y", value_parser = parse_point)]
    pub at: [f64; 2],
    /// Take X,Y in the pixels of this screenshot (an ID that screenshot printed)
    #[arg(short, long, value_name = "ID")]
    #[serde(default)]
    pub screenshot: Option<u64>,
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct DragArgs {
    /// The window ID
    pub window: u64,
    /// Where the drag starts, as X,Y
    #[arg(long, value_name = "X,Y", value_parser = parse_point)]
    pub from: [f64; 2],
    /// Where it ends, as X,Y
    #[arg(long, value_name = "X,Y", value_parser = parse_point)]
    pub to: [f64; 2],
    /// Take positions in the pixels of this screenshot (an ID that screenshot
    /// printed)
    #[arg(short, long, value_name = "ID")]
    #[serde(default)]
    pub screenshot: Option<u64>,
    #[arg(long, value_enum, default_value_t)]
    #[serde(default)]
    pub button: Button,
    /// Pointer motions on the way, 10 ms apart
    #[arg(long, default_value_t = 10)]
    #[serde(default = "ten")]
    pub steps: u32,
    /// Modifier keys to hold, such as ctrl or ctrl+shift
    #[arg(long, value_name = "KEYS")]
    #[serde(default)]
    pub mods: Option<String>,
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ButtonArgs {
    /// The window ID
    pub window: u64,
    #[command(flatten)]
    #[serde(flatten)]
    pub at: At,
    #[arg(long, value_enum, default_value_t)]
    #[serde(default)]
    pub button: Button,
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ScrollArgs {
    /// The window ID
    pub window: u64,
    #[arg(value_enum)]
    pub direction: Direction,
    /// How far, in wheel clicks of 15 logical pixels
    #[arg(default_value_t = 1)]
    #[serde(default = "one")]
    pub clicks: u32,
    #[command(flatten)]
    #[serde(flatten)]
    pub at: At,
    /// What scrolls: a mouse wheel, fingers on a touchpad, something without steps
    /// (such as a trackpoint), or a wheel tilted sideways
    #[arg(long, value_enum, default_value_t)]
    #[serde(default)]
    pub source: ScrollSourceArg,
    /// For finger and continuous scrolling: how far, in logical pixels; 0 sends just
    /// the stop
    #[arg(long, value_name = "PIXELS")]
    #[serde(default)]
    pub pixels: Option<f64>,
    /// Frames: per click for wheels [default: 1], in all for finger and continuous
    /// scrolling [default: 10]
    #[arg(long, value_name = "N")]
    #[serde(default)]
    pub steps: Option<u32>,
    /// For finger and continuous scrolling: don't stop at the end (the fingers stay
    /// on the touchpad), so another scroll command can go on
    #[arg(long)]
    #[serde(default)]
    pub no_stop: bool,
    /// Natural scrolling: tell the app that the content moves the other way than the
    /// fingers or the wheel
    #[arg(long)]
    #[serde(default)]
    pub natural: bool,
    /// Modifier keys to hold, such as ctrl or ctrl+shift
    #[arg(long, value_name = "KEYS")]
    #[serde(default)]
    pub mods: Option<String>,
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
}

/// Where scrolling comes from.
#[derive(ValueEnum, Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ScrollSourceArg {
    #[default]
    Wheel,
    Finger,
    Continuous,
    WheelTilt,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TouchArgs {
    /// The window ID
    pub window: u64,
    /// Changes: down:ID@X,Y, move:ID@X,Y or up:ID
    #[arg(required = true, value_name = "CHANGE", value_parser = parse_touch_change)]
    pub changes: Vec<TouchChangeArg>,
    /// Take positions in the pixels of this screenshot (an ID that screenshot
    /// printed)
    #[arg(short, long, value_name = "ID")]
    #[serde(default)]
    pub screenshot: Option<u64>,
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
}

/// A change of a touch point.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum TouchChangeArg {
    Down { id: u32, at: [f64; 2] },
    Move { id: u32, at: [f64; 2] },
    Up { id: u32 },
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TapArgs {
    /// The window ID
    pub window: u64,
    /// Where, as X,Y
    #[arg(long, value_name = "X,Y", value_parser = parse_point)]
    pub at: [f64; 2],
    /// Take X,Y in the pixels of this screenshot (an ID that screenshot printed)
    #[arg(short, long, value_name = "ID")]
    #[serde(default)]
    pub screenshot: Option<u64>,
    /// How many taps, such as 2 for a double tap
    #[arg(long, default_value_t = 1)]
    #[serde(default = "one")]
    pub count: u32,
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct SwipeArgs {
    /// The window ID
    pub window: u64,
    /// Where the finger goes down, as X,Y
    #[arg(long, value_name = "X,Y", value_parser = parse_point)]
    pub from: [f64; 2],
    /// Where it lifts, as X,Y
    #[arg(long, value_name = "X,Y", value_parser = parse_point)]
    pub to: [f64; 2],
    /// Take positions in the pixels of this screenshot (an ID that screenshot
    /// printed)
    #[arg(short, long, value_name = "ID")]
    #[serde(default)]
    pub screenshot: Option<u64>,
    /// Motions on the way, 10 ms apart
    #[arg(long, default_value_t = 10)]
    #[serde(default = "ten")]
    pub steps: u32,
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PreeditArgs {
    /// The window ID
    pub window: u64,
    /// The text being composed; empty to remove it
    pub text: String,
    /// The cursor, as a position in characters, or a selection as START,END;
    /// default: at the end
    #[arg(long, value_name = "POS", value_parser = parse_range, conflicts_with = "no_cursor")]
    #[serde(default)]
    pub cursor: Option<[usize; 2]>,
    /// Hide the cursor
    #[arg(long)]
    #[serde(default)]
    pub no_cursor: bool,
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TextInputArgs {
    /// A window to focus first
    pub window: Option<u64>,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct DecorationsArgs {
    /// The window ID
    pub window: u64,
    /// Who should draw them
    #[arg(value_enum)]
    #[serde(default)]
    pub mode: Option<DecorationsChoice>,
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
}

/// Who draws a window's decorations, as `window decorations` sets it.
#[derive(ValueEnum, Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum DecorationsChoice {
    /// The app
    Client,
    /// The compositor, which draws none
    Server,
    /// Whatever the app asks for (server if it doesn't say)
    App,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TextArgs {
    /// The window ID
    pub window: u64,
    /// The text; read from stdin if omitted
    pub text: Option<String>,
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct KeyArgs {
    /// The window ID
    pub window: u64,
    /// Keys or combinations, pressed in turn
    #[arg(required = true, value_name = "KEYS")]
    pub keys: Vec<String>,
    /// How many times to press the whole sequence
    #[arg(long, default_value_t = 1)]
    #[serde(default = "one")]
    pub repeat: u32,
    /// Hold one key or combination down for this many seconds, then release it;
    /// other commands work meanwhile
    #[arg(long, value_name = "SECONDS", conflicts_with = "repeat")]
    #[serde(default)]
    pub hold: Option<f64>,
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PointerArgs {
    /// The window ID
    pub window: u64,
    /// Print the position in the pixels of this screenshot instead of logical
    /// pixels
    #[arg(short, long, value_name = "ID")]
    #[serde(default)]
    pub screenshot: Option<u64>,
}

fn one() -> u32 {
    1
}

fn ten() -> u32 {
    10
}

fn one_f64() -> f64 {
    1.0
}

fn half() -> f64 {
    0.5
}

fn parse_point(text: &str) -> Result<[f64; 2], String> {
    let parse = |text: &str| text.trim().parse::<f64>().ok().filter(|n| n.is_finite());
    text.split_once(',')
        .and_then(|(x, y)| Some([parse(x)?, parse(y)?]))
        .ok_or_else(|| format!("expected X,Y, got {text:?}"))
}

fn parse_touch_change(text: &str) -> Result<TouchChangeArg, String> {
    let bad = || format!("expected down:ID@X,Y, move:ID@X,Y or up:ID, got {text:?}");
    let (kind, rest) = text.split_once(':').ok_or_else(bad)?;
    let id = |text: &str| text.trim().parse::<u32>().map_err(|_| bad());
    let point = |rest: &str| -> Result<(u32, [f64; 2]), String> {
        let (point_id, at) = rest.split_once('@').ok_or_else(bad)?;
        Ok((id(point_id)?, parse_point(at).map_err(|_| bad())?))
    };
    match kind {
        "down" => point(rest).map(|(id, at)| TouchChangeArg::Down { id, at }),
        "move" => point(rest).map(|(id, at)| TouchChangeArg::Move { id, at }),
        "up" => Ok(TouchChangeArg::Up { id: id(rest)? }),
        _ => Err(bad()),
    }
}

/// A position, or a range as START,END.
fn parse_range(text: &str) -> Result<[usize; 2], String> {
    let parse = |text: &str| text.trim().parse::<usize>().ok();
    match text.split_once(',') {
        Some((start, end)) => parse(start).zip(parse(end)).map(|(s, e)| [s, e]),
        None => parse(text).map(|pos| [pos, pos]),
    }
    .ok_or_else(|| format!("expected POS or START,END, got {text:?}"))
}

fn parse_size(text: &str) -> Result<[u32; 2], String> {
    let parse = |text: &str| text.trim().parse::<u32>().ok();
    text.split_once(['x', '×'])
        .and_then(|(w, h)| Some([parse(w)?, parse(h)?]))
        .ok_or_else(|| format!("expected WxH, got {text:?}"))
}

/// What to wait for.
#[derive(Subcommand, Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "for", rename_all = "kebab-case")]
pub enum WaitFor {
    /// Wait for a window that matches all of the options to draw and settle, and
    /// print it. A window already open counts, unless --new is given.
    Window(WaitWindowArgs),
    /// Wait until a window hasn't drawn for 200 ms
    Idle(WaitWindowIdArgs),
    /// Wait until a window is closed
    Closed(WaitWindowIdArgs),
    /// Wait until an app started in the compositor exits, and print how
    Exit(WaitExitArgs),
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RunArgs {
    /// Return once the program is started, without waiting for a window
    #[arg(long)]
    #[serde(default)]
    pub no_wait: bool,
    /// How long to wait for the window, in seconds
    #[arg(long, value_name = "SECONDS", default_value_t = 5.0)]
    #[serde(default = "default_run_timeout")]
    pub timeout: f64,
    /// Set an environment variable for the program
    #[arg(short, long = "env", value_name = "NAME=VALUE", value_parser = parse_env)]
    #[serde(default)]
    pub env: Vec<(String, String)>,
    /// The program's working directory; the CLI passes its own
    #[arg(skip)]
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    /// The program, as a path or a name to look up in PATH
    pub program: String,
    /// Arguments for the program
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct LogsArgs {
    /// The process ID, as run printed it
    pub pid: u32,
    /// Only the last N lines
    #[arg(short = 'n', long, value_name = "N")]
    #[serde(default)]
    pub tail: Option<usize>,
    /// Only stdout
    #[arg(long, conflicts_with = "stderr")]
    #[serde(default)]
    pub stdout: bool,
    /// Only stderr
    #[arg(long)]
    #[serde(default)]
    pub stderr: bool,
    /// Keep printing output as it arrives, until every process of the app has exited
    #[arg(short, long)]
    #[serde(default)]
    pub follow: bool,
    /// With --follow, stop after this many seconds
    #[arg(long, value_name = "SECONDS", requires = "follow")]
    #[serde(default)]
    pub timeout: Option<f64>,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ScreenshotArgs {
    /// The window ID
    pub window: u64,
    /// The PNG file to write
    #[arg(short, long, value_name = "FILE")]
    pub output: PathBuf,
    /// Scale it down to the MCP screenshot limits, as the screenshot tool does
    #[arg(long)]
    #[serde(default)]
    pub fit: bool,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct EventsArgs {
    /// Only events of these windows (app-exited events are left out then)
    #[arg(long = "window", value_name = "ID")]
    #[serde(default)]
    pub windows: Vec<u64>,
    /// Stop after this many seconds
    #[arg(long, value_name = "SECONDS")]
    #[serde(default)]
    pub timeout: Option<f64>,
    /// Also every commit of a surface: what it changed and its damage. Many events:
    /// one per frame of each window that draws
    #[arg(long)]
    #[serde(default)]
    pub commits: bool,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct WaitWindowArgs {
    /// The window's app ID
    #[arg(long)]
    #[serde(default)]
    pub app_id: Option<String>,
    /// Text in the window's title
    #[arg(long)]
    #[serde(default)]
    pub title: Option<String>,
    /// The process ID of the window's client
    #[arg(long)]
    #[serde(default)]
    pub pid: Option<u32>,
    /// A dialog of this window
    #[arg(long, value_name = "ID")]
    #[serde(default)]
    pub parent: Option<u64>,
    /// Only windows that open after this command starts
    #[arg(long)]
    #[serde(default)]
    pub new: bool,
    /// How long to wait, in seconds
    #[arg(long, value_name = "SECONDS", default_value_t = 10.0)]
    #[serde(default = "default_wait_timeout")]
    pub timeout: f64,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct WaitWindowIdArgs {
    /// The window ID
    pub window: u64,
    /// How long to wait, in seconds
    #[arg(long, value_name = "SECONDS", default_value_t = 10.0)]
    #[serde(default = "default_wait_timeout")]
    pub timeout: f64,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct WaitExitArgs {
    /// The process ID, as run printed it
    pub pid: u32,
    /// How long to wait, in seconds
    #[arg(long, value_name = "SECONDS", default_value_t = 10.0)]
    #[serde(default = "default_wait_timeout")]
    pub timeout: f64,
}

fn default_run_timeout() -> f64 {
    5.0
}

fn default_wait_timeout() -> f64 {
    10.0
}

fn parse_env(text: &str) -> Result<(String, String), String> {
    let (name, value) = text
        .split_once('=')
        .ok_or_else(|| format!("expected NAME=VALUE, got {text:?}"))?;
    Ok((name.to_owned(), value.to_owned()))
}

/// A line the server sends.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Response {
    /// An event, for `events`.
    Event(EventInfo),
    /// A piece of an app's output, for `logs`.
    Output(OutputEntry),
    /// The request is done; its result.
    Ok(Value),
    /// The request failed.
    Error(String),
}

/// A window, as `windows` and others print it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct WindowEntry {
    pub id: u64,
    pub title: Option<String>,
    pub app_id: Option<String>,
    /// The client (Wayland connection) that owns the window.
    pub client: Option<u64>,
    pub pid: Option<u32>,
    /// [width, height] of a full-resolution screenshot now, or null if the window
    /// hasn't drawn yet.
    pub size: Option<[u32; 2]>,
    /// The window this one is a dialog of.
    pub parent: Option<u64>,
    pub modal: bool,
    pub has_popups: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ClientEntry {
    pub id: u64,
    pub pid: Option<u32>,
    /// The process's name (from `/proc/<pid>/comm`).
    pub name: Option<String>,
    pub windows: Vec<u64>,
}

/// The result of `run`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RunResult {
    pub pid: u32,
    /// Null with --no-wait.
    pub window: Option<WindowEntry>,
}

/// An app started in the compositor, as `apps` prints it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AppEntry {
    pub pid: u32,
    /// How it exited, or null while it runs.
    pub exit: Option<ExitInfo>,
    /// Its first window, if it has opened one that is still open.
    pub window: Option<u64>,
    /// The program and its arguments.
    pub command: Vec<String>,
}

/// One of an app's output streams.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Stream {
    Stdout,
    Stderr,
}

/// A piece of an app's output, all from one stream.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct OutputEntry {
    pub stream: Stream,
    /// Where it starts in the app's output: the bytes of both streams before it.
    pub offset: u64,
    pub text: String,
}

/// The result of `logs`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct LogsResult {
    /// How many bytes of output before what was printed are gone, since only the
    /// last MiB is kept.
    pub dropped: u64,
}

/// The result of `screenshot`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ScreenshotResult {
    /// The screenshot's ID, for --screenshot.
    pub id: u64,
    pub path: PathBuf,
    /// [width, height] of the image.
    pub size: [u32; 2],
    /// [width, height] at full resolution, before --fit scaled it down.
    pub full_size: [u32; 2],
}

/// The result of `window close`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct CloseResult {
    /// Whether the window is gone; false if the app kept it open.
    pub closed: bool,
}

/// The result of `window dismiss-popups`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct DismissPopupsResult {
    /// How many popups were sent popup_done.
    pub dismissed: usize,
    /// Whether the window still has popups: the app kept some open, or didn't
    /// close them yet (with --no-wait).
    pub has_popups: bool,
}

/// The result of `window resize`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ResizeResult {
    /// The size asked for, in logical pixels: the one given, clamped to the output.
    pub size: [u32; 2],
}

/// The result of `mouse position`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PointerResult {
    pub x: f64,
    pub y: f64,
    /// The cursor the app chose (a CSS name such as text or pointer, or hidden), if
    /// the pointer is in the window and the app named one.
    pub cursor: Option<String>,
}

/// The result of `clipboard get`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ClipboardResult {
    pub text: String,
    /// Whether there was more than the CLI's limit (64 MiB).
    pub truncated: bool,
    /// Whether invalid UTF-8 was replaced with U+FFFD.
    pub lossy: bool,
}

/// The result of `ime status`: the text field that takes text from the input
/// method, or null.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TextInputResult {
    /// The window with the text field.
    pub window: Option<u64>,
    /// What the text is, as the app said when it enabled text input: normal, alpha,
    /// digits, number, phone, url, email, name, password, pin, date, time, datetime
    /// or terminal.
    pub purpose: String,
    /// How the text should be handled, such as hidden-text or multiline.
    pub hints: Vec<String>,
}

/// The result of `decorations`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct DecorationsResult {
    /// client or server, or null if the app uses no decoration protocol.
    pub mode: Option<String>,
}

/// A commit of a surface, as an event.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct CommitEntry {
    /// The window the surface belongs to, at any depth; null for cursors and
    /// surfaces without a role.
    pub window: Option<u64>,
    /// The surface's client (Wayland connection).
    pub client: Option<u64>,
    /// The surface's protocol ID in its client.
    pub surface: u32,
    /// toplevel, popup, subsurface, cursor, another role's name, or none.
    pub role: String,
    /// What the commit did with the buffer: kept, attached or removed.
    pub buffer: String,
    /// The buffer the surface has after the commit, if any.
    pub current_buffer: Option<BufferEntry>,
    /// The damage as the client sent it, in order.
    pub damage: Vec<DamageEntry>,
    /// The compositor's clock, in seconds.
    pub time: f64,
}

/// A surface's buffer.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct BufferEntry {
    /// [width, height] in buffer pixels.
    pub size: [i32; 2],
    pub scale: i32,
    /// normal, 90, 180, 270, flipped, flipped-90, flipped-180 or flipped-270.
    pub transform: String,
    /// The viewport (`wp_viewport`), if the client set one.
    pub viewport: Option<ViewportEntry>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ViewportEntry {
    /// [x, y, width, height] of the buffer shown, after its scale and transform.
    pub source: [f64; 4],
    /// [width, height] the surface shows it at, in logical pixels.
    pub size: [i32; 2],
}

/// A damaged rectangle, [x, y, width, height].
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum DamageEntry {
    /// In surface-local logical coordinates (`wl_surface.damage`).
    Surface([i32; 4]),
    /// In buffer pixels (`wl_surface.damage_buffer`).
    Buffer([i32; 4]),
}

/// How an app exited.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct ExitInfo {
    /// The exit code, if it exited normally.
    pub code: Option<i32>,
    /// The signal that killed it, if one did.
    pub signal: Option<i32>,
}

/// An event, for `events`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum EventInfo {
    /// A window drew for the first time.
    WindowCreated(WindowEntry),
    TitleChanged {
        id: u64,
        title: Option<String>,
    },
    WindowClosed {
        id: u64,
    },
    AppExited {
        pid: u32,
        #[serde(flatten)]
        exit: ExitInfo,
    },
    /// A surface's commit was applied (`events --commits`).
    Committed(CommitEntry),
}

impl EventInfo {
    /// The window the event is about, if any.
    pub fn window(&self) -> Option<u64> {
        match *self {
            Self::WindowCreated(WindowEntry { id, .. })
            | Self::TitleChanged { id, .. }
            | Self::WindowClosed { id } => Some(id),
            Self::Committed(ref commit) => commit.window,
            Self::AppExited { .. } => None,
        }
    }
}

/// `id=3 app_id="org.example.App" title="Title" pid=42 client=2 size=668x458
/// parent=2 modal popups`, leaving out what is unknown.
pub fn format_window(window: &WindowEntry) -> String {
    format!("id={}{}", window.id, window_details(window, None))
}

/// What [`format_window`] says after the ID, starting with a space; without the
/// process ID if it is `known_pid`.
fn window_details(window: &WindowEntry, known_pid: Option<u32>) -> String {
    let mut line = String::new();
    if let Some(app_id) = &window.app_id {
        let _ = write!(line, " app_id={app_id:?}");
    }
    if let Some(title) = &window.title {
        let _ = write!(line, " title={title:?}");
    }
    if let Some(pid) = window.pid.filter(|&pid| Some(pid) != known_pid) {
        let _ = write!(line, " pid={pid}");
    }
    if let Some(client) = window.client {
        let _ = write!(line, " client={client}");
    }
    if let Some([w, h]) = window.size {
        let _ = write!(line, " size={w}x{h}");
    }
    if let Some(parent) = window.parent {
        let _ = write!(line, " parent={parent}");
    }
    if window.modal {
        line += " modal";
    }
    if window.has_popups {
        line += " popups";
    }
    line
}

/// `code=1` or `signal=9`.
pub fn format_exit(exit: &ExitInfo) -> String {
    match (exit.code, exit.signal) {
        (Some(code), _) => format!("code={code}"),
        (None, Some(signal)) => format!("signal={signal}"),
        (None, None) => "unknown".to_owned(),
    }
}

/// `pid=42 running window=3 command="app --flag 'a b'"`, or with `code=1` or
/// `signal=9` for an app that exited, leaving out what is unknown.
pub fn format_app(app: &AppEntry) -> String {
    let mut line = format!("pid={} ", app.pid);
    match &app.exit {
        Some(exit) => line += &format_exit(exit),
        None => line += "running",
    }
    if let Some(window) = app.window {
        let _ = write!(line, " window={window}");
    }
    let command: Vec<String> = app.command.iter().map(|arg| shell_quote(arg)).collect();
    let _ = write!(line, " command={:?}", command.join(" "));
    line
}

/// An argument as a shell would need it: as it is if it has only safe characters,
/// else in single quotes.
fn shell_quote(arg: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_-+=./:,@%".contains(c);
    if !arg.is_empty() && arg.chars().all(safe) {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

/// An event as a line: its type, then its fields as `key=value`.
pub fn format_event(event: &EventInfo) -> String {
    match event {
        EventInfo::WindowCreated(window) => format!("window-created {}", format_window(window)),
        EventInfo::TitleChanged { id, title } => match title {
            Some(title) => format!("title-changed id={id} title={title:?}"),
            None => format!("title-changed id={id}"),
        },
        EventInfo::WindowClosed { id } => format!("window-closed id={id}"),
        EventInfo::AppExited { pid, exit } => format!("app-exited pid={pid} {}", format_exit(exit)),
        EventInfo::Committed(commit) => format_commit(commit),
    }
}

/// `committed window=3 client=2 surface=14 role=toplevel buffer=attached
/// size=800x600 scale=2 damage=800x600+0+0 time=1.250000`, leaving out what is
/// unknown or usual (no damage, a normal transform, no viewport). Rectangles are
/// WxH+X+Y; damage is in surface coordinates, buffer_damage in buffer pixels.
pub fn format_commit(commit: &CommitEntry) -> String {
    let mut line = "committed".to_owned();
    if let Some(window) = commit.window {
        let _ = write!(line, " window={window}");
    }
    if let Some(client) = commit.client {
        let _ = write!(line, " client={client}");
    }
    let _ = write!(
        line,
        " surface={} role={} buffer={}",
        commit.surface, commit.role, commit.buffer
    );
    if let Some(buffer) = &commit.current_buffer {
        let [w, h] = buffer.size;
        let _ = write!(line, " size={w}x{h} scale={}", buffer.scale);
        if buffer.transform != "normal" {
            let _ = write!(line, " transform={}", buffer.transform);
        }
        if let Some(viewport) = &buffer.viewport {
            let [x, y, w, h] = viewport.source;
            let [dw, dh] = viewport.size;
            let _ = write!(line, " viewport={w}x{h}+{x}+{y} viewport_size={dw}x{dh}");
        }
    }
    let rects = |buffer: bool| -> Vec<String> {
        (commit.damage.iter())
            .filter_map(|damage| match (*damage, buffer) {
                (DamageEntry::Surface(rect), false) | (DamageEntry::Buffer(rect), true) => {
                    let [x, y, w, h] = rect;
                    Some(format!("{w}x{h}+{x}+{y}"))
                }
                _ => None,
            })
            .collect()
    };
    for (name, rects) in [("damage", rects(false)), ("buffer_damage", rects(true))] {
        if !rects.is_empty() {
            let _ = write!(line, " {name}={}", rects.join(","));
        }
    }
    let _ = write!(line, " time={:.6}", commit.time);
    line
}

/// A request's result as text, for the CLI: lines without a trailing newline, or
/// nothing.
pub fn format_result(request: &Request, result: Value) -> Result<String, serde_json::Error> {
    fn lines<T>(items: Vec<T>, f: impl Fn(&T) -> String) -> String {
        items.iter().map(f).collect::<Vec<_>>().join("\n")
    }
    Ok(match request {
        Request::Windows => lines(serde_json::from_value(result)?, format_window),
        Request::Clients => lines(serde_json::from_value(result)?, |client: &ClientEntry| {
            let mut line = format!("id={}", client.id);
            if let Some(pid) = client.pid {
                let _ = write!(line, " pid={pid}");
            }
            if let Some(name) = &client.name {
                let _ = write!(line, " name={name:?}");
            }
            let windows: Vec<String> = client.windows.iter().map(u64::to_string).collect();
            if !windows.is_empty() {
                let _ = write!(line, " windows={}", windows.join(","));
            }
            line
        }),
        Request::Apps => lines(serde_json::from_value(result)?, format_app),
        Request::Run(_) => {
            let run: RunResult = serde_json::from_value(result)?;
            match run.window {
                Some(window) => format!(
                    "pid={} window={}{}",
                    run.pid,
                    window.id,
                    window_details(&window, Some(run.pid))
                ),
                None => format!("pid={}", run.pid),
            }
        }
        Request::Screenshot(_) => {
            let shot: ScreenshotResult = serde_json::from_value(result)?;
            let [w, h] = shot.size;
            let mut line = format!("id={} path={:?} size={w}x{h}", shot.id, shot.path);
            if shot.size != shot.full_size {
                let [w, h] = shot.full_size;
                let _ = write!(line, " scaled_from={w}x{h}");
            }
            line
        }
        Request::Window(WindowRequest::Close(_)) => {
            let close: CloseResult = serde_json::from_value(result)?;
            if close.closed { "closed" } else { "open" }.to_owned()
        }
        Request::Window(WindowRequest::DismissPopups(_)) => {
            let result: DismissPopupsResult = serde_json::from_value(result)?;
            let mut line = format!("dismissed={}", result.dismissed);
            if result.has_popups {
                line += " popups";
            }
            line
        }
        Request::Window(WindowRequest::Resize(_)) => {
            let [w, h] = serde_json::from_value::<ResizeResult>(result)?.size;
            format!("size={w}x{h}")
        }
        Request::Mouse(MouseRequest::Position(_)) => {
            let pointer: PointerResult = serde_json::from_value(result)?;
            let mut line = format!("x={} y={}", pointer.x, pointer.y);
            if let Some(cursor) = pointer.cursor {
                let _ = write!(line, " cursor={cursor}");
            }
            line
        }
        Request::Clipboard(ClipboardRequest::Get(_)) => {
            serde_json::from_value::<ClipboardResult>(result)?.text
        }
        Request::Device(DeviceRequest::List) => {
            lines(serde_json::from_value(result)?, |device: &String| {
                device.clone()
            })
        }
        Request::Ime(ImeRequest::Status(_)) => {
            match serde_json::from_value::<Option<TextInputResult>>(result)? {
                Some(field) => {
                    let mut line = String::new();
                    if let Some(window) = field.window {
                        let _ = write!(line, "window={window} ");
                    }
                    let _ = write!(line, "purpose={}", field.purpose);
                    if !field.hints.is_empty() {
                        let _ = write!(line, " hints={}", field.hints.join(","));
                    }
                    line
                }
                None => "none".to_owned(),
            }
        }
        Request::Window(WindowRequest::Decorations(_)) => {
            serde_json::from_value::<DecorationsResult>(result)?
                .mode
                .unwrap_or_else(|| "none".to_owned())
        }
        Request::Window(WindowRequest::Focus(_))
        | Request::Click(_)
        | Request::Move(_)
        | Request::Drag(_)
        | Request::Mouse(MouseRequest::Down(_) | MouseRequest::Up(_))
        | Request::Scroll(_)
        | Request::Touch(_)
        | Request::PointerGesture(_)
        | Request::Device(DeviceRequest::Add(_) | DeviceRequest::Remove(_))
        | Request::Type(_)
        | Request::Ime(ImeRequest::Insert(_) | ImeRequest::Preedit(_))
        | Request::Key(_)
        | Request::Clipboard(ClipboardRequest::Set(_)) => String::new(),
        Request::Events(_) | Request::Logs(_) => String::new(),
        Request::Wait(WaitFor::Window(_)) => format_window(&serde_json::from_value(result)?),
        Request::Wait(WaitFor::Exit(_)) => format_exit(&serde_json::from_value(result)?),
        Request::Wait(WaitFor::Idle(_) | WaitFor::Closed(_)) => String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_as_json() {
        let request: Request = serde_json::from_str(r#"{"cmd": "windows"}"#).unwrap();
        assert_eq!(request, Request::Windows);
        let request: Request = serde_json::from_str(
            r#"{"cmd": "wait", "args": {"for": "window", "app_id": "org.example"}}"#,
        )
        .unwrap();
        let Request::Wait(WaitFor::Window(args)) = request else {
            panic!("{request:?}");
        };
        assert_eq!(args.app_id.as_deref(), Some("org.example"));
        assert_eq!(args.timeout, 10.0);
        let request: Request =
            serde_json::from_str(r#"{"cmd": "run", "args": {"program": "foot"}}"#).unwrap();
        let Request::Run(args) = request else {
            panic!("{request:?}");
        };
        assert_eq!((args.timeout, args.args.len()), (5.0, 0));
        // What the CLI sends, read back
        let json = serde_json::to_string(&Request::Run(args.clone())).unwrap();
        assert_eq!(
            serde_json::from_str::<Request>(&json).unwrap(),
            Request::Run(args)
        );
    }

    #[test]
    fn grouped_requests_as_json() {
        let request: Request =
            serde_json::from_str(r#"{"cmd": "window", "args": {"do": "close", "window": 3}}"#)
                .unwrap();
        let Request::Window(WindowRequest::Close(args)) = &request else {
            panic!("{request:?}");
        };
        assert_eq!((args.window, args.settle.no_wait), (3, false));
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), request);
        let request: Request =
            serde_json::from_str(r#"{"cmd": "touch", "args": {"do": "cancel"}}"#).unwrap();
        assert_eq!(request, Request::Touch(TouchRequest::Cancel));
        let request: Request = serde_json::from_str(
            r#"{"cmd": "key", "args": {"window": 3, "keys": ["shift"], "hold": 0.5}}"#,
        )
        .unwrap();
        let Request::Key(args) = request else {
            panic!("{request:?}");
        };
        assert_eq!((args.repeat, args.hold), (1, Some(0.5)));
    }

    #[test]
    fn responses_as_json() {
        let event = Response::Event(EventInfo::AppExited {
            pid: 42,
            exit: ExitInfo {
                code: Some(1),
                signal: None,
            },
        });
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"event":{"type":"app-exited","pid":42,"code":1,"signal":null}}"#
        );
        assert_eq!(
            serde_json::to_string(&Response::Error("no".into())).unwrap(),
            r#"{"error":"no"}"#
        );
    }

    #[test]
    fn touch_changes_and_ranges() {
        assert_eq!(
            parse_touch_change("down:2@10,20.5"),
            Ok(TouchChangeArg::Down {
                id: 2,
                at: [10.0, 20.5]
            })
        );
        assert_eq!(
            parse_touch_change("move:0@1,2"),
            Ok(TouchChangeArg::Move {
                id: 0,
                at: [1.0, 2.0]
            })
        );
        assert_eq!(parse_touch_change("up:3"), Ok(TouchChangeArg::Up { id: 3 }));
        for bad in ["down:1", "up:x", "lift:1", "down:1@2", "2@1,1"] {
            assert!(parse_touch_change(bad).is_err(), "{bad}");
        }
        assert_eq!(parse_range("3"), Ok([3, 3]));
        assert_eq!(parse_range("1,4"), Ok([1, 4]));
        assert!(parse_range("-1").is_err());
        let json = serde_json::to_string(&TouchChangeArg::Up { id: 3 }).unwrap();
        assert_eq!(json, r#"{"up":{"id":3}}"#);
    }

    #[test]
    fn commit_lines() {
        let mut commit = CommitEntry {
            window: Some(3),
            client: Some(2),
            surface: 14,
            role: "toplevel".into(),
            buffer: "attached".into(),
            current_buffer: Some(BufferEntry {
                size: [800, 600],
                scale: 2,
                transform: "normal".into(),
                viewport: None,
            }),
            damage: vec![
                DamageEntry::Surface([0, 0, 400, 300]),
                DamageEntry::Buffer([10, 20, 30, 40]),
                DamageEntry::Surface([1, 2, 3, 4]),
            ],
            time: 1.25,
        };
        assert_eq!(
            format_event(&EventInfo::Committed(commit.clone())),
            "committed window=3 client=2 surface=14 role=toplevel buffer=attached \
             size=800x600 scale=2 damage=400x300+0+0,3x4+1+2 buffer_damage=30x40+10+20 \
             time=1.250000"
        );
        commit.window = None;
        commit.role = "cursor".into();
        commit.buffer = "kept".into();
        commit.current_buffer = None;
        commit.damage.clear();
        assert_eq!(
            format_commit(&commit),
            "committed client=2 surface=14 role=cursor buffer=kept time=1.250000"
        );
        let json = serde_json::to_value(DamageEntry::Buffer([1, 2, 3, 4])).unwrap();
        assert_eq!(json, serde_json::json!({"buffer": [1, 2, 3, 4]}));
    }

    #[test]
    fn app_lines() {
        let mut app = AppEntry {
            pid: 42,
            exit: None,
            window: Some(3),
            command: vec![
                "app".into(),
                "--name=it's".into(),
                "".into(),
                "a/b.c".into(),
            ],
        };
        assert_eq!(
            format_app(&app),
            r#"pid=42 running window=3 command="app '--name=it'\\''s' '' a/b.c""#
        );
        app.exit = Some(ExitInfo {
            code: None,
            signal: Some(9),
        });
        app.window = None;
        app.command.truncate(1);
        assert_eq!(format_app(&app), r#"pid=42 signal=9 command="app""#);
        let output = Response::Output(OutputEntry {
            stream: Stream::Stderr,
            offset: 3,
            text: "oops\n".into(),
        });
        assert_eq!(
            serde_json::to_string(&output).unwrap(),
            r#"{"output":{"stream":"stderr","offset":3,"text":"oops\n"}}"#
        );
    }

    #[test]
    fn window_lines() {
        let window = WindowEntry {
            id: 3,
            title: Some("A \"quoted\" title".into()),
            app_id: Some("org.example".into()),
            client: Some(2),
            pid: Some(42),
            size: Some([668, 458]),
            parent: None,
            modal: false,
            has_popups: true,
        };
        assert_eq!(
            format_window(&window),
            r#"id=3 app_id="org.example" title="A \"quoted\" title" pid=42 client=2 size=668x458 popups"#
        );
        let run = Request::Run(RunArgs {
            no_wait: false,
            timeout: 5.0,
            env: Vec::new(),
            cwd: None,
            program: "app".into(),
            args: Vec::new(),
        });
        let result = serde_json::to_value(RunResult {
            pid: 42,
            window: Some(window),
        })
        .unwrap();
        // The window's process is the one started, so it isn't repeated
        assert_eq!(
            format_result(&run, result).unwrap(),
            r#"pid=42 window=3 app_id="org.example" title="A \"quoted\" title" client=2 size=668x458 popups"#
        );
    }
}
