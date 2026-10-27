# Generals Online installer (Inno Setup)

A per-user Inno Setup installer for the Rust launcher, plus the release manifest the launcher's self-update reads (`src/selfupdate.rs`).

| File | Purpose |
|---|---|
| `GeneralsOnline.iss` | The installer script (Inno Setup 6.6 or newer) |
| `build-installer.ps1` | Builds the launcher, fetches and verifies the VC++ runtime, runs ISCC, writes the hash and a sample manifest |
| `generals-online.ico` | App and Setup icon (16 to 256 px, made from `ui/assets/generals-online-icon-256.png`); also embedded in `Launcher.exe` through `resources/app.rc` |

## Build

Requirements: Rust toolchain and MSVC build tools (as for the launcher), [Inno Setup 6.6+](https://jrsoftware.org/isinfo.php) at `C:\Program Files (x86)\Inno Setup 6\ISCC.exe` (or pass `-Iscc`), network access to `download.visualstudio.microsoft.com` the first time.

```powershell
pwsh -File prototypes/rust-launcher/installer/build-installer.ps1
```

Output in `prototypes/rust-launcher/artifacts/installer/` (gitignored):

- `GeneralsOnlineSetup-<version>.exe`, where `<version>` is the FileVersion of the built `Launcher.exe` (from `resources/app.rc`, currently 1.0.13.0). The script prints its size and SHA-256.
- `GeneralsOnlineSetup-<version>.release.json`, a sample launcher release manifest (see below). `-ReleaseBaseUrl` sets the folder URL the Setup is published under (default: the folder of `launcher_updates.source_url`); `-ReleaseNotesUrl` adds `releaseNotesUrl`.

Options: `-SkipCargoBuild` packages the existing `target/release/Launcher.exe`; `-NoAppLocalCrt` leaves out the VC++ x64 DLLs (see below); `-Sign -CertificateThumbprint <sha1>` is the code-signing hook (see below).

## What gets installed where

| What | Where |
|---|---|
| `Launcher.exe` (name kept: the update helper and the Burn contract use it) and the app-local VC++ x64 DLLs | `%LOCALAPPDATA%\Programs\GeneralsOnline\` (no folder page) |
| Start menu shortcut "Generals Online" | `%APPDATA%\Microsoft\Windows\Start Menu\Programs\` (skipped with `/NOICONS`) |
| Desktop shortcut "Generals Online" | optional task, checked by default (`/TASKS=""` skips it) |
| Uninstall entry | `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\{D35CAFB8-03DC-40C7-8B06-7E946C2D140A}_is1` |
| VC++ x86 runtime | machine-wide, only when missing (below) |

- **AppId** `{D35CAFB8-03DC-40C7-8B06-7E946C2D140A}`. Never change it: it is how Setup finds an existing installation to upgrade and how Windows lists the uninstaller.
- No administrator rights (`PrivilegesRequired=lowest`, no override dialog). Only the VC++ runtime step asks Windows for permission, and only when the runtime is missing.
- `WizardStyle=modern dark`, English and German (picked from the Windows language), finish page with "Launch Generals Online".
- `CloseApplications=force`, `RestartApplications=no`: a running launcher is closed before its files are replaced.
- Architecture: `build-installer.ps1` reads the PE machine type of `Launcher.exe`. The launcher is built for x86_64 today (Skia has no prebuilt i686 binaries), so Setup uses `ArchitecturesAllowed=x64compatible` and installs in 64-bit mode. An i686 build would get `x86compatible`.
- Upgrades: a newer Setup installs over the existing one in place (same AppId, same folder). An older Setup refuses to replace a newer installation with a message (exit code 1) unless `/ALLOWDOWNGRADE` is given.
- Uninstall (Apps & features or `unins000.exe`) removes the app folder, the shortcuts and the uninstall entry. It then asks whether to also remove the launcher's own logs and caches in `%LOCALAPPDATA%\GeneralsOnline` (default No; a silent uninstall keeps them; a linked folder is never removed). The game folder, `Documents\Command and Conquer Generals Zero Hour Data` and `HKCU\Software\GeneralsOnline` are never touched.

### VC++ runtimes

- **x86 (for the game), pinned.** The pin is the Burn bundle's `installer/GeneralsOnline.Bundle/vc-redist-x86.pin.json` (Microsoft URL, size, SHA-256, SHA-512, signer subject and thumbprint, file version 14.51.36247.0). `build-installer.ps1` applies the same checks as `Get-PinnedVCRuntime.ps1` (it reuses the repository's `artifacts/installer/vendor` copy when present, else downloads with `curl.exe`, https only) and caches the file in `artifacts/vendor/vc-x86/<version>/`. There is no automatic pin refresh: a different file fails the build. `VC_redist.x86.exe` is embedded in Setup and extracted to `{tmp}` only when needed.
  At install time Setup reads `SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\X86` in the 32-bit and the 64-bit registry view; `Installed=1` with `Major.Minor.Bld` at least the pin's 14.51.36247 counts as present (a newer runtime is kept, never downgraded). Otherwise it explains the step and runs `VC_redist.x86.exe /install /quiet /norestart` through `runas`. Exit codes: 0 and 1638 (newer present) succeed; 3010 and 1641 tell the user to restart Windows before playing; 1602 or a declined prompt (1223) warn that the game needs the runtime; anything else warns with the code. The launcher install always continues.
- **x64 (for the launcher itself), app-local.** `Launcher.exe` is an x86_64 binary that imports `MSVCP140.dll` and `VCRUNTIME140.dll` (Skia's C++ code; a static-CRT build needs a from-source Skia build). The x86 runtime does not provide them, and a fresh Windows does not have the x64 runtime. `build-installer.ps1` therefore copies `msvcp140.dll`, `vcruntime140.dll` and `vcruntime140_1.dll` from the newest Visual Studio `VC\Redist\MSVC\<version>\x64\Microsoft.VC14x.CRT` folder (checked: valid Microsoft signature, x64) into the app folder. These are redistributable files; app-local copies are not serviced by Windows Update, so rebuild the installer with current build tools for releases. The alternative is a second pinned redist (`VC_redist.x64.exe`) installed like the x86 one.

### Command line

Standard Inno Setup switches work (`/SILENT`, `/VERYSILENT`, `/SUPPRESSMSGBOXES`, `/NORESTART`, `/DIR=`, `/LOG=`, `/TASKS=`). Additional ones:

| Switch | Effect |
|---|---|
| `/RELAUNCH` or `/RELAUNCH=1` | After a silent install, start `Launcher.exe` (used by the self-update) |
| `/DATADIR="dir"` | Pass `--data-dir "dir"` to that relaunch (sandbox sessions) |
| `/ALLOWDOWNGRADE` | Allow installing over a newer version |
| `/NOICONS` | No Start menu shortcut |

Sandbox install test (no shortcuts, nothing started):

```powershell
.\GeneralsOnlineSetup-1.0.13.0.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /DIR="C:\Temp\go-test" /NOICONS /TASKS=""
C:\Temp\go-test\unins000.exe /VERYSILENT /SUPPRESSMSGBOXES
```

## Launcher self-update

Disabled in the shipped `config/updater.settings.json` (`launcher_updates.enabled: false`), fully implemented in `src/selfupdate.rs` (logic, tests) and `src/selfupdate_ui.rs` (UI glue).

1. With every game update check (when the home is entered, off the UI thread) the launcher fetches `launcher_updates.source_url`: https only, redirects refused, at most 64 KiB, 30 s timeout.
2. A release whose version is strictly greater than the running `Launcher.exe` FileVersion shows a notice at the top right of the home hero: "Launcher update 1.0.14 available · Restart to update" ("Launcher-Update 1.0.14 verfügbar · Neu starten zum Aktualisieren"). Nothing happens without a click; the notice is hidden while the game runs and cannot be clicked while a game update installs.
3. The click downloads Setup into a new private folder `%LOCALAPPDATA%\GeneralsOnline\LauncherUpdate\<token>\` (never an existing file), with progress in the notice, then checks size and SHA-256 (and SHA-512 when given). With `publisher_certificate_thumbprints` configured it checks the Authenticode signature (`WinVerifyTrust`, whole-chain revocation) and that the SHA-256 of the leaf signer certificate is one of the pins. `enabled: true` without pins is rejected when `launcher.json` loads; only the `--data-dir` sandbox override below may run hash-only (with a logged warning).
4. If the game is not running, it starts `Setup.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /RELAUNCH=1 /DIR="<folder of the running Launcher.exe>" [/DATADIR="<--data-dir>"] /LOG="<download folder>\setup.log"` and exits. Setup replaces the files and starts the launcher again. Download folders are deleted at the next start.

Any failure shows "Launcher update failed · Try again" and is logged under `Launcher update`; the launcher keeps working.

### Release manifest

`launcher_updates.source_url` (today `https://cdn.generals.online/launcher/installer-release.json`) serves:

```json
{
  "schemaVersion": 1,
  "version": "1.0.14.0",
  "fileName": "GeneralsOnlineSetup-1.0.14.0.exe",
  "url": "https://cdn.generals.online/launcher/GeneralsOnlineSetup-1.0.14.0.exe",
  "size": 20438965,
  "sha256": "<64 hex digits>",
  "sha512": "<128 hex digits, optional>",
  "releaseNotesUrl": "https://www.playgenerals.online/... (optional)"
}
```

Rules (ported from the C# `BundleUpdateManifest`): member names are case-sensitive and unknown members are rejected; `schemaVersion` is 1; `version` (alias `bundleVersion`) has three or four numeric parts, each at most 65535; `url` uses the manifest's https origin without user info, query or fragment, and its last path segment equals `fileName`; `fileName` is a plain `.exe` name; `0 < size <= 512 MiB`; `sha256` is 64 hex digits; `sha512`, when present, 128.

### Release steps

1. Bump the version in `resources/app.rc` (`FILEVERSION`, `PRODUCTVERSION` and both strings; keep it at 1.0.13 or higher).
2. Run `build-installer.ps1` (with `-Sign` for a release) and test the Setup.
3. Upload `GeneralsOnlineSetup-<version>.exe` next to the manifest URL, then publish the generated `.release.json` as `installer-release.json` (Setup first, manifest last).
4. To ship the self-update, set `launcher_updates.enabled: true` and the publisher certificate SHA-256 pins in `config/updater.settings.json` (embedded at build time) in a launcher release that users install first.

### Sandbox testing

With `--data-dir`, `GO_LAUNCHER_SELF_UPDATE_URL=<manifest url>` enables the self-update for that session and reads the manifest from that URL (plain http allowed, Setup URL on the same origin). It is ignored without `--data-dir`. Note that Setup then installs into the folder of the running `Launcher.exe` (for example `target\release`), so use a copy of the executable. The automated tests (`cargo test selfupdate`) cover manifest parsing and validation, version comparison, the offer decision, download and verification against a local mock server, a hash mismatch, redirects, cancellation, pin matching, the hash-only path and the Setup command line. A read-only check of the Windows signature path: `GO_SIGNED_FILE=<signed exe> cargo test -- --ignored live_authenticode --nocapture`.

## Code signing

Not configured. `-Sign -CertificateThumbprint <sha1>` signs `Launcher.exe` before packaging and Setup afterwards with `signtool sign /fd sha256 /tr <TimestampUrl> /td sha256` (Windows SDK on `PATH`, certificate in the current user's store). The uninstaller inside Setup is only signed when the script also sets Inno's `SignTool` directive; add that when a certificate exists. Unsigned builds trigger SmartScreen warnings, and the self-update can only be pinned once releases are signed.
