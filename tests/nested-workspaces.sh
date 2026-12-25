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
mkdir -p "$XDG_CONFIG_HOME/viwm"
printf '%s\n' 'workspace_7 = Alt+7' > "$XDG_CONFIG_HOME/viwm/config"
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
click_key() {
    xdotool mousemove --window "$host" "$1" "$2" click 1 key "$3"
    wait_for key_received "$4" "$3"
}

# Initial workspace 1 is on A, 2 on B. Selecting an existing number
# on another monitor focuses its existing workspace, not a new local tab.
wait_for geometry a "$half" "$h"
xdotool mousemove --window "$host" "$((half + 30))" 80 click 1
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+leave:' "$d/a.log"
new_client b
wait_for geometry b "$bw" "$h"
xdotool key Super_L+1 a
wait_for key_received a a
xdotool key Super_L+2 b
wait_for key_received b b
wait_for geometry a "$half" "$h"
wait_for geometry b "$bw" "$h"

# The configured chord replaces the default, and a new workspace belongs
# to the current output. Neither B's previous client nor A is destroyed.
xdotool key Super_L+7 c
wait_for key_received b c
b_leaves=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+leave:' "$d/b.log" || :)
more_leaves() {
    [[ $(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+leave:' "$d/$1.log" || :) -gt $2 ]]
}
xdotool key Alt_L+7
wait_for more_leaves b "$b_leaves"
new_client seven
wait_for geometry seven "$bw" "$h"
xdotool key d
wait_for key_received seven d

# Numbered Ex command creates a workspace with a number outside digit
# shortcuts. This must not launch the app picker or leak command input.
seven_leaves=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+leave:' "$d/seven.log" || :)
xdotool key Super_L+Shift_L+semicolon
xdotool type 'ws 12'
xdotool key Return
wait_for more_leaves seven "$seven_leaves"
new_client twelve
wait_for geometry twelve "$bw" "$h"
xdotool key e
wait_for key_received twelve e

# Selecting a hidden workspace on another output must restore its
# remembered focus and preserve the remaining monitor's visible layout.
xdotool key Super_L+1 f
wait_for key_received a f
xdotool key Alt_L+7 g
wait_for key_received seven g
click_key "$((half + 30))" 80 h seven
xdotool key Super_L+2 i
wait_for key_received b i
xdotool key Super_L+1 j
wait_for key_received a j
xdotool key Super_L+Shift_L+semicolon
xdotool type 'ws 12'
xdotool key Return k
wait_for key_received twelve k
click_key 30 80 l a
click_key "$((half + 30))" 80 m twelve
wait_for geometry a "$half" "$h"
wait_for geometry twelve "$bw" "$h"
# Move the only window from B's visible workspace 12 to A's visible
# workspace 1. The seat must stay on B, despite A receiving the window.
before=$(grep -Ec "$enter_pattern" "$d/twelve.log")
leaves=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+leave:' "$d/twelve.log" || :)
xdotool key Super_L+Shift_L+1
wait_for more_leaves twelve "$leaves"
split_tile() {
    local latest w hh
    latest=$(sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+); height: ([0-9]+)$/\1 \2/p' "$d/$1.log" | tail -n1)
    read -r w hh <<<"$latest"
    [[ -n $w && -n $hh ]] && (( w > 0 && hh > 0 && w <= half && hh <= h && (w < half || hh < h) ))
}
wait_for split_tile twelve
wait_for split_tile a
[[ $(grep -Ec "$enter_pattern" "$d/twelve.log") == "$before" ]]
xdotool key Super_L+1 n
wait_for key_received twelve n

# Move back to the existing visible empty workspace using Ex; A regains
# its remaining focused window and the moved client cannot steal focus.
xdotool key Super_L+Shift_L+semicolon
xdotool type 'move 12'
xdotool key Return o
wait_for key_received a o
wait_for geometry a "$half" "$h"
wait_for geometry twelve "$bw" "$h"
xdotool key Super_L+Shift_L+semicolon
xdotool type 'ws 12'
xdotool key Return p
wait_for key_received twelve p

# Moving to a new hidden workspace creates it on the current monitor,
# does not follow, and the client becomes visible only when selected.
leaves=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+leave:' "$d/twelve.log" || :)
xdotool key Super_L+Shift_L+9
wait_for more_leaves twelve "$leaves"
xdotool key Super_L+9 q
wait_for key_received twelve q
wait_for geometry twelve "$bw" "$h"
click_key "$((half + 30))" 80 r twelve

# Tabbed view is workspace-local. Preserve the two underlying split sizes
# and the selected tab through switching workspaces and fullscreen.
new_client tabtwo
wait_for split_tile twelve
wait_for split_tile tabtwo
latest_geometry() {
    sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+); height: ([0-9]+)$/\1 \2/p' "$d/$1.log" | tail -n1
}
twelve_split=$(latest_geometry twelve)
tabtwo_split=$(latest_geometry tabtwo)
xdotool key Super_L+t
wait_for geometry tabtwo "$bw" "$h"
click_key "$((half + 30))" 80 s tabtwo
xdotool key Super_L+Escape g t i u
wait_for key_received twelve u
wait_for geometry twelve "$bw" "$h"
! key_received tabtwo u
click_key "$((width - 30))" 80 v twelve
xdotool key Super_L+Escape g Shift_L+t i w
wait_for key_received tabtwo w
wait_for geometry tabtwo "$bw" "$h"
! key_received twelve w

xdotool key Super_L+1 x
wait_for key_received a x
xdotool key Super_L+9 y
wait_for key_received tabtwo y
wait_for geometry tabtwo "$bw" "$h"
xdotool key Super_L+f
wait_for geometry tabtwo "$bw" "$host_height"
xdotool key Super_L+f
wait_for geometry tabtwo "$bw" "$h"
xdotool key Super_L+t
restored_splits() {
    [[ $(latest_geometry twelve) == "$twelve_split" &&
       $(latest_geometry tabtwo) == "$tabtwo_split" ]]
}
wait_for restored_splits
xdotool key Super_L+Escape g t i z
wait_for key_received tabtwo z
! key_received twelve z
wait_for geometry a "$half" "$h"
printf 'Workspace-local tabbed view cycles only its windows, preserves the split ratios, and restores fullscreen and workspace focus.\n'
printf 'Global workspace numbers select existing visible/hidden workspaces on the owning monitor, create explicit IDs and preserve both monitors and client focus.\n'
INNER
