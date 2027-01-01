//! The desktop entry and its icon below the XDG data folder.

use crate::platform::{
    desktop_entry::{APP_ID, DesktopEntry},
    fsutil, shortcut,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// The icon of the window (`ui/app.slint`).
const ICON: &[u8] = include_bytes!("../../../ui/assets/generals-online-icon-256.png");

pub struct XdgDesktopEntry {
    data_home: Option<PathBuf>,
}

impl XdgDesktopEntry {
    pub fn new(data_home: Option<PathBuf>) -> Self {
        Self { data_home }
    }

    /// The entry and its icon.
    fn files(&self) -> io::Result<(PathBuf, PathBuf)> {
        let data_home = self.data_home.as_deref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "There is no data folder for the app menu entry",
            )
        })?;
        Ok((
            data_home.join(format!("applications/{APP_ID}.desktop")),
            data_home.join(format!("icons/hicolor/256x256/apps/{APP_ID}.png")),
        ))
    }
}

impl DesktopEntry for XdgDesktopEntry {
    fn write(&self, program: &Path, listed: bool) -> io::Result<()> {
        let (entry, icon) = self.files()?;
        // The icon first: the desktop reads it as soon as it sees the entry.
        fsutil::atomic_write(&icon, ICON)?;
        let contents = format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name={name}\n\
             Exec={command}\n\
             Icon={icon}\n\
             Categories=Game;\n\
             {hidden}",
            name = shortcut::NAME,
            command = exec_command(utf8(program)?),
            icon = utf8(&icon)?.replace('\\', r"\\"),
            // Hidden from the app menu, the entry still gives the window its icon and name.
            hidden = if listed { "" } else { "NoDisplay=true\n" },
        );
        fsutil::atomic_write(&entry, contents.as_bytes())
    }

    fn remove(&self) -> io::Result<()> {
        let (entry, icon) = self.files()?;
        for file in [entry, icon] {
            match fs::remove_file(file) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        Ok(())
    }
}

/// A desktop entry is UTF-8 text, so it cannot name a path that is not.
fn utf8(path: &Path) -> io::Result<&str> {
    path.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not UTF-8", path.display()),
        )
    })
}

/// The command of an `Exec` line that starts `program`. A quoted argument takes a backslash before
/// `"`, `` ` ``, `$` and `\`, the value of a key then doubles every backslash, and `%` is doubled
/// because it starts a field code. GLib looks the first word up with `%%` still doubled and drops
/// an entry whose program it cannot find, so a path with `%` goes after `env`.
fn exec_command(program: &str) -> String {
    let mut command = String::from(if program.contains('%') {
        "env \""
    } else {
        "\""
    });
    for character in program.chars() {
        match character {
            '\\' => command.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                command.push_str(r"\\");
                command.push(character);
            }
            '%' => command.push_str("%%"),
            _ => command.push(character),
        }
    }
    command.push('"');
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entry_quotes_its_program_is_hidden_until_listed_and_is_removed_whole() {
        let data_home = tempfile::tempdir().unwrap();
        let entry = XdgDesktopEntry::new(Some(data_home.path().to_owned()));
        let program = Path::new(r"/opt/My Games/a$b%c\d/genonline_launcher");
        let file = data_home
            .path()
            .join("applications/online.generals.Launcher.desktop");
        let icon = data_home
            .path()
            .join("icons/hicolor/256x256/apps/online.generals.Launcher.png");

        entry.write(program, false).unwrap();
        let hidden = fs::read_to_string(&file).unwrap();
        let command = r#"Exec=env "/opt/My Games/a\\$b%%c\\\\d/genonline_launcher""#;
        assert!(hidden.lines().any(|line| line == command), "{hidden}");
        assert!(
            hidden.lines().any(|line| line == "NoDisplay=true"),
            "{hidden}"
        );
        assert!(icon.is_file());

        entry.write(program, true).unwrap();
        let listed = fs::read_to_string(&file).unwrap();
        assert!(!listed.contains("NoDisplay"), "{listed}");

        entry.remove().unwrap();
        assert!(!file.exists() && !icon.exists());
    }
}
