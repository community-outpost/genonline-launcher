# Content patch format v2 (proposal)

> **Superseded in part (2026-11-21):** the store, profiles, channel folders and `-packs` described here never shipped and are removed. [`CLIENT_LAYOUT.md`](CLIENT_LAYOUT.md) is the layout and launch contract.

**Status: Draft, revision 3 (2026-11-08; settings and profiles revised 2026-11-11), for
review.** Nothing here is implemented. It replaces the single zip plus `manifest.json`
described in [`PATCH_PACKAGING.md`](PATCH_PACKAGING.md), which stays as the legacy format during
the transition.

Revision 2 replaced the single `data` component with **data packs** that each live in their own
folder, added user packs, mod setups (now profiles), structured patch notes, replay playback per pack and a
GenHub export, and relaxed signing: signatures are required only for the game client and the
channel pointer.

Revision 3 moves everything Generals Online owns out of the retail game folder. The launcher, the
client, the packs and the settings files live under `%LOCALAPPDATA%`; the retail game folder is
read only; the Documents data folder keeps only the player's own data (`Options.ini`, maps,
saves, replays, screenshots). Content updates no longer need elevation, Live and Test install side
by side, and replays run an old client folder directly. It also proposes the settings files,
profiles and starting through the launcher (6.8).

## Summary

Game content is split into one **client** component (the game executable, its DLLs and the
anti-cheat files) and any number of **data packs** (INI, `.big`
archives, maps, interface art). Each has its own **release manifests**: a complete file list
`{path, size, sha256}`. File bodies are fetched once, by hash.

- The **client** installs into `%LOCALAPPDATA%\GeneralsOnline\client\<channel>\<game>\`, one
  fixed folder per channel and game, replaced as a whole on update. It runs with the retail game folder as its working
  directory, so the engine still finds the retail archives. Its release manifests must be signed.
- **Packs** install into their own folders under `%LOCALAPPDATA%\GeneralsOnline\packs\`, one
  complete, read-only folder per release, and switch atomically: a pack update never patches files
  in place, so there are no add or remove lists. **Map packs** are the exception: their maps are
  copied into the player's Maps folder in Documents (3.5).
- **Nothing is written to the retail game folder** and no content update needs elevation. The
  elevated helper remains only for the Visual C++ runtime, the Easy Anti-Cheat service and a
  one-time cleanup of legacy files (13.1).
- A signed **channel pointer** per channel and game (`live/zerohour.json`,
  `test/generals.json`) names one client release and the
  official packs (`generals_online`, `community_patch`) by the SHA-256 of their manifests. Only
  what the pointer names can be mandatory, and the pointer's hashes authenticate the official
  pack manifests, which therefore need no signature of their own.
- **User packs** come from URLs players add. They sit in the user tier above the official packs,
  can declare a **base** pack and version range so they keep receiving the base's updates while
  overriding it, and can **exclude** files from the tiers below.
- What a pack does decides where it lives in the launcher: packs that leave the online CRC
  unchanged (maps, interface packs such as Control Bar Pro) are global and always on, in
  **Options > Content & plugins**; packs that change it (gameplay mods) are combined into
  **profiles** in the **Mods** tab.
- Release manifests carry structured **patch notes**, shown on the launcher's Patch notes tab.

```text
 channels/live/zerohour.json (+.minisig)        signed by the channel key: REQUIRED
   |  client:  {id, sha256 of manifest}
   |  packs:   [{name, id, sha256, mandatory}]
   v
 releases/zerohour/client/<id>.json (+.minisig)        signed by the release key: REQUIRED
 releases/zerohour/pack/<name>/<id>.json (+.minisig?)  official: pinned by the pointer's sha256
   files: [{path, size, sha256}], notes, crc    user packs: signature optional
   |
   v
 objects/<aa>/<sha256>.zst                      one per distinct file body
   |
   +--> client: %LOCALAPPDATA%\GeneralsOnline\client\<channel>\<game>\ (fixed folder, swapped)
   +--> packs:  %LOCALAPPDATA%\GeneralsOnline\packs\<game>\<name>\<id>\ (one folder per release)
   +--> maps:   <Documents data>\Maps\<map>\                           (map packs only, copied)
