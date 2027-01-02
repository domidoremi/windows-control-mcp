use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;

#[cfg(windows)]
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::providers::{ProviderError, hash_text_16};
use crate::providers::action_evidence::{DispatchProgress, attach_selection_readback, observe_action};
use crate::providers::window::{SessionObservation, SessionSnapshot};
use crate::result::now_ms;
use crate::types::{JsonObject, RuntimeEnv};

const CDP_TIMEOUT: Duration = Duration::from_millis(2500);

#[cfg(all(test, windows))]
#[path = "dom_browser_fixture.rs"]
mod browser_fixture;
const MAX_HTTP_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_WS_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_WS_CONTROL_PAYLOAD: usize = 125;
const MAX_WS_FRAME_STEPS: usize = 1024;
const MAX_WS_HANDSHAKE_LINE_BYTES: usize = 8 * 1024;
const MAX_WS_HANDSHAKE_HEADERS: usize = 64;
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

static WS_ENTROPY_COUNTER: AtomicU64 = AtomicU64::new(1);

const WS_OPCODE_CONT: u8 = 0x0;
const WS_OPCODE_TEXT: u8 = 0x1;
const WS_OPCODE_CLOSE: u8 = 0x8;
const WS_OPCODE_PING: u8 = 0x9;
const WS_OPCODE_PONG: u8 = 0xA;

pub fn cdp_endpoint(env: &RuntimeEnv) -> Option<String> {
    for key in [
        "WINDOWS_CONTROL_MCP_DOM_CDP_URL",
        "WINDOWS_CONTROL_MCP_CDP_URL",
    ] {
        if let Some(val) = env.get(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    if env
        .get("WINDOWS_CONTROL_MCP_CDP_AUTO_DISCOVER")
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes"))
    {
        let discovered = discover_loopback_cdp_endpoints(
            &[9222, 9223, 9229, 9333],
            Duration::from_millis(150),
        );
        if let Some(first) = discovered.first()
            && let Some(ep) = first.get("endpoint").and_then(Value::as_str)
        {
            return Some(ep.to_string());
        }
    }
    None
}

/// Non-intrusive loopback DevTools discovery across specified local ports.
/// Probes only `127.0.0.1` `/json/version` and `/json/list` without launching or modifying any process.
pub fn discover_loopback_cdp_endpoints(ports: &[u16], timeout: Duration) -> Vec<JsonObject> {
    let mut found = Vec::new();
    for &port in ports.iter().take(16) {
        if port == 0 {
            continue;
        }
        let base = format!("http://127.0.0.1:{port}");
        let version_url = format!("{base}/json/version");
        let Ok(version) = http_get_json_with_timeout(&version_url, timeout) else {
            continue;
        };
        let mut entry = JsonObject::new();
        entry.insert("endpoint".to_string(), json!(base));
        entry.insert("port".to_string(), json!(port));
        entry.insert("loopbackOnly".to_string(), json!(true));
        if let Some(browser) = version.get("Browser").and_then(Value::as_str) {
            entry.insert("browser".to_string(), json!(browser));
        }
        if let Some(proto) = version.get("Protocol-Version").and_then(Value::as_str) {
            entry.insert("protocolVersion".to_string(), json!(proto));
        }
        if let Some(ws_url) = version.get("webSocketDebuggerUrl").and_then(Value::as_str) {
            entry.insert("browserWebSocketUrl".to_string(), json!(ws_url));
        }

        let list_url = format!("http://127.0.0.1:{port}/json/list");
        if let Ok(Value::Array(targets)) = http_get_json_with_timeout(&list_url, timeout) {
            let summaries: Vec<Value> = targets
                .iter()
                .take(16)
                .filter_map(Value::as_object)
                .map(|t| {
                    let mut item = JsonObject::new();
                    for key in ["id", "title", "url", "type", "webSocketDebuggerUrl"] {
                        if let Some(v) = t.get(key) {
                            item.insert(key.to_string(), v.clone());
                        }
                    }
                    Value::Object(item)
                })
                .collect();
            entry.insert("targetCount".to_string(), json!(targets.len()));
            entry.insert("targets".to_string(), Value::Array(summaries));
        }
        found.push(entry);
    }
    found
}

fn parse_loopback_host_port(url: &str) -> Result<(String, u16, String), ProviderError> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("ws://"))
        .ok_or_else(|| {
            ProviderError::new(
                "validation_failed",
                "DOM CDP URL must use http:// or ws:// on loopback.",
                json_err("validation_failed", "DOM CDP URL must use http:// or ws:// on loopback."),
            )
        })?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port_str) = if let Some(stripped) = authority.strip_prefix('[') {
        let Some(end) = stripped.find(']') else {
            return Err(ProviderError::new(
                "validation_failed",
                "Invalid IPv6 host in CDP URL.",
                json_err("validation_failed", "Invalid IPv6 host in CDP URL."),
            ));
        };
        let host = &stripped[..end];
        let port = stripped[end + 1..].strip_prefix(':').unwrap_or("9222");
        (host.to_string(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        (h.to_string(), p)
    } else {
        (authority.to_string(), "9222")
    };

    let lower_host = host.to_ascii_lowercase();
    if lower_host != "127.0.0.1" && lower_host != "localhost" && lower_host != "::1" {
        return Err(ProviderError::new(
            "permission_boundary",
            "DOM CDP provider only permits loopback endpoints (127.0.0.1, localhost, ::1).",
            json_err(
                "permission_boundary",
                "DOM CDP provider only permits loopback endpoints.",
            ),
        ));
    }
    let port: u16 = port_str.parse().map_err(|_| {
        ProviderError::new(
            "validation_failed",
            "Invalid port in CDP URL.",
            json_err("validation_failed", "Invalid port in CDP URL."),
        )
    })?;
    Ok((host, port, path.to_string()))
}

#[derive(Clone, Copy)]
struct CdpDeadline {
    started: Instant,
    budget: Duration,
}

impl CdpDeadline {
    fn new(budget: Duration) -> Self {
        Self { started: Instant::now(), budget }
    }

    fn remaining(self) -> io::Result<Duration> {
        self.budget.checked_sub(self.started.elapsed())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "CDP transport deadline exceeded"))
    }
}

/// Every native read/write consumes the same budget, including partial frames.
struct CdpStream {
    stream: TcpStream,
    deadline: CdpDeadline,
    write_attempted: bool,
}

impl CdpStream {
    fn new(stream: TcpStream, deadline: CdpDeadline) -> Self {
        Self { stream, deadline, write_attempted: false }
    }

    fn try_clone(&self) -> io::Result<Self> {
        Ok(Self::new(self.stream.try_clone()?, self.deadline))
    }
}

impl Read for CdpStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.deadline.remaining()?))?;
        self.stream.read(buffer)
    }
}

impl Write for CdpStream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.deadline.remaining()?))?;
        self.write_attempted = true;
        self.stream.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.deadline.remaining()?;
        self.stream.flush()
    }
}

fn connect_loopback_with_deadline(
    host: &str,
    port: u16,
    deadline: CdpDeadline,
) -> Result<TcpStream, ProviderError> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| ProviderError::unavailable(format!("CDP address resolve failed: {e}")))?
        .collect();
    if addrs.is_empty() {
        return Err(ProviderError::unavailable(
            "CDP address resolution returned no addresses",
        ));
    }
    let mut last_err = None;
    for addr in addrs {
        let timeout = deadline.remaining()
            .map_err(|e| ProviderError::unavailable(format!("CDP connect failed: {e}")))?;
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => {
                stream.set_read_timeout(Some(timeout))
                    .map_err(|e| ProviderError::unavailable(format!("CDP read timeout setup failed: {e}")))?;
                stream.set_write_timeout(Some(timeout))
                    .map_err(|e| ProviderError::unavailable(format!("CDP write timeout setup failed: {e}")))?;
                return Ok(stream);
            }
            Err(err) => {
                last_err = Some(err);
            }
        }
    }
    let err_msg = last_err
        .map(|e| e.to_string())
        .unwrap_or_else(|| "unknown connect error".to_string());
    Err(ProviderError::unavailable(format!(
        "CDP connect failed: {err_msg}"
    )))
}

fn next_ws_entropy_bytes() -> [u8; 32] {
    let seq = WS_ENTROPY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut hasher = Sha256::new();
    hasher.update(now_ms().to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(seq.to_le_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn generate_ws_key() -> String {
    let entropy = next_ws_entropy_bytes();
    BASE64_STANDARD.encode(&entropy[..16])
}

fn generate_ws_mask() -> [u8; 4] {
    let entropy = next_ws_entropy_bytes();
    [entropy[0], entropy[1], entropy[2], entropy[3]]
}

fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDCu32),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

fn ws_accept_key(client_key: &str) -> String {
    let mut combined = Vec::with_capacity(client_key.len() + WS_GUID.len());
    combined.extend_from_slice(client_key.as_bytes());
    combined.extend_from_slice(WS_GUID.as_bytes());
    BASE64_STANDARD.encode(sha1_digest(&combined))
}

fn read_bounded_handshake_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<String>, ProviderError> {
    let mut buf = Vec::new();
    let n = reader
        .by_ref()
        .take((max_bytes + 1) as u64)
        .read_until(b'\n', &mut buf)
        .map_err(|e| ProviderError::unavailable(format!("CDP WS handshake read failed: {e}")))?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max_bytes {
        return Err(ProviderError::unavailable(format!(
            "CDP WS handshake line exceeds limit {max_bytes}"
        )));
    }
    String::from_utf8(buf)
        .map(Some)
        .map_err(|e| ProviderError::unavailable(format!("CDP WS handshake invalid UTF-8: {e}")))
}

fn chunked_http_read_error(error: io::Error) -> ProviderError {
    let context = if error.kind() == io::ErrorKind::UnexpectedEof {
        "Truncated chunked CDP HTTP response body"
    } else {
        "CDP HTTP read failed"
    };
    ProviderError::unavailable(format!("{context}: {error}"))
}

fn read_chunked_http_line<R: BufRead>(
    reader: &mut R,
    remaining: &mut usize,
) -> Result<Vec<u8>, ProviderError> {
    let mut line = Vec::new();
    let read = reader.by_ref().take((*remaining + 1) as u64)
        .read_until(b'\n', &mut line).map_err(chunked_http_read_error)?;
    if line.len() > *remaining {
        return Err(ProviderError::unavailable("CDP HTTP response too large"));
    }
    *remaining -= line.len();
    if read == 0 {
        return Err(ProviderError::unavailable("Truncated chunked CDP HTTP response body"));
    }
    if !line.ends_with(b"\r\n") {
        return Err(ProviderError::unavailable("Malformed chunked CDP HTTP line (missing CRLF)"));
    }
    Ok(line)
}

fn read_http_chunked_body<R: BufRead>(
    reader: &mut R,
    body_budget: usize,
) -> Result<String, ProviderError> {
    let mut remaining = body_budget;
    let mut decoded = Vec::new();
    loop {
        let line = read_chunked_http_line(reader, &mut remaining)?;
        let size_line = std::str::from_utf8(&line[..line.len() - 2]).map_err(|_| {
            ProviderError::unavailable("Malformed chunked CDP HTTP size line")
        })?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let chunk_size = usize::from_str_radix(size_hex, 16).map_err(|_| {
            ProviderError::unavailable(format!("Invalid chunk size in CDP HTTP response: {size_hex}"))
        })?;
        if chunk_size == 0 {
            // The final empty trailer line ends the message, not TCP EOF.
            while read_chunked_http_line(reader, &mut remaining)? != b"\r\n" {}
            break;
        }
        let framed_size = chunk_size.checked_add(2)
            .filter(|size| *size <= remaining)
            .ok_or_else(|| ProviderError::unavailable("CDP HTTP response too large"))?;
        // Decoded bytes are a subset of the bounded wire body.
        let previous_len = decoded.len();
        decoded.resize(previous_len + chunk_size, 0);
        reader.read_exact(&mut decoded[previous_len..]).map_err(chunked_http_read_error)?;
        let mut crlf = [0; 2];
        reader.read_exact(&mut crlf).map_err(chunked_http_read_error)?;
        if crlf != *b"\r\n" {
            return Err(ProviderError::unavailable(
                "Malformed chunked CDP HTTP response (missing trailing CRLF)",
            ));
        }
        remaining -= framed_size;
    }
    String::from_utf8(decoded)
        .map_err(|e| ProviderError::unavailable(format!("Invalid UTF-8 in chunked CDP body: {e}")))
}

fn http_get_json(url: &str) -> Result<Value, ProviderError> {
    http_get_json_with_timeout(url, CDP_TIMEOUT)
}

fn http_get_json_with_timeout(url: &str, timeout: Duration) -> Result<Value, ProviderError> {
    let deadline = CdpDeadline::new(timeout);
    let mut request_write_attempted = false;
    http_get_json_with_deadline(url, deadline, &mut request_write_attempted).map_err(|mut error| {
        let elapsed = deadline.started.elapsed();
        error.payload.insert("cdpHttpRequestWriteAttempted".to_string(), json!(request_write_attempted));
        error.payload.insert("cdpHttpTimeoutMs".to_string(), json!(deadline.budget.as_millis()));
        error.payload.insert("cdpHttpElapsedMs".to_string(), json!(elapsed.as_millis()));
        error.payload.insert("cdpHttpDeadlineExceeded".to_string(), json!(elapsed >= deadline.budget));
        error
    })
}

fn http_get_json_with_deadline(
    url: &str,
    deadline: CdpDeadline,
    request_write_attempted: &mut bool,
) -> Result<Value, ProviderError> {
    let (host, port, path) = parse_loopback_host_port(url)?;
    let mut stream = CdpStream::new(connect_loopback_with_deadline(&host, port, deadline)?, deadline);

    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
    );
    let write_result = stream
        .write_all(req.as_bytes())
        .map_err(|e| ProviderError::unavailable(format!("CDP HTTP write failed: {e}")));
    *request_write_attempted = stream.write_attempted;
    write_result?;
    let mut reader = BufReader::new(stream);
    let mut header_bytes = Vec::new();
    loop {
        let line_start = header_bytes.len();
        let read = reader
            .by_ref()
            .take((MAX_HTTP_RESPONSE_BYTES + 1 - header_bytes.len()) as u64)
            .read_until(b'\n', &mut header_bytes)
            .map_err(|e| ProviderError::unavailable(format!("CDP HTTP read failed: {e}")))?;
        if header_bytes.len() > MAX_HTTP_RESPONSE_BYTES {
            return Err(ProviderError::unavailable("CDP HTTP response too large"));
        }
        if read == 0 {
            return Err(ProviderError::unavailable("Malformed CDP HTTP response"));
        }
        if &header_bytes[line_start..] == b"\r\n" {
            break;
        }
    }
    let headers = String::from_utf8_lossy(&header_bytes);
    let status_line = headers.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| {
            ProviderError::unavailable(format!(
                "Malformed CDP HTTP status line: {}",
                status_line.trim()
            ))
        })?;
    if !(200..300).contains(&status_code) {
        return Err(ProviderError::unavailable(format!(
            "CDP HTTP request failed with status {status_code}"
        )));
    }
    let is_chunked = headers.lines().skip(1).any(|line| {
        line.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        })
    });
    let mut content_length = None;
    if !is_chunked {
        for line in headers.lines().skip(1) {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            if !name.trim().eq_ignore_ascii_case("content-length") {
                continue;
            }
            let length = value.trim().parse::<usize>().map_err(|_| {
                ProviderError::unavailable("Malformed CDP HTTP Content-Length")
            })?;
            if content_length.is_some_and(|previous| previous != length) {
                return Err(ProviderError::unavailable(
                    "Conflicting CDP HTTP Content-Length values",
                ));
            }
            content_length = Some(length);
        }
    }
    let body_budget = MAX_HTTP_RESPONSE_BYTES - header_bytes.len();
    if content_length.is_some_and(|length| length > body_budget) {
        return Err(ProviderError::unavailable("CDP HTTP response too large"));
    }
    let json_body = if is_chunked {
        read_http_chunked_body(&mut reader, body_budget)?
    } else {
        let mut body_bytes = Vec::new();
        reader
            .take(content_length.unwrap_or(body_budget + 1) as u64)
            .read_to_end(&mut body_bytes)
            .map_err(|e| ProviderError::unavailable(format!("CDP HTTP read failed: {e}")))?;
        if body_bytes.len() > body_budget {
            return Err(ProviderError::unavailable("CDP HTTP response too large"));
        }
        if content_length.is_some_and(|length| body_bytes.len() != length) {
            return Err(ProviderError::unavailable("Truncated CDP HTTP response body"));
        }
        String::from_utf8_lossy(&body_bytes).trim().to_string()
    };
    let parsed = serde_json::from_str(json_body.trim())
        .map_err(|e| ProviderError::unavailable(format!("Invalid CDP JSON response: {e}")))?;
    deadline.remaining()
        .map_err(|error| ProviderError::unavailable(format!("CDP HTTP read failed: {error}")))?;
    Ok(parsed)
}

fn ws_cdp_call(ws_url: &str, method: &str, params: Value) -> Result<Value, ProviderError> {
    let deadline = CdpDeadline::new(CDP_TIMEOUT);
    let mut request_write_attempted = false;
    ws_cdp_call_inner(ws_url, method, params, deadline, &mut request_write_attempted).map_err(|mut err| {
        let elapsed = deadline.started.elapsed();
        err.payload.insert("cdpRequestWriteAttempted".to_string(), json!(request_write_attempted));
        err.payload.insert("cdpCallTimeoutMs".to_string(), json!(deadline.budget.as_millis()));
        err.payload.insert("cdpCallElapsedMs".to_string(), json!(elapsed.as_millis()));
        err.payload.insert("cdpCallDeadlineExceeded".to_string(), json!(elapsed >= deadline.budget));
        err
    })
}

fn ws_cdp_call_inner(
    ws_url: &str,
    method: &str,
    params: Value,
    deadline: CdpDeadline,
    request_write_attempted: &mut bool,
) -> Result<Value, ProviderError> {
    let (host, port, path) = parse_loopback_host_port(ws_url)?;
    let mut stream = CdpStream::new(connect_loopback_with_deadline(&host, port, deadline)?, deadline);

    let key = generate_ws_key();
    let expected_accept = ws_accept_key(&key);
    let handshake = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    stream
        .write_all(handshake.as_bytes())
        .map_err(|e| ProviderError::unavailable(format!("CDP WS handshake write failed: {e}")))?;

    let mut reader = BufReader::new(
        stream
            .try_clone()
            .map_err(|e| ProviderError::unavailable(format!("CDP WS clone failed: {e}")))?,
    );
    let Some(status_line) = read_bounded_handshake_line(&mut reader, MAX_WS_HANDSHAKE_LINE_BYTES)?
    else {
        return Err(ProviderError::unavailable(
            "CDP WebSocket closed before handshake status line",
        ));
    };
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok());
    if status_code != Some(101) {
        return Err(ProviderError::unavailable(format!(
            "CDP WebSocket upgrade rejected: {}",
            status_line.trim()
        )));
    }
    let mut header_count = 0usize;
    let mut accept_header: Option<String> = None;
    while let Some(header) =
        read_bounded_handshake_line(&mut reader, MAX_WS_HANDSHAKE_LINE_BYTES)?
    {
        if header == "\r\n" || header == "\n" {
            break;
        }
        header_count += 1;
        if header_count > MAX_WS_HANDSHAKE_HEADERS {
            return Err(ProviderError::unavailable(
                "CDP WS handshake exceeded maximum header count",
            ));
        }
        if let Some((k, v)) = header.split_once(':')
            && k.trim().eq_ignore_ascii_case("sec-websocket-accept")
        {
            accept_header = Some(v.trim().to_string());
        }
    }
    if accept_header.as_deref() != Some(expected_accept.as_str()) {
        return Err(ProviderError::unavailable(
            "CDP WebSocket Sec-WebSocket-Accept mismatch",
        ));
    }

    let payload_str = serde_json::to_string(&json!({
        "id": 1,
        "method": method,
        "params": params
    }))
    .map_err(|e| ProviderError::unavailable(format!("CDP JSON encode failed: {e}")))?;
    // Exclude handshake writes and deadline/setup failures before the native command write.
    stream.write_attempted = false;
    let write_result = ws_write_text_frame(&mut stream, payload_str.as_bytes());
    *request_write_attempted = stream.write_attempted;
    write_result?;

    for _ in 0..32 {
        deadline.remaining().map_err(|e| ProviderError::unavailable(e.to_string()))?;
        let frame = ws_read_text_message(&mut reader, &mut stream, MAX_WS_FRAME_BYTES)?;
        let parsed: Value = serde_json::from_str(&frame)
            .map_err(|e| ProviderError::unavailable(format!("CDP WS JSON parse failed: {e}")))?;
        if parsed.get("id") == Some(&json!(1)) {
            if let Some(err) = parsed.get("error") {
                return Err(ProviderError::unavailable(format!("CDP error: {err}")));
            }
            deadline.remaining().map_err(|e| ProviderError::unavailable(e.to_string()))?;
            return parsed
                .get("result")
                .filter(|result| result.is_object())
                .cloned()
                .ok_or_else(|| ProviderError::unavailable("CDP response missing object result"));
        }
    }
    Err(ProviderError::unavailable("Timed out waiting for CDP response"))
}

fn ws_write_frame<W: Write>(stream: &mut W, opcode: u8, data: &[u8]) -> Result<(), ProviderError> {
    let mask: [u8; 4] = generate_ws_mask();
    let mut frame = Vec::with_capacity(data.len() + 14);
    frame.push(0x80 | (opcode & 0x0f));
    let len = data.len();
    if len < 126 {
        frame.push(0x80 | (len as u8));
    } else if len <= 65535 {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    for (i, &b) in data.iter().enumerate() {
        frame.push(b ^ mask[i % 4]);
    }
    stream
        .write_all(&frame)
        .map_err(|e| ProviderError::unavailable(format!("CDP WS write failed: {e}")))
}

fn ws_write_text_frame<W: Write>(stream: &mut W, data: &[u8]) -> Result<(), ProviderError> {
    ws_write_frame(stream, WS_OPCODE_TEXT, data)
}

fn ws_write_pong_frame<W: Write>(stream: &mut W, data: &[u8]) -> Result<(), ProviderError> {
    let bounded = if data.len() > MAX_WS_CONTROL_PAYLOAD {
        &data[..MAX_WS_CONTROL_PAYLOAD]
    } else {
        data
    };
    ws_write_frame(stream, WS_OPCODE_PONG, bounded)
}

struct WsFrame {
    fin: bool,
    opcode: u8,
    payload: Vec<u8>,
}

fn ws_read_raw_frame<R: Read>(
    reader: &mut R,
    max_frame_bytes: usize,
) -> Result<WsFrame, ProviderError> {
    let mut header = [0u8; 2];
    reader
        .read_exact(&mut header)
        .map_err(|e| ProviderError::unavailable(format!("CDP WS read header failed: {e}")))?;
    let fin = (header[0] & 0x80) != 0;
    let opcode = header[0] & 0x0f;
    let masked = (header[1] & 0x80) != 0;
    let mut len = (header[1] & 0x7f) as u64;
    if len == 126 {
        let mut ext = [0u8; 2];
        reader
            .read_exact(&mut ext)
            .map_err(|e| ProviderError::unavailable(format!("CDP WS read len16 failed: {e}")))?;
        len = u16::from_be_bytes(ext) as u64;
    } else if len == 127 {
        let mut ext = [0u8; 8];
        reader
            .read_exact(&mut ext)
            .map_err(|e| ProviderError::unavailable(format!("CDP WS read len64 failed: {e}")))?;
        len = u64::from_be_bytes(ext);
    }
    if opcode >= 0x8 {
        if !fin {
            return Err(ProviderError::unavailable(
                "CDP WS control frame must not be fragmented",
            ));
        }
        if len > MAX_WS_CONTROL_PAYLOAD as u64 {
            return Err(ProviderError::unavailable(
                "CDP WS control frame payload exceeds 125 bytes",
            ));
        }
    }
    if len > max_frame_bytes as u64 {
        return Err(ProviderError::unavailable(format!(
            "CDP WS frame size {len} exceeds limit {max_frame_bytes}"
        )));
    }
    let mut mask = [0u8; 4];
    if masked {
        reader
            .read_exact(&mut mask)
            .map_err(|e| ProviderError::unavailable(format!("CDP WS read mask failed: {e}")))?;
    }
    let cap = usize::try_from(len)
        .map_err(|_| ProviderError::unavailable("CDP WS frame too large"))?;
    let mut buf = vec![0u8; cap];
    reader
        .read_exact(&mut buf)
        .map_err(|e| ProviderError::unavailable(format!("CDP WS read body failed: {e}")))?;
    if masked {
        for (i, b) in buf.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
    }
    Ok(WsFrame {
        fin,
        opcode,
        payload: buf,
    })
}

fn ws_read_text_message<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    max_message_bytes: usize,
) -> Result<String, ProviderError> {
    let mut assembling: Option<Vec<u8>> = None;
    for _ in 0..MAX_WS_FRAME_STEPS {
        let frame = ws_read_raw_frame(reader, max_message_bytes)?;
        match frame.opcode {
            WS_OPCODE_PING => {
                ws_write_pong_frame(writer, &frame.payload)?;
            }
            WS_OPCODE_PONG => {}
            WS_OPCODE_CLOSE => {
                let detail = if frame.payload.len() >= 2 {
                    let code = u16::from_be_bytes([frame.payload[0], frame.payload[1]]);
                    let reason = String::from_utf8_lossy(&frame.payload[2..]);
                    if reason.is_empty() {
                        format!(" (code {code})")
                    } else {
                        format!(" (code {code}: {reason})")
                    }
                } else {
                    String::new()
                };
                return Err(ProviderError::unavailable(format!(
                    "CDP WebSocket closed by peer{detail}"
                )));
            }
            WS_OPCODE_TEXT => {
                if assembling.is_some() {
                    return Err(ProviderError::unavailable(
                        "Unexpected CDP WS text frame while assembling fragmented message",
                    ));
                }
                if frame.fin {
                    return String::from_utf8(frame.payload).map_err(|e| {
                        ProviderError::unavailable(format!("CDP WS invalid UTF-8: {e}"))
                    });
                }
                assembling = Some(frame.payload);
            }
            WS_OPCODE_CONT => {
                let Some(buf) = assembling.as_mut() else {
                    return Err(ProviderError::unavailable(
                        "Unexpected CDP WS continuation frame without initial text frame",
                    ));
                };
                if buf.len().saturating_add(frame.payload.len()) > max_message_bytes {
                    return Err(ProviderError::unavailable(format!(
                        "CDP WS fragmented message exceeds limit {max_message_bytes}"
                    )));
                }
                buf.extend_from_slice(&frame.payload);
                if frame.fin {
                    let completed = assembling.take().unwrap_or_default();
                    return String::from_utf8(completed).map_err(|e| {
                        ProviderError::unavailable(format!("CDP WS invalid UTF-8: {e}"))
                    });
                }
            }
            other => {
                return Err(ProviderError::unavailable(format!(
                    "Unsupported CDP WS opcode: 0x{other:x}"
                )));
            }
        }
    }
    Err(ProviderError::unavailable(
        "CDP WS message exceeded maximum frame steps",
    ))
}

fn direct_page_info(endpoint: &str) -> Result<Value, ProviderError> {
    // Ask about the attached target, never a caller-supplied ID on another tab.
    let reply = ws_cdp_call(endpoint, "Target.getTargetInfo", json!({}))?;
    let info = &reply["targetInfo"];
    let field = |key: &str| {
        info[key].as_str()
            .filter(|s| !matches!(key, "targetId" | "type") || !s.trim().is_empty())
            .ok_or_else(|| ProviderError::unavailable("CDP returned incomplete page information."))
    };
    Ok(json!({
        "id": field("targetId")?,
        "type": field("type")?,
        "url": field("url")?,
        "title": field("title")?,
        "webSocketDebuggerUrl": endpoint
    }))
}

fn select_page(
    env: &RuntimeEnv,
    page_id: &str,
    page_url: &str,
    page_title: &str,
) -> Result<Value, ProviderError> {
    let Some(endpoint) = cdp_endpoint(env) else {
        let mut ev = json_err(
            "provider_unavailable",
            "DOM CDP provider is not configured (set WINDOWS_CONTROL_MCP_DOM_CDP_URL).",
        );
        ev.insert("endpointConfigured".to_string(), json!(false));
        return Err(ProviderError::new(
            "provider_unavailable",
            "DOM CDP provider is not configured.",
            ev,
        ));
    };
    let pages = if endpoint.starts_with("ws://") {
        // Unfiltered direct connections also work with Runtime-only providers.
        if page_id.is_empty() && page_url.is_empty() && page_title.is_empty() {
            return Ok(json!({
                "id": "direct",
                "url": endpoint,
                "title": "CDP Direct",
                "webSocketDebuggerUrl": endpoint
            }));
        }
        let page = direct_page_info(&endpoint).map_err(|mut err| {
            if err.code == "provider_unavailable" {
                err.payload.insert("degradedReason".into(), json!("dom_page_info_unavailable"));
            }
            err
        })?;
        Value::Array(vec![page])
    } else {
        http_get_json(&format!("{}/json/list", endpoint.trim_end_matches('/')))?
    };
    let arr = pages
        .as_array()
        .ok_or_else(|| ProviderError::unavailable("CDP /json/list did not return an array"))?;

    for page in arr {
        if page.get("type").and_then(Value::as_str) != Some("page") {
            continue;
        }
        if !page_id.is_empty() && page.get("id").and_then(Value::as_str) != Some(page_id) {
            continue;
        }
        if !page_url.is_empty()
            && !page
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .contains(page_url)
        {
            continue;
        }
        if !page_title.is_empty()
            && !page
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .contains(page_title)
        {
            continue;
        }
        if page
            .get("webSocketDebuggerUrl")
            .and_then(Value::as_str)
            .is_some()
        {
            return Ok(page.clone());
        }
    }
    let mut payload = json_err("target_not_found", "No matching CDP page target was found.");
    payload.insert("domPageMatched".to_string(), json!(false));
    payload.insert("degradedReason".to_string(), json!("dom_page_not_found"));
    payload.insert("observationCompleted".to_string(), json!(false));
    payload.insert("observationStatus".to_string(), json!("unavailable"));
    Err(ProviderError::new(
        "target_not_found",
        "No matching CDP page target was found.",
        payload,
    ))
}

fn dom_match_js_preamble(selector: &str, text: &str, role: &str, binding: &str) -> String {
    format!(
        r#"  const sel = {sel};
  const txt = {txt};
  const role = {role};
  const list = sel ? Array.from(document.querySelectorAll(sel)) : Array.from(document.querySelectorAll('*'));
  const {binding} = list.find(el => {{
    if (role && (el.getAttribute('role') || '').toLowerCase() !== role.toLowerCase()) return false;
    if (txt && !(el.innerText || el.textContent || '').toLowerCase().includes(txt.toLowerCase())) return false;
    return true;
  }});"#,
        sel = serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".to_string()),
        txt = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string()),
        role = serde_json::to_string(role).unwrap_or_else(|_| "\"\"".to_string()),
    )
}

fn mark_dom_observation(payload: &mut JsonObject) {
    payload.insert("route".to_string(), json!("dom"));
    payload.insert("dispatched".to_string(), json!(false));
    payload.insert("verified".to_string(), json!(false));
    payload.insert("visualChangeObserved".to_string(), Value::Null);
    payload.insert("minimizedWakeAttempted".to_string(), json!(false));
    payload.insert("minimizedWakeApplied".to_string(), json!(false));
}

fn complete_dom_find(
    mut result: Result<JsonObject, ProviderError>,
    observation: SessionObservation,
) -> Result<JsonObject, ProviderError> {
    match &mut result {
        Ok(payload) => {
            mark_dom_observation(payload);
            observation.attach(payload, true);
        }
        Err(err) => {
            err.payload.entry("domPageMatched".to_string()).or_insert(json!(false));
            err.payload.entry("domEvaluateAttempted".to_string()).or_insert(json!(false));
            err.payload.entry("domEvaluateResultReceived".to_string()).or_insert(json!(false));
            err.payload.entry("observationCompleted".to_string()).or_insert(json!(false));
            err.payload.entry("observationStatus".to_string()).or_insert(json!("unavailable"));
            mark_dom_observation(&mut err.payload);
            observation.attach(&mut err.payload, true);
        }
    }
    result
}

pub fn dom_find(env: &RuntimeEnv, query: &JsonObject) -> Result<JsonObject, ProviderError> {
    let before = SessionSnapshot::capture();
    let result = dom_find_dispatch(env, query);
    let observation = SessionSnapshot::capture().observation_since(before);
    complete_dom_find(result, observation)
}

fn dom_find_validation_error(
    input_path: &str,
    degraded_reason: &str,
    message: impl Into<String>,
) -> ProviderError {
    let message = message.into();
    let mut payload = json_err("validation_failed", &message);
    payload.insert("inputPath".to_string(), json!(input_path));
    payload.insert("degradedReason".to_string(), json!(degraded_reason));
    ProviderError::new("validation_failed", message, payload)
}

fn dom_query_optional_string<'a>(
    query: &'a JsonObject,
    key: &str,
) -> Result<&'a str, ProviderError> {
    let Some(value) = query.get(key) else {
        return Ok("");
    };
    value.as_str().ok_or_else(|| {
        dom_find_validation_error(
            &format!("$.{key}"),
            "dom_query_selector_invalid",
            format!("DOM query {key} must be a string when provided."),
        )
    })
}

/// Validate the read-only DOM wait query before selecting or contacting a page.
pub(crate) fn validate_dom_wait_query(query: &JsonObject) -> Result<(), ProviderError> {
    for (key, value) in query {
        if !matches!(key.as_str(), "selector" | "text" | "role" | "pageId" | "pageUrl" | "pageTitle")
            || value.as_str().is_none_or(|value| value.trim().is_empty())
        {
            return Err(dom_find_validation_error(
                &format!("$.query.{key}"), "dom_wait_query_invalid",
                "DOM wait query accepts only non-blank selector, text, role, pageId, pageUrl and pageTitle strings.",
            ));
        }
    }
    if ["selector", "text", "role"].iter().all(|key|
        query.get(*key).and_then(Value::as_str).is_none_or(|value| value.trim().is_empty()))
    {
        return Err(dom_find_validation_error(
            "$.query", "dom_wait_locator_missing",
            "DOM waits require a non-blank selector, text or role.",
        ));
    }
    Ok(())
}

struct DomWaitPage {
    ws_url: String,
    id: String,
}

#[derive(Clone, Copy)]
enum DomWaitSample<'a> {
    Presence,
    Value(&'a str),
    Expansion,
    Enabled,
}

// Shared by target.read and waits; unsupported elements retain an unknown state.
const DOM_ENABLED_STATE_JS: &str = "(() => { const disabled = el.matches(':disabled'), enabled = el.matches(':enabled'); return disabled || enabled ? !disabled : null; })()";

// Shared by target.read and waits: native details state takes precedence over ARIA.
const DOM_EXPANSION_STATE_JS: &str = "(() => { if (el instanceof HTMLDetailsElement) return el.open ? 'expanded' : 'collapsed'; const ariaExpanded = el instanceof HTMLElement ? el.getAttribute('aria-expanded') : null; return ariaExpanded === 'true' ? 'expanded' : ariaExpanded === 'false' ? 'collapsed' : null; })()";

/// One wait pins a unique page, then re-queries its locator without caching targets.
/// The page target ID is checked around every evaluation; this does not pin a DOM
/// node or prevent navigation within that page. Synchronous browser execution and
/// DNS are not cancelled by the shared client transport deadline.
#[derive(Default)]
pub(crate) struct DomWaitReader {
    page: Option<DomWaitPage>,
    query: Option<JsonObject>,
}

fn dom_wait_error(code: &str, reason: &str, out: &JsonObject) -> ProviderError {
    let mut payload = out.clone();
    payload.insert("found".into(), Value::Null);
    if payload.contains_key("isEnabled") {
        payload.insert("isEnabled".into(), Value::Null);
        if payload.get("enabledObservation").and_then(Value::as_str) == Some("observed") {
            payload.insert("enabledObservation".into(), json!("unavailable"));
        }
    }
    if payload.contains_key("expansionState") {
        payload.insert("expansionState".into(), Value::Null);
        if payload.get("expansionStateObservation").and_then(Value::as_str) == Some("observed") {
            payload.insert("expansionStateObservation".into(), json!("unavailable"));
        }
    }
    if payload.contains_key("valueMatches") {
        payload.insert("valueMatches".into(), Value::Null);
        if payload.get("valueObservation").and_then(Value::as_str) == Some("observed") {
            payload.insert("valueObservation".into(), json!("unavailable"));
        }
    }
    payload.insert("searchComplete".into(), json!(false));
    payload.insert("observationCompleted".into(), json!(false));
    payload.insert("observationStatus".into(), json!("unavailable"));
    payload.insert("degradedReason".into(), json!(reason));
    ProviderError::new(code, "The DOM wait observation could not be completed.", payload)
}

fn dom_wait_call(
    ws_url: &str, method: &str, params: Value, deadline: CdpDeadline, out: &mut JsonObject,
) -> Result<Value, ProviderError> {
    let mut written = false;
    let result = ws_cdp_call_inner(ws_url, method, params, deadline, &mut written);
    if written { out.insert("cdpRequestWriteAttempted".into(), json!(true)); }
    result.map_err(|error| dom_wait_error(&error.code, "dom_wait_cdp_call_failed", out))
}

fn dom_wait_page_info(
    ws_url: &str, deadline: CdpDeadline, out: &mut JsonObject,
) -> Result<Value, ProviderError> {
    let response = dom_wait_call(ws_url, "Target.getTargetInfo", json!({}), deadline, out)?;
    let info = &response["targetInfo"];
    if info["type"] != "page"
        || info["targetId"].as_str().is_none_or(|value| value.trim().is_empty())
        || !info["url"].is_string() || !info["title"].is_string()
    {
        return Err(dom_wait_error("provider_unavailable", "dom_wait_page_info_invalid", out));
    }
    Ok(info.clone())
}

fn dom_wait_page_matches(page: &Value, id_key: &str, query: &JsonObject) -> bool {
    let filter = |key: &str| query.get(key).and_then(Value::as_str).unwrap_or("");
    let (id, url, title) = (filter("pageId"), filter("pageUrl"), filter("pageTitle"));
    (id.is_empty() || page[id_key].as_str() == Some(id))
        && (url.is_empty() || page["url"].as_str().is_some_and(|value| value.contains(url)))
        && (title.is_empty() || page["title"].as_str().is_some_and(|value| value.contains(title)))
}

fn dom_wait_select_page(
    env: &RuntimeEnv, query: &JsonObject, deadline: CdpDeadline, out: &mut JsonObject,
) -> Result<DomWaitPage, ProviderError> {
    let endpoint = dom_list_endpoint(env, deadline, out).ok_or_else(||
        dom_wait_error("provider_unavailable", "dom_wait_endpoint_unavailable", out))?;
    out.insert("endpointConfigured".into(), json!(true));
    if let Err(error) = parse_loopback_host_port(&endpoint) {
        return Err(dom_wait_error(&error.code, "dom_wait_endpoint_invalid", out));
    }
    if endpoint.starts_with("ws://") {
        let info = dom_wait_page_info(&endpoint, deadline, out)?;
        if !dom_wait_page_matches(&info, "targetId", query) {
            return Err(dom_wait_error("target_not_found", "dom_wait_page_not_found", out));
        }
        return Ok(DomWaitPage { ws_url: endpoint, id: info["targetId"].as_str().unwrap_or_default().into() });
    }
    let mut written = false;
    let response = http_get_json_with_deadline(
        &format!("{}/json/list", endpoint.trim_end_matches('/')), deadline, &mut written,
    );
    if written { out.insert("cdpHttpRequestWriteAttempted".into(), json!(true)); }
    let response = response.map_err(|error|
        dom_wait_error(&error.code, "dom_wait_page_lookup_failed", out))?;
    let pages = response.as_array().ok_or_else(||
        dom_wait_error("provider_unavailable", "dom_wait_page_list_invalid", out))?;
    let mut selected = None;
    for page in pages {
        let Some(kind) = page["type"].as_str() else {
            return Err(dom_wait_error("provider_unavailable", "dom_wait_page_list_invalid", out));
        };
        if kind != "page" { continue; }
        if page["id"].as_str().is_none_or(|value| value.trim().is_empty())
            || !page["url"].is_string() || !page["title"].is_string()
        {
            return Err(dom_wait_error("provider_unavailable", "dom_wait_page_list_invalid", out));
        }
        if !dom_wait_page_matches(page, "id", query) { continue; }
        let Some(ws_url) = page["webSocketDebuggerUrl"].as_str().filter(|url| url.starts_with("ws://")) else {
            return Err(dom_wait_error("provider_unavailable", "dom_wait_page_identity_unavailable", out));
        };
        if parse_loopback_host_port(ws_url).is_err() {
            return Err(dom_wait_error("provider_unavailable", "dom_wait_page_identity_unavailable", out));
        }
        if selected.is_some() {
            return Err(dom_wait_error("ambiguous_target", "dom_wait_page_ambiguous", out));
        }
        selected = Some(DomWaitPage { ws_url: ws_url.into(), id: page["id"].as_str().unwrap_or_default().into() });
    }
    selected.ok_or_else(|| dom_wait_error("target_not_found", "dom_wait_page_not_found", out))
}

fn dom_wait_enabled_sample(response: &Value, out: &mut JsonObject) -> Result<bool, ProviderError> {
    let sample = response.get("result")
        .filter(|result| result["type"] == "object" && result.get("subtype").is_none())
        .and_then(|result| result.get("value")).and_then(Value::as_object)
        .filter(|sample| sample.len() == 2 && sample.contains_key("found") && sample.contains_key("isEnabled"))
        .ok_or_else(|| dom_wait_error("provider_unavailable", "dom_wait_response_invalid", out))?;
    let found = sample["found"].as_bool();
    let enabled = &sample["isEnabled"];
    if found.is_none() || !(enabled.is_null() || enabled.is_boolean())
        || (found == Some(false) && !enabled.is_null())
    {
        return Err(dom_wait_error("provider_unavailable", "dom_wait_response_invalid", out));
    }
    out.insert("isEnabled".into(), enabled.clone());
    out.insert("enabledObservation".into(), json!(if found == Some(false) { "not_found" }
        else if enabled.is_null() { "not_exposed" } else { "observed" }));
    Ok(found.unwrap())
}

fn dom_wait_expansion_sample(response: &Value, out: &mut JsonObject) -> Result<bool, ProviderError> {
    let sample = response.get("result")
        .filter(|result| result["type"] == "object" && result.get("subtype").is_none())
        .and_then(|result| result.get("value")).and_then(Value::as_object)
        .filter(|sample| sample.len() == 2 && sample.contains_key("found") && sample.contains_key("expansionState"))
        .ok_or_else(|| dom_wait_error("provider_unavailable", "dom_wait_response_invalid", out))?;
    let found = sample["found"].as_bool();
    let state = &sample["expansionState"];
    if found.is_none()
        || !(state.is_null() || state.as_str().is_some_and(|state| matches!(state, "expanded" | "collapsed")))
        || (found == Some(false) && !state.is_null())
    {
        return Err(dom_wait_error("provider_unavailable", "dom_wait_response_invalid", out));
    }
    out.insert("expansionState".into(), state.clone());
    out.insert("expansionStateObservation".into(), json!(if found == Some(false) { "not_found" }
        else if state.is_null() { "not_exposed" } else { "observed" }));
    Ok(found.unwrap())
}

fn dom_wait_value_sample(response: &Value, out: &mut JsonObject) -> Result<bool, ProviderError> {
    let sample = response.get("result")
        .filter(|result| result["type"] == "object" && result.get("subtype").is_none())
        .and_then(|result| result.get("value")).and_then(Value::as_object)
        .ok_or_else(|| dom_wait_error("provider_unavailable", "dom_wait_response_invalid", out))?;
    if sample.len() != 4 || sample.keys().any(|key|
        !matches!(key.as_str(), "found" | "valueMatches" | "valueReadAttempted" | "valueObservation"))
    {
        return Err(dom_wait_error("provider_unavailable", "dom_wait_response_invalid", out));
    }
    let found = sample.get("found").and_then(Value::as_bool);
    let attempted = sample.get("valueReadAttempted").and_then(Value::as_bool);
    let observation = sample.get("valueObservation").and_then(Value::as_str);
    let matches = sample.get("valueMatches");
    match (found, observation, attempted) {
        (Some(false), Some("not_found"), Some(false)) if matches == Some(&Value::Null) => {
            out.insert("valueReadAttempted".into(), json!(false));
            out.insert("valueObservation".into(), json!("not_found"));
            Ok(false)
        }
        (Some(true), Some("observed"), Some(true)) if matches.is_some_and(Value::is_boolean) => {
            out.insert("valueReadAttempted".into(), json!(true));
            out.insert("valueObservation".into(), json!("observed"));
            out.insert("valueMatches".into(), matches.unwrap().clone());
            Ok(true)
        }
        (Some(true), Some(reason @ ("unsupported_control" | "protected_control")), Some(false))
            if matches == Some(&Value::Null) =>
        {
            out.insert("valueReadAttempted".into(), json!(false));
            out.insert("valueObservation".into(), json!(reason));
            Err(dom_wait_error("unsupported_target", if reason == "protected_control" {
                "dom_wait_value_protected_control"
            } else { "dom_wait_value_unsupported_control" }, out))
        }
        (Some(true), Some("read_failed"), Some(true)) if matches == Some(&Value::Null) => {
            out.insert("valueReadAttempted".into(), json!(true));
            out.insert("valueObservation".into(), json!("read_failed"));
            Err(dom_wait_error("provider_unavailable", "dom_wait_value_failed", out))
        }
        _ => Err(dom_wait_error("provider_unavailable", "dom_wait_response_invalid", out)),
    }
}

impl DomWaitReader {
    pub(crate) fn read(
        &mut self, env: &RuntimeEnv, query: &JsonObject, budget: Duration,
    ) -> Result<JsonObject, ProviderError> {
        self.read_sample(env, query, DomWaitSample::Presence, budget)
    }

    /// Compare the current value property on the page without returning either string.
    /// This shares the existence reader's pinned page, not a pinned DOM node.
    pub(crate) fn value_equals(
        &mut self, env: &RuntimeEnv, query: &JsonObject, expected: &str, budget: Duration,
    ) -> Result<JsonObject, ProviderError> {
        self.read_sample(env, query, DomWaitSample::Value(expected), budget)
    }

    pub(crate) fn expansion_state(
        &mut self, env: &RuntimeEnv, query: &JsonObject, budget: Duration,
    ) -> Result<JsonObject, ProviderError> {
        self.read_sample(env, query, DomWaitSample::Expansion, budget)
    }

    pub(crate) fn enabled_state(
        &mut self, env: &RuntimeEnv, query: &JsonObject, budget: Duration,
    ) -> Result<JsonObject, ProviderError> {
        self.read_sample(env, query, DomWaitSample::Enabled, budget)
    }

    fn read_sample(
        &mut self, env: &RuntimeEnv, query: &JsonObject, sample: DomWaitSample<'_>, budget: Duration,
    ) -> Result<JsonObject, ProviderError> {
        let before = SessionSnapshot::capture();
        let deadline = CdpDeadline::new(budget.min(CDP_TIMEOUT));
        let mut out = json!({"provider":"dom", "route":"dom", "identitySemantics":"page_pinned_locator_requery",
            "found":null, "searchComplete":false, "observationCompleted":false, "observationStatus":"unavailable",
            "domPageMatched":false, "domPageIdentityMatched":null, "domPageIdentityPhase":"before_read",
            "domEvaluateAttempted":false, "domEvaluateResultReceived":false,
            "liveReadAttempted":false, "targetStored":false, "captureAttempted":false, "captureProduced":false,
            "cdpRequestWriteAttempted":false, "cdpHttpRequestWriteAttempted":false,
            "endpointConfigured":false, "timeoutScope":"cdp_transport",
            "cdpCallTimeoutMs":deadline.budget.as_millis()}).as_object().cloned().unwrap();
        if matches!(sample, DomWaitSample::Value(_)) {
            out.insert("valueMatches".into(), Value::Null);
            out.insert("valueObservation".into(), json!("unavailable"));
            out.insert("valueReadAttempted".into(), json!(false));
        }
        if matches!(sample, DomWaitSample::Expansion) {
            out.insert("expansionState".into(), Value::Null);
            out.insert("expansionStateObservation".into(), json!("unavailable"));
        }
        if matches!(sample, DomWaitSample::Enabled) {
            out.insert("isEnabled".into(), Value::Null);
            out.insert("enabledObservation".into(), json!("unavailable"));
        }
        let mut result: Result<JsonObject, ProviderError> = (|| {
            if matches!(sample, DomWaitSample::Value(value) if value.chars().count() > 16384) {
                let mut error = dom_wait_error("validation_failed", "dom_wait_expected_value_invalid", &out);
                error.payload.insert("inputPath".into(), json!("$.expectedValue"));
                return Err(error);
            }
            validate_dom_wait_query(query).map_err(|error| {
                let mut invalid = dom_wait_error(&error.code, "dom_wait_query_invalid", &out);
                invalid.payload.extend(error.payload);
                invalid
            })?;
            if self.query.as_ref().is_some_and(|original| original != query) {
                return Err(dom_wait_error("validation_failed", "dom_wait_query_changed", &out));
            }
            if deadline.remaining().is_err() {
                return Err(dom_wait_error("provider_unavailable", "dom_wait_deadline_exceeded", &out));
            }
            out.insert("liveReadAttempted".into(), json!(true));
            if self.page.is_none() {
                self.page = Some(dom_wait_select_page(env, query, deadline, &mut out)?);
                self.query = Some(query.clone());
            }
            let page = self.page.as_ref().ok_or_else(||
                dom_wait_error("provider_unavailable", "dom_wait_page_identity_unavailable", &out))?;
            out.insert("endpointConfigured".into(), json!(true));
            let info = dom_wait_page_info(&page.ws_url, deadline, &mut out)?;
            let matched = info["targetId"].as_str() == Some(page.id.as_str());
            out.insert("domPageIdentityMatched".into(), json!(matched));
            if !matched {
                return Err(dom_wait_error("stale_target", "dom_wait_page_identity_changed", &out));
            }
            out.insert("domPageMatched".into(), json!(true));
            let field = |key: &str| query.get(key).and_then(Value::as_str).unwrap_or("");
            let preamble = dom_match_js_preamble(field("selector"), field("text"), field("role"), "el");
            let expression = match sample {
                DomWaitSample::Presence => format!("(() => {{\n{preamble}\n  return Boolean(el);\n}})()"),
                DomWaitSample::Enabled => format!(r#"(() => {{
{preamble}
  if (!el) return {{found:false, isEnabled:null}};
  const isEnabled = {DOM_ENABLED_STATE_JS};
  return {{found:true, isEnabled}};
}})()"#),
                DomWaitSample::Expansion => format!(r#"(() => {{
{preamble}
  if (!el) return {{found:false, expansionState:null}};
  const expansionState = {DOM_EXPANSION_STATE_JS};
  return {{found:true, expansionState}};
}})()"#),
                DomWaitSample::Value(expected) => format!(r#"(() => {{
{preamble}
  const sample = {{ found: Boolean(el), valueMatches: null,
    valueReadAttempted: false, valueObservation: 'not_found' }};
  if (!el) return sample;
  if (!(el instanceof HTMLTextAreaElement) && !(el instanceof HTMLInputElement && el.type === 'text')) {{
    sample.valueObservation = 'unsupported_control'; return sample;
  }}
  if (!['', 'on', 'off'].includes(el.autocomplete)) {{
    sample.valueObservation = 'protected_control'; return sample;
  }}
  sample.valueReadAttempted = true;
  const value = el.value;
  if (typeof value !== 'string') {{ sample.valueObservation = 'read_failed'; return sample; }}
  sample.valueObservation = 'observed';
  sample.valueMatches = value === {expected};
  return sample;
}})()"#, expected = serde_json::to_string(expected).unwrap()),
            };
            out.insert("domEvaluateAttempted".into(), json!(true));
            if matches!(sample, DomWaitSample::Value(_)) {
                // Until a valid response arrives the page may have attempted the read.
                out.insert("valueReadAttempted".into(), Value::Null);
            }
            let response = dom_wait_call(&page.ws_url, "Runtime.evaluate",
                json!({"expression":expression, "returnByValue":true}), deadline, &mut out)?;
            out.insert("domEvaluateResultReceived".into(), json!(true));
            if response.get("exceptionDetails").is_some() {
                return Err(dom_wait_error("provider_unavailable", "dom_wait_script_exception", &out));
            }
            let found = match sample {
                DomWaitSample::Value(_) => dom_wait_value_sample(&response, &mut out)?,
                DomWaitSample::Expansion => dom_wait_expansion_sample(&response, &mut out)?,
                DomWaitSample::Enabled => dom_wait_enabled_sample(&response, &mut out)?,
                DomWaitSample::Presence => response["result"]["value"].as_bool()
                    .filter(|_| response["result"]["type"] == "boolean")
                    .ok_or_else(|| dom_wait_error("provider_unavailable", "dom_wait_response_invalid", &out))?,
            };
            out.insert("domPageIdentityPhase".into(), json!("after_read"));
            out.insert("domPageIdentityMatched".into(), Value::Null);
            let info = dom_wait_page_info(&page.ws_url, deadline, &mut out)?;
            let matched = info["targetId"].as_str() == Some(page.id.as_str());
            out.insert("domPageIdentityMatched".into(), json!(matched));
            if !matched {
                return Err(dom_wait_error("stale_target", "dom_wait_page_identity_changed", &out));
            }
            if deadline.remaining().is_err() {
                return Err(dom_wait_error("provider_unavailable", "dom_wait_deadline_exceeded", &out));
            }
            out.insert("found".into(), json!(found));
            out.insert("searchComplete".into(), json!(true));
            out.insert("observationCompleted".into(), json!(true));
            out.insert("observationStatus".into(), json!(if found { "found" } else { "not_found" }));
            Ok(out.clone())
        })();
        let expired = deadline.remaining().is_err();
        if let Some(error) = result.as_ref().ok().filter(|_| expired).map(|payload|
            dom_wait_error("provider_unavailable", "dom_wait_deadline_exceeded", payload)) {
            result = Err(error);
        }
        let payload = match &mut result { Ok(payload) => payload, Err(error) => &mut error.payload };
        payload.insert("cdpCallElapsedMs".into(), json!(deadline.started.elapsed().as_millis()));
        payload.insert("cdpCallDeadlineExceeded".into(), json!(expired));
        complete_dom_find(result, SessionSnapshot::capture().observation_since(before))
    }
}

fn dom_find_dispatch(env: &RuntimeEnv, query: &JsonObject) -> Result<JsonObject, ProviderError> {
    let selector = dom_query_optional_string(query, "selector")?;
    let text = dom_query_optional_string(query, "text")?;
    let role = dom_query_optional_string(query, "role")?;
    let page_id = dom_query_optional_string(query, "pageId")?;
    let page_url = dom_query_optional_string(query, "pageUrl")?;
    let page_title = dom_query_optional_string(query, "pageTitle")?;
    if selector.trim().is_empty() && text.trim().is_empty() && role.trim().is_empty() {
        return Err(dom_find_validation_error(
            "$",
            "dom_query_selector_missing",
            "dom.find requires selector, text, or role.",
        ));
    }
    let page = select_page(env, page_id, page_url, page_title)?;
    let ws_url = page
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .ok_or_else(|| ProviderError::unavailable("CDP page missing webSocketDebuggerUrl"))?;

    let preamble = dom_match_js_preamble(selector, text, role, "match");
    let expr = format!(
        r#"(() => {{
{preamble}
  if (!match) return null;
  const r = match.getBoundingClientRect();
  return {{
    tagName: match.tagName,
    text: (match.innerText || match.textContent || '').trim().slice(0, 120),
    role: match.getAttribute('role') || '',
    bounds: {{ left: Math.round(r.left), top: Math.round(r.top), width: Math.round(r.width), height: Math.round(r.height) }}
  }};
}})()"#,
    );
    let res = ws_cdp_call(
        ws_url,
        "Runtime.evaluate",
        json!({ "expression": expr, "returnByValue": true }),
    )
    .map_err(|mut err| {
        err.payload.insert("domPageMatched".to_string(), json!(true));
        err.payload.insert("domEvaluateAttempted".to_string(), json!(true));
        err.payload.insert("domEvaluateResultReceived".to_string(), json!(false));
        err
    })?;
    if let Some(exception) = res.get("exceptionDetails") {
        let mut payload = json_err(
            "provider_unavailable",
            "DOM query evaluation raised a JavaScript exception.",
        );
        payload.insert("domPageMatched".to_string(), json!(true));
        payload.insert("domEvaluateAttempted".to_string(), json!(true));
        payload.insert("domEvaluateResultReceived".to_string(), json!(true));
        payload.insert("degradedReason".to_string(), json!("dom_query_script_exception"));
        payload.insert("providerScriptError".to_string(), exception.clone());
        return Err(ProviderError::new(
            "provider_unavailable",
            "DOM query evaluation raised a JavaScript exception.",
            payload,
        ));
    }
    let Some(val) = res.get("result").and_then(|r| r.get("value")) else {
        let mut payload = json_err(
            "provider_unavailable",
            "CDP Runtime.evaluate returned no value for dom.find.",
        );
        payload.insert("domPageMatched".to_string(), json!(true));
        payload.insert("domEvaluateAttempted".to_string(), json!(true));
        payload.insert("domEvaluateResultReceived".to_string(), json!(true));
        payload.insert(
            "degradedReason".to_string(),
            json!("dom_query_response_invalid"),
        );
        return Err(ProviderError::new(
            "provider_unavailable",
            "CDP Runtime.evaluate returned no value for dom.find.",
            payload,
        ));
    };
    if val.is_null() {
        let mut payload = json_err("target_not_found", "No DOM element matched the query.");
        payload.insert("domPageMatched".to_string(), json!(true));
        payload.insert("domEvaluateAttempted".to_string(), json!(true));
        payload.insert("domEvaluateResultReceived".to_string(), json!(true));
        payload.insert("observationCompleted".to_string(), json!(true));
        payload.insert("observationStatus".to_string(), json!("not_found"));
        return Err(ProviderError::new(
            "target_not_found",
            "No DOM element matched the query.",
            payload,
        ));
    }
    if !val.is_object() {
        let mut payload = json_err(
            "provider_unavailable",
            "CDP Runtime.evaluate returned a non-object value for dom.find.",
        );
        payload.insert("domPageMatched".to_string(), json!(true));
        payload.insert("domEvaluateAttempted".to_string(), json!(true));
        payload.insert("domEvaluateResultReceived".to_string(), json!(true));
        payload.insert(
            "degradedReason".to_string(),
            json!("dom_query_response_invalid"),
        );
        return Err(ProviderError::new(
            "provider_unavailable",
            "CDP Runtime.evaluate returned a non-object value for dom.find.",
            payload,
        ));
    }

    let page_id = page.get("id").and_then(Value::as_str).unwrap_or("page");
    // CSS selectors and visible text can both contain ':'. Keep their boundaries
    // and include the endpoint because some pages only have a placeholder ID.
    let locator = json!([page_id, ws_url, selector, text, role]);
    let target_id = format!("dom:{}", hash_text_16(&locator.to_string()));
    let mut target = JsonObject::new();
    target.insert("targetId".to_string(), json!(target_id));
    target.insert("kind".to_string(), json!("dom"));
    target.insert("route".to_string(), json!("dom"));
    target.insert("selector".to_string(), json!(selector));
    target.insert("text".to_string(), json!(text));
    target.insert("role".to_string(), json!(role));
    target.insert("pageId".to_string(), json!(page_id));
    target.insert(
        "pageUrl".to_string(),
        page.get("url").cloned().unwrap_or(Value::Null),
    );
    target.insert(
        "pageTitle".to_string(),
        page.get("title").cloned().unwrap_or(Value::Null),
    );
    target.insert("wsUrl".to_string(), json!(ws_url));
    if let Some(bounds) = val.get("bounds") {
        target.insert("bounds".to_string(), bounds.clone());
    }
    if let Some(tag) = val.get("tagName") {
        target.insert("tagName".to_string(), tag.clone());
    }

    let mut out = JsonObject::new();
    out.insert("ok".to_string(), json!(true));
    out.insert("provider".to_string(), json!("dom"));
    out.insert("route".to_string(), json!("dom"));
    out.insert("domPageMatched".to_string(), json!(true));
    out.insert("domEvaluateAttempted".to_string(), json!(true));
    out.insert("domEvaluateResultReceived".to_string(), json!(true));
    out.insert("observationCompleted".to_string(), json!(true));
    out.insert("observationStatus".to_string(), json!("found"));
    out.insert("target".to_string(), Value::Object(target));
    Ok(out)
}

const DOM_LIST_SCAN_LIMIT: usize = 2000;
const DOM_LIST_LOCATOR_DEPTH: usize = 128;
const DOM_LIST_LOCATOR_LENGTH: usize = 4096;

fn dom_list_error(code: &str, reason: &str, evidence: &JsonObject) -> ProviderError {
    let mut out = evidence.clone();
    for key in ["candidates", "count", "nextOffset", "examinedElements", "truncationReason"] {
        out.remove(key);
    }
    out.insert("searchComplete".into(), json!(false));
    out.insert("observationCompleted".into(), json!(false));
    out.insert("observationStatus".into(), json!("unavailable"));
    out.insert("degradedReason".into(), json!(reason));
    ProviderError::new(code, "DOM candidates could not be listed.", out)
}

fn dom_list_endpoint(env: &RuntimeEnv, deadline: CdpDeadline, out: &mut JsonObject) -> Option<String> {
    for key in ["WINDOWS_CONTROL_MCP_DOM_CDP_URL", "WINDOWS_CONTROL_MCP_CDP_URL"] {
        if let Some(value) = env.get(key).map(|value| value.trim()).filter(|value| !value.is_empty()) {
            return Some(value.to_owned());
        }
    }
    if env.get("WINDOWS_CONTROL_MCP_CDP_AUTO_DISCOVER")
        .is_some_and(|value| matches!(value.trim(), "1" | "true" | "TRUE" | "yes")) {
        for port in [9222, 9223, 9229, 9333] {
            let remaining = deadline.remaining().ok()?;
            let probe = CdpDeadline::new(remaining.min(Duration::from_millis(150)));
            let endpoint = format!("http://127.0.0.1:{port}");
            let mut written = false;
            let result = http_get_json_with_deadline(&format!("{endpoint}/json/version"), probe, &mut written);
            if written { out.insert("cdpHttpRequestWriteAttempted".into(), json!(true)); }
            if result.is_ok() && deadline.remaining().is_ok() { return Some(endpoint); }
        }
    }
    None
}

fn dom_list_select_page(
    env: &RuntimeEnv, query: &JsonObject, deadline: CdpDeadline, out: &mut JsonObject,
) -> Result<(String, Option<String>), ProviderError> {
    let endpoint = dom_list_endpoint(env, deadline, out).ok_or_else(|| dom_list_error(
        "provider_unavailable", if deadline.remaining().is_err() { "dom_list_deadline_exceeded" }
            else { "dom_list_endpoint_not_configured" }, out,
    ))?;
    out.insert("endpointConfigured".into(), json!(true));
    if let Err(error) = parse_loopback_host_port(&endpoint) {
        return Err(dom_list_error(&error.code, "dom_list_endpoint_invalid", out));
    }
    let filter = |key: &str| query.get(key).and_then(Value::as_str).unwrap_or("");
    let (page_id, page_url, page_title) = (filter("pageId"), filter("pageUrl"), filter("pageTitle"));
    let pages = if endpoint.starts_with("ws://") {
        if page_id.is_empty() && page_url.is_empty() && page_title.is_empty() {
            out.insert("pageIdentitySource".into(), json!("configured_endpoint"));
            return Ok((endpoint, None));
        }
        let mut written = false;
        let response = ws_cdp_call_inner(&endpoint, "Target.getTargetInfo", json!({}), deadline, &mut written);
        out.insert("cdpRequestWriteAttempted".into(), json!(written));
        let response = response.map_err(|_| dom_list_error("provider_unavailable", "dom_list_page_lookup_failed", out))?;
        let info = &response["targetInfo"];
        if !["targetId", "type", "url", "title"].iter().all(|key| info[*key].is_string()) {
            return Err(dom_list_error("provider_unavailable", "dom_list_page_response_invalid", out));
        }
        json!([{"id":info["targetId"], "type":info["type"], "url":info["url"],
            "title":info["title"], "webSocketDebuggerUrl":endpoint}])
    } else {
        let mut written = false;
        let response = http_get_json_with_deadline(
            &format!("{}/json/list", endpoint.trim_end_matches('/')), deadline, &mut written,
        );
        if written { out.insert("cdpHttpRequestWriteAttempted".into(), json!(true)); }
        response.map_err(|_| dom_list_error("provider_unavailable", "dom_list_page_lookup_failed", out))?
    };
    let pages = pages.as_array().ok_or_else(||
        dom_list_error("provider_unavailable", "dom_list_page_response_invalid", out))?;
    for page in pages {
        if page["type"] != "page"
            || (!page_id.is_empty() && page["id"].as_str() != Some(page_id))
            || (!page_url.is_empty() && !page["url"].as_str().is_some_and(|value| value.contains(page_url)))
            || (!page_title.is_empty() && !page["title"].as_str().is_some_and(|value| value.contains(page_title))) {
            continue;
        }
        let id = page["id"].as_str().filter(|value| !value.trim().is_empty());
        let ws = page["webSocketDebuggerUrl"].as_str().filter(|value| value.starts_with("ws://"));
        let (Some(id), Some(ws)) = (id, ws) else {
            return Err(dom_list_error("provider_unavailable", "dom_list_page_identity_unavailable", out));
        };
        if parse_loopback_host_port(ws).is_err() {
            return Err(dom_list_error("provider_unavailable", "dom_list_page_identity_unavailable", out));
        }
        out.insert("pageIdentitySource".into(), json!("page_id"));
        return Ok((ws.to_owned(), Some(id.to_owned())));
    }
    Err(dom_list_error("target_not_found", "dom_list_page_not_found", out))
}

fn dom_list_structural_locator(selector: &str) -> Result<Option<&'static str>, ()> {
    if selector.len() > DOM_LIST_LOCATOR_LENGTH { return Ok(Some("selector_length_limit")); }
    let mut segments = selector.split(" > ");
    if segments.next() != Some(":root") { return Err(()); }
    let mut depth = 1;
    for segment in segments {
        depth += 1;
        let position = segment.strip_prefix(":nth-child(").and_then(|value| value.strip_suffix(')')).ok_or(())?;
        if position.starts_with('0') || !position.bytes().all(|value| value.is_ascii_digit())
            || position.parse::<usize>().ok().is_none_or(|value| value == 0) { return Err(()); }
    }
    Ok((depth > DOM_LIST_LOCATOR_DEPTH).then_some("depth_limit"))
}

fn dom_list_complete(mut out: JsonObject, deadline: CdpDeadline) -> Result<JsonObject, ProviderError> {
    out.insert("cdpCallElapsedMs".into(), json!(deadline.started.elapsed().as_millis()));
    let expired = deadline.remaining().is_err();
    out.insert("cdpCallDeadlineExceeded".into(), json!(expired));
    if expired { return Err(dom_list_error("provider_unavailable", "dom_list_deadline_exceeded", &out)); }
    out.insert("observationCompleted".into(), json!(true));
    out.insert("observationStatus".into(), json!("listed"));
    Ok(out)
}

/// Enumerate bounded metadata on one selected page without creating cached targets.
/// CSS evaluation and DNS are not cancellable; the shared client CDP budget rejects
/// late results, including page selection, response parsing and locator validation.
pub fn dom_list(env: &RuntimeEnv, query: &JsonObject) -> Result<JsonObject, ProviderError> {
    let mut out = json!({"provider":"dom", "route":"dom-script", "identitySemantics":"locator_requery",
        "domPageMatched":false, "domEvaluateAttempted":false, "domEvaluateResultReceived":false,
        "liveReadAttempted":false, "targetStored":false, "dispatched":false, "verified":false,
        "captureAttempted":false, "captureProduced":false, "minimizedWakeAttempted":false,
        "minimizedWakeApplied":false, "observationCompleted":false, "observationStatus":"unavailable",
        "cdpRequestWriteAttempted":false, "cdpHttpRequestWriteAttempted":false,
        "endpointConfigured":false, "searchComplete":false, "timeoutScope":"cdp_transport",
        "scanLimit":DOM_LIST_SCAN_LIMIT}).as_object().cloned().unwrap();
    if query.keys().any(|key| !matches!(key.as_str(), "selector" | "text" | "role" | "pageId" | "pageUrl"
        | "pageTitle" | "offset" | "limit" | "timeoutMs"))
        || ["selector", "text", "role", "pageId", "pageUrl", "pageTitle"].iter()
            .any(|key| query.get(*key).is_some_and(|value| !value.is_string())) {
        return Err(dom_list_error("validation_failed", "dom_list_arguments_invalid", &out));
    }
    let field = |key: &str| query.get(key).and_then(Value::as_str).unwrap_or("");
    let (selector, text, role) = (field("selector"), field("text"), field("role"));
    if [selector, text, role].iter().all(|value| value.trim().is_empty()) {
        return Err(dom_list_error("validation_failed", "dom_list_locator_missing", &out));
    }
    let integer = |key: &str, default: usize, minimum: usize, maximum: usize| {
        match query.get(key) {
            None => Some(default),
            Some(value) => value.as_f64().filter(|value| value.is_finite() && value.fract() == 0.0
                && *value >= minimum as f64 && *value <= maximum as f64).map(|value| value as usize),
        }
    };
    let (Some(offset), Some(limit), Some(timeout)) = (integer("offset", 0, 0, 1999),
        integer("limit", 20, 1, 50), integer("timeoutMs", 1000, 50, 5000)) else {
        return Err(dom_list_error("validation_failed", "dom_list_limits_invalid", &out));
    };
    out.insert("offset".into(), json!(offset));
    out.insert("limitedTo".into(), json!(limit));
    out.insert("requestedTimeoutMs".into(), json!(timeout));
    out.insert("effectiveTimeoutMs".into(), json!(timeout.min(2500)));
    let deadline = CdpDeadline::new(Duration::from_millis(timeout as u64).min(CDP_TIMEOUT));
    out.insert("liveReadAttempted".into(), json!(true));
    let (ws_url, page_id) = dom_list_select_page(env, query, deadline, &mut out)?;
    out.insert("domPageMatched".into(), json!(true));
    let expression = format!(r#"(() => {{
  const sel = {sel}, txt = {text}, role = {role};
  const nodes = document.querySelectorAll(sel || '*');
  const candidates = [];
  let examined = 0, matched = 0, more = false;
  const preview = (value, limit) => {{
    let result = '', count = 0;
    for (const scalar of value) {{ if (count++ === limit) break; result += scalar; }}
    return result;
  }};
  const locate = el => {{
    const steps = [];
    let node = el;
    while (node !== document.documentElement) {{
      if (!node || !node.isConnected || node.ownerDocument !== document || !node.parentElement)
        return {{ selector: null, locatorUnavailableReason: 'detached_target' }};
      if (steps.length >= {max_depth} - 1)
        return {{ selector: null, locatorUnavailableReason: 'depth_limit' }};
      let position = 1;
      for (let sibling = node.previousElementSibling; sibling; sibling = sibling.previousElementSibling) position++;
      steps.push(':nth-child(' + position + ')');
      node = node.parentElement;
    }}
    steps.reverse();
    const selector = ':root' + (steps.length ? ' > ' + steps.join(' > ') : '');
    if (selector.length > {max_length}) return {{ selector: null, locatorUnavailableReason: 'selector_length_limit' }};
    return {{ selector, locatorUnavailableReason: null }};
  }};
  for (let i = 0; i < nodes.length && examined < {scan_limit}; i++) {{
    const el = nodes[i];
    examined++;
    if (role && (el.getAttribute('role') || '').toLowerCase() !== role.toLowerCase()) continue;
    if (txt && !(el.innerText || el.textContent || '').toLowerCase().includes(txt.toLowerCase())) continue;
    const index = matched++;
    if (index < {offset}) continue;
    if (candidates.length === {limit}) {{ more = true; break; }}
    const input = el instanceof HTMLInputElement;
    const textarea = el instanceof HTMLTextAreaElement;
    const readonlyInput = input && !['hidden','range','color','checkbox','radio','file','submit','image','reset','button'].includes(el.type);
    const disabled = el.matches(':disabled'), enabled = el.matches(':enabled');
    candidates.push({{ index, tagName: preview(el.tagName, 128), inputType: input ? preview(el.type, 64) : null,
      role: preview(el.getAttribute('role') || '', 128), isEnabled: disabled || enabled ? !disabled : null,
      isReadOnly: textarea || readonlyInput ? el.readOnly : null, ...locate(el) }});
  }}
  const reason = more ? 'result_limit' : examined < nodes.length ? 'scan_limit' : null;
  return {{ candidates, examinedElements: examined, totalElements: nodes.length, matchedCount: matched,
    searchComplete: reason === null, truncated: reason !== null, truncationReason: reason }};
}})()"#, sel=json!(selector), text=json!(text), role=json!(role), max_depth=DOM_LIST_LOCATOR_DEPTH,
        max_length=DOM_LIST_LOCATOR_LENGTH, scan_limit=DOM_LIST_SCAN_LIMIT);
    let mut written = false;
    out.insert("domEvaluateAttempted".into(), json!(true));
    let response = ws_cdp_call_inner(&ws_url, "Runtime.evaluate",
        json!({"expression":expression, "returnByValue":true, "silent":true}), deadline, &mut written);
    if written { out.insert("cdpRequestWriteAttempted".into(), json!(true)); }
    let response = response.map_err(|_| dom_list_error("provider_unavailable", "dom_list_transport_failed", &out))?;
    out.insert("domEvaluateResultReceived".into(), json!(true));
    if response.get("exceptionDetails").is_some() {
        return Err(dom_list_error("provider_unavailable", "dom_list_script_exception", &out));
    }
    let invalid = || dom_list_error("provider_unavailable", "dom_list_response_invalid", &out);
    let sample = response.get("result").filter(|result| result["type"] == "object" && result.get("subtype").is_none())
        .and_then(|result| result.get("value")).and_then(Value::as_object).ok_or_else(invalid)?;
    let rows = sample.get("candidates").and_then(Value::as_array).filter(|rows| rows.len() <= limit).ok_or_else(invalid)?;
    let examined = sample.get("examinedElements").and_then(Value::as_u64).filter(|value| *value <= DOM_LIST_SCAN_LIMIT as u64).ok_or_else(invalid)? as usize;
    let total = sample.get("totalElements").and_then(Value::as_u64).ok_or_else(invalid)?;
    let matched = sample.get("matchedCount").and_then(Value::as_u64).filter(|value| *value <= examined as u64).ok_or_else(invalid)? as usize;
    let reason = sample.get("truncationReason").ok_or_else(invalid)?;
    let extra = reason.as_str() == Some("result_limit");
    let scan_limited = reason.as_str() == Some("scan_limit");
    let complete = reason.is_null();
    if !(extra || scan_limited || complete) || total < examined as u64
        || sample.get("searchComplete").and_then(Value::as_bool) != Some(complete)
        || sample.get("truncated").and_then(Value::as_bool) != Some(!complete)
        || (extra && (rows.len() != limit || matched != offset + limit + 1))
        || (scan_limited && (examined != DOM_LIST_SCAN_LIMIT || total <= examined as u64))
        || (complete && total != examined as u64)
        || (!extra && rows.len() != matched.saturating_sub(offset)) {
        return Err(invalid());
    }
    let mut candidates = Vec::with_capacity(rows.len());
    for (position, row) in rows.iter().enumerate() {
        let index = row.get("index").and_then(Value::as_u64);
        if index != Some((offset + position) as u64)
            || !row["tagName"].as_str().is_some_and(|value| !value.is_empty() && value.chars().count() <= 128)
            || !row["role"].as_str().is_some_and(|value| value.chars().count() <= 128)
            || !row.get("inputType").is_some_and(|value| value.is_null()
                || value.as_str().is_some_and(|value| value.chars().count() <= 64))
            || !["isEnabled", "isReadOnly"].iter().all(|key| row.get(*key).is_some_and(|value| value.is_null() || value.is_boolean())) {
            return Err(invalid());
        }
        let raw_selector = row.get("selector").ok_or_else(invalid)?;
        let raw_reason = row.get("locatorUnavailableReason").ok_or_else(invalid)?;
        let (selector, unavailable) = if let Some(selector) = raw_selector.as_str() {
            if !raw_reason.is_null() { return Err(invalid()); }
            let unavailable = dom_list_structural_locator(selector).map_err(|_| invalid())?;
            (unavailable.is_none().then_some(selector), unavailable)
        } else if raw_selector.is_null() && matches!(raw_reason.as_str(), Some("depth_limit" | "selector_length_limit" | "detached_target")) {
            (None, raw_reason.as_str())
        } else { return Err(invalid()); };
        let mut candidate = JsonObject::new();
        for key in ["index", "tagName", "inputType", "role", "isEnabled", "isReadOnly"] {
            candidate.insert(key.into(), row[key].clone());
        }
        candidate.insert("locatorKind".into(), json!("structural"));
        let resolve = selector.map(|selector| {
            let mut query = json!({"selector":selector}).as_object().cloned().unwrap();
            if let Some(id) = page_id.as_ref() { query.insert("pageId".into(), json!(id)); }
            json!({"kind":"dom", "query":query})
        });
        candidate.insert("resolve".into(), resolve.unwrap_or(Value::Null));
        if let Some(reason) = unavailable { candidate.insert("locatorUnavailableReason".into(), json!(reason)); }
        candidates.push(Value::Object(candidate));
    }
    out.insert("count".into(), json!(candidates.len()));
    out.insert("candidates".into(), json!(candidates));
    out.insert("examinedElements".into(), json!(examined));
    out.insert("searchComplete".into(), json!(complete));
    out.insert("truncated".into(), json!(!complete));
    out.insert("truncationReason".into(), reason.clone());
    if extra { out.insert("nextOffset".into(), json!(offset + limit)); }
    dom_list_complete(out, deadline)
}

fn dom_read_evidence(include_value: bool, include_text: bool, timeout_ms: u64) -> JsonObject {
    let mut out = json!({
        "provider": "dom", "route": "dom-script",
        "identitySemantics": "locator_requery",
        "liveReadAttempted": false, "targetRequeryAttempted": false,
        "observationCompleted": false, "observationStatus": "unavailable",
        "dispatched": false, "verified": false, "visualChangeObserved": null,
        "minimizedWakeAttempted": false, "minimizedWakeApplied": false,
        "includeValue": include_value, "valueReadAttempted": false,
        "includeText": include_text, "textReadAttempted": false,
        "textReadMethod": "filtered_dom_text_nodes",
        "textNodeLimit": 2048, "textDepthLimit": 64,
        "requestedTimeoutMs": timeout_ms,
        "effectiveTimeoutMs": timeout_ms.min(CDP_TIMEOUT.as_millis() as u64),
        "timeoutScope": "cdp_transport",
        "cdpRequestWriteAttempted": false
    }).as_object().cloned().unwrap();
    out.insert("valueObservation".into(), json!(if include_value { "unavailable" } else { "not_requested" }));
    out.insert("textObservation".into(), json!(if include_text { "unavailable" } else { "not_requested" }));
    out
}

fn dom_read_error(code: &str, reason: &str, evidence: &JsonObject) -> ProviderError {
    let mut payload = evidence.clone();
    for key in ["values", "valueLength", "valueTruncated", "scrollValues", "texts", "textReturnedChars", "textTruncated",
        "textScanComplete", "textExaminedNodes", "isEnabled", "isReadOnly",
        "isSelected", "toggleState", "isOffscreen", "expansionState"] {
        payload.remove(key);
    }
    if payload.get("valueObservation").and_then(Value::as_str) == Some("observed") {
        payload.insert("valueObservation".into(), json!("unavailable"));
    }
    if payload.get("textObservation").and_then(Value::as_str) == Some("observed") {
        payload.insert("textObservation".into(), json!("unavailable"));
    }
    if payload.get("scrollObservation").and_then(Value::as_str) == Some("observed") {
        payload.insert("scrollObservation".into(), json!("unavailable"));
    }
    payload.insert("degradedReason".into(), json!(reason));
    // Never propagate CDP exceptions, transport text, or the evaluated object: each
    // can contain page text even when no value was requested.
    ProviderError::new(code, "The DOM target could not be read.", payload)
}

/// Re-query one stored locator on its original CDP page without input or capture.
/// The timeout bounds the CDP transport budget (capped at CDP_TIMEOUT), not DNS
/// resolution or execution continuing in the browser after the client disconnects.
pub fn dom_read(
    target: &JsonObject, include_value: bool, include_text: bool, include_scroll: bool, max_chars: usize, timeout_ms: u64,
) -> Result<JsonObject, ProviderError> {
    let mut out = dom_read_evidence(include_value, include_text, timeout_ms);
    out.insert("includeScroll".into(), json!(include_scroll));
    out.insert("scrollReadAttempted".into(), json!(false));
    out.insert("scrollReadMethod".into(), json!("element_scroll_metrics"));
    out.insert("scrollObservation".into(), json!(if include_scroll { "unavailable" } else { "not_requested" }));
    if !(1..=16384).contains(&max_chars) || !(50..=5000).contains(&timeout_ms) {
        return Err(dom_read_error("validation_failed", "dom_read_limits_invalid", &out));
    }
    let Some(ws_url) = target.get("wsUrl").and_then(Value::as_str)
        .filter(|url| !url.trim().is_empty()) else {
        return Err(dom_read_error("validation_failed", "dom_read_target_invalid", &out));
    };
    if !ws_url.starts_with("ws://") {
        return Err(dom_read_error("validation_failed", "dom_read_target_invalid", &out));
    }
    if let Err(error) = parse_loopback_host_port(ws_url) {
        return Err(dom_read_error(&error.code, "dom_read_target_invalid", &out));
    }
    if ["selector", "text", "role"].iter().any(|key|
        target.get(*key).is_some_and(|value| !value.is_string())) {
        return Err(dom_read_error("validation_failed", "dom_read_locator_invalid", &out));
    }
    let query = |key: &str| target.get(key).and_then(Value::as_str).unwrap_or("");
    let (selector, text, role) = (query("selector"), query("text"), query("role"));
    if selector.is_empty() && text.is_empty() && role.is_empty() {
        return Err(dom_read_error("validation_failed", "dom_read_locator_invalid", &out));
    }
    let preamble = dom_match_js_preamble(selector, text, role, "el");
    let expression = format!(r#"(() => {{
{preamble}
  if (!el) return {{ found: false }};
  const input = el instanceof HTMLInputElement;
  const textarea = el instanceof HTMLTextAreaElement;
  const readonlyInput = input && ![
    'hidden', 'range', 'color', 'checkbox', 'radio', 'file',
    'submit', 'image', 'reset', 'button'
  ].includes(el.type);
  const sample = {{
    found: true,
    isEnabled: {DOM_ENABLED_STATE_JS},
    isReadOnly: textarea || readonlyInput ? el.readOnly : null,
    isSelected: el instanceof HTMLOptionElement ? el.selected : null,
    toggleState: input && ['checkbox', 'radio'].includes(el.type)
      ? (el.type === 'checkbox' && el.indeterminate ? 'indeterminate' : el.checked ? 'on' : 'off') : null,
    expansionState: {DOM_EXPANSION_STATE_JS},
    valueObservation: 'not_requested', valueReadAttempted: false, value: null,
    textObservation: 'not_requested', textReadAttempted: false, text: null,
    textReturnedChars: null, textTruncated: null, textScanComplete: null, textExaminedNodes: 0,
    scrollObservation: 'not_requested', scrollReadAttempted: false, scroll: null
  }};
  if ({include_scroll}) {{
    if (!(el instanceof HTMLElement) || el === document.documentElement || el === document.body ||
        ['INPUT','TEXTAREA','SELECT','OPTION','IFRAME'].includes(el.tagName) || el.isContentEditable) {{
      sample.scrollObservation = 'unsupported_control';
    }} else {{
      sample.scrollReadAttempted = true;
      sample.scrollObservation = 'read_failed';
      try {{
        if (el.getClientRects().length === 0) {{
          sample.scrollObservation = 'no_layout_box';
        }} else {{
          const scroll = {{scrollLeft:el.scrollLeft, scrollTop:el.scrollTop,
            scrollWidth:el.scrollWidth, scrollHeight:el.scrollHeight,
            clientWidth:el.clientWidth, clientHeight:el.clientHeight}};
          if (Object.values(scroll).every(value => typeof value === 'number' && Number.isFinite(value)) &&
              [scroll.scrollWidth,scroll.scrollHeight,scroll.clientWidth,scroll.clientHeight].every(value => value >= 0)) {{
            sample.scroll = scroll; sample.scrollObservation = 'observed';
          }}
        }}
      }} catch {{ /* No partial metrics, page exception or fallback. */ }}
    }}
  }}
  if ({include_value}) {{
    if (!textarea && !(input && el.type === 'text')) {{
      sample.valueObservation = 'unsupported_control';
    }} else if (!['', 'on', 'off'].includes(el.autocomplete)) {{
      sample.valueObservation = 'protected_control';
    }} else {{
      sample.valueReadAttempted = true;
      const value = el.value;
      sample.valueObservation = typeof value === 'string' ? 'observed' : 'read_failed';
      if (typeof value === 'string') sample.value = value;
    }}
  }}
  if ({include_text}) {{
    const readText = () => {{
      const excluded = node => !(node instanceof HTMLElement) ||
        ['INPUT', 'TEXTAREA', 'SELECT', 'OPTION', 'SCRIPT', 'STYLE', 'TEMPLATE', 'NOSCRIPT', 'IFRAME'].includes(node.tagName) ||
        node.isContentEditable;
      const hidden = node => {{
        const style = getComputedStyle(node);
        return node.hidden || style.display === 'none' || ['hidden', 'collapse'].includes(style.visibility);
      }};
      // Check ancestors before reading any text; do not cross a shadow boundary.
      let ancestor = el;
      let ancestorDepth = 0;
      while (ancestor) {{
        if (ancestorDepth++ >= 64 || sample.textExaminedNodes >= 2048) {{
          sample.textObservation = 'incomplete'; sample.textScanComplete = false; return;
        }}
        sample.textExaminedNodes++;
        if (excluded(ancestor)) {{ sample.textObservation = 'unsupported_control'; return; }}
        if (hidden(ancestor)) {{ sample.textObservation = 'hidden_control'; return; }}
        ancestor = ancestor.parentElement;
      }}
      if (el.getRootNode() !== document) {{ sample.textObservation = 'unsupported_control'; return; }}
      sample.textReadAttempted = true;
      let text = '';
      let count = 0;
      let hasText = false;
      let truncated = false;
      const append = character => {{
        if (count === {max_chars}) {{ truncated = true; return false; }}
        text += character; count++; return true;
      }};
      // Cursor traversal visits one node at a time; neither broad sibling lists
      // nor skipped descendants can evade the explicit visit budget.
      let node = el.firstChild;
      let depth = 1;
      while (node) {{
        if (sample.textExaminedNodes >= 2048 || depth > 64) {{
          sample.textObservation = 'incomplete'; sample.textScanComplete = false; return;
        }}
        sample.textExaminedNodes++;
        let descend = false;
        if (node.nodeType === Node.TEXT_NODE) {{
          const value = node.nodeValue;
          if (typeof value !== 'string') throw new Error('DOM text node unavailable');
          if (value.length) {{
            if (hasText && !append('\n')) break;
            // String iteration reads at most maxChars+1 Unicode scalars, even
            // when a single node contains a much larger backing string.
            for (const character of value) {{ if (!append(character)) break; }}
            hasText = true;
            if (truncated) break;
          }}
        }} else if (node.nodeType === Node.ELEMENT_NODE) {{
          descend = !excluded(node) && !hidden(node);
        }}
        if (descend && node.firstChild) {{ node = node.firstChild; depth++; continue; }}
        while (node !== el && !node.nextSibling) {{ node = node.parentNode; depth--; }}
        if (node === el) break;
        node = node.nextSibling;
      }}
      sample.textObservation = 'observed';
      sample.text = text; sample.textReturnedChars = count;
      sample.textTruncated = truncated; sample.textScanComplete = !truncated;
    }};
    readText();
  }}
  if (!el.isConnected || el.ownerDocument !== document) return {{ found: false }};
  return sample;
}})()"#);
    let deadline = CdpDeadline::new(Duration::from_millis(timeout_ms).min(CDP_TIMEOUT));
    let mut request_write_attempted = false;
    out.insert("liveReadAttempted".into(), json!(true));
    let response = ws_cdp_call_inner(ws_url, "Runtime.evaluate",
        json!({"expression": expression, "returnByValue": true, "silent": true}),
        deadline, &mut request_write_attempted);
    out.insert("targetRequeryAttempted".into(), json!(request_write_attempted));
    out.insert("cdpRequestWriteAttempted".into(), json!(request_write_attempted));
    if include_value && request_write_attempted {
        out.insert("valueReadAttempted".into(), Value::Null);
    }
    if include_text && request_write_attempted {
        out.insert("textReadAttempted".into(), Value::Null);
    }
    if include_scroll && request_write_attempted {
        out.insert("scrollReadAttempted".into(), Value::Null);
    }
    out.insert("cdpCallElapsedMs".into(), json!(deadline.started.elapsed().as_millis()));
    out.insert("cdpCallDeadlineExceeded".into(), json!(deadline.started.elapsed() >= deadline.budget));
    let response = response.map_err(|_|
        dom_read_error("provider_unavailable", "dom_read_transport_failed", &out))?;
    if response.get("exceptionDetails").is_some() {
        return Err(dom_read_error("provider_unavailable", "dom_read_script_exception", &out));
    }
    let remote = response.get("result");
    let sample = remote.filter(|result| result.get("type").and_then(Value::as_str) == Some("object")
        && result.get("subtype").is_none())
        .and_then(|result| result.get("value")).and_then(Value::as_object)
        .ok_or_else(|| dom_read_error("provider_unavailable", "dom_read_response_invalid", &out))?;
    match sample.get("found").and_then(Value::as_bool) {
        Some(false) => return Err(dom_read_error("stale_target", "dom_read_target_missing", &out)),
        Some(true) => {}
        None => return Err(dom_read_error("provider_unavailable", "dom_read_response_invalid", &out)),
    }
    let nullable_bool = |key: &str| sample.get(key).is_some_and(|value| value.is_null() || value.is_boolean());
    let toggle_valid = sample.get("toggleState").is_some_and(|value| value.is_null()
        || matches!(value.as_str(), Some("on" | "off" | "indeterminate")));
    let expansion_valid = sample.get("expansionState").is_some_and(|value| value.is_null()
        || matches!(value.as_str(), Some("expanded" | "collapsed")));
    if !["isEnabled", "isReadOnly", "isSelected"].iter().all(|key| nullable_bool(key)) || !toggle_valid || !expansion_valid {
        return Err(dom_read_error("provider_unavailable", "dom_read_response_invalid", &out));
    }
    let observation = sample.get("valueObservation").and_then(Value::as_str);
    let attempted = sample.get("valueReadAttempted").and_then(Value::as_bool);
    let value = sample.get("value");
    let valid_value = match (include_value, observation, attempted) {
        (false, Some("not_requested"), Some(false))
        | (true, Some("unsupported_control" | "protected_control"), Some(false)) => value == Some(&Value::Null),
        (true, Some("observed"), Some(true)) => value.is_some_and(Value::is_string),
        (true, Some("read_failed"), Some(true)) => {
            out.insert("valueReadAttempted".into(), json!(true));
            out.insert("valueObservation".into(), json!("read_failed"));
            return Err(dom_read_error("provider_unavailable", "dom_read_value_failed", &out));
        }
        _ => false,
    };
    if !valid_value {
        return Err(dom_read_error("provider_unavailable", "dom_read_response_invalid", &out));
    }
    attach_dom_read_text(&mut out, sample, include_text, max_chars)?;
    attach_dom_read_scroll(&mut out, sample, include_scroll)?;
    for key in ["isEnabled", "isReadOnly", "isSelected", "toggleState", "expansionState", "valueObservation", "valueReadAttempted"] {
        out.insert(key.into(), sample[key].clone());
    }
    out.insert("isOffscreen".into(), Value::Null);
    out.insert("valueLength".into(), Value::Null);
    out.insert("valueTruncated".into(), Value::Null);
    if let Some(value) = value.and_then(Value::as_str) {
        let length = value.chars().count();
        let bounded: String = value.chars().take(max_chars).collect();
        out.insert("values".into(), json!([{"text": bounded}]));
        out.insert("valueLength".into(), json!(length));
        out.insert("valueTruncated".into(), json!(length > max_chars));
    }
    dom_read_complete(out, deadline)
}

fn attach_dom_read_scroll(out: &mut JsonObject, sample: &JsonObject, include: bool) -> Result<(), ProviderError> {
    let observation = sample.get("scrollObservation").and_then(Value::as_str);
    let attempted = sample.get("scrollReadAttempted").and_then(Value::as_bool);
    let scroll = sample.get("scroll");
    if !include {
        let absent = ["scrollObservation", "scrollReadAttempted", "scroll"].iter().all(|key| !sample.contains_key(*key));
        if absent || (observation == Some("not_requested") && attempted == Some(false) && scroll == Some(&Value::Null)) {
            return Ok(());
        }
    } else {
        if scroll == Some(&Value::Null) && matches!((observation, attempted),
            (Some("unsupported_control"), Some(false)) | (Some("no_layout_box" | "read_failed"), Some(true))) {
            out.insert("scrollObservation".into(), json!(observation));
            out.insert("scrollReadAttempted".into(), json!(attempted));
            return Ok(());
        }
        if observation == Some("observed") && attempted == Some(true) && let Some(scroll) = scroll.and_then(Value::as_object) {
            let fields = ["scrollLeft", "scrollTop", "scrollWidth", "scrollHeight", "clientWidth", "clientHeight"];
            if fields.iter().enumerate().all(|(index, key)| scroll.get(*key).and_then(Value::as_f64)
                .is_some_and(|value| value.is_finite() && (index < 2 || value >= 0.0))) {
                let mut metrics = JsonObject::from_iter(fields.into_iter().map(|key| (key.into(), scroll[key].clone())));
                metrics.insert("unit".into(), json!("css_px"));
                metrics.insert("scope".into(), json!("resolved_element"));
                out.insert("scrollValues".into(), json!([metrics]));
                out.insert("scrollObservation".into(), json!("observed"));
                out.insert("scrollReadAttempted".into(), json!(true));
                return Ok(());
            }
        }
    }
    Err(dom_read_error("provider_unavailable", "dom_read_scroll_response_invalid", out))
}

fn attach_dom_read_text(out: &mut JsonObject, sample: &JsonObject, include_text: bool, max_chars: usize) -> Result<(), ProviderError> {
    let observation = sample.get("textObservation").and_then(Value::as_str);
    let attempted = sample.get("textReadAttempted").and_then(Value::as_bool);
    let text = sample.get("text");
    // Existing non-text peers can omit text fields, but cannot inject a sample
    // through an unrequested path. Requested text always requires a full tuple.
    if !include_text {
        let absent = ["textObservation", "textReadAttempted", "text", "textReturnedChars",
            "textTruncated", "textScanComplete", "textExaminedNodes"].iter().all(|key| !sample.contains_key(*key));
        let unrequested = observation == Some("not_requested") && attempted == Some(false)
            && text == Some(&Value::Null)
            && ["textReturnedChars", "textTruncated", "textScanComplete"].iter().all(|key| sample.get(*key) == Some(&Value::Null))
            && sample.get("textExaminedNodes").and_then(Value::as_u64) == Some(0);
        if absent || unrequested { return Ok(()); }
    } else {
        let nodes_valid = sample.get("textExaminedNodes").and_then(Value::as_u64).is_some_and(|nodes| (1..=2048).contains(&nodes));
        let no_text = text == Some(&Value::Null) && sample.get("textReturnedChars") == Some(&Value::Null)
            && sample.get("textTruncated") == Some(&Value::Null);
        let valid = nodes_valid && match observation {
            Some("observed") => text.and_then(Value::as_str).is_some_and(|text| {
                let length = text.chars().count();
                attempted == Some(true) && length <= max_chars
                    && sample.get("textReturnedChars").and_then(Value::as_u64) == Some(length as u64)
                    && match sample.get("textTruncated").and_then(Value::as_bool) {
                        Some(true) => length == max_chars && sample.get("textScanComplete") == Some(&json!(false)),
                        Some(false) => sample.get("textScanComplete") == Some(&json!(true)),
                        None => false,
                    }
            }),
            Some("unsupported_control" | "hidden_control") => no_text && attempted == Some(false)
                && sample.get("textScanComplete") == Some(&Value::Null),
            Some("incomplete") => no_text && attempted.is_some()
                && sample.get("textScanComplete") == Some(&json!(false)),
            _ => false,
        };
        if valid {
            for key in ["textObservation", "textReadAttempted", "textReturnedChars", "textTruncated", "textScanComplete", "textExaminedNodes"] {
                out.insert(key.into(), sample[key].clone());
            }
            if let Some(text) = text.and_then(Value::as_str) { out.insert("texts".into(), json!([{"text":text}])); }
            return Ok(());
        }
    }
    Err(dom_read_error("provider_unavailable", "dom_read_response_invalid", out))
}

fn dom_read_complete(mut out: JsonObject, deadline: CdpDeadline) -> Result<JsonObject, ProviderError> {
    out.insert("cdpCallElapsedMs".into(), json!(deadline.started.elapsed().as_millis()));
    let expired = deadline.remaining().is_err();
    out.insert("cdpCallDeadlineExceeded".into(), json!(expired));
    if expired {
        return Err(dom_read_error("provider_unavailable", "dom_read_deadline_exceeded", &out));
    }
    out.insert("observationCompleted".into(), json!(true));
    out.insert("observationStatus".into(), json!("observed"));
    Ok(out)
}

/// One semantic scroll on the stored locator's original page. A transport
/// deadline stops waiting, not JavaScript already accepted by the browser.
pub fn dom_scroll_into_view(target: &JsonObject, timeout_ms: u64) -> Result<JsonObject, ProviderError> {
    observe_action(target, "dom-script", "dom_scroll_into_view_readback", |dispatch| {
        dom_scroll_into_view_dispatch(target, timeout_ms, dispatch)
    }).map_err(dom_action_error)
}

fn dom_scroll_error(code: &str, reason: &str, out: &JsonObject) -> ProviderError {
    let mut payload = out.clone();
    payload.insert("degradedReason".into(), json!(reason));
    ProviderError::new(code, "DOM scrollIntoView did not complete a confirmed request.", payload)
}

fn dom_scroll_into_view_dispatch(
    target: &JsonObject, timeout_ms: u64, dispatch: &mut DispatchProgress,
) -> Result<JsonObject, ProviderError> {
    let mut out = json!({"scrollIntoViewAcknowledged":false,
        "domTargetMatchedAfter":null, "viewportIntersectionBefore":null,
        "viewportIntersectionAfter":null, "viewportIntersectionChangeObserved":null,
        "timeoutMs":timeout_ms}).as_object().cloned().unwrap_or_default();
    if !(50..=5000).contains(&timeout_ms) {
        return Err(dom_scroll_error("validation_failed", "dom_scroll_timeout_invalid", &out));
    }
    let Some(ws_url) = target.get("wsUrl").and_then(Value::as_str).filter(|url| url.starts_with("ws://")) else {
        return Err(dom_scroll_error("validation_failed", "dom_scroll_target_invalid", &out));
    };
    if let Err(err) = parse_loopback_host_port(ws_url) {
        return Err(dom_scroll_error(&err.code, "dom_scroll_target_invalid", &out));
    }
    if ["selector", "text", "role"].iter().any(|key|
        target.get(*key).is_some_and(|value| !value.is_string())) {
        return Err(dom_scroll_error("validation_failed", "dom_scroll_locator_invalid", &out));
    }
    let query = |key: &str| target.get(key).and_then(Value::as_str).unwrap_or("");
    let (selector, text, role) = (query("selector"), query("text"), query("role"));
    if [selector, text, role].iter().all(|value| value.trim().is_empty()) {
        return Err(dom_scroll_error("validation_failed", "dom_scroll_locator_invalid", &out));
    }
    let preamble = dom_match_js_preamble(selector, text, role, "el");
    let requery = dom_match_js_preamble(selector, text, role, "current");
    let expression = format!(r#"(() => {{
{preamble}
  if (!el || !el.isConnected || el.ownerDocument !== document)
    return {{ok:false, reason:'stale_target', dispatched:false}};
  if (typeof el.scrollIntoView !== 'function')
    return {{ok:false, reason:'unsupported_target', dispatched:false}};
  const intersection = () => {{
    try {{
      if (!el.isConnected || el.ownerDocument !== document) return null;
      const r = el.getBoundingClientRect(), w = window.innerWidth, h = window.innerHeight;
      if (![r.left,r.top,r.right,r.bottom,w,h].every(Number.isFinite) || w <= 0 || h <= 0) return null;
      return r.right > r.left && r.bottom > r.top && r.right > 0 && r.bottom > 0 && r.left < w && r.top < h;
    }} catch {{ return null; }}
  }};
  const before = intersection();
  el.scrollIntoView({{behavior:'instant', block:'nearest', inline:'nearest'}});
  let matched = null, after = null;
  try {{
    matched = el.isConnected && el.ownerDocument === document && (() => {{
{requery}
      return current === el;
    }})();
    if (matched) after = intersection();
  }} catch {{ matched = null; }}
  return {{ok:true, dispatched:true, matched, before, after}};
}})()"#);
    let deadline = CdpDeadline::new(Duration::from_millis(timeout_ms).min(CDP_TIMEOUT));
    out.insert("cdpCallTimeoutMs".into(), json!(deadline.budget.as_millis()));
    dispatch.call("Runtime.evaluate", true, || {
        let mut written = false;
        let response = ws_cdp_call_inner(ws_url, "Runtime.evaluate",
            json!({"expression":expression, "returnByValue":true, "silent":true}), deadline, &mut written);
        out.insert("cdpRequestWriteAttempted".into(), json!(written));
        let elapsed = deadline.started.elapsed();
        out.insert("cdpCallElapsedMs".into(), json!(elapsed.as_millis()));
        out.insert("cdpCallDeadlineExceeded".into(), json!(elapsed >= deadline.budget));
        let response = response.map_err(|_| dom_scroll_error("provider_unavailable", "dom_scroll_transport_failed", &out))?;
        if response.get("exceptionDetails").is_some() {
            return Err(dom_scroll_error("provider_action_failed", "dom_scroll_script_exception", &out));
        }
        let sample = response.get("result").filter(|result| result.get("type").and_then(Value::as_str) == Some("object")
            && result.get("subtype").is_none()).and_then(|result| result.get("value")).and_then(Value::as_object)
            .ok_or_else(|| dom_scroll_error("provider_unavailable", "dom_scroll_response_invalid", &out))?;
        if sample.get("ok") == Some(&json!(false)) && sample.get("dispatched") == Some(&json!(false))
            && let Some(reason @ ("stale_target" | "unsupported_target")) = sample.get("reason").and_then(Value::as_str)
        {
            let mut err = dom_scroll_error(reason, "dom_scroll_rejected_before_dispatch", &out);
            err.payload.insert("dispatched".into(), json!(false));
            return Err(err);
        }
        if sample.get("ok") != Some(&json!(true)) || sample.get("dispatched") != Some(&json!(true)) {
            return Err(dom_scroll_error("provider_unavailable", "dom_scroll_response_invalid", &out));
        }
        // An acknowledged call survives missing/invalid readback. Never copy
        // arbitrary page fields or exception text into evidence.
        let flag = |key: &str| sample.get(key).and_then(Value::as_bool);
        let matched = flag("matched");
        let before = flag("before");
        let after = flag("after").filter(|_| matched == Some(true));
        out.insert("scrollIntoViewAcknowledged".into(), json!(true));
        out.insert("domTargetMatchedAfter".into(), json!(matched));
        out.insert("viewportIntersectionBefore".into(), json!(before));
        out.insert("viewportIntersectionAfter".into(), json!(after));
        out.insert("viewportIntersectionChangeObserved".into(), json!(before.zip(after).map(|(a,b)| a != b)));
        Ok(())
    })?;
    out.insert("provider".into(), json!("dom"));
    out.insert("action".into(), json!("scrollIntoView"));
    Ok(out)
}

/// Ensure a native checkbox's binary state without a read/click race between
/// separate requests. No pointer, keyboard, focus or scroll fallback is used.
pub fn dom_set_toggle_state(target: &JsonObject, on: bool, timeout_ms: u64) -> Result<JsonObject, ProviderError> {
    observe_action(target, "dom-script", "dom_toggle_readback", |dispatch| {
        dom_set_toggle_dispatch(target, on, timeout_ms, dispatch)
    }).map_err(dom_action_error)
}

fn dom_toggle_error(code: &str, reason: &str, out: &JsonObject) -> ProviderError {
    let mut payload = out.clone();
    payload.insert("degradedReason".into(), json!(reason));
    ProviderError::new(code, "DOM checkbox state could not be confirmed.", payload)
}

fn dom_toggle_page(ws: &str, deadline: CdpDeadline, out: &mut JsonObject) -> Result<String, ProviderError> {
    let mut written = false;
    let response = ws_cdp_call_inner(ws, "Target.getTargetInfo", json!({}), deadline, &mut written);
    out.insert("cdpCallElapsedMs".into(), json!(deadline.started.elapsed().as_millis()));
    out.insert("cdpCallDeadlineExceeded".into(), json!(deadline.remaining().is_err()));
    let response = response.map_err(|_| dom_toggle_error("provider_unavailable", "dom_toggle_page_unavailable", out))?;
    let info = &response["targetInfo"];
    if info["type"] == "page" && let Some(id) = info["targetId"].as_str().filter(|id| !id.trim().is_empty()) {
        return Ok(id.to_owned());
    }
    Err(dom_toggle_error("provider_unavailable", "dom_toggle_page_invalid", out))
}

fn dom_set_toggle_dispatch(
    target: &JsonObject, on: bool, timeout_ms: u64, dispatch: &mut DispatchProgress,
) -> Result<JsonObject, ProviderError> {
    let expected = if on { "on" } else { "off" };
    let mut out = json!({"provider":"dom", "action":"setToggleState",
        "expectedToggleState":expected, "toggleStateBefore":null, "toggleStateAfter":null,
        "toggleChangeObserved":null, "toggleSetAcknowledged":false,
        "toggleStateVerified":false, "toggleAlreadySatisfied":false,
        "domTargetMatchedAfter":null, "timeoutMs":timeout_ms}).as_object().cloned().unwrap_or_default();
    if !(50..=5000).contains(&timeout_ms) {
        return Err(dom_toggle_error("validation_failed", "dom_toggle_timeout_invalid", &out));
    }
    let Some(ws) = target.get("wsUrl").and_then(Value::as_str).filter(|ws| ws.starts_with("ws://")) else {
        return Err(dom_toggle_error("validation_failed", "dom_toggle_target_invalid", &out));
    };
    if parse_loopback_host_port(ws).is_err() || ["selector","text","role"].iter().any(|key|
        target.get(*key).is_some_and(|value| !value.is_string())) {
        return Err(dom_toggle_error("validation_failed", "dom_toggle_target_invalid", &out));
    }
    let query = |key: &str| target.get(key).and_then(Value::as_str).unwrap_or("");
    let (selector, text, role) = (query("selector"), query("text"), query("role"));
    if [selector, text, role].iter().all(|value| value.trim().is_empty()) {
        return Err(dom_toggle_error("validation_failed", "dom_toggle_locator_invalid", &out));
    }
    let deadline = CdpDeadline::new(Duration::from_millis(timeout_ms).min(CDP_TIMEOUT));
    out.insert("cdpCallTimeoutMs".into(), json!(deadline.budget.as_millis()));
    let page = dom_toggle_page(ws, deadline, &mut out)?;
    // Unfiltered direct WebSocket resolution uses a placeholder, not a CDP ID.
    if target.get("pageId").and_then(Value::as_str).filter(|id| !matches!(*id, "page" | "direct"))
        .is_some_and(|id| id != page) {
        return Err(dom_toggle_error("stale_target", "dom_toggle_page_changed", &out));
    }
    let preamble = dom_match_js_preamble(selector, text, role, "el");
    let requery = dom_match_js_preamble(selector, text, role, "current");
    let expression = format!(r#"(() => {{
{preamble}
  const reject = reason => ({{ok:false, reason, dispatched:false}});
  if (!el || !el.isConnected || el.ownerDocument !== document) return reject('stale_target');
  if (!(el instanceof HTMLInputElement) || el.type !== 'checkbox' || el.indeterminate || el.matches(':disabled'))
    return reject('unsupported_target');
  const expected = {on};
  const before = el.checked;
  const clicked = before !== expected;
  if (clicked) {{
    try {{ el.click(); }} catch {{ return {{ok:false, reason:'provider_action_failed', dispatched:null}}; }}
  }}
  let matched = null, after = null;
  try {{
    matched = el.isConnected && el.ownerDocument === document && el instanceof HTMLInputElement
      && el.type === 'checkbox' && (() => {{
{requery}
        return current === el;
      }})();
    if (matched && !el.indeterminate) after = el.checked;
  }} catch {{ matched = null; }}
  return {{ok:true, dispatched:clicked, before, after, matched}};
}})()"#);
    let mut written = false;
    let response = ws_cdp_call_inner(ws, "Runtime.evaluate",
        json!({"expression":expression, "returnByValue":true, "silent":true}), deadline, &mut written);
    out.insert("cdpRequestWriteAttempted".into(), json!(written));
    out.insert("cdpCallElapsedMs".into(), json!(deadline.started.elapsed().as_millis()));
    out.insert("cdpCallDeadlineExceeded".into(), json!(deadline.remaining().is_err()));
    let response = match response {
        Ok(response) => response,
        Err(_) => return dispatch.call("Runtime.evaluate", true, ||
            Err(dom_toggle_error("provider_unavailable", "dom_toggle_transport_failed", &out))),
    };
    let sample = response.get("result").filter(|result| result.get("type").and_then(Value::as_str) == Some("object")
        && result.get("subtype").is_none()).and_then(|result| result.get("value")).and_then(Value::as_object);
    if response.get("exceptionDetails").is_none() && let Some(sample) = sample {
        if sample.get("ok") == Some(&json!(false)) && sample.get("dispatched") == Some(&json!(false))
            && let Some(reason @ ("stale_target" | "unsupported_target")) = sample.get("reason").and_then(Value::as_str) {
            return Err(dom_toggle_error(reason, "dom_toggle_rejected_before_dispatch", &out));
        }
        let before = sample.get("before").and_then(Value::as_bool);
        let clicked = sample.get("dispatched").and_then(Value::as_bool);
        if sample.get("ok") == Some(&json!(true)) && before.is_some() && clicked == before.map(|value| value != on) {
            if clicked == Some(true) {
                dispatch.call("HTMLElement.click", true, || Ok(()))?;
                out.insert("toggleSetAcknowledged".into(), json!(true));
            } else {
                out.insert("noOp".into(), json!(true));
                out.insert("noOpReason".into(), json!("toggle_already_satisfied_at_precheck"));
            }
            // Confirm the same page before publishing any sampled control state.
            if dom_toggle_page(ws, deadline, &mut out)? != page {
                return Err(dom_toggle_error("stale_target", "dom_toggle_page_changed", &out));
            }
            let matched = sample.get("matched").and_then(Value::as_bool);
            out.insert("domTargetMatchedAfter".into(), json!(matched));
            if matched != Some(true) {
                return Err(dom_toggle_error(if matched == Some(false) { "stale_target" } else { "provider_unavailable" },
                    "dom_toggle_node_identity_unconfirmed", &out));
            }
            let after = sample.get("after").and_then(Value::as_bool).filter(|_| matched == Some(true));
            let name = |value: bool| if value { "on" } else { "off" };
            out.insert("domTargetMatchedAfter".into(), json!(matched));
            out.insert("toggleStateBefore".into(), json!(before.map(name)));
            out.insert("toggleStateAfter".into(), json!(after.map(name)));
            out.insert("toggleChangeObserved".into(), json!(before.zip(after).map(|(a,b)| a != b)));
            out.insert("toggleStateVerified".into(), json!(clicked == Some(true) && after == Some(on)));
            out.insert("toggleAlreadySatisfied".into(), json!(clicked == Some(false) && after == Some(on)));
            return Ok(out);
        }
    }
    dispatch.call("Runtime.evaluate", true, ||
        Err(dom_toggle_error("provider_unavailable", "dom_toggle_response_invalid", &out)))
}

/// Ensure the requested state of a native details element without clicking its
/// summary. The browser may also close other members of a named details group.
pub fn dom_set_expansion(target: &JsonObject, expanded: bool, timeout_ms: u64) -> Result<JsonObject, ProviderError> {
    observe_action(target, "dom-script", "dom_expansion_readback", |dispatch| {
        dom_set_expansion_dispatch(target, expanded, timeout_ms, dispatch)
    }).map_err(dom_action_error)
}

fn dom_expansion_error(code: &str, reason: &str, out: &JsonObject) -> ProviderError {
    let mut payload = out.clone();
    payload.insert("degradedReason".into(), json!(reason));
    ProviderError::new(code, "DOM details expansion state could not be confirmed.", payload)
}

fn dom_expansion_page(ws: &str, deadline: CdpDeadline, out: &mut JsonObject) -> Result<String, ProviderError> {
    let mut written = false;
    let response = ws_cdp_call_inner(ws, "Target.getTargetInfo", json!({}), deadline, &mut written);
    out.insert("cdpCallElapsedMs".into(), json!(deadline.started.elapsed().as_millis()));
    out.insert("cdpCallDeadlineExceeded".into(), json!(deadline.remaining().is_err()));
    let response = response.map_err(|_| dom_expansion_error("provider_unavailable", "dom_expansion_page_unavailable", out))?;
    let info = &response["targetInfo"];
    if info["type"] == "page" && let Some(id) = info["targetId"].as_str().filter(|id| !id.trim().is_empty()) {
        return Ok(id.to_owned());
    }
    Err(dom_expansion_error("provider_unavailable", "dom_expansion_page_invalid", out))
}

fn dom_set_expansion_dispatch(
    target: &JsonObject, expanded: bool, timeout_ms: u64, dispatch: &mut DispatchProgress,
) -> Result<JsonObject, ProviderError> {
    let expected = if expanded { "expanded" } else { "collapsed" };
    let mut out = json!({"provider":"dom", "action":if expanded {"expand"} else {"collapse"},
        "expectedExpansionState":expected, "expansionStateBefore":null, "expansionStateAfter":null,
        "expansionChangeObserved":null, "expansionSetAcknowledged":false,
        "expansionVerified":false, "expansionAlreadySatisfied":false,
        "domTargetMatchedAfter":null, "timeoutMs":timeout_ms}).as_object().cloned().unwrap_or_default();
    if !(50..=5000).contains(&timeout_ms) {
        return Err(dom_expansion_error("validation_failed", "dom_expansion_timeout_invalid", &out));
    }
    let Some(ws) = target.get("wsUrl").and_then(Value::as_str).filter(|ws| ws.starts_with("ws://")) else {
        return Err(dom_expansion_error("validation_failed", "dom_expansion_target_invalid", &out));
    };
    if parse_loopback_host_port(ws).is_err() || ["selector","text","role"].iter().any(|key|
        target.get(*key).is_some_and(|value| !value.is_string())) {
        return Err(dom_expansion_error("validation_failed", "dom_expansion_target_invalid", &out));
    }
    let query = |key: &str| target.get(key).and_then(Value::as_str).unwrap_or("");
    let (selector, text, role) = (query("selector"), query("text"), query("role"));
    if [selector, text, role].iter().all(|value| value.trim().is_empty()) {
        return Err(dom_expansion_error("validation_failed", "dom_expansion_locator_invalid", &out));
    }
    let deadline = CdpDeadline::new(Duration::from_millis(timeout_ms).min(CDP_TIMEOUT));
    out.insert("cdpCallTimeoutMs".into(), json!(deadline.budget.as_millis()));
    let page = dom_expansion_page(ws, deadline, &mut out)?;
    if target.get("pageId").and_then(Value::as_str).filter(|id| !matches!(*id, "page" | "direct"))
        .is_some_and(|id| id != page) {
        return Err(dom_expansion_error("stale_target", "dom_expansion_page_changed", &out));
    }
    let preamble = dom_match_js_preamble(selector, text, role, "el");
    let requery = dom_match_js_preamble(selector, text, role, "current");
    let expression = format!(r#"(() => {{
{preamble}
  const reject = reason => ({{ok:false, reason, dispatched:false}});
  if (!el || !el.isConnected || el.ownerDocument !== document) return reject('stale_target');
  if (!(el instanceof HTMLDetailsElement)) return reject('unsupported_target');
  const expected = {expanded};
  const before = el.open;
  if (typeof before !== 'boolean') return reject('unsupported_target');
  const changed = before !== expected;
  if (changed) {{
    try {{ el.open = expected; }} catch {{ return {{ok:false, reason:'provider_action_failed', dispatched:null}}; }}
  }}
  let matched = null, after = null;
  try {{
    matched = el.isConnected && el.ownerDocument === document && el instanceof HTMLDetailsElement && (() => {{
{requery}
      return current === el;
    }})();
    const state = matched ? el.open : null;
    if (typeof state === 'boolean') after = state;
  }} catch {{ matched = null; }}
  return {{ok:true, dispatched:changed, before, after, matched}};
}})()"#);
    let mut written = false;
    let response = ws_cdp_call_inner(ws, "Runtime.evaluate",
        json!({"expression":expression, "returnByValue":true, "silent":true}), deadline, &mut written);
    out.insert("cdpRequestWriteAttempted".into(), json!(written));
    out.insert("cdpCallElapsedMs".into(), json!(deadline.started.elapsed().as_millis()));
    out.insert("cdpCallDeadlineExceeded".into(), json!(deadline.remaining().is_err()));
    let response = match response {
        Ok(response) => response,
        Err(_) => return dispatch.call("Runtime.evaluate", true, ||
            Err(dom_expansion_error("provider_unavailable", "dom_expansion_transport_failed", &out))),
    };
    let sample = response.get("result").filter(|result| result.get("type").and_then(Value::as_str) == Some("object")
        && result.get("subtype").is_none()).and_then(|result| result.get("value")).and_then(Value::as_object);
    if response.get("exceptionDetails").is_none() && let Some(sample) = sample {
        if sample.get("ok") == Some(&json!(false)) && sample.get("dispatched") == Some(&json!(false))
            && let Some(reason @ ("stale_target" | "unsupported_target")) = sample.get("reason").and_then(Value::as_str) {
            return Err(dom_expansion_error(reason, "dom_expansion_rejected_before_dispatch", &out));
        }
        let before = sample.get("before").and_then(Value::as_bool);
        let changed = sample.get("dispatched").and_then(Value::as_bool);
        if sample.get("ok") == Some(&json!(true)) && before.is_some() && changed == before.map(|value| value != expanded) {
            if changed == Some(true) {
                dispatch.call("HTMLDetailsElement.open", true, || Ok(()))?;
                out.insert("expansionSetAcknowledged".into(), json!(true));
            } else {
                out.insert("noOp".into(), json!(true));
                out.insert("noOpReason".into(), json!("expansion_already_satisfied_at_precheck"));
            }
            if dom_expansion_page(ws, deadline, &mut out)? != page {
                return Err(dom_expansion_error("stale_target", "dom_expansion_page_changed", &out));
            }
            let matched = sample.get("matched").and_then(Value::as_bool);
            out.insert("domTargetMatchedAfter".into(), json!(matched));
            if matched != Some(true) {
                return Err(dom_expansion_error(if matched == Some(false) { "stale_target" } else { "provider_unavailable" },
                    "dom_expansion_node_identity_unconfirmed", &out));
            }
            let Some(after) = sample.get("after").and_then(Value::as_bool) else {
                return Err(dom_expansion_error("provider_unavailable", "dom_expansion_readback_unavailable", &out));
            };
            let name = |value: bool| if value { "expanded" } else { "collapsed" };
            out.insert("expansionStateBefore".into(), json!(before.map(name)));
            out.insert("expansionStateAfter".into(), json!(name(after)));
            out.insert("expansionChangeObserved".into(), json!(before.map(|value| value != after)));
            out.insert("expansionVerified".into(), json!(changed == Some(true) && after == expanded));
            out.insert("expansionAlreadySatisfied".into(), json!(changed == Some(false) && after == expanded));
            return Ok(out);
        }
    }
    dispatch.call("Runtime.evaluate", true, ||
        Err(dom_expansion_error("provider_unavailable", "dom_expansion_response_invalid", &out)))
}

pub fn dom_action(
    target: &JsonObject,
    action: &str,
    value: Option<&str>,
    direction: Option<&str>,
    amount: usize,
) -> Result<JsonObject, ProviderError> {
    let method = match action {
        "setValue" => "dom_value_readback",
        "select" => "dom_selection_readback",
        _ => "dom_script_ack_only",
    };
    observe_action(target, "dom-script", method, |dispatch| {
        dom_action_dispatch(target, action, value, direction, amount, dispatch)
    }).map_err(dom_action_error)
}

fn dom_action_error(mut error: ProviderError) -> ProviderError {
    error.payload.insert("provider".into(), json!("dom"));
    error
}

fn dom_action_dispatch(
    target: &JsonObject,
    action: &str,
    value: Option<&str>,
    direction: Option<&str>,
    amount: usize,
    dispatch: &mut DispatchProgress,
) -> Result<JsonObject, ProviderError> {
    if !matches!(action, "click" | "scroll" | "setValue" | "select")
        || (action == "scroll" && !matches!(direction.unwrap_or("down"), "up" | "down" | "left" | "right"))
    {
        return Err(ProviderError::new(
            "validation_failed",
            "Unsupported DOM action or scroll direction.",
            JsonObject::new(),
        ));
    }
    if matches!(action, "setValue" | "select") && value.is_none() {
        return Err(dom_input_validation_err("$.value", format!("DOM {action} requires a value string.")));
    }
    let ws_url = target
        .get("wsUrl")
        .and_then(Value::as_str)
        .ok_or_else(|| ProviderError::unavailable("DOM target missing wsUrl"))?;
    let selector = target.get("selector").and_then(Value::as_str).unwrap_or("");
    let text = target.get("text").and_then(Value::as_str).unwrap_or("");
    let role = target.get("role").and_then(Value::as_str).unwrap_or("");
    if selector.is_empty() && text.is_empty() && role.is_empty() {
        return Err(ProviderError::new(
            "validation_failed",
            "DOM semantic action requires a target selector, text, or role.",
            json_err("validation_failed", "DOM semantic target query is missing."),
        ));
    }
    let preamble = dom_match_js_preamble(selector, text, role, "el");
    let expr = format!(
        r#"(() => {{
{preamble}
  if (!el) return {{ ok: false, reason: 'stale_target', dispatched: false }};
  const act = {act};
  // Query live form state here: a control can change after dom.find. :disabled
  // also accounts for disabled fieldsets and the first legend exception.
  const blocked = blockedBy => ({{ ok: false, reason: 'unsupported_target', dispatched: false, blockedBy }});
  if ((act === 'click' || act === 'setValue') && el.matches(':disabled')) return blocked('disabled');
  if (act === 'click') {{
    if (typeof el.click !== 'function') return {{ ok: false, reason: 'unsupported_target', dispatched: false }};
    el.click(); return {{ ok: true, dispatched: true }};
  }}
  if (act === 'scroll') {{
    if (typeof el.scrollBy !== 'function') return {{ ok: false, reason: 'unsupported_target', dispatched: false }};
    const amt = {amt} * 120;
    const dir = {dir};
    const dx = dir === 'left' ? -amt : dir === 'right' ? amt : 0;
    const dy = dir === 'up' ? -amt : dir === 'down' ? amt : 0;
    el.scrollBy(dx, dy);
    return {{ ok: true, dispatched: true }};
  }}
  const expected = {val};
  if (act === 'select') {{
    if (!(el instanceof HTMLSelectElement) || el.multiple || el.matches(':disabled'))
      return {{ ok: false, reason: 'unsupported_target', dispatched: false }};
    let item = null;
    for (const option of el.options) {{
      if (option.value !== expected) continue;
      if (item) return {{ ok: false, reason: 'ambiguous_target', dispatched: false }};
      item = option;
    }}
    if (!item) return {{ ok: false, reason: 'target_not_found', dispatched: false }};
    if (item.matches(':disabled')) return {{ ok: false, reason: 'unsupported_target', dispatched: false }};
    const before = item.selected;
    item.selected = true;
    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
    el.dispatchEvent(new Event('change', {{ bubbles: true }}));
    const sameItem = el.isConnected && el.ownerDocument === document && !el.multiple
      && el.options.item(item.index) === item && item.value === expected;
    return {{ ok: true, dispatched: true, selectedBefore: before, selectedAfter: sameItem ? item.selected : null }};
  }}
  if (act === 'setValue') {{
    const editableInput = el instanceof HTMLInputElement && ![
      'hidden', 'checkbox', 'radio', 'file', 'submit', 'image', 'reset', 'button'
    ].includes(el.type);
    if (!editableInput && !(el instanceof HTMLTextAreaElement)) return blocked('unsupported_control');
    if (el.readOnly) return blocked('read_only');
    if (editableInput) {{
      // Native setters can silently clear, clamp or normalize the supplied string.
      // Check a detached input first; never write and roll back the live control.
      const probe = document.createElement('input');
      probe.type = el.type;
      if (el.type === 'email') probe.multiple = el.multiple;
      // The range step base can come from the value attribute when min is absent.
      const attrs = el.type === 'range' ? ['min', 'max', 'step', 'value']
                  : el.type === 'color' ? ['alpha', 'colorspace'] : [];
      for (const name of attrs) {{
        const attr = el.getAttribute(name);
        if (attr !== null) probe.setAttribute(name, attr);
      }}
      probe.value = expected;
      if (probe.value !== expected)
        return {{ ok: false, reason: 'validation_failed', dispatched: false, blockedBy: 'value_would_change' }};
    }}
    const sample = () => {{
      try {{
        if (!el.isConnected || el.ownerDocument !== document) return null;
        if (!(el instanceof HTMLTextAreaElement || (el instanceof HTMLInputElement && el.type === 'text'))) return null;
        if (!['', 'on', 'off'].includes(el.autocomplete)) return null;
        const current = el.value;
        return typeof current === 'string' ? current : null;
      }} catch {{ return null; }}
    }};
    const before = sample();
    el.value = expected;
    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
    el.dispatchEvent(new Event('change', {{ bubbles: true }}));
    const after = before === null ? null : sample();
    return {{ ok: true, dispatched: true, beforeObserved: before !== null,
      changed: after === null ? null : before !== after,
      matched: after === null ? null : after === expected }};
  }}
  return {{ ok: false, reason: 'validation_failed', dispatched: false }};
}})()"#,
        act = serde_json::to_string(action).unwrap_or_else(|_| "\"\"".to_string()),
        val = json!(value),
        dir = serde_json::to_string(direction.unwrap_or("down"))
            .unwrap_or_else(|_| "\"down\"".to_string()),
        amt = amount.clamp(1, 20),
    );
    let mut out = JsonObject::new();
    dispatch.call("Runtime.evaluate", true, || {
        let res = ws_cdp_call(
            ws_url,
            "Runtime.evaluate",
            json!({ "expression": expr, "returnByValue": true }),
        )?;
        if let Some(exception) = res.get("exceptionDetails") {
            let mut payload = JsonObject::new();
            payload.insert("providerScriptError".to_string(), exception.clone());
            return Err(ProviderError::new(
                "provider_action_failed",
                format!("DOM {action} raised a JavaScript exception."),
                payload,
            ));
        }
        let val = res.get("result").and_then(|r| r.get("value"));
        if val.and_then(|v| v.get("ok")) != Some(&json!(true)) {
            let reason = val
                .and_then(|v| v.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or("provider_response_invalid");
            let not_dispatched = val.and_then(|v| v.get("dispatched")) == Some(&json!(false));
            let block = val.and_then(|v| v.get("blockedBy")).and_then(Value::as_str);
            let hint = match (action, block) {
                ("click" | "setValue", Some("disabled")) => Some("The target control is disabled."),
                ("setValue", Some("read_only")) => Some("The target control is read-only."),
                ("setValue", Some("unsupported_control")) => {
                    Some("Use an editable input or textarea. For a single-select, use action.select.")
                }
                _ => None,
            };
            let mut payload = json_err(reason, &format!("DOM {action} failed"));
            if not_dispatched {
                payload.insert("dispatched".to_string(), json!(false));
            }
            let message = if not_dispatched && action == "setValue" && reason == "validation_failed"
                && block == Some("value_would_change")
            {
                payload.insert("inputPath".into(), json!("$.value"));
                payload.insert("domActionBlockedReason".into(), json!(block));
                "DOM setValue was not dispatched. The browser would clear or change the supplied value.".to_string()
            } else if not_dispatched && reason == "unsupported_target" && let Some(hint) = hint {
                payload.insert("domActionBlockedReason".into(), json!(block));
                format!("DOM {action} was not dispatched. {hint}")
            } else {
                format!("DOM {action} failed ({reason}).")
            };
            return Err(ProviderError::new(reason, message, payload));
        }
        if val.and_then(|v| v.get("dispatched")) != Some(&json!(true)) {
            return Err(ProviderError::unavailable("DOM response did not acknowledge action dispatch."));
        }
        let flag = |key: &str| val.and_then(|v| v.get(key)).and_then(Value::as_bool);
        if action == "select" {
            out.insert("selectionMatchMode".into(), json!("option-value"));
            attach_selection_readback(&mut out, flag("selectedBefore"), flag("selectedAfter"), true);
        } else if action == "setValue" {
            let before = flag("beforeObserved") == Some(true);
            let sample = flag("changed").zip(flag("matched")).filter(|_| before);
            out.insert("valueReadBefore".into(), json!(if before { "observed" } else { "unavailable" }));
            out.insert("valueReadAfter".into(), json!(if sample.is_some() { "observed" } else { "unavailable" }));
            out.insert("valueChangeObserved".into(), json!(sample.map(|(changed, _)| changed)));
            out.insert("expectedValueObserved".into(), json!(sample.map(|(_, matched)| matched)));
            out.insert("valueVerified".into(), json!(sample.is_some_and(|(_, matched)| matched)));
        }
        Ok(())
    })?;
    out.insert("ok".to_string(), json!(true));
    out.insert("provider".to_string(), json!("dom"));
    out.insert("action".to_string(), json!(action));
    Ok(out)
}

pub(crate) const SCREENSHOT_EVIDENCE_FIELDS: [&str; 27] = [
    "captureRoute",
    "dispatched",
    "captureMethod",
    "captureAttempted",
    "cdpRequestWriteAttempted",
    "cdpCaptureAcknowledged",
    "pngDataReceived",
    "pngBase64Decoded",
    "capturePngByteCount",
    "pngValidationCompleted",
    "pngValidationScope",
    "pngDecodeStage",
    "pngDecodedBufferByteCount",
    "pngRgbaByteCount",
    "pngRgbaByteBudget",
    "pngDimensions",
    "pngDimensionsScope",
    "pngFrameDecoded",
    "pngStreamEndValidated",
    "pngRgbaNormalizationCompleted",
    "pngOverBudgetPlaneAllocationAttempted",
    "captureOutputDirectoryAttempted",
    "captureOutputDirectoryCompleted",
    "captureOutputWriteAttempted",
    "captureStage",
    "verified",
    "visualChangeObserved",
];

pub fn dom_screenshot(target: &JsonObject, output_path: &Path) -> Result<JsonObject, ProviderError> {
    dom_screenshot_with_png_budget(
        target,
        output_path,
        super::vision::MAX_PNG_DECODED_PLANE_BYTES,
    )
}

pub(crate) fn dom_screenshot_in_memory(
    target: &JsonObject,
) -> Result<(JsonObject, Vec<u8>), ProviderError> {
    dom_screenshot_capture(
        target, None, super::vision::MAX_PNG_DECODED_PLANE_BYTES,
        Some(super::capture_budget::MAX_PNG_BYTES),
    )
}

struct PendingDomScreenshot {
    path: PathBuf,
    remove_on_drop: bool,
}

impl PendingDomScreenshot {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            remove_on_drop: true,
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn discard(&mut self) -> Result<(), io::Error> {
        if !self.remove_on_drop {
            return Ok(());
        }
        match std::fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        self.remove_on_drop = false;
        Ok(())
    }

    fn keep(&mut self) {
        self.remove_on_drop = false;
    }
}

impl Drop for PendingDomScreenshot {
    fn drop(&mut self) {
        if self.remove_on_drop {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn create_dom_screenshot_temp(output_path: &Path) -> io::Result<(PathBuf, File)> {
    let parent = output_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let trace = crate::result::trace_id();
    for attempt in 0..16 {
        let path = parent.join(format!(".wcm-dom-capture-{trace}.{attempt}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a unique temporary DOM screenshot path",
    ))
}

fn replace_dom_screenshot_file(staged_path: &Path, output_path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        let source: Vec<u16> = staged_path
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        let target: Vec<u16> = output_path
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        unsafe {
            MoveFileExW(
                windows::core::PCWSTR(source.as_ptr()),
                windows::core::PCWSTR(target.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        }
        .map_err(io::Error::other)
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(staged_path, output_path)
    }
}

fn write_dom_screenshot_atomically(
    output_path: &Path,
    bytes: &[u8],
    progress: &mut JsonObject,
) -> Result<(), ProviderError> {
    let (temp_path, mut file) = create_dom_screenshot_temp(output_path).map_err(|error| {
        ProviderError::unavailable(format!("Failed creating temporary DOM screenshot: {error}"))
    })?;
    let mut pending = PendingDomScreenshot::new(temp_path);
    let write_result = file.write_all(bytes).and_then(|()| file.flush());
    drop(file);
    if let Err(error) = write_result {
        let mut failure =
            ProviderError::unavailable(format!("Failed writing temporary DOM screenshot: {error}"));
        if let Err(cleanup_error) = pending.discard() {
            failure.payload.insert(
                "captureTempCleanupError".into(),
                json!(cleanup_error.to_string()),
            );
        }
        return Err(failure);
    }

    progress.insert("captureStage".into(), json!("output_commit"));
    if let Err(error) = replace_dom_screenshot_file(pending.path(), output_path) {
        let mut failure =
            ProviderError::unavailable(format!("Failed replacing DOM screenshot: {error}"));
        if let Err(cleanup_error) = pending.discard() {
            failure.payload.insert(
                "captureTempCleanupError".into(),
                json!(cleanup_error.to_string()),
            );
        }
        return Err(failure);
    }
    pending.keep();
    progress.insert("captureOutputCompleted".into(), json!(true));
    Ok(())
}

fn dom_screenshot_with_png_budget(
    target: &JsonObject,
    output_path: &Path,
    byte_budget: usize,
) -> Result<JsonObject, ProviderError> {
    dom_screenshot_capture(target, Some(output_path), byte_budget, None)
        .map(|(metadata, _)| metadata)
}

fn dom_screenshot_capture(
    target: &JsonObject,
    output_path: Option<&Path>,
    byte_budget: usize,
    png_byte_budget: Option<usize>,
) -> Result<(JsonObject, Vec<u8>), ProviderError> {
    let mut out = json!({
        "provider": "dom",
        "route": "dom",
        "captureMethod": "cdp-page-capture",
        "captureRoute": "none",
        "dispatched": false,
        "captureAttempted": false,
        "cdpRequestWriteAttempted": false,
        "cdpCaptureAcknowledged": false,
        "pngDataReceived": false,
        "pngBase64Decoded": false,
        "capturePngByteCount": null,
        "pngValidationCompleted": false,
        "pngValidationScope": "first_frame_rgba8_and_stream_end",
        "pngRgbaByteBudget": byte_budget,
        "captureOutputDirectoryAttempted": false,
        "captureOutputDirectoryCompleted": false,
        "captureOutputWriteAttempted": false,
        "captureOutputCompleted": false,
        "captureStage": "target_validation",
        "captureReliable": false,
        "backgroundSafe": true,
        "intrusiveFallbackRequired": false,
        "fallbackRequired": false,
        "verified": false,
        "visualChangeObserved": null,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    if let Some(path) = output_path {
        out.insert("path".into(), json!(path.display().to_string()));
    } else {
        out.insert("fileSaved".into(), json!(false));
        out.insert("pngSource".into(), json!("memory"));
    }
    let result = (|| {
        let ws_url = target
            .get("wsUrl")
            .and_then(Value::as_str)
            .ok_or_else(|| ProviderError::unavailable("DOM target missing wsUrl"))?;
        out.insert("captureStage".to_string(), json!("cdp_capture"));
        out.insert("captureRoute".to_string(), json!("dom"));
        out.insert("captureAttempted".to_string(), json!(true));
        let res = ws_cdp_call(ws_url, "Page.captureScreenshot", json!({ "format": "png" }))
            .inspect_err(|error| {
                out.insert("cdpRequestWriteAttempted".to_string(),
                    error.payload.get("cdpRequestWriteAttempted").cloned().unwrap_or(Value::Null));
            })?;
        out.insert("cdpRequestWriteAttempted".to_string(), json!(true));
        out.insert("cdpCaptureAcknowledged".to_string(), json!(true));
        out.insert("captureStage".to_string(), json!("png_response"));
        let b64 = res
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| ProviderError::unavailable("CDP Page.captureScreenshot returned no data"))?;
        out.insert("pngDataReceived".to_string(), json!(true));
        if let Some(budget) = png_byte_budget {
            out.insert("pngByteBudget".into(), json!(budget));
            out.insert("pngEncodedByteCount".into(), json!(b64.len()));
            out.insert("captureStage".into(), json!("png_size_check"));
            let encoded_budget = base64::encoded_len(budget, true)
                .expect("PNG memory byte budget fits the encoded length");
            if b64.len() > encoded_budget {
                return Err(ProviderError::new("budget_exceeded",
                    format!("CDP screenshot PNG exceeds the {budget} byte memory output budget."),
                    json!({"degradedReason":"png_byte_budget_exceeded"}).as_object().unwrap().clone()));
            }
        }
        out.insert("captureStage".to_string(), json!("png_base64_decode"));
        let bytes = BASE64_STANDARD.decode(b64)
            .map_err(|error| ProviderError::unavailable(format!("Invalid base64 PNG from CDP: {error}")))?;
        out.insert("pngBase64Decoded".to_string(), json!(true));
        out.insert("capturePngByteCount".to_string(), json!(bytes.len()));
        if let Some(budget) = png_byte_budget
            && bytes.len() > budget
        {
            return Err(ProviderError::new("budget_exceeded",
                format!("CDP screenshot PNG exceeds the {budget} byte memory output budget."),
                json!({"degradedReason":"png_byte_budget_exceeded"}).as_object().unwrap().clone()));
        }
        out.insert("captureStage".to_string(), json!("png_validation"));
        // Reuse the bounded decoder and release its pixels before file output.
        let (width, height) = {
            let frame = super::vision::decode_png_bytes_with_budget(&bytes, byte_budget)
                .map_err(|error| {
                    if error.code == "budget_exceeded" {
                        error
                    } else {
                        ProviderError::unavailable(format!("Invalid CDP screenshot PNG: {error}"))
                    }
                })?;
            (frame.width, frame.height)
        };
        out.insert("pngValidationCompleted".to_string(), json!(true));
        out.insert("width".to_string(), json!(width));
        out.insert("height".to_string(), json!(height));
        if let Some(output_path) = output_path {
            out.insert("captureStage".to_string(), json!("output_directory"));
            if let Some(parent) = output_path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                out.insert("captureOutputDirectoryAttempted".to_string(), json!(true));
                std::fs::create_dir_all(parent)
                    .map_err(|error| ProviderError::unavailable(format!("Failed creating DOM screenshot directory: {error}")))?;
                out.insert("captureOutputDirectoryCompleted".to_string(), json!(true));
            }
            out.insert("captureStage".to_string(), json!("output_write"));
            out.insert("captureOutputWriteAttempted".to_string(), json!(true));
            write_dom_screenshot_atomically(output_path, &bytes, &mut out)?;
        } else {
            out.insert("captureOutputCompleted".into(), json!(true));
        }
        out.insert("bytes".to_string(), json!(bytes.len()));
        out.insert("pngSha256".into(), json!(format!("{:x}", Sha256::digest(&bytes))));
        Ok::<Vec<u8>, ProviderError>(bytes)
    })();
    match result {
        Ok(bytes) => {
            out.insert("ok".to_string(), json!(true));
            out.insert("captureStage".to_string(), json!("complete"));
            out.insert("captureReliable".to_string(), json!(true));
            Ok((out, bytes))
        }
        Err(mut error) => {
            let reason = match out.get("captureStage").and_then(Value::as_str) {
                Some("target_validation") => "dom_capture_target_invalid",
                Some("cdp_capture") => "dom_capture_response_failed",
                Some("png_response") => "dom_capture_png_missing",
                Some("png_size_check") => "dom_capture_png_too_large",
                Some("png_base64_decode") => "dom_capture_png_base64_failed",
                Some("png_validation") => "dom_capture_png_invalid",
                Some("output_directory") => "dom_capture_output_directory_failed",
                Some("output_write") => "dom_capture_output_write_failed",
                Some("output_commit") => "dom_capture_output_commit_failed",
                _ => "dom_capture_failed",
            };
            out.insert("ok".to_string(), json!(false));
            out.insert("captureError".to_string(), json!(error.message));
            error.payload.extend(out);
            error.payload.entry("degradedReason".to_string()).or_insert(json!(reason));
            Err(error)
        }
    }
}

/// Dispatch a native CDP `Input.*` background mouse/keyboard interaction to a DOM target.
/// Supports `click`, `doubleClick`, `rightClick`, `longPress`, `drag`, `hover`, `scroll`,
/// `typeText`, `pressKey`, and `hotkey`; endpoint observations report session changes.
pub fn dom_input_dispatch(
    target: &JsonObject,
    action: &str,
    args: &JsonObject,
) -> Result<JsonObject, ProviderError> {
    observe_action(target, "cdp-input", "cdp_ack_only", |dispatch| {
        let mut focus = if matches!(action, "typeText" | "pressKey" | "hotkey") {
            json!({
                "domFocusRequestAttempted": false,
                "domFocusResultReceived": false,
                "domFocusCallAttempted": false,
                "domTargetFocused": null,
                "domFocusChanged": null,
            }).as_object().cloned().unwrap_or_default()
        } else {
            JsonObject::new()
        };
        let mut input_evidence = if matches!(action,
            "click" | "rightClick" | "doubleClick" | "longPress" | "drag" | "pressKey" | "hotkey"
        ) {
            json!({
                "cleanupAttempted": false,
                "cleanupPrimitiveAttempts": 0,
                "cleanupPrimitiveAcknowledgements": 0,
                "cleanupDispatchAcknowledged": null,
                "pendingReleaseCount": 0,
                "inputStateVerified": false,
                "cleanupErrors": [],
            }).as_object().cloned().unwrap_or_default()
        } else {
            JsonObject::new()
        };
        let mut result = dom_input_dispatch_inner(target, action, args, dispatch, &mut focus, &mut input_evidence);
        let payload = match &mut result {
            Ok(payload) => payload,
            Err(error) => &mut error.payload,
        };
        payload.extend(focus);
        payload.extend(input_evidence);
        result
    }).map_err(dom_action_error)
}

fn focus_dom_keyboard_target(
    target: &JsonObject,
    ws_url: &str,
    dispatch: &mut DispatchProgress,
    focus: &mut JsonObject,
) -> Result<(), ProviderError> {
    let selector = target.get("selector").and_then(Value::as_str).unwrap_or("");
    let text = target.get("text").and_then(Value::as_str).unwrap_or("");
    let role = target.get("role").and_then(Value::as_str).unwrap_or("");
    if selector.is_empty() && text.is_empty() && role.is_empty() {
        return Err(ProviderError::new(
            "validation_failed",
            "DOM keyboard input requires a target selector, text, or role.",
            json_err("validation_failed", "DOM keyboard target query is missing."),
        ));
    }
    let preamble = dom_match_js_preamble(selector, text, role, "el");
    let expression = format!(
        r#"(() => {{
{preamble}
  if (!el) return {{ ok: false, reason: 'stale_target', focusAttempted: false, focused: false, focusChanged: false, dispatched: false }};
  if (typeof el.focus !== 'function') return {{ ok: false, reason: 'unsupported_target', focusAttempted: false, focused: false, focusChanged: false, dispatched: false }};
  const before = document.activeElement;
  el.focus({{ preventScroll: true }});
  const focused = document.activeElement === el;
  return {{ ok: focused, reason: focused ? null : 'target_focus_failed', focusAttempted: true, focused, focusChanged: before !== document.activeElement }};
}})()"#,
    );
    focus.insert("domFocusRequestAttempted".to_string(), json!(true));
    focus.insert("domFocusCallAttempted".to_string(), Value::Null);
    let result = dispatch.call("Runtime.evaluate", true, || {
        let response = ws_cdp_call(
            ws_url,
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true }),
        )?;
        focus.insert("domFocusResultReceived".to_string(), json!(true));
        if let Some(exception) = response.get("exceptionDetails") {
            let mut payload = JsonObject::new();
            payload.insert("providerScriptError".to_string(), exception.clone());
            return Err(ProviderError::new(
                "provider_action_failed",
                "DOM keyboard target focus raised a JavaScript exception.",
                payload,
            ));
        }
        let value = response.get("result").and_then(|result| result.get("value"));
        for (field, key) in [
            ("domFocusCallAttempted", "focusAttempted"),
            ("domTargetFocused", "focused"),
            ("domFocusChanged", "focusChanged"),
        ] {
            focus.insert(
                field.to_string(),
                value.and_then(|value| value.get(key)).filter(|value| value.is_boolean())
                    .cloned().unwrap_or(Value::Null),
            );
        }
        if value.and_then(|value| value.get("ok")) == Some(&json!(true))
            && focus.get("domFocusCallAttempted") == Some(&json!(true))
            && focus.get("domTargetFocused") == Some(&json!(true))
            && focus.get("domFocusChanged").is_some_and(Value::is_boolean)
        {
            return Ok(());
        }
        let reason = value
            .filter(|value| value.get("ok") == Some(&json!(false)))
            .and_then(|value| value.get("reason")).and_then(Value::as_str)
            .unwrap_or("provider_response_invalid");
        let mut payload = json_err(reason, "DOM keyboard target focus was not confirmed.");
        if focus.get("domFocusCallAttempted") == Some(&json!(false))
            && value.and_then(|value| value.get("dispatched")) == Some(&json!(false))
        {
            payload.insert("dispatched".to_string(), json!(false));
        }
        Err(ProviderError::new(
            reason,
            format!("DOM keyboard target focus failed ({reason})."),
            payload,
        ))
    });
    if result.as_ref().is_err_and(|error| {
        error.payload.get("cdpRequestWriteAttempted") == Some(&json!(false))
    }) {
        focus.insert("domFocusCallAttempted".to_string(), json!(false));
    }
    result
}

fn dom_input_dispatch_inner(
    target: &JsonObject,
    action: &str,
    args: &JsonObject,
    dispatch: &mut DispatchProgress,
    focus: &mut JsonObject,
    input_evidence: &mut JsonObject,
) -> Result<JsonObject, ProviderError> {
    let plan = DomInputPlan::parse(action, args)?;
    match &plan {
        DomInputPlan::Mouse { button, .. } => {
            input_evidence.insert("button".to_string(), json!(button));
        }
        DomInputPlan::Scroll { dx, dy, .. } => {
            input_evidence.insert("deltaX".to_string(), json!(dx));
            input_evidence.insert("deltaY".to_string(), json!(dy));
        }
        _ => {}
    }
    let ws_url = target
        .get("wsUrl")
        .and_then(Value::as_str)
        .filter(|url| !url.trim().is_empty())
        .ok_or_else(|| ProviderError::unavailable("DOM target missing wsUrl"))?;
    let mut send = |method: &'static str, params: Value| {
        dispatch.call(method, true, || ws_cdp_call(ws_url, method, params))
    };

    let mut out = JsonObject::new();
    match plan {
        DomInputPlan::Mouse {
            point,
            button,
            op,
        } => {
            dispatch_cdp_mouse_action(ws_url, target, point, button, op, dispatch, input_evidence)?;
        }
        DomInputPlan::Hover { point } => {
            let (cx, cy) = checked_dom_point(ws_url, target, point, "before_input", input_evidence)?;
            send(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseMoved", "x": cx, "y": cy }),
            )?;
        }
        DomInputPlan::Scroll {
            point,
            dx,
            dy,
        } => {
            if dx == 0 && dy == 0 {
                out.insert("noOp".to_string(), json!(true));
                out.insert("noOpReason".to_string(), json!("zero_scroll_delta"));
            } else {
                let (cx, cy) = checked_dom_point(ws_url, target, point, "before_input", input_evidence)?;
                let cdp_dy = (-i64::from(dy)) as f64;
                send(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseWheel",
                        "x": cx,
                        "y": cy,
                        "deltaX": f64::from(dx),
                        "deltaY": cdp_dy
                    }),
                )?;
            }
        }
        DomInputPlan::TypeText { text } => {
            focus_dom_keyboard_target(target, ws_url, dispatch, focus)?;
            dispatch.call("Input.insertText", true, || {
                ws_cdp_call(ws_url, "Input.insertText", json!({ "text": text }))
            })?;
        }
        DomInputPlan::PressKey { key, hold_ms } => {
            focus_dom_keyboard_target(target, ws_url, dispatch, focus)?;
            dispatch_cdp_keyboard_keys(ws_url, std::slice::from_ref(&key), hold_ms, dispatch, input_evidence)?;
        }
        DomInputPlan::Hotkey { keys } => {
            focus_dom_keyboard_target(target, ws_url, dispatch, focus)?;
            dispatch_cdp_keyboard_keys(ws_url, &keys, 0, dispatch, input_evidence)?;
        }
    }

    out.insert("ok".to_string(), json!(true));
    out.insert("provider".to_string(), json!("dom"));
    out.insert("route".to_string(), json!("cdp-input"));
    out.insert("action".to_string(), json!(action));
    out.insert("intrusiveFallbackRequired".to_string(), json!(false));
    Ok(out)
}

#[derive(Clone, Copy)]
enum DomMouseOperation {
    Click { double: bool },
    LongPress { duration_ms: u64 },
    Drag {
        to: (f64, f64),
        steps: u64,
        duration_ms: u64,
    },
}

enum DomInputPlan {
    Mouse {
        point: Option<(f64, f64)>,
        button: &'static str,
        op: DomMouseOperation,
    },
    Hover {
        point: Option<(f64, f64)>,
    },
    Scroll {
        point: Option<(f64, f64)>,
        dx: i32,
        dy: i32,
    },
    TypeText {
        text: String,
    },
    PressKey {
        key: CdpKeySpec,
        hold_ms: u64,
    },
    Hotkey {
        keys: Vec<CdpKeySpec>,
    },
}

impl DomInputPlan {
    fn parse(action: &str, args: &JsonObject) -> Result<Self, ProviderError> {
        let button = parse_dom_button(action, args)?;
        match action {
            "click" | "rightClick" | "doubleClick" => Ok(Self::Mouse {
                point: explicit_dom_point(args)?,
                button,
                op: DomMouseOperation::Click {
                    double: action == "doubleClick",
                },
            }),
            "longPress" => Ok(Self::Mouse {
                point: explicit_dom_point(args)?,
                button,
                op: DomMouseOperation::LongPress {
                    duration_ms: dom_integer_arg(args, "durationMs", 500, 0..=10_000)? as u64,
                },
            }),
            "drag" => {
                let point = explicit_dom_point(args)?;
                let to_x = dom_required_i32_coord(
                    args,
                    "toX",
                    "DOM drag requires integer toX and toY within i32 bounds.",
                )?;
                let to_y = dom_required_i32_coord(
                    args,
                    "toY",
                    "DOM drag requires integer toX and toY within i32 bounds.",
                )?;
                let steps = dom_integer_arg(args, "steps", 10, 1..=200)? as u64;
                let duration_ms = dom_integer_arg(args, "durationMs", 150, 0..=10_000)? as u64;
                Ok(Self::Mouse {
                    point,
                    button,
                    op: DomMouseOperation::Drag {
                        to: (f64::from(to_x), f64::from(to_y)),
                        steps,
                        duration_ms,
                    },
                })
            }
            "hover" => Ok(Self::Hover {
                point: explicit_dom_point(args)?,
            }),
            "scroll" => Ok(Self::Scroll {
                point: explicit_dom_point(args)?,
                dx: dom_integer_arg(
                    args,
                    "deltaX",
                    0,
                    i64::from(i32::MIN)..=i64::from(i32::MAX),
                )? as i32,
                dy: dom_integer_arg(
                    args,
                    "deltaY",
                    super::default_scroll_delta_y(args),
                    i64::from(i32::MIN)..=i64::from(i32::MAX),
                )? as i32,
            }),
            "typeText" => {
                let Some(text) = args.get("text").and_then(Value::as_str).filter(|s| !s.is_empty())
                else {
                    return Err(dom_input_validation_err(
                        "$.text",
                        "typeText requires non-empty text.",
                    ));
                };
                Ok(Self::TypeText {
                    text: text.to_string(),
                })
            }
            "pressKey" => {
                let Some(raw_key) = args
                    .get("key")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return Err(dom_input_validation_err(
                        "$.key",
                        "pressKey requires non-empty key.",
                    ));
                };
                let key = cdp_key_spec(raw_key).map_err(|mut err| {
                    err.payload
                        .entry("inputPath".to_string())
                        .or_insert(json!("$.key"));
                    err
                })?;
                let hold_ms = dom_integer_arg(args, "durationMs", 0, 0..=10_000)? as u64;
                Ok(Self::PressKey { key, hold_ms })
            }
            "hotkey" => {
                let hotkey_path = if args.contains_key("keys") {
                    "$.keys"
                } else {
                    "$.combo"
                };
                let keys = extract_hotkey_list(args).map_err(|mut err| {
                    err.payload
                        .entry("inputPath".to_string())
                        .or_insert(json!(hotkey_path));
                    err
                })?;
                if keys.is_empty() {
                    return Err(dom_input_validation_err(
                        hotkey_path,
                        "hotkey requires keys array or combo string.",
                    ));
                }
                let keys = keys
                    .iter()
                    .map(|key| {
                        cdp_key_spec(key).map_err(|mut err| {
                            err.payload
                                .entry("inputPath".to_string())
                                .or_insert(json!(hotkey_path));
                            err
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Self::Hotkey { keys })
            }
            other => Err(dom_input_validation_err(
                "$.action",
                format!("Unsupported DOM input action: {other}"),
            )),
        }
    }
}

fn dom_input_validation_err(input_path: &str, message: impl Into<String>) -> ProviderError {
    let message = message.into();
    let mut payload = json_err("validation_failed", &message);
    payload.insert("inputPath".to_string(), json!(input_path));
    ProviderError::new("validation_failed", message, payload)
}

fn dom_integer_value(value: &Value, range: std::ops::RangeInclusive<i64>) -> Option<i64> {
    let number = value.as_f64()?;
    (number.is_finite()
        && number.fract() == 0.0
        && (*range.start() as f64..=*range.end() as f64).contains(&number))
    .then_some(number as i64)
}

fn dom_integer_arg(
    args: &JsonObject,
    name: &str,
    default: i64,
    range: std::ops::RangeInclusive<i64>,
) -> Result<i64, ProviderError> {
    let Some(value) = args.get(name) else {
        return Ok(default);
    };
    let path = format!("$.{name}");
    dom_integer_value(value, range.clone()).ok_or_else(|| {
        dom_input_validation_err(
            &path,
            format!(
                "DOM input {name} must be an integer between {} and {}.",
                range.start(),
                range.end()
            ),
        )
    })
}

fn dom_required_i32_coord(
    args: &JsonObject,
    name: &str,
    message: &str,
) -> Result<i32, ProviderError> {
    let path = format!("$.{name}");
    args.get(name)
        .and_then(|value| dom_integer_value(value, i64::from(i32::MIN)..=i64::from(i32::MAX)))
        .map(|value| value as i32)
        .ok_or_else(|| dom_input_validation_err(&path, message))
}

fn parse_dom_button(action: &str, args: &JsonObject) -> Result<&'static str, ProviderError> {
    match args.get("button") {
        None => Ok(if action == "rightClick" {
            "right"
        } else {
            "left"
        }),
        Some(Value::String(raw)) => match raw.trim().to_ascii_lowercase().as_str() {
            "left" => Ok("left"),
            "right" => Ok("right"),
            "middle" => Ok("middle"),
            _ => Err(dom_input_validation_err(
                "$.button",
                "DOM input button must be left, right, or middle.",
            )),
        },
        Some(_) => Err(dom_input_validation_err(
            "$.button",
            "DOM input button must be left, right, or middle.",
        )),
    }
}

struct CdpMouseRelease {
    x: f64,
    y: f64,
    click_count: u32,
}

/// Cleanup releases this action's button only, without repairing the original error.
fn dispatch_cdp_mouse_action(
    ws_url: &str,
    target: &JsonObject,
    point: Option<(f64, f64)>,
    button: &str,
    op: DomMouseOperation,
    dispatch: &mut DispatchProgress,
    cleanup: &mut JsonObject,
) -> Result<(), ProviderError> {
    let (cx, cy) = checked_dom_point(ws_url, target, point, "before_input", cleanup)?;
    let button_mask = match button {
        "right" => 2,
        "middle" => 4,
        _ => 1,
    };
    let mut pending: Option<CdpMouseRelease> = None;
    let result = {
        let mut send = |kind: &str, x: f64, y: f64, click_count: u32| {
            let mut params = JsonObject::new();
            params.insert("type".to_string(), json!(kind));
            params.insert("x".to_string(), json!(x));
            params.insert("y".to_string(), json!(y));
            params.insert("buttons".to_string(), json!(
                if kind == "mousePressed" || kind == "mouseMoved" && pending.is_some() {
                    button_mask
                } else {
                    0
                }
            ));
            if kind != "mouseMoved" || pending.is_some() {
                params.insert("button".to_string(), json!(button));
            }
            if kind != "mouseMoved" {
                params.insert("clickCount".to_string(), json!(click_count));
            }
            let result = dispatch.call("Input.dispatchMouseEvent", true, || {
                ws_cdp_call(ws_url, "Input.dispatchMouseEvent", Value::Object(params))
            });
            // An explicit pre-write failure changes neither the pending button nor its point.
            if result.as_ref().err().and_then(|error| error.payload.get("cdpRequestWriteAttempted"))
                != Some(&Value::Bool(false))
            {
                if kind == "mousePressed" {
                    pending = Some(CdpMouseRelease { x, y, click_count });
                } else if let Some(release) = &mut pending {
                    release.x = x;
                    release.y = y;
                }
            }
            if kind == "mouseReleased" && result.is_ok() {
                pending = None;
            }
            result
        };
        (|| {
            send("mouseMoved", cx, cy, 0)?;
            let click_count = match op {
                DomMouseOperation::Click { double: true } => 2,
                _ => 1,
            };
            for count in 1..=click_count {
                // Hover or the first click can replace the element under the pointer.
                let phase = if count == 1 { "before_press" } else { "before_second_press" };
                checked_dom_point(ws_url, target, point, phase, cleanup)?;
                send("mousePressed", cx, cy, count)?;
                let (to_x, to_y) = match op {
                    DomMouseOperation::Drag {
                        to: (to_x, to_y),
                        steps,
                        duration_ms,
                    } => {
                        let step_delay = duration_ms / steps;
                        for step in 1..=steps {
                            let t = step as f64 / steps as f64;
                            if step_delay > 0 {
                                std::thread::sleep(Duration::from_millis(step_delay));
                            }
                            send("mouseMoved", cx + (to_x - cx) * t, cy + (to_y - cy) * t, 0)?;
                        }
                        (to_x, to_y)
                    }
                    DomMouseOperation::LongPress { duration_ms } => {
                        if duration_ms > 0 {
                            std::thread::sleep(Duration::from_millis(duration_ms));
                        }
                        (cx, cy)
                    }
                    DomMouseOperation::Click { .. } => (cx, cy),
                };
                send("mouseReleased", to_x, to_y, count)?;
            }
            Ok(())
        })()
    };
    let mut pending_count = usize::from(pending.is_some());
    if result.is_err()
        && let Some(release) = pending
    {
        let released = ws_cdp_call(ws_url, "Input.dispatchMouseEvent", json!({
            "type": "mouseReleased", "x": release.x, "y": release.y, "button": button,
            "buttons": 0, "clickCount": release.click_count,
        }));
        let acknowledged = released.is_ok();
        cleanup.insert("cleanupAttempted".to_string(), json!(true));
        cleanup.insert("cleanupPrimitiveAttempts".to_string(), json!(1));
        cleanup.insert("cleanupPrimitiveAcknowledgements".to_string(), json!(usize::from(acknowledged)));
        cleanup.insert("cleanupDispatchAcknowledged".to_string(), json!(acknowledged));
        if let Err(error) = released {
            cleanup.insert("cleanupErrors".to_string(), json!([{
                "button": button, "x": release.x, "y": release.y, "clickCount": release.click_count,
                "message": error.message,
                "cdpRequestWriteAttempted": error.payload.get("cdpRequestWriteAttempted")
                    .cloned().unwrap_or(Value::Null),
                "cdpCallTimeoutMs": error.payload.get("cdpCallTimeoutMs"),
                "cdpCallElapsedMs": error.payload.get("cdpCallElapsedMs"),
                "cdpCallDeadlineExceeded": error.payload.get("cdpCallDeadlineExceeded"),
            }]));
        } else {
            pending_count = 0;
        }
    }
    cleanup.insert("pendingReleaseCount".to_string(), json!(pending_count));
    result
}

#[derive(Default)]
struct CdpModifierState {
    mask: u32,
    counts: [usize; 4],
}

impl CdpModifierState {
    fn press(&mut self, key: &CdpKeySpec) {
        if key.modifier_mask != 0 {
            self.counts[key.modifier_mask.trailing_zeros() as usize] += 1;
            self.mask |= key.modifier_mask;
        }
    }

    fn release(&mut self, key: &CdpKeySpec) {
        if key.modifier_mask != 0 {
            let count = &mut self.counts[key.modifier_mask.trailing_zeros() as usize];
            *count -= 1;
            if *count == 0 {
                self.mask &= !key.modifier_mask;
            }
        }
    }
}

/// Release only this sequence's acknowledged or possibly written key-down prefix.
/// Cleanup acknowledgements neither repair the original error nor verify held-key state.
fn dispatch_cdp_keyboard_keys(
    ws_url: &str,
    keys: &[CdpKeySpec],
    hold_ms: u64,
    dispatch: &mut DispatchProgress,
    cleanup: &mut JsonObject,
) -> Result<(), ProviderError> {
    let mut modifiers = CdpModifierState::default();
    let mut pending = Vec::with_capacity(keys.len());
    let result = (|| {
        for key in keys {
            modifiers.press(key);
            pending.push(key);
            if let Err(error) = dispatch.call("Input.dispatchKeyEvent", true, || {
                ws_cdp_call(ws_url, "Input.dispatchKeyEvent", key.down_event(modifiers.mask))
            }) {
                if error.payload.get("cdpRequestWriteAttempted") == Some(&json!(false)) {
                    pending.pop();
                    modifiers.release(key);
                }
                return Err(error);
            }
        }
        if hold_ms > 0 {
            std::thread::sleep(Duration::from_millis(hold_ms));
        }
        while let Some(key) = pending.last().copied() {
            modifiers.release(key);
            if let Err(error) = dispatch.call("Input.dispatchKeyEvent", true, || {
                ws_cdp_call(ws_url, "Input.dispatchKeyEvent", key.event("keyUp", modifiers.mask))
            }) {
                modifiers.press(key);
                return Err(error);
            }
            pending.pop();
        }
        Ok(())
    })();
    let mut pending_count = pending.len();
    if result.is_err() && !pending.is_empty() {
        let mut attempts = 0usize;
        let mut acknowledgements = 0usize;
        let mut errors = Vec::new();
        // A single reverse pass retains failed releases in the modifier state for
        // later cleanup events, including overlapping left/right modifiers.
        for key in pending.iter().rev() {
            modifiers.release(key);
            attempts += 1;
            match ws_cdp_call(ws_url, "Input.dispatchKeyEvent", key.event("keyUp", modifiers.mask)) {
                Ok(_) => {
                    acknowledgements += 1;
                    pending_count -= 1;
                }
                Err(error) => {
                    modifiers.press(key);
                    errors.push(json!({
                        "key": key.key, "code": key.code, "message": error.message,
                        "cdpRequestWriteAttempted": error.payload.get("cdpRequestWriteAttempted")
                            .cloned().unwrap_or(Value::Null),
                        "cdpCallTimeoutMs": error.payload.get("cdpCallTimeoutMs"),
                        "cdpCallElapsedMs": error.payload.get("cdpCallElapsedMs"),
                        "cdpCallDeadlineExceeded": error.payload.get("cdpCallDeadlineExceeded"),
                    }));
                }
            }
        }
        cleanup.insert("cleanupAttempted".to_string(), json!(true));
        cleanup.insert("cleanupPrimitiveAttempts".to_string(), json!(attempts));
        cleanup.insert("cleanupPrimitiveAcknowledgements".to_string(), json!(acknowledgements));
        cleanup.insert("cleanupDispatchAcknowledged".to_string(), json!(attempts == acknowledgements));
        cleanup.insert("cleanupErrors".to_string(), json!(errors));
    }
    cleanup.insert("pendingReleaseCount".to_string(), json!(pending_count));
    result
}

fn explicit_dom_point(args: &JsonObject) -> Result<Option<(f64, f64)>, ProviderError> {
    if args.contains_key("x") || args.contains_key("y") {
        let message =
            "DOM input pointer action requires integer x and y within i32 bounds when coordinates are provided.";
        let x = dom_required_i32_coord(args, "x", message)?;
        let y = dom_required_i32_coord(args, "y", message)?;
        return Ok(Some((f64::from(x), f64::from(y))));
    }
    Ok(None)
}

fn dom_bounds_center(target: &JsonObject) -> Option<(f64, f64)> {
    let bounds = target.get("bounds")?.as_object()?;
    let axis = |start: &str, size: &str| {
        let length = bounds.get(size)?.as_f64()?;
        let coord = bounds.get(start)?.as_f64()? + length / 2.0;
        (length > 0.0 && (0.0..=f64::from(i32::MAX)).contains(&coord)).then_some(coord)
    };
    Some((axis("left", "width")?, axis("top", "height")?))
}

// Read-only probes never count as attempted or acknowledged input primitives.
fn checked_dom_point(
    ws_url: &str,
    target: &JsonObject,
    explicit: Option<(f64, f64)>,
    phase: &str,
    evidence: &mut JsonObject,
) -> Result<(f64, f64), ProviderError> {
    if let Some(point) = explicit {
        return Ok(point);
    }
    let (x, y) = dom_bounds_center(target).ok_or_else(|| {
        let mut payload = JsonObject::new();
        payload.insert("degradedReason".into(), json!("dom_bounds_unavailable"));
        ProviderError::new("stale_target", "DOM target has no usable viewport center.", payload)
    })?;
    let field = |key: &str| target.get(key).and_then(Value::as_str).unwrap_or("");
    let (selector, text, role) = (field("selector"), field("text"), field("role"));
    if selector.is_empty() && text.is_empty() && role.is_empty() {
        return Err(ProviderError::new("stale_target", "DOM target query is missing.", JsonObject::new()));
    }
    let preamble = dom_match_js_preamble(selector, text, role, "el");
    let expression = format!(r#"(() => {{
{preamble}
  if (!el || !el.isConnected) return false;
  const rect = el.getBoundingClientRect();
  if (!(rect.width > 0 && rect.height > 0)) return false;
  const hit = document.elementFromPoint({x}, {y});
  return hit !== null && el.contains(hit);
}})()"#);
    evidence.insert("domHitTestPhase".into(), json!(phase));
    evidence.insert("domHitTestMatched".into(), Value::Null);
    let res = ws_cdp_call(ws_url, "Runtime.evaluate", json!({
        "expression": expression, "returnByValue": true
    }))?;
    let matched = res.pointer("/result/value").and_then(Value::as_bool)
        .filter(|_| res.get("exceptionDetails").is_none())
        .ok_or_else(|| ProviderError::unavailable("DOM hit test did not return a boolean."))?;
    evidence.insert("domHitTestMatched".into(), json!(matched));
    if !matched {
        return Err(ProviderError::new(
            "stale_target", "DOM viewport point no longer hits the resolved target.", JsonObject::new(),
        ));
    }
    Ok((x, y))
}

struct CdpKeySpec {
    key: String,
    code: String,
    virtual_key: u16,
    location: u8,
    modifier_mask: u32,
}

impl CdpKeySpec {
    fn event(&self, kind: &str, modifiers: u32) -> Value {
        json!({
            "type": kind,
            "key": self.key_with_modifiers(modifiers),
            "code": self.code,
            "windowsVirtualKeyCode": self.virtual_key,
            "nativeVirtualKeyCode": self.virtual_key,
            "location": self.location,
            "modifiers": modifiers,
        })
    }

    fn down_event(&self, modifiers: u32) -> Value {
        let text = if modifiers & 7 != 0 {
            None
        } else if self.virtual_key == 0x0D {
            Some("\r".to_string())
        } else if self.key.len() == 1 {
            Some(self.key_with_modifiers(modifiers))
        } else {
            None
        };
        let mut event = self.event(if text.is_some() { "keyDown" } else { "rawKeyDown" }, modifiers);
        if let Some(text) = text {
            let text = json!(text);
            event["text"] = text.clone();
            // CDP unmodifiedText retains Shift while excluding other modifiers.
            event["unmodifiedText"] = text;
        }
        event
    }

    fn key_with_modifiers(&self, modifiers: u32) -> String {
        if modifiers & 8 == 0 {
            return self.key.clone();
        }
        let shifted = match self.virtual_key {
            0x41..=0x5A => return self.key.to_ascii_uppercase(),
            0x30 => ")",
            0x31 => "!",
            0x32 => "@",
            0x33 => "#",
            0x34 => "$",
            0x35 => "%",
            0x36 => "^",
            0x37 => "&",
            0x38 => "*",
            0x39 => "(",
            0xBA => ":",
            0xBB => "+",
            0xBC => "<",
            0xBD => "_",
            0xBE => ">",
            0xBF => "?",
            0xC0 => "~",
            0xDB => "{",
            0xDC => "|",
            0xDD => "}",
            0xDE => "\"",
            _ => &self.key,
        };
        shifted.to_string()
    }
}

/// Map the existing bounded Windows key vocabulary to CDP metadata. Printable
/// codes and Shift text use fixed US positions, without inferring the active layout or IME.
fn cdp_key_spec(raw: &str) -> Result<CdpKeySpec, ProviderError> {
    let unsupported = || ProviderError::new(
        "validation_failed",
        format!("Unsupported DOM key: {raw}"),
        json_err("validation_failed", "DOM key has no supported Windows/CDP mapping."),
    );
    let spec = crate::providers::bg_input::parse_virtual_key(raw).ok_or_else(unsupported)?;
    let code = match spec.vk {
        0x30..=0x39 => format!("Digit{}", spec.vk as u8 as char),
        0x41..=0x5A => format!("Key{}", spec.vk as u8 as char),
        0x70..=0x87 => format!("F{}", spec.vk - 0x70 + 1),
        vk => match vk {
            0x08 => "Backspace",
            0x09 => "Tab",
            0x0D => "Enter",
            0x10 => "ShiftLeft",
            0x11 => "ControlLeft",
            0x12 => "AltLeft",
            0x13 => "Pause",
            0x14 => "CapsLock",
            0x1B => "Escape",
            0x20 => "Space",
            0x21 => "PageUp",
            0x22 => "PageDown",
            0x23 => "End",
            0x24 => "Home",
            0x25 => "ArrowLeft",
            0x26 => "ArrowUp",
            0x27 => "ArrowRight",
            0x28 => "ArrowDown",
            0x2C => "PrintScreen",
            0x2D => "Insert",
            0x2E => "Delete",
            0x5B => "MetaLeft",
            0x5C => "MetaRight",
            0xA1 => "ShiftRight",
            0xA3 => "ControlRight",
            0xA5 => "AltRight",
            0xBA => "Semicolon",
            0xBB => "Equal",
            0xBC => "Comma",
            0xBD => "Minus",
            0xBE => "Period",
            0xBF => "Slash",
            0xC0 => "Backquote",
            0xDB => "BracketLeft",
            0xDC => "Backslash",
            0xDD => "BracketRight",
            0xDE => "Quote",
            _ => return Err(unsupported()),
        }.to_string(),
    };
    let key = match spec.vk {
        0x10 | 0xA1 => "Shift".to_string(),
        0x11 | 0xA3 => "Control".to_string(),
        0x12 | 0xA5 => "Alt".to_string(),
        0x5B | 0x5C => "Meta".to_string(),
        0x20 => " ".to_string(),
        0x30..=0x39 | 0x41..=0x5A | 0xBA..=0xDE => raw.trim().to_string(),
        _ => code.clone(),
    };
    let location = match spec.vk {
        0x10..=0x12 | 0x5B => 1,
        0xA1 | 0xA3 | 0xA5 | 0x5C => 2,
        _ => 0,
    };
    let modifier_mask = match spec.vk {
        0x12 | 0xA5 => 1,
        0x11 | 0xA3 => 2,
        0x5B | 0x5C => 4,
        0x10 | 0xA1 => 8,
        _ => 0,
    };
    Ok(CdpKeySpec { key, code, virtual_key: spec.vk, location, modifier_mask })
}

fn extract_hotkey_list(args: &JsonObject) -> Result<Vec<String>, ProviderError> {
    if let Some(value) = args.get("keys") {
        let invalid = || ProviderError::new(
            "validation_failed",
            "hotkey keys must be an array of non-empty strings.",
            json_err("validation_failed", "hotkey keys must be non-empty strings."),
        );
        let arr = value.as_array().ok_or_else(invalid)?;
        return arr
            .iter()
            .map(|value| value.as_str().map(str::trim).filter(|key| !key.is_empty())
                .map(str::to_string).ok_or_else(invalid))
            .collect();
    }
    if let Some(combo) = args.get("combo").and_then(Value::as_str) {
        return Ok(crate::providers::bg_input::parse_hotkey_combo(combo));
    }
    Ok(Vec::new())
}

fn json_err(code: &str, message: &str) -> JsonObject {
    let mut obj = JsonObject::new();
    obj.insert("provider".to_string(), json!("dom"));
    obj.insert("code".to_string(), json!(code));
    obj.insert("message".to_string(), json!(message));
    obj.insert("nativeRuntime".to_string(), json!("rust"));
    obj
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Cursor, Write};
    use std::net::TcpListener;
    use std::thread;
    use std::time::Duration;

    use serde_json::json;

    use super::*;

    fn dom_expansion_sample(before: bool, after: Value, changed: bool, matched: Value) -> Value {
        json!({"result":{"type":"object","value":{"ok":true,"dispatched":changed,
            "before":before,"after":after,"matched":matched,"private":"synthetic-private-page"}}})
    }

    #[test]
    fn dom_expansion_routes_requested_states_and_keeps_noop_separate_from_dispatch() {
        for mode in ["auto", "semantic"] {
            for (before, after, expanded) in [(false,true,true),(true,false,false),
                (true,true,true),(false,false,false),(false,false,true)] {
                let changed = before != expanded;
                let mock = MockCdp::start(vec![Some(dom_wait_info("original")),
                    Some(dom_expansion_sample(before,json!(after),changed,json!(true))),
                    Some(dom_wait_info("original"))]);
                let runtime = direct_page_runtime(&mock);
                runtime.set_target("details", mock.target.clone());
                let result = runtime.run_tool("action.interact", &json!({"action":if expanded {"expand"} else {"collapse"},
                    "targetId":"details","executionMode":mode}));
                assert_eq!(result["ok"],true,"{result:?}");
                for level in ["summary","standard","debug"] {
                    let view = crate::result::apply_evidence_level(result.clone(),Some(level),None);
                    assert!(!serde_json::to_string(&view).unwrap().contains("synthetic-private"));
                    let evidence = &view["evidence"];
                    assert_eq!(evidence["dispatched"],changed);
                    assert_eq!(evidence["expansionSetAcknowledged"],changed);
                    assert_eq!(evidence["expansionVerified"],changed && after == expanded);
                    assert_eq!(evidence["expansionAlreadySatisfied"],!changed && after == expanded);
                    assert_eq!(evidence["expansionStateBefore"],if before {"expanded"} else {"collapsed"});
                    assert_eq!(evidence["expansionStateAfter"],if after {"expanded"} else {"collapsed"});
                    assert_eq!(evidence["expansionChangeObserved"],before != after);
                    assert_eq!(evidence["verified"],false);
                    assert_eq!(evidence["verificationMethod"],"dom_expansion_readback");
                    assert_eq!(evidence["route"],"dom-script");
                }
                let requests = mock.finish();
                assert_eq!(requests.len(),3);
                let script = requests[1]["params"]["expression"].as_str().unwrap();
                assert_eq!(script.matches("el.open = expected").count(),1);
                assert!(script.contains("if (changed)"));
                assert!(script.contains("el instanceof HTMLDetailsElement"));
                assert!(script.contains("current === el"));
                for forbidden in [".click(",".focus(","scrollIntoView(","dispatchEvent(","Input.","aria-expanded"] {
                    assert!(!script.contains(forbidden),"{forbidden}");
                }
            }
        }
    }

    #[test]
    fn dom_expansion_rejects_invalid_targets_and_unconfirmed_readback_without_state_leaks() {
        for timeout in [0,49,5001] {
            let error = dom_set_expansion(&JsonObject::new(),true,timeout).unwrap_err();
            assert_eq!(error.code,"validation_failed");
            assert_eq!(error.payload["dispatched"],false);
        }
        for target in [json!({}),json!({"wsUrl":"ws://example.invalid:1","selector":"details"}),
            json!({"wsUrl":"ws://127.0.0.1:1","selector":42}),
            json!({"wsUrl":"ws://127.0.0.1:1","selector":" "})] {
            let error = dom_set_expansion(target.as_object().unwrap(),true,500).unwrap_err();
            assert_eq!(error.code,"validation_failed");
            assert_eq!(error.payload["dispatched"],false);
        }
        let mock = MockCdp::start(vec![Some(dom_wait_info("actual-page"))]);
        let mut target = mock.target.clone();
        target.insert("pageId".into(), json!("other-page"));
        let error = dom_set_expansion(&target,true,500).unwrap_err();
        assert_eq!(error.code,"stale_target");
        assert_eq!(error.payload["dispatched"],false);
        assert_eq!(mock.finish().len(),1);
        for reason in ["stale_target","unsupported_target"] {
            let mock = MockCdp::start(vec![Some(dom_wait_info("original")),Some(json!({"result":{"type":"object",
                "value":{"ok":false,"dispatched":false,"reason":reason,"private":"synthetic-private-page"}}}))]);
            let error = dom_set_expansion(&mock.target,true,500).unwrap_err();
            assert_eq!(error.code,reason);
            assert_eq!(error.payload["dispatched"],false);
            assert_eq!(error.payload["expansionSetAcknowledged"],false);
            assert!(!serde_json::to_string(&error.payload).unwrap().contains("synthetic-private"));
            assert_eq!(mock.finish().len(),2);
        }
        for (after, matched, code) in [(json!(true),json!(false),"stale_target"),
            (json!(true),Value::Null,"provider_unavailable"), (Value::Null,json!(true),"provider_unavailable"),
            (json!("synthetic-private-state"),json!(true),"provider_unavailable")] {
            let mock = MockCdp::start(vec![Some(dom_wait_info("original")),
                Some(dom_expansion_sample(false,after,true,matched)),Some(dom_wait_info("original"))]);
            let error = dom_set_expansion(&mock.target,true,500).unwrap_err();
            assert_eq!(error.code,code);
            assert_eq!(error.payload["expansionSetAcknowledged"],true);
            assert_eq!(error.payload["expansionVerified"],false);
            for field in ["expansionStateBefore","expansionStateAfter","expansionChangeObserved"] {
                assert_eq!(error.payload[field],Value::Null);
            }
            assert!(!serde_json::to_string(&error.payload).unwrap().contains("synthetic-private"));
            assert_eq!(mock.finish().len(),3);
        }
    }

    #[test]
    fn dom_expansion_unknown_mutations_and_page_changes_do_not_retry() {
        for response in [None,Some(json!({"exceptionDetails":{"text":"synthetic-private-error"}})),
            Some(json!({"result":{"type":"object","value":{"ok":true,"dispatched":true,"before":true}}})),
            Some(json!({"result":{"type":"object","value":{"ok":false,"dispatched":null,"reason":"provider_action_failed"}}}))] {
            let mock = MockCdp::start(vec![Some(dom_wait_info("original")),response]);
            let error = dom_set_expansion(&mock.target,true,500).unwrap_err();
            assert_eq!(error.payload["dispatched"],Value::Null);
            assert_eq!(error.payload["partialDispatchPossible"],true);
            assert_eq!(error.payload["expansionStateAfter"],Value::Null);
            assert!(!serde_json::to_string(&error.payload).unwrap().contains("synthetic-private"));
            assert_eq!(mock.finish().len(),2);
        }
        for changed in [true,false] {
            for page in [Some(dom_wait_info("changed")),None] {
                let mock = MockCdp::start(vec![Some(dom_wait_info("original")),
                    Some(dom_expansion_sample(!changed,json!(true),changed,json!(true))),page]);
                let error = dom_set_expansion(&mock.target,true,500).unwrap_err();
                assert_eq!(error.payload["expansionSetAcknowledged"],changed);
                assert_eq!(error.payload["expansionStateBefore"],Value::Null);
                assert_eq!(error.payload["expansionStateAfter"],Value::Null);
                assert_eq!(error.payload["expansionVerified"],false);
                assert_eq!(error.payload["dispatched"],if changed {Value::Null} else {json!(false)});
                assert_eq!(mock.finish().len(),3);
            }
        }
    }

    #[test]
    fn dom_expansion_deadline_includes_final_page_confirmation() {
        let responses = vec![
            Some(json!({"id":1,"result":dom_wait_info("original")})),
            Some(json!({"id":1,"result":dom_expansion_sample(false,json!(true),true,json!(true))})),
            Some(json!({"id":1,"result":dom_wait_info("original")})),
        ];
        let mock = MockCdp::start_raw_with_method_delay(responses,Duration::from_millis(180),"Target.getTargetInfo");
        let error = dom_set_expansion(&mock.target,true,300).unwrap_err();
        assert_eq!(error.payload["expansionSetAcknowledged"],true);
        assert_eq!(error.payload["cdpCallDeadlineExceeded"],true);
        assert!(error.payload["cdpCallElapsedMs"].as_u64().unwrap() >= 300);
        assert_eq!(error.payload["expansionStateAfter"],Value::Null);
        assert_eq!(mock.finish().len(),3);
    }

    #[test]
    fn dom_expansion_workflow_replays_without_reading_or_repeating_a_write() {
        for (name, sample, failed) in [
            ("changed",Some(dom_expansion_sample(false,json!(true),true,json!(true))),false),
            ("noop",Some(dom_expansion_sample(true,json!(true),false,json!(true))),false),
            ("unknown",None,true),
            ("replaced",Some(dom_expansion_sample(false,Value::Null,true,json!(false))),true),
        ] {
            let root = std::env::temp_dir().join(format!("wcm-dom-expansion-{}",crate::result::trace_id()));
            std::fs::create_dir(&root).unwrap();
            let mut replies = vec![Some(dom_wait_info("original")),sample];
            if name != "unknown" { replies.push(Some(dom_wait_info("original"))); }
            replies.push(None);
            let mock = MockCdp::start(replies);
            let mut env = direct_page_env(&mock);
            env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(),root.display().to_string());
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(),"1".into());
            let runtime = crate::runtime::Runtime::new(env);
            runtime.set_target("details",mock.target.clone());
            let mut args = json!({"idempotencyKey":"dom-expansion","steps":[
                {"tool":"action.interact","arguments":{"action":"expand","targetId":"details"}}
            ]});
            let first = runtime.run_tool("workflow.run",&args);
            if !failed { args["replayOnly"] = json!(true); }
            let replay = runtime.run_tool("workflow.run",&args);
            assert_eq!(first["ok"],!failed,"{name}: {first:?}");
            assert_eq!(replay["evidence"]["stepsRun"],0,"{name}: {replay:?}");
            if failed {
                assert_eq!(first["evidence"]["idempotencyKeyConsumed"],true);
                assert_eq!(replay["evidence"]["degradedReason"],"prior_workflow_side_effect");
            } else {
                assert_eq!(replay["evidence"]["replayed"],true);
                let receipt = &first["evidence"]["stepReceipts"]["0"]["result"]["evidence"];
                assert_eq!(receipt["expansionAlreadySatisfied"],name == "noop");
                assert_eq!(receipt["expansionVerified"],name == "changed");
            }
            assert_eq!(mock.finish().len(),if name == "unknown" {2} else {3});
            let audit = std::fs::read_to_string(crate::audit::audit_log_path(runtime.env())).unwrap();
            assert_eq!(audit.lines().count(),1);
            std::fs::remove_file(crate::audit::audit_log_path(runtime.env())).unwrap();
            std::fs::remove_dir(&root).unwrap();
        }
    }

    #[test]
    fn dom_toggle_routes_binary_state_and_keeps_noop_separate_from_dispatch() {
        for mode in ["auto", "semantic"] {
            for (before, after, on) in [(false, json!(true), true), (true,json!(false),false),
                (true,json!(true),true), (false,json!(false),true), (false,Value::Null,true)] {
                let clicked = before != on;
                let mock = MockCdp::start(vec![Some(dom_wait_info("original")),
                    Some(json!({"result":{"type":"object","value":{"ok":true,"dispatched":clicked,
                        "before":before,"after":after,"matched":true,"private":"synthetic-private-page"}}})),
                    Some(dom_wait_info("original"))]);
                let runtime = direct_page_runtime(&mock);
                let mut target = mock.target.clone();
                target.insert("pageId".into(), json!("direct"));
                runtime.set_target("checkbox", target);
                let result = runtime.run_tool("action.interact", &json!({"action":"setToggleState",
                    "targetId":"checkbox","toggleState":if on {"on"} else {"off"},"executionMode":mode}));
                assert_eq!(result["ok"],true,"{result:?}");
                for level in ["summary","standard","debug"] {
                    let view = crate::result::apply_evidence_level(result.clone(),Some(level),None);
                    assert!(!serde_json::to_string(&view).unwrap().contains("synthetic-private"));
                    assert_eq!(view["evidence"]["dispatched"],clicked);
                    assert_eq!(view["evidence"]["toggleSetAcknowledged"],clicked);
                    assert_eq!(view["evidence"]["toggleStateVerified"],clicked && after.as_bool() == Some(on));
                    assert_eq!(view["evidence"]["toggleAlreadySatisfied"],!clicked && after.as_bool() == Some(on));
                    assert_eq!(view["evidence"]["verified"],false);
                    assert_eq!(view["evidence"]["route"],"dom-script");
                }
                let requests = mock.finish();
                assert_eq!(requests.len(),3);
                let script=requests[1]["params"]["expression"].as_str().unwrap();
                assert_eq!(script.matches("el.click()").count(),1);
                assert!(script.contains("el.matches(':disabled')"));
                assert!(script.contains("current === el"));
                for forbidden in [".focus(","scrollIntoView(","dispatchEvent(","Input."] { assert!(!script.contains(forbidden)); }
            }
        }
    }

    #[test]
    fn dom_toggle_workflow_replays_without_reading_or_repeating_a_click() {
        for (name, sample, failed) in [
            ("changed", Some(json!({"result":{"type":"object","value":{"ok":true,"dispatched":true,"before":false,"after":true,"matched":true}}})), false),
            ("noop", Some(json!({"result":{"type":"object","value":{"ok":true,"dispatched":false,"before":true,"after":true,"matched":true}}})), false),
            ("unknown", None, true),
            ("replaced", Some(json!({"result":{"type":"object","value":{"ok":true,"dispatched":true,"before":false,"after":null,"matched":false}}})), true),
        ] {
            let root = std::env::temp_dir().join(format!("wcm-dom-toggle-{}", crate::result::trace_id()));
            std::fs::create_dir(&root).unwrap();
            let mut replies = vec![Some(dom_wait_info("original")), sample];
            if name != "unknown" { replies.push(Some(dom_wait_info("original"))); }
            replies.push(None);
            let mock = MockCdp::start(replies);
            let mut env = direct_page_env(&mock);
            env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), root.display().to_string());
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
            let runtime = crate::runtime::Runtime::new(env);
            runtime.set_target("checkbox", mock.target.clone());
            let mut args = json!({"idempotencyKey":"dom-toggle","steps":[
                {"tool":"action.interact","arguments":{"action":"setToggleState","targetId":"checkbox","toggleState":"on"}}
            ]});
            let first = runtime.run_tool("workflow.run", &args);
            if !failed { args["replayOnly"] = json!(true); }
            let replay = runtime.run_tool("workflow.run", &args);
            assert_eq!(first["ok"], !failed, "{name}: {first:?}");
            assert_eq!(replay["evidence"]["stepsRun"], 0, "{name}: {replay:?}");
            if failed {
                assert_eq!(first["evidence"]["idempotencyKeyConsumed"], true);
                assert_eq!(replay["evidence"]["degradedReason"], "prior_workflow_side_effect");
            } else {
                assert_eq!(replay["evidence"]["replayed"], true);
                let receipt = &first["evidence"]["stepReceipts"]["0"]["result"]["evidence"];
                assert_eq!(receipt["toggleAlreadySatisfied"], name == "noop");
                assert_eq!(receipt["toggleStateVerified"], name == "changed");
            }
            assert_eq!(mock.finish().len(), if name == "unknown" {2} else {3});
            let audit = std::fs::read_to_string(crate::audit::audit_log_path(runtime.env())).unwrap();
            assert_eq!(audit.lines().count(), 1);
            std::fs::remove_file(crate::audit::audit_log_path(runtime.env())).unwrap();
            std::fs::remove_dir(&root).unwrap();
        }
    }

    #[test]
    fn dom_toggle_deadline_includes_final_page_confirmation() {
        let responses = vec![
            Some(json!({"id":1,"result":dom_wait_info("original")})),
            Some(json!({"id":1,"result":{"result":{"type":"object","value":{"ok":true,"dispatched":true,"before":false,"after":true,"matched":true}}}})),
            Some(json!({"id":1,"result":dom_wait_info("original")})),
        ];
        let mock = MockCdp::start_raw_with_method_delay(responses, Duration::from_millis(180), "Target.getTargetInfo");
        let error = dom_set_toggle_state(&mock.target, true, 300).unwrap_err();
        assert_eq!(error.payload["toggleSetAcknowledged"], true);
        assert_eq!(error.payload["cdpCallDeadlineExceeded"], true);
        assert!(error.payload["cdpCallElapsedMs"].as_u64().unwrap() >= 300);
        assert_eq!(error.payload["toggleStateAfter"], Value::Null);
        assert_eq!(mock.finish().len(), 3);
    }

    #[test]
    fn dom_toggle_rejects_before_dispatch_and_retains_unknown_mutations() {
        let mock = MockCdp::start(vec![Some(dom_wait_info("actual-page"))]);
        let mut target = mock.target.clone();
        target.insert("pageId".into(), json!("other-page"));
        let error = dom_set_toggle_state(&target, true, 500).unwrap_err();
        assert_eq!(error.code, "stale_target");
        assert_eq!(error.payload["dispatched"], false);
        assert_eq!(mock.finish().len(), 1);
        for reason in ["stale_target","unsupported_target"] {
            let mock=MockCdp::start(vec![Some(dom_wait_info("original")),Some(json!({"result":{"type":"object",
                "value":{"ok":false,"dispatched":false,"reason":reason}}}))]);
            let error=dom_set_toggle_state(&mock.target,true,500).unwrap_err();
            assert_eq!(error.code,reason);
            assert_eq!(error.payload["dispatched"],false);
            assert_eq!(mock.finish().len(),2);
        }
        for response in [None,Some(json!({"exceptionDetails":{"text":"synthetic-private-error"}})),
            Some(json!({"result":{"type":"object","value":{"ok":true,"dispatched":true,"before":true}}}))] {
            let mock=MockCdp::start(vec![Some(dom_wait_info("original")),response]);
            let error=dom_set_toggle_state(&mock.target,true,500).unwrap_err();
            assert_eq!(error.payload["dispatched"],Value::Null);
            assert_eq!(error.payload["partialDispatchPossible"],true);
            assert_eq!(error.payload["toggleStateAfter"],Value::Null);
            assert!(!serde_json::to_string(&error.payload).unwrap().contains("synthetic-private"));
            assert_eq!(mock.finish().len(),2);
        }
        for after_page in [Some(dom_wait_info("changed")),None] {
            let mock=MockCdp::start(vec![Some(dom_wait_info("original")),Some(json!({"result":{"type":"object",
                "value":{"ok":true,"dispatched":true,"before":false,"after":true,"matched":true}}})),after_page]);
            let error=dom_set_toggle_state(&mock.target,true,500).unwrap_err();
            assert_eq!(error.payload["toggleSetAcknowledged"],true);
            assert_eq!(error.payload["toggleStateBefore"],Value::Null);
            assert_eq!(error.payload["toggleStateAfter"],Value::Null);
            assert_eq!(error.payload["toggleStateVerified"],false);
            assert_eq!(mock.finish().len(),3);
        }
    }

    #[test]
    fn dom_scroll_into_view_routes_semantically_with_bounded_private_readback() {
        for mode in ["auto", "semantic"] {
            for (matched, before, after) in [
                (json!(true),json!(false),json!(true)),
                (json!(true),json!(true),json!(true)),
                (json!(false),json!(false),json!(true)),
                (Value::Null,json!(true),json!(true)),
                (json!(true),Value::Null,Value::Null),
            ] {
                let response = json!({"result":{"type":"object", "value":{"ok":true, "dispatched":true,
                    "matched":matched, "before":before, "after":after, "private":"synthetic-private-page-data"}}});
                let mock = MockCdp::start(vec![Some(response)]);
                let runtime = direct_page_runtime(&mock);
                let mut target = mock.target.clone();
                target.insert("selector".into(), json!("#synthetic-private-selector"));
                target.insert("text".into(), json!("synthetic-private-text"));
                target.insert("role".into(), json!("listitem"));
                runtime.set_target("scroll-fixture", target);
                let result = runtime.run_tool("action.interact", &json!({"action":"scrollIntoView",
                    "targetId":"scroll-fixture", "executionMode":mode, "timeoutMs":5000.0}));
                let requests = mock.finish();
                assert_eq!(result["ok"], true, "{result:?}");
                for level in ["standard", "debug", "summary"] {
                    let view = crate::result::apply_evidence_level(result.clone(), Some(level), None);
                    assert!(!serde_json::to_string(&view).unwrap().contains("synthetic-private"));
                    for section in ["evidence", if level == "summary" {"summary"} else {"data"}] {
                        assert_eq!(view[section]["route"], "dom-script");
                        assert_eq!(view[section]["verificationMethod"], "dom_scroll_into_view_readback");
                        assert_eq!(view[section]["dispatched"], true);
                        assert_eq!(view[section]["scrollIntoViewAcknowledged"], true);
                        assert_eq!(view[section]["domTargetMatchedAfter"], matched);
                        assert_eq!(view[section]["viewportIntersectionBefore"], before);
                        let expected_after = if matched == json!(true) {after.clone()} else {Value::Null};
                        assert_eq!(view[section]["viewportIntersectionAfter"], expected_after);
                        assert_eq!(view[section]["viewportIntersectionChangeObserved"],
                            json!(before.as_bool().zip(expected_after.as_bool()).map(|(a,b)| a != b)));
                        assert_eq!(view[section]["verified"], false);
                        assert_eq!(view[section]["fallbackAttempted"], false);
                    }
                }
                assert_eq!(requests.len(), 1);
                assert_eq!(requests[0]["method"], "Runtime.evaluate");
                assert_eq!(requests[0]["params"]["silent"], true);
                let script = requests[0]["params"]["expression"].as_str().unwrap();
                assert!(script.contains("behavior:'instant', block:'nearest', inline:'nearest'"));
                assert_eq!(script.matches("el.scrollIntoView(").count(), 1);
                assert!(script.contains("current === el"));
                for forbidden in [".focus(", ".click(", "dispatchEvent(", "Input."] {
                    assert!(!script.contains(forbidden));
                }
                for locator in ["#synthetic-private-selector","synthetic-private-text","listitem"] {
                    assert!(script.contains(locator));
                }
                assert_eq!(result["data"]["cdpCallTimeoutMs"], 2500);
            }
        }
    }

    #[test]
    fn dom_scroll_into_view_prevalidates_and_preserves_unknown_dispatch() {
        for (target, timeout) in [
            (json!({"wsUrl":"ws://127.0.0.1:1","selector":"#fixture"}),49),
            (json!({"wsUrl":"http://127.0.0.1:1","selector":"#fixture"}),800),
            (json!({"wsUrl":"ws://fixture.invalid","selector":"#fixture"}),800),
            (json!({"wsUrl":"ws://127.0.0.1:1","selector":null}),800),
            (json!({"wsUrl":"ws://127.0.0.1:1","text":" "}),800),
        ] {
            let error = dom_scroll_into_view(target.as_object().unwrap(),timeout).unwrap_err();
            assert_eq!(error.payload["dispatched"], false);
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
            assert_eq!(error.payload["scrollIntoViewAcknowledged"], false);
        }
        let stopped = TcpListener::bind(("127.0.0.1",0)).unwrap();
        let port = stopped.local_addr().unwrap().port();
        drop(stopped);
        let error = dom_scroll_into_view(json!({"wsUrl":format!("ws://127.0.0.1:{port}/page"),
            "selector":"#fixture"}).as_object().unwrap(),100).unwrap_err();
        assert_eq!(error.payload["cdpRequestWriteAttempted"], false);
        assert_eq!(error.payload["dispatched"], false);
        for response in [
            None,
            Some(json!({"id":2,"result":{}})),
            Some(json!({"id":1,"error":{"message":"synthetic-private-error"}})),
            Some(json!({"id":1,"result":{"exceptionDetails":{"text":"synthetic-private-exception"}}})),
            Some(json!({"id":1,"result":{"result":{"type":"string","value":"synthetic-private-page"}}})),
            Some(json!({"id":1,"result":{"result":{"type":"object","value":{"ok":false,"dispatched":false,
                "reason":"synthetic-private-reason"}}}})),
        ] {
            let mock = MockCdp::start_raw(vec![response]);
            let error = dom_scroll_into_view(&mock.target, 250).unwrap_err();
            assert_eq!(mock.finish().len(),1);
            assert_eq!(error.payload["cdpRequestWriteAttempted"], true);
            assert_eq!(error.payload.get("dispatched"), Some(&Value::Null));
            assert_eq!(error.payload["partialDispatchPossible"], true);
            assert_eq!(error.payload["scrollIntoViewAcknowledged"], false);
            assert!(!serde_json::to_string(&error.payload).unwrap().contains("synthetic-private"));
            assert!(!error.message.contains("synthetic-private"));
        }
        for reason in ["stale_target","unsupported_target"] {
            let mock = MockCdp::start(vec![Some(json!({"result":{"type":"object","value":{"ok":false,
                "reason":reason,"dispatched":false}}}))]);
            let runtime = direct_page_runtime(&mock);
            runtime.set_target("scroll",mock.target.clone());
            let result = runtime.run_tool("action.interact", &json!({"action":"scrollIntoView","targetId":"scroll"}));
            assert_eq!(mock.finish().len(),1);
            assert_eq!(result["evidence"]["dispatched"], false);
            assert_eq!(result["error"]["recoverable"],true);
        }
        let mock = MockCdp::start_raw_with_evaluation_delay(vec![Some(json!({"id":1,"result":{}}))],Duration::from_millis(180));
        let error = dom_scroll_into_view(&mock.target,50).unwrap_err();
        assert_eq!(mock.finish().len(),1);
        assert_eq!(error.payload.get("dispatched"),Some(&Value::Null));
        assert_eq!(error.payload["cdpCallTimeoutMs"],50);
        assert_eq!(error.payload["cdpRequestWriteAttempted"],true);
        assert_eq!(error.payload["degradedReason"],"dom_scroll_transport_failed");
        // Native socket timeouts may return before the monotonic deadline.
        // The flag describes elapsed time, not the reason for an I/O failure.
        assert_eq!(error.payload["cdpCallDeadlineExceeded"],
            error.payload["cdpCallElapsedMs"].as_u64().unwrap() >= 50);
    }

    #[test]
    fn dom_scroll_into_view_workflow_never_repeats_unknown_dispatch() {
        let root = std::env::current_dir().unwrap().join(format!("wcm-dom-scroll-{}",crate::result::trace_id()));
        std::fs::create_dir(&root).unwrap();
        let mock = MockCdp::start(vec![Some(json!({"result":{"value":{"tagName":"DIV"}}})),None,None]);
        let mut env = direct_page_env(&mock);
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(),root.display().to_string());
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(),"1".into());
        let runtime = crate::runtime::Runtime::new(env);
        let args = json!({"idempotencyKey":"uncertain-dom-scroll","steps":[
            {"tool":"target.resolve","arguments":{"kind":"dom","query":{"selector":"#synthetic-private-scroll"}}},
            {"tool":"action.interact","targetFromStep":0,"arguments":{"action":"scrollIntoView","executionMode":"semantic"}},
            {"tool":"target.read","targetFromStep":0}
        ]});
        let preview = runtime.run_tool("workflow.run", &{let mut args=args.clone();args["dryRun"]=json!(true);args});
        assert_eq!(preview["ok"],true,"{preview:?}");
        let first = runtime.run_tool("workflow.run",&args);
        let retry = runtime.run_tool("workflow.run",&args);
        let requests = mock.finish();
        let audit = std::fs::read_to_string(crate::audit::audit_log_path(runtime.env())).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(first["ok"],false,"{first:?}");
        assert_eq!(first["evidence"]["stepsRun"],2);
        assert_eq!(first["evidence"]["idempotencyKeyConsumed"],true);
        assert_eq!(first["error"]["recoverable"],false);
        let action = &first["evidence"]["stepReceipts"]["1"]["result"];
        assert_eq!(action["evidence"]["route"],"dom-script");
        assert_eq!(action["evidence"].get("dispatched"),Some(&Value::Null));
        assert!(action["error"]["nextAction"].as_str().unwrap().contains("Do not repeat"));
        assert_eq!(retry["evidence"]["stepsRun"],0);
        assert_eq!(retry["evidence"]["degradedReason"],"prior_workflow_side_effect");
        assert!(!audit.contains("synthetic-private-scroll"));
        assert_eq!(requests.len(),2);
    }

    struct MockCdp {
        target: JsonObject,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        worker: Option<thread::JoinHandle<Vec<Value>>>,
    }

    impl MockCdp {
        fn start(responses: Vec<Option<Value>>) -> Self {
            Self::start_raw(responses.into_iter().map(|response| {
                response.map(|result| json!({ "id": 1, "result": result }))
            }).collect())
        }

        fn start_raw(responses: Vec<Option<Value>>) -> Self {
            Self::start_raw_with_evaluation_delay(responses, Duration::ZERO)
        }

        fn start_raw_with_evaluation_delay(responses: Vec<Option<Value>>, delay: Duration) -> Self {
            Self::start_raw_with_method_delay(responses, delay, "Runtime.evaluate")
        }

        fn start_raw_with_method_delay(responses: Vec<Option<Value>>, delay: Duration, method: &'static str) -> Self {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let addr = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stopped = std::sync::Arc::clone(&stop);
            let worker = thread::spawn(move || {
                let mut requests = Vec::new();
                for response in responses {
                    let deadline = std::time::Instant::now() + Duration::from_secs(5);
                    let (mut stream, _) = loop {
                        if stopped.load(Ordering::Relaxed) || std::time::Instant::now() >= deadline {
                            return requests;
                        }
                        match listener.accept() {
                            Ok(connection) => break connection,
                            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(2));
                            }
                            Err(err) => panic!("mock CDP accept failed: {err}"),
                        }
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                    stream.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut key = String::new();
                    loop {
                        let mut line = String::new();
                        let count = reader.read_line(&mut line).unwrap();
                        if count == 0 || line == "\r\n" {
                            break;
                        }
                        if let Some((name, value)) = line.split_once(':')
                            && name.eq_ignore_ascii_case("sec-websocket-key")
                        {
                            key = value.trim().to_string();
                        }
                    }
                    stream.write_all(format!(
                        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                        ws_accept_key(&key),
                    ).as_bytes()).unwrap();
                    let request = ws_read_raw_frame(&mut reader, 65536).unwrap();
                    let request: Value = serde_json::from_slice(&request.payload).unwrap();
                    if request["method"] == method {
                        thread::sleep(delay);
                    }
                    requests.push(request);
                    if let Some(response) = response {
                        let bytes = serde_json::to_vec(&response).unwrap();
                        if let Err(error) = stream.write_all(&build_server_frame(true, WS_OPCODE_TEXT, &bytes)) {
                            assert!(!delay.is_zero(), "mock CDP response failed: {error}");
                            return requests; // A deliberately late response may find the client closed.
                        }
                    }
                }
                requests
            });
            Self {
                target: json!({ "route": "dom", "selector": "#fixture", "wsUrl": format!("ws://{addr}/page/fixture") })
                    .as_object().cloned().unwrap(),
                stop,
                worker: Some(worker),
            }
        }

        fn finish(mut self) -> Vec<Value> {
            self.stop.store(true, Ordering::Relaxed);
            self.worker.take().unwrap().join().unwrap()
        }
    }

    impl Drop for MockCdp {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }

    fn dom_list_row(index: usize, selector: &str) -> Value {
        json!({"index":index, "tagName":"INPUT", "inputType":"text", "role":"",
            "isEnabled":true, "isReadOnly":false, "selector":selector, "locatorUnavailableReason":null})
    }

    fn dom_list_sample(rows: Vec<Value>, examined: usize, total: usize, matched: usize, reason: Option<&str>) -> Value {
        json!({"result":{"type":"object", "value":{
            "candidates":rows, "examinedElements":examined, "totalElements":total, "matchedCount":matched,
            "searchComplete":reason.is_none(), "truncated":reason.is_some(), "truncationReason":reason
        }}})
    }

    fn dom_wait_info(id: &str) -> Value {
        json!({"targetInfo":{"targetId":id, "type":"page", "url":"https://fixture.invalid/form", "title":"Fixture"}})
    }

    fn dom_wait_sample(found: bool) -> Value {
        json!({"result":{"type":"boolean", "value":found}})
    }

    fn dom_enabled_wait_sample(found: bool, enabled: Value) -> Value {
        json!({"result":{"type":"object", "value":{"found":found,"isEnabled":enabled}}})
    }

    #[test]
    fn dom_enabled_wait_requeries_missing_unknown_and_both_states_without_actions() {
        let mut responses = vec![Some(dom_wait_info("original"))];
        for (found, enabled) in [(false, Value::Null), (true, Value::Null), (true, json!(false)), (true, json!(true))] {
            responses.extend([Some(dom_wait_info("original")), Some(dom_enabled_wait_sample(found, enabled)),
                Some(dom_wait_info("original"))]);
        }
        let mock = MockCdp::start(responses);
        let mut reader = DomWaitReader::default();
        let query = json!({"selector":"#fixture"});
        for (found, enabled, observation) in [(false, Value::Null, "not_found"), (true, Value::Null, "not_exposed"),
            (true, json!(false), "observed"), (true, json!(true), "observed")] {
            let result = reader.enabled_state(&direct_page_env(&mock), query.as_object().unwrap(), Duration::from_secs(2)).unwrap();
            assert_eq!(result["found"], found);
            assert_eq!(result["isEnabled"], enabled);
            assert_eq!(result["enabledObservation"], observation);
            assert_eq!(result["observationCompleted"], true);
            for key in ["targetStored", "dispatched", "verified", "captureAttempted", "minimizedWakeAttempted"] {
                assert_eq!(result[key], false, "{key}");
            }
            for key in ["target", "text", "value", "selector", "pageTitle", "pageUrl", "wsUrl"] {
                assert!(!result.contains_key(key), "{key}");
            }
        }
        let requests = mock.finish();
        assert_eq!(requests.len(), 13);
        for request in requests.iter().filter(|request| request["method"] == "Runtime.evaluate") {
            let script = request["params"]["expression"].as_str().unwrap();
            assert!(script.contains(DOM_ENABLED_STATE_JS));
            for forbidden in [".click(", ".focus(", "dispatchEvent", "aria-disabled", "getComputedStyle", ".disabled =", ".value"] {
                assert!(!script.contains(forbidden), "{forbidden}");
            }
        }
    }

    #[test]
    fn dom_enabled_wait_runtime_requires_observed_matching_boolean() {
        for (condition, expected) in [("dom_enabled", true), ("dom_disabled", false)] {
            let mut responses = vec![Some(dom_wait_info("original"))];
            for (found, enabled) in [(false, Value::Null), (true, Value::Null),
                (true, json!(!expected)), (true, json!(expected))] {
                responses.extend([Some(dom_wait_info("original")), Some(dom_enabled_wait_sample(found, enabled)),
                    Some(dom_wait_info("original"))]);
            }
            let mock = MockCdp::start(responses);
            let result = direct_page_runtime(&mock).run_tool("observe.waitFor", &json!({
                "condition":condition,"query":{"selector":"#fixture"},"timeoutMs":2500,"intervalMs":50
            }));
            assert_eq!(result["ok"], true, "{result:?}");
            for part in ["data", "evidence"] {
                assert_eq!(result[part]["attempts"], 4);
                assert_eq!(result[part]["isEnabled"], expected);
                assert_eq!(result[part]["enabledObservation"], "observed");
                assert_eq!(result[part]["conditionVerified"], true);
                assert_eq!(result[part]["dispatched"], false);
                assert_eq!(result[part]["verified"], false);
            }
            assert_eq!(mock.finish().len(), 13);
            for found in [false, true] {
                let mock = MockCdp::start(vec![Some(dom_wait_info("original")), Some(dom_wait_info("original")),
                    Some(dom_enabled_wait_sample(found, Value::Null)), Some(dom_wait_info("original"))]);
                let result = direct_page_runtime(&mock).run_tool("observe.waitFor", &json!({
                    "condition":condition,"query":{"selector":"#fixture"},"timeoutMs":500,"intervalMs":2000
                }));
                assert_eq!(result["error"]["code"], "timeout", "{result:?}");
                assert_eq!(result["evidence"]["conditionVerified"], false);
                assert_eq!(result["evidence"]["isEnabled"], Value::Null);
                assert_eq!(mock.finish().len(), 4);
            }
        }
    }

    #[test]
    fn dom_enabled_wait_workflow_waits_before_click_and_replays_without_cdp() {
        let root = std::env::current_dir().unwrap().join(format!("wcm-dom-enabled-wait-{}", crate::result::trace_id()));
        std::fs::create_dir(&root).unwrap();
        let mock = MockCdp::start(vec![Some(dom_wait_info("original")), Some(dom_wait_info("original")),
            Some(dom_enabled_wait_sample(true, json!(true))), Some(dom_wait_info("original")),
            Some(json!({"result":{"value":{"tagName":"BUTTON"}}})),
            Some(json!({"result":{"value":{"ok":true,"dispatched":true}}})), None]);
        let mut env = direct_page_env(&mock);
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), root.display().to_string());
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
        let runtime = crate::runtime::Runtime::new(env);
        let args = json!({"idempotencyKey":"dom-enabled-then-click","steps":[
            {"tool":"observe.waitFor","arguments":{"condition":"dom_enabled","query":{"selector":"#fixture"},"timeoutMs":2000}},
            {"tool":"automation.step","arguments":{"resolve":{"kind":"dom","query":{"selector":"#fixture"}},"action":{"type":"click"}}}
        ]});
        let first = runtime.run_tool("workflow.run", &args);
        let replay = runtime.run_tool("workflow.run", &args);
        let requests = mock.finish();
        assert_eq!(first["ok"], true, "{first:?}");
        std::fs::remove_file(crate::audit::audit_log_path(runtime.env())).unwrap();
        std::fs::remove_dir(&root).unwrap();
        assert_eq!(first["evidence"]["stepsRun"], 2);
        let receipt = &first["evidence"]["stepReceipts"]["0"]["result"];
        assert_eq!(receipt["evidence"]["isEnabled"], true);
        assert_eq!(receipt["evidence"]["enabledObservation"], "observed");
        assert_eq!(receipt["evidence"]["conditionVerified"], true);
        assert_eq!(replay["ok"], true, "{replay:?}");
        assert_eq!(replay["evidence"]["replayed"], true);
        assert_eq!(replay["evidence"]["stepsRun"], 0);
        assert!(replay["evidence"].get("stepReceipts").is_none());
        assert_eq!(requests.len(), 6);
        assert!(requests[2]["params"]["expression"].as_str().unwrap().contains(DOM_ENABLED_STATE_JS));
        assert!(requests[5]["params"]["expression"].as_str().unwrap().contains("el.click()"));
    }

    #[test]
    fn dom_enabled_wait_rejects_invalid_samples_and_clears_failed_identity() {
        let mut extra = dom_enabled_wait_sample(true, json!(true));
        extra["result"]["value"]["text"] = json!("synthetic-private");
        for response in [dom_enabled_wait_sample(false, json!(false)), dom_enabled_wait_sample(true, json!("true")),
            extra, dom_wait_sample(true), json!({"exceptionDetails":{"text":"synthetic-private"}})] {
            let mock = MockCdp::start(vec![Some(dom_wait_info("original")), Some(dom_wait_info("original")), Some(response)]);
            let error = DomWaitReader::default().enabled_state(&direct_page_env(&mock),
                json!({"selector":"#fixture"}).as_object().unwrap(), Duration::from_secs(2)).unwrap_err();
            assert_eq!(error.code, "provider_unavailable");
            assert_eq!(error.payload["isEnabled"], Value::Null);
            assert_eq!(error.payload["observationCompleted"], false);
            assert!(!serde_json::to_string(&error.payload).unwrap().contains("synthetic-private"));
            assert_eq!(mock.finish().len(), 3);
        }
        for after in [Some(dom_wait_info("replacement")), None] {
            let mock = MockCdp::start(vec![Some(dom_wait_info("original")), Some(dom_wait_info("original")),
                Some(dom_enabled_wait_sample(true, json!(true))), after]);
            let error = DomWaitReader::default().enabled_state(&direct_page_env(&mock),
                json!({"selector":"#fixture"}).as_object().unwrap(), Duration::from_secs(2)).unwrap_err();
            assert_eq!(error.payload["domPageIdentityPhase"], "after_read");
            assert_eq!(error.payload["isEnabled"], Value::Null);
            assert_eq!(error.payload["enabledObservation"], "unavailable");
            assert_eq!(mock.finish().len(), 4);
        }
    }

    #[test]
    fn dom_enabled_wait_rejects_late_samples_and_does_not_read_on_zero_budget() {
        let responses = [dom_wait_info("original"), dom_wait_info("original"), dom_enabled_wait_sample(true, json!(true))]
            .into_iter().map(|result| Some(json!({"id":1,"result":result}))).collect();
        let mock = MockCdp::start_raw_with_evaluation_delay(responses, Duration::from_millis(350));
        let result = direct_page_runtime(&mock).run_tool("observe.waitFor", &json!({
            "condition":"dom_enabled","query":{"selector":"#fixture"},"timeoutMs":150,"intervalMs":50
        }));
        assert_eq!(result["ok"], false, "{result:?}");
        assert_eq!(result["evidence"]["conditionVerified"], false);
        assert_ne!(result["evidence"]["isEnabled"], true);
        mock.finish();
        let error = DomWaitReader::default().enabled_state(&RuntimeEnv::new(),
            json!({"selector":"#fixture"}).as_object().unwrap(), Duration::ZERO).unwrap_err();
        assert_eq!(error.payload["liveReadAttempted"], false);
        assert_eq!(error.payload["isEnabled"], Value::Null);
        let complete = json!({"found":true,"isEnabled":true,"enabledObservation":"observed"});
        let error = dom_wait_error("provider_unavailable", "dom_wait_deadline_exceeded", complete.as_object().unwrap());
        assert_eq!(error.payload["isEnabled"], Value::Null);
        assert_eq!(error.payload["enabledObservation"], "unavailable");
    }

    fn dom_expansion_wait_sample(found: bool, state: Value) -> Value {
        json!({"result":{"type":"object", "value":{"found":found,"expansionState":state}}})
    }

    #[test]
    fn dom_expansion_wait_runtime_requeries_until_either_state_without_actions() {
        for (expected, mismatch) in [("expanded", "collapsed"), ("collapsed", "expanded")] {
            let mut responses = vec![Some(dom_wait_info("original"))];
            for (found, state) in [(false, Value::Null), (true, Value::Null),
                (true, json!(mismatch)), (true, json!(expected))] {
                responses.extend([Some(dom_wait_info("original")),
                    Some(dom_expansion_wait_sample(found, state)), Some(dom_wait_info("original"))]);
            }
            let mock = MockCdp::start(responses);
            let runtime = direct_page_runtime(&mock);
            let result = runtime.run_tool("observe.waitFor", &json!({
                "condition":"dom_expansion_state","expectedExpansionState":expected,
                "query":{"selector":"#fixture"},"timeoutMs":2500,"intervalMs":50
            }));
            assert_eq!(result["ok"], true, "{result:?}");
            for part in ["data", "evidence"] {
                assert_eq!(result[part]["attempts"], 4);
                assert_eq!(result[part]["expansionState"], expected);
                assert_eq!(result[part]["expansionStateObservation"], "observed");
                assert_eq!(result[part]["conditionVerified"], true);
                for key in ["verified", "dispatched", "captureAttempted", "minimizedWakeAttempted"] {
                    assert_eq!(result[part][key], false, "{key}: {result:?}");
                }
            }
            assert_eq!(result["data"]["lastObservation"]["targetStored"], false);
            let requests = mock.finish();
            assert_eq!(requests.len(), 13);
            for request in requests {
                assert!(matches!(request["method"].as_str(), Some("Runtime.evaluate" | "Target.getTargetInfo")));
                if request["method"] == "Runtime.evaluate" {
                    let script = request["params"]["expression"].as_str().unwrap();
                    assert!(script.contains(DOM_EXPANSION_STATE_JS));
                    for forbidden in [".click(", ".focus(", "dispatchEvent", ".open =", "setAttribute", "getComputedStyle"] {
                        assert!(!script.contains(forbidden), "{forbidden}");
                    }
                }
            }
        }
    }

    #[test]
    fn dom_expansion_wait_workflow_replays_without_reading_the_page() {
        let root = std::env::current_dir().unwrap().join(format!("wcm-dom-expansion-wait-{}", crate::result::trace_id()));
        std::fs::create_dir(&root).unwrap();
        let mock = MockCdp::start(vec![Some(dom_wait_info("original")), Some(dom_wait_info("original")),
            Some(dom_expansion_wait_sample(true, json!("expanded"))), Some(dom_wait_info("original")), None]);
        let mut env = direct_page_env(&mock);
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), root.display().to_string());
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
        let runtime = crate::runtime::Runtime::new(env);
        let args = json!({"idempotencyKey":"dom-expansion-history","steps":[
            {"tool":"observe.waitFor","arguments":{"condition":"dom_expansion_state",
                "expectedExpansionState":"expanded","query":{"selector":"#fixture"},"timeoutMs":2000}},
            {"tool":"health"}
        ]});
        let first = runtime.run_tool("workflow.run", &args);
        let replay = runtime.run_tool("workflow.run", &args);
        let requests = mock.finish();
        std::fs::remove_file(crate::audit::audit_log_path(runtime.env())).unwrap();
        std::fs::remove_dir(&root).unwrap();
        assert_eq!(first["ok"], true, "{first:?}");
        assert_eq!(first["evidence"]["stepsRun"], 2);
        let receipt = &first["evidence"]["stepReceipts"]["0"]["result"];
        assert_eq!(receipt["evidence"]["expansionState"], "expanded");
        assert_eq!(receipt["evidence"]["conditionVerified"], true);
        assert_eq!(receipt["evidence"]["verified"], false);
        assert_eq!(replay["ok"], true, "{replay:?}");
        assert_eq!(replay["evidence"]["replayed"], true);
        assert_eq!(replay["evidence"]["stepsRun"], 0);
        assert_ne!(replay["evidence"]["conditionVerified"], true);
        assert!(replay["evidence"].get("stepReceipts").is_none());
        assert_eq!(requests.len(), 4);
    }

    #[test]
    fn dom_expansion_wait_rejects_invalid_samples_and_discards_failed_identity() {
        let mut extra = dom_expansion_wait_sample(true, json!("expanded"));
        extra["result"]["value"]["unexpected"] = json!(true);
        for response in [dom_expansion_wait_sample(false, json!("collapsed")),
            dom_expansion_wait_sample(true, json!("leafNode")),
            dom_expansion_wait_sample(true, json!(false)), extra, dom_wait_sample(true),
            json!({"exceptionDetails":{"text":"fixture failure"}})] {
            let mock = MockCdp::start(vec![Some(dom_wait_info("original")),
                Some(dom_wait_info("original")), Some(response)]);
            let err = DomWaitReader::default().expansion_state(&direct_page_env(&mock),
                json!({"selector":"#fixture"}).as_object().unwrap(), Duration::from_secs(2)).unwrap_err();
            assert_eq!(err.code, "provider_unavailable");
            assert_eq!(err.payload["expansionState"], Value::Null);
            assert_eq!(err.payload["observationCompleted"], false);
            assert_eq!(mock.finish().len(), 3);
        }
        for after in [Some(dom_wait_info("replacement")), None] {
            let mock = MockCdp::start(vec![Some(dom_wait_info("original")), Some(dom_wait_info("original")),
                Some(dom_expansion_wait_sample(true, json!("expanded"))), after]);
            let err = DomWaitReader::default().expansion_state(&direct_page_env(&mock),
                json!({"selector":"#fixture"}).as_object().unwrap(), Duration::from_secs(2)).unwrap_err();
            assert_eq!(err.payload["domPageIdentityPhase"], "after_read");
            assert_eq!(err.payload["expansionState"], Value::Null);
            assert_eq!(err.payload["expansionStateObservation"], "unavailable");
            assert_eq!(err.payload["observationCompleted"], false);
            assert_eq!(mock.finish().len(), 4);
        }
    }

    #[test]
    fn dom_expansion_wait_rejects_late_samples_and_never_promotes_unknown_to_collapsed() {
        let responses = [dom_wait_info("original"), dom_wait_info("original"),
            dom_expansion_wait_sample(true, json!("collapsed"))].into_iter()
            .map(|result| Some(json!({"id":1,"result":result}))).collect();
        let mock = MockCdp::start_raw_with_evaluation_delay(responses, Duration::from_millis(350));
        let result = direct_page_runtime(&mock).run_tool("observe.waitFor", &json!({
            "condition":"dom_expansion_state","expectedExpansionState":"collapsed",
            "query":{"selector":"#fixture"},"timeoutMs":150,"intervalMs":50
        }));
        assert_eq!(result["ok"], false, "{result:?}");
        assert_eq!(result["evidence"]["conditionVerified"], false);
        assert_ne!(result["evidence"]["expansionState"], "collapsed");
        mock.finish();
        for found in [false, true] {
            let mock = MockCdp::start(vec![Some(dom_wait_info("original")), Some(dom_wait_info("original")),
                Some(dom_expansion_wait_sample(found, Value::Null)), Some(dom_wait_info("original"))]);
            let result = direct_page_runtime(&mock).run_tool("observe.waitFor", &json!({
                "condition":"dom_expansion_state","expectedExpansionState":"collapsed",
                "query":{"selector":"#fixture"},"timeoutMs":500,"intervalMs":2000
            }));
            assert_eq!(result["error"]["code"], "timeout", "{result:?}");
            assert_eq!(result["evidence"]["conditionVerified"], false);
            assert_eq!(result["evidence"]["expansionState"], Value::Null);
            assert_eq!(mock.finish().len(), 4);
        }
        let complete = json!({"found":true,"expansionState":"collapsed","expansionStateObservation":"observed"});
        let err = dom_wait_error("provider_unavailable", "dom_wait_deadline_exceeded", complete.as_object().unwrap());
        assert_eq!(err.payload["expansionState"], Value::Null);
        assert_eq!(err.payload["expansionStateObservation"], "unavailable");
    }

    fn dom_value_wait_sample(found: bool, observation: &str, attempted: bool, matches: Value) -> Value {
        json!({"result":{"type":"object", "value":{"found":found,
            "valueObservation":observation,"valueReadAttempted":attempted,"valueMatches":matches}}})
    }

    fn dom_wait_http_env(pages: Value) -> (RuntimeEnv, thread::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                        thread::sleep(Duration::from_millis(2)),
                    Err(error) => panic!("DOM wait HTTP fixture accept failed: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            stream.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            assert!(first.starts_with("GET /json/list "));
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" { break; }
            }
            let body = pages.to_string();
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).unwrap();
        });
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_DOM_CDP_URL".into(), endpoint);
        (env, server)
    }

    #[test]
    fn dom_wait_reader_observes_insertions_and_removals_without_actions_or_target_data() {
        for (first, second) in [(false, true), (true, false)] {
            let mock = MockCdp::start(vec![
                Some(dom_wait_info("original")), Some(dom_wait_info("original")),
                Some(dom_wait_sample(first)), Some(dom_wait_info("original")),
                Some(dom_wait_info("original")), Some(dom_wait_sample(second)),
                Some(dom_wait_info("original")),
            ]);
            let env = direct_page_env(&mock);
            let query = json!({"selector":"#fixture", "text":"Ready", "role":"status"});
            let mut reader = DomWaitReader::default();
            for expected in [first, second] {
                let out = reader.read(&env, query.as_object().unwrap(), Duration::from_secs(2)).unwrap();
                assert_eq!(out["found"], expected);
                assert_eq!(out["observationCompleted"], true);
                assert_eq!(out["searchComplete"], true);
                assert_eq!(out["domPageIdentityMatched"], true);
                for key in ["targetStored", "dispatched", "verified", "captureAttempted", "captureProduced", "minimizedWakeAttempted"] {
                    assert_eq!(out[key], false, "{key}");
                }
                for key in ["target", "targetId", "text", "value", "selector", "pageTitle", "pageUrl", "wsUrl"] {
                    assert!(!out.contains_key(key), "{key}");
                }
            }
            let requests = mock.finish();
            assert_eq!(requests.len(), 7);
            assert!(requests.iter().all(|request| matches!(request["method"].as_str(),
                Some("Target.getTargetInfo" | "Runtime.evaluate"))));
            for request in requests.iter().filter(|request| request["method"] == "Runtime.evaluate") {
                let expression = request["params"]["expression"].as_str().unwrap();
                assert!(expression.contains("return Boolean(el)"));
                assert!(expression.contains("getAttribute('role')"));
                assert!(expression.contains("Ready"));
                for forbidden in [".click(", ".focus(", "dispatchEvent", "getBoundingClientRect", ".value"] {
                    assert!(!expression.contains(forbidden), "{forbidden}");
                }
            }
        }
    }

    #[test]
    fn dom_value_wait_reader_requeries_missing_and_nonmatching_values_without_content() {
        for expected in ["", " \t ", "synthetic-private-expected🦀", &"x".repeat(16384)] {
            let samples = [dom_value_wait_sample(false, "not_found", false, Value::Null),
                dom_value_wait_sample(true, "observed", true, json!(false)),
                dom_value_wait_sample(true, "observed", true, json!(true))];
            let mut responses = vec![Some(dom_wait_info("original"))];
            for sample in samples {
                responses.extend([Some(dom_wait_info("original")), Some(sample), Some(dom_wait_info("original"))]);
            }
            let mock = MockCdp::start(responses);
            let env = direct_page_env(&mock);
            let query = json!({"selector":"#fixture"});
            let mut reader = DomWaitReader::default();
            for (found, matches, observation) in [(false, Value::Null, "not_found"),
                (true, json!(false), "observed"), (true, json!(true), "observed")]
            {
                let out = reader.value_equals(&env, query.as_object().unwrap(), expected, Duration::from_secs(2)).unwrap();
                assert_eq!(out["found"], found);
                assert_eq!(out["valueMatches"], matches);
                assert_eq!(out["valueObservation"], observation);
                assert_eq!(out["valueReadAttempted"], found);
                assert_eq!(out["observationCompleted"], true);
                assert_eq!(out["searchComplete"], true);
                assert_eq!(out["domPageIdentityMatched"], true);
                for key in ["targetStored", "dispatched", "verified", "captureAttempted", "captureProduced", "minimizedWakeAttempted"] {
                    assert_eq!(out[key], false, "{key}");
                }
                for key in ["value", "values", "expectedValue", "valueLength", "target", "targetId", "text", "selector", "wsUrl"] {
                    assert!(!out.contains_key(key), "{key}");
                }
                assert!(!serde_json::to_string(&out).unwrap().contains("synthetic-private"));
            }
            let requests = mock.finish();
            assert_eq!(requests.len(), 10);
            assert!(requests.iter().all(|request| matches!(request["method"].as_str(),
                Some("Target.getTargetInfo" | "Runtime.evaluate"))));
            for request in requests.iter().filter(|request| request["method"] == "Runtime.evaluate") {
                let expression = request["params"]["expression"].as_str().unwrap();
                for required in ["el instanceof HTMLTextAreaElement", "el instanceof HTMLInputElement && el.type === 'text'",
                    "['', 'on', 'off'].includes(el.autocomplete)", "const value = el.value;", "typeof value !== 'string'",
                    &format!("value === {}", serde_json::to_string(expected).unwrap())] {
                    assert!(expression.contains(required), "{required}");
                }
                for forbidden in [".click(", ".focus(", "dispatchEvent", ".value =", "getAttribute('value')", "defaultValue",
                    "sample.value =", "return value"] {
                    assert!(!expression.contains(forbidden), "{forbidden}");
                }
            }
        }
    }

    #[test]
    fn dom_value_wait_reader_rejects_unreadable_and_invalid_samples_without_content() {
        let private = "synthetic-private-value";
        let mut unsolicited = dom_value_wait_sample(true, "observed", true, json!(true));
        unsolicited["result"]["value"]["value"] = json!(private);
        for (response, code, reason, observation, attempted) in [
            (Some(dom_value_wait_sample(true, "unsupported_control", false, Value::Null)), "unsupported_target",
                "dom_wait_value_unsupported_control", "unsupported_control", json!(false)),
            (Some(dom_value_wait_sample(true, "protected_control", false, Value::Null)), "unsupported_target",
                "dom_wait_value_protected_control", "protected_control", json!(false)),
            (Some(dom_value_wait_sample(true, "read_failed", true, Value::Null)), "provider_unavailable",
                "dom_wait_value_failed", "read_failed", json!(true)),
            (Some(dom_value_wait_sample(false, "observed", true, json!(true))), "provider_unavailable",
                "dom_wait_response_invalid", "unavailable", Value::Null),
            (Some(dom_value_wait_sample(true, "observed", false, json!(true))), "provider_unavailable",
                "dom_wait_response_invalid", "unavailable", Value::Null),
            (Some(dom_value_wait_sample(true, private, false, Value::Null)), "provider_unavailable",
                "dom_wait_response_invalid", "unavailable", Value::Null),
            (Some(dom_value_wait_sample(true, "observed", true, json!(private))), "provider_unavailable",
                "dom_wait_response_invalid", "unavailable", Value::Null),
            (Some(unsolicited), "provider_unavailable", "dom_wait_response_invalid", "unavailable", Value::Null),
            (Some(dom_wait_sample(true)), "provider_unavailable", "dom_wait_response_invalid", "unavailable", Value::Null),
            (Some(json!({"result":{"type":"object","subtype":"array","value":[]}})),
                "provider_unavailable", "dom_wait_response_invalid", "unavailable", Value::Null),
            (Some(json!({"exceptionDetails":{"text":private}})), "provider_unavailable",
                "dom_wait_script_exception", "unavailable", Value::Null),
            (None, "provider_unavailable", "dom_wait_cdp_call_failed", "unavailable", Value::Null),
        ] {
            let mock = MockCdp::start(vec![Some(dom_wait_info("original")), Some(dom_wait_info("original")), response]);
            let error = DomWaitReader::default().value_equals(&direct_page_env(&mock),
                json!({"selector":"#fixture"}).as_object().unwrap(), private, Duration::from_secs(2)).unwrap_err();
            assert_eq!(error.code, code);
            assert_eq!(error.payload["degradedReason"], reason);
            assert_eq!(error.payload["valueObservation"], observation);
            assert_eq!(error.payload["valueReadAttempted"], attempted);
            for field in ["found", "valueMatches"] { assert_eq!(error.payload[field], Value::Null); }
            for field in ["observationCompleted", "searchComplete", "targetStored", "dispatched", "verified"] {
                assert_eq!(error.payload[field], false, "{field}");
            }
            assert!(!serde_json::to_string(&error.payload).unwrap().contains(private));
            assert_eq!(mock.finish().len(), 3);
        }
    }

    #[test]
    fn dom_value_wait_reader_discards_comparison_when_page_identity_changes_or_closes() {
        for phase in ["before_read", "after_read", "closed"] {
            let mut responses = vec![Some(dom_wait_info("original"))];
            if phase == "before_read" {
                responses.push(Some(dom_wait_info("replacement")));
            } else {
                responses.extend([Some(dom_wait_info("original")),
                    Some(dom_value_wait_sample(true, "observed", true, json!(true))),
                    if phase == "closed" { None } else { Some(dom_wait_info("replacement")) }]);
            }
            let mock = MockCdp::start(responses);
            let error = DomWaitReader::default().value_equals(&direct_page_env(&mock),
                json!({"selector":"#fixture"}).as_object().unwrap(), "synthetic-private-value", Duration::from_secs(2)).unwrap_err();
            assert_eq!(error.code, if phase == "closed" { "provider_unavailable" } else { "stale_target" });
            assert_eq!(error.payload["domPageIdentityPhase"], if phase == "before_read" { "before_read" } else { "after_read" });
            for field in ["found", "valueMatches"] { assert_eq!(error.payload[field], Value::Null); }
            assert_eq!(error.payload["valueObservation"], "unavailable");
            assert_eq!(error.payload["observationCompleted"], false);
            assert!(!serde_json::to_string(&error.payload).unwrap().contains("synthetic-private"));
            assert_eq!(mock.finish().len(), if phase == "before_read" { 2 } else { 4 });
        }
    }

    #[test]
    fn dom_value_wait_reader_discards_late_comparison_and_sanitizes_completed_samples_on_error() {
        let responses = [dom_wait_info("original"), dom_wait_info("original"),
            dom_value_wait_sample(true, "observed", true, json!(true))].into_iter()
            .map(|result| Some(json!({"id":1,"result":result}))).collect();
        let mock = MockCdp::start_raw_with_evaluation_delay(responses, Duration::from_millis(350));
        let error = DomWaitReader::default().value_equals(&direct_page_env(&mock),
            json!({"selector":"#fixture"}).as_object().unwrap(), "synthetic-private-value", Duration::from_millis(150)).unwrap_err();
        assert_eq!(error.payload["valueMatches"], Value::Null);
        assert_eq!(error.payload["observationCompleted"], false);
        assert!(!serde_json::to_string(&error.payload).unwrap().contains("synthetic-private"));
        mock.finish();
        let complete = json!({"found":true,"valueMatches":true,"valueObservation":"observed",
            "valueReadAttempted":true,"searchComplete":true,"observationCompleted":true});
        let expired = dom_wait_error("provider_unavailable", "dom_wait_deadline_exceeded", complete.as_object().unwrap());
        assert_eq!(expired.payload["valueMatches"], Value::Null);
        assert_eq!(expired.payload["found"], Value::Null);
        assert_eq!(expired.payload["valueObservation"], "unavailable");
        assert_eq!(expired.payload["observationCompleted"], false);
    }

    #[test]
    fn dom_value_wait_reader_keeps_the_pinned_page_and_rejects_locator_changes() {
        let mock = MockCdp::start(vec![Some(dom_wait_info("original")), Some(dom_wait_info("original")),
            Some(dom_value_wait_sample(true, "observed", true, json!(false))), Some(dom_wait_info("original")),
            Some(dom_wait_info("original")), Some(dom_value_wait_sample(true, "observed", true, json!(true))),
            Some(dom_wait_info("original"))]);
        let mut env = direct_page_env(&mock);
        let query = json!({"selector":"#fixture"});
        let mut reader = DomWaitReader::default();
        assert_eq!(reader.value_equals(&env, query.as_object().unwrap(), "", Duration::from_secs(2)).unwrap()["valueMatches"], false);
        env.insert("WINDOWS_CONTROL_MCP_DOM_CDP_URL".into(), "http://127.0.0.1:1".into());
        assert_eq!(reader.value_equals(&env, query.as_object().unwrap(), "", Duration::from_secs(2)).unwrap()["valueMatches"], true);
        let error = reader.value_equals(&env, json!({"selector":"#other"}).as_object().unwrap(),
            "synthetic-private-expected", Duration::from_secs(2)).unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert_eq!(error.payload["degradedReason"], "dom_wait_query_changed");
        assert_eq!(error.payload["valueMatches"], Value::Null);
        assert_eq!(error.payload["liveReadAttempted"], false);
        assert_eq!(mock.finish().len(), 7);
    }

    #[test]
    fn dom_value_wait_reader_validates_expected_query_and_budget_before_network() {
        let mock = MockCdp::start(vec![]);
        let env = direct_page_env(&mock);
        let query = json!({"selector":"#fixture"});
        let invalid = "🦀".repeat(16385);
        let error = DomWaitReader::default().value_equals(&env, query.as_object().unwrap(), &invalid, Duration::from_secs(2)).unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert_eq!(error.payload["inputPath"], "$.expectedValue");
        assert_eq!(error.payload["liveReadAttempted"], false);
        assert!(!serde_json::to_string(&error.payload).unwrap().contains('🦀'));
        let error = DomWaitReader::default().value_equals(&env,
            json!({"selector":" "}).as_object().unwrap(), "", Duration::from_secs(2)).unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert_eq!(error.payload["valueMatches"], Value::Null);
        let error = DomWaitReader::default().value_equals(&env, query.as_object().unwrap(), "", Duration::ZERO).unwrap_err();
        assert_eq!(error.payload["degradedReason"], "dom_wait_deadline_exceeded");
        assert_eq!(error.payload["cdpRequestWriteAttempted"], false);
        assert!(mock.finish().is_empty());
    }

    #[test]
    fn dom_value_wait_runtime_polls_missing_then_mismatch_until_match() {
        let mock = MockCdp::start(vec![Some(dom_wait_info("original")),
            Some(dom_wait_info("original")), Some(dom_value_wait_sample(false, "not_found", false, Value::Null)),
            Some(dom_wait_info("original")), Some(dom_wait_info("original")),
            Some(dom_value_wait_sample(true, "observed", true, json!(false))), Some(dom_wait_info("original")),
            Some(dom_wait_info("original")), Some(dom_value_wait_sample(true, "observed", true, json!(true))),
            Some(dom_wait_info("original"))]);
        let expected = "synthetic-private-runtime-expected🙂";
        let result = direct_page_runtime(&mock).run_tool("observe.waitFor", &json!({
            "condition":"dom_value_equals","expectedValue":expected,"query":{"selector":"#fixture"},
            "timeoutMs":2500,"intervalMs":50
        }));
        assert_eq!(result["ok"], true, "{result:?}");
        for part in ["data", "evidence"] {
            assert_eq!(result[part]["attempts"], 3);
            assert_eq!(result[part]["found"], true);
            assert_eq!(result[part]["valueMatches"], true);
            assert_eq!(result[part]["valueObservation"], "observed");
            assert_eq!(result[part]["conditionVerified"], true);
            for field in ["verified", "dispatched", "captureAttempted", "minimizedWakeAttempted"] {
                assert_eq!(result[part][field], false, "{field}: {result:?}");
            }
        }
        assert_eq!(result["data"]["lastObservation"]["targetStored"], false);
        for level in ["summary", "standard", "debug"] {
            let view = crate::result::apply_evidence_level(result.clone(), Some(level), None);
            assert!(!serde_json::to_string(&view).unwrap().contains(expected));
        }
        let requests = mock.finish();
        assert_eq!(requests.len(), 10);
        assert_eq!(requests.iter().filter(|request| request["method"] == "Runtime.evaluate").count(), 3);
        assert!(requests.iter().all(|request| matches!(request["method"].as_str(),
            Some("Target.getTargetInfo" | "Runtime.evaluate"))));
    }

    #[test]
    fn dom_value_wait_runtime_stops_on_unreadable_controls_without_polling_again() {
        for observation in ["unsupported_control", "protected_control"] {
            let mock = MockCdp::start(vec![Some(dom_wait_info("original")), Some(dom_wait_info("original")),
                Some(dom_value_wait_sample(true, observation, false, Value::Null)),
                None, // Record an unexpected retry instead of hiding it behind a closed listener.
            ]);
            let expected = "synthetic-private-unreadable-expected";
            let result = direct_page_runtime(&mock).run_tool("observe.waitFor", &json!({
                "condition":"dom_value_equals","expectedValue":expected,"query":{"selector":"#fixture"},
                "timeoutMs":2000,"intervalMs":50
            }));
            assert_eq!(result["ok"], false, "{result:?}");
            assert_eq!(result["error"]["code"], "unsupported_target");
            assert_eq!(result["evidence"]["attempts"], 1);
            assert_eq!(result["evidence"]["valueObservation"], observation);
            assert_eq!(result["evidence"]["valueReadAttempted"], false);
            assert_eq!(result["evidence"]["valueMatches"], Value::Null);
            for field in ["conditionVerified", "verified", "dispatched", "captureAttempted"] {
                assert_eq!(result["evidence"][field], false, "{field}: {result:?}");
            }
            assert!(!serde_json::to_string(&result).unwrap().contains(expected));
            assert_eq!(mock.finish().len(), 3);
        }
    }

    #[test]
    fn dom_value_wait_runtime_timeout_retains_only_nonmatching_comparison() {
        let mock = MockCdp::start(vec![Some(dom_wait_info("original")), Some(dom_wait_info("original")),
            Some(dom_value_wait_sample(true, "observed", true, json!(false))), Some(dom_wait_info("original")),
            None,
        ]);
        let expected = "synthetic-private-timeout-expected";
        let result = direct_page_runtime(&mock).run_tool("observe.waitFor", &json!({
            "condition":"dom_value_equals","expectedValue":expected,"query":{"selector":"#fixture"},
            "timeoutMs":500,"intervalMs":2000
        }));
        assert_eq!(result["ok"], false, "{result:?}");
        assert_eq!(result["error"]["code"], "timeout");
        assert_eq!(result["evidence"]["attempts"], 1);
        assert_eq!(result["evidence"]["valueMatches"], false);
        assert_eq!(result["evidence"]["lastObservation"]["valueMatches"], false);
        assert_eq!(result["evidence"]["lastObservation"]["valueObservation"], "observed");
        for field in ["matched", "conditionVerified", "verified", "dispatched"] {
            assert_eq!(result["evidence"][field], false, "{field}: {result:?}");
        }
        for level in ["summary", "standard", "debug"] {
            let view = crate::result::apply_evidence_level(result.clone(), Some(level), None);
            let text = serde_json::to_string(&view).unwrap();
            assert!(!text.contains(expected));
            for key in ["expectedValue", "values", "valueLength"] {
                assert!(!text.contains(&format!("\"{key}\"")), "{key}: {text}");
            }
        }
        assert_eq!(mock.finish().len(), 4);
    }

    #[test]
    fn dom_value_wait_workflow_replays_without_cdp_or_private_receipts_and_audit() {
        let root = std::env::current_dir().unwrap()
            .join(format!("wcm-dom-value-wait-workflow-{}", crate::result::trace_id()));
        std::fs::create_dir(&root).unwrap();
        let expected = "synthetic-private-workflow-expected🙂";
        let mock = MockCdp::start(vec![Some(dom_wait_info("original")), Some(dom_wait_info("original")),
            Some(dom_value_wait_sample(true, "observed", true, json!(true))), Some(dom_wait_info("original")),
            None, // Replay must not even attempt a fresh page-identity read.
        ]);
        let mut env = direct_page_env(&mock);
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), root.display().to_string());
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
        let runtime = crate::runtime::Runtime::new(env);
        let args = json!({"idempotencyKey":"dom-value-wait-history","steps":[
            {"tool":"observe.waitFor","arguments":{"condition":"dom_value_equals","expectedValue":expected,
                "query":{"selector":"#fixture"},"timeoutMs":2000}},
            {"tool":"health"}
        ]});
        let first = runtime.run_tool("workflow.run", &args);
        let replay = runtime.run_tool("workflow.run", &args);
        let requests = mock.finish();
        let audit_path = crate::audit::audit_log_path(runtime.env());
        let audit = std::fs::read_to_string(&audit_path).unwrap();
        std::fs::remove_file(audit_path).unwrap();
        std::fs::remove_dir(&root).unwrap();
        assert_eq!(first["ok"], true, "{first:?}");
        assert_eq!(first["evidence"]["stepsRun"], 2);
        assert_eq!(first["evidence"]["auditRecorded"], true);
        let receipt = &first["evidence"]["stepReceipts"]["0"]["result"];
        assert_eq!(receipt["evidence"]["valueMatches"], true);
        assert_eq!(receipt["evidence"]["valueObservation"], "observed");
        assert_eq!(receipt["evidence"]["conditionVerified"], true);
        assert_eq!(receipt["evidence"]["verified"], false);
        assert!(receipt.get("data").is_none());
        assert_eq!(replay["ok"], true, "{replay:?}");
        assert_eq!(replay["evidence"]["replayed"], true);
        assert_eq!(replay["evidence"]["stepsRun"], 0);
        assert_eq!(replay["evidence"]["dispatched"], false);
        assert_ne!(replay["evidence"]["conditionVerified"], true);
        assert!(replay["evidence"].get("stepReceipts").is_none());
        for result in [first, replay] {
            for level in ["summary", "standard", "debug"] {
                let view = crate::result::apply_evidence_level(result.clone(), Some(level), None);
                let text = serde_json::to_string(&view).unwrap();
                assert!(!text.contains(expected));
                for key in ["expectedValue", "values", "valueLength"] {
                    assert!(!text.contains(&format!("\"{key}\"")), "{key}: {text}");
                }
            }
        }
        assert!(!audit.contains(expected));
        for key in ["expectedValue", "values", "valueLength"] {
            assert!(!audit.contains(&format!("\"{key}\"")), "{key}: {audit}");
        }
        assert_eq!(requests.len(), 4, "workflow replay must not read the page again");
        assert!(requests.iter().all(|request| matches!(request["method"].as_str(),
            Some("Target.getTargetInfo" | "Runtime.evaluate"))));
    }

    #[test]
    fn dom_wait_runtime_polls_complete_samples_until_the_condition_matches() {
        for (condition, expected) in [("dom_present", true), ("dom_absent", false)] {
            let mock = MockCdp::start(vec![
                Some(dom_wait_info("original")), Some(dom_wait_info("original")),
                Some(dom_wait_sample(!expected)), Some(dom_wait_info("original")),
                Some(dom_wait_info("original")), Some(dom_wait_sample(expected)),
                Some(dom_wait_info("original")),
            ]);
            let result = direct_page_runtime(&mock).run_tool("observe.waitFor", &json!({
                "condition":condition, "query":{"selector":"#fixture"},
                "timeoutMs":2000, "intervalMs":50
            }));
            assert_eq!(result["ok"], true, "{result:?}");
            let evidence = &result["evidence"];
            assert_eq!(evidence["attempts"], 2);
            assert_eq!(evidence["found"], expected);
            assert_eq!(evidence["conditionVerified"], true);
            for key in ["verified", "dispatched", "captureAttempted"] {
                assert_eq!(evidence[key], false, "{key}: {result:?}");
            }
            assert_eq!(result["data"]["lastObservation"]["targetStored"], false);
            assert_eq!(mock.finish().len(), 7);
        }
    }

    #[test]
    fn dom_wait_runtime_times_out_without_promoting_nonmatching_or_late_samples() {
        for condition in ["dom_present", "dom_absent"] {
            let mock = MockCdp::start(vec![Some(dom_wait_info("original")),
                Some(dom_wait_info("original")), Some(dom_wait_sample(condition == "dom_absent")),
                Some(dom_wait_info("original"))]);
            let result = direct_page_runtime(&mock).run_tool("observe.waitFor", &json!({
                "condition":condition, "query":{"selector":"#fixture"},
                "timeoutMs":500, "intervalMs":2000
            }));
            assert_eq!(result["error"]["code"], "timeout", "{result:?}");
            assert_eq!(result["evidence"]["matched"], false);
            assert_eq!(result["evidence"]["conditionVerified"], false);
            assert_eq!(result["evidence"]["lastObservation"]["found"], condition == "dom_absent");
            assert!(result["evidence"]["attempts"].as_u64().unwrap() >= 1);
            mock.finish();

            let responses = [dom_wait_info("original"), dom_wait_info("original"),
                dom_wait_sample(condition == "dom_present")].into_iter()
                .map(|result| Some(json!({"id":1, "result":result}))).collect();
            let mock = MockCdp::start_raw_with_evaluation_delay(responses, Duration::from_millis(350));
            let result = direct_page_runtime(&mock).run_tool("observe.waitFor", &json!({
                "condition":condition, "query":{"selector":"#fixture"},
                "timeoutMs":150, "intervalMs":50
            }));
            assert_eq!(result["ok"], false, "{result:?}");
            assert_eq!(result["evidence"]["matched"], false);
            assert_eq!(result["evidence"]["conditionVerified"], false);
            assert_ne!(result["evidence"]["found"], json!(condition == "dom_present"));
            mock.finish();
        }
    }

    #[test]
    fn dom_wait_workflow_continues_stops_and_replays_without_reading_again() {
        for (name, sample, succeeds) in [("matched", Some(dom_wait_sample(true)), true),
            ("failed", None, false)] {
            let root = std::env::current_dir().unwrap()
                .join(format!("wcm-dom-wait-workflow-{name}-{}", crate::result::trace_id()));
            std::fs::create_dir(&root).unwrap();
            let mut responses = vec![Some(dom_wait_info("original")), Some(dom_wait_info("original")), sample];
            if succeeds { responses.push(Some(dom_wait_info("original"))); }
            let mock = MockCdp::start(responses);
            let mut env = direct_page_env(&mock);
            env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), root.display().to_string());
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
            let runtime = crate::runtime::Runtime::new(env);
            let mut args = json!({"idempotencyKey":"dom-wait-history", "steps":[
                {"tool":"observe.waitFor","arguments":{"condition":"dom_present",
                    "query":{"selector":"#fixture"},"timeoutMs":2000}},
                {"tool":"health"}
            ]});
            let result = runtime.run_tool("workflow.run", &args);
            args["replayOnly"] = json!(true);
            let replay = runtime.run_tool("workflow.run", &args);
            let requests = mock.finish();
            std::fs::remove_file(crate::audit::audit_log_path(runtime.env())).unwrap();
            std::fs::remove_dir(&root).unwrap();
            assert_eq!(result["ok"], succeeds, "{result:?}");
            assert_eq!(result["evidence"]["stepsRun"], if succeeds {2} else {1});
            let wait = &result["evidence"]["stepReceipts"]["0"]["result"];
            assert_eq!(wait["evidence"]["conditionVerified"], succeeds, "{result:?}");
            if succeeds {
                assert_eq!(replay["evidence"]["replayed"], true, "{replay:?}");
            } else {
                // A proven read-only failure does not consume the idempotency key.
                assert_eq!(replay["error"]["code"], "observation_cancelled", "{replay:?}");
                assert_eq!(replay["evidence"]["degradedReason"], "idempotency_receipt_unavailable");
            }
            assert_eq!(replay["evidence"]["stepsRun"], 0);
            assert_eq!(replay["evidence"]["verified"], false);
            assert_ne!(replay["evidence"]["conditionVerified"], true);
            assert_eq!(requests.len(), if succeeds {4} else {3});
            assert!(requests.iter().all(|request| matches!(request["method"].as_str(),
                Some("Target.getTargetInfo" | "Runtime.evaluate"))));
        }
    }

    #[test]
    fn dom_wait_reader_pins_the_selected_http_page_and_ignores_later_endpoint_changes() {
        let mock = MockCdp::start(vec![
            Some(dom_wait_info("original")), Some(dom_wait_sample(false)), Some(dom_wait_info("original")),
            Some(dom_wait_info("original")), Some(dom_wait_sample(true)), Some(dom_wait_info("original")),
        ]);
        let ws = mock.target["wsUrl"].as_str().unwrap().to_owned();
        let (mut env, server) = dom_wait_http_env(json!([
            {"type":"page", "id":"other", "url":"https://fixture.invalid/form", "title":"Fixture", "webSocketDebuggerUrl":"ws://127.0.0.1:1/wrong"},
            {"type":"page", "id":"original", "url":"https://fixture.invalid/form", "title":"Fixture", "webSocketDebuggerUrl":ws}
        ]));
        let query = json!({"selector":"#fixture", "pageId":"original", "pageUrl":"fixture.invalid", "pageTitle":"Fixture"});
        let mut reader = DomWaitReader::default();
        assert_eq!(reader.read(&env, query.as_object().unwrap(), Duration::from_secs(2)).unwrap()["found"], false);
        server.join().unwrap();
        env.insert("WINDOWS_CONTROL_MCP_DOM_CDP_URL".into(), "http://127.0.0.1:1".into());
        assert_eq!(reader.read(&env, query.as_object().unwrap(), Duration::from_secs(2)).unwrap()["found"], true);
        assert_eq!(mock.finish().len(), 6);
    }

    #[test]
    fn dom_wait_reader_requires_unique_available_page_before_evaluating() {
        let page = json!({"type":"page", "id":"original", "url":"https://fixture.invalid/form",
            "title":"Fixture", "webSocketDebuggerUrl":"ws://127.0.0.1:1/page/original"});
        for (pages, code) in [(json!([]), "target_not_found"), (json!([page.clone(), page]), "ambiguous_target"),
            (json!({"pages":[]}), "provider_unavailable")] {
            let (env, server) = dom_wait_http_env(pages);
            let error = DomWaitReader::default().read(&env,
                json!({"selector":"#fixture"}).as_object().unwrap(), Duration::from_secs(2)).unwrap_err();
            server.join().unwrap();
            assert_eq!(error.code, code);
            assert_eq!(error.payload["domEvaluateAttempted"], false);
            assert_eq!(error.payload["found"], Value::Null);
            assert_eq!(error.payload["observationCompleted"], false);
        }
    }

    #[test]
    fn dom_wait_reader_rejects_exceptions_transport_and_invalid_samples_without_completed_absence() {
        for (response, expected_reason) in [
            (Some(json!({"exceptionDetails":{"text":"synthetic-private-script-error"}})), "dom_wait_script_exception"),
            (Some(json!({"result":{"type":"undefined"}})), "dom_wait_response_invalid"),
            (Some(json!({"result":{"type":"boolean", "value":null}})), "dom_wait_response_invalid"),
            (Some(json!({"result":{"type":"string", "value":"false"}})), "dom_wait_response_invalid"),
            (Some(json!({"result":{"type":"object", "value":false}})), "dom_wait_response_invalid"),
            (None, "dom_wait_cdp_call_failed"),
        ] {
            let mock = MockCdp::start(vec![Some(dom_wait_info("original")), Some(dom_wait_info("original")), response]);
            let error = DomWaitReader::default().read(&direct_page_env(&mock),
                json!({"selector":"#fixture"}).as_object().unwrap(), Duration::from_secs(2)).unwrap_err();
            assert_eq!(error.code, "provider_unavailable");
            assert_eq!(error.payload["degradedReason"], expected_reason);
            assert_eq!(error.payload["found"], Value::Null);
            assert_eq!(error.payload["observationCompleted"], false);
            assert_eq!(error.payload["searchComplete"], false);
            assert!(!serde_json::to_string(&error.payload).unwrap().contains("synthetic-private"));
            assert_eq!(mock.finish().len(), 3);
        }
    }

    #[test]
    fn dom_wait_reader_discards_negative_sample_when_page_identity_changes() {
        for changed_before in [true, false] {
            let mut responses = vec![Some(dom_wait_info("original"))];
            if changed_before { responses.push(Some(dom_wait_info("replacement"))); }
            else { responses.extend([Some(dom_wait_info("original")), Some(dom_wait_sample(false)), Some(dom_wait_info("replacement"))]); }
            let mock = MockCdp::start(responses);
            let error = DomWaitReader::default().read(&direct_page_env(&mock),
                json!({"selector":"#fixture"}).as_object().unwrap(), Duration::from_secs(2)).unwrap_err();
            assert_eq!(error.code, "stale_target");
            assert_eq!(error.payload["domPageIdentityMatched"], false);
            assert_eq!(error.payload["found"], Value::Null);
            assert_eq!(error.payload["observationCompleted"], false);
            assert_eq!(mock.finish().len(), if changed_before { 2 } else { 4 });
        }
    }

    #[test]
    fn dom_wait_reader_discards_negative_sample_when_page_closes_during_identity_readback() {
        let mock = MockCdp::start(vec![Some(dom_wait_info("original")), Some(dom_wait_info("original")),
            Some(dom_wait_sample(false)), None]);
        let error = DomWaitReader::default().read(&direct_page_env(&mock),
            json!({"selector":"#fixture"}).as_object().unwrap(), Duration::from_secs(2)).unwrap_err();
        assert_eq!(error.code, "provider_unavailable");
        assert_eq!(error.payload["domPageIdentityPhase"], "after_read");
        assert_eq!(error.payload["domPageIdentityMatched"], Value::Null);
        assert_eq!(error.payload["found"], Value::Null);
        assert_eq!(error.payload["observationCompleted"], false);
        assert_eq!(mock.finish().len(), 4);
    }

    #[test]
    fn dom_wait_reader_rejects_query_changes_without_reading_or_reselecting() {
        let mock = MockCdp::start(vec![Some(dom_wait_info("original")), Some(dom_wait_info("original")),
            Some(dom_wait_sample(false)), Some(dom_wait_info("original"))]);
        let env = direct_page_env(&mock);
        let mut reader = DomWaitReader::default();
        reader.read(&env, json!({"selector":"#fixture"}).as_object().unwrap(), Duration::from_secs(2)).unwrap();
        let error = reader.read(&env, json!({"selector":"#other"}).as_object().unwrap(), Duration::from_secs(2)).unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert_eq!(error.payload["degradedReason"], "dom_wait_query_changed");
        assert_eq!(error.payload["liveReadAttempted"], false);
        assert_eq!(mock.finish().len(), 4);
    }

    #[test]
    fn dom_wait_reader_validates_queries_and_zero_budget_before_network() {
        let mock = MockCdp::start(vec![]);
        let env = direct_page_env(&mock);
        for query in [json!({}), json!({"pageId":"original"}), json!({"selector":" "}),
            json!({"selector":1}), json!({"selector":"#fixture", "extra":"x"}),
            json!({"text":"ready", "pageTitle":null})] {
            let error = DomWaitReader::default().read(&env, query.as_object().unwrap(), Duration::from_secs(2)).unwrap_err();
            assert_eq!(error.code, "validation_failed");
            assert_eq!(error.payload["domEvaluateAttempted"], false);
            assert_eq!(error.payload["liveReadAttempted"], false);
        }
        let error = DomWaitReader::default().read(&env, json!({"selector":"#fixture"}).as_object().unwrap(), Duration::ZERO).unwrap_err();
        assert_eq!(error.payload["degradedReason"], "dom_wait_deadline_exceeded");
        assert_eq!(error.payload["cdpRequestWriteAttempted"], false);
        assert!(mock.finish().is_empty());
    }

    #[test]
    fn dom_list_requeries_metadata_without_values_actions_or_direct_placeholder_binding() {
        let mut row = dom_list_row(1, ":root > :nth-child(2) > :nth-child(2)");
        row["value"] = json!("synthetic-private-list-value");
        row["text"] = json!("synthetic-private-list-label");
        row["resolve"] = json!({"targetId":"must-not-copy"});
        let mock = MockCdp::start(vec![Some(dom_list_sample(vec![row], 3, 3, 2, None))]);
        let out = dom_list(&direct_page_env(&mock), json!({
            "selector":"#form input", "text":"label", "role":"textbox", "offset":1, "timeoutMs":5000
        }).as_object().unwrap()).unwrap();
        assert_eq!(out["count"], 1);
        assert_eq!(out["offset"], 1);
        assert_eq!(out["limitedTo"], 20);
        assert_eq!(out["searchComplete"], true);
        assert_eq!(out["truncated"], false);
        assert_eq!(out["truncationReason"], Value::Null);
        assert!(!out.contains_key("nextOffset"));
        assert_eq!(out["pageIdentitySource"], "configured_endpoint");
        assert_eq!(out["effectiveTimeoutMs"], 2500);
        assert_eq!(out["identitySemantics"], "locator_requery");
        for key in ["targetStored", "dispatched", "verified", "captureAttempted", "captureProduced", "minimizedWakeAttempted"] {
            assert_eq!(out[key], false, "{key}");
        }
        let candidate = &out["candidates"][0];
        assert_eq!(candidate["index"], 1);
        assert_eq!(candidate["locatorKind"], "structural");
        assert_eq!(candidate["resolve"], json!({"kind":"dom", "query":{
            "selector":":root > :nth-child(2) > :nth-child(2)"
        }}));
        let serialized = serde_json::to_string(&out).unwrap();
        for omitted in ["synthetic-private-list-value", "synthetic-private-list-label", "must-not-copy", "targetId"] {
            assert!(!serialized.contains(omitted), "{omitted}");
        }
        let requests = mock.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["method"], "Runtime.evaluate");
        assert_eq!(requests[0]["params"]["returnByValue"], true);
        assert_eq!(requests[0]["params"]["silent"], true);
        let script = requests[0]["params"]["expression"].as_str().unwrap();
        for expected in ["document.querySelectorAll(sel || '*')", "examined < 2000", "candidates.length === 20",
            "if (index < 1)", "steps.length >= 128 - 1", "selector.length > 4096", "previousElementSibling"] {
            assert!(script.contains(expected), "{expected}");
        }
        for forbidden in ["Array.from", ".value", ".click(", ".focus(", "dispatchEvent", "captureScreenshot", "el.selected ="] {
            assert!(!script.contains(forbidden), "{forbidden}");
        }
    }

    #[test]
    fn dom_list_page_filters_bind_real_id_and_http_listing_never_reselects_a_different_page() {
        let response = dom_list_sample(vec![dom_list_row(0, ":root > :nth-child(2)")], 1, 1, 1, None);
        let mock = MockCdp::start(vec![Some(json!({"targetInfo":{
            "type":"page", "targetId":"ABC", "url":"https://fixture.test/form", "title":"Form"
        }})), Some(response.clone())]);
        let out = dom_list(&direct_page_env(&mock), json!({"selector":"input", "pageTitle":"Form"}).as_object().unwrap()).unwrap();
        assert_eq!(out["candidates"][0]["resolve"]["query"]["pageId"], "ABC");
        let requests = mock.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0]["method"], "Target.getTargetInfo");
        assert_eq!(requests[0]["params"], json!({}));

        let mock = MockCdp::start(vec![Some(response)]);
        let body = json!([
            {"type":"page", "id":"OTHER", "url":"https://other.test", "title":"Other", "webSocketDebuggerUrl":"ws://127.0.0.1:1/not-selected"},
            {"type":"page", "id":"ABC", "url":"https://fixture.test/form", "title":"Form", "webSocketDebuggerUrl":mock.target["wsUrl"]}
        ]).to_string();
        let crlf = String::from_utf8(vec![13, 10]).unwrap();
        let wire = format!("HTTP/1.1 200 OK{crlf}Content-Length: {}{crlf}{crlf}{}", body.len(), body).into_bytes();
        let (out, observed) = http_reply_fixture(vec![(Duration::ZERO, wire)], false, |url| {
            let mut env = RuntimeEnv::new();
            env.insert("WINDOWS_CONTROL_MCP_DOM_CDP_URL".into(), url.trim_end_matches("/json/list").to_owned());
            dom_list(&env, json!({"selector":"input", "pageId":"ABC", "pageTitle":"Form", "pageUrl":"fixture.test"}).as_object().unwrap()).unwrap()
        });
        assert_eq!(observed["requestLine"], "GET /json/list HTTP/1.1");
        assert_eq!(out["pageIdentitySource"], "page_id");
        assert_eq!(out["candidates"][0]["resolve"]["query"], json!({"selector":":root > :nth-child(2)","pageId":"ABC"}));
        assert_eq!(mock.finish().len(), 1);
    }

    #[test]
    fn dom_list_second_candidate_resolves_reads_and_acts_through_its_structural_locator() {
        let first = ":root > :nth-child(2) > :nth-child(1)";
        let second = ":root > :nth-child(2) > :nth-child(2)";
        let mock = MockCdp::start(vec![
            Some(dom_list_sample(vec![dom_list_row(0, first), dom_list_row(1, second)], 2, 2, 2, None)),
            Some(json!({"result":{"value":{"tagName":"INPUT"}}})),
            Some(dom_read_response(dom_read_sample("observed", true, json!("second field")))),
            Some(json!({"result":{"value":{"ok":true,"dispatched":true}}})),
        ]);
        let env = direct_page_env(&mock);
        let listed = dom_list(&env, json!({"selector":"input"}).as_object().unwrap()).unwrap();
        let query = listed["candidates"][1]["resolve"]["query"].as_object().unwrap();
        let resolved = dom_find(&env, query).unwrap();
        let target = resolved["target"].as_object().unwrap();
        let read = dom_read(target, true, false, false, 4096, 1000).unwrap();
        assert_eq!(read["values"], json!([{"text":"second field"}]));
        let action = dom_action(target, "click", None, None, 1).unwrap();
        assert_eq!(action["dispatched"], true);
        let requests = mock.finish();
        assert_eq!(requests.len(), 4);
        for request in &requests[1..] {
            assert_eq!(request["method"], "Runtime.evaluate");
            assert!(request["params"]["expression"].as_str().unwrap().contains(&format!("const sel = {}", json!(second))));
        }
    }

    #[test]
    fn dom_list_page_lookup_failure_stops_before_element_evaluation() {
        for (reply, code, reason) in [
            (None, "provider_unavailable", "dom_list_page_lookup_failed"),
            (Some(json!({"targetInfo":null})), "provider_unavailable", "dom_list_page_response_invalid"),
            (Some(json!({"targetInfo":{"type":"page","targetId":"ABC","url":"https://fixture.test","title":"Other"}})),
                "target_not_found", "dom_list_page_not_found"),
        ] {
            let mock = MockCdp::start(vec![reply]);
            let error = dom_list(&direct_page_env(&mock), json!({"selector":"input","pageTitle":"Form"}).as_object().unwrap()).unwrap_err();
            assert_eq!(error.code, code);
            assert_eq!(error.payload["degradedReason"], reason);
            assert_eq!(error.payload["domPageMatched"], false);
            assert_eq!(error.payload["domEvaluateAttempted"], false);
            assert_eq!(mock.finish().len(), 1);
        }
    }

    #[test]
    fn dom_list_pagination_distinguishes_confirmed_extra_match_scan_cap_and_completed_scan() {
        for (rows, examined, total, matched, reason, offset, limit, next) in [
            (vec![dom_list_row(0, ":root")], 3, 10, 2, Some("result_limit"), 0, 1, Some(1)),
            (vec![dom_list_row(1998, ":root")], 2000, 3000, 1999, Some("scan_limit"), 1998, 1, None),
            (vec![dom_list_row(1998, ":root")], 2000, 2000, 2000, Some("result_limit"), 1998, 1, Some(1999)),
            (vec![], 2000, 3000, 0, Some("scan_limit"), 0, 20, None),
            (vec![], 0, 0, 0, None, 0, 20, None),
            (vec![], 4, 4, 2, None, 3, 20, None),
            (vec![dom_list_row(1998, ":root"), dom_list_row(1999, ":root > :nth-child(1)")], 2000, 2000, 2000, None, 1998, 50, None),
            (vec![dom_list_row(1999, ":root")], 2000, 2000, 2000, None, 1999, 1, None),
        ] {
            let mock = MockCdp::start(vec![Some(dom_list_sample(rows, examined, total, matched, reason))]);
            let out = dom_list(&direct_page_env(&mock), json!({"selector":"input","offset":offset,"limit":limit}).as_object().unwrap()).unwrap();
            assert_eq!(out.get("nextOffset"), next.map(|value| json!(value)).as_ref());
            assert_eq!(out["searchComplete"], reason.is_none());
            assert_eq!(out["truncationReason"], json!(reason));
            assert_eq!(out["observationCompleted"], true);
            assert_eq!(mock.finish().len(), 1);
        }
    }

    #[test]
    fn dom_list_locator_limits_never_return_truncated_or_unvalidated_selectors() {
        let too_deep = format!(":root{}", " > :nth-child(1)".repeat(128));
        let too_long = format!(":root{}", " > :nth-child(1234567890123456789)".repeat(128));
        let mut rows = vec![dom_list_row(0, &too_deep), dom_list_row(1, &too_long)];
        for reason in ["depth_limit", "selector_length_limit", "detached_target"] {
            let mut row = dom_list_row(rows.len(), ":root");
            row["selector"] = Value::Null;
            row["locatorUnavailableReason"] = json!(reason);
            rows.push(row);
        }
        let mock = MockCdp::start(vec![Some(dom_list_sample(rows, 5, 5, 5, None))]);
        let out = dom_list(&direct_page_env(&mock), json!({"selector":"input"}).as_object().unwrap()).unwrap();
        for (index, reason) in ["depth_limit", "selector_length_limit", "depth_limit", "selector_length_limit", "detached_target"].iter().enumerate() {
            assert_eq!(out["candidates"][index]["resolve"], Value::Null);
            assert_eq!(out["candidates"][index]["locatorUnavailableReason"], *reason);
        }
        assert_eq!(mock.finish().len(), 1);
        assert_eq!(dom_list_structural_locator(":root"), Ok(None));
        assert_eq!(dom_list_structural_locator(&format!(":root{}", " > :nth-child(1)".repeat(127))), Ok(None));
        for selector in ["input", ":root > :nth-child(0)", ":root > :nth-child(01)", ":root > :nth-child()", ":root > input"] {
            assert!(dom_list_structural_locator(selector).is_err(), "{selector}");
        }
    }

    #[test]
    fn dom_list_invalid_responses_and_transport_failures_return_stable_content_free_errors() {
        let valid = dom_list_sample(vec![dom_list_row(0, ":root")], 1, 1, 1, None);
        let mut invalid_index = valid.clone();
        invalid_index["result"]["value"]["candidates"][0]["index"] = json!(1);
        let mut invalid_metadata = valid.clone();
        invalid_metadata["result"]["value"]["candidates"][0]["isEnabled"] = json!("synthetic-private-list-value");
        let mut invalid_selector = valid.clone();
        invalid_selector["result"]["value"]["candidates"][0]["selector"] = json!("synthetic-private-list-value");
        let mut invalid_subtype = valid.clone();
        invalid_subtype["result"]["subtype"] = json!("array");
        let invalid_extra = dom_list_sample(vec![dom_list_row(0, ":root")], 1, 2, 1, Some("result_limit"));
        let invalid_scan = dom_list_sample(vec![], 1, 2, 0, Some("scan_limit"));
        for (response, reason) in [
            (None, "dom_list_transport_failed"),
            (Some(json!({"exceptionDetails":{"text":"synthetic-private-list-value"}})), "dom_list_script_exception"),
            (Some(json!({"result":{"type":"object","value":null}})), "dom_list_response_invalid"),
            (Some(json!({"result":{"type":"object","value":[]}})), "dom_list_response_invalid"),
            (Some(invalid_index), "dom_list_response_invalid"), (Some(invalid_metadata), "dom_list_response_invalid"),
            (Some(invalid_selector), "dom_list_response_invalid"), (Some(invalid_subtype), "dom_list_response_invalid"),
            (Some(invalid_extra), "dom_list_response_invalid"), (Some(invalid_scan), "dom_list_response_invalid"),
        ] {
            let mock = MockCdp::start(vec![response]);
            let error = dom_list(&direct_page_env(&mock), json!({"selector":"input"}).as_object().unwrap()).unwrap_err();
            assert_eq!(error.payload["degradedReason"], reason);
            assert_eq!(error.payload["observationCompleted"], false);
            assert!(!serde_json::to_string(&error.payload).unwrap().contains("synthetic-private-list-value"));
            assert!(!error.message.contains("synthetic-private-list-value"));
            assert!(!error.payload.contains_key("candidates"));
            assert_eq!(mock.finish().len(), 1);
        }
    }

    #[test]
    fn dom_list_validates_before_network_and_final_deadline_discards_candidates() {
        let mock = MockCdp::start(vec![None]);
        for query in [json!({}), json!({"selector":"  "}), json!({"selector":false}),
            json!({"selector":"input","offset":-1}), json!({"selector":"input","offset":2000}),
            json!({"selector":"input","limit":0}), json!({"selector":"input","limit":51}),
            json!({"selector":"input","timeoutMs":49}), json!({"selector":"input","timeoutMs":5001}),
            json!({"selector":"input","offset":0.5}), json!({"selector":"input","unknown":true})] {
            let error = dom_list(&direct_page_env(&mock), query.as_object().unwrap()).unwrap_err();
            assert_eq!(error.code, "validation_failed");
            assert_eq!(error.payload["liveReadAttempted"], false);
            assert_eq!(error.payload["cdpRequestWriteAttempted"], false);
        }
        assert!(mock.finish().is_empty());
        let out = json!({"candidates":[{"resolve":{"query":{"selector":"synthetic-private-selector"}}}],
            "count":1,"nextOffset":1,"searchComplete":true,"observationCompleted":false}).as_object().cloned().unwrap();
        let error = dom_list_complete(out, CdpDeadline::new(Duration::ZERO)).unwrap_err();
        assert_eq!(error.payload["degradedReason"], "dom_list_deadline_exceeded");
        assert_eq!(error.payload["observationCompleted"], false);
        assert_eq!(error.payload["searchComplete"], false);
        assert!(!error.payload.contains_key("candidates"));
        assert!(!error.payload.contains_key("nextOffset"));
        assert!(!serde_json::to_string(&error.payload).unwrap().contains("synthetic-private-selector"));
    }

    fn dom_read_sample(observation: &str, attempted: bool, value: Value) -> Value {
        json!({
            "found": true, "isEnabled": true, "isReadOnly": false,
            "isSelected": null, "toggleState": null, "expansionState": null,
            "valueObservation": observation, "valueReadAttempted": attempted, "value": value
        })
    }

    fn dom_read_response(sample: Value) -> Value {
        json!({"result": {"type": "object", "value": sample}})
    }

    #[test]
    fn dom_read_expansion_state_accepts_only_bounded_live_states_without_actions() {
        for state in [Value::Null, json!("expanded"), json!("collapsed")] {
            let mut sample = dom_read_sample("not_requested", false, Value::Null);
            sample["expansionState"] = state.clone();
            let mock = MockCdp::start(vec![Some(dom_read_response(sample))]);
            let out = dom_read(&mock.target, false, false, false, 4096, 1000).unwrap();
            assert_eq!(out["expansionState"], state);
            assert_eq!(out["dispatched"], false);
            assert_eq!(out["verified"], false);
            let requests = mock.finish();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0]["method"], "Runtime.evaluate");
            let script = requests[0]["params"]["expression"].as_str().unwrap();
            for expected in ["el instanceof HTMLDetailsElement", "el.open ? 'expanded' : 'collapsed'",
                "el instanceof HTMLElement", "el.getAttribute('aria-expanded')", "ariaExpanded === 'true'", "ariaExpanded === 'false'"] {
                assert!(script.contains(expected), "{expected}");
            }
            for forbidden in [".click(", ".focus(", ".scrollIntoView(", "dispatchEvent",
                ".setAttribute(", "el.open =", ".toggleAttribute(", "Input."] {
                assert!(!script.contains(forbidden), "{forbidden}");
            }
        }
        for invalid in [json!(true), json!(1), json!([]), json!({}), json!("leafNode"),
            json!("partiallyExpanded"), json!("Expanded"), json!("synthetic-private-expanded")] {
            let mut sample = dom_read_sample("observed", true, json!("synthetic-private-value"));
            sample["expansionState"] = invalid;
            let mock = MockCdp::start(vec![Some(dom_read_response(sample))]);
            let error = dom_read(&mock.target, true, false, false, 4096, 1000).unwrap_err();
            assert_eq!(error.payload["degradedReason"], "dom_read_response_invalid");
            assert!(!error.payload.contains_key("expansionState"));
            assert!(!error.payload.contains_key("values"));
            assert!(!serde_json::to_string(&error.payload).unwrap().contains("synthetic-private"));
            assert_eq!(mock.finish().len(), 1);
        }
        let mut missing = dom_read_sample("not_requested", false, Value::Null);
        missing.as_object_mut().unwrap().remove("expansionState");
        let mock = MockCdp::start(vec![Some(dom_read_response(missing))]);
        let error = dom_read(&mock.target, false, false, false, 4096, 1000).unwrap_err();
        assert_eq!(error.payload["degradedReason"], "dom_read_response_invalid");
        assert!(!error.payload.contains_key("expansionState"));
        assert_eq!(mock.finish().len(), 1);
    }

    fn dom_scroll_sample(observation: &str, attempted: bool, scroll: Value) -> Value {
        let mut sample = dom_read_sample("not_requested", false, Value::Null);
        sample.as_object_mut().unwrap().extend(json!({
            "scrollObservation":observation, "scrollReadAttempted":attempted, "scroll":scroll
        }).as_object().unwrap().clone());
        sample
    }

    fn dom_scroll_metrics() -> Value {
        json!({"scrollLeft":-17.375,"scrollTop":63.125,"scrollWidth":8192,"scrollHeight":4096,
            "clientWidth":300,"clientHeight":150})
    }

    #[test]
    fn dom_read_scroll_preserves_raw_css_metrics_without_input_or_derived_endpoints() {
        for metrics in [dom_scroll_metrics(), json!({"scrollLeft":0,"scrollTop":0,"scrollWidth":0,
            "scrollHeight":0,"clientWidth":0,"clientHeight":0})] {
            let mut page_metrics = metrics.clone();
            page_metrics["privatePageField"] = json!("synthetic-private-scroll");
            let mock = MockCdp::start(vec![Some(dom_read_response(dom_scroll_sample("observed",true,page_metrics)))]);
            let out = dom_read(&mock.target,false,false,true,4096,1000).unwrap();
            let mut expected = metrics;
            expected["unit"] = json!("css_px");
            expected["scope"] = json!("resolved_element");
            assert_eq!(out["scrollValues"],json!([expected]));
            assert_eq!(out["scrollObservation"],"observed");
            assert_eq!(out["scrollReadAttempted"],true);
            assert!(!serde_json::to_string(&out).unwrap().contains("synthetic-private-scroll"));
            let requests = mock.finish();
            assert_eq!(requests.len(),1);
            assert_eq!(requests[0]["method"],"Runtime.evaluate");
            let script = requests[0]["params"]["expression"].as_str().unwrap();
            for forbidden in [".scrollBy(",".scrollTo(",".scrollIntoView(",".focus(","dispatchEvent","Input."] {
                assert!(!script.contains(forbidden),"{forbidden}");
            }
            for expected in ["el.scrollLeft","el.scrollTop","el.clientHeight","document.documentElement","el.isContentEditable"] {
                assert!(script.contains(expected),"{expected}");
            }
        }
        for (status,attempted,include) in [("unsupported_control",false,true),("no_layout_box",true,true),
            ("read_failed",true,true),("not_requested",false,false)] {
            let mock = MockCdp::start(vec![Some(dom_read_response(dom_scroll_sample(status,attempted,Value::Null)))]);
            let out = dom_read(&mock.target,false,false,include,4096,1000).unwrap();
            assert_eq!(out["scrollObservation"],status);
            assert_eq!(out["scrollReadAttempted"],attempted);
            assert!(!out.contains_key("scrollValues"));
            assert_eq!(mock.finish().len(),1);
        }
    }

    #[test]
    fn dom_read_scroll_rejects_invalid_or_failed_samples_without_partial_metrics() {
        let valid = dom_scroll_sample("observed",true,dom_scroll_metrics());
        let mut cases = vec![(false,Some(dom_read_response(valid.clone())))];
        for patch in [json!({"scrollReadAttempted":false}),json!({"scrollObservation":"read_failed"}),
            json!({"scroll":null}),json!({"scrollObservation":"not_requested"})] {
            let mut invalid = valid.clone();
            invalid.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
            cases.push((true,Some(dom_read_response(invalid))));
        }
        for field in ["scrollLeft","scrollTop","scrollWidth","scrollHeight","clientWidth","clientHeight"] {
            for value in [Value::Null,json!("63.125"),json!(true)] {
                let mut invalid = valid.clone();
                invalid["scroll"][field] = value;
                cases.push((true,Some(dom_read_response(invalid))));
            }
            let mut missing = valid.clone();
            missing["scroll"].as_object_mut().unwrap().remove(field);
            cases.push((true,Some(dom_read_response(missing))));
        }
        for field in ["scrollWidth","scrollHeight","clientWidth","clientHeight"] {
            let mut invalid = valid.clone();
            invalid["scroll"][field] = json!(-1);
            cases.push((true,Some(dom_read_response(invalid))));
        }
        for (status,attempted) in [("unsupported_control",true),("no_layout_box",false),
            ("read_failed",false),("not_requested",false)] {
            cases.push((true,Some(dom_read_response(dom_scroll_sample(status,attempted,Value::Null)))));
        }
        cases.extend([(true,None),(true,Some(json!({"exceptionDetails":{"text":"synthetic-private-scroll"}}))),
            (true,Some(dom_read_response(json!({"found":false,"scroll":dom_scroll_metrics()})))),
            (true,Some(dom_read_response(dom_read_sample("not_requested",false,Value::Null))))]);
        for (include,response) in cases {
            let mock = MockCdp::start(vec![response]);
            let error = dom_read(&mock.target,false,false,include,4096,1000).unwrap_err();
            assert_eq!(error.payload["observationCompleted"],false);
            assert!(!error.payload.contains_key("scrollValues"));
            let encoded = serde_json::to_string(&error.payload).unwrap();
            assert!(!encoded.contains("63.125") && !encoded.contains("synthetic-private-scroll"));
            assert!(!error.message.contains("synthetic-private-scroll"));
            assert_eq!(mock.finish().len(),1);
        }
        let mut out = dom_read_evidence(false,false,1000);
        attach_dom_read_scroll(&mut out,valid.as_object().unwrap(),true).unwrap();
        let error = dom_read_complete(out,CdpDeadline::new(Duration::ZERO)).unwrap_err();
        assert_eq!(error.payload["scrollObservation"],"unavailable");
        assert!(!error.payload.contains_key("scrollValues"));
        assert!(!serde_json::to_string(&error.payload).unwrap().contains("63.125"));
    }

    fn dom_text_sample(text: &str, truncated: bool) -> Value {
        let mut sample = dom_read_sample("not_requested", false, Value::Null);
        sample.as_object_mut().unwrap().extend(json!({
            "textObservation":"observed", "textReadAttempted":true, "text":text,
            "textReturnedChars":text.chars().count(), "textTruncated":truncated,
            "textScanComplete":!truncated, "textExaminedNodes":5
        }).as_object().unwrap().clone());
        sample
    }

    #[test]
    fn dom_read_text_validates_unicode_bounds_and_filtered_scan_protocol() {
        for (text, limit, truncated) in [("", 1, false), ("a\n中🙂", 4, false),
            ("a🙂", 2, true), ("  ", 2, false)] {
            let mock = MockCdp::start(vec![Some(dom_read_response(dom_text_sample(text, truncated)))]);
            let out = dom_read(&mock.target, false, true, false, limit, 1000).unwrap();
            assert_eq!(out["texts"], json!([{"text":text}]));
            assert_eq!(out["textReturnedChars"], text.chars().count());
            assert_eq!(out["textTruncated"], truncated);
            assert_eq!(out["textScanComplete"], !truncated);
            assert_eq!(out["textReadMethod"], "filtered_dom_text_nodes");
            assert_eq!(out["textNodeLimit"], 2048);
            assert_eq!(out["textDepthLimit"], 64);
            assert!(!out.contains_key("text"));
            let requests = mock.finish();
            let script = requests[0]["params"]["expression"].as_str().unwrap();
            let text_script = &script[script.find("const readText").unwrap()..];
            for expected in ["if (true)", "const readText", "sample.textExaminedNodes >= 2048",
                "ancestorDepth++ >= 64", "depth > 64", "node.nodeValue", "getComputedStyle(node)",
                "node.isContentEditable", "el.getRootNode() !== document", "for (const character of value)"] {
                assert!(script.contains(expected), "{expected}");
            }
            for forbidden in ["el.innerText", "el.textContent", "cloneNode", "Array.from(value)",
                "createTreeWalker", "shadowRoot", ".focus(", "dispatchEvent"] {
                assert!(!text_script.contains(forbidden), "{forbidden}");
            }
        }
        for (status, attempted, complete) in [
            ("hidden_control", false, Value::Null), ("unsupported_control", false, Value::Null),
            ("incomplete", false, json!(false)), ("incomplete", true, json!(false)),
        ] {
            let mut sample = dom_text_sample("", false);
            sample["textObservation"] = json!(status);
            sample["textReadAttempted"] = json!(attempted);
            sample["textScanComplete"] = complete;
            for key in ["text", "textReturnedChars", "textTruncated"] { sample[key] = Value::Null; }
            let mock = MockCdp::start(vec![Some(dom_read_response(sample))]);
            let out = dom_read(&mock.target, false, true, false, 20, 1000).unwrap();
            assert_eq!(out["textObservation"], status);
            assert!(!out.contains_key("texts"));
            assert_eq!(mock.finish().len(), 1);
        }
    }

    #[test]
    fn dom_read_text_rejects_unsolicited_inconsistent_and_failed_samples_without_content() {
        let private = "synthetic-private-dom-text🙂";
        let sample = dom_text_sample(private, false);
        let mut cases = vec![(false, Some(dom_read_response(sample.clone())))];
        for patch in [json!({"textReadAttempted":false}), json!({"textReturnedChars":1}),
            json!({"textTruncated":true}), json!({"textScanComplete":false}),
            json!({"textExaminedNodes":2049}), json!({"textExaminedNodes":0}), json!({"textObservation":"incomplete"}),
            json!({"textObservation":"hidden_control"}), json!({"text":null})] {
            let mut invalid = sample.clone();
            invalid.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
            cases.push((true, Some(dom_read_response(invalid))));
        }
        cases.extend([
            (true, Some(dom_read_response(dom_read_sample("not_requested", false, Value::Null)))),
            (true, Some(json!({"exceptionDetails":{"text":private}}))),
            (true, Some(dom_read_response(json!({"found":false,"text":private})))),
            (true, None),
        ]);
        for (include_text, response) in cases {
            let mock = MockCdp::start(vec![response]);
            let error = dom_read(&mock.target, false, include_text, false, 100, 1000).unwrap_err();
            assert_eq!(error.payload["observationCompleted"], false);
            assert_eq!(error.payload["dispatched"], false);
            assert!(!serde_json::to_string(&error.payload).unwrap().contains(private));
            assert!(!error.message.contains(private));
            assert!(!error.payload.contains_key("texts"));
            assert_eq!(mock.finish().len(), 1);
        }
        let mock = MockCdp::start(vec![Some(dom_read_response(dom_text_sample(private, false)))]);
        let error = dom_read(&mock.target, false, true, false, 1, 1000).unwrap_err();
        assert_eq!(error.payload["degradedReason"], "dom_read_response_invalid");
        assert!(!serde_json::to_string(&error.payload).unwrap().contains(private));
        assert_eq!(mock.finish().len(), 1);

        let mut out = dom_read_evidence(false, true, 1000);
        out.insert("texts".into(), json!([{"text":private}]));
        for key in ["textObservation", "textReadAttempted", "textReturnedChars", "textTruncated", "textScanComplete", "textExaminedNodes"] {
            out.insert(key.into(), sample[key].clone());
        }
        let error = dom_read_complete(out, CdpDeadline::new(Duration::ZERO)).unwrap_err();
        assert_eq!(error.payload["textObservation"], "unavailable");
        for key in ["texts", "textReturnedChars", "textTruncated", "textScanComplete", "textExaminedNodes"] {
            assert!(!error.payload.contains_key(key), "{key}");
        }
        assert!(!serde_json::to_string(&error.payload).unwrap().contains(private));
    }

    #[test]
    fn dom_read_expired_final_deadline_discards_sampled_values_without_sleeping() {
        let private_value = "synthetic-private-dom-value🙂";
        let mut out = dom_read_evidence(true, false, 1000);
        out.insert("liveReadAttempted".into(), json!(true));
        out.insert("targetRequeryAttempted".into(), json!(true));
        out.insert("valueReadAttempted".into(), json!(true));
        out.insert("valueObservation".into(), json!("observed"));
        out.insert("values".into(), json!([{"text":private_value}]));
        out.insert("valueLength".into(), json!(private_value.chars().count()));
        out.insert("valueTruncated".into(), json!(false));
        out.insert("isEnabled".into(), json!(true));
        out.insert("isReadOnly".into(), json!(false));
        out.insert("isSelected".into(), json!(true));
        out.insert("toggleState".into(), json!("on"));
        out.insert("expansionState".into(), json!("expanded"));
        let error = dom_read_complete(out, CdpDeadline::new(Duration::ZERO)).unwrap_err();
        assert_eq!(error.code, "provider_unavailable");
        assert_eq!(error.payload["degradedReason"], "dom_read_deadline_exceeded");
        assert_eq!(error.payload["cdpCallDeadlineExceeded"], true);
        assert_eq!(error.payload["observationCompleted"], false);
        assert_eq!(error.payload["observationStatus"], "unavailable");
        assert_eq!(error.payload["valueReadAttempted"], true);
        assert_eq!(error.payload["valueObservation"], "unavailable");
        for key in ["values", "valueLength", "valueTruncated", "isEnabled", "isReadOnly",
            "isSelected", "toggleState", "isOffscreen", "expansionState"] {
            assert!(!error.payload.contains_key(key), "{key}");
        }
        assert!(!serde_json::to_string(&error.payload).unwrap().contains(private_value));
        assert!(!error.message.contains(private_value));
    }

    #[test]
    fn dom_read_requeries_the_original_locator_without_actions_or_cached_state() {
        let mut changed = dom_read_sample("not_requested", false, Value::Null);
        changed["isEnabled"] = json!(false);
        changed["isSelected"] = json!(true);
        changed["toggleState"] = json!("indeterminate");
        let mock = MockCdp::start(vec![
            Some(dom_read_response(dom_read_sample("not_requested", false, Value::Null))),
            Some(dom_read_response(changed)),
        ]);
        let mut target = mock.target.clone();
        target.insert("selector".into(), json!("#fixture input"));
        target.insert("text".into(), json!("specific label"));
        target.insert("role".into(), json!("textbox"));
        target.insert("isEnabled".into(), json!("cached state must not be used"));
        let before = target.clone();
        let first = dom_read(&target, false, false, false, 4096, 5000).unwrap();
        let second = dom_read(&target, false, false, false, 4096, 5000).unwrap();
        assert_eq!(target, before);
        assert_eq!(first["isEnabled"], true);
        assert_eq!(second["isEnabled"], false);
        assert_eq!(second["isSelected"], true);
        assert_eq!(second["toggleState"], "indeterminate");
        for out in [&first, &second] {
            for key in ["liveReadAttempted", "targetRequeryAttempted", "observationCompleted", "cdpRequestWriteAttempted"] {
                assert_eq!(out[key], true, "{key}");
            }
            for key in ["dispatched", "verified", "valueReadAttempted", "minimizedWakeAttempted", "minimizedWakeApplied"] {
                assert_eq!(out[key], false, "{key}");
            }
            assert_eq!(out["provider"], "dom");
            assert_eq!(out["route"], "dom-script");
            assert_eq!(out["identitySemantics"], "locator_requery");
            assert_eq!(out["observationStatus"], "observed");
            assert_eq!(out["valueObservation"], "not_requested");
            assert_eq!(out["requestedTimeoutMs"], 5000);
            assert_eq!(out["effectiveTimeoutMs"], 2500);
            assert_eq!(out["timeoutScope"], "cdp_transport");
            assert_eq!(out["isOffscreen"], Value::Null);
            assert_eq!(out["expansionState"], Value::Null);
            assert!(!out.contains_key("values"));
        }
        let requests = mock.finish();
        assert_eq!(requests.len(), 2);
        for request in requests {
            assert_eq!(request["method"], "Runtime.evaluate");
            let params = request["params"].as_object().unwrap();
            assert_eq!(params.len(), 3);
            assert_eq!(params["returnByValue"], true);
            assert_eq!(params["silent"], true);
            let expression = params["expression"].as_str().unwrap();
            for expected in ["const sel = \"#fixture input\"", "const txt = \"specific label\"", "const role = \"textbox\"",
                "document.querySelectorAll(sel)", "el.isConnected", "el.ownerDocument !== document",
                "el.matches(':disabled')", "el.matches(':enabled')", "HTMLOptionElement", "el.indeterminate",
                "el.type === 'text'", "['', 'on', 'off'].includes(el.autocomplete)", "if (false)"] {
                assert!(expression.contains(expected), "{expected}");
            }
            for forbidden in [".click(", ".focus(", "dispatchEvent", "el.value =", "el.selected =", "el.checked =", ".scrollBy(", "captureScreenshot", "cached state must not be used"] {
                assert!(!expression.contains(forbidden), "{forbidden}");
            }
        }
    }

    #[test]
    fn dom_read_values_are_opt_in_empty_valid_and_bounded_by_rust_unicode_scalars() {
        for (value, limit, expected, length, truncated) in [
            ("", 1, "", 0, false),
            ("  ", 2, "  ", 2, false),
            ("A🙂中e\u{301}Z", 3, "A🙂中", 6, true),
            ("🙂", 1, "🙂", 1, false),
        ] {
            let mut sample = dom_read_sample("observed", true, json!(value));
            sample["unexpectedLabel"] = json!("synthetic-private-label");
            sample["target"] = json!({"text":"synthetic-private-label"});
            let mock = MockCdp::start(vec![Some(dom_read_response(sample))]);
            let out = dom_read(&mock.target, true, false, false, limit, 1000).unwrap();
            assert_eq!(out["values"], json!([{"text": expected}]));
            assert_eq!(out["valueObservation"], "observed");
            assert_eq!(out["valueReadAttempted"], true);
            assert_eq!(out["valueLength"], length);
            assert_eq!(out["valueTruncated"], truncated);
            assert!(!out.contains_key("value"));
            assert!(!serde_json::to_string(&out).unwrap().contains("synthetic-private-label"));
            assert_eq!(mock.finish().len(), 1);
        }
        for reason in ["unsupported_control", "protected_control"] {
            let mock = MockCdp::start(vec![Some(dom_read_response(dom_read_sample(reason, false, Value::Null)))]);
            let out = dom_read(&mock.target, true, false, false, 4096, 1000).unwrap();
            assert_eq!(out["valueObservation"], reason);
            assert_eq!(out["valueReadAttempted"], false);
            assert_eq!(out["valueLength"], Value::Null);
            assert_eq!(out["valueTruncated"], Value::Null);
            assert!(!out.contains_key("values"));
            assert_eq!(mock.finish().len(), 1);
        }
        let maximum = "🙂".repeat(16385);
        let mock = MockCdp::start(vec![Some(dom_read_response(dom_read_sample("observed", true, json!(maximum))))]);
        let out = dom_read(&mock.target, true, false, false, 16384, 5000).unwrap();
        assert_eq!(out["values"][0]["text"].as_str().unwrap().chars().count(), 16384);
        assert_eq!(out["valueLength"], 16385);
        assert_eq!(out["valueTruncated"], true);
        assert_eq!(out["effectiveTimeoutMs"], 2500);
        assert_eq!(mock.finish().len(), 1);
    }

    #[test]
    fn dom_read_rejects_missing_malformed_exception_and_disconnect_without_page_text() {
        let mut missing_state = dom_read_sample("observed", true, json!("synthetic-private-value"));
        missing_state.as_object_mut().unwrap().remove("isEnabled");
        let mut invalid_toggle = dom_read_sample("observed", true, json!("synthetic-private-value"));
        invalid_toggle["toggleState"] = json!("synthetic-private-value");
        let cases = [
            (Some(dom_read_response(json!({"found":false, "value":"synthetic-private-value"}))), "stale_target", "dom_read_target_missing"),
            (Some(json!({"exceptionDetails":{"text":"synthetic-private-value"}})), "provider_unavailable", "dom_read_script_exception"),
            (None, "provider_unavailable", "dom_read_transport_failed"),
            (Some(json!({"result":{"type":"undefined"}})), "provider_unavailable", "dom_read_response_invalid"),
            (Some(dom_read_response(Value::Null)), "provider_unavailable", "dom_read_response_invalid"),
            (Some(dom_read_response(json!([]))), "provider_unavailable", "dom_read_response_invalid"),
            (Some(json!({"result":{"type":"object","subtype":"null",
                "value":dom_read_sample("observed", true, json!("synthetic-private-value"))}})),
                "provider_unavailable", "dom_read_response_invalid"),
            (Some(json!({"result":{"type":"object","subtype":"array",
                "value":dom_read_sample("observed", true, json!("synthetic-private-value"))}})),
                "provider_unavailable", "dom_read_response_invalid"),
            (Some(dom_read_response(missing_state)), "provider_unavailable", "dom_read_response_invalid"),
            (Some(dom_read_response(invalid_toggle)), "provider_unavailable", "dom_read_response_invalid"),
            (Some(dom_read_response(dom_read_sample("observed", true, Value::Null))), "provider_unavailable", "dom_read_response_invalid"),
            (Some(dom_read_response(dom_read_sample("read_failed", true, Value::Null))), "provider_unavailable", "dom_read_value_failed"),
            (Some(dom_read_response(dom_read_sample("synthetic-private-value", false, Value::Null))), "provider_unavailable", "dom_read_response_invalid"),
        ];
        for (response, code, reason) in cases {
            let mock = MockCdp::start(vec![response]);
            let error = dom_read(&mock.target, true, false, false, 4096, 1000).unwrap_err();
            assert_eq!(error.code, code);
            assert_eq!(error.payload["degradedReason"], reason);
            assert_eq!(error.payload["observationCompleted"], false);
            assert_eq!(error.payload["dispatched"], false);
            assert_eq!(error.payload["verified"], false);
            assert!(!error.message.contains("synthetic-private-value"));
            assert!(!serde_json::to_string(&error.payload).unwrap().contains("synthetic-private-value"));
            assert_eq!(mock.finish().len(), 1);
        }
        let mock = MockCdp::start_raw(vec![Some(json!({
            "id":1, "error": {"message":"synthetic-private-value"}
        }))]);
        let error = dom_read(&mock.target, true, false, false, 4096, 1000).unwrap_err();
        assert_eq!(error.payload["degradedReason"], "dom_read_transport_failed");
        assert!(!serde_json::to_string(&error.payload).unwrap().contains("synthetic-private-value"));
        assert!(!error.message.contains("synthetic-private-value"));
        assert_eq!(mock.finish().len(), 1);
    }

    #[test]
    fn dom_read_rejects_unrequested_or_inconsistent_values_without_exposing_them() {
        for (include_value, sample) in [
            (false, dom_read_sample("observed", true, json!("synthetic-private-value"))),
            (false, dom_read_sample("not_requested", false, json!("synthetic-private-value"))),
            (true, dom_read_sample("protected_control", false, json!("synthetic-private-value"))),
            (true, dom_read_sample("observed", false, json!("synthetic-private-value"))),
        ] {
            let mock = MockCdp::start(vec![Some(dom_read_response(sample))]);
            let error = dom_read(&mock.target, include_value, false, false, 4096, 1000).unwrap_err();
            assert_eq!(error.payload["degradedReason"], "dom_read_response_invalid");
            assert!(!serde_json::to_string(&error.payload).unwrap().contains("synthetic-private-value"));
            assert_eq!(mock.finish().len(), 1);
        }
    }

    #[test]
    fn dom_read_validates_limits_and_stored_locator_before_transport() {
        let mock = MockCdp::start(vec![None]);
        for (limit, timeout) in [(0, 1000), (16385, 1000), (1, 49), (1, 5001)] {
            let error = dom_read(&mock.target, false, false, false, limit, timeout).unwrap_err();
            assert_eq!(error.code, "validation_failed");
            assert_eq!(error.payload["degradedReason"], "dom_read_limits_invalid");
            assert_eq!(error.payload["liveReadAttempted"], false);
        }
        for target in [
            json!({}),
            json!({"wsUrl":mock.target["wsUrl"]}),
            json!({"wsUrl":mock.target["wsUrl"],"selector":null}),
            json!({"wsUrl":mock.target["wsUrl"],"selector":"#fixture","role":false}),
            json!({"wsUrl":"http://127.0.0.1:9222","selector":"#fixture"}),
        ] {
            let error = dom_read(target.as_object().unwrap(), false, false, false, 4096, 1000).unwrap_err();
            assert_eq!(error.code, "validation_failed");
            for key in ["liveReadAttempted", "targetRequeryAttempted", "cdpRequestWriteAttempted", "observationCompleted", "valueReadAttempted"] {
                assert_eq!(error.payload[key], false, "{key}");
            }
        }
        assert!(mock.finish().is_empty());
    }

    fn screenshot_png_fixture() -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[255, 0, 0, 255, 0, 255, 0, 255]).unwrap();
            writer.finish().unwrap();
        }
        bytes
    }

    #[test]
    fn dom_screenshot_memory_returns_validated_png_without_file_output() {
        let png = screenshot_png_fixture();
        let mock = MockCdp::start(vec![Some(json!({"data":BASE64_STANDARD.encode(&png)}))]);
        let (metadata, bytes) = dom_screenshot_in_memory(&mock.target).unwrap();
        let requests = mock.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["method"], "Page.captureScreenshot");
        assert_eq!(requests[0]["params"], json!({"format":"png"}));
        assert_eq!(bytes, png);
        assert_eq!(metadata["fileSaved"], false);
        assert_eq!(metadata["pngSource"], "memory");
        assert_eq!(metadata["bytes"], png.len());
        assert_eq!(metadata["pngSha256"], format!("{:x}", Sha256::digest(&png)));
        assert_eq!(metadata["width"], 2);
        assert_eq!(metadata["height"], 1);
        assert_eq!(metadata["pngValidationCompleted"], true);
        assert_eq!(metadata["captureReliable"], true);
        assert_eq!(metadata["captureOutputCompleted"], true);
        assert_eq!(metadata["captureStage"], "complete");
        assert!(!metadata.contains_key("path"));
        assert!(!metadata.contains_key("pngBase64"));
        for key in ["captureOutputDirectoryAttempted", "captureOutputDirectoryCompleted", "captureOutputWriteAttempted"] {
            assert_eq!(metadata[key], false, "{key}");
        }
        // The same validation path accepts an exact encoded-byte budget.
        let mock = MockCdp::start(vec![Some(json!({"data":BASE64_STANDARD.encode(&png)}))]);
        let (_, bounded_bytes) = dom_screenshot_capture(&mock.target, None,
            super::super::vision::MAX_PNG_DECODED_PLANE_BYTES, Some(png.len())).unwrap();
        assert_eq!(bounded_bytes, png);
        assert_eq!(mock.finish().len(), 1);
    }

    #[test]
    fn dom_screenshot_memory_rejects_invalid_png_without_filesystem_output() {
        let png = screenshot_png_fixture();
        for (response, stage, decoded) in [
            (json!({}), "png_response", false),
            (json!({"data":"!"}), "png_base64_decode", false),
            (json!({"data":BASE64_STANDARD.encode(b"not a PNG")}), "png_validation", true),
            (json!({"data":BASE64_STANDARD.encode(&png[..png.len()/2])}), "png_validation", true),
            (json!({"data":BASE64_STANDARD.encode(&png[..png.len()-1])}), "png_validation", true),
            (json!({"data":BASE64_STANDARD.encode(&png[..png.len()-12])}), "png_validation", true),
        ] {
            let mock = MockCdp::start(vec![Some(response)]);
            let error = dom_screenshot_in_memory(&mock.target).unwrap_err();
            assert_eq!(mock.finish().len(), 1);
            assert_eq!(error.code, "provider_unavailable");
            assert_eq!(error.payload["captureStage"], stage);
            assert_eq!(error.payload["pngBase64Decoded"], decoded);
            assert_eq!(error.payload["fileSaved"], false);
            assert_eq!(error.payload["pngSource"], "memory");
            assert_eq!(error.payload["pngValidationCompleted"], false);
            assert_eq!(error.payload["captureReliable"], false);
            assert_eq!(error.payload["captureOutputCompleted"], false);
            assert!(!error.payload.contains_key("path"));
            for key in ["captureOutputDirectoryAttempted", "captureOutputDirectoryCompleted", "captureOutputWriteAttempted"] {
                assert_eq!(error.payload[key], false, "{key}");
            }
        }
    }

    #[test]
    fn dom_screenshot_memory_checks_encoded_and_decoded_png_byte_budgets() {
        for (bytes, stage, decoded) in [
            (b"abcd".as_slice(), "png_size_check", false),
            (b"ab".as_slice(), "png_base64_decode", true),
        ] {
            let mock = MockCdp::start(vec![Some(json!({"data":BASE64_STANDARD.encode(bytes)}))]);
            let error = dom_screenshot_capture(&mock.target, None, 8, Some(1)).unwrap_err();
            assert_eq!(mock.finish().len(), 1);
            assert_eq!(error.code, "budget_exceeded");
            assert_eq!(error.payload["degradedReason"], "png_byte_budget_exceeded");
            assert_eq!(error.payload["captureStage"], stage);
            assert_eq!(error.payload["pngBase64Decoded"], decoded);
            assert_eq!(error.payload["pngByteBudget"], 1);
            assert_eq!(error.payload["pngValidationCompleted"], false);
            assert_eq!(error.payload["captureOutputWriteAttempted"], false);
            assert_eq!(error.payload["captureOutputCompleted"], false);
            assert_eq!(error.payload["fileSaved"], false);
            assert!(!error.payload.contains_key("path"));
            if decoded { assert_eq!(error.payload["capturePngByteCount"], bytes.len()); }
        }
    }

    #[test]
    fn dom_screenshot_memory_keeps_rgba_budget_before_output() {
        let png = screenshot_png_fixture();
        let mock = MockCdp::start(vec![Some(json!({"data":BASE64_STANDARD.encode(&png)}))]);
        let error = dom_screenshot_capture(&mock.target, None, 7, Some(png.len())).unwrap_err();
        assert_eq!(mock.finish().len(), 1);
        assert_eq!(error.code, "budget_exceeded");
        assert_eq!(error.payload["degradedReason"], "png_decoded_plane_budget_exceeded");
        assert_eq!(error.payload["pngDecodeStage"], "decoded_buffer_budget");
        assert_eq!(error.payload["pngOverBudgetPlaneAllocationAttempted"], false);
        assert_eq!(error.payload["captureOutputCompleted"], false);
        assert_eq!(error.payload["fileSaved"], false);
        assert!(!error.payload.contains_key("path"));
    }

    #[test]
    fn dom_screenshot_target_and_transport_failures_distinguish_request_write() {
        let path = std::env::temp_dir().join(format!("wcm-dom-shot-{}.png", crate::result::trace_id()));
        let missing = dom_screenshot(&JsonObject::new(), &path).unwrap_err();
        assert_eq!(missing.payload["captureStage"], json!("target_validation"));
        assert_eq!(missing.payload["captureRoute"], json!("none"));
        assert_eq!(missing.payload["captureAttempted"], json!(false));
        assert_eq!(missing.payload["cdpRequestWriteAttempted"], json!(false));
        assert_eq!(missing.payload["captureOutputCompleted"], json!(false));

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let target = json!({ "wsUrl": format!("ws://{address}/page/fixture") }).as_object().cloned().unwrap();
        let closed = dom_screenshot(&target, &path).unwrap_err();
        assert_eq!(closed.payload["captureStage"], json!("cdp_capture"));
        assert_eq!(closed.payload["captureRoute"], json!("dom"));
        assert_eq!(closed.payload["captureAttempted"], json!(true));
        assert_eq!(closed.payload["cdpRequestWriteAttempted"], json!(false));
        assert_eq!(closed.payload["cdpCaptureAcknowledged"], json!(false));

        let mock = MockCdp::start(vec![None]);
        let disconnected = dom_screenshot(&mock.target, &path).unwrap_err();
        let requests = mock.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["method"], json!("Page.captureScreenshot"));
        assert_eq!(disconnected.payload["cdpRequestWriteAttempted"], json!(true));
        assert_eq!(disconnected.payload["dispatched"], json!(false));
        assert_eq!(disconnected.payload["cdpCaptureAcknowledged"], json!(false));
        for error in [missing, closed, disconnected] {
            assert_eq!(error.code, "provider_unavailable");
            assert_eq!(error.payload["route"], json!("dom"));
            assert_eq!(error.payload["captureReliable"], json!(false));
            assert_eq!(error.payload["captureOutputWriteAttempted"], json!(false));
            assert_eq!(error.payload["captureError"], json!(error.message));
            assert_eq!(error.payload["verified"], json!(false));
            assert!(!path.exists());
        }
    }

    #[test]
    fn dom_screenshot_rejects_missing_invalid_and_truncated_png_before_file_output() {
        let png = screenshot_png_fixture();
        for (response, stage, decoded) in [
            (json!({}), "png_response", false),
            (json!({"data":"!"}), "png_base64_decode", false),
            (json!({"data":""}), "png_validation", true),
            (json!({"data":BASE64_STANDARD.encode(b"not a PNG")}), "png_validation", true),
            (json!({"data":BASE64_STANDARD.encode(&png[..png.len()/2])}), "png_validation", true),
            (json!({"data":BASE64_STANDARD.encode(&png[..png.len()-1])}), "png_validation", true),
            (json!({"data":BASE64_STANDARD.encode(&png[..png.len()-12])}), "png_validation", true),
        ] {
            let path = std::env::temp_dir().join(format!("wcm-dom-shot-{}.png", crate::result::trace_id()));
            let mock = MockCdp::start(vec![Some(response)]);
            let error = dom_screenshot(&mock.target, &path).unwrap_err();
            let requests = mock.finish();
            assert_eq!(requests.len(), 1);
            assert_eq!(error.code, "provider_unavailable");
            assert_eq!(error.payload["captureStage"], json!(stage));
            assert_eq!(error.payload["cdpRequestWriteAttempted"], json!(true));
            assert_eq!(error.payload["cdpCaptureAcknowledged"], json!(true));
            assert_eq!(error.payload["pngDataReceived"], json!(stage != "png_response"));
            assert_eq!(error.payload["pngBase64Decoded"], json!(decoded));
            assert_eq!(error.payload["pngValidationCompleted"], json!(false));
            assert_eq!(error.payload["pngValidationScope"], json!("first_frame_rgba8_and_stream_end"));
            assert_eq!(error.payload["captureReliable"], json!(false));
            assert_eq!(error.payload["captureOutputDirectoryAttempted"], json!(false));
            assert_eq!(error.payload["captureOutputWriteAttempted"], json!(false));
            assert_eq!(error.payload["captureOutputCompleted"], json!(false));
            assert_eq!(error.payload["captureError"], json!(error.message));
            assert!(!error.payload.contains_key("pngBase64"));
            assert!(!path.exists());
        }
    }

    #[test]
    fn dom_screenshot_keeps_decoded_plane_budget_failure_without_output_or_replay() {
        let mut gray_png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut gray_png, 3, 1);
            encoder.set_color(png::ColorType::Grayscale);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[10, 20, 30]).unwrap();
            writer.finish().unwrap();
        }
        for (png, byte_budget, raw_size, rgba_size, frame_decoded, stage, scope) in [
            (gray_png, 8, 3, json!(12), true, "rgba_normalization_budget", "first_frame"),
            (screenshot_png_fixture(), 7, 8, Value::Null, false, "decoded_buffer_budget", "canvas"),
        ] {
            let root = std::env::temp_dir().join(format!("wcm-dom-png-budget-{}", crate::result::trace_id()));
            let path = root.join("shot.png");
            let mock = MockCdp::start(vec![Some(json!({"data": BASE64_STANDARD.encode(&png)}))]);
            let error = dom_screenshot_with_png_budget(&mock.target, &path, byte_budget).unwrap_err();
            let requests = mock.finish();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0]["method"], json!("Page.captureScreenshot"));
            assert_eq!(error.code, "budget_exceeded");
            assert_eq!(error.payload["route"], json!("dom"));
            assert_eq!(error.payload["captureStage"], json!("png_validation"));
            assert_eq!(error.payload["pngDecodeStage"], json!(stage));
            assert_eq!(error.payload["pngDimensionsScope"], json!(scope));
            assert_eq!(error.payload["pngDecodedBufferByteCount"], json!(raw_size));
            assert_eq!(error.payload["pngRgbaByteCount"], rgba_size);
            assert_eq!(error.payload["pngRgbaByteBudget"], json!(byte_budget));
            assert_eq!(error.payload["pngFrameDecoded"], json!(frame_decoded));
            assert_eq!(error.payload["pngStreamEndValidated"], json!(frame_decoded));
            assert_eq!(error.payload["pngRgbaNormalizationCompleted"], json!(false));
            assert_eq!(error.payload["pngOverBudgetPlaneAllocationAttempted"], json!(false));
            assert_eq!(error.payload["cdpRequestWriteAttempted"], json!(true));
            assert_eq!(error.payload["cdpCaptureAcknowledged"], json!(true));
            assert_eq!(error.payload["pngBase64Decoded"], json!(true));
            assert_eq!(error.payload["pngValidationCompleted"], json!(false));
            assert_eq!(error.payload["captureReliable"], json!(false));
            assert_eq!(error.payload["captureOutputDirectoryAttempted"], json!(false));
            assert_eq!(error.payload["captureOutputWriteAttempted"], json!(false));
            assert_eq!(error.payload["captureOutputCompleted"], json!(false));
            assert_eq!(error.payload["degradedReason"], json!("png_decoded_plane_budget_exceeded"));
            assert_eq!(error.payload["captureError"], json!(error.message));
            assert_eq!(error.payload["intrusiveFallbackRequired"], json!(false));
            assert_eq!(error.payload["verified"], json!(false));
            assert_eq!(error.payload["visualChangeObserved"], Value::Null);
            assert!(!error.payload.contains_key("pngBase64"));
            assert!(!root.exists());
            assert!(!path.exists());
        }
    }

    #[test]
    fn dom_screenshot_success_records_validated_first_frame_and_completed_file() {
        let png = screenshot_png_fixture();
        let path = PathBuf::from(format!(
            "wcm-dom-shot-{}.png",
            crate::result::trace_id()
        ));
        let mock = MockCdp::start(vec![Some(json!({"data":BASE64_STANDARD.encode(&png)}))]);
        let result = dom_screenshot(&mock.target, &path);
        let requests = mock.finish();
        let file_bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let payload = result.unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(file_bytes, png);
        assert_eq!(payload["route"], json!("dom"));
        assert_eq!(payload["captureStage"], json!("complete"));
        assert_eq!(payload["captureReliable"], json!(true));
        for key in [
            "captureAttempted",
            "cdpRequestWriteAttempted",
            "cdpCaptureAcknowledged",
            "pngDataReceived",
            "pngBase64Decoded",
            "pngValidationCompleted",
            "captureOutputWriteAttempted",
            "captureOutputCompleted",
        ] {
            assert_eq!(payload[key], json!(true), "{key}");
        }
        assert_eq!(payload["captureOutputDirectoryAttempted"], json!(false));
        assert_eq!(payload["captureOutputDirectoryCompleted"], json!(false));
        assert_eq!(payload["capturePngByteCount"], json!(png.len()));
        assert_eq!(payload["bytes"], json!(png.len()));
        assert_eq!(payload["pngSha256"], format!("{:x}", Sha256::digest(&png)));
        assert_eq!(payload["width"], json!(2));
        assert_eq!(payload["height"], json!(1));
        assert_eq!(payload["verified"], json!(false));
        assert_eq!(payload["visualChangeObserved"], Value::Null);
    }

    #[test]
    fn dom_screenshot_directory_and_replacement_failures_keep_acknowledgment_and_decoded_frame() {
        let root = std::env::temp_dir().join(format!("wcm-dom-output-{}", crate::result::trace_id()));
        std::fs::create_dir(&root).unwrap();
        let blocked_parent = root.join("blocked-parent");
        let directory_file = root.join("directory.png");
        std::fs::write(&blocked_parent, b"unchanged fixture").unwrap();
        std::fs::create_dir(&directory_file).unwrap();
        let png = screenshot_png_fixture();
        let mut results = Vec::new();
        for (path, stage, directory_completed, write_attempted, degraded_reason) in [
            (
                blocked_parent.join("shot.png"),
                "output_directory",
                false,
                false,
                "dom_capture_output_directory_failed",
            ),
            (
                directory_file.clone(),
                "output_commit",
                true,
                true,
                "dom_capture_output_commit_failed",
            ),
        ] {
            let mock = MockCdp::start(vec![Some(json!({"data":BASE64_STANDARD.encode(&png)}))]);
            let result = dom_screenshot(&mock.target, &path);
            let requests = mock.finish();
            results.push((
                result,
                requests,
                path,
                stage,
                directory_completed,
                write_attempted,
                degraded_reason,
            ));
        }
        let retained_parent = std::fs::read(&blocked_parent).unwrap();
        std::fs::remove_file(&blocked_parent).unwrap();
        std::fs::remove_dir(&directory_file).unwrap();
        std::fs::remove_dir(&root).unwrap();
        assert_eq!(retained_parent, b"unchanged fixture");
        for (
            result,
            requests,
            path,
            stage,
            directory_completed,
            write_attempted,
            degraded_reason,
        ) in results
        {
            let error = result.unwrap_err();
            assert_eq!(requests.len(), 1);
            assert_eq!(error.code, "provider_unavailable");
            assert_eq!(error.payload["captureStage"], json!(stage));
            assert_eq!(error.payload["path"], json!(path.display().to_string()));
            assert_eq!(error.payload["cdpCaptureAcknowledged"], json!(true));
            assert_eq!(error.payload["pngBase64Decoded"], json!(true));
            assert_eq!(error.payload["pngValidationCompleted"], json!(true));
            assert_eq!(error.payload["capturePngByteCount"], json!(png.len()));
            assert_eq!(error.payload["width"], json!(2));
            assert_eq!(error.payload["height"], json!(1));
            assert_eq!(error.payload["captureOutputDirectoryAttempted"], json!(true));
            assert_eq!(error.payload["captureOutputDirectoryCompleted"], json!(directory_completed));
            assert_eq!(error.payload["captureOutputWriteAttempted"], json!(write_attempted));
            assert_eq!(error.payload["captureOutputCompleted"], json!(false));
            assert_eq!(error.payload["captureReliable"], json!(false));
            assert_eq!(error.payload["degradedReason"], json!(degraded_reason));
            assert_eq!(error.payload["captureError"], json!(error.message));
            assert_eq!(error.payload["verified"], json!(false));
            assert!(!error.payload.contains_key("bytes"));
            assert!(!error.payload.contains_key("pngBase64"));
        }
    }

    #[cfg(windows)]
    #[test]
    fn dom_screenshot_replacement_failure_preserves_existing_output_and_cleans_temp() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

        struct FixtureRoot(std::path::PathBuf);
        impl Drop for FixtureRoot {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let root = std::env::current_dir().unwrap().join(format!(
            ".wcm-dom-screenshot-atomic-{}",
            crate::result::trace_id()
        ));
        std::fs::create_dir(&root).unwrap();
        let _fixture = FixtureRoot(root.clone());
        let path = root.join("shot.png");
        std::fs::write(&path, b"original screenshot").unwrap();
        let locked = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .open(&path)
            .unwrap();
        let png = screenshot_png_fixture();
        let mock = MockCdp::start(vec![Some(json!({"data":BASE64_STANDARD.encode(&png)}))]);
        let result = dom_screenshot(&mock.target, &path);
        let requests = mock.finish();

        let error = result.unwrap_err();
        assert_eq!(requests.len(), 1);
        assert_eq!(error.code, "provider_unavailable");
        assert_eq!(error.payload["captureStage"], json!("output_commit"));
        assert_eq!(
            error.payload["degradedReason"],
            json!("dom_capture_output_commit_failed")
        );
        assert_eq!(error.payload["captureOutputWriteAttempted"], json!(true));
        assert_eq!(error.payload["captureOutputCompleted"], json!(false));
        assert_eq!(error.payload["captureReliable"], json!(false));
        assert_eq!(error.payload["verified"], json!(false));
        assert_eq!(error.payload["captureError"], json!(error.message));
        assert_eq!(std::fs::read(&path).unwrap(), b"original screenshot");
        let entries = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(entries, vec!["shot.png"]);
        drop(locked);
    }

    #[test]
    fn dom_screenshot_runtime_copies_capture_stages_without_duplicating_inline_pixels() {
        let root = std::env::current_dir()
            .unwrap()
            .join(format!("wcm-dom-runtime-{}", crate::result::trace_id()));
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(), root.display().to_string());
        let png = screenshot_png_fixture();
        let mock = MockCdp::start(vec![Some(json!({"data":BASE64_STANDARD.encode(&png)}))]);
        let runtime = crate::runtime::Runtime::new(env);
        runtime.set_target("fixture", mock.target.clone());
        let result = runtime.run_tool("screenshot.capture", &json!({
            "targetId":"fixture", "includePixels":true, "captureCursor":true,
        }));
        let requests = mock.finish();
        let path = std::path::PathBuf::from(result["data"]["path"].as_str().unwrap());
        let file_bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(root.join("screenshots")).unwrap();
        std::fs::remove_dir(&root).unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(result["ok"], json!(true));
        assert_eq!(file_bytes, png);
        assert_eq!(BASE64_STANDARD.decode(result["data"]["pngBase64"].as_str().unwrap()).unwrap(), png);
        for key in SCREENSHOT_EVIDENCE_FIELDS {
            assert_eq!(result["data"][key], result["evidence"][key], "{key}");
        }
        assert_eq!(result["evidence"]["pngValidationCompleted"], json!(true));
        assert_eq!(result["evidence"]["captureOutputCompleted"], json!(true));
        assert_eq!(result["evidence"]["pngReadCompleted"], json!(true));
        assert_eq!(result["evidence"]["pngInlinePrepared"], json!(true));
        assert_eq!(result["evidence"]["dispatched"], json!(false));
        assert_eq!(result["evidence"]["captureRoute"], json!("dom"));
        for section in ["data", "evidence"] {
            assert_eq!(result[section]["provider"], "dom");
            assert!(result[section].get("pngSha256").is_none());
            assert_eq!(result[section]["captureCursorRequested"], json!(true));
            assert_eq!(result[section].get("wgcCursorSettingAcknowledged"), Some(&Value::Null));
        }
        assert_eq!(result["evidence"]["verified"], json!(false));
        assert!(!result["evidence"].as_object().unwrap().contains_key("pngBase64"));
        for key in ["foregroundPreserved", "cursorPreserved", "sessionObservationReason"] {
            assert_eq!(result["data"][key], result["evidence"][key], "{key}");
        }
    }

    #[test]
    fn workflow_keeps_one_saved_screenshot_after_a_later_failure() {
        let root = std::env::current_dir().unwrap()
            .join(format!("wcm-dom-workflow-{}", crate::result::trace_id()));
        std::fs::create_dir(&root).unwrap();
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), root.display().to_string());
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
        let png = screenshot_png_fixture();
        let mock = MockCdp::start(vec![Some(json!({"data":BASE64_STANDARD.encode(&png)})); 2]);
        let runtime = crate::runtime::Runtime::new(env);
        runtime.set_target("fixture", mock.target.clone());
        let args = json!({
            "idempotencyKey":"capture-once",
            "steps":[
                {"tool":"screenshot.capture", "arguments":{"targetId":"fixture","includePixels":true}},
                {"tool":"target.preview", "arguments":{"targetId":"missing-fixture"}}
            ]
        });
        let first = runtime.run_tool("workflow.run", &args);
        // Simulate a retry after cooldown so throttling cannot mask a second capture.
        runtime.set_last_screenshot_timestamp(0);
        let retry = runtime.run_tool("workflow.run", &args);
        let requests = mock.finish();
        let files: Vec<_> = std::fs::read_dir(root.join("screenshots")).unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                (path.file_name().unwrap().to_owned(), std::fs::read(path).unwrap())
            }).collect();
        let audit = std::fs::read_to_string(crate::audit::audit_log_path(runtime.env())).unwrap();
        std::fs::remove_dir_all(&root).unwrap();

        assert_eq!(first["evidence"]["failedStep"], "target.preview");
        assert_eq!(files.len(), 1, "retry must not write another PNG");
        assert_eq!(files[0].1, png);
        assert_eq!(requests.len(), 1);
        assert_eq!(first["evidence"]["idempotencyKeyConsumed"], true);
        assert_eq!(first["error"]["recoverable"], false);
        assert_eq!(retry["evidence"]["degradedReason"], "prior_workflow_side_effect");
        assert_eq!(retry["evidence"]["stepsRun"], 0);
        assert_eq!(retry["evidence"]["priorFailure"]["sideEffectObserved"], true);
        let saved = json!({"0":{"fileName":files[0].0.to_str().unwrap(),"captureReliable":true}});
        assert_eq!(first["evidence"]["savedScreenshots"], saved);
        assert_eq!(retry["evidence"]["priorFailure"]["savedScreenshots"], saved);
        assert!(!serde_json::to_string(&first).unwrap().contains(&BASE64_STANDARD.encode(&png)));
        assert!(!audit.contains(".png"));
        let record: Value = serde_json::from_str(&audit).unwrap();
        assert_eq!(record["summary"]["sideEffectObserved"], true);
    }

    #[test]
    fn workflow_replays_saved_verification_screenshot_without_recapturing_or_reopening_it() {
        let root = std::env::current_dir().unwrap()
            .join(format!("wcm-dom-workflow-{}", crate::result::trace_id()));
        std::fs::create_dir(&root).unwrap();
        let png = screenshot_png_fixture();
        let mock = MockCdp::start(vec![
            Some(json!({"result":{"value":{"tagName":"BUTTON"}}})),
            Some(json!({"data":BASE64_STANDARD.encode(&png)})),
        ]);
        let mut env = direct_page_env(&mock);
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), root.display().to_string());
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
        let runtime = crate::runtime::Runtime::new(env);
        let mut step = json!({
            "resolve":{"kind":"dom","query":{"selector":"#fixture"}},
            "action":{"type":"preview"},"verify":{"screenshot":true},
            "idempotencyKey":"save-verification"
        });
        let mut args = json!({"idempotencyKey":"save-workflow", "steps":[
            {"tool":"health"}, {"tool":"automation.step","arguments":step}
        ]});
        let first = runtime.run_tool("workflow.run", &args);
        let requests = mock.finish();
        let path = std::fs::read_dir(root.join("screenshots")).unwrap().next().unwrap().unwrap().path();
        let bytes = std::fs::read(&path).unwrap();
        let audit = std::fs::read_to_string(crate::audit::audit_log_path(runtime.env())).unwrap();
        std::fs::remove_dir_all(&root).unwrap();

        args["replayOnly"] = json!(true);
        step["replayOnly"] = json!(true);
        let replay = runtime.run_tool("workflow.run", &args);
        let step_replay = runtime.run_tool("automation.step", &step);
        assert_eq!(requests.len(), 2);
        assert_eq!(bytes, png);
        assert!(!audit.contains(".png"));
        let file = json!({"fileName":path.file_name().unwrap().to_str().unwrap(),"captureReliable":true});
        assert_eq!(first["data"]["savedScreenshots"], json!({"1":file}));
        assert_eq!(replay["data"]["savedScreenshots"], first["data"]["savedScreenshots"]);
        assert_eq!(step_replay["data"]["savedScreenshot"], file);
        for result in [&replay, &step_replay] {
            assert_eq!(result["evidence"]["replayed"], true);
            assert_eq!(result["evidence"]["stepsRun"], 0);
            assert!(!serde_json::to_string(result).unwrap().contains("wcm-dom-workflow-"));
        }
        let summary = crate::result::apply_evidence_level(replay, Some("summary"), None);
        assert_eq!(summary["summary"]["savedScreenshots"]["1"], file);
    }

    #[test]
    fn dom_screenshot_runtime_output_failure_retains_stage_and_unknown_window_state() {
        let blocked = std::env::temp_dir().join(format!("wcm-dom-blocked-{}", crate::result::trace_id()));
        std::fs::write(&blocked, b"unchanged fixture").unwrap();
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(), blocked.display().to_string());
        let png = screenshot_png_fixture();
        let mock = MockCdp::start(vec![Some(json!({"data":BASE64_STANDARD.encode(&png)}))]);
        let runtime = crate::runtime::Runtime::new(env);
        runtime.set_target("fixture", mock.target.clone());
        let result = runtime.run_tool("screenshot.capture", &json!({"targetId":"fixture","includePixels":true}));
        let requests = mock.finish();
        let unchanged = std::fs::read(&blocked).unwrap();
        std::fs::remove_file(&blocked).unwrap();
        assert_eq!(unchanged, b"unchanged fixture");
        assert_eq!(requests.len(), 1);
        assert_eq!(result["ok"], json!(false));
        assert_eq!(result["error"]["code"], json!("provider_unavailable"));
        let evidence = &result["evidence"];
        assert_eq!(evidence["route"], json!("dom"));
        assert_eq!(result["provider"], "capture-router");
        assert_eq!(result["error"]["provider"], "capture-router");
        assert_eq!(evidence["provider"], "dom");
        assert_eq!(evidence["captureRoute"], "dom");
        assert_eq!(evidence["captureCursorRequested"], json!(false));
        assert_eq!(evidence.get("wgcCursorSettingAcknowledged"), Some(&Value::Null));
        assert_eq!(evidence["captureStage"], json!("output_directory"));
        assert_eq!(evidence["cdpCaptureAcknowledged"], json!(true));
        assert_eq!(evidence["pngValidationCompleted"], json!(true));
        assert_eq!(evidence["captureOutputWriteAttempted"], json!(false));
        assert_eq!(evidence["captureOutputCompleted"], json!(false));
        assert_eq!(evidence["captureReliable"], json!(false));
        assert_eq!(evidence["degradedReason"], json!("dom_capture_output_directory_failed"));
        assert_eq!(evidence["captureError"], result["error"]["message"]);
        assert_eq!(evidence["windowStateChanged"], Value::Null);
        assert_eq!(evidence["minimizedWakeAttempted"], json!(false));
        assert_eq!(evidence["verified"], json!(false));
        assert!(evidence.get("foregroundPreserved").is_some());
        assert!(evidence.get("cursorPreserved").is_some());
        assert!(!result.contains_key("data"));
        assert!(result["error"]["nextAction"].as_str().unwrap().contains("captureStage"));
    }

    #[test]
    fn dom_actions_report_pre_dispatch_validation_and_transport_failure() {
        let target = JsonObject::new();
        for result in [
            dom_action(&target, "unsupported", None, None, 1),
            dom_action(&target, "scroll", None, Some("unsupported"), 1),
            dom_input_dispatch(&target, "click", &JsonObject::new()),
        ] {
            let err = result.unwrap_err();
            assert_eq!(err.payload["provider"], "dom");
            assert_eq!(err.payload["dispatched"], json!(false));
            assert_eq!(err.payload["dispatchStage"], json!("before_dispatch"));
            assert_eq!(err.payload["partialDispatchPossible"], json!(false));
            assert_eq!(err.payload["verified"], json!(false));
            assert!(err.payload.contains_key("foregroundPreserved"));
            assert!(err.payload.contains_key("cursorPreserved"));
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let target = json!({ "wsUrl": format!("ws://{address}/page/fixture") }).as_object().cloned().unwrap();
        let err = dom_input_dispatch(&target, "hover", json!({"x":0,"y":0}).as_object().unwrap()).unwrap_err();
        assert_eq!(err.payload["cdpRequestWriteAttempted"], json!(false));
        assert_eq!(err.payload["dispatched"], json!(false));
        assert_eq!(err.payload["partialDispatchPossible"], json!(false));
    }

    #[test]
    fn dom_script_pre_mutation_response_is_not_an_uncertain_action() {
        let mock = MockCdp::start(vec![Some(json!({
            "result": { "value": { "ok": false, "reason": "stale_target", "dispatched": false } }
        }))]);
        let result = dom_action(&mock.target, "click", None, None, 1);
        let requests = mock.finish();
        let err = result.unwrap_err();
        assert_eq!(requests.len(), 1);
        assert_eq!(err.code, "stale_target");
        assert_eq!(err.payload["route"], json!("dom-script"));
        assert_eq!(err.payload["dispatched"], json!(false));
        assert_eq!(err.payload["dispatchPrimitiveAcknowledgements"], json!(0));
        assert_eq!(err.payload["partialDispatchPossible"], json!(false));
    }

    #[test]
    fn dom_script_exception_and_missing_acknowledgement_remain_unconfirmed() {
        for response in [
            json!({ "exceptionDetails": { "text": "fixture JavaScript failure" } }),
            json!({ "result": { "value": { "ok": true } } }),
            json!({ "result": { "value": {
                "ok": false, "reason": "unsupported_target", "blockedBy": "disabled"
            } } }),
            json!({ "result": { "value": {
                "ok": false, "reason": "validation_failed", "blockedBy": "value_would_change"
            } } }),
        ] {
            let exception = response.get("exceptionDetails").is_some();
            let mock = MockCdp::start(vec![Some(response)]);
            let result = dom_action(&mock.target, "setValue", Some("fixture"), None, 1);
            let requests = mock.finish();
            let err = result.unwrap_err();
            assert_eq!(requests.len(), 1);
            assert_eq!(err.payload["dispatched"], Value::Null);
            assert_eq!(err.payload["partialDispatchPossible"], json!(true));
            assert!(!err.payload.contains_key("domActionBlockedReason"));
            assert_eq!(err.payload["verified"], json!(false));
            assert_eq!(err.payload["dispatchPrimitiveAcknowledgements"], json!(0));
            if exception {
                assert_eq!(err.payload["providerScriptError"]["text"], json!("fixture JavaScript failure"));
            }
        }
    }

    fn keyboard_focus_acknowledgement(changed: bool) -> Value {
        json!({
            "result": { "value": {
                "ok": true, "focusAttempted": true, "focused": true, "focusChanged": changed
            } }
        })
    }

    #[test]
    fn cdp_keyboard_focus_selected_target_before_input() {
        for (action, args, input_methods) in [
            ("typeText", json!({ "text": " #goal 中文" }), vec!["Input.insertText"]),
            ("pressKey", json!({ "key": "Enter" }), vec!["Input.dispatchKeyEvent"; 2]),
            ("hotkey", json!({ "keys": ["Control", "a"] }), vec!["Input.dispatchKeyEvent"; 4]),
        ] {
            let mut responses = vec![Some(keyboard_focus_acknowledgement(true))];
            responses.extend(input_methods.iter().map(|_| Some(json!({}))));
            let mock = MockCdp::start(responses);
            let result = dom_input_dispatch(&mock.target, action, args.as_object().unwrap());
            let requests = mock.finish();
            let payload = result.unwrap();
            assert_eq!(requests[0]["method"], json!("Runtime.evaluate"), "{action}");
            assert_eq!(requests[0]["params"]["returnByValue"], json!(true));
            let expression = requests[0]["params"]["expression"].as_str().unwrap();
            assert!(expression.contains("\"#fixture\""));
            assert!(expression.contains("preventScroll: true"));
            assert_eq!(requests.len(), input_methods.len() + 1);
            for (request, method) in requests.iter().skip(1).zip(&input_methods) {
                assert_eq!(request["method"], json!(method));
            }
            assert_eq!(payload["domFocusRequestAttempted"], json!(true));
            assert_eq!(payload["domFocusResultReceived"], json!(true));
            assert_eq!(payload["domFocusCallAttempted"], json!(true));
            assert_eq!(payload["domTargetFocused"], json!(true));
            assert_eq!(payload["domFocusChanged"], json!(true));
            assert_eq!(payload["dispatchPrimitiveAcknowledgements"], json!(requests.len()));
            assert_eq!(payload["dispatched"], json!(true));
            assert_eq!(payload["verified"], json!(false));
            assert_eq!(payload["visualChangeObserved"], Value::Null);
        }
    }

    #[test]
    fn cdp_keyboard_events_include_physical_and_virtual_key_metadata() {
        for (action, args, expected) in [
            ("pressKey", json!({ "key": "Home" }), vec![
                ("rawKeyDown", "Home", "Home", 0x24, 0, 0),
                ("keyUp", "Home", "Home", 0x24, 0, 0),
            ]),
            ("pressKey", json!({ "key": "return" }), vec![
                ("keyDown", "Enter", "Enter", 0x0D, 0, 0),
                ("keyUp", "Enter", "Enter", 0x0D, 0, 0),
            ]),
            ("hotkey", json!({ "keys": ["Control", "a"] }), vec![
                ("rawKeyDown", "Control", "ControlLeft", 0x11, 1, 2),
                ("rawKeyDown", "a", "KeyA", 0x41, 0, 2),
                ("keyUp", "a", "KeyA", 0x41, 0, 2),
                ("keyUp", "Control", "ControlLeft", 0x11, 1, 0),
            ]),
            ("hotkey", json!({ "combo": "Ctrl+A" }), vec![
                ("rawKeyDown", "Control", "ControlLeft", 0x11, 1, 2),
                ("rawKeyDown", "A", "KeyA", 0x41, 0, 2),
                ("keyUp", "A", "KeyA", 0x41, 0, 2),
                ("keyUp", "Control", "ControlLeft", 0x11, 1, 0),
            ]),
        ] {
            let mut responses = vec![Some(keyboard_focus_acknowledgement(true))];
            responses.extend(expected.iter().map(|_| Some(json!({}))));
            let mock = MockCdp::start(responses);
            let result = dom_input_dispatch(&mock.target, action, args.as_object().unwrap());
            let requests = mock.finish();
            let payload = result.unwrap();
            assert_eq!(requests.len(), expected.len() + 1);
            assert_eq!(requests[0]["method"], json!("Runtime.evaluate"));
            for (request, (kind, key, code, vk, location, modifiers)) in requests.iter().skip(1).zip(expected) {
                assert_eq!(request["method"], json!("Input.dispatchKeyEvent"));
                assert_eq!(request["params"]["type"], json!(kind));
                assert_eq!(request["params"]["key"], json!(key));
                assert_eq!(request["params"]["code"], json!(code));
                assert_eq!(request["params"]["windowsVirtualKeyCode"], json!(vk));
                assert_eq!(request["params"]["nativeVirtualKeyCode"], json!(vk));
                assert_eq!(request["params"]["location"], json!(location));
                assert_eq!(request["params"]["modifiers"], json!(modifiers));
            }
            assert_eq!(payload["dispatchPrimitiveAcknowledgements"], json!(requests.len()));
            assert_eq!(payload["verified"], json!(false));
            assert_eq!(payload["visualChangeObserved"], Value::Null);
        }
    }

    #[test]
    fn cdp_keyboard_modifiers_follow_pressed_prefix_and_reverse_release() {
        for (keys, expected_keys, expected_modifiers) in [
            (json!(["Ctrl", "Shift", "a"]),
                vec!["Control", "Shift", "A", "A", "Shift", "Control"],
                vec![2, 10, 10, 10, 2, 0]),
            (json!(["Ctrl", "rctrl", "a"]),
                vec!["Control", "Control", "a", "a", "Control", "Control"],
                vec![2, 2, 2, 2, 2, 0]),
            (json!(["Ctrl", "Ctrl", "a"]),
                vec!["Control", "Control", "a", "a", "Control", "Control"],
                vec![2, 2, 2, 2, 2, 0]),
            (json!(["a", "Ctrl", "Shift"]),
                vec!["a", "Control", "Shift", "Shift", "Control", "a"],
                vec![0, 2, 10, 2, 0, 0]),
            (json!(["Alt", "Ctrl", "win", "Shift", "a"]),
                vec!["Alt", "Control", "Meta", "Shift", "A", "A", "Shift", "Meta", "Control", "Alt"],
                vec![1, 3, 7, 15, 15, 15, 7, 3, 1, 0]),
        ] {
            let mut responses = vec![Some(keyboard_focus_acknowledgement(false))];
            responses.extend(expected_keys.iter().map(|_| Some(json!({}))));
            let mock = MockCdp::start(responses);
            let result = dom_input_dispatch(&mock.target, "hotkey", json!({ "keys": keys }).as_object().unwrap());
            let requests = mock.finish();
            result.unwrap();
            assert_eq!(requests.len(), expected_keys.len() + 1);
            for ((request, key), modifiers) in requests.iter().skip(1).zip(expected_keys).zip(expected_modifiers) {
                assert_eq!(request["params"]["key"], json!(key));
                assert_eq!(request["params"]["modifiers"], json!(modifiers));
            }
        }
    }

    #[test]
    fn cdp_keyboard_printable_and_enter_down_events_carry_text_only_once() {
        for (raw, key, text) in [
            ("a", "a", "a"), ("Z", "Z", "Z"), ("0", "0", "0"),
            ("-", "-", "-"), ("Spacebar", " ", " "), ("return", "Enter", "\r"),
        ] {
            let mock = MockCdp::start(vec![Some(keyboard_focus_acknowledgement(true)),
                Some(json!({})), Some(json!({}))]);
            let result = dom_input_dispatch(&mock.target, "pressKey", json!({ "key": raw }).as_object().unwrap());
            let requests = mock.finish();
            result.unwrap();
            assert_eq!(requests.len(), 3, "{raw}");
            assert_eq!(requests[1]["method"], json!("Input.dispatchKeyEvent"));
            assert_eq!(requests[1]["params"]["type"], json!("keyDown"));
            assert_eq!(requests[1]["params"]["key"], json!(key));
            assert_eq!(requests[1]["params"]["text"], json!(text));
            assert_eq!(requests[1]["params"]["unmodifiedText"], json!(text));
            assert_eq!(requests[2]["params"]["type"], json!("keyUp"));
            assert_eq!(requests[2]["params"]["key"], json!(key));
            assert!(requests[2]["params"].get("text").is_none());
            assert!(requests[2]["params"].get("unmodifiedText").is_none());
        }
    }

    #[test]
    fn cdp_keyboard_shift_changes_key_and_text_in_bounded_us_mapping() {
        for (raw, expected) in [
            ("a", "A"), ("Z", "Z"), ("0", ")"), ("1", "!"), ("2", "@"),
            ("3", "#"), ("4", "$"), ("5", "%"), ("6", "^"), ("7", "&"),
            ("8", "*"), ("9", "("), (";", ":"), ("=", "+"), (",", "<"),
            ("-", "_"), (".", ">"), ("/", "?"), ("`", "~"), ("[", "{"),
            ("\\", "|"), ("]", "}"), ("'", "\""), ("Spacebar", " "),
        ] {
            let key = cdp_key_spec(raw).unwrap();
            let down = key.down_event(8);
            assert_eq!(down["type"], json!("keyDown"), "{raw}");
            assert_eq!(down["key"], json!(expected), "{raw}");
            assert_eq!(down["text"], json!(expected), "{raw}");
            assert_eq!(down["unmodifiedText"], json!(expected), "{raw}");
            let up = key.event("keyUp", 8);
            assert_eq!(up["key"], json!(expected), "{raw}");
            assert!(up.get("text").is_none());
        }
        let mock = MockCdp::start(vec![Some(keyboard_focus_acknowledgement(true)),
            Some(json!({})), Some(json!({})), Some(json!({})), Some(json!({}))]);
        let result = dom_input_dispatch(&mock.target, "hotkey", json!({ "keys": ["Shift", "a"] }).as_object().unwrap());
        let requests = mock.finish();
        result.unwrap();
        assert_eq!(requests.len(), 5);
        assert_eq!(requests[1]["params"]["type"], json!("rawKeyDown"));
        assert_eq!(requests[2]["params"]["type"], json!("keyDown"));
        assert_eq!(requests[2]["params"]["text"], json!("A"));
        assert_eq!(requests[3]["params"]["type"], json!("keyUp"));
        assert_eq!(requests[3]["params"]["key"], json!("A"));
        assert!(requests[3]["params"].get("text").is_none());
        assert_eq!(requests[4]["params"]["modifiers"], json!(0));
    }

    #[test]
    fn cdp_keyboard_shortcuts_and_nonprinting_keys_do_not_synthesize_text() {
        for raw in ["a", "Enter", "Spacebar"] {
            let key = cdp_key_spec(raw).unwrap();
            for modifiers in [1, 2, 4, 3, 10, 15] {
                let down = key.down_event(modifiers);
                assert_eq!(down["type"], json!("rawKeyDown"), "{raw}: {modifiers}");
                assert!(down.get("text").is_none(), "{raw}: {modifiers}");
                assert!(down.get("unmodifiedText").is_none(), "{raw}: {modifiers}");
            }
        }
        for raw in ["Home", "Tab", "Backspace", "Escape", "F24", "CapsLock"] {
            let down = cdp_key_spec(raw).unwrap().down_event(0);
            assert_eq!(down["type"], json!("rawKeyDown"), "{raw}");
            assert!(down.get("text").is_none(), "{raw}");
            assert!(down.get("unmodifiedText").is_none(), "{raw}");
        }
    }

    #[test]
    fn cdp_keyboard_key_mapping_is_bounded_and_normalizes_named_aliases() {
        for (raw, key, code, vk, location, modifier_mask) in [
            ("  eSc  ", "Escape", "Escape", 0x1B, 0, 0),
            ("Spacebar", " ", "Space", 0x20, 0, 0),
            ("pgup", "PageUp", "PageUp", 0x21, 0, 0),
            ("left", "ArrowLeft", "ArrowLeft", 0x25, 0, 0),
            ("f1", "F1", "F1", 0x70, 0, 0),
            ("F24", "F24", "F24", 0x87, 0, 0),
            ("z", "z", "KeyZ", 0x5A, 0, 0),
            ("0", "0", "Digit0", 0x30, 0, 0),
            ("-", "-", "Minus", 0xBD, 0, 0),
            ("menu", "Alt", "AltLeft", 0x12, 1, 1),
            ("ralt", "Alt", "AltRight", 0xA5, 2, 1),
            ("rshift", "Shift", "ShiftRight", 0xA1, 2, 8),
            ("super", "Meta", "MetaLeft", 0x5B, 1, 4),
            ("rwin", "Meta", "MetaRight", 0x5C, 2, 4),
        ] {
            let spec = cdp_key_spec(raw).unwrap();
            assert_eq!(spec.key, key, "{raw}");
            assert_eq!(spec.code, code, "{raw}");
            assert_eq!(spec.virtual_key, vk, "{raw}");
            assert_eq!(spec.location, location, "{raw}");
            assert_eq!(spec.modifier_mask, modifier_mask, "{raw}");
        }
        for raw in ["", " ", "F0", "F25", "中", "!", "not-a-key"] {
            assert_eq!(cdp_key_spec(raw).err().unwrap().code, "validation_failed", "{raw}");
        }
    }

    #[test]
    fn cdp_keyboard_unsupported_tokens_block_focus_and_all_input() {
        for (action, args) in [
            ("pressKey", json!({ "key": "not-a-key" })),
            ("pressKey", json!({ "key": "中" })),
            ("hotkey", json!({ "keys": ["Ctrl", "not-a-key"] })),
            ("hotkey", json!({ "keys": ["Ctrl", ""] })),
            ("hotkey", json!({ "keys": ["Ctrl", 1] })),
            ("hotkey", json!({ "keys": "Ctrl+A", "combo": "Ctrl+A" })),
            ("hotkey", json!({ "combo": "Ctrl+not-a-key" })),
        ] {
            let mock = MockCdp::start(Vec::new());
            let result = dom_input_dispatch(&mock.target, action, args.as_object().unwrap());
            let requests = mock.finish();
            let error = result.unwrap_err();
            assert!(requests.is_empty(), "{action}: {args}");
            assert_eq!(error.code, "validation_failed", "{action}: {args}");
            assert_eq!(error.payload["domFocusRequestAttempted"], json!(false));
            assert_eq!(error.payload["domFocusCallAttempted"], json!(false));
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(error.payload["dispatched"], json!(false));
            assert_eq!(error.payload["dispatchStage"], json!("before_dispatch"));
            assert_eq!(error.payload["verified"], json!(false));
        }
    }

    #[test]
    fn cdp_keyboard_combo_segments_are_validated_before_focus() {
        for combo in ["+Ctrl+a", "Ctrl++a", "Ctrl+a+", "Ctrl+  +a", "", " "] {
            let mock = MockCdp::start(Vec::new());
            let result = dom_input_dispatch(&mock.target, "hotkey", json!({ "combo": combo }).as_object().unwrap());
            let requests = mock.finish();
            let error = result.unwrap_err();
            assert!(requests.is_empty(), "{combo:?}");
            assert_eq!(error.code, "validation_failed");
            assert_eq!(error.payload["domFocusRequestAttempted"], json!(false));
            assert_eq!(error.payload["domFocusCallAttempted"], json!(false));
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(0));
            assert_eq!(error.payload["dispatched"], json!(false));
            assert_eq!(error.payload["verified"], json!(false));
        }
        let mock = MockCdp::start(vec![Some(keyboard_focus_acknowledgement(true)),
            Some(json!({})), Some(json!({})), Some(json!({})), Some(json!({}))]);
        let result = dom_input_dispatch(&mock.target, "hotkey", json!({ "combo": "  Ctrl + a  " }).as_object().unwrap());
        let requests = mock.finish();
        result.unwrap();
        assert_eq!(requests.len(), 5);
        assert_eq!(requests[1]["params"]["key"], json!("Control"));
        assert_eq!(requests[2]["params"]["key"], json!("a"));
        assert_eq!(requests[2]["params"]["code"], json!("KeyA"));
        assert_eq!(requests[4]["params"]["modifiers"], json!(0));
    }

    #[test]
    fn cdp_keyboard_validation_precedes_any_focus_request() {
        for (action, args) in [
            ("typeText", json!({ "text": "" })),
            ("pressKey", json!({ "key": " " })),
            ("hotkey", json!({ "keys": [] })),
        ] {
            let mock = MockCdp::start(Vec::new());
            let result = dom_input_dispatch(&mock.target, action, args.as_object().unwrap());
            let requests = mock.finish();
            let error = result.unwrap_err();
            assert!(requests.is_empty(), "{action}");
            assert_eq!(error.code, "validation_failed");
            assert_eq!(error.payload["domFocusRequestAttempted"], json!(false));
            assert_eq!(error.payload["domFocusCallAttempted"], json!(false));
            assert_eq!(error.payload["domTargetFocused"], Value::Null);
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(error.payload["dispatched"], json!(false));
            assert_eq!(error.payload["dispatchStage"], json!("before_dispatch"));
        }
        let mut mock = MockCdp::start(Vec::new());
        mock.target.remove("selector");
        let result = dom_input_dispatch(&mock.target, "typeText", json!({ "text": "fixture" }).as_object().unwrap());
        let requests = mock.finish();
        let error = result.unwrap_err();
        assert!(requests.is_empty());
        assert_eq!(error.code, "validation_failed");
        assert_eq!(error.payload["domFocusRequestAttempted"], json!(false));
        assert_eq!(error.payload["dispatched"], json!(false));
    }

    #[test]
    fn cdp_keyboard_focus_connection_failure_is_before_mutation() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let target = json!({ "selector": "#fixture", "wsUrl": format!("ws://{address}/page/fixture") })
            .as_object().cloned().unwrap();
        let error = dom_input_dispatch(&target, "typeText", json!({ "text": "fixture" }).as_object().unwrap()).unwrap_err();
        assert_eq!(error.payload["domFocusRequestAttempted"], json!(true));
        assert_eq!(error.payload["domFocusResultReceived"], json!(false));
        assert_eq!(error.payload["domFocusCallAttempted"], json!(false));
        assert_eq!(error.payload["domTargetFocused"], Value::Null);
        assert_eq!(error.payload["domFocusChanged"], Value::Null);
        assert_eq!(error.payload["cdpRequestWriteAttempted"], json!(false));
        assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(1));
        assert_eq!(error.payload["dispatched"], json!(false));
        assert_eq!(error.payload["partialDispatchPossible"], json!(false));
    }

    #[test]
    fn cdp_keyboard_focus_preserves_text_and_role_queries() {
        let mut mock = MockCdp::start(vec![Some(keyboard_focus_acknowledgement(false)), Some(json!({}))]);
        mock.target.insert("selector".to_string(), json!(""));
        mock.target.insert("text".to_string(), json!("needle \"中文\""));
        mock.target.insert("role".to_string(), json!("TeXtBoX"));
        let result = dom_input_dispatch(&mock.target, "typeText", json!({ "text": "fixture" }).as_object().unwrap());
        let requests = mock.finish();
        let payload = result.unwrap();
        assert_eq!(requests.len(), 2);
        let expression = requests[0]["params"]["expression"].as_str().unwrap();
        assert!(expression.contains("const sel = \"\""));
        assert!(expression.contains("const txt = \"needle \\\"中文\\\"\""));
        assert!(expression.contains("const role = \"TeXtBoX\""));
        assert!(expression.contains("document.querySelectorAll('*')"));
        assert!(expression.contains("role.toLowerCase()"));
        assert!(expression.contains("includes(txt.toLowerCase())"));
        assert_eq!(payload["domFocusChanged"], json!(false));
        assert_eq!(payload["domTargetFocused"], json!(true));
    }

    #[test]
    fn cdp_keyboard_pre_focus_rejections_do_not_dispatch_input() {
        for reason in ["stale_target", "unsupported_target"] {
            let mock = MockCdp::start(vec![Some(json!({
                "result": { "value": {
                    "ok": false, "reason": reason, "focusAttempted": false,
                    "focused": false, "focusChanged": false, "dispatched": false
                } }
            }))]);
            let result = dom_input_dispatch(&mock.target, "typeText", json!({ "text": "fixture" }).as_object().unwrap());
            let requests = mock.finish();
            let error = result.unwrap_err();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0]["method"], json!("Runtime.evaluate"));
            assert_eq!(error.code, reason);
            assert_eq!(error.payload["domFocusRequestAttempted"], json!(true));
            assert_eq!(error.payload["domFocusResultReceived"], json!(true));
            assert_eq!(error.payload["domFocusCallAttempted"], json!(false));
            assert_eq!(error.payload["domTargetFocused"], json!(false));
            assert_eq!(error.payload["domFocusChanged"], json!(false));
            assert_eq!(error.payload["dispatched"], json!(false));
            assert_eq!(error.payload["dispatchStage"], json!("not_dispatched"));
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(1));
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(0));
            assert_eq!(error.payload["partialDispatchPossible"], json!(false));
        }
    }

    #[test]
    fn cdp_keyboard_unconfirmed_focus_blocks_input_and_retains_uncertainty() {
        for response in [
            Some(json!({ "result": { "value": {
                "ok": false, "reason": "target_focus_failed", "focusAttempted": true,
                "focused": false, "focusChanged": true
            } } })),
            Some(json!({ "result": { "value": { "ok": true } } })),
            Some(json!({ "exceptionDetails": { "text": "fixture focus exception" } })),
            None,
        ] {
            let returned = response.is_some();
            let rejected = response.as_ref().is_some_and(|value| value.get("result")
                .and_then(|result| result.get("value")).and_then(|value| value.get("ok")) == Some(&json!(false)));
            let exception = response.as_ref().is_some_and(|value| value.get("exceptionDetails").is_some());
            let mock = MockCdp::start(vec![response]);
            let result = dom_input_dispatch(&mock.target, "typeText", json!({ "text": "fixture" }).as_object().unwrap());
            let requests = mock.finish();
            let error = result.unwrap_err();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0]["method"], json!("Runtime.evaluate"));
            assert_eq!(error.payload["domFocusRequestAttempted"], json!(true));
            assert_eq!(error.payload["domFocusResultReceived"], json!(returned));
            assert_eq!(error.payload["domFocusCallAttempted"], if rejected { json!(true) } else { Value::Null });
            assert_eq!(error.payload["domTargetFocused"], if rejected { json!(false) } else { Value::Null });
            assert_eq!(error.payload["domFocusChanged"], if rejected { json!(true) } else { Value::Null });
            assert_eq!(error.payload["dispatched"], Value::Null);
            assert_eq!(error.payload["dispatchStage"], json!("partial_or_unconfirmed"));
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(0));
            assert_eq!(error.payload["partialDispatchPossible"], json!(true));
            assert_eq!(error.payload["verified"], json!(false));
            if rejected {
                assert_eq!(error.code, "target_focus_failed");
            }
            if exception {
                assert_eq!(error.payload["providerScriptError"]["text"], json!("fixture focus exception"));
            }
        }
    }

    #[test]
    fn cdp_keyboard_input_failure_keeps_confirmed_focus_as_partial_dispatch() {
        let mock = MockCdp::start(vec![Some(keyboard_focus_acknowledgement(true)), None]);
        let result = dom_input_dispatch(&mock.target, "typeText", json!({ "text": "fixture" }).as_object().unwrap());
        let requests = mock.finish();
        let error = result.unwrap_err();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1]["method"], json!("Input.insertText"));
        assert_eq!(error.payload["domFocusCallAttempted"], json!(true));
        assert_eq!(error.payload["domTargetFocused"], json!(true));
        assert_eq!(error.payload["domFocusChanged"], json!(true));
        assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(2));
        assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(1));
        assert_eq!(error.payload["dispatched"], Value::Null);
        assert_eq!(error.payload["partialDispatchPossible"], json!(true));
        assert_eq!(error.payload["verified"], json!(false));
        assert!(error.payload.contains_key("foregroundPreserved"));
        assert!(error.payload.contains_key("cursorPreserved"));
    }

    #[test]
    fn cdp_keyboard_failed_down_releases_only_attempted_prefix() {
        for (action, args, responses, expected_keys, expected_modifiers) in [
            ("pressKey", json!({ "key": "Control" }),
                vec![Some(keyboard_focus_acknowledgement(true)), None, Some(json!({}))],
                vec!["Control"], vec![0]),
            ("hotkey", json!({ "keys": ["Control", "Shift", "a"] }),
                vec![Some(keyboard_focus_acknowledgement(true)), Some(json!({})), None,
                    Some(json!({})), Some(json!({}))],
                vec!["Shift", "Control"], vec![2, 0]),
        ] {
            let mock = MockCdp::start(responses);
            let result = dom_input_dispatch(&mock.target, action, args.as_object().unwrap());
            let requests = mock.finish();
            let error = result.unwrap_err();
            let failed_request_index = expected_keys.len();
            println!("cdp_failed_down_release={}", json!({
                "action": action, "error": { "code": error.code, "message": error.message },
                "provider": error.payload,
                "requests": requests.iter().map(|request| json!({
                    "method": request["method"], "type": request["params"]["type"],
                    "key": request["params"]["key"], "modifiers": request["params"]["modifiers"],
                })).collect::<Vec<_>>(),
            }));
            assert_eq!(requests.len(), failed_request_index + 1 + expected_keys.len(), "{action}: {error:?}; {requests:?}");
            assert_eq!(requests[failed_request_index]["params"]["type"], json!("rawKeyDown"));
            for (request, (key, modifiers)) in requests[(failed_request_index + 1)..].iter()
                .zip(expected_keys.iter().zip(&expected_modifiers))
            {
                assert_eq!(request["method"], json!("Input.dispatchKeyEvent"));
                assert_eq!(request["params"]["type"], json!("keyUp"));
                assert_eq!(request["params"]["key"], json!(key));
                assert_eq!(request["params"]["modifiers"], json!(modifiers));
                assert!(request["params"].get("text").is_none());
            }
            assert_eq!(error.code, "provider_unavailable");
            assert!(error.message.starts_with("CDP WS read header failed:"));
            assert_eq!(error.payload["cdpRequestWriteAttempted"], json!(true));
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(failed_request_index + 1));
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(failed_request_index));
            assert_eq!(error.payload["dispatched"], Value::Null);
            assert_eq!(error.payload["partialDispatchPossible"], json!(true));
            assert_eq!(error.payload["cleanupAttempted"], json!(true));
            assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(expected_keys.len()));
            assert_eq!(error.payload["cleanupPrimitiveAcknowledgements"], json!(expected_keys.len()));
            assert_eq!(error.payload["cleanupDispatchAcknowledged"], json!(true));
            assert_eq!(error.payload["pendingReleaseCount"], json!(0));
            assert_eq!(error.payload["cleanupErrors"], json!([]));
            assert_eq!(error.payload["inputStateVerified"], json!(false));
            assert_eq!(error.payload["verified"], json!(false));
        }
    }

    #[test]
    fn cdp_keyboard_failed_up_retains_failed_cleanup_modifiers_and_original_error() {
        for (keys, expected_keys, expected_modifiers, failed_key, failed_code) in [
            (json!(["Control", "Shift", "a"]), ["A", "Shift", "Shift", "Control"],
                [10, 2, 2, 8], "Shift", "ShiftLeft"),
            (json!(["Control", "rctrl", "a"]), ["a", "Control", "Control", "Control"],
                [2, 2, 2, 2], "Control", "ControlRight"),
            (json!(["Control", "Control", "a"]), ["a", "Control", "Control", "Control"],
                [2, 2, 2, 2], "Control", "ControlLeft"),
        ] {
            let mock = MockCdp::start(vec![Some(keyboard_focus_acknowledgement(true)),
                Some(json!({})), Some(json!({})), Some(json!({})), Some(json!({})),
                None, None, Some(json!({}))]);
            let result = dom_input_dispatch(&mock.target, "hotkey",
                json!({ "keys": keys }).as_object().unwrap());
            let requests = mock.finish();
            let error = result.unwrap_err();
            assert_eq!(requests.len(), 8, "{requests:?}");
            for (request, (key, modifiers)) in requests[4..].iter()
                .zip(expected_keys.iter().zip(&expected_modifiers))
            {
                assert_eq!(request["params"]["type"], json!("keyUp"));
                assert_eq!(request["params"]["key"], json!(key));
                assert_eq!(request["params"]["modifiers"], json!(modifiers));
                assert!(request["params"].get("text").is_none());
            }
            assert_eq!(error.code, "provider_unavailable");
            assert!(error.message.starts_with("CDP WS read header failed:"));
            assert_eq!(error.payload["cdpRequestWriteAttempted"], json!(true));
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(6));
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(5));
            assert_eq!(error.payload["dispatched"], Value::Null);
            assert_eq!(error.payload["partialDispatchPossible"], json!(true));
            assert_eq!(error.payload["cleanupAttempted"], json!(true));
            assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(2));
            assert_eq!(error.payload["cleanupPrimitiveAcknowledgements"], json!(1));
            assert_eq!(error.payload["cleanupDispatchAcknowledged"], json!(false));
            assert_eq!(error.payload["pendingReleaseCount"], json!(1));
            assert_eq!(error.payload["backgroundSafe"], false);
            let cleanup_errors = error.payload["cleanupErrors"].as_array().unwrap();
            assert_eq!(cleanup_errors.len(), 1);
            assert_eq!(cleanup_errors[0]["key"], json!(failed_key));
            assert_eq!(cleanup_errors[0]["code"], json!(failed_code));
            assert_eq!(cleanup_errors[0]["cdpRequestWriteAttempted"], json!(true));
            assert_eq!(cleanup_errors[0]["cdpCallTimeoutMs"], json!(2500));
            assert!(cleanup_errors[0]["cdpCallElapsedMs"].as_u64().is_some());
            assert_eq!(cleanup_errors[0]["cdpCallDeadlineExceeded"], json!(false));
            assert_eq!(error.payload["inputStateVerified"], json!(false));
            assert_eq!(error.payload["verified"], json!(false));
            assert_eq!(error.payload["domTargetFocused"], json!(true));
            assert!(error.payload.contains_key("foregroundPreserved"));
            assert!(error.payload.contains_key("cursorPreserved"));
        }
    }

    #[test]
    fn cdp_keyboard_failed_pre_write_does_not_release_unattempted_key() {
        let mock = MockCdp::start(vec![Some(keyboard_focus_acknowledgement(true)), Some(json!({}))]);
        let result = dom_input_dispatch(&mock.target, "hotkey",
            json!({ "keys": ["Control", "Shift", "a"] }).as_object().unwrap());
        let requests = mock.finish();
        let error = result.unwrap_err();
        assert_eq!(requests.len(), 2, "{requests:?}");
        assert_eq!(requests[1]["params"]["key"], json!("Control"));
        assert_eq!(error.payload["cdpRequestWriteAttempted"], json!(false));
        assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(3));
        assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(2));
        assert_eq!(error.payload["dispatched"], Value::Null);
        assert_eq!(error.payload["cleanupAttempted"], json!(true));
        assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(1));
        assert_eq!(error.payload["cleanupPrimitiveAcknowledgements"], json!(0));
        assert_eq!(error.payload["cleanupDispatchAcknowledged"], json!(false));
        assert_eq!(error.payload["pendingReleaseCount"], json!(1));
        assert_eq!(error.payload["backgroundSafe"], false);
        let cleanup_errors = error.payload["cleanupErrors"].as_array().unwrap();
        assert_eq!(cleanup_errors.len(), 1);
        assert_eq!(cleanup_errors[0]["key"], json!("Control"));
        assert_eq!(cleanup_errors[0]["code"], json!("ControlLeft"));
        assert_eq!(cleanup_errors[0]["cdpRequestWriteAttempted"], json!(false));
        assert_eq!(error.payload["inputStateVerified"], json!(false));
        assert_eq!(error.payload["verified"], json!(false));
    }

    #[test]
    fn cdp_keyboard_runtime_retains_release_cleanup_evidence() {
        for complete in [true, false] {
            let mock = MockCdp::start(vec![Some(keyboard_focus_acknowledgement(true)),
                if complete { Some(json!({})) } else { None }, Some(json!({}))]);
            let runtime = crate::runtime::Runtime::new(RuntimeEnv::new());
            runtime.set_target("fixture", mock.target.clone());
            let result = runtime.run_tool("action.interact", &json!({
                "targetId": "fixture", "action": "pressKey", "key": "Control",
                "executionMode": "background",
            }));
            let requests = mock.finish();
            assert_eq!(requests.len(), 3, "{requests:?}");
            assert_eq!(result["ok"], json!(complete), "{result:?}");
            for section in if complete { vec!["data", "evidence"] } else { vec!["evidence"] } {
                assert_eq!(result[section]["provider"], "dom");
                assert_eq!(result[section]["cleanupAttempted"], json!(!complete));
                assert_eq!(result[section]["cleanupPrimitiveAttempts"], json!(usize::from(!complete)));
                assert_eq!(result[section]["cleanupPrimitiveAcknowledgements"], json!(usize::from(!complete)));
                assert_eq!(result[section]["cleanupDispatchAcknowledged"], if complete { Value::Null } else { json!(true) });
                assert_eq!(result[section]["pendingReleaseCount"], json!(0));
                assert_eq!(result[section]["cleanupErrors"], json!([]));
                assert_eq!(result[section]["inputStateVerified"], json!(false));
                assert_eq!(result[section]["verified"], json!(false));
                assert_eq!(result[section]["dispatched"], if complete { json!(true) } else { Value::Null });
                assert_eq!(result[section]["dispatchPrimitiveAttempts"], json!(if complete { 3 } else { 2 }));
                assert_eq!(result[section]["dispatchPrimitiveAcknowledgements"], json!(if complete { 3 } else { 1 }));
                if !complete {
                    assert_eq!(result[section]["cdpCallTimeoutMs"], json!(2500));
                    assert!(result[section]["cdpCallElapsedMs"].as_u64().is_some());
                    assert_eq!(result[section]["cdpCallDeadlineExceeded"], json!(false));
                }
                assert_eq!(result[section]["domTargetFocused"], json!(true));
                assert!(result[section].get("foregroundPreserved").is_some());
                assert!(result[section].get("cursorPreserved").is_some());
            }
        }
        let mock = MockCdp::start(Vec::new());
        let error = dom_input_dispatch(&mock.target, "pressKey", json!({ "key": "unsupported" }).as_object().unwrap()).unwrap_err();
        let requests = mock.finish();
        assert!(requests.is_empty());
        assert_eq!(error.payload["cleanupAttempted"], json!(false));
        assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(0));
        assert_eq!(error.payload["cleanupPrimitiveAcknowledgements"], json!(0));
        assert_eq!(error.payload["cleanupDispatchAcknowledged"], Value::Null);
        assert_eq!(error.payload["pendingReleaseCount"], json!(0));
        assert_eq!(error.payload["cleanupErrors"], json!([]));
        assert_eq!(error.payload["inputStateVerified"], json!(false));
        assert_eq!(error.payload["dispatched"], json!(false));
    }

    #[test]
    fn cdp_keyboard_runtime_retains_focus_evidence_on_success_and_failure() {
        for complete in [true, false] {
            let mock = MockCdp::start(vec![
                Some(keyboard_focus_acknowledgement(true)),
                if complete { Some(json!({})) } else { None },
            ]);
            let runtime = crate::runtime::Runtime::new(RuntimeEnv::new());
            runtime.set_target("fixture", mock.target.clone());
            let result = runtime.run_tool("action.interact", &json!({
                "targetId": "fixture", "action": "typeText", "text": "fixture",
                "executionMode": "background",
            }));
            let requests = mock.finish();
            assert_eq!(requests.len(), 2);
            assert_eq!(result["ok"], json!(complete), "{result:?}");
            for section in if complete { vec!["data", "evidence"] } else { vec!["evidence"] } {
                assert_eq!(result[section]["domFocusRequestAttempted"], json!(true));
                assert_eq!(result[section]["domFocusResultReceived"], json!(true));
                assert_eq!(result[section]["domFocusCallAttempted"], json!(true));
                assert_eq!(result[section]["domTargetFocused"], json!(true));
                assert_eq!(result[section]["domFocusChanged"], json!(true));
                assert_eq!(result[section]["dispatched"], if complete { json!(true) } else { Value::Null });
                assert_eq!(result[section]["verified"], json!(false));
                assert!(result[section].get("foregroundPreserved").is_some());
                assert!(result[section].get("cursorPreserved").is_some());
            }
        }
    }

    #[test]
    fn cdp_implicit_pointer_never_uses_missing_or_empty_geometry_as_the_origin() {
        for bounds in [
            Value::Null,
            json!({"left":0,"top":0,"width":0,"height":0}),
            json!({"left":10,"top":20,"width":15,"height":-1}),
            json!({"top":0,"width":2,"height":3}),
            json!({"left":0,"top":"0","width":2,"height":3}),
        ] {
            let mut mock = MockCdp::start(vec![Some(json!({}))]);
            if !bounds.is_null() {
                mock.target.insert("bounds".into(), bounds);
            }
            let runtime = crate::runtime::Runtime::new(RuntimeEnv::new());
            runtime.set_target("fixture", mock.target.clone());
            for action in ["click", "doubleClick", "rightClick", "longPress", "drag", "hover", "scroll"] {
                let mut args = json!({"targetId":"fixture", "action":action});
                if action == "drag" {
                    args["toX"] = json!(10);
                    args["toY"] = json!(12);
                }
                let result = runtime.run_tool("action.interact", &args);
                assert_eq!(result["error"]["code"], "stale_target", "{action}");
                let ev = &result["evidence"];
                assert_eq!(ev["degradedReason"], "dom_bounds_unavailable");
                assert_eq!(ev["dispatchPrimitiveAttempts"], 0);
                assert_eq!(ev["dispatched"], false);
                assert_eq!(ev["fallbackAttempted"], false);
            }
            assert!(mock.finish().is_empty());
        }
        // Explicit viewport origin remains an intentional coordinate, not a fallback.
        let mock = MockCdp::start(vec![Some(json!({}))]);
        let result = dom_input_dispatch(&mock.target, "hover", json!({"x":0,"y":0}).as_object().unwrap());
        assert_eq!(result.unwrap()["dispatched"], true);
        let requests = mock.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["params"]["x"], 0.0);
        assert_eq!(requests[0]["params"]["y"], 0.0);
    }

    #[test]
    fn cdp_implicit_pointer_requires_a_live_hit_before_moving_and_before_each_press() {
        let hit = Some(json!({"result":{"value":true}}));
        let miss = Some(json!({"result":{"value":false}}));
        let ack = Some(json!({}));
        for (action, replies, attempts, phase, matched, ok) in [
            ("hover", vec![miss.clone()], 0, "before_input", json!(false), false),
            ("scroll", vec![None], 0, "before_input", Value::Null, false),
            ("click", vec![Some(json!({"result":{"value":1}}))], 0, "before_input", Value::Null, false),
            ("click", vec![Some(json!({"exceptionDetails":{}, "result":{"value":true}}))], 0, "before_input", Value::Null, false),
            ("click", vec![hit.clone(), ack.clone(), miss.clone()], 1, "before_press", json!(false), false),
            ("doubleClick", vec![hit.clone(), ack.clone(), hit.clone(), ack.clone(), ack.clone(), miss], 3, "before_second_press", json!(false), false),
            ("click", vec![hit.clone(), ack.clone(), hit.clone(), ack.clone(), ack.clone()], 3, "before_press", json!(true), true),
            ("scroll", vec![hit, ack], 1, "before_input", json!(true), true),
        ] {
            let mut mock = MockCdp::start(replies);
            mock.target.insert("bounds".into(), json!({"left":10,"top":5,"width":21,"height":14}));
            let runtime = crate::runtime::Runtime::new(RuntimeEnv::new());
            runtime.set_target("fixture", mock.target.clone());
            let result = runtime.run_tool("action.interact", &json!({"targetId":"fixture","action":action}));
            let requests = mock.finish();
            let ev = &result["evidence"];
            assert_eq!(result["ok"], ok, "{action}/{phase}: {result:?}");
            assert_eq!(requests[0]["method"], "Runtime.evaluate");
            assert_eq!(ev["domHitTestPhase"], phase);
            assert_eq!(ev.get("domHitTestMatched"), Some(&matched));
            assert_eq!(ev["dispatchPrimitiveAttempts"], attempts);
            assert_eq!(ev["dispatchPrimitiveAcknowledgements"], attempts);
            assert_eq!(ev["partialDispatchPossible"], !ok && attempts > 0);
            assert_eq!(ev["verified"], false);
            let events: Vec<_> = requests.iter().filter(|r| r["method"] == "Input.dispatchMouseEvent").collect();
            assert_eq!(events.len(), attempts);
            for event in events {
                assert_eq!(event["params"]["x"], 20.5);
                assert_eq!(event["params"]["y"], 12.0);
            }
            if ok {
                assert_eq!(ev["dispatched"], true);
            } else if attempts == 0 {
                assert_eq!(ev["dispatched"], false);
                assert!(!result["error"]["nextAction"].as_str().unwrap().contains("no CDP command"));
            } else {
                assert_eq!(ev.get("dispatched"), Some(&Value::Null));
                assert_eq!(ev["pendingReleaseCount"], 0);
                assert_eq!(result["error"]["recoverable"], false);
            }
        }
    }

    #[test]
    fn cdp_input_tracks_complete_and_partial_sequences_without_outcome_claims() {
        for complete in [true, false] {
            let responses = if complete {
                vec![Some(json!({})), Some(json!({})), Some(json!({}))]
            } else {
                vec![Some(json!({})), None]
            };
            let mock = MockCdp::start(responses);
            let result = dom_input_dispatch(&mock.target, "click", json!({"x":0,"y":0}).as_object().unwrap());
            let requests = mock.finish();
            assert_eq!(requests[0]["params"]["type"], json!("mouseMoved"));
            assert_eq!(requests[1]["params"]["type"], json!("mousePressed"));
            let payload = match result {
                Ok(payload) if complete => {
                    assert_eq!(requests.len(), 3);
                    assert_eq!(requests[2]["params"]["type"], json!("mouseReleased"));
                    assert_eq!(payload["dispatched"], json!(true));
                    assert_eq!(payload["dispatchPrimitiveAcknowledgements"], json!(3));
                    assert_eq!(payload["partialDispatchPossible"], json!(false));
                    payload
                }
                Err(err) if !complete => {
                    assert_eq!(requests.len(), 2);
                    assert_eq!(err.payload["dispatched"], Value::Null);
                    assert_eq!(err.payload["dispatchPrimitiveAttempts"], json!(2));
                    assert_eq!(err.payload["dispatchPrimitiveAcknowledgements"], json!(1));
                    assert_eq!(err.payload["partialDispatchPossible"], json!(true));
                    assert_eq!(err.payload["cdpRequestWriteAttempted"], json!(true));
                    err.payload
                }
                result => panic!("unexpected CDP sequence result: {result:?}"),
            };
            assert_eq!(payload["route"], json!("cdp-input"));
            assert_eq!(payload["verified"], json!(false));
            assert_eq!(payload["visualChangeObserved"], Value::Null);
            assert_eq!(payload["pendingReleaseCount"], usize::from(!complete));
            assert_eq!(payload["cleanupDispatchAcknowledged"], if complete { Value::Null } else { json!(false) });
            assert_eq!(payload["backgroundSafe"], json!(
                complete && payload["foregroundPreserved"] == json!(true) && payload["cursorPreserved"] == json!(true)
            ));
        }
    }

    #[test]
    fn cdp_pointer_success_preserves_button_masks_and_no_cleanup() {
        for action in ["click", "rightClick", "doubleClick", "longPress", "drag"] {
            for (button, mask) in [("left", 1), ("right", 2), ("middle", 4)] {
                let count = if matches!(action, "doubleClick" | "drag") { 5 } else { 3 };
                let mock = MockCdp::start(vec![Some(json!({})); count]);
                let result = dom_input_dispatch(&mock.target, action, json!({
                    "x": 10, "y": 20, "button": button, "toX": 30, "toY": 40,
                    "steps": 2, "durationMs": if action == "longPress" { 10 } else { 0 },
                }).as_object().unwrap());
                let requests = mock.finish();
                let payload = result.unwrap();
                assert_eq!(requests.len(), count, "{action}/{button}: {requests:?}");
                for (index, request) in requests.iter().enumerate() {
                    assert_eq!(request["method"], json!("Input.dispatchMouseEvent"));
                    let event = &request["params"];
                    let pressed = event["type"] == json!("mousePressed")
                        || event["type"] == json!("mouseMoved") && index > 0;
                    assert_eq!(event.get("buttons").cloned().unwrap_or_else(|| json!(0)),
                        json!(if pressed { mask } else { 0 }),
                        "{action}/{button}: {request:?}");
                    if index > 0 {
                        assert_eq!(event["button"], json!(button));
                    }
                }
                assert_eq!(payload["dispatched"], json!(true));
                assert_eq!(payload["dispatchPrimitiveAttempts"], json!(count));
                assert_eq!(payload["dispatchPrimitiveAcknowledgements"], json!(count));
                assert_eq!(payload["cleanupAttempted"], json!(false));
                assert_eq!(payload["cleanupPrimitiveAttempts"], json!(0));
                assert_eq!(payload["cleanupPrimitiveAcknowledgements"], json!(0));
                assert_eq!(payload["cleanupDispatchAcknowledged"], Value::Null);
                assert_eq!(payload["pendingReleaseCount"], json!(0));
                assert_eq!(payload["cleanupErrors"], json!([]));
                assert_eq!(payload["inputStateVerified"], json!(false));
                assert_eq!(payload["verified"], json!(false));
            }
        }
        let mock = MockCdp::start(vec![Some(json!({})); 3]);
        let payload = dom_input_dispatch(&mock.target, "rightClick", json!({"x":0,"y":0}).as_object().unwrap()).unwrap();
        let requests = mock.finish();
        assert_eq!(requests[1]["params"]["button"], json!("right"));
        assert_eq!(requests[1]["params"]["buttons"], json!(2));
        assert_eq!(payload["pendingReleaseCount"], json!(0));
    }

    #[test]
    fn cdp_pointer_failed_press_releases_only_attempted_button() {
        for action in ["click", "rightClick", "doubleClick", "longPress", "drag"] {
            let mock = MockCdp::start(vec![Some(json!({})), None, Some(json!({}))]);
            let result = dom_input_dispatch(&mock.target, action, json!({
                "x": 10, "y": 20, "button": "right", "toX": 30, "toY": 40,
                "steps": 2, "durationMs": 10,
            }).as_object().unwrap());
            let requests = mock.finish();
            let error = result.unwrap_err();
            assert_eq!(requests.len(), 3, "{action}: {requests:?}");
            assert_eq!(requests[0]["params"]["type"], json!("mouseMoved"));
            assert_eq!(requests[1]["params"]["type"], json!("mousePressed"));
            assert_eq!(requests[2]["method"], json!("Input.dispatchMouseEvent"));
            assert_eq!(requests[2]["params"], json!({
                "type": "mouseReleased", "x": 10.0, "y": 20.0, "button": "right",
                "buttons": 0, "clickCount": 1,
            }));
            assert_eq!(error.code, "provider_unavailable");
            assert!(error.message.starts_with("CDP WS read header failed:"));
            assert_eq!(error.payload["cdpRequestWriteAttempted"], json!(true));
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(2));
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(1));
            assert_eq!(error.payload["dispatched"], Value::Null);
            assert_eq!(error.payload["partialDispatchPossible"], json!(true));
            assert_eq!(error.payload["cleanupAttempted"], json!(true));
            assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(1));
            assert_eq!(error.payload["cleanupPrimitiveAcknowledgements"], json!(1));
            assert_eq!(error.payload["cleanupDispatchAcknowledged"], json!(true));
            assert_eq!(error.payload["pendingReleaseCount"], json!(0));
            assert_eq!(error.payload["cleanupErrors"], json!([]));
            assert_eq!(error.payload["inputStateVerified"], json!(false));
            assert_eq!(error.payload["verified"], json!(false));
        }
    }

    #[test]
    fn cdp_pointer_failed_second_click_retains_click_count() {
        let mock = MockCdp::start(vec![Some(json!({})), Some(json!({})), Some(json!({})),
            None, Some(json!({}))]);
        let result = dom_input_dispatch(&mock.target, "doubleClick",
            json!({ "x": 10, "y": 20, "button": "middle" }).as_object().unwrap());
        let requests = mock.finish();
        let error = result.unwrap_err();
        assert_eq!(requests.len(), 5, "{requests:?}");
        assert_eq!(requests[2]["params"]["type"], json!("mouseReleased"));
        assert_eq!(requests[2]["params"]["clickCount"], json!(1));
        assert_eq!(requests[3]["params"]["type"], json!("mousePressed"));
        assert_eq!(requests[3]["params"]["clickCount"], json!(2));
        assert_eq!(requests[4]["params"], json!({
            "type": "mouseReleased", "x": 10.0, "y": 20.0, "button": "middle",
            "buttons": 0, "clickCount": 2,
        }));
        assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(4));
        assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(3));
        assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(1));
        assert_eq!(error.payload["cleanupPrimitiveAcknowledgements"], json!(1));
        assert_eq!(error.payload["pendingReleaseCount"], json!(0));
        assert_eq!(error.payload["verified"], json!(false));
    }

    #[test]
    fn cdp_pointer_failed_drag_move_releases_at_attempted_endpoint() {
        for (button, mask) in [("left", 1), ("right", 2), ("middle", 4)] {
            let mock = MockCdp::start(vec![Some(json!({})), Some(json!({})),
                None, Some(json!({}))]);
            let result = dom_input_dispatch(&mock.target, "drag", json!({
                "x": 10, "y": 20, "toX": 30, "toY": 40, "button": button,
                "steps": 2, "durationMs": 0,
            }).as_object().unwrap());
            let requests = mock.finish();
            let error = result.unwrap_err();
            assert_eq!(requests.len(), 4, "{button}: {requests:?}");
            assert_eq!(requests[2]["params"], json!({
                "type": "mouseMoved", "x": 20.0, "y": 30.0, "button": button, "buttons": mask,
            }));
            assert_eq!(requests[3]["params"], json!({
                "type": "mouseReleased", "x": 20.0, "y": 30.0, "button": button,
                "buttons": 0, "clickCount": 1,
            }));
            assert_eq!(error.code, "provider_unavailable");
            assert!(error.message.starts_with("CDP WS read header failed:"));
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(3));
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(2));
            assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(1));
            assert_eq!(error.payload["cleanupPrimitiveAcknowledgements"], json!(1));
            assert_eq!(error.payload["pendingReleaseCount"], json!(0));
            assert_eq!(error.payload["verified"], json!(false));
        }
    }

    #[test]
    fn cdp_pointer_failed_release_and_cleanup_keep_original_failure() {
        let mock = MockCdp::start(vec![Some(json!({})), Some(json!({})), None, None]);
        let result = dom_input_dispatch(&mock.target, "click",
            json!({ "x": 10, "y": 20, "button": "middle" }).as_object().unwrap());
        let requests = mock.finish();
        let error = result.unwrap_err();
        assert_eq!(requests.len(), 4, "{requests:?}");
        assert_eq!(requests[2]["params"], requests[3]["params"]);
        assert_eq!(requests[3]["params"]["type"], json!("mouseReleased"));
        assert_eq!(requests[3]["params"]["button"], json!("middle"));
        assert_eq!(requests[3]["params"]["buttons"], json!(0));
        assert_eq!(error.code, "provider_unavailable");
        assert!(error.message.starts_with("CDP WS read header failed:"));
        assert_eq!(error.payload["cdpRequestWriteAttempted"], json!(true));
        assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(3));
        assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(2));
        assert_eq!(error.payload["dispatched"], Value::Null);
        assert_eq!(error.payload["partialDispatchPossible"], json!(true));
        assert_eq!(error.payload["cleanupAttempted"], json!(true));
        assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(1));
        assert_eq!(error.payload["cleanupPrimitiveAcknowledgements"], json!(0));
        assert_eq!(error.payload["cleanupDispatchAcknowledged"], json!(false));
        assert_eq!(error.payload["pendingReleaseCount"], json!(1));
        let cleanup_errors = error.payload["cleanupErrors"].as_array().unwrap();
        assert_eq!(cleanup_errors.len(), 1);
        assert_eq!(cleanup_errors[0]["button"], json!("middle"));
        assert_eq!(cleanup_errors[0]["cdpRequestWriteAttempted"], json!(true));
        assert_eq!(cleanup_errors[0]["cdpCallTimeoutMs"], json!(2500));
        assert!(cleanup_errors[0]["cdpCallElapsedMs"].as_u64().is_some());
        assert_eq!(cleanup_errors[0]["cdpCallDeadlineExceeded"], json!(false));
        assert_eq!(error.payload["inputStateVerified"], json!(false));
        assert_eq!(error.payload["verified"], json!(false));
    }

    #[test]
    fn cdp_pointer_pre_write_failure_does_not_release_unattempted_button() {
        let mock = MockCdp::start(vec![Some(json!({}))]);
        let result = dom_input_dispatch(&mock.target, "click", json!({"x":0,"y":0}).as_object().unwrap());
        let requests = mock.finish();
        let error = result.unwrap_err();
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert_eq!(requests[0]["params"]["type"], json!("mouseMoved"));
        assert_eq!(error.code, "provider_unavailable");
        assert_eq!(error.payload["cdpRequestWriteAttempted"], json!(false));
        assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(2));
        assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(1));
        assert_eq!(error.payload["dispatched"], Value::Null);
        assert_eq!(error.payload["partialDispatchPossible"], json!(true));
        assert_eq!(error.payload["cleanupAttempted"], json!(false));
        assert_eq!(error.payload["cleanupPrimitiveAttempts"], json!(0));
        assert_eq!(error.payload["cleanupPrimitiveAcknowledgements"], json!(0));
        assert_eq!(error.payload["cleanupDispatchAcknowledged"], Value::Null);
        assert_eq!(error.payload["pendingReleaseCount"], json!(0));
        assert_eq!(error.payload["cleanupErrors"], json!([]));
        assert_eq!(error.payload["inputStateVerified"], json!(false));
        assert_eq!(error.payload["verified"], json!(false));
    }

    #[test]
    fn cdp_scroll_missing_endpoint_retains_default_deltas_before_dispatch() {
        let missing = dom_input_dispatch(&JsonObject::new(), "scroll",
            json!({"x": 4, "y": 5}).as_object().unwrap()).unwrap_err();
        assert_eq!(missing.payload["dispatched"], false);
        assert_eq!(missing.payload["dispatchPrimitiveAttempts"], 0);
        assert_eq!(missing.payload["deltaX"], 0);
        assert_eq!(missing.payload["deltaY"], -120);
    }

    #[test]
    fn cdp_scroll_unconfirmed_reply_preserves_tool_direction_and_session_observations() {
        for reply in [None, Some(json!({"id":1})), Some(json!({"id":1,"result":null})),
            Some(json!({"id":1,"result":[]})), Some(json!({"id":1,"error":{"code":-1},"result":{}}))] {
            assert_unconfirmed_scroll(MockCdp::start_raw(vec![reply]));
        }
    }

    fn assert_unconfirmed_scroll(mock: MockCdp) {
        let runtime = crate::runtime::Runtime::new(RuntimeEnv::new());
        runtime.set_target("wheel", mock.target.clone());
        let result = runtime.run_tool("action.interact", &json!({
            "targetId": "wheel", "action": "scroll", "x":0, "y":0, "deltaX": -15, "deltaY": 120,
        }));
        let requests = mock.finish();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["params"]["deltaX"], json!(-15.0));
        assert_eq!(requests[0]["params"]["deltaY"], json!(-120.0));
        assert_eq!(result["ok"], false);
        let ev = &result["evidence"];
        assert_eq!(ev.get("dispatched"), Some(&Value::Null));
        assert_eq!(ev["cdpRequestWriteAttempted"], true);
        assert_eq!(ev["partialDispatchPossible"], true);
        assert_eq!(ev["dispatchPrimitiveAttempts"], 1);
        assert_eq!(ev["dispatchPrimitiveAcknowledgements"], 0);
        assert_eq!(ev["verified"], false);
        assert_eq!(ev.get("visualChangeObserved"), Some(&Value::Null));
        assert!(ev.get("foregroundPreserved").is_some());
        assert!(ev.get("cursorPreserved").is_some());
        assert_eq!(ev["deltaX"], -15);
        assert_eq!(ev["deltaY"], 120);
        assert_eq!(result["error"]["recoverable"], false);
    }

    #[test]
    fn cdp_pointer_runtime_retains_release_cleanup_evidence() {
        for complete in [true, false] {
            let mock = MockCdp::start(vec![Some(json!({})),
                if complete { Some(json!({})) } else { None }, Some(json!({}))]);
            let runtime = crate::runtime::Runtime::new(RuntimeEnv::new());
            runtime.set_target("fixture", mock.target.clone());
            let result = runtime.run_tool("action.interact", &json!({
                "targetId": "fixture", "action": "click", "button": "right",
                "x": 10, "y": 20, "executionMode": "background",
            }));
            let requests = mock.finish();
            assert_eq!(requests.len(), 3, "{requests:?}");
            assert_eq!(result["ok"], json!(complete), "{result:?}");
            for section in if complete { vec!["data", "evidence"] } else { vec!["evidence"] } {
                assert_eq!(result[section]["button"], "right");
                assert_eq!(result[section]["cleanupAttempted"], json!(!complete));
                assert_eq!(result[section]["cleanupPrimitiveAttempts"], json!(usize::from(!complete)));
                assert_eq!(result[section]["cleanupPrimitiveAcknowledgements"], json!(usize::from(!complete)));
                assert_eq!(result[section]["cleanupDispatchAcknowledged"], if complete { Value::Null } else { json!(true) });
                assert_eq!(result[section]["pendingReleaseCount"], json!(0));
                assert_eq!(result[section]["cleanupErrors"], json!([]));
                assert_eq!(result[section]["inputStateVerified"], json!(false));
                assert_eq!(result[section]["verified"], json!(false));
                assert_eq!(result[section]["dispatched"], if complete { json!(true) } else { Value::Null });
                assert_eq!(result[section]["dispatchPrimitiveAttempts"], json!(if complete { 3 } else { 2 }));
                assert_eq!(result[section]["dispatchPrimitiveAcknowledgements"], json!(if complete { 3 } else { 1 }));
                if !complete {
                    assert_eq!(result[section]["cdpCallTimeoutMs"], json!(2500));
                    assert!(result[section]["cdpCallElapsedMs"].as_u64().is_some());
                    assert_eq!(result[section]["cdpCallDeadlineExceeded"], json!(false));
                }
                assert!(result[section].get("foregroundPreserved").is_some());
                assert!(result[section].get("cursorPreserved").is_some());
            }
        }
    }

    #[test]
    fn cdp_pointer_unconfirmed_cleanup_keeps_release_pending() {
        let mock = MockCdp::start_raw(vec![
            Some(json!({ "id": 1, "result": {} })),
            Some(json!({ "id": 1, "result": {} })),
            Some(json!({ "id": 1, "result": null })),
            Some(json!({ "id": 1 })),
        ]);
        let runtime = crate::runtime::Runtime::new(RuntimeEnv::new());
        runtime.set_target("fixture", mock.target.clone());
        let result = runtime.run_tool("action.interact", &json!({
            "targetId": "fixture", "action": "click", "button": "right",
            "x": 10, "y": 20, "executionMode": "background",
        }));
        let requests = mock.finish();
        assert_eq!(requests.len(), 4, "{requests:?}");
        assert_eq!(requests[2]["params"]["type"], "mouseReleased");
        assert_eq!(requests[3]["params"]["type"], "mouseReleased");
        assert_eq!(result["ok"], false, "{result:?}");
        let evidence = &result["evidence"];
        assert_eq!(evidence["cleanupAttempted"], true);
        assert_eq!(evidence["cleanupPrimitiveAttempts"], 1);
        assert_eq!(evidence["cleanupPrimitiveAcknowledgements"], 0);
        assert_eq!(evidence["cleanupDispatchAcknowledged"], false);
        assert_eq!(evidence["pendingReleaseCount"], 1);
        assert_eq!(evidence["cleanupErrors"][0]["cdpRequestWriteAttempted"], true);
        assert_eq!(evidence["dispatchPrimitiveAttempts"], 3);
        assert_eq!(evidence["dispatchPrimitiveAcknowledgements"], 2);
        assert_eq!(evidence["dispatched"], Value::Null);
        assert_eq!(evidence["partialDispatchPossible"], true);
        assert_eq!(evidence["backgroundSafe"], false);
        assert_eq!(evidence["inputStateVerified"], false);
        assert_eq!(evidence["verified"], false);
        assert!(evidence.get("foregroundPreserved").is_some());
        assert!(evidence.get("cursorPreserved").is_some());
    }

    #[test]
    fn dom_select_reports_same_item_observations_separately_from_dispatch() {
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS".into(), "1".into());
        for (before, after, change, verified) in [
            (false, json!(true), json!(true), true),
            (true, json!(true), json!(false), true),
            (false, json!(false), json!(false), false),
            (true, json!(false), json!(true), false),
            (true, Value::Null, Value::Null, false),
            (false, json!("true"), Value::Null, false),
        ] {
            let mock = MockCdp::start(vec![Some(json!({"result":{"value":{
                "ok":true, "dispatched":true, "selectedBefore":before, "selectedAfter":after,
            }}}))]);
            let runtime = crate::runtime::Runtime::new(env.clone());
            runtime.set_target("fixture", mock.target.clone());
            let result = runtime.run_tool("action.select", &json!({"targetId":"fixture", "value":""}));
            assert_eq!(mock.finish().len(), 1);
            assert_eq!(result["ok"], true);
            for section in ["data", "evidence"] {
                let view = &result[section];
                assert_eq!(view["dispatched"], true);
                assert_eq!(view["verificationMethod"], "dom_selection_readback");
                assert_eq!(view["selectionMatchMode"], "option-value");
                assert_eq!(view["itemSelectedBefore"], before);
                assert_eq!(view.get("itemSelectedAfter"), Some(&json!(after.as_bool())));
                assert_eq!(view.get("selectionChangeObserved"), Some(&change));
                assert_eq!(view["selectionVerified"], verified);
                assert_eq!(view["verified"], false);
                assert_eq!(view["visualChangeObserved"], Value::Null);
            }
        }
    }

    #[test]
    fn dom_select_rejections_do_not_acknowledge_or_fall_back() {
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS".into(), "1".into());
        for reason in ["unsupported_target", "target_not_found", "ambiguous_target"] {
            let mock = MockCdp::start(vec![Some(json!({"result":{"value":{
                "ok":false, "dispatched":false, "reason":reason,
            }}}))]);
            let runtime = crate::runtime::Runtime::new(env.clone());
            runtime.set_target("fixture", mock.target.clone());
            let result = runtime.run_tool("action.select", &json!({"targetId":"fixture", "value":"unknown"}));
            assert_eq!(mock.finish().len(), 1);
            assert_eq!(result["ok"], false);
            assert_eq!(result["error"]["code"], reason);
            let evidence = &result["evidence"];
            assert_eq!(evidence["provider"], "dom");
            assert_eq!(evidence["route"], "dom-script");
            assert_eq!(evidence["dispatched"], false);
            assert_eq!(evidence["dispatchStage"], "not_dispatched");
            assert_eq!(evidence["fallbackAttempted"], false);
            assert_eq!(evidence["verified"], false);
            assert!(evidence.get("foregroundPreserved").is_some());
            assert!(evidence.get("cursorPreserved").is_some());
        }
    }

    #[test]
    fn dom_rejected_form_actions_report_no_mutation_and_the_live_control_state() {
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS".into(), "1".into());
        for (tool, reason) in [
            ("action.setValue", "disabled"),
            ("action.setValue", "read_only"),
            ("action.setValue", "unsupported_control"),
            ("action.click", "disabled"),
        ] {
            let mock = MockCdp::start(vec![Some(json!({"result":{"value":{
                "ok":false, "dispatched":false, "reason":"unsupported_target", "blockedBy":reason,
            }}}))]);
            let runtime = crate::runtime::Runtime::new(env.clone());
            runtime.set_target("fixture", mock.target.clone());
            let mut args = json!({"targetId":"fixture"});
            if tool == "action.setValue" {
                args["value"] = json!("private-edit");
            }
            let result = runtime.run_tool(tool, &args);
            assert_eq!(mock.finish().len(), 1);
            assert_eq!(result["ok"], false);
            assert_eq!(result["error"]["code"], "unsupported_target");
            let evidence = &result["evidence"];
            assert_eq!(evidence["domActionBlockedReason"], reason);
            assert_eq!(evidence["dispatchPrimitiveAcknowledgements"], 0);
            assert_eq!(evidence["dispatched"], false);
            assert_eq!(evidence["partialDispatchPossible"], false);
            assert_eq!(evidence["fallbackAttempted"], false);
            assert!(!evidence.to_string().contains("private-edit"));
        }
    }

    #[test]
    fn dom_action_does_not_turn_a_missing_value_into_an_explicit_clear() {
        for action in ["setValue", "select"] {
            let ack = json!({"result":{"value":{"ok":true, "dispatched":true}}});
            let mock = MockCdp::start(vec![Some(ack)]);
            let missing = dom_action(&mock.target, action, None, None, 1).unwrap_err();
            assert_eq!(missing.code, "validation_failed");
            assert_eq!(missing.payload["inputPath"], "$.value");
            assert_eq!(missing.payload["dispatchPrimitiveAttempts"], 0);
            let clear = dom_action(&mock.target, action, Some(""), None, 1).unwrap();
            assert_eq!(clear["dispatched"], true);
            assert_eq!(mock.finish().len(), 1);
        }
    }

    #[test]
    fn dom_set_value_reports_lossy_input_before_mutation_without_echoing_text() {
        let mock = MockCdp::start(vec![Some(json!({"result":{"value":{
            "ok":false, "dispatched":false, "reason":"validation_failed", "blockedBy":"value_would_change",
        }}}))]);
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS".into(), "1".into());
        let runtime = crate::runtime::Runtime::new(env);
        runtime.set_target("fixture", mock.target.clone());
        let result = runtime.run_tool("action.setValue", &json!({
            "targetId":"fixture", "value":"private-edit",
        }));
        assert_eq!(mock.finish().len(), 1);
        let summary = crate::result::apply_evidence_level(result.clone(), Some("summary"), None);
        for view in [result, summary] {
            assert_eq!(view["ok"], false);
            assert_eq!(view["error"]["code"], "validation_failed");
            let evidence = &view["evidence"];
            assert_eq!(evidence["inputPath"], "$.value");
            assert_eq!(evidence["domActionBlockedReason"], "value_would_change");
            assert_eq!(evidence["dispatched"], false);
            assert_eq!(evidence["dispatchPrimitiveAcknowledgements"], 0);
            assert_eq!(evidence["partialDispatchPossible"], false);
            assert_eq!(evidence["fallbackAttempted"], false);
            assert!(view["error"]["nextAction"].as_str().unwrap().contains("value"));
            assert!(!serde_json::to_string(&view).unwrap().contains("private-edit"));
        }
    }

    #[test]
    fn dom_set_value_separates_ack_change_and_match_without_returning_text() {
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS".into(), "1".into());
        for (before, changed, matched, observed) in [
            (true, json!(true), json!(true), true),
            (true, json!(false), json!(true), true),
            (true, json!(true), json!(false), true),
            (true, json!(false), json!(false), true),
            (true, Value::Null, Value::Null, false),
            (false, json!(true), json!(true), false),
            (true, json!("invalid"), json!(true), false),
        ] {
            let mock = MockCdp::start(vec![Some(json!({"result":{"value":{
                "ok":true, "dispatched":true, "beforeObserved":before,
                "changed":changed, "matched":matched, "raw":"private-before",
            }}}))]);
            let runtime = crate::runtime::Runtime::new(env.clone());
            runtime.set_target("fixture", mock.target.clone());
            let result = runtime.run_tool("action.setValue", &json!({"targetId":"fixture", "value":"private-after"}));
            assert_eq!(mock.finish().len(), 1);
            assert_eq!(result["ok"], true);
            for section in ["data", "evidence"] {
                let view = &result[section];
                assert_eq!(view["dispatched"], true);
                assert_eq!(view["verificationMethod"], "dom_value_readback");
                assert_eq!(view["valueReadBefore"], if before { "observed" } else { "unavailable" });
                assert_eq!(view["valueReadAfter"], if observed { "observed" } else { "unavailable" });
                assert_eq!(view.get("valueChangeObserved"), Some(if observed { &changed } else { &Value::Null }));
                assert_eq!(view.get("expectedValueObserved"), Some(if observed { &matched } else { &Value::Null }));
                assert_eq!(view["valueVerified"], observed && matched.as_bool() == Some(true));
                assert_eq!(view["verified"], false);
                assert_eq!(view["visualChangeObserved"], Value::Null);
                assert!(!view.to_string().contains("private-"));
            }
        }
    }

    #[test]
    fn legacy_dom_tools_copy_dispatch_and_session_evidence_to_both_result_sections() {
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS".to_string(), "1".to_string());
        for tool in ["action.click", "action.scroll", "action.setValue", "action.select"] {
            let mock = MockCdp::start(vec![Some(json!({
                "result": { "value": { "ok": true, "dispatched": true } }
            }))]);
            let runtime = crate::runtime::Runtime::new(env.clone());
            runtime.set_target("fixture", mock.target.clone());
            let args = match tool {
                "action.click" => json!({ "targetId": "fixture" }),
                "action.scroll" => json!({ "targetId": "fixture", "direction": "left" }),
                _ => json!({ "targetId": "fixture", "value": "fixture" }),
            };
            let result = runtime.run_tool(tool, &args);
            let requests = mock.finish();
            assert_eq!(requests.len(), 1, "{tool}: {result:?}");
            assert_eq!(result["ok"], json!(true), "{tool}: {result:?}");
            for section in ["data", "evidence"] {
                assert_eq!(result[section]["route"], json!("dom-script"));
                assert_eq!(result[section]["dispatched"], json!(true));
                assert_eq!(result[section]["dispatchPrimitiveAcknowledgements"], json!(1));
                assert_eq!(result[section]["verified"], json!(false));
                assert_eq!(result[section]["visualChangeObserved"], Value::Null);
                assert!(result[section].get("foregroundPreserved").is_some());
                assert!(result[section].get("cursorPreserved").is_some());
            }
            assert_eq!(result["data"]["backgroundSafe"], result["evidence"]["backgroundSafe"]);
        }
    }

    fn build_server_frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let b0 = if fin { 0x80 } else { 0x00 } | (opcode & 0x0f);
        out.push(b0);
        let len = payload.len();
        if len < 126 {
            out.push(len as u8);
        } else if len <= 65535 {
            out.push(126);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            out.push(127);
            out.extend_from_slice(&(len as u64).to_be_bytes());
        }
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn parse_loopback_host_port_blocks_remote_hosts() {
        assert!(parse_loopback_host_port("http://127.0.0.1:9222/json/list").is_ok());
        assert!(parse_loopback_host_port("ws://localhost:9222/devtools/page/1").is_ok());
        assert!(parse_loopback_host_port("ws://[::1]:9222/devtools/page/1").is_ok());
        let err = parse_loopback_host_port("http://example.com:9222/json/list").unwrap_err();
        assert_eq!(err.code, "permission_boundary");
    }

    #[test]
    fn connect_loopback_with_deadline_fails_on_closed_port() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let err = connect_loopback_with_deadline(
            "127.0.0.1", port, CdpDeadline::new(Duration::from_millis(200)),
        ).unwrap_err();
        assert_eq!(err.code, "provider_unavailable");
    }

    #[test]
    fn ws_read_text_message_handles_fragments_and_interleaved_ping() {
        let mut wire = Vec::new();
        // First text fragment (FIN=0)
        wire.extend_from_slice(&build_server_frame(false, WS_OPCODE_TEXT, b"{\"hello\":"));
        // Interleaved Ping control frame
        wire.extend_from_slice(&build_server_frame(true, WS_OPCODE_PING, b"ping-1"));
        // Final continuation fragment (FIN=1)
        wire.extend_from_slice(&build_server_frame(true, WS_OPCODE_CONT, b"\"world\"}"));

        let mut reader = Cursor::new(wire);
        let mut writer = Vec::new();
        let msg = ws_read_text_message(&mut reader, &mut writer, 1024).unwrap();
        assert_eq!(msg, "{\"hello\":\"world\"}");

        // Verify client sent a masked Pong with matching payload
        let mut pong_reader = Cursor::new(writer);
        let pong = ws_read_raw_frame(&mut pong_reader, 1024).unwrap();
        assert!(pong.fin);
        assert_eq!(pong.opcode, WS_OPCODE_PONG);
        assert_eq!(pong.payload, b"ping-1");
    }

    #[test]
    fn ws_read_text_message_reports_close_frame_cleanly() {
        let mut close_payload = Vec::new();
        close_payload.extend_from_slice(&1000u16.to_be_bytes());
        close_payload.extend_from_slice(b"normal");
        let wire = build_server_frame(true, WS_OPCODE_CLOSE, &close_payload);

        let mut reader = Cursor::new(wire);
        let mut writer = Vec::new();
        let err = ws_read_text_message(&mut reader, &mut writer, 1024).unwrap_err();
        assert_eq!(err.code, "provider_unavailable");
        assert!(err.message.contains("1000"));
        assert!(err.message.contains("normal"));
    }

    #[test]
    fn ws_read_text_message_rejects_oversized_frame_header() {
        // Declare a 64-bit payload length of 100 MB without sending body bytes.
        let mut wire = vec![0x81, 127];
        wire.extend_from_slice(&(100u64 * 1024 * 1024).to_be_bytes());

        let mut reader = Cursor::new(wire);
        let mut writer = Vec::new();
        let err = ws_read_text_message(&mut reader, &mut writer, 4096).unwrap_err();
        assert_eq!(err.code, "provider_unavailable");
        assert!(err.message.contains("exceeds limit"));
    }

    #[test]
    fn ws_cdp_call_roundtrips_ping_and_fragmented_response() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            // Read HTTP upgrade request
            let mut client_key = String::new();
            loop {
                let mut line = String::new();
                let n = reader.read_line(&mut line).unwrap();
                if n == 0 || line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("sec-websocket-key")
                {
                    client_key = v.trim().to_string();
                }
            }
            let accept = ws_accept_key(&client_key);
            stream
                .write_all(format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                ).as_bytes())
                .unwrap();

            // Read client CDP request frame
            let req_frame = ws_read_raw_frame(&mut reader, 65536).unwrap();
            assert_eq!(req_frame.opcode, WS_OPCODE_TEXT);
            let req_json: Value = serde_json::from_slice(&req_frame.payload).unwrap();
            assert_eq!(req_json["id"], json!(1));
            assert_eq!(req_json["method"], json!("Runtime.evaluate"));

            // Send Ping and verify client replies with Pong
            stream
                .write_all(&build_server_frame(true, WS_OPCODE_PING, b"hb"))
                .unwrap();
            let pong = ws_read_raw_frame(&mut reader, 1024).unwrap();
            assert_eq!(pong.opcode, WS_OPCODE_PONG);
            assert_eq!(pong.payload, b"hb");

            // Send fragmented JSON response
            let p1 = build_server_frame(false, WS_OPCODE_TEXT, b"{\"id\":1,\"result\":");
            let p2 = build_server_frame(true, WS_OPCODE_CONT, b"{\"value\":{\"ok\":true}}}");
            stream.write_all(&p1).unwrap();
            stream.write_all(&p2).unwrap();
            stream.flush().unwrap();
        });

        let url = format!("ws://{addr}/devtools/page/test");
        let res = ws_cdp_call(&url, "Runtime.evaluate", json!({ "expression": "1+1" })).unwrap();
        assert_eq!(res["value"]["ok"], json!(true));
        server.join().unwrap();
    }

    fn check_cdp_transport_deadline(mode: &'static str, delay: Duration, expires: bool) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let server = thread::spawn(move || {
            let mut observation = json!({
                "connectionAccepted": false, "commandObserved": false,
                "partsSent": 0, "pongsObserved": 0, "resultSent": false,
            });
            let result = (|| -> Result<(), String> {
                let accept_deadline = std::time::Instant::now()
                    + CDP_TIMEOUT + Duration::from_secs(2);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            if std::time::Instant::now() >= accept_deadline {
                                return Err("bounded fixture accept expired".to_string());
                            }
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(error) => return Err(error.to_string()),
                    }
                };
                observation["connectionAccepted"] = json!(true);
                stream.set_nonblocking(false).map_err(|e| e.to_string())?;
                stream.set_read_timeout(Some(CDP_TIMEOUT)).map_err(|e| e.to_string())?;
                stream.set_write_timeout(Some(Duration::from_millis(500)))
                    .map_err(|e| e.to_string())?;
                let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
                let mut key = String::new();
                loop {
                    let mut line = String::new();
                    let count = reader.read_line(&mut line).map_err(|e| e.to_string())?;
                    if count == 0 {
                        return Err("fixture peer closed before upgrade".to_string());
                    }
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("sec-websocket-key")
                    {
                        key = value.trim().to_string();
                    }
                }
                let upgrade = [
                    "HTTP/1.1 101 Switching Protocols\r\n".to_string(),
                    "Upgrade: websocket\r\n".to_string(),
                    "Connection: Upgrade\r\n".to_string(),
                    format!("Sec-WebSocket-Accept: {}\r\n", ws_accept_key(&key)),
                    "\r\n".to_string(),
                ];
                for part in &upgrade {
                    if mode == "handshake" {
                        thread::sleep(delay);
                    }
                    stream.write_all(part.as_bytes()).map_err(|e| e.to_string())?;
                    if mode == "handshake" {
                        observation["partsSent"] = json!(observation["partsSent"].as_u64().unwrap() + 1);
                    }
                }
                let request = ws_read_raw_frame(&mut reader, 65536).map_err(|e| e.message)?;
                let request: Value = serde_json::from_slice(&request.payload)
                    .map_err(|e| e.to_string())?;
                if request["method"] != json!("Runtime.evaluate") || request["id"] != json!(1) {
                    return Err("fixture received an unexpected command".to_string());
                }
                observation["commandObserved"] = json!(true);
                let notification = serde_json::to_vec(&json!({
                    "method": "Runtime.executionContextsCleared", "params": {},
                })).map_err(|e| e.to_string())?;
                let response = serde_json::to_vec(&json!({
                    "id": 1, "result": { "result": { "type": "number", "value": 2 } },
                })).map_err(|e| e.to_string())?;
                if mode == "notifications" {
                    for _ in 0..5 {
                        thread::sleep(delay);
                        stream.write_all(&build_server_frame(true, WS_OPCODE_TEXT, &notification))
                            .map_err(|e| e.to_string())?;
                        observation["partsSent"] = json!(observation["partsSent"].as_u64().unwrap() + 1);
                    }
                } else if mode == "fragments" {
                    stream.write_all(&build_server_frame(true, WS_OPCODE_TEXT, &notification))
                        .map_err(|e| e.to_string())?;
                    let chunk_size = response.len().div_ceil(5);
                    let chunks = response.chunks(chunk_size).collect::<Vec<_>>();
                    for (index, chunk) in chunks.iter().enumerate() {
                        thread::sleep(delay);
                        stream.write_all(&build_server_frame(true, WS_OPCODE_PING, b"hb"))
                            .map_err(|e| e.to_string())?;
                        stream.write_all(&build_server_frame(index + 1 == chunks.len(),
                            if index == 0 { WS_OPCODE_TEXT } else { WS_OPCODE_CONT }, chunk))
                            .map_err(|e| e.to_string())?;
                        observation["partsSent"] = json!(observation["partsSent"].as_u64().unwrap() + 1);
                        let pong = ws_read_raw_frame(&mut reader, 1024).map_err(|e| e.message)?;
                        if pong.opcode != WS_OPCODE_PONG || pong.payload != b"hb" {
                            return Err("fixture received an unexpected pong".to_string());
                        }
                        observation["pongsObserved"] = json!(observation["pongsObserved"].as_u64().unwrap() + 1);
                    }
                    observation["resultSent"] = json!(true);
                    return Ok(());
                }
                stream.write_all(&build_server_frame(true, WS_OPCODE_TEXT, &response))
                    .map_err(|e| e.to_string())?;
                observation["resultSent"] = json!(true);
                Ok(())
            })();
            observation["peerError"] = json!(result.err());
            observation
        });
        let started = std::time::Instant::now();
        let result = ws_cdp_call(&format!("ws://{addr}/devtools/page/deadline"), "Runtime.evaluate",
            json!({ "expression": "1+1", "returnByValue": true }));
        let elapsed = started.elapsed();
        // Join the bounded peer before assertions, including the pre-fix failure path.
        let peer = server.join().unwrap();
        println!("cdp-transport-deadline-probe={}", json!({
            "mode": mode, "delayMs": delay.as_millis(), "budgetMs": CDP_TIMEOUT.as_millis(),
            "elapsedMs": elapsed.as_millis(), "expectedExpiry": expires, "peer": peer,
            "callSucceeded": result.is_ok(),
            "failure": result.as_ref().err().map(|error| json!({
                "code": error.code, "message": error.message,
                "cdpRequestWriteAttempted": error.payload.get("cdpRequestWriteAttempted"),
                "cdpCallTimeoutMs": error.payload.get("cdpCallTimeoutMs"),
                "cdpCallElapsedMs": error.payload.get("cdpCallElapsedMs"),
                "cdpCallDeadlineExceeded": error.payload.get("cdpCallDeadlineExceeded"),
            })),
        }));
        assert_eq!(peer["connectionAccepted"], json!(true));
        if expires {
            let error = result.unwrap_err();
            assert_eq!(error.code, "provider_unavailable");
            assert_eq!(error.payload["cdpRequestWriteAttempted"], json!(mode != "handshake"));
            assert_eq!(error.payload["cdpCallTimeoutMs"], json!(2500));
            assert!(error.payload["cdpCallElapsedMs"].as_u64().unwrap()
                <= elapsed.as_millis() as u64);
            assert_eq!(error.payload["cdpCallDeadlineExceeded"],
                json!(error.payload["cdpCallElapsedMs"].as_u64().unwrap() >= 2500));
            assert_eq!(peer["commandObserved"], json!(mode != "handshake"));
            assert!(elapsed >= CDP_TIMEOUT.saturating_sub(Duration::from_millis(300)), "{elapsed:?}");
            assert!(elapsed < CDP_TIMEOUT + Duration::from_millis(750), "{elapsed:?}");
        } else {
            assert_eq!(result.unwrap()["result"]["value"], json!(2));
            assert_eq!(peer["commandObserved"], json!(true));
            assert_eq!(peer["resultSent"], json!(true));
            assert_eq!(peer["pongsObserved"], json!(5));
        }
    }

    #[test]
    fn cdp_transport_deadline_does_not_reset_for_notifications() {
        check_cdp_transport_deadline("notifications", Duration::from_millis(700), true);
    }

    #[test]
    fn cdp_transport_deadline_does_not_reset_for_fragments_and_ping() {
        check_cdp_transport_deadline("fragments", Duration::from_millis(700), true);
    }

    #[test]
    fn cdp_transport_deadline_stops_drip_handshake_before_command_write() {
        check_cdp_transport_deadline("handshake", Duration::from_millis(700), true);
    }

    #[test]
    fn cdp_transport_deadline_accepts_timely_notification_fragments_and_pong() {
        check_cdp_transport_deadline("fragments", Duration::from_millis(20), false);
    }

    #[test]
    fn cdp_transport_deadline_expired_write_does_not_attempt_command() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        let mut stream = CdpStream::new(stream, CdpDeadline::new(Duration::ZERO));
        let error = ws_write_text_frame(&mut stream, br#"{"id":1,"method":"Runtime.evaluate"}"#)
            .unwrap_err();
        assert!(error.message.contains("CDP transport deadline exceeded"));
        assert!(!stream.write_attempted);
        drop(stream);
        peer.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let mut byte = [0];
        assert_eq!(peer.read(&mut byte).unwrap(), 0);
    }

    #[test]
    fn cdp_transport_deadline_failure_metrics_reach_legacy_actions_and_capture() {
        let root = std::env::temp_dir().join(format!("wcm-cdp-metrics-{}", crate::result::trace_id()));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("screenshots")).unwrap();
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(), root.display().to_string());
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS".to_string(), "1".to_string());
        let mut results = Vec::new();
        for tool in ["action.click", "action.scroll", "action.setValue", "action.select", "screenshot.capture"] {
            let mock = MockCdp::start(vec![None]);
            let runtime = crate::runtime::Runtime::new(env.clone());
            runtime.set_target("fixture", mock.target.clone());
            let args = match tool {
                "screenshot.capture" => json!({ "targetId": "fixture", "includePixels": false }),
                "action.click" => json!({ "targetId": "fixture" }),
                "action.scroll" => json!({ "targetId": "fixture", "direction": "left" }),
                _ => json!({ "targetId": "fixture", "value": "fixture" }),
            };
            let result = runtime.run_tool(tool, &args);
            results.push((tool, result, mock.finish()));
        }
        std::fs::remove_dir(root.join("screenshots")).unwrap();
        std::fs::remove_dir(root).unwrap();
        for (tool, result, requests) in results {
            assert_eq!(requests.len(), 1, "{tool}: {result:?}");
            assert_eq!(result["ok"], json!(false), "{tool}: {result:?}");
            assert_eq!(result["error"]["code"], json!("provider_unavailable"));
            let evidence = &result["evidence"];
            assert_eq!(evidence["route"], json!(if tool == "screenshot.capture" { "dom" } else { "dom-script" }));
            assert_eq!(evidence["provider"], "dom", "{tool}");
            assert_eq!(evidence["cdpRequestWriteAttempted"], json!(true));
            assert_eq!(evidence["cdpCallTimeoutMs"], json!(2500));
            assert!(evidence["cdpCallElapsedMs"].as_u64().is_some());
            assert_eq!(evidence["cdpCallDeadlineExceeded"], json!(false));
            assert_eq!(evidence["verified"], json!(false));
        }
    }

    #[test]
    fn ws_accept_key_matches_rfc6455_vector() {
        // RFC 6455 Section 1.3 test vector
        let key = BASE64_STANDARD.encode(b"the sample nonce");
        let expected_sha1: [u8; 20] = [
            0xb3, 0x7a, 0x4f, 0x2c, 0xc0, 0x62, 0x4f, 0x16, 0x90, 0xf6, 0x46, 0x06, 0xcf, 0x38,
            0x59, 0x45, 0xb2, 0xbe, 0xc4, 0xea,
        ];
        assert_eq!(ws_accept_key(&key), BASE64_STANDARD.encode(expected_sha1));
    }

    fn http_cdp_deadline_fixture<T>(
        mode: &'static str,
        delay: Duration,
        call: impl FnOnce(&str) -> T,
    ) -> (T, Value) {
        let body_parts: [&[u8]; 5] = [b"{\"", b"ok", b"\":", b"tr", b"ue}"];
        let parts: Vec<(Duration, &[u8])> = match mode {
            "headers" => vec![
                (delay, b"HTTP/1.1 200 OK\r\n"),
                (delay, b"Content-Type: application/json\r\n"),
                (delay, b"Content-Length: 11\r\n"),
                (delay, b"Connection: close\r\n"),
                (delay, b"\r\n"),
                (Duration::ZERO, b"{\"ok\":true}"),
            ],
            "content-length" | "eof" => {
                let head: &[u8] = if mode == "content-length" {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n"
                } else {
                    b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n"
                };
                let mut parts = vec![(Duration::ZERO, head)];
                parts.extend(body_parts.into_iter().map(|part| (delay, part)));
                parts
            }
            "chunked" => vec![
                (Duration::ZERO, b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"),
                (delay, b"b\r\n"),
                (delay, b"{\"ok\":"),
                (delay, b"true}"),
                (delay, b"\r\n0\r\n"),
                (delay, b"\r\n"),
            ],
            "status-error" => vec![(
                Duration::ZERO,
                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n",
            )],
            _ => panic!("unknown HTTP deadline fixture mode"),
        };
        http_reply_fixture(
            parts.into_iter().map(|(pause, part)| (pause, part.to_vec())).collect(),
            false,
            call,
        )
    }

    fn http_reply_fixture<T>(
        parts: Vec<(Duration, Vec<u8>)>,
        keep_open: bool,
        call: impl FnOnce(&str) -> T,
    ) -> (T, Value) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let (release, held) = std::sync::mpsc::sync_channel(1);
        let server = thread::spawn(move || {
            let mut observation = json!({
                "connectionAccepted": false, "requestObserved": false,
                "requestLine": null, "partsSent": 0, "configuredReplyFullySent": false,
            });
            let peer_result = (|| -> Result<(), String> {
                let accept_deadline = Instant::now() + Duration::from_secs(3);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            if Instant::now() >= accept_deadline {
                                return Err("bounded HTTP fixture accept expired".to_string());
                            }
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(error) => return Err(error.to_string()),
                    }
                };
                observation["connectionAccepted"] = json!(true);
                stream.set_nonblocking(false).map_err(|error| error.to_string())?;
                stream.set_read_timeout(Some(Duration::from_millis(500)))
                    .map_err(|error| error.to_string())?;
                stream.set_write_timeout(Some(Duration::from_millis(500)))
                    .map_err(|error| error.to_string())?;
                let mut request = BufReader::new(
                    stream.try_clone().map_err(|error| error.to_string())?,
                );
                let mut request_complete = false;
                for index in 0..8 {
                    let mut line = Vec::new();
                    let read = request.by_ref().take(4096).read_until(b'\n', &mut line)
                        .map_err(|error| error.to_string())?;
                    if read == 0 || !line.ends_with(b"\n") {
                        return Err("incomplete bounded HTTP fixture request".to_string());
                    }
                    if index == 0 {
                        observation["requestLine"] = json!(String::from_utf8_lossy(&line).trim());
                        if line != b"GET /json/list HTTP/1.1\r\n" {
                            return Err("unexpected HTTP fixture request".to_string());
                        }
                    }
                    if line == b"\r\n" {
                        request_complete = true;
                        break;
                    }
                }
                if !request_complete {
                    return Err("HTTP fixture request exceeded its header count".to_string());
                }
                observation["requestObserved"] = json!(true);
                for (index, (pause, part)) in parts.into_iter().enumerate() {
                    thread::sleep(pause);
                    stream.write_all(&part).map_err(|error| error.to_string())?;
                    observation["partsSent"] = json!(index + 1);
                }
                observation["configuredReplyFullySent"] = json!(true);
                if keep_open {
                    observation["clientReleaseObserved"] = json!(false);
                    held.recv_timeout(Duration::from_secs(2)).map_err(|error| error.to_string())?;
                    observation["clientReleaseObserved"] = json!(true);
                }
                Ok(())
            })();
            observation["peerError"] = json!(peer_result.err());
            observation
        });
        let result = call(&format!("http://{addr}/json/list"));
        let release_sent = keep_open.then(|| release.send(()).is_ok());
        // Join this finite owned peer before assertions, including the baseline failure path.
        let mut peer = server.join().unwrap();
        if keep_open {
            peer["clientReleaseSent"] = json!(release_sent);
        }
        (result, peer)
    }

    fn check_http_cdp_deadline(mode: &'static str, delay: Duration, expires: bool) {
        let budget = Duration::from_millis(500);
        let ((result, elapsed), peer) = http_cdp_deadline_fixture(mode, delay, |url| {
            let started = Instant::now();
            let result = http_get_json_with_timeout(url, budget);
            (result, started.elapsed())
        });
        println!("http-cdp-deadline-probe={}", json!({
            "mode": mode, "delayMs": delay.as_millis(), "budgetMs": budget.as_millis(),
            "elapsedMs": elapsed.as_millis(), "expectedExpiry": expires, "peer": peer,
            "callSucceeded": result.is_ok(),
            "failure": result.as_ref().err().map(|error| json!({
                "code": error.code, "message": error.message,
                "cdpHttpRequestWriteAttempted": error.payload.get("cdpHttpRequestWriteAttempted"),
                "cdpHttpTimeoutMs": error.payload.get("cdpHttpTimeoutMs"),
                "cdpHttpElapsedMs": error.payload.get("cdpHttpElapsedMs"),
                "cdpHttpDeadlineExceeded": error.payload.get("cdpHttpDeadlineExceeded"),
            })),
        }));
        assert_eq!(peer["connectionAccepted"], json!(true));
        assert_eq!(peer["requestObserved"], json!(true));
        if expires {
            let error = result.unwrap_err();
            assert_eq!(error.code, "provider_unavailable");
            assert_eq!(error.payload["cdpHttpRequestWriteAttempted"], json!(true));
            assert_eq!(error.payload["cdpHttpTimeoutMs"], json!(500));
            let recorded_ms = error.payload["cdpHttpElapsedMs"].as_u64().unwrap();
            assert!(recorded_ms <= elapsed.as_millis() as u64);
            assert_eq!(error.payload["cdpHttpDeadlineExceeded"], json!(recorded_ms >= 500));
            assert!(elapsed >= budget.saturating_sub(Duration::from_millis(150)), "{elapsed:?}");
            assert!(elapsed < budget + Duration::from_millis(350), "{elapsed:?}");
        } else {
            assert_eq!(result.unwrap(), json!({ "ok": true }));
            assert_eq!(peer["configuredReplyFullySent"], json!(true));
            assert_eq!(peer["peerError"], Value::Null);
        }
    }

    #[test]
    fn http_cdp_deadline_does_not_reset_for_headers() {
        check_http_cdp_deadline("headers", Duration::from_millis(160), true);
    }

    #[test]
    fn http_cdp_deadline_does_not_reset_for_content_length_body() {
        check_http_cdp_deadline("content-length", Duration::from_millis(160), true);
    }

    #[test]
    fn http_cdp_deadline_does_not_reset_for_chunked_body() {
        check_http_cdp_deadline("chunked", Duration::from_millis(160), true);
    }

    #[test]
    fn http_cdp_deadline_does_not_reset_for_eof_body() {
        check_http_cdp_deadline("eof", Duration::from_millis(160), true);
    }

    #[test]
    fn http_cdp_deadline_accepts_timely_headers_and_all_body_framings() {
        for mode in ["headers", "content-length", "chunked", "eof"] {
            check_http_cdp_deadline(mode, Duration::from_millis(20), false);
        }
    }

    #[test]
    fn http_cdp_deadline_expired_before_connect_has_no_request() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let error = http_get_json_with_timeout(
            &format!("http://{}/json/list", listener.local_addr().unwrap()), Duration::ZERO,
        ).unwrap_err();
        assert_eq!(error.code, "provider_unavailable");
        assert!(error.message.contains("CDP transport deadline exceeded"));
        assert_eq!(error.payload["cdpHttpRequestWriteAttempted"], json!(false));
        assert_eq!(error.payload["cdpHttpTimeoutMs"], json!(0));
        assert!(error.payload["cdpHttpElapsedMs"].as_u64().is_some());
        assert_eq!(error.payload["cdpHttpDeadlineExceeded"], json!(true));
        assert_eq!(listener.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    }

    #[test]
    fn http_cdp_deadline_failure_metrics_reach_runtime_without_ws_dispatch_fields() {
        let root = std::env::temp_dir().join(format!("wcm-http-metrics-{}", crate::result::trace_id()));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("screenshots")).unwrap();
        let (result, peer) = http_cdp_deadline_fixture("status-error", Duration::ZERO, |url| {
            let mut env = RuntimeEnv::new();
            env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(), root.display().to_string());
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER".to_string(), "1".to_string());
            env.insert("WINDOWS_CONTROL_MCP_DOM_CDP_URL".to_string(),
                url.strip_suffix("/json/list").unwrap().to_string());
            crate::runtime::Runtime::new(env).run_tool("dom.find", &json!({ "selector": "#fixture" }))
        });
        std::fs::remove_dir(root.join("screenshots")).unwrap();
        std::fs::remove_dir(root).unwrap();
        let evidence = &result["evidence"];
        println!("http-cdp-runtime-evidence={}", json!({
            "ok": result["ok"], "error": result["error"], "peer": peer,
            "provider": evidence["provider"],
            "cdpHttpRequestWriteAttempted": evidence["cdpHttpRequestWriteAttempted"],
            "cdpHttpTimeoutMs": evidence["cdpHttpTimeoutMs"],
            "cdpHttpElapsedMs": evidence["cdpHttpElapsedMs"],
            "cdpHttpDeadlineExceeded": evidence["cdpHttpDeadlineExceeded"],
        }));
        assert_eq!(result["ok"], json!(false));
        assert_eq!(result["error"]["code"], json!("provider_unavailable"));
        assert!(result["error"]["message"].as_str().unwrap().contains("500"));
        assert_eq!(peer["requestObserved"], json!(true));
        assert_eq!(peer["configuredReplyFullySent"], json!(true));
        assert_eq!(evidence["provider"], json!("dom"));
        assert_eq!(evidence["cdpHttpRequestWriteAttempted"], json!(true));
        assert_eq!(evidence["cdpHttpTimeoutMs"], json!(2500));
        assert!(evidence["cdpHttpElapsedMs"].as_u64().is_some());
        assert_eq!(evidence["cdpHttpDeadlineExceeded"], json!(false));
        assert!(evidence.get("cdpRequestWriteAttempted").is_none());
        assert!(evidence.get("cdpCallTimeoutMs").is_none());
    }

    fn chunked_http_wire_fixture(value: &Value, byte_chunks: bool, trailers: bool) -> Vec<u8> {
        let body = serde_json::to_vec(value).unwrap();
        let mut wire = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive\r\n\r\n"
            .to_vec();
        let chunk_size = if byte_chunks { 1 } else { body.len() };
        for part in body.chunks(chunk_size) {
            wire.extend_from_slice(format!("{:x};fixture=yes\r\n", part.len()).as_bytes());
            wire.extend_from_slice(part);
            wire.extend_from_slice(b"\r\n");
        }
        wire.extend_from_slice(b"0;fixture=end\r\n");
        if trailers {
            wire.extend_from_slice(b"X-Fixture: complete\r\n");
        }
        wire.extend_from_slice(b"\r\n");
        wire
    }

    fn check_http_chunked_completion(value: Value, byte_chunks: bool, keep_open: bool, trailers: bool) {
        let wire = chunked_http_wire_fixture(&value, byte_chunks, trailers);
        let wire_bytes = wire.len();
        let budget = Duration::from_millis(500);
        let ((result, elapsed), peer) = http_reply_fixture(
            vec![(Duration::ZERO, wire)], keep_open, |url| {
                let started = Instant::now();
                let result = http_get_json_with_timeout(url, budget);
                (result, started.elapsed())
            },
        );
        println!("http-chunked-completion-probe={}", json!({
            "byteChunks": byte_chunks, "peerHeldOpen": keep_open, "trailers": trailers,
            "wireBytes": wire_bytes, "budgetMs": budget.as_millis(),
            "elapsedMs": elapsed.as_millis(), "callSucceeded": result.is_ok(), "peer": peer,
            "failure": result.as_ref().err().map(|error| json!({
                "code": error.code, "message": error.message,
                "cdpHttpRequestWriteAttempted": error.payload.get("cdpHttpRequestWriteAttempted"),
                "cdpHttpTimeoutMs": error.payload.get("cdpHttpTimeoutMs"),
                "cdpHttpElapsedMs": error.payload.get("cdpHttpElapsedMs"),
                "cdpHttpDeadlineExceeded": error.payload.get("cdpHttpDeadlineExceeded"),
            })),
        }));
        assert_eq!(peer["requestObserved"], json!(true));
        assert_eq!(peer["configuredReplyFullySent"], json!(true));
        assert_eq!(peer["peerError"], Value::Null);
        if keep_open {
            assert_eq!(peer["clientReleaseSent"], json!(true));
            assert_eq!(peer["clientReleaseObserved"], json!(true));
        }
        assert_eq!(result.unwrap(), value);
        assert!(elapsed < budget + Duration::from_millis(350), "{elapsed:?}");
    }

    #[test]
    fn http_chunked_completion_does_not_wait_for_keepalive_peer_close() {
        check_http_chunked_completion(json!({ "ok": true }), false, true, false);
    }

    #[test]
    fn http_chunked_completion_preserves_utf8_split_between_byte_chunks() {
        check_http_chunked_completion(json!({ "title": "后台🌟应用" }), true, false, false);
    }

    #[test]
    fn http_chunked_completion_preserves_utf8_with_keepalive_and_trailers() {
        check_http_chunked_completion(json!({ "title": "后台🌟应用" }), true, true, true);
    }

    #[test]
    fn http_chunked_completion_rejects_missing_terminal_trailer_crlf() {
        let mut wire = chunked_http_wire_fixture(&json!({ "ok": true }), false, true);
        wire.truncate(wire.len() - 2);
        let (result, peer) = http_reply_fixture(vec![(Duration::ZERO, wire)], false, |url| {
            http_get_json_with_timeout(url, Duration::from_millis(500))
        });
        println!("http-chunked-terminal-probe={}", json!({
            "callSucceeded": result.is_ok(), "peer": peer,
            "failure": result.as_ref().err().map(|error| json!({
                "code": error.code, "message": error.message,
                "cdpHttpRequestWriteAttempted": error.payload.get("cdpHttpRequestWriteAttempted"),
                "cdpHttpDeadlineExceeded": error.payload.get("cdpHttpDeadlineExceeded"),
            })),
        }));
        assert_eq!(peer["requestObserved"], json!(true));
        assert_eq!(peer["configuredReplyFullySent"], json!(true));
        assert_eq!(peer["peerError"], Value::Null);
        let error = result.unwrap_err();
        assert_eq!(error.code, "provider_unavailable");
        assert!(error.message.contains("Truncated") || error.message.contains("Malformed"), "{error:?}");
        assert_eq!(error.payload["cdpHttpRequestWriteAttempted"], json!(true));
        assert_eq!(error.payload["cdpHttpDeadlineExceeded"], json!(false));
    }

    #[test]
    fn http_chunked_completion_enforces_exact_encoded_body_budget() {
        let wire = b"b\r\n{\"ok\":true}\r\n0\r\n\r\n";
        let mut reader = Cursor::new(wire);
        assert_eq!(read_http_chunked_body(&mut reader, wire.len()).unwrap(), r#"{"ok":true}"#);
        assert_eq!(reader.position(), wire.len() as u64);
        let error = read_http_chunked_body(&mut Cursor::new(wire), wire.len() - 1).unwrap_err();
        assert_eq!(error.code, "provider_unavailable");
        assert!(error.message.contains("too large"));
    }

    #[test]
    fn http_chunked_completion_rejects_over_budget_chunk_before_reading_data() {
        let mut reader = Cursor::new(b"10\r\n0123456789abcdef\r\n0\r\n\r\n");
        let error = read_http_chunked_body(&mut reader, 12).unwrap_err();
        assert_eq!(error.code, "provider_unavailable");
        assert!(error.message.contains("too large"));
        assert_eq!(reader.position(), 4);
    }

    #[test]
    fn http_chunked_completion_retains_truncated_data_read_failure() {
        let mut reader = Cursor::new(b"b\r\n{}");
        let error = read_http_chunked_body(&mut reader, MAX_HTTP_RESPONSE_BYTES).unwrap_err();
        assert_eq!(error.code, "provider_unavailable");
        assert!(error.message.contains("Truncated"), "{error:?}");
        assert_eq!(reader.position(), 5);
    }

    #[test]
    fn http_get_json_decodes_chunked_and_rejects_non_2xx() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            // 1. Chunked 200 OK
            let (mut s1, _) = listener.accept().unwrap();
            let mut buf = [0u8; 512];
            let _ = s1.read(&mut buf);
            let resp1 = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: application/json\r\n\r\n7\r\n[{\"id\":\r\n6\r\n\"p1\"}]\r\n0\r\n\r\n";
            s1.write_all(resp1.as_bytes()).unwrap();
            drop(s1);

            // 2. Non-2xx (500)
            let (mut s2, _) = listener.accept().unwrap();
            let _ = s2.read(&mut buf);
            let resp2 = "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\n\r\n{\"err\":true}";
            s2.write_all(resp2.as_bytes()).unwrap();
        });

        let url = format!("http://{addr}/json/list");
        let parsed = http_get_json(&url).unwrap();
        assert_eq!(parsed[0]["id"], json!("p1"));

        let err = http_get_json(&url).unwrap_err();
        assert_eq!(err.code, "provider_unavailable");
        assert!(err.message.contains("500"));
        server.join().unwrap();
    }

    #[test]
    fn ws_cdp_call_rejects_invalid_accept_header() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                let n = reader.read_line(&mut line).unwrap();
                if n == 0 || line == "\r\n" || line == "\n" {
                    break;
                }
            }
            stream
                .write_all(
                    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: wrong-accept\r\n\r\n",
                )
                .unwrap();
        });

        let url = format!("ws://{addr}/devtools/page/test");
        let err = ws_cdp_call(&url, "Runtime.evaluate", json!({})).unwrap_err();
        assert_eq!(err.code, "provider_unavailable");
        assert!(err.message.contains("Sec-WebSocket-Accept"));
        server.join().unwrap();
    }

    #[test]
    fn http_get_json_reads_content_length_without_waiting_for_peer_close() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (release, held) = std::sync::mpsc::sync_channel(1);
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            let mut request = BufReader::new(stream.try_clone().unwrap());
            let mut first_line = String::new();
            request.read_line(&mut first_line).unwrap();
            assert_eq!(first_line, "GET /json/list HTTP/1.1\r\n");
            loop {
                let mut line = String::new();
                assert!(request.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
            }
            let body = r#"[{"id":"fixture","title":"后台页面","type":"page"}]"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
            // Keep the peer open until the client returns, including its failure path.
            held.recv_timeout(Duration::from_secs(2)).unwrap();
        });
        let result = http_get_json_with_timeout(
            &format!("http://127.0.0.1:{port}/json/list"),
            Duration::from_millis(500),
        );
        release.send(()).unwrap();
        server.join().unwrap();
        assert_eq!(
            result.unwrap(),
            json!([{"id":"fixture", "title":"后台页面", "type":"page"}])
        );
    }

    #[test]
    fn http_get_json_rejects_invalid_truncated_and_over_budget_content_length() {
        for (headers, body, expected_error) in [
            ("Content-Length: invalid\r\n".to_string(), "{}", "Malformed"),
            ("Content-Length: 3\r\n".to_string(), "{}", "Truncated"),
            (
                format!("Content-Length: {}\r\n", MAX_HTTP_RESPONSE_BYTES + 1),
                "{}",
                "too large",
            ),
            (
                "Content-Length: 2\r\nContent-Length: 3\r\n".to_string(),
                "{}",
                "Conflicting",
            ),
        ] {
            let response = format!("HTTP/1.1 200 OK\r\n{headers}\r\n{body}");
            let error = http_json_closed_peer_fixture(response).unwrap_err();
            assert_eq!(error.code, "provider_unavailable");
            assert!(error.message.contains(expected_error), "{error:?}");
        }
    }

    #[test]
    fn http_get_json_keeps_eof_and_chunked_response_compatibility() {
        for response in [
            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"ok\":true}".to_string(),
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nb\r\n{\"ok\":true}\r\n0\r\n\r\n".to_string(),
            "HTTP/1.1 200 OK\r\nContent-Length: 11\r\nContent-Length: 11\r\n\r\n{\"ok\":true}".to_string(),
        ] {
            assert_eq!(http_json_closed_peer_fixture(response).unwrap(), json!({"ok":true}));
        }
    }

    fn http_json_closed_peer_fixture(response: String) -> Result<Value, ProviderError> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            let mut request = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                assert!(request.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
            }
            stream.write_all(response.as_bytes()).unwrap();
        });
        let result = http_get_json_with_timeout(
            &format!("http://127.0.0.1:{port}/json/list"),
            Duration::from_millis(500),
        );
        server.join().unwrap();
        result
    }

    #[test]
    fn discover_loopback_cdp_endpoints_reads_version_and_targets() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut s, _) = listener.accept().unwrap();
                let mut buf = [0u8; 512];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = if req.contains("/json/version") {
                    r#"{"Browser":"Chrome/132.0","Protocol-Version":"1.3"}"#
                } else {
                    r#"[{"id":"t1","title":"App","url":"http://localhost:3000","type":"page"}]"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                s.write_all(resp.as_bytes()).unwrap();
            }
        });

        let discovered = discover_loopback_cdp_endpoints(&[port], Duration::from_millis(500));
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].get("port"), Some(&json!(port)));
        assert_eq!(discovered[0].get("browser"), Some(&json!("Chrome/132.0")));
        assert_eq!(discovered[0].get("targetCount"), Some(&json!(1)));
        server.join().unwrap();
    }

    #[test]
    fn dom_action_preserves_selector_text_and_role_filters_and_rejects_empty_target_query() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let empty_target = json!({
            "route": "dom",
            "selector": "",
            "text": "",
            "role": "",
            "wsUrl": format!("ws://{addr}/page/fixture")
        })
        .as_object()
        .cloned()
        .unwrap();
        let err = dom_action(&empty_target, "click", None, None, 1).unwrap_err();
        assert_eq!(err.code, "validation_failed");
        assert_eq!(err.payload["dispatched"], json!(false));
        assert_eq!(err.payload["dispatchStage"], json!("before_dispatch"));
        assert_eq!(err.payload["dispatchPrimitiveAttempts"], json!(0));
        assert_eq!(err.payload["partialDispatchPossible"], json!(false));
        assert_eq!(err.payload["verified"], json!(false));
        assert_eq!(listener.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);

        for (selector, text, role, action, value) in [
            ("", "保存更改", "", "click", None),
            ("", "", "BuTtOn", "scroll", None),
            ("button.item", "确认 \"OK\"", "menuitem", "setValue", Some("updated")),
        ] {
            let mut mock = MockCdp::start(vec![Some(json!({
                "result": { "value": { "ok": true, "dispatched": true } }
            }))]);
            mock.target.insert("selector".to_string(), json!(selector));
            mock.target.insert("text".to_string(), json!(text));
            mock.target.insert("role".to_string(), json!(role));
            let payload = dom_action(&mock.target, action, value, Some("down"), 2).unwrap();
            let requests = mock.finish();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0]["method"], json!("Runtime.evaluate"));
            let expression = requests[0]["params"]["expression"].as_str().unwrap();
            assert!(!expression.contains("document.querySelector("));
            assert!(expression.contains(&format!(
                "const sel = {}",
                serde_json::to_string(selector).unwrap()
            )));
            assert!(expression.contains(&format!(
                "const txt = {}",
                serde_json::to_string(text).unwrap()
            )));
            assert!(expression.contains(&format!(
                "const role = {}",
                serde_json::to_string(role).unwrap()
            )));
            assert!(expression.contains("document.querySelectorAll('*')"));
            assert!(expression.contains("role.toLowerCase()"));
            assert!(expression.contains("includes(txt.toLowerCase())"));
            assert_eq!(payload["route"], json!("dom-script"));
            assert_eq!(payload["dispatched"], json!(true));
            assert_eq!(payload["dispatchStage"], json!("acknowledged"));
            assert_eq!(payload["verified"], json!(false));
            assert_eq!(payload["minimizedWakeAttempted"], json!(false));
        }
    }

    fn direct_page_env(mock: &MockCdp) -> RuntimeEnv {
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER".into(), "1".into());
        env.insert("WINDOWS_CONTROL_MCP_DOM_CDP_URL".into(), mock.target["wsUrl"].as_str().unwrap().into());
        env
    }

    fn direct_page_runtime(mock: &MockCdp) -> crate::runtime::Runtime {
        crate::runtime::Runtime::new(direct_page_env(mock))
    }

    #[test]
    fn dom_read_runtime_and_workflow_keep_content_out_of_receipts_summaries_and_audit() {
        for include_text in [false, true] {
        let root = std::env::current_dir().unwrap()
            .join(format!("wcm-dom-read-workflow-{}", crate::result::trace_id()));
        std::fs::create_dir(&root).unwrap();
        let private_value = "synthetic-private-dom-value🙂";
        let hit = json!({"result":{"value":{"tagName":if include_text { "DIV" } else { "INPUT" }}}});
        let mut sample = if include_text { dom_text_sample(private_value, false) }
            else { dom_read_sample("observed", true, json!(private_value)) };
        let expansion = if include_text { "expanded" } else { "collapsed" };
        sample["expansionState"] = json!(expansion);
        if include_text {
            sample.as_object_mut().unwrap().extend(json!({
                "scrollObservation":"observed","scrollReadAttempted":true,"scroll":dom_scroll_metrics()
            }).as_object().unwrap().clone());
        }
        let read_response = dom_read_response(sample);
        let content_key = if include_text { "texts" } else { "values" };
        let mock = MockCdp::start(vec![
            Some(hit.clone()), Some(read_response.clone()), Some(hit), Some(read_response),
        ]);
        let mut env = direct_page_env(&mock);
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), root.display().to_string());
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
        let runtime = crate::runtime::Runtime::new(env);
        let resolve_args = json!({"kind":"dom","query":{"selector":"#fixture"}});
        let resolved = runtime.run_tool("target.resolve", &resolve_args);
        let target_id = resolved["data"]["targetId"].as_str().unwrap();
        let cached = runtime.get_target(target_id).unwrap();
        let read = runtime.run_tool("target.read", &json!({
            "targetId":target_id, "includeValue":!include_text, "includeText":include_text, "includeScroll":include_text, "timeoutMs":2500
        }));
        let after_read = runtime.get_target(target_id).unwrap();
        let mut args = json!({"idempotencyKey":"private-dom-read-workflow", "steps":[
            {"tool":"target.resolve","arguments":resolve_args},
            {"tool":"target.read","targetFromStep":0,"arguments":{"includeValue":!include_text,"includeText":include_text,"includeScroll":include_text,"timeoutMs":2500}}
        ]});
        let workflow = runtime.run_tool("workflow.run", &args);
        args["replayOnly"] = json!(true);
        let replay = runtime.run_tool("workflow.run", &args);
        let requests = mock.finish();
        let audit = std::fs::read_to_string(crate::audit::audit_log_path(runtime.env())).unwrap();
        std::fs::remove_dir_all(&root).unwrap();

        assert_eq!(read["ok"], true, "{read:?}");
        assert_eq!(read["data"][content_key], json!([{"text":private_value}]));
        assert_eq!(read["data"]["expansionState"], expansion);
        assert_eq!(read["evidence"]["expansionState"], expansion);
        if include_text {
            assert_eq!(read["data"]["scrollValues"][0]["scrollTop"],63.125);
        }
        assert!(!serde_json::to_string(&read["evidence"]).unwrap().contains(private_value));
        assert_eq!(after_read, cached);
        for level in ["standard", "debug"] {
            let view = crate::result::apply_evidence_level(read.clone(), Some(level), None);
            assert_eq!(view["data"][content_key], json!([{"text":private_value}]));
            if include_text {
                assert_eq!(view["data"]["scrollValues"][0]["scrollLeft"],-17.375);
                assert!(!serde_json::to_string(&view["evidence"]).unwrap().contains("63.125"));
            }
            assert!(!serde_json::to_string(&view["evidence"]).unwrap().contains(private_value));
        }
        let summary = crate::result::apply_evidence_level(read, Some("summary"), None);
        assert_eq!(summary["summary"]["expansionState"], expansion);
        assert_eq!(summary["summary"][if include_text { "textsCount" } else { "valuesCount" }], 1);
        assert!(!serde_json::to_string(&summary).unwrap().contains(private_value));
        assert!(!serde_json::to_string(&summary).unwrap().contains("63.125"));
        if include_text { assert_eq!(summary["summary"]["scrollValuesCount"],1); }
        assert_eq!(workflow["ok"], true, "{workflow:?}");
        assert_eq!(workflow["data"]["stepsRun"], 2);
        let receipts = &workflow["evidence"]["stepReceipts"];
        assert_eq!(receipts["0"]["targetBindingSatisfied"], true);
        assert_eq!(receipts["1"]["targetFromStep"], 0);
        assert_eq!(receipts["1"]["result"]["evidence"]["expansionState"], expansion);
        assert_eq!(receipts["1"]["result"]["evidence"][if include_text { "textObservation" } else { "valueObservation" }], "observed");
        assert_eq!(receipts["1"]["result"]["evidence"][if include_text { "textReadAttempted" } else { "valueReadAttempted" }], true);
        assert_eq!(receipts["1"]["result"]["evidence"][if include_text { "textReturnedChars" } else { "valueLength" }], private_value.chars().count());
        assert!(receipts["1"]["result"].get("data").is_none());
        assert_eq!(replay["ok"], true, "{replay:?}");
        assert_eq!(replay["evidence"]["replayed"], true);
        assert_eq!(replay["evidence"]["stepsRun"], 0);
        assert!(replay["evidence"].get("stepReceipts").is_none());
        assert_eq!(workflow["data"]["targetReads"]["1"][content_key], json!([{"text":private_value}]));
        if include_text {
            assert_eq!(workflow["data"]["targetReads"]["1"]["scrollValues"][0]["scrollTop"], 63.125);
        }
        assert!(replay["data"].get("targetReads").is_none());
        assert_eq!(replay["data"]["targetReadSummaries"]["1"]["readContentOmitted"], true);
        for (result, fresh) in [(workflow, true), (replay, false)] {
            let evidence = serde_json::to_string(&result["evidence"]).unwrap();
            assert!(!evidence.contains(private_value));
            assert!(!evidence.contains("63.125"));
            for level in ["summary", "standard", "debug"] {
                let view = crate::result::apply_evidence_level(result.clone(), Some(level), None);
                if fresh && level != "summary" {
                    assert_eq!(view["data"]["targetReads"]["1"][content_key], json!([{"text":private_value}]));
                    if include_text {
                        assert_eq!(view["data"]["targetReads"]["1"]["scrollValues"][0]["scrollTop"], 63.125);
                    }
                } else {
                    assert!(!serde_json::to_string(&view).unwrap().contains(private_value));
                    assert!(!serde_json::to_string(&view).unwrap().contains("63.125"));
                }
            }
        }
        assert!(!serde_json::to_string(&cached).unwrap().contains(private_value));
        assert!(!audit.contains(private_value));
        assert!(!audit.contains("63.125"));
        assert!(!serde_json::to_string(&cached).unwrap().contains("63.125"));
        assert_eq!(requests.len(), 4, "workflow replay must not read the page again");
        for request in &requests {
            assert_eq!(request["method"], "Runtime.evaluate");
        }
        }
    }

    #[test]
    fn dom_form_workflow_binds_actions_and_replays_without_values_or_more_cdp() {
        // Synthetic CDP replies exercise workflow routing, not browser compatibility.
        for (tool, value) in [("action.setValue", ""),
            ("action.setValue", "synthetic-private-updated🙂"),
            ("action.select", "synthetic-private-choice🙂")] {
            let root = std::env::current_dir().unwrap()
                .join(format!("wcm-dom-form-workflow-{}", crate::result::trace_id()));
            std::fs::create_dir(&root).unwrap();
            let private_before = "synthetic-private-before🙂";
            let hit = json!({"result":{"value":{"tagName":if tool == "action.select" { "SELECT" } else { "INPUT" }}}});
            let action = if tool == "action.setValue" {
                json!({"result":{"value":{"ok":true,"dispatched":true,
                    "beforeObserved":true,"changed":true,"matched":true}}})
            } else {
                json!({"result":{"value":{"ok":true,"dispatched":true,
                    "selectedBefore":false,"selectedAfter":true}}})
            };
            let read_sample = |text: &str| if tool == "action.setValue" {
                dom_read_response(dom_read_sample("observed", true, json!(text)))
            } else {
                // A SELECT exposes form state, but direct value reading remains unsupported.
                dom_read_response(dom_read_sample("unsupported_control", false, Value::Null))
            };
            let mock = MockCdp::start(vec![Some(hit),
                Some(read_sample(private_before)), Some(action), Some(read_sample(value)),
                None, // An unexpected replay query would be recorded rather than hidden by a closed server.
            ]);
            let mut env = direct_page_env(&mock);
            env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), root.display().to_string());
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS".into(), "1".into());
            let runtime = crate::runtime::Runtime::new(env);
            let mut args = json!({"idempotencyKey":"bound-dom-form","steps":[
                {"tool":"target.resolve","arguments":{"kind":"dom","query":{"selector":"#fixture"}}},
                {"tool":"target.read","targetFromStep":0,"arguments":{"includeValue":true,"timeoutMs":2500}},
                {"tool":tool,"targetFromStep":0,"arguments":{"value":value}},
                {"tool":"target.read","targetFromStep":0,"arguments":{"includeValue":true,"timeoutMs":2500}}
            ]});
            let first = runtime.run_tool("workflow.run", &args);
            args["replayOnly"] = json!(true);
            let replay = runtime.run_tool("workflow.run", &args);
            let requests = mock.finish();
            let audit = std::fs::read_to_string(crate::audit::audit_log_path(runtime.env())).unwrap();
            std::fs::remove_dir_all(&root).unwrap();

            assert_eq!(first["ok"], true, "{tool}: {first:?}");
            assert_eq!(first["data"]["stepsRun"], 4);
            assert_eq!(first["evidence"]["auditRecorded"], true);
            let receipts = &first["evidence"]["stepReceipts"];
            assert_eq!(receipts["0"]["targetBindingSatisfied"], true);
            for index in ["1","2","3"] {
                assert_eq!(receipts[index]["targetFromStep"], 0);
                assert!(receipts[index]["result"].get("data").is_none());
            }
            if tool == "action.setValue" {
                assert_eq!(receipts["1"]["result"]["evidence"]["valueLength"], private_before.chars().count());
                assert_eq!(receipts["3"]["result"]["evidence"]["valueLength"], value.chars().count());
            } else {
                for index in ["1","3"] {
                    assert_eq!(receipts[index]["result"]["evidence"]["valueObservation"], "unsupported_control");
                    assert_eq!(receipts[index]["result"]["evidence"]["valueReadAttempted"], false);
                }
            }
            let action_receipt = &receipts["2"]["result"]["evidence"];
            assert_eq!(action_receipt["dispatched"], true);
            assert_eq!(action_receipt["dispatchPrimitiveAttempts"], 1);
            assert_eq!(action_receipt["dispatchPrimitiveAcknowledgements"], 1);
            assert_eq!(action_receipt["verified"], false);
            if tool == "action.setValue" {
                assert_eq!(action_receipt["valueVerified"], true);
                assert_eq!(action_receipt["expectedValueObserved"], true);
            } else {
                assert_eq!(action_receipt["selectionVerified"], true);
                assert_eq!(action_receipt["itemSelectedAfter"], true);
            }
            assert_eq!(replay["ok"], true, "{replay:?}");
            assert_eq!(replay["evidence"]["replayed"], true);
            assert_eq!(replay["evidence"]["stepsRun"], 0);
            if tool == "action.setValue" {
                assert_eq!(first["data"]["targetReads"]["1"]["values"], json!([{"text":private_before}]));
                assert_eq!(first["data"]["targetReads"]["3"]["values"], json!([{"text":value}]));
            }
            assert!(replay["data"].get("targetReads").is_none());
            for index in ["1", "3"] {
                assert_eq!(replay["data"]["targetReadSummaries"][index]["readContentOmitted"], true);
            }
            for (result, fresh) in [(first, true), (replay, false)] {
                assert!(!serde_json::to_string(&result["evidence"]).unwrap().contains("synthetic-private-"));
                for level in ["summary", "standard", "debug"] {
                    let view = crate::result::apply_evidence_level(result.clone(), Some(level), None);
                    let encoded = serde_json::to_string(&view).unwrap();
                    if fresh && level != "summary" && tool == "action.setValue" {
                        assert_eq!(view["data"]["targetReads"]["1"]["values"], json!([{"text":private_before}]));
                        assert_eq!(view["data"]["targetReads"]["3"]["values"], json!([{"text":value}]));
                    } else {
                        assert!(!encoded.contains("synthetic-private-"));
                    }
                }
            }
            assert!(!audit.contains("synthetic-private-"));
            assert_eq!(audit.lines().count(), 1, "replay must not create another audit record");
            assert_eq!(requests.len(), 4, "replay must not resolve, read or change the page");
            assert!(requests.iter().all(|request| request["method"] == "Runtime.evaluate"));
            let expression = requests[2]["params"]["expression"].as_str().unwrap();
            assert!(expression.contains(&format!("const act = {}", json!(tool.strip_prefix("action.").unwrap()))));
            assert!(expression.contains(&format!("const expected = {}", json!(value))));
        }
    }

    #[test]
    fn dom_form_workflow_retains_failed_unknown_dispatch_and_never_repeats_it() {
        for tool in ["action.setValue", "action.select"] {
            for response in [None, Some(json!({"result":{"value":{
                "ok":false,"reason":"provider_action_failed","dispatched":true
            }}}))] {
                let root = std::env::current_dir().unwrap()
                    .join(format!("wcm-dom-form-failure-{}", crate::result::trace_id()));
                std::fs::create_dir(&root).unwrap();
                let mock = MockCdp::start(vec![
                    Some(json!({"result":{"value":{"tagName":"INPUT"}}})), response, None,
                ]);
                let mut env = direct_page_env(&mock);
                env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), root.display().to_string());
                env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
                env.insert("WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS".into(), "1".into());
                let runtime = crate::runtime::Runtime::new(env);
                let args = json!({"idempotencyKey":"uncertain-bound-dom-form","steps":[
                    {"tool":"target.resolve","arguments":{"kind":"dom","query":{"selector":"#fixture"}}},
                    {"tool":tool,"targetFromStep":0,"arguments":{"value":"synthetic-private-request"}},
                    {"tool":"target.read","targetFromStep":0,"arguments":{"includeValue":true}}
                ]});
                let first = runtime.run_tool("workflow.run", &args);
                let retry = runtime.run_tool("workflow.run", &args);
                let requests = mock.finish();
                let audit = std::fs::read_to_string(crate::audit::audit_log_path(runtime.env())).unwrap();
                std::fs::remove_dir_all(&root).unwrap();

                assert_eq!(first["ok"], false, "{first:?}");
                assert_eq!(first["evidence"]["stepsRun"], 2);
                assert_eq!(first["evidence"]["failedStep"], tool);
                assert_eq!(first["evidence"]["idempotencyKeyConsumed"], true);
                assert_eq!(first["error"]["recoverable"], false);
                let action = &first["evidence"]["stepReceipts"]["1"]["result"]["evidence"];
                assert_eq!(action.get("dispatched"), Some(&Value::Null));
                assert_eq!(action["dispatchStage"], "partial_or_unconfirmed");
                assert_eq!(action["partialDispatchPossible"], true);
                assert_eq!(action["dispatchPrimitiveAttempts"], 1);
                assert_eq!(action["dispatchPrimitiveAcknowledgements"], 0);
                assert_eq!(retry["ok"], false);
                assert_eq!(retry["evidence"]["stepsRun"], 0);
                assert_eq!(retry["evidence"]["degradedReason"], "prior_workflow_side_effect");
                assert_eq!(retry["evidence"]["priorFailure"]["sideEffectObserved"], true);
                for result in [first, retry] {
                    assert!(!serde_json::to_string(&result).unwrap().contains("synthetic-private-request"));
                }
                assert!(!audit.contains("synthetic-private-request"));
                assert_eq!(audit.lines().count(), 1);
                assert_eq!(requests.len(), 2, "failure must skip readback and retry must not send CDP");
            }
        }
    }

    #[test]
    fn dom_guard_blocks_automation_before_click_and_preserves_the_previous_target() {
        let inside = json!({"left":80, "top":20, "width":20, "height":20});
        let hit = |left| Some(json!({"result":{"value":{"tagName":"BUTTON",
            "bounds":{"left":left, "top":20, "width":20, "height":20}}}}));
        let mock = MockCdp::start(vec![hit(80), hit(81),
            Some(json!({"result":{"value":{"ok":true, "dispatched":true}}}))]);
        let runtime = direct_page_runtime(&mock);
        let query = json!({"selector":"#fixture"});
        let initial = runtime.run_tool("dom.find", &query);
        let args = json!({
            "resolve":{"kind":"dom", "query":query, "bounds":inside,
                "guardBounds":{"left":0, "top":0, "width":100, "height":40}},
            "action":{"type":"click"}
        });
        let result = runtime.run_tool("automation.step", &args);
        assert_eq!(mock.finish().len(), 2, "only the two observations may reach CDP");
        let summary = crate::result::apply_evidence_level(result, Some("summary"), None);
        assert_eq!(summary["error"]["code"], "target_not_found");
        let evidence = &summary["evidence"];
        assert_eq!(evidence["failedStep"], "target.resolve");
        assert_eq!(evidence["stepsRun"], 1);
        assert_eq!(evidence["actionAttempted"], false);
        assert_eq!(evidence["dispatched"], false);
        let resolution = &evidence["resolveResult"]["evidence"];
        assert_eq!(resolution["domEvaluateResultReceived"], true);
        assert_eq!(resolution["observationStatus"], "found");
        assert_eq!(resolution["degradedReason"], "resolved_bounds_outside_guard_bounds");
        assert_eq!(resolution["withinGuardBounds"], false);
        assert_eq!(resolution["targetStored"], false);
        let preview = runtime.run_tool("target.preview",
            &json!({"targetId":initial["data"]["targetId"]}));
        assert_eq!(preview["data"]["target"]["bounds"], inside);
    }

    #[test]
    fn dom_find_keeps_distinct_locators_in_the_same_runtime() {
        let hit = Some(json!({"result":{"value":{"tagName":"BUTTON"}}}));
        let mock = MockCdp::start(vec![
            hit.clone(), hit.clone(), hit,
            Some(json!({"result":{"value":{"ok":true, "dispatched":true}}})),
        ]);
        let runtime = direct_page_runtime(&mock);
        let primary = json!({"selector":"button:enabled", "text":"Save"});
        let secondary = json!({"selector":"button", "text":"enabled:Save"});
        let first = runtime.run_tool("dom.find", &primary);
        let same = runtime.run_tool("target.resolve", &json!({"kind":"dom", "query":primary}));
        let other = runtime.run_tool("target.resolve", &json!({"kind":"dom", "query":secondary}));
        for result in [&first, &same, &other] {
            assert_eq!(result["ok"], true);
        }
        let id = &first["data"]["targetId"];
        assert_eq!(id, &same["data"]["targetId"]);
        let args = json!({"targetId":id});
        let preview = runtime.run_tool("target.preview", &args);
        let click = runtime.run_tool("action.click", &args);
        assert_eq!(click["ok"], true);
        let requests = mock.finish();
        assert_eq!(requests.len(), 4);
        assert_ne!(id, &other["data"]["targetId"]);
        assert_eq!(preview["data"]["target"], first["data"]["target"]);
        let script = requests[3]["params"]["expression"].as_str().unwrap();
        assert!(script.contains(r#"const sel = "button:enabled""#));
        assert!(script.contains(r#"const txt = "Save""#));
    }

    #[test]
    fn dom_find_distinguishes_page_endpoints_with_the_same_placeholder_id() {
        let hit = Some(json!({"result":{"value":{"tagName":"BUTTON"}}}));
        let first = MockCdp::start(vec![hit.clone()]);
        let second = MockCdp::start(vec![hit]);
        let find = |mock: &MockCdp| {
            let result = direct_page_runtime(mock).run_tool("dom.find", &json!({"selector":"button"}));
            assert_eq!(result["data"]["target"]["pageId"], "direct");
            result["data"]["targetId"].clone()
        };
        assert_ne!(find(&first), find(&second));
    }

    #[test]
    fn dom_script_failure_guidance_follows_dispatch_through_automation() {
        let hit = json!({"result":{"value":{"tagName":"BUTTON"}}});
        let rejected = json!({"result":{"value":{"ok":false, "reason":"stale_target", "dispatched":false}}});
        let exception = json!({"exceptionDetails":{"text":"fixture after click"}});
        for (response, recoverable) in [(Some(rejected), true), (Some(exception), false), (None, false)] {
            let mock = MockCdp::start(vec![Some(hit.clone()), response]);
            let result = direct_page_runtime(&mock).run_tool("automation.step", &json!({
                "resolve":{"kind":"dom", "query":{"selector":"#fixture"}},
                "action":{"type":"click"}, "verify":{"screenshot":true}
            }));
            assert_eq!(mock.finish().len(), 2);
            let view = crate::result::apply_evidence_level(result, Some("summary"), None);
            assert_eq!(view["evidence"]["failedStep"], "action.click");
            let action = &view["evidence"]["actionResult"];
            assert_eq!(action["evidence"].get("dispatched"), Some(&json!(recoverable.then_some(false))));
            assert_eq!(action["evidence"]["partialDispatchPossible"], !recoverable);
            for error in [&action["error"], &view["error"]] {
                assert_eq!(error["recoverable"], recoverable);
                assert_eq!(error["nextAction"].as_str().unwrap().contains("Do not repeat"), !recoverable);
            }
        }
    }

    #[test]
    fn automation_failed_observation_after_dom_click_does_not_suggest_repeating_it() {
        let mock = MockCdp::start(vec![
            Some(json!({"result":{"value":{"tagName":"BUTTON"}}})),
            Some(json!({"result":{"value":{"ok":true, "dispatched":true}}})),
            None,
        ]);
        let result = direct_page_runtime(&mock).run_tool("automation.step", &json!({
            "resolve":{"kind":"dom", "query":{"selector":"#fixture"}},
            "action":{"type":"click"}, "verify":{"preview":true, "screenshot":true}
        }));
        let requests = mock.finish();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[2]["method"], "Page.captureScreenshot");
        assert_eq!(result["evidence"]["failedStep"], "screenshot.capture");
        assert_eq!(result["evidence"]["actionResult"]["evidence"]["dispatched"], true);
        assert_eq!(result["evidence"]["previewResult"]["evidence"]["dispatched"], false);
        let preview = &result["evidence"]["previewResult"]["evidence"];
        assert_eq!(preview["cacheOnly"], true);
        assert_eq!(preview["liveReadAttempted"], false);
        assert!(preview["cacheAgeMs"].is_u64());
        assert_eq!(result["error"]["recoverable"], false);
        assert!(result["error"]["nextAction"].as_str().unwrap().contains("Do not repeat"));
    }

    #[cfg(windows)]
    #[test]
    fn automation_window_condition_timeout_preserves_click_and_blocks_repeat_and_screenshot() {
        let mock = MockCdp::start(vec![
            Some(json!({"result":{"value":{"tagName":"BUTTON"}}})),
            Some(json!({"result":{"value":{"ok":true, "dispatched":true}}})),
        ]);
        let runtime = direct_page_runtime(&mock);
        let args = json!({
            "resolve":{"kind":"dom", "query":{"selector":"#fixture"}},
            "action":{"type":"click"}, "idempotencyKey":"click-and-wait",
            "verify":{"screenshot":true,"expected":{
                "condition":"window_present", "query":{"windowHandleHash":"not-a-window"},
                "timeoutMs":100, "intervalMs":50
            }}
        });
        let result = runtime.run_tool("automation.step", &args);
        let retry = runtime.run_tool("automation.step", &args);
        assert_eq!(mock.finish().len(), 2);
        assert_eq!(result["error"]["code"], "timeout");
        assert_eq!(result["error"]["recoverable"], false);
        let ev = &result["evidence"];
        assert_eq!(ev["failedStep"], "observe.waitFor");
        assert_eq!(ev["actionResult"]["evidence"]["dispatched"], true);
        assert_eq!(ev["conditionVerified"], false);
        assert_eq!(ev["stepsRun"], 3);
        assert!(ev.get("screenshotResult").is_none());
        assert_eq!(ev["idempotencyKeyConsumed"], true);
        assert_eq!(retry["error"]["code"], "observation_cancelled");
        assert_eq!(retry["evidence"]["priorFailure"]["actionDispatched"], true);
        assert_eq!(retry["evidence"]["priorFailure"]["failedStep"], "observe.waitFor");
        assert_eq!(retry["evidence"]["stepsRun"], 0);
    }

    #[test]
    fn dom_find_direct_page_filters_match_before_querying_the_element() {
        let page = json!({"targetInfo": {
            "type":"page", "targetId":"ABC", "url":"about:blank", "title":"Demo Alpha"
        }});
        let hit = json!({"result":{"value":{"tagName":"BUTTON"}}});
        let query = json!({"selector":"#test", "pageId":"ABC", "pageUrl":"out:bl", "pageTitle":"Alpha"});
        for (field, value) in [("pageId", "AB"), ("pageUrl", "Blank"), ("pageTitle", "alpha")] {
            let mut wrong = query.clone();
            wrong[field] = json!(value);
            let mock = MockCdp::start(vec![Some(page.clone()), Some(hit.clone())]);
            let result = direct_page_runtime(&mock).run_tool("dom.find", &wrong);
            let requests = mock.finish();
            assert_eq!(requests.len(), 1, "{field}");
            assert_eq!(requests[0]["method"], "Target.getTargetInfo");
            assert_eq!(requests[0]["params"], json!({}));
            assert_eq!(result["error"]["code"], "target_not_found");
            assert_eq!(result["evidence"]["degradedReason"], "dom_page_not_found");
            for key in ["domPageMatched", "domEvaluateAttempted", "observationCompleted", "dispatched"] {
                assert_eq!(result["evidence"][key], false, "{field} {key}");
            }
            assert_eq!(result["ok"], false);
            assert!(!result.contains_key("data"));
        }
        let mock = MockCdp::start(vec![Some(page), Some(hit)]);
        let runtime = direct_page_runtime(&mock);
        let result = runtime.run_tool("target.resolve", &json!({"kind":"dom", "query":query}));
        let requests = mock.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0]["method"], "Target.getTargetInfo");
        assert_eq!(requests[1]["method"], "Runtime.evaluate");
        assert_eq!(result["ok"], true);
        let target = runtime.get_target(result["data"]["targetId"].as_str().unwrap()).unwrap();
        assert_eq!(target["pageId"], "ABC");
        assert_eq!(target["pageUrl"], "about:blank");
        assert_eq!(target["pageTitle"], "Demo Alpha");
    }

    #[test]
    fn dom_find_direct_page_unavailable_is_not_a_completed_miss_or_a_fallback() {
        let page = json!({"type":"page", "targetId":"a", "url":"about:blank", "title":"Title"});
        let mut replies = vec![None, Some(json!({})), Some(json!({"targetInfo":null}))];
        for (field, value) in [("targetId", json!("")), ("title", json!(3)), ("url", Value::Null), ("type", json!(false))] {
            let mut invalid = page.clone();
            invalid[field] = value;
            replies.push(Some(json!({"targetInfo":invalid})));
        }
        for reply in replies {
            let disconnected = reply.is_none();
            let mock = MockCdp::start(vec![reply, Some(json!({"result":{"value":{}}}))]);
            let result = direct_page_runtime(&mock).run_tool("target.resolve", &json!({
                "kind":"dom", "query":{"selector":"#test", "pageTitle":"Title"}
            }));
            let requests = mock.finish();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0]["method"], "Target.getTargetInfo");
            assert_eq!(result["error"]["code"], "provider_unavailable");
            let ev = &result["evidence"];
            assert_eq!(ev["degradedReason"], "dom_page_info_unavailable");
            assert_eq!(ev["domEvaluateAttempted"], false);
            assert_eq!(ev["observationCompleted"], false);
            assert_eq!(ev["dispatched"], false);
            if disconnected {
                assert_eq!(ev["cdpRequestWriteAttempted"], true);
            }
        }
        let mut worker = page;
        worker["type"] = json!("worker");
        let mock = MockCdp::start(vec![Some(json!({"targetInfo":worker}))]);
        let result = direct_page_runtime(&mock).run_tool("dom.find", &json!({"selector":"#test", "pageId":"a"}));
        assert_eq!(result["error"]["code"], "target_not_found");
        assert_eq!(result["evidence"]["domEvaluateAttempted"], false);
        assert_eq!(mock.finish().len(), 1);
    }

    #[test]
    fn dom_find_validates_before_network_and_separates_script_exception_from_not_found() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let mut unhit_env = RuntimeEnv::new();
        unhit_env.insert(
            "WINDOWS_CONTROL_MCP_DOM_CDP_URL".to_string(),
            format!("http://{addr}"),
        );
        let invalid_empty = dom_find(&unhit_env, &JsonObject::new()).unwrap_err();
        assert_eq!(invalid_empty.code, "validation_failed");
        assert_eq!(invalid_empty.payload["route"], json!("dom"));
        assert_eq!(invalid_empty.payload["domPageMatched"], json!(false));
        assert_eq!(invalid_empty.payload["domEvaluateAttempted"], json!(false));
        assert_eq!(invalid_empty.payload["domEvaluateResultReceived"], json!(false));
        assert_eq!(invalid_empty.payload["observationCompleted"], json!(false));
        assert_eq!(invalid_empty.payload["observationStatus"], json!("unavailable"));
        assert_eq!(invalid_empty.payload["dispatched"], json!(false));
        assert_eq!(invalid_empty.payload["verified"], json!(false));
        assert_eq!(invalid_empty.payload["visualChangeObserved"], Value::Null);
        assert_eq!(invalid_empty.payload["minimizedWakeAttempted"], json!(false));
        assert_eq!(invalid_empty.payload["minimizedWakeApplied"], json!(false));
        assert!(invalid_empty.payload.contains_key("foregroundPreserved"));
        assert!(invalid_empty.payload.contains_key("cursorPreserved"));
        assert!(invalid_empty.payload.contains_key("backgroundSafe"));
        assert_eq!(listener.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);

        for (bad_key, bad_val) in [
            ("selector", json!(99)),
            ("text", json!(false)),
            ("role", json!(["button"])),
            ("pageId", json!(123)),
            ("pageUrl", Value::Null),
            ("pageTitle", json!({})),
        ] {
            let mut bad_query = json!({ "text": "Delete" }).as_object().cloned().unwrap();
            bad_query.insert(bad_key.to_string(), bad_val.clone());
            let rejected = dom_find(&unhit_env, &bad_query).unwrap_err();
            assert_eq!(rejected.code, "validation_failed", "{bad_key}: {bad_val}");
            assert_eq!(rejected.payload["inputPath"], json!(format!("$.{bad_key}")));
            assert_eq!(rejected.payload["degradedReason"], json!("dom_query_selector_invalid"));
            assert_eq!(rejected.payload["domPageMatched"], json!(false));
            assert_eq!(rejected.payload["domEvaluateAttempted"], json!(false));
            assert_eq!(rejected.payload["domEvaluateResultReceived"], json!(false));
            assert_eq!(rejected.payload["dispatched"], json!(false));
            assert_eq!(rejected.payload["verified"], json!(false));
            assert_eq!(listener.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        }
        drop(listener);

        // Missing page in /json/list must not report completed content absence.
        let page_listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let page_port = page_listener.local_addr().unwrap().port();
        let page_server = thread::spawn(move || {
            let (mut stream, _) = page_listener.accept().unwrap();
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n[]")
                .unwrap();
        });
        let mut no_page_env = RuntimeEnv::new();
        no_page_env.insert(
            "WINDOWS_CONTROL_MCP_DOM_CDP_URL".to_string(),
            format!("http://127.0.0.1:{page_port}"),
        );
        let no_page_err = dom_find(&no_page_env, json!({ "selector": "#btn" }).as_object().unwrap()).unwrap_err();
        page_server.join().unwrap();
        assert_eq!(no_page_err.code, "target_not_found");
        assert_eq!(no_page_err.payload["domPageMatched"], json!(false));
        assert_eq!(no_page_err.payload["domEvaluateAttempted"], json!(false));
        assert_eq!(no_page_err.payload["domEvaluateResultReceived"], json!(false));
        assert_eq!(no_page_err.payload["degradedReason"], json!("dom_page_not_found"));
        assert_eq!(no_page_err.payload["observationCompleted"], json!(false));
        assert_eq!(no_page_err.payload["observationStatus"], json!("unavailable"));

        //Runtime.evaluate exceptionDetails (e.g. invalid CSS selector) must not masquerade as target_not_found.
        let mock_exc = MockCdp::start(vec![Some(json!({
            "exceptionDetails": {
                "text": "Uncaught DOMException: Failed to execute 'querySelectorAll' on 'Document': '[invalid' is not a valid selector."
            }
        }))]);
        let mut ws_env = RuntimeEnv::new();
        ws_env.insert(
            "WINDOWS_CONTROL_MCP_DOM_CDP_URL".to_string(),
            mock_exc.target["wsUrl"].as_str().unwrap().to_string(),
        );
        let exc_err = dom_find(&ws_env, json!({ "selector": "[invalid" }).as_object().unwrap()).unwrap_err();
        let exc_requests = mock_exc.finish();
        assert_eq!(exc_requests.len(), 1);
        assert_eq!(exc_err.code, "provider_unavailable");
        assert_eq!(exc_err.payload["degradedReason"], json!("dom_query_script_exception"));
        assert_eq!(exc_err.payload["domPageMatched"], json!(true));
        assert_eq!(exc_err.payload["domEvaluateAttempted"], json!(true));
        assert_eq!(exc_err.payload["domEvaluateResultReceived"], json!(true));
        assert_eq!(exc_err.payload["observationCompleted"], json!(false));
        assert_eq!(exc_err.payload["observationStatus"], json!("unavailable"));
        assert_eq!(exc_err.payload["dispatched"], json!(false));
        assert_eq!(exc_err.payload["verified"], json!(false));
        assert!(exc_err.payload["providerScriptError"]["text"].as_str().unwrap().contains("querySelectorAll"));

        // Malformed CDP responses missing result.value must not masquerade as target_not_found.
        let mock_malformed = MockCdp::start(vec![Some(json!({ "result": { "type": "undefined" } }))]);
        let mut malformed_env = RuntimeEnv::new();
        malformed_env.insert(
            "WINDOWS_CONTROL_MCP_DOM_CDP_URL".to_string(),
            mock_malformed.target["wsUrl"].as_str().unwrap().to_string(),
        );
        let malformed_err = dom_find(&malformed_env, json!({ "selector": "#btn" }).as_object().unwrap()).unwrap_err();
        let malformed_requests = mock_malformed.finish();
        assert_eq!(malformed_requests.len(), 1);
        assert_eq!(malformed_err.code, "provider_unavailable");
        assert_eq!(malformed_err.payload["degradedReason"], json!("dom_query_response_invalid"));
        assert_eq!(malformed_err.payload["domPageMatched"], json!(true));
        assert_eq!(malformed_err.payload["domEvaluateAttempted"], json!(true));
        assert_eq!(malformed_err.payload["domEvaluateResultReceived"], json!(true));
        assert_eq!(malformed_err.payload["observationCompleted"], json!(false));
        assert_eq!(malformed_err.payload["observationStatus"], json!("unavailable"));

        // Completed null evaluation reports target_not_found with completed not_found observation.
        let mock_miss = MockCdp::start(vec![Some(json!({
            "result": { "type": "object", "subtype": "null", "value": null }
        }))]);
        let mut miss_env = RuntimeEnv::new();
        miss_env.insert(
            "WINDOWS_CONTROL_MCP_DOM_CDP_URL".to_string(),
            mock_miss.target["wsUrl"].as_str().unwrap().to_string(),
        );
        let miss_err = dom_find(&miss_env, json!({ "text": "missing", "role": "button" }).as_object().unwrap()).unwrap_err();
        let miss_requests = mock_miss.finish();
        assert_eq!(miss_requests.len(), 1);
        assert_eq!(miss_err.code, "target_not_found");
        assert_eq!(miss_err.payload["domPageMatched"], json!(true));
        assert_eq!(miss_err.payload["domEvaluateAttempted"], json!(true));
        assert_eq!(miss_err.payload["domEvaluateResultReceived"], json!(true));
        assert_eq!(miss_err.payload["observationCompleted"], json!(true));
        assert_eq!(miss_err.payload["observationStatus"], json!("not_found"));
        assert_eq!(miss_err.payload["dispatched"], json!(false));
        assert_eq!(miss_err.payload["verified"], json!(false));

        // Found match propagates session and observation evidence through Runtime::run_tool.
        let root = std::env::temp_dir().join(format!("wcm-dom-find-{}", crate::result::trace_id()));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("screenshots")).unwrap();
        let mock_hit = MockCdp::start(vec![Some(json!({
            "result": {
                "value": {
                    "tagName": "BUTTON",
                    "text": "提交",
                    "role": "button",
                    "bounds": { "left": 12, "top": 24, "width": 80, "height": 32 }
                }
            }
        }))]);
        let mut runtime_env = RuntimeEnv::new();
        runtime_env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(), root.display().to_string());
        runtime_env.insert("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER".to_string(), "1".to_string());
        runtime_env.insert(
            "WINDOWS_CONTROL_MCP_DOM_CDP_URL".to_string(),
            mock_hit.target["wsUrl"].as_str().unwrap().to_string(),
        );
        let runtime = crate::runtime::Runtime::new(runtime_env);
        let resolved = runtime.run_tool(
            "target.resolve",
            &json!({ "kind": "dom", "query": { "text": "提交", "role": "button" }, "timeoutMs": 600 }),
        );
        let hit_requests = mock_hit.finish();
        std::fs::remove_dir(root.join("screenshots")).unwrap();
        std::fs::remove_dir(root).unwrap();
        assert_eq!(hit_requests.len(), 1);
        assert_eq!(resolved["ok"], json!(true));
        for section in ["data", "evidence"] {
            assert_eq!(resolved[section]["domPageMatched"], json!(true));
            assert_eq!(resolved[section]["domEvaluateAttempted"], json!(true));
            assert_eq!(resolved[section]["domEvaluateResultReceived"], json!(true));
            assert_eq!(resolved[section]["observationCompleted"], json!(true));
            assert_eq!(resolved[section]["observationStatus"], json!("found"));
            assert_eq!(resolved[section]["dispatched"], json!(false));
            assert_eq!(resolved[section]["verified"], json!(false));
            assert_eq!(resolved[section]["visualChangeObserved"], Value::Null);
            assert_eq!(resolved[section]["minimizedWakeAttempted"], json!(false));
            assert_eq!(resolved[section]["minimizedWakeApplied"], json!(false));
            assert!(resolved[section].get("foregroundPreserved").is_some());
            assert!(resolved[section].get("cursorPreserved").is_some());
            assert!(resolved[section].get("backgroundSafe").is_some());
            assert_eq!(resolved[section]["timeoutMs"], json!(600));
            assert_eq!(resolved[section]["timeoutScope"], json!("not_applied"));
        }
        assert_eq!(resolved["data"]["target"]["selector"], json!(""));
        assert_eq!(resolved["data"]["target"]["text"], json!("提交"));
        assert_eq!(resolved["data"]["target"]["role"], json!("button"));

        let mut direct_env = RuntimeEnv::new();
        direct_env.insert("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER".to_string(), "1".to_string());
        let direct_rt = crate::runtime::Runtime::new(direct_env);
        let unknown_direct = direct_rt.run_tool(
            "dom.find",
            &json!({ "selector": "#submit", "unexpected": 1 }),
        );
        assert_eq!(unknown_direct["ok"], json!(false));
        assert_eq!(unknown_direct["error"]["code"], json!("validation_failed"));
        assert_eq!(unknown_direct["evidence"]["inputPath"], json!("$.unexpected"));
        assert_eq!(unknown_direct["evidence"]["domPageMatched"], json!(false));
        assert_eq!(unknown_direct["evidence"]["domEvaluateAttempted"], json!(false));
        assert_eq!(unknown_direct["evidence"]["domEvaluateResultReceived"], json!(false));
        assert_eq!(unknown_direct["evidence"]["dispatched"], json!(false));
        assert_eq!(unknown_direct["evidence"]["verified"], json!(false));

        let bad_direct_page = direct_rt.run_tool(
            "dom.find",
            &json!({ "selector": "#submit", "pageId": 123 }),
        );
        assert_eq!(bad_direct_page["error"]["code"], json!("validation_failed"));
        assert_eq!(bad_direct_page["evidence"]["inputPath"], json!("$.pageId"));

        let bad_resolve_page = direct_rt.run_tool(
            "target.resolve",
            &json!({ "kind": "dom", "query": { "selector": "#submit", "pageId": 123 } }),
        );
        assert_eq!(bad_resolve_page["error"]["code"], json!("validation_failed"));
        assert_eq!(bad_resolve_page["evidence"]["inputPath"], json!("$.query.pageId"));
        assert_eq!(bad_resolve_page["evidence"]["domPageMatched"], json!(false));
        assert_eq!(bad_resolve_page["evidence"]["dispatched"], json!(false));
        assert_eq!(bad_resolve_page["evidence"]["verified"], json!(false));

        let changed_session = complete_dom_find(
            Ok(json!({ "ok": true, "provider": "dom" }).as_object().unwrap().clone()),
            SessionObservation {
                foreground_preserved: Some(true),
                cursor_preserved: Some(false),
            },
        )
        .unwrap();
        assert_eq!(changed_session["backgroundSafe"], json!(false));
        assert_eq!(
            changed_session["sessionObservationReason"],
            json!("user_session_changed_during_operation")
        );
        assert_eq!(
            changed_session["degradedReason"],
            json!("user_session_changed_during_operation")
        );
    }

    #[test]
    fn cdp_input_validates_explicit_coordinates_buttons_drag_scroll_and_timing_before_socket() {
        let mut bounded_target = MockCdp::start(Vec::new());
        bounded_target
            .target
            .insert("bounds".to_string(), json!({ "left": 100, "top": 200, "width": 40, "height": 20 }));
        let target_template = bounded_target.target.clone();
        assert!(bounded_target.finish().is_empty());

        for (action, args, expected_path) in [
            ("click", json!({ "x": 10 }), "$.y"),
            ("click", json!({ "y": 20 }), "$.x"),
            ("hover", json!({ "x": 1.5, "y": 2 }), "$.x"),
            ("scroll", json!({ "x": 10, "y": "20" }), "$.y"),
            ("click", json!({ "x": i64::from(i32::MAX) + 1, "y": 0 }), "$.x"),
            ("click", json!({ "button": "primary" }), "$.button"),
            ("rightClick", json!({ "button": null }), "$.button"),
            ("hover", json!({ "button": 1 }), "$.button"),
            ("drag", json!({ "x": 10, "y": 20 }), "$.toX"),
            ("drag", json!({ "x": 10, "y": 20, "toX": 30 }), "$.toY"),
            ("drag", json!({ "x": 10, "y": 20, "toX": 30.5, "toY": 40 }), "$.toX"),
            ("drag", json!({ "x": 10, "y": 20, "toX": 30, "toY": 40, "steps": 0 }), "$.steps"),
            ("drag", json!({ "x": 10, "y": 20, "toX": 30, "toY": 40, "steps": 201 }), "$.steps"),
            ("drag", json!({ "x": 10, "y": 20, "toX": 30, "toY": 40, "steps": 2.5 }), "$.steps"),
            ("drag", json!({ "x": 10, "y": 20, "toX": 30, "toY": 40, "durationMs": -1 }), "$.durationMs"),
            ("longPress", json!({ "x": 10, "y": 20, "durationMs": 10001 }), "$.durationMs"),
            ("longPress", json!({ "x": 10, "y": 20, "durationMs": 10.5 }), "$.durationMs"),
            ("pressKey", json!({ "key": "Enter", "durationMs": "10" }), "$.durationMs"),
            ("pressKey", json!({ "key": "Enter", "durationMs": -5 }), "$.durationMs"),
            ("scroll", json!({ "deltaX": 0.5 }), "$.deltaX"),
            ("scroll", json!({ "deltaY": "-120" }), "$.deltaY"),
            ("typeText", json!({ "text": 123 }), "$.text"),
            ("unsupportedAction", json!({}), "$.action"),
        ] {
            let mut mock = MockCdp::start(Vec::new());
            mock.target.insert("bounds".to_string(), target_template["bounds"].clone());
            let err = dom_input_dispatch(&mock.target, action, args.as_object().unwrap()).unwrap_err();
            let requests = mock.finish();
            assert!(requests.is_empty(), "{action}/{args}: {requests:?}");
            assert_eq!(err.code, "validation_failed", "{action}/{args}");
            assert_eq!(err.payload["inputPath"], json!(expected_path), "{action}/{args}");
            assert_eq!(err.payload["dispatched"], json!(false), "{action}/{args}");
            assert_eq!(err.payload["dispatchStage"], json!("before_dispatch"), "{action}/{args}");
            assert_eq!(err.payload["dispatchPrimitiveAttempts"], json!(0), "{action}/{args}");
            assert_eq!(err.payload["dispatchPrimitiveAcknowledgements"], json!(0), "{action}/{args}");
            assert_eq!(err.payload["partialDispatchPossible"], json!(false), "{action}/{args}");
            assert_eq!(err.payload["verified"], json!(false), "{action}/{args}");
            if action == "pressKey" {
                assert_eq!(err.payload["domFocusRequestAttempted"], json!(false));
                assert_eq!(err.payload["domFocusCallAttempted"], json!(false));
            }
            if matches!(action, "click" | "rightClick" | "longPress" | "drag" | "pressKey") {
                assert_eq!(err.payload["cleanupAttempted"], json!(false));
                assert_eq!(err.payload["pendingReleaseCount"], json!(0));
            }
        }

        // Valid steps in 101..=200 and integral JSON floats must not be truncated at 100.
        let mock = MockCdp::start(vec![Some(json!({})); 153]);
        let drag = dom_input_dispatch(
            &mock.target,
            "drag",
            json!({
                "x": 10.0, "y": 20.0, "toX": 160.0, "toY": 170.0,
                "button": "  MiDdLe ", "steps": 150.0, "durationMs": 0.0,
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        let drag_requests = mock.finish();
        assert_eq!(drag_requests.len(), 153);
        assert_eq!(drag_requests[1]["params"]["button"], json!("middle"));
        assert_eq!(drag_requests[1]["params"]["buttons"], json!(4));
        assert_eq!(drag_requests[151]["params"]["x"], json!(160.0));
        assert_eq!(drag_requests[151]["params"]["y"], json!(170.0));
        assert_eq!(drag["dispatchPrimitiveAcknowledgements"], json!(153));
        assert_eq!(drag["dispatched"], json!(true));
        assert_eq!(drag["verified"], json!(false));

        // Non-zero scroll preserves integral floats; zero scroll is a non-dispatched no-op.
        let mock = MockCdp::start(vec![Some(json!({}))]);
        let wheel = dom_input_dispatch(
            &mock.target,
            "scroll",
            json!({ "x": 12.0, "y": 34.0, "deltaX": -15.0, "deltaY": 120.0 })
                .as_object()
                .unwrap(),
        )
        .unwrap();
        let wheel_requests = mock.finish();
        assert_eq!(wheel_requests.len(), 1);
        assert_eq!(
            wheel_requests[0]["params"],
            json!({ "type": "mouseWheel", "x": 12.0, "y": 34.0, "deltaX": -15.0, "deltaY": -120.0 })
        );
        assert_eq!(wheel["dispatched"], json!(true));
        assert_eq!(wheel["deltaX"], json!(-15));
        assert_eq!(wheel["deltaY"], json!(120));
        assert_eq!(wheel["verified"], json!(false));

        for (mut args, dx, dy) in [
            (json!({"deltaX":-15.0}), -15., 0.), (json!({}), 0., 120.),
            (json!({"deltaX":40000, "deltaY":-40000}), 40000., 40000.),
        ] {
            let mock = MockCdp::start(vec![Some(json!({}))]);
            args["x"] = json!(0);
            args["y"] = json!(0);
            let wheel = dom_input_dispatch(&mock.target, "scroll", args.as_object().unwrap()).unwrap();
            let requests = mock.finish();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0]["params"]["deltaX"], json!(dx));
            assert_eq!(requests[0]["params"]["deltaY"], json!(dy));
            assert_eq!(wheel["dispatched"], json!(true));
        }

        for zero_args in [
            json!({ "deltaX": 0.0 }),
            json!({ "deltaY": 0 }),
            json!({ "deltaX": 0, "deltaY": 0 }),
            json!({ "deltaX": 0.0, "deltaY": 0.0 }),
        ] {
            let mock = MockCdp::start(Vec::new());
            let runtime = crate::runtime::Runtime::new(RuntimeEnv::new());
            runtime.set_target("dom-scroll", mock.target.clone());
            let mut call_args = zero_args.as_object().cloned().unwrap();
            call_args.insert("targetId".to_string(), json!("dom-scroll"));
            call_args.insert("action".to_string(), json!("scroll"));
            let result = runtime.run_tool("action.interact", &Value::Object(call_args));
            let requests = mock.finish();
            assert!(requests.is_empty(), "{zero_args}");
            assert_eq!(result["ok"], json!(true), "{result:?}");
            for section in ["data", "evidence"] {
                assert_eq!(result[section]["route"], json!("cdp-input"));
                assert_eq!(result[section]["dispatched"], json!(false));
                assert_eq!(result[section]["dispatchStage"], json!("before_dispatch"));
                assert_eq!(result[section]["dispatchPrimitiveAttempts"], json!(0));
                assert_eq!(result[section]["dispatchPrimitiveAcknowledgements"], json!(0));
                assert_eq!(result[section]["noOp"], json!(true));
                assert_eq!(result[section]["noOpReason"], json!("zero_scroll_delta"));
                assert_eq!(result[section]["deltaX"], json!(0));
                assert_eq!(result[section]["deltaY"], json!(0));
                assert_eq!(result[section]["verificationMethod"], json!("none"));
                assert_eq!(result[section]["verified"], json!(false));
            }
        }

        // Runtime pre-dispatch DOM validation failure reports an accurate non-dispatched repair hint.
        let mock = MockCdp::start(Vec::new());
        let runtime = crate::runtime::Runtime::new(RuntimeEnv::new());
        runtime.set_target("dom-invalid", mock.target.clone());
        let rejected = runtime.run_tool(
            "action.interact",
            &json!({ "targetId": "dom-invalid", "action": "drag", "x": 10, "y": 20, "toX": 30, "toY": 40, "steps": 0 }),
        );
        assert!(mock.finish().is_empty());
        assert_eq!(rejected["ok"], json!(false));
        assert_eq!(rejected["error"]["code"], json!("validation_failed"));
        let hint = rejected["error"]["nextAction"].as_str().unwrap();
        assert!(hint.contains("no CDP command was dispatched"), "{hint}");
        assert_eq!(rejected["evidence"]["inputPath"], json!("$.steps"));
        assert_eq!(rejected["evidence"]["dispatched"], json!(false));
        assert_eq!(rejected["evidence"]["partialDispatchPossible"], json!(false));
        assert_eq!(rejected["evidence"]["verified"], json!(false));
    }
}
