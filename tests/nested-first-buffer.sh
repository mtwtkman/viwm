#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
test_sources=$(realpath "$(dirname "$0")")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp' bash -s -- "$binary" "$test_sources" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
pid= second=
cleanup() {
    local result=$?
    for child in "$second" "$pid"; do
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
xml=$(pkg-config --variable=pkgdatadir wayland-protocols)/stable/xdg-shell/xdg-shell.xml
wayland-scanner client-header <"$xml" >"$XDG_RUNTIME_DIR/xdg-shell-client-protocol.h"
wayland-scanner private-code <"$xml" >"$XDG_RUNTIME_DIR/xdg-shell-protocol.c"
cc -Wall -Wextra -Werror -I"$XDG_RUNTIME_DIR" "$2/first-buffer-client.c" \
    "$XDG_RUNTIME_DIR/xdg-shell-protocol.c" $(pkg-config --cflags --libs wayland-client) \
    -o "$XDG_RUNTIME_DIR/first-buffer-client"
cat >"$XDG_RUNTIME_DIR/client" <<'CLIENT'
#!/bin/sh
echo "$$" > "$XDG_RUNTIME_DIR/client.pid"
printf '%s\n' "$WAYLAND_DISPLAY" > "$XDG_RUNTIME_DIR/socket"
exec stdbuf -oL wev > "$XDG_RUNTIME_DIR/first.log" 2>&1
CLIENT
chmod +x "$XDG_RUNTIME_DIR/client"
"$1" -c "$XDG_RUNTIME_DIR/client" >"$XDG_RUNTIME_DIR/viwm.log" 2>&1 &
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
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$first"
host_width=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
host_height=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^HEIGHT=//p')
tile_height=$(( host_height - 24 ))
client_width() {
    sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+);.*/\1/p' "$first" | tail -n1
}
unchanged() {
    [[ $(client_width) == "$host_width" ]] &&
        ! grep -Eq 'wl_keyboard[^]]*\][[:space:]]+leave:' "$first"
}
mkfifo "$XDG_RUNTIME_DIR/commands"
exec 3<>"$XDG_RUNTIME_DIR/commands"
pending=$XDG_RUNTIME_DIR/fixture.log
start_pending() {
    WAYLAND_DISPLAY=$(cat "$XDG_RUNTIME_DIR/socket") "$XDG_RUNTIME_DIR/first-buffer-client" \
        <&3 >"$pending" 2>&1 &
    second=$!
    wait_for grep -Fx "configured $((host_width / 2)) $tile_height" "$pending"
}
# An app can abort after configure with no effect on the visible desktop.
start_pending
xdotool key x
wait_for grep -Fq "utf8: 'x'" "$first"
unchanged
printf q >&3
wait "$second"
second=
xdotool key y
wait_for grep -Fq "utf8: 'y'" "$first"
unchanged

# The next app first configures invisibly, then attaches a real SHM buffer.
start_pending
xdotool key z
wait_for grep -Fq "utf8: 'z'" "$first"
unchanged
printf m >&3
wait_for grep -Fx mapped "$pending"
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+leave:' "$first"
split_applied() {
    [[ $(client_width) == "$((host_width / 2 - 1))" ]]
}
wait_for split_applied
printf 'An unbuffered toplevel neither split the desktop nor took focus; its first buffer did both.\n'

# A Wayland client can unmap without exiting. It must leave no tile or focus
# behind, and reusing its role must work only after another buffer arrives.
printf u >&3
wait_for grep -Fx unmapped "$pending"
full_width() {
    [[ $(client_width) == "$host_width" ]]
}
wait_for full_width
xdotool key g
wait_for grep -Fq "utf8: 'g'" "$first"
printf r >&3
reconfigured() {
    [[ $(grep -c '^configured ' "$pending") == 2 ]]
}
wait_for reconfigured
wait_for full_width
xdotool key e
wait_for grep -Fq "utf8: 'e'" "$first"
printf m >&3
mapped_again() {
    [[ $(grep -c '^mapped$' "$pending") == 2 ]]
}
wait_for mapped_again
wait_for split_applied
printf q >&3
wait "$second"
second=
printf 'A hidden toplevel released its tile and input, then remapped after reconfigure and attach.\n'
INNER
