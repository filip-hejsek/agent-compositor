//! The agent layer: what the MCP tools need on top of [`Tessera`].
//!
//! [`Tessera`] is exact: logical coordinates, raw input, full-resolution screenshots.
//! [`Agent`] wraps it with the behaviour that suits an agent looking at screenshots:
//!
//! - Images are scaled down to [`ImageLimits`]: screenshots ([`Agent::screenshot`]),
//!   previews ([`Agent::preview`]) and zoomed regions ([`Agent::zoom`]).
//! - Pointer positions are in the pixel space of the window's last screenshot, which
//!   must still be valid (the window hasn't changed size or scale since). Each window
//!   remembers where the pointer last was in it.
//! - Mistakes are errors: moving the pointer to another window while a button is
//!   pressed, pressing a pressed button, moving the keyboard focus away from held
//!   keys (see [`InputError`]).
//!
//! The agent owns the compositor, and can be the data of its event loop
//! (`EventLoop<Agent>`), since it borrows as a [`Tessera`].

use std::{
    borrow::{Borrow, BorrowMut},
    collections::HashMap,
};

use smithay::utils::{Logical, Physical, Rectangle, Size};

use crate::{Screenshot, ScreenshotError, Tessera, WindowError, WindowId};

mod input;
mod limits;
mod preview;
mod resample;
mod zoom;

pub use input::InputError;
pub use limits::ImageLimits;
pub use preview::{PREVIEW_SIZE, Preview};
pub use zoom::{MAX_ZOOM, Zoom, ZoomError};

use input::{SeatInput, WindowInput};
use resample::resample;

/// The compositor, with the state the agent layer keeps about it.
pub struct Agent {
    tessera: Tessera,
    /// Screenshots and zoomed images are scaled down to these.
    image_limits: ImageLimits,
    /// What each window's last screenshot covered, and where the pointer was in it.
    windows: HashMap<WindowId, WindowInput>,
    /// Where the pointer is, and what is held down.
    seat: SeatInput,
}

/// A screenshot of a window ([`Agent::screenshot`]).
pub struct WindowScreenshot {
    pub image: Screenshot,
    /// The size at the output's scale, before scaling down to the image limits; the
    /// image's size if it wasn't scaled down.
    pub full_size: Size<i32, Physical>,
}

impl Agent {
    pub fn new(tessera: Tessera, image_limits: ImageLimits) -> Self {
        Self {
            tessera,
            image_limits,
            windows: HashMap::new(),
            seat: SeatInput::default(),
        }
    }

    pub fn tessera(&self) -> &Tessera {
        &self.tessera
    }

    /// The compositor, for what the agent layer doesn't change. Input sent directly
    /// to it bypasses the agent's checks, which assume they see all input.
    pub fn tessera_mut(&mut self) -> &mut Tessera {
        &mut self.tessera
    }

    pub fn image_limits(&self) -> ImageLimits {
        self.image_limits
    }

    fn output_scale(&self) -> f64 {
        self.tessera.output.current_scale().fractional_scale()
    }

    /// Renders a window like [`Tessera::screenshot`], scaled down if it exceeds the
    /// image limits. Pointer positions are in its pixel space afterwards.
    pub fn screenshot(&mut self, id: WindowId) -> Result<WindowScreenshot, ScreenshotError> {
        let screenshot = self.fitted_screenshot(id)?;
        let image = &screenshot.image;
        let size = (image.width as i32, image.height as i32).into();
        let logical = screenshot
            .full_size
            .to_f64()
            .to_logical(self.output_scale());
        self.record_screenshot(id, size, logical);
        Ok(screenshot)
    }

    /// Renders a window like [`Agent::screenshot`], without making it the window's
    /// latest screenshot, so pointer positions stay in the previous one's pixel space.
    pub fn fitted_screenshot(&mut self, id: WindowId) -> Result<WindowScreenshot, ScreenshotError> {
        let rendered = self.tessera.render_window_image(id)?;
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
        crate::screenshot::unpremultiply(&mut image.pixels);
        Ok(WindowScreenshot { image, full_size })
    }

    /// The size a screenshot of a window would have now, in pixels (after scaling
    /// down to the image limits), or `None` if there is no such window or it has no
    /// content yet.
    pub fn screenshot_size(&self, id: WindowId) -> Option<Size<i32, Physical>> {
        Some(self.image_limits.fit(self.tessera.screenshot_size(id)?))
    }

    /// Asks a window to change its size to `size`, in pixels at the output's scale (as
    /// in a screenshot that isn't scaled down), clamped to the output. The app may
    /// ignore the request or pick another size.
    ///
    /// Returns the size requested from the app, in pixels.
    pub fn resize_window(
        &mut self,
        id: WindowId,
        size: Size<i32, Physical>,
    ) -> Result<Size<i32, Physical>, WindowError> {
        if size.w < 1 || size.h < 1 {
            return Err(WindowError::TooSmall);
        }
        let scale = self.output_scale();
        let max = crate::output::logical_rect(&self.tessera.output).size;
        let logical: Size<i32, Logical> = size.to_f64().to_logical(scale).to_i32_round();
        let logical = Size::from((logical.w.clamp(1, max.w), logical.h.clamp(1, max.h)));
        self.tessera.resize_window(id, logical)?;
        Ok(logical.to_f64().to_physical(scale).to_i32_round())
    }
}

impl Borrow<Tessera> for Agent {
    fn borrow(&self) -> &Tessera {
        &self.tessera
    }
}

impl BorrowMut<Tessera> for Agent {
    fn borrow_mut(&mut self) -> &mut Tessera {
        &mut self.tessera
    }
}
