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
- [ ] **M5 — Sync and MVP.** Add schedules, reconciliation, metadata refresh, history and repair. Test newly favorited old posts, partial scans, removed favorites, offline mounts and restart after a crash. Confirm personal metadata and originals survive.
- [ ] **M6 — Organization and release.** Add multiple accounts, collections, saved searches, personal notes, privacy controls, backup/restore and optional reorganization. Validate portability, keyboard access, scaling, Flatpak permissions and performance before release.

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

### 2026-12-20 — M1 local foundation

- Added .gitignore, Cargo.toml, Cargo.lock, build.rs, meson.build, flatpak/io.github.dragonstash.DragonStash.json, data/explorer.blp, data/style.css, src/main.rs, src/library.rs, migrations/0001_media.sql, tools/fixtures.py, tools/office.html and README.md. Updated this plan.
- Tested Linux with Rust 1.99.0, GTK 4.20.4, Libadwaita 1.8.6, Meson 1.12.1, gtk4 0.10.3, libadwaita 0.8.1 and SQLx 0.8.6. Blueprint compiler checkout ddf3710 was run from a temporary directory.
- Commands executed from the repository after dependency fetch, with GUI tests on the desktop

```sh
export BLUEPRINT_COMPILER=/tmp/ds-blueprint/blueprint-compiler.py
cargo fmt --check
cargo build --locked --offline
cargo test --locked --offline
cargo clippy --offline --all-targets -- -D warnings
meson setup build
meson compile -C build -j 6
meson compile -C build
meson test -C build --print-errorlogs
DRAGONSTASH_SCREENSHOT=/tmp/ds-window.png cargo test --locked --offline explorer_smoke -- --ignored --nocapture
python3 tools/fixtures.py /tmp/ds-demo
./build/dragonstash /tmp/ds-m1-stash /tmp/ds-demo/*.png
```

- Native builds, formatting, Clippy, seven storage tests, one Meson suite and the separate GTK test passed. Verified creation, migration, relative paths, duplicate handling, reopen without network credentials, missing files and restoration. The first screenshot exposed one tile per row. Fixed tile measurement and verified four columns, selection and inspector at 1200 × 820 with 24 generated images. GTK reported a desktop dark-theme setting warning.
- Claude Code reviewed storage separately. Added tests for changed files, symlinks, conflicting rows and simulated unmounted media. NVIDIA SkillSpector c41a67a static scans rated all three SKILL.md files low overall. The visualization instructions triggered a saved-state finding. A larger scan including its helper scripts terminated before completion. No external skills installed.
- Risks include unverified Flatpak packaging (flatpak-builder unavailable), physical network disconnects, UTF-8 filenames, unsandboxed GdkPixbuf decoding and memory growing with item count. Figma quota blocked node 8-11. Visual comparison is pending. No benchmarks or live provider calls.
- Next implement M2 virtualization and bounded progressive decoding with generation, revision and quality checks. Verify Glycin and Flatpak support early.

### 2026-12-20 — M2 Progressive Explorer and M3 Viewer and search

- Changed Cargo.toml, Cargo.lock, meson.build, flatpak/io.github.dragonstash.DragonStash.json, data/explorer.blp, data/style.css, src/{main,library,cache,grid,media,preferences,scheduler,search,viewer}.rs, migrations/0002_tags.sql, README.md and this log. Added keyset pages, recycled tiles, revision and generation checks, bounded scheduling, private WebP cache, preferences, playback, sidecars and search.
- Tested with GStreamer 1.26.11, libwebp 1.6.0 and the M1 environment. Meson now replaces the executable atomically so an earlier open window can continue running.

```sh
export BLUEPRINT_COMPILER=/tmp/ds-blueprint/blueprint-compiler.py
cargo fmt --check
cargo test --locked --offline --quiet
cargo clippy --locked --offline --all-targets --message-format short -- -D warnings
meson compile -C build
meson test -C build --print-errorlogs
DRAGONSTASH_SCREENSHOT=/tmp/ds-window.png cargo test --locked --offline explorer_smoke -- --ignored --nocapture
```

