//! Applying a staged update (`ApplyStagedUpdateCoreAsync`), run by the elevated
//! helper, with every change journaled for rollback (`journal`).

use super::{
    AREA, UpdateError,
    journal::{self, FaultPlan, Recovery, Transaction, UpdateLock},
    plan::{self, PlannedFile},
};
use crate::{
    anticheat::{eac, restart},
    game::{detect, inventory},
    platform::{fsutil, log},
    settings::{
        config::UpdaterSettings,
        json::{ANTICHEAT_EASY, ANTICHEAT_GENERALS_ONLINE, GameSettingsFile},
    },
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

/// The documents root of a tracked setup must have this name (`ValidateTrackedSetupPaths`).
pub const DOCUMENTS_DATA_NAME: &str = "Command and Conquer Generals Zero Hour Data";

/// Runs the Easy Anti-Cheat setup as a plain process start (`UseShellExecute=false`), because the helper is already elevated.
pub trait EacInstaller: Send + Sync {
    /// Checks the Authenticode signature of `setup` through the handle that keeps it locked (`eac::open_locked`) until it has run.
    fn verify(&self, setup: &std::fs::File, path: &Path) -> Result<(), String>;
    fn install(&self, setup: &Path, product_id: &str, working_dir: &Path) -> io::Result<i32>;
}

pub struct SystemEacInstaller;

impl EacInstaller for SystemEacInstaller {
    fn verify(&self, setup: &std::fs::File, path: &Path) -> Result<(), String> {
        eac::verify_setup_signature(setup, path)
    }

    fn install(&self, setup: &Path, product_id: &str, working_dir: &Path) -> io::Result<i32> {
        let status = std::process::Command::new(setup)
            .arg("install")
            .arg(product_id)
            .current_dir(working_dir)
            .status()?;
        Ok(status.code().unwrap_or(-1))
    }
}

/// `--apply-update` (interactive: waits for the launcher, relaunches it, writes the restart
/// marker itself) or `--apply-initial-game-setup` (tracked: strict validation, exit code 3010
/// for a pending restart).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Interactive,
    Tracked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplyRequest {
    pub staging: PathBuf,
    pub target: PathBuf,
    pub documents: PathBuf,
    pub version: String,
    pub install_eac: bool,
    /// Installs the EOS plugin (`plugins/genonline_eos`) even when its folder is missing, and never implies `install_eac`.
    pub install_eos: bool,
    pub mode: Mode,
}

pub struct ApplyEnv<'a> {
    pub settings: &'a UpdaterSettings,
    pub eac: &'a dyn EacInstaller,
    pub game_running: &'a dyn Fn() -> bool,
    /// Launcher-managed Control Bar Pro files, removed first (`CleanupManagedInstallation`).
    pub control_bar_files: Vec<PathBuf>,
    /// Interactive mode records a required Windows restart here.
    pub restart_marker: Option<PathBuf>,
    pub faults: Option<Arc<FaultPlan>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApplyOutcome {
    pub restart_required: bool,
    pub files: usize,
    /// What the leftover-journal check before the update found.
    pub recovered: Recovery,
}

/// Why an apply stopped and what state the installation is in.
#[derive(Debug)]
pub struct ApplyFailure {
    pub error: UpdateError,
    /// Some change had started (otherwise the installation was never touched).
    pub changed: bool,
    /// The installation is exactly as before, which is false only when the rollback failed or a crash was simulated, and the journal is then kept for `journal::recover`.
    pub restored: bool,
}

impl ApplyFailure {
    fn untouched(error: UpdateError) -> Self {
        Self {
            error,
            changed: false,
            restored: true,
        }
    }

    fn after_change(error: UpdateError, restored: bool) -> Self {
        Self {
            error,
            changed: true,
            restored,
        }
    }
}

fn absolute(path: &Path) -> Result<PathBuf, UpdateError> {
    let full = std::path::absolute(path).map_err(UpdateError::Io)?;
    Ok(fsutil::normalize_lexical(&full))
}

fn invalid(message: &str) -> UpdateError {
    UpdateError::InvalidArguments(message.to_owned())
}

/// The version written to the marker: trimmed, at most 100 characters, no control characters
/// (the tracked-setup rule, applied to both modes).
pub(crate) fn checked_version(version: &str) -> Option<String> {
    let version = version.trim();
    if version.is_empty() || version.chars().count() > 100 || version.chars().any(char::is_control)
    {
        return None;
    }
    Some(version.to_owned())
}

/// `ValidateTrackedSetupPaths` minus the helper-location rule (checked by the helper itself).
fn validate_tracked(
    request: &ApplyRequest,
    target: &Path,
    documents: &Path,
) -> Result<(), UpdateError> {
    // The launcher resolves a linked folder before it asks, so the update never follows a link.
    if fsutil::has_reparse_ancestor(target).unwrap_or(true) {
        return Err(invalid("Select a local Zero Hour installation directory."));
    }
    detect::validate_setup_directory(&target.to_string_lossy())
        .map_err(|_| invalid("Select a local Zero Hour installation directory."))?;
    let staging = request.staging.to_string_lossy();
    let documents_name = documents
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !detect::is_local_absolute_directory(&staging)
        || !documents.is_absolute()
        || documents_name != DOCUMENTS_DATA_NAME
        || fsutil::is_within_or_equal(documents, target)
            && fsutil::is_within_or_equal(target, documents)
    {
        return Err(invalid("The tracked setup roots are invalid."));
    }
    if fsutil::has_reparse_ancestor(&request.staging).unwrap_or(true) {
        return Err(invalid(
            "Game setup staging must not pass through file-system links.",
        ));
    }
    Ok(())
}

/// `EnsureInitialAntiCheatSetting`: the new `settings.json` bytes, or `None` to leave it.
pub fn anticheat_settings(documents: &Path, install_eac: bool) -> Option<(PathBuf, Vec<u8>)> {
    let path = documents.join("GeneralsOnlineData").join("settings.json");
    let exists = path.is_file();
    let mut settings = if exists {
        // A file that cannot be read or parsed is left alone.
        let text = fs::read(&path).ok()?;
        GameSettingsFile::parse(&String::from_utf8_lossy(&text)).ok()?
    } else {
        GameSettingsFile::default()
    };
    if exists && !install_eac && !settings.plugins.anticheat.trim().is_empty() {
        return None;
    }
    settings.plugins.anticheat = if install_eac {
        ANTICHEAT_EASY
    } else {
        ANTICHEAT_GENERALS_ONLINE
    }
    .to_owned();
    Some((path, settings.to_pretty_json().into_bytes()))
}

/// `settings.json` below `documents` chooses Easy Anti-Cheat. A missing or unreadable file does not.
fn easy_anticheat_chosen(documents: &Path) -> bool {
    let path = documents.join("GeneralsOnlineData").join("settings.json");
    matches!(GameSettingsFile::try_load(&path), Ok(Some(settings)) if settings.is_easy_anticheat())
}

pub fn apply_staged(
    request: &ApplyRequest,
    env: &ApplyEnv<'_>,
) -> Result<ApplyOutcome, ApplyFailure> {
    apply_staged_with(request, env, false)
}

/// Like [`apply_staged`], but a repair (audit M8) sets aside a leftover unusable journal instead of stopping, and a usable journal is still recovered first.
pub fn apply_staged_with(
    request: &ApplyRequest,
    env: &ApplyEnv<'_>,
    set_aside_unusable_journal: bool,
) -> Result<ApplyOutcome, ApplyFailure> {
    log::info(AREA, "Applying staged update");
    let target = absolute(&request.target).map_err(ApplyFailure::untouched)?;
    let documents = absolute(&request.documents).map_err(ApplyFailure::untouched)?;
    let payload = absolute(&request.staging)
        .map_err(ApplyFailure::untouched)?
        .join("payload");
    let version = checked_version(&request.version)
        .ok_or_else(|| ApplyFailure::untouched(invalid("The update version is invalid.")))?;
    if !payload.is_dir() {
        return Err(ApplyFailure::untouched(invalid(
            "The staged update is incomplete",
        )));
    }
    if request.mode == Mode::Tracked {
        validate_tracked(request, &target, &documents).map_err(ApplyFailure::untouched)?;
    }
    if !target.is_dir() {
        return Err(ApplyFailure::untouched(invalid(
            "The game directory does not exist.",
        )));
    }
    if (env.game_running)() {
        return Err(ApplyFailure::untouched(UpdateError::GameRunning));
    }
    let _lock = UpdateLock::acquire(&target).map_err(ApplyFailure::untouched)?;
    // A helper that was killed earlier left its journal: restore first.
    let recovered = match journal::recover(&target, &documents, None) {
        Err(UpdateError::JournalUnusable(detail)) if set_aside_unusable_journal => {
            log::warning(
                AREA,
                &format!("The update journal cannot be used ({detail}); the repair sets it aside"),
            );
            journal::set_aside(&target)
                .map_err(|error| ApplyFailure::untouched(UpdateError::from(error)))?;
            Recovery::Nothing
        }
        other => other.map_err(|error| ApplyFailure::after_change(error, false))?,
    };
    // Play starts the Easy Anti-Cheat launcher whenever settings.json chooses it, so an update or
    // repair keeps those files even when the plugin folder is gone.
    let keep_eac_files = request.install_eac || easy_anticheat_chosen(&documents);
    let planned = plan::plan_files_with_eos(
        &payload,
        &target,
        &documents,
        env.settings,
        keep_eac_files,
        request.install_eos,
    )
    .map_err(ApplyFailure::untouched)?;
    let eac_setup = if request.install_eac {
        let setup = fsutil::resolve_below(
            &payload,
            &env.settings.easy_anticheat.installer_archive_path,
        )
        .map_err(|e| ApplyFailure::untouched(UpdateError::UnsafePath(e.to_string())))?;
        if !setup.is_file() {
            return Err(ApplyFailure::untouched(UpdateError::AntiCheat(
                "The update does not contain the Easy Anti-Cheat installer".into(),
            )));
        }
        // The setup is locked (read sharing only) and verified before anything changes.
        // The lock is held until the setup has run, so nobody can swap the verified bytes in between.
        let locked = eac::open_locked(&setup).map_err(|e| {
            ApplyFailure::untouched(UpdateError::AntiCheat(format!(
                "The Easy Anti-Cheat setup could not be opened: {e}"
            )))
        })?;
        // No junction on the way from the payload to the setup (checked after the lock: a
        // junction could otherwise be swapped for one pointing at other bytes).
        if !eac::plain_below(&payload, &setup) {
            return Err(ApplyFailure::untouched(UpdateError::AntiCheat(
                eac::SETUP_NOT_VERIFIED.to_owned(),
            )));
        }
        env.eac
            .verify(&locked, &setup)
            .map_err(|message| ApplyFailure::untouched(UpdateError::AntiCheat(message)))?;
        Some((setup, locked))
    } else {
        None
    };
    let previous = inventory::load(&target);

    let mut transaction = Transaction::begin(&target, &documents, env.faults.clone())
        .map_err(|e| ApplyFailure::untouched(UpdateError::from(e)))?;
    let body = run(
        &mut transaction,
        Inputs {
            request,
            env,
            target: &target,
            documents: &documents,
            payload: &payload,
            version: &version,
            planned: &planned,
            previous: previous.as_ref(),
            eac_setup: eac_setup.as_ref().map(|(setup, _locked)| setup.as_path()),
        },
    );
    match body {
        Ok(restart_required) => {
            if let Err(error) = transaction.finish() {
                // The update stands, and the next recovery deletes the leftover backups.
                log::warning(
                    AREA,
                    &format!("Could not remove the update backups: {error}"),
                );
            }
            log::info(
                AREA,
                &format!(
                    "Installed release {version}; {} managed files",
                    planned.len()
                ),
            );
            Ok(ApplyOutcome {
                restart_required,
                files: planned.len(),
                recovered,
            })
        }
        Err(error) => {
            if env.faults.as_ref().is_some_and(|f| f.crashed()) {
                // Simulated kill: nothing else runs.
                return Err(ApplyFailure::after_change(error, false));
            }
            log::warning(
                AREA,
                &format!("Staged update failed, rolling back: {error}"),
            );
            match transaction.rollback() {
                Ok(()) => {
                    log::info(AREA, "The previous installation was restored");
                    Err(ApplyFailure::after_change(error, true))
                }
                Err(rollback) => {
                    log::error(
                        AREA,
                        "Rollback failed; it is retried at the next start",
                        &rollback,
                    );
                    Err(ApplyFailure::after_change(error, false))
                }
            }
        }
    }
}

struct Inputs<'a> {
    request: &'a ApplyRequest,
    env: &'a ApplyEnv<'a>,
    target: &'a Path,
    documents: &'a Path,
    payload: &'a Path,
    version: &'a str,
    planned: &'a [PlannedFile],
    previous: Option<&'a inventory::GameContentInventory>,
    eac_setup: Option<&'a Path>,
}

