//! The Easy Anti-Cheat inspection, install and provider choice.

use super::{
    home::{apply_home_view, play_client},
    shared::{Shared, State, set_text},
};
use genonline_launcher::{
    Language, Session,
    anticheat::{
        self,
        eac::{EacError, EacStatus},
    },
    game::{
        launch,
        paths::AppPaths,
        versions::{self, ViewError},
    },
    launcher::app_state::Home,
    platform::log,
    settings::{self},
    text, tr,
    ui::*,
};
use slint::ComponentHandle;
use std::path::PathBuf;

/// Options > Content & plugins offers every provider, since the choice is one value every game and
/// channel reads, with the saved choice selected.
pub(super) fn apply_anticheat_choice(ui: &App, home: &Home) {
    let options: Vec<slint::SharedString> = anticheat::PROVIDERS
        .iter()
        .map(|provider| anticheat::display_name(provider).into())
        .collect();
    let index = anticheat::PROVIDERS
        .iter()
        .position(|provider| provider.eq_ignore_ascii_case(home.anticheat_choice))
        .map_or(0, |i| i as i32);
    let content = ui.global::<ContentInfo>();
    content.set_anticheat_options(slint::ModelRc::new(slint::VecModel::from(options)));
    content.set_anticheat_index(index);
    // EOS P2P is saved before a client is installed too, and Easy Anti-Cheat keeps it on and locked.
    content.set_eos_p2p(home.eos_p2p);
    content.set_eos_p2p_locked(settings::json::is_easy_anticheat_value(
        &home.anticheat_provider,
    ));
}

pub(super) fn apply_eac(ui: &App, shared: &Shared) {
    let language = shared.session.language;
    let status = shared.eac_status.as_ref();
    let (detail, label, tone) = text::eac_row(status, language);
    ui.set_eac_detail(set_text(detail));
    ui.set_eac_status(set_text(label));
    ui.set_eac_tone(tone.into());
    let (action, enabled) = text::eac_action(status, shared.eac_busy, language);
    ui.set_eac_action_text(set_text(action));
    ui.set_eac_action_enabled(
        enabled && !shared.page.game_running && play_client(shared).is_some(),
    );
    let (message, is_error) = shared.eac_message.clone().unwrap_or_default();
    ui.set_eac_message(set_text(message));
    ui.set_eac_message_error(is_error);
    apply_home_view(ui, shared);
}

/// Anti-cheat service check, run when Options opens (blocks up to 10 s, so off the UI thread).
/// A system whose Easy Anti-Cheat needs no service has nothing to check.
pub(super) fn spawn_eac_inspect(ui: &App, state: &State) {
    if !state.borrow().session.eac_service {
        return;
    }
    let (eac, folder, runtime) = {
        let mut s = state.borrow_mut();
        if s.eac_busy {
            return;
        }
        s.eac_status = None;
        apply_eac(ui, &s);
        let Some(launcher) = &s.launcher else { return };
        // The folder of the client that starts holds its own Easy Anti-Cheat setup and names its
        // own product.
        (
            s.eac.clone(),
            launcher.anticheat_folder(&s.paths),
            s.runtime.clone(),
        )
    };
    let checked = folder.clone();
    let handle = runtime.spawn_blocking(move || eac.inspect(&checked));
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let status = handle.await.unwrap_or_else(|error| {
            log::warning("Anti-cheat", &format!("Check task failed: {error}"));
            EacStatus::CheckFailed
        });
        let Some(ui) = weak.upgrade() else { return };
        let mut s = state.borrow_mut();
        // A check of another client's folder (the game or channel changed meanwhile) is stale:
        // the check started for the current one answers instead.
        if !s.eac_busy && current_anticheat_folder(&s).as_ref() == Some(&folder) {
            s.eac_status = Some(status);
            apply_eac(&ui, &s);
        }
    });
}

