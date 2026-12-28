// SPDX-License-Identifier: GPL-2.0-or-later
#pragma once
#include <stdbool.h>
#include <stdint.h>

struct ve_scanout;

// Borrow an exclusive, preconfigured DRM lease. The caller must keep the
// current framebuffer alive and must not program the lease until close.
// Open validates the transport with TEST_ONLY. No picture is submitted.
struct ve_scanout *ve_scanout_open(int lease_fd);

// Submit exactly 3840x2160 tightly packed RGBA8 bytes (X ignored).
// The caller retains the image until the blocking flip returns.
bool ve_scanout_present(struct ve_scanout *s, const uint8_t *rgba, bool bottom_up);

// Always releases the duplicate descriptor. A false result means restoration
// could not be verified and must be reported to the owner of the lease.
bool ve_scanout_close(struct ve_scanout *s);

// Stable explanation for the last failed call on this thread.
const char *ve_scanout_error(void);

uint32_t ve_scanout_millihz(const struct ve_scanout *s);

// Export one of the two owned linear buffers for EGL import. Caller closes
// the descriptor. A flip is permitted only on the current back buffer.
int ve_scanout_export(struct ve_scanout *s, unsigned index, uint32_t *format, uint32_t *pitch);
bool ve_scanout_flip(struct ve_scanout *s, unsigned index);
uint32_t ve_scanout_millifps(const struct ve_scanout *s);
