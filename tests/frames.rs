//! Frame callbacks and presentation feedback: on a timer by default, and only when
//! the test sends them with a manual clock, which input events are timed by too.

mod common;

use std::time::Duration;

use agent_compositor::{Config, FrameClock, MouseButton};
use common::{Harness, Received, TestClient, TestWindow};
use smithay::backend::input::ButtonState;
use wayland_client::protocol::{wl_callback, wl_pointer, wl_seat::WlSeat};
use wayland_protocols::wp::presentation_time::client::{
    wp_presentation::{self, WpPresentation},
    wp_presentation_feedback,
};

/// Gives the window a buffer and asks for a frame callback.
fn draw(client: &mut TestClient, window: &TestWindow) {
    let buffer = client.solid_buffer(100, 100, 0x0000ff);
    window.surface.attach(Some(&buffer), 0, 0);
    window.surface.damage(0, 0, 100, 100);
    window.surface.frame(&client.qh, ());
    window.surface.commit();
}

/// The times of the frame callbacks the client got, in milliseconds.
fn frame_times(client: &mut TestClient) -> Vec<u32> {
    (client.take_received().into_iter())
        .filter_map(|received| match received {
            Received::Callback(_, wl_callback::Event::Done { callback_data }) => {
                Some(callback_data)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn frames_come_on_a_timer() {
    let mut harness = Harness::new();
    let mut client = harness.connect();
    let window = harness.create_window(&mut client);
    draw(&mut client, &window);
    let mut times = Vec::new();
    harness.wait_for_client(&mut client, |_, client| {
        times.extend(frame_times(client));
        !times.is_empty()
    });
}

#[test]
fn manual_clock_drives_frames_and_input_times() {
    let config = Config {
        frame_clock: FrameClock::Manual,
        ..Default::default()
    };
    let mut harness = Harness::with_config(config);
    assert_eq!(harness.state.now(), Duration::ZERO);
    let mut client = harness.connect();
    let seat: WlSeat = client.bind(1..=7);
    let _pointer = seat.get_pointer(&client.qh, ());
    let window = harness.create_window(&mut client);
    draw(&mut client, &window);
    harness.roundtrip(&mut client);

    // No frames without the test sending them, however long it waits
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_millis(100) {
        harness.roundtrip(&mut client);
    }
    assert_eq!(frame_times(&mut client), [] as [u32; 0]);

    harness.state.advance_clock(Duration::from_millis(16));
    harness.state.send_frames();
    harness.roundtrip(&mut client);
    assert_eq!(frame_times(&mut client), [16]);

    // A callback is answered once: the next frames go to the next request
    harness.state.advance_clock(Duration::from_millis(17));
    harness.state.send_frames();
    harness.roundtrip(&mut client);
    assert_eq!(frame_times(&mut client), [] as [u32; 0]);
    window.surface.frame(&client.qh, ());
    window.surface.commit();
    harness.roundtrip(&mut client);
    harness.state.send_frames();
    harness.roundtrip(&mut client);
    assert_eq!(frame_times(&mut client), [33]);

    // Input is timed by the same clock
    harness.state.advance_clock(Duration::from_millis(1000));
    // The first move enters the surface, which has no time; the second is motion
    harness
        .state
        .pointer_move(window.id, (10.0, 10.0).into())
        .unwrap();
    harness
        .state
        .pointer_move(window.id, (20.0, 10.0).into())
        .unwrap();
    harness
        .state
        .pointer_button(MouseButton::Left, ButtonState::Pressed)
        .unwrap();
    harness.roundtrip(&mut client);
    let times: Vec<u32> = (client.take_received().into_iter())
        .filter_map(|received| match received {
            Received::Pointer(_, wl_pointer::Event::Motion { time, .. })
            | Received::Pointer(_, wl_pointer::Event::Button { time, .. }) => Some(time),
            _ => None,
        })
        .collect();
    assert_eq!(times, [1033, 1033]);
}

#[test]
fn presentation_times_follow_the_manual_clock() {
    let config = Config {
        frame_clock: FrameClock::Manual,
        ..Default::default()
    };
    let mut harness = Harness::with_config(config);
    let mut client = harness.connect();
    let presentation: WpPresentation = client.bind(1..=1);
    let window = harness.create_window(&mut client);
    let clock = (client.take_received().into_iter()).find_map(|received| match received {
        Received::Presentation(_, wp_presentation::Event::ClockId { clk_id }) => Some(clk_id),
        _ => None,
    });
    assert_eq!(clock, Some(libc::CLOCK_MONOTONIC as u32));

    let feedback = |client: &mut TestClient| {
        presentation.feedback(&window.surface, &client.qh, ());
        draw(client, &window);
    };
    let presented = |client: &mut TestClient| -> Vec<(u64, u32, u32)> {
        (client.take_received().into_iter())
            .filter_map(|received| match received {
                Received::PresentationFeedback(
                    _,
                    wp_presentation_feedback::Event::Presented {
                        tv_sec_lo,
                        tv_nsec,
                        refresh,
                        seq_lo,
                        ..
                    },
                ) => Some((
                    u64::from(tv_sec_lo) * 1_000_000_000 + u64::from(tv_nsec),
                    refresh,
                    seq_lo,
                )),
                _ => None,
            })
            .collect()
    };

    feedback(&mut client);
    harness.roundtrip(&mut client);
    assert_eq!(presented(&mut client), []);
    harness.state.advance_clock(Duration::from_millis(1500));
    harness.state.send_frames();
    harness.roundtrip(&mut client);
    // At the clock's time, the first frame, and no known refresh rate
    assert_eq!(presented(&mut client), [(1_500_000_000, 0, 1)]);

    harness.state.send_frames();
    feedback(&mut client);
    harness.roundtrip(&mut client);
    harness.state.advance_clock(Duration::from_millis(16));
    harness.state.send_frames();
    harness.roundtrip(&mut client);
    assert_eq!(presented(&mut client), [(1_516_000_000, 0, 3)]);
}
