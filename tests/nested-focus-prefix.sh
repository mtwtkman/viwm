#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp' bash -s -- "$binary" "${2:-default}" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
pid= second= third= fourth=
cleanup() {
    local result=$?
    for child in "$fourth" "$third" "$second" "$pid"; do
        [[ -z $child ]] || kill "$child" 2>/dev/null || :
        [[ -z $child ]] || wait "$child" 2>/dev/null || :
    done
    if [[ -r $XDG_RUNTIME_DIR/client.pid ]]; then
        kill "$(cat "$XDG_RUNTIME_DIR/client.pid")" 2>/dev/null || :
    fi
    if (( result != 0 )); then tail -n 90 "$XDG_RUNTIME_DIR/"*.log >&2 || :; fi
    rm -rf -- "$XDG_RUNTIME_DIR"
}
trap cleanup EXIT
cat >"$XDG_RUNTIME_DIR/client" <<'CLIENT'
#!/bin/sh
echo "$$" > "$XDG_RUNTIME_DIR/client.pid"
printf '%s\n' "$WAYLAND_DISPLAY" > "$XDG_RUNTIME_DIR/socket"
exec stdbuf -oL wev > "$XDG_RUNTIME_DIR/first.log" 2>&1
CLIENT
chmod +x "$XDG_RUNTIME_DIR/client"
args=()
if [[ $2 == configured ]]; then
    cat >"$XDG_RUNTIME_DIR/config" <<'CONFIG'
focus_left = Super+Alt+h
move_window_left = Super+Ctrl+h
CONFIG
    args+=(--config "$XDG_RUNTIME_DIR/config")
fi
"$1" "${args[@]}" -c "$XDG_RUNTIME_DIR/client" >"$XDG_RUNTIME_DIR/viwm.log" 2>&1 &
pid=$!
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
wait_for host_ready
xdotool windowfocus --sync "$host"
first=$XDG_RUNTIME_DIR/first.log
right=$XDG_RUNTIME_DIR/second.log
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$first"
WAYLAND_DISPLAY=$(cat "$XDG_RUNTIME_DIR/socket") stdbuf -oL wev >"$right" 2>&1 &
second=$!
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$right"

