// SPDX-License-Identifier: MPL-2.0
//! Compiles `include/deeptime_v3.h` with C11 static assertions generated from the Rust
//! `repr(C)` definitions, so any size, alignment, field offset, field width or constant
//! drift between the header and the Rust ABI fails to compile.

use deeptime_ffi::v3::*;
use deeptime_model::ErrorCode;
use std::fmt::Write as _;
use std::fs;
use std::mem::{align_of, offset_of, size_of};
use std::process::Command;

fn field_size<T, F>(_: fn(&T) -> &F) -> usize {
    size_of::<F>()
}

macro_rules! layout {
    ($src:ident, $ty:ident { $($field:ident),+ $(,)? }) => {{
        let name = stringify!($ty);
        writeln!($src, "_Static_assert(sizeof({name}) == {}, \"sizeof {name}\");", size_of::<$ty>()).unwrap();
        writeln!($src, "_Static_assert(_Alignof({name}) == {}, \"alignof {name}\");", align_of::<$ty>()).unwrap();
        $(
            let field = stringify!($field);
            writeln!(
                $src,
                "_Static_assert(offsetof({name}, {field}) == {} && sizeof((({name} *)0)->{field}) == {}, \"{name}.{field}\");",
                offset_of!($ty, $field),
                field_size(|s: &$ty| &s.$field),
            )
            .unwrap();
        )+
    }};
}

macro_rules! constants {
    ($src:ident, $($name:ident = $value:expr),+ $(,)?) => {
        $(writeln!(
            $src,
            "_Static_assert({0} == {1}u, \"{0}\");",
            stringify!($name),
            $value
        )
        .unwrap();)+
    };
}

