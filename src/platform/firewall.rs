//! Windows Firewall rules that let the Generals Online client accept connections.
//!
//! The client opens UDP sockets on every interface for LAN games and for the connection between
//! players, and Windows asks the player to allow that the first time a program does it. The game
//! starts from the fixed channel folders (`live\` and `test\`, see `game::versions`), so one inbound
//! allow rule per game and channel lasts across updates. Setup adds them through the elevated
//! helper, and a move of the client folder adds them again for the new place. The helper builds
//! every path itself, as `<game folder>\<live|test>\genonline_<game>.exe`, for the game folders
//! where a client is installed: the player's client folder (the default one or the one they
//! chose) and `genonline\` inside the retail folders the machine's records name. Each of those is
//! as writable by the player as the other, so none is trusted more: what the helper guarantees is
//! that a rule only ever allows a client exe in a channel folder.

use crate::{
    game::{detect::Game, layout},
    settings::json::Channel,
};
use std::{
    io,
    path::{Path, PathBuf},
};

/// One inbound allow rule: its name, which the launcher owns, and the client exes it allows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub name: String,
    pub programs: Vec<PathBuf>,
}

const CHANNELS: [Channel; 2] = [Channel::Live, Channel::Test];
const GAMES: [Game; 2] = [Game::ZeroHour, Game::Generals];

/// `Generals Online Zero Hour (live)`: the name of the rule of one game and channel.
pub fn rule_name(game: Game, channel: Channel) -> String {
    format!(
        "Generals Online {} ({})",
        match game {
            Game::ZeroHour => "Zero Hour",
            Game::Generals => "Generals",
        },
        crate::delivery::format::channel_name(channel)
    )
}

/// The rules of every game and channel, each allowing the client exe in that channel's folder of
/// the game folders of `game_folders`.
pub fn client_rules(game_folders: &[(Game, PathBuf)]) -> Vec<Rule> {
    GAMES
        .into_iter()
        .flat_map(|game| CHANNELS.map(|channel| (game, channel)))
        .filter_map(|(game, channel)| {
            let programs: Vec<PathBuf> = game_folders
                .iter()
                .filter(|(folder_game, _)| *folder_game == game)
                .map(|(_, folder)| layout::channel_folder(folder, channel).join(game.client_exe()))
                .collect();
            (!programs.is_empty()).then(|| Rule {
                name: rule_name(game, channel),
                programs,
            })
        })
        .collect()
}

/// The game folders that get rules: of `client_folders` (each game's folder in the player's
/// client folder, the default one or the one they chose) and of `genonline\` inside each of
/// `retail`, the ones where a client is installed (`versions\` exists). A game with none installed
/// keeps its client folder, where an install goes.
pub fn installed_game_folders(
    client_folders: &[(Game, PathBuf)],
    retail: &[(Game, PathBuf)],
) -> Vec<(Game, PathBuf)> {
    let candidates: Vec<(Game, PathBuf)> = client_folders
        .iter()
        .cloned()
        .chain(
            retail
                .iter()
                .map(|(game, folder)| (*game, folder.join(layout::INSIDE_RETAIL_NAME))),
        )
        .collect();
    let mut chosen: Vec<(Game, PathBuf)> = Vec::new();
    for game in GAMES {
        let installed: Vec<&PathBuf> = candidates
            .iter()
            .filter(|(candidate, folder)| {
                *candidate == game && layout::versions_dir(folder).is_dir()
            })
            .map(|(_, folder)| folder)
            .collect();
        let folders: Vec<&PathBuf> = if installed.is_empty() {
            client_folders
                .iter()
                .filter(|(candidate, _)| *candidate == game)
                .map(|(_, folder)| folder)
                .collect()
        } else {
            installed
        };
        for folder in folders {
            if !chosen.iter().any(|(_, known)| known == folder) {
                chosen.push((game, folder.clone()));
            }
        }
    }
    chosen
}

/// Whether every game and channel has its rule. Setup adds them all at once, so one missing means
/// the player has not allowed them (or removed them).
pub fn all_rules_exist(firewall: &dyn Firewall) -> bool {
    GAMES
        .into_iter()
        .flat_map(|game| CHANNELS.map(|channel| (game, channel)))
        .all(|(game, channel)| firewall.has_rule(&rule_name(game, channel)))
}

/// The rules of the launcher in Windows Firewall.
pub trait Firewall {
    /// Whether a rule named `name` exists. Reading needs no administrator rights.
    fn has_rule(&self, name: &str) -> bool;
    /// Removes every rule named `rule.name` and adds one per program (administrator).
    fn replace(&self, rule: &Rule) -> io::Result<()>;
}

/// `netsh advfirewall`, from System32 by its full path.
pub struct Netsh;

/// The `netsh` command that adds the rule `name` for `program`. Neither can hold a quote: the
/// name is the launcher's own and a Windows path has none.
pub fn add_command(name: &str, program: &Path) -> String {
    format!(
        "advfirewall firewall add rule name=\"{name}\" dir=in action=allow program=\"{}\" enable=yes profile=any description=\"Lets the Generals Online client accept connections. Added by the Generals Online launcher.\"",
        program.display()
    )
}

