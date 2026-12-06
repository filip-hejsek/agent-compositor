//! Starts processes in trees they can't escape, on Linux.
//!
//! A [`Tree`] is a process (its leader) and everything it starts, even processes
//! that detach with a double fork or `setsid`. Each tree has a shim process as its
//! subreaper (`PR_SET_CHILD_SUBREAPER`): orphans within the tree become the shim's
//! children instead of init's, so the shim reaps them and they stay findable as its
//! descendants. When a [`cgroup`](Supervisor::cgroup) is available (a cgroup v2
//! subtree that this process may write to), each tree also gets a cgroup of its own,
//! which lists its processes exactly, freezes them, and kills them atomically.
//!
//! A tree lives until all its processes have exited, or until its [`Tree`] is
//! dropped or the supervising process exits for any reason: then the shim sends the
//! tree's processes `SIGTERM`, waits for a grace period, and kills what is left.
//!
//! The shim is a program: either the supervising program itself, if its `main`
//! starts with [`run_shim_if_requested`], or the `proctree-shim` binary of this
//! crate (see [`Supervisor::new`] for where it's looked for). The supervising
//! process doesn't become a subreaper itself, so it gets no unexpected children,
//! and other code in it can keep waiting for its own child processes.
//!
//! ```no_run
//! use proctree::{Command, Supervisor, TreeEvent};
//!
//! fn main() -> std::io::Result<()> {
//!     proctree::run_shim_if_requested();
//!     let mut supervisor = Supervisor::new();
//!     let mut tree = supervisor.spawn(Command::new("sh").args(["-c", "sleep 60 & exit 3"]))?;
//!     let mut events = tree.take_events().unwrap();
//!     // The leader exits, but the tree goes on until `sleep` exits or is killed
//!     assert!(matches!(events.wait()?, Some(TreeEvent::Exited(_))));
//!     assert_eq!(tree.pids()?.len(), 1);
//!     tree.kill()?;
//!     assert!(matches!(events.wait()?, Some(TreeEvent::Empty)));
//!     Ok(())
//! }
//! ```

use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read},
    net::Shutdown,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
        unix::{
            ffi::OsStrExt,
            net::UnixStream,
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::{Path, PathBuf},
    process::ExitStatus,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};

mod shim;
mod sys;

/// How long a tree's processes get to exit after `SIGTERM` when the tree is dropped,
/// unless set with [`Command::grace_period`].
pub const DEFAULT_GRACE_PERIOD: Duration = Duration::from_secs(2);

/// Set once this program has shown that it can serve as the shim.
static SELF_IS_SHIM: AtomicBool = AtomicBool::new(false);

/// Makes this program serve as the shim, so that it needs no `proctree-shim` binary:
/// call it first thing in `main`.
///
/// When the program was started as a shim, this runs the shim and exits. Otherwise,
/// it returns, and supervisors in this process start their shims by running this
/// program again (through `/proc/self/exe`, so that works even if the program was
/// replaced or removed since).
pub fn run_shim_if_requested() {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() == Some(OsStr::new(shim::FLAG)) {
        shim::main(args);
    }
    SELF_IS_SHIM.store(true, Ordering::Relaxed);
}

/// Starts [`Tree`]s.
#[derive(Debug)]
pub struct Supervisor {
    /// The cgroup this process is in, if trees can get cgroups under it.
    cgroup: Option<PathBuf>,
    /// The shim program, if one was found.
    shim: Option<PathBuf>,
}

impl Supervisor {
    /// A supervisor that gives each tree a cgroup if it can: if cgroup v2 is mounted
    /// and this process may create cgroups under its own (as when it runs in a
    /// delegated subtree, such as a systemd unit with `Delegate=yes`, or as root).
    ///
    /// The shim is this program if it called [`run_shim_if_requested`], or else
    /// `proctree-shim` in the directory of this program or the one above it (where
    /// Cargo puts test binaries), or else in `PATH`.
    pub fn new() -> Self {
        Self {
            cgroup: own_cgroup().filter(|dir| can_create_cgroup(dir)),
            shim: find_shim(),
        }
    }

    /// A supervisor that gives trees no cgroups. Their processes are then found as
    /// the shim's descendants in `/proc`.
    pub fn without_cgroups() -> Self {
        Self {
            cgroup: None,
            shim: find_shim(),
        }
    }

