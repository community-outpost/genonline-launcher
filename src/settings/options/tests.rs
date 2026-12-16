use super::*;
use std::fs;

const CRLF_INI: &str = "; Generals options\r\nResolution = 1600 900\r\nMusicVolume=40\r\n\r\n  scrollfactor = 70  \r\nunknown line without equals\r\nCustomKey = keep me\r\nAntiAliasing = 4\r\nSFXVolume = 60\r\nSFX3DVolume = 66\r\nStaticGameLOD = Custom\r\nUseShadowVolumes = yes\r\nTextureReduction = 2\r\nMaxParticleCount = 2500";
const LF_INI: &str = "; Generals options\nResolution = 1600 900\nMusicVolume=40\n\n  scrollfactor = 70  \nunknown line without equals\nCustomKey = keep me\nAntiAliasing = 4\nSFXVolume = 60\nSFX3DVolume = 66\nStaticGameLOD = Custom\nUseShadowVolumes = yes\nTextureReduction = 2\nMaxParticleCount = 2500\n";

fn facts() -> DisplayFacts {
    DisplayFacts {
        native: (1920, 1080),
        refresh_rate: 60,
        supported: vec![(1920, 1080), (1600, 900), (1280, 720)],
    }
}

fn launch() -> Launch {
    Launch {
        windowed: false,
        width: 1920,
        height: 1080,
    }
}

/// Legacy settings whose camera ratio is the one the launcher writes, so `ScrollFactor` reads as is.
fn neutral_settings() -> GameSettingsFile {
    let mut settings = GameSettingsFile::default();
    settings.camera.move_speed_ratio = ini::LEGACY_MOVE_SPEED_RATIO;
    settings
}

fn load_text(ini_text: &str) -> OptionsModel {
    OptionsModel::load(
        Some(&neutral_settings()),
        &IniDocument::parse(ini_text).values(),
        launch(),
        &facts(),
    )
}

fn load_empty() -> OptionsModel {
    load_text("")
}

struct Sandbox {
    dir: tempfile::TempDir,
    files: Files,
}

fn sandbox(ini_bytes: Option<&str>) -> Sandbox {
    let dir = tempfile::tempdir().unwrap();
    let files = Files {
        client_json: Some(dir.path().join("settings.client.json")),
        read_client: true,
        other_options_ini: Vec::new(),
        launcher_json: dir.path().join("GeneralsOnlineData").join("launcher.json"),
        options_ini: dir.path().join("Options.ini"),
    };
    if let Some(bytes) = ini_bytes {
        fs::write(&files.options_ini, bytes).unwrap();
    }
    Sandbox { dir, files }
}

fn client_file(sandbox: &Sandbox) -> PathBuf {
    sandbox.dir.path().join("settings.client.json")
}

fn client_value(sandbox: &Sandbox) -> serde_json::Value {
    serde_json::from_slice(&fs::read(client_file(sandbox)).unwrap()).unwrap()
}

fn load_files(sandbox: &Sandbox) -> OptionsModel {
    load_files_with(sandbox, launch())
}

fn load_files_with(sandbox: &Sandbox, launch: Launch) -> OptionsModel {
    let (model, problems) = load_from_files(&sandbox.files, launch, &facts());
    assert!(problems.is_empty(), "{problems:?}");
    model
}

fn leftovers(sandbox: &Sandbox) -> Vec<String> {
    let mut found = Vec::new();
    for directory in [
        sandbox.dir.path().to_path_buf(),
        sandbox.dir.path().join("GeneralsOnlineData"),
    ] {
        if let Ok(entries) = fs::read_dir(directory) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.ends_with(".tmp") {
                    found.push(name);
                }
            }
        }
    }
    found
}

#[test]
fn ids_are_unique_and_slots_follow_declaration_order() {
    let mut names: Vec<_> = Id::ALL.iter().map(|id| id.name()).collect();
    for (slot, id) in Id::ALL.iter().enumerate() {
        assert_eq!(index(*id), slot);
        assert_eq!(Id::from_name(id.name()), Some(*id));
    }
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), Id::ALL.len());
    assert_eq!(Id::ALL.len(), 60);
    assert_eq!(Id::from_name("Nope"), None);
}

#[test]
fn empty_files_give_the_read_defaults() {
    let model = load_empty();
    assert_eq!(model.text(Id::MaxCameraHeight), "310");
    assert_eq!(model.text(Id::MinCameraHeight), "100");
    assert_eq!(model.text(Id::CameraMovement), "50");
    assert_eq!(model.text(Id::TransitionSpeed), "2.5");
    assert!(model.check(Id::EdgeScrollFullscreen));
    assert!(!model.check(Id::EdgeScrollWindowed));
    assert!(model.check(Id::CursorLockWindowed));
    assert!(!model.check(Id::ArchiveReplays));
    assert_eq!(model.text(Id::DetailProfile), "Custom");
    assert_eq!(model.text(Id::AntiAliasing), "0");
    assert_eq!(model.text(Id::MaxParticleCount), "3000");
    assert_eq!(model.text(Id::MusicVolume), "55");
    assert_eq!(
        model.text(Id::SfxVolume),
        "80",
        "max(SFXVolume 72, SFX3DVolume 80)"
    );
    assert_eq!(model.text(Id::VoiceVolume), "70");
    assert_eq!(model.text(Id::TransactionVolume), "0");
    assert_eq!(model.text(Id::ResolutionFontAdjustment), "-100");
    assert_eq!(model.text(Id::ObserverStatsFontSize), "7");
    assert_eq!(model.text(Id::ObserverNotificationFontSize), "10");
    assert_eq!(model.text(Id::ChatDuration), "30");
    assert_eq!(model.text(Id::FpsLimit), "60");
    assert!(model.check(Id::LimitFramerate));
    assert!(model.check(Id::FriendAcceptedInMenus));
    assert!(!model.check(Id::Windowed));
    assert_eq!(model.selected_resolution(), Some((1920, 1080)));
    assert!(!model.has_unsaved_changes());
    assert!(!model.settings_unreadable());
}

