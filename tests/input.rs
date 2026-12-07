//! Input devices: plugging them in and out, touch points, the kinds of scrolling, and
//! touchpad gestures.

mod common;

use agent_compositor::{
    ActiveGesture, AxisScroll, Config, Gesture, GestureKind, InputDevice, InputError, MouseButton,
    Scroll, ScrollSource, TouchEvent,
    agent::{self, ImageLimits, Position, TouchChange},
};
use common::{Harness, Received, TestClient, TestWindow};
use smithay::backend::input::{Axis, ButtonState, KeyState};
use smithay::input::keyboard::Keycode;
use wayland_client::{
    Proxy, WEnum,
    protocol::{
        wl_keyboard,
        wl_pointer::{self, AxisRelativeDirection},
        wl_seat::{self, Capability},
        wl_touch,
    },
};
use wayland_protocols::wp::pointer_gestures::zv1::client::{
    zwp_pointer_gesture_hold_v1, zwp_pointer_gesture_pinch_v1, zwp_pointer_gesture_swipe_v1,
    zwp_pointer_gestures_v1::ZwpPointerGesturesV1,
};

/// Gives a window a 100×100 buffer, so that input can find its surface.
fn draw(client: &mut TestClient, window: &TestWindow) {
    let buffer = client.solid_buffer(100, 100, 0x0000ff);
    window.surface.attach(Some(&buffer), 0, 0);
    window.surface.damage(0, 0, 100, 100);
    window.surface.commit();
}

