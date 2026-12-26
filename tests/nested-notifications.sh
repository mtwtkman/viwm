#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
pixels=$(realpath "$(dirname "$0")/toolbar-pixels.py")
dbus-run-session -- xvfb-run -a -s '-screen 0 1600x900x24 -nolisten tcp' bash -s -- "$binary" "$pixels" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LC_ALL=C LIBGL_ALWAYS_SOFTWARE=1 VIWM_TEST_PRIVACY_SHIELD=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
d=$XDG_RUNTIME_DIR
export XDG_CONFIG_HOME="$d/config"
mkdir -p "$XDG_CONFIG_HOME"
pid=
mako_pid=
launcher=
cleanup() {
    local result=$?
    for child in "$launcher" "$mako_pid" "$pid"; do
        [[ -z $child ]] || kill "$child" 2>/dev/null || :
        [[ -z $child ]] || wait "$child" 2>/dev/null || :
    done
    if [[ -s $d/client.pid ]]; then kill "$(cat "$d/client.pid")" 2>/dev/null || :; fi
    if (( result != 0 )); then tail -n 70 "$d/"*.log >&2 || :; fi
    rm -rf -- "$d"
}
trap cleanup EXIT
cat >"$d/client" <<'CLIENT'
#!/bin/sh
echo "$$" >"$XDG_RUNTIME_DIR/client.pid"
printf '%s\n' "$WAYLAND_DISPLAY" >"$XDG_RUNTIME_DIR/socket"
exec stdbuf -oL wev >"$XDG_RUNTIME_DIR/client.log" 2>&1
CLIENT
chmod +x "$d/client"
cat >"$d/mako.conf" <<'MAKO'
font=monospace 10
background-color=#12ab34
text-color=#ffffff
border-size=0
width=240
height=100
margin=4
padding=12
anchor=top-right
layer=overlay
default-timeout=0
on-button-left=dismiss
MAKO
"$1" --no-startup -c "$d/client" >"$d/viwm.log" 2>&1 &
pid=$!
wait_for() {
    for ((attempt=0; attempt<150; ++attempt)); do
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
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$d/client.log"
w=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
xdotool mousemove --window "$host" 80 150
export WAYLAND_DISPLAY
WAYLAND_DISPLAY=$(cat "$d/socket")
env -u DISPLAY WAYLAND_DEBUG=client mako --config "$d/mako.conf" >"$d/mako.log" 2>&1 &
mako_pid=$!
wait_for makoctl list
notify-send -t 0 'viwm notification test' 'Passive overlay'
pixel() { python3 "$2" "$host" pixel "$((w - 10))" 10 "$1"; }
wait_for pixel 12ab34 "$2"
xdotool key a
wait_for grep -Fq "utf8: 'a'" "$d/client.log"
# A notification must never gain keyboard focus.
if grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$d/mako.log"; then
    echo 'Notification took keyboard focus' >&2
    exit 1
fi
# Record the client's initial focus before the launcher owns it.
client_enters_before=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+enter:' "$d/client.log")
printf 'alpha\nzulu\n' >"$d/entries"
env -u DISPLAY WAYLAND_DEBUG=client fuzzel --dmenu --layer=overlay <"$d/entries" >"$d/selected" 2>"$d/fuzzel.log" &
launcher=$!
wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$d/fuzzel.log"
wait_for pixel 12ab34 "$2"
xdotool key Escape
launcher_closed() { ! kill -0 "$launcher" 2>/dev/null; }
wait_for launcher_closed
wait "$launcher" || :
launcher=
# The launcher process can exit before the compositor handles its surface
# removal. Wait for the real keyboard-enter event before sending the next key.
client_refocused() {
    local count
    count=$(grep -Ec 'wl_keyboard[^]]*\][[:space:]]+enter:' "$d/client.log" || :)
    (( count > client_enters_before ))
}
wait_for client_refocused
xdotool key b
wait_for grep -Fq "utf8: 'b'" "$d/client.log"
# Click-to-dismiss must reach mako, not the desktop behind it.
buttons_before=$(grep -Ec 'wl_pointer[^]]*\][[:space:]]+button:' "$d/client.log" || :)
xdotool mousemove --window "$host" "$((w - 30))" 14 click 1
xdotool mousemove --window "$host" 80 150
wait_for pixel '!12ab34' "$2"
[[ "$(grep -Ec 'wl_pointer[^]]*\][[:space:]]+button:' "$d/client.log" || :)" == "$buttons_before" ]]
xdotool key c
wait_for grep -Fq "utf8: 'c'" "$d/client.log"
# Existing notifications and new updates must never appear over a lock.
notify-send -t 0 'Before lock' 'Must be hidden'
wait_for pixel 12ab34 "$2"
xdotool key Super_L+b
wait_for grep -Fq 'Privacy shield CI fixture active.' "$d/viwm.log"
wait_for pixel 000000 "$2"
notify-send -t 0 'While locked' 'Must not be visible'
sleep .3
pixel 000000 "$2"
printf 'Real mako notification rendered, retained client focus, coexisted with fuzzel, accepted pointer dismissal, and remained hidden while locked.\n'
INNER
