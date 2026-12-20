# Handoff

Updated 2026-12-20 by Claude Code. Branch `feat/m5-m6-compact-ui`, based on `main` 118f55f. Not merged, not pushed. No jobs running.

## State

- M1 to M5 done. M6 features are in, release checks are not.
- All commands in `AGENTS.md` pass: fmt, clippy, 58 unit tests, window test at 1x and 2x scale, plus `meson compile -C build`.
- `.claude/worktrees/m5-m6` belongs to an older session with no code changes. This branch replaces it.
- `design/reference/Compact/` and two PNGs beside it are the user's untracked files. Left uncommitted on purpose.

## Design

The user designs mascot and branding with Astra. `design/ASTRA.md` is the report for that, with screenshots in `design/current/`. Do not invent visuals.

## Next, in order

1. **Flatpak.** Builds with `flatpak run org.flatpak.Builder --user --force-clean --disable-rofiles-fuse build-flatpak flatpak/io.github.dragonstash.DragonStash.json`. The window test passed inside the installed package. Test only installed builds, since GNOME's image loader fails without an app ID. Installed apps always keep their cache in `~/.var/app`. Still open: AVIF, the keyring and file dialogs in the sandbox, offline crate sources and a homepage for Flathub.
2. **Live e621 browser.** Syncing is confirmed by the user. Browsing, votes, favorites, comments and pools are only tested against a stand-in. Let the user try each one, starting with browsing.
3. **Manual pass.** The user confirmed restore, moves and panel dragging. A real screen reader is untested. The window test checks names and Tab access on pages, not in dialogs or popovers.
4. **Slow disks** are unmeasured. `media_costs` in `smoke.rs` measures large images and long videos, see the plan's Progress entry.

## How things work

- **e621 pages** (`online.rs`, `remote.rs`): one API request per second, previews up to six at a time from the file server. An open post sharpens from preview to sample to original in its own lane and loads its neighbors afterwards. Previews and samples are kept in `dragonstash/online` (256 MiB) unless thumbnails on disk are off. Leaving a tile cancels its request. The account's blacklist is loaded first and nothing is shown without it. Downloads of posts that are not favorites use `favorites.wanted`. Favoriting only changes e621, the next sync downloads the file.
- **Pools**: `pool_posts` keeps the reading order. `Explorer::reading` applies it to the grid and viewer.
- **Mascot**: `widgets::mascot` draws every placeholder.
- **Live rows** (`live.rs`): new files join the grid during a sync. If the user is scrolled down or in the viewer they are held back behind a button. Reloads edit rows in place, so the view never jumps.
- **Missing files**: every sync calls `restore_missing`, which queues lost files ahead of new favorites.
- **Tags in files** (`embed.rs`): written as XMP inside PNG, JPEG, WebP and GIF files. Turning the option on starts `Task::Embed(None)` for every download, and each later sync continues. `Task::Embed(Some(ids))` from the file menu or metadata window also covers imported files. `media.sha256` and `transfers.local_hash` follow the new bytes, `transfers.digest` stays the provider's checksum. Personal tags are left out. Videos are not supported.

## Known gaps

- The e621 search has no tag suggestions. Blacklist lines with rarely used metatags are treated as plain tags.
- No previews for stills over 128 MP or 128 MiB, or videos over 16 MP.
- Transfers run one at a time. e621 downloads resume when the server confirms the byte range, offline-folder copies restart.
- Schedules run only while the app is open.
- All item metadata stays in memory, about 340 MiB at 100k files.
- The Downloads list shows the first 200 rows.
- Custom logo and icons are simple stand-ins for the ones in the mockups.
