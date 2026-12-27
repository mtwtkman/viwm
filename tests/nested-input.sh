#!/usr/bin/env bash
set -euo pipefail

binary=$(realpath "${1:-target/debug/viwm}")
if [[ ! -x $binary ]]; then
    printf 'Build viwm first or pass its executable path.\n' >&2
    exit 1
fi
for tool in Xvfb xvfb-run xauth xdotool wev foot swayidle python3; do
    if ! command -v "$tool" >/dev/null; then
        printf 'Missing test dependency: %s\n' "$tool" >&2
        exit 1
    fi
done

# Never inject input into the user's existing display.
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp' bash -s -- "$binary" "$(realpath "$(dirname "$0")/toolbar-pixels.py")" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
unset XKB_DEFAULT_RULES XKB_DEFAULT_MODEL XKB_DEFAULT_LAYOUT XKB_DEFAULT_VARIANT XKB_DEFAULT_OPTIONS
export LIBGL_ALWAYS_SOFTWARE=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
test_dir=$XDG_RUNTIME_DIR
export XDG_CONFIG_HOME="$test_dir/config"
mkdir -p "$XDG_CONFIG_HOME/viwm"
pixel_helper=$2
viwm_pid=
second_pid=
third_pid=
foot_pid=
idle_pid=
cleanup() {
    local result=$?
    if [[ -n $idle_pid ]]; then
        kill "$idle_pid" 2>/dev/null || :
        wait "$idle_pid" 2>/dev/null || :
    fi
    if [[ -n $foot_pid ]]; then
        kill "$foot_pid" 2>/dev/null || :
        wait "$foot_pid" 2>/dev/null || :
    fi
    if [[ -n $third_pid ]]; then
        kill "$third_pid" 2>/dev/null || :
        wait "$third_pid" 2>/dev/null || :
    fi
    if [[ -n $second_pid ]]; then
        kill "$second_pid" 2>/dev/null || :
        wait "$second_pid" 2>/dev/null || :
    fi
    if [[ -n $viwm_pid ]]; then
        kill "$viwm_pid" 2>/dev/null || :
        wait "$viwm_pid" 2>/dev/null || :
    fi
    if [[ -s $test_dir/wev.pid ]]; then
        kill "$(cat "$test_dir/wev.pid")" 2>/dev/null || :
    fi
    if (( result != 0 )); then
        tail -n 80 "$test_dir/viwm.log" "$test_dir/wev.log" "$test_dir/wev2.log" "$test_dir/wev3.log" "$test_dir/foot.log" "$test_dir/swayidle.log" "$test_dir/idle.log" >&2 || :
    fi
    rm -rf -- "$test_dir"
}
trap cleanup EXIT

cat >"$test_dir/client" <<'CLIENT'
#!/bin/bash
echo "$$" >"$XDG_RUNTIME_DIR/wev.pid"
printf '%s\n' "$WAYLAND_DISPLAY" >"$XDG_RUNTIME_DIR/socket-name"
exec stdbuf -oL wev >"$XDG_RUNTIME_DIR/wev.log" 2>&1
CLIENT
cat >"$test_dir/startup" <<'STARTUP'
#!/bin/sh
printf '%s|%s|%s|%s|%s\n' "$WAYLAND_DISPLAY" "$XDG_SESSION_TYPE" \
    "$XDG_CURRENT_DESKTOP" "${DISPLAY-unset}" "${WAYLAND_SOCKET-unset}" \
    >>"$XDG_RUNTIME_DIR/startup.log"
exit 7
STARTUP
cat >"$XDG_CONFIG_HOME/viwm/init" <<'DEFAULT_INIT'
#!/bin/sh
: > "$XDG_RUNTIME_DIR/unexpected-default-init"
DEFAULT_INIT
chmod +x "$test_dir/client" "$test_dir/startup" "$XDG_CONFIG_HOME/viwm/init"
mkdir "$test_dir/wm-bin"
for tool in stdbuf wev; do ln -s "$(command -v "$tool")" "$test_dir/wm-bin/$tool"; done
PATH="$test_dir/wm-bin" "$1" --launcher fuzzel -c "$test_dir/client" --startup "$test_dir/startup" >"$test_dir/viwm.log" 2>&1 &
viwm_pid=$!

