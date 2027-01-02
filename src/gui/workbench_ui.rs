//! The Workbench page: lists the player's own mods (the `custom\` folder of the rail game) and
//! the store items of the rail game for its active profile, saves Install, Remove and the load
//! order into that profile (plugins into the shared choices), and syncs the game folders off the
//! UI thread. The standard profile never changes: a change made while it is active is offered as
//! a new profile. Adding a mod only copies it into `custom\`, refusing a name that is there.

use super::shared::{State, set_text};
use genonline_launcher::{
    content::{
        catalog::{self, Catalog, CatalogError, Installed, Kind},
        library,
    },
    delivery::packs::{self, PackKind},
    game::{
        datapacks, layout, patch_pack,
        profiles::{
            self, AddError, CustomEntry, ExcludeError, GameProfiles, Profile, ProfileError,
            UNMODDED_ID,
        },
        store::{self, Choices, EosNeed, Item, Targets, Wanted},
    },
    launcher::app_state::{self, Game},
    platform::{
        file_drop::DropEvent,
        log,
        profile::{self, Profile as _},
        recycle_bin::RecycleBin,
        shell,
    },
    settings::{
        client,
        json::{Channel, is_easy_anticheat_value},
    },
    text, tr,
    ui::*,
    updater::Cancel,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
};

const AREA: &str = "Workbench";
/// The launcher view of the rail's + page, which installs total conversions.
pub const STORE_VIEW: i32 = 5;
/// The launcher view of a rail tile's Add-ons page.
pub const ADDONS_VIEW: i32 = 6;
/// What an offer of one of your mods starts with, which no store name has.
const MOD_OFFER: &str = "custom\\";
/// What an offer of a community mod starts with, before its catalog id.
const CATALOG_OFFER: &str = "catalog\\";

/// What a sync or a listing needs, owned so it can move to a background thread.
struct Setup {
    game: genonline_launcher::game::detect::Game,
    channel: Channel,
    game_folder: Option<PathBuf>,
    maps: PathBuf,
    records: PathBuf,
    choices: PathBuf,
    eos: EosNeed,
    delivery: genonline_launcher::settings::config::Delivery,
    profiles: GameProfiles,
}

impl Setup {
    fn targets(&self) -> Targets<'_> {
        Targets {
            game: self.game,
            channel: self.channel,
            game_folder: self.game_folder.as_deref(),
            maps_dir: &self.maps,
            map_records: &self.records,
            eos: self.eos,
        }
    }

    /// Runs `with` on what the active profile and every profile of the game ask for.
    fn wanted<T>(&self, with: impl FnOnce(&Wanted) -> T) -> T {
        let (profile, in_use) = (
            self.profiles.active_profile(),
            self.profiles.addons_in_use(),
        );
        let choices = Choices::read(&self.choices);
        with(&Wanted {
            profile: &profile,
            addons_in_use: &in_use,
            choices: &choices,
        })
    }
}

fn setup(state: &State) -> Option<(Setup, tokio::runtime::Handle)> {
    let s = state.borrow();
    let launcher = s.launcher.as_ref()?;
    let game = launcher.game;
    let client_json = s.paths.client_json();
    let anticheat = client::read_client_anticheat(&client_json);
    let locked = is_easy_anticheat_value(&anticheat);
    let eos = EosNeed {
        needed: client::eos_p2p_effective(&anticheat, client::read_eos_p2p(&client_json)),
        locked,
    };
    Some((
        Setup {
            game,
            channel: launcher.delivery_channel(),
            game_folder: layout::installed_folder(&s.paths, game, launcher.retail_dir()),
            maps: library::user_data(s.paths.documents_data(), game).join("Maps"),
            records: s.paths.map_pack_records(game),
            choices: s.paths.store_choices(),
            eos,
            delivery: s.updater.delivery.clone(),
            profiles: launcher.profiles(),
        },
        s.runtime.clone(),
    ))
}

fn kind_label(kind: PackKind, language: text::i18n::Language) -> &'static str {
    match kind {
        PackKind::Maps => tr!(language, "Map pack"),
        PackKind::Addon => tr!(language, "Add-on"),
        PackKind::Plugin => tr!(language, "Plugin"),
        PackKind::Data => tr!(language, "Data pack"),
    }
}

/// The kind a row carries back to `toggle`, which is not shown.
fn kind_code(kind: PackKind) -> &'static str {
    match kind {
        PackKind::Maps => "maps",
        PackKind::Addon => "addon",
        PackKind::Plugin => "plugin",
        PackKind::Data => "data",
    }
}

/// Whether a row belongs to one channel: the community patch and the plugins install into the
/// channel's client, while add-ons and map packs are the game's, the same on Live and Test.
fn on_channel(row: &WorkbenchRow) -> bool {
    row.kind == kind_code(PackKind::Plugin) || row.name == datapacks::COMMUNITY_PATCH
}

fn rows(items: &[Item], language: text::i18n::Language) -> Vec<WorkbenchRow> {
    let loaded = items.iter().filter(|item| item.order.is_some()).count();
    items
        .iter()
        .map(|item| {
            let detail = format!("{} · {}", kind_label(item.kind, language), item.release);
            let detail = match item.order {
                Some(order) => format!(
                    "{detail} · {}",
                    tr!(
                        language,
                        "Loads {place} of {count}",
                        place = order + 1,
                        count = loaded
                    )
                ),
                None => detail,
            };
            let patch = item.name == datapacks::COMMUNITY_PATCH;
            WorkbenchRow {
                name: item.name.clone().into(),
                kind: kind_code(item.kind).into(),
                title: if patch {
                    tr!(language, "Community patch").into()
                } else {
                    item.title.clone().into()
                },
                summary: if patch && item.summary.is_empty() {
                    tr!(
                        language,
                        "Community-maintained bug fixes and multiplayer balance updates."
                    )
                    .into()
                } else {
                    item.summary.clone().into()
                },
                detail: detail.into(),
                installed: item.installed,
                locked: item.locked,
                earlier: item.order.is_some_and(|order| order > 0),
                later: item.order.is_some_and(|order| order + 1 < loaded),
                nested: false,
            }
        })
        .collect()
}

/// Shows the active playset of the rail game, which the home names over the game version, without
/// listing the store items.
pub fn show_playset(ui: &App, state: &State) {
    // The rail's mods, the home's add-ons and the home of a mod follow the playset.
    show_mods(ui, state);
    show_patch_releases(ui, state);
    show_excludes(ui, state);
}

/// The active playset's exclude patterns.
fn show_excludes(ui: &App, state: &State) {
    let Some(profile) = state
        .borrow()
        .launcher
        .as_ref()
        .map(|launcher| launcher.profiles().active_profile())
    else {
        return;
    };
    let patterns: Vec<SharedString> = profile.exclude.iter().map(SharedString::from).collect();
    ui.global::<Workbench>()
        .set_excludes(ModelRc::new(VecModel::from(patterns)));
}

/// Adds an exclude pattern to the active playset, or says why it is refused. On the standard
/// playset the pattern starts a new playset, as every other change there does. Play writes the
/// patterns, so nothing is synced.
pub fn add_exclude(ui: &App, state: &State, text: &str) {
    let language = state.borrow().session.language;
    let page = ui.global::<Workbench>();
    let Some(all) = state.borrow().launcher.as_ref().map(|l| l.profiles()) else {
        return;
    };
    let mut check = all.active_profile();
    if let Err(why) = check.add_exclude(text) {
        page.set_exclude_error(
            match why {
                ExcludeError::Empty => "",
                ExcludeError::Character => {
                    tr!(language, "A path cannot hold < > \" or |.")
                }
                ExcludeError::Path => tr!(language, "Give a path after game: or user:."),
                ExcludeError::Listed => tr!(language, "That pattern is already excluded."),
            }
            .into(),
        );
        return;
    }
    page.set_exclude_error(SharedString::default());
    let new_name = (check.id == UNMODDED_ID).then(|| new_profile_name(state, &all));
    let text = text.to_owned();
    if save_profiles(ui, state, |all| {
        if let Some(name) = &new_name {
            all.create_from_active(name);
        }
        all.edit_active(|profile| {
            let _ = profile.add_exclude(&text);
        })
    }) {
        show_playset(ui, state);
    }
}

/// Takes the active playset's exclude pattern at `index` out.
pub fn remove_exclude(ui: &App, state: &State, index: i32) {
    let Ok(index) = usize::try_from(index) else {
        return;
    };
    if save_profiles(ui, state, |all| {
        all.edit_active(|profile| profile.remove_exclude(index))
    }) {
        show_playset(ui, state);
    }
}

/// The community patch releases the Test channel can pick from: the feed's release first, then
/// the other releases on disk, newest first. With them the release picked now, if any. `None` on
/// Live, which always loads the feed's release.
fn patch_releases(state: &State) -> Option<(Vec<String>, Option<String>)> {
    let s = state.borrow();
    let launcher = s.launcher.as_ref()?;
    let channel = launcher.delivery_channel();
    if channel != Channel::Test {
        return None;
    }
    let folder = launcher.patch_pack_folder(&s.paths)?;
    let cache = s.paths.community_patch_cache();
    let feed = patch_pack::channel_release(&cache, channel);
    let mut releases: Vec<String> = feed.iter().cloned().collect();
    releases.extend(
        datapacks::installed_versions(&folder, datapacks::COMMUNITY_PATCH)
            .into_iter()
            .filter(|version| Some(version) != feed.as_ref()),
    );
    Some((releases, patch_pack::picked_release(&cache, channel)))
}