    /// Uses `shim` as the shim program: this crate's `proctree-shim`, or any program
    /// that calls [`run_shim_if_requested`] first.
    pub fn with_shim(mut self, shim: impl Into<PathBuf>) -> Self {
        self.shim = Some(shim.into());
        self
    }

    /// The cgroup under which trees get cgroups of their own, if any.
    pub fn cgroup(&self) -> Option<&Path> {
        self.cgroup.as_deref()
    }

    /// Starts a tree with `command` as its leader.
    ///
    /// Returns once the leader's program runs, or with the error that kept it from
    /// running, as with [`std::process::Command::spawn`].
    pub fn spawn(&mut self, command: &mut Command) -> io::Result<Tree> {
        let shim = self.shim.as_ref().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "no proctree shim program found")
        })?;
        let cgroup = match &self.cgroup {
            Some(parent) => create_cgroup(parent).ok(),
            None => None,
        };
        let result = spawn_shim(shim, command, cgroup.as_deref());
        if result.is_err()
            && let Some(cgroup) = &cgroup
        {
            let _ = fs::remove_dir(cgroup);
        }
        result
    }
}

impl Default for Supervisor {
    fn default() -> Self {
        Self::new()
    }
}

/// Starts a shim for a tree.
fn spawn_shim(shim: &Path, command: &mut Command, cgroup: Option<&Path>) -> io::Result<Tree> {
    let (socket, shim_socket) = UnixStream::pair()?;
    let shim_socket = above_stdio(shim_socket.into())?;
    let mut shim_command = std::process::Command::new(shim);
    shim_command
        // For ps, rather than /proc/self/exe
        .arg0("proctree-shim")
        .arg(shim::FLAG)
        .arg("--socket-fd")
        .arg(shim_socket.as_raw_fd().to_string())
        .arg("--grace-ms")
        .arg(command.grace.as_millis().to_string());
    if command.process_group {
        shim_command.arg("--process-group");
    }
    if let Some(cgroup) = cgroup {
        shim_command.arg("--cgroup").arg(cgroup);
    }
    shim_command
        .arg("--")
        .arg(&command.program)
        .args(&command.args)
        .env_clear()
        .envs(&command.env)
        .stdin(command.stdin.to_std()?)
        .stdout(command.stdout.to_std()?)
        .stderr(command.stderr.to_std()?)
        // Not in this process's group, so that signals meant for it (such as Ctrl-C
        // in a terminal) don't stop the shim and leave the tree alone
        .process_group(0);
    if let Some(dir) = &command.cwd {
        shim_command.current_dir(dir);
    }
    let fd = shim_socket.as_raw_fd();
    // Only this one file descriptor is made inheritable, in the child. It keeps its
    // number, since moving it with dup2 could overwrite the pipe through which std
    // reports exec errors, and it is above 2, where std puts the shim's stdio.
    // Safety: only fcntl(2), which is async-signal-safe
    unsafe {
        shim_command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = shim_command.spawn()?;
    drop(shim_command);
    drop(shim_socket);
    let shim_pid = child.id();
    // While the shim is this process's unreaped child, its PID can't be reused
    let shim_pidfd = pidfd_open(shim_pid as i32).ok();
    thread::spawn(move || child.wait());

    let mut events = Events {
        stream: socket.try_clone()?,
        done: false,
    };
    let (kind, value) = events
        .read_message()?
        .ok_or_else(|| io::Error::other("the shim exited before starting the process"))?;
    let cgroup = match kind {
        shim::STARTED => cgroup.map(Path::to_owned),
        shim::STARTED_WITHOUT_CGROUP => {
            if let Some(cgroup) = cgroup {
                let _ = fs::remove_dir(cgroup);
            }
            None
        }
        shim::FAILED => return Err(io::Error::from_raw_os_error(value)),
        _ => return Err(io::Error::other("unexpected message from the shim")),
    };
    Ok(Tree {
        pid: value as u32,
        shim_pid: shim_pid as i32,
        shim: shim_pidfd,
        socket,
        events: Some(events),
        cgroup,
    })
}

/// The file descriptor itself if it's above 2, or else a duplicate that is (only
/// possible if this process has closed one of its stdio file descriptors).
fn above_stdio(fd: OwnedFd) -> io::Result<OwnedFd> {
    if fd.as_raw_fd() > 2 {
        return Ok(fd);
    }
    // Safety: a valid file descriptor
    let new = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if new < 0 {
        return Err(io::Error::last_os_error());
    }
    // Safety: just opened, and owned by nothing else
    Ok(unsafe { OwnedFd::from_raw_fd(new) })
}

/// What a tree's leader runs, like [`std::process::Command`].
///
/// The environment starts as this process's. The leader gets the file descriptors
/// that aren't close-on-exec, like with [`std::process::Command`].
#[derive(Debug)]
pub struct Command {
    program: OsString,
    args: Vec<OsString>,
    env: HashMap<OsString, OsString>,
    cwd: Option<PathBuf>,
    stdin: Stdio,
    stdout: Stdio,
    stderr: Stdio,
    process_group: bool,
    grace: Duration,
}

impl Command {
    /// A command that runs `program`, searched for in the `PATH` of its environment
    /// if it has no slash.
    pub fn new(program: impl AsRef<OsStr>) -> Self {
        Self {
            program: program.as_ref().to_owned(),
            args: Vec::new(),
            env: std::env::vars_os().collect(),
            cwd: None,
            stdin: Stdio::Inherit,
            stdout: Stdio::Inherit,
            stderr: Stdio::Inherit,
            process_group: true,
            grace: DEFAULT_GRACE_PERIOD,
        }
    }

    /// Adds an argument.
    pub fn arg(&mut self, arg: impl AsRef<OsStr>) -> &mut Self {
        self.args.push(arg.as_ref().to_owned());
        self
    }

    /// Adds arguments.
    pub fn args(&mut self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> &mut Self {
        self.args
            .extend(args.into_iter().map(|arg| arg.as_ref().to_owned()));
        self
    }

    /// Sets an environment variable.
    pub fn env(&mut self, key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> &mut Self {
        self.env
            .insert(key.as_ref().to_owned(), value.as_ref().to_owned());
        self
    }

    /// Removes an environment variable.
    pub fn env_remove(&mut self, key: impl AsRef<OsStr>) -> &mut Self {
        self.env.remove(key.as_ref());
        self
    }

    /// Removes every environment variable.
    pub fn env_clear(&mut self) -> &mut Self {
        self.env.clear();
        self
    }

    /// Sets the working directory.
    pub fn current_dir(&mut self, dir: impl AsRef<Path>) -> &mut Self {
        self.cwd = Some(dir.as_ref().to_owned());
        self
    }

    /// Sets the leader's stdin. Inherited by default.
    pub fn stdin(&mut self, stdio: Stdio) -> &mut Self {
        self.stdin = stdio;
        self
    }

    /// Sets the leader's stdout. Inherited by default.
    pub fn stdout(&mut self, stdio: Stdio) -> &mut Self {
        self.stdout = stdio;
        self
    }

    /// Sets the leader's stderr. Inherited by default.
    pub fn stderr(&mut self, stdio: Stdio) -> &mut Self {
        self.stderr = stdio;
        self
    }

    /// Whether the leader gets a process group of its own (the default) or stays in
    /// the shim's, which is also of its own.
    pub fn process_group(&mut self, own: bool) -> &mut Self {
        self.process_group = own;
        self
    }

    /// How long the tree's processes get to exit after `SIGTERM` when the [`Tree`] is
    /// dropped or the supervising process exits, before they are killed.
    pub fn grace_period(&mut self, grace: Duration) -> &mut Self {
        self.grace = grace;
        self
    }
}

impl From<&std::process::Command> for Command {
    /// Takes the program, arguments, environment changes and working directory.
    /// Not what [`std::process::Command::env_clear`] did, nor stdio, which can't be
    /// read back.
    fn from(command: &std::process::Command) -> Self {
        let mut new = Self::new(command.get_program());
        new.args(command.get_args());
        for (key, value) in command.get_envs() {
            match value {
                Some(value) => new.env(key, value),
                None => new.env_remove(key),
            };
        }
        if let Some(dir) = command.get_current_dir() {
            new.current_dir(dir);
        }
        new
    }
}

/// Where a leader's stdin, stdout or stderr goes.
#[derive(Debug, Default)]
pub enum Stdio {
    /// The supervising process's.
    #[default]
    Inherit,
    /// `/dev/null`.
    Null,
    /// A file descriptor.
    Fd(OwnedFd),
}

impl Stdio {
    fn to_std(&self) -> io::Result<std::process::Stdio> {
        Ok(match self {
            Self::Inherit => std::process::Stdio::inherit(),
            Self::Null => std::process::Stdio::null(),
            Self::Fd(fd) => fd.try_clone()?.into(),
        })
    }
}

impl From<OwnedFd> for Stdio {
    fn from(fd: OwnedFd) -> Self {
        Self::Fd(fd)
    }
}

/// A running tree of processes, started with [`Supervisor::spawn`].
///
/// Dropping it terminates the tree: its processes get `SIGTERM`, and those still
/// there after the grace period, `SIGKILL`. This happens in the shim, so dropping
/// doesn't block.
#[derive(Debug)]
pub struct Tree {
    pid: u32,
    shim_pid: i32,
    /// Refers to the shim, to check that `shim_pid` wasn't reused.
    shim: Option<OwnedFd>,
    /// Shutting it down tells the shim to terminate the tree.
    socket: UnixStream,
    events: Option<Events>,
    cgroup: Option<PathBuf>,
}

impl Tree {
    /// The leader's process ID.
    pub fn id(&self) -> u32 {
        self.pid
    }

    /// The tree's cgroup, if it has one.
    pub fn cgroup(&self) -> Option<&Path> {
        self.cgroup.as_deref()
    }

    /// The tree's events, to read on any thread. `None` after the first call.
    pub fn take_events(&mut self) -> Option<Events> {
        self.events.take()
    }

    /// The process IDs of the tree's live processes (not those that have exited but
    /// haven't been reaped yet), in no particular order.
    pub fn pids(&self) -> io::Result<Vec<u32>> {
        if let Some(cgroup) = &self.cgroup {
            return match fs::read_to_string(cgroup.join("cgroup.procs")) {
                Ok(procs) => Ok(procs.lines().filter_map(|line| line.parse().ok()).collect()),
                // Removed by the shim once the tree is empty
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
                Err(err) => Err(err),
            };
        }
        if !self.shim_alive() {
            return Ok(Vec::new());
        }
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut zombies = HashSet::new();
        for entry in fs::read_dir("/proc")? {
            let Some(pid) = entry?
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            // Processes may exit while being listed
            let Some(stat) = sys::stat(pid) else {
                continue;
            };
            children.entry(stat.parent as u32).or_default().push(pid);
            if stat.state == b'Z' || stat.state == b'X' {
                zombies.insert(pid);
            }
        }
        let mut pids = Vec::new();
        let mut queue = vec![self.shim_pid as u32];
        while let Some(parent) = queue.pop() {
            for &child in children.get(&parent).into_iter().flatten() {
                if !zombies.contains(&child) {
                    pids.push(child);
                }
                queue.push(child);
            }
        }
        Ok(pids)
    }

    /// Whether the tree has no live processes left.
    pub fn is_empty(&self) -> io::Result<bool> {
        Ok(self.pids()?.is_empty())
    }

    /// Sends a signal to every process of the tree.
    pub fn signal(&self, signal: i32) -> io::Result<()> {
        for pid in self.pids()? {
            self.signal_member(pid, signal)?;
        }
        Ok(())
    }

    /// Kills every process of the tree with `SIGKILL`, including processes started
    /// meanwhile.
    pub fn kill(&self) -> io::Result<()> {
        if let Some(cgroup) = &self.cgroup {
            match fs::write(cgroup.join("cgroup.kill"), "1") {
                Ok(()) => return Ok(()),
                Err(err) if err.kind() == io::ErrorKind::NotFound && !cgroup.exists() => {
                    return Ok(());
                }
                // Before Linux 5.14: freeze, so that nothing new starts, and kill each
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    self.freeze()?;
                    self.signal(libc::SIGKILL)?;
                    return self.thaw();
                }
                Err(err) => return Err(err),
            }
        }
        // A process may start another while the others are killed
        for _ in 0..100 {
            let pids = self.pids()?;
            if pids.is_empty() {
                return Ok(());
            }
            for pid in pids {
                self.signal_member(pid, libc::SIGKILL)?;
            }
            thread::sleep(Duration::from_millis(1));
        }
        Err(io::Error::other("processes kept starting"))
    }

    /// Stops every process of the tree until [`Tree::thaw`]. With a cgroup, this is
    /// the cgroup freezer, which processes can't notice; otherwise `SIGSTOP`, which
    /// their parents can.
    pub fn freeze(&self) -> io::Result<()> {
        match &self.cgroup {
            Some(cgroup) => set_frozen(cgroup, true),
            None => {
                // Twice, for processes started while the others were stopped
                self.signal(libc::SIGSTOP)?;
                self.signal(libc::SIGSTOP)?;
                self.wait_stopped(true)
            }
        }
    }

    /// Lets the processes stopped with [`Tree::freeze`] go on.
    pub fn thaw(&self) -> io::Result<()> {
        match &self.cgroup {
            Some(cgroup) => set_frozen(cgroup, false),
            None => {
                self.signal(libc::SIGCONT)?;
                self.wait_stopped(false)
            }
        }
    }

    /// Waits until signals have stopped or continued every process of the tree:
    /// they take effect asynchronously.
    fn wait_stopped(&self, stopped: bool) -> io::Result<()> {
        let start = Instant::now();
        loop {
            let mut done = true;
            for pid in self.pids()? {
                let state = sys::stat(pid).map(|stat| stat.state);
                // Gone, or in the wanted state
                done &= state.is_none_or(|state| (state == b'T') == stopped);
            }
            if done {
                return Ok(());
            }
            if start.elapsed() > Duration::from_secs(5) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the processes didn't stop or continue",
                ));
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Sends a signal through a pidfd, after checking that the PID still belongs to
    /// the tree. Processes that are gone are skipped.
    fn signal_member(&self, pid: u32, signal: i32) -> io::Result<()> {
        let Ok(pidfd) = pidfd_open(pid as i32) else {
            return Ok(());
        };
        // The PID may have been reused between listing and opening
        if !self.contains(pid) {
            return Ok(());
        }
        match pidfd_send_signal(pidfd.as_fd(), signal) {
            Err(err) if err.raw_os_error() == Some(libc::ESRCH) => Ok(()),
            result => result,
        }
    }

    /// Whether a process is in the tree.
    fn contains(&self, pid: u32) -> bool {
        if let Some(cgroup) = &self.cgroup {
            let Ok(membership) = fs::read_to_string(format!("/proc/{pid}/cgroup")) else {
                return false;
            };
            return (membership.lines())
                .filter_map(|line| line.strip_prefix("0::"))
                .any(|path| cgroup.ends_with(path.trim_start_matches('/')));
        }
        let mut pid = pid as i32;
        for _ in 0..1024 {
            let Some(stat) = sys::stat(pid as u32) else {
                return false;
            };
            if stat.parent == self.shim_pid {
                return self.shim_alive();
            }
            if stat.parent <= 1 {
                return false;
            }
            pid = stat.parent;
        }
        false
    }

    fn shim_alive(&self) -> bool {
        self.shim
            .as_ref()
            .is_some_and(|shim| pidfd_send_signal(shim.as_fd(), 0).is_ok())
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        // The shim terminates the tree once it reads the end of the stream. The
        // events may still be read.
        let _ = self.socket.shutdown(Shutdown::Write);
    }
}

/// What happened to a tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeEvent {
    /// The leader exited. Other processes of the tree may go on.
    Exited(ExitStatus),
    /// Every process of the tree has exited. No events follow.
    Empty,
}

/// A tree's events, from [`Tree::take_events`].
#[derive(Debug)]
pub struct Events {
    stream: UnixStream,
    done: bool,
}

impl Events {
    /// Waits for the next event. `None` once there are no more: after
    /// [`TreeEvent::Empty`], or if the shim was killed.
    pub fn wait(&mut self) -> io::Result<Option<TreeEvent>> {
        if self.done {
            return Ok(None);
        }
        let Some((kind, value)) = self.read_message()? else {
            self.done = true;
            return Ok(None);
        };
        match kind {
            shim::EXITED => Ok(Some(TreeEvent::Exited(ExitStatus::from_raw(value)))),
            shim::EMPTY => {
                self.done = true;
                Ok(Some(TreeEvent::Empty))
            }
            _ => Err(io::Error::other("unexpected message from the shim")),
        }
    }

    fn read_message(&mut self) -> io::Result<Option<(i32, i32)>> {
        let mut message = [0u8; 8];
        let mut filled = 0;
        while filled < message.len() {
            match self.stream.read(&mut message[filled..]) {
                Ok(0) if filled == 0 => return Ok(None),
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(read) => filled += read,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err),
            }
        }
        let kind = i32::from_ne_bytes(message[..4].try_into().unwrap());
        let value = i32::from_ne_bytes(message[4..].try_into().unwrap());
        Ok(Some((kind, value)))
    }
}

