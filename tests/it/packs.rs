//! A data pack and a map pack published into a bucket copy install again through `delivery::packs`.
//! A player's own map file is never overwritten, and an update removes only unchanged files the
//! pack placed.

use super::publish::{DirBucket, Key, stage};
use crate::common::feed::manifest_key;
use genonline_launcher::{
    delivery::publish::{self, PackRequest, Request},
    delivery::{
        self, ContentKeys, Target,
        packs::{self, MapRecord, PackKind},
    },
    game::{
        datapacks,
        detect::Game,
        layout, patch_pack,
        profiles::Profile,
        store::{self, Choices, EosNeed, Targets, Wanted},
        version, versions,
    },
    settings::json::Channel,
    updater::{Cancel, diskspace::SystemFreeSpace},
};
use std::{fs, path::Path};

fn request<'a>(
    kind: PackKind,
    name: &'a str,
    release: &'a str,
    stage: &'a Path,
    out: &'a Path,
) -> PackRequest<'a> {
    PackRequest {
        game: Game::ZeroHour,
        channel: kind.per_channel().then_some(Channel::Live),
        kind,
        name,
        release,
        stage,
        out,
        sequence: None,
        title: None,
        summary: None,
        client_release: None,
        required: None,
    }
}

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

#[test]
fn the_community_patch_installs_for_both_clients_from_one_download() {
    let (dir, key) = (tempfile::tempdir().unwrap(), Key::generate());
    let stage = dir.path().join("patch");
    write(&stage.join("community_patch.big"), &[5u8; 30_000]);
    let out = dir.path().join("bucket");
    let sign = |data: &[u8]| key.sign(data);
    let published = publish::publish_pack(
        &request(PackKind::Data, "community_patch", "1.0.1", &stage, &out),
        Some(&sign),
    )
    .unwrap();
    assert_eq!((published.sequence, published.files), (1, 1));

    let keys = ContentKeys::parse(&[key.public()]).unwrap();
    let bucket = DirBucket(&out);
    let index = packs::read_index(&bucket, &keys, Game::ZeroHour, Channel::Live).unwrap();
    let pack = index.get("community_patch").unwrap();
    assert_eq!(
        (pack.kind, pack.release.as_str()),
        (PackKind::Data, "1.0.1")
    );
    let manifest = packs::read_manifest(&bucket, &keys, Game::ZeroHour, pack).unwrap();
    let game_folder = dir.path().join("zerohour");
    let hash = packs::install_data(&bucket, &manifest, &game_folder, &Cancel::new()).unwrap();
    let archive = packs::data_archive(&game_folder, "community_patch", "1.0.1");
    assert_eq!(fs::read(&archive).unwrap(), vec![5u8; 30_000]);
    assert_eq!(hash.len(), 64);

    // A pack of another kind under the same name and a lower sequence are refused.
    assert!(
        publish::publish_pack(
            &request(PackKind::Maps, "community_patch", "1.0.2", &stage, &out),
            Some(&sign),
        )
        .is_err()
    );
    let mut lower = request(PackKind::Data, "community_patch", "1.0.2", &stage, &out);
    lower.sequence = Some(1);
    assert!(publish::publish_pack(&lower, Some(&sign)).is_err());
}

#[test]
fn an_unsigned_or_altered_pack_index_is_refused() {
    let (dir, key) = (tempfile::tempdir().unwrap(), Key::generate());
    let stage = dir.path().join("patch");
    write(&stage.join("community_patch.big"), b"patch");
    let out = dir.path().join("bucket");
    publish::publish_pack(
        &request(PackKind::Data, "community_patch", "1.0.1", &stage, &out),
        None,
    )
    .unwrap();
    let keys = ContentKeys::parse(&[key.public()]).unwrap();
    assert!(packs::read_index(&DirBucket(&out), &keys, Game::ZeroHour, Channel::Live).is_err());

    let sign = |data: &[u8]| key.sign(data);
    publish::publish_pack(
        &request(PackKind::Data, "community_patch", "1.0.2", &stage, &out),
        Some(&sign),
    )
    .unwrap();
    let index = out.join("v1/packs/live/zerohour.json");
    let text = fs::read_to_string(&index)
        .unwrap()
        .replace("1.0.2", "1.0.3");
    fs::write(&index, text).unwrap();
    assert!(packs::read_index(&DirBucket(&out), &keys, Game::ZeroHour, Channel::Live).is_err());
}

