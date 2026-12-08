use super::*;

#[test]
fn starts_checking_with_play_disabled() {
    let page = entered();
    assert_eq!(page.view(), View::Checking);
    assert!(!page.can_play());
    assert!(page.offline());
    assert!(page.stats_in_flight);
}

#[test]
fn success_goes_online_and_shows_counters() {
    let mut page = entered();
    assert!(page.reduce(stats()).is_empty());
    assert_eq!(page.view(), View::Online);
    assert!(page.can_play());
    assert!(!page.offline());
    assert_eq!(page.stats.unwrap().lobbies, 2);
    assert!(!page.stats_in_flight);
}

#[test]
fn failure_goes_unavailable_but_play_stays_available_offline() {
    let mut page = entered();
    page.reduce(stats());
    page.reduce(Event::RefreshTick);
    page.reduce(Event::StatsFailed);
    assert_eq!(page.view(), View::Unavailable);
    assert!(page.can_play());
    assert!(page.offline());
    assert!(page.stats.is_none());
}

#[test]
fn unavailable_retries_automatically_without_flashing_checking() {
    let mut page = entered();
    page.reduce(Event::StatsFailed);
    assert_eq!(page.reduce(Event::RefreshTick), [Effect::FetchStats]);
    assert_eq!(page.view(), View::Unavailable);
    page.reduce(stats());
    assert_eq!(page.view(), View::Online);
}

#[test]
fn a_tick_during_an_unfinished_request_is_ignored() {
    let mut page = entered();
    assert!(page.reduce(Event::RefreshTick).is_empty());
}

#[test]
fn game_start_hides_the_network_states_and_stops_refreshing() {
    let mut page = entered();
    page.reduce(stats());
    assert!(page.reduce(Event::GameRunning(true)).is_empty());
    assert_eq!(page.view(), View::GameRunning);
    assert!(!page.can_play());
    assert!(page.reduce(Event::RefreshTick).is_empty());
}

#[test]
fn game_exit_returns_to_checking_and_reloads() {
    let mut page = entered();
    page.reduce(stats());
    page.reduce(Event::GameRunning(true));
    let effects = page.reduce(Event::GameRunning(false));
    assert_eq!(
        effects,
        [
            Effect::RefreshHome,
            Effect::FetchStats,
            Effect::CheckLauncher
        ]
    );
    assert_eq!(page.view(), View::Checking);
    assert!(!page.can_play());
    // Repeating the same poll result does nothing.
    assert!(page.reduce(Event::GameRunning(false)).is_empty());
}

#[test]
fn a_running_retail_game_locks_the_page_until_it_exits() {
    let mut page = entered();
    page.reduce(stats());
    assert!(
        page.reduce(Event::RetailRunning(Some(RetailGame::ZeroHour)))
            .is_empty()
    );
    assert!(page.game_running);
    assert!(!page.client_running);
    assert!(!page.can_play());
    assert!(!page.options_enabled());
    // The client poll finding none of the clients keeps the lock while retail runs.
    assert!(page.reduce(Event::GameRunning(false)).is_empty());
    assert!(page.game_running);
    assert_eq!(
        page.reduce(Event::RetailRunning(None)),
        [
            Effect::RefreshHome,
            Effect::FetchStats,
            Effect::CheckLauncher
        ]
    );
    assert!(!page.game_running);
    assert_eq!(page.retail, None);
}

#[test]
fn entering_with_the_game_running_skips_the_stats_load() {
    let mut page = MainPage::default();
    let effects = page.reduce(Event::Entered { game_running: true });
    assert!(effects.is_empty());
    assert_eq!(page.view(), View::GameRunning);
    // Exit then loads.
    assert_eq!(
        page.reduce(Event::GameRunning(false)),
        [
            Effect::RefreshHome,
            Effect::FetchStats,
            Effect::CheckLauncher
        ]
    );
}

#[test]
fn a_result_arriving_while_the_game_runs_is_kept_for_later() {
    let mut page = entered();
    page.reduce(Event::GameRunning(true));
    page.reduce(stats());
    assert_eq!(page.view(), View::GameRunning);
    assert_eq!(page.network, Network::Online);
}

#[test]
fn game_exit_while_a_request_is_in_flight_does_not_start_a_second_one() {
    let mut page = entered();
    page.reduce(Event::GameRunning(true));
    // The request from before is still in flight.
    let effects = page.reduce(Event::GameRunning(false));
    assert_eq!(effects, [Effect::RefreshHome, Effect::CheckLauncher]);
}
