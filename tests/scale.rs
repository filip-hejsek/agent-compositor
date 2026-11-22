//! At output scale 2, a screenshot too large for the image limits is scaled down,
//! and pointer positions in it map back to the right place in the window.

mod common;

use agent_compositor::{Config, ImageLimits};
use common::{Harness, Received};
use wayland_client::protocol::{
    wl_output::{self, WlOutput},
    wl_pointer,
    wl_seat::WlSeat,
};

/// The window's size in logical pixels; its buffer is twice that.
const WIDTH: i32 = 800;
const HEIGHT: i32 = 500;

#[test]
fn scaled_down_screenshots_map_positions() {
    let config = Config {
        scale: 2,
        ..Default::default()
    };
    let mut harness = Harness::with_config(config);
    let mut client = harness.connect();
    let _output: WlOutput = client.bind(2..=4);
    let seat: WlSeat = client.bind(1..=7);
    let _pointer = seat.get_pointer(&client.qh, ());
    let window = harness.create_window(&mut client);
    let id = window.id;

    let scales: Vec<_> = (client.take_received().into_iter())
        .filter_map(|received| match received {
            Received::Output(_, wl_output::Event::Scale { factor }) => Some(factor),
            _ => None,
        })
        .collect();
    assert_eq!(scales, [2]);

    // A solid red buffer at scale 2
    let buffer = client.solid_buffer(2 * WIDTH, 2 * HEIGHT, 0xff0000);
    window.surface.set_buffer_scale(2);
    window.surface.attach(Some(&buffer), 0, 0);
    window.surface.damage(0, 0, WIDTH, HEIGHT);
    window.surface.commit();
    harness.roundtrip(&mut client);

    let screenshot = harness.state.screenshot(id).unwrap();
    assert_eq!(screenshot.full_size, (2 * WIDTH, 2 * HEIGHT).into());
    let image = &screenshot.image;
    let size = (image.width as i32, image.height as i32).into();
    assert!(ImageLimits::default().allows(size));
    assert!(image.width < 2 * WIDTH as u32);
    assert_eq!(harness.state.screenshot_size(id), Some(size));
    let middle = ((image.height / 2 * image.width + image.width / 2) * 4) as usize;
    assert_eq!(&image.pixels[middle..middle + 4], &[255, 0, 0, 255]);

    // Positions in the image map to logical positions in the window, and back
    let position = (image.width as f64 * 0.75, image.height as f64 * 0.25);
    harness.state.pointer_move(id, position.into()).unwrap();
    let back = harness.state.pointer_position(id).unwrap();
    assert!((back.x - position.0).abs() < 1e-6 && (back.y - position.1).abs() < 1e-6);
    let outside = (image.width as f64, 0.0);
    assert!(harness.state.pointer_move(id, outside.into()).is_err());

    harness.roundtrip(&mut client);
    let (x, y) = (client.take_received().into_iter().rev())
        .find_map(|received| match received {
            Received::Pointer(
                _,
                wl_pointer::Event::Enter {
                    surface_x,
                    surface_y,
                    ..
                },
            )
            | Received::Pointer(
                _,
                wl_pointer::Event::Motion {
                    surface_x,
                    surface_y,
                    ..
                },
            ) => Some((surface_x, surface_y)),
            _ => None,
        })
        .expect("no motion");
    assert!((x - WIDTH as f64 * 0.75).abs() < 1e-6, "x = {x}");
    assert!((y - HEIGHT as f64 * 0.25).abs() < 1e-6, "y = {y}");
}
