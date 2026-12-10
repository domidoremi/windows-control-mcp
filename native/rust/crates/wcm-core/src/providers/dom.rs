use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde_json::{Value, json};

use crate::providers::{ProviderError, hash_text_16};
use crate::types::{JsonObject, RuntimeEnv};

const CDP_TIMEOUT: Duration = Duration::from_millis(2500);
const MAX_HTTP_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_WS_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_WS_CONTROL_PAYLOAD: usize = 125;
const MAX_WS_FRAME_STEPS: usize = 1024;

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
    None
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

fn connect_loopback_with_timeout(
    host: &str,
    port: u16,
    timeout: Duration,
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
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => {
                let _ = stream.set_read_timeout(Some(timeout));
                let _ = stream.set_write_timeout(Some(timeout));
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

fn http_get_json(url: &str) -> Result<Value, ProviderError> {
    let (host, port, path) = parse_loopback_host_port(url)?;
    let mut stream = connect_loopback_with_timeout(&host, port, CDP_TIMEOUT)?;

    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| ProviderError::unavailable(format!("CDP HTTP write failed: {e}")))?;
    let mut raw = Vec::new();
    stream
        .take((MAX_HTTP_RESPONSE_BYTES + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|e| ProviderError::unavailable(format!("CDP HTTP read failed: {e}")))?;
    if raw.len() > MAX_HTTP_RESPONSE_BYTES {
        return Err(ProviderError::unavailable("CDP HTTP response too large"));
    }
    let text = String::from_utf8_lossy(&raw);
    let Some((_headers, body)) = text.split_once("\r\n\r\n") else {
        return Err(ProviderError::unavailable("Malformed CDP HTTP response"));
    };
    serde_json::from_str(body.trim())
        .map_err(|e| ProviderError::unavailable(format!("Invalid CDP JSON response: {e}")))
}

fn ws_cdp_call(ws_url: &str, method: &str, params: Value) -> Result<Value, ProviderError> {
    let (host, port, path) = parse_loopback_host_port(ws_url)?;
    let mut stream = connect_loopback_with_timeout(&host, port, CDP_TIMEOUT)?;

    let key = BASE64_STANDARD.encode(b"wcm-rust-cdp-key");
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
    let mut status_line = String::new();
    reader
        .read_line(&mut status_line)
        .map_err(|e| ProviderError::unavailable(format!("CDP WS status read failed: {e}")))?;
    if !status_line.contains("101") {
        return Err(ProviderError::unavailable(format!(
            "CDP WebSocket upgrade rejected: {}",
            status_line.trim()
        )));
    }
    loop {
        let mut header = String::new();
        let n = reader
            .read_line(&mut header)
            .map_err(|e| ProviderError::unavailable(format!("CDP WS header read failed: {e}")))?;
        if n == 0 || header == "\r\n" || header == "\n" {
            break;
        }
    }

    let payload_str = serde_json::to_string(&json!({
        "id": 1,
        "method": method,
        "params": params
    }))
    .map_err(|e| ProviderError::unavailable(format!("CDP JSON encode failed: {e}")))?;
    ws_write_text_frame(&mut stream, payload_str.as_bytes())?;

    for _ in 0..32 {
        let frame = ws_read_text_message(&mut reader, &mut stream, MAX_WS_FRAME_BYTES)?;
        let parsed: Value = serde_json::from_str(&frame)
            .map_err(|e| ProviderError::unavailable(format!("CDP WS JSON parse failed: {e}")))?;
        if parsed.get("id") == Some(&json!(1)) {
            if let Some(err) = parsed.get("error") {
                return Err(ProviderError::unavailable(format!("CDP error: {err}")));
            }
            return Ok(parsed.get("result").cloned().unwrap_or_else(|| json!({})));
        }
    }
    Err(ProviderError::unavailable("Timed out waiting for CDP response"))
}

fn ws_write_frame<W: Write>(stream: &mut W, opcode: u8, data: &[u8]) -> Result<(), ProviderError> {
    let mask: [u8; 4] = [0x37, 0xfa, 0x21, 0x3d];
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

fn select_page(env: &RuntimeEnv, query: &JsonObject) -> Result<Value, ProviderError> {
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
    if endpoint.starts_with("ws://") {
        return Ok(json!({
            "id": "direct",
            "url": endpoint,
            "title": "CDP Direct",
            "webSocketDebuggerUrl": endpoint
        }));
    }
    let list_url = format!("{}/json/list", endpoint.trim_end_matches('/'));
    let pages = http_get_json(&list_url)?;
    let arr = pages
        .as_array()
        .ok_or_else(|| ProviderError::unavailable("CDP /json/list did not return an array"))?;
    let page_id = query.get("pageId").and_then(Value::as_str).unwrap_or("");
    let page_url = query.get("pageUrl").and_then(Value::as_str).unwrap_or("");
    let page_title = query.get("pageTitle").and_then(Value::as_str).unwrap_or("");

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
    Err(ProviderError::new(
        "target_not_found",
        "No matching CDP page target was found.",
        json_err("target_not_found", "No matching CDP page target was found."),
    ))
}

pub fn dom_find(env: &RuntimeEnv, query: &JsonObject) -> Result<JsonObject, ProviderError> {
    let page = select_page(env, query)?;
    let ws_url = page
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .ok_or_else(|| ProviderError::unavailable("CDP page missing webSocketDebuggerUrl"))?;
    let selector = query.get("selector").and_then(Value::as_str).unwrap_or("");
    let text = query.get("text").and_then(Value::as_str).unwrap_or("");
    let role = query.get("role").and_then(Value::as_str).unwrap_or("");
    if selector.is_empty() && text.is_empty() && role.is_empty() {
        return Err(ProviderError::new(
            "validation_failed",
            "dom.find requires selector, text, or role.",
            json_err("validation_failed", "dom.find requires selector, text, or role."),
        ));
    }

    let expr = format!(
        r#"(() => {{
  const sel = {sel};
  const txt = {txt};
  const role = {role};
  const list = sel ? Array.from(document.querySelectorAll(sel)) : Array.from(document.querySelectorAll('*'));
  const match = list.find(el => {{
    if (role && (el.getAttribute('role') || '').toLowerCase() !== role.toLowerCase()) return false;
    if (txt && !(el.innerText || el.textContent || '').toLowerCase().includes(txt.toLowerCase())) return false;
    return true;
  }});
  if (!match) return null;
  const r = match.getBoundingClientRect();
  return {{
    tagName: match.tagName,
    text: (match.innerText || match.textContent || '').trim().slice(0, 120),
    role: match.getAttribute('role') || '',
    bounds: {{ left: Math.round(r.left), top: Math.round(r.top), width: Math.round(r.width), height: Math.round(r.height) }}
  }};
}})()"#,
        sel = serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".to_string()),
        txt = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string()),
        role = serde_json::to_string(role).unwrap_or_else(|_| "\"\"".to_string()),
    );
    let res = ws_cdp_call(
        ws_url,
        "Runtime.evaluate",
        json!({ "expression": expr, "returnByValue": true }),
    )?;
    let val = res
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .unwrap_or(Value::Null);
    if val.is_null() {
        return Err(ProviderError::new(
            "target_not_found",
            "No DOM element matched the query.",
            json_err("target_not_found", "No DOM element matched the query."),
        ));
    }

    let page_id = page.get("id").and_then(Value::as_str).unwrap_or("page");
    let target_id = format!(
        "dom:{}",
        hash_text_16(&format!("{page_id}:{selector}:{text}:{role}"))
    );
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
    out.insert("target".to_string(), Value::Object(target));
    Ok(out)
}