#[test]
fn crlf_and_lf_files_load_identically_with_derived_values() {
    let crlf = load_text(CRLF_INI);
    let lf = load_text(LF_INI);
    for &id in Id::ALL {
        assert_eq!(crlf.value(id), lf.value(id), "{}", id.name());
    }
    assert_eq!(crlf.selected_resolution(), Some((1600, 900)));
    assert_eq!(
        crlf.text(Id::CameraMovement),
        "70",
        "ratio 1.6 x ScrollFactor 70 / 1.6"
    );
    assert_eq!(
        crlf.text(Id::SfxVolume),
        "66",
        "UI value is max(SFXVolume, SFX3DVolume)"
    );
    assert_eq!(crlf.text(Id::MusicVolume), "40");
    assert_eq!(crlf.choice_index(Id::AntiAliasing), 2);
    assert_eq!(crlf.choice_index(Id::TextureResolution), 2);
    assert!(crlf.check(Id::ShadowVolumes));
    assert_eq!(crlf.text(Id::MaxParticleCount), "2500");
}

#[test]
fn camera_movement_uses_the_legacy_ratio_and_clamps() {
    let mut settings = GameSettingsFile::default();
    settings.camera.move_speed_ratio = 2.0;
    let ini = IniDocument::parse("ScrollFactor = 70").values();
    let model = OptionsModel::load(Some(&settings), &ini, launch(), &facts());
    assert_eq!(model.text(Id::CameraMovement), "88", "2 x 70 / 1.6 is 87.5");
    settings.camera.move_speed_ratio = 100.0;
    let model = OptionsModel::load(Some(&settings), &ini, launch(), &facts());
    assert_eq!(model.text(Id::CameraMovement), "1000", "ratio clamps to 25");
    settings.camera.move_speed_ratio = 0.0;
    let model = OptionsModel::load(Some(&settings), &ini, launch(), &facts());
    assert_eq!(model.text(Id::CameraMovement), "10", "ratio clamps to 0.05");
}

#[test]
fn camera_heights_truncate_the_float_values() {
    let mut settings = GameSettingsFile::default();
    settings.camera.max_height_only_when_lobby_host = 250.9;
    settings.camera.min_height = 99.99;
    let model = OptionsModel::load(Some(&settings), &IniValues::default(), launch(), &facts());
    assert_eq!(model.text(Id::MaxCameraHeight), "250");
    assert_eq!(model.text(Id::MinCameraHeight), "99");
}

#[test]
fn anti_aliasing_and_clamps_are_normalised_on_load() {
    let model = load_text(
        "AntiAliasing = 3\nGamma = 500\nJpegQuality = 1\nObserverStatsFontSize = 99\nGameWindowTransitionSpeedMultiplier = 0.2",
    );
    assert_eq!(model.text(Id::AntiAliasing), "2");
    assert_eq!(model.text(Id::Gamma), "100");
    assert_eq!(model.text(Id::JpegQuality), "50");
    assert_eq!(model.text(Id::ObserverStatsFontSize), "15");
    assert_eq!(model.text(Id::TransitionSpeed), "1");
    assert_eq!(
        load_text("AntiAliasing = 9").choice_index(Id::AntiAliasing),
        3
    );
}

#[test]
fn a_named_preset_overwrites_the_individual_values_on_load() {
    for (profile, particles, shadows, trees, texture) in [
        ("Low", "500", false, false, "1"),
        ("Medium", "1500", false, true, "0"),
        ("High", "3000", true, true, "0"),
        ("VeryHigh", "5000", true, true, "0"),
        ("veryhigh", "5000", true, true, "0"),
    ] {
        let model = load_text(&format!(
            "StaticGameLOD = {profile}\nMaxParticleCount = 777\nUseShadowVolumes = {}\nShowTrees = {}\nTextureReduction = 2",
            if shadows { "no" } else { "yes" },
            if trees { "no" } else { "yes" },
        ));
        assert_eq!(model.text(Id::MaxParticleCount), particles, "{profile}");
        assert_eq!(model.check(Id::ShadowVolumes), shadows, "{profile}");
        assert_eq!(model.check(Id::ShowTrees), trees, "{profile}");
        assert_eq!(model.text(Id::TextureResolution), texture, "{profile}");
        assert_eq!(
            model.text(Id::DetailProfile),
            if profile == "veryhigh" {
                "VeryHigh"
            } else {
                profile
            }
        );
        assert!(!model.has_unsaved_changes());
    }
}

#[test]
fn low_preset_matches_the_table_of_the_spec() {
    let model = load_text("StaticGameLOD = Low");
    let expected = [
        (Id::ShadowVolumes, false),
        (Id::ShadowDecals, false),
        (Id::CloudShadows, false),
        (Id::GroundLighting, false),
        (Id::SoftWaterEdges, false),
        (Id::BuildingOcclusion, true),
        (Id::ShowTrees, false),
        (Id::ExtraAnimations, false),
        (Id::DynamicLod, true),
        (Id::HeatEffects, true),
    ];
    for (id, value) in expected {
        assert_eq!(model.check(id), value, "{}", id.name());
    }
}

#[test]
fn custom_recommended_and_unknown_profiles() {
    let custom = load_text("StaticGameLOD = Custom\nMaxParticleCount = 777\nShowTrees = no");
    assert_eq!(custom.text(Id::DetailProfile), "Custom");
    assert_eq!(custom.text(Id::MaxParticleCount), "777");
    assert!(!custom.check(Id::ShowTrees));
    let legacy = load_text("StaticGameLOD = Recommended\nMaxParticleCount = 777");
    assert_eq!(legacy.text(Id::DetailProfile), "Custom");
    assert_eq!(legacy.text(Id::MaxParticleCount), "777");
    let unknown = load_text("StaticGameLOD = Ultra\nMaxParticleCount = 777");
    assert_eq!(unknown.text(Id::DetailProfile), "Medium");
    assert_eq!(unknown.text(Id::MaxParticleCount), "1500");
}