wait_for() {
    local attempt
    for ((attempt = 0; attempt < 100; ++attempt)); do
        if "$@"; then return 0; fi
        if ! kill -0 "$viwm_pid" 2>/dev/null; then break; fi
        sleep .1
    done
    printf 'Timed out waiting for: %s\n' "$*" >&2
    return 1
}
window_ready() {
    local ids
    ids=$(xdotool search --onlyvisible --pid "$viwm_pid" 2>/dev/null) || return 1
    window=${ids%%$'\n'*}
    [[ -n $window ]]
}
seen() {
    grep -Eq "$1" "$test_dir/wev.log" 2>/dev/null
}
pointer_entered() {
    xdotool mousemove --window "$window" 80 80 &&
        xdotool mousemove --window "$window" 110 110 &&
        seen 'wl_pointer[^]]*\][[:space:]]+enter:'
}

wait_for window_ready
wait_for seen 'xdg_surface[^]]*\][[:space:]]+configure:'
wait_for grep -Fq 'Session startup script exited: exit status: 7' "$test_dir/viwm.log"
[[ $(cat "$test_dir/startup.log") == "$(cat "$test_dir/socket-name")|wayland|viwm|unset|unset" ]]
xdotool windowfocus "$window"
wait_for pointer_entered

xdotool mousemove --window "$window" 150 130
xdotool click 1
xdotool click 4
xdotool key a
wait_for seen 'wl_pointer[^]]*\][[:space:]]+motion:'
wait_for seen 'wl_pointer[^]]*\][[:space:]]+button:.*button: 272 .*state: 1'
wait_for seen 'wl_pointer[^]]*\][[:space:]]+axis:'
wait_for seen 'wl_keyboard[^]]*\][[:space:]]+key:.*state: 1'
wait_for seen "utf8: 'a'"
printf 'Nested Wayland client received pointer motion, click, scroll and the A key.\n'

latest_size() {
    sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+); height: ([0-9]+).*/\1 \2/p' "$1" | tail -n 1
}
has_size() {
    [[ $(latest_size "$1") == "$2" ]]
}

read -r width height < <(latest_size "$test_dir/wev.log")
(( width > 1 && height > 1 ))
host_height=$(xdotool getwindowgeometry --shell "$window" | sed -n 's/^HEIGHT=//p')
(( height == host_height - 24 ))
if (( width >= height )); then
    first_size="$((width / 2 - 1)) $height"
    second_size="$((width - width / 2)) $height"
    previous=h
    next=l
    override=s
    forced_first="$width $((height / 2 - 1))"
    forced_second="$width $((height - height / 2))"
    first_point=("$((width / 4))" "$((height / 2))")
    second_point=("$((width * 3 / 4))" "$((height / 2))")
else
    first_size="$width $((height / 2 - 1))"
    second_size="$width $((height - height / 2))"
    previous=k
    next=j
    override=v
    forced_first="$((width / 2 - 1)) $height"
    forced_second="$((width - width / 2)) $height"
    first_point=("$((width / 2))" "$((height / 4))")
    second_point=("$((width / 2))" "$((height * 3 / 4))")
fi

start_second() {
    WAYLAND_DISPLAY=$(cat "$test_dir/socket-name") stdbuf -oL wev >"$test_dir/wev2.log" 2>&1 &
    second_pid=$!
}
stop_second() {
    kill "$second_pid"
    wait "$second_pid" 2>/dev/null || :
    second_pid=
    wait_for has_size "$test_dir/wev.log" "$width $height"
}

