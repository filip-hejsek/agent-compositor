//! Scaling images with a separable cubic filter.
//!
//! Each axis gets its own filter: Catmull-Rom when it is enlarged, for sharp edges
//! (text in `zoom`), and Hermite when it is shrunk, which doesn't overshoot, so
//! thumbnails get no ringing around text and edges. See planning/DECISIONS.md.

use std::ops::Range;

use smithay::utils::{Physical, Rectangle, Size};

use crate::Screenshot;

/// A filter kernel and the distance beyond which it is 0, at scale 1.
struct Kernel {
    f: fn(f64) -> f64,
    radius: f64,
}

/// Catmull-Rom (B = 0, C = 0.5): sharp, which suits enlarged text, and exact at the
/// sample points.
const CATMULL_ROM: Kernel = Kernel {
    f: |x| {
        let x = x.abs();
        if x < 1.0 {
            (1.5 * x - 2.5) * x * x + 1.0
        } else if x < 2.0 {
            ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0
        } else {
            0.0
        }
    },
    radius: 2.0,
};

/// Hermite (B = 0, C = 0): never negative, so shrinking doesn't ring.
const HERMITE: Kernel = Kernel {
    f: |x| {
        let x = x.abs();
        if x < 1.0 {
            (2.0 * x - 3.0) * x * x + 1.0
        } else {
            0.0
        }
    },
    radius: 1.0,
};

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
        let kernel = if step > 1.0 { &HERMITE } else { &CATMULL_ROM };
        // When shrinking, widen the filter so every source pixel counts
        let filter_scale = step.max(1.0);
        let radius = kernel.radius * filter_scale;
        let pixels = (0..out)
            .map(|i| {
                let center = source.start + (i as f64 + 0.5) * step;
                let first = ((center - radius).floor().max(0.0) as usize).min(length);
                let last = ((center + radius).ceil().max(0.0) as usize).min(length);
                let mut weights: Vec<f64> = (first..last)
                    .map(|j| (kernel.f)((j as f64 + 0.5 - center) / filter_scale))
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

/// Scales the `source` part of a premultiplied RGBA image to `size`. The result is
/// premultiplied too.
pub(crate) fn resample(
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
            // Catmull-Rom overshoots near edges; premultiplied colour can't exceed alpha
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

    #[test]
    fn shrinking_keeps_flat_colour() {
        let flat = image(40, 30, |_, _| [40, 80, 120, 200]);
        let out = resample(&flat, source(0.0, 0.0, 40.0, 30.0), (7, 5).into());
        assert!(out.chunks(4).all(|p| p == [40, 80, 120, 200]));
    }

    #[test]
    fn shrinking_doesnt_ring() {
        // A white line on grey, shrunk 4×: Catmull-Rom would make the
        // pixels next to the line darker than the background
        let line = image(64, 4, |x, _| {
            if (28..32).contains(&x) {
                [255; 4]
            } else {
                [128, 128, 128, 255]
            }
        });
        let out = resample(&line, source(0.0, 0.0, 64.0, 4.0), (16, 1).into());
        let row: Vec<u8> = out.chunks(4).map(|p| p[0]).collect();
        assert!(row.iter().all(|&v| v >= 128), "{row:?}");
        assert!(row[7] > 128);
    }
}
