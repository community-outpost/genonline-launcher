use super::AREA;
use crate::{
    game::legacy,
    platform::{
        log,
        shortcut::{self, Place, ShortcutWriter},
    },
};
use std::{fs, io, path::PathBuf};

/// The old launcher's shortcuts that an upgrade points at the new exe, found before the administrator job removes the all-users ones.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Takeover {
    /// Shortcuts that start the old launcher are rewritten in place, so a pinned taskbar icon stays pinned and opens the new launcher.
    pub rewrite: Vec<PathBuf>,
    /// The Inno install's all-users shortcuts that the `retire_old_launcher_machine` job removes, each replaced by a per-user shortcut.
    pub replace: Vec<Place>,
}

/// Finds the shortcuts an upgrade takes over and only reads them, while `machine` marks the all-users shortcuts for replacement.
pub fn find_takeover(
    folders: &shortcut::Folders,
    shortcuts: &dyn ShortcutWriter,
    machine: bool,
) -> Takeover {
    let mut takeover = Takeover::default();
    for dir in [&folders.desktop, &folders.programs, &folders.taskbar]
        .into_iter()
        .flatten()
    {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    log::warning(
                        AREA,
                        &format!(
                            "Could not look for old shortcuts in {}: {error}",
                            dir.display()
                        ),
                    );
                }
                continue;
            }
        };
        for entry in entries.flatten() {
            let link = entry.path();
            let is_link = link
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
                && entry.file_type().is_ok_and(|kind| kind.is_file());
            if !is_link {
                continue;
            }
            match shortcuts.target(&link) {
                Ok(Some(target)) if legacy::is_old_launcher_target(&target) => {
                    takeover.rewrite.push(link);
                }
                Ok(_) => {}
                // An unreadable link is left as it is.
                Err(error) => log::warning(
                    AREA,
                    &format!("Could not read the shortcut {}: {error}", link.display()),
                ),
            }
        }
    }
    takeover.rewrite.sort();
    if machine {
        for (dir, place) in [
            (&folders.common_desktop, Place::Desktop),
            (&folders.common_programs, Place::StartMenu),
        ] {
            if dir
                .as_ref()
                .is_some_and(|dir| dir.join(legacy::INNO_SHORTCUT).is_file())
            {
                takeover.replace.push(place);
            }
        }
    }
    takeover
}
