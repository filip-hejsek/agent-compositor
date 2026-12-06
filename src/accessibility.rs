//! Reading windows' accessibility trees (AT-SPI) from the apps on the compositor's
//! session bus ([`Config::session_bus`](crate::Config::session_bus)).
//!
//! Apps register on the accessibility bus, which `at-spi-bus-launcher` starts when
//! first asked for it (`org.a11y.Bus` on the session bus). The compositor starts the
//! launcher with the session bus. A window's tree is found by the app's process ID
//! (the D-Bus connection's credentials) and then by the frame's name, which toolkits
//! set to the window title. See planning/DECISIONS.md for what toolkits report.

use std::{
    future::Future,
    pin::Pin,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use futures_util::future::join_all;
use smithay::utils::{Logical, Rectangle};
use zbus::{Connection, OwnedObjectPath, OwnedVariant};

/// Where `at-spi-bus-launcher` is installed on common distributions.
const BUS_LAUNCHERS: &[&str] = &[
    "/usr/libexec/at-spi-bus-launcher",
    "/usr/lib/at-spi2-core/at-spi-bus-launcher",
    "/usr/lib/at-spi-bus-launcher",
];

/// Starts `at-spi-bus-launcher` on the session bus, if it is installed, and waits
/// until it owns `org.a11y.Bus`: GTK 3 looks for it only once, when it starts.
pub(crate) fn start_bus_launcher(bus: &mut crate::bus::SessionBus) {
    let Some(launcher) = BUS_LAUNCHERS
        .iter()
        .find(|path| std::path::Path::new(path).exists())
    else {
        tracing::warn!("no accessibility trees: at-spi-bus-launcher isn't installed");
        return;
    };
    if let Err(err) = bus.start_service(&mut proctree::Command::new(launcher), "org.a11y.Bus") {
        tracing::warn!("no accessibility trees: {launcher}: {err}");
    }
}

/// How long one call to an app may take. Apps whose main thread is busy answer late.
const CALL_TIMEOUT: Duration = Duration::from_secs(2);

/// The most elements read from one window, so a huge page can't take forever.
pub const MAX_ELEMENTS: usize = 3000;

/// The longest text value read from an element, in characters.
const MAX_VALUE: i32 = 200;

const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";

/// The names of AT-SPI roles (`AtspiRole`), by number, as libatspi names them.
/// Toolkits' own names (`GetRoleName`) differ: GTK 4 uses ARIA's.
const ROLES: &[&str] = &[
    "invalid",
    "accelerator label",
    "alert",
    "animation",
    "arrow",
    "calendar",
    "canvas",
    "check box",
    "check menu item",
    "color chooser",
    "column header",
    "combo box",
    "date editor",
    "desktop icon",
    "desktop frame",
    "dial",
    "dialog",
    "directory pane",
    "drawing area",
    "file chooser",
    "filler",
    "focus traversable",
    "font chooser",
    "frame",
    "glass pane",
    "html container",
    "icon",
    "image",
    "internal frame",
    "label",
    "layered pane",
    "list",
    "list item",
    "menu",
    "menu bar",
    "menu item",
    "option pane",
    "page tab",
    "page tab list",
    "panel",
    "password text",
    "popup menu",
    "progress bar",
    "push button",
    "radio button",
    "radio menu item",
    "root pane",
    "row header",
    "scroll bar",
    "scroll pane",
    "separator",
    "slider",
    "spin button",
    "split pane",
    "status bar",
    "table",
    "table cell",
    "table column header",
    "table row header",
    "tearoff menu item",
    "terminal",
    "text",
    "toggle button",
    "tool bar",
    "tool tip",
    "tree",
    "tree table",
    "unknown",
    "viewport",
    "window",
    "extended",
    "header",
    "footer",
    "paragraph",
    "ruler",
    "application",
    "autocomplete",
    "editbar",
    "embedded",
    "entry",
    "chart",
    "caption",
    "document frame",
    "heading",
    "page",
    "section",
    "redundant object",
    "form",
    "link",
    "input method window",
    "table row",
    "tree item",
    "document spreadsheet",
    "document presentation",
    "document text",
    "document web",
    "document email",
    "comment",
    "list box",
    "grouping",
    "image map",
    "notification",
    "info bar",
    "level bar",
    "title bar",
    "block quote",
    "audio",
    "video",
    "definition",
    "article",
    "landmark",
    "log",
    "marquee",
    "math",
    "rating",
    "timer",
    "static",
    "math fraction",
    "math root",
    "subscript",
    "superscript",
    "description list",
    "description term",
    "description value",
    "footnote",
    "content deletion",
    "content insertion",
    "mark",
    "suggestion",
    "push button menu",
];

/// AT-SPI states (`AtspiStateType`), as bits of [`Element::states`].
pub mod state {
    pub const CHECKED: u64 = 1 << 4;
    pub const ENABLED: u64 = 1 << 8;
    pub const EXPANDABLE: u64 = 1 << 9;
    pub const EXPANDED: u64 = 1 << 10;
    pub const FOCUSABLE: u64 = 1 << 11;
    pub const FOCUSED: u64 = 1 << 12;
    pub const SELECTED: u64 = 1 << 23;
    pub const SENSITIVE: u64 = 1 << 24;
    pub const SHOWING: u64 = 1 << 25;
    pub const VISIBLE: u64 = 1 << 30;
}

/// An element of an accessibility tree, as the app reports it.
#[derive(Debug, Clone)]
pub struct Element {
    /// The role's name, such as `push button`.
    pub role: String,
    pub name: String,
    /// The element's states, one bit per AT-SPI state ([`state`]).
    pub states: u64,
    /// Where the element is, relative to its window (`ATSPI_COORD_TYPE_WINDOW`): to
    /// the surface in GTK 3 and Chromium, to the window geometry in GTK 4. `None` if
    /// it has no position.
    pub extents: Option<Rectangle<i32, Logical>>,
    /// The text of an editable text field, cut to 200 characters; never of a
    /// password field.
    pub value: Option<String>,
    /// Only the children that are showing.
    pub children: Vec<Element>,
}

impl Element {
    pub fn has(&self, state: u64) -> bool {
        self.states & state != 0
    }
}

/// Why a window's accessibility tree couldn't be read.
#[derive(Debug)]
pub enum AccessibilityError {
    /// The compositor has no session bus, so apps have no accessibility bus.
    NoBus,
    /// No app with the window's process ID is on the accessibility bus.
    NoApp,
    /// The app has no frame named like the window. Holds the names it has.
    NoFrame(Vec<String>),
    DBus(zbus::Error),
}

impl std::fmt::Display for AccessibilityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoBus => write!(f, "the compositor has no D-Bus session bus"),
            Self::NoApp => write!(
                f,
                "the window's app isn't on the accessibility bus. Chromium and Electron \
                 apps need the --force-renderer-accessibility argument; restart the app \
                 with it"
            ),
            Self::NoFrame(names) => write!(
                f,
                "the app has no accessible window with this window's title (it has {names:?})"
            ),
            Self::DBus(err) => write!(f, "D-Bus: {err}"),
        }
    }
}

