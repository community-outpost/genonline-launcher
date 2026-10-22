# Generals Online launcher: Rust + Slint port

A Rust + Slint port of the C# WPF launcher, built in phases (see [`docs/PORTING_SPEC.md`](docs/PORTING_SPEC.md) for the behaviour being ported and [`docs/PORT_STATUS.md`](docs/PORT_STATUS.md) for what is done). **Phases 1 to 4 are in except the updater: configuration, logging, settings I/O, game detection, launching, the real setup flow, the stats/network check, Easy Anti-Cheat management, the Troubleshooting and Content & plugins tabs, and the Options pages (Gameplay, Display, Audio, Social) with real loading and saving. There is no game content updater yet**, so this build cannot download or install game files. Existing C# / Burn code is untouched.

## Try it

Requires a Rust toolchain (Slint 1.18.1 needs Rust 1.92 or newer) and Windows MSVC build tools (the resource compiler embeds the application manifest).

```powershell
cargo run --manifest-path prototypes/rust-launcher/Cargo.toml -- --data-dir D:\Scratch\GeneralsOnlineLauncher
```

`--data-dir ABSOLUTE_DIR` redirects **all launcher-owned state** into one scratch folder, so you can try the app without touching your real settings:

| Real location | With `--data-dir D` |
|---|---|
| `HKCU\Software\GeneralsOnline\InstallPath` | `D\install-path.txt` |
| `%LOCALAPPDATA%\GeneralsOnline\` (logs, `launcher-ui.json`, caches) | `D\LocalAppData\GeneralsOnline\` |
| `Documents\Command and Conquer Generals Zero Hour Data\` (`GeneralsOnlineData\launcher.json`, `settings.json`, `Options.ini`) | `D\Documents\Command and Conquer Generals Zero Hour Data\` |

Without the flag the app uses the real locations. Detection of the game is always read-only against the real registry, Steam libraries and file system. Any other command-line argument is forwarded to the game, as the C# launcher does (`-win`, `-xres N` and `-yres N` also override the saved launch options).

Do **not** point `--data-dir` at your game folder. Pressing Play in a `--data-dir` session still starts the real game executable of the selected folder.

### What you see

1. **Setup** (first run, or when the saved folder no longer contains `W3DZH.big`): language, game location (detected Steam/EA/saved folders, Browse button, real validation), review and **Finish setup**, which saves the folder and language. On later starts the app opens straight into the launcher.
2. **Launcher home**: real game folder, installed executable version, Community Patch version and anti-cheat state; the client channel select (shown only when the test-environment executable exists) is saved to `launcher.json`; **Play** starts the game; while any game process runs the button shows "Game running". The home checks the network on entry and every 10 s: "Checking network..." (Play disabled), then real players-online and open-lobby counters, or "Server unavailable · retrying automatically" with **Play offline** (no Easy Anti-Cheat). The stats check reads the public stats endpoint and writes the winning protocol to `settings.json` (`network.http_version`, `network.use_alternative_endpoint`), which with `--data-dir` is the scratch copy.
3. **Options > Gameplay, Display, Audio, Social**: every setting of the WPF page, loaded from `Options.ini`, `settings.json` and `launcher.json` (`--data-dir` redirects all three). Edits are staged; a tan dot marks pages with unapplied changes. The bar at the bottom has **Defaults** (reset this page, reset all pages, undo last reset), **Discard** and **Apply**, which write the three files atomically and keep every line and field the page does not own. **Back** with unapplied changes asks first. While the game runs Apply is disabled and the bar says why.
4. **Options > Troubleshooting**: the anti-cheat row is checked when Options opens (a hidden verification run with a 10 s timeout). **Install** or **Repair** asks Windows for administrator permission and runs the vendor setup; it only runs from that click. It needs the vendor setup to exist already (game folder, Program Files, or the launcher cache): downloading it comes with the content updater.

## What is real and what is preview

| Real (Phases 1 and 2a) | Still preview data or not implemented |
|---|---|
| Embedded `updater.settings.json`, validation, URL helpers | Update check, download, install, repair, elevated helper (next phase) |
| Stats API with endpoint fallback, HTTP/2 and HTTP/1.1, persisted protocol, players and lobbies | HTTP/3, Sentry |
| Home network states (checking, online, server unavailable, offline Play) | Update available, repair and locate-game states |
| Anti-cheat status, Install and Repair through UAC, pending-restart marker | EAC setup download, uninstall button |
| Log file with rotation and redaction | Radar blip positions (decorative; the count follows the open lobbies) |
| `settings.json` / `launcher.json` / `Options.ini` read and write, including the Options pages (Gameplay, Display, Audio, Social: presets, Defaults and Undo, Discard, dirty tracking, Apply) | Esc and window-close confirmations of the Options page |
| Game detection (registry 32/64, Steam, saved path) and setup validation | Remaining Diagnostics rows (labelled "Preview data"), Control Bar Pro, map-cache repair |
| Launch: exe selection, EAC launcher, args, working dir, restart marker, offline launch | Dedicated diagnostics run, Open logs folder button |
| 1 s process monitor with the 3-quiet-polls exit rule | Community Patch lookup of unknown hashes through GitHub |
| Installed executable identity and Community Patch hash lookup | Self-update, initial-setup pipe worker |

The "downloading update" bar on the launcher home appears only in the screenshot fixtures.

## Architecture

`src/lib.rs` is the module root; everything except the Slint glue lives in the library so it is unit-testable without a window. `src/main.rs` maps state onto the `App` properties.

| Module | Role | Spec |
|---|---|---|
| `config` | Embedded `config/updater.settings.json` (copy of the C# file), serde model, `validate()`, base/manifest/asset URL helpers | 1.1 |
| `log` | `LauncherLog` port: per-session file, retention of 10, 512 KiB rotation to `.previous.log`, 400-entry ring, sanitiser | 14.1 |
| `fsutil` | Atomic write, containment, reparse-point checks, CRC-32, SHA-256 | 16(a) |
| `paths` | All state locations, folder providers, install-path store, `--data-dir` override | 1.2-1.4 |
| `registry` | Thin `winreg` wrapper (HKCU/HKLM, 32/64-bit views) | 16(c) |
| `settings::json` | `settings.json` (unknown fields round-trip) and `launcher.json` (keeps the `prefer_experiemental_client` typo) | 1.2 |
| `settings::ini` | Line-preserving `Options.ini` reader/writer, settings table, derived values | 10 |
| `settings::options` | Options page view-model: the 59 controls, load, graphics presets, dirty tracking, Defaults/Undo/Discard, Apply write-back | 10.2 |
| `detect` | `GameInstallationLocator`, Steam VDF parsing, setup-time validation | 2 |
| `anticheat` | Provider availability and selection | 7 |
| `eac` | Easy Anti-Cheat service wrapper: setup lookup, verify, elevated install and uninstall, restart marker, `EacRunner` trait | 7 |
| `api` | Stats client: endpoint list, HTTP/2 and HTTP/1.1 probe, cached connection, persisted selection, `BasicStats` | 8 |
| `version` | Embedded release identity, `.generalsonline-version`, Community Patch hash | 4.3, 6.1 |
| `restart` | `pending-system-restart.json` marker | 1.3, 3 |
| `process` | Exe selection, args, `Spawner`/`ProcessTable` traits, 3-quiet-polls session tracker | 3, 15 |
| `display` | Native resolution (fallback for `-xres/-yres`) and the supported-resolution list | 10.3 |
| `app_state` | Setup state machine, persisted setup, launcher state, game monitor | 13 |
| `main_page` | Pure reducer for the home: checking network, online, server unavailable, game running, and the effects to run | 13 |
| `text` | English/German strings that depend on runtime values | - |

Registry, known folders, process creation, process enumeration and the Easy Anti-Cheat setup runner are behind small traits, so no test starts the real game or reads the machine. Tests that must read the real machine are `#[ignore]`d.