```

## 1. Goals and non-goals

Goals:

- Ship the client and each pack independently. Every update the pointer names is mandatory; the
  installed set starts only when the update server is unreachable (decision 1).
- Live and test channels (decision 2).
- Old releases stay available locally at low cost, for replay playback (decision 3).
- Health check against the expected INI CRC and exe CRC (decision 4).
- Authenticity by signature where code runs: a CDN or mirror compromise cannot install code.
- Packs are simple to reason about: one folder per release, replaced as a whole, never patched.
- Players and modders can add their own packs and combine them, without breaking the official
  setup that online play needs.
- Patch notes inside the launcher, per component, available before an update downloads.
- The retail game folder stays untouched: no Generals Online file is written there, so
  uninstalling, store "verify files" and other tools never conflict with the launcher.
- No elevation for any content update.

Non-goals (v1):

- Binary deltas or chunking inside a file (whole-file objects; see 4.1).
- A server-side API. Everything is static files on the existing content bases.
- Protecting against local administrators or malware already running as the user.
- Code in packs: no pack may ship or replace an executable, a DLL or the anti-cheat.
- The launcher's own release (`selfupdate.rs`: the signed `GenOnlineLauncher.exe` and its
  `installer-release.json` manifest, LAUNCHER_LIFECYCLE §6), which keeps its format.

## 2. Terminology

| Term | Meaning |
|---|---|
| **component** | The `client`, or one pack (`pack/<name>`). A disjoint set of paths with its own releases. |
| **client** | The game executable, its DLLs and the Easy Anti-Cheat files. Installed in a client folder. Not to be confused with the Live/Test choice in the UI. |
| **client folder** | `%LOCALAPPDATA%\GeneralsOnline\client\live\` or `client\test\`: the client release a channel runs, at a path that never changes. |
| **retail game folder** | The player's Zero Hour install (Steam, EA app, CD). Read only for the launcher; the client runs with it as working directory. |
| **Documents data folder** | `Documents\Command and Conquer Generals Zero Hour Data\`: the player's `Options.ini`, maps, saves, replays and screenshots. |
| **pack** | A named set of game data (`generals_online`, `community_patch`, a map pack, a mod). Installed in its own folder, one folder per release. |
| **official pack** | A pack named in a channel pointer: today `generals_online` and `community_patch`. The only packs that can be mandatory. |
| **user pack** | A pack a player added by URL. Never mandatory. |
| **pack kind** | `map`, `interface` or `gameplay`, decided by the launcher from the pack's contents (3.3). |
| **tier** | The load order of the game's data layer: `user` (highest), `generals_online`, `community_patch`, retail (lowest). A higher tier wins each file. |
| **base** | A pack (and version range) a user pack was made for. |
| **exclude** | Paths a pack hides from the tiers below it while it is active. |
| **variant** | One of several mutually exclusive file sets in a pack, chosen by the launcher (for example Control Bar Pro's resolution). |
| **option** | An optional file set in a pack the player can turn on (for example "Hide IP"). |
| **profile** | A named combination of the client channel and gameplay packs in order. "Generals Online (official)" and "Test" are built in. Picked above Play, edited on the Mods tab. |
| **channel** | `live`, `test` or `dev` (shown as "Live", "Test"). Each channel has one pointer per game. |
| **game** | `zerohour` or `generals`: the game a pointer, a client folder and the packs are for. |
| **release** | One immutable version of one component, named by an **id**, unique per component and never reused. |
| **release manifest** | The JSON describing a release: its full file list, expected CRCs and notes. |
| **pointer** | The signed `channels/<channel>/<game>.json` naming one client release and the official pack releases. |
| **release folder** | `packs\<game>\<name>\<id>\` or `client\<channel>\releases\<game>\<id>\`, a complete, read-only copy of one release. |
| **object** | A file body stored by the sha256 of its uncompressed bytes, zstd-compressed on the CDN. |
| **exe file CRC-32** | IEEE CRC-32 of the client exe (`genonline_zerohour.exe`, `GeneralsOnlineZH_60.exe` before the rename); what the server gate `execrc_60` compares. |
| **game exe CRC** | `GlobalData::generateExeCRC`: the game's own CRC over the exe bytes, `TheVersion` number and the two `.scb` scripts as resolved through the data layer. Recorded in replays and compared by the lobby. |
| **INI CRC** | The `XferCRC` the engine accumulates while loading the INI directories in `GameEngine::init`. Recorded in replays and compared by the lobby. |

## 3. Components, packs and where they live

### 3.1 The client

Scope (logical paths, case-insensitive, normalized `/`):

| Paths | Why |
|---|---|
| `*.exe`, `*.dll` in the install root | The executable and what it loads. |
| `EasyAntiCheat/**`, `plugins/genonline_eos/**` (with `EOSSDK-Win32-Shipping.dll`), `plugins/easyanticheat/**` and `plugins/goanticheat/**` (before the rename), `EasyAntiCheat_EOS_Setup.exe` | Tied to the exe build; the existing `easyanticheat` conditional group (either plugin folder) and `ignore_archive_paths` keep applying. Zero Hour, Generals and the shared files (such as `plugins/genonline_eos/`) ship as separate packages (decided by the user, 2026-11-14). |
| `*.txt` in the install root whose name holds `license` or `notice` (`LICENSE-GPL3.txt`, `THIRD_PARTY_NOTICES.txt`, `audio-libraries-NOTICE.txt`, `ffmpeg-LICENSE.txt`, `openal-soft-LICENSE.txt`, `openal-soft-pffft-LICENSE.txt`, `discord-rpc-LICENSE.txt`, `IBMPlex-LICENSE.txt`); the texts under `EasyAntiCheat/Licenses/` are already covered above | The license and notice texts of the code the client ships (GPL and LGPL texts included) travel with that code. Other root `.txt` files stay pack paths. |

The client lives outside the retail game folder, one fixed folder per channel and game
(agreed by the user with the release session, 2026-11-17):

```text
%LOCALAPPDATA%\GeneralsOnline\client\
  live\
    zerohour\          the Zero Hour client Live runs: genonline_zerohour_protected.exe (EAC
                       launcher), genonline_zerohour.exe, DLLs, EasyAntiCheat\,
                       plugins\genonline_eos\ (with deployment.json)
    zerohour.json      {"id":"250101_QFE2","manifest_sha256":"<manifest sha256>"}
    generals\          the Generals client of Live, genonline_generals*.exe
    generals.json
    .zerohour-new\     an update being built (6.3)
    releases\
      zerohour\<id>\   earlier Zero Hour releases of Live, read-only, for replays and rollback (7.2)
      generals\<id>\
  test\                the Test channel, side by side, same layout
  dev\
```

- The record and the staging folder sit next to the client folder inside `client\<channel>\`, so
  the swap is a rename within one folder. Earlier releases are kept per channel and game, so a
  rollback on one channel never takes a folder another channel kept under the same release id.
- The folder of a channel and game never moves. The Windows Firewall rule, and the trust antivirus and
  anti-cheat software keep per executable, are tied to the exe's full path, so a new path per
  release would ask again after every update.
- An update builds the complete new release next to it and swaps by renaming (6.3). There are no
  in-place patches and no deletion lists.
- `Data/Scripts/SkirmishScripts.scb` and `MultiplayerScripts.scb` are not client files. Generals
  Online uses the retail copies, which feed the **game exe CRC**; the health check verifies their
  retail hashes (8). Packs can replace or exclude them (3.4).
- The client is started with `-setCwd "<retail game folder>"` (6.8), so the engine loads the
  retail archives from there as if it were installed in it. The option comes from
  TheSuperHackers (6.8); the Generals Online client gets it with its next upstream merge.

### 3.2 Packs

Each pack lives in its own folder under the launcher's data folder, on the same volume as the
client folders, per game (`zerohour\`, `generals\`): packs are per game (6.8), and the two games'
pointers may name the same pack and release id for different content. Shown for Zero Hour:

```text
%LOCALAPPDATA%\GeneralsOnline\packs\zerohour\
  generals_online\
    250103\            complete, read-only release folder
    250102\            kept for replays and rollback (7.2)
    current.json       {"id":"250103","sha256":"<manifest sha256>"}
  community_patch\
    1.0.2\
    current.json
  user\
    <source id>\       one folder per user pack source (4.2)
      <release id>\
      current.json
  maps\<name>.json     what a map pack copied into the Documents Maps folder (3.5)
```

The hard-link store that release folders link from is shared with the client (7.1).

- A release folder holds the release's files at their logical paths, nothing else, and is never
  modified after it is complete. Files are marked read-only.
- An update writes the new release into a new folder, verifies every file, then replaces
  `current.json` atomically. An interrupted update leaves the old folder and `current.json`
  untouched; rollback is pointing `current.json` back.
- The game never sees these folders directly by path guessing: the launcher writes each active
  pack's current folder, tier, order and excludes into the active profile's pack list file
  (`profiles\<id>.json`, passed with `-packs`, 6.8), and the game's data layer loads
  them in tier order. Nothing is copied into the retail game folder.
- Pack scope: any data path except the client scope of 3.1. A pack may ship its own
  `Data/Scripts/SkirmishScripts.scb` and `MultiplayerScripts.scb` (3.4). A pack manifest
  that lists `*.exe`, `*.dll`, `*.asi`, anti-cheat files or any path that escapes its folder is
  rejected.

**Implemented (phase B2):** `updater::v2::packs` for the official packs (`AppPaths::pack_folders`,
below the `--data-dir` sandbox when one is active). The client scope a pack may neither ship nor
exclude is, case-insensitively: a file whose extension is `exe`, `dll`, `asi`, `sys`, `drv`,
`ocx`, `cpl`, `scr`, `com`, `msi`, `bat`, `cmd`, `ps1`, `vbs` or `lnk` at any depth; anything
below a top-level `plugins/`; any path component starting with `easyanticheat` or `eossdk`; the
launcher's identity files `.genonline-release.json` and `.genonline-pack.json`. A wildcard or a
character Windows forbids in a name is refused too, and so is a component shaped like an 8.3
short name (`PLUGIN~1`, `SKIRMI~1.SCB`), which could alias a client folder or file. The check runs when the manifest is parsed
(the check of 6.1 then fails as invalid) and again before an install downloads anything. A
release folder is `packs\<game>\<name>\<id>\` for the plain choice (no variant, no option on)
and `packs\<game>\<name>\<id>+<12 hex>\` otherwise, the hex being the start of the SHA-256 of the chosen
variant and sorted options, so another choice of the same release gets its own folder.
`current.json` holds `{"id", "sha256", "folder", "variant", "options"}`. Phase B3 keys the folders
by game (`PackFolders::new` takes the pointer's game), so the same pack name and id for both games
never share a folder or `current.json`. Not built: `user\`, `maps\` and the profile pack list.

### 3.3 Pack kinds

The launcher classifies every pack release from its **contents**, never from what its manifest
claims:

| Kind | Rule | Where it lives in the launcher | Active |
|---|---|---|---|
| `map` | Every file is under `Maps/<map>/` (the `.map`, its preview, `map.ini` and string files, which the game loads only with that map), and the pack excludes nothing | Options > Content & plugins, Maps; installed into the Documents Maps folder (3.5) | Always, in every profile, online included |
| `interface` | Leaves the INI CRC and the game exe CRC unchanged (computed by the launcher, 8) and excludes nothing that affects them; for example Control Bar Pro | Options > Content & plugins, Interface | Always, in every profile, online included |
| `gameplay` | Anything else: changes INI data, ships or excludes the `.scb` scripts, or changes the CRC in any other way | The Mods tab, inside profiles | Only in the profiles that include it; labelled "Modded lobbies only" |

A pack whose manifest declares `"kind": "interface"` but changes a CRC is treated as `gameplay`
and the player is told why. Official packs are always active in every setup and are not
classified.

### 3.4 Overrides and excludes

- Tier order, lowest to highest: retail, `community_patch`, `generals_online`, global user packs
  (maps and interface, in the order shown in Content & plugins), then the gameplay packs of the
  active profile in their profile order. A higher tier wins each file.
- `exclude` (5.2) hides paths from everything below the pack in the stack (lower tiers and
  earlier packs of its own tier, 9.2) while the pack is active, like an overlay "whiteout". The
  files stay on disk; turning the pack off brings them back. Only `generals_online` and `user`
  packs may exclude (decided by the user, 2026-11-14). Mods that cannot run
  with the retail `.scb` scripts exclude them, or ship their own, which win by tier.
- `exclude` never applies to the client scope: a pack cannot disable the executable, a DLL or the
  anti-cheat.
- Exclusion is done by the game's data layer from the per-tier exclude lists the launcher writes;
  the launcher cannot hide a loose client file without changing signed files (open question 9).

### 3.5 Map packs and player data

Maps, saves, replays and screenshots are the player's and stay global, in the Documents data
folder, where the game and other tools already look for them. A map pack therefore does not use
a release folder at load time; its maps are copied into the player's Maps folder:

- Each map of the pack goes to `<Documents data>\Maps\<map>\`, copied (Documents may be on another
  volume, and the player may edit or delete maps with other tools).
- `packs\maps\<name>.json` records which map folders the pack owns and the hash of every file it
  wrote. An update replaces only folders it owns whose files are still unchanged; removing the pack
  deletes only those.
- A map folder that already exists and the pack does not own is never overwritten: it is skipped
  and listed in Content & plugins ("3 maps skipped: a map with that name already exists").
- A map file the player changed is left alone and reported, never overwritten silently.

Other user data is not touched by the launcher at all, except `Options.ini`, which the launcher
reads and writes on the player's behalf as today.

## 4. Distribution

### 4.1 Official content bases

Each v2 content base (`content_sources.v2_base_urls`, today `https://cdn.generals.online/`, the R2
bucket `online-generals-cdn`) serves the same tree. Only the v2 check and download read that list;
the legacy `manifest.json` and zip stay on the legacy bases (`content_sources.base_urls`), which
the v2 updater never reads, and no legacy lookup goes to a v2 base:

```text
<base>/v2/channels/<channel>/<game>.json      <game>.json.minisig   no-cache, max 64 KiB
                                              (live/zerohour.json, test/generals.json, ...)
<base>/v2/releases/<game>/client/<id>.json        <id>.json.minisig     immutable, max 16 MiB
<base>/v2/releases/<game>/client/index.json       index.json.minisig    no-cache
<base>/v2/releases/<game>/pack/<name>/<id>.json   (signature optional)  immutable, max 16 MiB
<base>/v2/releases/<game>/pack/<name>/index.json  (signature optional)  no-cache
<base>/v2/objects/<aa>/<sha256>.zst                                     immutable, shared by games
<legacy base>/manifest.json, <legacy base>/GeneralsOnline_portable_<id>.zip   legacy, unchanged
```

- `<aa>` is the first two hex digits of the lowercase `sha256`. Hex is lowercase in all v2 files
  and compared case-insensitively.
- `<game>` is `zerohour` or `generals`, the game of the pointer that names the release. Release
  manifests are per game; objects are shared by both games, so an identical file body is stored
  once.
- No official file contains a URL to content. Every URL is `<base>` plus a path derived from ids
  and hashes, so the same-origin rule (as in `selfupdate.rs`: https, no credentials, query or
  fragment, no redirects) holds by construction. Notes may contain one https link for "Full
  patch notes" (5.3); the launcher opens it in the browser only.
- Mirrors: pointers and client manifests are signed, official pack manifests are pinned by the
  pointer and objects are hash-addressed, so any file may come from any configured base, with
  fallback per request as today.
- Publishing order: objects, then release manifests and indexes, then the pointer (and the
  legacy `manifest.json`) last.

**Implemented (publisher, T1):** the check fetches `v2/releases/<game>/client/<id>.json` (+
`.minisig`) and `v2/releases/<game>/pack/<name>/<id>.json` (+ optional `.minisig`) for the
pointer's game; objects stay at `v2/objects/<aa>/<sha256>.zst`. Indexes are not read yet.
The publisher (10) writes this tree, without indexes, into a publish folder.

### 4.2 User pack sources

- A player adds a pack by the https URL of its **pack index** (`index.json`, 5.5). The index's
  folder is the source's base: manifests are fetched from `<folder>/<id>.json`, objects from
  `<folder>/objects/<aa>/<sha256>.zst`. Same caps and same-origin rules as official content.
- Each source gets a local id (`user/<source id>`, a short hash of its URL) so two packs named
  alike cannot collide.
- A source is checked for updates on launcher start and every 6 hours while open; failures
  disable nothing that is installed (6.6).

### 4.3 Objects and compression

- One object per distinct uncompressed file body; `sha256` is over the uncompressed bytes, so
  the identity is independent of compression level. Objects are zstd frames (level 19,
  `--long=27`, with the content size in the frame header).
- Whole-file objects, including large `.big` archives: a one-line INI change inside a 300 MB
  `.big` re-downloads that archive. Acceptable while releases are infrequent.
- Future extension, without a format break: an optional `delta` hint per file
  (`{"from": <sha256>, "object": "deltas/<from>-<to>.zst"}`, `zstd --patch-from`), or
  content-defined chunking. Decide once real release history shows how much of a `.big` changes
  per release.

## 5. JSON schemas

All v2 JSON files are UTF-8, case-sensitive keys, unknown keys ignored, `format` checked first. A
`format` the launcher does not know means "launcher update required" (6.7). Times are RFC 3339
UTC. A signature, where present, is a detached minisign signature (`<file>.minisig`) over the
file's exact bytes; there is no JSON canonicalization.

### 5.1 Client release manifest (signature required)

```json
{
  "format": 2,
  "type": "release",
  "component": "client",
  "game": "zerohour",
  "id": "250101_QFE2",
  "created": "2026-10-29T12:00:00Z",
  "min_launcher": "2.1.0",
  "crc": { "exe_file_crc32": "6F3A01C2", "game_exe": "1A2B3C4D" },
  "data_formats": [6, 7],
  "notes": { "...": "5.3" },
  "files": [
    { "path": "genonline_zerohour.exe", "size": 9437184, "zsize": 3801233, "sha256": "9f2c...e1" },
    { "path": "GameNetworkingSockets.dll", "size": 1843200, "zsize": 702113, "sha256": "41aa...07" }
  ]
}
```

| Field | Rule |
|---|---|
| `type`, `component`, `id` | Must equal what the pointer (or index) asked for, so a signed file cannot be served in place of another. |
| `game` | Required: `zerohour` or `generals`, the game of the pointer that names it. A missing, unknown or other game is invalid. |
| `min_launcher` | Lowest launcher version that may apply it; higher than ours means 6.7. |
| `crc` | Hex, 8 digits. `game_exe` is supplied by the game build (it needs the compiled-in version number); `exe_file_crc32` is computed by the packer. |
| `data_formats` | The INI format levels this client can load; see 5.2 `data_format`. |
| `files` | The complete file list, in the client scope (3.1), including `genonline_<game>.exe`. Paths pass `extract::checked_name` and are unique case-insensitively. `size` is the uncompressed size, `zsize` the object size. |
| `notes` | Structured notes (5.3), optional. |

**Implemented (phase B1):** `min_launcher` is `MAJOR.MINOR.PATCH[.REVISION]`, decimal parts of at
most 65535 (`2.1.0`, `2.1.0.3`). A version this launcher cannot read but that is still
version-shaped (decimal parts separated by dots, optionally followed by `-` or `+` and a suffix of
letters, digits, `.` and `-`: `2.1.0-beta`, `99999.0.0`, `1.1`) is compared by its numeric parts:
above this launcher it is "launcher too old" (6.7), otherwise the manifest is invalid; anything
else is invalid. File paths also refuse Windows device names (`CON`, `PRN`, `AUX`, `NUL`,
`CONIN$`, `CONOUT$`, `COM0`-`COM9`, `LPT0`-`LPT9`, superscript digits included, with or without
an extension) in any component, and components ending with a dot or a space; uniqueness compares
the names Windows uses (trailing dots and spaces stripped, case-insensitive). `zsize` is at most
`size + size / 128 + 1024`, a non-empty file needs a non-empty object, and a release lists at
most 16 GiB of files. The pointer's `stack_crc` values must be 8 hex digits and
`legacy_identity` a safe token (letters, digits, `_`, `-`, `.`).

**Implemented (publisher, T1):** `game` is required and must be the pointer's game. Every file
must be in the client scope that 3.2 keeps out of packs (`packs::client_scope`: executable code,
`plugins/`, the anti-cheat files), and the list must hold `genonline_<game>.exe` (compared as
Windows compares names); otherwise the manifest is invalid. The publisher enforces the same rules.

### 5.2 Pack release manifest (signature optional)

```json
{
  "format": 2,
  "type": "release",
  "component": "pack/community_patch",
  "game": "zerohour",
  "id": "1.0.2",
  "created": "2026-11-20T12:00:00Z",
  "name": "Community patch",
  "author": "Community patch team",
  "kind": "gameplay",
  "data_format": 7,
  "crc": { "ini": "81FB5632" },
  "base": { "pack": "generals_online", "versions": ">=250101" },
  "exclude": [],
  "variants": [],
  "options": [],
  "notes": { "...": "5.3" },
  "files": [
    { "path": "GeneralsOnlineGameData/500_900_CommunityPatch_CoreINI.big", "size": 1048576,
      "zsize": 401233, "sha256": "aa01...9c" }
  ]
}
```

A Control Bar Pro style interface pack with variants and options:

```json
{
  "format": 2, "type": "release", "component": "pack/controlbarpro", "game": "zerohour",
  "id": "1.2",
  "name": "Control Bar Pro", "kind": "interface",
  "files": [ { "path": "340_ControlBarProZH.big", "size": 0, "zsize": 0, "sha256": "..." } ],
  "variants": [
    { "id": "1080", "label": "1080p", "fits": { "min_height": 1000, "max_height": 1299 },
      "files": [ { "path": "340_ControlBarPro1080ZH.big", "size": 0, "zsize": 0, "sha256": "..." } ] },
    { "id": "1440", "label": "1440p", "fits": { "min_height": 1300, "max_height": 1799 },
      "files": [ { "path": "340_ControlBarPro1440ZH.big", "size": 0, "zsize": 0, "sha256": "..." } ] }
  ],
  "options": [
    { "id": "hide_ip", "label": "Hide IP", "default": false,
      "files": [ { "path": "339_ControlBarProHideIpZH.big", "size": 0, "zsize": 0, "sha256": "..." } ] }
  ]
}
```

| Field | Rule |
|---|---|
| `component` | `pack/<name>`; for a user pack the launcher prefixes its source id. Must match the index or pointer entry. |
| `game` | Required for an official pack: `zerohour` or `generals`, the game of the pointer that names it. A missing, unknown or other game is invalid. |
| `name`, `author` | Shown in the launcher. |
| `kind` | A hint only; the launcher classifies (3.3). |
| `data_format` | The INI format level this pack was written for. A pack is usable only with a client whose `data_formats` lists it. |
| `crc.ini` | Official packs: the INI CRC of the official stack up to and including this pack, as computed by the packer. User packs: optional. |
| `base` | Optional. `pack` names an official pack or another user pack source; `versions` is a range over release ids (`>=`, `<`, `,` for and; ids compare numerically where both are numeric, else as strings). When the installed base leaves the range the pack stays installed but is turned off, with the reason shown, until a compatible release of it appears. |
| `exclude` | Paths (exact, or `dir/**`) hidden from lower tiers while the pack is active (3.4). |
| `variants` | Mutually exclusive file sets; the launcher picks exactly one. `fits` matches the game resolution from Options > Display (`min_height`/`max_height`, inclusive); if none fits, the nearest by height. A variant can also be pinned by the player. |
| `options` | Optional file sets the player turns on; `default` is the initial state. |
| `files` | The files always in the release. `files`, every variant's and every option's files together must be unique case-insensitively and lie in pack scope (3.2). |

**Implemented (phase B2):** `parse_pack` refuses a release whose paths leave the pack scope (3.2),
an `exclude` on any official pack but `generals_online` (entries are exact paths or `dir/**`,
under the same path rules), variant or option ids that are not safe names or repeat (ignoring
case), and a `fits` with `min_height` above `max_height`. `packs::select` picks the variant: a
pinned id that exists wins; else the first whose `fits` holds the height; else the nearest by
height (the first on a tie; a variant without `fits` only when none has one); a release with
variants always gets one. Options are the player's choice, else `default`; unknown ids are
ignored.

**Implemented (publisher, T1):** an official pack manifest's `game` is required and must be the
pointer's game. `patch_pack pack` (10) writes it, and `exclude`, `variants` and `options` only when
given; it does not write `name`, `author`, `kind`, `crc`, `base` or `notes` yet.

### 5.3 Notes

Notes are part of the manifest, so they are as authentic as the release and arrive before any
file downloads.

```json
"notes": {
  "title": "Community patch 1.0.2",
  "date": "2026-11-20",
  "summary": "Balance pass for China and GLA.",
  "sections": [
    { "heading": "Balance", "items": ["Overlord cost raised to 2200.", "..."] },
    { "heading": "Fixes", "items": ["..."] }
  ],
  "url": "https://playgenerals.online/patchnotes/cp-1.0.2"
}
```

- Plain text only: no HTML, no Markdown. At most 32 sections, 64 items per section, 500
  characters per item, 64 KiB per `notes` object.
- `url` is optional, https only, and opened in the browser as "Full patch notes".
- A release without `notes` shows its title from the index and "No notes for this release".

### 5.4 Channel pointer (signature required)

```json
{
  "format": 2,
  "type": "channel",
  "channel": "live",
  "game": "zerohour",
  "sequence": 1042,
  "created": "2026-11-20T12:00:00Z",
  "expires": "2027-02-18T12:00:00Z",
  "client": { "id": "250101_QFE2", "sha256": "c0ff...ee" },
  "packs": [
    { "name": "generals_online", "id": "250103", "sha256": "beef...42", "mandatory": true },
    { "name": "community_patch", "id": "1.0.2",  "sha256": "aa55...01", "mandatory": true }
  ],
  "stack_crc": { "ini": "81FB5632", "game_exe": "1A2B3C4D" },
  "legacy_identity": "250214"
}
```

- There is one pointer per channel and game, served as `v2/channels/<channel>/<game>.json`, each
  with its own client, packs, `stack_crc`, `sequence` and `expires`. `game` is `zerohour` or
  `generals` and must match the pointer the launcher asked for, as `channel` must.
- `sha256` is over each manifest's exact bytes. The pointer pins every official manifest, and
  the manifests pin every object, so official packs are authentic without their own signatures.
- `mandatory: true` is honoured only here. Play requires exactly these releases. A pack that is
  not mandatory may be turned off by the player (it stays installed).
- `stack_crc` is the CRC of the full official setup (client plus all official packs), computed by
  the packer; the health check (8) and replay lookup (7.3) use it.
- `sequence` increases on every publish of that pointer; the launcher stores the highest it
  accepted per channel and game and refuses lower ones.
- `expires` bounds a freeze attack (default 90 days after `created`). Behaviour on expiry: 6.6.
- `legacy_identity` is written to `.generalsonline-version` for the C# launcher and must change
  whenever the live set changes.

**Implemented (publisher, T2):** `patch_pack promote` (10) writes the pointer with `sequence`,
`created`, `expires`, `client`, `packs` and `legacy_identity`; it writes no `stack_crc` yet.

### 5.5 Release and pack indexes

`releases/<game>/client/index.json`, `releases/<game>/pack/<name>/index.json` and a user source's `index.json`
list every release ever published, append-only:

```json
{ "format": 2, "type": "index", "component": "pack/community_patch", "sequence": 17,
  "name": "Community patch", "author": "Community patch team",
  "releases": [ { "id": "1.0.2", "sha256": "aa55...01", "created": "2026-11-20T12:00:00Z",
                  "title": "Community patch 1.0.2", "summary": "Balance pass for China and GLA.",
                  "crc": { "ini": "81FB5632" } } ] }
```

- The client index is signed with the release key. Official pack indexes may be signed; the
  launcher uses an unsigned official index only for history and notes, never to choose what to
  install (the pointer does that).
- A user source's newest index entry is that pack's latest release. `sequence` has the same
  anti-rollback rule as pointers, per source.

## 6. Client algorithm

### 6.1 Check

1. Read the channel from the active profile (`live` unless the profile uses the test client).
2. For each base in order: GET `v2/channels/<channel>/<game>.json` (the selected game) and its
   `.minisig` (no redirects,
   64 KiB cap, connect timeout 10 s, total 20 s). Classify the result (6.6). Stop at the first
   **valid** pointer whose `sequence` is not lower than the stored one.
3. Valid means: signature verifies with a trusted channel key; `type`, `format`, `channel` and
   `game` match; `sequence` ≥ the one stored for that channel and game; not expired.
4. Fetch the client manifest and each official pack manifest (from the cache by `sha256`, else
   from the bases); check every `sha256` against the pointer, the client manifest's signature
   against the release key, `type`, `component`, `id`, scope, `min_launcher`, and that each
   official pack's `data_format` is in the client's `data_formats`.
5. For each user pack source: fetch its index, and the newest release's manifest if it is not
   installed yet. Check scope, verify a signature if present (11.3), resolve `base` and
   `data_format` against the installed official set.
6. An update is required for each component whose installed release differs from the target, or
   whose quick verify (8) finds a managed file changed.

**Implemented (phase A):** steps 2 to 4 as a library, `updater::v2` (`V2Client::check`). The pointer and its `.minisig`, then the client manifest
(`.minisig` required) and each official pack manifest (`.minisig` verified when served, a 404
means none) are fetched with fallback per request over all bases: https only, no redirects, no
proxy, 64 KiB for pointers, 16 MiB for manifests, connect 10 s, total 20 s per pointer or
signature request and 60 s per manifest. The signature is verified before anything in a pointer
is read. Release manifest checks: the pinned `sha256`, the release-key signature, `format`,
`type`, `component`, `id`, `min_launcher`, 8-digit hex `crc` values, every path through
`extract::checked_name`, case-insensitive uniqueness (for packs over `files`, variants and
options together), a 64-digit `sha256` per file, and each pack's `data_format` in the client's
`data_formats`. The highest accepted `sequence` per channel is stored in
`%LOCALAPPDATA%\GeneralsOnline\content-channels.json` (atomically, only after a fully valid
check). Phase B3 makes the check per channel and game (`V2Client::check(channel, game, ...)`,
`updater::v2::V2Game`): the pointer is `v2/channels/<channel>/<game>.json`, its `game` must match
(a missing, unknown or other game is invalid), and `content-channels.json` holds
`{"<channel>": {"<game>": <sequence>}}`. Any safe channel name is accepted (`live`, `test`,
`dev`). Not built: reading the manifest cache (each check fetches the manifests; phase B1 caches
and re-verifies them, 7.1), the scope check of 3.1 and 3.2, step 5, and the quick verify of step
6. Phase B1 builds 6.2 and 6.3 as a library; 6.4 on is phase B2 and B3.

**Implemented (phase B3, T6):** the home runs the check (`crate::v2_home`). The home's game is
Zero Hour (the home has no game picker). Before each check the home decides its path
(`v2_home::route`, 13.2): it reads the active profile (`launcher.json` `active_profile`, else the
official built-in; a missing, unreadable or other-game profile falls back to the official one; no
usable channel means `live`); with v2 enabled for that profile's channel it runs the installed
client's `-describe` and the gate. `Gate::V2` checks, updates and plays through v2 on the profile's
channel; `Gate::LauncherTooOld` sends `Event::LauncherTooOld`; no client yet (`NoClient`) runs
the v2 check and offers the first v2 install while Play stays legacy until it finished; any
other legacy gate, and `content_format` `legacy` for the channel, keep the legacy check, update
and Play unchanged. Step 1 is that profile's channel; step 6 compares the installed client release
(`ClientFolders::installed`) and each official pack's `current.json` (id and manifest sha256)
with the target: any difference is the offer "Update and play" (the client release id, the size
of every listed file). The check runs off the UI thread within the legacy check's budget (a
timeout is unreachable).

### 6.2 Download

1. Plan: for each file of each target release, skip it if its body is already in the hard-link
   store (7.1); otherwise fetch object `sha256` from the CDN or the pack source.
2. Caps: an object download is refused beyond `zsize` bytes, decompression stops beyond `size`
   bytes, a release over 16 GiB in total is refused (user packs: 4 GiB unless the player
   confirms).
3. Each object streams to `tmp\<token>.part` while being decompressed and hashed in one pass; on
   a mismatch it is deleted and the next base is tried; after all bases it is an **integrity
   failure** (6.6). Downloads run 4 at a time, resumable per object.

**Implemented (phase B1):** `updater::v2::V2Client::fetch_objects` for the client's files, as a
library (not called by the home yet). Identical bodies are fetched once, bodies already in the
store (a plain file of the right size) are reused, an empty file needs no object (its body is
written locally when the hash is the empty hash), and free space for the missing bodies is
checked first. Each object is `<base>/v2/objects/<aa>/<sha256>.zst` with fallback per object over
all bases (https only, no redirects, no proxy, connect 10 s, 30 s without data instead of a total
time). The response streams into `store\tmp\<token>.part` through the pure-Rust `ruzstd` decoder
(128 MiB window, enough for `--long=27`) while it is hashed: more than `zsize` received bytes
(also by `Content-Length`), more than `size` decompressed bytes, data after the frame, a
different size or SHA-256 delete the part and try the next base; when every base that answered
served a wrong object it is an integrity failure, when none answered it is unreachable. The first
failure stops the other downloads; cancel stops at once. Not built: resuming an object (an
interrupted object starts over). Phase B2: a panic inside the decoder counts as a corrupt object
on that base (the next base is tried), and the official packs' files join the client's in one
plan (`install_target`).

### 6.3 Client: build and swap (no elevation)

1. Build the new release in `client\<channel>\.<game>-new\`: hard-link every file from the store (7.1),
   falling back to a copy; verify sizes, and hashes of anything copied; mark files read-only.
2. Refuse to swap while a game process from that client folder runs; the update waits for it to
   exit.
3. Swap by two renames: `client\<channel>\<game>\` to `client\<channel>\releases\<game>\<old id>\`
   (unless that release folder already exists, then the old folder is deleted), then
   `client\<channel>\.<game>-new\` to `client\<channel>\<game>\`. Then replace
   `client\<channel>\<game>.json` atomically.
4. Recovery at start-up: if `client\<channel>\<game>\` is missing and `client\<channel>\.<game>-new\`
   is complete, finish the second rename; if the new folder is incomplete, rename the old release
   back. The launcher never leaves a channel and game without a runnable client.
5. The Visual C++ runtime and the Easy Anti-Cheat service, when a client release needs a newer one,
   are still installed through the elevated helper, which verifies their signatures as today.
   They are the only elevated steps of an update.

**Implemented (phase B1):** steps 1 to 4 as a library, `updater::v2::ClientFolders` and
`client_folder::install_client` (cache the manifest, download, build, swap). The build deletes an earlier
`client\.<channel>-new\`, hard-links each file from its store body (a copy when linking fails,
whose SHA-256 is then checked), checks every size, marks files read-only and writes
`.genonline-release.json` (release id and manifest sha256) last: a folder is complete exactly when
that file is valid, and it travels with the folder through the renames (a release may not list a
file of that name). The swap is refused while any process runs from `client\<channel>\` (by image
path; a game process whose path cannot be read counts too). When `client\releases\<old id>\`
already exists the old folder is renamed to `client\releases\.trash-<token>\` and deleted after
the second rename. `client\<channel>.json` holds `{"id", "manifest_sha256"}`. Recovery also
rewrites a record that disagrees with the installed folder's identity file (a crash between the
second rename and the record), deletes trash folders and an incomplete staging folder, and keeps a
complete staging folder whose swap was refused. Deleting a folder clears the read-only attribute
of its files, which hard links share with the store bodies; the store bodies are made read-only
again afterwards.

**Implemented (phase B3):** the folders are per channel and game, `ClientFolders::new(paths,
channel, game)`: `client\<channel>\<game>\`, the record `client\<channel>\<game>.json`, the
staging folder `client\<channel>\.<game>-new\` and earlier releases in
`client\<channel>\releases\<game>\<id>\` (trash folders there too), so every rename stays inside
`client\<channel>\` and each game swaps and recovers on its own. `install_client` and
`install_target` take the channel and game from the checked pointer. The guards, the identity
file, the process check and recovery are unchanged; a channel folder that is a link or junction is
refused like any other.

### 6.4 Packs: install a release folder (no elevation)

1. Create `packs\<name>\.<id>.partial\`. For each file of the release (plus the chosen variant's
   and the enabled options' files), hard-link it from the store (7.1), falling back to a copy when
   a hard link is not possible. A map pack instead copies its maps into the Documents Maps folder
   (3.5) and skips steps 2 and 3.
2. Verify sizes, and hashes of anything copied; mark files read-only.
3. Rename the folder to `packs\<name>\<id>\`, then replace `current.json` atomically (write a
   temporary file, flush, rename).
4. Rewrite the pack list file of every profile that uses the pack (6.8, 9.2). The game reads it at
   start-up, so a change while the game runs applies at the next start; the launcher never
   writes pack state while a game process runs.
5. Official packs are installed before the client is swapped, and the client is swapped last,
   so a client that needs a new `data_format` never starts against old packs.

**Implemented (phase B2):** steps 1 to 3 and 5 as a library, `updater::v2::PackFolders` and
`install::install_target`; the home's v2 update calls `install_target` (phase B3, T6), and step 4
rewrites the profiles afterwards (`profiles::rewrite_pack_folder`). The build
deletes an earlier `.<folder>.partial\`, fills it from the store exactly as the client build
does (hard link, else a copy whose SHA-256 is checked; sizes checked; read-only), writes the
identity file `.genonline-pack.json` last and renames the folder. A complete folder with the same
identity is reused untouched; a folder of the same name holding something else is rebuilt, unless
`current.json` names it, compared as Windows compares names (case and trailing dots ignored): then
the install fails as an integrity failure. `current.json` is
written atomically and only for a complete folder, and refused while any process runs from
`client\` (every channel and kept release: the packs are loaded by the client; a process whose
path cannot be read counts as running, as for the swap). Rollback is the same switch to a kept
folder. `install_target` plans first (scope, selection), caches the client and pack manifests,
downloads every missing object of the client and the packs in one plan (6.2), builds every pack
folder and the new client folder, refuses while a process runs from `client\`, switches every
pack's `current.json`, then swaps the client; when a switch or the client swap fails, every
`current.json` it switched is put back, so the old client keeps its old packs. A target whose
client is already installed is not swapped again. `install::recover_at_startup` clears
`store\tmp\` and every `.<folder>.partial\` of both games (a pack folder that is a link is
skipped); B3 calls it at start-up. Phase B3 installs the packs of a target in
`packs\<game>\<name>\` for the pointer's game.

### 6.5 Channel switch

Live and Test (and `dev`) are installed side by side, each with its own client folder per game
(`client\<channel>\<game>\`) and its own pointer per game. Picking a profile on the other channel
only selects the other client folder and that profile's pack list; the Test client is downloaded
the first time it is picked and kept up to date from then on while it is installed.
Removing it is a button in Options.

### 6.6 Unreachable versus invalid

Each base's answer is classified; the overall result is the best one over all bases.

**Implemented (phase A):** `updater::v2::Outcome`. The ranking, best first, is valid, launcher too
old (6.7), stale, unreachable, invalid, so an invalid answer from one base and no answer from
another means unreachable. The check stops at the first valid pointer; the result of its client
and pack manifests (each with fallback over all bases) is the result of the check. A pointer
whose `.minisig` cannot be fetched counts as unreachable; a pointer signed by a trusted key that
fails a field rule (ids or names outside `[A-Za-z0-9._-]`, a `sha256` that is not 64 hex digits,
a malformed `expires`, a pack named twice) is invalid. An object that fails its hash belongs to
phase B.

**Implemented (phase B3, T6):** `v2_home::check_event` maps the outcome to the home's events:
valid is `UpdateChecked` (the offer, or up to date); unreachable and stale are
`UpdateCheckFailed`, the "update service unavailable" state where Play stays available; invalid is
`UpdateCheckInvalid`, the "update failed, nothing was changed" state with the message "The update
could not be verified. Retry, or try again later.": Play is blocked, Retry checks again (and
installs a valid target), and "Play offline" is offered only while the server is unreachable,
never started by itself; a too-old launcher is `LauncherTooOld` (6.7). A download or install
failure of the v2 update is `UpdateFailed` with the legacy update's messages; the installed set
stays as it was (`install_target`).

| Class | Cases | Launcher behaviour |
|---|---|---|
| **valid** | 6.1 step 3 holds | Update if needed (mandatory), then Play. |
| **unreachable** | DNS, connect, TLS or timeout error; HTTP 404, 408, 429, 5xx; a body that is not a JSON object with `"type": "channel"` | Offline: Play starts the installed set, the home shows "offline". |
| **stale** | Valid signature and sequence, but `expires` is past | Like unreachable, with an "update server out of date" notice, and logged. |
| **invalid** | A pointer-shaped body whose signature fails, unknown key id, wrong `channel`, lower `sequence`; a client manifest whose hash or signature fails; an official pack manifest whose hash differs from the pointer; an object that fails its hash on every base | Play is blocked with an error that says the update could not be verified, with Retry. An explicit secondary "Play offline" starts the installed set; never automatic. |

User pack sources never block Play for the official setup: an unreachable, invalid or
incompatible user pack keeps its installed release (or stays off) and shows its reason in
Content & plugins or on the Mods tab. A profile whose gameplay pack is missing or incompatible
shows that on the home and offers "Play Generals Online (official)" instead.

A download that fails after a valid pointer is treated as unreachable once all bases and retries
fail: the client folders and the pack release folders keep the installed set intact. A first install has no
installed set, so offline and invalid both mean "cannot play yet".

### 6.7 Launcher too old

An unknown `format` or `min_launcher` above our version: the check reports `LauncherTooOld` to the
home (`main_page::Event::LauncherTooOld`), which runs the launcher's required self-update (LAUNCHER_LIFECYCLE §6) before
anything is applied. The game update, Repair and Play are blocked until the new launcher runs; when
no newer launcher release can be found, the launcher update banner offers **Retry** (it checks again)
and an explicit "Play offline" only while the server is unreachable, the rule of mandatory updates.
A signature by an unknown key id is **invalid** too; the launcher also checks for a self-update
then, since key rotation (11.1) ships through it.

**Implemented (phase A):** an unknown `format` (pointer or manifest, read only after its signature
or pin verified) or a `min_launcher` above this launcher is `Outcome::LauncherTooOld`;
`Outcome::launcher_event` maps it to `main_page::Event::LauncherTooOld`.

**Implemented (phase B3, T6):** the home dispatches `Event::LauncherTooOld` when the v2 check is
`LauncherTooOld` and when the installed client's `requires_launcher` is above this launcher
(`Gate::LauncherTooOld`, 13.2). The event also ends the game check that sent it, so the home goes
straight to the launcher's required self-update.

Since the launcher's own release is checked before every game check anyway, 6.7 is normally only
reached when a client release requires a launcher that is not published yet, or when the launcher
release service is unreachable while the content service is not.

### 6.8 Launch and the settings file

Starting the game:

- The launcher starts `client\<channel>\<game>\genonline_<game>_protected.exe` with Easy
  Anti-Cheat (otherwise `client\<channel>\<game>\genonline_<game>.exe`), with
  `-setCwd "<retail game folder>"` and `-packs "<absolute profile file>"`, and sets the working
  directory to the retail game folder. The launch token (`-launcher-token`, named event
  `Local\GeneralsOnline.Launch.<hex>`) is still only proposed and is not passed.
- `-setCwd <path>` is TheSuperHackers' working-directory option (GeneralsGameCode #3149, in
  upstream `main` since 2026-09-09; `-useCwd` keeps the directory the process was started in).
  Without either option the engine still sets its working directory to the exe's own folder, as
  before. The Generals Online client's last upstream merge predates #3149, so the client branch
  `arctic/go/feat/genonline-json` ports it by hand (3cd127f44e); no Generals Online-specific
  argument is needed.
- With `-setCwd`, the archives, `Data\` and `GeneralsOnlineGameData\` resolve against the retail
  game folder, and so does Generals Online code that uses the working directory. The exe CRC is
  read from the exe's own path either way.
- Files the client ships next to its exe are looked up from the exe's folder, not the working
  directory: the anti-cheat plugins (`plugins\...`) and `EasyAntiCheat\` stay in the client
  folder (3.1), because the retail game folder is read only.
- One Generals Online-only change remains: the language fallback in `registry.cpp` (used when
  the registry has no language, a Steam crash fix) looks for the language archives next to the
  exe. It must look in the working directory instead.
- The two `.scb` scripts are the retail copies (3.1). The engine opens
  `Data\Scripts\SkirmishScripts.scb` and `MultiplayerScripts.scb` through its file system,
  relative to the working directory first, so with `-setCwd` it reads them from the retail game
  folder as today. No client change is needed for them.

Implemented (phase B3, T5): `process::plan_launch_v2` starts the client from
`client\<channel>\<game>\` of the active profile's channel: `genonline_<game>_protected.exe` with
Easy Anti-Cheat (`client.json` anti-cheat `genonline_eos`) and online, otherwise
`genonline_<game>.exe` (`genonline_anticheat`, or offline). The arguments are the forwarded
ones, then `-setCwd "<retail game folder>"` and `-packs "<absolute profile file>"` (each only when
not already given), then `-win`/`-xres`/`-yres`. No `-launcher-token` is passed (not agreed).
The working directory is the retail game folder: the Easy Anti-Cheat launcher resolves its
`executable` against its own folder, not the working directory (tested with start_protected_game
1.9.4, working directory a retail folder and `C:\Windows`, both load). The legacy executables (`GeneralsOnlineZH*.exe`,
`EAC_LaunchGeneralsOnline.exe`) are never renamed; the legacy launch is unchanged.
`process::v2_client_running` tells whether a client of the game runs from any channel's folder.

Settings files (proposed 2026-11-11; replaces the `genonline.json` design of 2026-11-08 and
still needs the client team's agreement). Each file has one job:

| File | Location | Holds | Written by |
|---|---|---|---|
| `Options.ini` | Documents data folder, as today | Every player option the game can keep as a flat `Key = Value`: the retail keys, the upstream keys, and the Generals Online options that are simple per-player values (camera, render, chat display) | The game; the launcher's Options page |
| `client.json` | `%LOCALAPPDATA%\GeneralsOnline\` | Generals Online state that does not fit `Options.ini`: the anti-cheat provider (`plugins`), `network`, `social`, and nested or list values; a top-level `schema_version` | The client; the launcher's Options page |
| `profiles\<id>.json` | `%LOCALAPPDATA%\GeneralsOnline\` | One profile (9.2): its name, client channel and pack list (each pack's current folder, tier, order, excludes, enabled) | The launcher only |

- `Options.ini` is used as much as possible, as upstream does: TheSuperHackers `main` already
  keeps its own new options there (for example `ShowMoneyPerMinute`, #1481, `FPSLimit` and the
  cursor capture keys). There is no copy of `Options.ini` keys in another file and nothing to
  sync.
- The client reads the pack list only from the file named by `-packs "<path>"`, made absolute
  against the final working directory, and never writes it. The launcher passes the active
  profile's file for Play and a temporary file of the same format for a replay (7.3).
- **Packs are per game** (agreed 2026-11-13 with the client session; client work is its T18).
  Each profile (and each replay's temporary pack list) has `"game": "generals" | "generalsmd"`
  (the same values as the Sentry game tag), and the launcher offers only the profiles of the
  game being played. The client refuses a `-packs` file whose `game` does not match the running
  game: it logs one line and uses its built-in defaults. `client.json` carries no `data_packs`.
- Without `-packs` the client uses built-in defaults per game: Zero Hour keeps today's
  Generals Online and community patch packs; Generals gets nothing above retail until there is
  Generals content. The new client never reads a `settings.json` `data_packs` block; that block
  is for the legacy client only. The client implements `-packs` now, so `data_packs` never
  goes into `client.json` (decided by the user in the client session, 2026-11-14).
- `client.json` changes go through `schema_version`: a client or launcher that finds an older
  version migrates the file on purpose, and one that finds a newer version does not write it.
- An unusable `client.json` (bad JSON, a top level that is not an object, a key with the wrong
  type) logs one line; the client uses defaults for that session and leaves the file
  byte-identical. Unknown keys round-trip untouched. Saves go through a temporary file and
  `MoveFileExW`, and only when something changed. A client save re-reads the file and writes only
  the keys the game changed, so what the launcher wrote while the game runs is kept.
- The new client reads and writes all of its Generals Online settings (network, proxy, plugins,
  social, maps and the rest) only in `client.json`, and never opens `settings.json`, which is
  for the legacy client only (decided by the user in the client session, 2026-11-14). When
  `client.json` does not exist, the client creates it with its built-in defaults ("client.json
  should be created with defaults", the user, 2026-11-14), opening it with `CREATE_NEW` so it
  never replaces a file the launcher just wrote. It never writes an unusable file or one with a
  newer `schema_version`. The launcher's first-run import (13.1) may still come first.
- `plugins` in `client.json` (the list form, client release 2026.11.0, 2026-11-26):

  ```json
  { "schema_version": 1,
    "plugins": [ { "name": "genonline_eos", "anticheat": true, "transport": true } ] }
  ```

  - An ordered list of plugin objects. `name` is required; `anticheat` and `transport` are
    booleans that default to false; every other key is that plugin's own settings.
  - The first entry with `anticheat` loads and always gets its transport. Without one, the first
    entry with `transport` loads, for transport only, and the built in `genonline_anticheat`
    runs. The transport is tried after a direct connection fails and before Cloudflare TURN.
  - The launcher writes only the flags of the `genonline_eos` entry: Easy Anti-Cheat
    `[{"name":"genonline_eos","anticheat":true,"transport":true}]`, EOS P2P only
    `[{"name":"genonline_eos","transport":true}]`, off `[]`. The entry is dropped once only its
    name is left. The old object form (`{"anticheat": [..], "transport": [..]}`) loads no plugin;
    the launcher replaces it with the list on its next plugin save (no migration). The launcher
    reads an absent or unusable `plugins` as EOS P2P on and installs the plugin.
  - The legacy names `"easyanticheat"` and `"goanticheat"` stay in `settings.json` for the legacy
    client, which has no EOS P2P switch. The launcher writes the choice to both files; the
    settings import (13.1 step 4) maps the legacy names.
  - Updates install `plugins\genonline_eos\` whenever EOS P2P is on (`--install-eos`), and the
    Easy Anti-Cheat-only files (`EasyAntiCheat\`, the bootstrapper) only for Easy Anti-Cheat.
- Which `settings.json` keys move to `Options.ini` and which to `client.json`, and how new
  Generals Online keys in `Options.ini` avoid colliding with future upstream keys, are open
  (question 13).
- The launcher's Options page writes the engine's own formats in `Options.ini`: `Resolution` is
  `"1920 1080"`, `StaticGameLOD` a level name, `MusicVolume` a decimal, `Gamma`, `ScrollFactor` and
  `AntiAliasing` whole numbers; `FPSLimit`, `UseShadowVolumes` and `SendDelay` are on only for
  exactly `yes` (`true` or `1` read as off).

Starting through the launcher (proposed 2026-11-11):

- A client started without a valid launch token (`-launcher-token`) starts the launcher with the
  request to play and exits, the way Steam games restart through Steam. Shortcuts and other
  tools that start the exe therefore still go through the launcher, which applies updates, the
  active profile and `-setCwd` first.
- This is a convenience, not a security feature: the token can be faked. Keeping modified or
  outdated clients out of online games stays the server's job (the version check at login, 13.3,
  and the anti-cheat session).

Describing a client (`-describe`):

- The launcher runs `genonline_zerohour.exe -describe` with stdout piped and reads it until the
  process exits. Exit code 0 means stdout is valid JSON; any other result means a client older
  than this contract.
- Included from the first version: `plugins.anticheat_interface` (an integer),
  `plugins.providers` and a top-level `requires_launcher`.
- The data layer description (`data_layer`) is deferred until the launcher's CRC code (8) is
  ported and the archive tiers of #648 are settled; it will be designed with the client team.
- **Implemented (phase B3, T2):** `updater::v2::describe` runs
  `client\<channel>\<game>\genonline_<game>.exe -describe` (`V2Game::client_exe`; the Easy
  Anti-Cheat launcher beside it is `V2Game::protected_exe`) with stdout piped, stdin and stderr
  null, no console window and the client folder as working directory, and reads at most 64 KiB
  within 10 s; a client still running then is killed. `DescribeOutcome::Described` needs exit 0
  and JSON with `schema_version` 1, `requires_launcher` (a string), `plugins.anticheat_interface`
  and `plugins.providers`; other keys are ignored. No exe is `NoClient`, any other exit or output
  (more than 64 KiB included) is `Old`, a start error or the timeout is `Failed`. The home runs
  it before each check (`v2_home::route`, phase B3 T6).

## 7. Local storage, retention and replays

### 7.1 Layout

```text
%LOCALAPPDATA%\Generals Online\          the launcher itself (installed here today)
%LOCALAPPDATA%\GeneralsOnline\
  client\<channel>\<game>\               client folders and, in client\<channel>\, their records,
                                         staging folders and releases\<game>\<id>\ (3.1)
  packs\<game>\<name>\                   pack release folders (3.2)
  store\
    files\<aa>\<sha256>                  uncompressed file bodies, read-only, hard-linked into
                                         client and pack release folders (same volume)
    manifests\<game>\client\<id>.json(+.minisig)
                                         cached client manifests, re-verified on every read
    manifests\<game>\pack\<name>\<id>.json(+.minisig)
                                         cached pack manifests, re-checked against their pin
    index\...                            cached indexes
    state.json                           highest accepted sequence per channel and game, index
                                         and source
    tmp\                                 partial downloads, cleared at start-up
  client.json                            Generals Online settings that do not fit Options.ini (6.8)
  profiles<id>.json                     one profile and its pack list, launcher-owned (6.8, 9.2)
  launcher.json                          launcher settings, active profile
  launcher-ui.json                       UI state (last-seen notes, last selected game)
  sessions.json                          game starts, for replay attribution (7.3)
  Logs\                                  as today (updates stage in %TEMP%\genonline-<token>)
<Documents data>\                        Options.ini, Maps\, Save\, Replays\, Screenshots\
<retail game folder>                     read only
```

Hard links make a release that changes one archive cost one archive: unchanged files are the same
inode in every release folder that has them. Since the client now lives on the same volume, it
shares the store with the packs, and compressed objects are no longer kept locally. Files in the
store and in release folders are read-only; the health check (8) catches a file that was modified
anyway and repairs it from the CDN.

**Implemented (phase B1):** `updater::v2::ObjectStore` for `store\files\`, `store\tmp\` and
`store\manifests\client\` (`AppPaths::content_store`, below the `--data-dir` sandbox when one is
active), and `ClientFolders` for `client\` (`AppPaths::client_folders`). A body enters
`store\files\<aa>\<sha256>` only as a verified part (the download hashed every byte), read-only, by
a rename from `store\tmp\`. A cached client manifest is read back through the same checks as a
downloaded one (pinned sha256, release-key signature, every manifest check) and deleted when it
fails. Every write, rename and delete goes through a guard: the path lies below the data root and
no existing component between them is a link or junction; links inside a folder being deleted
are removed, never followed. The check (6.1) does not read the cache yet. Not built: `packs\`,
`index\`, `state.json` (the sequence stays in `content-channels.json`), retention (7.2). Clearing
`tmp\` at start-up is part of `install::recover_at_startup`.

**Implemented (phase B2):** `packs\` for the official packs (3.2, 6.4) and
`store\manifests\pack\<name>\<id>.json(+.minisig)`, written by the install with the exact bytes
the check verified (a signature file only when one was served) and read back through the same
checks as a downloaded manifest (pinned sha256, a cached signature must verify with a release key,
every phase A and B2 pack check); a failing copy is deleted and refused. Start-up recovery of
`store\tmp\` and pack builds is one function, `install::recover_at_startup`, which the home calls at
start-up (phase B3, T6); a
partial build that is a link or junction is logged and skipped, never followed.

**Implemented (phase B3):** `client\` and `packs\` are keyed by game as above (3.1, 3.2), and
`content-channels.json` stores the sequence per channel and game (6.1).

**Implemented (publisher, T1):** the manifest cache is per game,
`store\manifests\<game>\client\<id>.json(+.minisig)` and
`store\manifests\<game>\pack\<name>\<id>.json(+.minisig)`; `store\files\` stays shared by both
games. Manifests cached before under `store\manifests\client\` and `store\manifests\pack\` are no
longer read.

**Implemented (phase B3, T7):** `quarantine\<YYYY-MM-DD>\<relative path>` (`AppPaths::quarantine`)
holds the legacy files the migration cleanup moved out of the retail game folder (13.1 step 5),
at their paths relative to it; nothing there is deleted by the launcher. `cleanup.json`
(`AppPaths::cleanup_record`) is the once-only record of that cleanup:
`{"<game>": {"date", "retail", "moved": [...], "failed": [{"path", "error"}]}}`, keyed by
`zerohour` / `generals`. Every write below the data root passes the same guard as the store (no
link or junction on the way). The quarantine move itself does not rely on that check alone: it
creates or opens the data root and every folder below it down to the file's folder, each relative
to its held parent, refuses a link or junction among them, holds them open without share-delete
(a held folder cannot be renamed, deleted or replaced) and renames the file by handle into the
held folder (`fsutil::move_held`, 13.1 step 5).

### 7.2 Retention

- Kept: the installed client folders and the previous release of each; every client or pack
  release folder that is current, belongs to a profile, or was used by a replay the player
  pinned with "Keep this version"; and otherwise every release used in the last 90 days (open
  question 6 sets a size cap).
- Garbage collection is mark and sweep: release folders not kept are deleted, then every store
  file with a link count of one (no release folder uses it).

### 7.3 Replay playback

1. Identify what the replay was recorded with:
   - the launcher records each game start in `sessions.json` (time, client id, every active pack
     and release, variants and options, profile); a replay written during a session is
     attributed to it;
   - otherwise by CRC: the replay's game exe CRC selects the client release (`crc.game_exe`),
     and its INI CRC is matched against `stack_crc` of the channel's pointer history and the
     `crc.ini` of the indexed official pack releases;
   - no match: "This replay was recorded with a version or mods the launcher doesn't know."
2. Fetch any missing release: build `client\<channel>\releases\<game>\<id>\` and the pack release
   folders as in 6.3 and 6.4, without swapping anything.
3. Start `client\<channel>\releases\<game>\<id>\genonline_<game>.exe` (or the channel's
   `client\<channel>\<game>\` folder, if it is that release) with `-setCwd`, the replay, and a temporary pack list file of the profile format
   passed with `-packs` that points at the recorded pack folders. The replay uses the player's
   own `Options.ini` and `client.json`. A client release
   without `-setCwd` cannot run outside the game folder, so replays from those releases are
   not supported. The client folders and
   profile files are never touched. Documents-rooted user data needs a separate user data
   folder for the replay instance (open question 4).

## 8. Health check

Runs at start-up and before Play, cheap by default:

1. **Client and pack folders.** For the active client folder and each active pack release folder:
   every listed file exists with its size and the read-only attribute; re-hash a file whose mtime
   changed. A mismatch or a missing file is a **managed file modified**; extra files are reported.
2. **Map packs.** Each owned map folder still holds the files its record lists (3.5); changes are
   reported, not repaired.
3. **Exe CRC.** The exe file CRC-32 against the client manifest's `exe_file_crc32` (the value the
   server gate compares).
4. **Retail scripts.** `Data/Scripts/SkirmishScripts.scb` and `MultiplayerScripts.scb` in the
   retail game folder (or the retail archives) match the retail hashes. A mismatch is reported
   with a hint to repair the retail install (for example the store's "verify files"); the
   launcher never writes there.
5. **Unmanaged overrides.** List files under `Data/INI/**` and `*.big` / `*.gib` in the retail
   game folder that no retail baseline lists, including Generals Online files an older launcher
   left there. The game still reads loose files from its working directory, so they override
   archive content and change the INI CRC.
6. **CRC.** Compute the INI CRC and the game exe CRC of the stack the game will load (retail, the
   official packs, the active user packs with their excludes) the way the engine does
   (`gen-ini-check`'s GO mode for the INI CRC; GenCRC's `ExeCRC` for the game exe CRC), only
   when steps 1 to 5 saw a change, cached otherwise. For the official setup the result must equal
   the pointer's `stack_crc`; for any other setup it decides the "Modded lobbies only" label and
   pack classification (3.3).

Result: healthy; or "modified files" with the list. **Repair** re-verifies every managed file by
full hash and restores what differs by rebuilding the release folder. Unmanaged overrides are
moved, never deleted, to `%LOCALAPPDATA%\GeneralsOnline\quarantine\<date>\` after confirmation;
when the retail game folder needs administrator rights, that move is the one repair step that
goes through the elevated helper.

This replaces the community patch hash lookup (`hash_versions`, the
GitHub probe).

## 9. In the launcher

### 9.1 Content & plugins

Options > Content & plugins holds everything global and online-safe:

- **Interface** packs (for example Control Bar Pro): on or off, the chosen variant ("1080p,
  follows your resolution", or pinned), and the options (Hide IP, Hide e-mail).
- **Maps** packs: on or off, installed and latest release.
- **Sources**: "Add a pack by URL", each source's name, author, installed and latest release,
  signature state, Remove.
- The setting **"Warn about unsigned packs"** (off by default, 11.3).
- The anti-cheat provider, folders and language, as today.

### 9.2 Mods tab and profiles

- Tabs: **Play · Mods · Replays · Patch notes**.
- The selector above Play lists the profiles by name ("Generals Online (official)", "Test",
  then the player's), each with an **Online** or **Modded** badge.
- The Mods tab lists the profiles and edits one: name, client (Live or Test), and the gameplay
  packs in load order (drag to reorder, on or off), with each pack's excludes shown and the
  resulting online status. Official packs show as required and locked; map and interface packs
  are listed as "on in every profile".
- "Generals Online (official)" and "Test" are built in, cannot be edited or deleted, only
  duplicated. New profiles start as a duplicate.
- Each profile is one file, `profiles\<id>.json` (6.8), for one game (`"game"`:
  `generals` or `generalsmd`), and `launcher.json` keeps the `active_profile` per game; each
  game's list shows only its own profiles. Picking one only changes `active_profile`, so the next start passes that
  profile's file with `-packs` and uses its channel; nothing is downloaded or deleted, so switching is instant when everything is
  installed.

Profile file (`profiles\<id>.json`, read by the client through `-packs`; proposed to the client
session 2026-11-14):

```json
{
  "schema_version": 1,
  "game": "generalsmd",
  "name": "Generals Online (official)",
  "channel": "live",
  "builtin": true,
  "packs": [
    { "id": "community_patch", "folder": "C:\\Users\\...\\GeneralsOnline\\packs\\community_patch\\1.0.2",
      "tier": "community_patch", "order": 0, "enabled": true, "exclude": [] },
    { "id": "generals_online", "folder": "...\\packs\\generals_online\\250103",
      "tier": "generals_online", "order": 0, "enabled": true, "exclude": [] },
    { "id": "<source id>/<pack>", "folder": "...\\packs\\user\\<source id>\\<release id>",
      "tier": "user", "order": 0, "enabled": true, "exclude": ["Data/Scripts/SkirmishScripts.scb", "Data/INI/**"] }
  ]
}
```

- `id` is the pack's component name without `pack/` (5.2); a user pack's id carries its source
  id. `folder` is the absolute path of the release folder `current.json` points to.
- `folder` is a tree, laid out like the game folder: archives at its top level and under
  `GeneralsOnlineGameData/`, loose files at their logical paths (`Data/INI/...`, `Data/Scripts/...`,
  `Maps/...`). The chosen variant's and the enabled options' files are already in it (6.4); the
  client mounts what it finds.
- The stack is one order: retail, then the tiers `community_patch`, `generals_online`, `user`,
  and within a tier by `order`, lowest first. Global map and interface packs come first in the
  `user` tier, then the profile's gameplay packs in profile order (3.4). Each pack wins each file
  over everything below it, and its `exclude` (case-insensitive, forward slashes, exact or
  `dir/**`) hides those paths from everything below it.
- Only `generals_online` and `user` packs may exclude. A `community_patch` pack with a non-empty
  `exclude` keeps loading; the client ignores that list and logs one line. The launcher writes
  an empty `exclude` for `community_patch` packs.
- The client reads `game`, `packs` and `schema_version` and ignores every other key (`name`,
  `channel`, `builtin`, and keys added later). It never writes the file.
- The client refuses the whole list (one log line, then its built-in packs) for any invalid
  entry or exclude, a missing `folder`, or a `folder` with a `.` or `..` part. A disabled pack is
  skipped but must still be a valid entry. An empty `packs` list, or one with no enabled pack, is
  valid: retail with nothing above it. Excludes and pack files take effect together when the
  packs mount, after the engine's early GameData reads. (Client e1fb276dae, 2026-11-14.)

**Implemented (phase B3, T3):** the profile model and its files as a library, `profiles`; nothing
calls it yet. Each function takes the profiles directory (`AppPaths::profiles()`). Files are
written atomically; unknown keys, at the top level and in each pack entry, are kept on save. The
built-in profiles are "Generals Online (official)" (channel `live`) and "Test" (channel `test`)
per game, ids `official-<game>` and `test-<game>`, written or refreshed by `write_builtins` from
the installed official packs: every pack enabled, `order` its position within its tier, `exclude`
empty. A `folder` that is not absolute or has a `.` or `..` part is refused and nothing is
written, so the launcher never writes a file the client would refuse. `rewrite_pack_folder` is
6.4 step 4: it points every profile's entry for one pack, built-in or not, at the pack's new
release folder and leaves the other packs alone. `duplicate` writes a player profile
(`builtin: false`, id `player-<game>-<n>`) from an existing one with per-pack `enabled`
overrides. `launcher.json` keeps `active_profile` as `{"generalsmd": "<id>", "generals": "<id>"}`;
a missing block or entry means the official profile (`profiles::active_profile_id`). The Mods tab
is not built.

### 9.3 Patch notes tab

- A list grouped as **Coming in this update** (target releases not installed yet), **Installed**,
  and **Earlier** (from the indexes), filterable by component, with the note text on the right.
- The tab shows a dot when an installed or offered release has notes the player has not opened;
  the last-seen release per component is kept in `launcher-ui.json`.
- Offline, cached notes show with "Notes may be out of date". A release with only a legacy
  `notes` URL shows one "Open patch notes" line.
- User packs' notes appear under their pack, marked with the author's name.

### 9.4 Replays tab

A table of the replays in the player's Replays folder: players, map, length, what it was recorded
with (7.3), and whether it can be watched now ("Ready to watch", "Needs 241215 · 38 MB", "Needs
[pack] 2"). A detail panel shows the players, the exact client and packs, **Watch replay**, **Keep
this version** (pins the releases, 7.2) and **Show in folder**.

## 10. Packing tool

`patch_pack` (the existing example, `src/updater/pack.rs`) grows into a publisher that writes a
**publish folder** mirroring the `v2/` tree (4.1), so uploading is a plain sync. Run it as
`cargo run --example patch_pack -- <command> ...`. Without arguments it still opens the legacy
window, and `patch_pack <input folder> --version <ver> ...` is still the legacy packer: a
first argument naming a command below starts that command unless `--version` is given.

```text
patch_pack keygen --out <dir> --name release|channel [--password-env <VAR>]
patch_pack client <client folder> --publish <dir> --game zerohour|generals --id <id>
                  --game-exe-crc <hex> [--data-formats 6,7] [--min-launcher <ver>]
                  [--created <RFC 3339>] --release-key <file> [--password-env <VAR>]
patch_pack pack <pack folder> --publish <dir> --game zerohour|generals --name <name> --id <id>
                --data-format <n> [--exclude <path>]... [--variants variants.json]
                [--options options.json] [--created <RFC 3339>] [--sign <key file>]
                [--password-env <VAR>]
patch_pack promote --publish <dir> --channel live|test|dev --game zerohour|generals
                   --client <id> [--pack <name>=<id>]... [--optional <name>]...
                   [--legacy-identity <id>] [--created <RFC 3339>] [--expires 90d|<RFC 3339>]
                   --release-pub <file> --channel-key <file> [--password-env <VAR>]
patch_pack verify --publish <dir> --release-pub <file> --channel-pub <file>
```

- `keygen` writes `<name>.key` (a password-encrypted minisign secret key) and `<name>.pub`, and
  prints the key id and the line for `installer/content-<name>.key.pub` (11.1). It asks for the
  password twice without echo, or reads it from the variable `--password-env` names; it never
  replaces a key and refuses to write into `installer/`. Every signing command decrypts its key
  the same way.
- `client` publishes every file of the folder as `v2/releases/<game>/client/<id>.json` (5.1),
  signed with the release key. It refuses files outside the client scope (3.1,
  `packs::client_scope`) and the launcher's identity files (`.genonline-release.json`,
  `.genonline-pack.json`), requires `genonline_<game>.exe` and computes `crc.exe_file_crc32`
  from it; `crc.game_exe` is `--game-exe-crc`.
- `pack` publishes `v2/releases/<game>/pack/<name>/<id>.json` (5.2) under the launcher's pack
  scope rules (`packs::check_scope`, `packs::check_sets`); it signs only with `--sign`.
  `--variants` and `--options` are JSON arrays of `{"id", "label", "fits" (variants) or
  "default" (options), "files": [paths in the pack folder]}`; the files they name leave the
  release's own `files`.
- Both store each new file body as one object (4.3: zstd level 19, the content size in the
  frame header, the window at most `next_pow2(size)` within the launcher decoder's 1 MiB to
  128 MiB, long-distance matching), checked with the launcher's decoder before it is written.
  An object that exists is checked, never rewritten. The manifest passes the launcher's own
  `parse_client` / `parse_pack` before anything is written. A release id is never replaced:
  publishing the same bytes again changes nothing, other bytes are refused.
- Output is deterministic: files in a fixed order, pretty JSON in a fixed key order, and
  `created` only from `--created` or `SOURCE_DATE_EPOCH`, never the clock (omitted with
  neither; `promote` requires one). Signatures are randomized by minisign, so an unchanged
  release keeps its signature.
- `promote` checks that every release exists and passes the launcher's own checks with the
  release public keys (`--release-pub`), and that every pack's `data_format` is in the client's
  `data_formats`; packs are mandatory unless `--optional`. The sequence is the previous
  pointer's plus one (1 without one); `expires` defaults to 90 days after `created`. It writes
  and signs `v2/channels/<channel>/<game>.json` (5.4), checks it with the launcher's pointer
  code and prints the difference against the previous pointer.
- `verify` re-runs the launcher's own parsing, signature, pin, scope and expiry checks on every
  pointer (`v2/channels/*/*.json`) and every release manifest, decodes every object they name,
  reports per item and exits non-zero on any problem.
- User pack authors run the same `pack` command with their own publish folder and host it
  anywhere over https; no Generals Online key is involved.
- **Deferred:** release and pack indexes (5.5), `stack_crc` and the `--retail` INI CRC,
  `--kind`, `--base` and `--notes`, `legacy` (the C# launcher's zip and `manifest.json` from a
  v2 publish folder) and `genhub` (12).

## 11. Security

### 11.1 Keys

- Two minisign keys, separate from the launcher Setup key (`installer/updater.key.pub`):
  - **release key**: signs client release manifests and the client index (and may sign official
    pack manifests and indexes);
  - **channel key**: signs pointers.
  Stealing only the channel key lets an attacker re-point to existing releases (no new code);
  stealing only the release key installs nothing without a pointer.
- Both are kept offline (encrypted minisign secret keys on the maintainers' machines, never on
  the CDN or the upload runners). Create each with `patch_pack keygen --out <folder outside the
  repository> --name release|channel` (10): it asks for the password twice, writes the
  encrypted `<name>.key` and `<name>.pub`, and prints the key id and the line to append to
  `installer/content-<name>.key.pub`. Keep a backup of each `.key` and its password apart; a
  lost channel or release key is replaced by rotation (below).
- The public keys are compiled in (`include_str!` of `installer/content-release.key.pub` and
  `installer/content-channel.key.pub`), each as a list of trusted key ids. Rotation: ship a
  launcher that trusts the current and the next key, then sign with the next key. Revocation is a
  launcher update that drops a key id.
- **Implemented (phase A):** both files exist and are compiled in (`updater::v2::RELEASE_KEYS`,
  `CHANNEL_KEYS`). Each holds minisign public keys, one per line (a `minisign.pub` can be pasted
  whole: its `untrusted comment:` line and `#` lines are skipped). They ship with no key, which
  keeps v2 off whatever the configuration says. A signature must be a prehashed minisign
  signature by a key of the right list; another key id is invalid.

