# Generals Online launcher: Rust + Slint port

A Rust + Slint port of the C# WPF launcher, built in phases (see [`docs/PORTING_SPEC.md`](docs/PORTING_SPEC.md) for the behaviour being ported and [`docs/PORT_STATUS.md`](docs/PORT_STATUS.md) for what is done). **Phases 1 to 5 are in: configuration, logging, settings I/O, game detection, launching, the real setup flow, the stats/network check, Easy Anti-Cheat management (including the setup download), the Troubleshooting and Content & plugins tabs, the Options pages (Gameplay, Display, Audio, Social) with real loading and saving, and the game content updater** (manifest with CDN fallback, server version gate, download with SHA-256 verification, safe extraction, an elevated helper that applies the update with a rollback journal, repair). The launcher ships with a per-user **NSIS installer** (cargo-packager) ([`installer/`](installer/README.md)) and **updates itself** through it (implemented, disabled in the shipped config as in C#). Still open: the initial-setup pipe worker for the Burn installer and Sentry. Existing C# / Burn code is untouched.

## Try it

Requires a Rust toolchain (Slint 1.18.1 needs Rust 1.92 or newer) and Windows MSVC build tools (the resource compiler embeds the application manifest).

```powershell
cargo run --manifest-path prototypes/rust-launcher/Cargo.toml -- --data-dir D:\Scratch\GeneralsOnlineLauncher
```

`--data-dir ABSOLUTE_DIR` redirects **all launcher-owned state** into one scratch folder, so you can try the app without touching your real settings:

