// SPDX-License-Identifier: MPL-2.0
//! `deeptime-model`: shared immutable read model, open field & material catalogs, planet/run/
//! realization contracts, multi-era extensibility seams, 58-layer registry, error taxonomy, and
//! observability sink for Deep Time V2.
//!
//! Depends ONLY on `deeptime-noddy`, `serde`, and `serde_json` so every consumer (CLI, Studio,
//! C FFI, Orbis server & client Planetarium) can load planets without linking the simulator.

pub mod catalog;
pub mod error;
pub mod hash;
pub mod ids;
pub mod layers;
pub mod observer;
pub mod read_model;
pub mod spec;

pub use catalog::{
    AdvectionRule, DiffSemantics, FieldCatalog, FieldDType, FieldDesc, FieldId, FieldTimeRef,
    FrameClass, MaterialCatalog, MaterialDef, MaterialId, MaterialLawCoupling, SplitMergeRule,
};
pub use error::{DeepTimeError, DeepTimeResult, ErrorCode};
pub use hash::{ContentHash, Sha256, StableId};
pub use ids::{
    CatalogDigest, PlanetGenerationKey, PlanetId, PlanetView, RealizationId, RunId, SimEra,
};
pub use layers::{LayerCatalog, LayerDesc, LayerGroup, LayerId};
pub use observer::{
    ConservationRecord, FailureBundleHeader, LogLevel, MetricSample, NoopObserver, Observer,
    ProgressUpdate, RecordingObserver, StageDigest,
};
pub use read_model::{
    AnchoredHeader, AnchoredKindId, CausalEvent, CorridorKind, DenseFieldPlane, FieldBuffer,
    InteriorLayerKind, InteriorPointSample, InteriorProfile, ProvinceEdge, ProvinceGraph,
    ProvinceNode, ReadModel, StrataStack, StrataUnit,
};
pub use spec::{
    ComputeBackend, DepthMode, ExtensionChannelSpec, GeometryScaleRule, PlanetBodyParams,
    PlanetSpec, ProjectionKind, Realization, RunConfig, SUPPORTED_FACE_RES, ScalePolicy,
    SolverChoice, VerticalBudget,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn earthlike_rocks_catalog_validates_strictly_with_no_silent_fallback() {
        let cat = MaterialCatalog::earthlike_default().expect("embedded rocks.json must validate");
        assert!(cat.materials.len() >= 40);
        let granite = cat.resolve("granite").expect("granite must resolve");
        let granite_ns = cat
            .resolve("deeptime:granite")
            .expect("namespaced granite must resolve");
        assert_eq!(granite, granite_ns);

        // Decision D-04: unknown rock MUST return explicit error, never index 0.
        let err = cat
            .resolve("unobtainium_xyz")
            .expect_err("unknown material must error");
        assert_eq!(err.code, ErrorCode::UnknownMaterial);
    }

    #[test]
    fn broken_cross_reference_is_rejected_at_load() {
        let bad = r#"{
            "preset": "broken",
            "rocks": [{
                "id": "granite",
                "family": "intrusive",
                "density_kg_m3": 2650,
                "erodibility": 0.5,
                "diffusivity": 0.5,
                "weathers_to": "nonexistent_soil"
            }]
        }"#;
        let err = MaterialCatalog::from_rocks_json(bad).expect_err("bad weathers_to must fail");
        assert_eq!(err.code, ErrorCode::CatalogValidation);
    }

    #[test]
    fn field_catalog_supports_future_era_extensions() {
        let mut fc = FieldCatalog::core_default();
        let grass_id = fc
            .register(FieldDesc {
                id: FieldId(10_001),
                name: "biosphere.c4_grass_frac".to_string(),
                dtype: FieldDType::F32,
                si_unit: "1".to_string(),
                frame: FrameClass::Carrier,
                advection: AdvectionRule::IntensiveAreaWeighted,
                split_merge: SplitMergeRule::AreaWeightedMean,
                diff: DiffSemantics::ContinuousSubtract,
                owner_stage: "biosphere".to_string(),
            })
            .expect("custom era field must register cleanly");
        assert_eq!(
            fc.get_by_name("biosphere.c4_grass_frac").unwrap().id,
            grass_id
        );
    }

    #[test]
    fn canonical_58_layers_are_complete_and_unique() {
        let layers = LayerCatalog::canonical_58();
        assert_eq!(layers.len(), 58);
        let mut keys = std::collections::BTreeSet::new();
        for l in &layers {
            assert!(keys.insert(l.key.clone()), "duplicate layer key {}", l.key);
        }
    }

    #[test]
    fn realization_supports_orbis_191_sections_and_2m_plus_worlds() {
        let r = Realization::orbis_mega(2_097_152);
        r.validate().expect("2M+ Orbis realization must validate");
        assert_eq!(r.vertical.section_count(), 191);
        assert_eq!(r.max_lod_level, 14);
        assert_eq!(r.id(), Realization::orbis_mega(2_097_152).id());
        assert_ne!(r.id(), Realization::orbis_mega(524_288).id());
    }

    #[test]
    fn interior_profile_transitions_ocean_vs_continent_and_zero_g_core() {
        let cont = InteriorProfile::earth_continental_default();
        let ocean = InteriorProfile::earth_oceanic_default();
        let r_earth = 6_371_000.0;

        // At 15 km depth: continent is still Crust, ocean is already LithosphericMantle!
        assert_eq!(
            cont.sample_at_depth(15_000.0, r_earth).layer,
            InteriorLayerKind::Crust
        );
        assert_eq!(
            ocean.sample_at_depth(15_000.0, r_earth).layer,
            InteriorLayerKind::LithosphericMantle
        );

        // Outer core is molten; center has ~0 gravity.
        let outer = cont.sample_at_depth(3_500_000.0, r_earth);
        assert_eq!(outer.layer, InteriorLayerKind::OuterCoreLiquid);
        assert!((outer.melt_fraction - 1.0).abs() < 1e-6);

        let center = cont.sample_at_depth(r_earth, r_earth);
        assert_eq!(center.layer, InteriorLayerKind::InnerCoreSolid);
        assert!(center.gravity_m_s2 < 1e-5);
    }

    #[test]
    fn read_model_content_hash_is_stable() {
        let spec = PlanetSpec::earthlike();
        let body = PlanetBodyParams::earth_present(&spec);
        let fc = FieldCatalog::core_default();
        let mc = MaterialCatalog::earthlike_default().unwrap();
        let mut fields = BTreeMap::new();
        fields.insert(
            FieldId(30),
            DenseFieldPlane {
                field_id: FieldId(30),
                face_res: 8,
                buffer: FieldBuffer::F32(vec![120.0; 6 * 8 * 8]),
            },
        );
        let rm = ReadModel {
            run_id: RunId(ContentHash::of_bytes(b"test-run")),
            era: SimEra::DeepTime,
            epoch: 1,
            sim_time_s: 0.0,
            face_res: 8,
            spec,
            body_params: body,
            field_catalog: fc,
            material_catalog: mc,
            fields,
            strata: vec![StrataStack::default(); 6 * 8 * 8],
            interior: vec![InteriorProfile::earth_continental_default(); 6 * 8 * 8],
            anchored_headers: Vec::new(),
            anchored_payloads: BTreeMap::new(),
            events: Vec::new(),
            provinces: ProvinceGraph::default(),
        };
        let id1 = rm.compute_planet_id();
        let id2 = rm.compute_planet_id();
        assert_eq!(id1, id2);
        assert_ne!(id1.0, ContentHash::ZERO);
    }
}
