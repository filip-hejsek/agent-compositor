//! Reporting commits: what each commit of a surface changed, with its damage
//! ([`Event::Committed`], turned on with [`Tessera::report_commits`]).
//!
//! A commit is reported when its state is applied, which is when the client commits,
//! except for synchronized subsurfaces: their commits are applied, and reported, when
//! the parent's commit is, merged into one report per surface.

use std::{sync::Mutex, time::Duration};

use smithay::{
    backend::renderer::{buffer_dimensions, utils::RendererSurfaceStateUserData},
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Buffer, Logical, Rectangle, Size, Transform},
    wayland::{
        compositor::{
            self, BufferAssignment, SUBSURFACE_ROLE, SurfaceAttributes, SurfaceData,
            add_pre_commit_hook, get_children, is_sync_subsurface, with_states,
        },
        seat::CURSOR_IMAGE_ROLE,
        shell::xdg::{XDG_POPUP_ROLE, XDG_TOPLEVEL_ROLE},
        viewporter::ViewportCachedState,
    },
};

use crate::{Event, Tessera, WindowId};

/// What a surface is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceRole {
    /// A window's main surface (`xdg_toplevel`).
    Toplevel,
    /// A popup, such as a menu or a tooltip (`xdg_popup`).
    Popup,
    Subsurface,
    /// The pointer's image (`wl_pointer.set_cursor`).
    Cursor,
    /// Another role, by Smithay's name for it, or none yet.
    Other(Option<&'static str>),
}

impl SurfaceRole {
    fn from_name(role: Option<&'static str>) -> Self {
        match role {
            Some(XDG_TOPLEVEL_ROLE) => Self::Toplevel,
            Some(XDG_POPUP_ROLE) => Self::Popup,
            Some(SUBSURFACE_ROLE) => Self::Subsurface,
            Some(CURSOR_IMAGE_ROLE) => Self::Cursor,
            role => Self::Other(role),
        }
    }
}

/// A damaged rectangle, as the client sent it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Damage {
    /// In surface-local logical coordinates (`wl_surface.damage`).
    Surface(Rectangle<i32, Logical>),
    /// In buffer pixels (`wl_surface.damage_buffer`).
    Buffer(Rectangle<i32, Buffer>),
}

/// What a commit did with the surface's buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferChange {
    /// No buffer was attached, so the surface keeps its buffer, if it has one.
    Kept,
    /// A buffer was attached.
    Attached,
    /// The buffer was removed (a null buffer was attached), which unmaps the surface.
    Removed,
}

/// A surface's buffer: its size in buffer pixels, and how it maps to the surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceBuffer {
    pub size: Size<i32, Buffer>,
    /// Buffer pixels per logical pixel (`wl_surface.set_buffer_scale`).
    pub scale: i32,
    pub transform: Transform,
    /// How the buffer is cropped and scaled, if the client set a viewport.
    pub viewport: Option<Viewport>,
}

/// The part of a buffer a surface shows, and the size it is stretched to
/// (`wp_viewport`), after the buffer's scale and transform.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// The part of the buffer shown (`wp_viewport.set_source`), or all of it.
    pub source: Rectangle<f64, Logical>,
    /// The surface's size (`wp_viewport.set_destination`), or the source's.
    pub size: Size<i32, Logical>,
}

/// A commit of a surface, reported when its state was applied.
#[derive(Debug, Clone, PartialEq)]
pub struct Commit {
    /// The surface. A client's `wl_surface` has the same protocol ID
    /// (`Resource::id().protocol_id()`) while it exists.
    pub surface: WlSurface,
    pub role: SurfaceRole,
    /// The window the surface belongs to: as its toplevel, or as a subsurface or popup
    /// of it, at any depth. `None` for cursors and surfaces without a role.
    pub window: Option<WindowId>,
    pub buffer: BufferChange,
    /// The buffer the surface has after the commit, if any.
    pub current_buffer: Option<SurfaceBuffer>,
    /// The damage the client sent with the commit, in order.
    pub damage: Vec<Damage>,
    /// The compositor's clock ([`Tessera::now`]) when the commit was applied.
    pub time: Duration,
}

impl Commit {
    /// The damage in surface-local logical coordinates. Buffer damage is converted
    /// with the buffer's scale, transform and viewport, and rounded out to whole
    /// logical pixels; it is left out if the surface has no buffer.
    pub fn surface_damage(&self) -> Vec<Rectangle<i32, Logical>> {
        (self.damage.iter())
            .filter_map(|damage| match *damage {
                Damage::Surface(rect) => Some(rect),
                Damage::Buffer(rect) => self.current_buffer.map(|buffer| {
                    let mut rect = rect.to_f64().to_logical(
                        buffer.scale as f64,
                        buffer.transform,
                        &buffer.size.to_f64(),
                    );
                    if let Some(Viewport { source, size }) = buffer.viewport {
                        let (sx, sy) =
                            (size.w as f64 / source.size.w, size.h as f64 / source.size.h);
                        let offset = rect.loc - source.loc;
                        rect.loc = (offset.x * sx, offset.y * sy).into();
                        rect.size = (rect.size.w * sx, rect.size.h * sy).into();
                    }
                    rect.to_i32_up()
                }),
            })
            .collect()
    }
}

