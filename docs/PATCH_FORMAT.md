# Content patch format v2 (proposal)

**Status: Draft, for review.** Nothing here is implemented. It replaces the single zip plus
`manifest.json` described in [`PATCH_PACKAGING.md`](PATCH_PACKAGING.md), which stays as the
legacy format during the transition.

## Summary

Game content is split into two **components**, `client` (the game executable and its DLLs) and
`data` (INI, `.big` archives, maps), each with its own signed **release manifests** and ids. A
signed **channel pointer** (`live.json`, `test.json`) names exactly one client release and one data
release; the launcher only ever installs the pair a pointer names, and it is always mandatory. A
release manifest is a full file list `{path, size, sha256}`; file bodies are stored once, by hash,
as zstd-compressed **objects**, so the launcher downloads only objects it does not already have and
keeps old releases cheaply in a local store for replay playback. The launcher checks health by
comparing the installed files and the INI CRC with what the installed releases declare.

```text
 channels/live.json (+.minisig)        signed by the channel key, sequence + expiry
   |  client: {id, sha256 of manifest}
   |  data:   {id, sha256 of manifest}
   v
 releases/client/<id>.json (+.minisig) releases/data/<id>.json (+.minisig)
   files: [{path, size, sha256}]       files: [{path, size, sha256}]     signed by the release key
   crc:   exe file CRC-32, game exe CRC crc: INI CRC
   |                                     |
   +-----------------+-------------------+
                     v
 objects/<aa>/<sha256>.zst              one per distinct file body, sha256 of the uncompressed bytes
```

## 1. Goals and non-goals

Goals:

- Ship client and data updates independently, but install only approved pairs (decision 5).
- Every update is mandatory; the installed pair starts only when the update server is
  unreachable (decision 1).
- Live and test channels (decision 2).
- Old releases stay available locally at low cost, for replay playback (decision 3).
- Health check against the expected INI CRC and exe CRC (decision 4).
- Authenticity by signature, not only by HTTPS: a CDN or mirror compromise cannot install code.
- Download only what changed; delete files a release no longer has.
- Reuse the existing staging, journal and rollback apply (`plan`, `apply`, `journal`).

Non-goals (v1):

- Binary deltas or chunking inside a file (whole-file objects; see 4.1).
- A server-side API. Everything is static files on the existing content bases.
- Protecting against local administrators or malware already running as the user.
- Managing user-created content (custom maps, loose mods): it is reported, never deleted.
- The launcher's own Setup (`selfupdate.rs`), which keeps its format.

## 2. Terminology

| Term | Meaning |
|---|---|
| **component** | `client` or `data`. A disjoint set of paths with its own releases. |
| **client component** | The game executable, its DLLs and the Easy Anti-Cheat files. Not to be confused with the live/test "client" switch in today's UI. |
| **channel** | `live` or `test`. What today's UI calls the "Live client" / "Test client" switch. This spec only says "channel" for it. |
| **release** | One immutable version of one component, named by an **id** (e.g. client `250101_QFE2`, data `250214`). Ids are unique per component and never reused. |
| **release manifest** | The signed JSON describing a release: its full file list and expected CRCs. |
| **pointer** | The signed `channels/<channel>.json` naming one client release and one data release. |
| **pair** | A (client release, data release) tuple. The installed state is always one pair. |
| **object** | A file body stored by the sha256 of its uncompressed bytes, zstd-compressed. |
| **store** | `%LOCALAPPDATA%\GeneralsOnline\store`, the local object and manifest cache. |
| **logical path** | A path as it appears in the package (`Data/INI/Weapon.ini`, `Maps/X/X.map`). `path_overrides` still map `Maps/` and `GeneralsOnlineGameData/` into Documents. |
| **exe file CRC-32** | IEEE CRC-32 of `GeneralsOnlineZH_60.exe`; what the server gate `execrc_60` compares. |
| **game exe CRC** | `GlobalData::generateExeCRC`: the game's own CRC over the exe bytes, `TheVersion` number and `Data\Scripts\SkirmishScripts.scb` / `MultiplayerScripts.scb`. Recorded in replays and compared by the lobby. |
| **INI CRC** | The `XferCRC` the engine accumulates while loading the INI directories in `GameEngine::init`. Recorded in replays and compared by the lobby. |

