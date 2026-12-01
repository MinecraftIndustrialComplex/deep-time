// SPDX-License-Identifier: MPL-2.0
//! Published immutable `ReadModel`, per-column geophysical `InteriorProfile` (Orbis D-13),
//! truncation-pointer `StrataStack`, `Anchored` headers, namespaced `CausalEvent`, and
//! `ProvinceGraph` export view (Decision D-11).

use crate::catalog::{FieldCatalog, FieldId, MaterialCatalog, MaterialId};
use crate::hash::{ContentHash, Sha256, StableId};
use crate::ids::{CatalogDigest, PlanetId, RunId, SimEra};
use crate::spec::{PlanetBodyParams, PlanetSpec};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Per-column geophysical depth interfaces & radial interior evaluator inputs (Orbis D-13).
///
/// Supports both Orbis's Single Tall Radial Column (`-2032..+1023`, 191 sections) and multi-shell
/// (`S0/S1/S2`) queries, driving oceanic-vs-continental crust thickness, mantle pressure creep,
/// molten outer core hazards, and shell-theorem gravity `g(r)`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct InteriorProfile {
    /// Depth below local solid surface to the crust-mantle Moho discontinuity (m).
    pub moho_depth_m: f32,
    /// Depth below local solid surface to the lithosphere-asthenosphere boundary (m).
    pub lab_depth_m: f32,
    /// Depth below sea level to the core-mantle boundary (m).
    pub cmb_depth_m: f32,
    /// Depth below sea level to the solid inner-core boundary (m).
    pub icb_depth_m: f32,
    /// Surface conductive heat flow (W/m^2).
    pub surface_heat_flow_w_m2: f32,
    /// Local surface gravity (m/s^2).
    pub surface_gravity_m_s2: f32,
    /// Surface rock temperature (K).
    pub surface_temp_k: f32,
    /// Mantle potential temperature (K).
    pub mantle_temp_k: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteriorLayerKind {
    Crust,
    LithosphericMantle,
    AsthenosphericMantle,
    OuterCoreLiquid,
    InnerCoreSolid,
}

/// Evaluated physical interior state at a given depth below the local solid surface.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct InteriorPointSample {
    pub layer: InteriorLayerKind,
    pub temperature_k: f32,
    pub pressure_pa: f32,
    pub gravity_m_s2: f32,
    pub melt_fraction: f32,
    pub relative_hardness: f32,
}

impl InteriorProfile {
    pub fn earth_continental_default() -> Self {
        Self {
            moho_depth_m: 38_000.0,
            lab_depth_m: 140_000.0,
            cmb_depth_m: 2_891_000.0,
            icb_depth_m: 5_150_000.0,
            surface_heat_flow_w_m2: 0.065,
            surface_gravity_m_s2: 9.80665,
            surface_temp_k: 288.0,
            mantle_temp_k: 1_650.0,
        }
    }

    pub fn earth_oceanic_default() -> Self {
        Self {
            moho_depth_m: 7_000.0,
            lab_depth_m: 85_000.0,
            cmb_depth_m: 2_891_000.0,
            icb_depth_m: 5_150_000.0,
            surface_heat_flow_w_m2: 0.095,
            surface_gravity_m_s2: 9.80665,
            surface_temp_k: 276.0,
            mantle_temp_k: 1_650.0,
        }
    }

    /// Layer and temperature (K) at `depth_m` below the surface: the two channels of
    /// [`Self::sample_at_depth`] that voxel synthesis reads for every voxel, without the
    /// pressure, gravity, melt and hardness terms. The values are the very ones
    /// `sample_at_depth` returns, which calls this.
    #[inline]
    pub fn layer_and_temperature_at_depth(
        &self,
        depth_m: f64,
        planet_radius_m: f64,
    ) -> (InteriorLayerKind, f32) {
        let d = depth_m.max(0.0).min(planet_radius_m);
        let moho = self.moho_depth_m as f64;
        let lab = (self.lab_depth_m as f64).max(moho + 1_000.0);
        let cmb = (self.cmb_depth_m as f64).max(lab + 10_000.0);
        let icb = (self.icb_depth_m as f64).max(cmb + 10_000.0);

        let layer = if d < moho {
            InteriorLayerKind::Crust
        } else if d < lab {
            InteriorLayerKind::LithosphericMantle
        } else if d < cmb {
            InteriorLayerKind::AsthenosphericMantle
        } else if d < icb {
            InteriorLayerKind::OuterCoreLiquid
        } else {
            InteriorLayerKind::InnerCoreSolid
        };

        // Smooth conductive lithosphere geotherm -> adiabatic mantle -> hot core.
        let t_surf = self.surface_temp_k as f64;
        let t_m = self.mantle_temp_k as f64;
        let temp_k = if d <= lab {
            t_surf + (t_m - t_surf) * (d / lab)
        } else if d <= cmb {
            t_m + 1_400.0 * ((d - lab) / (cmb - lab))
        } else {
            (t_m + 1_400.0) + 2_200.0 * ((d - cmb) / (planet_radius_m - cmb).max(1.0))
        };
        (layer, temp_k as f32)
    }