check_resize() {
    local axis=$1 shrink grow old_direction grown_first shrunk_second
    if [[ $axis == x ]]; then
        shrink=Shift_L+comma
        grow=Shift_L+period
        old_direction=l
        grown_first="$((width * 60 / 100 - 1)) $height"
        shrunk_second="$((width - width * 60 / 100)) $height"
    else
        shrink=minus
        grow=Shift_L+equal
        old_direction=j
        grown_first="$width $((height * 60 / 100 - 1))"
        shrunk_second="$width $((height - height * 60 / 100))"
    fi

    # Two successive shrink presses require no extra prefix. An old Ctrl
    # direction must do nothing; two grow presses then restore the split.
    xdotool key Super_L+Escape "$shrink" "$shrink"
    wait_for has_size "$test_dir/wev.log" "$grown_first"
    wait_for has_size "$test_dir/wev2.log" "$shrunk_second"
    xdotool key "Control_L+$old_direction" "$grow" "$grow" i "$4"
    wait_for has_size "$test_dir/wev.log" "$2"
    wait_for has_size "$test_dir/wev2.log" "$3"
    wait_for grep -Fq "utf8: '$4'" "$test_dir/wev2.log"
    if seen "utf8: '$4'" ||
       grep -E "utf8: '[+<>-]'" "$test_dir/wev2.log"; then
        printf 'Resize changed focus or forwarded a shortcut.\n' >&2
        exit 1
    fi
}

start_second
wait_for has_size "$test_dir/wev.log" "$first_size"
wait_for has_size "$test_dir/wev2.log" "$second_size"

check_split_gap() {
    if [[ $1 == x ]]; then
        wait_for python3 "$pixel_helper" "$window" split-x "$((width / 2 - 1))" "$((24 + height / 2))"
    else
        wait_for python3 "$pixel_helper" "$window" split-y "$((width / 2))" "$((24 + height / 2 - 1))"
    fi
}
if [[ $override == s ]]; then check_split_gap x; else check_split_gap y; fi

# WM zoom replaces the tiled view, including for pointer hit testing, but
# preserves the split and the focused client when toggled off.
xdotool key Super_L+Escape f
wait_for has_size "$test_dir/wev2.log" "$width $height"
wait_for python3 "$pixel_helper" "$window" 314533 title
xdotool mousemove --window "$window" 30 70 click 1 key i o
wait_for grep -Fq "utf8: 'o'" "$test_dir/wev2.log"
xdotool key Super_L+Escape t
wait_for python3 "$pixel_helper" "$window" 314533 no-title
xdotool key Shift_L+Tab
wait_for python3 "$pixel_helper" "$window" 314533 title
wait_for has_size "$test_dir/wev2.log" "$width $height"
xdotool key f i
wait_for has_size "$test_dir/wev.log" "$first_size"
wait_for has_size "$test_dir/wev2.log" "$second_size"
wait_for python3 "$pixel_helper" "$window" 202b43 title
xdotool key Super_L+Escape i
if seen "utf8: 'o'"; then
    printf 'Zoom input went to a hidden window.\n' >&2
    exit 1
fi
printf 'Normal f zooms within the tab, preserves toolbar and restores both tiles.\n'

# The new client is initially focused. Prove that modal movement changes the
# receiver and that the mode/control key presses and releases do not leak.
xdotool key Super_L+bracketleft "$previous" i b
wait_for grep -Fq "utf8: 'b'" "$test_dir/wev.log"
xdotool key Super_L+Escape "$next" i c
wait_for grep -Fq "utf8: 'c'" "$test_dir/wev2.log"
if grep -Fq "utf8: 'b'" "$test_dir/wev2.log" ||
   grep -Fq "utf8: 'c'" "$test_dir/wev.log" ||
   grep -E 'wl_keyboard[^]]*\][[:space:]]+key:.*key: (9|31|34|43|44|45|46); state:' "$test_dir/wev.log" "$test_dir/wev2.log"; then
    printf 'Modal key or input reached the wrong client.\n' >&2
    exit 1
fi
printf 'Super+bracketleft and Super+Escape both enter Normal mode without leaking the control keys.\n'

