// SPDX-License-Identifier: MPL-2.0
use super::dtva::{DtvaReader, DtvaWriter, Encoding, SECTION_VOLUME, SectionBlocks, Voxel};
use super::*;
use deeptime_model::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "deeptime-v3-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn store(&self) -> ContainerStore {
        ContainerStore::create(self.0.join("archive")).unwrap()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn model() -> ReadModel {
    let spec = PlanetSpec::earthlike();
    let material_catalog = MaterialCatalog::earthlike_default().unwrap();
    let granite = material_catalog.resolve("granite").unwrap();
    let id = StableId(u64::MAX - 6);
    let fields = [
        (30, FieldBuffer::F32(vec![0.125; 6])),
        (
            1,
            FieldBuffer::F64(vec![-0.0, f64::from_bits(1), 0.64, 1.25, -7.0, 2.0]),
        ),
        (32, FieldBuffer::U16(vec![granite.0; 6])),
        (901, FieldBuffer::U32(vec![u32::MAX; 6])),
    ]
    .into_iter()
    .map(|(id, buffer)| {
        (
            FieldId(id),
            DenseFieldPlane {
                field_id: FieldId(id),
                face_res: 1,
                buffer,
            },
        )
    })
    .collect();
    let mut catalog = FieldCatalog::core_default();
    let mut custom = catalog.get_by_id(FieldId(32)).unwrap().clone();
    custom.id = FieldId(901);
    custom.name = "fantasy.channel".into();
    custom.dtype = FieldDType::U32;
    catalog.register(custom).unwrap();
    let era = SimEra::Custom("recent".into());
    let unit = StrataUnit {
        formation_id: id,
        material_id: granite,
        deposited_thickness_m: 2.0,
        remaining_thickness_m: 1.0,
        birth_time_s: 12345.678901234567,
        attained_pt: Some((0.25, 0.75)),
        thermal_maturity: 0.5,
    };
    let node = ProvinceNode {
        stable_id: id,
        centroid_unit: [0.0, 1.0, 0.0],
        area_m2: 100.0,
        mean_elevation_m: 12.0,
        arable_fraction: 0.3,
        is_ocean: false,
        has_natural_harbor: true,
        mineral_sites: vec![id],
    };
    ReadModel {
        run_id: RunId(ContentHash::of_bytes(b"run")),
        era: era.clone(),
        epoch: 123,
        sim_time_s: 51.248178375505404,
        face_res: 1,
        body_params: PlanetBodyParams::earth_present(&spec),
        spec,
        material_catalog,
        field_catalog: catalog,
        fields,
        strata: vec![
            StrataStack {
                units: vec![unit],
                truncation_index: 1
            };
            6
        ],
        interior: vec![InteriorProfile::earth_oceanic_default(); 6],
        anchored_headers: vec![AnchoredHeader {
            stable_id: id,
            kind_id: AnchoredKindId(5),
            pos_unit: [1.0, 0.0, 0.0],
            tangent_east: [0.0, 1.0, 0.0],
            birth_time_s: 2.0,
            death_time_s: Some(3.0),
            footprint_radius_m: 12.0,
            host_carrier_id: id,
            era: era.clone(),
        }],
        anchored_payloads: BTreeMap::from([(id, json!({"ore": 0.12345678901234568}))]),
        events: vec![CausalEvent {
            stable_id: id,
            kind: "tectonic.impact".into(),
            era,
            epoch: 123,
            sim_time_s: 12.0,
            pos_unit: None,
            causes: vec![StableId(6)],
            payload: json!({"grade": 2}),
        }],
        provinces: ProvinceGraph {
            nodes: vec![node],
            edges: vec![ProvinceEdge {
                from: id,
                to: id,
                kind: CorridorKind::LandBorder,
                length_m: 4.0,
                traversal_cost: 1.0,
            }],
        },
    }
}

fn round_trip(p: ContainerProfile) {
    let m = model();
    let temp = Temp::new();
    assert_eq!(
        temp.store().save_read_model(p, &m).unwrap(),
        m.compute_planet_id()
    );
    let loaded = ContainerStore::open(temp.0.join("archive"))
        .unwrap()
        .load_read_model(p)
        .unwrap();
    assert_eq!(loaded.compute_planet_id(), m.compute_planet_id());
    assert_eq!(
        loaded
            .field_catalog
            .get_by_name("fantasy.channel")
            .unwrap()
            .id,
        FieldId(901)
    );
    assert_eq!(
        loaded.material_catalog.resolve("granite").unwrap(),
        m.material_catalog.resolve("granite").unwrap()
    );
    assert_eq!(loaded, m);
}

