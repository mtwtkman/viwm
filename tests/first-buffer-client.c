/* Configure a normal xdg_toplevel, then let the test choose when it draws. */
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
#ifdef VIWM_IDLE_INHIBIT_FIXTURE
#include "idle-inhibit-client-protocol.h"
static struct zwp_idle_inhibit_manager_v1 *inhibit_manager;
#endif

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct xdg_wm_base *shell;
static bool configured, fullscreen;
static int32_t width, height;

static void global(void *unused, struct wl_registry *registry, uint32_t name,
                   const char *interface, uint32_t version) {
    (void)unused;
    (void)version;
    if (strcmp(interface, "wl_compositor") == 0)
        compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 1);
    else if (strcmp(interface, "wl_shm") == 0)
        shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
    else if (strcmp(interface, "xdg_wm_base") == 0)
        shell = wl_registry_bind(registry, name, &xdg_wm_base_interface, 1);
#ifdef VIWM_IDLE_INHIBIT_FIXTURE
    else if (strcmp(interface, "zwp_idle_inhibit_manager_v1") == 0)
        inhibit_manager = wl_registry_bind(registry, name, &zwp_idle_inhibit_manager_v1_interface, 1);
#endif
}

static void removed(void *unused, struct wl_registry *registry, uint32_t name) {
    (void)unused; (void)registry; (void)name;
}

static void ping(void *unused, struct xdg_wm_base *base, uint32_t serial) {
    (void)unused;
    xdg_wm_base_pong(base, serial);
}

static void configure(void *unused, struct xdg_surface *surface, uint32_t serial) {
    (void)unused;
    xdg_surface_ack_configure(surface, serial);
    configured = true;
}

static void size_changed(void *unused, struct xdg_toplevel *top, int32_t w,
                         int32_t h, struct wl_array *states) {
    (void)unused; (void)top;
    fullscreen = false;
    uint32_t *state;
    wl_array_for_each(state, states) {
        if (*state == XDG_TOPLEVEL_STATE_FULLSCREEN)
            fullscreen = true;
    }
    width = w;
    height = h;
}

static void closed(void *unused, struct xdg_toplevel *top) {
    (void)unused; (void)top;
    puts("close-requested");
    fflush(stdout);
}

/* A controllable modal child, as an application might show after a close
 * request. The original client stays alive until the fixture sends q. */
struct dialog {
    struct wl_surface *surface;
    struct xdg_surface *xdg;
    struct xdg_toplevel *top;
    struct wl_buffer *buffer;
    bool configured;
    int32_t width, height;
};

static void dialog_configure(void *data, struct xdg_surface *surface, uint32_t serial) {
    struct dialog *dialog = data;
    xdg_surface_ack_configure(surface, serial);
    dialog->configured = true;
}

static void dialog_size(void *data, struct xdg_toplevel *top, int32_t w,
                        int32_t h, struct wl_array *states) {
    (void)top; (void)states;
    struct dialog *dialog = data;
    dialog->width = w;
    dialog->height = h;
}

static const struct xdg_surface_listener dialog_surface_listener = {
    .configure = dialog_configure,
};
static const struct xdg_toplevel_listener dialog_top_listener = {
    .configure = dialog_size, .close = closed,
};

