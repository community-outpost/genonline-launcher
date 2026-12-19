//! The Steam download dialog of the Games step, offered where the platform profile names a
//! SteamCMD (`Profile::STEAM_CMD`): SteamCMD downloads both games, and the cards take them.

use super::{
    home::refresh,
    shared::{Shared, State},
};
use genonline_launcher::{
    game::steam_download::{
        self, Answers, Failure, RunEnd, STORE_PAGE, SteamCmdRun, download_archive, install_tool,
        tool_program,
    },
    launcher::app_state::{SteamDownload, SteamFailure, SteamStep},
    platform::{
        binary_translation::{BinaryTranslation, TranslationInstall},
        log,
        profile::{self, Profile},
        shell,
        steam_cmd::SteamCmd,
    },
    text,
    ui::*,
    updater::Cancel,
};
use slint::ComponentHandle;
use std::{fs, path::PathBuf};

const AREA: &str = "Steam";

/// The dialog's download and what reaches its SteamCMD. A closed dialog keeps it, so the account
/// typed in is there when the dialog opens again.
pub(crate) struct SteamSession {
    download: SteamDownload,
    open: bool,
    answers: Answers,
    /// The Cancel of the running step; every start gets a new one.
    cancel: Cancel,
    program: Option<PathBuf>,
}

fn steam_cmd() -> Option<SteamCmd> {
    profile::Active::STEAM_CMD
}

pub(super) fn apply_steam(ui: &App, shared: &Shared) {
    ui.set_steam_offered(steam_cmd().is_some());
    ui.set_steam(steam_view(shared));
}

fn steam_view(shared: &Shared) -> SteamView {
    let Some(steam) = shared.steam.as_ref().filter(|steam| steam.open) else {
        return SteamView::default();
    };
    let language = shared.session.language;
    let translation = profile::Active::binary_translation().name();
    let download = &steam.download;
    let (status, detail) =
        text::steam_status(&download.step, &download.account, translation, language);
    let error = match &download.step {
        SteamStep::Failed(failure) => text::steam_failure_text(failure, translation, language),
        _ => String::new(),
    };
    SteamView {
        open: true,
        input: input_of(&download.step).into(),
        status: status.into(),
        detail: detail.into(),
        fraction: fraction_of(&download.step),
        running: download.is_running(),
        translation: download.step == SteamStep::TranslationNeeded,
        installed: download.step == SteamStep::Installed,
        not_owned: download.step == SteamStep::Failed(SteamFailure::Steam(Failure::NotOwned)),
        error: error.into(),
        account: download.account.clone().into(),
        folder: download.folder.to_string_lossy().into_owned().into(),
    }
}

/// The field the dialog shows: the account name, the password, the Steam Guard code or none.
fn input_of(step: &SteamStep) -> &'static str {
    match step {
        SteamStep::Account => "account",
        SteamStep::PasswordAsked => "password",
        SteamStep::GuardCodeAsked => "code",
        _ => "",
    }
}

/// The progress bar's value, and -1 hides it.
fn fraction_of(step: &SteamStep) -> f32 {
    match step {
        SteamStep::Working(progress) => progress.fraction().unwrap_or(-1.0),
        _ => -1.0,
    }
}

pub(crate) fn wire_steam(ui: &App, state: &State) {
    wire_dialog(ui, state);
    wire_download(ui, state);
}

fn wire_dialog(ui: &App, state: &State) {
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_steam_open(move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        open_dialog(&mut s);
        refresh(&ui, &s);
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_steam_close(move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        if let Some(steam) = s
            .steam
            .as_mut()
            .filter(|steam| !steam.download.is_running())
        {
            steam.open = false;
        }
        refresh(&ui, &s);
    });

    ui.on_steam_open_store(|| {
        if let Err(error) = shell::open_url(STORE_PAGE) {
            log::error(AREA, "The Steam store did not open", &error);
        }
    });
}

