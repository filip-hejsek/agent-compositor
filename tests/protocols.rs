//! Smaller protocols: xdg-foreign, xdg-dialog, cursor-shape, xdg-decoration,
//! viewporter and single-pixel-buffer.

mod common;

use agent_compositor::{Config, DecorationMode, Viewport};
use common::{Harness, Received, TestClient, TestWindow};
use smithay::input::pointer::{CursorIcon, CursorImageStatus};
use smithay::utils::Rectangle;
use wayland_client::{Proxy, WEnum, protocol::wl_pointer};
use wayland_protocols::{
    wp::cursor_shape::v1::client::{
        wp_cursor_shape_device_v1::Shape, wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
    },
    wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1,
    wp::viewporter::client::wp_viewporter::WpViewporter,
    xdg::decoration::zv1::client::{
        zxdg_decoration_manager_v1::ZxdgDecorationManagerV1, zxdg_toplevel_decoration_v1,
    },
    xdg::dialog::v1::client::xdg_wm_dialog_v1::XdgWmDialogV1,
    xdg::foreign::{
        zv1::client::{
            zxdg_exported_v1, zxdg_exporter_v1::ZxdgExporterV1, zxdg_imported_v1,
            zxdg_importer_v1::ZxdgImporterV1,
        },
        zv2::client::{
            zxdg_exported_v2, zxdg_exporter_v2::ZxdgExporterV2, zxdg_imported_v2,
            zxdg_importer_v2::ZxdgImporterV2,
        },
    },
};
use wayland_protocols_misc::server_decoration::client::{
    org_kde_kwin_server_decoration as kde_decoration,
    org_kde_kwin_server_decoration_manager::OrgKdeKwinServerDecorationManager,
};

/// Gives a window a 100×100 buffer.
fn draw(client: &mut TestClient, window: &TestWindow) {
    let buffer = client.solid_buffer(100, 100, 0x0000ff);
    window.surface.attach(Some(&buffer), 0, 0);
    window.surface.damage(0, 0, 100, 100);
    window.surface.commit();
}

/// The handle the client got for an export, from either version.
fn exported_handle(client: &mut TestClient) -> String {
    (client.take_received().into_iter())
        .find_map(|received| match received {
            Received::ExportedV1(_, zxdg_exported_v1::Event::Handle { handle })
            | Received::ExportedV2(_, zxdg_exported_v2::Event::Handle { handle }) => Some(handle),
            _ => None,
        })
        .expect("no handle")
}

/// Whether the client was told that an import is gone.
fn import_destroyed(client: &mut TestClient) -> bool {
    (client.take_received().iter()).any(|received| {
        matches!(
            received,
            Received::ImportedV1(_, zxdg_imported_v1::Event::Destroyed)
                | Received::ImportedV2(_, zxdg_imported_v2::Event::Destroyed)
        )
    })
}

#[test]
fn foreign_windows_become_parents() {
    let mut harness = Harness::new();
    let mut app = harness.connect();
    let mut portal = harness.connect();
    let window = harness.create_window(&mut app);
    let dialog = harness.create_window(&mut portal);

    let exporter: ZxdgExporterV2 = app.bind(1..=1);
    let exported = exporter.export_toplevel(&window.surface, &app.qh, ());
    harness.roundtrip(&mut app);
    let handle = exported_handle(&mut app);
    assert_eq!(harness.state.exported_window(&handle), Some(window.id));
    assert_eq!(harness.state.exported_window("bogus"), None);

    let importer: ZxdgImporterV2 = portal.bind(1..=1);
    let imported = importer.import_toplevel(handle.clone(), &portal.qh, ());
    imported.set_parent_of(&dialog.surface);
    harness.roundtrip(&mut portal);
    let info = harness.state.window_info(dialog.id).unwrap();
    assert_eq!(info.parent, Some(window.id));

    // Revoking the handle tells the importer and undoes the parent
    exported.destroy();
    harness.roundtrip(&mut app);
    harness.roundtrip(&mut portal);
    assert!(import_destroyed(&mut portal));
    assert_eq!(harness.state.window_info(dialog.id).unwrap().parent, None);
    assert_eq!(harness.state.exported_window(&handle), None);
}

