# Notes

## Viewer pan regression

Keep the drag controller on the stationary scrolled window. Attaching it to the
picture makes later gesture coordinates include the previous scroll movement.
`explorer_smoke` reproduces this using widget-coordinate transforms over three
successive pointer movements, then checks pointer-anchored wheel zoom.

Run UI tests through `tools/headless.sh` with local fixtures; they never need the
real stash, account or keyring.

## Import checks

`explorer_smoke` emits a GDK file-list drop through the installed window
controller, checks busy/remote-URL rejection, adds a new file, edits its tags and
note through the inspector, and drops it again into a collection alongside a bad
file. It also checks Source filtering and persistence after refresh.

The importer probes media on a worker and continues after individual failures.
It copies external files and never moves the source. A stash must be open before
dropping files. Folder recursion and downloading dropped URLs are not supported.
Native file-manager and Flatpak portal drag delivery still need a user check.
