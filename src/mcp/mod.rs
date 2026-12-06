//! The MCP server, over stdio.
//!
//! The compositor runs on the calloop event loop on the main thread, and the MCP
//! server runs on a tokio runtime on a second thread. Tool calls are sent to the
//! compositor as closures over a calloop channel, and their results come back over a
//! oneshot channel. The compositor stops when the MCP client disconnects.

use std::{
    error::Error,
    io::Cursor,
    os::unix::process::ExitStatusExt,
    path::PathBuf,
    process::ExitStatus,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use rmcp::{
    ErrorData as McpError, Json, ServerHandler, ServiceExt,
    handler::server::tool::ToolCallContext,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
        ServerCapabilities, ServerConfig,
    },
    service::RequestContext,
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use smithay::{
    backend::input::ButtonState,
    input::pointer::CursorImageStatus,
    reexports::{
        calloop::{
            EventLoop,
            channel::{self, Sender},
        },
        wayland_server::Display,
    },
    utils::{Physical, Size},
};
use tokio::sync::oneshot;

use crate::{
    ClipboardError, Commits, Config, Event, FileDialog, FileDialogId, FileDialogKind, MouseButton,
    Screenshot, Selection, Tessera, WindowId,
    accessibility::{self, AccessibilityError},
    agent::{Agent, ImageLimits},
};

mod actions;
mod schema;

use actions::{
    Action, ClickParams, DragParams, HoldKeyParams, KeyParams, MouseButtonParams, MouseMoveParams,
    RunActionsParams, ScrollParams, TypeParams, WaitParams,
};

const INSTRUCTIONS: &str = "\
A headless Wayland compositor. Start graphical apps with start_app, which waits \
for the app's first window and returns it, find other windows with list_windows, and \
look at them with screenshot. If an app has no window yet when start_app returns, \
call list_windows later.

There is no global screen: every window has its own coordinate space. Always pass \
window_id, and only use coordinates from that window's latest screenshot. Take a \
screenshot after acting to check the result: input tools return once the window \
has redrawn and settled (after at most about a second), so the screenshot shows \
the effect. Pass screenshot: true to start_app or an input tool to get the \
screenshot in the same call. The window you act on gets keyboard \
focus, and keys go to whatever has focus inside it. Keyboard shortcuts are often \
more reliable than the mouse, for example for dropdowns and scrolling. For short \
sequences, such as click, type and key Return, use run_actions. To find \
controls and read text without an image, use accessibility_tree. Use zoom \
to read small text. To move text in or out of apps, use set_clipboard and \
get_clipboard with ctrl+v and ctrl+c. To see what many windows show at once, for example after an \
app opened several, use preview_windows. Results end with notes about windows \
that opened or closed and apps that exited since the previous result.";

/// After an input action, the tool waits for the window to settle: until it has
/// redrawn and then been idle for `SETTLE_IDLE`, or it hasn't redrawn within
/// `SETTLE_FIRST_COMMIT` (the action changed nothing visible, or opened another
/// window), or `SETTLE_MAX` has passed (it is animating). See planning/DECISIONS.md.
const SETTLE_IDLE: Duration = Duration::from_millis(200);
const SETTLE_FIRST_COMMIT: Duration = Duration::from_millis(300);
const SETTLE_MAX: Duration = Duration::from_secs(1);
/// How often to check for commits while settling.
const SETTLE_POLL: Duration = Duration::from_millis(10);

/// How long `start_app` waits for a new window, and how often it checks.
const START_TIMEOUT: Duration = Duration::from_secs(5);
const START_POLL: Duration = Duration::from_millis(20);
/// How long `start_app` waits for a new window to settle, at most. Longer than
/// `SETTLE_MAX`, because apps often draw a few times while they start.
const START_SETTLE_MAX: Duration = Duration::from_secs(2);

/// The most windows `preview_windows` shows images of in one call, to keep the
/// number of images in the conversation down.
const MAX_PREVIEWS: usize = 16;

/// The most text `get_clipboard` returns, and how long it waits for the app that owns
/// the clipboard to send it.
const CLIPBOARD_LIMIT: usize = 1024 * 1024;
const CLIPBOARD_TIMEOUT: Duration = Duration::from_secs(2);

/// A piece of work for the compositor thread.
type Job = Box<dyn FnOnce(&mut Agent) + Send>;

/// Runs the compositor with an MCP server on stdin and stdout, until the client
/// disconnects.
///
/// Logs must not go to stdout. Programs started by the compositor get `/dev/null` as
/// stdin, and their stdout goes to stderr.
pub fn run_stdio(config: Config, image_limits: ImageLimits) -> Result<(), Box<dyn Error>> {
    let mut event_loop: EventLoop<Agent> = EventLoop::try_new()?;
    let display: Display<Tessera> = Display::new()?;
    let tessera = Tessera::new(&mut event_loop, display, config);
    tracing::info!("listening on {:?}", tessera.socket_name);
    let mut state = Agent::new(tessera, image_limits);

    let notes = Notes::default();
    let (job_sender, job_channel) = channel::channel::<Job>();
    event_loop
        .handle()
        .insert_source(job_channel, |event, _, state| match event {
            channel::Event::Msg(job) => job(state),
            // The server is gone, so the client disconnected
            channel::Event::Closed => state.tessera().loop_signal.stop(),
        })?;

    let server_thread = thread::Builder::new().name("mcp".into()).spawn({
        let notes = notes.clone();
        move || serve_stdio(job_sender, notes)
    })?;

    event_loop.run(None, &mut state, |state| {
        state.tessera_mut().refresh();
        notes.queue(state);
    })?;

    match server_thread.join() {
        Ok(result) => result.map_err(|err| err as Box<dyn Error>),
        Err(_) => Err("MCP server thread panicked".into()),
    }
}

fn serve_stdio(job_sender: Sender<Job>, notes: Notes) -> Result<(), Box<dyn Error + Send + Sync>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let server = Server::new(job_sender, notes)
            .serve(rmcp::transport::stdio_pipes())
            .await?;
        server.waiting().await?;
        Ok(())
    })
}

