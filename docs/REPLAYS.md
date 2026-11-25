# Replays: which client plays a replay

A replay plays only with a client whose game logic matches the one that recorded it. The replay
header (`RecorderClass::readReplayHeader`) names that client and its data:

| Header field | Meaning |
| --- | --- |
| `exeCRC` | The exe CRC the recording client wrote: `RTS_REPLAY_EXE_CRC` when it was built with one, else the CRC `GlobalData::generateExeCRC` computes (the exe, the version number and the retail `SkirmishScripts.scb` and `MultiplayerScripts.scb`). An upstream retail compatible VC6 build writes the retail CD, Steam or EA App CRC (`0x3b6fb2cf`, `0xf6a4221b`, `0xc4181eb9`). |
| `versionTimeString` | `TheVersion->getUnicodeBuildTime()`: `__DATE__` and `__TIME__` of `WinMain.cpp` inside the localized `Version:BuildTime` text. The launcher reads the date and the time out of it (`replays::BuildTime::find`), never the text. |
| `iniCRC` | The INI checksum (`XferCRC` over the INI files the game loaded), which names the data set. |

## The release manifest

A release manifest may carry `replay` (`replays::ReplayIdentity`), the values the built client
reports; launchers before it ignore the field, and the version's `.release.json` keeps a copy:

```json
"replay": {
  "exe_crc": "09E084C5",
  "compatible_exe_crcs": ["3B6FB2CF", "F6A4221B", "C4181EB9"],
  "build_time": "2026-11-23T18:57:51"
}
```

- `exe_crc`: what the client writes into replays.
- `compatible_exe_crcs`: the other exe CRCs whose replays it plays: its real exe CRC when it
  writes another one, and `RTS_REPLAY_COMPATIBLE_EXE_CRCS` (`isReplayExeCRCCompatible`).
- `build_time`: its build time. The release tag is the manifest's `release`.

`examples/publish.rs` takes them as `--replay-exe-crc`, `--replay-build-time` and
`--replay-compatible-crcs`. Nothing is uploaded with them yet.

## Choosing the client (`replays::player_for`)

1. **A published client.** Every client the launcher knows the identity of whose `exe_crc` or
   `compatible_exe_crcs` holds the replay's exe CRC; the newest by build time plays it. So retail,
   upstream retail compatible and compatible builds all go to one current client, because their
   game logic is compatible.
2. **The exact legacy build.** Else the legacy build of `config/legacy-clients.json` with the same
   exe CRC **and** the same build time (a dev build can write another build's CRC, the build time
   tells them apart; release builds are clean, so theirs is unique). The launcher cannot play it:
   its row says "Recorded with <build>" and has no Play.
3. **Retail.** Else, for Zero Hour, an exe CRC a retail 1.04 game writes (the CD, Steam or EA App
   start value of `replays::RETAIL_EXE_CRCS`, then the version and the retail scripts,
   `replays::retail_replay_crcs`; retail compatible builds fake the CD one): "Recorded with Zero
   Hour 1.04", no Play either.
4. **Unknown.** Else no client is known: "No known client".

On the replays of the development machine (71 files), step 2 alone finds 34: 021326_QFE2 (1),
032926_QFE1 (1), 032926_QFE2 (1), 032926_QFE5 (9), 062026 (18), 081326_QFE3 (4). The other 37 are
development builds and the new client, which step 1 covers once releases publish their identity.

## The data set (`replays::data_set_for`)

The INI CRC only chooses the data for the chosen client. The table comes from the files
(`inicheck`, test `ini_crcs_of_the_replay_data_sets`), in both `XferCRC` flavours: the legacy
client and retail byte-swap, the new clients (`RETAIL_COMPATIBLE_CRC` 0) do not.

| Data set | Legacy client and retail | New clients |
| --- | --- | --- |
| Zero Hour retail | `FEAAE3F3` (replays) | `DDF31B10` (replay) |
| Zero Hour + community patch 1.0.0 | `CF568FE6` (replays) | `E2125B44` |
| Zero Hour + community patch 1.0.1 | `81FB5632` (replays) | `9769B2B3` |
| Generals retail | `98FA8CC7` | `B5467F64` |

