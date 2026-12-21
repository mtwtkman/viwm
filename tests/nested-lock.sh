#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
tests=$(realpath "$(dirname "$0")")
mode=${2:-lifecycle}
case "$mode" in lifecycle|idle|suspend) ;; *) exit 2 ;; esac
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp' bash -s -- "$binary" "$tests" "$mode" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
export LIBGL_ALWAYS_SOFTWARE=1 VIWM_TEST_SESSION_LOCK=1
d=$XDG_RUNTIME_DIR
tests=$2
wm_pid=
swaylock_pid=
fixture_pid=
second_pid=
idle_pid=
suspend_pid=
cleanup() {
    result=$?
    for pid in "$suspend_pid" "$idle_pid" "$swaylock_pid" "$fixture_pid" "$second_pid" "$wm_pid"; do
        if [[ -n $pid ]]; then
            kill "$pid" 2>/dev/null || :
            wait "$pid" 2>/dev/null || :
        fi
    done
    if [[ -s $d/client.pid ]]; then
        kill "$(cat "$d/client.pid")" 2>/dev/null || :
    fi
    if (( result != 0 )); then
        tail -n 50 "$d"/{wm,wev,second,fixture,swaylock,idle,suspend,rejected}.log >&2 || :
    fi
    rm -rf -- "$d"
}
trap cleanup EXIT
xml=$(pkg-config --variable=pkgdatadir wayland-protocols)/staging/ext-session-lock/ext-session-lock-v1.xml
wayland-scanner client-header <"$xml" >"$d/ext-session-lock-v1-client-protocol.h"
wayland-scanner private-code <"$xml" >"$d/ext-session-lock-v1-protocol.c"
cc -Wall -Wextra -Werror -I"$d" "$tests/lock-client.c" "$d/ext-session-lock-v1-protocol.c" \
    $(pkg-config --cflags --libs wayland-client) -o "$d/lock-client"
cat >"$d/client" <<'CLIENT'
#!/bin/sh
echo "$$" >"$XDG_RUNTIME_DIR/client.pid"
printf '%s\n' "$WAYLAND_DISPLAY" >"$XDG_RUNTIME_DIR/socket"
exec stdbuf -oL wev >"$XDG_RUNTIME_DIR/wev.log" 2>&1
CLIENT
chmod +x "$d/client"
"$1" -c "$d/client" >"$d/wm.log" 2>&1 &
wm_pid=$!
wait_for() {
    for ((i=0; i<100; ++i)); do
        if "$@"; then return 0; fi
        kill -0 "$wm_pid" 2>/dev/null || break
        sleep .1
    done
    printf 'Timed out: %s\n' "$*" >&2
    return 1
}
window_ready() {
    local ids
    ids=$(xdotool search --onlyvisible --pid "$wm_pid" 2>/dev/null) || return 1
    window=${ids%%$'\n'*}
    [[ -n $window ]]
}
wait_for window_ready
wait_for grep -Eq 'xdg_surface[^]]*\][[:space:]]+configure:' "$d/wev.log"
# XDG configure can arrive before the client maps its buffer and enters
# the input seat. Synchronize both focus layers before sending the probe.
xdotool windowfocus --sync "$window"
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$d/wev.log"
xdotool mousemove --window "$window" 80 80 key a
wait_for grep -Fq "utf8: 'a'" "$d/wev.log"
read -r width height < <(xdotool getwindowgeometry --shell "$window" | awk -F= '/^WIDTH=/{w=$2} /^HEIGHT=/{h=$2} END {print w, h}')
black() {
    python3 "$tests/toolbar-pixels.py" "$window" black "$width" "$height"
}
export WAYLAND_DISPLAY
WAYLAND_DISPLAY=$(cat "$d/socket")
helper=$tests/../contrib/lock-and-suspend.sh
# Use an isolated loginctl substitute for every invocation of the helper.
mkdir "$d/bin"
cat >"$d/bin/loginctl" <<'LOGINCTL'
#!/bin/sh
[ "$#" -eq 1 ] && [ "$1" = suspend ] || exit 2
python3 "$TEST_PIXELS" "$TEST_WINDOW" corner 000000 224466 || exit 1
printf 'suspend\n' >"$XDG_RUNTIME_DIR/suspend-request"
LOGINCTL
chmod +x "$d/bin/loginctl"
export TEST_PIXELS=$tests/toolbar-pixels.py TEST_WINDOW=$window
export PATH="$d/bin:$PATH"
if [[ $3 != lifecycle ]]; then
    wait_for python3 "$tests/toolbar-pixels.py" "$window" 202b43 title
    if [[ $3 == idle ]]; then
        # Run the documented idle-only setup on the real Wayland socket.
        swayidle -C /dev/null -w timeout 1 \
            'swaylock --config /dev/null -f --color 224466 && touch "$XDG_RUNTIME_DIR/lock-ready"' \
            >"$d/idle.log" 2>&1 &
        idle_pid=$!
        wait_for test -f "$d/lock-ready"
        kill -0 "$idle_pid"
    else
        sh "$helper" >"$d/suspend.log" 2>&1 &
        suspend_pid=$!
        wait_for grep -qx suspend "$d/suspend-request"
        wait "$suspend_pid"
        suspend_pid=
    fi
    python3 "$tests/toolbar-pixels.py" "$window" corner 000000 224466
    wait_for python3 "$tests/toolbar-pixels.py" "$window" corner 224466
    xdotool key g
    sleep .2
    if grep -Fq "utf8: 'g'" "$d/wev.log"; then
        echo 'Normal client received a key during idle lock' >&2
        exit 1
    fi
    if [[ $3 == idle ]]; then
        printf 'Real swayidle triggered swaylock; daemonization acknowledged a protected frame, and app input stayed blocked.\n'
    else
        printf 'Manual suspend helper requested sleep from the test double only after the protected frame.\n'
    fi
    exit 0
