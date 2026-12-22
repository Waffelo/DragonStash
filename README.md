# DragonStash

![DragonStash](data/branding/logo.png)

Local image library for Linux. Explore local images and videos offline without credentials.

## Launch

Install Rust with Cargo, GTK 4.14+, Libadwaita 1.7+, development headers, pkg-config, a C compiler, libwebp, libsecret, GStreamer (core, app and playback plugins), FFmpeg with ffprobe and blueprint-compiler. Python 3 generates test images. Use Meson and Ninja for the installable build.

```sh
cargo run --locked
```

Choose a folder for your stash, then **Import files** from the main menu or drop images and videos onto the window. When a collection is open, imported files join that collection, including files already in the stash. Files already inside the stash stay in place; external files are copied to its root. Identical content is reused. The status bar reports added, existing and failed files; a bad file does not stop the rest.

The inspector marks manual imports and lets you add personal tags and notes, including to files with no e621 post. Categorized tags in an adjacent `name.json` or `name.png.json` are imported too, for example `{"tags":{"artist":["example"],"general":["sky"]}}`.

Search with `sky -rain`, `tag:sky`, `file:Summit`, `id:4821930`, `type:gif`, `rating:s` or `source:local`. The filter picker includes **Source**; use `source:e621` or `-source:e621` to include or exclude linked e621 files. Source is separate from import method: manually importing an already-linked e621 file keeps its e621 origin. Select several files with Ctrl or Shift to favorite, tag or collect them together. Right-click a file, collection or saved search for more actions. Favorites, personal tags, notes and collections are local and are never changed by a sync.

Use **W/A/S/D** to move around the library or e621 grid. Click to select; double-click or press Enter or Space to open the viewer. There, **A/D** steps between files, **W/S** adjusts volume and **Space** plays or pauses. In the local viewer, **Ctrl + scroll** zooms around the pointer; drag to pan a zoomed image. GIFs start automatically. Click a sidebar heading to collapse it or use its **…** menu to move it.

**Preferences → Storage & files → Write tags into files** embeds tags in downloaded PNG, JPEG, WebP, GIF, MP4 and WebM files up to 128 MiB. For selected files use **Write tags into file** in the file menu. See the [metadata standard](docs/metadata.md) for format limits and verification.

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
meson setup build --buildtype=release
meson compile -C build
meson test -C build --print-errorlogs
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
tools/headless.sh cargo test --locked explorer_smoke -- --ignored
```

The last test drives the real window in an invisible KWin session. Set DRAGONSTASH_SCREENSHOTS to a folder to save each screen.

### Flatpak development build

Builder downloads and verifies crates before compilation. Once the SDK and sources are cached, add `--disable-download` to build offline.

```sh
flatpak run org.flatpak.Builder --user --force-clean --disable-rofiles-fuse build-flatpak flatpak/io.github.dragonstash.DragonStash.json
```

After changing `Cargo.lock`, regenerate the source list and commit both files together:

```sh
flatpak run --command=flatpak-cargo-generator org.flatpak.Builder Cargo.lock -o flatpak/cargo-sources.json
```

Open [The night shift](tools/office.html) in a narrow browser window alongside Codex for an animated snapshot of the initial team.

## Sync and downloads

Open **Sync & accounts** and choose **Add account**. To try it without an account, pick **Use an offline folder instead** and select a generated provider folder.

```sh
python3 tools/fixtures.py "$(mktemp -d)/provider" --provider
```

**Sync now** checks favorites, restores missing files first and then downloads new ones. Quick syncs stop at known favorites. A full sync runs at least weekly and is the only one that marks posts as unfavorited. Local files are always kept. A file you delete by hand comes back while its post is still a favorite. Schedules run while DragonStash is open. Interrupted downloads stay queued and continue where they stopped if the server allows it.

The e621 mode is experimental and has only been tested against mock responses. API keys are stored in the system keyring. Account requests are read-only and media requests carry no credentials. Archive only what you are allowed to, follow the [provider rules](https://e621.net/wiki_pages/2425), and use data exports for bulk research.

## Browse e621

**Browse**, **Starred** (your e621 favorites) and **Browse pools** use your connected account and respect its blacklist. Open a post to vote, favorite, comment or download it. **Download pool** adds a comic to your stash, where it can be read in order under **Pools**. Votes, favorites and comments are public actions on your account and are sent only when you click.

## License

DragonStash is free software under the [GNU General Public License](LICENSE), version 3 or later.
