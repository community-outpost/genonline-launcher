//! The installed catalog items: the folders directly in `mods\` that hold a `catalog.json`
//! record. Only such a folder is ever deleted; `custom\` is never touched.

use super::{CatalogError, Item, Kind, feed::Catalog, install::Running};
use crate::{
    game::{layout, profiles::is_entry_name},
    platform::fsutil,
};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// The record of an installed version, beside its files.
pub const RECORD: &str = "catalog.json";
/// Enough to list [`super::install::MAX_ENTRIES`] files.
const RECORD_LIMIT: u64 = 32 * 1024 * 1024;

/// One file of an installed item, as its record lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFile {
    /// Its path below the item's folder, with `/`.
    pub name: String,
    /// Its path below the bucket folder it came from, which differs when it was renamed or moved
    /// out of a wrapper folder. `None` for a file of an archive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    pub size: u64,
    /// 32 lower case hex digits.
    pub md5: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    /// `<slug>@<version>`, the folder name and the profile entry.
    pub id: String,
    pub folder: PathBuf,
    pub item: Item,
}

/// The installed item `id`: a plain folder of `mods\` whose record names it.
pub fn find(game_folder: &Path, id: &str) -> Option<Installed> {
    if !is_entry_name(id) || id.starts_with('.') || fsutil::is_device_name(id) {
        return None;
    }
    let mods = layout::mods_dir(game_folder);
    let folder = mods.join(id);
    let plain = |path: &Path| fsutil::is_reparse_point(path).is_ok_and(|link| !link);
    if !plain(&mods) || !plain(&folder) || !folder.is_dir() {
        return None;
    }
    let record = folder.join(RECORD);
    if !plain(&record) {
        return None;
    }
    let item: Item =
        serde_json::from_slice(&fsutil::read_limited(&record, RECORD_LIMIT).ok()?).ok()?;
    (item.id() == id).then(|| Installed {
        id: id.to_owned(),
        folder,
        item,
    })
}

/// Writes the record of `item` and its `files` into `folder`.
pub(super) fn write_record(folder: &Path, item: &Item, files: &[SavedFile]) -> io::Result<()> {
    #[derive(Serialize)]
    struct Record<'a> {
        #[serde(flatten)]
        item: &'a Item,
        files: &'a [SavedFile],
    }
    let record = serde_json::to_vec_pretty(&Record { item, files }).map_err(io::Error::other)?;
    fsutil::atomic_write(&folder.join(RECORD), &record)
}

/// The files the record in `folder` lists. `None` for a record of an older launcher, which lists
/// none.
pub(super) fn saved_files(folder: &Path) -> Option<Vec<SavedFile>> {
    #[derive(Deserialize)]
    struct Record {
        files: Option<Vec<SavedFile>>,
    }
    let record = fsutil::read_limited(&folder.join(RECORD), RECORD_LIMIT).ok()?;
    serde_json::from_slice::<Record>(&record).ok()?.files
}

/// Every installed item, sorted by id.
pub fn list_installed(game_folder: &Path) -> Vec<Installed> {
    let mut found: Vec<Installed> = fs::read_dir(layout::mods_dir(game_folder))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| find(game_folder, &entry.file_name().to_string_lossy()))
        .collect();
    found.sort_by(|a, b| a.id.cmp(&b.id));
    found
}

/// Deletes the installed item `id`. Anything that is not a catalog folder of `mods\` is refused.
/// So is one that is being installed or checked.
pub fn delete(game_folder: &Path, id: &str) -> Result<(), CatalogError> {
    let _running = Running::start(game_folder, id)?;
    let installed =
        find(game_folder, id).ok_or_else(|| CatalogError::NotInstalled(id.to_owned()))?;
    // `remove_dir_all` does not follow links, so nothing outside the folder goes.
    fs::remove_dir_all(&installed.folder)?;
    Ok(())
}

/// The catalog's version of an installed item when it differs from the installed one, which the
/// UI offers as an update. Nothing checks for it on its own.
pub fn available_update<'a>(catalog: &'a Catalog, installed: &Installed) -> Option<&'a Item> {
    catalog
        .find(&installed.item)
        .filter(|item| item.id() != installed.id)
}

