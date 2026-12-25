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
pid= client= idle=
cleanup() {
    local rc=$?
    for child in "$idle" "$client" "$pid"; do
        [[ -z $child ]] || kill "$child" 2>/dev/null || :
        [[ -z $child ]] || wait "$child" 2>/dev/null || :
    done
    if [[ -s $d/client.pid ]]; then kill "$(cat "$d/client.pid")" 2>/dev/null || :; fi
    if (( rc )); then tail -n 70 "$d/"*.log >&2 || :; fi
    rm -rf -- "$d"
}
trap cleanup EXIT
protocols=$(pkg-config --variable=pkgdatadir wayland-protocols)
wayland-scanner client-header <"$protocols/stable/xdg-shell/xdg-shell.xml" >"$d/xdg-shell-client-protocol.h"
wayland-scanner private-code <"$protocols/stable/xdg-shell/xdg-shell.xml" >"$d/xdg-shell-protocol.c"
wayland-scanner client-header <"$protocols/unstable/idle-inhibit/idle-inhibit-unstable-v1.xml" >"$d/idle-inhibit-client-protocol.h"
wayland-scanner private-code <"$protocols/unstable/idle-inhibit/idle-inhibit-unstable-v1.xml" >"$d/idle-inhibit-protocol.c"
cc -DVIWM_IDLE_INHIBIT_FIXTURE -Wall -Wextra -Werror -I"$d" "$2/first-buffer-client.c" \
    "$d/xdg-shell-protocol.c" "$d/idle-inhibit-protocol.c" \
    $(pkg-config --cflags --libs wayland-client) -o "$d/inhibit-client"
cat >"$d/client" <<'CLIENT'
#!/bin/sh
echo "$$" >"$XDG_RUNTIME_DIR/client.pid"
printf '%s\n' "$WAYLAND_DISPLAY" >"$XDG_RUNTIME_DIR/socket"
exec stdbuf -oL wev >"$XDG_RUNTIME_DIR/client.log" 2>&1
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
host_ready() {
    local ids
    ids=$(xdotool search --onlyvisible --pid "$pid" 2>/dev/null) || return 1
    host=${ids%%$'\n'*}
    [[ -n $host ]]
}
wait_for host_ready
xdotool windowfocus --sync "$host"
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$d/client.log"
export WAYLAND_DISPLAY
WAYLAND_DISPLAY=$(cat "$d/socket")
mkfifo "$d/commands"
exec 3<>"$d/commands"
"$d/inhibit-client" <&3 >"$d/inhibit.log" 2>&1 &
client=$!
wait_for grep -Eq '^configured ' "$d/inhibit.log"
touch "$d/idle-events.log"
env -u DISPLAY swayidle -w timeout 1 "echo idle >> '$d/idle-events.log'" \
    resume "echo resume >> '$d/idle-events.log'" >"$d/swayidle.log" 2>&1 &
idle=$!
count() { grep -Fxc "$1" "$d/idle-events.log" || :; }
idles() { [[ $(count idle) -ge $1 ]]; }
resumes() { [[ $(count resume) -ge $1 ]]; }
# The inhibitor has been created but its toplevel has not attached a buffer.
wait_for idles 1
printf m >&3
wait_for grep -Fx mapped "$d/inhibit.log"
wait_for resumes 1
sleep 1.5
[[ $(count idle) -eq 1 ]]
# One of two requests is destroyed; the visible window still inhibits.
printf d >&3
wait_for grep -Fx one-released "$d/inhibit.log"
sleep 1.5
[[ $(count idle) -eq 1 ]]
# Leaving the application's tab restarts idle detection.
xdotool key Super_L+Escape t
wait_for idles 2
xdotool key Shift_L+Tab i
wait_for resumes 2
sleep 1.5
[[ $(count idle) -eq 2 ]]
# Cover the inhibited tile with another fullscreen tile, then uncover it.
xdotool key Super_L+Escape h f
wait_for idles 3
xdotool key f i
wait_for resumes 3
sleep 1.5
[[ $(count idle) -eq 3 ]]
# Release the final request while the window remains mapped.
printf e >&3
wait_for grep -Fx all-released "$d/inhibit.log"
wait_for idles 4
printf q >&3
wait "$client"
client=
# A second client disconnects while holding its inhibition requests.
"$d/inhibit-client" <&3 >"$d/inhibit.log" 2>&1 &
client=$!
wait_for grep -Eq '^configured ' "$d/inhibit.log"
printf m >&3
wait_for grep -Fx mapped "$d/inhibit.log"
wait_for resumes 4
kill "$client"
wait "$client" 2>/dev/null || :
client=
wait_for idles 5
printf 'Visible idle inhibitors paused idle notifications; unmapped, hidden, covered, released and disconnected inhibitors did not.\n'
INNER
