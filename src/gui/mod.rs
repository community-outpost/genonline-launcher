//! The Slint glue of the launcher window, outside the library so it can use the bin's state.

mod anticheat;
pub mod cli;
pub mod client_update;
pub mod compat;
#[cfg(windows)]
pub mod drop_target;
mod folders;
pub mod home;
pub mod launcher;
pub mod library_ui;
pub mod options_ui;
mod play;
pub mod poll;
pub mod prefs_ui;
mod radar_art;
pub mod renderer;
mod runtime;
pub mod selfupdate_ui;
pub mod setup;
pub mod shared;
pub mod start_request;
pub mod tasks;
pub mod update;
pub mod window_ui;
pub mod workbench_ui;
