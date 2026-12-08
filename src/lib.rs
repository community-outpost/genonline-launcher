//! Generals Online launcher. `main.rs` wires
//! the modules together.

pub mod anticheat;
pub mod content;
pub mod delivery;
pub mod diagnostics;
pub mod game;
pub mod inicheck;
pub mod launcher;
pub mod online;
pub mod platform;
pub mod settings;
#[cfg(test)]
mod testutil;
pub mod text;
/// The UI generated from `ui/app.slint` is shared by the app, the integration tests and the examples, but unit tests omit it because none draws the UI.
#[cfg(not(test))]
pub mod ui {
    slint::include_modules!();
}
pub mod updater;

pub use launcher::app_state::{Session, Stage, Validation};
pub use text::i18n::Language;