### 11.2 What must be signed

| File | Signature | Why |
|---|---|---|
| Channel pointer | **Required**, channel key | It decides what is mandatory and pins the official packs. |
| Client release manifest and client index | **Required**, release key | Its files are executed. |
| Official pack manifest | Optional | Authenticated by the pointer's sha256. |
| Official pack index | Optional | Used for history and notes only. |
| User pack manifest and index | Optional, author's key | See 11.3. |

Objects are never signed: their name is their hash, and every manifest pins every object by
sha256 and size.

### 11.3 User packs

- **Data only.** A pack may not list `*.exe`, `*.dll`, `*.asi`, anti-cheat paths or paths outside
  its folder; such a manifest is rejected whatever its signature. Packs install without
  elevation, into their own folders.
- **Signatures are optional.** If a user pack's index or manifest has a signature, the launcher
  verifies it and **pins** the author's public key on first install (shown to the player); later
  updates must be signed by the same key, or the source is flagged and not updated until the
  player accepts the new key. An unsigned pack installs on its hashes alone.
- **Warning setting.** "Warn about unsigned packs" (Content & plugins, off by default) labels
  unsigned packs and asks before each new release of one is installed.
- **Never mandatory.** Only the signed pointer can make a pack mandatory.
- The remaining risk is a deliberately malformed archive or INI that exploits the game's parser;
  signatures would not remove it for third-party packs, so it is the game's to harden.

