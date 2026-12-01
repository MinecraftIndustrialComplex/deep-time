// SPDX-License-Identifier: MPL-2.0
//! Interval-first chunk compilation over an immutable evaluator pin.
//!
//! The compiled path must reproduce `MaterialEvaluator::compile_chunk_sections_reference`
//! bit for bit, including section packing and temperature ranges (Gate #6). It skips work
//! only where one of these certificates proves the skipped voxels:
//!
//! 1. **Host runs.** Every per-voxel crust decision (`crust_host`, the strata walk, ore and
//!    contact intervals) is a threshold on depth, and depth is monotone in `y`. Binary searches
//!    with the reference's own comparisons and summation order find each change, so a run
//!    holds one host exactly.
//! 2. **Cave masks.** The cave window is a monotone interval in `y`, at most 93 voxels tall.
//!    Its noise bits are evaluated once per column with the reference expression.
//! 3. **Uniform rock.** A section is one block if every column holds one layer there. For the
//!    crust that also means one host run and an all-clear or all-carved cave mask. Its
//!    temperature range then comes from the two endpoints, because each layer's geotherm
//!    branch is monotone in depth. When the crust conduction and extension-heating terms have
//!    opposite signs, the range is taken over every voxel instead.
//! 4. **Cover spans.** Water, sea ice, ocean ice and snow fill contiguous intervals with
//!    identical identity channels and the column's air temperature.
//! 5. **Fallout.** The only overlay input that changes a rock voxel is fallout on the top
//!    voxel, so a section holding a fallout-bearing top is always evaluated voxel by voxel.
//!
//! Anything not certified goes through `mixed_section`. That evaluates every voxel with the
//! reference voxel function and only reuses the host and cave bits proved above.

use super::evaluator::{
    BaseColumnSample, CAVE_MAX_DEPTH_BLOCKS, CAVE_MIN_DEPTH_BLOCKS, ColumnSample, CompiledChunk,
    CompiledSection, CrustHost, MaterialEvaluator, SectionContent, VoxelKind, VoxelMaterial,
    chunk_origin,
};
use super::mesoscale::{MesoscaleInputs, MesoscaleRefinement};
use super::projection::{ProjectedPoint, guarded_interfaces};
use super::sdf::{SdfModifier, SdfModifiers};
use deeptime_live::LiveOverlaySnapshot;
use deeptime_model::{DeepTimeResult, PlanetView, ProjectionKind, VerticalBudget};
use std::ops::Range;

type MesoscaleSampler<'a> = dyn Fn([f64; 3]) -> DeepTimeResult<MesoscaleInputs> + 'a;

/// Optional geometry inputs. The sampler supplies continuously interpolated macro inputs in
/// the planet frame, including carrier relief and rock competence. Both options are off by
/// default for exact parity with the base reference path.
#[derive(Default)]
pub struct ChunkGeologyOptions<'a> {
    pub mesoscale: Option<(&'a MesoscaleRefinement, &'a MesoscaleSampler<'a>)>,
    pub sdf: Option<&'a SdfModifiers>,
}

#[derive(Clone, Copy)]
struct HostRun {
    end: i64,
    host: CrustHost,
}

struct Geotherm {
    surface_k: f64,
    mantle_k: f64,
    lab: f64,
    cmb: f64,
}

impl Geotherm {
    #[inline]
    fn interior_k(&self, depth: f64, radius: f64) -> f32 {
        // Temperature branch of InteriorProfile::sample_at_depth, with the
        // guarded interfaces computed once during column compilation. Keep its
        // arithmetic order so the rounded range agrees with the reference.
        let d = depth.min(radius);
        let temp = if d <= self.lab {
            self.surface_k + (self.mantle_k - self.surface_k) * (d / self.lab)
        } else if d <= self.cmb {
            self.mantle_k + 1_400.0 * ((d - self.lab) / (self.cmb - self.lab))
        } else {
            (self.mantle_k + 1_400.0) + 2_200.0 * ((d - self.cmb) / (radius - self.cmb).max(1.0))
        };
        temp as f32
    }
}

/// Cave carving decisions of one column's crust, one bit per voxel from `start`.
///
/// The reference carves a crust voxel when the column is dry, its center lies
/// `CAVE_MIN_DEPTH_BLOCKS..=CAVE_MAX_DEPTH_BLOCKS` below the continuous surface, and the cave
/// noise passes. The depth window is monotone in `y` and spans at most 93 voxel centers, so the
/// whole decision fits in a `u128`.
struct CaveMask {
    start: i64,
    bits: u128,
}

