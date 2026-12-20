# Report for Astra

Design work for DragonStash, a Linux desktop app (GTK4, Libadwaita) that keeps e621 favorites offline and browses e621. The features work. What it needs now is a mascot, branding and a design pass on screens that were built without a mockup.

## Rules

- `design/reference/Compact/` is the only valid reference. The rounded PNGs beside it are obsolete. Figma frames are linked in `DragonStash-PLAN.md`.
- Charcoal #171717, panels #1D1D1D, orange #FF8A3D, dark text on orange. 172 px square tiles, 4 px gaps, 3 px corners, 32 px navigation rows, 44 px header, 200 px navigation, 280 px inspector, at 1200 x 820.
- Flat. No shadows, gradients, pills or decorative motion. The user is strict about this and wants every new screen to look like part of the same app.
- A light theme and six accent colors exist, so artwork has to work on both backgrounds.

## Mascot

A dragon, to be designed. The app draws a neutral placeholder everywhere through one function, `mascot` in `src/widgets.rs`, so new art replaces it in one place. SVG is preferred, readable at 44 px and at 120 px.

| Pose | Where | Size |
|---|---|---|
| Confused, subtle grey | Missing or broken file in the grid and viewer | 57 to 120 px |
| Waiting | Empty stash, no search results, e621 pages while loading or on errors | 96 px |

Poses for setup, an error or offline state and a finished sync are optional ideas. They have no spot in the app yet.

## Branding

- App icon `data/io.github.dragonstash.DragonStash.svg` and the header logo (`"logo"` in `src/widgets.rs`) are simple stand-ins.
- Icons in `src/widgets.rs` are 24 px stroke paths, 1.9 px wide. Browse and pools reuse the search and list icons and need their own.

## Screens without a mockup

Screenshots of the current state are in `design/current/`. They use generated test pictures.

| Screen | File | Needs |
|---|---|---|
| Browse, Starred | browse.png | Tile states: in stash, queued, favorite |
| e621 post | post.png | Votes, favorite, download, description, comments |
| Browse pools, open pool | pools.png, browse-pool.png | List rows or covers for comics |
| Downloaded pool | pool.png | Reading view for comics |
| Video player | player.png | Control bar, vertical volume slider above the speaker |
| Downloading tile | downloading.png | The whole tile fills from the bottom |
| New files button | new-files.png | Shown while scrolled down during a sync |
| File metadata | metadata.png | Window with the tags stored in the file |
| Setup | setup.png | First steps for an empty stash |

## Known differences from the mockups

- Tags are chips with a color strip, which the user asked for. The mockups show plain colored text with counts on the right.
- The viewer header has an extra 1:1 button.
- Text uses the system font. The mockups use Inter.

## Working on it

Read `AGENTS.md` and `HANDOFF.md`. Styles are in `data/style.css`, colors in `src/preferences.rs`, the window layout in `data/explorer.blp`. `tools/headless.sh` runs the window test off-screen and saves a screenshot of every screen for comparison.
