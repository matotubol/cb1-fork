// SPDX-License-Identifier: GPL-2.0-or-later
// AMD CB1 standard-DV transport. Only the leased HDMI connector, CRTC and
// primary plane are eligible. The patched driver validates the complete
// wire path, including any hidden planes, and owns the Dolby VSIF.
#include "scanout.h"
#include "edid.h"
#include "../../../platform/linux/lease-objects.h"
#include <drm_fourcc.h>
#include <fcntl.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <unistd.h>
#include <xf86drm.h>
#include <xf86drmMode.h>

enum { WIDTH = 3840, HEIGHT = 2160 };
enum object { HDMI, CRTC, PLANE, OBJECTS };
static const uint32_t types[] = {
    DRM_MODE_OBJECT_CONNECTOR, DRM_MODE_OBJECT_CRTC, DRM_MODE_OBJECT_PLANE,
};

struct buffer {
    uint32_t handle, pitch, id;
    uint64_t size;
    uint8_t *map;
};

struct field {
    enum object object;
    uint32_t property;
    uint64_t before, during;
};

struct ve_scanout {
    int fd;
    uint32_t ids[OBJECTS], format;
    struct leased_objects lease;
    struct buffer buffers[2];
    struct buffer *front;
    struct field fields[64];
    size_t count;
    struct field *fb;
    bool high_refresh;
    uint32_t refresh_millihz;
    uint64_t first_ns, last_ns;
    uint32_t intervals, millifps;
};

static _Thread_local const char *failure;

const char *ve_scanout_error(void) {
    return failure ? failure : "No scanout error";
}

static bool reject(const char *reason) {
    failure = reason;
    return false;
}

static bool eligible_sink(int fd, uint32_t id, bool high_refresh) {
    drmModePropertyBlobPtr blob = drmModeGetPropertyBlob(fd, id);
    if (!blob) return false;
    struct sink sink;
    bool ok = parse_edid(blob->data, blob->length, &sink) && sink.lg &&
              sink.standard && (sink.dv_version == 1 || sink.dv_version == 2) &&
              (!high_refresh || sink.dv_2160p60);
    drmModeFreePropertyBlob(blob);
    return ok;
}

static bool listed(const uint32_t *ids, int count, uint32_t id) {
    for (int i = 0; i < count; i++) if (ids[i] == id) return true;
    return false;
}

static bool select_objects(struct ve_scanout *s) {
    drmVersionPtr driver = drmGetVersion(s->fd);
    bool amd = driver && driver->name && !strcmp(driver->name, "amdgpu");
    if (driver) drmFreeVersion(driver);
    if (!amd) return reject("Expected an AMDGPU lease");
    if (!lease_objects(s->fd, &s->lease))
        return reject("Expected one leased HDMI, CRTC, primary and optional idle cursor");
    s->ids[HDMI] = s->lease.connector;
    s->ids[CRTC] = s->lease.crtc;
    s->ids[PLANE] = s->lease.primary;

    drmModeConnectorPtr conn = drmModeGetConnectorCurrent(s->fd, s->ids[HDMI]);
    bool hdmi = conn && conn->connection == DRM_MODE_CONNECTED &&
                conn->connector_type == DRM_MODE_CONNECTOR_HDMIA;
    if (conn) drmModeFreeConnector(conn);
    if (!hdmi) return reject("Connected native HDMI-A required");
    drmModeCrtcPtr crtc = drmModeGetCrtc(s->fd, s->ids[CRTC]);
    bool uhd = crtc && crtc->mode_valid && eligible_mode(&crtc->mode);
    if (uhd) {
        s->high_refresh = crtc->mode.clock > 297000;
        uint64_t pixels = (uint64_t)crtc->mode.htotal * crtc->mode.vtotal;
        if (pixels) s->refresh_millihz = (crtc->mode.clock * 1000000ULL + pixels / 2) / pixels;
    }
    if (crtc) drmModeFreeCrtc(crtc);
    if (!uhd) return reject("Active 3840x2160p23.976/24/25/29.97/30/50/59.94/60 mode required");

    drmModePlanePtr plane = drmModeGetPlane(s->fd, s->ids[PLANE]);
    if (plane && plane->crtc_id == s->ids[CRTC]) {
        if (listed(plane->formats, plane->count_formats, DRM_FORMAT_XBGR8888))
            s->format = DRM_FORMAT_XBGR8888;
        else if (listed(plane->formats, plane->count_formats, DRM_FORMAT_XRGB8888))
            s->format = DRM_FORMAT_XRGB8888;
    }
    if (plane) drmModeFreePlane(plane);
    return s->format || reject("Active plane lacks a supported RGB8 format");
}

