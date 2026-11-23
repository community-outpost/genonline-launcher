"""Builds the UI font files from IBM Plex Sans and Noto Sans Arabic.

The launcher and the game use one typeface, IBM Plex Sans (the game ships it, see IBMPlex-LICENSE.txt).
Plex covers Latin and Cyrillic but has no Arabic. Slint falls back to a *system* font for a glyph the
requested family lacks (it never tries another bundled family), so each weight is one merged family,
"IBM Plex Sans Launcher": the complete IBM Plex Sans plus the Arabic letters, forms and their layout
tables of Noto Sans Arabic, so Arabic text shapes and joins from the bundled files alone. Noto is only the
fallback for the glyphs Plex lacks. Weights are 400 and 700 only: IBM Plex Sans SemiBold is not
bundled, so a request for 600 draws the Bold file.

The merged line metrics are an ascent of 1100 and a descent of 440 units, the values of the Noto family
the launcher used before, so every line and button keeps its height (see "Fonts" in
docs/LOCALIZATION.md). The descent keeps the dots of the Arabic final yeh inside the line box.

Sources (SIL OFL 1.1, see IBMPlex-LICENSE.txt and OFL.txt):
  IBMPlexSans-Regular.ttf and IBMPlexSans-Bold.ttf, the files of the game
  NotoSansArabic-Regular.ttf and NotoSansArabic-Bold.ttf, for example
  https://raw.githubusercontent.com/notofonts/notofonts.github.io/main/fonts/NotoSansArabic/hinted/ttf/NotoSansArabic-Regular.ttf

Usage: python build_fonts.py <directory with the four source TTFs> [output directory]
Needs fonttools (pip install fonttools).
"""

import sys
from pathlib import Path

from fontTools import subset
from fontTools.merge import Merger
from fontTools.ttLib import TTFont

FAMILY = "IBM Plex Sans Launcher"
WEIGHTS = {"Regular": 400, "Bold": 700}
ASCENT = 1100
DESCENT = 440
ARABIC_RANGES = [
    (0x0600, 0x06FF),  # Arabic
    (0x0750, 0x077F),  # Arabic Supplement
    (0x08A0, 0x08FF),  # Arabic Extended A
    (0xFB50, 0xFDFF),  # Arabic Presentation Forms A
    (0xFE70, 0xFEFF),  # Arabic Presentation Forms B
    (0x200C, 0x200F),  # joiners and direction marks
    (0x202A, 0x202E),  # embeddings
    (0x2066, 0x2069),  # bidi isolates
]


def arabic_part(path: Path) -> TTFont:
    options = subset.Options()
    options.layout_features = ["*"]
    options.name_IDs = ["*"]
    options.notdef_outline = True
    options.glyph_names = False
    subsetter = subset.Subsetter(options)
    font = TTFont(path)
    unicodes = [c for lo, hi in ARABIC_RANGES for c in range(lo, hi + 1)]
    subsetter.populate(unicodes=unicodes)
    subsetter.subset(font)
    return font


def set_metrics(font: TTFont, ascent: int, descent: int) -> None:
    """Sets hhea, typo and win line metrics to the same values (no line gap)."""
    font["hhea"].ascent = ascent
    font["hhea"].descent = -descent
    font["hhea"].lineGap = 0
    os2 = font["OS/2"]
    os2.sTypoAscender = ascent
    os2.sTypoDescender = -descent
    os2.sTypoLineGap = 0
    os2.usWinAscent = ascent
    os2.usWinDescent = descent
    os2.fsSelection |= 1 << 7  # USE_TYPO_METRICS


def build(sources: Path, out: Path, style: str, weight: int) -> None:
    plex = out / f".{style}-plex.ttf"
    arabic = out / f".{style}-arabic.ttf"
    TTFont(sources / f"IBMPlexSans-{style}.ttf").save(plex)
    arabic_part(sources / f"NotoSansArabic-{style}.ttf").save(arabic)
    # Plex first: where both have a glyph for a code point, Plex wins.
    merged = Merger().merge([str(plex), str(arabic)])
    plex.unlink()
    arabic.unlink()

    set_metrics(merged, ASCENT, DESCENT)
    merged["OS/2"].usWeightClass = weight
    # The signature of the original files no longer matches.
    for table in ("DSIG",):
        if table in merged:
            del merged[table]

    name = merged["name"]
    for nid in (1, 2, 3, 4, 6, 16, 17, 21, 22, 25):
        name.removeNames(nameID=nid)
    ps = FAMILY.replace(" ", "")
    for platform, enc, lang in ((3, 1, 0x409), (1, 0, 0)):
        name.setName(FAMILY, 1, platform, enc, lang)
        name.setName(style, 2, platform, enc, lang)
        name.setName(f"{ps}-{style}-merged", 3, platform, enc, lang)
        name.setName(f"{FAMILY} {style}", 4, platform, enc, lang)
        name.setName(f"{ps}-{style}", 6, platform, enc, lang)
    merged.save(out / f"IBMPlexSansLauncher-{style}.ttf")


def main() -> None:
    sources = Path(sys.argv[1])
    out = Path(sys.argv[2]) if len(sys.argv) > 2 else Path(__file__).parent
    out.mkdir(parents=True, exist_ok=True)
    for style, weight in WEIGHTS.items():
        build(sources, out, style, weight)
        print("built", style)


if __name__ == "__main__":
    main()
