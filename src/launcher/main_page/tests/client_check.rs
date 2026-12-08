use super::*;

#[test]
fn a_client_update_answer_is_kept_only_for_its_game_and_channel() {
    use crate::{game::detect::Game, settings::json::Channel};
    let mut check = ClientUpdateCheck::default();
    let first = check.start();
    let second = check.start();
    // A late answer of an earlier check is dropped.
    check.finish(first, Game::ZeroHour, Channel::Test, Ok(Some("old")));
    assert_eq!(check.get(Game::ZeroHour, Channel::Test), None);
    check.finish(second, Game::ZeroHour, Channel::Test, Ok(Some("new")));
    assert_eq!(check.get(Game::ZeroHour, Channel::Test), Some(&"new"));
    assert_eq!(check.get(Game::ZeroHour, Channel::Live), None);
    assert_eq!(check.get(Game::Generals, Channel::Test), None);
    // A channel switch clears it and drops the answer still on its way.
    let pending = check.start();
    check.clear();
    assert_eq!(check.get(Game::ZeroHour, Channel::Test), None);
    check.finish(pending, Game::ZeroHour, Channel::Test, Ok(Some("late")));
    assert_eq!(check.get(Game::ZeroHour, Channel::Test), None);
}

#[test]
fn a_play_click_during_a_client_check_waits_for_it() {
    use crate::{game::detect::Game, settings::json::Channel};
    let (game, channel) = (Game::ZeroHour, Channel::Live);
    let mut check = ClientUpdateCheck::default();
    // No check runs: the click starts the game at once.
    assert!(!check.press_play());
    let first = check.start();
    assert!(check.checking());
    assert!(check.press_play());
    assert!(check.waiting());
    // Nothing found: the waiting click starts the game.
    check.finish(first, game, channel, Ok(None::<&str>));
    assert_eq!(check.next(game, channel, true, true), ClientNext::Launch);
    assert!(!check.waiting());
    assert_eq!(check.next(game, channel, true, true), ClientNext::Nothing);
    // An update found with auto-update on installs first, then the game starts.
    let second = check.start();
    assert!(check.press_play());
    check.finish(second, game, channel, Ok(Some("new")));
    assert_eq!(
        check.next(game, channel, true, true),
        ClientNext::Install { then_play: true }
    );
    // With auto-update off the waiting click starts the installed game.
    let third = check.start();
    assert!(check.press_play());
    check.finish(third, game, channel, Ok(Some("new")));
    assert_eq!(check.next(game, channel, false, true), ClientNext::Launch);
    // No click: a found update installs by itself only when an install may start.
    assert_eq!(
        check.next(game, channel, true, true),
        ClientNext::Install { then_play: false }
    );
    assert_eq!(check.next(game, channel, true, false), ClientNext::Nothing);
    assert_eq!(check.next(game, channel, false, true), ClientNext::Nothing);
    // The time budget runs out: the click starts the game without the answer.
    check.start();
    assert!(check.press_play());
    assert_eq!(check.next(game, channel, true, true), ClientNext::Nothing);
    assert!(check.give_up_waiting());
    assert!(!check.give_up_waiting());
}

#[test]
fn a_channel_that_needs_a_newer_launcher_blocks_online_play_until_a_check_answers() {
    use crate::{game::detect::Game, settings::json::Channel};
    let (game, channel) = (Game::ZeroHour, Channel::Live);
    let mut check = ClientUpdateCheck::default();
    let first = check.start();
    check.finish(first, game, channel, Ok(Some("new")));
    let second = check.start();
    assert!(check.press_play());
    check.finish(second, game, channel, Err(CheckFailure::NewerLauncher));
    assert!(check.newer_launcher(game, channel));
    assert!(!check.newer_launcher(Game::Generals, channel));
    assert!(!check.newer_launcher(game, Channel::Test));
    // It is no failed check, and the release found before cannot be installed.
    assert!(!check.failed());
    assert_eq!(check.get(game, channel), None);
    // The click that waited starts the game, which then starts offline.
    assert_eq!(check.next(game, channel, true, true), ClientNext::Launch);
    assert!(!check.waiting());
    let third = check.start();
    check.finish(third, game, channel, Ok(None));
    assert!(!check.newer_launcher(game, channel));
    let fourth = check.start();
    check.finish(fourth, game, channel, Err(CheckFailure::NewerLauncher));
    check.clear();
    assert!(!check.newer_launcher(game, channel));
}

#[test]
fn a_failed_client_check_is_shown_until_the_next_one_answers() {
    use crate::{game::detect::Game, settings::json::Channel};
    let (game, channel) = (Game::ZeroHour, Channel::Test);
    let mut check = ClientUpdateCheck::default();
    let first = check.start();
    check.finish(first, game, channel, Ok(Some("new")));
    let second = check.start();
    check.finish(second, game, channel, Err(CheckFailure::Failed));
    assert!(check.failed());
    assert!(!check.checking());
    // The update found before stays offered.
    assert_eq!(check.get(game, channel), Some(&"new"));
    let third = check.start();
    check.finish(third, game, channel, Ok(None));
    assert!(!check.failed());
    assert_eq!(check.get(game, channel), None);
    let fourth = check.start();
    check.finish(fourth, game, channel, Err(CheckFailure::Failed));
    check.clear();
    assert!(!check.failed());
}
