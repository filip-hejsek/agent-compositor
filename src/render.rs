use smithay::{
    backend::renderer::{
        ImportAll, Renderer, Texture,
        damage::{Error as OutputDamageTrackerError, OutputDamageTracker, RenderOutputResult},
        element::{AsRenderElements, surface::WaylandSurfaceRenderElement},
    },
    desktop::Window,
    output::Output,
    utils::Point,
};

/// Renders one window (with its subsurfaces and popups) into `framebuffer`.
///
/// The top-left corner of the window geometry (which excludes client-side shadows) lands
/// at (0, 0) of the framebuffer. `age` is the framebuffer's buffer age for the damage
/// tracker: 0 if its contents are unknown, so everything is drawn, or 1 if it holds the
/// tracker's previous render, so only what changed since is.
///
/// Works with any Smithay renderer (e.g. `PixmanRenderer` for CPU rendering to memory,
/// or `GlesRenderer`).
pub(crate) fn render_window<'d, R>(
    output: &Output,
    window: &Window,
    renderer: &mut R,
    framebuffer: &mut R::Framebuffer<'_>,
    damage_tracker: &'d mut OutputDamageTracker,
    age: usize,
) -> Result<RenderOutputResult<'d>, OutputDamageTrackerError<R::Error>>
where
    R: Renderer + ImportAll,
    R::TextureId: Clone + Texture + 'static,
{
    let scale = output.current_scale().fractional_scale().into();
    let location = (Point::default() - window.geometry().loc).to_physical_precise_round(scale);

    let elements: Vec<WaylandSurfaceRenderElement<R>> =
        window.render_elements(renderer, location, scale, 1.0);
    let result = damage_tracker.render_output(renderer, framebuffer, age, &elements, [0.0; 4])?;

    Ok(result)
}
