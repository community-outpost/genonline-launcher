# Client layout and launch contract (v3)

**The install layout of 2026-11-23 (live, test, versions, custom) replaces the flat game folder of the first version of this document.** Where a section below still says "the game folder is the client folder", read it as the channel folder `live\` or `test\` of the game folder.

This document reconciles the v2 launcher spec (`PATCH_FORMAT.md`, `LAUNCHER_LIFECYCLE.md`) with the client plan of 2026-11-21 (specs S4, S4b, S6 to S6e, S8 to S19 of `client-layout-and-data-plan.md` in the game repository). **Where they differ, this document wins.** Only new clients are supported: no compatibility code for old clients or servers and no migration of old files. Names in files and code use `genonline`, public text says Generals Online, environments are `live`, `test` and `dev`.

## What changes against v2

| v2 (PATCH_FORMAT, LIFECYCLE) | Now |
|---|---|
| `%LOCALAPPDATA%\GeneralsOnline\`, `GenOnlineLauncher.exe` | `%LOCALAPPDATA%\genonline\`, `genonline_launcher.exe` |
| `launcher.json` + `launcher-ui.json` | one `settings.launcher.json` (the UI state is its `ui` object) |
| `client.json` | `settings.client.json` (shared by both games, read by the game at a fixed path) |
| `Logs\` | `logs\`, shared with the game's logs; the game also writes `crashes\` |
| `client\<channel>\<game>\`, `current`, `store\`, `packs\`, `profiles\`, `index.json` | one game folder per game, `zerohour\` or `generals\`, with `live\`, `test\`, `versions\` and `custom\` (see Layout). The channel folders are the client folders and the EAC roots. No profiles, no depot |
| staging folders, `.partial` | every download is `<target>.gdl` next to the file it replaces (S15) |
| `-packs <profile file>` | `-settings <file or inline JSON>` overlay, and `data.include` / `data.exclude` in `settings.client.json` |
| channel is a client folder | a channel is only which release a player follows (a pointer, spec only below). The services are `network.environment` in `settings.client.json` |
| velopack-like channel and release key split | one content key (spec only below) |

The v2 code for the store, profiles and channel folders (`updater::v2`, `profiles`, `v2_home`) never went live and is **removed**. The delivery work below replaces it.

## Layout (S6b, S6c, S6d, S15, S16, install layout)

```
%LOCALAPPDATA%\genonline\
  genonline_launcher.exe
  settings.launcher.json     launcher state (merges launcher.json and launcher-ui.json)
  settings.client.json       the game's settings, both games, per user
  credentials.json           read by the game
  queue.json
  zerohour.install.json      the release each channel of the game points at (launcher state)
  logs\                      launcher and game logs
  crashes\                   written by the game
  zerohour\                  the game folder
    live\                    a junction to one client version of versions\, fixed path
      genonline_zerohour.exe, genonline_zerohour_protected.exe, EasyAntiCheat\, plugins\, mss32.dll ...
      data\  genonline_zerohour@<version>.gpk
    test\                    the same for the test channel, made when it is first installed
    versions\                owned by the launcher
      genonline_zerohour@<release>\   a whole client version: the full tree of its manifest
      community_patch@<version>\      a data pack: community_patch.gpk (installed by the launcher from the verified legacy file or the GitHub release until the feed carries packs)
    custom\                  owned by the player
  generals\                  the same for Generals
