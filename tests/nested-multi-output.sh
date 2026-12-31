#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
tests=$(realpath "$(dirname "$0")")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp -noreset' bash -s -- "$binary" "$tests" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1 VIWM_TEST_DUAL_OUTPUT=1 VIWM_TEST_SESSION_LOCK=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
export XDG_CONFIG_HOME="$XDG_RUNTIME_DIR/config" XDG_CACHE_HOME="$XDG_RUNTIME_DIR/cache"
export XDG_DATA_HOME="$XDG_RUNTIME_DIR/data" XDG_DATA_DIRS="$XDG_RUNTIME_DIR/system"
d=$XDG_RUNTIME_DIR
mkdir -p "$XDG_DATA_HOME/applications" "$XDG_DATA_DIRS" "$d/bin" "$XDG_CONFIG_HOME/viwm"
cat >"$XDG_CONFIG_HOME/viwm/config" <<'CONFIG'
workspace_background = #243148
workspace_foreground = #FAE29C
active_workspace_background = #467A58
active_workspace_foreground = #F4F0D0
CONFIG
export REAL_FUZZEL
REAL_FUZZEL=$(command -v fuzzel)
cat >"$d/bin/fuzzel" <<'FUZZEL'
#!/bin/sh
printf '%s\n' "$$" > "$XDG_RUNTIME_DIR/fuzzel.pid"
printf '%s\n' "$@" > "$XDG_RUNTIME_DIR/fuzzel.args"
export WAYLAND_DEBUG=client
exec "$REAL_FUZZEL" "$@" 2>"$XDG_RUNTIME_DIR/fuzzel.log"
FUZZEL
cat >"$d/delayed" <<'DELAYED'
#!/bin/sh
printf '%s\n' "$$" > "$XDG_RUNTIME_DIR/delayed.pid"
printf '%s\n' "$WAYLAND_DISPLAY" > "$XDG_RUNTIME_DIR/delayed.socket"
while [ ! -e "$XDG_RUNTIME_DIR/allow-launch" ]; do sleep .02; done
exec stdbuf -oL wev > "$XDG_RUNTIME_DIR/delayed.log" 2>&1
DELAYED
chmod +x "$d/bin/fuzzel" "$d/delayed"
cat >"$XDG_DATA_HOME/applications/viwm-delayed.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Delayed Origin Fixture
Exec=$d/delayed
DESKTOP
export PATH="$d/bin:$PATH"
pid= right= locker=
cleanup() {
    local result=$?
    for child in "$locker" "$right" "$pid"; do
        [[ -z $child ]] || kill "$child" 2>/dev/null || :
        [[ -z $child ]] || wait "$child" 2>/dev/null || :
    done
    for file in "$d/client.pid" "$d/delayed.pid" "$d/fuzzel.pid"; do
        if [[ -r $file ]]; then kill "$(cat "$file")" 2>/dev/null || :; fi
    done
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
"$1" --launcher fuzzel --no-startup -c "$d/client" >"$d/viwm.log" 2>&1 &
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
host_width=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
host_height=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^HEIGHT=//p')
half=$((host_width / 2))
height=$((host_height - 24))
full_tile() {
    grep -Eq "xdg_toplevel[^]]*\] configure: width: $2; height: $height$" "$1"
}
wait_for full_tile "$left" "$half"
# A click in the empty right output establishes the target for a new app.
xdotool mousemove --window "$host" "$((half + 50))" 100 click 1
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+leave:' "$left"
WAYLAND_DISPLAY=$(cat "$d/socket") stdbuf -oL wev >"$rightlog" 2>&1 &
right=$!
wait_for grep -Eq "$enter_pattern" "$rightlog"
wait_for full_tile "$rightlog" "$((host_width - half))"
wait_for python3 "$2/toolbar-pixels.py" "$host" workspace 8 24 243148 fae29c
wait_for python3 "$2/toolbar-pixels.py" "$host" workspace "$((half + 8))" 24 467a58 f4f0d0

# Each output gets a different hint. Escape leaves Insert on the right.
test_dir=$2
hint_pixel() {
    python3 "$test_dir/toolbar-pixels.py" "$host" pixel "$1" "$((24 + height / 2 - 18))" "$2"
}
left_hint=$((half / 2 - 18))
right_hint=$((half + (host_width - half) / 2 - 18))
xdotool key Super_L+p
wait_for hint_pixel "$left_hint" ffd657
wait_for hint_pixel "$right_hint" ffd657
xdotool key Escape x
wait_for grep -Fq "utf8: 'x'" "$rightlog"
wait_for hint_pixel "$left_hint" '!ffd657'
xdotool key Super_L+Escape colon p i c k Return
wait_for hint_pixel "$left_hint" ffd657
xdotool key a y
wait_for grep -Fq "utf8: 'y'" "$left"
xdotool key Super_L+p b v
wait_for grep -Fq "utf8: 'v'" "$rightlog"
if grep -Eq "utf8: '[abp]'|sym: +Escape" "$left" "$rightlog"; then
    echo 'Picker key reached a client' >&2
    exit 1
fi

xdotool key Super_L+w h a
wait_for grep -Fq "utf8: 'a'" "$left"
wait_for python3 "$2/toolbar-pixels.py" "$host" workspace 8 24 467a58 f4f0d0
wait_for python3 "$2/toolbar-pixels.py" "$host" workspace "$((half + 8))" 24 243148 fae29c
xdotool key Super_L+w l b
wait_for grep -Fq "utf8: 'b'" "$rightlog"
# Real client pointer coordinates on the destination output are local,
# regardless of the output's global offset.
pointer_center() {
    local log=$1 w=$2
    awk -v x="$((w/2))" -v y="$((height/2))" '
        /wl_pointer.*(motion|enter):/ && /x, y:/ {
            split($0,a,"x, y: "); split(a[2],b,", "); px=b[1]+0; py=b[2]+0; seen=1
        }
        END { exit !(seen && (px-x)^2 <= 4 && (py-y)^2 <= 4) }
    ' "$log"
}
wait_for pointer_center "$rightlog" "$((host_width-half))"
xdotool key Super_L+w h
wait_for pointer_center "$left" "$half"
xdotool mousemove --window "$host" "$((half+30))" 100 key 7
wait_for grep -Fq "utf8: '7'" "$rightlog"
wait_for python3 "$2/toolbar-pixels.py" "$host" workspace "$((half + 8))" 24 467a58 f4f0d0
printf 'Directional focus crosses and centers the cursor on adjacent outputs; mouse hover switches output focus without a click.\n'

# A background window closing on the other monitor cannot steal focus.
xdotool key Super_L+w h
wait_for grep -Fq "utf8: 'a'" "$left"
kill "$right"
wait "$right" || :
right=
xdotool key x
wait_for grep -Fq "utf8: 'x'" "$left"
xdotool mousemove --window "$host" "$((half + 50))" 100 click 1
: >"$rightlog"
WAYLAND_DISPLAY=$(cat "$d/socket") stdbuf -oL wev >"$rightlog" 2>&1 &
right=$!
wait_for grep -Eq "$enter_pattern" "$rightlog"
wait_for full_tile "$rightlog" "$((host_width - half))"
printf 'Closing a background window on another output preserves keyboard focus.\n'

# A fuzzel route captures the originating monitor even if the application
# connects after the user has selected another monitor.
before=$(grep -Ec "$enter_pattern" "$rightlog")
xdotool key Alt_L+space
wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$d/fuzzel.log"
grep -Fxq -- '--output=test-right' "$d/fuzzel.args"
xdotool type delayed
xdotool key Return
wait_for test -s "$d/delayed.socket"
grep -Eq '^viwm-launch-' "$d/delayed.socket"
fuzzel_closed() { ! kill -0 "$(cat "$d/fuzzel.pid")" 2>/dev/null; }
wait_for fuzzel_closed
right_refocused() { [[ $(grep -Ec "$enter_pattern" "$rightlog" || :) -gt $before ]]; }
wait_for right_refocused
xdotool key Super_L+w h f
wait_for grep -Fq "utf8: 'f'" "$left"
touch "$d/allow-launch"
split_current() {
    local geometry w h
    [[ -s $1 ]] || return 1
    geometry=$(sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+); height: ([0-9]+)$/\1 \2/p' "$1" | tail -n1)
    read -r w h <<<"$geometry"
    [[ -n $w && -n $h ]] && (( w > 0 && h > 0 && w <= $2 && h <= height && (w < $2 || h < height) ))
}
wait_for split_current "$rightlog" "$((host_width - half))"
wait_for split_current "$d/delayed.log" "$((host_width - half))"
xdotool key g
wait_for grep -Fq "utf8: 'g'" "$left"
if grep -Eq "$enter_pattern" "$d/delayed.log"; then
    echo 'A slow background fuzzel launch stole keyboard focus.' >&2
    exit 1
fi
kill "$(cat "$d/delayed.pid")"
current_full() {
    local geometry
    [[ -s $1 ]] || return 1
    geometry=$(sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+); height: ([0-9]+)$/\1 \2/p' "$1" | tail -n1)
    [[ $geometry == "$2 $height" ]]
}
wait_for current_full "$rightlog" "$((host_width - half))"
xdotool key Super_L+w l r
wait_for grep -Fq "utf8: 'r'" "$rightlog"
printf 'Delayed real fuzzel launch stayed on its originating output without stealing focus.\n'

# Creating an empty tab on right must not unmap or resize the left app.
xdotool key Super_L+Escape t
wait_for python3 "$2/toolbar-pixels.py" "$host" workspace "$((half + 8))" 24 243148 fae29c
wait_for python3 "$2/toolbar-pixels.py" "$host" workspace "$((half + 32))" 24 467a58 f4f0d0
wait_for python3 "$2/toolbar-pixels.py" "$host" workspace 8 24 243148 fae29c
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel 32 0 314533
xdotool key Super_L+w h i c
wait_for grep -Fq "utf8: 'c'" "$left"
wait_for python3 "$2/toolbar-pixels.py" "$host" workspace 8 24 467a58 f4f0d0
wait_for python3 "$2/toolbar-pixels.py" "$host" workspace "$((half + 8))" 24 243148 fae29c
wait_for python3 "$2/toolbar-pixels.py" "$host" workspace "$((half + 32))" 24 243148 fae29c
xdotool key Super_L+w l Super_L+Escape Tab i d
wait_for grep -Fq "utf8: 'd'" "$rightlog"
wait_for python3 "$2/toolbar-pixels.py" "$host" workspace "$((half + 8))" 24 467a58 f4f0d0
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel "$((half + 32))" 0 202B43
wait_for python3 "$2/toolbar-pixels.py" "$host" workspace 8 24 243148 fae29c
printf 'Only the focused output workspace badge is highlighted; empty workspace retained while visible and reclaimed when hidden.\n'
printf 'Tab switching on one output preserves the other output layout and focus routing.\n'

# At a monitor edge, the Super+w Shift+h chord transfers the right tile
# to the left output while retaining Insert mode.
xdotool key Super_L+w Shift+h e
wait_for grep -Fq "utf8: 'e'" "$rightlog"
split_tile() {
    local geometry w h
    [[ -s $1 ]] || return 1
    geometry=$(sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+); height: ([0-9]+)$/\1 \2/p' "$1" | tail -n1)
    read -r w h <<<"$geometry"
    [[ -n $w && -n $h ]] && (( w > 0 && h > 0 && w <= half && h <= height && (w < half || h < height) ))
}
wait_for split_tile "$left"
wait_for split_tile "$rightlog"
printf 'Super+w Shift+h transfers the window into a split on the neighboring output without changing Insert mode.\n'

# Both advertised outputs must show actual lock surfaces and stay black
# after the locker exits; this is a nested fixture, not authentication.
WAYLAND_DISPLAY=$(cat "$d/socket") swaylock --config /dev/null --color 224466 >"$d/lock.log" 2>&1 &
locker=$!
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel 10 100 224466
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel "$((half + 10))" 100 224466
kill "$locker"
wait "$locker" || :
locker=
wait_for python3 "$2/toolbar-pixels.py" "$host" black "$host_width" "$host_height"
xdotool key z
sleep .2
if grep -Fq "utf8: 'z'" "$left" "$rightlog"; then
    echo 'App received input after locker exit.' >&2
    exit 1
fi
printf 'Real swaylock covered both outputs, then both remained black and input-isolated after locker loss.\n'
INNER
