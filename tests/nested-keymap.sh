#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
xvfb-run -a -s '-screen 0 1280x800x24 -nolisten tcp' bash -s -- "$binary" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export XDG_RUNTIME_DIR LIBGL_ALWAYS_SOFTWARE=1
XDG_RUNTIME_DIR=$(mktemp -d)
pid=
cleanup() {
    local result=$?
    [[ -z $pid ]] || kill "$pid" 2>/dev/null || :
    [[ -z $pid ]] || wait "$pid" 2>/dev/null || :
    if [[ -r $XDG_RUNTIME_DIR/client.pid ]]; then
        kill "$(cat "$XDG_RUNTIME_DIR/client.pid")" 2>/dev/null || :
    fi
    if (( result != 0 )); then tail -n 100 "$XDG_RUNTIME_DIR/"*.log >&2 || :; fi
    rm -rf -- "$XDG_RUNTIME_DIR"
}
trap cleanup EXIT
# Use a full map with standard include sections, not merely XKB options.
cat >"$XDG_RUNTIME_DIR/remap.xkb" <<'MAP'
xkb_keymap {
    xkb_keycodes { include "evdev+aliases(qwerty)" };
    xkb_types { include "complete" };
    xkb_compat { include "complete" };
    xkb_symbols {
        include "pc+us+inet(evdev)"
        replace key <LALT> { [ Escape ] };
        replace key <RALT> { [ Super_L ] };
    };
};
MAP
printf 'not an XKB keymap\n' >"$XDG_RUNTIME_DIR/bad.xkb"
if timeout 5 "$1" --xkb-file "$XDG_RUNTIME_DIR/bad.xkb" -c false >"$XDG_RUNTIME_DIR/bad.log" 2>&1; then
    echo 'Invalid XKB map unexpectedly started.' >&2
    exit 1
fi
grep -Fq 'Invalid XKB keymap' "$XDG_RUNTIME_DIR/bad.log"
if timeout 5 "$1" --xkb-file "$XDG_RUNTIME_DIR/missing.xkb" -c false >"$XDG_RUNTIME_DIR/missing.log" 2>&1; then
    echo 'Missing XKB map unexpectedly started.' >&2
    exit 1
fi
grep -Fq 'Could not read XKB file' "$XDG_RUNTIME_DIR/missing.log"
cat >"$XDG_RUNTIME_DIR/client" <<'CLIENT'
#!/bin/sh
echo "$$" > "$XDG_RUNTIME_DIR/client.pid"
exec stdbuf -oL wev > "$XDG_RUNTIME_DIR/client.log" 2>&1
CLIENT
chmod +x "$XDG_RUNTIME_DIR/client"
"$1" --xkb-file "$XDG_RUNTIME_DIR/remap.xkb" -c "$XDG_RUNTIME_DIR/client" >"$XDG_RUNTIME_DIR/viwm.log" 2>&1 &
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
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$XDG_RUNTIME_DIR/client.log"
# Left Alt becomes an ordinary Escape for the client; right Alt becomes
# Super for the viwm shortcut that enters Normal.
xdotool key Alt_L
wait_for grep -Eq 'sym: Escape[[:space:]]' "$XDG_RUNTIME_DIR/client.log"
xdotool key Alt_R+Escape i b
wait_for grep -Fq "utf8: 'b'" "$XDG_RUNTIME_DIR/client.log"
if grep -Fq "utf8: 'i'" "$XDG_RUNTIME_DIR/client.log"; then
    echo 'The remapped Super did not enter Normal mode.' >&2
    exit 1
fi
printf 'Custom XKB map changed client keysyms and viwm modal shortcuts; invalid/missing maps fail explicitly.\n'
INNER