# Real pointer motion alone changes keyboard focus but must not warp the
# pointer. Keyboard focus then moves the pointer to the tile's exact center.
pointer_near() {
    local log=$1 x=$2 y=$3
    awk -v x="$x" -v y="$y" '
        /wl_pointer.*(motion|enter):/ && /x, y:/ {
            split($0,a,"x, y: "); split(a[2],b,", "); px=b[1]+0; py=b[2]+0; seen=1
        }
        END { exit !(seen && (px-x)^2 <= 4 && (py-y)^2 <= 4) }
    ' "$log"
}
center_of() {
    local log=$1 dimensions=$2 w h
    read -r w h <<<"$dimensions"
    pointer_near "$log" "$(awk -v w="$w" 'BEGIN{print w/2}')" "$(awk -v h="$h" 'BEGIN{print h/2}')"
}
xdotool mousemove --window "$window" 30 100
wait_for pointer_near "$test_dir/wev.log" 30 76
xdotool key 7
wait_for seen "utf8: '7'"
! grep -Fq "utf8: '7'" "$test_dir/wev2.log"
# An actual pressed button grabs pointer/keyboard routing until release.
xdotool mousedown 1 mousemove --window "$window" "${second_point[@]}" key 8
wait_for seen "utf8: '8'"
! grep -Fq "utf8: '8'" "$test_dir/wev2.log"
xdotool mouseup 1
xdotool mousemove --window "$window" "$((second_point[0]+10))" "$((second_point[1]+10))" key 9
wait_for grep -Fq "utf8: '9'" "$test_dir/wev2.log"
! seen "utf8: '9'"
xdotool key Super_L+"$previous"
wait_for center_of "$test_dir/wev.log" "$first_size"
xdotool key Super_L+"$next"
wait_for center_of "$test_dir/wev2.log" "$second_size"
printf 'Pointer motion focuses without a click or warp; grabs preserve focus and keyboard focus centers the cursor.\n'

# Move the focused second client toward the first one; keyboard focus and
# cursor follow it. No physical mouse movement occurs before scroll/click.
old_axis=$(grep -Ec 'wl_pointer[^]]*\][[:space:]]+axis:' "$test_dir/wev.log" || :)
old_click=$(grep -Ec 'wl_pointer[^]]*\][[:space:]]+button:.*button: 272 .*state: 1' "$test_dir/wev.log" || :)
xdotool key Super_L+Escape "Shift_L+$previous" "Shift_L+$previous" i e
wait_for grep -Fq "utf8: 'e'" "$test_dir/wev2.log"
wait_for center_of "$test_dir/wev2.log" "$first_size"
xdotool click 4 click 1 key f
wait_for grep -Eq 'wl_pointer[^]]*\][[:space:]]+axis:' "$test_dir/wev2.log"
wait_for grep -Eq 'wl_pointer[^]]*\][[:space:]]+button:.*button: 272 .*state: 1' "$test_dir/wev2.log"
wait_for grep -Fq "utf8: 'f'" "$test_dir/wev2.log"
[[ $(grep -Ec 'wl_pointer[^]]*\][[:space:]]+axis:' "$test_dir/wev.log" || :) == "$old_axis" ]]
[[ $(grep -Ec 'wl_pointer[^]]*\][[:space:]]+button:.*button: 272 .*state: 1' "$test_dir/wev.log" || :) == "$old_click" ]]
xdotool mousemove --window "$window" "${second_point[@]}" click 1 key g
wait_for seen "utf8: 'g'"
if grep -Eq "utf8: '[ef]'" "$test_dir/wev.log" ||
   grep -Fq "utf8: 'g'" "$test_dir/wev2.log" ||
   grep -E 'wl_keyboard[^]]*\][[:space:]]+key:.*key: (50|43|44|45|46); state:' "$test_dir/wev.log" "$test_dir/wev2.log"; then
    printf 'Tile swap leaked a shortcut or sent input to the wrong client.\n' >&2
    exit 1
fi
printf 'Tile swap kept keyboard focus and centered the pointer for the next click and scroll.\n'
stop_second
printf 'Opening a second Wayland client splits the tile; closing it restores the whole output.\n'

# A normal text key acknowledges that viwm processed the shortcut before
# the next Wayland client connects.
xdotool key Super_L+Escape "$override" i d
wait_for seen "utf8: 'd'"
if seen "utf8: '$override'"; then
    printf 'The split command leaked to the Wayland client.\n' >&2
    exit 1
fi
start_second
wait_for has_size "$test_dir/wev.log" "$forced_first"
wait_for has_size "$test_dir/wev2.log" "$forced_second"
if [[ $override == v ]]; then check_split_gap x; else check_split_gap y; fi
printf 'Both split axes show exactly one pixel of background between tiles.\n'
if [[ $override == v ]]; then
    check_resize x "$forced_first" "$forced_second" m
