# Launcher lifecycle: install, onboarding, task queue, elevation, update, uninstall (proposal)

**Status: Draft (2026-11-12), for review.** Nothing here is implemented yet except where marked.
It replaces the NSIS Setup described in [`installer/README.md`](../installer/README.md) and applies
to both the legacy content format and [`PATCH_FORMAT.md`](PATCH_FORMAT.md) revision 3.

## Summary

- **One exe, several roles.** `GenOnlineLauncher.exe` is the installer, the onboarding, the launcher,
  the elevated helper, the updater and the uninstaller. It never changes its own file while it runs:
  the roles that replace or delete it run from a copy.
- **Onboarding is the installer.** Language → Game folder → Review → **Install**. Everything that
  needs no administrator rights happens without a prompt; everything that does goes into **one** UAC
  prompt at the end of Install.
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
| `apply_update` | today's `--apply-update` (legacy game update, journaled) | when the game folder is not writable |
| `install_runtime` | today's `--install-runtime` (pinned VC++ x86, verified again) | yes |
| `install_eac` | the Easy Anti-Cheat setup | yes |
| `retire_old_launcher_machine` | the Inno entry, the all-users shortcuts, `<game>\GeneralsOnlineZH.exe` (2.3) | yes |

- The helper keeps its existing checks: it must run as `<staging>\helper\GenOnlineLauncher.exe` with
  no links, takes paths and hashes from its embedded configuration, and re-verifies staged files.
- One job failing never undoes another; each update stays journaled on its own. The result file
  (`Updates\last-update-result.json`) gets a `jobs` array with one result per job; the old fields
  stay for the existing single-job modes.
- A batch is only built from jobs whose downloads are complete and verified, so the prompt never
  appears before the work is ready.

## 2. Install and onboarding

### 2.1 First start of a downloaded copy

1. If an installed launcher exists (the uninstall entry `HKCU\…\Uninstall\Generals Online` and its
   exe) and it is the same version or newer, start it with the same arguments and exit.
2. Otherwise show onboarding (2.2) from the downloaded copy. Nothing is written until the player
   presses **Install**.
3. Install copies the exe to `%LOCALAPPDATA%\Generals Online\GenOnlineLauncher.exe` (through a
   temporary file and a rename; an older installed copy is replaced the way self-update does, 6),
   creates the Start menu shortcut "Generals Online" (desktop shortcut optional, on the Review
   page), and writes the uninstall entry: `DisplayName`, `DisplayVersion`, `Publisher`,
   `DisplayIcon`, `InstallLocation`, `EstimatedSize`, `UninstallString` =
   `"…\GenOnlineLauncher.exe" --uninstall`, `NoModify` and `NoRepair` = 1.
4. Then the queue items of the Install step run (2.2) and the installed copy starts on the home
   screen; the downloaded copy exits. The player may delete the download.

**Taking over an NSIS install.** The folder and the uninstall key are the ones the NSIS Setup used,
so a self-install over it replaces its exe in place, rewrites the same uninstall entry, and removes
`uninstall.exe` and `HKCU\Software\Generals Online\Generals Online`.

### 2.2 Onboarding steps

Onboarding runs on this launcher's first run (no `launcher-ui.json`), also when
`HKCU\Software\GeneralsOnline\InstallPath` is already valid: the folder is then pre-filled, so a
player coming from an old launcher clicks through (implemented). It also runs again when the saved game folder
lost its files (implemented).

1. **Language.** Preselected from the Windows display language when the launcher has that
   translation, else English (implemented).
2. **Game location.** Detected installs plus Browse (implemented).
3. **Review.** The folder facts (implemented) and the planned work as a list, each line marked when
   it needs administrator rights, for example:
   - Generals Online 100126_QFE6 · 27 MB download
   - Visual C++ runtime · needs administrator
   - Remove the old Generals Online launcher · needs administrator
   - Easy Anti-Cheat · needs administrator (only when selected)
4. **Install.** Downloads and verifies every item without elevation, with progress. Then **one** UAC
   prompt for every item that needs it (1.1). The launcher closes for the prompt and comes back on
   the home screen with the results.

A declined prompt still finishes onboarding: the declined items stay in the queue (3) and are
offered again at the next launch. If the game needs one of them to run (a required game update, the
runtime), Play says so and offers it; otherwise Play works.

### 2.3 Removing the old launchers

| Old piece | When | Rights |
|---|---|---|
| Velopack C# launcher (folder, shortcuts, HKCU entry) | every start (implemented) | none |
| Shortcuts to `GeneralsOnlineZH.exe` in the user's own Start menu and desktop | onboarding | none |
| `<game>\GeneralsOnlineZH.exe`, when the game folder is writable (Steam libraries, `C:\Games`) | onboarding | none |
| Old keys in `launcher.json`; its Documents copy | first load / start-up (implemented) | none |
| Inno uninstall entry, all-users shortcuts, `GeneralsOnlineZH.exe` under Program Files | the `retire_old_launcher_machine` job | administrator |

The administrator part is a queue item, so it rides on the first prompt the player accepts. On a
Program Files install every legacy game update needs that prompt anyway. The update's
`delete_before_update` rule for `GeneralsOnlineZH.exe` stays as a fallback (implemented). The Inno
uninstaller is never run: it deletes client files the launcher manages.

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

- **Onboarding:** one prompt at the end of Install, for every item that needs it (2.2).
- **Afterwards (Steam model):** an item that needs administrator rights is downloaded in the
  background and then waits as `waiting_for_administrator`. At the next launcher start, every
  waiting item goes into one prompt, shown before Play ("2 items need administrator rights" with
  Continue and Later). Later keeps them for the next start; an item Play depends on is also offered
  from Play.
- **Never** more than one prompt for items that are ready together, and never a prompt while a game
  runs.
- Once rev. 3 moves the client and packs to LocalAppData, game updates need no rights at all; what
  remains is the runtime, Easy Anti-Cheat and the one-time cleanup.

## 5. Where things live

| Path | Owner |
|---|---|
| `%LOCALAPPDATA%\Generals Online\` | the launcher exe (install folder) |
| `%LOCALAPPDATA%\GeneralsOnline\` | launcher data: `launcher.json` (implemented), `launcher-ui.json`, `queue.json`, `Logs\`, `Updates\`, and rev. 3 `client\`, `packs\`, `store\` |
| `HKCU\…\Uninstall\Generals Online` | the uninstall entry |
| `HKCU\Software\GeneralsOnline\InstallPath` | the game folder (implemented) |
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
