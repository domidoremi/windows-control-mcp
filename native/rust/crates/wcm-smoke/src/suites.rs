use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Value, json};
use wcm_dev::checks::{ClientConfigOptions, check_client_config};
use wcm_dev::install::{
    InstallOptions, UninstallOptions, install_client, rollback_client, uninstall_client,
};

use crate::mcp_client::McpStdioClient;

#[derive(Debug, Clone, Default)]
pub struct CoreSmokeOptions {
    pub root: Option<PathBuf>,
    pub server_bin: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SmokeStep {
    pub name: String,
    pub ok: bool,
    pub duration_ms: u128,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SmokeReport {
    pub ok: bool,
    pub suite: String,
    pub server: String,
    pub duration_ms: u128,
    pub step_count: usize,
    pub steps: Vec<SmokeStep>,
}

pub fn run_core_smoke(options: CoreSmokeOptions) -> Result<SmokeReport, String> {
    let started = Instant::now();
    let mut client = McpStdioClient::spawn(
        options.root.as_deref(),
        options.server_bin.as_deref(),
        &[
            ("WINDOWS_CONTROL_MCP_PROFILE", "desktop-auto"),
            ("WINDOWS_CONTROL_MCP_ENABLE_AUDIT", "0"),
        ],
    )?;
    let server_desc = client.server_desc.clone();
    let mut steps = Vec::new();

    // 1. initialize
    let t0 = Instant::now();
    let init_resp = client.initialize()?;
    let server_info = initialized_server_info(&init_resp)?;
    steps.push(SmokeStep {
        name: "initialize".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: Some(server_info),
    });

    // 2. ping
    let t0 = Instant::now();
    let ping_resp = client.ping()?;
    if ping_resp.get("result").is_none() {
        return Err(format!("ping failed: {ping_resp}"));
    }
    steps.push(SmokeStep {
        name: "ping".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: None,
    });

    // 3. tools/list
    let t0 = Instant::now();
    let list_resp = client.tools_list()?;
    let tools = list_resp
        .pointer("/result/tools")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("tools/list missing tools array: {list_resp}"))?;
    if tools.is_empty() {
        return Err("tools/list returned 0 tools".to_owned());
    }
    let has_audit_query = tools
        .iter()
        .any(|t| t.get("name").and_then(Value::as_str) == Some("audit.query"));
    if has_audit_query {
        return Err("audit.query must not be exposed when WINDOWS_CONTROL_MCP_ENABLE_AUDIT=0".to_owned());
    }
    for tool in tools {
        if tool.get("inputSchema").is_none()
            || tool.get("outputSchema").is_none()
            || tool.get("annotations").is_none()
        {
            return Err(format!("tool missing required MCP metadata: {tool}"));
        }
    }
    steps.push(SmokeStep {
        name: "tools/list".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: Some(json!({ "toolCount": tools.len() })),
    });

    // 4. health, capabilities.list, provider.health
    for tool_name in ["health", "capabilities.list", "provider.health"] {
        let t0 = Instant::now();
        let resp = client.tools_call(tool_name, json!({}))?;
        let sc = structured_content(&resp, tool_name)?;
        if sc.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(format!("{tool_name} returned ok!=true: {sc}"));
        }
        steps.push(SmokeStep {
            name: format!("tools/call:{tool_name}"),
            ok: true,
            duration_ms: t0.elapsed().as_millis(),
            detail: None,
        });
    }

