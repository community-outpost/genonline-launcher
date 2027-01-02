//! Static UI copy lives in the Slint files, so this module only holds text that depends on runtime values or errors.

mod compat;
mod diagnostics;
mod errors;
mod folder;
mod home_status;
mod home_view;
pub mod i18n;
mod install;
mod labels;
mod launcher_banner;
pub mod licenses;
pub mod options_text;
mod repair;
mod runtime;
mod steam_download;
#[cfg(test)]
mod test_support;

pub use compat::{CompatRepairError, all_users_compat_detail, compat_repair_error_text};
pub use diagnostics::{
    DiagText, eac_action, eac_done_text, eac_error_text, eac_needs_client_text, eac_row,
    network_row,
};
pub use errors::{
    delivery_error_text, helper_failure_text, launch_error_text, repair_unavailable_text,
    update_error_text, update_unverified_text,
};
pub use folder::{
    client_folder_error_text, client_folder_title, folder_source, locate_title,
    no_detected_folder_text, save_failed_text, validation_text,
};
pub use home_status::{Anticheat, HomeError, HomeFacts, LaunchFix, StatusValue, anticheat_health};
pub use home_view::{
    HomeAction, HomeLink, HomeView, Starting, checking_before_play_view, checking_mods_view,
    client_update_view, home_view, installable_view, installed_client_view, installing_view,
    locate_generals_view, newer_launcher_view, not_available_view, not_installed_view,
};
pub use install::{
    changed_archives_line, common_fixes_note, finished_chips, finished_lead, finished_notes,
    install_detail, install_failure, install_next_action, install_status, ready_line,
};
pub use labels::{
    format_count, format_mb, home_note, patch_pill, play_button_label, play_label,
    play_offline_label, readable_release, release_label, restart_notice, running_label,
    storage_note, test_release_label,
};
pub use launcher_banner::{LauncherBanner, launcher_banner};
pub use repair::{RepairPlan, repair_confirm_text};
pub use runtime::{
    RuntimeRow, runtime_action, runtime_error_text, runtime_failure_text, runtime_not_ready_text,
    runtime_result_line, runtime_row, runtime_unavailable_text,
};
pub use steam_download::{steam_failure_text, steam_status};