Embedded manifest (`resources/app.manifest`): `asInvoker`, PerMonitorV2 DPI, long paths. The resource script also stamps PE FileVersion 1.0.13.0, which the Burn installer requires of the worker. Release builds use the Windows GUI subsystem (no console window).

## Development

```powershell
cargo fmt --manifest-path prototypes/rust-launcher/Cargo.toml -- --check
cargo clippy --manifest-path prototypes/rust-launcher/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path prototypes/rust-launcher/Cargo.toml
cargo build --manifest-path prototypes/rust-launcher/Cargo.toml
```

Tests use `tempfile` directories only; they never write to a real game folder or Documents. `tests/options_controls.rs` drives the compiled UI (slider drag and keys, number box, check box) with synthetic events on the headless backend. The stats tests talk to a local mock server; a read-only live check of the real endpoint is `cargo test --manifest-path prototypes/rust-launcher/Cargo.toml -- --ignored live_stats --nocapture`. To sanity-check detection on your machine (read-only): `cargo test --manifest-path prototypes/rust-launcher/Cargo.toml -- --ignored --nocapture detect`.

The executable is `target/debug/generals-online-prototype.exe`. Phase 2 must rename the binary to `Launcher.exe` (the C# updater requires the helper copy to be named that, spec section 4.5). `Cargo.lock` pins the dependency graph. UI text for this experiment lives in the Slint files and `src/text.rs`, not in a production translation catalog.

## Render actual UI screenshots

From the repository root:

```powershell
cargo run --manifest-path prototypes/rust-launcher/Cargo.toml --example capture -- artifacts/installer/rust-prototype-preview
```

The example renders the same compiled `App` component with Slint's headless software renderer at 1280×800 (and 1120×700). It writes PNGs for Welcome (English/German), game location (plus error and "none found"), review, launcher home (update fixture, test channel, ready, game running, German) and the Options tabs (every settings tab at 1280x800 and 1120x700 in English and German, tall renders of the long pages, unapplied changes, the leave/discard/reset questions, staged reset, game running, unreadable `settings.json`, saved and failed saves), without opening a native window or touching game or launcher state. The Options pages are filled from a real `OptionsModel` loaded from an in-memory `Options.ini` fixture. It sets properties directly with fixture data (`Zero Hour (screenshot fixture)` paths, version `240117`); it does not exercise the callbacks.

Sources: [Slint Rust integration](https://docs.slint.dev/latest/docs/rust/slint_build/), [Slint 1.18.1 package](https://crates.io/crates/slint/1.18.1). The package declares `GPL-3.0-only`; a full dependency/distribution licensing audit remains required before release.

## UI structure and design language

The UI is a hand port of the Generals Online website theme (dark ground, tan accent, bevelled primary button, plates, radar) into Slint. No Slint std-widgets are used.

| Path | Contents |
|---|---|
| `ui/theme.slint` | `Theme` global: colour, tint and radar tokens, font family |
| `ui/types.slint` | `Candidate` (a detected game folder) and `DiagItem` (a diagnostics row) |
| `ui/state.slint` | `Diagnostics`, `ContentInfo` and `Prefs` globals for the Options tabs |
| `ui/components/` | `GoButton`, `Field`/`Select`/`Checkbox`, `Plate`/`StatusPill`/`Tag`/`KeyValue`/`ProgressBar`/`LiveDot`, `StepItem`/`TabItem`/`Segmented`, `Radar`, `Icon`, and in `settings.slint` `SettingRow`/`NumberBox`/`Slider`/`SliderBox`/`ToggleRow`/`DualRow` for the settings pages |
| `ui/screens/` | `installer.slint` (stages 0-2), `launcher.slint` (stage 3 home), `options.slint` (launcher Options view and its action bar), `settings-tabs.slint` (Gameplay, Display, Audio, Social) |
| `ui/assets/` | Logo, mark, icon, hero poster and world-dot map copied from the website brand assets |

The launcher home is a thin header (logo, live-count chip, Options gear), a full-bleed stage where an unboxed radar fills the right side and fades into the ground behind the title, and an anchored action bar (status and facts on the left; channel selector and Play on the right). The fixture-only update state adds a thin progress line, "Update and play" and "Play without updating". The storage note (shown with `--data-dir`) renders inside the action bar's status block.

`App` properties for the launcher stage: `launcher-view` (0 home, 1 options), `options-tab` (0 Gameplay ... 5 Troubleshooting; all six are populated) and `channel` (0 live, 1 test, saved through the `channel-changed` callback). Real facts arrive through `version-text`, `patch-fact`, `anticheat-text`/`anticheat-ready`, `exe-text`/`exe-tone` and `patch-text`/`patch-tone`; game state through `game-running`, `status-title`, `launch-error`, `play-text`, `can-play` and `has-test-client`; setup through `candidates` plus the `browse` and `pick-candidate` callbacks. `create-profile` keeps its prototype name and is now "Finish setup". `preview-update` draws the placeholder update download and is only set by the screenshot example. Players online and the radar are labelled preview data. Troubleshooting and Content & plugins are real: they read and write the `Diagnostics` and `ContentInfo` globals in `ui/state.slint` (rows, run state, Control Bar Pro, integrity, folders, and their callbacks), wired in `src/options_ui.rs`. Gameplay, Display, Audio and Social read and write the `Prefs` global (`PrefValues` in `ui/types.slint`, edit callbacks keyed by the `Id` names of `settings::options`), wired in `src/prefs_ui.rs`; the controls report edits and show the value the model returns, so every rule lives in the model.

**Fonts.** The site's typeface, Play (400, 700), is bundled in `ui/fonts/` from [google/fonts](https://github.com/google/fonts/tree/main/ofl/play) under the SIL Open Font License 1.1 (`ui/fonts/OFL.txt`) and imported at the top of `ui/theme.slint`.

Approximations: no backdrop blur (near-opaque header), no inset shadows (child rectangles), uppercase headings are written in the strings, and the radar sweep is drawn as recomputed path wedges because the software renderer cannot rotate paths. The minimum window is 1120×700; the radar scales with the stage. Elements without explicit `x`/`y` are centred by Slint, so full-width or full-height overlays pin their position explicitly.
