//! The shim: a process between the supervisor and each tree's leader, which is the
//! tree's subreaper. Every process the leader starts stays its descendant, even if
//! the process in between exits, so the shim reaps them all, and when the supervisor
//! goes away (its end of the socket closes), it terminates them.
//!
//! It runs as `<shim> --proctree-shim --socket-fd <fd> [options] -- <program>
//! <args>...`, with the leader's environment, working directory and stdio, and its
//! end of the socket inherited as `<fd>`.

use std::{
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    path::PathBuf,
    process::{self, Command},
    time::{Duration, Instant},
};

use crate::sys::stat;

/// The first argument that makes a program run as the shim.
pub(crate) const FLAG: &str = "--proctree-shim";

/// Messages from the shim to the supervisor: a kind and a value, as two native-endian
/// `i32`s.
pub(crate) const STARTED: i32 = 1;
/// The leader started but isn't in the tree's cgroup.
pub(crate) const STARTED_WITHOUT_CGROUP: i32 = 2;
/// The leader couldn't be started; the value is the error number.
pub(crate) const FAILED: i32 = 3;
/// The leader exited; the value is its wait status.
pub(crate) const EXITED: i32 = 4;
/// Every process of the tree has exited.
pub(crate) const EMPTY: i32 = 5;

/// What the shim was asked to do.
#[derive(Debug, Default)]
struct Options {
    socket_fd: i32,
    cgroup: Option<PathBuf>,
    grace: Duration,
    process_group: bool,
    program: OsString,
    args: Vec<OsString>,
}

impl Options {
    fn parse(mut args: impl Iterator<Item = OsString>) -> Option<Self> {
        let mut options = Self::default();
        loop {
            let arg = args.next()?;
            match arg.to_str()? {
                "--socket-fd" => options.socket_fd = args.next()?.to_str()?.parse().ok()?,
                "--cgroup" => options.cgroup = Some(args.next()?.into()),
                "--grace-ms" => {
                    options.grace = Duration::from_millis(args.next()?.to_str()?.parse().ok()?)
                }
                "--process-group" => options.process_group = true,
                "--" => break,
                _ => return None,
            }
        }
        if options.socket_fd <= 2 {
            return None;
        }
        options.program = args.next()?;
        options.args = args.collect();
        Some(options)
    }
}

/// The shim's main function, given the arguments after [`FLAG`]: runs the tree and
/// exits.
pub(crate) fn main(args: impl Iterator<Item = OsString>) -> ! {
    let Some(options) = Options::parse(args) else {
        eprintln!("proctree shim: wrong arguments; it is started by proctree");
        process::exit(2);
    };
    // The process name, which is "exe" when the shim is /proc/self/exe
    // Safety: a NUL-terminated name
    unsafe { libc::prctl(libc::PR_SET_NAME, c"proctree-shim".as_ptr(), 0, 0, 0) };
    // Safety: the supervisor passes the socket as this file descriptor
    let socket = unsafe { UnixStream::from_raw_fd(options.socket_fd) };
    match run(&options, socket) {
        Ok(()) => process::exit(0),
        Err(err) => {
            eprintln!("proctree shim: {err}");
            process::exit(1);
        }
    }
}

struct Shim {
    socket: UnixStream,
    leader: u32,
    leader_exited: bool,
    /// A signalfd for SIGCHLD.
    signals: fs::File,
}

fn run(options: &Options, mut socket: UnixStream) -> io::Result<()> {
    // Not passed on to the leader
    set_cloexec(socket.as_raw_fd())?;
    // Safety: no pointers
    if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let signals = sigchld_fd()?;

    let mut command = Command::new(&options.program);
    command.args(&options.args);
    if options.process_group {
        command.process_group(0);
    }
    let procs = match &options.cgroup {
        Some(cgroup) => Some(
            fs::OpenOptions::new()
                .write(true)
                .open(cgroup.join("cgroup.procs"))?,
        ),
        None => None,
    };
    if let Some(procs) = &procs {
        let procs = procs.as_raw_fd();
        // Joins the cgroup before exec, so that it contains everything the leader
        // starts. A failure leaves the leader outside, which is noticed below.
        // Safety: only write(2), which is async-signal-safe
        unsafe {
            command.pre_exec(move || {
                libc::write(procs, c"0".as_ptr().cast(), 1);
                Ok(())
            });
        }
    }
    // std resets the signal mask and SIGPIPE in the child
    let leader = match command.spawn() {
        Ok(child) => child.id(),
        Err(err) => {
            send(&mut socket, FAILED, err.raw_os_error().unwrap_or(libc::EIO));
            return Ok(());
        }
    };
    drop(procs);
    let in_cgroup = options.cgroup.as_ref().is_some_and(|cgroup| {
        let name = cgroup.file_name().unwrap_or_default().to_string_lossy();
        fs::read_to_string(format!("/proc/{leader}/cgroup")).is_ok_and(|membership| {
            (membership.lines())
                .filter_map(|line| line.strip_prefix("0::"))
                .any(|path| path.ends_with(&*name))
        })
    });
    let kind = if in_cgroup || options.cgroup.is_none() {
        STARTED
    } else {
        STARTED_WITHOUT_CGROUP
    };
    send(&mut socket, kind, leader as i32);

    let mut shim = Shim {
        socket,
        leader,
        leader_exited: false,
        signals,
    };
    shim.supervise(options)?;
    send(&mut shim.socket, EMPTY, 0);
    if let Some(cgroup) = &options.cgroup {
        let _ = fs::remove_dir(cgroup);
    }
    Ok(())
}

