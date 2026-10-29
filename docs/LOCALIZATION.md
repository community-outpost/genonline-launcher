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
   `tests/common/i18n_scan.rs`; `slint-tr-extractor` produces the same message ids for the `.slint`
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

What mirrors: the setup wizard (rail, header, footer, plates, step badges), the home (header tabs,
Help and Options, hero, radar position, logo, live pill, patch notes card, update notice, play bar,
version picker and its menu, progress fill), Options (sidebar, title row, every row, slider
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
  the play-bar facts, the two plates of Review.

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
box and Back clicks with `Locale.rtl` on, at the mirrored positions.

## Fonts

"Noto Sans Launcher" (400, 600, 700; SIL OFL 1.1, `ui/fonts/OFL.txt`) is the only UI family. It is
built from two Noto families: Noto Sans (Latin, Cyrillic, symbols) and Noto Sans Arabic. They are
merged into one family because **Slint 1.18 does not fall back from one bundled family to another**:
a glyph the requested family lacks is taken from a *system* font (checked: the Arabic captures were
pixel-identical with Noto Sans Arabic bundled or not, and with Noto Sans Arabic as the family the
Latin text came from the system font too). Noto Sans Arabic has no Latin letters, digits or
punctuation and Noto Sans has no Arabic, so a per-language family would still leave the Latin runs of
an Arabic message (`Visual C++`, paths, numbers) to the system.

`ui/fonts/build_fonts.py` builds the three files from the hinted static TTFs of the notofonts
project (the script's docstring gives the URLs): Noto Sans is subset to Latin, Latin Extended A/B,
Cyrillic, general punctuation (with the bidi isolates), currency, letterlike symbols, arrows and
maths, and `fontTools.merge` joins it with the complete Noto Sans Arabic, layout tables included so
Arabic still shapes (joining, marks, the isolates). Both sources have 1000 units per em.

The line metrics of the merged files are set to ascent 1000 and descent 440 (a line is 1.44 em; the stock Noto Sans is 1.36). Slint clips a text to
its line box, and the final yeh of "في" reaches -421 units (the stock Noto Sans descent is 293), so
with the stock metrics the dots were cut off and the word read like the Egyptian "فى". The glyphs are
untouched; the family name differs from the sources because the files are modified. Arabic text
also gets no letter spacing (`Theme.tracking`), because spacing breaks the joined letters.

## Screenshots

`cargo run --example capture -- <empty dir>` renders every fixture in English; the hand-written
`*-de` fixtures are German, and the fixtures listed in `LOCALIZED` in `examples/capture.rs` are
rendered again as `*-ru` and `*-ar`.
