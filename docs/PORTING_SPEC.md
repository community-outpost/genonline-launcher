# Porting spec: Generals Online WPF launcher to Rust

Root: `D:\Projects\Launcher.worktrees\burn-installer`. Paths below are relative to `Launcher\` unless prefixed `installer\`. Citations are `file:line`. The assembly version is 1.0.11 (`Launcher.csproj:13`, `app.manifest:3`), net10.0-windows10.0.19041.0, x86/AnyCPU, WPF + WPF-UI 4.3.0 + Sentry 6.3.0 (`Launcher.csproj:4-30`). Manifest: asInvoker, PerMonitorV2 DPI, longPathAware (`app.manifest:7,18-19`).

Facts to carry into the Rust design:
- There is **no "channel" in the updater**. Live vs test is only a choice of client exe. All endpoints are the same (see section 1).
- **Game updates have no rollback.** Only Control Bar Pro install has one.
- **The "initial game setup" path is already a headless worker**, invoked by the Burn bootstrapper over a named pipe (section 12).
- **Version mismatch:** the installer requires worker >= 1.0.13 (`installer\GeneralsOnline.Bootstrapper\InitialGameSetupClient.cs:19`), but the launcher csproj is 1.0.11. The Rust port must report a worker version >= 1.0.13 in the pipe `Hello` message.

## 0. Size and dependency map

| File | Lines |
|---|---|
| Services/LauncherUpdateService.cs | 1159 |
| Services/DiagnosticsService.cs | 854 |
| Pages/OptionsPage.xaml.cs | 2856 |
| Pages/LauncherPage.xaml.cs | 1358 |
| Models/UpdaterSettings.cs | 345 |
| Services/CommunityPatchVersionService.cs | 399 |
| Services/ControlBarProService.cs | 320 |
| Services/GameContentInventoryService.cs | 286 |
| Services/MapCacheRepairService.cs | 281 |
| Services/GameApiConnectionService.cs | 279 |
| Services/GameInstallationLocator.cs | 248 |
| Services/InitialGameSetupWorker.cs | 183 |
| Services/InstallationCleanupService.cs | 137 |
| Services/EasyAntiCheatService.cs | 120 |
| Services/GameSettingsStorage.cs | 97 |
| Services/LauncherLog.cs | 87 |
| Services/PendingSystemRestartService.cs | 65 |
| Services/GameProcessMonitor.cs | 59 |
| Services/DisplayResolutionService.cs | 57 |
| Services/UpdateSourceAvailabilityService.cs | 54 |
| Services/LauncherSelfUpdateService.cs | 53 |
| Services/AntiCheatProviderSelectionService.cs | 40 |
| Services/InstallationIntegrityService.cs | 22 |
| App.xaml.cs | 112 |
| MainWindow.xaml.cs | 135 |
| Models/* (9 files) | about 640 |
| Configuration/updater.settings.json | 117 |
| installer/shared (3 files) | 90 + 45 + 185 |

Services plus Pages C# is about 9,500 lines. The XAML is about 3,100 lines, and its markup and styling is not ported logic.

Dependency graph, where A -> B means A uses B:
- `LauncherPage` -> `LauncherUpdateService`, `GameApiConnectionService`, `GameProcessMonitor`, `GameInstallationLocator`, `GameSettingsStorage`, `AntiCheatProviderSelectionService`, `PendingSystemRestartService`, `MapCacheRepairService`, `InstallationIntegrityService`, `DisplayResolutionService`, `LauncherLog`.
- `OptionsPage` -> `GameSettingsStorage`, `ControlBarProService`, `EasyAntiCheatService`, `DiagnosticsService`, `LauncherUpdateService`, `DisplayResolutionService`, `GameContentInventoryService`, `GameApiConnectionService.ApplyCachedSelection`, `LauncherLog`.
- `LauncherUpdateService` -> `UpdaterSettings`, `CommunityPatchVersionService`, `GameInstallationLocator`, `GameContentInventoryService`, `ControlBarProService.CleanupManagedInstallation`, `EasyAntiCheatService`, `PendingSystemRestartService`, `GameProcessMonitor`, `InitialGameSetupWorker`, `GameSettings` models, `InitialGameSetupProtocol`.
- `InitialGameSetupWorker` -> `LauncherUpdateService`, `EasyAntiCheatService`, `GameInstallationLocator`, `GameProcessMonitor`, `PendingSystemRestartService`.
- `DiagnosticsService` -> `GameInstallationLocator`, `LauncherUpdateService`, `UpdaterSettings`, `InstallationIntegrityService`, `MapCacheRepairService`, `GameApiConnectionService`, `UpdateSourceAvailabilityService`, `GameSettingsStorage` models.
- `GameApiConnectionService` -> `UpdaterSettings`, `GameSettingsStorage`.
- `EasyAntiCheatService` -> `LauncherUpdateService.DownloadEasyAntiCheatSetupAsync`, `PendingSystemRestartService`, `GameProcessMonitor`.
- `LauncherSelfUpdateService` -> `BundleUpdateManifest`, `BundlePublisherTrust`, `GameProcessMonitor`, and UI state (is the Options page open).
- `InstallationIntegrityService` -> `GameContentInventoryService`, `MapCacheRepairService`.
- `InstallationCleanupService` -> `GameInstallationLocator`, `ControlBarProService`, `GameContentInventoryService`, `UpdaterSettings`. It is dead code (see section 11).
- `LauncherLog` is a leaf, used by everything.

## 1. Settings and config subsystem

### 1.1 `Configuration\updater.settings.json`
- Embedded as a resource with logical name `LauncherWinUI.Configuration.updater.settings.json` (`Launcher.csproj:19-20`).
- It is loaded with `PropertyNameCaseInsensitive` (`Models/UpdaterSettings.cs:57-62,218-221`).
- Every consumer re-loads and re-validates it (`UpdaterSettings.Load()` plus `Validate()`).
- A Rust port can use `include_str!` plus serde.

Full contents (`Configuration/updater.settings.json:1-117`):
- **content_sources**
  - `base_urls`: `https://cdn.playgenerals.online/` and `https://cdn.go.community-outpost.com/`. These are the primary and fallback CDN, tried in order (`:3-6`).
  - `patch_notes_url_templates`: `https://www.playgenerals.online/patchnotes/{version}` and `https://playgenerals.online/patchnotes/{version}` (`:7-10`).
- **service_endpoints.stats_urls** (`:12-17`): `https://api.playgenerals.online/env/prod/contract/1/Monitoring/BasicStats` and `https://api-ru.playgenerals.online/env/prod/contract/1/Monitoring/BasicStats`. The second is the "alternative endpoint".
- **installed_version_file**: `.generalsonline-version` (`:18`).
- **path_overrides** (`:19-30`): archive path prefix `GeneralsOnlineGameData` goes to the documents root at `GeneralsOnlineGameData`. Prefix `Maps` goes to the documents root at `Maps`.
- **delete_before_update** (`:31-40`). Each entry is `{root, path, recursive}`:
  - install: `dbghelp.dll`, `GeneralsOnlineZH_30.exe`, `GeneralsOnlineZH_TestEnvironment.exe`
  - install: `GeneralsOnlineGameData` (recursive), `MapCacheGO.ini`
  - documents: `GeneralsOnlineGameData/MapCacheGO.ini`, `Maps/MapCacheGO.ini`, `MapCacheGO.ini`
- **ignore_archive_paths** (`:41-44`): `EasyAntiCheat_EOS_Setup.exe`, `GeneralsOnlineZH.exe`.
- **conditional_groups** (`:45-60`): group `easyanticheat` is enabled if `install/plugins/easyanticheat` exists. Archive paths: `EAC_LaunchGeneralsOnline.exe`, `EOSSDK-Win32-Shipping.dll`, `xaudio2_9redist.dll`, `EasyAntiCheat`, `plugins/easyanticheat`.
- **release_identity** (`:61-65`):
  - `installed_file` is `GeneralsOnlineZH_60.exe`.
  - `installed_pattern` is `(?<version>[0-9]{6}(?:_QFE[0-9]+)?)[\x00-\x7F]{1,32}Version:ProductTitle`.
  - `download_url_pattern` is `GeneralsOnline_portable_(?<version>[0-9]{6}(?:_QFE[0-9]+)?)\.zip$`.
- **server_version_gate** (`:66-73`):
  - `manifest_urls`: `https://api.playgenerals.online/env/prod/contract/1/VersionManifest` and `https://api-ru.playgenerals.online/env/prod/contract/1/VersionManifest`.
  - `installed_file` is `GeneralsOnlineZH_60.exe`; `crc_property` is `execrc_60`.
- **installation_discovery** (`:74-77`): `steam_game_directory` is `Command & Conquer Generals - Zero Hour`; `validation_file` is `W3DZH.big`.
- **easy_anticheat** (`:78-81`): `installer_archive_path` is `EasyAntiCheat_EOS_Setup.exe`; `product_id` is `fc1cc0d936424212b645105f084d08b0`.
- **launcher_updates** (`:82-86`): `enabled: false`; `source_url` is `https://cdn.generals.online/launcher/installer-release.json`; `publisher_certificate_thumbprints: []`.
- **uninstall_cleanup** (`:87-104`):
  - Install files: `GeneralsOnline.exe`, `GeneralsOnlineZH_30.exe`, `GeneralsOnlineZH_60.exe`, `GeneralsOnlineZH_TestEnvironment.exe`, `EAC_LaunchGeneralsOnline.exe`, `.generalsonline-version`, `.generalsonline-files.json`.
  - Documents dirs: `GeneralsOnline`, `GeneralsOnlineCrashData`, `GeneralsOnlineData`, `GeneralsOnlineGameData`, `GeneralsOnlineScreenshots`.
- **community_patch** (`:105-116`):
  - `display_name`: "Community Patch".
  - `file`: `GeneralsOnlineGameData/500_900_CommunityPatch_CoreINI.big`.
  - `release_api_url`: `https://api.github.com/repos/TheSuperHackers/GeneralsGamePatch2/releases?per_page=20`.
  - `release_page_url_template`: `https://github.com/TheSuperHackers/GeneralsGamePatch2/releases/tag/{version}`.
  - `asset_name`: `500_900_CommunityPatch_CoreINI.zip`; `archive_entry`: `500_900_CommunityPatch_CoreINI.big`.
  - `hash_versions` (SHA-256 uppercase hex to version): `2BCE102F8C903A75EEDA936AEF248A5A2CDEBF47A300EB90FE8BD8DD824B02FC` is `1.0.0`; `6A02ACA9AEBE6602B3E4BB76BF6E2CF35086A33FEC7C6F000D8E7A4048629775` is `1.0.1`.

Model: the records at `Models/UpdaterSettings.cs:266-344`. Property names are the `[JsonPropertyName]` values above.

`Validate()` rules (`:64-180`) that the port must replicate or relax deliberately:
- All URLs must be https, except patch-note templates, which must contain `{version}`.
- Names marked "file name" (`installed_version_file`, `steam_game_directory`, community-patch asset/entry) must equal their own basename.
- Relative paths must not be rooted or contain `..`.
- A root must be `install` or `documents`.
- Regexes must compile and have a named group `version`.
- Launcher updates cannot be enabled without pins; each pin is 64 hex.
- Each `hash_versions` key is 64 hex.

