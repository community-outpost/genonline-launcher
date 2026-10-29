"""Builds the UI font files from the Noto sources.

Slint falls back to a *system* font for a glyph the requested family lacks (it never tries another
bundled family), and Noto Sans Arabic has no Latin letters, digits or punctuation while Noto Sans has
no Arabic. Each weight is therefore one merged family, "Noto Sans Launcher": the Latin, Cyrillic and
symbol part of Noto Sans (Greek, Vietnamese and the other scripts are dropped to keep the files
small) plus all of Noto Sans Arabic, with the layout tables merged so Arabic still shapes.

The merged line metrics are an ascent of 1100 and a descent of 440 units (see the constants
below and "Fonts" in docs/LOCALIZATION.md). The descent keeps the dots of the Arabic final yeh in
"في" (-421) inside the line box; the ascent is chosen so the middle of the box sits at the optical
middle of mixed Latin text (halfway between the x-height and the cap height), which is what a text
that is vertically centred in a button needs.

Sources: the hinted static TTFs of https://github.com/notofonts/latin-greek-cyrillic and
https://github.com/notofonts/arabic (SIL OFL 1.1, see OFL.txt), for example
https://raw.githubusercontent.com/notofonts/notofonts.github.io/main/fonts/NotoSans/hinted/ttf/NotoSans-Regular.ttf
and the same path with NotoSansArabic.

Usage: python build_fonts.py <directory with the six source TTFs> [output directory]
       python build_fonts.py --metrics <ascent> <descent> [directory with the built files]
(the second form only rewrites the line metrics of the existing files, no sources needed)
Needs fonttools (pip install fonttools).
"""

import sys
from pathlib import Path

from fontTools import subset
from fontTools.merge import Merger
from fontTools.ttLib import TTFont

FAMILY = "Noto Sans Launcher"
WEIGHTS = {"Regular": 400, "SemiBold": 600, "Bold": 700}
ASCENT = 1100
DESCENT = 440
LATIN_RANGES = [
    (0x0020, 0x024F),  # Basic Latin, Latin-1, Latin Extended A and B
    (0x0300, 0x036F),  # combining marks
    (0x0400, 0x052F),  # Cyrillic and Cyrillic Supplement
    (0x2000, 0x206F),  # general punctuation, including the bidi isolates
    (0x20A0, 0x20CF),  # currency
    (0x2100, 0x214F),  # letterlike symbols
    (0x2190, 0x21FF),  # arrows
    (0x2200, 0x22FF),  # mathematical operators
    (0x25A0, 0x25FF),  # geometric shapes
]


def latin_part(path: Path) -> TTFont:
    options = subset.Options()
    options.layout_features = ["*"]
    options.name_IDs = ["*"]
    options.notdef_outline = True
    options.glyph_names = False
    subsetter = subset.Subsetter(options)
    font = TTFont(path)
    unicodes = [c for lo, hi in LATIN_RANGES for c in range(lo, hi + 1)]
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


def retune(directory: Path, ascent: int, descent: int) -> None:
    """Rewrites only the line metrics of the built files (the glyphs are untouched)."""
    for style in WEIGHTS:
        path = directory / f"NotoSansLauncher-{style}.ttf"
        font = TTFont(path)
        set_metrics(font, ascent, descent)
        font.save(path)
        print("retuned", style, ascent, descent)


def build(sources: Path, out: Path, style: str, weight: int) -> None:
    latin = latin_part(sources / f"NotoSans-{style}.ttf")
    arabic = TTFont(sources / f"NotoSansArabic-{style}.ttf")
    tmp = out / f".{style}-latin.ttf"
    latin.save(tmp)
    arabic_tmp = out / f".{style}-arabic.ttf"
    arabic.save(arabic_tmp)
    merged = Merger().merge([str(tmp), str(arabic_tmp)])
    tmp.unlink()
    arabic_tmp.unlink()

    set_metrics(merged, ASCENT, DESCENT)
    merged["OS/2"].usWeightClass = weight

    name = merged["name"]
    for nid in (1, 2, 3, 4, 6, 16, 17, 21, 22, 25):
        name.removeNames(nameID=nid)
    # Regular and Bold are the style-linked pair; SemiBold is its own family name.
    family = FAMILY if style in ("Regular", "Bold") else f"{FAMILY} {style}"
    ps = FAMILY.replace(" ", "")
    for platform, enc, lang in ((3, 1, 0x409), (1, 0, 0)):
        name.setName(family, 1, platform, enc, lang)
        name.setName(style if style in ("Regular", "Bold") else "Regular", 2, platform, enc, lang)
        name.setName(f"{ps}-{style}-merged", 3, platform, enc, lang)
        name.setName(f"{FAMILY} {style}", 4, platform, enc, lang)
        name.setName(f"{ps}-{style}", 6, platform, enc, lang)
    merged.save(out / f"NotoSansLauncher-{style}.ttf")


def main() -> None:
    if sys.argv[1] == "--metrics":
        directory = Path(sys.argv[4]) if len(sys.argv) > 4 else Path(__file__).parent
        retune(directory, int(sys.argv[2]), int(sys.argv[3]))
        return
    sources = Path(sys.argv[1])
    out = Path(sys.argv[2]) if len(sys.argv) > 2 else Path(__file__).parent
    out.mkdir(parents=True, exist_ok=True)
    for style, weight in WEIGHTS.items():
        build(sources, out, style, weight)
        print("built", style)


if __name__ == "__main__":
    main()
