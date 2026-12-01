// SPDX-License-Identifier: MPL-2.0
//! Surface tile pyramid (gap 2.8): the tile endpoint, its schema domains, the store's tile cache,
//! the candidate-pruned column sampling, the palettes shared with the UI, and the World Map's
//! view math and tile client in node.

use super::*;
use crate::v3::store::TileKey;

const TILE_PATH: &str = "/api/v3/runs/{run_id}/epochs/{epoch}/tiles/{layer}/{z}/{x}/{y}.png";

fn tile_target(run: &str, epoch: u64, rest: &str) -> String {
    format!("/api/v3/runs/{run}/epochs/{epoch}/tiles/{rest}")
}

/// Decodes a PNG: (width, height, colour type, bit depth, pixels).
fn decode_png(bytes: &[u8]) -> (u32, u32, png::ColorType, png::BitDepth, Vec<u8>) {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder.read_info().unwrap();
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).unwrap();
    buf.truncate(info.buffer_size());
    (
        info.width,
        info.height,
        info.color_type,
        info.bit_depth,
        buf,
    )
}

#[test]
fn tile_schema_publishes_the_pyramid_and_its_domains() {
    assert_eq!(TILE_CIRCUMFERENCE, 131_072);
    assert_eq!(TILE_SIZE, 256);
    assert_eq!(MAX_TILE_ZOOM, 8);
    let env = Env::new("tile-schema");
    let (s, raw): (ApiSchema, Value) = env.json("/api/v3/schema");
    for e in raw["endpoints"].as_array().unwrap() {
        assert_keys::<EndpointDoc>(e);
    }
    let e = s.endpoints.iter().find(|e| e.path == TILE_PATH).unwrap();
    assert_eq!(e.method, "GET");
    assert_eq!(e.content_type, "image/png");
    assert_eq!(e.response_type, "PNG 256x256");
    assert!(e.query.is_empty() && e.request_type.is_none());
    let names: Vec<&str> = e.path_params.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["run_id", "epoch", "layer", "z", "x", "y"]);
    let doc = |n: &str| &e.path_params.iter().find(|p| p.name == n).unwrap().doc;
    assert!(doc("z").contains("0..=8"), "{}", doc("z"));
    assert!(doc("x").contains("2^(z+1)") && doc("y").contains("2^z"));
    for layer in TILE_LAYERS {
        assert!(doc("layer").contains(layer));
    }
    // Every other endpoint documents no path domains.
    assert!(
        s.endpoints
            .iter()
            .filter(|x| x.path != TILE_PATH)
            .all(|x| x.path_params.is_empty())
    );
}

