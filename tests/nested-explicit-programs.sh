#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
xvfb-run -a -s '-screen 0 1280x800x24 -nolisten tcp -noreset' bash -s -- "$binary" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LC_ALL=C LIBGL_ALWAYS_SOFTWARE=1
d=$(mktemp -d)
export XDG_RUNTIME_DIR="$d/runtime" XDG_CONFIG_HOME="$d/config"
mkdir -m 700 "$XDG_RUNTIME_DIR"
mkdir -p "$XDG_CONFIG_HOME/viwm" "$d/bin"
export PATH="$d/bin:$PATH"
pid=
cleanup() {
    local result=$?
    if [[ -n $pid ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; fi
    for f in "$XDG_RUNTIME_DIR/"*.pid; do
        [[ ! -s $f ]] || kill "$(cat "$f")" 2>/dev/null || :
    done
    if (( result != 0 )); then tail -n 80 "$XDG_RUNTIME_DIR/"*.log >&2 || :; fi
    rm -rf -- "$d"
}
trap cleanup EXIT
for executable in foot fuzzel wofi; do
    cat >"$d/bin/$executable" <<'UNEXPECTED'
#!/bin/sh
printf '%s\n' "$0" >>"$XDG_RUNTIME_DIR/unexpected"
UNEXPECTED
    chmod +x "$d/bin/$executable"
done
cat >"$d/client" <<'CLIENT'
#!/bin/sh
echo "$$" >"$XDG_RUNTIME_DIR/startup.pid"
echo startup >>"$XDG_RUNTIME_DIR/startup.calls"
exec stdbuf -oL wev >"$XDG_RUNTIME_DIR/client.log" 2>&1
CLIENT
cat >"$d/terminal" <<'TERMINAL'
#!/bin/sh
printf '%s\n' "$*" >>"$XDG_RUNTIME_DIR/terminal.calls"
echo "$$" >"$XDG_RUNTIME_DIR/terminal-$$.pid"
exec stdbuf -oL wev >"$XDG_RUNTIME_DIR/terminal-$$.log" 2>&1
TERMINAL
chmod +x "$d/client" "$d/terminal"
wait_for() {
    for ((attempt=0; attempt<120; ++attempt)); do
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
exited() { ! kill -0 "$pid" 2>/dev/null; }
start() {
    rm -f "$XDG_RUNTIME_DIR/startup.calls" "$XDG_RUNTIME_DIR/client.log" "$XDG_RUNTIME_DIR/terminal.calls"
    "$1" --no-startup -c "$d/client" >"$XDG_RUNTIME_DIR/wm.log" 2>&1 &
    pid=$!
    wait_for host_ready
    xdotool windowfocus --sync "$host"
    wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$XDG_RUNTIME_DIR/client.log"
}
stop() {
    xdotool key Super_L+Shift_L+e
    wait_for exited
    wait "$pid"
    pid=
}
ex() {
    xdotool key Super_L+Shift_L+semicolon
    xdotool type "$1"
    xdotool key Return
}
terminal_count() {
    [[ -f "$XDG_RUNTIME_DIR/terminal.calls" ]] &&
        [[ $(wc -l <"$XDG_RUNTIME_DIR/terminal.calls") == "$1" ]]
}
terminal_focused() {
    local file
    file=$(ls -t "$XDG_RUNTIME_DIR/terminal-"*.log 2>/dev/null | head -n1) || return 1
    [[ -n $file ]] && grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$file"
}
# Old launcher setting is ignored rather than silently selecting a binary.
printf 'launcher = wofi\n' >"$XDG_CONFIG_HOME/viwm/config"
start "$1"
xdotool key Super_L+Return Alt_L+space Super_L+x Super_L+v Super_L+t
for cmd in new sp vsp tab ws ls; do ex "$cmd"; done
xdotool key Escape a
wait_for grep -Fq "utf8: 'a'" "$XDG_RUNTIME_DIR/client.log"
[[ $(wc -l <"$XDG_RUNTIME_DIR/startup.calls") == 1 ]]
[[ ! -e "$XDG_RUNTIME_DIR/unexpected" && ! -e "$XDG_RUNTIME_DIR/terminal.calls" ]]
wait_for grep -Fq 'Ignoring obsolete launcher config' "$XDG_RUNTIME_DIR/wm.log"
stop
printf 'terminal = %s "one argument"\n' "$d/terminal" >"$XDG_CONFIG_HOME/viwm/config"
start "$1"
xdotool key Super_L+Return
wait_for terminal_count 1
wait_for terminal_focused
xdotool key Super_L+Return
wait_for terminal_count 2
[[ $(wc -l <"$XDG_RUNTIME_DIR/startup.calls") == 1 ]]
[[ $(sort -u "$XDG_RUNTIME_DIR/terminal.calls") == 'one argument' ]]
stop
printf 'launch_terminal = Alt+Enter\n' >>"$XDG_CONFIG_HOME/viwm/config"
start "$1"
xdotool key Super_L+Return
sleep .2
[[ ! -e "$XDG_RUNTIME_DIR/terminal.calls" ]]
xdotool key Alt_L+Return
wait_for terminal_count 1
[[ $(wc -l <"$XDG_RUNTIME_DIR/startup.calls") == 1 && ! -e "$XDG_RUNTIME_DIR/unexpected" ]]
stop
printf 'No implicit programs; optional terminal command, exact arguments, repeated launches and configurable binding verified.\n'
INNER
