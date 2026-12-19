//! The bucket keys of the Zero Hour client of this system, where the launcher reads them.

use genonline_launcher::{
    delivery,
    game::detect::Game,
    platform::profile::{self, Profile},
    settings::json::Channel,
};

/// The key of the channel pointer of `channel`.
pub fn pointer_key(channel: Channel) -> String {
    delivery::pointer_key(profile::Active::CLIENT_FEED, Game::ZeroHour, channel).unwrap()
}

/// The key of the manifest of `release`.
pub fn manifest_key(release: &str) -> String {
    delivery::manifest_key(profile::Active::CLIENT_FEED, Game::ZeroHour, release).unwrap()
}
