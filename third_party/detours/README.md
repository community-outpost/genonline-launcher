# Microsoft Detours (vendored)

The source of the legacy replay player's injection (`legacy_player/`, `build.rs`), copied from
the official repository without changes:

- Repository: https://github.com/microsoft/Detours
- Commit: `1dbd4ea281d73d478aa8d09a8b83fbd265f715f7` (main, 2026-09-29, "Pin GitHub Actions to
  full-length commit SHAs (#391)")
- Files: `LICENSE.md` and the `src` folder without its `Makefile`.

The commit is pinned rather than the only release tag, `v4.0.1` (2018), which misses years of
fixes. To update, copy the same files from a newer commit of that repository and change the
commit above. Detours is MIT licensed; its notice is listed under Options › About › Licenses.