### 11.4 Threat model

- **Compromised CDN or mirror, or MITM despite HTTPS**: cannot forge the client or official
  packs (pointer and client signatures, pinned hashes). It can withhold (offline play of the
  installed set), replay an older pointer (refused by `sequence` once a newer one was seen,
  bounded by `expires`) or serve garbage (unreachable or invalid, never installed).
- **Compromised user pack host**: can change that pack's data (unsigned), or is refused (signed
  and pinned). It cannot reach the client, the official packs or code.
- **Path traversal or scope escape in a manifest**: `checked_name`, scope rules, the existing
  `plan` containment and reparse-point checks; updates only ever write inside
  `%LOCALAPPDATA%\GeneralsOnline\`, and map packs only inside map folders they own.
- **Decompression bombs and oversized responses**: per-file `zsize` / `size` caps, JSON size
  caps, a total release cap.
- **Processes running as the player changing the client folder**: the client folder is writable
  by the player, like the Documents data folder always was. This is the "malware running as the
  user" case below; the health check (8) catches accidental changes and the anti-cheat protects
  the running game. Code-signing the client exe matters more here, since antivirus heuristics are
  stricter about executables under `AppData`.
- **A player swapping a folder of theirs in under the elevated quarantine**: the machine records
  name the retail folder by path only, so the helper refuses a retail folder that users without
  administrator rights can rename, or below a folder they can rename (13.1 step 5); the cleanup of
  such a folder runs unelevated, with the player's own rights.
- **Out of scope**: local administrators, malware running as the user, players modifying their
  own install on purpose (the health check and the lobby CRC check handle that).

## 12. GenHub export

`patch_pack genhub` writes, from the publish folder, a GenHub publisher definition
(`generalsonline.publisher.json`) and a catalog (`catalog-zerohour.json`) for
[GenHub](https://github.com/community-outpost/GenHub), so GenHub users can install and update
Generals Online through it:

- one catalog entry per component and release, each pointing at a ZIP of that release (built by
  the command, with its SHA-256);
- content types: the client is `gameclient`, gameplay packs `patch`, map packs `mappack`,
  interface packs `addon`;
- dependencies: the client requires the official packs of the pointer, with the versions the
  pointer names; the client is exclusive with GenTool, as GenHub's own examples say.

The launcher never reads these files; GenHub has no manifest signatures, so it is an export, not
a source. The GenHub manifest format is not formally specified and changes between releases; the
exporter pins format version 2 (`MaxSupportedManifestFormatVersion` at the time of writing) and
is best-effort.

## 13. Migration

### 13.1 First run on an existing install

How the launcher installs itself, runs onboarding, queues these steps and batches the ones that
need administrator rights into one prompt is in [`LAUNCHER_LIFECYCLE.md`](LAUNCHER_LIFECYCLE.md).

1. No `client\<channel>\<game>.json`. Fetch the pointer, the client manifest, the official pack manifests and
   the indexes (online needed; offline, the legacy check and Play continue as today).
2. **Adopt:** hash the Generals Online files in the retail game folder and in
   `GeneralsOnlineGameData/`. Files matching the target client or an official pack release are
   copied into the store (hard-linked only if they happen to be on the same volume), so they never
   download.

   **Implemented (phase B3, T7):** `updater::v2::adopt::adopt` as a library; the home calls it
   before `install_target` (T6). Only the paths the target lists are looked at: every file of the
   client release and of each official pack release (variants and options included), each at the
   same relative path below the retail game folder (client files in its root, pack files at their
   data paths such as `GeneralsOnlineGameData\...`), looked up case-insensitively. A file whose
   size and SHA-256 match one the target lists for that path is copied, never hard-linked (a link
   would share the store's read-only attribute with the retail file), into `store\tmp\` while it
   is hashed, and enters `store\files\` through the store's one verified insert; the install's
   object plan (6.2) then finds the body in the store and does not download it. The retail folder
   is only opened for reading; a link or junction below it, or a file that is one, is skipped and
   never followed. The report counts the adopted files and bytes, the bodies already in the store
   and the absent paths, and lists the skipped files (size, hash, link, not a file, unreadable).
3. Build the client folder (6.3) and the official pack release folders (6.4); download what is
   missing.
4. **Settings import:** split `settings.json` (6.8): keys that move to `Options.ini` are written
   there, the rest into `client.json`. If the client already created `client.json` with its
   defaults (6.8), the import re-reads it and writes the imported keys into it, keeping every
   other key; write the built-in profiles and make
   "Generals Online (official)" active. This is the step that switches the player to
   `client.json`. `settings.json` is left in place for the C# launcher (13.2).

   **Implemented (phase B3, T4):** `settings::import::import_settings` as a library, called by
   the home after the first v2 install (T6, below). Nothing moves to `Options.ini` while question 13 is open: every section and
   unknown key goes into `client.json` under the same names, merged key by key into objects
   `client.json` already has, and every key it already has is kept. `plugins.anticheat`
   `easyanticheat` becomes `["genonline_eos"]` (and adds `genonline_eos` to `transport`),
   `goanticheat` becomes `["genonline_anticheat"]`; `data_packs` and `schema_version` are not
   imported. It follows the `client.json` rules of 6.8: a newer `schema_version` is not written,
   an unusable file is an error and stays byte-identical (no backup), and the atomic save happens
   only when a key was imported. The report lists the imported and the skipped keys and whether
   `data_packs.use_community_data_patch` was false, for the imported profile (9.2). A missing
   `settings.json` is a no-op, and `settings.json` is only read.
5. **Cleanup, once:** remove the legacy Generals Online files from the retail game folder (the
   exe, DLLs, anti-cheat files and data files, never the retail `.scb` scripts; deletion baseline:
   the legacy
   `.generalsonline-files.json` plus `delete_before_update`, bounded to paths a client or official
   pack release lists, and moved to the quarantine rather than deleted). When the game folder needs
   administrator rights this is one elevated step; if the player declines, the launcher still
   works and the health check (8) keeps listing them as unmanaged overrides.

   **Implemented (phase B3, T7):** `updater::v2::cleanup::run_cleanup` as a library; the caller
   supplies whether the v2 client launched successfully once (assumption of S9: until then nothing
   is touched, so the legacy client still works). The candidates are the files the legacy install
   placed in the retail folder (root `install` of `.generalsonline-files.json`, and the `install`
   rules of `delete_before_update`, recursive ones included) that a v2 client or official pack
   release of the target lists, present as plain files; never `Data\Scripts\SkirmishScripts.scb`
   or `MultiplayerScripts.scb`, never a documents-root entry, nothing outside the retail folder,
   nothing through a link. The legacy launcher executables (`GeneralsOnlineZH.exe`,
   `GeneralsOnlineZH_30.exe`, `GeneralsOnlineZH_60.exe`, `GeneralsOnlineZH_TestEnvironment.exe`,
   `EAC_LaunchGeneralsOnline.exe`, compared like Windows, without regard to case) are excluded by
   a fixed list, whatever a v2 release, the inventory or a staged request lists; the unelevated
   candidates, the helper's re-check and the move itself each refuse them. Each file is moved by
   one rename to `quarantine\<YYYY-MM-DD>\<relative path>` (7.1); when the quarantine is on another
   volume, by a copy, a flush, a size check and then the delete of the source (the copy is removed
   again if the source cannot be deleted). The move is the same code elevated or not
   (`fsutil::move_held`). The retail folder is opened once per run (`fsutil::HeldRoot`) and held
   without share-delete until the run ends, so it cannot be renamed aside or replaced by a junction;
   the inventory is read through that handle, never by path. The elevated helper refuses a retail
   folder that is itself a link or junction: the machine records hold only its path, so comparing
   two opens of that path could not tell a folder swapped before both, while a refused link plus a
   held handle means the folder used is the one at the recorded name. (A player's own, unelevated
   run follows a game folder that is a junction.) After the checks by path, every folder from the
   held retail folder down to the file and from the data root down to the target folder is opened
   relative to its held parent
   (`NtCreateFile` with `FILE_OPEN_REPARSE_POINT`), refused if it is a link or junction, and held
   without share-delete until the move is done, so it cannot be renamed, deleted or replaced by a
   junction. The file is opened the same way (a plain file with one name; a hard-linked file is
   refused), renamed by handle into the held target folder (`NtSetInformationFile`, relative name,
   never replacing a file), or, across volumes, copied into a new file created in the held folder
   and deleted by handle. A link swapped in after the checks fails that file and moves nothing.
   Nothing is renamed in place, a file already in the quarantine is not overwritten, and one file
   failing never stops the others. When the retail folder is not writable
   (`inprocess::probe_folder`), `run_cleanup` returns the request instead: the caller stages it
   (`cleanup::stage_request`, `<staging>\quarantine.json`) and adds the helper job
   `quarantine_legacy_files`, always last in the batch ([`LAUNCHER_LIFECYCLE.md`](LAUNCHER_LIFECYCLE.md)).
   The helper accepts only a folder the machine's records name for that game (or, with
   `--data-dir`, a folder inside the sandbox). It then holds the folder and refuses it, moving
   nothing and reading no inventory, when users without administrator rights can rename it or a
   folder above it (`fsutil::renamable_by_non_admins`, in the sandbox too): the machine records
   hold no folder identity, so a folder of the player's could otherwise have been renamed into
   the recorded path before it was held. It reads the owner and DACL of the held folder through
   its handle, and of each folder above it up to the volume root by the handle's final path, and
   refuses when a folder below the volume root has an owner other than Administrators, SYSTEM or
   TrustedInstaller, or an ALLOW ACE applying to that folder itself (not inherit-only) gives
   another SID `DELETE`, `WRITE_DAC`, `WRITE_OWNER`, `GENERIC_WRITE` or `GENERIC_ALL`; when a
   parent up to and including the volume root gives another SID `FILE_DELETE_CHILD` (or
   `GENERIC_WRITE` / `GENERIC_ALL`); on a NULL DACL; or when any of it cannot be read. DENY ACEs
   are ignored, which only refuses more. Such a folder is the player's to clean: the elevated step
   is only used when the player cannot write the folder. The helper then checks every file again
   against the folder's
   inventory and `delete_before_update` (it cannot re-derive the v2 lists), moves them with the
   same function and writes `<staging>\quarantine-result.json`; `cleanup::finish_elevated` then
   records it. A declined prompt leaves the files and the record untouched, so the cleanup is
   offered again. After a run, `cleanup.json` records the date, the retail folder, the moved and
   the failed files per game, and that game is never cleaned up again.
6. Files Control Bar Pro installed through an earlier launcher are removed as today
   (`controlbar.rs`); Control Bar Pro returns as an interface pack once published in this format.

**Implemented (phase B3, T6):** the home runs these steps through `crate::v2_home` when v2 is in
use (13.2) and its "Update and play" installs a target. Step 1 is the v2 check of 6.1; with no
record `client\<channel>\<game>.json` the update first adopts (step 2), then installs the target
(step 3, `install_target`), then writes both built-in profiles from the installed packs
(`profiles::write_builtins`) and rewrites every profile entry of a pack whose folder changed
(`profiles::rewrite_pack_folder`, 6.4 step 4). Step 4 runs once per game, after its first
successful v2 install: `import_settings(settings.json, client.json)`; when
`use_community_data_patch` was false there, a player profile "Imported settings" (a duplicate of
the official one with `community_patch` off) is made and set active, but only when the game's
target has a `community_patch` pack that the pointer does not mark mandatory (otherwise one line
is logged); without it the official profile is made active. That the import ran is recorded per
game in `%LOCALAPPDATA%\GeneralsOnline\v2-home.json` (`settings_imported`), beside
`cleanup.json`, so it never runs again, even after a failure (logged). No step needs elevation.
Step 5 waits for the v2 client: after a v2 Play whose process started, the home records the
game in `v2-home.json` (`launched_once`); from then on, whenever the home has a valid target, no
game process runs (by name, and any process from a v2 client folder) and no update installs, it
calls `cleanup::run_cleanup` with `launched_once`. A writable retail folder is cleaned in the
launcher; one that needs administrator rights is cleaned by setup's administrator job run
(`--apply-jobs` with the one job `quarantine_legacy_files`), offered at most once per launcher
run when the game has just closed or a check found the target; a declined prompt leaves the files
and the next launcher run offers it again. Play waits while the cleanup moves files.

### 13.2 Coexistence with the legacy format

- The CDN keeps serving `manifest.json` and the zip, produced by `patch_pack legacy`, until the C#
  launcher is retired.
- The Rust launcher uses v2 on a channel when `content_format` in `updater.settings.json` is `v2`
  for that channel **and** the installed client reports the pack-aware data layer and `-setCwd`
  support (its `-describe` output, 6.8); the legacy code path stays until cutover, behind that
  switch.
- **Implemented (phase A, per channel since 2026.11):** `content_format` maps each channel to its
  format: `{ "live": "legacy", "test": "v2" }` in the shipped configuration, so live keeps the
  legacy check, update and Play until a live v2 release exists and only the test channel uses v2.
  A channel it does not name is `legacy`; `legacy` and `v2` are the only values that parse, and
  the older single value (`"legacy"` or `"v2"`) still parses for every channel. Only
  `updater::v2::enabled(settings, channel)` reads it, and it also needs both key lists (11.1) to
  hold a key. The legacy check, download and install do not read it and are unchanged.
- **The Live/Test choice:** the home's channel menu is offered when the legacy test executable
  exists or the test channel uses v2. Picking Test selects the game's built-in Test profile
  (`test-<game>`, written without packs when missing; the next v2 install fills them in) and
  Live the official one (`official-<game>`), besides the legacy `channel` key; when either channel
  uses v2 the game check runs again, so the home's path follows the choice.
- **Anti-cheat on a v2 channel:** with v2 enabled for the active profile's channel and its client
  installed, Options' anti-cheat choice, the EOS plugin check, the Easy Anti-Cheat launcher check
  and the Easy Anti-Cheat setup lookup use `client\<channel>\<game>\` (its
  `genonline_<game>_protected.exe`, `plugins\genonline_eos\` and
  `EasyAntiCheat\EasyAntiCheat_EOS_Setup.exe`) instead of the retail folder. Without a setup in
  any searched folder the launcher still extracts `easy_anticheat.installer_archive_path` from
  the legacy release zip.
- **Implemented (phase B3, T2):** `updater::v2::use_v2` is the gate: `Gate::V2` needs v2
  `enabled` and a client that described itself (6.8) with a `requires_launcher` not above this
  launcher; a higher one, or one this launcher cannot read, is `Gate::LauncherTooOld` (compared
  as `min_launcher` is, 6.7; the client's `"2026.11.0"` needs launcher 2026.11.0 or later; 1.0.16 was too old).
  Not enabled, no client, an old client or a failed `-describe` is `Gate::Legacy`. The gate only
  decides what to start: with no client yet the home still offers the first v2 install.
- The C# launcher only knows the retail game folder. A player who goes back to it gets a full
  legacy reinstall there, which is safe: old clients ignore the folders under `%LOCALAPPDATA%`,
  and a new client never reads `settings.json`: without `client.json` it uses its built-in
  defaults (6.8).

### 13.3 The `execrc_60` server gate

The pointer decides what to install. The gate (IEEE CRC-32 of `genonline_zerohour.exe`) becomes a
consistency check: if it differs from the live client release's `exe_file_crc32`, the launcher
re-fetches the pointer once (bypassing caches) and then shows "the server expects a different
version, try again shortly". See open question 3. Phase A: the v2 check does not consult the gate.

## 14. Open questions

1. Answered: Generals Online ships no `SkirmishScripts.scb` or `MultiplayerScripts.scb`; it uses
   the retail copies, which the health check verifies by hash (3.1, 8).
2. Easy Anti-Cheat outside Program Files: does EAC (its launcher, the `EasyAntiCheat\` folder next
   to the exe in `client\live\`, and the service installed elevated) work with the game in a
   per-user folder? Not verified; it needs a real test install before the layout is final.
   Running from that folder at all needs `-setCwd` in the client (6.8).
3. Can the backend serve `execrc_60` from the live pointer (or accept a set of CRCs during a
   rollout), so the gate and the CDN cannot disagree?
4. Replays: can the game be told to use a separate user data folder, so a replay instance never
   touches the live Documents content?
5. Pointer expiry: is 90 days with offline re-signing acceptable?
6. Storage cap: keep releases for 90 days plus pinned ones, or a size cap (for example 20 GB)?
7. Can the game build publish the game exe CRC per build, for the client manifest's
   `crc.game_exe`?
8. Is `gen-ini-check`'s GO mode (and a port of GenCRC's `ExeCRC`) the agreed reference for the
   launcher's CRC computation, with a check against the game's version label value?
9. Client data layer (#648): it must load pack folders from the `-packs` file (6.8) in
   tier order, refuse a file whose `game` is not the running game (one log line, built-in
   defaults; agreed 2026-11-13, client T18), honour per-tier `exclude` lists including the two retail `.scb` scripts, and read a
   replay's temporary pack list file. Key names and the `-describe` `data_layer` block are
   deferred until the CRC port (6.8).
10. Who writes and approves notes for the client, `generals_online` and `community_patch`, and is
    plain headings plus items enough?
11. Control Bar Pro: who publishes it as an interface pack (the Generals Online team mirroring
    gentool.net's files with hashes, or its author)?
12. Should the game embed the active pack releases in replays, so 7.3 does not depend on the
    launcher's session log?
13. Settings split (6.8): which `settings.json` keys move to `Options.ini` and which stay in
    `client.json`, and do new Generals Online keys in `Options.ini` get a prefix (such as `GO_`)
    or only a check against upstream's `OptionPreferences` before they are named?
