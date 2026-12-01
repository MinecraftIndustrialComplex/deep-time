// SPDX-License-Identifier: MPL-2.0
use deeptime_format::v3::{ContainerProfile, ContainerStore};
use deeptime_live::{
    LiveAction, LiveBaseline, LiveCommand, LiveDynamicsEngine, LiveGridSpec, LiveOverlaySnapshot,
    TracerSpec, export_cubemap,
};
use deeptime_model::{
    DenseFieldPlane, FieldBuffer, FieldId, ReadModel, Realization, VerticalBudget,
};
use deeptime_synth::v3::{MaterialEvaluator, VoxelKind, WorldProjection, two_age_specimen};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

fn run(cmd: &mut Command) -> Output {
    let output = cmd.output().unwrap_or_else(|err| panic!("{cmd:?}: {err}"));
    assert!(
        output.status.success(),
        "{cmd:?}: {}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn crate_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn shared_library() -> PathBuf {
    let deps = env::current_exe().unwrap();
    deps.parent().unwrap().join(format!(
        "{}deeptime_ffi{}",
        env::consts::DLL_PREFIX,
        env::consts::DLL_SUFFIX
    ))
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(parent: &Path, label: &str) -> Self {
        let path = parent.join(format!("deeptime-v3-{label}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn reference(
    bytes: &mut Vec<u8>,
    model: &Arc<ReadModel>,
    mega: bool,
    overlay: Option<&LiveOverlaySnapshot>,
) {
    let width = if mega { 2_097_152 } else { 65_536 };
    let mut config = Realization::orbis_mega(width);
    if !mega {
        config.vertical = VerticalBudget::tall_80();
    }
    let budget = config.vertical;
    let project = WorldProjection::new(config, model.body_params.radius_m).unwrap();
    let x = width * 3 / 8;
    let p = project.block_to_sphere(x, x).unwrap();
    let e = MaterialEvaluator::new(model.clone(), project).unwrap();
    let c = e.evaluate_column_with_overlay(x, x, overlay).unwrap();
    macro_rules! emit {
        ($($value:expr),+ $(,)?) => { $(bytes.extend(($value).to_ne_bytes());)+ };
    }
    emit!(p.face);
    for d in p.dir_unit {
        emit!(d);
    }
    emit!(p.u_face, p.v_face);
    for row in p.jacobian_m_per_unit {
        for d in row {
            emit!(d);
        }
    }
    emit!(p.canonical_bx, p.canonical_bz);
    emit!(
        c.base.cell,
        c.base.elevation_m,
        c.surface_y,
        c.base.ocean_floor_y,
        c.base.moho_y,
        c.base.cmb_y,
        c.base.icb_y,
        c.base.surface_material.0,
        u8::from(c.overlay.is_some()),
        c.overlay.map_or(0, |s| s.overlay_epoch),
        c.snow_voxels,
        c.sea_ice_voxels,
        c.overlay.map_or(c.base.surface_temp_k, |s| s.temp_k),
        c.overlay.map_or(0., |s| s.snow_depth_m),
        c.overlay.map_or(0., |s| s.sea_ice_m),
        c.overlay.map_or(0., |s| s.fallout_kg_m2)
    );
    for y in [c.base.ocean_floor_y, budget.min_y, budget.max_y] {
        let v = e.evaluate_voxel_with_overlay(x, y, x, overlay).unwrap();
        let kind: u32 = match v.kind {
            VoxelKind::Air => 0,
            VoxelKind::Water => 1,
            VoxelKind::Ice => 2,
            VoxelKind::Snow => 3,
            VoxelKind::Bedrock => 4,
            VoxelKind::Mantle => 5,
            VoxelKind::OuterCoreLiquid => 6,
            VoxelKind::InnerCoreSolid => 7,
        };
        emit!(
            kind,
            v.material_id.map_or(u32::MAX, |m| u32::from(m.0)),
            u8::from(v.is_cave),
            v.formation_id.0,
            v.ore_grade,
            v.temperature_k,
            v.fallout_kg_m2
        );
    }
    let (lo, hi) = e
        .query_surface_bounds(p.face, p.u_face, p.u_face, p.v_face, p.v_face)
        .unwrap();
    emit!(lo, hi);
}

#[test]
fn linked_c11_matches_rust_on_archives_and_leased_snapshots() {
    let tmp = TempDir::new(&env::temp_dir(), "link");
    let binary = tmp.0.join("c-v3");
    let obj = tmp.0.join("c-v3.o");
    let mut clang = Command::new("clang");
    // The dev shell supplies unwrapped Clang and a separate libc development output.
    if cfg!(target_os = "linux")
        && let Some(cc) = env::var_os("NIX_CC")
    {
        let libc_dev =
            fs::read_to_string(Path::new(&cc).join("nix-support/orig-libc-dev")).unwrap();
        clang
            .arg("-isystem")
            .arg(Path::new(libc_dev.trim()).join("include"));
    }
    run(clang
        .args([
            "-std=c11",
            "-pedantic",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-c",
            "-I",
        ])
        .arg(crate_dir().join("include"))
        .arg(crate_dir().join("tests/consumers/v3.c"))
        .arg("-o")
        .arg(&obj));
    let lib = shared_library();
    run(Command::new("cc")
        .arg(&obj)
        .arg(&lib)
        .arg(format!("-Wl,-rpath,{}", lib.parent().unwrap().display()))
        .arg("-o")
        .arg(&binary));

    // ContainerStore fsyncs every blob. Keep the disposable archive on tmpfs when
    // available, with the executable on the normal, executable temp filesystem.
    let shm = Path::new("/dev/shm");
    let archives = TempDir::new(if shm.is_dir() { shm } else { &tmp.0 }, "archives");
    let dir = &archives.0;
    let history = dir.join("two-age.dtrun");
    let run_store = ContainerStore::create(&history).unwrap();
    let mut consumer = Command::new(binary);
    let mut expected = Vec::new();
    for epoch in [1, 2] {
        let model = Arc::new(two_age_specimen(epoch).unwrap());
        let path = dir.join(format!("epoch-{epoch}.dtplanet"));
        ContainerStore::create(&path)
            .unwrap()
            .save_read_model(ContainerProfile::Planet, &model)
            .unwrap();
        run_store
            .save_read_model(ContainerProfile::Run, &model)
            .unwrap();
        consumer.arg(path);
        // +Z face center, exactly on the positive side of both central cell boundaries.
        let n = model.face_res as usize;
        let cell = (4 * n + n / 2) * n + n / 2;
        let FieldBuffer::F32(values) = &model.fields[&FieldId(30)].buffer else {
            panic!("fixture elevation type")
        };
        expected.extend(f64::from(values[cell]).to_ne_bytes());
        let core = model.interior[cell].sample_at_depth(5000., model.body_params.radius_m);
        assert_eq!(core.layer, deeptime_model::InteriorLayerKind::Crust);
        expected.extend(0u32.to_ne_bytes());
        expected.extend(core.temperature_k.to_ne_bytes());
        expected.extend(core.pressure_pa.to_ne_bytes());
        for mega in [false, true] {
            reference(&mut expected, &model, mega, None);
        }
    }

    let mut model = two_age_specimen(2).unwrap();
    // Explicit synthetic rainfall for the live scenario. Base comparisons above use the original fixture.
    let precip = model
        .field_catalog
        .get_by_name("climate.precip_m_s")
        .unwrap()
        .id;
    model.fields.insert(
        precip,
        DenseFieldPlane {
            field_id: precip,
            face_res: model.face_res,
            buffer: FieldBuffer::F32(vec![1e-8; model.cell_count()]),
        },
    );
    let model = Arc::new(model);
    let wet = dir.join("live.dtplanet");
    let id = ContainerStore::create(&wet)
        .unwrap()
        .save_read_model(ContainerProfile::Planet, &model)
        .unwrap();
    let baseline =
        LiveBaseline::from_read_model(&model, id, LiveGridSpec::new(16).unwrap()).unwrap();
    let mut engine = LiveDynamicsEngine::new(
        baseline,
        vec![TracerSpec::volcanic_ash(), TracerSpec::fallout_cs137()],
    )
    .unwrap();
    reference(&mut expected, &model, true, Some(&engine.snapshot()));
    engine
        .apply_command(LiveCommand::new(
            1,
            0,
            "consumer",
            LiveAction::PointRelease {
                pos_unit: [0., 0., 1.],
                tracer: "volcanic_ash".into(),
                mass_kg: 150.,
            },
        ))
        .unwrap();
    let next = engine.step_days(1).unwrap();
    reference(&mut expected, &model, true, Some(&next));
    expected.extend(export_cubemap(&next).unwrap());

    let actual = run(consumer.arg(history).arg(wet)).stdout;
    assert_eq!(actual.len(), expected.len());
    assert_eq!(
        actual.iter().zip(&expected).position(|(a, b)| a != b),
        None,
        "C output diverges from Rust at byte offset"
    );
}

#[test]
fn ctypes_queries_all_projections_and_thread_local_errors() {
    run(Command::new("python3")
        .arg(crate_dir().join("tests/consumers/smoke.py"))
        .arg(shared_library()));
}
