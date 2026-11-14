//! The clipboard and the primary selection go both ways: clients paste what the
//! compositor set, and the compositor reads what a client copied.

use std::{
    fs::File,
    io::{Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

use agent_compositor::{ClientState, ClipboardError, Event, Selection, Tessera, read_clipboard};
use smithay::reexports::{
    calloop::EventLoop,
    rustix::pipe::{PipeFlags, pipe_with},
    wayland_server::Display,
};
use wayland_client::{
    Connection, Dispatch, QueueHandle, delegate_noop, event_created_child,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_compositor::WlCompositor,
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::WlDataDeviceManager,
        wl_data_offer::WlDataOffer,
        wl_data_source::{self, WlDataSource},
        wl_registry::WlRegistry,
        wl_seat::WlSeat,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::wp::primary_selection::zv1::client::{
    zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1,
    zwp_primary_selection_device_v1::{self, ZwpPrimarySelectionDeviceV1},
    zwp_primary_selection_offer_v1::{self, ZwpPrimarySelectionOfferV1},
    zwp_primary_selection_source_v1::{self, ZwpPrimarySelectionSourceV1},
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::XdgToplevel,
    xdg_wm_base::{self, XdgWmBase},
};

/// Large enough to need several reads and writes.
fn client_text() -> String {
    "copied by a client ".repeat(10_000)
}

#[test]
fn clipboard_both_ways() {
    both_ways(Selection::Clipboard);
}

#[test]
fn primary_selection_both_ways() {
    both_ways(Selection::Primary);
}

fn both_ways(selection: Selection) {
    let mut event_loop = EventLoop::try_new().unwrap();
    let display = Display::new().unwrap();
    let mut state = Tessera::new(&mut event_loop, display, Default::default());

    let (server_end, client_end) = UnixStream::pair().unwrap();
    state
        .display_handle
        .insert_client(server_end, Arc::new(ClientState::default()))
        .unwrap();

    let (step_sender, steps) = mpsc::channel();
    let (go_sender, go) = mpsc::channel();
    let client = thread::spawn(move || run_client(client_end, selection, &step_sender, &go));

    let mut window = None;
    let mut step = 0;
    let mut reader = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !client.is_finished() {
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
        if steps.try_recv().is_err() {
            continue;
        }
        step += 1;
        match step {
            // The window exists: focus it and put text on the selection
            1 => {
                state.focus_window(window.expect("no window")).unwrap();
                state.set_clipboard(selection, "set by the compositor");
            }
            // The client set the selection: read it, while the loop keeps running
            2 => {
                // The other selection stays empty
                let other = match selection {
                    Selection::Clipboard => Selection::Primary,
                    Selection::Primary => Selection::Clipboard,
                };
                assert!(matches!(
                    state.request_clipboard(other),
                    Err(ClipboardError::Empty(_))
                ));
                let fd = state.request_clipboard(selection).unwrap();
                reader = Some(thread::spawn(move || {
                    read_clipboard(fd, usize::MAX, Duration::from_secs(5))
                }));
            }
            _ => unreachable!(),
        }
        let _ = go_sender.send(());
    }
    let pasted = client.join().unwrap();
    assert_eq!(pasted, "set by the compositor");

    let copied = reader.expect("no read").join().unwrap().unwrap();
    assert_eq!(copied.text, client_text());
    assert!(!copied.truncated && !copied.lossy);
}

/// Pastes the compositor's selection and returns it, then copies `client_text()`.
fn run_client(
    socket: UnixStream,
    selection: Selection,
    steps: &mpsc::Sender<()>,
    go: &mpsc::Receiver<()>,
) -> String {
    let connection = Connection::from_socket(socket).unwrap();
    let (globals, mut queue) = registry_queue_init::<Client>(&connection).unwrap();
    let qh = queue.handle();
    let compositor: WlCompositor = globals.bind(&qh, 1..=6, ()).unwrap();
    let wm_base: XdgWmBase = globals.bind(&qh, 1..=6, ()).unwrap();
    let seat: WlSeat = globals.bind(&qh, 1..=7, ()).unwrap();
    let device = match selection {
        Selection::Clipboard => {
            let manager: WlDataDeviceManager = globals.bind(&qh, 1..=3, ()).unwrap();
            Device::Data(manager.get_data_device(&seat, &qh, ()), manager)
        }
        Selection::Primary => {
            let manager: ZwpPrimarySelectionDeviceManagerV1 = globals.bind(&qh, 1..=1, ()).unwrap();
            Device::Primary(manager.get_device(&seat, &qh, ()), manager)
        }
    };
    let mut client = Client::default();

    let surface = compositor.create_surface(&qh, ());
    let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
    let _toplevel = xdg_surface.get_toplevel(&qh, ());
    surface.commit();
    queue.roundtrip(&mut client).unwrap();
    steps.send(()).unwrap();
    go.recv().unwrap();

    // Focused, so the compositor's selection is offered
    queue.roundtrip(&mut client).unwrap();
    assert!(
        client
            .offered
            .iter()
            .any(|t| t == "text/plain;charset=utf-8")
    );
    let (read, write) = pipe_with(PipeFlags::CLOEXEC).unwrap();
    let mime_type = "text/plain;charset=utf-8".to_owned();
    match client.selection.clone().expect("no selection offered") {
        Offer::Data(offer) => offer.receive(mime_type, write.as_fd()),
        Offer::Primary(offer) => offer.receive(mime_type, write.as_fd()),
    }
    drop(write);
    connection.flush().unwrap();
    let mut pasted = String::new();
    File::from(read).read_to_string(&mut pasted).unwrap();

    let mime_type = "text/plain".to_owned();
    match &device {
        Device::Data(device, manager) => {
            let source = manager.create_data_source(&qh, ());
            source.offer(mime_type);
            device.set_selection(Some(&source), 0);
        }
        Device::Primary(device, manager) => {
            let source = manager.create_source(&qh, ());
            source.offer(mime_type);
            device.set_selection(Some(&source), 0);
        }
    }
    queue.roundtrip(&mut client).unwrap();
    steps.send(()).unwrap();
    go.recv().unwrap();

    while client.send_to.is_none() {
        queue.blocking_dispatch(&mut client).unwrap();
    }
    let (mime_type, fd) = client.send_to.take().unwrap();
    assert_eq!(mime_type, "text/plain");
    File::from(fd).write_all(client_text().as_bytes()).unwrap();
    pasted
}

enum Device {
    Data(WlDataDevice, WlDataDeviceManager),
    Primary(
        ZwpPrimarySelectionDeviceV1,
        ZwpPrimarySelectionDeviceManagerV1,
    ),
}

#[derive(Clone)]
enum Offer {
    Data(WlDataOffer),
    Primary(ZwpPrimarySelectionOfferV1),
}

#[derive(Default)]
struct Client {
    /// MIME types of the latest offer.
    offered: Vec<String>,
    selection: Option<Offer>,
    /// A request to write our selection.
    send_to: Option<(String, OwnedFd)>,
}

impl Dispatch<WlDataDevice, ()> for Client {
    fn event(
        client: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::DataOffer { .. } => client.offered.clear(),
            wl_data_device::Event::Selection { id } => client.selection = id.map(Offer::Data),
            _ => {}
        }
    }

    event_created_child!(Client, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<WlDataOffer, ()> for Client {
    fn event(
        client: &mut Self,
        _: &WlDataOffer,
        event: wayland_client::protocol::wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_client::protocol::wl_data_offer::Event::Offer { mime_type } = event {
            client.offered.push(mime_type);
        }
    }
}

impl Dispatch<WlDataSource, ()> for Client {
    fn event(
        client: &mut Self,
        _: &WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_source::Event::Send { mime_type, fd } = event {
            client.send_to = Some((mime_type, fd));
        }
    }
}

impl Dispatch<ZwpPrimarySelectionDeviceV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &ZwpPrimarySelectionDeviceV1,
        event: zwp_primary_selection_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_primary_selection_device_v1::Event::DataOffer { .. } => client.offered.clear(),
            zwp_primary_selection_device_v1::Event::Selection { id } => {
                client.selection = id.map(Offer::Primary);
            }
            _ => {}
        }
    }

    event_created_child!(Client, ZwpPrimarySelectionDeviceV1, [
        zwp_primary_selection_device_v1::EVT_DATA_OFFER_OPCODE => (ZwpPrimarySelectionOfferV1, ()),
    ]);
}

impl Dispatch<ZwpPrimarySelectionOfferV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &ZwpPrimarySelectionOfferV1,
        event: zwp_primary_selection_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_primary_selection_offer_v1::Event::Offer { mime_type } = event {
            client.offered.push(mime_type);
        }
    }
}

impl Dispatch<ZwpPrimarySelectionSourceV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &ZwpPrimarySelectionSourceV1,
        event: zwp_primary_selection_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_primary_selection_source_v1::Event::Send { mime_type, fd } = event {
            client.send_to = Some((mime_type, fd));
        }
    }
}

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
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for Client {
    fn event(
        _: &mut Self,
        xdg_surface: &XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
        }
    }
}

delegate_noop!(Client: ignore WlCompositor);
delegate_noop!(Client: ignore WlSurface);
delegate_noop!(Client: ignore WlSeat);
delegate_noop!(Client: ignore WlDataDeviceManager);
delegate_noop!(Client: ignore ZwpPrimarySelectionDeviceManagerV1);
delegate_noop!(Client: ignore XdgToplevel);
