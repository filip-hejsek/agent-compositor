//! The file chooser portal: an app's call becomes a pending dialog, and the answer
//! comes back to it as the request's `Response` signal. The test plays the app with
//! zbus, on the compositor's session bus. Needs `dbus-daemon`.

mod common;

use std::{collections::HashMap, path::PathBuf, time::Duration};

use agent_compositor::{Config, Event, FileDialogError, FileDialogId, FileDialogKind, FileFilter};
use common::Harness;
use futures_util::StreamExt;
use zbus::{Connection, MessageStream, OwnedObjectPath, OwnedVariant, Variant};

/// A portal client, as an app would be.
struct App {
    runtime: tokio::runtime::Runtime,
    connection: Connection,
}

/// The outcome an app gets for a request: the response code and the URIs.
type Response = (u32, Option<Vec<String>>);

impl App {
    fn connect(harness: &mut Harness) -> Self {
        let address = harness.tessera().session_bus_address().unwrap().to_owned();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let connection = runtime.block_on(async {
            zbus::connection::Builder::address(address.as_str())
                .build()
                .await
                .unwrap()
        });
        Self {
            runtime,
            connection,
        }
    }

    /// Calls a `FileChooser` method with a handle token, and returns the stream of
    /// its responses.
    fn call<'a>(
        &self,
        method: &str,
        title: &str,
        token: &'a str,
        mut options: HashMap<&'a str, Variant<'a>>,
    ) -> (OwnedObjectPath, MessageStream) {
        options.insert("handle_token", Variant::from(token));
        self.runtime.block_on(async {
            let sender = self.connection.unique_name().unwrap();
            let expected = format!(
                "/org/freedesktop/portal/desktop/request/{}/{token}",
                sender.trim_start_matches(':').replace('.', "_")
            );
            // Listening before calling, as apps do, so no response is missed
            let rule = format!(
                "type='signal',interface='org.freedesktop.portal.Request',\
                 member='Response',path='{expected}'"
            );
            let stream = MessageStream::for_match_rule(rule.as_str(), &self.connection, None)
                .await
                .unwrap();
            let reply = self
                .connection
                .call_method(
                    Some("org.freedesktop.portal.Desktop"),
                    "/org/freedesktop/portal/desktop",
                    Some("org.freedesktop.portal.FileChooser"),
                    method,
                    &("", title, options),
                )
                .await
                .unwrap();
            let path: OwnedObjectPath = reply.body().deserialize().unwrap();
            assert_eq!(path.as_str(), expected);
            (path, stream)
        })
    }

    fn response(&self, stream: &mut MessageStream) -> Response {
        self.runtime.block_on(async {
            let message = tokio::time::timeout(Duration::from_secs(5), stream.next())
                .await
                .expect("a response")
                .unwrap()
                .unwrap();
            let (code, results): (u32, HashMap<String, OwnedVariant>) =
                message.body().deserialize().unwrap();
            let uris = results
                .get("uris")
                .map(|uris| Vec::<String>::try_from(uris.try_clone().unwrap()).unwrap());
            (code, uris)
        })
    }

    fn close(&self, path: &OwnedObjectPath) {
        self.runtime.block_on(async {
            self.connection
                .call_method(
                    Some("org.freedesktop.portal.Desktop"),
                    path.as_str(),
                    Some("org.freedesktop.portal.Request"),
                    "Close",
                    &(),
                )
                .await
                .unwrap();
        });
    }
}

fn harness() -> Harness {
    Harness::with_config(Config {
        session_bus: true,
        ..Config::default()
    })
}

/// Waits for the next dialog to open and returns its ID.
fn opened(harness: &mut Harness) -> FileDialogId {
    let mut id = None;
    harness.wait_for(|harness| {
        id = harness
            .take_events()
            .into_iter()
            .find_map(|event| match event {
                Event::FileDialogOpened(id) => Some(id),
                _ => None,
            });
        id.is_some()
    });
    id.unwrap()
}

