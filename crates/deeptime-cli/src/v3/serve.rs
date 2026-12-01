// SPDX-License-Identifier: MPL-2.0
//! `v3 serve`: start the store-mediated Studio v3 HTTP server (Decision D-10).
//!
//! Binds `127.0.0.1:<port>` by default (default port 8643) and refuses any non-loopback bind
//! address unless `--allow-non-loopback` is explicitly supplied. Prints a single startup JSON
//! document containing the bound URL, `runs_root`, and discovered runs. With `--once-check`,
//! binds the server, verifies `GET /api/v3/runs` and `GET /api/v3/layers` over loopback TCP
//! (including D-10 absence of CORS headers), shuts down cleanly, prints the JSON report, and
//! exits 0.
//!
//! By default the server is interactive: it attaches a `ChildRunLauncher` whose program is this
//! very `deeptime-cli` binary, so Studio's "+ New Run" button (`POST /api/v3/jobs`) spawns
//! `deeptime-cli v3 run ... --store <runs_root>/<run_id>` as an isolated child process (D-10).
//! Child logs go to `--log-dir` (default: a per-process directory under the system temp dir), so
//! `runs_root` only ever holds run stores. `--read-only` serves the strictly `GET`-only API.
//! `--tile-cache-mb` sets the byte budget of the rendered surface tile cache (default 64).

use super::args::Args;
use super::{CliError, CliResult, Output, to_json};
use deeptime_studio::v3::server::DEFAULT_PORT;
use deeptime_studio::v3::{
    ChildRunLauncher, ChildRunLauncherConfig, DEFAULT_TILE_CACHE_BYTES, StudioServerConfig,
    StudioStoreConfig, StudioStoreService, StudioV3Server,
};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const DEFAULT_MAX_CACHE_MB: u64 = 512;
const BYTES_PER_MIB: u64 = 1024 * 1024;
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