| Real location | With `--data-dir D` |
|---|---|
| `HKCU\Software\GeneralsOnline\InstallPath` | `D\install-path.txt` |
| `%LOCALAPPDATA%\GeneralsOnline\` (logs, `launcher-ui.json` with the language and the last selected game, caches) | `D\LocalAppData\GeneralsOnline\` |
| `Documents\Command and Conquer Generals Zero Hour Data\` (`GeneralsOnlineData\launcher.json`, `settings.json`, `Options.ini`) | `D\Documents\Command and Conquer Generals Zero Hour Data\` |

Without the flag the app uses the real locations. With `--data-dir`, the environment variable `GO_LAUNCHER_UPDATE_BASE=<url>` points the updater at another base URL (`<url>manifest.json`, `<url>VersionManifest`, `<url><package>`; plain http allowed) for local testing; it is ignored without `--data-dir`. Detection of the game is always read-only against the real registry, Steam libraries and file system. Any other command-line argument is forwarded to the game, as the C# launcher does (`-win`, `-xres N` and `-yres N` also override the saved launch options).

**Renderer.** The launcher draws with FemtoVG on wgpu (wgpu picks Direct3D 12 or Vulkan; `WGPU_BACKEND=dx12|vulkan` forces one) and falls back to Slint's software renderer when no GPU surface can be created. Before Windows 10 (no Direct3D 12) it uses the software renderer from the start: there wgpu can only reach OpenGL, which on Windows 7 started but never presented a frame, so nothing animated. It logs the one in use (`[Renderer]` in the log). `GO_LAUNCHER_RENDERER=femtovg-wgpu|software` forces a renderer for troubleshooting (`femtovg-wgpu` also before Windows 10) (software is always the last fallback; a GPU surface that fails when the window is shown restarts the app once on software). Both renderers are Rust, so `.cargo/config.toml` links the C runtime statically (`-C target-feature=+crt-static`): a plain `cargo build --release` produces a `GenOnlineLauncher.exe` without `MSVCP140.dll`, `VCRUNTIME140.dll` or `VCRUNTIME140_1.dll` imports, and no Visual C++ runtime has to be installed for the launcher. `GO_LAUNCHER_FPS=1` logs the frame rate, the longest frame and dropped frames every two seconds, from presented frames where the renderer reports them, else from the animation clock. Both hooks cost CPU (the animation clock keeps the event loop busy; on wgpu the rendering notifier adds a flush per frame), so measure CPU without it; `SLINT_DEBUG_PERFORMANCE=refresh_lazy,console` prints the average frame rate without that overhead.

Do **not** point `--data-dir` at your game folder. Pressing Play in a `--data-dir` session still starts the real game executable of the selected folder, and **"Update and play" or "Repair installation" really updates the selected game folder** (after a UAC prompt): use a copy of the game for that.

### What you see

1. **Setup** (first run, or when the saved folder no longer contains `W3DZH.big`): language, game location (detected Steam/EA/saved folders, Browse button, real validation), review and **Finish setup**, which saves the folder and language. On later starts the app opens straight into the launcher.
2. **Launcher home** (design A10, 960×600, frameless): a 32 px title bar with "Generals Online" centred in it, like a native title, and the custom Minimise/Close buttons (46×32; drag the empty title bar or the rail's empty space to move the window, which keeps rendering while it is dragged); under it a 64 px **game rail** at the start edge as the navigation (**Zero Hour** and **Generals** with their emblems, the current game's tile leading back from Options, Generals dimmed with a "Coming soon" home, and the **Options** tile at the bottom for the settings both games share; the current tile has a tan ring and tint, the others are bare emblems that get a surface on hover; names are tooltips on hover; no Back button); a **Join us on Discord** pill (`https://discord.playgenerals.online`) in the radar side's bottom corner of the home; beside the rail a 40 px tab bar with **Play** and **Patch notes** that exists only while more than one page does (hidden while `PATCH_NOTES_ENABLED` is off); a hero made of a 320 px **panel** at the start edge and the animated radar behind the rest (the panel is at the end edge in Arabic and the radar at the start); a 96 px play bar with the client card (a picker for Live client / Test environment when the test-environment executable exists, saved to `launcher.json`; a plain status, without a box, when there is no test client), the primary button and, at the end, **only the update state**: a title ("Update available · 179.2 MB", "Downloading…", "Game running", "Offline") and under it the progress detail or the secondary action ("Play offline →", "Play anyway →", "Cancel"). The panel holds the logo, the live pill (players online and open lobbies in radar greens, "Checking…" or "Online services unavailable"), a **status list** with three compact rows without icons (Anti-cheat, Community patch, Game runtime: muted when healthy, amber when not; each opens Options > Troubleshooting) and the **notice area**: one message at a time with an icon, a title, a body that wraps over as many lines as it needs (the area scrolls past that, nothing is ever elided) and an optional button (Retry, Install game runtime, Repair, Restore, Install). Every error and explanation lives there, never in the bar: update failed or interrupted, runtime missing or failed, server unavailable, anti-cheat problems, launch failures, the Community Patch repair. With nothing to say the area stays empty; the sandbox data folder (`--data-dir`) is at the very bottom of the panel, and the "What's new" card (when the patch notes are on) is in the radar side's bottom end corner. The Anti-cheat row is healthy only when the plugin files exist, the Easy Anti-Cheat launcher file the selected client starts online (`EAC_LaunchGeneralsOnline.exe`) is in the game folder and the service is installed; otherwise the notice says so before Play fails with "was not found". **Play** starts the game; while any game process runs the button shows "Game running". The home checks the network on entry and every 10 s: "Checking network..." (Play disabled), then real players-online and open-lobby counters, or "Server unavailable · retrying automatically" with **Play offline** (no Easy Anti-Cheat). The stats check reads the public stats endpoint and writes the winning protocol to `settings.json` (`network.http_version`, `network.use_alternative_endpoint`), which with `--data-dir` is the scratch copy.
   At the same time it checks for a game update ("Checking for updates…"): the CDN manifest (with fallback), the server's approved executable CRC and the installed version decide. **Update available** shows the size with **Update**; updates are mandatory, so there is no way around it except a **Play offline** link while the server cannot be reached; during the download the primary button becomes a progress bar with the percentage (hover it for **Cancel download**); the update is verified (size and SHA-256) and unpacked, then Windows asks for administrator permission ("Waiting for permission") and the launcher closes while its elevated copy installs the files and starts the launcher again as the signed-in desktop user (with the shell's token, never elevated; if that is impossible, for example Explorer is not running, it is not started and the failure is logged). A failure shows "Update failed" with **Retry update**; a failed install is rolled back ("installation restored"). An update interrupted by a crash is undone at the next start, or through **Restore** when that needs administrator rights. The patch notes card and tab open the patch notes; they are switched off for now (see the patch notes switch below).

   **Visual C++ runtime (new in the port).** Zero Hour needs the Microsoft Visual C++ 2015-2022 x86 runtime. The C# stack installed it in the Burn bundle; the Rust Setup never elevates, so the launcher does it, only after a click and through the same elevated helper as updates (one UAC prompt). It reads `HKLM\SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\X86` in both registry views when the home opens and after the game exits (`vcruntime`): `Installed = 1` with `Major.Minor.Bld` at least `game_runtime.minimum_version` (14.44.35211, the last VC++ 2022 build) counts as present on every Windows version, a newer runtime is never touched. When it is missing or outdated the play bar shows "Game runtime missing" (or "outdated") with the note "Zero Hour needs the Microsoft Visual C++ runtime", the primary button becomes **Install game runtime** and the link below it is **Play anyway** (the same pattern as an interrupted update). The click downloads the newest redistributable the system supports: on Windows 10 and later the pinned `game_runtime` in `config/updater.settings.json` (VC++ 2026, the same values as `installer/GeneralsOnline.Bundle/vc-redist-x86.pin.json`), before Windows 10 `game_runtime.before_windows_10` (VC++ 2022 14.44.35211, the last v14 runtime for Windows 7, 8 and 8.1; both packages: HTTPS, size cap = pinned size, SHA-256 and SHA-512) into `%LOCALAPPDATA%\GeneralsOnline\Updates\runtime-<token>\runtime\`, then starts the helper elevated (`--install-runtime`). When a game update is offered at the same time, **Update and play** stages the runtime with the update and the helper runs it after the file changes committed: a runtime failure never rolls the game files back, it is reported next to the successful update and "Update and play" then does not start the game. The helper re-verifies the redistributable's size and both hashes through a write-locked handle right before it runs `/install /quiet /norestart` (the staging folder is user-writable), and takes the path and hashes from its own embedded configuration, never from its arguments. Exit codes: 0 and 1638 are fine, 3010 and 1641 write the pending-restart marker (Windows must restart; the startup notice and the EAC gate use the existing mechanism), 1602 and 1223 mean cancelled (no error, offered again), anything else shows "Runtime setup failed (exit code N)". Options > Troubleshooting has a **Visual C++ runtime (x86)** row (green `Installed <version>`, tan `Missing` or `Outdated`) with **Visual C++: Install** or **Repair** (`/repair`), and the diagnostics report lists the version. Nothing ever runs the redistributable without that click.