    /// Evaluates continuous physical depth properties at `depth_m` below surface on a planet of
    /// `planet_radius_m` (used by Orbis Create bore hazards & radial-column gravity).
    pub fn sample_at_depth(&self, depth_m: f64, planet_radius_m: f64) -> InteriorPointSample {
        let d = depth_m.max(0.0).min(planet_radius_m);
        let r_frac = ((planet_radius_m - d) / planet_radius_m.max(1.0)).clamp(0.0, 1.0);
        let moho = self.moho_depth_m as f64;
        let (layer, temperature_k) = self.layer_and_temperature_at_depth(depth_m, planet_radius_m);

        // Hydrostatic pressure approximation (crust ~2800, mantle ~4200, core ~11000 kg/m^3).
        let g0 = self.surface_gravity_m_s2 as f64;
        let mean_rho = match layer {
            InteriorLayerKind::Crust => 2_800.0,
            InteriorLayerKind::LithosphericMantle | InteriorLayerKind::AsthenosphericMantle => {
                4_000.0
            }
            InteriorLayerKind::OuterCoreLiquid | InteriorLayerKind::InnerCoreSolid => 9_500.0,
        };
        let pressure_pa = mean_rho * g0 * d * (0.5 + 0.5 * r_frac);

        // Shell-theorem gravity drops linearly toward 0 inside core.
        let gravity_m_s2 = g0 * r_frac;

        let (melt_fraction, relative_hardness) = match layer {
            InteriorLayerKind::Crust => (0.0, 1.0 + 0.5 * (d / moho.max(1.0))),
            InteriorLayerKind::LithosphericMantle => (0.02, 2.5),
            InteriorLayerKind::AsthenosphericMantle => (0.15, 4.0),
            InteriorLayerKind::OuterCoreLiquid => (1.0, 0.0),
            InteriorLayerKind::InnerCoreSolid => (0.0, 8.0),
        };

        InteriorPointSample {
            layer,
            temperature_k,
            pressure_pa: pressure_pa as f32,
            gravity_m_s2: gravity_m_s2 as f32,
            melt_fraction: melt_fraction as f32,
            relative_hardness: relative_hardness as f32,
        }
    }
}

/// One stratigraphic unit in a column or carrier stack.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StrataUnit {
    pub formation_id: StableId,
    pub material_id: MaterialId,
    /// Original deposited thickness (m); retained even if truncated above so synclines preserve it.
    pub deposited_thickness_m: f32,
    /// Remaining un-eroded thickness at this carrier (m).
    pub remaining_thickness_m: f32,
    /// Deposition simulation time (s).
    pub birth_time_s: f64,
    /// Simultaneous `(P_pa, T_k)` recorded at metamorphic facies transition (never independent max!).
    pub attained_pt: Option<(f32, f32)>,
    /// Cumulative thermal maturity reaction progress (e.g. EASY%Ro).
    pub thermal_maturity: f32,
}

/// Ordered bottom-to-top stratigraphic stack with explicit erosion truncation pointer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StrataStack {
    pub units: Vec<StrataUnit>,
    /// Index of the topmost surviving un-eroded unit (`units.len()` if none truncated).
    pub truncation_index: usize,
}

impl StrataStack {
    pub fn total_remaining_thickness_m(&self) -> f64 {
        self.units
            .iter()
            .take(self.truncation_index.min(self.units.len()))
            .map(|u| u.remaining_thickness_m as f64)
            .sum()
    }

