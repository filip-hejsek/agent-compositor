//! What the MCP server and the control socket share: running work on the compositor
//! thread, waiting for windows to settle, starting apps, and handing out the
//! compositor's events.
//!
//! The compositor runs on the calloop event loop on the main thread; the servers run
//! on a tokio runtime on a second thread. Work is sent to the compositor as closures
//! over a calloop channel, and results come back over oneshot channels.

use std::{
    error::Error,
    ffi::OsString,
    fmt,
    future::Future,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use smithay::reexports::{
    calloop::{
        EventLoop,
        channel::{self, Sender},
    },
    wayland_server::Display,
};
use tokio::sync::oneshot;

use crate::{
    Commits, Config, Event, Tessera, WindowId,
    agent::{Agent, ImageLimits},
    control, mcp,
};

mod input;

pub(crate) use input::{GestureStyle, Input, Outcome, ScrollStyle};

/// After an input action, tools wait for the window to settle: until it has redrawn
/// and then been idle for `SETTLE_IDLE`, or it hasn't redrawn within
/// `SETTLE_FIRST_COMMIT` (the action changed nothing visible, or opened another
/// window), or `SETTLE_MAX` has passed (it is animating). See planning/DECISIONS.md.
pub(crate) const SETTLE_IDLE: Duration = Duration::from_millis(200);
const SETTLE_FIRST_COMMIT: Duration = Duration::from_millis(300);
const SETTLE_MAX: Duration = Duration::from_secs(1);
/// How often to check for commits while settling.
const SETTLE_POLL: Duration = Duration::from_millis(10);

/// How long starting an app waits for a new window by default, and how often it
/// checks.
pub(crate) const START_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const START_POLL: Duration = Duration::from_millis(20);
/// How long a new window may take to settle, at most. Longer than `SETTLE_MAX`,
/// because apps often draw a few times while they start.
pub(crate) const START_SETTLE_MAX: Duration = Duration::from_secs(2);

/// An error from running the compositor or its servers.
pub(crate) type BoxError = Box<dyn Error + Send + Sync>;

/// Runs the compositor on this thread, and `server` with the control socket on a
/// tokio runtime on a second thread, until `server`'s future returns; then the
/// compositor stops, and so do the apps started in it. Returns what `server`
/// returned.
///
/// `events` decides whether MCP notes are kept.
pub(crate) fn run<T, F, Fut>(
    config: Config,
    image_limits: ImageLimits,
    events: EventHub,
    server: F,
) -> Result<T, BoxError>
where
    T: Send + 'static,
    F: FnOnce(Driver, &control::ControlSocket) -> Fut + Send + 'static,
    Fut: Future<Output = Result<T, BoxError>>,
{
    let mut event_loop: EventLoop<Agent> = EventLoop::try_new()?;
    let display: Display<Tessera> = Display::new()?;
    let mut tessera = Tessera::new(&mut event_loop, display, config);
    tracing::info!("listening on {:?}", tessera.socket_name);
    let control_socket = control::ControlSocket::bind()?;
    tracing::info!("control socket at {:?}", control_socket.path());
    tessera.set_app_env(control::SOCKET_ENV, control_socket.path());
    let mut state = Agent::new(tessera, image_limits);

    let (job_sender, job_channel) = channel::channel::<Job>();
    event_loop
        .handle()
        .insert_source(job_channel, |event, _, state| match event {
            channel::Event::Msg(job) => job(state),
            // The server is done
            channel::Event::Closed => state.tessera().loop_signal.stop(),
        })
        .map_err(|err| err.error)?;

    let driver = Driver::new(job_sender, events.clone());
    let server_thread = thread::Builder::new()
        .name("server".into())
        .spawn(move || serve(driver, control_socket, server))?;

    event_loop.run(None, &mut state, |state| {
        state.tessera_mut().refresh();
        events.dispatch(state);
    })?;

    match server_thread.join() {
        Ok(result) => result,
        Err(_) => Err("the server thread panicked".into()),
    }
}

/// Runs `server` and the control socket, until `server`'s future returns. Dropping
/// the job channel's sender at the end stops the compositor.
fn serve<T, F, Fut>(
    driver: Driver,
    control_socket: control::ControlSocket,
    server: F,
) -> Result<T, BoxError>
where
    F: FnOnce(Driver, &control::ControlSocket) -> Fut,
    Fut: Future<Output = Result<T, BoxError>>,
{
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        let listener = control_socket.listen()?;
        let control = tokio::spawn(control::serve(listener, driver.clone()));
        let result = server(driver, &control_socket).await;
        control.abort();
        result
    });
    // Ends the control connections' tasks, which hold job senders
    drop(runtime);
    drop(control_socket);
    result
}

