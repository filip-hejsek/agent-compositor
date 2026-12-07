//! The control socket, and the `tessera` CLI that talks to it.
//!
//! The MCP server's tools are a small, curated set; everything else the compositor
//! can do is reached from a shell, with the `tessera` CLI, so it costs the agent no
//! tokens until it is used, and can be scripted. The compositor listens on a Unix
//! socket, `$XDG_RUNTIME_DIR/agent-compositor/<pid>.sock`, and serves requests on it
//! ([`protocol`]) alongside the MCP server, on the same compositor: window IDs are
//! shared. Standalone mode ([`run_standalone`], `agent-compositor serve`) serves it
//! without an MCP server.
//!
//! The CLI ([`cli::main`]) finds the right compositor by itself: see
//! [`cli`].

use std::{
    fmt::Write as _,
    fs::{self, DirBuilder, File},
    io::{self, BufWriter},
    os::unix::{fs::DirBuilderExt, net},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde::Serialize;
use serde_json::Value;
use smithay::backend::input::ButtonState;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{
        UnixListener, UnixStream,
        unix::{OwnedReadHalf, OwnedWriteHalf},
    },
    sync::mpsc,
};

use crate::{
    BufferChange, Commit, Damage, Event, OutputStream, SurfaceRole, Tessera, WindowId, WindowInfo,
    driver::{AppSpec, Driver, SETTLE_IDLE, START_POLL, StartError, Stopped},
    state::window_id,
};

pub mod cli;
mod input;
pub mod protocol;
mod standalone;

pub use standalone::run_standalone;

use protocol::{
    AppEntry, BufferEntry, ClientEntry, CommitEntry, DamageEntry, EventInfo, EventsArgs, ExitInfo,
    ImeRequest, LogsArgs, LogsResult, MouseRequest, OutputEntry, Request, Response, RunArgs,
    RunResult, ScreenshotArgs, ScreenshotResult, Stream, TouchRequest, ViewportEntry, WaitFor,
    WaitWindowArgs, WindowEntry, WindowRequest,
};

/// The environment variable that gives the CLI the socket's path. Apps started in the
/// compositor get it, so scripts run inside it reach their own compositor.
pub const SOCKET_ENV: &str = "TESSERA_SOCKET";

/// How often waits check again.
const WAIT_POLL: Duration = Duration::from_millis(10);
/// How often `logs --follow` checks for more output.
const LOGS_POLL: Duration = Duration::from_millis(20);

/// The directory with the sockets of all running compositors.
pub fn socket_dir() -> Result<PathBuf, String> {
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .ok_or("XDG_RUNTIME_DIR isn't set")?;
    Ok(Path::new(&runtime_dir).join("agent-compositor"))
}

/// The compositor's listening control socket. Dropping it removes the socket file.
pub(crate) struct ControlSocket {
    path: PathBuf,
    listener: net::UnixListener,
}

