//! The signed content check (PATCH_FORMAT v2 phase A) against generated throwaway keys and a local
//! scripted HTTP server. No compiled-in key, no real folder and no network beyond loopback.

use super::*;
use crate::{
    config::{ContentFormats, UpdaterSettings},
    testutil::{Reply, Server},
};
use chrono::TimeZone;
use serde_json::{Value, json};
use std::{io::Cursor, time::Duration};
use url::Url;

// ---- keys and signatures ---------------------------------------------------------------------

pub(super) struct Key {
    secret: minisign::SecretKey,
    public: minisign::PublicKey,
}

impl Key {
    pub(super) fn generate() -> Self {
        let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        Self {
            secret: pair.sk,
            public: pair.pk,
        }
    }

    /// The key as minisign writes `minisign.pub` (an untrusted comment line, then the key).
    fn list(&self) -> String {
        self.public.to_box().unwrap().to_string()
    }

    /// A detached `.minisig` over the exact bytes.
    pub(super) fn sign(&self, data: &[u8]) -> Vec<u8> {
        minisign::sign(
            Some(&self.public),
            &self.secret,
            Cursor::new(data),
            Some("test release"),
            Some("signature from a throwaway test key"),
        )
        .unwrap()
        .to_string()
        .into_bytes()
    }
}

pub(super) struct Keys {
    pub(super) release: Key,
    pub(super) channel: Key,
}

impl Keys {
    pub(super) fn generate() -> Self {
        Self {
            release: Key::generate(),
            channel: Key::generate(),
        }
    }

    pub(super) fn trusted(&self) -> TrustedKeys {
        TrustedKeys::from_lists(&self.release.list(), &self.channel.list()).unwrap()
    }
}

pub(super) fn launcher() -> Version {
    Version::parse("1.0.15").unwrap()
}

pub(super) fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 20, 12, 0, 0).unwrap()
}

pub(super) fn sha(bytes: &[u8]) -> String {
    crate::fsutil::sha256_hex_upper(bytes).to_ascii_lowercase()
}

fn file(path: &str) -> Value {
    json!({ "path": path, "size": 10, "zsize": 4, "sha256": "ab".repeat(32) })
}

// ---- documents -------------------------------------------------------------------------------

const CLIENT_ID: &str = "250101_QFE2";

fn client_json() -> Value {
    client_json_for(V2Game::ZeroHour)
}

/// The client release of `game`: its `game` field and its `genonline_<game>.exe`.
fn client_json_for(game: V2Game) -> Value {
    json!({
        "format": 2,
        "type": "release",
        "component": "client",
        "game": game.machine_name(),
        "id": CLIENT_ID,
        "created": "2026-10-29T12:00:00Z",
        "min_launcher": "1.0.15",
        "crc": { "exe_file_crc32": "6F3A01C2", "game_exe": "1A2B3C4D" },
        "data_formats": [6, 7],
        "files": [file(&game.client_exe()), file("GameNetworkingSockets.dll")]
    })
}

fn pack_json(name: &str, id: &str, data_format: u64) -> Value {
    json!({
        "format": 2,
        "type": "release",
        "component": format!("pack/{name}"),
        "game": "zerohour",
        "id": id,
        "name": "Community patch",
        "data_format": data_format,
        "files": [file("GeneralsOnlineGameData/500_900_CommunityPatch_CoreINI.big")],
        "variants": [ { "id": "1080", "files": [file("340_ControlBarPro1080ZH.big")] } ],
        "options": [ { "id": "hide_ip", "files": [file("339_ControlBarProHideIpZH.big")] } ]
    })
}

pub(super) fn bytes(value: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(value).unwrap()
}

/// A complete release set: pointer, client manifest and one official pack manifest.
struct Set {
    pointer: Value,
    client: Vec<u8>,
    pack: Vec<u8>,
}

impl Set {
    fn new() -> Self {
        Self::for_game(V2Game::ZeroHour)
    }

    /// A release set of `game`: the pointer, the client and the pack all name it.
    fn for_game(game: V2Game) -> Self {
        let client = bytes(&client_json_for(game));
        let mut pack = pack_json("community_patch", "1.0.2", 7);
        pack["game"] = game.machine_name().into();
        let pack = bytes(&pack);
        let pointer = json!({
            "format": 2,
            "type": "channel",
            "channel": "live",
            "game": game.machine_name(),
            "sequence": 1042,
            "created": "2026-11-20T00:00:00Z",
            "expires": "2027-02-18T12:00:00Z",
            "client": { "id": CLIENT_ID, "sha256": sha(&client) },
            "packs": [ { "name": "community_patch", "id": "1.0.2", "sha256": sha(&pack),
                         "mandatory": true } ],
            "stack_crc": { "ini": "81FB5632", "game_exe": "1A2B3C4D" },
            "legacy_identity": "250214"
        });
        Self {
            pointer,
            client,
            pack,
        }
    }

    fn pointer_bytes(&self) -> Vec<u8> {
        bytes(&self.pointer)
    }

    fn client_pin(&self) -> Pin {
        Pin {
            id: CLIENT_ID.into(),
            sha256: sha(&self.client),
        }
    }

    fn pack_pin(&self) -> PackPin {
        PackPin {
            name: "community_patch".into(),
            id: "1.0.2".into(),
            sha256: sha(&self.pack),
            mandatory: true,
        }
    }
}

fn classify(body: &[u8], signature: &[u8], keys: &TrustedKeys, stored: u64) -> Verdict<Pointer> {
    classify_pointer(
        body,
        signature,
        keys,
        "live",
        V2Game::ZeroHour,
        stored,
        now(),
    )
}

fn is_invalid<T: std::fmt::Debug>(verdict: &Verdict<T>) -> bool {
    matches!(verdict, Verdict::Invalid(_))
}

// ---- trusted key lists (S2) ------------------------------------------------------------------

#[test]
fn the_shipped_key_files_hold_a_key_each_and_the_config_decides() {
    let compiled = TrustedKeys::compiled_in().unwrap();
    assert!(compiled.is_configured());
    let mut settings = UpdaterSettings::load().unwrap();
    assert!(
        !enabled(&settings, "live"),
        "the shipped config keeps live legacy"
    );
    assert!(
        enabled(&settings, "test"),
        "the shipped config puts test on v2"
    );
    assert!(!enabled(&settings, "dev"), "an unnamed channel is legacy");
    assert!(
        !enabled_with(&settings, "test", &TrustedKeys::default()),
        "no trusted key: v2 stays off"
    );
    let keys = Keys::generate();
    assert!(enabled_with(&settings, "test", &keys.trusted()));
    settings.content_format = ContentFormats::per_channel([("test", ContentFormat::Legacy)]);
    assert!(!enabled_with(&settings, "test", &keys.trusted()));
    settings.content_format = ContentFormats::Every(ContentFormat::V2);
    assert!(enabled_with(&settings, "live", &keys.trusted()));
}

