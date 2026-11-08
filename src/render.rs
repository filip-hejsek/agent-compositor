use std::time::Duration;

use smithay::{
    backend::renderer::{
        ImportAll, Renderer, Texture,
        damage::{Error as OutputDamageTrackerError, OutputDamageTracker, RenderOutputResult},
        element::{AsRenderElements, surface::WaylandSurfaceRenderElement},
    },
    desktop::Window,
    utils::Point,
};

use crate::Tessera;

/// Renders one window (with its subsurfaces and popups) into `framebuffer`, then sends
/// frame callbacks so the client knows it can draw its next frame.
///
/// The top-left corner of the window geometry (which excludes client-side shadows) lands
/// at (0, 0) of the framebuffer.
///
/// Works with any Smithay renderer (e.g. `PixmanRenderer` for CPU rendering to memory,
/// or `GlesRenderer`).
#[allow(dead_code)] // Not called until a renderer is set up.
pub fn render_window<'d, R>(
    state: &Tessera,
    window: &Window,
    renderer: &mut R,
    framebuffer: &mut R::Framebuffer<'_>,
    damage_tracker: &'d mut OutputDamageTracker,
) -> Result<RenderOutputResult<'d>, OutputDamageTrackerError<R::Error>>
where
    R: Renderer + ImportAll,
    R::TextureId: Clone + Texture + 'static,
{
    let output = &state.output;
    let scale = output.current_scale().fractional_scale().into();
    let location = (Point::default() - window.geometry().loc).to_physical_precise_round(scale);

    let elements: Vec<WaylandSurfaceRenderElement<R>> =
        window.render_elements(renderer, location, scale, 1.0);
    let result = damage_tracker.render_output(renderer, framebuffer, 0, &elements, [0.0, 0.0, 0.0, 0.0])?;

    window.send_frame(
        output,
        state.start_time.elapsed(),
        Some(Duration::ZERO),
        |_, _| Some(output.clone()),
    );

    Ok(result)
}