/// Fills the patch row's release picker, which stays hidden with fewer than two releases.
pub fn show_patch_releases(ui: &App, state: &State) {
    let language = state.borrow().session.language;
    let page = ui.global::<Workbench>();
    let (releases, picked) = patch_releases(state).unwrap_or_default();
    let pick = picked
        .and_then(|picked| releases.iter().position(|release| *release == picked))
        .unwrap_or(0);
    let options: Vec<SharedString> = releases
        .iter()
        .enumerate()
        .map(|(index, release)| match index {
            0 => tr!(language, "{release} (recommended)", release).into(),
            _ => release.as_str().into(),
        })
        .collect();
    page.set_patch_releases(ModelRc::new(VecModel::from(options)));
    page.set_patch_pick(pick as i32);
}

/// Loads the release `index` of the picker on the Test channel; the first, the feed's, clears
/// the pick so the channel follows its feed again.
pub fn pick_patch(ui: &App, state: &State, index: i32) {
    let Some((releases, _)) = patch_releases(state) else {
        return;
    };
    let Some(release) = usize::try_from(index).ok().and_then(|i| releases.get(i)) else {
        return;
    };
    let cache = state.borrow().paths.community_patch_cache();
    let pick = (index > 0).then_some(release.as_str());
    match patch_pack::pick_release(&cache, Channel::Test, pick) {
        Ok(()) => log::info(
            AREA,
            &format!("The Test channel loads community patch {release}"),
        ),
        Err(error) => log::warning(AREA, &format!("Could not save the patch release: {error}")),
    }
    show_patch_releases(ui, state);
    crate::gui::options_ui::patch_selection_changed(ui, state);
}

/// Lists the store items again, which the page shows once they arrive. A listing that fails
/// empties the page, so no row of the game shown before stays there to be changed.
pub fn refresh(ui: &App, state: &State) {
    let Some((setup, runtime)) = setup(state) else {
        return;
    };
    let language = state.borrow().session.language;
    // The channel and the client may have changed since start-up: the channel section and the
    // patch picker follow them each time the page opens.
    show_mods(ui, state);
    show_patch_releases(ui, state);
    show_excludes(ui, state);
    let page = ui.global::<Workbench>();
    page.set_test_channel(setup.channel == Channel::Test);
    page.set_offers_test(ui.get_has_test_client());
    let task = runtime.spawn_blocking(move || {
        let (bucket, keys) = packs::configured(&setup.delivery).map_err(|e| e.to_string())?;
        setup
            .wanted(|wanted| store::items(&bucket, &keys, &setup.targets(), wanted))
            .map_err(|error| error.to_string())
    });
    let weak = ui.as_weak();
    let _ = slint::spawn_local(async move {
        let listed = task.await.unwrap_or_else(|error| Err(error.to_string()));
        let Some(ui) = weak.upgrade() else { return };
        let page = ui.global::<Workbench>();
        match listed {
            Ok(items) => {
                page.set_message(if items.is_empty() {
                    tr!(language, "Nothing is on offer yet.").into()
                } else {
                    SharedString::default()
                });
                let (map_packs, addons): (Vec<_>, Vec<_>) = rows(&items, language)
                    .into_iter()
                    .partition(|row| row.kind == kind_code(PackKind::Maps));
                let (channel, addons): (Vec<_>, Vec<_>) = addons.into_iter().partition(on_channel);
                page.set_channel_rows(ModelRc::new(VecModel::from(channel)));
                let (on, offered): (Vec<_>, Vec<_>) =
                    map_packs.into_iter().partition(|row| row.installed);
                page.set_rows(ModelRc::new(VecModel::from(addons)));
                page.set_map_packs(ModelRc::new(VecModel::from(on)));
                page.set_map_offers(ModelRc::new(VecModel::from(offered)));
            }
            Err(why) => {
                log::warning(AREA, &format!("Could not list the store: {why}"));
                page.set_message(set_text(tr!(
                    language,
                    "The add-on store could not be reached ({why}).",
                    why
                )));
                page.set_rows(ModelRc::default());
                page.set_channel_rows(ModelRc::default());
                page.set_map_packs(ModelRc::default());
                page.set_map_offers(ModelRc::default());
            }
        }
    });
}

/// Installs, updates and removes the store items of the rail game off the UI thread, then lists
/// the page again. Runs at start, after a change and after a client install, where `then_play`
/// starts the game once the plugins of the new release are in place.
pub fn spawn_sync(ui: &App, state: &State, then_play: bool) {
    let Some((setup, runtime)) = setup(state) else {
        return;
    };
    ui.global::<Workbench>().set_busy(true);
    let task = runtime.spawn_blocking(move || {
        let (bucket, keys) = packs::configured(&setup.delivery)?;
        setup.wanted(|wanted| store::sync(&bucket, &keys, &setup.targets(), wanted, &Cancel::new()))
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let synced = task.await;
        let Some(ui) = weak.upgrade() else { return };
        ui.global::<Workbench>().set_busy(false);
        match synced {
            Ok(Ok(synced)) => {
                if !synced.installed.is_empty() || !synced.removed.is_empty() {
                    log::info(
                        AREA,
                        &format!(
                            "Installed {:?}, removed {:?}",
                            synced.installed, synced.removed
                        ),
                    );
                }
            }
            Ok(Err(error)) => log::warning(AREA, &format!("Could not sync the store: {error}")),
            Err(error) => log::warning(AREA, &format!("The store sync stopped: {error}")),
        }
        refresh(&ui, &state);
        if then_play {
            super::play::start_game(&ui, &state);
        }
    });
}

/// Saves a change of the game's profiles, then syncs the folders and lists the page again.
fn change_profiles(
    ui: &App,
    state: &State,
    change: impl FnOnce(&mut GameProfiles) -> Result<(), ProfileError>,
) {
    if save_profiles(ui, state, change) {
        spawn_sync(ui, state, false);
    }
}

/// Saves a change of the game's profiles and reports whether it was saved. It may have solved the
/// mod problem that stopped the last Play, so the home drops that.
fn save_profiles(
    ui: &App,
    state: &State,
    change: impl FnOnce(&mut GameProfiles) -> Result<(), ProfileError>,
) -> bool {
    let paths = state.borrow().paths.clone();
    let saved = {
        let mut s = state.borrow_mut();
        let Some(launcher) = s.launcher.as_mut() else {
            return false;
        };
        launcher.update_profiles(&paths, change)
    };
    if let Err(error) = &saved {
        log::error(AREA, "Could not save the profile", error);
        return false;
    }
    state
        .borrow_mut()
        .home_error
        .take_if(|error| error.fix == text::LaunchFix::Mod);
    super::home::apply_home_view(ui, &state.borrow());
    true
}

/// Saves a change of the playset's own mods, which needs no download: the picker, the mods and
/// the home's note follow at once.
fn change_mods(
    ui: &App,
    state: &State,
    change: impl FnOnce(&mut GameProfiles) -> Result<(), ProfileError>,
) {
    if !save_profiles(ui, state, change) {
        return;
    }
    show_playset(ui, state);
    show_mods(ui, state);
}

/// The row `name` of any list the pages show: the add-ons, the channel's community patch and
/// plugins, the Maps page's map packs, and the community mods of the game's card and of a mod's
/// page. A switch whose row is not found does nothing.
fn row(ui: &App, name: &str) -> Option<WorkbenchRow> {
    let page = ui.global::<Workbench>();
    [
        page.get_rows(),
        page.get_channel_rows(),
        page.get_map_packs(),
        page.get_map_offers(),
        page.get_community(),
        page.get_mod_addons(),
    ]
    .into_iter()
    .flat_map(|rows| {
        (0..slint::Model::row_count(&rows)).filter_map(move |i| slint::Model::row_data(&rows, i))
    })
    .find(|row| row.name == name)
}

/// Turns the row's item on or off in `profile`, which add-ons, map packs and the community patch
/// live in.
fn flip(profile: &mut Profile, row: &WorkbenchRow) {
    match row.kind.as_str() {
        "addon" => profile.set_addon(&row.name, !row.installed),
        "maps" => profile.set_map(&row.name, !row.installed),
        "data" => profile.set_community_patch(!row.installed),
        _ => {}
    }
}

/// The name of the next new playset (a profile in the code), "Playset 2" after the built-in one.
fn new_profile_name(state: &State, profiles: &GameProfiles) -> String {
    let language = state.borrow().session.language;
    tr!(
        language,
        "Playset {number}",
        number = profiles.next_number()
    )
}

