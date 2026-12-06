use std::{
    borrow::BorrowMut,
    collections::HashMap,
    ffi::OsString,
    fmt,
    process::{Command, ExitStatus},
    time::{Duration, Instant},
};

use smithay::{
    backend::renderer::pixman::PixmanRenderer,
    desktop::{
        PopupManager, Window, find_popup_root_surface, space::SpaceElement,
        utils::OutputPresentationFeedback,
    },
    input::{Seat, SeatState, pointer::CursorImageStatus},
    output::Output,
    reexports::{
        calloop::{
            EventLoop, Interest, LoopSignal, Mode, PostAction, channel,
            generic::Generic,
            timer::{TimeoutAction, Timer},
        },
        wayland_protocols::wp::{
            presentation_time::server::wp_presentation_feedback,
            text_input::zv3::server::zwp_text_input_v3::{ContentHint, ContentPurpose},
        },
        wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration_manager::Mode as KdeDecorationMode,
        wayland_server::{Display, DisplayHandle, protocol::wl_surface::WlSurface},
    },
    utils::{Clock, Logical, Monotonic, Physical, Point, Size},
    wayland::{
        compositor::{CompositorState, get_parent, with_states},
        cursor_shape::CursorShapeManagerState,
        input_method::InputMethodManagerState,
        output::OutputManagerState,
        presentation::{PresentationState, Refresh},
        selection::{data_device::DataDeviceState, primary_selection::PrimarySelectionState},
        shell::kde::decoration::KdeDecorationState,
        shell::xdg::{
            XdgShellState, XdgToplevelSurfaceData,
            decoration::XdgDecorationState,
            dialog::{ToplevelDialogHint, XdgDialogState},
        },
        shm::ShmState,
        single_pixel_buffer::SinglePixelBufferState,
        socket::ListeningSocketSource,
        text_input::{TextInputManagerState, TextInputSeat},
        viewporter::ViewporterState,
        xdg_activation::XdgActivationState,
    },
};

use crate::{ClientId, Commit, Config, Frame, FrameClock};

/// Identifies a toplevel window. IDs are never reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowId(pub u64);

impl fmt::Display for WindowId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Something that happened in the compositor, for the driver to report.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A window made its first commit, so its initial title and app ID are known.
    WindowCreated(WindowId),
    /// The title of a window changed after it was created.
    WindowTitleChanged(WindowId),
    /// A window was destroyed (closed by the client, or the client quit).
    WindowDestroyed(WindowId),
    /// An app started with [`Tessera::spawn`] exited.
    AppExited { pid: u32, status: ExitStatus },
    /// A surface's commit was applied. Only reported once turned on with
    /// [`Tessera::report_commits`].
    Committed(Commit),
    /// A window recorded with [`Tessera::record_window`] changed. Comes after the
    /// commits that changed it, or after the other events of the client requests
    /// that changed it without a commit.
    Frame(Frame),
    /// An app opened a file dialog through the portal ([`Tessera::file_dialog`]).
    FileDialogOpened(crate::FileDialogId),
    /// The app closed a file dialog before it was answered.
    FileDialogClosed(crate::FileDialogId),
}

/// How often a window has drawn, counting commits on all its surfaces: the toplevel,
/// its subsurfaces and its popups.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Commits {
    /// Commits since the window was created.
    pub count: u64,
    /// When the last commit happened, if there was one.
    pub last: Option<Instant>,
}

/// A snapshot of a window's properties.
#[derive(Debug, Clone)]
pub struct WindowInfo {
    pub id: WindowId,
    pub title: Option<String>,
    pub app_id: Option<String>,
    /// The client (Wayland connection) that owns the window.
    pub client: Option<ClientId>,
    /// Process ID of the client that owns the window.
    pub pid: Option<u32>,
    /// The size a screenshot would have now, in pixels at the output's scale
    /// ([`Tessera::screenshot_size`]), or `None` if the window has no content yet.
    pub size: Option<Size<i32, Physical>>,
    /// The window this one is a dialog of, if it set one.
    pub parent: Option<WindowId>,
    /// Whether the window is a modal dialog (`xdg_dialog_v1.set_modal`): the app
    /// expects it closed before its parent is used again. Only apps that use
    /// `xdg-dialog` say so, such as GTK 4.
    pub modal: bool,
    /// Whether a popup, such as a menu, is open in the window.
    pub has_popups: bool,
}

