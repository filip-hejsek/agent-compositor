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
    /// directory; its stdout and stderr go to the compositor's log.
    Run(RunArgs),
    /// Save a screenshot of a window, with its popups, as a PNG file
    ///
    /// Full resolution (the output's scale) unless --fit is given. Prints the
    /// screenshot's ID, for --screenshot in input commands, the path and the size.
    /// Doesn't change which screenshot the MCP tools' coordinates refer to.
    Screenshot(ScreenshotArgs),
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
    /// Press a mouse button, and keep it pressed until mouse-up
    MouseDown(ButtonArgs),
    /// Release a mouse button pressed with mouse-down
    MouseUp(ButtonArgs),
    /// Scroll with the mouse wheel
    Scroll(ScrollArgs),
    /// Type text as key presses (newlines as Return, tabs as Tab)
    Type(TextArgs),
    /// Insert text literally through the input method, without key presses
    ///
    /// Fails if no text field in the window takes text from an input method.
    Insert(TextArgs),
    /// Press keys or key combinations in turn, such as `ctrl+a Delete Return`
    ///
    /// Names are X keysym names (Return, Tab, F5, a) or single characters, with
    /// modifiers shift, ctrl, alt and super joined by '+'.
    Key(KeyArgs),
    /// Hold a key or combination down for a while, then release it
    HoldKey(HoldKeyArgs),
    /// Print where the pointer last was in a window, and the cursor the app chose
    Pointer(PointerArgs),
    /// Read or set the clipboard, which all windows share
    #[command(subcommand)]
    Clipboard(ClipboardRequest),
    /// Print events as they happen, until interrupted or --timeout
    ///
    /// window-created, title-changed, window-closed and app-exited, one per line.
    Events(EventsArgs),
    /// Wait for a window, for a window to stop drawing or close, or for an app to
    /// exit
    #[command(subcommand)]
    Wait(WaitFor),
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
    /// Modifier keys to hold, such as ctrl or ctrl+shift
    #[arg(long, value_name = "KEYS")]
    #[serde(default)]
    pub mods: Option<String>,
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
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
    #[command(flatten)]
    #[serde(flatten)]
    pub settle: Settle,
}

#[derive(Args, Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct HoldKeyArgs {
    /// The window ID
    pub window: u64,
    /// A key or combination, such as shift or ctrl+Right
    pub keys: String,
    /// How long to hold it, in seconds; other commands work meanwhile
    pub seconds: f64,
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

fn parse_point(text: &str) -> Result<[f64; 2], String> {
    let parse = |text: &str| text.trim().parse::<f64>().ok().filter(|n| n.is_finite());
    text.split_once(',')
        .and_then(|(x, y)| Some([parse(x)?, parse(y)?]))
        .ok_or_else(|| format!("expected X,Y, got {text:?}"))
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

/// The result of `close`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct CloseResult {
    /// Whether the window is gone; false if the app kept it open.
    pub closed: bool,
}

/// The result of `resize`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ResizeResult {
    /// The size asked for, in logical pixels: the one given, clamped to the output.
    pub size: [u32; 2],
}

/// The result of `pointer`.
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
}

impl EventInfo {
    /// The window the event is about, if any.
    pub fn window(&self) -> Option<u64> {
        match *self {
            Self::WindowCreated(WindowEntry { id, .. })
            | Self::TitleChanged { id, .. }
            | Self::WindowClosed { id } => Some(id),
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
    }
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
        Request::Close(_) => {
            let close: CloseResult = serde_json::from_value(result)?;
            if close.closed { "closed" } else { "open" }.to_owned()
        }
        Request::Resize(_) => {
            let [w, h] = serde_json::from_value::<ResizeResult>(result)?.size;
            format!("size={w}x{h}")
        }
        Request::Pointer(_) => {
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
        Request::Focus(_)
        | Request::Click(_)
        | Request::Move(_)
        | Request::Drag(_)
        | Request::MouseDown(_)
        | Request::MouseUp(_)
        | Request::Scroll(_)
        | Request::Type(_)
        | Request::Insert(_)
        | Request::Key(_)
        | Request::HoldKey(_)
        | Request::Clipboard(ClipboardRequest::Set(_)) => String::new(),
        Request::Events(_) => String::new(),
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
