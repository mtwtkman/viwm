#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
sources=$(realpath "$(dirname "$0")")
xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp -noreset' bash -s -- "$binary" "$sources" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LIBGL_ALWAYS_SOFTWARE=1 XDG_RUNTIME_DIR VIWM_TEST_SESSION_LOCK=1
XDG_RUNTIME_DIR=$(mktemp -d)
d=$XDG_RUNTIME_DIR
export XDG_CONFIG_HOME="$d/config"
pid= second= copy= primary= locker=
cleanup() {
    local rc=$?
    for child in "$copy" "$primary" "$locker" "$second" "$pid"; do
        [[ -z $child ]] || kill "$child" 2>/dev/null || :
    done
    for child in "$copy" "$primary" "$locker" "$second" "$pid"; do
        [[ -z $child ]] || wait "$child" 2>/dev/null || :
    done
    if [[ -s $d/client.pid ]]; then kill "$(cat "$d/client.pid")" 2>/dev/null || :; fi
    if (( rc )); then
        for log in "$d/"*.log; do
            printf 'Log %s:\n' "$log" >&2
            tail -n 50 "$log" >&2 || :
        done
    fi
    rm -rf -- "$d"
}
trap cleanup EXIT
cat >"$d/client" <<'CLIENT'
#!/bin/sh
echo "$$" >"$XDG_RUNTIME_DIR/client.pid"
printf '%s\n' "$WAYLAND_DISPLAY" >"$XDG_RUNTIME_DIR/socket"
export WAYLAND_DEBUG=client
exec foot -c /dev/null -e sleep 300 >"$XDG_RUNTIME_DIR/first.log" 2>&1
CLIENT
chmod +x "$d/client"
"$1" --no-startup -c "$d/client" >"$d/viwm.log" 2>&1 &
pid=$!
wait_for() {
    for ((i=0; i<120; ++i)); do
        if "$@"; then return 0; fi
        kill -0 "$pid" 2>/dev/null || break
        sleep .1
    done
    printf 'Timed out: %s\n' "$*" >&2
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
wait_for test -s "$d/socket"
export WAYLAND_DISPLAY
WAYLAND_DISPLAY=$(cat "$d/socket")
wayland-info >"$d/globals.log" 2>&1
grep -Fq zwlr_data_control_manager_v1 "$d/globals.log"
wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$d/first.log"
WAYLAND_DEBUG=client foot -c /dev/null -e sleep 300 >"$d/second.log" 2>&1 &
second=$!
wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$d/second.log"
sleep .3
events() {
    grep -Ec 'xdg_toplevel[@#][0-9]+\.configure\(|wl_keyboard[@#][0-9]+\.(enter|leave)\(' "$1" || :
}
first_before=$(events "$d/first.log")
second_before=$(events "$d/second.log")
python3 -c 'print("long clipboard line " * 500, end="")' >"$d/payload"
WAYLAND_DEBUG=client wl-copy --foreground --type text/plain <"$d/payload" >"$d/copy.log" 2>&1 &
copy=$!
paste_matches() {
    WAYLAND_DEBUG=client timeout 2s wl-paste --no-newline "$@" >"$d/pasted" 2>>"$d/paste.log" &&
        cmp -s "$d/payload" "$d/pasted"
}
wait_for paste_matches
WAYLAND_DEBUG=client wl-copy --primary --foreground --type text/plain <"$d/payload" >"$d/primary.log" 2>&1 &
primary=$!
wait_for paste_matches --primary
sleep .3
[[ $(events "$d/first.log") == "$first_before" ]]
[[ $(events "$d/second.log") == "$second_before" ]]
if grep -Eq 'get_toplevel\(|get_shell_surface\(' "$d/copy.log" "$d/primary.log" "$d/paste.log"; then
    echo 'Clipboard client created an unexpected toplevel.' >&2
    exit 1
fi
printf 'Real wl-copy/wl-paste transferred long clipboard and PRIMARY data without a window, focus loss, or terminal resize.\n'
swaylock --config /dev/null --color 224466 >"$d/lock.log" 2>&1 &
locker=$!
wait_for python3 "$2/toolbar-pixels.py" "$host" corner 224466
if timeout 3s wl-paste >"$d/locked-paste" 2>"$d/locked.log"; then
    echo 'Locked session admitted a new clipboard device.' >&2
    exit 1
else
    status=$?
    [[ $status != 124 ]] || { echo 'Clipboard request hung while locked.' >&2; exit 1; }
fi
test ! -s "$d/locked-paste"
printf 'The locked session rejected new data-control devices.\n'
INNER