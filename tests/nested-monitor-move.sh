#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp -noreset' bash -s -- "$binary" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1 VIWM_TEST_DUAL_OUTPUT=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
export XDG_CONFIG_HOME="$XDG_RUNTIME_DIR/config" XDG_CACHE_HOME="$XDG_RUNTIME_DIR/cache"
d=$XDG_RUNTIME_DIR
pid=
children=()
cleanup() {
    local result=$?
    for child in "${children[@]}" "$pid"; do
        [[ -z $child ]] || kill "$child" 2>/dev/null || :
        [[ -z $child ]] || wait "$child" 2>/dev/null || :
    done
    if [[ -r $d/client.pid ]]; then kill "$(cat "$d/client.pid")" 2>/dev/null || :; fi
    if (( result != 0 )); then tail -n 80 "$d/"*.log >&2 || :; fi
    rm -rf -- "$d"
}
trap cleanup EXIT
cat >"$d/client" <<'CLIENT'
#!/bin/sh
echo "$$" > "$XDG_RUNTIME_DIR/client.pid"
printf '%s\n' "$WAYLAND_DISPLAY" > "$XDG_RUNTIME_DIR/socket"
exec stdbuf -oL wev > "$XDG_RUNTIME_DIR/a.log" 2>&1
CLIENT
chmod +x "$d/client"
"$1" --no-startup -c "$d/client" >"$d/viwm.log" 2>&1 &
pid=$!
wait_for() {
    local attempt
    for ((attempt=0; attempt<120; ++attempt)); do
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
enter_pattern='wl_keyboard[^]]*\][[:space:]]+enter:'
wait_for host_ready
xdotool windowfocus --sync "$host"
wait_for grep -Eq "$enter_pattern" "$d/a.log"
width=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
host_height=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^HEIGHT=//p')
half=$((width / 2))
bw=$((width - half))
bl=$((bw / 2))
br=$((bw - bl))
h=$((host_height - 24))
ht=$((h / 2))
hb=$((h - ht))
geometry() {
    local latest
    latest=$(sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+); height: ([0-9]+)$/\1 \2/p' "$d/$1.log" | tail -n1)
    [[ $latest == "$2 $3" ]]
}
key_received() { grep -Fq "utf8: '$2'" "$d/$1.log"; }
new_client() {
    WAYLAND_DISPLAY=$(cat "$d/socket") stdbuf -oL wev >"$d/$1.log" 2>&1 &
    children+=("$!")
    wait_for grep -Eq "$enter_pattern" "$d/$1.log"
}
# A configure is not proof the client has committed its newly sized
# buffer. Wait for a real pointer event at the requested pixel before
# clicking, especially when moving a small tile to a larger output tile.
pointer_events() {
    grep -Ec 'wl_pointer[^]]*\][[:space:]]+(enter|motion):' "$d/$1.log" || :
}
pointer_hit() {
    xdotool mousemove --window "$host" "$(($1 - 1))" "$2" mousemove --window "$host" "$1" "$2"
    (( $(pointer_events "$3") > $4 ))
}
click_key() {
    local before
    before=$(pointer_events "$4")
    wait_for pointer_hit "$1" "$2" "$4" "$before"
    xdotool click 1 key "$3"
    wait_for key_received "$4" "$3"
}

# A | B: A has one window, B has a left full-height window plus
# two windows above/below in its right column.
wait_for geometry a "$half" "$h"
xdotool mousemove --window "$host" "$((half + 30))" 80 click 1
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+leave:' "$d/a.log"
new_client b1
wait_for geometry b1 "$bw" "$h"
xdotool key Super_L+Escape v i
new_client b2
wait_for geometry b1 "$((bl - 1))" "$h"
wait_for geometry b2 "$br" "$h"
xdotool key Super_L+Escape s i
new_client b3
wait_for geometry b2 "$br" "$((ht - 1))"
wait_for geometry b3 "$br" "$hb"
click_key "$((half + bl + 20))" 80 a b2

# First move promotes the short tile beside the long pane on its approach
# side (Sway's cousin promotion). Second move swaps the now-aligned tiles.
# Only the third move crosses to A's right-hand edge.
xdotool key Super_L+Shift_L+h b
wait_for key_received b2 b
wait_for geometry b3 "$br" "$h"
wait_for geometry b1 "$((bl / 2 - 1))" "$h"
wait_for geometry b2 "$((bl - bl / 2 - 1))" "$h"
click_key "$((half + 20))" 80 u b1
click_key "$((half + bl / 2 + 10))" 80 v b2
xdotool key Super_L+Shift_L+h w
wait_for key_received b2 w
wait_for geometry b2 "$((bl / 2 - 1))" "$h"
click_key "$((half + 20))" 80 z b2
xdotool key Super_L+Shift_L+h c
wait_for key_received b2 c
wait_for geometry b1 "$((bl - 1))" "$h"
wait_for geometry b3 "$br" "$h"
wait_for geometry a "$((half / 2 - 1))" "$h"
wait_for geometry b2 "$((half - half / 2))" "$h"
click_key "$((half - 20))" 80 d b2

# Returning via Normal uses the same direction-aware logic. The moved
# client must be at B's left edge, not split below/after the old target.
xdotool key Super_L+Escape Shift_L+l i e
wait_for key_received b2 e
wait_for geometry a "$half" "$h"
wait_for geometry b2 "$((bl / 2 - 1))" "$h"
wait_for geometry b1 "$((bl - bl / 2 - 1))" "$h"
wait_for geometry b3 "$br" "$h"
click_key "$((half + 20))" 80 f b2
click_key "$((half + bl / 2 + 10))" 80 g b1
click_key "$((width - 20))" 80 h b3

# Direct focus crosses the edge from A into the moved client. Neither
# Normal nor Insert shortcuts change the direction of transfer.
click_key 20 80 j a
xdotool key Super_L+l k
wait_for key_received b2 k
xdotool key Super_L+Shift_L+h l
wait_for key_received b2 l
wait_for geometry b1 "$((bl - 1))" "$h"
wait_for geometry b3 "$br" "$h"
xdotool key Super_L+Shift_L+l m
wait_for key_received b2 m
click_key "$((half + 20))" 80 n b2
# A | B, now put a T junction on A's right edge. Moving a2 right
# must first promote locally to a full-height third column (a, a3, a2),
# even though B exists. Only the next right move may cross to B.
click_key 20 80 x a
xdotool key Super_L+Escape v i
new_client a2
wait_for geometry a "$((half / 2 - 1))" "$h"
wait_for geometry a2 "$((half - half / 2))" "$h"
xdotool key Super_L+Escape s i
new_client a3
wait_for geometry a2 "$((half - half / 2))" "$((ht - 1))"
wait_for geometry a3 "$((half - half / 2))" "$hb"
click_key "$((half - 20))" 80 r a2
xdotool key Super_L+Shift_L+l s
wait_for key_received a2 s
wait_for geometry a "$((half / 4 - 1))" "$h"
wait_for geometry a3 "$((half / 2 - half / 4 - 1))" "$h"
wait_for geometry a2 "$((half - half / 2))" "$h"
click_key 20 80 t a
click_key "$((half / 4 + 20))" 80 t a3
click_key "$((half - 20))" 80 t a2
xdotool key Super_L+Shift_L+l o
wait_for key_received a2 o
wait_for geometry a "$((half / 2 - 1))" "$h"
wait_for geometry a3 "$((half - half / 2))" "$h"
click_key "$((half + 20))" 80 p a2
printf 'Nested edge tiles promote locally before crossing to the adjacent output.\n'
printf 'Asymmetric T-junction and repeated A/B directional moves preserve surviving columns, enter the near edge, and keep keyboard/pointer focus correct.\n'
INNER