else
    check_resize y "$forced_first" "$forced_second" m
fi
stop_second

start_second
wait_for has_size "$test_dir/wev.log" "$first_size"
wait_for has_size "$test_dir/wev2.log" "$second_size"
if [[ $override == v ]]; then
    check_resize y "$first_size" "$second_size" n
else
    check_resize x "$first_size" "$second_size" n
fi
stop_second
printf 'Repeated Normal resize keys adjust both split axes; old Ctrl directions no longer resize.\n'
printf 'The requested split orientation applies once, then automatic splitting returns.\n'

printf '[main]\ntitle=viwm-ci-foot\nlocked-title=yes\n[csd]\npreferred=client\n' >"$test_dir/foot.ini"
start_foot() {
    WAYLAND_DISPLAY=$(cat "$test_dir/socket-name") WAYLAND_DEBUG=client \
        foot -c "$test_dir/foot.ini" "$@" >"$test_dir/foot.log" 2>&1 &
    foot_pid=$!
}
foot_exited() {
    ! kill -0 "$foot_pid" 2>/dev/null
}

# Split the first tile while an unrelated second tile stays last in the tree.
# Closing foot must focus the other half of its own split, not the last tile.
start_second
wait_for has_size "$test_dir/wev.log" "$first_size"
wait_for has_size "$test_dir/wev2.log" "$second_size"
xdotool key Super_L+Escape "$previous" v
start_foot
wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$test_dir/foot.log"
wait_for grep -Eq 'wl_surface[@#][0-9]+\.attach\(wl_buffer[@#][0-9]+' "$test_dir/foot.log"
xdotool key Shift_L+semicolon q Return
wait_for foot_exited
wait "$foot_pid" || :
foot_pid=
wait_for has_size "$test_dir/wev.log" "$first_size"
xdotool key i 1
wait_for seen "utf8: '1'"
if grep -Fq "utf8: '1'" "$test_dir/wev2.log"; then
    echo 'Closing a tile focused the unrelated last window.' >&2
    exit 1
fi
printf 'Closing a focused tile returned input to the split that fills its place.\n'
stop_second

start_second
wait_for has_size "$test_dir/wev.log" "$first_size"
wait_for has_size "$test_dir/wev2.log" "$second_size"
leave_count() {
    grep -Ec 'wl_keyboard[^]]*\][[:space:]]+leave:' "$1" || :
}
more_leaves() {
    (( $(leave_count "$1") > $2 ))
}
leaves=$(leave_count "$test_dir/wev2.log")
xdotool key Super_L+Escape t i p
wait_for more_leaves "$test_dir/wev2.log" "$leaves"
WAYLAND_DISPLAY=$(cat "$test_dir/socket-name") stdbuf -oL wev >"$test_dir/wev3.log" 2>&1 &
third_pid=$!
wait_for has_size "$test_dir/wev3.log" "$width $height"

xdotool key Super_L+Escape Shift_L+Tab i q
wait_for grep -Fq "utf8: 'q'" "$test_dir/wev2.log"
wait_for has_size "$test_dir/wev.log" "$first_size"
wait_for has_size "$test_dir/wev2.log" "$second_size"

# A populated page cannot be closed by the empty-page shortcut.
xdotool key Super_L+Escape Tab Shift_L+t i r
wait_for grep -Fq "utf8: 'r'" "$test_dir/wev3.log"
xdotool key Super_L+Escape t Shift_L+t i u
wait_for grep -Fq "utf8: 'u'" "$test_dir/wev3.log"

# Destroy the previously focused client while its page is hidden. Returning
# to that page must drop its stale split and focus the surviving client.
kill "$second_pid"
wait "$second_pid" 2>/dev/null || :
second_pid=
xdotool key Super_L+Escape Tab i w
wait_for has_size "$test_dir/wev.log" "$width $height"
wait_for seen "utf8: 'w'"
if grep -Eq "utf8: '[pru]'" "$test_dir/wev.log" "$test_dir/wev2.log" ||
   grep -Eq "utf8: '[pqw]'" "$test_dir/wev3.log"; then
    printf 'Tab switching leaked input to the wrong client.\n' >&2
    exit 1