#[test]
fn a_map_pack_keeps_player_files_and_removes_only_its_own_unchanged_files() {
    let (dir, key) = (tempfile::tempdir().unwrap(), Key::generate());
    let sign = |data: &[u8]| key.sign(data);
    let keys = ContentKeys::parse(&[key.public()]).unwrap();
    let out = dir.path().join("bucket");
    let maps = dir.path().join("Maps");
    let record = dir.path().join("packs/zerohour/tournament.json");
    let install = |release: &str| {
        let bucket = DirBucket(&out);
        let index = packs::read_global_index(&bucket, &keys, Game::ZeroHour).unwrap();
        let pack = index.get("tournament").unwrap();
        assert_eq!(pack.release, release);
        let manifest = packs::read_manifest(&bucket, &keys, Game::ZeroHour, pack).unwrap();
        packs::install_maps(
            &bucket,
            &manifest,
            pack.sequence,
            &maps,
            &record,
            &Cancel::new(),
        )
        .unwrap()
    };

    let first = dir.path().join("stage1");
    write(&first.join("Desert/Desert.map"), b"desert 1");
    write(&first.join("Desert/Desert.tga"), b"desert preview");
    write(&first.join("Island/Island.map"), b"island 1");
    write(&first.join("Mine/Mine.map"), b"pack mine");
    // The player has a map of the same name.
    write(&maps.join("Mine/Mine.map"), b"player mine");
    publish::publish_pack(
        &request(PackKind::Maps, "tournament", "2026.12", &first, &out),
        Some(&sign),
    )
    .unwrap();
    let installed = install("2026.12");
    assert_eq!(installed.written, 3);
    assert_eq!(installed.kept, ["Mine/Mine.map"]);
    assert_eq!(
        fs::read(maps.join("Mine/Mine.map")).unwrap(),
        b"player mine"
    );
    assert_eq!(
        fs::read(maps.join("Desert/Desert.map")).unwrap(),
        b"desert 1"
    );
    let placed = MapRecord::read(&record).unwrap();
    assert_eq!(placed.files.len(), 3, "the player's file is not recorded");

    // The next release drops Island and changes Desert. The player edited Desert.tga.
    write(&maps.join("Desert/Desert.tga"), b"player edit");
    let second = dir.path().join("stage2");
    write(&second.join("Desert/Desert.map"), b"desert 2");
    write(&second.join("Desert/Desert.tga"), b"desert preview 2");
    publish::publish_pack(
        &request(PackKind::Maps, "tournament", "2026.12.1", &second, &out),
        Some(&sign),
    )
    .unwrap();
    let updated = install("2026.12.1");
    assert_eq!(
        fs::read(maps.join("Desert/Desert.map")).unwrap(),
        b"desert 2"
    );
    assert_eq!(
        fs::read(maps.join("Desert/Desert.tga")).unwrap(),
        b"player edit"
    );
    assert_eq!(updated.kept, ["Desert/Desert.tga"]);
    assert!(
        !maps.join("Island").exists(),
        "an unchanged map the pack placed goes"
    );
    assert_eq!(updated.removed, 1);

    // A pack the index no longer lists removes what it placed and nothing else.
    assert_eq!(packs::remove_maps(&maps, &record).unwrap(), 1);
    assert!(!maps.join("Desert/Desert.map").exists());
    assert_eq!(
        fs::read(maps.join("Desert/Desert.tga")).unwrap(),
        b"player edit"
    );
    assert_eq!(
        fs::read(maps.join("Mine/Mine.map")).unwrap(),
        b"player mine"
    );
    assert!(!record.exists());
}

