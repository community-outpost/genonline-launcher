# How the INI checksum works

> Moved from the standalone gen-ini-check tool, commit 6066582 (MIT, same authors); it is now
> maintained here with the engine in `src/inicheck/`. "gen-ini-check" below means that engine;
> its tests are now `tests/inicheck_retail.rs` and `tests/inicheck_synthetic.rs`.

This document records what `gen-ini-check` models and where each rule comes from. Scope is
Zero Hour with GeneralsOnline rules; setup's retail mode (Zero Hour against `RETAIL_CRC`, Generals
against `GENERALS_RETAIL_CRC` in Generals' load order) is described in §7.
**VERIFIED** means read in source and/or reproduced by a test on real data;
**INFERRED** means reasoned from code or comments but not directly observed.

References:

- `GV` = `D:\Projects\GenVersion` (Go reference implementation, commit 88ef604).
- `GGC` = `D:\Projects\GeneralsGameCode`, committed `HEAD` (TheSuperHackers-based tree).
- `GO` = GeneralsOnline GameClient `main` @ 6ff4044 (2026-10-02), read from the sparse
  clone `goclient-ref` and the identical local ref `GeneralsOnline/main` (same commit).
- `SRV` = `D:\Projects\GOServices` (GeneralsOnline server, commit 76cff940).

## 1. The checksum algorithm — VERIFIED

- One `XferCRC` ("lightCRC") is opened before the file systems start and closed after the
  last CRC'd subsystem: `GGC GeneralsMD/Code/GameEngine/Source/Common/GameEngine.cpp:430-431,665-666`
  (`GO …/GameEngine.cpp:492-493,732-733`).
- Every line read by `INI::readLine` is fed to the CRC (`GGC Core/GameEngine/Source/Common/INI/INI.cpp:445-511`):
  the line ends at `\n` or after `INI_MAX_CHARS_PER_LINE` = 1028 chars (`INI.h:60`), `;` starts a comment,
  bytes 1..31 become spaces, and `strlen` stops at the first NUL.
- `XferCRC::xferImplementation` adds whole 32-bit words byte-swapped (`htobe`), and the 1..3 byte
  tail little-endian without swap; `addCRC` is `crc = (crc << 1) + v + (crc >> 31)`; `getCRC`
  returns the byte-swapped value (`GGC Core/GameEngine/Source/Common/System/XferCRC.cpp:95,123,165`).
  Ported from `GV internal/checksum/checksum.go:20-80` (identical).
- Differences from GV: GV does not truncate at NUL bytes and does not split lines longer than
  1028 chars. Splitting never changes the CRC (1028 is a multiple of 4), NUL bytes would.
  `gen-ini-check` follows the engine.

## 2. Which INI files are included — VERIFIED

`initSubsystem(sys, path1, path2, &xferCRC)` calls `INI::loadFileDirectory` for path1 then path2
(`GGC Core/GameEngine/Source/Common/System/SubsystemInterface.cpp:154-166`). Zero Hour order
(`GGC GeneralsMD/.../GameEngine.cpp:456,490-493,524-527,555-556,567-573,586,601,613,616`):

`Default\GameData`+`GameData` → (loadMods) → `Default\Water`, `Water`, `Default\Weather`, `Weather`
→ `Science`, `Multiplayer`, `Terrain`, `Roads` (each Default + normal) → `Rank` → `PlayerTemplate`
→ `FXList` → `Weapon` → `ObjectCreationList` → `Locomotor` → `SpecialPower` → `DamageFX` → `Armor`
→ `Object` → `Upgrade` → `AIData` → `Crate`. Same table: `GV internal/gamecrc/gamecrc.go:268-272`.