## 3. Components and path ownership

Rule: every logical path belongs to exactly one component. The scope rules are compiled into the
launcher (a new `components` block in `config/updater.settings.json`); the packer classifies with
the same rules, and the launcher rejects a release manifest that lists a path outside its
component's scope. Matching is case-insensitive on normalized `/` paths, first rule wins.

| Component | Paths (logical) | Why |
|---|---|---|
| `client` | `*.exe`, `*.dll` in the install root | The executable and what it loads. |
| `client` | `EasyAntiCheat/**`, `plugins/easyanticheat/**`, `EasyAntiCheat_EOS_Setup.exe` | Tied to the exe build; the existing `easyanticheat` conditional group and `ignore_archive_paths` keep applying. |
| `client` | `Data/Scripts/SkirmishScripts.scb`, `Data/Scripts/MultiplayerScripts.scb` | They feed the **game exe CRC**, so the client release alone must determine it. |
| `data` | `Data/**` (everything else), `*.big` in the install root, `Maps/**`, `GeneralsOnlineGameData/**` | INI, archives, official maps and the community patch archive (`GeneralsOnlineGameData/500_900_CommunityPatch_CoreINI.big`), which counts in the INI CRC. |
| neither | `GeneralsOnline.exe` (legacy launcher), the launcher's own files, `.generalsonline-*` state files | Not game content. |

Correction to the proposed direction: "exe CRC belongs to the client" only holds if the two
`.scb` scripts are client-owned. The packer refuses a data release that contains them loose, and
warns if a data `.big` contains a `Data\Scripts\*.scb` entry (it can read the `.big` table of
contents). See open question 1.

## 4. CDN layout

Each content base (`content_sources.base_urls`) serves the same tree:

```text
<base>/v2/channels/live.json            live.json.minisig      no-cache, max 64 KiB
<base>/v2/channels/test.json            test.json.minisig
<base>/v2/releases/client/<id>.json     <id>.json.minisig      immutable, max 16 MiB
<base>/v2/releases/data/<id>.json       <id>.json.minisig
<base>/v2/releases/client/index.json    index.json.minisig     no-cache, list of all releases
<base>/v2/releases/data/index.json      index.json.minisig
<base>/v2/objects/<aa>/<sha256>.zst                            immutable
<base>/manifest.json, <base>/GeneralsOnline_portable_<id>.zip  legacy, unchanged
```

- `<aa>` is the first two hex digits of the lowercase `sha256`. Hex is lowercase in all v2 files
  and compared case-insensitively.
- No file contains a URL. Every URL is `<base>` plus a path the launcher derives from ids and
  hashes, so the same-origin rule (as in `selfupdate.rs`: https, no credentials, query or
  fragment, no redirects) holds by construction.
- Mirrors: pointers and release manifests are signed and objects are hash-addressed, so the
  launcher may take any file from any configured base and falls back from one base to the next per
  request, as today.
- Publishing order: objects, then release manifests and indexes, then the pointer (and the legacy
  `manifest.json`) last. A pointer never names something not yet uploaded.

### 4.1 Objects and compression

- One object per distinct uncompressed file body; `sha256` is over the uncompressed bytes, so the
  identity is independent of compression level. Objects are zstd frames (level 19, `--long=27`,
  with the content size in the frame header).
- v1 uses whole-file objects, including large `.big` archives. Trade-off: a one-line INI change
  inside a 300 MB `.big` re-downloads and re-stores 300 MB (compressed). That is acceptable while
  data releases are infrequent and keeps the client simple and memory-bounded.
- Future extension, without a format break: an optional `delta` hint per file
  (`{"from": <sha256>, "object": "deltas/<from>-<to>.zst"}`, made with `zstd --patch-from`). It
  saves bandwidth but not store space, and needs the old file in memory plus a window as large as
  the file (about 2x the file size in RAM for a big archive). Content-defined chunking would save
  both bandwidth and store space across releases, but costs a chunk index and reassembly. Decide
  once real release history shows how much of a `.big` changes per release.

## 5. JSON schemas

