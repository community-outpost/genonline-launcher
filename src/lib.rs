//! Generals Online launcher: Rust port of the WPF launcher (see `docs/PORTING_SPEC.md` and
//! `docs/PORT_STATUS.md`). This crate holds everything that is not UI; `main.rs` wires it to
//! the Slint `App` component.

pub mod anticheat;
pub mod api;
pub mod app_state;
pub mod config;
pub mod detect;
pub mod display;
pub mod eac;
pub mod fsutil;
pub mod log;
pub mod main_page;
pub mod paths;
pub mod process;
pub mod registry;
pub mod restart;
pub mod settings;
pub mod text;
pub mod version;

pub use app_state::{Language, Session, Stage, Validation};
