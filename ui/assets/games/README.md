# Game emblems

The largest 32-bit frame of the games' own icons, as installed by Steam (768 px for Generals, 256 px
for Zero Hour), area-averaged with premultiplied alpha to 72 px (twice the 36 px they are drawn at,
so the renderer only halves them; drawing the 256 px frame at 36 px aliased badly) and shown in the
game rail (`ui/screens/launcher.slint`, `GameRail`):

| File | Source |
|---|---|
| `generals.png` | `Command and Conquer Generals\Generals.ico` (its 768 x 768 frame) |
| `zero-hour.png` | `Command & Conquer Generals - Zero Hour\GeneralsZH.ico` |

They are the Command & Conquer Generals and Zero Hour emblems (Electronic Arts artwork). Confirm the
right to redistribute them before a public release.
