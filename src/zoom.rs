//! Enlarged images of part of a window ([`Tessera::zoom`]).

use std::{error::Error, fmt};

use smithay::utils::{Physical, Point, Rectangle, Size};

use crate::{
    InputError, Screenshot, ScreenshotError, Tessera, WindowId, resample::resample,
    screenshot::unpremultiply,
};

/// The largest zoom factor. Tiny regions would only become big blurs.
pub const MAX_ZOOM: f64 = 8.0;

/// An enlarged image of a region of a window.
pub struct Zoom {
    pub image: Screenshot,
    /// Image pixels per pixel of the window's last screenshot.
    pub factor: f64,
}

#[derive(Debug)]
pub enum ZoomError {
    /// No such window, no screenshot of it yet, or it was resized since.
    Input(InputError),
    /// The region is empty, or its corners are the wrong way round.
    EmptyRegion,
    /// The region extends outside the window's last screenshot.
    OutOfBounds {
        width: u32,
        height: u32,
    },
    Render(ScreenshotError),
}

impl fmt::Display for ZoomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input(err) => err.fmt(f),
            Self::EmptyRegion => write!(
                f,
                "the region is empty: x1 must be more than x0, and y1 more than y0"
            ),
            Self::OutOfBounds { width, height } => write!(
                f,
                "the region is outside the window's last screenshot ({width}×{height})"
            ),
            Self::Render(err) => err.fmt(f),
        }
    }
}

impl Error for ZoomError {}

impl From<InputError> for ZoomError {
    fn from(err: InputError) -> Self {
        Self::Input(err)
    }
}

impl From<ScreenshotError> for ZoomError {
    fn from(err: ScreenshotError) -> Self {
        Self::Render(err)
    }
}

impl Tessera {
    /// Renders a region of a window, enlarged to fit the output's size in pixels (by at
    /// most [`MAX_ZOOM`]), with its aspect ratio kept, and within the image limits.
    /// The window is rendered at full resolution, so a region of a screenshot that
    /// was scaled down shows more detail.
    ///
    /// The region, from its top-left corner to its bottom-right corner (exclusive), is
    /// in the pixel space of the window's last screenshot, which must
    /// still be valid, as for [`Tessera::pointer_move`]. The window is rendered anew, so
    /// the image shows its current content. Unlike a screenshot, this doesn't change
    /// what pointer positions refer to.
    pub fn zoom(
        &mut self,
        id: WindowId,
        top_left: Point<i32, Physical>,
        bottom_right: Point<i32, Physical>,
    ) -> Result<Zoom, ZoomError> {
        let window = self
            .window(id)
            .cloned()
            .ok_or(InputError::NoSuchWindow(id))?;
        let frame = self.screenshot_frame(id, &window)?;
        let region = check_region(top_left, bottom_right, frame.image_size)?;
        let max = self
            .output
            .current_mode()
            .map(|mode| mode.size)
            .unwrap_or(frame.image_size);
        let (size, factor) = self.image_limits.fit_into(region.size, max, MAX_ZOOM);

        let rendered = self.render_window_image(id)?;
        // Screenshot pixels → logical pixels → pixels of the rendered image, which
        // differ if the screenshot was scaled down
        let render_scale = self.output.current_scale().fractional_scale();
        let (to_x, to_y) = (render_scale / frame.scale.x, render_scale / frame.scale.y);
        let source = Rectangle::new(
            (region.loc.x as f64 * to_x, region.loc.y as f64 * to_y).into(),
            (region.size.w as f64 * to_x, region.size.h as f64 * to_y).into(),
        );
        let mut pixels = resample(&rendered, source, size);
        unpremultiply(&mut pixels);
        Ok(Zoom {
            image: Screenshot {
                width: size.w as u32,
                height: size.h as u32,
                pixels,
            },
            factor,
        })
    }
}

/// The region between two corners (the bottom-right one exclusive), if it is not
/// empty and lies inside an image of `image_size`.
fn check_region(
    top_left: Point<i32, Physical>,
    bottom_right: Point<i32, Physical>,
    image_size: Size<i32, Physical>,
) -> Result<Rectangle<i32, Physical>, ZoomError> {
    if bottom_right.x <= top_left.x || bottom_right.y <= top_left.y {
        return Err(ZoomError::EmptyRegion);
    }
    if top_left.x < 0
        || top_left.y < 0
        || bottom_right.x > image_size.w
        || bottom_right.y > image_size.h
    {
        return Err(ZoomError::OutOfBounds {
            width: image_size.w as u32,
            height: image_size.h as u32,
        });
    }
    Ok(Rectangle::from_extremities(top_left, bottom_right))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(x0: i32, y0: i32, x1: i32, y1: i32) -> Result<Rectangle<i32, Physical>, ZoomError> {
        check_region((x0, y0).into(), (x1, y1).into(), (400, 300).into())
    }

    #[test]
    fn regions() {
        assert!(region(0, 0, 400, 300).is_ok());
        assert_eq!(
            region(10, 20, 11, 21).unwrap(),
            Rectangle::new((10, 20).into(), (1, 1).into())
        );
        assert!(matches!(
            region(10, 10, 10, 20),
            Err(ZoomError::EmptyRegion)
        ));
        assert!(matches!(
            region(20, 10, 10, 20),
            Err(ZoomError::EmptyRegion)
        ));
        assert!(matches!(
            region(10, 20, 20, 10),
            Err(ZoomError::EmptyRegion)
        ));
        assert!(matches!(
            region(0, 0, 401, 300),
            Err(ZoomError::OutOfBounds {
                width: 400,
                height: 300
            })
        ));
        assert!(matches!(
            region(0, 0, 400, 301),
            Err(ZoomError::OutOfBounds { .. })
        ));
        assert!(matches!(
            region(-1, 0, 10, 10),
            Err(ZoomError::OutOfBounds { .. })
        ));
    }
}
