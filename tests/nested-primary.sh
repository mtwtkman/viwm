#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
fixture=$(realpath "$(dirname "$0")/primary-fixture.py")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp' bash -s -- "$binary" "$fixture" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
export PRIMARY_FIXTURE=$2
pid=
other_pid=
cleanup() {
    local result=$?
    [[ -z $other_pid ]] || kill "$other_pid" 2>/dev/null || :
    [[ -z $other_pid ]] || wait "$other_pid" 2>/dev/null || :
    [[ -z $pid ]] || kill "$pid" 2>/dev/null || :
    [[ -z $pid ]] || wait "$pid" 2>/dev/null || :
    if [[ -r $XDG_RUNTIME_DIR/client.pid ]]; then
        kill "$(cat "$XDG_RUNTIME_DIR/client.pid")" 2>/dev/null || :
    fi
    if (( result != 0 )); then
        grep -En 'primary_selection|wl_(keyboard|pointer).*\.(enter|leave|key|button)\(|PASTED' \
            "$XDG_RUNTIME_DIR/client.log" "$XDG_RUNTIME_DIR/target.log" >&2 || :
        tail -n 35 "$XDG_RUNTIME_DIR/viwm.log" >&2 || :
    fi
    rm -rf -- "$XDG_RUNTIME_DIR"
}
trap cleanup EXIT
cat >"$XDG_RUNTIME_DIR/client" <<'CLIENT'
#!/bin/sh
echo "$$" > "$XDG_RUNTIME_DIR/client.pid"
printf '%s\n' "$WAYLAND_DISPLAY" > "$XDG_RUNTIME_DIR/socket"
unset DISPLAY
export GDK_BACKEND=wayland GSK_RENDERER=cairo WAYLAND_DEBUG=client
exec /usr/bin/python3 -u "$PRIMARY_FIXTURE" source > "$XDG_RUNTIME_DIR/client.log" 2>&1
CLIENT
chmod +x "$XDG_RUNTIME_DIR/client"
"$1" -c "$XDG_RUNTIME_DIR/client" >"$XDG_RUNTIME_DIR/viwm.log" 2>&1 &
pid=$!
log=$XDG_RUNTIME_DIR/client.log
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
wait_for grep -Eq 'wl_surface[@#][0-9]+\.attach\(wl_buffer[@#][0-9]+' "$log"
env -u DISPLAY WAYLAND_DISPLAY="$(cat "$XDG_RUNTIME_DIR/socket")" GDK_BACKEND=wayland \
    GSK_RENDERER=cairo WAYLAND_DEBUG=client /usr/bin/python3 -u "$PRIMARY_FIXTURE" target \
    >"$XDG_RUNTIME_DIR/target.log" 2>&1 &
other_pid=$!
target=$XDG_RUNTIME_DIR/target.log
wait_for grep -Eq 'wl_surface[@#][0-9]+\.attach\(wl_buffer[@#][0-9]+' "$target"
xdotool mousemove --window "$host" 110 50 click 1 key ctrl+a
# The outgoing request only proves GTK queued a selection. Wait for the
# compositor's actual offer on the source before moving keyboard focus.
wait_for grep -Eq 'zwp_primary_selection_device_v1[@#][0-9]+\.selection\(zwp_primary_selection_offer_v1' "$log"
# First transfer keyboard focus, then middle-click in the other client's entry.
xdotool mousemove --window "$host" 920 50
wait_for grep -Eq 'wl_pointer[@#][0-9]+\.enter\(' "$target"
xdotool click 1
wait_for grep -Eq 'zwp_primary_selection_device_v1[@#][0-9]+\.selection\(zwp_primary_selection_offer_v1' "$target"
xdotool click 2
wait_for grep -Fx 'PASTED' "$target"
printf 'Primary selection pasted between independent GTK Wayland clients without clipboard copy.\n'
INNER