pub struct Tessera {
    pub socket_name: OsString,
    pub display_handle: DisplayHandle,

    /// All toplevel windows, in creation order. Each one is laid out on its own.
    pub windows: Vec<Window>,
    /// The single virtual output every window is shown on.
    pub output: Output,
    pub loop_signal: LoopSignal,

    /// The manual clock's time, or `None` if the clock is the system's.
    manual_clock: Option<Duration>,
    /// How often the frame timer fires, if there is one.
    frame_interval: Option<Duration>,
    /// How many times frame callbacks were sent, for presentation feedback.
    frames_sent: u64,
    next_window_id: u64,
    pub(crate) next_client_id: u64,
    pub(crate) events: Vec<Event>,
    /// Whether commits are reported as [`Event::Committed`].
    pub(crate) report_commits: bool,
    /// Created on first use, since it is only needed for screenshots.
    pub(crate) renderer: Option<PixmanRenderer>,
    /// The window the pointer is in, and where, relative to the window geometry.
    pub(crate) pointer_location: Option<(WindowId, Point<f64, Logical>)>,
    /// The mouse buttons that are pressed, in the order they went down.
    pub(crate) pressed_buttons: Vec<crate::MouseButton>,
    pub(crate) touch_points: crate::touch::TouchPoints,
    /// The windows being recorded.
    pub(crate) recorders: HashMap<WindowId, crate::record::Recorder>,
    /// Commits of each window, for waiting until it has redrawn.
    pub(crate) commits: HashMap<WindowId, Commits>,
    /// Apps started with [`Tessera::spawn`].
    pub(crate) apps: crate::apps::Apps,
    pub(crate) clipboard: crate::clipboard::Clipboard,
    /// The cursor the client under the pointer asked for.
    pub(crate) cursor: CursorImageStatus,
    /// The content type of the active text input, as it was enabled.
    pub(crate) text_input_content: Option<(ContentHint, ContentPurpose)>,
    /// Decoration modes of surfaces that use a decoration protocol, or had one set.
    pub(crate) decorations: crate::decorations::Decorations,
    /// Toplevels exported with `xdg-foreign`.
    pub(crate) foreign: crate::foreign::Foreign,
    /// The desktop portal on the session bus, if there is one. Before the bus, so
    /// that it stops first.
    portal: Option<crate::portal::Portal>,
    /// File dialogs opened through the portal.
    pub(crate) file_dialogs: crate::portal::FileDialogs,
    /// The started apps' D-Bus session bus, if [`Config::session_bus`] is set and it
    /// could be started.
    session_bus: Option<crate::bus::SessionBus>,

    // Smithay State
    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub shm_state: ShmState,
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<Tessera>,
    pub data_device_state: DataDeviceState,
    pub primary_selection_state: PrimarySelectionState,
    pub activation_state: XdgActivationState,
    pub presentation_state: PresentationState,
    /// Only with [`Config::server_side_decorations`].
    pub kde_decoration_state: Option<KdeDecorationState>,
    pub popups: PopupManager,

    pub seat: Seat<Self>,
}