impl std::error::Error for AccessibilityError {}

impl From<zbus::Error> for AccessibilityError {
    fn from(err: zbus::Error) -> Self {
        Self::DBus(err)
    }
}

/// Connects to the accessibility bus of the session bus at `session_bus`, starting it
/// if needed.
pub async fn connect(session_bus: &str) -> Result<Connection, AccessibilityError> {
    let session = zbus::connection::Builder::address(session_bus)
        .method_timeout(CALL_TIMEOUT)
        .build()
        .await?;
    let reply = session
        .call_method(
            Some("org.a11y.Bus"),
            "/org/a11y/bus",
            Some("org.a11y.Bus"),
            "GetAddress",
            &(),
        )
        .await?;
    let address: String = reply.body().deserialize()?;
    Ok(zbus::connection::Builder::address(address.as_str())
        .method_timeout(CALL_TIMEOUT)
        .build()
        .await?)
}

/// Reads the accessibility tree of the window titled `title` of the app with process
/// ID `pid`, or of its only window if no frame has that title. Only elements that
/// are showing are read, at most [`MAX_ELEMENTS`].
pub async fn window_tree(
    bus: &Connection,
    pid: u32,
    title: Option<&str>,
) -> Result<Element, AccessibilityError> {
    let (app, path) = find_app(bus, pid).await?;
    let frames = children(bus, &app, &path).await?;
    let names = join_all(frames.iter().map(|(dest, path)| name(bus, dest, path))).await;
    let names: Vec<String> = names.into_iter().map(Result::unwrap_or_default).collect();
    let index = match title.and_then(|title| names.iter().position(|name| name == title)) {
        Some(index) => index,
        None if frames.len() == 1 => 0,
        None => return Err(AccessibilityError::NoFrame(names)),
    };
    let (dest, path) = &frames[index];
    let budget = AtomicUsize::new(MAX_ELEMENTS);
    let element = read(bus, dest.clone(), path.clone(), &budget, true).await?;
    Ok(element.expect("the frame is always read"))
}

