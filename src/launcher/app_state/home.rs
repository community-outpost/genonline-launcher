use super::client_folder::{installed_client, repair_view};
use crate::{
    anticheat,
    game::{
        detect::Game,
        launch,
        paths::AppPaths,
        version::{self, PatchStatus},
    },
    platform::{
        anticheat_runtime::{AntiCheatRuntime, ProtectedStart},
        exemeta, log,
        profile::{self, Profile},
    },
    settings::{client::read_client_anticheat, config::UpdaterSettings, json::Channel},
};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Home {
    /// The release of the installed new client of the channel that was read, if any.
    pub client_release: Option<String>,
    /// The release the channel's install record names, the pointer's name for the release.
    pub channel_release: Option<String>,
    pub patch: PatchStatus,
    /// Whether the Documents patch file counts, which only the old client loads: a patch that does
    /// not count never recommends a repair.
    pub patch_enabled: bool,
    /// The community patch data pack the active profile loads was installed before and is
    /// missing or damaged now (`patch_pack::needs_repair`), which the home refresh fills in.
    pub patch_pack_repair: bool,
    pub anticheat_provider: String,
    pub anticheat_available: bool,
    /// The provider every game and channel shares, as saved, which Options shows. Play falls back to an installed one when the client lacks it.
    pub anticheat_choice: &'static str,
    /// The known providers installed in the game folder.
    pub anticheat_installed: Vec<&'static str>,
    /// The renamed client is in the game folder, and only it has EOS P2P, so Options shows the switch.
    pub new_client: bool,
    /// EOS P2P in effect, from client.json `plugins.transport`, and always on with Easy Anti-Cheat.
    pub eos_p2p: bool,
    pub eos_plugin_installed: bool,
    /// The Easy Anti-Cheat launcher the selected client starts online, or `None` when Easy Anti-Cheat is not used, and a missing file makes Play fail.
    pub eac_launcher: Option<launch::EacLauncherFile>,
}

/// The Easy Anti-Cheat launcher Play starts, as `launch::plan_game_launch` picks it: the bootstrapper of the system's protected start beside the client when settings.client.json selects `genonline_eos`.
fn client_eac_launcher(
    protected_start: Option<ProtectedStart>,
    folder: &Path,
    client_json: &Path,
) -> Option<launch::EacLauncherFile> {
    let anticheat = read_client_anticheat(client_json);
    if !anticheat.eq_ignore_ascii_case(crate::settings::json::ANTICHEAT_EOS) {
        return None;
    }
    let program = protected_start?.program;
    Some(launch::EacLauncherFile {
        present: folder.join(&program).is_file(),
        name: program.to_string_lossy().into_owned(),
    })
}