/// Live Play without a patch file: the feed's release lands where the client loads it, and the
/// detection names it from then on, also when the configuration never heard of it.
#[test]
fn the_community_patch_comes_from_the_feed() {
    let (dir, key) = (tempfile::tempdir().unwrap(), Key::generate());
    let stage = dir.path().join("patch");
    write(&stage.join("community_patch.big"), b"patch 1.0.2 bytes");
    let out = dir.path().join("bucket");
    let sign = |data: &[u8]| key.sign(data);
    publish::publish_pack(
        &request(PackKind::Data, "community_patch", "1.0.2", &stage, &out),
        Some(&sign),
    )
    .unwrap();
    let keys = ContentKeys::parse(&[key.public()]).unwrap();
    let settings = genonline_launcher::settings::config::UpdaterSettings::load_validated().unwrap();
    let cache = dir.path().join("versions.json");
    let request = |documents: &Path| patch_pack::Request {
        game: Game::ZeroHour,
        enabled: true,
        game_folder: dir.path().join("zerohour"),
        documents_file: documents.to_path_buf(),
        known: version::known_patch_hashes(&settings, &cache),
        channel_release: patch_pack::channel_release(&cache, Channel::Live),
    };
    let docs = dir.path().join("docs/patch.big");
    assert!(!patch_pack::ready(&request(&docs)));
    let release = patch_pack::install_from_feed(
        &DirBucket(&out),
        &keys,
        Channel::Live,
        &request(&docs),
        &cache,
        &Cancel::new(),
    )
    .unwrap();
    assert_eq!(release, "1.0.2");
    assert!(patch_pack::ready(&request(&docs)));
    // Each channel loads the release its own feed installed, not the newest on disk.
    let game_folder = dir.path().join("zerohour");
    let newer = datapacks::pack_archive(
        &game_folder,
        &datapacks::PackName {
            name: datapacks::COMMUNITY_PATCH.to_owned(),
            version: "1.0.3".to_owned(),
        },
    );
    write(&newer, b"test channel patch");
    let loaded = |channel| {
        datapacks::community_patch_release(
            &game_folder,
            patch_pack::channel_release(&cache, channel),
        )
    };
    assert_eq!(loaded(Channel::Live).as_deref(), Some("1.0.2"));
    assert_eq!(loaded(Channel::Test).as_deref(), Some("1.0.3"));
    assert!(patch_pack::ready(&request(&docs)), "live keeps its release");
    // Without a published patch Play is told why.
    let empty = dir.path().join("empty");
    fs::create_dir_all(&empty).unwrap();
    let error = patch_pack::install_from_feed(
        &DirBucket(&empty),
        &keys,
        Channel::Live,
        &request(&docs),
        &cache,
        &Cancel::new(),
    )
    .unwrap_err();
    // A missing index is a failed fetch with its reason, not "no patch exists".
    assert!(
        error.contains("could not be fetched") && error.contains("404"),
        "{error}"
    );
    // An index without the patch says so.
    publish::publish_pack(
        &PackRequest {
            game: Game::ZeroHour,
            channel: Some(Channel::Live),
            kind: PackKind::Data,
            name: "other_data",
            release: "1",
            stage: &stage,
            out: &empty,
            sequence: None,
            title: None,
            summary: None,
            client_release: None,
            required: None,
        },
        Some(&sign),
    )
    .unwrap();
    let error = patch_pack::install_from_feed(
        &DirBucket(&empty),
        &keys,
        Channel::Live,
        &request(&docs),
        &cache,
        &Cancel::new(),
    )
    .unwrap_err();
    assert!(error.contains("lists no community patch"), "{error}");
}

