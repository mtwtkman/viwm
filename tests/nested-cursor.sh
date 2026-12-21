#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
fixture=$(realpath "$(dirname "$0")/cursor-fixture.py")
pixel_helper=$(realpath "$(dirname "$0")/toolbar-pixels.py")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp' bash -s -- "$binary" "$fixture" "$pixel_helper" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
export CURSOR_FIXTURE=$2
pixel_helper=$3
pid=
cleanup() {
    local result=$?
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
exec /usr/bin/python3 -u "$CURSOR_FIXTURE" > "$XDG_RUNTIME_DIR/client.log" 2>&1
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

wait_for host_ready
xdotool windowfocus --sync "$host"
wait_for grep -Eq 'wl_surface[@#][0-9]+\.attach\(wl_buffer[@#][0-9]+' "$log"
pixel() {
    python3 "$pixel_helper" "$host" pixel "$1" "$2" "$3"
}
xdotool mousemove --window "$host" 150 150
wait_for pixel 145 143 ff00ff
wait_for pixel 144 143 '!ff00ff'
wait_for pixel 145 142 '!ff00ff'
wait_for pixel 160 158 ff00ff
xdotool mousemove --window "$host" 300 250
wait_for pixel 295 243 ff00ff
wait_for pixel 145 143 '!ff00ff'
# Leaving the client shows the built-in arrow on top of the toolbar. Check
# its tip, fill, and a transparent bit rather than just a non-empty texture.
xdotool mousemove --window "$host" 320 10
wait_for pixel 320 10 000000
wait_for pixel 321 12 ffffff
wait_for pixel 325 12 202b43
xdotool mousemove --window "$host" 300 250
wait_for pixel 295 243 ff00ff
wait_for pixel 320 10 202b43
cursor_surface=$(sed -nE 's/.*wl_pointer[@#][0-9]+\.set_cursor\([^,]+, (wl_surface[@#][0-9]+),.*/\1/p' "$log" | tail -n1)
test -n "$cursor_surface"
xdotool click 1
wait_for grep -Eq "$cursor_surface\\.attach\\(nil,|wl_pointer[@#][0-9]+\\.set_cursor\\([^,]+, nil," "$log"
wait_for pixel 295 243 '!ff00ff'
printf 'Client cursor pixels tracked the exact hotspot and disappeared when the application hid them.\n'
printf 'The toolbar shows the built-in arrow instead of the application cursor.\n'
INNER
