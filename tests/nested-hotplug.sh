#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
tests=$(realpath "$(dirname "$0")")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp -noreset' bash -s -- "$binary" "$tests" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1 VIWM_TEST_DUAL_OUTPUT=1 VIWM_TEST_OUTPUT_HOTPLUG=1 VIWM_TEST_SESSION_LOCK=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
export XDG_CONFIG_HOME="$XDG_RUNTIME_DIR/config" XDG_CACHE_HOME="$XDG_RUNTIME_DIR/cache"
d=$XDG_RUNTIME_DIR
pid= right= locker=
cleanup() {
    local result=$?
    for child in "$locker" "$right" "$pid"; do
        [[ -z $child ]] || kill "$child" 2>/dev/null || :
        [[ -z $child ]] || wait "$child" 2>/dev/null || :
    done
    if [[ -r $d/client.pid ]]; then kill "$(cat "$d/client.pid")" 2>/dev/null || :; fi
    if (( result != 0 )); then tail -n 100 "$d/"*.log >&2 || :; fi
    rm -rf -- "$d"
}
trap cleanup EXIT
cat >"$d/client" <<'CLIENT'
#!/bin/sh
echo "$$" > "$XDG_RUNTIME_DIR/client.pid"
printf '%s\n' "$WAYLAND_DISPLAY" > "$XDG_RUNTIME_DIR/socket"
exec stdbuf -oL wev > "$XDG_RUNTIME_DIR/left.log" 2>&1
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
wait_for host_ready
xdotool windowfocus --sync "$host"
left=$d/left.log
rightlog=$d/right.log
enter_pattern='wl_keyboard[^]]*\][[:space:]]+enter:'
wait_for grep -Eq "$enter_pattern" "$left"
width=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
height=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^HEIGHT=//p')
half=$((width / 2))
(( width >= 900 ))
current_tile() {
    local geometry
    geometry=$(sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+); height: ([0-9]+)$/\1 \2/p' "$1" | tail -n1)
    [[ $geometry == "$2 $3" ]]
}
wait_for current_tile "$left" "$half" "$((height - 24))"
xdotool mousemove --window "$host" "$((half + 50))" 100 click 1
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+leave:' "$left"
WAYLAND_DISPLAY=$(cat "$d/socket") stdbuf -oL wev >"$rightlog" 2>&1 &
right=$!
wait_for grep -Eq "$enter_pattern" "$rightlog"
wait_for current_tile "$rightlog" "$((width - half))" "$((height - 24))"

# Unplug active right monitor. Its tab is migrated to the surviving output,
# retaining its client and focus; the previous left tab is still reachable.
xdotool windowsize --sync "$host" 700 600
wait_for current_tile "$rightlog" 700 576
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel 0 0 202B43
xdotool key a
wait_for grep -Fq "utf8: 'a'" "$rightlog"
xdotool key Super_L+Escape g t i b
wait_for grep -Fq "utf8: 'b'" "$left"
wait_for current_tile "$left" 700 576

# Replug creates a new output; migrated tabs stay on their surviving monitor.
xdotool windowsize --sync "$host" "$width" "$height"
wait_for current_tile "$left" "$half" "$((height - 24))"
xdotool key Super_L+Escape g t i c
wait_for grep -Fq "utf8: 'c'" "$rightlog"
wait_for current_tile "$rightlog" "$half" "$((height - 24))"
printf 'Simulated output removal migrated active and hidden tabs; replug preserved both clients.\n'

# Real swaylock: unplug/replug while locked. The new output may initially
# be black, but once swaylock attaches it must be protected too. Locker loss
# must leave the entire newly configured framebuffer black.
WAYLAND_DEBUG=client WAYLAND_DISPLAY=$(cat "$d/socket") swaylock --config /dev/null --color 224466 >"$d/lock.log" 2>&1 &
locker=$!
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel 10 100 224466
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel "$((half + 10))" 100 224466
# Keep the surviving monitor's native mode unchanged, as with a physical
# cable disconnect. The earlier unlocked phase also exercised resizing.
printf 'Both lock surfaces are visible; removing right output.\n'
xdotool windowsize --sync "$host" "$half" "$height"
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel 10 100 224466
printf 'Surviving monitor remained protected; re-adding right output.\n'
xdotool windowsize --sync "$host" "$width" "$height"
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel 10 100 224466
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel "$((half + 10))" 100 224466
printf 'Re-added monitor received its own lock surface.\n'
# Also exercise a real lock-surface configure with a different mode size:
# the locker needs callbacks even while its old-sized buffer is hidden.
xdotool windowsize --sync "$host" 700 600
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel 10 100 224466
xdotool windowsize --sync "$host" "$width" "$height"
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel 10 100 224466
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel "$((half + 10))" 100 224466
printf 'Lock client recovered from a mode-size change.\n'
kill "$locker"
wait "$locker" || :
locker=
wait_for python3 "$2/toolbar-pixels.py" "$host" black "$width" "$height"
xdotool key z
sleep .2
if grep -Fq "utf8: 'z'" "$left" "$rightlog"; then
    echo 'App received input after locked topology change and locker exit.' >&2
    exit 1
fi
printf 'Swaylock handled removed and re-added output globals; lock loss remained black and input isolated.\n'
INNER
