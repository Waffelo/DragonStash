# Decisions

## 2026-12-21 — Consistent e621 selection

Use GTK single selection and the existing Compact outline/check in online post
and pool grids. A click selects and a double-click opens, matching the library.
Keeping single-click activation would prevent selecting a tile without leaving
the grid. Remote bulk actions are not part of this selection change.

## 2026-12-21 — Bundle supplied branding

Use the supplied PNGs through GResource and install a 512 px desktop icon.
This keeps artwork available in standalone and sandboxed builds, unlike
loading files from the checkout. Preserve the existing Compact controls
and route state illustrations through `widgets::mascot`.

## 2026-12-21 — Store tag names once

Files hold tag numbers (`tags.rs`) and names are kept once for the life of the
program. Separate strings per file took most of the memory in large libraries.
Loading tags only when needed was the alternative, but it would mean rewriting
search, sorting and selection.

Picture caches keep their limits. Smaller copies leave memory once a sharper
one is cached, and e621 pictures leave when another page opens, if a disk cache
can bring them back.