URL helpers:
- `GetContentBaseUris` appends `/` and dedupes (case-insensitive) (`:185-190`).
- The manifest URL is `<base>manifest.json` (`:182-183`).
- Package URLs are `<each base>/<filename of manifest.download_url>` (`:192-198`). **The host in `download_url` is ignored.** Only its filename is used, with the base order preferring the source that served the manifest.

### 1.2 Per-user config files (Documents data dir)
Root: `%USERPROFILE%\Documents\Command and Conquer Generals Zero Hour Data` (via `SpecialFolder.MyDocuments`, so OneDrive-redirected Documents is respected; used identically everywhere, e.g. `Services/GameSettingsStorage.cs:15-19`).

**`GeneralsOnlineData\settings.json`** (game-owned file, read and written by the launcher; `Services/GameSettingsStorage.cs`, `Models/GameSettings.cs:6-71`).
- Pretty-printed JSON, written atomically via `path.<guid>.tmp` then `File.Move(overwrite)` (`GameSettingsStorage.cs:81-95`).
- **Unknown fields must be round-tripped** (`[JsonExtensionData]` at every level).
- Defaults:

| Section | Key | Type | Default |
|---|---|---|---|
| camera | max_height_only_when_lobby_host | float | 310 |
| camera | min_height | float | 100 |
| camera | move_speed_ratio | float | 1 |
| chat | duration_seconds_until_fade_out | int | 30 |
| render | fps_limit | int | 60 |
| render | limit_framerate | bool | true |
| render | stats_overlay | bool | true |
| social | notification_friend_comes_online_menus | bool | true |
| social | notification_friend_comes_online_gameplay | bool | true |
| social | notification_friend_goes_offline_menus | bool | true |
| social | notification_friend_goes_offline_gameplay | bool | true |
| social | notification_player_accepts_request_menus | bool | true |
| social | notification_player_accepts_request_gameplay | bool | true |
| social | notification_player_sends_request_menus | bool | true |
| social | notification_player_sends_request_gameplay | bool | true |
| network | http_version | int | 0 |
| network | use_alternative_endpoint | bool | false |
| data_packs | use_community_data_patch | bool | true |
| plugins | anticheat | string | `easyanticheat` |

- Provider ids: `goanticheat` and `easyanticheat` (`Models/AntiCheatProviderIds.cs:5-6`).
- Reading is a plain deserialize. A failure surfaces a warning dialog and stages defaults (`OptionsPage.xaml.cs:1740-1755`).

**`GeneralsOnlineData\launcher.json`** (`Models/GameSettings.cs:72-83`, `Pages/LauncherPage.xaml.cs:1091-1133,1200-1220`):

| Key | Type | Default |
|---|---|---|
| prefer_experiemental_client (typo is the real key) | bool | true |
| windowed | bool | false |
| resolution_width, resolution_height | int | 0 |
| windowed_width, windowed_height | int | 0 (legacy migration fallbacks) |

- Load rule: use `resolution_*` if > 0, else `windowed_*`, else native resolution.
- Both pairs are written on save.
- The file is created at first load with defaults.
- `prefer_experiemental_client == true` means the live client (`rbLiveClient`). `false` means the test environment (`rbTestEnv`) (`LauncherPage.xaml.cs:1113-1114,1210`).

**`Options.ini`** (game-owned, see section 10): `...\Command and Conquer Generals Zero Hour Data\Options.ini`.

**Command-line overrides** (`LauncherPage.xaml.cs:1236-1248,1254-1264`):
- Launcher args `-win`, `-xres N`, `-yres N` override saved values and are forwarded to the game.
- All other incoming args are forwarded verbatim.
- The launcher adds `-win` (if windowed and not already present) and `-xres W -yres H` if absent.

### 1.3 Launcher-local state (`%LOCALAPPDATA%\GeneralsOnline\`)
- `Logs\launcher-<UTC yyyyMMdd-HHmmss>-<pid>.log` (see section 8)
- `Updates\<identity>-<guid>\{package.zip, payload\, helper\}` (see section 4)
- `community-patch-versions.json`: `{ "<SHA256 hex>": "<version>" }` (`Services/CommunityPatchVersionService.cs:381-384`)
- `control-bar-pro.json`: `{InstallDirectory, Files[]}` (`ControlBarProService.cs:202-205`)
- `pending-system-restart.json`: `{Component, BootStartedUtc}` (`PendingSystemRestartService.cs:10-12`)
- `EasyAntiCheat\EasyAntiCheat_EOS_Setup.exe` (cached EAC installer, `EasyAntiCheatService.cs:14-16`)

### 1.4 Registry state
- `HKCU\Software\GeneralsOnline\InstallPath` (REG_SZ) is the persisted game dir. It is written by `PersistIfValid` (`GameInstallationLocator.cs:123-131`). This is the key hand-off for the Burn installer.
- `HKCU\Software\GeneralsOnline\Launcher\BundleId` is read for self-update (`LauncherSelfUpdateService.cs:38`).
- `HKCU\...\Uninstall\{BundleId}\BundleCachePath` is read for self-update (`:41`).

## 2. Game detection

`GameInstallationLocator.Find(requiredRelativePath="W3DZH.big", steamGameDirectory)` (`Services/GameInstallationLocator.cs:13-45`).

Candidate order, deduped case-insensitively; the **first candidate containing the required file wins**:
1. `AppContext.BaseDirectory` (`:18`).
2. `HKCU\Software\GeneralsOnline` `InstallPath` (`:133-148`).
3. For each registry view 32 then 64 (`:47-107`), in HKLM:
   - `SOFTWARE\Electronic Arts\EA Games\Command and Conquer Generals Zero Hour`: values `InstallPath`, `installpath`.
   - `...\EA Games\ZeroHour`: `InstallPath`, `installpath`.
   - `...\EA Games\Command and Conquer The First Decade`: `zh_folder`.
   - `SOFTWARE\EA Games\Command and Conquer Generals Zero Hour`: `Install Dir`. Two candidates result: the dir itself, and `<dir>\Command and Conquer Generals Zero Hour`.
   - `...\EA Games\Generals`: `InstallPath`, `installpath`. Two sibling candidates under the parent of that path (`:109-121`): `Command and Conquer Generals Zero Hour` and `Command & Conquer Generals - Zero Hour`.
4. `Environment.CurrentDirectory` (`:23`).
5. Steam roots (`:150-167`):
   - HKCU `Software\Valve\Steam` values `SteamPath`, `InstallPath`.
   - HKLM `SOFTWARE\WOW6432Node\Valve\Steam` `InstallPath`.
   - HKLM `SOFTWARE\Valve\Steam` `InstallPath`.
   - `%ProgramFiles(x86)%\Steam`.
6. For each Steam root, the root itself plus every `"path" "<x>"` match in `steamapps\libraryfolders.vdf`. Regex: `"path"\s+"(?<path>[^"]+)"`, case-insensitive, 1s timeout. Backslash `\\` is un-escaped to `\` (`:169-198`). Candidate: `<lib>\steamapps\common\<steamGameDirectory>`.

Normalization (`:228-242`): trim spaces and quotes, `GetFullPath`; if it is a file, use its directory; the directory must exist. **Fallback if nothing is found: `AppContext.BaseDirectory`** (`:44`). With the MSI layout the launcher lives under `%LOCALAPPDATA%\Programs\GeneralsOnline\Launcher\`, so BaseDirectory is not the game. `HasGameInstallation` is then false and the UI shows "Locate Zero Hour" (`LauncherPage.xaml.cs:51-52,129-132`).

Manual locate (`LauncherPage.xaml.cs:757-798`): open-file dialog titled "Locate Command & Conquer: Generals – Zero Hour", filter `Generals.exe`. It accepts if `W3DZH.big` exists beside it, then persists to HKCU. Otherwise it shows a warning and loops.

Existence checks differ by purpose:
- UI "has game": `W3DZH.big` (`LauncherPage.xaml.cs:51`).
- GO client installed: `GeneralsOnlineZH_60.exe` (`LauncherUpdateService.cs:38-40`).
- Setup validation: `Generals.exe` and `W3DZH.big` (`InitialGameSetupWorker.cs:139`).

`LauncherPage_Loaded` calls `PersistIfValid(GameInstallDirectory, "W3DZH.big")` on first load (`:106-112`). `DiagnosticsService` hard-codes `W3DZH.big` and the Steam directory string instead of using config (`DiagnosticsService.cs:118-120`).

Setup-only validation (`InitialGameSetupWorker.ValidateGameDirectory`, `:126-147`):
- It uses `InitialGameSetupProtocol.IsLocalAbsoluteDirectory` (`installer/shared/InitialGameSetupProtocol.cs:125-129`): `X:\...` with a backslash after the drive; no further `:`; no `/`; none of `*?"<>|`; no control characters; no `.` or `..` segments; no segment ending in space or `.`.
- It also forbids a drive root, any reparse point on any ancestor, and zero-length or reparse `Generals.exe`/`W3DZH.big`.

## 3. Launch and process monitor

`GameProcessMonitor` (`Services/GameProcessMonitor.cs:28-57`):
- Enumerates all processes. The game is "running" if a process name starts with `GeneralsOnlineZH` (case-insensitive), or equals `EAC_LaunchGeneralsOnline`, or equals `LaunchGeneralsOnline`. Process names exclude `.exe`.
- `DescribeRunningProcesses` returns `"name (pid), ..."`, or "unavailable" on error.

Launch (`LauncherPage.xaml.cs:1250-1325`):
1. Run map-cache repair (section 9) on a worker thread.
2. Build args (section 1.2).
3. Anti-cheat decision: `isEAC = settings.json plugins.anticheat == "easyanticheat"` (case-insensitive). It is forced false when launching offline (`offline = !_networkAvailable`).
4. If EAC is selected and a pending restart exists, show a "Restart Windows required" message and abort.
5. Exe selection:
   - If the client selector is visible, i.e. `GeneralsOnlineZH_TestEnvironment.exe` exists in the game dir (`:94-95`): when test is selected, `EAC_LaunchGeneralsOnline.exe` if EAC else `GeneralsOnlineZH_TestEnvironment.exe`; when live is selected, `GeneralsOnlineZH_60.exe`. **Note that live selected with EAC still runs `GeneralsOnlineZH_60.exe`, never the EAC launcher.**
   - Otherwise `EAC_LaunchGeneralsOnline.exe` if EAC, else `GeneralsOnlineZH_60.exe`.
6. `Process.Start`, `UseShellExecute=false`, `WorkingDirectory=<game dir>`, args as an argument list, no elevation.
7. Set running state, then wait for the session to end (`WaitForGameSessionToEndAsync`, `:1327-1350`): poll every 1s; it ends after **3 consecutive 1s polls** where the started process has exited AND no game-named process exists (handles the EAC hand-off).
8. After exit, re-evaluate state (section 4).

The 1s `_gameProcessTimer` also drives state while the page is loaded. If the game state persists > 10s with no change, it logs a warning once with the process list (`:206-216`).

## 4. Game content updater (`Services/LauncherUpdateService.cs`, 1159 lines)

### 4.1 Manifest (CDN)
- `GET <base>manifest.json`, trying the bases in order. Per base: **2 attempts, 400ms delay between** (`:63-100`).
- HttpClient (`:50-61`): timeout 10 minutes, `User-Agent: Mozilla/5.0 (Windows NT 10.0; Win64; x64) GeneralsOnlineLauncher/1.0`, `Accept: text/html,application/json;q=0.9,*/*;q=0.8`.
- JSON (`Models/UpdateManifest.cs:5-10`; deserialized **case-sensitively**, default options):
  ```
  { "version": string, "download_url": string(https), "size": int64, "release_notes": string|null, "sha256": string(64 hex) }
  ```
