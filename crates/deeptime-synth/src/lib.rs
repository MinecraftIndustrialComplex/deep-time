// SPDX-License-Identifier: MPL-2.0
//! On-demand 3D spherical geology evaluator and local geomorphology patch synthesizer.
//!
//! Replaces V1's 134M-cell upfront raster bake with fast, deterministic, process-conditioned local
//! synthesis:
//! - Grand tall-world relief mapping (`y = -256..1023`, sea level `128`, peaks soaring 600-900+ blocks).
//! - Alpine glacial horns, knife-edge aretes, and U-shaped glacial valleys where macro glacial
//!   erosion is high.
//! - Sedimentary terraced caprock cliffs, mesas, and cuestas controlled by `deeptime-noddy` dips
//!   and rock-class erodibility contrasts.
//! - Navigable incised rivers, meanders, canyons, and coastal deltas where macro discharge is high.
//! - 3D underground karst / lava-tube / structural fracture caves and Noddy folded bedrock strata
//!   evaluated down to the core.
//! - Live `PlanetDynamics` overlay queries (seasonal snowpack, arctic sea ice, fallout/ash plumes).

pub mod v3;

use deeptime_core::rng::fbm3;
use deeptime_core::{KoppenClass, PlanetWorld, normalize3};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

#[inline]
fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Band-limited spherical fBM in `[-1, 1]` at fixed planetary frequencies `base_freq * lac^k`
/// (cycles per radian on S^2). Octaves whose wavelength is smaller than `~4 * sample_spacing_rad`
/// smoothly roll off to zero so terrain NEVER aliases into white-noise spikes at any LOD or scale!
fn bandlimited_fbm3(
    dir: [f64; 3],
    seed: u64,
    base_freq: f64,
    octaves: usize,
    lacunarity: f64,
    gain: f64,
    sample_spacing_rad: f64,
) -> f64 {
    let mut sum = 0.0;
    let mut amp = 1.0;
    let mut norm = 0.0;
    let mut freq = base_freq;
    let sp = sample_spacing_rad.max(1e-7);
    for oct in 0..octaves {
        // Spatial wavelength on unit sphere is ~1/freq radians; require >= 4..10 samples per wave.
        let cells_per_wave = (1.0 / freq) / sp;
        let band_w = smoothstep(3.8, 9.5, cells_per_wave);
        if band_w <= 1e-4 {
            break;
        }
        let n = fbm3(
            [dir[0] * freq, dir[1] * freq, dir[2] * freq],
            seed.wrapping_add((oct as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
            1,
            2.0,
            0.5,
        );
        sum += n * amp * band_w;
        norm += amp;
        amp *= gain;
        freq *= lacunarity;
    }
    if norm > 0.0 { sum / norm } else { 0.0 }
}

/// Band-limited ridged multifractal in `[0, 1]` for dramatic, smooth alpine ridges & crests.
fn bandlimited_ridged3(
    dir: [f64; 3],
    seed: u64,
    base_freq: f64,
    octaves: usize,
    lacunarity: f64,
    gain: f64,
    sample_spacing_rad: f64,
) -> f64 {
    let mut sum = 0.0;
    let mut amp = 1.0;
    let mut norm = 0.0;
    let mut freq = base_freq;
    let mut weight = 1.0;
    let sp = sample_spacing_rad.max(1e-7);
    for oct in 0..octaves {
        let cells_per_wave = (1.0 / freq) / sp;
        let band_w = smoothstep(4.2, 10.5, cells_per_wave);
        if band_w <= 1e-4 {
            break;
        }
        let n = fbm3(
            [dir[0] * freq, dir[1] * freq, dir[2] * freq],
            seed.wrapping_add((oct as u64).wrapping_mul(0xD1B5_4A32_D192_ED03)),
            1,
            2.0,
            0.5,
        );
        let r = 1.0 - n.abs();
        let signal = r * r * weight;
        weight = (signal * 1.65).clamp(0.15, 1.0);
        sum += signal * amp * band_w;
        norm += amp;
        amp *= gain;
        freq *= lacunarity;
    }
    if norm > 0.0 {
        (sum / norm).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct HeightMapping {
    pub min_y: i32,
    pub max_y: i32,
    pub sea_level_y: i32,
    /// Meters of real-world planetary elevation per vertical unit/block above sea level.
    /// Default ~10.5 m/block -> an 8,400 m Himalayan peak reaches `128 + 800 = y=928`!
    pub land_m_per_unit: f32,
    /// Meters of ocean bathymetry per vertical unit below sea level.
    /// Default ~30 m/block -> a -9,000 m trench reaches `128 - 300 = y=-172` (leaving crust down to -256).
    pub ocean_m_per_unit: f32,
}

impl HeightMapping {
    /// Pass 1 tall Minecraft world (`y = -256..1023`, 1,280 blocks / 80 sections, sea level 128).
    pub fn minecraft_tall() -> Self {
        Self {
            min_y: -256,
            max_y: 1023,
            sea_level_y: 128,
            land_m_per_unit: 10.5,
            ocean_m_per_unit: 30.0,
        }
    }

    #[inline]
    pub fn elev_m_to_y(&self, elev_m: f32) -> f32 {
        let y = if elev_m >= 0.0 {
            self.sea_level_y as f32 + elev_m / self.land_m_per_unit
        } else {
            self.sea_level_y as f32 + elev_m / self.ocean_m_per_unit
        };
        y.clamp((self.min_y + 8) as f32, (self.max_y - 8) as f32)
    }
}

/// Complete synthesized column descriptors at one surface location `(unit_dir)`.
#[derive(Clone, Copy, Debug)]
pub struct ColumnSample {
    /// Final synthesized terrain elevation in SI meters (relative to sea level).
    pub elevation_m: f32,
    /// Mapped integer surface Y for the configured `HeightMapping`.
    pub surface_y: i32,
    /// Mapped ocean floor Y (equals `surface_y` on land; underwater bed Y in ocean).
    pub ocean_floor_y: i32,
    /// Dominant surface bedrock class index into `PlanetWorld::catalog`.
    pub surface_rock_id: u16,
    /// Koppen climate code (`KoppenClass as u8`).
    pub koppen: u8,
    /// Live surface temperature in Kelvin (includes seasonal + nuclear winter + Dyson forcing).
    pub live_temp_k: f32,
    /// Live seasonal snowpack thickness in meters.
    pub snow_depth_m: f32,
    /// Live sea-ice thickness in meters (if underwater & frozen).
    pub sea_ice_m: f32,
    /// Live surface fallout/tracer deposition (sum across active tracers, kg/m^2).
    pub fallout_dep: f32,
    /// River channel carved depth in meters (`>0` indicates active navigable river bed).
    pub river_depth_m: f32,
    /// Karst / cave propensity (`0..1`, high in limestone/carbonate & volcanic tubes).
    pub cave_factor: f32,
    /// Coupled fantasy field intensity at this location (`0..1+`).
    pub fantasy_intensity: f32,
}

/// Complete 3D voxel/point geology sample at any `(unit_dir, radius_m)` down to the planetary core!
#[derive(Clone, Copy, Debug)]
pub struct Point3DSample {
    /// `0` = air/space, `1` = liquid water/ocean, `2` = snow/ice, `3` = bedrock/sediment,
    /// `4` = mantle, `5` = core.
    pub material_kind: u8,
    pub rock_id: u16,
    pub is_cave: bool,
    pub ore_grade: f32,
    pub temperature_k: f32,
}

/// Synthesizer wrapping an immutable `PlanetWorld` with zero allocations on hot queries.
pub struct PlanetSynthesizer<'a> {
    world: &'a PlanetWorld,
    mapping: HeightMapping,
    seed: u64,
    limestone_id: u16,
    basalt_id: u16,
}

impl<'a> PlanetSynthesizer<'a> {
    pub fn new(world: &'a PlanetWorld, mapping: HeightMapping) -> Self {
        Self {
            world,
            mapping,
            seed: world.spec.seed,
            limestone_id: world.catalog.index_of("limestone"),
            basalt_id: world.catalog.index_of("basalt"),
        }
    }

    pub fn world(&self) -> &'a PlanetWorld {
        self.world
    }

    pub fn mapping(&self) -> HeightMapping {
        self.mapping
    }

    /// Maps cylindrical/equirectangular world coordinates `(x_blocks, z_blocks)` with wrap
    /// circumference `circumference_blocks` (Pass 1 Toroidal World) onto the unit sphere.
    #[inline]
    pub fn cylindrical_to_dir(x: f64, z: f64, circumference_blocks: f64) -> [f64; 3] {
        let w = circumference_blocks.max(1024.0);
        let lon = (x.rem_euclid(w) / w) * 2.0 * PI - PI;
        let lat = (-(z / (w * 0.5)) * (0.5 * PI)).clamp(-0.498 * PI, 0.498 * PI);
        let cl = lat.cos();
        [cl * lon.cos(), lat.sin(), cl * lon.sin()]
    }

    /// Evaluates full process-conditioned geomorphology at any unit sphere direction `dir` and
    /// fine local tangent metric coordinates `(detail_x_m, detail_z_m)` (e.g. meters along surface).
    pub fn sample_column(&self, dir: [f64; 3], detail_scale_m: f64) -> ColumnSample {
        let dir = normalize3(dir);
        let mesh = &self.world.mesh;
        let cell = mesh.locate(dir);

        // Smooth macro baselines interpolated across cubed-sphere faces (zero cube-edge seams!)
        let macro_elev = mesh.sample_f32(&self.world.surface.elevation_m, dir);
        let glacial = mesh.sample_f32(&self.world.surface.glacial_erosion_m, dir);
        let discharge = mesh.sample_f32(&self.world.surface.discharge_m3_s, dir);
        let h_felsic = mesh.sample_f32(&self.world.lithosphere.h_felsic_m, dir);
        let h_sed = mesh.sample_f32(&self.world.lithosphere.h_sed_m, dir);
        let crater = mesh.sample_f32(&self.world.surface.crater_density, dir);

        let fant = if let Some(f0) = self.world.lithosphere.fantasy_fields.first() {
            mesh.sample_f32(f0, dir)
        } else {
            0.0
        };

        let struct_cell = &self.world.structure.cells[cell];
        let surface_rock_id = self.world.surface.surface_rock_id[cell];
        let rock_def = self.world.catalog.get(surface_rock_id);

        // Band-limited spherical synthesis: `detail_scale_m` is the physical sample spacing in
        // meters (so every noise octave with wavelength < ~4 samples rolls off smoothly -> ZERO
        // Nyquist spike aliasing at any LOD from 1-block chunks to 4096-block Distant Horizons!).
        let sample_spacing_rad =
            (detail_scale_m.max(10.0) / self.world.spec.radius_m).clamp(1e-6, 0.05);

        let mut elev_m = macro_elev;

        if macro_elev > -120.0 {
            // 1. Sweeping Alpine Glacial Ridges, Horns & Cirques (smoothly band-limited)
            let alpine_w = (((macro_elev - 900.0) / 2600.0).clamp(0.0, 1.0)
                + (glacial / 220.0).clamp(0.0, 0.7))
            .clamp(0.0, 1.2);
            if alpine_w > 0.02 {
                let ridge = bandlimited_ridged3(
                    dir,
                    self.seed.wrapping_add(0xA1F1),
                    38.0,
                    5,
                    2.08,
                    0.50,
                    sample_spacing_rad,
                ) as f32;
                let spur = bandlimited_ridged3(
                    dir,
                    self.seed.wrapping_add(0xA1F2),
                    115.0,
                    4,
                    2.10,
                    0.46,
                    sample_spacing_rad,
                ) as f32;
                // Dramatic alpine prominence (+350..+1,250 m on high ranges) without spiky noise!
                let alpine_relief = ((ridge - 0.35) * 1150.0 + (spur - 0.4) * 320.0) * alpine_w;
                elev_m += alpine_relief;
            }

            // 2. Sedimentary Caprock Terraced Cliffs, Mesas & Cuestas
            let sed_w = ((h_sed / 1600.0).clamp(0.0, 1.0)
                * (1.0 - (struct_cell.dip_deg / 65.0).clamp(0.0, 0.85)))
            .clamp(0.0, 1.0);
            if sed_w > 0.1 && macro_elev > 50.0 {
                let n_mesa = bandlimited_fbm3(
                    dir,
                    self.seed.wrapping_add(0xAE5A),
                    42.0,
                    4,
                    2.0,
                    0.48,
                    sample_spacing_rad,
                ) as f32;
                let step_h = 180.0;
                let raw_step = (elev_m + n_mesa * 220.0) / step_h;
                let frac = raw_step.fract().abs();
                let terrace = raw_step.floor() + frac.powf(2.6);
                let terraced_elev = terrace * step_h;
                let blend = (sed_w * 0.48 * (1.5 - rock_def.erodibility * 0.3).clamp(0.2, 1.0))
                    .clamp(0.0, 0.55);
                elev_m = elev_m * (1.0 - blend) + terraced_elev * blend;
            }

            // 3. Organic rolling hills, foothills & coastal bluffs (gentle slope -> lush grass & forests!)
            let hill_n = bandlimited_fbm3(
                dir,
                self.seed.wrapping_add(0x4111),
                46.0,
                5,
                2.05,
                0.48,
                sample_spacing_rad,
            ) as f32;
            let coastal_taper = ((macro_elev + 80.0) / 260.0).clamp(0.15, 1.0);
            let relief_amp = (125.0 + 0.09 * macro_elev.max(0.0)).min(420.0) * coastal_taper;
            elev_m += hill_n * relief_amp * (1.0 - 0.4 * alpine_w.min(1.0));

            // 4. Coupled Fantasy Buoyant Spires (e.g. Aether Levitation Veins)
            if fant > 0.2 {
                let f_spire = bandlimited_ridged3(
                    dir,
                    self.seed.wrapping_add(0xFA47),
                    44.0,
                    4,
                    2.05,
                    0.48,
                    sample_spacing_rad,
                ) as f32;
                elev_m += fant * (550.0 + 950.0 * f_spire);
            }

            // 5. Impact crater micro-rims on cratered planets
            if crater > 0.15 {
                let c_noise = bandlimited_ridged3(
                    dir,
                    self.seed.wrapping_add(0xC8A7),
                    75.0,
                    3,
                    2.05,
                    0.48,
                    sample_spacing_rad,
                ) as f32;
                elev_m += (c_noise - 0.45) * 280.0 * crater.min(1.5);
            }
        } else {
            // Smooth submarine shelves, abyssal hills & mid-ocean seamounts
            let sea_n = bandlimited_fbm3(
                dir,
                self.seed.wrapping_add(0x0CEA),
                42.0,
                4,
                2.0,
                0.48,
                sample_spacing_rad,
            ) as f32;
            elev_m += sea_n * 220.0;
        }

        // 6. Navigable Sinuous River Channels & Incised Canyons (band-limited so channels are smooth!)
        let mut river_depth_m = 0.0f32;
        if macro_elev > 8.0 && discharge > 500.0 && self.world.climate.phase.has_liquid_water() {
            let warp = bandlimited_fbm3(
                dir,
                self.seed.wrapping_add(0x81CE),
                32.0,
                3,
                2.0,
                0.5,
                sample_spacing_rad,
            );
            let warped = normalize3([dir[0] + warp * 0.012, dir[1], dir[2] - warp * 0.012]);
            let meander = bandlimited_fbm3(
                warped,
                self.seed.wrapping_add(0x81CF),
                48.0,
                2,
                2.0,
                0.5,
                sample_spacing_rad,
            )
            .abs() as f32;
            let width_thresh = (0.055 + 0.025 * (discharge.ln() - 6.0).clamp(0.0, 4.5)).min(0.16);
            if meander < width_thresh {
                let t = 1.0 - (meander / width_thresh);
                let s = t * t * (3.0 - 2.0 * t); // smooth U/V canyon cross-section
                let canyon_boost = if macro_elev > 450.0 { 2.0 } else { 1.0 };
                river_depth_m = s * (32.0 + 22.0 * (discharge / 5000.0).min(2.5)) * canyon_boost;
                elev_m -= river_depth_m;
            }
        }

        // 7. Live PlanetDynamics overlays (seasonal temperature, snowpack, arctic sea ice, fallout!)
        let dyn_s = &self.world.dynamics;
        let live_temp_k = dyn_s.mesh.sample_f32(&dyn_s.temp_k, dir);
        let snow_depth_m = dyn_s.mesh.sample_f32(&dyn_s.snow_depth_m, dir);
        let sea_ice_m = dyn_s.mesh.sample_f32(&dyn_s.sea_ice_m, dir);
        let mut fallout_dep = 0.0f32;
        for tr in &dyn_s.tracers {
            fallout_dep += dyn_s.mesh.sample_f32(&tr.deposited, dir);
        }

        // Cave propensity: limestone karst + volcanic lava tubes + fractured orogens
        let karst_boost = if surface_rock_id == self.limestone_id {
            0.55
        } else if surface_rock_id == self.basalt_id {
            0.35
        } else {
            0.18
        };
        let cave_factor = (karst_boost + (h_felsic / 90_000.0).clamp(0.0, 0.35)).clamp(0.1, 0.95);

        let raw_y = self.mapping.elev_m_to_y(elev_m).round() as i32;
        let (surface_y, ocean_floor_y) =
            if raw_y < self.mapping.sea_level_y && self.world.climate.phase.has_liquid_water() {
                (self.mapping.sea_level_y, raw_y)
            } else {
                (raw_y, raw_y)
            };

        ColumnSample {
            elevation_m: elev_m,
            surface_y,
            ocean_floor_y,
            surface_rock_id,
            koppen: self.world.climate.koppen[cell],
            live_temp_k,
            snow_depth_m,
            sea_ice_m,
            fallout_dep,
            river_depth_m,
            cave_factor,
            fantasy_intensity: fant,
        }
    }

    /// Evaluates full 3D geology at any spherical point `(dir, radius_m)` all the way down to the
    /// planetary core (usable by inflated-cube spherical worlds, Unity/Unreal/Godot, or chunk builders).
    pub fn sample_point_3d(&self, dir: [f64; 3], radius_m: f64) -> Point3DSample {
        let dir = normalize3(dir);
        let r_planet = self.world.spec.radius_m;
        let r_core = r_planet * self.world.spec.core_radius_frac;
        let col = self.sample_column(dir, 1500.0);
        let r_surface = r_planet + col.elevation_m as f64;
        let r_sea = r_planet;

        if radius_m <= r_core {
            return Point3DSample {
                material_kind: 5, // core
                rock_id: 0,
                is_cave: false,
                ore_grade: 0.0,
                temperature_k: self.world.mantle.t_cmb_k as f32,
            };
        }
        let cell = self.world.mesh.locate(dir);
        let crust_thick = self.world.lithosphere.total_crust_m(cell) as f64;
        let r_moho = r_surface - crust_thick;
        if radius_m < r_moho {
            return Point3DSample {
                material_kind: 4, // mantle
                rock_id: self.basalt_id,
                is_cave: false,
                ore_grade: 0.0,
                temperature_k: self.world.mantle.t_mantle_k as f32,
            };
        }

        if radius_m > r_surface {
            if radius_m <= r_sea && self.world.climate.phase.has_liquid_water() {
                if col.sea_ice_m > 0.1 && (r_sea - radius_m) <= col.sea_ice_m as f64 {
                    return Point3DSample {
                        material_kind: 2, // sea ice
                        rock_id: 0,
                        is_cave: false,
                        ore_grade: 0.0,
                        temperature_k: col.live_temp_k,
                    };
                }
                return Point3DSample {
                    material_kind: 1, // ocean water
                    rock_id: 0,
                    is_cave: false,
                    ore_grade: 0.0,
                    temperature_k: col.live_temp_k.max(271.5),
                };
            }
            if col.snow_depth_m > 0.05 && (radius_m - r_surface) <= col.snow_depth_m as f64 {
                return Point3DSample {
                    material_kind: 2, // seasonal snow
                    rock_id: 0,
                    is_cave: false,
                    ore_grade: 0.0,
                    temperature_k: col.live_temp_k,
                };
            }
            return Point3DSample {
                material_kind: 0, // air / space
                rock_id: 0,
                is_cave: false,
                ore_grade: 0.0,
                temperature_k: col.live_temp_k,
            };
        }

        // Inside bedrock crust: query salvaged `deeptime-noddy` 3D kinematic history!
        let depth_m = r_surface - radius_m;
        let east = self.world.mesh.east[cell];
        let north = self.world.mesh.north[cell];
        let center = self.world.mesh.pos[cell];
        let dvec = [dir[0] - center[0], dir[1] - center[1], dir[2] - center[2]];
        let local_e = (dvec[0] * east[0] + dvec[1] * east[1] + dvec[2] * east[2]) * r_planet;
        let local_n = (dvec[0] * north[0] + dvec[1] * north[1] + dvec[2] * north[2]) * r_planet;
        let rock_id = self.world.structure.cells[cell].rock_at(local_e, local_n, -depth_m);

        // 3D spaghetti/karst caves in upper 1,200 m of crust
        let is_cave = if depth_m > 12.0 && depth_m < 1200.0 {
            let cs = 1.0 / 95.0;
            let p3 = [local_e * cs, -depth_m * cs * 1.4, local_n * cs];
            let n1 = fbm3(p3, self.seed.wrapping_add(0x000C_A7E1), 2, 2.0, 0.5).abs();
            let n2 = fbm3(p3, self.seed.wrapping_add(0x000C_A7E2), 2, 2.0, 0.5).abs();
            (n1 * n1 + n2 * n2) < (0.012 * col.cave_factor as f64)
        } else {
            false
        };

        // Geothermal gradient (~25 K/km)
        let temp_k = col.live_temp_k + (depth_m * 0.025) as f32;

        Point3DSample {
            material_kind: if is_cave { 0 } else { 3 },
            rock_id,
            is_cave,
            ore_grade: if col.fantasy_intensity > 0.3 {
                col.fantasy_intensity
            } else {
                0.0
            },
            temperature_k: temp_k,
        }
    }

    /// Synthesizes a local `width x height` geomorphology patch (e.g. `512 x 512` region cache)
    /// centered at `(origin_x, origin_z)` in block coordinates on the cylindrical wrap projection.
    pub fn synthesize_patch(
        &self,
        origin_x: i32,
        origin_z: i32,
        width: usize,
        height: usize,
        circumference_blocks: f64,
    ) -> Patch2D {
        let mut columns = Vec::with_capacity(width * height);
        let detail_m =
            (self.world.spec.radius_m * 2.0 * PI) / circumference_blocks.max(1024.0) * 16.0;
        for dz in 0..height {
            for dx in 0..width {
                let dir = Self::cylindrical_to_dir(
                    (origin_x + dx as i32) as f64,
                    (origin_z + dz as i32) as f64,
                    circumference_blocks,
                );
                columns.push(self.sample_column(dir, detail_m));
            }
        }
        Patch2D {
            origin_x,
            origin_z,
            width,
            height,
            columns,
        }
    }

    /// Maps Koppen code to a clean biome key string (engine-agnostic!).
    pub fn koppen_name(code: u8) -> &'static str {
        match code {
            0 => "ocean",
            1 => "tropical_rainforest",
            2 => "tropical_savanna",
            3 => "arid_desert",
            4 => "semi_arid_steppe",
            5 => "temperate_oceanic",
            6 => "mediterranean",
            7 => "continental_forest",
            8 => "subarctic_taiga",
            9 => "tundra",
            10 => "ice_cap",
            _ => "barren_exotic",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Patch2D {
    pub origin_x: i32,
    pub origin_z: i32,
    pub width: usize,
    pub height: usize,
    pub columns: Vec<ColumnSample>,
}

impl Patch2D {
    #[inline]
    pub fn get(&self, dx: usize, dz: usize) -> &ColumnSample {
        &self.columns[dz * self.width + dx]
    }
}

pub fn koppen_is_ocean(code: u8) -> bool {
    code == KoppenClass::Ocean as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use deeptime_core::{PlanetSpec, SerialExecutor, SimSession};

    #[test]
    fn synth_tall_peaks_and_3d_core_queries() {
        let mut spec = PlanetSpec::earthlike(77);
        spec.face_res = 12;
        spec.duration_myr = 40.0;
        spec.dt_myr = 4.0;
        let world = SimSession::new(spec).run_to_completion(&SerialExecutor);
        let synth = PlanetSynthesizer::new(&world, HeightMapping::minecraft_tall());

        let patch = synth.synthesize_patch(0, 0, 16, 16, 32_768.0);
        assert_eq!(patch.columns.len(), 256);

        let dir = normalize3([1.0, 0.2, 0.3]);
        let space = synth.sample_point_3d(dir, world.spec.radius_m + 50_000.0);
        assert_eq!(space.material_kind, 0);
        let core = synth.sample_point_3d(dir, world.spec.radius_m * 0.25);
        assert_eq!(core.material_kind, 5);
        let mantle = synth.sample_point_3d(dir, world.spec.radius_m * 0.80);
        assert_eq!(mantle.material_kind, 4);
    }
}