impl CaveMask {
    /// `runs` are the column's host runs from `crust.start`; the cave decision reads the run's
    /// host material exactly as the reference reads `crust_host` at the voxel.
    fn compile(
        eval: &MaterialEvaluator,
        base: &BaseColumnSample,
        crust: Range<i64>,
        runs: &[HostRun],
    ) -> Self {
        let mut mask = Self {
            start: crust.start,
            bits: 0,
        };
        if base.fluid.is_none() {
            // Same expression as the reference: `radial.surface_y - (by + 0.5)`.
            let below = |y| base.radial.surface_y - (y as f64 + 0.5);
            mask.start = first_true(crust.start, crust.end, |y| {
                below(y) <= CAVE_MAX_DEPTH_BLOCKS
            });
            let end = first_true(mask.start, crust.end, |y| below(y) < CAVE_MIN_DEPTH_BLOCKS);
            debug_assert!(end - mask.start <= 128, "cave window exceeds 128 voxels");
            let mut run = runs.partition_point(|r| r.end <= mask.start);
            for y in mask.start..end {
                while runs.get(run).is_some_and(|r| r.end <= y) {
                    run += 1;
                }
                let material = runs.get(run).and_then(|r| r.host.material());
                if eval.cave_at(base, y as f64 + 0.5, material) {
                    mask.bits |= 1 << (y - mask.start);
                }
            }
        }
        mask
    }

    /// Bit `k` of the result says whether the column is carved at `y0 + k`.
    fn section_bits(&self, y0: i32) -> u16 {
        match i64::from(y0) - self.start {
            offset @ -15..=-1 => (self.bits << -offset) as u16,
            offset @ 0..=127 => (self.bits >> offset) as u16,
            _ => 0,
        }
    }
}

struct ColumnProgram {
    sample: ColumnSample,
    geotherm: Geotherm,
    crust_start: i64,
    host_runs: Vec<HostRun>,
    caves: CaveMask,
    canonical_xz: [f64; 2],
    modifiers: Vec<usize>,
}

impl ColumnProgram {
    /// The reference voxel depth: `radial.depth_below_surface_m(by + 0.5).max(0.0)`. Monotone
    /// non-increasing in `y`, which every binary search below relies on.
    fn depth(base: &BaseColumnSample, y: i64) -> f64 {
        base.radial.depth_below_surface_m(y as f64 + 0.5).max(0.0)
    }

    fn from_base(
        eval: &MaterialEvaluator,
        sample: ColumnSample,
        point: &ProjectedPoint,
        modifiers: &[(SdfModifier, Option<VoxelKind>)],
        interior_sections: &mut [Range<i64>; 4],
    ) -> Self {
        let base = sample.base;
        let vb = eval.projection().vertical();
        let min_y = i64::from(vb.min_y);
        let rock_end = i64::from(base.ocean_floor_y) + 1;
        let r = eval.model().body_params.radius_m;
        let (moho, lab, cmb, icb) = guarded_interfaces(&base.interior);
        // Walk up through inner core, outer core, asthenosphere and lithospheric mantle. Each
        // layer ends at the first voxel shallower than its top interface, the comparison
        // `InteriorProfile::sample_at_depth` makes on the same clamped depth. Narrow the
        // chunk-wide whole-section range of each layer to this column's run.
        let mut start = min_y;
        for (depth, section_range) in [icb, cmb, lab, moho].into_iter().zip(interior_sections) {
            let end = first_true(start, rock_end, |y| Self::depth(&base, y).min(r) < depth);
            section_range.start = section_range.start.max((start - min_y + 15) / 16);
            section_range.end = section_range.end.min((end - min_y) / 16);
            start = end;
        }

        // `start..rock_end` is the crust. Cut it wherever a `crust_host` comparison flips,
        // using the same predicate on the same depth: the cap base (`depth < cap`), then on the
        // shifted depth `s = depth - strata_shift` the contact top (`s >= top`), the ore
        // interval or every ore zone (`top <= s <= bottom`), and each strata boundary
        // (`s - dip < sum`, summed in `stratum`'s order). Adjacent equal hosts merge.
        let mut host_runs: Vec<HostRun> = Vec::new();
        if start < rock_end {
            let mut cuts = Vec::new();
            let mut cut = |p: &dyn Fn(f64) -> bool| {
                let y = first_true(start, rock_end, |y| p(Self::depth(&base, y)));
                if y > start && y < rock_end {
                    cuts.push(y);
                }
            };
            let shift = base.strata_shift_m;
            if let Some(cap) = base.cap {
                cut(&|d| d < cap.thickness_m);
            }
            if let Some(contact) = base.contact {
                cut(&|d| d - shift < contact.top_depth_m);
            }
            if let Some(ore) = base.ore {
                match ore.zones {
                    None => {
                        cut(&|d| d - shift <= ore.bottom_depth_m);
                        cut(&|d| d - shift < ore.top_depth_m);
                    }
                    Some(zones) => {
                        for (top, bottom) in zones.intervals() {
                            if top <= bottom {
                                cut(&|d| d - shift <= bottom);
                                cut(&|d| d - shift < top);
                            }
                        }
                    }
                }
            }
            let stack = &eval.model().strata[base.cell as usize];
            let mut boundary = 0.0;
            for unit in stack.units[..stack.truncation_index].iter().rev() {
                let thickness = f64::from(unit.remaining_thickness_m);
                if thickness <= 0.0 {
                    continue;
                }
                boundary += thickness;
                cut(&|d| (d - shift) - base.dip_offset_m < boundary);
            }
            cuts.sort_unstable();
            cuts.dedup();
            let mut y = start;
            for end in cuts.into_iter().chain([rock_end]) {
                let host = eval.crust_host(&base, Self::depth(&base, y));
                if let Some(last) = host_runs.last_mut()
                    && last.host.same_block(host)
                {
                    last.end = end;
                } else {
                    host_runs.push(HostRun { end, host });
                }
                y = end;
            }
        }

        let canonical_xz = [
            point.canonical_bx as f64 + 0.5,
            point.canonical_bz as f64 + 0.5,
        ];
        let modifiers = modifiers
            .iter()
            .enumerate()
            .filter_map(|(index, (modifier, _))| {
                modifier
                    .bounds()
                    .intersects_column(
                        canonical_xz[0],
                        canonical_xz[1],
                        [f64::from(vb.min_y) + 0.5, f64::from(vb.max_y) + 0.5],
                    )
                    .then_some(index)
            })
            .collect();

        Self {
            geotherm: Geotherm {
                surface_k: f64::from(base.interior.surface_temp_k),
                mantle_k: f64::from(base.interior.mantle_temp_k),
                lab,
                cmb,
            },
            sample,
            crust_start: start,
            caves: CaveMask::compile(eval, &base, start..rock_end, &host_runs),
            host_runs,
            canonical_xz,
            modifiers,
        }
    }