All v2 JSON files are UTF-8, case-sensitive keys, unknown keys ignored, `format` checked first.
A `format` the launcher does not know means "launcher update required" (6.6). Times are RFC 3339
UTC. Every file has a detached minisign signature (`<file>.minisig`) over its exact bytes; there
is no JSON canonicalization.

### 5.1 Release manifest

```json
{
  "format": 1,
  "type": "release",
  "component": "client",
  "id": "250101_QFE2",
  "created": "2026-10-29T12:00:00Z",
  "min_launcher": "2.1.0",
  "notes": "https://playgenerals.online/patchnotes/250101_QFE2",
  "crc": { "exe_file_crc32": "6F3A01C2", "game_exe": "1A2B3C4D" },
  "data_formats": [6, 7],
  "files": [
    { "path": "GeneralsOnlineZH_60.exe", "size": 9437184, "zsize": 3801233,
      "sha256": "9f2c...e1" },
    { "path": "Data/Scripts/MultiplayerScripts.scb", "size": 51234, "zsize": 9012,
      "sha256": "41aa...07" }
  ],
  "remove": []
}
```

The data variant has `"component": "data"`, `"crc": { "ini": "8C1D44E0" }`, a single
`"data_format": 7` instead of `data_formats`, and its own `files`.

| Field | Rule |
|---|---|
| `type`, `component`, `id` | Must equal what the pointer (or index) asked for, so a signed file cannot be served in place of another. |
| `min_launcher` | Lowest launcher version that may apply it; higher than ours means 6.6. |
| `notes` | https URL or absent; shown as today. |
| `crc` | Hex, 8 digits. `game_exe` is supplied by the game build (the packer cannot compute it, it needs the compiled-in version number); `exe_file_crc32` and `ini` are computed by the packer. |
| `files` | The **complete** file list. Paths pass `extract::checked_name`, are unique case-insensitively and lie in the component's scope. `size` is the uncompressed size, `zsize` the object size. |
| `remove` | Optional extra paths in scope to delete although no release ever installed them (generated caches such as `MapCacheGO.ini`). Replaces `delete_before_update` for v2. |
| `data_formats` / `data_format` | Compatibility, see below. |

**Compatibility is declared by the client.** A data release states the one INI format level it
was written for (`data_format`); a client release lists the levels it can load (`data_formats`).
A pair is valid only if the data release's level is in the client's list. Why: a new client is
built knowing which data it supports, data is published later against an existing client, and
neither side has to be re-signed when the other ships (naming release ids would force a re-sign
of old manifests on every new release). The pointer remains the approval; this check only stops a
publishing mistake from installing a pair that cannot load.

**Deletions.** The new file list implies deletions, but only of paths the launcher installed: the
files of the previously installed release of that component (plus `remove`) that are not in the
new list. Unknown files in scope are never deleted. This narrows the proposed "anything missing in
scope is deleted" rule, because `Maps/**` and `Data/INI/**` hold players' own custom maps and
mods; those are reported by the health check instead (8).

### 5.2 Channel pointer

```json
{
  "format": 1,
  "type": "channel",
  "channel": "live",
  "sequence": 42,
  "created": "2026-10-29T12:00:00Z",
  "expires": "2027-01-27T12:00:00Z",
  "client": { "id": "250101_QFE2", "sha256": "c0ff...ee" },
  "data":   { "id": "250214",      "sha256": "beef...42" },
  "legacy_identity": "250214"
}
```

- `sha256` is over the release manifest's exact bytes. The pointer therefore pins the manifest,
  and the manifest pins every object.
- `sequence` increases by at least 1 on every publish of that channel (rollback by re-pointing
  to older releases is a new, higher sequence). The launcher stores the highest sequence it has
  accepted per channel and refuses lower ones.
- `expires` bounds a freeze attack (a mirror serving an old but valid pointer forever). Default
  90 days after `created`; the packer warns 14 days before. Behaviour on expiry: 6.5.
- `legacy_identity`: the identity written to `.generalsonline-version` and used for the legacy zip
  name (`[0-9]{6}(_QFE[0-9]+)?`). It must change whenever the live pair changes, even for a
  data-only release, because the C# launcher only compares this identity.

