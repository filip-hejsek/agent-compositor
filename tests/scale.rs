//! At output scale 2, a screenshot too large for the image limits is scaled down,
//! and pointer positions in it map back to the right place in the window.

use std::{
    os::{
        fd::{AsFd, FromRawFd, OwnedFd},
        unix::{fs::FileExt, net::UnixStream},
    },
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

use agent_compositor::{ClientState, Config, Event, ImageLimits, Tessera};
use smithay::reexports::{calloop::EventLoop, wayland_server::Display};
use wayland_client::{
    Connection, Dispatch, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_compositor::WlCompositor,
        wl_output::WlOutput,
        wl_pointer::{self, WlPointer},
        wl_registry::WlRegistry,
        wl_seat::WlSeat,
        wl_shm::{Format, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::{self, WlSurface},
    },
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::XdgToplevel,
    xdg_wm_base::{self, XdgWmBase},
};

/// The window's size in logical pixels; its buffer is twice that.
const WIDTH: i32 = 800;
const HEIGHT: i32 = 500;

#[test]
fn scaled_down_screenshots_map_positions() {
    let mut event_loop = EventLoop::try_new().unwrap();
    let display = Display::new().unwrap();
    let config = Config {
        scale: 2,
        ..Default::default()
    };
    let mut state = Tessera::new(&mut event_loop, display, config);

    let (server_end, client_end) = UnixStream::pair().unwrap();
    state
        .display_handle
        .insert_client(server_end, Arc::new(ClientState::default()))
        .unwrap();

    let (report_sender, reports) = mpsc::channel();
    let (go_sender, go) = mpsc::channel();
    let client = thread::spawn(move || run_client(client_end, &report_sender, &go));

    let mut window = None;
    let mut dispatch_until = |state: &mut Tessera, done: &mut dyn FnMut(&mut Tessera) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(state) {
            assert!(Instant::now() < deadline, "timed out");
            event_loop
                .dispatch(Duration::from_millis(5), state)
                .unwrap();
            state.refresh();
        }
    };

    // The client has drawn
    let mut first: Option<Report> = None;
    dispatch_until(&mut state, &mut |state| {
        for event in state.take_events() {
            if let Event::WindowCreated(id) = event {
                window = Some(id);
            }
        }
        first = first.take().or_else(|| reports.try_recv().ok());
        first.is_some()
    });
    assert_eq!(first.unwrap().output_scale, Some(2));
    let id = window.expect("no window");

    let screenshot = state.screenshot(id).unwrap();
    assert_eq!(screenshot.full_size, (2 * WIDTH, 2 * HEIGHT).into());
    let image = &screenshot.image;
    let size = (image.width as i32, image.height as i32).into();
    assert!(ImageLimits::default().allows(size));
    assert!(image.width < 2 * WIDTH as u32);
    assert_eq!(state.screenshot_size(id), Some(size));
    // The buffer is solid red
    let middle = ((image.height / 2 * image.width + image.width / 2) * 4) as usize;
    assert_eq!(&image.pixels[middle..middle + 4], &[255, 0, 0, 255]);

    // Positions in the image map to logical positions in the window, and back
    let position = (image.width as f64 * 0.75, image.height as f64 * 0.25);
    state.pointer_move(id, position.into()).unwrap();
    let back = state.pointer_position(id).unwrap();
    assert!((back.x - position.0).abs() < 1e-6 && (back.y - position.1).abs() < 1e-6);
    assert!(
        state
            .pointer_move(id, (image.width as f64, 0.0).into())
            .is_err()
    );

    go_sender.send(()).unwrap();
    let mut moved: Option<Report> = None;
    dispatch_until(&mut state, &mut |_| {
        moved = moved.take().or_else(|| reports.try_recv().ok());
        moved.is_some()
    });
    let (x, y) = moved.unwrap().pointer.expect("no motion");
    assert!((x - WIDTH as f64 * 0.75).abs() < 1e-6, "x = {x}");
    assert!((y - HEIGHT as f64 * 0.25).abs() < 1e-6, "y = {y}");
    drop(go_sender);
    client.join().unwrap();
}