impl ControlSocket {
    /// Creates the socket, named after this process.
    pub(crate) fn bind() -> io::Result<Self> {
        let dir = socket_dir().map_err(io::Error::other)?;
        // Only this user may connect: the socket gives full control
        match DirBuilder::new().mode(0o700).create(&dir) {
            Err(err) if err.kind() != io::ErrorKind::AlreadyExists => return Err(err),
            _ => {}
        }
        let path = dir.join(format!("{}.sock", std::process::id()));
        // Left behind by an earlier process with the same ID
        let _ = fs::remove_file(&path);
        let listener = net::UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        Ok(Self { path, listener })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The listener, for the tokio runtime it is called on.
    pub(crate) fn listen(&self) -> io::Result<UnixListener> {
        UnixListener::from_std(self.listener.try_clone()?)
    }
}

impl Drop for ControlSocket {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Accepts connections and serves each one's request, until the task is dropped.
pub(crate) async fn serve(listener: UnixListener, driver: Driver) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                tokio::spawn(handle(stream, driver.clone()));
            }
            Err(err) => {
                // Such as too many open files; don't spin
                tracing::warn!(%err, "cannot accept a control connection");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

/// Serves one request: reads it, runs it, and writes its events and result. Stops
/// early if the client closes the connection.
async fn handle(stream: UnixStream, driver: Driver) {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut line = String::new();
    // Nothing at all is a client checking that the socket is alive
    if !matches!(reader.read_line(&mut line).await, Ok(1..)) {
        return;
    }
    let request: Request = match serde_json::from_str(&line) {
        Ok(request) => request,
        Err(err) => {
            let _ = send(&mut write, &Response::Error(format!("bad request: {err}"))).await;
            return;
        }
    };
    tracing::debug!(?request, "control request");
    let result = tokio::select! {
        result = execute(request, &driver, &mut write) => result,
        () = closed(reader) => return,
    };
    let response = match result {
        Ok(value) => Response::Ok(value),
        Err(Failure::Message(message)) => Response::Error(message),
        Err(Failure::Gone) => return,
    };
    let _ = send(&mut write, &response).await;
}

/// Returns when the client closes the connection.
async fn closed(mut reader: BufReader<OwnedReadHalf>) {
    let mut buffer = [0; 256];
    while let Ok(1..) = reader.read(&mut buffer).await {}
}

async fn send(write: &mut OwnedWriteHalf, response: &Response) -> io::Result<()> {
    let mut line = serde_json::to_string(response).map_err(io::Error::other)?;
    line.push('\n');
    write.write_all(line.as_bytes()).await
}

/// Why a request failed.
enum Failure {
    /// A message for the client.
    Message(String),
    /// The client is gone, so there is nobody to tell.
    Gone,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self::Message(message.to_owned())
    }
}

impl From<Stopped> for Failure {
    fn from(stopped: Stopped) -> Self {
        Self::Message(stopped.to_string())
    }
}

impl From<StartError> for Failure {
    fn from(err: StartError) -> Self {
        match err {
            StartError::Failed(message) => Self::Message(message),
            StartError::Stopped(stopped) => stopped.into(),
        }
    }
}

type Outcome = Result<Value, Failure>;

fn json(value: impl Serialize) -> Outcome {
    serde_json::to_value(value).map_err(|err| Failure::Message(err.to_string()))
}

async fn execute(request: Request, driver: &Driver, write: &mut OwnedWriteHalf) -> Outcome {
    match request {
        Request::Windows => json(driver.run(|state| windows(state.tessera())).await?),
        Request::Clients => json(driver.run(|state| clients(state.tessera())).await?),
        Request::Run(args) => run(driver, args).await,
        Request::Apps => json(driver.run(|state| apps(state.tessera())).await?),
        Request::Logs(args) => logs(driver, args, write).await,
        Request::Screenshot(args) => screenshot(driver, args).await,
        Request::Events(args) => events(driver, args, write).await,
        Request::Window(request) => match request {
            WindowRequest::Close(args) => input::close(driver, args).await,
            WindowRequest::Resize(args) => input::resize(driver, args).await,
            WindowRequest::Focus(args) => input::focus(driver, args.window).await,
            WindowRequest::DismissPopups(args) => input::dismiss_popups(driver, args).await,
            WindowRequest::Decorations(args) => input::decorations(driver, args).await,
        },
        Request::Click(args) => input::click(driver, args).await,
        Request::Move(args) => input::pointer_move(driver, args).await,
        Request::Drag(args) => input::drag(driver, args).await,
        Request::Scroll(args) => input::scroll(driver, args).await,
        Request::Mouse(request) => match request {
            MouseRequest::Down(args) => {
                input::mouse_button(driver, args, ButtonState::Pressed).await
            }
            MouseRequest::Up(args) => {
                input::mouse_button(driver, args, ButtonState::Released).await
            }
            MouseRequest::Position(args) => input::pointer(driver, args).await,
        },
        Request::PointerGesture(request) => input::gesture(driver, request).await,
        Request::Touch(request) => match request {
            TouchRequest::Tap(args) => input::tap(driver, args).await,
            TouchRequest::Swipe(args) => input::swipe(driver, args).await,
            TouchRequest::Points(args) => input::touch(driver, args).await,
            TouchRequest::Cancel => input::touch_cancel(driver).await,
        },
        Request::Device(request) => input::device(driver, request).await,
        Request::Type(args) => input::text(driver, args, false).await,
        Request::Key(args) if args.hold.is_some() => input::hold_key(driver, args).await,
        Request::Key(args) => input::key(driver, args).await,
        Request::Ime(request) => match request {
            ImeRequest::Insert(args) => input::text(driver, args, true).await,
            ImeRequest::Preedit(args) => input::preedit(driver, args).await,
            ImeRequest::Status(args) => input::text_input(driver, args).await,
        },
        Request::Clipboard(request) => input::clipboard(driver, request).await,
        Request::Wait(WaitFor::Window(args)) => wait_window(driver, args).await,
        Request::Wait(WaitFor::Idle(args)) => {
            wait_idle(driver, WindowId(args.window), seconds(args.timeout)?).await
        }
        Request::Wait(WaitFor::Closed(args)) => {
            wait_closed(driver, WindowId(args.window), seconds(args.timeout)?).await
        }
        Request::Wait(WaitFor::Exit(args)) => {
            wait_exit(driver, args.pid, seconds(args.timeout)?).await
        }
    }
}

/// A timeout in seconds as a duration.
fn seconds(seconds: f64) -> Result<Duration, Failure> {
    Duration::try_from_secs_f64(seconds)
        .map_err(|_| Failure::Message(format!("bad timeout {seconds}")))
}

fn window_entry(info: WindowInfo) -> WindowEntry {
    WindowEntry {
        id: info.id.0,
        title: info.title,
        app_id: info.app_id,
        client: info.client.map(|client| client.0),
        pid: info.pid,
        size: info.size.map(|size| [size.w as u32, size.h as u32]),
        parent: info.parent.map(|parent| parent.0),
        modal: info.modal,
        has_popups: info.has_popups,
    }
}

fn windows(state: &Tessera) -> Vec<WindowEntry> {
    (state.windows.iter().map(window_id))
        .filter_map(|id| state.window_info(id))
        .map(window_entry)
        .collect()
}

fn clients(state: &Tessera) -> Vec<ClientEntry> {
    (state.clients().into_iter())
        .map(|client| ClientEntry {
            id: client.id.0,
            pid: client.pid,
            name: client.name,
            windows: client.windows.into_iter().map(|id| id.0).collect(),
        })
        .collect()
}

async fn run(driver: &Driver, args: RunArgs) -> Outcome {
    let timeout = seconds(args.timeout)?;
    let app = AppSpec {
        program: args.program.into(),
        args: args.args.into_iter().map(Into::into).collect(),
        cwd: args.cwd,
        env: (args.env.into_iter())
            .map(|(name, value)| (name.into(), value.into()))
            .collect(),
    };
    if args.no_wait {
        let pid = driver.spawn(app).await?;
        return json(RunResult { pid, window: None });
    }
    let started = driver.start_app(app, timeout).await?;
    let (pid, window) = (started.pid, started.window);
    let (info, status) = driver
        .run(move |state| {
            let state = state.tessera();
            let info = window.and_then(|id| state.window_info(id));
            (info, state.app_exit(pid))
        })
        .await?;
    match (info, status) {
        (Some(info), _) => json(RunResult {
            pid,
            window: Some(window_entry(info)),
        }),
        (None, Some(status)) => {
            let exit = protocol::format_exit(&exit_info(status));
            let mut message = match window {
                // It closed while it settled
                Some(id) => format!("pid {pid}'s window {id} closed, and it exited ({exit})"),
                None => format!("pid {pid} exited ({exit}) without opening a window"),
            };
            if let Some(output) = driver.output_tail(pid).await? {
                let _ = write!(message, "; its output ended with:\n{output}");
            }
            Err(message.into())
        }
        (None, None) => Err(match window {
            Some(id) => format!("pid {pid}'s window {id} closed; it is still running"),
            None => format!(
                "pid {pid} opened no window within {} s; it is still running",
                args.timeout
            ),
        }
        .into()),
    }
}

fn apps(state: &Tessera) -> Vec<AppEntry> {
    (state.apps().into_iter())
        .map(|app| AppEntry {
            pid: app.pid,
            exit: app.exit.map(exit_info),
            window: state.app_window(app.pid).map(|id| id.0),
            command: app.command,
        })
        .collect()
}

/// Sends an app's output as `output` lines: what there is, or with `--follow` also
/// what comes, until its output closes.
async fn logs(driver: &Driver, args: LogsArgs, write: &mut OwnedWriteHalf) -> Outcome {
    let deadline = match args.timeout {
        Some(timeout) => Some(Instant::now() + seconds(timeout)?),
        None => None,
    };
    let pid = args.pid;
    let wanted = |stream| match stream {
        OutputStream::Stdout => !args.stderr,
        OutputStream::Stderr => !args.stdout,
    };
    let mut since = 0;
    let mut dropped = 0;
    let mut first = true;
    loop {
        let mut output = driver
            .run(move |state| state.tessera().app_output(pid, since))
            .await?
            .ok_or_else(|| format!("pid {pid} wasn't started in the compositor"))?;
        // Text that was forgotten before it was read
        if let Some(oldest) = output.chunks.first() {
            dropped += oldest.offset - since;
        }
        output.chunks.retain(|chunk| wanted(chunk.stream));
        // What is there at first; with --follow, everything new is printed after it
        if let (true, Some(lines)) = (first, args.tail)
            && output.tail(lines)
        {
            dropped = 0;
        }
        first = false;
        for chunk in output.chunks {
            let entry = OutputEntry {
                stream: match chunk.stream {
                    OutputStream::Stdout => Stream::Stdout,
                    OutputStream::Stderr => Stream::Stderr,
                },
                offset: chunk.offset,
                text: chunk.text,
            };
            if send(write, &Response::Output(entry)).await.is_err() {
                return Err(Failure::Gone);
            }
        }
        since = output.end;
        let timed_out = deadline.is_some_and(|deadline| Instant::now() >= deadline);
        if !args.follow || output.closed || timed_out {
            return json(LogsResult { dropped });
        }
        tokio::time::sleep(LOGS_POLL).await;
    }
}

fn exit_info(status: std::process::ExitStatus) -> ExitInfo {
    use std::os::unix::process::ExitStatusExt;
    ExitInfo {
        code: status.code(),
        signal: status.signal(),
    }
}

async fn screenshot(driver: &Driver, args: ScreenshotArgs) -> Outcome {
    let id = WindowId(args.window);
    let fit = args.fit;
    let (shot, screenshot) = driver
        .run(move |state| state.keep_screenshot(id, fit))
        .await?
        .map_err(|err| format!("window {id}: {err}"))?;
    let image = screenshot.image;
    let size = [image.width, image.height];
    let full_size = [screenshot.full_size.w as u32, screenshot.full_size.h as u32];
    let path = args.output;
    // Encoding is slow for big windows, so keep it off the server's thread
    let written = tokio::task::spawn_blocking({
        let path = path.clone();
        move || -> Result<(), String> {
            let file = File::create(&path).map_err(|err| err.to_string())?;
            (image.write_png(BufWriter::new(file))).map_err(|err| err.to_string())
        }
    })
    .await
    .map_err(|err| err.to_string())?;
    written.map_err(|err| format!("cannot write {}: {err}", path.display()))?;
    json(ScreenshotResult {
        id: shot.0,
        path,
        size,
        full_size,
    })
}

async fn events(driver: &Driver, args: EventsArgs, write: &mut OwnedWriteHalf) -> Outcome {
    let deadline = match args.timeout {
        Some(timeout) => Some(Instant::now() + seconds(timeout)?),
        None => None,
    };
    let subscribers = driver.events.subscribers.clone();
    let commits = args.commits;
    // On the compositor thread, so that commit reports start before the next event
    let mut events = driver
        .run(move |state| subscribers.subscribe(state.tessera_mut(), commits))
        .await?;
    loop {
        let event = match deadline {
            Some(deadline) => match tokio::time::timeout_at(deadline.into(), events.recv()).await {
                Ok(event) => event,
                Err(_) => return Ok(Value::Null),
            },
            None => events.recv().await,
        };
        // The compositor dropped the subscribers
        let event = event.ok_or(Stopped)?;
        if !args.windows.is_empty() && !event.window().is_some_and(|id| args.windows.contains(&id))
        {
            continue;
        }
        if send(write, &Response::Event(event)).await.is_err() {
            return Err(Failure::Gone);
        }
    }
}

async fn wait_window(driver: &Driver, args: WaitWindowArgs) -> Outcome {
    let timeout = seconds(args.timeout)?;
    let deadline = Instant::now() + timeout;
    let first = match args.new {
        true => driver.run(|state| state.tessera().next_window_id()).await?,
        false => WindowId(0),
    };
    loop {
        let filter = args.clone();
        let found = driver
            .run(move |state| {
                let state = state.tessera();
                (state.windows.iter().map(window_id))
                    .filter(|id| id.0 >= first.0)
                    .filter_map(|id| state.window_info(id))
                    .find(|info| info.size.is_some() && window_matches(info, &filter))
                    .map(|info| (info.id, state.commits(info.id)))
            })
            .await?;
        if let Some((id, commits)) = found {
            driver.settle_new_window(id, commits).await?;
            let info = driver
                .run(move |state| state.tessera().window_info(id))
                .await?;
            // Otherwise it closed meanwhile; look again
            if let Some(info) = info {
                return json(window_entry(info));
            }
        }
        if Instant::now() >= deadline {
            return Err(format!("no matching window within {} s", args.timeout).into());
        }
        tokio::time::sleep(START_POLL).await;
    }
}

fn window_matches(info: &WindowInfo, filter: &WaitWindowArgs) -> bool {
    (filter.app_id.is_none() || info.app_id == filter.app_id)
        && (filter.title.as_ref()).is_none_or(|text| {
            (info.title.as_ref()).is_some_and(|title| title.contains(text.as_str()))
        })
        && (filter.pid.is_none() || info.pid == filter.pid)
        && (filter.parent.is_none() || info.parent.map(|id| id.0) == filter.parent)
}

async fn wait_idle(driver: &Driver, id: WindowId, timeout: Duration) -> Outcome {
    let deadline = Instant::now() + timeout;
    loop {
        let commits = driver.run(move |state| state.tessera().commits(id)).await?;
        let commits = commits.ok_or_else(|| format!("no window {id}"))?;
        if commits
            .last
            .is_none_or(|last| last.elapsed() >= SETTLE_IDLE)
        {
            return Ok(Value::Null);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "window {id} is still drawing after {} s",
                timeout.as_secs_f64()
            )
            .into());
        }
        tokio::time::sleep(WAIT_POLL).await;
    }
}

