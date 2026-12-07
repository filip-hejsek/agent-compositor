//! A test harness: a [`Tessera`] and `wayland-client` clients connected to it over
//! socketpairs, all on the test's thread.
//!
//! The test drives both sides in lockstep. [`Harness::roundtrip`] runs the compositor
//! until it has handled everything a client sent, and the client has received
//! everything the compositor sent back, so the test can assert on either side next.
//! Clients record every event they get ([`Received`]) and answer pings and
//! configures on their own.

// Each test crate uses a different part of the harness, and its items are `pub` so
// they can be used from the test files.
#![allow(dead_code, unreachable_pub)]

use std::{
    borrow::BorrowMut,
    io::ErrorKind,
    ops::RangeInclusive,
    os::{
        fd::{AsFd, FromRawFd, OwnedFd},
        unix::{fs::FileExt, net::UnixStream},
    },
    time::{Duration, Instant},
};

use agent_compositor::{
    Commit, Config, Event, Tessera, WindowId,
    agent::{Agent, ImageLimits},
};
use smithay::reexports::{calloop::EventLoop, wayland_server::Display};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::WaylandError,
    delegate_noop, event_created_child,
    protocol::{
        wl_buffer::WlBuffer,
        wl_callback::{self, WlCallback},
        wl_compositor::WlCompositor,
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::WlDataDeviceManager,
        wl_data_offer::WlDataOffer,
        wl_data_source::WlDataSource,
        wl_keyboard::WlKeyboard,
        wl_output::WlOutput,
        wl_pointer::WlPointer,
        wl_region::WlRegion,
        wl_registry::{self, WlRegistry},
        wl_seat::WlSeat,
        wl_shm::{Format, WlShm},
        wl_shm_pool::WlShmPool,
        wl_subcompositor::WlSubcompositor,
        wl_subsurface::WlSubsurface,
        wl_surface::WlSurface,
        wl_touch::WlTouch,
    },
};
use wayland_protocols::{
    wp::cursor_shape::v1::client::{
        wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
        wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
    },
    wp::pointer_gestures::zv1::client::{
        zwp_pointer_gesture_hold_v1::ZwpPointerGestureHoldV1,
        zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1,
        zwp_pointer_gesture_swipe_v1::ZwpPointerGestureSwipeV1,
        zwp_pointer_gestures_v1::ZwpPointerGesturesV1,
    },
    wp::presentation_time::client::{
        wp_presentation::WpPresentation, wp_presentation_feedback::WpPresentationFeedback,
    },
    wp::primary_selection::zv1::client::{
        zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1,
        zwp_primary_selection_device_v1::{self, ZwpPrimarySelectionDeviceV1},
        zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1,
        zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1,
    },
    wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1,
    wp::text_input::zv3::client::{
        zwp_text_input_manager_v3::ZwpTextInputManagerV3, zwp_text_input_v3::ZwpTextInputV3,
    },
    wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
    xdg::decoration::zv1::client::{
        zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
        zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
    },
    xdg::dialog::v1::client::{xdg_dialog_v1::XdgDialogV1, xdg_wm_dialog_v1::XdgWmDialogV1},
    xdg::foreign::{
        zv1::client::{
            zxdg_exported_v1::ZxdgExportedV1, zxdg_exporter_v1::ZxdgExporterV1,
            zxdg_imported_v1::ZxdgImportedV1, zxdg_importer_v1::ZxdgImporterV1,
        },
        zv2::client::{
            zxdg_exported_v2::ZxdgExportedV2, zxdg_exporter_v2::ZxdgExporterV2,
            zxdg_imported_v2::ZxdgImportedV2, zxdg_importer_v2::ZxdgImporterV2,
        },
    },
    xdg::shell::client::{
        xdg_popup::XdgPopup,
        xdg_positioner::XdgPositioner,
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::XdgToplevel,
        xdg_wm_base::{self, XdgWmBase},
    },
};
use wayland_protocols_misc::server_decoration::client::{
    org_kde_kwin_server_decoration::OrgKdeKwinServerDecoration,
    org_kde_kwin_server_decoration_manager::OrgKdeKwinServerDecorationManager,
};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2, zwp_input_method_v2::ZwpInputMethodV2,
};