    // 5. observe.start -> observe.snapshot -> observe.events -> observe.stop
    let t0 = Instant::now();
    let start_resp = client.tools_call("observe.start", json!({}))?;
    let start_sc = structured_content(&start_resp, "observe.start")?;
    let session_id = start_sc
        .pointer("/summary/sessionId")
        .or_else(|| start_sc.pointer("/data/sessionId"))
        .and_then(Value::as_str)
        .ok_or_else(|| format!("observe.start missing sessionId: {start_sc}"))?
        .to_owned();
    let snap_resp = client.tools_call("observe.snapshot", json!({ "sessionId": session_id }))?;
    let snap_sc = structured_content(&snap_resp, "observe.snapshot")?;
    if snap_sc.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(format!("observe.snapshot failed: {snap_sc}"));
    }
    let events_resp = client.tools_call("observe.events", json!({ "sessionId": session_id }))?;
    let events_sc = structured_content(&events_resp, "observe.events")?;
    if events_sc.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(format!("observe.events failed: {events_sc}"));
    }
    let stop_resp = client.tools_call("observe.stop", json!({ "sessionId": session_id }))?;
    let stop_sc = structured_content(&stop_resp, "observe.stop")?;
    if stop_sc.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(format!("observe.stop failed: {stop_sc}"));
    }
    steps.push(SmokeStep {
        name: "observe.lifecycle".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: Some(json!({ "sessionId": session_id })),
    });

    // 6. window.list & window.active
    let t0 = Instant::now();
    let win_list_resp = client.tools_call("window.list", json!({ "limit": 5 }))?;
    let win_list_sc = structured_content(&win_list_resp, "window.list")?;
    if win_list_sc.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(format!("window.list failed: {win_list_sc}"));
    }
    let win_active_resp = client.tools_call("window.active", json!({}))?;
    let win_active_sc = structured_content(&win_active_resp, "window.active")?;
    if win_active_sc.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(format!("window.active failed: {win_active_sc}"));
    }
    steps.push(SmokeStep {
        name: "window.list+active".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: None,
    });

    // 7. automation.step dryRun -> execute -> idempotent replay
    let t0 = Instant::now();
    let dry_resp = client.tools_call(
        "automation.step",
        json!({
            "resolve": {
                "kind": "point",
                "bounds": { "left": 5, "top": 5, "width": 20, "height": 20 }
            },
            "action": { "type": "preview" },
            "dryRun": true,
            "evidenceLevel": "standard"
        }),
    )?;
    let dry_sc = structured_content(&dry_resp, "automation.step(dryRun)")?;
    let plan_id = dry_sc
        .pointer("/data/planId")
        .or_else(|| dry_sc.pointer("/summary/planId"))
        .and_then(Value::as_str)
        .ok_or_else(|| format!("automation.step dryRun missing planId: {dry_sc}"))?
        .to_owned();

    let exec_resp = client.tools_call(
        "automation.step",
        json!({
            "resolve": {
                "kind": "point",
                "bounds": { "left": 5, "top": 5, "width": 20, "height": 20 }
            },
            "action": { "type": "preview" },
            "dryRun": false,
            "expectedPlanId": plan_id,
            "idempotencyKey": "smoke-core-step-1",
            "evidenceLevel": "standard"
        }),
    )?;
    let exec_sc = structured_content(&exec_resp, "automation.step(exec)")?;
    if exec_sc.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(format!("automation.step execute failed: {exec_sc}"));
    }

    let replay_resp = client.tools_call(
        "automation.step",
        json!({
            "resolve": {
                "kind": "point",
                "bounds": { "left": 5, "top": 5, "width": 20, "height": 20 }
            },
            "action": { "type": "preview" },
            "dryRun": false,
            "expectedPlanId": plan_id,
            "idempotencyKey": "smoke-core-step-1",
            "evidenceLevel": "standard"
        }),
    )?;
    let replay_sc = structured_content(&replay_resp, "automation.step(replay)")?;
    if replay_sc
        .pointer("/data/replayed")
        .or_else(|| replay_sc.pointer("/summary/replayed"))
        .and_then(Value::as_bool)
        != Some(true)
    {
        return Err(format!(
            "automation.step replay did not set replayed=true: {replay_sc}"
        ));
    }
    steps.push(SmokeStep {
        name: "automation.step.dryRun+exec+replay".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: Some(json!({ "planId": plan_id })),
    });

    // 8. schema validation error on invalid arguments
    let t0 = Instant::now();
    let invalid_resp = client.tools_call(
        "window.list",
        json!({ "limit": "not-an-integer" }),
    )?;
    let invalid_sc = structured_content(&invalid_resp, "window.list(invalid)")?;
    if invalid_sc.get("ok").and_then(Value::as_bool) != Some(false) {
        return Err(format!(
            "expected schema validation failure for invalid window.list args, got: {invalid_sc}"
        ));
    }
    steps.push(SmokeStep {
        name: "schema.validation.error".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: None,
    });

    let t0 = Instant::now();
    let cleanup = client.finish()?;
    steps.push(SmokeStep {
        name: "mcp.shutdown".to_string(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: Some(cleanup),
    });

    Ok(SmokeReport {
        ok: true,
        suite: "core".to_owned(),
        server: server_desc,
        duration_ms: started.elapsed().as_millis(),
        step_count: steps.len(),
        steps,
    })
}