/// This reads files from disk, so it must run off the UI thread.
pub fn gather_home(
    paths: &AppPaths,
    updater: &UpdaterSettings,
    game: Game,
    game_dir: &Path,
    use_test_client: bool,
    new_client: bool,
) -> Home {
    let facts = version::gather_facts(
        game_dir,
        paths.documents_data(),
        updater,
        &paths.community_patch_cache(),
    );
    // Only client.json records a choice: Options saves it there for every game and channel, also
    // while the channel has no client installed yet.
    let configured: Option<String> = paths
        .client_json()
        .is_file()
        .then(|| read_client_anticheat(&paths.client_json()));
    let channel = if use_test_client {
        Channel::Test
    } else {
        Channel::Live
    };
    if new_client && let Err(error) = repair_view(paths, game, game_dir, channel) {
        log::warning(
            "Delivery",
            &format!("The client could not be repaired: {error}"),
        );
    }
    let client = new_client
        .then(|| installed_client(paths, game, game_dir, channel))
        .flatten();
    let anticheat_dir = client.clone().unwrap_or_else(|| game_dir.to_path_buf());
    // The new client shows the provider of client.json because Play picks its exe from it.
    let provider = if client.is_some() {
        if crate::settings::json::is_easy_anticheat_value(&read_client_anticheat(
            &paths.client_json(),
        )) {
            crate::settings::json::ANTICHEAT_EASY
        } else {
            crate::settings::json::ANTICHEAT_GENERALS_ONLINE
        }
        .to_owned()
    } else {
        anticheat::resolve(&anticheat_dir, configured.as_deref())
    };
    // The clients read one saved value for every game and channel, so Options shows that value.
    let saved = if client.is_some() {
        Some(provider.as_str())
    } else {
        configured
            .as_deref()
            .filter(|value| !value.trim().is_empty())
    };
    let anticheat_choice = match saved {
        Some(value) if crate::settings::json::is_easy_anticheat_value(value) => {
            crate::settings::json::ANTICHEAT_EASY
        }
        Some(_) => crate::settings::json::ANTICHEAT_GENERALS_ONLINE,
        None => anticheat::preferred_available(&anticheat_dir),
    };
    let available = anticheat::is_available(&anticheat_dir, &provider);
    let eos_p2p = crate::settings::client::eos_p2p_effective(
        &provider,
        crate::settings::client::read_eos_p2p(&paths.client_json()),
    );
    // The release of the client in the game folder is in its exe resource.
    let client_release = client
        .as_ref()
        .and_then(|folder| exemeta::read(&folder.join(game.client_exe())).ok())
        .filter(|info| info.numeric != [0; 4])
        .map(|info| info.release());
    let marker =
        crate::game::versions::State::read(&crate::game::layout::install_state_file(paths, game));
    let channel_release = match channel {
        Channel::Live => marker.live,
        Channel::Test => marker.test,
    }
    .filter(|_| client.is_some())
    .map(|marker| marker.release);
    Home {
        client_release,
        channel_release,
        patch: facts.patch,
        // The new client loads the patch from its own data packs (`data.include`), never the
        // file in Documents, so that file's state asks for no repair there.
        // Matches `LauncherState::documents_patch_checked`, which `new_client` already decided.
        patch_enabled: !new_client,
        patch_pack_repair: false,
        anticheat_provider: provider,
        anticheat_available: available,
        anticheat_choice,
        anticheat_installed: anticheat::installed(&anticheat_dir),
        new_client: anticheat::new_client_installed(&anticheat_dir),
        eos_p2p,
        eos_plugin_installed: anticheat::eos_plugin_installed(&anticheat_dir),
        eac_launcher: client.as_ref().and_then(|folder| {
            client_eac_launcher(
                profile::Active::anticheat_runtime().protected_start(game),
                folder,
                &paths.client_json(),
            )
        }),
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        game::{launch, paths::AppPaths, version, version::PatchStatus},
        launcher::app_state::{
            Game, anticheat_folder, gather_home,
            test_support::{game, updater},
        },
        platform::{
            anticheat_runtime::AntiCheatRuntime,
            profile::{self, Profile},
        },
        settings::json::Channel,
    };
    use std::{fs, path::PathBuf};

    fn eos_library() -> String {
        format!("genonline_eos{}", profile::Active::LIBRARY_SUFFIX)
    }

    fn protected_program() -> PathBuf {
        profile::Active::anticheat_runtime()
            .protected_start(Game::ZeroHour)
            .map(|start| start.program)
            .unwrap_or_default()
    }

    #[test]
    fn home_facts_report_anticheat_and_missing_patch() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let home = gather_home(&paths, &updater(), Game::ZeroHour, game.path(), false, true);
        assert_eq!(home.client_release, None);
        assert_eq!(home.patch, PatchStatus::Missing);
        // The new client does not read the legacy patch file: its absence asks for no repair.
        assert!(!home.patch_enabled);
        assert!(!version::community_patch_repair_recommended(
            &home.patch,
            home.patch_enabled
        ));
        assert_eq!(home.anticheat_provider, "goanticheat");
        assert!(!home.anticheat_available);
        assert_eq!(home.eac_launcher, None);
    }

    /// Options' provider pick saves client.json; with no client installed on the channel the
    /// picker must still show it, or the pick snaps back.
    #[test]
    fn the_saved_provider_is_the_choice_without_an_installed_client() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let gather = || gather_home(&paths, &updater(), Game::ZeroHour, game.path(), false, true);
        assert_eq!(
            gather().anticheat_choice,
            "goanticheat",
            "nothing saved: the available one"
        );
        for provider in ["easyanticheat", "goanticheat"] {
            crate::settings::client::save_client_anticheat(&paths.client_json(), provider).unwrap();
            let home = gather();
            assert!(!home.new_client);
            assert_eq!(home.anticheat_choice, provider);
        }
    }

    /// The Options EOS P2P switch is covered here.
    #[test]
    fn home_facts_report_eos_p2p() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let home = gather_home(&paths, &updater(), Game::ZeroHour, game.path(), false, true);
        assert!(!home.new_client);
        assert!(home.eos_p2p, "no client.json: on");
        assert!(!home.eos_plugin_installed);

        let client = paths.local_root().join("zerohour").join("live");
        fs::create_dir_all(&client).unwrap();
        fs::write(
            client.join(Game::ZeroHour.client_exe()),
            "inert test fixture",
        )
        .unwrap();
        crate::settings::client::save_eos_p2p(&paths.client_json(), false).unwrap();
        let plugin = client.join("plugins").join("genonline_eos");
        fs::create_dir_all(&plugin).unwrap();
        fs::write(plugin.join(eos_library()), "inert test fixture").unwrap();
        fs::write(plugin.join("plugin.manifest"), "inert test fixture").unwrap();
        crate::settings::client::save_client_anticheat(&paths.client_json(), "goanticheat")
            .unwrap();
        let home = gather_home(&paths, &updater(), Game::ZeroHour, game.path(), false, true);
        assert!(home.new_client);
        assert_eq!(home.anticheat_provider, "goanticheat");
        assert!(!home.eos_p2p);
        assert!(home.eos_plugin_installed);

        // Easy Anti-Cheat keeps it on whatever client.json says.
        crate::settings::client::save_client_anticheat(&paths.client_json(), "easyanticheat")
            .unwrap();
        let home = gather_home(&paths, &updater(), Game::ZeroHour, game.path(), false, true);
        assert_eq!(home.anticheat_provider, "easyanticheat");
        assert!(home.eos_p2p);
    }

    /// Report 2: an upgrade with no recorded choice leaves client.json without a provider, so Play
    /// starts the plain exe while the EOS plugin folder made the home show Easy Anti-Cheat.
    #[test]
    fn an_upgraded_install_with_no_recorded_choice_shows_what_play_starts() {
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let client = paths.local_root().join("zerohour").join("live");
        let plugin = client.join("plugins").join("genonline_eos");
        fs::create_dir_all(&plugin).unwrap();
        fs::write(client.join(Game::ZeroHour.client_exe()), "inert").unwrap();
        fs::write(plugin.join(eos_library()), "inert").unwrap();
        fs::write(plugin.join("plugin.manifest"), "inert").unwrap();
        let home = || gather_home(&paths, &updater(), Game::ZeroHour, game.path(), false, true);

        let shown = home();
        assert_eq!(shown.anticheat_provider, "goanticheat");
        assert_eq!(shown.eac_launcher, None);

        crate::settings::client::save_client_anticheat(&paths.client_json(), "easyanticheat")
            .unwrap();
        let shown = home();
        assert_eq!(shown.anticheat_provider, "easyanticheat");
        assert!(shown.eac_launcher.is_some());
    }

    /// A v2-only test install whose Easy Anti-Cheat files sit in the client folder, not the retail folder.
    #[test]
    fn the_anticheat_option_reads_the_game_folder_of_the_installed_client() {
        use crate::settings::json::ANTICHEAT_EASY;
        let game = game();
        let scratch = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(scratch.path());
        let client = paths.local_root().join("zerohour").join("test");
        let plugin = client.join("plugins").join("genonline_eos");
        fs::create_dir_all(&plugin).unwrap();
        fs::create_dir_all(client.join("EasyAntiCheat")).unwrap();
        let bootstrapper = client.join(protected_program());
        fs::create_dir_all(bootstrapper.parent().unwrap()).unwrap();
        for file in [
            client.join(Game::ZeroHour.client_exe()),
            bootstrapper,
            client
                .join("EasyAntiCheat")
                .join("EasyAntiCheat_EOS_Setup.exe"),
            plugin.join(eos_library()),
            plugin.join("plugin.manifest"),
        ] {
            fs::write(file, "inert test fixture").unwrap();
        }
        crate::settings::client::save_client_anticheat(&paths.client_json(), ANTICHEAT_EASY)
            .unwrap();
        assert_eq!(
            anticheat_folder(&paths, Game::ZeroHour, game.path(), Channel::Test),
            client
        );
        // The live folder has no client: its anti-cheat files are the retail ones.
        assert_eq!(
            anticheat_folder(&paths, Game::ZeroHour, game.path(), Channel::Live),
            game.path()
        );
        let home = gather_home(&paths, &updater(), Game::ZeroHour, game.path(), true, true);
        assert!(home.anticheat_installed.contains(&ANTICHEAT_EASY));
        assert!(home.eos_plugin_installed);
        assert!(home.new_client);
        assert_eq!(
            home.eac_launcher,
            Some(launch::EacLauncherFile {
                name: protected_program().to_string_lossy().into_owned(),
                present: true
            })
        );
        let locations = crate::anticheat::eac::EacLocations {
            program_files_x86: None,
            cached_installer: scratch.path().join("no-cached-setup.exe"),
        };
        assert_eq!(
            locations.find_setup(&anticheat_folder(
                &paths,
                Game::ZeroHour,
                game.path(),
                Channel::Test
            )),
            Some(
                client
                    .join("EasyAntiCheat")
                    .join("EasyAntiCheat_EOS_Setup.exe")
            )
        );
        // No v2 client installed yet: the retail folder.
        fs::remove_file(client.join(Game::ZeroHour.client_exe())).unwrap();
        assert_eq!(
            anticheat_folder(&paths, Game::ZeroHour, game.path(), Channel::Test),
            game.path()
        );
    }
}
