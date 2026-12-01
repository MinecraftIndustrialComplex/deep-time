/* SPDX-License-Identifier: MPL-2.0 */
#include "deeptime_v3.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define OK(call) do { \
    DtStatus status = (call); \
    if (status != DT_OK) { char error[512]; deeptime_v3_last_error(error, sizeof error); \
        fprintf(stderr, "%s failed (%u): %s\n", #call, (unsigned)status, error); exit(1); } \
} while (0)

static void failure(DtStatus got, DtStatus expected) {
    char msg[256];
    assert(got == expected);
    assert(deeptime_v3_last_error(msg, sizeof msg) > 0 && msg[0]);
}

static DtRealizationV3 config(int mega) {
    DtRealizationV3 r = {
        .struct_size = sizeof r, .projection = DT_CUBE_CROSS_NET,
        .circumference_units = mega ? 2097152 : 65536, .min_y = mega ? -2032 : -256,
        .max_y = 1023, .sea_level_y = 128, .land_m_per_unit = 10.5, .ocean_m_per_unit = 30,
        .depth_mode = DT_SINGLE_RADIAL_COLUMN
    };
    return r;
}

/* Write individual native-endian scalars. The harness compares their bits
   with an independent evaluation of the source model in Rust. */
#define EMIT(field) assert(fwrite(&(field), sizeof(field), 1, stdout) == 1)

static void sample(DtEvaluatorV3 *e, DtOverlaySnapshotV3 *s, DtRealizationV3 r) {
    int64_t x = r.circumference_units * 3 / 8, z = x;
    DtProjectedPointV3 p = {.struct_size = sizeof p};
    DtColumnSampleV3 c = {.struct_size = sizeof c};
    DtVoxelSampleV3 v = {.struct_size = sizeof v};
    OK(deeptime_v3_project_block(e, x, z, &p));
    EMIT(p.face); EMIT(p.dir_unit); EMIT(p.u_face); EMIT(p.v_face);
    EMIT(p.jacobian_m_per_unit); EMIT(p.canonical_bx); EMIT(p.canonical_bz);

    OK(deeptime_v3_query_column(e, s, x, z, &c));
    EMIT(c.cell); EMIT(c.elevation_m); EMIT(c.surface_y); EMIT(c.ocean_floor_y);
    EMIT(c.moho_y); EMIT(c.cmb_y); EMIT(c.icb_y); EMIT(c.surface_material);
    EMIT(c.has_overlay); EMIT(c.overlay_epoch); EMIT(c.snow_voxels); EMIT(c.sea_ice_voxels);
    EMIT(c.temperature_k); EMIT(c.snow_depth_m); EMIT(c.sea_ice_m); EMIT(c.fallout_kg_m2);
    const int32_t heights[] = {c.ocean_floor_y, r.min_y, r.max_y};
    for (size_t i = 0; i < sizeof heights / sizeof heights[0]; ++i) {
        OK(deeptime_v3_query_voxel(e, s, x, heights[i], z, &v));
        EMIT(v.kind); EMIT(v.material_id); EMIT(v.is_cave); EMIT(v.formation_id);
        EMIT(v.ore_grade); EMIT(v.temperature_k); EMIT(v.fallout_kg_m2);
    }
    float lo, hi;
    OK(deeptime_v3_query_surface_bounds(e, p.face, p.u_face, p.u_face, p.v_face, p.v_face, &lo, &hi));
    EMIT(lo); EMIT(hi);
    failure(deeptime_v3_query_voxel(e, s, x, r.min_y - 1, z, &v), DT_ERR_INVALID_CONFIG);
    failure(deeptime_v3_project_block(e, x, INT64_MIN, &p), DT_ERR_INVALID_CONFIG);
    c.struct_size--;
    failure(deeptime_v3_query_column(e, s, x, z, &c), DT_ERR_INVALID_CONFIG);
}

static void base(const char *path, const char *run, uint64_t epoch) {
    DtPlanetV3 *p, *history;
    OK(deeptime_v3_planet_open(path, DT_EPOCH_LATEST, &p));
    OK(deeptime_v3_planet_open(run, epoch, &history));
    char id[65], other[65];
    OK(deeptime_v3_planet_id_hex(p, id, sizeof id));
    OK(deeptime_v3_planet_id_hex(history, other, sizeof other));
    assert(strlen(id) == 64 && strcmp(id, other) == 0);
    OK(deeptime_v3_planet_free(history));

    double value = -1;
    failure(deeptime_v3_query_field_by_id(p, UINT32_MAX, 0, 0, 1, &value), DT_ERR_UNKNOWN_FIELD);
    assert(value == -1);
    OK(deeptime_v3_query_field_by_id(p, 30, 0, 0, 1, &value));
    EMIT(value);
    DtInteriorSampleV3 interior = {.struct_size = sizeof interior};
    OK(deeptime_v3_query_interior(p, 0, 0, 1, 5000., &interior));
    EMIT(interior.layer); EMIT(interior.temperature_k); EMIT(interior.pressure_pa);
    failure(deeptime_v3_query_interior(p, 0, 0, 0, 5000., &interior), DT_ERR_INVALID_CONFIG);
    for (int mega = 0; mega < 2; ++mega) {
        DtRealizationV3 r = config(mega);
        DtEvaluatorV3 *e;
        r.struct_size = 4;
        failure(deeptime_v3_evaluator_create(p, &r, &e), DT_ERR_INVALID_CONFIG);
        r.struct_size = sizeof r;
        OK(deeptime_v3_evaluator_create(p, &r, &e));
        sample(e, NULL, r);
        OK(deeptime_v3_evaluator_free(e));
        failure(deeptime_v3_evaluator_free(e), DT_ERR_INVALID_CONFIG);
    }
    OK(deeptime_v3_planet_free(p));
}

static void overlay(const char *path) {
    DtPlanetV3 *p;
    DtEvaluatorV3 *e;
    DtOverlayEngineV3 *engine;
    DtOverlaySnapshotV3 *before, *after;
    DtRealizationV3 r = config(1);
    OK(deeptime_v3_planet_open(path, 2, &p));
    OK(deeptime_v3_evaluator_create(p, &r, &e));
    OK(deeptime_v3_overlay_engine_create(p, 16, &engine));
    OK(deeptime_v3_planet_free(p));
    OK(deeptime_v3_overlay_acquire_snapshot(engine, &before));
    DtOverlayCommandV3 cmd = {.struct_size = sizeof cmd, .kind = DT_POINT_RELEASE,
        .seq = 1, .origin = "consumer", .dir_unit = {0, 0, 1}, .mass_kg = 150., .tracer = "unknown"};
    failure(deeptime_v3_overlay_apply_command(engine, &cmd), DT_ERR_INVALID_CONFIG);
    cmd.tracer = "volcanic_ash";
    OK(deeptime_v3_overlay_apply_command(engine, &cmd));
    OK(deeptime_v3_overlay_step_days(engine, 1));
    OK(deeptime_v3_overlay_acquire_snapshot(engine, &after));
    OK(deeptime_v3_overlay_engine_free(engine));
    sample(e, before, r);
    sample(e, after, r);
    size_t n;
    OK(deeptime_v3_overlay_export_cubemap(after, NULL, 0, &n));
    uint8_t *bytes = malloc(n);
    assert(bytes && n >= 4);
    failure(deeptime_v3_overlay_export_cubemap(after, bytes, n-1, &n), DT_ERR_INVALID_CONFIG);
    OK(deeptime_v3_overlay_export_cubemap(after, bytes, n, &n));
    assert(!memcmp(bytes, "DTCM", 4));
    assert(fwrite(bytes, n, 1, stdout) == 1);
    free(bytes);
    OK(deeptime_v3_overlay_release_snapshot(before));
    OK(deeptime_v3_overlay_release_snapshot(after));
    OK(deeptime_v3_evaluator_free(e));
}

int main(int argc, char **argv) {
    assert(argc == 5 && DEEPTIME_ABI_V3 == 3);
    base(argv[1], argv[3], 1);
    base(argv[2], argv[3], 2);
    overlay(argv[4]);
    return 0;
}