# The same real client test also exercises an override loaded at startup.
if [[ $2 == configured ]]; then
    # Previous default must be released to the client, while configured focus
    # and move actions consume their keys and preserve Insert mode.
    xdotool key Super_L+h 3
    wait_for grep -Fq "utf8: '3'" "$right"
    wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+key:.*key: 43; state:' "$right"
    old_count=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+key:.*key: 43; state:' "$right")
    xdotool key Super_L+Alt_L+h a
    wait_for grep -Fq "utf8: 'a'" "$first"
    xdotool key Super_L+l b
    wait_for grep -Fq "utf8: 'b'" "$right"
    xdotool key Super_L+Control_L+h c
    wait_for grep -Fq "utf8: 'c'" "$right"
    xdotool mousemove --window "$host" 30 100 click 1
    xdotool key d
    wait_for grep -Fq "utf8: 'd'" "$right"
    xdotool key Super_L+Shift_L+l e
    wait_for grep -Fq "utf8: 'e'" "$right"
    host_width=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
    xdotool mousemove --window "$host" "$((host_width - 30))" 100 click 1
    xdotool key f
    wait_for grep -Fq "utf8: 'f'" "$right"
    [[ $(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+key:.*key: 43; state:' "$right") == "$old_count" ]]
    if grep -Eq 'wl_keyboard[^]]*\][[:space:]]+key:.*key: 43; state:' "$first"; then
        echo 'Configured chord leaked to the other client.' >&2; exit 1
    fi
    printf 'Configured Super+Alt focus and Super+Ctrl move worked; prior default forwarded and mode stayed Insert.\n'
    exit 0
fi

xdotool key Super_L+h 1
wait_for grep -Fq "utf8: '1'" "$first"
xdotool key Super_L+l 2
wait_for grep -Fq "utf8: '2'" "$right"
printf 'Direct default Super+h/l focus worked, with client text immediately forwarded.\n'

# No mode switches: the next ordinary letter must be delivered to the new tile.
xdotool key Super_L+w h a
wait_for grep -Fq "utf8: 'a'" "$first"
xdotool key Super_L+w l b
wait_for grep -Fq "utf8: 'b'" "$right"
if grep -Eq 'wl_keyboard[^]]*\][[:space:]]+key:.*key: (25|43|46); state:' "$first" "$right"; then
    echo 'A chord press or release leaked to a client.' >&2
    exit 1
fi

# Escape, an unrelated key, and expiry must all leave h as ordinary input.
h_count() {
    [[ $(grep -Fc "utf8: 'h'" "$right" || :) -ge $1 ]]
}
xdotool key Super_L+w Escape h
wait_for h_count 1
xdotool key Super_L+w x h
wait_for grep -Fq "utf8: 'x'" "$right"
wait_for h_count 2
xdotool key Super_L+w
sleep 1.7
xdotool key h
wait_for h_count 3
if grep -Fq "utf8: 'h'" "$first"; then
    echo 'A cancelled or expired chord moved focus.' >&2
    exit 1
fi
printf 'Super+w moved focus without changing Insert mode; the chord, cancellation and expiry route keys correctly.\n'
# The two directional-focus entry points both wrap at the edge.
xdotool key Super_L+w l c
wait_for grep -Fq "utf8: 'c'" "$first"
xdotool key Super_L+w h d
wait_for grep -Fq "utf8: 'd'" "$right"
xdotool key Super_L+Escape l i e
wait_for grep -Fq "utf8: 'e'" "$first"
xdotool key Super_L+Escape h i f
wait_for grep -Fq "utf8: 'f'" "$right"
printf 'Both Normal and Super+w focus wrap across the tab edge without moving tiles.\n'

# Shift following the one-shot prefix is a tile move, not a mode change.
# The next shifted letter must be ordinary application input.
xdotool key Super_L+w Shift_L+h Shift_L+l
wait_for grep -Fq "utf8: 'L'" "$right"
xdotool mousemove --window "$host" 30 100 click 1
xdotool key n
wait_for grep -Fq "utf8: 'n'" "$right"
# Return the currently focused window to its original tile.
xdotool key Super_L+w Shift_L+l m
wait_for grep -Fq "utf8: 'm'" "$right"
host_width=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
xdotool mousemove --window "$host" "$((host_width - 30))" 100 click 1
xdotool key y
wait_for grep -Fq "utf8: 'y'" "$right"
if grep -Fq "utf8: 'H'" "$first" "$right"; then
    echo 'The intercepted shifted move leaked to a client.' >&2
    exit 1
fi
printf 'Super+w Shift+h/l swapped windows, retained Insert mode and consumed only that move.\n'

# Resize the right tile in Normal, then restore the equal-width pair.
tile_width() {
    sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+);.*/\1/p' "$1" | tail -n1
}
tile_height() {
    sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: [0-9]+; height: ([0-9]+).*/\1/p' "$1" | tail -n1
}
base_width=$(tile_width "$right")
width_grew() { [[ $(tile_width "$right") -gt $base_width ]]; }
width_restored() { [[ $(tile_width "$right") -eq $base_width ]]; }
xdotool key Super_L+Escape Shift_L+period
wait_for width_grew
xdotool key Shift_L+comma
wait_for width_restored
xdotool key Shift_L+period
wait_for width_grew
xdotool key Super_L+w equal
wait_for width_restored
xdotool key i o
wait_for grep -Fq "utf8: 'o'" "$right"

# Reproduce one full-height tile at left and three stacked tiles at right.
third_log=$XDG_RUNTIME_DIR/third.log
fourth_log=$XDG_RUNTIME_DIR/fourth.log
xdotool key Super_L+Escape s i
WAYLAND_DISPLAY=$(cat "$XDG_RUNTIME_DIR/socket") stdbuf -oL wev >"$third_log" 2>&1 &
third=$!
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$third_log"
xdotool key Super_L+Escape s i
WAYLAND_DISPLAY=$(cat "$XDG_RUNTIME_DIR/socket") stdbuf -oL wev >"$fourth_log" 2>&1 &
fourth=$!
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$fourth_log"
xdotool key Super_L+w k Super_L+w k p
wait_for grep -Fq "utf8: 'p'" "$right"
xdotool key Super_L+w h q
wait_for grep -Fq "utf8: 'q'" "$first"
xdotool key Super_L+w l r
wait_for grep -Fq "utf8: 'r'" "$right"
# Repeat from the bottom in Normal mode.
xdotool key Super_L+Escape k i t
wait_for grep -Fq "utf8: 't'" "$fourth_log"
xdotool key Super_L+Escape h i u
wait_for grep -Fq "utf8: 'u'" "$first"
xdotool key Super_L+Escape l i v
wait_for grep -Fq "utf8: 'v'" "$fourth_log"
printf 'Asymmetric layout: returning across a shared edge restored the previous top or bottom tile.\n'

# Height adjustments and equalizing three parallel splits keep the left
# full-height tile in place, and keep input on the focused bottom-right tile.
base_height=$(tile_height "$fourth_log")
height_grew() { [[ $(tile_height "$fourth_log") -gt $base_height ]]; }
height_restored() { [[ $(tile_height "$fourth_log") -eq $base_height ]]; }
xdotool key Super_L+Escape Shift_L+equal
wait_for height_grew
xdotool key minus
wait_for height_restored
xdotool key Super_L+w equal
equal_right_heights() {
    local a b c
    a=$(tile_height "$right")
    b=$(tile_height "$third_log")
    c=$(tile_height "$fourth_log")
    (( a > 0 && b > 0 && c > 0 && a-b <= 2 && b-a <= 2 && a-c <= 2 && c-a <= 2 )) &&
        [[ $(tile_height "$first") -eq $((a+b+c+2)) ]] &&
        [[ $(tile_width "$right") -eq $base_width ]]
}
wait_for equal_right_heights
xdotool key i z
wait_for grep -Fq "utf8: 'z'" "$fourth_log"
xdotool key Super_L+w Shift_L+period minus
wait_for grep -Fq "utf8: '>'" "$fourth_log"
wait_for grep -Fq "utf8: '-'" "$fourth_log"
equal_right_heights
printf 'Normal resized width and height; Super+w equalized the three parallel tiles while preserving focus.\n'

INNER
