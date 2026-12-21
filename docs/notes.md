# Notes

## Viewer pan regression

Keep the drag controller on the stationary scrolled window. Attaching it to the
picture makes later gesture coordinates include the previous scroll movement.
`explorer_smoke` reproduces this using widget-coordinate transforms over three
successive pointer movements, then checks pointer-anchored wheel zoom.

Run UI tests through `tools/headless.sh` with local fixtures; they never need the
real stash, account or keyring.
