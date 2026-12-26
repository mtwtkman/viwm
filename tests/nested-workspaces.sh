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
cat >"$d/launcher" <<'LAUNCHER'
#!/bin/sh
name=$(cat "$XDG_RUNTIME_DIR/launch.name")
printf '%s\n' "$name" >>"$XDG_RUNTIME_DIR/launch.calls"
[ "$name" != cancel ] || exit 1
stdbuf -oL wev >"$XDG_RUNTIME_DIR/$name.log" 2>&1 &
echo "$!" >"$XDG_RUNTIME_DIR/$name.pid"
LAUNCHER
chmod +x "$d/launcher"
printf '%s\n' 'workspace_7 = Alt+7' 'move_to_next_tab = Alt+g' 'move_to_prev_tab = Alt+Shift+g' > "$XDG_CONFIG_HOME/viwm/config"
pid=
children=()
cleanup() {
    local result=$?
    for child in "${children[@]}" "$pid"; do
        [[ -z $child ]] || kill "$child" 2>/dev/null || :
        [[ -z $child ]] || wait "$child" 2>/dev/null || :
    done
    if [[ -r $d/client.pid ]]; then kill "$(cat "$d/client.pid")" 2>/dev/null || :; fi
    for file in "$d"/inner*.pid; do
        [[ ! -r $file ]] || kill "$(cat "$file")" 2>/dev/null || :
    done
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
"$1" --launcher "$d/launcher" --no-startup -c "$d/client" >"$d/viwm.log" 2>&1 &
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
workspace_strip() {
    python3 tests/toolbar-pixels.py "$host" strip-hash "$((half + 8))" 0 120 24
}
old_badges=$(workspace_strip)
xdotool key Super_L+8
empty_badge_added() { [[ $(workspace_strip) != "$old_badges" ]]; }
wait_for empty_badge_added
xdotool key Super_L+2
empty_badge_removed() { [[ $(workspace_strip) == "$old_badges" ]]; }
wait_for empty_badge_removed
printf 'Leaving an empty numbered workspace reclaims its badge and ID.\n'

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
twelve_pid=${children[-1]}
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

# A numbered workspace owns independent Vim-like tiled pages. Ordinary
# applications split inside the selected page; :tab/Super+t explicitly launch in new pages.
new_client tabtwo
tabtwo_pid=${children[-1]}
wait_for split_tile twelve
wait_for split_tile tabtwo
latest_geometry() {
    sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+); height: ([0-9]+)$/\1 \2/p' "$d/$1.log" | tail -n1
}
twelve_split=$(latest_geometry twelve)
tabtwo_split=$(latest_geometry tabtwo)
title_strip() {
    python3 tests/toolbar-pixels.py "$host" strip-hash "$((half + 8))" 0 "$((bw / 2 + 64))" 24
}
strip_changed() { [[ $(title_strip) != "$1" ]]; }
strip_restored() { [[ $(title_strip) == "$1" ]]; }
tile_strip=$(title_strip)
printf '%s\n' inner1 >"$d/launch.name"
xdotool key Super_L+t
wait_for grep -Eq "$enter_pattern" "$d/inner1.log"
wait_for geometry inner1 "$bw" "$h"
wait_for strip_changed "$tile_strip"
# Normal app startup stays in the second tab and creates a real split.
new_client inner2
wait_for split_tile inner1
wait_for split_tile inner2
inner1_split=$(latest_geometry inner1)
inner2_split=$(latest_geometry inner2)
second_strip=$(title_strip)
xdotool key Super_L+Escape g t i u
wait_for key_received tabtwo u
! key_received inner2 u
wait_for strip_changed "$second_strip"
first_strip=$(title_strip)
restored_first() {
    [[ $(latest_geometry twelve) == "$twelve_split" &&
       $(latest_geometry tabtwo) == "$tabtwo_split" ]]
}
wait_for restored_first
xdotool key Super_L+Escape g Shift_L+t i v
wait_for key_received inner2 v
wait_for strip_restored "$second_strip"
restored_second() {
    [[ $(latest_geometry inner1) == "$inner1_split" &&
       $(latest_geometry inner2) == "$inner2_split" ]]
}
wait_for restored_second
xdotool key Super_L+1 x
wait_for key_received a x
xdotool key Super_L+9 y
wait_for key_received inner2 y
wait_for strip_restored "$second_strip"
xdotool key Super_L+f
wait_for geometry inner2 "$bw" "$host_height"
xdotool key Super_L+f
wait_for restored_second
wait_for strip_restored "$second_strip"