/// The launcher's sync follows the index: a new release installs, an unchanged one is left alone,
/// and a pack the index drops goes.
#[test]
fn map_packs_follow_the_signed_index() {
    let (dir, key) = (tempfile::tempdir().unwrap(), Key::generate());
    let sign = |data: &[u8]| key.sign(data);
    let keys = ContentKeys::parse(&[key.public()]).unwrap();
    let out = dir.path().join("bucket");
    let (maps, records) = (dir.path().join("Maps"), dir.path().join("records"));
    let stage = dir.path().join("stage");
    write(&stage.join("Arena/Arena.map"), b"arena");
    publish::publish_pack(
        &request(PackKind::Maps, "ladder", "1", &stage, &out),
        Some(&sign),
    )
    .unwrap();
    let sync = || {
        packs::sync_maps(
            &DirBucket(&out),
            &keys,
            Game::ZeroHour,
            &maps,
            &records,
            &|_| true,
            &Cancel::new(),
        )
        .unwrap()
    };
    assert_eq!(sync().installed.len(), 1);
    assert!(
        sync().installed.is_empty(),
        "the same release is not installed again"
    );
    assert_eq!(
        packs::placed_map_folders(&records),
        ["arena".to_owned()].into_iter().collect()
    );
    // The map index is the game's, not a channel's: a channel's data index has no maps.
    assert!(out.join("v1/packs/zerohour/global.json").is_file());
    assert!(!out.join("v1/packs/live/zerohour.json").exists());
    // The index without the pack: another map pack replaces it.
    fs::remove_file(out.join("v1/packs/zerohour/global.json")).unwrap();
    let other = dir.path().join("other");
    write(&other.join("Coast/Coast.map"), b"coast");
    publish::publish_pack(
        &request(PackKind::Maps, "season", "1", &other, &out),
        Some(&sign),
    )
    .unwrap();
    assert_eq!(sync().removed, ["ladder"]);
    assert!(!maps.join("Arena").exists());
    assert_eq!(
        packs::placed_map_folders(&records),
        ["coast".to_owned()].into_iter().collect()
    );
}

/// A map pack whose files went missing from Maps, or were changed by the player, is checked
/// against its record on every sync: missing files install again, and a player's change is kept
/// and left out of the record.
#[test]
fn a_map_pack_checks_its_files_on_every_sync() {
    let (dir, key) = (tempfile::tempdir().unwrap(), Key::generate());
    let sign = |data: &[u8]| key.sign(data);
    let keys = ContentKeys::parse(&[key.public()]).unwrap();
    let out = dir.path().join("bucket");
    let (maps, records) = (dir.path().join("Maps"), dir.path().join("records"));
    let stage = dir.path().join("stage");
    write(&stage.join("Arena/Arena.map"), b"arena");
    write(&stage.join("Arena/Arena.tga"), b"preview");
    publish::publish_pack(
        &request(PackKind::Maps, "ladder", "1", &stage, &out),
        Some(&sign),
    )
    .unwrap();
    let sync = || {
        packs::sync_maps(
            &DirBucket(&out),
            &keys,
            Game::ZeroHour,
            &maps,
            &records,
            &|_| true,
            &Cancel::new(),
        )
        .unwrap()
    };
    assert_eq!(sync().installed.len(), 1);
    assert!(sync().installed.is_empty(), "a complete pack is left alone");

    // One file deleted: the next sync brings it back.
    fs::remove_file(maps.join("Arena/Arena.map")).unwrap();
    let repaired = sync();
    assert_eq!(repaired.installed.len(), 1);
    assert_eq!(repaired.installed[0].1.written, 1);
    assert_eq!(fs::read(maps.join("Arena/Arena.map")).unwrap(), b"arena");

    // The whole Maps folder deleted: every file comes back.
    fs::remove_dir_all(&maps).unwrap();
    let repaired = sync();
    assert_eq!(repaired.installed.len(), 1);
    assert_eq!(repaired.installed[0].1.written, 2);
    assert_eq!(fs::read(maps.join("Arena/Arena.map")).unwrap(), b"arena");
    assert_eq!(
        fs::read(maps.join("Arena/Arena.tga")).unwrap(),
        b"preview"
    );
    assert!(sync().installed.is_empty(), "complete again");

    // A file the player changed, even without changing its size, is kept, not overwritten,
    // and leaves the record.
    fs::write(maps.join("Arena/Arena.tga"), b"Preview").unwrap();
    let kept = sync();
    assert_eq!(kept.installed.len(), 1);
    assert_eq!(kept.installed[0].1.written, 0);
    assert_eq!(kept.installed[0].1.kept, ["Arena/Arena.tga"]);
    assert_eq!(
        fs::read(maps.join("Arena/Arena.tga")).unwrap(),
        b"Preview"
    );
    assert!(sync().installed.is_empty(), "the player's file is settled");
}

