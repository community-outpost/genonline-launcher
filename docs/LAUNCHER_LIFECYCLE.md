# Launcher lifecycle: install, onboarding, task queue, elevation, update, uninstall (proposal)

> **Superseded in part (2026-11-21):** the store, profiles, channel folders and `-packs` described here never shipped and are removed. [`CLIENT_LAYOUT.md`](CLIENT_LAYOUT.md) is the layout and launch contract.

**Status: Draft (2026-11-13; installer steps, common fixes and game folder access revised), for review.** Nothing here is implemented yet except where marked.
It replaces the in-repo NSIS packaging ([`installer/README.md`](../installer/README.md), never shipped to players) and applies
to both the legacy content format and [`PATCH_FORMAT.md`](PATCH_FORMAT.md) revision 3.

## Summary

- **One exe, several roles.** `GenOnlineLauncher.exe` is the installer, the onboarding, the launcher,
  the elevated helper, the updater and the uninstaller. It never changes its own file while it runs:
  the roles that replace or delete it run from a copy.
- **Onboarding is the installer, and behaves like a typical one.** Language → Game folder → Ready to
  install → **Install** → Finish. Nothing on the PC changes before the player clicks Install and, when
  any item needs it, accepts the **one** UAC prompt that comes right after the click. A declined
  prompt ends with "Setup couldn't install Generals Online", and nothing was changed.
- **One task queue** for everything the launcher downloads or changes: game updates, packs, the
  VC++ runtime, Easy Anti-Cheat, the removal of the old launchers and the launcher's own update.
  Downloads pause or throttle while a game runs; nothing is applied while a game runs.
- **Steam model after onboarding.** An item that needs administrator rights waits for the next
  launch, where all waiting items share one prompt.
- **Per user, never elevated as a whole.** The launcher always runs as the signed-in user; only the
  helper copy is elevated, so a standard user who elevates with another account still installs into
  their own profile.

## 1. Roles of the exe

