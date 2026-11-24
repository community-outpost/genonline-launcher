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
   player (Detours sandbox, not built yet).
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
thumbnail. The thumbnail is the map's own preview `<name>.tga`, shrunk to 72 px (`maps::thumbnail`);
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

Playing a legacy build's replay (the legacy player), the release script reporting the identity,
and deleting maps.