#[test]
fn foreign_versions_share_handles() {
    let mut harness = Harness::new();
    let mut app = harness.connect();
    let mut portal = harness.connect();
    let window = harness.create_window(&mut app);
    let dialog = harness.create_window(&mut portal);

    // Exported with v1, as GTK 3 does, and imported with v2
    let exporter: ZxdgExporterV1 = app.bind(1..=1);
    let _exported = exporter.export(&window.surface, &app.qh, ());
    harness.roundtrip(&mut app);
    let handle = exported_handle(&mut app);
    let importer: ZxdgImporterV2 = portal.bind(1..=1);
    let imported = importer.import_toplevel(handle.clone(), &portal.qh, ());
    imported.set_parent_of(&dialog.surface);
    harness.roundtrip(&mut portal);
    assert_eq!(
        harness.state.window_info(dialog.id).unwrap().parent,
        Some(window.id)
    );

    // Destroying the import undoes the parent too
    imported.destroy();
    harness.roundtrip(&mut portal);
    assert_eq!(harness.state.window_info(dialog.id).unwrap().parent, None);

    // Closing the exported window revokes its handle
    let importer: ZxdgImporterV1 = portal.bind(1..=1);
    let _imported = importer.import(handle.clone(), &portal.qh, ());
    harness.roundtrip(&mut portal);
    assert!(!import_destroyed(&mut portal));
    window.toplevel.destroy();
    harness.roundtrip(&mut app);
    harness.roundtrip(&mut portal);
    assert!(import_destroyed(&mut portal));
    assert_eq!(harness.state.exported_window(&handle), None);
}

#[test]
fn unknown_handles_are_destroyed_at_once() {
    let mut harness = Harness::new();
    let mut client = harness.connect();
    let importer: ZxdgImporterV2 = client.bind(1..=1);
    let _imported = importer.import_toplevel("nonexistent".into(), &client.qh, ());
    harness.roundtrip(&mut client);
    assert!(import_destroyed(&mut client));
}

#[test]
fn modal_dialogs_are_marked() {
    let mut harness = Harness::new();
    let mut client = harness.connect();
    let window = harness.create_window(&mut client);
    assert!(!harness.state.window_info(window.id).unwrap().modal);

    let wm_dialog: XdgWmDialogV1 = client.bind(1..=1);
    let dialog = wm_dialog.get_xdg_dialog(&window.toplevel, &client.qh, ());
    dialog.set_modal();
    harness.roundtrip(&mut client);
    assert!(harness.state.window_info(window.id).unwrap().modal);

    dialog.unset_modal();
    harness.roundtrip(&mut client);
    assert!(!harness.state.window_info(window.id).unwrap().modal);
}

#[test]
fn named_cursors_are_recorded() {
    let mut harness = Harness::new();
    let mut client = harness.connect();
    let seat = client.seat();
    let pointer = seat.get_pointer(&client.qh, ());
    let window = harness.create_window(&mut client);
    draw(&mut client, &window);
    harness.roundtrip(&mut client);
    let default = CursorImageStatus::Named(CursorIcon::Default);
    assert_eq!(harness.state.cursor(), &default);

    harness
        .state
        .pointer_move(window.id, (10.0, 10.0).into())
        .unwrap();
    harness.roundtrip(&mut client);
    let serial = (client.take_received().into_iter())
        .find_map(|received| match received {
            Received::Pointer(_, wl_pointer::Event::Enter { serial, .. }) => Some(serial),
            _ => None,
        })
        .unwrap();

    let manager: WpCursorShapeManagerV1 = client.bind(1..=2);
    let device = manager.get_pointer(&pointer, &client.qh, ());
    device.set_shape(serial, Shape::Text);
    harness.roundtrip(&mut client);
    assert_eq!(
        harness.state.cursor(),
        &CursorImageStatus::Named(CursorIcon::Text)
    );

    pointer.set_cursor(serial, None, 0, 0);
    harness.roundtrip(&mut client);
    assert_eq!(harness.state.cursor(), &CursorImageStatus::Hidden);
}

#[test]
fn decorations_are_client_side_by_default() {
    let mut harness = Harness::new();
    let client = harness.connect();
    let interfaces: Vec<_> = (client.state.globals.iter())
        .map(|global| global.interface.as_str())
        .collect();
    assert!(!interfaces.contains(&"zxdg_decoration_manager_v1"));
    assert!(!interfaces.contains(&"org_kde_kwin_server_decoration_manager"));
}

#[test]
fn server_side_decorations_can_be_claimed() {
    let mut harness = Harness::with_config(Config {
        server_side_decorations: true,
        ..Config::default()
    });
    let mut client = harness.connect();
    let window = harness.create_window(&mut client);
    let manager: ZxdgDecorationManagerV1 = client.bind(1..=1);
    let decoration = manager.get_toplevel_decoration(&window.toplevel, &client.qh, ());
    harness.roundtrip(&mut client);
    let modes = |client: &mut TestClient| -> Vec<_> {
        (client.take_received().into_iter())
            .filter_map(|received| match received {
                Received::Decoration(_, zxdg_toplevel_decoration_v1::Event::Configure { mode }) => {
                    Some(mode)
                }
                _ => None,
            })
            .collect()
    };
    use zxdg_toplevel_decoration_v1::Mode;
    assert_eq!(modes(&mut client), [WEnum::Value(Mode::ServerSide)]);

    assert_eq!(
        harness.state.decoration_mode(window.id),
        Some(DecorationMode::ServerSide)
    );

    // Clients that insist get client-side decorations, as on KDE
    decoration.set_mode(Mode::ClientSide);
    harness.roundtrip(&mut client);
    assert_eq!(modes(&mut client), [WEnum::Value(Mode::ClientSide)]);

    // Unless the mode is set for the window
    harness
        .state
        .set_decoration_mode(window.id, Some(DecorationMode::ServerSide))
        .unwrap();
    harness.roundtrip(&mut client);
    assert_eq!(modes(&mut client), [WEnum::Value(Mode::ServerSide)]);
    // and stays so, which isn't sent again
    decoration.set_mode(Mode::ClientSide);
    harness.roundtrip(&mut client);
    assert_eq!(modes(&mut client), []);
    assert_eq!(
        harness.state.decoration_mode(window.id),
        Some(DecorationMode::ServerSide)
    );

    // Unsetting it goes back to what the client asked for
    harness.state.set_decoration_mode(window.id, None).unwrap();
    harness.roundtrip(&mut client);
    assert_eq!(modes(&mut client), [WEnum::Value(Mode::ClientSide)]);
    assert_eq!(
        harness.state.decoration_mode(window.id),
        Some(DecorationMode::ClientSide)
    );
}

