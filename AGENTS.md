# DragonStash

`DragonStash-PLAN.md` is the project brief and progress log. Implementation is pending; Cargo and Meson are planned, with no configured build or test commands yet.

## Milestone workflow

- For implementation work, start with the first unchecked milestone under **Milestones and acceptance checks**. Deliver a runnable slice using local fixtures without an e621 account.
- Record the date, files changed, exact build and test commands, observed results, unresolved risks and next step under **Progress** in the plan. Check off a milestone only after verifying its acceptance checks.

## Constraints to preserve

- Target Linux and Flatpak first with Rust, GTK4, Libadwaita and Blueprint. Use the compact Figma frames linked in the plan. Earlier rounded mockups are obsolete.
- Keep widgets on the GTK main thread and use bounded workers for I/O, decoding and indexing. For recycled tiles, accept previews only when library ID, file revision and binding generation still match and quality improves.
- Keep media paths relative to the stash. Use `.dragonstash/stash.sqlite` for local stashes; keep the live database local even for network-mounted media. Browsing must survive account removal and offline use.
- Mock provider calls first. Before live requests, verify current e621 rules under **Sync and file safety**. Keep account operations read-only. Infer unfavorites only after a complete successful scan and retain files by default.
