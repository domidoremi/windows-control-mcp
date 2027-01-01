use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::Duration;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Value, json};
use wcm_dev::checks::{ClientConfigOptions, check_client_config};
use wcm_dev::install::{
    InstallOptions, UninstallOptions, install_client, rollback_client, uninstall_client,
};

use crate::fixture_pixels::{FixturePixels, decode_fixture_pixels};
use crate::fixture_process::{FixtureProcess, FixtureRuntime};
use crate::fixture_window::{INITIAL_BUTTON_NAME, INVOKED_BUTTON_NAME};
use crate::mcp_client::{McpStdioClient, cleanup_complete, shutdown_stdio_child, wait_for_exit};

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
    let outcome = run_core_checks(&mut client);
    let cleanup_started = Instant::now();
    let cleanup = client.finish_checked(outcome.is_err());
    let steps = match (outcome, cleanup) {
        (Ok(steps), Ok(cleanup)) => {
            let mut steps = steps;
            steps.push(SmokeStep {
                name: "mcp.shutdown".to_owned(),
                ok: true,
                duration_ms: cleanup_started.elapsed().as_millis(),
                detail: Some(cleanup),
            });
            steps
        }
        (Err(error), Ok(cleanup)) => return Err(format!("{error}; cleanup={cleanup}")),
        (Ok(_), Err(cleanup)) => return Err(cleanup),
        (Err(error), Err(cleanup)) => return Err(format!("{error}; {cleanup}")),
    };
    Ok(SmokeReport {
        ok: true,
        suite: "core".to_owned(),
        server: server_desc,
        duration_ms: started.elapsed().as_millis(),
        step_count: steps.len(),
        steps,
    })
}

fn run_core_checks(client: &mut McpStdioClient) -> Result<Vec<SmokeStep>, String> {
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
        return Err(
            "audit.query must not be exposed when WINDOWS_CONTROL_MCP_ENABLE_AUDIT=0".to_owned(),
        );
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
    let win_list_resp = client.tools_call(
        "window.list", json!({ "limit": 5.0, "evidenceLevel": "standard" }),
    )?;
    let win_list_sc = structured_content(&win_list_resp, "window.list")?;
    if win_list_sc.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(format!("window.list failed: {win_list_sc}"));
    }
    let list_data = &win_list_sc["data"];
    let list_evidence = &win_list_sc["evidence"];
    if list_data["limitedTo"] != json!(5) || list_evidence["limit"] != json!(5) {
        return Err("window.list did not retain the integral-float budget of 5".to_string());
    }
    for key in ["route", "truncated", "observationCompleted", "enumerationScope"] {
        if list_data.get(key).is_none() || list_data.get(key) != list_evidence.get(key) {
            return Err(format!("window.list lost or changed native {key} evidence"));
        }
    }
    let truncated = list_data["truncated"].as_bool()
        .ok_or_else(|| "window.list omitted its truncation observation".to_string())?;
    if list_data["observationCompleted"] != json!(!truncated)
        || list_evidence["windowEnumerationAttempted"] != json!(true)
        || list_evidence["dispatched"] != json!(false)
        || list_evidence["verified"] != json!(false)
        || list_evidence.get("visualChangeObserved") != Some(&Value::Null)
    {
        return Err("window.list changed its bounded observation or non-dispatch evidence".to_string());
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
        detail: Some(json!({
            "limitedTo": list_data["limitedTo"], "count": list_data["count"],
            "route": list_data["route"], "truncated": truncated,
            "observationCompleted": list_data["observationCompleted"],
            "enumerationScope": list_data["enumerationScope"],
            "windowEnumerationAttempted": list_evidence["windowEnumerationAttempted"],
            "dispatched": list_evidence["dispatched"], "verified": list_evidence["verified"],
            "visualChangeObserved": list_evidence["visualChangeObserved"],
        })),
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
    let invalid_resp = client.tools_call("window.list", json!({ "limit": "not-an-integer" }))?;
    let invalid_sc = structured_content(&invalid_resp, "window.list(invalid)")?;
    if invalid_sc.get("ok").and_then(Value::as_bool) != Some(false) {
        return Err(format!(
            "expected schema validation failure for invalid window.list args, got: {invalid_sc}"
        ));
    }
    for key in [
        "windowEnumerationAttempted", "captureAttempted", "captureProduced",
        "dispatched", "verified", "observationCompleted",
    ] {
        if invalid_sc["evidence"][key] != json!(false) {
            return Err(format!("invalid window.list omitted its before-enumeration {key} evidence"));
        }
    }
    if invalid_sc["evidence"]["inputPath"] != json!("$.limit")
        || invalid_sc["evidence"].get("visualChangeObserved") != Some(&Value::Null)
    {
        return Err("invalid window.list changed its input path or unknown visual observation".to_string());
    }
    steps.push(SmokeStep {
        name: "schema.validation.error".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: Some(invalid_sc["evidence"].clone()),
    });

    // Image-score schema rejection must precede native visual observation.
    let invalid_score_query = json!({
        "windowHandleHash": "not-a-window", "minimizedStrategy": "background_wake",
        "templateBase64": "!", "minScore": "0.9",
    });
    for (name, mut arguments, input_path) in [
        ("target.resolve", json!({"kind": "image", "query": invalid_score_query}), "$.query.minScore"),
        ("observe.waitFor", json!({"condition": "image_absent", "query": invalid_score_query}), "$.query.minScore"),
        ("automation.step", json!({"resolve": {"kind": "image", "query": invalid_score_query}}),
            "$.resolve.query.minScore"),
    ] {
        arguments["evidenceLevel"] = json!("debug");
        let t0 = Instant::now();
        let reply = client.tools_call(name, arguments)?;
        let rejected = structured_content(&reply, name)?;
        let evidence = &rejected["evidence"];
        if reply.pointer("/result/isError") != Some(&json!(true))
            || rejected["ok"] != json!(false)
            || rejected["error"]["code"] != json!("validation_failed")
            || evidence["inputPath"] != json!(input_path)
            || evidence["validationReason"] != json!("type")
            || evidence["route"] != json!("none")
            || evidence["captureRoute"] != json!("none")
            || evidence["observationStatus"] != json!("unavailable")
        {
            return Err(format!("{name} did not reject minScore at the MCP schema boundary: {rejected}"));
        }
        for key in [
            "templatePngReadAttempted", "templatePngDecodeAttempted", "templatePngValidationAttempted",
            "captureAttempted", "captureProduced", "captureReliable",
            "minimizedWakeAttempted", "minimizedWakeApplied", "dispatched",
            "observationCompleted", "intrusiveFallbackRequired", "verified",
        ] {
            if evidence[key] != json!(false) {
                return Err(format!("{name} omitted its pre-runtime {key} evidence: {rejected}"));
            }
        }
        if evidence.get("foregroundPreserved").is_some_and(|sample| !sample.is_null())
            || evidence.get("cursorPreserved").is_some_and(|sample| !sample.is_null())
            || (name == "observe.waitFor"
                && (evidence["matched"] != json!(false) || evidence["conditionVerified"] != json!(false)))
        {
            return Err(format!("{name} manufactured session or condition verification: {rejected}"));
        }
        steps.push(SmokeStep {
            name: format!("schema.image-min-score:{name}"),
            ok: true,
            duration_ms: t0.elapsed().as_millis(),
            detail: Some(rejected.clone()),
        });
    }

    if cfg!(windows) {
        let t0 = Instant::now();
        let early_reply = client.tools_call("observe.waitFor", json!({
            "condition": "frame_changed", "evidenceLevel": "debug",
        }))?;
        let early_rejection = structured_content(&early_reply, "observe.waitFor(frame_changed missing selector)")?;
        let early_evidence = &early_rejection["evidence"];
        if early_reply.pointer("/result/isError") != Some(&json!(true))
            || early_rejection["ok"] != json!(false)
            || early_rejection["error"]["code"] != json!("validation_failed")
            || early_evidence.get("visualChangeObserved") != Some(&Value::Null)
            || early_evidence.get("beforeCapture").is_some()
            || early_evidence.get("afterCapture").is_some()
            || early_evidence.get("lastObservation").is_some()
        {
            return Err(format!("early frame wait rejection fabricated capture evidence: {early_rejection}"));
        }
        for key in ["dispatched", "observationCompleted", "matched", "conditionVerified", "verified"] {
            if early_evidence[key] != json!(false) {
                return Err(format!("early frame wait rejection omitted false {key}: {early_rejection}"));
            }
        }
        let reply = client.tools_call("observe.waitFor", json!({
            "condition": "frame_changed", "windowHandleHash": "not-a-window",
            "timeoutMs": 50, "intervalMs": 50, "evidenceLevel": "debug",
        }))?;
        let rejected = structured_content(&reply, "observe.waitFor(frame_changed missing target)")?;
        let evidence = &rejected["evidence"];
        let after_capture = &evidence["afterCapture"];
        if reply.pointer("/result/isError") != Some(&json!(true))
            || rejected["ok"] != json!(false)
            || rejected["error"]["code"] != json!("target_not_found")
            || evidence["frameWaitObservationScope"] != json!("capture_samples")
            || after_capture["error"]["code"] != rejected["error"]["code"]
            || after_capture["error"]["message"] != rejected["error"]["message"]
            || after_capture["route"] != json!("none")
            || evidence.get("beforeCapture").is_some()
            || evidence.get("lastObservation").is_some()
        {
            return Err(format!("frame wait lost its raw failed capture or invented a baseline: {rejected}"));
        }
        for key in [
            "captureAttempted", "captureProduced", "captureOutputDelivered",
            "minimizedWakeAttempted", "minimizedWakeApplied",
        ] {
            if evidence[key] != json!(false) || after_capture[key] != json!(false) {
                return Err(format!("missing-target frame wait fabricated {key}: {rejected}"));
            }
        }
        for key in ["dispatched", "observationCompleted", "matched", "conditionVerified", "verified"] {
            if evidence[key] != json!(false) {
                return Err(format!("missing-target frame wait omitted false {key}: {rejected}"));
            }
        }
        if evidence.get("visualChangeObserved") != Some(&Value::Null)
            || evidence.get("windowStateChanged") != Some(&Value::Null)
            || evidence.get("windowStateChangeObserved") != Some(&Value::Null)
        {
            return Err(format!("missing-target frame wait fabricated a sampled change: {rejected}"));
        }
        steps.push(SmokeStep {
            name: "observe.waitFor.frame-failure-evidence".to_string(),
            ok: true,
            duration_ms: t0.elapsed().as_millis(),
            detail: Some(json!({
                "beforeCaptureRejection": early_rejection, "failedCapture": rejected,
            })),
        });

        let t0 = Instant::now();
        let mut visual_rejections = Vec::new();
        for (condition, expected_code) in [
            ("text_absent", "target_not_found"), ("image_absent", "validation_failed"),
        ] {
            let reply = client.tools_call("observe.waitFor", json!({
                "condition": condition, "timeoutMs": 50, "intervalMs": 50,
                "query": { "windowHandleHash": "not-a-window", "text": "expected", "templateBase64": "!" },
                "evidenceLevel": "debug",
            }))?;
            let rejected = structured_content(&reply, "observe.waitFor(visual provider failure)")?;
            let evidence = &rejected["evidence"];
            let raw = &evidence["latestVisualObservation"];
            if reply.pointer("/result/isError") != Some(&json!(true))
                || rejected["ok"] != json!(false)
                || rejected["error"]["code"] != json!(expected_code)
                || evidence["attempts"] != json!(1)
                || evidence["visualWaitObservationScope"] != json!("fixed_window_provider_samples")
                || evidence["firstVisualObservation"] != *raw
                || raw["error"]["code"] != rejected["error"]["code"]
                || raw["error"]["message"] != rejected["error"]["message"]
                || evidence.get("lastObservation").is_some()
                || evidence.get("frameWaitObservationScope").is_some()
            {
                return Err(format!("visual wait lost original provider failure evidence: {rejected}"));
            }
            for key in ["dispatched", "observationCompleted", "matched", "conditionVerified", "verified"] {
                if evidence[key] != json!(false) {
                    return Err(format!("visual provider failure omitted false {key}: {rejected}"));
                }
            }
            for key in ["captureAttempted", "captureProduced", "captureOutputDelivered"] {
                if evidence[key] != json!(false) || raw[key] != json!(false) {
                    return Err(format!("visual provider failure fabricated {key}: {rejected}"));
                }
            }
            if evidence.get("visualChangeObserved") != Some(&Value::Null)
                || evidence.get("windowStateChanged") != Some(&Value::Null)
            {
                return Err(format!("visual provider failure fabricated a sampled change: {rejected}"));
            }
            visual_rejections.push(rejected.clone());
        }
        steps.push(SmokeStep {
            name: "observe.waitFor.visual-failure-evidence".to_string(),
            ok: true,
            duration_ms: t0.elapsed().as_millis(),
            detail: Some(json!(visual_rejections)),
        });
    }

    Ok(steps)
}

