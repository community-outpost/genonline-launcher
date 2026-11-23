//! Generals Online launcher (see `docs/PORTING_SPEC.md` and `docs/PORT_STATUS.md`). This crate
//! holds everything that is not UI; `main.rs` wires it to the Slint `App` component.

pub mod acl;
pub mod anticheat;
pub mod api;
pub mod app_state;
pub mod config;
pub mod controlbar;
pub mod datapacks;
pub mod delivery;
pub mod detect;
pub mod diagnostics;
pub mod display;
pub mod dll_search;
pub mod eac;
pub mod exemeta;
pub mod fsutil;
pub mod i18n;
pub mod inicheck;
pub mod install;
pub mod integrity;
pub mod inventory;
pub mod jobpipe;
pub mod layout;
pub mod legacy;
pub mod licenses;
pub mod log;
pub mod main_page;
pub mod mapcache;
pub mod options_text;
pub mod patch;
pub mod patch_watch;
pub mod paths;
pub mod process;
pub mod profiles;
pub mod publish;
pub mod registry;
pub mod restart;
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
pub mod unelevated;
pub mod uninstall;
pub mod updater;
pub mod vcruntime;
pub mod version;
pub mod versions;

pub use app_state::{Session, Stage, Validation};
pub use i18n::Language;