fi
printf 'Tab pages preserve independent layouts and focus, even when a hidden client exits.\n'

# Move the focused client to the next page; the same client receives input,
# the destination splits, and sending it back restores both pages.
xdotool key Super_L+Escape Control_L+Tab i x
wait_for grep -Fq "utf8: 'x'" "$test_dir/wev.log"
wait_for has_size "$test_dir/wev3.log" "$first_size"
wait_for has_size "$test_dir/wev.log" "$second_size"
# The now-hidden source workspace was empty and has been reclaimed.
# Recreate it explicitly, moving the same client back by number.
xdotool key Super_L+Shift_L+1
xdotool key Super_L+1 y
wait_for seen "utf8: 'y'"
wait_for has_size "$test_dir/wev.log" "$width $height"
xdotool key Super_L+Escape Tab i
wait_for has_size "$test_dir/wev3.log" "$width $height"
xdotool key Super_L+Escape Shift_L+Tab i
if grep -Eq "utf8: '[xy]'" "$test_dir/wev3.log"; then
    printf 'Moving a window to another tab lost keyboard focus.\n' >&2
    exit 1
fi
printf 'Ctrl+Tab and Ctrl+Shift+Tab move and follow a window without reopening it.\n'

toolbar_image() {
    bar_hash=$(python3 "$pixel_helper" "$window" "$@")
}
toolbar_changed() {
    toolbar_image "$1" && [[ $bar_hash != "$2" ]]
}
toolbar_restored() {
    toolbar_image "$1" && [[ $bar_hash == "$2" ]]
}
wait_for toolbar_image 202b43 title
clock_width=$(xdotool getwindowgeometry --shell "$window" | sed -n 's/^WIDTH=//p')
wait_for python3 "$pixel_helper" "$window" clock "$clock_width"
printf 'Clock painted the full date and time with minute precision.\n'
xdotool mousemove --window "$window" 100 100
wait_for python3 "$pixel_helper" "$window" clock "$clock_width"
xdotool mousemove --window "$window" "$((clock_width - 24))" 12
wait_for python3 "$pixel_helper" "$window" clock "$clock_width"
xdotool mousemove --window "$window" 100 100
wait_for python3 "$pixel_helper" "$window" clock "$clock_width"
insert_bar=$bar_hash
xdotool key Super_L+Escape
wait_for toolbar_changed 314533 "$insert_bar"
first_tab_bar=$bar_hash
xdotool key Tab
wait_for toolbar_changed 314533 "$first_tab_bar"
xdotool key Shift_L+Tab
wait_for toolbar_restored 314533 "$first_tab_bar"
xdotool key i
wait_for toolbar_restored 202b43 "$insert_bar"
xdotool mousemove --window "$window" 30 12 click 1 key z
wait_for seen "utf8: 'z'"
printf 'Toolbar pixels track mode and active tab; tiles reserve the toolbar row.\n'

# A new empty tab clears the title, even though the old clients still exist.
# Closing that tab brings back both the focused client and its title.
xdotool key Super_L+Escape Tab
wait_for toolbar_changed 314533 "$first_tab_bar"
return_bar=$bar_hash
xdotool key t
wait_for toolbar_image 314533 no-title
xdotool key Shift_L+t
wait_for toolbar_image 314533 title
wait_for toolbar_restored 314533 "$return_bar"
printf 'Toolbar follows the focused client title and clears it on an empty tab.\n'
# foot explicitly asks for client-side decorations. viwm negotiates
# server-side mode, but draws no frame of its own.

start_foot
wait_for grep -Eq 'zxdg_toplevel_decoration_v1[@#][0-9]+\.set_mode\(1\)' "$test_dir/foot.log"
wait_for grep -Eq 'zxdg_toplevel_decoration_v1[@#][0-9]+\.configure\(2\)' "$test_dir/foot.log"
wait_for grep -Eq 'xdg_surface[@#][0-9]+\.ack_configure\(' "$test_dir/foot.log"
wait_for grep -Eq 'wl_surface[@#][0-9]+\.attach\(wl_buffer[@#][0-9]+' "$test_dir/foot.log"
kill -0 "$foot_pid"
printf 'foot maps a window with server-managed, frame-free decorations.\n'

