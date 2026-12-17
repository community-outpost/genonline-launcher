//! Windows Firewall rules that let the Generals Online client accept connections.
//!
//! The client opens UDP sockets on every interface for LAN games and for the connection between
//! players, and Windows asks the player to allow that the first time a program does it. The game
//! starts from the fixed channel folders (`live\` and `test\`, see `game::versions`), so one inbound
//! allow rule per game and channel lasts across updates. Setup adds them through the elevated
//! helper, for the launcher's own client folders only: the default one below the account's local
//! data and the ones inside the retail folders the machine's administrator-only records name.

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

/// The game folders the helper may allow: the default one of each game below `local_root` (never
/// a moved one, whose record the player can write) and `genonline\` inside each of `retail`.
pub fn trusted_game_folders(local_root: &Path, retail: &[(Game, PathBuf)]) -> Vec<(Game, PathBuf)> {
    GAMES
        .into_iter()
        .map(|game| (game, local_root.join(game.machine_name())))
        .chain(
            retail
                .iter()
                .map(|(game, folder)| (*game, folder.join(layout::INSIDE_RETAIL_NAME))),
        )
        .collect()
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
        let folders = trusted_game_folders(
            Path::new(r"C:\Users\p\AppData\Local\genonline"),
            &[(
                Game::ZeroHour,
                PathBuf::from(r"C:\Games\Command and Conquer Generals Zero Hour"),
            )],
        );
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
                PathBuf::from(
                    r"C:\Users\p\AppData\Local\genonline\zerohour\live\genonline_zerohour.exe"
                ),
                PathBuf::from(
                    r"C:\Games\Command and Conquer Generals Zero Hour\genonline\live\genonline_zerohour.exe"
                ),
            ]
        );
        assert_eq!(
            rules[3].programs,
            [PathBuf::from(
                r"C:\Users\p\AppData\Local\genonline\generals\test\genonline_generals.exe"
            )]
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
