//! Trees started for real, with and without cgroups (cgroups only where this process
//! may create them).

use std::{
    fs,
    io::Read,
    os::{fd::OwnedFd, unix::process::ExitStatusExt},
    path::PathBuf,
    process::ExitStatus,
    thread,
    time::{Duration, Instant},
};

use proctree::{Command, Events, Stdio, Supervisor, Tree, TreeEvent};

const SHIM: &str = env!("CARGO_BIN_EXE_proctree-shim");

/// A supervisor without cgroups, and one with them if they are available.
fn supervisors() -> Vec<Supervisor> {
    let mut supervisors = vec![Supervisor::without_cgroups().with_shim(SHIM)];
    let with = Supervisor::new().with_shim(SHIM);
    if with.cgroup().is_some() {
        supervisors.push(with);
    } else {
        eprintln!("no cgroups here, testing without them only");
    }
    supervisors
}

fn sh(script: &str) -> Command {
    let mut command = Command::new("sh");
    command.args(["-c", script]);
    command
}

/// Waits up to five seconds for `condition`.
fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "timed out waiting for {what}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// Whether a process exists and isn't a zombie.
fn alive(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        let state = stat.rsplit_once(") ").map(|(_, rest)| rest.as_bytes()[0]);
        state != Some(b'Z') && state != Some(b'X')
    })
}

fn state(pid: u32) -> u8 {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    stat.rsplit_once(") ").unwrap().1.as_bytes()[0]
}

fn comm(pid: u32) -> String {
    fs::read_to_string(format!("/proc/{pid}/comm"))
        .unwrap_or_default()
        .trim()
        .to_owned()
}

fn next(events: &mut Events) -> Option<TreeEvent> {
    events.wait().unwrap()
}

fn exited(status: ExitStatus) -> Option<TreeEvent> {
    Some(TreeEvent::Exited(status))
}

/// Waits until the tree has `count` processes named `name`, and returns them all.
fn wait_for_processes(tree: &Tree, name: &str, count: usize) -> Vec<u32> {
    let mut pids = Vec::new();
    wait_until("the processes to start", || {
        pids = tree.pids().unwrap();
        pids.iter().filter(|&&pid| comm(pid) == name).count() == count
    });
    pids
}

#[test]
fn exit_status() {
    for mut supervisor in supervisors() {
        let mut tree = supervisor.spawn(&mut sh("exit 3")).unwrap();
        let mut events = tree.take_events().unwrap();
        assert!(tree.take_events().is_none());
        assert_eq!(next(&mut events), exited(ExitStatus::from_raw(3 << 8)));
        assert_eq!(next(&mut events), Some(TreeEvent::Empty));
        assert_eq!(next(&mut events), None);
        assert!(tree.is_empty().unwrap());
        if let Some(cgroup) = tree.cgroup() {
            wait_until("the cgroup to be removed", || !cgroup.exists());
        }
    }
}

