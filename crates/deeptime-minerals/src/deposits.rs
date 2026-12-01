// SPDX-License-Identifier: MPL-2.0
//! Formation during accepted epochs and irreversible erosion in host-material coordinates.

use crate::{fraction, nonnegative, positive, require};
use deeptime_kernel::mesh::{dot3, norm3};
use deeptime_model::{
    AnchoredHeader, AnchoredKindId, DeepTimeError, DeepTimeResult, ReadModel, StableId, StrataStack,
};
use deeptime_runtime::{AnchoredPayload, AnchoredRecord};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Tolerance on unit-vector norms and orthogonality in anchored headers.
const ANCHOR_UNIT_TOLERANCE: f64 = 1e-9;

/// Thermogene travertine needs spring water warmer than about 20 C (Pentecost and
/// Viles 1994, via science chapter 06 section 2.11); colder water forms tufa.
const TRAVERTINE_MIN_TEMPERATURE_K: f64 = 293.15;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DepositKind {
    Bif,
    PorphyryCuAu,
    IronGossan,
    OrogenicAu,
    Vms,
    MvtPbZn,
    Sedex,
    Coal,
    PetroleumTrap,
    PaleoPlacer,
    ImpactNiCu,
    GeothermalTravertine,
    SupergeneCuBlanket,
    ImpactDiamond,
    ImpactHydrothermalCuZnAu,
    ImpactBasinU,
}

impl DepositKind {
    pub const ALL: [Self; 16] = [
        Self::Bif,
        Self::PorphyryCuAu,
        Self::IronGossan,
        Self::OrogenicAu,
        Self::Vms,
        Self::MvtPbZn,
        Self::Sedex,
        Self::Coal,
        Self::PetroleumTrap,
        Self::PaleoPlacer,
        Self::ImpactNiCu,
        Self::GeothermalTravertine,
        Self::SupergeneCuBlanket,
        Self::ImpactDiamond,
        Self::ImpactHydrothermalCuZnAu,
        Self::ImpactBasinU,
    ];

    /// Children that only exist as the product of a parent body's mass transfer.
    pub fn requires_parent(self) -> bool {
        matches!(self, Self::PaleoPlacer | Self::SupergeneCuBlanket)
    }

    /// Kinds that may record a parent body (an iron gossan caps a parent sulfide body when one
    /// exists, or forms over weathered country rock without one).
    pub fn accepts_parent(self) -> bool {
        self.requires_parent() || self == Self::IronGossan
    }

    /// The serialized name (`porphyry_cu_au`, `impact_basin_u`, ...).
    pub fn slug(self) -> String {
        match serde_json::to_value(self) {
            Ok(serde_json::Value::String(s)) => s,
            _ => format!("{self:?}"),
        }
    }
}

/// Why a deposit record ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DepositFate {
    /// Erosion removed the last of its mineralization.
    Eroded,
    /// Its host formation left the stack (truncated away, or reworked by reconciliation).
    HostRemoved,
    /// Its host carrier was consumed at a trench.
    Subducted,
    /// Its whole mass moved into child bodies.
    Consumed,
}

/// Mineral-system scorecard of a deposit's formation: each term in `[0, 1]`, the favourability
/// their product, and `limiting` the smallest term. Diagnostic only: formation is decided by
/// the mineral system's own physics, never by the score.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SystemScores {
    pub favourability: f64,
    pub source: f64,
    pub driver: f64,
    pub pathway: f64,
    pub trap: f64,
    pub host: f64,
    pub clock: f64,
    pub limiting: String,
}

impl SystemScores {
    pub fn new(
        source: f64,
        driver: f64,
        pathway: f64,
        trap: f64,
        host: f64,
        clock: f64,
    ) -> DeepTimeResult<Self> {
        let terms = [
            ("source", source),
            ("driver", driver),
            ("pathway", pathway),
            ("trap", trap),
            ("host", host),
            ("clock", clock),
        ];
        for (name, v) in terms {
            fraction(v, &format!("invalid mineral-system {name} score"))?;
        }
        let mut limiting = terms[0];
        for t in &terms[1..] {
            if t.1 < limiting.1 {
                limiting = *t;
            }
        }
        Ok(Self {
            favourability: terms.iter().map(|t| t.1).product(),
            source,
            driver,
            pathway,
            trap,
            host,
            clock,
            limiting: limiting.0.to_string(),
        })
    }
}

/// Commodities, scorecard, body and depth bounds of a deposit (the unified anchored payload
/// shared with the synthesis evaluator and Studio). `grade` is the mass fraction of the primary
/// commodity in the ore.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DepositProfile {
    pub deposit_type: String,
    pub primary_commodity: String,
    pub grade: f64,
    pub ore_tonnage_t: f64,
    pub ore_density_t_m3: f64,
    pub products: Vec<crate::catalog::Product>,
    pub scores: SystemScores,
    pub body: crate::catalog::BodyGeometry,
    /// Depth below the local solid surface of the top and bottom of the body (m), last
    /// evaluated at `depth_time_s` from the host column (the body is centred on the lens).
    pub top_depth_m: f64,
    pub bottom_depth_m: f64,
    pub depth_time_s: f64,
    pub emplacement: crate::catalog::Emplacement,
}