#[test]
fn key_lists_take_minisign_public_keys_and_skip_comments() {
    let (a, b) = (Key::generate(), Key::generate());
    let text = format!(
        "# trusted release keys\r\n\r\n{}\n{}\n",
        a.list(),
        b.public.to_base64()
    );
    assert_eq!(parse_key_list(&text).unwrap().len(), 2);
    assert!(parse_key_list("# nothing yet\n").unwrap().is_empty());
    assert!(parse_key_list("not a key\n").is_err());
    // Both lists are needed.
    let half = TrustedKeys::from_lists(&a.list(), "# none\n").unwrap();
    assert!(!half.is_configured());
    let half = TrustedKeys::from_lists("", &a.list()).unwrap();
    assert!(!half.is_configured());
}

// ---- channel pointer (S3, S5) ----------------------------------------------------------------

#[test]
fn a_signed_current_pointer_is_valid() {
    let keys = Keys::generate();
    let set = Set::new();
    let body = set.pointer_bytes();
    let Verdict::Valid(pointer) = classify(&body, &keys.channel.sign(&body), &keys.trusted(), 0)
    else {
        panic!("expected a valid pointer");
    };
    assert_eq!(pointer.channel, "live");
    assert_eq!(pointer.sequence, 1042);
    assert_eq!(pointer.client, set.client_pin());
    assert_eq!(pointer.packs, vec![set.pack_pin()]);
    assert_eq!(pointer.legacy_identity.as_deref(), Some("250214"));
    // The same sequence as the stored one is accepted again.
    let verdict = classify(&body, &keys.channel.sign(&body), &keys.trusted(), 1042);
    assert!(matches!(verdict, Verdict::Valid(_)));
}

#[test]
fn a_pointer_whose_signature_fails_is_invalid() {
    let keys = Keys::generate();
    let body = Set::new().pointer_bytes();
    let mut other = body.clone();
    other.push(b'\n');
    // Signed bytes differ from the served bytes (no canonicalization).
    let verdict = classify(&body, &keys.channel.sign(&other), &keys.trusted(), 0);
    assert!(is_invalid(&verdict), "{verdict:?}");
    // A garbage signature file.
    let verdict = classify(&body, b"not a signature", &keys.trusted(), 0);
    assert!(is_invalid(&verdict), "{verdict:?}");
    // Signed with the release key: a key id not trusted for pointers.
    let verdict = classify(&body, &keys.release.sign(&body), &keys.trusted(), 0);
    assert!(is_invalid(&verdict), "{verdict:?}");
}

#[test]
fn a_pointer_signed_by_an_unknown_key_id_is_invalid() {
    let keys = Keys::generate();
    let stranger = Key::generate();
    let body = Set::new().pointer_bytes();
    let verdict = classify(&body, &stranger.sign(&body), &keys.trusted(), 0);
    let Verdict::Invalid(detail) = verdict else {
        panic!("expected invalid");
    };
    assert!(detail.contains("unknown key id"), "{detail}");
}

#[test]
fn a_pointer_for_another_channel_or_a_lower_sequence_is_invalid() {
    let keys = Keys::generate();
    let mut set = Set::new();
    set.pointer["channel"] = "test".into();
    let body = set.pointer_bytes();
    let verdict = classify(&body, &keys.channel.sign(&body), &keys.trusted(), 0);
    assert!(is_invalid(&verdict), "{verdict:?}");

    let body = Set::new().pointer_bytes();
    let verdict = classify(&body, &keys.channel.sign(&body), &keys.trusted(), 1043);
    assert!(is_invalid(&verdict), "{verdict:?}");
}

#[test]
fn a_pointer_for_another_game_without_one_or_with_an_unknown_one_is_invalid() {
    let keys = Keys::generate();
    let mut set = Set::new();
    set.pointer["game"] = "generals".into();
    let body = set.pointer_bytes();
    let verdict = classify(&body, &keys.channel.sign(&body), &keys.trusted(), 0);
    let Verdict::Invalid(detail) = &verdict else {
        panic!("expected invalid: {verdict:?}");
    };
    assert!(detail.contains("generals"), "{detail}");

    // The same pointer is valid when the Generals pointer is asked for.
    let verdict = classify_pointer(
        &body,
        &keys.channel.sign(&body),
        &keys.trusted(),
        "live",
        V2Game::Generals,
        0,
        now(),
    );
    let Verdict::Valid(pointer) = verdict else {
        panic!("expected valid: {verdict:?}");
    };
    assert_eq!(pointer.game, V2Game::Generals);
    assert_eq!(pointer.channel, "live");

    for game in [Value::Null, "ra2".into(), "ZeroHour".into(), 1.into()] {
        let mut set = Set::new();
        if game.is_null() {
            set.pointer.as_object_mut().unwrap().remove("game");
        } else {
            set.pointer["game"] = game.clone();
        }
        let body = set.pointer_bytes();
        let verdict = classify(&body, &keys.channel.sign(&body), &keys.trusted(), 0);
        assert!(is_invalid(&verdict), "{game}: {verdict:?}");
    }
}

#[test]
fn games_have_fixed_machine_names() {
    assert_eq!(V2Game::ZeroHour.machine_name(), "zerohour");
    assert_eq!(V2Game::Generals.machine_name(), "generals");
    for game in V2Game::ALL {
        assert_eq!(V2Game::parse(game.machine_name()), Some(game));
    }
    assert_eq!(V2Game::parse("ZeroHour"), None);
    assert_eq!(V2Game::parse("zero_hour"), None);
    assert_eq!(
        V2Game::from(crate::detect::Game::ZeroHour),
        V2Game::ZeroHour
    );
    assert_eq!(
        V2Game::from(crate::detect::Game::Generals),
        V2Game::Generals
    );
}

#[test]
fn an_expired_but_otherwise_valid_pointer_is_stale() {
    let keys = Keys::generate();
    let mut set = Set::new();
    set.pointer["expires"] = "2026-11-20T11:59:59Z".into();
    let body = set.pointer_bytes();
    let verdict = classify(&body, &keys.channel.sign(&body), &keys.trusted(), 0);
    assert!(matches!(verdict, Verdict::Stale(_)), "{verdict:?}");
    // A lower sequence is invalid even when it has also expired.
    let verdict = classify(&body, &keys.channel.sign(&body), &keys.trusted(), 2000);
    assert!(is_invalid(&verdict), "{verdict:?}");
}

#[test]
fn an_unknown_pointer_format_means_the_launcher_is_too_old() {
    let keys = Keys::generate();
    let mut set = Set::new();
    set.pointer["format"] = 3.into();
    let body = set.pointer_bytes();
    let verdict = classify(&body, &keys.channel.sign(&body), &keys.trusted(), 0);
    assert!(matches!(verdict, Verdict::LauncherTooOld(_)), "{verdict:?}");
    // Unsigned, it is only invalid.
    let verdict = classify(&body, &Key::generate().sign(&body), &keys.trusted(), 0);
    assert!(is_invalid(&verdict), "{verdict:?}");
}

