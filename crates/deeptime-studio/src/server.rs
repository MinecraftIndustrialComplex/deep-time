// SPDX-License-Identifier: MPL-2.0
//! Zero-external-dependency HTTP/1.1 + SSE live planetary workbench server matching `API.md`
//! and all 6 frontend integration requirements of `crates/deeptime-studio/web/`.

use crate::render::{
    SimKeyframe, base64_encode, dir_to_lat_lon_deg, koppen_name, lat_lon_deg_to_dir, layer_catalog,
    render_dynamics_png, render_heightmap_f32_bytes, render_keyframe_png, rock_hex_for_display,
};
use deeptime_core::mesh::{CubedSphere, cross3, dot3, norm3, normalize3};
use deeptime_core::{
    EarthValidationReport, FantasyFieldSpec, Impulse, LithologyCatalog, PlanetDynamics, PlanetSpec,
    PlanetWorld, RayonExecutor, SimSession,
};
use deeptime_synth::{HeightMapping, PlanetSynthesizer};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Serialize)]
pub struct ValidationScore {
    pub passed: usize,
    pub total: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
    pub preset: String,
    pub seed: u64,
    pub status: String,
    pub face_res: usize,
    pub cell_count: usize,
    pub simulated_myr: f64,
    pub duration_myr: f64,
    pub progress: f64,
    pub frame_count: usize,
    pub regime: String,
    pub land_fraction: f64,
    pub mean_temp_k: f64,
    pub min_elev_m: f32,
    pub max_elev_m: f32,
    pub wall_time_s: f64,
    pub validation_score: Option<ValidationScore>,
}

#[derive(Clone, Debug)]
struct SseEvent {
    event: String,
    data: String,
}

struct RunData {
    id: String,
    spec: PlanetSpec,
    mesh: Arc<CubedSphere>,
    catalog: Arc<LithologyCatalog>,
    status: String,
    simulated_myr: f64,
    wall_time_s: f64,
    frames: Vec<Arc<SimKeyframe>>,
    world: Option<Arc<PlanetWorld>>,
    dynamics: Option<PlanetDynamics>,
    validation: Option<EarthValidationReport>,
    png_cache: HashMap<(usize, String, u32, u32), Vec<u8>>,
    subscribers: Vec<mpsc::Sender<SseEvent>>,
}

struct RunHandle {
    data: RwLock<RunData>,
    paused: AtomicBool,
    cancelled: AtomicBool,
}

impl RunHandle {
    fn summary(&self) -> RunSummary {
        let d = self.data.read().unwrap();
        let last = d.frames.last();
        let validation_score = d.validation.as_ref().map(|v| ValidationScore {
            passed: v.passed,
            total: v.total,
        });
        RunSummary {
            id: d.id.clone(),
            preset: d.spec.preset.clone(),
            seed: d.spec.seed,
            status: d.status.clone(),
            face_res: d.mesh.face_res,
            cell_count: d.mesh.cell_count,
            simulated_myr: d.simulated_myr,
            duration_myr: d.spec.duration_myr,
            progress: (d.simulated_myr / d.spec.duration_myr.max(1e-6)).clamp(0.0, 1.0),
            frame_count: d.frames.len(),
            regime: last
                .map(|f| f.regime.clone())
                .unwrap_or_else(|| "mobile_lid".into()),
            land_fraction: last.map(|f| f.land_fraction).unwrap_or(0.0),
            mean_temp_k: last.map(|f| f.mean_temp_k).unwrap_or(288.0),
            min_elev_m: last.map(|f| f.min_elev_m).unwrap_or(0.0),
            max_elev_m: last.map(|f| f.max_elev_m).unwrap_or(0.0),
            wall_time_s: d.wall_time_s,
            validation_score,
        }
    }

    fn dynamics_json(&self) -> Value {
        let d = self.data.read().unwrap();
        if let Some(dyn_s) = &d.dynamics {
            let south_ice = compute_south_sea_ice_frac(dyn_s);
            json!({
                "available": true,
                "day_of_year": dyn_s.day_of_year,
                "total_days": dyn_s.total_days,
                "epoch": dyn_s.epoch,
                "solar_flux_mult": dyn_s.solar_flux_mult,
                "aerosol_tau": dyn_s.aerosol_tau,
                "global_mean_temp_k": dyn_s.global_mean_temp_k(),
                "north_sea_ice_pct": dyn_s.north_sea_ice_area_fraction() * 100.0,
                "south_sea_ice_pct": south_ice * 100.0,
                "active_tracers": dyn_s.tracers.iter().map(|t| t.spec.id.clone()).collect::<Vec<_>>(),
            })
        } else {
            json!({
                "available": false,
                "day_of_year": 0.0,
                "total_days": 0.0,
                "epoch": 0,
                "solar_flux_mult": 1.0,
                "aerosol_tau": 0.0,
                "global_mean_temp_k": 288.0,
                "north_sea_ice_pct": 0.0,
                "south_sea_ice_pct": 0.0,
                "active_tracers": [],
            })
        }
    }

    fn broadcast(&self, event: &str, payload: &Value) {
        let msg = SseEvent {
            event: event.to_string(),
            data: serde_json::to_string(payload).unwrap_or_else(|_| "{}".into()),
        };
        let mut d = self.data.write().unwrap();
        d.subscribers.retain(|tx| tx.send(msg.clone()).is_ok());
    }
}

fn compute_south_sea_ice_frac(dyn_s: &PlanetDynamics) -> f64 {
    let mut ice = 0.0;
    let mut total = 0.0;
    for i in 0..dyn_s.mesh.cell_count {
        if dyn_s.mesh.lat[i] < 0.0 {
            if dyn_s.sea_ice_m[i] > 0.1 {
                ice += dyn_s.mesh.area_unit[i];
            }
            total += dyn_s.mesh.area_unit[i];
        }
    }
    if total > 0.0 { ice / total } else { 0.0 }
}

fn capture_keyframe(session: &SimSession, frame_idx: usize) -> Arc<SimKeyframe> {
    let n = session.mesh.cell_count;
    let min_elev_m = session
        .surface
        .elevation_m
        .iter()
        .copied()
        .fold(f32::INFINITY, f32::min);
    let max_elev_m = session
        .surface
        .elevation_m
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    let plate_speed_cm_yr: Vec<f32> = session
        .lithosphere
        .vel_m_yr
        .iter()
        .map(|v| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt() * 100.0)
        .collect();
    let fantasy_intensity = session
        .lithosphere
        .fantasy_fields
        .first()
        .cloned()
        .unwrap_or_else(|| vec![0.0; n]);
    Arc::new(SimKeyframe {
        frame_idx,
        time_myr: session.time_myr,
        regime: session.mantle.regime.as_str().to_string(),
        land_fraction: session.surface.land_fraction(&session.mesh),
        mean_temp_k: session.climate.mean_temp_k,
        min_elev_m,
        max_elev_m,
        sea_level_m: session.surface.sea_level_m,
        elevation_m: session.surface.elevation_m.clone(),
        water_depth_m: session.surface.water_depth_m.clone(),
        h_felsic_m: session.lithosphere.h_felsic_m.clone(),
        h_mafic_m: session.lithosphere.h_mafic_m.clone(),
        h_sed_m: session.lithosphere.h_sed_m.clone(),
        crust_age_myr: session.lithosphere.crust_age_myr.clone(),
        strain_rate_per_myr: session.lithosphere.strain_rate_per_myr.clone(),
        div_per_myr: session.lithosphere.div_per_myr.clone(),
        plate_id: session.lithosphere.plate_id.clone(),
        vel_m_yr: session.lithosphere.vel_m_yr.clone(),
        plate_speed_cm_yr,
        temp_mean_k: session.climate.temp_mean_k.clone(),
        temp_summer_k: session.climate.temp_summer_k.clone(),
        temp_winter_k: session.climate.temp_winter_k.clone(),
        precip_m_yr: session.climate.precip_m_yr.clone(),
        discharge_m3_s: session.surface.discharge_m3_s.clone(),
        koppen: session.climate.koppen.clone(),
        surface_rock_id: session.surface.surface_rock_id.clone(),
        fantasy_intensity,
    })
}

pub struct StudioServer {
    web_dir: PathBuf,
    runs: RwLock<HashMap<String, Arc<RunHandle>>>,
    run_order: Mutex<Vec<String>>,
    next_id: AtomicU64,
}

#[derive(Deserialize, Default)]
struct CreateRunRequest {
    preset: Option<String>,
    seed: Option<u64>,
    face_res: Option<usize>,
    duration_myr: Option<f64>,
    dt_myr: Option<f64>,
    radius_km: Option<f64>,
    gravity_m_s2: Option<f64>,
    obliquity_deg: Option<f64>,
    solar_constant_w_m2: Option<f64>,
    water_inventory_m: Option<f64>,
    yield_stress_mpa: Option<f64>,
    initial_felsic_fraction: Option<f64>,
    impact_flux_scale: Option<f64>,
    fantasy_enabled: Option<bool>,
    fantasy_density_offset: Option<f32>,
}

