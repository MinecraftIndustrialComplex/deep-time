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

/* deeptime.sites. count/get list the deposits alive at the pinned geological age:
 * legacy anchored ore (kind 0x00010001) and engine mineral bodies (0x00050001).
 * Minor 1 appends filtered queries over categories DT_MC_SITE_DEPOSITS and/or
 * DT_MC_SITE_LANDFORMS (deposits first, then landforms, each in record order).
 * get_info fills rich metadata: NaN marks an unknown float, zero an unknown ID or
 * commodity (codes 1..16: iron, copper, gold, silver, coal, zinc, lead, nickel,
 * platinum, molybdenum, diamond, uranium, oil, travertine, tin, phosphate).
 * get_json writes NUL-terminated JSON (site_kind, deposit_type, primary_commodity,
 * products, grade, tonnage_kg, forming_event, ...) and its length without the NUL;
 * a buffer of len bytes or fewer returns 12 (RESOURCE_BUDGET_EXCEEDED) with only len
 * written. */
#define DT_MC_SITE_DEPOSITS 1u
#define DT_MC_SITE_LANDFORMS 2u
typedef struct { uint64_t id; double dir[3]; double radius_m; } DtMcSite;
typedef struct {
    uint64_t id;
    double dir[3];
    double radius_m, birth_time_s, tonnage_kg;
    uint64_t forming_event;
    uint32_t kind_id;
    uint16_t commodity, category;
    float grade, top_depth_m, bottom_depth_m, reserved;
} DtMcSiteInfo;
typedef struct {
    uint32_t (*count)(DtMcLease, size_t *);
    uint32_t (*get)(DtMcLease, size_t index, DtMcSite *);
    uint32_t (*count_filtered)(DtMcLease, uint32_t categories, size_t *);
    uint32_t (*get_info)(DtMcLease, uint32_t categories, size_t index, DtMcSiteInfo *);
    uint32_t (*get_json)(DtMcLease, uint32_t categories, size_t index, char *buf, size_t cap, size_t *len);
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

/* deeptime.climate. Annual mean air temperature lapsed to the block (the surface value
 * underground), an estimated seasonal cycle (12 monthly means, January first), annual
 * precipitation, aridity P/PET and the Koppen code (0 = Af .. 29 = EF, 30 = ocean,
 * 0xFFFF unknown). y must lie inside the vertical budget. NaN precipitation means the
 * planet publishes none. */
#define DT_MC_CLIMATE_OCEAN 1u
#define DT_MC_CLIMATE_INLAND_WATER 2u
#define DT_MC_CLIMATE_GLACIER 4u
#define DT_MC_CLIMATE_KOPPEN_KNOWN 8u
#define DT_MC_CLIMATE_PRECIP_KNOWN 16u
typedef struct {
    double latitude_rad, longitude_rad, surface_elevation_m, altitude_m;
    float temp_k, surface_temp_k, seasonal_amplitude_k, precip_mm_yr, aridity_index;
    uint16_t koppen, flags;
    float monthly_temp_k[12], monthly_precip_mm[12];
} DtMcClimate;
typedef struct {
    uint32_t (*sample)(DtMcLease, int64_t x, int32_t y, int64_t z, DtMcClimate *);
} DtMcClimateV3;
#endif
