#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "$1")
test_sources=$(realpath "$(dirname "$0")")
screen=1600x900x24
if [[ ${3:-plain} == parallel ]]; then screen=2400x1400x24; fi
xvfb-run -a -s "-screen 0 $screen -nolisten tcp -noreset" dbus-run-session -- bash -s -- "$binary" "${2:-fuzzel}" "${3:-plain}" "$test_sources" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET XDG_ACTIVATION_TOKEN
export LIBGL_ALWAYS_SOFTWARE=1 MOZ_ENABLE_WAYLAND=1 GDK_BACKEND=wayland NO_AT_BRIDGE=1 GTK_USE_PORTAL=0
export REAL_FIREFOX REAL_LAUNCHER
REAL_FIREFOX=$(command -v firefox)
REAL_LAUNCHER=$(command -v "$2")
"$REAL_FIREFOX" --version
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
d=$XDG_RUNTIME_DIR
export HOME="$d/home" XDG_CONFIG_HOME="$d/config" XDG_DATA_HOME="$d/data" XDG_CACHE_HOME="$d/cache"
export XDG_DATA_DIRS="$d/system:/usr/local/share:/usr/share"
mkdir -p "$HOME" "$d/profile" "$d/bin" "$XDG_DATA_HOME/applications" "$d/system"
pid=
cleanup() {
    local rc=$?
    # Filter protocol metadata only, rather than dumping unrelated browser traffic.
    if [[ -f $d/firefox.log ]]; then
        grep -E 'xdg_(toplevel|surface|activation_v1)[@#].*(get_toplevel|configure\(|set_min_size|set_max_size|set_window_geometry|ack_configure|activate\()' "$d/firefox.log" | tail -150 >&2 || :
        printf '\nBrowser launch metadata:\n' >&2
        if (( rc )); then tail -50 "$d/firefox.log" >&2 || :; fi
        cat "$d/remote.log" >&2 2>/dev/null || :
    fi
    for f in "$d/browser.pid" "$d/launcher.pid"; do
        if [[ -s $f ]]; then kill "$(cat "$f")" 2>/dev/null || :; fi
    done
    if [[ -n $pid ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; fi
    grep -F 'viwm-launch:' "$d/viwm.log" >&2 || :
    grep -F 'viwm-layout:' "$d/viwm.log" >&2 || :
    if (( rc )); then tail -n 80 "$d/viwm.log" >&2 || :; fi
    # Firefox can still be flushing its isolated profile after TERM and
    # after the compositor exits. Retry only cleanup, preserving the test
    # result and failing if the directory cannot actually be removed.
    for ((attempt=0; attempt<50; ++attempt)); do
        if rm -rf -- "$d" 2>/dev/null; then exit "$rc"; fi
        sleep .1
    done
    rm -rf -- "$d"
    exit "$rc"
}
trap cleanup EXIT
cat >"$d/profile/user.js" <<'PREFS'
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("browser.startup.homepage_override.mstone", "ignore");
user_pref("browser.startup.page", 0);
user_pref("browser.aboutwelcome.enabled", false);
user_pref("browser.newtabpage.enabled", false);
user_pref("browser.startup.firstrunSkipsHomepage", true);
user_pref("datareporting.policy.dataSubmissionEnabled", false);
user_pref("toolkit.telemetry.enabled", false);
user_pref("app.update.enabled", false);
PREFS
cat >"$d/client" <<'CLIENT'
#!/bin/sh
printf '%s\n' "$$" >"$XDG_RUNTIME_DIR/browser.pid"
printf '%s\n' "$WAYLAND_DISPLAY" >"$XDG_RUNTIME_DIR/socket"
export WAYLAND_DEBUG=client
exec "$REAL_FIREFOX" --profile "$XDG_RUNTIME_DIR/profile" about:blank >"$XDG_RUNTIME_DIR/firefox.log" 2>&1
CLIENT
cat >"$d/bin/$2" <<'LAUNCHER'
#!/bin/sh
printf '%s\n' "$$" >"$XDG_RUNTIME_DIR/launcher.pid"
export WAYLAND_DEBUG=client
exec "$REAL_LAUNCHER" "$@" 2>"$XDG_RUNTIME_DIR/launcher.log"
LAUNCHER
cat >"$d/remote" <<'REMOTE'
#!/bin/sh
# Do not log the token itself.
printf '%s token-present=%s\n' "$WAYLAND_DISPLAY" "${XDG_ACTIVATION_TOKEN:+yes}" >>"$XDG_RUNTIME_DIR/remote.log"
if [ ! -e "$XDG_RUNTIME_DIR/browser.pid" ]; then
    printf "%s\n" "$" >"$XDG_RUNTIME_DIR/browser.pid"
    printf "%s\n" "$WAYLAND_DISPLAY" >"$XDG_RUNTIME_DIR/socket"
    export WAYLAND_DEBUG=client
    exec "$REAL_FIREFOX" --profile "$XDG_RUNTIME_DIR/profile" about:blank >"$XDG_RUNTIME_DIR/firefox.log" 2>&1
fi
exec "$REAL_FIREFOX" --profile "$XDG_RUNTIME_DIR/profile" >>"$XDG_RUNTIME_DIR/remote.stderr.log" 2>&1
REMOTE
chmod +x "$d/client" "$d/bin/$2" "$d/remote"
cat >"$XDG_DATA_HOME/applications/viwm-firefox.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=ViWm Firefox Fixture
Exec=$d/remote
DBusActivatable=false
DESKTOP
export PATH="$d/bin:$PATH"
if [[ $2 == wofi ]]; then printf "launcher = wofi --show drun\n" >"$d/config-file"; else printf "launcher = fuzzel\n" >"$d/config-file"; fi
args=(--config "$d/config-file" --no-startup -c "$d/client")
if [[ $3 == ime ]]; then
    # Reproduce the user launching the first browser through Fuzzel, too.
    args=(--config "$d/config-file" --no-startup --ime "$(command -v fcitx5)")
fi
VIWM_LAUNCH_DIAGNOSTIC=1 "$1" "${args[@]}" >"$d/viwm.log" 2>&1 &
pid=$!
wait_for() {
    for ((i=0; i<600; ++i)); do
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
if [[ $3 == parallel ]]; then
    xdotool windowsize --sync "$host" 1920 1000
fi
w=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
h=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^HEIGHT=//p')
h=$((h-24))
log=$d/firefox.log
touch "$log"
# Use actual Firefox process, not a Wayland fixture, for both launches.
count_tops() { grep -Ec 'xdg_surface[@#][0-9]+\.get_toplevel\(' "$log" || :; }
launch() {
    local ex=$1
    before=$(count_tops)
    rm -f "$d/launcher.log" "$d/launcher.pid"
    xdotool key Super_L+Escape colon
    xdotool type "$ex"
    xdotool key Return
    wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$d/launcher.log"
    xdotool type --delay 20 'ViWm Firefox Fixture'
    sleep .3
    xdotool key Return
    new_top() { [[ $(count_tops) -gt $before ]]; }
    wait_for new_top
    sleep 2
}
latest_top() {
    sed -nE 's/.*get_toplevel\(new id (xdg_toplevel[@#][0-9]+)\).*/\1/p' "$log" | tail -n1
}
last_size() {
    # Last configure for the newest toplevel, ignoring later configures to
    # the older windows while they are deactivated.
    local id
    id=$(latest_top)
    [[ -n $id ]] || return 1
    grep -F "$id.configure(" "$log" | tail -n1
}
if [[ $3 == ime ]]; then launch new; fi
wait_for grep -Eq 'xdg_toplevel[@#][0-9]+\.configure\(' "$log"
wait_for grep -Eq 'wl_keyboard[@#][0-9]+\.enter\(' "$log"
full_size() { last_size | grep -Fq "configure($w, $h,"; }
# Verify actual client input after every tab launch, not just its configure.
# Unique local document titles prove that the latest focused browser can navigate.
verify_input() {
    local marker=$1 color=${2:-202020} id
    id=$(latest_top)
    cat >"$d/$marker.html" <<HTML
<!doctype html><title>Waiting for frames</title>
<style>html,body { background:#$color; overflow:hidden; } #edge { position:fixed; right:0; bottom:0; width:24px; height:24px; background:#f7e239; }</style>
<div id="edge"></div>
<canvas width="160" height="90"></canvas><video muted autoplay playsinline></video>
<script>
const canvas = document.querySelector("canvas");
const ctx = canvas.getContext("2d");
const video = document.querySelector("video");
video.srcObject = canvas.captureStream(30);
video.play().catch(error => { document.title = "Playback failed: " + error.name; });
let n = 0;
function frame() {
    ctx.fillStyle = n++ % 2 ? "red" : "blue";
    ctx.fillRect(0, 0, 160, 90);
    if (n >= 30 && video.currentTime > 0.2) {
        document.title = "$marker";
    } else {
        requestAnimationFrame(frame);
    }
}
requestAnimationFrame(frame);
</script>
HTML
    xdotool key ctrl+l
    xdotool type --delay 15 "file://$d/$marker.html"
    xdotool key Return
    wait_for grep -Fq "$id.set_title(\"$marker" "$log"
}
# The resize regression uses visible, uniquely colored local documents, and
# checks the *committed* XDG geometry of every old/new window as well as pixels
# near each shared edge. Use dimensions above Firefox's minimum width.
if [[ $3 == resize || $3 == parallel ]]; then
    geometry_matches() {
        local top=$1 width=$2 height=$3 surface
        surface=$(sed -nE "s/.*(xdg_surface[@#][0-9]+)\\.get_toplevel\\(new id $top\\).*/\\1/p" "$log" | tail -n1)
        [[ -n $surface ]] || return 1
        grep -F "$top.configure(" "$log" | tail -n1 | grep -Fq "configure($width, $height," || return 1
        grep -F "$surface.set_window_geometry(" "$log" | tail -n1 | grep -Fq ", $width, $height)"
    }
    helper="$4/toolbar-pixels.py"
    pixel() { python3 "$helper" "$host" pixel "$1" "$2" "$3"; }
    if [[ $3 == parallel ]]; then
        # Same-axis new windows normalize to three equal columns.
        # Then shrink to X121e's resolution and check clipping, not overlap.
        [[ $w == 1920 ]]
        first=$(latest_top)
        verify_input viwm-min-first 8a172d
        wait_for geometry_matches "$first" "$w" "$h"
        launch vsp
        second=$(latest_top)
        verify_input viwm-min-second 168040
        launch vsp
        third=$(latest_top)
        verify_input viwm-min-third 284bad
        latest_width() {
            grep -F "$1.configure(" "$log" | tail -n1 |
                sed -nE 's/.*configure\(([0-9]+), [0-9]+,.*/\1/p'
        }
        three_fit() {
            a=$(latest_width "$first")
            b=$(latest_width "$second")
            c=$(latest_width "$third")
            [[ -n $a && -n $b && -n $c ]] || return 1
            (( a == w/3-1 && b == (w-w/3)/2-1 && c == w-w/3-(w-w/3)/2 )) || return 1
            geometry_matches "$first" "$a" "$h" &&
                geometry_matches "$second" "$b" "$h" &&
                geometry_matches "$third" "$c" "$h"
        }
        wait_for three_fit
        # The right-bottom marker moves with each document's actual viewport.
        # A stale oversized browser buffer can pass a background pixel test
        # while its right edge remains cropped; require all three markers.
        wait_for pixel "$((a-8))" "$((24+h-8))" f7e239
        wait_for pixel "$((a+1+b-8))" "$((24+h-8))" f7e239
        wait_for pixel "$((w-8))" "$((24+h-8))" f7e239
        printf 'Three equal Firefox columns paint all document edges: %s %s %s.\\n' "$a" "$b" "$c"
        xdotool windowsize --sync "$host" 1366 768
        narrow_configured() {
            [[ $(latest_width "$first") == 454 && $(latest_width "$second") == 454 && $(latest_width "$third") == 456 ]]
        }
        wait_for narrow_configured
        wait_for pixel 410 718 8a172d
        wait_for pixel 865 718 168040
        wait_for pixel 1310 718 284bad
        printf 'At 1366px, below-minimum browser buffers remain within their assigned columns.\\n'
        xdotool windowsize --sync "$host" 1920 1000
        wait_for three_fit
        wait_for pixel "$((a-8))" "$((24+h-8))" f7e239
        wait_for pixel "$((a+1+b-8))" "$((24+h-8))" f7e239
        wait_for pixel "$((w-8))" "$((24+h-8))" f7e239
        exit 0
    fi
    # Keep the outer viewport 1280x800: all panes are at least 639px wide.
    left=$((w/2))
    right=$((w-left))
    upper=$((h/2))
    lower=$((h-upper))
    first=$(latest_top)
    verify_input viwm-resize-first 8a172d
    wait_for geometry_matches "$first" "$w" "$h"
    launch vsp
    second=$(latest_top)
    verify_input viwm-resize-second 168040
    wait_for geometry_matches "$first" "$((left-1))" "$h"
    wait_for geometry_matches "$second" "$right" "$h"
    wait_for pixel "$((left-45))" "$((24+h-50))" 8a172d
    wait_for pixel "$((left+45))" "$((24+h-50))" 168040
    launch sp
    third=$(latest_top)
    verify_input viwm-resize-third 284bad
    wait_for geometry_matches "$first" "$((left-1))" "$h"
    wait_for geometry_matches "$second" "$right" "$((upper-1))"
    wait_for geometry_matches "$third" "$right" "$lower"
    # Check both sides of the T-junction, after focusing each pane in turn,
    # without equalizing or requesting any compensating redraw.
    for direction in k h l j; do
        xdotool key "Super_L+$direction"
        wait_for pixel "$((left-45))" "$((24+upper-50))" 8a172d
        wait_for pixel "$((left+45))" "$((24+upper-50))" 168040
        wait_for pixel "$((left+45))" "$((24+h-50))" 284bad
    done
    # The next split is narrower than Firefox's advertised minimum. It
    # cannot always resize to the tile but must never cover its neighbour.
    xdotool mousemove --window "$host" "$((left+right/2))" "$((24+h-70))"
    sleep .2
    launch vsp
    verify_input viwm-resize-fourth a46b12
    middle=$((left+right/2))
    wait_for pixel "$((middle-45))" "$((24+h-50))" 284bad
    wait_for pixel "$((middle+45))" "$((24+h-50))" a46b12
    xdotool mousemove --window "$host" "$((middle-80))" "$((24+h-75))"
    sleep .2
    wait_for pixel "$((middle+45))" "$((24+h-50))" a46b12
    printf 'A minimum-size Firefox buffer cannot paint over its adjacent tile.\n'
    if [[ -n ${VIWM_LAYOUT_DIAGNOSTIC:-} ]]; then
        grep -Fq 'viwm-layout: configure' "$d/viwm.log"
        grep -Fq 'viwm-layout: commit' "$d/viwm.log"
    fi
    printf 'Three Firefox tiles committed their assigned geometries and preserved adjacent content after initial split and focus changes.\n'
    exit 0
fi
verify_input viwm-initial
launch sp
printf 'After sp, latest configure: %s\n' "$(last_size)"
launch tab
printf 'After tab, latest configure: %s\n' "$(last_size)"
wait_for full_size
verify_input viwm-tab-first
launch tab
wait_for full_size
verify_input viwm-tab-second
launch tab
wait_for full_size
verify_input viwm-tab-third
printf 'Three consecutive Firefox remote :tab launches received the entire output and handled client input.\n'
INNER