#[test]
fn selecting_a_preset_populates_the_controls_and_editing_one_flips_to_custom() {
    let mut model = load_empty();
    model.set_choice(Id::DetailProfile, 0);
    assert_eq!(model.text(Id::DetailProfile), "Low");
    assert_eq!(model.text(Id::MaxParticleCount), "500");
    assert_eq!(model.text(Id::TextureResolution), "1");
    assert!(!model.check(Id::ShowTrees));
    assert!(model.page_changed(Page::Display));

    model.set_check(Id::ShowTrees, true);
    assert_eq!(model.text(Id::DetailProfile), "Custom");
    assert_eq!(model.text(Id::MaxParticleCount), "500", "other values stay");

    model.set_choice(Id::DetailProfile, 3);
    assert_eq!(model.text(Id::MaxParticleCount), "5000");
    model.set_text(Id::MaxParticleCount, "5001");
    assert_eq!(model.text(Id::DetailProfile), "Custom");

    model.set_choice(Id::DetailProfile, 2);
    model.set_choice(Id::TextureResolution, 1);
    assert_eq!(
        model.text(Id::DetailProfile),
        "Custom",
        "texture is a graphics option"
    );
    model.set_choice(Id::DetailProfile, 2);
    model.set_choice(Id::AntiAliasing, 3);
    assert_eq!(
        model.text(Id::DetailProfile),
        "High",
        "anti-aliasing is not part of the presets"
    );
}

#[test]
fn dirty_tracking_is_per_page_and_clears_when_the_value_returns() {
    let mut model = load_empty();
    assert!(model.changed_pages().is_empty());
    model.set_text(Id::MusicVolume, "56");
    assert_eq!(model.changed_pages(), [Page::Audio]);
    model.set_check(Id::Retaliation, false);
    model.set_check(Id::FriendOnlineInGame, false);
    assert_eq!(
        model.changed_pages(),
        [Page::Gameplay, Page::Audio, Page::Social]
    );
    model.set_text(Id::MusicVolume, "55");
    assert_eq!(model.changed_pages(), [Page::Gameplay, Page::Social]);
    model.set_check(Id::Retaliation, true);
    model.set_check(Id::FriendOnlineInGame, true);
    assert!(!model.has_unsaved_changes());
    model.set_text(Id::MusicVolume, "055");
    assert!(
        model.has_unsaved_changes(),
        "dirty tracking compares the text"
    );
}

#[test]
fn text_boxes_filter_keystrokes_and_restore_defaults_when_left_empty() {
    let mut model = load_empty();
    model.set_text(Id::Gamma, "7a");
    assert_eq!(model.text(Id::Gamma), "50", "letters are rejected");
    model.set_text(Id::Gamma, "");
    assert_eq!(model.text(Id::Gamma), "", "deleting everything is allowed");
    model.commit(Id::Gamma);
    assert_eq!(model.text(Id::Gamma), "50");
    model.set_text(Id::ResolutionFontAdjustment, "-");
    assert_eq!(model.text(Id::ResolutionFontAdjustment), "-");
    model.set_text(Id::ResolutionFontAdjustment, "-25");
    assert_eq!(model.text(Id::ResolutionFontAdjustment), "-25");
    model.set_text(Id::ResolutionFontAdjustment, "2-5");
    assert_eq!(model.text(Id::ResolutionFontAdjustment), "-25");
    model.set_text(Id::TransitionSpeed, "3.5");
    assert_eq!(model.text(Id::TransitionSpeed), "3.5");
    model.set_text(Id::TransitionSpeed, "3.5.1");
    assert_eq!(model.text(Id::TransitionSpeed), "3.5");
    model.set_text(Id::TransitionSpeed, ".");
    assert_eq!(model.text(Id::TransitionSpeed), "3.5");
    model.set_text(Id::TransitionSpeed, "4.");
    assert_eq!(model.text(Id::TransitionSpeed), "4.");
    model.set_text(Id::Windowed, "x");
    model.set_check(Id::Gamma, true);
    assert_eq!(
        model.text(Id::Gamma),
        "50",
        "wrong control kinds are ignored"
    );
    model.set_text(Id::MaxParticleCount, "");
    model.commit(Id::MaxParticleCount);
    assert_eq!(model.text(Id::MaxParticleCount), "3000");
    model.set_text(Id::MusicVolume, " ");
    model.set_text(Id::VoiceVolume, "");
    assert!(model.has_blank_text());
    model.commit_all();
    assert!(!model.has_blank_text());
    assert_eq!(model.text(Id::MusicVolume), "55");
    assert_eq!(model.text(Id::VoiceVolume), "70");
}

#[test]
fn input_rules_match_the_wpf_handlers() {
    assert_eq!(sanitize_input(Input::Digits, "1", "12"), "12");
    assert_eq!(sanitize_input(Input::Digits, "1", "1 2"), "1");
    assert_eq!(sanitize_input(Input::Digits, "1", "-2"), "1");
    assert_eq!(sanitize_input(Input::Signed, "1", "-"), "-");
    assert_eq!(sanitize_input(Input::Signed, "1", "99999999999"), "1");
    assert_eq!(sanitize_input(Input::Decimal, "1", "1e3"), "1");
    assert_eq!(sanitize_input(Input::Decimal, "1", ".5"), ".5");
}