/// How long any wait may take before the test fails.
const TIMEOUT: Duration = Duration::from_secs(10);

/// The compositor under test, with the events it reported. `S` is the event loop's
/// data: the compositor, or the agent layer that owns it.
pub struct Harness<S = Tessera> {
    pub state: S,
    event_loop: EventLoop<'static, S>,
    events: Vec<Event>,
}

impl Harness {
    pub fn new() -> Self {
        Self::with_config(Config::default())
    }

    pub fn with_config(config: Config) -> Self {
        Harness::build(config, |tessera| tessera)
    }
}

impl Harness<Agent> {
    /// A harness for testing the agent layer.
    pub fn agent(config: Config, image_limits: ImageLimits) -> Self {
        Harness::build(config, |tessera| Agent::new(tessera, image_limits))
    }
}

impl<S: BorrowMut<Tessera> + 'static> Harness<S> {
    fn build(config: Config, wrap: impl FnOnce(Tessera) -> S) -> Self {
        let mut event_loop = EventLoop::try_new().unwrap();
        let display = Display::new().unwrap();
        let tessera = Tessera::new(&mut event_loop, display, config);
        Self {
            state: wrap(tessera),
            event_loop,
            events: Vec::new(),
        }
    }

    /// The compositor.
    pub fn tessera(&mut self) -> &mut Tessera {
        self.state.borrow_mut()
    }

    /// Connects a new client and waits until it knows the globals.
    pub fn connect(&mut self) -> TestClient {
        let (server_end, client_end) = UnixStream::pair().unwrap();
        self.tessera().insert_client(server_end).unwrap();
        let mut client = TestClient::new(client_end);
        self.roundtrip(&mut client);
        client
    }

    /// Runs one iteration of the compositor's event loop, waiting at most a
    /// millisecond for something to happen, then flushes clients and collects the
    /// compositor's events.
    pub fn dispatch(&mut self) {
        self.event_loop
            .dispatch(Some(Duration::from_millis(1)), &mut self.state)
            .unwrap();
        self.tessera().refresh();
        let events = self.tessera().take_events();
        self.events.extend(events);
    }

    /// Runs the compositor until `done` returns true, failing the test after
    /// [`TIMEOUT`].
    pub fn wait_for(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out");
            self.dispatch();
        }
    }

    /// Runs the compositor and `client` until `done` returns true, failing the test
    /// after [`TIMEOUT`]. The client sends its requests and dispatches the events it
    /// receives on each iteration.
    pub fn wait_for_client(
        &mut self,
        client: &mut TestClient,
        mut done: impl FnMut(&mut Self, &mut TestClient) -> bool,
    ) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            client.flush();
            self.dispatch();
            client.dispatch();
            if done(self, client) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out");
        }
    }

    /// Runs the compositor and `client` until the compositor has handled all
    /// requests the client sent so far, and the client has dispatched all events
    /// sent in reply.
    pub fn roundtrip(&mut self, client: &mut TestClient) {
        client.state.syncs_sent += 1;
        let sync = client.state.syncs_sent;
        client.connection.display().sync(&client.qh, Sync(sync));
        self.wait_for_client(client, |_, client| client.state.syncs_done >= sync);
    }

    /// Takes the events the compositor reported so far, oldest first.
    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// Takes the commits the compositor reported so far ([`Event::Committed`]),
    /// oldest first, and leaves the other events.
    pub fn take_commits(&mut self) -> Vec<Commit> {
        let (commits, others) = (std::mem::take(&mut self.events).into_iter())
            .partition::<Vec<_>, _>(|event| matches!(event, Event::Committed(_)));
        self.events = others;
        (commits.into_iter())
            .map(|event| match event {
                Event::Committed(commit) => commit,
                _ => unreachable!(),
            })
            .collect()
    }

    /// Creates a toplevel window in `client`, commits it without a buffer and waits
    /// until the compositor announced it and the client acknowledged its configure.
    /// Takes the window's [`Event::WindowCreated`] from the compositor's events: the
    /// first one not taken yet, so take other windows' first.
    pub fn create_window(&mut self, client: &mut TestClient) -> TestWindow {
        let (compositor, wm_base) = (client.compositor(), client.wm_base());
        let qh = &client.qh;
        let surface = compositor.create_surface(qh, ());
        let xdg_surface = wm_base.get_xdg_surface(&surface, qh, ());
        let toplevel = xdg_surface.get_toplevel(qh, ());
        surface.commit();
        let mut id = None;
        self.wait_for_client(client, |harness, _| {
            let created =
                (harness.events.iter()).position(|event| matches!(event, Event::WindowCreated(_)));
            if let Some(index) = created {
                let Event::WindowCreated(created) = harness.events.remove(index) else {
                    unreachable!()
                };
                id = Some(created);
            }
            id.is_some()
        });
        self.roundtrip(client);
        TestWindow {
            id: id.unwrap(),
            surface,
            xdg_surface,
            toplevel,
        }
    }
}