pub fn run(raw: &[String]) -> CliResult<Output> {
    let a = Args::parse(
        raw,
        &[
            "--runs-root",
            "--bind",
            "--port",
            "--max-cache-mb",
            "--tile-cache-mb",
            "--log-dir",
        ],
        &["--allow-non-loopback", "--once-check", "--read-only"],
    )?;

    let runs_root = PathBuf::from(a.require("--runs-root")?);
    let bind_ip: IpAddr = match a.get("--bind") {
        Some(raw_ip) => raw_ip
            .parse()
            .map_err(|_| CliError::new(format!("flag --bind has invalid IP address '{raw_ip}'")))?,
        None => IpAddr::V4(Ipv4Addr::LOCALHOST),
    };
    let port: u16 = a.parse_opt("--port")?.unwrap_or(DEFAULT_PORT);
    let max_cache_mb: u64 = a
        .parse_opt("--max-cache-mb")?
        .unwrap_or(DEFAULT_MAX_CACHE_MB);
    if max_cache_mb == 0 {
        return Err(CliError::new("--max-cache-mb must be > 0"));
    }
    let max_cache_bytes = max_cache_mb
        .checked_mul(BYTES_PER_MIB)
        .ok_or_else(|| CliError::new("--max-cache-mb overflows u64 byte count"))?;
    let tile_cache_mb: u64 = a
        .parse_opt("--tile-cache-mb")?
        .unwrap_or(DEFAULT_TILE_CACHE_BYTES / BYTES_PER_MIB);
    if tile_cache_mb == 0 {
        return Err(CliError::new("--tile-cache-mb must be > 0"));
    }
    let tile_cache_bytes = tile_cache_mb
        .checked_mul(BYTES_PER_MIB)
        .ok_or_else(|| CliError::new("--tile-cache-mb overflows u64 byte count"))?;
    let allow_non_loopback = a.flag("--allow-non-loopback");
    let once_check = a.flag("--once-check");
    let read_only = a.flag("--read-only");
    if read_only && a.get("--log-dir").is_some() {
        return Err(CliError::new(
            "--log-dir has no effect with --read-only (no runs can be launched)",
        ));
    }
    let log_dir_given = a.get("--log-dir").is_some();
    let log_dir = a.get("--log-dir").map(PathBuf::from).unwrap_or_else(|| {
        std::env::temp_dir().join(format!("deeptime-studio-logs-{}", std::process::id()))
    });

    let bind = SocketAddr::new(bind_ip, port);
    if !bind.ip().is_loopback() && !allow_non_loopback {
        return Err(CliError::new(format!(
            "refusing to bind non-loopback address {bind} without --allow-non-loopback \
             (Decision D-10: Studio v3 has no authentication)"
        )));
    }

    let service = Arc::new(StudioStoreService::new(
        StudioStoreConfig::new(&runs_root, max_cache_bytes).with_tile_cache_bytes(tile_cache_bytes),
    )?);
    let discovery = service.discover()?;

    let config = StudioServerConfig {
        bind,
        allow_non_loopback,
    };
    let server = if read_only {
        StudioV3Server::start(config, service.clone())?
    } else {
        let launcher = Arc::new(ChildRunLauncher::new(ChildRunLauncherConfig {
            program: std::env::current_exe()?,
            runs_root: runs_root.clone(),
            log_dir: log_dir.clone(),
        })?);
        StudioV3Server::start_with_launcher(config, service.clone(), launcher)?
    };
    let local_addr = server.local_addr();
    let url = format_http_url(local_addr);

    let runs_json: Vec<Value> = discovery
        .runs
        .iter()
        .map(|r| -> CliResult<Value> {
            Ok(json!({
                "run_id": r.run_id,
                "profile": to_json!(&r.profile),
                "latest_epoch": r.latest_epoch,
                "epochs": r.epochs,
                "latest_planet_id": r.latest_planet_id.0.to_hex(),
            }))
        })
        .collect::<CliResult<_>>()?;
    let rejected_json: Vec<Value> = discovery
        .rejected
        .iter()
        .map(|r| {
            json!({
                "name": r.name,
                "reason": r.reason,
            })
        })
        .collect();

    let mut report = json!({
        "command": "serve",
        "url": url,
        "bind": local_addr.to_string(),
        "allow_non_loopback": allow_non_loopback,
        "max_cache_mb": max_cache_mb,
        "tile_cache_mb": tile_cache_mb,
        "runs_root": runs_root.display().to_string(),
        "runs": runs_json,
        "rejected": rejected_json,
        "once_check": once_check,
        "launcher": {
            "enabled": !read_only,
            "log_dir": (!read_only).then(|| log_dir.display().to_string()),
        },
    });

    if once_check {
        let probe_addr = loopback_probe_addr(local_addr);
        let runs_resp = http_get(probe_addr, "/api/v3/runs")?;
        if runs_resp.status != 200 {
            server.shutdown();
            return Err(CliError::new(format!(
                "once-check GET /api/v3/runs returned HTTP {}: {}",
                runs_resp.status,
                String::from_utf8_lossy(&runs_resp.body)
            )));
        }
        let runs_cors_absent = !runs_resp.has_cors_headers();
        if !runs_cors_absent {
            server.shutdown();
            return Err(CliError::new(
                "once-check failed D-10 safety check: unexpected Access-Control-Allow-* header",
            ));
        }
        let runs_body: Value = serde_json::from_slice(&runs_resp.body)?;
        let runs_reported = runs_body
            .get("runs")
            .and_then(Value::as_array)
            .map(Vec::len)
            .ok_or_else(|| {
                CliError::new("once-check /api/v3/runs response missing 'runs' array")
            })?;

        let layers_resp = http_get(probe_addr, "/api/v3/layers")?;
        if layers_resp.status != 200 {
            server.shutdown();
            return Err(CliError::new(format!(
                "once-check GET /api/v3/layers returned HTTP {}",
                layers_resp.status
            )));
        }
        let layers_body: Value = serde_json::from_slice(&layers_resp.body)?;
        let layer_count = layers_body
            .get("layer_count")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                CliError::new("once-check /api/v3/layers response missing 'layer_count'")
            })?;

        let jobs_resp = http_get(probe_addr, "/api/v3/jobs")?;
        let jobs_enabled = serde_json::from_slice::<Value>(&jobs_resp.body)
            .ok()
            .and_then(|v| v.get("enabled").and_then(Value::as_bool));
        if jobs_resp.status != 200 || jobs_enabled != Some(!read_only) {
            server.shutdown();
            return Err(CliError::new(format!(
                "once-check GET /api/v3/jobs returned HTTP {} with enabled {jobs_enabled:?} \
                 (expected {})",
                jobs_resp.status, !read_only
            )));
        }

        server.shutdown();
        if !read_only && !log_dir_given {
            // A health check launches nothing: drop the empty default log directory again
            // (`remove_dir` never removes a directory that holds anything).
            let _ = std::fs::remove_dir(&log_dir);
        }
        report["health_check"] = json!({
            "runs_endpoint": "/api/v3/runs",
            "runs_status": runs_resp.status,
            "runs_reported": runs_reported,
            "layers_endpoint": "/api/v3/layers",
            "layers_status": layers_resp.status,
            "layer_count": layer_count,
            "jobs_endpoint": "/api/v3/jobs",
            "jobs_enabled": !read_only,
            "cors_headers_absent": runs_cors_absent
                && !layers_resp.has_cors_headers()
                && !jobs_resp.has_cors_headers(),
        });
        return Ok(Output::Json(report));
    }

    let text = serde_json::to_string_pretty(&report)?;
    println!("{text}");
    std::io::stdout().flush()?;

    // Keep the server live until the process receives a termination signal.
    let _keep_alive = server;
    loop {
        std::thread::park();
    }
}

