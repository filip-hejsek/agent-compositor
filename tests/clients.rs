//! Clients get IDs in connection order, and are listed with their PIDs and windows
//! until they disconnect.

use std::{
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};

use agent_compositor::{ClientId, Event, Tessera, WindowId};
use smithay::reexports::{calloop::EventLoop, wayland_server::Display};
use wayland_client::{
    Connection, Dispatch, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_compositor::WlCompositor, wl_registry::WlRegistry, wl_surface::WlSurface},
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel, xdg_wm_base::XdgWmBase,
};

#[test]
fn clients_are_listed_with_their_windows() {
    let mut event_loop = EventLoop::try_new().unwrap();
    let display = Display::new().unwrap();
    let mut state = Tessera::new(&mut event_loop, display, Default::default());

    let (server_a, client_a) = UnixStream::pair().unwrap();
    let (server_b, client_b) = UnixStream::pair().unwrap();
    state.insert_client(server_a).unwrap();
    state.insert_client(server_b).unwrap();

    // Client B opens a window; client A stays connected without one
    let connection_a = Connection::from_socket(client_a).unwrap();
    let connection_b = Connection::from_socket(client_b).unwrap();
    let window_thread = std::thread::spawn(move || open_window(connection_b));

    let mut window = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while window.is_none() {
        assert!(Instant::now() < deadline, "timed out");
        event_loop
            .dispatch(Duration::from_millis(5), &mut state)
            .unwrap();
        state.refresh();
        for event in state.take_events() {
            if let Event::WindowCreated(id) = event {
                window = Some(id);
            }
        }
    }
    let window: WindowId = window.unwrap();

    let clients = state.clients();
    let summary: Vec<_> = (clients.iter())
        .map(|c| (c.id, c.pid, c.windows.clone()))
        .collect();
    let pid = Some(std::process::id());
    assert_eq!(
        summary,
        [(ClientId(1), pid, vec![]), (ClientId(2), pid, vec![window])]
    );
    assert!(clients[0].name.as_deref().is_some_and(|n| !n.is_empty()));
    assert_eq!(state.window_info(window).unwrap().client, Some(ClientId(2)));

    // A disconnected client is no longer listed
    drop(connection_a);
    let deadline = Instant::now() + Duration::from_secs(10);
    while state.clients().len() > 1 {
        assert!(Instant::now() < deadline, "timed out");
        event_loop
            .dispatch(Duration::from_millis(5), &mut state)
            .unwrap();
    }
    assert_eq!(state.clients()[0].id, ClientId(2));
    window_thread.join().unwrap();
}

/// Opens a window, commits it, and returns once the compositor has handled it.
fn open_window(connection: Connection) {
    let (globals, mut queue) = registry_queue_init::<Client>(&connection).unwrap();
    let qh = queue.handle();
    let compositor: WlCompositor = globals.bind(&qh, 1..=6, ()).unwrap();
    let wm_base: XdgWmBase = globals.bind(&qh, 1..=6, ()).unwrap();
    let surface = compositor.create_surface(&qh, ());
    let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
    let _toplevel = xdg_surface.get_toplevel(&qh, ());
    surface.commit();
    queue.roundtrip(&mut Client).unwrap();
    // Keep the connection open until the test is done with the window
    std::mem::forget(connection);
}

struct Client;

impl Dispatch<WlRegistry, GlobalListContents> for Client {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as wayland_client::Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Client: ignore WlCompositor);
delegate_noop!(Client: ignore WlSurface);
delegate_noop!(Client: ignore XdgWmBase);
delegate_noop!(Client: ignore XdgSurface);
delegate_noop!(Client: ignore XdgToplevel);