#[test]
fn a_saved_resolution_the_display_does_not_offer_becomes_the_closest_mode() {
    let model = OptionsModel::load(
        Some(&GameSettingsFile::default()),
        &IniDocument::parse("Resolution = 1366 768").values(),
        launch(),
        &facts(),
    );
    assert_eq!(
        model.resolutions(),
        [(1920, 1080), (1600, 900), (1280, 720)]
    );
    assert_eq!(model.selected_resolution(), Some((1280, 720)));
    assert_eq!(model.choice_index(Id::Resolution), 2);
    let too_small = OptionsModel::load(
        Some(&GameSettingsFile::default()),
        &IniDocument::parse("Resolution = 640 480").values(),
        launch(),
        &facts(),
    );
    assert_eq!(too_small.selected_resolution(), Some((1920, 1080)));
    // Nothing saved anywhere: the native resolution.
    let none = OptionsModel::load(
        None,
        &IniValues::default(),
        Launch {
            windowed: true,
            width: 0,
            height: 0,
        },
        &DisplayFacts {
            native: (2560, 1440),
            refresh_rate: 60,
            supported: vec![(1920, 1080)],
        },
    );
    assert_eq!(none.selected_resolution(), Some((2560, 1440)));
    assert_eq!(none.resolutions()[0], (2560, 1440));
    assert!(none.check(Id::Windowed));
}

#[test]
fn the_window_mode_keeps_the_resolution_where_a_window_takes_the_whole_display() {
    let mut model = load_empty();
    let listed = model.resolutions().to_vec();

    for windowed in [true, false] {
        model.set_check(Id::Windowed, windowed);
        assert_eq!(model.selected_resolution(), Some((1920, 1080)));
        assert_eq!(model.resolutions(), listed);
    }
}

#[test]
fn the_window_mode_replaces_a_resolution_that_does_not_fit_and_gives_it_back() {
    let mut model = load_empty().with_default_window(DefaultWindow::DisplayShare(0.8));
    assert_eq!(model.selected_resolution(), Some((1920, 1080)));

    model.set_check(Id::Windowed, true);
    assert_eq!(model.selected_resolution(), Some((1536, 864)));
    assert!(model.resolutions().contains(&(1536, 864)));

    model.set_check(Id::Windowed, false);
    assert_eq!(model.selected_resolution(), Some((1920, 1080)));
    assert!(!model.has_unsaved_changes());
}

#[test]
fn the_window_mode_keeps_a_resolution_that_fits() {
    let mut model =
        load_text("Resolution = 1600 900").with_default_window(DefaultWindow::DisplayShare(0.8));

    model.set_check(Id::Windowed, true);
    assert_eq!(model.selected_resolution(), Some((1600, 900)));
    model.set_check(Id::Windowed, false);
    assert_eq!(model.selected_resolution(), Some((1600, 900)));
}

#[test]
fn launch_resolution_is_used_when_the_ini_has_none() {
    let model = OptionsModel::load(
        Some(&GameSettingsFile::default()),
        &IniValues::default(),
        Launch {
            windowed: true,
            width: 1280,
            height: 720,
        },
        &facts(),
    );
    assert_eq!(model.selected_resolution(), Some((1280, 720)));
    assert!(model.check(Id::Windowed));
}

#[test]
fn defaults_for_a_page_touch_only_that_page_and_undo_restores_them() {
    let mut model = load_text(CRLF_INI);
    model.set_text(Id::Gamma, "10");
    let gamma = model.text(Id::Gamma).to_owned();
    model.stage_defaults(Scope::Page(Page::Audio));
    assert!(model.can_undo());
    assert_eq!(model.text(Id::MusicVolume), "55");
    assert_eq!(model.text(Id::SfxVolume), "80");
    assert_eq!(model.text(Id::Gamma), gamma, "other pages are untouched");
    assert_eq!(model.changed_pages(), [Page::Display, Page::Audio]);
    model.undo_defaults();
    assert!(!model.can_undo());
    assert_eq!(model.text(Id::MusicVolume), "40");
    assert_eq!(model.text(Id::SfxVolume), "66");
    assert_eq!(model.changed_pages(), [Page::Display]);
}

#[test]
fn undo_keeps_the_controls_edited_after_the_reset() {
    let mut model = load_text(CRLF_INI);
    model.stage_defaults(Scope::Page(Page::Audio));
    model.set_text(Id::VoiceVolume, "12");
    model.undo_defaults();
    assert_eq!(model.text(Id::VoiceVolume), "12", "edited after the reset");
    assert_eq!(model.text(Id::MusicVolume), "40");
    assert_eq!(model.text(Id::SfxVolume), "66");
    assert_eq!(model.text(Id::TransactionVolume), "0");
}

#[test]
fn a_new_reset_replaces_the_undo_snapshot_and_reset_all_covers_every_page() {
    let mut model = load_text(CRLF_INI);
    model.stage_defaults(Scope::Page(Page::Audio));
    model.stage_defaults(Scope::All);
    for &id in Id::ALL {
        let default = model.default_of(id);
        assert_eq!(model.value(id), &default, "{}", id.name());
    }
    assert_eq!(model.selected_resolution(), Some((1920, 1080)), "native");
    assert_eq!(model.text(Id::DetailProfile), "Custom");
    model.undo_defaults();
    assert_eq!(
        model.text(Id::MusicVolume),
        "55",
        "undo returns to the state before the latest reset"
    );
    assert_eq!(model.selected_resolution(), Some((1600, 900)));
}

#[test]
fn undo_reaches_values_edited_by_a_preset_after_the_reset() {
    let mut model = load_empty();
    model.stage_defaults(Scope::Page(Page::Display));
    // Selecting a preset after the reset edits the texture and particle controls too.
    model.set_choice(Id::DetailProfile, 0);
    model.undo_defaults();
    assert_eq!(
        model.text(Id::DetailProfile),
        "Low",
        "the profile itself was edited after the reset, so it stays"
    );
    assert_eq!(model.text(Id::MaxParticleCount), "500");
}

#[test]
fn discard_restores_the_applied_values_and_drops_the_undo_snapshot() {
    let mut model = load_text(CRLF_INI);
    model.set_check(Id::Retaliation, false);
    model.stage_defaults(Scope::Page(Page::Audio));
    model.discard_all();
    assert!(!model.has_unsaved_changes());
    assert!(!model.can_undo());
    assert_eq!(model.text(Id::MusicVolume), "40");
    assert!(model.check(Id::Retaliation));
}

