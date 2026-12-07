//! Starting apps as clients of the compositor, noticing when they exit, and finding
//! the window an app opened first.

use std::{
    collections::HashMap,
    io,
    os::fd::OwnedFd,
    process::{Command, ExitStatus},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use proctree::{Stdio, Supervisor, Tree, TreeEvent};
use smithay::{
    reexports::{calloop::channel::Sender, wayland_server::protocol::wl_surface::WlSurface},
    wayland::xdg_activation::{
        XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
    },
};

use crate::{
    Tessera,
    app_output::{self, AppOutput, OutputBuffer},
    state::{Event, WindowId, window_id},
};

/// Activation tokens that weren't used within this long are forgotten.
const TOKEN_LIFETIME: Duration = Duration::from_secs(60);

/// The apps started with [`Tessera::spawn`].
pub(crate) struct Apps {
    supervisor: Supervisor,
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
    /// The program and its arguments.
    command: Vec<String>,
    output: Arc<Mutex<OutputBuffer>>,
    /// The app's process and everything it started. Dropping it terminates them.
    _tree: Tree,
    token: XdgActivationToken,
    /// The ID the next window had when the app was started.
    first_window: WindowId,
}

impl Apps {
    pub(crate) fn new(exit_sender: Sender<(u32, ExitStatus)>) -> Self {
        Self {
            supervisor: Supervisor::new(),
            started: Vec::new(),
            exits: HashMap::new(),
            activated: HashMap::new(),
            exit_sender,
        }
    }
}

impl Tessera {
    /// Starts an app, usually made with [`Tessera::command`], and returns its process
    /// ID.
    ///
    /// The app's stdin is `/dev/null`. Its stdout and stderr are captured, for
    /// [`Tessera::app_output`], and copied to the compositor's stderr, since a
    /// driver's stdout is usually its connection. It gets an
    /// activation token (`XDG_ACTIVATION_TOKEN`, `DESKTOP_STARTUP_ID`), which
    /// [`Tessera::app_window`] uses to find its window. Only the command's program,
    /// arguments, environment changes and working directory are used.
    ///
    /// The app runs in a process tree (see the `proctree` crate) that contains every
    /// process it starts, even those that detach from it. Trees need a shim program:
    /// the driver's `main` should start with [`crate::run_shim_if_requested`],
    /// unless `proctree-shim` is installed. When the compositor is
    /// dropped or its process exits, the tree's processes get `SIGTERM`, and those
    /// still running two seconds later, `SIGKILL`.
    ///
    /// When the app exits, [`Event::AppExited`] is queued, and
    /// [`Tessera::app_exit`] returns its exit status.
    pub fn spawn(&mut self, command: Command) -> io::Result<u32> {
        self.activation_state
            .retain_tokens(|_, data| data.timestamp.elapsed() < TOKEN_LIFETIME);
        let (token, _) = self.activation_state.create_external_token(None);
        let token = token.clone();

        let args = (std::iter::once(command.get_program()).chain(command.get_args()))
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let (stdout, stdout_writer) = io::pipe()?;
        let (stderr, stderr_writer) = io::pipe()?;
        let mut command = proctree::Command::from(&command);
        command
            .env("XDG_ACTIVATION_TOKEN", token.as_str())
            .env("DESKTOP_STARTUP_ID", token.as_str())
            .stdin(Stdio::Null)
            .stdout(Stdio::Fd(OwnedFd::from(stdout_writer)))
            .stderr(Stdio::Fd(OwnedFd::from(stderr_writer)));
        let spawned = self.apps.supervisor.spawn(&mut command);
        // Close the pipes' write ends here, so they close when the app's processes do
        drop(command);
        let mut tree = match spawned {
            Ok(tree) => tree,
            Err(err) => {
                self.activation_state.remove_token(&token);
                return Err(err);
            }
        };
        let pid = tree.id();
        let mut events = tree.take_events().expect("a new tree has its events");
        self.apps.started.push(StartedApp {
            pid,
            command: args,
            output: app_output::capture(stdout, stderr),
            _tree: tree,
            token,
            first_window: self.next_window_id(),
        });

        let exit_sender = self.apps.exit_sender.clone();
        thread::spawn(move || {
            while let Ok(Some(event)) = events.wait() {
                if let TreeEvent::Exited(status) = event {
                    let _ = exit_sender.send((pid, status));
                }
            }
        });
        Ok(pid)
    }

    /// Whether a process was started with [`Tessera::spawn`].
    pub fn is_app(&self, pid: u32) -> bool {
        self.apps.started.iter().any(|app| app.pid == pid)
    }

    /// How an app started with [`Tessera::spawn`] exited, or `None` if it is still
    /// running (or wasn't started with it).
    pub fn app_exit(&self, pid: u32) -> Option<ExitStatus> {
        self.apps.exits.get(&pid).copied()
    }

    /// What an app started with [`Tessera::spawn`] has written to stdout and stderr,
    /// from offset `since` on (0 for all of it), or `None` if it wasn't started with
    /// it. Only the newest [`OUTPUT_LIMIT`](crate::OUTPUT_LIMIT) bytes are kept, so
    /// the output may start later. Invalid UTF-8 becomes U+FFFD.
    ///
    /// The output includes that of every process the app started that kept its
    /// stdout or stderr. It is read by threads, so it may lag a little behind what
    /// the app wrote, also after the app exited: it is complete once
    /// [`AppOutput::closed`].
    pub fn app_output(&self, pid: u32, since: u64) -> Option<AppOutput> {
        let app = self.apps.started.iter().rfind(|app| app.pid == pid)?;
        Some(app.output.lock().unwrap().read(since))
    }

    /// The apps started with [`Tessera::spawn`], oldest first.
    pub fn apps(&self) -> Vec<AppInfo> {
        (self.apps.started.iter())
            .map(|app| AppInfo {
                pid: app.pid,
                command: app.command.clone(),
                exit: self.apps.exits.get(&app.pid).copied(),
            })
            .collect()
    }

    /// Records the exit of a started app.
    pub(crate) fn app_exited(&mut self, pid: u32, status: ExitStatus) {
        tracing::info!(pid, %status, "exited");
        self.apps.exits.insert(pid, status);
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

/// An app started with [`Tessera::spawn`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    pub pid: u32,
    /// The program and its arguments, as given.
    pub command: Vec<String>,
    /// How it exited, or `None` while it runs.
    pub exit: Option<ExitStatus>,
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
}
