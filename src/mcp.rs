//! The MCP server, over stdio.
//!
//! The compositor runs on the calloop event loop on the main thread, and the MCP
//! server runs on a tokio runtime on a second thread. Tool calls are sent to the
//! compositor as closures over a calloop channel, and their results come back over a
//! oneshot channel. The compositor stops when the MCP client disconnects.

use std::{error::Error, io::Cursor, os::fd::AsFd, process::Stdio, thread};

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use rmcp::{
    ErrorData as McpError, Json, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use smithay::reexports::{
    calloop::{
        EventLoop,
        channel::{self, Sender},
    },
    wayland_server::Display,
};
use tokio::sync::oneshot;

use crate::{Event, Tessera, WindowId};

const INSTRUCTIONS: &str = "\
A headless Wayland compositor. Start graphical apps with start_app, find their \
windows with list_windows, and look at them with screenshot. A window appears some \
time after its app starts, so call list_windows again if it is not there yet.";

/// A piece of work for the compositor thread.
type Job = Box<dyn FnOnce(&mut Tessera) + Send>;

/// Runs the compositor with an MCP server on stdin and stdout, until the client
/// disconnects.
///
/// Logs must not go to stdout. Programs started by the compositor get `/dev/null` as
/// stdin, and their stdout goes to stderr.
pub fn run_stdio() -> Result<(), Box<dyn Error>> {
    let mut event_loop: EventLoop<Tessera> = EventLoop::try_new()?;
    let display: Display<Tessera> = Display::new()?;
    let mut state = Tessera::new(&mut event_loop, display);
    tracing::info!("listening on {:?}", state.socket_name);

    let (job_sender, job_channel) = channel::channel::<Job>();
    event_loop
        .handle()
        .insert_source(job_channel, |event, _, state| match event {
            channel::Event::Msg(job) => job(state),
            // The server is gone, so the client disconnected
            channel::Event::Closed => state.loop_signal.stop(),
        })?;

    let server_thread = thread::Builder::new()
        .name("mcp".into())
        .spawn(move || serve_stdio(job_sender))?;

    event_loop.run(None, &mut state, |state| {
        state.refresh();
        for event in state.take_events() {
            log_event(state, event);
        }
    })?;

    match server_thread.join() {
        Ok(result) => result.map_err(|err| err as Box<dyn Error>),
        Err(_) => Err("MCP server thread panicked".into()),
    }
}

fn serve_stdio(job_sender: Sender<Job>) -> Result<(), Box<dyn Error + Send + Sync>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let server = Server::new(job_sender)
            .serve(rmcp::transport::stdio_pipes())
            .await?;
        server.waiting().await?;
        Ok(())
    })
}

fn log_event(state: &Tessera, event: Event) {
    match event {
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
    }
}

#[derive(Clone)]
struct Server {
    jobs: Sender<Job>,
    tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
struct StartAppParams {
    /// The program to run, as a path or a name to look up in PATH.
    program: String,
    /// Arguments for the program.
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
struct StartAppResult {
    /// Process ID of the started program.
    pid: u32,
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
    /// Process ID of the program that owns the window.
    pid: Option<i32>,
}

#[derive(Deserialize, JsonSchema)]
struct ScreenshotParams {
    /// The window ID, from list_windows.
    window_id: u64,
}

#[tool_router]
impl Server {
    fn new(jobs: Sender<Job>) -> Self {
        Self {
            jobs,
            tool_router: Self::tool_router(),
        }
    }

    /// Runs `f` on the compositor thread and returns its result.
    async fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Tessera) -> T + Send + 'static,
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

    /// Starts a graphical program inside the compositor.
    #[tool]
    async fn start_app(
        &self,
        Parameters(params): Parameters<StartAppParams>,
    ) -> Result<Json<StartAppResult>, String> {
        let result = self
            .run(move |state| start_app(state, &params.program, &params.args))
            .await;
        match result {
            Ok(Ok(pid)) => Ok(Json(StartAppResult { pid })),
            Ok(Err(err)) => Err(err),
            Err(err) => Err(err.message.into_owned()),
        }
    }

    /// Lists the open windows.
    #[tool]
    async fn list_windows(&self) -> Result<Json<WindowList>, McpError> {
        let windows = self
            .run(|state| {
                let ids: Vec<_> = state.windows.iter().map(crate::state::window_id).collect();
                ids.into_iter()
                    .filter_map(|id| state.window_info(id))
                    .map(|info| WindowEntry {
                        id: info.id.0,
                        title: info.title,
                        app_id: info.app_id,
                        pid: info.pid,
                    })
                    .collect()
            })
            .await?;
        Ok(Json(WindowList { windows }))
    }

    /// Takes a screenshot of a window, including its open popups such as menus.
    #[tool]
    async fn screenshot(
        &self,
        Parameters(params): Parameters<ScreenshotParams>,
    ) -> Result<CallToolResult, McpError> {
        let id = WindowId(params.window_id);
        let screenshot = match self.run(move |state| state.screenshot(id)).await? {
            Ok(screenshot) => screenshot,
            Err(err) => {
                let message = format!("window {id}: {err}");
                return Ok(CallToolResult::error(vec![ContentBlock::text(message)]));
            }
        };
        // Encoding is slow for big windows, so keep it off the server's thread
        let png = tokio::task::spawn_blocking(move || {
            let mut png = Vec::new();
            screenshot.write_png(Cursor::new(&mut png)).map(|()| png)
        })
        .await
        .map_err(|err| McpError::internal_error(err.to_string(), None))?
        .map_err(|err| McpError::internal_error(err.to_string(), None))?;
        Ok(CallToolResult::success(vec![ContentBlock::image(
            BASE64.encode(png),
            "image/png",
        )]))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                env!("CARGO_PKG_NAME"),
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(INSTRUCTIONS)
    }
}

fn start_app(state: &Tessera, program: &str, args: &[String]) -> Result<u32, String> {
    // stdout belongs to the MCP connection
    let stderr = std::io::stderr()
        .as_fd()
        .try_clone_to_owned()
        .map_err(|err| err.to_string())?;
    let mut child = state
        .command(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(stderr)
        .spawn()
        .map_err(|err| format!("cannot start {program:?}: {err}"))?;
    let pid = child.id();
    tracing::info!(pid, program, "started");

    // Reap the child so it doesn't linger as a zombie
    thread::spawn(move || {
        if let Ok(status) = child.wait() {
            tracing::info!(pid, %status, "exited");
        }
    });
    Ok(pid)
}