static bool show_dialog(struct wl_display *display, struct xdg_toplevel *parent,
                        struct dialog *dialog) {
    dialog->configured = false;
    dialog->surface = wl_compositor_create_surface(compositor);
    dialog->xdg = xdg_wm_base_get_xdg_surface(shell, dialog->surface);
    xdg_surface_add_listener(dialog->xdg, &dialog_surface_listener, dialog);
    dialog->top = xdg_surface_get_toplevel(dialog->xdg);
    xdg_toplevel_add_listener(dialog->top, &dialog_top_listener, dialog);
    xdg_toplevel_set_parent(dialog->top, parent);
    xdg_toplevel_set_title(dialog->top, "save-confirmation");
    wl_surface_commit(dialog->surface);
    while (!dialog->configured)
        if (wl_display_dispatch(display) < 0)
            return false;
    int32_t w = dialog->width, h = dialog->height;
    if (w < 1 || h < 1 || w > 4096 || h > 4096)
        return false;
    int fd = memfd_create("viwm-dialog-test", MFD_CLOEXEC);
    if (fd < 0 || ftruncate(fd, w * h * 4) < 0)
        return false;
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, w * h * 4);
    dialog->buffer = wl_shm_pool_create_buffer(pool, 0, w, h, w * 4, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);
    wl_surface_attach(dialog->surface, dialog->buffer, 0, 0);
    wl_surface_damage(dialog->surface, 0, 0, w, h);
    wl_surface_commit(dialog->surface);
    if (wl_display_roundtrip(display) < 0)
        return false;
    puts("dialog-mapped");
    fflush(stdout);
    return true;
}

static void hide_dialog(struct dialog *dialog) {
    wl_buffer_destroy(dialog->buffer);
    xdg_toplevel_destroy(dialog->top);
    xdg_surface_destroy(dialog->xdg);
    wl_surface_destroy(dialog->surface);
    dialog->top = NULL;
}

