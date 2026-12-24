#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp -noreset' bash -s -- "$binary" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1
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
right=$((width - half))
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

# Two side-by-side clients. Move B down without a neighbor, then left,
# up and right. The selected client retains keyboard focus; mouse clicks
# verify the real screen positions rather than just configure dimensions.
wait_for geometry a "$width" "$h"
xdotool key Super_L+Escape v i
new_client b
wait_for geometry a "$((half - 1))" "$h"
wait_for geometry b "$right" "$h"
xdotool key Super_L+Shift_L+j a
wait_for key_received b a
wait_for geometry a "$width" "$((ht - 1))"
wait_for geometry b "$width" "$hb"
click_key 30 "$((host_height - 30))" b b
click_key 30 80 c a
click_key 30 "$((host_height - 30))" d b

# Repeating the edge move cannot reset an intentional resize.
xdotool key Super_L+Escape Shift_L+equal i e
wait_for key_received b e
resized() {
    local latest
    latest=$(sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+); height: ([0-9]+)$/\1 \2/p' "$d/b.log" | tail -n1)
    read -r w bh <<<"$latest"
    [[ -n $bh ]] && (( bh > hb ))
}
wait_for resized
saved_bh=$bh
xdotool key Super_L+Shift_L+j f
wait_for key_received b f
wait_for geometry b "$width" "$saved_bh"
xdotool key Super_L+equal
wait_for geometry b "$width" "$hb"

# Same action from Normal and the transitional prefix.
xdotool key Super_L+Escape Shift_L+h i g
wait_for key_received b g
wait_for geometry b "$((half - 1))" "$h"
wait_for geometry a "$right" "$h"
click_key 30 80 h b
xdotool key Super_L+w Shift_L+k i
wait_for key_received b i
wait_for geometry b "$width" "$((ht - 1))"
wait_for geometry a "$width" "$hb"
click_key 30 80 j b
xdotool key Super_L+Shift_L+l k
wait_for key_received b k
wait_for geometry b "$right" "$h"
wait_for geometry a "$((half - 1))" "$h"
click_key "$((width - 30))" 80 l b

# T-junction: promote only bottom-right C to the bottom full-width row.
xdotool key Super_L+Escape s i
new_client c
wait_for geometry b "$right" "$((ht - 1))"
wait_for geometry c "$right" "$hb"
xdotool key Super_L+Shift_L+j m
wait_for key_received c m
wait_for geometry c "$width" "$hb"
wait_for geometry a "$((half - 1))" "$((ht - 1))"
wait_for geometry b "$right" "$((ht - 1))"
click_key 30 80 n a
click_key "$((width - 30))" 80 o b
click_key 30 "$((host_height - 30))" p c
printf 'Outer-edge move rotates a two-tile split in all directions, preserves intentional ratios on repetition and promotes a T-junction leaf without changing the surviving divider or focus.\n'
INNER
