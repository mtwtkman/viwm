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
pid=
launcher=
cleanup() {
    local result=$?
    for child in "$launcher" "$pid"; do
        [[ -z $child ]] || kill "$child" 2>/dev/null || :
        [[ -z $child ]] || wait "$child" 2>/dev/null || :
    done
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
"$1" -c "$XDG_RUNTIME_DIR/client" >"$XDG_RUNTIME_DIR/viwm.log" 2>&1 &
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
        fuzzel --dmenu --layer=overlay <"$XDG_RUNTIME_DIR/entries" >"$result" 2>"$log" &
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