async fn wait_closed(driver: &Driver, id: WindowId, timeout: Duration) -> Outcome {
    let deadline = Instant::now() + timeout;
    let exists = driver
        .run(move |state| id.0 < state.tessera().next_window_id().0)
        .await?;
    if !exists {
        return Err(format!("no window {id}").into());
    }
    loop {
        if driver
            .run(move |state| state.tessera().window(id).is_none())
            .await?
        {
            return Ok(Value::Null);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "window {id} is still open after {} s",
                timeout.as_secs_f64()
            )
            .into());
        }
        tokio::time::sleep(WAIT_POLL).await;
    }
}

async fn wait_exit(driver: &Driver, pid: u32, timeout: Duration) -> Outcome {
    let deadline = Instant::now() + timeout;
    loop {
        let (started, status) = driver
            .run(move |state| {
                let state = state.tessera();
                (state.is_app(pid), state.app_exit(pid))
            })
            .await?;
        if !started {
            return Err(format!("pid {pid} wasn't started in the compositor").into());
        }
        if let Some(status) = status {
            return json(exit_info(status));
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "pid {pid} is still running after {} s",
                timeout.as_secs_f64()
            )
            .into());
        }
        tokio::time::sleep(WAIT_POLL).await;
    }
}

/// The connections following events (`events`).
#[derive(Clone, Default)]
pub(crate) struct Subscribers(Arc<Mutex<Vec<Subscriber>>>);