```

When the player picks a folder for a game (for example the retail folder) the game folder is `<picked>\genonline\` and everything of that game lives there. The state files stay in `%LOCALAPPDATA%\genonline\`, so a game folder holds no launcher state, and uninstall deletes only that folder.

- **`versions\` is the truth.** Every entry is a folder `<name>@<version>`: a client version `genonline_<game>@<release>` or a data pack `<name>@<version>`. File names inside carry no version. A client version is whole when its `.release.json` exists, which is written last. `versions\` can be rebuilt from the content hosts.
- **`live\` and `test\` are junctions.** Each is a directory junction to one client version folder of `versions\` (`junction`, made with the Windows reparse point API, no administrator rights, not `mklink`). The exe path of a channel never changes, so the per program settings of other tools hold across releases, and each channel folder is its own Easy Anti-Cheat root with its own catalog. A channel switch only points the junction at another version folder. Play starts the exe of the channel folder, and the plugins and the Easy Anti-Cheat folder it uses are the ones in it.
- **Why junctions, and no hard linked client exe.** Per file hard links between two channel folders fail: Windows shares the image section of one hard linked exe and keeps the first name it was mapped from, and the bootstrapper refuses it from any other path. Measured with the published Zero Hour client (rc.1-81), each root started as `<root>\genonline_zerohour_protected.exe -setCwd <retail> -win`: the first root started protected (result 301 in `anticheatlauncher.log`, five times), a second root of hard links to the same files failed with 210 "Failed to execute the game process" every time, also after a pause, while the plain exe of that root started fine without anti-cheat (`GetMappedFileName` on a start from `live\` said `test\`). A root with a copy of every file started (301), and so did a root with hard links for everything except a copy of `genonline_zerohour.exe`, with the protected exe, EOSSDK and plugin DLLs still shared with the first root. Two junctions to one complete client folder (`jlive`, `jtest`) both started protected (301) four times in any order: `GetMappedFileName` reports the real target folder for both, and `Process.Path` the junction path. So no exe file is ever one file in two folders a game starts from: a channel is a junction to a folder, never a folder of per file links, and between version folders (`versions::reusable_files`, `delivery::install`) every unchanged file is a hard link except the client exe (`Game::client_exe()`), which is always a copy.
- **`custom\` is the player's.** The launcher never writes, moves or deletes anything in it, and the cleanup of `.gdl` and `.old` leftovers skips it. It is shared by live and test, and profiles pick from it (see Custom and profiles).
- **One client at a time.** The launcher starts one client. Running live and test together is not a supported case.
- **No `.big` below `versions\` inside a retail folder.** Where the game folder is `<retail folder>\genonline\` the game would load any `.big` it finds, so an install refuses a release whose manifest lists one, and the launcher stores its own archives as `.gpk`.
- **Moving the game folder** moves the whole tree. Within a volume the hard links between versions stay, across volumes the copy writes each file out (which uses more space until the next update links the versions again). A junction names its folder by path, so after a move each channel is pointed again at the version it showed (`layout::move_game_folder`).
- **Deleting never follows a junction.** Everything that removes a channel folder removes the junction itself (`junction::remove`, `versions::point_channel`), the cleanup of `.gdl` and `.old` leftovers and the copy of a move skip it, and the uninstall removes it as a link. Pruning removes only version folders, and never one a channel points at (or is being pointed at), so a file the player dropped into `live\` (which lands in its version folder) stays as long as the channel shows that version. The place for the player's own content is `custom\`, which a version never owns.
- **Where junctions cannot be made** (FAT32, exFAT, many network shares) the version is copied into the channel folder, a marker file inside says which version it is, and the launcher logs it. The next switch removes the copy and makes a junction when it can.
- **No migration.** A flat install of the test client is reinstalled into this layout.

**Per game card (S6d).** Two questions. First, find the retail folder: detect it (Steam, EA App, registry), else Browse, validated by `W3DZH.big` (Zero Hour) or `INI.big` (Generals), a wrong folder is rejected. Then choose the install location: the default is AppData (no administrator), or inside the retail folder through the existing folder access job (`acl`, one UAC prompt). The two games are independent. Changing the location later is a move.

**Client folder (S4).** The game folders and their `<game>.install.json` live in the client folder, `%LOCALAPPDATA%\genonline` unless the player picked another one in Settings > Troubleshooting > Folders or on the setup Games step. The launcher's own files stay in `%LOCALAPPDATA%\genonline`, and `client-folder.txt` there names the picked folder (`AppPaths::client_root`). A move (`client_folder::move_to`) copies the game folders and install records into the new folder, compares the copied files and sizes, points the live and test views at the versions in the new place, records the new folder, and removes the old copy last. A failure before the record leaves the old folder in use and removes the partial copy, and a move that stopped starts again over its partial copy. The move refuses a folder inside a retail game folder, a drive root, the Windows folder, a folder with other files in it, a folder inside or around the current client folder, and a path through a link. It waits while a game runs, a client install runs or another move runs, and Play waits for it. While a game runs the Change buttons are greyed out with a line that says to close the game (S9), and so are the Troubleshooting repairs and installs. A running retail Generals or Zero Hour (`generals.exe` or `game.dat`) counts as a running game for every setting, Apply, install, update, repair, folder change and Play (S17). The home then shows a disabled Play with a line that names the retail game and no Stop, because Stop ends only Generals Online clients. Hard links between versions become separate copies. Uninstall does not remove a client folder outside `%LOCALAPPDATA%\genonline`.

**Installing and pointing a channel.** `delivery::install` writes the release into its own `versions\genonline_<game>@<release>\`, never into `live\` or `test\`. A file of the manifest that a kept version has with the same SHA-256 is linked from it (`versions::reusable_files`, checked against its hash first, so a damaged kept copy is downloaded instead), the client exe is copied from it, and only the other files are downloaded, the exe last. About 46 of 50 files are identical between two releases, so an update downloads little. The version folder is whole when its `.release.json` exists, which is written last. Then `versions::point_channel` makes a new junction under a temporary name (`live.new`) beside the channel folder, removes the old junction and renames the new one, so the exe path is the same before and after and the old version folder is untouched. A marker file `.channel-<live|test>.json` in the game folder names the target from the start to the end of that step, so a stop between the removal and the rename is found at the next start and finished from `versions\` with no network (`versions::repair_view`), before Play is allowed. A channel without its junction because the first install stopped is finished the same way.

**Kept versions.** The launcher keeps the versions that a channel points at (`<game>.install.json`), the ones a channel folder shows or is being pointed at, and the newest others, up to three client versions per game in all (`versions::KEPT`, counted across both channels). The rest are removed after a successful install (`versions::prune`), and a client version folder that is not whole goes with them. Data packs are not counted.

**Staging (S15).** A download is written to `<file>.gdl` on the same volume, its hash and signature are checked there, and the last step is one atomic replace (`MoveFileEx` with replace). A leftover `.gdl` is a partial download and resumes from its size. A running exe is renamed to `.old`, the `.gdl` is renamed into place and the `.old` is deleted at the next start. At start the launcher deletes stale `.gdl` and `.old` files. Nothing of the launcher ends in `.big`, a BIG data pack the launcher installs is stored under a `.gpk` name.

## Adopting a 2026.11.1 install

Launcher 2026.11.1 installed a game's client straight into its game folder and named the release in
`<local root>\<game>.release.json` ({"release", "sequence"}). Before the home reads its state, and
not while the game runs, the launcher adopts such a folder (`adopt`): it moves the client files
into `versions\genonline_<game>@<release>\` (through `<name>.adopt` and one rename, with an index
of their hashes), points the channel folder at it, writes `<game>.install.json` and removes the old
marker last. Nothing is downloaded or deleted; `custom\`, the layout's own folders and unfinished
downloads stay where they are, and a stop at any step is finished on the next start. The channel
is test, the only one that installed the new client in 2026.11.1, unless the launcher was on live
while `live-feed.json` listed the game. Easy Anti-Cheat's files move with the client, so the
channel folder is their root as for any install.

## Settings (S12, S13)

The launcher may write any ordinary key of `settings.client.json`, but only while the game is not running, with a temp file and a rename. The game preserves keys it does not know. The launcher writes `network.environment` (`live` or `test`), the `anticheat` and `transport` flags of the `genonline_eos` entry in the `plugins` list, `data.include` and `data.exclude`, and the retail folder per game. A file next to the exe is not used.

**Anti-cheat toggle (S12).** One toggle per user. On: the protected exe through the EAC Anti-Cheat Bootstrapper and `plugins = [{"name": "genonline_eos", "anticheat": true, "transport": true}]`. Off: the plain exe and no `anticheat` flag (`[{"name": "genonline_eos", "transport": true}]` with EOS P2P, else `[]`), the built in GenOnline Anti-Cheat runs. `plugins` is an ordered list of plugin objects: `name` is required, `anticheat` and `transport` default to false, every other key is that plugin's own settings. The first `anticheat` entry loads with its transport; without one, the first `transport` entry loads for transport only. The old object form loads no plugin, and the launcher replaces it on install, repair and the Options saves. At every start, unless the game runs, the launcher also rewrites `plugins` when it does not match the anti-cheat in `settings.json` and EOS P2P, and starts a Repair (once the launcher and game checks are done) when Easy Anti-Cheat or EOS P2P is on and `plugins\genonline_eos\` is missing. When the EAC service is not installed the launcher falls back to off for that launch and says so.

**Two Easy Anti-Cheat installs (live and test).** The system service (`%ProgramFiles(x86)%\EasyAntiCheat_EOS\EasyAntiCheat_EOS.exe`) is shared, but a product is not: `install`, `uninstall` and `verify-installation` take a product id and only change or answer for that product.

| | legacy client (live) | new clients (test) |
|---|---|---|
| Product id | `easy_anticheat.product_id` of the configuration (`fc1cc0d9...`) | `productid` of `<game folder>\EasyAntiCheat\Settings.json` (`6a6ba716...`, both games) |
| Folder | the retail folder | the channel folder, `<game folder>\live` or `<game folder>\test` |
| Setup | `EasyAntiCheat_EOS_Setup.exe` in the retail folder, else the installed service or the cached download | `<game folder>\EasyAntiCheat\EasyAntiCheat_EOS_Setup.exe`, else the installed service |
| Starts | `EAC_LaunchGeneralsOnline.exe` | `genonline_<game>_protected.exe` |
| Plugins | `<retail folder>\plugins\easyanticheat` | `<channel folder>\plugins\genonline_eos` |
| Preference | `settings.json` `plugins.anticheat` in Documents | `settings.client.json` `plugins.anticheat` |

`LauncherState::anticheat_folder` is the folder of the client that Play runs (the channel folder of the new client, only while the channel follows the new feed), and `EacService::product_for` takes the product from that folder. So the status, Install and Repair of the home and Options, the provider and plugin checks and the launch fallback all concern the client of the rail and its own product, and a new client left in a game folder does not show on live. The launcher never uninstalls a product, and nothing it writes for one client lies in the other's folder or settings file. The anti-cheat switch is one preference per user (S12), written to both files in each file's own format. Setup's Easy Anti-Cheat step registers the legacy product only, because the new clients do not exist yet when Setup runs. Whether Easy Anti-Cheat accepts two roots of one product id (`live\` and `test\`) at once is not verified yet. The fallback would be one channel folder switched in place. After Install of a new client the home looks at its own product and offers Install Easy Anti-Cheat, one UAC prompt, when it is not registered. A launch whose product is not registered starts without protection and says so.

## Launch (S6e, S14)

`<game folder>\<live or test>\genonline_<game>.exe`, or `genonline_<game>_protected.exe` when anticheat is on, with `-setCwd <retail folder>` (the game otherwise resets its working directory to the exe folder). The bootstrapper forwards all arguments. `-settings <file or inline JSON>` is a per launch overlay on `settings.client.json`: objects merge, arrays replace, the flag may repeat, and a launch with an overlay never saves the file. The launcher quotes an inline value with CRT rules. Old replays and extra instances use it.

## Data packs (S4, S4b, S17)

The baseline `genonline_<game>@<version>.gpk` ships with the client in its `data\` folder, so it is a file of the channel folder. Every other pack is a folder `<name>@<version>` of `versions\` with its archive `<name>.gpk` inside (`datapacks::pack_archive`), and so are the community patch and the packs of added sources. `data.include` is an ordered list of absolute paths, first listed wins, and the launcher writes it in this order: user packs, the baseline, the community patch. A pack that is not listed does not load. A version never changes once written, so an update adds the new folder beside the old one and rewrites `data.include`. The launcher deletes unreferenced pack folders and baselines but keeps the previous one until the next launch. `data.exclude` holds patterns that hide loose files and game folder archives.

## Custom and profiles (S6, S7)

`<game folder>\custom\` holds the player's own content: pack files (`.gpk`, `.big`) and folders of loose files. A **profile** is a name, an ordered list of entries of `custom\` (first listed wins) and the patterns it excludes. Profiles are per game, shared by live and test, and stored in `settings.launcher.json` under `profiles.<game>` as `{ "active": "<id>", "list": [ { "id", "name", "entries": ["look.gpk", "loose~maps"], "exclude": ["<pattern>"] } ] }` (`profiles`). An entry is one plain name of `custom\`, never a path. The built-in profile `unmodded` has no entries and no patterns, always exists and cannot be changed, removed or replaced, and it is the active one when none is chosen or the chosen one is gone. Settings and replays are not kept per profile.

Before Play, `LauncherState::write_client_settings` writes `data.include` and `data.exclude` of `settings.client.json` from the active profile: its entries first, in order, then the default data packs (the baseline of the client folder, then the community patch). The game reads a loose folder entry as a folder of loose files. An entry that is no longer in `custom\` is skipped, named in the result (`profiles::Resolved::missing`, logged at Play), and never made. A session with a profile that has entries or patterns is modded (`Profile::is_modded`), and the log says so. `data.include` and `data.exclude` are now written from the profile only, so entries added to `data.include` by hand are replaced at the next Play.

`profiles::list_custom` lists the top level of `custom\` for a profile to pick from. The launcher never writes, moves or deletes anything in `custom\`, and listing does not create it. Inside a retail folder the game loads every `.big` it finds, so `profiles::big_files` reports the `.big` files of `custom\` and `profiles::gpk_name` gives the `.gpk` name to offer. The rename itself is the player's decision and is not done by the launcher.

## Exe metadata (S19)

The installed build is read from the exe version resource (`GetFileVersionInfo`): the numeric product version `YYYY.M.P.0` is the release, the strings `GenOnlineChannel` (`live`, `test`, `dev`), `GenOnlineBaselineDataPack`, `GitCommit`, `GitReleaseTag` and the string `ProductVersion` (`2026.11.0-dev+sha`).

## Spec only

### Replays (S18)

The replay header carries the version, the exe CRC and the INI CRC. The launcher maps version and exe CRC to a release, then finds the data pack set whose INI CRC equals the header's with the existing engine (`inicheck::engine::compute`, `INI_CHECK.md`). Fast path: the release manifest lists known pack sets with their precomputed INI CRC, keyed by the retail archive fingerprint. Fallback: compute locally over the player's retail files plus each candidate set, narrowed by the build. No match: that version is not available. The old build is taken from `versions\` when it is kept, else downloaded there, and started from its folder unprotected with a `-settings` overlay that names the pack versions. Open: the engine models the community patch as a `.big` inserted by base name, its source order has to follow the `data.include` mount order, and retail locales differ so there is one entry per retail fingerprint.

### Delivery and trust (S8 to S10)

- **Bucket.** A Cloudflare R2 bucket behind our own domain: `channels/<live|test>/<game>.json` (a small pointer: release id, manifest hash, monotonic version, mandatory data pack floors), `releases/<game>/<id>/manifest.json` and `.minisig`, `store/<sha256>` (zstd objects, cached forever). Releases are never deleted. Test is whatever the test pointer names, live is promoted by copying it after an approval.
- **Keys.** Authenticode, the EAC catalog key (Epic's), and one content key (minisign) that signs manifests, pointers and launcher updates. The launcher keeps its self update flow but verifies against the content key, with a pinned `next` key for rotation. The channel, release and updater key split and the publisher registry go away.
- **Sources (S10).** The community patch is a default source pinned in the signed client manifest (key, pack name, compatible range, floor). A user adds a source by URL or by a `genonline://add-source?url=` link. The launcher fetches `source.json` over HTTPS without cross origin redirects, shows publisher, host and key fingerprint, and pins the key on confirmation (trust on first use, a key change needs a cross signed `next` key or a new prompt). Data only (no exe, dll, asi, sys), names namespaced by source, size limits, nothing activates until the user enables it, labelled modded.

