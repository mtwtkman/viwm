/* Simulate a single-instance GUI app that opens another toplevel over its
 * original Wayland connection when a launcher sends an activation token. */
#define _GNU_SOURCE
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include "xdg-shell-client-protocol.h"
#include "xdg-activation-v1-client-protocol.h"

struct window {
    struct wl_surface *surface;
    struct xdg_surface *xdg;
    struct xdg_toplevel *top;
    struct wl_buffer *buffer;
    int id, width, height;
    bool configured;
};
static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct xdg_wm_base *shell;
static struct xdg_activation_v1 *activation;
static struct wl_seat *seat;
static struct wl_keyboard *keyboard;
static struct window windows[8];

static void global(void *data, struct wl_registry *r, uint32_t name,
                   const char *interface, uint32_t version) {
    (void)data; (void)version;
    if (!strcmp(interface, "wl_compositor"))
        compositor = wl_registry_bind(r, name, &wl_compositor_interface, 1);
    else if (!strcmp(interface, "wl_shm"))
        shm = wl_registry_bind(r, name, &wl_shm_interface, 1);
    else if (!strcmp(interface, "xdg_wm_base"))
        shell = wl_registry_bind(r, name, &xdg_wm_base_interface, 1);
    else if (!strcmp(interface, "xdg_activation_v1"))
        activation = wl_registry_bind(r, name, &xdg_activation_v1_interface, 1);
    else if (!strcmp(interface, "wl_seat"))
        seat = wl_registry_bind(r, name, &wl_seat_interface, 1);
}
static void removed(void *data, struct wl_registry *r, uint32_t name) {
    (void)data; (void)r; (void)name;
}
static void ping(void *data, struct xdg_wm_base *base, uint32_t serial) {
    (void)data; xdg_wm_base_pong(base, serial);
}
static void configured(void *data, struct xdg_surface *surface, uint32_t serial) {
    struct window *w = data;
    xdg_surface_ack_configure(surface, serial);
    w->configured = true;
}
static void resized(void *data, struct xdg_toplevel *top, int32_t width,
                    int32_t height, struct wl_array *states) {
    (void)top; (void)states;
    struct window *w = data;
    w->width = width; w->height = height;
    printf("size %d %d %d\n", w->id, width, height);
}
static void closed(void *data, struct xdg_toplevel *top) {
    (void)data; (void)top;
}
static void keymap(void *data, struct wl_keyboard *kb, uint32_t fmt, int32_t fd, uint32_t size) {
    (void)data; (void)kb; (void)fmt; (void)size; close(fd);
}
static void enter(void *data, struct wl_keyboard *kb, uint32_t serial,
                  struct wl_surface *surface, struct wl_array *keys) {
    (void)data; (void)kb; (void)serial; (void)keys;
    for (int i = 0; i < 8; i++)
        if (windows[i].surface == surface) printf("focus %d\n", i);
}
static void leave(void *data, struct wl_keyboard *kb, uint32_t serial, struct wl_surface *surface) {
    (void)data; (void)kb; (void)serial; (void)surface;
}
static void key(void *data, struct wl_keyboard *kb, uint32_t serial, uint32_t time, uint32_t code, uint32_t state) {
    (void)data; (void)kb; (void)serial; (void)time; (void)code; (void)state;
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
static bool draw(struct window *w) {
    int width = w->width, height = w->height;
    if (width < 1 || height < 1 || width > 4096 || height > 4096)
        return false;
    int bytes = width * height * 4;
    int fd = memfd_create("remote-launch", MFD_CLOEXEC);
    if (fd < 0 || ftruncate(fd, bytes) < 0)
        return false;
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, bytes);
    struct wl_buffer *buf = wl_shm_pool_create_buffer(pool, 0, width, height,
                                                     width * 4, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);
    wl_surface_attach(w->surface, buf, 0, 0);
    wl_surface_damage(w->surface, 0, 0, width, height);
    wl_surface_commit(w->surface);
    if (w->buffer) wl_buffer_destroy(w->buffer);
    w->buffer = buf;
    return true;
}
static bool open_window(struct wl_display *d, int id, const char *token, bool late) {
    static const struct xdg_surface_listener xdg_listener = { .configure = configured };
    static const struct xdg_toplevel_listener top_listener = { .configure = resized, .close = closed };
    struct window *w = &windows[id];
    w->id = id;
    w->surface = wl_compositor_create_surface(compositor);
    w->xdg = xdg_wm_base_get_xdg_surface(shell, w->surface);
    xdg_surface_add_listener(w->xdg, &xdg_listener, w);
    w->top = xdg_surface_get_toplevel(w->xdg);
    xdg_toplevel_add_listener(w->top, &top_listener, w);
    xdg_toplevel_set_app_id(w->top, "viwm-remote-fixture");
    char title[32];
    snprintf(title, sizeof(title), "Remote fixture %d", id);
    xdg_toplevel_set_title(w->top, title);
    if (token && !late)
        xdg_activation_v1_activate(activation, token, w->surface);
    wl_surface_commit(w->surface);
    while (!w->configured)
        if (wl_display_dispatch(d) < 0)
            return false;
    if (!draw(w) || wl_display_roundtrip(d) < 0)
        return false;
    if (token && late) {
        xdg_activation_v1_activate(activation, token, w->surface);
        if (wl_display_roundtrip(d) < 0)
            return false;
    }
    // Ack the final configure, including the late placement, before reporting.
    if (wl_display_roundtrip(d) < 0 || !draw(w) || wl_display_roundtrip(d) < 0)
        return false;
    printf("ready %d %d %d\n", id, w->width, w->height);
    return true;
}
int main(void) {
    static const struct wl_registry_listener registry_listener = { .global = global, .global_remove = removed };
    static const struct xdg_wm_base_listener base_listener = { .ping = ping };
    static const struct wl_seat_listener seat_listener = { .capabilities = capabilities };
    setvbuf(stdout, NULL, _IOLBF, 0);
    struct wl_display *d = wl_display_connect(NULL);
    if (!d) return 1;
    wl_registry_add_listener(wl_display_get_registry(d), &registry_listener, NULL);
    if (wl_display_roundtrip(d) < 0 || !compositor || !shm || !shell || !activation || !seat)
        return 2;
    xdg_wm_base_add_listener(shell, &base_listener, NULL);
    wl_seat_add_listener(seat, &seat_listener, NULL);
    if (!open_window(d, 0, NULL, false)) return 3;
    char line[512], command[32], token[256];
    int next = 1;
    while (fgets(line, sizeof(line), stdin)) {
        if (!strncmp(line, "quit", 4)) break;
        if (!strncmp(line, "poll", 4)) {
            if (wl_display_roundtrip(d) < 0) return 5;
            puts("polled");
            continue;
        }
        if (sscanf(line, "%31s %255s", command, token) != 2) return 4;
        if (!strcmp(command, "existing")) {
            xdg_activation_v1_activate(activation, token, windows[0].surface);
            if (wl_display_roundtrip(d) < 0) return 5;
            puts("existing activated");
        } else {
            if (next == 8 || !open_window(d, next++, token, !strcmp(command, "late")))
                return 6;
        }
    }
    wl_display_disconnect(d);
    return 0;
}