impl AsFd for Events {
    /// Readable when an event is pending, for polling.
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.stream.as_fd()
    }
}

/// Creates a cgroup for a tree.
fn create_cgroup(parent: &Path) -> io::Result<PathBuf> {
    let dir = parent.join(unique_name("proctree"));
    fs::create_dir(&dir)?;
    Ok(dir)
}

/// The shim program: this one if it serves as one, or else `proctree-shim` next to
/// this program (or one directory up, for test binaries in `target/*/deps`), or in
/// `PATH`.
fn find_shim() -> Option<PathBuf> {
    if SELF_IS_SHIM.load(Ordering::Relaxed) {
        return Some("/proc/self/exe".into());
    }
    const NAME: &str = "proctree-shim";
    let exe = std::env::current_exe().ok()?;
    let near = exe.ancestors().skip(1).take(2).map(|dir| dir.join(NAME));
    let path = std::env::var_os("PATH").unwrap_or_default();
    let in_path: Vec<PathBuf> = std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(NAME))
        .collect();
    near.chain(in_path)
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// The directory of this process's cgroup v2.
fn own_cgroup() -> Option<PathBuf> {
    let cgroups = fs::read_to_string("/proc/self/cgroup").ok()?;
    let path = cgroups.lines().find_map(|line| line.strip_prefix("0::"))?;
    let mountinfo = fs::read_to_string("/proc/self/mountinfo").ok()?;
    // "id parent major:minor root mount-point options... - type source options"
    mountinfo.lines().find_map(|line| {
        let (fields, rest) = line.split_once(" - ")?;
        if rest.split(' ').next()? != "cgroup2" {
            return None;
        }
        let mut fields = fields.split(' ');
        let root = fields.nth(3)?;
        let mount_point = fields.next()?;
        let relative = path.strip_prefix(root)?.trim_start_matches('/');
        Some(Path::new(&unescape_mountinfo(mount_point)).join(relative))
    })
}