/// A map pack has no channel and a data pack needs one, a name keeps its kind across indexes, and
/// the live and the test patch can differ while the maps cannot.
#[test]
fn map_packs_are_global_and_data_packs_per_channel() {
    let (dir, key) = (tempfile::tempdir().unwrap(), Key::generate());
    let sign = |data: &[u8]| key.sign(data);
    let keys = ContentKeys::parse(&[key.public()]).unwrap();
    let out = dir.path().join("bucket");
    let maps = dir.path().join("maps");
    write(&maps.join("Arena/Arena.map"), b"arena");
    let mut with_channel = request(PackKind::Maps, "ladder", "1", &maps, &out);
    with_channel.channel = Some(Channel::Test);
    assert!(publish::publish_pack(&with_channel, Some(&sign)).is_err());
    let data = dir.path().join("data");
    write(&data.join("community_patch.big"), b"patch");
    let mut without_channel = request(PackKind::Data, "community_patch", "1", &data, &out);
    without_channel.channel = None;
    assert!(publish::publish_pack(&without_channel, Some(&sign)).is_err());

    publish::publish_pack(
        &request(PackKind::Maps, "ladder", "1", &maps, &out),
        Some(&sign),
    )
    .unwrap();
    publish::publish_pack(
        &request(PackKind::Data, "community_patch", "1.0.1", &data, &out),
        Some(&sign),
    )
    .unwrap();
    let mut test_patch = request(PackKind::Data, "community_patch", "1.0.2", &data, &out);
    test_patch.channel = Some(Channel::Test);
    publish::publish_pack(&test_patch, Some(&sign)).unwrap();
    let bucket = DirBucket(&out);
    let release = |channel| {
        packs::read_index(&bucket, &keys, Game::ZeroHour, channel)
            .unwrap()
            .get("community_patch")
            .unwrap()
            .release
            .clone()
    };
    assert_eq!(release(Channel::Live), "1.0.1");
    assert_eq!(release(Channel::Test), "1.0.2");
    let map_index = packs::read_global_index(&bucket, &keys, Game::ZeroHour).unwrap();
    assert_eq!(map_index.packs.len(), 1);
    assert!(
        publish::publish_pack(
            &request(PackKind::Data, "ladder", "2", &data, &out),
            Some(&sign)
        )
        .is_err()
    );
    assert!(
        publish::publish_pack(
            &request(PackKind::Maps, "community_patch", "2", &maps, &out),
            Some(&sign)
        )
        .is_err()
    );
}