    pub fn top_material(&self) -> Option<MaterialId> {
        let limit = self.truncation_index.min(self.units.len());
        self.units[..limit]
            .iter()
            .rev()
            .find(|u| u.remaining_thickness_m > 0.0)
            .map(|u| u.material_id)
    }
}

/// Stable registry identifier for an `Anchored` table kind (volcano, fault, deposit, ruin, etc.).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct AnchoredKindId(pub u32);

/// Common header shared by every discrete moving geological or historical record (`Anchored<T>`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnchoredHeader {
    pub stable_id: StableId,
    pub kind_id: AnchoredKindId,
    /// Unit sphere position (`f64` precision for 2M+ block worlds).
    pub pos_unit: [f64; 3],
    /// Local parallel-transported tangent basis vector (`east` in record frame).
    pub tangent_east: [f64; 3],
    pub birth_time_s: f64,
    /// Set when consumed by subduction or fully eroded; record remains for historical queries.
    pub death_time_s: Option<f64>,
    /// Conservative physical footprint radius on `S^2` in meters (before younger fault displacement).
    pub footprint_radius_m: f64,
    /// Host carrier ancestry ID so consumption tracks material fate (never cell-wide random draws).
    pub host_carrier_id: StableId,
    /// Era in which this record was created (D-11).
    pub era: SimEra,
}

/// Typed, namespaced causal event record (never prose formatted at simulation time).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CausalEvent {
    pub stable_id: StableId,
    /// Namespaced event kind, e.g. `"tectonics.orogeny"`, `"impact.crater"`, `"mineral.porphyry"`.
    pub kind: String,
    pub era: SimEra,
    pub epoch: u64,
    pub sim_time_s: f64,
    pub pos_unit: Option<[f64; 3]>,
    pub causes: Vec<StableId>,
    pub payload: serde_json::Value,
}

/// Derived physical geography node for external ecology/civilization consumers (`mic-rtsim`, D-11).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProvinceNode {
    pub stable_id: StableId,
    pub centroid_unit: [f64; 3],
    pub area_m2: f64,
    pub mean_elevation_m: f32,
    pub arable_fraction: f32,
    pub is_ocean: bool,
    pub has_natural_harbor: bool,
    pub mineral_sites: Vec<StableId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CorridorKind {
    RiverNavigable,
    MountainPass,
    CoastalSeaLane,
    OpenOceanLane,
    LandBorder,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProvinceEdge {
    pub from: StableId,
    pub to: StableId,
    pub kind: CorridorKind,
    pub length_m: f64,
    pub traversal_cost: f32,
}

/// Derived physical province & corridor graph exported cleanly across the MPL-2.0 data boundary.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProvinceGraph {
    pub nodes: Vec<ProvinceNode>,
    pub edges: Vec<ProvinceEdge>,
}

/// Strongly typed dense cubed-sphere field buffer (`6 * face_res^2` elements).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "dtype", content = "values", rename_all = "snake_case")]
pub enum FieldBuffer {
    F32(Vec<f32>),
    F64(Vec<f64>),
    U16(Vec<u16>),
    U32(Vec<u32>),
}

