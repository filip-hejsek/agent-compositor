//! The desktop portal's file chooser, served by the compositor on its session bus
//! ([`Config::session_bus`](crate::Config::session_bus)).
//!
//! Apps that use the portal (Chromium and Electron always when it's there, GTK 4's
//! `GtkFileDialog`, GTK 3's `GtkFileChooserNative` with `GTK_USE_PORTAL=1`) call
//! `org.freedesktop.portal.FileChooser` on `org.freedesktop.portal.Desktop` instead
//! of showing a dialog of their own. The compositor owns that name and turns each
//! call into a pending [`FileDialog`] ([`Event::FileDialogOpened`]), which the
//! driver answers with paths or cancels ([`Tessera::answer_file_dialog`]).
//!
//! The portal runs on a thread of its own with a small tokio runtime, since zbus is
//! async and the compositor isn't; requests reach the compositor over a calloop
//! channel, and answers go back over oneshot channels.

use std::{
    collections::HashMap,
    fmt, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};

use smithay::reexports::calloop::channel::Sender;
use tokio::sync::oneshot;
use zbus::{
    Connection, ObjectServer, OwnedObjectPath, OwnedVariant as OwnedValue, Variant as Value,
    interface, message::Header,
};

use crate::{Event, Tessera, WindowId};

const BUS_NAME: &str = "org.freedesktop.portal.Desktop";
const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
/// The `FileChooser` interface's version: 4 has `current_folder` for `OpenFile`.
/// Chromium needs at least 3.
const FILE_CHOOSER_VERSION: u32 = 4;

/// Identifies a file dialog. Never reused within a compositor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileDialogId(pub u64);

impl fmt::Display for FileDialogId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// What an app asked a file dialog for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileDialogKind {
    /// Files to open (`OpenFile`), or folders if `directory`.
    Open { multiple: bool, directory: bool },
    /// Where to save a file (`SaveFile`), with the name the app suggested.
    Save { current_name: Option<String> },
    /// A folder to save the named files in (`SaveFiles`).
    SaveFiles { files: Vec<String> },
}

/// A filter an app offered, such as "Images" with `*.png`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFilter {
    pub name: String,
    /// Glob patterns, and MIME types written as `mime:<type>`.
    pub patterns: Vec<String>,
}

/// A file dialog an app opened through the portal, waiting for an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDialog {
    pub id: FileDialogId,
    pub kind: FileDialogKind,
    /// The dialog's title, as the app set it.
    pub title: String,
    /// The label the app wants on the accept button, such as "Upload".
    pub accept_label: Option<String>,
    /// The window the dialog is for: the parent the app named (exported with
    /// `xdg-foreign`), or else a window of the calling process.
    pub window: Option<WindowId>,
    /// The process ID of the app that asked.
    pub pid: Option<u32>,
    /// The folder the app suggested starting in.
    pub current_folder: Option<PathBuf>,
    pub filters: Vec<FileFilter>,
}

/// Why a file dialog couldn't be answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileDialogError {
    /// No such dialog is pending: it was answered, or the app closed it.
    NoDialog(FileDialogId),
    /// Paths must be absolute.
    NotAbsolute(PathBuf),
    /// The wrong number of paths for the dialog: `expected` says how many.
    WrongCount { expected: &'static str, got: usize },
}

impl fmt::Display for FileDialogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDialog(id) => write!(f, "no file dialog {id} is open"),
            Self::NotAbsolute(path) => write!(f, "{} isn't an absolute path", path.display()),
            Self::WrongCount { expected, got } => {
                write!(f, "the dialog takes {expected}, not {got} paths")
            }
        }
    }
}

impl std::error::Error for FileDialogError {}

/// Messages from the portal thread to the compositor.
pub(crate) enum PortalMessage {
    Opened(Request),
    /// The app closed the dialog (`Request.Close`).
    Closed(FileDialogId),
}

