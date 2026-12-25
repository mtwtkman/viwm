/* A user-started layer-shell launcher can issue a token without a
 * keyboard serial. Only this route's registered layer client is trusted. */
#define _GNU_SOURCE
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include "xdg-activation-v1-client-protocol.h"
#include "wlr-layer-shell-client-protocol.h"

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct zwlr_layer_shell_v1 *shell;
static struct xdg_activation_v1 *activation;
static bool configured;
static char *grant;

static void global(void *data, struct wl_registry *r, uint32_t name,
                   const char *interface, uint32_t version) {
    (void)data; (void)version;
    if (!strcmp(interface, "wl_compositor"))
        compositor = wl_registry_bind(r, name, &wl_compositor_interface, 1);
    else if (!strcmp(interface, "wl_shm"))
        shm = wl_registry_bind(r, name, &wl_shm_interface, 1);
    else if (!strcmp(interface, "zwlr_layer_shell_v1"))
        shell = wl_registry_bind(r, name, &zwlr_layer_shell_v1_interface, 1);
    else if (!strcmp(interface, "xdg_activation_v1"))
        activation = wl_registry_bind(r, name, &xdg_activation_v1_interface, 1);
}
static void removed(void *data, struct wl_registry *r, uint32_t name) {
    (void)data; (void)r; (void)name;
}
static void configure(void *data, struct zwlr_layer_surface_v1 *surface,
                      uint32_t serial, uint32_t width, uint32_t height) {
    (void)data; (void)width; (void)height;
    zwlr_layer_surface_v1_ack_configure(surface, serial);
    configured = true;
}
static void closed(void *data, struct zwlr_layer_surface_v1 *surface) {
    (void)data; (void)surface;
    exit(4);
}
static void done(void *data, struct xdg_activation_token_v1 *token, const char *value) {
    (void)data;
    grant = strdup(value);
    xdg_activation_token_v1_destroy(token);
}
int main(void) {
    static const struct wl_registry_listener registry_listener = { .global = global, .global_remove = removed };
    static const struct zwlr_layer_surface_v1_listener layer_listener = { .configure = configure, .closed = closed };
    static const struct xdg_activation_token_v1_listener token_listener = { .done = done };
    struct wl_display *d = wl_display_connect(NULL);
    if (!d) return 1;
    wl_registry_add_listener(wl_display_get_registry(d), &registry_listener, NULL);
    if (wl_display_roundtrip(d) < 0 || !compositor || !shm || !shell || !activation) return 2;
    struct wl_surface *root = wl_compositor_create_surface(compositor);
    struct zwlr_layer_surface_v1 *layer = zwlr_layer_shell_v1_get_layer_surface(
        shell, root, NULL, ZWLR_LAYER_SHELL_V1_LAYER_OVERLAY, "viwm-serialless");
    zwlr_layer_surface_v1_add_listener(layer, &layer_listener, NULL);
    zwlr_layer_surface_v1_set_size(layer, 320, 200);
    zwlr_layer_surface_v1_set_keyboard_interactivity(layer, ZWLR_LAYER_SURFACE_V1_KEYBOARD_INTERACTIVITY_EXCLUSIVE);
    wl_surface_commit(root);
    while (!configured) if (wl_display_dispatch(d) < 0) return 3;
    const int bytes = 320 * 200 * 4;
    int fd = memfd_create("serialless-launcher", MFD_CLOEXEC);
    if (fd < 0 || ftruncate(fd, bytes) < 0) return 5;
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, bytes);
    struct wl_buffer *buffer = wl_shm_pool_create_buffer(pool, 0, 320, 200, 320 * 4, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);
    wl_surface_attach(root, buffer, 0, 0);
    wl_surface_damage(root, 0, 0, 320, 200);
    wl_surface_commit(root);
    if (wl_display_roundtrip(d) < 0) return 6;
    struct xdg_activation_token_v1 *token = xdg_activation_v1_get_activation_token(activation);
    xdg_activation_token_v1_add_listener(token, &token_listener, NULL);
    xdg_activation_token_v1_set_surface(token, root);
    // No set_serial: old/alternate launchers can legitimately do this.
    xdg_activation_token_v1_commit(token);
    while (!grant) if (wl_display_dispatch(d) < 0) return 7;
    if (setenv("XDG_ACTIVATION_TOKEN", grant, 1) < 0) return 8;
    char path[4096];
    const char *runtime = getenv("XDG_RUNTIME_DIR");
    if (!runtime || snprintf(path, sizeof path, "%s/selected", runtime) >= (int)sizeof path) return 9;
    wl_display_disconnect(d);
    execl(path, path, (char *)NULL);
    return 10;
}