/// The application root of the app with process ID `pid`.
async fn find_app(
    bus: &Connection,
    pid: u32,
) -> Result<(String, OwnedObjectPath), AccessibilityError> {
    let apps = children(bus, REGISTRY, &OwnedObjectPath::try_from(ROOT)?).await?;
    let pids = join_all(apps.iter().map(|(dest, _)| async move {
        let reply = bus
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetConnectionUnixProcessID",
                &(dest.as_str(),),
            )
            .await
            .ok()?;
        reply.body().deserialize::<u32>().ok()
    }))
    .await;
    apps.into_iter()
        .zip(pids)
        .find(|(_, app_pid)| *app_pid == Some(pid))
        .map(|(app, _)| app)
        .ok_or(AccessibilityError::NoApp)
}

type ReadFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Option<Element>, zbus::Error>> + Send + 'a>>;

/// Reads an element and its children that are showing, or returns `None` if it
/// isn't showing (unless it is the `root`), or the budget is used up.
fn read<'a>(
    bus: &'a Connection,
    dest: String,
    path: OwnedObjectPath,
    budget: &'a AtomicUsize,
    root: bool,
) -> ReadFuture<'a> {
    Box::pin(async move {
        if budget
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
            .is_err()
        {
            return Ok(None);
        }
        let (states, role) = futures_util::join!(
            call::<Vec<u32>>(bus, &dest, &path, ACCESSIBLE, "GetState", &()),
            call::<u32>(bus, &dest, &path, ACCESSIBLE, "GetRole", &()),
        );
        let states = states?;
        let states = states.first().copied().unwrap_or(0) as u64
            | (states.get(1).copied().unwrap_or(0) as u64) << 32;
        if !root && states & state::SHOWING == 0 {
            return Ok(None);
        }
        let role = ROLES.get(role? as usize).unwrap_or(&"unknown").to_string();
        let (name, extents, children) = futures_util::join!(
            name(bus, &dest, &path),
            call::<(i32, i32, i32, i32)>(
                bus,
                &dest,
                &path,
                "org.a11y.atspi.Component",
                "GetExtents",
                // ATSPI_COORD_TYPE_WINDOW
                &(1u32,),
            ),
            children(bus, &dest, &path),
        );
        let extents = extents
            .ok()
            .map(|(x, y, w, h)| Rectangle::new((x, y).into(), (w, h).into()));
        let value = if matches!(role.as_str(), "text" | "entry") {
            call::<String>(
                bus,
                &dest,
                &path,
                "org.a11y.atspi.Text",
                "GetText",
                &(0i32, MAX_VALUE),
            )
            .await
            .ok()
        } else {
            None
        };
        let children = join_all(
            children?
                .into_iter()
                .map(|(dest, path)| read(bus, dest, path, budget, false)),
        )
        .await;
        Ok(Some(Element {
            role,
            name: name?,
            states,
            extents,
            value,
            // Elements that went away while reading are left out
            children: children
                .into_iter()
                .filter_map(|c| c.ok().flatten())
                .collect(),
        }))
    })
}

async fn call<R>(
    bus: &Connection,
    dest: &str,
    path: &OwnedObjectPath,
    interface: &str,
    method: &str,
    body: &(impl serde::Serialize + zbus::DynamicType),
) -> Result<R, zbus::Error>
where
    R: for<'d> serde::Deserialize<'d> + zbus::Type,
{
    let reply = bus
        .call_method(Some(dest), path.as_ref(), Some(interface), method, body)
        .await?;
    reply.body().deserialize()
}

async fn children(
    bus: &Connection,
    dest: &str,
    path: &OwnedObjectPath,
) -> Result<Vec<(String, OwnedObjectPath)>, zbus::Error> {
    call(bus, dest, path, ACCESSIBLE, "GetChildren", &()).await
}

async fn name(bus: &Connection, dest: &str, path: &OwnedObjectPath) -> Result<String, zbus::Error> {
    let value: OwnedVariant = call(
        bus,
        dest,
        path,
        "org.freedesktop.DBus.Properties",
        "Get",
        &(ACCESSIBLE, "Name"),
    )
    .await?;
    String::try_from(value)
}
