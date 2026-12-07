//! Dismissing a window's popups (`Tessera::dismiss_popups`).

mod common;

use agent_compositor::{WindowError, WindowId};
use common::{Harness, Received};
use wayland_client::Proxy;
use wayland_protocols::xdg::shell::client::xdg_popup;

#[test]
fn dismissing_sends_popup_done_topmost_first() {
    let mut harness = Harness::new();
    let mut client = harness.connect();
    let window = harness.create_window(&mut client);
    let has_popups = |harness: &Harness| harness.state.window_info(window.id).unwrap().has_popups;
    assert_eq!(harness.state.dismiss_popups(window.id), Ok(0));

    // A menu with a submenu
    let wm_base = client.wm_base();
    let compositor = client.compositor();
    let qh = &client.qh;
    let positioner = wm_base.create_positioner(qh, ());
    positioner.set_size(50, 50);
    positioner.set_anchor_rect(0, 0, 10, 10);
    let menu_surface = compositor.create_surface(qh, ());
    let menu_xdg_surface = wm_base.get_xdg_surface(&menu_surface, qh, ());
    let menu = menu_xdg_surface.get_popup(Some(&window.xdg_surface), &positioner, qh, ());
    menu_surface.commit();
    let submenu_surface = compositor.create_surface(qh, ());
    let submenu_xdg_surface = wm_base.get_xdg_surface(&submenu_surface, qh, ());
    let submenu = submenu_xdg_surface.get_popup(Some(&menu_xdg_surface), &positioner, qh, ());
    submenu_surface.commit();
    harness.roundtrip(&mut client);
    assert!(has_popups(&harness));
    client.take_received();

    assert_eq!(harness.state.dismiss_popups(window.id), Ok(2));
    harness.roundtrip(&mut client);
    let done: Vec<_> = (client.take_received().into_iter())
        .filter_map(|received| match received {
            Received::Popup(popup, xdg_popup::Event::PopupDone) => Some(popup.id()),
            _ => None,
        })
        .collect();
    assert_eq!(done, [submenu.id(), menu.id()]);

    // They stay until the app destroys them
    assert!(has_popups(&harness));
    submenu.destroy();
    submenu_xdg_surface.destroy();
    submenu_surface.destroy();
    menu.destroy();
    menu_xdg_surface.destroy();
    menu_surface.destroy();
    harness.roundtrip(&mut client);
    assert!(!has_popups(&harness));
    assert_eq!(harness.state.dismiss_popups(window.id), Ok(0));
}

#[test]
fn dismissing_in_a_missing_window_fails() {
    let mut harness = Harness::new();
    assert_eq!(
        harness.state.dismiss_popups(WindowId(7)),
        Err(WindowError::NoSuchWindow(WindowId(7)))
    );
}
