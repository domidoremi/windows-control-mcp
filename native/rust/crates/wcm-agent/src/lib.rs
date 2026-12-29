#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod process;
pub mod server;

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use wcm_core::{RuntimeEnv, trace_id};

pub const DEFAULT_AGENT_HOST: &str = "127.0.0.1";
pub const DEFAULT_AGENT_PORT: u16 = 43127;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    read_session_result(env).ok().flatten()
}

fn read_session_result(env: &RuntimeEnv) -> io::Result<Option<AgentSession>> {
    let text = match fs::read_to_string(session_file_path(env)) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(io::Error::new(
                err.kind(),
                "agent session state could not be read",
            ));
        }
    };
    serde_json::from_str(&text).map(Some).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidData, "agent session state is invalid")
    })
}

fn running_session(env: &RuntimeEnv) -> io::Result<Option<AgentSession>> {
    let (running, session) = status_result(env)?;
    Ok(session.filter(|_| running))
}

fn lock_session(env: &RuntimeEnv) -> io::Result<fs::File> {
    let dir = wcm_core::audit::runtime_dir(env);
    fs::create_dir_all(&dir)?;
    // Keep a stable lock file across restarts. Locking the JSON itself would
    // prevent Windows clients from reading the running session.
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("agent-session.lock"))?;
    lock.try_lock()?;
    Ok(lock)
}

/// Publish the bound endpoint and retain the returned lock for the server lifetime.
pub fn claim_session(env: &RuntimeEnv, session: &AgentSession) -> io::Result<fs::File> {
    let owner = lock_session(env)?;
    // Also respect a live session written by an older agent without a lock.
    if running_session(env)?.is_some() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "agent already running"));
    }
    // Startup and status read without taking the server's lifetime lock.
    // Publish a complete record so readers never see a truncated JSON file.
    let path = session_file_path(env);
    let pending = path.with_extension(format!("{}.tmp", trace_id()));
    let data = serde_json::to_vec_pretty(session)?;
    let mut file = fs::File::create_new(&pending)?;
    let written = file.write_all(&data);
    drop(file);
    if let Err(err) = written.and_then(|()| fs::rename(&pending, &path)) {
        if let Err(cleanup) = fs::remove_file(&pending)
            && cleanup.kind() != io::ErrorKind::NotFound
        {
            return Err(io::Error::new(err.kind(), format!("{err}; remove pending session: {cleanup}")));
        }
        return Err(err);
    }
    Ok(owner)
}

pub fn write_session(env: &RuntimeEnv, session: &AgentSession) -> io::Result<()> {
    claim_session(env, session).map(drop)
}

fn remove_session(env: &RuntimeEnv, expected: &AgentSession) -> io::Result<bool> {
    // Only called after exit. Do not let a replacement publish between the
    // identity check and removal of the previous session.
    let _owner = lock_session(env)?;
    if read_session_result(env)?.as_ref() != Some(expected) {
        return Ok(false);
    }
    fs::remove_file(session_file_path(env))?;
    Ok(true)
}

pub fn status(env: &RuntimeEnv) -> (bool, Option<AgentSession>) {
    status_result(env).unwrap_or((false, None))
}

pub fn status_result(env: &RuntimeEnv) -> io::Result<(bool, Option<AgentSession>)> {
    let session = read_session_result(env)?;
    let running = match &session {
        Some(session) => process::session_running(session)?,
        None => false,
    };
    Ok((running, session))
}

pub fn stop(env: &RuntimeEnv) -> bool {
    stop_result(env).unwrap_or(false)
}

pub fn stop_result(env: &RuntimeEnv) -> io::Result<bool> {
    stop_with(env, process::stop_session)
}

fn stop_with(
    env: &RuntimeEnv,
    stop_process: impl FnOnce(&AgentSession) -> io::Result<()>,
) -> io::Result<bool> {
    let Some(session) = read_session_result(env)? else {
        return Ok(false);
    };
    // Keep the record for a retry on failure, and leave a replacement session alone.
    stop_process(&session)?;
    match remove_session(env, &session) {
        Ok(true) => Ok(true),
        Ok(false) => Err(io::Error::other("agent exited but the session changed; check status")),
        Err(err) => Err(io::Error::new(
            err.kind(),
            format!("agent exited but session cleanup failed: {err}"),
        )),
    }
}

