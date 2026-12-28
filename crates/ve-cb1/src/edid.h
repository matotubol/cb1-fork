// SPDX-License-Identifier: GPL-2.0-or-later
#pragma once
#include <stdbool.h>
#include <stdint.h>
#include <string.h>

struct sink {
    bool lg, hdr10, hlg, hdr10plus, standard, low_latency;
    unsigned dv_version;
    bool dv_2160p60;
};

static bool parse_edid(const uint8_t *bytes, size_t size, struct sink *sink) {
    *sink = (struct sink){0};
    if (size < 128 || size % 128 || memcmp(bytes, "\0\xff\xff\xff\xff\xff\xff\0", 8))
        return false;
    size_t extensions = bytes[126];
    // HDMI Forum extension count override in the first CTA block.
    if (extensions && size >= 256 && bytes[128] == 2 && bytes[129] >= 3 &&
        bytes[130] >= 7 && bytes[132] == 0xe2 && bytes[133] == 0x78 && bytes[134])
        extensions = bytes[134];
    if (size != 128 * (1 + extensions)) return false;
    for (size_t i = 0; i < size; i += 128) {
        uint8_t checksum = 0;
        for (size_t j = 0; j < 128; j++) checksum += bytes[i+j];
        if (checksum) return false;
    }
    for (size_t i = 54; i < 126; i += 18)
        if (!memcmp(bytes+i, "\0\0\0\xfc\0LG TV SSCR2", 16)) sink->lg = true;
    for (size_t i = 128; i < size; i += 128) {
        const uint8_t *cta = bytes + i;
        size_t end = cta[2];
        if (cta[0] != 2 || cta[1] < 3 || !end) continue;
        if (end < 4 || end > 127) return false;
        for (size_t pos = 4; pos < end;) {
            uint8_t header = cta[pos++];
            size_t len = header & 31;
            const uint8_t *data = cta + pos;
            pos += len;
            if (pos > end) return false;
            if ((header >> 5) != 7 || len < 3) continue;
            if (data[0] == 6) {
                sink->hdr10 |= (data[1] & 4) && (data[2] & 1);
                sink->hlg |= (data[1] & 8) != 0;
            }
            if (data[0] != 1 || len < 5) continue;
            // Vendor-specific video blocks carry the IEEE OUI least byte first.
            if (!memcmp(data+1, "\x8b\x84\x90", 3)) sink->hdr10plus = true;
            if (memcmp(data+1, "\x46\xd0\0", 3)) continue;
            if (sink->standard || sink->low_latency) return false;
            unsigned version = data[4] >> 5;
            sink->dv_version = version;
            sink->dv_2160p60 = version == 2 || (data[4] & 2);
            if (version == 0 && len == 21) {
                sink->standard = true;
            } else if (version == 1 && (len == 11 || len == 14)) {
                sink->standard = true;
                sink->low_latency = len == 11 && (data[7] & 1);
            } else if (version == 2 && len >= 11) {
                sink->standard = (data[6] & 2) != 0;
                sink->low_latency = true;
            } else {
                return false;
            }
        }
    }
    return true;
}
