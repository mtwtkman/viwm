#!/usr/bin/env bash
set -euo pipefail

binary=$(realpath "${1:-target/debug/viwm}")
if [[ ! -x $binary ]]; then
    printf 'Build viwm first or pass its executable path.\n' >&2
    exit 1
fi
for tool in Xvfb xvfb-run xauth xdotool wev; do
    if ! command -v "$tool" >/dev/null; then
        printf 'Missing test dependency: %s\n' "$tool" >&2
        exit 1
    fi
done

# Never inject input into the user's existing display.
xvfb-run -a -s '-screen 0 1024x768x24 -nolisten tcp' bash -s -- "$binary" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
unset XKB_DEFAULT_RULES XKB_DEFAULT_MODEL XKB_DEFAULT_LAYOUT XKB_DEFAULT_VARIANT XKB_DEFAULT_OPTIONS
export LIBGL_ALWAYS_SOFTWARE=1
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
test_dir=$XDG_RUNTIME_DIR
viwm_pid=
cleanup() {
    local result=$?
    if [[ -n $viwm_pid ]]; then
        kill "$viwm_pid" 2>/dev/null || :
        wait "$viwm_pid" 2>/dev/null || :
    fi
    if [[ -s $test_dir/wev.pid ]]; then
        kill "$(cat "$test_dir/wev.pid")" 2>/dev/null || :
    fi
    if (( result != 0 )); then
        tail -n 80 "$test_dir/viwm.log" "$test_dir/wev.log" >&2 || :
    fi
    rm -rf -- "$test_dir"
}
trap cleanup EXIT

cat >"$test_dir/client" <<'CLIENT'
#!/usr/bin/env bash
echo "$$" >"$XDG_RUNTIME_DIR/wev.pid"
exec stdbuf -oL wev >"$XDG_RUNTIME_DIR/wev.log" 2>&1
CLIENT
chmod +x "$test_dir/client"
"$1" -c "$test_dir/client" >"$test_dir/viwm.log" 2>&1 &
viwm_pid=$!

wait_for() {
    local attempt
    for ((attempt = 0; attempt < 100; ++attempt)); do
        if "$@"; then return 0; fi
        if ! kill -0 "$viwm_pid" 2>/dev/null; then break; fi
        sleep .1
    done
    printf 'Timed out waiting for: %s\n' "$*" >&2
    return 1
}
window_ready() {
    local ids
    ids=$(xdotool search --onlyvisible --pid "$viwm_pid" 2>/dev/null) || return 1
    window=${ids%%$'\n'*}
    [[ -n $window ]]
}
seen() {
    grep -Eq "$1" "$test_dir/wev.log" 2>/dev/null
}
pointer_entered() {
    xdotool mousemove --window "$window" 80 80 &&
        xdotool mousemove --window "$window" 110 110 &&
        seen 'wl_pointer[^]]*\][[:space:]]+enter:'
}

wait_for window_ready
wait_for seen 'xdg_surface[^]]*\][[:space:]]+configure:'
xdotool windowfocus "$window"
wait_for pointer_entered

xdotool mousemove --window "$window" 150 130
xdotool click 1
xdotool click 4
xdotool key a
wait_for seen 'wl_pointer[^]]*\][[:space:]]+motion:'
wait_for seen 'wl_pointer[^]]*\][[:space:]]+button:.*button: 272 .*state: 1'
wait_for seen 'wl_pointer[^]]*\][[:space:]]+axis:'
wait_for seen 'wl_keyboard[^]]*\][[:space:]]+key:.*state: 1'
wait_for seen "utf8: 'a'"
printf 'Nested Wayland client received pointer motion, click, scroll and the A key.\n'
INNER
