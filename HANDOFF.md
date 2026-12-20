# Handoff

Updated 2026-12-20 by Claude Code. Branch `feat/m5-m6-compact-ui`, based on `main` 118f55f. Not merged, not pushed. No jobs running.

## State

- M1 to M5 done. M6 features are in, release checks are not.
- All commands in `AGENTS.md` pass: fmt, clippy, 51 unit tests, window test at 1x and 2x scale, plus `meson compile -C build`.
- `.claude/worktrees/m5-m6` belongs to an older session with no code changes. This branch replaces it.
- `design/reference/Compact/` and two PNGs beside it are the user's untracked files. Left uncommitted on purpose.

## Next, in order

1. **Flatpak.** `flatpak-builder` is not installed, so the manifest has never been built. Without `ffmpeg` and `ffprobe` in the sandbox, previews fall back to GStreamer and the system image loaders. The GStreamer part is tested, WebP and AVIF through the system loaders are not.
2. **Live e621.** The user confirmed a real sync works. Profile pictures and the favorite total use two newer requests (`users/<name>.json`, `posts/<id>.json?mode=thumbnail`) that are only tested against mocks.
3. **Manual pass with the user.** File dialogs, keyring prompt, restore, moves, drag resizing, and a real screen reader. The window test checks on each page it opens that controls have a spoken name and can be reached with Tab. Dialogs and popovers are not checked.
4. **Slow disks** are unmeasured. `media_costs` in `smoke.rs` measures large images and long videos, see the plan's Progress entry.

## Known gaps

- No previews for stills over 128 MP or 128 MiB, or videos over 16 MP.
- Transfers run one at a time. e621 downloads resume when the server confirms the byte range, offline-folder copies restart.
- Schedules run only while the app is open.
- All item metadata stays in memory, about 340 MiB at 100k files.
- The Downloads list shows the first 200 rows.
- Custom logo and icons are simple stand-ins for the ones in the mockups.
