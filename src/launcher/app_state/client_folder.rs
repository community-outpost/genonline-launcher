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

/// Finishes an interrupted update from `versions\` with no network, and turns a channel folder an
/// older launcher made as a junction into a copy, returning whether there was either.
pub fn repair_view(
    paths: &AppPaths,
    game: Game,
    game_dir: &Path,
    channel: Channel,
) -> Result<bool, crate::game::versions::ViewError> {
    use crate::game::layout::{Location, game_folder};
    use crate::game::versions;
    for location in [Location::AppData, Location::InsideRetail] {
        let root = game_folder(paths, game, location, game_dir);
        if versions::view_state(&root, game, channel) == versions::ViewState::Interrupted {
            return versions::repair_view(&root, game, channel);
        }
        if versions::copy_linked_view(&root, game, channel)? {
            return Ok(true);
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