/// How long to wait for the rest of an app's output after it exited, and how much of
/// its end failures show.
const OUTPUT_CLOSE_WAIT: Duration = Duration::from_millis(200);
const OUTPUT_TAIL_LINES: usize = 20;
const OUTPUT_TAIL_BYTES: usize = 2000;

/// A piece of work for the compositor thread.
pub(crate) type Job = Box<dyn FnOnce(&mut Agent) + Send>;

/// The compositor has stopped, so no more work can be done.
#[derive(Debug)]
pub(crate) struct Stopped;

impl fmt::Display for Stopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the compositor has stopped")
    }
}

impl Error for Stopped {}

/// A handle on the compositor thread, for the servers.
#[derive(Clone)]
pub(crate) struct Driver {
    jobs: Sender<Job>,
    pub(crate) events: EventHub,
}

/// A program to start in the compositor.
pub(crate) struct AppSpec {
    pub(crate) program: OsString,
    pub(crate) args: Vec<OsString>,
    /// The working directory, if not the compositor's.
    pub(crate) cwd: Option<PathBuf>,
    /// Environment variables besides those every app gets.
    pub(crate) env: Vec<(OsString, OsString)>,
}

/// Why an app couldn't be started.
pub(crate) enum StartError {
    /// A message for the agent, such as a program that doesn't exist.
    Failed(String),
    Stopped(Stopped),
}

impl From<String> for StartError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<Stopped> for StartError {
    fn from(stopped: Stopped) -> Self {
        Self::Stopped(stopped)
    }
}

/// An app that was started, with its first window once that has drawn and settled.
pub(crate) struct Started {
    pub(crate) pid: u32,
    pub(crate) window: Option<WindowId>,
}

impl Driver {
    pub(crate) fn new(jobs: Sender<Job>, events: EventHub) -> Self {
        Self { jobs, events }
    }