impl FieldBuffer {
    pub fn len(&self) -> usize {
        match self {
            Self::F32(v) => v.len(),
            Self::F64(v) => v.len(),
            Self::U16(v) => v.len(),
            Self::U32(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn hash_into(&self, h: &mut Sha256) {
        match self {
            Self::F32(v) => {
                h.update_u32(1);
                h.update_u64(v.len() as u64);
                for &x in v {
                    h.update_f32(x);
                }
            }
            Self::F64(v) => {
                h.update_u32(2);
                h.update_u64(v.len() as u64);
                for &x in v {
                    h.update_f64(x);
                }
            }
            Self::U16(v) => {
                h.update_u32(3);
                h.update_u64(v.len() as u64);
                for &x in v {
                    h.update(&x.to_le_bytes());
                }
            }
            Self::U32(v) => {
                h.update_u32(4);
                h.update_u64(v.len() as u64);
                for &x in v {
                    h.update_u32(x);
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DenseFieldPlane {
    pub field_id: FieldId,
    pub face_res: u32,
    pub buffer: FieldBuffer,
}

/// Published, immutable planetary read model consumed by CLI, Studio, C FFI, and Orbis/Minecraft.
///
/// Strictly separated from simulator working state (`deeptime-kernel`) and daily live overlays
/// (`deeptime-live`) so consumers never link or clone the simulator (Decision D-08).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReadModel {
    pub run_id: RunId,
    pub era: SimEra,
    pub epoch: u64,
    pub sim_time_s: f64,
    pub face_res: u32,
    pub spec: PlanetSpec,
    pub body_params: PlanetBodyParams,
    pub field_catalog: FieldCatalog,
    pub material_catalog: MaterialCatalog,
    pub fields: BTreeMap<FieldId, DenseFieldPlane>,
    pub strata: Vec<StrataStack>,
    pub interior: Vec<InteriorProfile>,
    pub anchored_headers: Vec<AnchoredHeader>,
    /// Per-record typed JSON payloads keyed by `AnchoredHeader::stable_id` for open extensibility.
    pub anchored_payloads: BTreeMap<StableId, serde_json::Value>,
    pub events: Vec<CausalEvent>,
    pub provinces: ProvinceGraph,
}

impl ReadModel {
    pub fn cell_count(&self) -> usize {
        6 * (self.face_res as usize) * (self.face_res as usize)
    }

    pub fn catalog_digest(&self) -> CatalogDigest {
        self.material_catalog.digest(&self.field_catalog)
    }

    /// Computes the canonical SHA-256 `PlanetId` content hash authenticating EVERY field of this
    /// immutable read model (spec, body_params, catalogs, fields, strata, interior, anchored
    /// records & payloads, events, and provinces).
    pub fn compute_planet_id(&self) -> PlanetId {
        let mut h = Sha256::new();
        h.update_str("deeptime:read-model:v3.1");
        h.update_hash(self.run_id.0);
        h.update_str(self.era.slug());
        h.update_u64(self.epoch);
        h.update_f64(self.sim_time_s);
        h.update_u32(self.face_res);
        // Spec & evolving body params
        h.update_str(&self.spec.preset_name);
        h.update_f64(self.spec.radius_m);
        h.update_f64(self.spec.gravity_m_s2);
        h.update_f64(self.spec.core_radius_frac);
        h.update_f64(self.spec.inner_core_radius_frac);
        h.update_f64(self.spec.initial_mantle_temp_k);
        h.update_f64(self.spec.radiogenic_heat_scale);
        h.update_f64(self.spec.yield_stress_pa);
        h.update_f64(self.spec.initial_felsic_fraction);
        h.update_f64(self.spec.mantle_density_kg_m3);
        h.update_f64(self.spec.felsic_density_kg_m3);
        h.update_f64(self.spec.mafic_density_kg_m3);
        h.update_f64(self.spec.ocean_water_mass_kg);
        h.update_f64(self.spec.initial_co2_pa);
        h.update_f64(self.spec.initial_o2_pa);
        h.update_u64(self.spec.extension_channels.len() as u64);
        for ext in &self.spec.extension_channels {
            h.update_str(&ext.field_name);
            h.update_f64(ext.wavelength_m);
            h.update_f64(ext.amplitude);
            h.update_f64(ext.density_offset_kg_m3);
            h.update_f64(ext.heat_flux_w_m2);
            h.update_f64(ext.erodibility_mult);
            h.update_f64(ext.albedo_offset);
        }
        h.update_f64(self.body_params.sim_time_s);
        h.update_f64(self.body_params.radius_m);
        h.update_f64(self.body_params.gravity_m_s2);
        h.update_f64(self.body_params.rotation_period_s);
        h.update_f64(self.body_params.orbital_period_s);
        h.update_f64(self.body_params.obliquity_rad);
        h.update_f64(self.body_params.eccentricity);
        h.update_f64(self.body_params.solar_constant_w_m2);
        h.update_f64(self.body_params.lunar_tidal_heat_w);
        h.update_f64(self.body_params.volatile_water_mass_kg);

        h.update_hash(self.catalog_digest().0);
        h.update_u64(self.fields.len() as u64);
        for (fid, plane) in &self.fields {
            h.update_u32(fid.0);
            h.update_u32(plane.face_res);
            plane.buffer.hash_into(&mut h);
        }
        h.update_u64(self.strata.len() as u64);
        for stack in &self.strata {
            h.update_u64(stack.truncation_index as u64);
            h.update_u64(stack.units.len() as u64);
            for u in &stack.units {
                h.update_u64(u.formation_id.0);
                h.update(&u.material_id.0.to_le_bytes());
                h.update_f32(u.deposited_thickness_m);
                h.update_f32(u.remaining_thickness_m);
                h.update_f64(u.birth_time_s);
                match u.attained_pt {
                    Some((p, t)) => {
                        h.update_u32(1);
                        h.update_f32(p);
                        h.update_f32(t);
                    }
                    None => h.update_u32(0),
                }
                h.update_f32(u.thermal_maturity);
            }
        }
        h.update_u64(self.interior.len() as u64);
        for ip in &self.interior {
            h.update_f32(ip.moho_depth_m);
            h.update_f32(ip.lab_depth_m);
            h.update_f32(ip.cmb_depth_m);
            h.update_f32(ip.icb_depth_m);
            h.update_f32(ip.surface_heat_flow_w_m2);
            h.update_f32(ip.surface_gravity_m_s2);
            h.update_f32(ip.surface_temp_k);
            h.update_f32(ip.mantle_temp_k);
        }
        h.update_u64(self.anchored_headers.len() as u64);
        for a in &self.anchored_headers {
            h.update_u64(a.stable_id.0);
            h.update_u32(a.kind_id.0);
            for c in a.pos_unit {
                h.update_f64(c);
            }
            for c in a.tangent_east {
                h.update_f64(c);
            }
            h.update_f64(a.birth_time_s);
            match a.death_time_s {
                Some(dt) => {
                    h.update_u32(1);
                    h.update_f64(dt);
                }
                None => h.update_u32(0),
            }
            h.update_f64(a.footprint_radius_m);
            h.update_u64(a.host_carrier_id.0);
            h.update_str(a.era.slug());
        }
        h.update_u64(self.anchored_payloads.len() as u64);
        for (id, payload) in &self.anchored_payloads {
            h.update_u64(id.0);
            let bytes = serde_json::to_vec(payload).unwrap_or_default();
            h.update_u64(bytes.len() as u64);
            h.update(&bytes);
        }
        h.update_u64(self.events.len() as u64);
        for ev in &self.events {
            h.update_u64(ev.stable_id.0);
            h.update_str(&ev.kind);
            h.update_str(ev.era.slug());
            h.update_u64(ev.epoch);
            h.update_f64(ev.sim_time_s);
            match ev.pos_unit {
                Some(p) => {
                    h.update_u32(1);
                    for c in p {
                        h.update_f64(c);
                    }
                }
                None => h.update_u32(0),
            }
            h.update_u64(ev.causes.len() as u64);
            for cause in &ev.causes {
                h.update_u64(cause.0);
            }
            let bytes = serde_json::to_vec(&ev.payload).unwrap_or_default();
            h.update_u64(bytes.len() as u64);
            h.update(&bytes);
        }
        h.update_u64(self.provinces.nodes.len() as u64);
        for node in &self.provinces.nodes {
            h.update_u64(node.stable_id.0);
            for c in node.centroid_unit {
                h.update_f64(c);
            }
            h.update_f64(node.area_m2);
            h.update_f32(node.mean_elevation_m);
            h.update_f32(node.arable_fraction);
            h.update_u32(u32::from(node.is_ocean));
            h.update_u32(u32::from(node.has_natural_harbor));
            h.update_u64(node.mineral_sites.len() as u64);
            for site in &node.mineral_sites {
                h.update_u64(site.0);
            }
        }
        h.update_u64(self.provinces.edges.len() as u64);
        for edge in &self.provinces.edges {
            h.update_u64(edge.from.0);
            h.update_u64(edge.to.0);
            h.update_u32(match edge.kind {
                CorridorKind::RiverNavigable => 1,
                CorridorKind::MountainPass => 2,
                CorridorKind::CoastalSeaLane => 3,
                CorridorKind::OpenOceanLane => 4,
                CorridorKind::LandBorder => 5,
            });
            h.update_f64(edge.length_m);
            h.update_f32(edge.traversal_cost);
        }
        PlanetId(ContentHash(h.finalize().0))
    }
}
