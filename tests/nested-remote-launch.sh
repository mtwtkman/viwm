#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
sources=$(realpath "$(dirname "$0")")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp -noreset' bash -s -- "$binary" "$sources" "${2:-wofi}" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET XDG_ACTIVATION_TOKEN
export LIBGL_ALWAYS_SOFTWARE=1 GDK_BACKEND=wayland NO_AT_BRIDGE=1 GTK_USE_PORTAL=0
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
d=$XDG_RUNTIME_DIR
export XDG_CONFIG_HOME="$d/config" XDG_DATA_HOME="$d/data" XDG_CACHE_HOME="$d/cache"
export XDG_DATA_DIRS="$d/system:/usr/local/share:/usr/share"
export REAL_LAUNCHER
if [[ $3 == serialless ]]; then REAL_LAUNCHER="$d/serialless"; else REAL_LAUNCHER=$(command -v "$3"); fi
mkdir -p "$d/bin" "$XDG_DATA_HOME/applications" "$d/system"
pid=
launcher_kind=$3
cleanup() {
    local rc=$?
    if [[ -n $pid ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; fi
    for file in "$d/client.pid" "$d/launcher.pid"; do
        if [[ -s $file ]]; then kill "$(cat "$file")" 2>/dev/null || :; fi
    done
    if (( rc )); then tail -n 100 "$d/"*.log >&2 || :; fi
    rm -rf -- "$d"
}
trap cleanup EXIT
protocols=$(pkg-config --variable=pkgdatadir wayland-protocols)
for name in xdg-shell xdg-activation-v1; do
    if [[ $name == xdg-shell ]]; then xml=$protocols/stable/xdg-shell/xdg-shell.xml
    else xml=$protocols/staging/xdg-activation/xdg-activation-v1.xml; fi
    wayland-scanner client-header <"$xml" >"$d/$name-client-protocol.h"
    wayland-scanner private-code <"$xml" >"$d/$name-protocol.c"
done
cc -Wall -Wextra -Werror -I"$d" "$2/remote-launch-client.c" "$d/xdg-shell-protocol.c" \
    "$d/xdg-activation-v1-protocol.c" $(pkg-config --cflags --libs wayland-client) -o "$d/remote"
if [[ $3 == serialless ]]; then
    xml=${VIWM_TEST_WLR_LAYER_SHELL_XML:-}
    if [[ -z $xml ]]; then
        xml=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -name wlr-layer-shell-unstable-v1.xml -print -quit)
    fi
    test -f "$xml"
    wayland-scanner client-header <"$xml" >"$d/wlr-layer-shell-client-protocol.h"
    wayland-scanner private-code <"$xml" >"$d/wlr-layer-shell-protocol.c"
    cc -Wall -Wextra -Werror -I"$d" "$2/serialless-launcher.c" "$d/xdg-shell-protocol.c" \
        "$d/xdg-activation-v1-protocol.c" "$d/wlr-layer-shell-protocol.c" \
        $(pkg-config --cflags --libs wayland-client) -o "$d/serialless"
fi
mkfifo "$d/commands"
exec 3<>"$d/commands"
cat >"$d/client" <<'CLIENT'
#!/bin/sh
echo "$$" >"$XDG_RUNTIME_DIR/client.pid"
exec "$XDG_RUNTIME_DIR/remote" <"$XDG_RUNTIME_DIR/commands" >"$XDG_RUNTIME_DIR/client.log" 2>&1
CLIENT
cat >"$d/bin/$3" <<'LAUNCHER'
#!/bin/sh
echo "$$" >"$XDG_RUNTIME_DIR/launcher.pid"
export WAYLAND_DEBUG=client
exec "$REAL_LAUNCHER" "$@" 2>"$XDG_RUNTIME_DIR/launcher.log"
LAUNCHER
cat >"$d/selected" <<'SELECTED'
#!/bin/sh
# Deliberately never connect to the per-launch socket. A remote command
# delivers the token to the persistent client instead, as Firefox does.
printf '%s %s\n' "$WAYLAND_DISPLAY" "${XDG_ACTIVATION_TOKEN:-}" >"$XDG_RUNTIME_DIR/selected.log"
test -n "${XDG_ACTIVATION_TOKEN:-}" || exit 2
printf '%s %s\n' "$(cat "$XDG_RUNTIME_DIR/mode")" "$XDG_ACTIVATION_TOKEN" >"$XDG_RUNTIME_DIR/commands"
SELECTED
chmod +x "$d/client" "$d/bin/$3" "$d/selected"
cat >"$XDG_DATA_HOME/applications/viwm-remote.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=VIWM Remote Fixture
Exec=$d/selected
DBusActivatable=false
DESKTOP
export PATH="$d/bin:$PATH"
if [[ $3 == wofi ]]; then launcher_command='wofi --show drun'
elif [[ $3 == serialless ]]; then launcher_command='serialless'
else launcher_command='fuzzel'; fi
"$1" --launcher "$launcher_command" --no-startup -c "$d/client" >"$d/viwm.log" 2>&1 &
pid=$!
wait_for() {
    for ((i=0; i<100; ++i)); do
        if "$@"; then return 0; fi
        kill -0 "$pid" 2>/dev/null || break
        sleep .1
    done
    printf 'Timed out: %s\n' "$*" >&2
    return 1
}
host_ready() {
    local ids
    ids=$(xdotool search --onlyvisible --pid "$pid" 2>/dev/null) || return 1
    host=${ids%%$'\n'*}
    [[ -n $host ]]
}
wait_for host_ready
xdotool windowfocus --sync "$host"
w=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
h=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^HEIGHT=//p')
h=$((h - 24))
wait_for grep -Fxq "ready 0 $w $h" "$d/client.log"
launch() {
    local ex=$1 mode=$2
    printf '%s\n' "$mode" >"$d/mode"
    rm -f "$d/launcher.log" "$d/launcher.pid" "$d/selected.log"
    xdotool key Super_L+Escape colon
    xdotool type "$ex"
    xdotool key Return
    if [[ $launcher_kind != serialless ]]; then
        wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$d/launcher.log"
        xdotool type --delay 25 'VIWM Remote Fixture'
        sleep .3
        xdotool key Return
    fi
    wait_for grep -Eq '^viwm-launch-[^ ]+ [^ ]+$' "$d/selected.log"
    launcher_gone() { [[ -s $d/launcher.pid ]] && ! kill -0 "$(cat "$d/launcher.pid")" 2>/dev/null; }
    wait_for launcher_gone
}
# Unlike a new process, all windows below have the same Wayland client.
# Verify full-width new tabs on both sides of the first-buffer boundary,
# and explicit horizontal placement of a remote launch after mapping.
launch tab early
wait_for grep -Fxq "ready 1 $w $h" "$d/client.log"
launch sp late
wait_for grep -Fxq "ready 2 $w $((h - h / 2))" "$d/client.log"
launch tab late
wait_for grep -Fxq "ready 3 $w $h" "$d/client.log"
# Selecting an already existing window with a fresh launch capability must
# not move it to another tab or resize it.
launch tab existing
wait_for grep -Fxq 'existing activated' "$d/client.log"
# Existing-window activation should select the original tab, not create a
# fourth tab. From that tab, gt must select the pair on tab 2.
before=$(grep -c '^focus 2$' "$d/client.log" || :)
xdotool key Super_L+g
focused_pair() {
    if [[ $(grep -c '^focus 2$' "$d/client.log" || :) -gt $before ]]; then return 0; fi
    printf 'poll\n' >&3
    return 1
}
wait_for focused_pair
printf 'Remote %s launch tokens placed fresh toplevels before/after mapping on the original connection; existing activation did not request a new toplevel.\n' "$3"
INNER
