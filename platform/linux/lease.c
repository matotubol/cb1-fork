// SPDX-License-Identifier: GPL-2.0-or-later
// One explicitly offered Wayland HDMI lease. The compositor owns all
// desktop layout changes. Never open a card node or request DRM master.
#include "drm-lease-v1-client-protocol.h"
#include "edid.h"
#include "lease-objects.h"
#include "scanout.h"
#include <drm_fourcc.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>

static volatile sig_atomic_t stopped;
static void stop(int sig) { stopped = sig; }

static int64_t monotonic_ms(void) {
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

struct target {
    uint32_t connector;
    drmModeModeInfo mode;
    size_t edid_size;
    uint8_t edid[128*256];
};

struct change { uint32_t object, property; uint64_t before, after; };

struct baseline {
    int fd;
    struct leased_objects objects;
    struct change fields[32];
    unsigned count;
    uint32_t handle, fb, mode_blob, gamma_blob;
    bool active;
};

static bool read_property(int fd, uint32_t obj, uint32_t type, const char *name,
                          const char *choice, uint64_t value, struct change *field,
                          bool optional) {
    drmModeObjectPropertiesPtr p = drmModeObjectGetProperties(fd, obj, type);
    if (!p) return false;
    bool ok = optional;
    *field = (struct change){0};
    for (uint32_t i = 0; i < p->count_props; i++) {
        drmModePropertyPtr prop = drmModeGetProperty(fd, p->props[i]);
        if (!prop) { ok = false; break; }
        if (!strcmp(prop->name, name)) {
            *field = (struct change){obj, prop->prop_id, p->prop_values[i], value};
            ok = !choice;
            for (int j = 0; choice && j < prop->count_enums; j++) {
                if (!strcmp(prop->enums[j].name, choice)) {
                    field->after = prop->enums[j].value;
                    ok = true;
                    break;
                }
            }
            if (!strcmp(name, "DVBRIDGE_DV_STANDARD_LAB"))
                ok = (prop->flags & DRM_MODE_PROP_ATOMIC) && !field->before;
            drmModeFreeProperty(prop);
            break;
        }
        drmModeFreeProperty(prop);
    }
    drmModeFreeObjectProperties(p);
    return ok;
}

static bool named(const char *requested, uint32_t number) {
    char short_name[32], long_name[32];
    snprintf(short_name, sizeof(short_name), "HDMI-%u", number);
    snprintf(long_name, sizeof(long_name), "HDMI-A-%u", number);
    return !strcmp(requested, short_name) || !strcmp(requested, long_name);
}

static bool select_mode(const drmModeConnector *connector, const struct sink *tv,
                        uint32_t source_millihz, drmModeModeInfo *mode) {
    uint32_t best = 0;
    for (int i = 0; i < connector->count_modes; i++) {
        const drmModeModeInfo *m = &connector->modes[i];
        if (!eligible_mode(m) || (m->clock > 297000 && !tv->dv_2160p60)) continue;
        uint32_t total = (uint32_t)m->htotal * m->vtotal;
        uint32_t rate = ((uint64_t)m->clock * 1000000 + total / 2) / total;
        // A 23.976 movie needs the fractional VIC 93 timing. Keep the
        // highest validated refresh if the TV lacks a matching mode.
        if (rate == source_millihz) {
            *mode = *m;
            return true;
        }
        if (rate > best) {
            best = rate;
            *mode = *m;
        }
    }
    return best != 0;
}

static bool inspect_tv(int fd, const char *name, uint32_t id, struct target *tv) {
    drmModeConnectorPtr c = drmModeGetConnectorCurrent(fd, id);
    if (!c) return false;
    bool ok = false;
    drmModePropertyBlobPtr blob = NULL;
    struct change edid, dv;
    if (c->connection != DRM_MODE_CONNECTED || c->connector_type != DRM_MODE_CONNECTOR_HDMIA ||
        !named(name, c->connector_type_id) ||
        !read_property(fd, id, DRM_MODE_OBJECT_CONNECTOR, "EDID", NULL, 0, &edid, false))
        goto done;
    blob = drmModeGetPropertyBlob(fd, edid.before);
    struct sink sink;
    const char *rate = getenv("VE_SOURCE_MILLIHZ");
    unsigned long requested = rate ? strtoul(rate, NULL, 10) : 0;
    if (!blob || blob->length > sizeof(tv->edid) ||
        !parse_edid(blob->data, blob->length, &sink) || !sink.lg || !sink.standard ||
        (sink.dv_version != 1 && sink.dv_version != 2) ||
        !select_mode(c, &sink, requested <= 60000 ? requested : 0, &tv->mode)) goto done;
    if (!read_property(fd, id, DRM_MODE_OBJECT_CONNECTOR,
                       "DVBRIDGE_DV_STANDARD_LAB", NULL, 0, &dv, false)) {
        fputs("LG detected, but AMD DVBRIDGE_DV_STANDARD_LAB is missing or busy\n", stderr);
        goto done;
    }
    tv->connector = id;
    tv->edid_size = blob->length;
    memcpy(tv->edid, blob->data, blob->length);
    ok = true;
done:
    if (blob) drmModeFreePropertyBlob(blob);
    drmModeFreeConnector(c);
    return ok;
}

static bool amd(int fd) {
    drmVersionPtr driver = drmGetVersion(fd);
    bool ok = driver && driver->name && !strcmp(driver->name, "amdgpu");
    if (driver) drmFreeVersion(driver);
    return ok;
}

// Mutter can leave a LUT on the inactive CRTC. Clearing it can drop the
// last reference, so retain the bytes under our own ID for restoration.
static bool save_gamma(struct baseline *b, struct change *field) {
    drmModePropertyBlobPtr lut = drmModeGetPropertyBlob(b->fd, field->before);
    if (!lut) return false;
    bool saved = lut->length && !(lut->length % sizeof(struct drm_color_lut)) &&
        !drmModeCreatePropertyBlob(b->fd, lut->data, lut->length, &b->gamma_blob);
    drmModeFreePropertyBlob(lut);
    if (saved) field->before = b->gamma_blob;
    return saved;
}

// Capture the original inactive state. The broker owns the neutral framebuffer
// for the entire subprocess lifetime, including TV-led entry and restoration.
static bool capture_baseline(struct baseline *b) {
    const struct leased_objects *o = &b->objects;
    uint32_t conn = o->connector, crtc = o->crtc, plane = o->primary;
    const uint32_t link = DRM_MODE_OBJECT_CONNECTOR, pipe = DRM_MODE_OBJECT_CRTC;
    const uint32_t image = DRM_MODE_OBJECT_PLANE;
    const struct {
        uint32_t object, type;
        const char *name;
        uint64_t value;
        const char *choice;
        bool must_be_zero, optional;
    } settings[] = {
        {conn,link,"CRTC_ID",crtc,NULL,true,false},
        {conn,link,"DVBRIDGE_DV_STANDARD_LAB",0,NULL,true,false},
        {conn,link,"max bpc",8,NULL,false,false},
        {conn,link,"Broadcast RGB",0,"Full",false,false},
        {conn,link,"Colorspace",0,"Default",false,false},
        {conn,link,"color format",0,"RGB",false,true},
        {crtc,pipe,"MODE_ID",b->mode_blob,NULL,true,false},
        {crtc,pipe,"ACTIVE",1,NULL,true,false},
        {crtc,pipe,"VRR_ENABLED",0,NULL,false,true},
        {crtc,pipe,"GAMMA_LUT",0,NULL,false,true},
        {plane,image,"FB_ID",b->fb,NULL,true,false},
        {plane,image,"CRTC_ID",crtc,NULL,true,false},
        {plane,image,"SRC_X",0,NULL,false,false},
        {plane,image,"SRC_Y",0,NULL,false,false},
        {plane,image,"SRC_W",3840 << 16,NULL,false,false},
        {plane,image,"SRC_H",2160 << 16,NULL,false,false},
        {plane,image,"CRTC_X",0,NULL,false,false},
        {plane,image,"CRTC_Y",0,NULL,false,false},
        {plane,image,"CRTC_W",3840,NULL,false,false},
        {plane,image,"CRTC_H",2160,NULL,false,false},
        {plane,image,"alpha",65535,NULL,false,true},
        {plane,image,"rotation",DRM_MODE_ROTATE_0,NULL,false,true},
        {plane,image,"pixel blend mode",0,"None",false,true},
    };
    _Static_assert(sizeof(settings)/sizeof(*settings) <= sizeof(b->fields)/sizeof(*b->fields),
                   "Enough space for the retained baseline");
    for (size_t i = 0; i < sizeof(settings)/sizeof(*settings); i++) {
        struct change *field = &b->fields[b->count];
        if (!read_property(b->fd, settings[i].object, settings[i].type, settings[i].name,
                           settings[i].choice, settings[i].value, field, settings[i].optional) ||
            (settings[i].must_be_zero && field->before)) {
            fprintf(stderr, "Lease baseline rejected at %s\n", settings[i].name);
            return false;
        }
        if (field->before && !strcmp(settings[i].name, "GAMMA_LUT") &&
            !save_gamma(b, field)) {
            fputs("Cannot preserve the leased CRTC's GAMMA_LUT\n", stderr);
            return false;
        }
        if (field->property) b->count++;
    }
    return true;
}

static bool apply(struct baseline *b, bool enable) {
    if (!lease_contains(b->fd, &b->objects)) return false;
    drmModeAtomicReqPtr request = drmModeAtomicAlloc();
    if (!request) return false;
    bool ok = true;
    for (unsigned i = 0; i < b->count; i++) {
        struct change *f = &b->fields[i];
        if (drmModeAtomicAddProperty(request, f->object, f->property,
                                     enable ? f->after : f->before) < 0) {
            ok = false;
            break;
        }
    }
    unsigned flags = DRM_MODE_ATOMIC_ALLOW_MODESET;
    if (ok) ok = !drmModeAtomicCommit(b->fd, request, flags | DRM_MODE_ATOMIC_TEST_ONLY, NULL);
    if (ok && enable && stopped) ok = false;
    if (ok) ok = !drmModeAtomicCommit(b->fd, request, flags, NULL);
    drmModeAtomicFree(request);
    if (ok) b->active = enable;
    return ok;
}

static bool activate(struct baseline *b, const struct target *expected, const char *name) {
    int fd = b->fd;
    struct target tv;
    if (!amd(fd) || !lease_objects(fd, &b->objects) ||
        b->objects.connector != expected->connector ||
        !inspect_tv(fd, name, b->objects.connector, &tv) ||
        tv.edid_size != expected->edid_size || memcmp(tv.edid, expected->edid, tv.edid_size))
        return false;
    uint32_t pitches[4] = {0}, handles[4] = {0}, offsets[4] = {0};
    uint64_t size, offset;
    if (drmModeCreatePropertyBlob(fd, &tv.mode, sizeof(tv.mode), &b->mode_blob) ||
        drmModeCreateDumbBuffer(fd, 3840, 2160, 32, 0, &b->handle, pitches, &size) ||
        pitches[0] < 3840*4 || size < (uint64_t)pitches[0]*2160 ||
        drmModeMapDumbBuffer(fd, b->handle, &offset)) return false;
    void *pixels = mmap(NULL, size, PROT_WRITE, MAP_SHARED, fd, offset);
    if (pixels == MAP_FAILED) return false;
    memset(pixels, 0, size);
    munmap(pixels, size);
    handles[0] = b->handle;
    if (drmModeAddFB2(fd, 3840, 2160, DRM_FORMAT_XRGB8888, handles, pitches, offsets, &b->fb, 0) ||
        !capture_baseline(b) || !apply(b, true)) return false;

    // Run exactly the player's checks, including AMD test-only DV submission.
    struct ve_scanout *test = ve_scanout_open(fd);
    if (!test) {
        fprintf(stderr, "TV-led validation failed at %s\n", ve_scanout_error());
        return false;
    }
    return ve_scanout_close(test);
}

static bool deactivate(struct baseline *b, bool revoked) {
    bool ok = !b->active || (!revoked && apply(b, false));
    if (b->gamma_blob) drmModeDestroyPropertyBlob(b->fd, b->gamma_blob);
    if (b->mode_blob) drmModeDestroyPropertyBlob(b->fd, b->mode_blob);
    if (b->fb) drmModeCloseFB(b->fd, b->fb);
    if (b->handle) drmModeDestroyDumbBuffer(b->fd, b->handle);
    return ok;
}

struct offer {
    struct wp_drm_lease_connector_v1 *proxy;
    uint32_t connector;
    bool complete;
};

struct device {
    struct wp_drm_lease_device_v1 *proxy;
    struct offer offers[32];
    uint32_t global;
    int fd;
    bool released;
};

struct broker {
    struct wl_display *display;
    struct wl_registry *registry;
    struct wp_drm_lease_v1 *request;
    struct device devices[16];
    struct baseline kms;
    bool revoked;
};

static void offer_text(void *data, struct wp_drm_lease_connector_v1 *proxy,
                       const char *text) {}
static void offer_id(void *data, struct wp_drm_lease_connector_v1 *proxy, uint32_t id) {
    ((struct offer *)data)->connector = id;
}
static void offer_done(void *data, struct wp_drm_lease_connector_v1 *proxy) {
    ((struct offer *)data)->complete = true;
}
static void withdrawn(void *data, struct wp_drm_lease_connector_v1 *proxy) {
    wp_drm_lease_connector_v1_destroy(proxy);
    *(struct offer *)data = (struct offer){0};
}

static const struct wp_drm_lease_connector_v1_listener connector_listener = {
    .name = offer_text, .description = offer_text, .connector_id = offer_id,
    .done = offer_done, .withdrawn = withdrawn,
};

static void device_fd(void *data, struct wp_drm_lease_device_v1 *proxy, int fd) {
    struct device *device = data;
    if (device->released || device->fd >= 0 || fcntl(fd, F_SETFD, FD_CLOEXEC) < 0)
        close(fd);
    else
        device->fd = fd;
}
static void connector_offer(void *data, struct wp_drm_lease_device_v1 *proxy,
                            struct wp_drm_lease_connector_v1 *connector) {
    struct device *d = data;
    for (size_t i = 0; !d->released && i < sizeof(d->offers)/sizeof(*d->offers); i++) {
        struct offer *offer = &d->offers[i];
        if (offer->proxy) continue;
        offer->proxy = connector;
        wp_drm_lease_connector_v1_add_listener(connector, &connector_listener, offer);
        return;
    }
    wp_drm_lease_connector_v1_destroy(connector);
}
static void device_done(void *data, struct wp_drm_lease_device_v1 *proxy) {}
static void released(void *data, struct wp_drm_lease_device_v1 *proxy) {
    wp_drm_lease_device_v1_destroy(proxy);
    ((struct device *)data)->proxy = NULL;
}
static const struct wp_drm_lease_device_v1_listener device_listener = {
    .drm_fd = device_fd, .connector = connector_offer, .done = device_done,
    .released = released,
};

static void release_device(struct device *d) {
    if (!d->proxy || d->released) return;
    d->released = true;
    for (size_t i = 0; i < sizeof(d->offers)/sizeof(*d->offers); i++)
        if (d->offers[i].proxy) withdrawn(&d->offers[i], d->offers[i].proxy);
    if (d->fd >= 0) close(d->fd);
    d->fd = -1;
    wp_drm_lease_device_v1_release(d->proxy);
}

static void global(void *data, struct wl_registry *registry, uint32_t name,
                   const char *interface, uint32_t version) {
    if (strcmp(interface, wp_drm_lease_device_v1_interface.name)) return;
    struct broker *b = data;
    for (size_t i = 0; i < sizeof(b->devices)/sizeof(*b->devices); i++) {
        struct device *d = &b->devices[i];
        if (d->proxy || d->released) continue;
        d->global = name;
        d->fd = -1;
        d->proxy = wl_registry_bind(registry, name, &wp_drm_lease_device_v1_interface, 1);
        if (d->proxy) wp_drm_lease_device_v1_add_listener(d->proxy, &device_listener, d);
        return;
    }
}
static void removed(void *data, struct wl_registry *registry, uint32_t name) {
    struct broker *b = data;
    for (size_t i = 0; i < sizeof(b->devices)/sizeof(*b->devices); i++)
        if (b->devices[i].global == name) release_device(&b->devices[i]);
}
static const struct wl_registry_listener registry_listener = {
    .global = global, .global_remove = removed,
};

static void granted(void *data, struct wp_drm_lease_v1 *lease, int fd) {
    struct broker *b = data;
    if (fcntl(fd, F_SETFD, FD_CLOEXEC) < 0) {
        close(fd);
        b->revoked = true;
    } else {
        b->kms.fd = fd;
    }
}
static void finished(void *data, struct wp_drm_lease_v1 *lease) {
    ((struct broker *)data)->revoked = true;
}
static const struct wp_drm_lease_v1_listener lease_listener = {
    .lease_fd = granted, .finished = finished,
};

static struct device *find_tv(struct broker *b, const char *name, struct target *tv) {
    b->display = wl_display_connect(NULL);
    if (!b->display) return NULL;
    b->registry = wl_display_get_registry(b->display);
    if (!b->registry) return NULL;
    wl_registry_add_listener(b->registry, &registry_listener, b);
    if (wl_display_roundtrip(b->display) < 0 || wl_display_roundtrip(b->display) < 0)
        return NULL;
    struct device *match = NULL;
    for (size_t i = 0; i < sizeof(b->devices)/sizeof(*b->devices); i++) {
        struct device *d = &b->devices[i];
        if (!d->proxy || d->released || d->fd < 0 || !amd(d->fd) ||
            drmSetClientCap(d->fd, DRM_CLIENT_CAP_ATOMIC, 1)) continue;
        drmModeResPtr resources = drmModeGetResources(d->fd);
        if (!resources) continue;
        for (int j = 0; j < resources->count_connectors; j++) {
            if (!inspect_tv(d->fd, name, resources->connectors[j], tv)) continue;
            if (match) {
                drmModeFreeResources(resources);
                return NULL;
            }
            match = d;
        }
        drmModeFreeResources(resources);
    }
    return match;
}

static bool dispatch(struct broker *b) {
    struct timespec delay = {.tv_nsec = 100000000};
    return wl_display_dispatch_timeout(b->display, &delay) >= 0 || errno == EINTR;
}

static bool acquire(struct broker *b, struct device *d, uint32_t connector) {
    int64_t deadline = monotonic_ms() + 8000;
    while (!stopped && !b->revoked && !d->released && monotonic_ms() < deadline) {
        if (b->kms.fd >= 0) return true;
        for (size_t i = 0; !b->request && i < sizeof(d->offers)/sizeof(*d->offers); i++) {
            struct offer *offer = &d->offers[i];
            if (!offer->complete || offer->connector != connector) continue;
            struct wp_drm_lease_request_v1 *req =
                wp_drm_lease_device_v1_create_lease_request(d->proxy);
            if (!req) return false;
            wp_drm_lease_request_v1_request_connector(req, offer->proxy);
            b->request = wp_drm_lease_request_v1_submit(req);
            if (!b->request) return false;
            wp_drm_lease_v1_add_listener(b->request, &lease_listener, b);
        }
        if (!dispatch(b)) return false;
    }
    return false;
}

static void disconnect_broker(struct broker *b) {
    if (!b->display) return;
    // Closing the last fd removes the kernel lessee ID. Give the compositor
    // time to process destroy and revoke that ID before dropping our fd.
    if (b->request) wp_drm_lease_v1_destroy(b->request);
    if (b->registry) wl_registry_destroy(b->registry);
    for (size_t i = 0; i < sizeof(b->devices)/sizeof(*b->devices); i++)
        release_device(&b->devices[i]);
    wl_display_roundtrip(b->display);
    if (b->kms.fd >= 0) close(b->kms.fd);
    for (size_t i = 0; i < sizeof(b->devices)/sizeof(*b->devices); i++)
        if (b->devices[i].proxy) wp_drm_lease_device_v1_destroy(b->devices[i].proxy);
    wl_display_disconnect(b->display);
}

static int supervise(struct broker *b, char **argv) {
    pid_t parent = getpid(), child = fork();
    if (child < 0) return 1;
    if (!child) {
        signal(SIGINT, SIG_DFL);
        signal(SIGTERM, SIG_DFL);
        signal(SIGHUP, SIG_DFL);
        if (prctl(PR_SET_PDEATHSIG, SIGTERM) || getppid() != parent) _exit(125);
        int fd = fcntl(b->kms.fd, F_DUPFD, 3);
        char value[32];
        snprintf(value, sizeof(value), "%d", fd);
        if (fd < 0 || setenv("VE_DRM_LEASE_FD", value, 1)) _exit(125);
        execvp(argv[0], argv);
        _exit(127);
    }
    bool terminating = false;
    int64_t deadline = 0;
    for (;;) {
        int status;
        pid_t result = waitpid(child, &status, WNOHANG);
        if (result == child)
            return WIFEXITED(status) ? WEXITSTATUS(status) : 128 + WTERMSIG(status);
        if (result < 0 && errno != EINTR) return 1;
        if (terminating) {
            if (monotonic_ms() >= deadline) kill(child, SIGKILL);
            usleep(100000);
        } else if (stopped || b->revoked || !dispatch(b)) {
            kill(child, SIGTERM);
            terminating = true;
            deadline = monotonic_ms() + 5000;
        }
    }
}

int main(int argc, char **argv) {
    bool check = argc == 3 && !strcmp(argv[1], "--check");
    if (argc < 3 || (!check && argv[1][0] == '-')) {
        fputs("Usage: lease --check HDMI-1 | lease HDMI-1 command [args...]\n", stderr);
        return 2;
    }
    const char *name = argv[check ? 2 : 1];
    struct sigaction action = {.sa_handler = stop};
    sigemptyset(&action.sa_mask);
    sigaction(SIGTERM, &action, NULL);
    sigaction(SIGINT, &action, NULL);
    sigaction(SIGHUP, &action, NULL);
    if (prctl(PR_SET_PDEATHSIG, SIGTERM)) return 1;
    struct broker b = {.kms.fd = -1};
    struct target tv = {0};
    struct device *d = find_tv(&b, name, &tv);
    int status = 1;
    if (!d || stopped) {
        fputs("No eligible Wayland lease device with the patched AMD driver and LG TV\n", stderr);
    } else if (check) {
        puts("LG and AMD TV-led property detected. Lease and scanout untested.");
        status = 0;
    } else if (!acquire(&b, d, tv.connector)) {
        fputs("Compositor did not grant the requested TV lease\n", stderr);
    } else if (!activate(&b.kms, &tv, name)) {
        fputs("Could not activate a validated UHD lease\n", stderr);
    } else if (!stopped) {
        status = supervise(&b, &argv[2]);
    }
    if (!deactivate(&b.kms, b.revoked)) {
        fputs("TV lease revoked or failed to return to its inactive state\n", stderr);
        status = 1;
    }
    disconnect_broker(&b);
    return status;
}
