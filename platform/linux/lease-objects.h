// SPDX-License-Identifier: GPL-2.0-or-later
#pragma once
#include <stdbool.h>
#include <stdint.h>
#include <string.h>
#include <xf86drm.h>
#include <xf86drmMode.h>

// A compositor can lease the idle hardware cursor with the primary plane.
// All other additional objects are rejected. No plane is ever stolen.
struct leased_objects { uint32_t connector, crtc, primary, cursor; };

static bool lease_contains(int fd, const struct leased_objects *o) {
    drmModeObjectListPtr lease = drmModeGetLease(fd);
    if (!lease) return false;
    bool ok = lease->count == (o->cursor ? 4u : 3u);
    const uint32_t expected[] = { o->connector, o->crtc, o->primary, o->cursor };
    for (uint32_t i = 0; ok && i < lease->count; i++) {
        uint32_t j = 0;
        while (j < lease->count && lease->objects[j] != expected[i]) j++;
        ok = expected[i] && j < lease->count;
    }
    drmFree(lease);
    if (ok && o->cursor) {
        drmModePlanePtr cursor = drmModeGetPlane(fd, o->cursor);
        ok = cursor && !cursor->crtc_id && !cursor->fb_id;
        if (cursor) drmModeFreePlane(cursor);
    }
    return ok;
}

static int plane_type(int fd, uint32_t id) {
    drmModeObjectPropertiesPtr p = drmModeObjectGetProperties(fd, id, DRM_MODE_OBJECT_PLANE);
    if (!p) return -1;
    int type = -1;
    for (uint32_t i = 0; i < p->count_props; i++) {
        drmModePropertyPtr prop = drmModeGetProperty(fd, p->props[i]);
        if (!prop) break;
        if (!strcmp(prop->name, "type")) type = p->prop_values[i];
        drmModeFreeProperty(prop);
        if (type >= 0) break;
    }
    drmModeFreeObjectProperties(p);
    return type;
}

static bool lease_objects(int fd, struct leased_objects *o) {
    // A non-lessee master sees the entire DRM object namespace, including
    // encoders and property IDs, never just these three or four IDs.
    drmModeObjectListPtr lease = drmModeGetLease(fd);
    if (!lease) return false;
    bool restricted = lease->count == 3 || lease->count == 4;
    drmFree(lease);
    if (!restricted || drmSetClientCap(fd, DRM_CLIENT_CAP_ATOMIC, 1)) return false;
    drmModeResPtr res = drmModeGetResources(fd);
    drmModePlaneResPtr planes = drmModeGetPlaneResources(fd);
    bool ok = res && planes && res->count_connectors == 1 && res->count_crtcs == 1 &&
              (planes->count_planes == 1 || planes->count_planes == 2);
    if (ok) {
        *o = (struct leased_objects){ .connector = res->connectors[0], .crtc = res->crtcs[0] };
        for (uint32_t i = 0; i < planes->count_planes; i++) {
            uint32_t id = planes->planes[i];
            int type = plane_type(fd, id);
            if (type == DRM_PLANE_TYPE_PRIMARY && !o->primary) o->primary = id;
            else if (type == DRM_PLANE_TYPE_CURSOR && !o->cursor) o->cursor = id;
            else ok = false;
        }
    }
    if (planes) drmModeFreePlaneResources(planes);
    if (res) drmModeFreeResources(res);
    return ok && o->primary && lease_contains(fd, o);
}

// Exact CTA-861 VIC 93 through 97. No timing is selected or altered here.
static bool eligible_mode(const drmModeModeInfo *m) {
    if (m->hdisplay != 3840 || m->vdisplay != 2160 || m->vtotal != 2250 ||
        m->vsync_start != 2168 || m->vsync_end != 2178 || m->vscan > 1 ||
        m->hsync_start + 384 != m->htotal || m->hsync_end + 296 != m->htotal ||
        m->hskew || (m->flags & ~DRM_MODE_FLAG_PIC_AR_MASK) !=
            (DRM_MODE_FLAG_PHSYNC | DRM_MODE_FLAG_PVSYNC))
        return false;
    if (m->clock == 594000) return m->htotal == 5280 || m->htotal == 4400;
    if (m->clock == 593407) return m->htotal == 4400;
    bool fractional = m->clock == 296703;
    if (!fractional && m->clock != 297000) return false;
    return m->htotal == 5500 || m->htotal == 4400 || (m->htotal == 5280 && !fractional);
}
