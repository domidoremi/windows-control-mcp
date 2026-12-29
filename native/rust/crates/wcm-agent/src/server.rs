use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use wcm_core::{
    Runtime, SERVER_VERSION, apply_evidence_level, now_ms, resolve_automation_profile,
};

pub const DEFAULT_MAX_CONCURRENT_CONNECTIONS: usize = 64;
pub const MAX_REQUEST_LINE_BYTES: usize = 4 * 1024;
pub const MAX_HEADER_COUNT: usize = 64;
pub const MAX_HEADER_LINE_BYTES: usize = 8 * 1024;
pub const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

pub struct AgentServer {
    listener: TcpListener,
    local_addr: SocketAddr,
    runtime: Arc<Runtime>,
    token: Arc<String>,
    started_at: i64,
    shutdown: Arc<AtomicBool>,
    max_concurrent_connections: usize,
    active_connections: Arc<AtomicUsize>,
}

impl AgentServer {
    pub fn bind(host: &str, port: u16, runtime: Runtime, token: String) -> std::io::Result<Self> {
        let listener = TcpListener::bind((host, port))?;
        let local_addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            local_addr,
            runtime: Arc::new(runtime.with_agent_host()),
            token: Arc::new(token),
            started_at: now_ms(),
            shutdown: Arc::new(AtomicBool::new(false)),
            max_concurrent_connections: DEFAULT_MAX_CONCURRENT_CONNECTIONS,
            active_connections: Arc::new(AtomicUsize::new(0)),
        })
    }

    pub fn with_max_concurrent_connections(mut self, max: usize) -> Self {
        self.max_concurrent_connections = max.max(1);
        self
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn shutdown_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.shutdown)
    }

    pub fn serve(self) -> std::io::Result<()> {
        while !self.shutdown.load(Ordering::Relaxed) {
            match self.listener.accept() {
                Ok((mut stream, _peer)) => {
                    let Some(guard) = ConnectionGuard::try_acquire(
                        Arc::clone(&self.active_connections),
                        self.max_concurrent_connections,
                    ) else {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                        let _ = write_json(
                            &mut stream,
                            503,
                            "Service Unavailable",
                            &json!({ "ok": false, "error": "too many concurrent connections" }),
                        );
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
                        let mut discard = [0u8; 512];
                        let _ = stream.read(&mut discard);
                        continue;
                    };
                    let rt = Arc::clone(&self.runtime);
                    let tok = Arc::clone(&self.token);
                    let started = self.started_at;
                    thread::spawn(move || {
                        let _guard = guard;
                        let _ = handle_connection(stream, &rt, &tok, started);
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(15));
                }
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }
}

struct ConnectionGuard {
    active: Arc<AtomicUsize>,
}

impl ConnectionGuard {
    fn try_acquire(active: Arc<AtomicUsize>, limit: usize) -> Option<Self> {
        let mut current = active.load(Ordering::Acquire);
        loop {
            if current >= limit {
                return None;
            }
            match active.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(Self { active }),
                Err(observed) => current = observed,
            }
        }
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

enum BoundedLine {
    Eof,
    Line(String),
    TooLong,
    InvalidUtf8,
}

fn read_bounded_line<R: BufRead>(reader: &mut R, max_bytes: usize) -> std::io::Result<BoundedLine> {
    let mut buf = Vec::new();
    let n = reader
        .by_ref()
        .take((max_bytes + 1) as u64)
        .read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(BoundedLine::Eof);
    }
    if buf.len() > max_bytes {
        return Ok(BoundedLine::TooLong);
    }
    match String::from_utf8(buf) {
        Ok(line) => Ok(BoundedLine::Line(line)),
        Err(_) => Ok(BoundedLine::InvalidUtf8),
    }
}

pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff: u8 = u8::from(a.len() != b.len());
    for i in 0..max_len {
        let ba = if i < a.len() { a[i] } else { 0 };
        let bb = if i < b.len() { b[i] } else { 0 };
        diff |= ba ^ bb;
    }
    diff == 0
}

fn handle_connection(
    mut stream: TcpStream,
    runtime: &Runtime,
    expected_token: &str,
    started_at: i64,
) -> std::io::Result<()> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut reader = BufReader::new(stream.try_clone()?);
    let request_line = match read_bounded_line(&mut reader, MAX_REQUEST_LINE_BYTES)? {
        BoundedLine::Eof => return Ok(()),
        BoundedLine::TooLong => {
            return write_json(
                &mut stream,
                414,
                "URI Too Long",
                &json!({ "ok": false, "error": "request line too long" }),
            );
        }
        BoundedLine::InvalidUtf8 => {
            return write_json(
                &mut stream,
                400,
                "Bad Request",
                &json!({ "ok": false, "error": "invalid utf-8 in request line" }),
            );
        }
        BoundedLine::Line(line) => line,
    };
    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(path), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return write_json(
            &mut stream,
            400,
            "Bad Request",
            &json!({ "ok": false, "error": "malformed request line" }),
        );
    };
    if !version.starts_with("HTTP/") {
        return write_json(
            &mut stream,
            400,
            "Bad Request",
            &json!({ "ok": false, "error": "unsupported http version" }),
        );
    }

    let mut content_length: Option<usize> = None;
    let mut auth_header: Option<String> = None;
    let mut header_count: usize = 0;
    loop {
        let line = match read_bounded_line(&mut reader, MAX_HEADER_LINE_BYTES)? {
            BoundedLine::Eof => {
                return write_json(
                    &mut stream,
                    400,
                    "Bad Request",
                    &json!({ "ok": false, "error": "incomplete request headers" }),
                );
            }
            BoundedLine::TooLong => {
                return write_json(
                    &mut stream,
                    431,
                    "Request Header Fields Too Large",
                    &json!({ "ok": false, "error": "request header line too large" }),
                );
            }
            BoundedLine::InvalidUtf8 => {
                return write_json(
                    &mut stream,
                    400,
                    "Bad Request",
                    &json!({ "ok": false, "error": "invalid utf-8 in header" }),
                );
            }
            BoundedLine::Line(line) => line,
        };
        if line == "\r\n" || line == "\n" {
            break;
        }
        header_count += 1;
        if header_count > MAX_HEADER_COUNT {
            return write_json(
                &mut stream,
                431,
                "Request Header Fields Too Large",
                &json!({ "ok": false, "error": "too many request headers" }),
            );
        }
        let Some((k, v)) = line.split_once(':') else {
            return write_json(
                &mut stream,
                400,
                "Bad Request",
                &json!({ "ok": false, "error": "malformed header" }),
            );
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        if key == "content-length" {
            let parsed: u64 = match val.parse() {
                Ok(n) => n,
                Err(_) => {
                    return write_json(
                        &mut stream,
                        400,
                        "Bad Request",
                        &json!({ "ok": false, "error": "invalid content-length" }),
                    );
                }
            };
            if parsed > MAX_BODY_BYTES as u64 {
                return write_json(
                    &mut stream,
                    413,
                    "Payload Too Large",
                    &json!({ "ok": false, "error": "payload too large" }),
                );
            }
            let parsed_usize = parsed as usize;
            if let Some(prev) = content_length
                && prev != parsed_usize
            {
                return write_json(
                    &mut stream,
                    400,
                    "Bad Request",
                    &json!({ "ok": false, "error": "conflicting content-length" }),
                );
            }
            content_length = Some(parsed_usize);
        } else if key == "authorization" {
            auth_header = Some(val.to_string());
        }
    }

    let content_length = content_length.unwrap_or(0);
    let mut body = vec![0u8; content_length];
    if content_length > 0
        && let Err(err) = reader.read_exact(&mut body)
    {
        if err.kind() == ErrorKind::UnexpectedEof {
            return write_json(
                &mut stream,
                400,
                "Bad Request",
                &json!({ "ok": false, "error": "incomplete request body" }),
            );
        }
        return Err(err);
    }

    if method == "GET" && path == "/health" {
        let payload = json!({
            "ok": true,
            "service": "windows-control-agent",
            "version": SERVER_VERSION,
            "nativeRuntime": "rust",
            "pid": std::process::id(),
            "uptimeMs": now_ms().saturating_sub(started_at),
            "automationProfile": resolve_automation_profile(runtime.env()),
        });
        return write_json(&mut stream, 200, "OK", &payload);
    }

    // /tools and /call require Bearer authentication
    let authorized = auth_header
        .as_deref()
        .and_then(|h| h.strip_prefix("Bearer "))
        .is_some_and(|tok| {
            !expected_token.is_empty() && constant_time_eq(tok.as_bytes(), expected_token.as_bytes())
        });
    if !authorized {
        return write_json(
            &mut stream,
            401,
            "Unauthorized",
            &json!({ "ok": false, "error": "unauthorized" }),
        );
    }

    if method == "GET" && path == "/tools" {
        let tools: Vec<Value> = runtime
            .list_tools()
            .into_iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "title": t.title,
                    "capability": t.capability,
                    "provider": t.provider,
                    "risk": t.risk.as_str(),
                })
            })
            .collect();
        return write_json(&mut stream, 200, "OK", &json!({ "ok": true, "tools": tools }));
    }

    if method == "POST" && path == "/call" {
        let req: Value = match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(err) => {
                return write_json(
                    &mut stream,
                    400,
                    "Bad Request",
                    &json!({ "ok": false, "error": format!("invalid json: {err}") }),
                );
            }
        };
        let name = req.get("name").and_then(Value::as_str).unwrap_or("");
        let arguments = req.get("arguments").cloned().unwrap_or_else(|| json!({}));
        let evidence_level = req
            .get("evidenceLevel")
            .and_then(Value::as_str)
            .or_else(|| arguments.get("evidenceLevel").and_then(Value::as_str));
        let max_tokens = req
            .get("maxOutputTokens")
            .or_else(|| arguments.get("maxOutputTokens"));
        let raw = runtime.run_tool(name, &arguments);
        let result = apply_evidence_level(raw, evidence_level, max_tokens);
        return write_json(&mut stream, 200, "OK", &Value::Object(result));
    }

    write_json(
        &mut stream,
        404,
        "Not Found",
        &json!({ "ok": false, "error": "not found" }),
    )
}

