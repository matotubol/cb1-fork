// SPDX-License-Identifier: GPL-2.0-or-later
// Fake DRM file backed by anonymous RAM. No libdrm symbols are linked.
#define _GNU_SOURCE
#include <assert.h>
#include <stdio.h>
#include "../src/scanout.c"

static drmVersion driver = {.name = "amdgpu"};
static uint32_t ids[] = {11, 12, 13, 14}, baseline = 90, fmt = DRM_FORMAT_XBGR8888;
static drmModeRes resources = {
    .count_connectors = 1, .connectors = &ids[HDMI],
    .count_crtcs = 1, .crtcs = &ids[CRTC], .count_fbs = 1, .fbs = &baseline,
};
static drmModePlaneRes planes = {.count_planes = 1, .planes = &ids[PLANE]};
static drmModePlane cursor;
static drmModePlane plane = {.formats = &fmt, .count_formats = 1, .crtc_id = 12};
static drmModeConnector connector = {
    .connection = DRM_MODE_CONNECTED, .connector_type = DRM_MODE_CONNECTOR_HDMIA,
};
static drmModeCrtc crtc = {.mode_valid = 1, .mode = {
    .hdisplay = WIDTH, .hsync_start = 4016, .hsync_end = 4104, .htotal = 4400,
    .vdisplay = HEIGHT, .vsync_start = 2168, .vsync_end = 2178, .vtotal = 2250,
    .clock = 594000, .flags = DRM_MODE_FLAG_PHSYNC | DRM_MODE_FLAG_PVSYNC,
}};
static uint8_t edid[256] = {
    0,255,255,255,255,255,255,0, [126]=1,
    [128]=2,3,16,0, 0xeb,1,0x46,0xd0,0,0x48,0x22,0x7e,0x86,0x60,0x5e,0x96,
};
static drmModePropertyBlobRes blob = {.length = sizeof(edid), .data = edid};
static void checksum(uint8_t *block) {
    block[127] = 0;
    for (int i = 0; i < 127; i++) block[127] -= block[i];
}

static int lease_count = 3, open_buffers, tests, commits;
static bool fail_test, fail_commit, allow_baseline;
static uint64_t state[LENGTH(rules)];
static size_t index_of(const char *name) {
    for (size_t i = 0; i < LENGTH(rules); i++)
        if (!strcmp(rules[i].name, name)) return i;
    abort();
}

static uint64_t vblank_ns;
int drmCrtcGetSequence(int fd, uint32_t crtc_id, uint64_t *seq, uint64_t *ns) {
    *ns = vblank_ns;
    *seq = 0;
    return 0;
}
drmVersionPtr drmGetVersion(int fd) { return &driver; }
void drmFreeVersion(drmVersionPtr ptr) {}
void drmFree(void *p) { free(p); }
drmModeObjectListPtr drmModeGetLease(int fd) {
    drmModeObjectListPtr result = calloc(1, sizeof(*result) + sizeof(ids));
    result->count = lease_count;
    memcpy(result->objects, ids, sizeof(ids));
    return result;
}
int drmSetClientCap(int fd, uint64_t cap, uint64_t v) {
    assert(cap == DRM_CLIENT_CAP_ATOMIC && v == 1 && (lease_count == 3 || lease_count == 4));
    return 0;
}
drmModeResPtr drmModeGetResources(int fd) { return &resources; }
void drmModeFreeResources(drmModeResPtr p) {}
drmModePlaneResPtr drmModeGetPlaneResources(int fd) { return &planes; }
void drmModeFreePlaneResources(drmModePlaneResPtr p) {}
drmModeConnectorPtr drmModeGetConnectorCurrent(int fd, uint32_t id) { return &connector; }
void drmModeFreeConnector(drmModeConnectorPtr p) {}
drmModeCrtcPtr drmModeGetCrtc(int fd, uint32_t id) { return &crtc; }
void drmModeFreeCrtc(drmModeCrtcPtr p) {}
drmModePlanePtr drmModeGetPlane(int fd, uint32_t id) { return id == ids[3] ? &cursor : &plane; }
void drmModeFreePlane(drmModePlanePtr p) {}
static struct drm_color_lut gamma_table[] = {{0}, {65535,65535,65535,0}};
static drmModePropertyBlobRes lut = {.length = sizeof(gamma_table), .data = gamma_table};
drmModePropertyBlobPtr drmModeGetPropertyBlob(int fd, uint32_t id) {
    if (id == 43) return &lut;
    return id == 42 ? &blob : NULL;
}
void drmModeFreePropertyBlob(drmModePropertyBlobPtr p) {}
drmModeObjectPropertiesPtr drmModeObjectGetProperties(int fd, uint32_t id, uint32_t type) {
    static uint32_t props[LENGTH(rules)];
    static uint64_t values[LENGTH(rules)];
    static drmModeObjectProperties result;
    result = (drmModeObjectProperties){.props=props, .prop_values=values};
    if (id == ids[3]) {
        props[0] = index_of("type")+1;
        values[0] = DRM_PLANE_TYPE_CURSOR;
        result.count_props = 1;
        return &result;
    }
    for (size_t i = 0; i < LENGTH(rules); i++) {
        if (ids[rules[i].object] != id) continue;
        assert(types[rules[i].object] == type);
        props[result.count_props] = i+1;
        values[result.count_props++] = state[i];
    }
    return &result;
}
void drmModeFreeObjectProperties(drmModeObjectPropertiesPtr p) {}
drmModePropertyPtr drmModeGetProperty(int fd, uint32_t id) {
    const struct requirement *rule = &rules[id-1];
    static struct drm_mode_property_enum entry;
    static drmModePropertyRes p;
    p = (drmModePropertyRes){.prop_id=id, .flags=DRM_MODE_PROP_ATOMIC};
    strcpy(p.name, rule->name);
    if (rule->label) {
        strcpy(entry.name, rule->label);
        entry.value = 2;
        p.count_enums = 1;
        p.enums = &entry;
    }
    return &p;
}
void drmModeFreeProperty(drmModePropertyPtr p) {}