- Validation (`:102-114`): non-empty `version` and `download_url`; `size > 0`; `sha256` length 64; `download_url` absolute https with a non-empty filename.
- The chosen source's base URI is remembered as `_selectedContentSource` (`:78`) to prefer it for the package.

### 4.2 Server version gate (`:185-214`)
- After a manifest loads, `GET` each `VersionManifest` URL in order (no retry; errors are swallowed and the next URL is tried).
- The body is a JSON object; read the property `execrc_60` as UInt32 -> `_approvedExecutableCrc`.
- Fallback: if none is available, the CDN manifest plus the embedded identity are used.

### 4.3 Is an update required? (`:216-258`)
- If the approved CRC is known and **CRC-32 (IEEE, poly 0xEDB88320, init and xorout 0xFFFFFFFF; `:1092-1126`)** of `<game>\GeneralsOnlineZH_60.exe` differs or the file is missing: **required**.
- Otherwise compare release identity.
  - **Manifest identity** = regex group `version` from `download_url` against `download_url_pattern` (case-insensitive, 1s timeout), falling back to `manifest.version` (`:249-258`).
  - **Installed identity** for this check = trimmed contents of `<game>\.generalsonline-version`. If that file is unreadable, use the embedded identity.
  - The comparison is case-insensitive; a mismatch means an update is required.
- **Note the asymmetry:** `GetInstalledReleaseIdentity` (display and patch notes) prefers the **embedded** identity first, then the marker file (`:260-275`).
- **Embedded identity** (`:277-294`): read all bytes of `GeneralsOnlineZH_60.exe`, decode as Latin-1, and apply the `installed_pattern` regex (ignore-case, 2s timeout) -> `version` (e.g. `123456` or `123456_QFE2`). It must resolve inside the install dir.

### 4.4 Patch notes URL (`:116-183`)
- Version = the first `[0-9]{6}` in the identity, else the whole identity.
- Candidates in order: both `patch_notes_url_templates` (version URL-escaped), then `manifest.release_notes` if absolute https. Deduped, https only.
- Each is probed with `GET` (headers only), 4s timeout; return the first with a 2xx.
- If none respond, return the first valid candidate.
- Used for the installed-version button. The notes are manifest-based only if the installed identity equals the manifest identity (`LauncherPage.xaml.cs:518-552`).

### 4.5 Download, verify, stage, apply sequence

`PrepareGameUpdateAsync` (`:350-386`):
1. Staging dir `%LOCALAPPDATA%\GeneralsOnline\Updates\<sanitized identity>-<guid N>\`, with `package.zip` and `payload\`.
2. **Download** (`:670-755`). For each asset URI (preferred source first), 2 attempts with a 500ms delay:
   - Delete any existing file.
   - `GET` with headers-read.
   - If Content-Length is present it must equal `manifest.size`.
   - Stream 128 KiB chunks to a `CreateNew` file; abort if the bytes received exceed `size`; report progress `(received, size)`.
   - Then verify.
3. **Verify** (`:760-781`): file length == `size`, and the **SHA-256** of the whole file (uppercase hex compare, case-insensitive) == `manifest.sha256`.
4. **Safe extract** (`:783-823`):
   - Every entry is resolved relative to `payload\` and must stay inside it (`GetFullPath` plus a prefix check).
   - Directory entries are created; files use `CreateNew` (a duplicate entry fails).
5. **Helper preparation** (`PrepareUpdateHelper`, `:825-850`): copy the running exe to `<stage>\helper\<same name>`, plus `*.dll`, `*.deps.json`, `*.runtimeconfig.json` from the entry-assembly directory. In Rust this is simply "copy self". The tracked path requires the helper to be exactly `<stage>\helper\Launcher.exe` (`:587`), so the validation name and the binary name must agree. The Rust port names both `GenOnlineLauncher.exe` (the C# one is `Launcher.exe`; see PORT_STATUS).
6. Documents dir = `MyDocuments\Command and Conquer Generals Zero Hour Data`.

Interactive update (`DownloadAndStartUpdateAsync`, `:296-313`): after the prepare step, `Process.Start` of the helper with `UseShellExecute=true`, `Verb="runas"` (**UAC elevation**), `WorkingDirectory=helper dir` (`:388-409`). Args:
```
--apply-update --staging <stage> --target <gameDir> --documents <docsDir> --version <identity> --install-eac <True|False> --restart-executable <currentExe> --parent-pid <pid>
```
Then the UI calls `Application.Current.Shutdown()` (`LauncherPage.xaml.cs:838-841`).

Apply (`ApplyStagedUpdateCoreAsync`, `:485-574`), run by the **elevated helper**:
1. If not tracked, wait for the parent pid to exit (`:874-885`).
2. Enumerate `payload\**` files. Skip by `ShouldSkipArchivePath` (`:928-964`):
   - `ArchivePathMatches(candidate, configured)` is: normalize `\` to `/` and trim `/`; equal case-insensitive OR starts with `configured + "/"`.
   - Skip if it matches `ignore_archive_paths`.
   - For each conditional group whose archive paths match: if `install_eac` is true and the group is named `easyanticheat`, keep the file. Otherwise skip unless the `enabled_if_present` path exists (`Path.Exists`) under the configured root.
3. Destination (`ResolveDestinationPath`, `:887-926`): pick the **longest matching** `path_overrides.source`. The suffix is re-rooted at `destination_root` (`install` or `documents`) plus `destination`. With no override it goes to the install dir. Enforce containment (prefix check) and **reject any reparse point on the path**.
4. Build the inventory entry per file (section 11).
5. `ControlBarProService.CleanupManagedInstallation(target)`: remove launcher-managed CB Pro files (best-effort).
6. `ApplyDeleteRules`: for each `delete_before_update` entry, same containment and reparse checks. A recursive rule deletes the dir; otherwise reset attributes and delete the file.
7. `GameContentInventoryService.RemoveObsolete`: delete files that were in the **previous** inventory and are not in the new set (never deleting maps; section 11).
8. **Copy each file atomically** (`CopyFileAtomically`, `:1046-1062`): copy to `<dest>.generalsonline-<guid>.new`, clear the readonly attribute on the existing file, `File.Move(overwrite)`.
9. If `install_eac`: run `<payload>\EasyAntiCheat_EOS_Setup.exe install fc1cc0d936424212b645105f084d08b0` (`UseShellExecute=false`, already elevated; cwd = payload) and wait. Exit 3010 or 1641 means restart required. Interactive mode writes the pending-restart marker; tracked mode returns 3010 instead. Any other nonzero exit throws (`:966-997`).
10. `EnsureInitialAntiCheatSetting` (`:606-649`): in `<docs>\GeneralsOnlineData\settings.json`, if the file exists, `install_eac` is false and `plugins.anticheat` is non-empty, leave it. Otherwise set `plugins.anticheat = easyanticheat` if installing EAC, else `goanticheat`, and write atomically. A parse failure skips silently.
11. Save the inventory, then write the `.generalsonline-version` marker atomically (`version.Trim()`, via `.new` then move). **The marker is written last.**
12. Interactive mode: relaunch `--restart-executable` (`UseShellExecute=true`, cwd = its dir). Exit code 3010 if restart required, else 0.

**There is no rollback and no staging of the final tree.** Failures mid-copy leave a partial install. The marker is not updated until the end, so the next launch re-offers the update.

Error path in `App.OnStartup` (`App.xaml.cs:40-60`): a failed apply logs it, shows a message box "The update could not be completed", tries to restart the launcher, and exits 1.

### 4.6 Repair
The Repair button runs the same flow: fetch the manifest, `DownloadAndStartUpdateAsync(manifest)`. This is a full reinstall of the release, with `installEasyAntiCheat=false` (`OptionsPage.xaml.cs:2733-2790`). **It does not honor the EAC conditional group**: with `install_eac=false` the EAC files are only refreshed if `plugins/easyanticheat` already exists. The port also keeps them when `settings.json` chooses Easy Anti-Cheat, because Play then starts `EAC_LaunchGeneralsOnline.exe`.

### 4.7 EAC installer extraction (`:434-465`)
`DownloadEasyAntiCheatSetupAsync`: fetch the manifest, download and verify the **full package** into `%TEMP%\GeneralsOnline-EAC-<guid>`. Then extract the single zip entry matching `EasyAntiCheat_EOS_Setup.exe` (size 0 < n <= 64 MiB) and move it to `%LOCALAPPDATA%\GeneralsOnline\EasyAntiCheat\EasyAntiCheat_EOS_Setup.exe`. Delete the temp dir.

## 5. Launcher self-update (`Services/LauncherSelfUpdateService.cs`, `installer/shared/Bundle*.cs`)

- **Disabled by default.** `launcher_updates.enabled=false` and there are no pins; validation throws if `enabled` and no pins exist (`UpdaterSettings.cs:324-330`).
- Runs once at launch, fire-and-forget (`App.xaml.cs:94`):
  1. Skip if the game is running or the Options page is open (`LauncherSelfUpdateService.cs:51-52`).
  2. Read the manifest at `source_url`, 30s overall timeout.
  3. Compare against the assembly version; the manifest must be strictly greater, and `CanUpdateNow()` is re-checked after each await.
  4. Find the installed Burn bundle (below) and authenticate it.
  5. Show a Yes/No MessageBox "A launcher update is available. Close the launcher and open setup to review it?".
  6. `Process.Start(<bundleCachePath>, "--launcher-update")` with `UseShellExecute=false`, then `Shutdown()`.
- **The launcher does not download or apply launcher binaries.** The Burn BA owns that. Failures are logged as a warning only (`:33`).
- Bundle lookup (`:36-49`): `HKCU\Software\GeneralsOnline\Launcher\BundleId` (GUID) -> `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\{BundleId:B}` `BundleCachePath`. The path must be under `%LOCALAPPDATA%\Package Cache\` and end in `.exe`. Then `BundlePublisherTrust.Verify(path, pins)`.

`BundleUpdateManifest` (`installer/shared/BundleUpdateManifest.cs`):
```
{ "schemaVersion": 1, "bundleVersion": "a.b.c.d", "fileName": "*.exe", "url": "https://...", "size": long, "sha512": 128hex, "sha256"?: 64hex }
```
- JSON: case-insensitive, **unmapped members rejected**.
- Fetch: no auto-redirects; the body is capped at 65,536 bytes.
- `Validate` requires: https; same origin; no userinfo, fragment or query; `fileName` has no `/\:` and ends `.exe`; the last URL segment equals `fileName`; `0 < size <= 512 MiB`.
- **bundleVersion is parsed as a 4-part Version**; every component is <= 65535 (`:19-35`).
- `DownloadAsync` (BA-side, `:62-86`): 5 minute timeout, size check, **SHA-512** verification with a fixed-time compare.

`BundlePublisherTrust.Verify` (`installer/shared/BundlePublisherTrust.cs`):
- Reject reparse points.
- `WinVerifyTrust` with `WINTRUST_ACTION_GENERIC_VERIFY_V2` (`{00AAC56B-CD44-11D0-8CC2-00C04FC295EE}`), no UI, `RevocationChecks=1`, `UnionChoice=1` (file), `ProviderFlags=0x80`; close with `StateAction=2`.
- Then the signer certificate's **SHA-256 thumbprint must be in the pins** (case-insensitive).

## 6. Community patch and Control Bar Pro

### 6.1 Community Patch version detection (`Services/CommunityPatchVersionService.cs`)
- File: `<docs>\GeneralsOnlineGameData\500_900_CommunityPatch_CoreINI.big` (`:32-37`).
- Status enum (`Models/CommunityPatchVersionResult.cs:3-9`): Missing, Recognized, Unrecognized, VerificationUnavailable. `RequiresRepair` is true for Missing and Unrecognized. `RepairDescription` strings: "Community Data Patch is missing" / "Community Data Patch does not match any published release".
- Algorithm (`:52-122`):
  1. If the file is missing: Missing / "Missing".
  2. Stat (length + mtime UTC) cache; reuse the last result if unchanged.
  3. Hash = **SHA-256** (uppercase hex) of the file, opened with `FileShare.ReadWrite|Delete`. Stability check: stat before and after. Up to 3 attempts with a 250ms delay; otherwise throw "still being changed" (`:338-361`).
  4. Look up the hash in the config `hash_versions` merged with the local cache `community-patch-versions.json` (hash 64 hex, version non-empty).
  5. If unknown, resolve via GitHub (below). On a hit, add it to the cache and persist atomically.
  6. If still unresolved: `lookup.Completed` true gives Unrecognized ("Unrecognized", cached); `Completed` false gives VerificationUnavailable ("Could not verify", **not** cached, so retried).
- GitHub resolution (`:202-336`):
  - `GET https://api.github.com/repos/TheSuperHackers/GeneralsGamePatch2/releases?per_page=20`. Headers: `User-Agent: GeneralsOnlineLauncher/1.0`, `Accept: application/vnd.github+json, application/json`. Timeout 2 minutes. **No auth token.**
  - Response: array of `{tag_name, draft, assets:[{name, browser_download_url}]}`.
  - Skip drafts. For each release, take the asset named `500_900_CommunityPatch_CoreINI.zip` (case-insensitive).
  - Download the **whole asset into memory** (skip if Content-Length or length > 128 MiB), open it as a zip, find the entry whose `Name` equals `500_900_CommunityPatch_CoreINI.big`, and SHA-256 the entry stream.
  - A match returns `tag_name` as the version. Any asset failure marks the lookup incomplete and continues.
  - **Pagination**: follow the `Link` header `rel="next"` (https and same host only), with visited-page dedupe.
