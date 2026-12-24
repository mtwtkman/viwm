#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
xvfb-run -a -s '-screen 0 1280x800x24 -nolisten tcp' bash -s -- "$binary" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LC_ALL=C LIBGL_ALWAYS_SOFTWARE=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
pid= audio=
cleanup() {
    local result=$?
    for child in "$pid" "$audio"; do
        [[ -z $child ]] || kill "$child" 2>/dev/null || :
        [[ -z $child ]] || wait "$child" 2>/dev/null || :
    done
    if [[ -r $XDG_RUNTIME_DIR/client.pid ]]; then
        kill "$(cat "$XDG_RUNTIME_DIR/client.pid")" 2>/dev/null || :
    fi
    if (( result != 0 )); then tail -n 100 "$XDG_RUNTIME_DIR/"*.log >&2 || :; fi
    rm -rf -- "$XDG_RUNTIME_DIR"
}
trap cleanup EXIT
mkdir "$XDG_RUNTIME_DIR/pulse"
export PULSE_SERVER="unix:$XDG_RUNTIME_DIR/pulse/native"
HOME="$XDG_RUNTIME_DIR" PULSE_RUNTIME_PATH="$XDG_RUNTIME_DIR/pulse" \
    PULSE_STATE_PATH="$XDG_RUNTIME_DIR/state" XDG_CONFIG_HOME="$XDG_RUNTIME_DIR/config" \
    pulseaudio -n --daemonize=no --exit-idle-time=-1 --use-pid-file=no --log-target=stderr \
    "--load=module-native-protocol-unix socket=$XDG_RUNTIME_DIR/pulse/native auth-anonymous=1" \
    '--load=module-null-sink sink_name=viwm_test' >"$XDG_RUNTIME_DIR/pulse.log" 2>&1 &
audio=$!
wait_for() {
    local attempt
    for ((attempt=0; attempt<100; ++attempt)); do
        if "$@"; then return 0; fi
        sleep .1
    done
    printf 'Timed out waiting for: %s\n' "$*" >&2
    return 1
}
wait_for pactl get-sink-volume viwm_test
pactl set-sink-volume viwm_test 40%
cat >"$XDG_RUNTIME_DIR/client" <<'CLIENT'
#!/bin/sh
echo "$$" > "$XDG_RUNTIME_DIR/client.pid"
exec stdbuf -oL wev > "$XDG_RUNTIME_DIR/client.log" 2>&1
CLIENT
chmod +x "$XDG_RUNTIME_DIR/client"
VIWM_TEST_AUDIO_KEYS=1 "$1" -c "$XDG_RUNTIME_DIR/client" >"$XDG_RUNTIME_DIR/viwm.log" 2>&1 &
pid=$!
host_ready() {
    local ids
    ids=$(xdotool search --onlyvisible --pid "$pid" 2>/dev/null) || return 1
    host=${ids%%$'\n'*}
    [[ -n $host ]]
}
wait_for host_ready
xdotool windowfocus --sync "$host"
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$XDG_RUNTIME_DIR/client.log"
# Wait for the actual viwm client to subscribe to the server, then allow the
# initial snapshot to be delivered to its compositor loop.
audio_client_ready() { pactl list clients | grep -Fq 'application.name = "viwm-volume"'; }
wait_for audio_client_ready
sleep .2
# Hover creates a small overlay beneath the bar, not a replacement title.
width=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
title_hash() { python3 tests/toolbar-pixels.py "$host" 202B43 title; }
xdotool mousemove --window "$host" 400 100
wait_for title_hash >/dev/null
baseline=$(title_hash)
# At 40%, the volume slot is 20px icon + 3px gap + 24px text + 3px gap.
# It precedes the 136px date/time. The popup is anchored at that slot.
anchor=$((width - 136 - 38))
xdotool mousemove --window "$host" "$((anchor + 8))" 10
wait_for python3 tests/toolbar-pixels.py "$host" pixel "$((anchor + 2))" 26 111827
[[ $(title_hash) == "$baseline" ]]
xdotool mousemove --window "$host" 400 100
wait_for python3 tests/toolbar-pixels.py "$host" pixel "$((anchor + 2))" 26 '!111827'
[[ $(title_hash) == "$baseline" ]]
volume_is() { pactl get-sink-volume viwm_test | grep -Eq "/[[:space:]]+$1%[[:space:]]+/"; }
mute_is() { pactl get-sink-mute viwm_test | grep -Fq "Mute: $1"; }
# Input mode, Normal mode, and repeated presses through the real input path.
xdotool key XF86AudioRaiseVolume XF86AudioRaiseVolume
wait_for volume_is 50
xdotool key Super_L+Escape XF86AudioLowerVolume XF86AudioMute
wait_for volume_is 45
wait_for mute_is yes
xdotool key XF86AudioMute i a
wait_for mute_is no
wait_for grep -Fq "utf8: 'a'" "$XDG_RUNTIME_DIR/client.log"
if grep -Eq 'sym: XF86Audio(RaiseVolume|LowerVolume|Mute)|key: (113|114|115); state:' "$XDG_RUNTIME_DIR/client.log"; then
    echo 'A media key press or release leaked to the focused client.' >&2
    exit 1
fi
printf 'XF86 volume keys changed the actual default audio output in Insert and Normal without leaking to wev.\n'
INNER