enum check { EQUAL, ROUTE, NONZERO, EDID, BASELINE, ENABLE_DV, ASSIGN, ENUM_VALUE };
struct requirement {
    enum object object;
    const char *name;
    enum check action;
    uint64_t value;
    const char *label;
    bool optional;
};

// Snapshot and restore only scalar properties. Refuse non-neutral transforms
// and competing metadata instead of trying to take ownership of their blobs.
static const struct requirement rules[] = {
    { HDMI, "EDID", EDID, 0, NULL, false },
    { HDMI, "CRTC_ID", ROUTE, 0, NULL, false },
    { HDMI, "DVBRIDGE_DV_STANDARD_LAB", ENABLE_DV, 1, NULL, false },
    { HDMI, "max bpc", ASSIGN, 8, NULL, false },
    { HDMI, "Broadcast RGB", ENUM_VALUE, 0, "Full", false },
    { HDMI, "Colorspace", ENUM_VALUE, 0, "Default", false },
    { HDMI, "color format", ENUM_VALUE, 0, "RGB", true },
    { HDMI, "HDR_OUTPUT_METADATA", EQUAL, 0, NULL, false },
    { HDMI, "HDR10PLUS_METADATA", EQUAL, 0, NULL, true },
    { HDMI, "DVBRIDGE_HDR10_DEEP_COLOR", EQUAL, 0, NULL, true },
    { HDMI, "CB1_LLDV_FORMAT", EQUAL, 0, NULL, true },
    { HDMI, "CB1_SDR_BT2020_DEEP_COLOR", EQUAL, 0, NULL, true },
    { HDMI, "CB1_SDR_HDMI_FORMAT", EQUAL, 0, NULL, true },
    { CRTC, "MODE_ID", NONZERO, 0, NULL, false },
    { CRTC, "ACTIVE", EQUAL, 1, NULL, false },
    { CRTC, "VRR_ENABLED", EQUAL, 0, NULL, true },
    { CRTC, "CTM", EQUAL, 0, NULL, true },
    { CRTC, "GAMMA_LUT", EQUAL, 0, NULL, true },
    { CRTC, "DEGAMMA_LUT", EQUAL, 0, NULL, true },
    { PLANE, "type", EQUAL, DRM_PLANE_TYPE_PRIMARY, NULL, false },
    { PLANE, "CRTC_ID", ROUTE, 0, NULL, false },
    { PLANE, "FB_ID", BASELINE, 0, NULL, false },
    { PLANE, "SRC_X", EQUAL, 0, NULL, false },
    { PLANE, "SRC_Y", EQUAL, 0, NULL, false },
    { PLANE, "SRC_W", EQUAL, WIDTH << 16, NULL, false },
    { PLANE, "SRC_H", EQUAL, HEIGHT << 16, NULL, false },
    { PLANE, "CRTC_X", EQUAL, 0, NULL, false },
    { PLANE, "CRTC_Y", EQUAL, 0, NULL, false },
    { PLANE, "CRTC_W", EQUAL, WIDTH, NULL, false },
    { PLANE, "CRTC_H", EQUAL, HEIGHT, NULL, false },
    { PLANE, "rotation", EQUAL, DRM_MODE_ROTATE_0, NULL, true },
    { PLANE, "alpha", EQUAL, 65535, NULL, true },
    { PLANE, "COLOR_PIPELINE", EQUAL, 0, NULL, true },
    { PLANE, "pixel blend mode", ENUM_VALUE, 0, "None", true },
};
#define LENGTH(a) (sizeof(a)/sizeof((a)[0]))

