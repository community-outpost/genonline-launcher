# Launcher lifecycle: install, onboarding, task queue, elevation, update, uninstall (proposal)

**Status: Draft (2026-11-12; installer design, Generals support, system check and game folder access revised the same day), for review.** Nothing here is implemented yet except where marked.
It replaces the NSIS Setup described in [`installer/README.md`](../installer/README.md) and applies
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
| Launcher | the installed exe (shortcut, Apps & features, Setup relaunch) | `%LOCALAPPDATA%\Generals Online\` |
| Elevated batch (1.1) | `--apply-jobs <jobs.json> …` through `runas` | `<LocalAppData>\GeneralsOnline\Updates\<id>\helper\` |
| Self-update (6) | `--replace-launcher …` | `<LocalAppData>\GeneralsOnline\Updates\launcher-<version>\` |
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
| `apply_update` | today's `--apply-update` (legacy game update, journaled) | when the game folder is not writable |
| `install_eac` | the Easy Anti-Cheat setup | yes |
| `retire_old_launcher_machine` | the Inno entry, the all-users shortcuts, `<game>\GeneralsOnlineZH.exe` (2.3) | yes |

- The helper keeps its existing checks: it must run as `<staging>\helper\GenOnlineLauncher.exe` with
  no links, takes paths and hashes from its embedded configuration, and re-verifies staged files.
- One job failing never undoes another; each update stays journaled on its own. The result file
  (`Updates\last-update-result.json`) gets a `jobs` array with one result per job; the old fields
  stay for the existing single-job modes.
- **Onboarding:** the prompt comes first, before anything is downloaded or changed (2.2). The
  installer starts the helper copy with `--serve-jobs` right after the Install click; once it runs
  elevated it waits on a named pipe. The installer then does the per-user steps and the downloads,
  stages each verified job and sends it over the pipe; the helper applies it and reports progress
  back. A declined prompt (error 1223) stops before any of that.
- **After onboarding (Steam model, 4):** a batch is only built from jobs whose downloads are complete
  and verified, so the prompt never appears before the work is ready.

## 2. Install and onboarding

### 2.1 First start of a downloaded copy

1. If an installed launcher exists (the uninstall entry `HKCU\…\Uninstall\Generals Online` and its
   exe) and it is the same version or newer, start it with the same arguments and exit.
2. Otherwise show onboarding (2.2) from the downloaded copy. Nothing is written, moved, downloaded
   or removed until the player clicks **Install** and accepts the UAC prompt when one is needed.
3. Install copies the exe to `%LOCALAPPDATA%\Generals Online\GenOnlineLauncher.exe` (through a
   temporary file and a rename; an older installed copy is replaced the way self-update does, 6),
   creates the Start menu shortcut "Generals Online" (desktop shortcut optional, on the Review
   page), and writes the uninstall entry: `DisplayName`, `DisplayVersion`, `Publisher`,
   `DisplayIcon`, `InstallLocation`, `EstimatedSize`, `UninstallString` =
   `"…\GenOnlineLauncher.exe" --uninstall`, `NoModify` and `NoRepair` = 1.
4. Then the remaining Install items run (2.2) and Finish offers "Start Generals Online"; the
   installed copy starts on the home screen and the downloaded copy exits. The player may delete
   the download.

**Taking over an NSIS install.** The folder and the uninstall key are the ones the NSIS Setup used,
so a self-install over it replaces its exe in place, rewrites the same uninstall entry, and removes
`uninstall.exe` and `HKCU\Software\Generals Online\Generals Online`.

### 2.2 Onboarding steps

Onboarding runs on this launcher's first run (no `launcher-ui.json`). It also runs again when the
saved game folder lost its files (implemented). The window is the launcher's own size (960 × 600)
and uses the launcher's chrome: the 32 px title bar with the mark and the title centred, the tan
primary button with its bronze bevel, outline buttons and plates. A sidebar holds the logo, the
step list and a game screenshot below the logo. Scroll areas reserve their scrollbar lane, so
nothing shifts. The clickable prototype is the artifact "Generals Online installer"
(https://claude.ai/artifact/8CcqTnDfU5waihBJCw3ue3), with tweaks for install or update, an accepted
or declined prompt, which games were found and whether the system check finds problems.

**Install or update.** When an old Generals Online install is found (the Velopack or Inno launcher,
or Generals Online files in the game folder), the same flow is framed as an **update**: "Update
Generals Online", the final button says Update, and the Games, Check and Anti-cheat steps are
skipped because the game folder and the anti-cheat choice carry over. Removing the old launcher is
part of the update but is not listed as a step.

1. **Welcome.** The language as cards (English, Deutsch, Русский, العربية), preselected from the
   Windows display language when the launcher has that translation, else English (implemented).
   Choosing one switches the whole installer (Arabic right to left). Cancel, Get started.
2. **License.** The Generals Online license (GNU GPL v3) shown in full inside the installer, "I accept
   the license agreement" (required for Next), and the notice "Generals Online is a community
   project. It is not affiliated with or endorsed by Electronic Arts."
3. **Games.** Generals and Zero Hour are both supported from launch. Every game that is found is set
   up, with no choice to make: one card per game (its emblem, the source such as Steam, EA app,
   Origin, The First Decade, Retail disc or Repack, the version and language from the registry, the
   folder) and a line "Both games will be set up." A quiet "Wrong folder? Choose another…" link opens
   a per-game folder picker. A game that is not found shows Browse. No community patch information.
4. **System check.** Display settings (resolution preset to the screen, fullscreen or windowed) and
   the recommended fixes found on this PC, ticked by default, each marked when it needs
   administrator rights, plus warnings that have no fix (for example OneDrive syncing Documents).
   The checks and fixes come from GenDozer (2.4). Nothing changes until Install.
5. **Anti-cheat.** Two cards: Easy Anti-Cheat (recommended; proprietary license; needs
   administrator) and Generals Online Anti-Cheat (built into the client; GPL v3). Choosing Easy
   Anti-Cheat shows its terms inside the installer and requires "I accept the Easy Anti-Cheat terms";
   Generals Online Anti-Cheat needs no extra acceptance. Changeable later in Options › Anti-cheat.
6. **Ready to install.** "Nothing on your PC has changed yet. Setup will, in this order:" a numbered
   list with sizes and an Admin badge where needed. The order is fixed: **Visual C++ runtime first**,
   then the selected fixes, then Easy Anti-Cheat, then the launcher, then one download per game, so
   a runtime that cannot be installed stops setup before the large downloads. Toggles: desktop
   shortcut, Start menu shortcut and "Send crash reports" (off by default), with the privacy policy
   shown in place next to it. The Install button carries the Windows shield when a prompt follows.
7. **Installing.** The UAC prompt first (when needed), then one progress bar with the current item,
   and the same list with a state per line. Cancel stops before the next item.
8. **Finished.** "You're ready to play", a summary (games, anti-cheat) and "Start Generals Online
   now" (on; the button then reads Play). Finish.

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
the folder the player confirmed is kept in the launcher's `launcher.json`. GenDozer also reports
whether the folder is backed by a record only administrators can write; the elevated helper should
only write into a backed folder.

### 2.3 Removing the old launchers

| Old piece | When | Rights |
|---|---|---|
| Velopack C# launcher (folder, shortcuts, HKCU entry) | at Install; later starts too (runs at every start today, to be gated) | none |
| Shortcuts to `GeneralsOnlineZH.exe` in the user's own Start menu and desktop | at Install | none |
| `<game>\GeneralsOnlineZH.exe`, when the game folder is writable (Steam libraries, `C:\Games`) | at Install | none |
| Old keys in `launcher.json`; its Documents copy | at Install; later starts too (runs at start-up today, to be gated) | none |
| Inno uninstall entry, all-users shortcuts, `GeneralsOnlineZH.exe` under Program Files | the `retire_old_launcher_machine` job, in the Install prompt | administrator |

Nothing in this table runs while the player is still in onboarding: on a first run, the start-up
retirement of Velopack and the `launcher.json` move wait until Install.

During onboarding the administrator part belongs to the one Install prompt. Afterwards it is a
queue item that rides on the next prompt the player accepts; on a Program Files install every
legacy game update needs that prompt anyway. The update's
`delete_before_update` rule for `GeneralsOnlineZH.exe` stays as a fallback (implemented). The Inno
uninstaller is never run: it deletes client files the launcher manages.

### 2.4 System check and fixes (from GenDozer)

The launcher reuses GenDozer's checks and fixes where they matter for Generals Online
(GenDozer: `internal/checks/fixable.go`, `fixes/*.yaml`, `docs/fix-format.md`). Planned approach:
reuse GenDozer's fix-file format and catalogue with a Rust engine that enforces the same hard limits
(registry only under the EA keys, `HKCU\Software\GeneralsOnline` and the compatibility flags;
only the `EasyAntiCheat_EOS` service; firewall rules only under the launcher's own prefix;
installers pinned by hash and signature), with GenDozer's journaled undo. Elevated steps join the
one administrator batch (1.1).

| In onboarding (ticked when found) | Fix |
|---|---|
| Game folder write access | Your account gets Modify on the Generals and Zero Hour folders (GD-1030), see 4.1 |
| Clean up the game folder | Stray `dbghelp.dll`, `BrowserEngine.dll`, `PatchWindow.big`, an old `INIZH.big`, read-only flags (GD-1001 to 1004, 1011), moved to a backup |
| Firewall rules for online play | `generals.exe` and the Generals Online client (GD-1006) |
| Blurry graphics at high scaling | `HIGHDPIAWARE` for the user (GD-1007) |
| Display | Resolution larger than the screen or the 800 × 600 default (GD-1010, 1035), shown as the Display settings |
| DirectX 9 runtime, EA 1.04 / 1.08 patch for retail and First Decade installs | Signed-source installers (GD-1043, 1050 to 1069), only when detected |
| Easy Anti-Cheat service disabled | Start mode manual (GD-1013), only when Easy Anti-Cheat is chosen |
| Warnings only | OneDrive syncing Documents, `d3d8x.dll`, Malwarebytes, unusual characters in the Documents path |

Not in onboarding, but available in Options › Troubleshooting: prefer IPv4 (system-wide, needs a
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
and `cancelled`. The queue is saved to `<LocalAppData>\GeneralsOnline\queue.json` after every state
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
  file (`Updates\…` for legacy packages, `store\tmp\` for rev. 3 objects). A server without range
  support restarts that file from zero. Every file is verified (size and SHA-256) before `ready`.
- **Mandatory updates.** A required game update blocks Play until applied, as today; "Play offline"
  stays when the update server cannot be reached.

## 4. Elevation

- **Onboarding:** one prompt right after the Install click, before anything changes, for every item
  that needs it (2.2). Declining it ends setup with nothing changed.
- **Afterwards (Steam model):** an item that needs administrator rights is downloaded in the
  background and then waits as `waiting_for_administrator`. At the next launcher start, every
  waiting item goes into one prompt, shown before Play ("2 items need administrator rights" with
  Continue and Later). Later keeps them for the next start; an item Play depends on is also offered
  from Play.
- **Never** more than one prompt for items that are ready together, and never a prompt while a game
  runs.
- Once rev. 3 moves the client and packs to LocalAppData, game updates need no rights at all; what
  remains is the runtime, Easy Anti-Cheat and the one-time cleanup.

### 4.1 Game folder write access

With the player's agreement (a ticked fix in the system check, part of the one install prompt), the
helper gives the player's own account Modify rights on the Generals and Zero Hour folders, as Steam
does for its library folders. Later legacy updates and game-folder fixes then need no prompt. The
rules that keep this safe:

1. Only the current user's SID gets the right, never `Users`, `Authenticated Users` or `Everyone`,
   and only on the two game folders.
2. **Nothing elevated ever executes a file from those folders.** The helper runs from its own
   staging folder; the Easy Anti-Cheat setup and any installer run from the verified download in the
   helper's staging folder, never from the game folder. Code review keeps this rule.
3. The original security descriptor is saved before the change; Undo and uninstall restore it.
4. It is listed openly in the system check and on the Ready screen, never done silently.
5. A folder that is already writable (most Steam libraries, `C:\Games`) is left alone.

## 5. Where things live

| Path | Owner |
|---|---|
| `%LOCALAPPDATA%\Generals Online\` | the launcher exe (install folder) |
| `%LOCALAPPDATA%\GeneralsOnline\` | launcher data: `launcher.json` (implemented), `launcher-ui.json`, `queue.json`, `Logs\`, `Updates\`, and rev. 3 `client\`, `packs\`, `store\` |
| `HKCU\…\Uninstall\Generals Online` | the uninstall entry |
| `launcher.json` `game_folder` | the game folder the player confirmed (planned; `HKCU\Software\GeneralsOnline\InstallPath` is no longer read) |
| Retail game folder, Documents data folder | the game and the player; the launcher writes there only as today |

## 6. Self-update

1. The release manifest stays as today (`installer-release.json`, minisign signature with the
   compiled-in public key); `format` becomes `exe` and the URL points to the signed
   `GenOnlineLauncher.exe` instead of an NSIS Setup.
2. The update is a queue item: download into `Updates\launcher-<version>\GenOnlineLauncher.exe`,
   verify the signature and that the file's PE version equals the offered version and is newer than
   the running one.
3. Apply at the next start, or right away when the player clicks "Restart to update" and no game
   runs: the launcher exits; the new exe, started with `--replace-launcher`, waits for the old
   process, renames the installed exe to `GenOnlineLauncher.exe.old` (Windows allows renaming a file
   that is in use), moves itself into place, updates `DisplayVersion`, and starts the installed exe.
   The next start deletes `.old`. A failure renames `.old` back.

## 7. Uninstall

`--uninstall` (Apps & features):

1. Copy itself to `%TEMP%` and continue from there, so the installed exe can be deleted.
2. Ask once: "Uninstall Generals Online?" with the unchecked option "Also delete downloaded game
   content, settings and logs (N GB)". A running launcher of this install is closed by its path, not
   its name; a running game blocks the uninstall with a message.
3. Remove the shortcuts, the install folder and the uninstall entry; with the option ticked, also
   `%LOCALAPPDATA%\GeneralsOnline\`.
4. Never touched: the retail game folder (including legacy Generals Online files there), the
   Documents data folder, `HKCU\Software\GeneralsOnline`.
5. The `%TEMP%` copy deletes itself through a delayed delete (`MoveFileExW` with
   `MOVEFILE_DELAY_UNTIL_REBOOT` when it cannot delete itself on exit).

Switches for scripted use: `--install --silent [--no-desktop-shortcut]` and `--uninstall --silent`
(keeps data unless `--delete-data`).

## 8. Security

- The exe is Authenticode-signed (Certum, as today); self-updates are also minisign-verified.
- The main process never asks for elevation (`asInvoker`); only the helper copy does, with the
  checks it has today plus per-job validation.
- The install folder is in the user's profile, so no other user can replace the exe that later
  starts the elevated helper.
- Antivirus heuristics treat self-copying exes with more suspicion; a single stable signed binary
  builds reputation fastest.
- Game folders made writable for the player (4.1) never hold anything an elevated process runs.

## 9. Delivery slices

| # | Slice |
|---|---|
| 1 | This document |
| 2 | Onboarding on this launcher's first run, game folder pre-filled (2.2) |
| 3 | Helper `--apply-jobs` with per-job results (1.1) |
| 4 | Onboarding Install step: downloads, then one batch (runtime, old launcher removal, first install) |
| 5 | Self-install and uninstall (2.1, 7), taking over an NSIS install |
| 6 | Self-update without NSIS (6) |
| 7 | The queue on the home screen: pause and throttle while playing, deferred administrator items (3, 4) |
| 8 | Drop the NSIS packaging |

## 10. Open questions

1. Default for **Downloads while playing**: Pause, or a limit?
2. Did an NSIS build of this launcher reach players? If not, 2.1's takeover only matters for testers.
3. Desktop shortcut: on or off by default on the Review page?
4. Linux and macOS: install locations and shortcuts (`~/.local/share/applications`,
   `/Applications`), with the game under Wine or Proton.