#[test]
fn default_resolution_is_the_native_one_even_when_it_is_not_listed() {
    let mut model = OptionsModel::load(
        Some(&GameSettingsFile::default()),
        &IniDocument::parse("Resolution = 1280 720").values(),
        launch(),
        &DisplayFacts {
            native: (3840, 2160),
            refresh_rate: 60,
            supported: vec![(1280, 720)],
        },
    );
    model.stage_defaults(Scope::Page(Page::Display));
    assert_eq!(model.selected_resolution(), Some((3840, 2160)));
    assert_eq!(model.resolutions()[0], (3840, 2160));
}

#[test]
fn apply_round_trips_through_crlf_and_lf_files() {
    for fixture in [CRLF_INI, LF_INI] {
        let sandbox = sandbox(Some(fixture));
        fs::write(
            client_file(&sandbox),
            r#"{"schema_version":1,"future":{"a":1},"camera":{"zoom_curve":"ease","min_height":90,"max_height_only_when_lobby_host":250},"plugins":[{"name":"genonline_eos","anticheat":true}],"network":{"server":{"mode":"custom"}}}"#,
        )
        .unwrap();
        let mut model = load_files(&sandbox);
        assert_eq!(model.text(Id::MinCameraHeight), "90");
        assert_eq!(model.text(Id::CameraMovement), "70");

        model.set_text(Id::MusicVolume, "10");
        model.set_text(Id::SfxVolume, "55");
        model.set_check(Id::Windowed, true);
        model.set_choice(Id::Resolution, 2);
        model.set_check(Id::FriendOnlineInMenus, false);
        model.set_text(Id::ChatDuration, "12");
        model.set_text(Id::MaxCameraHeight, "400");
        let applied = model.apply(&sandbox.files).unwrap();
        assert_eq!(
            applied,
            Applied {
                windowed: true,
                width: 1280,
                height: 720
            }
        );
        assert!(!model.has_unsaved_changes());
        assert!(leftovers(&sandbox).is_empty(), "{:?}", leftovers(&sandbox));

        let ini = fs::read_to_string(&sandbox.files.options_ini).unwrap();
        assert!(ini.contains("\r\n") && !ini.replace("\r\n", "").contains('\n'));
        assert!(ini.ends_with("\r\n"));
        let lines = split(&ini);
        // Unknown lines and the original key casing survive, and the order is the file's.
        assert_eq!(lines[0], "; Generals options");
        assert_eq!(lines[1], "Resolution = 1280 720");
        assert_eq!(lines[2], "MusicVolume = 10");
        assert_eq!(lines[3], "");
        assert_eq!(lines[4], "  scrollfactor = 70  ");
        assert_eq!(lines[5], "unknown line without equals");
        assert_eq!(lines[6], "CustomKey = keep me");
        assert!(lines.contains(&"SFXVolume = 50".to_owned()), "{lines:?}");
        assert!(lines.contains(&"SFX3DVolume = 55".to_owned()));
        assert!(lines.contains(&"StaticGameLOD = Custom".to_owned()));
        assert!(lines.contains(&"TextureReduction = 2".to_owned()));
        assert!(lines.contains(&"MaxParticleCount = 2500".to_owned()));
        // Keys the file did not have and the user did not change are not added.
        assert!(!ini.contains("Gamma"), "{lines:?}");
        assert!(!ini.contains("ObserverNotificationMilestone"));

        let launcher = fs::read_to_string(&sandbox.files.launcher_json).unwrap();
        let launcher: serde_json::Value = serde_json::from_str(&launcher).unwrap();
        assert_eq!(launcher["windowed"], true);
        assert_eq!(launcher["resolution_width"], 1280);
        assert_eq!(launcher["resolution_height"], 720);
        assert!(launcher.get("windowed_width").is_none());
        assert!(launcher.get("windowed_height").is_none());
        assert!(launcher.get("prefer_experiemental_client").is_none());

        let client = client_value(&sandbox);
        assert_eq!(client["camera"]["max_height_only_when_lobby_host"], 400);
        assert_eq!(client["camera"]["min_height"], 90);
        assert_eq!(client["camera"]["zoom_curve"], "ease");
        assert_eq!(client["chat"]["duration_seconds_until_fade_out"], 12);
        assert_eq!(
            client["social"]["notification_friend_comes_online_menus"],
            false
        );
        assert_eq!(client["future"]["a"], 1);
        assert_eq!(client["plugins"][0]["anticheat"], true);
        assert_eq!(client["network"]["server"]["mode"], "custom");

        let reloaded = load_files_with(
            &sandbox,
            Launch {
                windowed: applied.windowed,
                width: applied.width,
                height: applied.height,
            },
        );
        for &id in Id::ALL {
            assert_eq!(reloaded.value(id), model.value(id), "{}", id.name());
        }
        assert_eq!(reloaded.text(Id::CameraMovement), "70");
        assert_eq!(reloaded.text(Id::SfxVolume), "55");

        // Applying an unchanged page writes the same bytes again.
        let before = fs::read(&sandbox.files.options_ini).unwrap();
        model.apply(&sandbox.files).unwrap();
        assert_eq!(fs::read(&sandbox.files.options_ini).unwrap(), before);
    }
}

fn split(text: &str) -> Vec<String> {
    ini::split_lines(text)
}

/// A game rewrites its Options.ini while the page is open.
fn game_writes(sandbox: &Sandbox, from: &str, to: &str) {
    let text = fs::read_to_string(&sandbox.files.options_ini).unwrap();
    assert!(text.contains(from));
    fs::write(&sandbox.files.options_ini, text.replace(from, to)).unwrap();
}