#[test]
fn a_body_that_is_not_a_channel_pointer_is_unreachable() {
    let keys = Keys::generate();
    for body in [
        b"<html>maintenance</html>".to_vec(),
        b"[1, 2]".to_vec(),
        b"{\"format\": 2, \"type\": \"index\"}".to_vec(),
        Vec::new(),
    ] {
        let verdict = classify(&body, &keys.channel.sign(&body), &keys.trusted(), 0);
        assert!(matches!(verdict, Verdict::Unreachable(_)), "{verdict:?}");
    }
}

#[test]
fn a_signed_pointer_with_unsafe_ids_or_hashes_is_invalid() {
    let keys = Keys::generate();
    for edit in [
        (|p: &mut Value| p["client"]["id"] = "../x".into()) as fn(&mut Value),
        |p| p["client"]["sha256"] = "abc".into(),
        |p| p["packs"][0]["name"] = "a/b".into(),
        |p| p["sequence"] = "1042".into(),
        |p| p["expires"] = "tomorrow".into(),
    ] {
        let mut set = Set::new();
        edit(&mut set.pointer);
        let body = set.pointer_bytes();
        let verdict = classify(&body, &keys.channel.sign(&body), &keys.trusted(), 0);
        assert!(is_invalid(&verdict), "{verdict:?}");
    }
}

// ---- client release manifest (S4) ------------------------------------------------------------

fn client(set: &Set, body: &[u8], signature: &[u8], keys: &TrustedKeys) -> Verdict<ClientRelease> {
    parse_client(
        body,
        signature,
        &set.client_pin(),
        V2Game::ZeroHour,
        keys,
        launcher(),
    )
}

/// Re-pins the pointer to a changed client manifest, as a publisher would.
fn repinned(value: &Value) -> (Set, Vec<u8>) {
    let mut set = Set::new();
    set.client = bytes(value);
    let body = set.client.clone();
    (set, body)
}

#[test]
fn a_pinned_signed_client_manifest_is_valid() {
    let keys = Keys::generate();
    let set = Set::new();
    let verdict = client(
        &set,
        &set.client,
        &keys.release.sign(&set.client),
        &keys.trusted(),
    );
    let Verdict::Valid(release) = verdict else {
        panic!("expected valid: {verdict:?}");
    };
    assert_eq!(release.id, CLIENT_ID);
    assert_eq!(release.data_formats, vec![6, 7]);
    assert_eq!(release.files.len(), 2);
    assert_eq!(release.files[0].path, "genonline_zerohour.exe");
    assert_eq!(release.min_launcher, Version::parse("1.0.15"));
}

#[test]
fn a_client_manifest_that_differs_from_the_pin_or_its_signature_is_invalid() {
    let keys = Keys::generate();
    let set = Set::new();
    let mut changed = set.client.clone();
    changed.push(b' ');
    // Bytes differ from the pointer's sha256, though correctly signed.
    let verdict = client(
        &set,
        &changed,
        &keys.release.sign(&changed),
        &keys.trusted(),
    );
    assert!(is_invalid(&verdict), "{verdict:?}");
    // Right bytes, signed by the channel key or a stranger, or not signed at all.
    for signature in [
        keys.channel.sign(&set.client),
        Key::generate().sign(&set.client),
        Vec::new(),
    ] {
        let verdict = client(&set, &set.client, &signature, &keys.trusted());
        assert!(is_invalid(&verdict), "{verdict:?}");
    }
}

#[test]
fn a_client_manifest_for_another_id_or_component_is_invalid() {
    let keys = Keys::generate();
    for edit in [
        (|c: &mut Value| c["id"] = "250102".into()) as fn(&mut Value),
        |c| c["component"] = "pack/client".into(),
        |c| c["type"] = "index".into(),
        |c| c["crc"]["game_exe"] = "XYZ".into(),
    ] {
        let mut value = client_json();
        edit(&mut value);
        let (set, body) = repinned(&value);
        let verdict = client(&set, &body, &keys.release.sign(&body), &keys.trusted());
        assert!(is_invalid(&verdict), "{verdict:?}");
    }
}

#[test]
fn client_paths_must_be_safe_unique_and_fully_described() {
    let keys = Keys::generate();
    let unsafe_paths = [
        "../evil.dll",
        "C:/Windows/evil.dll",
        "/abs.dll",
        "a/../../b",
        "x:y",
    ];
    for path in unsafe_paths {
        let mut value = client_json();
        value["files"][1] = file(path);
        let (set, body) = repinned(&value);
        let verdict = client(&set, &body, &keys.release.sign(&body), &keys.trusted());
        assert!(is_invalid(&verdict), "{path}: {verdict:?}");
    }
    // A case-insensitive duplicate, also through a different separator.
    for duplicate in ["GENONLINE_ZEROHOUR.EXE", "./genonline_zerohour.exe"] {
        let mut value = client_json();
        value["files"][1] = file(duplicate);
        let (set, body) = repinned(&value);
        let verdict = client(&set, &body, &keys.release.sign(&body), &keys.trusted());
        assert!(is_invalid(&verdict), "{duplicate}: {verdict:?}");
    }
    // Missing size, zsize or sha256, or a sha256 that is not 64 hex digits.
    for field in ["size", "zsize", "sha256"] {
        let mut value = client_json();
        value["files"][0].as_object_mut().unwrap().remove(field);
        let (set, body) = repinned(&value);
        let verdict = client(&set, &body, &keys.release.sign(&body), &keys.trusted());
        assert!(is_invalid(&verdict), "{field}: {verdict:?}");
    }
    let mut value = client_json();
    value["files"][0]["sha256"] = "zz".repeat(32).into();
    let (set, body) = repinned(&value);
    let verdict = client(&set, &body, &keys.release.sign(&body), &keys.trusted());
    assert!(is_invalid(&verdict), "{verdict:?}");
}

#[test]
fn a_client_for_a_newer_launcher_or_format_means_the_launcher_is_too_old() {
    let keys = Keys::generate();
    for edit in [
        (|c: &mut Value| c["min_launcher"] = "1.0.16".into()) as fn(&mut Value),
        |c| c["min_launcher"] = "2.0.0".into(),
        |c| c["format"] = 3.into(),
    ] {
        let mut value = client_json();
        edit(&mut value);
        let (set, body) = repinned(&value);
        let verdict = client(&set, &body, &keys.release.sign(&body), &keys.trusted());
        assert!(matches!(verdict, Verdict::LauncherTooOld(_)), "{verdict:?}");
    }
    // An older requirement, or none, is fine.
    let mut value = client_json();
    value["min_launcher"] = "1.0.0".into();
    let (set, body) = repinned(&value);
    let verdict = client(&set, &body, &keys.release.sign(&body), &keys.trusted());
    assert!(matches!(verdict, Verdict::Valid(_)), "{verdict:?}");
}

