#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod process;
pub mod server;

use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use wcm_core::{RuntimeEnv, trace_id};

pub const DEFAULT_AGENT_HOST: &str = "127.0.0.1";
pub const DEFAULT_AGENT_PORT: u16 = 43127;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSession {
    pub pid: u32,
    pub host: String,
    pub port: u16,
    pub token: String,
    pub started_at_ms: i64,
}

pub fn session_file_path(env: &RuntimeEnv) -> PathBuf {
    wcm_core::audit::runtime_dir(env).join("agent-session.json")
}

pub fn read_session(env: &RuntimeEnv) -> Option<AgentSession> {
    let text = fs::read_to_string(session_file_path(env)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn write_session(env: &RuntimeEnv, session: &AgentSession) -> std::io::Result<()> {
    let path = session_file_path(env);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let encoded = serde_json::to_string_pretty(session)?;
    fs::write(path, encoded)
}

pub fn status(env: &RuntimeEnv) -> (bool, Option<AgentSession>) {
    match read_session(env) {
        Some(session) if process::is_process_alive(session.pid) => (true, Some(session)),
        Some(session) => (false, Some(session)),
        None => (false, None),
    }
}

pub fn stop(env: &RuntimeEnv) -> bool {
    let Some(session) = read_session(env) else {
        return false;
    };
    let killed = if process::is_process_alive(session.pid) {
        process::terminate_process(session.pid)
    } else {
        true
    };
    let _ = fs::remove_file(session_file_path(env));
    killed
}

pub fn start_background(env: &RuntimeEnv, port: u16) -> std::io::Result<AgentSession> {
    let (alive, existing) = status(env);
    if alive && let Some(s) = existing {
        return Ok(s);
    }
    let token = trace_id();
    let exe = std::env::current_exe()?;
    let mut cmd = Command::new(exe);
    cmd.args(["serve", "--port", &port.to_string(), "--token", &token])
        .env("WINDOWS_CONTROL_MCP_RUNTIME_DIR", wcm_core::audit::runtime_dir(env))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn()?;
    wait_for_startup(env, &mut child, &token, port, Duration::from_secs(3))
}

fn wait_for_startup(
    env: &RuntimeEnv,
    child: &mut Child,
    token: &str,
    port: u16,
    timeout: Duration,
) -> io::Result<AgentSession> {
    let deadline = Instant::now() + timeout;
    let pid = child.id();
    let matches_child = |session: &AgentSession| session.pid == pid && session.token == token;
    let failure = loop {
        match child.try_wait() {
            Ok(Some(status)) => break io::Error::other(format!(
                "windows-control-agent exited before reporting readiness ({status})"
            )),
            Ok(None) => {}
            Err(err) => break err,
        }
        // Only the child writes the session, after binding its listener. A TCP
        // connection alone could succeed against an unrelated process.
        if let Some(session) = read_session(env).filter(matches_child)
            && session.host == DEFAULT_AGENT_HOST
            && session.port != 0
            && (port == 0 || session.port == port)
        {
            return Ok(session);
        }
        if Instant::now() >= deadline {
            break io::Error::new(io::ErrorKind::TimedOut, "windows-control-agent startup timed out");
        }
        thread::sleep(Duration::from_millis(30));
    };

    if let Err(err) = reap_failed_start(child) {
        return Err(io::Error::new(failure.kind(), format!("{failure}; startup cleanup: {err}")));
    }
    if read_session(env).is_some_and(|s| matches_child(&s)) {
        fs::remove_file(session_file_path(env)).map_err(|err| {
            io::Error::new(failure.kind(), format!("{failure}; remove failed session: {err}"))
        })?;
    }
    Err(failure)
}

fn reap_failed_start(child: &mut Child) -> io::Result<()> {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return Ok(());
    }
    child.kill()?;
    let deadline = Instant::now() + Duration::from_secs(1);
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "child exit not confirmed"));
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::atomic::Ordering;
    use std::thread;

    use serde_json::{Value, json};
    use wcm_core::{Runtime, RuntimeEnv};

    use super::*;

    #[test]
    fn startup_timeout_reaps_child_without_removing_a_different_session() {
        const CHILD: &str = "WCM_TEST_DELAYED_AGENT_START";
        if std::env::var_os(CHILD).is_some() {
            thread::sleep(Duration::from_secs(30));
            return;
        }
        let dir = std::env::temp_dir().join(format!("wcm-agent-timeout-{}", trace_id()));
        fs::create_dir(&dir).unwrap();
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.display().to_string());
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::startup_timeout_reaps_child_without_removing_a_different_session"])
            .env(CHILD, "1")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let other = AgentSession {
            pid: child.id(),
            host: DEFAULT_AGENT_HOST.into(),
            port: DEFAULT_AGENT_PORT,
            token: "previous".into(),
            started_at_ms: 0,
        };
        write_session(&env, &other).unwrap();
        let result = wait_for_startup(&env, &mut child, "current", DEFAULT_AGENT_PORT, Duration::ZERO);
        let saved = read_session(&env);
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(child.try_wait().unwrap().is_some());
        assert!(saved.is_some_and(|s| s.token == other.token));
    }

    #[test]
    fn default_endpoint_matches_contract() {
        assert_eq!(DEFAULT_AGENT_HOST, "127.0.0.1");
        assert_eq!(DEFAULT_AGENT_PORT, 43127);
    }

    #[test]
    fn native_process_liveness_detects_current_and_dead_pid() {
        assert!(process::is_process_alive(std::process::id()));
        assert!(!process::is_process_alive(0));
        assert!(!process::is_process_alive(u32::MAX - 1));
    }

    #[test]
    fn http_agent_handles_auth_and_concurrent_calls() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let token = "test-secret-token".to_string();
        let srv = server::AgentServer::bind("127.0.0.1", 0, runtime, token.clone()).unwrap();
        let addr = srv.local_addr();
        let shutdown = srv.shutdown_handle();
        let handle = thread::spawn(move || {
            let _ = srv.serve();
        });

        let send_http = |req: String| -> (u16, Value) {
            let mut stream = TcpStream::connect(addr).unwrap();
            stream.write_all(req.as_bytes()).unwrap();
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
        };

        // /health works without auth
        let (code, body) = send_http(format!(
            "GET /health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        ));
        assert_eq!(code, 200);
        assert_eq!(body["nativeRuntime"], json!("rust"));

        // /tools without auth returns 401
        let (code, _) = send_http(format!(
            "GET /tools HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        ));
        assert_eq!(code, 401);

        // Concurrent /call requests with Bearer token
        let mut workers = Vec::new();
        for _ in 0..6 {
            let tok = token.clone();
            workers.push(thread::spawn(move || {
                let payload = r#"{"name":"health","arguments":{"evidenceLevel":"standard"}}"#;
                let req = format!(
                    "POST /call HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {tok}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let mut stream = TcpStream::connect(addr).unwrap();
                stream.write_all(req.as_bytes()).unwrap();
                let mut resp = String::new();
                stream.read_to_string(&mut resp).unwrap();
                let (_head, body) = resp.split_once("\r\n\r\n").unwrap();
                let parsed: Value = serde_json::from_str(body).unwrap();
                assert_eq!(parsed["ok"], json!(true));
                assert_eq!(parsed["data"]["nativeRuntime"], json!("rust"));
            }));
        }
        for w in workers {
            w.join().unwrap();
        }

        shutdown.store(true, Ordering::Relaxed);
        handle.join().unwrap();
    }
}
