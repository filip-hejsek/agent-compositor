//! The clipboard and the primary selection go both ways: clients paste what the
//! compositor set, and the compositor reads what a client copied.

mod common;

use std::{
    fs::File,
    io::{Read, Write},
    os::fd::{AsFd, OwnedFd},
    thread,
    time::Duration,
};

use agent_compositor::{ClipboardError, Selection, read_clipboard};
use common::{Harness, Received, TestClient};
use smithay::reexports::rustix::pipe::{PipeFlags, pipe_with};
use wayland_client::protocol::{
    wl_data_device::{self, WlDataDevice},
    wl_data_device_manager::WlDataDeviceManager,
    wl_data_offer::{self, WlDataOffer},
    wl_data_source,
    wl_seat::WlSeat,
};
use wayland_protocols::wp::primary_selection::zv1::client::{
    zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1,
    zwp_primary_selection_device_v1::{self, ZwpPrimarySelectionDeviceV1},
    zwp_primary_selection_offer_v1::{self, ZwpPrimarySelectionOfferV1},
    zwp_primary_selection_source_v1,
};

/// Large enough to need several reads and writes.
fn client_text() -> String {
    "copied by a client ".repeat(10_000)
}

#[test]
fn clipboard_both_ways() {
    both_ways(Selection::Clipboard);
}

#[test]
fn primary_selection_both_ways() {
    both_ways(Selection::Primary);
}

fn both_ways(selection: Selection) {
    let mut harness = Harness::new();
    let mut client = harness.connect();
    let seat: WlSeat = client.bind(1..=7);
    let device = Device::new(&client, &seat, selection);
    let window = harness.create_window(&mut client);

    // Focused, the client is offered the compositor's selection, and pastes it
    harness.state.focus_window(window.id).unwrap();
    harness
        .state
        .set_clipboard(selection, "set by the compositor");
    harness.roundtrip(&mut client);
    let (offer, mime_types) = selection_offer(&mut client);
    assert!(mime_types.iter().any(|t| t == "text/plain;charset=utf-8"));
    let (read, write) = pipe_with(PipeFlags::CLOEXEC).unwrap();
    offer.receive("text/plain;charset=utf-8".to_owned(), write.as_fd());
    drop(write);
    harness.roundtrip(&mut client);
    let mut pasted = String::new();
    File::from(read).read_to_string(&mut pasted).unwrap();
    assert_eq!(pasted, "set by the compositor");

    // The client copies, and the compositor reads it while the client writes
    device.copy(&client, "text/plain");
    harness.roundtrip(&mut client);
    let other = match selection {
        Selection::Clipboard => Selection::Primary,
        Selection::Primary => Selection::Clipboard,
    };
    assert!(matches!(
        harness.state.request_clipboard(other),
        Err(ClipboardError::Empty(_))
    ));
    let fd = harness.state.request_clipboard(selection).unwrap();
    let reader = thread::spawn(move || read_clipboard(fd, usize::MAX, Duration::from_secs(5)));
    let mut send = None;
    harness.wait_for_client(&mut client, |_, client| {
        send = send.take().or_else(|| send_request(client));
        send.is_some()
    });
    let (mime_type, fd) = send.unwrap();
    assert_eq!(mime_type, "text/plain");
    File::from(fd).write_all(client_text().as_bytes()).unwrap();

    let copied = reader.join().unwrap().unwrap();
    assert_eq!(copied.text, client_text());
    assert!(!copied.truncated && !copied.lossy);
}

enum Device {
    Data(WlDataDevice, WlDataDeviceManager),
    Primary(
        ZwpPrimarySelectionDeviceV1,
        ZwpPrimarySelectionDeviceManagerV1,
    ),
}

impl Device {
    fn new(client: &TestClient, seat: &WlSeat, selection: Selection) -> Self {
        let qh = &client.qh;
        match selection {
            Selection::Clipboard => {
                let manager: WlDataDeviceManager = client.bind(1..=3);
                Self::Data(manager.get_data_device(seat, qh, ()), manager)
            }
            Selection::Primary => {
                let manager: ZwpPrimarySelectionDeviceManagerV1 = client.bind(1..=1);
                Self::Primary(manager.get_device(seat, qh, ()), manager)
            }
        }
    }

    /// Sets the selection to a new source offering `mime_type`.
    fn copy(&self, client: &TestClient, mime_type: &str) {
        let qh = &client.qh;
        match self {
            Self::Data(device, manager) => {
                let source = manager.create_data_source(qh, ());
                source.offer(mime_type.to_owned());
                device.set_selection(Some(&source), 0);
            }
            Self::Primary(device, manager) => {
                let source = manager.create_source(qh, ());
                source.offer(mime_type.to_owned());
                device.set_selection(Some(&source), 0);
            }
        }
    }
}

enum Offer {
    Data(WlDataOffer),
    Primary(ZwpPrimarySelectionOfferV1),
}

impl Offer {
    fn receive(&self, mime_type: String, fd: std::os::fd::BorrowedFd<'_>) {
        match self {
            Self::Data(offer) => offer.receive(mime_type, fd),
            Self::Primary(offer) => offer.receive(mime_type, fd),
        }
    }
}

/// The latest selection the client was offered, with its MIME types.
fn selection_offer(client: &mut TestClient) -> (Offer, Vec<String>) {
    let received = client.take_received();
    let offer = (received.iter().rev())
        .find_map(|received| match received {
            Received::DataDevice(_, wl_data_device::Event::Selection { id }) => {
                id.clone().map(Offer::Data)
            }
            Received::PrimaryDevice(
                _,
                zwp_primary_selection_device_v1::Event::Selection { id },
            ) => id.clone().map(Offer::Primary),
            _ => None,
        })
        .expect("no selection offered");
    let mime_types = (received.into_iter())
        .filter_map(|received| match (received, &offer) {
            (
                Received::DataOffer(data_offer, wl_data_offer::Event::Offer { mime_type }),
                Offer::Data(offer),
            ) if data_offer == *offer => Some(mime_type),
            (
                Received::PrimaryOffer(
                    primary_offer,
                    zwp_primary_selection_offer_v1::Event::Offer { mime_type },
                ),
                Offer::Primary(offer),
            ) if primary_offer == *offer => Some(mime_type),
            _ => None,
        })
        .collect();
    (offer, mime_types)
}

/// A request the client received to write its selection, if any.
fn send_request(client: &mut TestClient) -> Option<(String, OwnedFd)> {
    (client.take_received().into_iter()).find_map(|received| match received {
        Received::DataSource(_, wl_data_source::Event::Send { mime_type, fd })
        | Received::PrimarySource(
            _,
            zwp_primary_selection_source_v1::Event::Send { mime_type, fd },
        ) => Some((mime_type, fd)),
        _ => None,
    })
}