#[test]
fn tiles_render_every_layer_as_a_256_png_cached_exactly() {
    let env = Env::new("tiles");
    let model = Arc::new(two_age_specimen(2).unwrap());
    let mut bodies = Vec::new();
    for layer in TILE_LAYERS {
        let target = tile_target(RUN, 2, &format!("{layer}/2/4/1.png"));
        let r = env.get(&target);
        assert_eq!(
            r.status,
            200,
            "{target}: {}",
            String::from_utf8_lossy(&r.body)
        );
        assert_eq!(r.header("content-type"), Some("image/png"));
        assert_eq!(r.header("x-deeptime-tile-cache"), Some("miss"));
        assert!(
            r.headers
                .iter()
                .all(|(k, _)| !k.starts_with("access-control-"))
        );
        let mpp: f64 = r
            .header("x-deeptime-metres-per-pixel")
            .unwrap()
            .parse()
            .unwrap();
        let want = std::f64::consts::TAU * model.body_params.radius_m * 64.0 / 131_072.0;
        assert!((mpp - want).abs() < 1e-6 * want, "{mpp} {want}");
        let (w, h, color, depth, px) = decode_png(&r.body);
        assert_eq!((w, h), (256, 256));
        assert_eq!(color, png::ColorType::Rgb);
        assert_eq!(depth, png::BitDepth::Eight);
        assert_eq!(px.len(), 256 * 256 * 3);
        // The served tile is exactly a fresh render of the snapshot.
        let req = parse_tile_path(layer, "2", "4", "1.png").unwrap();
        assert_eq!(r.body, render_tile(&model, req).unwrap(), "{layer}");
        // A repeat is a byte-identical cache hit.
        let again = env.get(&target);
        assert_eq!(again.header("x-deeptime-tile-cache"), Some("hit"));
        assert_eq!(again.body, r.body);
        bodies.push(r.body);
    }
    // Four distinct pictures of one place.
    for i in 0..bodies.len() {
        for j in i + 1..bodies.len() {
            assert_ne!(
                bodies[i], bodies[j],
                "{} == {}",
                TILE_LAYERS[i], TILE_LAYERS[j]
            );
        }
    }
    let stats = env.svc.tile_cache_stats().unwrap();
    assert_eq!(stats.entries, 4);
    assert_eq!((stats.hits, stats.misses), (4, 4));
    assert_eq!(
        stats.cached_bytes,
        bodies.iter().map(|b| b.len() as u64).sum::<u64>()
    );
    assert_eq!(stats.max_cached_bytes, crate::v3::DEFAULT_TILE_CACHE_BYTES);
    // Whole-world tiles of both columns at z = 0 and the deepest zoom render too.
    for rest in [
        "terrain/0/0/0.png",
        "terrain/0/1/0.png",
        "water/8/511/255.png",
    ] {
        let r = env.get(&tile_target(RUN, 1, rest));
        assert_eq!(
            r.status,
            200,
            "{rest}: {}",
            String::from_utf8_lossy(&r.body)
        );
        assert_eq!(decode_png(&r.body).0, 256);
    }
}

#[test]
fn tile_requests_outside_the_documented_domains_are_refused() {
    let env = Env::new("tile-refusals");
    for (rest, status, needle) in [
        ("lava/2/0/0.png", 400, "unknown tile layer 'lava'"),
        ("terrain/9/0/0.png", 400, "outside its domain 0..=8"),
        (
            "terrain/2/8/0.png",
            400,
            "x=8 is outside its domain 0..8 at z=2",
        ),
        (
            "terrain/2/0/4.png",
            400,
            "y=4 is outside its domain 0..4 at z=2",
        ),
        ("terrain/2/-1/0.png", 400, "not an unsigned integer"),
        ("terrain/two/0/0.png", 400, "not an unsigned integer"),
        ("terrain/2/0/0", 404, "end in {y}.png"),
        ("terrain/2/0/0.jpg", 404, "end in {y}.png"),
        ("terrain/2/0/0.png?circ=4096", 400, "circ"),
    ] {
        let e = env.error(&tile_target(RUN, 2, rest), status);
        assert!(
            e.error.message.contains(needle),
            "{rest}: {}",
            e.error.message
        );
    }
    let e = env.error(&tile_target("no-such-run", 2, "terrain/0/0/0.png"), 404);
    assert_eq!(e.error.code, "UnknownPlanet");
    let e = env.error(&tile_target(RUN, 7, "terrain/0/0/0.png"), 404);
    assert!(e.error.message.contains("no published epoch 7"));
    // Nothing refused was rendered or cached.
    let stats = env.svc.tile_cache_stats().unwrap();
    assert_eq!((stats.entries, stats.hits, stats.misses), (0, 0, 0));
}

