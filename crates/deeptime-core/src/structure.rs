// SPDX-License-Identifier: MPL-2.0
//! Bridges macro planetary tectonic deformation history into salvaged `deeptime-noddy` 3D
//! inverse-kinematic structural geology models per cell.

use crate::lithosphere::LithosphereState;
use crate::mesh::CubedSphere;
use crate::planet::LithologyCatalog;
use crate::surface::SurfaceState;
use deeptime_noddy::{Dyke, DykeKind, Event, Fold, History, Profile, Rock, Stratigraphy};

#[derive(Clone, Debug)]
pub struct CellStructure {
    pub history: History,
    /// Ordered rock class IDs corresponding to `history.base()` stratigraphy layers (bottom-to-top).
    pub layer_rocks: Vec<u16>,
    /// Optional igneous dyke/pluton rock ID if an intrusive event was recorded.
    pub igneous_rock: u16,
    /// Effective bedding dip angle in degrees (used by `deeptime-synth` for mesas vs hogbacks).
    pub dip_deg: f32,
}

impl CellStructure {
    /// Evaluates the 3D bedrock class at local metric coordinates `(east_m, north_m, z_m)`
    /// (`z_m <= 0` below the surface) via Noddy inverse kinematics.
    #[inline]
    pub fn rock_at(&self, east_m: f64, north_m: f64, z_m: f64) -> u16 {
        match self.history.rock_at([east_m, north_m, z_m]) {
            Rock::Igneous { .. } => self.igneous_rock,
            Rock::Layer { layer, .. } => {
                if self.layer_rocks.is_empty() {
                    0
                } else {
                    self.layer_rocks[layer.min(self.layer_rocks.len() - 1)]
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct StructureField {
    pub cells: Vec<CellStructure>,
}

impl StructureField {
    pub fn from_planet(
        mesh: &CubedSphere,
        lith: &LithosphereState,
        surface: &SurfaceState,
        catalog: &LithologyCatalog,
        seed: u64,
    ) -> Self {
        let n = mesh.cell_count;
        let granite_id = catalog.index_of("granite");
        let basalt_id = catalog.index_of("basalt");
        let gabbro_id = catalog.index_of("gabbro");

        let mut cells = Vec::with_capacity(n);
        for i in 0..n {
            let col = &surface.strata[i];
            let mut boundaries = Vec::new();
            let mut layer_rocks = Vec::new();

            // Build bottom-to-top Noddy layer boundaries in meters relative to surface (z=0)
            let total_h: f64 = col.layers.iter().map(|l| l.thickness_m as f64).sum();
            let mut z_cursor = -total_h.max(1000.0);
            for (li, layer) in col.layers.iter().enumerate() {
                if li > 0 {
                    boundaries.push(z_cursor);
                }
                layer_rocks.push(layer.rock_id);
                z_cursor += layer.thickness_m as f64;
            }
            if layer_rocks.is_empty() {
                layer_rocks.push(surface.surface_rock_id[i]);
            }

            let strat = Stratigraphy::new(&boundaries);
            let mut history = History::new(strat);

            // Derive folding amplitude & strike from accumulated tectonic strain & convergence
            let strain = lith.strain_rate_per_myr[i] as f64;
            let hf = lith.h_felsic_m[i] as f64;
            let strike_deg = (((i as u64).wrapping_mul(2654435761) ^ seed) % 360) as f64;
            let mut dip_deg = 2.0f32;

            if strain > 0.004 || hf > 42_000.0 {
                let amp = (60.0 + strain * 18_000.0 + ((hf - 38_000.0).max(0.0) * 0.015))
                    .clamp(50.0, 950.0);
                let wavelength = (4800.0 - amp * 2.5).clamp(1400.0, 4800.0);
                let fold_dip = (75.0 - strain * 600.0).clamp(45.0, 88.0);
                let fold = Fold::new(
                    [0.0, 0.0, -500.0],
                    strike_deg,
                    fold_dip,
                    0.0,
                    wavelength,
                    amp,
                    0.0,
                    false,
                    Profile::Sine,
                );
                history.push(Event::Fold(fold));
                // Max flank dip of sinusoid ~ atan(2*pi*A / lambda)
                dip_deg = ((std::f64::consts::TAU * amp / wavelength)
                    .atan()
                    .to_degrees())
                .clamp(4.0, 75.0) as f32;
            }

            // Record igneous dyke swarms in volcanic arcs / LIPs / rifts
            let igneous_rock = if hf > 18_000.0 {
                granite_id
            } else if lith.volcanic_flux[i] > 0.8 {
                basalt_id
            } else {
                gabbro_id
            };
            if lith.volcanic_flux[i] > 0.45 {
                let dyke = Dyke::new(
                    DykeKind::Dilation,
                    false,
                    [0.0, 0.0, -250.0],
                    (strike_deg + 45.0) % 360.0,
                    82.0,
                    0.0,
                    0.0,
                    (25.0 + lith.volcanic_flux[i] as f64 * 35.0).min(120.0),
                );
                history.push(Event::Dyke(dyke));
            }

            cells.push(CellStructure {
                history,
                layer_rocks,
                igneous_rock,
                dip_deg,
            });
        }

        Self { cells }
    }
}
