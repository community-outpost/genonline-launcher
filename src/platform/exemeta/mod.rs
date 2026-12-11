//! The build identity of an installed client program, read from the program without running it.
//!
//! The release is the numbers `YYYY.M.P`. The strings `ProductVersion` (`2026.11.0-dev+sha`),
//! `GenOnlineChannel` (`live`, `test` or `dev`), `GenOnlineBaselineDataPack`, `GitCommit` and
//! `GitReleaseTag` have the same names however the program carries them. The platform profile
//! names that way: the version resource of a Windows exe, the Info.plist of a macOS program.

mod null;

pub use null::NullExeMeta;

use crate::platform::profile::{self, Profile};
use std::{io, path::Path};

pub trait ExeMeta {
    /// The build identity that the program at `exe` carries.
    fn read(&self, exe: &Path) -> io::Result<ExeInfo>;
}

/// The build identity of the program at `exe`, read the way the programs of this system carry it.
pub fn read(exe: &Path) -> io::Result<ExeInfo> {
    profile::Active::exe_meta().read(exe)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExeInfo {
    /// The release as the four numbers of a version resource, the last one zero.
    pub numeric: [u16; 4],
    /// The string `ProductVersion`, for example `2026.11.0-dev+abc1234`.
    pub product_version: Option<String>,
    pub channel: Option<String>,
    pub baseline_data_pack: Option<String>,
    pub git_commit: Option<String>,
    pub git_release_tag: Option<String>,
}

impl ExeInfo {
    /// The identity of the release `numeric` and of the strings that `string` finds by name. A
    /// blank string counts as absent.
    pub fn from_strings(numeric: [u16; 4], string: impl Fn(&str) -> Option<String>) -> Self {
        let text = |key: &str| {
            string(key)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        Self {
            numeric,
            product_version: text("ProductVersion"),
            channel: text("GenOnlineChannel"),
            baseline_data_pack: text("GenOnlineBaselineDataPack"),
            git_commit: text("GitCommit"),
            git_release_tag: text("GitReleaseTag"),
        }
    }

    pub fn release(&self) -> String {
        let [year, month, patch, _] = self.numeric;
        format!("{year}.{month}.{patch}")
    }
}

/// The two halves are the `dwProductVersionMS` and `dwProductVersionLS` words of `VS_FIXEDFILEINFO`.
pub fn numeric_version(most: u32, least: u32) -> [u16; 4] {
    [
        (most >> 16) as u16,
        most as u16,
        (least >> 16) as u16,
        least as u16,
    ]
}

/// The release text `YYYY.M.P` as the numbers of [`ExeInfo::numeric`], `None` for any other text.
pub fn numeric_release(text: &str) -> Option<[u16; 4]> {
    let mut parts = text.trim().split('.');
    let mut numeric = [0; 4];
    for number in numeric.iter_mut().take(3) {
        *number = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(numeric)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_release_is_the_first_three_numbers() {
        let numeric = numeric_version(0x07EA_000B, 0x0000_0000);
        assert_eq!(numeric, [2026, 11, 0, 0]);
        let info = ExeInfo {
            numeric,
            ..ExeInfo::default()
        };
        assert_eq!(info.release(), "2026.11.0");
    }

    #[test]
    fn a_release_text_reads_as_the_numbers_of_a_version_resource() {
        assert_eq!(numeric_release("2026.12.0"), Some([2026, 12, 0, 0]));
        assert_eq!(numeric_release(" 2026.1.3 "), Some([2026, 1, 3, 0]));
    }

    #[test]
    fn a_text_that_is_not_a_release_reads_as_none() {
        for text in [
            "",
            "2026",
            "2026.12",
            "2026.12.0.1",
            "2026.12.x",
            "2026.12.0-dev",
        ] {
            assert_eq!(numeric_release(text), None, "{text}");
        }
    }

    #[test]
    fn the_strings_are_found_by_their_names_and_blank_ones_are_absent() {
        let info = ExeInfo::from_strings([2026, 12, 0, 0], |key| match key {
            "ProductVersion" => Some("2026.12.0-dev+abc1234".to_owned()),
            "GenOnlineChannel" => Some(" dev ".to_owned()),
            "GenOnlineBaselineDataPack" => Some("genonline_zerohour@2026.12.0.gpk".to_owned()),
            "GitCommit" => Some("   ".to_owned()),
            _ => None,
        });
        assert_eq!(
            info.product_version.as_deref(),
            Some("2026.12.0-dev+abc1234")
        );
        assert_eq!(info.channel.as_deref(), Some("dev"));
        assert_eq!(
            info.baseline_data_pack.as_deref(),
            Some("genonline_zerohour@2026.12.0.gpk")
        );
        assert_eq!(info.git_commit, None);
        assert_eq!(info.git_release_tag, None);
    }
}