### 5.3 Release index

`releases/<component>/index.json` lists every release ever published, append-only, so the launcher
can map installed files (migration) and replay CRCs to releases without guessing ids:

```json
{ "format": 1, "type": "index", "component": "data", "sequence": 17,
  "releases": [ { "id": "250214", "sha256": "beef...42", "created": "2026-10-29T12:00:00Z",
                  "crc": { "ini": "8C1D44E0" } } ] }
```

Signed with the release key; `sequence` has the same anti-rollback rule as pointers.

## 6. Client algorithm

### 6.1 Check

1. Read the channel from launcher settings (`live` unless the test channel is chosen).
2. For each base in order: GET `v2/channels/<channel>.json` and its `.minisig` (no redirects,
   64 KiB cap, connect timeout 10 s, total 20 s). Classify the result (6.5). Stop at the first
   **valid** pointer whose `sequence` is not lower than the stored one.
3. Valid means: signature verifies with a trusted channel key; `type`, `format`, `channel` match;
   `sequence` ≥ stored; not expired.
4. Fetch both release manifests (from the store if cached by `sha256`, else from the bases),
   check their `sha256` against the pointer, their signatures against the release key, `type`,
   `component`, `id`, scope, `min_launcher`, and the pair compatibility (5.1).
5. Update required if the installed pair (`.generalsonline-install.json`, 7.1) differs from the
   pointer's pair, or if a quick verify (size and mtime against the stat cache, 8) finds a managed
   file changed. Then store the new `sequence`.

### 6.2 Download

1. Plan: for each file of the target pair, skip it if the installed file is already that object
   (stat cache, hash on doubt); otherwise it needs object `sha256`, from the store if present,
   else from the CDN.
2. Caps: an object download is refused beyond `zsize` bytes (from `Content-Length` and while
   streaming), decompression stops beyond `size` bytes, and a release over 16 GiB in total is
   refused. These bound decompression bombs as the existing caps bound downloads.
3. Each object streams to `store\tmp\<token>.part` while being decompressed and hashed in one
   pass; on a size or hash mismatch it is deleted and the next base is tried; after all bases it
   is an **integrity failure** (6.5). On success the compressed file is renamed to
   `store\objects\<aa>\<sha256>.zst`. Downloads run 4 at a time, resumable per object.

### 6.3 Verify, stage and apply

Order: signatures (6.1), then hashes (6.2), then staging, then apply.

