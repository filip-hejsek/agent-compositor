//! Window decorations: whether apps draw their own title bars and borders, or leave
//! them to the compositor (`xdg-decoration`, and KDE's `server-decoration`, which GTK
//! uses). Tessera draws none, so windows told to leave theirs out have no title bar
//! in screenshots, which is the point: it tests apps' server-side path.
//!
//! Only with [`Config::server_side_decorations`](crate::Config::server_side_decorations),
//! which advertises both protocols; otherwise every app decorates its own windows.

use std::collections::HashMap;

use smithay::{
    reexports::{
        wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as XdgMode,
        wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration::{
            Mode as KdeMode, OrgKdeKwinServerDecoration,
        },
        wayland_server::{Resource, WEnum, protocol::wl_surface::WlSurface},
    },
    wayland::shell::{
        kde::decoration::{KdeDecorationHandler, KdeDecorationState},
        xdg::{ToplevelSurface, decoration::XdgDecorationHandler},
    },
};

use crate::{Tessera, WindowError, WindowId};

/// Who draws a window's decorations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecorationMode {
    /// The app draws them.
    ClientSide,
    /// The compositor says it does (but draws nothing), so the app leaves them out.
    ServerSide,
}

/// A surface's decoration negotiation.
#[derive(Debug, Default)]
pub(crate) struct SurfaceDecorations {
    /// The mode set with [`Tessera::set_decoration_mode`], which wins.
    forced: Option<DecorationMode>,
    /// The mode the client asked for, if it did.
    requested: Option<DecorationMode>,
    xdg: Option<ToplevelSurface>,
    kde: Option<OrgKdeKwinServerDecoration>,
}

impl SurfaceDecorations {
    /// The mode the surface gets: the forced one, else the client's, else
    /// server-side, as on KDE.
    fn mode(&self) -> DecorationMode {
        (self.forced)
            .or(self.requested)
            .unwrap_or(DecorationMode::ServerSide)
    }

    /// Whether the client uses a decoration protocol for the surface.
    fn negotiated(&self) -> bool {
        self.xdg.is_some() || self.kde.is_some()
    }

    /// Tells the client the surface's mode.
    fn send(&self) {
        let mode = self.mode();
        if let Some(toplevel) = &self.xdg {
            toplevel.with_pending_state(|state| {
                state.decoration_mode = Some(match mode {
                    DecorationMode::ClientSide => XdgMode::ClientSide,
                    DecorationMode::ServerSide => XdgMode::ServerSide,
                })
            });
            // Smithay sends the mode only when it changed
            if toplevel.is_initial_configure_sent() {
                toplevel.send_pending_configure();
            }
        }
        if let Some(kde) = &self.kde {
            kde.mode(match mode {
                DecorationMode::ClientSide => KdeMode::Client,
                DecorationMode::ServerSide => KdeMode::Server,
            });
        }
    }
}

impl Tessera {
    /// Who draws a window's decorations, as the app was told, or `None` if it uses no
    /// decoration protocol (so it draws its own, if any), which is always the case
    /// without [`Config::server_side_decorations`](crate::Config::server_side_decorations).
    pub fn decoration_mode(&self, id: WindowId) -> Option<DecorationMode> {
        let surface = self.window(id)?.toplevel()?.wl_surface();
        let decorations = self.decorations.get(surface)?;
        decorations.negotiated().then(|| decorations.mode())
    }

    /// Whether the compositor offers server-side decorations
    /// ([`Config::server_side_decorations`](crate::Config::server_side_decorations)).
    pub fn server_side_decorations(&self) -> bool {
        self.kde_decoration_state.is_some()
    }

    /// Sets who draws a window's decorations, whatever the app asks for, telling it
    /// now if it uses a decoration protocol, or when it starts to. `None` goes back
    /// to what the app asks for (server-side if it doesn't say). Has no effect
    /// without [`Config::server_side_decorations`](crate::Config::server_side_decorations),
    /// since apps then have no protocol to be told with.
    pub fn set_decoration_mode(
        &mut self,
        id: WindowId,
        mode: Option<DecorationMode>,
    ) -> Result<(), WindowError> {
        let window = self.window(id).ok_or(WindowError::NoSuchWindow(id))?;
        let surface = window.toplevel().unwrap().wl_surface().clone();
        let decorations = self.decorations.entry(surface).or_default();
        decorations.forced = mode;
        decorations.send();
        Ok(())
    }

    /// Forgets a toplevel that is going away.
    pub(crate) fn forget_decorations(&mut self, surface: &WlSurface) {
        self.decorations.remove(surface);
    }

    fn surface_decorations(&mut self, surface: &WlSurface) -> &mut SurfaceDecorations {
        // Surfaces that are gone are dropped here, since KDE decorations can be on
        // surfaces that never become windows
        self.decorations.retain(|surface, _| surface.is_alive());
        self.decorations.entry(surface.clone()).or_default()
    }
}

/// The decorations of each surface that has some, by its `wl_surface`.
pub(crate) type Decorations = HashMap<WlSurface, SurfaceDecorations>;

impl XdgDecorationHandler for Tessera {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        let decorations = self.surface_decorations(toplevel.wl_surface());
        decorations.xdg = Some(toplevel);
        decorations.send();
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: XdgMode) {
        let decorations = self.surface_decorations(toplevel.wl_surface());
        decorations.requested = Some(match mode {
            XdgMode::ClientSide => DecorationMode::ClientSide,
            _ => DecorationMode::ServerSide,
        });
        decorations.send();
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        let decorations = self.surface_decorations(toplevel.wl_surface());
        decorations.requested = None;
        decorations.send();
    }
}

impl KdeDecorationHandler for Tessera {
    fn kde_decoration_state(&self) -> &KdeDecorationState {
        self.kde_decoration_state.as_ref().unwrap()
    }

    fn new_decoration(&mut self, surface: &WlSurface, decoration: &OrgKdeKwinServerDecoration) {
        let decorations = self.surface_decorations(surface);
        decorations.kde = Some(decoration.clone());
        decorations.send();
    }

    fn request_mode(
        &mut self,
        surface: &WlSurface,
        _decoration: &OrgKdeKwinServerDecoration,
        mode: WEnum<KdeMode>,
    ) {
        let decorations = self.surface_decorations(surface);
        // `None` (no decorations at all) is the client's own business, like
        // client-side ones
        decorations.requested = Some(match mode {
            WEnum::Value(KdeMode::Server) => DecorationMode::ServerSide,
            _ => DecorationMode::ClientSide,
        });
        decorations.send();
    }

    fn release(&mut self, _decoration: &OrgKdeKwinServerDecoration, surface: &WlSurface) {
        if let Some(decorations) = self.decorations.get_mut(surface) {
            decorations.kde = None;
        }
    }
}