/// A plugin the Workbench offers leaves the client release but stays in its catalog, installs
/// into that release's version folder, survives a repair of the client and can be removed.
#[test]
fn a_store_plugin_installs_beside_its_client_release() {
    let (dir, key) = (tempfile::tempdir().unwrap(), Key::generate());
    let sign = |data: &[u8]| key.sign(data);
    let keys = ContentKeys::parse(&[key.public()]).unwrap();
    let out = dir.path().join("bucket");
    let client_stage = stage(dir.path());
    let store_plugins = ["genonline_eos".to_owned()];
    publish::publish(
        &Request {
            game: Game::ZeroHour,
            release: "2026.12.0",
            channel: Channel::Live,
            stage: &client_stage,
            out: &out,
            sequence: None,
            replay: None,
            store_plugins: &store_plugins,
            expires: None,
            min_launcher: None,
        },
        Some(&sign),
    )
    .unwrap();
    let release = fs::read_to_string(out.join(manifest_key("2026.12.0"))).unwrap();
    assert!(
        !release.contains("plugins/genonline_eos"),
        "the release leaves the plugin out"
    );

    let plugin_stage = dir.path().join("plugin");
    write(
        &plugin_stage.join("plugins/genonline_eos/genonline_eos.dll"),
        &[4u8; 3000],
    );
    write(
        &plugin_stage.join("plugins/genonline_eos/plugin.manifest"),
        b"manifest",
    );
    let mut plugin = request(
        PackKind::Plugin,
        "genonline_eos",
        "2026.12.0",
        &plugin_stage,
        &out,
    );
    assert!(
        publish::publish_pack(&plugin, Some(&sign)).is_err(),
        "a plugin names its client release"
    );
    plugin.client_release = Some("2026.12.0");
    plugin.title = Some("EOS plugin");
    publish::publish_pack(&plugin, Some(&sign)).unwrap();

    let bucket = DirBucket(&out);
    let game_folder = dir.path().join("zerohour");
    let target = |floor| Target {
        root: &game_folder,
        floor,
        retail: None,
        inside_retail: false,
        space: &SystemFreeSpace,
    };
    let installed = delivery::install(
        &bucket,
        &keys,
        Game::ZeroHour,
        Channel::Live,
        &target(0),
        &Cancel::new(),
        &|_, _| {},
    )
    .unwrap();
    let version = layout::versions_dir(&game_folder).join(&installed.version);
    let index = packs::read_index(&bucket, &keys, Game::ZeroHour, Channel::Live).unwrap();
    let pack = index.get("genonline_eos").unwrap();
    assert_eq!(pack.title.as_deref(), Some("EOS plugin"));
    let manifest = packs::read_manifest(&bucket, &keys, Game::ZeroHour, pack).unwrap();
    assert_eq!(manifest.client_release.as_deref(), Some("2026.12.0"));
    let folder = version.join("plugins/genonline_eos");
    assert_eq!(
        packs::install_plugin(&bucket, &manifest, &version, &Cancel::new()).unwrap(),
        2
    );
    fs::write(folder.join("stray.dll"), b"stray").unwrap();
    assert_eq!(
        packs::install_plugin(&bucket, &manifest, &version, &Cancel::new()).unwrap(),
        0
    );
    assert!(
        !folder.join("stray.dll").exists(),
        "a file the plugin does not list goes"
    );

    // A repair of the client keeps the plugin it does not ship.
    delivery::install(
        &bucket,
        &keys,
        Game::ZeroHour,
        Channel::Live,
        &target(installed.sequence),
        &Cancel::new(),
        &|_, _| {},
    )
    .unwrap();
    assert_eq!(
        fs::read(folder.join("genonline_eos.dll")).unwrap(),
        vec![4u8; 3000]
    );

    packs::remove_plugin(&version, "genonline_eos").unwrap();
    assert!(!folder.exists());
    packs::remove_plugin(&version, "genonline_eos").unwrap();
}

