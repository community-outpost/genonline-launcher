use crate::{
    game::detect::{self, Game},
    inicheck::RetailHealth,
    platform::log,
};
use std::path::{Path, PathBuf};

/// The common problems setup fixes during the install.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommonFixes {
    /// Games whose chosen folder is not writable and is opened by the elevated helper for the `Users` group, which an administrator-only record names.
    pub write_access: Vec<Game>,
    /// Every folder those jobs open, named on Ready.
    pub access_folders: Vec<PathBuf>,
    /// The retail INI check of each chosen game folder that found extra or loose files to
    /// move aside, Generals first.
    pub ini: Vec<IniFix>,
    /// Standard retail archives that the INI check found changed, which setup cannot fix, so Ready asks the player to verify the game files.
    pub changed_archives: Vec<PathBuf>,
    /// The folders this was found for (Generals, Zero Hour), to drop a result that arrives after
    /// the choice changed.
    pub checked: (Option<PathBuf>, Option<PathBuf>),
}

/// The INI fix of one game folder: the retail INI check found these files making the game
/// differ from retail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IniFix {
    pub game: Game,
    pub files: Vec<PathBuf>,
    /// The folder is not writable and setup cannot change that: this fix is skipped.
    pub blocked: bool,
}

impl CommonFixes {
    /// Nothing to list: no "Fix common problems" row.
    pub fn is_empty(&self) -> bool {
        self.write_access.is_empty() && self.ini.is_empty()
    }

    pub fn needs_admin(&self) -> bool {
        !self.write_access.is_empty()
    }

    pub fn runs_ini_fix(&self) -> bool {
        self.ini.iter().any(|fix| !fix.blocked)
    }
}

pub fn retail_reference(game: Game) -> crate::inicheck::known_good::Reference {
    match game {
        Game::ZeroHour => crate::inicheck::known_good::Reference::ZeroHour,
        Game::Generals => crate::inicheck::known_good::Reference::Generals,
    }
}

/// What setup can tell about a game folder without elevation, faked in tests.
pub trait FixProbe {
    /// Previews the folder access job of `game` for its chosen `folder`, with the folders it would open read from the same `HKLM` records the helper reads.
    fn folder_access(
        &self,
        game: Game,
        folder: &Path,
    ) -> (crate::game::folder_access::Preview, Vec<PathBuf>);
    fn retail_ini(&self, game: Game, folder: &Path) -> RetailHealth;
}

pub struct SystemFixProbe {
    machine: Vec<detect::Candidate>,
}

impl SystemFixProbe {
    pub fn new() -> Self {
        Self {
            machine: detect::machine_game_folders(&detect::MachineRecords),
        }
    }
}

impl Default for SystemFixProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl FixProbe for SystemFixProbe {
    fn folder_access(
        &self,
        game: Game,
        folder: &Path,
    ) -> (crate::game::folder_access::Preview, Vec<PathBuf>) {
        let recorded: Vec<PathBuf> = self
            .machine
            .iter()
            .filter(|candidate| candidate.game == game)
            .map(|candidate| candidate.path.clone())
            .collect();
        let access = &crate::game::folder_access::SystemFolderAccess;
        (
            crate::game::folder_access::preview(folder, &recorded, access),
            crate::game::folder_access::would_grant(&recorded, access),
        )
    }
    fn retail_ini(&self, game: Game, folder: &Path) -> RetailHealth {
        let health = crate::inicheck::retail::check(folder, retail_reference(game));
        log::info(
            "Setup",
            &format!("Retail INI check of {game:?}: {health:?}"),
        );
        health
    }
}