#[test]
fn apply_writes_only_the_options_ini_keys_the_page_changed() {
    let sandbox = sandbox(Some(CRLF_INI));
    let mut model = load_files(&sandbox);
    game_writes(&sandbox, "MusicVolume=40", "MusicVolume=15");
    model.set_text(Id::Gamma, "60");
    model.apply(&sandbox.files).unwrap();
    let ini = fs::read_to_string(&sandbox.files.options_ini).unwrap();
    let lines = split(&ini);
    assert_eq!(lines[2], "MusicVolume=15", "the game's value stays");
    assert_eq!(
        lines[4], "  scrollfactor = 70  ",
        "an untouched line stays byte for byte"
    );
    assert!(lines.contains(&"Gamma = 60".to_owned()));
}

#[test]
fn apply_asks_before_overwriting_a_key_a_game_changed_meanwhile() {
    let sandbox = sandbox(Some(CRLF_INI));
    let mut model = load_files(&sandbox);
    game_writes(&sandbox, "scrollfactor = 70", "scrollfactor = 90");
    model.set_text(Id::CameraMovement, "60");
    let before = fs::read(&sandbox.files.options_ini).unwrap();
    let result = model.apply(&sandbox.files);
    match result {
        Err(ApplyError::ChangedByGame(keys)) => assert_eq!(keys, ["ScrollFactor"]),
        other => panic!("{other:?}"),
    }
    assert_eq!(fs::read(&sandbox.files.options_ini).unwrap(), before);
    assert!(!sandbox.files.launcher_json.exists(), "nothing is written");
    assert!(model.has_unsaved_changes());

    model.apply(&sandbox.files).unwrap();
    let values = IniDocument::read(&sandbox.files.options_ini)
        .unwrap()
        .values();
    assert_eq!(
        values.get("ScrollFactor"),
        Some("60"),
        "the second Apply overwrites"
    );
}

/// The other game's Options.ini gets the same check: a key its game changed since the page
/// loaded is not overwritten without asking, and nothing is written until the second Apply.
#[test]
fn apply_asks_before_overwriting_a_key_the_other_game_changed() {
    let mut sandbox = sandbox(Some(CRLF_INI));
    let other = sandbox.dir.path().join("Generals Options.ini");
    fs::write(&other, CRLF_INI).unwrap();
    sandbox.files.other_options_ini = vec![other.clone()];
    let mut model = load_files(&sandbox);
    fs::write(
        &other,
        CRLF_INI.replace("scrollfactor = 70", "scrollfactor = 90"),
    )
    .unwrap();
    model.set_text(Id::CameraMovement, "60");
    let (before, other_before) = (
        fs::read(&sandbox.files.options_ini).unwrap(),
        fs::read(&other).unwrap(),
    );
    match model.apply(&sandbox.files) {
        Err(ApplyError::ChangedByGame(keys)) => assert_eq!(keys, ["ScrollFactor"]),
        other => panic!("{other:?}"),
    }
    assert_eq!(fs::read(&sandbox.files.options_ini).unwrap(), before);
    assert_eq!(fs::read(&other).unwrap(), other_before);

    model.apply(&sandbox.files).unwrap();
    for path in [&sandbox.files.options_ini, &other] {
        let values = IniDocument::read(path).unwrap().values();
        assert_eq!(values.get("ScrollFactor"), Some("60"), "{}", path.display());
    }
}

#[test]
fn apply_writes_only_the_changed_keys_and_the_resolution_into_a_new_file() {
    let sandbox = sandbox(None);
    let mut model = load_files(&sandbox);
    model.set_text(Id::Gamma, "60");
    model.apply(&sandbox.files).unwrap();
    let values = IniDocument::read(&sandbox.files.options_ini)
        .unwrap()
        .values();
    let written: Vec<_> = values.iter().collect();
    assert_eq!(written, [("Resolution", "1920 1080"), ("Gamma", "60")]);
}

/// The user's own Zero Hour file, as a tester had it.
const USER_INI: &str = "StaticGameLOD = Custom\r\nMaxParticleCount = 5000\r\nAntiAliasing = 8\r\nResolution = 1920 1080\r\n";

fn particle_cap(path: &std::path::Path) -> Option<String> {
    IniDocument::read(path)
        .unwrap()
        .values()
        .get("MaxParticleCount")
        .map(str::to_owned)
}

/// With Generals selected and its Options.ini missing or without the graphics keys, Apply used to write the page defaults, `MaxParticleCount = 1500` among them, into the Zero Hour file as well.
#[test]
fn apply_keeps_the_particle_cap_of_the_other_game() {
    for generals in [None, Some("Gamma = 50\r\n")] {
        let mut sandbox = sandbox(generals);
        let zero_hour = sandbox.dir.path().join("Zero Hour Options.ini");
        fs::write(&zero_hour, USER_INI).unwrap();
        sandbox.files.other_options_ini = vec![zero_hour.clone()];
        let mut model = load_files(&sandbox);
        model.set_text(Id::MusicVolume, "30");
        model.apply(&sandbox.files).unwrap();
        let values = IniDocument::read(&zero_hour).unwrap().values();
        assert_eq!(values.get("MaxParticleCount"), Some("5000"), "{generals:?}");
        assert_eq!(values.get("StaticGameLOD"), Some("Custom"));
        assert_eq!(values.get("AntiAliasing"), Some("8"));
        assert_eq!(
            values.get("MusicVolume"),
            Some("30"),
            "the change reaches both games"
        );
        assert_eq!(particle_cap(&sandbox.files.options_ini), None);
    }
}

/// A detail level the page does not know, a preset whose cap differs from the file and a file that could not be read at load all show other values on the page, and none of them is written unless the user changes it.
#[test]
fn apply_keeps_a_particle_cap_the_page_shows_differently() {
    for (text, cap) in [
        (
            "StaticGameLOD = Ultra\r\nMaxParticleCount = 5000\r\n",
            "5000",
        ),
        (
            "StaticGameLOD = High\r\nMaxParticleCount = 5000\r\n",
            "5000",
        ),
        (
            "StaticGameLOD = Medium\r\nMaxParticleCount = 4000\r\n",
            "4000",
        ),
    ] {
        let sandbox = sandbox(Some(text));
        let mut model = load_files(&sandbox);
        model.set_text(Id::Gamma, "60");
        model.set_check(Id::ShowTrees, false);
        model.apply(&sandbox.files).unwrap();
        assert_eq!(
            particle_cap(&sandbox.files.options_ini).as_deref(),
            Some(cap),
            "{text}"
        );
    }
    let sandbox = sandbox(None);
    let mut model = load_files(&sandbox);
    fs::write(&sandbox.files.options_ini, USER_INI).unwrap();
    model.set_text(Id::Gamma, "60");
    model.apply(&sandbox.files).unwrap();
    assert_eq!(
        particle_cap(&sandbox.files.options_ini).as_deref(),
        Some("5000")
    );
}