/// A toplevel window made by [`Harness::create_window`].
pub struct TestWindow {
    pub id: WindowId,
    pub surface: WlSurface,
    pub xdg_surface: XdgSurface,
    pub toplevel: XdgToplevel,
}

/// A `wayland-client` connection to the compositor under test.
pub struct TestClient {
    pub connection: Connection,
    pub queue: EventQueue<ClientState>,
    pub qh: QueueHandle<ClientState>,
    pub registry: WlRegistry,
    pub state: ClientState,
}

impl TestClient {
    /// A client on `stream`, which has asked for the globals but not received them.
    pub fn new(stream: UnixStream) -> Self {
        let connection = Connection::from_socket(stream).unwrap();
        let queue = connection.new_event_queue();
        let qh = queue.handle();
        let registry = connection.display().get_registry(&qh, ());
        TestClient {
            connection,
            queue,
            qh,
            registry,
            state: ClientState::default(),
        }
    }

    /// Waits until the compositor has handled all requests sent so far, and
    /// dispatches the events it sent in reply: for a compositor in another process,
    /// rather than [`Harness::roundtrip`].
    pub fn blocking_roundtrip(&mut self) {
        if let Err(e) = self.queue.roundtrip(&mut self.state) {
            self.fail(e);
        }
    }

    /// Waits for events from a compositor in another process and dispatches them.
    pub fn blocking_dispatch(&mut self) {
        if let Err(e) = self.queue.blocking_dispatch(&mut self.state) {
            self.fail(e);
        }
    }

    /// Binds a global of interface `I`, at the highest version in `versions` the
    /// compositor supports. Each call binds a new instance.
    pub fn bind<I>(&self, versions: RangeInclusive<u32>) -> I
    where
        I: Proxy + 'static,
        ClientState: Dispatch<I, ()>,
    {
        let interface = I::interface().name;
        let global = (self.state.globals.iter())
            .find(|global| global.interface == interface)
            .unwrap_or_else(|| panic!("no {interface} global"));
        let version = global.version.min(*versions.end());
        assert!(
            version >= *versions.start(),
            "{interface} is at version {}, below {}",
            global.version,
            versions.start()
        );
        self.registry.bind(global.name, version, &self.qh, ())
    }

    /// The `wl_compositor`, bound on first use.
    pub fn compositor(&mut self) -> WlCompositor {
        if self.state.compositor.is_none() {
            self.state.compositor = Some(self.bind(1..=6));
        }
        self.state.compositor.clone().unwrap()
    }

    /// The `xdg_wm_base`, bound on first use.
    pub fn wm_base(&mut self) -> XdgWmBase {
        if self.state.wm_base.is_none() {
            self.state.wm_base = Some(self.bind(1..=6));
        }
        self.state.wm_base.clone().unwrap()
    }

    /// Binds a `wl_seat`, at version 9 if the compositor supports it.
    pub fn seat(&self) -> WlSeat {
        self.bind(1..=9)
    }

