#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp -noreset' bash -s -- "$binary" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1 VIWM_TEST_DUAL_OUTPUT=1 GDK_BACKEND=wayland NO_AT_BRIDGE=1 GTK_USE_PORTAL=0
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
d=$XDG_RUNTIME_DIR
export XDG_CONFIG_HOME="$d/config" XDG_CACHE_HOME="$d/cache"
# GTK resolves its internal PNG resources via the system MIME database.
# Isolate the fixture home, but keep the normal system data directories.
export XDG_DATA_HOME="$d/data" XDG_DATA_DIRS="$d/system:/usr/local/share:/usr/share"
export REAL_WOFI
REAL_WOFI=$(command -v wofi)
mkdir -p "$d/bin" "$XDG_DATA_HOME/applications" "$d/system"
cat >"$d/config-file" <<'CONFIG'
launcher = wofi --show drun --prompt "Open application"
CONFIG
cat >"$d/bin/wofi" <<'WOFI'
#!/bin/sh
printf '%s\n' "$$" >"$XDG_RUNTIME_DIR/wofi.pid"
printf '%s\n' "$@" >"$XDG_RUNTIME_DIR/wofi.args"
export WAYLAND_DEBUG=client
exec "$REAL_WOFI" "$@" 2>"$XDG_RUNTIME_DIR/wofi.log"
WOFI
cat >"$d/client" <<'CLIENT'
#!/bin/sh
printf '%s\n' "$$" >"$XDG_RUNTIME_DIR/client.pid"
printf '%s\n' "$WAYLAND_DISPLAY" >"$XDG_RUNTIME_DIR/socket"
exec stdbuf -oL wev >"$XDG_RUNTIME_DIR/left.log" 2>&1
CLIENT
cat >"$d/selected" <<'SELECTED'
#!/bin/sh
name=${1:-selected}
printf '%s\n' "$$" >"$XDG_RUNTIME_DIR/$name.pid"
printf '%s\n' "$WAYLAND_DISPLAY" >"$XDG_RUNTIME_DIR/$name.socket"
exec stdbuf -oL wev >"$XDG_RUNTIME_DIR/$name.log" 2>&1
SELECTED
chmod +x "$d/bin/wofi" "$d/client" "$d/selected"
cat >"$XDG_DATA_HOME/applications/viwm-wofi.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=ViWm Integration Canvas Fixture
Exec=$d/selected
DBusActivatable=false
DESKTOP
cat >"$XDG_DATA_HOME/applications/viwm-tab.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=ViWm New Tab Fixture
Exec=$d/selected tab
DBusActivatable=false
DESKTOP
cat >"$XDG_DATA_HOME/applications/viwm-sibling.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=ViWm Sibling Tile Fixture
Exec=$d/selected sibling
DBusActivatable=false
DESKTOP
export PATH="$d/bin:$PATH"
pid= right=
cleanup() {
    local result=$?
    for child in "$right" "$pid"; do
        [[ -z $child ]] || kill "$child" 2>/dev/null || :
        [[ -z $child ]] || wait "$child" 2>/dev/null || :
    done
    for file in "$d/client.pid" "$d/selected.pid" "$d/tab.pid" "$d/sibling.pid" "$d/wofi.pid"; do
        if [[ -r $file ]]; then kill "$(cat "$file")" 2>/dev/null || :; fi
    done
    if (( result != 0 )); then tail -n 100 "$d/"*.log >&2 || :; fi
    rm -rf -- "$d"
}
trap cleanup EXIT
"$1" --config "$d/config-file" --no-startup -c "$d/client" >"$d/viwm.log" 2>&1 &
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
enter_pattern='wl_keyboard[^]]*\][[:space:]]+enter:'
wait_for host_ready
xdotool windowfocus --sync "$host"
wait_for grep -Eq "$enter_pattern" "$d/left.log"
host_width=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
host_height=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^HEIGHT=//p')
half=$((host_width / 2))
height=$((host_height - 24))
xdotool mousemove --window "$host" "$((half + 50))" 100 click 1
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+leave:' "$d/left.log"
WAYLAND_DISPLAY=$(cat "$d/socket") stdbuf -oL wev >"$d/right.log" 2>&1 &
right=$!
wait_for grep -Eq "$enter_pattern" "$d/right.log"
current_tile() {
    sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+); height: ([0-9]+)$/\1 \2/p' "$1" | tail -n1
}
full_right() {
    [[ $(current_tile "$d/right.log") == "$((host_width - half)) $height" ]]
}
wait_for full_right
start_wofi() {
    local shortcut=$1
    rm -f "$d/wofi.log" "$d/wofi.pid" "$d/wofi.args"
    if [[ $shortcut == alt ]]; then
        xdotool key Alt_L+space
    else
        xdotool key colon
        xdotool type "$shortcut"
        xdotool key Return
    fi
    wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$d/wofi.log"
    # Verify argument boundaries and the actual requested output before typing.
    printf '%s\n' --show drun --prompt 'Open application' --monitor=test-right |
        diff - "$d/wofi.args"
}
wofi_reaped() { [[ -s $d/wofi.pid ]] && ! kill -0 "$(cat "$d/wofi.pid")" 2>/dev/null; }
right_refocused() {
    [[ $(grep -Ec "$enter_pattern" "$d/right.log" || :) -gt $before ]]
}
# A configured real wofi opens on the originating output and does not change
# mode or layout when cancelled, even when launched in Normal mode.
xdotool key Super_L+Escape
before=$(grep -Ec "$enter_pattern" "$d/right.log")
start_wofi alt
xdotool key Escape
wait_for wofi_reaped
wait_for right_refocused
wait_for full_right
xdotool key q i x
wait_for grep -Fq "utf8: 'x'" "$d/right.log"
if grep -Fq "utf8: 'q'" "$d/right.log"; then
    echo 'Configured launcher cancellation failed to preserve Normal mode.' >&2
    exit 1
