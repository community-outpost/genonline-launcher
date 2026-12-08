# Generals Online launcher

The Windows launcher for [Generals Online](https://www.generals.online), the online service for Command & Conquer Generals and Zero Hour. It finds the game, installs and updates the Generals Online clients, keeps itself up to date, manages Easy Anti-Cheat and the Visual C++ runtime the game needs, edits the game settings and starts the game.

It is written in Rust with a [Slint](https://slint.dev) user interface, and it runs on Windows 7 and later as a 32-bit program. The interface is available in English, German, Russian and Arabic.

## Build and run

You need:

- the Rust toolchain (Slint 1.18.1 needs Rust 1.92 or newer)
- the Microsoft C++ build tools, because the build embeds the application manifest

```powershell
cargo run -- --data-dir D:\Scratch\GenOnline
```

`--data-dir` keeps everything the launcher writes inside one scratch folder, so you can try it without touching your real settings. Without it the launcher uses the real locations.

| Real location | With `--data-dir D` |
|---|---|
| `%LOCALAPPDATA%\genonline\` | `D\LocalAppData\genonline\` |
| `Documents\Command and Conquer Generals Zero Hour Data\` | `D\Documents\Command and Conquer Generals Zero Hour Data\` |
| `HKCU\Software\GeneralsOnline\InstallPath` | `D\install-path.txt` |

Game detection always reads the real registry, Steam libraries and disks, but never writes to them.

> **Careful:** Play still starts the real game, and Install or Repair really changes the selected game folder. Use a copy of the game for that, and never point `--data-dir` at a game folder.

The build targets 32-bit Windows only (`.cargo/config.toml`) and links the C runtime statically, so no Visual C++ runtime is needed for the launcher itself. A debug build is `target\i686-pc-windows-msvc\debug\genonline_launcher.exe`.

## Command line

| Switch | Effect |
|---|---|
| `--data-dir <absolute folder>` | Keeps all launcher state in that folder (see above) |
| `--game zerohour\|generals` | Opens the window on that game |
| `--channel live\|test` | Picks that channel and saves it |
| `--play` | Starts the game once the home offers Play. Does nothing when the home offers Install. Asks before playing offline. |
| `--uninstall [--silent] [--delete-data]` | Uninstalls the launcher (see Uninstall) |

Any other argument goes to the game unchanged. `-win`, `-xres N` and `-yres N` also override the saved launch options.

When a launcher already runs for the same data folder, a second start brings its window to the front and passes these options on to it (through `launcher-request.json` in the data folder, dropped after 60 seconds), so `--play`, `--game`, `--channel` and game arguments work from a shortcut either way.

Example: `genonline_launcher.exe --game zerohour --channel test -settings "D:\Mods\mymod.json"`.

The same exe also has internal modes that only the launcher itself starts: `--apply-jobs`, `--serve-jobs`, `--apply-update`, `--install-runtime`, `--recover-update`, `--apply-initial-game-setup` and `--replace-launcher`.

## Environment variables

| Variable | Use |
|---|---|
| `GENONLINE_LAUNCHER_RENDERER=femtovg-wgpu\|software` | Forces a renderer |
| `WGPU_BACKEND=dx12\|vulkan` | Forces the GPU backend |
| `GENONLINE_LAUNCHER_FPS=1` | Logs the frame rate every two seconds (costs CPU) |
| `GENONLINE_LAUNCHER_SELF_UPDATE_URL=<manifest url>` | Tests the self-update against another server. Only works with `--data-dir`. |
| `GENONLINE_LAUNCHER_UPDATE_BASE=<url>` | Tests the Easy Anti-Cheat setup download against another server. Only works with `--data-dir`. |
| `GENONLINE_KEY_PASSWORD` | Password of the content key for the publisher |

The launcher draws with FemtoVG on wgpu (Direct3D 12 or Vulkan). Without a working GPU, and always before Windows 10, it falls back to Slint's software renderer. The log names the renderer in use (`[Renderer]`).

## Tests

```powershell
cargo fmt --check
cargo clippy --all-targets --test slow -- -D warnings
cargo test
cargo test --test slow
```

- `cargo test` runs the unit tests and `tests/it` in under a minute.
- `cargo test --test slow` runs the slow suite: installer and uninstall flows, the self-update, network failovers, every home state in every language and the third-party notices. Run it before committing changes in those areas.
- Tests use temporary folders only. They never start the real game or write to a real game folder or Documents.
- `cargo run --example capture -- <empty folder>` renders every screen to PNG files, in all four languages, without opening a window.

## Releasing the launcher

`Cargo.toml` `version` (CalVer `YYYY.MM.N`) is the one version number. It goes into the exe's version resource, the release file name and the self-update check.

```powershell
pwsh -File installer/release.ps1 -NoUpload
pwsh -File installer/release.ps1
```

The first run builds and signs without uploading. The second uploads.

The release build:
- targets `i686-win7-windows-msvc` with the pinned nightly toolchain
- is Authenticode-signed (Certum) and minisign-signed for the self-update
- uploads to the R2 bucket `online-generals-cdn` under `launcher/`

Upload order: the versioned exe first, then the stable `genonline_launcher.exe`, and the manifest `installer-release.json` last.

The steps, keys, toolchain and Windows 7 checks are in [`installer/README.md`](installer/README.md).

The self-update is required. On the home, the launcher installs a newer signed release before any game update, repair or Play. It never asks for administrator rights for this, and never runs while a game is running.

## Publishing game content

The new clients come from a signed feed under `v1/` at `https://cdn.generals.online/`:

| Path | Content |
|---|---|
| `v1/channels/<live\|test>/<game>.json` | Channel pointer: `{format, release, manifest_sha256, sequence}` |
| `v1/releases/<game>/<release>/manifest.json` | Release manifest: every file with its path, SHA-256 and size |
| `v1/store/<sha256>` | One zstd-compressed file |

- Every JSON file has a `.minisig` signature next to it. It is made with a key listed in `delivery.content_keys` of `config/updater.settings.json`. With no key configured, nothing installs.
- A pointer whose `sequence` is lower than the last one seen on that channel is refused.
- A pointer with a newer `format` asks the player for a newer launcher.

Build a release folder locally:

```powershell
cargo run --release --example publish -- --stage <client folder> --game zerohour --release <id> --out <bucket copy> --channel test --key <secret key file>
```

- The sequence goes up by one automatically.
- A release id is never published twice with different content.
- `publish keygen --out <name>` makes a new content key.
- `publish retail-media --retail <retail folder> --into <client folder>` copies the retail media files into a client folder before the anti-cheat integrity tool runs. The publisher never publishes those files, because they can't be redistributed. The launcher writes its own known-good copies.

Upload `<bucket copy>\v1` by hand, in this order:
1. `store/`
2. `releases/`
3. the channel pointers, last

**Live and test.** Test always follows the feed. Live follows it once `v1/channels/live/<game>.json` is published. Until then, live offers no client. Publishing the live pointer releases live; deleting it rolls back.

## Where things live

Everything below is in `%LOCALAPPDATA%\genonline\`:

| Path | Content |
|---|---|
| `genonline_launcher.exe` | The installed launcher |
| `settings.launcher.json` | Launcher state, profiles and the UI language |
| `settings.client.json` | The game's settings, read by the game at this fixed path |
| `<game>.install.json`, `live-feed.json` | Installed releases per channel and the last live feed check |
| `logs\` | The launcher's log files, shared with the game |
| `<game>\versions\genonline_<game>@<release>\` | One complete client. Complete only once `.release.json` exists. |
| `<game>\versions\<pack>@<version>\` | One data pack, such as the community patch |
| `<game>\live\`, `<game>\test\` | Junctions to the version each channel uses |
| `<game>\custom\` | The player's own content |

Both games keep their `Options.ini` in their Documents folder.

## Rules the code must keep

**Player data and running games**
- Never write, move or delete anything in `custom\`.
- Deleting never follows a junction or link.
- Pruning keeps 3 client versions per game and never removes a version a channel points at.
- Nothing is written while any game is running: settings, installs, updates, repair and folder changes all wait.

**Files and downloads**
- No executable may be the same file in two folders the game starts from, because Easy Anti-Cheat refuses that. Channels are junctions. Between versions, unchanged files are hard links, but the client exe is always a copy.
- Downloads go to `<file>.gdl` on the same volume. They are checked there, then moved into place in one step.
- `.release.json` is written last, and a channel is repointed only after its version is complete.

**Elevation**
- Only a verified copy of the launcher in a fresh staging folder ever runs elevated. It takes paths and hashes from its own built-in configuration, never from its command line.
- Nothing elevated runs a file from a game folder.
- The folder write grant gives only `Users` Modify, only on the two game folders, and only on folders found through administrator-only registry records.

**Settings and recovery**
- `settings.client.json` is written through a temporary file and a rename. A damaged file is kept as `.bak`, a newer `schema_version` is never overwritten, and unknown keys are preserved.
- An update that fails or is interrupted is rolled back from its journal. A journal that can't be used is renamed, never deleted.

## Uninstall

`--uninstall` runs without administrator rights. It removes:
- the shortcuts
- the Apps & features entry
- the launcher exe

It never touches the game folders, the Documents data or the folder access grant.

The data folder stays unless you tick the option or pass `--delete-data`. `--silent` asks nothing.

Exit codes:

| Code | Meaning |
|---|---|
| 0 | Done |
| 1 | Failed |
| 2 | Cancelled |
| 3 | Blocked by a running game |
| 4 | Refused by the safety check |

## Translations

The source language is English, and the English text is the message id. Russian and Arabic are machine drafts that still need a native review.

**To add or change a text:**
1. Write it in English:
   - in `.slint` files: `@tr("...")`, with `{}` placeholders in order
   - in Rust: `tr!` or `ntr!` from `src/text/i18n.rs`, with named placeholders such as `{name}`
   - one message per sentence
2. Run `cargo run --example i18n_extract` to update `i18n/genonline-launcher.pot` and the `.po` files.
3. Fill every empty `msgstr` in `i18n/<de|ru|ar>/LC_MESSAGES/genonline-launcher.po`. Plurals need 2 forms in German, 3 in Russian and 6 in Arabic.
4. `cargo test i18n_catalog` must pass. It fails on missing translations, changed placeholders and stray bidi characters.

**Arabic runs right to left**, so the whole UI is mirrored:
- Lay out the UI with logical terms (`Locale.start` and `Locale.end` in `ui/locale.slint`), never with left and right.
- In Arabic text, wrap left-to-right runs in LRI and PDI (U+2066, U+2069). `tr!` does this for its placeholder values.
- Only values such as paths, versions and names may be elided, and they need a `// value` comment. A test checks this.

The font is IBM Plex Sans merged with IBM Plex Sans Arabic into one family. `ui/fonts/build_fonts.py` builds it, because Slint can't fall back between two bundled font families.

## Code layout

| Path | Content |
|---|---|
| `src/main.rs`, `src/gui/` | Window setup and the glue between the UI and the library |
| `src/launcher/` | Setup, the home state, install, self-update, uninstall |
| `src/game/` | Game detection, client versions, folders, launching, the community patch |
| `src/delivery/` | The signed content feed and its publisher |
| `src/updater/` | The elevated helper, the runtime and Easy Anti-Cheat downloads and the self-update |
| `src/anticheat/` | Easy Anti-Cheat |
| `src/settings/` | `Options.ini`, `settings.json`, `settings.client.json` and the Options pages |
| `src/inicheck/` | The INI checksum check and its fix |
| `src/content/` | Maps, replays and the content library |
| `src/diagnostics/`, `src/online/` | Network checks and the stats API |
| `src/platform/` | Windows APIs: files, registry, processes, links |
| `src/text/` | Texts and translations |
| `ui/` | The Slint interface, fonts and icons |
| `config/updater.settings.json` | Built-in configuration: hosts, keys, pinned downloads |
| `installer/` | Release scripts and public keys |
| `examples/` | The publisher, the screenshot renderer and test tools |
| `tests/` | Integration tests (`it`) and the slow suite (`slow`) |

The library holds everything except the window glue, so it can be tested without a window. The Windows APIs sit behind small traits, so no test touches the real machine.

## License

GPL-3.0-only, see [`LICENSE`](LICENSE). The bundled fonts are under the SIL Open Font License 1.1 and the icons under ISC and CC0, with details next to the files in `ui/fonts/` and `ui/assets/icons/`. The license agreement, privacy policy and terms the launcher shows are in `resources/legal/`.
