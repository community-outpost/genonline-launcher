//! Generals Online launcher (see `docs/PORTING_SPEC.md` and `docs/PORT_STATUS.md`). This crate
//! holds the generated UI (`ui`) and everything else; `main.rs` wires the two together.

pub mod acl;
pub mod adopt;
pub mod anticheat;
pub mod api;
pub mod app_state;
pub mod client_folder;
pub mod compat_flags;
pub mod components;
pub mod config;
pub mod controlbar;
pub mod crash_report;
pub mod datapacks;
pub mod delivery;
pub mod detect;
pub mod diagnostics;
pub mod display;
pub mod dll_search;
pub mod eac;
pub mod eaclog;
pub mod exemeta;
pub mod fsutil;
pub mod i18n;
pub mod imports;
pub mod inicheck;
pub mod install;
pub mod integrity;
pub mod inventory;
pub mod jobpipe;
pub mod junction;
pub mod layout;
pub mod legacy;
pub mod library;
pub mod licenses;
pub mod log;
pub mod main_page;
pub mod mapcache;
pub mod maps;
pub mod options_text;
pub mod patch;
pub mod patch_pack;
pub mod patch_watch;
pub mod paths;
pub mod process;
pub mod profiles;
pub mod publish;
pub mod registry;
pub mod replays;
pub mod restart;
pub mod resume;
pub mod retail_media;
pub mod role;
pub mod selfupdate;
pub mod settings;
pub mod shell;
pub mod shortcut;
pub mod single_instance;
#[cfg(test)]
mod testutil;
pub mod text;
pub mod tls;
/// The launcher UI generated from `ui/app.slint`. It lives here so the app, the integration tests
/// and the examples share one compiled copy. The library's own unit tests leave it out, since
/// none of them draws the UI.
#[cfg(not(test))]
pub mod ui {
    slint::include_modules!();
}
pub mod unelevated;
pub mod uninstall;
pub mod updater;
pub mod vcruntime;
pub mod version;
pub mod versions;

pub use app_state::{Session, Stage, Validation};
pub use i18n::Language;