/// A dialog request from an app, before the compositor resolved its window.
pub(crate) struct Request {
    id: FileDialogId,
    kind: FileDialogKind,
    title: String,
    accept_label: Option<String>,
    parent_window: String,
    pid: Option<u32>,
    current_folder: Option<PathBuf>,
    filters: Vec<FileFilter>,
    reply: Reply,
}

/// Where the answer to a dialog goes: the URIs chosen, or `None` if cancelled.
type Reply = oneshot::Sender<Option<Vec<String>>>;

/// The pending dialogs, kept in the compositor.
#[derive(Default)]
pub(crate) struct FileDialogs {
    pending: HashMap<FileDialogId, (FileDialog, Reply)>,
}

/// The portal's thread, which stops when this is dropped.
pub(crate) struct Portal {
    _shutdown: oneshot::Sender<()>,
}

impl Portal {
    /// Connects to the bus at `address`, owns the portal's name and serves the file
    /// chooser, sending requests to `sender`. Returns once the name is owned, so apps
    /// started later find the portal.
    pub(crate) fn start(address: &str, sender: Sender<PortalMessage>) -> io::Result<Self> {
        let (shutdown, shutdown_receiver) = oneshot::channel();
        let (ready_sender, ready) = std::sync::mpsc::channel();
        let address = address.to_owned();
        thread::Builder::new()
            .name("portal".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(err) => {
                        let _ = ready_sender.send(Err(err));
                        return;
                    }
                };
                runtime.block_on(async move {
                    let chooser = FileChooser {
                        sender,
                        next_id: Arc::new(AtomicU64::new(1)),
                    };
                    let connection = async {
                        zbus::connection::Builder::address(address.as_str())
                            .name(BUS_NAME)
                            .serve_at(OBJECT_PATH, chooser)
                            .build()
                            .await
                    };
                    match connection.await {
                        Ok(connection) => {
                            let _ = ready_sender.send(Ok(()));
                            let _ = shutdown_receiver.await;
                            drop(connection);
                        }
                        Err(err) => {
                            let _ = ready_sender.send(Err(io::Error::other(err)));
                        }
                    }
                });
            })?;
        ready
            .recv()
            .map_err(|_| io::Error::other("the portal thread exited"))??;
        Ok(Self {
            _shutdown: shutdown,
        })
    }
}

/// `org.freedesktop.portal.FileChooser`.
struct FileChooser {
    sender: Sender<PortalMessage>,
    next_id: Arc<AtomicU64>,
}

#[interface(name = "org.freedesktop.portal.FileChooser")]
impl FileChooser {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        FILE_CHOOSER_VERSION
    }

    async fn open_file(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(object_server)] server: &ObjectServer,
        parent_window: String,
        title: String,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let kind = FileDialogKind::Open {
            multiple: option(&options, "multiple").unwrap_or(false),
            directory: option(&options, "directory").unwrap_or(false),
        };
        self.request(
            &header,
            connection,
            server,
            kind,
            parent_window,
            title,
            options,
        )
        .await
    }

    async fn save_file(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(object_server)] server: &ObjectServer,
        parent_window: String,
        title: String,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let kind = FileDialogKind::Save {
            current_name: option(&options, "current_name"),
        };
        self.request(
            &header,
            connection,
            server,
            kind,
            parent_window,
            title,
            options,
        )
        .await
    }

    async fn save_files(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(object_server)] server: &ObjectServer,
        parent_window: String,
        title: String,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let files: Vec<Vec<u8>> = option(&options, "files").unwrap_or_default();
        let kind = FileDialogKind::SaveFiles {
            files: files.iter().map(|file| from_bytes(file)).collect(),
        };
        self.request(
            &header,
            connection,
            server,
            kind,
            parent_window,
            title,
            options,
        )
        .await
    }
}

