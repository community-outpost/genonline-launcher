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
   tells them apart; release builds are clean, so theirs is unique). It plays through the legacy
   player (below).
3. **Unknown.** Else no client plays it.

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

## The legacy player

A legacy build cannot be rebuilt and has no `-setCwd`: its `WinMain` makes its own folder the
working folder, and it reads its user data from the real Documents folder. Play on a legacy
build's replay (`library::plan_legacy_replay`, `src/legacy_player.rs`) therefore:

1. Fetches the build's archive from the CDN the first time (`config/legacy-clients.json`,
   checked by size and SHA-256) and extracts only `GeneralsOnlineZH_60.exe` (checked by its
   `exe_sha256`), the DLLs and `cacert.pem` beside it, and its `Maps` and
   `GeneralsOnlineGameData` folders into `<LocalAppData>\genonline\legacy\clients\<build>`.
   The Easy Anti-Cheat files, the plugins, the launcher stub and the bundled installers stay in
   the archive, so the protected exe is never there to start.
2. Fills the sandbox Documents folder `legacy\documents`: its Zero Hour user data folder holds
   only the replay, the replay's map when it is a user map, and the community patch of the
   replay's data set (the INI CRC in the retail flavour, which the legacy client computes) as
   `GeneralsOnlineGameData\500_900_CommunityPatch_CoreINI.big`.
3. Starts `legacy_player.exe <hook> <client> <retail folder> <sandbox Documents> -replay
   <name>`, offline and without Easy Anti-Cheat. The player and its hook
   (`legacy_player/player.cpp`, `legacy_player/hook.cpp`) are 32-bit like the client and built
   with Microsoft Detours (`third_party/detours`, pinned commit in its README) by `build.rs`;
   the launcher embeds them and writes them to `legacy\player`. The player injects the hook
   with `DetourCreateProcessWithDllEx` and keeps the client in a job, so the client ends when
   the player does. The launcher is 32-bit too, but the player stays its own process: the game
   monitor tracks it like any client start, its job ends the client with it, and the launcher
   links no C++.

The hook moves `SetCurrentDirectory` of the client's own folder to the retail folder, sends paths
below `<retail>\Maps` and `<retail>\GeneralsOnlineGameData` to the client's own copies (file
opens, attributes and searches, in both the ANSI and the wide forms), and answers the Documents
folder of `SHGetSpecialFolderPath`, `SHGetFolderPath` and `SHGetKnownFolderPath` with the sandbox.
Without the sandbox settings it refuses to load, so the client never starts outside it.
`tests/slow/legacy_player.rs` runs the player with a stand-in client (`legacy_player/probe.cpp`)
that does what the client does at start; a real legacy client is not started by the tests.

`build.rs` needs the 32-bit MSVC tools for this. A host without them (the Linux cross-build of
`installer/release.sh`) builds a launcher without the player, which keeps Play off for legacy
builds' replays.

## Retail replays in the Steam game.dat

A replay whose exe CRC is one a retail 1.04 game writes (the CD, Steam or EA App start value of
`replays::RETAIL_EXE_CRCS`, then the version and the retail scripts, `replays::retail_replay_crcs`;
retail compatible builds fake the CD one) and that no published client plays goes to the retail
game itself when the retail folder holds the Steam `game.dat` (`replays::steam_game_dat`, CRC
`F6A4221B`). The legacy player starts it like a legacy build, in the same sandbox, offline.

Retail has no `-replay`, so the hook starts the replay itself, but only in that one file: its PE
timestamp `0x4230C05B` and the code at every address below must match, or a `game.dat` asked for
a replay refuses the hook and does not start.

| Address | What it is |
| --- | --- |
| `0xA2B9F4` | `RecorderClass* TheRecorder` |
| `0x48CDB0` | `Bool RecorderClass::playbackFile(AsciiString)`, which the replay menu's `loadReplay` (`0x6C94F8`) calls |
| `0x4A6D7B` | `GameLogic::update` calling `TheRecorder->update()`, vtable slot 4 |
| `0xA2BBEC`, `+0x94`, `+0x3C` | `GameLogic* TheGameLogic`, its game mode and its logic frame |

The hook counts logic frames through the recorder's update and, from the game's message pump
(`PeekMessageA`, between two frames, on the game's thread), calls `playbackFile` with the replay
name once the game is at the menu, as the replay menu does. The legacy player passes
`-quickstart` (no logos, no shell map), so retail's menu runs in game mode 6 (none) about 4
seconds after the start; with the shell map it is mode 4. `GameLogic::update` reads the CRC
interval of the game info, which only a running game has, in every other mode, so the hook waits
for one of these two (an earlier start crashed retail there). Should a start lack `-quickstart`,
the hook skips the intro videos (`EA_LOGO`, `sizzle_review`) by reporting them missing. Generals
Online clients need none of this: their `-replay` already turns off the intro, the logos and the
shell map (`parseReplay`), which leaves `-quickstart` only the window animations, so the new
clients' replay starts do without it. The argument is the game's
`AsciiString` buffer with a reference count far above zero, so the game never frees it. The hook
writes what it did, with the seconds since it loaded, to `legacy_player.log` in the sandbox
Documents folder: each change of the game mode, and every 5 seconds the mode, the logic frame and
whether the game window is in front.

Measured on 2026-11-25 with the Steam `game.dat`, a replay and a per second count in the hook: the
file hooks ran about 2000 to 7000 times a second while the game loaded and under 40 times a second
after that, at most 7 ms a second, and with them off the game drew the same 31 frames a second.
Retail draws and runs its logic at 30 frames a second, so a replay in `game.dat` looks slower than in
a Generals Online client, which draws faster; the hook does not slow it. Later runs that day, with
the same hook and with or without `-quickstart`, ran at about 6 logic frames a second with the
window in front, so the speed also depends on the machine at the time; the progress lines of the
log show the rate a run got.

Checked on 2026-11-24 with the Steam `game.dat` and `00000000_Instance07.rep` (Twilight Flame,
retail data): the replay started 26 seconds after launch, the game ran in mode 3 (`GAME_REPLAY`)
and showed the replay's base, and nothing was written outside the sandbox. A retail replay shows
"Press F to toggle Fast Forward", which plays it faster.

## Not built yet

The legacy player in the Linux cross-build, the release script reporting the identity, and
deleting maps.
