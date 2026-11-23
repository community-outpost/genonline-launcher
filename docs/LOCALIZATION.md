# Localization

The launcher is available in English, German, Russian and Arabic. English is the source language:
the message id of every text is its English wording, so English needs no catalog.

| Language | Code | Status |
| --- | --- | --- |
| English | `en` | source |
| German | `de` | reviewed (carried over from the earlier inline German texts) |
| Russian | `ru` | **machine-drafted, needs native review** |
| Arabic | `ar` | **machine-drafted, needs native review**; the whole UI is mirrored right to left (see "Right-to-left") |

The first run uses the Windows UI language (`GetUserDefaultUILanguage`) when it is one of these,
else English. The choice is made on the Welcome page of setup and can be changed later in
Options > Content & plugins > Language (it applies at once and is saved in `launcher-ui.json`; the
stored value is the language name: `"English"`, `"German"`, `"Russian"`, `"Arabic"`).

## One catalog for both sides

There is one gettext catalog per language, `i18n/<code>/LC_MESSAGES/generals-online-prototype.po`
(the domain is the crate name; `i18n/generals-online-prototype.pot` is the template).

* **Slint** (`ui/**/*.slint`): `@tr("English text")`, with `{}` placeholders filled in order
  (`@tr("Step {} of 4", root.stage + 1)`) and plurals as `@tr("open lobby" | "open lobbies" % n)`.
  `build.rs` bundles the catalogs with `CompilerConfiguration::with_bundled_translations("i18n")`
  (no component-name context, so ids are shared with Rust), and the language is switched at runtime
  with `slint::select_bundled_translation("de" | "ru" | "ar" | "")` (`Language::select_for_slint`).