/// The Workbench follows the profiles: map packs are on until the active profile turns them off,
/// an add-on downloads once while any profile loads it, a plugin installs once chosen and only for
/// the client release its catalog belongs to, and a removed item goes. The list carries the titles
/// the publisher gave, the profile's add-ons first.
#[test]
fn the_store_sync_follows_the_profiles() {
    let (dir, key) = (tempfile::tempdir().unwrap(), Key::generate());
    let sign = |data: &[u8]| key.sign(data);
    let keys = ContentKeys::parse(&[key.public()]).unwrap();
    let out = dir.path().join("bucket");
    let client_stage = stage(dir.path());
    publish::publish(
        &Request {
            game: Game::ZeroHour,
            release: "2026.12.0",
            channel: Channel::Live,
            stage: &client_stage,
            out: &out,
            sequence: None,
            replay: None,
            store_plugins: &["genonline_eos".to_owned()],
            expires: None,
            min_launcher: None,
        },
        Some(&sign),
    )
    .unwrap();
    let maps = dir.path().join("maps_stage");
    write(&maps.join("Arena/Arena.map"), b"arena");
    publish::publish_pack(
        &request(PackKind::Maps, "ladder", "1", &maps, &out),
        Some(&sign),
    )
    .unwrap();
    let addon = dir.path().join("addon_stage");
    write(&addon.join("control_bar_pro.big"), b"control bar");
    let mut addon_request = request(PackKind::Addon, "control_bar_pro", "1.2", &addon, &out);
    addon_request.title = Some("Control Bar Pro");
    addon_request.summary = Some("A cleaner command bar");
    publish::publish_pack(&addon_request, Some(&sign)).unwrap();
    let plugin = dir.path().join("plugin_stage");
    write(
        &plugin.join("plugins/genonline_eos/genonline_eos.dll"),
        &[4u8; 3000],
    );
    let mut plugin_request = request(
        PackKind::Plugin,
        "genonline_eos",
        "2026.12.0",
        &plugin,
        &out,
    );
    plugin_request.client_release = Some("2026.12.0");
    publish::publish_pack(&plugin_request, Some(&sign)).unwrap();
    let patch = dir.path().join("patch_stage");
    write(&patch.join("community_patch.gpk"), b"patch");
    publish::publish_pack(
        &request(PackKind::Data, "community_patch", "1.0.1", &patch, &out),
        Some(&sign),
    )
    .unwrap();

    let bucket = DirBucket(&out);
    let game_folder = dir.path().join("zerohour");
    let installed = delivery::install(
        &bucket,
        &keys,
        Game::ZeroHour,
        Channel::Live,
        &Target {
            root: &game_folder,
            floor: 0,
            retail: None,
            inside_retail: false,
            space: &SystemFreeSpace,
        },
        &Cancel::new(),
        &|_, _| {},
    )
    .unwrap();
    versions::point_channel(
        &game_folder,
        Game::ZeroHour,
        Channel::Live,
        &installed.version,
    )
    .unwrap();
    let version = layout::versions_dir(&game_folder).join(&installed.version);
    let (maps_dir, records) = (dir.path().join("Maps"), dir.path().join("records"));
    let mut choices = Choices::default();
    let targets = |eos| Targets {
        game: Game::ZeroHour,
        channel: Channel::Live,
        game_folder: Some(&game_folder),
        maps_dir: &maps_dir,
        map_records: &records,
        eos,
    };
    let none = EosNeed::default();
    let mut mine = Profile {
        id: "mine".into(),
        name: "Mine".into(),
        ..Profile::default()
    };
    let plain = Profile {
        id: "plain".into(),
        name: "Plain".into(),
        ..Profile::default()
    };
    let wanted = |profile: &'_ Profile, in_use: &'_ [String], choices: &'_ Choices| {
        (profile.clone(), in_use.to_vec(), choices.clone())
    };
    let run = |eos, (profile, in_use, choices): (Profile, Vec<String>, Choices)| {
        let wanted = Wanted {
            profile: &profile,
            addons_in_use: &in_use,
            choices: &choices,
        };
        store::sync(&bucket, &keys, &targets(eos), &wanted, &Cancel::new()).unwrap()
    };
    let list = |eos, (profile, in_use, choices): (Profile, Vec<String>, Choices)| {
        let wanted = Wanted {
            profile: &profile,
            addons_in_use: &in_use,
            choices: &choices,
        };
        store::items(&bucket, &keys, &targets(eos), &wanted).unwrap()
    };

    let listed = list(none, wanted(&mine, &[], &choices));
    let titles: Vec<_> = listed.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "community_patch",
            "Control Bar Pro",
            "genonline_eos",
            "ladder"
        ]
    );
    assert_eq!(listed[1].summary, "A cleaner command bar");
    // The channel's patch release is on in every profile until the profile turns it off.
    assert!(listed[0].installed && listed[0].release == "1.0.1");
    let mut vanilla = mine.clone();
    vanilla.set_community_patch(false);
    assert!(!list(none, wanted(&vanilla, &[], &choices))[0].installed);

    run(none, wanted(&mine, &[], &choices));
    assert!(
        maps_dir.join("Arena/Arena.map").is_file(),
        "map packs come by default"
    );
    let archive = packs::data_archive(&game_folder, "control_bar_pro", "1.2");
    assert!(!archive.exists(), "an add-on waits for a profile");
    assert!(!version.join("plugins/genonline_eos").exists());

    mine.set_addon("control_bar_pro", true);
    mine.set_map("ladder", false);
    let in_use = ["control_bar_pro".to_owned()];
    let needed = EosNeed {
        needed: true,
        locked: false,
    };
    let synced = run(needed, wanted(&mine, &in_use, &choices));
    assert!(archive.is_file());
    assert!(
        version
            .join("plugins/genonline_eos/genonline_eos.dll")
            .is_file()
    );
    assert!(
        !maps_dir.join("Arena").exists(),
        "a map pack the profile turned off goes"
    );
    assert!(synced.installed.contains(&"control_bar_pro".to_owned()));
    let listed = list(needed, wanted(&mine, &in_use, &choices));
    assert_eq!(listed[0].order, Some(0), "the profile's add-on comes first");
    assert!(listed[0].installed);

    // Another profile is active: its maps return, and the add-on another profile loads stays
    // downloaded, off in this one.
    run(needed, wanted(&plain, &in_use, &choices));
    assert!(maps_dir.join("Arena/Arena.map").is_file());
    assert!(archive.is_file(), "the download serves every profile");
    let listed = list(needed, wanted(&plain, &in_use, &choices));
    assert!(
        listed
            .iter()
            .any(|item| item.name == "control_bar_pro" && !item.installed && item.order.is_none())
    );

    mine.set_addon("control_bar_pro", false);
    choices.set(Game::ZeroHour, "genonline_eos", PackKind::Plugin, false);
    run(needed, wanted(&mine, &[], &choices));
    assert!(!archive.exists(), "no profile loads it any more");
    assert!(!version.join("plugins/genonline_eos").exists());
    // Easy Anti-Cheat keeps the EOS plugin whatever the choice.
    let locked = EosNeed {
        needed: true,
        locked: true,
    };
    run(locked, wanted(&mine, &[], &choices));
    assert!(version.join("plugins/genonline_eos").is_dir());
    let listed = list(locked, wanted(&mine, &[], &choices));
    assert!(
        listed
            .iter()
            .any(|item| item.name == "genonline_eos" && item.locked && item.installed)
    );
}

