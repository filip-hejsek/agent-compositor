use smithay::{
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::wayland_server::DisplayHandle,
    utils::{Logical, Physical, Rectangle, Size, Transform},
};

use crate::Tessera;

/// Creates a virtual output (there is no real screen behind it) and advertises it to clients.
///
/// `size` is in pixels, and `scale` an integer scale.
pub(crate) fn create_virtual_output(
    dh: &DisplayHandle,
    name: &str,
    size: Size<i32, Physical>,
    scale: i32,
) -> Output {
    let mode = Mode {
        size,
        refresh: 60_000,
    };

    let output = Output::new(
        name.to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "agent-compositor".into(),
            model: "Virtual output".into(),
            serial_number: "Unknown".into(),
        },
    );
    let _global = output.create_global::<Tessera>(dh);
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        Some(Scale::Integer(scale)),
        Some((0, 0).into()),
    );
    output.set_preferred(mode);

    output
}

/// The output's area in logical coordinates, with its top-left corner at (0, 0).
pub(crate) fn logical_rect(output: &Output) -> Rectangle<i32, Logical> {
    let size = output
        .current_mode()
        .map(|mode| output.current_transform().transform_size(mode.size))
        .unwrap_or_default()
        .to_f64()
        .to_logical(output.current_scale().fractional_scale())
        .to_i32_ceil();
    Rectangle::from_size(size)
}
