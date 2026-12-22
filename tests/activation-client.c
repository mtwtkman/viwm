/* Exercise ordinary xdg-activation using a real keyboard event. */
#define _GNU_SOURCE
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include "xdg-shell-client-protocol.h"
#include "xdg-activation-v1-client-protocol.h"

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct xdg_wm_base *shell;
static struct xdg_activation_v1 *activation;
static struct wl_seat *seat;
static struct wl_keyboard *keyboard;
static struct wl_surface *windows[2], *focused;
static bool configured;
static char *used_token;

static void global(void *unused, struct wl_registry *registry, uint32_t name,
                   const char *interface, uint32_t version) {
    (void)unused; (void)version;
    if (!strcmp(interface, "wl_compositor"))
        compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 1);
    else if (!strcmp(interface, "wl_shm"))
        shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
    else if (!strcmp(interface, "xdg_wm_base"))
        shell = wl_registry_bind(registry, name, &xdg_wm_base_interface, 1);
    else if (!strcmp(interface, "xdg_activation_v1"))
        activation = wl_registry_bind(registry, name, &xdg_activation_v1_interface, 1);
    else if (!strcmp(interface, "wl_seat"))
        seat = wl_registry_bind(registry, name, &wl_seat_interface, 1);
}

static void removed(void *unused, struct wl_registry *registry, uint32_t name) {
    (void)unused; (void)registry; (void)name;
}
static void ping(void *unused, struct xdg_wm_base *base, uint32_t serial) {
    (void)unused; xdg_wm_base_pong(base, serial);
}
static void configure(void *unused, struct xdg_surface *surface, uint32_t serial) {
    (void)unused; xdg_surface_ack_configure(surface, serial); configured = true;
}
static void size_changed(void *unused, struct xdg_toplevel *top, int32_t w,
                         int32_t h, struct wl_array *states) {
    (void)unused; (void)top; (void)states; (void)w; (void)h;
}
static void closed(void *unused, struct xdg_toplevel *top) {
    (void)unused; (void)top;
}
static void done(void *valid, struct xdg_activation_token_v1 *token, const char *value) {
    xdg_activation_v1_activate(activation, value, windows[0]);
    if (valid) {
        free(used_token);
        used_token = strdup(value);
    }
    xdg_activation_token_v1_destroy(token);
    puts(valid ? "valid-request" : "ungranted-request");
    fflush(stdout);
}
static void request(uint32_t serial) {
    static const struct xdg_activation_token_v1_listener listener = { .done = done };
    struct xdg_activation_token_v1 *token = xdg_activation_v1_get_activation_token(activation);
    xdg_activation_token_v1_add_listener(token, &listener, serial ? seat : NULL);
    xdg_activation_token_v1_set_surface(token, focused);
    if (serial)
        xdg_activation_token_v1_set_serial(token, serial, seat);
    xdg_activation_token_v1_commit(token);
}
static void keymap(void *data, struct wl_keyboard *kb, uint32_t fmt, int32_t fd, uint32_t size) {
    (void)data; (void)kb; (void)fmt; (void)size; close(fd);
}
static void enter(void *data, struct wl_keyboard *kb, uint32_t serial,
                  struct wl_surface *surface, struct wl_array *keys) {
    (void)data; (void)kb; (void)serial; (void)keys;
    focused = surface;
    printf("focus %d\n", surface == windows[0] ? 0 : 1);
    fflush(stdout);
}
static void leave(void *data, struct wl_keyboard *kb, uint32_t serial,
                  struct wl_surface *surface) {
    (void)data; (void)kb; (void)serial; (void)surface; focused = NULL;
}
static void key(void *data, struct wl_keyboard *kb, uint32_t serial,
                uint32_t time, uint32_t code, uint32_t state) {
    (void)data; (void)kb; (void)time;
    if (state != WL_KEYBOARD_KEY_STATE_PRESSED || !focused)
        return;
    printf("key %u window %d\n", code, focused == windows[0] ? 0 : 1);
    fflush(stdout);
    if (code == 30) /* a: grant from an actual key event */
        request(serial);
    else if (code == 48) /* b: ordinary ungranted request */
        request(0);
    else if (code == 19 && used_token) /* r: old token is no longer usable */
        xdg_activation_v1_activate(activation, used_token, windows[0]);
}
static void modifiers(void *data, struct wl_keyboard *kb, uint32_t serial,
                      uint32_t depressed, uint32_t latched, uint32_t locked, uint32_t group) {
    (void)data; (void)kb; (void)serial; (void)depressed; (void)latched; (void)locked; (void)group;
}
static void capabilities(void *data, struct wl_seat *s, uint32_t caps) {
    (void)data;
    static const struct wl_keyboard_listener listener = {
        .keymap = keymap, .enter = enter, .leave = leave, .key = key, .modifiers = modifiers,
    };
    if (!keyboard && caps & WL_SEAT_CAPABILITY_KEYBOARD) {
        keyboard = wl_seat_get_keyboard(s);
        wl_keyboard_add_listener(keyboard, &listener, NULL);
    }
}

static bool map(struct wl_display *display, int i) {
    static const struct xdg_surface_listener surf_listener = { .configure = configure };
    static const struct xdg_toplevel_listener top_listener = { .configure = size_changed, .close = closed };
    windows[i] = wl_compositor_create_surface(compositor);
    struct xdg_surface *xdg = xdg_wm_base_get_xdg_surface(shell, windows[i]);
    xdg_surface_add_listener(xdg, &surf_listener, NULL);
    struct xdg_toplevel *top = xdg_surface_get_toplevel(xdg);
    xdg_toplevel_add_listener(top, &top_listener, NULL);
    configured = false;
    wl_surface_commit(windows[i]);
    while (!configured)
        if (wl_display_dispatch(display) < 0) return false;

    const int w = 100, h = 100, bytes = w * h * 4;
    int fd = memfd_create("viwm-activation-test", MFD_CLOEXEC);
    if (fd < 0 || ftruncate(fd, bytes) < 0) return false;
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, bytes);
    struct wl_buffer *buffer = wl_shm_pool_create_buffer(pool, 0, w, h, w * 4, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);
    wl_surface_attach(windows[i], buffer, 0, 0);
    wl_surface_damage(windows[i], 0, 0, w, h);
    wl_surface_commit(windows[i]);
    return wl_display_roundtrip(display) >= 0;
}

int main(void) {
    static const struct wl_registry_listener registry_listener = { .global = global, .global_remove = removed };
    static const struct xdg_wm_base_listener base_listener = { .ping = ping };
    static const struct wl_seat_listener seat_listener = { .capabilities = capabilities };
    struct wl_display *display = wl_display_connect(NULL);
    if (!display) return 1;
    wl_registry_add_listener(wl_display_get_registry(display), &registry_listener, NULL);
    if (wl_display_roundtrip(display) < 0 || !compositor || !shm || !shell || !activation || !seat)
        return 2;
    xdg_wm_base_add_listener(shell, &base_listener, NULL);
    wl_seat_add_listener(seat, &seat_listener, NULL);
    if (!map(display, 0) || !map(display, 1)) return 3;
    while (wl_display_dispatch(display) >= 0) {}
    wl_display_disconnect(display);
    free(used_token);
    return 0;
}
