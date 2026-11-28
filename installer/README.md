# Generals Online installer (cargo-packager, NSIS)

> **Planned replacement:** the launcher is to become its own installer, updater and uninstaller,
> and this NSIS Setup is to be dropped. See [`docs/LAUNCHER_LIFECYCLE.md`](../docs/LAUNCHER_LIFECYCLE.md).

The release scripts of the Rust launcher, the signing key of its self-update (`src/selfupdate.rs`, which replaces the exe itself), and a minimal per-user NSIS Setup built by [cargo-packager](https://github.com/crabnebula-dev/cargo-packager) 0.11 for development only: releases publish the signed `genonline_launcher.exe`, not this Setup.

| File | Purpose |
|---|---|
| `../Cargo.toml` `[package.metadata.packager]` | Packager configuration of the development Setup (product, identifier, binaries, NSIS options) |
| `nsis/installer.nsi` | The NSIS template (derived from cargo-packager 0.11.8, see below) |
| `nsis/English.nsh` | NSIS message strings (cargo-packager's English file, with the uninstall checkbox reworded) |
| `package.ps1` | Builds the launcher, copies it to `GenOnlineLauncher-<version>.exe`, signs that exe for the updater and writes the release manifest; `-Authenticode` adds the Certum signature (ssign) first; `-Setup` also builds an unsigned development Setup |
| `release.ps1`, `release.sh` | The release: checks, signed build, upload to R2 (Windows and Linux; see "Release") |
| `updater.key.pub` | The updater **public** key; compiled into `genonline_launcher.exe` (`selfupdate::PUBLIC_KEY`) |
| `content-release.key.pub`, `content-channel.key.pub` | The trusted **public** keys of the v2 game content (PATCH_FORMAT 11.1); compiled in (`updater::v2`); one key each, see "Content signing keys" |
| `generals-online.ico` | App and Setup icon; also embedded in `genonline_launcher.exe` (`build.rs`) |

## Build

Requirements: Rust toolchain (stable, plus the pinned nightly with `rust-src`, see "Windows 7") and MSVC build tools, `cargo install cargo-packager --locked` (0.11.x; its signer makes the updater signature), PowerShell 7 (`pwsh`) and the updater private key (below). Only `-Setup` needs NSIS and 7-Zip: cargo-packager downloads NSIS 3.09 and two plugins into `%LOCALAPPDATA%\.cargo-packager` on first use, with hash checks, and 7-Zip (`7z` on `PATH` or in `%ProgramFiles%\7-Zip`) extracts the launcher from Setup to check it is the one that was built.

```powershell
pwsh -File installer/package.ps1
```

Output in `artifacts/installer/` (gitignored):

- `GenOnlineLauncher-<version>.exe`, the release payload (the script prints size and SHA-256), and `GenOnlineLauncher-<version>.exe.sig`, its updater signature.
- `installer-release.json`, the release manifest (format below), written last. `-ReleaseBaseUrl` sets the folder URL the exe is published under (default: the folder of `launcher_updates.source_url`; another origin only suits a sandbox manifest, see "Sandbox testing"), `-Notes` the release notes.
- With `-Setup`: `GeneralsOnlineSetup-<version>.exe`, an unsigned development Setup (about 12 MB). It is not published and not in the manifest.

Options: `-SkipCargoBuild` packages the existing `target/i686-win7-windows-msvc/release/genonline_launcher.exe`; `-Toolchain` names the nightly; `-Jobs` limits cargo jobs (default 4, LLVM can run out of memory at full parallelism); `-NoUpdaterSignature` builds the exe only (no `.sig`, no manifest); `-PrivateKey <path>` names the updater key; `-Setup` adds the development Setup (not with `-Authenticode`). The script refuses a `genonline_launcher.exe` whose file or product version is not the Cargo version, that is not 32-bit x86, that imports a CRT DLL, or that Windows 7 could not load.

### Version

`Cargo.toml` `[package] version` (`major.minor.patch`, CalVer `YYYY.MM.N`, currently 2026.11.0) is the single source: `build.rs` generates the PE version resource of `genonline_launcher.exe` from it (the Burn contract needs a worker version of at least 1.0.13), it names the release payload `GenOnlineLauncher-<version>.exe`, and the self-update requires the manifest version to equal the signed exe's PE version. Pre-release versions are never offered.

## What gets installed where (development NSIS Setup only)

> **Development only.** This section, "Behaviour", "Command line" and "The NSIS template" describe
> the unsigned NSIS Setup that `package.ps1 -Setup` builds for testing. It is **not** how players
> install the launcher: the shipped launcher installs itself into
> `%LOCALAPPDATA%\GeneralsOnline\genonline_launcher.exe` (no space; uninstall entry
> `HKCU\…\Uninstall\GeneralsOnline`), updates itself by replacing that exe and starts that one
> copy from any other copy ([`docs/LAUNCHER_LIFECYCLE.md`](../docs/LAUNCHER_LIFECYCLE.md) §2.1,
> §6). The folder below, `%LOCALAPPDATA%\Generals Online\` (with a space), is this development
> Setup's own and is not the shipped install.

| What | Where |
|---|---|
| `genonline_launcher.exe` (the name must match `updater::helper::HELPER_EXE`: the elevated update helper is a copy of it) and `uninstall.exe` | `%LOCALAPPDATA%\Generals Online\` (no folder page; `/D=` overrides it) |
| Start menu shortcut "Generals Online" | `%APPDATA%\Microsoft\Windows\Start Menu\Programs\` (no folder; skipped with `/NS`) |
| Desktop shortcut "Generals Online" | skipped with `/NS` |
| Uninstall entry | `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Generals Online` |
| Remembered install folder | `HKCU\Software\Generals Online\Generals Online` (removed on uninstall) |

- This is **not** the folder of any earlier installer and it shares none of their registry keys. This Setup does not touch earlier installs; the launcher itself retires the ones it replaces (`src/legacy.rs`, see `docs/PORT_STATUS.md`). The launcher's own data folder `%LOCALAPPDATA%\GeneralsOnline` (no space) is separate from the install folder `%LOCALAPPDATA%\Generals Online`.
- Setup never asks for administrator rights (`RequestExecutionLevel user`, per-user HKCU).
- The VC++ x86 runtime the **game** needs is not part of Setup. The launcher installs it itself (`vcruntime`, `updater::runtime`): on a user click it downloads the pinned `VC_redist.x86.exe` (`game_runtime` in `config/updater.settings.json`, kept equal to `config/vc-redist-x86.pin.json` by a unit test; before Windows 10 `game_runtime.before_windows_10`, the last VC++ 2022 build, which is also the minimum required everywhere), verifies size, SHA-256 and SHA-512 and runs it `/install /quiet /norestart` from the same elevated helper that applies game updates (one UAC prompt); a runtime that is already present at the pinned version or newer is never replaced. Refreshing the pin means updating both files together (the unit test fails otherwise). `genonline_launcher.exe` is 32-bit x86 (see "Windows 7") with a static CRT (`.cargo/config.toml`, `-C target-feature=+crt-static`) and renders with FemtoVG on wgpu (pure Rust), so it imports no `MSVCP140.dll`, `VCRUNTIME140.dll` or `VCRUNTIME140_1.dll`. `package.ps1` checks that on every run; by hand: `rg -a -o -i "(vcruntime140(_1)?|msvcp140)\.dll" target/i686-win7-windows-msvc/release/genonline_launcher.exe` must print nothing.

### Behaviour

- **No wizard.** Double-clicking Setup shows only a small progress window that closes by itself, then starts `genonline_launcher.exe` as the current user. English only.
- **Upgrade** over an existing install is the same dialog, in place (same folder, from the registry).
- **Downgrade** (Setup older than the installed version, `allow-downgrades = false`): one message box, nothing is installed. With `/S` it is silent and exits with code 1.
- A running `genonline_launcher.exe` is closed before its file is replaced. Caveat: cargo-packager's `CheckIfAppIsRunning` ends every process named `genonline_launcher.exe` for the user (`nsis_tauri_utils` matches the name, not the path). The name is unique on purpose: the C# launcher is `Launcher.exe` and is never closed by this Setup.
- **Uninstall** (Apps & features, or `uninstall.exe`): one confirmation page with the unchecked option "Also delete the launcher logs and caches". Only when it is ticked does it remove `%LOCALAPPDATA%\GeneralsOnline` (`appdata-paths` in `Cargo.toml`, the only path it can remove; NSIS `RmDir /r`). A silent uninstall never ticks it. The game folder, `Documents\Command and Conquer Generals Zero Hour Data` and `HKCU\Software\GeneralsOnline` are never touched. The uninstaller removes the shortcuts, the uninstall entry and the remembered-folder key.

### Command line

| Switch | Effect |
|---|---|
| `/S` | Silent: no window; does not start the launcher (unless `/R`) |
| `/P` | Passive (progress window only, no message boxes); does not start the launcher (unless `/R`) |
| `/R` | Start `genonline_launcher.exe` after a silent or passive install |
| `/NS` | No Start menu and desktop shortcuts |
| `/D=<dir>` | Install folder; must be the **last** argument, unquoted |

`uninstall.exe /S` uninstalls silently (it returns at once and finishes in the background; add `_?=<install dir>` to wait for it).

Sandbox install test (nothing is started, no shortcuts):

```powershell
.\GeneralsOnlineSetup-1.0.13.exe /S /NS /D=C:\Temp\go-test
C:\Temp\go-test\uninstall.exe /S
```

### The NSIS template

`nsis/installer.nsi` is cargo-packager 0.11.8's `src/package/nsis/installer.nsi` (Apache-2.0 / MIT) with these changes. If you update cargo-packager, diff its template against the one here and port changes that matter.

- **Removed:** welcome, license, install-mode, reinstall/uninstall, directory, Start menu and finish pages; the language selector and language registry value; the WiX-uninstall detection; the `both` and `perMachine` install modes and MultiUser; the finish-page "create desktop shortcut" and "run app" buttons; the Start menu folder (the shortcut is `Programs\Generals Online.lnk`). The VC++ runtime step that an earlier version of this template carried is gone too.
- **Kept:** the install section (files, resources, uninstaller, registry entries for Apps & features, `/NS`), `CheckIfAppIsRunning`, passive mode (`/P`), `/R` relaunch, the remembered install folder, file-association and deep-link blocks, the uninstall section, the app-data checkbox and `appdata-paths`, `uninstfinalize` signing of the uninstaller.
- **Added:** the progress-only install page with auto-close; the downgrade refusal in `.onInit` (single message box, silent exit code 1; cargo-packager's own check only ran on its reinstall page, which silent runs skip); starting `genonline_launcher.exe` after a normal install; removal of the remembered-folder key on uninstall; an optional uninstaller signature through `GO_UNINSTALLER_SIGN_COMMAND` (an `nsisconf.nsh` define; no script sets it now that releases do not publish Setup).

## Updater signing key

Releases are signed with a minisign key pair made by `cargo packager signer generate`.

- **Public key:** `installer/updater.key.pub`, committed and compiled into `genonline_launcher.exe`. A launcher accepts an update only if the new `genonline_launcher.exe` is signed by the matching private key.
- **Private key:** **not in the repository.** The development key is `%USERPROFILE%\.generalsonline-signing\updater.key` on the machine that created it (no password). `package.ps1` reads it from `-PrivateKey`, else `$env:CARGO_PACKAGER_SIGN_PRIVATE_KEY` (a path or the key text), else that default path; a password goes in `$env:CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD`. Release signing needs it; keep a backup in a password manager. The script refuses a key whose id does not match `updater.key.pub`.
- **Rotation:** replacing the key needs a launcher release that carries the new public key and that users install first (an old launcher rejects an exe signed by the new key). Since nothing is released yet, generate the production key before the first public release, ideally with a password (`cargo packager signer generate --path <file>`), replace `updater.key.pub` and keep the private key out of the repository.

## Content signing keys

The v2 game content format (`docs/PATCH_FORMAT.md` 11.1) is signed with two minisign keys, separate from the updater key: the **release key** signs client release manifests (and may sign official pack manifests), the **channel key** signs channel pointers. Their public keys are trusted through two compiled-in lists:

- `content-release.key.pub`: the release keys; `content-channel.key.pub`: the channel keys.
- Format: one minisign public key per line, the base64 line of a `minisign.pub` (the `RW...` line). A whole `minisign.pub` can be pasted: its `untrusted comment:` line is skipped, as are blank lines and lines starting with `#`. Any other line must be a valid key, or the list is refused and v2 stays off.
- **Current keys.** `content-release.key.pub` holds key id `87DA456536EEA68E` and `content-channel.key.pub` key id `C7D44DEAD229EC6F`; their encrypted secret keys and passwords are kept offline (1Password, "Community Outpost"). The launcher uses v2 on a channel only when `content_format` in `config/updater.settings.json` says `"v2"` for that channel **and** both lists hold a key; with either list empty the v2 check reports "not configured" and fetches nothing, whatever the configuration says. The shipped configuration says `{ "live": "legacy", "test": "v2" }`: live keeps the legacy content, the test channel (the home's Live/Test menu, which selects the built-in Test profile) uses v2. The v2 content comes only from `content_sources.v2_base_urls` (`https://cdn.generals.online/`, the R2 bucket `online-generals-cdn`); the legacy `base_urls` are never used for v2, and v2 hosts never for legacy.
- **Adding a key:** generate it offline with `cargo run --example patch_pack -- keygen --out <folder outside the repository> --name release|channel` (it asks for a password twice and encrypts the secret key; `--password-env <VAR>` for automation; it refuses `installer/` and never replaces a key). It prints the key id and the line to append to `content-<name>.key.pub`. The secret key never goes to the repository, the CDN or an upload runner. Release a launcher with the new line before anything is signed with that key.
- **Rotation and revocation:** ship a launcher that trusts the current and the next key, then sign with the next key; revoking is a launcher release that drops a line. A signature by a key that is not listed is treated as invalid.

## Launcher self-update

**Required.** The launcher installs a newer launcher release before anything else on the home: before the game update check, any game update, Repair, the runtime install or Play. The behaviour, including offline and failure rules, is specified in [`docs/LAUNCHER_LIFECYCLE.md`](../docs/LAUNCHER_LIFECYCLE.md) §6. It does **not** use this NSIS Setup: the launcher replaces its own exe. Implemented in `src/selfupdate.rs` (manifest, download, verification, staging, the `--replace-launcher` copy; tests), `src/main_page.rs` (the gate, `LauncherUpdate`; tests) and `src/selfupdate_ui.rs` (UI glue).

`config/updater.settings.json` `launcher_updates` has `enabled` (a build-time release switch, on in the shipped configuration; not a player option) and `source_url` (https, no credentials, query or fragment).

1. When the home is entered, and after every game exit, the launcher fetches `source_url`: no redirects, at most 64 KiB, 30 s. Unreachable or invalid counts as "no launcher update", logged under `Launcher update`; the game's own offline rules apply.
2. A release whose version is strictly greater than the running one starts at once, without a click: the signed `genonline_launcher.exe` is downloaded into memory (same origin as the manifest, no redirects, at most 200 MiB, checked against Content-Length and while streaming), its **minisign signature** is verified with the compiled-in public key (always; there is no unsigned path) and its PE version must equal the manifest version and be newer than the running one, so an older but validly signed exe cannot be offered as an update.
3. The verified exe is written to `%TEMP%\genonline-launcher-<version>\genonline_launcher.exe` and started with `--replace-launcher --parent-pid <pid>`; the launcher exits. The copy waits for it, renames the installed exe to `genonline_launcher.exe.old`, copies itself into place, sets `DisplayVersion`, writes `launcher-update-result.json` next to the launcher settings and starts the installed launcher. On failure it restores the old exe and reports the failure to it.
4. Nothing is ever elevated (everything is per user), and nothing happens while the game runs.

A failure shows **Retry launcher update** and keeps Play blocked, except "Play offline" while the server is unreachable.

### Release manifest

`installer-release.json`, published at `launcher_updates.source_url` (today `https://cdn.generals.online/launcher/installer-release.json`), keeps cargo-packager-updater's static layout; the launcher reads only `windows-i686` and accepts only `format: "exe"`:

```json
{
  "version": "1.0.14",
  "notes": "Release notes",
  "pub_date": "2026-11-14T12:00:00Z",
  "platforms": {
    "windows-i686": {
      "url": "https://cdn.generals.online/launcher/GenOnlineLauncher-1.0.14.exe",
      "signature": "<minisign signature of that exe, base64, as cargo packager signer writes it>",
      "format": "exe"
    }
  }
}
```

The exe URL must use the manifest's https origin without credentials, query or fragment. A manifest with `format: "nsis"` (what the scripts published before the exe payload) is treated as unavailable: nothing is offered and nothing is blocked. `package.ps1`, `release.ps1` and `release.sh` write exactly this layout: the signature is the minisign signature of the final, Authenticode-signed `GenOnlineLauncher-<version>.exe`, and the exe is uploaded before the manifest.

### Release steps

1. Bump `version` in `Cargo.toml` (and commit `Cargo.lock`).
2. Run `release.ps1 -NoUpload` (or `release.sh --no-upload`) and test the signed build.
3. Run the script again without the switch: it uploads the payload first and the manifest last, and checks the public copies (see "Release" below).

### Sandbox testing

With `--data-dir`, `GO_LAUNCHER_SELF_UPDATE_URL=<manifest url>` enables the self-update for that session and reads the manifest from that URL (plain http allowed, exe URL on the same origin). It is ignored without `--data-dir`. The sandbox's installed exe is `<data dir>\genonline_launcher.exe`; the replacing copy gets the same `--data-dir` and touches no registry entry.

`cargo run --release --example selfupdate_roundtrip -- <absolute scratch data dir>` runs check, download, verification and staging without the UI and prints the staged path (it starts nothing); `cargo test --test slow selfupdate_security` covers signature, size caps, redirects, origin, the format and the version binding with a local scripted server and throwaway keys.

## Windows 7

The launcher is a 32-bit build for `i686-win7-windows-msvc`, so one executable runs on Windows 7 SP1 to Windows 11, 32- and 64-bit (on 64-bit Windows it runs under WOW64, large-address-aware). The game is 32-bit too. EOS Anti-Cheat needs a 64-bit OS, so on 32-bit Windows only the Generals Online anti-cheat provider is available.

What a 32-bit process changes, and how the launcher handles it:

- Registry: HKLM\SOFTWARE reads go through the 32-bit (WOW6432Node) view by default. Every machine-wide lookup names its views explicitly (EA keys, the Visual C++ runtime, Steam, the old installs), so 32- and 64-bit entries are both found.
- File system: System32 is redirected to SysWOW64, so Explorer is started as `%SystemRoot%\explorer.exe`. `%ProgramFiles(x86)%` does not exist on 32-bit Windows; `paths::program_files_x86` falls back to `%ProgramFiles%` (Steam fallback, EAC service).
- Setup: cargo-packager builds an x86 NSIS Setup (`SetRegView 32`; the launcher's keys are in HKCU, which both views share), so an upgrade over a 64-bit test install finds it.

- **Toolchain.** That target is tier 3, so it builds with a pinned nightly and `-Z build-std`:

  ```powershell
  rustup toolchain install nightly-2026-11-07 --profile minimal --component rust-src
  cargo +nightly-2026-11-07 build --release -Z build-std=std,panic_abort --target i686-win7-windows-msvc
  ```

  `package.ps1`, `release.ps1` and `release.sh` do this, and take `-Toolchain` / `--toolchain`. Day-to-day development and `cargo test` stay on stable; `release.ps1` runs the tests on the Windows 7 target too.
- **Imports Windows 7 lacks.** Four functions from dependencies do not exist on Windows 7:
  - `CoTaskMemFree` and `CoCreateFreeThreadedMarshaler` from `combase.dll` (windows-core, through accesskit and fontique);
  - `RoOriginateErrorW` (windows-result);
  - `SystemParametersInfoForDpi` from `user32.dll` (Slint's winit backend).

  `build.rs` delay-loads `combase.dll`, `api-ms-win-core-winrt-error-l1-1-0.dll` and `user32.dll` for this target. `src/win7_compat.rs` is the delay-load failure hook: it maps `combase.dll` to `ole32.dll`, stubs `RoOriginateErrorW`, and answers `SystemParametersInfoForDpi` with `SystemParametersInfoW`. On Windows 8 and later the hook never runs.
- **Development Setup.** cargo-packager takes the launcher from `<target dir>/<target>/release` and ignores `--binaries-dir`, so `package.ps1 -Setup` passes `--target i686-win7-windows-msvc`, then extracts `genonline_launcher.exe` from Setup with 7-Zip and requires it to be byte-identical to the built one.
- **The import check.** `package.ps1` and `release.sh` refuse an executable whose static imports name one of those DLLs, or a Windows 8+ DLL the standard library uses on the regular target (`api-ms-win-core-synch-l1-2-0.dll`, `bcryptprimitives.dll`). After a dependency update, run `package.ps1` and fix any new function the same way.
- **Rendering and fonts.** Windows 7 has no DirectX 12; when the GPU renderer cannot start, the launcher falls back to the software renderer as it does elsewhere. DirectWrite font fallback (Windows 8.1+) is unavailable there, which fontique tolerates.
- **Not yet run on Windows 7.** This setup is checked by the import audit and the hook's unit tests only; see `docs/PORT_STATUS.md`.

## Release

`installer/release.ps1` (Windows, PowerShell 7) and `installer/release.sh` (Linux, bash) build, sign and publish a release. They run the same steps:

1. **Preflight.** The working tree must be clean (`-AllowDirty` / `--allow-dirty` overrides that). The public manifest at `launcher_updates.source_url` must offer an older version, or none. `launcher/GenOnlineLauncher-<version>.exe` must not exist in the bucket yet. A wrong updater key fails before the release build and before the Certum signature: here in `release.sh`, and at the start of `package.ps1` on Windows (after the checks of step 2).
2. **Checks.** `cargo fmt --check` and `cargo clippy -- -D warnings`, plus `cargo test` on Windows. The tests need Windows, so `release.sh` runs only fmt and clippy (for the Windows target); run the tests on Windows. `-SkipTests` / `--skip-checks` skips this step.
3. **Build and Authenticode.** Release build: `package.ps1 -Authenticode` on Windows, `cargo +<nightly> xwin build -Z build-std --target i686-win7-windows-msvc` on Linux (see "Windows 7").
   - The build is copied to `artifacts/installer/GenOnlineLauncher-<version>.exe` (`target/` stays unsigned). The script asks for the 6-digit code of the SimplySign phone app and runs [ssign](https://github.com/Le-Syl21/ssign) on that copy straight away; the code expires in about 30 s.
   - The signature must verify, carry a timestamp and include the pinned certificate (`-PublisherCertificateSha256` / `--publisher-cert-sha256`, or `GO_PUBLISHER_CERT_SHA256`). Windows uses `Get-AuthenticodeSignature`; Linux uses `osslsigncode verify` against the system CA bundle, and openssl for the pin. The signed exe must still carry the Cargo version as its PE version.
   - No NSIS Setup is built or signed.
4. **Updater signature and manifest.** The minisign signature covers the final bytes, so it comes after the Authenticode signature. `installer-release.json` is written last, in the layout of "Release manifest": `platforms.windows-i686` with the exe URL (`<folder of source_url>/GenOnlineLauncher-<version>.exe`, same https origin, no query), that signature and `format: "exe"`. `release.ps1` checks the manifest against the exe and its `.sig` before anything is uploaded.
5. **Upload to Cloudflare R2** (`online-generals-cdn`, folder `launcher/`, served as `https://cdn.generals.online/launcher/`) with the AWS CLI profile `generals-online-r2`:
   - `launcher/GenOnlineLauncher-<version>.exe` goes first, with `immutable` caching; the manifest goes last, with `no-cache`, so no manifest ever names an exe that is not there yet.
   - The script then reads the public manifest back (version, URL, signature, format) and downloads the public exe to compare its SHA-256 with the built one.
   - `-NoUpload` / `--no-upload` stops before this step.

Inputs:

- `CERTUM_EMAIL`: the SimplySign account. The one-time code is typed; the TOTP seed is never stored.
- `GO_PUBLISHER_CERT_SHA256`: the SHA-256 of the Certum certificate.
- The updater private key (see "Updater signing key").
- ssign: v0.1.10 from <https://github.com/Le-Syl21/ssign/releases>. Check the SHA-256 shown on the release page:
  - `ssign-windows-x86_64.zip`: `68acfc7535830abb716c85a08f28d36dd46ed3098e3cf5c6f0ebe3c8c6694516`
  - `ssign-linux-x86_64.tar.gz`: `d5f82574b7f667556fec5cd1a2df77a6ae586f15c8acbb1f8b68c9a5c5517075`

  Put it on `PATH` or pass `-Ssign` / `--ssign`. It is an unofficial tool, not affiliated with Certum.

Linux tools: rustup with stable (plus its `i686-pc-windows-msvc` target, for clippy) and the pinned nightly with `rust-src`, `cargo install cargo-xwin cargo-packager --locked`, and `llvm` (for `llvm-rc`: `build.rs` embeds the version resource, icon and manifest whenever the target is Windows). Also `osslsigncode`, `openssl`, `jq`, `curl` and the AWS CLI (NSIS and 7-Zip are not needed). cargo-xwin downloads the MSVC CRT and Windows SDK on first use, which accepts Microsoft's license for them.

```powershell
$env:CERTUM_EMAIL = 'you@example.com'; $env:GO_PUBLISHER_CERT_SHA256 = '<64 hex>'
pwsh -File installer/release.ps1 -NoUpload
```

```bash
CERTUM_EMAIL=you@example.com GO_PUBLISHER_CERT_SHA256=<64 hex> installer/release.sh --no-upload
```

`package.ps1` without `-Authenticode` builds an exe without Authenticode and a development manifest (for a sandbox manifest, see "Sandbox testing"); `package.ps1 -Setup` adds an unsigned development NSIS Setup.
