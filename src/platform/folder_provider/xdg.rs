//! `$XDG_DATA_HOME`, or `~/.local/share`, where the Linux game client keeps both its `genonline`
//! folder (`GenOnlineClientFile::RootFolder`) and its user data folder
//! (`GlobalData::BuildUserDataPath`). It stands in for Documents and Local AppData, so the launcher
//! finds the files the client reads.

use crate::platform::folder_provider::FolderProvider;
use std::{ffi::OsString, path::PathBuf};

pub struct XdgFolderProvider;

impl FolderProvider for XdgFolderProvider {
    fn documents(&self) -> Option<PathBuf> {
        data_home()
    }

    fn local_app_data(&self) -> Option<PathBuf> {
        data_home()
    }
}

fn data_home() -> Option<PathBuf> {
    data_home_from(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME"))
}

/// An empty or relative variable counts as unset, as the XDG specification says. The client still
/// takes a relative one as it is.
fn data_home_from(data_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let set = |value: Option<OsString>| value.map(PathBuf::from).filter(|path| path.is_absolute());
    set(data_home).or_else(|| set(home).map(|home| home.join(".local").join("share")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_data_home_is_xdg_data_home_else_local_share() {
        let some = |value: &str| Some(OsString::from(value));
        let local_share = Some(PathBuf::from("/home/x/.local/share"));
        assert_eq!(
            data_home_from(some("/data"), some("/home/x")),
            Some(PathBuf::from("/data"))
        );
        assert_eq!(data_home_from(None, some("/home/x")), local_share);
        assert_eq!(data_home_from(some(""), some("/home/x")), local_share);
        assert_eq!(
            data_home_from(some("relative"), some("/home/x")),
            local_share
        );
        assert_eq!(data_home_from(None, some("")), None);
        assert_eq!(data_home_from(None, None), None);
    }
}
