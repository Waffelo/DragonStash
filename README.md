# DragonStash

Local image library for Linux. Explore local images and videos offline without credentials.

## Launch

Install Rust with Cargo, GTK 4.12+, Libadwaita 1.5+, development headers, pkg-config, a C compiler, libwebp, GStreamer (core, app and playback plugins), FFmpeg with ffprobe and blueprint-compiler. Python 3 generates test images. Use Meson and Ninja for the installable build.

```sh
cargo run --locked
```

Choose **Open stash** to select or create a folder, then **Import** to select images. Files already inside the stash stay in place. External files are copied to its root. Identical content is skipped. A name collision stops the batch and leaves earlier imports intact. Refresh checks missing files. Use a filename substring, `tag:sky -tag:rain` or `file:Summit`. Include categorized tags in an adjacent `name.json` or `name.png.json` before importing. A minimal example is `{"tags":{"artist":["example"],"general":["sky"]}}`. Reimport to refresh tags.

Double-click a thumbnail or press Enter to view it. Use arrows to navigate, Space for playback, F11 for fullscreen, 1 for actual size, 0 to fit, +/− to zoom, drag to pan and Escape to return. Preferences controls memory and disk limits, background generation and muted hover previews.

For a disposable demo, run these commands from the repository root.

```sh
demo=$(mktemp -d)
python3 tools/fixtures.py "$demo/input"
cargo run --locked -- "$demo/stash" "$demo/input/"*.png
cargo run --locked -- "$demo/stash"
```

The first argument names the stash directory. Remaining arguments are images to import. Local indexes live in `.dragonstash/stash.sqlite`. Remote or unknown filesystems use the local XDG data directory, keyed by mount path. Keep that path stable. Only open trusted media. GdkPixbuf decoding runs in-process. The virtual grid uses a private disposable WebP cache under XDG_CACHE_HOME.

## Build and test

Set BLUEPRINT_COMPILER to the compiler executable if it is outside PATH.

```sh
meson setup build
meson compile -C build
meson test -C build --print-errorlogs
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked explorer_smoke -- --ignored
```

The last test opens a real GTK window and needs a desktop. Set DRAGONSTASH_SCREENSHOT to a PNG destination to capture the test window. The Flatpak manifest is for development and fetches crates during compilation. Packaging is unverified.

Open [The night shift](tools/office.html) in a narrow browser window alongside Codex for an animated snapshot of the initial team.

## Sync and downloads

Open a stash and choose **Sync & downloads**. For a local test, create a separate source folder.

```sh
demo=$(mktemp -d)
python3 tools/fixtures.py "$demo/provider" --provider
cargo run --locked -- "$demo/stash"
```

Choose the provider folder containing favorites.json, preview the paths, scan favorites and use **Run / retry**. Scanning saves jobs before advancing a page checkpoint. Repair queues missing files or uses a separate destination for changed files. Unfavoriting leaves originals on disk. A stopped transfer restarts from zero on retry.

The optional e621 mode is experimental and has only been tested against mock responses. The username and API key are entered for the current dialog. Closing clears the key. Account requests use GET and media requests omit credentials. Use only for content you are allowed to archive, follow the [provider rules](https://e621.net/wiki_pages/2425), and use data exports for bulk research. Remote transfers use original files with checksums. Sample selection is available for offline sources with sample metadata. The development Flatpak has no network permission. The loopback HTTP test requires permission to bind a local socket.