`loadFileDirectory("X")` reads `X.ini` (if it exists), then every `*.ini` under `X\`: files directly
in the folder first, then files in subfolders, each group in case-insensitive sorted order
(`INI.cpp:192-268`). Not included: `CommandMap`, `MappedImages`, language/`Data\<Language>` files,
`GameDataDebug` (null xfer), map.ini (maps load later with their own data).

The engine itself checks the partial CRC after GameData+Water+Weather against the retail
value (`ZH 0xA1E7F8E6`: `GameEngine.cpp:520`). `gen-ini-check` reproduces that constant from the
retail archives (`tests/inicheck_retail.rs`) — this independently confirms algorithm and order.

**Generals 1.08** (`engine::load_order_for(Reference::Generals)`, `GGC Generals/Code/GameEngine/Source/Common/GameEngine.cpp:387-508`)
reads the same list without the two Weather steps (Generals has no Weather subsystem). Its retail
CRC is `GENERALS_RETAIL_CRC` = `0x98FA8CC7` (`GV docs/api.md:31-32`); the engine's checkpoint
after GameData+Water is `GENERALS_RETAIL_CHECKPOINT_CRC` = `0x2E876341`, and the CRC after
`Object` is `0xD9A74E13`. All three are reproduced from the GenVersion Generals snapshot
(`tests/inicheck_retail.rs`), and the Steam Generals install gives `98FA8CC7` too (ignored test
`real_generals_install_is_retail`, `GENERALS_STEAM_DIR`). Weather files are therefore not
CRC-relevant for Generals (`engine::is_crc_relevant_for`). The line rule is the Zero Hour one
(`crc.rs`): EA's released Generals source has an older `INI::readLine` that does not reproduce the
retail value, while the Zero Hour rule does (VERIFIED on both data sets above).

## 3. Where files come from (precedence) — VERIFIED

1. **Loose files beat archives.** `FileSystem::openFile` tries `TheLocalFileSystem` first and only
   then `TheArchiveFileSystem` (`GGC Core/.../System/FileSystem.cpp:175-216`; `GO FileSystem.cpp:191,216`).
   File listings are the union of both (`FileSystem.cpp:286-290`). The local file system is
   relative to the game folder, so only `<game>\Data\INI\…` matters (the user data folder is not
   searched for these files).
2. **Game-folder archives, recursive, alphabetical, first wins.** `Win32BIGFileSystem::init`
   loads `*.big` from `""` with `getFileListInDirectory(…, TRUE)` (recursive) into a
   `FilenameList` = `std::set<AsciiString, less_than_nocase>` (`FileSystem.h:66`, `STLTypedefs.h:233-239`),
   i.e. case-insensitive path order (`GO Win32BIGFileSystem.cpp:54-71,243-270`). Each archive is
   added with `overwrite=FALSE`, which *appends* to the per-file list; lookups use the first entry
   (`ArchiveFileSystem.cpp loadIntoDirectoryTree`, `GO :130-190`, `getArchiveFile`). So the
   alphabetically first archive path wins. Note that subfolders count (Steam ZH ships
   `ZH_Generals\INI.big`; "inizh.big" sorts before "zh_generals\…").
3. **Zero Hour also loads the Generals install.** After the game folder, `GetStringFromGeneralsRegistry("", "InstallPath")`
   (HKCU then HKLM `SOFTWARE\Electronic Arts\EA Games\Generals`, 32-bit view;
   `GO GeneralsMD/.../System/registry.cpp:122-131`) → `*.big` there are appended (`Win32BIGFileSystem.cpp:61-69`).
   They only add files Zero Hour does not have. GV models this only as an opt-in
   `--fallback-generals-root` and with *overwrite* semantics (`GV gamecrc.go:131-152`, `addArchive(…, true)`),
   which differs from the engine; `gen-ini-check` appends like the engine. On the user's machine both
   give the same CRC because the Generals folder adds no new CRC-relevant files.
4. **`Data\INI\INIZH.big` is ignored.** TheSuperHackers/GeneralsOnline skip any path ending in
   `Data\INI\INIZH.big` (`GO Win32BIGFileSystem.cpp:252-258`, comment: EN/CN/KR SKUs shipped a
   duplicate, retail deleted it at startup but that fails on read-only installs). GV always skips it
   for ZH (`GV gamecrc.go:47-50`). `gen-ini-check` skips it too and lists it as "ignored" in the
   details; it is never a cause. A copy of `INIZH.big` anywhere else (for example `Backup\INIZH.big`)
   is a normal archive and, if it sorts first, wins.
5. **`loadMods` after GameData** (`GGC GeneralsMD/.../GameEngine.cpp:477`, `GO :544`):
   - GeneralsOnline community patch (`GO Core/.../ArchiveFileSystem.cpp:234-255`): when
     `settings.json` `data_packs.use_community_data_patch` is true (default true:
     `GO GeneralsOnline_Settings.h:142`, keys `GeneralsOnline_Settings.cpp:39-40`, file
     `<UserData>\GeneralsOnlineData\settings.json` `:101-103`, legacy `<game>\GeneralsOnline_settings.json`
     is migrated over it `:114-121`) and no `-disableCommunityDataPatch` (`CommandLine.cpp:1102,1188`),
     `<UserData>\GeneralsOnlineGameData\500_900_CommunityPatch_CoreINI.big` is inserted with
     `sortedByName=TRUE`: before the first existing entry whose archive *base name* sorts after
     `500_900_CommunityPatch_CoreINI.big` (`ArchiveFileSystem.cpp:170-178`). Archives such as
     `!Hotkeys.big`, `000_….big`, `340_….big` therefore beat the patch; `INIZH.big`, `990_….big` lose.
     GV's `--sideload <file>` uses the same base-name rule (`GV gamecrc.go:85-96`).
   - `-mod <file|folder>` (`CommandLine.cpp:1055-1100`, relative to the user data folder) is
     loaded with `overwrite=TRUE` (front of the list: wins over everything except loose files).
   - Because `loadMods` runs after GameData, neither the patch nor `-mod` can change the
     GameData part of the CRC.
6. **User data folder** = `Documents\<UserDataLeafName>\` (HKCU/HKLM `…\Command and Conquer Generals Zero Hour`
   value `UserDataLeafName`, default "Command and Conquer Generals Zero Hour Data";
   `GO GeneralsMD/.../GlobalData.cpp:1132-1146`).
7. **Retail Generals** (`scan::scan_retail_for(Reference::Generals, …)`, `GGC Generals/.../Win32BIGFileSystem.cpp:54-71,219-227`):
   the same rules 1 and 2 (loose files first, then the game folder's `*.big`, recursive,
   case-insensitive path order, the alphabetically first archive wins), and nothing else. The
   second-folder load of rule 3 is under `#ifdef RTS_ZEROHOUR`, so Generals reads no registry
   fallback; the skip of rule 4 is a Zero Hour (TheSuperHackers) rule, so a Generals folder's
   `Data\INI\INIZH.big` is an ordinary archive (it sorts before `INI.big` and wins); rules 5 and 6
   do not apply to retail. The line rule is Zero Hour's (§2: EA's released Generals `readLine`
   does not reproduce the retail value).

