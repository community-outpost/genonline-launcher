# Generals Online launcher

The Windows launcher for [Generals Online](https://www.generals.online), a community online service for Command & Conquer Generals and Zero Hour. It finds your game, installs and updates the Generals Online clients, keeps itself up to date, sets up Easy Anti-Cheat and the Visual C++ runtime the game needs, edits the game settings and starts the game.

It is written in Rust with a [Slint](https://slint.dev) user interface. The interface is available in English, German, Russian and Arabic.

This is a community project. It is not affiliated with or endorsed by Electronic Arts. The game itself is required: you need your own copy of Command & Conquer Generals and Zero Hour.

## Download

Download the installer from <https://cdn.generals.online/genonline_setup.exe> and run it. The signed launcher is also the installer, updater and uninstaller, so no separate setup program exists. Once installed, it installs newer signed launcher releases by itself.

## System requirements

- Windows 7 SP1 or later, 32-bit or 64-bit. The launcher is a 32-bit program and runs on 64-bit Windows under WOW64.
- Easy Anti-Cheat needs a 64-bit Windows. On 32-bit Windows only the Generals Online anti-cheat provider is available.

## Build from source

You need:

- a current stable Rust toolchain
- the Microsoft C++ build tools, because the build embeds the application manifest

```powershell
cargo run -- --data-dir C:\Scratch\GenOnline
```

The build targets 32-bit Windows only (`.cargo/config.toml`, `i686-pc-windows-msvc`) and links the C runtime statically. A debug build is `target\i686-pc-windows-msvc\debug\genonline_launcher.exe`. The Windows 7 compatible release build needs a pinned nightly toolchain, see [`installer/README.md`](installer/README.md).

`--data-dir` keeps everything the launcher writes inside one scratch folder, so you can try it without touching your real settings:

| Real location | With `--data-dir D` |
|---|---|
| `%LOCALAPPDATA%\genonline\` | `D\LocalAppData\genonline\` |
| `Documents\Command and Conquer Generals Zero Hour Data\` | `D\Documents\Command and Conquer Generals Zero Hour Data\` |
| `HKCU\Software\GeneralsOnline\InstallPath` | `D\install-path.txt` |

Game detection always reads the real registry, Steam libraries and disks, but never writes to them.

> **Careful:** Play still starts the real game, and Install or Repair really changes the selected game folder. Use a copy of the game for that, and never point `--data-dir` at a game folder.

## Command line

| Option | Effect |
|---|---|
| `--data-dir <absolute folder>` | Keeps all launcher state in that folder (see above) |
| `--game zerohour\|generals` | Opens the window on that game |
| `--channel live\|test` | Picks that channel and saves it |
| `--play` | Starts the game once the home offers Play. Does nothing when the home offers Install. Asks before playing offline. |
| `--uninstall [--silent] [--delete-data]` | Uninstalls the launcher (see Uninstall) |

Any other argument goes to the game unchanged. `-win`, `-xres N` and `-yres N` also override the saved launch options.

When a launcher already runs for the same data folder, a second start brings its window to the front and passes `--play`, `--game`, `--channel` and the game arguments on to it, so shortcuts work either way. The request goes through `launcher-request.json` in the data folder and expires after 60 seconds.

```powershell
genonline_launcher.exe --game zerohour --channel test --play -win
```

The same exe also has internal modes that only the launcher starts itself: `--apply-jobs`, `--serve-jobs`, `--apply-update`, `--install-runtime`, `--recover-update`, `--apply-initial-game-setup` and `--replace-launcher`.

Environment variables for development:

| Variable | Use |
|---|---|
| `GENONLINE_LAUNCHER_FPS=1` | Logs the frame rate every two seconds (costs CPU) |
| `GENONLINE_LAUNCHER_SELF_UPDATE_URL=<manifest url>` | Tests the self-update against another server. Only works with `--data-dir`. |
| `GENONLINE_LAUNCHER_UPDATE_BASE=<url>` | Tests the Easy Anti-Cheat setup download against another server. Only works with `--data-dir`. |

## Where data lives

Everything below is in `%LOCALAPPDATA%\genonline\`:

| Path | Content |
|---|---|
| `genonline_launcher.exe` | The installed launcher |
| `settings.launcher.json` | Launcher state, profiles and the UI language |
| `settings.client.json` | The game's settings, read by the game at this fixed path |
| `<game>.install.json` | Installed releases per channel (beside the client folder, so it moves with it) |
| `state.json` | The launcher's small records, one key each under the name of the file it once was: the last feed check (`live-feed.json`, `test-off.json`), the community patch hashes, channels and picks, the legacy cleanup steps and the last reconciled `Options.ini` values. Only records the launcher process alone writes go here. An older record file is moved in when it is first read. |
| `run\` | Files handed from one process or start to the next: the single instance, a second start's options, a self-update's journal and result, a restart the helper asked for. Other processes write them, so each stays its own file. |
| `control-bar-pro.json`, `client-folder.<game>.txt` | Written by the elevated helper, and read by older launchers after a rollback, so they stay their own files |
| `logs\` | The launcher's log files, shared with the game |
| `<game>\versions\genonline_<game>@<release>\` | One complete client. Complete only once `.release.json` exists. |
| `<game>\versions\<pack>@<version>\` | One data pack, such as the community patch |
| `<game>\live\`, `<game>\test\` | A copy of the version each channel uses, at a path that never changes |
| `<game>\custom\` | Your own content. The launcher never touches it. |
| `<game>\replays\` | Clients and community patches downloaded for old replays. The last 3 played of each are kept. |

Both games keep their `Options.ini` in their Documents folder.

## Uninstall

Use Apps & features, or run `genonline_launcher.exe --uninstall`. It needs no administrator rights and removes the shortcuts, the Apps & features entry and the launcher exe. It never touches the game folders, the Documents data or the folder access grant. The data folder stays unless you tick the option or pass `--delete-data`. `--silent` asks nothing.

Exit codes: 0 done, 1 failed, 2 cancelled, 3 blocked by a running game, 4 refused by the safety check.

## Translations

The source language is English, and the English text is the message id. Russian and Arabic are machine drafts that still need a native review, so corrections are welcome.

1. Write the text in English: `@tr("...")` in `.slint` files (`{}` placeholders in order), `tr!` or `ntr!` from `src/text/i18n.rs` in Rust (named placeholders such as `{name}`). One message per sentence.
2. Run `cargo run --example i18n_extract` to update `i18n/genonline-launcher.pot` and the `.po` files.
3. Fill every empty `msgstr` in `i18n/<de|ru|ar>/LC_MESSAGES/genonline-launcher.po`. Plurals need 2 forms in German, 3 in Russian and 6 in Arabic.
4. `cargo test i18n_catalog` must pass. It fails on missing translations, changed placeholders and stray bidi characters.

Arabic runs right to left and the whole UI is mirrored. Lay out the UI with `Locale.start` and `Locale.end` (`ui/locale.slint`), never left and right. In Arabic text, wrap left-to-right runs in LRI and PDI (U+2066, U+2069); `tr!` does this for its placeholder values. Only values such as paths, versions and names may be elided, and they need a `// value` comment. The font, Launcher Sans, is IBM Plex Sans merged with IBM Plex Sans Arabic by `ui/fonts/build_fonts.py`, because Slint can't fall back between two bundled font families.

## Contributing

```powershell
cargo fmt --check
cargo clippy --all-targets --test slow -- -D warnings
cargo test
cargo test --test slow
```

- `cargo test` runs the unit tests and `tests/it` in under a minute.
- `cargo test --test slow` runs the slow suite: installer and uninstall flows, the self-update, network failovers, the legacy replay player, every home state in every language and the third-party notices. Run it before changing those areas.
- Tests use temporary folders only. They never start the real game or write to a real game folder or Documents.
- `cargo run --example capture -- <empty folder>` renders every screen to PNG files in all four languages, without opening a window.

The library holds everything except the window glue (`src/main.rs`, `src/gui/`), so it can be tested without a window. The Windows APIs sit behind small traits, so no test touches the real machine. The Slint interface, fonts and icons are in `ui/`, and the built-in configuration (hosts, keys, pinned downloads) is `config/updater.settings.json`.

Rules the code must keep:

- Never write, move or delete anything in `custom\`. Deleting never follows a junction or link.
- Nothing is written while any game is running: settings, installs, updates, repair and folder changes all wait.
- Pruning keeps 3 client versions per game and never removes a version a channel points at.
- The game always starts from `live\` or `test\`, never from `versions\`. Windows records a program's resolved path, and the firewall keys a player's "Allow" on it, so an update must not change that path. A switch or update copies the version to `live.new\` and renames it into place; a junction would resolve to the version's own folder. Older launchers' junctions become copies at the next start or Play. A Workbench plugin goes into the version and the channel is copied again.
- No executable may be the same file in two folders the game starts from, because Easy Anti-Cheat refuses that. Channel folders are copies, unchanged files between versions are hard links, and the client exe is always a copy.
- Downloads go to `<file>.gdl` on the same volume, are checked there, then moved into place in one step. `.release.json` is written last, and a channel is repointed only after its version is complete.
- Only a verified copy of the launcher in a fresh staging folder ever runs elevated. It takes paths and hashes from its own built-in configuration, never from its command line, and nothing elevated runs a file from a game folder. The folder write grant gives only `Users` Modify, only on the two game folders, and only on folders found through administrator-only registry records.
- `settings.client.json` is written through a temporary file and a rename. A damaged file is kept as `.bak`, a newer `schema_version` is never overwritten, and unknown keys are preserved.
- A failed or interrupted update is rolled back from its journal. A journal that can't be used is renamed, never deleted.

## Reporting security issues

Please do not open a public issue for a vulnerability. See [`SECURITY.md`](SECURITY.md) for how to report one privately and what is in scope.

## Maintainers

`Cargo.toml` `version` (CalVer `YYYY.MM.N`) is the one version number. It goes into the exe's version resource, the release file name and the self-update check.

- Release builds, signing, upload and the Windows 7 build: [`installer/README.md`](installer/README.md). Run `installer/release.ps1 -NoUpload` first, then without `-NoUpload`.
- The self-update is required. On the home, the launcher installs a newer signed release before any game update, repair or Play. It never asks for administrator rights for this and never runs while a game is running.
- Game content comes from a signed feed under `v1/` at `https://cdn.generals.online/`: `v1/channels/<live|test>/<game>.json` (pointer: `{format, release, manifest_sha256, sequence}`), `v1/releases/<game>/<release>/manifest.json` (every file with path, SHA-256 and size) and `v1/store/<sha256>` (one zstd-compressed file). Every JSON file has a `.minisig` made with a key listed in `delivery.content_keys` of `config/updater.settings.json`; with no key configured, nothing installs. A pointer with a lower `sequence` than the last one seen is refused, and one with a newer `format` asks for a newer launcher.
- Those paths carry the Windows client. The client of another platform has its pointers and manifests in its platform folder, `<os>-<arch>` as the self-update names platforms: `v1/channels/<live|test>/<platform>/<game>.json` and `v1/releases/<platform>/<game>/<release>/manifest.json`, with the objects shared in `v1/store/`. The platform profile names the folder (`ClientFeed`), and a launcher never reads another platform's client: no pointer in its folder means no release. `delivery.platforms.<platform>` of `config/updater.settings.json` can add hosts and keys for that client alone; they are tried before the common ones and sign nothing else.
- `cargo run --release --example publish -- --stage <client folder> --game zerohour --release <id> --out <bucket copy> --channel test --key <secret key file>` builds a release folder of the client of the system it runs on. The sequence goes up by one, and a release id is never published twice with different content. `publish keygen --out <name>` makes a content key (the key password comes from `GENONLINE_KEY_PASSWORD` or the terminal). `publish retail-media --retail <retail folder> --into <client folder>` copies retail media files in before the anti-cheat integrity tool runs; they are never published.
- `cargo run --release --example publish -- replays --game zerohour --out <bucket copy> --retail <unmodified game folder> --key <secret key file>` writes the signed `v1/replays/windows-i686/<game>.json`, which lets the launcher download the client and the community patch an old replay needs. Run it after every client or community patch release, and upload it last. It needs the manifests, the client exe, the baseline pack and the patch archive of each release it lists; entries that are no longer in the bucket copy stay until `--remove <release>` takes them off. Never delete a listed release from the bucket. Each client target has its own folder under `v1/replays/`, named as the self-update names platforms; a launcher reads only its own, and only `windows-i686` has clients.
- Upload `<bucket copy>\v1` in this order: `store/`, `releases/`, then the channel pointers. Test always follows the feed. Live follows it once `v1/channels/live/<game>.json` exists, so publishing that pointer releases live and deleting it rolls back.

## License

GPL-3.0-only, see [`LICENSE`](LICENSE). The bundled fonts are under the SIL Open Font License 1.1 and the icons under ISC and CC0, with details next to the files in `ui/fonts/` and `ui/assets/icons/`. The license agreement the launcher shows is [`resources/legal/EULA.md`](resources/legal/EULA.md).
