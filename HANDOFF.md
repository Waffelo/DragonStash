# Handoff

Updated 2026-12-20 by Claude Code. Branch `feat/m5-m6-compact-ui`, based on `main` 118f55f. Not merged, not pushed. No jobs running.

## State

- M1 to M5 done. M6 features are in, release checks are not.
- All commands in `AGENTS.md` pass: fmt, clippy, 52 unit tests, window test at 1x and 2x scale, plus `meson compile -C build`.
- `.claude/worktrees/m5-m6` belongs to an older session with no code changes. This branch replaces it.
- `design/reference/Compact/` and two PNGs beside it are the user's untracked files. Left uncommitted on purpose.

## Next, in order

1. **Flatpak.** The user allowed installing `org.flatpak.Builder` and the GNOME 50 SDK (user installation). Build the manifest, then run the app off-screen. It needs direct folder access: a folder opened through the document portal is a FUSE mount, so `library::locations` would treat it as a network drive and ignore the index inside it. Check WebP and AVIF previews in the sandbox, which may lack `ffmpeg`.
2. **Live e621.** The user confirmed sync, profile picture and favorite total. Animated GIF pictures are only tested against mocks.
3. **Manual pass.** The user confirmed restore, moves and panel dragging. A real screen reader is untested. The window test checks names and Tab access on pages, not in dialogs or popovers.
4. **Slow disks** are unmeasured. `media_costs` in `smoke.rs` measures large images and long videos, see the plan's Progress entry.

## Known gaps

- No previews for stills over 128 MP or 128 MiB, or videos over 16 MP.
- Transfers run one at a time. e621 downloads resume when the server confirms the byte range, offline-folder copies restart.
- Schedules run only while the app is open.
- All item metadata stays in memory, about 340 MiB at 100k files.
- The Downloads list shows the first 200 rows.
- Custom logo and icons are simple stand-ins for the ones in the mockups.