impl Shim {
    /// Reaps the tree's processes until it's empty, terminating it if the socket
    /// closes first.
    fn supervise(&mut self, options: &Options) -> io::Result<()> {
        loop {
            let mut fds = [
                libc::pollfd {
                    fd: self.socket.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.signals.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            // Safety: two valid pollfds
            if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            self.drain_signals();
            if self.reap() {
                return Ok(());
            }
            if fds[0].revents != 0 {
                let mut buf = [0u8; 64];
                match self.socket.read(&mut buf) {
                    Ok(0) => return self.terminate(options.grace),
                    Ok(_) => {}
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => return self.terminate(options.grace),
                }
            }
        }
    }

    /// Sends `SIGTERM` to the shim's children (the leader, and the processes orphaned
    /// within the tree) as they appear, until they're gone or the grace period is
    /// over, then kills what is left. A child's PID can't be reused before the shim
    /// reaps it, so signalling children by number is safe.
    fn terminate(&mut self, grace: Duration) -> io::Result<()> {
        let deadline = Instant::now() + grace;
        let mut terminated = Vec::new();
        loop {
            if self.reap() {
                return Ok(());
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            for child in children()? {
                if !terminated.contains(&child) {
                    // Safety: no pointers
                    unsafe { libc::kill(child as i32, libc::SIGTERM) };
                    terminated.push(child);
                }
            }
            self.wait_for_child((deadline - now).min(Duration::from_millis(50)));
        }
        loop {
            for child in children()? {
                // Safety: no pointers
                unsafe { libc::kill(child as i32, libc::SIGKILL) };
            }
            self.wait_for_child(Duration::from_millis(50));
            if self.reap() {
                return Ok(());
            }
        }
    }

    /// Reaps exited children, reporting the leader's exit. Returns whether no
    /// children are left.
    fn reap(&mut self) -> bool {
        loop {
            let mut status = 0;
            // Safety: a valid status pointer
            let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
            if pid > 0 && pid as u32 == self.leader {
                self.leader_exited = true;
                send(&mut self.socket, EXITED, status);
            } else if pid == 0 {
                return false;
            } else if pid < 0 {
                match io::Error::last_os_error().raw_os_error() {
                    Some(libc::EINTR) => {}
                    // Only possible after the leader was reaped
                    Some(libc::ECHILD) => return self.leader_exited,
                    _ => return false,
                }
            }
        }
    }

    fn wait_for_child(&mut self, timeout: Duration) {
        let mut fd = libc::pollfd {
            fd: self.signals.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // Safety: one valid pollfd
        unsafe { libc::poll(&mut fd, 1, timeout.as_millis() as i32) };
        self.drain_signals();
    }

    fn drain_signals(&mut self) {
        let mut buf = [0u8; std::mem::size_of::<libc::signalfd_siginfo>() * 8];
        while matches!(self.signals.read(&mut buf), Ok(read) if read > 0) {}
    }
}

/// The shim's children, from `/proc`.
fn children() -> io::Result<Vec<u32>> {
    let me = process::id() as i32;
    let mut children = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let Some(pid) = entry?
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        else {
            continue;
        };
        if stat(pid).is_some_and(|stat| stat.parent == me) {
            children.push(pid);
        }
    }
    Ok(children)
}

/// Blocks `SIGCHLD` and returns a non-blocking signalfd for it.
fn sigchld_fd() -> io::Result<fs::File> {
    // Safety: valid signal sets; the fd is new and owned by nothing else
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGCHLD);
        libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        let fd = libc::signalfd(-1, &set, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(fs::File::from_raw_fd(fd))
    }
}

fn set_cloexec(fd: i32) -> io::Result<()> {
    // Safety: no pointers
    let result = unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Sends a message to the supervisor. If it's gone, the message is dropped (Rust
/// programs ignore SIGPIPE).
fn send(socket: &mut UnixStream, kind: i32, value: i32) {
    let mut message = [0u8; 8];
    message[..4].copy_from_slice(&kind.to_ne_bytes());
    message[4..].copy_from_slice(&value.to_ne_bytes());
    let _ = socket.write_all(&message);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options() {
        let args = [
            "--socket-fd",
            "7",
            "--cgroup",
            "/cg",
            "--grace-ms",
            "5",
            "--process-group",
            "--",
            "sh",
            "-c",
            "x",
        ];
        let options = Options::parse(args.into_iter().map(OsString::from)).unwrap();
        assert_eq!(options.socket_fd, 7);
        assert_eq!(options.cgroup, Some(PathBuf::from("/cg")));
        assert_eq!(options.grace, Duration::from_millis(5));
        assert!(options.process_group);
        assert_eq!(options.program, "sh");
        assert_eq!(options.args, ["-c", "x"]);
        assert!(Options::parse(["--what"].into_iter().map(OsString::from)).is_none());
        assert!(Options::parse(["--"].into_iter().map(OsString::from)).is_none());
        // No socket
        assert!(Options::parse(["--", "sh"].into_iter().map(OsString::from)).is_none());
    }
}
