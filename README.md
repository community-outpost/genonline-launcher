# Setup and launcher UX prototype

A deliberately isolated Rust + Slint experiment: a distinct language-first setup stage becomes a launcher in the same application. **This is a UX/state prototype, not a working installer or the completed installation vertical slice.** Existing C# / Burn code is untouched.

## Try it

Requires a Rust toolchain (Slint 1.18.1 requires Rust 1.92 or newer) and Windows MSVC build tools.

```powershell
cargo run --manifest-path prototypes/rust-launcher/Cargo.toml
```

Default mode writes no application state. English and German are selectable on the first screen. Enter an absolute Zero Hour folder path, review the limitations, and explicitly choose **Create prototype profile** to see the launcher. Presence checks only read metadata for `Generals.exe` and `W3DZH.big`; they do not identify versions, authenticate files or prove compatibility. Play and Update are intentionally disabled. Multiple-version management and replay routing are out of scope for the initial version.

To exercise persistence, explicitly provide a dedicated disposable folder:

```powershell
cargo run --manifest-path prototypes/rust-launcher/Cargo.toml -- --data-dir D:\Scratch\GeneralsOnlinePrototype
```

Confirmation creates only `prototype-profile.json` in that directory. Reopening with the same argument enters the launcher preview. It does not imply a successful game installation. Existing profiles are never overwritten. Malformed/unsupported profiles cause a startup error instead of silently overwriting data; use a fresh scratch directory to restart setup. Do not use your game or production application-state directory as the scratch directory.

## Boundaries

| Implemented | Not implemented or validated |
|---|---|
| Native software-rendered Slint window; English/German UI | Native-speaker localization review; six-language parity |
| Welcome → game location → review → launcher | Actual installation, downloads, progress or rollback |
| Read-only file-presence validation; explicit confirmation | Trusted executable / community-patch catalog or matching |
| Optional explicit profile persistence; reopen state | Self-copy, application registration, shortcuts, file associations |
| Isolated state and persistence tests | Sandbox installation/reopen, update, uninstall, UAC or recovery acceptance |

No game is launched or changed. There is no elevated helper, registry access, automatic network request, SQLite store, or production installer integration. This build targets the host architecture; it does not establish a supported OS or CPU matrix. Runtime OS error details may remain in the OS language. Profile saving is create-only, not transactional: a failed write can leave an invalid profile, which is reported on reopening.

## Development

```powershell
cargo fmt --manifest-path prototypes/rust-launcher/Cargo.toml -- --check
cargo test --manifest-path prototypes/rust-launcher/Cargo.toml --locked
cargo build --manifest-path prototypes/rust-launcher/Cargo.toml --locked
```

The executable is `target/debug/generals-online-prototype.exe` inside this directory. `src/lib.rs` owns the setup state and profile boundary; `src/main.rs` wires callbacks; `ui/` owns presentation (see below). UI text is intentionally local to this experiment, not yet a production translation catalog. `Cargo.lock` pins the resolved dependency graph.

Validated locally on 2026-10-19 with Rust 1.98.1: `cargo test` passed 10 state/persistence tests; `cargo build --locked` and formatting checks passed. The Slint UI compiled successfully. These are build/unit results, not GUI, accessibility, installation or Sandbox acceptance results.

The rollback boundary is this entire `prototypes/rust-launcher` directory; it has no integration into existing installer projects. No commit is required to evaluate it.

## Next evidence needed

Validate the visible UI and keyboard/assistive-technology behaviour, then implement a separately tested install engine with a trusted version catalog and crash-safe state. Prove actual install, reopen, update and uninstall in an isolated Sandbox before replacing any existing distribution path. The prototype must not be shipped as the installer.

## Render actual UI screenshots

From the repository root:

```powershell
cargo run --manifest-path prototypes/rust-launcher/Cargo.toml --example capture -- artifacts/installer/rust-prototype-preview
```

The example renders the same compiled `App` component with Slint's headless software renderer at 1280×800. It writes PNGs for Welcome (English/German), game location (plus error), review (plain, acknowledged, error), launcher home (English, German, test channel and `launcher-home-min` at the 1120×700 minimum window size) and the Options Display, Content & plugins and Troubleshooting tabs (plus `launcher-options-min`) without opening a native window or touching game/profile files. Later pages use an explicitly labelled fixture path; these screenshots demonstrate rendering, not successful navigation or installation. The example directly selects page properties and does not exercise the application's callbacks.

Sources: [Slint Rust integration](https://docs.slint.dev/latest/docs/rust/slint_build/), [Slint 1.18.1 package](https://crates.io/crates/slint/1.18.1). The package declares `GPL-3.0-only`; a full dependency/distribution licensing audit remains required before release.

## UI structure and design language

The UI is a hand port of the Generals Online website theme (dark ground, tan accent, bevelled primary button, plates, radar) into Slint. No Slint std-widgets are used.

| Path | Contents |
|---|---|
| `ui/theme.slint` | `Theme` global: colour, tint and radar tokens, font family |
| `ui/components/` | `GoButton`, `Field`/`Select`/`Checkbox`, `Plate`/`StatusPill`/`Tag`/`KeyValue`/`ProgressBar`/`LiveDot`, `StepItem`/`TabItem`/`Segmented`, `Radar`, `Icon` |
| `ui/screens/` | `installer.slint` (stages 0-2), `launcher.slint` (stage 3 home), `options.slint` (launcher Options view) |
| `ui/assets/` | Logo, mark, icon, hero poster and world-dot map copied from the website brand assets |

The launcher home is a thin header (logo, live-count chip, Options gear), a full-bleed stage where an unboxed radar fills the right side and fades into the ground behind the title, and an anchored action bar (status and facts on the left; channel selector, Update and play, Play without updating on the right; a thin update-progress line on its top edge). The storage note renders inside the action bar's status block.

Extra `App` properties for the launcher stage: `launcher-view` (0 home, 1 options), `options-tab` (0 Gameplay ... 5 Troubleshooting; Display, Content & plugins and Troubleshooting are populated) and `channel` (0 live, 1 test). Launcher numbers (players online, radar stats, update progress, diagnostics) are labelled preview data; Update and play, Play without updating, Browse and the diagnostics buttons are no-ops.

**Fonts.** The site's typeface, Play (400, 700), is bundled in `ui/fonts/` from [google/fonts](https://github.com/google/fonts/tree/main/ofl/play) under the SIL Open Font License 1.1 (`ui/fonts/OFL.txt`) and imported at the top of `ui/theme.slint`.

Approximations: no backdrop blur (near-opaque header), no inset shadows (child rectangles), uppercase headings are written in the strings, and the radar sweep is drawn as recomputed path wedges because the software renderer cannot rotate paths. The minimum window is 1120×700; the radar scales with the stage. Elements without explicit `x`/`y` are centred by Slint, so full-width or full-height overlays pin their position explicitly.