    fn host_run(&self, y: i32) -> Option<HostRun> {
        let y = i64::from(y);
        if y < self.crust_start {
            return None;
        }
        self.host_runs
            .get(self.host_runs.partition_point(|run| run.end <= y))
            .copied()
    }

    /// Temperature range of the section at `y0` in this column, if the whole section is one
    /// crust block identical to `rep`. The caller guarantees that `y0..y0 + 16` lies in this
    /// column's crust.
    fn uniform_crust_temperatures(
        &self,
        eval: &MaterialEvaluator,
        y0: i32,
        rep: VoxelMaterial,
    ) -> Option<(f32, f32)> {
        let y1 = y0 + 15;
        let run = self.host_run(y0)?;
        let caves = self.caves.section_bits(y0);
        if run.end <= i64::from(y1) || (caves != 0 && caves != u16::MAX) || run.host.is_dithered() {
            return None;
        }
        // One host and one cave state over the section, inside the crust: every voxel has the
        // identity of `y0`.
        let host = Some((run.host, caves != 0));
        let top = eval.voxel_with_host(&self.sample, y0, host, true);
        if !top.same_block(&rep) {
            return None;
        }

        // Crust temperature is `f32(f64(geotherm) + ext * min(depth, moho) / k)`. The crust lies
        // above the LAB, on the first geotherm branch, which is monotone with the sign of
        // `mantle - surface`. The extension term is monotone with the sign of `ext`. Rounding
        // keeps monotone sums monotone, so when the two signs agree (or one term is constant)
        // the section endpoints are the extrema.
        let base = &self.sample.base;
        let gradient = base.interior.mantle_temp_k - base.interior.surface_temp_k;
        let ext = base.extension_heat_flux_w_m2;
        let monotone =
            ext.is_finite() && (ext == 0.0 || gradient == 0.0 || (ext > 0.0) == (gradient > 0.0));
        if monotone {
            let bottom = eval.voxel_with_host(&self.sample, y1, host, true);
            let (a, b) = (top.temperature_k, bottom.temperature_k);
            return Some((a.min(b), a.max(b)));
        }
        // Opposing terms can put the extremum inside the section after rounding. Sample the
        // scalar temperature of every voxel; the identity is already certified.
        let radius = eval.model().body_params.radius_m;
        let mut range = (f32::INFINITY, f32::NEG_INFINITY);
        for y in y0..=y1 {
            let d = Self::depth(base, i64::from(y));
            let t = base.crust_temperature(d, self.geotherm.interior_k(d, radius));
            range = (range.0.min(t), range.1.max(t));
        }
        Some(range)
    }
}

/// Compiled host and cave bit of voxel `y`, given the cave bits of the section from `y0`, in
/// the form `voxel_with_host` takes. `None` outside the crust host runs, where the voxel
/// function evaluates the reference host itself.
fn compiled_host(run: Option<HostRun>, caves: u16, y0: i32, y: i32) -> Option<(CrustHost, bool)> {
    run.map(|r| (r.host, caves & (1 << (y - y0)) != 0))
}

/// Section indices wholly contained in an absolute, half-open voxel interval.
fn whole_sections(start: i64, end: i64, min_y: i64) -> Range<usize> {
    ((start - min_y + 15) / 16) as usize..((end - min_y) / 16) as usize
}

/// A section certified to hold one block identity in every voxel.
#[derive(Clone, Copy)]
struct UniformSection {
    /// The reference representative: column 0 at `y0 + 8`.
    voxel: VoxelMaterial,
    /// Exact `(min, max)` voxel temperature over the section.
    temperature_range_k: (f32, f32),
}

/// The common water, ice and snow intervals across the composed columns, as half-open
/// absolute `y` ranges. A column with no voxels of a kind makes that kind's intersection empty.
///
/// Above the solid floor the reference fills `(floor, sea_top - sea_ice]` with water, the rest
/// of the sea with ice (sea ice, or a frozen ocean), then `(base top, top + snow]` with snow.
/// All three use the identity of `VoxelMaterial::air` with only the kind changed, and the
/// column's air temperature. The only other identity input is fallout on the top voxel, which
/// `fallout_sections` excludes.
struct CoverSpans {
    spans: [Range<i64>; 3],
    temperatures: (f32, f32),
    /// Sections that hold the top voxel of a column with nonzero fallout bits.
    fallout_sections: Vec<bool>,
}