1. Stage the changed files into `Updates\<pair>-<token>\payload\` (logical paths, decompressed
   from the store), as `prepare.rs` does for the zip payload today. Unchanged files are not
   staged.
2. The elevated helper receives the staging folder, both manifests and their signatures. It
   re-verifies the signatures with its compiled-in keys and the sha256 of every staged file before
   touching the game folder, because the unelevated launcher could have been tampered with between
   staging and apply.
3. The helper applies both components in **one** journal transaction (`journal.rs`): replaced
   and new files, then deletions (5.1), with `plan::plan_files` mapping logical paths through
   `path_overrides`, the ignore list and conditional groups as today. A failure rolls the whole
   pair back, so a half-applied pair never exists.
4. On commit it writes `.generalsonline-install.json`, and for the C# launcher the legacy
   `.generalsonline-version` (= `legacy_identity`) and `.generalsonline-files.json`.

### 6.4 Channel switch

The install holds one pair. Switching channel makes the other channel's pointer the target and
runs the normal update; going back is the same. The store usually has every object already, so
a switch is a local re-stage. (Side-by-side test installs: open question 2.)

### 6.5 Unreachable versus invalid

Each base's answer is classified; the overall result is the best one over all bases.

| Class | Cases | Launcher behaviour |
|---|---|---|
| **valid** | 6.1 step 3 holds | Update if needed (mandatory), then Play. |
| **unreachable** | DNS, connect, TLS or timeout error; HTTP 404, 408, 429, 5xx; a body that is not a JSON object with `"type": "channel"` (captive portals, error pages) | Offline: Play starts the installed pair, the home shows "offline". |
| **stale** | Valid signature and sequence, but `expires` is past | Like unreachable (installed pair, with a "update server out of date" notice), and logged. |
| **invalid** | A pointer-shaped body whose signature fails, unknown key id, wrong `channel`, lower `sequence`; a release manifest whose hash or signature fails; an object that fails its hash on every base | Play is blocked with an error that says the update could not be verified, with Retry. An explicit secondary "Play offline" button starts the installed pair; it is never automatic. |

Why classify like this: offline play only ever runs the installed, already-verified pair, so
anyone able to make the server look unreachable gains nothing over dropping packets, and treating
garbage as unreachable costs no security. A correctly shaped but wrongly signed response, though,
means a CDN mistake, a key mismatch or an attack; it must be visible and reported, so it is never
silent. It is not a hard lock either, because then an attacker could stop people playing at all.

A download that fails after a valid pointer (network lost mid-update) is treated as unreachable
once all bases and retries fail: the journal guarantees the installed pair is intact.

A first install has no installed pair, so offline and invalid both mean "cannot play yet".

### 6.6 Launcher too old

An unknown `format` or `min_launcher` above our version: the launcher runs its self-update
(`selfupdate.rs`). Until it is updated, Play behaves as **invalid** (explicit offline play only).
A signature by an unknown key id is **invalid** too; the launcher also checks for a self-update
then, since key rotation (11.1) ships through it.

## 7. Local store and replays

### 7.1 Layout

```text
%LOCALAPPDATA%\GeneralsOnline\store\
  objects\<aa>\<sha256>.zst        compressed objects (CDN bytes, or locally compressed on adoption)
  releases\client\<id>.json(+.minisig)   cached manifests, re-verified on every read
  releases\data\<id>.json(+.minisig)
  index\client.json, index\data.json     cached release indexes
  state.json                       highest accepted sequence per channel and index, retained pairs
  stat-cache.json                  path -> (size, mtime, sha256) for the installed files
  tmp\                             partial downloads, cleared at start-up
