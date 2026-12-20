---
name: dragonstash-compact
description: Use for every DragonStash GTK or Blueprint screen, visual change, interaction state, layout review, CSS edit or new feature with UI. Match the user's Compact Figma exports and verify the result in hidden KWin.
---

# DragonStash Compact

Read `HANDOFF.md` and the **Compact defaults** in `DragonStash-PLAN.md`.
Open the relevant PNG in `design/reference/Compact/` before editing. Treat
`design/current/` as implementation evidence, never as the design source.
The rounded exports one directory above Compact are obsolete.

## Choose a frame

| Surface | Reference | Reuse |
|---|---|---|
| Library, Browse, Starred, pool contents | Stash Explorer | 44 px toolbar, centered search, title/count and sort + grid/list controls, fixed status bar |
| Post, comic, GIF, video | Media viewer | Back, centered title, dark stage, edge arrows, 78 px filmstrip, inspector |
| Queue, tag write progress | Downloads | Text and a thin determinate bar, completed / total, no extra floating overlay |
| Metadata, file rules, backup | Storage & files | Label/value rows, flat groups, inline actions |
| Display and playback settings | Appearance | Shared tabs, aligned controls, live preview |
| Account and schedule | Sync & accounts | Shared tabs, flat rows, status colors |

If a new interaction has no analogue, ask for direction before inventing a
new component. The mascot comes from `widgets::mascot` and user artwork.

## Geometry and states

- At 1200 × 820 logical pixels: 200 px navigation, 280 px inspector,
  32 px navigation rows. Four 172 px squares fit the 720 px center with
  4 px gaps and 10 px side insets. Keep panel boundaries stable while loading.
- Use theme tokens in `src/preferences.rs` and classes in `data/style.css`.
  Default background `#171717`, panels `#1D1D1D`, accent `#FF8A3D`, dark
  text on accent. Use system typography, quiet counts and bold titles.
  Separate surfaces with 1 px lines. Controls have 3 px corners. No pills,
  shadows, gradients, decorative animation or independent card layouts.
- Selection: orange outline and check. Media badges: dark bottom right
  for GIF or video only. Use `widgets` icons, real tooltips and accessible
  names. Keep the user's tag chips with category strips and 1:1 control.
- Show a cached preview immediately. Sharpen in place, keep the last good
  stage on failure, and clear recycled images. Never flash a different post.
  Only fade newly appearing content. Respect blur and reduced motion.

## Verify before committing

Run `DRAGONSTASH_SCREENSHOTS=/tmp/opencode/ds-review tools/headless.sh cargo test --locked explorer_smoke -- --ignored`
with the compiler from `AGENTS.md`. Never open the app on the desktop.
Compare the touched 1200 × 820 capture with the matching export at the
same scale. Check edges, text baselines, spacing, clipping, focus and
selection. Exercise narrow, light and 2× states when layout changes.
Fix discrepancies or record the specific blocker; a green build alone
doesn't establish a visual match. Commit only the relevant changes.
