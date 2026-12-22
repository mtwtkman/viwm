#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
sources=$(realpath "$(dirname "$0")")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp' bash -s -- "$binary" "$sources" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1 XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
d=$XDG_RUNTIME_DIR
pid=
cleanup() {
    local rc=$?
    [[ -z $pid ]] || kill "$pid" 2>/dev/null || :
    [[ -z $pid ]] || wait "$pid" 2>/dev/null || :
    if [[ -s $d/client.pid ]]; then kill "$(cat "$d/client.pid")" 2>/dev/null || :; fi
    if (( rc )); then tail -n 80 "$d/"*.log >&2 || :; fi
    rm -rf -- "$d"
}
trap cleanup EXIT
protocols=$(pkg-config --variable=pkgdatadir wayland-protocols)
for name in xdg-shell xdg-activation-v1; do
    if [[ $name == xdg-shell ]]; then xml=$protocols/stable/xdg-shell/xdg-shell.xml
    else xml=$protocols/staging/xdg-activation/xdg-activation-v1.xml; fi
    wayland-scanner client-header <"$xml" >"$d/$name-client-protocol.h"
    wayland-scanner private-code <"$xml" >"$d/$name-protocol.c"
done
cc -Wall -Wextra -Werror -I"$d" "$2/activation-client.c" "$d/xdg-shell-protocol.c" \
    "$d/xdg-activation-v1-protocol.c" $(pkg-config --cflags --libs wayland-client) -o "$d/activation"
cat >"$d/client" <<'CLIENT'
#!/bin/sh
echo "$$" >"$XDG_RUNTIME_DIR/client.pid"
exec "$XDG_RUNTIME_DIR/activation" >"$XDG_RUNTIME_DIR/client.log" 2>&1
CLIENT
chmod +x "$d/client"
"$1" -c "$d/client" >"$d/viwm.log" 2>&1 &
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
window_ready() {
    local ids
    ids=$(xdotool search --onlyvisible --pid "$pid" 2>/dev/null) || return 1
    host=${ids%%$'\n'*}
    [[ -n $host ]]
}
wait_for window_ready
xdotool windowfocus --sync "$host"
log=$d/client.log
wait_for grep -Fx 'focus 1' "$log"
# A normal request without a recent input grant leaves the existing focus.
xdotool key b
wait_for grep -Fx ungranted-request "$log"
xdotool key x
wait_for grep -Fx 'key 45 window 1' "$log"
# A recent real key press authorizes selecting the other existing window.
xdotool key a
wait_for grep -Fx valid-request "$log"
focus_zero_after_request() { [[ $(tail -n1 "$log") == 'focus 0' ]]; }
wait_for focus_zero_after_request
xdotool key y
wait_for grep -Fx 'key 21 window 0' "$log"
# Return to B using the WM's own focus controls.
xdotool key Super_L+w l
focus_one_after_switch() { [[ $(tail -n1 "$log") == 'focus 1' ]]; }
wait_for focus_one_after_switch
xdotool key r z
wait_for grep -Fx 'key 44 window 1' "$log"
printf 'A real input grant activated an existing toplevel; an ungranted or consumed token did not change focus.\n'
INNER