#[test]
fn run_snapshot_round_trip() {
    round_trip(ContainerProfile::Run);
}

#[test]
fn planet_snapshot_round_trip() {
    round_trip(ContainerProfile::Planet);
}

#[test]
fn client_snapshot_round_trip() {
    round_trip(ContainerProfile::PlanetClient);
}

#[test]
fn export_snapshot_round_trip() {
    round_trip(ContainerProfile::Export);
}

#[test]
fn slim_export_contains_only_selected_fields_and_synth_tables() {
    let temp = Temp::new();
    let s = temp.store();
    let m = model();
    assert!(s.export_planet_client(&m, &[FieldId(99)]).is_err());
    let id = s
        .export_planet_client(&m, &[FieldId(30), FieldId(901)])
        .unwrap();
    assert_eq!(s.source_planet_id().unwrap(), Some(m.compute_planet_id()));
    assert_ne!(id, m.compute_planet_id());
    let root = temp.0.join("archive");
    let manifest: Value =
        serde_json::from_slice(&fs::read(root.join("manifest.json")).unwrap()).unwrap();
    assert!(manifest.get("events").is_none() && manifest.get("provinces").is_none());
    assert!(!root.join("epochs").exists() && !root.join("checkpoints").exists());
    assert!(s.load_planet_client(id, id).is_err());
    assert!(
        s.load_planet_client(m.compute_planet_id(), m.compute_planet_id())
            .is_err()
    );
    let loaded = s.load_planet_client(m.compute_planet_id(), id).unwrap();
    assert_eq!(loaded.compute_planet_id(), id);
    assert_eq!(
        loaded.fields.keys().copied().collect::<Vec<_>>(),
        [FieldId(30), FieldId(901)]
    );
    assert!(loaded.events.is_empty() && loaded.provinces.nodes.is_empty());
    assert_eq!(loaded.anchored_headers, m.anchored_headers);
    assert_eq!(loaded.anchored_payloads, m.anchored_payloads);
    assert_eq!(loaded.strata, m.strata);
    assert_eq!(loaded.interior, m.interior);
    assert_eq!(loaded.field_catalog, m.field_catalog);
    assert_eq!(loaded.material_catalog, m.material_catalog);
    assert!(s.save_checkpoint(1, b"no").is_err());
}

#[test]
fn commit_boundary_and_immutable_run_epochs() {
    let temp = Temp::new();
    let s = temp.store();
    let root = temp.0.join("archive");
    let first = model();
    s.save_read_model(ContainerProfile::Run, &first).unwrap();
    fs::write(root.join("manifest.json.tmp"), b"partial").unwrap();
    super::blob::put(&root, b"uncommitted next epoch").unwrap();
    fs::write(root.join("blobs/half.blob.tmp"), b"truncated").unwrap();
    let reopened = ContainerStore::open(&root).unwrap();
    assert_eq!(reopened.load_read_model(first.epoch).unwrap(), first);
    let mut second = first.clone();
    second.epoch += 1;
    assert!(reopened.load_read_model(second.epoch).is_err());
    reopened
        .save_read_model(ContainerProfile::Run, &second)
        .unwrap();
    reopened
        .save_read_model(ContainerProfile::Run, &second)
        .unwrap();
    assert_eq!(reopened.load_read_model(first.epoch).unwrap(), first);
    assert_eq!(
        reopened.load_read_model(ContainerProfile::Run).unwrap(),
        second
    );
    second.anchored_payloads.clear();
    assert!(
        reopened
            .save_read_model(ContainerProfile::Run, &second)
            .is_err()
    );
    assert_eq!(
        reopened
            .load_read_model(second.epoch)
            .unwrap()
            .anchored_payloads,
        first.anchored_payloads
    );
}

#[test]
fn lossy_json_cannot_publish_over_committed_epoch() {
    let t = Temp::new();
    let s = t.store();
    let original = model();
    s.save_read_model(ContainerProfile::Run, &original).unwrap();
    let mut invalid = original.clone();
    invalid.epoch += 1;
    invalid.anchored_headers[0].death_time_s = Some(f64::NAN);
    assert!(s.save_read_model(ContainerProfile::Run, &invalid).is_err());
    assert_eq!(s.load_read_model(ContainerProfile::Run).unwrap(), original);
}

