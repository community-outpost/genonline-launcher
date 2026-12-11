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
    use super::is_safe_path;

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
