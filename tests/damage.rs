//! Commits are reported as events once turned on: each with its surface, window,
//! buffer and exactly the damage the client sent with it. Synchronized subsurfaces'
//! commits are reported when their parent's commit applies them.

mod common;

use std::time::Duration;

use agent_compositor::{
    BufferChange, Commit, Config, Damage, FrameClock, SurfaceBuffer, SurfaceRole, WindowId,
};
use common::{Harness, TestClient};
use smithay::{
    reexports::wayland_server::Resource,
    utils::{Rectangle, Transform},
};
use wayland_client::{
    Proxy,
    protocol::{wl_subcompositor::WlSubcompositor, wl_surface::WlSurface},
};

fn rect<Kind>(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Kind> {
    Rectangle::new((x, y).into(), (w, h).into())
}

/// Whether a reported commit is of a client's surface.
fn is_of(commit: &Commit, surface: &WlSurface) -> bool {
    commit.surface.id().protocol_id() == surface.id().protocol_id()
}

/// The one commit reported since the last call.
fn only_commit(harness: &mut Harness) -> Commit {
    let mut commits = harness.take_commits();
    assert_eq!(commits.len(), 1, "{commits:?}");
    commits.pop().unwrap()
}

fn buffer(width: i32, height: i32, scale: i32) -> Option<SurfaceBuffer> {
    Some(SurfaceBuffer {
        size: (width, height).into(),
        scale,
        transform: Transform::Normal,
        viewport: None,
    })
}

#[test]
fn commits_are_reported_with_their_damage() {
    let mut harness = Harness::new();
    harness.state.report_commits(true);
    let mut client = harness.connect();
    let window = harness.create_window(&mut client);
    let surface = &window.surface;

    // The initial commit, without a buffer
    let commit = only_commit(&mut harness);
    assert!(is_of(&commit, surface));
    assert_eq!(commit.role, SurfaceRole::Toplevel);
    assert_eq!(commit.window, Some(window.id));
    assert_eq!(commit.buffer, BufferChange::Kept);
    assert_eq!(commit.current_buffer, None);
    assert_eq!(commit.damage, []);

    // Both kinds of damage, in order, and in surface coordinates
    let pixels = client.solid_buffer(200, 100, 0xffffff);
    surface.set_buffer_scale(2);
    surface.attach(Some(&pixels), 0, 0);
    surface.damage(10, 20, 30, 5);
    surface.damage_buffer(3, 3, 3, 3);
    surface.commit();
    harness.roundtrip(&mut client);
    let commit = only_commit(&mut harness);
    assert_eq!(commit.buffer, BufferChange::Attached);
    assert_eq!(commit.current_buffer, buffer(200, 100, 2));
    assert_eq!(
        commit.damage,
        [
            Damage::Surface(rect(10, 20, 30, 5)),
            Damage::Buffer(rect(3, 3, 3, 3))
        ]
    );
    assert_eq!(
        commit.surface_damage(),
        [rect(10, 20, 30, 5), rect(1, 1, 2, 2)]
    );

    // Damage without a buffer is reported with its own commit, and not again with
    // the next one
    surface.damage(0, 0, 5, 5);
    surface.commit();
    harness.roundtrip(&mut client);
    let commit = only_commit(&mut harness);
    assert_eq!(commit.buffer, BufferChange::Kept);
    assert_eq!(commit.current_buffer, buffer(200, 100, 2));
    assert_eq!(commit.damage, [Damage::Surface(rect(0, 0, 5, 5))]);
    surface.attach(Some(&pixels), 0, 0);
    surface.damage(1, 1, 1, 1);
    surface.commit();
    harness.roundtrip(&mut client);
    assert_eq!(
        only_commit(&mut harness).damage,
        [Damage::Surface(rect(1, 1, 1, 1))]
    );

    // Removing the buffer
    surface.attach(None, 0, 0);
    surface.commit();
    harness.roundtrip(&mut client);
    let commit = only_commit(&mut harness);
    assert_eq!(commit.buffer, BufferChange::Removed);
    assert_eq!(commit.current_buffer, None);

    // Not reported once turned off
    harness.state.report_commits(false);
    surface.commit();
    harness.roundtrip(&mut client);
    assert_eq!(harness.take_commits(), []);
}

/// A subsurface of `parent`, with a 10×10 buffer attached but not committed.
fn subsurface(
    client: &mut TestClient,
    parent: &WlSurface,
) -> (
    WlSurface,
    wayland_client::protocol::wl_subsurface::WlSubsurface,
) {
    let subcompositor: WlSubcompositor = client.bind(1..=1);
    let surface = client.compositor().create_surface(&client.qh, ());
    let subsurface = subcompositor.get_subsurface(&surface, parent, &client.qh, ());
    let pixels = client.solid_buffer(10, 10, 0xff0000);
    surface.attach(Some(&pixels), 0, 0);
    (surface, subsurface)
}

#[test]
fn subsurface_commits_are_reported_when_applied() {
    let mut harness = Harness::new();
    harness.state.report_commits(true);
    let mut client = harness.connect();
    let window = harness.create_window(&mut client);
    harness.take_commits();

    // Synchronized (the default): two commits, applied by the parent's
    let (child, _subsurface) = subsurface(&mut client, &window.surface);
    child.damage(0, 0, 10, 10);
    child.commit();
    child.damage(2, 2, 1, 1);
    child.commit();
    harness.roundtrip(&mut client);
    assert_eq!(harness.take_commits(), []);
    window.surface.commit();
    harness.roundtrip(&mut client);
    let commits = harness.take_commits();
    let summary: Vec<_> = (commits.iter())
        .map(|c| (is_of(c, &child), c.role, c.window, c.buffer))
        .collect();
    let in_window = Some(window.id);
    assert_eq!(
        summary,
        [
            (false, SurfaceRole::Toplevel, in_window, BufferChange::Kept),
            (
                true,
                SurfaceRole::Subsurface,
                in_window,
                BufferChange::Attached
            ),
        ]
    );
    assert_eq!(
        commits[1].damage,
        [
            Damage::Surface(rect(0, 0, 10, 10)),
            Damage::Surface(rect(2, 2, 1, 1))
        ]
    );
    assert_eq!(commits[1].current_buffer, buffer(10, 10, 1));

    // Desynchronized: reported at once, alone
    let (child, subsurface) = subsurface(&mut client, &window.surface);
    subsurface.set_desync();
    child.commit();
    harness.roundtrip(&mut client);
    let commit = only_commit(&mut harness);
    assert!(is_of(&commit, &child));
    assert_eq!(commit.window, Some(window.id));
}

#[test]
fn surfaces_without_a_window_are_reported_too() {
    let mut harness = Harness::new();
    harness.state.report_commits(true);
    let mut client = harness.connect();
    let surface = client.compositor().create_surface(&client.qh, ());
    surface.commit();
    harness.roundtrip(&mut client);
    let commit = only_commit(&mut harness);
    assert!(is_of(&commit, &surface));
    assert_eq!(commit.role, SurfaceRole::Other(None));
    assert_eq!(commit.window, None::<WindowId>);
}

#[test]
fn popup_commits_are_timed_and_belong_to_their_window() {
    let config = Config {
        frame_clock: FrameClock::Manual,
        ..Default::default()
    };
    let mut harness = Harness::with_config(config);
    harness.state.report_commits(true);
    let mut client = harness.connect();
    let window = harness.create_window(&mut client);
    assert_eq!(only_commit(&mut harness).time, Duration::ZERO);

    harness.state.advance_clock(Duration::from_millis(250));
    let wm_base = client.wm_base();
    let compositor = client.compositor();
    let qh = &client.qh;
    let positioner = wm_base.create_positioner(qh, ());
    positioner.set_size(50, 50);
    positioner.set_anchor_rect(0, 0, 10, 10);
    let popup_surface = compositor.create_surface(qh, ());
    let popup_xdg_surface = wm_base.get_xdg_surface(&popup_surface, qh, ());
    let _popup = popup_xdg_surface.get_popup(Some(&window.xdg_surface), &positioner, qh, ());
    popup_surface.commit();
    harness.roundtrip(&mut client);
    let commit = only_commit(&mut harness);
    assert!(is_of(&commit, &popup_surface));
    assert_eq!(commit.role, SurfaceRole::Popup);
    assert_eq!(commit.window, Some(window.id));
    assert_eq!(commit.time, Duration::from_millis(250));
}
