//! Starting apps as clients of the compositor, noticing when they exit, and finding
//! the window an app opened first.

use std::{
    collections::HashMap,
    io,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
        unix::process::CommandExt,
    },
    process::{Command, ExitStatus, Stdio},
    thread,
    time::Duration,
};

use smithay::{
    reexports::{
        calloop::channel::Sender,
        rustix::process::{
            Pid, PidfdFlags, Signal, getppid, kill_process_group, pidfd_open,
            set_parent_process_death_signal,
        },
        wayland_server::protocol::wl_surface::WlSurface,
    },
    wayland::xdg_activation::{
        XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
    },
};

use crate::{
    Tessera,
    state::{Event, WindowId, window_id},
};

/// Activation tokens that weren't used within this long are forgotten.
const TOKEN_LIFETIME: Duration = Duration::from_secs(60);

/// The apps started with [`Tessera::spawn`].
pub(crate) struct Apps {
    /// Oldest first.
    started: Vec<StartedApp>,
    /// How each started app that exited did so.
    exits: HashMap<u32, ExitStatus>,
    /// The process that started each window activated with a started app's token.
    activated: HashMap<WindowId, u32>,
    /// Where the threads waiting for apps send their exit statuses.
    exit_sender: Sender<(u32, ExitStatus)>,
}

struct StartedApp {
    pid: u32,
    /// Refers to the app's process even after it was reaped, so its process group can
    /// be signalled without the risk of hitting a reused PID. Closed once the app has
    /// exited and its group is empty, or if pidfds aren't supported.
    pidfd: Option<OwnedFd>,
    /// Whether the app's exit was recorded.
    exited: bool,
    token: XdgActivationToken,
    /// The ID the next window had when the app was started.
    first_window: WindowId,
}

impl Apps {
    pub(crate) fn new(exit_sender: Sender<(u32, ExitStatus)>) -> Self {
        Self {
            started: Vec::new(),
            exits: HashMap::new(),
            activated: HashMap::new(),
            exit_sender,
        }
    }
}

impl Drop for Apps {
    /// Stops the started apps and the processes they started, as far as they stayed
    /// in the app's process group.
    fn drop(&mut self) {
        for app in &self.started {
            let result = match &app.pidfd {
                Some(pidfd) => signal_group(pidfd.as_fd(), libc::SIGTERM),
                None => Err(io::Error::from_raw_os_error(libc::EINVAL)),
            };
            match result {
                // The group is gone
                Err(err) if err.raw_os_error() == Some(libc::ESRCH) => {}
                // No pidfd, or a kernel without PIDFD_SIGNAL_PROCESS_GROUP (before
                // 6.9): by number, while the app's own process hasn't exited. Its
                // PID can't have been reused then, unless it was reaped just now.
                Err(_) if !app.exited => {
                    if let Some(pid) = Pid::from_raw(app.pid as i32) {
                        let _ = kill_process_group(pid, Signal::TERM);
                    }
                }
                _ => {}
            }
        }
    }
}

