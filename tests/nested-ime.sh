#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
tests=$(realpath "$(dirname "$0")")
dbus-run-session -- xvfb-run -a -s '-screen 0 1280x800x24 -nolisten tcp' bash -s -- "$binary" "$tests" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET GTK_IM_MODULE QT_IM_MODULE XMODIFIERS
export LC_ALL=C.UTF-8 LIBGL_ALWAYS_SOFTWARE=1 VIWM_TEST_SESSION_LOCK=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
d=$XDG_RUNTIME_DIR
export XDG_CONFIG_HOME=$d/config XDG_DATA_HOME=$d/data XDG_CACHE_HOME=$d/cache XDG_STATE_HOME=$d/state
mkdir -p "$XDG_CONFIG_HOME/fcitx5"
cat >"$XDG_CONFIG_HOME/fcitx5/profile" <<'PROFILE'
[Groups/0]
Name=Default
Default Layout=us
DefaultIM=mozc

[Groups/0/Items/0]
Name=keyboard-us
Layout=

[Groups/0/Items/1]
Name=mozc
Layout=

[GroupOrder]
0=Default
PROFILE
pid= locker= second_foot=
cleanup() {
    local result=$?
    for child in "$locker" "$second_foot" "$pid"; do
        [[ -z $child ]] || kill "$child" 2>/dev/null || :
        [[ -z $child ]] || wait "$child" 2>/dev/null || :
    done
    if [[ -r $d/client.pid ]]; then kill "$(cat "$d/client.pid")" 2>/dev/null || :; fi
    if (( result != 0 )); then
        for output in "$d/first" "$d/second"; do
            [[ ! -f $output ]] || { printf 'Terminal output %s (bytes):\n' "$output" >&2; od -An -tx1 "$output" >&2; }
        done
        tail -n 150 "$d/"*.log >&2 || :
    fi
    rm -rf -- "$d"
}
trap cleanup EXIT
cat >"$d/ime" <<'IME'
#!/bin/sh
export WAYLAND_DEBUG=client
exec fcitx5 >"$XDG_RUNTIME_DIR/ime.log" 2>&1
IME
cat >"$d/client" <<'CLIENT'
#!/bin/sh
printf '%s\n' "$WAYLAND_DISPLAY" >"$XDG_RUNTIME_DIR/socket"
echo "$$" >"$XDG_RUNTIME_DIR/client.pid"
export WAYLAND_DEBUG=client
exec foot -c /dev/null -e sh -c '
    IFS= read -r first
    printf "%s\n" "$first" >"$XDG_RUNTIME_DIR/first"
    IFS= read -r second
    printf "%s\n" "$second" >"$XDG_RUNTIME_DIR/second"
    exec sleep 300