3. **Options > Gameplay, Display, Audio, Social**: every setting of the WPF page, loaded from `Options.ini`, `settings.json` and `launcher.json` (`--data-dir` redirects all three). Edits are staged; a tan dot marks pages with unapplied changes. Options is a left sidebar with one single-column page per entry; **Reset to defaults** in the page title row opens the reset menu (reset this page, reset all pages, undo last reset). A bar docked under the page appears only while there is something to ask or say: **Discard** and **Apply** write the three files atomically and keep every line and field the page does not own. **Back** with unapplied changes asks first. While the game runs Apply is disabled and the bar says why.
4. **Options > Troubleshooting**: the anti-cheat row is checked when Options opens (a hidden verification run with a 10 s timeout). **Install** or **Repair** asks Windows for administrator permission and runs the vendor setup; it only runs from that click. Without a setup on disk it first downloads the release package, verifies it and extracts the setup. **Repair installation** reinstalls the current release through the updater (the progress shows on the home).

## What is real and what is preview

| Real (Phases 1 to 5) | Still preview data or not implemented |
|---|---|
| Embedded `updater.settings.json`, validation, URL helpers | Initial-setup pipe worker (spec 12) |
| Update check, download, verification, elevated install with rollback, repair, patch-notes link | Code signing of the launcher and Setup (not configured) |
| Stats API with endpoint fallback, HTTP/2 and HTTP/1.1, persisted protocol, players and lobbies | HTTP/3, Sentry |
| Home network and update states (checking, online, server unavailable, offline Play, update available, downloading, installing, failed, interrupted) | Locate-game state |
| Anti-cheat status, Install and Repair through UAC, setup download, pending-restart marker | Uninstall button |
| Visual C++ runtime: detection, verified download, install through the elevated helper (home offer, with an update, Troubleshooting) | Running the real redistributable is untested (needs UAC) |
| Log file with rotation and redaction | Radar blip positions (decorative; the count follows the open lobbies) |
| cargo-packager NSIS installer (per user, minimal progress-only Setup, upgrade, uninstall) and the launcher self-update (disabled in config) | |
| `settings.json` / `launcher.json` / `Options.ini` read and write, including the Options pages (Gameplay, Display, Audio, Social: presets, Defaults and Undo, Discard, dirty tracking, Apply), Esc and the window-close confirmation of the Options page | |
| Game detection (registry 32/64, Steam, saved path) and setup validation, "Update and play" starts the game after the helper relaunch (an addition: the C# launcher does not) | |
| Launch: exe selection, EAC launcher, args, working dir, restart marker, offline launch | Home primary button turning into REPAIR (the repair recommendation is a status-list row, a notice with a Repair button and a Content tab notice) |
| 1 s process monitor with the 3-quiet-polls exit rule | |
| Installed executable identity, Community Patch hash and GitHub lookup, file watcher with a 650 ms debounce, 10 s game-state warning log | |
| Diagnostics suite and copy report, Open logs folder, map-cache repair, integrity | |

## launcher.json clients

`launcher.json` can name the executables each client starts. The block is optional; missing or partial values use the defaults below, and unknown fields are kept.

```json
{
  "channel": "live",
  "clients": {
    "live": {
      "exe": "GeneralsOnlineZH_60.exe",
      "eac_launcher": "EAC_LaunchGeneralsOnline.exe"
    },
    "test": {
      "exe": "GeneralsOnlineZH_TestEnvironment.exe",
      "eac_launcher": null
    }
  }
}
```

- `channel` (`"live"` or `"test"`) selects the client Play starts; switching channels never rewrites `clients`. Files from the C# launcher only have its legacy key `prefer_experiemental_client` (misspelt and inverted: `true` = live), which decides when `channel` is missing. The launcher keeps writing that key as a mirror of `channel` while the C# launcher is still in use (the C# launcher drops `channel` when it saves, so the two never disagree).
- `eac_launcher` is the Easy Anti-Cheat launcher of that client. It starts instead of `exe` when `settings.json` selects Easy Anti-Cheat and the game is not played offline. `null` or omitted means the client never uses Easy Anti-Cheat, so the live client can have its own launcher and the test client another (or none).
- The pending-restart gate only applies when an EAC launcher would start.
- Names must be plain file names ending in `.exe` (no folders, drive letters or `..`). An invalid live name makes Play fail with a message; an invalid test name hides the test client.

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
| `version` | Embedded release identity, `.generalsonline-version`, Community Patch hash, "repair recommended" condition | 4.3, 6.1 |
| `inventory` | `.generalsonline-files.json`: read, C#-identical write, obsolete entries | 11 |
| `updater` | Content updater: `manifest`, `client` (CDN fallback, gate, download), `check`, `extract`, `plan`, `prepare` (staging, helper start, EAC setup download), `helper` (the elevated `--apply-update` and `--install-runtime` modes), `apply`, `journal` (write-ahead rollback), `result`, `runtime` (verified redistributable download and the helper-side verify-and-run) | 4, 4.7, 11, 15, 16(b) |
| `unelevated` | Starts the launcher with the interactive shell user's token when the elevated helper relaunches it (skipped, never elevated, if that fails); Windows calls behind a `Platform` trait | 4.5 |
| `restart` | `pending-system-restart.json` marker | 1.3, 3 |
| `process` | Exe selection, args, `Spawner`/`ProcessTable` traits, 3-quiet-polls session tracker, 10 s game-state warning (`OpenStateWatch`) | 3, 15 |
| `patch_watch` | Community Patch file watcher (`notify`) and its 650 ms `Debouncer` | 6.1 |
| `display` | Native resolution (fallback for `-xres/-yres`) and the supported-resolution list | 10.3 |
| `app_state` | Setup state machine, persisted setup, launcher state, game monitor | 13 |
| `main_page` | Pure reducer for the home: network, game running, update check, update progress, failures and recovery, and the effects to run | 13 |
| `selfupdate` | Launcher self-update on cargo-packager-updater: release manifest, version decision, capped download, minisign signature and version binding, passive Setup start (`selfupdate_ui` in the binary wires it to the home) | 5 |
| `vcruntime` | Visual C++ x86 runtime: registry detection in both views (`RuntimeRegistry` trait), redistributable exit-code mapping, helper report | - |
| `i18n`, `text` | UI languages and the translation catalog (`i18n/*.po`, see `docs/LOCALIZATION.md`); English, German, Russian and Arabic strings that depend on runtime values | - |

Registry, known folders, process creation, process enumeration and the Easy Anti-Cheat setup runner are behind small traits, so no test starts the real game or reads the machine. Tests that must read the real machine are `#[ignore]`d.

Embedded manifest (`resources/app.manifest`): `asInvoker`, PerMonitorV2 DPI, long paths. `build.rs` stamps the PE FileVersion from the Cargo package version (`Cargo.toml`, 1.0.13; the Burn installer requires a worker version of at least 1.0.13). That one version is also what cargo-packager puts on Setup and what the self-update compares; the build embeds the app icon (`installer/generals-online.ico`). Release builds use the Windows GUI subsystem (no console window).

## Installer and self-update

`pwsh -File prototypes/rust-launcher/installer/package.ps1` builds `artifacts/installer/GeneralsOnlineSetup-<version>.exe` with [cargo-packager](https://github.com/crabnebula-dev/cargo-packager) (NSIS): a per-user install into `%LOCALAPPDATA%\Generals Online` without administrator rights, a progress-only window with no wizard pages (English), Start menu and desktop shortcuts, in-place upgrades, refused downgrades and an uninstaller that never touches the game or Documents. The game's VC++ x86 runtime is not part of Setup: the launcher installs it itself, on a click, through its elevated helper (see "Visual C++ runtime" above). With `launcher_updates.enabled` the home offers newer launcher releases from the release manifest, then downloads, verifies (minisign signature, version bound to the signed Setup) and starts that Setup passively with a relaunch. Details, the signing key, the manifest format and release steps: [`installer/README.md`](installer/README.md). With `--data-dir`, `GO_LAUNCHER_SELF_UPDATE_URL=<manifest url>` enables the self-update against a test server.

## Development

```powershell
cargo fmt --manifest-path prototypes/rust-launcher/Cargo.toml -- --check
cargo clippy --manifest-path prototypes/rust-launcher/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path prototypes/rust-launcher/Cargo.toml
cargo build --manifest-path prototypes/rust-launcher/Cargo.toml
```

Tests use `tempfile` directories only; they never write to a real game folder or Documents. The updater tests run the helper in-process (no elevation) against a local mock CDN and inject a failure, and a simulated crash, at every file-system step of an apply to check the rollback journal. A read-only check of the real manifests: `cargo test --manifest-path prototypes/rust-launcher/Cargo.toml -- --ignored live_update --nocapture`. A sandbox smoke test that runs the real `GenOnlineLauncher.exe` helper (without UAC) against a local mock CDN: `cargo run --manifest-path prototypes/rust-launcher/Cargo.toml --example update_smoke -- <empty absolute folder> prototypes/rust-launcher/target/debug/GenOnlineLauncher.exe` (use a short folder path; Windows refuses process working folders beyond 260 characters). `tests/options_controls.rs` drives the compiled UI (slider drag and keys, number box, check box) with synthetic events on the headless backend. The stats tests talk to a local mock server; a read-only live check of the real endpoint is `cargo test --manifest-path prototypes/rust-launcher/Cargo.toml -- --ignored live_stats --nocapture`. To sanity-check detection on your machine (read-only): `cargo test --manifest-path prototypes/rust-launcher/Cargo.toml -- --ignored --nocapture detect`.

The executable is `target/debug/GenOnlineLauncher.exe` (`[[bin]] name = "GenOnlineLauncher"`): the elevated update helper is a copy of it named exactly that (spec section 4.5). The same executable runs the helper modes `--apply-update`, `--apply-initial-game-setup`, `--recover-update` and `--install-runtime` without a window. `Cargo.lock` pins the dependency graph. UI text for this experiment lives in the Slint files and `src/text.rs`, not in a production translation catalog.

## Render actual UI screenshots

From the repository root:

```powershell
cargo run --manifest-path prototypes/rust-launcher/Cargo.toml --example capture -- artifacts/installer/rust-prototype-preview
```

The example renders the same compiled `App` component with Slint's headless software renderer at the 960×600 design size (and 1280×800, `*-large.png`). It writes PNGs for Welcome (English/German/Russian/Arabic), game location (plus error and "none found"), review, launcher home (update available, test channel, ready, channel menu open, game running, checking, offline, German, launcher update notice `home-launcher-update*.png`), every update state (`update-*.png`: checking, available, downloading, verifying, waiting for permission, installing, rolled back, download failed, interrupted, service down, up to date; driven through the real reducer) and the Options tabs (every settings tab at 960x600 and 1280x800 in English and German, tall renders of the long pages, unapplied changes, the leave/discard/reset questions, staged reset, game running, unreadable `settings.json`, saved and failed saves), without opening a native window or touching game or launcher state. The Options pages are filled from a real `OptionsModel` loaded from an in-memory `Options.ini` fixture. It sets properties directly with fixture data (`Zero Hour (screenshot fixture)` paths, version `240117`); it does not exercise the callbacks. The fixtures listed in `LOCALIZED` in the example are also rendered in Russian and Arabic (`*-ru.png`, `*-ar.png`).

Sources: [Slint Rust integration](https://docs.slint.dev/latest/docs/rust/slint_build/), [Slint 1.18.1 package](https://crates.io/crates/slint/1.18.1). The package declares `GPL-3.0-only`; a full dependency/distribution licensing audit remains required before release.

## UI structure and design language

The UI is a hand port of the Generals Online website theme (dark ground, tan accent, bevelled primary button, plates, radar) into Slint. No Slint std-widgets are used.

| Path | Contents |
|---|---|
| `ui/theme.slint` | `Theme` global: colour, tint and radar tokens, font family |
| `ui/types.slint` | `Candidate` (a detected game folder) and `DiagItem` (a diagnostics row) |
| `ui/state.slint` | `Diagnostics`, `ContentInfo` and `Prefs` globals for the Options tabs |
| `ui/components/` | `GoButton`, `Field`/`Select`/`Checkbox`, `Plate`/`StatusPill`/`Tag`/`KeyValue`/`ProgressBar`/`LiveDot`, `StepItem`/`TabItem`/`Segmented`, `Radar`, `Icon`, `Chrome`/`DragArea`/`WindowControls`/`ResizeFrame` (`window.slint`, the frameless window chrome), and in `settings.slint` `SettingRow` (as tall as its wrapped text, dims and locks with `enabled`) with `ToggleRow`/`DualRow`/`NumberRow`/`SliderRow`/`SelectRow`/`SegmentedRow`, and `NumberBox`/`Slider`/`SliderBox` for the settings pages |
| `ui/screens/` | `installer.slint` (stages 0-2), `launcher.slint` (stage 3 home), `options.slint` (launcher Options view and its action bar), `settings-tabs.slint` (Gameplay, Display, Audio, Social) |
| `ui/assets/` | Logo, mark, icon and hero poster copied from the website brand assets |
| `ui/assets/icons/` | The UI icons: [Lucide](https://lucide.dev) 1.64.0 (ISC) SVGs and the Discord symbol (Simple Icons 16.36.0, CC0); the `Icon` component draws them as one-colour masks. Source, licences and the Discord brand note: its `README.md` |

The launcher home follows the A10 mockup (`artifacts/ui-mockups/project/LauncherMc.dc.html`): title bar (centred window name, window controls), game rail (games, Options, tooltips) and tab bar, hero (the 320 px start-side panel with the logo, live pill, status list and notice area; the radar centred in the rest with its radial fade and the Generals Online van in its middle over a pulsing ring, patch notes card in the bottom end corner and the launcher update pill in the top end corner of the radar side) and the play bar (a three-column grid: client card with an upward channel menu, the 260×60 primary/progress button, the end-aligned update state title and one line under it: the progress detail, else the secondary link). Replays, Versions and the "recent versions" part of the picker menu are out of scope (placeholders are commented in `launcher.slint`). The window is frameless (`no-frame`); `src/window_ui.rs` wires the `Chrome` global to winit: drag, double-click maximise, edge resize, Minimise, and Close through the normal close request; Windows 11 rounded corners and the shadow are kept through window attributes. The setup screens use the same title bar controls. The storage note (shown with `--data-dir`) renders at the very bottom of the panel, wrapping.

`App` properties for the launcher stage: `launcher-view` (0 home, 1 options), `options-tab` (0 Gameplay ... 5 Troubleshooting; all six are populated) and `channel` (0 live, 1 test, saved through the `channel-changed` callback). Real facts arrive through `release-text`/`release-installed`, `anticheat-value`/`anticheat-warn`, `patch-value`/`patch-warn`, `runtime-value`/`runtime-warn` (the status list), `exe-text`/`exe-tone` and `patch-text`/`patch-tone`; game state through `game-running`, `play-text`, `can-play` and `has-test-client`; setup through `candidates` plus the `browse` and `pick-candidate` callbacks. `create-profile` keeps its prototype name and is now "Finish setup". The play bar is driven by `bar-title`/`bar-detail`, `progress` (the progress button; hidden below 0), `play-text`/`can-play` (the primary button), `secondary-text`/`secondary-enabled`/`cancel-available` with the `secondary-action` callback, `options-enabled`, and `patch-notes-available`/`patch-notes-release` with `open-patch-notes`; the notice area by `notice-tone`/`notice-icon`/`notice-title`/`notice-body`/`notice-action-text`/`notice-action-enabled` with the `notice-action` callback. All of it comes from the pure function `text::home_view` (state to bar title, bar line and notice, with unit tests for every state), which `main.rs` and the capture example both call; `main.rs` keeps what it needs in `Shared` (`home`, `eac_status`, `home_error`). The panel uses `has-stats`, `players-text`, `lobbies-text`, `lobbies` and `home-note`; Discord calls `open-discord`. **Patch notes switch.** `PATCH_NOTES_ENABLED` in `src/main_page.rs` (default `false`) hides the tab bar (Play is then the only page) and the home "What's new" card (`App.patch-notes-enabled`, which `main.rs` and the capture example set from it) and stops the launcher from probing the patch notes URLs; the code, the `Event::PatchNotes` reducer path and the catalog strings stay, and flipping the constant brings everything back. Players online and open lobbies are real; radar blip positions are decorative (fixed player hubs on land: North America, Eastern Europe, Brazil, East Asia, India, taken from dots of `ui/assets/world-dots.svg`; the radar is not mirrored in right-to-left languages, nor are they). Troubleshooting and Content & plugins are real: they read and write the `Diagnostics` and `ContentInfo` globals in `ui/state.slint` (rows, run state, integrity, folders, and their callbacks), wired in `src/options_ui.rs`. Gameplay, Display, Audio and Social read and write the `Prefs` global (`PrefValues` in `ui/types.slint`, edit callbacks keyed by the `Id` names of `settings::options`), wired in `src/prefs_ui.rs`; the controls report edits and show the value the model returns, so every rule lives in the model.

**Fonts.** One family for every UI language: "Noto Sans Launcher" (400, 600, 700), Noto Sans (Latin, Cyrillic) merged with Noto Sans Arabic by `ui/fonts/build_fonts.py` (Slint does not fall back between bundled families, so one merged family is the only way to get both scripts and the Latin runs inside Arabic text from bundled fonts). The files are in `ui/fonts/` under the SIL Open Font License 1.1 (`ui/fonts/OFL.txt`) and imported at the top of `ui/theme.slint`; details in `docs/LOCALIZATION.md`.

**Localization.** English, German, Russian and Arabic (Russian and Arabic are machine-drafted and need native review; Arabic runs right to left: the whole UI is mirrored, see "Right-to-left" in `docs/LOCALIZATION.md`). The UI texts are `@tr("English text")` in `ui/`; the texts the Rust side produces are `tr!` / `ntr!` (`src/i18n.rs`); both read the gettext catalogs in `i18n/`, which `build.rs` bundles into the executable. `cargo run --example i18n_extract` refreshes the template and the catalogs and `cargo test --test i18n_catalog` fails on a missing translation. See `docs/LOCALIZATION.md`.

Approximations: no backdrop blur (near-opaque header), no inset shadows (child rectangles), uppercase headings are written in the strings, and the radar sweep is drawn as recomputed path wedges only on the software renderer, which cannot rotate paths (GPU renderers rotate one static cached sweep layer; `Render.gpu` selects the variant, and the screenshots use the software one). The window opens at, and cannot shrink below, 960×600; larger windows stretch the hero and grow the radar. Elements without explicit `x`/`y` are centred by Slint, so full-width or full-height overlays pin their position explicitly.
