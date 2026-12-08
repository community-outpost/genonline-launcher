# Install-source logos

The logos of the stores a game folder can come from, from the setup mockup ("Generals Online
installer" design), 48 x 48 PNG. Setup's Games step draws them as they are (not tinted) at 20 px
with 4 px rounded corners before the source name in each game card and in the game's settings
dialog (`SourceIcon` in `ui/screens/installer.slint`); `text::folder_source` names the icon.

| File | Shown for | Icon name |
|---|---|---|
| `steam.png` | a folder found through Steam (`Origin::Steam`) | `steam` |
| `ea.png` | a folder found through Origin or the EA app (`Origin::EaApp`) | `ea` |
| `origin.png` | unused: detection does not tell Origin from the EA app yet | (none) |

They name the store the game was installed from. Every other source (The First Decade, the retail
disc, the Windows registry, the launcher folder, the old launcher's saved folder, a folder picked
by hand) keeps a tan line icon (`disc` or `folder`, `ui/assets/icons/`) on a rounded tile.

The logos are trademarks of Valve Corporation (Steam) and Electronic Arts (EA app, Origin).
