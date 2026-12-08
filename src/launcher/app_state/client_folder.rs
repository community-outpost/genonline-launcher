use crate::{
    game::{detect::Game, paths::AppPaths},
    settings::json::Channel,
};
use std::path::{Path, PathBuf};

/// The client folder of `channel` when it holds `genonline_<game>.exe`, else `None`.
pub(super) fn installed_client(
    paths: &AppPaths,
    game: Game,
    game_dir: &Path,
    channel: Channel,
) -> Option<PathBuf> {
    crate::game::layout::installed_client_folder(paths, game, game_dir, channel)
}

/// Finishes an interrupted update from `versions\` with no network, returning whether there was one.
pub fn repair_view(
    paths: &AppPaths,
    game: Game,
    game_dir: &Path,
    channel: Channel,
) -> Result<bool, crate::game::versions::ViewError> {
    use crate::game::layout::{Location, game_folder};
    for location in [Location::AppData, Location::InsideRetail] {
        let root = game_folder(paths, game, location, game_dir);
        if crate::game::versions::view_state(&root, game, channel)
            == crate::game::versions::ViewState::Interrupted
        {
            return crate::game::versions::repair_view(&root, game, channel);
        }
    }
    Ok(false)
}

/// The anti-cheat setup looks in the channel's client folder, which holds the protected exe, else in the retail game folder.
pub fn anticheat_folder(
    paths: &AppPaths,
    game: Game,
    game_dir: &Path,
    channel: Channel,
) -> PathBuf {
    installed_client(paths, game, game_dir, channel).unwrap_or_else(|| game_dir.to_path_buf())
}