/// Notes about compositor events for the agent, waiting for the next tool result.
#[derive(Clone, Default)]
struct Notes(Arc<Mutex<Vec<Note>>>);

struct Note {
    event: Event,
    text: String,
}

impl Notes {
    /// Takes the compositor's events, logs them and queues notes about them. Runs on
    /// the compositor thread after every batch of events, and in jobs that need the
    /// notes up to date.
    fn queue(&self, state: &mut Agent) {
        let events = state.tessera_mut().take_events();
        let state = state.tessera();
        if events.is_empty() {
            return;
        }
        let mut notes = self.0.lock().unwrap();
        for event in events {
            log_event(state, &event);
            if let Some(text) = describe_event(state, &event) {
                notes.push(Note { event, text });
            }
        }
    }

    /// Drops the notes about events that a tool result already tells about.
    fn forget(&self, mut f: impl FnMut(&Event) -> bool) {
        self.0.lock().unwrap().retain(|note| !f(&note.event));
    }

    /// Adds the queued notes to a tool result, as one text block, and empties the
    /// queue. They go after the text, but before the first image and its caption.
    fn attach(&self, result: &mut CallToolResult) {
        let notes = std::mem::take(&mut *self.0.lock().unwrap());
        if notes.is_empty() {
            return;
        }
        let lines: Vec<String> = notes.into_iter().map(|note| note.text).collect();
        let content = &mut result.content;
        let index = match content.iter().position(|block| block.as_image().is_some()) {
            Some(i) if i > 0 && content[i - 1].as_text().is_some() => i - 1,
            Some(i) => i,
            None => content.len(),
        };
        content.insert(index, ContentBlock::text(lines.join("\n")));
    }
}

fn log_event(state: &Tessera, event: &Event) {
    match *event {
        Event::WindowCreated(id) => {
            let info = state.window_info(id);
            let title = info.as_ref().and_then(|info| info.title.as_deref());
            let app_id = info.as_ref().and_then(|info| info.app_id.as_deref());
            tracing::info!(%id, ?title, ?app_id, "window created");
        }
        Event::WindowTitleChanged(id) => {
            let title = state.window_info(id).and_then(|info| info.title);
            tracing::debug!(%id, ?title, "window title changed");
        }
        Event::WindowDestroyed(id) => tracing::info!(%id, "window destroyed"),
        // Logged by the compositor; commits and frames aren't turned on
        Event::AppExited { .. } | Event::Committed(_) | Event::Frame(_) => {}
        // Logged by the compositor
        Event::FileDialogOpened(_) | Event::FileDialogClosed(_) => {}
    }
}

/// A line for the agent about an event, or `None` for events it doesn't need to
/// hear about: title changes are frequent, and list_windows has the titles.
fn describe_event(state: &Tessera, event: &Event) -> Option<String> {
    match *event {
        Event::WindowCreated(id) => {
            let mut line = format!("New window: id={id}");
            if let Some(info) = state.window_info(id) {
                if let Some(app_id) = info.app_id {
                    line += &format!(" app_id={app_id:?}");
                }
                if let Some(title) = info.title {
                    line += &format!(" title={title:?}");
                }
                if let Some(parent) = info.parent {
                    line += &format!(" parent={parent}");
                }
                if info.modal {
                    line += " modal";
                }
                if let Some(pid) = info.pid {
                    line += &format!(" pid={pid}");
                }
            }
            Some(line)
        }
        Event::WindowTitleChanged(_) | Event::Committed(_) | Event::Frame(_) => None,
        Event::WindowDestroyed(id) => Some(format!("Window {id} closed.")),
        Event::AppExited { pid, status } => {
            let mut line = format!("App exited: pid={pid}");
            if let Some(code) = status.code() {
                line += &format!(" code={code}");
            } else if let Some(signal) = status.signal() {
                line += &format!(" signal={signal}");
            }
            Some(line)
        }
        Event::FileDialogOpened(id) => Some(match state.file_dialog(id) {
            Some(dialog) => describe_file_dialog(&dialog),
            None => format!("File dialog {id} opened (already answered)."),
        }),
        Event::FileDialogClosed(id) => Some(format!("File dialog {id} was closed by the app.")),
    }
}

/// A line about a file dialog an app opened, saying what it asks for.
fn describe_file_dialog(dialog: &FileDialog) -> String {
    let mut line = format!("File dialog {}", dialog.id);
    match dialog.window {
        Some(window) => line += &format!(" opened by window {window}"),
        None => line += " opened",
    }
    if let Some(pid) = dialog.pid {
        line += &format!(" (pid={pid})");
    }
    line += &format!(": {:?} asks ", dialog.title);
    line += &match &dialog.kind {
        FileDialogKind::Open {
            multiple,
            directory: true,
        } => format!(
            "for {} to open",
            if *multiple { "folders" } else { "a folder" }
        ),
        FileDialogKind::Open { multiple, .. } => {
            format!("for {} to open", if *multiple { "files" } else { "a file" })
        }
        FileDialogKind::Save { current_name } => match current_name {
            Some(name) => format!("where to save a file, suggesting {name:?}"),
            None => "where to save a file".into(),
        },
        FileDialogKind::SaveFiles { files } => {
            format!("for a folder to save {files:?} in")
        }
    };
    if let Some(folder) = &dialog.current_folder {
        line += &format!(", starting in {}", folder.display());
    }
    if !dialog.filters.is_empty() {
        let filters: Vec<String> = (dialog.filters.iter())
            .map(|filter| format!("{} ({})", filter.name, filter.patterns.join(", ")))
            .collect();
        line += &format!(", filters: {}", filters.join("; "));
    }
    line + ". Answer it with answer_file_dialog."
}