#[test]
fn a_required_map_pack_stays_on_in_every_profile() {
    let (dir, key) = (tempfile::tempdir().unwrap(), Key::generate());
    let sign = |data: &[u8]| key.sign(data);
    let keys = ContentKeys::parse(&[key.public()]).unwrap();
    let out = dir.path().join("bucket");
    let maps = dir.path().join("maps_stage");
    write(&maps.join("Arena/Arena.map"), b"arena");
    let mut first = request(PackKind::Maps, "quickmatch", "1", &maps, &out);
    first.required = Some(true);
    publish::publish_pack(&first, Some(&sign)).unwrap();
    write(&maps.join("Arena/Arena.tga"), b"preview");
    publish::publish_pack(
        &request(PackKind::Maps, "quickmatch", "2", &maps, &out),
        Some(&sign),
    )
    .unwrap();

    let bucket = DirBucket(&out);
    let (maps_dir, records) = (dir.path().join("Maps"), dir.path().join("records"));
    let targets = Targets {
        game: Game::ZeroHour,
        channel: Channel::Live,
        game_folder: None,
        maps_dir: &maps_dir,
        map_records: &records,
        eos: EosNeed::default(),
    };
    let mut profile = Profile {
        id: "mine".into(),
        name: "Mine".into(),
        ..Profile::default()
    };
    profile.set_map("quickmatch", false);
    let choices = Choices::default();
    let wanted = Wanted {
        profile: &profile,
        addons_in_use: &[],
        choices: &choices,
    };
    let items = store::items(&bucket, &keys, &targets, &wanted).unwrap();
    assert!(
        items[0].installed && items[0].locked,
        "a later release keeps the pack required"
    );
    store::sync(&bucket, &keys, &targets, &wanted, &Cancel::new()).unwrap();
    assert!(
        maps_dir.join("Arena/Arena.map").is_file(),
        "a profile cannot turn a required map pack off"
    );
}