/// Install or Remove. A plugin is a shared choice. An add-on or a map pack changes the active
/// profile, and while the standard profile is active the page offers a new profile instead.
pub fn toggle(ui: &App, state: &State, name: &str) {
    let Some((setup, _)) = setup(state) else {
        return;
    };
    let Some(row) = row(ui, name).filter(|row| !row.locked) else {
        return;
    };
    log::info(
        AREA,
        &format!(
            "{name}: {}",
            if row.installed { "remove" } else { "install" }
        ),
    );
    if row.kind == "plugin" {
        let mut choices = Choices::read(&setup.choices);
        choices.set(setup.game, name, PackKind::Plugin, !row.installed);
        if let Err(error) = choices.write(&setup.choices) {
            log::error(AREA, "Could not save the choice", &error);
            return;
        }
        spawn_sync(ui, state, false);
        return;
    }
    if setup.profiles.active_profile().id == UNMODDED_ID {
        accept_offer(ui, state, name);
        return;
    }
    change_profiles(ui, state, |all| {
        all.edit_active(|profile| flip(profile, &row))
    });
}

/// A change made while the standard profile is active: a new profile with the change becomes the
/// game's active one, so the standard profile never changes.
fn accept_offer(ui: &App, state: &State, name: &str) {
    if let Some(id) = name.strip_prefix(CATALOG_OFFER) {
        let Some(all) = state.borrow().launcher.as_ref().map(|l| l.profiles()) else {
            return;
        };
        set_catalog(ui, state, id, true, Some(new_profile_name(state, &all)));
        return;
    }
    if let Some(entry) = name.strip_prefix(MOD_OFFER) {
        let Some(all) = state.borrow().launcher.as_ref().map(|l| l.profiles()) else {
            return;
        };
        let profile_name = new_profile_name(state, &all);
        change_mods(ui, state, |all| {
            all.create_from_active(&profile_name);
            all.edit_active(|profile| profile.set_entry(entry, true))
        });
        return;
    }
    let (Some((setup, _)), Some(row)) = (setup(state), row(ui, name)) else {
        return;
    };
    let profile_name = new_profile_name(state, &setup.profiles);
    change_profiles(ui, state, |all| {
        all.create_from_active(&profile_name);
        all.edit_active(|profile| flip(profile, &row))
    });
}

/// Moves an add-on `steps` places in the active profile: below 0 earlier (it wins more).
pub fn move_addon(ui: &App, state: &State, name: &str, steps: i32) {
    change_profiles(ui, state, |all| {
        all.edit_active(|profile| {
            for _ in 0..steps.unsigned_abs() {
                profile.move_addon(name, steps < 0);
            }
        })
    });
}

/// The game folder whose `custom\` holds your mods: the one of the client Play runs, else the one
/// with an installed client.
fn mods_folder(state: &State) -> Option<PathBuf> {
    let s = state.borrow();
    let launcher = s.launcher.as_ref()?;
    launcher
        .patch_pack_folder(&s.paths)
        .or_else(|| layout::installed_folder(&s.paths, launcher.game, launcher.retail_dir()))
}

/// Your mods: the playset's entries in load order, those gone from `custom\` among them, which
/// can only be turned off, then the folder's other entries in name order. An entry that is on
/// shows its place in the playset's load order, the same order Play writes.
fn mod_rows(
    listed: &[CustomEntry],
    profile: &Profile,
    missing: &[String],
    language: text::i18n::Language,
) -> Vec<WorkbenchRow> {
    let count = profile.entries.len();
    // The loaded ones in load order, so a move or a drag shows where the mod now loads, then
    // the rest of the folder by name.
    let off = listed
        .iter()
        .map(|entry| &entry.name)
        .filter(|name| !profile.entries.contains(name));
    profile
        .entries
        .iter()
        .chain(off)
        .map(|name| {
            let order = profile.entries.iter().position(|entry| entry == name);
            WorkbenchRow {
                name: name.into(),
                kind: "custom".into(),
                title: name.into(),
                summary: if missing.contains(name) {
                    tr!(language, "Missing from your mods folder").into()
                } else {
                    tr!(language, "Not checked by Generals Online").into()
                },
                detail: order
                    .map(|order| {
                        tr!(
                            language,
                            "Loads {place} of {count}",
                            place = order + 1,
                            count = count
                        )
                    })
                    .unwrap_or_default()
                    .into(),
                installed: order.is_some(),
                locked: false,
                earlier: order.is_some_and(|order| order > 0),
                later: order.is_some_and(|order| order + 1 < count),
                nested: false,
            }
        })
        .collect()
}

/// Lists your mods for the active playset of the rail game.
fn show_mods(ui: &App, state: &State) {
    let folder = mods_folder(state);
    let (profile, language) = {
        let s = state.borrow();
        let profile = s
            .launcher
            .as_ref()
            .map_or_else(Profile::unmodded, |launcher| {
                launcher.profiles().active_profile()
            });
        (profile, s.session.language)
    };
    let (listed, missing, installed) = match &folder {
        Some(folder) => (
            profiles::list_custom(folder),
            profiles::resolve(folder, &profile).missing,
            catalog::list_installed(folder),
        ),
        None => (Vec::new(), profile.entries.clone(), Vec::new()),
    };
    let page = ui.global::<Workbench>();
    page.set_community(ModelRc::new(VecModel::from(game_addon_rows(
        community_rows(&installed, &profile, language),
        &mod_ids(&installed),
    ))));
    page.set_mods_folder(folder.is_some());
    page.set_mods(ModelRc::new(VecModel::from(mod_rows(
        &listed, &profile, &missing, language,
    ))));
    show_rail_mods(ui, state, &installed, &profile, language);
}

/// The community rows the game's own card lists: a total conversion and its add-ons are in the
/// rail and on the mod's home instead.
fn game_addon_rows(rows: Vec<WorkbenchRow>, mods: &[String]) -> Vec<WorkbenchRow> {
    rows.into_iter()
        .filter(|row| !row.nested && !mods.iter().any(|id| row.name == id.as_str()))
        .collect()
}

thread_local! {
    /// The playset each game (by index) had before a mod's own one, which leaving the mod brings
    /// back.
    static BEFORE_MOD: RefCell<[Option<String>; 2]> = RefCell::default();
}

/// The short mark of a mod's rail tile: the first letters of its first two capitalised words, or
/// the first two letters of a one-word name.
fn badge(name: &str) -> String {
    let words: Vec<&str> = name
        .split_whitespace()
        .filter(|word| word.chars().next().is_some_and(char::is_uppercase))
        .collect();
    match words.as_slice() {
        [first, second, ..] => [first, second]
            .iter()
            .filter_map(|word| word.chars().next())
            .collect(),
        [one] => one.chars().take(2).collect(),
        [] => name.chars().take(2).collect(),
    }
}

/// The rail tiles of the installed total conversions in `installed`, of `game`.
fn rail_tiles(installed: Vec<Installed>, game: Game) -> ModelRc<RailMod> {
    let tiles: Vec<RailMod> = installed
        .into_iter()
        .filter(|installed| installed.item.kind == Kind::Mod)
        .map(|installed| RailMod {
            badge: badge(&installed.item.name).into(),
            title: installed.item.name.into(),
            id: installed.id.into(),
            game: game.index(),
        })
        .collect();
    ModelRc::new(VecModel::from(tiles))
}

/// The rail's mods of both games, and the mod whose own playset `profile` (of the rail game,
/// whose items are `installed`) is, with its add-ons and patches and what is no longer installed.
fn show_rail_mods(
    ui: &App,
    state: &State,
    installed: &[Installed],
    profile: &Profile,
    language: text::i18n::Language,
) {
    let (rail, other) = {
        let s = state.borrow();
        let Some(launcher) = s.launcher.as_ref() else {
            return;
        };
        let other = match launcher.game {
            Game::ZeroHour => Game::Generals,
            Game::Generals => Game::ZeroHour,
        };
        let listed = (other != Game::Generals || app_state::GENERALS_ENABLED)
            .then(|| layout::installed_folder(&s.paths, other, launcher.retail_dir_of(other)))
            .flatten()
            .map(|folder| catalog::list_installed(&folder))
            .unwrap_or_default();
        (launcher.game, (other, listed))
    };
    let page = ui.global::<Workbench>();
    for (game, listed) in [(rail, installed.to_vec()), other] {
        let tiles = rail_tiles(listed, game);
        match game {
            Game::ZeroHour => page.set_zero_hour_mods(tiles),
            Game::Generals => page.set_generals_mods(tiles),
        }
    }
    let active = profile
        .is_mod_profile()
        .then(|| {
            installed.iter().find(|installed| {
                installed.item.kind == Kind::Mod && profile.catalog.contains(&installed.id)
            })
        })
        .flatten();
    let Some(active) = active else {
        page.set_active_mod(ActiveMod::default());
        page.set_mod_addons(ModelRc::default());
        return;
    };
    let (gone, rows): (Vec<_>, Vec<_>) = community_rows(installed, profile, language)
        .into_iter()
        .partition(|row| row.kind == "catalog-gone");
    let addons: Vec<WorkbenchRow> = rows
        .into_iter()
        .skip_while(|row| row.name != active.id.as_str())
        .skip(1)
        .take_while(|row| row.nested)
        .chain(gone.into_iter().map(|row| WorkbenchRow {
            nested: true,
            ..row
        }))
        .collect();
    page.set_mod_addons(ModelRc::new(VecModel::from(addons)));
    page.set_active_mod(ActiveMod {
        id: active.id.clone().into(),
        title: active.item.name.clone().into(),
        version: active.item.version.clone().into(),
        moddb: is_web(active.item.moddb.as_deref()),
        discord: is_web(active.item.discord.as_deref()),
    });
}

