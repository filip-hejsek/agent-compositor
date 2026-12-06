//! The private session bus: started apps reach it, nothing on it is activated, and
//! the accessibility bus launcher is on it. Needs `dbus-daemon`, `dbus-send` and
//! `at-spi-bus-launcher`.

mod common;

use std::path::PathBuf;

use agent_compositor::{Config, Event};
use common::Harness;

/// Runs `script` with `sh` as a started app and returns whether it succeeded.
fn run(harness: &mut Harness, script: &str) -> bool {
    let mut command = harness.tessera().command("sh");
    command.args(["-c", script]);
    let pid = harness.tessera().spawn(command).unwrap();
    let mut status = None;
    harness.wait_for(|harness| {
        status = harness
            .take_events()
            .into_iter()
            .find_map(|event| match event {
                Event::AppExited {
                    pid: exited,
                    status,
                } if exited == pid => Some(status),
                _ => None,
            });
        status.is_some()
    });
    status.unwrap().success()
}

#[test]
fn apps_reach_the_bus_and_nothing_is_activated() {
    let mut harness = Harness::with_config(Config {
        session_bus: true,
        ..Config::default()
    });
    let address = (harness.tessera().session_bus_address())
        .expect("a session bus (is dbus-daemon installed?)")
        .to_owned();
    let dir = PathBuf::from(
        address
            .strip_prefix("unix:path=")
            .unwrap()
            .split(',')
            .next()
            .unwrap(),
    )
    .parent()
    .unwrap()
    .to_owned();
    assert!(dir.exists());
    assert!(run(
        &mut harness,
        "dbus-send --session --print-reply --dest=org.freedesktop.DBus \
         /org/freedesktop/DBus org.freedesktop.DBus.GetId",
    ));
    // dconf is a typical activatable service on desktops
    assert!(!run(
        &mut harness,
        "dbus-send --session --print-reply --dest=ca.desrt.dconf / \
         org.freedesktop.DBus.Peer.Ping",
    ));
    drop(harness);
    assert!(!dir.exists());
}

#[test]
fn the_accessibility_bus_is_there_from_the_start() {
    let mut harness = Harness::with_config(Config {
        session_bus: true,
        ..Config::default()
    });
    assert!(run(
        &mut harness,
        "dbus-send --session --print-reply --dest=org.a11y.Bus /org/a11y/bus \
         org.a11y.Bus.GetAddress",
    ));
}
