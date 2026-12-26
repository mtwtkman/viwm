#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "$1")
sources=$(realpath "$(dirname "$0")")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp -noreset' bash -s -- "$binary" "$sources" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1 VIWM_TEST_DUAL_OUTPUT=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
d=$XDG_RUNTIME_DIR
export XDG_CONFIG_HOME="$d/config" XDG_CACHE_HOME="$d/cache"
mkdir -p "$XDG_CONFIG_HOME/viwm"
pid=
cleanup() {
    local result=$?
    for file in "$d"/*.pid; do
        [[ ! -r $file ]] || kill "$(cat "$file")" 2>/dev/null || :
    done
    [[ -z $pid ]] || kill "$pid" 2>/dev/null || :
    [[ -z $pid ]] || wait "$pid" 2>/dev/null || :
    if (( result != 0 )); then tail -n 80 "$d/"*.log >&2 || :; fi
    rm -rf -- "$d"
}
trap cleanup EXIT
xml=$(pkg-config --variable=pkgdatadir wayland-protocols)/stable/xdg-shell/xdg-shell.xml
wayland-scanner client-header <"$xml" >"$d/xdg-shell-client-protocol.h"
wayland-scanner private-code <"$xml" >"$d/xdg-shell-protocol.c"
cc -Wall -Wextra -Werror -I"$d" "$2/first-buffer-client.c" \
    "$d/xdg-shell-protocol.c" $(pkg-config --cflags --libs wayland-client) -o "$d/fixture"
cat >"$d/client" <<'CLIENT'
#!/bin/sh
printf '%s\n' "$$" >"$XDG_RUNTIME_DIR/a.pid"
printf '%s\n' "$WAYLAND_DISPLAY" >"$XDG_RUNTIME_DIR/socket"
exec stdbuf -oL wev >"$XDG_RUNTIME_DIR/a.log" 2>&1
CLIENT
chmod +x "$d/client"
"$1" --no-startup -c "$d/client" >"$d/viwm.log" 2>&1 &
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
    host=$(printf '%s\n' "$ids" | head -n 1)
    [[ -n $host ]]
}
enter_pattern='wl_keyboard[^]]*\][[:space:]]+enter:'
wait_for host_ready
xdotool windowfocus --sync "$host"
wait_for grep -Eq "$enter_pattern" "$d/a.log"
width=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
height=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^HEIGHT=//p')
half=$((width / 2))
key_received() { grep -Fq "utf8: '$2'" "$d/$1.log"; }
new_wev() {
    WAYLAND_DEBUG=client WAYLAND_DISPLAY=$(cat "$d/socket") stdbuf -oL wev >"$d/$1.log" 2>&1 &
    printf '%s\n' "$!" >"$d/$1.pid"
    wait_for grep -Eq "$enter_pattern" "$d/$1.log"
}
new_fixture() {
    local name=$1 fd
    mkfifo "$d/$name.in"
    exec {fd}<>"$d/$name.in"
    printf '%s\n' "$fd" >"$d/$name.fd"
    WAYLAND_DISPLAY=$(cat "$d/socket") VIWM_TEST_TITLE="$name" "$d/fixture" <&"$fd" >"$d/$name.log" 2>&1 &
    printf '%s\n' "$!" >"$d/$name.pid"
    wait_for grep -Eq '^configured ' "$d/$name.log"
    printf m >&"$fd"
    wait_for grep -Fxq mapped "$d/$name.log"
}
send_fixture() {
    local fd
    fd=$(cat "$d/$1.fd")
    printf '%s' "$2" >&"$fd"
}
poll_close() {
    send_fixture "$1" p
    grep -Fxq close-requested "$d/$1.log"
}
finish_fixture() {
    local child
    child=$(cat "$d/$1.pid")
    send_fixture "$1" q
    wait "$child"
    rm "$d/$1.pid"
}
ex() {
    xdotool key Super_L+Shift_L+semicolon
    xdotool type --delay 20 "$1"
    xdotool key Return
}
# Output B has its own populated workspace 2. Workspace 7 on B owns
# the test windows and an independent sibling page.
xdotool mousemove --window "$host" "$((half+30))" 80 click 1
new_wev b
xdotool key Super_L+7
new_fixture first
new_fixture floating
xdotool key Super_L+Shift_L+space
new_wev survivor
xdotool key Super_L+Shift_L+t Super_L+Shift_L+g
before=$(grep -Ec "$enter_pattern" "$d/survivor.log")
ex tabc
wait_for poll_close first
wait_for poll_close floating
kill -0 "$(cat "$d/first.pid")" "$(cat "$d/floating.pid")"
finish_fixture first
# One client deferred close, so the sibling page must not steal focus yet.
[[ $(grep -Ec "$enter_pattern" "$d/survivor.log") == "$before" ]]
finish_fixture floating
more_enters() { [[ $(grep -Ec "$enter_pattern" "$d/$1.log") -gt $2 ]]; }
wait_for more_enters survivor "$before"
xdotool key 1
wait_for key_received survivor 1
! key_received b 1
! key_received a 1
printf ':tabc requested close on tiled/floating clients, waited for both, then focused the surviving sibling.\n'

# QA must send close to at least one visible and two hidden pages. The
# first hidden client responds with its own modal save-confirmation child.
new_fixture hidden1
xdotool key Super_L+Shift_L+t
new_fixture hidden2
xdotool key Super_L+Shift_L+t Super_L+g
xdotool key 2
wait_for key_received survivor 2
before_b=$(grep -Ec "$enter_pattern" "$d/b.log")
ex qa
wait_for grep -Eq 'xdg_toplevel[@#][0-9]+\.close\(' "$d/survivor.log"
wait_for poll_close hidden1
wait_for poll_close hidden2
# Wev normally exits on close; if it defers, accept its close separately.
victim=$(cat "$d/survivor.pid")
kill "$victim" 2>/dev/null || :
wait "$victim" 2>/dev/null || :
rm "$d/survivor.pid"
# A child from a hidden page in the closing group becomes visible to
# permit a user decision. It must not receive an automatic close request.
send_fixture hidden1 c
wait_for grep -Fxq dialog-mapped "$d/hidden1.log"
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel "$((half+30))" 100 000000
before_poll=$(grep -Fxc polled "$d/hidden1.log" || :)
send_fixture hidden1 p
more_polls() { [[ $(grep -Fxc polled "$d/hidden1.log" || :) -gt $before_poll ]]; }
wait_for more_polls
[[ $(grep -Fxc close-requested "$d/hidden1.log") == 1 ]]
# Simulate cancelling the modal and accepting the original close later.
send_fixture hidden1 x
finish_fixture hidden2
[[ $(grep -Ec "$enter_pattern" "$d/b.log") == "$before_b" ]]
finish_fixture hidden1
wait_for more_enters b "$before_b"
xdotool key 3
wait_for key_received b 3
! key_received a 3
printf ':qa waited for hidden-page close responses and exposed the save dialog without closing it; then selected the previous populated workspace.\n'

# Close the last local page; the other connected monitor is populated,
# so the seat follows that window, while the empty output retains a page.
kill "$(cat "$d/a.pid")"
rm "$d/a.pid"
xdotool mousemove --window "$host" 30 80 click 1
new_fixture local
before_b=$(grep -Ec "$enter_pattern" "$d/b.log")
xdotool key Control_L+Shift_L+q
wait_for poll_close local
finish_fixture local
wait_for more_enters b "$before_b"
xdotool key 4
wait_for key_received b 4

# If the user moves focus elsewhere before the deferred close completes,
# cleanup must not steal it back. The nested host pointer is still at its
# last actual X11 position after the compositor cursor has warped; move to
# a genuinely different coordinate to deliver fresh absolute motion.
xdotool mousemove --window "$host" 45 110 click 1
new_fixture deferred
wait_for grep -Fxq "configured $half $((height-24))" "$d/deferred.log"
ex tabc
wait_for poll_close deferred
xdotool key Super_L+2 5
wait_for key_received b 5
finish_fixture deferred
xdotool key 6
wait_for key_received b 6
kill -0 "$pid"
printf 'Ctrl+Shift+q closes the local scope; scoped close retains an empty output, follows another populated monitor, and preserves an explicit focus change while closing.\n'
INNER
