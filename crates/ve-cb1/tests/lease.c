// SPDX-License-Identifier: GPL-2.0-or-later
// Reuse the RAM-backed DRM fixture. Simulate compositor object IDs, grant,
// denial, inactive and cursor leases, command handoff and cleanup.
#define main test_scanout
#include "scanout.c"
#undef main
#define main lease_main
#include "../../../platform/linux/lease.c"
#undef main
#include <stdarg.h>

static bool gamma_saved, destroyed, synced;
int drmModeCreatePropertyBlob(int fd, const void *data, size_t size, uint32_t *id) {
    if (size == sizeof(gamma_table)) {
        assert(!gamma_saved && !memcmp(data, gamma_table, size));
        gamma_saved = true;
        *id = 33;
        return 0;
    }
    assert(size == sizeof(crtc.mode) && !memcmp(data, &crtc.mode, size));
    *id = 32;
    return 0;
}
int drmModeDestroyPropertyBlob(int fd, uint32_t id) {
    if (id == 33) {
        assert(gamma_saved);
        gamma_saved = false;
    } else assert(id == 32);
    return 0;
}

static int wire[4], mock_fd;
static bool deny;
static struct broker *listening;
static const struct wp_drm_lease_v1_listener *callback;

uint32_t wl_proxy_get_version(struct wl_proxy *proxy) { return 1; }
int wl_proxy_add_listener(struct wl_proxy *proxy, void (**impl)(void), void *data) {
    assert((void *)proxy == &wire[3]);
    listening = data;
    callback = (const struct wp_drm_lease_v1_listener *)impl;
    return 0;
}
struct wl_proxy *wl_proxy_marshal_flags(struct wl_proxy *proxy, uint32_t opcode,
                                        const struct wl_interface *iface,
                                        uint32_t version, uint32_t flags, ...) {
    if ((void *)proxy == &wire[3]) {
        assert(opcode == WP_DRM_LEASE_V1_DESTROY && !destroyed);
        destroyed = true;
        return NULL;
    }
    if ((void *)proxy == &wire[0]) {
        assert(iface == &wp_drm_lease_request_v1_interface);
        return (void *)&wire[2];
    }
    assert((void *)proxy == &wire[2]);
    if (opcode == WP_DRM_LEASE_REQUEST_V1_REQUEST_CONNECTOR) {
        va_list args;
        va_start(args, flags);
        assert((void *)va_arg(args, struct wp_drm_lease_connector_v1 *) == &wire[1]);
        va_end(args);
        return NULL;
    }
    assert(opcode == WP_DRM_LEASE_REQUEST_V1_SUBMIT);
    assert(iface == &wp_drm_lease_v1_interface);
    return (void *)&wire[3];
}
int wl_display_roundtrip(struct wl_display *display) {
    assert(destroyed && fcntl(mock_fd, F_GETFD) != -1);
    synced = true;
    return 0;
}
void wl_proxy_destroy(struct wl_proxy *proxy) { abort(); }
void wl_display_disconnect(struct wl_display *display) { assert(synced); }
int wl_display_dispatch_timeout(struct wl_display *display, const struct timespec *timeout) {
    if (callback) {
        if (deny) callback->finished(listening, listening->request);
        else callback->lease_fd(listening, listening->request, mock_fd);
        callback = NULL;
    } else {
        usleep(10000);
    }
    return 1;
}

