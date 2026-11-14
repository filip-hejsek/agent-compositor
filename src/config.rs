//! Compositor settings ([`Config`]) and size limits for images ([`ImageLimits`]).

use smithay::utils::{Logical, Physical, Size};

/// Settings for [`Tessera::new`](crate::Tessera::new).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// The output's size in logical pixels, the largest a window can be.
    pub output_size: Size<i32, Logical>,
    /// The output's scale: pixels per logical pixel, which clients draw their buffers
    /// at. Only integer scales: fractional ones would need `wp_fractional_scale_v1`
    /// and `wp_viewporter`.
    pub scale: i32,
    /// Screenshots and zoomed images larger than this are scaled down.
    pub image_limits: ImageLimits,
}

impl Default for Config {
    /// A 1280×720 output at scale 1, with [`ImageLimits::default`].
    fn default() -> Self {
        Self {
            output_size: (1280, 720).into(),
            scale: 1,
            image_limits: ImageLimits::default(),
        }
    }
}

impl Config {
    /// The output's size in pixels: its logical size times its scale.
    pub fn pixel_size(&self) -> Size<i32, Physical> {
        self.output_size.to_physical(self.scale)
    }
}

/// The largest images the agent gets, after the Claude API's limits for images.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageLimits {
    /// The most pixels on an image's longer edge.
    pub max_edge: u32,
    /// The most image tokens, counted as ⌈width / 28⌉ × ⌈height / 28⌉.
    pub max_tokens: u32,
}

impl Default for ImageLimits {
    /// At most 1568 pixels on the long edge and 1450 tokens (about 1.14 megapixels),
    /// within the limits of all current and earlier Claude models.
    fn default() -> Self {
        Self {
            max_edge: 1568,
            max_tokens: 1450,
        }
    }
}

/// The side of the square of pixels counted as one image token.
const TOKEN_SIDE: u64 = 28;

impl ImageLimits {
    /// The image tokens of an image of a size.
    pub fn tokens(size: Size<i32, Physical>) -> u64 {
        let tiles = |length: i32| (length.max(0) as u64).div_ceil(TOKEN_SIDE);
        tiles(size.w) * tiles(size.h)
    }

    /// Whether an image of a size is within the limits.
    pub fn allows(&self, size: Size<i32, Physical>) -> bool {
        size.w.max(size.h) as u64 <= self.max_edge as u64
            && Self::tokens(size) <= self.max_tokens as u64
    }

    /// The size to scale an image of `size` down to, to be within the limits, with
    /// the aspect ratio kept as near as whole pixels allow. Images within the limits
    /// keep their size; none is enlarged, and none gets smaller than 1×1.
    pub fn fit(&self, size: Size<i32, Physical>) -> Size<i32, Physical> {
        if size.w < 1 || size.h < 1 || self.allows(size) {
            return size;
        }
        let (w, h) = (size.w as f64, size.h as f64);
        let long = w.max(h);
        // The long edge's limit, and an estimate from the token budget that ignores
        // rounding up to whole tokens, so it may still be a bit too large
        let by_edge = self.max_edge as f64 / long;
        let by_tokens =
            (self.max_tokens as f64 * (TOKEN_SIDE * TOKEN_SIDE) as f64 / (w * h)).sqrt();
        let mut long_edge = (long * by_edge.min(by_tokens).min(1.0)).floor() as i32;
        loop {
            let factor = long_edge as f64 / long;
            let scaled = |length: f64| ((length * factor).round() as i32).max(1);
            let fitted = (scaled(w), scaled(h)).into();
            if long_edge <= 1 || self.allows(fitted) {
                return fitted;
            }
            long_edge -= 1;
        }
    }