launch_ex() {
    printf '%s\n' "$1" >"$d/launch.name"
    xdotool key Super_L+Shift_L+semicolon
    xdotool type "$2"
    xdotool key Return
    wait_for grep -Eq "$enter_pattern" "$d/$1.log"
}
launch_ex inner3 tab
wait_for geometry inner3 "$bw" "$h"
wait_for strip_changed "$second_strip"
launch_ex inner4 sp
wait_for geometry inner3 "$bw" "$((ht - 1))"
wait_for geometry inner4 "$bw" "$hb"
launch_ex inner5 vsp
wait_for geometry inner4 "$((bw / 2 - 1))" "$hb"
wait_for geometry inner5 "$((bw - bw / 2))" "$hb"
third_strip=$(title_strip)
# Closing windows within a page never deletes the page until its last
# window disappears, then selects the preceding page of the same workspace.
kill "$(cat "$d/inner5.pid")"
wait_for geometry inner4 "$bw" "$hb"
wait_for strip_restored "$third_strip"
kill "$(cat "$d/inner4.pid")"
wait_for geometry inner3 "$bw" "$h"
wait_for strip_restored "$third_strip"
kill "$(cat "$d/inner3.pid")"
wait_for restored_second
wait_for strip_restored "$second_strip"
xdotool key z
wait_for key_received inner2 z

# Removing the hidden first page reduces the count without stealing focus.
kill "$twelve_pid" "$tabtwo_pid"
wait_for strip_changed "$second_strip"
wait_for restored_second
xdotool key Super_L+Escape g t i w
wait_for key_received inner2 w
# Canceling a new-tab launcher must not create an empty page.
single_strip=$(title_strip)
printf '%s\n' cancel >"$d/launch.name"
xdotool key Super_L+t
wait_for grep -Fxq cancel "$d/launch.calls"
wait_for strip_restored "$single_strip"
wait_for geometry a "$half" "$h"

# Detach the existing focused client, preserving its fullscreen state while
# the sibling's source page expands. No launcher is invoked and all pages
# stay in workspace 9 on B.
launch_calls=$(wc -l <"$d/launch.calls")
xdotool key Super_L+f
wait_for geometry inner2 "$bw" "$host_height"
xdotool key Super_L+Shift_L+t 3
wait_for key_received inner2 3
wait_for geometry inner2 "$bw" "$host_height"
xdotool key Super_L+f
wait_for geometry inner2 "$bw" "$h"
wait_for strip_changed "$single_strip"
detached_strip=$(title_strip)
xdotool key Super_L+Shift_L+g 4
wait_for key_received inner1 4
wait_for geometry inner1 "$bw" "$h"
wait_for strip_changed "$detached_strip"
xdotool key Super_L+g 5
wait_for key_received inner2 5
wait_for strip_restored "$detached_strip"
# Detaching a sole window would only replace the page; leave it unchanged.
xdotool key Super_L+Shift_L+t 6
wait_for key_received inner2 6
wait_for strip_restored "$detached_strip"
[[ $(wc -l <"$d/launch.calls") == "$launch_calls" ]]
# Direct tab switching does not change the active workspace or monitor.
xdotool key Super_L+1 7
wait_for key_received a 7
xdotool key Super_L+9 8
wait_for key_received inner2 8
wait_for strip_restored "$detached_strip"
xdotool key Super_L+Shift_L+g 9
wait_for key_received inner1 9

