# Generals Online installer and release packaging

The signed launcher EXE is also the installer, updater, and uninstaller. Run it directly on a fresh machine to start the built-in setup; no separate installer is packaged. If the downloaded EXE matches the installed build, it says the launcher is already up to date and opens the installed copy. Starting the installed copy directly does not show that notice.

| File | Purpose |
|---|---|
| `package.ps1` | Builds the launcher, copies it to `GenOnlineLauncher-<version>.exe`, signs that exe for the updater and writes the release manifest; `-Authenticode` adds the Certum signature (ssign) first |
| `release.ps1`, `release.sh` | The release: checks, signed build, upload to R2 (Windows and Linux; see "Release") |
| `updater.key.pub` | The updater **public** key; compiled into `genonline_launcher.exe` (`selfupdate::PUBLIC_KEY`) |
| `generals-online.ico` | Launcher icon; embedded in `genonline_launcher.exe` (`build.rs`) |

## Build

Requirements: Rust toolchain (stable, plus the pinned nightly with `rust-src`, see "Windows 7") and MSVC build tools, `cargo install cargo-packager --locked` (0.11.x; its signer makes the updater signature), PowerShell 7 (`pwsh`) and the updater private key (below).

```powershell
pwsh -File installer/package.ps1
```

Output in `artifacts/installer/` (gitignored):

- `GenOnlineLauncher-<version>.exe`, the release payload (the script prints size and SHA-256), and `GenOnlineLauncher-<version>.exe.sig`, its updater signature.
- `installer-release.json`, the release manifest (format below), written last. `-ReleaseBaseUrl` sets the folder URL the exe is published under (default: the folder of `launcher_updates.source_url`; another origin only suits a sandbox manifest, see "Sandbox testing"), `-Notes` the release notes.

Options: `-SkipCargoBuild` packages the existing `target/i686-win7-windows-msvc/release/genonline_launcher.exe`; `-Toolchain` names the nightly; `-Jobs` limits cargo jobs (default 4, LLVM can run out of memory at full parallelism); `-NoUpdaterSignature` builds the exe only (no `.sig`, no manifest); `-PrivateKey <path>` names the updater key. The script refuses a `genonline_launcher.exe` whose file or product version is not the Cargo version, that is not 32-bit x86, that imports a CRT DLL, or that Windows 7 could not load.

### Version

`Cargo.toml` `[package] version` (`major.minor.patch`, CalVer `YYYY.MM.N`, currently 2026.12.4) is the single source: `build.rs` generates the PE version resource of `genonline_launcher.exe` from it (the Burn contract needs a worker version of at least 1.0.13), it names the release payload `GenOnlineLauncher-<version>.exe`, and the self-update requires the manifest version to equal the signed exe's PE version. Pre-release versions are never offered.

## Updater signing key

Releases are signed with a minisign key pair made by `cargo packager signer generate`.

- **Public key:** `installer/updater.key.pub`, committed and compiled into `genonline_launcher.exe`. A launcher accepts an update only if the new `genonline_launcher.exe` is signed by the matching private key.
- **Private key:** **not in the repository.** The development key is `%USERPROFILE%\.generalsonline-signing\updater.key` on the machine that created it (no password). `package.ps1` reads it from `-PrivateKey`, else `$env:CARGO_PACKAGER_SIGN_PRIVATE_KEY` (a path or the key text), else that default path; a password goes in `$env:CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD`. Release signing needs it; keep a backup in a password manager. The script refuses a key whose id does not match `updater.key.pub`.
- **Rotation:** replacing the key needs a launcher release that carries the new public key and that users install first (an old launcher rejects an exe signed by the new key). Since nothing is released yet, generate the production key before the first public release, ideally with a password (`cargo packager signer generate --path <file>`), replace `updater.key.pub` and keep the private key out of the repository.

## Content signing keys

Everything the launcher downloads for the game is signed with a minisign **content key**, separate from the updater key: channel pointers (`v1/channels/<channel>/<game>.json`), client release manifests, pack feeds and pack manifests. Each JSON file has a `.minisig` next to it.

- **Trusted keys:** `delivery.content_keys` in `config/updater.settings.json`, compiled into the launcher. Each entry is the base64 of a whole minisign public key file, as `publish keygen` prints it. A signature by a key not in the list is refused ("no content key matches the signature"), and with the list empty the launcher fetches no game content.
- **Current keys:**
  - `176FBB7D5708E936`: signs everything today. 1Password, vault "OutpostInfra", item "GenOnline content key (current)" (password, `content-current.key`, `content-current.pub`).
  - `3CB219835CCD1665`: the next key, trusted but not used yet. Item "GenOnline content key (next)".
