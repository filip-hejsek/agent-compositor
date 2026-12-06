//! Text input: Tessera as the input method, and input method clients.

mod common;

use agent_compositor::{InputError, TextInputInfo};
use common::{Harness, Received, TestClient, TestWindow};
use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::{
    ContentHint as ServerHint, ContentPurpose as ServerPurpose,
};
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    zwp_text_input_v3::{self, ContentHint, ContentPurpose, ZwpTextInputV3},
};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2, zwp_input_method_v2,
};

/// A window with keyboard focus and a text input, which the client enabled for a
/// password field.
fn focused_text_field(
    harness: &mut Harness,
    client: &mut TestClient,
) -> (TestWindow, ZwpTextInputV3) {
    let seat = client.seat();
    let _keyboard = seat.get_keyboard(&client.qh, ());
    let manager: ZwpTextInputManagerV3 = client.bind(1..=1);
    let text_input = manager.get_text_input(&seat, &client.qh, ());
    let window = harness.create_window(client);
    let buffer = client.solid_buffer(100, 100, 0xffffff);
    window.surface.attach(Some(&buffer), 0, 0);
    window.surface.commit();
    harness.roundtrip(client);
    harness.state.focus_window(window.id).unwrap();
    harness.roundtrip(client);
    assert!((client.take_received().iter()).any(|r| matches!(
        r,
        Received::TextInput(_, zwp_text_input_v3::Event::Enter { .. })
    )));

    text_input.enable();
    text_input.set_content_type(ContentHint::HiddenText, ContentPurpose::Password);
    text_input.commit();
    harness.roundtrip(client);
    (window, text_input)
}

/// The text input events received, without enter and leave.
fn text_input_events(client: &mut TestClient) -> Vec<zwp_text_input_v3::Event> {
    (client.take_received().into_iter())
        .filter_map(|received| match received {
            Received::TextInput(_, event) => Some(event),
            _ => None,
        })
        .collect()
}

#[test]
fn tessera_commits_text_to_text_fields() {
    let mut harness = Harness::new();
    let mut client = harness.connect();
    assert_eq!(harness.state.text_input(), None);
    assert_eq!(harness.state.commit_text("x"), Err(InputError::NoTextInput));

    let (window, text_input) = focused_text_field(&mut harness, &mut client);
    assert_eq!(
        harness.state.text_input(),
        Some(TextInputInfo {
            window: Some(window.id),
            purpose: ServerPurpose::Password,
            hint: ServerHint::HiddenText,
        })
    );

    harness.state.set_preedit("ni", Some(2..2)).unwrap();
    harness.state.commit_text("你").unwrap();
    harness.roundtrip(&mut client);
    use zwp_text_input_v3::Event;
    assert_eq!(
        format!("{:?}", text_input_events(&mut client)),
        format!(
            "{:?}",
            [
                Event::PreeditString {
                    text: Some("ni".into()),
                    cursor_begin: 2,
                    cursor_end: 2
                },
                Event::Done { serial: 1 },
                Event::CommitString {
                    text: Some("你".into())
                },
                Event::Done { serial: 1 },
            ]
        )
    );

    text_input.disable();
    text_input.commit();
    harness.roundtrip(&mut client);
    assert_eq!(harness.state.text_input(), None);
}

#[test]
fn input_method_clients_get_text_fields() {
    let mut harness = Harness::new();
    let mut ime = harness.connect();
    let ime_seat = ime.seat();
    let manager: ZwpInputMethodManagerV2 = ime.bind(1..=1);
    let input_method = manager.get_input_method(&ime_seat, &ime.qh, ());
    harness.roundtrip(&mut ime);

    let mut client = harness.connect();
    let _field = focused_text_field(&mut harness, &mut client);
    harness.roundtrip(&mut ime);
    let events: Vec<_> = (ime.take_received().into_iter())
        .filter_map(|received| match received {
            Received::InputMethod(_, event) => Some(event),
            _ => None,
        })
        .collect();
    assert!(
        (events.iter()).any(|event| matches!(event, zwp_input_method_v2::Event::Activate)),
        "{events:?}"
    );
    let dones = (events.iter())
        .filter(|event| matches!(event, zwp_input_method_v2::Event::Done))
        .count() as u32;
    assert!(dones > 0);

    input_method.commit_string("ok".into());
    input_method.commit(dones);
    harness.roundtrip(&mut ime);
    harness.roundtrip(&mut client);
    let commits: Vec<_> = (text_input_events(&mut client).into_iter())
        .filter_map(|event| match event {
            zwp_text_input_v3::Event::CommitString { text } => text,
            _ => None,
        })
        .collect();
    assert_eq!(commits, ["ok"]);
}

#[test]
fn agents_insert_text_only_into_text_fields() {
    use agent_compositor::agent::{ImageLimits, InputError as AgentError};
    let mut harness = Harness::agent(Default::default(), ImageLimits::default());
    let mut client = harness.connect();
    let window = harness.create_window(&mut client);
    harness.state.focus_window(window.id).unwrap();
    assert_eq!(
        harness.state.insert_text(window.id, "x"),
        Err(AgentError::NoTextInput)
    );
}