static bool inspect(struct ve_scanout *s, struct field *f, drmModePropertyPtr prop,
                    const struct requirement *rule) {
    switch (rule->action) {
    case EQUAL: return f->before == rule->value;
    case ROUTE: return f->before == s->ids[CRTC];
    case NONZERO: return f->before != 0;
    case EDID: return eligible_sink(s->fd, f->before, s->high_refresh);
    case BASELINE:
        if (!f->before) return false;
        s->fb = f;
        return true;
    case ENABLE_DV:
        if (f->before || !(prop->flags & DRM_MODE_PROP_ATOMIC)) return false;
        f->during = rule->value;
        return true;
    case ASSIGN:
        f->during = rule->value;
        return true;
    case ENUM_VALUE:
        for (int i = 0; i < prop->count_enums; i++) {
            if (strcmp(prop->enums[i].name, rule->label)) continue;
            f->during = prop->enums[i].value;
            return true;
        }
    }
    return false;
}

static bool capture(struct ve_scanout *s, enum object object) {
    drmModeObjectPropertiesPtr props =
        drmModeObjectGetProperties(s->fd, s->ids[object], types[object]);
    if (!props) return reject("Unable to read DRM properties");
    bool seen[LENGTH(rules)] = {0};
    bool ok = true;
    for (uint32_t i = 0; ok && i < props->count_props; i++) {
        drmModePropertyPtr p = drmModeGetProperty(s->fd, props->props[i]);
        if (!p) {
            ok = reject("Unreadable DRM property");
            break;
        }
        uint64_t value = props->prop_values[i];
        struct field f = {object, p->prop_id, value, value};
        const struct requirement *rule = NULL;
        for (size_t j = 0; j < LENGTH(rules); j++) {
            if (rules[j].object != object || strcmp(rules[j].name, p->name)) continue;
            rule = &rules[j];
            if (seen[j]) ok = reject("Duplicate DRM property");
            seen[j] = true;
            break;
        }
        bool blob = (p->flags & DRM_MODE_PROP_BLOB) && !(p->flags & DRM_MODE_PROP_IMMUTABLE);
        if (!rule && blob && value) ok = reject("Foreign DRM metadata or color LUT");
        if (ok && (rule || blob)) {
            if (s->count >= LENGTH(s->fields)) {
                ok = reject("Too many DRM guard properties");
            } else {
                struct field *saved = &s->fields[s->count++];
                *saved = f;
                if (rule && !inspect(s, saved, p, rule))
                    ok = reject(rule->name);
            }
        }
        drmModeFreeProperty(p);
    }
    drmModeFreeObjectProperties(props);
    if (!ok) return false;
    for (size_t j = 0; j < LENGTH(rules); j++)
        if (rules[j].object == object && !rules[j].optional && !seen[j])
            return reject(rules[j].name);
    return true;
}

// DRM resources lists only framebuffers that this file description owns.
// Refuse to replace a borrowed compositor buffer whose ID could disappear.
static bool owns_baseline(struct ve_scanout *s) {
    drmModeResPtr res = drmModeGetResources(s->fd);
    bool ok = res && s->fb && listed(res->fbs, res->count_fbs, s->fb->before);
    if (res) drmModeFreeResources(res);
    return ok;
}

static uint64_t value_for(const struct ve_scanout *s, const struct field *field,
                          const struct buffer *buffer) {
    if (!buffer) return field->before;
    return field == s->fb ? buffer->id : field->during;
}