<game dir>\.generalsonline-install.json  {channel, client:{id, sha256}, data:{id, sha256}, sequence}
```

The store keeps objects compressed, not hardlinked into the game folder: the game folder is
often on another volume (Steam library), and a hardlink would let a user edit or a game write
change the stored object in place.

### 7.2 Retention and garbage collection

- Retained releases: the installed pair, both channels' current pairs, and every release ever
  installed on this machine (replays need them). A future size cap (open question 6) evicts the
  least recently used retained release that is not installed or current.
- GC is mark and sweep: after a successful apply, every object referenced by a retained manifest
  is kept and the rest is deleted. Releases evicted later can be re-downloaded from the CDN
  (objects are immutable there).

### 7.3 Replay playback

1. Read the replay's game exe CRC and INI CRC.
2. Find the client release whose `crc.game_exe` and the data release whose `crc.ini` match, in
   the cached indexes (fetched fresh when online). No match: "this replay needs a version that was
   never published by Generals Online".
3. Fetch any missing objects, then materialize the pair into
   `%LOCALAPPDATA%\GeneralsOnline\replay-installs\<client>+<data>\`: the pair's install-root files
   decompressed from the store (identical files are hardlinked between replay folders, which are
   launcher-owned and read-only), and the retail game files hardlinked from the game folder when
   on the same volume, otherwise copied after a size warning.
4. Start that copy with the replay. The live install, its state files and the journal are never
   touched. Documents-rooted files (`Maps/`, `GeneralsOnlineGameData/`) need a separate user data
   folder for the replay instance (open question 4).

## 8. Health check

Runs at start-up and before Play, cheap by default:

1. **Files.** For every file of the installed pair, compare size and mtime with the stat cache;
   re-hash only those that changed. A mismatch or a missing file is a **managed file modified**.
2. **Exe CRC.** The exe file CRC-32 against the client manifest's `exe_file_crc32` (the value the
   server gate compares). The game exe CRC is not recomputed: it is a function of the exe and the
   two `.scb` files, which step 1 already verified by sha256.
3. **Unmanaged overrides.** List files under `Data/INI/**` and `*.big` / `*.gib` in the install
   root and in `GeneralsOnlineGameData/` that no installed manifest and no retail baseline lists.
   Loose INI files override archive content and change the INI CRC.
4. **INI CRC.** Recompute the INI CRC the way the engine does (same directory order, `Default`
   before the override directory, archives and loose files in the engine's precedence, the line
   normalization of `INI::load`, `XferCRC`), and compare it with the data manifest's `crc.ini`. It
   is recomputed only when step 1 or 3 saw a change, and cached otherwise. The implementation is
   validated against the CRCs the game logs for each published release.

Result: healthy; or "modified files" with the list (managed files that differ, unmanaged INI
overrides). **Repair** re-verifies every managed file by full hash, fetches the objects that
differ (normally from the store) and applies them through the same journal; unmanaged overrides
are moved, never deleted, to `<game dir>\.generalsonline-quarantine\<date>\` after confirmation.
This replaces the community patch hash lookup (`hash_versions`, the GitHub probe): the patch
archive is just a data file with a known sha256.

## 9. Packing tool

`patch_pack` (the existing example, `src/updater/pack.rs`) grows into a publisher that writes a
**publish folder** mirroring the CDN `v2/` tree, so uploading is a plain sync.

```text
patch_pack pack <game files folder> --publish <dir> [--client-id <id> --game-exe-crc <hex>
                [--data-formats 6,7]] [--data-id <id> --data-format <n>] [--notes <url>]
                [--retail <Zero Hour folder>] --release-key <file>
patch_pack promote --publish <dir> --channel live|test --client <id> --data <id>
                [--legacy-identity <id>] [--expires 90d] --channel-key <file>
patch_pack legacy --publish <dir> --channel live --out <dir>   # zip + manifest.json for C#
patch_pack verify --publish <dir>                              # full self-check, as today
```

- `pack` splits the folder by the scope rules (3), compares each component with the previous
  release in the publish folder, and creates a release only for a component that changed (and
  requires its id then). It writes the new objects, the manifests, updated indexes, and signs
  them. It computes `exe_file_crc32` and, with `--retail`, the INI CRC; the game exe CRC comes
  from the game build.
- `promote` writes and signs the pointer after checking that both releases exist, are compatible,
  and that `sequence` grows. It prints the file-level difference against the channel's current
  pair.
- `legacy` produces the C# launcher's zip (the union of the pair's files, deterministic as
  today) named after `legacy_identity`, and its `manifest.json`.
- The window gains the same three steps: pick folder and ids, Pack; choose channel and pair (with
  the difference shown), Promote; Export legacy. Keys are read from files with a passphrase
  prompt and never stored in `patch-pack.json`.
- `verify` re-runs the launcher's own parsing, signature, hash, scope and planning code on the
  publish folder in a temporary sandbox, as the current self-check does.

## 10. Migration

### 10.1 First run on an existing install

1. No `.generalsonline-install.json`. Fetch the pointer and both indexes (online needed; offline,
   the legacy check and Play continue to work as today).
2. Hash the installed files named by the target pair's manifests (and, if needed to identify the
   installed releases, by the indexed releases whose `exe_file_crc32` or `crc.ini` matches the
   installed exe and data). Files that match are **adopted**: compressed locally (zstd level 3)
   into the store, so they never download. An object's identity is its uncompressed sha256, so
   the local bytes need not equal the CDN bytes.
3. A component release is "installed" if all of its files match; otherwise that component is
   "unknown" and the update rewrites whatever differs.
4. The deletion baseline for this one update is the legacy `.generalsonline-files.json` plus the
   legacy `delete_before_update` list (bounded by the component scopes).
5. Apply the target pair (6.3). From then on the install state file is authoritative.

### 10.2 Coexistence with the legacy format

- The CDN keeps serving `manifest.json` and the zip, produced by `patch_pack legacy` from the live
  pair on every live promote, until the C# launcher is retired.
- The Rust launcher uses v2 when `content_format` in `updater.settings.json` is `v2`; the legacy
  code path (`check.rs`, `prepare.rs` zip flow) stays until cutover, behind that switch.
- After a v2 apply the legacy marker and inventory are written (6.3 step 4), so a player who
  goes back to the C# launcher sees a consistent install; a test-channel install simply looks
  outdated to it and is replaced with live.

### 10.3 The `execrc_60` server gate

The pointer decides what to install. The gate (IEEE CRC-32 of `GeneralsOnlineZH_60.exe`) becomes
a consistency check: after a check or apply, if the gate's value differs from the live client
release's `exe_file_crc32`, the launcher re-fetches the pointer once (bypassing caches) and then
shows "the server expects a different version, try again shortly". It no longer triggers an
update by itself. During a rollout the CDN and the backend disagree for minutes; see open
question 3.

## 11. Security

### 11.1 Keys

- Two minisign keys, separate from the launcher Setup key (`installer/updater.key.pub`):
  - **release key**: signs release manifests and indexes, used by `pack`;
  - **channel key**: signs pointers, used by `promote`.
  Why two: stealing only the channel key lets an attacker re-point to existing signed releases
  (no new code), bounded by the lobby's version checks; stealing only the release key installs
  nothing without a pointer. An attacker needs both to ship code.
- Both are kept offline (encrypted minisign secret keys on the maintainers' machines, never on
  the CDN or CI runners that upload).
- The public keys are compiled in, as `selfupdate.rs` does (`include_str!` of
  `installer/content-release.key.pub` and `installer/content-channel.key.pub`), each as a list
  of trusted key ids. Rotation: ship a launcher that trusts the current and the next key, wait for
  adoption, then sign with the next key. Revocation is a launcher update that drops a key id.
- Verification uses the existing `minisign_verify` (prehashed signatures, as in
  `selfupdate::verify_signature`); `zstd` is a new dependency.

### 11.2 What the signatures cover

The exact bytes of each JSON file. Inside: the file's `type`, `component` or `channel`, `id` and
`sequence`, so a signed file cannot be substituted for another; the pointer pins the manifests by
sha256, and the manifests pin every object by sha256 and size. Objects themselves are unsigned
and need not be: their name is their hash.

### 11.3 Threat model

- **Compromised CDN or mirror, or MITM despite HTTPS**: cannot forge content (signatures, hashes).
  It can withhold (offline play of the verified installed pair), replay an older pointer (refused
  by `sequence` once a newer one was seen, bounded by `expires` otherwise) or serve garbage
  (unreachable or invalid, never installed).
- **Path traversal or scope escape in a manifest**: `checked_name`, scope rules and the existing
  `plan` containment and reparse-point checks; deletions only touch paths the launcher installed.
- **Decompression bombs and oversized responses**: per-file `zsize` / `size` caps, file caps for
  JSON, a total release cap.
- **Unelevated process tampering with staged files**: the elevated helper re-verifies signatures
  and hashes before applying.
- **Key theft**: see 11.1; one key alone is not enough to ship code.
- **Out of scope**: local administrators, malware running as the user, players modifying their
  own install on purpose (the health check and the lobby CRC check handle that).

## 12. Open questions for the user

1. Where does Generals Online ship `Data\Scripts\SkirmishScripts.scb` and
   `MultiplayerScripts.scb` (loose, inside a GO `.big`, or only the retail copies)? They feed the
   game exe CRC, so this proposal makes them client files.
2. Test channel: is one install that switches pairs acceptable, or must the test client stay
   installable side by side (today's `GeneralsOnlineZH_TestEnvironment.exe`)? And does the test
   build pick its backend itself, or does the launcher pass something?
3. Can the backend serve `execrc_60` from the live pointer (or accept a set of CRCs during a
   rollout), so the gate and the CDN cannot disagree?
4. Replays: can the game be told to use a separate user data folder (for `Maps/` and
   `GeneralsOnlineGameData/`), so a replay instance never touches the live Documents content?
5. Pointer expiry: is 90 days with offline re-signing acceptable, or should expiry be shorter
   with a re-sign job (which puts the channel key on a server)?
6. Store size: keep every installed release forever, or cap it (for example 20 GB, LRU)?
7. Can the game build publish the game exe CRC (as logged by `generateExeCRC`) per build, for
   the client manifest's `crc.game_exe`?
8. Local INI CRC: is reimplementing the engine's INI CRC in the launcher acceptable (validated
   against the game's logged CRCs), or should v1 rely on file verification plus the unmanaged
   override scan only?
