# Game emblems

The largest 32-bit frame of the games' own icons, as installed by Steam (768 px for Generals, 256 px
for Zero Hour), area-averaged with premultiplied alpha to 72 px (twice the 36 px they are drawn at,
so the renderer only halves them; drawing the 256 px frame at 36 px aliased badly) and shown in the
game rail (`ui/screens/launcher.slint`, `GameRail`):

| File | Source |
|---|---|
| `generals.png` | `Command and Conquer Generals\Generals.ico` (its 768 x 768 frame) |
| `zero-hour.png` | `Command & Conquer Generals - Zero Hour\GeneralsZH.ico` |

They are the Command & Conquer Generals and Zero Hour emblems (Electronic Arts artwork); their use here
is cleared.

# Game banners

The key art behind each emblem on setup's Games step (`GameCard` in `ui/screens/installer.slint`),
from the setup mockup ("Generals Online installer" design, 720 x 240 JPEG). Slint draws images
without filters, so the mockup's CSS filters are baked into two variants per game:

| File | Variant |
|---|---|
| `zero-hour-banner-colour.jpg`, `generals-banner-colour.jpg` | the game will be set up: saturation 0.85, brightness 0.8 |
| `zero-hour-banner-grey.jpg`, `generals-banner-grey.jpg` | no folder yet, or switched off: greyscale, brightness 0.5 |

They are Command & Conquer Generals and Zero Hour key art (Electronic Arts artwork); their use here
was cleared by the project on 2026-11-15.
