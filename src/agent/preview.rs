//! Small images of whole windows ([`Agent::preview`]).

use smithay::utils::{Physical, Rectangle, Size};

use super::{Agent, resample::resample};
use crate::{Screenshot, ScreenshotError, WindowId, screenshot::unpremultiply};

/// The box a preview fits into, in pixels: a quarter of the default output's
/// 1280×720 per side, about 75 image tokens.
pub const PREVIEW_SIZE: (u32, u32) = (320, 180);

/// A small image of a window.
pub struct Preview {
    pub image: Screenshot,
    /// The size a screenshot of the window would have now.
    pub full_width: u32,
    pub full_height: u32,
}

impl Agent {
    /// Renders a window like [`Agent::screenshot`], shrunk to fit into
    /// [`PREVIEW_SIZE`] with its aspect ratio kept (never enlarged).
    ///
    /// Unlike a screenshot, this doesn't change what pointer positions refer to.
    pub fn preview(&mut self, id: WindowId) -> Result<Preview, ScreenshotError> {
        let rendered = self.tessera.render_window_image(id)?;
        let full = (rendered.width as i32, rendered.height as i32).into();
        let screenshot_size = self.image_limits.fit(full);
        let size = preview_size(full, PREVIEW_SIZE);
        let mut pixels = resample(&rendered, Rectangle::from_size(full.to_f64()), size);
        unpremultiply(&mut pixels);
        Ok(Preview {
            image: Screenshot {
                width: size.w as u32,
                height: size.h as u32,
                pixels,
            },
            full_width: screenshot_size.w as u32,
            full_height: screenshot_size.h as u32,
        })
    }
}

/// The size of an image of `full` size shrunk to fit into `max`, with the aspect
/// ratio kept, and at least 1×1.
fn preview_size(full: Size<i32, Physical>, max: (u32, u32)) -> Size<i32, Physical> {
    let factor = (max.0 as f64 / full.w as f64)
        .min(max.1 as f64 / full.h as f64)
        .min(1.0);
    let scaled = |length: i32| ((length as f64 * factor).round() as i32).max(1);
    (scaled(full.w), scaled(full.h)).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        let size = |w, h| preview_size((w, h).into(), PREVIEW_SIZE);
        assert_eq!(size(1280, 720), (320, 180).into());
        assert_eq!(size(640, 720), (160, 180).into());
        assert_eq!(size(1280, 100), (320, 25).into());
        // Small windows stay as they are
        assert_eq!(size(200, 100), (200, 100).into());
        // Extreme shapes keep at least a pixel
        assert_eq!(size(1280, 1), (320, 1).into());
    }
}