impl CoverSpans {
    fn new(cols: &[ColumnSample], vb: &VerticalBudget) -> Self {
        let mut spans = std::array::from_fn(|_| i64::from(vb.min_y)..i64::from(vb.max_y) + 1);
        let mut temperatures = (f32::INFINITY, f32::NEG_INFINITY);
        let mut fallout_sections = vec![false; vb.section_count()];
        for col in cols {
            let floor_end = i64::from(col.base.ocean_floor_y) + 1;
            let fluid_end = i64::from(col.base.fill_top_y.max(col.base.ocean_floor_y)) + 1;
            let water_end = match col.base.fluid {
                Some(VoxelKind::Water) => fluid_end - i64::from(col.sea_ice_voxels),
                Some(_) => floor_end,
                None => fluid_end - i64::from(col.base.fill_ice_voxels),
            };
            let snow_end = i64::from(col.surface_y) + 1;
            let runs = [
                floor_end..water_end,
                water_end..fluid_end,
                fluid_end..snow_end,
            ];
            for (common, run) in spans.iter_mut().zip(runs) {
                common.start = common.start.max(run.start);
                common.end = common.end.min(run.end);
            }
            let t = col.overlay.map_or(col.base.surface_temp_k, |o| o.temp_k);
            temperatures = (temperatures.0.min(t), temperatures.1.max(t));
            if col.overlay.is_some_and(|o| o.fallout_kg_m2.to_bits() != 0) {
                fallout_sections[((col.surface_y - vb.min_y) / 16) as usize] = true;
            }
        }
        Self {
            spans,
            temperatures,
            fallout_sections,
        }
    }

    fn contains_section(&self, y0: i32) -> bool {
        let y0 = i64::from(y0);
        self.spans
            .iter()
            .any(|span| span.start <= y0 && y0 + 16 <= span.end)
    }

    fn uniform_section(
        &self,
        eval: &MaterialEvaluator,
        cols: &[ColumnSample],
        y0: i32,
    ) -> Option<UniformSection> {
        self.contains_section(y0).then(|| UniformSection {
            voxel: eval.voxel_in_column(&cols[0], y0 + 8),
            temperature_range_k: self.temperatures,
        })
    }
}

/// Finds the first true coordinate of a monotone predicate in `lo..hi`, or returns `hi`.
fn first_true(mut lo: i64, mut hi: i64, p: impl Fn(i64) -> bool) -> i64 {
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if p(mid) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    lo
}

/// Compiled base geology for one chunk. Execute repeatedly with uncached live overlays.
pub struct ChunkGeologyProgram<'eval> {
    evaluator: &'eval MaterialEvaluator,
    cx: i64,
    cz: i64,
    columns: Vec<ColumnProgram>,
    uniform_rock: Vec<Option<UniformSection>>,
    sdf: Vec<(SdfModifier, Option<VoxelKind>)>,
    sdf_sections: Vec<bool>,
    /// Sections a landform void may carve: always evaluated voxel by voxel.
    void_sections: Vec<bool>,
}

impl<'eval> ChunkGeologyProgram<'eval> {
    pub fn compile_chunk(
        evaluator: &'eval MaterialEvaluator,
        cx: i64,
        cz: i64,
    ) -> DeepTimeResult<Self> {
        Self::compile_chunk_with_options(evaluator, cx, cz, &ChunkGeologyOptions::default())
    }