# Only entering :q closes foot. Bare q, an escaped command, and a
# different command must not close it; command text is visible until Enter.
wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$test_dir/foot.log"
wait_for grep -Fq 'set_title("viwm-ci-foot")' "$test_dir/foot.log"
xdotool key Super_L+Escape
# A client can have sent its first attach and received keyboard enter
# before the host has presented its title. The previous Normal-mode bar
# also satisfies "title", so wait for the new, fixed foot title to be
# painted before comparing the command-dismissed raster to it.
foot_toolbar_ready() {
    toolbar_image 314533 title && [[ $bar_hash != "$return_bar" ]]
}
wait_for foot_toolbar_ready
# A real foot client need not implement/enter application fullscreen to zoom.
latest_foot_size() {
    sed -nE 's/.*xdg_toplevel[@#][0-9]+\.configure\(([0-9]+), ([0-9]+),.*/\1 \2/p' "$test_dir/foot.log" | tail -n 1
}
foot_size_is() { [[ $(latest_foot_size) == "$1" ]]; }
foot_split=$(latest_foot_size)
[[ -n $foot_split && $foot_split != "$width $height" ]]
xdotool key f
wait_for foot_size_is "$width $height"
wait_for python3 "$pixel_helper" "$window" 314533 title
xdotool key f
wait_for foot_size_is "$foot_split"
wait_for foot_toolbar_ready
foot_bar=$bar_hash
printf 'foot zooms to the work area and returns to its prior split.\n'
# A message is shown after Enter, not merely while the command is being typed.
# Use the physical US-layout colon chord and synchronize each stage with
# compositor repaint before delivering the next command character.
xdotool key Shift_L+semicolon
wait_for toolbar_changed 4A3753 "$foot_bar"
empty_command=$bar_hash
xdotool key q
wait_for toolbar_changed 4A3753 "$empty_command"
partial_command=$bar_hash
xdotool key x
wait_for toolbar_changed 4A3753 "$partial_command"
xdotool key Return
wait_for python3 "$pixel_helper" "$window" notice
xdotool key Escape
wait_for toolbar_restored 314533 "$foot_bar"
xdotool key Shift_L+semicolon
wait_for toolbar_changed 4A3753 "$foot_bar"
partial_command=$bar_hash
for letter in n e w; do
    xdotool key "$letter"
    wait_for toolbar_changed 4A3753 "$partial_command"
    partial_command=$bar_hash
done
xdotool key Return
wait_for grep -Fq 'Could not start launcher "fuzzel"' "$test_dir/viwm.log"
wait_for python3 "$pixel_helper" "$window" notice
xdotool key Escape
wait_for toolbar_restored 314533 "$foot_bar"
printf 'The toolbar shows unknown commands and launch failures until dismissed.\n'
xdotool key Shift_L+semicolon BackSpace
wait_for toolbar_restored 314533 "$foot_bar"
xdotool key Shift_L+semicolon q BackSpace BackSpace
wait_for toolbar_restored 314533 "$foot_bar"

xdotool key q Shift_L+semicolon q Escape Shift_L+semicolon q x Return Shift_L+semicolon q
wait_for toolbar_changed 4A3753 "$foot_bar"
kill -0 "$foot_pid"
if grep -Eq 'xdg_toplevel[@#][0-9]+\.close\(' "$test_dir/foot.log"; then
    printf 'The window closed before the exact command was confirmed.\n' >&2
    exit 1
fi
xdotool key Return
wait_for grep -Eq 'xdg_toplevel[@#][0-9]+\.close\(' "$test_dir/foot.log"
wait_for foot_exited
wait "$foot_pid" || :
foot_pid=
wait_for has_size "$test_dir/wev3.log" "$width $height"
xdotool key i y
wait_for grep -Fq "utf8: 'y'" "$test_dir/wev3.log"
if grep -Eq 'wl_keyboard[@#][0-9]+\.key\([^,]+, [^,]+, 16, ' "$test_dir/foot.log" ||
   grep -Fq "utf8: 'q'" "$test_dir/wev3.log"; then
    printf 'The close command leaked to a client.\n' >&2
    exit 1
