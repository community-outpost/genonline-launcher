//! A replay whose client and community patch are gone: the signed list names them, they install
//! beside the versions the channels use, and the replay then plays with the data it recorded.

use crate::publish::{DirBucket, Key};
use genonline_launcher::{
    Language,
    content::{
        library::{self, ReplayTarget, Sources},
        replays::DataSet,
    },
    delivery::{
        ContentKeys, DeliveryError, Target,
        packs::PackKind,
        publish::{self, PackRequest, PublishError, ReplaysRequest, Request},
        replays::{self, Needs, ReplayIndex},
    },
    game::{detect::Game, launch::LaunchOptions, layout, versions},
    inicheck::{big, client::GameFiles},
    settings::json::Channel,
    updater::{Cancel, diskspace::SystemFreeSpace},
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

const GAME: Game = Game::ZeroHour;
const WEAPON: &str = "Data\\INI\\Weapon.ini";
const COLORS: &str = "Data\\INI\\Multiplayer\\Colors.ini";

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// A bucket with two client releases and the patch 1.0.1, its replay list, and a player's folders.
struct World {
    dir: tempfile::TempDir,
    key: Key,
}

impl World {
    fn new() -> Self {
        let world = Self {
            dir: tempfile::tempdir().unwrap(),
            key: Key::generate(),
        };
        write(
            &world.retail().join("INIZH.big"),
            &big::build(&[(WEAPON, b"retail weapon")]),
        );
        for script in ["SkirmishScripts.scb", "MultiplayerScripts.scb"] {
            write(
                &world.retail().join("Data").join("Scripts").join(script),
                b"script",
            );
        }
        for (release, built, colors) in [
            ("2026.12.2", "Dec  6 2026 20:26:17", "four colors"),
            ("2026.12.3", "Dec 12 2026 01:27:12", "twelve colors"),
        ] {
            let stage = world.dir.path().join(release);
            write(
                &stage.join("genonline_zerohour.exe"),
                format!("MZ {release} {built}").as_bytes(),
            );
            write(&stage.join("shared.dll"), b"the same in both");
            write(
                &stage
                    .join("data")
                    .join(format!("genonline_zerohour@{release}.gpk")),
                &big::build(&[(COLORS, colors.as_bytes())]),
            );
            let sign = |data: &[u8]| world.key.sign(data);
            publish::publish(
                &Request {
                    game: GAME,
                    release,
                    channel: Channel::Live,
                    stage: &stage,
                    out: &world.bucket(),
                    sequence: None,
                    replay: None,
                    store_plugins: &[],
                    expires: None,
                    min_launcher: None,
                },
                Some(&sign),
            )
            .unwrap();
        }
        world.publish_patch("1.0.1", b"patched weapon");
        world.publish_list(&[]).unwrap();
        world
    }

    fn retail(&self) -> PathBuf {
        self.dir.path().join("retail")
    }

    fn bucket(&self) -> PathBuf {
        self.dir.path().join("bucket")
    }

    /// The player's game folder.
    fn root(&self) -> PathBuf {
        self.dir.path().join("genonline").join("zerohour")
    }

    fn publish_patch(&self, release: &str, weapon: &[u8]) {
        let stage = self.dir.path().join(format!("patch {release}"));
        write(
            &stage.join("500_900_CommunityPatch_CoreINI.big"),
            &big::build(&[(WEAPON, weapon)]),
        );
        let sign = |data: &[u8]| self.key.sign(data);
        publish::publish_pack(
            &PackRequest {
                game: GAME,
                channel: Some(Channel::Live),
                kind: PackKind::Data,
                name: "community_patch",
                release,
                stage: &stage,
                out: &self.bucket(),
                sequence: None,
                title: None,
                summary: None,
                client_release: None,
                required: None,
            },
            Some(&sign),
        )
        .unwrap();
    }

    fn publish_list(&self, remove: &[String]) -> Result<ReplayIndex, PublishError> {
        let retail = GameFiles::read(GAME.into(), &self.retail())
            .unwrap()
            .retail_crc(None);
        let sign = |data: &[u8]| self.key.sign(data);
        publish::publish_replays_for(
            &ReplaysRequest {
                game: GAME,
                out: &self.bucket(),
                retail: &self.retail(),
                releases: &[],
                remove,
            },
            retail,
            Some(&sign),
        )
    }

    fn keys(&self) -> ContentKeys {
        ContentKeys::parse(&[self.key.public()]).unwrap()
    }

    fn index(&self) -> Result<ReplayIndex, DeliveryError> {
        replays::read_index(
            &DirBucket(&self.bucket()),
            &self.keys(),
            replays::WINDOWS_I686,
            GAME,
        )
    }

    fn install(&self, needs: &Needs, cancel: &Cancel) -> Result<(), DeliveryError> {
        replays::install(
            &DirBucket(&self.bucket()),
            &self.keys(),
            GAME,
            needs,
            &Target {
                root: &self.root(),
                floor: 0,
                retail: None,
                inside_retail: false,
                space: &SystemFreeSpace,
            },
            cancel,
            &|_, _| {},
        )
    }

    /// The row of a replay that `release` recorded with the data of `patch`.
    fn row(&self, release: &str, patch: Option<&str>, listed: bool) -> library::Row {
        let index = self.index().unwrap();
        let client = index.client(release).unwrap();
        let data = client
            .data
            .iter()
            .find(|data| data.patch.as_deref() == patch)
            .unwrap();
        let user_data = self.dir.path().join("user");
        let mut replay = b"GENREP".to_vec();
        replay.extend([0u8; 22]);
        for text in ["Last Replay", "", "Version 1.04", "Dec  6 2026 20:26:17"] {
            if text.is_empty() {
                replay.extend([0u8; 16]);
                continue;
            }
            replay.extend(text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        }
        replay.extend(((1u32 << 16) | 4).to_le_bytes());
        replay.extend(client.replay.exe_crc.to_le_bytes());
        replay.extend(data.ini_crc.to_le_bytes());
        replay.extend(b"US=1;M=00maps/x;S=HAlice,0:X:;\0");
        write(&user_data.join("Replays").join("a.rep"), &replay);
        library::replay_rows(&Sources {
            language: Language::English,
            game: GAME,
            user_data,
            retail: self.retail(),
            game_folder: Some(self.root()),
            map_cache: PathBuf::new(),
            map_records: PathBuf::new(),
            replay_index: listed.then(|| Arc::new(index)),
        })
        .remove(0)
    }

    /// The `data.include` the replay would start with.
    fn include(&self, target: &ReplayTarget) -> Vec<PathBuf> {
        // The current release's pack, which an older client cannot read.
        let current = self
            .root()
            .join(r"live\data\genonline_zerohour@2026.12.3.gpk")
            .to_string_lossy()
            .into_owned();
        let plan = library::plan_replay(
            GAME,
            target,
            &self.root(),
            &self.retail(),
            &self.root().join("genonline"),
            Some(&[current]),
            LaunchOptions {
                windowed: false,
                width: 800,
                height: 600,
            },
        )
        .unwrap();
        let at = plan
            .args
            .iter()
            .rposition(|arg| arg == "-settings")
            .unwrap();
        let overlay: serde_json::Value =
            serde_json::from_str(&plan.args[at + 1].to_string_lossy()).unwrap();
        serde_json::from_value(overlay["data"]["include"].clone()).unwrap()
    }
}

#[test]
fn a_replay_downloads_its_client_and_patch_and_plays_with_the_data_it_recorded() {
    let world = World::new();
    let unlisted = world.row("2026.12.2", Some("1.0.1"), false);
    assert!(!unlisted.playable && unlisted.replay.unwrap().needs.is_empty());

    let row = world.row("2026.12.2", Some("1.0.1"), true);
    assert!(row.playable);
    assert_eq!(row.note, "Needs 2026.12.2, Community Patch 1.0.1");
    let target = row.replay.unwrap();
    assert_eq!(target.client, None);
    assert_eq!(
        target.data,
        Some(DataSet::CommunityPatch("1.0.1".into())),
        "the list names the data, since nothing here can"
    );
    assert!(
        target.clone().with_downloads(&world.root(), GAME).is_none(),
        "nothing is there yet"
    );

    world.install(&target.needs, &Cancel::new()).unwrap();
    let target = target.with_downloads(&world.root(), GAME).unwrap();
    let own = layout::versions_dir(&layout::replays_dir(&world.root()));
    let client = own.join("genonline_zerohour@2026.12.2");
    assert_eq!(target.client.as_deref(), Some(client.as_path()));
    assert_eq!(
        world.include(&target),
        [
            client.join(r"data\genonline_zerohour@2026.12.2.gpk"),
            own.join(r"community_patch@1.0.1\community_patch.gpk")
        ]
    );
    assert!(
        !layout::versions_dir(&world.root()).exists(),
        "the versions of the channels are not touched"
    );

    // The next look needs no download, with the list or without it.
    for listed in [true, false] {
        let row = world.row("2026.12.2", Some("1.0.1"), listed);
        assert_eq!(row.note, "Plays with 2026.12.2");
        assert_eq!(row.replay.unwrap(), target);
    }
}

#[test]
fn an_installed_client_only_downloads_the_patch_and_files_are_copied_from_installed_versions() {
    let world = World::new();
    let sign_free = world.keys();
    let installed = genonline_launcher::delivery::install(
        &DirBucket(&world.bucket()),
        &sign_free,
        GAME,
        Channel::Live,
        &Target {
            root: &world.root(),
            floor: 0,
            retail: None,
            inside_retail: false,
            space: &SystemFreeSpace,
        },
        &Cancel::new(),
        &|_, _| {},
    )
    .unwrap();
    assert_eq!(installed.release, "2026.12.3");
    let needs = world
        .row("2026.12.3", Some("1.0.1"), true)
        .replay
        .unwrap()
        .needs;
    assert!(needs.client.is_none() && needs.patch.is_some());
    // The client's own data needs nothing.
    let plain = world.row("2026.12.3", None, true).replay.unwrap();
    assert!(plain.needs.is_empty());
    assert_eq!(plain.data, Some(DataSet::Retail));

    // Without its object in the bucket, the shared file can only come from the installed version.
    let shared = genonline_launcher::platform::fsutil::sha256_hex_upper(b"the same in both");
    fs::remove_file(
        world
            .bucket()
            .join("v1/store")
            .join(shared.to_ascii_lowercase()),
    )
    .unwrap();
    let needs = world.row("2026.12.2", None, true).replay.unwrap().needs;
    world.install(&needs, &Cancel::new()).unwrap();
    assert_eq!(replays::clients(&world.root(), GAME).len(), 1);
    assert_eq!(versions::list(&world.root(), GAME).len(), 1);
}

#[test]
fn the_list_lives_in_the_folder_of_its_client_target() {
    let world = World::new();
    world.index().unwrap();
    assert_eq!(
        replays::index_key(replays::WINDOWS_I686, GAME),
        "v1/replays/windows-i686/zerohour.json"
    );
    assert!(
        world
            .bucket()
            .join(replays::index_key(replays::WINDOWS_I686, GAME))
            .is_file()
    );
    // Another target has no list: its launcher downloads no Windows client.
    assert!(matches!(
        replays::read_index(
            &DirBucket(&world.bucket()),
            &world.keys(),
            "darwin-aarch64",
            GAME
        ),
        Err(DeliveryError::NotFound)
    ));
    assert_eq!(replays::this_target(), Some(replays::WINDOWS_I686));
}

#[test]
fn a_list_or_a_manifest_that_was_changed_installs_nothing() {
    let world = World::new();
    let needs = world.row("2026.12.2", None, true).replay.unwrap().needs;

    // A correctly signed manifest that is not the one the list pins.
    let mut other = needs.clone();
    other.client.as_mut().unwrap().manifest_sha256 = "0".repeat(64);
    assert!(matches!(
        world.install(&other, &Cancel::new()),
        Err(DeliveryError::Invalid(_))
    ));

    let manifest = world
        .bucket()
        .join(replays::manifest_key(GAME, "2026.12.2"));
    let mut bytes = fs::read(&manifest).unwrap();
    bytes.push(b' ');
    fs::write(&manifest, bytes).unwrap();
    assert!(matches!(
        world.install(&needs, &Cancel::new()),
        Err(DeliveryError::Signature(_))
    ));

    let list = world
        .bucket()
        .join(replays::index_key(replays::WINDOWS_I686, GAME));
    let mut bytes = fs::read(&list).unwrap();
    bytes.push(b' ');
    fs::write(&list, bytes).unwrap();
    assert!(matches!(world.index(), Err(DeliveryError::Signature(_))));
    assert!(replays::clients(&world.root(), GAME).is_empty());
}

#[test]
fn a_cancelled_download_leaves_nothing_a_replay_would_play_with() {
    let world = World::new();
    let target = world.row("2026.12.2", Some("1.0.1"), true).replay.unwrap();
    let cancel = Cancel::new();
    cancel.cancel();
    assert!(matches!(
        world.install(&target.needs, &cancel),
        Err(DeliveryError::Cancelled)
    ));
    assert!(target.with_downloads(&world.root(), GAME).is_none());
    let again = world.row("2026.12.2", Some("1.0.1"), true).replay.unwrap();
    assert!(again.needs.client.is_some() && again.needs.patch.is_some());
}

#[test]
fn the_list_keeps_what_the_bucket_copy_no_longer_holds_until_it_is_taken_off() {
    let world = World::new();
    let first = world.index().unwrap();
    let releases = |index: &ReplayIndex| -> Vec<String> {
        index.clients.iter().map(|c| c.release.clone()).collect()
    };
    assert_eq!(releases(&first), ["2026.12.2", "2026.12.3"]);
    fs::remove_dir_all(world.bucket().join("v1/releases/zerohour/2026.12.2")).unwrap();
    fs::remove_dir_all(
        world
            .bucket()
            .join("v1/packs/zerohour/community_patch/1.0.1"),
    )
    .unwrap();
    world.publish_patch("1.1.0", b"newer weapon");
    let next = world.publish_list(&[]).unwrap();
    assert_eq!(releases(&next), ["2026.12.2", "2026.12.3"]);
    assert_eq!(next.client("2026.12.2"), first.client("2026.12.2"));
    let patches: Vec<_> = next
        .client("2026.12.3")
        .unwrap()
        .data
        .iter()
        .filter_map(|data| data.patch.as_deref())
        .collect();
    assert_eq!(patches, ["1.1.0", "1.0.1"]);
    let last = world
        .publish_list(&["2026.12.2".to_owned(), "1.0.1".to_owned()])
        .unwrap();
    assert_eq!(releases(&last), ["2026.12.3"]);
    assert!(last.patch("1.0.1").is_none());
    assert_eq!(last.client("2026.12.3").unwrap().data.len(), 2);
}

#[test]
fn a_modded_retail_folder_makes_no_list() {
    let world = World::new();
    let before = world.index().unwrap();
    write(
        &world.retail().join("mod.big"),
        &big::build(&[(WEAPON, b"mod weapon")]),
    );
    assert!(matches!(
        world.publish_list(&[]),
        Err(PublishError::Invalid(_))
    ));
    assert_eq!(world.index().unwrap(), before);
    let left = fs::read_dir(world.bucket()).unwrap().count();
    assert_eq!(left, 1, "only v1, no work folder");
}

#[test]
fn the_versions_played_last_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let versions = layout::versions_dir(dir.path());
    for n in 0..5 {
        for name in ["genonline_zerohour", "community_patch"] {
            let folder = versions.join(format!("{name}@{n}"));
            fs::create_dir_all(&folder).unwrap();
            replays::mark_played(&folder).unwrap();
            // Explicit times keep the order of the folders without waiting for the clock.
            fs::File::options()
                .write(true)
                .open(folder.join(".last-played"))
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1000 + n))
                .unwrap();
        }
    }
    replays::mark_played(&versions.join("genonline_zerohour@0")).unwrap();
    let mut removed = replays::prune(dir.path()).unwrap();
    removed.sort();
    assert_eq!(
        removed,
        [
            "community_patch@0",
            "community_patch@1",
            "genonline_zerohour@1",
            "genonline_zerohour@2"
        ]
    );
}
