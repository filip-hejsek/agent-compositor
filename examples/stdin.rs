//! An example driver that reads commands from stdin, one per line, and writes replies
//! and events to stdout, one per line. Logs go to stderr.
//!
//! Commands:
//!
//! - `start <program> [args...]`: starts a program inside the compositor. Arguments are
//!   split on whitespace, with no quoting.
//! - `screenshot <window-id> <path>`: saves a PNG of the window. The path is the rest
//!   of the line.
//!
//! The driver exits when stdin is closed. Run it with `cargo run --example stdin`.

use std::{
    fs::File,
    io::{BufRead, BufWriter},
    os::{fd::AsFd, unix::process::ExitStatusExt},
    process::{ExitStatus, Stdio},
    thread,
};

use agent_compositor::{Event, Tessera, WindowId};
use smithay::reexports::{
    calloop::{
        EventLoop,
        channel::{self, Sender},
    },
    wayland_server::Display,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    init_logging();

    let mut event_loop: EventLoop<Tessera> = EventLoop::try_new()?;
    let display: Display<Tessera> = Display::new()?;
    let mut state = Tessera::new(&mut event_loop, display);

    // Reading stdin on a thread works for any kind of stdin (a pipe, a terminal, a
    // regular file), unlike polling it.
    let (line_sender, line_channel) = channel::channel::<String>();
    thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if line_sender.send(line).is_err() {
                break;
            }
        }
        // Dropping the sender closes the channel
    });

    let (exit_sender, exit_channel) = channel::channel::<(u32, ExitStatus)>();

    let handle = event_loop.handle();
    handle.insert_source(line_channel, move |event, _, state| match event {
        channel::Event::Msg(line) => run_command(state, &line, &exit_sender),
        channel::Event::Closed => state.loop_signal.stop(),
    })?;
    handle.insert_source(exit_channel, |event, _, _| {
        if let channel::Event::Msg((pid, status)) = event {
            match (status.code(), status.signal()) {
                (Some(code), _) => println!("exited pid={pid} code={code}"),
                (None, Some(signal)) => println!("exited pid={pid} signal={signal}"),
                (None, None) => println!("exited pid={pid}"),
            }
        }
    })?;

    println!("ready display={:?}", state.socket_name);

    event_loop.run(None, &mut state, |state| {
        state.refresh();
        for event in state.take_events() {
            print_event(state, event);
        }
    })?;

    Ok(())
}

fn init_logging() {
    // stdout is for replies and events only
    let builder = tracing_subscriber::fmt().with_writer(std::io::stderr);
    if let Ok(env_filter) = tracing_subscriber::EnvFilter::try_from_default_env() {
        builder.with_env_filter(env_filter).init();
    } else {
        builder.init();
    }
}

fn run_command(state: &mut Tessera, line: &str, exit_sender: &Sender<(u32, ExitStatus)>) {
    let line = line.trim();
    let (command, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let rest = rest.trim_start();
    let result = match command {
        "" => Ok(()),
        "start" => start(state, rest, exit_sender),
        "screenshot" => screenshot(state, rest),
        _ => Err(format!("unknown command {command:?}")),
    };
    if let Err(message) = result {
        println!("error {message}");
    }
}

fn start(
    state: &Tessera,
    args: &str,
    exit_sender: &Sender<(u32, ExitStatus)>,
) -> Result<(), String> {
    let mut args = args.split_whitespace();
    let program = args.next().ok_or("usage: start <program> [args...]")?;

    // The program must not read our commands or write into our output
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
    println!("started pid={pid}");

    let exit_sender = exit_sender.clone();
    thread::spawn(move || {
        if let Ok(status) = child.wait() {
            let _ = exit_sender.send((pid, status));
        }
    });
    Ok(())
}

fn screenshot(state: &mut Tessera, args: &str) -> Result<(), String> {
    let usage = "usage: screenshot <window-id> <path>";
    let (id, path) = args.split_once(char::is_whitespace).ok_or(usage)?;
    let id = WindowId(id.parse().map_err(|_| usage)?);
    let path = path.trim();

    let screenshot = state
        .screenshot(id)
        .map_err(|err| format!("window {id}: {err}"))?;
    let file = File::create(path).map_err(|err| format!("cannot create {path:?}: {err}"))?;
    screenshot
        .write_png(BufWriter::new(file))
        .map_err(|err| format!("cannot write {path:?}: {err}"))?;

    println!(
        "screenshot id={id} width={} height={} path={path:?}",
        screenshot.width, screenshot.height
    );
    Ok(())
}

fn print_event(state: &Tessera, event: Event) {
    match event {
        Event::WindowCreated(id) => {
            let mut line = format!("window-created id={id}");
            if let Some(info) = state.window_info(id) {
                if let Some(pid) = info.pid {
                    line += &format!(" pid={pid}");
                }
                if let Some(app_id) = info.app_id {
                    line += &format!(" app_id={app_id:?}");
                }
                if let Some(title) = info.title {
                    line += &format!(" title={title:?}");
                }
            }
            println!("{line}");
        }
        Event::WindowTitleChanged(id) => {
            let title = state.window_info(id).and_then(|info| info.title);
            println!("window-title id={id} title={:?}", title.unwrap_or_default());
        }
        Event::WindowDestroyed(id) => println!("window-destroyed id={id}"),
    }
}