struct Subscriber {
    sender: mpsc::UnboundedSender<EventInfo>,
    /// Whether it wants commits (`--commits`).
    commits: bool,
}

impl Subscribers {
    /// Adds a subscriber, turning on commit reports if it wants commits.
    fn subscribe(&self, state: &mut Tessera, commits: bool) -> mpsc::UnboundedReceiver<EventInfo> {
        let (sender, receiver) = mpsc::unbounded_channel();
        self.0.lock().unwrap().push(Subscriber { sender, commits });
        if commits {
            state.report_commits(true);
        }
        receiver
    }

    /// Sends an event to every subscriber that wants it, dropping those that are
    /// gone. Runs on the compositor thread, since describing an event needs the
    /// compositor.
    pub(crate) fn publish(&self, state: &Tessera, event: &Event) {
        let mut subscribers = self.0.lock().unwrap();
        if subscribers.is_empty() {
            return;
        }
        let info = match event {
            Event::WindowCreated(id) => match state.window_info(*id) {
                Some(info) => EventInfo::WindowCreated(window_entry(info)),
                None => return,
            },
            Event::WindowTitleChanged(id) => EventInfo::TitleChanged {
                id: id.0,
                title: state.window_info(*id).and_then(|info| info.title),
            },
            Event::WindowDestroyed(id) => EventInfo::WindowClosed { id: id.0 },
            Event::AppExited { pid, status } => EventInfo::AppExited {
                pid: *pid,
                exit: exit_info(*status),
            },
            Event::Committed(commit) => EventInfo::Committed(commit_entry(commit)),
            Event::Frame(_) => return,
        };
        let commit = matches!(info, EventInfo::Committed(_));
        subscribers.retain(|subscriber| {
            let wanted = subscriber.commits || !commit;
            !wanted || subscriber.sender.send(info.clone()).is_ok()
        });
    }

