// SPDX-License-Identifier: MPL-2.0
use crate::{finite, nonnegative, positive, require};
use deeptime_kernel::column::{ColumnInput, ColumnModel};
use deeptime_model::{DeepTimeError, DeepTimeResult, InteriorProfile};

/// Lithospheric layer at a depth, oceanic (Penrose) or continental.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrustLayer {
    PelagicSediment,
    PillowBasalt,
    SheetedDikes,
    IsotropicGabbro,
    LayeredGabbro,
    MohoTransition,
    Harzburgite,
    Lherzolite,
    SupracrustalCover,
    UpperBasement,
    MiddleAmphibolite,
    LowerMaficGranulite,
    ContinentalMantle,
}
/// Residual mantle below the oceanic Moho transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MantleTectonite {
    DepletedHarzburgite,
    Lherzolite,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alteration {
    Spilitization,
    Serpentinization,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrustSample {
    pub layer: CrustLayer,
    /// Fraction altered by water circulation during the ridge cooling history.
    pub altered: Option<(Alteration, f64)>,
}

/// Penrose (1972) oceanic lithosphere parameters for one seafloor age.
#[derive(Clone, Copy, Debug)]
pub struct Penrose {
    pub seafloor_age_s: f64,
    pub sedimentation_m_s: f64,
    /// Pillow, sheeted, isotropic, layered and transition zone proportions
    /// of igneous thickness. All must be positive; relative weights suffice.
    pub igneous_weights: [f64; 5],
    pub mantle: MantleTectonite,
    /// E-folding time of ridge-flank hydration.
    pub hydrothermal_timescale_s: f64,
    /// E-folding depth of seawater circulation below the sediment-basement contact.
    pub water_penetration_m: f64,
    /// Asymptotic altered fraction at the basement top.
    pub connected_porosity_fraction: f64,
}

impl Penrose {
    /// Pelagic sediment accumulated since the crust formed at the ridge.
    fn sediment_thickness_m(&self) -> f64 {
        self.seafloor_age_s * self.sedimentation_m_s
    }
}

/// Lithosphere layering from the surface to the LAB. The Moho and LAB depths
/// always come from the supplied interior profile.
#[derive(Clone, Debug)]
pub struct CrustColumn {
    pub interior: InteriorProfile,
    layers: Vec<(f64, CrustLayer)>,
    ridge: Option<Penrose>,
}

impl CrustColumn {
    fn build(
        interior: InteriorProfile,
        sediment: f64,
        cover: CrustLayer,
        units: &[(CrustLayer, f64)],
        mantle: CrustLayer,
        ridge: Option<Penrose>,
    ) -> DeepTimeResult<Self> {
        nonnegative(sediment, "invalid sediment thickness")?;
        let moho = f64::from(interior.moho_depth_m);
        let lab = f64::from(interior.lab_depth_m);
        require(
            moho.is_finite() && lab.is_finite() && sediment < moho && lab >= moho,
            "invalid crustal interfaces",
        )?;
        let mut layers = Vec::new();
        if sediment > 0.0 {
            layers.push((sediment, cover));
        }
        for &(_, weight) in units {
            positive(weight, "invalid crustal subdivision")?;
        }
        let sum = finite(units.iter().map(|u| u.1).sum(), "nonfinite crustal weights")?;
        let mut cumulative = 0.0;
        let mut previous = sediment;
        for (index, &(layer, weight)) in units.iter().enumerate() {
            cumulative += weight;
            // The deepest unit always ends exactly on the profile Moho.
            let bottom = if index + 1 == units.len() {
                moho
            } else {
                sediment + (moho - sediment) * (cumulative / sum)
            };
            require(bottom > previous, "unrepresentable crustal interface")?;
            layers.push((bottom, layer));
            previous = bottom;
        }
        if lab > moho {
            layers.push((lab, mantle));
        }
        Ok(Self {
            interior,
            layers,
            ridge,
        })
    }

    /// Penrose column: pelagic sediment, pillow basalt, sheeted dikes, isotropic
    /// and layered gabbro, the Moho transition zone, then mantle tectonite to the LAB.
    pub fn oceanic(interior: InteriorProfile, p: Penrose) -> DeepTimeResult<Self> {
        use CrustLayer as L;
        nonnegative(p.seafloor_age_s, "invalid seafloor age")?;
        nonnegative(p.sedimentation_m_s, "invalid sedimentation rate")?;
        positive(
            p.hydrothermal_timescale_s,
            "invalid ridge cooling timescale",
        )?;
        positive(p.water_penetration_m, "invalid fracture penetration depth")?;
        require(
            (0.0..=1.).contains(&p.connected_porosity_fraction),
            "invalid connected porosity fraction",
        )?;
        let [a, b, c, d, e] = p.igneous_weights;
        Self::build(
            interior,
            p.sediment_thickness_m(),
            L::PelagicSediment,
            &[
                (L::PillowBasalt, a),
                (L::SheetedDikes, b),
                (L::IsotropicGabbro, c),
                (L::LayeredGabbro, d),
                (L::MohoTransition, e),
            ],
            match p.mantle {
                MantleTectonite::DepletedHarzburgite => L::Harzburgite,
                MantleTectonite::Lherzolite => L::Lherzolite,
            },
            Some(p),
        )
    }

    /// ColumnModel owns the Moho. A newly formed ridge starts with no pelagic
    /// sediment. The column's Moho depth includes the sediment load, so sediment
    /// accreted through time lies on top of the igneous section.
    /// The column input must carry exactly the sediment this history deposited.
    pub fn at_ridge_age(
        model: &ColumnModel,
        input: &ColumnInput,
        p: Penrose,
    ) -> DeepTimeResult<Self> {
        require(
            input.sediment_thickness_m == p.sediment_thickness_m(),
            "column sediment load disagrees with seafloor sedimentation history",
        )?;
        Self::oceanic(model.evaluate(input)?.interior_profile, p)
    }

    /// Continental column: supracrustal cover, then upper, middle and lower
    /// basement in proportion to `basement_weights`, then mantle to the LAB.
    pub fn continental(
        interior: InteriorProfile,
        cover_m: f64,
        basement_weights: [f64; 3],
    ) -> DeepTimeResult<Self> {
        use CrustLayer as L;
        let [u, m, l] = basement_weights;
        Self::build(
            interior,
            cover_m,
            L::SupracrustalCover,
            &[
                (L::UpperBasement, u),
                (L::MiddleAmphibolite, m),
                (L::LowerMaficGranulite, l),
            ],
            L::ContinentalMantle,
            None,
        )
    }

    /// Depths are half-open; an interface belongs to the deeper layer.
    pub fn sample(&self, depth_m: f64) -> DeepTimeResult<CrustSample> {
        nonnegative(depth_m, "invalid lithosphere depth")?;
        let index = self
            .layers
            .partition_point(|(bottom, _)| *bottom <= depth_m);
        let &(_, layer) = self
            .layers
            .get(index)
            .ok_or_else(|| DeepTimeError::invalid_config("crustal architecture ends at LAB"))?;
        let altered = self.ridge.and_then(|p| {
            let kind = match layer {
                CrustLayer::PillowBasalt | CrustLayer::SheetedDikes => Alteration::Spilitization,
                CrustLayer::MohoTransition | CrustLayer::Harzburgite | CrustLayer::Lherzolite => {
                    Alteration::Serpentinization
                }
                _ => return None,
            };
            // Hydration saturates with age and decays with depth into the basement.
            let basement_depth = depth_m - p.sediment_thickness_m();
            let hydration = p.connected_porosity_fraction
                * (-(-p.seafloor_age_s / p.hydrothermal_timescale_s).exp_m1())
                * (-basement_depth / p.water_penetration_m).exp();
            (hydration > 0.0).then_some((kind, hydration))
        });
        Ok(CrustSample { layer, altered })
    }

    /// Preserved thrust sheet of oceanic lithosphere, cut at source depth
    /// interval [top,bottom), with an explicit present-day top elevation.
    pub fn obduct(
        &self,
        source_top_m: f64,
        source_bottom_m: f64,
        top_elevation_m: f64,
    ) -> DeepTimeResult<OphioliteSheet<'_>> {
        require(
            self.ridge.is_some(),
            "obduction requires oceanic lithosphere",
        )?;
        nonnegative(source_top_m, "invalid ophiolite source top")?;
        require(
            source_top_m < source_bottom_m
                && source_bottom_m <= f64::from(self.interior.lab_depth_m),
            "invalid ophiolite source interval",
        )?;
        finite(top_elevation_m, "invalid ophiolite emplacement elevation")?;
        Ok(OphioliteSheet {
            source: self,
            source_top_m,
            source_bottom_m,
            top_elevation_m,
        })
    }
}
/// Oceanic lithosphere slice emplaced on land. Restored depth grows downward
/// from the sheet top exactly as in the source column.
pub struct OphioliteSheet<'a> {
    source: &'a CrustColumn,
    source_top_m: f64,
    source_bottom_m: f64,
    top_elevation_m: f64,
}
impl OphioliteSheet<'_> {
    /// Layer at a present-day elevation, or None outside the preserved slice.
    pub fn sample(&self, elevation_m: f64) -> DeepTimeResult<Option<CrustSample>> {
        finite(elevation_m, "invalid ophiolite query elevation")?;
        let depth = finite(
            self.source_top_m + (self.top_elevation_m - elevation_m),
            "nonfinite restored ophiolite depth",
        )?;
        if (self.source_top_m..self.source_bottom_m).contains(&depth) {
            self.source.sample(depth).map(Some)
        } else {
            Ok(None)
        }
    }
}
