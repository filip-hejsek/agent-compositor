//! Compositor settings ([`Config`]).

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
}

impl Default for Config {
    /// A 1280×720 output at scale 1.
    fn default() -> Self {
        Self {
            output_size: (1280, 720).into(),
            scale: 1,
        }
    }
}

impl Config {
    /// The output's size in pixels: its logical size times its scale.
    pub fn pixel_size(&self) -> Size<i32, Physical> {
        self.output_size.to_physical(self.scale)
    }
}
