#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp' bash -s -- "$binary" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
export XDG_CONFIG_HOME=$XDG_RUNTIME_DIR/config XDG_CACHE_HOME=$XDG_RUNTIME_DIR/cache
export XDG_DATA_HOME=$XDG_RUNTIME_DIR/data XDG_DATA_DIRS=$XDG_RUNTIME_DIR/system
export REAL_FUZZEL
REAL_FUZZEL=$(command -v fuzzel)
mkdir -p "$XDG_RUNTIME_DIR/bin" "$XDG_DATA_HOME/applications" "$XDG_DATA_DIRS"
cat >"$XDG_RUNTIME_DIR/bin/fuzzel" <<'FUZZEL'
#!/bin/sh
printf '%s\n' "$$" >> "$XDG_RUNTIME_DIR/fuzzel.calls"
export WAYLAND_DEBUG=client
exec "$REAL_FUZZEL" "$@" 2>>"$XDG_RUNTIME_DIR/command.log"
FUZZEL
cat >"$XDG_RUNTIME_DIR/selected" <<'SELECTED'
#!/bin/sh
printf '%s %s %s %s\n' "$WAYLAND_DISPLAY" "$XDG_SESSION_TYPE" "$XDG_CURRENT_DESKTOP" "$VIWM_SESSION_DISPLAY" > "$XDG_RUNTIME_DIR/selected-app"
SELECTED
cat >"$XDG_RUNTIME_DIR/place" <<'PLACE'
#!/bin/sh
printf '%s\n' "$$" >"$XDG_RUNTIME_DIR/placed.pid"
printf '%s\n' "$WAYLAND_DISPLAY" >"$XDG_RUNTIME_DIR/placed.socket"
export WAYLAND_DEBUG=client
exec stdbuf -oL wev >"$XDG_RUNTIME_DIR/placed.log" 2>&1
PLACE
chmod +x "$XDG_RUNTIME_DIR/bin/fuzzel" "$XDG_RUNTIME_DIR/selected" "$XDG_RUNTIME_DIR/place"
cat >"$XDG_DATA_HOME/applications/viwm-test.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Violet Widget Test
Exec=$XDG_RUNTIME_DIR/selected
DESKTOP
cat >"$XDG_DATA_HOME/applications/viwm-placement.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Canvas Placement Fixture
Exec=$XDG_RUNTIME_DIR/place
DESKTOP
export PATH="$XDG_RUNTIME_DIR/bin:$PATH"
pid=
launcher=
second=
cleanup() {
    local result=$?
    for child in "$launcher" "$second" "$pid"; do
        [[ -z $child ]] || kill "$child" 2>/dev/null || :
        [[ -z $child ]] || wait "$child" 2>/dev/null || :
    done
    if [[ -s $XDG_RUNTIME_DIR/placed.pid ]]; then
        kill "$(cat "$XDG_RUNTIME_DIR/placed.pid")" 2>/dev/null || :
    fi
    if [[ -r $XDG_RUNTIME_DIR/client.pid ]]; then
        kill "$(cat "$XDG_RUNTIME_DIR/client.pid")" 2>/dev/null || :
    fi
    if (( result != 0 )); then
        tail -n 75 "$XDG_RUNTIME_DIR/"*.log >&2 || :
    fi
    rm -rf -- "$XDG_RUNTIME_DIR"
}
trap cleanup EXIT
cat >"$XDG_RUNTIME_DIR/client" <<'CLIENT'
#!/bin/sh
echo "$$" > "$XDG_RUNTIME_DIR/client.pid"
printf '%s\n' "$WAYLAND_DISPLAY" > "$XDG_RUNTIME_DIR/socket"
exec stdbuf -oL wev > "$XDG_RUNTIME_DIR/client.log" 2>&1
CLIENT
chmod +x "$XDG_RUNTIME_DIR/client"
"$1" --launcher fuzzel -c "$XDG_RUNTIME_DIR/client" >"$XDG_RUNTIME_DIR/viwm.log" 2>&1 &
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
wait_for host_ready
xdotool windowfocus --sync "$host"
client=$XDG_RUNTIME_DIR/client.log
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$client"
log=$XDG_RUNTIME_DIR/fuzzel.log
result=$XDG_RUNTIME_DIR/result
launch_fuzzel() {
    # Clear the old trace before forking, so readiness never matches an older run.
    : >"$log"
    : >"$result"
    env -u DISPLAY WAYLAND_DISPLAY="$(cat "$XDG_RUNTIME_DIR/socket")" WAYLAND_DEBUG=client \
        "$REAL_FUZZEL" --dmenu --layer=overlay <"$XDG_RUNTIME_DIR/entries" >"$result" 2>"$log" &
    launcher=$!
}
start_fuzzel() {
    launch_fuzzel
    wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$log"
}
closed() {
    ! kill -0 "$launcher" 2>/dev/null
}
enters() {
    [[ $(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+enter:' "$client" || :) -ge $1 ]]
}
printf 'alpha\nzulu\n' >"$XDG_RUNTIME_DIR/entries"

# Launcher input must not be interpreted as Normal-mode WM commands.
xdotool key Super_L+Escape
start_fuzzel
xdotool key Escape
wait_for closed
wait "$launcher" || :
launcher=
test ! -s "$result"
wait_for enters 2

start_fuzzel
xdotool type zulu
xdotool key Return
wait_for closed
wait "$launcher"
launcher=
grep -Fxq zulu "$result"
wait_for enters 3
xdotool key i x
wait_for grep -Fq "utf8: 'x'" "$client"
if grep -Fq "utf8: 'z'" "$client"; then
    echo 'Launcher input leaked to the previous tile.' >&2
    exit 1
fi
printf 'fuzzel accepted typing in Normal mode and returned input to the tile after Escape and selection.\n'
# The WM owns only the command. Let real fuzzel read and run our .desktop entry.
command_log=$XDG_RUNTIME_DIR/command.log
command_calls=$XDG_RUNTIME_DIR/fuzzel.calls
start_command() {
    : >"$command_log"
    xdotool key "${2:-colon}"
    xdotool type "${1:-new}"
    xdotool key Return
    wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$command_log"
}
start_alt_space() {
    : >"$command_log"
    xdotool key Alt_L+space
    wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$command_log"
}
command_reaped() {
    local app_pid
    [[ -s "$command_calls" ]] || return 1
    app_pid=$(tail -n1 "$command_calls")
    ! kill -0 "$app_pid" 2>/dev/null
}
xdotool key Super_L+Escape colon n e w Escape
start_command
xdotool key Escape
wait_for command_reaped
wait_for enters 4
start_command
xdotool type violet
xdotool key Return
wait_for grep -Eq '^viwm-launch-[^ ]+ wayland viwm [^ ]+
wait_for command_reaped
[[ $(wc -l <"$command_calls") -eq 2 ]]
wait_for enters 5
xdotool key h i m
wait_for grep -Fq "utf8: 'm'" "$client"
if grep -Fq "utf8: 'h'" "$client"; then
    echo ':new changed mode even though no window opened.' >&2
    exit 1
fi
printf ':new opens and reaps fuzzel; launching a command without a window leaves Normal mode unchanged.\n'

# The visible launcher keeps exclusive keyboard input while a background tile
# exits. When dismissed, focus must go to the tile that fills the closed one.
WAYLAND_DISPLAY=$(cat "$XDG_RUNTIME_DIR/socket") stdbuf -oL wev >"$XDG_RUNTIME_DIR/second.log" 2>&1 &
second=$!
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$XDG_RUNTIME_DIR/second.log"
host_width=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
client_width() {
    sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+);.*/\1/p' "$client" | tail -n1
}
client_is_split() {
    local width
    width=$(client_width)
    [[ -n $width ]] && (( width > 0 && width < host_width ))
}
client_is_full() {
    [[ $(client_width) == "$host_width" ]]
}
wait_for client_is_split
return_enters=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+enter:' "$client")
start_fuzzel
kill "$second"
wait "$second" || :
second=
wait_for client_is_full
xdotool key Escape
wait_for closed
wait "$launcher" || :
launcher=
wait_for enters "$((return_enters + 1))"
xdotool key i n
wait_for grep -Fq "utf8: 'n'" "$client"
printf 'The launcher restored focus to the surviving tile when the previously focused tile exited.\n'

# Full screen before a launch and after cancelling a pending :ws.
xdotool key Super_L+Escape
launch_count=$(wc -l <"$command_calls")
before_cancel=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+enter:' "$client")
start_command ws
xdotool key Escape
wait_for command_reaped
wait_for enters "$((before_cancel + 1))"
xdotool key k i u
wait_for grep -Fq "utf8: 'u'" "$client"
if grep -Fq "utf8: 'k'" "$client"; then
    echo 'Canceling the launch changed mode.' >&2
    exit 1
fi
wait_for client_is_full
test ! -e "$XDG_RUNTIME_DIR/placed.pid"
[[ $(wc -l <"$command_calls") -eq $((launch_count + 1)) ]]

host_height=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^HEIGHT=//p')
tile_height=$((host_height - 24))
client_is_full_tile() {
    local height
    height=$(sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: [0-9]+; height: ([0-9]+)$/\1/p' "$client" | tail -n1)
    client_is_full && [[ $height == "$tile_height" ]]
}
place_size() {
    grep -Eq "xdg_toplevel[^]]*\] configure: width: $1; height: $2$" "$XDG_RUNTIME_DIR/placed.log"
}
run_placement() {
    local command=$1 w=$2 h=$3
    rm -f -- "$XDG_RUNTIME_DIR/placed.pid" "$XDG_RUNTIME_DIR/placed.log" "$XDG_RUNTIME_DIR/placed.socket"
    if [[ ${4:-normal} == direct ]]; then
        start_command "$command" Super_L+Shift_L+semicolon
    elif [[ ${4:-normal} == alt-space ]]; then
        start_alt_space
    elif [[ ${4:-normal} == super-x || ${4:-normal} == super-v ]]; then
        : >"$command_log"
        xdotool key "Super_L+${4#super-}"
        wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$command_log"
    else
        xdotool key Super_L+Escape
        start_command "$command"
    fi
    xdotool type canvas
    xdotool key Return
    wait_for test -s "$XDG_RUNTIME_DIR/placed.socket"
    grep -Eq '^viwm-launch-' "$XDG_RUNTIME_DIR/placed.socket"
    wait_for test -s "$XDG_RUNTIME_DIR/placed.session"
    [[ $(cat "$XDG_RUNTIME_DIR/placed.session") == "$(cat "$XDG_RUNTIME_DIR/socket")" ]]
    wait_for place_size "$w" "$h"
    wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$XDG_RUNTIME_DIR/placed.log"
    wait_for command_reaped
    xdotool key y
    wait_for grep -Fq "utf8: 'y'" "$XDG_RUNTIME_DIR/placed.log"
    local placed_pid
    placed_pid=$(cat "$XDG_RUNTIME_DIR/placed.pid")
    local before_close
    before_close=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+enter:' "$client")
    if [[ ${4:-normal} == super-x || ${4:-normal} == super-v ]]; then
        xdotool key q
        wait_for grep -Fq "utf8: 'q'" "$XDG_RUNTIME_DIR/placed.log"
        local q_before
        q_before=$(grep -Fc "utf8: 'q'" "$XDG_RUNTIME_DIR/placed.log")
        xdotool key Super_L+q
        wait_for grep -Eq 'xdg_toplevel[@#][0-9]+\.close\(' "$XDG_RUNTIME_DIR/placed.log"
        [[ $(grep -Fc "utf8: 'q'" "$XDG_RUNTIME_DIR/placed.log") == "$q_before" ]]
        # wev versions may choose to defer the close request.
        kill "$placed_pid" 2>/dev/null || :
    else
        kill "$placed_pid"
    fi
    placed_gone() { ! kill -0 "$placed_pid" 2>/dev/null; }
    wait_for placed_gone
    rm -f -- "$XDG_RUNTIME_DIR/placed.pid"
    # A horizontal split already has the full output width. Wait for both
    # keyboard re-enter and full height before dispatching the next command.
    wait_for enters "$((before_close + 1))"
    wait_for client_is_full_tile
    if [[ $command == ws ]]; then
        # Closing the last window auto-removes the launched tab and returns
        # to its left neighbor, without a separate Shift+t.
        xdotool key i t
        wait_for grep -Fq "utf8: 't'" "$client"
    fi
}
run_placement new "$((host_width - host_width / 2))" "$tile_height"
run_placement sp "$host_width" "$((tile_height - tile_height / 2))"
run_placement vsp "$((host_width - host_width / 2))" "$tile_height"
run_placement ws "$host_width" "$tile_height"
printf ':new, :sp, :vsp, and :ws focused real fuzzel-launched windows in Insert mode; cancel left the layout unchanged.\n'

# From Insert, the command shortcut captures text without a mode switch.
# Canceling the command line, canceling fuzzel, and successful launch must
# all allow immediate ordinary client input without pressing i.
xdotool key Super_L+Shift_L+semicolon q Escape c
xdotool key Super_L+Shift_L+semicolon BackSpace d
wait_for grep -Fq "utf8: 'c'" "$client"
wait_for grep -Fq "utf8: 'd'" "$client"
if grep -Fq "utf8: 'q'" "$client"; then
    echo 'Direct command text leaked to the client.' >&2
    exit 1
fi
before_cancel=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+enter:' "$client")
start_command sp Super_L+Shift_L+semicolon
xdotool key Escape
wait_for command_reaped
wait_for enters "$((before_cancel + 1))"
xdotool key b
wait_for grep -Fq "utf8: 'b'" "$client"
wait_for client_is_full
run_placement sp "$host_width" "$((tile_height - tile_height / 2))" direct
run_placement vsp "$((host_width - host_width / 2))" "$tile_height" direct
printf 'Super+: directly opened commands; Escape returned to Insert and explicit splits launched correctly.\n'

# Alt+Space uses the same launch route as :new in both modes.
# Escape preserves the previous mode and does not leak the shortcut or create a tile.
before_cancel=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+enter:' "$client")
start_alt_space
xdotool key Escape
wait_for command_reaped
wait_for enters "$((before_cancel + 1))"
xdotool key a
wait_for grep -Fq "utf8: 'a'" "$client"
wait_for client_is_full_tile
xdotool key Super_L+Escape
before_cancel=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+enter:' "$client")
start_alt_space
xdotool key Escape
wait_for command_reaped
wait_for enters "$((before_cancel + 1))"
xdotool key j i e
wait_for grep -Fq "utf8: 'e'" "$client"
if grep -Fq "utf8: 'j'" "$client"; then
    echo 'Alt+Space cancellation changed the previous Normal mode.' >&2
    exit 1
fi
run_placement new "$((host_width - host_width / 2))" "$tile_height" alt-space
xdotool key Super_L+Escape
run_placement new "$((host_width - host_width / 2))" "$tile_height" alt-space
printf 'Alt+Space launches and focuses real applications from Insert and Normal, preserving the prior mode on cancel.\n'

# Direct split shortcuts must use the identical placement route in Insert,
# close only the newly focused tile, and not leak shortcut letters.
count_key() { grep -Fc "utf8: '$1'" "$client" || :; }
x_before=$(count_key x)
v_before=$(count_key v)
run_placement sp "$host_width" "$((tile_height - tile_height / 2))" super-x
run_placement vsp "$((host_width - host_width / 2))" "$tile_height" super-v
[[ $(count_key x) == "$x_before" && $(count_key v) == "$v_before" ]]
xdotool key x v
key_count_advanced() { (( $(count_key "$1") > $2 )); }
wait_for key_count_advanced x "$x_before"
wait_for key_count_advanced v "$v_before"
wait_for client_is_full_tile

# Cancel the launcher via each direct split shortcut. Previous Insert mode
# and the whole original tile must survive both cancellations.
for chord in Super_L+x Super_L+v; do
    before_cancel=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+enter:' "$client")
    : >"$command_log"
    xdotool key "$chord"
    wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$command_log"
    xdotool key Escape
    wait_for command_reaped
    wait_for enters "$((before_cancel + 1))"
    wait_for client_is_full_tile
done
q_before=$(count_key q)
xdotool key q
wait_for key_count_advanced q "$q_before"
printf 'Super+x and Super+v open real split launchers; Super+q closes the focused tile; cancellation and plain letters preserve Insert input.\n'

if [[ ${VIWM_TEST_PRIVACY_SHIELD:-} == 1 ]]; then
    start_fuzzel
    xdotool key Super_L+b
    wait_for closed
    wait "$launcher" || :
    launcher=
    grep -Eq 'zwlr_layer_surface_v1[@#][0-9]+\.closed\(' "$log"
    launch_fuzzel
    # A client rejected before its first configure may still be waiting for it.
    # Wait for protocol rejection and completion of the initial round trip, not exit.
    wait_for grep -Eq 'zwlr_layer_surface_v1[@#][0-9]+\.closed\(' "$log"
    rejected_roundtrip() {
        sed -nE '/zwlr_layer_surface_v1[@#][0-9]+\.closed\(/,$p' "$log" |
            grep -Eq 'wl_callback[@#][0-9]+\.done\('
    }
    wait_for rejected_roundtrip
    kill "$launcher" 2>/dev/null || :
    wait "$launcher" || :
    launcher=
    if grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$log"; then
        echo 'A new launcher took keyboard focus behind the privacy shield.' >&2
        exit 1
    fi
    printf 'The privacy shield closed the existing launcher and refused a new one.\n'
fi
INNER
 "$XDG_RUNTIME_DIR/selected-app"
[[ $(awk '{print $4}' "$XDG_RUNTIME_DIR/selected-app") == "$(cat "$XDG_RUNTIME_DIR/socket")" ]]
wait_for command_reaped
[[ $(wc -l <"$command_calls") -eq 2 ]]
wait_for enters 5
xdotool key h i m
wait_for grep -Fq "utf8: 'm'" "$client"
if grep -Fq "utf8: 'h'" "$client"; then
    echo ':new changed mode even though no window opened.' >&2
    exit 1
fi
printf ':new opens and reaps fuzzel; launching a command without a window leaves Normal mode unchanged.\n'

# The visible launcher keeps exclusive keyboard input while a background tile
# exits. When dismissed, focus must go to the tile that fills the closed one.
WAYLAND_DISPLAY=$(cat "$XDG_RUNTIME_DIR/socket") stdbuf -oL wev >"$XDG_RUNTIME_DIR/second.log" 2>&1 &
second=$!
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$XDG_RUNTIME_DIR/second.log"
host_width=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
client_width() {
    sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: ([0-9]+);.*/\1/p' "$client" | tail -n1
}
client_is_split() {
    local width
    width=$(client_width)
    [[ -n $width ]] && (( width > 0 && width < host_width ))
}
client_is_full() {
    [[ $(client_width) == "$host_width" ]]
}
wait_for client_is_split
return_enters=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+enter:' "$client")
start_fuzzel
kill "$second"
wait "$second" || :
second=
wait_for client_is_full
xdotool key Escape
wait_for closed
wait "$launcher" || :
launcher=
wait_for enters "$((return_enters + 1))"
xdotool key i n
wait_for grep -Fq "utf8: 'n'" "$client"
printf 'The launcher restored focus to the surviving tile when the previously focused tile exited.\n'

# Full screen before a launch and after cancelling a pending :ws.
xdotool key Super_L+Escape
launch_count=$(wc -l <"$command_calls")
before_cancel=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+enter:' "$client")
start_command ws
xdotool key Escape
wait_for command_reaped
wait_for enters "$((before_cancel + 1))"
xdotool key k i u
wait_for grep -Fq "utf8: 'u'" "$client"
if grep -Fq "utf8: 'k'" "$client"; then
    echo 'Canceling the launch changed mode.' >&2
    exit 1
fi
wait_for client_is_full
test ! -e "$XDG_RUNTIME_DIR/placed.pid"
[[ $(wc -l <"$command_calls") -eq $((launch_count + 1)) ]]

host_height=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^HEIGHT=//p')
tile_height=$((host_height - 24))
client_is_full_tile() {
    local height
    height=$(sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: [0-9]+; height: ([0-9]+)$/\1/p' "$client" | tail -n1)
    client_is_full && [[ $height == "$tile_height" ]]
}
place_size() {
    grep -Eq "xdg_toplevel[^]]*\] configure: width: $1; height: $2$" "$XDG_RUNTIME_DIR/placed.log"
}
run_placement() {
    local command=$1 w=$2 h=$3
    rm -f -- "$XDG_RUNTIME_DIR/placed.pid" "$XDG_RUNTIME_DIR/placed.log" "$XDG_RUNTIME_DIR/placed.socket"
    if [[ ${4:-normal} == direct ]]; then
        start_command "$command" Super_L+Shift_L+semicolon
    elif [[ ${4:-normal} == alt-space ]]; then
        start_alt_space
    elif [[ ${4:-normal} == super-x || ${4:-normal} == super-v ]]; then
        : >"$command_log"
        xdotool key "Super_L+${4#super-}"
        wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$command_log"
    else
        xdotool key Super_L+Escape
        start_command "$command"
    fi
    xdotool type canvas
    xdotool key Return
    wait_for test -s "$XDG_RUNTIME_DIR/placed.socket"
    grep -Eq '^viwm-launch-' "$XDG_RUNTIME_DIR/placed.socket"
    wait_for place_size "$w" "$h"
    wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$XDG_RUNTIME_DIR/placed.log"
    wait_for command_reaped
    xdotool key y
    wait_for grep -Fq "utf8: 'y'" "$XDG_RUNTIME_DIR/placed.log"
    local placed_pid
    placed_pid=$(cat "$XDG_RUNTIME_DIR/placed.pid")
    local before_close
    before_close=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+enter:' "$client")
    if [[ ${4:-normal} == super-x || ${4:-normal} == super-v ]]; then
        xdotool key q
        wait_for grep -Fq "utf8: 'q'" "$XDG_RUNTIME_DIR/placed.log"
        local q_before
        q_before=$(grep -Fc "utf8: 'q'" "$XDG_RUNTIME_DIR/placed.log")
        xdotool key Super_L+q
        wait_for grep -Eq 'xdg_toplevel[@#][0-9]+\.close\(' "$XDG_RUNTIME_DIR/placed.log"
        [[ $(grep -Fc "utf8: 'q'" "$XDG_RUNTIME_DIR/placed.log") == "$q_before" ]]
        # wev versions may choose to defer the close request.
        kill "$placed_pid" 2>/dev/null || :
    else
        kill "$placed_pid"
    fi
    placed_gone() { ! kill -0 "$placed_pid" 2>/dev/null; }
    wait_for placed_gone
    rm -f -- "$XDG_RUNTIME_DIR/placed.pid"
    # A horizontal split already has the full output width. Wait for both
    # keyboard re-enter and full height before dispatching the next command.
    wait_for enters "$((before_close + 1))"
    wait_for client_is_full_tile
    if [[ $command == ws ]]; then
        # Closing the last window auto-removes the launched tab and returns
        # to its left neighbor, without a separate Shift+t.
        xdotool key i t
        wait_for grep -Fq "utf8: 't'" "$client"
    fi
}
run_placement new "$((host_width - host_width / 2))" "$tile_height"
run_placement sp "$host_width" "$((tile_height - tile_height / 2))"
run_placement vsp "$((host_width - host_width / 2))" "$tile_height"
run_placement ws "$host_width" "$tile_height"
printf ':new, :sp, :vsp, and :ws focused real fuzzel-launched windows in Insert mode; cancel left the layout unchanged.\n'

# From Insert, the command shortcut captures text without a mode switch.
# Canceling the command line, canceling fuzzel, and successful launch must
# all allow immediate ordinary client input without pressing i.
xdotool key Super_L+Shift_L+semicolon q Escape c
xdotool key Super_L+Shift_L+semicolon BackSpace d
wait_for grep -Fq "utf8: 'c'" "$client"
wait_for grep -Fq "utf8: 'd'" "$client"
if grep -Fq "utf8: 'q'" "$client"; then
    echo 'Direct command text leaked to the client.' >&2
    exit 1
fi
before_cancel=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+enter:' "$client")
start_command sp Super_L+Shift_L+semicolon
xdotool key Escape
wait_for command_reaped
wait_for enters "$((before_cancel + 1))"
xdotool key b
wait_for grep -Fq "utf8: 'b'" "$client"
wait_for client_is_full
run_placement sp "$host_width" "$((tile_height - tile_height / 2))" direct
run_placement vsp "$((host_width - host_width / 2))" "$tile_height" direct
printf 'Super+: directly opened commands; Escape returned to Insert and explicit splits launched correctly.\n'

# Alt+Space uses the same launch route as :new in both modes.
# Escape preserves the previous mode and does not leak the shortcut or create a tile.
before_cancel=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+enter:' "$client")
start_alt_space
xdotool key Escape
wait_for command_reaped
wait_for enters "$((before_cancel + 1))"
xdotool key a
wait_for grep -Fq "utf8: 'a'" "$client"
wait_for client_is_full_tile
xdotool key Super_L+Escape
before_cancel=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+enter:' "$client")
start_alt_space
xdotool key Escape
wait_for command_reaped
wait_for enters "$((before_cancel + 1))"
xdotool key j i e
wait_for grep -Fq "utf8: 'e'" "$client"
if grep -Fq "utf8: 'j'" "$client"; then
    echo 'Alt+Space cancellation changed the previous Normal mode.' >&2
    exit 1
fi
run_placement new "$((host_width - host_width / 2))" "$tile_height" alt-space
xdotool key Super_L+Escape
run_placement new "$((host_width - host_width / 2))" "$tile_height" alt-space
printf 'Alt+Space launches and focuses real applications from Insert and Normal, preserving the prior mode on cancel.\n'

# Direct split shortcuts must use the identical placement route in Insert,
# close only the newly focused tile, and not leak shortcut letters.
count_key() { grep -Fc "utf8: '$1'" "$client" || :; }
x_before=$(count_key x)
v_before=$(count_key v)
run_placement sp "$host_width" "$((tile_height - tile_height / 2))" super-x
run_placement vsp "$((host_width - host_width / 2))" "$tile_height" super-v
[[ $(count_key x) == "$x_before" && $(count_key v) == "$v_before" ]]
xdotool key x v
key_count_advanced() { (( $(count_key "$1") > $2 )); }
wait_for key_count_advanced x "$x_before"
wait_for key_count_advanced v "$v_before"
wait_for client_is_full_tile

# Cancel the launcher via each direct split shortcut. Previous Insert mode
# and the whole original tile must survive both cancellations.
for chord in Super_L+x Super_L+v; do
    before_cancel=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+enter:' "$client")
    : >"$command_log"
    xdotool key "$chord"
    wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$command_log"
    xdotool key Escape
    wait_for command_reaped
    wait_for enters "$((before_cancel + 1))"
    wait_for client_is_full_tile
done
q_before=$(count_key q)
xdotool key q
wait_for key_count_advanced q "$q_before"
printf 'Super+x and Super+v open real split launchers; Super+q closes the focused tile; cancellation and plain letters preserve Insert input.\n'

if [[ ${VIWM_TEST_PRIVACY_SHIELD:-} == 1 ]]; then
    start_fuzzel
    xdotool key Super_L+b
    wait_for closed
    wait "$launcher" || :
    launcher=
    grep -Eq 'zwlr_layer_surface_v1[@#][0-9]+\.closed\(' "$log"
    launch_fuzzel
    # A client rejected before its first configure may still be waiting for it.
    # Wait for protocol rejection and completion of the initial round trip, not exit.
    wait_for grep -Eq 'zwlr_layer_surface_v1[@#][0-9]+\.closed\(' "$log"
    rejected_roundtrip() {
        sed -nE '/zwlr_layer_surface_v1[@#][0-9]+\.closed\(/,$p' "$log" |
            grep -Eq 'wl_callback[@#][0-9]+\.done\('
    }
    wait_for rejected_roundtrip
    kill "$launcher" 2>/dev/null || :
    wait "$launcher" || :
    launcher=
    if grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$log"; then
        echo 'A new launcher took keyboard focus behind the privacy shield.' >&2
        exit 1
    fi
    printf 'The privacy shield closed the existing launcher and refused a new one.\n'
fi
INNER