enum { STRIDE = WIDTH*4+64, BYTES = (HEIGHT*STRIDE + 4095) & ~4095 };
int drmModeCreateDumbBuffer(int fd, uint32_t w, uint32_t h, uint32_t bpp,
                            uint32_t flags, uint32_t *handle, uint32_t *pitch,
                            uint64_t *size) {
    assert(w == WIDTH && h == HEIGHT && bpp == 32 && !flags);
    *pitch = STRIDE;
    *size = BYTES;
    *handle = ++open_buffers;
    return 0;
}
int drmModeMapDumbBuffer(int fd, uint32_t handle, uint64_t *offset) {
    *offset = (handle-1)*BYTES;
    return 0;
}
int drmPrimeHandleToFD(int fd, uint32_t handle, uint32_t flags, int *out) {
    assert(flags == (DRM_CLOEXEC | DRM_RDWR));
    *out = dup(fd);
    return *out < 0 ? -1 : 0;
}
int drmModeDestroyDumbBuffer(int fd, uint32_t handle) { open_buffers--; return 0; }
int drmModeAddFB2(int fd, uint32_t w, uint32_t h, uint32_t format,
                  const uint32_t handles[4], const uint32_t pitches[4],
                  const uint32_t offsets[4], uint32_t *id, uint32_t flags) {
    assert(format == fmt && pitches[0] == STRIDE);
    *id = 100+handles[0];
    return 0;
}
int drmModeCloseFB(int fd, uint32_t id) { assert(id > 100); return 0; }

struct _drmModeAtomicReq { uint64_t pending[LENGTH(rules)]; bool tested; };
drmModeAtomicReqPtr drmModeAtomicAlloc(void) {
    drmModeAtomicReqPtr req = calloc(1, sizeof(*req));
    memcpy(req->pending, state, sizeof(state));
    return req;
}
int drmModeAtomicAddProperty(drmModeAtomicReqPtr req, uint32_t id,
                             uint32_t prop, uint64_t value) {
    const struct requirement *r = &rules[prop-1];
    assert(allow_baseline || r->action == BASELINE || r->action == ENABLE_DV ||
           r->action == ASSIGN || r->action == ENUM_VALUE);
    assert(id == ids[r->object]);
    req->pending[prop-1] = value;
    return 1;
}
int drmModeAtomicCommit(int fd, const drmModeAtomicReqPtr req, uint32_t flags, void *data) {
    size_t dv = index_of("DVBRIDGE_DV_STANDARD_LAB");
    assert(!(flags & ~(DRM_MODE_ATOMIC_TEST_ONLY | DRM_MODE_ATOMIC_ALLOW_MODESET)));
    size_t mode = index_of("MODE_ID");
    bool retrain = state[dv] != req->pending[dv] || state[mode] != req->pending[mode];
    assert(!!(flags & DRM_MODE_ATOMIC_ALLOW_MODESET) == retrain);
    if (flags & DRM_MODE_ATOMIC_TEST_ONLY) {
        tests++;
        req->tested = !fail_test;
        return fail_test ? -1 : 0;
    }
    assert(req->tested);
    if (fail_commit) return -1;
    commits++;
    memcpy(state, req->pending, sizeof(state));
    return 0;
}
void drmModeAtomicFree(drmModeAtomicReqPtr req) { free(req); }

static void initialize(void) {
    memcpy(edid+54, "\0\0\0\xfc\0LG TV SSCR2", 16);
    checksum(edid);
    checksum(edid+128);
    for (size_t i = 0; i < LENGTH(rules); i++) {
        const struct requirement *r = &rules[i];
        if (r->action == EQUAL) state[i] = r->value;
        if (r->action == ROUTE) state[i] = ids[CRTC];
        if (r->action == EDID || r->action == NONZERO) state[i] = 42;
        if (r->action == BASELINE) state[i] = baseline;
    }
    state[index_of("max bpc")] = 16;
}