/// Finds the common problems of the chosen folders, which blocks, so run it off the UI thread.
pub fn find_common_fixes(
    generals: Option<&Path>,
    zero_hour: Option<&Path>,
    probe: &dyn FixProbe,
) -> CommonFixes {
    use crate::game::folder_access::Preview;
    let mut fixes = CommonFixes {
        checked: (
            generals.map(Path::to_path_buf),
            zero_hour.map(Path::to_path_buf),
        ),
        ..CommonFixes::default()
    };
    for (game, folder) in [(Game::Generals, generals), (Game::ZeroHour, zero_hour)] {
        let Some(folder) = folder else { continue };
        let (access, opened) = probe.folder_access(game, folder);
        if access == Preview::WillGrant {
            fixes.write_access.push(game);
            fixes.access_folders.extend(opened);
        }
        match probe.retail_ini(game, folder) {
            RetailHealth::Movable { files } if !files.is_empty() => fixes.ini.push(IniFix {
                game,
                files,
                blocked: access == Preview::CannotFix,
            }),
            RetailHealth::ArchiveChanged { archive } => fixes.changed_archives.push(archive),
            _ => {}
        }
    }
    fixes
}

#[cfg(test)]
mod tests {
    use crate::{
        game::detect::Origin,
        inicheck::RetailHealth,
        launcher::app_state::{
            AntiCheat, CommonFixes, FixProbe, Game, IniFix, ReadyItem, ReadyStep, Session,
            find_common_fixes,
            test_support::{at_games, candidate, game, generals, step, upgrade},
        },
    };
    use std::{
        path::{Path, PathBuf},
        sync::Mutex,
    };

    /// A probe with fixed answers per folder that records which folders got the retail INI check.
    struct Probe {
        access: Vec<(PathBuf, crate::game::folder_access::Preview)>,
        /// Other recorded folders of the same game the helper would open as well.
        also_opened: Vec<PathBuf>,
        ini: Vec<(PathBuf, RetailHealth)>,
        ini_checked: Mutex<Vec<(Game, PathBuf)>>,
    }

    impl Probe {
        fn new(
            access: &[(&Path, crate::game::folder_access::Preview)],
            ini: &[(&Path, RetailHealth)],
        ) -> Self {
            Self {
                access: access
                    .iter()
                    .map(|(path, preview)| (path.to_path_buf(), *preview))
                    .collect(),
                also_opened: Vec::new(),
                ini: ini
                    .iter()
                    .map(|(path, health)| (path.to_path_buf(), health.clone()))
                    .collect(),
                ini_checked: Mutex::new(Vec::new()),
            }
        }
    }

    fn movable(names: &[&str]) -> RetailHealth {
        RetailHealth::Movable {
            files: names.iter().map(PathBuf::from).collect(),
        }
    }

    impl FixProbe for Probe {
        fn folder_access(
            &self,
            _game: Game,
            folder: &Path,
        ) -> (crate::game::folder_access::Preview, Vec<PathBuf>) {
            let preview = self.access.iter().find(|(path, _)| path == folder).map_or(
                crate::game::folder_access::Preview::Writable,
                |(_, preview)| *preview,
            );
            let mut opened = Vec::new();
            if preview == crate::game::folder_access::Preview::WillGrant {
                opened.push(folder.to_path_buf());
                opened.extend(self.also_opened.iter().cloned());
            }
            (preview, opened)
        }
        fn retail_ini(&self, game: Game, folder: &Path) -> RetailHealth {
            self.ini_checked
                .lock()
                .unwrap()
                .push((game, folder.to_path_buf()));
            self.ini
                .iter()
                .find(|(path, _)| path == folder)
                .map_or(RetailHealth::Retail, |(_, health)| health.clone())
        }
    }

    fn ready_with(zh: &Path, gn: &Path, probe: &Probe) -> Session {
        let mut s = at_games();
        s.set_detected(
            Game::ZeroHour,
            &[candidate(zh, Origin::Steam, Game::ZeroHour)],
        );
        s.set_detected(
            Game::Generals,
            &[candidate(gn, Origin::EaRegistry, Game::Generals)],
        );
        s.advance().unwrap();
        s.set_anticheat(AntiCheat::GeneralsOnline);
        s.advance().unwrap();
        s.runtime_installed = true;
        let choice = s.choice().unwrap();
        s.fixes = find_common_fixes(
            choice.generals_directory.as_deref(),
            choice.game_directory.as_deref(),
            probe,
        );
        s
    }

    fn fresh_lines(fixes: Option<ReadyStep>) -> Vec<ReadyStep> {
        let mut lines = Vec::new();
        lines.extend(fixes);
        lines.extend([
            step(ReadyItem::Launcher, false, false),
            step(ReadyItem::Game(Game::Generals), false, false),
            step(ReadyItem::Game(Game::ZeroHour), false, false),
            step(ReadyItem::Runtime, false, true),
        ]);
        lines
    }