    /// The size to scale an image of `size` to, to fill `max` with the aspect ratio
    /// kept, and the factor, never more than `max_factor`, then scaled down to be
    /// within the limits. The factor is relative to `size`.
    pub(crate) fn fit_into(
        &self,
        size: Size<i32, Physical>,
        max: Size<i32, Physical>,
        max_factor: f64,
    ) -> (Size<i32, Physical>, f64) {
        let factor = (max.w as f64 / size.w as f64)
            .min(max.h as f64 / size.h as f64)
            .min(max_factor);
        let scaled = |length: i32| ((length as f64 * factor).round() as i32).clamp(1, i32::MAX);
        let enlarged: Size<i32, Physical> = (scaled(size.w), scaled(size.h)).into();
        let fitted = self.fit(enlarged);
        let factor = if fitted == enlarged {
            factor
        } else {
            factor * fitted.w as f64 / enlarged.w as f64
        };
        (fitted, factor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fit(limits: ImageLimits, w: i32, h: i32) -> (i32, i32) {
        let size = limits.fit((w, h).into());
        assert!(limits.allows(size) || size == (1, 1).into(), "{size:?}");
        (size.w, size.h)
    }

    #[test]
    fn tokens() {
        assert_eq!(ImageLimits::tokens((1280, 720).into()), 46 * 26);
        assert_eq!(ImageLimits::tokens((28, 28).into()), 1);
        assert_eq!(ImageLimits::tokens((29, 1).into()), 2);
    }

    #[test]
    fn fits() {
        let limits = ImageLimits::default();
        // The default output's screenshots stay as they are
        assert_eq!(fit(limits, 1280, 720), (1280, 720));
        assert_eq!(fit(limits, 300, 200), (300, 200));
        // Never enlarged
        assert_eq!(fit(limits, 1, 1), (1, 1));
        // The token budget limits 16:9; the result is as large as it can be
        let (w, h) = fit(limits, 2560, 1440);
        assert!(w <= 1568 && (w as f64 / h as f64 - 16.0 / 9.0).abs() < 0.01);
        let larger = (w + 1, ((w + 1) as f64 * 9.0 / 16.0).round() as i32).into();
        assert!(!limits.allows(larger));
        // The long edge limits long, thin images
        assert_eq!(fit(limits, 3136, 100), (1568, 50));
        assert_eq!(fit(limits, 100, 3136), (50, 1568));
        // Extreme shapes keep at least a pixel
        assert_eq!(fit(limits, 100_000, 1), (1568, 1));

        let large = ImageLimits {
            max_edge: 2576,
            max_tokens: 4784,
        };
        assert_eq!(fit(large, 2560, 1440), (2560, 1440));
        assert_eq!(fit(large, 3840, 2160).0, 2576);

        let tiny = ImageLimits {
            max_edge: 10,
            max_tokens: 1,
        };
        assert_eq!(fit(tiny, 1000, 1000), (10, 10));
        assert_eq!(fit(tiny, 1000, 500), (10, 5));
    }

    #[test]
    fn fits_into() {
        let limits = ImageLimits::default();
        let max = (1280, 720).into();
        let fit_into = |w, h| limits.fit_into((w, h).into(), max, 8.0);
        // Wide regions fit the width, tall ones the height
        assert_eq!(fit_into(320, 90), ((1280, 360).into(), 4.0));
        assert_eq!(fit_into(160, 180), ((640, 720).into(), 4.0));
        // At most the largest factor
        assert_eq!(fit_into(10, 5), ((80, 40).into(), 8.0));
        assert_eq!(fit_into(1280, 720), ((1280, 720).into(), 1.0));
        let (size, factor) = fit_into(300, 100);
        assert_eq!(size, (1280, 427).into());
        assert!((factor - 1280.0 / 300.0).abs() < 1e-9);
        // Larger than `max` shrinks
        assert_eq!(fit_into(2560, 1440), ((1280, 720).into(), 0.5));
        // Within the limits even when `max` is larger
        let (size, factor) = limits.fit_into((640, 360).into(), (2560, 1440).into(), 8.0);
        assert!(limits.allows(size));
        assert!((factor - size.w as f64 / 640.0).abs() < 1e-9);
    }
}
