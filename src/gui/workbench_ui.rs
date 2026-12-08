//! The Workbench page: lists the store items of the rail game for its active profile, saves
//! Install, Remove and the load order into that profile (plugins into the shared choices), and
//! syncs the game folders off the UI thread. The standard profile never changes: a change made
//! while it is active is offered as a new profile.

use super::shared::{State, set_text};
use genonline_launcher::{
    content::library,
    delivery::packs::{self, PackKind},
    game::{
        datapacks, layout,
        profiles::{GameProfiles, Profile, ProfileError, UNMODDED_ID},
        store::{self, Choices, EosNeed, Item, Targets, Wanted},
    },
    platform::log,
    settings::{client, json::is_easy_anticheat_value},
    text, tr,
    ui::*,
    updater::Cancel,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::path::PathBuf;

const AREA: &str = "Workbench";

/// What a sync or a listing needs, owned so it can move to a background thread.
struct Setup {
    game: genonline_launcher::game::detect::Game,
    channel: genonline_launcher::settings::json::Channel,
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
                    tr!(language, "Community Data Patch").into()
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
            }
        })
        .collect()
}

/// The profile picker of the page: the built-in profile first, then the player's.
fn show_profiles(ui: &App, profiles: &GameProfiles, language: text::i18n::Language) {
    let all = profiles.all();
    let names: Vec<SharedString> = all
        .iter()
        .map(|profile| {
            if profile.id == UNMODDED_ID {
                tr!(language, "Standard").into()
            } else {
                profile.name.clone().into()
            }
        })
        .collect();
    let active = profiles.active_profile().id;
    let page = ui.global::<Workbench>();
    page.set_profiles(ModelRc::new(VecModel::from(names)));
    page.set_profile_index(
        all.iter()
            .position(|profile| profile.id == active)
            .unwrap_or(0) as i32,
    );
    page.set_unmodded(active == UNMODDED_ID);
    page.set_profile_name(profiles.active_profile().name.into());
}

/// Lists the store items again, which the page shows once they arrive.
pub fn refresh(ui: &App, state: &State) {
    let Some((setup, runtime)) = setup(state) else {
        return;
    };
    let language = state.borrow().session.language;
    show_profiles(ui, &setup.profiles, language);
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
                page.set_rows(ModelRc::new(VecModel::from(rows(&items, language))));
            }
            Err(why) => {
                log::warning(AREA, &format!("Could not list the store: {why}"));
                page.set_message(set_text(tr!(
                    language,
                    "The Workbench could not be reached ({why}).",
                    why
                )));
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
    let paths = state.borrow().paths.clone();
    let saved = {
        let mut s = state.borrow_mut();
        let Some(launcher) = s.launcher.as_mut() else {
            return;
        };
        launcher.update_profiles(&paths, change)
    };
    match saved {
        Ok(()) => spawn_sync(ui, state, false),
        Err(error) => log::error(AREA, "Could not save the profile", &error),
    }
}

/// The row `name` of the page, when it is there.
fn row(ui: &App, name: &str) -> Option<WorkbenchRow> {
    let rows = ui.global::<Workbench>().get_rows();
    (0..slint::Model::row_count(&rows))
        .filter_map(|i| slint::Model::row_data(&rows, i))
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

/// The name of the next new profile, "Profile 2" after the built-in one.
fn new_profile_name(state: &State, profiles: &GameProfiles) -> String {
    let language = state.borrow().session.language;
    tr!(
        language,
        "Profile {number}",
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
        ui.global::<Workbench>().set_offer(name.into());
        return;
    }
    change_profiles(ui, state, |all| {
        all.edit_active(|profile| flip(profile, &row))
    });
}

/// The offer is taken: a new profile with the change becomes the active one.
pub fn accept_offer(ui: &App, state: &State) {
    let page = ui.global::<Workbench>();
    let name = page.get_offer();
    page.set_offer(SharedString::default());
    let (Some((setup, _)), Some(row)) = (setup(state), row(ui, &name)) else {
        return;
    };
    let profile_name = new_profile_name(state, &setup.profiles);
    change_profiles(ui, state, |all| {
        all.create_from_active(&profile_name);
        all.edit_active(|profile| flip(profile, &row))
    });
}

/// A new profile with the content of the active one, which becomes the active profile.
pub fn new_profile(ui: &App, state: &State) {
    let Some((setup, _)) = setup(state) else {
        return;
    };
    ui.global::<Workbench>().set_offer(SharedString::default());
    let profile_name = new_profile_name(state, &setup.profiles);
    change_profiles(ui, state, |all| {
        all.create_from_active(&profile_name);
        Ok(())
    });
}

/// Renames the active profile to `name`.
pub fn rename_profile(ui: &App, state: &State, name: &str) {
    ui.global::<Workbench>()
        .set_editing(SharedString::default());
    change_profiles(ui, state, |all| all.rename_active(name));
}

/// Deletes the active profile, which leaves the standard one active.
pub fn delete_profile(ui: &App, state: &State) {
    ui.global::<Workbench>()
        .set_editing(SharedString::default());
    change_profiles(ui, state, |all| {
        let id = all.active_profile().id;
        all.remove(&id)
    });
}

/// The picker chose the profile at `index` of the built-in one and the player's.
pub fn choose_profile(ui: &App, state: &State, index: i32) {
    let Some((setup, _)) = setup(state) else {
        return;
    };
    let page = ui.global::<Workbench>();
    page.set_offer(SharedString::default());
    page.set_editing(SharedString::default());
    let Some(id) = usize::try_from(index)
        .ok()
        .and_then(|index| setup.profiles.all().get(index).map(|p| p.id.clone()))
    else {
        return;
    };
    change_profiles(ui, state, |all| all.set_active(&id));
}

/// Moves an add-on one place earlier (it wins more) or later in the active profile.
pub fn move_addon(ui: &App, state: &State, name: &str, earlier: bool) {
    change_profiles(ui, state, |all| {
        all.edit_active(|profile| profile.move_addon(name, earlier))
    });
}
