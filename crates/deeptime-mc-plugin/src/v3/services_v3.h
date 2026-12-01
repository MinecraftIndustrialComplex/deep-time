/* SPDX-License-Identifier: MPL-2.0 */
#ifndef DEEPTIME_MC_SERVICES_V3_H
#define DEEPTIME_MC_SERVICES_V3_H

#include <stddef.h>
#include <stdint.h>

/* mic-native service_lookup(name, major=3, min_minor=0). Each function returns
 * zero on success or a deeptime-model ErrorCode. Output storage belongs to the
 * caller and is written only on success. Strings are NUL-terminated UTF-8.
 * Treat the timekeeper returned by register_planet as private to the clock owner. */
typedef struct {
    uint64_t registry;
    const char *save, *dimension;
    uint64_t generation;
} DtMcAddress;
typedef const void *DtMcLease;
typedef struct {
    uint8_t planet[32], realization[32], catalog[32];
    uint64_t base_epoch, overlay_epoch, elapsed_days;
} DtMcPin;

/* deeptime.planet. Release each acquired lease once. A lease is an opaque token:
 * NULL, unknown or already released leases return 1 (INVALID_CONFIG), and a read
 * racing a release finishes on the data it started with.
 * A lease remains usable after closing its registry or unloading its generation.
 * Load config fields: archive (directory), epoch, realization (model Realization),
 * overlay ({"source":"checkpoint","path":"..."} or
 * {"source":"read_model","resolution":32,"tracers":[...]}). */
typedef struct {
    uint32_t (*create_registry)(size_t max_bytes_per_planet, uint64_t *registry);
    uint32_t (*close_registry)(uint64_t registry);
    uint32_t (*register_planet)(DtMcAddress, const char *load_config_json, uint64_t *timekeeper);
    uint32_t (*unload)(DtMcAddress);
    uint32_t (*acquire)(DtMcAddress, DtMcLease *);
    uint32_t (*release)(DtMcLease);
    uint32_t (*pin)(DtMcLease, DtMcPin *);
} DtMcPlanetV3;

/* deeptime.dynamics. command_json accepts a serialized LiveCommand. */
typedef struct {
    uint32_t (*advance)(DtMcAddress, uint64_t timekeeper, uint64_t expected_day, uint32_t days, uint64_t *epoch);
    uint32_t (*command_json)(DtMcAddress, const char *command_json);
} DtMcDynamicsV3;

/* deeptime.sites. Includes deposits alive at the pinned geological age. */
typedef struct { uint64_t id; double dir[3]; double radius_m; } DtMcSite;
typedef struct {
    uint32_t (*count)(DtMcLease, size_t *);
    uint32_t (*get)(DtMcLease, size_t index, DtMcSite *);
} DtMcSitesV3;

/* deeptime.projection. x wraps around the circumference. Face patch limits are
 * fractions in [0, 1]. */
typedef struct {
    uint32_t (*block_to_sphere)(DtMcLease, int64_t x, int64_t z, double (*dir)[3]);
    uint32_t (*surface_bounds)(DtMcLease, uint8_t face, double u0, double u1, double v0, double v1, float (*bounds)[2]);
} DtMcProjectionV3;

/* deeptime.provinces */
typedef struct { uint64_t id; double centroid[3]; double area_m2; float arable; } DtMcProvince;
typedef struct {
    uint32_t (*count)(DtMcLease, size_t *);
    uint32_t (*get)(DtMcLease, size_t index, DtMcProvince *);
} DtMcProvincesV3;

/* deeptime.interior. Layer values 0 through 4 represent crust, lithospheric
 * mantle, asthenospheric mantle, liquid outer core and solid inner core. */
typedef struct { uint32_t layer; float temperature_k, pressure_pa, gravity_m_s2, melt_fraction; } DtMcInterior;
typedef struct {
    uint32_t (*sample)(DtMcLease, int64_t x, int64_t z, double depth_m, DtMcInterior *);
} DtMcInteriorV3;
#endif
