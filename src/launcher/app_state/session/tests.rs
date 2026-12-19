use crate::{
    game::{
        detect::{GeneralsProblem, Origin},
        legacy,
        paths::AppPaths,
    },
    launcher::app_state::{
        AntiCheat, FolderSource, Game, LauncherState, ReadyChoices, ReadyItem, Session, Stage,
        Validation,
        test_support::{
            at_games, candidate, fresh, game, generals, past_anticheat, put, step, updater, upgrade,
        },
    },
    platform::shortcut,
    text::i18n::Language,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[test]
fn first_frame_is_the_welcome() {
    assert_eq!(Session::default().stage, Stage::Welcome);
}

/// Launcher 2026.11.3 opened the home with no Zero Hour folder while the saved install path
/// held the Steam game, so the legacy update started the helper without `--target`.
#[test]
fn the_legacy_update_request_targets_the_saved_zero_hour_folder() {
    use crate::updater::{
        apply::{ApplyRequest, Mode},
        helper::{self, HelperCommand},
    };
    let zero_hour = game();
    let scratch = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(scratch.path());
    let updater = updater();
    let saved = zero_hour.path().to_string_lossy().into_owned();
    paths.install_store().set(&saved).unwrap();
    let mut session = Session::launcher(Language::English, String::new());

    assert!(session.fill_game_directory(
        paths.install_store().get(),
        &updater.installation_discovery.validation_file
    ));
    let launcher = LauncherState::load(&paths, PathBuf::from(&session.game_directory), &[]);
    assert_eq!(launcher.game_dir, zero_hour.path());

    let request = ApplyRequest {
        staging: scratch.path().join("Updates").join("staging"),
        target: launcher.game_dir.clone(),
        documents: paths.documents_data().to_path_buf(),
        version: "100126_QFE6".into(),
        install_eac: false,
        install_eos: false,
        mode: Mode::Interactive,
    };
    let args = helper::apply_arguments_with_runtime(
        &request,
        Path::new("genonline_launcher.exe"),
        7,
        None,
        true,
        None,
    );
    match helper::parse(&args).unwrap() {
        HelperCommand::Apply { request, .. } => {
            assert!(!request.target.as_os_str().is_empty());
            assert_eq!(request.target, zero_hour.path());
        }
        other => panic!("not an apply: {other:?}"),
    }

    // A folder already in use is kept, and a saved path without the game fills nothing.
    assert!(!session.fill_game_directory(Some("elsewhere".into()), "W3DZH.big"));
    let mut empty = Session::launcher(Language::English, String::new());
    let gone = tempfile::tempdir().unwrap();
    assert!(!empty.fill_game_directory(
        Some(gone.path().to_string_lossy().into_owned()),
        "W3DZH.big"
    ));
    assert!(empty.game_directory.is_empty());
}

#[test]
fn invalid_game_stays_in_setup() {
    let mut s = fresh();
    s.advance().unwrap();
    // No folder for either game: nothing to set up.
    assert_eq!(s.advance(), Err(Validation::NoGameSelected));
    assert_eq!(s.stage, Stage::Game);
    // A Zero Hour folder that is not one stays in setup with the folder message.
    let empty = tempfile::tempdir().unwrap();
    s.set_game_directory(&empty.path().to_string_lossy());
    assert_eq!(s.advance(), Err(Validation::MissingGameFiles));
    assert_eq!(s.stage, Stage::Game);
}

#[test]
fn the_agreement_step_needs_the_checkbox_before_games_or_ready() {
    let mut s = Session::default();
    s.advance().unwrap();
    assert_eq!(s.stage, Stage::Agreement);
    assert_eq!(s.advance(), Err(Validation::AgreementRequired));
    s.agreement_accepted = true;
    s.advance().unwrap();
    assert_eq!(s.stage, Stage::Game);
    s.back();
    assert_eq!(s.stage, Stage::Agreement);
    s.back();
    assert_eq!(s.stage, Stage::Welcome);

    // An upgrade skips Games and Anti-cheat but still asks.
    let mut up = Session {
        upgrade: true,
        ..Session::default()
    };
    up.advance().unwrap();
    assert_eq!(up.advance(), Err(Validation::AgreementRequired));
    up.agreement_accepted = true;
    up.advance().unwrap();
    assert_eq!(up.stage, Stage::Ready);
    up.back();
    assert_eq!(up.stage, Stage::Agreement);
}

#[test]
fn the_anticheat_step_sits_between_games_and_review() {
    let zh = game();
    let mut s = at_games();
    s.set_game_directory(&zh.path().to_string_lossy());
    s.advance().unwrap();
    assert_eq!(s.stage, Stage::AntiCheat);
    // The player picks: nothing is preselected on a fresh setup, and Next waits for the pick.
    assert_eq!(s.anticheat_index(), -1);
    assert_eq!(s.advance(), Err(Validation::AntiCheatRequired));
    assert_eq!(s.stage, Stage::AntiCheat);
    s.set_anticheat(AntiCheat::Easy);
    assert_eq!(s.anticheat_index(), 0);
    s.advance().unwrap();
    assert_eq!(s.stage, Stage::Ready);
    // Going back from Ready keeps the anti-cheat choice, then returns to Games.
    s.back();
    assert_eq!(s.stage, Stage::AntiCheat);
    assert_eq!(s.anticheat(), AntiCheat::Easy);
    s.back();
    assert_eq!(s.stage, Stage::Game);
}

#[test]
fn generals_online_anticheat_needs_no_terms() {
    let zh = game();
    let mut s = at_games();
    s.set_game_directory(&zh.path().to_string_lossy());
    s.advance().unwrap();
    s.set_anticheat(AntiCheat::GeneralsOnline);
    s.advance().unwrap();
    assert_eq!(s.stage, Stage::Ready);
    assert_eq!(s.anticheat().provider(), "goanticheat");
}

/// EOS P2P is on by default, and Generals Online Anti-Cheat follows the switch while Easy Anti-Cheat keeps it on.
#[test]
fn eos_p2p_is_on_by_default_and_always_on_with_easy_anticheat() {
    let mut s = Session::default();
    assert!(s.eos_p2p);
    s.set_anticheat(AntiCheat::GeneralsOnline);
    assert!(s.eos_p2p());
    s.eos_p2p = false;
    assert!(!s.eos_p2p());
    s.set_anticheat(AntiCheat::Easy);
    assert!(s.eos_p2p());
}

#[test]
fn a_configured_provider_preselects_its_card_once() {
    let mut s = Session::default();
    s.preselect_anticheat(Some("GoAntiCheat"));
    assert_eq!(s.anticheat(), AntiCheat::GeneralsOnline);
    // A pick of this session wins over settings.json.
    s.set_anticheat(AntiCheat::Easy);
    s.preselect_anticheat(Some("goanticheat"));
    assert_eq!(s.anticheat(), AntiCheat::Easy);
    // Unknown or missing providers leave the default.
    let mut t = Session::default();
    t.preselect_anticheat(Some("vendor"));
    t.preselect_anticheat(None);
    assert_eq!(t.anticheat(), AntiCheat::Easy);
    assert_eq!(t.anticheat().provider(), "easyanticheat");
}

#[test]
fn found_games_are_on_and_missing_ones_are_not_set_up() {
    let zh = game();
    let mut s = at_games();
    s.set_detected(
        Game::ZeroHour,
        &[candidate(zh.path(), Origin::Steam, Game::ZeroHour)],
    );
    s.set_detected(Game::Generals, &[]);
    assert!(s.is_on(Game::ZeroHour));
    assert!(!s.is_on(Game::Generals));
    assert_eq!(
        s.setup(Game::ZeroHour).source(),
        Some(FolderSource::Detected(Origin::Steam))
    );
    assert_eq!(s.game_directory, zh.path().to_string_lossy());
    s.advance().unwrap();
    past_anticheat(&mut s);
}

#[test]
fn at_least_one_game_must_stay_on() {
    let (zh, gn) = (game(), generals());
    let mut s = at_games();
    s.set_detected(
        Game::ZeroHour,
        &[candidate(zh.path(), Origin::EaApp, Game::ZeroHour)],
    );
    s.set_detected(
        Game::Generals,
        &[candidate(gn.path(), Origin::FirstDecade, Game::Generals)],
    );
    s.set_game_on(Game::ZeroHour, false);
    s.set_game_on(Game::Generals, false);
    assert_eq!(s.advance(), Err(Validation::NoGameSelected));
    s.set_game_on(Game::Generals, true);
    s.advance().unwrap();
    past_anticheat(&mut s);
    // Generals alone finishes (it is saved and the launcher opens on it).
    let choice = s.choice().unwrap();
    assert_eq!(choice.game_directory, None);
    assert_eq!(choice.generals_directory.as_deref(), Some(gn.path()));
}

#[test]
fn a_folder_picked_by_hand_wins_and_the_found_one_comes_back() {
    let (found, picked) = (generals(), generals());
    let mut s = at_games();
    s.set_detected(
        Game::Generals,
        &[candidate(found.path(), Origin::EaRegistry, Game::Generals)],
    );
    assert!(!s.setup(Game::Generals).can_use_found());
    s.set_game_on(Game::Generals, false);
    s.pick_folder(Game::Generals, &picked.path().to_string_lossy())
        .unwrap();
    assert_eq!(s.folder(Game::Generals).as_deref(), Some(picked.path()));
    assert_eq!(s.setup(Game::Generals).source(), Some(FolderSource::Picked));
    assert!(
        s.is_on(Game::Generals),
        "picking a folder switches the game on"
    );
    assert!(s.setup(Game::Generals).can_use_found());
    s.use_found_folder(Game::Generals);
    assert_eq!(s.folder(Game::Generals).as_deref(), Some(found.path()));
    assert!(!s.setup(Game::Generals).can_use_found());
}

#[test]
fn a_picked_folder_must_hold_that_game() {
    let (zh, gn) = (game(), generals());
    let mut s = at_games();
    assert_eq!(
        s.pick_folder(Game::Generals, &zh.path().to_string_lossy()),
        Err(Validation::NotGenerals(GeneralsProblem::ZeroHourFiles))
    );
    assert_eq!(
        s.pick_folder(Game::ZeroHour, &gn.path().to_string_lossy()),
        Err(Validation::MissingGameFiles)
    );
    assert_eq!(s.folder(Game::Generals), None);
    assert_eq!(s.game_directory, "");
    s.pick_folder(Game::ZeroHour, &format!(" \"{}\" ", zh.path().display()))
        .unwrap();
    assert_eq!(s.game_directory, zh.path().to_string_lossy());
    assert_eq!(s.setup(Game::ZeroHour).source(), Some(FolderSource::Picked));
}

#[test]
fn generals_files_are_checked_again_on_next() {
    let (zh, gn) = (game(), generals());
    let mut s = at_games();
    s.set_detected(
        Game::ZeroHour,
        &[candidate(zh.path(), Origin::Steam, Game::ZeroHour)],
    );
    s.set_detected(
        Game::Generals,
        &[candidate(gn.path(), Origin::Steam, Game::Generals)],
    );
    fs::remove_file(gn.path().join("INI.big")).unwrap();
    assert_eq!(
        s.advance(),
        Err(Validation::NotGenerals(GeneralsProblem::Missing("INI.big")))
    );
    // Switched off, Generals no longer blocks.
    s.set_game_on(Game::Generals, false);
    s.advance().unwrap();
}

#[test]
fn a_prefilled_zero_hour_folder_keeps_its_place() {
    let (saved, steam) = (game(), game());
    let mut s = Session {
        game_directory: saved.path().to_string_lossy().into(),
        ..at_games()
    };
    // Detection found another folder first: the filled-in one stays, as picked.
    s.set_detected(
        Game::ZeroHour,
        &[candidate(steam.path(), Origin::Steam, Game::ZeroHour)],
    );
    assert_eq!(s.game_directory, saved.path().to_string_lossy());
    assert_eq!(s.setup(Game::ZeroHour).source(), Some(FolderSource::Picked));
    s.use_found_folder(Game::ZeroHour);
    assert_eq!(s.game_directory, steam.path().to_string_lossy());
    // Detection that found the filled-in folder keeps its source.
    let mut t = Session {
        game_directory: saved.path().to_string_lossy().into(),
        ..at_games()
    };
    t.set_detected(
        Game::ZeroHour,
        &[
            candidate(steam.path(), Origin::Steam, Game::ZeroHour),
            candidate(saved.path(), Origin::Saved, Game::ZeroHour),
        ],
    );
    assert_eq!(
        t.setup(Game::ZeroHour).source(),
        Some(FolderSource::Detected(Origin::Saved))
    );
}

#[test]
fn the_ready_step_finishes_with_the_crash_report_choice() {
    let dir = game();
    let mut s = fresh();
    s.set_game_directory(&dir.path().to_string_lossy());
    s.advance().unwrap();
    s.advance().unwrap();
    past_anticheat(&mut s);
    // On by default, and no confirmation is needed to finish.
    assert!(s.choice().unwrap().send_crash_reports);
    s.ready.send_crash_reports = false;
    let choice = s.choice().unwrap();
    assert!(!choice.send_crash_reports);
    assert_eq!(choice.game_directory.as_deref(), Some(dir.path()));
}

#[test]
fn the_session_carries_the_ready_switches_all_on_by_default() {
    let mut s = Session::default();
    assert_eq!(
        s.ready,
        ReadyChoices {
            desktop_shortcut: true,
            start_menu_shortcut: true,
            send_crash_reports: true,
        }
    );
    // A fresh install offers the shortcut switches, and an upgrade keeps the old shortcuts.
    assert!(s.offers_shortcuts());
    s.upgrade = true;
    assert!(!s.offers_shortcuts());
    let launcher = Session::launcher(Language::German, "x".into());
    assert_eq!(launcher.ready, ReadyChoices::default());
    assert!(launcher.offers_shortcuts());
}

#[test]
fn the_ready_list_names_what_setup_will_do_in_install_order() {
    let (zh, gn) = (game(), generals());
    let mut s = at_games();
    s.set_detected(
        Game::ZeroHour,
        &[candidate(zh.path(), Origin::Steam, Game::ZeroHour)],
    );
    s.set_detected(
        Game::Generals,
        &[candidate(gn.path(), Origin::FirstDecade, Game::Generals)],
    );
    s.advance().unwrap();
    past_anticheat(&mut s);
    // Easy Anti-Cheat, both games, no runtime yet: the runtime and EAC need administrator.
    assert_eq!(
        s.ready_steps(),
        [
            step(ReadyItem::Launcher, false, false),
            step(ReadyItem::Game(Game::Generals), false, false),
            step(ReadyItem::Game(Game::ZeroHour), false, false),
            step(ReadyItem::Runtime, true, false),
            step(ReadyItem::EasyAntiCheat, true, false),
        ]
    );
    assert!(s.needs_admin());
    // Generals Online Anti-Cheat, Generals switched off, the runtime already installed:
    // nothing needs administrator.
    s.set_anticheat(AntiCheat::GeneralsOnline);
    s.set_game_on(Game::Generals, false);
    s.runtime_installed = Some(true);
    assert_eq!(
        s.ready_steps(),
        [
            step(ReadyItem::Launcher, false, false),
            step(ReadyItem::Game(Game::ZeroHour), false, false),
            step(ReadyItem::Runtime, false, true),
        ]
    );
    assert!(!s.needs_admin());
    // Easy Anti-Cheat alone still asks.
    s.set_anticheat(AntiCheat::Easy);
    assert!(s.needs_admin());
}

#[test]
fn a_system_without_a_client_runtime_lists_no_runtime_line() {
    let zh = game();
    let mut s = at_games();
    s.set_detected(
        Game::ZeroHour,
        &[candidate(zh.path(), Origin::Steam, Game::ZeroHour)],
    );
    s.advance().unwrap();
    past_anticheat(&mut s);
    s.set_anticheat(AntiCheat::GeneralsOnline);
    s.runtime_installed = None;

    let lines = s.ready_steps();

    assert!(lines.iter().all(|line| line.item != ReadyItem::Runtime));
    assert!(!s.needs_admin());
}

#[test]
fn easy_anticheat_without_a_service_lists_no_service_line() {
    let zh = game();
    let mut s = at_games();
    s.set_detected(
        Game::ZeroHour,
        &[candidate(zh.path(), Origin::Steam, Game::ZeroHour)],
    );
    s.advance().unwrap();
    past_anticheat(&mut s);
    s.set_anticheat(AntiCheat::Easy);
    s.runtime_installed = None;
    s.eac_service = false;

    let lines = s.ready_steps();

    assert!(
        lines
            .iter()
            .all(|line| line.item != ReadyItem::EasyAntiCheat)
    );
    assert!(!s.needs_admin());
}

#[test]
fn pasted_paths_lose_quotes_and_spaces() {
    let dir = game();
    let mut s = fresh();
    s.set_game_directory(&format!("  \"{}\"  ", dir.path().display()));
    assert_eq!(s.game_directory, dir.path().to_string_lossy());
    s.advance().unwrap();
    s.advance().unwrap();
    past_anticheat(&mut s);
    assert_eq!(s.game_directory, dir.path().to_string_lossy());
}

#[test]
fn back_from_ready_keeps_the_switches() {
    let mut s = Session {
        stage: Stage::Ready,
        ..Default::default()
    };
    s.ready.desktop_shortcut = false;
    s.back();
    assert_eq!(s.stage, Stage::AntiCheat);
    assert!(!s.ready.desktop_shortcut);
}

#[test]
fn changing_language_preserves_state() {
    let mut s = Session {
        stage: Stage::Ready,
        game_directory: "example".into(),
        ..Default::default()
    };
    s.ready.send_crash_reports = false;
    s.language = Language::German;
    assert_eq!(s.stage, Stage::Ready);
    assert!(!s.ready.send_crash_reports);
    assert_eq!(s.game_directory, "example");
}

#[test]
fn files_rechecked_at_confirmation() {
    let dir = game();
    let mut s = Session {
        stage: Stage::Ready,
        game_directory: dir.path().to_string_lossy().into(),
        ..Default::default()
    };
    fs::remove_file(dir.path().join("Generals.exe")).unwrap();
    assert_eq!(s.choice(), Err(Validation::MissingGameFiles));
    s.back();
    assert_eq!(s.stage, Stage::AntiCheat);
}

/// A registry holding only the given uninstall keys.
struct Keys(Vec<(crate::platform::registry::Hive, String)>);

impl legacy::Registry for Keys {
    fn exists(
        &self,
        hive: crate::platform::registry::Hive,
        _: crate::platform::registry::View,
        key: &str,
    ) -> bool {
        self.0
            .iter()
            .any(|(h, k)| *h == hive && k.eq_ignore_ascii_case(key))
    }
    fn read_string(
        &self,
        _: crate::platform::registry::Hive,
        _: crate::platform::registry::View,
        _: &str,
        _: &str,
    ) -> Option<String> {
        None
    }
    fn delete_tree(
        &self,
        _: crate::platform::registry::Hive,
        _: crate::platform::registry::View,
        _: &str,
    ) -> io::Result<()> {
        Ok(())
    }
}

const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";

fn no_keys() -> Keys {
    Keys(Vec::new())
}

fn inno_keys() -> Keys {
    Keys(vec![(
        crate::platform::registry::Hive::LocalMachine,
        format!(r"{UNINSTALL}\{}", legacy::INNO_KEY),
    )])
}

/// Empty shell folders below a temporary root.
fn legacy_folders() -> (tempfile::TempDir, shortcut::Folders) {
    let dir = tempfile::tempdir().unwrap();
    let folders = shortcut::Folders::sandbox(dir.path());
    (dir, folders)
}

/// A first-run Welcome with the folder the old launcher saved (if any) filled in.
fn welcome_with(folder: Option<&Path>) -> Session {
    Session {
        game_directory: folder
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default(),
        ..Session::default()
    }
}

#[test]
fn each_old_install_turns_setup_into_the_upgrade() {
    let zh = game();
    // The Velopack launcher's folder, and the old launcher's saved folder carries over.
    let (_root, folders) = legacy_folders();
    put(
        &folders
            .local_app_data
            .as_ref()
            .unwrap()
            .join(legacy::VELOPACK_ID)
            .join("Update.exe"),
        "velopack",
    );
    let mut s = welcome_with(Some(zh.path()));
    s.check_old_install(&folders, &no_keys(), &[]);
    assert!(s.upgrade);
    assert!(!s.retire_machine);
    assert_eq!(s.game_directory, zh.path().to_string_lossy());

    // The Inno entry: the upgrade also removes its all-users pieces (one prompt).
    let (_root, folders) = legacy_folders();
    let mut s = welcome_with(Some(zh.path()));
    s.check_old_install(&folders, &inno_keys(), &[]);
    assert!(s.upgrade);
    assert!(s.retire_machine);

    // GeneralsOnlineZH.exe in a detected game folder: that folder carries over, even when
    // another one is detected first.
    let (_root, folders) = legacy_folders();
    let (plain, old) = (game(), game());
    put(&old.path().join("GeneralsOnlineZH.exe"), "old launcher");
    let mut s = welcome_with(None);
    s.check_old_install(
        &folders,
        &no_keys(),
        &[
            candidate(plain.path(), Origin::Steam, Game::ZeroHour),
            candidate(old.path(), Origin::EaRegistry, Game::ZeroHour),
        ],
    );
    assert!(s.upgrade);
    assert!(!s.retire_machine);
    assert_eq!(s.game_directory, old.path().to_string_lossy());
    assert_eq!(s.zero_hour.folder(), Some(old.path()));
}

#[test]
fn nothing_old_found_is_a_fresh_install() {
    let zh = game();
    let (_root, folders) = legacy_folders();
    let mut s = welcome_with(Some(zh.path()));
    s.check_old_install(
        &folders,
        &no_keys(),
        &[candidate(zh.path(), Origin::Steam, Game::ZeroHour)],
    );
    assert!(!s.upgrade);
    assert!(!s.retire_machine);
    assert!(s.offers_shortcuts());
}

#[test]
fn an_old_install_without_a_zero_hour_folder_stays_a_fresh_install() {
    let gn = generals();
    let (_root, folders) = legacy_folders();
    let mut s = welcome_with(None);
    // Only a Generals folder: nothing an upgrade could carry over.
    s.check_old_install(
        &folders,
        &inno_keys(),
        &[candidate(gn.path(), Origin::Steam, Game::Generals)],
    );
    assert!(!s.upgrade);
    assert_eq!(s.game_directory, "");
}

#[test]
fn the_upgrade_runs_welcome_then_upgrade_and_only_replaces_the_launcher() {
    let zh = game();
    let mut s = upgrade(zh.path(), true);
    s.advance().unwrap();
    s.agreement_accepted = true;
    s.advance().unwrap();
    // No Games and no Anti-cheat step.
    assert_eq!(s.stage, Stage::Ready);
    assert_eq!(
        s.ready_steps(),
        [
            step(ReadyItem::OldLauncher, true, false),
            step(ReadyItem::Launcher, false, false),
        ]
    );
    assert!(s.needs_admin());
    assert!(!s.offers_shortcuts());
    // The old launcher's folder carries over, with no Generals, no runtime and no Easy Anti-Cheat.
    let choice = s.choice().unwrap();
    assert_eq!(choice.game_directory.as_deref(), Some(zh.path()));
    assert_eq!(choice.generals_directory, None);
    s.back();
    assert_eq!(s.stage, Stage::Agreement);

    // Without the Inno install's machine pieces, nothing needs administrator rights.
    let mut s = upgrade(zh.path(), false);
    s.advance().unwrap();
    s.agreement_accepted = true;
    s.advance().unwrap();
    assert_eq!(s.ready_steps(), [step(ReadyItem::Launcher, false, false)]);
    assert!(!s.needs_admin());
}

#[test]
fn a_fresh_install_keeps_its_four_steps_and_lines() {
    let zh = game();
    let mut s = welcome_with(None);
    s.advance().unwrap();
    assert_eq!(s.stage, Stage::Agreement);
    s.agreement_accepted = true;
    s.advance().unwrap();
    assert_eq!(s.stage, Stage::Game);
    s.set_detected(
        Game::ZeroHour,
        &[candidate(zh.path(), Origin::Steam, Game::ZeroHour)],
    );
    s.advance().unwrap();
    assert_eq!(s.stage, Stage::AntiCheat);
    past_anticheat(&mut s);
    assert_eq!(
        s.ready_steps(),
        [
            step(ReadyItem::Launcher, false, false),
            step(ReadyItem::Game(Game::ZeroHour), false, false),
            step(ReadyItem::Runtime, true, false),
            step(ReadyItem::EasyAntiCheat, true, false),
        ]
    );
    assert!(s.offers_shortcuts());
    s.back();
    assert_eq!(s.stage, Stage::AntiCheat);
}

/// Missing firewall rules add an administrator line before the runtime; rules already there add
/// none, so a setup with nothing else to elevate for never asks just for them being present.
#[test]
fn missing_firewall_rules_add_an_administrator_line() {
    let zh = game();
    let mut s = welcome_with(None);
    s.advance().unwrap();
    s.agreement_accepted = true;
    s.advance().unwrap();
    s.set_detected(
        Game::ZeroHour,
        &[candidate(zh.path(), Origin::Steam, Game::ZeroHour)],
    );
    s.advance().unwrap();
    past_anticheat(&mut s);
    s.set_anticheat(AntiCheat::GeneralsOnline);
    s.runtime_installed = Some(true);
    assert!(s.firewall_ready, "counted as there until the check");
    assert!(!s.needs_admin());
    s.firewall_ready = false;
    assert_eq!(
        s.ready_steps(),
        [
            step(ReadyItem::Launcher, false, false),
            step(ReadyItem::Game(Game::ZeroHour), false, false),
            step(ReadyItem::Firewall, true, false),
            step(ReadyItem::Runtime, false, true),
        ]
    );
    assert!(s.needs_admin());
}

/// Steam's Zero Hour with Generals in `ZH_Generals`, as SteamCMD downloads it.
fn steam_download() -> tempfile::TempDir {
    let zh = game();
    let generals = zh
        .path()
        .join(crate::game::detect::ZERO_HOUR_GENERALS_FOLDER);
    for name in crate::game::detect::GENERALS_DATA_FILES {
        put(&generals.join(name), "inert test fixture");
    }
    zh
}

#[test]
fn a_steam_download_sets_up_both_games_as_found_on_steam() {
    let download = steam_download();
    let mut s = at_games();
    s.set_game_on(Game::Generals, false);

    s.use_steam_download(download.path()).unwrap();

    // The temp folder may be an 8.3 short path, so both sides compare in their long form.
    let real = dunce::canonicalize(download.path()).unwrap();
    assert_eq!(dunce::canonicalize(&s.game_directory).unwrap(), real);
    assert_eq!(
        s.setup(Game::ZeroHour).source(),
        Some(FolderSource::Detected(Origin::Steam))
    );
    let generals = real.join(crate::game::detect::ZERO_HOUR_GENERALS_FOLDER);
    assert_eq!(
        s.folder(Game::Generals)
            .map(|f| dunce::canonicalize(f).unwrap()),
        Some(generals)
    );
    assert!(s.is_on(Game::Generals), "the download switches Generals on");
}

#[test]
fn a_steam_download_replaces_a_folder_picked_by_hand() {
    let (download, picked) = (steam_download(), game());
    let mut s = at_games();
    s.pick_folder(Game::ZeroHour, &picked.path().to_string_lossy())
        .unwrap();

    s.use_steam_download(download.path()).unwrap();

    let real = dunce::canonicalize(download.path()).unwrap();
    assert_eq!(
        s.folder(Game::ZeroHour)
            .map(|f| dunce::canonicalize(f).unwrap()),
        Some(real)
    );
    assert!(!s.setup(Game::ZeroHour).can_use_found());
}

#[test]
fn a_steam_download_without_the_game_changes_nothing() {
    let empty = tempfile::tempdir().unwrap();
    let mut s = at_games();

    assert_eq!(
        s.use_steam_download(empty.path()),
        Err(Validation::MissingGameFiles)
    );
    assert_eq!(s.game_directory, "");
    assert_eq!(s.folder(Game::Generals), None);
}
