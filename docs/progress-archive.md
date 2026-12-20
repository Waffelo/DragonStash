# Progress archive

Historical log for M1 to early M5. Not needed for new work.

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
