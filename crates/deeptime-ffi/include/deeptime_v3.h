/* SPDX-License-Identifier: MPL-2.0 */
#ifndef DEEPTIME_V3_H
#define DEEPTIME_V3_H
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define DEEPTIME_ABI_V3 3u
#define DT_EPOCH_LATEST UINT64_MAX
#define DT_MATERIAL_NONE UINT32_MAX
typedef uint32_t DtStatus;
enum {
    DT_OK = 0, DT_ERR_INVALID_CONFIG = 1, DT_ERR_CATALOG_VALIDATION = 2,
    DT_ERR_UNKNOWN_MATERIAL = 3, DT_ERR_UNKNOWN_FIELD = 4, DT_ERR_UNKNOWN_PLANET = 5,
    DT_ERR_NUMERICAL_DIVERGENCE = 6, DT_ERR_CONSERVATION_VIOLATION = 7,
    DT_ERR_EXECUTOR_FAILURE = 8, DT_ERR_GPU_DEVICE_ERROR = 9, DT_ERR_CORRUPT_ARCHIVE = 10,
    DT_ERR_UNSUPPORTED_VERSION = 11, DT_ERR_RESOURCE_BUDGET_EXCEEDED = 12,
    DT_ERR_CANCELLED = 13, DT_ERR_IO = 14
};
enum { DT_CUBE_CROSS_NET = 1, DT_EQUATORIAL_STRIP = 2, DT_CYLINDRICAL = 3 };
enum { DT_SINGLE_RADIAL_COLUMN = 1, DT_MULTI_SHELL = 2 };
enum { DT_AIR, DT_WATER, DT_ICE, DT_SNOW, DT_BEDROCK, DT_MANTLE, DT_OUTER_CORE_LIQUID, DT_INNER_CORE_SOLID };
enum { DT_LAYER_CRUST, DT_LAYER_LITHOSPHERIC_MANTLE, DT_LAYER_ASTHENOSPHERIC_MANTLE,
       DT_LAYER_OUTER_CORE_LIQUID, DT_LAYER_INNER_CORE_SOLID };
enum { DT_SOLAR_MULTIPLIER = 1, DT_STRATOSPHERIC_AEROSOL, DT_POINT_RELEASE, DT_MAGMA_PULSE };

typedef struct DtPlanetV3 DtPlanetV3;
typedef struct DtEvaluatorV3 DtEvaluatorV3;
typedef struct DtOverlayEngineV3 DtOverlayEngineV3;
typedef struct DtOverlaySnapshotV3 DtOverlaySnapshotV3;

/* Initialize struct_size = sizeof(struct) for every input and output struct.
   All buffers must be aligned for their type, valid for the call, and disjoint.
   Strings are NUL-terminated UTF-8. Handles are process-local opaque tokens.
   Each successful create/open/acquire returns one owned handle. Free/release it
   once. NULL, released, or wrong-type handles return DT_ERR_INVALID_CONFIG.
   Children retain their data independently of the parent's lifetime.
   Queries can run concurrently. Engine operations serialize per engine.
   A release concurrent with a query may win the race and yield INVALID_CONFIG.
   Unless documented otherwise, outputs are written only on success. */

/* Identity orientation, default model scale policy, inclusive vertical bounds.
   Coordinates wrap in x and have projection-specific bounds in z. Multi-shell
   column and voxel queries sample the surface shell (level 0). */
typedef struct DtRealizationV3 {
    uint32_t struct_size;
    uint32_t projection;
    int64_t circumference_units;
    int32_t min_y;
    int32_t max_y;
    int32_t sea_level_y;
    uint32_t depth_mode;
    double land_m_per_unit;
    double ocean_m_per_unit;
} DtRealizationV3;

typedef struct DtProjectedPointV3 {
    uint32_t struct_size;
    uint8_t face;
    double dir_unit[3];
    double u_face;
    double v_face;
    double jacobian_m_per_unit[2][2];
    int64_t canonical_bx;
    int64_t canonical_bz;
} DtProjectedPointV3;

typedef struct DtColumnSampleV3 {
    uint32_t struct_size;
    uint32_t cell;
    double elevation_m;
    int32_t surface_y;
    int32_t ocean_floor_y;
    int32_t moho_y;
    int32_t cmb_y;
    int32_t icb_y;
    uint16_t surface_material;
    uint8_t has_overlay;
    uint64_t overlay_epoch;
    int32_t snow_voxels;
    int32_t sea_ice_voxels;
    float temperature_k;
    float snow_depth_m;
    float sea_ice_m;
    float fallout_kg_m2;
} DtColumnSampleV3;

typedef struct DtVoxelSampleV3 {
    uint32_t struct_size;
    uint32_t kind;
    uint32_t material_id;
    uint8_t is_cave;
    uint64_t formation_id;
    float ore_grade;
    float temperature_k;
    float fallout_kg_m2;
} DtVoxelSampleV3;