A value outside the table (a mod, other packs) has no known data set.

## The Replays and Maps pages

The page tabs beside Overview open them (`ui/screens/library.slint`, `src/library.rs`,
`src/library_ui.rs`); each loads on a worker thread when it opens. Replays lists the `.rep` files
of the user data folder, newest first: the map thumbnail, the file name, the players (`S=`), the
map and the date, and which client plays it (`player_for`). Maps lists the folders of
`<user data>\Maps` that hold `<name>.map`, then the official maps of every archive of the game
folder and its subfolders (Steam keeps Generals' maps in `ZH_Generals\maps.big`), each with its
thumbnail. It shows only the maps the game offers in its skirmish and multiplayer lists: the ones
whose `isMultiplayer` is set in the game's `MapCache.ini` (each archive's own for official maps, the
user data folder's for the player's), as the game's `populateMapListbox` does. A map of the
player's that the cache does not list yet is shown, since the game would then set the flag from its
start positions. On the retail Steam data that is 64 of 150 official Zero Hour maps and 23 of 55
Generals maps (2026-11-25); the campaign, challenge and test maps no longer show. Replays still
find their map among all of them.

Each page has a search and filters under its header, kept for the session (`Library` global,
`library::select`). Replays: the words of the search must all appear in the file name, the players or
the map; the period (any time, the last 7 or 30 days), the order (newest or oldest first) and
"Plays here" (a client on this machine plays it). Maps: the name; official or custom, the number of
start positions (from the game's `MapCache.ini`) and the order (by name, or most players first).
The game is the rail's: each game keeps its replays and maps in its own user data folder.

**Add** on each page opens a file picker, and files dragged onto the window while Replays or Maps
is open are added too (winit's `DroppedFile`, with a highlight while they hover; `imports`). A
replay must read as one (its header) and goes into the `Replays` folder of its game: Generals when
its INI CRC is a Generals data set, else Zero Hour. A map is a `.map` file with the files beside it,
a map folder, or a zip file that holds one map; the map file must start as a map does (`CkMp`,
`EAR`, `ZL<n>`). It goes into its own folder of the rail game's `Maps`, through a hidden staging
folder and one rename. A name in use gets ` (2)` and on, never an overwrite; a renamed map's own
files take the new name, since the game finds `<folder>\<folder>.map`. From a zip file only the
map's folder is taken, without subfolders, and a name that leaves the archive is skipped.

**Delete** on a map of the player's moves its whole folder to the Recycle Bin after the same
question as a replay (`shell::recycle_folder`). Official maps have no Delete, and neither have the
quick match maps the launcher installed (the `documents` entries below `Maps` of the inventory in
the game folder, which the Managed maps check reads); their rows say "Quick match map". The
launcher keeps no map cache of its own; the game drops a deleted map from its `MapCache.ini` at
its next start. The thumbnail is the map's own preview `<name>.tga`, shrunk to 72 px (`maps::thumbnail`);
a map without one shows the map glyph. On the development machine all 71 replays find their map
and all 467 previews decode.

**Play** (`library::plan_replay`) starts the replay with the installed client version that
plays it: its plain exe (never Easy Anti-Cheat), `-replay <file>`, `-setCwd <retail folder>` and
the data the replay ran with as a `-settings` overlay (the client's baseline, plus
`versions\community_patch@<version>` for a patch data set); nothing is saved. A replay whose INI
CRC is in no known data set plays with the player's own data. An installed version whose manifest
published no identity gets one computed from its exe (`replays::local_identity`); for the new
client on the development machine it equals its replay (`09E084C5`, built 2026-11-23 18:57:51).
**Delete** asks first, then moves the file to the Recycle Bin (`shell::recycle_file`).

## Not built yet

Playing legacy and retail replays (an earlier sandboxed replay player did, and was removed; the
launcher deletes the `%LOCALAPPDATA%\genonline\legacy` folder it left once), and the release
script reporting the identity.
