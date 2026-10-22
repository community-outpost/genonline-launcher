//! Installation integrity (porting spec 9.2, `InstallationIntegrityService`).

use crate::{
    inventory,
    mapcache::{self, MapCacheInspection},
};
use std::path::Path;

/// `InstallationIntegrityResult`. `tracked_map_files` is an addition for the summary line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegrityResult {
    pub missing_managed_map_files: usize,
    pub tracked_map_files: usize,
    pub zero_hour_map_cache: MapCacheInspection,
    /// Supplied by the caller from the Community Patch status ("Community Data Patch is
    /// missing" and so on).
    pub community_patch_issue: Option<String>,
}

impl IntegrityResult {
    /// Missing managed maps or a patch issue. The map cache alone never triggers a repair
    /// recommendation: it is repaired automatically.
    pub fn requires_repair(&self) -> bool {
        self.missing_managed_map_files > 0
            || self
                .community_patch_issue
                .as_deref()
                .is_some_and(|issue| !issue.trim().is_empty())
    }

    /// `Summary` (English): the issues joined with ". ".
    pub fn summary(&self) -> String {
        let mut issues = Vec::new();
        if self.missing_managed_map_files > 0 {
            let n = self.missing_managed_map_files;
            issues.push(format!(
                "{n} managed map file{} missing",
                if n == 1 { " is" } else { "s are" }
            ));
        }
        if let Some(issue) = self
            .community_patch_issue
            .as_deref()
            .filter(|issue| !issue.trim().is_empty())
        {
            issues.push(issue.to_owned());
        }
        issues.join(". ")
    }
}

/// `Inspect`: `documents_data` is the Documents data directory (the `documents` inventory root).
pub fn inspect(install_dir: &Path, documents_data: &Path) -> IntegrityResult {
    IntegrityResult {
        missing_managed_map_files: inventory::find_missing_managed_map_files(
            install_dir,
            documents_data,
        )
        .len(),
        tracked_map_files: inventory::managed_map_file_count(install_dir),
        zero_hour_map_cache: mapcache::inspect_zero_hour(documents_data),
        community_patch_issue: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn requirements_and_summary() {
        let game = tempfile::tempdir().unwrap();
        let docs = tempfile::tempdir().unwrap();
        fs::write(
            inventory::inventory_path(game.path()),
            r#"{"files":[{"root":"documents","path":"Maps/a.map"},{"root":"documents","path":"Maps/b.map"}]}"#,
        )
        .unwrap();
        let mut result = inspect(game.path(), docs.path());
        assert_eq!(result.missing_managed_map_files, 2);
        assert_eq!(result.tracked_map_files, 2);
        assert!(result.requires_repair());
        assert_eq!(result.summary(), "2 managed map files are missing");
        result.community_patch_issue = Some("Community Data Patch is missing".into());
        assert_eq!(
            result.summary(),
            "2 managed map files are missing. Community Data Patch is missing"
        );

        fs::create_dir_all(docs.path().join("Maps")).unwrap();
        fs::write(docs.path().join("Maps/a.map"), "x").unwrap();
        let one = inspect(game.path(), docs.path());
        assert_eq!(one.summary(), "1 managed map file is missing");
    }

    #[test]
    fn a_broken_map_cache_alone_does_not_require_repair() {
        let game = tempfile::tempdir().unwrap();
        let docs = tempfile::tempdir().unwrap();
        let result = inspect(game.path(), docs.path());
        assert!(result.zero_hour_map_cache.needs_repair, "cache is missing");
        assert!(!result.requires_repair());
        assert_eq!(result.summary(), "");
        let blank = IntegrityResult {
            community_patch_issue: Some("  ".into()),
            ..result
        };
        assert!(!blank.requires_repair());
    }
}
