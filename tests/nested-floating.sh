#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
test_sources=$(realpath "$(dirname "$0")")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp -noreset' bash -s -- "$binary" "$test_sources" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
export XDG_CONFIG_HOME="$XDG_RUNTIME_DIR/config" XDG_CACHE_HOME="$XDG_RUNTIME_DIR/cache"
d=$XDG_RUNTIME_DIR
mkdir -p "$XDG_CONFIG_HOME/viwm"
cat >"$XDG_CONFIG_HOME/viwm/config" <<'CONFIG'
float = test.viwm.Float
float = test.viwm.Pattern title='^Picture-in-Picture$' size=10ppt,10ppt position=90ppt,90ppt
float = test.viwm.Pattern title='Extension:.*Bitwarden.*'
CONFIG
pid= b= fixture=
cleanup() {
    local result=$?
    for child in "$b" "$fixture" "$pid"; do
        [[ -z $child ]] || kill "$child" 2>/dev/null || :
        [[ -z $child ]] || wait "$child" 2>/dev/null || :
    done
    if [[ -r $d/client.pid ]]; then kill "$(cat "$d/client.pid")" 2>/dev/null || :; fi
    if (( result != 0 )); then tail -n 90 "$d/"*.log >&2 || :; fi
    rm -rf -- "$d"
}
trap cleanup EXIT
xml=$(pkg-config --variable=pkgdatadir wayland-protocols)/stable/xdg-shell/xdg-shell.xml
wayland-scanner client-header <"$xml" >"$d/xdg-shell-client-protocol.h"
wayland-scanner private-code <"$xml" >"$d/xdg-shell-protocol.c"
cc -Wall -Wextra -Werror -I"$d" "$2/first-buffer-client.c" \
    "$d/xdg-shell-protocol.c" $(pkg-config --cflags --libs wayland-client) \
    -o "$d/first-buffer-client"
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
h=$((host_height - 24))
fw=$((width * 2 / 3))
fh=$((h * 2 / 3))
left=$((width / 2))
right=$((width - left))
x=$(((width - fw) / 2))
y=$((24 + (h - fh) / 2))
geometry() {
    local latest
    latest=$(sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+); height: ([0-9]+)$/\1 \2/p' "$d/$1.log" | tail -n1)
    [[ $latest == "$2 $3" ]]
}
key_received() { grep -Fq "utf8: '$2'" "$d/$1.log"; }
click_key() {
    xdotool mousemove --window "$host" "$1" "$2" click 1 key "$3"
    wait_for key_received "$4" "$3"
}

# Manual floating keeps the other tile expanded and the float above it
# even after keyboard focus or pointer clicks on the tiled layer.
wait_for geometry a "$width" "$h"
WAYLAND_DISPLAY=$(cat "$d/socket") stdbuf -oL wev >"$d/b.log" 2>&1 &
b=$!
wait_for grep -Eq "$enter_pattern" "$d/b.log"
wait_for geometry a "$((left - 1))" "$h"
wait_for geometry b "$right" "$h"
xdotool key Super_L+Shift_L+space
wait_for geometry a "$width" "$h"
wait_for geometry b "$fw" "$fh"
click_key "$((width / 2))" "$((host_height / 2))" b b
click_key 30 80 a a
click_key "$((width / 2))" "$((host_height / 2))" c b
xdotool key Super_L+space d
wait_for key_received a d
xdotool key Super_L+space e
wait_for key_received b e

# Directional move changes actual hit testing, not merely configure size.
xdotool key Super_L+Shift_L+l
click_key "$((x + 10))" "$((y + 20))" f a
click_key "$((x + 42))" "$((y + 20))" g b
xdotool key Super_L+Escape Shift_L+period i
wait_for geometry b "$((fw + 32))" "$fh"
xdotool key Super_L+f
wait_for geometry b "$width" "$h"
xdotool key Super_L+f
wait_for geometry b "$((fw + 32))" "$fh"
xdotool key Super_L+Shift_L+space
wait_for geometry a "$((left - 1))" "$h"
wait_for geometry b "$right" "$h"

# Moving a floating window to another numbered workspace keeps its state
# and follows it; the original workspace restores its remembered tile.
xdotool key Super_L+Shift_L+space
wait_for geometry b "$fw" "$fh"
xdotool key Super_L+Shift_L+2 h
wait_for key_received b h
wait_for geometry a "$width" "$h"
xdotool key Super_L+2 i
wait_for key_received b i
wait_for geometry b "$fw" "$fh"
xdotool key Super_L+1 j
wait_for key_received a j
xdotool key Super_L+2 k
wait_for key_received b k
kill "$b"
wait "$b" || :
b=
xdotool key Super_L+1 l
wait_for key_received a l

