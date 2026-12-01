// SPDX-License-Identifier: MPL-2.0
//! Compiles `src/v3/services_v3.h` with C11 static assertions generated from the Rust
//! `repr(C)` service structs and tables, so any size, alignment, field offset or
//! field width drift between the header and the published mic-native tables fails.

use deeptime_mc_plugin::v3::services::{
    Address, Climate, ClimateService, DynamicsService, Interior, InteriorService, Pin,
    PlanetService, ProjectionService, Province, ProvincesService, Site, SiteInfo, SitesService,
};
use std::fmt::Write as _;
use std::fs;
use std::mem::{align_of, offset_of, size_of};
use std::process::Command;

fn field_size<T, F>(_: fn(&T) -> &F) -> usize {
    size_of::<F>()
}

macro_rules! layout {
    ($src:ident, $rust:ident => $c:ident { $($field:ident),+ $(,)? }) => {{
        let name = stringify!($c);
        writeln!($src, "_Static_assert(sizeof({name}) == {}, \"sizeof {name}\");", size_of::<$rust>()).unwrap();
        writeln!($src, "_Static_assert(_Alignof({name}) == {}, \"alignof {name}\");", align_of::<$rust>()).unwrap();
        $(
            let field = stringify!($field);
            writeln!(
                $src,
                "_Static_assert(offsetof({name}, {field}) == {} && sizeof((({name} *)0)->{field}) == {}, \"{name}.{field}\");",
                offset_of!($rust, $field),
                field_size(|s: &$rust| &s.$field),
            )
            .unwrap();
        )+
    }};
}

#[test]
fn services_header_matches_rust_tables() {
    let mut src =
        String::from("#include \"services_v3.h\"\n#include <stddef.h>\n#include <stdint.h>\n");
    layout!(src, Address => DtMcAddress { registry, save, dimension, generation });
    layout!(src, Pin => DtMcPin {
        planet, realization, catalog, base_epoch, overlay_epoch, elapsed_days,
    });
    layout!(src, PlanetService => DtMcPlanetV3 {
        create_registry, close_registry, register_planet, unload, acquire, release, pin,
    });
    layout!(src, DynamicsService => DtMcDynamicsV3 { advance, command_json });
    layout!(src, Site => DtMcSite { id, dir, radius_m });
    layout!(src, SiteInfo => DtMcSiteInfo {
        id, dir, radius_m, birth_time_s, tonnage_kg, forming_event, kind_id, commodity,
        category, grade, top_depth_m, bottom_depth_m, reserved,
    });
    layout!(src, SitesService => DtMcSitesV3 {
        count, get, count_filtered, get_info, get_json,
    });
    layout!(src, ProjectionService => DtMcProjectionV3 { block_to_sphere, surface_bounds });
    layout!(src, Province => DtMcProvince { id, centroid, area_m2, arable });
    layout!(src, ProvincesService => DtMcProvincesV3 { count, get });
    layout!(src, Interior => DtMcInterior {
        layer, temperature_k, pressure_pa, gravity_m_s2, melt_fraction,
    });
    layout!(src, InteriorService => DtMcInteriorV3 { sample });
    layout!(src, Climate => DtMcClimate {
        latitude_rad, longitude_rad, surface_elevation_m, altitude_m, temp_k, surface_temp_k,
        seasonal_amplitude_k, precip_mm_yr, aridity_index, koppen, flags, monthly_temp_k,
        monthly_precip_mm,
    });
    layout!(src, ClimateService => DtMcClimateV3 { sample });
    writeln!(
        src,
        "_Static_assert(sizeof(DtMcLease) == {}, \"DtMcLease\");",
        size_of::<usize>()
    )
    .unwrap();

    let dir = std::env::temp_dir().join(format!("deeptime-mc-layout-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let c_src = dir.join("layout.c");
    fs::write(&c_src, &src).unwrap();
    let output = Command::new("cc")
        .args([
            "-std=c11",
            "-pedantic",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-fsyntax-only",
        ])
        .arg(format!("-I{}/src/v3", env!("CARGO_MANIFEST_DIR")))
        .arg(&c_src)
        .output()
        .expect("failed to invoke the C compiler");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        output.status.success(),
        "services_v3.h disagrees with the Rust service tables:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
