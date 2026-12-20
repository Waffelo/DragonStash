#!/bin/sh
# Run a command in an invisible 1280x900 KWin session with its own D-Bus, so
# window tests never appear on the desktop or reach the user's keyring.
# DRAGONSTASH_SCALE=2 tests a HiDPI display of the same logical size.
# Usage: tools/headless.sh cargo test --locked explorer_smoke -- --ignored
set -eu
scale=${DRAGONSTASH_SCALE:-1}
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
{
    printf '#!/bin/sh\nunset DISPLAY\nexport GDK_BACKEND=wayland\n'
    printf 'cd "%s"\n' "$PWD"
    for arg in "$@"; do
        printf "'%s' " "$(printf %s "$arg" | sed "s/'/'\\\\''/g")"
    done
    printf '>"%s/log" 2>&1\necho $? >"%s/code"\n' "$dir" "$dir"
} >"$dir/run"
chmod +x "$dir/run"
dbus-run-session -- kwin_wayland --virtual --scale "$scale" \
    --width $((1280 * scale)) --height $((900 * scale)) \
    --socket "dragonstash-$$" --no-lockscreen --no-global-shortcuts \
    --exit-with-session "$dir/run" >"$dir/kwin" 2>&1 || true
cat "$dir/log" 2>/dev/null || tail -20 "$dir/kwin"
exit "$(cat "$dir/code" 2>/dev/null || echo 1)"