impl FileChooser {
    /// Registers a request object for a call, passes the dialog on to the compositor,
    /// and answers on the request object once the compositor does.
    #[allow(clippy::too_many_arguments)]
    async fn request(
        &self,
        header: &Header<'_>,
        connection: &Connection,
        server: &ObjectServer,
        kind: FileDialogKind,
        parent_window: String,
        title: String,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let id = FileDialogId(self.next_id.fetch_add(1, Ordering::Relaxed));
        let sender = header
            .sender()
            .ok_or_else(|| zbus::fdo::Error::Failed("no sender".into()))?
            .to_owned();
        // The path is predictable from the sender and the token, so that apps can
        // listen for the response before calling
        let token: String = option(&options, "handle_token").unwrap_or_else(|| format!("t{id}"));
        let caller = sender.trim_start_matches(':').replace('.', "_");
        let path = OwnedObjectPath::try_from(format!("{OBJECT_PATH}/request/{caller}/{token}"))
            .map_err(|err| zbus::fdo::Error::InvalidArgs(err.to_string()))?;
        let pid = connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetConnectionUnixProcessID",
                &(sender.as_str(),),
            )
            .await
            .ok()
            .and_then(|reply| reply.body().deserialize::<u32>().ok());
        let filters: Vec<(String, Vec<(u32, String)>)> =
            option(&options, "filters").unwrap_or_default();
        let filters = filters
            .into_iter()
            .map(|(name, patterns)| FileFilter {
                name,
                patterns: patterns
                    .into_iter()
                    .map(|(kind, pattern)| match kind {
                        1 => format!("mime:{pattern}"),
                        _ => pattern,
                    })
                    .collect(),
            })
            .collect();
        let current_folder = option::<Vec<u8>>(&options, "current_folder")
            .map(|folder| PathBuf::from(from_bytes(&folder)))
            .filter(|folder| !folder.as_os_str().is_empty());

        let (reply, answer) = oneshot::channel();
        server
            .at(
                &path,
                RequestObject {
                    id,
                    sender: self.sender.clone(),
                },
            )
            .await?;
        let request = Request {
            id,
            kind,
            title,
            accept_label: option(&options, "accept_label"),
            parent_window,
            pid,
            current_folder,
            filters,
            reply,
        };
        if self.sender.send(PortalMessage::Opened(request)).is_err() {
            server.remove::<RequestObject, _>(&path).await?;
            return Err(zbus::fdo::Error::Failed("the compositor is gone".into()));
        }

        let connection = connection.clone();
        let server = server.clone();
        let response_path = path.clone();
        tokio::spawn(async move {
            let (code, results): (u32, HashMap<&str, Value<'_>>) = match answer.await {
                Ok(Some(uris)) => (0, HashMap::from([("uris", Value::from(uris))])),
                Ok(None) => (1, HashMap::new()),
                // The compositor dropped the dialog
                Err(_) => (2, HashMap::new()),
            };
            // Gone if the app closed the request
            if server
                .remove::<RequestObject, _>(&response_path)
                .await
                .unwrap_or(false)
            {
                let _ = connection
                    .emit_signal(
                        Some(sender.as_str()),
                        &response_path,
                        "org.freedesktop.portal.Request",
                        "Response",
                        &(code, results),
                    )
                    .await;
            }
        });
        Ok(path)
    }
}

/// `org.freedesktop.portal.Request`, for apps to close a dialog.
struct RequestObject {
    id: FileDialogId,
    sender: Sender<PortalMessage>,
}

#[interface(name = "org.freedesktop.portal.Request")]
impl RequestObject {
    async fn close(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> zbus::fdo::Result<()> {
        if let Some(path) = header.path() {
            server.remove::<RequestObject, _>(path).await?;
        }
        let _ = self.sender.send(PortalMessage::Closed(self.id));
        Ok(())
    }
}

/// An option of a portal call, if it's there and of the right type.
fn option<T>(options: &HashMap<String, OwnedValue>, name: &str) -> Option<T>
where
    T: TryFrom<OwnedValue>,
{
    options
        .get(name)
        .and_then(|value| value.try_clone().ok())
        .and_then(|value| T::try_from(value).ok())
}

/// A path or name sent as a NUL-terminated byte string.
fn from_bytes(bytes: &[u8]) -> String {
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

/// A `file://` URI for an absolute path.
pub(crate) fn file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            uri.push(byte as char);
        } else {
            uri += &format!("%{byte:02X}");
        }
    }
    uri
}