/// Keys of the published payload that carry the profile (flattened at the top level).
const PROFILE_KEYS: [&str; 12] = [
    "deposit_type",
    "primary_commodity",
    "grade",
    "ore_tonnage_t",
    "ore_density_t_m3",
    "products",
    "scores",
    "body",
    "top_depth_m",
    "bottom_depth_m",
    "depth_time_s",
    "emplacement",
];

/// Roles refer to archived events, structures and formations, including tombstones.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MineralProvenance {
    pub source_event: StableId,
    pub energy_driver: StableId,
    pub pathway_structure: StableId,
    pub trap_formation: StableId,
    pub preservation_note: String,
}

impl MineralProvenance {
    fn validate(&self) -> DeepTimeResult<()> {
        require(
            ![
                self.source_event,
                self.energy_driver,
                self.pathway_structure,
                self.trap_formation,
            ]
            .contains(&StableId::ZERO)
                && !self.preservation_note.trim().is_empty(),
            "incomplete mineral provenance",
        )
    }
}

/// Bottom of a tabular lens above the host base. Thickness and offset are restored meters.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lens {
    pub host_formation_id: StableId,
    pub offset_m: f64,
    pub thickness_m: f64,
}

impl Lens {
    /// Surviving host thickness and the surviving overburden above the host.
    /// Units are bottom to top; those at or above the truncation index are gone.
    fn host_geometry(self, stack: &StrataStack) -> DeepTimeResult<(f64, f64)> {
        require(
            self.host_formation_id != StableId::ZERO,
            "missing host formation id",
        )?;
        nonnegative(self.offset_m, "invalid lens offset")?;
        positive(self.thickness_m, "invalid lens thickness")?;
        require(
            stack.truncation_index <= stack.units.len(),
            "invalid stack truncation index",
        )?;
        let mut host = None;
        let mut overburden = 0.0;
        for (i, unit) in stack.units.iter().enumerate() {
            let original = f64::from(unit.deposited_thickness_m);
            let current = f64::from(unit.remaining_thickness_m);
            require(
                original.is_finite() && (0.0..=original).contains(&current),
                "invalid strata thickness",
            )?;
            let remaining = if i < stack.truncation_index {
                current
            } else {
                0.0
            };
            if unit.formation_id == self.host_formation_id {
                require(host.is_none(), "ambiguous mineral host formation")?;
                require(
                    self.offset_m + self.thickness_m <= original,
                    "lens outside original host",
                )?;
                host = Some(remaining);
            } else if host.is_some() {
                overburden += remaining;
            }
        }
        Ok((
            host.ok_or_else(|| DeepTimeError::invalid_config("mineral host absent from stack"))?,
            overburden,
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MineralBody {
    pub header: AnchoredHeader,
    #[serde(flatten)]
    pub deposit: DepositState,
}

pub const MINERAL_BODY_KIND: AnchoredKindId = AnchoredKindId(0x0005_0001);

/// Only the mineral-specific state is archived in the runtime payload. The single
/// transport kernel owns the moving header and is free to change its host or position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DepositState {
    pub kind: DepositKind,
    #[serde(flatten)]
    pub lens: Lens,
    pub provenance: MineralProvenance,
    pub parent_deposit_id: Option<StableId>,
    original_tonnage_kg: f64,
    irreversible_eroded_kg: f64,
    /// Mass moved into child bodies (supergene enrichment).
    #[serde(default)]
    transferred_kg: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fate: Option<DepositFate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<DepositProfile>,
}

fn validate_header(h: &AnchoredHeader) -> DeepTimeResult<()> {
    require(
        h.kind_id == MINERAL_BODY_KIND
            && h.stable_id != StableId::ZERO
            && h.host_carrier_id != StableId::ZERO
            && h.birth_time_s.is_finite()
            && h.death_time_s
                .is_none_or(|t| t.is_finite() && t >= h.birth_time_s)
            && (norm3(h.pos_unit) - 1.0).abs() < ANCHOR_UNIT_TOLERANCE
            && (norm3(h.tangent_east) - 1.0).abs() < ANCHOR_UNIT_TOLERANCE
            && dot3(h.pos_unit, h.tangent_east).abs() < ANCHOR_UNIT_TOLERANCE,
        "invalid mineral anchor",
    )?;
    nonnegative(h.footprint_radius_m, "invalid mineral footprint")?;
    Ok(())
}

impl MineralBody {
    /// Emplace a primary deposit in surviving host rock. Placers must come from
    /// [`ErosionTransfer::redeposit`] so their parent mass is debited.
    pub fn form(
        header: AnchoredHeader,
        kind: DepositKind,
        lens: Lens,
        stack: &StrataStack,
        tonnage_kg: f64,
        provenance: MineralProvenance,
    ) -> DeepTimeResult<Self> {
        require(
            !kind.requires_parent(),
            "child deposit requires a parent mass transfer",
        )?;
        Self::emplace(header, kind, lens, stack, tonnage_kg, provenance, None)
    }

    /// Emplace a child of `parent` (supergene blanket, gossan cap). A supergene blanket's mass
    /// must already have been debited from the parent with [`MineralBody::transfer_to_child`];
    /// a gossan's iron comes from the parent's gangue sulfide and debits nothing.
    pub fn form_child(
        header: AnchoredHeader,
        kind: DepositKind,
        lens: Lens,
        stack: &StrataStack,
        tonnage_kg: f64,
        provenance: MineralProvenance,
        parent: StableId,
    ) -> DeepTimeResult<Self> {
        require(
            kind.accepts_parent() && kind != DepositKind::PaleoPlacer,
            "only supergene and gossan children form directly from a parent",
        )?;
        require(
            parent != StableId::ZERO && parent != header.stable_id,
            "invalid child parent",
        )?;
        Self::emplace(
            header,
            kind,
            lens,
            stack,
            tonnage_kg,
            provenance,
            Some(parent),
        )
    }

    /// Debits `kg` of mineralization moved into a child body. The record ends (`Consumed`) when
    /// nothing remains.
    pub fn transfer_to_child(&mut self, kg: f64, time_s: f64) -> DeepTimeResult<()> {
        positive(kg, "invalid transfer mass")?;
        require(
            self.header.death_time_s.is_none() && kg <= self.remaining_kg(),
            "transfer exceeds the remaining mineralization",
        )?;
        self.deposit.transferred_kg += kg;
        if self.exhausted() {
            self.header.death_time_s = Some(time_s);
            self.deposit.fate = Some(DepositFate::Consumed);
        }
        Ok(())
    }

    /// Attaches the commodity, scorecard, body and depth profile.
    pub fn with_profile(mut self, profile: DepositProfile) -> Self {
        self.deposit.profile = Some(profile);
        self
    }

    /// Ends the record with `fate` at `time_s` (no-op for a record already ended).
    pub fn end(&mut self, time_s: f64, fate: DepositFate) {
        if self.header.death_time_s.is_none() {
            self.header.death_time_s = Some(time_s.max(self.header.birth_time_s));
            self.deposit.fate = Some(fate);
        }
    }

    /// Depth below the local solid surface of the lens centre (m, at least 0).
    pub fn lens_centre_depth_m(&self, stack: &StrataStack) -> DeepTimeResult<f64> {
        let (host, cover) = self.deposit.lens.host_geometry(stack)?;
        let lens = &self.deposit.lens;
        Ok((cover + host - (lens.offset_m + 0.5 * lens.thickness_m)).max(0.0))
    }

    /// Re-evaluates the profile's depth bounds from the live host column: the body is centred
    /// on the lens, so its top lies `rz` above and its bottom `rz` below the lens centre (the
    /// top never above the surface). Tombstones keep their last depths.
    pub fn refresh_depth(&mut self, stack: &StrataStack, time_s: f64) -> DeepTimeResult<()> {
        if self.header.death_time_s.is_some() || self.deposit.profile.is_none() {
            return Ok(());
        }
        let centre = self.lens_centre_depth_m(stack)?;
        if let Some(p) = self.deposit.profile.as_mut() {
            let rz = p.body.rz_m;
            p.top_depth_m = (centre - rz).max(0.0);
            p.bottom_depth_m = centre + rz;
            p.depth_time_s = time_s;
        }
        Ok(())
    }

    fn emplace(
        header: AnchoredHeader,
        kind: DepositKind,
        lens: Lens,
        stack: &StrataStack,
        tonnage_kg: f64,
        provenance: MineralProvenance,
        parent: Option<StableId>,
    ) -> DeepTimeResult<Self> {
        provenance.validate()?;
        positive(tonnage_kg, "invalid deposit mass")?;
        validate_header(&header)?;
        require(
            header.death_time_s.is_none(),
            "cannot emplace a dead deposit",
        )?;
        let (remaining, _) = lens.host_geometry(stack)?;
        require(
            lens.offset_m + lens.thickness_m <= remaining,
            "ore emplacement above surviving host",
        )?;
        Ok(Self {
            header,
            deposit: DepositState {
                kind,
                lens,
                provenance,
                original_tonnage_kg: tonnage_kg,
                irreversible_eroded_kg: 0.0,
                parent_deposit_id: parent,
                transferred_kg: 0.0,
                fate: None,
                profile: None,
            },
        })
    }

    /// Archive as a runtime anchored record with a JSON payload. The payload is the deposit
    /// state with its profile flattened to the top level (`primary_commodity`, `grade`,
    /// `products`, `scores`, `body`, `top_depth_m`, `bottom_depth_m`, ...), plus
    /// `deposit_kind` (the same value as `kind`) and `remaining_tonnage_kg`.
    pub fn to_anchored_record(&self) -> DeepTimeResult<AnchoredRecord> {
        validate_header(&self.header)?;
        let mut state = self.deposit.clone();
        let profile = state.profile.take();
        let mut value = serde_json::to_value(&state)
            .map_err(|e| DeepTimeError::invalid_config(format!("mineral payload: {e}")))?;
        let serde_json::Value::Object(map) = &mut value else {
            return Err(DeepTimeError::invalid_config(
                "mineral payload is not an object",
            ));
        };
        map.insert("deposit_kind".into(), self.deposit.kind.slug().into());
        map.insert("remaining_tonnage_kg".into(), self.remaining_kg().into());
        if let Some(p) = profile {
            let serde_json::Value::Object(fields) = serde_json::to_value(&p)? else {
                return Err(DeepTimeError::invalid_config(
                    "mineral profile is not an object",
                ));
            };
            map.extend(fields);
        }
        Ok(AnchoredRecord {
            header: self.header.clone(),
            payload: AnchoredPayload::Json(value),
        })
    }

    /// Restore an archived body, rejecting any inconsistent erosion ledger or lineage.
    pub fn from_anchored_record(record: &AnchoredRecord) -> DeepTimeResult<Self> {
        validate_header(&record.header)?;
        let AnchoredPayload::Json(value) = &record.payload else {
            return Err(DeepTimeError::invalid_config(
                "expected a JSON mineral record",
            ));
        };
        let mut deposit: DepositState = serde_json::from_value(value.clone())
            .map_err(|e| DeepTimeError::invalid_config(format!("mineral payload: {e}")))?;
        // A published payload carries its profile flattened; a checkpointed state nests it.
        if deposit.profile.is_none() && value.get("primary_commodity").is_some() {
            let mut fields = serde_json::Map::new();
            for k in PROFILE_KEYS {
                if let Some(v) = value.get(k) {
                    fields.insert(k.to_string(), v.clone());
                }
            }
            deposit.profile = Some(
                serde_json::from_value(serde_json::Value::Object(fields))
                    .map_err(|e| DeepTimeError::invalid_config(format!("mineral profile: {e}")))?,
            );
        }
        deposit.provenance.validate()?;
        positive(deposit.original_tonnage_kg, "invalid archived mass")?;
        let spent = deposit.irreversible_eroded_kg + deposit.transferred_kg;
        require(
            deposit.irreversible_eroded_kg >= 0.0
                && deposit.transferred_kg >= 0.0
                && spent <= deposit.original_tonnage_kg
                && (deposit.original_tonnage_kg != spent || record.header.death_time_s.is_some()),
            "invalid erosion ledger",
        )?;
        require(
            (!deposit.kind.requires_parent() || deposit.parent_deposit_id.is_some())
                && (deposit.kind.accepts_parent() || deposit.parent_deposit_id.is_none())
                && deposit
                    .parent_deposit_id
                    .is_none_or(|id| id != StableId::ZERO && id != record.header.stable_id),
            "invalid archived placer parent",
        )?;
        nonnegative(deposit.lens.offset_m, "invalid archived offset")?;
        positive(deposit.lens.thickness_m, "invalid archived lens thickness")?;
        require(
            deposit.lens.host_formation_id != StableId::ZERO,
            "missing archived host formation",
        )?;
        Ok(Self {
            header: record.header.clone(),
            deposit,
        })
    }

    pub fn original_tonnage_kg(&self) -> f64 {
        self.deposit.original_tonnage_kg
    }
    pub fn irreversible_eroded_kg(&self) -> f64 {
        self.deposit.irreversible_eroded_kg
    }
    pub fn remaining_kg(&self) -> f64 {
        (self.deposit.original_tonnage_kg
            - self.deposit.irreversible_eroded_kg
            - self.deposit.transferred_kg)
            .max(0.0)
    }

    /// Mass moved into child bodies.
    pub fn transferred_kg(&self) -> f64 {
        self.deposit.transferred_kg
    }

    /// Whether erosion and transfers have spent the whole mass (to rounding: `(o - t) + t` need
    /// not equal `o` in floating point).
    fn exhausted(&self) -> bool {
        self.deposit.irreversible_eroded_kg + self.deposit.transferred_kg
            >= self.deposit.original_tonnage_kg * (1.0 - 1e-12)
    }

    /// Depth to the top of surviving mineralization. A tombstone has no physical depth.
    pub fn burial_depth_m(&self, stack: &StrataStack) -> DeepTimeResult<Option<f64>> {
        if self.header.death_time_s.is_some() {
            return Ok(None);
        }
        let (host, cover) = self.deposit.lens.host_geometry(stack)?;
        let available = host - self.deposit.lens.offset_m;
        if available <= 0.0 {
            return Ok(None);
        }
        let retained = self.deposit.lens.thickness_m
            * (self.remaining_kg() / self.deposit.original_tonnage_kg);
        Ok(Some(cover + (available - retained).max(0.0)))
    }

    /// Apply truncation before adding younger cover. Repeated evaluation of the same
    /// accepted stack yields zero additional mass. Removed material can be routed once.
    pub fn erode(&mut self, stack: &StrataStack, time_s: f64) -> DeepTimeResult<ErosionTransfer> {
        require(
            time_s.is_finite() && time_s >= self.header.birth_time_s,
            "erosion before mineral birth",
        )?;
        let mut removed = 0.0;
        if self.header.death_time_s.is_none() {
            let (host, _) = self.deposit.lens.host_geometry(stack)?;
            let fraction_left = ((host - self.deposit.lens.offset_m)
                / self.deposit.lens.thickness_m)
                .clamp(0.0, 1.0);
            let cumulative = self.deposit.original_tonnage_kg * (1.0 - fraction_left);
            // Mass already moved into children cannot be eroded from this body.
            let target =
                cumulative.min(self.deposit.original_tonnage_kg - self.deposit.transferred_kg);
            let eroded = self.deposit.irreversible_eroded_kg.max(target);
            removed = eroded - self.deposit.irreversible_eroded_kg;
            self.deposit.irreversible_eroded_kg = eroded;
            if self.exhausted() {
                self.header.death_time_s = Some(time_s);
                self.deposit.fate = Some(DepositFate::Eroded);
            }
        }
        Ok(ErosionTransfer {
            parent_id: self.header.stable_id,
            removed_kg: removed,
            time_s,
        })
    }
}

/// Resolve the material ancestry of a placer from an immutable snapshot, including
/// fully consumed parents. The child records its own fluvial driver, channel and bed;
/// each parent retains the causal roles of its original mineralizing system.
pub fn mineral_lineage(model: &ReadModel, id: StableId) -> DeepTimeResult<Vec<MineralBody>> {
    let mut headers = BTreeMap::new();
    for h in model
        .anchored_headers
        .iter()
        .filter(|h| h.kind_id == MINERAL_BODY_KIND)
    {
        require(
            headers.insert(h.stable_id, h).is_none(),
            "duplicate mineral record in snapshot",
        )?;
    }
    let mut lineage = Vec::new();
    let mut seen = BTreeSet::new();
    let mut next = Some(id);
    let mut latest_birth = model.sim_time_s;
    while let Some(current) = next {
        require(seen.insert(current), "cycle in placer ancestry")?;
        let header = *headers.get(&current).ok_or_else(|| {
            DeepTimeError::invalid_config(format!("missing ancestral mineral {current}"))
        })?;
        require(
            header.birth_time_s <= latest_birth,
            "ancestral mineral postdates its child or snapshot",
        )?;
        latest_birth = header.birth_time_s;
        let payload = model.anchored_payloads.get(&current).ok_or_else(|| {
            DeepTimeError::invalid_config(format!("missing mineral payload {current}"))
        })?;
        let body = MineralBody::from_anchored_record(&AnchoredRecord {
            header: header.clone(),
            payload: AnchoredPayload::Json(payload.clone()),
        })?;
        next = body.deposit.parent_deposit_id;
        lineage.push(body);
    }
    Ok(lineage)
}

/// Sediment parcel debited only after successful redeposition. The caller supplies
/// the downstream depositional carrier and bed. Not `Clone`, so it routes once.
#[derive(Debug)]
pub struct ErosionTransfer {
    parent_id: StableId,
    removed_kg: f64,
    time_s: f64,
}

/// Partition of one eroded parcel. `placer + dissolved + particulate = removed`.
pub struct ErosionProducts {
    pub placer: Option<MineralBody>,
    pub dissolved_kg: f64,
    pub particulate_export_kg: f64,
}

impl ErosionTransfer {
    /// Mass still waiting to be routed.
    pub fn removed_kg(&self) -> f64 {
        self.removed_kg
    }

    /// Route the parcel: a resistate placer, a dissolved load and particulate
    /// export. On error the parcel is untouched and can be routed again.
    pub fn redeposit(
        &mut self,
        downstream: AnchoredHeader,
        lens: Lens,
        stack: &StrataStack,
        provenance: MineralProvenance,
        resistate_fraction: f64,
        dissolved_fraction: f64,
    ) -> DeepTimeResult<ErosionProducts> {
        fraction(resistate_fraction, "invalid placer fraction")?;
        fraction(dissolved_fraction, "invalid dissolved fraction")?;
        require(
            resistate_fraction + dissolved_fraction <= 1.0,
            "erosion fractions exceed mass",
        )?;
        let placer_kg = self.removed_kg * resistate_fraction;
        let dissolved_kg = self.removed_kg * dissolved_fraction;
        let placer = if placer_kg > 0.0 {
            require(
                downstream.stable_id != self.parent_id && downstream.birth_time_s >= self.time_s,
                "invalid child id or birth time",
            )?;
            Some(MineralBody::emplace(
                downstream,
                DepositKind::PaleoPlacer,
                lens,
                stack,
                placer_kg,
                provenance,
                Some(self.parent_id),
            )?)
        } else {
            None
        };
        Ok(ErosionProducts {
            placer,
            dissolved_kg,
            particulate_export_kg: std::mem::take(&mut self.removed_kg)
                * (1.0 - (resistate_fraction + dissolved_fraction)),
        })
    }
}

/// Directed regional Darcy flow. The head drop is measured from recharge to the named host.
#[derive(Clone, Copy, Debug)]
pub struct BrineFlow {
    pub permeability_m2: f64,
    pub viscosity_pa_s: f64,
    pub density_kg_m3: f64,
    pub gravity_m_s2: f64,
    pub head_drop_m: f64,
    pub path_m: f64,
}

impl BrineFlow {
    /// Signed Darcy flux `q = k rho g / mu * dh / L`, positive toward the host.
    pub fn flux_m_s(self) -> DeepTimeResult<f64> {
        let k = nonnegative(self.permeability_m2, "invalid permeability")?;
        let mu = positive(self.viscosity_pa_s, "invalid brine viscosity")?;
        let rho = positive(self.density_kg_m3, "invalid brine density")?;
        let g = positive(self.gravity_m_s2, "invalid gravity")?;
        let length = positive(self.path_m, "invalid aquifer length")?;
        require(self.head_drop_m.is_finite(), "invalid aquifer head drop")?;
        let q = k * (rho * g / mu) * (self.head_drop_m / length);
        require(q.is_finite(), "Darcy flux overflow")?;
        Ok(q)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum BrineTrap {
    CarbonateReplacement {
        carbonate_host: bool,
        reductant_present: bool,
    },
    SeafloorExhalation {
        euxinic_basin: bool,
        growth_fault: bool,
    },
}

/// Local mass supply and trapping conditions for one accepted interval. Fractions and
/// physical rates are provided by the caller's planet material laws and current stage fields.
#[derive(Clone, Copy, Debug)]
pub enum MineralSystem {
    ArcStockwork {
        arc_magma_kg_s: f64,
        hydrothermal_yield: f64,
        fractured_cupola: bool,
    },
    SupergeneCap {
        weatherable_iron_kg: f64,
        oxidation_rate_s_inv: f64,
        water_table_depth_m: f64,
        burial_depth_m: f64,
        drawdown_m_s: f64,
        erosion_m_s: f64,
    },
    ForelandBrine {
        flow: BrineFlow,
        cross_section_m2: f64,
        metal_kg_m3: f64,
        oxidized_brine: bool,
        trap: BrineTrap,
    },
    FerruginousShelf {
        iron_supply_kg_s: f64,
        shelf: bool,
        ferruginous_deep_water: bool,
        oxygen_pa: f64,
        oxidation_window_pa: [f64; 2],
    },
    ShearZone {
        devolatilized_fluid_kg_s: f64,
        gold_mass_fraction: f64,
        transpression: bool,
        pressure_drop_pa: f64,
    },
    SubmarineVent {
        vent_flow_m3_s: f64,
        metal_kg_m3: f64,
        submarine_rift: bool,
    },
    ImpactMelt {
        segregating_melt_kg_s: f64,
        sulfide_yield: f64,
        sulfur_saturated: bool,
    },
    PeatBurial {
        organic_burial_kg_s: f64,
        anoxic_fraction: f64,
    },
    ThermalSpring {
        carbonate_host: bool,
        slope_break: bool,
        temperature_k: f64,
        saturation_ratio: f64,
        rate_m_s: f64,
        wet_area_m2: f64,
        density_kg_m3: f64,
    },
    /// Supergene chalcocite enrichment: copper leached from the oxidized top of an exhumed
    /// sulfide body (first-order sulfide oxidation) reprecipitates below the water table. Active
    /// while the body's top lies above the water table and the water table descends at least as
    /// fast as erosion strips the blanket (Sillitoe 2005).
    SupergeneBlanket {
        /// Copper in the part of the parent above the water table (kg).
        leachable_cu_kg: f64,
        oxidation_rate_s_inv: f64,
        /// Share of the leached copper caught in the blanket.
        efficiency: f64,
        water_table_depth_m: f64,
        burial_depth_m: f64,
        drawdown_m_s: f64,
        erosion_m_s: f64,
    },
    /// Shock transformation of target carbon to diamond inside an impact's melt and breccia
    /// volume. Instantaneous: the yield does not depend on the interval.
    ImpactShock {
        target_carbon_kg: f64,
        conversion: f64,
        peak_pressure_pa: f64,
        transformation_pressure_pa: f64,
    },
    /// Post-impact hydrothermal system: the melt sheet's heat drives groundwater through the
    /// fractured crater floor, which precipitates its metal load. Instantaneous in the epoch
    /// clock (the system lives for 10^4 to 10^5 years).
    ImpactHydrothermal {
        melt_mass_kg: f64,
        melt_heat_j_kg: f64,
        fluid_heat_j_kg: f64,
        fluid_density_kg_m3: f64,
        metal_kg_m3: f64,
        water_present: bool,
    },
    /// Uranium roll front in crater-fill sediment: oxidized groundwater leaches uranium from a
    /// felsic basement and drops it where it meets reduced (carbonaceous) sediment. Needs an
    /// atmosphere oxidizing enough to keep U6+ dissolved.
    ImpactRollFront {
        darcy_flux_m_s: f64,
        cross_section_m2: f64,
        uranium_kg_m3: f64,
        felsic_basement: bool,
        reduced_trap: bool,
        oxygen_pa: f64,
        mobility_oxygen_pa: f64,
    },
}

impl MineralSystem {
    /// Create the anchored mineral record from this interval's physical yield.
    pub fn form_during(
        self,
        dt_s: f64,
        header: AnchoredHeader,
        lens: Lens,
        stack: &StrataStack,
        provenance: MineralProvenance,
    ) -> DeepTimeResult<Option<MineralBody>> {
        let (kind, kg) = self.yield_kg(dt_s)?;
        if kg == 0.0 {
            return Ok(None);
        }
        MineralBody::form(header, kind, lens, stack, kg, provenance).map(Some)
    }

    /// Mass of the precipitated or transformed phase in kg during this step.
    /// For a gossan this is weathered parent iron, to be debited from the supplied inventory.
    pub fn yield_kg(self, dt_s: f64) -> DeepTimeResult<(DepositKind, f64)> {
        nonnegative(dt_s, "invalid mineral step duration")?;
        let (kind, mass, active) = match self {
            Self::ArcStockwork {
                arc_magma_kg_s,
                hydrothermal_yield,
                fractured_cupola,
            } => (
                DepositKind::PorphyryCuAu,
                nonnegative(arc_magma_kg_s, "invalid arc flux")?
                    * fraction(hydrothermal_yield, "invalid stockwork yield")?
                    * dt_s,
                fractured_cupola,
            ),
            Self::SupergeneCap {
                weatherable_iron_kg,
                oxidation_rate_s_inv,
                water_table_depth_m,
                burial_depth_m,
                drawdown_m_s,
                erosion_m_s,
            } => {
                let available = nonnegative(weatherable_iron_kg, "invalid weatherable iron")?;
                let rate = nonnegative(oxidation_rate_s_inv, "invalid oxidation rate")?;
                nonnegative(water_table_depth_m, "invalid water table depth")?;
                nonnegative(burial_depth_m, "invalid burial depth")?;
                require(drawdown_m_s.is_finite(), "invalid drawdown")?;
                nonnegative(erosion_m_s, "invalid erosion rate")?;
                (
                    DepositKind::IronGossan,
                    available * -(-rate * dt_s).exp_m1(),
                    burial_depth_m < water_table_depth_m && drawdown_m_s >= erosion_m_s,
                )
            }
            Self::ForelandBrine {
                flow,
                cross_section_m2,
                metal_kg_m3,
                oxidized_brine,
                trap,
            } => {
                let (kind, active) = match trap {
                    BrineTrap::CarbonateReplacement {
                        carbonate_host,
                        reductant_present,
                    } => (DepositKind::MvtPbZn, carbonate_host && reductant_present),
                    BrineTrap::SeafloorExhalation {
                        euxinic_basin,
                        growth_fault,
                    } => (DepositKind::Sedex, euxinic_basin && growth_fault),
                };
                // Flow directed away from the host (negative head drop) delivers
                // no metal to it; that is a physical zero, not a fallback.
                (
                    kind,
                    flow.flux_m_s()?.max(0.0)
                        * nonnegative(cross_section_m2, "invalid aquifer area")?
                        * nonnegative(metal_kg_m3, "invalid brine load")?
                        * dt_s,
                    active && oxidized_brine,
                )
            }
            Self::FerruginousShelf {
                iron_supply_kg_s,
                shelf,
                ferruginous_deep_water,
                oxygen_pa,
                oxidation_window_pa: [lo, hi],
            } => {
                nonnegative(oxygen_pa, "invalid oxygen pressure")?;
                require(
                    lo.is_finite() && hi.is_finite() && lo >= 0.0 && lo < hi,
                    "invalid oxidation window",
                )?;
                (
                    DepositKind::Bif,
                    nonnegative(iron_supply_kg_s, "invalid iron supply")? * dt_s,
                    shelf && ferruginous_deep_water && (lo..hi).contains(&oxygen_pa),
                )
            }
            Self::ShearZone {
                devolatilized_fluid_kg_s,
                gold_mass_fraction,
                transpression,
                pressure_drop_pa,
            } => {
                require(pressure_drop_pa.is_finite(), "invalid pressure drop")?;
                (
                    DepositKind::OrogenicAu,
                    nonnegative(devolatilized_fluid_kg_s, "invalid fluid supply")?
                        * fraction(gold_mass_fraction, "invalid gold fraction")?
                        * dt_s,
                    transpression && pressure_drop_pa > 0.0,
                )
            }
            Self::SubmarineVent {
                vent_flow_m3_s,
                metal_kg_m3,
                submarine_rift,
            } => (
                DepositKind::Vms,
                nonnegative(vent_flow_m3_s, "invalid vent flow")?
                    * nonnegative(metal_kg_m3, "invalid vent metal load")?
                    * dt_s,
                submarine_rift,
            ),
            Self::ImpactMelt {
                segregating_melt_kg_s,
                sulfide_yield,
                sulfur_saturated,
            } => (
                DepositKind::ImpactNiCu,
                nonnegative(segregating_melt_kg_s, "invalid melt flux")?
                    * fraction(sulfide_yield, "invalid sulfide yield")?
                    * dt_s,
                sulfur_saturated,
            ),
            Self::PeatBurial {
                organic_burial_kg_s,
                anoxic_fraction,
            } => (
                DepositKind::Coal,
                nonnegative(organic_burial_kg_s, "invalid peat flux")?
                    * fraction(anoxic_fraction, "invalid peat retention")?
                    * dt_s,
                true,
            ),
            Self::ThermalSpring {
                carbonate_host,
                slope_break,
                temperature_k,
                saturation_ratio,
                rate_m_s,
                wet_area_m2,
                density_kg_m3,
            } => {
                positive(temperature_k, "invalid spring temperature")?;
                let excess =
                    (nonnegative(saturation_ratio, "invalid calcite saturation")? - 1.0).max(0.0);
                (
                    DepositKind::GeothermalTravertine,
                    excess
                        * nonnegative(rate_m_s, "invalid calcite rate")?
                        * nonnegative(wet_area_m2, "invalid terrace area")?
                        * positive(density_kg_m3, "invalid calcite density")?
                        * dt_s,
                    carbonate_host && slope_break && temperature_k > TRAVERTINE_MIN_TEMPERATURE_K,
                )
            }
            Self::SupergeneBlanket {
                leachable_cu_kg,
                oxidation_rate_s_inv,
                efficiency,
                water_table_depth_m,
                burial_depth_m,
                drawdown_m_s,
                erosion_m_s,
            } => {
                let available = nonnegative(leachable_cu_kg, "invalid leachable copper")?;
                let rate = nonnegative(oxidation_rate_s_inv, "invalid oxidation rate")?;
                let eff = fraction(efficiency, "invalid supergene efficiency")?;
                nonnegative(water_table_depth_m, "invalid water table depth")?;
                nonnegative(burial_depth_m, "invalid burial depth")?;
                require(drawdown_m_s.is_finite(), "invalid drawdown")?;
                nonnegative(erosion_m_s, "invalid erosion rate")?;
                (
                    DepositKind::SupergeneCuBlanket,
                    available * eff * -(-rate * dt_s).exp_m1(),
                    burial_depth_m < water_table_depth_m && drawdown_m_s >= erosion_m_s,
                )
            }
            Self::ImpactShock {
                target_carbon_kg,
                conversion,
                peak_pressure_pa,
                transformation_pressure_pa,
            } => (
                DepositKind::ImpactDiamond,
                nonnegative(target_carbon_kg, "invalid target carbon")?
                    * fraction(conversion, "invalid diamond conversion")?,
                nonnegative(peak_pressure_pa, "invalid shock pressure")?
                    >= positive(
                        transformation_pressure_pa,
                        "invalid transformation pressure",
                    )?,
            ),
            Self::ImpactHydrothermal {
                melt_mass_kg,
                melt_heat_j_kg,
                fluid_heat_j_kg,
                fluid_density_kg_m3,
                metal_kg_m3,
                water_present,
            } => {
                let heat = nonnegative(melt_mass_kg, "invalid melt mass")?
                    * nonnegative(melt_heat_j_kg, "invalid melt heat")?;
                let fluid_m3 = heat
                    / positive(fluid_heat_j_kg, "invalid fluid heat")?
                    / positive(fluid_density_kg_m3, "invalid fluid density")?;
                (
                    DepositKind::ImpactHydrothermalCuZnAu,
                    fluid_m3 * nonnegative(metal_kg_m3, "invalid fluid metal load")?,
                    water_present,
                )
            }
            Self::ImpactRollFront {
                darcy_flux_m_s,
                cross_section_m2,
                uranium_kg_m3,
                felsic_basement,
                reduced_trap,
                oxygen_pa,
                mobility_oxygen_pa,
            } => (
                DepositKind::ImpactBasinU,
                nonnegative(darcy_flux_m_s, "invalid groundwater flux")?
                    * nonnegative(cross_section_m2, "invalid aquifer section")?
                    * nonnegative(uranium_kg_m3, "invalid uranium load")?
                    * dt_s,
                felsic_basement
                    && reduced_trap
                    && nonnegative(oxygen_pa, "invalid oxygen pressure")?
                        >= nonnegative(mobility_oxygen_pa, "invalid mobility threshold")?,
            ),
        };
        nonnegative(mass, "mineral yield overflow")?;
        Ok((kind, if active { mass } else { 0.0 }))
    }
}
