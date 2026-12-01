// SPDX-License-Identifier: MPL-2.0
//! Loopback-first HTTP/1.1 server for the v3 API (Round 2 P1-10 item 6, network safety).
//!
//! * Binds `127.0.0.1` by default. A non-loopback address is refused unless the configuration
//!   sets `allow_non_loopback`, because the API has no authentication.
//! * Never sends any `Access-Control-Allow-*` header, so a page from another origin open in the
//!   same browser cannot read responses. The API exposes no state-changing method; every method
//!   other than `GET` is answered with `405`.
//! * One short-lived thread per connection, `Connection: close`, bounded request heads and
//!   socket timeouts. No simulation ever runs in this process.

use super::api::{self, ApiError, ApiResponse};
use super::store::StudioStoreService;
use deeptime_model::{DeepTimeError, DeepTimeResult};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Default v3 Studio port.
pub const DEFAULT_PORT: u16 = 8643;
/// Maximum bytes of a request line plus headers.
pub const MAX_REQUEST_HEAD_BYTES: usize = 16 * 1024;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(30);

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

impl StudioV3Server {
    pub fn start(
        config: StudioServerConfig,
        service: Arc<StudioStoreService>,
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
                    let svc = service.clone();
                    // A failed spawn drops (closes) the connection; the client sees a reset.
                    let _ = thread::Builder::new()
                        .name("deeptime-studio-v3-conn".to_string())
                        .spawn(move || serve_connection(stream, &svc));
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
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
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

/// Reads the request line and headers; returns `(method, target)`.
fn read_head(stream: &TcpStream) -> Result<(String, String), ApiError> {
    let mut reader = BufReader::new(stream.take(MAX_REQUEST_HEAD_BYTES as u64 + 1));
    let mut total = 0usize;
    let mut request_line = String::new();
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).map_err(|e| ApiError {
            status: 400,
            error: DeepTimeError::invalid_config(format!("unreadable request head: {e}")),
        })?;
        total += n;
        if total > MAX_REQUEST_HEAD_BYTES {
            return Err(ApiError {
                status: 413,
                error: DeepTimeError::invalid_config(format!(
                    "request head exceeds {MAX_REQUEST_HEAD_BYTES} bytes"
                )),
            });
        }
        if n == 0 {
            return Err(ApiError {
                status: 400,
                error: DeepTimeError::invalid_config("connection closed inside request head"),
            });
        }
        if request_line.is_empty() {
            request_line = line.trim_end().to_string();
            continue;
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
    }
    let mut parts = request_line.split(' ');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(method), Some(target), Some(version), None)
            if version.starts_with("HTTP/1.") && target.starts_with('/') =>
        {
            Ok((method.to_string(), target.to_string()))
        }
        _ => Err(ApiError {
            status: 400,
            error: DeepTimeError::invalid_config("malformed HTTP request line"),
        }),
    }
}

fn serve_connection(mut stream: TcpStream, svc: &StudioStoreService) {
    let _ = stream.set_read_timeout(Some(SOCKET_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SOCKET_TIMEOUT));
    let resp = match read_head(&stream) {
        Ok((method, target)) => api::handle(svc, &method, &target),
        Err(e) => api::error_response(&e),
    };
    // The client may already have gone away; there is no one left to report a write error to.
    let _ = write_response(&mut stream, &resp);
}
