// SPDX-License-Identifier: MPL-2.0
//! Interval-first chunk compilation over an immutable evaluator pin.

use super::evaluator::{
    BaseColumnSample, CAVE_MAX_DEPTH_BLOCKS, CAVE_MIN_DEPTH_BLOCKS, ColumnSample, CompiledChunk,
    CompiledSection, CrustHost, MaterialEvaluator, SectionContent, VoxelKind, VoxelMaterial,
};
use super::mesoscale::{MesoscaleInputs, MesoscaleRefinement};
use super::projection::{ProjectedPoint, guarded_interfaces};
use super::sdf::{SdfModifier, SdfModifiers};
use deeptime_live::LiveOverlaySnapshot;
use deeptime_model::{DeepTimeError, DeepTimeResult, ProjectionKind, VerticalBudget};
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

struct ColumnProgram {
    base: BaseColumnSample,
    geotherm: Geotherm,
    crust_start: i64,
    host_runs: Vec<HostRun>,
    canonical_xz: [f64; 2],
    modifiers: Vec<usize>,
}

impl ColumnProgram {
    fn depth(base: &BaseColumnSample, y: i64) -> f64 {
        base.radial.depth_below_surface_m(y as f64 + 0.5).max(0.0)
    }

    fn from_base(
        eval: &MaterialEvaluator,
        base: BaseColumnSample,
        point: &ProjectedPoint,
        modifiers: &[(SdfModifier, Option<VoxelKind>)],
        interior_sections: &mut [Range<i64>; 4],
    ) -> Self {
        let vb = eval.projection().vertical();
        let min_y = i64::from(vb.min_y);
        let rock_end = i64::from(base.ocean_floor_y) + 1;
        let r = eval.model().body_params.radius_m;
        let (moho, lab, cmb, icb) = guarded_interfaces(&base.interior);
        let mut start = min_y;
        for (depth, section_range) in [icb, cmb, lab, moho].into_iter().zip(interior_sections) {
            let end = first_true(start, rock_end, |y| Self::depth(&base, y).min(r) < depth);
            section_range.start = section_range.start.max((start - min_y + 15) / 16);
            section_range.end = section_range.end.min((end - min_y) / 16);
            start = end;
        }

        let mut host_runs = Vec::new();
        if start < rock_end {
            let mut cuts = Vec::new();
            let mut cut = |p: &dyn Fn(f64) -> bool| {
                let y = first_true(start, rock_end, |y| p(Self::depth(&base, y)));
                if y > start && y < rock_end {
                    cuts.push(y);
                }
            };
            if let Some(contact) = base.contact {
                cut(&|d| d < contact.top_depth_m);
            }
            if let Some(ore) = base.ore {
                cut(&|d| d <= ore.bottom_depth_m);
                cut(&|d| d < ore.top_depth_m);
            }
            let stack = &eval.model().strata[base.cell as usize];
            let mut boundary = 0.0;
            for unit in stack.units[..stack.truncation_index].iter().rev() {
                let thickness = f64::from(unit.remaining_thickness_m);
                if thickness <= 0.0 {
                    continue;
                }
                boundary += thickness;
                cut(&|d| d - base.dip_offset_m < boundary);
            }
            cuts.sort_unstable();
            cuts.dedup();
            let mut y = start;
            for end in cuts.into_iter().chain([rock_end]) {
                host_runs.push(HostRun {
                    end,
                    host: eval.crust_host(&base, Self::depth(&base, y)),
                });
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
            base,
            crust_start: start,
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
    interior_sections: [Range<i64>; 4],
    sdf: Vec<(SdfModifier, Option<VoxelKind>)>,
    sdf_sections: Vec<bool>,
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
        let chunk_origin = |c: i64| {
            c.checked_mul(16).ok_or_else(|| {
                DeepTimeError::invalid_config("chunk origin exceeds the block coordinate range")
            })
        };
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
        let index = evaluator.feature_bvh()?;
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
        for p in points {
            let offset = match options.mesoscale {
                Some((refinement, sample)) => {
                    refinement.elevation_offset_m(p.dir_unit, sample(p.dir_unit)?)?
                }
                None => 0.0,
            };
            let base = evaluator.base_column_with_candidates(&p, Some(&candidates), offset)?;
            let column =
                ColumnProgram::from_base(evaluator, base, &p, &sdf, &mut interior_sections);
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

        Ok(Self {
            evaluator,
            cx,
            cz,
            columns,
            interior_sections,
            sdf,
            sdf_sections,
        })
    }

    pub fn execute(&self, overlay: Option<&LiveOverlaySnapshot>) -> DeepTimeResult<CompiledChunk> {
        let view = self.evaluator.view_with_overlay(overlay)?;
        let vb = self.evaluator.projection().vertical();
        let cols: [_; 256] = std::array::from_fn(|i| {
            self.evaluator.compose(
                self.cx * 16 + (i % 16) as i64,
                self.cz * 16 + (i / 16) as i64,
                self.columns[i].base,
                overlay,
            )
        });
        let mut surface_y = cols.map(|c| c.surface_y);
        let mut ocean_floor_y = cols.map(|c| c.base.ocean_floor_y);
        let max_top = *surface_y.iter().max().expect("nonempty chunk lattice");
        let max_floor = *ocean_floor_y.iter().max().expect("nonempty chunk lattice");
        let mut sections = Vec::with_capacity(vb.section_count());
        let mut changed = [false; 256];
        for (index, &sdf_mixed) in self.sdf_sections.iter().enumerate() {
            let y_base = vb.min_y + 16 * index as i32;
            let y_top = y_base + 15;
            let (mut content, mut temperature_range_k) = if y_base > max_top {
                (SectionContent::EmptyAir, None)
            } else if y_top < max_top
                && self
                    .interior_sections
                    .iter()
                    .any(|r| r.contains(&(index as i64)))
            {
                let range = self.interior_temperatures(y_base, y_top);
                let rep = self.evaluator.voxel_in_column(&cols[0], y_base + 8);
                (SectionContent::SingleValue(rep), Some(range))
            } else if let Some((rep, range)) = self.uniform_shallow(&cols, y_base, y_top, max_floor)
            {
                (SectionContent::SingleValue(rep), Some(range))
            } else {
                self.mixed_section(&cols, y_base)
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
        Ok(CompiledChunk {
            cx: self.cx,
            cz: self.cz,
            view,
            min_y: vb.min_y,
            sections,
            surface_y,
            ocean_floor_y,
        })
    }

    fn interior_temperatures(&self, y0: i32, y1: i32) -> (f32, f32) {
        let radius = self.evaluator.model().body_params.radius_m;
        self.columns
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), col| {
                let temp = |y| {
                    col.geotherm
                        .interior_k(ColumnProgram::depth(&col.base, i64::from(y)), radius)
                };
                let (top, bottom) = (temp(y1), temp(y0));
                (lo.min(top.min(bottom)), hi.max(top.max(bottom)))
            })
    }

    fn uniform_shallow(
        &self,
        cols: &[ColumnSample],
        y0: i32,
        y1: i32,
        max_floor: i32,
    ) -> Option<(VoxelMaterial, (f32, f32))> {
        let rep = self.evaluator.voxel_in_column(&cols[0], y0 + 8);
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for (column, col) in self.columns.iter().zip(cols) {
            if y0 <= max_floor {
                let run = column.host_run(y0)?;
                if run.end <= i64::from(y1) {
                    return None;
                }
                let base = &col.base;
                let below = |y| base.radial.surface_y - (f64::from(y) + 0.5);
                if base.fluid.is_none()
                    && below(y0) >= CAVE_MIN_DEPTH_BLOCKS
                    && below(y1) <= CAVE_MAX_DEPTH_BLOCKS
                {
                    return None;
                }
                let geotherm = base.interior.mantle_temp_k - base.interior.surface_temp_k;
                let ext = base.extension_heat_flux_w_m2;
                // Like-signed thermal terms are monotone inside the crust. Use exact
                // mixed evaluation if competing gradients can cancel near a rounded extremum.
                if !ext.is_finite() || (ext != 0.0 && (ext > 0.0) != (geotherm > 0.0)) {
                    return None;
                }
            }
            if (y0..=y1).contains(&col.surface_y)
                && col.overlay.is_some_and(|o| o.fallout_kg_m2.to_bits() != 0)
            {
                return None;
            }
            // Above every solid floor, each fluid/ice/snow/air interval is contiguous.
            // Equal endpoint identities therefore certify the entire interval.
            let a = self.evaluator.voxel_in_column(col, y0);
            let b = self.evaluator.voxel_in_column(col, y1);
            if !a.same_block(&rep) || !b.same_block(&rep) {
                return None;
            }
            lo = lo.min(a.temperature_k).min(b.temperature_k);
            hi = hi.max(a.temperature_k).max(b.temperature_k);
        }
        Some((rep, (lo, hi)))
    }

    fn mixed_section(
        &self,
        cols: &[ColumnSample],
        y0: i32,
    ) -> (SectionContent, Option<(f32, f32)>) {
        let mut voxels = Vec::with_capacity(4096);
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        let mut runs: [_; 256] = std::array::from_fn(|i| self.columns[i].host_run(y0));
        for y in y0..=y0 + 15 {
            for ((column, col), run) in self.columns.iter().zip(cols).zip(&mut runs) {
                let yy = i64::from(y);
                if yy == column.crust_start || run.is_some_and(|r| r.end == yy) {
                    *run = column.host_run(y);
                }
                let voxel = self.evaluator.voxel_with_host(col, y, run.map(|r| r.host));
                lo = lo.min(voxel.temperature_k);
                hi = hi.max(voxel.temperature_k);
                voxels.push(voxel);
            }
        }
        (pack_section(voxels.into_boxed_slice()), Some((lo, hi)))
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

fn pack_section(voxels: Box<[VoxelMaterial]>) -> SectionContent {
    if voxels.iter().all(|v| v.same_block(&voxels[0])) {
        SectionContent::SingleValue(voxels[8 * 256])
    } else {
        SectionContent::Mixed(voxels)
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