int main(int argc, char **argv) {
    if (argc > 1) {
        const char *fd = getenv("VE_DRM_LEASE_FD");
        return fd && fcntl(atoi(fd), F_GETFD) != -1 ? 17 : 1;
    }
    initialize();
    mock_fd = memfd_create("mock-broker", MFD_CLOEXEC);
    assert(mock_fd >= 3 && !ftruncate(mock_fd, 3*BYTES));
    struct broker b = {.kms.fd = -1};
    struct device d = {.proxy = (void *)&wire[0]};
    d.offers[0] = (struct offer){.proxy = NULL, .connector = 99, .complete = true};
    d.offers[1] = (struct offer){.proxy = (void *)&wire[1], .connector = ids[HDMI],
                                  .complete = true};
    deny = true;
    assert(!acquire(&b, &d, ids[HDMI]) && b.revoked && b.kms.fd == -1);
    deny = false;
    b = (struct broker){.kms.fd = -1};
    assert(acquire(&b, &d, ids[HDMI]) && b.kms.fd == mock_fd);

    drmModeModeInfo modes[] = {crtc.mode, crtc.mode, crtc.mode};
    modes[1].clock = 297000;
    modes[1].htotal = 5500;
    modes[1].hsync_start = 5116;
    modes[1].hsync_end = 5204;
    modes[2] = modes[1];
    modes[2].clock = 296703;
    drmModeConnector screen = {.modes = modes, .count_modes = 3};
    struct sink sink = {.dv_2160p60 = true};
    drmModeModeInfo chosen;
    assert(select_mode(&screen, &sink, 23976, &chosen) && chosen.clock == 296703);
    assert(select_mode(&screen, &sink, 24000, &chosen) && chosen.clock == 297000);
    assert(select_mode(&screen, &sink, 25000, &chosen) && chosen.clock == 594000);
    sink.dv_2160p60 = false;
    assert(select_mode(&screen, &sink, 60000, &chosen) && chosen.clock == 297000);

    connector.connector_type_id = 1;
    connector.modes = &crtc.mode;
    connector.count_modes = 1;
    fmt = DRM_FORMAT_XRGB8888;
    baseline = 101;
    lease_count = 4;
    planes.count_planes = 2;
    allow_baseline = true;
    for (size_t i = 0; i < LENGTH(rules); i++) {
        const struct requirement *r = &rules[i];
        if (r->action == NONZERO || r->action == ROUTE || r->action == BASELINE ||
            !strcmp(r->name, "ACTIVE")) state[i] = 0;
    }
    uint64_t original[LENGTH(rules)];
    memcpy(original, state, sizeof(state));
    struct target tv;
    assert(!inspect_tv(mock_fd, "HDMI-2", ids[HDMI], &tv));
    assert(inspect_tv(mock_fd, "HDMI-A-1", ids[HDMI], &tv));
    cursor.crtc_id = ids[CRTC];
    assert(!activate(&b.kms, &tv, "HDMI-1") && commits == 0);
    cursor.crtc_id = 0;
    assert(activate(&b.kms, &tv, "HDMI-1"));
    assert(commits == 1 && tests == 3 && open_buffers == 1 && b.kms.active);
    assert(state[index_of("ACTIVE")] == 1 && state[index_of("FB_ID")] == baseline);
    assert(state[index_of("DVBRIDGE_DV_STANDARD_LAB")] == 0);
    assert(supervise(&b, (char *[]){argv[0], "--child", NULL}) == 17);
    assert(deactivate(&b.kms, false) && !open_buffers && commits == 2);
    assert(!memcmp(state, original, sizeof(state)));

    size_t gamma_index = index_of("GAMMA_LUT");
    state[gamma_index] = 43;
    struct baseline desktop = {.fd = mock_fd};
    assert(activate(&desktop, &tv, "HDMI-1"));
    assert(gamma_saved && !state[gamma_index]);
    assert(deactivate(&desktop, false) && !gamma_saved);
    assert(state[gamma_index] == 33 && commits == 4);

    state[gamma_index] = 43;
    struct baseline rejected = {.fd = mock_fd};
    fail_test = true;
    assert(!activate(&rejected, &tv, "HDMI-1"));
    assert(deactivate(&rejected, false) && !open_buffers && commits == 4);
    assert(!gamma_saved && state[gamma_index] == 43);
    state[gamma_index] = 99;
    fail_test = false;
    struct baseline unreadable = {.fd = mock_fd};
    assert(!activate(&unreadable, &tv, "HDMI-1"));
    assert(deactivate(&unreadable, false) && !open_buffers && commits == 4);
    assert(state[gamma_index] == 99);

    // A competing transform still blocks DV after the neutral modeset.
    // Restore the LUT even if the player never receives the lease.
    state[gamma_index] = 43;
    state[index_of("CTM")] = 44;
    struct baseline blocked = {.fd = mock_fd};
    assert(!activate(&blocked, &tv, "HDMI-1") && blocked.active);
    assert(!strcmp(ve_scanout_error(), "CTM"));
    assert(deactivate(&blocked, false) && !open_buffers && commits == 6);
    assert(!gamma_saved && state[gamma_index] == 33 && state[index_of("CTM")] == 44);
    b.display = (void *)wire;
    disconnect_broker(&b);
    assert(synced && fcntl(mock_fd, F_GETFD) == -1 && errno == EBADF);
    puts("Mock Wayland lease, inactive UHD setup, descriptor handoff and cleanup passed");
    return 0;
}