pub fn run_install_rollback_smoke(root: Option<&Path>) -> Result<SmokeReport, String> {
    let started = Instant::now();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp =
        std::env::temp_dir().join(format!("wcm-smoke-install-{}-{nanos}", std::process::id()));
    with_install_temp(&temp, |dir| run_install_rollback_inner(root, dir, started))
}

fn with_install_temp<T>(
    dir: &Path,
    run: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<T, String> {
    fs::create_dir(dir)
        .map_err(|err| format!("create install temp dir {}: {err}", dir.display()))?;
    let outcome = run(dir);
    remove_smoke_dir(dir, "install temp dir", outcome)
}

fn remove_smoke_dir<T>(dir: &Path, label: &str, outcome: Result<T, String>) -> Result<T, String> {
    if let Err(err) = fs::remove_dir_all(dir) {
        let cleanup = format!("remove {label} {}: {err}", dir.display());
        return Err(match outcome {
            Ok(_) => cleanup,
            Err(error) => format!("{error}; {cleanup}"),
        });
    }
    outcome
}

fn verify_baseline(text: &str, seed: &Value, stage: &str) -> Result<(), String> {
    let actual: Value = serde_json::from_str(text)
        .map_err(|error| format!("invalid config after {stage}: {error}"))?;
    if &actual != seed {
        return Err(format!("config after {stage} differs from original baseline"));
    }
    Ok(())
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
        client: wcm_dev::checks::ConfigClient::Auto,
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
    let uninstalled = fs::read_to_string(&config_path).map_err(|e| e.to_string())?;
    verify_baseline(&uninstalled, &seed, "uninstall")?;
    steps.push(SmokeStep {
        name: "uninstall-client".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: None,
    });

    // Uninstall already restored the baseline. A no-op rollback must not pass.
    fs::write(&config_path, "{}").map_err(|e| format!("prepare rollback fixture: {e}"))?;
    let t0 = Instant::now();
    let rolled_back = rollback_client(Path::new(&backup_path), &config_path)?;
    let restored_text = fs::read_to_string(&config_path).map_err(|e| e.to_string())?;
    verify_baseline(&restored_text, &seed, "rollback")?;
    steps.push(SmokeStep {
        name: "rollback-client".to_owned(),
        ok: rolled_back.ok,
        duration_ms: t0.elapsed().as_millis(),
        detail: None,
    });

    Ok(SmokeReport {
        ok: steps.iter().all(|step| step.ok),
        suite: "install-rollback".to_owned(),
        server: "local-devinstall".to_owned(),
        duration_ms: started.elapsed().as_millis(),
        step_count: steps.len(),
        steps,
    })
}

pub fn run_win32_fixture_smoke(options: CoreSmokeOptions) -> Result<SmokeReport, String> {
    run_win32_fixture_with_budget(options, 50)
}

pub fn run_win32_fixture_with_budget(options: CoreSmokeOptions, budget_ms: u64) -> Result<SmokeReport, String> {
    if !(50..=5000).contains(&budget_ms) {
        return Err("--uia-search-ms requires an integer from 50 to 5000".into());
    }
    let started = Instant::now();
    let mut runtime = FixtureRuntime::planned()?;
    let runtime_dir = runtime.path().to_string_lossy().into_owned();
    let mut client = McpStdioClient::spawn(
        options.root.as_deref(),
        options.server_bin.as_deref(),
        &[
            ("WINDOWS_CONTROL_MCP_PROFILE", "desktop-auto"),
            ("WINDOWS_CONTROL_MCP_ENABLE_AUDIT", "0"),
            ("WINDOWS_CONTROL_MCP_RUNTIME_DIR", &runtime_dir),
        ],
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
    let mut fixture = None;
    let mut stage = "fixture.ready";
    let mut click_requested = false;
    let mut visual_change = None;
    let outcome = (|| -> Result<(), String> {
        runtime.prepare()?;
        let exe = env::current_exe().map_err(|error| format!("resolve smoke exe: {error}"))?;
        let title = format!(
            "WcmRustSmokeFixture-{}-{}",
            std::process::id(),
            runtime.path().display()
        );
        let process = fixture.insert(FixtureProcess::spawn(&exe, &title)?);
        // Keep the child available for shutdown even if its stdout reader fails to start.
        process.start_reader()?;
        let t0 = Instant::now();
        let ready = process.receive(Duration::from_secs(5))?;
        if ready.trim() != "READY" {
            return Err(format!("fixture did not report READY: {ready}"));
        }
        let receipt = process.receive(Duration::from_secs(5))?;
        let occlusion: Value = serde_json::from_str(
            receipt
                .trim()
                .strip_prefix("OCCLUSION ")
                .ok_or_else(|| format!("fixture did not report occlusion metadata: {receipt}"))?,
        )
        .map_err(|error| format!("parse fixture occlusion metadata: {error}"))?;
        for key in [
            "targetVisible",
            "occluderVisible",
            "targetContainedByOccluder",
            "occluderImmediatelyAboveTarget",
            "occluderOwnedByTarget",
        ] {
            if occlusion.get(key).and_then(Value::as_bool) != Some(true) {
                return Err(format!(
                    "fixture occlusion is not verified ({key}); {occlusion}"
                ));
            }
        }
        steps.push(SmokeStep {
            name: stage.to_string(),
            ok: true,
            duration_ms: t0.elapsed().as_millis(),
            detail: Some(occlusion.clone()),
        });

        let t0 = Instant::now();
        stage = "win32.window.list";
        let list = client.tools_call(
            "window.list",
            json!({"limit":200,"evidenceLevel":"standard"}),
        )?;
        let list = structured_content(&list, "window.list(fixture)")?;
        let target = list
            .pointer("/data/windows")
            .and_then(Value::as_array)
            .and_then(|windows| {
                windows
                    .iter()
                    .find(|window| window["title"].as_str() == Some(&title))
            })
            .ok_or_else(|| "owned fixture was not found in window.list".to_string())?;
        let hash = target["handleHash"]
            .as_str()
            .ok_or_else(|| "owned fixture window has no handle hash".to_string())?;
        if target["processId"].as_u64() != Some(u64::from(process.process_id()))
            || occlusion["targetHash"].as_str() != Some(hash)
        {
            return Err(format!(
                "fixture window identity differs from owned process/receipt; target={target}; receipt={occlusion}"
            ));
        }
        let hash = hash.to_string();
        steps.push(SmokeStep {
            name: stage.to_string(),
            ok: true,
            duration_ms: t0.elapsed().as_millis(),
            detail: Some(json!({"handleHash":hash,"processId":process.process_id()})),
        });

        let t0 = Instant::now();
        stage = "win32.screenshot.before";
        let (before, before_capture) = capture_fixture(&mut client, &hash, stage, t0, &mut steps)?;
        let captured_at = Instant::now();
        steps.push(SmokeStep {
            name: stage.to_string(), ok: before.initial_marker_observed(),
            duration_ms: t0.elapsed().as_millis(),
            detail: Some(json!({"capture":before_capture,"pixels":before,"targetPixelsVerified":before.initial_marker_observed()})),
        });
        let baseline_session = fixture_session_step(stage, &before_capture);
        let baseline_safe = baseline_session.ok;
        steps.push(baseline_session);
        if !before.initial_marker_observed() {
            return Err("initial captured image does not contain the target marker".to_string());
        }
        if !baseline_safe {
            return Err("Session preservation was not confirmed after the initial capture. Skipped the click.".to_string());
        }

        stage = "uia.target.resolve";
        let (target_id, resolve_safe) = resolve_fixture_button(
            &mut client, &hash, INITIAL_BUTTON_NAME, stage, budget_ms, &mut steps,
        )?;
        if !resolve_safe {
            return Err("Session preservation was not confirmed before Invoke. Skipped the click.".to_string());
        }
        let t0 = Instant::now();
        stage = "uia.action.click";
        click_requested = true;
        let click = client.tools_call(
            "action.click",
            json!({"targetId":target_id,"evidenceLevel":"standard"}),
        )?;
        let click = structured_content(&click, "action.click(fixture)")?;
        let detail = retained_desktop_content(click);
        let acknowledged = fixture_invoke_acknowledged(click, &hash, &target_id);
        steps.push(SmokeStep {
            name: stage.to_string(),
            ok: acknowledged,
            duration_ms: t0.elapsed().as_millis(),
            detail: Some(detail.clone()),
        });
        steps.push(fixture_session_step(stage, &detail));
        if !acknowledged {
            return Err(format!(
                "expected one acknowledged UIA Invoke on {target_id} in {hash}; {detail}"
            ));
        }

        let t0 = Instant::now();
        stage = "fixture.button.clicked";
        let receipt = process.receive(Duration::from_secs(5))?;
        if receipt.trim() != "BUTTON_CLICKED" {
            return Err(format!(
                "fixture did not acknowledge its button handler: {receipt}"
            ));
        }
        steps.push(SmokeStep {
            name: stage.to_string(),
            ok: true,
            duration_ms: t0.elapsed().as_millis(),
            detail: Some(json!({"handlerReceiptObserved":true,"expectedResultVerified":false})),
        });
        stage = "uia.expected-state";
        resolve_fixture_button(&mut client, &hash, INVOKED_BUTTON_NAME, stage, budget_ms, &mut steps)?;
        // Runtime throttles from the completed capture, not the request start.
        thread::sleep(Duration::from_secs(1).saturating_sub(captured_at.elapsed()));
        let t0 = Instant::now();
        stage = "win32.screenshot.after";
        let (after, capture) = capture_fixture(&mut client, &hash, stage, t0, &mut steps)?;
        let before_route = before_capture["data"]["captureRoute"].as_str().ok_or("missing baseline capture route")?;
        let after_route = capture["data"]["captureRoute"].as_str().ok_or("missing follow-up capture route")?;
        let (changed, verified, skipped) = before.compare(&after, before_route, after_route);
        visual_change = changed;
        steps.push(SmokeStep {
            name: stage.to_string(),
            ok: verified,
            duration_ms: t0.elapsed().as_millis(),
            detail: Some(json!({"capture":capture,"pixels":after,"visualChangeObserved":changed,
                "markerTransitionVerified":verified, "comparisonSkippedReason":skipped,
                "previousCaptureRoute":before_route, "captureRoute":after_route})),
        });
        steps.push(fixture_session_step(stage, &capture));
        if let Some(reason) = skipped {
            return Err(format!("fixture marker comparison skipped: {reason}"));
        }
        if !verified {
            return Err(
                "captured target marker did not make the expected color transition".to_string(),
            );
        }
        steps.push(SmokeStep {
            name: "win32.expected-result".to_string(), ok: true, duration_ms: 0,
            detail: Some(json!({"dispatched":true,"visualChangeObserved":changed,
                "expectedResultVerified":true,"expectedButtonName":INVOKED_BUTTON_NAME,
                "verificationScope":"synthetic-win32-button-name-and-marker",
                "realApplicationAcceptancePerformed":false,"strictSessionAcceptancePerformed":false})),
        });
        Ok(())
    })();
    if let Err(error) = outcome {
        append_fixture_failure(&mut steps, stage, error, click_requested, visual_change);
    }
    // Stop the consumer before destroying the target it may still reference.
    let t0 = Instant::now();
    let shutdown = client.finish_report();
    let mut mcp_closed = cleanup_complete(&shutdown);
    steps.push(SmokeStep {
        name: "mcp.shutdown".to_string(),
        ok: mcp_closed,
        duration_ms: t0.elapsed().as_millis(),
        detail: Some(shutdown),
    });
    let t0 = Instant::now();
    let mut fixture_closed = append_cleanup(
        &mut steps,
        "fixture.shutdown",
        t0,
        match &mut fixture {
            Some(fixture) => fixture.finish(),
            None => Ok(json!({"fixtureSpawned":false})),
        },
    );
    if !mcp_closed {
        mcp_closed = append_shutdown_recheck(&mut steps, "mcp.shutdown.recheck", || {
            client.recheck_shutdown()
        });
    }
    if !fixture_closed && let Some(process) = &mut fixture {
        fixture_closed = append_shutdown_recheck(&mut steps, "fixture.shutdown.recheck", || {
            process.recheck_shutdown()
        });
    }
    let t0 = Instant::now();
    let cleanup = runtime.finish(fixture_closed && mcp_closed);
    append_cleanup(&mut steps, "runtime.cleanup", t0, cleanup);
    Ok(SmokeReport {
        ok: steps.iter().all(|step| step.ok),
        suite: "win32-fixture".to_owned(),
        server: server_desc,
        duration_ms: started.elapsed().as_millis(),
        step_count: steps.len(),
        steps,
    })
}

fn append_shutdown_recheck(
    steps: &mut Vec<SmokeStep>,
    name: &str,
    observe: impl FnOnce() -> Option<Value>,
) -> bool {
    let started = Instant::now();
    let Some(report) = observe() else {
        return false;
    };
    let ok = cleanup_complete(&report);
    steps.push(SmokeStep {
        name: name.to_string(),
        ok,
        duration_ms: started.elapsed().as_millis(),
        detail: Some(report),
    });
    ok
}

fn append_cleanup(
    steps: &mut Vec<SmokeStep>,
    name: &str,
    started: Instant,
    result: Result<Value, String>,
) -> bool {
    let ok = result.is_ok();
    steps.push(SmokeStep {
        name: name.to_string(),
        ok,
        duration_ms: started.elapsed().as_millis(),
        detail: Some(match result {
            Ok(data) => data,
            Err(error) => json!({"error":error,"cleanupCompleted":false}),
        }),
    });
    ok
}

fn retained_desktop_content(content: &Value) -> Value {
    let fields = [
        "route",
        "captureRoute",
        "captureMethod",
        "allBlackFrame",
        "captureReliable",
        "backgroundSafe",
        "degradedReason",
        "intrusiveFallbackRequired",
        "foregroundPreserved",
        "cursorPreserved",
        "sessionObservationReason",
        "windowMinimizedBefore",
        "windowMinimizedAfter",
        "windowStateChanged",
        "wokeFromMinimized",
        "minimizedStrategy",
        "minimizedWakeAttempted",
        "minimizedWakeApplied",
        "wakeForegroundPreserved",
        "wakeCursorPreserved",
        "wakeError",
        "captureCursorRequested",
        "wgcCursorSettingAcknowledged",
        "wgcFrameTiming",
        "wgcCursorSettingError",
        "wgcError",
        "wgcRuntimeLifetime",
        "wgcCleanup",
        "wgcCleanupFailed",
        "captureAttempted",
        "captureProduced",
        "captureFrameDimensions",
        "captureFrameByteCount",
        "captureFrameByteBudget",
        "overBudgetFrameAllocationAttempted",
        "captureFrameReadbackCompleted",
        "captureOutputDelivered",
        "printWindowFallbackAttempted",
        "captureStage",
        "captureOutputCompleted",
        "pngReadAttempted",
        "pngReadCompleted",
        "pngReadError",
        "pngReadFailureReason",
        "pngInlinePrepared",
        "pngPlaceholder",
        "pngPlaceholderReason",
        "pngDimensions",
        "pngBytesRead",
        "pngByteBudget",
        "width",
        "height",
        "left",
        "top",
        "dpi",
        "dpiScale",
        "windowHandleHash",
        "path",
        "bytes",
        "dispatched",
        "dispatchStage",
        "dispatchPrimitiveAttempts",
        "dispatchPrimitiveAcknowledgements",
        "lastDispatchPrimitive",
        "partialDispatchPossible",
        "fallbackAttempted",
        "verified",
        "verificationMethod",
        "visualChangeObserved",
        "foregroundChanged",
        "pointerMoved",
        "providerObservation",
        "pattern",
        "targetId",
        "inputPath",
        "timeoutMs",
        "timeoutScope",
        "uiaSearchTiming",
        "uiaFailureStage",
        "truncationReason",
        "resolverAttempted",
        "targetStored",
        "requestedIndex",
        "requestedIndexType",
        "requestedIndexCount",
        "uiaInitializationAttempted",
        "uiaSearchAttempted",
        "targetResolved",
        "visitedNodes",
        "observationCompleted",
        "observationStatus",
        "templatePngReadAttempted",
        "templatePngDecodeAttempted",
        "templatePngValidationAttempted",
        "searchComplete",
        "truncated",
        "providerReadError",
    ];
    let mut retained = json!({"ok":content.get("ok"),"provider":content.get("provider"),"error":content.get("error")});
    for section in ["data", "evidence"] {
        if content.get(section).is_none() {
            continue;
        }
        let mut selected = serde_json::Map::new();
        if let Some(source) = content.get(section).and_then(Value::as_object) {
            for field in fields {
                if let Some(value) = source.get(field) {
                    selected.insert(field.to_string(), value.clone());
                }
            }
            if let Some(target) = source.get("target").and_then(Value::as_object) {
                let mut selected_target = serde_json::Map::new();
                for field in [
                    "targetId",
                    "name",
                    "windowHandleHash",
                    "controlType",
                    "supportedPatterns",
                    "isEnabled",
                    "isOffscreen",
                ] {
                    if let Some(value) = target.get(field) {
                        selected_target.insert(field.to_string(), value.clone());
                    }
                }
                selected.insert("target".to_string(), Value::Object(selected_target));
            }
        }
        retained[section] = Value::Object(selected);
    }
    retained
}

fn append_fixture_failure(
    steps: &mut Vec<SmokeStep>,
    stage: &str,
    error: String,
    click_requested: bool,
    visual_change: Option<bool>,
) {
    let click = steps.iter().find(|step| step.name == "uia.action.click")
        .and_then(|step| step.detail.as_ref());
    let dispatched = fixture_dispatch_status(click_requested, click);
    steps.push(SmokeStep {
        name: "win32.failure".to_string(),
        ok: false,
        duration_ms: 0,
        detail: Some(json!({
            "error": error, "failureStage": stage, "clickRequestAttempted": click_requested,
            "dispatched": dispatched, "visualChangeObserved": visual_change,
            "expectedResultVerified": false,
        })),
    });
}

fn fixture_dispatch_status(requested: bool, click: Option<&Value>) -> Option<bool> {
    if !requested {
        return Some(false);
    }
    let receipt = click?;
    // Provider failures have evidence but no data. This is a dispatch observation,
    // never an acknowledgement, session acceptance or verification of the action.
    if receipt["ok"] == false && receipt.get("data").is_none() {
        return receipt["evidence"]["dispatched"].as_bool();
    }
    let dispatched = receipt["data"]["dispatched"].as_bool()?;
    (receipt["evidence"]["dispatched"] == dispatched).then_some(dispatched)
}

pub(crate) fn fixture_session_step(operation: &str, content: &Value) -> SmokeStep {
    let mut missing = Vec::new();
    let mut unconfirmed = Vec::new();
    let mut check = |path: &str, receipt: &Value| {
        for field in ["foregroundPreserved", "cursorPreserved", "backgroundSafe"] {
            match receipt.get(field) {
                Some(Value::Bool(true)) => {}
                Some(_) => unconfirmed.push(format!("{path}.{field}")),
                None => missing.push(format!("{path}.{field}")),
            }
        }
    };
    for section in ["data", "evidence"] {
        let receipt = &content[section];
        check(section, receipt);
        if let Some(provider) = receipt.get("providerObservation") {
            check(&format!("{section}.providerObservation"), provider);
        }
    }
    let ok = missing.is_empty() && unconfirmed.is_empty();
    SmokeStep {
        name: format!("{operation}.session"),
        ok,
        duration_ms: 0,
        detail: Some(json!({
            "endpointChecksPassed": ok,
            "missingEndpointFields": missing,
            "unconfirmedEndpointFields": unconfirmed,
            "strictSessionAcceptancePerformed": false,
        })),
    }
}

fn fixture_invoke_acknowledged(click: &Value, hash: &str, target_id: &str) -> bool {
    let target = &click["data"]["target"];
    click["ok"] == true
        && target["windowHandleHash"] == hash
        && target["targetId"] == target_id
        && target["controlType"] == "Button"
        && ["data", "evidence"].iter().all(|&section| {
            let receipt = &click[section];
            receipt["route"] == "uia-semantic"
                && receipt["dispatched"] == true
                && receipt["dispatchStage"] == "acknowledged"
                && receipt["dispatchPrimitiveAttempts"] == 1
                && receipt["dispatchPrimitiveAcknowledgements"] == 1
                && receipt["lastDispatchPrimitive"] == "InvokePattern.Invoke"
                && receipt["partialDispatchPossible"] == false
                && receipt["fallbackAttempted"] == false
                && receipt["verified"] == false
        })
}

fn capture_fixture(
    client: &mut McpStdioClient,
    hash: &str,
    stage: &str,
    started: Instant,
    steps: &mut Vec<SmokeStep>,
) -> Result<(FixturePixels, Value), String> {
    let response = client.tools_call(
        "screenshot.capture",
        json!({
            "windowHandleHash":hash, "includePixels":true, "captureCursor":false,
            "minimizedStrategy":"report_only", "evidenceLevel":"standard",
        }),
    )?;
    let content = structured_content(&response, "screenshot.capture(fixture)")?;
    record_fixture_capture(content, hash, stage, started, steps)
}

fn record_fixture_capture(
    content: &Value,
    hash: &str,
    stage: &str,
    started: Instant,
    steps: &mut Vec<SmokeStep>,
) -> Result<(FixturePixels, Value), String> {
    let metadata = retained_desktop_content(content);
    let pixels = validate_fixture_capture(content, hash).inspect_err(|error| {
        steps.push(SmokeStep {
            name: stage.to_string(),
            ok: false,
            duration_ms: started.elapsed().as_millis(),
            detail: Some(json!({"capture":metadata,"validationError":error})),
        });
        steps.push(fixture_session_step(stage, &metadata));
    })?;
    Ok((pixels, metadata))
}

fn validate_fixture_capture(content: &Value, hash: &str) -> Result<FixturePixels, String> {
    let data = &content["data"];
    if content["ok"].as_bool() != Some(true)
        || data["captureReliable"].as_bool() != Some(true)
        || data["windowHandleHash"].as_str() != Some(hash)
        || !matches!(data["route"].as_str(), Some("wgc-d3d11" | "print-window"))
    {
        return Err("fixture capture metadata is not reliable/target-scoped".to_string());
    }
    let encoded = data["pngBase64"]
        .as_str()
        .ok_or_else(|| "fixture capture has no delivered inline PNG".to_string())?;
    let pixels = decode_fixture_pixels(encoded)?;
    if data["width"].as_u64() != Some(u64::from(pixels.width))
        || data["height"].as_u64() != Some(u64::from(pixels.height))
    {
        return Err(format!(
            "fixture PNG dimensions differ from capture metadata; pixels={}", json!(pixels)
        ));
    }
    for field in [
        "captureAttempted", "captureProduced", "captureFrameReadbackCompleted", "captureOutputDelivered",
    ] {
        if data[field].as_bool() != Some(true) {
            return Err(format!("fixture capture did not complete native stage {field}"));
        }
    }
    if data["captureRoute"] != data["route"]
        || data["printWindowFallbackAttempted"].as_bool() != Some(data["route"] == json!("print-window"))
        || data["captureFrameDimensions"]["width"].as_u64() != Some(u64::from(pixels.width))
        || data["captureFrameDimensions"]["height"].as_u64() != Some(u64::from(pixels.height))
        || data["captureFrameByteCount"].as_u64() != Some(u64::from(pixels.width) * u64::from(pixels.height) * 4)
        || data["captureFrameByteBudget"].as_u64() != Some(64 * 1024 * 1024)
    {
        return Err(format!(
            "fixture native-frame metadata differs from the delivered PNG/route; pixels={}", json!(pixels)
        ));
    }
    Ok(pixels)
}

fn resolve_fixture_button(
    client: &mut McpStdioClient,
    hash: &str,
    name: &str,
    stage: &str,
    budget_ms: u64,
    steps: &mut Vec<SmokeStep>,
) -> Result<(String, bool), String> {
    let started = Instant::now();
    let response = client.tools_call(
        "target.resolve",
        json!({"kind":"uia","query":{
        "windowHandleHash":hash,"name":name,"controlType":"Button"
    },"timeoutMs":budget_ms,"evidenceLevel":"standard"}),
    )?;
    let content = structured_content(&response, "target.resolve(fixture)")?;
    record_fixture_button(content, hash, name, stage, budget_ms, started, steps)
}

fn record_fixture_button(
    content: &Value,
    hash: &str,
    name: &str,
    stage: &str,
    budget_ms: u64,
    started: Instant,
    steps: &mut Vec<SmokeStep>,
) -> Result<(String, bool), String> {
    let metadata = retained_desktop_content(content);
    let session = fixture_session_step(stage, &metadata);
    let session_ok = session.ok;
    let name_observed = content.pointer("/data/target/name").and_then(Value::as_str)
        .map(|observed| observed == name);
    let result = if content["ok"].as_bool() != Some(true)
        || name_observed != Some(true)
        || content.pointer("/data/requestedIndex").and_then(Value::as_u64) != Some(0)
        || content.pointer("/evidence/requestedIndex").and_then(Value::as_u64) != Some(0)
        || content.pointer("/data/timeoutMs").and_then(Value::as_u64) != Some(budget_ms)
        || content.pointer("/evidence/timeoutMs").and_then(Value::as_u64) != Some(budget_ms)
        || content.pointer("/data/timeoutScope").and_then(Value::as_str) != Some("uia_search")
        || content.pointer("/evidence/timeoutScope").and_then(Value::as_str) != Some("uia_search")
        || content
            .pointer("/data/target/windowHandleHash")
            .and_then(Value::as_str)
            != Some(hash)
    {
        Err(format!("expected fixture button state was not independently read; expectedName={name}"))
    } else {
        content.pointer("/data/targetId").and_then(Value::as_str)
            .ok_or_else(|| "fixture UIA result has no target id".to_string())
    };
    // A rejected result can still carry usable search timing and session samples.
    let detail = if stage == "uia.expected-state" {
        json!({"observation":metadata, "expectedNameObserved":name_observed, "conditionVerified":result.is_ok()})
    } else {
        metadata
    };
    steps.push(SmokeStep {
        name: stage.to_string(),
        ok: result.is_ok(),
        duration_ms: started.elapsed().as_millis(),
        detail: Some(detail),
    });
    steps.push(session);
    result.map(|id| (id.to_string(), session_ok))
}

const AGENT_CLI_TIMEOUT: Duration = Duration::from_secs(10);

pub fn run_agent_lifecycle_smoke(root: Option<&Path>) -> Result<SmokeReport, String> {
    let started = Instant::now();
    let agent_bin = resolve_agent_binary(root)?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp_runtime =
        env::temp_dir().join(format!("wcm-smoke-agent-{}-{nanos}", std::process::id()));
    fs::create_dir(&temp_runtime).map_err(|e| format!("create temp runtime dir: {e}"))?;
    let outcome = run_agent_through_stop(&agent_bin, &temp_runtime);
    let steps = finish_agent_smoke(
        &temp_runtime,
        outcome,
        || run_agent_cli(&agent_bin, &temp_runtime, &["status"]),
        || stop_agent(&agent_bin, &temp_runtime),
    )?;
    Ok(SmokeReport {
        ok: true,
        suite: "agent-lifecycle".to_owned(),
        server: agent_bin.to_string_lossy().to_string(),
        duration_ms: started.elapsed().as_millis(),
        step_count: steps.len(),
        steps,
    })
}

fn finish_agent_smoke(
    runtime_dir: &Path,
    through_stop: Result<Vec<SmokeStep>, String>,
    status: impl FnOnce() -> Result<Value, String>,
    stop: impl FnOnce() -> Result<(), String>,
) -> Result<Vec<SmokeStep>, String> {
    // A successful stop removes the session. A failed final status read must
    // not trigger a second stop, which would report a missing session.
    let mut needs_stop = through_stop.is_err();
    let outcome = through_stop.and_then(|mut steps| {
        let t0 = Instant::now();
        let final_status = status()?;
        needs_stop = final_status["running"] == true;
        if final_status["ok"] != true || final_status["running"] != false {
            return Err("agent status after stop expected running=false and ok=true".to_owned());
        }
        steps.push(SmokeStep {
            name: "agent.status.stopped".to_owned(),
            ok: true,
            duration_ms: t0.elapsed().as_millis(),
            detail: None,
        });
        Ok(steps)
    });
    if let Err(error) = &outcome
        && needs_stop
        && let Err(cleanup) = stop()
    {
        return Err(format!(
            "{error}; cleanup stop failed: {cleanup}; runtime retained at {}",
            runtime_dir.display()
        ));
    }
    remove_smoke_dir(runtime_dir, "agent runtime", outcome)
}

fn stop_agent(agent_bin: &Path, runtime_dir: &Path) -> Result<(), String> {
    let result = run_agent_cli(agent_bin, runtime_dir, &["stop"])?;
    if result["ok"] != true || result["stopped"] != true {
        return Err("agent stop expected stopped=true and ok=true".to_owned());
    }
    Ok(())
}

fn agent_endpoint(start: &Value) -> Result<(u32, u16, &str), String> {
    let session = &start["session"];
    if start["ok"] != true || session["host"] != "127.0.0.1" {
        return Err("agent start expected a successful loopback session".into());
    }
    let pid = session["pid"].as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| v != 0)
        .ok_or_else(|| "agent start invalid session.pid".to_owned())?;
    let port = session["port"].as_u64()
        .and_then(|v| u16::try_from(v).ok())
        .filter(|&v| v != 0)
        .ok_or_else(|| "agent start invalid session.port".to_owned())?;
    let token = session["token"].as_str()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| "agent start missing session.token".to_owned())?;
    Ok((pid, port, token))
}