- Release page URL = template with `{version}` URI-escaped (https only).
- UI: label = `DisplayText` (the version string, or "Missing" / "Unrecognized" / "Could not verify"). Greyed to 55% opacity if `data_packs.use_community_data_patch` is false. A `FileSystemWatcher` on the patch file (name filter; watches the nearest existing ancestor, recursive if the dir does not exist yet) invalidates the cache. After a **650ms debounce** the indicator is recomputed (`LauncherPage.xaml.cs:967-1031`).
- If the patch issue state changes and the page is idle: show "Repair recommended", or re-run the update check when the issue clears (`:935-953`).

### 6.2 Control Bar Pro (`Services/ControlBarProService.cs`)
- Version "1.2". Download root `https://www.gentool.net/download/controlbarpro/1.2`. File: `ControlBarProZH_v1.2_<presetId>.zip` (`:31-33,97`).
- **There is no hash or signature verification of the zip.** This is a risk to flag.
- Client: HttpClient 2 minute timeout, `User-Agent: GeneralsOnlineLauncher/1.0`; `GetByteArrayAsync`.
- Presets (`Id`, `ResolutionSuffix`, `AssetSuffix`; `:39-46`):

| Id | ResolutionSuffix | AssetSuffix |
|---|---|---|
| 1280x720 | 720 | 1080 |
| 1600x900 | 900 | 1080 |
| 1920x1080 | 1080 | 1080 |
| 2560x1440 | 1440 | 2160 |
| 3840x2160 | 2160 | 2160 |

- `GetRecommendedPreset(w,h)` picks the minimum of `|pw-w| + 2|ph-h|` (`:64-68`).
- Expected package files (`:259-267`): `340_ControlBarProZH.big`, `340_ControlBarPro{Res}ZH.big`, `340_ControlBarProArt{Asset}ZH.big`, `340_ControlBarProData{Asset}ZH.big`, `339_ControlBarProHideIpZH.big.BAK`, `339_ControlBarProHideMailZH.big.BAK`.
- Extract: **flat zip layout is required** (entries must equal their filename, else "unexpected layout"). Every expected file must be present or the install fails.
- Known paths for detection/backup (`:269-292`) are the above plus the `.BAK` variants and `339_ControlBarProHideIpZH.big` / `HideMailZH.big`, for all presets.
- State (`Inspect`, `:48-62`):
  - `IsInstalled` = common file `340_ControlBarProZH.big` AND some `340_ControlBarPro{Res}ZH.big` exist.
  - `IsPartial` = any known path exists and not (common and a preset).
  - `PresetId` = the first preset whose res file exists.
  - `IsManagedByLauncher` = the management state file exists and its `InstallDirectory` equals the game dir.
- Install requires `W3DZH.big` and refuses to overwrite an unmanaged existing install ("will not overwrite files it does not manage").
- **Install with rollback** (`:70-161`):
  - Download to `%TEMP%\generalsonline-controlbarpro-<guid>`.
  - Move every existing known file to `backup\` (clearing attributes).
  - Copy the new files into the game dir.
  - Write `control-bar-pro.json` `{InstallDirectory, Files[]}` atomically.
  - On any failure: delete the newly installed files, restore the backups in reverse order, then rethrow.
  - Always delete the temp dir.
- `RemoveManaged` deletes only the files listed in the state file (containment-checked), then deletes the state file. `CleanupManagedInstallation` wraps it best-effort. It is called before every game update and by uninstall cleanup.
- The Options UI stages changes. Install or remove happens on "Apply all" (`OptionsPage.xaml.cs:1111-1161`). It is blocked if the game is running. The preset is chosen from the selected resolution; **a changed resolution auto-reinstalls the preset if launcher-managed and installed** (`:1129-1133`).

## 7. EAC / anti-cheat

`Services/EasyAntiCheatService.cs`, `AntiCheatProviderSelectionService.cs`, `PendingSystemRestartService.cs`.

- Product id `fc1cc0d936424212b645105f084d08b0` (must parse as a 32-hex GUID "N" format; `EasyAntiCheatService.cs:30`).
- Installer lookup order (`:18-24`): `%ProgramFiles(x86)%\EasyAntiCheat_EOS\EasyAntiCheat_EOS.exe` -> `<game>\EasyAntiCheat_EOS_Setup.exe` -> `<game>\EasyAntiCheat\EasyAntiCheat_EOS_Setup.exe` -> cached installer (`%LOCALAPPDATA%\GeneralsOnline\EasyAntiCheat\...`). Note the first candidate is the EAC service exe, and all four are invoked with the same args.
- Operations: `<setup> install <productId>`, `<setup> uninstall <productId>`, `<setup> verify-installation <productId>`.
  - install and uninstall: `UseShellExecute=true`, `Verb=runas` (**UAC**), hidden window.
  - verify: `UseShellExecute=false`, `CreateNoWindow`, **no elevation**.
  - Working dir = the setup's directory.
- Inspect (`:49-77`): if a pending restart exists, return "restart required". If no setup is found, return "Not installed. Setup will be downloaded when needed." Otherwise run verify with a **10s timeout** (kill on timeout). Exit 0 means installed.
- Change (`:79-119`), serialized by a semaphore:
  - Refuse if the game is running (checked twice).
  - If no setup is found: for an uninstall, return not installed; for an install, download it (section 4.7).
  - Run it and wait **without cancellation**.
  - Exit 3010 or 1641: write the pending-restart marker.
  - Other nonzero: throw.
  - Then `InspectAsync` must match the requested state or it throws.
  - Win32 error 1223 (UAC cancelled) is handled in the UI (`OptionsPage.xaml.cs:1214-1215`).
- **Provider selection** (`AntiCheatProviderSelectionService.cs`): a provider is "available" if `<game>\plugins\<provider>\` has at least one `*.json` AND one `*.dll`. `Resolve` uses the configured provider if available, else the preferred. Preferred order: easyanticheat, then goanticheat, else goanticheat. Applied on first page load and Options load.
- The plugin display name comes from the first `*.json` (sorted by filename) in the plugin dir: key `plugin_name`, else the folder name (`LauncherPage.xaml.cs:1033-1067`). The Options page also lists all plugin dirs that contain a `*.json` and renders each JSON file's key/values (skipping `plugin_name`) as read-only rows (`OptionsPage.xaml.cs:119-213,1466-1690`).
- Pending-restart state (`PendingSystemRestartService.cs`): JSON `{Component, BootStartedUtc}`. `BootStartedUtc = UtcNow - TickCount64`. The marker is **cleared** when the current boot start > saved + 1s. Writes go via `.tmp` then move. `TryGetPending` clears on any parse error. At startup, if a marker is pending, a message box "Restart Windows to finish {component} setup. EAC-protected play is unavailable until then." appears (`App.xaml.cs:86-93`).

## 8. Network and stats API (`Services/GameApiConnectionService.cs`)

- `GET` on a stats URL (no query, no body, no custom headers apart from the UA). Response JSON `{ "players": int, "lobbies": int }` (`:12-14`).
- Client: `SocketsHttpHandler{UseProxy=false, ConnectTimeout=4s, custom ConnectCallback}`. HttpClient timeout infinite; `User-Agent: GeneralsOnlineLauncher/1.0`. Per-request timeout **4s** (`:131-143`).
- **Happy Eyeballs connect** (`:226-277`): DNS-resolve all addresses (A and AAAA), race a TCP connect to all, keep the first success, `NoDelay=true`.
- **Protocol/endpoint probe** (`GetStatsAsync`, `:48-116`). Order: for each endpoint in config order (https only, deduped); for each protocol in order **HTTP/3 (setting 4), HTTP/2 (3), HTTP/1.1 (2), HTTP/1.0 (1)**, with `VersionPolicy=RequestVersionExact`.
  - A 750ms delay precedes every endpoint after the first.
  - The first success is cached (`_cachedConnection`). Later calls try the cached connection first; if it fails, the cache is cleared and a full probe runs. `forceProbe` skips the cache (used by diagnostics).
  - Total failure throws "No Generals Online service endpoint accepted a supported HTTP version".
  - Built-in fallback endpoints equal the config ones if the config is invalid (`:161-185`).
- **Side effect** (`PersistNetworkSelection`, `:187-208`): on a successful probe, write `settings.json network.http_version = <1..4>` and `network.use_alternative_endpoint = (endpointIndex>0)` if they differ. Errors are swallowed. `ApplyCachedSelection` is also applied on Options "Apply all" saves.
- Result also exposes `LatencyMs` and `ProtocolLabel` = `HTTP/<ver 2-part> · primary|alternate`.
- Rust implication: HTTP/3 needs `h3`/`quinn` (or the reqwest unstable `http3` feature). Exact-version negotiation with fallback must be reproduced because the game consumes the persisted number.

## 9. Map cache repair and installation integrity

### 9.1 `MapCacheRepairService` (`Services/MapCacheRepairService.cs`)
- File: `<docs>\Maps\MapCache.ini` (`:10,39-45`).
- Run at: app startup before the window is shown (`App.xaml.cs:84`), and before every game launch. It is skipped if the game is running; the whole thing runs under a process-wide lock; it is best-effort and logs only.
- It requires the game data directory (the parent of `Maps\`) to exist (`:57-60`).
- **Inspect** (`:92-140`):
  - Missing file: NeedsRepair=true.
  - Read bytes; any byte `0` or `>127` makes it malformed. Decode as ASCII; split on `\r\n`, `\r` or `\n`.
  - `Analyze` (`:142-190`) rules, with `inBlock` tracking:
    - A line starting with `MapCache ` (case-insensitive) opens a block. It is malformed if already in a block or the name after the prefix is empty. It resets `hasCameraPosition`.
    - A trimmed `END` ends the block; malformed if not in a block. It counts a missing camera position if none was seen.
    - A line inside a block whose trimmed start is `InitialCameraPosition` counts only if it matches this regex (`:273-276`): `^\s*InitialCameraPosition\s*=\s*X:<float>\s+Y:<float>\s+Z:<float>\s*$` (ignore-case), where float = `[+-]?(\d+(\.\d*)?|\.\d+)([eE][+-]?\d+)?`.
    - Outside a block, any non-blank line not starting with `;` is malformed. An unterminated block is malformed.
  - NeedsRepair = malformed OR missing camera positions > 0.
- **Repair** (`:49-90,192-247`):
  - Missing or malformed: replace the file with a stub (CRLF): `; This INI file is auto-generated - do not modify` and `; Missing map metadata will be rebuilt when the game starts`.
  - Missing positions only (`AddMissingCameraPositions`): insert `  InitialCameraPosition = X:0.00 Y:0.00 Z:0.00` (two leading spaces) in each block. The insertion point is before the first `Player_[1-8]_Start =` line (regex `^\s*Player_[1-8]_Start\s*=`) or before `END`, whichever comes first. A malformed `InitialCameraPosition` line is **replaced** by the default. Output is joined with `\r\n` and ends with `\r\n`.
  - Write: ASCII, to `<path>.<guid>.new`. First time only, back up the original to `<path>.launcher-backup` (never overwriting an existing backup). Clear the readonly attribute, then `File.Move(overwrite)`.
- Messages: "{Game} MapCache.ini is healthy" / "...is missing" / "...is malformed" / "...has N incomplete map entr(y|ies)" / "...cannot be read: {err}".

### 9.2 Integrity (`Services/InstallationIntegrityService.cs:8-21`, `Models/InstallationIntegrityResult.cs`)
- `Inspect(gameDir)` = `{ MissingManagedMapFiles, ZeroHourMapCache }`, plus an externally supplied `CommunityPatchIssue`.
- `RequiresRepair` = missing maps > 0 OR a community-patch issue.
- `Summary` = ". "-joined list: "N managed map file(s) is/are missing" and the patch issue text.
- Missing maps = inventory entries with `root=documents` and path under `Maps/` whose file does not exist (`GameContentInventoryService.cs:50-73`).
- **The map cache alone does not trigger "Repair recommended"**, since it is auto-repaired (`RequiresRepair` ignores `ZeroHourMapCache`).

## 10. Options.ini and the Options page

### 10.1 File I/O (`OptionsPage.xaml.cs:2105-2172`)
- **Read**: `File.ReadLines`; for each line, `idx = IndexOf('=')`; require `idx > 0`. Key = trimmed left part; value = trimmed right part. Case-insensitive dictionary; the last occurrence wins. No section handling.
- **Write** (`WriteIniValues`): read all lines. For each `key=...` line whose trimmed key is in the new set (case-insensitive), **replace the line with `"{key} = {value}"`** (original key spelling preserved). Append any keys not found as `"{key} = {value}"`. All other lines are untouched. Join with `Environment.NewLine` and a trailing newline. Atomic via `.tmp` then move. Non-ASCII behavior: `File.WriteAllText` default UTF-8 **without BOM**.
- Booleans: read accepts `yes` or `true` (case-insensitive), else false; **write `yes`/`no`**. Ints: invariant culture, clamped on read. Doubles: `0.###` invariant.
- `Resolution` is `"W H"` (space-separated). It is read by both the Options page and the launcher page (`LauncherPage.xaml.cs:1135-1167`). On startup, Options.ini **overrides** launcher.json for the resolution (and the last `Resolution` line wins).