fn wire_download(ui: &App, state: &State) {
    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_steam_start(move |account| {
        let Some(ui) = weak.upgrade() else { return };
        if start_download(&ui, &shared, &account) {
            spawn_tool(&ui, &shared);
        }
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_steam_answer(move |answer| {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        if let Some(steam) = s.steam.as_mut() {
            send_answer(steam, &answer);
        }
        refresh(&ui, &s);
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_steam_install_translation(move || {
        if let Some(ui) = weak.upgrade() {
            spawn_translation(&ui, &shared);
        }
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_steam_cancel(move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        if let Some(steam) = s.steam.as_mut() {
            log::info(AREA, "Cancel requested");
            steam.cancel.cancel();
            steam.download.cancelled();
        }
        refresh(&ui, &s);
    });

    let (weak, shared) = (ui.as_weak(), state.clone());
    ui.on_steam_retry(move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        if let Some(steam) = s.steam.as_mut() {
            steam.download.retry();
        }
        refresh(&ui, &s);
    });
}

/// Opens the dialog on the account name, or on the download that still runs.
fn open_dialog(s: &mut Shared) {
    if steam_cmd().is_none() {
        return;
    }
    let folder = s.paths.steam_download_dir();
    let steam = s.steam.get_or_insert_with(|| SteamSession {
        download: SteamDownload::new(folder),
        open: false,
        answers: Answers::default(),
        cancel: Cancel::new(),
        program: None,
    });
    steam.download.retry();
    steam.open = true;
}

fn start_download(ui: &App, state: &State, account: &str) -> bool {
    let mut s = state.borrow_mut();
    let Some(steam) = s.steam.as_mut() else {
        return false;
    };
    if !steam.download.start(account) {
        return false;
    }
    steam.cancel = Cancel::new();
    log::info(AREA, "Download from Steam started");
    refresh(ui, &s);
    true
}

fn send_answer(steam: &mut SteamSession, answer: &str) {
    if !steam.download.awaits_answer() {
        return;
    }
    match steam.answers.send(answer) {
        Ok(()) => steam.download.answered(),
        Err(error) => log::error(AREA, "The answer did not reach SteamCMD", &error),
    }
}

/// Gets SteamCMD into its folder once, then starts it, or asks for the translation it needs.
fn spawn_tool(ui: &App, state: &State) {
    let Some(tool) = steam_cmd() else { return };
    let (folder, cancel, runtime) = {
        let s = state.borrow();
        let Some(steam) = s.steam.as_ref() else {
            return;
        };
        (
            s.paths.steamcmd_dir(),
            steam.cancel.clone(),
            s.runtime.clone(),
        )
    };
    let task = runtime.spawn_blocking(move || {
        let program = tool_program(&folder, &tool);
        if program.is_file() {
            return Ok(program);
        }
        log::info(AREA, "Downloading SteamCMD");
        let archive = download_archive(&tool)?;
        install_tool(
            &folder,
            &tool,
            &archive,
            &profile::Active::execute_permission(),
        )
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = task.await;
        if cancel.is_cancelled() {
            return;
        }
        let Some(ui) = weak.upgrade() else { return };
        let program = match outcome.map_err(|error| error.to_string()) {
            Ok(Ok(program)) => program,
            Ok(Err(error)) => return fail(&ui, &shared, SteamFailure::SteamCmd(error.to_string())),
            Err(error) => return fail(&ui, &shared, SteamFailure::SteamCmd(error)),
        };
        if took_program(&ui, &shared, program) {
            spawn_run(&ui, &shared);
        }
    });
}

/// Keeps the program found. `false` when it waits for the translation first.
fn took_program(ui: &App, state: &State, program: PathBuf) -> bool {
    let needs_translation = profile::Active::binary_translation().needs_install(&program);
    let mut s = state.borrow_mut();
    let Some(steam) = s.steam.as_mut() else {
        return false;
    };
    steam.program = Some(program);
    if !needs_translation {
        return true;
    }
    steam.download.step = SteamStep::TranslationNeeded;
    refresh(ui, &s);
    false
}

fn fail(ui: &App, state: &State, failure: SteamFailure) {
    log::warning(AREA, &format!("{failure:?}"));
    let mut s = state.borrow_mut();
    if let Some(steam) = s.steam.as_mut() {
        steam.download.fail(failure);
    }
    refresh(ui, &s);
}

fn spawn_translation(ui: &App, state: &State) {
    let (cancel, runtime) = {
        let mut s = state.borrow_mut();
        let runtime = s.runtime.clone();
        let Some(steam) = s.steam.as_mut() else {
            return;
        };
        if steam.download.step != SteamStep::TranslationNeeded {
            return;
        }
        steam.download.step = SteamStep::InstallingTranslation;
        steam.cancel = Cancel::new();
        let cancel = steam.cancel.clone();
        refresh(ui, &s);
        (cancel, runtime)
    };
    log::info(
        AREA,
        &format!(
            "Installing {}",
            profile::Active::binary_translation().name()
        ),
    );
    let task = runtime.spawn_blocking(|| profile::Active::binary_translation().install());
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let outcome = task.await;
        if cancel.is_cancelled() {
            return;
        }
        let Some(ui) = weak.upgrade() else { return };
        match outcome.map_err(|error| error.to_string()) {
            Ok(TranslationInstall::Installed) => spawn_run(&ui, &shared),
            Ok(TranslationInstall::Cancelled) => translation_declined(&ui, &shared),
            Ok(TranslationInstall::Failed(error)) | Err(error) => {
                fail(&ui, &shared, SteamFailure::Translation(error))
            }
        }
    });
}

fn translation_declined(ui: &App, state: &State) {
    let mut s = state.borrow_mut();
    if let Some(steam) = s.steam.as_mut() {
        steam.download.step = SteamStep::TranslationNeeded;
    }
    refresh(ui, &s);
}

/// Runs SteamCMD and follows it. The signals and the end come in order on one task, so a late
/// progress line never covers the end.
fn spawn_run(ui: &App, state: &State) {
    let Some((run, answers, cancel, runtime)) = launch(ui, state) else {
        return;
    };
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let task = runtime.spawn_blocking(move || {
        let (program, folder, account) = run;
        if let Err(error) = fs::create_dir_all(&folder) {
            return RunEnd::NotStarted(error);
        }
        let run = SteamCmdRun {
            program: &program,
            install_dir: &folder,
            account: &account,
        };
        steam_download::run(&run, &answers, &cancel, &mut |signal| {
            let _ = sender.send(signal.clone());
        })
    });
    let (weak, shared) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        while let Some(signal) = receiver.recv().await {
            let Some(ui) = weak.upgrade() else { return };
            let mut s = shared.borrow_mut();
            if let Some(steam) = s.steam.as_mut() {
                steam.download.apply(&signal);
            }
            refresh(&ui, &s);
        }
        let end = task
            .await
            .unwrap_or_else(|error| RunEnd::NotStarted(error.into()));
        let Some(ui) = weak.upgrade() else { return };
        let mut s = shared.borrow_mut();
        finish_run(&mut s, end);
        refresh(&ui, &s);
    });
}

