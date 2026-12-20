# Handoff

Updated 2026-12-20 by Claude Code. Branch `feat/m5-m6-compact-ui`, based on `main` 118f55f. Not merged, not pushed. No jobs running.

## State

- M1 to M5 done. M6 features are in, release checks are not.
- All commands in `AGENTS.md` pass: fmt, clippy, 46 unit tests, window test, plus `meson compile -C build`.
- `.claude/worktrees/m5-m6` belongs to an older session with no code changes. This branch replaces it.
- `design/reference/Compact/` and two PNGs beside it are the user's untracked files. Left uncommitted on purpose.

## Next, in order

1. **Flatpak.** `flatpak-builder` is not installed, so the manifest has never been built. `media.rs` starts `ffmpeg` and `ffprobe`, which the GNOME runtime may lack. Without them videos, GIFs, WebP and AVIF have no previews.
2. **Live e621.** Only mocks so far. Recheck the API rules, then ask the user before the first real request. Keyring save and load is also untested because tests run on a private D-Bus.
3. **Manual pass with the user.** File dialogs, keyring prompt, restore, moves, drag resizing, 200% scale, screen reader labels. The window test does not cover these.
4. **Speed.** A two-tag search over 100k files takes 158 ms, target 150 ms. See `Explorer::filter` and `search::predicate`.
5. Benchmarks used small PNGs only. Large images, long videos and slow disks are unmeasured.

## Known gaps

- Transfers run one at a time and restart from zero after a pause. No range resume.
- Schedules run only while the app is open.
- All item metadata stays in memory, about 340 MiB at 100k files.
- The Downloads list shows the first 200 rows.
- Custom logo and icons are simple stand-ins for the ones in the mockups.