/// What the client saw, sent after each roundtrip.
#[derive(Debug, Clone, Copy)]
struct Report {
    output_scale: Option<i32>,
    pointer: Option<(f64, f64)>,
}

#[derive(Default)]
struct Client {
    configured: bool,
    report: Option<Report>,
}

impl Client {
    fn report(&mut self) -> &mut Report {
        self.report.get_or_insert(Report {
            output_scale: None,
            pointer: None,
        })
    }
}

fn run_client(socket: UnixStream, reports: &mpsc::Sender<Report>, go: &mpsc::Receiver<()>) {
    let connection = Connection::from_socket(socket).unwrap();
    let (globals, mut queue) = registry_queue_init::<Client>(&connection).unwrap();
    let qh = queue.handle();
    let compositor: WlCompositor = globals.bind(&qh, 4..=5, ()).unwrap();
    let shm: WlShm = globals.bind(&qh, 1..=1, ()).unwrap();
    let wm_base: XdgWmBase = globals.bind(&qh, 1..=6, ()).unwrap();
    let seat: WlSeat = globals.bind(&qh, 1..=7, ()).unwrap();
    let _output: WlOutput = globals.bind(&qh, 2..=4, ()).unwrap();
    let _pointer = seat.get_pointer(&qh, ());
    let mut client = Client::default();

    let surface = compositor.create_surface(&qh, ());
    let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
    let _toplevel = xdg_surface.get_toplevel(&qh, ());
    surface.commit();
    while !client.configured {
        queue.blocking_dispatch(&mut client).unwrap();
    }

    let (width, height) = (2 * WIDTH, 2 * HEIGHT);
    let stride = width * 4;
    let len = (stride * height) as usize;
    let fd = memfd(len);
    // XRGB8888 is B, G, R, X in memory order
    let red: Vec<u8> = [0, 0, 255, 255].repeat(len / 4);
    std::fs::File::from(fd.try_clone().unwrap())
        .write_all_at(&red, 0)
        .unwrap();
    let pool = shm.create_pool(fd.as_fd(), len as i32, &qh, ());
    let buffer = pool.create_buffer(0, width, height, stride, Format::Xrgb8888, &qh, ());
    surface.set_buffer_scale(2);
    surface.attach(Some(&buffer), 0, 0);
    surface.damage(0, 0, WIDTH, HEIGHT);
    surface.commit();

    queue.roundtrip(&mut client).unwrap();
    queue.roundtrip(&mut client).unwrap();
    reports.send(*client.report()).unwrap();
    while go.recv().is_ok() {
        queue.roundtrip(&mut client).unwrap();
        reports.send(*client.report()).unwrap();
    }
}

fn memfd(len: usize) -> OwnedFd {
    // SAFETY: memfd_create returns a new file descriptor or -1
    let fd = unsafe { libc::memfd_create(c"scale-test".as_ptr(), libc::MFD_CLOEXEC) };
    assert!(fd >= 0);
    // SAFETY: fd is a new descriptor owned by nobody else
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    std::fs::File::from(fd.try_clone().unwrap())
        .set_len(len as u64)
        .unwrap();
    fd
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
        client: &mut Self,
        xdg_surface: &XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            client.configured = true;
        }
    }
}

impl Dispatch<WlOutput, ()> for Client {
    fn event(
        client: &mut Self,
        _: &WlOutput,
        event: wayland_client::protocol::wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_client::protocol::wl_output::Event::Scale { factor } = event {
            client.report().output_scale = Some(factor);
        }
    }
}

impl Dispatch<WlSurface, ()> for Client {
    fn event(
        _: &mut Self,
        _: &WlSurface,
        _: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlPointer, ()> for Client {
    fn event(
        client: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            }
            | wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => client.report().pointer = Some((surface_x, surface_y)),
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for Client {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: wayland_client::protocol::wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Client: ignore WlCompositor);
delegate_noop!(Client: ignore WlShm);
delegate_noop!(Client: ignore WlShmPool);
delegate_noop!(Client: ignore WlBuffer);
delegate_noop!(Client: ignore XdgToplevel);