static bool unchanged(struct ve_scanout *s) {
    if (!lease_contains(s->fd, &s->lease) || !owns_baseline(s))
        return reject("Lease or baseline framebuffer lost");
    for (int object = 0; object < OBJECTS; object++) {
        drmModeObjectPropertiesPtr props =
            drmModeObjectGetProperties(s->fd, s->ids[object], types[object]);
        if (!props) return reject("Cannot verify current DRM state");
        bool matches = true;
        for (size_t j = 0; matches && j < s->count; j++) {
            const struct field *field = &s->fields[j];
            if (field->object != (enum object)object) continue;
            uint32_t i = 0;
            while (i < props->count_props && props->props[i] != field->property) i++;
            matches = i < props->count_props &&
                      props->prop_values[i] == value_for(s, field, s->front);
        }
        drmModeFreeObjectProperties(props);
        if (!matches) return reject("Leased DRM state changed outside VideoEngine");
    }
    return true;
}

static bool allocate_buffer(struct ve_scanout *s, struct buffer *b) {
    uint64_t offset = 0;
    if (drmModeCreateDumbBuffer(s->fd, WIDTH, HEIGHT, 32, 0,
                                &b->handle, &b->pitch, &b->size) ||
        b->pitch < 4 * WIDTH || b->size < (uint64_t)b->pitch * HEIGHT ||
        drmModeMapDumbBuffer(s->fd, b->handle, &offset))
        return reject("Cannot allocate UHD DRM buffer");
    void *map = mmap(NULL, b->size, PROT_WRITE, MAP_SHARED, s->fd, offset);
    if (map == MAP_FAILED) return reject("Cannot map DRM buffer");
    b->map = map;
    uint32_t handles[4] = {b->handle}, strides[4] = {b->pitch}, offsets[4] = {0};
    if (drmModeAddFB2(s->fd, WIDTH, HEIGHT, s->format, handles, strides, offsets, &b->id, 0))
        return reject("Cannot register RGB8 framebuffer");
    return true;
}

static void copy_row(uint8_t *dst, const uint8_t *src, size_t width, uint32_t format) {
    if (format == DRM_FORMAT_XBGR8888) {
        memcpy(dst, src, width * 4);
        return;
    }
    for (size_t i = 0; i < width * 4; i += 4) {
        dst[i] = src[i+2];
        dst[i+1] = src[i+1];
        dst[i+2] = src[i];
        dst[i+3] = src[i+3];
    }
}

// Use the kernel refresh timestamp after the blocking flip, independent
// of reader polls or control-window redraws. Long gaps (pause, seek or
// link negotiation) start a new measurement rather than lowering the rate.
static void sample_flip(struct ve_scanout *s) {
    uint64_t sequence, ns;
    if (drmCrtcGetSequence(s->fd, s->ids[CRTC], &sequence, &ns)) {
        s->last_ns = s->millifps = 0;
        return;
    }
    if (!s->last_ns || ns <= s->last_ns || ns - s->last_ns > 250000000) {
        s->first_ns = ns;
        s->intervals = s->millifps = 0;
    } else {
        s->intervals++;
        uint64_t span = ns - s->first_ns;
        if (span >= 2000000000) {
            s->millifps = (1000000000000ULL * s->intervals + span / 2) / span;
            s->first_ns = ns;
            s->intervals = 0;
        }
    }
    s->last_ns = ns;
}

uint32_t ve_scanout_millifps(const struct ve_scanout *s) {
    return s->millifps;
}

static bool submit(struct ve_scanout *s, struct buffer *next, bool test_only) {
    if (!unchanged(s)) return false;
    drmModeAtomicReqPtr req = drmModeAtomicAlloc();
    if (!req) return reject("Cannot allocate DRM transaction");
    bool ok = true;
    for (size_t i = 0; i < s->count; i++) {
        const struct field *field = &s->fields[i];
        uint64_t value = value_for(s, field, next);
        if (value == value_for(s, field, s->front)) continue;
        if (drmModeAtomicAddProperty(req, s->ids[field->object], field->property, value) < 0) {
            ok = reject("Cannot stage DRM transport");
            break;
        }
    }

    // The AMD CB1 driver requires a link modeset on entry/exit. Never set
    // MODE_ID, ACTIVE, connector/plane routing or timing. Flips are blocking
    // and may not modeset. The same request is checked before each submission.
    uint32_t flags = (!s->front || !next) ? DRM_MODE_ATOMIC_ALLOW_MODESET : 0;
    if (ok && drmModeAtomicCommit(s->fd, req, flags | DRM_MODE_ATOMIC_TEST_ONLY, NULL))
        ok = reject("Driver rejected atomic TV-led validation");
    if (ok && !test_only) {
        if (drmModeAtomicCommit(s->fd, req, flags, NULL)) {
            ok = reject("Atomic TV-led submission failed");
        } else {
            s->front = next;
            ok = unchanged(s);
            if (ok && next) sample_flip(s);
        }
    }
    drmModeAtomicFree(req);
    return ok;
}

