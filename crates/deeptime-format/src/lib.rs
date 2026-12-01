// SPDX-License-Identifier: MPL-2.0
//! Engine-agnostic binary persistence, causal event log, spatial site registry, and GIS/image
//! exporters for Deep Time V2. Zero Minecraft or `mic-native` dependencies.

pub mod export;
pub mod layer;
pub mod v3;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub use export::{
    ColorStop, ExportOptions, write_equirectangular_f32_raw, write_equirectangular_png16,
    write_equirectangular_rgb_png,
};
pub use layer::{LayerData, LayerDtype, read_layer, write_layer};

pub const FORMAT_VERSION: u32 = 2;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlanetManifest {
    pub format_version: u32,
    pub preset: String,
    pub seed: u64,
    pub face_res: usize,
    pub radius_m: f64,
    pub gravity_m_s2: f64,
    pub simulated_myr: f64,
    pub regime: String,
    pub land_fraction: f64,
    pub mean_temp_k: f64,
    pub min_elev_m: f32,
    pub max_elev_m: f32,
    pub sea_level_m: f32,
    pub layers: Vec<String>,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Orogeny,
    Subduction,
    Rifting,
    LipEruption,
    Impact,
    IceAge,
    Mineralization,
    SupercontinentBreakup,
    RegimeTransition,
    DynamicImpulse,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeoEvent {
    pub id: u64,
    pub time_myr: f64,
    pub kind: EventKind,
    /// Unit direction vector on the planet sphere.
    pub dir: [f64; 3],
    pub radius_km: f32,
    pub magnitude: f32,
    pub summary: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EventLog {
    events: Vec<GeoEvent>,
}

impl EventLog {
    pub fn new() -> Self {
        Self { events: Vec::new() }
    }

    pub fn push(
        &mut self,
        time_myr: f64,
        kind: EventKind,
        dir: [f64; 3],
        radius_km: f32,
        magnitude: f32,
        summary: impl Into<String>,
    ) -> u64 {
        let id = self.events.len() as u64 + 1;
        self.events.push(GeoEvent {
            id,
            time_myr,
            kind,
            dir,
            radius_km,
            magnitude,
            summary: summary.into(),
        });
        id
    }

    pub fn events(&self) -> &[GeoEvent] {
        &self.events
    }

    pub fn write_jsonl(&self, path: &Path) -> io::Result<()> {
        let mut out = String::new();
        for ev in &self.events {
            let line = serde_json::to_string(ev)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            out.push_str(&line);
            out.push('\n');
        }
        fs::write(path, out)
    }

    pub fn read_jsonl(path: &Path) -> io::Result<Self> {
        let content = fs::read_to_string(path)?;
        let mut events = Vec::new();
        for line in content.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let ev: GeoEvent = serde_json::from_str(line)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            events.push(ev);
        }
        Ok(Self { events })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SiteKind {
    Deposit,
    Crater,
    Volcano,
    Geothermal,
    Landmark,
    FantasyNode,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeoSite {
    pub id: u64,
    pub kind: SiteKind,
    pub class_id: String,
    pub name: String,
    pub dir: [f64; 3],
    pub elevation_m: f32,
    pub depth_m: f32,
    pub radius_km: f32,
    pub tonnage_mt: f32,
    pub grade: f32,
    pub formed_myr: f64,
    pub host_rock: String,
    pub cause_event_ids: Vec<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SiteRegistry {
    sites: Vec<GeoSite>,
}

impl SiteRegistry {
    pub fn new() -> Self {
        Self { sites: Vec::new() }
    }

    pub fn add(&mut self, mut site: GeoSite) -> u64 {
        let id = self.sites.len() as u64 + 1;
        site.id = id;
        self.sites.push(site);
        id
    }

    pub fn sites(&self) -> &[GeoSite] {
        &self.sites
    }

    /// Returns all sites within angular radius `max_angle_rad` of unit vector `dir`, sorted by
    /// ascending angular distance.
    pub fn query_within(&self, dir: [f64; 3], max_angle_rad: f64) -> Vec<(&GeoSite, f64)> {
        let min_cos = max_angle_rad.cos();
        let mut hits: Vec<(&GeoSite, f64)> = self
            .sites
            .iter()
            .filter_map(|s| {
                let dot =
                    (s.dir[0] * dir[0] + s.dir[1] * dir[1] + s.dir[2] * dir[2]).clamp(-1.0, 1.0);
                if dot >= min_cos {
                    Some((s, dot.acos()))
                } else {
                    None
                }
            })
            .collect();
        hits.sort_by(|a, b| a.1.total_cmp(&b.1));
        hits
    }

    pub fn write_json(&self, path: &Path) -> io::Result<()> {
        let data = serde_json::to_string_pretty(&self.sites)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(path, data)
    }

    pub fn read_json(path: &Path) -> io::Result<Self> {
        let data = fs::read_to_string(path)?;
        let sites: Vec<GeoSite> = serde_json::from_str(&data)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(Self { sites })
    }
}

/// Directory-backed `.dtplanet` archive.
pub struct PlanetArchive {
    root: PathBuf,
}

impl PlanetArchive {
    pub fn create(root: impl AsRef<Path>) -> io::Result<Self> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(root.join("layers"))?;
        Ok(Self { root })
    }

    pub fn open(root: impl AsRef<Path>) -> io::Result<Self> {
        let root = root.as_ref().to_path_buf();
        if !root.join("manifest.json").exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "missing manifest.json in planet archive",
            ));
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn write_manifest(&self, manifest: &PlanetManifest) -> io::Result<()> {
        let text = serde_json::to_string_pretty(manifest)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(self.root.join("manifest.json"), text)
    }

    pub fn read_manifest(&self) -> io::Result<PlanetManifest> {
        let text = fs::read_to_string(self.root.join("manifest.json"))?;
        let manifest: PlanetManifest = serde_json::from_str(&text)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if manifest.format_version != FORMAT_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "unsupported format version {} (expected {})",
                    manifest.format_version, FORMAT_VERSION
                ),
            ));
        }
        Ok(manifest)
    }

    pub fn write_layer(&self, name: &str, face_res: usize, data: &LayerData) -> io::Result<()> {
        write_layer(
            &self.root.join("layers").join(format!("{name}.dtl")),
            face_res,
            data,
        )
    }

    pub fn read_layer(&self, name: &str) -> io::Result<(usize, LayerData)> {
        read_layer(&self.root.join("layers").join(format!("{name}.dtl")))
    }

    pub fn write_events(&self, log: &EventLog) -> io::Result<()> {
        log.write_jsonl(&self.root.join("events.jsonl"))
    }

    pub fn read_events(&self) -> io::Result<EventLog> {
        EventLog::read_jsonl(&self.root.join("events.jsonl"))
    }

    pub fn write_sites(&self, registry: &SiteRegistry) -> io::Result<()> {
        registry.write_json(&self.root.join("sites.json"))
    }

    pub fn read_sites(&self) -> io::Result<SiteRegistry> {
        SiteRegistry::read_json(&self.root.join("sites.json"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_roundtrip_with_lz4_layers() {
        let dir = std::env::temp_dir().join(format!("dt_format_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let archive = PlanetArchive::create(&dir).unwrap();

        let manifest = PlanetManifest {
            format_version: FORMAT_VERSION,
            preset: "earthlike".into(),
            seed: 42,
            face_res: 8,
            radius_m: 6_371_000.0,
            gravity_m_s2: 9.81,
            simulated_myr: 500.0,
            regime: "mobile_lid".into(),
            land_fraction: 0.30,
            mean_temp_k: 288.0,
            min_elev_m: -9000.0,
            max_elev_m: 7800.0,
            sea_level_m: 0.0,
            layers: vec!["elevation_m".into(), "rock_id".into()],
            metadata: BTreeMap::new(),
        };
        archive.write_manifest(&manifest).unwrap();

        let n = 6 * 8 * 8;
        let elev: Vec<f32> = (0..n).map(|i| (i as f32) * 12.5 - 2000.0).collect();
        let rocks: Vec<u16> = (0..n).map(|i| (i % 62) as u16).collect();
        archive
            .write_layer("elevation_m", 8, &LayerData::F32(elev.clone()))
            .unwrap();
        archive
            .write_layer("rock_id", 8, &LayerData::U16(rocks.clone()))
            .unwrap();

        let mut log = EventLog::new();
        let ev_id = log.push(
            250.0,
            EventKind::Orogeny,
            [1.0, 0.0, 0.0],
            800.0,
            1.0,
            "Cordillera uplift",
        );
        archive.write_events(&log).unwrap();

        let mut sites = SiteRegistry::new();
        sites.add(GeoSite {
            id: 0,
            kind: SiteKind::Deposit,
            class_id: "porphyry_cu_mo_au".into(),
            name: "Cordillera Porphyry Belt".into(),
            dir: [1.0, 0.0, 0.0],
            elevation_m: 2400.0,
            depth_m: 450.0,
            radius_km: 12.0,
            tonnage_mt: 850.0,
            grade: 0.55,
            formed_myr: 245.0,
            host_rock: "granodiorite".into(),
            cause_event_ids: vec![ev_id],
        });
        archive.write_sites(&sites).unwrap();

        let opened = PlanetArchive::open(&dir).unwrap();
        let m2 = opened.read_manifest().unwrap();
        assert_eq!(m2.seed, 42);
        let (res, l_elev) = opened.read_layer("elevation_m").unwrap();
        assert_eq!(res, 8);
        assert_eq!(l_elev, LayerData::F32(elev));
        let (_, l_rock) = opened.read_layer("rock_id").unwrap();
        assert_eq!(l_rock, LayerData::U16(rocks));
        assert_eq!(opened.read_events().unwrap().events().len(), 1);
        let s2 = opened.read_sites().unwrap();
        assert_eq!(s2.query_within([1.0, 0.0, 0.0], 0.1).len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