impl Tessera {
    /// Creates the compositor, with its listening socket, and adds its event sources
    /// to `event_loop`. The loop's data is the compositor, or something that owns it,
    /// such as the agent layer's [`Agent`](crate::agent::Agent).
    pub fn new<D: BorrowMut<Self> + 'static>(
        event_loop: &mut EventLoop<'_, D>,
        display: Display<Self>,
        config: Config,
    ) -> Self {
        let dh = display.handle();

        // Here we initialize implementations of some wayland protocols
        // Some of them require us to implement traits on the Tessera state,
        // you can find those implementations in the `crate::handlers` module

        // Initialize protocols needed for displaying windows
        let compositor_state = CompositorState::new::<Self>(&dh);
        let xdg_shell_state = XdgShellState::new::<Self>(&dh);
        let shm_state = ShmState::new::<Self>(&dh, vec![]);
        let popups = PopupManager::default();

        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&dh);

        // Data device is responsible for clipboard and drag-and-drop
        let data_device_state = DataDeviceState::new::<Self>(&dh);
        // The primary selection: select text to copy it, middle click to paste
        let primary_selection_state = PrimarySelectionState::new::<Self>(&dh);

        // Started apps get activation tokens, to tell which windows are theirs
        let activation_state = XdgActivationState::new::<Self>(&dh);

        // Clients can learn when their frames were shown, on the compositor's clock
        let presentation_state = PresentationState::new::<Self>(&dh, libc::CLOCK_MONOTONIC as u32);

        // Clients can make their windows dialogs of other clients' windows, as portal
        // dialogs do
        crate::foreign::init(&dh);
        // Surfaces can crop and scale their buffers, and use single-color buffers
        ViewporterState::new::<Self>(&dh);
        SinglePixelBufferState::new::<Self>(&dh);
        // Clients can name their cursors ("text", "pointer", ...) instead of drawing them
        CursorShapeManagerState::new::<Self>(&dh);
        // Clients can say which of their windows are modal dialogs
        XdgDialogState::new::<Self>(&dh);

        // Apps leave out their title bars if asked to; nothing draws them instead
        let kde_decoration_state = config.server_side_decorations.then(|| {
            XdgDecorationState::new::<Self>(&dh);
            KdeDecorationState::new::<Self>(&dh, KdeDecorationMode::Server)
        });

        // One seat, with the devices plugged in at the start
        let mut seat_state = SeatState::new();
        let mut seat: Seat<Self> = seat_state.new_wl_seat(&dh, "seat0");
        for &device in config.devices {
            crate::devices::plug(&mut seat, device);
        }

        // Apps can take text from an input method: Tessera, or a client such as fcitx5
        TextInputManagerState::new::<Self>(&dh);
        InputMethodManagerState::new::<Self, _>(&dh, |_| true);
        seat.text_input().set_compositor_input_method(true);

        let output = crate::output::create_virtual_output(
            &dh,
            "virtual-1",
            config.pixel_size(),
            config.scale,
        );

        // Setup a wayland socket that will be used to accept clients
        let socket_name = Self::init_wayland_listener(display, event_loop);

        // Get the loop signal, used to stop the event loop
        let loop_signal = event_loop.get_signal();

        // Tell clients when to draw, as if the output were refreshing on its own
        let (manual_clock, frame_interval) = match config.frame_clock {
            FrameClock::Timer => {
                let refresh = output.current_mode().map_or(60_000, |mode| mode.refresh);
                let frame_interval = Duration::from_secs_f64(1000.0 / refresh as f64);
                event_loop
                    .handle()
                    .insert_source(Timer::immediate(), move |_, _, state: &mut D| {
                        state.borrow_mut().send_frames();
                        TimeoutAction::ToDuration(frame_interval)
                    })
                    .expect("Failed to init the frame timer.");
                (None, Some(frame_interval))
            }
            FrameClock::Manual => (Some(Duration::ZERO), None),
        };

        // Threads waiting for started apps report their exits here
        let (exit_sender, exit_channel) = channel::channel();
        event_loop
            .handle()
            .insert_source(exit_channel, |event, _, state: &mut D| {
                if let channel::Event::Msg((pid, status)) = event {
                    state.borrow_mut().app_exited(pid, status);
                }
            })
            .expect("Failed to init the exit channel.");

        let session_bus = config
            .session_bus
            .then(|| {
                let runtime_dir =
                    std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, Into::into);
                let mut name = socket_name.clone();
                name.push(".bus");
                let mut bus = crate::bus::SessionBus::start(runtime_dir.join(name))
                    .inspect_err(|err| tracing::warn!("no D-Bus session bus for apps: {err}"))
                    .ok()?;
                crate::accessibility::start_bus_launcher(&mut bus);
                Some(bus)
            })
            .flatten();
        let portal = session_bus.as_ref().and_then(|bus| {
            let (sender, channel) = channel::channel();
            event_loop
                .handle()
                .insert_source(channel, |event, _, state: &mut D| {
                    if let channel::Event::Msg(message) = event {
                        state.borrow_mut().portal_message(message);
                    }
                })
                .expect("Failed to init the portal channel.");
            crate::portal::Portal::start(bus.address(), sender)
                .inspect_err(|err| tracing::warn!("no file chooser portal: {err}"))
                .ok()
        });

        Self {
            display_handle: dh,

            windows: Vec::new(),
            output,
            loop_signal,
            socket_name,
            manual_clock,
            frame_interval,
            frames_sent: 0,
            next_window_id: 1,
            next_client_id: 1,
            events: Vec::new(),
            report_commits: false,
            renderer: None,
            pointer_location: None,
            pressed_buttons: Vec::new(),
            touch_points: Default::default(),
            recorders: HashMap::new(),
            commits: HashMap::new(),
            apps: crate::apps::Apps::new(exit_sender),
            clipboard: Default::default(),
            cursor: CursorImageStatus::default_named(),
            foreign: Default::default(),
            decorations: Default::default(),
            text_input_content: None,
            portal,
            file_dialogs: Default::default(),
            session_bus,

            compositor_state,
            xdg_shell_state,
            shm_state,
            output_manager_state,
            seat_state,
            data_device_state,
            primary_selection_state,
            activation_state,
            presentation_state,
            kde_decoration_state,
            popups,
            seat,
        }
    }

    /// Housekeeping to run after every batch of events: tells new surfaces (including
    /// subsurfaces and popups) that they are on the output, and flushes clients.
    pub fn refresh(&mut self) {
        for window in &self.windows {
            window.output_enter(&self.output, window.bbox_with_popups());
        }
        self.popups.cleanup();
        let _ = self.display_handle.flush_clients();
    }

    /// Catches up with what a batch of client requests changed without a commit, such
    /// as destroying a subsurface or popup.
    fn requests_dispatched(&mut self) {
        // Windows cache their bounding box at commits, which a destroyed subsurface
        // may have extended
        for window in &self.windows {
            window.on_commit();
        }
        self.record_changes_without_commit();
    }

    /// Sends frame callbacks to all windows, at the clock's time, so clients know
    /// they can draw, and tells clients that asked for presentation feedback that
    /// what they committed since the previous frame was shown now. With
    /// [`FrameClock::Timer`], a timer does it at the output's refresh rate.
    pub fn send_frames(&mut self) {
        let time = self.now();
        self.frames_sent += 1;
        let output = &self.output;
        let mut presented = OutputPresentationFeedback::new(output);
        for window in &self.windows {
            window.take_presentation_feedback(
                &mut presented,
                |_, _| Some(output.clone()),
                |_, _| wp_presentation_feedback::Kind::empty(),
            );
            window.send_frame(output, time, Some(Duration::ZERO), |_, _| {
                Some(output.clone())
            });
        }
        // Frames come at a fixed rate only with the timer
        let refresh = self.frame_interval.map_or(Refresh::Unknown, Refresh::Fixed);
        presented.presented::<_, Monotonic>(
            time,
            refresh,
            self.frames_sent,
            wp_presentation_feedback::Kind::empty(),
        );
    }

    /// The compositor's clock: the system's monotonic clock (`CLOCK_MONOTONIC`), or with
    /// [`FrameClock::Manual`] the time since the start set with
    /// [`Tessera::advance_clock`]. Frame callbacks and input events carry this time,
    /// in milliseconds (or microseconds) and wrapped to 32 bits, as Wayland has it.
    pub fn now(&self) -> Duration {
        self.manual_clock
            .unwrap_or_else(|| Clock::<Monotonic>::new().now().into())
    }

    /// Moves the manual clock forward by `by`. Clients notice only at the next frame
    /// callbacks ([`Tessera::send_frames`]) or input event.
    ///
    /// # Panics
    ///
    /// If the clock is the system's ([`FrameClock::Timer`]).
    pub fn advance_clock(&mut self, by: Duration) {
        let clock =
            (self.manual_clock.as_mut()).expect("the clock isn't manual (FrameClock::Timer)");
        *clock += by;
    }

    /// The cursor that the client under the pointer asked for: a named one
    /// (`wp_cursor_shape_v1`, such as `text` over a text field or `pointer` over a
    /// link), an image it drew (`wl_pointer.set_cursor`, as GTK 3 does), or none. The
    /// default arrow (`CursorIcon::Default`) when the pointer is in no window, or in
    /// one whose client hasn't set a cursor since the pointer entered.
    pub fn cursor(&self) -> &CursorImageStatus {
        &self.cursor
    }

    /// Returns the events that happened since the last call, oldest first.
    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    pub(crate) fn push_event(&mut self, event: Event) {
        self.events.push(event);
    }

    /// A command for starting `program` as a client of this compositor, with
    /// [`Tessera::spawn`].
    ///
    /// With a session bus ([`Config::session_bus`]), it connects to that bus, and
    /// accessibility is turned on for toolkits that need to be asked (Chromium and
    /// Electron also need `--force-renderer-accessibility` for web content).
    pub fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = Command::new(program);
        command.env("WAYLAND_DISPLAY", &self.socket_name);
        if let Some(bus) = &self.session_bus {
            command
                .env("DBUS_SESSION_BUS_ADDRESS", bus.address())
                .env("ACCESSIBILITY_ENABLED", "1")
                .env("QT_LINUX_ACCESSIBILITY_ALWAYS_ON", "1")
                .env_remove("AT_SPI_BUS_ADDRESS")
                .env_remove("NO_AT_BRIDGE");
        }
        if self.portal.is_some() {
            // GTK 3 uses the portal's file chooser only when asked to
            command.env("GTK_USE_PORTAL", "1");
        }
        command
    }

    /// The address of the started apps' D-Bus session bus, if there is one
    /// ([`Config::session_bus`]).
    pub fn session_bus_address(&self) -> Option<&str> {
        self.session_bus.as_ref().map(|bus| bus.address())
    }

    /// The ID the next window will get. Windows created later have this ID or a
    /// higher one.
    pub(crate) fn next_window_id(&self) -> WindowId {
        WindowId(self.next_window_id)
    }

    /// Wraps a new toplevel and gives it the next window ID.
    pub(crate) fn add_window(&mut self, window: Window) {
        let id = WindowId(self.next_window_id);
        self.next_window_id += 1;
        window.user_data().insert_if_missing(|| id);
        self.windows.push(window);
    }

    /// How often a window has drawn so far, or `None` if there is no such window.
    ///
    /// Compare two snapshots to find out whether a window redrew in between, and
    /// [`Commits::last`] to find out how long it has been idle.
    pub fn commits(&self, id: WindowId) -> Option<Commits> {
        self.window(id)?;
        Some(self.commits.get(&id).copied().unwrap_or(Commits {
            count: 0,
            last: None,
        }))
    }

    /// Counts a commit on a surface for the window it belongs to, if any.
    pub(crate) fn count_commit(&mut self, surface: &WlSurface) {
        let Some(id) = self.window_of_surface(surface) else {
            return;
        };
        let commits = self.commits.entry(id).or_insert(Commits {
            count: 0,
            last: None,
        });
        commits.count += 1;
        commits.last = Some(Instant::now());
    }

    /// The window a surface belongs to: as its toplevel, or as a subsurface or
    /// (nested) popup of it.
    pub(crate) fn window_of_surface(&self, surface: &WlSurface) -> Option<WindowId> {
        let root = self.window_root_surface(surface);
        self.windows
            .iter()
            .find(|w| w.toplevel().unwrap().wl_surface() == &root)
            .map(window_id)
    }

    /// The toplevel surface a surface belongs to, through subsurfaces and (nested)
    /// popups. Returns the surface itself if it belongs to nothing.
    fn window_root_surface(&self, surface: &WlSurface) -> WlSurface {
        let root_of_subsurfaces = |surface: &WlSurface| {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            root
        };
        let root = root_of_subsurfaces(surface);
        // Popups aren't subsurfaces; their parent is another popup or the toplevel
        match self.popups.find_popup(&root) {
            Some(popup) => find_popup_root_surface(&popup)
                .map_or(root, |popup_root| root_of_subsurfaces(&popup_root)),
            None => root,
        }
    }

    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.windows.iter().find(|w| window_id(w) == id)
    }

    pub fn window_info(&self, id: WindowId) -> Option<WindowInfo> {
        let window = self.window(id)?;
        let surface = window.toplevel()?.wl_surface();
        let (title, app_id, modal) = with_states(surface, |states| {
            let data = states
                .data_map
                .get::<XdgToplevelSurfaceData>()?
                .lock()
                .unwrap();
            let modal = data.dialog_hint == ToplevelDialogHint::Modal;
            Some((data.title.clone(), data.app_id.clone(), modal))
        })
        .unwrap_or_default();
        let client = self.window_client(id);
        let pid = client.as_ref().and_then(|client| self.pid_of(client));
        let parent = window.toplevel()?.parent().and_then(|parent| {
            self.windows
                .iter()
                .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == &parent))
                .map(window_id)
        });
        let has_popups = PopupManager::popups_for_surface(surface).next().is_some();
        Some(WindowInfo {
            id,
            title,
            app_id,
            client: client.as_ref().and_then(crate::clients::client_id),
            pid,
            size: self.screenshot_size(id),
            parent,
            modal,
            has_popups,
        })
    }

    fn init_wayland_listener<D: BorrowMut<Self> + 'static>(
        display: Display<Tessera>,
        event_loop: &mut EventLoop<'_, D>,
    ) -> OsString {
        // Creates a new listening socket, automatically choosing the next available `wayland` socket name.
        let listening_socket = ListeningSocketSource::new_auto().unwrap();

        // Get the name of the listening socket.
        // Clients will connect to this socket.
        let socket_name = listening_socket.socket_name().to_os_string();

        let loop_handle = event_loop.handle();

        loop_handle
            .insert_source(listening_socket, move |client_stream, _, state: &mut D| {
                // Inside the callback, you should insert the client into the display.
                //
                // You may also associate some data with the client when inserting the client.
                if let Err(err) = state.borrow_mut().insert_client(client_stream) {
                    tracing::warn!("couldn't add a client: {err}");
                }
            })
            .expect("Failed to init the wayland event source.");

        // You also need to add the display itself to the event loop, so that client events will be processed by wayland-server.
        loop_handle
            .insert_source(
                Generic::new(display, Interest::READ, Mode::Level),
                |_, display, state: &mut D| {
                    // Safety: we don't drop the display
                    unsafe {
                        display
                            .get_mut()
                            .dispatch_clients(state.borrow_mut())
                            .unwrap();
                    }
                    state.borrow_mut().requests_dispatched();
                    Ok(PostAction::Continue)
                },
            )
            .unwrap();

        socket_name
    }
}

/// The ID of a window created by [`Tessera`].
pub(crate) fn window_id(window: &Window) -> WindowId {
    *window
        .user_data()
        .get::<WindowId>()
        .expect("window was not added with Tessera::add_window")
}