## Delivery format 1 (built: `delivery`)

Everything is under `v1/` of the content hosts (`content_sources.base_urls`). Every JSON document has a `<name>.minisig` beside it, signed by a content key (`delivery.content_keys`, the base64 of a minisign public key file, the current one and the pinned next one). With no key configured nothing installs.

- `v1/channels/<live|test>/<game>.json`: `{ "format": 1, "release": "<id>", "manifest_sha256": "<hex>", "sequence": <n> }`. A signed pointer with a higher `format` is not an error of the check: the home shows "A newer launcher is needed" and offers only "Play offline" until the launcher updates (`DeliveryError::Unsupported`).
- `v1/releases/<game>/<release>/manifest.json`: `{ "format": 1, "game": "zerohour", "release": "<id>", "files": [ { "path": "data/x.gpk", "sha256": "<hex of the file>", "size": <bytes of the file> } ] }`. Paths are relative, `/` separated and plain file names. The manifest lists the client exe and every other file of the game folder, the baseline pack included.
- `v1/store/<sha256>`: the file as one zstd frame.

`delivery::install` follows the pointer, refuses one whose `sequence` is below the floor of that channel, checks both signatures and that the manifest hash is the pointer's, then fills the version folder: a file that is current stays, a file a kept version has is linked, every other file is written as `<file>.gdl`, checked for size and hash and renamed into place, the client exe last. The compressed object arrives in `<file>.gdl.part` first. A dropped connection or a cancel keeps it, and the next install asks for the rest with an HTTP `Range` request. Only a `206` whose `Content-Range` starts at the kept size continues it, any other answer downloads the whole object again. A continued file that fails its hash is downloaded once more from zero. The folder gets its index last. Nothing outside the version folder is touched. The release each channel points at is `<client folder>\<game>.install.json` (`versions::State`: release and sequence per channel), beside the other state files. Sequences are only compared within one channel, so switching to a channel whose pointer has a lower number than the other channel's is fine, and the floor of a channel is its own last sequence. A channel's entry replaces the old `<game>.release.json`, which had no channel and refused such a switch. Not built: a free space check, and the publisher.

