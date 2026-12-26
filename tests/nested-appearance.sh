#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
# Multiple compositor processes reconnect to this server. Prevent an X server
# reset between those connections from racing the next compositor's startup.
xvfb-run -a -s '-screen 0 1280x800x24 -nolisten tcp -noreset' bash -s -- "$binary" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export XDG_RUNTIME_DIR XDG_CONFIG_HOME LIBGL_ALWAYS_SOFTWARE=1
XDG_RUNTIME_DIR=$(mktemp -d)
XDG_CONFIG_HOME="$XDG_RUNTIME_DIR/config"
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
mkdir -p "$XDG_CONFIG_HOME/viwm"
config="$XDG_CONFIG_HOME/viwm/config"
cat >"$XDG_CONFIG_HOME/viwm/init" <<'INIT'
#!/bin/sh
printf '%s|%s|%s|%s|%s\n' "$WAYLAND_DISPLAY" "$XDG_SESSION_TYPE" "$XDG_CURRENT_DESKTOP" "${DISPLAY-unset}" "${WAYLAND_SOCKET-unset}" >>"$XDG_RUNTIME_DIR/init.log"
INIT
chmod +x "$XDG_CONFIG_HOME/viwm/init"
printf 'toolbar_height=0\n' > "$config"
if timeout 5 "$1" -c false >"$XDG_RUNTIME_DIR/bad.log" 2>&1; then
    echo 'Invalid default appearance unexpectedly started.' >&2
    exit 1
fi
grep -Fq 'Could not load viwm appearance' "$XDG_RUNTIME_DIR/bad.log"
if timeout 5 "$1" --config "$XDG_RUNTIME_DIR/missing" -c false >"$XDG_RUNTIME_DIR/missing.log" 2>&1; then
    echo 'Missing explicit appearance unexpectedly started.' >&2
    exit 1
fi
grep -Fq 'Could not load viwm appearance' "$XDG_RUNTIME_DIR/missing.log"
[[ ! -e $XDG_RUNTIME_DIR/init.log ]]
cat >"$config" <<'CONFIG'
  # font_size=99