type Launch = (
    (PathBuf, PathBuf, String),
    Answers,
    Cancel,
    tokio::runtime::Handle,
);

/// What SteamCMD runs with: its program, the folder, the account, and the dialog's answers.
fn launch(ui: &App, state: &State) -> Option<Launch> {
    let mut s = state.borrow_mut();
    let runtime = s.runtime.clone();
    let steam = s.steam.as_mut()?;
    let program = steam.program.clone()?;
    steam.download.launched();
    steam.cancel = Cancel::new();
    let run = (
        program,
        steam.download.folder.clone(),
        steam.download.account.clone(),
    );
    let launch = (run, steam.answers.clone(), steam.cancel.clone(), runtime);
    refresh(ui, &s);
    Some(launch)
}

fn finish_run(s: &mut Shared, end: RunEnd) {
    let Some(steam) = s.steam.as_mut() else {
        return;
    };
    log::info(AREA, &format!("SteamCMD ended: {end:?}"));
    if let RunEnd::NotStarted(error) = &end
        && profile::Active::binary_translation().is_foreign_program_error(error)
    {
        steam.download.step = SteamStep::TranslationNeeded;
        return;
    }
    if !steam.download.finish(end) {
        return;
    }
    let folder = steam.download.folder.clone();
    let language = s.session.language;
    let Err(problem) = s.session.use_steam_download(&folder) else {
        return;
    };
    let message = text::validation_text(problem, language).to_owned();
    if let Some(steam) = s.steam.as_mut() {
        steam.download.fail(SteamFailure::SteamCmd(message));
    }
}
