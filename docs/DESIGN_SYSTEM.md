# Design system

**Status:** proposal, 2026-11-13. Source: Astryx 0.7.15 (`@astryxdesign/cli`, MIT License,
Copyright (c) 2026 Meta Platforms, Inc.). Astryx is a React library; this document ports its
**tokens, component specs, rules and patterns** to the Slint 1.18 UI of the launcher. No Astryx
code is copied. Where this document quotes Astryx it quotes short phrases only.

The launcher keeps its own brand: dark green-black surfaces, the gold accent `#E3BA6C`, green
`#7CC46D` for done/found, the bundled "IBM Plex Sans Launcher" family (the game's typeface, with Noto Sans Arabic merged in) for Latin, Cyrillic and Arabic,
right-to-left Arabic (`docs/LOCALIZATION.md`), and Windows 7 / 32-bit support (software renderer
fallback). Astryx contributes the structure; the Generals Online values fill it, the same way an
Astryx theme (`defineTheme`) fills the semantic tokens with brand values.

Sources read: `astryx docs principles`, `tokens/*`, `color`, `elevation`, `shape`, `spacing`,
`motion`, `typography/*`, `layout/structure`, `layout/layout-spacing`, `layout/headers-and-footers`,
`internationalization/i18n-rtl-and-testing`, `generate-a-palette`, the bundled `neutral` theme, and
the component catalogue (`api/search/_cards.json`: one-line purpose and prop list per component).

> **Limit of the component specs.** `astryx component <Name>` needs `@astryxdesign/core`, which is
> not installed in the scratch project (the CLI answers "Could not find @astryxdesign/core
> package"). Component summaries below come from the catalogue's purpose and prop lists, and the
> variant/size values from their use in the bundled page templates. Exact default sizes per
> component are marked *assumed* where they were not visible. Installing `@astryxdesign/core` and
> rereading the components would close this gap.

## 1. Principles we adopt

Astryx states four ideas (components over primitives, semantic tokens over hardcoded values,
theme-agnostic code, open internals) and eight rules. These are the ones that apply to a Slint
desktop UI, each with its Slint form and a check a test can make, in the style of the existing
`elide_is_only_used_for_values` test in `tests/slow/home_layout.rs` (a static scan of `ui/**/*.slint`)
and the layout checks of `every_home_state_fits_in_every_language` (testing backend).

| # | Rule (from Astryx) | Slint form | Enforceable check |
| --- | --- | --- | --- |
| P1 | Use components; do not invent props (read the spec first). | Screens compose `ui/system/*.slint` components; a screen-local component is allowed only when no system component fits, and says why in a comment. | Scan: a screen file may not set `border-radius`, `font-size` or a colour literal on a raw `Rectangle`/`Text` without `// local:` on the line or the two above (same mechanism as `// value`). |
| P2 | Semantic tokens only; no hardcoded colours or spacing. | Every colour, size, radius, spacing, duration and font size reads `Tokens.*`. | Scan: no `#RRGGBB` and no `font-size: <n>px` outside `ui/tokens.slint`; artwork (radar, key art) is allow-listed with `// art`. Today: installer 14, launcher 13, radar 13 hex literals. |
| P3 | Frame first: shell and region budgets before content. | Each screen is a `Layout` (header / content / footer) inside the fixed 960 x 600 window; regions get fixed budgets (rail, 320 px panel). | Existing layout tests already budget the home; add the same for the installer (phase 2). |
| P4 | Dense data is rows (List / Item, Table), not Cards; Card is for widgets, galleries, settings groups or a hard boundary. | Options rows and installer review lines are `Item` rows in a `List` inside a `Section`; `Card` only for choice cards and the home widgets. | Scan: no `Card` (or `Plate`) whose direct child is a `for` of `Card`s ("card soup"), and no `Card` inside a `Card`. |
| P5 | No decorative Badge: Badge for counts and enumerated states, StatusDot or Token for status and metadata. | Three components, three jobs (see 3.6 and conflict C1). | Scan: `Badge { text: ... }` must take its text from an enumerated-state property or a count, never a free literal (hard to scan fully; review item). |
| P6 | One lead per region, one primary action; rank by weight and colour, not size. Two text colours for content (primary, secondary), nothing dimmer. | `Button { variant: primary; }` at most once per region; secondary text uses `color-text-secondary`, never a smaller size. | Testing backend: per screen state, count visible buttons whose `accessible-description` contains the variant (or a Rust-side fixture count) and assert at most one primary. Scan: `color-text-disabled` only inside system components' disabled states. |
| P7 | The container owns padding; one content line per region; tight vs generous gaps; one control size per row. | `Section`/`Layout` carry the padding token; rows (`Item`) carry their own small inset. | Testing backend: in each Options row, all controls share one height; every label in a region starts at the same `x` (mirrored for RTL), the check `tests/slow/home_layout.rs` already makes for the panel. |
| P8 | Motion only where it explains a change; never on high-frequency hovers beyond the fast band; honour reduced motion. | `animate` reads `Tokens.duration-*` and `Tokens.ease-*`; a `Tokens.reduce-motion` flag set from Rust zeroes them. | Scan: every `animate` uses a `Tokens.duration-*` value. Unit: with `reduce-motion` on, capture equals the final frame. |
| P9 | Every interactive control is reachable by keyboard and draws the shared focus ring. | System controls contain a `FocusScope` and draw the ring from the `focus-*` tokens. | Testing backend: Tab through each screen and assert every element with role button / switch / checkbox / radio-button / tab / slider / combobox gets focus. Gap today: `Switch`, `Segmented`, `SideNavItem` have no `FocusScope`. |
| P10 | Messages never truncate; only values may elide with a tooltip. | Unchanged: `overflow: elide` only with `// value` (Astryx `maxLines` + `hasTruncateTooltip`). | Existing `elide_is_only_used_for_values`. Add: an elided value shows its full text in a `Tooltip`. |
| P11 | Direction is set once; components mirror themselves. | `Locale.rtl` + logical helpers inside every system component, so screens need no RTL branches. | Existing RTL tests; add a per-component mirrored-position test (phase 1). |

Rules not adopted: StyleX/Tailwind styling, `useLinkComponent()` and controlled React inputs are web
mechanics. The Slint equivalent of "controlled inputs" is already the launcher's convention: the
owner keeps the state and a callback reports the change (`Switch.toggled`, `Select.selected`).

## 2. Tokens

New file `ui/tokens.slint` with `export global Tokens`. Property names are the Astryx names without
the leading `--` (Slint identifiers allow hyphens: `Tokens.color-text-primary`,
`Tokens.spacing-0-5`). Values are physical pixels at scale 1; Slint applies the Windows DPI scale.
Astryx writes spacing and type in `rem` so they follow the browser font size; a Slint desktop app
has no such setting, so the px values are the 16 px-root equivalents.

Brand-only values that have no Astryx role (title bar, hero, radar, plate highlight, pills) move to a
second global `Art` in the same file, used only by artwork and the chrome.

### 2.1 Colour: surfaces and text

Astryx stacks surfaces body -> surface -> card -> popover. The launcher is dark-only, so each token
has one value (Astryx tokens carry a light and a dark value).

| Astryx token | Meaning | `Tokens` property | Generals Online value | From `Theme` |
| --- | --- | --- | --- | --- |
| `--color-background-body` | page ground | `color-background-body` | `#0B1114` | `ground` |
| `--color-background-surface` | panels on the page | `color-background-surface` | `#141C1F` | `panel` |
| `--color-background-card` | cards on a surface | `color-background-card` | `#1A2427` | `surface` |
| `--color-background-popover` | menus, popups, tooltips | `color-background-popover` | `#223034` | `panel-3` |
| `--color-background-muted` | recessed wells | `color-background-muted` | `#080D0F` | `topbar` |
| `--color-background-inverted` | inverted chip / tooltip | `color-background-inverted` | `#F2EDE0` | `text` |
| `--color-overlay` | modal scrim | `color-overlay` | `#05090B` @ 0.72 | **gap** (new) |
| `--color-overlay-hover` | hover tint | `color-overlay-hover` | `#E3BA6C` @ 0.08 | `tan-08` |
| `--color-overlay-pressed` | pressed tint | `color-overlay-pressed` | `#E3BA6C` @ 0.14 | `tan-14` |
| `--color-text-primary` | body and labels | `color-text-primary` | `#F2EDE0` (16.3:1 on body) | `text` |
| `--color-text-secondary` | supporting text | `color-text-secondary` | `#A9A396` (7.6:1) | `muted` |
| `--color-text-disabled` | disabled controls only | `color-text-disabled` | `#6F7A7C` (4.3:1) | `empty` |
| `--color-text-accent` | links, accent text | `color-text-accent` | `#E3BA6C` (10.4:1) | `tan` |
| `--color-icon-primary` / `-secondary` / `-accent` / `-disabled` | icons | same names | text / muted / tan / empty values | as text |
| `--color-on-dark` / `--color-on-light` | text on photos / light fills | same | `#F2EDE0` / `#0D151B` | `text` / `ink` |
| `--color-border` | hairlines, dividers | `color-border` | `#2C3B3F` | `line` |
| `--color-border-emphasized` | control boundaries | `color-border-emphasized` | `#5D7378` (3.45:1 on surface) | **gap**: inputs use `line` today (1.5:1, below the 3:1 WCAG non-text minimum) |
| `--color-track` | switch-off, progress track | `color-track` | `#2C3B3F` | `line` (the knob/fill carries the 3:1) |
| `--color-skeleton` | loading placeholder | `color-skeleton` | `#223034` | `panel-3` |
| `--color-shadow` | shadow colour | `color-shadow` | `#000000` @ 0.5 | gap |

`nav` (`#D9D3C5`) and `legal` (`#8F897C`) have no Astryx role: Astryx allows two content colours.
Proposal: `nav` -> `color-text-primary`, `legal` -> `color-text-secondary` (conflict C4).

### 2.2 Colour: accent and status

| Astryx token | Meaning | `Tokens` property | Value | From `Theme` |
| --- | --- | --- | --- | --- |
| `--color-accent` | primary fill, selection, focus | `color-accent` | `#E3BA6C` | `tan` |
| `--color-accent-muted` | pale accent fill | `color-accent-muted` | `#E3BA6C` @ 0.14 | `tan-14` |
| `--color-on-accent` | text on the accent (4.5:1+) | `color-on-accent` | `#0D151B` (10.1:1) | `ink` |
| *(none)* | accent hover / pressed edge | `color-accent-hover`, `color-accent-edge` | `#F7DB9C`, `#BF9048` | `sand`, `bronze` (brand, kept: C7, C8) |
| `--color-success` / `-muted` / `on-` | done, found | `color-success`, `color-success-muted`, `color-on-success` | `#7CC46D`, @ 0.14, `#0D151B` (8.8:1) | `green`, `green-14`, `ink` |
| `--color-text-success` / `icon-` / `border-` | success marks on a surface | same | `#7CC46D` (9.0:1) / same / `#3F8A37` | `green`, `green-dark` |
| `--color-error` / `on-error` | strong error fill | `color-error`, `color-on-error` | `#C9584A`, `#F2EDE0` (3.6:1, **fails**: lighten the fill until the contrast test passes, or use the muted form) | `danger` |
| `--color-error-muted` / `on-error-muted` | error banner | same | `#C9584A` @ 0.14, `#F1B2A6` | `danger-text` |
| `--color-text-error` / `icon-` / `border-` | invalid field, error text | same | `#F1B2A6` (10.6:1) / same / `#C9584A` (4.5:1) | `danger-text`, `danger` |
| `--color-warning` (+ muted, on, text, icon, border) | warnings | `color-warning*` | `#E8963A` (8.0:1), @ 0.14, `#0D151B` (7.8:1) | **gap** (new, orange so it does not read as the gold accent: C13) |
| `--color-info` (+ muted, on, text, icon, border) | neutral information | `color-info*` | `#8DB8D8` (9.0:1), @ 0.14, `#0D151B` | **gap** (new; today info notices use `muted`) |
| `--color-background-error-inverted` | destructive hover | `color-background-error-inverted` | `#C9302C` | `red` (caption close hover) |

Astryx also ships nine categorical colour families (blue ... yellow) for Token/Badge colours and
data visualisation; the launcher needs none of them now. If a Token needs a category colour later,
generate the family with `astryx theme palette generate` from a seed and copy the values.

Token pairs to test (`tests/design_tokens.rs`, phase 1): every `text-*` and `icon-*` on body,
surface and card >= 4.5:1; every `on-*` on its fill >= 4.5:1; `border-emphasized`, `focus-outline`
and `border-<status>` on surface >= 3:1. The test parses `ui/tokens.slint` with a regex (hex and
`.with-alpha`), blends alpha over the ground, and computes the WCAG ratio.

### 2.3 Spacing (4 px base)

| Astryx | `Tokens` | px | Astryx | `Tokens` | px |
| --- | --- | --- | --- | --- | --- |
| `--spacing-0` | `spacing-0` | 0 | `--spacing-6` | `spacing-6` | 24 |
| `--spacing-0-5` | `spacing-0-5` | 2 | `--spacing-7` | `spacing-7` | 28 |
| `--spacing-1` | `spacing-1` | 4 | `--spacing-8` | `spacing-8` | 32 |
| `--spacing-1-5` | `spacing-1-5` | 6 | `--spacing-9` | `spacing-9` | 36 |
| `--spacing-2` | `spacing-2` | 8 | `--spacing-10` | `spacing-10` | 40 |
| `--spacing-3` | `spacing-3` | 12 | `--spacing-11` | `spacing-11` | 44 |
| `--spacing-4` | `spacing-4` | 16 | `--spacing-12` | `spacing-12` | 48 |
| `--spacing-5` | `spacing-5` | 20 | | | |

Current paddings (`Plate.pad` 24, `gap` 12, GoButton 20/28) already sit on the scale; odd values
(10 px icon gaps, 6 px ghost pad) snap to 8 or 12 during migration.

### 2.4 Size, border, radius, focus

| Astryx | `Tokens` | Astryx default | Generals Online | Note |
| --- | --- | --- | --- | --- |
| `--size-element-sm` | `size-element-sm` | 28 | 28 | small icon buttons, chips row |
| `--size-element-md` | `size-element-md` | 32 | 32 | Options controls (today's `compact` and `Theme.pill-height`) |
| `--size-element-lg` | `size-element-lg` | 36 | 36 | wizard secondary actions |
| *(none)* | `size-element-xl` | — | 44 | brand addition: wizard primary, home buttons (today's default `GoButton`) |
| *(none)* | `size-element-hero` | — | 54 | brand addition: Play (today's `large`) |
| `--border-width` | `border-width` | 1 | 1 | outline button goes 1.5 -> 1 |
| `--radius-none` | `radius-none` | 0 | 0 | fixed |
| `--radius-inner` | `radius-inner` | 4 | 2 | tags (3 today) |
| `--radius-element` | `radius-element` | 8 | 4 | buttons, fields, rows (4 today) |
| `--radius-container` | `radius-container` | 12 | 8 | cards, popups (8 today) |
| `--radius-page` | `radius-page` | 28 | 14 | not used yet |
| `--radius-full` | `radius-full` | 9999 | 999 | pills, switch, progress (fixed) |
| `--focus-outline-width` | `focus-outline-width` | 2 | 2 | matches `GoButton` today |
| `--focus-outline-style` | — | solid | solid | Slint draws one style |
| `--focus-outline-color` | `focus-outline-color` | accent | `#F7DB9C` (`sand`) | brighter than the accent so it shows on a gold button |
| `--focus-outline-offset` | `focus-outline-offset` | 3 | 3 | matches `GoButton` today |

The radius column is Astryx's own mechanism: a theme multiplies the radius scale (none and full
stay fixed). A **multiplier of 0.5** reproduces the launcher's sharper 4 / 8 px corners exactly.
Concentric rule (Astryx): a rounded child inside a padded rounded parent gets
`max(0, parent radius - padding)`; a `Card` does not do it for its content.

### 2.5 Elevation

Astryx: pick the level by how far the surface sits from the page, one level per surface; a surface
that overlaps nothing is `none` or `low`.

| Astryx token | Use | `Tokens` | Slint value (one `drop-shadow` per element) |
| --- | --- | --- | --- |
| none | cards in the page, inline banners, buttons | — | no shadow; `Card` keeps the 1 px ring + 1 px top highlight of `Plate` (`Art.plate-ring`, `Art.plate-top`) |
| `--shadow-low` | raised card, pills on the hero | `shadow-low-blur` / `-offset` / `-color` | blur 8, y 2, `#000000` @ 0.4 |
| `--shadow-med` | popups, menus, select list, tooltip | `shadow-med-*` | blur 12, y 2, @ 0.5 (radar pill uses 14 / @ 0.6 today) |
| `--shadow-high` | modal dialogs (with scrim) | `shadow-high-*` | blur 24, y 8, @ 0.6 |
| `--shadow-inset-selected` (and hover/success/warning/error) | selection and state rings | `ring-selected`, `ring-hover`, `ring-<status>` | Slint has no inset shadow: a 2 px inner border `Rectangle`; selected = `#E3BA6C` @ 0.55 (`tan-ring`) |

Astryx shadows are two layers; Slint 1.18 draws one drop shadow per element, so each level keeps
only the large soft layer. The UI already uses `drop-shadow` in 10 places, including with the
software renderer; any new shadow is checked in a software-renderer capture (Windows 7 path).

### 2.6 Motion

| Astryx token | Default | `Tokens` | Generals Online (tempo 0.85) |
| --- | --- | --- | --- |
| `--duration-fast-min` / `fast` / `fast-max` | 130 / 175 / 230 ms | `duration-fast-min` ... | 110 / 150 / 195 ms |
| `--duration-medium-min` / `medium` / `medium-max` | 310 / 410 / 550 ms | `duration-medium*` | 265 / 350 / 470 ms |
| `--duration-slow-min` / `slow` / `slow-max` | 730 / 975 / 1300 ms | `duration-slow*` | 620 / 830 / 1105 ms |
| `--duration-exit` | = fast | `duration-exit` | 150 ms |
| `--ease-standard` / `--ease-entrance` / `--ease-move` | `cubic-bezier(0.24, 1, 0.4, 1)` | `ease-standard` ... (type `easing`) | same |
| `--ease-exit` | `cubic-bezier(0.3, 0, 0.6, 0.6)` | `ease-exit` | same |

Astryx themes scale every duration with `tempo` (0.75-1.5); **0.85 lands `duration-fast` on the
150 ms** the launcher already uses for hovers, so the visible change is the easing (Slint's default
`animate` easing is linear; Astryx decelerates). Rules taken: hovers and row highlights use the fast
band; panels and dialogs the medium band; tooltips, menus and hover cards may vanish without an exit
animation; an exit mirrors its entrance; nothing waits for an animation before it accepts input.

Reduced motion: Astryx components change at once when the OS asks for less motion. Slint 1.18 has
no reduced-motion query, so Rust reads the Windows setting (Accessibility > Visual effects >
Animation effects, `SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION)`, Windows Vista and later) and
sets `Theme.reduce-motion`; every `Theme.duration-*` then resolves to 0 ms. The winit backend does
not pass `WM_SETTINGCHANGE` on, so `window_ui::follow_animation_setting` reads the setting again
every 2 seconds and a change applies while the launcher runs. The radar sweep, the radar blips and
the live-dot pings are continuous decoration: they read `Theme.clock()`, which stands still under
reduced motion. Astryx exempts only busy indicators (Spinner, Skeleton) from tempo, not from the
user's setting.

Implemented: hovers and highlights use `duration-fast` (150 ms) or `duration-fast-min` (110 ms);
the home and the Options view, and each Options page when its tab is chosen, fade in over
`duration-medium-min` (265 ms) with an ease-out curve and accept input at once.

### 2.7 Typography

**Family.** Astryx's core stack is the system UI font; its bundled `neutral` and `stone` themes use
Figtree. The launcher uses **IBM Plex Sans Launcher** for every role (it was Noto Sans Launcher until 2026.11.1). Why not Figtree: the Astryx docs
make no statement about Figtree's script coverage (verified: the CLI only calls it "Figtree type"
in the theme list). That Figtree covers Latin only, with no Cyrillic and no Arabic, is an
**assumption** from the upstream font project, not from Astryx. The decisive fact is ours
(`docs/LOCALIZATION.md`, "Fonts"): Slint 1.18 does not fall back from one bundled family to another,
so any Latin-only family would hand Russian and Arabic to a system font. Code text (paths) stays in
the same family; no monospace font is bundled.

**Weights.** Astryx: normal 400, medium 500, semibold 600, bold 700. The bundle has 400, 600 and
700; `--font-weight-medium` maps to **600** unless a Medium file is added (open question Q3).

**Scale.** Astryx sizes are `round(14 x 1.2^step)` from a 14 px base; the launcher already uses
12 / 14 / 17 / 20 / 24 at its main steps, so the base and ratio are kept.

| Astryx token | px | `Tokens` | Today in the UI |
| --- | --- | --- | --- |
| `--font-size-xs` | 10 | `font-size-xs` | 10, 11 (tags, notice tag) |
| `--font-size-sm` | 12 | `font-size-sm` | 11.5, 12, 12.5 (hints, chips, section caps) |
| `--font-size-base` | 14 | `font-size-base` | 13, 13.5, 14, 14.5, 15 (13 is the most used size: 35 uses) |
| `--font-size-lg` | 17 | `font-size-lg` | 17 (large button) |
| `--font-size-xl` | 20 | `font-size-xl` | 20 |
| `--font-size-2xl` | 24 | `font-size-2xl` | 22, 24 (page titles) |
| `--font-size-3xl` | 29 | `font-size-3xl` | 30, 32 (wizard headline, Play) |
| `--font-size-4xl` / `5xl` | 35 / 42 | `font-size-4xl` / `5xl` | not used |

| Astryx role | size / weight | `Tokens` (size, weight) | Launcher use |
| --- | --- | --- | --- |
| `heading-1` | 24 / 600 | `text-heading-1-size`, `-weight` | screen title (Options page, wizard step title) |
| `heading-2` | 20 / 600 | `text-heading-2-*` | panel title |
| `heading-3` | 17 / 600 | `text-heading-3-*` | card title, game name |
| `heading-4` | 14 / 600 | `text-heading-4-*` | Options section title (C2) |
| `heading-5` | 12 / 600 | `text-heading-5-*` | small group label |
| `body` | 14 / 400 | `text-body-*` | all body copy, hints that are sentences |
| `large` | 17 / 600 | `text-large-*` | emphasised lead line |
| `label` | 14 / 500 -> 600 | `text-label-*` | control labels, button text, row labels |
| `supporting` | 12 / 400 | `text-supporting-*` | metadata, version, path notes, legal |
| `display-3` | 29 / 400 | `text-display-3-*` | wizard welcome headline, Play label (bold kept, C10) |

**Leading.** Astryx snaps line heights to a 4 px grid (`--text-*-leading`). Slint 1.18 `Text` has
no line-height property (assumption, verify); line height comes from the font metrics, fixed at
1.54 em by `build_fonts.py`. The leading tokens are therefore not ported; fixed-height boxes use
multiples of 4 px.

**Letter spacing.** Astryx has no tracking token and no caps role. `Theme.tracking()` (which drops
tracking for joined scripts) stays for the one brand role that keeps caps (C2).

## 3. Components

Proposed home: `ui/system/<name>.slint`, one Astryx name per component, so a designer or agent can
look up the Astryx spec by the same name. Every component reads only `Tokens`, mirrors itself with
`Locale`, sets an `accessible-role`, `accessible-label` and `accessible-enabled`, and handles focus.
States below always include: rest, hover, pressed, focus-visible, disabled.

### 3.1 Button
* **Astryx:** label, `variant` (primary, secondary, ghost, destructive), `size` (sm / md / lg, sm by
  far the most used in templates), icon, icon-only, loading, disabled, end content; role button.
* **Today:** `GoButton` (`ui/components/button.slint`): `kind` primary / outline / ghost, `large`,
  `compact`, icon; bevelled gold primary; ghost is a gold link with an arrow.
* **Build:** `Button { text; variant: primary|secondary|ghost|destructive; size: sm|md|lg|xl|hero;
  icon; end-icon; loading; enabled; clicked() }`. outline -> secondary; the arrow ghost ->
  `Link { standalone: true }` (3.17). Loading shows a `Spinner` and keeps the width.
* **Kept on purpose:** the bronze bevel and 1 px press on primary; sand hover; bold label (C8, C10).

### 3.2 IconButton
* **Astryx:** square icon-only Button; label required (accessible name), optional tooltip.
* **Today:** caption buttons (`window.slint`), cogs and menu triggers inside screens.
* **Build:** `IconButton { icon; label; variant; size; tooltip: bool; clicked() }`; label becomes the
  tooltip text when `tooltip` is true. Caption buttons stay in `window.slint` (window chrome, 46 px).

### 3.3 Switch
* **Astryx:** on/off for one setting with immediate effect; label and label position, size,
  disabled, status + status message, busy; role switch.
* **Today:** `Switch` 36 x 20, gold on, grey off, knob mirrors; no keyboard focus.
* **Build:** `Switch { checked; label; enabled; busy; toggled(bool) }` plus `FocusScope` (Space
  toggles) and the focus ring. Off track `color-track`, knob `color-icon-secondary`.

### 3.4 Checkbox
* **Astryx:** `CheckboxInput`: checked / unchecked / indeterminate, label, description, read-only,
  loading, status, disabled reason; role checkbox. `CheckboxList` for a group.
* **Today:** `Checkbox` in `field.slint` (focusable, gold box).
* **Build:** `Checkbox { checked; indeterminate; text; description; enabled; toggled(bool) }`.

### 3.5 Radio group
* **Astryx:** `RadioList` (label, value, orientation, disabled, status) of `RadioListItem`s; role
  radio-group / radio-button; arrow keys move.
* **Today:** language cards and anti-cheat cards in `installer.slint` act as radio buttons (roles
  `radio-group` / `radio-button`), drawn as cards.
* **Build:** `RadioList { label; index; changed(int) }` + `RadioItem` for plain lists, and
  `SelectableCard` (3.8) for card-shaped choices. Arrow keys swap left/right under `Locale.rtl`.

### 3.6 Badge, StatusDot, Token
* **Astryx Badge:** small inline label with `variant` (neutral, info, success, warning, error and
  category colours) and optional icon; reserved for **counts and enumerated states**.
* **Astryx StatusDot:** fixed-size coloured dot with a label, optional pulse; status beside a label.
* **Astryx Token:** chip for an entity or metadata, `size`, `color`, icon, removable/clickable.
* **Today:** `StatusPill` (tone green/tan/muted/danger), `NoticeTag` (uppercase), `Tag` (bordered),
  installer `Chip` (green "Recommended"), the "Detected" chip, the "Skipped" chip, the "Admin" badge
  with shield, `LiveDot`.
* **Build:** `Badge { text; variant: neutral|info|success|warning|error; icon }` (20 px, radius full,
  `font-size-sm` 600), `StatusDot { variant; label; pulsing }` (8 px dot + label; `LiveDot` becomes
  `pulsing: true`), `Token { text; color: neutral|accent|success; icon; size: sm|md }` (20/24 px,
  radius inner). Mapping in conflict C1.

### 3.7 Card
* **Astryx:** generic container: padding, `variant` (default, muted, transparent, colours),
  elevation (none by default), border, radius; for widgets, galleries, settings groups, hard
  boundaries.
* **Today:** `Plate` (`surface.slint`): gradient panel, 1 px ring, top highlight, accent and
  interactive flags; used for most installer blocks and home widgets.
* **Build:** `Card { padding: spacing token; variant: default|muted|transparent; elevation:
  none|low; @children }`. The gradient and top highlight stay as the `default` look (brand).
  Interactive plates become `SelectableCard` or `ClickableCard`.

### 3.8 SelectableCard / ClickableCard
* **Astryx:** card with a hidden checkbox/radio, inset accent ring when selected; clickable card for
  navigation.
* **Today:** `LanguageCard`, `AntiCheatCard`, `GameCard`, folder cards (gold border + faint gold tint
  when picked).
* **Build:** `SelectableCard { selected; label; description; enabled; role: radio|checkbox;
  picked() }`: selected = `ring-selected` + `color-accent-muted` @ low alpha; focusable.

### 3.9 List and Item
* **Astryx:** `List` (density, dividers, header, edge treatment) of `Item`s (label, description,
  start/end content, selected, click/href). Rows 32-40 px recommended.
* **Today:** `SettingRow`, `KeyValue`, installer `StepRow`, `SwitchRow`, `ReadyLine`, `MenuItem`.
* **Build:** `List { dividers: bool; density: compact|normal }` and `Item { label; description;
  selected; enabled; clicked() }` with `@children` as end content (the control). `SettingRow` and
  `SwitchRow` become `Item`s; `KeyValue` becomes `MetadataList` / `MetadataItem` (read-only pairs).

### 3.10 Table (brief)
* **Astryx:** data-driven rows/columns, density, dividers, striping, hover.
* **Today:** none. Diagnostics lines in Options are the nearest case.
* **Build:** not now; use `List` + `MetadataList` until a real multi-column table appears.

### 3.11 Menu (DropdownMenu)
* **Astryx:** trigger + popover list of actions, groups, dividers, check/radio items, submenus.
* **Today:** `ClientMenu` (home), `GameMenu` + `MenuItem` (installer), the Options popup (`PopupWindow`).
* **Build:** `DropdownMenu { items: [MenuEntry]; open; selected(int) }` on a `PopupWindow`,
  `color-background-popover`, `shadow-med`, radius container, items 32 px, opens at the trigger's
  start edge (end edge under RTL). No exit animation (Astryx rule).

### 3.12 Dialog and AlertDialog
* **Astryx Dialog:** modal (or inline) surface: purpose, width, max height, padding, labelled by
  its title. **AlertDialog:** title, description, cancel and action labels, action variant
  (destructive), loading action; for irreversible actions.
* **Today:** the Options prompts and the installer cancel confirmation (custom popups).
* **Build:** `Dialog { title; @children; footer slot }` and `AlertDialog { title; description;
  cancel-text; action-text; destructive; confirmed(); cancelled() }` on a `PopupWindow`
  (`close-policy: no-auto-close`), scrim `color-overlay`, `shadow-high`, Esc = cancel, focus starts
  on the safe action. Window-modal only (the window has a fixed size).

### 3.13 Banner (and Toast)
* **Astryx Banner:** status (info, success, warning, error), title, description, icon, dismissable,
  actions, collapsible; inline in the page or form. **Toast:** transient, auto-hides, pauses on
  hover/focus.
* **Today:** `NoticeArea` (home: tone, icon, title, body, action), `ErrorPlate` (installer),
  `LauncherUpdateNotice`.
* **Build:** `Banner { status; title; body; action-text; dismissable; action(); dismissed() }`
  using the `-muted` fill and `on-<status>-muted` text. `Toast` only if a transient confirmation is
  wanted (none today).

### 3.14 Tooltip
* **Astryx:** hover/focus label, placement, delay; non-interactive.
* **Today:** `RailTip` (home rail: title + detail).
* **Build:** `Tooltip { text; detail; placement: start|end|top|bottom }`, popover colours,
  `shadow-med`, shows on hover and on keyboard focus, no exit animation; also used by elided values
  (P10) and `IconButton`.

### 3.15 Tabs
* **Astryx:** `TabList` (value, size, divider, overflow) of `Tab` (label, icon, end content);
  roving tab index, arrow keys.
* **Today:** `HeaderTab` / `TabBar` (home), `SideNavItem` (Options sidebar: icon, current, dirty dot).
* **Build:** `TabList { index; changed(int) }` + `Tab { text; icon; current; badge-dot }`; the
  Options sidebar stays a vertical `SideNav` with `SideNavItem` (Astryx has `SideNav`/`SideNavItem`),
  made focusable.

### 3.16 SegmentedControl
* **Astryx:** single choice among a few options, connected segments, label, size, disabled.
* **Today:** `Segmented` (`nav.slint`), mirrors with an index map; not focusable.
* **Build:** rename to `SegmentedControl { label; options; index; changed(int) }`, role radio-group,
  arrow keys, focus ring.

### 3.17 Link
* **Astryx:** inline or standalone anchor, external indicator, disabled.
* **Today:** ghost `GoButton` with arrow, `ExpandLink` (installer).
* **Build:** `Link { text; standalone; external; clicked() }`, `color-text-accent`, hover
  `color-accent-hover`; external links open the browser from Rust.

### 3.18 TextInput, NumberInput, Field
* **Astryx TextInput:** label, value, type, size, status, start icon, clear, read-only, placeholder.
  **NumberInput:** steppers, unit. **Field:** wraps any control with label, description, status
  message (`FieldStatus`).
* **Today:** `Field` (`field.slint`, `invalid` flag), installer `TextBox`, `NumberBox` (suffix).
* **Build:** `TextInput { text; placeholder; status: none|error|warning; size; edited; accepted }`,
  `NumberInput { text; suffix; ... }`, `Field { label; description; status-text; @children }`.
  Border `color-border-emphasized`, focus = accent border + ring, error = `border-error`.

### 3.19 Select
* **Astryx:** `Selector`: options, placeholder, trigger variant (input, secondary, ghost), size,
  status, searchable, multiple.
* **Today:** `Select` (`field.slint`, popup list).
* **Build:** `Selector { options; index; size; enabled; selected(int) }`; single choice only;
  list uses the `DropdownMenu` look. The chosen value may elide (`// value`).

### 3.20 ProgressBar and Spinner
* **Astryx ProgressBar:** determinate / indeterminate, label, value label, variant. **Spinner:**
  sizes sm / md / lg / xl, label.
* **Today:** `ProgressBar` (green fill, round), `ProgressButton` (home: progress inside the play bar).
* **Build:** `ProgressBar { value; indeterminate; label; variant: accent|success }` (track
  `color-track`, role progress-indicator), `Spinner { size; label }`. Under reduced motion a
  determinate fill jumps to its value (Astryx rule).

### 3.21 Avatar (brief)
* **Astryx:** image or initials, size, shape, status dot.
* **Today:** none (no user accounts in the launcher). Not built.

### 3.22 Heading and Text
* **Astryx:** `Heading` (level 1-6, display type, accessibility level, truncation), `Text` (type:
  body, large, label, supporting, code, display; colour; weight; max lines).
* **Today:** raw `Text` with literal sizes and weights everywhere.
* **Build:** `Heading { text; level; color }` and `Label { text; type: body|large|label|supporting|
  display-3; color: primary|secondary|accent|<status>; wrap }` (Slint already has `Text`, so the
  wrapper takes another name). Both default to `horizontal-alignment: Locale.start`. Slint maps
  heading semantics to `accessible-role: text`; the level is visual only.

### 3.23 Divider
* **Astryx:** horizontal / vertical line, optional label, full bleed.
* **Today:** `Divider` in `launcher.slint`, hairlines inside `Section` and `SettingRow`.
* **Build:** `Divider { vertical: bool; label }`, `color-border`, 1 px.

### 3.24 Stack, Layout, Section
* **Astryx:** `Stack` (direction, gap step, alignment, padding), `Layout` (header, start, content,
  end, footer; padding reaches every slot; dividers), `Section` (padded region, no border),
  `FormLayout`, `Center`, `Grid`.
* **Today:** Slint `HorizontalLayout` / `VerticalLayout`, `StartBox`, settings `Section`.
* **Build:** no `Stack` wrapper (Slint layouts already are one; their `spacing`/`padding` must use
  spacing tokens). `ScreenLayout { header; content; footer }` for the installer and Options, with
  one padding token shared by all slots and dividers at full bleed. `Section { title; note;
  @children }` without border (C2 for the title). `StartBox` stays (logical start alignment).

### 3.25 Stepper and EmptyState (pattern components)
* **Astryx Stepper / Step:** ordered steps, horizontal or vertical, status per step (upcoming,
  current, done), optional click. **EmptyState:** icon, title, description, actions, compact.
* **Today:** `StepItem` (`nav.slint`: number badge + label, 3 states); `DashedBox` and the `empty`
  colour for "nothing here".
* **Build:** `Stepper { steps; current }` vertical in the wizard rail (done = green check,
  current = gold, upcoming = secondary), `EmptyState { icon; title; description; action-text }`.

## 4. Patterns

**Forms and settings (Options).** Astryx: a settings group is a `Section` with rows, not a card per
setting; label column and control column (`FormLayout` horizontal-with-labels); one control size per
row; commit actions pinned in a footer (`LayoutFooter`) so they stay reachable while the body
scrolls. The Options screen already matches this (flat sections, rows that grow with their hint,
an Apply/Reset bar). Changes: rows become `Item`, the bar becomes the `ScreenLayout` footer with
one primary (Apply) and a secondary (Reset), the hint uses `supporting` type in the secondary colour
only when it is metadata (a sentence stays `body`, Astryx: demote by colour, not size).

**Wizard (installer).** Astryx has `Stepper` + the layout rule "one primary action per region" and
pinned header/footer. Shape: rail with a vertical `Stepper`, a content region with `heading-1` and
one lead sentence, a footer with Back (secondary, start edge), Cancel (ghost) and one primary
(Continue / Install, end edge). Choice steps (language, anti-cheat, games) use `SelectableCard`s in
a radio group; the Ready step is a `List` of `Item`s (records as rows), not plates.

**Empty states.** `EmptyState` replaces ad-hoc dashed boxes and the `empty` grey: title in primary,
description in secondary (Astryx forbids the disabled colour for content), one action at most
("Browse...", "Retry").

**Lists.** Records render as rows edge to edge with dividers, 32-40 px tall, one content line per
region (labels align on one start line, hover backgrounds bleed to the edge). Metadata rows (paths,
versions) use `MetadataList`; values may elide with a tooltip.

**Dialogs.** Interruptions only: confirm a destructive action (`AlertDialog`, action variant
destructive, focus on Cancel), or a short form (`Dialog`). Scrim + `shadow-high`; Esc cancels.

**Notifications.** Persistent page state (patch missing, update available, anti-cheat not
installed) = inline `Banner` in the notice area, one per condition, the most severe first. Live
status (servers, lobbies) = `StatusDot` + text. A transient "applied" confirmation would be a
`Toast`; none is planned.

**Right-to-left.** Astryx derives direction from the locale, sets it once, and every component
mirrors by itself: logical properties for layout, one glyph mirrored by CSS for directional icons
(no left/right name swap), arrow keys swap, overlays open on the mirrored side, plus a pseudo-locale
(`⟦…⟧` with accented letters) to catch hard-coded and over-long strings. The launcher already does
the same by hand (`Locale.rtl` from `Language::is_rtl`, `Locale.start/end`, `start-x/end-x`,
`left/right`, `pack-start/pack-end`, `from-left`, `IconLabel`, `StartBox`), because Slint has no
automatic mirroring. Differences and takeaways:

| Astryx | Launcher today | Proposal |
| --- | --- | --- |
| Components mirror themselves; app code has no direction branches. | Screens contain `if Locale.rtl` twins (rows written twice, conditional icons). | Move every twin into a system component (`IconLabel`, `Item`, `ScreenLayout` footer, `Toolbar`); screens stop reading `Locale.rtl`. Scan: `Locale.rtl` only in `ui/system/**` and `locale.slint`. |
| Mirror a directional glyph, never swap names. | `Icon` swaps `arrow-right`/`arrow-left`/`undo` by name, inside `Icon` only. | Keep (centralised, same result); switch to a mirrored transform if Slint 1.18 `Image` supports a negative horizontal scale (to verify). |
| Arrow keys follow direction. | The slider mirrors; radio cards and segmented control have no arrow keys yet. | Every keyboard-navigable group swaps Left/Right under `Locale.rtl`. |
| Overlays open on the mirrored side. | `Select` popup and menus: check per component. | `DropdownMenu`, `Tooltip` place by logical side. |
| Pseudo-locale for testing. | German is the long-text check; Arabic the RTL check. | Optional `xx` pseudo catalog generated by `i18n_extract` (accented, +40 % length) used only by layout tests. |
| Bidi isolation not covered. | LRI/PDI rule and `catalogs_have_no_stray_bidi_controls`. | Keep ours; it goes beyond Astryx. |

## 5. Conflicts with current choices

| # | Conflict | Recommendation |
| --- | --- | --- |
| C1 | Astryx: Badge only for counts and enumerated states, StatusDot/Token for status and metadata. Launcher: status chips "Detected", "Recommended", "Skipped", "Admin", "New", `StatusPill`, `NoticeTag`. | "Skipped" and "New" are enumerated states -> `Badge` (neutral / info). "Detected" and "Recommended" are metadata about a choice -> `Token` (accent / success colour) placed in the card's description line, not floating. "Admin" (needs administrator rights) -> `Token` with the shield icon, warning colour. Live counters and server state -> `StatusDot` + text. `NoticeTag` -> `Badge`. |
| C2 | Tracked uppercase labels (`Section` title 12 px + 1.4 px tracking, `NoticeTag`). Astryx has no caps role; hierarchy by weight and colour; tracking already has to be dropped for Arabic. | Section titles -> `heading-5` (12 / 600) sentence case in `color-text-secondary`: same size, no caps, no tracking, and it reads the same in every script. Keep tracked caps only if the brand owner wants one eyebrow style (Q2). |
| C3 | Plates as page structure in the installer (one plate per block, plates on the Review step); Astryx: "card soup", cards inside cards. | Choice cards stay cards (`SelectableCard`). Review/Ready and settings content become `Section` + `List` rows. The home panel widgets (patch notes, client card) stay `Card`s: they are self-contained widgets. |
| C4 | Five text colours (`text`, `nav`, `muted`, `legal`, `empty`); Astryx allows primary and secondary for content, disabled only for disabled controls. | `nav` -> primary, `legal` -> secondary, `empty` -> disabled for controls only; empty-state copy uses secondary. |
| C5 | Control heights 44 / 54 (wizard, home) vs Astryx 28 / 32 / 36. | Options and menus on `md` 32; wizard footer: secondary `lg` 36, primary `xl` 44; Play `hero` 54. One size per row (P7). |
| C6 | Radius 4 / 8 vs Astryx 8 / 12. | Theme radius multiplier 0.5 (Astryx mechanism): no visible change. |
| C7 | Gold hover tints and sand hover on the primary; Astryx uses a neutral overlay tint. | Keep gold (`color-overlay-hover` = tan @ 0.08) and `color-accent-hover`: brand. |
| C8 | Bevelled primary with a 1 px press; Astryx buttons are flat. | Keep, but only inside `Button` (no other component bevels). |
| C9 | 1.5 px outline border; Astryx 1 px. | 1 px; the secondary button gains `color-border-emphasized` contrast instead. |
| C10 | Bold 700 for most labels (60 uses) vs Astryx semibold 600 (medium 500 for labels). | Labels and buttons 600; 700 kept for the Play label and the wizard headline. |
| C11 | Font: Noto Sans Launcher vs Figtree / system stack. | Keep Noto (2.7). |
| C12 | Focus: `Switch`, `Segmented`, `SideNavItem`, cards without keyboard focus; Astryx: every control focusable with one ring. | Fix in phase 1 (P9). |
| C13 | Accent gold is close to Astryx's yellow warning; Astryx: do not mix accent and status colours. | Warning moves to orange `#E8963A`; gold means "choice / primary" only; green means done/found (unchanged). |
| C14 | Input borders `#2C3B3F` at 1.5:1; Astryx `border-emphasized` for control edges (WCAG 3:1). | `color-border-emphasized` `#5D7378` for inputs, selects, checkboxes, secondary buttons. Visible change; screenshot review. |

## 6. Migration plan

Each phase is its own work unit and commit series; English, German and Russian screenshots may only
change where the phase says so, and every phase keeps `cargo test` green.

**Phase 1: tokens and core components.**
1. `ui/tokens.slint` with `Tokens` and `Art`; `Theme` re-exports the old names from `Tokens` so
   nothing moves (step check: `cargo run --example capture` in all four languages is
   pixel-identical to the commit before).
2. `ui/system/`: Button, IconButton, Switch, Checkbox, RadioList/RadioItem, SelectableCard, Badge,
   StatusDot, Token, Card, List/Item, MetadataList, Divider, Heading, Label, Link, Tooltip,
   ProgressBar, Spinner, Banner, Dialog/AlertDialog, DropdownMenu, Selector, TextInput,
   NumberInput, Field, SegmentedControl, TabList/Tab, Stepper, EmptyState, ScreenLayout, Section.
3. Tests: `tests/design_tokens.rs` (contrast pairs of 2.2; a scan that no `#RRGGBB` and no literal
   `font-size` exist outside `tokens.slint` and `// art` lines, starting as a ratchet that counts
   today's literals and may only go down); `tests/system_components.rs` (testing backend: each
   component's role, label, enabled state, keyboard activation, focus ring visible on focus, and
   mirrored positions with `Locale.rtl`); `Tokens.reduce-motion` sets every duration to 0.
4. A gallery fixture in `examples/capture.rs` (every component, every state, `en` and `ar`) for
   screenshot review; one capture with the software renderer (Windows 7 path) and a 32-bit
   (`i686-pc-windows-msvc`) build in CI or by hand.

**Phase 2: installer.** Stepper in the rail; `ScreenLayout` with one primary in the footer;
language / anti-cheat / game cards -> `SelectableCard` with arrow keys; chips -> Badge / Token (C1);
Review and Ready -> `Section` + `List`; `ErrorPlate` -> `Banner` (error). Checks:
`tests/it/installer_chrome.rs` and `tests/slow/installer_flow.rs` pass with the same roles and labels
(radio-button cards, "Detected" as description); new `installer_layout` test like
`every_home_state_fits_in_every_language` (every step, four languages, texts inside their region,
no overlap, at most one primary); the raw-hex ratchet for `installer.slint` reaches 0; screenshots
of every step in `en` and `ar` reviewed.

**Phase 3: launcher home.** `NoticeArea` -> `Banner` list; live pill / counters -> `StatusDot` +
`Token`; `HeaderTab`/`TabBar` -> `TabList`; `RailTip` -> `Tooltip`; patch notes and client card ->
`Card` (none elevation), `ClientMenu` -> `DropdownMenu`; play bar keeps the `hero` button and the
bevel. Radar and key art stay `Art`, with reduced motion stopping the sweep. Checks:
`tests/slow/home_layout.rs` and `tests/it/home_chrome.rs` unchanged and passing; ratchet for
`launcher.slint` reaches 0 outside `// art`; home captures of every `home_fixture` state.

**Phase 4: Options.** `SettingRow` -> `Item` (+ `Field` for inputs), section titles per C2,
`Select` -> `Selector`, `NumberBox` -> `NumberInput`, `Segmented` -> `SegmentedControl`,
`SideNavItem` focusable, prompts -> `Dialog` / `AlertDialog`, Apply/Reset -> `ScreenLayout` footer.
Checks: `tests/options_controls.rs` (clicks at mirrored positions still hit), new test that every
row's controls share one height and every label starts on one line, Tab reaches every control;
captures of every Options page in four languages.

After phase 4 the old `Theme` aliases and `ui/components/` are removed and the ratchets become hard
zero checks.

## 7. Open questions

* **Q1.** Snap the 13 px body text (the most used size) to 14 (`body`) or 12 (`supporting`) per
  role, as the scale requires? It changes most screenshots.
* **Q2.** Drop tracked uppercase section labels (C2) entirely, or keep one brand "eyebrow" style?
* **Q3.** Bundle a Noto Sans Launcher Medium (500) for the `label` role, or map 500 to 600?
* **Q4.** Accept the visible changes of C14 (stronger input borders) and C13 (orange warning)?
* **Q5.** Install `@astryxdesign/core` in the scratch project to read the full component specs
  (exact sizes, states and keyboard behaviour) before phase 1?