    /// S14 and S17: the fix row is listed only when setup finds something, as an Admin row, a plain row or none.
    #[test]
    fn the_fix_row_is_listed_only_when_something_is_found() {
        use crate::game::folder_access::Preview::{CannotFix, WillGrant};
        let (zh, gn) = (game(), generals());
        let fix_row = |admin| Some(step(ReadyItem::CommonFixes, admin, false));

        // Zero Hour protected but recorded by the machine, INI mismatch: both, Admin.
        let ini = [(zh.path(), movable(&["990_Decals.big"]))];
        let probe = Probe::new(&[(zh.path(), WillGrant)], &ini);
        let s = ready_with(zh.path(), gn.path(), &probe);
        assert_eq!(s.ready_steps(), fresh_lines(fix_row(true)));
        assert_eq!(s.fixes.write_access, [Game::ZeroHour]);
        assert_eq!(
            s.fixes.ini,
            [IniFix {
                game: Game::ZeroHour,
                files: vec![PathBuf::from("990_Decals.big")],
                blocked: false,
            }]
        );
        assert!(s.fixes.runs_ini_fix() && s.needs_admin());

        // Write access alone (retail INI files): Admin row, no INI fix.
        let probe = Probe::new(&[(zh.path(), WillGrant)], &[]);
        let s = ready_with(zh.path(), gn.path(), &probe);
        assert_eq!(s.ready_steps(), fresh_lines(fix_row(true)));
        assert!(!s.fixes.runs_ini_fix());

        // A writable folder with an INI mismatch: the row without Admin.
        let probe = Probe::new(&[], &ini);
        let s = ready_with(zh.path(), gn.path(), &probe);
        assert_eq!(s.ready_steps(), fresh_lines(fix_row(false)));
        assert!(s.fixes.runs_ini_fix() && !s.needs_admin());

        // A protected folder no administrator-only record names: the row says it cannot be fixed.
        let probe = Probe::new(&[(zh.path(), CannotFix)], &ini);
        let s = ready_with(zh.path(), gn.path(), &probe);
        assert_eq!(s.ready_steps(), fresh_lines(fix_row(false)));
        assert!(s.fixes.ini[0].blocked && !s.fixes.runs_ini_fix() && !s.needs_admin());

        // Nothing to fix (a writable folder, retail files behind protection, a changed archive or an unknown verdict): no row.
        let changed = RetailHealth::ArchiveChanged {
            archive: zh.path().join("INIZH.big"),
        };
        let unknown = RetailHealth::Unknown {
            reason: "no verdict".into(),
        };
        for probe in [
            Probe::new(&[], &[]),
            Probe::new(&[(zh.path(), CannotFix)], &[]),
            Probe::new(&[], &[(zh.path(), changed)]),
            Probe::new(&[], &[(gn.path(), unknown)]),
        ] {
            let s = ready_with(zh.path(), gn.path(), &probe);
            assert_eq!(s.ready_steps(), fresh_lines(None));
            assert!(s.fixes.is_empty());
        }
    }

