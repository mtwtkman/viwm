#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
xvfb-run -a -s '-screen 0 1280x800x24 -nolisten tcp' bash -s -- "$binary" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LC_ALL=C LIBGL_ALWAYS_SOFTWARE=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
pid=
cleanup() {
    local result=$?
    if [[ -n $pid ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; fi
    if (( result != 0 )); then tail -n 100 "$XDG_RUNTIME_DIR/"*.log >&2 || :; fi
    rm -rf -- "$XDG_RUNTIME_DIR"
}
trap cleanup EXIT
wait_for() {
    local attempt
    for ((attempt=0; attempt<100; ++attempt)); do
        if "$@"; then return 0; fi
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
cat >"$XDG_RUNTIME_DIR/client" <<'CLIENT'
#!/bin/sh
exec stdbuf -oL wev
CLIENT
chmod +x "$XDG_RUNTIME_DIR/client"
for method in command shortcut; do
    "$1" -c "$XDG_RUNTIME_DIR/client" >"$XDG_RUNTIME_DIR/$method.log" 2>&1 &
    pid=$!
    wait_for host_ready
    xdotool windowfocus --sync "$host"
    wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$XDG_RUNTIME_DIR/$method.log"
    # The old chord must no longer exit the compositor.
    xdotool key Super_L+Shift_L+Escape
    sleep .2
    kill -0 "$pid"
    if [[ $method == command ]]; then
        xdotool key Super_L+Shift_L+semicolon e x i t Return
    else
        xdotool key Super_L+Shift_L+e
    fi
    exited() { ! kill -0 "$pid" 2>/dev/null; }
    wait_for exited
    wait "$pid"
    pid=
done
printf 'Confirmed :exit and Super+Shift+e gracefully exit; old chord does not.\n'
INNER
