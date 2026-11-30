/* SPDX-License-Identifier: MPL-2.0 */
/* Deep Time V2 Stable C ABI for C++, Unity, Godot, Unreal, Python, and WASM embedders. */

#ifndef DEEPTIME_H
#define DEEPTIME_H

#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

#define DEEPTIME_ABI_VERSION 0x00020000u

typedef struct DtPlanet DtPlanet;

typedef struct DtPlanetSummary {
    uint64_t seed;
    uint32_t face_res;
    uint32_t cell_count;
    double radius_m;
    double gravity_m_s2;
    double simulated_myr;
    double land_fraction;
    double mean_temp_k;
    float min_elev_m;
    float max_elev_m;
    uint32_t site_count;
    uint32_t event_count;
} DtPlanetSummary;

typedef struct DtColumnQuery {
    float elevation_m;
    int32_t surface_y;
    int32_t ocean_floor_y;
    uint16_t surface_rock_id;
    uint8_t koppen;
    uint8_t _pad;
    float live_temp_k;
    float snow_depth_m;
    float sea_ice_m;
    float fallout_dep;
    float river_depth_m;
} DtColumnQuery;

typedef struct DtPoint3DQuery {
    uint8_t material_kind; /* 0=air, 1=water, 2=ice/snow, 3=crust, 4=mantle, 5=core */
    uint8_t is_cave;
    uint16_t rock_id;
    float ore_grade;
    float temperature_k;
} DtPoint3DQuery;

uint32_t deeptime_abi_version(void);

/* Runs a complete planet from a named preset ("earthlike", "marslike", "venuslike", "europalike", "aether_fantasy"). */
DtPlanet *deeptime_planet_create(const char *preset_utf8, uint64_t seed, uint32_t face_res, double duration_myr);

void deeptime_planet_free(DtPlanet *planet);

int32_t deeptime_planet_summary(const DtPlanet *planet, DtPlanetSummary *out_summary);

/* Samples local geomorphology & live overlays at unit direction (dx, dy, dz). */
int32_t deeptime_query_column(
    const DtPlanet *planet,
    double dx,
    double dy,
    double dz,
    double detail_scale_m,
    DtColumnQuery *out_col
);

/* Samples full 3D geology at spherical point (dx, dy, dz) * radius_m down to the core. */
int32_t deeptime_query_point_3d(
    const DtPlanet *planet,
    double dx,
    double dy,
    double dz,
    double radius_m,
    DtPoint3DQuery *out_pt
);

/* Advances live planetary dynamics (seasons, ice caps, fallout plumes, Dyson forcing) by dt_days. */
int32_t deeptime_dynamics_step(DtPlanet *planet, float dt_days);

int32_t deeptime_dynamics_set_solar_mult(DtPlanet *planet, float mult);

int32_t deeptime_dynamics_inject_aerosol(DtPlanet *planet, float mass_tg, float tau_years);

int32_t deeptime_dynamics_release_tracer(
    DtPlanet *planet,
    const char *tracer_id_utf8,
    double dx,
    double dy,
    double dz,
    float mass_kg,
    float spread_rad
);

#ifdef __cplusplus
}
#endif

#endif /* DEEPTIME_H */
