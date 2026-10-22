# Generals Online launcher: Rust + Slint port

A Rust + Slint port of the C# WPF launcher, built in phases (see [`docs/PORTING_SPEC.md`](docs/PORTING_SPEC.md) for the behaviour being ported and [`docs/PORT_STATUS.md`](docs/PORT_STATUS.md) for what is done). **Phase 1 is in: configuration, logging, settings I/O, game detection, launching and the real setup flow. There is no updater yet**, so this build cannot download or install game files. Existing C# / Burn code is untouched.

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
2. **Launcher home**: real game folder, installed executable version, Community Patch version and anti-cheat state; the client channel select (shown only when the test-environment executable exists) is saved to `launcher.json`; **Play** starts the game; while any game process runs the button shows "Game running".

## What is real and what is preview

| Real (Phase 1) | Still preview data or not implemented |
|---|---|
| Embedded `updater.settings.json`, validation, URL helpers | Update check, download, install, repair, elevated helper (Phase 2) |
| Log file with rotation and redaction | Players-online chip, stats line, radar (labelled "Preview data") |
| `settings.json` / `launcher.json` / `Options.ini` read and write | Options pages are mock-ups: nothing is saved ("Preview, nothing is saved") |
| Game detection (registry 32/64, Steam, saved path) and setup validation | Diagnostics page (labelled "Preview data"), Control Bar Pro, map-cache repair |
| Launch: exe selection, EAC launcher, args, working dir, restart marker | Network status: Play always assumes online (EAC enabled when configured) |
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
| `detect` | `GameInstallationLocator`, Steam VDF parsing, setup-time validation | 2 |
| `anticheat` | Provider availability and selection | 7 |
| `version` | Embedded release identity, `.generalsonline-version`, Community Patch hash | 4.3, 6.1 |
| `restart` | `pending-system-restart.json` marker | 1.3, 3 |
| `process` | Exe selection, args, `Spawner`/`ProcessTable` traits, 3-quiet-polls session tracker | 3, 15 |
| `display` | Native resolution fallback for `-xres/-yres` | 10.3 |
| `app_state` | Setup state machine, persisted setup, launcher state, game monitor | 13 |
| `text` | English/German strings that depend on runtime values | - |

Registry, known folders, process creation and process enumeration are behind small traits, so no test starts the real game or reads the machine. Tests that must read the real machine are `#[ignore]`d.

Embedded manifest (`resources/app.manifest`): `asInvoker`, PerMonitorV2 DPI, long paths. The resource script also stamps PE FileVersion 1.0.13.0, which the Burn installer requires of the worker. Release builds use the Windows GUI subsystem (no console window).

## Development

```powershell
cargo fmt --manifest-path prototypes/rust-launcher/Cargo.toml -- --check
cargo clippy --manifest-path prototypes/rust-launcher/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path prototypes/rust-launcher/Cargo.toml
cargo build --manifest-path prototypes/rust-launcher/Cargo.toml
```

Tests use `tempfile` directories only; they never write to a real game folder or Documents. To sanity-check detection on your machine (read-only): `cargo test --manifest-path prototypes/rust-launcher/Cargo.toml -- --ignored --nocapture detect`.

The executable is `target/debug/generals-online-prototype.exe`. Phase 2 must rename the binary to `Launcher.exe` (the C# updater requires the helper copy to be named that, spec section 4.5). `Cargo.lock` pins the dependency graph. UI text for this experiment lives in the Slint files and `src/text.rs`, not in a production translation catalog.

## Render actual UI screenshots

From the repository root:

```powershell
cargo run --manifest-path prototypes/rust-launcher/Cargo.toml --example capture -- artifacts/installer/rust-prototype-preview
```

The example renders the same compiled `App` component with Slint's headless software renderer at 1280×800 (and 1120×700). It writes PNGs for Welcome (English/German), game location (plus error and "none found"), review, launcher home (update fixture, test channel, ready, game running, German) and the Options tabs, without opening a native window or touching game or launcher state. It sets properties directly with fixture data (`Zero Hour (screenshot fixture)` paths, version `240117`); it does not exercise the callbacks.

Sources: [Slint Rust integration](https://docs.slint.dev/latest/docs/rust/slint_build/), [Slint 1.18.1 package](https://crates.io/crates/slint/1.18.1). The package declares `GPL-3.0-only`; a full dependency/distribution licensing audit remains required before release.

## UI structure and design language

The UI is a hand port of the Generals Online website theme (dark ground, tan accent, bevelled primary button, plates, radar) into Slint. No Slint std-widgets are used.

| Path | Contents |
|---|---|
| `ui/theme.slint` | `Theme` global: colour, tint and radar tokens, font family |
| `ui/types.slint` | `Candidate` struct (a detected game folder) |
| `ui/components/` | `GoButton`, `Field`/`Select`/`Checkbox`, `Plate`/`StatusPill`/`Tag`/`KeyValue`/`ProgressBar`/`LiveDot`, `StepItem`/`TabItem`/`Segmented`, `Radar`, `Icon` |
| `ui/screens/` | `installer.slint` (stages 0-2), `launcher.slint` (stage 3 home), `options.slint` (launcher Options view) |
| `ui/assets/` | Logo, mark, icon, hero poster and world-dot map copied from the website brand assets |

The launcher home is a thin header (logo, live-count chip, Options gear), a full-bleed stage where an unboxed radar fills the right side and fades into the ground behind the title, and an anchored action bar (status and facts on the left; channel selector and Play on the right). The fixture-only update state adds a thin progress line, "Update and play" and "Play without updating". The storage note (shown with `--data-dir`) renders inside the action bar's status block.

`App` properties for the launcher stage: `launcher-view` (0 home, 1 options), `options-tab` (0 Gameplay ... 5 Troubleshooting; Display, Content & plugins and Troubleshooting are populated) and `channel` (0 live, 1 test, saved through the `channel-changed` callback). Real facts arrive through `version-text`, `patch-fact`, `anticheat-text`/`anticheat-ready`, `exe-text`/`exe-tone` and `patch-text`/`patch-tone`; game state through `game-running`, `status-title`, `launch-error`, `play-text`, `can-play` and `has-test-client`; setup through `candidates` plus the `browse` and `pick-candidate` callbacks. `create-profile` keeps its prototype name and is now "Finish setup". `preview-update` draws the placeholder update download and is only set by the screenshot example. Players online, radar stats and diagnostics are labelled preview data; the diagnostics buttons and the Options pages are still no-ops.

**Fonts.** The site's typeface, Play (400, 700), is bundled in `ui/fonts/` from [google/fonts](https://github.com/google/fonts/tree/main/ofl/play) under the SIL Open Font License 1.1 (`ui/fonts/OFL.txt`) and imported at the top of `ui/theme.slint`.

Approximations: no backdrop blur (near-opaque header), no inset shadows (child rectangles), uppercase headings are written in the strings, and the radar sweep is drawn as recomputed path wedges because the software renderer cannot rotate paths. The minimum window is 1120×700; the radar scales with the stage. Elements without explicit `x`/`y` are centred by Slint, so full-width or full-height overlays pin their position explicitly.
