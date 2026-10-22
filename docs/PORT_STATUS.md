# Port status

Tracks [`PORTING_SPEC.md`](PORTING_SPEC.md) against the Rust code. Section numbers are the spec's. `[x]` done and tested, `[~]` partly done, `[ ]` not started.

## Phase 1 (foundation, setup, launch)

- [x] 1.1 `updater.settings.json` embedded (`config/`), serde model, `Validate()` rules, base/manifest/asset URL helpers (`config`)
- [x] 1.2 `settings.json` with unknown-field round-trip at every level, `launcher.json` (typo key kept, resolution fallbacks) (`settings::json`)
- [x] 1.2 Command-line overrides `-win`, `-xres`, `-yres` and verbatim forwarding (`process`, `main`)
- [x] 1.3 State locations, with a `--data-dir` override for all of them (`paths`); `launcher-ui.json` is new (language)
- [~] 1.3 `community-patch-versions.json` is read (not written); `pending-system-restart.json` is read, cleared and writable (`restart`); `control-bar-pro.json` and `Updates\` are not used yet
- [x] 1.4 `HKCU\Software\GeneralsOnline\InstallPath` read and written (`paths`, `registry`). `Launcher\BundleId` and `BundleCachePath` (self-update) not used
- [x] 2 Candidate order, 32/64-bit registry views, EA/Origin/First Decade/Generals keys, Steam roots and `libraryfolders.vdf`, `W3DZH.big` validation, fallback to the app folder (`detect`)
- [x] 2 Documents folder via `SHGetKnownFolderPath` (OneDrive and non-ASCII safe) (`paths`)
- [x] 2 Setup validation: local absolute path rules, drive root, reparse-point ancestors, non-empty `Generals.exe` and `W3DZH.big` (`detect`)
- [x] 3 Exe selection (live, test, EAC launcher), args, working directory, no elevation, EAC restart gate (`process`, `restart`)
- [x] 3 Process monitor, 1 s polling with the 3-quiet-polls exit rule (`process::SessionTracker`, a UI timer in `main`)
- [ ] 3 Warning log when the game state persists more than 10 s
- [x] 3 / 9.1 Map-cache repair at startup and before every launch (`mapcache`, `main`)
- [x] 10.1 `Options.ini` line-preserving reader and writer; CRLF, LF, lone CR and BOM tolerated; casing and unknown lines preserved (`settings::ini`)
- [x] 10.2 Settings table with read defaults and ranges, camera/SFX/anti-aliasing derivations (`settings::ini`). The Options page itself is Phase 4 below
- [x] 10.3 Native resolution and the supported-resolution list (`EnumDisplaySettings`, at least 640x480, sorted, saved value added) (`display`)
- [~] 13 Launcher home states: ready, game running, launch error, initial network check, server unavailable with automatic retry, offline play. Not ported: update available, repair, updating, locate game
- [x] 14.1 `LauncherLog` (`log`)
- [x] 15 Game launch row of the process table (`process`)
- [x] 16(a) item 1 shared primitives: atomic write, containment, reparse points, CRC-32, SHA-256, registry wrapper, process monitor
- [x] Embedded manifest (asInvoker, PerMonitorV2, longPathAware), PE FileVersion 1.0.13.0, windows subsystem for release builds
- [x] 4.3 / 6.1 (read side only) installed identity from the executable bytes and marker file; Community Patch status by SHA-256 against the embedded and cached hashes (`version`)

## Phase 2a (network, home state machine, Easy Anti-Cheat)

- [x] 8 Stats API: primary and alternative endpoints (https only, deduplicated, built-in fallback), exact-version probe, 4 s request timeout, 750 ms pause before each later endpoint, cached connection tried first and cleared on failure, `force_probe`, `BasicStats` parsed tolerantly (`api`)
- [x] 8 Persisting `network.http_version` and `network.use_alternative_endpoint` to `settings.json` only when they differ, unknown fields kept (`api::persist_selection`, called from `main`)
- [~] 8 Protocols: HTTP/2 (setting 3) and HTTP/1.1 (setting 2). HTTP/3 (4) and HTTP/1.0 (1) are not attempted, see deviations
- [x] 13 Main page reducer: checking network, online, server unavailable (10 s retry with no flip back to "checking"), game running (stats not started or refreshed while running), game exit returns to "checking" and reloads facts and stats; `_statsRefreshInProgress` guard (`main_page`)
- [x] 13.4 UI states: "Checking network...", "Server unavailable · retrying automatically", "Game is running · close the game to use the launcher", "Play offline" with its description; chip and stats line show real counters only when online
- [x] 7 EAC service wrapper: setup lookup order, `install` and `uninstall` elevated with `runas` through `ShellExecuteExW` (waits without cancellation), `verify-installation` hidden and not elevated with a 10 s timeout and kill, game-running check twice, exit 3010 and 1641 write the pending-restart marker, other non-zero exits are errors, the result is verified (`eac`). The runner is a trait; no test runs the vendor setup
- [x] 7 Options > Troubleshooting: real anti-cheat row (checked when Options opens) and an Install or Repair button (user click only, UAC cancel handled). Startup notice while a Windows restart is pending
- [ ] 7 Downloading the EAC setup when none exists (spec 4.7, Phase 3): Install then reports that the setup is not available yet. Uninstall is not exposed in the UI
- [ ] 14.2 Sentry: deferred (see deviations)

## Phase 2 and later (still open)

- [ ] 4 Updater: manifest fetch and validation, server version gate, update-required decision, download with SHA-256, safe unzip, apply, EAC chain, elevated helper
- [ ] 5 Launcher self-update (disabled by default in config)
- [ ] 7 Pending-restart marker writing during an update, EAC setup download
- [x] 10 Options page behaviour for Gameplay, Display, Audio and Social, apply/discard, Replays folder: see Phase 4
- [ ] 11 Inventory writing and cleanup (the inventory is read only, see Phase 3)
- [ ] 12 Initial-setup pipe worker for the Burn installer
- [ ] 14.2 Sentry

## Phase 3 (Community Patch, Control Bar Pro, repair, diagnostics)

- [x] 6.1 Community Patch: SHA-256 against the embedded and cached hashes, then the GitHub releases (`per_page=20`, Link pagination, drafts skipped, asset zip hashed in memory up to 128 MiB), stat cache with a 3-attempt stability check, cache file written atomically, "latest available" release, release page link (`patch`). Unknown hash gives "Could not verify" until resolved, retried on the next refresh (`main`, `options_ui`)
- [~] 6.1 The `FileSystemWatcher` with a 650 ms debounce is not ported: the patch is re-checked when the home refreshes (start, game exit) and when Options opens
- [x] 6.2 Control Bar Pro: presets, detection, install with rollback, removal of listed files only, ownership file `control-bar-pro.json` (`controlbar`). Writes as the current user like C# (no elevation); a permission error rolls back and is explained in the UI
- [ ] 6.2 TODO: the gentool.net package has no hash or signature in the C# launcher and none was invented here. Pin a SHA-256 per preset when the maintainers publish one
- [x] 9.1 Map cache inspection and repair, exact regex, ASCII and CRLF rules, one-time `.launcher-backup` (`mapcache`)
- [x] 9.2 Installation integrity and the read side of `.generalsonline-files.json` (`integrity`, `inventory`)
- [x] 14.3 COPY REPORT: format checked byte for byte against the C# code, deterministic user-name scramble checked against values produced by the C# implementation (`diagnostics::report`)
- [x] 14.4 Diagnostics: local checks, DNS, ICMP (`IcmpSendEcho`), geolocation, stats API, update source, STUN and NAT classification, TURN, Cloudflare speed test; two concurrent groups with a per-check timeout, cancellable (`diagnostics`)
- [x] Options > Troubleshooting (list, run, cancel, copy report, open logs, repair map cache) and Content & plugins (patch, Control Bar Pro, integrity, folders), home patch fact from the real detector (`options_ui`, `ui/state.slint`)

## Phase 4 (Options: Gameplay, Display, Audio, Social)

- [x] 10.2 / 1.2 View-model with every control of the four pages (59 controls: text boxes hold text, check boxes a bool, combos the item tag), loaded exactly like `LoadGameSettings` / `LoadIniSettings`: `settings.json` camera heights truncated, camera movement from `move_speed_ratio` x `ScrollFactor`, `SFX` as the larger of the two keys, anti-aliasing normalised, `Recommended` becomes Custom and an unknown profile Medium, a named profile overwrites the individual graphics values, `Options.ini` resolution over the launch options, native when nothing is saved, saved resolution added to the list (`settings::options`)
- [x] 10.2 Graphics presets Low / Medium / High / Very high and Custom: selecting a preset fills texture, particle cap and the ten effects; editing any of those flips the profile to Custom; anti-aliasing is not part of a preset
- [x] 10.2 Text-box rules: digits only, signed for the font adjustment, decimal for the transition speed (the `PreviewTextInput` handlers); an empty box takes its default on focus loss, when the page is left and on Apply (`RestoreRequiredDefaults`)
- [x] 10.2 Dirty tracking per page by comparing control values with the last applied ones (so typing `055` over `55` is a change, like the C# state string); changed pages listed in the bar, a dot on the tabs
- [x] 10.2 Defaults: "Reset this page" and "Reset all pages" stage the UI defaults (native resolution) behind a confirmation; "Undo last reset" restores the last reset scope except the controls edited since (a preset's side effects count as edits); a new reset replaces the snapshot; Discard drops it; Apply clears it
- [x] 10.2 Discard restores the last applied values, drops the undo snapshot and cancels a pending `settings.json` replacement. Back with unapplied changes asks first (inline question in the action bar), then discards
- [x] 10.2 Apply (`SaveGameSettings`): blank boxes get defaults, then `launcher.json` (`windowed`, both resolution pairs), `settings.json` (camera heights, `move_speed_ratio` forced to 1, chat duration, frame-rate limit, the eight notification flags; every other field kept, the connection the stats probe found applied like `ApplyCachedSelection`) and `Options.ini` (line-preserving, `Key = value`, ranges clamped, `SFX3DVolume = v`, `SFXVolume = round(0.9 v)` away from zero), each written atomically. Both JSON files are read before anything is written, so an unreadable one stops the save with nothing changed
- [x] 10.2 An unreadable `settings.json` stages defaults and shows the C# message ("Apply replaces the file, Discard leaves it"); Apply writes a fresh file
- [x] 10.2 After Apply the launch options (windowed, resolution) and the Control Bar Pro preset follow the saved values
- [x] 10.2 Replays "Open folder" (creates `...\Replays`)
- [x] Writes are off while the game runs: Apply is disabled and the bar says why, and Apply re-checks the process table before writing. (The C# page lets the Options button be pressed only while the game is not running and does not guard Apply itself)
- [x] UI: the four pages with every WPF setting in sentence-case plates (Replays / Controls / Pointer, Camera / Observer, Window / Frame rate / Rendering and interface, Graphics quality with Effects, Volume, Chat / Friend notifications with "In game" and "In menus" columns), a real draggable `Slider` (#223034 track, tan fill, thumb, arrow, page, Home and End keys), `NumberBox`, scrolling `Select` for long resolution lists, sticky action bar. The "Preview, nothing is saved" tag and the "Not part of the preview" plates are gone
- [~] Content & plugins controls (Community Patch toggle, anti-cheat provider, Control Bar Pro) are not part of the staged state: they keep acting at once (Phase 3), so Apply, Discard, Defaults and the dirty dots cover the four pages above
- [ ] Esc returns from Options and the window-close confirmation (`MainWindow`) are not ported

## Deliberate deviations from the C# behaviour

- `launcher.json`: changing the channel on the home writes only `prefer_experiemental_client` (the file is re-read first, unknown fields kept). Options > Apply rewrites `windowed` and both resolution pairs from the page, as the C# page does, which also persists command-line overrides.
- `launcher.json` and `settings.json` are written atomically (temp file and rename); the C# launcher page writes `launcher.json` in place.
- A malformed `launcher.json` or `settings.json` is logged and never overwritten; the C# page shows a message box.
- Pretty-printed JSON keeps the C# conventions that matter (CRLF line breaks on Windows, `310` not `310.0`) but does not escape non-ASCII or `<>&'` as `\uXXXX`.
- `Options.ini` writes always join with CRLF, like `Environment.NewLine` in the C# writer.
- Setup uses the stricter setup-worker validation (local drive path, no links) for every typed or browsed folder, not just the headless worker path.
- Saved language is a new setting (`launcher-ui.json`); the C# launcher has none.
- Unknown Community Patch hashes are reported as "Could not verify": the GitHub lookup needs the network and belongs to Phase 2.
- Play is disabled while the first network check runs (the C# button is enabled but launches offline, which is the same result for a fast click). Once the check fails, Play launches offline (no EAC), as in the C# launcher.
- HTTP/3 and HTTP/1.0 are not attempted: reqwest has no stable HTTP/3 and hyper has no HTTP/1.0 mode. The probe order is HTTP/2 then HTTP/1.1 per endpoint with the same persisted numbers (3 and 2), so the game can read the file unchanged. A machine that only works over HTTP/3 will report the server as unavailable. Revisit with the `h3` and `quinn` crates if the game relies on `4`.
- Connect race: reqwest's connector (hyper-util) resolves all addresses and races IPv6 and IPv4 with the RFC 8305 stagger (300 ms), not every address at once. Proxies are off and `NoDelay` is set, as in C#. Certificates come from the Windows store (`rustls-tls-native-roots`).
- The home refresh timer ticks while the window is minimised or Options is open; the C# page also pauses it when the window is hidden. The state machine skips it while the game runs.
- Sentry (spec 14.2) is not ported: it needs the `sentry` crate (a second TLS and transport stack) and a release string from `InformationalVersion`, which this prototype does not have. Panics and errors go to `LauncherLog`. Adding it later is a `main` change (init after the apply-update and worker branches, same DSN and `production` environment, panic hook).
- The stats line shows "open" (lobbies) and "players online" (players): the API returns no games or players-in-games counters, so those two are no longer shown. Radar blips are one per open lobby (at most five); their positions are decorative because the API has no locations.
- `DefaultAnticheatToAvailablePlugin` (rewriting `plugins.anticheat` on load) is not run; the home only displays the resolved provider.
- Diagnostics deviations: ICMP is IPv4 only (`IcmpSendEcho`); numbers use `.` where C# `F1` follows the machine culture; the game folder comes from the launcher's chosen folder instead of a second locator run; the update-source check parses the manifest with its own copy of `ValidateManifest` (the updater's `UpdateManifest` does not exist yet, swap it in then); an outer timeout bounds each check.
- Control Bar Pro hardening beyond C#: download and each extracted file are capped at 1 GiB, removal skips paths through file-system links. The Options UI uses Install / Reinstall / Uninstall buttons that act at once (the WPF page stages them until Apply all, which does not exist here); the preset follows the effective launch resolution.
- Heads-up for the updater: both live manifests (`cdn.playgenerals.online`, `cdn.go.community-outpost.com`) currently carry a `sha256` with a leading space (65 characters). `ValidateManifest` (length must be 64) rejects it, so the diagnostics "Update source" check fails today, as the C# launcher's would.
- Options deviations: "Defaults" is always offered (the WPF button is too), while Apply and Discard appear only when something is unapplied; the Content & plugins page is not staged (see above); the hint lines are shortened wording of the WPF tooltips with German translations written for this port; the per-row reset buttons are hidden in the WPF page and are not built; the slider snaps to the XAML tick (25 camera, 100 particles, 5 volumes, brightness and JPEG); text boxes cap at 10 digits; a reset adds the native resolution to the list when the display does not enumerate it, and a saved resolution the display does not list stays selectable; a failed `Options.ini` write after the two JSON writes leaves them written (like C#); the save runs on the UI thread (three small atomic writes); a replacement `settings.json` keeps `plugins.anticheat` at the default `easyanticheat` (`DefaultAnticheatToAvailablePlugin` is not run); the whole-window close prompt and Esc are not ported.

## What Phase 2 needs from these modules

- `config::UpdaterSettings`: `content_base_uris`, `manifest_urls`, `asset_uris`, `patch_notes_urls`, all rule lists (path overrides, delete rules, ignore list, conditional groups, EAC product id). Still to add: the `UpdateManifest` model and its validation (spec 4.1).
- `fsutil`: `atomic_write`, `resolve_below` plus `ensure_no_reparse_below` (destination containment and the reparse rule), `crc32_file` (server gate), `sha256_file_hex_upper` (package verification).
- `version`: `embedded_identity`, `marker_identity`, `installed_release_identity`. The update-required decision prefers the marker over the embedded identity (the opposite of display), so call the two functions separately.
- `paths::AppPaths`: `local_root()\Updates`, `documents_data()` for the `documents` root, the `--data-dir` override for every updater test.
- `process`: `ProcessTable` and `is_game_running` (the apply step must wait for the game to exit), `Spawner` for the elevated helper (add a `runas` implementation and 1223 detection), `SessionTracker` for the relaunch hand-off.
- `restart::mark_required` after an EAC install; `process::plan_launch` already honours it.
- `log`: use `log::error`/`warning` with area names as in the C# code; the sanitiser is already on every entry.
- `main_page::MainPage` is the place for the update states: add `Event`s for the manifest check, update available, repair and updating next to the network events, and replace the `preview-update` fixture property. `MainPage::offline()` already feeds `plan_play`.
- `api::StatsClient` is the shared HTTP stack (rustls, no proxy, user agent). Reuse its client settings for the manifest and asset downloads, and the tokio runtime handle in `Shared` for background work. Results return to the UI through `slint::spawn_local` plus `dispatch`.
- `eac::EacService::change` has no download step: add the setup download (spec 4.7, `EacLocations::cached_installer` is the target) and call it when `find_setup` is `None` instead of returning `EacError::SetupMissing`. The updater's EAC chain should reuse `Operation`, `create_command` and the `EacRunner` trait (the `runas` implementation and 1223 detection exist).
- Name the shipped binary `Launcher.exe` (helper-copy validation) and keep the PE FileVersion at 1.0.13 or higher.