/// A mod's rail tile: its game becomes the rail game, then the mod's own playset becomes active.
/// The playset before it is kept for leaving the mod.
pub fn play_mod(ui: &App, state: &State, game: i32, id: &str) {
    if game != ui.get_game() {
        ui.set_game(game);
        ui.invoke_game_changed(game);
    }
    let Some(installed) =
        mods_folder(state).and_then(|folder| catalog::installed::find(&folder, id))
    else {
        return;
    };
    let before = state
        .borrow()
        .launcher
        .as_ref()
        .map(|launcher| launcher.profiles().active_profile());
    if let Some(before) = before.filter(|profile| !profile.is_mod_profile()) {
        BEFORE_MOD.with(|kept| kept.borrow_mut()[usize::from(game == 1)] = Some(before.id));
    }
    log::info(AREA, &format!("Playing {id}"));
    change_mods(ui, state, |all| all.play_mod(id, &installed.item.name));
    spawn_sync(ui, state, false);
}

/// A game tile while a mod's own playset is active: the playset before it comes back, the
/// standard one when none was kept.
pub fn leave_mod(ui: &App, state: &State) {
    let Some(game) = state.borrow().launcher.as_ref().and_then(|launcher| {
        launcher
            .profiles()
            .active_profile()
            .is_mod_profile()
            .then_some(launcher.game)
    }) else {
        return;
    };
    let back = BEFORE_MOD
        .with(|kept| kept.borrow_mut()[usize::from(game == Game::Generals)].take())
        .unwrap_or_else(|| UNMODDED_ID.to_owned());
    change_mods(ui, state, |all| {
        all.set_active(&back)
            .or_else(|_| all.set_active(UNMODDED_ID))
    });
    spawn_sync(ui, state, false);
}

/// Opens the active mod's `moddb` or `discord` page.
pub fn open_mod_link(ui: &App, state: &State, which: &str) {
    let id = ui.global::<Workbench>().get_active_mod().id;
    if let Some(installed) =
        mods_folder(state).and_then(|folder| catalog::installed::find(&folder, &id))
    {
        open_item_link(&installed.item, which);
    }
}

/// Turns one of your mods on or off in the active playset. The standard playset offers a new
/// playset instead.
pub fn toggle_mod(ui: &App, state: &State, name: &str) {
    let mods = ui.global::<Workbench>().get_mods();
    let Some(row) = (0..slint::Model::row_count(&mods))
        .filter_map(|i| slint::Model::row_data(&mods, i))
        .find(|row| row.name == name)
    else {
        return;
    };
    let unmodded = state
        .borrow()
        .launcher
        .as_ref()
        .is_none_or(|launcher| launcher.profiles().active_profile().id == UNMODDED_ID);
    if unmodded {
        accept_offer(ui, state, &format!("{MOD_OFFER}{name}"));
        return;
    }
    change_mods(ui, state, |all| {
        all.edit_active(|profile| profile.set_entry(name, !row.installed))
    });
}

/// Moves one of your mods to the Recycle Bin, after the page asked, and turns it off in the
/// active playset; another playset that loads it shows it as gone.
pub fn delete_mod(ui: &App, state: &State, name: &str) {
    let Some(folder) = mods_folder(state) else {
        return;
    };
    // `name` is one entry of the custom folder as the page listed it, never a path.
    if !profiles::is_entry_name(name) {
        return;
    }
    let language = state.borrow().session.language;
    let path = layout::custom_dir(&folder).join(name);
    let bin = profile::Active::recycle_bin();
    let recycled = if path.is_dir() {
        bin.recycle_folder(&path)
    } else {
        bin.recycle_file(&path)
    };
    let page = ui.global::<Workbench>();
    if let Err(error) = recycled {
        log::warning(AREA, &format!("Could not delete {name}: {error}"));
        page.set_mods_message(
            tr!(language, "Could not delete {name}: {error}", name, error).into(),
        );
        return;
    }
    log::info(AREA, &format!("Moved {name} to the Recycle Bin"));
    page.set_mods_message(SharedString::default());
    let on = (0..slint::Model::row_count(&page.get_mods()))
        .filter_map(|i| slint::Model::row_data(&page.get_mods(), i))
        .any(|row| row.name == name && row.installed);
    if on {
        change_mods(ui, state, |all| {
            all.edit_active(|profile| profile.set_entry(name, false))
        });
    } else {
        show_mods(ui, state);
    }
}

/// Moves one of your mods `steps` places in the active playset: below 0 earlier.
pub fn move_mod(ui: &App, state: &State, name: &str, steps: i32) {
    change_mods(ui, state, |all| {
        all.edit_active(|profile| {
            for _ in 0..steps.unsigned_abs() {
                profile.move_entry(name, steps < 0);
            }
        })
    });
}

/// Add mod: picks `.big` files, or folders, and copies them in.
pub fn add_mod(ui: &App, state: &State, folder: bool) {
    let picked = if folder {
        rfd::FileDialog::new().pick_folders()
    } else {
        rfd::FileDialog::new()
            .add_filter("Mods", &["big", "gpk"])
            .pick_files()
    };
    if let Some(paths) = picked {
        copy_in(ui, state, paths);
    }
}

/// Open folder: shows `custom\` in Explorer, made first when it is missing.
pub fn open_mods(state: &State) {
    let Some(folder) = mods_folder(state) else {
        return;
    };
    let custom = layout::custom_dir(&folder);
    if let Err(error) = std::fs::create_dir_all(&custom).and_then(|()| shell::open_folder(&custom))
    {
        log::warning(
            AREA,
            &format!("Could not open {}: {error}", custom.display()),
        );
    }
}

/// What Add or a drop did, in one short line.
fn added_line(added: &[String], refused: &[AddError], language: text::i18n::Language) -> String {
    let mut lines = Vec::new();
    if !added.is_empty() {
        lines.push(tr!(
            language,
            "Added {names}. Turn it on in a playset to use it.",
            names = added.join(", ")
        ));
    }
    lines.extend(refused.iter().map(|error| match error {
        AddError::Taken(name) => tr!(
            language,
            "Your mods folder already has {name}, so it was not added.",
            name
        ),
        AddError::NotAMod(name) => tr!(language, "{name} is not a .big file or a folder.", name),
        AddError::Link(name) => tr!(
            language,
            "{name} is a link or holds one, so it was not added.",
            name
        ),
        AddError::Io(name, why) => tr!(language, "{name} could not be added ({why}).", name, why),
    }));
    lines.join(" ")
}

/// Copies `paths` into `custom\` off the UI thread, never over anything, then lists the mods
/// again. A new mod is not turned on.
fn copy_in(ui: &App, state: &State, paths: Vec<PathBuf>) {
    let Some(folder) = mods_folder(state) else {
        return;
    };
    let (runtime, language) = {
        let s = state.borrow();
        (s.runtime.clone(), s.session.language)
    };
    let page = ui.global::<Workbench>();
    page.set_mods_message(tr!(language, "Copying your mods…").into());
    let task = runtime.spawn_blocking(move || copy_all(&folder, &paths));
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let (added, refused) = task.await.unwrap_or_default();
        let Some(ui) = weak.upgrade() else { return };
        log::info(
            AREA,
            &format!("Added {added:?} to the custom folder, refused {refused:?}"),
        );
        ui.global::<Workbench>()
            .set_mods_message(set_text(added_line(&added, &refused, language)));
        show_mods(&ui, &state);
    });
}

/// Adds each path to `custom\` of `folder`: the names added and the refusals.
fn copy_all(folder: &Path, paths: &[PathBuf]) -> (Vec<String>, Vec<AddError>) {
    let (mut added, mut refused) = (Vec::new(), Vec::new());
    for path in paths {
        match profiles::add_custom(folder, path) {
            Ok(name) => added.push(name),
            Err(error) => refused.push(error),
        }
    }
    (added, refused)
}

/// Whether `path` is something Add takes: a folder, or a `.big` or `.gpk` file.
fn is_mod_path(path: &Path) -> bool {
    path.is_dir()
        || path.extension().is_some_and(|extension| {
            extension.eq_ignore_ascii_case("big") || extension.eq_ignore_ascii_case("gpk")
        })
}

/// Files dragged onto the Playsets page: welcome when one of them is a `.big` file or a folder,
/// and a drop copies them into `custom\` right after the drop call returns.
pub fn file_drop(ui: &App, state: &State, drop: DropEvent) -> bool {
    match drop {
        DropEvent::Hovered(paths) => {
            // Busy (a dialog holds the state): not now.
            state.try_borrow().is_ok_and(|s| s.launcher.is_some())
                && paths.iter().any(|path| is_mod_path(path))
        }
        DropEvent::Cancelled => false,
        DropEvent::Dropped(paths) => {
            let (weak, shared) = (ui.as_weak(), state.clone());
            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    log::info(AREA, &format!("{} mod(s) dropped", paths.len()));
                    copy_in(&ui, &shared, paths);
                }
            });
            true
        }
    }
}

