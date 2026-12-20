/* A protocol lifecycle fixture: no credentials or authentication. */
#include <stdbool.h>
#include <stdio.h>
#include <stdint.h>
#include <string.h>
#include <wayland-client.h>
#include "ext-session-lock-v1-client-protocol.h"

static struct ext_session_lock_manager_v1 *manager;
static bool locked, denied;

static void global(void *data, struct wl_registry *registry, uint32_t id,
                   const char *interface, uint32_t version) {
    (void)data;
    (void)version;
    if (strcmp(interface, ext_session_lock_manager_v1_interface.name) == 0)
        manager = wl_registry_bind(registry, id, &ext_session_lock_manager_v1_interface, 1);
}

static void global_remove(void *data, struct wl_registry *registry, uint32_t id) {
    (void)data;
    (void)registry;
    (void)id;
}

static void on_locked(void *data, struct ext_session_lock_v1 *lock) {
    (void)data;
    (void)lock;
    locked = true;
}

static void on_finished(void *data, struct ext_session_lock_v1 *lock) {
    (void)data;
    (void)lock;
    denied = true;
}

int main(void) {
    static const struct wl_registry_listener registry_listener = {
        .global = global, .global_remove = global_remove,
    };
    static const struct ext_session_lock_v1_listener lock_listener = {
        .locked = on_locked, .finished = on_finished,
    };

    struct wl_display *display = wl_display_connect(NULL);
    if (!display)
        return 1;
    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &registry_listener, NULL);
    if (wl_display_roundtrip(display) < 0 || !manager)
        return 2;
    struct ext_session_lock_v1 *lock = ext_session_lock_manager_v1_lock(manager);
    ext_session_lock_v1_add_listener(lock, &lock_listener, NULL);

    while (!locked && !denied)
        if (wl_display_dispatch(display) < 0)
            return 3;
    if (denied)
        return 4;
    puts("locked");
    fflush(stdout);
    if (getchar() != 'u')
        return 5;
    ext_session_lock_v1_unlock_and_destroy(lock);
    if (wl_display_roundtrip(display) < 0)
        return 6;
    puts("unlocked");
    wl_display_disconnect(display);
    return 0;
}
