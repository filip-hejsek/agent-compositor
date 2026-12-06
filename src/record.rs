//! Recording windows: an image of a window after every commit that changed it, with
//! the damage since the previous one ([`Tessera::record_window`], [`Event::Frame`]).
//!
//! Each recorded window keeps its own image and damage tracker, so a frame redraws
//! only what changed since the previous frame, as a compositor that honours damage
//! would. Content that a client changed without damaging it shows up late (or never)
//! in the recording, while a screenshot renders everything anew.
//!
//! What changed is what Smithay's damage tracker finds: the clients' damage, moved to
//! where their surfaces are in the window, and whole surfaces that appeared, moved,
//! changed their place in the stack or went away. So a frame's damage covers the
//! clients' damage, and can be more.
//!
//! Frames are rendered after commits, and, for changes without a commit (a popup or
//! subsurface destroyed), after the batch of client requests that made them.

use std::time::Duration;

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{Bind, Offscreen, damage::OutputDamageTracker},
    },
    reexports::{pixman::Image, wayland_server::protocol::wl_surface::WlSurface},
    utils::{Physical, Rectangle, Size, Transform},
};

use crate::{
    Event, Screenshot, ScreenshotError, Tessera, WindowError, WindowId,
    render::render_window,
    screenshot::{read_pixels, render_error, renderer, unpremultiply},
};

/// An image of a recorded window after a commit changed it ([`Event::Frame`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub window: WindowId,
    /// What the window shows, covering what a screenshot would
    /// ([`Tessera::screenshot`]), at the output's scale. Unpremultiplied RGBA.
    pub image: Screenshot,
    /// What changed since the window's previous frame, in the image's pixels (see the
    /// module docs): the whole image in its first frame, and when its size changed.
    pub damage: Vec<Rectangle<i32, Physical>>,
    /// The compositor's clock ([`Tessera::now`]) when the frame was rendered: at the
    /// commit, or after the requests that changed the window without one.
    pub time: Duration,
}

/// What a recorded window showed at its previous frame.
pub(crate) struct Recorder {
    /// The previous frame, premultiplied, and its size; `None` before the first.
    image: Option<(Image<'static, 'static>, Size<i32, Physical>)>,
    tracker: OutputDamageTracker,
}

impl Tessera {
    /// Starts or stops recording a window. While it is recorded, every commit that
    /// changes what it shows (on any of its surfaces) is followed by an
    /// [`Event::Frame`] with an image of the window. So is every batch of client
    /// requests that changed it without a commit, such as destroying a popup or a
    /// subsurface, once the window has had its first frame.
    ///
    /// Frames are full images, so a busy window produces a lot of data; drivers
    /// should take events often.
    pub fn record_window(&mut self, id: WindowId, record: bool) -> Result<(), WindowError> {
        self.window(id).ok_or(WindowError::NoSuchWindow(id))?;
        if record {
            // The tracker is replaced at the first frame, which knows the size
            self.recorders.entry(id).or_insert_with(|| Recorder {
                image: None,
                tracker: OutputDamageTracker::new((1, 1), 1.0, Transform::Normal),
            });
        } else {
            self.recorders.remove(&id);
        }
        Ok(())
    }

    /// Records a frame of the window `surface` belongs to, if it is recorded and its
    /// commit changed what it shows.
    pub(crate) fn record_frame(&mut self, surface: &WlSurface) {
        let Some(id) = self.window_of_surface(surface) else {
            return;
        };
        if self.recorders.contains_key(&id) {
            self.record_window_frame(id);
        }
    }

    /// Records frames of recorded windows that changed without a commit, such as by a
    /// popup or subsurface being destroyed. To be called after each batch of client
    /// requests: changes followed by a commit of the window are in that commit's
    /// frame already, so only those without one get a frame here. Windows without a
    /// frame yet get their first at a commit, as before.
    pub(crate) fn record_changes_without_commit(&mut self) {
        let mut ids: Vec<WindowId> = (self.recorders.iter())
            .filter(|(_, recorder)| recorder.image.is_some())
            .map(|(&id, _)| id)
            .collect();
        ids.sort_by_key(|id| id.0);
        for id in ids {
            self.record_window_frame(id);
        }
    }

    /// Records a frame of a recorded window, if anything changed since its previous one.
    fn record_window_frame(&mut self, id: WindowId) {
        match self.render_frame(id) {
            Ok(Some(frame)) => self.push_event(Event::Frame(frame)),
            Ok(None) => {}
            Err(err) => tracing::warn!(%id, "couldn't record a frame: {err}"),
        }
    }

    /// Renders a recorded window into its recorder's image, and returns the frame, or
    /// `None` if nothing changed or the window has no content.
    fn render_frame(&mut self, id: WindowId) -> Result<Option<Frame>, ScreenshotError> {
        let window = self
            .window(id)
            .ok_or(ScreenshotError::NoSuchWindow)?
            .clone();
        let Some(bounds) = self.clipped_screenshot_bounds(&window) else {
            return Ok(None);
        };
        let size = self.to_pixels(bounds.size);
        let scale = self.output.current_scale().fractional_scale();
        let time = self.now();
        let renderer = renderer(&mut self.renderer)?;
        let recorder = self.recorders.get_mut(&id).unwrap();

        // A new size needs a new image, all of it drawn
        if recorder.image.as_ref().is_none_or(|(_, old)| *old != size) {
            let buffer_size = size.to_logical(1).to_buffer(1, Transform::Normal);
            let image = renderer
                .create_buffer(Fourcc::Abgr8888, buffer_size)
                .map_err(render_error)?;
            recorder.image = Some((image, size));
            recorder.tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
        }
        let (image, _) = recorder.image.as_mut().unwrap();
        let mut framebuffer = renderer.bind(image).map_err(render_error)?;
        // The image holds the tracker's previous render, so its age is 1
        let result = render_window(
            &self.output,
            &window,
            renderer,
            &mut framebuffer,
            &mut recorder.tracker,
            1,
        )
        .map_err(render_error)?;
        let Some(damage) = result.damage.filter(|damage| !damage.is_empty()).cloned() else {
            return Ok(None);
        };
        result.sync.wait().map_err(render_error)?;
        let mut image = read_pixels(renderer, &framebuffer, size)?;
        unpremultiply(&mut image.pixels);
        Ok(Some(Frame {
            window: id,
            image,
            damage,
            time,
        }))
    }
}
