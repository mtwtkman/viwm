#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "$1")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp -noreset' bash -s -- "$binary" "$2" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1 VIWM_TEST_DUAL_OUTPUT=1 GDK_BACKEND=wayland NO_AT_BRIDGE=1 GTK_USE_PORTAL=0
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
d=$XDG_RUNTIME_DIR
export XDG_CONFIG_HOME="$d/config" XDG_CACHE_HOME="$d/cache"
export REAL_PICKER
REAL_PICKER=$(command -v "$2")
mkdir -p "$d/bin" "$XDG_CONFIG_HOME/viwm"
if [[ $2 == wofi ]]; then launcher_command='wofi --show drun'; else launcher_command=fuzzel; fi
cat >"$d/bin/$2" <<'PICKER'
#!/bin/sh
printf '%s\n' "$$" >"$XDG_RUNTIME_DIR/picker.pid"
printf '%s\n' "$@" >"$XDG_RUNTIME_DIR/picker.args"
cat >"$XDG_RUNTIME_DIR/rows"
if [ -f "$XDG_RUNTIME_DIR/invalid" ]; then
    printf 'not a snapshot row\n'
    exit 0
fi
export WAYLAND_DEBUG=client
exec "$REAL_PICKER" "$@" <"$XDG_RUNTIME_DIR/rows" 2>"$XDG_RUNTIME_DIR/picker.log"
PICKER
cat >"$d/client" <<'CLIENT'
#!/bin/sh
printf '%s\n' "$$" >"$XDG_RUNTIME_DIR/a.pid"
printf '%s\n' "$WAYLAND_DISPLAY" >"$XDG_RUNTIME_DIR/socket"
exec stdbuf -oL wev >"$XDG_RUNTIME_DIR/a.log" 2>&1
CLIENT
chmod +x "$d/bin/$2" "$d/client"
export PATH="$d/bin:$PATH"
pid=
cleanup() {
    local result=$?
    for file in "$d"/*.pid; do
        [[ ! -r $file ]] || kill "$(cat "$file")" 2>/dev/null || :
    done
    [[ -z $pid ]] || kill "$pid" 2>/dev/null || :
    [[ -z $pid ]] || wait "$pid" 2>/dev/null || :
    if (( result != 0 )); then
        cat "$d/rows" "$d/picker.args" >&2 || :
        tail -n 80 "$d/"*.log >&2 || :
    fi
    rm -rf -- "$d"
}
trap cleanup EXIT
"$1" --launcher "$launcher_command" --no-startup -c "$d/client" >"$d/viwm.log" 2>&1 &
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
half=$((width / 2))
key_received() { grep -Fq "utf8: '$2'" "$d/$1.log"; }
new_client() {
    WAYLAND_DISPLAY=$(cat "$d/socket") stdbuf -oL wev >"$d/$1.log" 2>&1 &
    printf '%s\n' "$!" >"$d/$1.pid"
    wait_for grep -Eq "$enter_pattern" "$d/$1.log"
}
xdotool mousemove --window "$host" "$((half+30))" 80 click 1
new_client b
xdotool key Super_L+7
new_client c
xdotool key Super_L+2
new_client e
xdotool key Super_L+Shift_L+t
xdotool key Super_L+Shift_L+g
xdotool key b
wait_for key_received b b

picker_start() {
    rm -f "$d/picker.pid" "$d/picker.log" "$d/rows" "$d/picker.args"
    xdotool key Super_L+Shift_L+semicolon
    xdotool type ls
    xdotool key Return
    wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$d/picker.log"
    wait_for test -s "$d/rows"
    grep -Fxq -- --dmenu "$d/picker.args"
    ! grep -Fxq drun "$d/picker.args"
}
picker_reaped() {
    [[ -s $d/picker.pid ]] && ! kill -0 "$(cat "$d/picker.pid")" 2>/dev/null
}
select_window() {
    local label="$1" id
    id=$(grep -F "$label" "$d/rows" | awk 'NR==1{print $1}')
    [[ -n $id ]]
    xdotool type --delay 25 "$id"
    sleep .3
    xdotool key Return
    wait_for picker_reaped
}
# All four live clients have the same default title; each has an
# unambiguous snapshot row, including hidden workspaces and tab pages.
picker_start
[[ $(wc -l <"$d/rows") == 4 ]]
for label in '[1:1]' '[2:1]' '[2:2]' '[7:1]'; do
    grep -Fq "$label" "$d/rows"
done
[[ $(awk '{print $1}' "$d/rows" | sort -u | wc -l) == 4 ]]
select_window '[7:1]'
xdotool key 1
wait_for key_received c 1
! key_received b 1
picker_start
select_window '[2:2]'
xdotool key 2
wait_for key_received e 2
! key_received c 2
picker_start
select_window '[1:1]'
xdotool key 3
wait_for key_received a 3
! key_received e 3

# A cancel invoked from Normal preserves both the root and modal state.
rm -f "$d/picker.pid" "$d/picker.log"
xdotool key Super_L+Escape Shift_L+semicolon
xdotool type ls
xdotool key Return
wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$d/picker.log"
xdotool key Escape
wait_for picker_reaped
xdotool key q i 4
wait_for key_received a 4
! key_received a q

# The snapshot contains a hidden tab that is destroyed while the picker
# runs. Selection must not activate any other window with the reused number.
picker_start
grep -Fq '[2:2]' "$d/rows"
kill "$(cat "$d/e.pid")"
wait "$(cat "$d/e.pid")" 2>/dev/null || :
rm -f "$d/e.pid"
select_window '[2:2]'
xdotool key 5
wait_for key_received a 5
! key_received b 5
! key_received c 5

# An arbitrary successful stdout from a configured picker is not a command
# and must not activate anything or open a new app.
touch "$d/invalid"
rm -f "$d/picker.pid" "$d/picker.log"
xdotool key Super_L+Shift_L+semicolon
xdotool type ls
xdotool key Return
wait_for picker_reaped
xdotool key 6
wait_for key_received a 6
! key_received b 6
! key_received c 6
# Command completion is a separate dmenu invocation, not an app launch.
rm -f "$d/invalid"
# Isolate the completion scenario from the workspaces and modal state
# used by the earlier window-picker checks. Verify which page is selected
# before introducing the mover; issuing both tab shortcuts back-to-back
# leaves the fixture's expected source focus ambiguous.
xdotool key Super_L+8
new_client completion_source
new_client completion_target
xdotool key 7
wait_for key_received completion_target 7
xdotool key Super_L+Shift_L+t
xdotool key 8
wait_for key_received completion_target 8
xdotool key Super_L+Shift_L+g
xdotool key 7
wait_for key_received completion_source 7
new_client mover
completion_picker() {
    rm -f "$d/picker.pid" "$d/picker.log" "$d/rows"
    xdotool key Tab
    wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$d/picker.log"
    wait_for test -s "$d/rows"
    # GTK/wofi can receive keyboard focus before its list is rendered.
    # Wait for a real buffer before interacting with the picker.
    wait_for grep -Eq 'wl_surface[@#][0-9]+\.attach\(wl_buffer' "$d/picker.log"
}
select_completion() {
    local row="$1"
    # Type the exact candidate, as in select_window, rather than assuming
    # the launcher's first row is ready and automatically highlighted.
    xdotool type --delay 25 "$row"
    sleep .3
    xdotool key Return
    wait_for picker_reaped
}
xdotool key Super_L+Shift_L+semicolon
completion_picker
grep -Fxq sp "$d/rows"
grep -Fxq move_to_next_tab "$d/rows"
xdotool key Escape
wait_for picker_reaped
xdotool type 'sp '
completion_picker
[[ $(cat "$d/rows") == t ]]
select_completion t
completion_picker
[[ $(cat "$d/rows") == 2 ]]
select_completion 2
# Selection only fills input. The same contextual row is still valid until
# the explicit Return executes the pending command.
completion_picker
[[ $(cat "$d/rows") == 2 ]]
xdotool key Escape
wait_for picker_reaped
xdotool key Return 8
wait_for key_received mover 8
xdotool key Super_L+Shift_L+g 9
wait_for key_received completion_source 9
! key_received mover 9
! key_received completion_target 9
printf 'Real %s command completion preserved the command on Escape, filled dynamic tab arguments, and moved only on Return.\n' "$2"
printf 'Real %s :ls selected hidden workspace/tab and duplicate titles, preserved cancel, and rejected vanished/invalid targets.\n' "$2"
INNER