typedef struct DtInteriorSampleV3 {
    uint32_t struct_size;
    uint32_t layer;
    float temperature_k;
    float pressure_pa;
    float gravity_m_s2;
    float melt_fraction;
    float relative_hardness;
    float moho_depth_m;
    float lab_depth_m;
    float cmb_depth_m;
    float icb_depth_m;
} DtInteriorSampleV3;

/* seq starts at 1. effective_day is counted from engine creation. Every kind
   needs origin and uses its named fields. Point releases also need tracer and dir_unit. Magma
   pulses need radius_m, dir_unit, heat_w_m2 and decay_days. Zero unused fields. */
typedef struct DtOverlayCommandV3 {
    uint32_t struct_size;
    uint32_t kind;
    uint64_t seq;
    uint64_t effective_day;
    const char *origin;
    const char *tracer;
    double dir_unit[3];
    double mass_kg;
    double radius_m;
    float solar_multiplier;
    float aerosol_mass_tg;
    float decay_days;
    float heat_w_m2;
} DtOverlayCommandV3;

/* Last failure on this thread. Returns total byte length excluding NUL.
   Use (NULL, 0) to size. Nonempty buffers receive a terminated prefix. */
size_t deeptime_v3_last_error(char *buf, size_t cap);

/* Supply a .dtplanet or .dtrun directory and an explicit epoch or DT_EPOCH_LATEST. */
DtStatus deeptime_v3_planet_open(const char *path, uint64_t epoch_or_latest, DtPlanetV3 **out);
DtStatus deeptime_v3_planet_fixture_two_age(uint64_t epoch, DtPlanetV3 **out);
DtStatus deeptime_v3_planet_id_hex(const DtPlanetV3 *planet, char *buf, size_t cap); /* 65 bytes */
DtStatus deeptime_v3_planet_free(DtPlanetV3 *planet);

DtStatus deeptime_v3_evaluator_create(const DtPlanetV3 *planet, const DtRealizationV3 *config, DtEvaluatorV3 **out);
DtStatus deeptime_v3_evaluator_free(DtEvaluatorV3 *eval);
DtStatus deeptime_v3_project_block(const DtEvaluatorV3 *eval, int64_t bx, int64_t bz, DtProjectedPointV3 *out);
/* NULL overlay selects base geology. has_overlay distinguishes epoch 0 from no overlay.
   temperature_k is the composed surface temperature. Voxel material_id can be DT_MATERIAL_NONE. */
DtStatus deeptime_v3_query_column(const DtEvaluatorV3 *eval, const DtOverlaySnapshotV3 *overlay,
                                  int64_t bx, int64_t bz, DtColumnSampleV3 *out);
DtStatus deeptime_v3_query_voxel(const DtEvaluatorV3 *eval, const DtOverlaySnapshotV3 *overlay,
                                 int64_t bx, int32_t by, int64_t bz, DtVoxelSampleV3 *out);
/* Nearest cell on the field's native grid. Directions are finite and nonzero. */
DtStatus deeptime_v3_query_field_by_id(const DtPlanetV3 *planet, uint32_t field_id,
                                      double dir_x, double dir_y, double dir_z, double *out_val);
/* Net-frame face index (+X,-X,+Y,-Y,+Z,-Z). Ordered face fractions in [0,1].
   out_min_y and out_max_y must be distinct. */
DtStatus deeptime_v3_query_surface_bounds(const DtEvaluatorV3 *eval, uint8_t face,
    double u_min, double u_max, double v_min, double v_max, float *out_min_y, float *out_max_y);
DtStatus deeptime_v3_query_interior(const DtPlanetV3 *planet, double dir_x, double dir_y, double dir_z,
                                    double depth_m, DtInteriorSampleV3 *out);

/* Requires elevation, temperature and precipitation on the planet. Registered
   tracers are "volcanic_ash" and "fallout_cs137". face_res is 16 or 32. */
DtStatus deeptime_v3_overlay_engine_create(const DtPlanetV3 *planet, uint32_t face_res, DtOverlayEngineV3 **out);
DtStatus deeptime_v3_overlay_engine_free(DtOverlayEngineV3 *engine);
DtStatus deeptime_v3_overlay_apply_command(DtOverlayEngineV3 *engine, const DtOverlayCommandV3 *command);
DtStatus deeptime_v3_overlay_step_days(DtOverlayEngineV3 *engine, uint32_t days);
DtStatus deeptime_v3_overlay_acquire_snapshot(const DtOverlayEngineV3 *engine, DtOverlaySnapshotV3 **out);
DtStatus deeptime_v3_overlay_release_snapshot(DtOverlaySnapshotV3 *snapshot);
/* Sets written to required size. (NULL,0) sizes the buffer. Short buffers receive no data. */
DtStatus deeptime_v3_overlay_export_cubemap(const DtOverlaySnapshotV3 *snapshot, uint8_t *buf, size_t cap, size_t *written);

#ifdef __cplusplus
}
#endif
#endif
