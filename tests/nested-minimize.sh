#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "$1")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp -noreset' bash -s -- "$binary" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
d=$XDG_RUNTIME_DIR
export XDG_CONFIG_HOME="$d/config" XDG_CACHE_HOME="$d/cache"
mkdir -p "$XDG_CONFIG_HOME/viwm"
cat >"$d/picker" <<'PICKER'
#!/bin/sh
cat >"$XDG_RUNTIME_DIR/rows"
grep -F '[min]' "$XDG_RUNTIME_DIR/rows" | head -n 1
PICKER
chmod +x "$d/picker"
printf 'window_picker = %s\n' "$d/picker" >"$XDG_CONFIG_HOME/viwm/config"
cat >"$d/client" <<'CLIENT'
#!/bin/sh
printf '%s\n' "$$" >"$XDG_RUNTIME_DIR/a.pid"
printf '%s\n' "$WAYLAND_DISPLAY" >"$XDG_RUNTIME_DIR/socket"
exec stdbuf -oL wev >"$XDG_RUNTIME_DIR/a.log" 2>&1
CLIENT
chmod +x "$d/client"
pid=
cleanup() {
    local result=$?
    for file in "$d"/*.pid; do
        [[ ! -r $file ]] || kill "$(cat "$file")" 2>/dev/null || :
    done
    [[ -z $pid ]] || kill "$pid" 2>/dev/null || :
    [[ -z $pid ]] || wait "$pid" 2>/dev/null || :
    if (( result != 0 )); then
        cat "$d/rows" >&2 2>/dev/null || :
        tail -n 90 "$d/"*.log >&2 || :
    fi
    rm -rf -- "$d"
}
trap cleanup EXIT
"$1" --launcher fuzzel --no-startup -c "$d/client" >"$d/viwm.log" 2>&1 &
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
    host=$(printf '%s\n' "$ids" | head -n 1)
    [[ -n $host ]]
}
enter_pattern='wl_keyboard[^]]*\][[:space:]]+enter:'
wait_for host_ready
xdotool windowfocus --sync "$host"
wait_for grep -Eq "$enter_pattern" "$d/a.log"
width=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
host_height=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^HEIGHT=//p')
h=$((host_height-24))
left=$((width/2-1))
right=$((width-width/2))
top=$((h/2-1))
bottom=$((h-h/2))
key_received() { grep -Fq "utf8: '$2'" "$d/$1.log"; }
geometry() {
    [[ $(sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+); height: ([0-9]+)$/\1 \2/p' "$d/$1.log" | tail -n1) == "$2 $3" ]]
}
new_client() {
    WAYLAND_DISPLAY=$(cat "$d/socket") stdbuf -oL wev >"$d/$1.log" 2>&1 &
    printf '%s\n' "$!" >"$d/$1.pid"
    wait_for grep -Eq "$enter_pattern" "$d/$1.log"
}
badge() { python3 tests/toolbar-pixels.py "$host" strip-hash 8 0 24 24; }
badge_changed() { [[ $(badge) != "$1" ]]; }
badge_restored() { [[ $(badge) == "$1" ]]; }
ex() {
    xdotool key Super_L+Shift_L+semicolon
    xdotool type --delay 20 "$1"
    xdotool key Return
}
more_enters() { [[ $(grep -Ec "$enter_pattern" "$d/$1.log" || :) -gt $2 ]]; }
blank() {
    python3 tests/toolbar-pixels.py "$host" pixel 10 100 191919 ||
    python3 tests/toolbar-pixels.py "$host" pixel 10 100 1A1A1A
}
dead() { ! kill -0 "$(cat "$d/$1.pid")" 2>/dev/null; }

# A | B,C: minimize B, its sibling C takes the full right branch.
xdotool key Super_L+Escape v i
new_client b
wait_for geometry a "$left" "$h"
wait_for geometry b "$right" "$h"
xdotool key Super_L+Escape s i
new_client c
wait_for geometry a "$left" "$h"
wait_for geometry b "$right" "$top"
wait_for geometry c "$right" "$bottom"
xdotool key Super_L+k 1
wait_for key_received b 1
normal_badge=$(badge)
xdotool key Super_L+m 2
wait_for key_received c 2
wait_for geometry c "$right" "$h"
wait_for geometry a "$left" "$h"
wait_for badge_changed "$normal_badge"
star_badge=$(badge)
! key_received b 2
# Restore from a different window and recover the original split.
xdotool key Super_L+h Super_L+m 3
wait_for key_received b 3
wait_for geometry a "$left" "$h"
wait_for geometry b "$right" "$top"
wait_for geometry c "$right" "$bottom"
wait_for badge_restored "$normal_badge"

# Changing the layout while B is minimized triggers ordinary focused split
# placement: new window D splits C, then restoring B joins A's parallel row.
xdotool key Super_L+m
wait_for geometry c "$right" "$h"
new_client d
wait_for geometry c "$right" "$top"
wait_for geometry d "$right" "$bottom"
xdotool key Super_L+h Super_L+Escape v i Super_L+m 4
wait_for key_received b 4
group=$((width*2/3))
wait_for geometry a "$((group/2-1))" "$h"
wait_for geometry b "$((group-group/2-1))" "$h"
wait_for geometry c "$((width-group))" "$top"
wait_for geometry d "$((width-group))" "$bottom"
wait_for badge_restored "$normal_badge"

# A floating window cannot be minimized, but with a tile minimized, a
# focused float can invoke restore. Neither changes the float's geometry.
xdotool key Super_L+Shift_L+space
wait_for geometry b "$((width*2/3))" "$((h*2/3))"
xdotool key Super_L+m 5
wait_for key_received b 5
wait_for badge_restored "$normal_badge"
xdotool key Super_L+space Super_L+m
wait_for badge_changed "$normal_badge"
xdotool key Super_L+space 6
wait_for key_received b 6
xdotool key Super_L+m 7
wait_for key_received d 7
wait_for badge_restored "$normal_badge"
wait_for geometry b "$((width*2/3))" "$((h*2/3))"
printf 'Minimize restores original split or uses current placement; floats are excluded but can invoke restore.\n'

# Detach D into an independent tab then minimize its only window. That
# blank page persists, and *1 is still shown while another page is active.
xdotool key Super_L+Shift_L+t
wait_for geometry d "$width" "$h"
xdotool key Super_L+m
wait_for blank
wait_for badge_restored "$star_badge"
xdotool key Super_L+Shift_L+g
wait_for badge_restored "$star_badge"
before=$(grep -Ec "$enter_pattern" "$d/d.log")
ex ls
wait_for more_enters d "$before"
xdotool key 8
wait_for key_received d 8
grep -Fq '[1:2]' "$d/rows"
wait_for geometry d "$width" "$h"
wait_for badge_restored "$normal_badge"
printf 'A minimized-only tab persists when hidden and :ls restores its client; workspace marker is shared across pages.\n'

# A minimized-only numbered workspace persists even when not visible.
xdotool key Super_L+7
new_client e
xdotool key Super_L+m
wait_for blank
ex q
kill -0 "$(cat "$d/e.pid")"
xdotool key Super_L+1
before=$(grep -Ec "$enter_pattern" "$d/e.log")
ex ls
wait_for more_enters e "$before"
xdotool key 9
wait_for key_received e 9
grep -Fq '[7:1]' "$d/rows"
xdotool key Super_L+m
wait_for blank
before=$(grep -Ec "$enter_pattern" "$d/d.log")
ex tabc
wait_for dead e
wait_for more_enters d "$before"
xdotool key 0
wait_for key_received d 0
printf 'Minimized-only workspace is retained; :q cannot target its hidden client, but :tabc closes it and returns focus.\n'

# :qa includes a minimized window on a hidden tab and a visible window
# from the same workspace, without closing the previously selected group.
xdotool key Super_L+8
new_client f
new_client g
xdotool key Super_L+Shift_L+t Super_L+m
wait_for blank
xdotool key Super_L+Shift_L+g
before=$(grep -Ec "$enter_pattern" "$d/d.log")
ex qa
wait_for dead f
wait_for dead g
wait_for more_enters d "$before"
xdotool key F7
wait_for grep -Fq 'sym: F7' "$d/d.log"
kill -0 "$(cat "$d/a.pid")" "$(cat "$d/b.pid")" "$(cat "$d/c.pid")" "$(cat "$d/d.pid")"
printf ':qa closed both visible and minimized hidden-tab clients while preserving the other workspace.\n'
INNER
