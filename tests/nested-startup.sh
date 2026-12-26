#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "${1:-target/debug/viwm}")
xvfb-run -a -s '-screen 0 1280x800x24 -nolisten tcp -noreset' bash -s -- "$binary" <<'INNER'
set -euo pipefail
unset WAYLAND_DISPLAY WAYLAND_SOCKET
export LC_ALL=C LIBGL_ALWAYS_SOFTWARE=1
d=$(mktemp -d)
export XDG_RUNTIME_DIR="$d/runtime"
export XDG_CONFIG_HOME="$d/config"
mkdir -m 700 "$XDG_RUNTIME_DIR"
mkdir -p "$XDG_CONFIG_HOME/viwm" "$d/bin"
export PATH="$d/bin:$PATH"
pid=
cleanup() {
    local result=$?
    if [[ -n $pid ]]; then kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :; fi
    if (( result != 0 )); then tail -n 80 "$XDG_RUNTIME_DIR/"*.log >&2 || :; fi
    rm -rf -- "$d"
}
trap cleanup EXIT
cat >"$d/bin/foot" <<'FOOT'
#!/bin/sh
echo implicit >>"$XDG_RUNTIME_DIR/unexpected-foot"
FOOT
cat >"$d/client" <<'CLIENT'
#!/bin/sh
printf '%s\n' "$WAYLAND_DISPLAY" >>"$XDG_RUNTIME_DIR/explicit-client"
exec stdbuf -oL wev >"$XDG_RUNTIME_DIR/client.log" 2>&1
CLIENT
cat >"$XDG_CONFIG_HOME/viwm/init" <<'INIT'
#!/bin/sh
printf '%s\n' "$WAYLAND_DISPLAY" >>"$XDG_RUNTIME_DIR/explicit-init"
exec stdbuf -oL wev >"$XDG_RUNTIME_DIR/init.log" 2>&1
INIT
chmod +x "$d/bin/foot" "$d/client" "$XDG_CONFIG_HOME/viwm/init"
wait_for() {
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
exited() { ! kill -0 "$pid" 2>/dev/null; }
configured() { grep -Eq 'xdg_surface[^]]*\][[:space:]]+configure:' "$1" 2>/dev/null; }
run_case() {
    local name=$1
    shift
    rm -f "$XDG_RUNTIME_DIR/explicit-client" "$XDG_RUNTIME_DIR/explicit-init" "$XDG_RUNTIME_DIR/unexpected-foot" "$XDG_RUNTIME_DIR/client.log" "$XDG_RUNTIME_DIR/init.log"
    "$1" "${@:2}" >"$XDG_RUNTIME_DIR/$name.log" 2>&1 &
    pid=$!
    wait_for host_ready
    xdotool windowfocus --sync "$host"
    case $name in
        bare|empty)
            sleep .3
            [[ ! -e "$XDG_RUNTIME_DIR/explicit-client" && ! -e "$XDG_RUNTIME_DIR/explicit-init" ]]
            ;;
        init)
            wait_for configured "$XDG_RUNTIME_DIR/init.log"
            [[ $(wc -l <"$XDG_RUNTIME_DIR/explicit-init") == 1 && ! -e "$XDG_RUNTIME_DIR/explicit-client" ]]
            ;;
        client)
            wait_for configured "$XDG_RUNTIME_DIR/client.log"
            [[ $(wc -l <"$XDG_RUNTIME_DIR/explicit-client") == 1 && ! -e "$XDG_RUNTIME_DIR/explicit-init" ]]
            # A protocol-invalid client must not terminate the compositor.
            python3 - "$XDG_RUNTIME_DIR" "$(cat "$XDG_RUNTIME_DIR/explicit-client")" <<'PYCLIENT'
import os, socket, struct, sys
with socket.socket(socket.AF_UNIX) as connection:
    connection.settimeout(5)
    connection.connect(os.path.join(sys.argv[1], sys.argv[2]))
    # wl_display object 1, undefined request opcode, 8-byte message.
    connection.sendall(struct.pack("=II", 1, (8 << 16) | 0xffff))
    try:
        connection.recv(4096)
    except ConnectionResetError:
        pass
