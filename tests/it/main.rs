//! All fast integration tests build into one test binary, so the crate links once instead of once
//! per file. The slow tests are in `tests/slow`.

mod about_licenses;
mod common;
mod delivery;
mod dll_search;
mod eos_p2p_options;
mod exemeta;
mod focus_ring;
mod game_files_options;
mod game_running_options;
mod home_chrome;
mod i18n_catalog;
mod inicheck_retail;
mod inicheck_synthetic;
mod installer_chrome;
mod options_controls;
mod packs;
mod publish;
mod replay_downloads;
mod retail_media;