* **Rust** (`src/**/*.rs`): `tr!` and `ntr!` from `src/i18n.rs`. `build.rs` parses the same `.po`
  files (with `rspolib`, a library Slint's compiler already uses) into static tables in
  `$OUT_DIR/catalog.rs`; no `msgfmt` is needed. Placeholders are named:

  ```rust
  tr!(language, "Play")                                  // &'static str
  tr!(language, "{name} is missing", name)               // String; `name = expr` also works
  tr!(language, "service" => "Unavailable")              // with a context, for equal English texts
  ntr!(language, "{n} file", "{n} files", count)         // plural, {n} is filled in
  ```

  A missing translation falls back to the English text. Number formatting is separate:
  `Language::decimal_comma` and `Language::group_separator` (German `1.234`, `17,6`; Russian
  `1 234`, `17,6`; Arabic keeps Western digits and `1,234`).

Why this and not `gettext-rs`/`gettext`: they need runtime `.mo` loading or a C library, and two
catalogs for one UI would drift apart. One `.po` per language keeps translators on a single file.

## Adding or changing a text

1. Write the English text in the code (`@tr(...)` or `tr!`). Never build a sentence from pieces:
   one message per sentence, placeholders for the values.
2. Refresh the catalogs:

   ```text
   cargo run --example i18n_extract
   ```

   It scans `src/**/*.rs` and `ui/**/*.slint`, rewrites the `.pot` template and merges it into the
   three `.po` files (translations are kept, new texts get an empty `msgstr`, unused ones are
   dropped). `-- --check` only reports what is out of date. The scanner is
   `tests/it/common/i18n_scan.rs`; `slint-tr-extractor` produces the same message ids for the `.slint`
   files but cannot read the Rust side, so it is not used.
3. Fill in the empty `msgstr` entries in every language (plurals need one `msgstr[n]` per form of
   the language: 2 for German, 3 for Russian, 6 for Arabic).
4. `cargo test --test i18n_catalog` must pass. It fails when a text used in the code has no
   translation in `de`, `ru` or `ar`, when a `.po`/`.pot` is out of date, when a translation changes
   the placeholders of the English text, when a translation is still the English text (unless the
   id is in the allow-list for product names in the test), and when a plural rule in
   `Language::plural_form` differs from the `Plural-Forms` header.

Texts that are not translated on purpose: product names (Generals Online, Zero Hour, Command &
Conquer, Easy Anti-Cheat, Community Patch, Control Bar Pro), file names and technical terms (MSAA,
FPS, DNS, NAT, ICMP), messages that come from outside the launcher (the English error text of the
update helper and of the operating system is shown after a translated lead-in), and the window title.

## Needs native review

The Russian and Arabic catalogs were drafted by a machine in a short gaming-launcher register and
have not been checked by native speakers. Their header says so (`MACHINE-DRAFTED, NEEDS NATIVE
REVIEW`, and a test keeps it there until someone removes it on purpose). Please check in
particular: the plural forms of Russian counters, the Arabic plurals (several are written so that
they need no number agreement), gender and tone of the imperative buttons, and the choice of
"Патч/Ремонт" versus "Восстановление" and "الباتش" versus "التحديث".

## Right-to-left (Arabic)

When the language is Arabic the whole UI reads right to left, like a native RTL app, and it flips
the moment the language changes (no restart). `Language::is_rtl` feeds the Slint global `Locale.rtl`
(`ui/locale.slint`), which `refresh` in `src/main.rs` (and `examples/capture.rs`) sets next to
`Theme.joined-script` every time the language is applied. Every other language keeps the layout it
always had: the English, German and Russian screenshots are pixel-identical to the ones before the
mirroring (the one exception is the clock in the `troubleshooting-results` fixture).

What mirrors: the setup wizard (rail, header, footer, plates, step badges), the home (tab bar,
Discord and Options in the title bar, the 320 px panel moving to the end edge with the radar to the
start edge, logo, live pill, the three status rows, the notice area with its icon, text, button and
scroll bar, the sandbox data folder, patch notes card, update pill, play bar, client card and its
menu, progress fill), Options (sidebar, title row, every row, slider
direction, number box suffix, scroll thumb, Apply/Reset bar, prompts) and every dialog. What stays:
the window controls (always top right: the two title-bar labels trade places around them), the
logo, radar, world map and poster images, the play triangle and the other pictograms (refresh,
check, chevrons), numbers, paths and product names.

### Writing RTL-safe UI

Slint has no automatic mirroring, so a screen is written in logical terms ("start" is the left
edge in English and the right edge in Arabic). The helpers, all in `ui/locale.slint` unless noted:

| Need | Write |
| --- | --- |
| Text alignment | `horizontal-alignment: Locale.start` / `Locale.end` (centred text stays centred) |
| Explicit `x` | `x: Locale.start-x(offset, self.width, parent.width)` or `Locale.end-x(...)` |
| Padding | `padding-left: Locale.left(start, end)`, `padding-right: Locale.right(start, end)` |
| Layout alignment | `alignment: Locale.pack-start` / `Locale.pack-end` |
| A position along a track | `Locale.from-left(fraction)` (the slider) |
| A direction arrow | `Icon { name: "arrow-right"; }` turns into the left arrow; `arrow-left` and `undo` turn too |
| Icon beside a label | `IconLabel` (`ui/components/iconlabel.slint`) |
| Paragraph or control at the start edge, at most N wide | `StartBox { max: ...; }` |
| Gradients that fade towards a side | `@linear-gradient(Locale.rtl ? 270deg : 90deg, ...)` |

`HorizontalLayout` cannot reverse its children, so a row whose order matters has three forms:

* a conditional child on either side of the one that stays (`if !Locale.rtl: Icon {...}` before the
  text, `if Locale.rtl: Icon {...}` after it: `IconLabel`, `IconLine`);
* an index map in a `for`, when the children come from a list
  (`property <int> i: Locale.rtl ? n - 1 - pos : pos;`: `Segmented`, the folder cards);
* the row written twice (`if !Locale.rtl: HorizontalLayout {...} if Locale.rtl: HorizontalLayout {...}`
  with the children reversed and `alignment` swapped): the button rows of Options, the live pill,
  the two plates of Review.

The English branch must stay the plain layout it was, so that nothing moves in the other languages.

Slint limits worth knowing (all met on the way):

* `FlexboxLayout` can reverse a row (`flex-direction: row-reverse`) but it was **not** used: it
  forbids `y` on its children, rounds positions to whole pixels (icons and labels moved by half a
  pixel in every language), and any wrapping text inside it is a binding loop (a flexbox needs the
  height for a given width from the same cache that gives the width).
* A `Text` (or any item) in a plain `Rectangle` without a size is as large as its content and
  centred, not as large as the parent: give wrapping text `width` and `height`.
* `preferred-height` of a wrapping `Text` read from outside is not the height of the laid-out text:
  keep wrapping text in a real layout (a one-child `HorizontalLayout` measures it correctly, a
  `VerticalLayout` does not) and read the layout's `preferred-height`.
* `TextHorizontalAlignment.start` follows the direction of the text itself (an English path in an
  Arabic row would stay on the left), so the UI uses `Locale.start` instead.
* An element inside an `if` is not visible by id from outside it; hidden twin `Text` elements
  measure widths that two branches need.

### Bidirectional text

Slint and the shaper apply the Unicode bidi algorithm, so Arabic text with a few Latin words reads
right when the Latin runs are plain words. Runs that end or start with punctuation, numbers with a
unit and file names need an isolate. The rule is: **left-to-right runs inside an Arabic message are
wrapped in LRI ... PDI (U+2066 ... U+2069); the left/right marks (U+200E, U+200F, U+061C), embeddings
and overrides are not used.**

* Values substituted into placeholders: `tr!` and `ntr!` wrap every value that is left-to-right text
  (letters or digits and nothing Arabic) with `Language::isolate`, so a path, a version or a file
  name keeps its order. Text that is built with `format!` or handed to a Slint `@tr("... {}", x)`
  placeholder must call `language.isolate(value)` itself (see `text::exe_pill`, `patch_pill`,
  `storage_note` and the patch notes release in `src/main.rs`).
* A message that *starts* with a Latin run and goes on in Arabic (`Community Patch: {}`, `Zero Hour (...)`,
  `Easy Anti-Cheat ...`) would get a left-to-right base direction and read in the wrong order, so
  that leading run is isolated too (the first strong character outside an isolate sets the
  direction): `Easy Anti-Cheat is not installed` and `The Community Patch is missing...` of the home
  notices. `text::patch_value` isolates the version of the Community patch row (`1.0.1`), and the
  launch failure notice keeps the operating system text after its translated lead-in.
* Fixed runs in the Arabic catalog, only where the algorithm gets them wrong: `Visual C++`,
  `Microsoft Visual C++`, the product title `Command & Conquer: Generals - Zero Hour`, `.exe` (the
  leading dot would jump to the other side), `Generals.exe`, `W3DZH.big`, the example path and the
  `{percent}%` of the progress texts. Runs that read right as they are (`Zero Hour`, `Generals
  Online`, `DNS`) are left alone.
* `tests/i18n_catalog.rs` (`catalogs_have_no_stray_bidi_controls`) fails on any other bidi control,
  on an unpaired or nested isolate, and on an isolate around Arabic text.

LRI and PDI are default-ignorable: the text stack shapes them to nothing (no box, no width). The
software renderer was checked on every Arabic screenshot. The GPU renderer (FemtoVG) lays text out
with the same code, but it was not run for this change (that would open a window), so check one
Arabic screen on a real run before shipping.

### Checking a change

`cargo run --example capture -- <empty dir> -ar` renders every Arabic screenshot (the name filters
after the directory also select the other languages), and the English ones must not move: compare
them with a capture of the commit before. `tests/options_controls.rs` repeats the slider, check
box and Back clicks with `Locale.rtl` on, at the mirrored positions, and `tests/home_chrome.rs`
checks that the home panel is on the start side (the end side with `Locale.rtl`).

### Messages never elide

A message is shown whole: it wraps (the diagnostics lines, the setting labels and hints, the
section notes, the home notice, the bar title) and grows its box, or it scrolls (the notice area of
the home, whose last line `tests/it/home_layout.rs` scrolls into view). `overflow: elide` is only for a
value (a path, a page or channel name, a version, the option shown in a select) and carries a
`// value` comment on its line or on one of the two lines above; a test fails on any other.
`tests/it/home_layout.rs` renders every home state of `tests/it/common/home_fixture.rs` in English,
German, Russian and Arabic at 960 x 600, with and without the sandbox note, and checks that every
text stays inside its row, column or the panel and that texts do not overlap. A status row value
that does not fit beside its label wraps and the row grows (the German "Unbekannt · Reparatur").
Wrapping text is measured in a one-child `HorizontalLayout` (see "Writing RTL-safe UI"), and the
element tree of the testing backend only contains what is not clipped away: a notice button below
the visible part of the area exists once the area has scrolled to it.

## Fonts

"IBM Plex Sans Launcher" (400, 700; SIL OFL 1.1, `ui/fonts/IBMPlex-LICENSE.txt` and `ui/fonts/OFL.txt`) is
the only UI family. It is IBM Plex Sans, the typeface of the game itself (the game ships the same files),
with Noto Sans Arabic merged in for the Arabic letters Plex lacks. They are merged into one family because
**Slint 1.18 does not fall back from one bundled family to another**: a glyph the requested family lacks is
taken from a *system* font. Plex has no Arabic and Noto Sans Arabic has no Latin letters, digits or
punctuation, so a per-language family would still leave the Latin runs of an Arabic message (`Visual C++`,
paths, numbers) to the system. Noto is the fallback only for what Plex lacks, which is Arabic. Plex covers
Latin, Cyrillic, punctuation, currency, arrows and maths, and every non-ASCII character the UI and the
catalogs use is in the merged files.

Only the Regular and Bold files are bundled. IBM Plex Sans SemiBold is not part of the game, so the 14
places that ask for weight 600 draw the Bold file, which Slint picks as the nearest weight. Bundling the
SemiBold file would give the old look back.

`ui/fonts/build_fonts.py` builds the two files from `IBMPlexSans-{Regular,Bold}.ttf` and the hinted static
`NotoSansArabic-{Regular,Bold}.ttf` of the notofonts project (the script's docstring gives the URLs): the
Arabic blocks, the presentation forms, the joiners and the bidi isolates of Noto are subset and
`fontTools.merge` joins them with the complete Plex, layout tables included so Arabic still shapes (joining,
marks, the isolates). Both sources have 1000 units per em. Plex goes first, so it wins where both have a
glyph.

The line metrics of the merged files are set to **ascent 1100 and descent 440** (hhea, typo and win
alike, no line gap; a line is 1.54 em, the same as with the Noto family before, so no line or button
changed its height; the x-height and cap height of Plex are 516 and 698 against 536 and 714, which moves the
optical middle by less than a pixel; the stock Noto Sans is 1069/293 = 1.36, and the first merged
build used 1000/440 = 1.44).

* The *descent* has to cover the Arabic final yeh forms ("في", "بي" ...), which reach -421 units
  (Bold -463; the stock Noto Sans descent is 293). Latin and Cyrillic stop at -242 and -250 (the
  descender of "g", "p", "ф").
* The *ascent* is chosen for centring, not for clipping. A text that is vertically centred in a box
  puts the middle of its line box (`(ascent - descent) / 2` above the baseline) on the middle of the
  box. The optical middle of mixed text is halfway between the x-height (536) and the cap height
  (714), about 325 units, so the line box should be centred at about 330: ascent - descent = 660.
  With 1000/440 the middle was at 280 and caps, digits and buttons read 1 px high at 13-20 px;
  1100/440 puts it at 330. The measured glyph extremes that the ascent has to cover: Latin accented
  capitals 908 (Latin Extended up to 1059), Cyrillic 944 (Ѽ 1033), the shaped Arabic forms the
  catalog needs 1010 (hamza above alef; 1046 Bold), harakat up to 838.
* Candidates compared in captures (home, Options, wizard; en and ar): 1000/440 (before), 1060/440
  (line 1.50), 1100/440 (1.54), 1140/470 (1.61). 1060 and 1100 both centre the caps of the primary
  button within half a pixel; 1140/470 looked the same as 1100 but costs another 0.07 em of line
  height for the Bold yeh (-463), which was never clipped in the UI. 1100/440 was chosen: it keeps
  the descent that already worked and centres best.
* Line-height consequence: every `Text` without a fixed height is 1.54 em tall instead of 1.44
  (+0.10 em, 1.3 px at 13 px, 2.4 px at 24 px). Boxes with a hard-coded height do not change; the
  Options rows size to their text, so their vertical padding went from 6 to 3 px to keep them at
  the 48-49 px they had.

Does Slint really clip a text to its line box? **No.** `sharedparley::draw_text` (Slint 1.18.1)
only clips to the item *geometry* (the `width` and `height` of the `Text`), and only when
`overflow: clip` is set or when `overflow: elide` is set and the first line is taller than the item.
A `Text` with the default `overflow: visible` is never clipped; ancestors with `clip: true`
(scroll views, cards) clip to their own rectangle. So the descent only matters where an eliding or
clipping `Text` has no more height than one line: give such a text the line height or more
(`height >= font-size * 1.6` is safe for Arabic) instead of growing the font's metrics again.
The glyphs are untouched; the family name differs from the sources because the files are modified.
Arabic text also gets no letter spacing (`Theme.tracking`), because spacing breaks the joined letters.

To change the metrics without the source fonts: `python ui/fonts/build_fonts.py --metrics <ascent>
<descent>` rewrites only the line metrics of the three files in place.

## Screenshots

`cargo run --example capture -- <empty dir>` renders every fixture in English; the hand-written
`*-de` fixtures are German, and the fixtures listed in `LOCALIZED` in `examples/capture.rs` are
rendered again as `*-ru` and `*-ar`. The states of the home (`Net`, `Upd`, `Rt`, `Eac`, `PatchFix`,
`Fail`) are driven through the real reducer and `text::home_view` by `tests/it/common/home_fixture.rs`,
which the capture example and `tests/it/home_layout.rs` both include; `home-launch-error` and
`home-launch-error-long` carry a long operating system message to show the wrapping in every
language.