PYCLIENT
            kill -0 "$pid"
            WAYLAND_DISPLAY="$(cat "$XDG_RUNTIME_DIR/explicit-client")" wayland-info >/dev/null
            wait_for grep -Eq 'wl_keyboard[^]]*\][[:space:]]+enter:' "$XDG_RUNTIME_DIR/client.log"
            xdotool key a
            wait_for grep -Fq "utf8: 'a'" "$XDG_RUNTIME_DIR/client.log"
            ;;
        both)
            wait_for configured "$XDG_RUNTIME_DIR/client.log"
            wait_for configured "$XDG_RUNTIME_DIR/init.log"
            [[ $(wc -l <"$XDG_RUNTIME_DIR/explicit-client") == 1 && $(wc -l <"$XDG_RUNTIME_DIR/explicit-init") == 1 ]]
            [[ $(cat "$XDG_RUNTIME_DIR/explicit-client") == "$(cat "$XDG_RUNTIME_DIR/explicit-init")" ]]
            ;;
    esac
    [[ ! -e "$XDG_RUNTIME_DIR/unexpected-foot" ]]
    xdotool key Super_L+Shift_L+e
    wait_for exited
    wait "$pid"
    pid=
    [[ ! -e "$XDG_RUNTIME_DIR/unexpected-foot" ]]
}
# Invalid runtime directory is a typed startup failure, not a panic.
if env -u XDG_RUNTIME_DIR "$1" --no-startup >"$XDG_RUNTIME_DIR/missing-runtime.log" 2>&1; then
    echo "Started without XDG_RUNTIME_DIR" >&2
    exit 1
fi
grep -Fq 'Could not create Wayland listening socket' "$XDG_RUNTIME_DIR/missing-runtime.log"
grep -Fq 'XDG_RUNTIME_DIR' "$XDG_RUNTIME_DIR/missing-runtime.log"
! grep -Fq 'panicked at' "$XDG_RUNTIME_DIR/missing-runtime.log"
if [[ ${VIWM_TEST_RENDER_FAULTS:-0} == 1 ]]; then
    # The feature-enabled nested CI binary injects a render failure through the
    # normal callback error path; the process must report the cause and exit 1.
    if timeout 10 env VIWM_TEST_NESTED_RENDER_FAILURE=1 "$1" --no-startup >"$XDG_RUNTIME_DIR/render-failure.log" 2>&1; then
        echo "Injected render failure unexpectedly succeeded" >&2
        exit 1
    else
        [[ $? == 1 ]]
    fi
    grep -Fq 'Could not bind nested framebuffer' "$XDG_RUNTIME_DIR/render-failure.log"
    grep -Fq 'injected nested render failure' "$XDG_RUNTIME_DIR/render-failure.log"
    ! grep -Fq 'panicked at' "$XDG_RUNTIME_DIR/render-failure.log"
fi
# An explicit missing startup client reports its actual spawn failure.
if timeout 10 "$1" --no-startup -c "$d/missing-client" >"$XDG_RUNTIME_DIR/missing-client.log" 2>&1; then
    echo "Missing initial client unexpectedly succeeded" >&2
    exit 1
else
    [[ $? == 1 ]]
fi
grep -Fq 'Could not start initial client' "$XDG_RUNTIME_DIR/missing-client.log"
grep -Fq 'No such file or directory' "$XDG_RUNTIME_DIR/missing-client.log"
! grep -Fq 'panicked at' "$XDG_RUNTIME_DIR/missing-client.log"
mv "$XDG_CONFIG_HOME/viwm/init" "$XDG_CONFIG_HOME/viwm/init.saved"
run_case bare "$1"
mv "$XDG_CONFIG_HOME/viwm/init.saved" "$XDG_CONFIG_HOME/viwm/init"
run_case empty "$1" --no-startup
run_case init "$1"
run_case client "$1" --no-startup -c "$d/client"
run_case both "$1" -c "$d/client"
printf 'Empty desktop, explicit init, explicit -c, and both launch paths verified without implicit foot.\n'
INNER
