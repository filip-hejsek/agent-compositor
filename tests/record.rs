//! A recorded window gets a frame after every commit that changed it, which redraws
//! only what was damaged (in window coordinates), so content changed without damage
//! stays old in it. Changes without a commit, such as a popup or subsurface
//! destroyed, get a frame after the requests that made them.

mod common;

use agent_compositor::{Event, Frame, WindowError, WindowId};
use common::{Harness, TestClient, TestWindow};
use smithay::utils::Rectangle;
use wayland_client::protocol::wl_subcompositor::WlSubcompositor;
use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor, Gravity};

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

/// Creates a recorded window showing a blue buffer, and takes its first frame.
fn recorded_blue_window(harness: &mut Harness, client: &mut TestClient) -> TestWindow {
    let window = harness.create_window(client);
    harness.state.record_window(window.id, true).unwrap();
    let blue = client.solid_buffer(100, 80, 0x0000ff);
    window.surface.attach(Some(&blue), 0, 0);
    window.surface.damage(0, 0, 100, 80);
    window.surface.commit();
    harness.roundtrip(client);
    only_frame(harness);
    window
}

#[test]
fn destroyed_popups_get_a_frame_without_a_commit() {
    let mut harness = Harness::new();
    let mut client = harness.connect();
    let window = recorded_blue_window(&mut harness, &mut client);

    // A red popup at (20, 20), inside the window
    let (wm_base, compositor) = (client.wm_base(), client.compositor());
    let qh = &client.qh;
    let positioner = wm_base.create_positioner(qh, ());
    positioner.set_size(50, 50);
    positioner.set_anchor_rect(10, 10, 10, 10);
    positioner.set_anchor(Anchor::BottomRight);
    positioner.set_gravity(Gravity::BottomRight);
    let popup_surface = compositor.create_surface(qh, ());
    let popup_xdg_surface = wm_base.get_xdg_surface(&popup_surface, qh, ());
    let popup = popup_xdg_surface.get_popup(Some(&window.xdg_surface), &positioner, qh, ());
    popup_surface.commit();
    harness.roundtrip(&mut client);
    let red = client.solid_buffer(50, 50, 0xff0000);
    popup_surface.attach(Some(&red), 0, 0);
    popup_surface.damage(0, 0, 50, 50);
    popup_surface.commit();
    harness.roundtrip(&mut client);
    let frame = only_frame(&mut harness);
    assert_eq!(frame.image.pixel(30, 30), RED);

    // Destroying it is a frame, though nothing committed
    popup.destroy();
    popup_xdg_surface.destroy();
    harness.roundtrip(&mut client);
    let frame = only_frame(&mut harness);
    assert_eq!(frame.window, window.id);
    // The whole window, since its surface moved up in the stack
    assert_eq!(
        frame.damage,
        [Rectangle::new((0, 0).into(), (100, 80).into())]
    );
    assert_eq!(frame.image.pixel(30, 30), BLUE);

    // Requests that change nothing have no frame
    popup_surface.destroy();
    harness.roundtrip(&mut client);
    assert_eq!(frames(&mut harness), []);
}

#[test]
fn destroyed_subsurfaces_get_a_frame_without_a_commit() {
    let mut harness = Harness::new();
    let mut client = harness.connect();
    let surface = recorded_blue_window(&mut harness, &mut client).surface;
    let subcompositor: WlSubcompositor = client.bind(1..=1);
    let add_red_subsurface = |client: &mut TestClient, x, y| {
        let child = client.compositor().create_surface(&client.qh, ());
        let subsurface = subcompositor.get_subsurface(&child, &surface, &client.qh, ());
        subsurface.set_position(x, y);
        let red = client.solid_buffer(10, 10, 0xff0000);
        child.attach(Some(&red), 0, 0);
        child.damage(0, 0, 10, 10);
        child.commit();
        surface.commit();
        (child, subsurface)
    };

    // Destroying the subsurface object unmaps the surface
    let (child, subsurface) = add_red_subsurface(&mut client, 50, 40);
    harness.roundtrip(&mut client);
    assert_eq!(only_frame(&mut harness).image.pixel(55, 45), RED);
    subsurface.destroy();
    harness.roundtrip(&mut client);
    assert_eq!(only_frame(&mut harness).image.pixel(55, 45), BLUE);
    child.destroy();
    harness.roundtrip(&mut client);
    assert_eq!(frames(&mut harness), []);

    // So does destroying the surface. One that stuck out of the window made it
    // larger, so the window shrinks back
    let (child, _subsurface) = add_red_subsurface(&mut client, 95, 75);
    harness.roundtrip(&mut client);
    let frame = only_frame(&mut harness);
    assert_eq!((frame.image.width, frame.image.height), (105, 85));
    child.destroy();
    harness.roundtrip(&mut client);
    let frame = only_frame(&mut harness);
    assert_eq!((frame.image.width, frame.image.height), (100, 80));
    assert_eq!(frame.image.pixel(97, 77), BLUE);

    // A change followed by a commit is in the commit's frame only
    let (_child, subsurface) = add_red_subsurface(&mut client, 50, 40);
    harness.roundtrip(&mut client);
    only_frame(&mut harness);
    subsurface.destroy();
    surface.commit();
    harness.roundtrip(&mut client);
    assert_eq!(only_frame(&mut harness).image.pixel(55, 45), BLUE);
}

#[test]
fn recording_starts_at_a_commit() {
    let mut harness = Harness::new();
    let mut client = harness.connect();
    let window = harness.create_window(&mut client);
    let blue = client.solid_buffer(100, 80, 0x0000ff);
    window.surface.attach(Some(&blue), 0, 0);
    window.surface.commit();
    harness.roundtrip(&mut client);

    // Recording a window that shows something, its first frame waits for a commit,
    // not just any requests
    harness.state.record_window(window.id, true).unwrap();
    client.compositor().create_surface(&client.qh, ());
    harness.roundtrip(&mut client);
    assert_eq!(frames(&mut harness), []);
    window.surface.commit();
    harness.roundtrip(&mut client);
    assert_eq!(only_frame(&mut harness).image.pixel(5, 5), BLUE);
}