fn write_json(stream: &mut TcpStream, status: u16, reason: &str, body: &Value) -> std::io::Result<()> {
    let encoded = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        encoded.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(&encoded)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::atomic::Ordering;
    use std::thread;
    use std::time::Duration;

    use serde_json::{Value, json};
    use wcm_core::{Runtime, RuntimeEnv};

    use super::*;

    fn start_test_server(token: &str, max_conns: usize) -> (SocketAddr, Arc<AtomicBool>, thread::JoinHandle<()>) {
        let runtime = Runtime::new(RuntimeEnv::new());
        let srv = AgentServer::bind("127.0.0.1", 0, runtime, token.to_string())
            .unwrap()
            .with_max_concurrent_connections(max_conns);
        let addr = srv.local_addr();
        let shutdown = srv.shutdown_handle();
        let handle = thread::spawn(move || {
            let _ = srv.serve();
        });
        (addr, shutdown, handle)
    }

    fn send_raw(addr: SocketAddr, req: &[u8]) -> (u16, Value) {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        stream.write_all(req).unwrap();
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let mut resp = String::new();
        stream.read_to_string(&mut resp).unwrap();
        let (head, body) = resp.split_once("\r\n\r\n").unwrap();
        let status: u16 = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        (status, serde_json::from_str(body).unwrap())
    }

    #[test]
    fn constant_time_eq_checks_content_and_length() {
        assert!(constant_time_eq(b"secret-123", b"secret-123"));
        assert!(!constant_time_eq(b"secret-123", b"secret-124"));
        assert!(!constant_time_eq(b"secret-123", b"secret-12"));
        assert!(!constant_time_eq(b"", b"a"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn provider_health_reports_the_running_agent_host() {
        let (addr, shutdown, handle) = start_test_server("test", 8);
        let health = send_raw(addr, b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n");
        let body = json!({
            "name": "provider.health",
            "arguments": { "providers": ["agent"] },
            "evidenceLevel": "standard",
        })
        .to_string();
        let request = format!(
            "POST /call HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer test\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let (status, result) = send_raw(addr, request.as_bytes());
        shutdown.store(true, Ordering::Relaxed);
        handle.join().unwrap();

        assert_eq!(health.0, 200);
        assert_eq!(status, 200);
        assert_eq!(result["ok"], true);
        let providers = &result["data"]["providers"];
        assert_eq!(providers.as_object().unwrap().len(), 1);
        assert_eq!(providers["agent"]["status"], "running");
        assert_eq!(providers["agent"]["hostedByCurrentProcess"], true);
        assert_eq!(providers["agent"]["pid"], health.1["pid"]);
    }

    #[test]
    fn health_requires_a_blank_line_after_request_headers() {
        let (addr, shutdown, handle) = start_test_server("test", 8);
        let missing = send_raw(addr, b"GET /health HTTP/1.1\r\nHost: localhost\r\n");
        let complete = send_raw(addr, b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n");
        shutdown.store(true, Ordering::Relaxed);
        handle.join().unwrap();

        assert_eq!(missing.0, 400);
        assert_eq!(missing.1["error"], "incomplete request headers");
        assert_eq!(complete.0, 200);
        assert_eq!(complete.1["ok"], true);
    }

    #[test]
    fn rejects_malformed_request_and_content_length_with_400() {
        let (addr, shutdown, handle) = start_test_server("tok-400", 8);

        let (code, body) = send_raw(addr, b"BADREQUEST\r\n\r\n");
        assert_eq!(code, 400);
        assert_eq!(body["ok"], json!(false));

        let (code, body) = send_raw(
            addr,
            b"POST /call HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: not-a-number\r\n\r\n",
        );
        assert_eq!(code, 400);
        assert_eq!(body["error"], json!("invalid content-length"));

        let (code, body) = send_raw(
            addr,
            b"POST /call HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\nhello",
        );
        assert_eq!(code, 400);
        assert_eq!(body["error"], json!("conflicting content-length"));

        let (code, body) = send_raw(
            addr,
            b"POST /call HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 20\r\n\r\nshort",
        );
        assert_eq!(code, 400);
        assert_eq!(body["error"], json!("incomplete request body"));

        shutdown.store(true, Ordering::Relaxed);
        handle.join().unwrap();
    }

    #[test]
    fn rejects_oversized_payload_with_413() {
        let (addr, shutdown, handle) = start_test_server("tok-413", 8);
        let too_big = MAX_BODY_BYTES + 1;
        let req = format!(
            "POST /call HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer tok-413\r\nContent-Length: {too_big}\r\n\r\n"
        );
        let (code, body) = send_raw(addr, req.as_bytes());
        assert_eq!(code, 413);
        assert_eq!(body["ok"], json!(false));
        assert_eq!(body["error"], json!("payload too large"));

        shutdown.store(true, Ordering::Relaxed);
        handle.join().unwrap();
    }

    #[test]
    fn rejects_oversized_request_line_and_headers_with_414_and_431() {
        let (addr, shutdown, handle) = start_test_server("tok-431", 8);

        // 414: request line exceeds MAX_REQUEST_LINE_BYTES
        let long_path = "a".repeat(MAX_REQUEST_LINE_BYTES + 32);
        let req_414 = format!("GET /{long_path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        let (code, _) = send_raw(addr, req_414.as_bytes());
        assert_eq!(code, 414);

        // 431: single header line exceeds MAX_HEADER_LINE_BYTES
        let long_val = "x".repeat(MAX_HEADER_LINE_BYTES + 32);
        let req_431_line = format!("GET /health HTTP/1.1\r\nX-Big: {long_val}\r\n\r\n");
        let (code, _) = send_raw(addr, req_431_line.as_bytes());
        assert_eq!(code, 431);

        // 431: header count exceeds MAX_HEADER_COUNT
        let mut req_431_count = String::from("GET /health HTTP/1.1\r\n");
        for i in 0..=MAX_HEADER_COUNT {
            req_431_count.push_str(&format!("X-H-{i}: v\r\n"));
        }
        req_431_count.push_str("\r\n");
        let (code, _) = send_raw(addr, req_431_count.as_bytes());
        assert_eq!(code, 431);

        shutdown.store(true, Ordering::Relaxed);
        handle.join().unwrap();
    }

    #[test]
    fn enforces_concurrency_limit_with_503_and_recovers() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let srv = AgentServer::bind("127.0.0.1", 0, runtime, "tok-503".to_string())
            .unwrap()
            .with_max_concurrent_connections(1);
        let active_connections = Arc::clone(&srv.active_connections);
        let addr = srv.local_addr();
        let shutdown = srv.shutdown_handle();
        let handle = thread::spawn(move || {
            let _ = srv.serve();
        });
        let wait_for_active_connections = |expected: usize| {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            loop {
                let observed = active_connections.load(Ordering::Acquire);
                if observed == expected {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "expected {expected} active connections, observed {observed}"
                );
                thread::sleep(Duration::from_millis(5));
            }
        };

        // Hold the single allowed slot open with an incomplete request.
        let mut held = TcpStream::connect(addr).unwrap();
        held.write_all(b"GET /health HTTP/1.1\r\n").unwrap();
        wait_for_active_connections(1);

        let (code, body) = send_raw(addr, b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert_eq!(code, 503);
        assert_eq!(body["error"], json!("too many concurrent connections"));

        // Release the held connection and verify the server accepts again.
        drop(held);
        wait_for_active_connections(0);
        let (code, body) = send_raw(addr, b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert_eq!(code, 200);
        assert_eq!(body["ok"], json!(true));

        shutdown.store(true, Ordering::Relaxed);
        handle.join().unwrap();
    }
}