fi
test ! -e "$d/selected.pid"
# Use the same configured launcher for an Ex placement request, not just
# Alt+Space. Select a real desktop entry which opens a Wayland window.
xdotool key Super_L+Escape
start_wofi vsp
xdotool type --delay 25 "ViWm Integration Canvas Fixture"
sleep .3
xdotool key Return
wait_for test -s "$d/selected.socket"
grep -Eq '^viwm-launch-' "$d/selected.socket"
wait_for grep -Eq "$enter_pattern" "$d/selected.log"
wait_for wofi_reaped
split_right() {
    local geometry w h
    geometry=$(current_tile "$1")
    read -r w h <<<"$geometry"
    [[ -n $w && -n $h ]] && (( w > 0 && w < host_width - half && h == height ))
}
wait_for split_right "$d/selected.log"
wait_for split_right "$d/right.log"
xdotool key y
wait_for grep -Fq "utf8: 'y'" "$d/selected.log"
# The selected app is still running. A subsequent invocation must be allowed;
# cancellation restores its Insert mode and focused input.
before_selected=$(grep -Ec "$enter_pattern" "$d/selected.log")
start_wofi alt
xdotool key Escape
wait_for wofi_reaped
selected_refocused() {
    [[ $(grep -Ec "$enter_pattern" "$d/selected.log" || :) -gt $before_selected ]]
}
wait_for selected_refocused
xdotool key z
wait_for grep -Fq "utf8: 'z'" "$d/selected.log"
printf 'Configured wofi honored quoted arguments, origin monitor, cancellation, explicit split placement, and Insert focus.\n'
# The actual :tab launcher path was not covered above. Start with two
# tiled clients in the right workspace, create another inner tab, then
# split it. Both tiles must be reachable and switching back must restore
# the old pair without exposing either of the new tab's clients.
start_wofi_from_insert() {
    xdotool key Super_L+Escape
    start_wofi "$1"
}
select_fixture() {
    local title=$1 name=$2
    xdotool type --delay 25 "$title"
    sleep .3
    xdotool key Return
    wait_for test -s "$d/$name.socket"
    grep -Eq '^viwm-launch-' "$d/$name.socket"
    wait_for grep -Eq "$enter_pattern" "$d/$name.log"
    wait_for wofi_reaped
}
full_tab() {
    [[ $(current_tile "$d/tab.log") == "$((host_width - half)) $height" ]]
}
start_wofi_from_insert tab
select_fixture "ViWm New Tab Fixture" tab
wait_for full_tab
xdotool key u
wait_for grep -Fq "utf8: 'u'" "$d/tab.log"
start_wofi_from_insert vsp
select_fixture "ViWm Sibling Tile Fixture" sibling
wait_for split_right "$d/tab.log"
wait_for split_right "$d/sibling.log"

# A point in each half of the right output must reach a distinct client.
# Test pointer routing as well as configure sizes; mere size assertions
# would miss windows overlapping or remaining mapped from a hidden tab.
xdotool mousemove --window "$host" "$((half + (host_width-half)/4))" "$((height/2))" click 1
xdotool key v
wait_for grep -Fq "utf8: 'v'" "$d/tab.log"
xdotool mousemove --window "$host" "$((half + 3*(host_width-half)/4))" "$((height/2))" click 1
xdotool key w
wait_for grep -Fq "utf8: 'w'" "$d/sibling.log"
xdotool key Super_L+Shift_L+g
xdotool mousemove --window "$host" "$((half + (host_width-half)/4))" "$((height/2))" click 1
xdotool key r
wait_for grep -Fq "utf8: 'r'" "$d/right.log"
xdotool mousemove --window "$host" "$((half + 3*(host_width-half)/4))" "$((height/2))" click 1
xdotool key s
wait_for grep -Fq "utf8: 's'" "$d/selected.log"
xdotool key Super_L+g
xdotool mousemove --window "$host" "$((half + (host_width-half)/4))" "$((height/2))" click 1
xdotool key t
wait_for grep -Fq "utf8: 't'" "$d/tab.log"
printf 'Configured :tab creates an independent inner tab, :vsp tiles inside it and both tabs restore correct pointer targets.\n'

INNER