pub fn dom_action(
    target: &JsonObject,
    action: &str,
    value: Option<&str>,
    direction: Option<&str>,
    amount: usize,
) -> Result<JsonObject, ProviderError> {
    let ws_url = target
        .get("wsUrl")
        .and_then(Value::as_str)
        .ok_or_else(|| ProviderError::unavailable("DOM target missing wsUrl"))?;
    let selector = target.get("selector").and_then(Value::as_str).unwrap_or("");
    let expr = format!(
        r#"(() => {{
  const el = {sel} ? document.querySelector({sel}) : null;
  if (!el) return {{ ok: false, reason: 'stale_target' }};
  const act = {act};
  if (act === 'click') {{ el.click(); return {{ ok: true }}; }}
  if (act === 'scroll') {{
    const amt = {amt} * 120;
    const dir = {dir};
    const dx = dir === 'left' ? -amt : dir === 'right' ? amt : 0;
    const dy = dir === 'up' ? -amt : dir === 'down' ? amt : 0;
    el.scrollBy(dx, dy);
    return {{ ok: true }};
  }}
  if (act === 'setValue' || act === 'select') {{
    el.value = {val};
    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
    el.dispatchEvent(new Event('change', {{ bubbles: true }}));
    return {{ ok: true }};
  }}
  return {{ ok: false, reason: 'validation_failed' }};
}})()"#,
        sel = serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".to_string()),
        act = serde_json::to_string(action).unwrap_or_else(|_| "\"\"".to_string()),
        val = serde_json::to_string(value.unwrap_or("")).unwrap_or_else(|_| "\"\"".to_string()),
        dir = serde_json::to_string(direction.unwrap_or("down"))
            .unwrap_or_else(|_| "\"down\"".to_string()),
        amt = amount.clamp(1, 20),
    );
    let res = ws_cdp_call(
        ws_url,
        "Runtime.evaluate",
        json!({ "expression": expr, "returnByValue": true }),
    )?;
    let val = res
        .get("result")
        .and_then(|r| r.get("value"))
        .cloned()
        .unwrap_or(Value::Null);
    if val.get("ok") != Some(&json!(true)) {
        let reason = val
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("stale_target");
        return Err(ProviderError::new(
            reason,
            format!("DOM {action} failed ({reason})."),
            json_err(reason, &format!("DOM {action} failed")),
        ));
    }
    let mut out = JsonObject::new();
    out.insert("ok".to_string(), json!(true));
    out.insert("provider".to_string(), json!("dom"));
    out.insert("route".to_string(), json!("dom"));
    out.insert("action".to_string(), json!(action));
    out.insert("pointerMoved".to_string(), json!(false));
    out.insert("foregroundChanged".to_string(), json!(false));
    Ok(out)
}

