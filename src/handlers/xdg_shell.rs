use smithay::{
    desktop::{
        PopupKind, PopupManager, Window, find_popup_root_surface, get_popup_toplevel_coords,
    },
    reexports::{
        wayland_protocols::xdg::{
            decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode,
            shell::server::xdg_toplevel,
        },
        wayland_server::protocol::{wl_seat, wl_surface::WlSurface},
    },
    utils::Serial,
    wayland::{
        compositor::with_states,
        shell::kde::decoration::{KdeDecorationHandler, KdeDecorationState},
        shell::xdg::{
            PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
            XdgToplevelSurfaceData, decoration::XdgDecorationHandler, dialog::XdgDialogHandler,
        },
    },
};

use crate::{
    Tessera,
    state::{Event, window_id},
};

impl XdgShellHandler for Tessera {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        // Every window is the active one on its own little screen
        surface.with_pending_state(|state| {
            state.states.set(xdg_toplevel::State::Activated);
        });
        self.add_window(Window::new_wayland_window(surface));
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let Some(index) = self
            .windows
            .iter()
            .position(|w| w.toplevel() == Some(&surface))
        else {
            return;
        };
        self.unexport_surface(surface.wl_surface());
        let window = self.windows.remove(index);
        let id = window_id(&window);
        if self
            .pointer_location
            .is_some_and(|(window, _)| window == id)
        {
            self.pointer_location = None;
        }
        self.commits.remove(&id);
        self.recorders.remove(&id);
        self.forget_app_window(id);
        // Windows that never committed were never announced
        if surface.is_initial_configure_sent() {
            self.push_event(Event::WindowDestroyed(id));
        }
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        // Before the first commit, the title is reported with the creation event
        if !surface.is_initial_configure_sent() {
            return;
        }
        if let Some(window) = self.windows.iter().find(|w| w.toplevel() == Some(&surface)) {
            let id = window_id(window);
            self.push_event(Event::WindowTitleChanged(id));
        }
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.unconstrain_popup(&surface);
        let _ = self.popups.track_popup(PopupKind::Xdg(surface));
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            let geometry = positioner.get_geometry();
            state.geometry = geometry;
            state.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: wl_seat::WlSeat, _serial: Serial) {
        // Popup grabs aren't implemented yet (see planning/TODO.md)
    }
}

impl XdgDialogHandler for Tessera {}

// Decorations are server-side, unless a client asks otherwise. Only with
// `Config::server_side_decorations`, which creates the globals.
impl XdgDecorationHandler for Tessera {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        set_decoration_mode(&toplevel, DecorationMode::ServerSide);
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: DecorationMode) {
        set_decoration_mode(&toplevel, mode);
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        set_decoration_mode(&toplevel, DecorationMode::ServerSide);
    }
}

fn set_decoration_mode(toplevel: &ToplevelSurface, mode: DecorationMode) {
    toplevel.with_pending_state(|state| state.decoration_mode = Some(mode));
    if toplevel.is_initial_configure_sent() {
        toplevel.send_pending_configure();
    }
}

// The default answers every request with the mode asked for
impl KdeDecorationHandler for Tessera {
    fn kde_decoration_state(&self) -> &KdeDecorationState {
        self.kde_decoration_state.as_ref().unwrap()
    }
}

/// Should be called on `WlSurface::commit`
pub(super) fn handle_commit(
    popups: &mut PopupManager,
    windows: &[Window],
    events: &mut Vec<Event>,
    surface: &WlSurface,
) {
    // Handle toplevel commits.
    if let Some(window) = windows
        .iter()
        .find(|w| w.toplevel().unwrap().wl_surface() == surface)
    {
        let initial_configure_sent = with_states(surface, |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .unwrap()
                .lock()
                .unwrap()
                .initial_configure_sent
        });

        if !initial_configure_sent {
            window.toplevel().unwrap().send_configure();
            events.push(Event::WindowCreated(window_id(window)));
        }
    }

    // Handle popup commits.
    popups.commit(surface);
    if let Some(popup) = popups.find_popup(surface) {
        match popup {
            PopupKind::Xdg(ref xdg) => {
                if !xdg.is_initial_configure_sent() {
                    // NOTE: This should never fail as the initial configure is always
                    // allowed.
                    xdg.send_configure().expect("initial configure failed");
                }
            }
            PopupKind::InputMethod(ref _input_method) => {}
        }
    }
}

impl Tessera {
    /// Keeps the popup inside the output, treating every window as if its geometry's
    /// top-left corner were at the output's top-left corner.
    fn unconstrain_popup(&self, popup: &PopupSurface) {
        let Ok(root) = find_popup_root_surface(&PopupKind::Xdg(popup.clone())) else {
            return;
        };
        if !self
            .windows
            .iter()
            .any(|w| w.toplevel().unwrap().wl_surface() == &root)
        {
            return;
        }

        // The target geometry for the positioner should be relative to its parent's geometry, so
        // we will compute that here.
        let mut target = crate::output::logical_rect(&self.output);
        target.loc -= get_popup_toplevel_coords(&PopupKind::Xdg(popup.clone()));

        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }
}