fn format_http_url(addr: SocketAddr) -> String {
    match addr.ip() {
        IpAddr::V4(ip) => format!("http://{ip}:{}", addr.port()),
        IpAddr::V6(ip) => format!("http://[{ip}]:{}", addr.port()),
    }
}

fn loopback_probe_addr(addr: SocketAddr) -> SocketAddr {
    let ip = match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        other => other,
    };
    SocketAddr::new(ip, addr.port())
}

struct HttpProbeResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpProbeResponse {
    fn has_cors_headers(&self) -> bool {
        self.headers
            .iter()
            .any(|(k, _)| k.starts_with("access-control-allow-"))
    }
}

fn http_get(addr: SocketAddr, target: &str) -> CliResult<HttpProbeResponse> {
    let mut sock = TcpStream::connect_timeout(&addr, PROBE_TIMEOUT)?;
    sock.set_read_timeout(Some(PROBE_TIMEOUT))?;
    sock.set_write_timeout(Some(PROBE_TIMEOUT))?;
    write!(
        sock,
        "GET {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )?;
    sock.flush()?;

    let mut raw = Vec::new();
    sock.read_to_end(&mut raw)?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| CliError::new(format!("malformed HTTP response from {target}")))?;
    let head = std::str::from_utf8(&raw[..split])
        .map_err(|e| CliError::new(format!("non-UTF-8 HTTP response head: {e}")))?;
    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| CliError::new("empty HTTP status line"))?;
    let status: u16 = status_line
        .split(' ')
        .nth(1)
        .ok_or_else(|| CliError::new(format!("malformed HTTP status line '{status_line}'")))?
        .parse()
        .map_err(|_| CliError::new(format!("invalid HTTP status code in '{status_line}'")))?;
    let headers = lines
        .filter_map(|line| {
            let (k, v) = line.split_once(':')?;
            Some((k.trim().to_ascii_lowercase(), v.trim().to_string()))
        })
        .collect();
    Ok(HttpProbeResponse {
        status,
        headers,
        body: raw[split + 4..].to_vec(),
    })
}