    /// Compiles the whole chunk lattice against the evaluator's shared BVH. The SDF and
    /// mesoscale inputs, when present, are part of the caller's choice of synthesis configuration.
    pub fn compile_chunk_with_options(
        evaluator: &'eval MaterialEvaluator,
        cx: i64,
        cz: i64,
        options: &ChunkGeologyOptions<'_>,
    ) -> DeepTimeResult<Self> {
        let projection = evaluator.projection();
        let vb = projection.vertical();
        let (bx, bz) = (chunk_origin(cx)?, chunk_origin(cz)?);
        let mut points = Vec::with_capacity(256);
        let mut face_bounds = [None::<([f64; 2], [f64; 2])>; 6];
        // The full net footprint includes the outer half-cell boxes after wrapping
        // and folding. For a cylindrical chunk, use a spherical cap to also cover
        // the continuous footprint where it crosses a cube chart boundary.
        let cylindrical = projection.kind() == ProjectionKind::Cylindrical;
        let pad = 1.0 / projection.face_size() as f64;
        for z in 0..16 {
            for x in 0..16 {
                let p = projection.block_to_sphere(bx + x, bz + z)?;
                if !cylindrical {
                    let uv = [2.0 * p.u_face - 1.0, 2.0 * p.v_face - 1.0];
                    let (min, max) = face_bounds[p.face as usize].get_or_insert((uv, uv));
                    for i in 0..2 {
                        min[i] = min[i].min((uv[i] - pad).max(-1.0));
                        max[i] = max[i].max((uv[i] + pad).min(1.0));
                    }
                }
                points.push(p);
            }
        }
        let index = evaluator.feature_bvh();
        let mut candidates = Vec::new();
        let y_range = [vb.min_y, vb.max_y];
        if cylindrical {
            // The chosen centre is at most 8.5 blocks from either edge on each axis.
            index.append_cap_hits(
                projection,
                points[8 * 16 + 8].dir_unit,
                17.0 * projection.max_block_angle_rad(),
                y_range,
                &mut candidates,
            );
        } else {
            for (face, bounds) in face_bounds.into_iter().enumerate() {
                if let Some((min, max)) = bounds {
                    index.append_hits(face as u8, min, max, y_range, &mut candidates);
                }
            }
        }
        candidates.sort_unstable();
        candidates.dedup();

        let sdf: Vec<_> = options
            .sdf
            .iter()
            .flat_map(|s| s.iter())
            .map(|m| {
                Ok((
                    *m,
                    m.material().map(|id| evaluator.rock_kind(id)).transpose()?,
                ))
            })
            .collect::<DeepTimeResult<_>>()?;
        let mut interior_sections = std::array::from_fn(|_| 0..vb.section_count() as i64);
        let mut columns = Vec::with_capacity(256);
        let mut sdf_sections = vec![false; vb.section_count()];
        for (i, p) in points.into_iter().enumerate() {
            let offset = match options.mesoscale {
                Some((refinement, sample)) => {
                    refinement.elevation_offset_m(p.dir_unit, sample(p.dir_unit)?)?
                }
                None => 0.0,
            };
            let base = evaluator.base_column_with_candidates(&p, Some(&candidates), offset)?;
            let sample = evaluator.compose(bx + (i % 16) as i64, bz + (i / 16) as i64, base, None);
            let column =
                ColumnProgram::from_base(evaluator, sample, &p, &sdf, &mut interior_sections);
            for &modifier in &column.modifiers {
                let bounds = sdf[modifier].0.bounds();
                let lo = ((bounds.min()[1] - 0.5).ceil() as i64).max(i64::from(vb.min_y));
                let hi = ((bounds.max()[1] - 0.5).floor() as i64).min(i64::from(vb.max_y));
                if lo <= hi {
                    let first = ((lo - i64::from(vb.min_y)) / 16) as usize;
                    let last = ((hi - i64::from(vb.min_y)) / 16) as usize;
                    sdf_sections[first..=last].fill(true);
                }
            }
            columns.push(column);
        }

        let uniform_rock = Self::compile_uniform_rock(evaluator, &columns, interior_sections);
        let mut void_sections = vec![false; vb.section_count()];
        for column in &columns {
            let [x, z] = column.sample.base.canonical_xz;
            for m in evaluator.landform_sdf() {
                let b = m.bounds();
                let y_range = [f64::from(vb.min_y) + 0.5, f64::from(vb.max_y) + 0.5];
                if b.intersects_column(x, z, y_range) {
                    let lo = ((b.min()[1] - 0.5).ceil() as i64).max(i64::from(vb.min_y));
                    let hi = ((b.max()[1] - 0.5).floor() as i64).min(i64::from(vb.max_y));
                    if lo <= hi {
                        let first = ((lo - i64::from(vb.min_y)) / 16) as usize;
                        let last = ((hi - i64::from(vb.min_y)) / 16) as usize;
                        void_sections[first..=last].fill(true);
                    }
                }
            }
        }
        Ok(Self {
            evaluator,
            cx,
            cz,
            columns,
            uniform_rock,
            sdf,
            sdf_sections,
            void_sections,
        })
    }

    /// The chunk's 256 base columns in `x + 16 * z` order.
    pub fn base_columns(&self) -> Vec<BaseColumnSample> {
        self.columns.iter().map(|c| c.sample.base).collect()
    }

    pub fn execute(&self, overlay: Option<&LiveOverlaySnapshot>) -> DeepTimeResult<CompiledChunk> {
        let view = self.evaluator.view_with_overlay(overlay)?;
        Ok(self.execute_with_view(overlay, view))
    }