# A floating window retains its geometry when detached through Ex. Its
# source and the other previously detached tab remain independently visible.
new_client detachfloat
xdotool key Super_L+Shift_L+space
wait_for geometry detachfloat "$((bw * 2 / 3))" "$((h * 2 / 3))"
float_size=$(latest_geometry detachfloat)
float_before=$(title_strip)
xdotool key Super_L+Shift_L+semicolon
xdotool type 'tabdetach'
xdotool key Return 0
wait_for key_received detachfloat 0
wait_for geometry detachfloat "$((bw * 2 / 3))" "$((h * 2 / 3))"
wait_for strip_changed "$float_before"
float_strip=$(title_strip)
xdotool key Super_L+Shift_L+g F7
wait_for grep -Fq 'sym: F7' "$d/inner1.log"
wait_for geometry inner1 "$bw" "$h"
xdotool key Super_L+g F8
wait_for grep -Fq 'sym: F8' "$d/detachfloat.log"
[[ $(latest_geometry detachfloat) == "$float_size" ]]
wait_for strip_restored "$float_strip"
xdotool key Super_L+g F9
wait_for grep -Fq 'sym: F9' "$d/inner2.log"
wait_for geometry inner2 "$bw" "$h"
xdotool key Super_L+g F10
wait_for grep -Fq 'sym: F10' "$d/inner1.log"
wait_for geometry a "$half" "$h"
[[ $(wc -l <"$d/launch.calls") == "$launch_calls" ]]
# Move a focused existing tile to another tab of workspace 9.
new_client movehelper
move_ex() {
    xdotool key Super_L+Shift_L+semicolon
    xdotool type "$1"
    xdotool key Return
}
move_ex 'sp t 3'
wait_for geometry inner2 "$bw" "$((ht - 1))"
wait_for geometry movehelper "$bw" "$hb"
xdotool key F11
wait_for grep -Fq 'sym: F11' "$d/movehelper.log"
move_ex 'vsp t 1'
wait_for geometry inner1 "$((bw / 2 - 1))" "$h"
wait_for geometry movehelper "$((bw - bw / 2))" "$h"
xdotool key 2
wait_for key_received movehelper 2
# Current and invalid tab numbers must leave placement and focus intact.
move_ex 'sp t 1'
move_ex 'vsp t 99'
xdotool key 3
wait_for key_received movehelper 3
wait_for geometry inner1 "$((bw / 2 - 1))" "$h"
wait_for geometry movehelper "$((bw - bw / 2))" "$h"
[[ $(wc -l <"$d/launch.calls") == "$launch_calls" ]]
xdotool key Super_L+Shift_L+g F12
wait_for grep -Fq 'sym: F12' "$d/inner2.log"
move_ex 'sp t 1'
wait_for geometry inner2 "$((bw - bw / 2))" "$hb"
# The emptied third page is reclaimed; tab 3 no longer exists.
move_ex 'vsp t 3'
xdotool key F5
wait_for grep -Fq 'sym: F5' "$d/inner2.log"
[[ $(wc -l <"$d/launch.calls") == "$launch_calls" ]]
# Optional adjacent actions stay on the source when it still owns windows,
# and wrap at the edge. The relocated client is focused on destination
# only when that tab is explicitly selected.
xdotool key Alt_L+g F6
wait_for grep -Fq 'sym: F6' "$d/movehelper.log"
xdotool key Super_L+g F6
wait_for grep -Fq 'sym: F6' "$d/inner2.log"
new_client relative
xdotool key Alt_L+Shift_L+g F5
wait_for grep -Fq 'sym: F5' "$d/inner2.log"
xdotool key Super_L+Shift_L+g F6
wait_for grep -Fq 'sym: F6' "$d/relative.log"
[[ $(wc -l <"$d/launch.calls") == "$launch_calls" ]]
printf 'Numbered tab split moves preserved the workspace and existing clients; invalid/current tabs were no-ops.\n'
printf 'Super+g/G cycles inner pages; detach moves the existing tiled/fullscreen or floating client without a new launcher or workspace.\n'
printf 'Independent tab pages preserve split trees, global workspace selection, fullscreen and launcher placement; toolbar shows only the current page index/count.\n'
printf 'Global workspace numbers select existing visible/hidden workspaces on the owning monitor, create explicit IDs and preserve both monitors and client focus.\n'
INNER