/// The seat capabilities the client was told of since the last call, in order.
fn capabilities(client: &mut TestClient) -> Vec<Capability> {
    (client.take_received().into_iter())
        .filter_map(|received| match received {
            Received::Seat(_, wl_seat::Event::Capabilities { capabilities }) => {
                Some(capabilities.into_result().unwrap())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn devices_are_seat_capabilities() {
    let mut harness = Harness::new();
    let mut client = harness.connect();
    let _seat = client.seat();
    harness.roundtrip(&mut client);
    assert_eq!(
        capabilities(&mut client),
        [Capability::Pointer | Capability::Keyboard]
    );
    assert!(!harness.state.has_device(InputDevice::Touch));

    harness.state.add_device(InputDevice::Touch);
    harness.state.remove_device(InputDevice::Keyboard);
    harness.roundtrip(&mut client);
    assert_eq!(
        capabilities(&mut client),
        [
            Capability::Pointer | Capability::Keyboard | Capability::Touch,
            Capability::Pointer | Capability::Touch,
        ]
    );

    // Input for a missing device fails
    let window = harness.create_window(&mut client);
    let no_keyboard = Err(InputError::NoDevice(InputDevice::Keyboard));
    assert_eq!(harness.state.focus_window(window.id), no_keyboard);
    assert_eq!(
        harness.state.key(Keycode::new(38), KeyState::Pressed),
        no_keyboard
    );
    assert_eq!(harness.state.type_text("a"), no_keyboard);
    assert_eq!(
        harness.state.find_key(smithay::input::keyboard::Keysym::a),
        None
    );

    // Plugging in a device that is there replaces it
    harness.roundtrip(&mut client);
    capabilities(&mut client);
    harness.state.add_device(InputDevice::Pointer);
    harness.roundtrip(&mut client);
    assert_eq!(
        capabilities(&mut client),
        [Capability::Touch, Capability::Pointer | Capability::Touch]
    );
}

#[test]
fn starting_devices_come_from_config() {
    let config = Config {
        devices: &[InputDevice::Touch],
        ..Default::default()
    };
    let mut harness = Harness::with_config(config);
    let mut client = harness.connect();
    let _seat = client.seat();
    harness.roundtrip(&mut client);
    assert_eq!(capabilities(&mut client), [Capability::Touch]);
    let window = harness.create_window(&mut client);
    assert_eq!(
        harness.state.pointer_move(window.id, (1.0, 1.0).into()),
        Err(InputError::NoDevice(InputDevice::Pointer))
    );
}

#[test]
fn unplugging_lets_go_of_what_is_held() {
    let config = Config {
        devices: &[
            InputDevice::Pointer,
            InputDevice::Keyboard,
            InputDevice::Touch,
        ],
        ..Default::default()
    };
    let mut harness = Harness::with_config(config);
    let mut client = harness.connect();
    let seat = client.seat();
    let _pointer = seat.get_pointer(&client.qh, ());
    let _keyboard = seat.get_keyboard(&client.qh, ());
    let _touch = seat.get_touch(&client.qh, ());
    let window = harness.create_window(&mut client);
    draw(&mut client, &window);
    harness.roundtrip(&mut client);

    let tessera = &mut harness.state;
    tessera
        .pointer_move(window.id, (10.0, 10.0).into())
        .unwrap();
    tessera
        .pointer_button(MouseButton::Left, ButtonState::Pressed)
        .unwrap();
    tessera.focus_window(window.id).unwrap();
    tessera.key(Keycode::new(38), KeyState::Pressed).unwrap();
    let down = TouchEvent::Down {
        id: 3,
        window: window.id,
        position: (5.0, 5.0).into(),
    };
    tessera.touch(&[down]).unwrap();
    harness.roundtrip(&mut client);
    client.take_received();

    for device in [
        InputDevice::Pointer,
        InputDevice::Keyboard,
        InputDevice::Touch,
    ] {
        harness.state.remove_device(device);
    }
    assert_eq!(harness.state.pressed_buttons(), []);
    assert_eq!(harness.state.pointer_location(), None);
    assert_eq!(harness.state.touch_points().count(), 0);
    harness.roundtrip(&mut client);
    let released: Vec<_> = (client.take_received().into_iter())
        .filter_map(|received| match received {
            Received::Pointer(_, wl_pointer::Event::Button { button, state, .. }) => Some(format!(
                "button {button:#x} {:?}",
                state.into_result().unwrap()
            )),
            Received::Keyboard(_, wl_keyboard::Event::Key { key, state, .. }) => {
                Some(format!("key {key} {:?}", state.into_result().unwrap()))
            }
            Received::Touch(_, wl_touch::Event::Up { id, .. }) => Some(format!("touch {id} up")),
            Received::Touch(_, wl_touch::Event::Frame) => Some("touch frame".into()),
            Received::Seat(_, wl_seat::Event::Capabilities { capabilities }) => {
                Some(format!("{:?}", capabilities.into_result().unwrap()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        released,
        [
            "button 0x110 Released",
            "Capability(Keyboard | Touch)",
            // Evdev keycode, 8 below the XKB one
            "key 30 Released",
            "Capability(Touch)",
            "touch 3 up",
            "touch frame",
            "Capability(0x0)",
        ]
    );
}

/// The touch events the client got since the last call, with positions rounded.
fn touch_events(client: &mut TestClient, windows: &[&TestWindow]) -> Vec<String> {
    let window = |surface: &_| {
        windows
            .iter()
            .position(|window| &window.surface == surface)
            .unwrap()
    };
    (client.take_received().into_iter())
        .filter_map(|received| match received {
            Received::Touch(_, event) => Some(match event {
                wl_touch::Event::Down {
                    surface, id, x, y, ..
                } => format!("down {id} in {} at {x},{y}", window(&surface)),
                wl_touch::Event::Motion { id, x, y, .. } => format!("motion {id} to {x},{y}"),
                wl_touch::Event::Up { id, .. } => format!("up {id}"),
                wl_touch::Event::Frame => "frame".into(),
                wl_touch::Event::Cancel => "cancel".into(),
                _ => return None,
            }),
            _ => None,
        })
        .collect()
}

#[test]
fn touch_points_stay_in_their_windows() {
    let config = Config {
        devices: &[InputDevice::Touch],
        ..Default::default()
    };
    let mut harness = Harness::with_config(config);
    let mut client = harness.connect();
    let seat = client.seat();
    let _touch = seat.get_touch(&client.qh, ());
    let a = harness.create_window(&mut client);
    let b = harness.create_window(&mut client);
    draw(&mut client, &a);
    draw(&mut client, &b);
    harness.roundtrip(&mut client);
    client.take_received();

    // Two fingers go down in one frame, each in its own window
    harness
        .state
        .touch(&[
            TouchEvent::Down {
                id: 0,
                window: a.id,
                position: (10.0, 20.0).into(),
            },
            TouchEvent::Down {
                id: 1,
                window: b.id,
                position: (30.0, 40.0).into(),
            },
        ])
        .unwrap();
    harness.roundtrip(&mut client);
    assert_eq!(
        touch_events(&mut client, &[&a, &b]),
        ["down 0 in 0 at 10,20", "down 1 in 1 at 30,40", "frame"]
    );
    assert_eq!(
        harness.state.touch_points().collect::<Vec<_>>(),
        [(0, a.id), (1, b.id)]
    );

    // They move together; positions are in each point's own window
    harness
        .state
        .touch(&[
            TouchEvent::Motion {
                id: 0,
                position: (15.0, 20.0).into(),
            },
            TouchEvent::Motion {
                id: 1,
                position: (35.0, 40.0).into(),
            },
        ])
        .unwrap();
    harness.roundtrip(&mut client);
    assert_eq!(
        touch_events(&mut client, &[&a, &b]),
        ["motion 0 to 15,20", "motion 1 to 35,40", "frame"]
    );

    // Moving a point that isn't down sends nothing, not even the valid changes
    let result = harness.state.touch(&[
        TouchEvent::Up { id: 0 },
        TouchEvent::Motion {
            id: 7,
            position: (0.0, 0.0).into(),
        },
    ]);
    assert_eq!(result, Err(InputError::NoTouchPoint(7)));
    harness.roundtrip(&mut client);
    assert_eq!(touch_events(&mut client, &[&a, &b]), [] as [String; 0]);

    // A point that lifted can't move in the same frame
    let result = harness.state.touch(&[
        TouchEvent::Up { id: 0 },
        TouchEvent::Motion {
            id: 0,
            position: (0.0, 0.0).into(),
        },
    ]);
    assert_eq!(result, Err(InputError::NoTouchPoint(0)));

    harness.state.touch(&[TouchEvent::Up { id: 0 }]).unwrap();
    harness.state.touch_cancel().unwrap();
    assert_eq!(harness.state.touch_points().count(), 0);
    harness.roundtrip(&mut client);
    assert_eq!(
        touch_events(&mut client, &[&a, &b]),
        ["up 0", "frame", "motion 1 to 35,40", "cancel"]
    );
}

#[test]
fn agent_touch_checks_points() {
    let config = Config {
        devices: &[InputDevice::Keyboard, InputDevice::Touch],
        ..Default::default()
    };
    let mut harness = common::Harness::agent(config, ImageLimits::default());
    let mut client = harness.connect();
    let seat = client.seat();
    let _keyboard = seat.get_keyboard(&client.qh, ());
    let _touch = seat.get_touch(&client.qh, ());
    let a = harness.create_window(&mut client);
    let b = harness.create_window(&mut client);
    draw(&mut client, &a);
    draw(&mut client, &b);
    harness.roundtrip(&mut client);
    client.take_received();

    let at = |x: f64, y: f64| Position::Logical((x, y).into());
    let agent = &mut harness.state;
    agent
        .touch(
            a.id,
            &[TouchChange::Down {
                id: 0,
                at: at(10.0, 20.0),
            }],
        )
        .unwrap();
    assert_eq!(agent.free_touch_id(), 1);
    // Mistakes, each sending nothing
    let mistakes = [
        (
            a.id,
            TouchChange::Down {
                id: 0,
                at: at(1.0, 1.0),
            },
            agent::InputError::TouchPointDown(0),
        ),
        (
            b.id,
            TouchChange::Motion {
                id: 0,
                at: at(1.0, 1.0),
            },
            agent::InputError::TouchPointElsewhere {
                id: 0,
                window: a.id,
            },
        ),
        (
            a.id,
            TouchChange::Up { id: 5 },
            agent::InputError::NoTouchPoint(5),
        ),
        (
            a.id,
            TouchChange::Down {
                id: 1,
                at: at(100.0, 1.0),
            },
            agent::InputError::OutsideWindow {
                width: 100,
                height: 100,
            },
        ),
    ];
    for (window, change, error) in mistakes {
        assert_eq!(agent.check_touch(window, &[change]), Err(error.clone()));
        assert_eq!(agent.touch(window, &[change]), Err(error));
    }
    // A point can go down and lift in one frame
    agent
        .touch(
            a.id,
            &[
                TouchChange::Up { id: 0 },
                TouchChange::Down {
                    id: 0,
                    at: at(5.0, 5.0),
                },
            ],
        )
        .unwrap();
    harness.roundtrip(&mut client);
    let received = client.take_received();
    let entered = (received.iter()).any(|received| {
        matches!(received, Received::Keyboard(_, wl_keyboard::Event::Enter { surface, .. })
            if *surface == a.surface)
    });
    assert!(entered, "putting a point down focuses the window");
    let touches: Vec<String> = (received.into_iter())
        .filter_map(|received| match received {
            Received::Touch(_, wl_touch::Event::Down { id, x, y, .. }) => {
                Some(format!("down {id} at {x},{y}"))
            }
            Received::Touch(_, wl_touch::Event::Up { id, .. }) => Some(format!("up {id}")),
            Received::Touch(_, wl_touch::Event::Frame) => Some("frame".into()),
            _ => None,
        })
        .collect();
    assert_eq!(
        touches,
        ["down 0 at 10,20", "frame", "up 0", "down 0 at 5,5", "frame"]
    );

    harness.tessera().remove_device(InputDevice::Touch);
    assert_eq!(
        harness.state.touch(a.id, &[TouchChange::Up { id: 0 }]),
        Err(agent::InputError::NoDevice(InputDevice::Touch))
    );
}

/// The scroll events the client got since the last call.
fn scroll_events(client: &mut TestClient) -> Vec<String> {
    (client.take_received().into_iter())
        .filter_map(|received| match received {
            Received::Pointer(_, event) => Some(match event {
                wl_pointer::Event::AxisSource { axis_source } => {
                    format!("{:?}", axis_source.into_result().unwrap())
                }
                wl_pointer::Event::Axis { axis, value, .. } => {
                    format!("{:?} {value}", axis.into_result().unwrap())
                }
                wl_pointer::Event::AxisValue120 { axis, value120 } => {
                    format!("{:?} v120 {value120}", axis.into_result().unwrap())
                }
                wl_pointer::Event::AxisStop { axis, .. } => {
                    format!("{:?} stop", axis.into_result().unwrap())
                }
                wl_pointer::Event::AxisRelativeDirection { direction, .. } => match direction {
                    WEnum::Value(AxisRelativeDirection::Identical) => return None,
                    direction => format!("{direction:?}"),
                },
                wl_pointer::Event::Frame => "frame".into(),
                _ => return None,
            }),
            _ => None,
        })
        .collect()
}

#[test]
fn scroll_sources() {
    let mut harness = Harness::new();
    let mut client = harness.connect();
    let seat = client.seat();
    let pointer = seat.get_pointer(&client.qh, ());
    assert!(pointer.version() >= 9, "wl_pointer {}", pointer.version());
    let window = harness.create_window(&mut client);
    draw(&mut client, &window);
    harness.roundtrip(&mut client);
    harness
        .state
        .pointer_move(window.id, (10.0, 10.0).into())
        .unwrap();
    harness.roundtrip(&mut client);
    client.take_received();

    // A wheel click
    harness.state.pointer_scroll(Axis::Vertical, -1).unwrap();
    harness.roundtrip(&mut client);
    assert_eq!(
        scroll_events(&mut client),
        [
            "Wheel",
            "VerticalScroll v120 -120",
            "VerticalScroll -15",
            "frame"
        ]
    );

    // Two fingers on a touchpad, with natural scrolling, then lifting
    let tessera = &mut harness.state;
    let finger = |vertical| Scroll {
        source: ScrollSource::Finger,
        vertical,
        inverted: true,
        ..Default::default()
    };
    (tessera.pointer_axis(finger(AxisScroll {
        distance: 4.5,
        ..Default::default()
    })))
    .unwrap();
    (tessera.pointer_axis(finger(AxisScroll {
        stop: true,
        ..Default::default()
    })))
    .unwrap();
    harness.roundtrip(&mut client);
    assert_eq!(
        scroll_events(&mut client),
        [
            "Finger",
            "Value(Inverted)",
            "VerticalScroll 4.5",
            "frame",
            "Finger",
            "VerticalScroll stop",
            "frame"
        ]
    );

    // Half a click of a high-resolution wheel, tilted sideways
    let tilt = Scroll {
        source: ScrollSource::WheelTilt,
        horizontal: AxisScroll {
            distance: 7.5,
            v120: 60,
            stop: false,
        },
        ..Default::default()
    };
    harness.state.pointer_axis(tilt).unwrap();
    harness.roundtrip(&mut client);
    assert_eq!(
        scroll_events(&mut client),
        [
            "WheelTilt",
            "HorizontalScroll v120 60",
            "HorizontalScroll 7.5",
            "frame"
        ]
    );
}

/// A client's touchpad gesture objects, for its pointer.
fn gestures(client: &mut TestClient, pointer: &wl_pointer::WlPointer) {
    let manager: ZwpPointerGesturesV1 = client.bind(3..=3);
    manager.get_swipe_gesture(pointer, &client.qh, ());
    manager.get_pinch_gesture(pointer, &client.qh, ());
    manager.get_hold_gesture(pointer, &client.qh, ());
}

/// The gesture events the client got since the last call.
fn gesture_events(client: &mut TestClient) -> Vec<String> {
    use zwp_pointer_gesture_hold_v1::Event as Hold;
    use zwp_pointer_gesture_pinch_v1::Event as Pinch;
    use zwp_pointer_gesture_swipe_v1::Event as Swipe;
    (client.take_received().into_iter())
        .filter_map(|received| {
            Some(match received {
                Received::GestureSwipe(_, Swipe::Begin { fingers, .. }) => {
                    format!("swipe begin {fingers}")
                }
                Received::GestureSwipe(_, Swipe::Update { dx, dy, .. }) => {
                    format!("swipe {dx},{dy}")
                }
                Received::GestureSwipe(_, Swipe::End { cancelled, .. }) => {
                    format!("swipe end {cancelled}")
                }
                Received::GesturePinch(_, Pinch::Begin { fingers, .. }) => {
                    format!("pinch begin {fingers}")
                }
                Received::GesturePinch(
                    _,
                    Pinch::Update {
                        dx,
                        dy,
                        scale,
                        rotation,
                        ..
                    },
                ) => format!("pinch {dx},{dy} scale {scale} turn {rotation}"),
                Received::GesturePinch(_, Pinch::End { cancelled, .. }) => {
                    format!("pinch end {cancelled}")
                }
                Received::GestureHold(_, Hold::Begin { fingers, .. }) => {
                    format!("hold begin {fingers}")
                }
                Received::GestureHold(_, Hold::End { cancelled, .. }) => {
                    format!("hold end {cancelled}")
                }
                _ => return None,
            })
        })
        .collect()
}

#[test]
fn touchpad_gestures() {
    let mut harness = Harness::new();
    let mut client = harness.connect();
    let seat = client.seat();
    let pointer = seat.get_pointer(&client.qh, ());
    gestures(&mut client, &pointer);
    let a = harness.create_window(&mut client);
    let b = harness.create_window(&mut client);
    draw(&mut client, &a);
    draw(&mut client, &b);
    harness.roundtrip(&mut client);
    let tessera = &mut harness.state;
    tessera.pointer_move(a.id, (10.0, 10.0).into()).unwrap();

    // A swipe, a pinch that is cancelled, and a hold
    let events = [
        Gesture::Begin {
            kind: GestureKind::Swipe,
            fingers: 3,
        },
        Gesture::SwipeUpdate {
            delta: (5.0, -2.5).into(),
        },
        Gesture::End { cancelled: false },
        Gesture::Begin {
            kind: GestureKind::Pinch,
            fingers: 2,
        },
        Gesture::PinchUpdate {
            delta: (1.0, 0.0).into(),
            scale: 1.5,
            rotation: -10.0,
        },
    ];
    for event in events {
        tessera.pointer_gesture(event).unwrap();
    }
    let pinch = ActiveGesture {
        kind: GestureKind::Pinch,
        fingers: 2,
        scale: 1.5,
    };
    assert_eq!(tessera.gesture(), Some(pinch));
    // One gesture at a time, and updates of its kind
    assert_eq!(
        tessera.pointer_gesture(Gesture::Begin {
            kind: GestureKind::Hold,
            fingers: 2
        }),
        Err(InputError::GestureInProgress(GestureKind::Pinch))
    );
    assert_eq!(
        tessera.pointer_gesture(Gesture::SwipeUpdate {
            delta: (1.0, 1.0).into()
        }),
        Err(InputError::GestureInProgress(GestureKind::Pinch))
    );
    tessera
        .pointer_gesture(Gesture::End { cancelled: true })
        .unwrap();
    assert_eq!(tessera.gesture(), None);
    assert_eq!(
        tessera.pointer_gesture(Gesture::End { cancelled: false }),
        Err(InputError::NoGesture)
    );
    let hold = Gesture::Begin {
        kind: GestureKind::Hold,
        fingers: 1,
    };
    tessera.pointer_gesture(hold).unwrap();
    tessera
        .pointer_gesture(Gesture::End { cancelled: false })
        .unwrap();
    harness.roundtrip(&mut client);
    assert_eq!(
        gesture_events(&mut client),
        [
            "swipe begin 3",
            "swipe 5,-2.5",
            "swipe end 0",
            "pinch begin 2",
            "pinch 1,0 scale 1.5 turn -10",
            "pinch end 1",
            "hold begin 1",
            "hold end 0",
        ]
    );

    // Leaving the surface cancels a gesture
    let tessera = &mut harness.state;
    tessera.pointer_gesture(hold).unwrap();
    tessera.pointer_move(a.id, (20.0, 20.0).into()).unwrap();
    assert!(tessera.gesture().is_some(), "still on the same surface");
    tessera.pointer_move(b.id, (20.0, 20.0).into()).unwrap();
    assert_eq!(tessera.gesture(), None);
    // So does unplugging the pointer
    tessera.pointer_gesture(hold).unwrap();
    tessera.remove_device(InputDevice::Pointer);
    assert_eq!(tessera.gesture(), None);
    assert_eq!(
        tessera.pointer_gesture(hold),
        Err(InputError::NoDevice(InputDevice::Pointer))
    );
    harness.roundtrip(&mut client);
    assert_eq!(
        gesture_events(&mut client),
        ["hold begin 1", "hold end 1", "hold begin 1", "hold end 1"]
    );
}

#[test]
fn agent_gestures_keep_the_pointer() {
    let mut harness = common::Harness::agent(Config::default(), ImageLimits::default());
    let mut client = harness.connect();
    let seat = client.seat();
    let pointer = seat.get_pointer(&client.qh, ());
    gestures(&mut client, &pointer);
    let a = harness.create_window(&mut client);
    let b = harness.create_window(&mut client);
    draw(&mut client, &a);
    draw(&mut client, &b);
    harness.roundtrip(&mut client);

    let at = |x: f64, y: f64| Position::Logical((x, y).into());
    let swipe = Gesture::Begin {
        kind: GestureKind::Swipe,
        fingers: 3,
    };
    let agent = &mut harness.state;
    // The pointer must be in the window first
    assert_eq!(
        agent.pointer_gesture(a.id, swipe),
        Err(agent::InputError::NoPointer)
    );
    agent.point_at(a.id, Some(at(10.0, 10.0))).unwrap();
    agent.pointer_gesture(a.id, swipe).unwrap();
    // It can't leave while the gesture goes on, nor can the gesture go elsewhere
    assert_eq!(
        agent.pointer_move(b.id, at(10.0, 10.0)),
        Err(agent::InputError::GestureHeld(a.id))
    );
    assert_eq!(
        agent.pointer_gesture(b.id, Gesture::End { cancelled: false }),
        Err(agent::InputError::GestureHeld(a.id))
    );
    // Moving within the window is fine; this one stays on its surface
    agent.pointer_move(a.id, at(30.0, 30.0)).unwrap();
    agent
        .pointer_gesture(a.id, Gesture::End { cancelled: false })
        .unwrap();
    agent.pointer_move(b.id, at(10.0, 10.0)).unwrap();
    assert_eq!(
        agent.pointer_gesture(b.id, Gesture::End { cancelled: false }),
        Err(agent::InputError::NoGesture)
    );
    harness.roundtrip(&mut client);
    assert_eq!(
        gesture_events(&mut client),
        ["swipe begin 3", "swipe end 0"]
    );

    // Closing the window ends its gesture
    harness.state.pointer_gesture(b.id, swipe).unwrap();
    b.toplevel.destroy();
    b.xdg_surface.destroy();
    b.surface.destroy();
    harness.roundtrip(&mut client);
    assert_eq!(harness.tessera().gesture(), None);
    harness.state.pointer_move(a.id, at(10.0, 10.0)).unwrap();
}
