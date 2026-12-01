// SPDX-License-Identifier: MPL-2.0
//! Standalone worldbuilding atlas, live HTTP/SSE planetary workbench server, and interactive
//! HTML5 3D globe bundle exporter. Zero Minecraft or `mic-native` dependencies.

pub mod render;
pub mod server;
pub mod v3;

pub use server::StudioServer;

use deeptime_core::PlanetWorld;
use deeptime_format::export::sample_color_ramp;
use deeptime_format::{
    ColorStop, ExportOptions, write_equirectangular_f32_raw, write_equirectangular_png16,
    write_equirectangular_rgb_png,
};
use std::fs;
use std::io;
use std::path::Path;

const HYPSO_STOPS: &[ColorStop] = &[
    ColorStop {
        value: -8000.0,
        rgb: [8, 22, 58],
    },
    ColorStop {
        value: -4500.0,
        rgb: [16, 48, 102],
    },
    ColorStop {
        value: -1200.0,
        rgb: [28, 86, 148],
    },
    ColorStop {
        value: -10.0,
        rgb: [58, 134, 184],
    },
    ColorStop {
        value: 0.0,
        rgb: [72, 132, 74],
    },
    ColorStop {
        value: 450.0,
        rgb: [122, 158, 84],
    },
    ColorStop {
        value: 1400.0,
        rgb: [184, 168, 108],
    },
    ColorStop {
        value: 3000.0,
        rgb: [152, 114, 82],
    },
    ColorStop {
        value: 5200.0,
        rgb: [188, 184, 182],
    },
    ColorStop {
        value: 7800.0,
        rgb: [248, 250, 252],
    },
];

const CRUST_STOPS: &[ColorStop] = &[
    ColorStop {
        value: 5.0,
        rgb: [24, 48, 128],
    },
    ColorStop {
        value: 12.0,
        rgb: [56, 124, 192],
    },
    ColorStop {
        value: 25.0,
        rgb: [212, 188, 92],
    },
    ColorStop {
        value: 40.0,
        rgb: [224, 120, 48],
    },
    ColorStop {
        value: 65.0,
        rgb: [176, 32, 32],
    },
];

fn koppen_rgb(code: u8) -> [u8; 3] {
    match code {
        0 => [18, 56, 112],    // Ocean
        1 => [16, 112, 42],    // Tropical Rainforest
        2 => [98, 158, 54],    // Tropical Savanna
        3 => [224, 196, 132],  // Arid Desert
        4 => [196, 166, 98],   // Semi-Arid Steppe
        5 => [76, 146, 78],    // Temperate Oceanic
        6 => [156, 168, 72],   // Mediterranean
        7 => [54, 118, 92],    // Continental
        8 => [44, 88, 84],     // Subarctic Taiga
        9 => [156, 164, 154],  // Tundra
        10 => [236, 244, 252], // Ice Cap
        _ => [168, 98, 68],    // Barren Exotic (Mars/Venus)
    }
}