#[test]
fn a_release_manifest_without_its_game_or_for_an_unknown_or_other_game_is_invalid() {
    let keys = Keys::generate();
    let edits = [
        (|v: &mut Value| {
            v.as_object_mut().unwrap().remove("game");
        }) as fn(&mut Value),
        |v| v["game"] = "ra3".into(),
        |v| v["game"] = "ZeroHour".into(),
        |v| v["game"] = 1.into(),
        |v| v["game"] = "generals".into(),
    ];
    for edit in edits {
        // The client: a Generals client keeps a Generals exe, so only the game differs.
        let mut value = client_json();
        edit(&mut value);
        let (set, body) = repinned(&value);
        let verdict = client(&set, &body, &keys.release.sign(&body), &keys.trusted());
        assert!(is_invalid(&verdict), "client {value}: {verdict:?}");
        // The pack.
        let mut value = pack_json("community_patch", "1.0.2", 7);
        edit(&mut value);
        let mut set = Set::new();
        set.pack = bytes(&value);
        let verdict = pack(&set, &set.pack.clone(), None, &keys.trusted());
        assert!(is_invalid(&verdict), "pack {value}: {verdict:?}");
    }
    // A complete Generals set is valid for Generals and invalid for Zero Hour.
    let set = Set::for_game(V2Game::Generals);
    let signature = keys.release.sign(&set.client);
    let pin = set.client_pin();
    let parse = |game| {
        parse_client(
            &set.client,
            &signature,
            &pin,
            game,
            &keys.trusted(),
            launcher(),
        )
    };
    assert!(matches!(parse(V2Game::Generals), Verdict::Valid(_)));
    assert!(is_invalid(&parse(V2Game::ZeroHour)));
    let parse = |game| {
        parse_pack(
            &set.pack,
            None,
            &set.pack_pin(),
            game,
            &keys.trusted(),
            launcher(),
            &[7],
        )
    };
    assert!(matches!(parse(V2Game::Generals), Verdict::Valid(_)));
    assert!(is_invalid(&parse(V2Game::ZeroHour)));
}

#[test]
fn a_client_without_the_exe_of_its_game_is_invalid() {
    let keys = Keys::generate();
    for files in [
        json!([file("GameNetworkingSockets.dll")]),
        json!([
            file("genonline_generals.exe"),
            file("GameNetworkingSockets.dll")
        ]),
        json!([file("plugins/genonline_zerohour.exe"), file("a.dll")]),
        json!([file("genonline_zerohour_protected.exe"), file("a.dll")]),
    ] {
        let mut value = client_json();
        value["files"] = files.clone();
        let (set, body) = repinned(&value);
        let verdict = client(&set, &body, &keys.release.sign(&body), &keys.trusted());
        assert!(is_invalid(&verdict), "{files}: {verdict:?}");
    }
    // Compared as Windows compares names.
    let mut value = client_json();
    value["files"][0] = file("GenOnline_ZeroHour.EXE");
    let (set, body) = repinned(&value);
    let verdict = client(&set, &body, &keys.release.sign(&body), &keys.trusted());
    assert!(matches!(verdict, Verdict::Valid(_)), "{verdict:?}");
}

#[test]
fn a_client_file_outside_the_client_scope_is_invalid() {
    let keys = Keys::generate();
    for path in [
        "Data/INI/GameData.ini",
        "readme.txt",
        "Data/LICENSE.txt",
        "LICENSE.md",
        "GeneralsOnlineGameData/500_go.big",
        "Data/Scripts/SkirmishScripts.scb",
    ] {
        let mut value = client_json();
        value["files"][1] = file(path);
        let (set, body) = repinned(&value);
        let verdict = client(&set, &body, &keys.release.sign(&body), &keys.trusted());
        assert!(is_invalid(&verdict), "{path}: {verdict:?}");
    }
    // Code, the plugins folder, the anti-cheat and the license texts are the client's.
    for path in [
        "LICENSE-GPL3.txt",
        "THIRD_PARTY_NOTICES.txt",
        "audio-libraries-NOTICE.txt",
        "ffmpeg-LICENSE.txt",
        "openal-soft-LICENSE.txt",
        "openal-soft-pffft-LICENSE.txt",
        "discord-rpc-LICENSE.txt",
        "IBMPlex-LICENSE.txt",
        "EasyAntiCheat/Licenses/EOS-SDK-LICENSE.txt",
        "sentry.dll",
        "crashpad_handler.exe",
        "plugins/genonline_eos/deployment.json",
        "EasyAntiCheat/Settings.json",
        "EasyAntiCheat_EOS_Setup.exe",
    ] {
        let mut value = client_json();
        value["files"][1] = file(path);
        let (set, body) = repinned(&value);
        let verdict = client(&set, &body, &keys.release.sign(&body), &keys.trusted());
        assert!(matches!(verdict, Verdict::Valid(_)), "{path}: {verdict:?}");
    }
}

#[test]
fn a_client_of_the_right_game_is_still_invalid_when_its_bytes_differ_from_the_pin() {
    let keys = Keys::generate();
    let set = Set::new();
    let mut value = client_json();
    value["created"] = "2026-10-30T12:00:00Z".into();
    let other = bytes(&value);
    let verdict = client(&set, &other, &keys.release.sign(&other), &keys.trusted());
    assert!(is_invalid(&verdict), "{verdict:?}");
}

// ---- verification helpers for the publisher ------------------------------------------------

#[test]
fn trusted_keys_verify_release_and_channel_signatures_from_key_file_text() {
    let keys = Keys::generate();
    let trusted = keys.trusted();
    let data = b"some exact bytes";
    assert_eq!(
        trusted.verify_release(data, &keys.release.sign(data)),
        Ok(())
    );
    assert_eq!(
        trusted.verify_channel(data, &keys.channel.sign(data)),
        Ok(())
    );
    // Each list verifies only its own key; other bytes or garbage fail.
    assert!(
        trusted
            .verify_release(data, &keys.channel.sign(data))
            .is_err()
    );
    assert!(
        trusted
            .verify_channel(data, &keys.release.sign(data))
            .is_err()
    );
    assert!(
        trusted
            .verify_release(b"other", &keys.release.sign(data))
            .is_err()
    );
    assert!(trusted.verify_release(data, b"not a signature").is_err());
}

#[test]
fn objects_decode_exactly_as_the_launcher_admits_them() {
    let data = b"0123456789".repeat(1000);
    let object = super::store_tests::zst(&data);
    let zsize = object.len() as u64;
    let sha256 = sha(&data);
    assert_eq!(
        decode_object(&object, data.len() as u64, zsize, &sha256).unwrap(),
        data
    );
    // Uppercase hex is the same hash.
    assert!(decode_object(&object, data.len() as u64, zsize, &sha256.to_uppercase()).is_ok());
    // A larger object than `zsize`, another size, another hash, trailing data or no frame fail.
    assert!(decode_object(&object, data.len() as u64, zsize - 1, &sha256).is_err());
    assert!(decode_object(&object, data.len() as u64 - 1, zsize, &sha256).is_err());
    assert!(decode_object(&object, data.len() as u64 + 1, zsize, &sha256).is_err());
    assert!(decode_object(&object, data.len() as u64, zsize, &"ab".repeat(32)).is_err());
    let mut trailing = object.clone();
    trailing.push(0);
    assert!(decode_object(&trailing, data.len() as u64, zsize + 1, &sha256).is_err());
    assert!(decode_object(b"not zstd", data.len() as u64, 8, &sha256).is_err());
}