#[test]
fn open_file() {
    let mut harness = harness();
    let app = App::connect(&mut harness);
    let filters = vec![(
        "Images".to_string(),
        vec![(0u32, "*.png".to_string()), (1, "image/jpeg".to_string())],
    )];
    let (_, mut responses) = app.call(
        "OpenFile",
        "Pick an image",
        "t1",
        HashMap::from([
            ("multiple", Variant::from(true)),
            ("filters", Variant::from(filters)),
            ("current_folder", Variant::from(b"/tmp\0".to_vec())),
        ]),
    );
    let id = opened(&mut harness);
    let dialog = harness.tessera().file_dialog(id).unwrap();
    assert_eq!(dialog.title, "Pick an image");
    assert_eq!(
        dialog.kind,
        FileDialogKind::Open {
            multiple: true,
            directory: false
        }
    );
    assert_eq!(dialog.pid, Some(std::process::id()));
    assert_eq!(dialog.current_folder, Some(PathBuf::from("/tmp")));
    assert_eq!(
        dialog.filters,
        [FileFilter {
            name: "Images".into(),
            patterns: vec!["*.png".into(), "mime:image/jpeg".into()]
        }]
    );
    assert_eq!(harness.tessera().file_dialogs(), [dialog]);

    assert_eq!(
        harness
            .tessera()
            .answer_file_dialog(id, Some(vec!["relative".into()])),
        Err(FileDialogError::NotAbsolute("relative".into()))
    );
    assert!(matches!(
        harness.tessera().answer_file_dialog(id, Some(vec![])),
        Err(FileDialogError::WrongCount { got: 0, .. })
    ));
    harness
        .tessera()
        .answer_file_dialog(id, Some(vec!["/tmp/a b.png".into(), "/tmp/c.png".into()]))
        .unwrap();
    assert_eq!(
        app.response(&mut responses),
        (
            0,
            Some(vec![
                "file:///tmp/a%20b.png".to_string(),
                "file:///tmp/c.png".to_string()
            ])
        )
    );
    assert!(harness.tessera().file_dialogs().is_empty());
    assert_eq!(
        harness.tessera().answer_file_dialog(id, None),
        Err(FileDialogError::NoDialog(id))
    );
}

#[test]
fn save_files_and_cancel() {
    let mut harness = harness();
    let app = App::connect(&mut harness);
    let files = vec![b"a.txt\0".to_vec(), b"b.txt\0".to_vec()];
    let (_, mut responses) = app.call(
        "SaveFiles",
        "Save both",
        "t2",
        HashMap::from([("files", Variant::from(files))]),
    );
    let id = opened(&mut harness);
    assert_eq!(
        harness.tessera().file_dialog(id).unwrap().kind,
        FileDialogKind::SaveFiles {
            files: vec!["a.txt".into(), "b.txt".into()]
        }
    );
    harness
        .tessera()
        .answer_file_dialog(id, Some(vec!["/out".into()]))
        .unwrap();
    assert_eq!(
        app.response(&mut responses),
        (
            0,
            Some(vec![
                "file:///out/a.txt".to_string(),
                "file:///out/b.txt".to_string()
            ])
        )
    );

    let (_, mut responses) = app.call(
        "SaveFile",
        "Save",
        "t3",
        HashMap::from([("current_name", Variant::from("x.txt"))]),
    );
    let id = opened(&mut harness);
    assert_eq!(
        harness.tessera().file_dialog(id).unwrap().kind,
        FileDialogKind::Save {
            current_name: Some("x.txt".into())
        }
    );
    harness.tessera().answer_file_dialog(id, None).unwrap();
    assert_eq!(app.response(&mut responses), (1, None));
}

#[test]
fn the_app_closes_a_dialog() {
    let mut harness = harness();
    let app = App::connect(&mut harness);
    let (path, _) = app.call("OpenFile", "Open", "t4", HashMap::new());
    let id = opened(&mut harness);
    app.close(&path);
    harness.wait_for(|harness| harness.take_events().contains(&Event::FileDialogClosed(id)));
    assert!(harness.tessera().file_dialogs().is_empty());
}