/// Exports a full standalone worldbuilder atlas + interactive HTML5 Canvas 3D spinning globe.
pub fn export_studio_bundle(
    world: &PlanetWorld,
    out_dir: impl AsRef<Path>,
    opts: ExportOptions,
) -> io::Result<()> {
    let out = out_dir.as_ref();
    fs::create_dir_all(out)?;

    // 1. 16-bit equirectangular DEM heightmap (-10,000 m .. +10,000 m)
    write_equirectangular_png16(
        &out.join("heightmap_16bit.png"),
        opts,
        -10_000.0,
        10_000.0,
        |dir| world.mesh.sample_f32(&world.surface.elevation_m, dir),
    )?;

    // 2. Raw f32 GIS elevation grid (meters)
    write_equirectangular_f32_raw(&out.join("elevation_m.f32"), opts, |dir| {
        world.mesh.sample_f32(&world.surface.elevation_m, dir)
    })?;

    // 3. Hypsometric shaded relief PNG (with simple directional hillshading + polar sea ice)
    write_equirectangular_rgb_png(&out.join("relief_shaded.png"), opts, |dir| {
        let e = world.mesh.sample_f32(&world.surface.elevation_m, dir);
        let ice = world
            .dynamics
            .mesh
            .sample_f32(&world.dynamics.sea_ice_m, dir);
        let snow = world
            .dynamics
            .mesh
            .sample_f32(&world.dynamics.snow_depth_m, dir);
        let mut rgb = if e <= 0.0 && ice > 0.15 {
            [218, 236, 248]
        } else if e > 0.0 && snow > 0.4 {
            [240, 244, 248]
        } else {
            sample_color_ramp(e, HYPSO_STOPS)
        };
        // Gentle directional hillshade from NW
        let eps = 0.008;
        let e_dx = world
            .mesh
            .sample_f32(&world.surface.elevation_m, [dir[0] + eps, dir[1], dir[2]]);
        let e_dy = world
            .mesh
            .sample_f32(&world.surface.elevation_m, [dir[0], dir[1] + eps, dir[2]]);
        let shade = (1.0 + ((e_dx - e) + (e_dy - e)) * 0.00025).clamp(0.72, 1.25);
        for c in &mut rgb {
            *c = ((*c as f32) * shade).clamp(0.0, 255.0) as u8;
        }
        rgb
    })?;

    // 4. Koppen climate / biome PNG
    write_equirectangular_rgb_png(&out.join("climate_koppen.png"), opts, |dir| {
        let cell = world.mesh.locate(dir);
        koppen_rgb(world.climate.koppen[cell])
    })?;

    // 5. Crustal thickness / tectonic provinces PNG
    let crust_km: Vec<f32> = (0..world.mesh.cell_count)
        .map(|i| world.lithosphere.total_crust_m(i) * 1e-3)
        .collect();
    write_equirectangular_rgb_png(&out.join("tectonics_crust.png"), opts, |dir| {
        let c = world.mesh.sample_f32(&crust_km, dir);
        sample_color_ramp(c, CRUST_STOPS)
    })?;

    // 6. Atlas JSON metadata (manifest, sites, events)
    let atlas = serde_json::json!({
        "manifest": world.manifest(),
        "sites": world.sites.sites(),
        "events": world.events.events(),
    });
    fs::write(
        out.join("atlas.json"),
        serde_json::to_string_pretty(&atlas).map_err(|e| io::Error::other(e.to_string()))?,
    )?;

    // 7. Interactive self-contained HTML5 Studio Viewer (2D equirectangular + 3D orthographic globe)
    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<title>Deep Time V2 Studio - {preset} (seed {seed})</title>
<style>
  body {{ margin: 0; font-family: system-ui, sans-serif; background: #0d1117; color: #e6edf3; display: flex; flex-direction: column; height: 100vh; }}
  header {{ padding: 12px 20px; background: #161b22; border-bottom: 1px solid #30363d; display: flex; gap: 16px; align-items: center; flex-wrap: wrap; }}
  select, button {{ background: #21262d; color: #e6edf3; border: 1px solid #30363d; padding: 6px 12px; border-radius: 6px; cursor: pointer; }}
  main {{ flex: 1; display: flex; overflow: hidden; }}
  #viewport {{ flex: 1; display: flex; align-items: center; justify-content: center; padding: 16px; }}
  canvas {{ max-width: 100%; max-height: 100%; border-radius: 8px; box-shadow: 0 8px 32px rgba(0,0,0,0.6); }}
  aside {{ width: 320px; background: #161b22; border-left: 1px solid #30363d; padding: 14px; overflow-y: auto; font-size: 13px; }}
  h3 {{ margin-top: 0; font-size: 14px; color: #58a6ff; }}
  .stat {{ display: flex; justify-content: space-between; padding: 4px 0; border-bottom: 1px solid #21262d; }}
</style>
</head>
<body>
<header>
  <strong>Deep Time V2 Studio</strong>
  <span>Preset: {preset} | Seed: {seed} | {myr:.0} Myr</span>
  <select id="layer">
    <option value="relief_shaded.png">Shaded Relief + Ice</option>
    <option value="climate_koppen.png">Climate (Koppen)</option>
    <option value="tectonics_crust.png">Crustal Thickness</option>
  </select>
  <button id="modeBtn">View: 3D Globe</button>
</header>
<main>
  <div id="viewport"><canvas id="c" width="800" height="500"></canvas></div>
  <aside>
    <h3>Planetary Metrics</h3>
    <div class="stat"><span>Regime</span><strong>{regime}</strong></div>
    <div class="stat"><span>Radius</span><strong>{radius_km:.0} km</strong></div>
    <div class="stat"><span>Land Share</span><strong>{land_pct:.1}%</strong></div>
    <div class="stat"><span>Mean Temp</span><strong>{temp_k:.1} K</strong></div>
    <div class="stat"><span>Mineral Sites</span><strong>{site_count}</strong></div>
    <div class="stat"><span>Causal Events</span><strong>{event_count}</strong></div>
    <p style="color:#8b949e;margin-top:12px;">Drag on the 3D globe to rotate. Full raw GIS exports (<code>heightmap_16bit.png</code>, <code>elevation_m.f32</code>, <code>atlas.json</code>) are in this folder.</p>
  </aside>
</main>
<script>
const canvas = document.getElementById('c');
const ctx = canvas.getContext('2d');
const layerSel = document.getElementById('layer');
const modeBtn = document.getElementById('modeBtn');
let globeMode = true, rotLon = 0, rotLat = 0.25, dragging = false, lastX = 0, lastY = 0;
let imgData = null, imgW = 0, imgH = 0;
const img = new Image();

function loadLayer(src) {{
  img.onload = () => {{
    const off = document.createElement('canvas');
    off.width = img.width; off.height = img.height;
    const octx = off.getContext('2d');
    octx.drawImage(img, 0, 0);
    imgData = octx.getImageData(0, 0, img.width, img.height).data;
    imgW = img.width; imgH = img.height;
    draw();
  }};
  img.src = src;
}}

function draw() {{
  ctx.fillStyle = '#0d1117';
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  if (!imgData) return;
  if (!globeMode) {{
    ctx.drawImage(img, 0, 0, canvas.width, canvas.height);
    return;
  }}
  const w = canvas.width, h = canvas.height;
  const cx = w * 0.5, cy = h * 0.5, R = Math.min(w, h) * 0.44;
  const out = ctx.createImageData(w, h);
  const d = out.data;
  const clat = Math.cos(rotLat), slat = Math.sin(rotLat);
  for (let py = 0; py < h; py++) {{
    const ny = (cy - py) / R;
    for (let px = 0; px < w; px++) {{
      const nx = (px - cx) / R;
      const r2 = nx * nx + ny * ny;
      if (r2 > 1.0) continue;
      const nz = Math.sqrt(1.0 - r2);
      const y1 = ny * clat + nz * slat;
      const z1 = -ny * slat + nz * clat;
      const lat = Math.asin(Math.max(-1, Math.min(1, y1)));
      let lon = Math.atan2(nx, z1) + rotLon;
      lon = ((lon + Math.PI) % (2 * Math.PI) + 2 * Math.PI) % (2 * Math.PI) - Math.PI;
      const u = Math.floor(((lon + Math.PI) / (2 * Math.PI)) * imgW) % imgW;
      const v = Math.max(0, Math.min(imgH - 1, Math.floor(((0.5 * Math.PI - lat) / Math.PI) * imgH)));
      const si = (v * imgW + u) * 4;
      const shade = 0.25 + 0.75 * Math.max(0, nx * -0.35 + ny * 0.35 + nz * 0.86);
      const di = (py * w + px) * 4;
      d[di] = imgData[si] * shade;
      d[di+1] = imgData[si+1] * shade;
      d[di+2] = imgData[si+2] * shade;
      d[di+3] = 255;
    }}
  }}
  ctx.putImageData(out, 0, 0);
}}

canvas.onmousedown = e => {{ dragging = true; lastX = e.clientX; lastY = e.clientY; }};
window.onmouseup = () => dragging = false;
window.onmousemove = e => {{
  if (!dragging || !globeMode) return;
  rotLon -= (e.clientX - lastX) * 0.008;
  rotLat = Math.max(-1.3, Math.min(1.3, rotLat + (e.clientY - lastY) * 0.008));
  lastX = e.clientX; lastY = e.clientY;
  draw();
}};
layerSel.onchange = () => loadLayer(layerSel.value);
modeBtn.onclick = () => {{ globeMode = !globeMode; modeBtn.textContent = globeMode ? 'View: 3D Globe' : 'View: 2D Map'; draw(); }};
loadLayer(layerSel.value);
</script>
</body>
</html>
"#,
        preset = world.spec.preset,
        seed = world.spec.seed,
        myr = world.simulated_myr,
        regime = world.mantle.regime.as_str(),
        radius_km = world.spec.radius_m * 1e-3,
        land_pct = world.surface.land_fraction(&world.mesh) * 100.0,
        temp_k = world.climate.mean_temp_k,
        site_count = world.sites.sites().len(),
        event_count = world.events.events().len(),
    );
    fs::write(out.join("index.html"), html)?;
    Ok(())
}