int main(void) {
    static const struct wl_registry_listener registry_listener = {
        .global = global, .global_remove = removed,
    };
    static const struct xdg_wm_base_listener base_listener = { .ping = ping };
    static const struct xdg_surface_listener surface_listener = { .configure = configure };
    static const struct xdg_toplevel_listener top_listener = {
        .configure = size_changed, .close = closed,
    };
    struct wl_display *display = wl_display_connect(NULL);
    if (!display)
        return 1;
    wl_registry_add_listener(wl_display_get_registry(display), &registry_listener, NULL);
    if (wl_display_roundtrip(display) < 0 || !compositor || !shm || !shell)
        return 2;
    xdg_wm_base_add_listener(shell, &base_listener, NULL);
    struct wl_surface *surface = wl_compositor_create_surface(compositor);
#ifdef VIWM_IDLE_INHIBIT_FIXTURE
    if (!inhibit_manager)
        return 10;
    struct zwp_idle_inhibitor_v1 *first_inhibitor =
        zwp_idle_inhibit_manager_v1_create_inhibitor(inhibit_manager, surface);
    struct zwp_idle_inhibitor_v1 *second_inhibitor =
        zwp_idle_inhibit_manager_v1_create_inhibitor(inhibit_manager, surface);
#endif
    struct xdg_surface *xdg = xdg_wm_base_get_xdg_surface(shell, surface);
    xdg_surface_add_listener(xdg, &surface_listener, NULL);
    struct xdg_toplevel *top = xdg_surface_get_toplevel(xdg);
    xdg_toplevel_add_listener(top, &top_listener, NULL);
    const char *app_id = getenv("VIWM_TEST_APP_ID");
    if (app_id)
        xdg_toplevel_set_app_id(top, app_id);
    const char *title = getenv("VIWM_TEST_TITLE");
    if (title)
        xdg_toplevel_set_title(top, title);
    struct dialog dialog = {0};
    while (true) {
        configured = false;
        wl_surface_commit(surface);
        while (!configured)
            if (wl_display_dispatch(display) < 0)
                return 3;

        printf("configured %d %d\n", width, height);
        fflush(stdout);
        int command = getchar();
        if (command == 'q')
            break;
        if (command != 'm' || width < 1 || height < 1 || width > 4096 || height > 4096)
            return 4;
        int32_t bytes = width * height * 4;
        int fd = memfd_create("viwm-first-buffer-test", MFD_CLOEXEC);
        if (fd < 0 || ftruncate(fd, bytes) < 0)
            return 5;
        const char *color = getenv("VIWM_TEST_BUFFER_COLOR");
        if (color) {
            uint32_t *pixels = mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
            if (pixels == MAP_FAILED) return 17;
            uint32_t value = (uint32_t)strtoul(color, NULL, 16);
            for (int32_t i = 0; i < width * height; ++i)
                pixels[i] = value;
            munmap(pixels, bytes);
        }
        struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, bytes);
        struct wl_buffer *buffer = wl_shm_pool_create_buffer(
            pool, 0, width, height, width * 4, WL_SHM_FORMAT_XRGB8888);
        wl_shm_pool_destroy(pool);
        close(fd);
        wl_surface_attach(surface, buffer, 0, 0);
        wl_surface_damage(surface, 0, 0, width, height);
        wl_surface_commit(surface);
        if (wl_display_roundtrip(display) < 0)
            return 6;
        puts("mapped");
        fflush(stdout);

        command = getchar();
        while (command == 't' || command == 'v' || command == 'a' ||
               command == 'p' || command == 'c' || command == 'x' || command == 'g' ||
               command == 'F' || command == 'N') {
            if (command == 'F' || command == 'N') {
                if (command == 'F')
                    xdg_toplevel_set_fullscreen(top, NULL);
                else
                    xdg_toplevel_unset_fullscreen(top);
                if (wl_display_roundtrip(display) < 0)
                    return 20;
                command = getchar();
                continue;
            }
            if (command == 'g') {
                if (wl_display_roundtrip(display) < 0 || width < 1 || height < 1)
                    return 18;
                xdg_surface_set_window_geometry(xdg, 0, 0, width, height);
                wl_surface_commit(surface);
                if (wl_display_roundtrip(display) < 0)
                    return 19;
                printf("geometry %d %d\n", width, height);
                printf("expansion %d %d %d\n", width, height, (int)fullscreen);
                fflush(stdout);
                command = getchar();
                continue;
            }
            if (command == 'p' || command == 'c' || command == 'x') {
                if (command == 'c' && (!dialog.top && !show_dialog(display, top, &dialog)))
                    return 15;
                if (command == 'x' && dialog.top)
                    hide_dialog(&dialog);
                if (wl_display_roundtrip(display) < 0)
                    return 16;
                puts("polled");
                fflush(stdout);
                command = getchar();
                continue;
            }
            const char *value = getenv(command == 't' ? "VIWM_TEST_LATE_TITLE" :
                                       command == 'v' ? "VIWM_TEST_NEXT_TITLE" :
                                                        "VIWM_TEST_LATE_APP_ID");
            if (!value)
                return 13;
            if (command == 'a')
                xdg_toplevel_set_app_id(top, value);
            else
                xdg_toplevel_set_title(top, value);
            if (wl_display_roundtrip(display) < 0)
                return 14;
            printf("metadata %d %d\n", width, height);
            fflush(stdout);
            command = getchar();
        }
#ifdef VIWM_IDLE_INHIBIT_FIXTURE
        if (command == 'd') {
            zwp_idle_inhibitor_v1_destroy(first_inhibitor);
            first_inhibitor = NULL;
            if (wl_display_roundtrip(display) < 0)
                return 11;
            puts("one-released");
            fflush(stdout);
            command = getchar();
        }
        if (command == 'e') {
            zwp_idle_inhibitor_v1_destroy(second_inhibitor);
            second_inhibitor = NULL;
            if (wl_display_roundtrip(display) < 0)
                return 12;
            puts("all-released");
            fflush(stdout);
            command = getchar();
        }
#endif
        wl_buffer_destroy(buffer);
        if (command == 'q')
            break;
        if (command != 'u')
            return 7;
        wl_surface_attach(surface, NULL, 0, 0);
        wl_surface_commit(surface);
        if (wl_display_roundtrip(display) < 0)
            return 8;
        puts("unmapped");
        fflush(stdout);
        if (getchar() != 'r')
            return 9;
    }
    if (dialog.top)
        hide_dialog(&dialog);
    xdg_toplevel_destroy(top);
    xdg_surface_destroy(xdg);
    wl_surface_destroy(surface);
    if (wl_display_roundtrip(display) < 0)
        return 8;
    wl_display_disconnect(display);
    return 0;
}