/// The folders of the profile's catalog entries that are installed, in `data.include` order:
/// add-ons and patches first, then mods, each in the profile's order. Entries that are not
/// installed are named in the second list.
pub fn resolve(game_folder: &Path, entries: &[String]) -> (Vec<String>, Vec<String>) {
    let mut extras = Vec::new();
    let mut mods = Vec::new();
    let mut missing = Vec::new();
    for entry in entries {
        match find(game_folder, entry) {
            Some(installed) => {
                let path = installed.folder.to_string_lossy().into_owned();
                if installed.item.kind == Kind::Mod {
                    mods.push(path);
                } else {
                    extras.push(path);
                }
            }
            None => missing.push(entry.clone()),
        }
    }
    extras.extend(mods);
    (extras, missing)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn item(kind: Kind, name: &str, version: &str) -> Item {
        Item {
            kind,
            name: name.to_owned(),
            version: version.to_owned(),
            parent: None,
            manifest_url: "https://example.test/m.yaml".into(),
            download_link: None,
            image: None,
            discord: None,
            moddb: None,
            news: None,
            support: None,
            s3: None,
            deprecated: false,
        }
    }

    /// Puts `item` into `mods\` as an install would.
    pub(crate) fn place(game_folder: &Path, item: &Item) -> PathBuf {
        let folder = layout::mods_dir(game_folder).join(item.id());
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("a.big"), "BIGF").unwrap();
        fs::write(folder.join(RECORD), serde_json::to_vec(item).unwrap()).unwrap();
        folder
    }

    #[test]
    fn only_recorded_folders_are_listed_and_deleted() {
        let game = tempfile::tempdir().unwrap();
        let rotr = item(Kind::Mod, "Rise Of The Reds", "1.87");
        let folder = place(game.path(), &rotr);
        let mods = layout::mods_dir(game.path());
        // A folder without a record, one whose record names another item, the staging folder
        // and the player's `custom\` are not catalog items.
        fs::create_dir_all(mods.join("stray@1")).unwrap();
        fs::create_dir_all(mods.join("other@1")).unwrap();
        fs::write(
            mods.join("other@1").join(RECORD),
            serde_json::to_vec(&rotr).unwrap(),
        )
        .unwrap();
        fs::create_dir_all(layout::mods_staging_dir(game.path())).unwrap();
        let custom = layout::custom_dir(game.path()).join("mine@1");
        fs::create_dir_all(&custom).unwrap();
        fs::write(custom.join(RECORD), serde_json::to_vec(&rotr).unwrap()).unwrap();

        let listed = list_installed(game.path());
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "rise-of-the-reds@1.87");
        assert_eq!(listed[0].item, rotr);

        for refused in [
            "stray@1",
            "other@1",
            ".staging",
            "..",
            "..\\custom\\mine@1",
            "../custom/mine@1",
            "C:\\Windows",
            "",
            "CON",
            "nul.x@1",
        ] {
            assert!(
                matches!(
                    delete(game.path(), refused),
                    Err(CatalogError::NotInstalled(_))
                ),
                "{refused}"
            );
        }
        assert!(mods.join("stray@1").exists() && custom.exists());
        delete(game.path(), "rise-of-the-reds@1.87").unwrap();
        assert!(!folder.exists());
        assert!(list_installed(game.path()).is_empty());
    }

    #[test]
    fn a_linked_mod_folder_is_not_deleted() {
        let game = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let rotr = item(Kind::Mod, "Rise Of The Reds", "1.87");
        let real = place(outside.path(), &rotr);
        let mods = layout::mods_dir(game.path());
        fs::create_dir_all(&mods).unwrap();
        if !crate::updater::testkit::make_dir_link(&mods.join(rotr.id()), &real) {
            eprintln!("skipped: cannot create a directory junction here");
            return;
        }
        assert!(delete(game.path(), &rotr.id()).is_err());
        assert!(real.join("a.big").exists());
    }

    #[test]
    fn add_ons_and_patches_come_before_mods_and_missing_ones_are_named() {
        let game = tempfile::tempdir().unwrap();
        let rotr = item(Kind::Mod, "Rise Of The Reds", "1.87");
        let hud = item(Kind::Addon, "HUD", "1");
        let fix = item(Kind::Patch, "Fix", "2");
        let (rotr_folder, hud_folder, fix_folder) = (
            place(game.path(), &rotr),
            place(game.path(), &hud),
            place(game.path(), &fix),
        );
        let entries = [rotr.id(), "gone@1".to_owned(), fix.id(), hud.id()];
        let (include, missing) = resolve(game.path(), &entries);
        let path = |folder: &PathBuf| folder.to_string_lossy().into_owned();
        assert_eq!(
            include,
            [path(&fix_folder), path(&hud_folder), path(&rotr_folder)]
        );
        assert_eq!(missing, ["gone@1"]);
    }

    #[test]
    fn a_different_catalog_version_is_an_update() {
        let game = tempfile::tempdir().unwrap();
        let old = item(Kind::Mod, "Rise Of The Reds", "1.86");
        place(game.path(), &old);
        let installed = &list_installed(game.path())[0];
        let mut catalog = Catalog::default();
        assert_eq!(available_update(&catalog, installed), None);
        catalog
            .items
            .push(item(Kind::Mod, "Rise of the Reds", "1.87"));
        assert_eq!(
            available_update(&catalog, installed).unwrap().version,
            "1.87"
        );
        catalog.items[0].version = "1.86".into();
        assert_eq!(available_update(&catalog, installed), None);
    }
}