/// What a client sent with one `wl_surface.commit`, kept until its state is applied.
struct CommitRequest {
    buffer: BufferChange,
    damage: Vec<Damage>,
}

/// The commit requests of a surface whose state wasn't applied yet.
type PendingRequests = Mutex<Vec<CommitRequest>>;

impl Tessera {
    /// Turns reporting commits as [`Event::Committed`] on or off. Off by default.
    /// Commits are reported from the next one a client sends.
    pub fn report_commits(&mut self, report: bool) {
        self.report_commits = report;
    }

    /// Prepares a new surface for reporting its commits.
    pub(crate) fn watch_commits(surface: &WlSurface) {
        add_pre_commit_hook::<Self, _>(surface, |state, _, surface| {
            if state.report_commits {
                queue_request(surface);
            }
        });
    }

    /// Reports the commits applied by a commit of `surface`, which isn't a
    /// synchronized subsurface: its own, and those of its synchronized subsurfaces.
    pub(crate) fn report_applied_commits(&mut self, surface: &WlSurface) {
        let time = self.now();
        // Not with `with_surface_tree_upward`, which keeps each surface locked while
        // visiting it, so `is_sync_subsurface` would deadlock
        let mut applied = vec![surface.clone()];
        let mut next = 0;
        while let Some(parent) = applied.get(next) {
            let children = get_children(parent);
            applied.extend(children.into_iter().filter(is_sync_subsurface));
            next += 1;
        }
        for surface in applied {
            let commit = with_states(&surface, |states| applied_commit(&surface, states, time));
            if let Some(mut commit) = commit {
                commit.window = self.window_of_surface(&surface);
                self.push_event(Event::Committed(commit));
            }
        }
    }
}

/// The commit of a surface whose state was just applied, if it was committed since the
/// last one was reported. Its window is left for the caller to fill in.
fn applied_commit(surface: &WlSurface, states: &SurfaceData, time: Duration) -> Option<Commit> {
    let requests = (states.data_map.get::<PendingRequests>())
        .map(|requests| std::mem::take(&mut *requests.lock().unwrap()))
        .unwrap_or_default();
    if requests.is_empty() {
        return None;
    }
    let current_buffer = (states.data_map.get::<RendererSurfaceStateUserData>()).and_then(|data| {
        let data = data.lock().unwrap();
        let viewport = *states.cached_state.get::<ViewportCachedState>().current();
        let view = data.view()?;
        Some(SurfaceBuffer {
            size: buffer_dimensions(data.buffer()?)?,
            scale: data.buffer_scale(),
            transform: data.buffer_transform(),
            viewport: (viewport.src.is_some() || viewport.dst.is_some()).then_some(Viewport {
                source: view.src,
                size: view.dst,
            }),
        })
    });
    let buffer = (requests.iter().rev())
        .map(|request| request.buffer)
        .find(|&buffer| buffer != BufferChange::Kept)
        .unwrap_or(BufferChange::Kept);
    Some(Commit {
        surface: surface.clone(),
        role: SurfaceRole::from_name(states.role),
        window: None,
        buffer,
        current_buffer,
        damage: requests.into_iter().flat_map(|r| r.damage).collect(),
        time,
    })
}

/// Keeps what a client sends with a commit of `surface`, from its pending state.
fn queue_request(surface: &WlSurface) {
    with_states(surface, |states| {
        let request = {
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            let pending = attributes.pending();
            let buffer = match &pending.buffer {
                None => BufferChange::Kept,
                Some(BufferAssignment::NewBuffer(_)) => BufferChange::Attached,
                Some(BufferAssignment::Removed) => BufferChange::Removed,
            };
            let damage = (pending.damage.iter())
                .map(|damage| match *damage {
                    compositor::Damage::Surface(rect) => Damage::Surface(rect),
                    compositor::Damage::Buffer(rect) => Damage::Buffer(rect),
                })
                .collect();
            CommitRequest { buffer, damage }
        };
        states
            .data_map
            .insert_if_missing_threadsafe(PendingRequests::default);
        let requests = states.data_map.get::<PendingRequests>().unwrap();
        requests.lock().unwrap().push(request);
    });
}
