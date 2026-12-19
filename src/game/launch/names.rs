//! Names of the game, its bootstrappers and the retail executables.

use crate::game::detect::Game;

/// A running process whose name looks like the game (name without `.exe`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameProcess {
    pub name: String,
    pub pid: u32,
}

/// The old Zero Hour clients that the legacy player starts (`GeneralsOnlineZH_60`), and their stub.
const LEGACY_CLIENT: &str = "generalsonlinezh";
/// The legacy player (`game::legacy_player`), which starts an old client as a bootstrapper starts
/// the game.
const LEGACY_PLAYER: &str = "legacy_player";
/// The TheSuperHackers builds of Zero Hour and Generals (`game::retail_player`).
const TSH_ZERO_HOUR: &str = "generalszh";
const TSH_GENERALS: &str = "generalsv";

/// Starts with `genonline_` or equals the bootstrapper name, case-insensitively, or is an old
/// client or the legacy player. The launcher itself, `genonline_launcher`, is not a game.
pub fn is_game_process_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    (lower.starts_with("genonline_") && lower != "genonline_launcher")
        || lower == "eac_launch_genonline"
        || lower.starts_with(LEGACY_CLIENT)
        || lower == LEGACY_PLAYER
        || lower == TSH_ZERO_HOUR
        || lower == TSH_GENERALS
}

/// The game a Generals Online process belongs to, by its name. `None` for a name either game
/// runs, such as the shared Easy Anti-Cheat bootstrapper `eac_launch_genonline`.
pub fn process_game(name: &str) -> Option<Game> {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("genonline_generals") || lower == TSH_GENERALS {
        Some(Game::Generals)
    } else if lower.starts_with("genonline_zerohour")
        || lower.starts_with(LEGACY_CLIENT)
        || lower == LEGACY_PLAYER
        || lower == TSH_ZERO_HOUR
    {
        // Every legacy build is a Zero Hour client.
        Some(Game::ZeroHour)
    } else {
        None
    }
}

/// Whether `name` is a Generals Online process of `game` ([`is_game_process_name`]). A name either
/// game runs counts for both.
pub fn is_process_of(name: &str, game: Game) -> bool {
    is_game_process_name(name) && process_game(name).is_none_or(|of| of == game)
}

/// The Easy Anti-Cheat bootstrappers and the legacy player: they start the game but are not the
/// game, so their own window (a splash) does not end a start.
pub fn is_bootstrapper_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "eac_launch_genonline"
        || (lower.starts_with("genonline_") && lower.ends_with("_protected"))
        || lower == LEGACY_PLAYER
}

/// Whether a process file name is a game: `generals.exe` or `game.dat` of either game, or a
/// Generals Online client ([`is_game_process_name`]). Case-insensitive.
pub fn is_game_image(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    lower == "generals.exe" || lower == "game.dat" || is_game_process_name(stem)
}

/// A retail process name without `.exe`: `generals` or `game.dat` (case-insensitive). These are
/// not [`is_game_process_name`], so Stop and the session tracker never touch retail.
pub fn is_retail_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "generals" || lower == "game.dat"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_process_names() {
        for yes in [
            "genonline_zerohour",
            "genonline_zerohour_test",
            "genonline_generals",
            "GenOnline_Generals_Test",
            "eac_launch_genonline",
        ] {
            assert!(is_game_process_name(yes), "{yes}");
        }
        for no in [
            "Generals",
            "explorer",
            "XGenOnline_zerohour",
            "genonline_launcher",
            "eac_launch_genonline2",
        ] {
            assert!(!is_game_process_name(no), "{no}");
        }
    }

    /// The uninstall's game check: the retail executables of both games
    /// and the Generals Online clients, but not the launcher.
    #[test]
    fn game_images_are_the_retail_games_and_the_clients() {
        for yes in ["generals.exe", "Generals.exe", "game.dat", "GAME.DAT"] {
            assert!(is_game_image(yes), "{yes}");
        }
        for no in [
            "genonline_launcher.exe",
            "explorer.exe",
            "generals.dat",
            "game.exe",
        ] {
            assert!(!is_game_image(no), "{no}");
        }
    }

    /// Each client belongs to its own game, and only the shared bootstrapper counts for both.
    #[test]
    fn game_processes_belong_to_their_game() {
        for name in [
            "genonline_zerohour",
            "GenOnline_ZeroHour_Test",
            "genonline_zerohour_protected",
        ] {
            assert_eq!(process_game(name), Some(Game::ZeroHour), "{name}");
            assert!(is_process_of(name, Game::ZeroHour), "{name}");
            assert!(!is_process_of(name, Game::Generals), "{name}");
        }
        for name in [
            "genonline_generals",
            "GenOnline_Generals_Test",
            "genonline_generals_protected",
        ] {
            assert_eq!(process_game(name), Some(Game::Generals), "{name}");
            assert!(is_process_of(name, Game::Generals), "{name}");
            assert!(!is_process_of(name, Game::ZeroHour), "{name}");
        }
        // The legacy player and the old clients it starts are Zero Hour's.
        for name in ["GeneralsOnlineZH_60", "generalsonlinezh", "legacy_player"] {
            assert!(is_game_process_name(name), "{name}");
            assert!(is_process_of(name, Game::ZeroHour), "{name}");
            assert!(!is_process_of(name, Game::Generals), "{name}");
        }
        assert!(is_bootstrapper_name("legacy_player"));
        // The TheSuperHackers builds that play retail replays belong to their game.
        assert!(is_process_of("generalszh", Game::ZeroHour));
        assert!(is_process_of("GeneralsV", Game::Generals));
        assert!(!is_process_of("generalsv", Game::ZeroHour));
        assert!(!is_game_process_name("generals"), "retail stays retail");
        assert!(!is_bootstrapper_name("GeneralsOnlineZH_60"));
        assert!(is_game_image("GeneralsOnlineZH_60.exe"));
        assert_eq!(process_game("eac_launch_genonline"), None);
        for game in [Game::ZeroHour, Game::Generals] {
            assert!(is_process_of("eac_launch_genonline", game));
            assert!(!is_process_of("genonline_launcher", game));
            assert!(!is_process_of("generals", game), "retail is never a client");
        }
    }
}