    /// Creates a `width`×`height` XRGB8888 buffer filled with `color` (0xRRGGBB).
    pub fn solid_buffer(&mut self, width: i32, height: i32, color: u32) -> WlBuffer {
        if self.state.shm.is_none() {
            self.state.shm = Some(self.bind(1..=1));
        }
        let stride = width * 4;
        let len = (stride * height) as usize;
        let fd = memfd(len);
        let pixels = color.to_le_bytes().repeat(len / 4);
        std::fs::File::from(fd.try_clone().unwrap())
            .write_all_at(&pixels, 0)
            .unwrap();
        let shm = self.state.shm.as_ref().unwrap();
        let pool = shm.create_pool(fd.as_fd(), len as i32, &self.qh, ());
        let buffer = pool.create_buffer(0, width, height, stride, Format::Xrgb8888, &self.qh, ());
        pool.destroy();
        buffer
    }

    /// Takes the events received so far, oldest first.
    pub fn take_received(&mut self) -> Vec<Received> {
        std::mem::take(&mut self.state.received)
    }

    /// Sends the requests made so far.
    fn flush(&self) {
        match self.connection.flush() {
            Ok(()) => {}
            Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
            Err(e) => self.fail(e),
        }
    }

    /// Reads the events that arrived, without waiting, and dispatches them.
    fn dispatch(&mut self) {
        if let Some(guard) = self.queue.prepare_read() {
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => self.fail(e),
            }
        }
        if let Err(e) = self.queue.dispatch_pending(&mut self.state) {
            self.fail(e);
        }
    }

    fn fail(&self, error: impl std::fmt::Display) -> ! {
        match self.connection.protocol_error() {
            Some(protocol_error) => panic!("protocol error: {protocol_error}"),
            None => panic!("client connection failed: {error}"),
        }
    }
}

/// A global the compositor advertised.
#[derive(Debug, Clone)]
pub struct Global {
    pub name: u32,
    pub interface: String,
    pub version: u32,
}

/// What a [`TestClient`] knows and received.
pub struct ClientState {
    pub globals: Vec<Global>,
    /// Every event received on the objects the harness knows, oldest first.
    pub received: Vec<Received>,
    /// Whether to acknowledge `xdg_surface.configure` at once (the default).
    pub ack_configures: bool,
    compositor: Option<WlCompositor>,
    wm_base: Option<XdgWmBase>,
    shm: Option<WlShm>,
    syncs_sent: u64,
    syncs_done: u64,
}

impl Default for ClientState {
    fn default() -> Self {
        Self {
            globals: Vec::new(),
            received: Vec::new(),
            ack_configures: true,
            compositor: None,
            wm_base: None,
            shm: None,
            syncs_sent: 0,
            syncs_done: 0,
        }
    }
}

impl ClientState {
    /// Answers what needs an answer.
    fn respond(&self, received: &Received) {
        match received {
            Received::WmBase(wm_base, xdg_wm_base::Event::Ping { serial }) => {
                wm_base.pong(*serial);
            }
            Received::XdgSurface(xdg_surface, xdg_surface::Event::Configure { serial })
                if self.ack_configures =>
            {
                xdg_surface.ack_configure(*serial);
            }
            _ => {}
        }
    }
}