#[test]
fn relocated_export_reopens_cold_and_rejects_catalog_or_planet_id_mismatch() {
    let source = Temp::new();
    let destination = Temp::new();
    let m = model();
    source
        .store()
        .save_read_model(ContainerProfile::Export, &m)
        .unwrap();
    let path = destination.0.join("relocated.dtexport");
    fs::rename(source.0.join("archive"), &path).unwrap();
    let moved = ContainerStore::open(&path).unwrap();
    assert_eq!(moved.load_read_model(ContainerProfile::Export).unwrap(), m);
    let root = path.join("manifest.json");
    let original: Value = serde_json::from_slice(&fs::read(&root).unwrap()).unwrap();
    for key in ["catalog_digest", "planet_id"] {
        let mut bad = original.clone();
        bad[key] = json!(ContentHash::ZERO);
        fs::write(&root, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert_eq!(
            moved
                .load_read_model(ContainerProfile::Export)
                .unwrap_err()
                .code,
            ErrorCode::CorruptArchive
        );
    }
}

#[test]
fn referenced_blob_corruption_missing_and_truncation_fail_explicitly() {
    let t = Temp::new();
    let s = t.store();
    s.save_read_model(ContainerProfile::Planet, &model())
        .unwrap();
    let root = t.0.join("archive");
    let m: Value = serde_json::from_slice(&fs::read(root.join("manifest.json")).unwrap()).unwrap();
    let hex = m["fields"][0]["values_le"]["sha256"].as_str().unwrap();
    let blob = root
        .join("blobs")
        .join(&hex[..2])
        .join(format!("{hex}.blob"));
    let original = fs::read(&blob).unwrap();
    let mut altered = original.clone();
    *altered.last_mut().unwrap() ^= 1;
    for bytes in [Vec::new(), original[..original.len() - 1].to_vec(), altered] {
        fs::write(&blob, bytes).unwrap();
        assert_eq!(
            s.load_read_model(ContainerProfile::Planet)
                .unwrap_err()
                .code,
            ErrorCode::CorruptArchive
        );
    }
    fs::remove_file(blob).unwrap();
    assert_eq!(
        s.load_read_model(ContainerProfile::Planet)
            .unwrap_err()
            .code,
        ErrorCode::CorruptArchive
    );
}

#[test]
fn multi_block_checkpoints_and_forensic_payloads() {
    let temp = Temp::new();
    let s = temp.store();
    let raw = vec![187; 1024 * 1024 + 37];
    let h = s.save_checkpoint(7, &raw).unwrap();
    assert_eq!(h, ContentHash::of_bytes(&raw));
    assert_eq!(s.load_checkpoint(h).unwrap(), raw);
    assert!(s.save_checkpoint(7, b"different").is_err());
    let empty = s.save_checkpoint(8, b"").unwrap();
    assert_eq!(s.load_checkpoint(empty).unwrap(), b"");
    let header = FailureBundleHeader {
        run_id: RunId(h),
        last_accepted_epoch: 7,
        failing_epoch: 8,
        failing_stage: "test".into(),
        error_message: "example".into(),
        baseline_hash: h,
        offending_cells: vec![7],
        replay_command: "example replay".into(),
    };
    let payload = json!({"input": [1, "two"]});
    let path = s.write_failure_bundle(&header, &payload).unwrap();
    assert_eq!(
        s.read_failure_bundle(&path).unwrap(),
        FailureBundle { header, payload }
    );
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b" ")
        .unwrap();
    assert_eq!(
        s.read_failure_bundle(path).unwrap_err().code,
        ErrorCode::CorruptArchive
    );
}

fn pin() -> PlanetView {
    PlanetView {
        planet_id: PlanetId(ContentHash::of_bytes(b"planet")),
        realization_id: RealizationId(ContentHash::of_bytes(b"realization")),
        catalog_digest: CatalogDigest(ContentHash::of_bytes(b"catalog")),
        base_epoch: 13,
        overlay_epoch: 66,
    }
}

fn voxel(i: usize) -> Voxel {
    Voxel {
        material_id: MaterialId(i as u16),
        ore_grade: -(i as f32) / 8.0,
        is_cave: i % 3 == 1,
        formation_id: StableId(u64::MAX - i as u64),
    }
}