#[test]
fn tile_cache_evicts_least_recently_used_tiles_to_its_byte_budget() {
    let root = temp_root("tile-cache");
    assert!(
        StudioStoreService::new(StudioStoreConfig::new(&root, 1 << 20).with_tile_cache_bytes(0))
            .is_err()
    );
    let svc =
        StudioStoreService::new(StudioStoreConfig::new(&root, 1 << 20).with_tile_cache_bytes(250))
            .unwrap();
    let key = |x: u32| TileKey {
        run_id: "r".to_string(),
        epoch: 1,
        planet_id: "p".to_string(),
        layer: "terrain",
        z: 3,
        x,
        y: 0,
    };
    for x in 0..2 {
        svc.store_tile(key(x), vec![x as u8; 100]).unwrap();
    }
    // Touch tile 0, so tile 1 is the least recently used when tile 2 needs room.
    assert!(svc.cached_tile(&key(0)).unwrap().is_some());
    svc.store_tile(key(2), vec![2; 100]).unwrap();
    assert!(svc.cached_tile(&key(1)).unwrap().is_none());
    assert_eq!(*svc.cached_tile(&key(0)).unwrap().unwrap(), vec![0u8; 100]);
    assert_eq!(*svc.cached_tile(&key(2)).unwrap().unwrap(), vec![2u8; 100]);
    let s = svc.tile_cache_stats().unwrap();
    assert_eq!((s.entries, s.cached_bytes, s.evictions), (2, 200, 1));
    assert_eq!((s.hits, s.misses), (3, 1));
    // A tile larger than the whole budget is served but never retained.
    let big = svc.store_tile(key(3), vec![3; 251]).unwrap();
    assert_eq!(big.len(), 251);
    let s = svc.tile_cache_stats().unwrap();
    assert_eq!((s.entries, s.cached_bytes, s.uncached), (2, 200, 1));
    assert!(s.cached_bytes <= s.max_cached_bytes);
    // A different planet id is a different tile.
    let mut other = key(0);
    other.planet_id = "q".to_string();
    assert!(svc.cached_tile(&other).unwrap().is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tile_evaluator_lives_with_its_snapshot_without_pinning_it() {
    let env = Env::new("tile-evaluator");
    let m = env.svc.snapshot(RUN, 2).unwrap();
    let a = env
        .svc
        .tile_evaluator(RUN, 2, &m, || tile_evaluator(&m))
        .unwrap();
    let b = env
        .svc
        .tile_evaluator(RUN, 2, &m, || panic!("built twice"))
        .unwrap();
    assert!(Arc::ptr_eq(&a, &b));
    drop((a, b, m));
    // Only the cache holds the snapshot and its evaluator now: nothing is pinned.
    assert_eq!(env.svc.cache_stats().unwrap().pinned_bytes, 0);
}

#[test]
fn candidate_pruned_columns_equal_the_full_evaluator() {
    let model = Arc::new(two_age_specimen(2).unwrap());
    let ev = tile_evaluator(&model).unwrap();
    let w = TILE_CIRCUMFERENCE;
    let block_angle = std::f64::consts::TAU / w as f64;
    let mut with_features = 0;
    for (group, s) in [(16i64, 1i64), (16, 4), (8, 16), (4, 64), (4, 256)] {
        // Groups centred on every anchored record (and on the equator at lon 0).
        let mut centres = vec![(0i64, -1i64)];
        for h in &model.anchored_headers {
            centres.push(ev.projection().dir_to_block(h.pos_unit));
        }
        for (cx, cz) in centres {
            let centre = ev.projection().block_to_sphere(cx, cz).unwrap().dir_unit;
            let cap = ((group + 1) as f64 * s as f64 + 1.0) * block_angle;
            let candidates = ev.feature_candidates_in_cap(centre, cap);
            for dz in -group / 2..group / 2 {
                for dx in -group / 2..group / 2 {
                    let (bx, bz) = (cx + dx * s, (cz + dz * s).clamp(-w / 4, w / 4 - 1));
                    let full = ev.evaluate_base_column(bx, bz).unwrap();
                    let pruned = ev.evaluate_base_column_among(bx, bz, &candidates).unwrap();
                    assert_eq!(full, pruned, "block ({bx}, {bz}) s={s}");
                    if full.ore.is_some() || full.contact.is_some() || full.dip_offset_m != 0.0 {
                        with_features += 1;
                    }
                }
            }
        }
    }
    assert!(
        with_features > 0,
        "no sampled column met an anchored feature"
    );
}

/// `name: "#rrggbb"` pairs of a `const NAME = { ... };` block of a JS module.
fn js_colour_table(src: &str, name: &str) -> Vec<(String, String)> {
    let start = src.find(&format!("const {name} = {{")).unwrap();
    let body = &src[start..start + src[start..].find("};").unwrap()];
    let mut out = Vec::new();
    for part in body.split(',') {
        if let Some((k, v)) = part.split_once(": \"#") {
            let key = k
                .trim()
                .rsplit(['{', ' ', '\n'])
                .next()
                .unwrap()
                .to_string();
            out.push((key, format!("#{}", &v[..6])));
        }
    }
    out
}

#[test]
fn tile_palettes_mirror_the_ui_tables() {
    let legends = ui::find("legends.js").unwrap().body;
    let pairs = |t: &[(&str, &str)]| -> Vec<(String, String)> {
        t.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };
    assert_eq!(js_colour_table(legends, "LITHOLOGY"), pairs(ROCK_COLOURS));
    assert_eq!(
        js_colour_table(legends, "FAMILY_COLOURS"),
        pairs(ROCK_FAMILY_COLOURS)
    );
    assert!(legends.contains(&format!("|| \"{ROCK_UNKNOWN}\"")));
    // The hypsometric stops are the map's HYPSO stops.
    let cmaps = ui::find("colormaps.js").unwrap().body;
    let start = cmaps.find("const HYPSO = [").unwrap();
    let body = &cmaps[start..start + cmaps[start..].find("].map").unwrap()];
    let js: Vec<(f64, String)> = body
        .split('[')
        .filter_map(|p| {
            let (e, rest) = p.split_once(", \"#")?;
            Some((e.trim().parse().ok()?, format!("#{}", &rest[..6])))
        })
        .collect();
    let rust: Vec<(f64, String)> = TILE_HYPSO
        .iter()
        .map(|(e, c)| (*e, c.to_string()))
        .collect();
    assert_eq!(js, rust);
}

const WORLDMAP_HARNESS: &str = r#"
import { ApiClient, ApiError } from "./api_client.js";
import {
  ancestorOf, clampLat, lonLatToScreen, metresPerPixel, panFrom, screenToLonLat, tileZoom, visibleTiles,
  worldSize, wrapLon, zoomAt, LAYERS, MAX_VIEW_ZOOM,
} from "./worldmap.js";
const [, , base, run] = process.argv;
const api = new ApiClient(base);
await api.bootstrap();
const near = (a, b) => Math.abs(a - b) < 1e-9;
const whole = visibleTiles({ lon: 0, lat: 0, zoom: 0 }, 512, 256);
const deep = visibleTiles({ lon: 179.9, lat: 0.5, zoom: 8.4 }, 1000, 600);
const v = { lon: 170, lat: 20, zoom: 5.3 };
const [sx, sy] = lonLatToScreen(v, 800, 500, -175, 25);
const back = screenToLonLat(v, 800, 500, sx, sy);
const before = screenToLonLat(v, 800, 500, 650, 120);
const z2 = zoomAt(v, 800, 500, 650, 120, 7.1);
const after = screenToLonLat(z2, 800, 500, 650, 120);
const pan = panFrom({ lon: 170, lat: 10, zoom: 2 }, -worldSize(2)[0] / 4, worldSize(2)[1] / 4);
const url = api.tileUrl(run, 2, "terrain", 1, 2, 1);
const blob = await api.tile(run, 2, "terrain", 1, 2, 1);
const bytes = new Uint8Array(await blob.arrayBuffer());
const dv = new DataView(bytes.buffer);
let refused = null;
try {
  await api.tile(run, 2, "terrain", 9, 0, 0);
} catch (e) {
  refused = [e instanceof ApiError, e.status, e.code];
}
console.log(JSON.stringify({
  wrap: [wrapLon(190), wrapLon(-180), wrapLon(180), wrapLon(-541)],
  clamp: [clampLat(95), clampLat(-91)],
  tz: [tileZoom(-1), tileZoom(3.4), tileZoom(3.6), tileZoom(10)],
  whole: whole.tiles.map((t) => [t.z, t.x, t.y, t.sx, t.sy, t.size]).sort(),
  deepZ: deep.z,
  deepWraps: deep.tiles.some((t) => t.x === 0) && deep.tiles.some((t) => t.x === 511),
  deepFirst: [deep.tiles[0].x, deep.tiles[0].y],
  roundTrip: near(back[0], -175) && near(back[1], 25),
  shortWay: sx > 400,
  zoomFixed: near(before[0], after[0]) && near(before[1], after[1]) && z2.zoom === 7.1,
  zoomClamp: zoomAt(v, 800, 500, 400, 250, 99).zoom === MAX_VIEW_ZOOM,
  pan: [pan.lon, pan.lat],
  ancestor: ancestorOf(3, 5, 6, 2),
  mpp: metresPerPixel(8, 6371000),
  layers: LAYERS.map((l) => l[0]),
  url,
  png: [bytes[0], bytes[1], bytes[2], bytes[3], dv.getUint32(16), dv.getUint32(20)],
  type: blob.type,
  refused,
}));
"#;

#[test]
fn js_world_map_tile_math_and_client_fetch() {
    // Wiring that holds even where node is missing.
    let html = ui::INDEX.body;
    for want in ["data-mode=\"worldmap\"", "id=\"worldmap\""] {
        assert!(html.contains(want), "index.html lacks {want}");
    }
    assert!(ui::find("worldmap.js").is_some());
    let app = ui::find("app.js").unwrap().body;
    for want in [
        "new WorldMap(",
        "this.setMode(\"worldmap\")",
        "p.set(\"wm\",",
        "this.worldmap.setRun(",
    ] {
        assert!(app.contains(want), "app.js lacks {want}");
    }
    let Some(node) = find_node() else {
        eprintln!("node not on PATH: JS world map harness skipped");
        return;
    };
    let env = Env::new("js-worldmap");
    let dir = temp_root("js-worldmap");
    for a in ui::ASSETS {
        fs::write(dir.join(a.name), a.body).unwrap();
    }
    fs::write(dir.join("package.json"), r#"{ "type": "module" }"#).unwrap();
    fs::write(dir.join("worldmap.mjs"), WORLDMAP_HARNESS).unwrap();
    let out = std::process::Command::new(&node)
        .current_dir(&dir)
        .arg("worldmap.mjs")
        .arg(format!("http://{}", env.addr()))
        .arg(RUN)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "world map harness failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let got: Value = serde_json::from_slice(&out.stdout).unwrap();
    eprintln!("world map harness: {got}");
    assert_eq!(got["wrap"], serde_json::json!([-170, -180, -180, 179]));
    assert_eq!(got["clamp"], serde_json::json!([90, -90]));
    assert_eq!(got["tz"], serde_json::json!([0, 3, 4, 8]));
    assert_eq!(
        got["whole"],
        serde_json::json!([[0, 0, 0, 0, 0, 256], [0, 1, 0, 256, 0, 256]])
    );
    assert_eq!(got["deepZ"], 8);
    assert_eq!(got["deepWraps"], true);
    assert_eq!(got["deepFirst"], serde_json::json!([511, 127]));
    assert_eq!(got["roundTrip"], true);
    assert_eq!(got["shortWay"], true);
    assert_eq!(got["zoomFixed"], true);
    assert_eq!(got["zoomClamp"], true);
    assert_eq!(got["pan"], serde_json::json!([-100, 55]));
    assert_eq!(
        got["ancestor"],
        serde_json::json!({ "z": 1, "x": 1, "y": 1, "src": [64, 128, 64] })
    );
    let mpp = got["mpp"].as_f64().unwrap();
    assert!((mpp - std::f64::consts::TAU * 6_371_000.0 / 131_072.0).abs() < 1e-9);
    assert_eq!(
        got["layers"],
        serde_json::json!(["terrain", "rock", "elevation", "water"])
    );
    assert_eq!(
        got["url"],
        format!(
            "http://{}/api/v3/runs/{RUN}/epochs/2/tiles/terrain/1/2/1.png",
            env.addr()
        )
    );
    // PNG signature, then the IHDR width and height.
    assert_eq!(
        got["png"],
        serde_json::json!([0x89, 0x50, 0x4e, 0x47, 256, 256])
    );
    assert_eq!(got["type"], "image/png");
    assert_eq!(
        got["refused"],
        serde_json::json!([true, 400, "InvalidConfig"])
    );
    let _ = fs::remove_dir_all(&dir);
}
