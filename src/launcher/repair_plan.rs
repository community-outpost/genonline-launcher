//! What a Repair would change, counted without changing anything, so the player can confirm it first.

use std::path::PathBuf;

use crate::{
    game::{detect::Game, layout, paths::AppPaths, versions},
    launcher::game_files::{self, Finding},
    settings::json::Channel,
    text::RepairPlan,
};

/// The parts a Repair is asked to run.
#[derive(Clone, Debug)]
pub struct RepairScope {
    pub game: Game,
    /// The game folder whose extra INI files are named, and left as they are.
    pub game_files: Option<PathBuf>,
    /// The game folder of the client (the one with `versions`) and its channel.
    pub client: Option<(PathBuf, Channel)>,
    /// The client files are installed again, not only the Easy Anti-Cheat folder.
    pub reinstall: bool,
    pub eac_setup: bool,
    pub runtime_install: bool,
}

/// Blocks, so run it off the UI thread. Reads the folders and changes nothing.
pub fn gather(paths: &AppPaths, scope: &RepairScope) -> RepairPlan {
    let mods = scope.game_files.as_ref().and_then(|folder| {
        let checked = game_files::check_with(paths, scope.game, folder);
        (matches!(checked.finding, Finding::Fixable(_)) && !checked.files.is_empty())
            .then(|| (folder.clone(), checked.files))
    });
    let changes = scope
        .client
        .as_ref()
        .and_then(|(root, channel)| versions::view_changes(root, *channel));
    let view = scope
        .client
        .as_ref()
        .map(|(root, channel)| layout::channel_folder(root, *channel));
    RepairPlan {
        mods,
        client: view
            .clone()
            .filter(|_| scope.reinstall)
            .map(|view| (view, changes)),
        anticheat: view
            .zip(changes)
            .filter(|(_, changes)| scope.eac_setup && changes.anticheat > 0)
            .map(|(view, changes)| (view.join(versions::ANTICHEAT_FOLDER), changes.anticheat)),
        eac_setup: scope.eac_setup,
        runtime_install: scope.runtime_install,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        delivery::format::FileEntry,
        game::versions::{Index, client_folder_name, point_channel},
        platform::fsutil,
    };
    use std::fs;

    /// The plan names the channel folder and its Easy Anti-Cheat folder, counts what differs and
    /// leaves every file as it was.
    #[test]
    fn the_plan_counts_and_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("zerohour");
        let files = [
            ("genonline_zerohour.exe", "exe"),
            ("EasyAntiCheat/Settings.json", "settings"),
        ];
        let name = client_folder_name(Game::ZeroHour, "1");
        let version = root.join("versions").join(&name);
        for (path, content) in files {
            let file = version.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
        Index {
            release: "1".into(),
            sequence: 1,
            files: files
                .iter()
                .map(|(path, content)| FileEntry {
                    path: (*path).to_owned(),
                    sha256: fsutil::sha256_hex_upper(content.as_bytes()),
                    size: content.len() as u64,
                    executable: false,
                })
                .collect(),
            replay: None,
        }
        .write(&version)
        .unwrap();
        point_channel(&root, Game::ZeroHour, Channel::Live, &name).unwrap();
        let live = root.join("live");
        fs::write(live.join("EasyAntiCheat").join("Settings.json"), "stale").unwrap();
        fs::write(live.join("stray.dll"), "stray").unwrap();

        let paths = AppPaths::with_data_dir(&dir.path().join("state"));
        let scope = RepairScope {
            game: Game::ZeroHour,
            game_files: None,
            client: Some((root.clone(), Channel::Live)),
            reinstall: true,
            eac_setup: true,
            runtime_install: false,
        };
        let plan = gather(&paths, &scope);
        let (view, changes) = plan.client.clone().unwrap();
        assert_eq!(view, live);
        let changes = changes.unwrap();
        assert_eq!((changes.replaced, changes.removed), (1, 1));
        assert_eq!(plan.anticheat, Some((live.join("EasyAntiCheat"), 1)));
        assert!(plan.eac_setup && plan.mods.is_none());
        assert_eq!(fs::read_to_string(live.join("stray.dll")).unwrap(), "stray");
        assert_eq!(
            fs::read_to_string(live.join("EasyAntiCheat").join("Settings.json")).unwrap(),
            "stale"
        );

        // The Easy Anti-Cheat row lists only its own folder and the setup.
        let plan = gather(
            &paths,
            &RepairScope {
                reinstall: false,
                ..scope
            },
        );
        assert!(plan.client.is_none());
        assert_eq!(plan.anticheat, Some((live.join("EasyAntiCheat"), 1)));
    }

    /// The file steps of a Repair (the counting, the Easy Anti-Cheat restore, the channel rebuild
    /// and the version prune) leave the player's packs, mods and data lists as they were.
    #[test]
    fn a_repair_leaves_user_packs_and_mod_files_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("zerohour");
        let retail = dir.path().join("retail");
        let name = client_folder_name(Game::ZeroHour, "1");
        let version = root.join("versions").join(&name);
        let files = [
            ("genonline_zerohour.exe", "exe"),
            ("EasyAntiCheat/Settings.json", "settings"),
        ];
        for (path, content) in files {
            let file = version.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
        Index {
            release: "1".into(),
            sequence: 1,
            files: files
                .iter()
                .map(|(path, content)| FileEntry {
                    path: (*path).to_owned(),
                    sha256: fsutil::sha256_hex_upper(content.as_bytes()),
                    size: content.len() as u64,
                    executable: false,
                })
                .collect(),
            replay: None,
        }
        .write(&version)
        .unwrap();
        point_channel(&root, Game::ZeroHour, Channel::Live, &name).unwrap();

        let own_pack = root.join("custom").join("mine.gpk");
        let user_pack = root.join("versions").join("mypack@1").join("mypack@1.gpk");
        let mod_big = retail.join("!Mod.big");
        let settings = dir.path().join("settings.client.json");
        let data = r#"{"data":{"include":["custom:mine.gpk"],"exclude":["game:!Old.big"]}}"#;
        for (file, content) in [
            (&own_pack, "pack"),
            (&user_pack, "pack"),
            (&mod_big, "mod"),
            (&settings, data),
        ] {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }

        let paths = AppPaths::with_data_dir(&dir.path().join("state"));
        gather(
            &paths,
            &RepairScope {
                game: Game::ZeroHour,
                game_files: Some(retail.clone()),
                client: Some((root.clone(), Channel::Live)),
                reinstall: true,
                eac_setup: true,
                runtime_install: false,
            },
        );
        versions::restore_anticheat(&root, Channel::Live).unwrap();
        point_channel(&root, Game::ZeroHour, Channel::Live, &name).unwrap();
        versions::prune(&root, Game::ZeroHour, &versions::State::default()).unwrap();

        assert_eq!(fs::read_to_string(&own_pack).unwrap(), "pack");
        assert_eq!(fs::read_to_string(&user_pack).unwrap(), "pack");
        assert_eq!(fs::read_to_string(&mod_big).unwrap(), "mod");
        assert_eq!(fs::read_to_string(&settings).unwrap(), data);
    }
}
