//! Commits on all surfaces of a window count for it, including nested popups.

mod common;

use common::Harness;

#[test]
fn popup_commits_count_for_their_window() {
    let mut harness = Harness::new();
    let mut client = harness.connect();
    let window = harness.create_window(&mut client);
    let count = |harness: &Harness| harness.state.commits(window.id).unwrap().count;
    assert_eq!(count(&harness), 1);

    let wm_base = client.wm_base();
    let compositor = client.compositor();
    let qh = &client.qh;
    let positioner = wm_base.create_positioner(qh, ());
    positioner.set_size(50, 50);
    positioner.set_anchor_rect(0, 0, 10, 10);

    // A popup commits twice: once to get configured, once after acknowledging it
    let popup_surface = compositor.create_surface(qh, ());
    let popup_xdg_surface = wm_base.get_xdg_surface(&popup_surface, qh, ());
    let _popup = popup_xdg_surface.get_popup(Some(&window.xdg_surface), &positioner, qh, ());
    popup_surface.commit();
    harness.roundtrip(&mut client);
    popup_surface.commit();
    harness.roundtrip(&mut client);
    assert_eq!(count(&harness), 3);

    // A popup of the popup counts for the window too
    let qh = &client.qh;
    let nested_surface = compositor.create_surface(qh, ());
    let nested_xdg_surface = wm_base.get_xdg_surface(&nested_surface, qh, ());
    let _nested = nested_xdg_surface.get_popup(Some(&popup_xdg_surface), &positioner, qh, ());
    nested_surface.commit();
    harness.roundtrip(&mut client);
    assert_eq!(count(&harness), 4);
}