### 10.2 Settings table
The UI default is what the control resets to (`IsSettingAtDefault` / `ResetSetting_Click`). The read default applies when the key is missing. Ranges are clamped on read AND write (`OptionsPage.xaml.cs:1807-1904,2038-2103`).

| Options.ini key | Type | Read default | Range / values | UI control |
|---|---|---|---|---|
| Resolution | "W H" | launcher.json or native | W,H > 0 | cmbResolution |
| ScrollFactor | int | 50 | 1..int.Max | txtCameraMovementSpeed (slider 25..1000) |
| GameWindowTransitionSpeedMultiplier | double | 2.5 | 1..1000 | txtTransitionSpeed |
| ScreenEdgeScrollEnabledInFullscreenApp | yes/no | true | | chkEdgeScrollingFullscreen |
| ScreenEdgeScrollEnabledInWindowedApp | yes/no | false | | chkEdgeScrollingWindowed |
| CursorCaptureEnabledInFullscreenGame | yes/no | true | | chkCursorLockFullscreen |
| CursorCaptureEnabledInWindowedGame | yes/no | true | | chkCursorLockWindowed |
| Retaliation | yes/no | true | | chkRetaliation |
| UseDoubleClickAttackMove | yes/no | false | | chkDoubleClickAttackMove |
| UseAlternateMouse | yes/no | false | | chkAlternateMouse |
| UseRightMouseScrollWithAlternateMouse | yes/no | true | | chkRightMouseScroll |
| ArchiveReplays | yes/no | false | | chkArchiveReplays |
| AntiAliasing | int | 0 | 0..8, normalized: >=8 gives 8, >=4 gives 4, >=2 gives 2, else 0; tags 0,2,4,8 | cmbAntiAliasing |
| StaticGameLOD | string | "Custom" | Low, Medium, High, VeryHigh, Custom; "Recommended" becomes Custom; unknown becomes Medium | cmbDetailProfile |
| TextureReduction | int | 0 | 0..2 (0 High, 1 Medium, 2 Low) | cmbTextureResolution |
| MaxParticleCount | int | 1500 | 100..int.Max (slider 100..5000) | txtMaxParticleCount |
| UseShadowVolumes | yes/no | false | | chkShadowVolumes |
| UseShadowDecals | yes/no | true | | chkShadowDecals |
| UseCloudMap | yes/no | true | | chkCloudShadows |
| UseLightMap | yes/no | true | | chkGroundLighting |
| ShowSoftWaterEdge | yes/no | true | | chkSoftWaterEdges |
| BuildingOcclusion | yes/no | true | | chkBuildingOcclusion |
| ShowTrees | yes/no | true | | chkShowTrees |
| ExtraAnimations | yes/no | true | | chkExtraAnimations |
| DynamicLOD | yes/no | true | | chkDynamicLod |
| HeatEffects | yes/no | false | | chkHeatEffects |
| MusicVolume | int | 55 | 0..100 | txtMusicVolume |
| SFXVolume | int | 72 | 0..100 | derived (see below) |
| SFX3DVolume | int | 80 | 0..100 | txtSfxVolume |
| VoiceVolume | int | 70 | 0..100 | txtVoiceVolume |
| MoneyTransactionVolume | int | 0 | 0..100 | txtTransactionVolume |
| Gamma | int | 50 | 0..100 | txtGamma |
| ResolutionFontAdjustment | int | -100 | -100..300 | txtResolutionFontAdjustment |
| JpegQuality | int | 80 | 50..95 | txtJpegQuality |
| NetworkLatencyFontSize | int | 8 | 0..64 | txtNetworkLatencyFontSize |
| RenderFpsFontSize | int | 8 | 0..64 | txtRenderFpsFontSize |
| SystemTimeFontSize | int | 8 | 0..64 | txtSystemTimeFontSize |
| GameTimeFontSize | int | 8 | 0..64 | txtGameTimeFontSize |
| PlayerInfoListFontSize | int | 8 | 0..64 | txtPlayerInfoFontSize |
| PlayerObserverEnabled | yes/no | true | | chkPlayerObserver |
| ShowMoneyPerMinute | yes/no | false | | chkShowMoneyPerMinute |
| ObserverStatsFontSize | int | 7 | 0..15 | txtObserverStatsFontSize |
| ObserverNotificationFontSize | int | 10 | 0..15 | txtObserverNotificationFontSize |
| ObserverNotificationSpecialPowerUsage | yes/no | true | | chkObserverPowerUsage |
| ObserverNotificationSpecialPowerPurchase | yes/no | true | | chkObserverPowerPurchase |
| ObserverNotificationMilestone | yes/no | true | | chkObserverMilestones |

Value-derivation quirks that must be preserved bit-for-bit:
- **Camera movement UI value**: `effective = clamp(round(clamp(camera.move_speed_ratio, 0.05, 25) * ScrollFactor), 1, int.Max)`. The default `ScrollFactor` is 50 (`:1825-1829`). **On save**, `ScrollFactor = clamp(txt, 1..int.Max)` (default 50) and `settings.json camera.move_speed_ratio` is forced to `1` (`:1912`).
- **Sound effects**: UI SFX = `max(SFXVolume (default 72), SFX3DVolume (default 80))`. Save: `SFX3DVolume = v`, `SFXVolume = round(v * 0.9, AwayFromZero)` (`:2044-2047,2083-2084`). The save default for the UI field is 80.
- **Graphics presets** (`:62-83`), fields in order TextureReduction, ParticleCount, ShadowVolumes, ShadowDecals, CloudMap(UseCloudMap), LightMap, SoftWater, BuildingOcclusion, Trees, ExtraAnimations, DynamicLod, HeatEffects:
  - Low: "1", 500, F, F, F, F, F, T, F, F, T, T
  - Medium: "0", 1500, F, T, T, T, T, T, T, T, T, T
  - High: "0", 3000, T, T, T, T, T, T, T, T, T, T
  - VeryHigh: "0", 5000, T, T, T, T, T, T, T, T, T, T
  - On load, if `StaticGameLOD` is a named preset, the preset overwrites the individual option values (`:1871-1873`). Editing any individual graphic option flips the profile to "Custom" (`:702-720`). Selecting a preset populates the controls.
- **Fields stored in settings.json** (not Options.ini): `camera.max_height_only_when_lobby_host` (UI "Max camera height", int, default 310), `camera.min_height` (default 100), `chat.duration_seconds_until_fade_out` (default 30), `render.limit_framerate` (default true), `render.fps_limit` (default 60), the 8 social notification bools, `data_packs.use_community_data_patch` (default true), `plugins.anticheat`. On save only those fields are merged into the existing file; other fields are preserved (`:1946-1990`).
- Save pipeline "Apply all" (`:425-452,1906-1944`): apply pending Control Bar Pro change, `RestoreRequiredDefaults`, write the settings.json fields, write launcher.json (windowed and resolution), `PersistGameSettingsFile` (+ cached network selection), then `SaveIniSettings`. Note: **launcher.json `prefer_experiemental_client` is saved separately by the launcher page on the radio toggle**, not by Options.
- Required-textbox empty fallbacks (`:739-763`): MaxCameraHeight 310, MinCameraHeight 100, CameraMovementSpeed 50, TransitionSpeed 2.5, MaxParticleCount 1500, FPSLimit 60, Gamma 50, ResolutionFontAdjustment -100, JpegQuality 80, the four HUD font sizes 8 (including PlayerInfo), MusicVolume 55, SfxVolume 80, VoiceVolume 70, TransactionVolume 0, ChatDuration 30, ObserverStatsFontSize 7, ObserverNotificationFontSize 10.
- Window UI behaviors to keep: "unapplied changes" tracking per page (Gameplay / Display / Audio / Social / Content & plugins); Reset to defaults staging with undo until Apply; confirm-discard on navigate-away or window close (`MainWindow.xaml.cs:60-70,121-131`); Esc returns from Options; Windows-specific `Replays` folder open (`...\Replays`, created if missing).

