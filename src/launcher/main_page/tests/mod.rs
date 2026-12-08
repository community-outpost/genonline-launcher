use super::*;
use crate::{
    online::api::BasicStats,
    platform::vcruntime::RuntimeAction,
    updater::{
        Progress,
        selfupdate::{FailureKind, Version},
    },
};

mod client_check;
mod launcher_update;
mod network;
mod runtime;

pub(super) fn stats() -> Event {
    Event::StatsSucceeded {
        stats: BasicStats {
            players: 10,
            lobbies: 2,
        },
        protocol_label: "HTTP/2.0 · primary".into(),
        latency_ms: 40,
    }
}

pub(super) fn entered() -> MainPage {
    let mut page = MainPage::default();
    assert_eq!(
        page.reduce(Event::Entered {
            game_running: false
        }),
        [Effect::FetchStats, Effect::CheckLauncher]
    );
    assert!(page.reduce(Event::LauncherChecked(None)).is_empty());
    page
}

pub(super) fn v(text: &str) -> Version {
    Version::parse(text).unwrap()
}

/// Entered, online, with the launcher check still running.
pub(super) fn checking_launcher() -> MainPage {
    let mut page = MainPage::default();
    assert_eq!(
        page.reduce(Event::Entered {
            game_running: false
        }),
        [Effect::FetchStats, Effect::CheckLauncher]
    );
    page.reduce(stats());
    page
}
