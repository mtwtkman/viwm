#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
sources=$(realpath "$(dirname "$0")")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp -noreset' bash -s -- "$binary" "$sources" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1 XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
d=$XDG_RUNTIME_DIR
export XDG_CONFIG_HOME="$d/config"
pid= second=
cleanup() {
    local rc=$?
    for child in "$second" "$pid"; do
        if [[ -n $child ]]; then kill "$child" 2>/dev/null || :; wait "$child" 2>/dev/null || :; fi
    done
    if [[ -s $d/client.pid ]]; then kill "$(cat "$d/client.pid")" 2>/dev/null || :; fi
    if (( rc )); then tail -n 100 "$d/"*.log >&2 || :; fi
    rm -rf -- "$d"
}
trap cleanup EXIT
xml=$(pkg-config --variable=pkgdatadir wayland-protocols)/stable/xdg-shell/xdg-shell.xml
wayland-scanner client-header <"$xml" >"$d/xdg-shell-client-protocol.h"
wayland-scanner private-code <"$xml" >"$d/xdg-shell-protocol.c"
cc -Wall -Wextra -Werror -I"$d" "$2/first-buffer-client.c" "$d/xdg-shell-protocol.c" \
    $(pkg-config --cflags --libs wayland-client) -o "$d/first-buffer-client"
mkfifo "$d/commands"
exec 3<>"$d/commands"
cat >"$d/client" <<'CLIENT'
#!/bin/sh
echo "$$" >"$XDG_RUNTIME_DIR/client.pid"
printf '%s\n' "$WAYLAND_DISPLAY" >"$XDG_RUNTIME_DIR/socket"
# Intentionally retain the original full-width buffer when the compositor
# subsequently configures a smaller tile. This models slow/size-limited clients.
VIWM_TEST_BUFFER_COLOR=ff0000 exec "$XDG_RUNTIME_DIR/first-buffer-client" \
    <"$XDG_RUNTIME_DIR/commands" >"$XDG_RUNTIME_DIR/first.log" 2>&1
CLIENT
chmod +x "$d/client"
"$1" --no-startup -c "$d/client" >"$d/viwm.log" 2>&1 &
pid=$!
wait_for() {
    for ((i=0; i<100; ++i)); do
        if "$@"; then return 0; fi
        kill -0 "$pid" 2>/dev/null || break
        sleep .1
    done
    printf 'Timed out: %s\n' "$*" >&2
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
w=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
h=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^HEIGHT=//p')
half=$((w/2))
wait_for grep -Fxq "configured $w $((h - 24))" "$d/first.log"
printf m >&3
wait_for grep -Fxq mapped "$d/first.log"
# Capture function needs fixture path separate from its positional args.
helper="$2/toolbar-pixels.py"
pixel() { python3 "$helper" "$host" pixel "$1" "$2" "$3"; }
wait_for pixel "$((half+30))" 100 ff0000
WAYLAND_DISPLAY=$(cat "$d/socket") stdbuf -oL wev >"$d/second.log" 2>&1 &
second=$!
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$d/second.log"
wait_for pixel "$((half+30))" 100 '!ff0000'

# Raise the stale full-sized left client. Its pixels must stop at the
# assigned one-pixel divider, and the right client's input must still work.
xdotool key Super_L+h
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+leave:' "$d/second.log"
wait_for pixel 50 100 ff0000
wait_for pixel "$((half+30))" 100 '!ff0000'
wait_for pixel "$((half-1))" 100 '!ff0000'
# Now commit the new XDG geometry while deliberately retaining the oversized
# buffer, matching the native diagnostic where committed geometry is correct
# but bbox still has the previous size.
printf g >&3
wait_for grep -Fxq "geometry $((half-1)) $((h-24))" "$d/first.log"
wait_for pixel 50 100 ff0000
wait_for pixel "$((half+30))" 100 '!ff0000'
wait_for pixel "$((half-1))" 100 '!ff0000'
xdotool mousemove --window "$host" "$((half+50))" 100 click 1
xdotool key x
wait_for grep -Fq "utf8: 'x'" "$d/second.log"
# Focus left once more; the clipped buffer must remain bounded.
xdotool key Super_L+h
wait_for pixel "$((half+30))" 100 '!ff0000'
printf 'Oversized stale tiled buffer is clipped and cannot steal pointer input from its adjacent tile.\n'
INNER