thread_local! {
    /// The catalog the Browse view lists, fetched when it opens, and the running install.
    static BROWSE: RefCell<Browse> = RefCell::default();
}

#[derive(Default)]
struct Browse {
    catalog: Catalog,
    /// Ids whose download the launcher was refused, offered from the author's page instead.
    refused: Vec<String>,
    /// The running install's Cancel. `None` when none runs.
    cancel: Option<Cancel>,
}

fn catalog_kind(kind: Kind, language: text::i18n::Language) -> &'static str {
    match kind {
        Kind::Mod => tr!(language, "Mod"),
        Kind::Addon => tr!(language, "Add-on"),
        Kind::Patch => tr!(language, "Patch"),
    }
}

/// The ids of the installed total conversions.
fn mod_ids(installed: &[Installed]) -> Vec<String> {
    installed
        .iter()
        .filter(|installed| installed.item.kind == Kind::Mod)
        .map(|installed| installed.id.clone())
        .collect()
}

/// The playset's catalog entries in Play's order: add-ons, patches and entries that are no longer
/// installed first, then mods, each in the playset's order.
fn catalog_order<'a>(entries: &'a [String], mods: &[String]) -> Vec<&'a String> {
    let (mods, rest): (Vec<&String>, Vec<&String>) =
        entries.iter().partition(|entry| mods.contains(entry));
    rest.into_iter().chain(mods).collect()
}

/// Moves `id` one place earlier or later in Play's order: past the next entry of its own group,
/// so every click changes what loads first.
fn step_catalog(profile: &mut Profile, id: &str, earlier: bool, mods: &[String]) {
    let place = |profile: &Profile| {
        catalog_order(&profile.catalog, mods)
            .iter()
            .position(|entry| *entry == id)
    };
    let before = place(profile);
    for _ in 0..profile.catalog.len() {
        profile.move_catalog(id, earlier);
        if place(profile) != before {
            break;
        }
    }
}

/// Community mods: each installed mod with its add-ons and patches under it, then the other
/// installed items, then the playset's entries that are no longer installed, which can only be
/// turned off. An entry that is on shows its place in Play's order.
fn community_rows(
    installed: &[Installed],
    profile: &Profile,
    language: text::i18n::Language,
) -> Vec<WorkbenchRow> {
    let mods = mod_ids(installed);
    let order = catalog_order(&profile.catalog, &mods);
    let row = |id: &str, title: &str, summary: &str, detail: Vec<String>, nested: bool| {
        let place = order.iter().position(|entry| *entry == id);
        let group = |entry: &String| mods.contains(entry) == mods.iter().any(|m| m == id);
        let detail = detail
            .into_iter()
            .chain(place.map(|place| {
                tr!(
                    language,
                    "Loads {place} of {count}",
                    place = place + 1,
                    count = order.len()
                )
            }))
            .collect::<Vec<_>>()
            .join(" · ");
        WorkbenchRow {
            name: id.into(),
            kind: "catalog".into(),
            title: title.into(),
            summary: summary.into(),
            detail: detail.into(),
            installed: place.is_some(),
            locked: false,
            earlier: place.is_some_and(|place| place > 0 && group(order[place - 1])),
            later: place.is_some_and(|place| order.get(place + 1).is_some_and(|e| group(e))),
            nested,
        }
    };
    let checked = tr!(language, "Not checked by Generals Online");
    let item_row = |installed: &Installed, nested: bool| {
        let item = &installed.item;
        let detail = vec![
            catalog_kind(item.kind, language).to_owned(),
            item.version.clone(),
        ];
        row(&installed.id, &item.name, checked, detail, nested)
    };
    let mut rows = Vec::new();
    let mut shown: Vec<&str> = Vec::new();
    for parent in installed.iter().filter(|i| i.item.kind == Kind::Mod) {
        rows.push(item_row(parent, false));
        shown.push(&parent.id);
        let parent_slug = catalog::slug(&parent.item.name);
        let children: Vec<&Installed> = installed
            .iter()
            .filter(|child| {
                child.item.kind != Kind::Mod
                    && !shown.contains(&child.id.as_str())
                    && child
                        .item
                        .parent
                        .as_deref()
                        .is_some_and(|name| catalog::slug(name) == parent_slug)
            })
            .collect();
        for child in children {
            rows.push(item_row(child, true));
            shown.push(&child.id);
        }
    }
    for other in installed.iter().filter(|i| !shown.contains(&i.id.as_str())) {
        rows.push(item_row(other, false));
    }
    for gone in profile
        .catalog
        .iter()
        .filter(|entry| !installed.iter().any(|i| &i.id == *entry))
    {
        rows.push(WorkbenchRow {
            kind: "catalog-gone".into(),
            ..row(
                gone,
                gone,
                tr!(language, "No longer installed"),
                Vec::new(),
                false,
            )
        });
    }
    rows
}

/// Turns a community mod on or off in the active playset. The standard playset offers a new
/// playset instead. A total conversion turns the community patch off, so the store syncs.
pub fn toggle_catalog(ui: &App, state: &State, id: &str) {
    let Some(row) = row(ui, id) else {
        return;
    };
    let unmodded = state
        .borrow()
        .launcher
        .as_ref()
        .is_none_or(|launcher| launcher.profiles().active_profile().id == UNMODDED_ID);
    if unmodded {
        accept_offer(ui, state, &format!("{CATALOG_OFFER}{id}"));
        return;
    }
    set_catalog(ui, state, id, !row.installed, None);
}

/// Saves a community mod on or off in the active playset, or in a new playset named
/// `new_playset`, then syncs the store when a total conversion turned the patch off.
fn set_catalog(ui: &App, state: &State, id: &str, on: bool, new_playset: Option<String>) {
    let is_mod = mods_folder(state)
        .and_then(|folder| catalog::installed::find(&folder, id))
        .is_some_and(|installed| installed.item.kind == Kind::Mod);
    log::info(AREA, &format!("{id}: {}", if on { "on" } else { "off" }));
    change_mods(ui, state, |all| {
        if let Some(name) = new_playset {
            all.create_from_active(&name);
        }
        all.edit_active(|profile| profile.set_catalog(id, on, is_mod))
    });
    if on && is_mod {
        spawn_sync(ui, state, false);
    }
}

/// Moves a community mod `steps` places in the active playset: below 0 earlier.
pub fn move_catalog(ui: &App, state: &State, id: &str, steps: i32) {
    let mods = mods_folder(state)
        .map(|folder| mod_ids(&catalog::list_installed(&folder)))
        .unwrap_or_default();
    change_mods(ui, state, |all| {
        all.edit_active(|profile| {
            for _ in 0..steps.unsigned_abs() {
                step_catalog(profile, id, steps < 0, &mods);
            }
        })
    });
}

/// What went wrong with a catalog fetch, install, check or delete of `name`, in one short line.
pub(super) fn catalog_error(
    error: &CatalogError,
    name: &str,
    language: text::i18n::Language,
) -> String {
    match error {
        CatalogError::Cancelled => tr!(language, "The install was cancelled.").to_owned(),
        CatalogError::Fetch(_) | CatalogError::Http(_) => tr!(
            language,
            "The download failed. Check your connection and try again."
        )
        .to_owned(),
        CatalogError::HostRefused(_)
        | CatalogError::OpenInBrowser(_)
        | CatalogError::Unsupported(_)
        | CatalogError::NoDownload => tr!(
            language,
            "The launcher cannot download {name}. Get it from the author instead.",
            name
        ),
        CatalogError::Parse(_) => tr!(language, "The mod's files could not be read.").to_owned(),
        CatalogError::NotAnArchive => {
            tr!(language, "The download is not a mod archive.").to_owned()
        }
        CatalogError::Unsafe(_) => tr!(
            language,
            "The download holds files that are not safe, so nothing was installed."
        )
        .to_owned(),
        CatalogError::TooLarge => tr!(language, "The download is too large.").to_owned(),
        CatalogError::Corrupt(_) => {
            tr!(language, "The download was damaged. Try again.").to_owned()
        }
        CatalogError::NoContent => tr!(language, "The download holds no game data.").to_owned(),
        CatalogError::AlreadyInstalled(_) => tr!(language, "{name} is already installed.", name),
        CatalogError::NotInstalled(_) => tr!(language, "{name} is not installed.", name),
        CatalogError::DiskFull(_) => {
            tr!(language, "The disk is full. Free some space and try again.").to_owned()
        }
        CatalogError::Io(why) => tr!(
            language,
            "The files could not be written ({why}).",
            why = why.to_string()
        ),
        CatalogError::Busy(_) => tr!(
            language,
            "This mod is being installed, checked or deleted. Try again in a moment."
        )
        .to_owned(),
    }
}

/// Only the author's page has it: the launcher cannot download the link.
fn from_author(error: &CatalogError) -> bool {
    matches!(
        error,
        CatalogError::HostRefused(_)
            | CatalogError::OpenInBrowser(_)
            | CatalogError::Unsupported(_)
            | CatalogError::NoDownload
    )
}

