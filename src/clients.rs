//! Wayland clients (connections): IDs assigned by the compositor
//! ([`Tessera::insert_client`]) and listing them ([`Tessera::clients`]).

use std::{fmt, os::unix::net::UnixStream, sync::Arc};

use smithay::reexports::wayland_server::{
    Client, Resource,
    backend::{ClientData, ClientId as WlClientId, DisconnectReason},
};
use smithay::wayland::compositor::CompositorClientState;

use crate::{Tessera, WindowId, state::window_id};

/// Identifies a client (a Wayland connection). IDs are never reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClientId(pub u64);

impl fmt::Display for ClientId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A snapshot of a connected client.
#[derive(Debug, Clone)]
pub struct ClientInfo {
    pub id: ClientId,
    /// Process ID of the client, from the socket's credentials.
    pub pid: Option<u32>,
    /// The process's name (`/proc/<pid>/comm`, at most 15 bytes).
    pub name: Option<String>,
    /// The client's windows, in creation order.
    pub windows: Vec<WindowId>,
}

/// Data associated with a Wayland client, one per connection.
pub struct ClientState {
    pub(crate) id: ClientId,
    pub compositor_state: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: WlClientId) {}
    fn disconnected(&self, _client_id: WlClientId, _reason: DisconnectReason) {}
}

impl Tessera {
    /// Adds a client connected over `stream`, giving it the next client ID. Clients
    /// connecting to the compositor's socket are added this way too.
    pub fn insert_client(&mut self, stream: UnixStream) -> std::io::Result<Client> {
        let id = ClientId(self.next_client_id);
        self.next_client_id += 1;
        let state = ClientState {
            id,
            compositor_state: Default::default(),
        };
        let client = self.display_handle.insert_client(stream, Arc::new(state))?;
        tracing::debug!(%id, "client connected");
        Ok(client)
    }

    /// The connected clients, by ID.
    pub fn clients(&self) -> Vec<ClientInfo> {
        let backend = self.display_handle.backend_handle();
        let mut connections = Vec::new();
        backend.with_all_clients(|client| connections.push(client));
        let mut clients: Vec<ClientInfo> = connections
            .into_iter()
            .filter_map(|client| {
                let data = backend.get_client_data(client.clone()).ok()?;
                let id = data.downcast_ref::<ClientState>()?.id;
                let pid = (backend.get_client_credentials(client.clone()).ok())
                    .and_then(|credentials| u32::try_from(credentials.pid).ok());
                let windows = (self.windows.iter())
                    .filter(|w| {
                        w.toplevel()
                            .and_then(|t| t.wl_surface().client())
                            .is_some_and(|c| c.id() == client)
                    })
                    .map(window_id)
                    .collect();
                Some(ClientInfo {
                    id,
                    pid,
                    name: pid.and_then(process_name),
                    windows,
                })
            })
            .collect();
        clients.sort_by_key(|client| client.id);
        clients
    }

    /// The client that owns a window.
    pub(crate) fn window_client(&self, id: WindowId) -> Option<Client> {
        self.window(id)?.toplevel()?.wl_surface().client()
    }

    /// Process ID of a client, from its socket's credentials.
    pub(crate) fn pid_of(&self, client: &Client) -> Option<u32> {
        let credentials = client.get_credentials(&self.display_handle).ok()?;
        u32::try_from(credentials.pid).ok()
    }

    /// Process ID of the client that owns a window.
    pub(crate) fn client_pid(&self, id: WindowId) -> Option<u32> {
        self.pid_of(&self.window_client(id)?)
    }
}

/// The ID of a client added with [`Tessera::insert_client`].
pub(crate) fn client_id(client: &Client) -> Option<ClientId> {
    Some(client.get_data::<ClientState>()?.id)
}

/// A process's name, from `/proc/<pid>/comm`.
fn process_name(pid: u32) -> Option<String> {
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(comm.trim_end_matches('\n').to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_process_name() {
        let name = process_name(std::process::id()).unwrap();
        assert!(!name.is_empty() && !name.ends_with('\n'), "{name:?}");
    }
}