font_size=12# comment next to scalar
toolbar_height=32 # pixels
insert_background=#112233 # hash color
normal_background=#445566
command_background=#663344# another comment
insert_foreground=#DDCCAA # text
normal_foreground=#AABBCC
command_foreground=#F0C080
font=builtin # use embedded font
CONFIG
cat >"$XDG_RUNTIME_DIR/client" <<'CLIENT'
#!/bin/sh
echo "$$" > "$XDG_RUNTIME_DIR/client.pid"
printf "%s\n" "$WAYLAND_DISPLAY" > "$XDG_RUNTIME_DIR/client.socket"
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
wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$XDG_RUNTIME_DIR/client.log"
xdotool mousemove --window "$host" 400 100
width=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^WIDTH=//p')
pixel() { python3 tests/toolbar-pixels.py "$host" pixel "$@"; }
wait_for pixel 0 31 112233
wait_for python3 tests/toolbar-pixels.py "$host" foreground 32 112233 DDCCAA
wait_for pixel 0 32 '!112233'
wait_for test -s "$XDG_RUNTIME_DIR/init.log"
wait_for grep -Fq 'Session startup script started:' "$XDG_RUNTIME_DIR/viwm.log"
wait_for grep -Fq 'Session startup script exited: exit status: 0' "$XDG_RUNTIME_DIR/viwm.log"
grep -Fq "$XDG_CONFIG_HOME/viwm/init" "$XDG_RUNTIME_DIR/viwm.log"
[[ $(cat "$XDG_RUNTIME_DIR/init.log") == "$(cat "$XDG_RUNTIME_DIR/client.socket")|wayland|viwm|unset|unset" ]]
wait_for python3 tests/toolbar-pixels.py "$host" clock "$width" 12 32 DDCCAA
xdotool key Super_L+Shift_L+semicolon
wait_for pixel 0 31 663344
wait_for python3 tests/toolbar-pixels.py "$host" foreground 32 663344 F0C080
xdotool key Escape
wait_for pixel 0 31 112233
wait_for python3 tests/toolbar-pixels.py "$host" foreground 32 112233 DDCCAA
xdotool key Super_L+Escape
wait_for pixel 0 31 445566
wait_for python3 tests/toolbar-pixels.py "$host" foreground 32 445566 AABBCC
xdotool key colon
wait_for pixel 0 31 663344
wait_for python3 tests/toolbar-pixels.py "$host" foreground 32 663344 F0C080
xdotool key BackSpace
wait_for pixel 0 31 445566
wait_for python3 tests/toolbar-pixels.py "$host" foreground 32 445566 AABBCC
xdotool key i
wait_for pixel 0 31 112233
wait_for python3 tests/toolbar-pixels.py "$host" foreground 32 112233 DDCCAA
# Modifying the file during a running session must have no effect, including
# after a real mode change forces the full toolbar to repaint.
printf 'font_size=8\ntoolbar_height=24\ninsert_background=#669900\nnormal_background=#aa4400\n' > "$config"
xdotool key Super_L+Escape
wait_for pixel 0 31 445566
wait_for python3 tests/toolbar-pixels.py "$host" foreground 32 445566 AABBCC
xdotool key i b
wait_for pixel 0 31 112233
wait_for python3 tests/toolbar-pixels.py "$host" foreground 32 112233 DDCCAA
wait_for grep -Fq "utf8: 'b'" "$XDG_RUNTIME_DIR/client.log"
wait_for python3 tests/toolbar-pixels.py "$host" clock "$width" 12 32 DDCCAA
# Explicit reload changes the bar and reconfigures the existing tile without
# restarting the compositor or init. A saved file alone did not do either.
host_height=$(xdotool getwindowgeometry --shell "$host" | sed -n 's/^HEIGHT=//p')
tile_height() {
    [[ $(sed -nE 's/.*xdg_toplevel[^]]*\] configure: width: [0-9]+; height: ([0-9]+)$/\1/p' "$XDG_RUNTIME_DIR/client.log" | tail -n1) == "$1" ]]
}
wait_for tile_height "$((host_height - 32))"
xdotool key Super_L+Shift_L+c
wait_for grep -Fq 'Configuration reloaded.' "$XDG_RUNTIME_DIR/viwm.log"
wait_for pixel 0 23 669900
wait_for pixel 0 24 '!669900'
wait_for tile_height "$((host_height - 24))"
# :reload also replaces the binding table; use a new key to reload again.
cat >"$config" <<'RELOAD'
font_size=12
toolbar_height=32
insert_background=#225588
reload_config=Alt+c
RELOAD
xdotool key Super_L+Shift_L+semicolon
xdotool type reload
xdotool key Return
wait_for pixel 0 31 225588
wait_for tile_height "$((host_height - 32))"
# Invalid config, conflicting bindings, or startup-only device changes
# must leave the previous appearance and reload shortcut usable.
printf 'toolbar_height=0\n' >"$config"
xdotool key Alt_L+c
wait_for grep -Fq 'Configuration reload failed:' "$XDG_RUNTIME_DIR/viwm.log"
wait_for pixel 0 31 225588
wait_for tile_height "$((host_height - 32))"
xdotool key Escape
printf 'reload_config=Super+h\n' >"$config"
xdotool key Alt_L+c
wait_for grep -Fq 'conflicting key bindings' "$XDG_RUNTIME_DIR/viwm.log"
wait_for pixel 0 31 225588
xdotool key Escape
printf 'multi_monitor=true\n' >"$config"
xdotool key Alt_L+c
wait_for grep -Fq 'Output configuration requires a restart' "$XDG_RUNTIME_DIR/viwm.log"
wait_for pixel 0 31 225588
xdotool key Escape
printf 'tap_to_click=false\n' >"$config"
xdotool key Alt_L+c
wait_for grep -Fq 'Input configuration requires a restart' "$XDG_RUNTIME_DIR/viwm.log"
wait_for pixel 0 31 225588
xdotool key Escape
printf 'font=/nonexistent/viwm-test.ttf\n' >"$config"
xdotool key Alt_L+c
wait_for grep -Fq 'Could not load toolbar font' "$XDG_RUNTIME_DIR/viwm.log"
wait_for pixel 0 31 225588
xdotool key Escape
printf 'font_size=8\ntoolbar_height=24\ninsert_background=#669900\nnormal_background=#aa4400\n' > "$config"
xdotool key Alt_L+c
wait_for pixel 0 23 669900
wait_for tile_height "$((host_height - 24))"
xdotool key z
wait_for grep -Fq "utf8: 'z'" "$XDG_RUNTIME_DIR/client.log"
[[ $(wc -l <"$XDG_RUNTIME_DIR/init.log") -eq 1 ]]
xdotool key Super_L+Shift_L+e
wait "$pid"
pid=
[[ $(wc -l <"$XDG_RUNTIME_DIR/init.log") -eq 1 ]]
cp "$config" "$XDG_RUNTIME_DIR/explicit"
printf 'invalid=1\n' > "$config"
"$1" --no-startup --config "$XDG_RUNTIME_DIR/explicit" -c "$XDG_RUNTIME_DIR/client" >"$XDG_RUNTIME_DIR/explicit.log" 2>&1 &
pid=$!
wait_for host_ready
xdotool windowfocus --sync "$host"
wait_for pixel 0 23 669900
wait_for pixel 0 24 '!669900'
wait_for grep -Fq 'Session startup script disabled.' "$XDG_RUNTIME_DIR/explicit.log"
xdotool key Super_L+Shift_L+e
wait "$pid"
pid=
# Actual outline font, first by direct file, then by Fontconfig family.
font_file="$XDG_RUNTIME_DIR/DejaVu Sans Mono.ttf"
cp /usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf "$font_file"
printf 'font=%s\nfont_size=16\ntoolbar_height=28\n' "$font_file" > "$XDG_RUNTIME_DIR/explicit"
for selector in file family; do
    if [[ $selector == family ]]; then
        printf 'font=DejaVu Sans Mono\nfont_size=16\ntoolbar_height=28\n' > "$XDG_RUNTIME_DIR/explicit"
    fi
    rm -f "$XDG_RUNTIME_DIR/client.log"
    "$1" --no-startup --config "$XDG_RUNTIME_DIR/explicit" -c "$XDG_RUNTIME_DIR/client" >"$XDG_RUNTIME_DIR/$selector.log" 2>&1 &
    pid=$!
    wait_for host_ready
    xdotool windowfocus --sync "$host"
    wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$XDG_RUNTIME_DIR/client.log"
    xdotool mousemove --window "$host" 400 100
    wait_for pixel 0 27 202B43
    wait_for python3 tests/toolbar-pixels.py "$host" antialiased 28 202B43
    if [[ $selector == file ]]; then
        # Typeface data must not be opened again after launch.
        rm "$font_file"
        xdotool key Super_L+Escape
        wait_for pixel 0 27 314533
        wait_for python3 tests/toolbar-pixels.py "$host" antialiased 28 314533
        xdotool key colon
        wait_for pixel 0 27 4A3753
        wait_for python3 tests/toolbar-pixels.py "$host" antialiased 28 4A3753
        xdotool key Escape
        wait_for pixel 0 27 314533
    else
        printf 'font=builtin\nfont_size=12\ntoolbar_height=32\ninsert_background=#223344\n' >"$XDG_RUNTIME_DIR/explicit"
        xdotool key Super_L+Shift_L+c
        wait_for pixel 0 31 223344
        printf 'font=DejaVu Sans Mono\nfont_size=16\ntoolbar_height=28\n' >"$XDG_RUNTIME_DIR/explicit"
        xdotool key Super_L+Shift_L+c
        wait_for pixel 0 27 202B43
        wait_for python3 tests/toolbar-pixels.py "$host" antialiased 28 202B43
    fi
    xdotool key Super_L+Shift_L+e
    wait "$pid"
    pid=
done
printf 'font=%s\n' "$font_file" > "$XDG_RUNTIME_DIR/explicit"
if timeout 5 "$1" --config "$XDG_RUNTIME_DIR/explicit" -c false >"$XDG_RUNTIME_DIR/font-error.log" 2>&1; then
    echo 'Missing explicit font unexpectedly started.' >&2
    exit 1
fi
grep -Fq 'Could not load toolbar font' "$XDG_RUNTIME_DIR/font-error.log"
[[ $(wc -l <"$XDG_RUNTIME_DIR/init.log") -eq 1 ]]
printf 'Startup appearance, per-mode foregrounds, optional font and one-shot default init passed; file changes remained inactive until explicit reload; rejected reloads retained the old configuration.\n'
INNER
