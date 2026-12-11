# Launcher icons

Every pictogram of the launcher UI (`ui/components/icon.slint`) is one of these SVG files. The
logo, the radar, the world map and the poster in `ui/assets/` are art, not icons.

| Files | Source | Version | Licence |
| --- | --- | --- | --- |
| All except `discord.svg`, `play-filled.svg` and `trash.svg` | [Lucide](https://lucide.dev), npm package `lucide-static` | 1.64.0 | ISC, see `LICENSE-lucide.txt` |
| `play-filled.svg` | `play.svg` of the same package with `fill="currentColor"` added | 1.64.0 | ISC |
| `trash.svg` | `trash-2.svg` of the same package without its two inner lines, which blur together at 14 to 16 px | 1.64.0 | ISC |
| `discord.svg` | [Simple Icons](https://simpleicons.org), npm package `simple-icons`, `icons/discord.svg` | 16.36.0 | CC0 1.0 for the file, see `LICENSE-simple-icons.md` |

The files are plain SVG (paths, circles, rects and lines only: no script, style, link or image
element) at their original geometry: a 24 x 24 grid, 2 px round strokes. The component draws them
as single-colour masks (`colorize`), so the colour, the hover states and the size come from the
caller; the stroke scales with the size (16 px is 1.33 px, 18 px is 1.5 px, 20 px is 1.67 px).

## Discord

`discord.svg` is the Discord symbol (the trademark of Discord Inc.; CC0 covers the drawing, not the
mark). Discord's brand page (https://discord.com/branding) allows the marks on digital assets to
show that you have a Discord server, in colour, black or white, provided they are not edited,
distorted or recoloured beyond that, do not imply that Discord endorses the product, and are not
used in a name, URL or domain. The "Join us on Discord" pill of the home links to the community
server: Discord's Blurple (`#5865F2`, `Theme.discord`) with the symbol and the text in white, the
white variant of the brand kit. The brand page names no hover shade, so the pill darkens Blurple
by 20 percent on hover (`Theme.discord-hover`). Keep the symbol undistorted and do not use it for
anything but that link.

## Updating

Download the pinned package (`npm pack lucide-static@<version>`), check that the files are plain
SVG, copy only the icons in use and update the table above.