/// Defines [`Received`] and records events of each listed interface in it.
macro_rules! record_events {
    ($(
        $(#[$doc:meta])*
        $variant:ident($interface:ty) $([$($opcode:path => $child:ty),* $(,)?])?;
    )*) => {
        /// An event a [`TestClient`] received, with the object it was sent to.
        #[derive(Debug)]
        pub enum Received {
            $(
                $(#[$doc])*
                $variant($interface, <$interface as Proxy>::Event),
            )*
        }

        $(
            impl Dispatch<$interface, ()> for ClientState {
                fn event(
                    state: &mut Self,
                    proxy: &$interface,
                    event: <$interface as Proxy>::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                    let received = Received::$variant(proxy.clone(), event);
                    state.respond(&received);
                    state.received.push(received);
                }

                $(event_created_child!(ClientState, $interface, [
                    $($opcode => ($child, ())),*
                ]);)?
            }
        )*
    };
}

record_events! {
    Surface(WlSurface);
    /// Frame callbacks; the harness's own syncs aren't recorded.
    Callback(WlCallback);
    Buffer(WlBuffer);
    Output(WlOutput);
    Seat(WlSeat);
    Pointer(WlPointer);
    Keyboard(WlKeyboard);
    Touch(WlTouch);
    GestureSwipe(ZwpPointerGestureSwipeV1);
    GesturePinch(ZwpPointerGesturePinchV1);
    GestureHold(ZwpPointerGestureHoldV1);
    DataDevice(WlDataDevice) [wl_data_device::EVT_DATA_OFFER_OPCODE => WlDataOffer];
    DataOffer(WlDataOffer);
    DataSource(WlDataSource);
    PrimaryDevice(ZwpPrimarySelectionDeviceV1) [
        zwp_primary_selection_device_v1::EVT_DATA_OFFER_OPCODE => ZwpPrimarySelectionOfferV1,
    ];
    PrimaryOffer(ZwpPrimarySelectionOfferV1);
    PrimarySource(ZwpPrimarySelectionSourceV1);
    Presentation(WpPresentation);
    PresentationFeedback(WpPresentationFeedback);
    WmBase(XdgWmBase);
    XdgSurface(XdgSurface);
    Toplevel(XdgToplevel);
    Popup(XdgPopup);
    ExportedV1(ZxdgExportedV1);
    ExportedV2(ZxdgExportedV2);
    ImportedV1(ZxdgImportedV1);
    ImportedV2(ZxdgImportedV2);
    Decoration(ZxdgToplevelDecorationV1);
    KdeDecorationManager(OrgKdeKwinServerDecorationManager);
    KdeDecoration(OrgKdeKwinServerDecoration);
    TextInput(ZwpTextInputV3);
    InputMethod(ZwpInputMethodV2);
}

// Interfaces without events
delegate_noop!(ClientState: WlCompositor);
delegate_noop!(ClientState: WlRegion);
delegate_noop!(ClientState: WlShmPool);
delegate_noop!(ClientState: WlSubcompositor);
delegate_noop!(ClientState: WlSubsurface);
delegate_noop!(ClientState: WlDataDeviceManager);
delegate_noop!(ClientState: ZwpPrimarySelectionDeviceManagerV1);
delegate_noop!(ClientState: XdgPositioner);
delegate_noop!(ClientState: ZxdgExporterV1);
delegate_noop!(ClientState: ZxdgExporterV2);
delegate_noop!(ClientState: ZxdgImporterV1);
delegate_noop!(ClientState: ZxdgImporterV2);
delegate_noop!(ClientState: XdgWmDialogV1);
delegate_noop!(ClientState: XdgDialogV1);
delegate_noop!(ClientState: WpCursorShapeManagerV1);
delegate_noop!(ClientState: ZwpPointerGesturesV1);
delegate_noop!(ClientState: WpCursorShapeDeviceV1);
delegate_noop!(ClientState: ZxdgDecorationManagerV1);
delegate_noop!(ClientState: WpViewporter);
delegate_noop!(ClientState: WpViewport);
delegate_noop!(ClientState: WpSinglePixelBufferManagerV1);
delegate_noop!(ClientState: ZwpTextInputManagerV3);
delegate_noop!(ClientState: ZwpInputMethodManagerV2);
// Only lists formats, which the harness doesn't check
delegate_noop!(ClientState: ignore WlShm);

impl Dispatch<WlRegistry, ()> for ClientState {
    fn event(
        state: &mut Self,
        _: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => state.globals.push(Global {
                name,
                interface,
                version,
            }),
            wl_registry::Event::GlobalRemove { name } => {
                state.globals.retain(|global| global.name != name);
            }
            _ => {}
        }
    }
}

/// The user data of a [`Harness::roundtrip`]'s `wl_display.sync` callback.
struct Sync(u64);

impl Dispatch<WlCallback, Sync> for ClientState {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        sync: &Sync,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.syncs_done = state.syncs_done.max(sync.0);
        }
    }
}

/// An anonymous file of `len` bytes, for shared memory buffers.
fn memfd(len: usize) -> OwnedFd {
    // SAFETY: memfd_create returns a new file descriptor or -1
    let fd = unsafe { libc::memfd_create(c"test-buffer".as_ptr(), libc::MFD_CLOEXEC) };
    assert!(fd >= 0);
    // SAFETY: fd is a new descriptor owned by nobody else
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    std::fs::File::from(fd.try_clone().unwrap())
        .set_len(len as u64)
        .unwrap();
    fd
}
