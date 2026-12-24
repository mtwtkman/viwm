#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp -noreset' bash -s -- "$binary" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1 VIWM_TEST_DUAL_OUTPUT=1 VIWM_TEST_OUTPUT_HOTPLUG=1 VIWM_TEST_OUTPUT_CONTROL=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
export XDG_CONFIG_HOME="$XDG_RUNTIME_DIR/config" XDG_CACHE_HOME="$XDG_RUNTIME_DIR/cache"
d=$XDG_RUNTIME_DIR
pid= kanshi_pid=
cleanup() {
    local result=$?
    for child in "$kanshi_pid" "$pid"; do
        [[ -z $child ]] || kill "$child" 2>/dev/null || :
        [[ -z $child ]] || wait "$child" 2>/dev/null || :
    done
    if [[ -r $d/client.pid ]]; then kill "$(cat "$d/client.pid")" 2>/dev/null || :; fi
    if (( result != 0 )); then tail -n 120 "$d/"*.log >&2 || :; fi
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
    host=${ids%%$'\n'*}
    [[ -n $host ]]
}
wait_for host_ready
wait_for test -s "$d/socket"
export WAYLAND_DISPLAY=$(cat "$d/socket")
width=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
height=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^HEIGHT=//p')
half=$((width / 2))
position_is() {
    local status
    status=$(wlr-randr 2>/dev/null) || return 1
    printf '%s\n' "$status" | awk -v name="$1" -v pos="$2" '
        /^[^[:space:]]/ { active = ($1 == name) }
        active && /Position:/ { gsub(/[[:space:]]/, "", $0); if ($0 == "Position:" pos) ok=1 }
        END { exit !ok }
    '
}
wait_for position_is test-left 0,0
wait_for position_is test-right "$half,0"
cat >"$d/kanshi.conf" <<CONFIG
profile dual {
    output test-left enable position $half,0
    output test-right enable position 0,0
}
profile single {
    output test-left enable position 0,0
}
CONFIG
WAYLAND_DEBUG=client kanshi -c "$d/kanshi.conf" >"$d/kanshi.log" 2>&1 &
kanshi_pid=$!
wait_for position_is test-left "$half,0"
wait_for position_is test-right 0,0
wait_for grep -Eq 'zwlr_output_configuration_v1[@#][0-9]+\.succeeded\(' "$d/kanshi.log"
printf 'Real kanshi applied a complete reversed-output position profile.\n'

# Test a valid alternative layout, without applying it.
wlr-randr --dryrun --output test-left --pos 0,0 --output test-right --pos "$half,0" >"$d/test.log" 2>&1
position_is test-left "$half,0"
position_is test-right 0,0
# Reject overlapping geometry and unsupported enable/disable or scale
# changes without modifying either output.
if wlr-randr --output test-left --pos 0,0 >"$d/overlap.log" 2>&1; then
    echo 'Overlapping output configuration unexpectedly succeeded.' >&2; exit 1
fi
if wlr-randr --output test-left --off >"$d/disable.log" 2>&1; then
    echo 'Unsupported disable unexpectedly succeeded.' >&2; exit 1
fi
if wlr-randr --output test-left --scale 2 >"$d/scale.log" 2>&1; then
    echo 'Unsupported scale unexpectedly succeeded.' >&2; exit 1
fi
position_is test-left "$half,0"
position_is test-right 0,0
printf 'Test did not mutate positions; unsupported configurations were rejected atomically.\n'

# Real kanshi observes removed/recreated heads and reapplies the matching
# profile. Simulated disconnect retains the surviving physical mode.
xdotool windowsize --sync "$host" "$half" "$height"
wait_for position_is test-left 0,0
if wlr-randr | grep -q '^test-right '; then
    echo 'Removed head still advertised.' >&2; exit 1
fi
xdotool windowsize --sync "$host" "$width" "$height"
wait_for position_is test-left "$half,0"
wait_for position_is test-right 0,0
kill -0 "$kanshi_pid"
printf 'Kanshi observed unplug/replug and reapplied the configured profile.\n'
INNER
