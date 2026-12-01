// SPDX-License-Identifier: MPL-2.0
//! Loopback-first HTTP/1.1 server for the v3 API (Round 2 P1-10 item 6, network safety).
//!
//! * Binds `127.0.0.1` by default. A non-loopback address is refused unless the configuration
//!   sets `allow_non_loopback`, because the API has no authentication.
//! * Never sends any `Access-Control-Allow-*` header, so a page from another origin open in the
//!   same browser cannot read responses.
//! * [`StudioV3Server::start`] is strictly read-only: every method other than `GET` is answered
//!   with `405` and no request body is ever read.
//! * [`StudioV3Server::start_with_launcher`] additionally serves the job `POST`s. A `POST` is
//!   refused with `403` unless it is same-origin: a `Sec-Fetch-Site` other than `same-origin` or
//!   `none`, an `Origin` that is not this server's own loopback origin, or a `Host` that is not
//!   one of this server's own names (a DNS-rebinding page) is rejected before any body is read.
//!   Bodies are bounded to [`MAX_REQUEST_BODY_BYTES`] and must declare `Content-Length`.
//! * One short-lived thread per connection, `Connection: close`, bounded request heads and
//!   socket timeouts. No simulation ever runs in this process.

use super::api::{self, ApiError, ApiResponse};
use super::jobs::JobService;
use super::launcher::ChildRunLauncher;
use super::store::StudioStoreService;
use deeptime_model::{DeepTimeError, DeepTimeResult};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Default v3 Studio port.
pub const DEFAULT_PORT: u16 = 8643;
/// Maximum bytes of a request line plus headers.
pub const MAX_REQUEST_HEAD_BYTES: usize = 16 * 1024;
/// Maximum bytes of a `POST` body (interactive servers only).
pub const MAX_REQUEST_BODY_BYTES: usize = 16 * 1024;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(30);
/// Unread request input discarded at most after a response, before closing.
const DRAIN_LIMIT_BYTES: u64 = 64 * 1024;
const DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

/// Server configuration.
#[derive(Clone, Debug)]
pub struct StudioServerConfig {
    pub bind: SocketAddr,
    /// Explicit opt-in required to bind any non-loopback address.
    pub allow_non_loopback: bool,
}

impl Default for StudioServerConfig {
    fn default() -> Self {
        Self {
            bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_PORT),
            allow_non_loopback: false,
        }
    }
}

impl StudioServerConfig {
    /// Loopback on `port` (`0` picks a free port).
    pub fn loopback(port: u16) -> Self {
        Self {
            bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
            allow_non_loopback: false,
        }
    }
}

/// A running v3 server. Dropping it (or calling [`StudioV3Server::shutdown`]) stops accepting.
pub struct StudioV3Server {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
}

/// Per-connection context shared by every connection thread.
struct Ctx {
    svc: Arc<StudioStoreService>,
    jobs: Option<Arc<JobService>>,
    /// `host:port` spellings this server answers to; a `POST` must carry one of them as `Host`
    /// and (when present) `http://<one of them>` as `Origin`.
    own_hosts: Vec<String>,
}

impl StudioV3Server {
    /// Read-only server: `GET` only, every other method is `405`.
    pub fn start(
        config: StudioServerConfig,
        service: Arc<StudioStoreService>,
    ) -> DeepTimeResult<Self> {
        Self::start_inner(config, service, None)
    }

    /// Interactive server: the read-only API plus same-origin job `POST`s that launch and cancel
    /// isolated `deeptime-cli` child runs through `launcher`.
    pub fn start_with_launcher(
        config: StudioServerConfig,
        service: Arc<StudioStoreService>,
        launcher: Arc<ChildRunLauncher>,
    ) -> DeepTimeResult<Self> {
        Self::start_inner(config, service, Some(Arc::new(JobService::new(launcher))))
    }

