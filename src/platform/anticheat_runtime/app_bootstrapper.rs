//! Easy Anti-Cheat as the `start_protected_game.app` bootstrapper beside the client: it reads the
//! settings file that `-anticheat_settings` names from `EasyAntiCheat/` and needs no service.

use crate::{
    game::detect::Game,
    platform::anticheat_runtime::{AntiCheatRuntime, ProtectedStart},
};
use std::path::Path;

const BOOTSTRAPPER: &str = "start_protected_game.app/Contents/MacOS/start_protected_game";

pub struct AppBootstrapperAntiCheatRuntime;

impl AntiCheatRuntime for AppBootstrapperAntiCheatRuntime {
    fn protected_start(&self, game: Game) -> Option<ProtectedStart> {
        Some(ProtectedStart {
            program: Path::new(BOOTSTRAPPER).to_path_buf(),
            args: vec![format!("-anticheat_settings=Settings_{}.json", game.version_name()).into()],
        })
    }

    fn needs_service(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsString, path::PathBuf};

    #[test]
    fn the_app_bootstrapper_starts_the_game_with_its_settings_and_needs_no_service() {
        let start = AppBootstrapperAntiCheatRuntime
            .protected_start(Game::ZeroHour)
            .unwrap();
        assert_eq!(
            start.program,
            PathBuf::from("start_protected_game.app/Contents/MacOS/start_protected_game")
        );
        assert_eq!(
            start.args,
            vec![OsString::from(
                "-anticheat_settings=Settings_genonline_zerohour.json"
            )]
        );
        assert!(!AppBootstrapperAntiCheatRuntime.needs_service());
    }
}
