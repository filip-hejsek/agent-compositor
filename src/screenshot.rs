use std::{error::Error, fmt, io::Write};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, ExportMem, Offscreen, damage::OutputDamageTracker, pixman::PixmanRenderer,
        },
    },
    desktop::{PopupManager, Window},
    utils::{Logical, Physical, Rectangle, Size, Transform},
};

use crate::{Tessera, WindowId, render::render_window, resample::resample};

/// A rendered image of a window, or of part of one.
pub struct Screenshot {
    pub width: u32,
    pub height: u32,
    /// RGBA, 8 bits per channel, not premultiplied, rows top to bottom.
    pub pixels: Vec<u8>,
}

/// A screenshot of a window ([`Tessera::screenshot`]).
pub struct WindowScreenshot {
    pub image: Screenshot,
    /// The size at the output's scale, before scaling down to the image limits; the
    /// image's size if it wasn't scaled down.
    pub full_size: Size<i32, Physical>,
}

impl Screenshot {
    pub fn write_png(&self, writer: impl Write) -> Result<(), png::EncodingError> {
        let mut encoder = png::Encoder::new(writer, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&self.pixels)?;
        writer.finish()
    }
}

#[derive(Debug)]
pub enum ScreenshotError {
    NoSuchWindow,
    /// The window has no content yet (it hasn't attached a buffer).
    Empty,
    Render(String),
}

impl fmt::Display for ScreenshotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSuchWindow => write!(f, "no such window"),
            Self::Empty => write!(f, "window has no content yet"),
            Self::Render(message) => write!(f, "rendering failed: {message}"),
        }
    }
}

impl Error for ScreenshotError {}

fn render_error(err: impl fmt::Debug) -> ScreenshotError {
    ScreenshotError::Render(format!("{err:?}"))
}

impl Tessera {
    /// Whether a window has drawn something, so [`Tessera::screenshot`] won't fail
    /// with [`ScreenshotError::Empty`].
    pub fn has_content(&self, id: WindowId) -> bool {
        self.window(id)
            .is_some_and(|window| self.clipped_screenshot_bounds(window).is_some())
    }

    /// The size a screenshot of a window would have now, in pixels (after scaling
    /// down to the image limits), or `None` if there is no such window or it has no
    /// content yet.
    pub fn screenshot_size(&self, id: WindowId) -> Option<Size<i32, Physical>> {
        let bounds = self.clipped_screenshot_bounds(self.window(id)?)?;
        Some(self.image_limits.fit(self.to_pixels(bounds.size)))
    }

    /// What a screenshot of a window covers: [`screenshot_bounds`] clipped to the
    /// output, or `None` if that is empty or the window has no content yet.
    fn clipped_screenshot_bounds(&self, window: &Window) -> Option<Rectangle<i32, Logical>> {
        if window.bbox().is_empty() {
            return None;
        }
        screenshot_bounds(window)
            .intersection(crate::output::logical_rect(&self.output))
            .filter(|bounds| !bounds.is_empty())
    }

    /// A logical size in pixels, at the output's scale.
    fn to_pixels(&self, size: Size<i32, Logical>) -> Size<i32, Physical> {
        let scale = self.output.current_scale().fractional_scale();
        size.to_f64().to_physical(scale).to_i32_round()
    }

    /// Renders a window, together with its subsurfaces and popups.
    ///
    /// The image covers the window geometry (which excludes client-side shadows),
    /// extended right and down to fit popups, up to the size of the output. It is
    /// rendered at the output's scale, then scaled down if it exceeds the image
    /// limits. Pointer positions are in its pixel space afterwards.
    pub fn screenshot(&mut self, id: WindowId) -> Result<WindowScreenshot, ScreenshotError> {
        let rendered = self.render_window_image(id)?;
        let full_size = (rendered.width as i32, rendered.height as i32).into();
        let size = self.image_limits.fit(full_size);
        let mut image = if size == full_size {
            rendered
        } else {
            let pixels = resample(&rendered, Rectangle::from_size(full_size.to_f64()), size);
            Screenshot {
                width: size.w as u32,
                height: size.h as u32,
                pixels,
            }
        };
        unpremultiply(&mut image.pixels);
        let scale = self.output.current_scale().fractional_scale();
        self.record_screenshot(id, size, full_size.to_f64().to_logical(scale));
        Ok(WindowScreenshot { image, full_size })
    }

    /// Renders a window like [`Tessera::screenshot`], without recording the frame for
    /// pointer positions. The pixels are premultiplied, at the output's scale.
    pub(crate) fn render_window_image(
        &mut self,
        id: WindowId,
    ) -> Result<Screenshot, ScreenshotError> {
        let window = self
            .window(id)
            .ok_or(ScreenshotError::NoSuchWindow)?
            .clone();

        let bounds = self
            .clipped_screenshot_bounds(&window)
            .ok_or(ScreenshotError::Empty)?;
        // Popups are kept inside the output, which starts at the window geometry's corner,
        // so nothing is ever to the left of or above the geometry
        debug_assert_eq!(bounds.loc, (0, 0).into());

        let scale = self.output.current_scale().fractional_scale();
        let size = self.to_pixels(bounds.size);
        let buffer_size = size.to_logical(1).to_buffer(1, Transform::Normal);

        let renderer = match &mut self.renderer {
            Some(renderer) => renderer,
            None => self
                .renderer
                .insert(PixmanRenderer::new().map_err(render_error)?),
        };
        let mut image = renderer
            .create_buffer(Fourcc::Abgr8888, buffer_size)
            .map_err(render_error)?;
        let mut framebuffer = renderer.bind(&mut image).map_err(render_error)?;
        let mut damage_tracker = OutputDamageTracker::new(size, scale, Transform::Normal);

        let result = render_window(
            &self.output,
            &window,
            renderer,
            &mut framebuffer,
            &mut damage_tracker,
        )
        .map_err(render_error)?;
        result.sync.wait().map_err(render_error)?;

        let mapping = renderer
            .copy_framebuffer(
                &framebuffer,
                Rectangle::from_size(buffer_size),
                Fourcc::Abgr8888,
            )
            .map_err(render_error)?;
        // Abgr8888 is R, G, B, A in memory order (little endian packing)
        let pixels = renderer
            .map_texture(&mapping)
            .map_err(render_error)?
            .to_vec();

        Ok(Screenshot {
            width: size.w as u32,
            height: size.h as u32,
            pixels,
        })
    }
}

/// The window geometry and its popups, relative to the geometry's top-left corner.
fn screenshot_bounds(window: &Window) -> Rectangle<i32, Logical> {
    let mut bounds = Rectangle::from_size(window.geometry().size);
    if let Some(toplevel) = window.toplevel() {
        for (popup, offset) in PopupManager::popups_for_surface(toplevel.wl_surface()) {
            bounds = bounds.merge(Rectangle::new(offset, popup.geometry().size));
        }
    }
    bounds
}

pub(crate) fn unpremultiply(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = pixel[3] as u32;
        if alpha == 0 {
            pixel.fill(0);
        } else if alpha < 255 {
            for channel in &mut pixel[..3] {
                *channel = ((*channel as u32 * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
}
