//! A recorded window gets a frame after every commit that changed it, which redraws
//! only what was damaged (in window coordinates), so content changed without damage
//! stays old in it.

mod common;

use agent_compositor::{Event, Frame, WindowError, WindowId};
use common::Harness;
use smithay::utils::Rectangle;
use wayland_client::protocol::wl_subcompositor::WlSubcompositor;

const BLUE: [u8; 4] = [0, 0, 255, 255];
const RED: [u8; 4] = [255, 0, 0, 255];

fn frames(harness: &mut Harness) -> Vec<Frame> {
    (harness.take_events().into_iter())
        .filter_map(|event| match event {
            Event::Frame(frame) => Some(frame),
            _ => None,
        })
        .collect()
}

fn only_frame(harness: &mut Harness) -> Frame {
    let mut frames = frames(harness);
    assert_eq!(frames.len(), 1, "{frames:?}");
    frames.pop().unwrap()
}

#[test]
fn recorded_windows_get_frames_with_damage() {
    let mut harness = Harness::new();
    assert_eq!(
        harness.state.record_window(WindowId(1), true),
        Err(WindowError::NoSuchWindow(WindowId(1)))
    );
    let mut client = harness.connect();
    let window = harness.create_window(&mut client);
    harness.state.record_window(window.id, true).unwrap();
    let surface = &window.surface;

    // The first frame is all damage
    let blue = client.solid_buffer(100, 80, 0x0000ff);
    surface.attach(Some(&blue), 0, 0);
    surface.damage(0, 0, 100, 80);
    surface.commit();
    harness.roundtrip(&mut client);
    let frame = only_frame(&mut harness);
    assert_eq!(frame.window, window.id);
    assert_eq!(
        frame.damage,
        [Rectangle::new((0, 0).into(), (100, 80).into())]
    );
    assert_eq!((frame.image.width, frame.image.height), (100, 80));
    assert_eq!(frame.image.pixel(50, 40), BLUE);

    // Only the damaged part is redrawn, though the whole buffer is red
    let red = client.solid_buffer(100, 80, 0xff0000);
    surface.attach(Some(&red), 0, 0);
    surface.damage(20, 30, 10, 5);
    surface.commit();
    harness.roundtrip(&mut client);
    let frame = only_frame(&mut harness);
    assert_eq!(
        frame.damage,
        [Rectangle::new((20, 30).into(), (10, 5).into())]
    );
    assert_eq!(frame.image.pixel(25, 32), RED);
    assert_eq!(frame.image.pixel(5, 5), BLUE);
    // A screenshot draws everything
    assert_eq!(
        harness.state.screenshot(window.id).unwrap().pixel(5, 5),
        RED
    );

    // A commit that changes nothing has no frame
    surface.commit();
    harness.roundtrip(&mut client);
    assert_eq!(frames(&mut harness), []);

    // A subsurface's commit is a frame of its window, damaged where it is. Adding it
    // damages the whole window, since the window's surface moved down in the stack
    let subcompositor: WlSubcompositor = client.bind(1..=1);
    let child = client.compositor().create_surface(&client.qh, ());
    let subsurface = subcompositor.get_subsurface(&child, surface, &client.qh, ());
    subsurface.set_position(50, 40);
    subsurface.set_desync();
    let small_red = client.solid_buffer(10, 10, 0xff0000);
    child.attach(Some(&small_red), 0, 0);
    child.damage(0, 0, 10, 10);
    child.commit();
    surface.commit();
    harness.roundtrip(&mut client);
    let frame = only_frame(&mut harness);
    assert_eq!(frame.image.pixel(55, 45), RED);
    let small_blue = client.solid_buffer(10, 10, 0x0000ff);
    child.attach(Some(&small_blue), 0, 0);
    child.damage(1, 1, 2, 2);
    child.commit();
    harness.roundtrip(&mut client);
    let frame = only_frame(&mut harness);
    assert_eq!(
        frame.damage,
        [Rectangle::new((51, 41).into(), (2, 2).into())]
    );
    assert_eq!(frame.image.pixel(52, 42), BLUE);

    // Not once recording stopped
    harness.state.record_window(window.id, false).unwrap();
    surface.attach(Some(&blue), 0, 0);
    surface.damage(0, 0, 100, 80);
    surface.commit();
    harness.roundtrip(&mut client);
    assert_eq!(frames(&mut harness), []);
}