    pub(super) fn execute_with_view(
        &self,
        overlay: Option<&LiveOverlaySnapshot>,
        view: PlanetView,
    ) -> CompiledChunk {
        let vb = self.evaluator.projection().vertical();
        let cols: [_; 256] = std::array::from_fn(|i| {
            let col = self.columns[i].sample;
            match overlay {
                Some(snap) => self.evaluator.compose(col.bx, col.bz, col.base, Some(snap)),
                None => col,
            }
        });
        let mut surface_y = cols.map(|c| c.surface_y);
        let mut ocean_floor_y = cols.map(|c| c.base.ocean_floor_y);
        let max_top = *surface_y.iter().max().expect("nonempty chunk lattice");
        let cover = CoverSpans::new(&cols, vb);
        let mut sections = Vec::with_capacity(vb.section_count());
        let mut changed = [false; 256];
        for (index, &sdf_mixed) in self.sdf_sections.iter().enumerate() {
            let y_base = vb.min_y + 16 * index as i32;
            // Every column is non-air (or cave air) up to its own top, so a section is open sky
            // exactly when it starts above the highest top.
            let (mut content, mut temperature_range_k) = if y_base > max_top {
                (SectionContent::EmptyAir, None)
            } else {
                let certified = if cover.fallout_sections[index] || self.void_sections[index] {
                    None
                } else {
                    self.uniform_rock[index]
                        .or_else(|| cover.uniform_section(self.evaluator, &cols, y_base))
                };
                match certified {
                    Some(uniform) => (
                        SectionContent::SingleValue(uniform.voxel),
                        Some(uniform.temperature_range_k),
                    ),
                    None => self.mixed_section(&cols, y_base, self.void_sections[index]),
                }
            };
            if sdf_mixed && self.apply_sdf_section(&mut content, y_base, &mut changed) {
                // SDF operations preserve temperatures. A section opened in the sky
                // inherits the decoded sky temperature of zero.
                temperature_range_k.get_or_insert((0.0, 0.0));
            }
            sections.push(CompiledSection {
                index,
                y_base,
                content,
                temperature_range_k,
            });
        }

        // Only columns actually edited by SDF need a new top or solid floor.
        for (i, edited) in changed.into_iter().enumerate() {
            if edited {
                (surface_y[i], ocean_floor_y[i]) = modified_tops(&sections, i, vb);
            }
        }
        CompiledChunk {
            cx: self.cx,
            cz: self.cz,
            view,
            min_y: vb.min_y,
            sections,
            surface_y,
            ocean_floor_y,
        }
    }