/// A cap the user picks, by typing it or by a preset, is still written.
#[test]
fn apply_writes_a_particle_cap_the_user_changed() {
    let sandbox = sandbox(Some(USER_INI));
    let mut model = load_files(&sandbox);
    model.set_text(Id::MaxParticleCount, "2000");
    model.apply(&sandbox.files).unwrap();
    assert_eq!(
        particle_cap(&sandbox.files.options_ini).as_deref(),
        Some("2000")
    );
    model.set_choice(Id::DetailProfile, 1);
    model.apply(&sandbox.files).unwrap();
    assert_eq!(
        particle_cap(&sandbox.files.options_ini).as_deref(),
        Some("1500")
    );
    model.stage_defaults(Scope::Page(Page::Display));
    model.apply(&sandbox.files).unwrap();
    assert_eq!(
        particle_cap(&sandbox.files.options_ini).as_deref(),
        Some("3000")
    );
}

#[test]
fn apply_clamps_values_and_restores_blank_text() {
    let sandbox = sandbox(None);
    let mut model = load_files(&sandbox);
    model.set_text(Id::Gamma, "500");
    model.set_text(Id::JpegQuality, "10");
    model.set_text(Id::MusicVolume, "");
    model.set_text(Id::MaxParticleCount, "5");
    model.set_text(Id::ResolutionFontAdjustment, "-");
    model.set_text(Id::TransitionSpeed, "0.2");
    model.set_text(Id::CameraMovement, "0");
    model.set_text(Id::SfxVolume, "100");
    model.set_text(Id::ObserverStatsFontSize, "99");
    model.apply(&sandbox.files).unwrap();
    let values = IniDocument::read(&sandbox.files.options_ini)
        .unwrap()
        .values();
    assert_eq!(values.get("Gamma"), Some("100"));
    assert_eq!(values.get("JpegQuality"), Some("50"));
    assert_eq!(
        values.get("MusicVolume"),
        None,
        "blank takes its default, which is the unchanged value"
    );
    assert_eq!(values.get("MaxParticleCount"), Some("100"));
    assert_eq!(
        values.get("ResolutionFontAdjustment"),
        None,
        "an unparsable value saves the unchanged default"
    );
    assert_eq!(values.get("GameWindowTransitionSpeedMultiplier"), Some("1"));
    assert_eq!(values.get("ScrollFactor"), Some("10"));
    assert_eq!(values.get("SFX3DVolume"), Some("100"));
    assert_eq!(values.get("SFXVolume"), Some("90"));
    assert_eq!(values.get("ObserverStatsFontSize"), Some("15"));
    assert_eq!(model.text(Id::MusicVolume), "55");
    assert_eq!(
        model.text(Id::Gamma),
        "500",
        "the controls keep what was typed, like C#"
    );
}

#[test]
fn sound_effects_round_half_away_from_zero_on_save() {
    let sandbox = sandbox(None);
    let mut model = load_files(&sandbox);
    model.set_text(Id::SfxVolume, "55");
    model.apply(&sandbox.files).unwrap();
    let values = IniDocument::read(&sandbox.files.options_ini)
        .unwrap()
        .values();
    assert_eq!(values.get("SFX3DVolume"), Some("55"));
    assert_eq!(values.get("SFXVolume"), Some("50"), "49.5 rounds up");
}

#[test]
fn graphics_preset_round_trips_through_the_file() {
    let sandbox = sandbox(Some("StaticGameLOD = Medium\n"));
    let mut model = load_files(&sandbox);
    assert_eq!(model.text(Id::DetailProfile), "Medium");
    model.set_choice(Id::DetailProfile, 0);
    model.apply(&sandbox.files).unwrap();
    let reloaded = load_files(&sandbox);
    assert_eq!(reloaded.text(Id::DetailProfile), "Low");
    assert_eq!(reloaded.text(Id::MaxParticleCount), "500");
    model.set_check(Id::ShowTrees, true);
    model.apply(&sandbox.files).unwrap();
    let values = IniDocument::read(&sandbox.files.options_ini)
        .unwrap()
        .values();
    assert_eq!(values.get("StaticGameLOD"), Some("Custom"));
    assert_eq!(values.get("ShowTrees"), Some("yes"));
    assert_eq!(values.get("MaxParticleCount"), Some("500"));
}

#[test]
fn an_unreadable_settings_file_stages_defaults_and_apply_replaces_it() {
    let sandbox = sandbox(Some("Gamma = 70\n"));
    fs::write(client_file(&sandbox), "{ not json").unwrap();
    let (mut model, problems) = load_from_files(&sandbox.files, launch(), &facts());
    assert_eq!(problems.len(), 1);
    assert!(model.settings_unreadable());
    assert!(model.has_unsaved_changes(), "Apply is offered");
    assert_eq!(model.text(Id::MaxCameraHeight), "310");
    assert_eq!(model.text(Id::Gamma), "70");

    // Discard leaves the invalid file alone.
    model.discard_all();
    assert!(!model.settings_unreadable());
    assert!(!model.has_unsaved_changes());
    assert_eq!(
        fs::read_to_string(client_file(&sandbox)).unwrap(),
        "{ not json"
    );

    let (mut model, _) = load_from_files(&sandbox.files, launch(), &facts());
    model
        .apply(&sandbox.files)
        .expect("the replacement is written");
    assert_eq!(
        client_value(&sandbox)["camera"]["max_height_only_when_lobby_host"],
        310
    );
    assert!(!model.has_unsaved_changes());
}