    /// Runs `f` on the compositor thread and returns its result.
    pub(crate) async fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Agent) -> T + Send + 'static,
    ) -> Result<T, Stopped> {
        let (result_sender, result) = oneshot::channel();
        self.jobs
            .send(Box::new(move |state| {
                let _ = result_sender.send(f(state));
            }))
            .map_err(|_| Stopped)?;
        result.await.map_err(|_| Stopped)
    }

    /// Waits until a window has reacted to input and gone quiet, or it is clear it
    /// won't, given its commits right after the input was sent.
    ///
    /// The commits must be read in the same job as the input, so none are missed.
    pub(crate) async fn settle(
        &self,
        id: WindowId,
        commits: Option<Commits>,
    ) -> Result<(), Stopped> {
        self.settle_within(id, commits, SETTLE_MAX).await
    }

    /// Like [`Driver::settle`], giving up after `max` rather than `SETTLE_MAX`.
    pub(crate) async fn settle_within(
        &self,
        id: WindowId,
        commits: Option<Commits>,
        max: Duration,
    ) -> Result<(), Stopped> {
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

    /// Starts a program and returns its process ID.
    pub(crate) async fn spawn(&self, app: AppSpec) -> Result<u32, StartError> {
        let pid = self
            .run(move |state| {
                let state = state.tessera_mut();
                let mut command = state.command(&app.program);
                command.args(&app.args).envs(app.env);
                if let Some(cwd) = app.cwd {
                    command.current_dir(cwd);
                }
                let pid = state
                    .spawn(command)
                    .map_err(|err| format!("cannot start {:?}: {err}", app.program))?;
                tracing::info!(pid, program = ?app.program, "started");
                Ok::<_, String>(pid)
            })
            .await??;
        Ok(pid)
    }

    /// Starts a program and waits up to `timeout` for its first window to draw, then
    /// for the window to settle, or for the program to exit unsuccessfully.
    pub(crate) async fn start_app(
        &self,
        app: AppSpec,
        timeout: Duration,
    ) -> Result<Started, StartError> {
        let pid = self.spawn(app).await?;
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
            if status.is_some_and(|status| !status.success()) || start.elapsed() >= timeout {
                break None;
            }
        };
        if let Some((id, commits)) = window {
            self.settle_new_window(id, commits).await?;
        }
        let window = window.map(|(id, _)| id);
        tracing::info!(
            pid,
            ?window,
            elapsed_ms = start.elapsed().as_millis(),
            "app started"
        );
        Ok(Started { pid, window })
    }

    /// The end of what an app wrote to stdout and stderr, for telling why it failed:
    /// its last lines, at most `OUTPUT_TAIL_BYTES`, without the final newline, or
    /// `None` if it wrote nothing. Waits a moment for the output to close, so that
    /// it is complete after the app exited.
    pub(crate) async fn output_tail(&self, pid: u32) -> Result<Option<String>, Stopped> {
        let start = Instant::now();
        loop {
            let output = self
                .run(move |state| state.tessera().app_output(pid, 0))
                .await?;
            let Some(mut output) = output else {
                return Ok(None);
            };
            if output.closed || start.elapsed() >= OUTPUT_CLOSE_WAIT {
                output.tail(OUTPUT_TAIL_LINES);
                let text: String = output.chunks.iter().map(|chunk| &*chunk.text).collect();
                let text = text.trim_end_matches('\n');
                let mut cut = text.len().saturating_sub(OUTPUT_TAIL_BYTES);
                while !text.is_char_boundary(cut) {
                    cut += 1;
                }
                return Ok(match cut {
                    _ if text.is_empty() => None,
                    0 => Some(text.to_owned()),
                    _ => Some(format!("…{}", &text[cut..])),
                });
            }
            tokio::time::sleep(SETTLE_POLL).await;
        }
    }

    /// Waits for a window that has just drawn for the first time (with `commits` read
    /// then) to settle.
    pub(crate) async fn settle_new_window(
        &self,
        id: WindowId,
        commits: Option<Commits>,
    ) -> Result<(), Stopped> {
        // Count the latest frame as the reaction to wait for, so the wait ends once the
        // window has been idle since then
        let before = commits.map(|commits| Commits {
            count: commits.count.saturating_sub(1),
            ..commits
        });
        self.settle_within(id, before, START_SETTLE_MAX).await
    }
}

/// Hands the compositor's events to whoever wants them: the notes for the next MCP
/// result, if there is an MCP server, and the control socket's subscribers.
#[derive(Clone, Default)]
pub(crate) struct EventHub {
    pub(crate) notes: Option<mcp::Notes>,
    pub(crate) subscribers: control::Subscribers,
}

impl EventHub {
    /// Takes the compositor's events, logs them and hands them out. Runs on the
    /// compositor thread after every batch of events, and in jobs that need the
    /// notes up to date.
    pub(crate) fn dispatch(&self, state: &mut Agent) {
        let events = state.tessera_mut().take_events();
        let tessera = state.tessera();
        for event in events {
            log_event(tessera, &event);
            self.subscribers.publish(tessera, &event);
            if let Some(notes) = &self.notes {
                notes.push(tessera, event);
            }
        }
        self.subscribers.update_reports(state.tessera_mut());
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
        // Logged by the compositor; commits are too many to log, and frames aren't
        // turned on
        Event::AppExited { .. } | Event::Committed(_) | Event::Frame(_) => {}
    }
}