// ---- official pack manifest (S4) -------------------------------------------------------------

fn pack(
    set: &Set,
    body: &[u8],
    signature: Option<&[u8]>,
    keys: &TrustedKeys,
) -> Verdict<PackRelease> {
    parse_pack(
        body,
        signature,
        &set.pack_pin(),
        V2Game::ZeroHour,
        keys,
        launcher(),
        &[6, 7],
    )
}

#[test]
fn a_pinned_pack_manifest_is_valid_with_or_without_a_signature() {
    let keys = Keys::generate();
    let set = Set::new();
    let verdict = pack(&set, &set.pack, None, &keys.trusted());
    let Verdict::Valid(release) = verdict else {
        panic!("expected valid: {verdict:?}");
    };
    assert_eq!(release.name, "community_patch");
    assert_eq!(release.id, "1.0.2");
    assert!(release.mandatory);
    assert_eq!(release.data_format, 7);
    assert_eq!(release.files.len(), 1);
    assert_eq!(release.variants.len(), 1);
    assert_eq!(release.options.len(), 1);
    let signature = keys.release.sign(&set.pack);
    let verdict = pack(&set, &set.pack, Some(&signature), &keys.trusted());
    assert!(matches!(verdict, Verdict::Valid(_)), "{verdict:?}");
    // A signature that is present must verify with a release key.
    let signature = keys.channel.sign(&set.pack);
    let verdict = pack(&set, &set.pack, Some(&signature), &keys.trusted());
    assert!(is_invalid(&verdict), "{verdict:?}");
}

#[test]
fn a_pack_manifest_whose_hash_differs_from_the_pointer_is_invalid() {
    let keys = Keys::generate();
    let set = Set::new();
    let other = bytes(&pack_json("community_patch", "1.0.2", 6));
    let verdict = pack(&set, &other, None, &keys.trusted());
    assert!(is_invalid(&verdict), "{verdict:?}");
}

#[test]
fn a_pack_for_a_data_format_the_client_cannot_load_is_invalid() {
    let keys = Keys::generate();
    let mut set = Set::new();
    set.pack = bytes(&pack_json("community_patch", "1.0.2", 8));
    let verdict = pack(&set, &set.pack.clone(), None, &keys.trusted());
    assert!(is_invalid(&verdict), "{verdict:?}");
}

#[test]
fn a_pack_manifest_for_another_pack_or_with_duplicate_files_is_invalid() {
    let keys = Keys::generate();
    let mut set = Set::new();
    set.pack = bytes(&pack_json("controlbarpro", "1.0.2", 7));
    let verdict = pack(&set, &set.pack.clone(), None, &keys.trusted());
    assert!(is_invalid(&verdict), "{verdict:?}");

    let mut value = pack_json("community_patch", "1.0.2", 7);
    value["options"][0]["files"][0] = file("340_CONTROLBARPRO1080ZH.BIG");
    set.pack = bytes(&value);
    let verdict = pack(&set, &set.pack.clone(), None, &keys.trusted());
    assert!(is_invalid(&verdict), "{verdict:?}");
}

// ---- stored sequence (S3) --------------------------------------------------------------------

#[test]
fn the_stored_sequence_is_per_channel_and_game_never_lowered_and_survives_a_restart() {
    use V2Game::{Generals, ZeroHour};
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(dir.path());
    let store = SequenceStore::new(&paths);
    assert_eq!(store.get("live", ZeroHour), 0);
    store.record("live", ZeroHour, 1042).unwrap();
    store.record("live", Generals, 7).unwrap();
    store.record("test", ZeroHour, 3).unwrap();
    store.record("dev", Generals, 9).unwrap();
    store.record("live", ZeroHour, 1000).unwrap();
    let restarted = SequenceStore::new(&paths);
    assert_eq!(restarted.get("live", ZeroHour), 1042);
    assert_eq!(restarted.get("live", Generals), 7);
    assert_eq!(restarted.get("test", ZeroHour), 3);
    assert_eq!(restarted.get("test", Generals), 0);
    assert_eq!(restarted.get("dev", Generals), 9);
    assert_eq!(restarted.get("dev", ZeroHour), 0);
    let saved: Value =
        serde_json::from_slice(&std::fs::read(paths.content_channels()).unwrap()).unwrap();
    assert_eq!(
        saved,
        json!({
            "dev": { "generals": 9 },
            "live": { "generals": 7, "zerohour": 1042 },
            "test": { "zerohour": 3 }
        })
    );
    assert!(crate::fsutil::is_strictly_within(
        dir.path(),
        &paths.content_channels()
    ));
}

// ---- classes and the home's event (S5) -------------------------------------------------------

#[test]
fn launcher_too_old_maps_to_the_home_event_only() {
    use crate::main_page::Event;
    assert_eq!(
        Outcome::LauncherTooOld("format 3".into()).launcher_event(),
        Some(Event::LauncherTooOld)
    );
    for outcome in [
        Outcome::NotConfigured,
        Outcome::Stale(String::new()),
        Outcome::Unreachable(String::new()),
        Outcome::Invalid(String::new()),
    ] {
        assert_eq!(outcome.launcher_event(), None);
    }
}

// ---- over the network (S3, S4, S5) -----------------------------------------------------------

pub(super) fn fast() -> Timing {
    Timing {
        connect: Duration::from_secs(2),
        pointer: Duration::from_millis(1500),
        release: Duration::from_secs(3),
        object_idle: Duration::from_millis(1500),
    }
}

/// Serves `set` below `prefix` (`/a/`), signed by `keys`.
fn serve(server: &Server, prefix: &str, set: &Set, keys: &Keys) {
    let pointer = set.pointer_bytes();
    let path = format!(
        "v2/channels/{}/{}.json",
        set.pointer["channel"].as_str().unwrap(),
        set.pointer["game"].as_str().unwrap()
    );
    let signature_path = format!("{path}.minisig");
    let game = set.pointer["game"].as_str().unwrap();
    let client = format!("v2/releases/{game}/client/250101_QFE2.json");
    let routes = [
        (path, pointer.clone()),
        (signature_path, keys.channel.sign(&pointer)),
        (client.clone(), set.client.clone()),
        (format!("{client}.minisig"), keys.release.sign(&set.client)),
        (
            format!("v2/releases/{game}/pack/community_patch/1.0.2.json"),
            set.pack.clone(),
        ),
    ];
    for (path, body) in routes {
        server.route(&format!("GET {prefix}{path}"), Reply::ok(body));
    }
}

fn client_for(server: &Server, prefixes: &[&str]) -> V2Client {
    let bases: Vec<Url> = prefixes
        .iter()
        .map(|p| Url::parse(&server.url(p)).unwrap())
        .collect();
    V2Client::loopback(&bases, fast())
}

struct Run {
    _dir: tempfile::TempDir,
    paths: AppPaths,
}

impl Run {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_data_dir(dir.path());
        Self { _dir: dir, paths }
    }

    fn store(&self) -> SequenceStore {
        SequenceStore::new(&self.paths)
    }
}