    /// S14: setup runs the retail INI check on every chosen game folder, where a movable result lists a fix and an archive change gives a Ready notice only.
    #[test]
    fn both_games_get_the_retail_ini_check() {
        use crate::game::folder_access::Preview::WillGrant;
        let (zh, gn) = (game(), generals());
        let probe = Probe::new(&[(gn.path(), WillGrant)], &[]);
        let s = ready_with(zh.path(), gn.path(), &probe);
        assert_eq!(
            *probe.ini_checked.lock().unwrap(),
            [
                (Game::Generals, gn.path().to_path_buf()),
                (Game::ZeroHour, zh.path().to_path_buf())
            ]
        );
        assert_eq!(s.fixes.write_access, [Game::Generals]);
        assert_eq!(s.fixes.access_folders, [gn.path().to_path_buf()]);
        assert!(s.fixes.ini.is_empty() && s.changed_archives().is_empty());
        assert_eq!(
            s.fixes.checked,
            (Some(gn.path().to_path_buf()), Some(zh.path().to_path_buf()))
        );

        // Movable on both games: one fix each, Generals first, and no notice.
        let probe = Probe::new(
            &[],
            &[
                (zh.path(), movable(&["zh.big"])),
                (gn.path(), movable(&["gn.big"])),
            ],
        );
        let s = ready_with(zh.path(), gn.path(), &probe);
        let games: Vec<(Game, Vec<PathBuf>)> = s
            .fixes
            .ini
            .iter()
            .map(|fix| (fix.game, fix.files.clone()))
            .collect();
        assert_eq!(
            games,
            [
                (Game::Generals, vec![PathBuf::from("gn.big")]),
                (Game::ZeroHour, vec![PathBuf::from("zh.big")])
            ]
        );
        assert!(s.fixes.runs_ini_fix() && s.changed_archives().is_empty());
        assert_eq!(
            s.ready_steps(),
            fresh_lines(Some(step(ReadyItem::CommonFixes, false, false)))
        );

        // ArchiveChanged on both games: the notice names both archives and there is no fix row.
        let (zh_big, gn_big) = (zh.path().join("INIZH.big"), gn.path().join("INI.big"));
        let probe = Probe::new(
            &[],
            &[
                (
                    zh.path(),
                    RetailHealth::ArchiveChanged {
                        archive: zh_big.clone(),
                    },
                ),
                (
                    gn.path(),
                    RetailHealth::ArchiveChanged {
                        archive: gn_big.clone(),
                    },
                ),
            ],
        );
        let s = ready_with(zh.path(), gn.path(), &probe);
        assert_eq!(s.changed_archives(), [gn_big, zh_big]);
        assert!(s.fixes.is_empty() && !s.fixes.runs_ini_fix());
        assert_eq!(s.ready_steps(), fresh_lines(None));

        // A Generals-only setup checks the Generals folder alone.
        let probe = Probe::new(&[], &[(gn.path(), movable(&["x.big"]))]);
        let fixes = find_common_fixes(Some(gn.path()), None, &probe);
        assert_eq!(
            *probe.ini_checked.lock().unwrap(),
            [(Game::Generals, gn.path().to_path_buf())]
        );
        assert_eq!(fixes.ini.len(), 1);
        assert_eq!(fixes.ini[0].game, Game::Generals);
    }

    /// B2: the Ready note's folders are every folder the selected job opens (the chosen one and
    /// any other recorded folder of that game), never a folder of an unselected game.
    #[test]
    fn the_fixes_list_every_folder_the_job_opens() {
        use crate::game::folder_access::Preview::WillGrant;
        let (zh, gn) = (game(), generals());
        let mut probe = Probe::new(&[(zh.path(), WillGrant)], &[]);
        probe.also_opened = vec![PathBuf::from(r"C:\Games\Second Zero Hour")];
        let s = ready_with(zh.path(), gn.path(), &probe);
        assert_eq!(s.fixes.write_access, [Game::ZeroHour]);
        assert_eq!(
            s.fixes.access_folders,
            [
                zh.path().to_path_buf(),
                PathBuf::from(r"C:\Games\Second Zero Hour")
            ]
        );
        assert!(!s.fixes.access_folders.contains(&gn.path().to_path_buf()));
    }

    /// S3: an upgrade does nothing with the games, so no fix row and no changed-archive notice
    /// even when fixes were found.
    #[test]
    fn an_upgrade_lists_no_common_fixes() {
        let zh = game();
        let mut s = upgrade(zh.path(), false);
        s.advance().unwrap();
        s.fixes = CommonFixes {
            write_access: vec![Game::ZeroHour],
            ini: vec![IniFix {
                game: Game::ZeroHour,
                files: vec![PathBuf::from("990_Decals.big")],
                blocked: false,
            }],
            changed_archives: vec![PathBuf::from("INIZH.big")],
            ..CommonFixes::default()
        };
        assert_eq!(s.ready_steps(), [step(ReadyItem::Launcher, false, false)]);
        assert!(!s.needs_admin());
        assert!(s.changed_archives().is_empty());
    }
}