impl Tessera {
    /// The file dialogs apps opened through the portal that are waiting for an
    /// answer, oldest first.
    pub fn file_dialogs(&self) -> Vec<FileDialog> {
        let mut dialogs: Vec<FileDialog> = (self.file_dialogs.pending.values())
            .map(|(dialog, _)| dialog.clone())
            .collect();
        dialogs.sort_by_key(|dialog| dialog.id);
        dialogs
    }

    /// A pending file dialog.
    pub fn file_dialog(&self, id: FileDialogId) -> Option<FileDialog> {
        self.file_dialogs
            .pending
            .get(&id)
            .map(|(dialog, _)| dialog.clone())
    }

    /// Answers a file dialog with absolute paths, as if the user picked them, or
    /// cancels it with `None`. An open dialog takes one path, or several if it allows
    /// that; a save dialog the one file's path; a dialog that saves several files
    /// the folder to save them in. The paths aren't checked: an app may be given a
    /// file that doesn't exist.
    pub fn answer_file_dialog(
        &mut self,
        id: FileDialogId,
        paths: Option<Vec<PathBuf>>,
    ) -> Result<(), FileDialogError> {
        let (dialog, _) = self
            .file_dialogs
            .pending
            .get(&id)
            .ok_or(FileDialogError::NoDialog(id))?;
        let uris = match paths {
            None => None,
            Some(paths) => {
                if let Some(path) = paths.iter().find(|path| !path.is_absolute()) {
                    return Err(FileDialogError::NotAbsolute(path.clone()));
                }
                let (ok, expected) = match &dialog.kind {
                    FileDialogKind::Open { multiple: true, .. } => {
                        (!paths.is_empty(), "one or more")
                    }
                    FileDialogKind::Open { .. } | FileDialogKind::Save { .. } => {
                        (paths.len() == 1, "one")
                    }
                    FileDialogKind::SaveFiles { .. } => (paths.len() == 1, "one (a folder)"),
                };
                if !ok {
                    return Err(FileDialogError::WrongCount {
                        expected,
                        got: paths.len(),
                    });
                }
                Some(match &dialog.kind {
                    FileDialogKind::SaveFiles { files } => (files.iter())
                        .map(|file| file_uri(&paths[0].join(file)))
                        .collect(),
                    _ => paths.iter().map(|path| file_uri(path)).collect(),
                })
            }
        };
        let (_, reply) = self
            .file_dialogs
            .pending
            .remove(&id)
            .expect("checked above");
        // The app may be gone
        let _ = reply.send(uris);
        Ok(())
    }

    pub(crate) fn portal_message(&mut self, message: PortalMessage) {
        match message {
            PortalMessage::Opened(request) => {
                let window = request
                    .parent_window
                    .strip_prefix("wayland:")
                    .and_then(|handle| self.exported_window(handle))
                    .or_else(|| {
                        let pid = request.pid?;
                        (self.windows.iter())
                            .map(crate::state::window_id)
                            .rfind(|&id| self.client_pid(id) == Some(pid))
                    });
                let dialog = FileDialog {
                    id: request.id,
                    kind: request.kind,
                    title: request.title,
                    accept_label: request.accept_label,
                    window,
                    pid: request.pid,
                    current_folder: request.current_folder,
                    filters: request.filters,
                };
                tracing::info!(id = %dialog.id, ?dialog.kind, title = dialog.title, "file dialog");
                self.file_dialogs
                    .pending
                    .insert(dialog.id, (dialog, request.reply));
                self.push_event(Event::FileDialogOpened(request.id));
            }
            PortalMessage::Closed(id) => {
                if self.file_dialogs.pending.remove(&id).is_some() {
                    self.push_event(Event::FileDialogClosed(id));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris() {
        assert_eq!(
            file_uri(Path::new("/tmp/a b/ü.txt")),
            "file:///tmp/a%20b/%C3%BC.txt"
        );
        assert_eq!(from_bytes(b"/tmp/x\0"), "/tmp/x");
    }
}
