//! Easy Anti-Cheat as a system service: `genonline_<game>_protected.exe` beside the client starts
//! the game once the service is installed.

use crate::{
    game::detect::Game,
    platform::anticheat_runtime::{AntiCheatRuntime, ProtectedStart},
};

pub struct ServiceAntiCheatRuntime;

impl AntiCheatRuntime for ServiceAntiCheatRuntime {
    fn protected_start(&self, game: Game) -> Option<ProtectedStart> {
        Some(ProtectedStart {
            program: game.protected_exe().into(),
            args: Vec::new(),
        })
    }

    fn needs_service(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_protected_exe_starts_the_game_once_the_service_is_installed() {
        let start = ServiceAntiCheatRuntime
            .protected_start(Game::ZeroHour)
            .unwrap();
        assert_eq!(
            start.program,
            std::path::PathBuf::from("genonline_zerohour_protected.exe")
        );
        assert!(start.args.is_empty());
        assert!(ServiceAntiCheatRuntime.needs_service());
    }
}
