// SPDX-License-Identifier: GPL-2.0-or-later
// Query only. Never become DRM master, issue modesets, or change properties.
#include <assert.h>
#include <fcntl.h>
#include <glob.h>
#include <inttypes.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <xf86drm.h>
#include <xf86drmMode.h>

#include "../../crates/ve-cb1/src/edid.h"

static bool read_value(int dir, const char *name, const char *expected) {
    char value[32] = {0};
    int fd = openat(dir, name, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return false;
    ssize_t count = read(fd, value, sizeof(value)-1);
    close(fd);
    return count > 0 && !strcmp(value, expected);
}

static bool matches(const char *requested, const char *connector, bool lg) {
    if (!requested) return lg;
    return !strcmp(connector, requested) ||
        (!strncmp(connector, "HDMI-A-", 7) && !strncmp(requested, "HDMI-", 5)
          && !strcmp(connector + 7, requested + 5));
}

static bool print_hdr(int fd, uint32_t blob_id) {
    if (!blob_id) {
        puts("HDR_OUTPUT_METADATA is unset");
        return true;
    }
    drmModePropertyBlobPtr blob = drmModeGetPropertyBlob(fd, blob_id);
    if (!blob) return false;
    bool ok = blob->length >= sizeof(struct hdr_output_metadata);
    const struct hdr_output_metadata *metadata = blob->data;
    if (ok && metadata->metadata_type == 0) {
        const struct hdr_metadata_infoframe *m = &metadata->hdmi_metadata_type1;
        static const char *names[] = {"SDR", "traditional HDR", "ST 2084 PQ", "HLG"};
        printf("HDR_OUTPUT_METADATA blob %u · EOTF %s (%u) · mastering %.4f–%u nits"
               " · MaxCLL %u · MaxFALL %u\n", blob_id,
               m->eotf < 4 ? names[m->eotf] : "unknown", m->eotf,
               m->min_display_mastering_luminance / 10000.0,
               m->max_display_mastering_luminance, m->max_cll, m->max_fall);
    } else {
        ok = false;
    }
    drmModeFreePropertyBlob(blob);
    return ok;
}

static void print_mode(int fd, uint32_t crtc_id) {
    drmModeCrtcPtr crtc = crtc_id ? drmModeGetCrtc(fd, crtc_id) : NULL;
    if (crtc && crtc->mode_valid) {
        const drmModeModeInfo *m = &crtc->mode;
        uint64_t total = (uint64_t)m->htotal * m->vtotal;
        if (total && !(m->flags & (DRM_MODE_FLAG_INTERLACE | DRM_MODE_FLAG_DBLSCAN))) {
            uint64_t mhz = ((uint64_t)m->clock * 1000000 + total / 2) / total;
            printf("Active mode · %u×%u · %" PRIu64 ".%03" PRIu64 " Hz\n",
                   m->hdisplay, m->vdisplay, mhz / 1000, mhz % 1000);
        }
    }
    if (crtc) drmModeFreeCrtc(crtc);
}

static bool properties(int fd, unsigned connector) {
    // Opt into seeing atomic-only properties on this read-only file handle.
    if (drmSetClientCap(fd, DRM_CLIENT_CAP_ATOMIC, 1) != 0) return false;
    drmModeObjectPropertiesPtr props =
        drmModeObjectGetProperties(fd, connector, DRM_MODE_OBJECT_CONNECTOR);
    if (!props) return false;
    const char *names[] = {
        "HDR_OUTPUT_METADATA", "DVBRIDGE_DV_STANDARD_LAB", "CB1_LLDV_FORMAT",
        "CB1_NATIVE_LLDV_FORMATS", "HDR10PLUS_METADATA", "DVBRIDGE_HDR10_DEEP_COLOR",
        "CB1_HDR10_422", "CB1_SDR_BT2020_DEEP_COLOR", "max bpc", "Colorspace", "Broadcast RGB",
    };
    bool ok = true;
    for (uint32_t i = 0; i < props->count_props; i++) {
        drmModePropertyPtr prop = drmModeGetProperty(fd, props->props[i]);
        if (!prop) {
            ok = false;
            break;
        }
        if (!strcmp(prop->name, "CRTC_ID"))
            print_mode(fd, props->prop_values[i]);
        for (size_t j = 0; j < sizeof(names)/sizeof(*names); j++) {
            if (!names[j] || strcmp(prop->name, names[j])) continue;
            uint64_t value = props->prop_values[i];
            if (j == 0) {
                ok = print_hdr(fd, value);
            } else {
                printf("%s = %" PRIu64, names[j], value);
                for (int k = 0; k < prop->count_enums; k++)
                    if (prop->enums[k].value == value)
                        printf(" (%s)", prop->enums[k].name);
                if (!strcmp(names[j], "max bpc")) printf(" (requested ceiling)");
                putchar('\n');
            }
            names[j] = NULL;
            break;
        }
        drmModeFreeProperty(prop);
    }
    if (ok)
        for (size_t j = 0; j < sizeof(names)/sizeof(*names); j++)
            if (names[j]) printf("%s unavailable\n", names[j]);
    drmModeFreeObjectProperties(props);
    return ok;
}

static const char *yes(bool value) {
    return value ? "yes" : "no";
}

static int probe(const char *requested) {
    glob_t paths = {0};
    glob("/sys/class/drm/card[0-9]*-*", 0, NULL, &paths);
    int matched = 0;
    unsigned card = 0, id = 0;
    const char *output = NULL;
    struct sink tv = {0};
    for (size_t i = 0; i < paths.gl_pathc; i++) {
        const char *path = paths.gl_pathv[i];
        const char *connector = strchr(strrchr(path, '/')+1, '-') + 1;
        int dir = open(path, O_DIRECTORY | O_RDONLY | O_CLOEXEC);
        if (dir < 0) continue;
        if (read_value(dir, "status", "connected\n") &&
            read_value(dir, "enabled", "enabled\n")) {
            int fd = openat(dir, "edid", O_RDONLY | O_CLOEXEC);
            uint8_t bytes[128*256];
            ssize_t size = fd < 0 ? -1 : read(fd, bytes, sizeof(bytes));
            if (fd >= 0) close(fd);
            struct sink sink;
            if (size <= 0 || !parse_edid(bytes, size, &sink)) {
                fprintf(stderr, "%s has missing or invalid EDID\n", connector);
            } else if (matches(requested, connector, sink.lg)) {
                matched++;
                output = connector;
                tv = sink;
                sscanf(strrchr(path, '/') + 1, "card%u-", &card);
                int file = openat(dir, "connector_id", O_RDONLY | O_CLOEXEC);
                char value[24] = {0};
                if (file >= 0) {
                    if (read(file, value, sizeof(value)-1) > 0)
                        id = strtoul(value, NULL, 10);
                    close(file);
                }
            }
        }
        close(dir);
    }
    if (matched != 1 || !id) {
        fprintf(stderr, "Expected one active LG TV SSCR2 or VE_DISPLAY, found %d\n", matched);
        globfree(&paths);
        return 1;
    }
    printf("card%u · %s · connector %u%s\n", card, output, id, tv.lg ? " · LG TV SSCR2" : "");
    globfree(&paths);
    printf("EDID · HDR10 %s · HLG %s · HDR10+ %s · Dolby Vision standard %s · LLDV %s\n",
           yes(tv.hdr10), yes(tv.hlg), yes(tv.hdr10plus), yes(tv.standard), yes(tv.low_latency));
    char device[64];
    snprintf(device, sizeof(device), "/dev/dri/card%u", card);
    int fd = open(device, O_RDONLY | O_CLOEXEC);
    if (fd < 0) {
        perror(device);
        return 1;
    }
    drmVersionPtr driver = drmGetVersion(fd);
    if (driver) {
        printf("DRM connector state (%s)\n", driver->name);
        drmFreeVersion(driver);
    }
    bool ok = properties(fd, id);
    close(fd);
    if (!ok) fputs("Unable to read complete DRM connector state\n", stderr);
    return ok ? 0 : 1;
}

static void checksum(uint8_t *block) {
    block[127] = 0;
    for (int i = 0; i < 127; i++) block[127] -= block[i];
}

static void self_test(void) {
    uint8_t edid[256] = {0,255,255,255,255,255,255,0, [126]=1,
        [128]=2,3,26,0, 0xe3,6,13,1, 0xe5,1,0x8b,0x84,0x90,1,
        0xeb,1,0x46,0xd0,0,0x48,0x22,0x7e,0x86,0x60,0x5e,0x96};
    struct sink s;
    memcpy(edid+54, "\0\0\0\xfc\0LG TV SSCR2", 16);
    checksum(edid);
    checksum(edid+128);
    assert(parse_edid(edid, sizeof(edid), &s));
    assert(s.lg && s.hdr10 && s.hlg && s.standard && s.low_latency && s.hdr10plus);
    edid[149] &= ~2;
    assert(!parse_edid(edid, sizeof(edid), &s));
    checksum(edid+128);
    assert(parse_edid(edid, sizeof(edid), &s) && !s.standard && s.low_latency);
    edid[130]--;
    checksum(edid+128);
    assert(!parse_edid(edid, sizeof(edid), &s));
    assert(!parse_edid(edid, 128, &s));
    assert(matches("HDMI-1", "HDMI-A-1", false));
    assert(!matches("HDMI-1", "HDMI-A-11", true));
    assert(matches(NULL, "HDMI-A-1", true));
    puts("Output diagnostics passed");
}

int main(int argc, char **argv) {
    if (argc == 1) return probe(getenv("VE_DISPLAY"));
    if (argc == 2 && !strcmp(argv[1], "--self-test")) {
        self_test();
        return 0;
    }
    fputs("Usage: [VE_DISPLAY=HDMI-1] platform/linux/check-output [--self-test]\n", stderr);
    return 2;
}