#[test]
fn dtva_streams_both_vertical_budgets_with_all_encodings() {
    let palette = std::array::from_fn(|i| voxel(i % 7));
    let dense = std::array::from_fn(voxel);
    for bottom in [-127i64, -16] {
        let count = (64 - bottom) as u64;
        let mut writer = DtvaWriter::new(Vec::new(), pin(), count).unwrap();
        let coords = |y| [i64::MAX - 5, y, i64::MIN + 4];
        for y in bottom..64 {
            let blocks = match y {
                0 => SectionBlocks::Voxels(&palette),
                1 => SectionBlocks::Voxels(&dense),
                2.. => SectionBlocks::Empty,
                _ => SectionBlocks::Uniform(voxel(9)),
            };
            writer.write_section(coords(y), blocks).unwrap();
        }
        let data = writer.finish().unwrap();
        let mut reader = DtvaReader::new(data.as_slice().take(data.len() as u64)).unwrap();
        assert_eq!(reader.pin(), pin());
        assert_eq!(reader.section_count(), count);
        for y in bottom..64 {
            let section = reader.next_section().unwrap().unwrap();
            assert_eq!(section.coords, coords(y));
            assert_eq!(
                section.encoding(),
                match y {
                    0 => Encoding::Paletted,
                    1 => Encoding::Dense,
                    2.. => Encoding::Empty,
                    _ => Encoding::Uniform,
                }
            );
            if y == 0 || y == 1 {
                for i in 0..SECTION_VOLUME {
                    assert_eq!(
                        section.voxel(i),
                        Some(if y == 0 { palette[i] } else { dense[i] })
                    );
                }
            } else {
                assert_eq!(section.voxel(SECTION_VOLUME - 1), (y < 0).then(|| voxel(9)));
            }
        }
        assert!(reader.next_section().unwrap().is_none());
    }
}

#[test]
fn uniform_mantle_and_empty_frames_are_tiny() {
    let mut w = DtvaWriter::new(Vec::new(), pin(), 2).unwrap();
    w.write_section(
        [0, -127, 0],
        SectionBlocks::Voxels(&[voxel(9); SECTION_VOLUME]),
    )
    .unwrap();
    w.write_section([0, 63, 0], SectionBlocks::Empty).unwrap();
    let bytes = w.finish().unwrap();
    assert!(bytes.len() < 320);
    let mut reader = DtvaReader::new(&bytes[..]).unwrap();
    assert_eq!(
        reader.next_section().unwrap().unwrap().encoding(),
        Encoding::Uniform
    );
    assert_eq!(
        reader.next_section().unwrap().unwrap().encoding(),
        Encoding::Empty
    );
    assert!(reader.next_section().unwrap().is_none());
}

#[test]
fn dtva_rejects_pin_frame_and_end_corruption() {
    let mut w = DtvaWriter::new(Vec::new(), pin(), 1).unwrap();
    w.write_section([0; 3], SectionBlocks::Uniform(voxel(8)))
        .unwrap();
    assert!(w.write_section([0; 3], SectionBlocks::Empty).is_err());
    let good = w.finish().unwrap();
    let mut bad = good.clone();
    bad[6] ^= 4;
    assert_eq!(
        DtvaReader::new(&bad[..]).err().unwrap().code,
        ErrorCode::CorruptArchive
    );
    for i in [good.len() - 1, good.len() - 40, good.len() - 74] {
        let mut bad = good.clone();
        bad[i] ^= 1;
        let mut reader = DtvaReader::new(&bad[..]).unwrap();
        assert_eq!(
            reader.next_section().unwrap_err().code,
            ErrorCode::CorruptArchive
        );
    }
    let mut reader = DtvaReader::new(&good[..good.len() - 3]).unwrap();
    assert_eq!(
        reader.next_section().unwrap_err().code,
        ErrorCode::CorruptArchive
    );
    let mut trailing = good;
    trailing.push(0);
    let mut reader = DtvaReader::new(&trailing[..]).unwrap();
    reader.next_section().unwrap();
    assert_eq!(
        reader.next_section().unwrap_err().code,
        ErrorCode::CorruptArchive
    );
    assert!(
        DtvaWriter::new(Vec::new(), pin(), 3)
            .unwrap()
            .finish()
            .is_err()
    );
}

