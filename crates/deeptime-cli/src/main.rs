// SPDX-License-Identifier: MPL-2.0
//! Standalone Deep Time CLI: the v2 commands (`run`, `validate`, `dynamics`, `export`, `watch`)
//! and the v3 store-mediated commands under `v3` (see [`v3`]).

mod v3;

#[global_allocator]
static ALLOC: v3::alloc::CountingAlloc = v3::alloc::CountingAlloc;

use deeptime_core::{Impulse, PlanetSpec, RayonExecutor, SimSession, normalize3};
use deeptime_format::ExportOptions;
use deeptime_studio::{StudioServer, export_studio_bundle};
use std::env;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Instant;

fn parse_arg(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn build_spec(args: &[String]) -> PlanetSpec {
    let preset = parse_arg(args, "--preset").unwrap_or_else(|| "earthlike".into());
    let seed: u64 = parse_arg(args, "--seed")
        .and_then(|s| s.parse().ok())
        .unwrap_or(42);
    let mut spec = PlanetSpec::by_name(&preset, seed).unwrap_or_else(|| {
        panic!("unknown preset '{preset}' (earthlike|marslike|venuslike|europalike|aether_fantasy)")
    });
    if let Some(res) = parse_arg(args, "--res").and_then(|s| s.parse().ok()) {
        spec.face_res = res;
    }
    if let Some(myr) = parse_arg(args, "--myr").and_then(|s| s.parse().ok()) {
        spec.duration_myr = myr;
    }
    if let Some(dt) = parse_arg(args, "--dt").and_then(|s| s.parse().ok()) {
        spec.dt_myr = dt;
    }
    spec
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let cmd = args.get(1).map(String::as_str).unwrap_or("help");

    match cmd {
        "v3" => std::process::exit(v3::run(&args[2..])),
        "run" => {
            let spec = build_spec(&args[2..]);
            let out = PathBuf::from(
                parse_arg(&args[2..], "--out").unwrap_or_else(|| "target/planet.dtplanet".into()),
            );
            let t0 = Instant::now();
            let world = SimSession::new(spec).run_to_completion(&RayonExecutor);
            let elapsed = t0.elapsed().as_secs_f64();
            world.save_archive(&out).expect("save archive failed");
            let m = world.manifest();
            println!(
                "Simulated {} ({} cells, {:.0} Myr) in {:.2}s -> {}",
                m.preset,
                world.mesh.cell_count,
                m.simulated_myr,
                elapsed,
                out.display()
            );
            println!(
                "  Regime: {} | Land: {:.1}% | Elev: {:.0}..{:.0} m | Mean T: {:.1} K | Sites: {}",
                m.regime,
                m.land_fraction * 100.0,
                m.min_elev_m,
                m.max_elev_m,
                m.mean_temp_k,
                world.sites.sites().len()
            );
        }
        "validate" => {
            let spec = build_spec(&args[2..]);
            let t0 = Instant::now();
            let world = SimSession::new(spec).run_to_completion(&RayonExecutor);
            let elapsed = t0.elapsed().as_secs_f64();
            let report = world.validate_earth_observables(elapsed);
            println!(
                "=== Deep Time V2 Validation ({}, seed={}, N={} [{} cells], {:.0} Myr, {:.2}s) ===",
                report.preset,
                report.seed,
                report.face_res,
                report.cell_count,
                report.simulated_myr,
                report.wall_time_s
            );
            for chk in &report.checks {
                let tag = if chk.pass { "PASS" } else { "FAIL" };
                println!(
                    "  [{tag}] {:22} observed: {:34} target: {}",
                    chk.name, chk.observed, chk.target
                );
            }
            println!(
                "Score: {}/{} observables passed.",
                report.passed, report.total
            );
            if has_flag(&args[2..], "--json") {
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            }
        }
        "dynamics" => {
            let mut spec = build_spec(&args[2..]);
            if parse_arg(&args[2..], "--myr").is_none() {
                spec.duration_myr = 120.0;
            }
            let days: u32 = parse_arg(&args[2..], "--days")
                .and_then(|s| s.parse().ok())
                .unwrap_or(365);
            let mut world = SimSession::new(spec).run_to_completion(&RayonExecutor);

            let t0 = Instant::now();
            let mut n_ice_min = 1.0f64;
            let mut n_ice_max = 0.0f64;
            for _ in 0..days {
                world.dynamics.step_days(1.0);
                let f = world.dynamics.north_sea_ice_area_fraction();
                n_ice_min = n_ice_min.min(f);
                n_ice_max = n_ice_max.max(f);
            }
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
            println!(
                "Live dynamics ({} cells): {} daily steps in {:.2} ms ({:.3} ms/step)",
                world.dynamics.mesh.cell_count,
                days,
                elapsed_ms,
                elapsed_ms / days as f64
            );
            println!(
                "  Seasonal N-Hemisphere Sea Ice range: {:.2}% .. {:.2}% | Global Mean T: {:.1} K",
                n_ice_min * 100.0,
                n_ice_max * 100.0,
                world.dynamics.global_mean_temp_k()
            );

            if has_flag(&args[2..], "--nuke-test") {
                let t_base = world.dynamics.global_mean_temp_k();
                world.dynamics.apply_impulse(Impulse::StratosphericAerosol {
                    mass_tg: 150.0,
                    tau_years: 6.0,
                });
                world.dynamics.apply_impulse(Impulse::PointRelease {
                    dir: normalize3([0.8, 0.55, 0.2]),
                    tracer_id: "fallout_cs137".into(),
                    mass_kg: 2.5e6,
                    spread_rad: 0.08,
                });
                for _ in 0..90 {
                    world.dynamics.step_days(1.0);
                }
                let t_after = world.dynamics.global_mean_temp_k();
                let dep_cells = world
                    .dynamics
                    .tracer("fallout_cs137")
                    .map(|f| f.deposited.iter().filter(|&&v| v > 1e-12).count())
                    .unwrap_or(0);
                println!(
                    "  Nuclear Winter (150 Tg soot, 90d): {:.1} K -> {:.1} K (delta {:.1} K) | Fallout deposited across {} cells",
                    t_base,
                    t_after,
                    t_after - t_base,
                    dep_cells
                );
            }
            if has_flag(&args[2..], "--dyson-test") {
                world
                    .dynamics
                    .apply_impulse(Impulse::SolarFluxMultiplier(2.8));
                for _ in 0..120 {
                    world.dynamics.step_days(1.0);
                }
                println!(
                    "  Dyson Swarm Mirror (2.8x solar, 120d): Global Mean T = {:.1} K | Sea Ice = {:.2}%",
                    world.dynamics.global_mean_temp_k(),
                    world.dynamics.sea_ice_area_fraction() * 100.0
                );
            }
        }
        "export" => {
            let spec = build_spec(&args[2..]);
            let out = PathBuf::from(
                parse_arg(&args[2..], "--out").unwrap_or_else(|| "target/atlas".into()),
            );
            let width: u32 = parse_arg(&args[2..], "--width")
                .and_then(|s| s.parse().ok())
                .unwrap_or(1024);
            let t0 = Instant::now();
            let world = SimSession::new(spec).run_to_completion(&RayonExecutor);
            export_studio_bundle(
                &world,
                &out,
                ExportOptions {
                    width,
                    height: width / 2,
                },
            )
            .expect("export failed");
            println!(
                "Exported studio bundle ({width}x{}) in {:.2}s -> {}/index.html",
                width / 2,
                t0.elapsed().as_secs_f64(),
                out.display()
            );
        }
        "watch" => {
            let bind = parse_arg(&args[2..], "--bind").unwrap_or_else(|| "127.0.0.1".into());
            let port: u16 = parse_arg(&args[2..], "--port")
                .and_then(|s| s.parse().ok())
                .unwrap_or(8642);
            let web_dir = parse_arg(&args[2..], "--web-dir")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    let local = PathBuf::from("crates/deeptime-studio/web");
                    if local.exists() {
                        local
                    } else {
                        PathBuf::from(concat!(
                            env!("CARGO_MANIFEST_DIR"),
                            "/../deeptime-studio/web"
                        ))
                    }
                });
            let addr: SocketAddr = format!("{bind}:{port}")
                .parse()
                .expect("invalid --bind/--port address");
            let server = StudioServer::new(web_dir);
            if !has_flag(&args[2..], "--empty") {
                let spec = build_spec(&args[2..]);
                let id = server.start_run(spec);
                eprintln!("Queued initial planetary simulation run: {id}");
            }
            server.bind_and_serve(addr).expect("studio server failed");
        }
        _ => {
            println!(
                "Deep Time CLI (v3 store commands: deeptime v3 <fixture-run|inspect|pack-client|bisect|bench|run|fork|scorecard|serve|experiment|select-seed>)"
            );
            println!(
                "  deeptime v3 run         --preset <earthlike|marslike|venuslike|europa_ice|aether_fantasy> --store <dir> [--seed 42] [--face-res 16] [--duration-myr 50] [--dt-myr 5] [--finisher-steps 3] [--threads <n>] [--stop-after <epoch>] [--resume]"
            );
            println!(
                "  deeptime v3 fork        --from-store <dir> --epoch <u64> --out-store <dir> [--seed <u64>] [--co2-ppm <f64>] [--duration-myr <f64>] [--threads <n>]"
            );
            println!("  deeptime v3 scorecard   --store <dir> [--epoch <u64>]");
            println!(
                "  deeptime v3 bench       [--face-res 16] [--json] [--compute cpu|gpu] [--gpu-adapter high-performance|low-power|software]"
            );
            println!(
                "  deeptime v3 serve       --runs-root <dir> [--port 8643] [--max-cache-mb 512] [--allow-non-loopback] [--once-check]"
            );
            println!("  deeptime v3 experiment  --manifest <file.json> [--out-dir <dir>]");
            println!(
                "  deeptime v3 select-seed --require <wonder_class>[,...] --seed-start <u64> --max-seeds <usize> --out-store <dir> [--preset <name> [--face-res 16] [--duration-myr 50]]"
            );
            println!(
                "  deeptime watch    --port 8642 --preset earthlike --seed 42 --res 32 --myr 500"
            );
            println!(
                "  deeptime run      --preset earthlike --seed 42 --res 32 --myr 500 --out target/planet"
            );
            println!(
                "  deeptime validate --preset earthlike --seed 42 --res 32 --myr 500 [--json]"
            );
            println!(
                "  deeptime dynamics --preset earthlike --seed 42 --days 365 [--nuke-test] [--dyson-test]"
            );
            println!(
                "  deeptime export   --preset earthlike --seed 42 --res 32 --myr 300 --out target/atlas"
            );
        }
    }
}
