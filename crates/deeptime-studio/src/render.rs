// SPDX-License-Identifier: MPL-2.0
//! Fast in-memory equirectangular PNG & raw heightmap renderers for all Deep Time V2 geological,
//! climate, and live planetary dynamics layers matching `API.md`.

use deeptime_core::mesh::{CubedSphere, normalize3};
use deeptime_core::{LithologyCatalog, PlanetDynamics};
use deeptime_format::ColorStop;
use deeptime_format::export::sample_color_ramp;
use serde::Serialize;
use std::f64::consts::PI;

/// Lightweight immutable snapshot of a single geological keyframe during a simulation run.
#[derive(Clone, Debug)]
pub struct SimKeyframe {
    pub frame_idx: usize,
    pub time_myr: f64,
    pub regime: String,
    pub land_fraction: f64,
    pub mean_temp_k: f64,
    pub min_elev_m: f32,
    pub max_elev_m: f32,
    pub sea_level_m: f32,
    pub elevation_m: Vec<f32>,
    pub water_depth_m: Vec<f32>,
    pub h_felsic_m: Vec<f32>,
    pub h_mafic_m: Vec<f32>,
    pub h_sed_m: Vec<f32>,
    pub crust_age_myr: Vec<f32>,
    pub strain_rate_per_myr: Vec<f32>,
    pub div_per_myr: Vec<f32>,
    pub plate_id: Vec<u16>,
    pub vel_m_yr: Vec<[f32; 3]>,
    pub plate_speed_cm_yr: Vec<f32>,
    pub temp_mean_k: Vec<f32>,
    pub temp_summer_k: Vec<f32>,
    pub temp_winter_k: Vec<f32>,
    pub precip_m_yr: Vec<f32>,
    pub discharge_m3_s: Vec<f32>,
    pub koppen: Vec<u8>,
    pub surface_rock_id: Vec<u16>,
    pub fantasy_intensity: Vec<f32>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LegendStop {
    pub value: f32,
    pub hex: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LayerMeta {
    pub id: &'static str,
    pub name: &'static str,
    pub group: &'static str,
    pub unit: &'static str,
    pub min: f32,
    pub max: f32,
    pub stops: Vec<LegendStop>,
}

pub const HYPSO_STOPS: &[ColorStop] = &[
    ColorStop {
        value: -8000.0,
        rgb: [6, 18, 48],
    },
    ColorStop {
        value: -4500.0,
        rgb: [14, 44, 96],
    },
    ColorStop {
        value: -1400.0,
        rgb: [24, 82, 146],
    },
    ColorStop {
        value: -20.0,
        rgb: [54, 134, 188],
    },
    ColorStop {
        value: 0.0,
        rgb: [64, 124, 70],
    },
    ColorStop {
        value: 450.0,
        rgb: [114, 152, 80],
    },
    ColorStop {
        value: 1400.0,
        rgb: [182, 166, 108],
    },
    ColorStop {
        value: 3000.0,
        rgb: [148, 108, 78],
    },
    ColorStop {
        value: 5200.0,
        rgb: [186, 184, 186],
    },
    ColorStop {
        value: 8000.0,
        rgb: [248, 250, 254],
    },
];

pub const CRUST_STOPS: &[ColorStop] = &[
    ColorStop {
        value: 5.0,
        rgb: [18, 38, 108],
    },
    ColorStop {
        value: 12.0,
        rgb: [44, 118, 188],
    },
    ColorStop {
        value: 26.0,
        rgb: [216, 192, 92],
    },
    ColorStop {
        value: 42.0,
        rgb: [228, 116, 44],
    },
    ColorStop {
        value: 64.0,
        rgb: [176, 26, 36],
    },
];

pub const TEMP_STOPS: &[ColorStop] = &[
    ColorStop {
        value: 220.0,
        rgb: [38, 42, 128],
    },
    ColorStop {
        value: 255.0,
        rgb: [48, 112, 206],
    },
    ColorStop {
        value: 273.0,
        rgb: [104, 196, 232],
    },
    ColorStop {
        value: 288.0,
        rgb: [118, 196, 114],
    },
    ColorStop {
        value: 302.0,
        rgb: [236, 188, 66],
    },
    ColorStop {
        value: 325.0,
        rgb: [216, 62, 34],
    },
    ColorStop {
        value: 420.0,
        rgb: [152, 18, 44],
    },
];

pub const PRECIP_STOPS: &[ColorStop] = &[
    ColorStop {
        value: 0.05,
        rgb: [204, 174, 118],
    },
    ColorStop {
        value: 0.35,
        rgb: [198, 206, 126],
    },
    ColorStop {
        value: 0.90,
        rgb: [102, 182, 134],
    },
    ColorStop {
        value: 1.80,
        rgb: [38, 134, 168],
    },
    ColorStop {
        value: 3.50,
        rgb: [18, 64, 152],
    },
];

pub const AGE_STOPS: &[ColorStop] = &[
    ColorStop {
        value: 0.0,
        rgb: [238, 72, 42],
    },
    ColorStop {
        value: 40.0,
        rgb: [242, 174, 58],
    },
    ColorStop {
        value: 120.0,
        rgb: [98, 186, 138],
    },
    ColorStop {
        value: 450.0,
        rgb: [54, 124, 184],
    },
    ColorStop {
        value: 1400.0,
        rgb: [86, 66, 158],
    },
];

pub const STRAIN_STOPS: &[ColorStop] = &[
    ColorStop {
        value: 0.0,
        rgb: [14, 18, 30],
    },
    ColorStop {
        value: 0.004,
        rgb: [32, 68, 128],
    },
    ColorStop {
        value: 0.012,
        rgb: [224, 132, 36],
    },
    ColorStop {
        value: 0.025,
        rgb: [255, 62, 42],
    },
    ColorStop {
        value: 0.045,
        rgb: [255, 240, 164],
    },
];

pub const FANTASY_STOPS: &[ColorStop] = &[
    ColorStop {
        value: 0.0,
        rgb: [14, 18, 28],
    },
    ColorStop {
        value: 0.25,
        rgb: [44, 38, 118],
    },
    ColorStop {
        value: 0.55,
        rgb: [132, 64, 212],
    },
    ColorStop {
        value: 0.85,
        rgb: [64, 224, 232],
    },
    ColorStop {
        value: 1.2,
        rgb: [240, 252, 255],
    },
];

pub const FALLOUT_STOPS: &[ColorStop] = &[
    ColorStop {
        value: 0.0,
        rgb: [16, 22, 32],
    },
    ColorStop {
        value: 0.25,
        rgb: [34, 96, 52],
    },
    ColorStop {
        value: 0.55,
        rgb: [136, 218, 48],
    },
    ColorStop {
        value: 0.80,
        rgb: [246, 198, 38],
    },
    ColorStop {
        value: 1.0,
        rgb: [255, 74, 42],
    },
];

fn stops_to_legend(stops: &[ColorStop]) -> Vec<LegendStop> {
    stops
        .iter()
        .map(|s| LegendStop {
            value: s.value,
            hex: format!("#{:02x}{:02x}{:02x}", s.rgb[0], s.rgb[1], s.rgb[2]),
            label: None,
        })
        .collect()
}

fn cat_stop(value: f32, hex: &str, label: &str) -> LegendStop {
    LegendStop {
        value,
        hex: hex.into(),
        label: Some(label.into()),
    }
}

pub fn layer_catalog() -> Vec<LayerMeta> {
    vec![
        LayerMeta {
            id: "relief",
            name: "Shaded Relief",
            group: "geology",
            unit: "m",
            min: -8000.0,
            max: 8000.0,
            stops: stops_to_legend(HYPSO_STOPS),
        },
        LayerMeta {
            id: "elevation",
            name: "Elevation DEM",
            group: "geology",
            unit: "m",
            min: -8000.0,
            max: 8000.0,
            stops: stops_to_legend(HYPSO_STOPS),
        },
        LayerMeta {
            id: "crust",
            name: "Crustal Thickness",
            group: "tectonics",
            unit: "km",
            min: 5.0,
            max: 64.0,
            stops: stops_to_legend(CRUST_STOPS),
        },
        LayerMeta {
            id: "plates",
            name: "Tectonic Plates & Boundaries",
            group: "tectonics",
            unit: "plate",
            min: 0.0,
            max: 11.0,
            stops: vec![
                cat_stop(0.0, "#ff5c2a", "Divergent Rift / Ridge"),
                cat_stop(1.0, "#40e0ff", "Oceanic Subduction Trench"),
                cat_stop(2.0, "#ffd648", "Continental Collision"),
                cat_stop(3.0, "#e4ecf6", "Transform Fault"),
            ],
        },
        LayerMeta {
            id: "tectonics",
            name: "Plate Strain & Boundaries",
            group: "tectonics",
            unit: "1/Myr",
            min: 0.0,
            max: 0.045,
            stops: stops_to_legend(STRAIN_STOPS),
        },
        LayerMeta {
            id: "age",
            name: "Crustal Age",
            group: "tectonics",
            unit: "Myr",
            min: 0.0,
            max: 1400.0,
            stops: stops_to_legend(AGE_STOPS),
        },
        LayerMeta {
            id: "climate",
            name: "Koppen Climate",
            group: "climate",
            unit: "class",
            min: 0.0,
            max: 11.0,
            stops: vec![
                cat_stop(0.0, "#123870", "Ocean"),
                cat_stop(1.0, "#10702a", "Rainforest (Af)"),
                cat_stop(2.0, "#629e36", "Savanna (Aw)"),
                cat_stop(3.0, "#e0c484", "Desert (BW)"),
                cat_stop(4.0, "#c4a662", "Steppe (BS)"),
                cat_stop(5.0, "#4c924e", "Temperate (Cf)"),
                cat_stop(6.0, "#9ca848", "Mediterranean (Cs)"),
                cat_stop(7.0, "#36765c", "Continental (Df)"),
                cat_stop(8.0, "#2c5854", "Taiga (Dfc)"),
                cat_stop(9.0, "#9ca49a", "Tundra (ET)"),
                cat_stop(10.0, "#ecf4fc", "Ice Cap (EF)"),
                cat_stop(11.0, "#a86244", "Barren Exotic"),
            ],
        },
        LayerMeta {
            id: "temperature",
            name: "Mean Temperature",
            group: "climate",
            unit: "K",
            min: 220.0,
            max: 325.0,
            stops: stops_to_legend(TEMP_STOPS),
        },
        LayerMeta {
            id: "precipitation",
            name: "Annual Precipitation",
            group: "climate",
            unit: "m/yr",
            min: 0.05,
            max: 3.5,
            stops: stops_to_legend(PRECIP_STOPS),
        },
        LayerMeta {
            id: "rivers",
            name: "Hydrology & Rivers",
            group: "geology",
            unit: "m^3/s",
            min: 0.0,
            max: 100000.0,
            stops: vec![
                LegendStop {
                    value: 0.0,
                    hex: "#26303c".into(),
                    label: None,
                },
                LegendStop {
                    value: 1000.0,
                    hex: "#3888c4".into(),
                    label: None,
                },
                LegendStop {
                    value: 50000.0,
                    hex: "#76ecff".into(),
                    label: None,
                },
            ],
        },
        LayerMeta {
            id: "rock",
            name: "Surface Lithology",
            group: "geology",
            unit: "family",
            min: 0.0,
            max: 5.0,
            stops: vec![
                cat_stop(0.0, "#ce7e70", "Plutonic"),
                cat_stop(1.0, "#484e5c", "Volcanic"),
                cat_stop(2.0, "#d4bc84", "Clastic Sedimentary"),
                cat_stop(3.0, "#94c4d2", "Carbonate / Chemical"),
                cat_stop(4.0, "#926ca4", "Metamorphic"),
                cat_stop(5.0, "#26262c", "Organic / Coal"),
            ],
        },
        LayerMeta {
            id: "fantasy",
            name: "Fantasy Field",
            group: "exotic",
            unit: "intensity",
            min: 0.0,
            max: 1.2,
            stops: stops_to_legend(FANTASY_STOPS),
        },
        LayerMeta {
            id: "live_relief",
            name: "Live Seasons & Ice",
            group: "dynamics",
            unit: "m",
            min: -8000.0,
            max: 8000.0,
            stops: stops_to_legend(HYPSO_STOPS),
        },
        LayerMeta {
            id: "live_temp",
            name: "Live Daily Temp",
            group: "dynamics",
            unit: "K",
            min: 220.0,
            max: 325.0,
            stops: stops_to_legend(TEMP_STOPS),
        },
        LayerMeta {
            id: "live_ice",
            name: "Snow & Sea Ice",
            group: "dynamics",
            unit: "m",
            min: 0.0,
            max: 5.0,
            stops: vec![
                LegendStop {
                    value: 0.0,
                    hex: "#142238".into(),
                    label: None,
                },
                LegendStop {
                    value: 0.5,
                    hex: "#7ec8f4".into(),
                    label: None,
                },
                LegendStop {
                    value: 3.0,
                    hex: "#f4fbff".into(),
                    label: None,
                },
            ],
        },
        LayerMeta {
            id: "fallout",
            name: "Fallout & Plumes",
            group: "dynamics",
            unit: "rel",
            min: 0.0,
            max: 1.0,
            stops: stops_to_legend(FALLOUT_STOPS),
        },
    ]
}

pub fn koppen_name(code: u8) -> &'static str {
    match code {
        0 => "Ocean",
        1 => "Tropical Rainforest (Af)",
        2 => "Tropical Savanna (Aw)",
        3 => "Arid Desert (BW)",
        4 => "Semi-Arid Steppe (BS)",
        5 => "Temperate Oceanic (Cf)",
        6 => "Mediterranean (Cs)",
        7 => "Continental (Df)",
        8 => "Subarctic Taiga (Dfc)",
        9 => "Tundra (ET)",
        10 => "Ice Cap (EF)",
        _ => "Barren Exotic",
    }
}

pub fn koppen_rgb(code: u8) -> [u8; 3] {
    match code {
        0 => [18, 56, 112],
        1 => [16, 112, 42],
        2 => [98, 158, 54],
        3 => [224, 196, 132],
        4 => [196, 166, 98],
        5 => [76, 146, 78],
        6 => [156, 168, 72],
        7 => [54, 118, 92],
        8 => [44, 88, 84],
        9 => [156, 164, 154],
        10 => [236, 244, 252],
        _ => [168, 98, 68],
    }
}

pub fn plate_rgb(plate_id: u16) -> [u8; 3] {
    const PALETTE: [[u8; 3]; 12] = [
        [72, 114, 152],  // steel blue
        [148, 102, 82],  // terracotta
        [84, 134, 104],  // sage green
        [134, 100, 146], // muted plum
        [156, 132, 76],  // ochre
        [68, 128, 134],  // deep teal
        [146, 86, 104],  // dusty rose
        [102, 124, 74],  // olive
        [92, 104, 156],  // slate indigo
        [158, 114, 72],  // amber brown
        [76, 138, 122],  // seafoam slate
        [124, 114, 102], // warm basalt
    ];
    PALETTE[(plate_id as usize) % PALETTE.len()]
}

pub fn rock_rgb_for_display(family: &str, rock_id: &str) -> [u8; 3] {
    rock_family_rgb(family, rock_id)
}

pub fn rock_hex_for_display(family: &str, rock_id: &str) -> String {
    let [r, g, b] = rock_family_rgb(family, rock_id);
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn rock_family_rgb(family: &str, rock_id: &str) -> [u8; 3] {
    match rock_id {
        "coal" => return [34, 34, 40],
        "limestone" | "dolostone" | "chalk" => return [196, 198, 184],
        "sandstone" => return [214, 186, 132],
        "shale" | "mudstone" | "slate" => return [108, 114, 120],
        "granite" | "granodiorite" => return [186, 146, 136],
        "basalt" | "gabbro" => return [68, 72, 82],
        "andesite" | "rhyolite" => return [126, 118, 122],
        "gneiss" | "schist" => return [142, 126, 148],
        _ => {}
    }
    match family {
        "plutonic" => [186, 142, 130],
        "volcanic" => [72, 78, 92],
        "metamorphic" => [146, 120, 156],
        "clastic_sedimentary" => [212, 188, 132],
        "chemical_sedimentary" => [188, 196, 190],
        "organic_sedimentary" => [48, 52, 48],
        _ => [138, 142, 148],
    }
}

pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[inline]
pub fn lat_lon_deg_to_dir(lat_deg: f64, lon_deg: f64) -> [f64; 3] {
    let lat = lat_deg.clamp(-89.99, 89.99).to_radians();
    let lon = lon_deg.to_radians();
    let cl = lat.cos();
    [cl * lon.cos(), lat.sin(), cl * lon.sin()]
}

#[inline]
pub fn dir_to_lat_lon_deg(dir: [f64; 3]) -> (f64, f64) {
    let d = normalize3(dir);
    let lat = d[1].clamp(-1.0, 1.0).asin().to_degrees();
    let lon = d[2].atan2(d[0]).to_degrees();
    (lat, lon)
}

#[inline]
fn equirect_dir(x: u32, y: u32, w: u32, h: u32) -> [f64; 3] {
    let lon = ((x as f64 + 0.5) / w as f64) * 2.0 * PI - PI;
    let lat = 0.5 * PI - ((y as f64 + 0.5) / h as f64) * PI;
    let cl = lat.cos();
    [cl * lon.cos(), lat.sin(), cl * lon.sin()]
}

fn encode_rgb_png(w: u32, h: u32, pixels: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity((w * h) as usize);
    {
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(pixels).expect("png data");
    }
    out
}

#[inline]
fn hillshade_mult(mesh: &CubedSphere, elev: &[f32], dir: [f64; 3], e: f32) -> f32 {
    let eps = 0.008;
    let e_dx = mesh.sample_f32(elev, [dir[0] + eps, dir[1], dir[2]]);
    let e_dy = mesh.sample_f32(elev, [dir[0], dir[1] + eps, dir[2]]);
    (1.0 + ((e_dx - e) + (e_dy - e)) * 0.00028).clamp(0.68, 1.30)
}

#[inline]
fn apply_shade(rgb: [u8; 3], shade: f32) -> [u8; 3] {
    [
        ((rgb[0] as f32) * shade).clamp(0.0, 255.0) as u8,
        ((rgb[1] as f32) * shade).clamp(0.0, 255.0) as u8,
        ((rgb[2] as f32) * shade).clamp(0.0, 255.0) as u8,
    ]
}

pub fn render_keyframe_png(
    mesh: &CubedSphere,
    catalog: &LithologyCatalog,
    frame: &SimKeyframe,
    layer: &str,
    w: u32,
    h: u32,
) -> Option<Vec<u8>> {
    let crust_km: Vec<f32> = if layer == "crust" {
        (0..mesh.cell_count)
            .map(|i| (frame.h_felsic_m[i] + frame.h_mafic_m[i] + frame.h_sed_m[i]) * 1e-3)
            .collect()
    } else {
        Vec::new()
    };

    let mut pixels = vec![0u8; (w * h * 3) as usize];
    for y in 0..h {
        for x in 0..w {
            let dir = equirect_dir(x, y, w, h);
            let rgb = match layer {
                "relief" => {
                    let e = mesh.sample_f32(&frame.elevation_m, dir);
                    let shade = hillshade_mult(mesh, &frame.elevation_m, dir, e);
                    apply_shade(sample_color_ramp(e, HYPSO_STOPS), shade)
                }
                "elevation" => {
                    let e = mesh.sample_f32(&frame.elevation_m, dir);
                    sample_color_ramp(e, HYPSO_STOPS)
                }
                "crust" => {
                    let c = mesh.sample_f32(&crust_km, dir);
                    let e = mesh.sample_f32(&frame.elevation_m, dir);
                    let shade = hillshade_mult(mesh, &frame.elevation_m, dir, e);
                    apply_shade(sample_color_ramp(c, CRUST_STOPS), 0.85 + 0.15 * shade)
                }
                "plates" => {
                    let cell = mesh.locate(dir);
                    let pid = frame.plate_id[cell];
                    let e = mesh.sample_f32(&frame.elevation_m, dir);
                    let shade = hillshade_mult(mesh, &frame.elevation_m, dir, e);
                    let mut rgb = plate_rgb(pid);
                    // Brighten continents vs oceans on each plate so drifting continents stand out clearly!
                    if e > 0.0 {
                        rgb = apply_shade(rgb, 1.24 * (0.82 + 0.18 * shade));
                    } else {
                        rgb = apply_shade(rgb, 0.56 * (0.85 + 0.15 * shade));
                    }
                    // Highlight razor-sharp tectonic plate boundaries by kinematics (divergent/convergent/transform)
                    let eps = 0.009;
                    let c_dx = mesh.locate([dir[0] + eps, dir[1], dir[2]]);
                    let c_dy = mesh.locate([dir[0], dir[1] + eps, dir[2]]);
                    let c_dz = mesh.locate([dir[0], dir[1], dir[2] + eps]);
                    let on_boundary = frame.plate_id[c_dx] != pid
                        || frame.plate_id[c_dy] != pid
                        || frame.plate_id[c_dz] != pid;
                    if on_boundary {
                        let div = mesh.sample_f32(&frame.div_per_myr, dir);
                        if div > 0.012 {
                            rgb = [255, 92, 42]; // Divergent mid-ocean ridge / rift
                        } else if div < -0.012 {
                            if e > 100.0 {
                                rgb = [255, 214, 72]; // Continental collision belt
                            } else {
                                rgb = [64, 224, 255]; // Oceanic subduction trench
                            }
                        } else {
                            rgb = [228, 236, 246]; // Transform boundary
                        }
                    }
                    rgb
                }
                "tectonics" => {
                    let st = mesh.sample_f32(&frame.strain_rate_per_myr, dir);
                    let div = mesh.sample_f32(&frame.div_per_myr, dir);
                    let e = mesh.sample_f32(&frame.elevation_m, dir);
                    let shade = hillshade_mult(mesh, &frame.elevation_m, dir, e);
                    let bg = if e > 0.0 {
                        apply_shade([46, 52, 60], shade)
                    } else {
                        apply_shade([14, 20, 32], shade)
                    };
                    if div > 0.012 {
                        let t = ((div - 0.012) / 0.16).clamp(0.25, 1.0);
                        [
                            (bg[0] as f32 * (1.0 - t) + 255.0 * t) as u8,
                            (bg[1] as f32 * (1.0 - t) + 92.0 * t) as u8,
                            (bg[2] as f32 * (1.0 - t) + 42.0 * t) as u8,
                        ]
                    } else if div < -0.012 {
                        let t = ((-div - 0.012) / 0.16).clamp(0.25, 1.0);
                        let target = if e > 100.0 {
                            [255.0, 208.0, 64.0]
                        } else {
                            [56.0, 218.0, 255.0]
                        };
                        [
                            (bg[0] as f32 * (1.0 - t) + target[0] * t) as u8,
                            (bg[1] as f32 * (1.0 - t) + target[1] * t) as u8,
                            (bg[2] as f32 * (1.0 - t) + target[2] * t) as u8,
                        ]
                    } else if st > 0.012 {
                        let t = ((st - 0.012) / 0.14).clamp(0.2, 0.9);
                        [
                            (bg[0] as f32 * (1.0 - t) + 216.0 * t) as u8,
                            (bg[1] as f32 * (1.0 - t) + 186.0 * t) as u8,
                            (bg[2] as f32 * (1.0 - t) + 255.0 * t) as u8,
                        ]
                    } else {
                        bg
                    }
                }
                "age" => {
                    let a = mesh.sample_f32(&frame.crust_age_myr, dir);
                    sample_color_ramp(a, AGE_STOPS)
                }
                "climate" => {
                    let cell = mesh.locate(dir);
                    let e = mesh.sample_f32(&frame.elevation_m, dir);
                    let shade = hillshade_mult(mesh, &frame.elevation_m, dir, e);
                    apply_shade(koppen_rgb(frame.koppen[cell]), 0.85 + 0.15 * shade)
                }
                "temperature" => {
                    let t = mesh.sample_f32(&frame.temp_mean_k, dir);
                    sample_color_ramp(t, TEMP_STOPS)
                }
                "precipitation" => {
                    let p = mesh.sample_f32(&frame.precip_m_yr, dir);
                    let e = mesh.sample_f32(&frame.elevation_m, dir);
                    let base = sample_color_ramp(p, PRECIP_STOPS);
                    if e <= 0.0 {
                        apply_shade(base, 0.55)
                    } else {
                        base
                    }
                }
                "rivers" => {
                    let e = mesh.sample_f32(&frame.elevation_m, dir);
                    if e <= 0.0 {
                        [12, 26, 48]
                    } else {
                        let q = mesh.sample_f32(&frame.discharge_m3_s, dir);
                        let shade = hillshade_mult(mesh, &frame.elevation_m, dir, e);
                        let land_bg = apply_shade([46, 54, 62], shade);
                        if q > 400.0 {
                            let t = ((q.ln() - 5.9) / 6.5).clamp(0.0, 1.0);
                            [
                                (land_bg[0] as f32 * (1.0 - t) + 110.0 * t) as u8,
                                (land_bg[1] as f32 * (1.0 - t) + 232.0 * t) as u8,
                                (land_bg[2] as f32 * (1.0 - t) + 255.0 * t) as u8,
                            ]
                        } else {
                            land_bg
                        }
                    }
                }
                "rock" | "rocks" => {
                    let cell = mesh.locate(dir);
                    let rock = catalog.get(frame.surface_rock_id[cell]);
                    let e = mesh.sample_f32(&frame.elevation_m, dir);
                    let shade = hillshade_mult(mesh, &frame.elevation_m, dir, e);
                    let base = rock_family_rgb(&rock.family, &rock.id);
                    if e <= 0.0 {
                        apply_shade(base, 0.55)
                    } else {
                        apply_shade(base, shade)
                    }
                }
                "fantasy" => {
                    let f = mesh.sample_f32(&frame.fantasy_intensity, dir);
                    sample_color_ramp(f, FANTASY_STOPS)
                }
                _ => return None,
            };
            let idx = ((y * w + x) * 3) as usize;
            pixels[idx] = rgb[0];
            pixels[idx + 1] = rgb[1];
            pixels[idx + 2] = rgb[2];
        }
    }
    Some(encode_rgb_png(w, h, &pixels))
}

pub fn render_dynamics_png(
    macro_mesh: &CubedSphere,
    frame: &SimKeyframe,
    dyn_state: &PlanetDynamics,
    layer: &str,
    w: u32,
    h: u32,
) -> Option<Vec<u8>> {
    let tracer_max = dyn_state
        .tracers
        .first()
        .map(|t| {
            let m_dep = t.deposited.iter().copied().fold(0.0f32, f32::max);
            let m_air = t.airborne.iter().copied().fold(0.0f32, f32::max);
            m_dep.max(m_air).max(1e-12)
        })
        .unwrap_or(1.0);

    let mut pixels = vec![0u8; (w * h * 3) as usize];
    for y in 0..h {
        for x in 0..w {
            let dir = equirect_dir(x, y, w, h);
            let rgb = match layer {
                "live_relief" => {
                    let e = macro_mesh.sample_f32(&frame.elevation_m, dir);
                    let shade = hillshade_mult(macro_mesh, &frame.elevation_m, dir, e);
                    let sea_ice = dyn_state.mesh.sample_f32(&dyn_state.sea_ice_m, dir);
                    let snow = dyn_state.mesh.sample_f32(&dyn_state.snow_depth_m, dir);
                    let mut base = if e <= 0.0 && sea_ice > 0.1 {
                        let t = (sea_ice / 2.2).clamp(0.25, 1.0);
                        let oc = sample_color_ramp(e, HYPSO_STOPS);
                        [
                            (oc[0] as f32 * (1.0 - t) + 226.0 * t) as u8,
                            (oc[1] as f32 * (1.0 - t) + 242.0 * t) as u8,
                            (oc[2] as f32 * (1.0 - t) + 252.0 * t) as u8,
                        ]
                    } else if e > 0.0 && snow > 0.08 {
                        let t = (snow / 1.2).clamp(0.2, 1.0);
                        let lnd = sample_color_ramp(e, HYPSO_STOPS);
                        [
                            (lnd[0] as f32 * (1.0 - t) + 244.0 * t) as u8,
                            (lnd[1] as f32 * (1.0 - t) + 248.0 * t) as u8,
                            (lnd[2] as f32 * (1.0 - t) + 254.0 * t) as u8,
                        ]
                    } else {
                        sample_color_ramp(e, HYPSO_STOPS)
                    };
                    base = apply_shade(base, shade);
                    if let Some(tr) = dyn_state.tracers.first() {
                        let v = (dyn_state.mesh.sample_f32(&tr.deposited, dir)
                            + dyn_state.mesh.sample_f32(&tr.airborne, dir))
                            / tracer_max;
                        let glow = (v.powf(0.35)).clamp(0.0, 1.0);
                        if glow > 0.05 {
                            base[0] =
                                (base[0] as f32 * (1.0 - 0.6 * glow) + 170.0 * 0.6 * glow) as u8;
                            base[1] =
                                (base[1] as f32 * (1.0 - 0.6 * glow) + 242.0 * 0.6 * glow) as u8;
                            base[2] =
                                (base[2] as f32 * (1.0 - 0.6 * glow) + 52.0 * 0.6 * glow) as u8;
                        }
                    }
                    base
                }
                "live_temp" => {
                    let t = dyn_state.mesh.sample_f32(&dyn_state.temp_k, dir);
                    sample_color_ramp(t, TEMP_STOPS)
                }
                "live_ice" => {
                    let e = macro_mesh.sample_f32(&frame.elevation_m, dir);
                    let ice = if e <= 0.0 {
                        dyn_state.mesh.sample_f32(&dyn_state.sea_ice_m, dir)
                    } else {
                        dyn_state.mesh.sample_f32(&dyn_state.snow_depth_m, dir)
                    };
                    if ice <= 0.02 {
                        if e <= 0.0 { [14, 24, 44] } else { [34, 42, 50] }
                    } else {
                        let t = (ice / 2.5).clamp(0.0, 1.0);
                        [
                            (110.0 + 140.0 * t) as u8,
                            (188.0 + 64.0 * t) as u8,
                            (236.0 + 19.0 * t) as u8,
                        ]
                    }
                }
                "fallout" | "live_fallout" => {
                    let e = macro_mesh.sample_f32(&frame.elevation_m, dir);
                    let dark_bg = if e <= 0.0 { [10, 16, 28] } else { [24, 30, 38] };
                    if let Some(tr) = dyn_state.tracers.first() {
                        let dep = dyn_state.mesh.sample_f32(&tr.deposited, dir);
                        let air = dyn_state.mesh.sample_f32(&tr.airborne, dir);
                        let norm = ((dep + air * 1.4) / tracer_max).powf(0.32).clamp(0.0, 1.0);
                        if norm > 0.03 {
                            sample_color_ramp(norm, FALLOUT_STOPS)
                        } else {
                            dark_bg
                        }
                    } else {
                        dark_bg
                    }
                }
                _ => return None,
            };
            let idx = ((y * w + x) * 3) as usize;
            pixels[idx] = rgb[0];
            pixels[idx + 1] = rgb[1];
            pixels[idx + 2] = rgb[2];
        }
    }
    Some(encode_rgb_png(w, h, &pixels))
}

/// Exact `w * h * 4` little-endian `f32` equirectangular heightmap grid in meters.
pub fn render_heightmap_f32_bytes(
    mesh: &CubedSphere,
    frame: &SimKeyframe,
    w: u32,
    h: u32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let dir = equirect_dir(x, y, w, h);
            let e = mesh.sample_f32(&frame.elevation_m, dir);
            out.extend_from_slice(&e.to_le_bytes());
        }
    }
    out
}