' >"$XDG_RUNTIME_DIR/foot.log" 2>&1
CLIENT
chmod +x "$d/ime" "$d/client"
VIWM_TEST_IME_TAPS=1 "$1" --ime "$d/ime" -c "$d/client" >"$d/wm.log" 2>&1 &
pid=$!
wait_for() {
    local attempt
    for ((attempt=0; attempt<160; ++attempt)); do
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
wait_for test -s "$d/socket"
export WAYLAND_DISPLAY
WAYLAND_DISPLAY=$(cat "$d/socket")
wait_for grep -Eq 'zwp_input_method_keyboard_grab_v2#[0-9]+\.keymap' "$d/ime.log"
# This test verifies single taps and real conversions, not held-key cadence.
# Assert the test-only delay is in effect; exact output assertions stay intact.
wait_for grep -Eq 'zwp_input_method_keyboard_grab_v2#[0-9]+\.repeat_info\(25, 2000\)' "$d/ime.log"
# The public display must expose only the normal text-input global.
wayland-info >"$d/globals.log" 2>&1
grep -Fq 'zwp_text_input_manager_v3' "$d/globals.log"
if grep -Eq 'zwp_input_method_manager_v2|zwp_virtual_keyboard_manager_v1' "$d/globals.log"; then
    echo 'Ordinary client saw a privileged IME global.' >&2
    exit 1
fi
# Test ASCII passthrough via the virtual keyboard, then actual Mozc conversion.
fcitx5-remote -c
xdotool type --delay 80 ascii
xdotool key Return
wait_for grep -qx ascii "$d/first"
fcitx5-remote -s mozc
fcitx5-remote -o
xdotool type --delay 100 nihon
xdotool key space
# Waiting for any preedit is insufficient: the earlier kana preedit
# already matches, so the conversion may be confirmed before foot has
# even acknowledged the candidate's cursor rectangle. Both client logs
# use the same monotonic Wayland debug clock in this isolated session.
candidate_ready() {
    python3 - "$d/foot.log" "$d/ime.log" <<'PYTHON'
import re
import sys

def events(path):
    with open(path) as lines:
        for line in lines:
            match = re.match(r"\[\s*(\d+\.\d+)\]\s*(.*)", line)
            if match:
                yield float(match[1]), match[2]

candidate = False
commit = None
for stamp, event in events(sys.argv[1]):
    if re.search(r'zwp_text_input_v3#\d+\.preedit_string\("日本"', event):
        candidate = True
    elif re.search(r'-> zwp_text_input_v3#\d+\.commit\(\)', event):
        commit = stamp
# A geometry change following the candidate is optional. Instead require
# that the latest commit, whether before or after the candidate, has had
# time to reach the input method. The next stable check catches any
# cursor update queued by foot while drawing the candidate.
ready = candidate and commit is not None and any(
    stamp >= commit and re.search(r'zwp_input_method_v2#\d+\.done\(\)', event)
    for stamp, event in events(sys.argv[2])
)
sys.exit(not ready)
PYTHON
}
wait_for candidate_ready
sleep .2
wait_for candidate_ready
xdotool key Return
wait_for grep -Eq 'zwp_input_method_v2#[0-9]+\.commit_string.*日本' "$d/ime.log"
wait_for grep -Eq 'zwp_text_input_v3#[0-9]+\.commit_string.*日本' "$d/foot.log"
xdotool key Return
wait_for grep -qx 日本 "$d/second"
grep -Fq 'get_input_popup_surface' "$d/ime.log"
printf 'Real Fcitx5/Mozc converted Japanese in foot, passed ordinary keys, and used the private IME globals.\n'
# A real keyboard grab from Fcitx5 must not suppress WM zoom. Split with another
# foot, then check ordinary geometry, not a fullscreen protocol request.
WAYLAND_DEBUG=client foot -c /dev/null -e sleep 300 >"$d/zoom-foot.log" 2>&1 &
second_foot=$!
wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$d/zoom-foot.log"
wait_for grep -Eq 'wl_surface[@#][0-9]+\.attach\(wl_buffer[@#][0-9]+' "$d/zoom-foot.log"
wait_for grep -Eq 'zwp_text_input_v3[@#][0-9]+\.enter\(' "$d/zoom-foot.log"
width=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
height=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^HEIGHT=//p')
height=$((height - 24))
latest_zoom_size() {
    sed -nE 's/.*xdg_toplevel[@#][0-9]+\.configure\(([0-9]+), ([0-9]+),.*/\1 \2/p' "$d/zoom-foot.log" | tail -n1
}
zoom_size_is() { [[ $(latest_zoom_size) == "$1" ]]; }
split_size=$(latest_zoom_size)
[[ -n $split_size && $split_size != "$width $height" ]]
xdotool key Super_L+f
wait_for zoom_size_is "$width $height"
wait_for python3 "$2/toolbar-pixels.py" "$host" 202b43 title
# Only the expanded window has a hint. Neither press nor release of
# Escape (1), p (25) or a (30) should reach the IME grab.
picker_keys() {
    grep -Ec 'zwp_input_method_keyboard_grab_v2#[0-9]+\.key\([^,]+, [^,]+, (1|25|30), [01]\)' "$d/ime.log" || :
}
before=$(picker_keys)
xdotool key Super_L+p
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel "$((width/2-18))" "$((24+height/2-18))" ffd657
xdotool key Escape Super_L+p a
wait_for python3 "$2/toolbar-pixels.py" "$host" pixel "$((width/2-18))" "$((24+height/2-18))" '!ffd657'
[[ $(picker_keys) == "$before" ]]
xdotool key Super_L+f
wait_for zoom_size_is "$split_size"
kill "$second_foot"
wait "$second_foot" 2>/dev/null || :
second_foot=
printf 'Super+f zoom and restoration work while real Fcitx5 is enabled.\n'

# A real lock surface must receive the physical probe without the IME seeing
# it. Do not send a password or attempt PAM authentication.
WAYLAND_DEBUG=client swaylock --config /dev/null --color 224466 >"$d/lock.log" 2>&1 &
locker=$!
wait_for python3 "$2/toolbar-pixels.py" "$host" corner 224466
count() { grep -Ec 'zwp_input_method_keyboard_grab_v2#[0-9]+\.key\(' "$d/ime.log" || :; }
before=$(count)
xdotool key z
wait_for grep -Eq 'wl_keyboard#[0-9]+\.key\([^,]+, [^,]+, 44, 1\)' "$d/lock.log"
sleep .2
if [[ $(count) != "$before" ]]; then
    echo 'IME received a key from the locked session.' >&2
    exit 1
fi
printf 'A real lock surface received the key while the IME received no key event.\n'
INNER