    fn start_inner(
        config: StudioServerConfig,
        service: Arc<StudioStoreService>,
        jobs: Option<Arc<JobService>>,
    ) -> DeepTimeResult<Self> {
        if !config.bind.ip().is_loopback() && !config.allow_non_loopback {
            return Err(DeepTimeError::invalid_config(format!(
                "refusing to bind non-loopback address {} without allow_non_loopback: the v3 \
                 API has no authentication",
                config.bind
            )));
        }
        let listener = TcpListener::bind(config.bind)?;
        let addr = listener.local_addr()?;
        let ctx = Arc::new(Ctx {
            svc: service,
            jobs,
            own_hosts: own_hosts(addr),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let accept = thread::Builder::new()
            .name("deeptime-studio-v3-accept".to_string())
            .spawn(move || {
                for conn in listener.incoming() {
                    if stop_flag.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(stream) = conn else { continue };
                    let ctx = ctx.clone();
                    // A failed spawn drops (closes) the connection; the client sees a reset.
                    let _ = thread::Builder::new()
                        .name("deeptime-studio-v3-conn".to_string())
                        .spawn(move || serve_connection(stream, &ctx));
                }
            })?;
        Ok(Self {
            addr,
            stop,
            accept: Some(accept),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn shutdown(mut self) {
        self.stop_accepting();
    }

    fn stop_accepting(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Wake the blocking accept so it observes the flag.
        let _ = TcpStream::connect(self.addr);
        if let Some(h) = self.accept.take() {
            let _ = h.join();
        }
    }
}

impl Drop for StudioV3Server {
    fn drop(&mut self) {
        if self.accept.is_some() {
            self.stop_accepting();
        }
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Entity",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

/// Serializes `resp` with the fixed safety headers. No CORS header is ever emitted.
pub fn write_response(out: &mut impl Write, resp: &ApiResponse) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\nConnection: close\r\n",
        resp.status,
        reason(resp.status),
        resp.content_type,
        resp.body.len()
    );
    for (k, v) in &resp.headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    out.write_all(head.as_bytes())?;
    out.write_all(&resp.body)?;
    out.flush()
}

/// `host:port` names of a bound address: the loopback names for a loopback or unspecified bind,
/// plus the literal bound address.
fn own_hosts(addr: SocketAddr) -> Vec<String> {
    let port = addr.port();
    let mut hosts = Vec::new();
    if addr.ip().is_loopback() || addr.ip().is_unspecified() {
        hosts.push(format!("127.0.0.1:{port}"));
        hosts.push(format!("localhost:{port}"));
        hosts.push(format!("[::1]:{port}"));
    }
    let literal = match addr.ip() {
        IpAddr::V4(ip) => format!("{ip}:{port}"),
        IpAddr::V6(ip) => format!("[{ip}]:{port}"),
    };
    if !addr.ip().is_unspecified() && !hosts.contains(&literal) {
        hosts.push(literal);
    }
    hosts
}

/// A parsed request head.
struct Head {
    method: String,
    target: String,
    /// `(lowercase name, trimmed value)` in arrival order.
    headers: Vec<(String, String)>,
}

impl Head {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    fn count(&self, name: &str) -> usize {
        self.headers.iter().filter(|(k, _)| k == name).count()
    }
}

fn bad(status: u16, msg: impl Into<String>) -> ApiError {
    ApiError {
        status,
        error: DeepTimeError::invalid_config(msg),
    }
}

type Reader<'a> = BufReader<std::io::Take<&'a TcpStream>>;

/// Reads the request line and headers (bounded to [`MAX_REQUEST_HEAD_BYTES`]).
fn read_head<'a>(stream: &'a TcpStream) -> (Reader<'a>, Result<Head, ApiError>) {
    let mut reader = BufReader::new(stream.take(MAX_REQUEST_HEAD_BYTES as u64 + 1));
    let head = parse_head(&mut reader);
    (reader, head)
}

fn parse_head(reader: &mut Reader<'_>) -> Result<Head, ApiError> {
    let mut total = 0usize;
    let mut request_line = String::new();
    let mut headers = Vec::new();
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| bad(400, format!("unreadable request head: {e}")))?;
        total += n;
        if total > MAX_REQUEST_HEAD_BYTES {
            return Err(bad(
                413,
                format!("request head exceeds {MAX_REQUEST_HEAD_BYTES} bytes"),
            ));
        }
        if n == 0 {
            return Err(bad(400, "connection closed inside request head"));
        }
        if request_line.is_empty() {
            request_line = line.trim_end().to_string();
            continue;
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    let mut parts = request_line.split(' ');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(method), Some(target), Some(version), None)
            if version.starts_with("HTTP/1.") && target.starts_with('/') =>
        {
            Ok(Head {
                method: method.to_string(),
                target: target.to_string(),
                headers,
            })
        }
        _ => Err(bad(400, "malformed HTTP request line")),
    }
}

/// Same-origin guard for state-changing requests (CSRF and DNS rebinding).
fn check_same_origin(head: &Head, own_hosts: &[String]) -> Result<(), ApiError> {
    if let Some(site) = head.header("sec-fetch-site")
        && !matches!(site.to_ascii_lowercase().as_str(), "same-origin" | "none")
    {
        return Err(bad(
            403,
            format!("cross-site request refused (Sec-Fetch-Site: {site})"),
        ));
    }
    match head.header("host") {
        Some(host) if head.count("host") == 1 && own_hosts.iter().any(|h| h == host) => {}
        other => {
            return Err(bad(
                403,
                format!(
                    "request Host {:?} is not this Studio server ({})",
                    other.unwrap_or(""),
                    own_hosts.join(", ")
                ),
            ));
        }
    }
    if head.count("origin") > 1 {
        return Err(bad(403, "multiple Origin headers"));
    }
    if let Some(origin) = head.header("origin") {
        let ok = origin
            .strip_prefix("http://")
            .is_some_and(|h| own_hosts.iter().any(|own| own == h));
        if !ok {
            return Err(bad(
                403,
                format!("cross-origin request refused (Origin: {origin})"),
            ));
        }
    }
    Ok(())
}

/// Reads exactly `Content-Length` body bytes (bounded) after the head.
fn read_body(reader: &mut Reader<'_>, head: &Head) -> Result<Vec<u8>, ApiError> {
    if head.header("transfer-encoding").is_some() {
        return Err(bad(
            411,
            "Transfer-Encoding bodies are not accepted; send Content-Length",
        ));
    }
    let len = match head.count("content-length") {
        0 => 0usize,
        1 => head
            .header("content-length")
            .and_then(|v| v.parse::<usize>().ok())
            .ok_or_else(|| bad(400, "invalid Content-Length"))?,
        _ => return Err(bad(400, "multiple Content-Length headers")),
    };
    if len > MAX_REQUEST_BODY_BYTES {
        return Err(bad(
            413,
            format!("request body of {len} bytes exceeds {MAX_REQUEST_BODY_BYTES} bytes"),
        ));
    }
    if len > 0 {
        let ct = head
            .header("content-type")
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if ct != "application/json" {
            return Err(bad(
                415,
                "a POST body must be sent as Content-Type: application/json",
            ));
        }
    }
    // Bytes already buffered past the head belong to the body; allow reading the rest only.
    let buffered = reader.buffer().len();
    reader
        .get_mut()
        .set_limit(len.saturating_sub(buffered) as u64);
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).map_err(|e| {
        bad(
            400,
            format!("request body shorter than Content-Length: {e}"),
        )
    })?;
    Ok(body)
}

fn respond(stream: &TcpStream, ctx: &Ctx) -> ApiResponse {
    let (mut reader, head) = read_head(stream);
    let head = match head {
        Ok(h) => h,
        Err(e) => return api::error_response(&e),
    };
    let Some(jobs) = &ctx.jobs else {
        // Read-only server: never reads a body, every non-GET method is 405.
        return api::handle(&ctx.svc, &head.method, &head.target);
    };
    if head.method != "POST" {
        return api::handle_with_jobs(&ctx.svc, jobs, &head.method, &head.target, &[]);
    }
    let body =
        check_same_origin(&head, &ctx.own_hosts).and_then(|()| read_body(&mut reader, &head));
    match body {
        Ok(body) => api::handle_with_jobs(&ctx.svc, jobs, &head.method, &head.target, &body),
        Err(e) => api::error_response(&e),
    }
}

fn serve_connection(mut stream: TcpStream, ctx: &Ctx) {
    let _ = stream.set_read_timeout(Some(SOCKET_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SOCKET_TIMEOUT));
    let resp = respond(&stream, ctx);
    // The client may already have gone away; there is no one left to report a write error to.
    let _ = write_response(&mut stream, &resp);
    // Graceful close: a request refused before its body was read (403, 405, 413, ...) leaves
    // unread bytes, and closing a socket with unread input makes the kernel send RST, which can
    // destroy the response before the client reads it. Half-close, then discard a bounded amount
    // of remaining input for a short while.
    let _ = stream.shutdown(Shutdown::Write);
    let _ = stream.set_read_timeout(Some(DRAIN_TIMEOUT));
    let _ = std::io::copy(&mut (&stream).take(DRAIN_LIMIT_BYTES), &mut std::io::sink());
}