### 10.3 Resolution enumeration (`Services/DisplayResolutionService.cs`)
- `EnumDisplaySettingsA(NULL, ENUM_CURRENT_SETTINGS=-1)` gives the native resolution (fallback 1920x1080).
- Supported list: iterate `EnumDisplaySettings(NULL, i++)` for the primary display, collect distinct `(width, height)` from `dmPelsWidth`/`dmPelsHeight` (DEVMODE offsets 108/112, size field at 36, struct 220 bytes).
- Filter `w >= 640 && h >= 480`; sort by width desc then height desc.
- If the saved resolution is missing, it is added and re-sorted (`OptionsPage.xaml.cs:85-117`). The selection defaults to native if no saved value.

## 11. Inventory, ownership and cleanup

### 11.1 `.generalsonline-files.json` (`Services/GameContentInventoryService.cs`, `Models/GameContentInventory.cs`)
- Location: `<game dir>\.generalsonline-files.json`.
- Format: `{"files":[{"root":"install"|"documents","path":"a/b/c"}]}`, indented. Paths are `/`-normalized and trimmed of `/`.
- Written atomically (`.<guid>.new`). Entries are deduped by `root:path` (case-insensitive) and sorted by root then path (case-insensitive).
- `CreateEntry`: if the destination is under the documents dir the root is `documents`, else if under the install dir `install`, else throw. **The documents check wins.**
- `RemoveObsolete(previous, install, docs, current)`: delete previous entries missing from the current set. **Maps are protected from removal** (`preserveMapsDirectory`: the `Maps` directory itself and the content of `documents/Maps` is never deleted as an empty parent; and note `FindMissingManagedMapFiles` relies on map files being in the inventory). Safe-path rules: relative, no `..`, and not through a reparse point. Empty parent directories are pruned up to (not including) the root, and also stop at `<docs>\Maps` if preserving.
- `RemoveTrackedFilesForUninstall`: delete everything tracked except `documents/Maps/**`, best-effort.
- Safe relative path check: non-blank, not ".", not rooted, no `..` segment (`:247-252`).

### 11.2 Cleanup (`Services/InstallationCleanupService.cs`) — currently unused
- `Run()`: CB Pro cleanup; delete tracked files; delete `uninstall_cleanup.install_files` in the game dir; recursively delete `uninstall_cleanup.documents_directories` under docs (skipping reparse points); delete `%LOCALAPPDATA%\GeneralsOnline` (exact path check); delete `HKCU\Software\GeneralsOnline`. All best-effort.
- **It is not invoked anywhere in the launcher.** `installer\GeneralsOnline.Installer.Tests\LauncherUninstallOwnershipTests.cs:8-21` asserts `App.xaml.cs` must not call it, must not use Velopack, and the class must still exist. Port it as an explicit opt-in action, if at all.
- Path-safety primitives repeated in many places and worth a shared helper in Rust: `EnsurePathIsInside` (case-insensitive prefix with trailing separator), `EnsureNoReparsePoints` (walk each segment, check `FILE_ATTRIBUTE_REPARSE_POINT`).

## 12. Initial-setup handoff (Burn installer to launcher worker)

### 12.1 Roles
The Burn bootstrapper (`installer\GeneralsOnline.Bootstrapper`, **unelevated**) is the **pipe server**. The installed `%LOCALAPPDATA%\Programs\GeneralsOnline\Launcher\Launcher.exe` is the **pipe client / worker**.

Bootstrapper side (`installer\GeneralsOnline.Bootstrapper\InitialGameSetupClient.cs`):
1. Validate the game directory and require the worker file exists. Require `FileVersionInfo` >= **1.0.13.0** (`:19,35-39`).
2. Pipe name = `GeneralsOnline.Setup.` + `Guid.NewGuid().ToString("N")` (`:41`). `NamedPipeServerStream(maxInstances=1, Byte mode, Asynchronous | CurrentUserOnly)`.
3. Start `Launcher.exe --initial-game-setup --pipe <name> --parent-pid <bootstrapper pid>`. `UseShellExecute=false`, `CreateNoWindow`, cwd = the launcher dir (`:44-54`).
4. Wait for connect (30s). **Verify client pid** via `GetNamedPipeClientProcessId` == the spawned process id.
5. Read `Hello` (30s); validate its `WorkerVersion` >= 1.0.13 and the capability `initial-game-setup-v1`.
6. Send `Request {RequestId (Guid), GameDirectory (absolute path), InstallEasyAntiCheat}` (30s).
7. Loop reading messages, up to 100000. `Progress` frames must carry the same request id. A 5 minute timeout applies per message, but **infinite while the last phase was `applying`** (UAC and elevated helper). `Result` ends the loop.
8. Wait up to 30s for the worker to exit. If it does not, wait indefinitely (no kill) and treat the outcome as a failure.
9. `EvaluateResult`: Success plus exit 0 is OK. RestartRequired plus exit **3010** is OK with "restart manually". Failed gives exit 1223 or 1603. Any status/exit mismatch is a failure.
10. On an IO error: dispose the pipe, **wait for the process to exit, never kill it**, and report possible partial changes.

### 12.2 Wire protocol (`installer/shared/InitialGameSetupProtocol.cs`)
- Framing: **4-byte little-endian int32 length** then UTF-8 JSON. `0 < len <= 32768`.
- JSON options: unmapped members **disallowed**, `MaxDepth=8`, enums as **strings** (integers rejected), duplicate property names rejected recursively, required fields enforced (`JsonRequired` on the records).
- Message envelope `{ "Kind": "Hello|Request|Progress|Result", "Hello"?, "Request"?, "Progress"?, "Result"? }`. **Exactly one payload** must be present and it must match the Kind. PascalCase property names (default .NET serialization of records; no naming policy set).
  - `Hello {ProtocolVersion:int (must be 1), WorkerVersion: string parseable as System.Version, Capabilities: string[1..8] (must contain "initial-game-setup-v1"; each <= 80 chars, no control chars)}`
  - `Request {RequestId: Guid (non-empty), GameDirectory: string<=4096, local absolute dir per IsLocalAbsoluteDirectory, InstallEasyAntiCheat: bool}`
  - `Progress {RequestId, Phase: string<=80 non-blank, Percent: int?(0..100), Detail: string<=2048 (may be empty)}`
  - `Result {RequestId, Status: "Success|Failed|RestartRequired", ReleaseIdentity: string?(<=100), Error: string?(<=2048)}`. Invariant: Failed requires non-blank Error; otherwise ReleaseIdentity is non-blank and Error is null.
  - All text: no control characters.
- Pipe name format: `GeneralsOnline.Setup.` + 32-hex GUID non-empty (`ValidatePipeName`).
- Server and client PID checks use kernel32 `GetNamedPipeClientProcessId` / `GetNamedPipeServerProcessId`.

### 12.3 Worker (`Services/InitialGameSetupWorker.cs`)
Invoked from `Main` **before** any UI starts (`App.xaml.cs:25-29`); `ExitCode` is set from `RunAsync`.
- Argument forms (`:15-19`): `--initial-game-setup --pipe <name> --parent-pid <n>` (exactly 5 args) and `--apply-initial-game-setup ...` (the elevated helper, 11 args).
- The non-elevated worker must NOT be elevated/SYSTEM (`:32-33`). The elevated apply must be elevated (`:29`).
- The worker connects with `CurrentUserOnly`, verifies the server pid == `--parent-pid`, and writes `Hello` with `Version=1`, `WorkerVersion=<assembly version>`, `Capabilities=["initial-game-setup-v1"]`. It reads the `Request` and handles it (`CompleteRequestAsync`, `:64-124`):
  1. `ValidateGameDirectory`; refuse if the game is running.
  2. Resolve the user's Documents **before UAC**, so the elevated apply cannot pick the admin's profile.
  3. Progress phases (`Phase`, `Percent`, `Detail`), deduped on phase and percent:
     - `checking` / null / "Checking the current Generals Online release"
     - `downloading` / 0..100 / "Downloading Generals Online <release>" then "<x.x> of <y.y> MB"
     - `applying` / null / "Installing verified game files; administrator approval may be required"
     - `verifying` / null / "Verifying installed game files and selected components"
  4. `new LauncherUpdateService(gameDirectory)`, get the manifest, **`InstallInitialGameAsync`** (below).
  5. If `restartRequired`: write the pending-restart marker for "Easy Anti-Cheat".
  6. If `InstallEasyAntiCheat`: verify files `EAC_LaunchGeneralsOnline.exe`, `EOSSDK-Win32-Shipping.dll`, `xaudio2_9redist.dll`, `plugins/easyanticheat/easyanticheat.dll`, `plugins/easyanticheat/easyanticheat.json`; if no restart is pending, run `verify-installation` and require installed (unless restart now required).
  7. `ValidateGameDirectory` again; `PersistIfValid(gameDir, "W3DZH.big")` (writes **HKCU\Software\GeneralsOnline\InstallPath**); send `Result` (Success or RestartRequired + release identity). Exit code **3010** if restart, else **0**.
  - Failures: send `Result {Failed, Error: sanitized (control chars to space, truncated to 2048)}`, exit **1603**. A `Win32Exception` with NativeErrorCode 1223 produces "Administrator approval was cancelled..." Handshake or setup crashes return **1603** (`:57-61`).
- `InstallInitialGameAsync` (`LauncherUpdateService.cs:315-348`):
  - `PrepareGameUpdateAsync`.
  - Verify the payload has a non-empty `GeneralsOnlineZH_60.exe`.
  - Refuse if the game is running.
  - Call `applying()`.
  - Start the **elevated helper** (`runas`) with `--apply-initial-game-setup --staging <s> --target <t> --documents <d> --version <v> --install-eac <bool>` (11 total args) and wait for it with no cancellation.
  - Helper exit 0 / 3010 (restart) / other (fail).
  - `VerifyInitialGameFiles` (`:414-432`): for each payload file not skipped, the destination must exist with equal size and **SHA-256 match**; the inventory must be loadable.
  - Require `IsGameClientInstalled` and `!IsUpdateRequired(manifest)`.
  - Always delete staging.
- Tracked-apply hardening (`ValidateTrackedSetupPaths`, `:576-604`): staging must be a local absolute dir, `documents` must be fully qualified with a leaf named exactly `Command and Conquer Generals Zero Hour Data` and differ from the target, the running exe path must equal `<stage>\helper\Launcher.exe`, and no reparse points on the exe, helper, payload, any ancestor of the stage dir, or any payload entry. The tracked option set must be exactly `--staging --target --documents --version --install-eac`. Version <= 100 chars and no control chars; `--install-eac` must parse as a bool.
- Ownership: game-prep ownership moved from the old in-launcher first-run wizard to the Burn BA. Tests assert the worker never reads installer files (`installer\GeneralsOnline.Installer.Tests\InitialGameSetupOwnershipTests.cs:31`). The launcher no longer has a first-time wizard.

## 13. Main launcher page state machine (`Pages/LauncherPage.xaml.cs`)