async fn check(client: &V2Client, keys: &TrustedKeys, run: &Run) -> Outcome {
    client
        .check(
            "live",
            V2Game::ZeroHour,
            keys,
            &run.store(),
            now(),
            launcher(),
        )
        .await
}

#[tokio::test]
async fn a_valid_set_names_the_target_release_and_advances_the_stored_sequence() {
    let server = Server::start().await;
    let keys = Keys::generate();
    let set = Set::new();
    serve(&server, "/a/", &set, &keys);
    let run = Run::new();
    let outcome = check(&client_for(&server, &["/a/"]), &keys.trusted(), &run).await;
    let Outcome::Valid(target) = outcome else {
        panic!("expected valid: {outcome:?}");
    };
    assert_eq!(target.source.as_str(), server.url("/a/"));
    assert_eq!(target.pointer.sequence, 1042);
    assert_eq!(target.client.id, CLIENT_ID);
    assert_eq!(target.client.files.len(), 2);
    assert_eq!(target.packs.len(), 1);
    assert_eq!(target.packs[0].name, "community_patch");
    assert!(target.packs[0].mandatory);
    assert_eq!(run.store().get("live", V2Game::ZeroHour), 1042);

    // After a restart, a server that rolls back to an older pointer is refused.
    let mut older = Set::new();
    older.pointer["sequence"] = 1041.into();
    serve(&server, "/a/", &older, &keys);
    let outcome = check(&client_for(&server, &["/a/"]), &keys.trusted(), &run).await;
    assert!(matches!(outcome, Outcome::Invalid(_)), "{outcome:?}");
    assert_eq!(run.store().get("live", V2Game::ZeroHour), 1042);
}

#[tokio::test]
async fn the_check_reads_the_pointer_of_its_channel_and_game_and_keys_the_sequence_by_both() {
    use V2Game::{Generals, ZeroHour};
    let server = Server::start().await;
    let keys = Keys::generate();
    let mut set = Set::for_game(Generals);
    set.pointer["channel"] = "test".into();
    serve(&server, "/a/", &set, &keys);
    let client = client_for(&server, &["/a/"]);
    let trusted = keys.trusted();
    let check = async |channel: &str, game: V2Game, store: &SequenceStore| {
        client
            .check(channel, game, &trusted, store, now(), launcher())
            .await
    };
    let run = Run::new();
    let outcome = check("test", Generals, &run.store()).await;
    let Outcome::Valid(target) = outcome else {
        panic!("expected valid: {outcome:?}");
    };
    assert_eq!(target.pointer.channel, "test");
    assert_eq!(target.pointer.game, Generals);
    assert_eq!(run.store().get("test", Generals), 1042);
    assert_eq!(run.store().get("test", ZeroHour), 0);
    assert_eq!(run.store().get("live", Generals), 0);

    // Only v2/channels/test/generals.json is served: the Zero Hour pointer of the channel and the
    // dev channel are not there.
    let outcome = check("test", ZeroHour, &run.store()).await;
    assert!(matches!(outcome, Outcome::Unreachable(_)), "{outcome:?}");
    let outcome = check("dev", Generals, &run.store()).await;
    assert!(matches!(outcome, Outcome::Unreachable(_)), "{outcome:?}");

    // A higher sequence stored for the other game of the channel, or for the same game on another
    // channel, does not refuse this pointer; one stored for this (channel, game) does.
    let other = Run::new();
    other.store().record("test", ZeroHour, 5000).unwrap();
    other.store().record("live", Generals, 5000).unwrap();
    let outcome = check("test", Generals, &other.store()).await;
    assert!(matches!(outcome, Outcome::Valid(_)), "{outcome:?}");
    other.store().record("test", Generals, 5000).unwrap();
    let outcome = check("test", Generals, &other.store()).await;
    assert!(matches!(outcome, Outcome::Invalid(_)), "{outcome:?}");
    assert_eq!(other.store().get("test", Generals), 5000);
}

#[tokio::test]
async fn the_check_fetches_the_release_manifests_of_its_game() {
    let server = Server::start().await;
    let keys = Keys::generate();
    let set = Set::for_game(V2Game::Generals);
    serve(&server, "/a/", &set, &keys);
    let run = Run::new();
    let outcome = client_for(&server, &["/a/"])
        .check(
            "live",
            V2Game::Generals,
            &keys.trusted(),
            &run.store(),
            now(),
            launcher(),
        )
        .await;
    assert!(matches!(outcome, Outcome::Valid(_)), "{outcome:?}");
    assert_eq!(
        server.requests(),
        [
            "GET /a/v2/channels/live/generals.json",
            "GET /a/v2/channels/live/generals.json.minisig",
            "GET /a/v2/releases/generals/client/250101_QFE2.json",
            "GET /a/v2/releases/generals/client/250101_QFE2.json.minisig",
            "GET /a/v2/releases/generals/pack/community_patch/1.0.2.json",
            "GET /a/v2/releases/generals/pack/community_patch/1.0.2.json.minisig",
        ]
    );
}

#[tokio::test]
async fn http_errors_and_bodies_that_are_no_pointer_are_unreachable() {
    let server = Server::start().await;
    let keys = Keys::generate();
    server.route(
        "GET /e500/v2/channels/live/zerohour.json",
        Reply::status(500),
    );
    server.route(
        "GET /e503/v2/channels/live/zerohour.json",
        Reply::status(503),
    );
    server.route(
        "GET /e429/v2/channels/live/zerohour.json",
        Reply::status(429),
    );
    server.route(
        "GET /html/v2/channels/live/zerohour.json",
        Reply::ok("<html>Just a moment...</html>"),
    );
    server.route(
        "GET /moved/v2/channels/live/zerohour.json",
        Reply::status(302).header("Location", &server.url("/a/v2/channels/live/zerohour.json")),
    );
    server.route(
        "GET /huge/v2/channels/live/zerohour.json",
        Reply::ok(vec![b' '; MAX_POINTER_BYTES as usize + 1]),
    );
    // A signed pointer whose signature file is missing.
    let set = Set::new();
    serve(&server, "/a/", &set, &keys);
    server.route(
        "GET /nosig/v2/channels/live/zerohour.json",
        Reply::ok(set.pointer_bytes()),
    );
    let run = Run::new();
    for prefix in [
        "/missing/",
        "/e500/",
        "/e503/",
        "/e429/",
        "/html/",
        "/moved/",
        "/huge/",
        "/nosig/",
    ] {
        let outcome = check(&client_for(&server, &[prefix]), &keys.trusted(), &run).await;
        assert!(
            matches!(outcome, Outcome::Unreachable(_)),
            "{prefix}: {outcome:?}"
        );
    }
    // The redirect was not followed.
    assert!(!server.requests().iter().any(|r| r.starts_with("GET /a/")));
    assert_eq!(run.store().get("live", V2Game::ZeroHour), 0);
    assert!(!run.paths.content_channels().exists());
}