**Settings page, one global set.** The settings are global: the page shows one value per setting and Apply writes it to every place a client reads it. The values shown come from the client that Play starts (`LauncherState::runs_new_client`: the new client file, else the legacy one), so a first run shows what that client uses. Apply writes `settings.json` (legacy client, `Documents\Command and Conquer Generals Zero Hour Data\GeneralsOnlineData\`), `%LOCALAPPDATA%\genonline\settings.client.json` (both games and both channels read this one file), the Options.ini of Zero Hour and, when its folder exists, the Options.ini of Generals (`Documents\Command and Conquer Generals Data\`). Each file is changed key by key: the other keys, comments, line endings and key order stay, a damaged `settings.client.json` is set aside as `.bak`, and a newer `schema_version` is refused. A setting that only one client reads is written only where it applies. The launcher itself writes `plugins.*`, `data.*` and `network.environment` in `settings.client.json`.

**Shared game options.** Zero Hour and Generals share their Options.ini keys. The launcher reconciles both files at start, when its window gets focus, after a game exits and when the settings file poll sees a change, never while a Generals Online client or retail Generals or Zero Hour runs, or while the process list cannot be read: a key changed in either file is carried to the other. `%LOCALAPPDATA%\genonline\options.reconciled.json` remembers the values of the last reconciliation, so it tells which game changed a key. When both changed it, or there is no snapshot yet, the file written last wins. An open settings page without unsaved edits then shows the files again. Apply writes only the Options.ini keys whose value differs from the file the page read, and when a game changed one of those keys while the page was open, Apply names the keys and writes nothing. The next Apply overwrites them.

| Setting | settings.client.json | settings.json | Options.ini |
|---|---|---|---|
| Max camera height (lobby host) | `camera.max_height_only_when_lobby_host` | `camera.max_height_only_when_lobby_host` | |
| Min camera height | `camera.min_height` | `camera.min_height` | |
| Camera movement | | `camera.move_speed_ratio` (fixed 1.6) | `ScrollFactor` (10 to 1000, slider 10 to 145) |
| Chat fade out seconds | `chat.duration_seconds_until_fade_out` | same | |
| Chat filter (Off, Extreme only, Standard, Strict) | `chat.filter_level` (`off`, `extreme`, `standard`, `strict`, Standard when missing or unknown), also read and written when the page shows the legacy client | | |
| Limit framerate, FPS limit | `render.limit_framerate`, `render.fps_limit` | same | |
| Eight friend and request notifications | `social.notification_*` | same | |
| Observer stats and notification font size, three notification flags | `observer.stats_font_size`, `notification_font_size`, `notification_special_power_usage`, `notification_special_power_purchase`, `notification_milestone` | | `ObserverStatsFontSize`, `ObserverNotificationFontSize`, `ObserverNotificationSpecialPowerUsage`, `ObserverNotificationSpecialPowerPurchase`, `ObserverNotificationMilestone` |
| Resolution | | | `Resolution` (and `launcher.json` for the launch arguments) |
| Windowed | | | `launcher.json` (`-win`) |
| Everything else on the page (scrolling, cursor lock, replays, retaliation, mouse options, player observer, money per minute, graphics, audio, fonts, gamma, JPEG quality, transition speed) | | | the matching Options.ini key (`ini::SETTINGS`) |
| HTTP version, alternative endpoint (from the connection probe) | | `network.http_version`, `network.use_alternative_endpoint` | |

Not shown yet and left as they are: `camera.rotate_factor`, `pitch_factor`, `zoom_factor`, `render.adaptive_quality`, `ui.style`, `social.presence_status`, `media.legacy`, `debug.verbose_logging`, `network.server`, `network.proxy`, `maps.favourites`, and the legacy only `render.stats_overlay` and `data_packs`.

**Bucket hosts.** The bucket of delivery format 1 is read from `delivery.base_urls` (now `https://cdn.generals.online/`, the Cloudflare R2 bucket `online-generals-cdn`), tried in order. The legacy `content_sources.base_urls` stay as they are and serve only the legacy manifest and zip, so a host that does not serve `v1/` never sits in the delivery list.

**Publishing (`publish`, `examples/publish.rs`).** The publisher turns the finished stage folder of one game into a local copy of the bucket and uploads nothing:

```
cargo run --release --example publish -- --stage <stage folder> --game zerohour --release <id> --out <bucket copy> --channel test --key <secret key file>
```

The release id is a tag or a `git describe` string. The pointer's `sequence` is the current one plus one (1 for a new channel), or `--sequence N`, and a value that is not above the current one is refused. A release id is never rewritten with different content. The pointer is written last. Without `--key` nothing is signed. The key password is read from `GENONLINE_KEY_PASSWORD` or asked on the terminal, and neither it nor the key is printed. With 1Password the reference form keeps it out of sight: set `GENONLINE_KEY_PASSWORD` to an `op://<vault>/<item>/password` reference and start the publisher as `op run -- cargo run --release --example publish -- ...`, so `op` fills in the password for that process only. `publish keygen --out <name>` writes `<name>.key` (encrypted) and `<name>.pub` and prints the public key for `delivery.content_keys`. Uploading `<bucket copy>\v1` is a separate step.

**Retail Miles and Bink files (`retail_media`).** Easy Anti-Cheat accepts only modules below the game folder that the integrity catalog covers, and the catalog holds one hash per path. The retail `mss32.dll`, `binkw32.dll` and `MSS\*` cannot be redistributed, and the stores ship the same builds with and without an Authenticode signature (Steam Zero Hour unsigned, Steam Generals and both EA App games signed). The launcher reduces each retail PE file to a canonical form (`retail_media::canonical`): everything before the certificate table, or the whole file when there is none, padded with zero bytes to a multiple of 8, with the security data directory and the optional header checksum set to 0. Zero bytes are never trimmed. The 11 canonical SHA-256 hashes are pinned once for both games (`retail_media::known_files`, measured on Steam and EA App installs of both games). Install and update of a new client (`spawn_game_install`) read the retail files, never modify them, write the canonical files into the version folder before anything is downloaded (`mss32.dll` and `binkw32.dll` beside the exe, the providers in `MSS\`, lower case names), because the catalog of that version covers them, and the channel folder links them like every other file and stop with a message that names the file, its canonical SHA-256 and the known versions when a hash is unknown or a file is missing. Nothing is written unless all 11 check out, and a damaged or missing copy is written again by the next install or update. The publisher leaves these files out of a release (`retail_media::is_retail_media`: the two DLLs and anything below `MSS/`) and names each one it left out. To make the catalog cover them, write them into each stage folder before `anticheat_integritytool` runs: `cargo run --release --example publish -- retail-media --retail <retail game folder> --into <stage folder>`. Never change them afterwards.

**Two clients, two places.** The live channel serves the legacy Zero Hour client: it installs into the retail folder through the elevated helper (`updater`) and its exe is `GeneralsOnlineZH*.exe`. The test channel serves the new clients through `delivery` into `versions\` of `layout::game_folder` and shows them in its `test\` folder, with no administrator rights. The test channel always follows the new feed. The live channel of a game follows it only once `v1/channels/live/<game>.json` is published and signed, and runs the legacy client until then (Generals has no legacy client, so it offers nothing on live). Publishing the live pointer is the release of live, deleting it is the rollback, and no launcher release is needed for either.

At start the launcher asks for the live pointer of both games (`delivery::resolve_live`): the file is there, so the new feed. The bucket says 404 on every content host, so the legacy feed. Any other answer, such as no network or a bad signature, keeps the last answer, which is stored in `%LOCALAPPDATA%\genonline\live-feed.json`. The launcher asks again after each game exit or install, so a running launcher follows a switch then. A game on the new feed hides the legacy game update and does not wait for it. A player who still has only the legacy client in the retail folder then sees Install on the home, the legacy files stay where they are, and a new launcher release is needed only to stop publishing the legacy `manifest.json`, which old launchers still read.

## Implementation status

Built (modules `layout`, `datapacks`, `exemeta`, `settings::client`, `process::plan_game_launch`):

- Names and paths: `genonline_launcher.exe`, `%LOCALAPPDATA%\genonline\`, `logs\`, `settings.client.json`, one `settings.launcher.json` (the UI state is its `ui` object, other keys round trip).
- Game folders per game, the card steps (`layout::card_step`), `.gdl` commit and leftover cleanup (`layout::commit_download`, `remove_leftovers`).
- Writers for `network.environment`, the `genonline_eos` flags in the `plugins` list (off is an empty list), `data.include`, `data.exclude` and any ordinary key, refused while the game runs.
- The launch plan: `-setCwd`, repeated `-settings`, protected or plain exe, fallback flag when the EAC service is missing. `-packs` and the profile file are gone from the launch.
- Data pack names, the `data.include` order and the cleanup that keeps the previous version.
- The exe version resource reader.

Also built: Generals has its own home and launch (`LauncherState.game` is the rail's game and `game_dir` its retail folder), Play writes `network.environment` and `data.include` first (`LauncherState::write_client_settings`, the baseline version comes from the exe resource), the home release is the exe's, and `layout::move_game_folder` moves an install between the two locations.

Also built: the delivery client (`delivery`, format above) and the Install button. With a content key in `delivery.content_keys` the channel selector is offered, the test channel follows the new clients (`LauncherState::delivery`, `client_installed`, `can_install_client`), and a game on the test channel without its client shows Install on its home. A game that has its client asks the test pointer at every home refresh (`delivery::latest`) and, when the sequence is newer than the marker's or there is no marker, shows an Update notice. Update runs the same install, which writes only the files that differ, and Play stays available.

The launcher asks the pointer again every 20 s while it is open, when its window gets the focus and when the network comes back, with the `ETag` or `Last-Modified` of the last answer, so an unchanged pointer is a 304. A new client update is never required. "Automatically update the game" (Options, `auto_update` of `settings.launcher.json`, on by default) installs a found update by itself. A Play click during a check waits for it, at most 10 s, then starts the game, or installs the update found first when the setting is on. While a game runs the checks go on and nothing is downloaded, the result shows after the exit and the automatic install starts then. A failed check keeps Play and shows "Could not check for updates", the next check tries again. Install writes into `%LOCALAPPDATA%\genonline\<game>\` (no administrator, no retail folder access) with a progress bar and Cancel, as described under Layout. On the live channel Zero Hour keeps the legacy client and its pipeline in the retail folder, a new client left in a game folder is not started, and Generals offers nothing. With no content key the launcher behaves as before.

Also built (install layout): `layout` channel, `versions` and `custom` folders, `junction` (create, target, remove), `delivery::install` into `versions\`, `versions` (index, state per channel, hard link between versions and a copy of the client exe, `point_channel` with its marker and the copy fallback, `repair_view`, `prune` to three, `reusable_files`), the retail Miles and Bink files in the version folder, data packs as folders, and the refusal of a `.big` below `versions\` inside a retail folder. Also built: profiles (`profiles`, `LauncherState::{profiles, set_active_profile, apply_profile}`), the `custom\` listing, `data.include` and `data.exclude` from the active profile, and the `.big` report. Not built: the page for profiles (the list of `custom\`, creating and ordering profiles, the modded label on the home and the note for a missing entry, the rename offer for a `.big`), and replays from kept versions. Not tested: the Windows Firewall rule when the exe runs through a junction (the rule is per program path, and the path is the junction's), antivirus behaviour with a junction in the game folder, the copy fallback on a non-NTFS drive, and a protected start through the launcher (the measurements above were made by hand with the bootstrapper).

Not built: the Slint card for S6d and its folder access step (Install uses the AppData location, the move exists as code), `.gdl` staging in the launcher self update (it keeps the replacing copy in `%TEMP%\genonline-launcher-<version>\`, which does not need the running exe renamed) and in the legacy game file download (the pipeline into the retail folder), the publisher, the content key and the bucket content, replays, the rest of delivery and trust.