    /// Certifies the uniform rock sections once per program. Rock identity and temperature
    /// never depend on the overlay; the fallout exception is applied in `execute_with_view`.
    ///
    /// Deep layers: a section inside one non-crust layer in every column has that layer's
    /// identity everywhere. Each geotherm branch is affine in depth, so monotone after
    /// rounding, and a layer stays on one branch except at its exact top interface. The
    /// branches meet exactly at the CMB (`x / x == 1`). At the LAB the first branch can end
    /// one f64 ulp away from `mantle_k`, far below the change over one voxel. The endpoints of
    /// each column's section are therefore its temperature extrema.
    ///
    /// Crust: every section above all columns' crust bases and below all solid tops is
    /// certified per column by `ColumnProgram::uniform_crust_temperatures`.
    fn compile_uniform_rock(
        evaluator: &MaterialEvaluator,
        columns: &[ColumnProgram],
        interior: [Range<i64>; 4],
    ) -> Vec<Option<UniformSection>> {
        let vb = evaluator.projection().vertical();
        let min_y = i64::from(vb.min_y);
        let radius = evaluator.model().body_params.radius_m;
        let section_y0 = |index: usize| vb.min_y + 16 * index as i32;
        // The reference packs a uniform section as column 0 at `y0 + 8`.
        let first = &columns[0].sample;
        let representative = |index| evaluator.voxel_in_column(first, section_y0(index) + 8);
        let mut result = vec![None; vb.section_count()];

        for range in interior {
            let range = range.start as usize..range.end.max(range.start) as usize;
            for index in range.clone() {
                result[index] = Some(UniformSection {
                    voxel: representative(index),
                    temperature_range_k: (f32::INFINITY, f32::NEG_INFINITY),
                });
            }
            // Column-major order keeps each column's radial coefficients hot.
            for col in columns {
                let temp = |y: i32| {
                    let depth = ColumnProgram::depth(&col.sample.base, i64::from(y));
                    col.geotherm.interior_k(depth, radius)
                };
                for index in range.clone() {
                    let y0 = section_y0(index);
                    let (a, b) = (temp(y0), temp(y0 + 15));
                    let (lo, hi) = &mut result[index]
                        .as_mut()
                        .expect("interior section has a representative")
                        .temperature_range_k;
                    *lo = lo.min(a.min(b));
                    *hi = hi.max(a.max(b));
                }
            }
        }

        let crust_base = columns
            .iter()
            .map(|col| col.crust_start)
            .max()
            .expect("chunk has columns");
        let solid_end = columns
            .iter()
            .map(|col| i64::from(col.sample.base.ocean_floor_y) + 1)
            .min()
            .expect("chunk has columns");
        for index in whole_sections(crust_base, solid_end, min_y) {
            let y0 = section_y0(index);
            let voxel = representative(index);
            let range =
                columns
                    .iter()
                    .try_fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), col| {
                        let (a, b) = col.uniform_crust_temperatures(evaluator, y0, voxel)?;
                        Some((lo.min(a), hi.max(b)))
                    });
            result[index] = range.map(|temperature_range_k| UniformSection {
                voxel,
                temperature_range_k,
            });
        }
        result
    }

    /// Evaluates every voxel of the section at `y0` with the reference voxel function, reusing
    /// only the compiled host runs and cave bits. Packs like the reference: `SingleValue` of
    /// column 0 at `y0 + 8` when every identity matches, else `Mixed`. `voids` is the section's
    /// `void_sections` entry: where it is `false` no landform void's bounds reach a voxel of the
    /// section in any column, so the per-voxel void scan is skipped.
    fn mixed_section(
        &self,
        cols: &[ColumnSample],
        y0: i32,
        voids: bool,
    ) -> (SectionContent, Option<(f32, f32)>) {
        let caves: [_; 256] = std::array::from_fn(|i| self.columns[i].caves.section_bits(y0));
        let voxel_at = |i: usize, y: i32, run: Option<HostRun>| {
            let host = compiled_host(run, caves[i], y0, y);
            self.evaluator.voxel_with_host(&cols[i], y, host, voids)
        };
        let first = self.evaluator.voxel_in_column(&cols[0], y0);
        let mut voxels = Vec::new();
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        let mut runs: [_; 256] = std::array::from_fn(|i| self.columns[i].host_run(y0));
        for y in y0..=y0 + 15 {
            for (i, (column, run)) in self.columns.iter().zip(&mut runs).enumerate() {
                // Advance the cached run when `y` enters the crust or leaves the run.
                let yy = i64::from(y);
                if yy == column.crust_start || run.is_some_and(|r| r.end == yy) {
                    *run = column.host_run(y);
                }
                let voxel = voxel_at(i, y, *run);
                lo = lo.min(voxel.temperature_k);
                hi = hi.max(voxel.temperature_k);
                if voxels.is_empty() {
                    if first.same_block(&voxel) {
                        continue;
                    }
                    // The first identity change makes the section mixed. Only now rebuild the
                    // skipped prefix, with its exact per-voxel temperatures.
                    voxels.reserve_exact(4096);
                    for skipped in 0..(y - y0) as usize * 256 + i {
                        let py = y0 + (skipped / 256) as i32;
                        let ci = skipped % 256;
                        voxels.push(voxel_at(ci, py, self.columns[ci].host_run(py)));
                    }
                }
                voxels.push(voxel);
            }
        }
        let content = if voxels.is_empty() {
            SectionContent::SingleValue(self.evaluator.voxel_in_column(&cols[0], y0 + 8))
        } else {
            SectionContent::Mixed(voxels.into_boxed_slice())
        };
        (content, Some((lo, hi)))
    }

    fn apply_sdf_section(
        &self,
        content: &mut SectionContent,
        y0: i32,
        changed: &mut [bool; 256],
    ) -> bool {
        let mut edited = false;
        for (i, column) in self.columns.iter().enumerate() {
            let [x, z] = column.canonical_xz;
            let bounds_y = [f64::from(y0) + 0.5, f64::from(y0 + 15) + 0.5];
            let modifiers: Vec<_> = column
                .modifiers
                .iter()
                .map(|&j| self.sdf[j])
                .filter(|(m, _)| m.bounds().intersects_column(x, z, bounds_y))
                .collect();
            if modifiers.is_empty() {
                continue;
            }
            for ly in 0..16 {
                let p = [x, f64::from(y0 + ly) + 0.5, z];
                let index = ly as usize * 256 + i;
                let base = section_voxel(content, index);
                let voxel = modifiers
                    .iter()
                    .fold(base, |v, (m, kind)| m.apply(p, v, *kind));
                if !base.same_block(&voxel) {
                    if !matches!(content, SectionContent::Mixed(_)) {
                        *content = SectionContent::Mixed(vec![base; 4096].into_boxed_slice());
                    }
                    let SectionContent::Mixed(voxels) = content else {
                        unreachable!()
                    };
                    voxels[index] = voxel;
                    changed[i] = true;
                    edited = true;
                }
            }
        }
        if edited
            && let SectionContent::Mixed(voxels) = content
            && voxels.iter().all(|v| {
                v.same_block(&voxels[0])
                    && v.temperature_k.to_bits() == voxels[0].temperature_k.to_bits()
            })
        {
            *content = SectionContent::SingleValue(voxels[0]);
        }
        edited
    }
}

fn section_voxel(content: &SectionContent, index: usize) -> VoxelMaterial {
    match content {
        SectionContent::EmptyAir => VoxelMaterial::air(0.0),
        SectionContent::SingleValue(v) => *v,
        SectionContent::Mixed(v) => v[index],
    }
}