#[tokio::test]
async fn a_base_that_never_answers_times_out_as_unreachable() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let hold = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });
    let keys = Keys::generate();
    let base = Url::parse(&format!("http://{address}/")).unwrap();
    let client = V2Client::loopback(&[base], fast());
    let run = Run::new();
    let started = std::time::Instant::now();
    let outcome = check(&client, &keys.trusted(), &run).await;
    assert!(matches!(outcome, Outcome::Unreachable(_)), "{outcome:?}");
    assert!(started.elapsed() < Duration::from_secs(10));
    hold.abort();
}

#[tokio::test]
async fn the_best_class_over_the_bases_wins() {
    let server = Server::start().await;
    let keys = Keys::generate();
    let set = Set::new();
    serve(&server, "/good/", &set, &keys);
    // The first base serves a pointer with a broken signature.
    let pointer = set.pointer_bytes();
    server.route(
        "GET /bad/v2/channels/live/zerohour.json",
        Reply::ok(pointer.clone()),
    );
    server.route(
        "GET /bad/v2/channels/live/zerohour.json.minisig",
        Reply::ok(Key::generate().sign(&pointer)),
    );
    let run = Run::new();
    let outcome = check(
        &client_for(&server, &["/bad/", "/good/"]),
        &keys.trusted(),
        &run,
    )
    .await;
    assert!(matches!(outcome, Outcome::Valid(_)), "{outcome:?}");

    // Invalid and unreachable together: unreachable (offline play of the installed set).
    let run = Run::new();
    let outcome = check(
        &client_for(&server, &["/bad/", "/down/"]),
        &keys.trusted(),
        &run,
    )
    .await;
    assert!(matches!(outcome, Outcome::Unreachable(_)), "{outcome:?}");
    // Every base invalid: invalid.
    let outcome = check(&client_for(&server, &["/bad/"]), &keys.trusted(), &run).await;
    assert!(matches!(outcome, Outcome::Invalid(_)), "{outcome:?}");
    assert_eq!(run.store().get("live", V2Game::ZeroHour), 0);
}

#[tokio::test]
async fn release_manifests_fall_back_per_request_and_a_mismatch_everywhere_is_invalid() {
    let server = Server::start().await;
    let keys = Keys::generate();
    let set = Set::new();
    serve(&server, "/a/", &set, &keys);
    serve(&server, "/b/", &set, &keys);
    // Base a serves a tampered client manifest (signed, but not the pinned bytes); b is right.
    let mut tampered = set.client.clone();
    tampered.extend_from_slice(b"\n");
    server.route(
        "GET /a/v2/releases/zerohour/client/250101_QFE2.json",
        Reply::ok(tampered.clone()),
    );
    server.route(
        "GET /a/v2/releases/zerohour/client/250101_QFE2.json.minisig",
        Reply::ok(keys.release.sign(&tampered)),
    );
    let run = Run::new();
    let outcome = check(&client_for(&server, &["/a/", "/b/"]), &keys.trusted(), &run).await;
    assert!(matches!(outcome, Outcome::Valid(_)), "{outcome:?}");

    // Only base a: the pointer is valid, the client manifest is not; nothing is stored.
    let run = Run::new();
    let outcome = check(&client_for(&server, &["/a/"]), &keys.trusted(), &run).await;
    assert!(matches!(outcome, Outcome::Invalid(_)), "{outcome:?}");
    assert_eq!(run.store().get("live", V2Game::ZeroHour), 0);
}

#[tokio::test]
async fn a_pack_manifest_that_differs_from_the_pointer_fails_the_whole_check() {
    let server = Server::start().await;
    let keys = Keys::generate();
    let set = Set::new();
    serve(&server, "/a/", &set, &keys);
    server.route(
        "GET /a/v2/releases/zerohour/pack/community_patch/1.0.2.json",
        Reply::ok(bytes(&pack_json("community_patch", "1.0.2", 6))),
    );
    let run = Run::new();
    let outcome = check(&client_for(&server, &["/a/"]), &keys.trusted(), &run).await;
    assert!(matches!(outcome, Outcome::Invalid(_)), "{outcome:?}");
    assert_eq!(run.store().get("live", V2Game::ZeroHour), 0);
}

#[tokio::test]
async fn a_client_for_a_newer_launcher_is_reported_and_not_stored() {
    let server = Server::start().await;
    let keys = Keys::generate();
    let mut value = client_json();
    value["min_launcher"] = "9.0.0".into();
    let mut set = Set::new();
    set.client = bytes(&value);
    set.pointer["client"]["sha256"] = sha(&set.client).into();
    serve(&server, "/a/", &set, &keys);
    let run = Run::new();
    let outcome = check(&client_for(&server, &["/a/"]), &keys.trusted(), &run).await;
    assert!(matches!(outcome, Outcome::LauncherTooOld(_)), "{outcome:?}");
    assert_eq!(
        outcome.launcher_event(),
        Some(crate::main_page::Event::LauncherTooOld)
    );
    assert_eq!(run.store().get("live", V2Game::ZeroHour), 0);
}

#[tokio::test]
async fn without_trusted_keys_nothing_is_fetched() {
    let server = Server::start().await;
    let keys = Keys::generate();
    serve(&server, "/a/", &Set::new(), &keys);
    let run = Run::new();
    let none = TrustedKeys::default();
    let outcome = check(&client_for(&server, &["/a/"]), &none, &run).await;
    assert!(matches!(outcome, Outcome::NotConfigured), "{outcome:?}");
    assert!(server.requests().is_empty());
}

#[test]
fn real_bases_must_be_plain_https() {
    let bases: Vec<Url> = [
        "https://cdn.example.com/",
        "http://cdn.example.com/",
        "https://user:pw@cdn.example.com/",
        "https://cdn.example.com/?x=1",
        "http://127.0.0.1:8080/",
        "https://mirror.example.com/content/",
    ]
    .iter()
    .map(|u| Url::parse(u).unwrap())
    .collect();
    let client = V2Client::new(&bases).unwrap();
    let kept: Vec<&str> = client.bases().iter().map(Url::as_str).collect();
    assert_eq!(
        kept,
        [
            "https://cdn.example.com/",
            "https://mirror.example.com/content/"
        ]
    );
    // The shipped configuration's v2 bases are all kept, and only those: never a legacy one.
    let settings = UpdaterSettings::load().unwrap();
    assert_eq!(
        V2Client::from_settings(&settings).unwrap().bases(),
        settings.v2_content_base_uris().as_slice()
    );
    let mut legacy_only = settings.clone();
    legacy_only.content_sources.v2_base_urls = Vec::new();
    let legacy = legacy_only.content_base_uris();
    assert!(!legacy.is_empty());
    let client = V2Client::from_settings(&legacy_only);
    assert!(client.is_err() || client.unwrap().bases().is_empty());
}

// ---- phase A advisories (phase B1, S1) -------------------------------------------------------