fn verify_running_session(start: &Value, status: &Value) -> Result<(), String> {
    if status["ok"] != true || status["running"] != true || status["session"] != start["session"] {
        return Err("agent status expected the running session returned by start".into());
    }
    Ok(())
}

fn run_agent_through_stop(agent_bin: &Path, runtime_dir: &Path) -> Result<Vec<SmokeStep>, String> {
    let mut steps = Vec::new();

    // 1. Let the agent acquire the port without a bind/drop/rebind race.
    let t0 = Instant::now();
    let start_out = run_agent_cli(agent_bin, runtime_dir, &["start", "--port", "0"])?;
    let (pid, port, token) = agent_endpoint(&start_out)?;
    steps.push(SmokeStep {
        name: "agent.start".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: Some(json!({ "pid": pid, "port": port })),
    });

    // 2. status (running)
    let t0 = Instant::now();
    let status_out = run_agent_cli(agent_bin, runtime_dir, &["status"])?;
    verify_running_session(&start_out, &status_out)?;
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
    verify_agent_health(&health_resp, pid, "/health")?;
    let body = r#"{"name":"health","arguments":{"evidenceLevel":"standard"}}"#;
    let call_req = format!(
        "POST /call HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let call_resp = http_exchange(port, &call_req)?;
    verify_agent_health(&call_resp, pid, "/call")?;
    steps.push(SmokeStep {
        name: "agent.http.health+call".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: None,
    });

    // 4. stop
    let t0 = Instant::now();
    stop_agent(agent_bin, runtime_dir)?;
    steps.push(SmokeStep {
        name: "agent.stop".to_owned(),
        ok: true,
        duration_ms: t0.elapsed().as_millis(),
        detail: None,
    });

    Ok(steps)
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
    Err(format!(
        "could not locate built {bin_name}; build workspace first"
    ))
}

fn wait_agent_cli(child: &mut Child, timeout: Duration) -> Result<ExitStatus, String> {
    let mut failure = None;
    if let Some(status) = wait_for_exit(child, Instant::now() + timeout, &mut failure) {
        return Ok(status);
    }
    let reason = failure.unwrap_or_else(|| format!("timed out after {} ms", timeout.as_millis()));
    // Use a fresh cleanup deadline and the retained handle, never a PID from CLI output.
    let cleanup = shutdown_stdio_child(child, &mut None, Duration::ZERO);
    if cleanup_complete(&cleanup) {
        Err(format!("{reason}; CLI exit confirmed"))
    } else {
        Err(format!("{reason}; CLI cleanup incomplete: {cleanup}"))
    }
}

fn run_agent_cli(agent_bin: &Path, runtime_dir: &Path, args: &[&str]) -> Result<Value, String> {
    let stdout_path = runtime_dir.join("cli-stdout.json");
    let stderr_path = runtime_dir.join("cli-stderr.log");
    let stdout_file =
        fs::File::create(&stdout_path).map_err(|e| format!("create agent stdout file: {e}"))?;
    let stderr_file =
        fs::File::create(&stderr_path).map_err(|e| format!("create agent stderr file: {e}"))?;
    let mut child = Command::new(agent_bin)
        .args(args)
        .env("WINDOWS_CONTROL_MCP_RUNTIME_DIR", runtime_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .spawn()
        .map_err(|e| format!("spawn {} {:?}: {e}", agent_bin.display(), args))?;
    let status = wait_agent_cli(&mut child, AGENT_CLI_TIMEOUT)
        .map_err(|e| format!("wait {} {:?}: {e}", agent_bin.display(), args));
    let stdout = fs::read_to_string(&stdout_path);
    let stderr = fs::read_to_string(&stderr_path).unwrap_or_default();
    let _ = fs::remove_file(&stdout_path);
    let _ = fs::remove_file(&stderr_path);
    let status = status?;
    if !status.success() {
        return Err(format!(
            "windows-control-agent {:?} exited with {:?}: {}",
            args,
            status.code(),
            stderr
        ));
    }
    let stdout = stdout.map_err(|e| format!("read agent output {args:?}: {e}"))?;
    serde_json::from_str(stdout.trim()).map_err(|e| format!("parse agent output {args:?}: {e}"))
}

fn verify_agent_health(response: &str, pid: u32, endpoint: &str) -> Result<(), String> {
    let (headers, body) = response.split_once("\r\n\r\n")
        .ok_or_else(|| format!("agent {endpoint} missing HTTP body"))?;
    let status = headers.lines().next().unwrap_or_default();
    if !status.split_ascii_whitespace().take(2).eq(["HTTP/1.1", "200"]) {
        return Err(format!("agent {endpoint} expected HTTP 200"));
    }
    let result: Value = serde_json::from_str(body)
        .map_err(|_| format!("agent {endpoint} returned invalid JSON"))?;
    let data = match endpoint {
        "/health" if result["service"] == "windows-control-agent" => &result,
        "/call" if result["data"]["name"] == "windows-control-mcp" => &result["data"],
        _ => return Err(format!("agent {endpoint} returned unexpected service")),
    };
    if result["ok"] != true || data["nativeRuntime"] != "rust" || data["pid"] != pid {
        return Err(format!("agent {endpoint} expected successful health for PID {pid}"));
    }
    Ok(())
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

pub(crate) fn initialized_server_info(response: &Value) -> Result<Value, String> {
    if let Some(error) = response.get("error") {
        return Err(format!("initialize returned JSON-RPC error: {error}"));
    }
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
        .filter(|version| !version.trim().is_empty())
        .ok_or_else(|| "initialize missing nonblank serverInfo.version string".to_string())?;
    Ok(json!({ "serverName": name, "serverVersion": version }))
}

pub(crate) fn structured_content<'a>(response: &'a Value, label: &str) -> Result<&'a Value, String> {
    if let Some(err) = response.get("error") {
        return Err(format!("{label} returned JSON-RPC error: {err}"));
    }
    let content = response
        .pointer("/result/structuredContent")
        .ok_or_else(|| format!("{label} missing result.structuredContent: {response}"))?;
    let ok = content
        .get("ok")
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("{label} missing boolean result.structuredContent.ok: {response}"))?;
    let is_error = response
        .pointer("/result/isError")
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("{label} missing boolean result.isError: {response}"))?;
    if ok == is_error {
        return Err(format!(
            "{label} has inconsistent result.isError and result.structuredContent.ok: {response}"
        ));
    }
    Ok(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_response_requires_consistent_boolean_outcomes() {
        for ok in [true, false] {
            let response = json!({"result":{"isError":!ok,"structuredContent":{"ok":ok}}});
            assert_eq!(structured_content(&response, "test").unwrap()["ok"], ok);
        }
        for result in [
            json!({"isError":true,"structuredContent":{"ok":true}}),
            json!({"isError":false,"structuredContent":{"ok":false}}),
            json!({"isError":false,"structuredContent":{}}),
            json!({"isError":false,"structuredContent":{"ok":"true"}}),
            json!({"isError":"false","structuredContent":{"ok":true}}),
            json!({"structuredContent":{"ok":true}}),
        ] {
            let response = json!({"result":result});
            assert!(structured_content(&response, "test").is_err(), "{response}");
        }
    }

    #[test]
    fn agent_smoke_requires_the_bound_endpoint_and_same_running_session() {
        let session = json!({"pid":42,"port":65432,"host":"127.0.0.1","token":"fixture"});
        let mut start = json!({"ok":true,"session":session});
        let mut status = json!({"ok":true,"running":true,"session":session});
        let (pid, port, _) = agent_endpoint(&start).unwrap();
        assert_eq!((pid, port), (42, 65432));
        verify_running_session(&start, &status).unwrap();
        status["session"]["token"] = json!("next");
        let error = verify_running_session(&start, &status).unwrap_err();
        assert!(!error.contains("fixture") && !error.contains("next"));
        for (field, value) in [
            ("port", json!(0)), ("port", json!(65536)), ("pid", json!(0)),
            ("host", json!("")), ("token", json!("")),
        ] {
            start["session"] = session.clone();
            start["session"][field] = value;
            assert!(agent_endpoint(&start).is_err(), "{field}");
        }
    }

    #[test]
    fn agent_health_requires_top_level_success_and_the_started_pid() {
        let health = json!({"ok":true,"service":"windows-control-agent","nativeRuntime":"rust","pid":42});
        let mut call = json!({"ok":true,"data":{"name":"windows-control-mcp","nativeRuntime":"rust","pid":42}});
        let reply = |body: &Value| format!("HTTP/1.1 200 OK\r\n\r\n{body}");
        verify_agent_health(&reply(&health), 42, "/health").unwrap();
        verify_agent_health(&reply(&call), 42, "/call").unwrap();
        assert!(verify_agent_health(&reply(&health), 43, "/health").is_err());
        assert!(verify_agent_health(&reply(&call), 43, "/call").is_err());
        assert!(verify_agent_health(&reply(&health), 42, "/call").is_err());
        call["ok"] = json!(false);
        call["data"]["ok"] = json!(true);
        call["data"]["detail"] = json!("private fixture output");
        let error = verify_agent_health(&reply(&call), 42, "/call").unwrap_err();
        assert!(!error.contains("private fixture output"));
        for raw in [
            format!("HTTP/1.1 2000 OK\r\n\r\n{health}"),
            format!("HTTP/1.1 200 OK\r\n\r\n{health} trailing"),
        ] {
            assert!(verify_agent_health(&raw, 42, "/health").is_err());
        }
    }

    #[test]
    fn agent_cli_wait_observes_normal_exit() {
        let mut child = Command::new(env::current_exe().unwrap())
            .arg("--list")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        assert!(wait_agent_cli(&mut child, AGENT_CLI_TIMEOUT).unwrap().success());
    }

    #[test]
    fn agent_cli_timeout_reaps_the_stalled_child() {
        const CHILD: &str = "WCM_SMOKE_TEST_STALLED_CLI";
        if env::var_os(CHILD).is_some() {
            thread::sleep(Duration::from_secs(30));
            return;
        }
        let mut child = Command::new(env::current_exe().unwrap())
            .args(["--exact", "suites::tests::agent_cli_timeout_reaps_the_stalled_child"])
            .env(CHILD, "1")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let started = Instant::now();
        let error = wait_agent_cli(&mut child, Duration::from_millis(100)).unwrap_err();
        assert!(error.contains("timed out") && error.contains("CLI exit confirmed"), "{error}");
        assert!(child.try_wait().unwrap().is_some());
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn agent_cli_failed_stop_retains_runtime_and_initial_failure() {
        let dir = env::temp_dir().join(format!("wcm-smoke-cleanup-{}", wcm_core::trace_id()));
        fs::create_dir(&dir).unwrap();
        let session = dir.join("agent-session.json");
        fs::write(&session, b"{}").unwrap();
        let failure = finish_agent_smoke(
            &dir,
            Err("status failed".into()),
            || panic!("final status requires a successful stop"),
            || Err("stop timed out".into()),
        ).unwrap_err();
        assert!(failure.contains("status failed") && failure.contains("stop timed out"));
        assert!(failure.contains(dir.to_string_lossy().as_ref()));
        assert!(session.is_file());

        let recovered = finish_agent_smoke(
            &dir,
            Err("status failed".into()),
            || panic!("final status requires a successful stop"),
            || Ok(()),
        );
        assert_eq!(recovered.unwrap_err(), "status failed");
        assert!(!dir.exists());
    }

    #[test]
    fn failed_final_status_does_not_stop_a_confirmed_exit_twice() {
        let dir = env::temp_dir().join(format!("wcm-smoke-stopped-{}", wcm_core::trace_id()));
        fs::create_dir(&dir).unwrap();
        let failure = finish_agent_smoke(
            &dir,
            Ok(Vec::new()),
            || Err("read final status failed".into()),
            || panic!("agent is already stopped"),
        ).unwrap_err();
        assert_eq!(failure, "read final status failed");
        assert!(!dir.exists());

        fs::create_dir(&dir).unwrap();
        let failure = finish_agent_smoke(
            &dir,
            Ok(Vec::new()),
            || Ok(json!({"ok":false,"running":false})),
            || panic!("agent is already stopped"),
        ).unwrap_err();
        assert!(failure.contains("ok=true"));
        assert!(!dir.exists());
    }

    #[test]
    fn running_after_stop_requires_cleanup_and_remains_a_smoke_failure() {
        let dir = env::temp_dir().join(format!("wcm-smoke-running-{}", wcm_core::trace_id()));
        fs::create_dir(&dir).unwrap();
        let failure = finish_agent_smoke(
            &dir,
            Ok(Vec::new()),
            || Ok(json!({"ok":true,"running":true})),
            || Err("retry failed".into()),
        ).unwrap_err();
        assert!(failure.contains("expected running=false") && failure.contains("retry failed"));
        assert!(dir.is_dir());
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn install_temp_rejects_an_existing_directory_without_running_or_removing_it() {
        let dir = env::temp_dir().join(format!("wcm-smoke-install-{}", wcm_core::trace_id()));
        fs::create_dir(&dir).unwrap();
        let mut ran = false;
        let result = with_install_temp(&dir, |_| {
            ran = true;
            Ok(())
        });
        let retained = dir.is_dir();
        if retained {
            fs::remove_dir(&dir).unwrap();
        }
        assert!(!ran && retained);
        assert!(result.unwrap_err().contains(dir.to_string_lossy().as_ref()));
    }

    #[test]
    fn install_temp_removes_outputs_on_failure_and_keeps_the_error() {
        let dir = env::temp_dir().join(format!("wcm-smoke-install-{}", wcm_core::trace_id()));
        let result = with_install_temp(&dir, |temp| {
            fs::write(temp.join("config.json"), b"{}").unwrap();
            Err::<(), _>("install failed".into())
        });
        assert_eq!(result.unwrap_err(), "install failed");
        assert!(!dir.exists());
    }

    #[cfg(windows)]
    #[test]
    fn install_temp_reports_locked_output_even_after_success() {
        use std::os::windows::fs::OpenOptionsExt;

        for outcome in [Ok(()), Err("rollback failed".to_string())] {
            let dir = env::temp_dir().join(format!("wcm-smoke-install-{}", wcm_core::trace_id()));
            let mut locked = None;
            let result = with_install_temp(&dir, |temp| {
                locked = Some(
                    fs::File::options()
                        .write(true)
                        .create_new(true)
                        .share_mode(0)
                        .open(temp.join("config.json"))
                        .unwrap(),
                );
                outcome.clone()
            });
            drop(locked);
            fs::remove_file(dir.join("config.json")).unwrap();
            fs::remove_dir(&dir).unwrap();
            let error = result.unwrap_err();
            assert!(error.contains(dir.to_string_lossy().as_ref()), "{error}");
            if let Err(original) = outcome {
                assert!(error.contains(&original), "{error}");
            }
        }
    }

    #[test]
    fn install_rollback_requires_the_complete_original_config() {
        let seed = json!({"mcpServers":{"baseline":{"command":"baseline-cmd"}}});
        let pretty = serde_json::to_string_pretty(&seed).unwrap();
        verify_baseline(&pretty, &seed, "rollback").unwrap();
        for invalid in [
            "{}",
            "baseline-cmd",
            r#"{"mcpServers":{"renamed":{"command":"baseline-cmd"}}}"#,
            r#"{"mcpServers":{"baseline":{"command":"baseline-cmd"}},"extra":true}"#,
        ] {
            let error = verify_baseline(invalid, &seed, "rollback").unwrap_err();
            assert!(error.contains("rollback"), "{error}");
        }
    }

    #[test]
    fn fixture_recheck_allows_runtime_cleanup_but_keeps_the_first_shutdown_failure() {
        let mut runtime = FixtureRuntime::planned().unwrap();
        runtime.prepare().unwrap();
        let mut steps = Vec::new();
        assert!(!append_cleanup(&mut steps, "mcp.shutdown", Instant::now(), Err("initial timeout".into())));
        assert!(append_cleanup(&mut steps, "fixture.shutdown", Instant::now(), Ok(json!({}))));
        let closed = append_shutdown_recheck(&mut steps, "mcp.shutdown.recheck", || {
            Some(json!({"serverExitObserved":true,"ioThreadReleased":true,"ioThreadPanicked":false}))
        });
        assert!(closed);
        assert_eq!(runtime.finish(closed).unwrap()["runtimeRemoved"], true);
        assert!(!runtime.path().exists());
        assert!(!steps.iter().all(|step| step.ok));
        assert_eq!(steps[0].detail.as_ref().unwrap()["error"], "initial timeout");
        assert_eq!(steps[2].name, "mcp.shutdown.recheck");
        assert!(!append_shutdown_recheck(&mut steps, "fixture.shutdown.recheck", || None));
        assert_eq!(steps.len(), 3);
    }

    #[test]
    fn fixture_dispatch_requires_a_consistent_receipt_once_the_click_is_requested() {
        assert_eq!(fixture_dispatch_status(false, None), Some(false));
        assert_eq!(fixture_dispatch_status(true, None), None);
        for dispatched in [true, false] {
            let mut receipt = json!({
                "data": {"dispatched": dispatched}, "evidence": {"dispatched": dispatched}
            });
            assert_eq!(fixture_dispatch_status(true, Some(&receipt)), Some(dispatched));
            for other in [json!(!dispatched), Value::Null, json!("true")] {
                receipt["evidence"]["dispatched"] = other;
                assert_eq!(fixture_dispatch_status(true, Some(&receipt)), None);
            }
        }
    }

    #[test]
    fn fixture_failure_retains_evidence_only_dispatch_without_confirming_session() {
        for dispatched in [true, false] {
            let mut failure = json!({"ok":false,"error":{"code":"provider_unavailable"},
                "evidence":{"dispatched":dispatched,"verified":false}});
            let receipt = retained_desktop_content(&failure);
            assert_eq!(
                fixture_dispatch_status(true, Some(&receipt)),
                Some(dispatched)
            );
            assert!(!fixture_session_step("click", &receipt).ok);
            for data in [json!({"dispatched":!dispatched}), json!({}), Value::Null] {
                failure["data"] = data;
                let receipt = retained_desktop_content(&failure);
                assert_eq!(fixture_dispatch_status(true, Some(&receipt)), None);
            }
            failure.as_object_mut().unwrap().remove("data");
            failure["ok"] = json!(true);
            let receipt = retained_desktop_content(&failure);
            assert_eq!(fixture_dispatch_status(true, Some(&receipt)), None);
        }
    }

    #[test]
    fn fixture_failed_initial_capture_preserves_provider_error_and_missing_session_data() {
        let stage = "win32.screenshot.before";
        let sample = json!({
            "captureProduced":true, "captureOutputDelivered":false,
            "degradedReason":"capture_output_write_failed", "windowStateChanged":false,
            "foregroundPreserved":true, "cursorPreserved":false, "backgroundSafe":false,
        });
        let content = json!({"ok":false,"error":{"code":"provider_unavailable"},"evidence":sample});
        let mut steps = Vec::new();
        let error = record_fixture_capture(&content, "fixture", stage, Instant::now(), &mut steps)
            .err().unwrap();
        append_fixture_failure(&mut steps, stage, error, false, None);
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].name, stage);
        assert!(!steps[0].ok);
        let rejected = steps[0].detail.as_ref().unwrap();
        assert_eq!(rejected["capture"]["error"]["code"], "provider_unavailable");
        assert_eq!(rejected["capture"]["evidence"], sample);
        assert_eq!(steps[1].name, "win32.screenshot.before.session");
        assert!(!steps[1].ok);
        let session = steps[1].detail.as_ref().unwrap();
        assert_eq!(session["missingEndpointFields"], json!([
            "data.foregroundPreserved", "data.cursorPreserved", "data.backgroundSafe",
        ]));
        assert_eq!(session["unconfirmedEndpointFields"], json!([
            "evidence.cursorPreserved", "evidence.backgroundSafe",
        ]));
        let failure = steps[2].detail.as_ref().unwrap();
        assert_eq!(failure["dispatched"], false);
        assert_eq!(failure.get("visualChangeObserved"), Some(&Value::Null));
        assert_eq!(failure["expectedResultVerified"], false);
    }

    #[test]
    fn fixture_invalid_followup_png_keeps_confirmed_dispatch_without_assuming_change() {
        let stage = "win32.screenshot.after";
        let sample = json!({
            "route":"wgc-d3d11", "captureReliable":true, "windowHandleHash":"fixture",
            "foregroundPreserved":true, "cursorPreserved":true, "backgroundSafe":true,
        });
        let mut content = json!({"ok":true,"data":sample,"evidence":sample});
        content["data"]["pngBase64"] = json!("invalid*fixture*");
        let mut steps = vec![SmokeStep {
            name: "uia.action.click".to_string(), ok: true, duration_ms: 0,
            detail: Some(json!({"data":{"dispatched":true},"evidence":{"dispatched":true}})),
        }];
        let error = record_fixture_capture(&content, "fixture", stage, Instant::now(), &mut steps)
            .err().unwrap();
        append_fixture_failure(&mut steps, stage, error, true, None);
        assert_eq!(steps.len(), 4);
        assert_eq!(steps[1].name, stage);
        assert!(!steps[1].ok);
        let detail = steps[1].detail.as_ref().unwrap();
        assert_eq!(detail["capture"]["data"], sample);
        assert!(detail["validationError"].is_string());
        assert!(!detail.to_string().contains("invalid*fixture*"));
        assert_eq!(steps[2].name, "win32.screenshot.after.session");
        assert!(steps[2].ok);
        let failure = steps[3].detail.as_ref().unwrap();
        assert_eq!(failure["failureStage"], stage);
        assert_eq!(failure["dispatched"], true);
        assert_eq!(failure.get("visualChangeObserved"), Some(&Value::Null));
        assert_eq!(failure["expectedResultVerified"], false);
    }

    #[test]
    fn fixture_search_budget_is_bounded_and_requires_both_receipts() {
        for ms in [49, 5001] {
            let error = run_win32_fixture_with_budget(CoreSmokeOptions::default(), ms).unwrap_err();
            assert!(error.contains("--uia-search-ms"));
        }
        for ms in [50, 500, 5000] {
            let sample = json!({
                "timeoutMs":ms, "timeoutScope":"uia_search", "requestedIndex":0,
                "foregroundPreserved":true, "cursorPreserved":true, "backgroundSafe":true,
                "targetId":"uia:button", "target":{"windowHandleHash":"fixture", "name":INITIAL_BUTTON_NAME},
            });
            let content = json!({"ok":true, "data":sample, "evidence":sample});
            let read = |result: &Value| record_fixture_button(
                result, "fixture", INITIAL_BUTTON_NAME, "uia.target.resolve", ms, Instant::now(), &mut Vec::new(),
            );
            assert_eq!(read(&content).unwrap(), ("uia:button".into(), true));
            for section in ["data", "evidence"] {
                let mut inconsistent = content.clone();
                inconsistent[section]["timeoutMs"] = json!(ms + 1);
                assert!(read(&inconsistent).is_err());
            }
        }
    }

    #[test]
    fn fixture_root_timeout_keeps_search_and_session_evidence_before_dispatch() {
        let stage = "uia.target.resolve";
        let sample = json!({
            "timeoutMs":50, "timeoutScope":"uia_search", "uiaFailureStage":"root_resolution",
            "visitedNodes":0, "uiaSearchTiming":{"budgetMs":50,"budgetExpiredBeforeTraversal":true},
            "foregroundPreserved":true, "cursorPreserved":true, "backgroundSafe":true,
        });
        let mut content = json!({"ok":false,"error":{"code":"timeout"},"data":sample,"evidence":sample});
        content["data"]["pngBase64"] = json!("unretained-fixture-data");
        let mut steps = Vec::new();
        let error = record_fixture_button(
            &content, "fixture", INITIAL_BUTTON_NAME, stage, 50, Instant::now(), &mut steps,
        ).unwrap_err();
        append_fixture_failure(&mut steps, stage, error, false, None);
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].name, stage);
        assert!(!steps[0].ok);
        let observed = steps[0].detail.as_ref().unwrap();
        assert_eq!(observed["error"]["code"], "timeout");
        assert_eq!(observed["data"], sample);
        assert_eq!(observed["evidence"], sample);
        assert_eq!(steps[1].name, "uia.target.resolve.session");
        assert!(steps[1].ok);
        assert_eq!(steps[2].name, "win32.failure");
        let failure = steps[2].detail.as_ref().unwrap();
        assert_eq!(failure["failureStage"], stage);
        assert_eq!(failure["clickRequestAttempted"], false);
        assert_eq!(failure["dispatched"], false);
        assert_eq!(failure.get("visualChangeObserved"), Some(&Value::Null));
        assert_eq!(failure["expectedResultVerified"], false);
    }

    #[test]
    fn fixture_traversal_timeout_distinguishes_missing_fields_from_changed_endpoints() {
        let stage = "uia.target.resolve";
        let sample = json!({
            "timeoutMs":50, "timeoutScope":"uia_search", "uiaFailureStage":"traversal",
            "visitedNodes":1, "uiaSearchTiming":{"budgetMs":50,"windowLookupMs":1,"elementFromHandleMs":27},
            "foregroundPreserved":true, "cursorPreserved":true, "backgroundSafe":true,
        });
        let content = json!({"ok":false,"error":{"code":"timeout"},"evidence":sample});
        let mut steps = Vec::new();
        let error = record_fixture_button(
            &content, "fixture", INITIAL_BUTTON_NAME, stage, 50, Instant::now(), &mut steps,
        ).unwrap_err();
        append_fixture_failure(&mut steps, stage, error, false, None);
        assert_eq!(steps[0].detail.as_ref().unwrap()["evidence"], sample);
        assert!(!steps[1].ok);
        let session = steps[1].detail.as_ref().unwrap();
        assert_eq!(session["missingEndpointFields"], json!([
            "data.foregroundPreserved", "data.cursorPreserved", "data.backgroundSafe",
        ]));
        assert_eq!(session["unconfirmedEndpointFields"], json!([]));
        let failure = steps[2].detail.as_ref().unwrap();
        assert_eq!(failure["clickRequestAttempted"], false);
        assert_eq!(failure["dispatched"], false);
        assert_eq!(failure.get("visualChangeObserved"), Some(&Value::Null));
        assert_eq!(failure["expectedResultVerified"], false);
    }

    #[test]
    fn fixture_failed_button_readback_keeps_dispatch_and_independent_session_failure() {
        let stage = "uia.expected-state";
        let sample = json!({
            "timeoutMs":50, "timeoutScope":"uia_search", "requestedIndex":0,
            "foregroundPreserved":true, "cursorPreserved":true, "backgroundSafe":true,
        });
        let mut content = json!({"ok":true,"data":sample,"evidence":sample});
        content["data"]["targetId"] = json!("uia:button");
        content["data"]["target"] = json!({"name":INITIAL_BUTTON_NAME,"windowHandleHash":"fixture"});
        content["evidence"]["cursorPreserved"] = Value::Null;
        let mut steps = vec![SmokeStep {
            name: "uia.action.click".to_string(),
            ok: true,
            duration_ms: 0,
            detail: Some(json!({"data":{"dispatched":true},"evidence":{"dispatched":true}})),
        }];
        let error = record_fixture_button(
            &content, "fixture", INVOKED_BUTTON_NAME, stage, 50, Instant::now(), &mut steps,
        ).unwrap_err();
        append_fixture_failure(&mut steps, stage, error, true, None);
        assert_eq!(steps.len(), 4);
        assert_eq!(steps[1].name, stage);
        assert!(!steps[1].ok);
        let observed = steps[1].detail.as_ref().unwrap();
        assert_eq!(observed["observation"]["data"]["target"]["name"], INITIAL_BUTTON_NAME);
        assert_eq!(observed["observation"]["evidence"].get("cursorPreserved"), Some(&Value::Null));
        assert_eq!(observed["expectedNameObserved"], false);
        assert_eq!(observed["conditionVerified"], false);
        assert_eq!(steps[2].name, "uia.expected-state.session");
        assert!(!steps[2].ok);
        let session = steps[2].detail.as_ref().unwrap();
        assert_eq!(session["missingEndpointFields"], json!([]));
        assert_eq!(session["unconfirmedEndpointFields"], json!(["evidence.cursorPreserved"]));
        assert_eq!(steps[3].name, "win32.failure");
        let failure = steps[3].detail.as_ref().unwrap();
        assert_eq!(failure["failureStage"], stage);
        assert_eq!(failure["dispatched"], true);
        assert_eq!(failure.get("visualChangeObserved"), Some(&Value::Null));
        assert_eq!(failure["expectedResultVerified"], false);
    }

    #[test]
    fn fixture_session_requires_consistent_positive_endpoint_evidence() {
        let sample = json!({"foregroundPreserved":true,"cursorPreserved":true,"backgroundSafe":true});
        let content = json!({"data":sample,"evidence":sample});
        let check = |value: &Value| fixture_session_step("fixture", &retained_desktop_content(value));
        let passed = check(&content);
        assert!(passed.ok);
        assert_eq!(passed.detail.unwrap()["strictSessionAcceptancePerformed"], false);
        for section in ["data", "evidence"] {
            let mut nested = content.clone();
            nested[section]["providerObservation"] = sample.clone();
            assert!(check(&nested).ok);
            nested[section]["providerObservation"]["cursorPreserved"] = json!(false);
            assert!(!check(&nested).ok);
            for field in ["foregroundPreserved", "cursorPreserved", "backgroundSafe"] {
                let mut incomplete = content.clone();
                incomplete[section].as_object_mut().unwrap().remove(field);
                assert!(!check(&incomplete).ok);
                for value in [json!(false), Value::Null] {
                    incomplete[section][field] = value;
                    assert!(!check(&incomplete).ok, "{section}.{field}");
                }
            }
        }
    }

    #[test]
    fn fixture_requires_one_acknowledged_invoke_on_the_resolved_button() {
        let receipt = json!({
            "route":"uia-semantic", "dispatched":true, "dispatchStage":"acknowledged",
            "dispatchPrimitiveAttempts":1, "dispatchPrimitiveAcknowledgements":1,
            "lastDispatchPrimitive":"InvokePattern.Invoke", "partialDispatchPossible":false,
            "fallbackAttempted":false, "verified":false, "foregroundPreserved":false,
            "cursorPreserved":null
        });
        let mut click = json!({"ok":true, "data":receipt, "evidence":receipt});
        click["data"]["target"] = json!({
            "windowHandleHash":"fixture", "targetId":"uia:button", "controlType":"Button"
        });
        let accepted = |value: &Value| fixture_invoke_acknowledged(value, "fixture", "uia:button");
        assert!(accepted(&click));
        assert!(!fixture_session_step("uia.action.click", &click).ok);
        assert!(!fixture_invoke_acknowledged(&click, "other", "uia:button"));
        assert!(!fixture_invoke_acknowledged(&click, "fixture", "uia:other"));
        for (field, value) in [
            ("route", json!("win32-bg-message")),
            ("dispatchStage", json!("partial_or_unconfirmed")),
            ("dispatched", Value::Null),
            ("dispatched", json!(false)),
            ("dispatchPrimitiveAttempts", json!(2)),
            ("dispatchPrimitiveAcknowledgements", json!(0)),
            ("lastDispatchPrimitive", json!("TogglePattern.Toggle")),
            ("partialDispatchPossible", json!(true)),
            ("fallbackAttempted", json!(true)),
            ("verified", json!(true)),
        ] {
            for section in ["data", "evidence"] {
                let mut invalid = click.clone();
                invalid[section][field] = value.clone();
                assert!(!accepted(&invalid), "{section}.{field}");
                let detail = retained_desktop_content(&invalid);
                assert_eq!(detail[section].get(field), Some(&value));
                assert_eq!(detail[section]["foregroundPreserved"], false);
                assert_eq!(detail[section].get("cursorPreserved"), Some(&Value::Null));
            }
        }
    }

    #[test]
    fn desktop_details_retain_black_frame_source() {
        let evidence = json!({
            "captureRoute":"print-window", "captureProduced":true, "allBlackFrame":true,
            "captureCursorRequested":false, "wgcCursorSettingAcknowledged":false,
            "wgcCursorSettingError":"controlled setter error",
            "wgcFrameTiming":{"withinCaptureInterval":true, "applicationRedrawVerified":false},
            "captureReliable":false, "pngPlaceholder":false,
        });
        let retained = retained_desktop_content(&json!({"ok":true, "evidence":evidence}));
        assert_eq!(retained["evidence"], evidence);
    }

    #[test]
    fn desktop_details_retain_placeholder_dimensions_without_pixels() {
        let evidence = json!({
            "pngPlaceholder":true, "pngDimensions":{"width":1,"height":1},
            "captureProduced":false, "pngInlinePrepared":true,
        });
        let retained = retained_desktop_content(&json!({"ok":true, "evidence":evidence}));
        assert_eq!(retained["evidence"], evidence);
    }

    #[test]
    fn desktop_details_retain_cleanup_and_withheld_delivery_without_including_pixel_data() {
        let evidence = json!({
            "route": "wgc-d3d11", "captureRoute": "wgc-d3d11", "captureReliable": false,
            "wgcCleanup": { "apiAcknowledged": false, "resourceReleaseVerified": false },
            "wgcCleanupFailed": true, "captureAttempted": true, "captureProduced": true,
            "captureFrameDimensions": { "width": 3, "height": 2 }, "captureFrameByteCount": 24,
            "captureFrameByteBudget": 67_108_864, "overBudgetFrameAllocationAttempted": false,
            "captureFrameReadbackCompleted": true, "captureOutputDelivered": false,
            "printWindowFallbackAttempted": false,
            "foregroundPreserved": null, "cursorPreserved": false, "backgroundSafe": false,
        });
        let mut data = evidence.clone();
        data["pngBase64"] = json!("must not be retained");
        let content = json!({"ok":false, "data":data, "evidence":evidence});
        let retained = retained_desktop_content(&content);
        for section in ["data", "evidence"] {
            assert_eq!(retained[section], content["evidence"]);
            assert!(retained[section].get("pngBase64").is_none());
        }
    }

    #[test]
    fn desktop_details_retain_uia_indices_and_unattempted_search_evidence() {
        for evidence in [
            json!({"route":"uia","requestedIndex":1,"visitedNodes":3,
                "observationCompleted":true,"observationStatus":"found"}),
            json!({"route":"uia","inputPath":"$.query.index",
                "requestedIndex":[],"requestedIndexType":"array",
                "uiaInitializationAttempted":false,"uiaSearchAttempted":false,
                "targetResolved":false,"visitedNodes":0,
                "observationCompleted":false,"observationStatus":"unavailable"}),
            json!({"route":"uia","inputPath":"$.query.index",
                "requestedIndexCount":0,"requestedIndexType":"array",
                "uiaInitializationAttempted":false,"uiaSearchAttempted":false,
                "targetResolved":false,"visitedNodes":0,
                "observationCompleted":false,"observationStatus":"unavailable"}),
        ] {
            let content = json!({"data":evidence,"evidence":evidence});
            let retained = retained_desktop_content(&content);
            assert_eq!(retained["data"], evidence);
            assert_eq!(retained["evidence"], evidence);
        }
    }

    #[test]
    fn desktop_details_retain_resolver_timeout_scope_and_unattempted_stages() {
        for evidence in [
            json!({"timeoutMs":50,"timeoutScope":"uia_search","route":"uia",
                "uiaFailureStage":"root_resolution","truncationReason":"timeout",
                "uiaSearchTiming":{"budgetMs":50,"rootResolutionMs":60,
                    "walkerInitializationMs":0,"traversalMs":0,"elapsedMs":60,
                    "budgetExpiredBeforeTraversal":true,"scope":"synthetic"}}),
            json!({"timeoutMs":800,"timeoutScope":"not_applied","route":"point"}),
            json!({"inputPath":"$.timeoutMs","route":"none",
                "resolverAttempted":false,"targetStored":false,"targetResolved":false,
                "uiaInitializationAttempted":false,"uiaSearchAttempted":false,
                "templatePngReadAttempted":false,"templatePngDecodeAttempted":false,
                "templatePngValidationAttempted":false}),
        ] {
            let content = json!({"data":evidence,"evidence":evidence});
            let retained = retained_desktop_content(&content);
            assert_eq!(retained["data"], evidence);
            assert_eq!(retained["evidence"], evidence);
        }
    }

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
    fn initialization_preserves_server_error_instead_of_reporting_a_missing_identity() {
        let error = json!({"code":-32603, "message":"controlled startup error"});
        assert_eq!(
            initialized_server_info(&json!({"error":error})).unwrap_err(),
            format!("initialize returned JSON-RPC error: {error}"),
        );
    }

    #[test]
    fn initialization_rejects_wrong_identity_and_missing_blank_or_non_string_versions() {
        for response in [
            json!({"result": {"serverInfo": {"name": "another-server", "version": "fixture"}}}),
            json!({"result": {"serverInfo": {"name": "windows-control-mcp-native-rust"}}}),
            json!({"result": {"serverInfo": {"name": "windows-control-mcp-native-rust", "version": 1}}}),
            json!({"result": {"serverInfo": {"name": "windows-control-mcp-native-rust", "version": ""}}}),
            json!({"result": {"serverInfo": {"name": "windows-control-mcp-native-rust", "version": " \t"}}}),
        ] {
            assert!(initialized_server_info(&response).is_err());
        }
    }
}
