//! Answering file dialogs, with checks that catch an agent's mistakes before the app
//! gets a path it can't use.

use std::path::{Path, PathBuf};

use super::Agent;
use crate::{FileDialogId, FileDialogKind};

impl Agent {
    /// Answers a file dialog like [`Tessera::answer_file_dialog`](crate::Tessera),
    /// after checking that the paths fit it: files to open exist (folders, for a
    /// folder dialog), and the folder to save in does.
    pub fn answer_file_dialog(
        &mut self,
        id: FileDialogId,
        paths: Option<Vec<PathBuf>>,
    ) -> Result<(), String> {
        let tessera = self.tessera_mut();
        let dialog =
            (tessera.file_dialog(id)).ok_or_else(|| format!("no file dialog {id} is open"))?;
        if let Some(paths) = &paths {
            for path in paths {
                check_path(&dialog.kind, path)?;
            }
        }
        tessera
            .answer_file_dialog(id, paths)
            .map_err(|err| err.to_string())
    }
}

fn check_path(kind: &FileDialogKind, path: &Path) -> Result<(), String> {
    let shown = path.display();
    if !path.is_absolute() {
        return Err(format!("{shown} isn't an absolute path"));
    }
    match kind {
        FileDialogKind::Open {
            directory: true, ..
        }
        | FileDialogKind::SaveFiles { .. } => {
            if !path.is_dir() {
                return Err(format!("{shown} isn't a folder"));
            }
        }
        FileDialogKind::Open { .. } => {
            if !path.is_file() {
                return Err(format!("{shown} isn't a file"));
            }
        }
        FileDialogKind::Save { .. } => {
            if path.is_dir() {
                return Err(format!("{shown} is a folder; give the file's path"));
            }
            if !path.parent().is_some_and(Path::is_dir) {
                return Err(format!("the folder of {shown} doesn't exist"));
            }
        }
    }
    Ok(())
}
