# Localization

The launcher is available in English, German, Russian and Arabic. English is the source language:
the message id of every text is its English wording, so English needs no catalog.

| Language | Code | Status |
| --- | --- | --- |
| English | `en` | source |
| German | `de` | reviewed (carried over from the earlier inline German texts) |
| Russian | `ru` | **machine-drafted, needs native review** |
| Arabic | `ar` | **machine-drafted, needs native review**; the layout is still left to right (see "Arabic and phase B") |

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

## Arabic and phase B (right-to-left layout)

Arabic text is shaped and joined correctly (Rubik covers Arabic and Slint shapes it with the
text stack), but the layout is **not** mirrored yet: sidebars, rows, icons and
alignment still run left to right, and the sentence-final colons and placeholders are in logical
order. Mirroring is a separate phase; see the notes in the localization hand-off.

## Fonts

Rubik (400, 600, 700; SIL OFL 1.1, `ui/fonts/OFL.txt`) is the only UI font: it is the one family
covering Latin, Cyrillic and Arabic. The files are the Google Fonts `arabic`, `cyrillic` and `latin`
subsets; Latin Extended is not included (German needs only Latin-1).

The descender metrics of the three files are raised (`hhea`/typo descender -250 to -440,
`usWinDescent` 466 to 440; glyphs untouched) with `ui/fonts/patch_descender.py`. Slint clips a text
to its line box and the dots of the Arabic final yeh reach -432 units, so with the stock metrics
"في" lost its dots and read like the Egyptian "فى". Rubik has no Reserved Font Name, so the modified
files keep the name; `OFL.txt` applies. Arabic text also gets no letter spacing (`Theme.tracking`),
because spacing breaks the joined letters.

## Screenshots

`cargo run --example capture -- <empty dir>` renders every fixture in English; the hand-written
`*-de` fixtures are German, and the fixtures listed in `LOCALIZED` in `examples/capture.rs` are
rendered again as `*-ru` and `*-ar`.