- 28 unit tests and separate desktop test passed. Meson suite passed. Verified synthetic stale/downgrade rejection, 96→256 upgrade with fixed tile dimensions, fake-clock reversal, LRU eviction, corruption, clearing, sidecar tags, oversized input and absent decoder. Desktop exercise generated 300 PNGs plus GIF/WebM. Observed 194 bindings and 21 decoded previews initially. Verified rapid scroll and reversal, resize, filtering, viewer navigation/zoom/return, missing-file handling and exclusive hover ownership. GStreamer GIF frames tested separately.
- Risks include full metadata retained in memory, in-process GdkPixbuf fallback (Glycin unavailable), untested physical low-memory and 100k benchmarks, codec-specific and Flatpak behavior, Figma comparison. Next implement M4 against mock data before live account requests. Respect the user's Claude handoff threshold and avoid simultaneous edits.

### 2026-12-20 — M4 provider and downloads, M5 reconciliation groundwork

- Changed Cargo.toml, Cargo.lock, data/explorer.blp, src/{main,library,sync,provider,transfers}.rs, migrations/0003_sync.sql, tools/fixtures.py, README.md and this log. Added read-only provider adapter, offline manifests, previews and filters, durable queue, history, atomic verified copies and explicit repair. Resuming a job restarts the file from zero.
- Reviewed the [API wiki](https://e621.net/wiki_pages/2425), [favorites source](https://github.com/e621ng/e621ng/blob/master/app/logical/post_sets/favorites.rb), [post files](https://e621.wiki/post-files/) and [errors](https://e621.wiki/errors/). Use Basic auth only on the API, identifying User-Agent, numbered pages in favorite creation order, full reconciliation, one serialized request per second across accounts, bounded retry and Retry-After. Accept only supplied static1.e621.net/data URLs and verify original size and MD5. No forwarding credentials or redirects. Bulk lookups should use exports. No live account or CDN requests were made. Confirm permission for the intended download volume before live use.
- Commands on the existing Linux desktop with FFmpeg, GStreamer and local loopback enabled

```sh
export BLUEPRINT_COMPILER=/tmp/ds-blueprint/blueprint-compiler.py
cargo fmt --check
cargo clippy --locked --offline --all-targets --message-format short -- -D warnings
cargo test --locked --offline --quiet
meson compile -C build
DRAGONSTASH_SCREENSHOT=/tmp/ds-window.png cargo test --locked --offline explorer_smoke -- --ignored --nocapture
```

- 33 unit tests passed, including HTTP 429 retry, auth failure, numbered pages, paused partial transfer, checksum rejection, simulated short write then ENOSPC, restart, repair, partial scan retention and newly favorited old post. Separate desktop test passed with three queued fixture transfers, media added to the grid and original M2/M3 checks. The final ENOSPC injection was added after the desktop run. The ordinary sandbox denies listener creation so the HTTP tests used the host loopback.
- Risks include unverified live interoperability, no strong-validator range resume, sample variants only in fixture mode, keys held only for the open dialog, metadata retained in memory, no network in development Flatpak. M5 remaining work includes startup and scheduled sync, metadata refresh for already indexed media, concurrency and crash checks. M6 remains open.

### 2026-12-20 — M5 metadata refresh and Claude handoff

- Changed src/sync.rs, src/transfers.rs, migrations/0004_transfer_content.sql, design/reference/README.md and this log. Transfers now link to verified local SHA-256 content. A subsequent scan refreshes provider tags on matching content and superseded scans stop before writing another page. The regression test checks updated tags and byte-for-byte unchanged originals.
- Ran `export BLUEPRINT_COMPILER=/tmp/ds-blueprint/blueprint-compiler.py`, `cargo fmt`, `cargo clippy --locked --offline --all-targets --message-format short -- -D warnings`, `cargo test --locked --offline --quiet`, `DRAGONSTASH_SCREENSHOT=/tmp/ds-window.png cargo test --locked --offline explorer_smoke -- --ignored --nocapture`, `meson compile -C build` and `git diff --check`. All passed, including 33 unit tests and the desktop test.
- Next owner Claude Code. Begin with the remaining M5 schedule and restart work, then M6. Keep the goal of finishing the whole app. Check design/reference/ for the user's PNGs before further UI work. Compare against the latest compact Explorer at matching dimensions. Figma Starter quota blocked node 8-11. The current appearance is provisional, including controls, layout and inspector. No full visual signoff or release benchmarks yet.
- Keep provider tests local and read-only. Verify current provider permissions before any live testing. No secrets, builds, unreviewed user files or automatic pushes. Keep Git commits scoped. Before the next usage limit or stopping, Claude should write and update HANDOFF.md with current branch and commit, uncommitted changes, tests and results, incoming design references, risks, running jobs and concrete next actions for Codex.
