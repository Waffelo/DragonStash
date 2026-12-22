# Handoff

Updated 2026-12-22. Branch `feat/m5-m6-compact-ui`, not merged. GitHub target: `Waffelo/DragonStash`. Pushes are authorized; releases require explicit user approval.

## Start here

- Current batch: window file drops and the import dialog add media to the active collection, reusing duplicate files. Mixed batches report added/existing/failed counts and continue past invalid files. Inspector shows **Import method: Manual**; existing personal tags/notes work for custom files. Migration 0008 stores manual history separately from provider links. Source picker/search supports `source:local`, `source:e621`, exclusions and identifiers learned from linked providers.
- Pre-push verification (2026-12-22): formatting, locked all-target Clippy, 64 unit tests and the hidden-window `explorer_smoke` passed. Locale, Adwaita theme and GTK focus warnings remain. Native file-manager/Flatpak drag delivery is not verified.
- User confirmed the previous viewer/selection polish works. Next requested feature: deletion from stash with optional automatic-download exclusions, distinct from the e621 content blacklist. Sync currently restores missing favorited files. Native file-manager/Flatpak drag delivery needs a user check; hidden tests exercise the installed file-list drop controller.

- Latest polish: local viewer drag coordinates now stay on the viewport, fixing shaking; Ctrl-scroll zooms around the pointer. e621 post/pool grids use orange single selection, WASD, double-click/Enter/Space to open, and post return restores selection/focus. Starred uses a star. Regression and hidden-window checks cover these interactions.
- Polish verification: fmt, Clippy, 61 unit tests, full hidden-window tests at 1× and 2×, and `meson compile -C build` passed. `./build/dragonstash` is rebuilt. Compact screenshot comparison passed for the touched viewer/Browse surfaces; existing GTK focus warning remains.

- Latest build: `./build/dragonstash`, now a release build (`meson configure build -Dbuildtype=release`). Branding is committed as `7193f66`; the remaining browser, help, preferences and Flatpak work is checkpointed with this handoff. Keep the user's design exports and `temporary/` source artwork out of implementation commits.
- Last session: memory and speed work (`7bf2fce`). The user said no more optimization for now. Numbers are in the plan's Progress entry. Not checked: the window test at 2×, the user's real stash, live e621, and the mascot on a missing tile by eye.
- Waiting on the user: how the release build feels with the real stash, mainly searching and leaving and reopening Browse.
- Current direction: plugin support is deferred at the user's request. Keep `docs/plugins.md` as a draft for possible future use; resume only if requested. Focus remains on the existing release checks.
- Waiting on the user, real e621: pool covers and sorting in Browse pools, then downloading a small pool and reading it in order (last M7 check).
- Still open for M6: check whether the installed Flatpak is current before testing sandbox AVIF, keyring and file dialogs. Do not install anything. Main page, Flathub homepage and GitHub releases remain release tasks.
- Full check used last session: `cargo fmt --check`, Clippy, unit tests, window test at 1× and `DRAGONSTASH_SCALE=2`, then `meson compile -C build`. Set `BLUEPRINT_COMPILER` for all of them, including Meson.

- User wants low usage. No subagents (project permission denied). Keep replies short, scope reads and checks to one task. Never launch test windows on the desktop. Do not install Flatpak.
- `./build/dragonstash` rebuilt. Explorer WASD, viewer A/D and W/S, Space, GIF autoplay, right-click fix, hover improvements, collapsible/reorderable sidebar, in-app View post and e621 grid/list landed. External icon still opens the website.
- Open issues: ask what **Write tags into file** reports for a skipped video. MP4/WebM sync passed with generated files; user's specific failure not reproduced. See `docs/metadata.md`. Check hover smoothness with user. A nonfatal GTK focus warning remains; diagnostic `/tmp/opencode/gtk-gdb.log` if available.
- For UI use `.claude/skills/dragonstash-compact/SKILL.md` and Compact exports. Figma access unavailable last session. `design/current/` predates these fixes. Browser polish and live checks remain.

## State

