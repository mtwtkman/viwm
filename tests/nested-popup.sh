#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
fixture=$(realpath "$(dirname "$0")/popup-fixture.py")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp' bash -s -- "$binary" "$fixture" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
export POPUP_FIXTURE=$2
pid=
other_pid=
cleanup() {
    local result=$?
    [[ -z $other_pid ]] || kill "$other_pid" 2>/dev/null || :
    [[ -z $other_pid ]] || wait "$other_pid" 2>/dev/null || :
    [[ -z $pid ]] || kill "$pid" 2>/dev/null || :
    [[ -z $pid ]] || wait "$pid" 2>/dev/null || :
    if [[ -r $XDG_RUNTIME_DIR/client.pid ]]; then
        kill "$(cat "$XDG_RUNTIME_DIR/client.pid")" 2>/dev/null || :
    fi
    if (( result != 0 )); then
        tail -n 100 "$XDG_RUNTIME_DIR/client.log" "$XDG_RUNTIME_DIR/viwm.log" >&2 || :
    fi
    rm -rf -- "$XDG_RUNTIME_DIR"
}
trap cleanup EXIT
cat >"$XDG_RUNTIME_DIR/client" <<'CLIENT'
#!/bin/sh
echo "$$" > "$XDG_RUNTIME_DIR/client.pid"
printf '%s\n' "$WAYLAND_DISPLAY" > "$XDG_RUNTIME_DIR/socket"
unset DISPLAY
export GDK_BACKEND=wayland GSK_RENDERER=cairo WAYLAND_DEBUG=client
exec /usr/bin/python3 -u "$POPUP_FIXTURE" > "$XDG_RUNTIME_DIR/client.log" 2>&1
CLIENT
chmod +x "$XDG_RUNTIME_DIR/client"
"$1" -c "$XDG_RUNTIME_DIR/client" >"$XDG_RUNTIME_DIR/viwm.log" 2>&1 &
pid=$!
log=$XDG_RUNTIME_DIR/client.log
wait_for() {
    local attempt
    for ((attempt=0; attempt<100; ++attempt)); do
        if "$@"; then return 0; fi
        kill -0 "$pid" 2>/dev/null || break
        sleep .1
    done
    printf 'Timed out waiting for: %s\n' "$*" >&2
    return 1
}
host_ready() {
    local ids
    ids=$(xdotool search --onlyvisible --pid "$pid" 2>/dev/null) || return 1
    host=${ids%%$'\n'*}
    [[ -n $host ]]
}
count_matches() {
    [[ $(grep -Ec "$1" "$log" || :) -ge $2 ]]
}
# Popup configure only establishes geometry; its buffer may not yet be
# committed/presented. Match the Nth popup to its wl_surface and wait for
# an actual frame callback from that surface before interacting with it.
popup_painted() {
    python3 - "$log" "$1" <<'PYTHON'
import re
import sys

surfaces = {}
popups = []
callbacks = set()
target = int(sys.argv[2])
surface = None
with open(sys.argv[1]) as log:
    for line in log:
        match = re.search(r'-> .*get_xdg_surface\(new id xdg_surface[@#](\d+), wl_surface[@#](\d+)\)', line)
        if match:
            surfaces[match[1]] = match[2]
        match = re.search(r'-> xdg_surface[@#](\d+)\.get_popup\(new id xdg_popup[@#](\d+)', line)
        if match:
            popups.append(match[1])
            if len(popups) == target:
                surface = surfaces.get(match[1])
                callbacks.clear()
        if surface is not None:
            match = re.search(r'-> wl_surface[@#]' + surface + r'\.frame\(new id wl_callback[@#](\d+)\)', line)
            if match:
                callbacks.add(match[1])
            match = re.search(r'wl_callback[@#](\d+)\.done\(', line)
            if match and match[1] in callbacks:
                sys.exit(0)
sys.exit(1)
PYTHON
}
wait_for host_ready
xdotool windowfocus --sync "$host"
wait_for grep -Eq 'wl_surface[@#][0-9]+\.attach\(wl_buffer[@#][0-9]+' "$log"
# Client-side attach is logged before the compositor processes commit.
# Wait for the mapped/focused parent and pointer enter before the first click.
wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$log"
xdotool mousemove --window "$host" 95 125
wait_for grep -Eq 'wl_pointer[@#][0-9]+\.enter\(' "$log"
xdotool click 1
wait_for count_matches 'xdg_popup[@#][0-9]+\.grab\(' 1
wait_for count_matches 'xdg_popup[@#][0-9]+\.configure\(' 1
wait_for popup_painted 1
read -r px py pw ph < <(sed -nE 's/.*xdg_popup[@#][0-9]+\.configure\((-?[0-9]+), (-?[0-9]+), ([0-9]+), ([0-9]+)\).*/\1 \2 \3 \4/p' "$log" | tail -n1)
xdotool mousemove --window "$host" "$((px+pw/2))" "$((24+py+ph/2))" click 1
wait_for count_matches 'SELECTED' 1
wait_for count_matches 'CLOSED' 1
xdotool mousemove --window "$host" 95 125 click 1
wait_for count_matches 'xdg_popup[@#][0-9]+\.grab\(' 2
wait_for count_matches 'xdg_popup[@#][0-9]+\.configure\(' 2
wait_for popup_painted 2
xdotool key Escape
wait_for count_matches 'CLOSED' 2
xdotool mousemove --window "$host" 95 125 click 1
wait_for count_matches 'xdg_popup[@#][0-9]+\.grab\(' 3
wait_for count_matches 'xdg_popup[@#][0-9]+\.configure\(' 3
wait_for popup_painted 3
xdotool mousemove --window "$host" 500 300 click 1
wait_for count_matches 'CLOSED' 3
printf 'GTK menu accepted pointer selection and dismissed on Escape and an outside click.\n'

# Leave an unrelated tiled window after the dialog's parent in the tree.
# Focusing the last tile on dialog close would send input to wev instead.
WAYLAND_DISPLAY=$(cat "$XDG_RUNTIME_DIR/socket") stdbuf -oL wev > "$XDG_RUNTIME_DIR/other.log" 2>&1 &
other_pid=$!
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$XDG_RUNTIME_DIR/other.log"
xdotool mousemove --window "$host" 95 205 click 1
wait_for grep -Eq 'xdg_toplevel[@#][0-9]+\.set_parent\(xdg_toplevel' "$log"
dialog_id=$(sed -nE 's/.*(xdg_toplevel[@#][0-9]+)\.set_parent\(xdg_toplevel.*/\1/p' "$log" | tail -n1)
wait_for grep -Eq "$dialog_id\\.configure\\(" "$log"
xdotool key Super_L+Escape colon q Return
wait_for grep -Eq "$dialog_id\\.destroy\\(" "$log"
wait_for count_matches 'DIALOG CLOSED' 1
xdotool key i x
wait_for count_matches 'PARENT RECEIVED X' 1
if grep -Fq "utf8: 'x'" "$XDG_RUNTIME_DIR/other.log"; then
    printf 'Closing a dialog sent input to an unrelated window.\n' >&2
    exit 1
fi
printf 'Closing the GTK transient returned keyboard focus to its own parent.\n'
INNER