int main(void) {
    initialize();
    int fd = memfd_create("mock-drm", MFD_CLOEXEC);
    assert(fd >= 3 && !ftruncate(fd, 2*BYTES));
    assert(!ve_scanout_open(-1));
    lease_count = 20;
    assert(!ve_scanout_open(fd));
    lease_count = 3;
    drmModeModeInfo mode = crtc.mode;
    mode.clock = 593407;
    assert(eligible_mode(&mode));
    mode.clock = 297000;
    mode.htotal = 5500;
    mode.hsync_start = 5116;
    mode.hsync_end = 5204;
    assert(eligible_mode(&mode));
    mode.clock = 296703;
    assert(eligible_mode(&mode));
    mode.flags |= DRM_MODE_FLAG_INTERLACE;
    assert(!eligible_mode(&mode));
    crtc.mode.clock = 1188000;
    assert(!ve_scanout_open(fd));
    crtc.mode.clock = 594000;
    edid[137] = 0x20;
    checksum(edid+128);
    assert(eligible_sink(fd, 42, false) && !eligible_sink(fd, 42, true));
    edid[137] |= 2;
    checksum(edid+128);
    assert(eligible_sink(fd, 42, true));
    edid[137] = 0x48;
    edid[139] &= ~2;
    checksum(edid+128);
    assert(!ve_scanout_open(fd));
    edid[139] |= 2;
    checksum(edid+128);
    resources.count_fbs = 0;
    assert(!ve_scanout_open(fd));
    resources.count_fbs = 1;
    const char *invalid[] = {
        "DVBRIDGE_DV_STANDARD_LAB", "HDR_OUTPUT_METADATA", "CB1_LLDV_FORMAT",
        "GAMMA_LUT", "CTM", "VRR_ENABLED", "SRC_X", "CRTC_W", "alpha",
    };
    for (size_t i = 0; i < LENGTH(invalid); i++) {
        size_t k = index_of(invalid[i]);
        state[k] ^= 1;
        assert(!ve_scanout_open(fd));
        state[k] ^= 1;
    }
    assert(!open_buffers && !tests && !commits);
    fail_test = true;
    assert(!ve_scanout_open(fd) && !open_buffers && !commits);
    fail_test = false;
    struct ve_scanout *s = ve_scanout_open(fd);
    if (!s) fprintf(stderr, "%s\n", ve_scanout_error());
    assert(s && tests == 3 && !commits && open_buffers == 2);
    vblank_ns = 1000000000;
    sample_flip(s);
    for (int i = 0; i < 48; i++) {
        vblank_ns += 41708333;
        sample_flip(s);
    }
    assert(ve_scanout_millifps(s) == 23976);
    for (int i = 0; i < 47; i++) {
        vblank_ns += (i ? 1 : 2) * 41708333ULL;
        sample_flip(s);
    }
    assert(ve_scanout_millifps(s) == 23477);
    vblank_ns += 300000000;
    sample_flip(s);
    assert(!ve_scanout_millifps(s));
    uint64_t original[LENGTH(rules)];
    memcpy(original, state, sizeof(state));
    uint8_t *pixels = calloc(HEIGHT, WIDTH*4);
    assert(pixels);
    memcpy(pixels, "abcd", 4);
    assert(ve_scanout_present(s, pixels, true));
    assert(s->front->id == 101 && commits == 1);
    uint32_t format, pitch;
    assert(ve_scanout_export(s, 2, &format, &pitch) == -1);
    int dma = ve_scanout_export(s, 1, &format, &pitch);
    assert(dma >= 0 && format == fmt && pitch == STRIDE);
    close(dma);
    assert(!ve_scanout_flip(s, 0) && !ve_scanout_flip(s, 2));
    assert(commits == 1);
    assert(!memcmp(s->front->map + (HEIGHT-1)*STRIDE, "abcd", 4));
    assert(state[index_of("DVBRIDGE_DV_STANDARD_LAB")] == 1);
    assert(state[index_of("max bpc")] == 8);
    state[index_of("ACTIVE")] = 0;
    assert(!ve_scanout_present(s, pixels, false) && commits == 1);
    state[index_of("ACTIVE")] = 1;
    fail_commit = true;
    assert(!ve_scanout_present(s, pixels, false) && s->front->id == 101);
    fail_commit = false;
    assert(ve_scanout_present(s, pixels, false) && s->front->id == 102);
    assert(!memcmp(s->front->map, "abcd", 4));
    assert(ve_scanout_close(s));
    assert(!memcmp(original, state, sizeof(state)) && !open_buffers && commits == 3);
    fmt = DRM_FORMAT_XRGB8888;
    s = ve_scanout_open(fd);
    assert(s && ve_scanout_present(s, pixels, false));
    assert(!memcmp(s->front->map, "cbad", 4));
    assert(ve_scanout_flip(s, 1) && s->front->id == 102 && commits == 5);
    lease_count = 0;
    assert(!ve_scanout_close(s) && !open_buffers && commits == 5);
    free(pixels);
    close(fd);
    puts("Mock DRM lease, validation, submission and restoration checks passed");
    return 0;
}