#[test]
fn a_malformed_file_stops_the_save_before_anything_is_written() {
    let sandbox = sandbox(Some("Gamma = 70\n"));
    fs::create_dir_all(sandbox.files.launcher_json.parent().unwrap()).unwrap();
    fs::write(&sandbox.files.launcher_json, "{ nope").unwrap();
    let mut model = load_files(&sandbox);
    model.set_text(Id::Gamma, "20");
    let error = model.apply(&sandbox.files).unwrap_err();
    assert!(matches!(error, ApplyError::Launcher(_)), "{error}");
    assert!(model.has_unsaved_changes(), "the edits are kept");
    assert_eq!(
        fs::read_to_string(&sandbox.files.launcher_json).unwrap(),
        "{ nope"
    );
    assert_eq!(
        fs::read_to_string(&sandbox.files.options_ini).unwrap(),
        "Gamma = 70\n"
    );
    assert!(!client_file(&sandbox).exists());
}

#[test]
fn a_failed_save_keeps_the_dirty_state_and_the_undo_snapshot() {
    let sandbox = sandbox(None);
    let mut model = load_files(&sandbox);
    model.stage_defaults(Scope::Page(Page::Audio));
    // The Options.ini path is a directory, so the last write fails.
    fs::create_dir_all(&sandbox.files.options_ini).unwrap();
    let error = model.apply(&sandbox.files).unwrap_err();
    assert!(matches!(error, ApplyError::Ini(_)), "{error}");
    assert!(model.can_undo());
}

#[test]
fn apply_baseline_resets_dirty_tracking_and_undo() {
    let sandbox = sandbox(None);
    let mut model = load_files(&sandbox);
    model.stage_defaults(Scope::Page(Page::Gameplay));
    model.set_check(Id::Retaliation, false);
    assert!(model.has_unsaved_changes());
    model.apply(&sandbox.files).unwrap();
    assert!(!model.has_unsaved_changes());
    assert!(!model.can_undo());
    model.discard_all();
    assert!(
        !model.check(Id::Retaliation),
        "the applied value is the baseline"
    );
}

#[test]
fn page_titles_and_indexes() {
    assert_eq!(Page::from_index(0), Some(Page::Gameplay));
    assert_eq!(Page::from_index(3), Some(Page::Social));
    assert_eq!(Page::from_index(4), None);
    assert_eq!(Page::from_index(-1), None);
    assert_eq!(Page::Display.title(), "Display");
}

#[test]
fn scroll_factor_is_kept_as_saved() {
    let sandbox = sandbox(Some("ScrollFactor = 50\r\n"));
    let mut model = load_files(&sandbox);
    assert_eq!(model.text(Id::CameraMovement), "50");
    model.set_check(Id::Retaliation, !model.check(Id::Retaliation));
    model.apply(&sandbox.files).unwrap();
    let values = IniDocument::read(&sandbox.files.options_ini)
        .unwrap()
        .values();
    assert_eq!(values.get("ScrollFactor"), Some("50"));
    assert_eq!(load_files(&sandbox).text(Id::CameraMovement), "50");
}

#[test]
fn typed_scroll_factor_accepts_up_to_1000() {
    for (typed, saved) in [
        ("1000", "1000"),
        ("146", "146"),
        ("5000", "1000"),
        ("3", "10"),
    ] {
        let sandbox = sandbox(None);
        let mut model = load_files(&sandbox);
        model.set_text(Id::CameraMovement, typed);
        model.apply(&sandbox.files).unwrap();
        let values = IniDocument::read(&sandbox.files.options_ini)
            .unwrap()
            .values();
        assert_eq!(values.get("ScrollFactor"), Some(saved), "{typed}");
    }
}

fn load_fps(stored: Option<i32>, refresh_rate: u32) -> OptionsModel {
    let mut settings = neutral_settings();
    settings.render.fps_limit = stored;
    OptionsModel::load(
        Some(&settings),
        &IniDocument::parse("").values(),
        launch(),
        &DisplayFacts {
            refresh_rate,
            ..facts()
        },
    )
}

fn saved_fps(model: &OptionsModel) -> Option<i32> {
    Some(model.fps_limit())
}

#[test]
fn the_refresh_rate_suggests_an_fps_limit_in_range() {
    for (hz, fps) in [(0, 60), (1, 60), (59, 60), (60, 60), (144, 144), (500, 480)] {
        assert_eq!(fps_for_refresh(hz), fps, "{hz} Hz");
    }
}

/// Without a saved value the field and its reset follow the monitor, and a saved value wins.
#[test]
fn the_fps_limit_defaults_to_the_monitor_and_keeps_a_saved_value() {
    let fresh = load_fps(None, 144);
    assert_eq!(fresh.text(Id::FpsLimit), "144");
    assert_eq!(load_fps(None, 0).text(Id::FpsLimit), "60");
    let mut saved = load_fps(Some(90), 144);
    assert_eq!(saved.text(Id::FpsLimit), "90");
    assert_eq!(saved_fps(&saved), Some(90));
    saved.stage_defaults(Scope::Page(Page::Display));
    assert_eq!(saved.text(Id::FpsLimit), "144");
}

#[test]
fn the_fps_limit_stays_between_60_and_480() {
    assert_eq!(load_fps(Some(0), 60).text(Id::FpsLimit), "60");
    assert_eq!(load_fps(Some(1000), 60).text(Id::FpsLimit), "480");
    assert_eq!(load_fps(Some(120), 60).text(Id::FpsLimit), "120");
    let mut model = load_fps(Some(120), 60);
    for (typed, saved) in [("30", 60), ("999", 480), ("240", 240), ("", 60)] {
        model.set_text(Id::FpsLimit, typed);
        assert_eq!(saved_fps(&model), Some(saved), "{typed}");
    }
}