#[test]
fn concurrent_sequence_records_lose_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(dir.path());
    let threads: Vec<_> = (0..6)
        .map(|thread| {
            let paths = paths.clone();
            std::thread::spawn(move || {
                let store = SequenceStore::new(&paths);
                for sequence in 1..=20 {
                    store
                        .record(&format!("c{thread}"), V2Game::ZeroHour, sequence)
                        .unwrap();
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let store = SequenceStore::new(&paths);
    for thread in 0..6 {
        assert_eq!(
            store.get(&format!("c{thread}"), V2Game::ZeroHour),
            20,
            "channel c{thread}"
        );
    }
}

#[test]
fn a_corrupt_sequence_file_reads_as_zero_and_is_logged() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_data_dir(dir.path());
    std::fs::create_dir_all(paths.local_root()).unwrap();
    std::fs::write(paths.content_channels(), b"{ not json").unwrap();
    let store = SequenceStore::new(&paths);
    assert_eq!(store.get("live", V2Game::ZeroHour), 0);
    let log = crate::log::global().recent_for_report();
    assert!(
        log.lines()
            .any(|line| line.contains("content-channels.json") && line.contains("not valid")),
        "{log}"
    );
    // Recording still works and replaces the corrupt file.
    store.record("live", V2Game::ZeroHour, 5).unwrap();
    assert_eq!(store.get("live", V2Game::ZeroHour), 5);
}

#[test]
fn windows_reserved_names_and_trailing_dots_or_spaces_are_refused() {
    for bad in [
        "CON",
        "con.txt",
        "nul.txt",
        "Nul",
        "PRN.big",
        "aux",
        "COM1",
        "com9.dll",
        "LPT1.txt",
        "lpt9",
        "COM\u{b9}",
        "CONIN$",
        "Data/AUX/x.ini",
        "data\\con\\x.ini",
        "a.exe.",
        "a.exe ",
        "dir./a.ini",
        "dir /a.ini",
        "CON .txt",
        "../x",
    ] {
        assert!(v2_checked_name(bad).is_err(), "{bad:?} must be refused");
    }
    for good in [
        "console.txt",
        "COM10.dll",
        "auxiliary.big",
        "nul_x.ini",
        "Data/conf/x.ini",
        "a.exe",
        ".hidden",
    ] {
        assert!(v2_checked_name(good).is_ok(), "{good:?} must be accepted");
    }
    // The name Windows uses: separators and case do not matter.
    assert_eq!(windows_key("Data/A.exe"), windows_key("data\\a.EXE"));
}

#[test]
fn client_paths_that_name_a_device_or_alias_another_are_invalid() {
    let keys = Keys::generate();
    for path in ["CON", "Data/nul.txt", "genonline_zerohour.exe.", "a.dll "] {
        let mut value = client_json();
        value["files"][1] = file(path);
        let (set, body) = repinned(&value);
        let verdict = client(&set, &body, &keys.release.sign(&body), &keys.trusted());
        assert!(is_invalid(&verdict), "{path:?}: {verdict:?}");
    }
}

fn sized(path: &str, size: u64, zsize: u64) -> Value {
    json!({ "path": path, "size": size, "zsize": zsize, "sha256": "ab".repeat(32) })
}

#[test]
fn file_sizes_are_range_checked_and_a_release_is_capped_at_16_gib() {
    let keys = Keys::generate();
    let gib = 1024 * 1024 * 1024u64;
    for files in [
        // No object for a non-empty file.
        vec![sized("a.big", 10, 0)],
        // An object far larger than the file it holds.
        vec![sized("a.big", 1000, 100_000)],
        // Over 16 GiB in total.
        vec![
            sized("a.big", 9 * gib, 9 * gib),
            sized("b.big", 8 * gib, 8 * gib),
        ],
    ] {
        let mut value = client_json();
        value["files"] = Value::Array(files.clone());
        let (set, body) = repinned(&value);
        let verdict = client(&set, &body, &keys.release.sign(&body), &keys.trusted());
        assert!(is_invalid(&verdict), "{files:?}: {verdict:?}");
    }
    // Incompressible data costs a little more than its size; an empty file needs no object.
    let mut value = client_json();
    value["files"] = json!([
        sized("genonline_zerohour.exe", 1_000_000, 1_000_100),
        sized("empty.dll", 0, 0)
    ]);
    let (set, body) = repinned(&value);
    let verdict = client(&set, &body, &keys.release.sign(&body), &keys.trusted());
    assert!(matches!(verdict, Verdict::Valid(_)), "{verdict:?}");
}

#[test]
fn an_unparsable_newer_min_launcher_means_the_launcher_is_too_old() {
    let keys = Keys::generate();
    for version in ["2.1.0-beta", "99999.0.0", "1.1", "3.0.0+build.7"] {
        let mut value = client_json();
        value["min_launcher"] = version.into();
        let (set, body) = repinned(&value);
        let verdict = client(&set, &body, &keys.release.sign(&body), &keys.trusted());
        assert!(
            matches!(verdict, Verdict::LauncherTooOld(_)),
            "{version}: {verdict:?}"
        );
    }
    // Not a version at all, or an older one this launcher cannot read: invalid.
    for version in ["banana", "", "v2.0.0", "1.0.0-beta", "-1.0.0"] {
        let mut value = client_json();
        value["min_launcher"] = version.into();
        let (set, body) = repinned(&value);
        let verdict = client(&set, &body, &keys.release.sign(&body), &keys.trusted());
        assert!(is_invalid(&verdict), "{version:?}: {verdict:?}");
    }
}

#[test]
fn bad_stack_crc_or_legacy_identity_values_are_invalid() {
    let keys = Keys::generate();
    for edit in [
        (|p: &mut Value| p["stack_crc"]["ini"] = "XYZ".into()) as fn(&mut Value),
        |p| p["stack_crc"]["ini"] = "81FB563".into(),
        |p| p["stack_crc"]["ini"] = 5.into(),
        |p| p["legacy_identity"] = "".into(),
        |p| p["legacy_identity"] = "../250214".into(),
        |p| p["legacy_identity"] = "a b".into(),
    ] {
        let mut set = Set::new();
        edit(&mut set.pointer);
        let body = set.pointer_bytes();
        let verdict = classify(&body, &keys.channel.sign(&body), &keys.trusted(), 0);
        assert!(is_invalid(&verdict), "{verdict:?}");
    }
    // Lowercase hex and a missing identity are fine.
    let mut set = Set::new();
    set.pointer["stack_crc"]["ini"] = "81fb5632".into();
    set.pointer
        .as_object_mut()
        .unwrap()
        .remove("legacy_identity");
    let body = set.pointer_bytes();
    let verdict = classify(&body, &keys.channel.sign(&body), &keys.trusted(), 0);
    assert!(matches!(verdict, Verdict::Valid(_)), "{verdict:?}");
}

#[test]
fn a_rejected_configured_base_is_logged_once() {
    let base = Url::parse("http://rejected-base-a6.example.com/").unwrap();
    V2Client::new(std::slice::from_ref(&base)).unwrap();
    V2Client::new(std::slice::from_ref(&base)).unwrap();
    let log = crate::log::global().recent_for_report();
    let lines = log
        .lines()
        .filter(|line| line.contains("rejected-base-a6.example.com"))
        .count();
    assert_eq!(lines, 1, "{log}");
}