pub fn start_background(env: &RuntimeEnv, port: u16) -> std::io::Result<AgentSession> {
    if let Some(s) = running_session(env)? {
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
        let observed = match read_session_result(env) {
            Ok(session) => session,
            Err(err) => break err,
        };
        if let Some(session) = observed.filter(matches_child)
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
    if let Some(failed) = read_session_result(env)?.filter(matches_child) {
        remove_session(env, &failed).map_err(|err| {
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
    fn failed_start_reaps_child_and_preserves_unrelated_or_invalid_state() {
        const CHILD: &str = "WCM_TEST_DELAYED_AGENT_START";
        if std::env::var_os(CHILD).is_some() {
            thread::sleep(Duration::from_secs(30));
            return;
        }
        let dir = std::env::temp_dir().join(format!("wcm-agent-timeout-{}", trace_id()));
        fs::create_dir(&dir).unwrap();
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.display().to_string());
        let spawn = || Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::failed_start_reaps_child_and_preserves_unrelated_or_invalid_state"])
            .env(CHILD, "1")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut child = spawn();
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
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(child.try_wait().unwrap().is_some());
        assert!(saved.is_some_and(|s| s.token == other.token));

        let mut child = spawn();
        fs::write(session_file_path(&env), b"invalid").unwrap();
        let result = wait_for_startup(&env, &mut child, "current", DEFAULT_AGENT_PORT, Duration::ZERO);
        let reaped = child.try_wait().unwrap().is_some();
        if !reaped {
            reap_failed_start(&mut child).unwrap();
        }
        let retained = fs::read(session_file_path(&env)).unwrap();
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert!(reaped);
        assert_eq!(retained, b"invalid");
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

    fn stop_fixture() -> (RuntimeEnv, AgentSession) {
        let dir = std::env::temp_dir().join(format!("wcm-agent-stop-{}", trace_id()));
        fs::create_dir(&dir).unwrap();
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.display().to_string());
        let session = AgentSession {
            pid: u32::MAX - 1,
            host: DEFAULT_AGENT_HOST.into(),
            port: DEFAULT_AGENT_PORT,
            token: "test-agent".into(),
            started_at_ms: wcm_core::now_ms(),
        };
        write_session(&env, &session).unwrap();
        (env, session)
    }

    #[test]
    fn session_owner_blocks_competing_publication_and_cleanup_until_released() {
        let (env, session) = stop_fixture();
        let owner = claim_session(&env, &session).unwrap();
        let mut replacement = session.clone();
        replacement.token = "next-agent".into();
        let err = write_session(&env, &replacement).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(stop_with(&env, |_| Ok(())).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert!(read_session(&env).as_ref() == Some(&session));
        drop(owner);
        let next = claim_session(&env, &replacement).unwrap();
        assert!(read_session(&env).as_ref() == Some(&replacement));
        drop(next);
        assert!(stop_with(&env, |_| Ok(())).unwrap());
        fs::remove_dir_all(wcm_core::audit::runtime_dir(&env)).unwrap();
    }

    #[test]
    fn live_session_without_an_owner_lock_is_not_overwritten() {
        let (env, replacement) = stop_fixture();
        let live = AgentSession { pid: std::process::id(), ..replacement.clone() };
        write_session(&env, &live).unwrap();
        let err = claim_session(&env, &replacement).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert!(read_session(&env).as_ref() == Some(&live));
        fs::remove_dir_all(wcm_core::audit::runtime_dir(&env)).unwrap();
    }

    #[test]
    fn failed_or_unconfirmed_stop_keeps_session_for_retry() {
        let (env, _) = stop_fixture();
        let path = session_file_path(&env);
        let original = fs::read(&path).unwrap();
        for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::TimedOut] {
            assert_eq!(stop_with(&env, |_| Err(kind.into())).unwrap_err().kind(), kind);
            assert_eq!(fs::read(&path).unwrap(), original);
        }
        assert!(stop_with(&env, |_| Ok(())).unwrap());
        assert!(!path.exists());
        assert!(!stop(&env));
        fs::remove_file(path.with_extension("lock")).unwrap();
        fs::remove_dir(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn stop_preserves_session_replaced_during_exit_wait() {
        let (env, mut replacement) = stop_fixture();
        replacement.token = "next-agent".into();
        let err = stop_with(&env, |_| write_session(&env, &replacement)).unwrap_err();
        assert!(err.to_string().contains("session changed"));
        assert!(read_session(&env).as_ref() == Some(&replacement));
        fs::remove_dir_all(wcm_core::audit::runtime_dir(&env)).unwrap();
    }

    #[test]
    fn stop_clears_an_already_exited_session_but_not_an_invalid_pid() {
        let (env, session) = stop_fixture();
        assert!(stop(&env));
        assert!(!session_file_path(&env).exists());
        write_session(&env, &AgentSession { pid: 0, ..session }).unwrap();
        assert!(!stop(&env));
        assert!(session_file_path(&env).exists());
        fs::remove_dir_all(wcm_core::audit::runtime_dir(&env)).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn blocked_session_replace_preserves_previous_record_and_removes_pending_file() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

        let (env, session) = stop_fixture();
        let dir = wcm_core::audit::runtime_dir(&env);
        let reader = fs::OpenOptions::new().read(true)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
            .open(session_file_path(&env)).unwrap();
        let replacement = AgentSession { token: "next-agent".into(), ..session.clone() };
        let result = write_session(&env, &replacement);
        drop(reader);
        let saved = read_session(&env);
        let entries = fs::read_dir(&dir).unwrap().count();
        fs::remove_dir_all(dir).unwrap();
        assert!(result.is_err());
        assert!(saved.as_ref() == Some(&session));
        assert_eq!(entries, 2); // Session and lifetime lock only.
    }

    #[cfg(windows)]
    #[test]
    fn stop_reports_session_removal_failure_and_allows_retry() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

        let (env, _) = stop_fixture();
        let path = session_file_path(&env);
        let reader = fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0)
            .open(&path).unwrap();
        assert!(stop_with(&env, |_| Ok(())).is_err());
        drop(reader);
        assert!(stop_with(&env, |_| Ok(())).unwrap());
        fs::remove_file(path.with_extension("lock")).unwrap();
        fs::remove_dir(path.parent().unwrap()).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn session_predating_a_live_process_does_not_report_it_as_the_agent() {
        let (env, session) = stop_fixture();
        let stale = AgentSession { pid: std::process::id(), started_at_ms: 1, ..session };
        write_session(&env, &stale).unwrap();
        assert!(!status(&env).0);
        fs::remove_dir_all(wcm_core::audit::runtime_dir(&env)).unwrap();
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