# Rule matching is exact at the initial configure, rather than a glob
# or process/window-title match. The matching client's first buffer and
# null-buffer remap both preserve floating geometry and the full tile.
mkfifo "$d/commands"
exec 3<>"$d/commands"
start_fixture() {
    : >"$d/fixture.log"
    WAYLAND_DISPLAY=$(cat "$d/socket") VIWM_TEST_APP_ID="$1" \
        VIWM_TEST_TITLE="${2:-}" VIWM_TEST_LATE_TITLE="${3:-}" \
        VIWM_TEST_NEXT_TITLE="${4:-}" VIWM_TEST_LATE_APP_ID="${5:-}" \
        "$d/first-buffer-client" <&3 >"$d/fixture.log" 2>&1 &
    fixture=$!
}
# Actual UTF-8 Wayland title and color bitmap, with real centered pixels.
start_fixture test.viwm.Float.extra 'A😀Z'
wait_for grep -Fx "configured $right $h" "$d/fixture.log"
printf m >&3
wait_for grep -Fx mapped "$d/fixture.log"
wait_for python3 "$2/toolbar-pixels.py" "$host" centered-emoji
printf q >&3
wait "$fixture"
fixture=
wait_for geometry a "$width" "$h"
printf 'UTF-8 window title and color emoji render at the toolbar center.\n'
start_fixture test.viwm.Float.extra
wait_for grep -Fx "configured $right $h" "$d/fixture.log"
printf q >&3
wait "$fixture"
fixture=
start_fixture test.viwm.Float zoom-fixture
wait_for grep -Fx "configured $fw $fh" "$d/fixture.log"
printf m >&3
wait_for grep -Fx mapped "$d/fixture.log"
wait_for geometry a "$width" "$h"
printf u >&3
wait_for grep -Fx unmapped "$d/fixture.log"
printf r >&3
twice() { [[ $(grep -Fc "configured $fw $fh" "$d/fixture.log") -ge 2 ]]; }
wait_for twice
printf m >&3
mapped_twice() { [[ $(grep -Fxc mapped "$d/fixture.log") -ge 2 ]]; }
wait_for mapped_twice
wait_for geometry a "$width" "$h"
# Read the exact xdg_toplevel state, not only configure dimensions.
fixture_state() {
    printf g >&3
    [[ $(grep '^expansion ' "$d/fixture.log" | tail -n1) == "expansion $1 $2 $3" ]]
}
# Keep manual zoom separate from xdg_toplevel.set_fullscreen.
xdotool mousemove --window "$host" "$((width / 2))" "$((host_height / 2))" click 1
xdotool key Super_L+f
wait_for fixture_state "$width" "$h" 0
wait_for python3 "$2/toolbar-pixels.py" "$host" 202b43 title
printf F >&3
wait_for fixture_state "$width" "$host_height" 1
wait_for python3 "$2/toolbar-pixels.py" "$host" toolbar-hidden
printf N >&3
wait_for fixture_state "$width" "$h" 0
xdotool key Super_L+f
wait_for fixture_state "$fw" "$fh" 0
printf q >&3
wait "$fixture"
fixture=
# The same exact app_id can select different initial placements by title.
small_w=$((width / 10))
small_h=$((h / 10))
px=$((width * 9 / 10))
py=$((24 + h * 9 / 10))
start_fixture test.viwm.Pattern 'Picture-in-Picture'
wait_for grep -Fx "configured $small_w $small_h" "$d/fixture.log"
printf m >&3
wait_for grep -Fx mapped "$d/fixture.log"
wait_for geometry a "$width" "$h"
# True surface placement: the zero-filled SHM fixture is black only in
# the requested bottom-right rectangle. The preceding tile remains visible.
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel "$((px + 3))" "$((py + 3))" 000000
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel "$((px - 3))" "$((py + 3))" '!000000'
printf q >&3
wait "$fixture"
fixture=
start_fixture test.viwm.Pattern 'Extension: My Bitwarden extension'
wait_for grep -Fx "configured $fw $fh" "$d/fixture.log"
printf q >&3
wait "$fixture"
fixture=
start_fixture test.viwm.Pattern 'Picture-in-Picture other'
wait_for grep -Fx "configured $right $h" "$d/fixture.log"
printf q >&3
wait "$fixture"
fixture=

# Firefox may publish the specific title after the first buffer. Apply
# the matching placement once, then respect a manual tiled override when
# a second matching title arrives.
start_fixture test.viwm.Pattern Loading Picture-in-Picture 'Extension: Bitwarden'
wait_for grep -Fx "configured $right $h" "$d/fixture.log"
printf m >&3
wait_for grep -Fx mapped "$d/fixture.log"
wait_for geometry a "$((left - 1))" "$h"
printf t >&3
wait_for grep -Fx "metadata $small_w $small_h" "$d/fixture.log"
wait_for geometry a "$width" "$h"
xdotool key Super_L+Shift_L+space
wait_for geometry a "$((left - 1))" "$h"
printf v >&3
wait_for grep -Fx "metadata $right $h" "$d/fixture.log"
wait_for geometry a "$((left - 1))" "$h"
printf q >&3
wait "$fixture"
fixture=
wait_for geometry a "$width" "$h"

# The app_id itself may arrive after the first buffer as well.
start_fixture '' 'Picture-in-Picture' '' '' test.viwm.Pattern
wait_for grep -Fx "configured $right $h" "$d/fixture.log"
printf m >&3
wait_for grep -Fx mapped "$d/fixture.log"
wait_for geometry a "$((left - 1))" "$h"
printf a >&3
wait_for grep -Fx "metadata $small_w $small_h" "$d/fixture.log"
wait_for geometry a "$width" "$h"
printf q >&3
wait "$fixture"
fixture=
printf 'Multiple title rules, relative initial size/position, late metadata and manual override are verified.\n'
printf 'Floating toggle, layer focus and hit testing, move/resize, zoom, workspace movement, exact app_id and remap preserve tiled layout.\n'
INNER
