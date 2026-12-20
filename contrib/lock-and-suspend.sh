#!/bin/sh
# Manual experiment only; do not use as a before-sleep hook.
if [ "$#" -ne 0 ]; then
    printf '%s\n' 'Usage: sh lock-and-suspend.sh' >&2
    exit 2
fi
if [ -z "${WAYLAND_DISPLAY:-}" ] || [ -n "${WAYLAND_SOCKET:-}" ]; then
    printf '%s\n' 'Run from the viwm test session with its Wayland display.' >&2
    exit 2
fi
uid=$(id -u) || exit 1
if [ "$uid" = 0 ]; then
    printf '%s\n' 'Run as the session user, not root.' >&2
    exit 2
fi
if ! command -v loginctl >/dev/null; then
    printf '%s\n' 'loginctl is required; suspend was not requested.' >&2
    exit 1
fi

# With ext-session-lock, swaylock daemonizes after compositor acknowledgment.
# In particular, a refused or missing locker must not reach loginctl.
swaylock --config /dev/null --color 224466 --daemonize || {
    status=$?
    printf '%s\n' 'swaylock did not confirm the lock; suspend was not requested.' >&2
    exit "$status"
}
exec loginctl suspend
