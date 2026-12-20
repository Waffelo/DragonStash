# Handoff

Updated 2026-12-20 by Claude Code. Branch `feat/m5-m6-compact-ui`, based on `main` 118f55f. Not merged, not pushed. No jobs running.

## State

- M1 to M5 done. M6 features are in, release checks are not.
- All commands in `AGENTS.md` pass: fmt, clippy, 48 unit tests, window test at 1x and 2x scale, plus `meson compile -C build`.
- `.claude/worktrees/m5-m6` belongs to an older session with no code changes. This branch replaces it.
- `design/reference/Compact/` and two PNGs beside it are the user's untracked files. Left uncommitted on purpose.

## Next, in order

1. **Flatpak.** `flatpak-builder` is not installed, so the manifest has never been built. Without `ffmpeg` and `ffprobe` in the sandbox, previews fall back to GStreamer and the system image loaders. The GStreamer part is tested, WebP and AVIF through the system loaders are not.
2. **Live e621.** The user's first sync reached the API and failed because e621 now returns its new post format by default (e621ng PR 2759). `provider.rs` reads that format with `mode=extended`. Not confirmed live yet. Recheck the API rules, then ask the user before the first real request. Keyring save and load is also untested because tests run on a private D-Bus.
3. **Manual pass with the user.** File dialogs, keyring prompt, restore, moves, drag resizing, screen reader labels. The window test does not cover these.
4. Benchmarks used small PNGs only. Large images, long videos and slow disks are unmeasured.

## Known gaps

- Transfers run one at a time. e621 downloads resume when the server confirms the byte range, offline-folder copies restart.
- Schedules run only while the app is open.
- All item metadata stays in memory, about 340 MiB at 100k files.
- The Downloads list shows the first 200 rows.
- Custom logo and icons are simple stand-ins for the ones in the mockups.
