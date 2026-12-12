use super::{
    AREA,
    exe::{InstalledExe, install_exe},
    plan::Plan,
    progress::Detail,
    settings::save_client_json,
    snapshot::Snapshot,
    system::InstallSystem,
    takeover::Takeover,
};
use crate::{
    game::paths::AppPaths,
    launcher::{
        app_state::{self, AntiCheat, Game},
        uninstall::{self as uninstall_entry},
    },
    platform::{launcher_install::LauncherInstall, log, shortcut::Place},
    settings::{client, config::UpdaterSettings, json::LauncherSettingsFile},
    updater::selfupdate::Version,
};
use std::{fs, io};

/// A failed write restores every file, the entry and the installed exe, so a failed line leaves nothing behind.
pub(super) fn save_launcher(
    plan: &Plan,
    takeover: &Takeover,
    paths: &AppPaths,
    updater: &UpdaterSettings,
    system: &dyn InstallSystem,
    note: &dyn Fn(Detail),
) -> io::Result<()> {
    preflight(plan, paths)?;
    let places: Vec<Place> = [
        (plan.desktop_shortcut, Place::Desktop),
        (plan.start_menu_shortcut, Place::StartMenu),
    ]
    .into_iter()
    .filter_map(|(on, place)| on.then_some(place))
    .collect();
    let mut files = vec![
        paths.client_json(),
        // A damaged client.json is moved here, and a rollback moves it back.
        client::backup_path(&paths.client_json()),
        paths.launcher_json(),
        paths.old_launcher_json(),
        paths.ui_state(),
    ];
    files.extend(
        places
            .iter()
            .chain(&takeover.replace)
            .filter_map(|&place| system.shortcuts().path(place)),
    );
    files.extend(takeover.rewrite.iter().cloned());
    let snapshot = Snapshot::take(&files)?;
    // The entry names the copy in the data root, which a launcher in place does not have.
    let entry = system
        .uninstall_entry()
        .filter(|_| system.launcher_install() == LauncherInstall::DataRootCopy);
    let previous_entry = entry.map(|entry| entry.read()).transpose()?.flatten();
    let mut exe = None;
    let mut entry_written = false;
    // Setup never downgrades, so a newer installed launcher stays.
    let kept = system.newer_installed_launcher(paths);
    let written = (|| {
        let installed = exe.insert(place_launcher(system, paths, kept, note)?);
        match entry {
            Some(entry) => {
                note(Detail::Registering);
                let bytes = fs::metadata(&installed.installed)?.len();
                let mut values = uninstall_entry::entry_values(paths, bytes);
                if let Some(version) = kept {
                    let previous = previous_entry.as_ref().and_then(|values| {
                        values
                            .iter()
                            .find(|(name, _)| name == "DisplayVersion")
                            .map(|(_, value)| value.clone())
                    });
                    let value = previous
                        .unwrap_or(crate::platform::registry::Value::String(version.short()));
                    for (name, slot) in &mut values {
                        if name == "DisplayVersion" {
                            *slot = value.clone();
                        }
                    }
                }
                entry_written = true;
                entry.write(&values)?;
                log::info(AREA, "Wrote the Apps & features entry");
            }
            None => log::info(
                AREA,
                "A sandbox (--data-dir) or a launcher in place: the Apps & features entry is not written",
            ),
        }
        note(Detail::SavingSettings);
        // The old launcher's launcher.json (Documents) moves now, not at start-up.
        if app_state::move_launcher_json(paths)? {
            log::info(AREA, "Moved launcher.json to LocalAppData");
        }
        // An upgrade leaves the EOS P2P transport as it is, which the plan encodes as `None`.
        save_client_json(
            &paths.client_json(),
            plan.anticheat.map(AntiCheat::provider),
            plan.eos_p2p,
        );
        if !(places.is_empty() && takeover.rewrite.is_empty() && takeover.replace.is_empty()) {
            note(Detail::CreatingShortcuts);
        }
        for &place in &places {
            let link = system.shortcuts().write(place, &installed.installed)?;
            log::info(AREA, &format!("Created the shortcut {}", link.display()));
        }
        // An upgrade keeps the old launcher's shortcuts, pointed at the new exe.
        for link in &takeover.rewrite {
            system.shortcuts().write_at(link, &installed.installed)?;
            log::info(
                AREA,
                &format!(
                    "Pointed the old shortcut {} at the launcher",
                    link.display()
                ),
            );
        }
        for &place in &takeover.replace {
            let link = system.shortcuts().write(place, &installed.installed)?;
            log::info(
                AREA,
                &format!(
                    "Replaced the old all-users shortcut with {}",
                    link.display()
                ),
            );
        }
        note(Detail::SavingSettings);
        app_state::finish_setup(paths, updater, &plan.choice)
    })();
    match &written {
        Ok(()) => {
            if let Some(exe) = &exe {
                exe.finish();
            }
        }
        Err(_) => {
            snapshot.restore();
            if let Some(entry) = entry.filter(|_| entry_written) {
                let restored = match &previous_entry {
                    Some(values) => entry.write(values),
                    None => entry.delete(),
                };
                if let Err(error) = restored {
                    log::error(AREA, "Could not restore the Apps & features entry", &error);
                }
            }
            if let Some(exe) = &exe {
                exe.undo();
            }
        }
    }
    written
}

/// The launcher that the shortcuts and the uninstall entry name: the running one when it runs in
/// place, otherwise its copy in the data root, which setup never downgrades.
fn place_launcher(
    system: &dyn InstallSystem,
    paths: &AppPaths,
    kept: Option<Version>,
    note: &dyn Fn(Detail),
) -> io::Result<InstalledExe> {
    if system.launcher_install() == LauncherInstall::InPlace {
        log::info(AREA, "The launcher runs in place: nothing is copied");
        return Ok(InstalledExe::in_place(system.running_exe()));
    }
    note(Detail::CopyingLauncher);
    let Some(version) = kept else {
        return install_exe(&system.running_exe(), paths);
    };
    log::info(
        AREA,
        &format!(
            "The installed launcher {} is newer than this one: it is kept",
            version.short()
        ),
    );
    Ok(InstalledExe::kept(paths))
}

/// Checks the files and folders of the launcher line before anything is written.
fn preflight(plan: &Plan, paths: &AppPaths) -> io::Result<()> {
    let launcher_json = paths.launcher_json();
    match fs::read(&launcher_json) {
        Ok(bytes) => {
            LauncherSettingsFile::parse(&String::from_utf8_lossy(&bytes))
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
            fs::OpenOptions::new().write(true).open(&launcher_json)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let gone = |_| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "The game files are no longer in the selected folder",
        )
    };
    if let Some(folder) = &plan.choice.game_directory {
        app_state::validate_game(&folder.to_string_lossy()).map_err(gone)?;
    }
    if let Some(folder) = &plan.choice.generals_directory {
        app_state::validate_setup_game(Game::Generals, &folder.to_string_lossy()).map_err(gone)?;
    }
    Ok(())
}
