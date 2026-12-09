//! The wire types and rules of a release: the install marker, the manifest's file entries, the
//! channel folder names and the safe path check.

use crate::settings::json::Channel;
use serde::{Deserialize, Serialize};

/// The release a channel of a game points at after its last install, one entry of
/// `versions::State`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marker {
    pub release: String,
    pub sequence: u64,
}

/// One file of a release. `sha256` and `size` describe the file itself, the object is its zstd
/// form under the same hash.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub sha256: String,
    pub size: u64,
    /// The file runs as a program, so the install lets it run. Optional: a manifest without it has
    /// no such file, and launchers before it ignore the field.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub executable: bool,
}

pub fn channel_name(channel: Channel) -> &'static str {
    match channel {
        Channel::Live => "live",
        Channel::Test => "test",
    }
}

/// A file path of a manifest: relative, `/` separated, every segment a plain Windows file name.
pub fn is_safe_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\\')
        && path.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && !segment.ends_with(['.', ' '])
                && !segment.contains([':', '<', '>', '"', '|', '?', '*'])
                && !segment.chars().any(char::is_control)
                && !crate::platform::fsutil::is_device_name(segment)
        })
}

#[cfg(test)]
mod tests {
    use super::{FileEntry, is_safe_path};

    fn entry(executable: bool) -> FileEntry {
        FileEntry {
            path: "genonline_zerohour".to_owned(),
            sha256: "a".repeat(64),
            size: 1,
            executable,
        }
    }

    #[test]
    fn only_a_program_carries_the_executable_mark() {
        let plain = serde_json::to_string(&entry(false)).unwrap();
        let program = serde_json::to_string(&entry(true)).unwrap();

        assert!(!plain.contains("executable"), "{plain}");
        assert!(program.ends_with(r#","executable":true}"#), "{program}");
    }

    #[test]
    fn an_entry_without_the_mark_is_not_a_program() {
        let parsed: FileEntry =
            serde_json::from_str(r#"{"path":"a.big","sha256":"00","size":1}"#).unwrap();

        assert!(!parsed.executable);
    }

    #[test]
    fn windows_device_names_are_not_safe_in_any_segment() {
        for bad in [
            "CON",
            "con",
            "Prn",
            "AUX",
            "nul",
            "NUL.txt",
            "data/aux.big",
            "a/Con.tar.gz",
            "COM1",
            "com9.dll",
            "LPT1",
            "lpt9.x",
            "COM\u{b9}",
            "lpt\u{b2}.txt",
            "COM\u{b3}",
            "conin$",
            "CONOUT$.txt",
            "con .txt",
        ] {
            assert!(!is_safe_path(bad), "{bad}");
        }
        for good in [
            "console.dll",
            "COM10",
            "COM0",
            "LPT",
            "auxiliary.big",
            "data/nulls.ini",
            "a.con",
        ] {
            assert!(is_safe_path(good), "{good}");
        }
    }
}