struct ve_scanout *ve_scanout_open(int lease_fd) {
    failure = NULL;
    if (lease_fd < 3 || (fcntl(lease_fd, F_GETFL) & O_ACCMODE) != O_RDWR) {
        reject("Expected an open read/write DRM lease descriptor");
        return NULL;
    }
    struct ve_scanout *s = calloc(1, sizeof(*s));
    if (!s) {
        reject("Cannot allocate scanout state");
        return NULL;
    }
    s->fd = fcntl(lease_fd, F_DUPFD_CLOEXEC, 3);
    if (s->fd < 0) {
        reject("Cannot duplicate DRM lease");
        free(s);
        return NULL;
    }
    if (!select_objects(s) || !capture(s, HDMI) || !capture(s, CRTC) || !capture(s, PLANE))
        goto fail;
    if (!owns_baseline(s)) {
        reject("Lease must own and retain the current primary framebuffer");
        goto fail;
    }
    for (size_t i = 0; i < LENGTH(s->buffers); i++)
        if (!allocate_buffer(s, &s->buffers[i]) || !submit(s, &s->buffers[i], true))
            goto fail;
    return s;
fail:
    ve_scanout_close(s);
    return NULL;
}

int ve_scanout_export(struct ve_scanout *s, unsigned index, uint32_t *format, uint32_t *pitch) {
    if (!s || index >= LENGTH(s->buffers)) return -1;
    struct buffer *buffer = &s->buffers[index];
    int fd;
    if (drmPrimeHandleToFD(s->fd, buffer->handle, DRM_CLOEXEC | DRM_RDWR, &fd)) return -1;
    *format = s->format;
    *pitch = buffer->pitch;
    return fd;
}

bool ve_scanout_flip(struct ve_scanout *s, unsigned index) {
    if (!s || index >= LENGTH(s->buffers) || &s->buffers[index] == s->front)
        return reject("Expected an idle TV buffer");
    return submit(s, &s->buffers[index], false);
}

bool ve_scanout_present(struct ve_scanout *s, const uint8_t *rgba, bool bottom_up) {
    if (!s || !rgba) return reject("Missing TV-led frame");
    struct buffer *next = s->front == &s->buffers[0] ? &s->buffers[1] : &s->buffers[0];
    for (size_t y = 0; y < HEIGHT; y++) {
        const uint8_t *src = rgba + (bottom_up ? HEIGHT-1-y : y) * WIDTH * 4;
        copy_row(next->map + y * next->pitch, src, WIDTH, s->format);
    }
    return submit(s, next, false);
}

bool ve_scanout_close(struct ve_scanout *s) {
    if (!s) return true;
    bool ok = !s->front || submit(s, NULL, false);
    for (size_t i = 0; i < LENGTH(s->buffers); i++) {
        struct buffer *b = &s->buffers[i];
        // CLOSEFB, unlike RMFB, never disables an active plane. If the lease
        // was revoked the lessor is responsible for recovering its output.
        if (b->id && drmModeCloseFB(s->fd, b->id) && ok)
            ok = reject("Cannot release scanout framebuffer");
        if (b->map) munmap(b->map, b->size);
        if (b->handle) drmModeDestroyDumbBuffer(s->fd, b->handle);
    }
    close(s->fd);
    free(s);
    return ok;
}

uint32_t ve_scanout_millihz(const struct ve_scanout *s) { return s->refresh_millihz; }
