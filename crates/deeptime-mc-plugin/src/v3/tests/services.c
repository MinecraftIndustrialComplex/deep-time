/* SPDX-License-Identifier: MPL-2.0 */
#include "mic_native.h"
#include "../services_v3.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static const void *lookup(const MicNativeHost *host, const char *name) {
    const void *table = NULL;
    uint32_t version = 0;
    assert(host->service_lookup(host, (const uint8_t *)name, strlen(name), 3, 0, &table, &version) == 0);
    assert(table && version == (3u << 16));
    return table;
}

int main(int argc, char **argv) {
    assert(argc == 3);
    const MicNativeHost *host = NULL;
    MicPluginId plugin = 0;
    assert(mic_native_host_start(1, 1) == 0);
    assert(mic_native_host_load_plugin((const uint8_t *)"deeptime", 8, (const uint8_t *)argv[1], strlen(argv[1]), &plugin) == 0);
    assert(mic_native_host_table(&host) == 0);
    const DtMcPlanetV3 *planet = lookup(host, "deeptime.planet");
    const DtMcDynamicsV3 *dynamics = lookup(host, "deeptime.dynamics");
    const DtMcProjectionV3 *projection = lookup(host, "deeptime.projection");
    const DtMcSitesV3 *sites = lookup(host, "deeptime.sites");
    const DtMcProvincesV3 *provinces = lookup(host, "deeptime.provinces");
    const DtMcInteriorV3 *interior = lookup(host, "deeptime.interior");
    DtMcAddress addr = {0, "codec", "orbis", 10};
    assert(planet->create_registry(32 << 20, &addr.registry) == 0);
    uint64_t owner = 0, epoch = 0;
    DtMcLease old = NULL, current = NULL;
    assert(planet->acquire(addr, &old) == 5);
    assert(planet->register_planet(addr, argv[2], &owner) == 0);
    assert(planet->acquire(addr, &old) == 0);
    assert(dynamics->command_json(addr,
        "{\"seq\":1,\"origin\":\"probe\",\"effective_day\":0,\"action\":{\"type\":\"solar_flux_multiplier\",\"factor\":0.9}}") == 0);
    assert(dynamics->advance(addr, owner, 0, 1, &epoch) == 0 && epoch == 1);
    assert(dynamics->advance(addr, owner, 0, 1, &epoch) == 1);
    assert(planet->acquire(addr, &current) == 0);
    DtMcPin pin;
    assert(planet->pin(current, &pin) == 0 && pin.elapsed_days == 1);
    assert(planet->unload(addr) == 0);
    assert(planet->close_registry(addr.registry) == 0);
    assert(planet->pin(old, &pin) == 0 && pin.overlay_epoch == 0 && pin.base_epoch == 1);
    size_t count = 0;
    DtMcSite site;
    assert(sites->count(old, &count) == 0 && count == 1);
    assert(sites->get(old, 0, &site) == 0 && site.radius_m > 0);
    assert(provinces->count(old, &count) == 0 && count == 0);
    double direction[3];
    float bounds[2];
    assert(projection->block_to_sphere(old, 262144, 786432, &direction) == 0);
    assert(projection->surface_bounds(old, 4, .5, .5, .5, .5, &bounds) == 0 && bounds[0] <= bounds[1]);
    DtMcInterior sample;
    assert(interior->sample(old, 262144, 786432, 6000000, &sample) == 0 && sample.layer == 4);
    assert(planet->release(old) == 0 && planet->release(current) == 0);
    assert(mic_native_host_shutdown() == 0);
    puts("C verified all six v3 service lookups, command, day advance and held lease after unload");
    return 0;
}