### 13.1 Flags and state
`_isGameRunning`, `_networkAvailable`, `_updateInProgress`, `_gameUpdateCheckInProgress`, `_statsRefreshInProgress`, `_availableUpdate`, `_repairRecommendation`, `_primaryActionIsPlay`, `_communityPatchRepairIssue`.

### 13.2 Initial XAML state
- Title "Checking for updates", description "Comparing your installation with the latest release" (`LauncherPage.xaml:258-260`).
- Primary button disabled.
- `InitialLoadingOverlay` visible; `NetworkCheckingPanel` ("CHECKING NETWORK" spinner) visible.

### 13.3 Load (`:83-141`)
First load:
- Load the logo; show the client selector if `GeneralsOnlineZH_TestEnvironment.exe` exists.
- Create `GeneralsOnlineData`.
- Load launcher.json, then Options.ini resolution, then args overrides.
- Default anti-cheat to an available plugin.
- Persist the install path to the registry.

Every load:
- Refresh the game-running state.
- Start the 1s game timer.
- `UpdateRefreshTimer`.
- Refresh the installed-version label.
- Update the anti-cheat indicator.
- Set up the community patch watcher and indicator.
- If not running, start the stats load.

Then branch:
- Game running: `ShowGameRunningState`.
- No `W3DZH.big`: `ShowLocateGameState`.
- First load: `CheckForUpdatesAsync`.
- Else (navigation back): `RefreshLocalActionStateAfterNavigation`. This keeps the offered update, else repair-recommended, else Play "Generals Online is ready".

### 13.4 UI states

| State | Title / action | Trigger |
|---|---|---|
| Initial loading | "Checking for updates"; overlay and CHECKING NETWORK | page load until the first stats result |
| Locate game | "Locate Zero Hour"; button "LOCATE GAME" | no `W3DZH.big` |
| Update available | "Update available"; "Version X is ready to install"; button "UPDATE" with detail "VERSION X · N MB"; dropdown "PLAY WITHOUT UPDATING" | `IsUpdateRequired` |
| Repair recommended | "Repair recommended"; summary; button "REPAIR" ("INSTALLATION NEEDS ATTENTION"); dropdown "PLAY WITHOUT REPAIRING" | `RequiresRepair`; the REPAIR click navigates to Options with `startRepair` |
| Updating | "Downloading update"; progress bar; "DOWNLOADING" with "x of y MB" | `InstallAvailableUpdateAsync` |
| Ready | "Launch game"; button "PLAY" ("Generals Online is up to date") | up to date, no repair |
| Ready, update service down | "PLAY" with "The update service is unavailable; you can still launch the game" | manifest fetch failed and no repair |
| Ready, offline | button "PLAY OFFLINE", style `GameButtonStyle`, text "Online services are unavailable; single-player remains available" | `!_networkAvailable` in a play state |
| Game running | "Game running" / "Close Generals Online to use Play and Options"; "RUNNING" disabled; GameRunningPanel "GAME IS RUNNING / CLOSE THE GAME TO USE THE LAUNCHER"; Options and EAC panel disabled; stats and refresh timer stopped | any game process detected |
| Server unavailable | stats panel hidden; NetworkUnavailablePanel: "SERVER UNAVAILABLE / RETRYING AUTOMATICALLY"; no manual retry button | stats failure |

### 13.5 Transitions
- **Checking network to Online**: a stats success calls `SetNetworkAvailability(true)`, shows the player/lobby counters (animated digit roll, 280ms cubic ease out, 22ms stagger; formatted `N0`), and hides the overlay.
- **Checking network to Server unavailable**: any stats exception calls `SetNetworkAvailability(false)`. The overlay is hidden in `finally` (`:861-882`).
- **Retry**: a 10s `DispatcherTimer` (`:66-70,156-170`) re-runs the stats load. It runs only when the main window is visible and the game is not running. Stats refresh is guarded by `_statsRefreshInProgress`. No backoff.
- **Update check** (`CheckForUpdatesAsync`, `:444-516`): skipped if a check or update is in progress or the game is running. If the game dir is missing it shows Locate. Otherwise it gets the manifest (section 4.1), then:
  - If the game started meanwhile: running state.
  - If `IsUpdateRequired`: Update available.
  - Else if integrity needs repair: Repair recommended (`TryShowRepairRecommendedState`).
  - Else Ready.
  - On any exception: if the game is running, show running; else Repair if needed, else Ready with the unavailable message.
  - In `finally`: `UpdatePlayButtonAvailability`.
  - Then load the installed-version patch notes link (cached by identity).
- **Primary button** (`:561-592`): ignored if updating or running. If the game is missing: Locate dialog then re-check. If `_repairRecommendation` is set: navigate to Options (repair + start). If an update is available: `InstallAvailableUpdateAsync`. Else `LaunchGameAsync(offline: !_networkAvailable)`.
- **Update click**: set `_updateInProgress`, disable Options, show progress, call `DownloadAndStartUpdateAsync` (UAC prompt via the helper). On success: bar to 100, "RESTARTING TO INSTALL", **launcher process exits** and the elevated helper relaunches it. On failure: restore Update available with "DOWNLOAD FAILED · TRY AGAIN" and an error dialog.
- **Game process poll**: the 1s timer calls `RefreshGameRunningState`. When running becomes false (game exit): hide the running panel, show CHECKING NETWORK, disable play/update, restart the refresh timer, and run `RefreshAfterGameExitAsync` (refresh the version indicator, EAC indicator and community patch indicator, then stats and update check concurrently).
- **Community patch events** (section 6.1) can flip into/out of Repair recommended while idle.
- `Unloaded` stops the process timer, watcher and refresh. `IsVisibleChanged` re-evaluates the refresh timer.

### 13.6 Window and navigation
Fixed-size 980x540 design scaled to the work area (`MainWindow.xaml.cs:25-46`): `resolutionScale = min(waW/1366, waH/728)`, `preferred = clamp(resolutionScale*1.08, 0.72, 1.08)`, `fit = min((waW-24)/980, (waH-24)/540)`, scale = min(preferred, fit), size = round(design * scale). Borderless (FluentWindow), `ResizeMode=NoResize`, centered, title-drag within the top 48px excluding buttons. Esc: blur a text box, else leave Options. Close = `Application.Shutdown()`.

## 14. Error handling and logging

### 14.1 `LauncherLog` (`Services/LauncherLog.cs`)
- Dir `%LOCALAPPDATA%\GeneralsOnline\Logs\`. File `launcher-<UTC yyyyMMdd-HHmmss>-<pid>.log`. Keep the 10 newest `launcher-*.log` files (delete the rest at init) (`:15-34`).
- Line format: `<UTC ISO-8601 "O"> [INFO|WARN|ERROR] [<area>] <message>` plus `\n<exception.ToString()>` if any. Max 8192 chars per entry (then " [truncated]").
- Rotation: if the file would exceed 512 KiB, move it to `.previous.log` (overwrite) and continue. On I/O failure, file logging turns off and the in-memory log remains.
- In-memory ring: the last 400 entries. The report uses the ring text, capped at 64 KiB (else "[Earlier session entries omitted]\n" + tail). Empty gives "No launcher events recorded in this session.".
- **Sanitization on every entry** (`:74-86`):
  - URLs: the regex `https?://[^\s<>"']+` is rewritten with user, password, query and fragment stripped (parse failure gives "[URL redacted]").
  - `Bearer <x>` becomes `Bearer [redacted]`.
  - `(authorization|token|password|secret|api[_-]?key)\s*[:=]\s*(value)` becomes `$1=[redacted]` (quoted or bare value).
  - `Environment.UserName` (if len > 1) is replaced by `[user]`, case-insensitive.
- Unhandled exceptions in `AppDomain` and `TaskScheduler` are logged (`App.xaml.cs:21-24`).

### 14.2 Sentry
- Initialized only in the normal GUI path, **after** the apply-update and worker branches (`App.xaml.cs:62-74`). DSN `https://c5fbadac932626fcef118351949df55f@o4509316925554688.ingest.us.sentry.io/4511153204756480`. Environment `"production"`, `AutoSessionTracking=true`, `Release = "generalsonline-launcher@" + InformationalVersion.Split('+')[0]` (or "unknown"). `Debug=true` in DEBUG builds.
- Only `DispatcherUnhandledException` is sent explicitly: log, `CaptureException`, flush 2s (`:105-110`). Unhandled non-UI exceptions are only logged. A Rust port can use the `sentry` crate with the same DSN, release string and panic hook.

### 14.3 Diagnostics report ("COPY REPORT") (`Pages/OptionsPage.xaml.cs:2338-2446`)
Plain text. The sections and line formats, in order (the label padding is part of the format):
```
=== Generals Online Diagnostics ===
Time:         yyyy-MM-dd HH:mm:ss        (local time)
Privacy:      User name characters have been scrambled
(blank)
--- System information ---
CPU:/RAM:/(GPU:, "  Driver:" per adapter)/Launcher dir:/Game dir:/Documents:
--- Installation ---
Installation:/Online client:/Updater:/Documents:/Settings:/Anti-cheat:/Community patch:/Managed maps:/Map cache:/Map cache path:
--- System ---
Windows:/Data path:/Visual C++:/(if Geo OK) Location:/ISP:/External IP: (last IPv4 octet replaced with ".XXX")
--- Internet ---
Cloudflare:/Download:/Upload:
--- Game server ---
DNS:/Ping (ICMP):/Protocol:/HTTP Latency:/Server:
--- Connectivity ---
Update source:/Availability:/STUN: (IP last octet ".XXX")/TURN:/NAT Type:
--- Recent launcher logs (current session, up to 64 KB) ---
<LauncherLog.GetRecentForReport()>
```
Each check line is formatted `"<Status>: <Detail>"`, where Status is Passed, Warning or Failed.

**Redaction (`ScrambleUserNames`, `:2406-2446`)** applies to the **whole report** (log included): the candidate names are `Environment.UserName` and the leaf of `%USERPROFILE%`. Each (len > 1) is replaced case-insensitively by a deterministic scramble of its text elements. The scramble sorts the grapheme clusters by the key `SHA256_hex_upper("GeneralsOnline:" + value + ":" + index)` compared **ordinally**. If the result equals the original, rotate left by one. It leaves the name unchanged if there are fewer than 2 characters or fewer than 2 distinct characters. If the intent is preserved scrambles across versions, this must match exactly (compare hex keys as ordinal strings).

### 14.4 Diagnostics checks (`Services/DiagnosticsService.cs`)
Order and concurrency (`:34-114`): local checks (sync); then **parallel group 1**: DNS(`api.playgenerals.online`), ICMP ping `1.1.1.1` x4, geo, community patch; then **parallel group 2**: ICMP ping `api.playgenerals.online` x4, HTTP stats (`forceProbe=true`), CDN source check, STUN+NAT, TURN, speed test.

Local checks (`:116-197`):
- Game install = `<game>\GeneralsOnlineZH_60.exe` exists.
- Online client version = `GetInstalledReleaseIdentity`.
- Updater settings valid.
- Documents dir exists and is writable (writes and deletes `.generalsonline-diagnostic-<guid>.tmp`).
- settings.json and launcher.json are valid JSON objects. `SelectedAntiCheat` is read from settings.json `plugins.anticheat`.
- Managed maps and map cache (status: Passed if healthy; Warning if only incomplete entries; Failed if malformed).
- Path compatibility = the documents path is all ASCII (<= 0x7F), else Warning.
- OS >= Windows 10.
- VC++ x86 runtime: `HKLM\SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x86` `Installed == 1` in either registry view.
- CPU from `HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0` `ProcessorNameString`.
- RAM via `GlobalMemoryStatusEx` ("x.x GB", from total physical).
- GPUs from `HKLM\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\*` `DriverDesc` / `DriverVersion`, sorted.