#[test]
fn errors_starting() {
    let mut supervisor = Supervisor::without_cgroups().with_shim(SHIM);
    let err = supervisor
        .spawn(&mut Command::new("proctree-no-such-program"))
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    let err = supervisor
        .spawn(&mut Command::new("/nonexistent/program"))
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    let err = supervisor
        .spawn(Command::new("true").current_dir("/nonexistent"))
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn output_and_environment() {
    for mut supervisor in supervisors() {
        let (mut read, write) = std::io::pipe().unwrap();
        let mut tree = supervisor
            .spawn(
                sh("echo \"$PROCTREE_TEST\" in \"$PWD\"")
                    .env("PROCTREE_TEST", "hello")
                    .current_dir("/")
                    .stdin(Stdio::Null)
                    .stdout(Stdio::Fd(OwnedFd::from(write))),
            )
            .unwrap();
        let mut output = String::new();
        read.read_to_string(&mut output).unwrap();
        assert_eq!(output, "hello in /\n");
        let mut events = tree.take_events().unwrap();
        assert_eq!(next(&mut events), exited(ExitStatus::from_raw(0)));
    }
}

#[test]
fn detached_processes_stay_in_the_tree() {
    for mut supervisor in supervisors() {
        // One escapes into a session of its own, one is orphaned by a double fork
        let mut tree = supervisor
            .spawn(&mut sh("setsid sleep 60 & (sleep 60 &); exit 0"))
            .unwrap();
        let mut events = tree.take_events().unwrap();
        assert_eq!(next(&mut events), exited(ExitStatus::from_raw(0)));
        let pids = wait_for_processes(&tree, "sleep", 2);
        assert_eq!(pids.len(), 2, "only the two sleeps: {pids:?}");
        tree.kill().unwrap();
        assert_eq!(next(&mut events), Some(TreeEvent::Empty));
        assert!(pids.iter().all(|&pid| !alive(pid)));
    }
}

#[test]
fn dropping_terminates_the_tree() {
    for mut supervisor in supervisors() {
        let mut tree = supervisor
            .spawn(&mut sh("setsid sleep 60 & exec sleep 61"))
            .unwrap();
        let cgroup = tree.cgroup().map(PathBuf::from);
        let mut events = tree.take_events().unwrap();
        let pids = wait_for_processes(&tree, "sleep", 2);
        drop(tree);
        assert_eq!(
            next(&mut events),
            exited(ExitStatus::from_raw(libc::SIGTERM))
        );
        assert_eq!(next(&mut events), Some(TreeEvent::Empty));
        assert!(pids.iter().all(|&pid| !alive(pid)));
        if let Some(cgroup) = cgroup {
            wait_until("the cgroup to be removed", || !cgroup.exists());
        }
    }
}

#[test]
fn killed_after_the_grace_period() {
    for mut supervisor in supervisors() {
        // Ignored signals stay ignored in sleep
        let mut tree = supervisor
            .spawn(
                sh("trap '' TERM; sleep 60 & exec sleep 61")
                    .grace_period(Duration::from_millis(200)),
            )
            .unwrap();
        let mut events = tree.take_events().unwrap();
        wait_for_processes(&tree, "sleep", 2);
        let start = Instant::now();
        drop(tree);
        assert_eq!(
            next(&mut events),
            exited(ExitStatus::from_raw(libc::SIGKILL))
        );
        assert_eq!(next(&mut events), Some(TreeEvent::Empty));
        let elapsed = start.elapsed();
        assert!(elapsed >= Duration::from_millis(200), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
    }
}

#[test]
fn trees_dont_hold_each_other_open() {
    for mut supervisor in supervisors() {
        let mut first = supervisor.spawn(Command::new("sleep").arg("60")).unwrap();
        let mut first_events = first.take_events().unwrap();
        // Started after the first tree's control pipe, which neither may inherit
        let mut second = supervisor.spawn(Command::new("sleep").arg("60")).unwrap();
        let mut plain = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        drop(first);
        assert_eq!(
            next(&mut first_events),
            exited(ExitStatus::from_raw(libc::SIGTERM))
        );
        assert_eq!(next(&mut first_events), Some(TreeEvent::Empty));
        let mut second_events = second.take_events().unwrap();
        assert!(alive(second.id()));
        second.kill().unwrap();
        assert_eq!(
            next(&mut second_events),
            exited(ExitStatus::from_raw(libc::SIGKILL))
        );
        // This process's own children are still its own to wait for
        plain.kill().unwrap();
        assert_eq!(plain.wait().unwrap().signal(), Some(libc::SIGKILL));
    }
}

#[test]
fn freezing() {
    for mut supervisor in supervisors() {
        let mut tree = supervisor
            .spawn(&mut sh("sleep 60 & exec sleep 61"))
            .unwrap();
        let pids = wait_for_processes(&tree, "sleep", 2);
        tree.freeze().unwrap();
        if let Some(cgroup) = tree.cgroup() {
            let events = fs::read_to_string(cgroup.join("cgroup.events")).unwrap();
            assert!(events.lines().any(|line| line == "frozen 1"), "{events}");
        } else {
            assert!(pids.iter().all(|&pid| state(pid) == b'T'));
        }
        tree.thaw().unwrap();
        if tree.cgroup().is_none() {
            assert!(pids.iter().all(|&pid| state(pid) != b'T'));
        }
        let mut events = tree.take_events().unwrap();
        tree.signal(libc::SIGTERM).unwrap();
        assert_eq!(
            next(&mut events),
            exited(ExitStatus::from_raw(libc::SIGTERM))
        );
        assert_eq!(next(&mut events), Some(TreeEvent::Empty));
    }
}

/// Run by [`supervisor_death_terminates_trees`] in a process of its own: starts a tree,
/// prints its processes and waits to be killed.
#[test]
#[ignore = "a helper for supervisor_death_terminates_trees"]
fn hold_a_tree() {
    let mut supervisor = Supervisor::without_cgroups().with_shim(SHIM);
    let tree = supervisor
        .spawn(&mut sh("setsid sleep 60 & exec sleep 61"))
        .unwrap();
    let pids = wait_for_processes(&tree, "sleep", 2);
    println!("pids {} {}", pids[0], pids[1]);
    thread::sleep(Duration::from_secs(60));
}

#[test]
fn supervisor_death_terminates_trees() {
    let mut holder = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "hold_a_tree", "--ignored", "--nocapture"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = holder.stdout.take().unwrap();
    let mut output = String::new();
    let mut buf = [0u8; 256];
    while !output.lines().any(|line| line.starts_with("pids ")) {
        let read = stdout.read(&mut buf).unwrap();
        assert!(read > 0, "the helper exited: {output}");
        output.push_str(std::str::from_utf8(&buf[..read]).unwrap());
    }
    let pids: Vec<u32> = (output.lines())
        .find_map(|line| line.strip_prefix("pids "))
        .unwrap()
        .split(' ')
        .map(|pid| pid.parse().unwrap())
        .collect();
    assert!(pids.iter().all(|&pid| alive(pid)));
    holder.kill().unwrap();
    holder.wait().unwrap();
    wait_until("the tree to be terminated", || {
        pids.iter().all(|&pid| !alive(pid))
    });
}