pub fn dom_screenshot(target: &JsonObject, output_path: &Path) -> Result<JsonObject, ProviderError> {
    let ws_url = target
        .get("wsUrl")
        .and_then(Value::as_str)
        .ok_or_else(|| ProviderError::unavailable("DOM target missing wsUrl"))?;
    let res = ws_cdp_call(ws_url, "Page.captureScreenshot", json!({ "format": "png" }))?;
    let b64 = res
        .get("data")
        .and_then(Value::as_str)
        .ok_or_else(|| ProviderError::unavailable("CDP Page.captureScreenshot returned no data"))?;
    let bytes = BASE64_STANDARD
        .decode(b64)
        .map_err(|e| ProviderError::unavailable(format!("Invalid base64 PNG from CDP: {e}")))?;
    if let Some(parent) = output_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(output_path, &bytes)
        .map_err(|e| ProviderError::unavailable(format!("Failed writing DOM screenshot: {e}")))?;
    let mut out = JsonObject::new();
    out.insert("ok".to_string(), json!(true));
    out.insert("provider".to_string(), json!("dom"));
    out.insert("captureMethod".to_string(), json!("cdp-page-capture"));
    out.insert("captureReliable".to_string(), json!(true));
    out.insert("fallbackRequired".to_string(), json!(false));
    out.insert("path".to_string(), json!(output_path.display().to_string()));
    out.insert("bytes".to_string(), json!(bytes.len()));
    Ok(out)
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
    fn connect_loopback_with_timeout_fails_on_closed_port() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let err = connect_loopback_with_timeout("127.0.0.1", port, Duration::from_millis(200))
            .unwrap_err();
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
            loop {
                let mut line = String::new();
                let n = reader.read_line(&mut line).unwrap();
                if n == 0 || line == "\r\n" || line == "\n" {
                    break;
                }
            }
            stream
                .write_all(
                    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: dummy\r\n\r\n",
                )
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
}