/// Undoes the octal escapes (`\040` for a space) of `/proc/self/mountinfo`.
fn unescape_mountinfo(field: &str) -> OsString {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && let Some(code) = bytes.get(i + 1..i + 4)
            && let Ok(code) = u8::from_str_radix(std::str::from_utf8(code).unwrap_or("x"), 8)
        {
            out.push(code);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    OsStr::from_bytes(&out).to_owned()
}

/// Whether cgroups can be created under `dir`, and processes moved out of it.
fn can_create_cgroup(dir: &Path) -> bool {
    let procs = dir.join("cgroup.procs");
    // Moving a process needs write access to the cgroup.procs of the cgroups it moves
    // between and their common ancestor, which is this one
    if fs::OpenOptions::new().write(true).open(procs).is_err() {
        return false;
    }
    let probe = dir.join(unique_name("proctree-probe"));
    let created = fs::create_dir(&probe).is_ok();
    if created {
        let _ = fs::remove_dir(&probe);
    }
    created
}

/// A name unique to this process and call, for a cgroup.
fn unique_name(prefix: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{n}", std::process::id())
}

fn set_frozen(cgroup: &Path, frozen: bool) -> io::Result<()> {
    fs::write(cgroup.join("cgroup.freeze"), if frozen { "1" } else { "0" })?;
    // Freezing takes effect asynchronously; `frozen` in cgroup.events says when
    let want = if frozen { "frozen 1" } else { "frozen 0" };
    let start = Instant::now();
    loop {
        let events = match fs::read_to_string(cgroup.join("cgroup.events")) {
            Ok(events) => events,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        if events.lines().any(|line| line == want) {
            return Ok(());
        }
        if start.elapsed() > Duration::from_secs(5) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the cgroup didn't freeze",
            ));
        }
        thread::sleep(Duration::from_millis(1));
    }
}

fn pidfd_open(pid: i32) -> io::Result<OwnedFd> {
    // Safety: no pointers
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // Safety: just opened, and owned by nothing else
    Ok(unsafe { OwnedFd::from_raw_fd(fd as RawFd) })
}

fn pidfd_send_signal(pidfd: BorrowedFd<'_>, signal: i32) -> io::Result<()> {
    // Safety: a valid pidfd, and no siginfo
    let result = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            pidfd.as_raw_fd(),
            signal,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        )
    };
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