| Role | Started as | Runs from |
|---|---|---|
| Install and onboarding | the downloaded file, double-clicked | wherever it was saved |
| Launcher | the installed exe (shortcut, Apps & features, Setup relaunch) | `%LOCALAPPDATA%\genonline\` |
| Elevated batch (1.1) | `--apply-jobs <jobs.json> …` through `runas` | `%TEMP%\genonline-<token>\helper\` |
| Self-update (6) | `--replace-launcher …` | `%TEMP%\genonline-launcher-<version>\` |
| Uninstall (7) | `--uninstall` from Apps & features | a copy in `%TEMP%` |

The role comes from the first argument; without one, from the location: an exe outside the install
folder is the install role, the installed exe is the launcher. The file name is not used to choose a
role (a renamed download still installs).

### 1.1 The helper takes a list of jobs

Today the helper runs one job per start (`--apply-update`, `--install-runtime`, `--recover-update`;
implemented). It gains `--apply-jobs <path>`: a JSON list of jobs, staged by the non-elevated launcher
next to the helper copy, applied in order:

| Job | Does | Needs administrator |
|---|---|---|
| `install_runtime` | today's `--install-runtime` (pinned VC++ x86, verified again); always first | yes |
| `grant_generals_folder_access`, `grant_zero_hour_folder_access` | `Users` gets Modify on that game's folders the machine's `HKLM` install records name (4.1); the name carries the game, never a path | yes |
| `apply_update` | today's `--apply-update` (legacy game update, journaled) | when the game folder is not writable |
| `install_eac` | the Easy Anti-Cheat setup | yes |
| `retire_old_launcher_machine` | the Inno entry, the all-users shortcuts, `<game>\GeneralsOnlineZH.exe` (2.3) | yes |
| `quarantine_legacy_files` | the once-only move of the legacy Generals Online files out of a retail game folder this user cannot write (PATCH_FORMAT 13.1 step 5); the list is staged in `<staging>\quarantine.json`; always last | when the game folder is not writable |

- The helper keeps its existing checks: it must run as `<staging>\helper\GenOnlineLauncher.exe` with
  no links, takes paths and hashes from its embedded configuration, and re-verifies staged files.
- One job failing never undoes another; each update stays journaled on its own. The result file
  (`last-update-result.json` next to `settings.launcher.json`) gets a `jobs` array with one result per job; the old fields
  stay for the existing single-job modes.
- **Onboarding:** the prompt comes first, before anything is downloaded or changed (2.2). The
  installer starts the helper copy with `--serve-jobs` right after the Install click; once it runs
  elevated it waits on a named pipe. The installer then does the per-user steps and the downloads,
  stages each verified job and sends it over the pipe; the helper applies it and reports progress
  back. A declined prompt (error 1223) stops before any of that.
- **After onboarding (Steam model, 4):** a batch is only built from jobs whose downloads are complete
  and verified, so the prompt never appears before the work is ready.
- **Implemented so far (onboarding):** `--apply-jobs --staging S [--data-dir X]` with the jobs
  `install_runtime`, `grant_generals_folder_access` and `grant_zero_hour_folder_access` (T7b),
  `install_eac`,
  `retire_old_launcher_machine` and `quarantine_legacy_files` (phase B3, T7). The list is read from
  `<staging>\jobs.json` (never from the command line) and must name known jobs, each once, in the
  order above; the results go to `<staging>\jobs-result.json` (not `last-update-result.json`). It
  stays for the batch after onboarding. Onboarding uses `--serve-jobs --staging S --pipe P
  --parent-pid L [--data-dir X]`: setup copies itself into a fresh staging folder and starts that
  copy elevated right after the Install click, before any download. The helper creates the pipe
  `\\.\pipe\GeneralsOnline-setup-<128 random bits>` (first instance only, so a name taken by
  another process makes it fail closed; local clients only; one instance; access for SYSTEM,
  Administrators and the launching user's SID only, never Everyone) and serves only the process
  `L` that started it (held open, its exe the same bytes as the helper); setup in turn checks that
  the pipe is served by the helper process it started. Setup then downloads and verifies each
  job's files into their fixed places (`<staging>\runtime\`, `<staging>\eac\`) and sends
  `{"job":"…"}`, one line at a time; the helper re-verifies and runs the job exactly as
  `--apply-jobs` does and replies with its result, which is the line's state on the Installing
  screen. Messages are at most 128 bytes and carry no path; an unknown, repeated, out-of-order or
  malformed message gets an error reply and ends the session. The helper exits on
  `{"done":true}`, a disconnect, the launcher exiting or 30 minutes without a message, and never
  runs a job whose launcher is gone. Cancel sends `done`; a helper that exits or a broken pipe
  fails the remaining administrator lines and setup writes nothing for the launcher. The staging
  folder is deleted when the session ends. `apply_update` as a job is not built yet.
- **Compatibility settings:** each folder access job also removes `RUNASADMIN` and the compatibility modes from the `HKLM` `AppCompatFlags\Layers` entries of that game's exes in the folders it resolved itself; a failure logs a warning and never fails the job. The launcher does the same for `HKCU` before Play and during a repair.
- **Folder access jobs (implemented, T7b):** `{"job":"grant_generals_folder_access"}` and
  `{"job":"grant_zero_hour_folder_access"}`, one per game, each at most once, in that order,
  with no other field: the game is a fixed selector in the job's name and no path ever comes from
  setup, the pipe, `jobs.json` or the command line. Setup sends a game's job only when that
  game's chosen folder is not writable and its preview says the helper will open that same
  folder (canonical comparison). The helper reads the folders of that game itself from the
  administrator-only install records (`HKLM`, the EA keys in both registry views,
  `detect::machine_game_folders`) and applies the rules of 4.1 (`src/acl.rs`); the other game's
  folders are never touched. Its result lists every folder it found with `granted` or the reason
  it was skipped (`already_writable`, `not_absolute`, `drive_root`, `under_windows`,
  `reparse_point`, `not_game_folder`, `not_admin_owned`); it fails only when a folder could not
  be changed. A `--data-dir` sandbox changes nothing.
- **DLLs come from System32 only.** Every helper mode runs from a staging folder the user can
  write to, so a DLL planted beside the helper copy must never load elevated. The exe is linked
  with `/DEPENDENTLOADFLAG:0x800`, so Windows 10 1607 and later resolve its own imports from
  System32. Helper mode also calls `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`
  first, before anything else runs, for every DLL loaded later. Windows 7 and 8 lack the first
  layer, and the second needs update KB2533623 there; without it the helper logs a warning and
  runs (`src/dll_search.rs`).

## 2. Install and onboarding

### 2.1 First start of a downloaded copy

1. If an installed launcher exists (the uninstall entry `HKCU\…\Uninstall\GeneralsOnline` and its
   exe), never show onboarding: when it is the same version or newer, start it with the same
   arguments and exit; when it is older, replace its exe exactly the way self-update does (6), then
   start it. The new launcher is only ever updated by itself; running setup again is not a way to
   update or repair it. Repair lives in the launcher (Options › Troubleshooting).

   *Implemented (one-launcher T1):* every normal start (not the helper, `--replace-launcher` or
   `--uninstall`) decides its role before the session is built (`src/role.rs`): the running exe
   is compared with `AppPaths::installed_exe` by file identity, not spelling. The installed exe
   itself runs as before; an installed copy of the same or a newer PE version is started
   unelevated with the same arguments (`--data-dir` included) and this copy exits; an older (or
   unreadable) one is replaced through the self-update path (6): this exe is staged into
   `%TEMP%\genonline-launcher-<version>\`, a failed attempt is recorded, and it is started as
   `--replace-launcher --parent-pid <self>`, which puts it in place with `.old` rollback and starts
   it. A start that fails is logged and this copy runs the launcher itself. "Installed" means the
   uninstall entry and the installed exe both exist; a `--data-dir` sandbox, which has no entry
   and never reads the real one, counts its own installed exe alone. With no installed launcher
   setup runs even when `launcher-ui.json` exists, pre-filled from it (language, game, the Zero
   Hour and Generals folders), so a download after an uninstall installs again; the old launchers
   are retired at Install then, not at start-up. Setup never downgrades: when the installed exe is
   newer than the running one, the launcher line keeps it (nothing copied, the entry keeps its
   `DisplayVersion`, or gets the installed exe's version when there is no entry) and "Open
   Generals Online" starts it. **One launcher at a time** per data root (`src/single_instance.rs`):
   a named mutex `Local\GeneralsOnline.Launcher.<hash of the canonical data root>`; its owner
   records its process id and creation time in `launcher-instance.txt`, and a second start brings
   that launcher's window to the front (restoring it when minimised) and exits. A launcher that
   hands over to another start (the role above, setup's "Open Generals Online", the restart on the
   software renderer) releases the mutex right before it starts the copy; a start that finds the
   mutex held by a launcher without a window waits for it, at most 10 s, so a copy that is exiting
   never turns the started one away.
2. Otherwise show onboarding (2.2) from the downloaded copy. Nothing is written, moved, downloaded
   or removed until the player clicks **Install** and accepts the UAC prompt when one is needed.
3. Install copies the exe to `%LOCALAPPDATA%\genonline\GenOnlineLauncher.exe` (through a
   temporary file and a rename; an older installed copy is replaced the way self-update does, 6;
   nothing is copied when the running exe already is the installed one), creates the Start menu
   shortcut "Generals Online" (desktop shortcut optional, on the Review page), both pointing at the
   installed exe, and writes the uninstall entry `HKCU\…\Uninstall\GeneralsOnline`:
   `DisplayName` "Generals Online", `DisplayVersion`, `Publisher` "Generals Online",
   `DisplayIcon`, `InstallLocation`, `EstimatedSize` (KB), `UninstallString` =
   `"…\GenOnlineLauncher.exe" --uninstall`, `QuietUninstallString` =
   `"…\GenOnlineLauncher.exe" --uninstall --silent`, `NoModify` and `NoRepair` = 1. All of it is
   one step with the rest of the launcher line: when a later write fails, the copied exe and a new
   entry are removed again, and an exe and an entry from before are put back. A `--data-dir`
   sandbox writes no uninstall entry (it logs the skip) and only the sandbox's stand-in shortcuts.
4. Then the remaining Install items run (2.2) and Finished offers "Open Generals Online": in the
   downloaded copy it starts the installed copy (unelevated, with the same `--data-dir`, if any),
   which opens on the home screen, and the downloaded copy exits; the installed copy itself (or a
   start that fails) switches to the home in the same process. The player may delete the
   download.

### 2.2 Onboarding steps

Onboarding runs on this launcher's first run (no `launcher-ui.json`), and whenever no launcher is
installed (2.1 step 1; pre-filled from a `launcher-ui.json` that exists). It also runs again when
the saved game folder lost its files (implemented). The window is the launcher's own size (960 × 600)
and uses the launcher's chrome: the 32 px title bar with the mark and the title centred, the tan
primary button with its bronze bevel, outline buttons and plates. A sidebar holds the logo, the
step list and a game screenshot below the logo. Scroll areas reserve their scrollbar lane, so
nothing shifts. Every scroll bar of the launcher is the shared `ScrollBar`
(`ui/components/scrollbar.slint`): a 6 px bar 4 px inside the end edge of its area, in a 14 px
lane the content leaves free. The thumb drags, a press on the track pages and the wheel over it
scrolls. The clickable prototype is the artifact "Generals Online installer"
(https://claude.ai/artifact/8CcqTnDfU5waihBJCw3ue3), with tweaks for install or update, an accepted
or declined prompt, which games were found and whether common problems are found.

**Install or upgrade from the old launcher.** Onboarding has two framings. A fresh install runs
Welcome › Games › Anti-cheat › Install. When an old Generals Online install is found (the Velopack,
or Inno launcher, or Generals Online files in the game folder), setup offers a one-time
**upgrade** that only replaces the launcher: Welcome › Upgrade. Welcome reads "Upgrade Generals
Online" and "The new launcher replaces the
old one. Your games, settings and anti-cheat choice stay as they are."; Ready says "Setup will
replace the old launcher with the new one." and ends with an **Upgrade** button; it has no shortcut
switches, because the old launcher's shortcuts are pointed at the new one (2.3). The upgrade does
nothing with the games: no game detection, no game downloads, no game-folder fixes, no anti-cheat
step. The game folder and the anti-cheat choice carry over from the old launcher; the new launcher
handles the rest after it starts (offering Generals when it finds it, the common fixes as queue
items, and asking for an anti-cheat choice only if none was recorded). Removing the old launcher is
part of the upgrade. An installed new launcher never sees onboarding again (2.1).

*Implemented (T6):* on a first run (no `launcher-ui.json`) setup looks, read-only, for the
Velopack folder (`%LOCALAPPDATA%\GeneralsOnline.Launcher` with Velopack's `Update.exe`) or its
`HKCU` uninstall entry, the Inno uninstall entry (`HKLM`, either registry view) and
`GeneralsOnlineZH.exe` in the Zero Hour folder the old launcher saved or in a detected Zero Hour
folder (`legacy::find_old_install`, `Session::check_old_install`). The upgrade needs a Zero Hour
folder to carry over: the saved one, else the detected one holding `GeneralsOnlineZH.exe`, else
the first detected one; with none, setup stays a fresh install. A `--data-dir` sandbox looks only
at its own stand-ins (`<sandbox>\LocalAppData`, `<sandbox>\Shortcuts\…`, its saved folder) and
reads no registry. The titles are upper case like the other steps ("UPGRADE GENERALS ONLINE",
"READY TO UPGRADE"); Welcome's button reads **Continue**. Ready lists "Remove the old launcher"
(Admin) when the Inno install is found, then the launcher line; Windows asks only for that line.
What carries over: the Zero Hour folder (saved again), the anti-cheat choice (settings.json is
left as it is and the choice is also written to `settings.client.json`; EOS P2P is left at its default;
Finished shows the recorded one, none when none was recorded) and the old
`launcher.json` (moved at Install, 2.3). Finished opens the installed copy as a fresh install does
(2.1 step 4).

1. **Welcome.** The language as cards (English, Deutsch, Русский, العربية), preselected from the
   Windows display language when the launcher has that translation, else English (implemented).
   Choosing one switches the whole installer (Arabic right to left). The notice "Generals Online is
   a community project. It is not affiliated with or endorsed by Electronic Arts." sits below the
   cards. The footer has Cancel and Get started. The sidebar ends with the version ("Launcher
   2026.11.0"; CalVer `YYYY.MM.N`).

   **No licenses in the installer.** The GPL v3 needs no acceptance to use the program (GPL v3
   section 9), and the installer cannot show the exact notices of a client build it has not
   downloaded yet. The notices live where the GPL asks for them instead: `LICENSE-GPL3.txt` and
   `THIRD_PARTY_NOTICES.txt` next to the launcher, the client's own notice files in its package,
   and the launcher's Settings › About (Appropriate Legal Notices, GPL v3 section 5(d)), which
   shows the launcher's and the installed client's notices and links each to its source on
   `playgenerals.online/source`. The only acceptance is the Agreement step right after Welcome: the License Agreement (`docs/legal/EULA.md`) in full in a scrollable box and a checkbox "I have read and accept the License Agreement" that Next waits for, with links to the Code of Conduct and the Privacy Policy (`legal_pages` in `config/updater.settings.json`, the website pages for now). It carries the Epic disclaimer the EOS Developer Agreement (3.1(c)) requires, so no separate Easy Anti-Cheat acceptance is shown. Install records the version and time in `settings.launcher.json` (`agreement`).
2. **Games.** Generals and Zero Hour are both supported from launch. Each game is one row, Generals
   first: on the left its faction box art (USA for Generals, GLA for Zero Hour) with the emblem; on
   the right "COMMAND & CONQUER" over the title (GENERALS, GENERALS – ZERO HOUR) and an info box of
   the same height for every game. A found game's box shows the source as icon and name (Steam, EA
   app, Origin, The First Decade, Retail disc, or "Picked by hand") over the full folder path on one
   line (full path on hover). A missing game's box is itself the Browse button: "Not found", "Pick
   the folder that contains generals.exe." and Browse…. A settings cog at the row's top right opens
   a menu: "Set up this game" (a switch, on by default), "Change folder…" and, after a folder was
   picked by hand, "Use the folder we found". A game switched off turns grey with a "Skipped" chip;
   at least one game must stay on, and the line below the rows says what will be set up. No version
   or community patch information. The art comes from GenHub's assets (EA artwork; check its use
   before release).
3. **Anti-cheat.** Two cards: Easy Anti-Cheat (recommended; proprietary license; needs
   administrator) and Generals Online Anti-Cheat (built into the client; GPL v3). Neither asks for
   an acceptance here (step 1). Changeable later in Options › Anti-cheat.
   Below the cards, an **EOS P2P** switch (on by default): with it on, a connection that cannot
   go direct goes through Epic's relay before Cloudflare TURN. It is on and locked with Easy
   Anti-Cheat. Install writes the choice and the anti-cheat to `settings.client.json` (the `transport` and
   `anticheat` flags of the `genonline_eos` entry in the `plugins` list, PATCH_FORMAT 6.8) besides `settings.json`; Options › Content & plugins
   has the same switch (shown once the renamed client is installed), and turning it on there
   without the EOS plugin starts a Repair to download it.
4. **Ready to install.** One line ("Setup will set up Generals and Zero Hour and download about
   N MB.") and below it the numbered list of what setup will do, with sizes and an Admin badge
   where needed, always shown (no toggle). There is no separate system check page: the common problems setup found (2.4) are
   fixed as part of the install, shown in that list as one row "Fix common problems" naming them
   (for example "Registry entries, folder access, firewall, DirectX 9"). Setup shows no warnings.
   Display settings
   are not part of the installer: the launcher sets the game to windowed at the screen's native
   resolution on its first run, and the player changes it in the launcher's options. The order is
   fixed: **Visual C++ runtime first**, then the fixes, then Easy Anti-Cheat, then the launcher, then one download per game, so
   a runtime that cannot be installed stops setup before the large downloads. Toggles: desktop
   shortcut, Start menu shortcut and "Send crash reports" (**on by default**, opt-out: "For the
   launcher and the game: sends where it crashed and its state at that moment, to help fix bugs.
   Your account name is not attached. Turn this off any time in Options."; not "no account name",
   because a minidump can by chance hold
   text that was in memory), with the
   privacy policy shown in place next to it. The Install button carries the Windows shield when a
   prompt follows.

   **Crash report setting.** One switch covers both programs through one key in each program's
   settings file: `"send_crash_reports": true|false` at the top level of
   `%LOCALAPPDATA%\genonline\settings.launcher.json` (the launcher) and of
   `%LOCALAPPDATA%\genonline\settings.client.json` (the game client, see PATCH_FORMAT.md 6.8). A
   missing key means on. The installer switch and the launcher's Options write both files. The
   client reads only `settings.client.json`, before starting Sentry, and skips Sentry entirely on `false`;
   while a player has no `settings.client.json` yet (still on the legacy `settings.json`), the client treats
   the switch as on. The client never creates `settings.client.json` (the launcher's first-run import does),
   and the legacy client stays as it is. The launcher's own crash reporting (`src/crash_report.rs`)
   follows its key in launcher.json, where no launcher.json yet means off. It sends panics to
   GlitchTip project 2 with environment `live` and the user name and folder names removed, and
   writes the event id to the launcher log. Opt-out rests on legitimate
   interest, not consent, so before it ships on by default the client must: honour the key; send no
   display name; use a pseudonymous ID or none; have IP storage turned off in its Sentry project;
   keep crashpad dumps as small as possible (no full-memory dumps); and keep the crash handler
   compatible with Easy Anti-Cheat (limited handle until a crash; a handler name starting with
   "CrashReport" or declared in the EAC config). Agreed with the client session; tracked there as T3.
5. **Installing.** The UAC prompt first (when needed), then one progress bar with the current item;
   "Show each step" opens the same list with a state per line. Cancel stops before the next item.
   (Implemented: the list is always shown with a state per line; the game lines say "Continues in
   the launcher", whose home installs Generals Online for the game.)
6. **Finished.** "You're ready to play", a summary (games, anti-cheat) and one button, **Open
   Generals Online**, which opens the launcher home (setup and launcher are the same program). No
   "Play" and no "start now" switch: the game itself is started from the launcher. (Implemented; a
   Generals-only setup opens on the Generals tab.)

**Declined prompt:** "Setup couldn't install Generals Online. Administrator permission was declined.
Nothing was installed or changed." Buttons: Exit, Try again (with the shield). No partial install:
the per-user steps only start after the prompt was accepted.

**A failure during Install** (a download or an item fails): the screen names the item and offers
Retry or Exit. Items already applied stay applied (each is journaled on its own); the launcher counts
as installed only after every item succeeded, so Exit leaves no half-installed launcher behind.

**Finding the game.** Detection follows GenDozer (`internal/install/detect.go`, `steam.go`), which
follows GenPatcher's rules, first match wins: Steam (library folders, then the app manifest
`appmanifest_2732960.acf`, then Steam's `Installed` flag with an `InstallPath` under `steamapps`, or
the `EA Games\ZeroHour` key only the Steam release writes); Origin or the EA app (`EA Games\Command
and Conquer Generals Zero Hour\Install Dir` confirmed by Origin's entry, EA Desktop's
`InstallSuccessful` telling them apart); The First Decade (`gr_folder`, `zh_folder`); the
half-finished EA app install; then the plain `InstallPath` values, labelled Repack (R.G. Mechanics)
or Retail disc (the disc installer's Start menu links). A folder picked by hand always wins. A folder
counts as Zero Hour by its archives (`INIZH.big`). **The launcher no longer reads its own
`HKCU\Software\GeneralsOnline\InstallPath`** for detection: the game's own records decide, and
the folder the player confirmed is kept in the launcher's `settings.launcher.json`. GenDozer also reports
whether the folder is backed by a record only administrators can write; the elevated helper should
only write into a backed folder.

*Implemented (`detect.rs`, checked against GenPatcher 2.15):* the folder order stays as before
(launcher folder, saved path, the EA keys, current folder, Steam libraries); only the label changes.
A folder the plain EA `InstallPath` names is labelled Steam when its path runs through a
`steamapps` folder or a Steam library candidate is the same folder, the EA app or The First Decade
when their records name it too, Retail disc only when the disc installer's Start menu shortcut
exists ("Electronic Registration", "Technischer Kundendienst", "Inscription électronique",
"전자 등록", in the user's or the all-users `Programs`), and otherwise "Windows registry". Each
Steam library is also searched for the folder its `appmanifest_2732960.acf` (Zero Hour) or
`appmanifest_2229870.acf` (Generals) names (`installdir`, a plain folder name only), and Zero Hour
beside Generals also as "<Generals folder> Zero Hour". Not yet: Steam's `Installed` flags, telling
Origin from the EA app (`EA Desktop\InstallSuccessful`), the half-finished EA app install and the
Repack label.

A game folder reached through a junction or symbolic link (a GameRanger link in `InstallPath`, a
folder moved to another drive) is accepted: setup validates and saves its real folder
(`detect::validate_setup_directory`) and keeps the folder as entered in `settings.launcher.json`
(`ui.links`). Before each launch the launcher follows that link again
(`app_state::relink_folder`): a new target that holds the game is used and saved, and a target
that no longer holds it is shown on the home instead of starting the game. A linked `.big` or game
exe is still refused, and the folder access grant (4.1) and the legacy update helper only ever
take a folder with no link on its path.

### 2.3 Removing the old launchers

| Old piece | When | Rights |
|---|---|---|
| Velopack C# launcher (folder, shortcuts, HKCU entry) | at Install; later starts too (implemented) | none |
| Shortcuts to `GeneralsOnlineZH.exe` in the user's own Start menu and desktop | at Install | none |
| `<game>\GeneralsOnlineZH.exe`, when the game folder is writable (Steam libraries, `C:\Games`) | at Install | none |
| Old keys in `launcher.json`; its Documents copy | at Install; later starts too (implemented) | none |
| Inno uninstall entry, all-users shortcuts, `GeneralsOnlineZH.exe` under Program Files | the `retire_old_launcher_machine` job, in the Install prompt | administrator |

Nothing in this table runs while the player is still in onboarding: on a first run, the start-up
retirement of Velopack and the `launcher.json` move wait until Install. (Implemented:
`app_state::startup_retirement` runs them at start-up only once `launcher-ui.json` exists; at
Install the `launcher.json` move is part of the launcher line, snapshotted with it, and the Velopack
launcher is retired right after the launcher line succeeded, for a fresh install and an upgrade
alike. Right after it, `GeneralsOnlineZH.exe` is deleted from the chosen Zero Hour folder when the
player may write there; the `retire_old_launcher_machine` job deletes it from the Zero Hour
folders the `HKLM` records name (`detect::machine_game_folders`, never a folder from setup or the
pipe). Only that exact regular file goes. One that cannot be deleted is logged and left to the game
update's `delete_before_update` rule. A `--data-dir` sandbox never touches a game folder.)

**Shortcuts carry over.** An upgrade does not ask about shortcuts: it keeps the ones the old
launcher left and points them at the new exe. A shortcut in the player's own Start menu, desktop
or pinned taskbar is rewritten in place (same name and location, new target, the new icon; its command-line flags such as `-win`, its description, hotkey and window state stay), so a
pinned taskbar icon stays pinned and opens the new launcher. An all-users shortcut
from the Inno install is replaced by a per-user shortcut in the same place (desktop or Start menu)
and the all-users one is removed in the `retire_old_launcher_machine` job, because other accounts
cannot run an exe in this player's LocalAppData. Where the old launcher left no shortcut, none is
created. A fresh install keeps the two shortcut switches on Ready.

*Implemented (T6):* before anything runs, setup reads the target (`IShellLinkW::GetPath`) of every
`.lnk` directly in the player's desktop, Start menu `Programs` folder and pinned taskbar
(`%APPDATA%\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar`); a link to an exe in the
Velopack app folder or to `GeneralsOnlineZH.exe` is rewritten in place. The Inno install's
all-users `GeneralsOnline.lnk` (public desktop, all-users `Programs`) is replaced by the per-user
"Generals Online" shortcut in the same kind of place, only when the
`retire_old_launcher_machine` job runs (it removes the all-users link, `legacy::retire_inno`).
Every link rewritten or created is snapshotted with the rest of the launcher line and put back byte
for byte when a later write fails. Under `--data-dir` only the sandbox's stand-in folders are read
and written. Uninstall (7) removes a taken-over link too: besides the "Generals Online" shortcuts it
removes every `.lnk` directly in the desktop, Start menu `Programs` and pinned taskbar folders whose target is the
installed exe (paths compared through their real folder, so 8.3 and long names match).

During onboarding the administrator part belongs to the one Install prompt. Afterwards it is a
queue item that rides on the next prompt the player accepts; on a Program Files install every
legacy game update needs that prompt anyway. The update's
`delete_before_update` rule for `GeneralsOnlineZH.exe` stays as a fallback (implemented). The Inno
uninstaller is never run: it deletes client files the launcher manages.

### 2.4 Common problems fixed during setup (from GenDozer)

The launcher reuses GenDozer's checks and fixes where they matter for Generals Online
(GenDozer: `internal/checks/fixable.go`, `fixes/*.yaml`, `docs/fix-format.md`). Planned approach:
reuse GenDozer's fix-file format and catalogue with a Rust engine that enforces the same hard limits
(registry only under the EA keys, `HKCU\Software\GeneralsOnline` and the compatibility flags;
only the `EasyAntiCheat_EOS` service; firewall rules only under the launcher's own prefix;
installers pinned by hash and signature), with GenDozer's journaled undo. Elevated steps join the
one administrator batch (1.1). There is no page to review them: setup checks while the player goes
through the steps, fixes what it found during the install, and lists it on the Ready screen.

| Fixed during setup (when found) | Fix |
|---|---|
| Game folder write access | The Windows `Users` group gets Modify on the Generals and Zero Hour folders (GD-1030), see 4.1 |
| Read-only game files | Clear read-only flags on files the updater replaces (GD-1011) |
| Firewall rule for online play | The Generals Online client only (from GD-1006) |
| DirectX 9 runtime, EA 1.04 / 1.08 patch for retail and First Decade installs | Signed-source installers (GD-1043, 1050 to 1069), only when detected |
| Easy Anti-Cheat service disabled | Start mode manual (GD-1013), only when Easy Anti-Cheat is chosen |

Display problems (a resolution larger than the screen or the 800 × 600 default, GD-1010 and 1035)
are not an installer fix: the launcher applies windowed at the native resolution on its first run
and offers display settings in its options.

Deliberately not ported: removing DLLs from the game folder (`dbghelp.dll`, `d3d8.dll` or
`dinput8.dll` wrappers); the client should load system DLLs such as `dbghelp.dll` from System32
itself instead. The `HIGHDPIAWARE` flag and a firewall rule for EA's `generals.exe` (neither
affects the Generals Online client; DPI awareness belongs in the client's manifest). No warnings
are shown, including OneDrive: the client finds a Documents folder that OneDrive redirects
(`SHGetSpecialFolderPath(CSIDL_PERSONAL)`), and there is no evidence yet that syncing breaks the
game. GenPatcher's other warnings (`d3d8x.dll`, Malwarebytes, unusual characters in the Documents
path, mods) are not shown either.

**Implemented (T7b):** two fixes, listed on Ready as one row "Fix common problems" right after
the runtime, only when setup found something. Setup checks after the Games step, off the UI
thread, without elevation (`app_state::find_common_fixes`):

- **Game folder write access** (4.1): for each chosen game folder that the `Users` group cannot
  modify and that the helper will open (setup's non-elevated preview of the helper's own rules
  over the same `HKLM` records, `acl::preview`), the row gets the Admin badge, that game's job
  joins the one prompt, and the note names every folder the job will open ("Game folder access:
  <folders>", `acl::would_grant`), so nothing is opened that Ready did not list (rule 4). A
  writable folder needs no job; a game that is switched off gets none.
- **INI fix** (S14, `docs/INI_CHECK.md` §7): setup validates **retail**. The retail INI check
  (`inicheck::retail`) runs on every chosen game folder, Zero Hour and Generals; it needs no
  Generals Online files (no user data, no community patch), so it also judges a first install.
  Extra or loose files that make the game differ from retail add "Moves aside: <files>" to the
  row's note (two names at most, Generals first). The fix runs during the install, unelevated,
  after the administrator part and before the launcher line, once per game; it runs the retail
  check again and moves only what that fresh check names, into `_GeneralsOnline-INI-backup` with
  undo. A failed INI fix never fails the install: the row shows Failed and Finished says the game
  may still report an INI mismatch. When a game folder is not writable and no
  administrator-only record names it, the row says "<Game> folder is protected: INI fix skipped"
  and shows Skipped while installing.
- **Changed retail archive** (not a fix): when a standard retail archive itself differs
  (`INIZH.big`, `INI.big`), setup cannot move it aside. Ready ends its list with an information
  line, "Changed game files: <archives>" and "Setup can't fix these. Verify the game files in
  Steam or the EA app."; nothing runs for it during the install.

The launcher's own health check stays the Generals Online check (with the community patch). An
upgrade does nothing with the games, so none of this is offered there.

Not in setup, but available in Options › Troubleshooting: prefer IPv4 (system-wide, needs a
reboot), rewriting the registry `InstallPath` and `UserDataLeafName`, removing a broken
`settings.json` or `credentials.json`, GameRanger fixes, add-ons.

## 3. Task queue

### 3.1 Items

Each item has: `id`, `kind`, a `game` tag (`zero_hour`, `generals` or `machine`), `needs_admin`,
`depends_on` (ids), `state`, and the progress of its download.

| Kind | Game | Download | Apply | Admin |
|---|---|---|---|---|
| Legacy game update / repair | zero_hour | the package zip | journaled copy into the game folder | when the folder is not writable |
| Client release (rev. 3) | zero_hour | store objects | build and swap the client folder | no |
| Pack release (rev. 3) | zero_hour | store objects | build the release folder | no |
| Map pack | zero_hour | store objects | copy into Documents\Maps | no |
| VC++ runtime | machine | the pinned redistributable | helper job | yes |
| Easy Anti-Cheat setup | machine | from the release package | helper job | yes |
| Old launcher removal | machine | none | helper job | yes |
| Launcher self-update | machine | the signed exe | replace on next start (6) | no |

One queue for both games; the home shows the selected game's items plus the `machine` items. Two
queues would mean two prompts for machine items.

### 3.2 States

`queued` → `downloading` → `verifying` → `ready` → `applying` → `done`, plus `paused`,
`waiting_for_game_exit`, `waiting_for_administrator` (declined or deferred), `failed` (with Retry)
and `cancelled`. The queue is saved to `<LocalAppData>\genonline\queue.json` after every state
change, so it survives a restart, and `ready` items are applied after one.

### 3.3 Rules

- **Order.** An item waits for its `depends_on`: official packs before the client swap (rev. 3, 6.4),
  the runtime before Play when the client needs it. The player can pause, resume and cancel items,
  not reorder them.
- **While a game runs.** Downloads follow the setting **Downloads while playing**: Pause (default),
  Limit to N MB/s, or Full speed. Applying never starts while a Generals or Zero Hour process runs;
  ready items wait (`waiting_for_game_exit`) and apply when it exits, unless an apply needs a prompt
  (then the next launch, 4).
- **Resume.** A paused or interrupted download continues with HTTP `Range` requests into its partial
  file (`%TEMP%\genonline-…` for legacy packages, `store\tmp\` for rev. 3 objects). A server without range
  support restarts that file from zero. Every file is verified (size and SHA-256) before `ready`.
  *Implemented for the game package:* it is streamed into
  `%TEMP%\genonline-package-<first 16 hex digits of its SHA-256>.zip.partial`, next to a record
  (`….partial.json`) naming the release's SHA-256, size and asset hosts; only a partial file whose
  record matches is continued (`Range: bytes=<length>-`), anything else starts from zero. A `200`
  reply to a `Range` request, a `Content-Range` that does not start at the partial length or names
  another total, or more bytes than the manifest's size restart from zero. A resumed file that
  fails verification is deleted and downloaded once more from zero. The partial file survives a
  network failure (so Retry resumes it) and is removed after a verification failure, a full disk,
  a cancel, or when a download of another release starts. A download gives up on a source after
  20 s without data (no limit on the whole download). The launcher's own self-update download
  keeps its own rules (no redirects, size cap, signature) and is not resumed.
- **Free space.** Before a game update downloads anything, the launcher checks each volume:
  the staging volume needs the package plus its extracted payload, the game volume the payload
  again (the package size stands in for the payload; needs on one volume add up, about 3x the
  package). A short volume stops with "Not enough free space on <drive>: <needed> MB needed,
  <free> MB free." A volume that fills up anyway during download, extraction or apply is reported
  as a full disk, never as an unsafe archive or path.
- **Update check budget.** Manifest and gate requests have a 6 s connect and 8 s whole-request
  limit; each CDN gets 10 s for both attempts (one that times out is not asked again) and the
  server gate 5 s, after which the manifest is used alone. The check gives up after
  2 x 10 + 5 + 5 = 30 s with the two CDNs, longer than the worst failover path (25 s).
- **Mandatory updates.** A required game update blocks Play until applied, as today; "Play offline"
  stays when the update server cannot be reached.

## 4. Elevation

- **Onboarding:** one prompt right after the Install click, before anything changes, for every item
  that needs it (2.2). Declining it ends setup with nothing changed. (Implemented through
  `--serve-jobs`, 1.1: the prompt comes before any download.)
- **Afterwards (Steam model):** an item that needs administrator rights is downloaded in the
  background and then waits as `waiting_for_administrator`. At the next launcher start, every
  waiting item goes into one prompt, shown before Play ("2 items need administrator rights" with
  Continue and Later). Later keeps them for the next start; an item Play depends on is also offered
  from Play.
- **Never** more than one prompt for items that are ready together, and never a prompt while a game
  runs.
- Once rev. 3 moves the client and packs to LocalAppData, game updates need no rights at all; what
  remains is the runtime, Easy Anti-Cheat and the one-time cleanup.

**Game updates without a prompt (implemented, no dead ends slice 2).** A game update or Repair
from the home runs in the launcher's own process, unelevated and with no UAC prompt, when all of
these hold (`updater::inprocess::route`, a pure decision over probed facts):

1. the game folder and the Documents data folder are both writable by this user, probed for real
   (a file is created and removed again, never guessed from the path);
2. neither folder is, or lies below, a junction or symbolic link (any probe error counts as "not
   writable");
3. nothing in the run needs an administrator: no Easy Anti-Cheat service install, no Visual C++
   runtime staged with the update, no folder access grant, and no old Inno Setup per-machine
   install left to retire (the helper's jobs, 1.1);
4. with `--data-dir`, the Documents data folder and the staging folder lie inside the sandbox.

Anything else, or any doubt, starts the elevated helper exactly as before. The in-process apply is
the helper's own (`helper::apply_request`: the same update lock, write-ahead journal, rollback,
inventory and version marker written last, Control Bar Pro clean-up and restart marker), so a
launcher killed while applying leaves the same journal a killed helper leaves and the next start
recovers it the same way. The home shows "Installing update" with "Keep the launcher open until it
is done"; afterwards it checks again (an "Update and play" then starts the game) without a
restart. When a file in a writable folder still refuses to be replaced, the apply rolls back
completely and the elevated helper is asked for it.

**A declined prompt keeps the download.** When the UAC prompt is declined or the helper does not
start, the verified staging folder is kept for this run. Retry reuses it only when its
`staged.json` names the same release (identity, package SHA-256 and size) and the extracted
payload's digest (SHA-256 over every path and file) still matches; otherwise it is deleted and
downloaded again. The next start's clean-up removes it as before.

**Recovery without loops.** The start-up recovery tells three cases apart: another process holds
the update lock (the home says another update is being installed and checks again every 5
seconds until the lock is free), the journal needs administrator rights to undo ("Restore", the
elevated `--recover-update` as before), and the journal cannot be used at all (corrupt, written for
other folders, or refused). The last one offers **Repair the game**: a full repair that renames the
journal to `.generalsonline-update-journal.jsonl.unusable-<token>` next to it (never deleted) under the
update lock, then installs the release (`--set-aside-journal True` for the elevated helper). A
plain update never sets a journal aside.

### 4.1 Game folder write access

As part of the one install prompt, the helper gives the Windows `Users` group Modify rights on the
Generals and Zero Hour folders, the way Steam opens its own folder. Later legacy updates and
game-folder fixes then need no prompt, for any account on the PC, under the conditions of 4 ("Game
updates without a prompt": both folders writable, no link, no administrator job). The rules that
keep this safe:

1. Only the two game folders, and only Modify for `Users` (not `Everyone`).
2. **Nothing elevated ever executes a file from those folders.** The helper runs from its own
   staging folder; the Easy Anti-Cheat setup and any installer run from the verified download in the
   helper's staging folder, never from the game folder. Code review keeps this rule. Unlike Steam,
   there is no permanent elevated service.
3. The change stays when Generals Online is uninstalled, as Steam leaves its folder open.
4. It is listed on the Ready screen as part of "Fix common problems", never done silently.
5. A folder that is already writable (most Steam libraries, `C:\Games`) is left alone.

**Implemented (T7b):** the jobs `grant_generals_folder_access` and
`grant_zero_hour_folder_access` (1.1, `src/acl.rs`). Each opens only its own game's folders, and
only from administrator-only records: `HKLM` (the EA keys in both registry views, through
`detect::machine_game_folders`), never `HKCU`, Steam's user-writable records, `settings.launcher.json`, the
pipe or the command line. A folder is accepted only when it is a Generals or Zero Hour folder by
its archives (`W3DZH.big`, `INI.big`), is a local absolute path, is not a drive root, is not under
the Windows folder, has no junction or symbolic link on it or any ancestor, is **owned by
Administrators, SYSTEM or TrustedInstaller** (a folder a user created at a derived location is
skipped as `not_admin_owned`), and is not already writable by `Users` (or Authenticated Users,
Interactive or Everyone). The helper adds one entry, `Users` Modify `(OI)(CI)`, with
`SetEntriesInAclW` and `SetSecurityInfo` on a handle opened with
`FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT`. On that same handle it checks again
that it is a plain folder, that its final path equals the final path of the folder as checked (so
an 8.3 or other spelling of a record works, and an ancestor swapped for a link is refused), and
that its owner is still an administrator owner; every other entry and the DACL's protection stay.
Windows 7 has every function used. Rule 2 is pinned by tests: with a granted folder holding an
Easy Anti-Cheat setup, the helper runs the staged setup; and the launcher's Options › Install or
Repair of Easy Anti-Cheat never runs a setup from a game folder (8). Setup lists it on Ready (2.4)
only when a chosen folder is not writable and its own preview says the helper will open that
folder, naming every folder the job will open.

## 5. Where things live

**Naming rule** (decided 2026-11-13). "Generals Online", two words, wherever people read it: window
titles, the launcher UI, shortcut names ("Generals Online.lnk"), the Apps & features `DisplayName`,
the website, store pages and legal text. `GeneralsOnline`, one word, for identifiers: folders
(the Documents `GeneralsOnlineData\`), the registry key
`HKCU\Software\GeneralsOnline`, file, package and release ids, and config keys. No spaces in paths,
so command lines, scripts and `-packs "<path>"` never need extra quoting. `GenOnline` stays an
internal code name (sources, the exe file name) and is never shown to players. There is one
LocalAppData folder. (The in-repo NSIS packaging used `%LOCALAPPDATA%\Generals Online\`; it never
shipped, so nothing is migrated from it.)

| Path | Owner |
|---|---|
| `%LOCALAPPDATA%\genonline\` | one folder for the launcher exe (`GenOnlineLauncher.exe`) and its data: `settings.launcher.json` (implemented), `launcher-ui.json`, `queue.json`, `Logs\`, `last-update-result.json`, `content-channels.json` (the highest v2 channel pointer `sequence` accepted per channel, PATCH_FORMAT 5.4; implemented, written only by the v2 check, which the home runs when `content_format` is `v2`), and rev. 3 `client\`, `packs\`, `store\` |
| `HKCU\…\Uninstall\GeneralsOnline` | the uninstall entry |
| `settings.launcher.json` `game_folder` | the game folder the player confirmed (planned; `HKCU\Software\GeneralsOnline\InstallPath` is no longer read) |
| Retail game folder, Documents data folder | the game and the player; the launcher writes there only as today |

## 6. Self-update

**Running tasks (S23).** A launcher self-update never waits for a new-client install, update or
repair or a client folder move, and never loses one. Right before the launcher closes for the
replacing copy it records the running ones in `<LocalAppData>\genonline\tasks.resume.json`
(`resume`). The next launcher takes the record at start and runs them again: the install keeps
its finished files and continues its partial download, the move starts over its partial copy.
A new install may start while a launcher update is pending. A legacy game update and the Visual
C++ runtime install still finish before the launcher updates.

**Closing while a task runs (S27).** A close (the Close button, Alt+F4, the taskbar) while a
new-client install, update or repair or a client folder move runs asks first: "A download is
running." (or "A client folder move is running.") "Close anyway? It continues the next time you
open the launcher.", with Close and Keep open. Close records the running tasks exactly as a
self-update does and closes, the next launcher resumes them. Unapplied Options changes are asked
about first. A legacy game update, the Visual C++ runtime install and a setup install also ask, with
"Close anyway? The download stops and does not continue by itself.", because they do not resume.

**Required (decided 2026-11-14; implemented).** The launcher always runs the latest launcher
release before it does anything to the game: a newer release is installed before any game update
check, game update, Repair, Visual C++ runtime install or Play, so an online install is only
ever updated and started by the newest launcher (`settings.client.json` `schema_version`, PATCH_FORMAT 8,
is the other safeguard: a launcher never breaks on a damaged or newer client file). There is no
click and no way to skip it while it can succeed; once it has failed, Play starts the
installed game (table below), unless the game check said this launcher is too old or found a
game update pending (the game check still runs after a failed launcher update). Options stays open while the launcher is not current; its game
actions (Repair, the runtime) are refused there too, the plain settings are not.

1. **Manifest.** `installer-release.json` at `launcher_updates.source_url`, signed with the
   compiled-in minisign key (`installer/updater.key.pub`). `platforms.windows-i686` has `format`
   `exe` and a `url` to the signed `GenOnlineLauncher.exe` (same https origin as the manifest, no
   redirects; the manifest at most 64 KiB, the exe at most 200 MiB). A manifest with any other
   format (the old `nsis`), a pre-release version or a malformed body counts as **unavailable**.
2. **Check first.** Entering the home (and every game exit) starts the launcher check; the game
   update check, the Repair button, the runtime install and Play wait for it (`main_page`,
   `LauncherUpdate`). Not newer → the game update check runs as before.
3. **Newer release → update at once.** The launcher downloads the exe into memory, verifies the
   signature and that the exe's PE version equals the offered version and is newer than the running
   one, then writes it to `%TEMP%\genonline-launcher-<version>\GenOnlineLauncher.exe` and starts that copy
   with `--replace-launcher --parent-pid <pid> [--data-dir <dir>]`. The launcher update banner
   across the top of the window shows it (S24): "Downloading launcher update 1.0.14 · 42%" with a
   progress bar, then "The launcher restarts in 5 s to finish its update" with **Restart now**. Play
   stays the game's button (disabled while the launcher is not current) and the line under it never
   shows the launcher update. Options is off. The launcher exits when the countdown ends or on
   **Restart now** (`main_page::RESTART_COUNTDOWN`).
4. **The replacing copy** refuses to run from anywhere but `%TEMP%\genonline-launcher-<its own version>\`
   below its data root, waits up to 60 s for the old process to exit, renames the installed exe to
   `GenOnlineLauncher.exe.old` (Windows allows renaming a file that is in use), copies itself into
   place through a temporary file and a rename, sets `DisplayVersion` of the uninstall entry, writes
   `launcher-update-result.json` next to the launcher settings and starts the installed exe. A failure renames `.old`
   back, writes a failed result and starts the installed (old) launcher. When the old launcher
   does not close within 60 s nothing is replaced or started (it still runs). Right before it
   starts the copy, the old launcher writes a failed result for that version itself, which the
   copy overwrites: a copy that never runs or dies first (antivirus, bad arguments) still counts
   as a failure at the next start, so the launcher is not closed for the same release again. A
   failed result for a version this launcher already has is ignored. The next start deletes
   `.old` and the staged `%TEMP%\genonline-*` folders; a `.old` without an installed exe (a
   replacement that was interrupted between the two renames) is put back instead (implemented).
   Nothing is staged below `%LOCALAPPDATA%\genonline` any more: every task (self-update, EAC
   setup copy, legacy updater, runtime install, setup helper) stages in a fresh
   `%TEMP%\genonline-<token>` folder that is deleted when the task ends. The start reads a
   pending result an older launcher left in `Updates\` once, then removes that old `Updates\`
   folder without following links (S31, implemented).
5. **While a game runs** nothing is downloaded or replaced: a newer release found then waits; the
   game exit checks again and the update starts.

| Situation | What the player sees | Play |
|---|---|---|
| Release service unreachable (DNS, TLS, timeout, HTTP error) or its answer invalid (wrong format, bad JSON, other origin) | Nothing about the launcher; the game update check runs | As today: Play, or Play offline when the server is unreachable (PATCH_FORMAT 6.6) |
| Newer release | The banner with the download and the restart countdown, then the new launcher | Blocked until the new launcher runs |
| Download, signature, version or staging failed, or the replacing copy failed | The banner in red: "The launcher update failed." and a short reason for the kind (download, signature, disk, game running, other; the error text goes only to the log), with **Retry** (S25) | Not blocked (no dead end) when the game check found no game update: **Play** starts the installed game online, **Play offline** while the server is unreachable. A pending game update keeps online play blocked (**Play offline** only while the server is unreachable). Game updates and Repair still wait for a current launcher |
| The previous run's replacement failed for version X | The same failure; X is **not** retried automatically (no restart loop), a newer release is | As above |
| Launcher too old (PATCH_FORMAT 6.7; the v2 check reports it as `updater::v2::Outcome::LauncherTooOld`, not dispatched until v2 is wired in) | The update as above; when no newer release can be found, "Launcher update required" and **Retry** in the banner, which checks again | Blocked online; "Play offline" only while the server is unreachable |
| Launcher too old and its update failed | "Launcher update required": "This game release needs a newer launcher. Download the latest launcher from the Generals Online website." | Blocked online; "Play offline" only while the server is unreachable |

- **No UAC prompt, ever.** The launcher, its staging folder and the uninstall entry are per user
  (`%LOCALAPPDATA%`, HKCU), so the update runs unelevated and there is no prompt to decline. A
  folder the user cannot write to fails like any other replacement error (row 3).
- `launcher_updates.enabled` is a build-time release switch (embedded configuration, not a player
  option), on in the shipped configuration. Off, or with an invalid source, the check reports
  "up to date" at once and nothing is blocked.
- Sandbox: with `--data-dir`, `GO_LAUNCHER_SELF_UPDATE_URL` points the check at another manifest
  (plain http allowed); the replacing copy gets the same `--data-dir`.
- Releases: `installer/release.ps1` / `release.sh` Authenticode-sign `GenOnlineLauncher-<version>.exe`,
  sign those final bytes with the updater key, upload the exe immutably and write the manifest
  (`windows-i686`, `format: "exe"`) last; they no longer publish an NSIS Setup
  ([`installer/README.md`](../installer/README.md), "Release").

## 7. Uninstall

`--uninstall` (Apps & features) runs unelevated: everything it removes lives in HKCU and
LocalAppData.

1. The installed exe copies itself to a fresh `%TEMP%\GenOnlineUninstall-…` folder and runs the
   copy with the same arguments, so the installed exe can be deleted; it waits for the copy and
   returns its exit code.
2. Ask once: "Uninstall Generals Online?" with the unchecked option "Also delete downloaded game
   content, settings and logs (N GB)", N being the size of the data folder (a task dialog with a
   verification check box). A running game (`generals.exe` or `game.dat` of either game, or a
   Generals Online client) blocks the uninstall with a message, before anything is asked or
   removed. A running launcher of this install is closed by its path, not its name.
3. Remove the shortcuts (the places setup writes), the uninstall entry and the program files:
   `GenOnlineLauncher.exe`, `GenOnlineLauncher.exe.old` and `Updates\`. The data stays:
   `settings.launcher.json`, `launcher-ui.json`, `queue.json`, `Logs\` and rev. 3 content. With the option
   ticked, the whole `%LOCALAPPDATA%\genonline\` folder goes as well (the exe and its data
   share it, 5).
4. Never touched: the retail game folder (including legacy Generals Online files there, and its
   write access from 4.1, which stays), the Documents data folder, `HKCU\Software\GeneralsOnline`.
   The legacy files go when the legacy client is retired (7.1), not at uninstall.
5. The deletion guard: only paths below the data root that the launcher derives itself
   (`%LOCALAPPDATA%\genonline\`, or the sandbox's) are deleted, never a path read from the
   registry. The uninstall refuses, and removes nothing, when that folder does not look like ours:
   not named `GeneralsOnline`, directly below a drive root, not a plain absolute path, or itself a
   junction or symbolic link. Junctions and symbolic links inside it are removed as links; what
   they point to is never entered.
6. The `%TEMP%` copy is removed after it exited: a hidden `cmd` retries for about half a minute
   (it runs in `%TEMP%` and names the folder relatively). When that cannot be started, the files
   are deleted at the next restart (`MoveFileExW` with `MOVEFILE_DELAY_UNTIL_REBOOT`, which needs
   administrator rights; a failure is logged). The installed exe, still running while it waits for
   the copy, is moved into that folder instead of being deleted.

Switches for scripted use: `--uninstall --silent` asks and shows nothing and keeps the data unless
`--delete-data` is passed (`--delete-data` without `--silent` ticks the option in the question).
`--data-dir <dir>` works with `--uninstall` and then touches only that sandbox: its stand-in
shortcuts and files, no registry. Exit codes: 0 uninstalled, 1 failed, 2 cancelled, 3 blocked by a
running game, 4 refused by the guard. `--install --silent [--no-desktop-shortcut]` is planned and
not built yet.

### 7.1 Retiring the legacy client (planned, not built)

Until the sunset, Zero Hour on live plays the legacy client from the retail folder
(`GeneralsOnlineZH_60.exe`, `CLIENT_LAYOUT.md`). The sunset retires that client: its files in the
retail folder, its Easy Anti-Cheat product, its Documents leftovers and the launcher code that only
serves it. The old Inno installer (`setup.iss`, AppId `{F725F676-…}`) and the v1 updater put these
there; the launcher pieces of that install are already retired at Install (2.3).

**Order.** Live follows the new feed first, and the new client is installed and has started once,
before anything of the legacy client is removed. The retirement never runs while the legacy client
is the client of the rail, and never while a game is running.

**What goes, and how it is recognised.**

| Piece | Where | How |
|---|---|---|
| `GeneralsOnlineZH_60.exe`, `GeneralsOnlineZH_30.exe`, `GeneralsOnlineZH_TestEnvironment.exe`, `EAC_LaunchGeneralsOnline.exe`, `crashpad_handler.exe`, `sentry.dll`, `libcrypto-3.dll`, `libssl-3.dll`, `libcurl.dll`, `cacert.pem`, `zlib1.dll`, `GameNetworkingSockets.dll`, `abseil_dll.dll`, `libprotobuf.dll`, `discord-rpc.dll`, `EOSSDK-Win32-Shipping.dll`, `xaudio2_9redist.dll` | retail folder, top level | a file goes only when its name is on this list and its SHA-256 is one of a published legacy release (a fixed list in the embedded configuration, built from the published legacy packages) |
| `EasyAntiCheat\`, `plugins\easyanticheat\`, `plugins\goanticheat\`, `plugins\genonline_eos\` | retail folder | the same rule file by file; a folder goes only when it is empty afterwards |
| `.generalsonline-version`, `.generalsonline-files.json` | retail folder | by name, last |
| the files `.generalsonline-files.json` lists | retail folder and Documents | the same hash rule; the inventory only adds candidates, it never makes a file ours on its own |
| Easy Anti-Cheat product `fc1cc0d936424212b645105f084d08b0` | the shared service | `EasyAntiCheat_EOS_Setup.exe uninstall <id>`, elevated, only when no client folder of this machine names that id in its `EasyAntiCheat\Settings.json`. The service stays: the new clients use it with their own product |
| `MapCacheGO.ini`, `GeneralsOnlineGameData\` (once the community patch lives in `versions\`), the legacy `settings.json` preference | Documents data folder | by name, below the Documents data folder only |

A file whose name matches and whose hash does not is left alone and logged: a player's own build,
a mod or a test exe of the same name is never deleted. Nothing is matched by a pattern: a retail
folder can hold any number of `GeneralsOnlineZH-*.exe` or `genonline_zerohour-*.exe` builds that are
not ours. The Inno installer gives no inventory (it writes no `.generalsonline-files.json`), so the
hash list is what makes the rule hold for those installs.

**What stays.** Replays, screenshots, maps and the player's own files in Documents.
`HKCU\Software\GeneralsOnline\InstallPath`, which stays the store of the retail folder. The retail
game's own files, including `dbghelp.dll` and other DLLs not on the list. The write access from
4.1.

**When and with which rights.** One queue item, `retire_legacy_client`, offered once the order
above holds. The retail folder of a Program Files install and the product uninstall need the
administrator prompt; a writable retail folder (Steam libraries, `C:\Games`) does not. Each step is
idempotent and logged; a file that cannot be deleted (in use, no rights) is retried at the next
start. Players who never start the launcher again keep the files; nothing else removes them.

**Code that goes with it.** The v1 updater (`updater::apply` and its plan), `release_identity`,
`server_version_gate`, `delete_before_update`, `ignore_archive_paths`, the `easyanticheat` and `eos`
conditional groups, `uninstall_cleanup` (read and validated today, used by nothing), the
`LEGACY_*` client names, and `easy_anticheat.product_id` once no client needs it. The retirement
itself (`legacy::retire_legacy_client`) stays as long as players can still arrive with a legacy
install.

**Open.** Whether the retirement asks first or runs on its own after the switch; how long the
launcher keeps offering it; and whether the new client needs any file of the retail folder that
is on the list above (it starts with `-setCwd <retail folder>`; `retail_media` copies only the
Miles and Bink files into the version folder).

## 8. Security

- The exe is Authenticode-signed (Certum, as today); self-updates are also minisign-verified.
- The main process never asks for elevation (`asInvoker`); only the helper copy does, with the
  checks it has today plus per-job validation.
- The install folder is in the user's profile, so no other user can replace the exe that later
  starts the elevated helper.
- Antivirus heuristics treat self-copying exes with more suspicion; a single stable signed binary
  builds reputation fastest.
- Game folders made writable for the player (4.1) never hold anything an elevated process runs.
- Every Easy Anti-Cheat setup the helper runs (the `install_eac` job, and the setup inside a game
  update for `--apply-update` and `--apply-initial-game-setup`) is opened with read sharing only,
  then refused when it or any folder from its staging or payload root (Program Files for the
  installed service) down to it is a junction or symbolic link (`eac::plain_below`: a junction
  could otherwise be recreated to point at other bytes under the same path while the file is
  open), and must carry a valid Authenticode signature from the expected signer before it runs:
  the primary signer's leaf certificate must be exactly the signer of that file kind (never the
  timestamp or an issuing certificate): `EasyAntiCheat Oy` for `EasyAntiCheat_EOS_Setup.exe`,
  `Epic Games Inc.` for the installed service `EasyAntiCheat_EOS.exe` (both read from real files);
  any other file name is refused. The handle stays open until the setup exits, so the verified bytes cannot
  be swapped. A refused setup leaves the game files untouched.
- The same holds for the launcher's own Easy Anti-Cheat Install and Repair (Options; elevated
  through `runas`, `eac::EacService`): the installed service under Program Files runs where it
  is; any other setup (one in a game folder, the cached or a downloaded one) is first copied into
  a fresh staging folder `%TEMP%\genonline-<token>\` and runs from there with
  its working folder there, never from or in a game folder. Either way it is opened with read
  sharing only, refused when it or a folder on its path is a link, signature-checked through that handle, and the handle
  stays open until the setup exits; the staging folder is deleted afterwards.

## 9. Delivery slices

| # | Slice |
|---|---|
| 1 | This document |
| 2 | Onboarding on this launcher's first run, game folder pre-filled (2.2) |
| 3 | Helper `--apply-jobs` with per-job results (1.1) |
| 4 | Onboarding Install step: downloads, then one batch (runtime, old launcher removal, first install) |
| 5 | Self-install and uninstall (2.1, 7) |
| 6 | Self-update of the exe, required before any game work (6; implemented) |
| 7 | The queue on the home screen: pause and throttle while playing, deferred administrator items (3, 4) |
| 8 | Drop the NSIS packaging |

## 10. Open questions

1. Default for **Downloads while playing**: Pause, or a limit?
2. ~~Did an NSIS build of this launcher reach players?~~ No (2026-11-13): nothing is taken over from it.
3. Desktop shortcut: on or off by default on the Review page?
4. Linux and macOS: install locations and shortcuts (`~/.local/share/applications`,
   `/Applications`), with the game under Wine or Proton.
