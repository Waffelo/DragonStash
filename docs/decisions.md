# Decisions

## 2026-12-21 — Bundle supplied branding

Use the supplied PNGs through GResource and install a 512 px desktop icon.
This keeps artwork available in standalone and sandboxed builds, unlike
loading files from the checkout. Preserve the existing Compact controls
and route state illustrations through `widgets::mascot`.