#[test]
fn borrowed_sections_can_be_retained_and_forwarded_byte_for_byte() {
    let mut w = DtvaWriter::new(Vec::new(), pin(), 2).unwrap();
    let voxels = std::array::from_fn(|i| voxel(i % 251));
    w.write_section([1, 2, 3], SectionBlocks::Voxels(&voxels))
        .unwrap();
    w.write_section([4, 5, 6], SectionBlocks::Uniform(voxel(5)))
        .unwrap();
    let wire = w.finish().unwrap();
    let mut reader = DtvaReader::new(&wire[..]).unwrap();
    let first = reader.next_borrowed_section().unwrap().unwrap();
    let second = reader.next_borrowed_section().unwrap().unwrap();
    assert!(reader.next_borrowed_section().unwrap().is_none());
    assert_eq!(first.voxel(3954), Some(voxels[3954]));
    let mut out = DtvaWriter::new(Vec::new(), reader.pin(), reader.section_count()).unwrap();
    for section in [first, second] {
        out.write_section(section.coords, SectionBlocks::Encoded(&section))
            .unwrap();
    }
    assert_eq!(out.finish().unwrap(), wire);
}

#[test]
fn future_manifest_version_is_unsupported_not_a_schema_error() {
    let t = Temp::new();
    let s = t.store();
    let root = t.0.join("archive");
    // A future layout need not share any other field with version 3.
    fs::write(
        root.join("manifest.json"),
        br#"{"format_version": 4, "layout": "next"}"#,
    )
    .unwrap();
    assert_eq!(
        ContainerStore::open(&root).unwrap_err().code,
        ErrorCode::UnsupportedVersion
    );
    assert_eq!(
        s.save_read_model(ContainerProfile::Planet, &model())
            .unwrap_err()
            .code,
        ErrorCode::UnsupportedVersion
    );
}

#[test]
fn skipped_run_epoch_is_unpublished_not_an_io_error() {
    let t = Temp::new();
    let s = t.store();
    let first = model();
    s.save_read_model(ContainerProfile::Run, &first).unwrap();
    let mut later = first.clone();
    later.epoch += 2;
    s.save_read_model(ContainerProfile::Run, &later).unwrap();
    let err = s.load_read_model(first.epoch + 1).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidConfig);
    assert!(err.message.contains("unpublished epoch"), "{err}");
    assert_eq!(s.load_read_model(first.epoch).unwrap(), first);
    assert_eq!(s.load_read_model(later.epoch).unwrap(), later);
}

#[test]
fn invalid_input_plane_is_invalid_config_and_publishes_nothing() {
    let t = Temp::new();
    let s = t.store();
    let original = model();
    s.save_read_model(ContainerProfile::Planet, &original)
        .unwrap();
    let mut invalid = original.clone();
    invalid.fields.get_mut(&FieldId(30)).unwrap().buffer = FieldBuffer::F32(vec![0.5; 5]);
    assert_eq!(
        s.save_read_model(ContainerProfile::Planet, &invalid)
            .unwrap_err()
            .code,
        ErrorCode::InvalidConfig
    );
    assert_eq!(
        s.load_read_model(ContainerProfile::Planet).unwrap(),
        original
    );
}

#[test]
fn failed_publish_removes_its_temporary_file_and_keeps_the_target() {
    let t = Temp::new();
    let target = t.0.join("file.json");
    fs::write(&target, b"committed").unwrap();
    let err = super::blob::publish(&target, |file| {
        file.write_all(b"half")?;
        Err(DeepTimeError::executor_failure("writer died"))
    })
    .unwrap_err();
    assert_eq!(err.message, "writer died");
    assert!(!t.0.join("file.json.tmp").exists());
    assert_eq!(fs::read(&target).unwrap(), b"committed");
}

#[test]
fn palette_holds_exactly_256_records_then_falls_back_to_dense() {
    for (distinct, expected) in [(256, Encoding::Paletted), (257, Encoding::Dense)] {
        let voxels = std::array::from_fn(|i| voxel(i % distinct));
        let mut writer = DtvaWriter::new(Vec::new(), pin(), 1).unwrap();
        writer
            .write_section([0; 3], SectionBlocks::Voxels(&voxels))
            .unwrap();
        let bytes = writer.finish().unwrap();
        let mut reader = DtvaReader::new(&bytes[..]).unwrap();
        let section = reader.next_borrowed_section().unwrap().unwrap();
        assert_eq!(section.encoding(), expected);
        for (i, v) in voxels.iter().enumerate() {
            assert_eq!(section.voxel(i), Some(*v));
        }
        assert!(reader.next_borrowed_section().unwrap().is_none());
    }
}
