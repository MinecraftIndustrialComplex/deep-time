// SPDX-License-Identifier: MPL-2.0
//! `v3 serve`: start the store-mediated Studio v3 HTTP server (Decision D-10).
//!
//! Binds `127.0.0.1:<port>` by default (default port 8643) and refuses any non-loopback bind
//! address unless `--allow-non-loopback` is explicitly supplied. Prints a single startup JSON
//! document containing the bound URL, `runs_root`, and discovered runs. With `--once-check`,
//! binds the server, verifies `GET /api/v3/runs` and `GET /api/v3/layers` over loopback TCP
//! (including D-10 absence of CORS headers), shuts down cleanly, prints the JSON report, and
//! exits 0.

use super::args::Args;
use super::{CliError, CliResult, Output, to_json};
use deeptime_studio::v3::server::DEFAULT_PORT;
use deeptime_studio::v3::{
    StudioServerConfig, StudioStoreConfig, StudioStoreService, StudioV3Server,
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
        &["--runs-root", "--bind", "--port", "--max-cache-mb"],
        &["--allow-non-loopback", "--once-check"],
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
    let allow_non_loopback = a.flag("--allow-non-loopback");
    let once_check = a.flag("--once-check");

    let bind = SocketAddr::new(bind_ip, port);
    if !bind.ip().is_loopback() && !allow_non_loopback {
        return Err(CliError::new(format!(
            "refusing to bind non-loopback address {bind} without --allow-non-loopback \
             (Decision D-10: Studio v3 has no authentication)"
        )));
    }

    let service = Arc::new(StudioStoreService::new(StudioStoreConfig::new(
        &runs_root,
        max_cache_bytes,
    ))?);
    let discovery = service.discover()?;

    let server = StudioV3Server::start(
        StudioServerConfig {
            bind,
            allow_non_loopback,
        },
        service.clone(),
    )?;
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
        "runs_root": runs_root.display().to_string(),
        "runs": runs_json,
        "rejected": rejected_json,
        "once_check": once_check,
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

        server.shutdown();
        report["health_check"] = json!({
            "runs_endpoint": "/api/v3/runs",
            "runs_status": runs_resp.status,
            "runs_reported": runs_reported,
            "layers_endpoint": "/api/v3/layers",
            "layers_status": layers_resp.status,
            "layer_count": layer_count,
            "cors_headers_absent": runs_cors_absent && !layers_resp.has_cors_headers(),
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