Network checks:
- **ICMP ping**: 4 pings, 2000ms timeout (2500ms watchdog), 250ms between. Averages min/avg/max; loss percent = `round(lost*100/count)`. If none succeeded: fail with loss 100.
- **Geo**: `GET https://ipwho.is/?fields=success,ip,city,country,country_code,region,continent,connection`, 5s connect, 8s total, `UseProxy=false`. JSON: `success,ip,city,country,country_code,region,continent,connection{isp}`. "US" is expanded to "United States of America"; the city field carries `region`.
- **CDN source**: for each content base: `GET manifest.json`, validate; then a `HEAD` on the package URL. If 405 or 501, fall back to `GET` with `Range: 0-0`. Otherwise require success and, if Content-Length is present, equal to `manifest.size`. The first fully available source wins ("Manifest and package available"). 10s timeout, 5s connect, `UseProxy=false` (`UpdateSourceAvailabilityService.cs`).
- **Speed**: Cloudflare. 4 parallel streams, 6s per phase. Download repeats `GET https://speed.cloudflare.com/__down?bytes=50000000` (read in 128 KiB chunks); upload repeats `POST https://speed.cloudflare.com/__up` of a 1,000,000-byte `application/octet-stream` body. Mbps = bytes*8 / (elapsed seconds * 1e6).
- **STUN** (UDP): host `stun.playgenerals.online:3478` (prefer IPv4), alternate `stun.cloudflare.com:3478`. A binding request is 20 bytes: type `0x0001`, length 0, magic cookie `0x2112A442`, 12 random transaction-id bytes. A "change request" variant is 28 bytes: length 8, attribute type `0x0003` len 4, flags byte (0x06 = change IP+port, 0x02 = change port). Response parse: type `0x0101`; walk attributes with 4-byte padding; XOR-MAPPED-ADDRESS (0x0020) or MAPPED-ADDRESS (0x0001), IPv4 only. Per-transaction timeout 2s. SIO_UDP_CONNRESET disabled via `IOControl(-1744830452, 0)`. NAT classification: Open (mapped IP == local IP, found via a UDP `connect` to `8.8.8.8:80`); Symmetric (the mapped port differs between the two servers); Full Cone (response to change-IP+port arrives from a different source); Restricted Cone (change-port response arrives from a different source); Port-Restricted (no change-port response); else "Cone (undetermined)" mapped to PortRestrictedCone. The socket is drained between tests.
- **TURN**: TCP connect (3s each) to `turn.playgenerals.online` on ports 3478 then 5349; the first success wins.
- UI thresholds (`:2656-2663`): latency green <= 60ms, yellow <= 150ms, else red; loss green 0, yellow < 25%, else red; speed green >= 10 Mbps, yellow >= 1, else red. The summary counts non-Passed local checks plus failed network booleans; it shows "Checks complete. No issues detected." or "Checks complete. N check(s) need review below.". There are up to 10 recent-run log entries in the UI. A support button opens `https://discord.playgenerals.online`.

## 15. Process launches summary

| Where | Exe | Args | Elevation |
|---|---|---|---|
| `LauncherPage.xaml.cs:1297-1306` | game exe (section 3) | forwarded plus `-win`/`-xres`/`-yres` | none |
| `LauncherUpdateService.cs:388-409` | helper copy of self | `--apply-update ...` or `--apply-initial-game-setup ...` | `runas` |
| `LauncherUpdateService.cs:568-572` | launcher exe | none | none (relaunch after update) |
| `LauncherUpdateService.cs:978-986` | `<payload>\EasyAntiCheat_EOS_Setup.exe` | `install <productId>` | inherits the already-elevated helper |
| `EasyAntiCheatService.cs:33-44` | EAC setup | `install`/`uninstall <id>` (runas); `verify-installation <id>` (no) | admin for install/uninstall |
| `LauncherSelfUpdateService.cs:29` | Burn bundle in the Package Cache | `--launcher-update` | none |
| `LauncherPage.xaml.cs:746-755`, `OptionsPage.xaml.cs:1715-1733` | shell open of URL/Replays dir | | none |
| `installer\...\InitialGameSetupClient.cs:44-55` | `Launcher.exe` | `--initial-game-setup --pipe <n> --parent-pid <pid>` | none |

## 16. Recommendations

### (a) Porting order with risk notes
1. **Shared primitives** (low risk): config model and serde, `LauncherLog` and sanitizer, atomic file write, path-containment and reparse-point helpers, CRC-32, registry wrapper, process monitor.
2. **Settings I/O** (medium risk): settings.json with unknown-field round-trip (serde `flatten` map at every level), launcher.json (keep the `prefer_experiemental_client` typo), Options.ini line-preserving writer with key-casing preserved, the load/save derivations (ScrollFactor, SFX 0.9, presets). Risk: parity with the game's own INI parser; `File.ReadAllLines` tolerates mixed line endings, so write tests with CRLF and bare-LF fixtures.
3. **Game detection** (low, but the most environment-dependent): registry and Steam VDF parsing. Test against an installation with a non-ASCII or OneDrive Documents path.
4. **Stats API and network selection** (high): HTTP/3 and exact protocol negotiation plus the persisted `network.http_version` contract; the connect race. Risk: HTTP/3 support in Rust crates and proxy-bypass behavior (`UseProxy=false`).
5. **Updater** (highest): manifest and gate and CRC-32 and identity regex (Latin-1 binary scan), download with SHA-256, safe unzip, inventory, delete rules, atomic copy, EAC chain, and the elevated helper handoff (self-copy named `Launcher.exe`, 11-arg tracked mode). Risks: no rollback in the original (consider adding one deliberately, but note this changes the observable behavior); regex dialect difference (the `[\x00-\x7F]{1,32}` class and the `(?<version>...)` named group, which Rust `regex` writes as `(?P<version>...)`; use `regex::bytes` against raw bytes instead of Latin-1 decoding).
6. **Initial setup worker and pipe protocol** (high): needs byte-exact framing, strict serde (`deny_unknown_fields`, string enums, duplicate-key rejection needs a custom check), PID verification of the pipe peer, and the exit codes (0, 3010, 1603, 1223). The Burn side is C#, so test against the real `InitialGameSetupClient`.
7. **EAC and pending restart** (medium): wrapper over a vendor exe; the boot-time marker.
8. **Community patch, Control Bar Pro, map cache** (medium): the map-cache regex and ASCII/CRLF details; CB Pro rollback. Consider adding a hash pin for the Control Bar Pro download (a behavior change).
9. **Diagnostics** (medium): the STUN and NAT logic, ICMP (see crates below), speed test, report scrambler (must be deterministic).
10. **UI shell and state machine** (the largest by line count but mostly layout): port flags 1:1 as an enum plus reducer; keep the timers (10s stats, 1s process, 650ms patch debounce, 1s exit poll with 3 quiet polls).
11. **Self-update** (low priority; disabled): `WinVerifyTrust` plus cert pin and `--launcher-update` handoff.

Cross-cutting risks:
- Behavior depends on the installed layout (MSI under `%LOCALAPPDATA%\Programs\GeneralsOnline\Launcher`).
- The worker min-version gate means a Rust build must stamp its **PE FileVersion and the Hello `WorkerVersion` >= 1.0.13**.
- The `.generalsonline-files.json` and `.generalsonline-version` formats are shared with existing installs and must stay compatible.

### (b) Needs admin elevation
- The game-content apply helper (`--apply-update`, `--apply-initial-game-setup`): UAC `runas` on a self-copy. It always requests elevation, even if the game dir is user-writable (`LauncherUpdateService.cs:388-395`). This covers file copy and delete in the game dir, the EAC `install` run, and anything under Program Files.
- EAC `install` and `uninstall` from the Options page (`EasyAntiCheatService.cs:33-40`).
- Everything else runs as the user, and the non-elevated initial-setup worker **refuses to run elevated** (`InitialGameSetupWorker.cs:32-33`); only HKCU and Documents writes are made, and the launcher itself is `asInvoker`.

### (c) Windows-API-heavy pieces and likely crates

| Area | API | Crate |
|---|---|---|
| Registry (HKCU/HKLM, 32/64 views, `RegistryView`) | RegOpenKeyEx with KEY_WOW64_32KEY/64KEY | `winreg` or `windows-registry` / `windows` |
| Process enumeration | Toolhelp32 / `EnumProcesses` | `sysinfo` or `windows` |
| Elevated launch (`runas`) and 1223 detection | `ShellExecuteExW` with verb `runas` | `windows` (Win32_UI_Shell) |
| Admin/SYSTEM check | token elevation, `IsUserAnAdmin` / `CheckTokenMembership` | `windows` |
| Named pipes with `CurrentUserOnly` ACL and peer PID | `CreateNamedPipeW`, `GetNamedPipeClientProcessId`, `GetNamedPipeServerProcessId` | `windows` (`tokio::net::windows::named_pipe` lacks ACL/PID helpers, so call Win32 directly) |
| Authenticode verify and cert thumbprint | `WinVerifyTrust`, signer cert extraction (`CryptQueryObject`) | `windows` + `sha2` |
| Display modes | `EnumDisplaySettingsA` | `windows` |
| RAM, OS version | `GlobalMemoryStatusEx`, RtlGetVersion | `windows` / `sysinfo` |
| ICMP | `IcmpSendEcho` (iphlpapi) | `windows` or `surge-ping` (needs raw privileges on some setups; prefer iphlpapi) |
| Known folder (Documents, redirected) | `SHGetKnownFolderPath(FOLDERID_Documents)` | `dirs`/`known-folders`/`windows` |
| Reparse point detection | `GetFileAttributesW` / `std::fs::symlink_metadata` + `FILE_ATTRIBUTE_REPARSE_POINT` | `windows`, std |
| File dialog and clipboard | | `rfd`, `arboard` |
| UDP socket ioctl `SIO_UDP_CONNRESET` | `WSAIoctl` | `socket2` + `windows` |
| Boot time for the restart marker | `GetTickCount64` | `windows` |
| Filesystem watch | `ReadDirectoryChangesW` | `notify` |
| HTTP (HTTP/1.0/1.1/2, custom connector) | | `reqwest` (+ `hyper-util` custom connector; `h3`/`quinn` for HTTP/3) |
| Hashing / compression | | `sha2`, `crc32fast`, `zip` |
| JSON / regex | | `serde`, `serde_json`, `regex` (use `regex::bytes` for the exe scan) |
| Errors reporting | | `sentry` |
| Time, GUIDs | | `chrono`/`time`, `uuid` |
| Process wait without kill, exit codes | | std, `windows` |
| Long paths (manifest says longPathAware) | | embed an app manifest via `embed-resource` / `winres` |

Other notes:
- Windows version ("OS >= 10") and VC++ runtime checks are registry reads.
- A UI choice (Slint) has no bearing on these services, which are the actual port surface.
- The `.generalsonline-version` / embedded-identity logic needs a raw 100+ MB-safe read; `File.ReadAllBytes` on `GeneralsOnlineZH_60.exe` is currently fully buffered, so a streaming scan with an overlap window would be cheaper.