#[test]
fn kde_decorations_follow_the_same_modes() {
    let mut harness = Harness::with_config(Config {
        server_side_decorations: true,
        ..Config::default()
    });
    let mut client = harness.connect();
    let window = harness.create_window(&mut client);
    assert_eq!(harness.state.decoration_mode(window.id), None);
    let manager: OrgKdeKwinServerDecorationManager = client.bind(1..=1);
    let decoration = manager.create(&window.surface, &client.qh, ());
    harness.roundtrip(&mut client);
    let modes = |client: &mut TestClient| -> Vec<_> {
        (client.take_received().into_iter())
            .filter_map(|received| match received {
                Received::KdeDecoration(_, kde_decoration::Event::Mode { mode }) => Some(mode),
                _ => None,
            })
            .collect()
    };
    use kde_decoration::Mode;
    assert_eq!(modes(&mut client), [WEnum::Value(Mode::Server)]);

    decoration.request_mode(Mode::Client);
    harness.roundtrip(&mut client);
    assert_eq!(modes(&mut client), [WEnum::Value(Mode::Client)]);

    harness
        .state
        .set_decoration_mode(window.id, Some(DecorationMode::ServerSide))
        .unwrap();
    harness.roundtrip(&mut client);
    assert_eq!(modes(&mut client), [WEnum::Value(Mode::Server)]);
    assert_eq!(
        harness.state.decoration_mode(window.id),
        Some(DecorationMode::ServerSide)
    );
}

#[test]
fn viewports_scale_buffers_and_damage() {
    let mut harness = Harness::new();
    harness.state.report_commits(true);
    let mut client = harness.connect();
    let window = harness.create_window(&mut client);
    harness.take_commits();

    let viewporter: WpViewporter = client.bind(1..=1);
    let viewport = viewporter.get_viewport(&window.surface, &client.qh, ());
    // The right half of a 100×100 buffer, stretched to 100×200
    viewport.set_source(50.0, 0.0, 50.0, 100.0);
    viewport.set_destination(100, 200);
    let buffer = client.solid_buffer(100, 100, 0xff0000);
    window.surface.attach(Some(&buffer), 0, 0);
    window.surface.damage_buffer(60, 10, 10, 10);
    window.surface.commit();
    harness.roundtrip(&mut client);

    let commits = harness.take_commits();
    let commit = commits.last().unwrap();
    let current = commit.current_buffer.unwrap();
    assert_eq!(
        current.viewport,
        Some(Viewport {
            source: Rectangle::new((50.0, 0.0).into(), (50.0, 100.0).into()),
            size: (100, 200).into(),
        })
    );
    assert_eq!(
        commit.surface_damage(),
        [Rectangle::new((20, 20).into(), (20, 20).into())]
    );
    let screenshot = harness.state.screenshot(window.id).unwrap();
    assert_eq!((screenshot.width, screenshot.height), (100, 200));
}

#[test]
fn single_pixel_buffers_are_drawn() {
    let mut harness = Harness::new();
    let mut client = harness.connect();
    let window = harness.create_window(&mut client);

    let manager: WpSinglePixelBufferManagerV1 = client.bind(1..=1);
    let viewporter: WpViewporter = client.bind(1..=1);
    let max = u32::MAX;
    let buffer = manager.create_u32_rgba_buffer(0, max, 0, max, &client.qh, ());
    let viewport = viewporter.get_viewport(&window.surface, &client.qh, ());
    viewport.set_destination(40, 30);
    window.surface.attach(Some(&buffer), 0, 0);
    window.surface.damage_buffer(0, 0, 1, 1);
    window.surface.commit();
    harness.roundtrip(&mut client);

    let screenshot = harness.state.screenshot(window.id).unwrap();
    assert_eq!((screenshot.width, screenshot.height), (40, 30));
    assert!(
        screenshot
            .pixels
            .chunks(4)
            .all(|pixel| pixel == [0, 255, 0, 255])
    );
    assert!(buffer.is_alive());
}