fn is_web(link: Option<&str>) -> bool {
    link.is_some_and(|link| link.starts_with("https://") || link.starts_with("http://"))
}

/// What a list of the catalog shows: the add-ons and patches of a rail tile (`Some` names the
/// mod of a mod's tile), or the total conversions of the rail's + page.
#[derive(Clone, Copy)]
enum Scope<'a> {
    Tile(Option<&'a str>),
    Mods,
}

/// The cards of the catalog in its order that `scope` keeps: on a mod's tile only the mod's own
/// add-ons and patches, on a game's tile the game's own, and on the + page the total
/// conversions. `index` stays the place in the whole catalog.
fn catalog_rows(
    catalog: &Catalog,
    installed: &[Installed],
    refused: &[String],
    scope: Scope,
    language: text::i18n::Language,
) -> Vec<CatalogRow> {
    let fits = |item: &catalog::Item| match (scope, item.parent.as_deref()) {
        (Scope::Mods, _) => item.kind == Kind::Mod,
        (Scope::Tile(Some(tile)), Some(parent)) => catalog::slug(tile) == catalog::slug(parent),
        (Scope::Tile(None), None) => item.kind != Kind::Mod,
        _ => false,
    };
    catalog
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| fits(item))
        .map(|(index, item)| {
            let id = item.id();
            let have = installed.iter().any(|installed| installed.id == id);
            let update = installed.iter().any(|installed| {
                catalog::available_update(catalog, installed).is_some_and(|newer| newer.id() == id)
            });
            let action = if have {
                "installed"
            } else if refused.contains(&id) || !catalog::installable(item) {
                if item.author_page().is_some() {
                    "author"
                } else {
                    ""
                }
            } else if update {
                "update"
            } else {
                "install"
            };
            let mut detail = vec![catalog_kind(item.kind, language), item.version.as_str()];
            if item.deprecated {
                detail.push(tr!(language, "Deprecated"));
            }
            // A mod's add-ons are listed only on the mod's own tile, so the mod is installed.
            CatalogRow {
                index: index as i32,
                title: item.name.clone().into(),
                detail: detail.join(" · ").into(),
                note: SharedString::default(),
                nested: false,
                action: action.into(),
                update: item.version.clone().into(),
                moddb: is_web(item.moddb.as_deref()),
                discord: is_web(item.discord.as_deref()),
            }
        })
        .collect()
}

/// Lists the fetched catalog against what is installed now: the total conversions on the
/// rail's + page, the add-ons and patches of the rail tile anywhere else.
pub fn show_catalog(ui: &App, state: &State) {
    let installed = mods_folder(state)
        .map(|folder| catalog::list_installed(&folder))
        .unwrap_or_default();
    let language = state.borrow().session.language;
    let page = ui.global::<Workbench>();
    let active = page.get_active_mod();
    let scope = if ui.get_launcher_view() == STORE_VIEW {
        Scope::Mods
    } else {
        Scope::Tile((!active.id.is_empty()).then_some(active.title.as_str()))
    };
    let rows = BROWSE.with(|browse| {
        let browse = browse.borrow();
        catalog_rows(
            &browse.catalog,
            &installed,
            &browse.refused,
            scope,
            language,
        )
    });
    page.set_catalog(ModelRc::new(VecModel::from(rows)));
}

/// Subscribed add-ons and patches keep up with the catalog: the first one with a newer version
/// installs it, and the next follows when it is done. Total conversions are large downloads and
/// update only when asked.
fn update_next(ui: &App, state: &State) {
    let Some(folder) = mods_folder(state) else {
        return;
    };
    let installed = catalog::list_installed(&folder);
    let next = BROWSE.with(|browse| {
        let browse = browse.borrow();
        if browse.cancel.is_some() {
            return None;
        }
        installed
            .iter()
            .filter(|installed| installed.item.kind != Kind::Mod)
            .filter_map(|installed| catalog::available_update(&browse.catalog, installed))
            .find(|newer| !browse.refused.contains(&newer.id()) && catalog::installable(newer))
            .and_then(|newer| browse.catalog.items.iter().position(|item| item == newer))
    });
    if let Some(index) = next {
        install_catalog(ui, state, index as i32);
    }
}

/// Browse mods opened: fetches the catalog of the rail game off the UI thread. Nothing else ever
/// fetches it.
pub fn browse(ui: &App, state: &State) {
    let (game, runtime, language) = {
        let s = state.borrow();
        let Some(launcher) = s.launcher.as_ref() else {
            return;
        };
        (launcher.game, s.runtime.clone(), s.session.language)
    };
    let page = ui.global::<Workbench>();
    if page.get_progress_text().is_empty() {
        page.set_catalog_message(tr!(language, "Reading the mod list…").into());
    }
    let task = runtime.spawn_blocking(move || catalog::fetch(game, &Cancel::new()));
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let fetched = task
            .await
            .unwrap_or_else(|error| Err(CatalogError::Fetch(error.to_string())));
        let Some(ui) = weak.upgrade() else { return };
        let page = ui.global::<Workbench>();
        match fetched {
            Ok(catalog) => {
                if !catalog.skipped.is_empty() {
                    log::warning(
                        AREA,
                        &format!("Skipped unreadable manifests: {:?}", catalog.skipped),
                    );
                }
                page.set_catalog_message(SharedString::default());
                BROWSE.with(|browse| browse.borrow_mut().catalog = catalog);
                show_catalog(&ui, &state);
            }
            Err(error) => {
                log::warning(AREA, &format!("Could not read the mod catalog: {error}"));
                page.set_catalog_message(
                    tr!(
                        language,
                        "The mod list could not be reached. Check your connection and try again."
                    )
                    .into(),
                );
            }
        }
    });
}

/// The line of a running install or check.
pub(super) fn progress_line(
    name: &str,
    phase: catalog::Phase,
    percent: Option<u64>,
    language: text::i18n::Language,
) -> String {
    match (phase, percent) {
        (catalog::Phase::Downloading, Some(percent)) => {
            tr!(language, "Downloading {name}… {percent}%", name, percent)
        }
        (catalog::Phase::Downloading, None) => tr!(language, "Downloading {name}…", name),
        (catalog::Phase::Unpacking, _) => tr!(language, "Unpacking {name}…", name),
        (catalog::Phase::Checking, Some(percent)) => {
            tr!(language, "Checking {name}… {percent}%", name, percent)
        }
        (catalog::Phase::Checking, None) => tr!(language, "Checking {name}…", name),
    }
}

/// Installs the catalog row `index` into the game folder off the UI thread, with its progress
/// and Cancel, as a subscription: a new add-on or patch is turned on in the active playset, a
/// new total conversion becomes the rail tile that is played, and a newer version takes the
/// place of the older one in every playset and replaces its folder.
pub fn install_catalog(ui: &App, state: &State, index: i32) {
    let item = BROWSE.with(|browse| {
        let browse = browse.borrow();
        let item = usize::try_from(index)
            .ok()
            .and_then(|index| browse.catalog.items.get(index).cloned());
        item.filter(|_| browse.cancel.is_none())
    });
    let (Some(item), Some(folder)) = (item, mods_folder(state)) else {
        return;
    };
    let (runtime, language) = {
        let s = state.borrow();
        (s.runtime.clone(), s.session.language)
    };
    let cancel = Cancel::new();
    BROWSE.with(|browse| browse.borrow_mut().cancel = Some(cancel.clone()));
    let page = ui.global::<Workbench>();
    page.set_catalog_message(SharedString::default());
    page.set_progress(-1.0);
    page.set_progress_text(
        progress_line(&item.name, catalog::Phase::Downloading, None, language).into(),
    );
    log::info(AREA, &format!("Installing {}", item.id()));
    let (name, id, kind) = (item.name.clone(), item.id(), item.kind);
    let older = catalog::list_installed(&folder)
        .into_iter()
        .find(|installed| {
            installed.item.kind == item.kind
                && catalog::slug(&installed.item.name) == catalog::slug(&item.name)
                && installed.id != id
        });
    let weak = ui.as_weak();
    let task = runtime.spawn_blocking(move || {
        let mut last = None;
        catalog::install(
            &folder,
            &item,
            &mut |progress| {
                let percent = progress.percent();
                if last == Some((progress.phase, percent)) {
                    return;
                }
                last = Some((progress.phase, percent));
                let line = progress_line(&item.name, progress.phase, percent, language);
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    // A late update after the end changes nothing.
                    if BROWSE.with(|browse| browse.borrow().cancel.is_some()) {
                        let page = ui.global::<Workbench>();
                        page.set_progress_text(line.into());
                        page.set_progress(percent.map_or(-1.0, |percent| percent as f32 / 100.0));
                    }
                });
            },
            &cancel,
        )
    });
    let (weak, state) = (ui.as_weak(), state.clone());
    let _ = slint::spawn_local(async move {
        let installed = task
            .await
            .unwrap_or_else(|error| Err(CatalogError::Fetch(error.to_string())));
        BROWSE.with(|browse| browse.borrow_mut().cancel = None);
        let Some(ui) = weak.upgrade() else { return };
        let page = ui.global::<Workbench>();
        page.set_progress_text(SharedString::default());
        page.set_progress(-1.0);
        let line = match &installed {
            Ok(_) => {
                log::info(AREA, &format!("Installed {id}"));
                subscribe(&ui, &state, &id, kind, older);
                if kind == Kind::Mod {
                    String::new()
                } else {
                    tr!(language, "{name} is installed and on.", name).to_owned()
                }
            }
            Err(error) => {
                log::warning(AREA, &format!("Could not install {id}: {error}"));
                if from_author(error) {
                    BROWSE.with(|browse| browse.borrow_mut().refused.push(id.clone()));
                }
                catalog_error(error, &name, language)
            }
        };
        page.set_catalog_message(line.into());
        show_mods(&ui, &state);
        show_catalog(&ui, &state);
        if installed.is_ok() {
            update_next(&ui, &state);
        }
    });
}