Install discovery: EA registry keys from `GV internal/installpath/installpath.go:12-15` (32-bit view first),
plus Steam `libraryfolders.vdf` + `appmanifest_2732960.acf` (Zero Hour). A folder counts as Zero Hour
when it holds `INIZH.big` (`GV gamecrc.go:316-336`).

GeneralsOnline counts as installed in a Zero Hour folder when a `GeneralsOnline*.exe` sits in it or
`<UserData>\GeneralsOnlineData` exists. Otherwise the tool shows "GeneralsOnline isn't installed in
this Zero Hour folder" and does not fall back to retail rules.

## 4. Who decides "modded", against what — VERIFIED

- There is **no allowlist** of INI CRCs on the server, and so **no fixed "correct" checksum** on
  GeneralsOnline. `SRV` only stores `ini_crc` per lobby / matchmaking session
  (`LobbiesController.cs:271-289,338`, `MatchmakingManager.cs:743` "crcs must match"); login does
  not look at it (`LoginWithTokenController.cs:144-145` only records `exe_crc`).
- The client sends `ini_crc` at login and when hosting/matchmaking (`GO OnlineServices_Auth.cpp:322,522`,
  `OnlineServices_LobbyInterface.cpp:1527`, `OnlineServices_MatchmakingInterface.cpp:86`).
- "Modded" is relative: a lobby whose `exe_crc` or `ini_crc` differs from yours is coloured as a
  CRC mismatch and gets the `TOOLTIP:InvalidGameVersion` tooltip (`GeneralsOnline/main:Core/GameEngine/Source/GameNetwork/GameSpy/LobbyUtils.cpp:406-413,824-827`, not in the sparse clone);
  matchmaking only groups identical CRC pairs. The EXE CRC matters in exactly the same way.
  So a mismatch warning can come from the **other** player's files (an outdated or disabled
  community patch) just as well as from yours; the window says so when your files are clean.
