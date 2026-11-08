#![allow(irrefutable_let_patterns)]

mod handlers;

mod output;
mod render;
mod state;

use smithay::{
    desktop::space::SpaceElement,
    reexports::{calloop::EventLoop, wayland_server::Display},
};
pub use state::Tessera;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    init_logging();

    let mut event_loop: EventLoop<Tessera> = EventLoop::try_new()?;

    let display: Display<Tessera> = Display::new()?;

    let mut state = Tessera::new(&mut event_loop, display);

    // Set WAYLAND_DISPLAY to our socket name, so child processes connect to Tessera rather
    // than the host compositor
    unsafe { std::env::set_var("WAYLAND_DISPLAY", &state.socket_name) };

    // Spawn a test client, that will run under Tessera
    spawn_client();

    event_loop.run(None, &mut state, |state| {
        // Runs after every batch of events
        // Tell surfaces (including new subsurfaces and popups) that they are on the output
        for window in &state.windows {
            window.output_enter(&state.output, window.bbox_with_popups());
        }
        state.popups.cleanup();
        let _ = state.display_handle.flush_clients();
    })?;

    Ok(())
}

fn init_logging() {
    if let Ok(env_filter) = tracing_subscriber::EnvFilter::try_from_default_env() {
        tracing_subscriber::fmt().with_env_filter(env_filter).init();
    } else {
        tracing_subscriber::fmt().init();
    }
}

fn spawn_client() {
    let mut args = std::env::args().skip(1);
    let flag = args.next();
    let arg = args.next();

    match (flag.as_deref(), arg) {
        (Some("-c") | Some("--command"), Some(command)) => {
            std::process::Command::new(command).spawn().ok();
        }
        _ => {
            std::process::Command::new("weston-terminal").spawn().ok();
        }
    }
}
