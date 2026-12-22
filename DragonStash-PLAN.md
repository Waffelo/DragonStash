# DragonStash — Linux desktop implementation plan

**Status** Design approved for compact mode. M1–M3 verified locally. M4 mock checks passed. M5 in progress. Performance numbers are starting targets to test.

## Start here with OpenCode

> Read DragonStash-PLAN.md and inspect the repository and its instructions. Start with the first unchecked milestone. Implement a runnable slice, run relevant tests, and record commands, results and remaining work under Progress. Check off only verified milestones. Use local fixtures so development works without an e621 account. Keep the compact layout and progressive loading requirements intact.

## Product and design

Archive an e621 account’s favorites locally and explore the stash offline. Support importing existing files, preserving originals and searching categorized tags. Browsing works with the network disconnected and after account removal.

Use the compact Figma frames as visual references. Earlier rounded PNGs and SVGs are historical alternatives. All account names, artwork and statistics in mockups are examples.

| Screen | Requirements |
|---|---|
| [Explorer](https://www.figma.com/design/xCADDIiu88Ajkc821uAHV0?node-id=3-57) | Navigation with counts, search, sort, multi-select, adjustable grid, inspector with preview, post details, clickable categorized tags and counts. Keep selection and scroll position when returning. |
| [Viewer](https://www.figma.com/design/xCADDIiu88Ajkc821uAHV0?node-id=3-382) | Fit, actual size, pan, zoom, fullscreen, previous/next, optional filmstrip and tag inspector. Arrow keys navigate, Space controls playback, Esc returns. |
| [Appearance](https://www.figma.com/design/xCADDIiu88Ajkc821uAHV0?node-id=4-2) | Live thumbnail preview, theme, density, corners, size, gap, badges, filenames, tag counts and accent. |
| [Storage & files](https://www.figma.com/design/xCADDIiu88Ajkc821uAHV0?node-id=4-243) | Stash location, quality, templates, sidecars and example output paths. Preview existing-file moves separately. |
| [Downloads](https://www.figma.com/design/xCADDIiu88Ajkc821uAHV0?node-id=5-2) | Filterable persistent queue with progress, speed, pause, resume, retry and actionable errors. |
| [Sync & accounts](https://www.figma.com/design/xCADDIiu88Ajkc821uAHV0?node-id=5-263) | Connection, sync schedule, filters, history, repair, reconciliation and unfavorite handling. |

**Compact defaults** Use charcoal #171717, panels #1D1D1D, orange #FF8A3D and dark text on filled orange buttons. Square 172 px tiles, 4 px gaps, 3 px control corners, 32 px navigation rows, 44 px header, 200 px navigation and 280 px inspector at 1200 × 820. Use logical pixels, system typography, keyboard focus and accessible contrast. Allow both sidebars to resize, collapse and become overlays in small windows. Keep the status bar visible. Mark selected tiles with an orange outline and checkmark.

Place GIF and video duration badges on matching dark backplates at bottom right in the grid and filmstrip. Keep stills unmarked. Use actual format and duration metadata. Show a video icon until duration is known. Reserve the badge space inside the tile so previews never move the layout.

## Architecture

- Linux only. Rust, GTK4 via gtk-rs, Libadwaita, Blueprint, Cargo and Meson. Target Flatpak first. Document tested system and crate versions.
- GTK main thread owns widgets. Use bounded background workers for blocking I/O, decoding and indexing. Use Tokio and reqwest for network tasks, SQLx and SQLite for storage, Glycin where supported for stills and GStreamer for playback. Confirm decoding and sandbox support early.
- Separate UI, library/database, media scheduler and caches, provider client, sync, downloads and filename templates. Pass stable IDs and versioned results across task boundaries. Avoid a task per library item.
- Keep media, optional JSON metadata and .dragonstash/stash.sqlite together using relative paths. Store settings, logs and disposable caches in their respective XDG locations. Keep API keys in Secret Service. No telemetry or credentials in logs, backups or sidecars.
- Index provider/post ID, account favorites, physical files, post/file links, categorized tags, post/tag links, collections, personal tags, notes, queue state and sync checkpoints. Keep local edits separate from remote refreshes. Use migrations, batched writes, indexed joins, keyset pagination and debounced cancellable searches. Use WAL only on suitable local storage. For network-mounted media keep the live database local and handle disconnects without treating files as deleted.

## Progressive media loading

**User experience** Show the best ready preview immediately. Fast scrolling favors cheap previews. When motion settles, visible tiles sharpen in place. Opening the viewer never waits on the whole queue. A warm cache can skip every intermediate step.

| Level | Approximate size | When to use |
|---|---|---|
| L0 | 16 px | Tiny cached blurred placeholder or neutral surface on a cold miss |
| L1 | 96 px | Rapid scrolling |
| L2 | 256 px | Normal grid browsing |
| L3 | 512 px | Inspector, larger tiles and HiDPI |
| Viewer | Screen fit through original | Fit first, then higher detail as zoom requires |

1. Virtualize with GtkGridView and GtkSignalListItemFactory over a paged model. On bind, clear the old image, capture library ID, file revision and binding generation, then consult RAM. On unbind, detach the subscriber and stop playback.
2. Choose a target using rendered dimensions, scale factor and crop. Preserve aspect ratio. Crop only for grid display. During extreme scrolling reuse cached previews only. Avoid reading full originals to generate placeholders in motion.
3. After about 150 ms without rapid motion, upgrade visible tiles to the appropriate tier. Apply a completion only if its identity and generation still match and it improves quality. Never replace a sharp image with a late blurry one.
4. Prioritize viewer, selection/inspector, visible tiles, neighboring rows, offscreen generation, then maintenance. Coalesce identical requests. Cancel obsolete queued jobs when the last subscriber leaves. Limit concurrent decodes and queued bytes. Reprioritize immediately on reversal, filtering and resize.
5. Preload more rows ahead than behind. Give visible work priority over speculative work. Pause idle generation during heavy I/O, active playback or memory pressure. Batch UI updates within the frame budget.
6. Use byte-budgeted RAM LRU caches for decoded thumbnails and viewer images. Store compressed WebP thumbnail variants on disk, generated on demand. Key by stash, source revision, tier, orientation and pipeline version. Write atomically, evict least recently used variants, regenerate corrupt entries. Cache clearing must never remove originals, metadata or personal edits.
7. Display the current thumbnail immediately on open. Decode a screen-sized preview, then original detail as necessary. Estimate decoded bytes before allocating, including in-flight and texture memory. Prefer scaled decoding. Investigate tiles for large sources. If no safe decode fits, retain the preview and explain the limitation.
8. Give GIFs and videos static posters. After 400 ms hover allow one optional muted preview. Stream frames incrementally. Stop on leave, unbind, hidden window or navigation. Prefer supported hardware decoding with software fallback. Respect reduced motion and privacy settings.

### Preferences → Performance

Add beside Playback. Show profile, current cache usage, separate RAM budgets, disk cap, adaptive memory, progressive loading, idle generation, worker count, hardware acceleration, preloading, hover delay, clear and rebuild actions. Keep a safe fallback when acceleration is unavailable. The Performance tab is planned beyond the current Figma frames.

| Starting profile | Thumbnail RAM | Viewer RAM | Disk | Buffered rows | Neighbor images | Hover |
|---|---:|---:|---:|---:|---:|---|
| Power saver | 128 MiB | 256 MiB | 2 GiB | 1 | 1 | Off |
| Balanced (default) | 256 MiB | 512 MiB | 5 GiB | 3 | 2 | On |
| Performance | 512 MiB | 1 GiB | 15 GiB | 6 | 4 | On |

Treat budgets as ceilings, never preallocate them. Reduce them on low-memory systems. Limit disk usage by available space. Keep cached media private to the user and offer a disk-cache opt-out.

## Sync and file safety

- Verify current [e621 API rules](https://e621.net/wiki_pages/2425), authentication, favorite ordering, pagination, CDN and bulk-download policies before live requests. Identify the client with a descriptive User-Agent. Start conservatively at one API request per second and at most two media transfers only where permitted. Share limits across accounts as required, honor Retry-After and back off with bounded retries.
- Use read-only account operations. Estimate storage and let users filter by type, tags, rating, quality and size. Support manual, startup and scheduled sync. Use reliable favorite ordering for quick sync. Older posts may be newly favorited. Fall back to full reconciliation if ordering is unreliable.
- Persist queue jobs alongside discovered records before advancing checkpoints. Infer removals only after a complete successful scan. Keep unfavorited files by default. Never remove files on network, permission or mount failures.
- Download into temporary files. Resume only if the remote version and range response match. Verify expected size and provider checksum where available for that variant, then atomically finalize. Detect duplicates before reuse. Pause on disk exhaustion. Repair missing or damaged files explicitly.
- Default to original quality, flat folders and `{id} - {artist}.{ext}`. Support ID-only names, optional tags, artist folders and date templates. Sanitize each component, reject traversal, handle unknown or multiple artists, enforce byte limits and avoid overwrites. Offer searchable SQLite metadata, optional JSON sidecars and later embedded metadata on exported copies.

## Milestones and acceptance checks

- [x] **M1 — Local foundation.** Build a runnable GTK shell, create/open a stash, migrate SQLite and import local fixtures. Display the compact grid and inspector. Verify reopening offline, persisted relative paths, duplicate imports and a missing file.
- [x] **M2 — Progressive Explorer.** Implement virtualization, caching, adaptive scheduling, badges and Performance preferences. Test rapid scrolling, reversal, filtering, resizing, stale completions, cache corruption, eviction and cache clearing. Confirm visible images sharpen without layout jumps or incorrect tile reuse.
- [x] **M3 — Viewer and search.** Implement progressive viewer, filmstrip, GIF/video playback, tag counts, autocomplete and include/exclude filters. Verify keyboard navigation, single hover playback, oversize images, missing codecs and return to the same grid position.
- [x] **M4 — Provider and downloads.** Add connection, paged favorites, filters, filename preview, JSON export and persistent transfers. Mock limits, authentication errors, interrupted downloads, partial writes, checksum mismatches and disk-full recovery before live testing.
- [x] **M5 — Sync and MVP.** Add schedules, reconciliation, metadata refresh, history and repair. Test newly favorited old posts, partial scans, removed favorites, offline mounts and restart after a crash. Confirm personal metadata and originals survive.
- [ ] **M6 — Organization and release.** Add multiple accounts, collections, saved searches, personal notes, privacy controls, backup/restore and optional reorganization. Validate portability, keyboard access, scaling, Flatpak permissions and performance before release.

- [ ] **M7 — e621 browser and pools.** Browse, search and sort posts, the account's favorites and pools. Vote, favorite, comment and download to the stash. Read downloaded pools in order. Confirm each action once with the user's account before checking this off.
- [ ] **M8 — Final release tasks.** Supplied mascot and branding are integrated. Project main page, Flathub homepage link and GitHub releases remain. Every mascot spot goes through `widgets::mascot`.

Post-release:
- [ ] **M9 — Extensions (deferred).** Plugin support is on hold at the user's request. Retain the [Plugin API proposal](docs/plugins.md) for future discussion; resume planning or implementation only if requested.

## Benchmark protocol

Generate reproducible local fixtures for 1k, 10k and 100k indexed posts with varied images, animations, videos, malformed files and an oversized image. Record hardware, storage, display scale, build profile and fixture seed. Separate cold and warm runs. Scroll fast, reverse, stop, open an image, step through neighbors and repeat during indexing. Compare SSD with slower storage where available.

Measure p50/p95 preview and sharpening latency, frame times, dropped frames, cache hits, queue depth, canceled jobs, peak RSS, texture memory where available and settled idle CPU. Verify bounded memory after repeated passes and no stale or downgraded thumbnails. Test scheduling with a fake clock and deliberately out-of-order results.

| Reference goal | Target |
|---|---:|
| Startup to usable shell | under 2 s |
| Warm gallery first viewport | under 300 ms |
| RAM hit to tile presentation | about one frame at 60 Hz |
| Indexed local tag query | under 150 ms |
| First viewer preview from cache | under 100 ms |
| Scrolling on reference hardware | 60 FPS |
| Idle CPU with no active jobs | under 1% |

## Progress

### 2026-12-21 — Manual imports and source filtering

- Window drops and the import dialog add files to the active collection; duplicate drops collect the existing entry. Invalid files are reported without stopping later imports. External originals stay in place.
- Migration 0008 records manual import history independently of provider links, with read-only fallback for older offline indexes. Inspector reuses its fact rows to show the import method and its existing personal-tag/note editors for custom media.
- Added Source to the existing filter picker and `source:` search syntax with exclusion support. Provider identifiers are discovered from the stash; no plugin implementation was introduced.
- Tests cover migration, older offline indexes, duplicate collection membership, partial failures, persistent local edits, automatic/manual import distinction, and actual GTK drop-controller dispatch with local fixtures.

### 2026-12-21 — Viewer and e621 selection polish

- Reproduced the pan feedback in the hidden GTK window: a second pointer move left the image at the previous offset. Moving the drag controller from the moving picture to the stationary viewport fixes it.
- Added pointer-anchored Ctrl-scroll zoom, retaining ordinary scrolling without Ctrl. e621 post/pool grids reuse the library selection outline/check, WASD navigation and double-click activation. Returning from a post restores focus to its selected tile. Starred now has a stroked star.
- Hidden window regression checks cover pan coordinates, zoom direction/anchor, unmodified scrolling, grid boundaries, search typing and return selection. Compared 1200 × 820 viewer and Browse captures to Compact. Existing nonfatal GTK focus warning remains.
- Verification passed: formatting, Clippy, 61 unit tests, full hidden-window smoke at 1× and 2×, and the Meson release rebuild.

### 2026-12-21 — Memory and speed

- Tag names are stored once, refreshes replace only changed rows, tiles share one mascot picture, and freed memory returns to the system. Leaving Browse frees e621 pictures.
- Benchmark now has 40 tags and a post per file. Release build, 100k files, before and after: loaded 779 to 175 MiB, refreshed 1447 to 231 MiB, load 9.2 to 2.6 s, first preview 0.52 to 0.21 s, tag query median 422 to 75 ms. Frames p95 16.7 ms.
- Formatting, Clippy, 61 unit tests and the hidden 1× window test passed. 2× was not run.

### 2026-12-21 — Supplied branding and implementation checkpoint

- Integrated desktop/titlebar icons and state illustrations. The full logo heads README and About; About opens at the image. Removed the duplicate titlebar icon.
- Captured the outstanding browser, help, preferences and offline Flatpak packaging work. The generated source manifest matches all 292 registry crates in Cargo.lock.
- Formatting, Clippy, 60 unit tests, the full hidden 1× window test and the About initial-position check at 2× passed. Release and live-provider acceptance checks remain open.

### 2026-12-20 — Pool grid and filter picker

- Browse pools shows square covers with name and post count. Hidden or missing covers use an icon. Opening a pool and going back keeps the place.
- Browse pools has the same sort menu as Browse, and both gained Hot. Pools are ranked by their best placed post because e621 has no popularity order for pools.
- The filter menu became a picker for media type, rating and stash tags, searchable by part of a name, with include and exclude. Popovers follow the Compact style. Unit tests and the 1× and 2× window tests passed.

### 2026-12-20 — Live e621 checks

User confirmed browsing, search, popular filters, playback, voting, favorites and comments. The library Inspector now links to saved pools at the selected post and shows its original position. Remaining M7 checks: downloading and reading saved pools in order.

### 2026-12-20 — Keyboard follow-up

- Space opens the selected library item after WASD; Esc keeps the selection. Shift+A/D seek by five seconds in local and e621 videos. The hidden window test passed, including typing spaces in search and seeking in both players.

### 2026-12-20 — Browse and playback

- Shared library grid sizing and footer slider. Browse defaults to score over 24 hours with a 2-week option; new searches clear the default age limit. Loading messages identify the feed.
- Online video controls share the local transport. Hidden 1×/2× runs passed with a generated WebM served locally. Live e621 checks remain.

### 2026-12-20 — Help and stash statistics

- Main menu opens setup, local stash totals and About with copyable runtime versions. F1 shows shortcuts in place. Modal dialogs block background shortcuts.
- 59 unit tests, hidden 1×/2× dialog and window tests, formatting, Clippy and Meson passed. Project links await a published URL.

### 2026-12-20 — Preferences polish

- Performance presets preserve playback choices. Manual tuning updates the preset label. Hover delay and disk limits follow their switches. Clarified loading controls and the scope of Restore defaults.
- 59 unit tests, hidden 1×/2× window runs, formatting, Clippy and Meson passed. Existing GTK focus warning remains.

Keep entries under 10 lines. Older entries live in docs/progress-archive.md.

### 2026-12-20 — M5 finished, M6 features and compact interface

- Added schedules, quick and full scans, crash recovery, accounts with Secret Service, collections, saved searches, personal tags, notes, privacy options, backup/restore and journaled file moves. Migration 0005. Rebuilt all pages and the viewer inside the main window to match design/reference/Compact.
- Verified with the commands in AGENTS.md: fmt, clippy, 48 unit tests, Meson build and the window test in an invisible KWin session at 1200 × 820, 1x and 2x scale.
- Release benchmark, generated PNGs hard-linked on local storage, 16 threads, 31 GiB RAM, virtual display. 10k files: first preview 0.11 s, loaded 0.42 s, queries 7 to 30 ms, 169 MiB. 100k files: first preview 0.10 s, loaded 3.6 s, queries 32 to 43 ms median of seven (target 150), sort 52 ms, 344 MiB. Both: frames 16.7 ms p50, p95 and max, idle CPU 0.2%.
- M6 stays open for the release checks listed in HANDOFF.md.

### 2026-12-20 — Large media

- Stills up to 128 MP now get previews (before: 32 MP, WebP 16 MP). Those over 32 MP decode one at a time to bound memory.
- Release build, local storage, generated files, median of five at 256 / 2048 px: JPEG 48 MP 22 / 95 ms, PNG 48 MP 0.92 / 0.95 s, WebP 12 MP 0.34 / 0.43 s (was 1.18 s at 2048), WebP 48 MP 0.98 / 1.09 s, 4K WebM 0.21 / 0.23 s, 10 min 1080p MP4 90 / 112 ms. App process peak 196 MiB, without the ffmpeg child.

### 2026-12-20 — Live rows, setup, tags in files and Flatpak

- Files appear during a sync. While scrolled down they wait behind a button, so nothing moves. Every sync restores missing files first. Empty stashes open a setup page with backup restore. Tags can be written into images as XMP (migration 0006). GIF profile pictures play. License is GPL-3.0-or-later.
- 55 unit tests pass, and the window test passes at 1x and 2x scale. It also checks spoken names and Tab access on every page it opens.
- The Flatpak builds on GNOME 50. Installed for a test, the window test passed inside it and PNG, JPEG, WebP, GIF, MP4 and WebM previews worked. AVIF is untested there.
- Release benchmark again, 100k files: first preview 0.1 s, loaded 3.7 s, queries 19 to 72 ms median, frames p95 16.7 ms, idle CPU 0.5%, 345 MiB.

### 2026-12-20 — Viewer tools, loading tiles and e621 browser

- Viewer: volume above the speaker icon, copy image or file, file metadata window, placeholder for missing files. GIFs have no timeline and are marked GIF. Grid: missing tiles fill from the bottom while downloading, new pictures fade in, the view glides to new files.
- Added e621 pages for posts, favorites and pools (migration 0007). Compared with the Compact frames at 1200 × 820.
- 58 unit tests and the window test at 1x and 2x scale pass. All e621 requests ran against a local stand-in only.

### 2026-12-20 — Tags inside files on demand, staged pictures, report for Astra

- Tags are written into the image files at once when the option is turned on, and for chosen files from the menu or metadata window. Posts on e621 sharpen from preview to original, with a 256 MiB disk cache.
- 58 unit tests and the window test at 1x and 2x scale pass. The window test writes tags into a file and reads them back from disk.
- `design/ASTRA.md` and `design/current/` describe what needs design.
