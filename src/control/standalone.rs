//! Standalone mode (`agent-compositor serve`): the compositor with the control socket
//! and no MCP server, for scripts and CI.

use std::{
    error::Error, ffi::OsString, os::unix::process::ExitStatusExt, path::PathBuf,
    process::ExitStatus,
};

use tokio::signal::unix::{Signal, SignalKind, signal};

use crate::{
    Config,
    agent::ImageLimits,
    driver::{self, BoxError, Driver, EventHub},
};

/// Runs the compositor with only the control socket.
///
/// Without a command, it prints a line with the Wayland display and the control
/// socket on stdout once they are ready (`display="wayland-1" socket="..."`), and
/// runs until it gets `SIGINT`, `SIGTERM` or `SIGHUP`; it then returns 0.
///
/// With a command (a program and its arguments), it runs the command with the
/// variables apps get (`WAYLAND_DISPLAY`, `TESSERA_SOCKET`) and its own stdio and
/// working directory, until the command exits, and returns the command's exit
/// status (128 plus the signal's number if a signal killed it). `SIGTERM` and
/// `SIGHUP` are passed on to the command; `SIGINT` isn't, since a terminal sends
/// it to the command too.
///
/// Either way, the apps started in the compositor are stopped before it returns.
/// Logs must not go to stdout.
pub fn run_standalone(
    config: Config,
    image_limits: ImageLimits,
    command: Vec<OsString>,
) -> Result<u8, Box<dyn Error>> {
    driver::run(
        config,
        image_limits,
        EventHub::default(),
        |driver, socket| {
            let socket = socket.path().to_owned();
            async move {
                let signals = Signals::new()?;
                match command.split_first() {
                    None => wait_for_signal(driver, socket, signals).await,
                    Some((program, args)) => {
                        let status = run_command(&driver, program, args, signals).await?;
                        Ok(exit_code(status))
                    }
                }
            }
        },
    )
    .map_err(|err| err as Box<dyn Error>)
}

/// The signals that stop the compositor.
struct Signals {
    terminate: Signal,
    hangup: Signal,
    interrupt: Signal,
}

impl Signals {
    fn new() -> std::io::Result<Self> {
        Ok(Self {
            terminate: signal(SignalKind::terminate())?,
            hangup: signal(SignalKind::hangup())?,
            interrupt: signal(SignalKind::interrupt())?,
        })
    }

    /// Waits for the next signal and returns its number.
    async fn next(&mut self) -> i32 {
        tokio::select! {
            _ = self.terminate.recv() => libc::SIGTERM,
            _ = self.hangup.recv() => libc::SIGHUP,
            _ = self.interrupt.recv() => libc::SIGINT,
        }
    }
}

async fn wait_for_signal(
    driver: Driver,
    socket: PathBuf,
    mut signals: Signals,
) -> Result<u8, BoxError> {
    let display = driver
        .run(|state| state.tessera().socket_name.clone())
        .await?;
    println!(
        "display={:?} socket={:?}",
        display.to_string_lossy(),
        socket.to_string_lossy()
    );
    let signal = signals.next().await;
    tracing::info!(signal, "stopping");
    Ok(0)
}

async fn run_command(
    driver: &Driver,
    program: &OsString,
    args: &[OsString],
    mut signals: Signals,
) -> Result<ExitStatus, BoxError> {
    let command = {
        let (program, args) = (program.clone(), args.to_vec());
        driver
            .run(move |state| {
                let mut command = state.tessera().command(program);
                command.args(args);
                command
            })
            .await?
    };
    let mut child = tokio::process::Command::from(command)
        .spawn()
        .map_err(|err| format!("cannot start {program:?}: {err}"))?;
    loop {
        tokio::select! {
            status = child.wait() => return Ok(status?),
            signal = signals.next() => {
                // None once it has exited, so the PID can't have been reused
                if let Some(pid) = child.id().filter(|_| signal != libc::SIGINT) {
                    tracing::info!(signal, pid, "passing a signal on to the command");
                    // SAFETY: kill has no memory safety requirements
                    unsafe { libc::kill(pid as libc::pid_t, signal) };
                }
            }
        }
    }
}

/// The exit status to return for a command's status, as a shell gives it.
fn exit_code(status: ExitStatus) -> u8 {
    match (status.code(), status.signal()) {
        (Some(code), _) => code as u8,
        (None, Some(signal)) => (128 + signal) as u8,
        (None, None) => 1,
    }
}
