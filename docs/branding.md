# Branding

The user-supplied artwork lives in `data/branding/`, copied from
`temporary/DragonStash-ready-to-use/`. Original exports are retained there,
including the 738 px app master. `icons/app-512.png` is a Lanczos downscale
for the desktop's standard 512 × 512 icon directory.

The titlebar and account fallback use `icons/titlebar-64.png`. The full logo
heads the README and the About dialog. `widgets::mascot` selects the empty-stash, searching,
missing-file, error, and stash-found illustrations. The found pose appears
on setup when a stash already has files; it is not shown for an empty stash.

`data/branding.gresource.xml` embeds runtime images in the executable so
Cargo builds, installed builds and Flatpak do not depend on the source tree.
GLib's existing development tools provide `glib-compile-resources`.
Meson installs the desktop PNG under the existing application ID.

The old placeholder SVG is no longer installed.

The main header omits the desktop decoration's `icon`/`menu` entry to avoid
showing a second app icon beside the titlebar artwork. The other window
buttons keep their desktop-configured order.