/// The Install / Repair button: puts the client's EasyAntiCheat folder back from its version, asks
/// Windows for administrator permission (UAC), runs the vendor setup and verifies the result. Runs
/// only after the player confirmed it in `options_ui::ask_repair`, or to report why it cannot run, and
/// only where Easy Anti-Cheat needs a service.
pub(super) fn spawn_eac_install(ui: &App, state: &State) {
    if !state.borrow().session.eac_service {
        return;
    }
    let (eac, folder, runtime, table, client) = {
        let mut s = state.borrow_mut();
        let clickable = text::eac_action(s.eac_status.as_ref(), s.eac_busy, s.session.language).1;
        let Some(launcher) = &s.launcher else { return };
        if !clickable {
            return;
        }
        // Said, not swallowed: the click otherwise seems to do nothing.
        let blocked = if s.page.game_running {
            Some(text::eac_error_text(
                &EacError::GameRunning,
                s.session.language,
            ))
        } else if launcher.new_client_folder(&s.paths).is_none() {
            Some(text::eac_needs_client_text(s.session.language).to_owned())
        } else {
            None
        };
        if let Some(message) = blocked {
            s.eac_message = Some((message, true));
            apply_eac(ui, &s);
            return;
        }
        let folder = launcher.anticheat_folder(&s.paths);
        // The channel folder of the client and its channel: `<game folder>\<channel>`.
        let client = launcher
            .new_client_folder(&s.paths)
            .and_then(|view| Some((view.parent()?.to_path_buf(), launcher.delivery_channel())));
        s.eac_busy = true;
        s.eac_message = None;
        apply_eac(ui, &s);
        (
            s.eac.clone(),
            folder,
            s.runtime.clone(),
            s.table.clone(),
            client,
        )
    };
    let changed = folder.clone();
    let handle = runtime.spawn_blocking(move || {
        let running = || launch::is_game_running(table.as_ref());
        // Stale files in the client's EasyAntiCheat folder survive a setup run, so they go first.
        if let Some((root, channel)) = client {
            if running() {
                return Err(EacError::GameRunning);
            }
            versions::restore_anticheat(&root, channel).map_err(files_error)?;
        }
        eac.change(&changed, true, &running)
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = handle.await;
        let Some(ui) = weak.upgrade() else { return };
        let mut s = state.borrow_mut();
        let language = s.session.language;
        s.eac_busy = false;
        match outcome {
            Ok(Ok(status)) => {
                s.eac_message = Some((text::eac_done_text(&status, language).to_owned(), false));
                s.eac_status = Some(status);
            }
            Ok(Err(error)) => {
                s.eac_message = Some((text::eac_error_text(&error, language), true));
            }
            Err(error) => {
                log::warning("Anti-cheat", &format!("Setup task failed: {error}"));
                s.eac_message =
                    Some((text::eac_error_text(&EacError::NotVerified, language), true));
            }
        }
        apply_eac(&ui, &s);
        // The game or channel changed while the setup ran, and the check skipped while busy is
        // owed for the client shown now.
        let moved = current_anticheat_folder(&s).as_ref() != Some(&folder);
        drop(s);
        if moved {
            spawn_eac_inspect(&ui, &state);
        }
    });
}

/// A restore of the client's EasyAntiCheat folder that failed, for the player.
fn files_error(error: ViewError) -> EacError {
    match error {
        ViewError::VersionMissing(_) => EacError::FilesMissing,
        // Windows refuses to rename a folder or replace a file that a running program holds.
        ViewError::Io(error)
            if error.kind() == std::io::ErrorKind::PermissionDenied
                || matches!(error.raw_os_error(), Some(32 | 33)) =>
        {
            EacError::FilesInUse
        }
        ViewError::Io(error) => EacError::Files(error),
    }
}

/// The anti-cheat folder of the client the window shows now.
fn current_anticheat_folder(shared: &Shared) -> Option<PathBuf> {
    shared
        .launcher
        .as_ref()
        .map(|launcher| launcher.anticheat_folder(&shared.paths))
}

/// The anti-cheat picked in Options, saved as the `anticheat` flag of client.json's `genonline_eos`
/// entry.
pub(super) fn save_anticheat_provider(paths: &AppPaths, provider: &str) -> ClientSave {
    save_client_json(&paths.client_json(), |path| {
        settings::client::save_client_anticheat(path, provider)
    })
}