impl StudioServer {
    pub fn new(web_dir: impl Into<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            web_dir: web_dir.into(),
            runs: RwLock::new(HashMap::new()),
            run_order: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(1),
        })
    }

    pub fn start_run(&self, spec: PlanetSpec) -> String {
        let num = self.next_id.fetch_add(1, Ordering::Relaxed);
        let id = format!("run-{num}");
        let mesh = Arc::new(CubedSphere::new(spec.face_res));
        let catalog = Arc::new(LithologyCatalog::earthlike_default());

        let handle = Arc::new(RunHandle {
            data: RwLock::new(RunData {
                id: id.clone(),
                spec: spec.clone(),
                mesh,
                catalog,
                status: "running".into(),
                simulated_myr: 0.0,
                wall_time_s: 0.0,
                frames: Vec::new(),
                world: None,
                dynamics: None,
                validation: None,
                png_cache: HashMap::new(),
                subscribers: Vec::new(),
            }),
            paused: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
        });

        self.runs
            .write()
            .unwrap()
            .insert(id.clone(), handle.clone());
        self.run_order.lock().unwrap().insert(0, id.clone());
        spawn_run_worker(handle, spec);
        id
    }

    pub fn bind_and_serve(self: Arc<Self>, addr: SocketAddr) -> io::Result<()> {
        let listener = TcpListener::bind(addr)?;
        eprintln!(
            "Deep Time V2 Studio listening on http://{} (web dir: {})",
            listener.local_addr()?,
            self.web_dir.display()
        );
        self.serve_listener(listener)
    }

    pub fn serve_listener(self: Arc<Self>, listener: TcpListener) -> io::Result<()> {
        for stream in listener.incoming() {
            match stream {
                Ok(s) => {
                    let srv = self.clone();
                    thread::spawn(move || {
                        let _ = srv.handle_connection(s);
                    });
                }
                Err(e) => {
                    eprintln!("accept error: {e}");
                }
            }
        }
        Ok(())
    }

    fn handle_connection(&self, mut stream: TcpStream) -> io::Result<()> {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut request_line = String::new();
        if reader.read_line(&mut request_line)? == 0 {
            return Ok(());
        }
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("GET").to_string();
        let raw_target = parts.next().unwrap_or("/").to_string();

        let mut content_len = 0usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':')
                && k.eq_ignore_ascii_case("content-length")
            {
                content_len = v.trim().parse().unwrap_or(0).min(4 * 1024 * 1024);
            }
        }

        let mut body = vec![0u8; content_len];
        if content_len > 0 {
            reader.read_exact(&mut body)?;
        }

        let (path, query_str) = match raw_target.split_once('?') {
            Some((p, q)) => (p.to_string(), q.to_string()),
            None => (raw_target, String::new()),
        };
        let query = parse_query(&query_str);

        if method == "OPTIONS" {
            return write_response(&mut stream, 204, "text/plain", &[]);
        }

        let segs: Vec<&str> = path
            .trim_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        if method == "GET"
            && segs.len() == 4
            && segs[0] == "api"
            && segs[1] == "runs"
            && segs[3] == "stream"
        {
            return self.handle_sse(&mut stream, segs[2]);
        }

        let resp = self.route(&method, &path, &segs, &query, &body);
        write_response(&mut stream, resp.status, resp.content_type, &resp.body)
    }

    fn handle_sse(&self, stream: &mut TcpStream, run_id: &str) -> io::Result<()> {
        let Some(run) = self.runs.read().unwrap().get(run_id).cloned() else {
            return write_response(
                stream,
                404,
                "application/json; charset=utf-8",
                br#"{"error":"run not found"}"#,
            );
        };
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
        let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\nAccess-Control-Allow-Origin: *\r\n\r\n";
        stream.write_all(header.as_bytes())?;
        stream.flush()?;

        let (tx, rx) = mpsc::channel::<SseEvent>();
        {
            let mut d = run.data.write().unwrap();
            d.subscribers.push(tx);
        }

        // Keep the stream open for completed runs too (so live `dynamics` events flow cleanly).
        stream.write_all(b": connected\n\n")?;
        stream.flush()?;

        loop {
            match rx.recv_timeout(Duration::from_secs(15)) {
                Ok(ev) => {
                    let chunk = format!("event: {}\ndata: {}\n\n", ev.event, ev.data);
                    if stream.write_all(chunk.as_bytes()).is_err() || stream.flush().is_err() {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if stream.write_all(b": keepalive\n\n").is_err() || stream.flush().is_err() {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        Ok(())
    }

    fn route(
        &self,
        method: &str,
        path: &str,
        segs: &[&str],
        query: &HashMap<String, String>,
        body: &[u8],
    ) -> HttpResp {
        if !path.starts_with("/api/") && path != "/api" {
            return self.serve_static(path);
        }

        match (method, segs) {
            ("GET", ["api", "presets"]) => HttpResp::json(200, &presets_json()),
            ("GET", ["api", "runs"]) => {
                let order = self.run_order.lock().unwrap().clone();
                let map = self.runs.read().unwrap();
                let list: Vec<RunSummary> = order
                    .iter()
                    .filter_map(|id| map.get(id).map(|h| h.summary()))
                    .collect();
                HttpResp::json(200, &json!({ "runs": list }))
            }
            ("POST", ["api", "runs"]) => self.api_create_run(body),
            ("GET", ["api", "runs", id]) => self.api_get_run(id),
            ("DELETE", ["api", "runs", id]) => {
                if let Some(h) = self.runs.write().unwrap().remove(*id) {
                    h.cancelled.store(true, Ordering::Relaxed);
                    self.run_order.lock().unwrap().retain(|x| x != id);
                    HttpResp::json(200, &json!({ "deleted": true }))
                } else {
                    HttpResp::err(404, "run not found")
                }
            }
            ("POST", ["api", "runs", id, "pause"]) => {
                let Some(run) = self.runs.read().unwrap().get(*id).cloned() else {
                    return HttpResp::err(404, "run not found");
                };
                run.paused.store(true, Ordering::Relaxed);
                let mut d = run.data.write().unwrap();
                if d.status == "running" {
                    d.status = "paused".into();
                }
                HttpResp::json(200, &json!({ "status": d.status }))
            }
            ("POST", ["api", "runs", id, "resume"]) => {
                let Some(run) = self.runs.read().unwrap().get(*id).cloned() else {
                    return HttpResp::err(404, "run not found");
                };
                run.paused.store(false, Ordering::Relaxed);
                let mut d = run.data.write().unwrap();
                if d.status == "paused" {
                    d.status = "running".into();
                }
                HttpResp::json(200, &json!({ "status": d.status }))
            }
            ("POST", ["api", "runs", id, "cancel"]) => {
                let Some(run) = self.runs.read().unwrap().get(*id).cloned() else {
                    return HttpResp::err(404, "run not found");
                };
                run.cancelled.store(true, Ordering::Relaxed);
                HttpResp::json(200, &json!({ "status": "cancelled" }))
            }
            ("GET", ["api", "runs", id, "frames", frame_str, "layer", layer_png]) => {
                let layer = layer_png.strip_suffix(".png").unwrap_or(layer_png);
                self.api_frame_layer_png(id, frame_str, layer, query)
            }
            ("GET", ["api", "runs", id, "frames", frame_str, "heightmap.bin"]) => {
                self.api_frame_heightmap(id, frame_str, query)
            }
            ("GET", ["api", "runs", id, "frames", frame_str, "vectors"]) => {
                self.api_frame_vectors(id, frame_str, query)
            }
            ("GET", ["api", "runs", id, "dynamics", "layer", layer_png]) => {
                let layer = layer_png.strip_suffix(".png").unwrap_or(layer_png);
                self.api_dynamics_layer_png(id, layer, query)
            }
            ("GET", ["api", "runs", id, "inspect"]) => self.api_inspect(id, query),
            ("GET", ["api", "runs", id, "terrain"]) => self.api_terrain(id, query),
            ("GET", ["api", "runs", id, "landmarks"]) => self.api_landmarks(id),
            ("GET", ["api", "runs", id, "section"]) => self.api_section(id, query),
            ("GET", ["api", "runs", id, "sites"]) => self.api_sites(id),
            ("GET", ["api", "runs", id, "events"]) => self.api_events(id),
            ("POST", ["api", "runs", id, "dynamics", "step"]) => self.api_dynamics_step(id, body),
            ("POST", ["api", "runs", id, "dynamics", "impulse"]) => {
                self.api_dynamics_impulse(id, body)
            }
            ("POST", ["api", "runs", id, "dynamics", "reset"]) => self.api_dynamics_reset(id),
            _ => HttpResp::err(404, "endpoint not found"),
        }
    }

    fn serve_static(&self, path: &str) -> HttpResp {
        let rel = if path == "/" || path.is_empty() {
            "index.html"
        } else {
            path.trim_start_matches('/')
        };
        if rel.contains("..") || rel.starts_with('/') {
            return HttpResp::err(403, "forbidden path");
        }
        let full = self.web_dir.join(rel);
        match fs::read(&full) {
            Ok(bytes) => HttpResp {
                status: 200,
                content_type: mime_for_path(&full),
                body: bytes,
            },
            Err(_) => HttpResp::err(404, "file not found"),
        }
    }

    fn api_create_run(&self, body: &[u8]) -> HttpResp {
        let req: CreateRunRequest = if body.is_empty() {
            CreateRunRequest::default()
        } else {
            match serde_json::from_slice(body) {
                Ok(r) => r,
                Err(e) => return HttpResp::err(400, &format!("invalid JSON: {e}")),
            }
        };

        let preset_name = req.preset.unwrap_or_else(|| "earthlike".into());
        let seed = req.seed.unwrap_or(42);
        let Some(mut spec) = PlanetSpec::by_name(&preset_name, seed) else {
            return HttpResp::err(400, &format!("unknown preset '{preset_name}'"));
        };
        if let Some(res) = req.face_res {
            spec.face_res = res.clamp(8, 64);
        }
        if let Some(myr) = req.duration_myr {
            spec.duration_myr = myr.clamp(10.0, 2000.0);
        }
        if let Some(dt) = req.dt_myr {
            spec.dt_myr = dt.clamp(0.5, 20.0);
        }
        if let Some(r_km) = req.radius_km {
            spec.radius_m = (r_km * 1000.0).clamp(500_000.0, 20_000_000.0);
        }
        if let Some(g) = req.gravity_m_s2 {
            spec.gravity_m_s2 = g.clamp(0.5, 35.0);
        }
        if let Some(ob) = req.obliquity_deg {
            spec.obliquity_deg = ob.clamp(0.0, 90.0);
        }
        if let Some(s0) = req.solar_constant_w_m2 {
            spec.solar_constant_w_m2 = s0.clamp(10.0, 5000.0);
        }
        if let Some(w) = req.water_inventory_m {
            spec.water_inventory_m = w.clamp(0.0, 150_000.0);
        }
        if let Some(ys) = req.yield_stress_mpa {
            spec.yield_stress_mpa = ys.clamp(10.0, 300.0);
        }
        if let Some(ff) = req.initial_felsic_fraction {
            spec.initial_felsic_fraction = ff.clamp(0.0, 0.75);
        }
        if let Some(imp) = req.impact_flux_scale {
            spec.impact_flux_scale = imp.clamp(0.0, 30.0);
        }
        if let Some(true) = req.fantasy_enabled
            && spec.fantasy_fields.is_empty()
        {
            spec.fantasy_fields.push(FantasyFieldSpec {
                id: "aether_buoyancy".into(),
                name: "Aether Levitation Veins".into(),
                density_offset_kg_m3: req.fantasy_density_offset.unwrap_or(-420.0),
                heat_flux_w_m2: 0.04,
                erodibility_mult: 0.35,
                wavelength_km: 1400.0,
                amplitude: 1.0,
            });
        } else if let Some(false) = req.fantasy_enabled {
            spec.fantasy_fields.clear();
        }

        let id = self.start_run(spec);
        HttpResp::json(201, &json!({ "id": id, "status": "running" }))
    }

    fn api_get_run(&self, id: &str) -> HttpResp {
        let Some(run) = self.runs.read().unwrap().get(id).cloned() else {
            return HttpResp::err(404, "run not found");
        };
        let summary = run.summary();
        let dynamics = run.dynamics_json();
        let d = run.data.read().unwrap();
        let manifest = d.world.as_ref().map(|w| w.manifest());
        let frames: Vec<Value> = d
            .frames
            .iter()
            .map(|f| {
                json!({
                    "frame_idx": f.frame_idx,
                    "time_myr": f.time_myr,
                    "regime": f.regime,
                    "land_fraction": f.land_fraction,
                    "mean_temp_k": f.mean_temp_k,
                    "min_elev_m": f.min_elev_m,
                    "max_elev_m": f.max_elev_m,
                })
            })
            .collect();
        HttpResp::json(
            200,
            &json!({
                "summary": summary,
                "manifest": manifest,
                "validation": d.validation,
                "frames": frames,
                "layers": layer_catalog(),
                "dynamics": dynamics,
            }),
        )
    }

    fn resolve_frame(d: &RunData, frame_str: &str) -> Option<Arc<SimKeyframe>> {
        if d.frames.is_empty() {
            return None;
        }
        if frame_str == "latest" {
            return d.frames.last().cloned();
        }
        let idx: usize = frame_str.parse().ok()?;
        d.frames.get(idx).cloned()
    }

    fn api_frame_layer_png(
        &self,
        id: &str,
        frame_str: &str,
        layer: &str,
        query: &HashMap<String, String>,
    ) -> HttpResp {
        let Some(run) = self.runs.read().unwrap().get(id).cloned() else {
            return HttpResp::err(404, "run not found");
        };
        let w = query
            .get("w")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1024)
            .clamp(128, 2048);
        let h = query
            .get("h")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(w / 2)
            .clamp(64, 1024);

        let (frame, mesh, catalog, cache_key) = {
            let d = run.data.read().unwrap();
            let Some(f) = Self::resolve_frame(&d, frame_str) else {
                return HttpResp::err(404, "frame not ready");
            };
            let key = (f.frame_idx, layer.to_string(), w, h);
            if let Some(cached) = d.png_cache.get(&key) {
                return HttpResp {
                    status: 200,
                    content_type: "image/png",
                    body: cached.clone(),
                };
            }
            (f, d.mesh.clone(), d.catalog.clone(), key)
        };

        let Some(png_bytes) = render_keyframe_png(&mesh, &catalog, &frame, layer, w, h) else {
            return HttpResp::err(404, &format!("unknown layer '{layer}'"));
        };
        {
            let mut d = run.data.write().unwrap();
            if d.png_cache.len() > 256 {
                d.png_cache.clear();
            }
            d.png_cache.insert(cache_key, png_bytes.clone());
        }
        HttpResp {
            status: 200,
            content_type: "image/png",
            body: png_bytes,
        }
    }

    fn api_frame_heightmap(
        &self,
        id: &str,
        frame_str: &str,
        query: &HashMap<String, String>,
    ) -> HttpResp {
        let Some(run) = self.runs.read().unwrap().get(id).cloned() else {
            return HttpResp::err(404, "run not found");
        };
        let w = query
            .get("w")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(256)
            .clamp(64, 1024);
        let h = query
            .get("h")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(w / 2)
            .clamp(32, 512);
        let (frame, mesh) = {
            let d = run.data.read().unwrap();
            let Some(f) = Self::resolve_frame(&d, frame_str) else {
                return HttpResp::err(404, "frame not ready");
            };
            (f, d.mesh.clone())
        };
        HttpResp {
            status: 200,
            content_type: "application/octet-stream",
            body: render_heightmap_f32_bytes(&mesh, &frame, w, h),
        }
    }

    fn api_dynamics_layer_png(
        &self,
        id: &str,
        layer: &str,
        query: &HashMap<String, String>,
    ) -> HttpResp {
        let Some(run) = self.runs.read().unwrap().get(id).cloned() else {
            return HttpResp::err(404, "run not found");
        };
        let w = query
            .get("w")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1024)
            .clamp(128, 2048);
        let h = query
            .get("h")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(w / 2)
            .clamp(64, 1024);

        let d = run.data.read().unwrap();
        let Some(dyn_s) = &d.dynamics else {
            return HttpResp::err(400, "dynamics available after run completes");
        };
        let Some(frame) = d.frames.last() else {
            return HttpResp::err(404, "no frames");
        };
        let Some(png_bytes) = render_dynamics_png(&d.mesh, frame, dyn_s, layer, w, h) else {
            return HttpResp::err(404, &format!("unknown dynamics layer '{layer}'"));
        };
        HttpResp {
            status: 200,
            content_type: "image/png",
            body: png_bytes,
        }
    }

    fn api_inspect(&self, id: &str, query: &HashMap<String, String>) -> HttpResp {
        let Some(run) = self.runs.read().unwrap().get(id).cloned() else {
            return HttpResp::err(404, "run not found");
        };
        let lat = query
            .get("lat")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0)
            .clamp(-89.99, 89.99);
        let lon = query
            .get("lon")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0)
            .clamp(-180.0, 180.0);
        let frame_str = query.get("frame").map(String::as_str).unwrap_or("latest");
        let dir = lat_lon_deg_to_dir(lat, lon);

        let d = run.data.read().unwrap();
        let Some(frame) = Self::resolve_frame(&d, frame_str) else {
            return HttpResp::err(404, "frame not ready");
        };
        let cell = d.mesh.locate(dir);
        let elev = d.mesh.sample_f32(&frame.elevation_m, dir);
        let mapping = HeightMapping::minecraft_tall();
        let tall_mc_y = mapping.elev_m_to_y(elev).round() as i32;
        let rock = d.catalog.get(frame.surface_rock_id[cell]);
        let koppen = frame.koppen[cell];

        let strata: Vec<Value> = d
            .world
            .as_ref()
            .map(|w| {
                w.surface.strata[cell]
                    .layers
                    .iter()
                    .map(|l| {
                        json!({
                            "rock": d.catalog.get(l.rock_id).id,
                            "thickness_m": l.thickness_m,
                            "deposited_myr": l.deposited_myr,
                            "peak_temp_k": l.peak_temp_k,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let (live_temp_k, snow_depth_m, sea_ice_m, fallout_dep) = if let Some(dyn_s) = &d.dynamics {
            let f_dep = dyn_s
                .tracers
                .first()
                .map(|t| dyn_s.mesh.sample_f32(&t.deposited, dir))
                .unwrap_or(0.0);
            (
                dyn_s.mesh.sample_f32(&dyn_s.temp_k, dir),
                dyn_s.mesh.sample_f32(&dyn_s.snow_depth_m, dir),
                dyn_s.mesh.sample_f32(&dyn_s.sea_ice_m, dir),
                f_dep,
            )
        } else {
            (frame.temp_mean_k[cell], 0.0, 0.0, 0.0)
        };

        let nearest_sites: Vec<Value> = d
            .world
            .as_ref()
            .map(|w| {
                w.sites
                    .query_within(dir, 0.45)
                    .into_iter()
                    .take(5)
                    .map(|(s, ang)| {
                        json!({
                            "id": s.id,
                            "name": s.name,
                            "class_id": s.class_id,
                            "distance_km": ang * d.spec.radius_m * 1e-3,
                            "tonnage_mt": s.tonnage_mt,
                            "grade": s.grade,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let hf = frame.h_felsic_m[cell];
        let hm = frame.h_mafic_m[cell];
        let hs = frame.h_sed_m[cell];

        HttpResp::json(
            200,
            &json!({
                "lat": lat,
                "lon": lon,
                "frame_idx": frame.frame_idx,
                "time_myr": frame.time_myr,
                "elevation_m": elev,
                "water_depth_m": frame.water_depth_m[cell],
                "tall_mc_y": tall_mc_y,
                "crust_km": (hf + hm + hs) * 1e-3,
                "h_felsic_m": hf,
                "h_mafic_m": hm,
                "h_sed_m": hs,
                "crust_age_myr": frame.crust_age_myr[cell],
                "plate_id": frame.plate_id[cell],
                "div_per_myr": frame.div_per_myr[cell],
                "plate_speed_cm_yr": frame.plate_speed_cm_yr[cell],
                "strain_rate_per_myr": frame.strain_rate_per_myr[cell],
                "temp_mean_k": frame.temp_mean_k[cell],
                "temp_summer_k": frame.temp_summer_k[cell],
                "temp_winter_k": frame.temp_winter_k[cell],
                "precip_m_yr": frame.precip_m_yr[cell],
                "discharge_m3_s": frame.discharge_m3_s[cell],
                "koppen_code": koppen,
                "koppen_name": koppen_name(koppen),
                "surface_rock": rock.id,
                "surface_rock_family": rock.family,
                "strata": strata,
                "live_temp_k": live_temp_k,
                "snow_depth_m": snow_depth_m,
                "sea_ice_m": sea_ice_m,
                "fallout_dep": fallout_dep,
                "nearest_sites": nearest_sites,
            }),
        )
    }

    fn api_frame_vectors(
        &self,
        id: &str,
        frame_str: &str,
        query: &HashMap<String, String>,
    ) -> HttpResp {
        let Some(run) = self.runs.read().unwrap().get(id).cloned() else {
            return HttpResp::err(404, "run not found");
        };
        let count = query
            .get("count")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(180)
            .clamp(32, 480);

        let d = run.data.read().unwrap();
        let Some(frame) = Self::resolve_frame(&d, frame_str) else {
            return HttpResp::err(404, "frame not ready");
        };

        let golden = std::f64::consts::PI * (3.0 - 5.0_f64.sqrt());
        let mut vectors = Vec::with_capacity(count);
        for k in 0..count {
            let y = 1.0 - (2.0 * (k as f64 + 0.5) / count as f64);
            let r = (1.0 - y * y).max(0.0).sqrt();
            let theta = golden * k as f64;
            let dir = normalize3([r * theta.cos(), y, r * theta.sin()]);
            let (lat, lon) = dir_to_lat_lon_deg(dir);
            let cell = d.mesh.locate(dir);
            let v = frame.vel_m_yr[cell];
            let v3 = [v[0] as f64, v[1] as f64, v[2] as f64];
            let ve_cm_yr = dot3(v3, d.mesh.east[cell]) * 100.0;
            let vn_cm_yr = dot3(v3, d.mesh.north[cell]) * 100.0;
            let speed_cm_yr = (ve_cm_yr * ve_cm_yr + vn_cm_yr * vn_cm_yr).sqrt();
            vectors.push(json!({
                "lat": lat,
                "lon": lon,
                "ve_cm_yr": ve_cm_yr,
                "vn_cm_yr": vn_cm_yr,
                "speed_cm_yr": speed_cm_yr,
                "plate_id": frame.plate_id[cell],
                "div_per_myr": frame.div_per_myr[cell],
                "is_land": frame.elevation_m[cell] > 0.0,
            }));
        }

        HttpResp::json(
            200,
            &json!({
                "frame_idx": frame.frame_idx,
                "time_myr": frame.time_myr,
                "vectors": vectors,
            }),
        )
    }

    fn api_landmarks(&self, id: &str) -> HttpResp {
        let Some(run) = self.runs.read().unwrap().get(id).cloned() else {
            return HttpResp::err(404, "run not found");
        };
        let d = run.data.read().unwrap();
        let Some(frame) = d.frames.last() else {
            return HttpResp::err(404, "no frames");
        };
        let mapping = HeightMapping::minecraft_tall();
        let n = d.mesh.cell_count;
        let mut landmarks: Vec<Value> = Vec::new();
        let mut push_lm = |lm_id: &str,
                           title: &str,
                           category: &str,
                           subtitle: String,
                           cell: usize,
                           size_blocks: u32| {
            let (lat, lon) = dir_to_lat_lon_deg(d.mesh.pos[cell]);
            let elev = frame.elevation_m[cell];
            landmarks.push(json!({
                "id": lm_id,
                "title": title,
                "category": category,
                "subtitle": subtitle,
                "lat": lat,
                "lon": lon,
                "elev_m": elev,
                "mc_y": mapping.elev_m_to_y(elev).round() as i32,
                "size_blocks": size_blocks,
            }));
        };

        // 1. Highest Alpine Massif
        if let Some((idx, &h)) = frame
            .elevation_m
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
        {
            let mc_y = mapping.elev_m_to_y(h).round() as i32;
            push_lm(
                "alpine_peak",
                "Highest Alpine Peak",
                "orogeny",
                format!("+{h:.0} m · Y={mc_y} collisional massif"),
                idx,
                1024,
            );
        }

        // 2. Active Tectonic Collision / Subduction Coast (high relief near shoreline)
        let mut best_coast = None;
        let mut best_coast_score = -1.0f32;
        for i in 0..n {
            let e = frame.elevation_m[i];
            if e > 500.0 {
                let mut min_nb = e;
                for k in 0..4 {
                    min_nb = min_nb.min(frame.elevation_m[d.mesh.nbr4[i][k]]);
                }
                if min_nb < -200.0 {
                    let score = (e - min_nb) + (-frame.div_per_myr[i]).max(0.0) * 15_000.0;
                    if score > best_coast_score {
                        best_coast_score = score;
                        best_coast = Some(i);
                    }
                }
            }
        }
        if let Some(idx) = best_coast {
            push_lm(
                "subduction_coast",
                "Subduction Coast & Cliffs",
                "tectonics",
                format!(
                    "+{:.0} m coastal range plunging to trench",
                    frame.elevation_m[idx]
                ),
                idx,
                1024,
            );
        }

        // 3. Great River Canyon / Valley
        if let Some((idx, &q)) = frame
            .discharge_m3_s
            .iter()
            .enumerate()
            .filter(|&(i, _)| frame.elevation_m[i] > 120.0)
            .max_by(|a, b| a.1.total_cmp(b.1))
            && q > 500.0
        {
            push_lm(
                "river_valley",
                "Great River Canyon",
                "hydrology",
                format!("{:.0} m³/s river at +{:.0} m", q, frame.elevation_m[idx]),
                idx,
                1024,
            );
        }

        // 4. Sedimentary Mesas & Terraced Plateau
        if let Some((idx, &hs)) = frame
            .h_sed_m
            .iter()
            .enumerate()
            .filter(|&(i, _)| frame.elevation_m[i] > 250.0 && frame.elevation_m[i] < 2400.0)
            .max_by(|a, b| a.1.total_cmp(b.1))
            && hs > 300.0
        {
            let rock = &d.catalog.get(frame.surface_rock_id[idx]).id;
            push_lm(
                "sedimentary_mesa",
                "Layered Mesa & Terraces",
                "strata",
                format!("{rock} strata ({:.1} km thick)", hs * 1e-3),
                idx,
                512,
            );
        }

        // 5. Polar Glacier / Fjord Coast
        if let Some((idx, _)) = frame
            .elevation_m
            .iter()
            .enumerate()
            .filter(|&(i, &e)| e > 150.0 && frame.temp_mean_k[i] < 274.0)
            .max_by(|&(i, &a), &(j, &b)| {
                let sa = a + d.mesh.lat[i].abs() as f32 * 1200.0;
                let sb = b + d.mesh.lat[j].abs() as f32 * 1200.0;
                sa.total_cmp(&sb)
            })
        {
            push_lm(
                "polar_fjord",
                "Glacial Peaks & Fjord",
                "climate",
                format!(
                    "{:.0} °C · +{:.0} m alpine glacier",
                    frame.temp_mean_k[idx] - 273.15,
                    frame.elevation_m[idx]
                ),
                idx,
                1024,
            );
        }

        // 6. Top Mineral Deposit Site
        if let Some(w) = &d.world
            && let Some(site) = w
                .sites
                .sites()
                .iter()
                .filter(|s| s.elevation_m > 20.0)
                .max_by(|a, b| a.tonnage_mt.total_cmp(&b.tonnage_mt))
        {
            let idx = d.mesh.locate(site.dir);
            push_lm(
                "mineral_deposit",
                &site.name,
                "mineral",
                format!("{:.0} Mt in {}", site.tonnage_mt, site.host_rock),
                idx,
                512,
            );
        }

        // 7. Fantasy Aether Spire (if enabled)
        if let Some((idx, &fv)) = frame
            .fantasy_intensity
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            && fv > 0.25
        {
            push_lm(
                "fantasy_spire",
                "Aether Crystal Spire",
                "fantasy",
                format!("Aether intensity {fv:.2} · buoyant peak"),
                idx,
                1024,
            );
        }

        HttpResp::json(200, &json!({ "landmarks": landmarks }))
    }

    fn api_terrain(&self, id: &str, query: &HashMap<String, String>) -> HttpResp {
        let Some(run) = self.runs.read().unwrap().get(id).cloned() else {
            return HttpResp::err(404, "run not found");
        };
        let lat = query
            .get("lat")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0)
            .clamp(-88.0, 88.0);
        let lon = query
            .get("lon")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0)
            .clamp(-180.0, 180.0);
        let size_blocks = query
            .get("size_blocks")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(1024.0)
            .clamp(128.0, 8192.0);
        let res = query
            .get("res")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(128)
            .clamp(32, 192);
        let include_cutaway = query.get("cutaway").map(|s| s != "0").unwrap_or(true);
        // 196,608-block planetary circumference (~203 m/block) gives realistic Alpine/Distant-Horizons
        // horizontal-to-vertical aspect ratios: 1024 blocks spans ~208 km (full mountain massif + coast),
        // 256 blocks spans ~52 km (walkable valleys, cliffs, rivers, beaches) with ZERO spiky compression!
        let circumference_blocks = 196_608.0_f64;

        let d = run.data.read().unwrap();
        let Some(frame) = d.frames.last() else {
            return HttpResp::err(404, "no frames");
        };

        let center_dir = lat_lon_deg_to_dir(lat, lon);
        // Orthonormal local tangent frame (east, north) at (lat, lon)
        let mut east = [-center_dir[2], 0.0, center_dir[0]];
        if norm3(east) < 1e-8 {
            east = [1.0, 0.0, 0.0];
        } else {
            east = normalize3(east);
        }
        let mut north = normalize3(cross3(center_dir, east));
        if north[1] < 0.0 {
            north = [-north[0], -north[1], -north[2]];
        }
        east = normalize3(cross3(north, center_dir));

        let mapping = HeightMapping::minecraft_tall();
        // Exact physical sample spacing in meters so `deeptime-synth` band-limits every noise octave cleanly!
        let span_rad = (size_blocks / circumference_blocks) * 2.0 * std::f64::consts::PI;
        let sample_step_rad = span_rad / (res as f64 - 1.0).max(1.0);
        let detail_m = sample_step_rad * d.spec.radius_m;

        let n_cells = res * res;
        let mut heights_y_bytes = Vec::with_capacity(n_cells * 4);
        let mut ocean_floor_bytes = Vec::with_capacity(n_cells * 4);
        let mut rock_u8 = vec![0u8; n_cells];
        let mut koppen_u8 = vec![0u8; n_cells];
        let mut flags_u8 = vec![0u8; n_cells];

        let mut min_mc_y = f32::INFINITY;
        let mut max_mc_y = f32::NEG_INFINITY;
        let mut land_cnt = 0usize;
        let mut has_rivers = false;
        let mut has_snow = false;
        let mut has_ice = false;
        let mut has_fallout = false;
        let mut has_fantasy = false;
        let mut center_mc_y = mapping.sea_level_y as f32;
        let mut center_elev_m = 0.0f32;
        let mut center_rock = String::from("stone");
        let mut center_biome = String::from("Ocean");

        let dyn_override = d.dynamics.as_ref();

        if let Some(world) = &d.world {
            let synth = PlanetSynthesizer::new(world, mapping);
            let half = (res as f64 - 1.0) * 0.5;
            let step_rad = span_rad / (res as f64 - 1.0).max(1.0);

            for iz in 0..res {
                let dn = (half - iz as f64) * step_rad;
                for ix in 0..res {
                    let de = (ix as f64 - half) * step_rad;
                    let dir = normalize3([
                        center_dir[0] + east[0] * de + north[0] * dn,
                        center_dir[1] + east[1] * de + north[1] * dn,
                        center_dir[2] + east[2] * de + north[2] * dn,
                    ]);
                    let col = synth.sample_column(dir, detail_m);
                    let raw_y = mapping.elev_m_to_y(col.elevation_m);
                    let surf_y = if raw_y < mapping.sea_level_y as f32
                        && world.climate.phase.has_liquid_water()
                    {
                        mapping.sea_level_y as f32
                    } else {
                        raw_y
                    };

                    // Pull latest live dynamics state (in case user stepped seasons or dropped fallout!)
                    let (snow_m, sea_ice_m, fallout_v) = if let Some(ds) = dyn_override {
                        let f_dep = ds
                            .tracers
                            .first()
                            .map(|t| ds.mesh.sample_f32(&t.deposited, dir))
                            .unwrap_or(0.0);
                        (
                            ds.mesh.sample_f32(&ds.snow_depth_m, dir),
                            ds.mesh.sample_f32(&ds.sea_ice_m, dir),
                            f_dep,
                        )
                    } else {
                        (col.snow_depth_m, col.sea_ice_m, col.fallout_dep)
                    };

                    let idx = iz * res + ix;
                    heights_y_bytes.extend_from_slice(&raw_y.to_le_bytes());
                    ocean_floor_bytes
                        .extend_from_slice(&raw_y.min(mapping.sea_level_y as f32).to_le_bytes());
                    rock_u8[idx] = (col.surface_rock_id as usize).min(254) as u8;
                    koppen_u8[idx] = col.koppen;

                    let mut fl = 0u8;
                    if col.river_depth_m > 3.0 {
                        fl |= 1;
                        has_rivers = true;
                    }
                    let snow_active = snow_m > 0.08
                        || (raw_y > (mapping.sea_level_y as f32 + 340.0)
                            && col.live_temp_k < 276.0);
                    if snow_active && raw_y >= mapping.sea_level_y as f32 {
                        fl |= 2;
                        has_snow = true;
                    }
                    if sea_ice_m > 0.12 && raw_y < mapping.sea_level_y as f32 {
                        fl |= 4;
                        has_ice = true;
                    }
                    if fallout_v > 1e-6 {
                        fl |= 8;
                        has_fallout = true;
                    }
                    if col.fantasy_intensity > 0.25 {
                        fl |= 16;
                        has_fantasy = true;
                    }
                    flags_u8[idx] = fl;

                    min_mc_y = min_mc_y.min(raw_y);
                    max_mc_y = max_mc_y.max(surf_y);
                    if raw_y >= mapping.sea_level_y as f32 {
                        land_cnt += 1;
                    }
                    if ix == res / 2 && iz == res / 2 {
                        center_mc_y = raw_y;
                        center_elev_m = col.elevation_m;
                        center_rock = d.catalog.get(col.surface_rock_id).id.clone();
                        center_biome = koppen_name(col.koppen).to_string();
                    }
                }
            }

            // Synthesize 4 vertical geological cutaway walls via real `deeptime-noddy` 3D kinematics!
            let depth_steps = 24usize;
            let cutaway_depth_m = 360.0_f64;
            let cutaway_json = if include_cutaway {
                let sample_wall = |edge: usize| -> String {
                    let mut buf = vec![0u8; res * depth_steps];
                    for s in 0..res {
                        let (ix, iz) = match edge {
                            0 => (s, 0),       // north
                            1 => (s, res - 1), // south
                            2 => (res - 1, s), // east
                            _ => (0, s),       // west
                        };
                        let de = (ix as f64 - half) * step_rad;
                        let dn = (half - iz as f64) * step_rad;
                        let dir = normalize3([
                            center_dir[0] + east[0] * de + north[0] * dn,
                            center_dir[1] + east[1] * de + north[1] * dn,
                            center_dir[2] + east[2] * de + north[2] * dn,
                        ]);
                        let col = synth.sample_column(dir, detail_m);
                        let r_surf = world.spec.radius_m + col.elevation_m as f64;
                        for k in 0..depth_steps {
                            let depth_m = ((k as f64 + 0.5) / depth_steps as f64) * cutaway_depth_m;
                            let pt = synth.sample_point_3d(dir, r_surf - depth_m);
                            buf[k * res + s] = if pt.is_cave {
                                255u8
                            } else {
                                (pt.rock_id as usize).min(254) as u8
                            };
                        }
                    }
                    base64_encode(&buf)
                };
                Some(json!({
                    "depth_steps": depth_steps,
                    "depth_blocks": 220,
                    "north_rock_u8_b64": sample_wall(0),
                    "south_rock_u8_b64": sample_wall(1),
                    "east_rock_u8_b64": sample_wall(2),
                    "west_rock_u8_b64": sample_wall(3),
                }))
            } else {
                None
            };

            let rocks_palette: Vec<Value> = d
                .catalog
                .rocks
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    json!({
                        "id": i,
                        "key": r.id,
                        "family": r.family,
                        "hex": rock_hex_for_display(&r.family, &r.id),
                    })
                })
                .collect();

            return HttpResp::json(
                200,
                &json!({
                    "lat": lat,
                    "lon": lon,
                    "size_blocks": size_blocks,
                    "res": res,
                    "sea_level_y": mapping.sea_level_y,
                    "min_y": mapping.min_y,
                    "max_y": mapping.max_y,
                    "center_mc_y": center_mc_y,
                    "center_elev_m": center_elev_m,
                    "center_rock": center_rock,
                    "center_biome": center_biome,
                    "min_mc_y": min_mc_y,
                    "max_mc_y": max_mc_y,
                    "land_pct": (land_cnt as f64 / n_cells as f64) * 100.0,
                    "has_rivers": has_rivers,
                    "has_snow": has_snow,
                    "has_ice": has_ice,
                    "has_fallout": has_fallout,
                    "has_fantasy": has_fantasy,
                    "heights_y_f32_b64": base64_encode(&heights_y_bytes),
                    "ocean_floor_y_f32_b64": base64_encode(&ocean_floor_bytes),
                    "rock_id_u8_b64": base64_encode(&rock_u8),
                    "koppen_u8_b64": base64_encode(&koppen_u8),
                    "flags_u8_b64": base64_encode(&flags_u8),
                    "cutaway": cutaway_json,
                    "rocks": rocks_palette,
                }),
            );
        }

        // Fallback while run is still actively simulating (before finalize())
        let half = (res as f64 - 1.0) * 0.5;
        let step_rad = span_rad / (res as f64 - 1.0).max(1.0);
        for iz in 0..res {
            let dn = (half - iz as f64) * step_rad;
            for ix in 0..res {
                let de = (ix as f64 - half) * step_rad;
                let dir = normalize3([
                    center_dir[0] + east[0] * de + north[0] * dn,
                    center_dir[1] + east[1] * de + north[1] * dn,
                    center_dir[2] + east[2] * de + north[2] * dn,
                ]);
                let cell = d.mesh.locate(dir);
                let elev = d.mesh.sample_f32(&frame.elevation_m, dir);
                let raw_y = mapping.elev_m_to_y(elev);
                let idx = iz * res + ix;
                heights_y_bytes.extend_from_slice(&raw_y.to_le_bytes());
                ocean_floor_bytes
                    .extend_from_slice(&raw_y.min(mapping.sea_level_y as f32).to_le_bytes());
                rock_u8[idx] = (frame.surface_rock_id[cell] as usize).min(254) as u8;
                koppen_u8[idx] = frame.koppen[cell];
                min_mc_y = min_mc_y.min(raw_y);
                max_mc_y = max_mc_y.max(raw_y);
                if raw_y >= mapping.sea_level_y as f32 {
                    land_cnt += 1;
                }
                if ix == res / 2 && iz == res / 2 {
                    center_mc_y = raw_y;
                    center_elev_m = elev;
                    center_rock = d.catalog.get(frame.surface_rock_id[cell]).id.clone();
                    center_biome = koppen_name(frame.koppen[cell]).to_string();
                }
            }
        }
        let rocks_palette: Vec<Value> = d
            .catalog
            .rocks
            .iter()
            .enumerate()
            .map(|(i, r)| {
                json!({
                    "id": i,
                    "key": r.id,
                    "family": r.family,
                    "hex": rock_hex_for_display(&r.family, &r.id),
                })
            })
            .collect();
        HttpResp::json(
            200,
            &json!({
                "lat": lat,
                "lon": lon,
                "size_blocks": size_blocks,
                "res": res,
                "sea_level_y": mapping.sea_level_y,
                "min_y": mapping.min_y,
                "max_y": mapping.max_y,
                "center_mc_y": center_mc_y,
                "center_elev_m": center_elev_m,
                "center_rock": center_rock,
                "center_biome": center_biome,
                "min_mc_y": min_mc_y,
                "max_mc_y": max_mc_y,
                "land_pct": (land_cnt as f64 / n_cells as f64) * 100.0,
                "has_rivers": false,
                "has_snow": false,
                "has_ice": false,
                "has_fallout": false,
                "has_fantasy": false,
                "heights_y_f32_b64": base64_encode(&heights_y_bytes),
                "ocean_floor_y_f32_b64": base64_encode(&ocean_floor_bytes),
                "rock_id_u8_b64": base64_encode(&rock_u8),
                "koppen_u8_b64": base64_encode(&koppen_u8),
                "flags_u8_b64": base64_encode(&flags_u8),
                "cutaway": Value::Null,
                "rocks": rocks_palette,
            }),
        )
    }

    fn api_section(&self, id: &str, query: &HashMap<String, String>) -> HttpResp {
        let Some(run) = self.runs.read().unwrap().get(id).cloned() else {
            return HttpResp::err(404, "run not found");
        };
        let lat0: f64 = query
            .get("lat0")
            .and_then(|s| s.parse().ok())
            .unwrap_or(10.0);
        let lon0: f64 = query
            .get("lon0")
            .and_then(|s| s.parse().ok())
            .unwrap_or(-60.0);
        let lat1: f64 = query
            .get("lat1")
            .and_then(|s| s.parse().ok())
            .unwrap_or(35.0);
        let lon1: f64 = query
            .get("lon1")
            .and_then(|s| s.parse().ok())
            .unwrap_or(20.0);
        let count: usize = query
            .get("samples")
            .and_then(|s| s.parse().ok())
            .unwrap_or(160)
            .clamp(16, 360);

        let p0 = lat_lon_deg_to_dir(lat0, lon0);
        let p1 = lat_lon_deg_to_dir(lat1, lon1);
        let omega = dot3(p0, p1).clamp(-1.0, 1.0).acos();
        let sin_o = omega.sin();

        let d = run.data.read().unwrap();
        let Some(frame) = d.frames.last() else {
            return HttpResp::err(404, "no frames");
        };
        let total_dist_km = omega * d.spec.radius_m * 1e-3;

        let mut samples = Vec::with_capacity(count);
        for s in 0..count {
            let t = s as f64 / (count - 1).max(1) as f64;
            let dir = if sin_o < 1e-5 {
                p0
            } else {
                let a = ((1.0 - t) * omega).sin() / sin_o;
                let b = (t * omega).sin() / sin_o;
                normalize3([
                    a * p0[0] + b * p1[0],
                    a * p0[1] + b * p1[1],
                    a * p0[2] + b * p1[2],
                ])
            };
            let (la, lo) = dir_to_lat_lon_deg(dir);
            let cell = d.mesh.locate(dir);
            let elev = d.mesh.sample_f32(&frame.elevation_m, dir);
            let hf = d.mesh.sample_f32(&frame.h_felsic_m, dir);
            let hm = d.mesh.sample_f32(&frame.h_mafic_m, dir);
            let hs = d.mesh.sample_f32(&frame.h_sed_m, dir);
            let ice = d
                .world
                .as_ref()
                .map(|w| d.mesh.sample_f32(&w.surface.ice_thickness_m, dir))
                .unwrap_or(0.0);

            let subsurface_rocks: Vec<String> = if let Some(w) = &d.world {
                let st = &w.structure.cells[cell];
                let east_m = t * total_dist_km * 1000.0;
                [0.0, -80.0, -180.0, -300.0, -400.0]
                    .iter()
                    .map(|&z| d.catalog.get(st.rock_at(east_m, 0.0, z)).id.clone())
                    .collect()
            } else {
                vec![d.catalog.get(frame.surface_rock_id[cell]).id.clone(); 5]
            };

            samples.push(json!({
                "dist_km": t * total_dist_km,
                "lat": la,
                "lon": lo,
                "elevation_m": elev,
                "water_depth_m": (-elev).max(0.0),
                "ice_m": ice,
                "h_sed_m": hs,
                "h_felsic_m": hf,
                "h_mafic_m": hm,
                "surface_rock": d.catalog.get(frame.surface_rock_id[cell]).id,
                "subsurface_rocks": subsurface_rocks,
            }));
        }

        HttpResp::json(
            200,
            &json!({
                "total_distance_km": total_dist_km,
                "sea_level_m": 0.0,
                "samples": samples,
            }),
        )
    }

    fn api_sites(&self, id: &str) -> HttpResp {
        let Some(run) = self.runs.read().unwrap().get(id).cloned() else {
            return HttpResp::err(404, "run not found");
        };
        let d = run.data.read().unwrap();
        let sites: Vec<Value> = d
            .world
            .as_ref()
            .map(|w| {
                w.sites
                    .sites()
                    .iter()
                    .map(|s| {
                        let (lat, lon) = dir_to_lat_lon_deg(s.dir);
                        json!({
                            "id": s.id,
                            "kind": s.kind,
                            "class_id": s.class_id,
                            "name": s.name,
                            "lat": lat,
                            "lon": lon,
                            "elevation_m": s.elevation_m,
                            "depth_m": s.depth_m,
                            "radius_km": s.radius_km,
                            "tonnage_mt": s.tonnage_mt,
                            "grade": s.grade,
                            "formed_myr": s.formed_myr,
                            "host_rock": s.host_rock,
                            "cause_event_ids": s.cause_event_ids,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        HttpResp::json(200, &json!({ "sites": sites }))
    }

    fn api_events(&self, id: &str) -> HttpResp {
        let Some(run) = self.runs.read().unwrap().get(id).cloned() else {
            return HttpResp::err(404, "run not found");
        };
        let d = run.data.read().unwrap();
        let events: Vec<Value> = d
            .world
            .as_ref()
            .map(|w| {
                w.events
                    .events()
                    .iter()
                    .map(|ev| {
                        let (lat, lon) = dir_to_lat_lon_deg(ev.dir);
                        json!({
                            "id": ev.id,
                            "time_myr": ev.time_myr,
                            "kind": ev.kind,
                            "lat": lat,
                            "lon": lon,
                            "radius_km": ev.radius_km,
                            "magnitude": ev.magnitude,
                            "summary": ev.summary,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        HttpResp::json(200, &json!({ "events": events }))
    }

    fn api_dynamics_step(&self, id: &str, body: &[u8]) -> HttpResp {
        let Some(run) = self.runs.read().unwrap().get(id).cloned() else {
            return HttpResp::err(404, "run not found");
        };
        #[derive(Deserialize)]
        struct StepReq {
            days: f32,
        }
        let days = serde_json::from_slice::<StepReq>(body)
            .map(|r| r.days)
            .unwrap_or(15.0)
            .clamp(0.1, 365.0);
        {
            let mut d = run.data.write().unwrap();
            let Some(dyn_s) = d.dynamics.as_mut() else {
                return HttpResp::err(400, "dynamics available after run finishes");
            };
            dyn_s.step_days(days);
        }
        let state = run.dynamics_json();
        run.broadcast("dynamics", &state);
        HttpResp::json(200, &state)
    }

    fn api_dynamics_impulse(&self, id: &str, body: &[u8]) -> HttpResp {
        let Some(run) = self.runs.read().unwrap().get(id).cloned() else {
            return HttpResp::err(404, "run not found");
        };
        let val: Value = match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(e) => return HttpResp::err(400, &format!("invalid JSON: {e}")),
        };
        let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
        let impulse = match kind {
            "solar_flux" => {
                let mult = val.get("mult").and_then(Value::as_f64).unwrap_or(1.0) as f32;
                Impulse::SolarFluxMultiplier(mult)
            }
            "aerosol" => {
                let mass_tg = val.get("mass_tg").and_then(Value::as_f64).unwrap_or(100.0) as f32;
                let tau_years = val.get("tau_years").and_then(Value::as_f64).unwrap_or(5.0) as f32;
                Impulse::StratosphericAerosol { mass_tg, tau_years }
            }
            "point_release" => {
                let lat = val.get("lat").and_then(Value::as_f64).unwrap_or(35.0);
                let lon = val.get("lon").and_then(Value::as_f64).unwrap_or(-95.0);
                let tracer_id = val
                    .get("tracer_id")
                    .and_then(Value::as_str)
                    .unwrap_or("fallout_cs137")
                    .to_string();
                let mass_kg = val.get("mass_kg").and_then(Value::as_f64).unwrap_or(2.5e6) as f32;
                let spread_rad = val
                    .get("spread_rad")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.08) as f32;
                Impulse::PointRelease {
                    dir: lat_lon_deg_to_dir(lat, lon),
                    tracer_id,
                    mass_kg,
                    spread_rad,
                }
            }
            "impact" => {
                let lat = val.get("lat").and_then(Value::as_f64).unwrap_or(21.0);
                let lon = val.get("lon").and_then(Value::as_f64).unwrap_or(-89.5);
                let energy_joules = val
                    .get("energy_joules")
                    .and_then(Value::as_f64)
                    .unwrap_or(4.2e23);
                Impulse::ImpactEvent {
                    dir: lat_lon_deg_to_dir(lat, lon),
                    energy_joules,
                }
            }
            _ => return HttpResp::err(400, &format!("unknown impulse type '{kind}'")),
        };

        {
            let mut d = run.data.write().unwrap();
            let Some(dyn_s) = d.dynamics.as_mut() else {
                return HttpResp::err(400, "dynamics available after run finishes");
            };
            dyn_s.apply_impulse(impulse);
            dyn_s.step_days(5.0);
        }
        let state = run.dynamics_json();
        run.broadcast("dynamics", &state);
        HttpResp::json(200, &state)
    }

    fn api_dynamics_reset(&self, id: &str) -> HttpResp {
        let Some(run) = self.runs.read().unwrap().get(id).cloned() else {
            return HttpResp::err(404, "run not found");
        };
        {
            let mut d = run.data.write().unwrap();
            if let Some(world) = &d.world {
                d.dynamics = Some(world.dynamics.clone());
            } else {
                return HttpResp::err(400, "run not completed");
            }
        }
        let state = run.dynamics_json();
        run.broadcast("dynamics", &state);
        HttpResp::json(200, &state)
    }
}

fn spawn_run_worker(handle: Arc<RunHandle>, spec: PlanetSpec) {
    thread::spawn(move || {
        let t0 = Instant::now();
        let mut session = SimSession::new(spec.clone());

        let f0 = capture_keyframe(&session, 0);
        {
            let mut d = handle.data.write().unwrap();
            d.frames.push(f0.clone());
        }
        handle.broadcast(
            "frame",
            &json!({
                "frame_idx": 0,
                "time_myr": f0.time_myr,
                "progress": 0.0,
                "regime": f0.regime,
                "land_fraction": f0.land_fraction,
                "mean_temp_k": f0.mean_temp_k,
                "min_elev_m": f0.min_elev_m,
                "max_elev_m": f0.max_elev_m,
                "wall_time_s": t0.elapsed().as_secs_f64(),
            }),
        );

        let total_steps = ((spec.duration_myr / spec.dt_myr).ceil() as u64).max(1);
        let frame_stride = (total_steps / 25).max(1);
        let mut steps_done = 0u64;

        while !session.is_complete() {
            if handle.cancelled.load(Ordering::Relaxed) {
                let mut d = handle.data.write().unwrap();
                d.status = "cancelled".into();
                d.wall_time_s = t0.elapsed().as_secs_f64();
                drop(d);
                handle.broadcast("done", &json!({ "status": "cancelled" }));
                return;
            }
            while handle.paused.load(Ordering::Relaxed) {
                if handle.cancelled.load(Ordering::Relaxed) {
                    let mut d = handle.data.write().unwrap();
                    d.status = "cancelled".into();
                    d.wall_time_s = t0.elapsed().as_secs_f64();
                    drop(d);
                    handle.broadcast("done", &json!({ "status": "cancelled" }));
                    return;
                }
                thread::sleep(Duration::from_millis(40));
            }

            session.step_once(&RayonExecutor);
            steps_done += 1;

            if steps_done.is_multiple_of(frame_stride) || session.is_complete() {
                let frame_idx = handle.data.read().unwrap().frames.len();
                let kf = capture_keyframe(&session, frame_idx);
                let elapsed = t0.elapsed().as_secs_f64();
                let progress = session.progress();
                {
                    let mut d = handle.data.write().unwrap();
                    d.simulated_myr = session.time_myr;
                    d.wall_time_s = elapsed;
                    d.frames.push(kf.clone());
                }
                handle.broadcast(
                    "frame",
                    &json!({
                        "frame_idx": frame_idx,
                        "time_myr": kf.time_myr,
                        "progress": progress,
                        "regime": kf.regime,
                        "land_fraction": kf.land_fraction,
                        "mean_temp_k": kf.mean_temp_k,
                        "min_elev_m": kf.min_elev_m,
                        "max_elev_m": kf.max_elev_m,
                        "wall_time_s": elapsed,
                    }),
                );
            }
        }

        let world = session.finalize();
        let elapsed = t0.elapsed().as_secs_f64();
        let validation = world.validate_earth_observables(elapsed);
        let dyn_state = world.dynamics.clone();
        let val_score = ValidationScore {
            passed: validation.passed,
            total: validation.total,
        };
        let frame_count = {
            let mut d = handle.data.write().unwrap();
            d.simulated_myr = world.simulated_myr;
            d.wall_time_s = elapsed;
            d.status = "completed".into();
            d.world = Some(Arc::new(world));
            d.dynamics = Some(dyn_state);
            d.validation = Some(validation);
            d.frames.len()
        };
        handle.broadcast(
            "done",
            &json!({
                "status": "completed",
                "frame_count": frame_count,
                "wall_time_s": elapsed,
                "validation_score": val_score,
            }),
        );
    });
}

fn presets_json() -> Value {
    let defs: Vec<(&str, &str, &str, PlanetSpec)> = vec![
        (
            "earthlike",
            "Earth-like (Mobile Lid)",
            "Active plate tectonics, continents and ocean basins, seasonal climate, and USGS mineral systems.",
            PlanetSpec::earthlike(42),
        ),
        (
            "marslike",
            "Mars-like (Stagnant Lid)",
            "Single-plate volcanic provinces, heavy impact cratering, thin CO2 atmosphere, frozen volatiles.",
            PlanetSpec::marslike(7),
        ),
        (
            "venuslike",
            "Venus-like (Episodic Lid)",
            "Periodic global mantle overturns, super-greenhouse 92 bar CO2 atmosphere, dry volcanic plains.",
            PlanetSpec::venuslike(9),
        ),
        (
            "europalike",
            "Europa-like (Icy Shell)",
            "Low-gravity global icy shell over subsurface ocean with tidally fractured cryo-tectonics.",
            PlanetSpec::europalike(13),
        ),
        (
            "aether_fantasy",
            "Aether Fantasy (Coupled Buoyancy)",
            "Earth-like tectonics coupled with buoyant levitation crystal belts, spires, and arcane ore nodes.",
            PlanetSpec::aether_fantasy(11),
        ),
    ];

    let presets: Vec<Value> = defs
        .into_iter()
        .map(|(id, name, desc, s)| {
            json!({
                "id": id,
                "name": name,
                "description": desc,
                "defaults": {
                    "face_res": s.face_res,
                    "duration_myr": s.duration_myr,
                    "dt_myr": s.dt_myr,
                    "radius_km": s.radius_m * 1e-3,
                    "gravity_m_s2": s.gravity_m_s2,
                    "obliquity_deg": s.obliquity_deg,
                    "solar_constant_w_m2": s.solar_constant_w_m2,
                    "water_inventory_m": s.water_inventory_m,
                    "yield_stress_mpa": s.yield_stress_mpa,
                    "initial_felsic_fraction": s.initial_felsic_fraction,
                    "impact_flux_scale": s.impact_flux_scale,
                    "fantasy_enabled": !s.fantasy_fields.is_empty(),
                }
            })
        })
        .collect();
    json!({ "presets": presets })
}

struct HttpResp {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
}

impl HttpResp {
    fn json(status: u16, val: &Value) -> Self {
        Self {
            status,
            content_type: "application/json; charset=utf-8",
            body: serde_json::to_vec(val).unwrap_or_else(|_| b"{}".to_vec()),
        }
    }

    fn err(status: u16, msg: &str) -> Self {
        Self::json(status, &json!({ "error": msg }))
    }
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> io::Result<()> {
    let reason = match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Internal Server Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, DELETE, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn mime_for_path(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        _ => "application/octet-stream",
    }
}

fn parse_query(q: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && !k.is_empty()
        {
            map.insert(k.to_string(), v.to_string());
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http_req(addr: SocketAddr, req: &str) -> (u16, Vec<u8>) {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).unwrap();
        let split = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&buf[..split]);
        let status: u16 = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        (status, buf[split + 4..].to_vec())
    }

    #[test]
    fn http_api_end_to_end_matching_web_ui() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let web_dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/web"));
        let srv = StudioServer::new(web_dir);
        let mut spec = PlanetSpec::earthlike(42);
        spec.face_res = 12;
        spec.duration_myr = 40.0;
        spec.dt_myr = 4.0;
        let run_id = srv.start_run(spec);

        let srv_bg = srv.clone();
        thread::spawn(move || {
            let _ = srv_bg.serve_listener(listener);
        });

        // Verify static web assets serve with proper status
        let (c_idx, b_idx) = http_req(addr, "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert_eq!(c_idx, 200);
        assert!(String::from_utf8_lossy(&b_idx).contains("app.js"));

        for _ in 0..80 {
            let (code, body) = http_req(
                addr,
                &format!("GET /api/runs/{run_id} HTTP/1.1\r\nHost: localhost\r\n\r\n"),
            );
            assert_eq!(code, 200);
            let v: Value = serde_json::from_slice(&body).unwrap();
            if v["summary"]["status"] == "completed" {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }

        let (c_pre, b_pre) = http_req(addr, "GET /api/presets HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert_eq!(c_pre, 200);
        assert_eq!(
            serde_json::from_slice::<Value>(&b_pre).unwrap()["presets"]
                .as_array()
                .unwrap()
                .len(),
            5
        );

        let (c_png, b_png) = http_req(
            addr,
            &format!(
                "GET /api/runs/{run_id}/frames/latest/layer/relief.png?w=128&h=64 HTTP/1.1\r\nHost: localhost\r\n\r\n"
            ),
        );
        assert_eq!(c_png, 200);
        assert_eq!(&b_png[..4], b"\x89PNG");

        let (c_hm, b_hm) = http_req(
            addr,
            &format!(
                "GET /api/runs/{run_id}/frames/latest/heightmap.bin?w=64&h=32 HTTP/1.1\r\nHost: localhost\r\n\r\n"
            ),
        );
        assert_eq!(c_hm, 200);
        assert_eq!(b_hm.len(), 64 * 32 * 4);

        let (c_ins, b_ins) = http_req(
            addr,
            &format!(
                "GET /api/runs/{run_id}/inspect?lat=25&lon=40&frame=latest HTTP/1.1\r\nHost: localhost\r\n\r\n"
            ),
        );
        assert_eq!(c_ins, 200);
        assert!(serde_json::from_slice::<Value>(&b_ins).unwrap()["surface_rock"].is_string());

        let (c_sec, b_sec) = http_req(
            addr,
            &format!(
                "GET /api/runs/{run_id}/section?lat0=10&lon0=-30&lat1=40&lon1=20&samples=32 HTTP/1.1\r\nHost: localhost\r\n\r\n"
            ),
        );
        assert_eq!(c_sec, 200);
        assert_eq!(
            serde_json::from_slice::<Value>(&b_sec).unwrap()["samples"]
                .as_array()
                .unwrap()
                .len(),
            32
        );

        let imp_body = r#"{"type":"point_release","lat":35.0,"lon":-90.0,"tracer_id":"fallout_cs137","mass_kg":2000000.0,"spread_rad":0.1}"#;
        let (c_imp, _) = http_req(
            addr,
            &format!(
                "POST /api/runs/{run_id}/dynamics/impulse HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{}",
                imp_body.len(),
                imp_body
            ),
        );
        assert_eq!(c_imp, 200);

        let (c_dyn_png, b_dyn_png) = http_req(
            addr,
            &format!(
                "GET /api/runs/{run_id}/dynamics/layer/fallout.png?w=128&h=64&v=1-5.0 HTTP/1.1\r\nHost: localhost\r\n\r\n"
            ),
        );
        assert_eq!(c_dyn_png, 200);
        assert_eq!(&b_dyn_png[..4], b"\x89PNG");

        // Verify new plates layer, plate velocity vectors, landmarks, and 3D in-game terrain + Noddy cutaway
        let (c_plates, b_plates) = http_req(
            addr,
            &format!(
                "GET /api/runs/{run_id}/frames/latest/layer/plates.png?w=128&h=64 HTTP/1.1\r\nHost: localhost\r\n\r\n"
            ),
        );
        assert_eq!(c_plates, 200);
        assert_eq!(&b_plates[..4], b"\x89PNG");

        let (c_vec, b_vec) = http_req(
            addr,
            &format!(
                "GET /api/runs/{run_id}/frames/latest/vectors?count=64 HTTP/1.1\r\nHost: localhost\r\n\r\n"
            ),
        );
        assert_eq!(c_vec, 200);
        assert_eq!(
            serde_json::from_slice::<Value>(&b_vec).unwrap()["vectors"]
                .as_array()
                .unwrap()
                .len(),
            64
        );

        let (c_lm, b_lm) = http_req(
            addr,
            &format!("GET /api/runs/{run_id}/landmarks HTTP/1.1\r\nHost: localhost\r\n\r\n"),
        );
        assert_eq!(c_lm, 200);
        assert!(
            !serde_json::from_slice::<Value>(&b_lm).unwrap()["landmarks"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let (c_ter, b_ter) = http_req(
            addr,
            &format!(
                "GET /api/runs/{run_id}/terrain?lat=20&lon=15&size_blocks=1024&res=32&cutaway=1 HTTP/1.1\r\nHost: localhost\r\n\r\n"
            ),
        );
        assert_eq!(c_ter, 200);
        let ter_json: Value = serde_json::from_slice(&b_ter).unwrap();
        assert_eq!(ter_json["res"], 32);
        assert!(ter_json["heights_y_f32_b64"].is_string());
        assert_eq!(ter_json["cutaway"]["depth_steps"], 24);
    }
}