- Value used as "expected": what most other players have, i.e. retail INIZH.big **plus the
  current community patch** (on by default). On the user's machine: `81FB5632` (retail `FEAAE3F3`
  + patch file dated 2026-08-28). This depends on the patch version, so `gen-ini-check` computes it
  from the local patch file over the verified retail archive rather than hard-coding it
  (INFERRED that this equals other up-to-date players' value). The retail value `FEAAE3F3`
  (`GV docs/api.md:31-32`, reproduced) is shown only as "players with the community patch off".

## 5. Known-good archive fingerprints — VERIFIED

`data/known_good.json` holds SHA-256 per INI entry of the retail `INIZH.big` and of Generals'
`INI.big` (generated by `examples/gen_manifest.rs` from GV's snapshots, whose whole-archive hashes
are pinned in `GV internal/retailsnapshot/baseline-lock.json`). Zero Hour installs also carry
Generals' `INI.big` (Steam: `ZH_Generals\INI.big`, or the Generals-folder fallback), so both are
needed to tell original archives from changed ones. Whole-archive hashes are not enough: the user's
Steam `INIZH.big` has a different SHA-256 (`1a6d41a7…`) yet identical INI entries and the same CRC.
Archives without a reference (add-ons, the community patch) are reported as "can't verify".

## 6. Cross-check results — VERIFIED

| Case | GenVersion `gencrc` | gen-ini-check |
| --- | --- | --- |
| Real Steam ZH + community patch | 81FB5632 | 81FB5632 (with and without the Generals fallback) |
| GV retail snapshot ZH | FEAAE3F3 | same (+ engine checkpoint A1E7F8E6), `tests/inicheck_retail.rs` |
| GV retail snapshot Generals | 98FA8CC7 | same (+ checkpoint 2E876341, D9A74E13 after Object), `tests/inicheck_retail.rs` |
| Steam Generals install | not run | 98FA8CC7, ignored test with `GENERALS_STEAM_DIR` |
| Synthetic fixtures f1-f4 | 185DEF05, CA2401DF / CA24F9DE (-mod), 0E51AB83 / FE50AB83 (no patch), A07587BA | identical (`tests/inicheck_synthetic.rs`) |

The synthetic fixtures use `INIZH.big` as the base archive. They contain no Weather files, so the
vectors computed earlier with Generals' load order are unchanged.

## 7. How setup and the launcher use it (T7b)

Two modes share the scan, the CRC engine, the analysis, the fingerprints and the fix: setup
validates **retail**, the launcher checks the **Generals Online** state.

- **Retail mode (setup).** `inicheck::retail::check(game_dir, game)` (`check_with` for any
  request) asks: are this folder's INI files the ones the retail game shipped? It has no
  GeneralsOnline gate and reads no user data folder, so no community patch, no `-mod` archive
  and no GeneralsOnline file (`scan::scan_retail_for`); it works on a first install. It returns
  `Retail`, `Movable { files }` (extra or loose files that make the game differ from retail;
  moving exactly those aside makes it retail), `ArchiveChanged { archive }` (a standard retail
  archive itself differs) or `Unknown { reason }`.
  - **Zero Hour** — CRC. The scan is the game folder plus, as the game does, the Generals folder
    from the registry (§3.3). The checksum of what the game loads is compared with `RETAIL_CRC`
    (`FEAAE3F3`; the retail snapshot gives it from `INIZH.big` alone, `tests/inicheck_retail.rs`).
    Equal: `Retail`. Otherwise each standard archive (`INIZH.big`, `ZH_Generals\INI.big`, the
    Generals folder's `INI.big`) the game uses is compared per file with `data/known_good.json`;
    one that differs or cannot be read is `ArchiveChanged`. Else the differential analysis
    (`analyze_against(scan, RETAIL_CRC)`) names the movable extra archives and loose files; when
    taking all of them away gives `RETAIL_CRC` the result is `Movable`, otherwise `Unknown`.
  - **Generals** — CRC, like Zero Hour (ported from the standalone tool's commit 285388a). The
    scan is the game folder only (`scan::scan_retail_for(Reference::Generals, …)`, §3.7: no
    registry fallback, no `Data\INI\INIZH.big` skip), read in Generals' load order (§2: no
    Weather steps), and its checksum is compared with `GENERALS_RETAIL_CRC` (`98FA8CC7`). The
    folder's own `INI.big` must exist (otherwise `Unknown`). Equal: `Retail`. Otherwise an
    `INI.big` the game uses that differs from the `generals` fingerprints of
    `data/known_good.json` (only the files Generals reads count) or cannot be read is
    `ArchiveChanged`; else `analyze_against(scan, GENERALS_RETAIL_CRC)` names the movable extra
    archives and loose files (`INI.big` is the standard archive, never one of them) and the
    result is `Movable` when taking all of them away gives `GENERALS_RETAIL_CRC`, otherwise
    `Unknown`. Behaviour change from the earlier per-file Generals check: only what changes the
    checksum counts now, so an extra archive that sorts after `INI.big` (it loses every file it
    shares with it), or one that only adds Weather or other files Generals does not CRC, is no
    longer `Movable` (`tests/inicheck_synthetic.rs` `generals_*`).
  - **Fix.** `inicheck::retail::fix(game_dir, game)` (`fix_with`) runs the retail check
    **again** right before it moves anything and moves only the files of that fresh `Movable`
    result, with the same rules as below (links, containment, undo restricted to the backup); it
    refuses while the game runs. `ArchiveChanged` is never moved: the player verifies the game
    files in Steam or the EA app.
- **Generals Online mode (launcher).** `inicheck::health(game_dir)` runs the check as the game sees the
  folder (user data from Documents, the Generals folder from the registry) and returns `Ok`,
  `Fixable { files }` (a mismatch that moving those files aside fixes), `Unfixable` (a mismatch
  with nothing to move, for example the community patch turned off) or `Unknown(reason)` (the
  check could not run, for example GeneralsOnline is not installed in the folder yet, or no
  reference value). `inicheck::fix_game_folder(game_dir)` (`fix_now` for any request) runs the
  check **again** right before it moves anything and moves only what that fresh check names,
  never a list from an earlier check; it refuses while the game runs from those folders.
  `inicheck::can_undo` and `inicheck::health::undo` put the latest backup back.
- **Setup** (LAUNCHER_LIFECYCLE §2.4): after the Games step, off the UI thread, the **retail**
  check runs on every chosen folder, Zero Hour and Generals (not the Generals Online check: that
  one needs GeneralsOnline files and the downloaded community patch, so on a first install it
  could only say `Unknown`). A `Movable` result adds that game's INI fix to the Ready row "Fix
  common problems" ("Moves aside: …"). The fix runs during the install, once per game,
  unelevated, after the administrator part (which may have made the folder writable, §4.1 of the
  lifecycle) and before the launcher line. A failed fix never fails the install. An
  `ArchiveChanged` result adds an information line at the end of the Ready list ("Changed game
  files: …", verify the game files in Steam or the EA app); nothing runs for it. An upgrade runs
  no check.
- **Launcher:** Options › Troubleshooting is to call the same `health`, `fix_game_folder` and
  `undo` (Check, Fix and Undo); not wired yet.
- **Backups** go to `<folder>\_GeneralsOnline-INI-backup\<UTC time stamp>\` with a `.gobak`
  suffix and a `moves.json` log (no `*.big` or `*.ini` mask matches a backup). Undo also puts
  back backups the standalone tool made (`_gen-ini-check-backup`, `.gicbak`), newest first.
- **Links and tampering.** The scan never lists or enters a junction or symbolic link below the
  game folder, and the fix moves only files strictly inside the game folder or a recorded extra
  root with no link on the way (a backup folder that is a link is refused too). Because a game
  folder may be writable by every user (LAUNCHER_LIFECYCLE §4.1), undo trusts nothing in
  `moves.json`: an entry is carried out only when its backup lies in a backup folder of the game
  folder or a recorded extra root and its original place lies in that same root (outside the
  backup folders), with no link on either path; any other entry is refused and reported.
- **Registry:** the check reads the registry through the launcher's `registry::read_string` with
  `KEY_WOW64_32KEY` / `KEY_WOW64_64KEY`, which work on Windows 7 (the `RRF_SUBKEY_WOW64*` flags of
  `RegGetValueW` it used before need Windows 10).
