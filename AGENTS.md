# DragonStash

Rust, GTK4 and Libadwaita archive for e621 favorites. Linux only.

## Keep context small

- Read `HANDOFF.md` first, then only the files your task touches. Open `DragonStash-PLAN.md` at **Milestones** and skip `docs/progress-archive.md`.
- Use grep and line ranges for source. Open one design PNG at a time, only for the screen being changed.
- Filter build and test output (`--message-format short`, `| tail`). Never print lockfiles or whole logs.
- No subagents or delegation. Work directly on one task per session. Minimize output and use small relevant screenshot crops.

## Commands

```sh
export BLUEPRINT_COMPILER=/tmp/ds-blueprint/blueprint-compiler.py   # if not in PATH
cargo fmt --check
cargo clippy --locked --all-targets --message-format short -- -D warnings
cargo test --locked --quiet [name]
# Window test in an invisible KWin session. Never open test windows on the user's desktop.
DRAGONSTASH_SCREENSHOTS=/tmp/ds-shots tools/headless.sh cargo test --locked explorer_smoke -- --ignored
# Benchmark, run alone.
DRAGONSTASH_BENCH=100000 tools/headless.sh cargo test --release --locked large_library -- --ignored --nocapture
```

## Code map

- `library.rs` storage and import. Children: `sync.rs` (favorites, queue, transfers), `provider.rs` (HTTP for syncing), `remote.rs` (browsing, votes, favorites, comments, pools), `accounts.rs` (schedule, keyring), `organize.rs` (tags, notes, collections, backup, moves).
- `engine.rs` background sync runs and `engine::with` for short database work. No GTK objects.
- `main.rs` window and loading, `sidebar.rs`, `inspector.rs`, `grid.rs`, `viewer.rs`, `syncing.rs` (Downloads, Sync & accounts), `preferences.rs` (settings, theme, page), `widgets.rs` (icons, shared controls).
- `online.rs` e621 pages. `metadata.rs` clipboard and the file metadata window.
- `live.rs` rows added or changed while the library is open. `setup.rs` first steps for an empty stash. `embed.rs` tags as XMP in image files.
- `tags.rs` shared tag names (`Item::tags` holds numbers). `memory.rs` allocator limits.
- `scheduler.rs`, `cache.rs`, `media.rs` preview pipeline. Add schema changes as a new file in `migrations/`.

## Rules

- For UI work read `.claude/skills/dragonstash-compact/SKILL.md`. For changes to file tags follow `docs/metadata.md`.

- Work on the first unchecked milestone with local fixtures. Check it off only after verifying its acceptance checks, then add a short entry under **Progress**.
- Match `design/reference/Compact/`. Other mockups are obsolete.
- Before any visible change, open the matching Compact PNG and read **Compact defaults** in the plan. Afterwards compare a 1200 × 820 test screenshot with it. Keep everything flat: solid fills, 1 px lines, 3 px corners, no shadows, gradients, pills or decorative motion. If the mockups do not cover something, reuse an existing control and ask.
- Widgets stay on the GTK main thread. Accept previews only if library ID, revision and binding generation match and quality improves.
- Media paths are relative. The live database stays local even for network media. Browsing works offline and after account removal.
- Syncing only reads from e621. Votes, favorites and comments in `remote.rs` are sent once, only after a click, and never retried. All provider access is mocked in tests. Verify current e621 rules before live requests. Infer removals only after a complete full scan and keep files.
- API keys live only in Secret Service. Tests must not touch the user's keyring or settings.