pub fn run_install_rollback_smoke(root: Option<&Path>) -> Result<SmokeReport, String> {
    let started = Instant::now();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp = std::env::temp_dir().join(format!(
        "wcm-smoke-install-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&temp).map_err(|e| format!("create temp dir: {e}"))?;

    let outcome = run_install_rollback_inner(root, &temp, started);
    let _ = fs::remove_dir_all(&temp);
    outcome
}

fn run_install_rollback_inner(
    root: Option<&Path>,
    temp: &Path,
    started: Instant,
) -> Result<SmokeReport, String> {
    let config_path = temp.join("claude_desktop_config.json");
    let backup_dir = temp.join("backups");
    let seed = json!({
        "mcpServers": {
            "baseline": { "command": "baseline-cmd" }
        }
    });
    fs::write(
        &config_path,
        serde_json::to_string_pretty(&seed).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    let mut steps = Vec::new();

    let t0 = Instant::now();
    let installed = install_client(InstallOptions {
        root: root.map(Path::to_path_buf),
        apply: true,
        profile: Some("desktop-auto".to_owned()),
        config_path: Some(config_path.clone()),
        entrypoint_path: None,
        backup_dir: Some(backup_dir.clone()),
    })?;
    let backup_path = installed
        .backup_path
        .clone()
        .ok_or_else(|| "install_client did not return backup_path".to_owned())?;
    steps.push(SmokeStep {
        name: "install-client".to_owned(),
        ok: installed.ok,
        duration_ms: t0.elapsed().as_millis(),
        detail: Some(json!({ "backupPath": backup_path })),
    });

    let t0 = Instant::now();
    let checked = check_client_config(ClientConfigOptions {
        root: root.map(Path::to_path_buf),
        client: "auto".to_owned(),
        config_path: Some(config_path.clone()),
        entrypoint_path: None,
        expected_profile: Some("desktop-auto".to_owned()),
        strict: true,
    });
    if !checked.ok {
        return Err(format!(
            "client-config-check failed after install: {:?}",
            checked.issues
        ));
    }
    steps.push(SmokeStep {
        name: "client-config-check".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: None,
    });

    let t0 = Instant::now();
    let removed = uninstall_client(UninstallOptions {
        root: root.map(Path::to_path_buf),
        apply: true,
        config_path: Some(config_path.clone()),
        backup_dir: Some(backup_dir),
    })?;
    if !removed.ok || !removed.changed {
        return Err("uninstall_client did not remove windows-control-mcp".to_owned());
    }
    steps.push(SmokeStep {
        name: "uninstall-client".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: None,
    });

    let t0 = Instant::now();
    let rolled_back = rollback_client(Path::new(&backup_path), &config_path)?;
    let restored_text = fs::read_to_string(&config_path).map_err(|e| e.to_string())?;
    if !restored_text.contains("baseline-cmd") || restored_text.contains("windows-control-mcp") {
        return Err("rollback did not restore original baseline config".to_owned());
    }
    steps.push(SmokeStep {
        name: "rollback-client".to_owned(),
        ok: rolled_back.ok,
        duration_ms: t0.elapsed().as_millis(),
        detail: None,
    });

    Ok(SmokeReport {
        ok: true,
        suite: "install-rollback".to_owned(),
        server: "local-devinstall".to_owned(),
        duration_ms: started.elapsed().as_millis(),
        step_count: steps.len(),
        steps,
    })
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn run_win32_fixture_smoke(options: CoreSmokeOptions) -> Result<SmokeReport, String> {
    let started = Instant::now();
    let mut client = McpStdioClient::spawn(
        options.root.as_deref(),
        options.server_bin.as_deref(),
        &[("WINDOWS_CONTROL_MCP_PROFILE", "desktop-auto")],
    )?;
    let server_desc = client.server_desc.clone();
    let initialized_at = Instant::now();
    let response = client.initialize()?;
    let server_info = initialized_server_info(&response)?;
    let mut steps = vec![SmokeStep {
        name: "initialize".to_string(),
        ok: true,
        duration_ms: initialized_at.elapsed().as_millis(),
        detail: Some(server_info),
    }];
    let exe = env::current_exe().map_err(|e| format!("resolve smoke exe: {e}"))?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let title = format!("WcmRustSmokeFixture-{}-{nanos}", std::process::id());

    let mut fixture = Command::new(&exe)
        .args(["fixture-window", "--title", &title])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("spawn fixture-window: {e}"))?;
    let fixture_stdout = fixture
        .stdout
        .take()
        .ok_or_else(|| "fixture-window stdout unavailable".to_owned())?;
    let _guard = ChildGuard(fixture);

    let mut reader = BufReader::new(fixture_stdout);
    let mut ready_line = String::new();
    reader
        .read_line(&mut ready_line)
        .map_err(|e| format!("read fixture-window READY: {e}"))?;
    if ready_line.trim() != "READY" {
        return Err(format!("fixture-window did not report READY, got: {ready_line:?}"));
    }
    thread::sleep(Duration::from_millis(120));

    // 1. Locate fixture window via window.list
    let t0 = Instant::now();
    let list_resp = client.tools_call(
        "window.list",
        json!({
            "limit": 200,
            "evidenceLevel": "standard"
        }),
    )?;
    let list_sc = structured_content(&list_resp, "window.list(fixture)")?;
    let handle_hash = list_sc
        .pointer("/data/windows")
        .and_then(Value::as_array)
        .and_then(|windows| {
            windows.iter().find_map(|w| {
                let w_title = w.get("title").and_then(Value::as_str)?;
                if w_title == title {
                    w.get("handleHash").and_then(Value::as_str)
                } else {
                    None
                }
            })
        })
        .ok_or_else(|| format!("fixture window not found in window.list: {list_sc}"))?
        .to_owned();
    steps.push(SmokeStep {
        name: "win32.window.list".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: Some(json!({ "handleHash": handle_hash })),
    });

    // 2. Capture screenshot of fixture window
    let t0 = Instant::now();
    let shot_resp = client.tools_call(
        "screenshot.capture",
        json!({
            "windowHandleHash": handle_hash,
            "evidenceLevel": "standard"
        }),
    )?;
    let shot_sc = structured_content(&shot_resp, "screenshot.capture(fixture)")?;
    if shot_sc.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(format!("screenshot.capture failed on fixture window: {shot_sc}"));
    }
    steps.push(SmokeStep {
        name: "win32.screenshot.capture".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: shot_sc.pointer("/data/captureMethod").cloned(),
    });

    // 3. Resolve child button via COM IUIAutomation
    let t0 = Instant::now();
    let resolve_resp = client.tools_call(
        "target.resolve",
        json!({
            "kind": "uia",
            "query": {
                "windowHandleHash": handle_hash,
                "name": "Smoke Invoke",
                "controlType": "Button"
            },
            "evidenceLevel": "standard"
        }),
    )?;
    let resolve_sc = structured_content(&resolve_resp, "target.resolve(uia)")?;
    let target_id = resolve_sc
        .pointer("/data/targetId")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("COM IUIAutomation failed to resolve Smoke Invoke button: {resolve_sc}"))?
        .to_owned();
    steps.push(SmokeStep {
        name: "uia.target.resolve".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: Some(json!({ "targetId": target_id })),
    });

    // 4. Invoke child button via COM InvokePattern
    let t0 = Instant::now();
    let click_resp = client.tools_call(
        "action.click",
        json!({
            "targetId": target_id,
            "evidenceLevel": "standard"
        }),
    )?;
    let click_sc = structured_content(&click_resp, "action.click(uia)")?;
    if click_sc.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(format!("COM IUIAutomation action.click failed: {click_sc}"));
    }
    steps.push(SmokeStep {
        name: "uia.action.click".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: None,
    });

    let t0 = Instant::now();
    let cleanup = client.finish()?;
    steps.push(SmokeStep {
        name: "mcp.shutdown".to_string(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: Some(cleanup),
    });

    Ok(SmokeReport {
        ok: true,
        suite: "win32-fixture".to_owned(),
        server: server_desc,
        duration_ms: started.elapsed().as_millis(),
        step_count: steps.len(),
        steps,
    })
}

pub fn run_agent_lifecycle_smoke(root: Option<&Path>) -> Result<SmokeReport, String> {
    let started = Instant::now();
    let agent_bin = resolve_agent_binary(root)?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp_runtime = env::temp_dir().join(format!(
        "wcm-smoke-agent-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&temp_runtime).map_err(|e| format!("create temp runtime dir: {e}"))?;

    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("pick ephemeral localhost port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("read ephemeral port: {e}"))?
        .port();
    drop(listener);

    let outcome = run_agent_lifecycle_inner(&agent_bin, &temp_runtime, port, started);
    if outcome.is_err() {
        let _ = Command::new(&agent_bin)
            .arg("stop")
            .env("WINDOWS_CONTROL_MCP_RUNTIME_DIR", &temp_runtime)
            .output();
    }
    let _ = fs::remove_dir_all(&temp_runtime);
    outcome
}

fn run_agent_lifecycle_inner(
    agent_bin: &Path,
    runtime_dir: &Path,
    port: u16,
    started: Instant,
) -> Result<SmokeReport, String> {
    let mut steps = Vec::new();
    let port_str = port.to_string();

    // 1. start
    let t0 = Instant::now();
    let start_out = run_agent_cli(agent_bin, runtime_dir, &["start", "--port", &port_str])?;
    let pid = start_out
        .pointer("/session/pid")
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("agent start missing session.pid: {start_out}"))?;
    let token = start_out
        .pointer("/session/token")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("agent start missing session.token: {start_out}"))?
        .to_owned();
    steps.push(SmokeStep {
        name: "agent.start".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: Some(json!({ "pid": pid, "port": port })),
    });

    // 2. status (running)
    let t0 = Instant::now();
    let status_out = run_agent_cli(agent_bin, runtime_dir, &["status"])?;
    if status_out.get("running").and_then(Value::as_bool) != Some(true) {
        return Err(format!("agent status expected running=true: {status_out}"));
    }
    steps.push(SmokeStep {
        name: "agent.status.running".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: None,
    });

    // 3. HTTP /health and authenticated /call
    let t0 = Instant::now();
    let health_resp = http_exchange(
        port,
        &format!("GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    )?;
    if !health_resp.starts_with("HTTP/1.1 200") || !health_resp.contains("\"ok\":true") {
        return Err(format!("agent /health failed: {health_resp}"));
    }
    let body = r#"{"name":"health","arguments":{}}"#;
    let call_req = format!(
        "POST /call HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let call_resp = http_exchange(port, &call_req)?;
    if !call_resp.starts_with("HTTP/1.1 200") || !call_resp.contains("\"ok\":true") {
        return Err(format!("agent /call failed: {call_resp}"));
    }
    steps.push(SmokeStep {
        name: "agent.http.health+call".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: None,
    });

    // 4. stop
    let t0 = Instant::now();
    let stop_out = run_agent_cli(agent_bin, runtime_dir, &["stop"])?;
    if stop_out.get("stopped").and_then(Value::as_bool) != Some(true) {
        return Err(format!("agent stop expected stopped=true: {stop_out}"));
    }
    steps.push(SmokeStep {
        name: "agent.stop".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: None,
    });

    // 5. status (stopped)
    let t0 = Instant::now();
    let final_status = run_agent_cli(agent_bin, runtime_dir, &["status"])?;
    if final_status.get("running").and_then(Value::as_bool) != Some(false) {
        return Err(format!("agent status expected running=false after stop: {final_status}"));
    }
    steps.push(SmokeStep {
        name: "agent.status.stopped".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: None,
    });

    Ok(SmokeReport {
        ok: true,
        suite: "agent-lifecycle".to_owned(),
        server: agent_bin.to_string_lossy().to_string(),
        duration_ms: started.elapsed().as_millis(),
        step_count: steps.len(),
        steps,
    })
}

fn resolve_agent_binary(root: Option<&Path>) -> Result<PathBuf, String> {
    let bin_name = if cfg!(windows) {
        "windows-control-agent.exe"
    } else {
        "windows-control-agent"
    };
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(bin_name);
        if sibling.is_file() {
            return Ok(sibling);
        }
    }
    let base_root = root
        .map(Path::to_path_buf)
        .unwrap_or_else(wcm_dev::client_entry::default_root);
    for profile in ["debug", "release"] {
        let candidate = base_root
            .join("native")
            .join("rust")
            .join("target")
            .join(profile)
            .join(bin_name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(format!("could not locate built {bin_name}; build workspace first"))
}

fn run_agent_cli(agent_bin: &Path, runtime_dir: &Path, args: &[&str]) -> Result<Value, String> {
    let stdout_path = runtime_dir.join("cli-stdout.json");
    let stderr_path = runtime_dir.join("cli-stderr.log");
    let stdout_file = fs::File::create(&stdout_path)
        .map_err(|e| format!("create agent stdout file: {e}"))?;
    let stderr_file = fs::File::create(&stderr_path)
        .map_err(|e| format!("create agent stderr file: {e}"))?;
    let mut child = Command::new(agent_bin)
        .args(args)
        .env("WINDOWS_CONTROL_MCP_RUNTIME_DIR", runtime_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .spawn()
        .map_err(|e| format!("spawn {} {:?}: {e}", agent_bin.display(), args))?;
    let status = child
        .wait()
        .map_err(|e| format!("wait {} {:?}: {e}", agent_bin.display(), args))?;
    let stdout = fs::read_to_string(&stdout_path).unwrap_or_default();
    let stderr = fs::read_to_string(&stderr_path).unwrap_or_default();
    let _ = fs::remove_file(&stdout_path);
    let _ = fs::remove_file(&stderr_path);
    if !status.success() {
        return Err(format!(
            "windows-control-agent {:?} exited with {:?}: {}",
            args,
            status.code(),
            stderr
        ));
    }
    serde_json::from_str(stdout.trim())
        .map_err(|e| format!("parse agent output {:?} ({stdout}): {e}", args))
}

fn http_exchange(port: u16, request: &str) -> Result<String, String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .map_err(|e| format!("connect 127.0.0.1:{port}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("write HTTP request: {e}"))?;
    let mut buf = String::new();
    stream
        .read_to_string(&mut buf)
        .map_err(|e| format!("read HTTP response: {e}"))?;
    Ok(buf)
}

fn initialized_server_info(response: &Value) -> Result<Value, String> {
    let name = response
        .pointer("/result/serverInfo/name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if name != "windows-control-mcp-native-rust" {
        return Err(format!("unexpected serverInfo.name: {name:?}"));
    }
    let version = response
        .pointer("/result/serverInfo/version")
        .and_then(Value::as_str)
        .ok_or_else(|| "initialize missing serverInfo.version string".to_string())?;
    Ok(json!({ "serverName": name, "serverVersion": version }))
}

fn structured_content<'a>(response: &'a Value, label: &str) -> Result<&'a Value, String> {
    if let Some(err) = response.get("error") {
        return Err(format!("{label} returned JSON-RPC error: {err}"));
    }
    response
        .pointer("/result/structuredContent")
        .ok_or_else(|| format!("{label} missing result.structuredContent: {response}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialization_records_the_server_version_without_substituting_the_client_version() {
        let response = json!({"result": {"serverInfo": {
            "name": "windows-control-mcp-native-rust", "version": "fixture-server-version",
        }}});
        let details = initialized_server_info(&response).unwrap();
        assert_eq!(details["serverVersion"], json!("fixture-server-version"));
        assert_eq!(
            details["serverName"],
            json!("windows-control-mcp-native-rust")
        );
    }

    #[test]
    fn initialization_rejects_wrong_identity_and_missing_or_non_string_versions() {
        for response in [
            json!({"result": {"serverInfo": {"name": "another-server", "version": "fixture"}}}),
            json!({"result": {"serverInfo": {"name": "windows-control-mcp-native-rust"}}}),
            json!({"result": {"serverInfo": {"name": "windows-control-mcp-native-rust", "version": 1}}}),
        ] {
            assert!(initialized_server_info(&response).is_err());
        }
    }
}
