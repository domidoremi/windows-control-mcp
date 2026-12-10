use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use wcm_core::{
    Runtime, SERVER_VERSION, apply_evidence_level, now_ms, resolve_automation_profile,
};

pub struct AgentServer {
    listener: TcpListener,
    local_addr: SocketAddr,
    runtime: Arc<Runtime>,
    token: Arc<String>,
    started_at: i64,
    shutdown: Arc<AtomicBool>,
}

impl AgentServer {
    pub fn bind(host: &str, port: u16, runtime: Runtime, token: String) -> std::io::Result<Self> {
        let listener = TcpListener::bind((host, port))?;
        let local_addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            local_addr,
            runtime: Arc::new(runtime),
            token: Arc::new(token),
            started_at: now_ms(),
            shutdown: Arc::new(AtomicBool::new(false)),
        })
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
                Ok((stream, _peer)) => {
                    let rt = Arc::clone(&self.runtime);
                    let tok = Arc::clone(&self.token);
                    let started = self.started_at;
                    thread::spawn(move || {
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
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    let mut content_length: usize = 0;
    let mut auth_header: Option<String> = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0).min(2 * 1024 * 1024);
            } else if key == "authorization" {
                auth_header = Some(val.to_string());
            }
        }
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body)?;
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
        .is_some_and(|tok| tok == expected_token);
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
