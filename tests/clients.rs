//! Clients get IDs in connection order, and are listed with their PIDs and windows
//! until they disconnect.

mod common;

use agent_compositor::ClientId;
use common::Harness;

#[test]
fn clients_are_listed_with_their_windows() {
    let mut harness = Harness::new();

    // Client B opens a window; client A stays connected without one
    let client_a = harness.connect();
    let mut client_b = harness.connect();
    let window = harness.create_window(&mut client_b).id;

    let clients = harness.state.clients();
    let summary: Vec<_> = (clients.iter())
        .map(|c| (c.id, c.pid, c.windows.clone()))
        .collect();
    let pid = Some(std::process::id());
    assert_eq!(
        summary,
        [(ClientId(1), pid, vec![]), (ClientId(2), pid, vec![window])]
    );
    assert!(clients[0].name.as_deref().is_some_and(|n| !n.is_empty()));
    let info = harness.state.window_info(window).unwrap();
    assert_eq!(info.client, Some(ClientId(2)));

    // A disconnected client is no longer listed
    drop(client_a);
    harness.wait_for(|harness| harness.state.clients().len() == 1);
    assert_eq!(harness.state.clients()[0].id, ClientId(2));
}
