//! No Easy Anti-Cheat on this system: Play always starts the client itself, and the built-in
//! anti-cheat is the only one.

use super::{AntiCheatRuntime, ProtectedStart};
use crate::game::detect::Game;

pub struct NullAntiCheatRuntime;

impl AntiCheatRuntime for NullAntiCheatRuntime {
    fn protected_start(&self, _game: Game) -> Option<ProtectedStart> {
        None
    }

    fn needs_service(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_without_easy_anticheat_has_no_protected_start_and_no_service() {
        assert_eq!(NullAntiCheatRuntime.protected_start(Game::ZeroHour), None);
        assert!(!NullAntiCheatRuntime.needs_service());
    }
}