fi
mkfifo "$d/commands"
exec 3<>"$d/commands"
"$d/lock-client" <&3 >"$d/fixture.log" 2>&1 &
fixture_pid=$!
wait_for grep -qx locked "$d/fixture.log"
wait_for black
status=0
timeout 5s sh "$helper" >"$d/rejected.log" 2>&1 || status=$?
if [[ $status != 2 || -e $d/suspend-request ]]; then
    echo "Expected a refused locker and no suspend request; got status $status" >&2
    cat "$d/rejected.log" >&2
    exit 1
fi
printf 'Manual suspend helper did not request sleep when the locker was refused.\n'
xdotool key b
printf u >&3
wait "$fixture_pid"
fixture_pid=
grep -qx unlocked "$d/fixture.log"
wait_for python3 "$tests/toolbar-pixels.py" "$window" 202b43 title
xdotool key c
wait_for grep -Fq "utf8: 'c'" "$d/wev.log"
if grep -Fq "utf8: 'b'" "$d/wev.log"; then
    echo 'Normal client received a key during lock' >&2
    exit 1
fi
printf 'The session lock lifecycle fixture obtained the lock, covered the output, and restored application input after unlock.\n'

# The previously focused tile can exit during an ordinary session lock.
# Keep the desktop hidden until the same fixture performs its normal unlock,
# then send input to the surviving tile without requiring a mouse click.
stdbuf -oL wev >"$d/second.log" 2>&1 &
second_pid=$!
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$d/second.log"
last_width() {
    sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+);.*/\1/p' "$d/wev.log" | tail -n1
}
is_split() {
    local size
    size=$(last_width)
    [[ -n $size ]] && (( size > 0 && size < width ))
}
wait_for is_split
"$d/lock-client" <&3 >"$d/fixture.log" 2>&1 &
fixture_pid=$!
wait_for grep -qx locked "$d/fixture.log"
wait_for black
kill "$second_pid"
wait "$second_pid" 2>/dev/null || :
second_pid=
refilled() {
    [[ $(last_width) == "$width" ]]
}
wait_for refilled
xdotool key j
black
printf u >&3
wait "$fixture_pid"
fixture_pid=
grep -qx unlocked "$d/fixture.log"
wait_for python3 "$tests/toolbar-pixels.py" "$window" 202b43 title
xdotool key f
wait_for grep -Fq "utf8: 'f'" "$d/wev.log"
if grep -Fq "utf8: 'j'" "$d/wev.log"; then
    echo 'Normal client received a key after the previous tile closed during lock.' >&2
    exit 1
fi
printf 'Unlock restored focus to the surviving tile without forwarding any locked input.\n'

swaylock --config /dev/null --color 224466 >"$d/swaylock.log" 2>&1 &
swaylock_pid=$!
wait_for python3 "$tests/toolbar-pixels.py" "$window" corner 224466
xdotool key d
kill -KILL "$swaylock_pid"
wait "$swaylock_pid" 2>/dev/null || :
swaylock_pid=
wait_for black
xdotool key e
sleep .2
black
if grep -Eq "utf8: '[de]'" "$d/wev.log"; then
    echo 'Normal client received a key during or after locker exit' >&2
    exit 1
fi
printf 'Real swaylock rendered a lock surface; its unexpected exit left the output black and app input blocked.\n'
INNER