#[test]
fn v3_header_matches_rust_layouts_and_constants() {
    let mut src =
        String::from("#include \"deeptime_v3.h\"\n#include <stddef.h>\n#include <stdint.h>\n");
    layout!(
        src,
        DtRealizationV3 {
            struct_size,
            projection,
            circumference_units,
            min_y,
            max_y,
            sea_level_y,
            depth_mode,
            land_m_per_unit,
            ocean_m_per_unit,
        }
    );
    layout!(
        src,
        DtProjectedPointV3 {
            struct_size,
            face,
            dir_unit,
            u_face,
            v_face,
            jacobian_m_per_unit,
            canonical_bx,
            canonical_bz,
        }
    );
    layout!(
        src,
        DtColumnSampleV3 {
            struct_size,
            cell,
            elevation_m,
            surface_y,
            ocean_floor_y,
            moho_y,
            cmb_y,
            icb_y,
            surface_material,
            has_overlay,
            overlay_epoch,
            snow_voxels,
            sea_ice_voxels,
            temperature_k,
            snow_depth_m,
            sea_ice_m,
            fallout_kg_m2,
        }
    );
    layout!(
        src,
        DtVoxelSampleV3 {
            struct_size,
            kind,
            material_id,
            is_cave,
            formation_id,
            ore_grade,
            temperature_k,
            fallout_kg_m2,
        }
    );
    layout!(
        src,
        DtInteriorSampleV3 {
            struct_size,
            layer,
            temperature_k,
            pressure_pa,
            gravity_m_s2,
            melt_fraction,
            relative_hardness,
            moho_depth_m,
            lab_depth_m,
            cmb_depth_m,
            icb_depth_m,
        }
    );
    layout!(
        src,
        DtOverlayCommandV3 {
            struct_size,
            kind,
            seq,
            effective_day,
            origin,
            tracer,
            dir_unit,
            mass_kg,
            radius_m,
            solar_multiplier,
            aerosol_mass_tg,
            decay_days,
            heat_w_m2,
        }
    );
    writeln!(
        src,
        "_Static_assert(sizeof(DtStatus) == {}, \"DtStatus\");",
        size_of::<DtStatus>()
    )
    .unwrap();
    constants!(
        src,
        DEEPTIME_ABI_V3 = DEEPTIME_ABI_V3,
        DT_EPOCH_LATEST = DT_EPOCH_LATEST,
        DT_MATERIAL_NONE = DT_MATERIAL_NONE,
        DT_OK = ErrorCode::Ok as u32,
        DT_ERR_INVALID_CONFIG = ErrorCode::InvalidConfig as u32,
        DT_ERR_CATALOG_VALIDATION = ErrorCode::CatalogValidation as u32,
        DT_ERR_UNKNOWN_MATERIAL = ErrorCode::UnknownMaterial as u32,
        DT_ERR_UNKNOWN_FIELD = ErrorCode::UnknownField as u32,
        DT_ERR_UNKNOWN_PLANET = ErrorCode::UnknownPlanet as u32,
        DT_ERR_NUMERICAL_DIVERGENCE = ErrorCode::NumericalDivergence as u32,
        DT_ERR_CONSERVATION_VIOLATION = ErrorCode::ConservationViolation as u32,
        DT_ERR_EXECUTOR_FAILURE = ErrorCode::ExecutorFailure as u32,
        DT_ERR_GPU_DEVICE_ERROR = ErrorCode::GpuDeviceError as u32,
        DT_ERR_CORRUPT_ARCHIVE = ErrorCode::CorruptArchive as u32,
        DT_ERR_UNSUPPORTED_VERSION = ErrorCode::UnsupportedVersion as u32,
        DT_ERR_RESOURCE_BUDGET_EXCEEDED = ErrorCode::ResourceBudgetExceeded as u32,
        DT_ERR_CANCELLED = ErrorCode::Cancelled as u32,
        DT_ERR_IO = ErrorCode::Io as u32,
        DT_CUBE_CROSS_NET = DT_CUBE_CROSS_NET,
        DT_EQUATORIAL_STRIP = DT_EQUATORIAL_STRIP,
        DT_CYLINDRICAL = DT_CYLINDRICAL,
        DT_SINGLE_RADIAL_COLUMN = DT_SINGLE_RADIAL_COLUMN,
        DT_MULTI_SHELL = DT_MULTI_SHELL,
        DT_AIR = DT_AIR,
        DT_WATER = DT_WATER,
        DT_ICE = DT_ICE,
        DT_SNOW = DT_SNOW,
        DT_BEDROCK = DT_BEDROCK,
        DT_MANTLE = DT_MANTLE,
        DT_OUTER_CORE_LIQUID = DT_OUTER_CORE_LIQUID,
        DT_INNER_CORE_SOLID = DT_INNER_CORE_SOLID,
        DT_LAYER_CRUST = DT_LAYER_CRUST,
        DT_LAYER_LITHOSPHERIC_MANTLE = DT_LAYER_LITHOSPHERIC_MANTLE,
        DT_LAYER_ASTHENOSPHERIC_MANTLE = DT_LAYER_ASTHENOSPHERIC_MANTLE,
        DT_LAYER_OUTER_CORE_LIQUID = DT_LAYER_OUTER_CORE_LIQUID,
        DT_LAYER_INNER_CORE_SOLID = DT_LAYER_INNER_CORE_SOLID,
        DT_SOLAR_MULTIPLIER = DT_SOLAR_MULTIPLIER,
        DT_STRATOSPHERIC_AEROSOL = DT_STRATOSPHERIC_AEROSOL,
        DT_POINT_RELEASE = DT_POINT_RELEASE,
        DT_MAGMA_PULSE = DT_MAGMA_PULSE,
    );

    let tmp = std::env::temp_dir().join(format!("deeptime-v3-layout-{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();
    let c_src = tmp.join("layout.c");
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
        .arg(format!("-I{}/include", env!("CARGO_MANIFEST_DIR")))
        .arg(&c_src)
        .output()
        .expect("failed to invoke the C compiler");
    let _ = fs::remove_dir_all(&tmp);
    assert!(
        output.status.success(),
        "deeptime_v3.h disagrees with the Rust ABI:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