/// What an installed catalog item `id` does as a subscription. A newer version takes the place
/// of `older` in every playset, then the older folder goes. A new total conversion is played
/// from its own tile. A new add-on or patch is turned on in the active playset, in a new one when
/// the standard playset is active.
fn subscribe(ui: &App, state: &State, id: &str, kind: Kind, older: Option<Installed>) {
    if let Some(older) = older {
        if save_profiles(ui, state, |all| {
            all.replace_catalog(&older.id, id);
            Ok(())
        }) && let Some(folder) = mods_folder(state)
        {
            let runtime = state.borrow().runtime.clone();
            runtime.spawn_blocking(move || {
                if let Err(error) = delete_item(&folder, &older.id) {
                    log::warning(AREA, &format!("Could not delete {}: {error}", older.id));
                }
            });
        }
        return;
    }
    if kind == Kind::Mod {
        play_mod(ui, state, ui.get_game(), id);
        ui.set_launcher_view(0);
        return;
    }
    let unmodded = state
        .borrow()
        .launcher
        .as_ref()
        .is_none_or(|launcher| launcher.profiles().active_profile().id == UNMODDED_ID);
    if unmodded {
        accept_offer(ui, state, &format!("{CATALOG_OFFER}{id}"));
    } else {
        set_catalog(ui, state, id, true, None);
    }
}

/// Cancel of the running install.
pub fn cancel_install() {
    BROWSE.with(|browse| {
        if let Some(cancel) = &browse.borrow().cancel {
            cancel.cancel();
        }
    });
}

/// Opens the `author`, `moddb` or `discord` page of the catalog row `index` in the browser.
pub fn open_link(index: i32, which: &str) {
    let item = BROWSE.with(|browse| {
        let browse = browse.borrow();
        usize::try_from(index)
            .ok()
            .and_then(|index| browse.catalog.items.get(index).cloned())
    });
    if let Some(item) = item {
        open_item_link(&item, which);
    }
}

/// Opens the `moddb`, `discord` or else the author's page of a catalog item in the browser.
fn open_item_link(item: &catalog::Item, which: &str) {
    let link = match which {
        "moddb" => item.moddb.clone(),
        "discord" => item.discord.clone(),
        _ => item.author_page().map(str::to_owned),
    };
    let Some(link) = link.filter(|link| is_web(Some(link))) else {
        return;
    };
    // Old manifests still write http; the browser only gets https.
    let link = link.replacen("http://", "https://", 1);
    if let Err(error) = shell::open_url(&link) {
        log::warning(AREA, &format!("Could not open {link}: {error}"));
    }
}

