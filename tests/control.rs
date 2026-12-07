//! The control socket and the `tessera` CLI, against the real server binary. Windows
//! need real apps, so they are checked in `testing/smoke_test.py`, except for a test
//! client's that closes at the wrong moment.

mod common;

use wayland_protocols::xdg::shell::client::xdg_surface;

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    sync::{Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
};

/// Held by each test while its servers run: the CLI finds a server by itself only if
/// it is the only one this process started.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The server, running until dropped (which closes its stdin, like an MCP client
/// disconnecting).
struct Server {
    child: Child,
    socket: PathBuf,
}

impl Server {
    fn start() -> Self {
        Self::with_args(&[])
    }

    fn with_args(args: &[&str]) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_agent-compositor"))
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR").expect("XDG_RUNTIME_DIR is set");
        let socket = PathBuf::from(runtime_dir)
            .join("agent-compositor")
            .join(format!("{}.sock", child.id()));
        let start = Instant::now();
        while !socket.exists() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "no control socket"
            );
            thread::sleep(Duration::from_millis(10));
        }
        Self { child, socket }
    }

    /// Runs the CLI, finding the server by itself: it is the one this process (the
    /// CLI's parent) started.
    fn cli(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_tessera"))
            .args(args)
            .env_remove("TESSERA_SOCKET")
            .output()
            .unwrap()
    }

    /// Runs the CLI and returns its stdout, checking that it succeeded.
    fn ok(&self, args: &[&str]) -> String {
        let output = self.cli(args);
        assert!(
            output.status.success(),
            "tessera {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    /// Runs the CLI and returns its error message, checking that it failed.
    fn fails(&self, args: &[&str]) -> String {
        let output = self.cli(args);
        assert_eq!(output.status.code(), Some(1), "tessera {args:?}");
        assert!(output.stdout.is_empty());
        String::from_utf8(output.stderr).unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

#[test]
fn cli() {
    let _serial = serial();
    let server = Server::start();

    let instances = server.ok(&["instances"]);
    let ours = format!("pid={} ", server.child.id());
    let selected = instances.lines().find(|line| line.ends_with(" selected"));
    assert!(
        selected.is_some_and(|line| line.starts_with(&ours)),
        "{instances}"
    );

    assert_eq!(server.ok(&["windows"]), "");
    assert_eq!(server.ok(&["--json", "windows"]), "[]\n");

    // Apps get the socket, and run in the CLI's directory
    let socket = server.socket.to_str().unwrap();
    let script =
        format!("test \"$TESSERA_SOCKET\" = '{socket}' && test \"$PWD\" = \"$1\" && exit 3");
    let cwd = std::env::current_dir().unwrap();
    let started = server.ok(&[
        "run",
        "--no-wait",
        "sh",
        "-c",
        &script,
        "sh",
        cwd.to_str().unwrap(),
    ]);
    let pid = started.trim().strip_prefix("pid=").expect(&started);
    assert_eq!(server.ok(&["wait", "exit", pid]), "code=3\n");
    assert!(
        server
            .fails(&["wait", "exit", "1"])
            .contains("wasn't started")
    );

    // A program without a window
    let error = server.fails(&["run", "--timeout", "0.2", "sleep", "10"]);
    assert!(error.contains("opened no window within 0.2 s"), "{error}");
    let error = server.fails(&["run", "false"]);
    assert!(
        error.contains("exited (code=1) without opening a window"),
        "{error}"
    );
    assert!(
        server
            .fails(&["run", "/nonexistent"])
            .contains("cannot start")
    );
    let error = server.fails(&["run", "sh", "-c", "echo 'no display' >&2; exit 1"]);
    assert!(
        error.contains("without opening a window; its output ended with:\nno display\n"),
        "{error}"
    );

    // Apps' output, both streams in the order written (the pauses let the reading
    // threads take each in turn)
    let script = "echo out; sleep 0.1; echo err >&2; sleep 0.1; printf 'ř'";
    let started = server.ok(&["run", "--no-wait", "sh", "-c", script]);
    let pid = started.trim().strip_prefix("pid=").expect(&started);
    assert_eq!(server.ok(&["wait", "exit", pid]), "code=0\n");
    assert_eq!(server.ok(&["logs", pid]), "out\nerr\nř");
    assert_eq!(server.ok(&["logs", "--stderr", pid]), "err\n");
    assert_eq!(server.ok(&["logs", "--stdout", "-n", "1", pid]), "ř");
    assert_eq!(server.ok(&["logs", "-n", "2", pid]), "err\nř");
    assert_eq!(server.ok(&["logs", "-n", "0", pid]), "");
    assert_eq!(
        server.ok(&["--json", "logs", "-n", "1", pid]),
        "{\"stream\":\"stdout\",\"offset\":8,\"text\":\"ř\"}\n{\"dropped\":0}\n"
    );
    let apps = server.ok(&["apps"]);
    assert!(
        apps.contains(&format!("pid={pid} code=0 command=\"sh -c 'echo out; ")),
        "{apps}"
    );
    assert!(server.fails(&["logs", "1"]).contains("wasn't started"));
    assert_eq!(
        server.cli(&["logs", "1", "--timeout", "1"]).status.code(),
        Some(2)
    );
    // Following until every process has exited, or until the timeout
    let started = server.ok(&["run", "--no-wait", "sh", "-c", "echo a; sleep 0.3; echo b"]);
    let pid = started.trim().strip_prefix("pid=").expect(&started);
    assert_eq!(server.ok(&["logs", "-f", pid]), "a\nb\n");
    let started = server.ok(&["run", "--no-wait", "sh", "-c", "echo a; exec sleep 10"]);
    let pid = started.trim().strip_prefix("pid=").expect(&started);
    let start = Instant::now();
    assert_eq!(server.ok(&["logs", "-f", "--timeout", "0.5", pid]), "a\n");
    assert!(start.elapsed() < Duration::from_secs(5));

    assert!(
        server
            .fails(&["screenshot", "1", "-o", "x.png"])
            .contains("window 1")
    );
    assert!(server.fails(&["wait", "idle", "1"]).contains("no window 1"));
    assert!(
        server
            .fails(&["wait", "closed", "1"])
            .contains("no window 1")
    );
    let error = server.fails(&["wait", "window", "--timeout", "0.1"]);
    assert!(error.contains("no matching window"), "{error}");

    // Input needs a window; mistakes in arguments are usage errors
    let error = server.fails(&["click", "1", "--at", "1,1"]);
    assert!(error.contains("no window with ID 1"), "{error}");
    assert!(
        server
            .fails(&["key", "1", "shift", "--hold", "0"])
            .contains("more than 0")
    );
    assert!(
        server
            .fails(&["key", "1", "a", "b", "--hold", "1"])
            .contains("one key")
    );
    assert!(
        server
            .fails(&["click", "1", "--count", "0"])
            .contains("--count")
    );
    for args in [
        &["click", "1", "--screenshot", "2"][..],
        &["click", "1", "--at", "1"],
        &["key", "1"],
        &["window", "resize", "1", "100"],
        &["scroll", "1", "sideways"],
    ] {
        assert_eq!(server.cli(args).status.code(), Some(2), "tessera {args:?}");
    }
    // Devices, touch and text input
    assert_eq!(server.ok(&["device", "list"]), "pointer\nkeyboard\n");
    let error = server.fails(&["touch", "tap", "1", "--at", "1,1"]);
    assert!(error.contains("no window with ID 1"), "{error}");
    server.ok(&["device", "add", "touch"]);
    server.ok(&["device", "remove", "pointer"]);
    assert_eq!(
        server.ok(&["--json", "device", "list"]),
        "[\"keyboard\",\"touch\"]\n"
    );
    server.ok(&["touch", "cancel"]);
    server.ok(&["device", "remove", "touch"]);
    assert!(server.fails(&["touch", "cancel"]).contains("no touch"));
    server.ok(&["device", "add", "pointer"]);
    assert_eq!(server.ok(&["ime", "status"]), "none\n");
    assert_eq!(server.ok(&["--json", "ime", "status"]), "");
    assert!(
        server
            .fails(&["window", "decorations", "1", "server"])
            .contains("--server-side-decorations")
    );
    assert!(
        server
            .fails(&["window", "decorations", "1"])
            .contains("no window")
    );
    assert!(
        server
            .fails(&["scroll", "1", "down", "--pixels", "50"])
            .contains("finger")
    );
    // Touchpad gestures need a window too; bad arguments fail before that
    let error = server.fails(&["pointer-gesture", "pinch", "1", "--scale", "2"]);
    assert!(error.contains("no window with ID 1"), "{error}");
    let error = server.fails(&["pointer-gesture", "pinch", "1", "--scale", "0"]);
    assert!(error.contains("--scale"), "{error}");
    let error = server.fails(&["pointer-gesture", "swipe", "1", "--fingers", "0"]);
    assert!(error.contains("--fingers"), "{error}");
    for args in [
        &["pointer-gesture", "hold", "1", "--cancel", "--no-end"][..],
        &["pointer-gesture", "swipe", "1", "--by", "1"],
        &["pointer-gesture", "rotate", "1"],
        &["touch", "points", "1", "down:1"],
        &["touch", "points", "1"],
        &["ime", "preedit", "1", "ab", "--cursor", "1", "--no-cursor"],
        &["scroll", "1", "down", "--source", "sideways"],
    ] {
        assert_eq!(server.cli(args).status.code(), Some(2), "tessera {args:?}");
    }

    assert!(server.fails(&["clipboard", "get"]).contains("empty"));
    server.ok(&["clipboard", "set", "a\nb"]);
    assert_eq!(server.ok(&["clipboard", "get"]), "a\nb");
    let primary = server.cli(&["clipboard", "get", "--primary"]);
    assert_eq!(primary.status.code(), Some(1));

    // Events stream until the timeout
    let events = thread::scope(|scope| {
        let events = scope.spawn(|| server.ok(&["--json", "events", "--timeout", "2"]));
        thread::sleep(Duration::from_millis(500));
        server.ok(&["run", "--no-wait", "sh", "-c", "exit 4"]);
        events.join().unwrap()
    });
    let event: serde_json::Value = serde_json::from_str(events.trim()).expect(&events);
    assert_eq!(event["type"], "app-exited");
    assert_eq!(event["code"], 4);

    // The protocol directly: a bad request, and a closed connection cancels a request
    let mut stream = UnixStream::connect(&server.socket).unwrap();
    stream.write_all(b"{\"cmd\": \"bogus\"}\n").unwrap();
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line).unwrap();
    assert!(line.starts_with("{\"error\":\"bad request"), "{line}");
    let mut stream = UnixStream::connect(&server.socket).unwrap();
    stream.write_all(b"{\"cmd\": \"events\"}\n").unwrap();
    drop(stream);
    assert_eq!(server.ok(&["windows"]), "");

    let socket = server.socket.clone();
    drop(server);
    assert!(!socket.exists(), "the socket is removed on exit");
}

/// Commands that print about a window after it settled fail if it closed meanwhile,
/// as when its app crashes, rather than printing about a window that is gone.
#[test]
fn window_closes_meanwhile() {
    let _serial = serial();
    let server = Server::with_args(&["--server-side-decorations"]);
    // The compositor's Wayland socket, as apps get it
    let started = server.ok(&[
        "run",
        "--no-wait",
        "sh",
        "-c",
        "printf %s \"$WAYLAND_DISPLAY\"",
    ]);
    let pid = started.trim().strip_prefix("pid=").expect(&started);
    server.ok(&["wait", "exit", pid]);
    let display =
        PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap()).join(server.ok(&["logs", pid]));

    for (args, error) in [
        (
            &["window", "decorations", "ID", "client"][..],
            "its decorations were set",
        ),
        (
            &["window", "resize", "ID", "100x100"],
            "it was asked to resize",
        ),
    ] {
        let id = closing_window(&server, &display);
        let args: Vec<&str> = (args.iter())
            .map(|&arg| if arg == "ID" { id.as_str() } else { arg })
            .collect();
        let message = server.fails(&args);
        let expected = format!("window {id} closed after {error}");
        assert!(message.contains(&expected), "tessera {args:?}: {message}");
    }
}

/// Opens a window that disconnects its client at its next configure, with a thread
/// that waits for it, and returns its ID.
fn closing_window(server: &Server, display: &std::path::Path) -> String {
    use wayland_protocols::xdg::decoration::zv1::client::zxdg_decoration_manager_v1::ZxdgDecorationManagerV1;

    let mut client = common::TestClient::new(UnixStream::connect(display).unwrap());
    client.blocking_roundtrip();
    let decorations: ZxdgDecorationManagerV1 = client.bind(1..=1);
    let (compositor, wm_base) = (client.compositor(), client.wm_base());
    let qh = client.qh.clone();
    let surface = compositor.create_surface(&qh, ());
    let toplevel = wm_base
        .get_xdg_surface(&surface, &qh, ())
        .get_toplevel(&qh, ());
    toplevel.set_app_id("closing".to_owned());
    decorations.get_toplevel_decoration(&toplevel, &qh, ());
    surface.commit();
    client.blocking_roundtrip();
    surface.attach(Some(&client.solid_buffer(50, 50, 0xff0000)), 0, 0);
    surface.commit();
    client.blocking_roundtrip();
    let window = server.ok(&["wait", "window", "--app-id", "closing"]);
    let id = window.strip_prefix("id=").expect(&window);
    let id = id.split(' ').next().unwrap().to_owned();
    // Configures sent so far, such as for focus
    client.blocking_roundtrip();
    client.take_received();
    thread::spawn(move || {
        loop {
            client.blocking_dispatch();
            let configured = client.take_received().into_iter().any(|received| {
                matches!(
                    received,
                    common::Received::XdgSurface(_, xdg_surface::Event::Configure { .. })
                )
            });
            if configured {
                // Dropping the client closes its connection
                return;
            }
        }
    });
    id
}

/// Standalone mode, with a command and without.
#[test]
fn standalone() {
    let _serial = serial();
    let server = env!("CARGO_BIN_EXE_agent-compositor");
    let tessera = env!("CARGO_BIN_EXE_tessera");

    // The command gets the compositor's variables, and its status is the server's;
    // apps are stopped when it exits
    let script = "test -n \"$WAYLAND_DISPLAY\" && \"$1\" --json windows && \
                  \"$1\" run --no-wait sleep 100 && exit 7";
    let output = Command::new(server)
        .args(["serve", "--scale", "2", "sh", "-c", script, "sh", tessera])
        .env_remove("TESSERA_SOCKET")
        .stderr(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let pid = stdout.strip_prefix("[]\n").expect(&stdout);
    let pid = pid.trim().strip_prefix("pid=").expect(&stdout);
    // Its shim stops it once the compositor is gone
    let start = Instant::now();
    while PathBuf::from(format!("/proc/{pid}")).exists() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the app is stopped"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let status = Command::new(server)
        .args(["serve", "--", "sh", "-c", "kill -9 $$"])
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(128 + 9));

    // Without a command: a line once ready, then until SIGTERM
    let mut child = Command::new(server)
        .arg("serve")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut ready)
        .unwrap();
    let socket = ready
        .trim()
        .split_once(" socket=")
        .and_then(|(display, socket)| {
            assert!(display.starts_with("display=\"wayland-"), "{ready}");
            socket.strip_prefix('"')?.strip_suffix('"')
        })
        .expect(&ready)
        .to_owned();
    let output = Command::new(tessera)
        .args(["--socket", &socket, "windows"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let killed = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    assert!(child.wait().unwrap().success());
    assert!(
        !PathBuf::from(socket).exists(),
        "the socket is removed on exit"
    );
}