/// Steps 5 to 11. Returns whether Windows must restart for Easy Anti-Cheat.
fn run(tx: &mut Transaction, inputs: Inputs<'_>) -> Result<bool, UpdateError> {
    let Inputs {
        request,
        env,
        target,
        documents,
        payload,
        version,
        planned,
        previous,
        eac_setup,
    } = inputs;
    let settings = env.settings;

    for file in &env.control_bar_files {
        if fsutil::is_strictly_within(target, file)
            && fsutil::ensure_no_reparse_below(target, file).is_ok()
            && file.is_file()
        {
            tx.move_away(file)?;
        }
    }

    for rule in &settings.delete_before_update {
        let root = plan::configured_root(&rule.root, target, documents);
        let path = fsutil::resolve_below(root, &inventory::normalize_path(&rule.path))
            .map_err(|e| UpdateError::UnsafePath(format!("{}: {e}", rule.path)))?;
        fsutil::ensure_no_reparse_below(root, &path)
            .map_err(|e| UpdateError::UnsafePath(format!("{}: {e}", rule.path)))?;
        let metadata = fs::symlink_metadata(&path).ok();
        let is_dir = metadata.as_ref().is_some_and(fs::Metadata::is_dir);
        if (rule.recursive && is_dir) || metadata.is_some_and(|m| m.is_file()) {
            tx.move_away(&path)?;
        }
    }

    if let Some(previous) = previous {
        let current: Vec<_> = planned.iter().map(|p| p.entry.clone()).collect();
        for file in inventory::obsolete_entries(previous, &current) {
            let Some(root) = inventory::root_dir(&file, target, documents) else {
                continue;
            };
            let Some(path) = inventory::try_resolve_relative_path(root, &file.path) else {
                continue;
            };
            if path.is_file() {
                tx.move_away(&path)?;
            }
            let preserve_maps = file.root.eq_ignore_ascii_case(inventory::DOCUMENTS_ROOT);
            let maps = root.join("Maps");
            let mut directory = path.parent().map(Path::to_path_buf);
            while let Some(dir) = directory {
                let at_root = fsutil::is_within_or_equal(&dir, root);
                let at_maps = preserve_maps
                    && fsutil::is_within_or_equal(&dir, &maps)
                    && fsutil::is_within_or_equal(&maps, &dir);
                if at_root || at_maps || !dir.is_dir() || !tx.remove_empty_dir(&dir)? {
                    break;
                }
                directory = dir.parent().map(Path::to_path_buf);
            }
        }
    }

    for file in planned {
        tx.place_file(&file.source, &file.destination)?;
    }

    // Easy Anti-Cheat cannot be rolled back, so it runs after the files are in place.
    let mut restart_required = false;
    if let Some(setup) = eac_setup {
        let exit_code = env
            .eac
            .install(setup, &settings.easy_anticheat.product_id, payload)
            .map_err(|e| {
                UpdateError::AntiCheat(format!("Easy Anti-Cheat setup could not be started: {e}"))
            })?;
        if eac::requires_restart(exit_code) {
            restart_required = true;
            if request.mode == Mode::Interactive
                && let Some(marker) = &env.restart_marker
                && let Err(error) = restart::mark_required(
                    marker,
                    eac::COMPONENT,
                    chrono::Utc::now(),
                    restart::uptime_millis(),
                )
            {
                log::error("Restart", "Could not write the restart marker", &error);
            }
        } else if exit_code != 0 {
            return Err(UpdateError::AntiCheat(format!(
                "Easy Anti-Cheat setup failed with exit code {exit_code}"
            )));
        }
    }

    if let Some((path, bytes)) = anticheat_settings(documents, request.install_eac) {
        tx.place_bytes(&bytes, &path)?;
    }

    // The version marker is written last, then the commit record.
    let entries = planned.iter().map(|p| p.entry.clone());
    tx.place_bytes(
        inventory::to_json(entries).as_bytes(),
        &inventory::inventory_path(target),
    )?;
    tx.place_bytes(
        version.as_bytes(),
        &target.join(&settings.installed_version_file),
    )?;
    tx.mark_committed()?;
    Ok(restart_required)
}

#[cfg(test)]
mod tests {
    use super::checked_version;

    #[test]
    fn a_version_is_trimmed_non_empty_short_and_without_control_characters() {
        assert_eq!(checked_version("  2026.1.2 ").as_deref(), Some("2026.1.2"));
        assert!(checked_version("   ").is_none());
        assert!(checked_version(&"1".repeat(100)).is_some());
        assert!(checked_version(&"1".repeat(101)).is_none());
        assert!(checked_version("1.\n2").is_none());
    }
}