/// Deletes the installed item `id` once Play no longer checks it.
fn delete_item(folder: &Path, id: &str) -> Result<(), CatalogError> {
    loop {
        let deleted = catalog::delete(folder, id);
        if !matches!(deleted, Err(CatalogError::Busy(_))) {
            return deleted;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// Turns an installed community mod off in every playset, then deletes it off the UI thread, after
/// the page asked. A Play that is checking the mods does not start the game without it.
pub fn delete_catalog(ui: &App, state: &State, id: &str) {
    let Some(folder) = mods_folder(state) else {
        return;
    };
    let (runtime, language) = {
        let s = state.borrow();
        if let (Some(launcher), Some(install)) = (&s.launcher, &s.game_install)
            && install.mod_check.is_some()
            && launcher
                .profiles()
                .active_profile()
                .catalog
                .contains(&id.to_owned())
        {
            install.cancel.cancel();
        }
        (s.runtime.clone(), s.session.language)
    };
    let name = catalog::installed::find(&folder, id)
        .map_or_else(|| id.to_owned(), |installed| installed.item.name);
    log::info(AREA, &format!("Deleting {id}"));
    // Deleting the mod being played leaves its playset.
    if ui.global::<Workbench>().get_active_mod().id == id {
        leave_mod(ui, state);
    }
    change_mods(ui, state, |all| {
        all.remove_catalog(id);
        Ok(())
    });
    let task = {
        let id = id.to_owned();
        runtime.spawn_blocking(move || delete_item(&folder, &id))
    };
    let (weak, state, id) = (ui.as_weak(), state.clone(), id.to_owned());
    let _ = slint::spawn_local(async move {
        let deleted = task
            .await
            .unwrap_or_else(|error| Err(CatalogError::Io(std::io::Error::other(error))));
        let Some(ui) = weak.upgrade() else { return };
        let line = match deleted {
            Ok(()) => SharedString::default(),
            Err(error) => {
                log::warning(AREA, &format!("Could not delete {id}: {error}"));
                catalog_error(&error, &name, language).into()
            }
        };
        ui.global::<Workbench>().set_catalog_message(line);
        show_mods(&ui, &state);
        show_catalog(&ui, &state);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use genonline_launcher::game::profiles::EntryKind;

    /// The Add-ons page lists the community patch and the plugins in `channel-rows`, apart from
    /// the add-ons, and community mods in `community` or, on a mod's page, `mod-addons`. A switch
    /// there must find its row, or it does nothing.
    #[test]
    fn a_switch_of_any_list_finds_its_row() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = App::new().unwrap();
        let item = |name: &str, kind: &str, installed: bool| WorkbenchRow {
            name: name.into(),
            kind: kind.into(),
            installed,
            ..Default::default()
        };
        let patch = item("community_patch", "data", true);
        let plugin = item("genonline_eos", "plugin", false);
        let addon = item("control_bar_pro", "addon", true);
        let maps = item("ladder", "maps", true);
        let offer = item("tournament", "maps", false);
        let game_addon = item("hd-textures@1.0", "catalog", true);
        let mod_patch = item("hanpatch@1.0", "catalog", true);
        let page = ui.global::<Workbench>();
        let set = |rows: Vec<WorkbenchRow>| ModelRc::new(VecModel::from(rows));
        page.set_channel_rows(set(vec![patch.clone(), plugin.clone()]));
        page.set_rows(set(vec![addon.clone()]));
        page.set_map_packs(set(vec![maps.clone()]));
        page.set_map_offers(set(vec![offer.clone()]));
        page.set_community(set(vec![game_addon.clone()]));
        page.set_mod_addons(set(vec![mod_patch.clone()]));
        for expected in [patch, plugin, addon, maps, offer, game_addon, mod_patch] {
            assert_eq!(row(&ui, &expected.name), Some(expected));
        }
        assert_eq!(row(&ui, "missing"), None);
    }

    fn listed(names: &[&str]) -> Vec<CustomEntry> {
        names
            .iter()
            .map(|name| CustomEntry {
                name: (*name).to_owned(),
                kind: EntryKind::Pack,
            })
            .collect()
    }

    /// The folder's entries in name order, then the playset's gone ones. On entries show their
    /// place, the order buttons follow it, and a gone entry stays on so it can be turned off.
    #[test]
    fn your_mods_list_the_loaded_ones_in_load_order_then_the_others_by_name() {
        let language = text::i18n::Language::English;
        let profile = Profile {
            id: "mine".into(),
            name: "Mine".into(),
            entries: vec!["b.big".into(), "gone.big".into(), "a.big".into()],
            ..Profile::default()
        };
        let rows = mod_rows(
            &listed(&["a.big", "b.big", "off.big"]),
            &profile,
            &["gone.big".to_owned()],
            language,
        );
        let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, ["b.big", "gone.big", "a.big", "off.big"]);
        assert!(rows.iter().all(|row| row.kind == "custom" && !row.locked));
        let (b, gone, a, off) = (&rows[0], &rows[1], &rows[2], &rows[3]);
        assert_eq!(b.detail, "Loads 1 of 3");
        assert!(b.installed && !b.earlier && b.later);
        assert_eq!(a.detail, "Loads 3 of 3");
        assert!(a.installed && a.earlier && !a.later);
        assert!(!off.installed && off.detail.is_empty() && !off.earlier && !off.later);
        assert_eq!(off.summary, "Not checked by Generals Online");
        assert!(gone.installed && gone.earlier && gone.later);
        assert_eq!(gone.summary, "Missing from your mods folder");
        // The standard playset turns none on.
        let standard = mod_rows(&listed(&["a.big"]), &Profile::unmodded(), &[], language);
        assert!(!standard[0].installed);
    }

    /// Taking the offer of a mod on the standard playset makes a new playset with only that mod
    /// on, and the standard one stays as it is.
    #[test]
    fn the_offer_of_a_mod_makes_a_new_playset_with_it() {
        let mut all = GameProfiles::default();
        let offer = format!("{MOD_OFFER}units.big");
        let entry = offer.strip_prefix(MOD_OFFER).unwrap();
        assert!(profiles::is_entry_name(entry));
        all.create_from_active("Playset 2");
        all.edit_active(|profile| profile.set_entry(entry, true))
            .unwrap();
        assert_eq!(all.active_profile().entries, ["units.big"]);
        assert!(all.get(UNMODDED_ID).unwrap().entries.is_empty());
    }

    #[test]
    fn the_result_line_names_what_was_added_and_why_the_rest_was_not() {
        let language = text::i18n::Language::English;
        let line = added_line(
            &["a.big".into()],
            &[
                AddError::Taken("b.big".into()),
                AddError::NotAMod("c.txt".into()),
            ],
            language,
        );
        assert_eq!(
            line,
            concat!(
                "Added a.big. Turn it on in a playset to use it. ",
                "Your mods folder already has b.big, so it was not added. ",
                "c.txt is not a .big file or a folder."
            )
        );
        assert!(is_mod_path(Path::new("x.BIG")) && !is_mod_path(Path::new("x.txt")));
    }

    fn catalog_item(kind: Kind, name: &str, version: &str, parent: Option<&str>) -> catalog::Item {
        catalog::Item {
            kind,
            name: name.into(),
            version: version.into(),
            parent: parent.map(str::to_owned),
            manifest_url: "https://example.test/m.yaml".into(),
            download_link: Some("https://example.test/a.zip".into()),
            image: None,
            discord: None,
            moddb: Some("https://www.moddb.com/mods/x".into()),
            news: None,
            support: None,
            s3: None,
            deprecated: false,
        }
    }

    fn installed(item: &catalog::Item) -> Installed {
        Installed {
            id: item.id(),
            folder: PathBuf::from(item.id()),
            item: item.clone(),
        }
    }

    /// Add-ons sit under their mod, the rest follows, then the gone entries. Places follow Play's
    /// order (add-ons and patches before mods), and the arrows only move within a group.
    #[test]
    fn community_mods_nest_add_ons_and_follow_plays_order() {
        let language = text::i18n::Language::English;
        let rotr = catalog_item(Kind::Mod, "Rise Of The Reds", "1.87", None);
        let hud = catalog_item(Kind::Addon, "ROTR HUD", "2", Some("Rise of the Reds"));
        let fix = catalog_item(Kind::Patch, "Fix", "1", None);
        let all = [installed(&fix), installed(&rotr), installed(&hud)];
        let profile = Profile {
            id: "mine".into(),
            name: "Mine".into(),
            catalog: vec![rotr.id(), hud.id(), "gone@1".into()],
            ..Profile::default()
        };
        let rows = community_rows(&all, &profile, language);
        let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, [rotr.id().as_str(), &hud.id(), &fix.id(), "gone@1"]);
        let (mod_row, hud_row, fix_row, gone) = (&rows[0], &rows[1], &rows[2], &rows[3]);
        assert_eq!(mod_row.detail, "Mod · 1.87 · Loads 3 of 3");
        assert!(mod_row.installed && !mod_row.earlier && !mod_row.later && !mod_row.nested);
        assert_eq!(hud_row.detail, "Add-on · 2 · Loads 1 of 3");
        assert!(hud_row.nested && !hud_row.earlier && hud_row.later);
        assert!(!fix_row.installed && fix_row.detail == "Patch · 1");
        assert_eq!(fix_row.summary, "Not checked by Generals Online");
        assert_eq!(gone.kind, "catalog-gone");
        assert_eq!(gone.summary, "No longer installed");
        assert!(gone.installed && gone.earlier && !gone.later);
        // Later on the add-on passes the gone entry, not the mod it shares no group with.
        let mut profile = profile;
        step_catalog(&mut profile, &hud.id(), false, &mod_ids(&all));
        assert_eq!(profile.catalog, [rotr.id(), "gone@1".into(), hud.id()]);
    }

    /// Each catalog card offers what fits: Installed, an update, Install, or the author's page.
    /// The + page offers the total conversions, a mod's tile its own add-ons, and the game's tile
    /// the game's own.
    #[test]
    fn browse_rows_offer_install_update_or_the_author() {
        let language = text::i18n::Language::English;
        let rotr = catalog_item(Kind::Mod, "Rise Of The Reds", "1.87", None);
        let old = catalog_item(Kind::Mod, "Rise Of The Reds", "1.86", None);
        let mut hud = catalog_item(Kind::Addon, "ROTR HUD", "2", Some("Rise Of The Reds"));
        hud.deprecated = true;
        let mut web = catalog_item(Kind::Patch, "Web", "1", None);
        web.download_link = Some("https://www.moddb.com/mods/web/downloads".into());
        let catalog = Catalog {
            items: vec![rotr.clone(), hud.clone(), web.clone()],
            skipped: Vec::new(),
        };
        let rows = catalog_rows(&catalog, &[installed(&old)], &[], Scope::Mods, language);
        assert_eq!(rows.len(), 1, "only total conversions on the + page");
        assert_eq!(rows[0].action, "update");
        assert_eq!(rows[0].update, "1.87");
        assert!(rows[0].moddb && !rows[0].discord && !rows[0].nested);
        let game_tile = Scope::Tile(None);
        let rows = catalog_rows(&catalog, &[installed(&old)], &[], game_tile, language);
        assert_eq!(rows.len(), 1, "the mod and its add-on are elsewhere");
        assert_eq!(rows[0].action, "author");
        let rotr_tile = Scope::Tile(Some("Rise of the Reds"));
        let rows = catalog_rows(&catalog, &[installed(&old)], &[], rotr_tile, language);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].action, "install");
        assert_eq!(rows[0].detail, "Add-on · 2 · Deprecated");
        let rows = catalog_rows(&catalog, &[], &[rotr.id()], Scope::Mods, language);
        assert_eq!(rows[0].action, "author", "the host refused it");
        let rows = catalog_rows(&catalog, &[installed(&hud)], &[], rotr_tile, language);
        assert_eq!(rows[0].action, "installed");
    }

    /// The game's card leaves out a total conversion and the add-ons nested under it.
    #[test]
    fn the_game_card_leaves_mods_to_the_rail() {
        let row = |name: &str, nested: bool| WorkbenchRow {
            name: name.into(),
            nested,
            ..Default::default()
        };
        let rows = vec![
            row("rotr@1", false),
            row("rotr-hud@2", true),
            row("hd-maps@1", false),
            row("gone@1", false),
        ];
        let names: Vec<_> = game_addon_rows(rows, &["rotr@1".to_owned()])
            .into_iter()
            .map(|row| row.name.to_string())
            .collect();
        assert_eq!(names, ["hd-maps@1", "gone@1"]);
    }

    #[test]
    fn a_rail_badge_takes_the_capitalised_words() {
        assert_eq!(badge("Rise of the Reds"), "RR");
        assert_eq!(badge("Shockwave"), "Sh");
        assert_eq!(badge("contra 009"), "co");
        assert_eq!(badge("Contra 009 Final"), "CF");
    }

    /// Each scope keeps the catalog index of its cards, so Install reaches the right item.
    #[test]
    fn catalog_scopes_keep_the_catalog_index() {
        let language = text::i18n::Language::English;
        let rotr = catalog_item(Kind::Mod, "Rise Of The Reds", "1.87", None);
        let hud = catalog_item(Kind::Addon, "ROTR HUD", "2", Some("Rise Of The Reds"));
        let fix = catalog_item(Kind::Patch, "Fix", "1", None);
        let catalog = Catalog {
            items: vec![rotr, hud, fix],
            skipped: Vec::new(),
        };
        let shown = |scope| -> Vec<i32> {
            catalog_rows(&catalog, &[], &[], scope, language)
                .iter()
                .map(|row| row.index)
                .collect()
        };
        assert_eq!(shown(Scope::Mods), [0]);
        assert_eq!(shown(Scope::Tile(None)), [2]);
        assert_eq!(shown(Scope::Tile(Some("Rise Of The Reds"))), [1]);
    }

    #[test]
    fn catalog_errors_read_as_short_lines() {
        let language = text::i18n::Language::English;
        let line = |error: CatalogError| catalog_error(&error, "Contra", language);
        assert_eq!(
            line(CatalogError::HostRefused("https://1drv.ms/x".into())),
            "The launcher cannot download Contra. Get it from the author instead."
        );
        assert!(from_author(&CatalogError::OpenInBrowser(
            "https://moddb.com".into()
        )));
        assert!(!from_author(&CatalogError::TooLarge));
        assert_eq!(line(CatalogError::Cancelled), "The install was cancelled.");
        assert!(!line(CatalogError::Http(500)).contains("500"));
        assert_eq!(
            progress_line("Contra", catalog::Phase::Downloading, Some(45), language),
            "Downloading Contra… 45%"
        );
        assert_eq!(
            progress_line("Contra", catalog::Phase::Unpacking, Some(45), language),
            "Unpacking Contra…"
        );
    }
}
