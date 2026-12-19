use std::path::PathBuf;

use crate::{game::versions::ViewChanges, ntr, text::i18n::Language, tr};

/// What a Repair is about to change, gathered before it asks the player.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepairPlan {
    /// The game folder and its extra files that change the INI checksum. Repair names them and
    /// leaves them, because mods are the player's choice.
    pub mods: Option<(PathBuf, Vec<PathBuf>)>,
    /// The channel folder rebuilt from its version, and what that changes. `None` changes means
    /// no client is installed there yet, so the repair downloads one.
    pub client: Option<(PathBuf, Option<ViewChanges>)>,
    /// The `EasyAntiCheat` folder copied again from the version, with its number of files.
    pub anticheat: Option<(PathBuf, usize)>,
    /// The Easy Anti-Cheat setup runs with administrator rights.
    pub eac_setup: bool,
    /// The Visual C++ runtime is installed with administrator rights.
    pub runtime_install: bool,
}

/// The body of the confirmation: one line per change, under the line that says nothing happens before Continue.
pub fn repair_confirm_text(plan: &RepairPlan, language: Language) -> String {
    let mut lines = vec![
        tr!(
            language,
            "Repair makes these changes. Nothing changes until you choose Continue."
        )
        .to_owned(),
    ];
    if let Some((folder, changes)) = &plan.client {
        let folder = folder.display().to_string();
        match changes {
            None => lines.push(tr!(
                language,
                "Downloads the client and installs it into {folder}.",
                folder
            )),
            Some(changes) if changes.replaced == 0 && changes.removed == 0 => lines.push(tr!(
                language,
                "Checks the client files in {folder}. None needs replacing now.",
                folder
            )),
            Some(changes) => {
                if changes.replaced > 0 {
                    let count = changes.replaced;
                    lines.push(ntr!(
                        language,
                        "Replaces {count} missing or changed client file in {folder}.",
                        "Replaces {count} missing or changed client files in {folder}.",
                        count,
                        count,
                        folder
                    ));
                }
                if changes.removed > 0 {
                    let count = changes.removed;
                    lines.push(ntr!(
                        language,
                        "Removes {count} file from {folder} that the client does not include.",
                        "Removes {count} files from {folder} that the client does not include.",
                        count,
                        count,
                        folder
                    ));
                }
            }
        }
    }
    if let Some((folder, count)) = &plan.anticheat {
        let folder = folder.display().to_string();
        lines.push(ntr!(
            language,
            "Replaces the Easy Anti-Cheat folder {folder} with its {count} original file.",
            "Replaces the Easy Anti-Cheat folder {folder} with its {count} original files.",
            *count,
            count,
            folder
        ));
    }
    if plan.eac_setup {
        lines.push(
            tr!(
                language,
                "Runs the Easy Anti-Cheat setup with administrator rights. Windows asks for permission."
            )
            .to_owned(),
        );
    }
    if plan.runtime_install {
        lines.push(
            tr!(
                language,
                "Installs the Microsoft Visual C++ runtime with administrator rights. Windows asks for permission."
            )
            .to_owned(),
        );
    }
    let mut text = lines.join("\n• ").replacen("\n• ", "\n\n• ", 1);
    if let Some((folder, files)) = &plan.mods {
        let files = files
            .iter()
            .map(|file| {
                file.strip_prefix(folder)
                    .unwrap_or(file)
                    .display()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join(", ");
        let folder = folder.display().to_string();
        text.push_str("\n\n");
        text.push_str(&tr!(
            language,
            "Leaves these files in {folder} as they are, because mods are your choice. They change the INI checksum, so an online game can report a mismatch: {files}",
            folder,
            files
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> RepairPlan {
        RepairPlan {
            mods: Some((
                PathBuf::from("C:\\Games\\ZH"),
                vec![
                    PathBuf::from("C:\\Games\\ZH\\!Mod.big"),
                    PathBuf::from("C:\\Games\\ZH\\Data\\INI\\Weapon.ini"),
                ],
            )),
            client: Some((
                PathBuf::from("C:\\GO\\live"),
                Some(ViewChanges {
                    replaced: 1,
                    removed: 3,
                    anticheat: 4,
                }),
            )),
            anticheat: Some((PathBuf::from("C:\\GO\\live\\EasyAntiCheat"), 4)),
            eac_setup: true,
            runtime_install: true,
        }
    }

    #[test]
    fn every_change_names_its_folder_and_count() {
        let text = repair_confirm_text(&full(), Language::English);
        for part in [
            "Leaves these files in C:\\Games\\ZH as they are",
            "mismatch: !Mod.big, Data\\INI\\Weapon.ini",
            "Replaces 1 missing or changed client file in C:\\GO\\live.",
            "Removes 3 files from C:\\GO\\live",
            "Easy Anti-Cheat folder C:\\GO\\live\\EasyAntiCheat with its 4 original files",
            "Easy Anti-Cheat setup with administrator rights",
            "Visual C++ runtime",
        ] {
            assert!(text.contains(part), "{part} in {text}");
        }
    }

    #[test]
    fn only_planned_changes_are_listed() {
        let plan = RepairPlan {
            client: Some((PathBuf::from("C:\\GO\\live"), Some(ViewChanges::default()))),
            ..RepairPlan::default()
        };
        let text = repair_confirm_text(&plan, Language::English);
        assert!(text.contains("None needs replacing now"));
        assert!(!text.contains("administrator"));
        assert!(!text.contains("INI"));
        let text = repair_confirm_text(
            &RepairPlan {
                client: Some((PathBuf::from("C:\\GO\\live"), None)),
                ..RepairPlan::default()
            },
            Language::English,
        );
        assert!(text.contains("Downloads the client and installs it into C:\\GO\\live."));
    }

    #[test]
    fn the_text_is_translated() {
        for language in [Language::German, Language::Russian, Language::Arabic] {
            let text = repair_confirm_text(&full(), language);
            assert!(!text.contains("Repair makes these changes"), "{language:?}");
            assert!(!text.contains("administrator rights"), "{language:?}");
            assert!(text.contains("C:\\GO\\live"), "{language:?}");
        }
    }
}