/// The `netsh` command that removes every rule named `name`.
pub fn delete_command(name: &str) -> String {
    format!("advfirewall firewall delete rule name=\"{name}\"")
}

#[cfg(windows)]
impl Netsh {
    fn run(arguments: &str) -> io::Result<std::process::ExitStatus> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let system_root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        std::process::Command::new(Path::new(&system_root).join("System32").join("netsh.exe"))
            .raw_arg(arguments)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
    }
}

#[cfg(windows)]
impl Firewall for Netsh {
    fn has_rule(&self, name: &str) -> bool {
        Self::run(&format!("advfirewall firewall show rule name=\"{name}\""))
            .is_ok_and(|status| status.success())
    }

    fn replace(&self, rule: &Rule) -> io::Result<()> {
        // There is none to delete the first time, which netsh reports as a failure.
        let _ = Self::run(&delete_command(&rule.name))?;
        for program in &rule.programs {
            let status = Self::run(&add_command(&rule.name, program))?;
            if !status.success() {
                return Err(io::Error::other(format!(
                    "netsh could not add the rule {} for {} ({status})",
                    rule.name,
                    program.display()
                )));
            }
        }
        Ok(())
    }
}

#[cfg(not(windows))]
impl Firewall for Netsh {
    fn has_rule(&self, _name: &str) -> bool {
        true
    }

    fn replace(&self, _rule: &Rule) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_game_and_channel_gets_a_rule_for_its_fixed_client_paths() {
        let folders = [
            (Game::ZeroHour, PathBuf::from(r"D:\Clients\zerohour")),
            (
                Game::ZeroHour,
                PathBuf::from(r"C:\Games\Zero Hour\genonline"),
            ),
            (Game::Generals, PathBuf::from(r"D:\Clients\generals")),
        ];
        let rules = client_rules(&folders);
        assert_eq!(
            rules
                .iter()
                .map(|rule| rule.name.as_str())
                .collect::<Vec<_>>(),
            [
                "Generals Online Zero Hour (live)",
                "Generals Online Zero Hour (test)",
                "Generals Online Generals (live)",
                "Generals Online Generals (test)",
            ]
        );
        assert_eq!(
            rules[0].programs,
            [
                PathBuf::from(r"D:\Clients\zerohour\live\genonline_zerohour.exe"),
                PathBuf::from(r"C:\Games\Zero Hour\genonline\live\genonline_zerohour.exe"),
            ]
        );
        assert_eq!(
            rules[3].programs,
            [PathBuf::from(
                r"D:\Clients\generals\test\genonline_generals.exe"
            )]
        );
    }

    #[test]
    fn only_the_game_folders_with_a_client_get_rules_and_a_custom_folder_counts() {
        let dir = tempfile::tempdir().unwrap();
        let custom = dir.path().join("My Games").join("zerohour");
        let generals_client = dir.path().join("My Games").join("generals");
        let zh_retail = dir.path().join("Zero Hour");
        let gn_retail = dir.path().join("Generals");
        std::fs::create_dir_all(layout::versions_dir(&custom)).unwrap();
        std::fs::create_dir_all(layout::versions_dir(
            &gn_retail.join(layout::INSIDE_RETAIL_NAME),
        ))
        .unwrap();
        std::fs::create_dir_all(&zh_retail).unwrap();
        let chosen = installed_game_folders(
            &[
                (Game::ZeroHour, custom.clone()),
                (Game::Generals, generals_client.clone()),
            ],
            &[
                (Game::ZeroHour, zh_retail.clone()),
                (Game::Generals, gn_retail.clone()),
            ],
        );
        // Zero Hour is installed in the custom folder only; Generals inside its retail folder only.
        assert_eq!(
            chosen,
            [
                (Game::ZeroHour, custom.clone()),
                (Game::Generals, gn_retail.join(layout::INSIDE_RETAIL_NAME)),
            ]
        );
        // Nothing installed yet: each game's client folder, where the install goes.
        let empty = dir.path().join("empty");
        let fresh = installed_game_folders(
            &[
                (Game::ZeroHour, empty.join("zerohour")),
                (Game::Generals, empty.join("generals")),
            ],
            &[(Game::ZeroHour, zh_retail)],
        );
        assert_eq!(
            fresh,
            [
                (Game::ZeroHour, empty.join("zerohour")),
                (Game::Generals, empty.join("generals")),
            ]
        );
    }

    #[test]
    fn the_commands_quote_the_name_and_a_path_with_spaces() {
        let program = Path::new(r"C:\Games\Zero Hour\genonline\live\genonline_zerohour.exe");
        let add = add_command("Generals Online Zero Hour (live)", program);
        assert!(add.starts_with(
            "advfirewall firewall add rule name=\"Generals Online Zero Hour (live)\" dir=in action=allow program=\"C:\\Games\\Zero Hour\\genonline\\live\\genonline_zerohour.exe\" enable=yes profile=any "
        ));
        assert_eq!(
            delete_command("Generals Online Zero Hour (live)"),
            "advfirewall firewall delete rule name=\"Generals Online Zero Hour (live)\""
        );
    }
}
