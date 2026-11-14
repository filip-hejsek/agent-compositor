//! Commits on all surfaces of a window count for it, including nested popups.

use std::{
    os::unix::net::UnixStream,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

use agent_compositor::{ClientState, Event, Tessera};
use smithay::reexports::{calloop::EventLoop, wayland_server::Display};
use wayland_client::{
    Connection, Dispatch, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_compositor::WlCompositor, wl_registry::WlRegistry, wl_surface::WlSurface},
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup::XdgPopup, xdg_positioner::XdgPositioner, xdg_surface::XdgSurface,
    xdg_toplevel::XdgToplevel, xdg_wm_base::XdgWmBase,
};

#[test]
fn popup_commits_count_for_their_window() {
    let mut event_loop = EventLoop::try_new().unwrap();
    let display = Display::new().unwrap();
    let mut state = Tessera::new(&mut event_loop, display, Default::default());

    let (server_end, client_end) = UnixStream::pair().unwrap();
    state
        .display_handle
        .insert_client(server_end, Arc::new(ClientState::default()))
        .unwrap();

    // The client reports each step after a roundtrip, so the compositor has handled
    // its commits, and waits for the go-ahead before the next one
    let (step_sender, steps) = mpsc::channel();
    let (go_sender, go) = mpsc::channel();
    let client = thread::spawn(move || run_client(client_end, &step_sender, &go));

    let mut window = None;
    let mut counts = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while counts.len() < 3 {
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
        if steps.try_recv().is_ok() {
            let commits = state.commits(window.expect("no window")).unwrap();
            counts.push(commits.count);
            let _ = go_sender.send(());
        }
    }
    client.join().unwrap();

    // The toplevel committed once; then a popup twice and a popup of the popup once
    let [toplevel, popup, nested] = counts[..] else {
        unreachable!()
    };
    assert_eq!(toplevel, 1);
    assert_eq!(popup, toplevel + 2);
    assert_eq!(nested, popup + 1);
}

fn run_client(socket: UnixStream, steps: &mpsc::Sender<()>, go: &mpsc::Receiver<()>) {
    let connection = Connection::from_socket(socket).unwrap();
    let (globals, mut queue) = registry_queue_init::<Client>(&connection).unwrap();
    let qh = queue.handle();
    let compositor: WlCompositor = globals.bind(&qh, 1..=6, ()).unwrap();
    let wm_base: XdgWmBase = globals.bind(&qh, 1..=6, ()).unwrap();
    let step = |queue: &mut wayland_client::EventQueue<Client>| {
        queue.roundtrip(&mut Client).unwrap();
        steps.send(()).unwrap();
        go.recv().unwrap();
    };

    let surface = compositor.create_surface(&qh, ());
    let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
    let _toplevel = xdg_surface.get_toplevel(&qh, ());
    surface.commit();
    step(&mut queue);

    let positioner = wm_base.create_positioner(&qh, ());
    positioner.set_size(50, 50);
    positioner.set_anchor_rect(0, 0, 10, 10);

    let popup_surface = compositor.create_surface(&qh, ());
    let popup_xdg_surface = wm_base.get_xdg_surface(&popup_surface, &qh, ());
    let _popup = popup_xdg_surface.get_popup(Some(&xdg_surface), &positioner, &qh, ());
    popup_surface.commit();
    queue.roundtrip(&mut Client).unwrap();
    popup_surface.commit();
    step(&mut queue);

    let nested_surface = compositor.create_surface(&qh, ());
    let nested_xdg_surface = wm_base.get_xdg_surface(&nested_surface, &qh, ());
    let _nested = nested_xdg_surface.get_popup(Some(&popup_xdg_surface), &positioner, &qh, ());
    nested_surface.commit();
    step(&mut queue);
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

impl Dispatch<XdgWmBase, ()> for Client {
    fn event(
        _: &mut Self,
        wm_base: &XdgWmBase,
        event: <XdgWmBase as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_protocols::xdg::shell::client::xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for Client {
    fn event(
        _: &mut Self,
        xdg_surface: &XdgSurface,
        event: <XdgSurface as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_protocols::xdg::shell::client::xdg_surface::Event::Configure { serial } =
            event
        {
            xdg_surface.ack_configure(serial);
        }
    }
}

delegate_noop!(Client: ignore WlCompositor);
delegate_noop!(Client: ignore WlSurface);
delegate_noop!(Client: ignore XdgToplevel);
delegate_noop!(Client: ignore XdgPopup);
delegate_noop!(Client: ignore XdgPositioner);