#[derive(Clone)]
struct Server {
    jobs: Sender<Job>,
    notes: Notes,
    tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
struct StartAppParams {
    /// The program to run, as a path or a name to look up in PATH.
    program: String,
    /// Arguments for the program.
    #[serde(default)]
    args: Vec<String>,
    /// Also return a screenshot of the window that start_app returns.
    #[serde(default)]
    screenshot: bool,
}

#[derive(Serialize, JsonSchema)]
struct StartAppResult {
    /// Process ID of the started program.
    pid: u32,
    /// The program's first window, once it has drawn, or null if none did within 5 s.
    /// A program that hands over to a running instance of the app gets the window
    /// that instance opens.
    window: Option<WindowEntry>,
    /// How the program exited, if it did while start_app waited. A program that
    /// fails exits before opening a window.
    exit: Option<ExitInfo>,
}

#[derive(Serialize, JsonSchema)]
struct ExitInfo {
    /// The exit code, if the program exited normally.
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<i32>,
    /// The signal that killed the program, if one did.
    #[serde(skip_serializing_if = "Option::is_none")]
    signal: Option<i32>,
}

impl From<ExitStatus> for ExitInfo {
    fn from(status: ExitStatus) -> Self {
        Self {
            code: status.code(),
            signal: status.signal(),
        }
    }
}

#[derive(Serialize, JsonSchema)]
struct WindowList {
    windows: Vec<WindowEntry>,
}

#[derive(Serialize, JsonSchema)]
struct WindowEntry {
    /// The window ID, for other tools. IDs are never reused.
    id: u64,
    title: Option<String>,
    /// The Wayland app ID, usually the name of the app's desktop file.
    app_id: Option<String>,
    /// The ID of the client (Wayland connection) that owns the window, from
    /// list_clients.
    client: Option<u64>,
    /// Process ID of the program that owns the window.
    pid: Option<u32>,
    /// [width, height] of a screenshot taken now, in pixels: the window and its open
    /// popups. Null if the window hasn't drawn yet.
    size: Option<[u32; 2]>,
    /// The ID of the window this one is a dialog of.
    parent: Option<u64>,
    /// Whether the window is a modal dialog, which the app expects closed before
    /// its parent is used again. Only some apps say so (GTK 4).
    modal: bool,
    /// Whether a menu or other popup is open in the window.
    has_popups: bool,
}

#[derive(Serialize, JsonSchema)]
struct ClientList {
    clients: Vec<ClientEntry>,
}

#[derive(Serialize, JsonSchema)]
struct ClientEntry {
    /// The client ID, as in list_windows. IDs are never reused.
    id: u64,
    /// Process ID of the program that made the connection.
    pid: Option<u32>,
    /// The process's name, at most 15 bytes (from /proc/<pid>/comm).
    name: Option<String>,
    /// IDs of the client's open windows.
    windows: Vec<u64>,
}

#[derive(Deserialize, JsonSchema)]
struct ResizeParams {
    /// The window ID, from list_windows.
    window_id: u64,
    /// [width, height] in pixels, as in a screenshot that isn't scaled down; at most
    /// the output size.
    size: [u32; 2],
    /// Also return a screenshot of the window, taken after it has settled.
    #[serde(default)]
    screenshot: bool,
}

#[derive(Deserialize, JsonSchema)]
struct AnswerFileDialogParams {
    /// The dialog's ID, from the note that announced it.
    dialog_id: u64,
    /// Absolute paths: one file to open (several if the dialog allows it), the path
    /// to save to, or the folder to save several files in. Leave out or pass null to
    /// cancel the dialog.
    paths: Option<Vec<String>>,
}

#[derive(Deserialize, JsonSchema)]
struct WindowParams {
    /// The window ID, from list_windows.
    window_id: u64,
}

#[derive(Deserialize, JsonSchema)]
struct ZoomParams {
    /// The window ID, from list_windows.
    window_id: u64,
    /// [x0, y0, x1, y1]: the top-left corner and the bottom-right corner (exclusive)
    /// in the pixel space of this window's latest screenshot.
    region: [u32; 4],
}

#[derive(Deserialize, JsonSchema)]
struct PreviewParams {
    /// The windows to show, from list_windows. All open windows if omitted.
    window_ids: Option<Vec<u64>>,
}

/// Which selection a clipboard tool uses.
#[derive(Deserialize, JsonSchema, Clone, Copy, Default)]
#[serde(rename_all = "lowercase")]
enum SelectionParam {
    /// The clipboard: copy with ctrl+c, paste with ctrl+v.
    #[default]
    Clipboard,
    /// The primary selection: selecting text copies it, middle_click pastes it.
    Primary,
}

impl From<SelectionParam> for Selection {
    fn from(selection: SelectionParam) -> Self {
        match selection {
            SelectionParam::Clipboard => Self::Clipboard,
            SelectionParam::Primary => Self::Primary,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
struct GetClipboardParams {
    /// "clipboard" (the default) or "primary", the primary selection.
    #[serde(default)]
    selection: SelectionParam,
}

#[derive(Deserialize, JsonSchema)]
struct SetClipboardParams {
    /// The text to put on the selection.
    text: String,
    /// "clipboard" (the default) or "primary", the primary selection.
    #[serde(default)]
    selection: SelectionParam,
}

/// The message for a `get_clipboard` error, naming the selection.
fn clipboard_error(selection: Selection, err: ClipboardError) -> String {
    match err {
        ClipboardError::Empty(_) | ClipboardError::NotText(..) => err.to_string(),
        ClipboardError::Timeout | ClipboardError::Io(_) => {
            format!("cannot read {selection}: {err}")
        }
    }
}

/// "The clipboard" or "The primary selection", to start a sentence.
fn selection_name(selection: Selection) -> String {
    let name = selection.to_string();
    let mut chars = name.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

#[tool_router]
impl Server {
    fn new(jobs: Sender<Job>, notes: Notes) -> Self {
        let mut tool_router = Self::tool_router();
        for route in tool_router.map.values_mut() {
            schema::tidy_tool(&mut route.attr);
        }
        Self {
            jobs,
            notes,
            tool_router,
        }
    }

    /// Runs `f` on the compositor thread and returns its result.
    async fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Agent) -> T + Send + 'static,
    ) -> Result<T, McpError> {
        let stopped = || McpError::internal_error("the compositor has stopped", None);
        let (result_sender, result) = oneshot::channel();
        self.jobs
            .send(Box::new(move |state| {
                let _ = result_sender.send(f(state));
            }))
            .map_err(|_| stopped())?;
        result.await.map_err(|_| stopped())
    }

    /// Adds a screenshot of a window to a tool result, if `screenshot` is set.
    ///
    /// Failed actions get one too, since a fresh screenshot is what fixes stale or
    /// out-of-bounds coordinates. If the screenshot fails, a successful result says
    /// why (the action may have closed the window); a failed one already has its error.
    async fn with_screenshot(
        &self,
        mut result: CallToolResult,
        id: WindowId,
        screenshot: bool,
    ) -> Result<CallToolResult, McpError> {
        if screenshot {
            match self.take_screenshot(id).await? {
                Ok(screenshot) => result.content.extend(screenshot),
                Err(message) if result.is_error != Some(true) => result
                    .content
                    .push(ContentBlock::text(format!("No screenshot: {message}"))),
                Err(_) => {}
            }
        }
        Ok(result)
    }

    /// Takes a screenshot of a window as a line with its size and the PNG image, or
    /// says why it can't.
    async fn take_screenshot(
        &self,
        id: WindowId,
    ) -> Result<Result<Vec<ContentBlock>, String>, McpError> {
        match self.run(move |state| state.screenshot(id)).await? {
            Ok(screenshot) => {
                let image = screenshot.image;
                let mut text = format!("Window {id}, {}×{} pixels", image.width, image.height);
                let full = screenshot.full_size;
                if (full.w as u32, full.h as u32) != (image.width, image.height) {
                    text += &format!(" (scaled down from {}×{})", full.w, full.h);
                }
                text += ".";
                Ok(Ok(vec![
                    ContentBlock::text(text),
                    png_content(image).await?,
                ]))
            }
            Err(err) => Ok(Err(format!("window {id}: {err}"))),
        }
    }

    /// Waits until a window has reacted to input and gone quiet, or it is clear it
    /// won't, given its commits right after the input was sent.
    ///
    /// The commits must be read in the same job as the input, so none are missed.
    async fn settle(&self, id: WindowId, commits: Option<Commits>) -> Result<(), McpError> {
        self.settle_within(id, commits, SETTLE_MAX).await
    }

    /// Like [`Server::settle`], giving up after `max` rather than `SETTLE_MAX`.
    async fn settle_within(
        &self,
        id: WindowId,
        commits: Option<Commits>,
        max: Duration,
    ) -> Result<(), McpError> {
        let Some(before) = commits else {
            return Ok(());
        };
        let start = Instant::now();
        // When a commit was first seen, for tuning the constants
        let mut first_commit = None;
        let outcome = loop {
            tokio::time::sleep(SETTLE_POLL).await;
            let Some(commits) = self.run(move |state| state.tessera().commits(id)).await? else {
                break "window gone";
            };
            let now = Instant::now();
            match commits.last {
                Some(last) if commits.count > before.count => {
                    first_commit.get_or_insert(now - start);
                    if now - last >= SETTLE_IDLE {
                        break "idle";
                    }
                }
                _ if now - start >= SETTLE_FIRST_COMMIT => break "no commit",
                _ => {}
            }
            if now - start >= max {
                break "still drawing";
            }
        };
        tracing::debug!(
            %id,
            outcome,
            first_commit_ms = first_commit.map(|t| t.as_millis()),
            elapsed_ms = start.elapsed().as_millis(),
            "settled"
        );
        Ok(())
    }

    /// Starts a graphical program inside the compositor and waits up to 5 s for a new
    /// window to open and finish drawing, or for the program to exit.
    // The result is structured content plus an optional image, so the output schema
    // is given explicitly rather than derived from a `Json` return type
    #[tool(output_schema = rmcp::handler::server::common::schema_for_output::<StartAppResult>())]
    async fn start_app(
        &self,
        Parameters(params): Parameters<StartAppParams>,
    ) -> Result<CallToolResult, McpError> {
        let screenshot = params.screenshot;
        let started = match self.start_and_wait(params).await {
            Ok(started) => started,
            Err(StartError::Tool(message)) => return Ok(tool_error(message)),
            Err(StartError::Mcp(err)) => return Err(err),
        };
        let window = started.window.as_ref().map(|window| WindowId(window.id));
        let value = serde_json::to_value(started)
            .map_err(|err| McpError::internal_error(err.to_string(), None))?;
        let result = CallToolResult::structured(value);
        match window {
            Some(id) => self.with_screenshot(result, id, screenshot).await,
            None => Ok(result),
        }
    }

    async fn start_and_wait(&self, params: StartAppParams) -> Result<StartAppResult, StartError> {
        let pid = self
            .run(move |state| {
                let state = state.tessera_mut();
                let mut command = state.command(&params.program);
                command.args(&params.args);
                let pid = state
                    .spawn(command)
                    .map_err(|err| format!("cannot start {:?}: {err}", params.program))?;
                tracing::info!(pid, program = params.program, "started");
                Ok::<_, String>(pid)
            })
            .await??;

        let start = Instant::now();
        let window = loop {
            tokio::time::sleep(START_POLL).await;
            let (window, status) = self
                .run(move |state| {
                    let state = state.tessera();
                    let window = state.app_window(pid).map(|id| (id, state.commits(id)));
                    (window, state.app_exit(pid))
                })
                .await?;
            if window.is_some() {
                break window;
            }
            // A program that exits successfully may have handed over to another process
            if status.is_some_and(|status| !status.success()) || start.elapsed() >= START_TIMEOUT {
                break None;
            }
        };

        let window = window.map(|(id, commits)| {
            // Count the first frame as the reaction to wait for, so the wait ends
            // once the window has been idle since its latest one
            let before = commits.map(|commits| Commits {
                count: commits.count.saturating_sub(1),
                ..commits
            });
            (id, before)
        });
        if let Some((id, before)) = window {
            self.settle_within(id, before, START_SETTLE_MAX).await?;
        }
        let window = window.map(|(id, _)| id);
        let notes = self.notes.clone();
        let (info, size, status) = self
            .run(move |state| {
                // The result tells about the window and the exit, so the notes needn't
                notes.queue(state);
                let size = window.and_then(|id| state.screenshot_size(id));
                let state = state.tessera();
                let status = state.app_exit(pid);
                notes.forget(|event| match *event {
                    Event::WindowCreated(id) => Some(id) == window,
                    Event::AppExited { pid: exited, .. } => exited == pid && status.is_some(),
                    _ => false,
                });
                (window.and_then(|id| state.window_info(id)), size, status)
            })
            .await?;
        let window = info.map(|info| window_entry(info, size));
        tracing::info!(pid, window = ?window.as_ref().map(|w| w.id), ?status, elapsed_ms = start.elapsed().as_millis(), "app started");
        Ok(StartAppResult {
            pid,
            window,
            exit: status.map(ExitInfo::from),
        })
    }

    /// Lists the open windows.
    #[tool(annotations(read_only_hint = true))]
    async fn list_windows(&self) -> Result<Json<WindowList>, McpError> {
        let windows = self
            .run(|state| {
                let tessera = state.tessera();
                (tessera.windows.iter().map(crate::state::window_id))
                    .filter_map(|id| tessera.window_info(id))
                    .map(|info| {
                        let size = state.screenshot_size(info.id);
                        window_entry(info, size)
                    })
                    .collect()
            })
            .await?;
        Ok(Json(WindowList { windows }))
    }

    /// Lists the connected clients (Wayland connections) with their process IDs and
    /// windows. One process can have several connections, and a client may have no
    /// windows.
    #[tool(annotations(read_only_hint = true))]
    async fn list_clients(&self) -> Result<Json<ClientList>, McpError> {
        let clients = self
            .run(|state| {
                (state.tessera().clients().into_iter())
                    .map(|client| ClientEntry {
                        id: client.id.0,
                        pid: client.pid,
                        name: client.name,
                        windows: client.windows.into_iter().map(|id| id.0).collect(),
                    })
                    .collect()
            })
            .await?;
        Ok(Json(ClientList { clients }))
    }

    /// Takes a screenshot of a window, including its open popups such as menus.
    /// Coordinates for the window's input tools are in this image's pixel space.
    #[tool(annotations(read_only_hint = true))]
    async fn screenshot(
        &self,
        Parameters(params): Parameters<WindowParams>,
    ) -> Result<CallToolResult, McpError> {
        Ok(
            match self.take_screenshot(WindowId(params.window_id)).await? {
                Ok(screenshot) => CallToolResult::success(screenshot),
                Err(message) => tool_error(message),
            },
        )
    }

    /// Returns an enlarged image of a region of a window, to read small text or see
    /// small controls. Coordinates for other tools stay in the pixel space of the
    /// latest screenshot, not of this image.
    #[tool(annotations(read_only_hint = true))]
    async fn zoom(
        &self,
        Parameters(params): Parameters<ZoomParams>,
    ) -> Result<CallToolResult, McpError> {
        let id = WindowId(params.window_id);
        let [x0, y0, x1, y1] = params.region.map(|c| c.min(i32::MAX as u32) as i32);
        let zoom = self
            .run(move |state| state.zoom(id, (x0, y0).into(), (x1, y1).into()))
            .await?;
        let zoom = match zoom {
            Ok(zoom) => zoom,
            Err(err) => return Ok(tool_error(err.to_string())),
        };
        let text = format!(
            "Region [{x0}, {y0}, {x1}, {y1}] at {}×",
            format_factor(zoom.factor)
        );
        let image = png_content(zoom.image).await?;
        Ok(CallToolResult::success(vec![
            ContentBlock::text(text),
            image,
        ]))
    }

    /// Returns a small image of each window (at most 320×180, at most 16 windows), each
    /// after a line with its ID, title, app ID and size. Text in them is often too
    /// small to read. Use it to get an overview of many windows, such as after an app
    /// opened several or when you lost track of them; use screenshot to look at one
    /// window or to act in it. Coordinates for other tools stay in the pixel space of
    /// each window's latest screenshot.
    #[tool(annotations(read_only_hint = true))]
    async fn preview_windows(
        &self,
        Parameters(params): Parameters<PreviewParams>,
    ) -> Result<CallToolResult, McpError> {
        let ids: Vec<WindowId> = match params.window_ids {
            Some(ids) => ids.into_iter().map(WindowId).collect(),
            None => {
                self.run(|state| {
                    (state.tessera().windows.iter())
                        .map(crate::state::window_id)
                        .collect()
                })
                .await?
            }
        };
        if ids.is_empty() {
            return Ok(CallToolResult::success(vec![ContentBlock::text(
                "No windows are open",
            )]));
        }
        let mut content = Vec::new();
        let (shown, rest) = ids.split_at(ids.len().min(MAX_PREVIEWS));
        for &id in shown {
            let (info, preview) = self
                .run(move |state| (state.tessera().window_info(id), state.preview(id)))
                .await?;
            let Some(info) = info else {
                content.push(ContentBlock::text(format!("Window {id}: no such window")));
                continue;
            };
            let mut line = describe_window(&info);
            match preview {
                Ok(preview) => {
                    line += &format!(", {}×{}", preview.full_width, preview.full_height);
                    content.push(ContentBlock::text(line));
                    content.push(png_content(preview.image).await?);
                }
                Err(err) => content.push(ContentBlock::text(format!("{line}: {err}"))),
            }
        }
        if !rest.is_empty() {
            let rest: Vec<String> = rest.iter().map(|id| id.to_string()).collect();
            content.push(ContentBlock::text(format!(
                "Not shown, since at most {MAX_PREVIEWS} are: windows {}. Pass window_ids \
                 to see them.",
                rest.join(", ")
            )));
        }
        Ok(CallToolResult::success(content))
    }

    /// Lists a window's visible controls and text from its accessibility tree, one
    /// element per line, indented under its parent: role, name in quotes, bounds
    /// [x, y, width, height] in the pixel space of the window's screenshot, text field
    /// value, and states such as focused, checked or disabled. To click an element,
    /// click the centre of its bounds. Cheaper than a screenshot for finding controls
    /// and reading text, but it can miss custom-drawn content, and some apps report
    /// wrong bounds, so check with a screenshot when a click has no effect. Chromium
    /// and Electron apps must be started with --force-renderer-accessibility.
    #[tool(annotations(read_only_hint = true))]
    async fn accessibility_tree(
        &self,
        Parameters(params): Parameters<WindowParams>,
    ) -> Result<CallToolResult, McpError> {
        let id = WindowId(params.window_id);
        let (target, bus) = self
            .run(move |state| {
                let bus = state.tessera().session_bus_address().map(str::to_owned);
                (state.accessibility_target(id), bus)
            })
            .await?;
        let Some(target) = target else {
            return Ok(tool_error(format!("no window {id} with content")));
        };
        let Some(bus) = bus else {
            return Ok(tool_error(AccessibilityError::NoBus.to_string()));
        };
        let Some(pid) = target.pid else {
            return Ok(tool_error("the window's process is unknown"));
        };
        let tree = async {
            let connection = accessibility::connect(&bus).await?;
            accessibility::window_tree(&connection, pid, target.title.as_deref()).await
        };
        match tree.await {
            Ok(tree) => Ok(CallToolResult::success(vec![ContentBlock::text(
                target.format(&tree),
            )])),
            Err(err) => Ok(tool_error(err.to_string())),
        }
    }

    /// Answers a file dialog that an app opened, as if the user picked the paths in
    /// it, or cancels it without paths. Apps ask through the desktop portal instead
    /// of showing a dialog window, so no window appears: a note announces each
    /// dialog, saying what it asks for. The app waits until it is answered.
    #[tool]
    async fn answer_file_dialog(
        &self,
        Parameters(params): Parameters<AnswerFileDialogParams>,
    ) -> Result<CallToolResult, McpError> {
        let id = FileDialogId(params.dialog_id);
        let paths = params
            .paths
            .map(|paths| paths.into_iter().map(PathBuf::from).collect());
        let (result, window) = self
            .run(move |state| {
                let window = state
                    .tessera()
                    .file_dialog(id)
                    .and_then(|dialog| dialog.window);
                let window = window.map(|window| (window, state.tessera().commits(window)));
                (state.answer_file_dialog(id, paths), window)
            })
            .await?;
        if let Err(err) = result {
            return Ok(tool_error(err));
        }
        // Let the app react, as after an input action
        if let Some((window, commits)) = window {
            self.settle(window, commits).await?;
        }
        let notes = self.notes.clone();
        self.run(move |state| notes.queue(state)).await?;
        Ok(CallToolResult::success(vec![ContentBlock::text("OK")]))
    }

    /// Asks a window to close, as its close button would. The app may close it, ask
    /// first in a dialog window (such as to save changes), or ignore the request.
    #[tool]
    async fn close_window(
        &self,
        Parameters(params): Parameters<WindowParams>,
    ) -> Result<CallToolResult, McpError> {
        let id = WindowId(params.window_id);
        let (result, commits) = self
            .run(move |state| {
                let state = state.tessera_mut();
                (state.close_window(id), state.commits(id))
            })
            .await?;
        if let Err(err) = result {
            return Ok(tool_error(err.to_string()));
        }
        self.settle(id, commits).await?;
        let notes = self.notes.clone();
        let closed = self
            .run(move |state| {
                notes.queue(state);
                let closed = state.tessera().window(id).is_none();
                if closed {
                    // The result says so
                    notes.forget(|event| *event == Event::WindowDestroyed(id));
                }
                closed
            })
            .await?;
        let text = if closed {
            format!("Window {id} closed.")
        } else {
            format!(
                "Asked window {id} to close; it is still open. The app may have opened a \
                 dialog (see list_windows), close it later, or not close it."
            )
        };
        Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
    }

    /// Asks a window to change its size to [width, height] pixels. Apps may keep a
    /// minimum or fixed size; take a screenshot to see the result.
    #[tool]
    async fn resize_window(
        &self,
        Parameters(params): Parameters<ResizeParams>,
    ) -> Result<CallToolResult, McpError> {
        let id = WindowId(params.window_id);
        let [width, height] = params.size.map(|length| length.min(i32::MAX as u32) as i32);
        let (result, commits) = self
            .run(move |state| {
                let result = state.resize_window(id, (width, height).into());
                (result, state.tessera().commits(id))
            })
            .await?;
        let requested = match result {
            Ok(requested) => requested,
            Err(err) => return Ok(tool_error(err.to_string())),
        };
        self.settle(id, commits).await?;
        let mut text = format!(
            "Asked window {id} to resize to {}×{} pixels",
            requested.w, requested.h
        );
        if (requested.w, requested.h) != (width, height) {
            text += " (clamped to the output)";
        }
        text += ".";
        let result = CallToolResult::success(vec![ContentBlock::text(text)]);
        self.with_screenshot(result, id, params.screenshot).await
    }

    /// Clicks the left mouse button in a window at [x, y] (pixel space of that window's
    /// latest screenshot), or at the window's current pointer position if coordinate is
    /// omitted.
    #[tool]
    async fn left_click(
        &self,
        Parameters(params): Parameters<ClickParams>,
    ) -> Result<CallToolResult, McpError> {
        self.act(Action::Click(params, MouseButton::Left, 1)).await
    }

    /// Clicks the right mouse button in a window, like left_click.
    #[tool]
    async fn right_click(
        &self,
        Parameters(params): Parameters<ClickParams>,
    ) -> Result<CallToolResult, McpError> {
        self.act(Action::Click(params, MouseButton::Right, 1)).await
    }

    /// Clicks the middle mouse button in a window, like left_click.
    #[tool]
    async fn middle_click(
        &self,
        Parameters(params): Parameters<ClickParams>,
    ) -> Result<CallToolResult, McpError> {
        self.act(Action::Click(params, MouseButton::Middle, 1))
            .await
    }

    /// Double-clicks the left mouse button in a window, like left_click.
    #[tool]
    async fn double_click(
        &self,
        Parameters(params): Parameters<ClickParams>,
    ) -> Result<CallToolResult, McpError> {
        self.act(Action::Click(params, MouseButton::Left, 2)).await
    }

    /// Triple-clicks the left mouse button in a window, like left_click.
    #[tool]
    async fn triple_click(
        &self,
        Parameters(params): Parameters<ClickParams>,
    ) -> Result<CallToolResult, McpError> {
        self.act(Action::Click(params, MouseButton::Left, 3)).await
    }

    /// Presses the left mouse button at start_coordinate in a window, moves the pointer
    /// to coordinate and releases the button there (pixel space of that window's latest
    /// screenshot).
    #[tool]
    async fn left_click_drag(
        &self,
        Parameters(params): Parameters<DragParams>,
    ) -> Result<CallToolResult, McpError> {
        self.act(Action::Drag(params)).await
    }

    /// Presses the left mouse button in a window at the pointer's current position, and
    /// keeps it pressed until left_mouse_up. Move the pointer with mouse_move first.
    /// While the button is pressed, the pointer can't move to other windows.
    #[tool]
    async fn left_mouse_down(
        &self,
        Parameters(params): Parameters<MouseButtonParams>,
    ) -> Result<CallToolResult, McpError> {
        self.act(Action::MouseButton(params, ButtonState::Pressed))
            .await
    }

    /// Releases the left mouse button in a window at the pointer's current position,
    /// after left_mouse_down and usually mouse_move.
    #[tool]
    async fn left_mouse_up(
        &self,
        Parameters(params): Parameters<MouseButtonParams>,
    ) -> Result<CallToolResult, McpError> {
        self.act(Action::MouseButton(params, ButtonState::Released))
            .await
    }

    /// Returns the pointer's position in a window as 'X=…, Y=…', in the pixel space of
    /// that window's latest screenshot: where it was last moved or clicked. If the
    /// pointer is in the window now and the app named its cursor, a second line says
    /// which, such as 'Cursor: text' over a text field or 'Cursor: pointer' over a
    /// link (CSS cursor names), or 'Cursor: hidden'.
    #[tool(annotations(read_only_hint = true))]
    async fn cursor_position(
        &self,
        Parameters(params): Parameters<WindowParams>,
    ) -> Result<CallToolResult, McpError> {
        let id = WindowId(params.window_id);
        let result = self
            .run(move |state| {
                let position = state.pointer_position(id)?;
                let tessera = state.tessera();
                let in_window =
                    (tessera.pointer_location()).is_some_and(|(window, _)| window == id);
                let cursor = match tessera.cursor() {
                    _ if !in_window => None,
                    CursorImageStatus::Named(icon) => Some(icon.name()),
                    CursorImageStatus::Hidden => Some("hidden"),
                    // An image the app drew, which has no name
                    CursorImageStatus::Surface(_) => None,
                };
                Ok::<_, crate::agent::InputError>((position, cursor))
            })
            .await?;
        Ok(match result {
            Ok((position, cursor)) => {
                let mut content = vec![ContentBlock::text(format!(
                    "X={}, Y={}",
                    position.x.round(),
                    position.y.round()
                ))];
                if let Some(cursor) = cursor {
                    content.push(ContentBlock::text(format!("Cursor: {cursor}")));
                }
                CallToolResult::success(content)
            }
            Err(err) => tool_error(err.to_string()),
        })
    }

    /// Holds a key or key combination down in a window for duration seconds, then
    /// releases it and returns. Apps repeat held keys themselves. Other keyboard and
    /// mouse actions in the same window work meanwhile (such as clicking with shift
    /// held), but not in other windows. Some MCP clients time out long calls.
    #[tool]
    async fn hold_key(
        &self,
        Parameters(params): Parameters<HoldKeyParams>,
    ) -> Result<CallToolResult, McpError> {
        self.act(Action::HoldKey(params)).await
    }

    /// Waits for duration seconds, for example for an app to finish loading.
    #[tool(annotations(read_only_hint = true))]
    async fn wait(
        &self,
        Parameters(params): Parameters<WaitParams>,
    ) -> Result<CallToolResult, McpError> {
        self.act(Action::Wait(params)).await
    }

    /// Moves the pointer in a window to [x, y] (pixel space of that window's latest
    /// screenshot), for example to show a tooltip.
    #[tool]
    async fn mouse_move(
        &self,
        Parameters(params): Parameters<MouseMoveParams>,
    ) -> Result<CallToolResult, McpError> {
        self.act(Action::MouseMove(params)).await
    }

    /// Scrolls with the mouse wheel in a window at [x, y] (pixel space of that window's
    /// latest screenshot), or at the window's current pointer position if coordinate is
    /// omitted.
    #[tool]
    async fn scroll(
        &self,
        Parameters(params): Parameters<ScrollParams>,
    ) -> Result<CallToolResult, McpError> {
        self.act(Action::Scroll(params)).await
    }

    /// Types text into a window, at whatever has keyboard focus inside it.
    #[tool(name = "type")]
    async fn type_text(
        &self,
        Parameters(params): Parameters<TypeParams>,
    ) -> Result<CallToolResult, McpError> {
        self.act(Action::Type(params)).await
    }

    /// Presses a key or key combination in a window, sent to whatever has keyboard
    /// focus inside it.
    #[tool]
    async fn key(
        &self,
        Parameters(params): Parameters<KeyParams>,
    ) -> Result<CallToolResult, McpError> {
        self.act(Action::Key(params)).await
    }

    /// Returns the text on the clipboard, which all windows share. To copy from an
    /// app, select the text and press ctrl+c in it first. With selection "primary",
    /// returns the primary selection instead: the text last selected in an app.
    #[tool(annotations(read_only_hint = true))]
    async fn get_clipboard(
        &self,
        Parameters(params): Parameters<GetClipboardParams>,
    ) -> Result<CallToolResult, McpError> {
        let selection = Selection::from(params.selection);
        let name = selection_name(selection);
        let fd = match self
            .run(move |state| state.tessera_mut().request_clipboard(selection))
            .await?
        {
            Ok(fd) => fd,
            Err(err) => return Ok(tool_error(clipboard_error(selection, err))),
        };
        // A client only writes once the request is flushed, after this job, so read
        // on another thread
        let text = tokio::task::spawn_blocking(move || {
            crate::read_clipboard(fd, CLIPBOARD_LIMIT, CLIPBOARD_TIMEOUT)
        })
        .await
        .map_err(|err| McpError::internal_error(err.to_string(), None))?;
        let text = match text {
            Ok(text) => text,
            Err(err) => return Ok(tool_error(clipboard_error(selection, err))),
        };
        let mut content = vec![ContentBlock::text(if text.text.is_empty() {
            format!("{name} holds an empty text.")
        } else {
            text.text
        })];
        if text.truncated {
            content.push(ContentBlock::text(format!(
                "{name} holds more text; this is the first {} MiB.",
                CLIPBOARD_LIMIT / (1024 * 1024)
            )));
        }
        if text.lossy {
            content.push(ContentBlock::text(format!(
                "{name} wasn't valid UTF-8; invalid bytes became U+FFFD."
            )));
        }
        Ok(CallToolResult::success(content))
    }

    /// Puts text on the clipboard, which all windows share. To paste it, press ctrl+v
    /// (key) in a window, with a text field focused. With selection "primary", puts
    /// it on the primary selection instead, which middle_click pastes in apps that
    /// have middle click paste turned on (GNOME turns it off by default).
    #[tool]
    async fn set_clipboard(
        &self,
        Parameters(params): Parameters<SetClipboardParams>,
    ) -> Result<CallToolResult, McpError> {
        let chars = params.text.chars().count();
        let selection = Selection::from(params.selection);
        self.run(move |state| state.tessera_mut().set_clipboard(selection, &params.text))
            .await?;
        Ok(CallToolResult::success(vec![ContentBlock::text(format!(
            "Put {chars} characters on {selection}."
        ))]))
    }

    /// Run a sequence of actions in order. Stops at the first failure; later actions
    /// are not executed. Use for short sequences like click, type, key Return. Ends
    /// with a screenshot of the last window acted on unless screenshot_after is false.
    #[tool]
    async fn run_actions(
        &self,
        Parameters(params): Parameters<RunActionsParams>,
    ) -> Result<CallToolResult, McpError> {
        self.run_batch(params).await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    /// Runs a tool, and adds the notes about events since the last result.
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let context = ToolCallContext::new(self, request, context);
        let mut response = self.tool_router.call(context).await?;
        if let CallToolResponse::Complete(result) = &mut response {
            self.notes.attach(result);
        }
        Ok(response)
    }

    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                env!("CARGO_PKG_NAME"),
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(INSTRUCTIONS)
    }
}

/// Why `start_app` failed: the program couldn't be started (a tool error), or the
/// compositor is gone.
enum StartError {
    Tool(String),
    Mcp(McpError),
}

impl From<String> for StartError {
    fn from(message: String) -> Self {
        Self::Tool(message)
    }
}

impl From<McpError> for StartError {
    fn from(err: McpError) -> Self {
        Self::Mcp(err)
    }
}

/// A window for list_windows, with the size a screenshot would have now.
fn window_entry(info: crate::WindowInfo, size: Option<Size<i32, Physical>>) -> WindowEntry {
    WindowEntry {
        id: info.id.0,
        title: info.title,
        app_id: info.app_id,
        client: info.client.map(|client| client.0),
        pid: info.pid,
        size: size.map(|size| [size.w as u32, size.h as u32]),
        parent: info.parent.map(|parent| parent.0),
        modal: info.modal,
        has_popups: info.has_popups,
    }
}

/// `Window 3: "Title" (app ID org.example.App)`, leaving out what is unknown.
fn describe_window(info: &crate::WindowInfo) -> String {
    let mut line = format!("Window {}", info.id);
    if let Some(title) = &info.title {
        line += &format!(": {title:?}");
    }
    if let Some(app_id) = &info.app_id {
        line += &format!(" (app ID {app_id})");
    }
    line
}

/// Encodes an image as PNG image content.
async fn png_content(image: Screenshot) -> Result<ContentBlock, McpError> {
    // Encoding is slow for big windows, so keep it off the server's thread
    let png = tokio::task::spawn_blocking(move || {
        let mut png = Vec::new();
        image.write_png(Cursor::new(&mut png)).map(|()| png)
    })
    .await
    .map_err(|err| McpError::internal_error(err.to_string(), None))?
    .map_err(|err| McpError::internal_error(err.to_string(), None))?;
    Ok(ContentBlock::image(BASE64.encode(png), "image/png"))
}

/// A zoom factor with at most two decimals: `4`, `2.5`, `4.27`.
fn format_factor(factor: f64) -> String {
    let text = format!("{factor:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn tool_error(message: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message.into())])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factors() {
        assert_eq!(format_factor(4.0), "4");
        assert_eq!(format_factor(2.5), "2.5");
        assert_eq!(format_factor(1280.0 / 300.0), "4.27");
        assert_eq!(format_factor(0.999), "1");
    }
}
