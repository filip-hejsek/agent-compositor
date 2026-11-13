//! Enlarged images of part of a window ([`Tessera::zoom`]).

use std::{error::Error, fmt, ops::Range};

use smithay::utils::{Physical, Point, Rectangle, Size};

use crate::{
    InputError, Screenshot, ScreenshotError, Tessera, WindowId, screenshot::unpremultiply,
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
    /// Renders a region of a window, enlarged to fit the output's size (by at most
    /// [`MAX_ZOOM`]), with its aspect ratio kept.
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
        let (size, factor) = zoom_size(region.size, max);

        let rendered = self.render_window_image(id)?;
        // Screenshot pixels → logical pixels → pixels of the rendered image. These are
        // the same today, but needn't be if screenshots get downscaled.
        let render_scale = self.output.current_scale().fractional_scale();
        let to_rendered = render_scale / frame.scale;
        let source = Rectangle::new(
            (
                region.loc.x as f64 * to_rendered,
                region.loc.y as f64 * to_rendered,
            )
                .into(),
            (
                region.size.w as f64 * to_rendered,
                region.size.h as f64 * to_rendered,
            )
                .into(),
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

/// The size of a zoomed image of a region, fitting into `max` with the aspect ratio
/// kept, and its zoom factor, at most [`MAX_ZOOM`].
fn zoom_size(region: Size<i32, Physical>, max: Size<i32, Physical>) -> (Size<i32, Physical>, f64) {
    let factor = (max.w as f64 / region.w as f64)
        .min(max.h as f64 / region.h as f64)
        .min(MAX_ZOOM);
    let scaled = |length: i32| ((length as f64 * factor).round() as i32).clamp(1, i32::MAX);
    ((scaled(region.w), scaled(region.h)).into(), factor)
}

/// Catmull-Rom: sharp, which suits text, and exact at the sample points.
fn catmull_rom(x: f64) -> f64 {
    let x = x.abs();
    if x < 1.0 {
        (1.5 * x - 2.5) * x * x + 1.0
    } else if x < 2.0 {
        ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0
    } else {
        0.0
    }
}

/// The source pixels and their weights for each pixel along one axis of the output.
struct Weights {
    pixels: Vec<(Range<usize>, Vec<f32>)>,
}

impl Weights {
    /// Maps `source` (a span of the source's `length` pixels) onto `out` pixels.
    ///
    /// Pixels outside the source image are left out and the rest of the weights
    /// normalized, so edges don't darken or smear.
    fn new(source: Range<f64>, length: usize, out: usize) -> Self {
        let step = (source.end - source.start) / out as f64;
        // When shrinking, widen the filter so every source pixel counts
        let filter_scale = step.max(1.0);
        let radius = 2.0 * filter_scale;
        let pixels = (0..out)
            .map(|i| {
                let center = source.start + (i as f64 + 0.5) * step;
                let first = ((center - radius).floor().max(0.0) as usize).min(length);
                let last = ((center + radius).ceil().max(0.0) as usize).min(length);
                let mut weights: Vec<f64> = (first..last)
                    .map(|j| catmull_rom((j as f64 + 0.5 - center) / filter_scale))
                    .collect();
                let sum: f64 = weights.iter().sum();
                if sum.abs() < 1e-6 {
                    weights.fill(0.0);
                } else {
                    weights.iter_mut().for_each(|w| *w /= sum);
                }
                (first..last, weights.into_iter().map(|w| w as f32).collect())
            })
            .collect();
        Self { pixels }
    }

    /// The source pixels that any output pixel uses.
    fn span(&self) -> Range<usize> {
        let start = self.pixels.iter().map(|(r, _)| r.start).min().unwrap_or(0);
        let end = self.pixels.iter().map(|(r, _)| r.end).max().unwrap_or(0);
        start..end.max(start)
    }
}

/// Scales the `source` part of a premultiplied RGBA image to `size`, with a
/// Catmull-Rom filter. The result is premultiplied too.
fn resample(
    image: &Screenshot,
    source: Rectangle<f64, Physical>,
    size: Size<i32, Physical>,
) -> Vec<u8> {
    let (width, height) = (image.width as usize, image.height as usize);
    let (out_w, out_h) = (size.w as usize, size.h as usize);
    let columns = Weights::new(source.loc.x..source.loc.x + source.size.w, width, out_w);
    let rows = Weights::new(source.loc.y..source.loc.y + source.size.h, height, out_h);

    // Horizontally first, only for the rows the vertical pass needs
    let row_span = rows.span();
    let mut horizontal = vec![0f32; row_span.len() * out_w * 4];
    for (y, out_row) in row_span.clone().zip(horizontal.chunks_exact_mut(out_w * 4)) {
        let row = &image.pixels[y * width * 4..(y + 1) * width * 4];
        for ((range, weights), out) in columns.pixels.iter().zip(out_row.as_chunks_mut::<4>().0) {
            for (x, &weight) in range.clone().zip(weights) {
                for c in 0..4 {
                    out[c] += row[x * 4 + c] as f32 * weight;
                }
            }
        }
    }

    let mut pixels = vec![0u8; out_w * out_h * 4];
    for ((range, weights), out_row) in rows.pixels.iter().zip(pixels.chunks_exact_mut(out_w * 4)) {
        for (x, out) in out_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let mut sum = [0f32; 4];
            for (y, &weight) in range.clone().zip(weights) {
                let i = ((y - row_span.start) * out_w + x) * 4;
                for c in 0..4 {
                    sum[c] += horizontal[i + c] * weight;
                }
            }
            // The filter overshoots near edges; premultiplied colour can't exceed alpha
            let alpha = sum[3].round().clamp(0.0, 255.0);
            out[3] = alpha as u8;
            for c in 0..3 {
                out[c] = sum[c].round().clamp(0.0, alpha) as u8;
            }
        }
    }
    pixels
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

    #[test]
    fn sizes() {
        let max = (1280, 720).into();
        // Wide regions fit the width, tall ones the height
        assert_eq!(zoom_size((320, 90).into(), max), ((1280, 360).into(), 4.0));
        assert_eq!(zoom_size((160, 180).into(), max), ((640, 720).into(), 4.0));
        // At most MAX_ZOOM
        assert_eq!(zoom_size((10, 5).into(), max), ((80, 40).into(), 8.0));
        // The whole output stays as it is
        assert_eq!(
            zoom_size((1280, 720).into(), max),
            ((1280, 720).into(), 1.0)
        );
        let (size, factor) = zoom_size((300, 100).into(), max);
        assert_eq!(size, (1280, 427).into());
        assert!((factor - 1280.0 / 300.0).abs() < 1e-9);
        // Larger than the output (a scaled-down screenshot) shrinks
        assert_eq!(
            zoom_size((2560, 1440).into(), max),
            ((1280, 720).into(), 0.5)
        );
    }

    fn image(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Screenshot {
        let pixels = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .flat_map(|(x, y)| pixel(x, y))
            .collect();
        Screenshot {
            width,
            height,
            pixels,
        }
    }

    fn source(x: f64, y: f64, w: f64, h: f64) -> Rectangle<f64, Physical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn resample_keeps_flat_colour() {
        let flat = image(5, 4, |_, _| [40, 80, 120, 200]);
        let out = resample(&flat, source(1.0, 1.0, 3.0, 2.0), (24, 16).into());
        assert_eq!(out.len(), 24 * 16 * 4);
        assert!(out.chunks(4).all(|p| p == [40, 80, 120, 200]));
    }

    #[test]
    fn resample_crops() {
        // Left half black, right half white; zoom into the right half only
        let split = image(8, 2, |x, _| if x < 4 { [0, 0, 0, 255] } else { [255; 4] });
        let out = resample(&split, source(4.0, 0.0, 4.0, 2.0), (16, 8).into());
        // The filter reaches into the black half, but only at the left edge
        assert!(out.chunks(4).all(|p| p[3] == 255));
        let row = &out[..16 * 4];
        assert!(row[4 * 4..].chunks(4).all(|p| p[0] >= 250));
    }

    #[test]
    fn resample_at_scale_one_is_exact() {
        let noise = image(6, 5, |x, y| {
            let v = ((x * 37 + y * 91) % 256) as u8;
            [v, v / 2, v / 3, 255]
        });
        let out = resample(&noise, source(0.0, 0.0, 6.0, 5.0), (6, 5).into());
        assert_eq!(out, noise.pixels);
    }
}