- M1 to M5 done. M6 features are in, release checks are not.
- M6: offline Flatpak compilation passed. Performance presets preserve playback choices. F1 opens shortcuts in place; main menu includes setup, About with copyable diagnostics, and local stash statistics. Space opens the focused library grid selection after WASD; Esc returns to it.
- M7: Browse, Starred and pool contents use the library grid sizing and footer slider. Browse defaults to highest score over 24h, with a 2-week option. New searches clear the default age limit. Online videos have play/pause, seeking, time, mute and volume. Shift+A/D skip 5s in both viewers. Saved pools appear in the sidebar. Inspector links show original pool positions and open the pool at the selected file.
- Browse pools is a square cover grid. Covers come from one extra batched request per page, using the first visible post among each pool's first three. Back returns to the same tile. Not tried on real e621 yet.
- Browse and Browse pools share one sort menu (`ORDERS`), default Popular · 24 hours, plus Hot. e621 cannot sort pools by popularity, so `ranked_pools` searches `inpool:true` posts and lists their pools in that order, with the matching post as cover. Newest first uses the plain pool list (last updated). Pool name searches only work with Newest first, so the menu is disabled for them.
- The search filter button opens a picker (`Search::filters`): media type, rating, and stash tags by category or partial name with include/exclude. It shows the 50 most common matches. All popovers are now flat with 3 px corners.
- Pre-commit checks: formatting, Clippy, 60 unit tests (4 ignored), the full hidden window test at 1× and the About initial-position test at 2× passed. Earlier full 2× window runs also passed. Meson build passed before this checkpoint. Existing GTK focus warning persists.
- Supplied branding is integrated: desktop/titlebar icons, state illustrations and the full logo in About and README. About starts at its logo, rather than scrolling to Copy diagnostics.
- Slideshow and M9 plugin support remain deferred. M8 branding is implemented.
- `.claude/worktrees/m5-m6` belongs to an older session with no code changes. This branch replaces it.
- `design/reference/Compact/` and two PNGs beside it are the user's untracked files. Left uncommitted on purpose.

## Design

Use Compact references and the supplied artwork in `data/branding/`.
See `docs/branding.md`. `design/ASTRA.md` is historical.

## Next, in order

1. **Flatpak.** Offline build passed with `--disable-download` and 292 cached crates. See README for build and source regeneration commands. The window test previously passed inside the installed package. Test only installed builds, since GNOME's image loader fails without an app ID. Installed apps always keep their cache in `~/.var/app`. Still open: AVIF, the keyring and file dialogs in the sandbox, and a homepage for Flathub.
2. **Live e621 browser.** User confirmed syncing, browsing, search, popular filters, playback, votes, favorites and comments. Verify downloads and pool reading order with the user.
3. **Manual pass.** The user confirmed restore, moves and panel dragging. A real screen reader is untested. The window test checks names and Tab access on pages, not in dialogs or popovers.
4. **Slow disks** are unmeasured. `media_costs` in `smoke.rs` measures large images and long videos, see the plan's Progress entry.

## How things work

- **e621 pages** (`online.rs`, `remote.rs`): one API request per second, previews up to six at a time from the file server. An open post sharpens from preview to sample to original in its own lane and loads its neighbors afterwards. Previews and samples are kept in `dragonstash/online` (256 MiB) unless thumbnails on disk are off. Leaving a tile cancels its request. The account's blacklist is loaded first and nothing is shown without it. Downloads of posts that are not favorites use `favorites.wanted`. Favoriting only changes e621, the next sync downloads the file.
- **Pools**: `pool_posts` keeps the reading order. `Explorer::reading` applies it to the grid and viewer.
- **Tags in memory** (`tags.rs`): `Item::tags` holds numbers, use `list()` for names. Names stay until the program ends.
- **Loading**: newest files first unless sorted oldest first, 256 rows and then 2048 at a time. A refresh only replaces rows that changed.
- **Tiles**: a search builds about 80 at once, so keep `factory` setup in `grid.rs` cheap. Decoding a picture there made searches take 400 ms.
- **Benchmark**: `large_library` uses 40 tags and a post per file. Older numbers in the plan used 12 tags and no posts, so do not compare them.
- **Mascot**: `widgets::mascot` selects bundled state illustrations. `docs/branding.md` maps their uses.
- **Live rows** (`live.rs`): new files join the grid during a sync. If the user is scrolled down or in the viewer they are held back behind a button. Reloads edit rows in place, so the view never jumps.
- **Missing files**: every sync calls `restore_missing`, which queues lost files ahead of new favorites.
- **Tags in files**: opt-in XMP for PNG, JPEG, WebP, GIF, MP4 and WebM up to 128 MiB. Writes after each verified download, then checks refreshed tags at sync end. Manual writes include imports. Progress counts checked files; first skip reason appears in status. Personal tags excluded.

## Known gaps

- Pools cannot be searched by name and ranked by popularity at once, an e621 limit.
- The e621 search has no tag suggestions. Blacklist lines with rarely used metatags are treated as plain tags.
- No previews for stills over 128 MP or 128 MiB, or videos over 16 MP.
- Transfers run one at a time. e621 downloads resume when the server confirms the byte range, offline-folder copies restart.
- Schedules run only while the app is open.
- All item metadata stays in memory. The app uses about 175 MiB at 100k files with 40 tags each.
- The Downloads list shows the first 200 rows.
