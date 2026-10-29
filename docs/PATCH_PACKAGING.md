# Content patch packaging

`examples/patch_pack.rs` (logic in `src/updater/pack.rs`) turns a folder of game files into the two
files the launcher's content updater downloads: a package zip and `manifest.json`. It is a
maintainer tool. It is an example, not a `[[bin]]`, so it is never built by `cargo build`, never
packaged by cargo-packager (only `GenOnlineLauncher` is) and `cargo run` stays unambiguous.

## Usage

```text
cargo run -j 2 --example patch_pack -- <input folder> --version <ver> --out <output dir>
    [--url-base <https://cdn/...>] [--notes <file|text>] [--name <zip file name>]
```

- `<input folder>`: the files exactly as they should land in the game folder
  (`Data\INI\...`, `*.big`, ...). `Maps\` and `GeneralsOnlineGameData\` are re-rooted into
  Documents by the launcher's path overrides (`config/updater.settings.json`).
- `--version`: the manifest `version`. The launcher's release identity (what it writes to
  `.generalsonline-version` and compares to decide whether an update is needed) is the `version`
  group of the download file name when it matches `GeneralsOnline_portable_<6 digits>[_QFE<n>].zip`,
  otherwise this version. Equality is case-insensitive; there is no "newer than" comparison.
- `--url-base`: where you will upload the files (https). Default: the first content base in
  `config/updater.settings.json`. The launcher only uses the file name of `download_url`; it
  tries every configured content base for it.
- `--name`: zip file name, default `GeneralsOnline_portable_<version>.zip`.
- `--notes`: a file whose text is used, else the text itself. The launcher only shows
  `release_notes` when it is an https URL.

Exit code 0 on success, 1 on any problem (message on stderr), 2 for a bad command line.

## The window

`cargo run -j 2 --example patch_pack` without arguments opens a small window with the same
fields (input folder, version, URL base, zip name, release notes, output folder) and a Pack button. It calls the same `updater::pack::pack` as the command line, on a
worker thread, and shows the same summary (or the error) in the log area; "Open output folder"
opens the output folder in Explorer. The fields are remembered in
`%LOCALAPPDATA%\GeneralsOnline\patch-pack.json` (a file of its own; `PATCH_PACK_STATE` overrides
the path). The folder pickers are the native dialogs from `rfd`, which the launcher already uses.

## What it checks

1. The folder has files, none of them is a link or junction, and each entry name passes the same
   rule the launcher applies when extracting (`extract::checked_name`: no `..`, no root or drive,
   no `:` or control characters), with no names that differ only by case.
2. It warns about files the launcher ignores (`ignore_archive_paths`, e.g. `GeneralsOnlineZH.exe`).
3. After writing, it proves the result with the launcher's own code, in a temporary folder:
   `UpdateManifest::parse` accepts the manifest and it matches the zip (size, SHA-256, file name),
   `extract::extract_safely` extracts every file, and `plan::plan_files` finds a destination for
   each. Nothing is applied and the real game and Documents folders are never touched.

## What it writes

The zip contains one entry per file, with `/` separators and no directory entries, sorted
case-insensitively, deflated, with a fixed 1980-01-01 timestamp, so the same input gives the
same bytes (and the same hash).

```json
{
  "version": "250101",
  "download_url": "https://cdn.playgenerals.online/GeneralsOnline_portable_250101.zip",
  "size": 364,
  "release_notes": "https://playgenerals.online/patchnotes/250101",
  "sha256": "C340466B6981013EA1F342809A3A089854A4730492B2FAF6892143051B6E736B"
}
```

`sha256` is upper-case (as the C# launcher writes it). `release_notes` is `null` without
`--notes`. There is no "required" field: every content update is mandatory.

### Updates are mandatory

Every content update is mandatory: the launcher only lets the game start without updating when
the update server cannot be reached (offline). There is nothing to mark in the manifest.

## What it does not do

- No upload, no signing. The launcher verifies a content package only by the manifest `size` and
  SHA-256 over HTTPS (there is no signature for game content; the minisign signature is only for
  the launcher's own Setup).
- No delta or diff: the zip holds whole files. No deletions: removal of old files is done by the
  fixed `delete_before_update` list in `config/updater.settings.json`, not by the package.
- It does not know the server version gate (`execrc_60`, the CRC of `GeneralsOnlineZH_60.exe`). A
  patch without that exe only satisfies the gate when the installed exe already matches.

## Publishing

1. Pack: `cargo run -j 2 --example patch_pack -- <folder> --version <ver> --out <dir>`.
2. Upload `<dir>\<zip>` and `<dir>\manifest.json` by hand to every content base listed in
   `content_sources.base_urls` (the launcher falls back from one to the next). Upload the zip
   first and `manifest.json` last: the manifest is what players see.
3. Check `<base>/manifest.json` and the zip URL in a browser, or run
   `cargo run --example real_package -- <zip> <manifest> <empty sandbox dir>` for a full
   apply into a fake game folder.