- **Signing:** `cargo run --example publish -- ... --key <secret key file>` signs with the trusted comment `genonline release`; the key password comes from `GENONLINE_KEY_PASSWORD` or the terminal. `minisign -S -s <key> -m <file> -t "genonline release"` signs a single file, such as a hand-edited pointer. Check a file before uploading it with `minisign -Vm <file> -P <RW... public key>`.
- **Adding a key:** `cargo run --example publish -- keygen --out <name>` writes an encrypted `<name>.key` and `<name>.pub` and prints the `delivery.content_keys` entry. Keep the secret key offline; it never goes to the repository, the CDN or an upload runner. Release a launcher that trusts the new key before anything is signed with it.
- **Rotation and revocation:** sign with the next key once every launcher in use trusts it; revoking is a launcher release that drops its entry.

## Launcher self-update

**Required.** The launcher installs a newer launcher release before anything else on the home: before the game update check, any game update, Repair, the runtime install or Play. The main README describes its rules. The launcher replaces its own exe. Implemented in `src/updater/selfupdate.rs` (manifest, download, verification, staging, the `--replace-launcher` copy; tests), `src/launcher/main_page.rs` (the gate, `LauncherUpdate`; tests) and `src/gui/selfupdate_ui.rs` (UI glue).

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
3. Run the script again without the switch: it uploads the payload and its stable copy first and the manifest last, and checks the public copies (see "Release" below).

### Sandbox testing

With `--data-dir`, `GENONLINE_LAUNCHER_SELF_UPDATE_URL=<manifest url>` enables the self-update for that session and reads the manifest from that URL (plain http allowed, exe URL on the same origin). It is ignored without `--data-dir`. The sandbox's installed exe is `<data dir>\genonline_launcher.exe`; the replacing copy gets the same `--data-dir` and touches no registry entry.

`cargo run --release --example selfupdate_roundtrip -- <absolute scratch data dir>` runs check, download, verification and staging without the UI and prints the staged path (it starts nothing); `cargo test --test slow selfupdate_security` covers signature, size caps, redirects, origin, the format and the version binding with a local scripted server and throwaway keys.

## Windows 7

The launcher is a 32-bit build for `i686-win7-windows-msvc`, so one executable runs on Windows 7 SP1 to Windows 11, 32- and 64-bit (on 64-bit Windows it runs under WOW64, large-address-aware). The game is 32-bit too. EOS Anti-Cheat needs a 64-bit OS, so on 32-bit Windows only the Generals Online anti-cheat provider is available.

What a 32-bit process changes, and how the launcher handles it:

- Registry: HKLM\SOFTWARE reads go through the 32-bit (WOW6432Node) view by default. Every machine-wide lookup names its views explicitly (EA keys, the Visual C++ runtime, Steam, the old installs), so 32- and 64-bit entries are both found.
- File system: System32 is redirected to SysWOW64, so Explorer is started as `%SystemRoot%\explorer.exe`. `%ProgramFiles(x86)%` does not exist on 32-bit Windows; `paths::program_files_x86` falls back to `%ProgramFiles%` (Steam fallback, EAC service).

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
- **The import check.** `package.ps1` and `release.sh` refuse an executable whose static imports name one of those DLLs, or a Windows 8+ DLL the standard library uses on the regular target (`api-ms-win-core-synch-l1-2-0.dll`, `bcryptprimitives.dll`). After a dependency update, run `package.ps1` and fix any new function the same way.
- **Rendering and fonts.** Windows 7 has no DirectX 12; when the GPU renderer cannot start, the launcher falls back to the software renderer as it does elsewhere. DirectWrite font fallback (Windows 8.1+) is unavailable there, which fontique tolerates.
- **Not yet run on Windows 7.** This setup is checked by the import audit and the hook's unit tests only.

## Release

`installer/release.ps1` (Windows, PowerShell 7) and `installer/release.sh` (Linux, bash) build, sign and publish a release. They run the same steps:

1. **Preflight.** The working tree must be clean (`-AllowDirty` / `--allow-dirty` overrides that). The public manifest at `launcher_updates.source_url` must offer an older version, or none. `launcher/GenOnlineLauncher-<version>.exe` must not exist in the bucket yet. A wrong updater key fails before the release build and before the Certum signature: here in `release.sh`, and at the start of `package.ps1` on Windows (after the checks of step 2).
2. **Checks.** `cargo fmt --check` and `cargo clippy -- -D warnings`, plus `cargo test` on Windows. The tests need Windows, so `release.sh` runs only fmt and clippy (for the Windows target); run the tests on Windows. `-SkipTests` / `--skip-checks` skips this step.
3. **Build and Authenticode.** Release build: `package.ps1 -Authenticode` on Windows, `cargo +<nightly> xwin build -Z build-std --target i686-win7-windows-msvc` on Linux (see "Windows 7").
   - The build is copied to `artifacts/installer/GenOnlineLauncher-<version>.exe` (`target/` stays unsigned). The script asks for the 6-digit code of the SimplySign phone app and runs [ssign](https://github.com/Le-Syl21/ssign) on that copy straight away; the code expires in about 30 s.
   - The signature must verify, carry a timestamp and include the pinned certificate (`-PublisherCertificateSha256` / `--publisher-cert-sha256`, or `GENONLINE_PUBLISHER_CERT_SHA256`). Windows uses `Get-AuthenticodeSignature`; Linux uses `osslsigncode verify` against the system CA bundle, and openssl for the pin. The signed exe must still carry the Cargo version as its PE version.
4. **Updater signature and manifest.** The minisign signature covers the final bytes, so it comes after the Authenticode signature. `installer-release.json` is written last, in the layout of "Release manifest": `platforms.windows-i686` with the exe URL (`<folder of source_url>/GenOnlineLauncher-<version>.exe`, same https origin, no query), that signature and `format: "exe"`. `release.ps1` checks the manifest against the exe and its `.sig` before anything is uploaded.
5. **Upload to Cloudflare R2** (`online-generals-cdn`, folder `launcher/`, served as `https://cdn.generals.online/launcher/`) with the AWS CLI profile `generals-online-r2`:
   - `launcher/GenOnlineLauncher-<version>.exe` goes first, with `immutable` caching. The same signed exe then goes to `genonline_setup.exe` at the bucket root (`https://cdn.generals.online/genonline_setup.exe`), the stable download name for fresh installs, with `no-cache`. The manifest goes last, with `no-cache`, so no manifest ever names an exe that is not there yet.
   - The script then reads the public manifest back (version, URL, signature, format) and downloads both public exes (versioned and stable) to compare their SHA-256 with the built one.
   - `-NoUpload` / `--no-upload` stops before this step.

Inputs:

- `CERTUM_EMAIL`: the SimplySign account. The one-time code is typed; the TOTP seed is never stored.
- `GENONLINE_PUBLISHER_CERT_SHA256`: the SHA-256 of the Certum certificate.
- The updater private key (see "Updater signing key").
- ssign: v0.1.10 from <https://github.com/Le-Syl21/ssign/releases>. Check the SHA-256 shown on the release page:
  - `ssign-windows-x86_64.zip`: `68acfc7535830abb716c85a08f28d36dd46ed3098e3cf5c6f0ebe3c8c6694516`
  - `ssign-linux-x86_64.tar.gz`: `d5f82574b7f667556fec5cd1a2df77a6ae586f15c8acbb1f8b68c9a5c5517075`

  Put it on `PATH` or pass `-Ssign` / `--ssign`. It is an unofficial tool, not affiliated with Certum.

Linux tools: rustup with stable (plus its `i686-pc-windows-msvc` target, for clippy) and the pinned nightly with `rust-src`, `cargo install cargo-xwin cargo-packager --locked`, and `llvm` (for `llvm-rc`: `build.rs` embeds the version resource, icon and manifest whenever the target is Windows). Also `osslsigncode`, `openssl`, `jq`, `curl` and the AWS CLI. cargo-xwin downloads the MSVC CRT and Windows SDK on first use, which accepts Microsoft's license for them.

```powershell
$env:CERTUM_EMAIL = 'you@example.com'; $env:GENONLINE_PUBLISHER_CERT_SHA256 = '<64 hex>'
pwsh -File installer/release.ps1 -NoUpload
```

```bash
CERTUM_EMAIL=you@example.com GENONLINE_PUBLISHER_CERT_SHA256=<64 hex> installer/release.sh --no-upload
```

`package.ps1` without `-Authenticode` builds an exe without Authenticode and a development manifest (for a sandbox manifest, see "Sandbox testing").