/// Options' anti-cheat pick of `provider` while the home shows `shown`. `None` when there is
/// nothing to save.
pub(super) fn pick_anticheat(paths: &AppPaths, provider: &str, shown: &str) -> Option<ClientSave> {
    // Play reads client.json, so the shown provider is saved again while the file disagrees.
    if provider.eq_ignore_ascii_case(shown) && anticheat_files_agree(paths, provider) {
        return None;
    }
    Some(save_anticheat_provider(paths, provider))
}

/// client.json records `provider` as the anti-cheat.
pub(super) fn anticheat_files_agree(paths: &AppPaths, provider: &str) -> bool {
    settings::json::is_easy_anticheat_value(&settings::client::read_client_anticheat(
        &paths.client_json(),
    )) == settings::json::is_easy_anticheat_value(provider)
}

/// How an Options save to client.json ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ClientSave {
    Saved,
    /// A newer game version's file, left alone.
    Newer,
    Failed,
}

/// Runs an Options save on client.json: a damaged file is kept as client.json.bak first and a
/// fresh one written, a newer game's file is left alone. Problems are logged.
pub(super) fn save_client_json(
    path: &std::path::Path,
    save: impl FnOnce(&std::path::Path) -> std::io::Result<()>,
) -> ClientSave {
    use settings::client::ClientJsonState;
    match settings::client::prepare_for_edit(path) {
        Ok(ClientJsonState::Ready) => {}
        Ok(ClientJsonState::BackedUp(backup)) => log::info(
            "Settings",
            &format!(
                "client.json could not be read; kept it as {} and wrote a new one",
                backup.display()
            ),
        ),
        Ok(ClientJsonState::Newer) => {
            log::info(
                "Settings",
                "client.json belongs to a newer game version; left it unchanged",
            );
            return ClientSave::Newer;
        }
        Err(error) => {
            log::error("Settings", "Could not check client.json", &error);
            return ClientSave::Failed;
        }
    }
    match save(path) {
        Ok(()) => ClientSave::Saved,
        Err(error) => {
            log::error("Settings", "Could not save to client.json", &error);
            ClientSave::Failed
        }
    }
}

/// The line under Options › Anti-cheat after a client.json save, and it is empty once saved.
pub(super) fn client_save_message(outcome: ClientSave, language: Language) -> &'static str {
    match outcome {
        ClientSave::Saved => "",
        ClientSave::Newer => tr!(
            language,
            "A newer game version manages these settings. Install the new launcher version to change them here."
        ),
        ClientSave::Failed => tr!(
            language,
            "Couldn't save this setting. Check the launcher log for details."
        ),
    }
}

/// The anti-cheat step: the provider recorded in client.json preselects its card.
pub(super) fn enter_anticheat_stage(shared: &mut Shared) {
    preselect_anticheat(&mut shared.session, &shared.paths);
}