fn modified_tops(sections: &[CompiledSection], i: usize, vb: &VerticalBudget) -> (i32, i32) {
    let below_budget = vb.min_y.saturating_sub(1);
    let mut non_air = None;
    for section in sections.iter().rev() {
        if matches!(section.content, SectionContent::EmptyAir) {
            continue;
        }
        for y in (0..16).rev() {
            let voxel = section_voxel(&section.content, 256 * y + i);
            if voxel.kind == VoxelKind::Air {
                continue;
            }
            let y = section.y_base + y as i32;
            let top = *non_air.get_or_insert(y);
            if matches!(
                voxel.kind,
                VoxelKind::Bedrock
                    | VoxelKind::Mantle
                    | VoxelKind::OuterCoreLiquid
                    | VoxelKind::InnerCoreSolid
            ) || (voxel.kind == VoxelKind::Ice && voxel.material_id.is_some())
            {
                return (top, y);
            }
        }
    }
    (non_air.unwrap_or(below_budget), below_budget)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v3::{RadialMap, WorldProjection, two_age_specimen};
    use deeptime_model::{DepthMode, Realization};
    use std::sync::Arc;

    #[test]
    fn cave_mask_section_bits_match_every_voxel_bit() {
        let bits = 0x8000_0000_0000_0001_dead_beef_0f0f_a5a5u128;
        let mask = CaveMask { start: 100, bits };
        let carved = |y: i64| (0..128).contains(&(y - 100)) && bits >> (y - 100) & 1 == 1;
        for y0 in 60..260 {
            let expected = (0..16).fold(0u16, |acc, k| acc | (u16::from(carved(y0 + k)) << k));
            assert_eq!(mask.section_bits(y0 as i32), expected, "section at {y0}");
        }
    }

    #[test]
    fn all_uniform_benchmark_sections_have_compiled_certificates() {
        let model = Arc::new(two_age_specimen(1).unwrap());
        for (circ, vb, singles) in [
            (65_536, VerticalBudget::tall_80(), 17),
            (2_097_152, VerticalBudget::orbis_radial_191(), 127),
        ] {
            let mut r = Realization::orbis_mega(circ);
            r.vertical = vb;
            let p = WorldProjection::new(r, model.body_params.radius_m).unwrap();
            let cx = p.face_size() / 32;
            let eval = MaterialEvaluator::new(model.clone(), p).unwrap();
            let program = ChunkGeologyProgram::compile_chunk(&eval, cx, 3 * cx).unwrap();
            let cols: Vec<_> = program.columns.iter().map(|c| c.sample).collect();
            let cover = CoverSpans::new(&cols, &vb);
            let reference = eval
                .compile_chunk_sections_reference(cx, 3 * cx, None)
                .unwrap();
            let mut certified = 0;
            for section in reference.sections {
                let uniform = program.uniform_rock[section.index].is_some()
                    || cover.contains_section(section.y_base);
                assert_eq!(
                    uniform,
                    matches!(section.content, SectionContent::SingleValue(_)),
                    "section {} at {circ}",
                    section.index
                );
                certified += usize::from(uniform);
            }
            assert_eq!(certified, singles);
        }
    }

    #[test]
    fn deep_shell_section_runs_match_every_point_and_temperature_extremum() {
        let model = Arc::new(two_age_specimen(1).unwrap());
        let radius = model.body_params.radius_m;
        let mut r = Realization::orbis_mega(2_097_152);
        r.vertical.depth_mode = DepthMode::MultiShell;
        let vb = r.vertical;
        let p = WorldProjection::new(r, radius).unwrap();
        let cx = p.face_size() / 32;
        let cz = 3 * cx;
        let eval = MaterialEvaluator::new(model, p).unwrap();

        // The public multi-shell chunk entry point selects shell zero. Exercise
        // the same compiler with the full solid radial spans of shells 1 and 2.
        for (level, kind) in [
            (1, VoxelKind::OuterCoreLiquid),
            (2, VoxelKind::InnerCoreSolid),
        ] {
            let mut ranges = std::array::from_fn(|_| 0..vb.section_count() as i64);
            let mut columns = Vec::new();
            for z in 0..16 {
                for x in 0..16 {
                    let (bx, bz) = (cx * 16 + x, cz * 16 + z);
                    let point = eval.projection().block_to_sphere(bx, bz).unwrap();
                    let mut base = eval.evaluate_base_column(bx, bz).unwrap();
                    base.radial =
                        RadialMap::shell(&vb, level, base.elevation_m, &base.interior, radius)
                            .unwrap();
                    base.ocean_floor_y = vb.max_y;
                    base.surface_y = vb.max_y;
                    base.fluid = None;
                    let sample = eval.compose(bx, bz, base, None);
                    columns.push(ColumnProgram::from_base(
                        &eval,
                        sample,
                        &point,
                        &[],
                        &mut ranges,
                    ));
                }
            }
            let uniform_rock = ChunkGeologyProgram::compile_uniform_rock(&eval, &columns, ranges);
            let program = ChunkGeologyProgram {
                evaluator: &eval,
                cx,
                cz,
                columns,
                uniform_rock,
                sdf: Vec::new(),
                sdf_sections: vec![false; vb.section_count()],
                void_sections: vec![false; vb.section_count()],
            };
            let fast = program.execute(None).unwrap();
            assert_eq!(fast.sections.len(), 191);
            for section in fast.sections {
                let SectionContent::SingleValue(rep) = section.content else {
                    panic!(
                        "deep shell {level} section {} must be uniform",
                        section.index
                    );
                };
                assert_eq!(rep.kind, kind);
                let center = eval.voxel_in_column(&program.columns[0].sample, section.y_base + 8);
                assert_eq!(rep.temperature_k.to_bits(), center.temperature_k.to_bits());
                let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
                for y in section.y_base..=section.y_base + 15 {
                    for col in &program.columns {
                        let v = eval.voxel_in_column(&col.sample, y);
                        assert!(rep.same_block(&v));
                        lo = lo.min(v.temperature_k);
                        hi = hi.max(v.temperature_k);
                    }
                }
                assert_eq!(section.temperature_range_k, Some((lo, hi)));
            }
        }
    }
}
