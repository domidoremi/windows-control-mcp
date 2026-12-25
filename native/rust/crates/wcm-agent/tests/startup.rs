use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::mpsc;
use std::time::Duration;
use std::{fs, io, thread};

use serde_json::Value;
use wcm_agent::DEFAULT_AGENT_HOST;

fn agent(runtime: &Path, args: &[&str]) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_windows-control-agent"))
        .args(args)
        .env("WINDOWS_CONTROL_MCP_RUNTIME_DIR", runtime)
        .output()
}

#[test]
fn occupied_port_is_not_agent_readiness() -> io::Result<()> {
    let dir = std::env::temp_dir().join(format!("wcm-agent-start-{}", wcm_core::trace_id()));
    fs::create_dir(&dir)?;
    let listener = TcpListener::bind((DEFAULT_AGENT_HOST, 0))?;
    let port = listener.local_addr()?.port();
    let result = agent(&dir, &["start", "--port", &port.to_string()])?;
    let recorded = dir.join("agent-session.json").exists();
    fs::remove_dir_all(&dir)?;
    assert!(!result.status.success(), "start accepted an unrelated listener");
    assert!(!recorded, "failed start left a session");
    assert_eq!(serde_json::from_slice::<Value>(&result.stderr)?["ok"], false);
    Ok(())
}

#[test]
fn failed_session_write_prevents_startup() -> io::Result<()> {
    let dir = std::env::temp_dir().join(format!("wcm-agent-write-{}", wcm_core::trace_id()));
    fs::create_dir(&dir)?;
    fs::create_dir(dir.join("agent-session.json"))?;
    let result = agent(&dir, &["start", "--port", "0"])?;
    fs::remove_dir_all(&dir)?;
    assert!(!result.status.success());
    let error: Value = serde_json::from_slice(&result.stderr)?;
    assert_eq!(error["ok"], false);
    assert!(error["error"].as_str().is_some_and(|s| s.contains("exited")));
    Ok(())
}

#[test]
fn dynamic_port_returns_the_bound_session_before_stop() -> io::Result<()> {
    let dir = std::env::temp_dir().join(format!("wcm-agent-port-{}", wcm_core::trace_id()));
    fs::create_dir(&dir)?;
    let try_session_lock = || -> io::Result<()> {
        let lock = fs::File::options()
            .read(true)
            .write(true)
            .open(dir.join("agent-session.lock"))?;
        lock.try_lock()?;
        Ok(())
    };
    let (send, recv) = mpsc::channel();
    let runtime = dir.clone();
    let reader = thread::spawn(move || {
        let _ = send.send(agent(&runtime, &["start", "--port", "0"]));
    });
    // A background service holding the CLI output pipes must not block the test's stop command.
    let result = recv.recv_timeout(Duration::from_secs(10));
    let recorded = fs::read(dir.join("agent-session.json"));
    let while_running = try_session_lock();
    let stopped = agent(&dir, &["stop"])?;
    assert!(stopped.status.success());
    assert_eq!(serde_json::from_slice::<Value>(&stopped.stdout)?["stopped"], true);
    let after_stop = try_session_lock();
    fs::remove_dir_all(&dir)?;

    let result = result.map_err(io::Error::other)??;
    assert!(reader.join().is_ok());
    assert!(while_running.is_err_and(|err| err.kind() == io::ErrorKind::WouldBlock));
    after_stop?;
    assert!(result.status.success());
    let response: Value = serde_json::from_slice(&result.stdout)?;
    let session: Value = serde_json::from_slice(&recorded?)?;
    assert!(response["session"] == session);
    assert!(session["port"].as_u64().is_some_and(|port| port > 0));
    Ok(())
}