impl Tessera {
    /// Starts an app, usually made with [`Tessera::command`], and returns its process
    /// ID.
    ///
    /// The app's stdin is `/dev/null` and its stdout goes to stderr, because a
    /// driver's stdin and stdout are usually its connection. It gets an
    /// activation token (`XDG_ACTIVATION_TOKEN`, `DESKTOP_STARTUP_ID`), which
    /// [`Tessera::app_window`] uses to find its window. It runs in a process group of
    /// its own, which is sent `SIGTERM` when the compositor is dropped (even after
    /// the app's own process exited, through a pidfd on Linux 6.9 and later), and the
    /// kernel kills it if the thread that started it exits, so call this from the
    /// event loop's thread.
    ///
    /// When the app exits, [`Event::AppExited`] is queued, and
    /// [`Tessera::app_exit`] returns its exit status.
    pub fn spawn(&mut self, mut command: Command) -> io::Result<u32> {
        self.activation_state
            .retain_tokens(|_, data| data.timestamp.elapsed() < TOKEN_LIFETIME);
        let (token, _) = self.activation_state.create_external_token(None);
        let token = token.clone();

        let stderr = io::stderr().as_fd().try_clone_to_owned()?;
        // The parent the app should have: this process
        let parent = Pid::from_raw(std::process::id() as i32);
        command
            .env("XDG_ACTIVATION_TOKEN", token.as_str())
            .env("DESKTOP_STARTUP_ID", token.as_str())
            .stdin(Stdio::null())
            .stdout(stderr)
            .process_group(0);
        // Safety: only async-signal-safe system calls, and no allocation
        unsafe {
            command.pre_exec(move || {
                set_parent_process_death_signal(Some(Signal::TERM))?;
                // The parent may have exited before the signal was set up
                if getppid() != parent {
                    return Err(io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(err) => {
                self.activation_state.remove_token(&token);
                return Err(err);
            }
        };
        let pid = child.id();
        // Before the app is reaped, so the pidfd is certainly of this process
        let pidfd =
            Pid::from_raw(pid as i32).and_then(|pid| pidfd_open(pid, PidfdFlags::empty()).ok());
        self.apps.started.push(StartedApp {
            pid,
            pidfd,
            exited: false,
            token,
            first_window: self.next_window_id(),
        });

        // Reap the app so it doesn't linger as a zombie
        let exit_sender = self.apps.exit_sender.clone();
        thread::spawn(move || {
            if let Ok(status) = child.wait() {
                let _ = exit_sender.send((pid, status));
            }
        });
        Ok(pid)
    }

    /// How an app started with [`Tessera::spawn`] exited, or `None` if it is still
    /// running (or wasn't started with it).
    pub fn app_exit(&self, pid: u32) -> Option<ExitStatus> {
        self.apps.exits.get(&pid).copied()
    }

    /// Records the exit of a started app.
    pub(crate) fn app_exited(&mut self, pid: u32, status: ExitStatus) {
        tracing::info!(pid, %status, "exited");
        self.apps.exits.insert(pid, status);
        if let Some(app) = (self.apps.started.iter_mut()).rfind(|app| app.pid == pid && !app.exited)
        {
            app.exited = true;
        }
        // Close the pidfds of apps that are gone with all their processes. Groups that
        // still have processes are checked again at the next exit.
        for app in self.apps.started.iter_mut().filter(|app| app.exited) {
            if app
                .pidfd
                .as_ref()
                .is_some_and(|pidfd| signal_group(pidfd.as_fd(), 0).is_err())
            {
                app.pidfd = None;
            }
        }
        self.push_event(Event::AppExited { pid, status });
    }

    /// The first window of an app started with [`Tessera::spawn`] that has drawn
    /// something, if there is one yet.
    ///
    /// Of the windows created since the app was started, this is the first one that
    /// was activated with the app's token, or else the first one of the app's process
    /// or its descendants, or else the first one that isn't another started app's
    /// window by these rules. The last rule covers apps that hand over to a running
    /// instance without passing on the token.
    pub fn app_window(&self, pid: u32) -> Option<WindowId> {
        let index = self.apps.started.iter().rposition(|app| app.pid == pid)?;
        let app = &self.apps.started[index];
        if let Some(id) = self.own_window(app) {
            return Some(id);
        }
        let others: Vec<WindowId> = (self.apps.started.iter().enumerate())
            .filter(|&(i, _)| i != index)
            .filter_map(|(_, other)| self.own_window(other))
            .collect();
        self.drawn_windows_since(app.first_window)
            .find(|id| !others.contains(id))
    }

    /// The first window of an app by its token, or else by its process tree.
    fn own_window(&self, app: &StartedApp) -> Option<WindowId> {
        self.drawn_windows_since(app.first_window)
            .find(|id| self.apps.activated.get(id) == Some(&app.pid))
            .or_else(|| {
                self.drawn_windows_since(app.first_window).find(|&id| {
                    self.client_pid(id)
                        .is_some_and(|client| descends_from(client, app.pid))
                })
            })
    }

    /// Windows with an ID of at least `first` that have drawn something, oldest first.
    fn drawn_windows_since(&self, first: WindowId) -> impl Iterator<Item = WindowId> + '_ {
        self.windows
            .iter()
            .map(window_id)
            .filter(move |&id| id.0 >= first.0 && self.has_content(id))
    }

    pub(crate) fn forget_app_window(&mut self, id: WindowId) {
        self.apps.activated.remove(&id);
    }
}

/// Sends a signal to the process group of the process a pidfd refers to, or with
/// signal 0, checks that the group still has processes. Needs Linux 6.9.
fn signal_group(pidfd: BorrowedFd<'_>, signal: libc::c_int) -> io::Result<()> {
    // Not in the libc crate yet
    const PIDFD_SIGNAL_PROCESS_GROUP: libc::c_uint = 1 << 2;
    // Safety: a valid pidfd, and no siginfo
    let result = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            pidfd.as_raw_fd(),
            signal,
            std::ptr::null::<libc::siginfo_t>(),
            PIDFD_SIGNAL_PROCESS_GROUP,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Whether `pid` is `ancestor` or one of its descendants, by the parent chain in
/// `/proc`.
fn descends_from(mut pid: u32, ancestor: u32) -> bool {
    // Bounded, in case of a loop through reused PIDs
    for _ in 0..64 {
        if pid == ancestor {
            return true;
        }
        match parent_pid(pid) {
            Some(parent) if parent > 1 => pid = parent,
            _ => return false,
        }
    }
    false
}

/// A process's parent, from `/proc/<pid>/stat`.
fn parent_pid(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name in parentheses may contain spaces and parentheses
    let (_, rest) = stat.rsplit_once(')')?;
    // State, then the parent's PID
    rest.split_whitespace().nth(1)?.parse().ok()
}

impl XdgActivationHandler for Tessera {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.activation_state
    }

    /// Every window is always activated, so this only records which started app a
    /// window belongs to.
    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        _token_data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        let Some(app) = self.apps.started.iter().find(|app| app.token == token) else {
            return;
        };
        let pid = app.pid;
        let Some(window) = self
            .windows
            .iter()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == &surface))
        else {
            return;
        };
        let id = window_id(window);
        tracing::debug!(%id, pid, "activated with an app's token");
        self.apps.activated.entry(id).or_insert(pid);
        // A token is for one window
        self.activation_state.remove_token(&token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_tree() {
        let me = std::process::id();
        let parent = std::os::unix::process::parent_id();
        assert_eq!(parent_pid(me), Some(parent));
        assert!(descends_from(me, me));
        assert!(descends_from(me, parent));
        assert!(!descends_from(parent, me));
    }

    #[test]
    fn group_signal_after_reaping() {
        let mut leader = Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        // A second process in the leader's group. It is this process's child, not an
        // orphan, so the test reaps it rather than waiting for PID 1 to.
        let mut member = Command::new("sleep")
            .arg("30")
            .process_group(leader.id() as i32)
            .spawn()
            .unwrap();
        let pid = Pid::from_raw(leader.id() as i32).unwrap();
        let pidfd = pidfd_open(pid, PidfdFlags::empty()).unwrap();
        leader.kill().unwrap();
        leader.wait().unwrap();
        signal_group(pidfd.as_fd(), 0).expect("the group still has the member in it");
        signal_group(pidfd.as_fd(), libc::SIGTERM).unwrap();
        member.wait().unwrap();
        let err = signal_group(pidfd.as_fd(), 0).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(libc::ESRCH));
    }
}