    /// Turns commit reports off when no subscriber wants them any more. Runs on the
    /// compositor thread after each batch of events.
    pub(crate) fn update_reports(&self, state: &mut Tessera) {
        let mut subscribers = self.0.lock().unwrap();
        subscribers.retain(|subscriber| !subscriber.sender.is_closed());
        if !subscribers.iter().any(|subscriber| subscriber.commits) {
            state.report_commits(false);
        }
    }
}

fn commit_entry(commit: &Commit) -> CommitEntry {
    use smithay::{reexports::wayland_server::Resource, utils::Transform};
    let role = match commit.role {
        SurfaceRole::Toplevel => "toplevel",
        SurfaceRole::Popup => "popup",
        SurfaceRole::Subsurface => "subsurface",
        SurfaceRole::Cursor => "cursor",
        SurfaceRole::Other(Some(name)) => name,
        SurfaceRole::Other(None) => "none",
    };
    let buffer = match commit.buffer {
        BufferChange::Kept => "kept",
        BufferChange::Attached => "attached",
        BufferChange::Removed => "removed",
    };
    let current_buffer = commit.current_buffer.map(|buffer| BufferEntry {
        size: [buffer.size.w, buffer.size.h],
        scale: buffer.scale,
        transform: match buffer.transform {
            Transform::Normal => "normal",
            Transform::_90 => "90",
            Transform::_180 => "180",
            Transform::_270 => "270",
            Transform::Flipped => "flipped",
            Transform::Flipped90 => "flipped-90",
            Transform::Flipped180 => "flipped-180",
            Transform::Flipped270 => "flipped-270",
        }
        .to_owned(),
        viewport: buffer.viewport.map(|viewport| ViewportEntry {
            source: [
                viewport.source.loc.x,
                viewport.source.loc.y,
                viewport.source.size.w,
                viewport.source.size.h,
            ],
            size: [viewport.size.w, viewport.size.h],
        }),
    });
    let damage = (commit.damage.iter())
        .map(|damage| match *damage {
            Damage::Surface(rect) => {
                DamageEntry::Surface([rect.loc.x, rect.loc.y, rect.size.w, rect.size.h])
            }
            Damage::Buffer(rect) => {
                DamageEntry::Buffer([rect.loc.x, rect.loc.y, rect.size.w, rect.size.h])
            }
        })
        .collect();
    CommitEntry {
        window: commit.window.map(|id| id.0),
        client: (commit.surface.client())
            .and_then(|client| crate::clients::client_id(&client))
            .map(|id| id.0),
        surface: commit.surface.id().protocol_id(),
        role: role.to_owned(),
        buffer: buffer.to_owned(),
        current_buffer,
        damage,
        time: commit.time.as_secs_f64(),
    }
}