fi
printf 'Only confirmed :q closes the focused window and restores the remaining tile and focus.\n'

# Verify a real app's xdg_toplevel fullscreen request, then restore the
# layout so the privacy-shield check below keeps its existing fixture.
start_foot --fullscreen
wait_for grep -Eq 'xdg_toplevel[@#][0-9]+\.set_fullscreen\(' "$test_dir/foot.log"
wait_for grep -Eq "xdg_toplevel[@#][0-9]+\\.configure\\($width, $host_height," "$test_dir/foot.log"
wait_for grep -Eq 'wl_surface[@#][0-9]+\.attach\(wl_buffer[@#][0-9]+' "$test_dir/foot.log"
wait_for python3 "$pixel_helper" "$window" toolbar-hidden
xdotool key Super_L+Escape f i
wait_for python3 "$pixel_helper" "$window" 202b43 title
printf 'A foot fullscreen request configures the whole output and can be reversed.\n'
[[ $(wc -l <"$test_dir/startup.log") -eq 1 ]]
[[ ! -e $test_dir/unexpected-default-init ]]
printf 'The startup script ran once on the viwm socket; its nonzero exit did not stop the session.\n'

# Exercise the real daemon with inert commands rather than a locker or suspend.
touch "$test_dir/idle.log"
WAYLAND_DISPLAY=$(cat "$test_dir/socket-name") swayidle -w \
    timeout 1 'echo idle >>"$XDG_RUNTIME_DIR/idle.log"' \
    resume 'echo resumed >>"$XDG_RUNTIME_DIR/idle.log"' >"$test_dir/swayidle.log" 2>&1 &
idle_pid=$!
idle_events() {
    [[ $(grep -c "^$1$" "$test_dir/idle.log") -ge $2 ]]
}
wait_for idle_events idle 1
xdotool key i
wait_for idle_events resumed 1
wait_for idle_events idle 2
xdotool mousemove --window "$window" 201 181
wait_for idle_events resumed 2
printf 'swayidle received idle and resume notifications from keyboard and pointer activity.\n'

if [[ ${VIWM_TEST_PRIVACY_SHIELD:-} == 1 ]]; then
    test_width=$(xdotool getwindowgeometry --shell "$window" | sed -n 's/^WIDTH=//p')
    wait_for idle_events idle 3
    xdotool key Super_L+b
    wait_for grep -Fq "Privacy shield CI fixture active." "$test_dir/viwm.log"
    wait_for python3 "$pixel_helper" "$window" black "$test_width" "$host_height"
    wait_for idle_events resumed 3
    old_input_events=$(grep -Ec "wl_(keyboard|pointer)[@#][0-9]+\.(key|button|motion)\(" "$test_dir/foot.log" || :)

    # A new toplevel still configures but cannot regain keyboard or pointer
    # focus. Its content, the old windows, and the toolbar stay absent.
    start_second
    wait_for grep -Eq 'xdg_surface[^]]*\][[:space:]]+configure:' "$test_dir/wev2.log"
    wait_for idle_events idle 4
    xdotool mousemove --window "$window" 100 100 click 1 key i a
    xdotool mousemove --window "$window" "$((test_width * 3 / 4))" "$((host_height * 3 / 4))" click 1 key b
    wait_for idle_events resumed 4
    if [[ $(grep -Ec "wl_(keyboard|pointer)[@#][0-9]+\.(key|button|motion)\(" "$test_dir/foot.log" || :) -ne $old_input_events ]]; then
        printf "The previous focused client received input while hidden.\n" >&2
        exit 1
    fi
    if grep -Eq 'wl_(keyboard|pointer)[^]]*\][[:space:]]+(enter|key|button|motion):' "$test_dir/wev2.log"; then
        printf 'An ordinary client received focus or input while the desktop was hidden.\n' >&2
        exit 1
    fi
    python3 "$pixel_helper" "$window" black "$test_width" "$host_height"
    printf 'The privacy shield covers every pixel and blocks focus/input for a newly mapped client.\n'
fi
INNER