pub(super) fn preselect_anticheat(session: &mut Session, paths: &AppPaths) {
    let client = paths.client_json();
    // A file that records no choice preselects nothing.
    let configured = settings::client::read_value(&client, &["plugins"])
        .is_some()
        .then(|| settings::client::read_client_anticheat(&client));
    session.preselect_anticheat(configured.as_deref());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Picking the Easy Anti-Cheat the home shows still saves it when client.json lacks it, so
    /// Play starts the protected exe.
    #[test]
    fn picking_the_shown_easy_anticheat_saves_it_where_the_file_lacks_it() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        std::fs::create_dir_all(paths.client_json().parent().unwrap()).unwrap();
        let client_eos = |paths: &AppPaths| {
            settings::client::read_client_anticheat(&paths.client_json())
                .eq_ignore_ascii_case(settings::json::ANTICHEAT_EOS)
        };
        assert!(!client_eos(&paths));
        assert!(pick_anticheat(&paths, "easyanticheat", "easyanticheat").is_some());
        assert!(client_eos(&paths));
        assert!(pick_anticheat(&paths, "easyanticheat", "easyanticheat").is_none());
    }

    /// Options' provider pick reaches the `anticheat` flag of client.json's `genonline_eos` entry,
    /// whose transport stays as it is.
    #[test]
    fn the_options_provider_is_saved_in_client_json() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        std::fs::create_dir_all(paths.client_json().parent().unwrap()).unwrap();
        std::fs::write(
            paths.client_json(),
            r#"{"plugins":[{"name":"genonline_eos","transport":true}]}"#,
        )
        .unwrap();
        let client = |paths: &AppPaths| -> serde_json::Value {
            serde_json::from_slice(&std::fs::read(paths.client_json()).unwrap()).unwrap()
        };

        assert_eq!(
            save_anticheat_provider(&paths, "goanticheat"),
            ClientSave::Saved
        );
        assert_eq!(
            client(&paths)["plugins"],
            serde_json::json!([{"name": "genonline_eos", "transport": true}])
        );

        save_anticheat_provider(&paths, "easyanticheat");
        assert_eq!(
            client(&paths)["plugins"],
            serde_json::json!([{"name": "genonline_eos", "transport": true, "anticheat": true}])
        );

        // A damaged client.json is kept as client.json.bak and a fresh one is written.
        std::fs::write(paths.client_json(), "{not json").unwrap();
        assert_eq!(
            save_anticheat_provider(&paths, "goanticheat"),
            ClientSave::Saved
        );
        let backup = settings::client::backup_path(&paths.client_json());
        assert_eq!(std::fs::read(&backup).unwrap(), b"{not json");
        assert_eq!(client(&paths)["plugins"], serde_json::json!([]));

        let newer = r#"{"schema_version":2,"plugins":[]}"#;
        std::fs::write(paths.client_json(), newer).unwrap();
        assert_eq!(
            save_anticheat_provider(&paths, "easyanticheat"),
            ClientSave::Newer
        );
        assert_eq!(std::fs::read_to_string(paths.client_json()).unwrap(), newer);
    }

    /// Options' EOS P2P save backs up a damaged client.json and saves, leaves a newer one
    /// alone, and reports a save that still fails.
    #[test]
    fn the_options_eos_p2p_save_handles_an_unusable_client_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client.json");
        let save =
            |on: bool| save_client_json(&path, |path| settings::client::save_eos_p2p(path, on));
        assert_eq!(save(false), ClientSave::Saved);
        assert!(!settings::client::read_eos_p2p(&path));

        std::fs::write(&path, r#"{"plugins":5}"#).unwrap();
        assert_eq!(save(false), ClientSave::Saved);
        assert!(!settings::client::read_eos_p2p(&path));
        assert_eq!(
            std::fs::read_to_string(settings::client::backup_path(&path)).unwrap(),
            r#"{"plugins":5}"#
        );

        let newer = r#"{"schema_version":2,"plugins":[{"name":"genonline_eos","transport":true}]}"#;
        std::fs::write(&path, newer).unwrap();
        assert_eq!(save(false), ClientSave::Newer);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);

        // A save that fails after the check (here: the folder is a file) is reported.
        let blocked = dir.path().join("file");
        std::fs::write(&blocked, "").unwrap();
        let inside = blocked.join("client.json");
        assert_eq!(
            save_client_json(&inside, |path| settings::client::save_eos_p2p(path, true)),
            ClientSave::Failed
        );
    }

    /// The line under Options › Anti-cheat after a client.json save.
    #[test]
    fn the_anticheat_message_follows_the_client_json_save() {
        assert_eq!(
            client_save_message(ClientSave::Saved, Language::English),
            ""
        );
        assert_eq!(
            client_save_message(ClientSave::Newer, Language::English),
            "A newer game version manages these settings. Install the new launcher version to change them here."
        );
        assert_eq!(
            client_save_message(ClientSave::Failed, Language::English),
            "Couldn't save this setting. Check the launcher log for details."
        );
        assert_ne!(
            client_save_message(ClientSave::Failed, Language::German),
            client_save_message(ClientSave::Failed, Language::English)
        );
    }
}
