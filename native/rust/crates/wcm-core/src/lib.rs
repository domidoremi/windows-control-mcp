#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod admin;
pub mod audit;
pub mod catalog;
pub mod exec;
mod incoming;
pub mod plan;
pub mod providers;
pub mod result;
pub mod runtime;
pub mod schema_validation;
pub mod types;

pub use catalog::{
    AUTOMATION_PROFILE_NAMES, AUDIT_REQUIRED_TOOL_NAMES, DEFAULT_TOOL_NAMES,
    EXPLICIT_ENV_ONLY_TOOL_NAMES, HIDDEN_TOOL_NAMES, INTERNAL_QUERY_TOOL_NAMES,
    is_explicit_env_only_tool_name, is_tool_enabled, is_tool_enabled_by_profile,
    is_trusted_full_auto, list_automation_profile_tool_names, list_capability_states,
    list_mcp_tool_definitions, list_profile_gate_manifests, list_profile_gate_profiles,
    list_visible_tool_definitions, profile_gate_manifest, resolve_automation_profile, tool_by_name,
    tool_catalog, with_mcp_response_control_properties,
};
pub use incoming::Incoming as IncomingJson;
pub use result::{
    apply_evidence_level, failure, now_ms, output_budget, success, summarize_data,
    summarize_error, summarize_evidence, trace_id,
};
pub use runtime::{
    AUTOMATION_STEP_REPLAY_PREFIX, CompletedIdempotencyRecord, MAX_IDEMPOTENCY_KEYS,
    ObservationSession, Runtime, SCREENSHOT_MIN_INTERVAL_MS, WORKFLOW_RUN_REPLAY_PREFIX,
    runtime_env_from_os,
};
pub use types::{EvidenceLevel, JsonObject, RuntimeEnv, TOOL_ERROR_CODES, ToolDefinition, ToolRisk};

/// Current server and protocol implementation version.
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Internal native-worker entry point used by the stdio host and controlled
/// integration fixture. It does not expose a network listener.
pub fn run_owned_desktop_worker(desktop: &str, job: &str) -> Result<(), providers::ProviderError> {
    providers::isolated_desktop::serve_worker(desktop, job)
}

/// Internal, single-request PrintWindow process. It has no MCP or network listener.
#[cfg(windows)]
pub fn run_print_window_capture_worker(args: &[String]) -> Result<(), providers::ProviderError> {
    providers::screenshot::serve_print_window_worker(args)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;

    use serde_json::{Value, json};

    use super::*;

    struct TestRuntimeDirectory(std::path::PathBuf);

    impl TestRuntimeDirectory {
        fn new(name: &str) -> Self {
            let path = std::env::current_dir()
                .expect("test cwd")
                .join(format!(".tmp-wcm-rust-test-{name}-{}", trace_id()));
            Self(path)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TestRuntimeDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn server_version_is_populated() {
        assert!(!SERVER_VERSION.is_empty());
    }

    #[test]
    fn catalog_has_exact_35_tools_and_profile_gates() {
        let catalog = tool_catalog();
        assert_eq!(catalog.len(), 35);
        assert_eq!(DEFAULT_TOOL_NAMES.len(), 19);
        assert_eq!(HIDDEN_TOOL_NAMES.len(), 14);
        assert_eq!(EXPLICIT_ENV_ONLY_TOOL_NAMES, &["audit.query", "isolation.session"]);
        let isolation = catalog.iter().find(|tool| tool.name == "isolation.session").unwrap();
        assert_eq!(
            isolation.input_schema["properties"]["minimizedStrategy"]["enum"],
            json!(["report_only", "background_wake"]),
        );
        assert_eq!(
            isolation.input_schema["properties"]["minimizedStrategy"]["default"],
            json!("report_only"),
        );
        let target_resolve = catalog.iter().find(|tool| tool.name == "target.resolve").unwrap();
        assert_eq!(target_resolve.input_schema["properties"]["sessionId"]["type"], json!("string"));
        assert!(target_resolve.input_schema["properties"]["sessionId"]["description"]
            .as_str().unwrap().contains("explicit windowHandleHash"));
        let automation = catalog.iter().find(|tool| tool.name == "automation.step").unwrap();
        assert_eq!(
            automation.input_schema["properties"]["resolve"]["properties"]["sessionId"]["minLength"],
            json!(1),
        );
        assert!(automation.input_schema["properties"]["resolve"]["properties"]["sessionId"]["description"]
            .as_str().unwrap().contains("non-DOM resolution scope"));

        let manual = RuntimeEnv::new();
        assert_eq!(list_visible_tool_definitions(&manual).len(), 19);

        let mut desktop = RuntimeEnv::new();
        desktop.insert("WINDOWS_CONTROL_MCP_PROFILE".to_string(), "desktop-auto".to_string());
        assert_eq!(list_visible_tool_definitions(&desktop).len(), 25);

        let mut dev_auto = RuntimeEnv::new();
        dev_auto.insert("WINDOWS_CONTROL_MCP_PROFILE".to_string(), "dev-auto".to_string());
        let dev_names: Vec<&str> = list_visible_tool_definitions(&dev_auto)
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(dev_names.len(), 33);
        assert!(!dev_names.contains(&"audit.query"));
        assert!(!dev_names.contains(&"isolation.session"));

        dev_auto.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".to_string(), "1".to_string());
        assert_eq!(list_visible_tool_definitions(&dev_auto).len(), 34);
        dev_auto.insert("WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION".to_string(), "1".to_string());
        assert_eq!(list_visible_tool_definitions(&dev_auto).len(), 35);
    }

    #[test]
    fn action_interact_enforces_background_first_and_intrusive_guards() {
        let runtime = Runtime::new(RuntimeEnv::new());
        // Intrusive mode without acknowledgement is blocked by preflight.
        let blocked = runtime.run_tool(
            "action.interact",
            &json!({
                "action": "click",
                "executionMode": "intrusive",
                "x": 10,
                "y": 10
            }),
        );
        assert_eq!(blocked.get("ok"), Some(&json!(false)));
        assert_eq!(blocked["error"]["code"], json!("intrusive_ack_required"));

        // Missing windowHandleHash in background mode fails validation cleanly.
        let missing_hash = runtime.run_tool(
            "action.interact",
            &json!({
                "action": "click",
                "executionMode": "background",
                "x": 10,
                "y": 10
            }),
        );
        assert_eq!(missing_hash.get("ok"), Some(&json!(false)));
        assert_eq!(missing_hash["error"]["code"], json!("validation_failed"));

        // Unknown windowHandleHash returns target_not_found without intrusive escalation.
        #[cfg(windows)]
        {
            let not_found = runtime.run_tool(
                "action.interact",
                &json!({
                    "action": "typeText",
                    "executionMode": "background",
                    "windowHandleHash": "0000000000000000",
                    "text": "hello"
                }),
            );
            assert_eq!(not_found.get("ok"), Some(&json!(false)));
            assert_eq!(not_found["error"]["code"], json!("target_not_found"));
        }
    }

    #[test]
    fn screenshot_requires_an_explicit_target_and_does_not_capture_the_foreground_as_fallback() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let missing = runtime.run_tool("screenshot.capture", &json!({}));
        assert_eq!(missing["ok"], json!(false));
        assert_eq!(missing["error"]["code"], json!("validation_failed"));
        let stale = runtime.run_tool("screenshot.capture", &json!({ "targetId": "missing-target" }));
        assert_eq!(stale["ok"], json!(false));
        assert_eq!(stale["error"]["code"], json!("target_not_found"));
    }

    #[test]
    fn evidence_level_and_output_budget_behave_as_specified() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let raw = runtime.run_tool("health", &json!({}));

        let summary = apply_evidence_level(raw.clone(), Some("summary"), Some(&json!(10)));
        assert_eq!(summary.get("evidenceLevel"), Some(&json!("summary")));
        assert!(!summary.contains_key("data"));
        let budget = summary.get("outputBudget").and_then(Value::as_object).unwrap();
        assert_eq!(budget.get("status"), Some(&json!("over-budget")));
        assert_eq!(budget.get("minimumEvidenceLevelReached"), Some(&json!(true)));

        let standard = apply_evidence_level(raw, Some("standard"), Some(&json!(10000)));
        assert!(standard.contains_key("data"));
        let std_budget = standard.get("outputBudget").and_then(Value::as_object).unwrap();
        assert_eq!(std_budget.get("status"), Some(&json!("within-budget")));
    }

    #[test]
    fn runtime_state_handles_concurrent_sessions_and_idempotency_eviction() {
        let runtime = Arc::new(Runtime::new(RuntimeEnv::new()));
        let mut handles = Vec::new();
        for i in 0..8 {
            let rt = Arc::clone(&runtime);
            handles.push(thread::spawn(move || {
                let start = rt.run_tool("observe.start", &json!({ "ttlMs": 5000, "includeWindowSummary": false }));
                assert_eq!(start.get("ok"), Some(&json!(true)));
                let sid = start
                    .get("data")
                    .and_then(|d| d.get("sessionId"))
                    .and_then(Value::as_str)
                    .unwrap()
                    .to_string();
                let snap = rt.run_tool("observe.snapshot", &json!({ "sessionId": sid }));
                assert_eq!(snap.get("ok"), Some(&json!(true)));
                let stop = rt.run_tool("observe.stop", &json!({ "sessionId": sid }));
                assert_eq!(stop.get("ok"), Some(&json!(true)));
                rt.set_target(format!("t-{i}"), JsonObject::new());
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        for idx in 0..(MAX_IDEMPOTENCY_KEYS + 10) {
            runtime.remember_completed_idempotency_record(
                format!("{AUTOMATION_STEP_REPLAY_PREFIX}k-{idx}"),
                CompletedIdempotencyRecord {
                    plan_id: format!("p-{idx}"),
                    data: JsonObject::new(),
                    source_audit_id: String::new(),
                },
            );
        }
        assert!(
            runtime
                .get_completed_idempotency_record(&format!("{AUTOMATION_STEP_REPLAY_PREFIX}k-0"))
                .is_none()
        );
        assert!(
            runtime
                .get_completed_idempotency_record(&format!(
                    "{AUTOMATION_STEP_REPLAY_PREFIX}k-{}",
                    MAX_IDEMPOTENCY_KEYS + 9
                ))
                .is_some()
        );
    }

    #[cfg(windows)]
    #[test]
    fn win32_window_clipboard_and_uia_boundaries_work() {
        let mut env = RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_PROFILE".to_string(),
            "desktop-auto".to_string(),
        );
        let runtime = Runtime::new(env);

        let list = runtime.run_tool("window.list", &json!({ "limit": 5 }));
        assert_eq!(list.get("ok"), Some(&json!(true)));
        assert!(list["data"]["windows"].is_array());

        let active = runtime.run_tool("window.active", &json!({}));
        assert_eq!(active.get("ok"), Some(&json!(true)));

        let clip = runtime.run_tool("clipboard.get", &json!({ "includeText": false }));
        let clip_ok = clip.get("ok") == Some(&json!(true));
        let clip_unavailable = clip.get("ok") == Some(&json!(false))
            && clip["error"]["code"] == json!("provider_unavailable");
        assert!(
            clip_ok || clip_unavailable,
            "unexpected clipboard.get response: {clip:?}"
        );

        let bad_clip_set = runtime.run_tool("clipboard.set", &json!({}));
        assert_eq!(bad_clip_set.get("ok"), Some(&json!(false)));
        assert_eq!(bad_clip_set["error"]["code"], json!("validation_failed"));

        let missing_focus = runtime.run_tool(
            "window.focus",
            &json!({ "windowHandleHash": "0000000000000000" }),
        );
        assert_eq!(missing_focus.get("ok"), Some(&json!(false)));
        assert_eq!(
            missing_focus["error"]["code"],
            json!("target_not_found")
        );

        // Guarded point target resolves and preview works; semantic click returns intrusive_fallback_required.
        let point = runtime.run_tool(
            "target.resolve",
            &json!({
                "kind": "point",
                "bounds": { "left": 10, "top": 10, "width": 20, "height": 20 }
            }),
        );
        assert_eq!(point.get("ok"), Some(&json!(true)));
        let target_id = point["data"]["targetId"].as_str().unwrap().to_string();
        let preview = runtime.run_tool("target.preview", &json!({ "targetId": target_id }));
        assert_eq!(preview.get("ok"), Some(&json!(true)));
        let click = runtime.run_tool("action.click", &json!({ "targetId": target_id }));
        assert_eq!(click.get("ok"), Some(&json!(false)));
        assert_eq!(
            click["error"]["code"],
            json!("intrusive_fallback_required")
        );

        // COM IUIAutomation boundary checks: missing window hash returns target_not_found, empty query returns validation_failed.
        let uia_empty = runtime.run_tool("target.resolve", &json!({ "kind": "uia", "query": {} }));
        assert_eq!(uia_empty.get("ok"), Some(&json!(false)));
        assert_eq!(uia_empty["error"]["code"], json!("validation_failed"));

        let uia_missing = runtime.run_tool(
            "target.resolve",
            &json!({
                "kind": "uia",
                "query": {
                    "windowHandleHash": "0000000000000000",
                    "name": "NonExistentControl"
                },
                "timeoutMs": 100
            }),
        );
        assert_eq!(uia_missing.get("ok"), Some(&json!(false)));
        assert_eq!(uia_missing["error"]["code"], json!("target_not_found"));
    }

    #[test]
    fn phase3_maa_plan_workflow_idempotency_audit_and_dom_boundaries() {
        // Maa client coordinate validation
        assert!(providers::maa::validate_client_point(10, 10, 0, 0, 100, 100));
        assert!(!providers::maa::validate_client_point(-1, 10, 0, 0, 100, 100));
        assert!(!providers::maa::validate_client_point(100, 10, 0, 0, 100, 100));
        assert!(!providers::maa::validate_client_point(0, 0, 0, 0, 0, 0));

        let temp_dir = TestRuntimeDirectory::new("phase3");
        let mut env = RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_PROFILE".to_string(),
            "dev-auto".to_string(),
        );
        env.insert(
            "WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".to_string(),
            "1".to_string(),
        );
        env.insert(
            "WINDOWS_CONTROL_MCP_ENABLE_ADMIN_REQUEST".to_string(),
            "1".to_string(),
        );
        env.insert(
            "WINDOWS_CONTROL_MCP_MAA_MODE".to_string(),
            "mock".to_string(),
        );
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(),
            temp_dir.path().display().to_string(),
        );
        let runtime = Runtime::new(env);

        // DOM unconfigured returns provider_unavailable
        let dom_res = runtime.run_tool("dom.find", &json!({ "selector": "#btn" }));
        assert_eq!(dom_res.get("ok"), Some(&json!(false)));
        assert_eq!(dom_res["error"]["code"], json!("provider_unavailable"));

        // Maa mock dry-run & blocked unsafe action
        let maa_ok = runtime.run_tool(
            "maa.run",
            &json!({
                "pipeline": { "step1": { "action": "Click" } },
                "dryRun": true
            }),
        );
        assert_eq!(maa_ok.get("ok"), Some(&json!(true)));
        let maa_blocked = runtime.run_tool(
            "maa.run",
            &json!({
                "pipeline": { "bad": { "action": "Shell" } },
                "dryRun": true
            }),
        );
        assert_eq!(maa_blocked.get("ok"), Some(&json!(false)));
        assert_eq!(maa_blocked["error"]["code"], json!("permission_boundary"));

        // automation.step dryRun -> deterministic planId -> expectedPlanId mismatch -> execute -> idempotency replay
        let step_args = json!({
            "resolve": {
                "kind": "point",
                "bounds": { "left": 5, "top": 5, "width": 20, "height": 20 }
            },
            "action": { "type": "preview" },
            "dryRun": true
        });
        let dry1 = runtime.run_tool("automation.step", &step_args);
        assert_eq!(dry1.get("ok"), Some(&json!(true)));
        let pid1 = dry1["data"]["planId"].as_str().unwrap().to_string();
        let dry2 = runtime.run_tool("automation.step", &step_args);
        assert_eq!(dry2["data"]["planId"].as_str().unwrap(), pid1);

        let mismatch = runtime.run_tool(
            "automation.step",
            &json!({
                "resolve": {
                    "kind": "point",
                    "bounds": { "left": 5, "top": 5, "width": 20, "height": 20 }
                },
                "action": { "type": "preview" },
                "expectedPlanId": "plan_wrong"
            }),
        );
        assert_eq!(mismatch.get("ok"), Some(&json!(false)));
        assert_eq!(mismatch["error"]["code"], json!("validation_failed"));

        let exec1 = runtime.run_tool(
            "automation.step",
            &json!({
                "resolve": {
                    "kind": "point",
                    "bounds": { "left": 5, "top": 5, "width": 20, "height": 20 }
                },
                "action": { "type": "preview" },
                "expectedPlanId": pid1,
                "idempotencyKey": "k-step-1"
            }),
        );
        assert_eq!(exec1.get("ok"), Some(&json!(true)));
        let replay = runtime.run_tool(
            "automation.step",
            &json!({
                "resolve": {
                    "kind": "point",
                    "bounds": { "left": 5, "top": 5, "width": 20, "height": 20 }
                },
                "action": { "type": "preview" },
                "expectedPlanId": pid1,
                "idempotencyKey": "k-step-1"
            }),
        );
        assert_eq!(replay.get("ok"), Some(&json!(true)));
        assert_eq!(replay["data"]["replayed"], json!(true));

        // workflow.run + audit.query
        let wf = runtime.run_tool(
            "workflow.run",
            &json!({
                "steps": [
                    { "tool": "health", "arguments": {} },
                    { "tool": "observe.start", "arguments": { "ttlMs": 5000, "includeWindowSummary": false } }
                ],
                "idempotencyKey": "wf-1"
            }),
        );
        assert_eq!(wf.get("ok"), Some(&json!(true)));
        assert_eq!(wf["data"]["stepsRun"], json!(2));

        let audit_res = runtime.run_tool(
            "audit.query",
            &json!({ "action": "workflow.run", "idempotencyKey": "wf-1" }),
        );
        assert_eq!(audit_res.get("ok"), Some(&json!(true)));
        assert_eq!(audit_res["data"]["count"], json!(1));

        // admin.request
        let adm = runtime.run_tool(
            "admin.request",
            &json!({
                "action": "restart-service",
                "reason": "test",
                "acknowledgeIntrusive": true
            }),
        );
        assert_eq!(adm.get("ok"), Some(&json!(true)), "admin result: {adm:?}");
        assert_eq!(adm["data"]["elevated"], json!(false));

    }

    #[test]
    fn observe_wait_for_validates_and_evaluates_window_conditions() {
        let runtime = Runtime::new(RuntimeEnv::new());

        let invalid = runtime.run_tool(
            "observe.waitFor",
            &json!({ "condition": "not_a_condition", "timeoutMs": 100 }),
        );
        assert_eq!(invalid.get("ok"), Some(&json!(false)));

        let absent = runtime.run_tool(
            "observe.waitFor",
            &json!({
                "condition": "window_absent",
                "windowHandleHash": "0000000000000000",
                "timeoutMs": 300,
                "intervalMs": 50
            }),
        );
        if cfg!(windows) {
            assert_eq!(absent.get("ok"), Some(&json!(true)), "{absent:?}");
            assert_eq!(absent["data"]["matched"], json!(true));
            assert_eq!(absent["data"]["conditionVerified"], json!(true));
            assert_eq!(absent["data"]["verified"], json!(false));
            assert_eq!(absent["data"]["waitRoute"], json!("interval-polling"));
            assert_eq!(absent["data"]["route"], json!("win32-window-query"));
            assert_eq!(absent["data"]["nativeEventWakeups"], json!(0));
            assert_eq!(absent["data"]["lastObservation"]["count"], json!(0));
            assert_eq!(absent["data"]["lastObservation"]["observationCompleted"], json!(true));
            assert_eq!(absent["data"]["lastObservation"]["observationStatus"], json!("not_found"));
        } else {
            assert_eq!(absent["ok"], json!(false));
            assert_eq!(absent["error"]["code"], json!("provider_unavailable"));
        }

        let img_missing = runtime.run_tool(
            "target.resolve",
            &json!({
                "kind": "image",
                "query": { "windowHandleHash": "0000000000000000" }
            }),
        );
        assert_eq!(img_missing.get("ok"), Some(&json!(false)));
        assert_eq!(img_missing["error"]["code"], json!("validation_failed"));
    }

    #[test]
    fn missing_windows_do_not_satisfy_content_absence_conditions() {
        use base64::Engine as _;

        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, 1, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[255, 255, 255, 255]).unwrap();
        }
        let template = base64::engine::general_purpose::STANDARD.encode(png);
        let runtime = Runtime::new(RuntimeEnv::new());
        for (condition, query) in [
            ("text_absent", json!({"text": "Missing text"})),
            ("uia_absent", json!({"name": "Missing control"})),
            ("image_absent", json!({"templateBase64": template})),
        ] {
            let result = runtime.run_tool("observe.waitFor", &json!({
                "condition": condition, "query": query,
                "windowHandleHash": "nonexistent-content-window",
                "timeoutMs": 100, "intervalMs": 50,
            }));
            assert_eq!(result["ok"], json!(false), "{condition}: {result:?}");
            assert_eq!(result["evidence"]["conditionVerified"], json!(false));
            assert_eq!(result["evidence"]["verified"], json!(false));
            if cfg!(windows) {
                assert_eq!(result["error"]["code"], json!("target_not_found"));
                assert_eq!(result["evidence"]["observationCompleted"], json!(false));
                assert_eq!(result["evidence"]["observationStatus"], json!("unavailable"));
            } else {
                assert_eq!(result["error"]["code"], json!("provider_unavailable"));
            }
        }
    }

    #[test]
    fn window_isolation_returns_capability_matrix_and_validates_move() {
        let runtime = Runtime::new(RuntimeEnv::new());

        let matrix_res = runtime.run_tool(
            "window.isolation",
            &json!({ "action": "capability_matrix" }),
        );
        assert_eq!(matrix_res.get("ok"), Some(&json!(true)));
        assert!(matrix_res["data"]["matrix"]["electron-chromium"].is_object());
        assert!(matrix_res["data"]["matrix"]["winui3"].is_object());

        let bad_move = runtime.run_tool(
            "window.isolation",
            &json!({ "action": "move_to_desktop", "windowHandleHash": "0000000000000000" }),
        );
        assert_eq!(bad_move.get("ok"), Some(&json!(false)));
        assert_eq!(bad_move["error"]["code"], json!("validation_failed"));

        let isolation_tool = tool_by_name("window.isolation").unwrap();
        assert_eq!(isolation_tool.capability, "window.isolation");
        assert_eq!(isolation_tool.risk, ToolRisk::LowImpact);
        assert!(!isolation_tool.risk.is_read_only());
        let isolation_capability = list_capability_states(&RuntimeEnv::new()).into_iter()
            .find(|capability| capability["capability"] == "window.isolation").unwrap();
        assert_eq!(isolation_capability["risk"], json!("low-impact"));

        if cfg!(windows) {
            for action in ["inspect", "move_to_desktop"] {
                let missing = runtime.run_tool("window.isolation", &json!({
                    "action": action, "windowHandleHash": "nonexistent-isolation-target",
                    "desktopId": "12345678-9abc-def0-1234-56789abcdef0",
                }));
                assert_eq!(missing["error"]["code"], json!("target_not_found"));
                assert_eq!(missing["evidence"]["route"], json!("windows-virtual-desktop"));
                assert_eq!(missing["evidence"]["dispatched"], json!(false));
                assert_eq!(missing["evidence"]["dispatchPrimitiveAttempts"], json!(0));
                assert_eq!(missing["evidence"]["verified"], json!(false));
                for field in ["foregroundPreserved", "cursorPreserved", "backgroundSafe"] {
                    assert!(missing["evidence"].get(field).is_some());
                }
                if action == "move_to_desktop" {
                    assert_eq!(missing["evidence"]["expectedDesktopObserved"], Value::Null);
                    assert_eq!(missing["evidence"]["desktopChanged"], Value::Null);
                }
            }
        }

        let caps = runtime.run_tool("capabilities.list", &json!({}));
        assert_eq!(caps.get("ok"), Some(&json!(true)));
        assert!(caps["data"]["frameworkCapabilityMatrix"]["win32"].is_object());
    }

    #[test]
    fn concurrent_background_observation_and_isolation_are_thread_safe() {
        let runtime = Arc::new(Runtime::new(RuntimeEnv::new()));
        let mut handles = Vec::new();
        for worker in 0..4 {
            let rt = Arc::clone(&runtime);
            handles.push(std::thread::spawn(move || {
                let start = rt.run_tool(
                    "observe.start",
                    &json!({
                        "ttlMs": 30_000,
                        "includeWindowSummary": false,
                        "hints": { "worker": worker }
                    }),
                );
                assert_eq!(start.get("ok"), Some(&json!(true)));
                let sid = start["data"]["sessionId"].as_str().unwrap().to_string();

                let snap = rt.run_tool(
                    "observe.snapshot",
                    &json!({ "sessionId": sid, "refresh": true }),
                );
                if cfg!(windows) {
                    assert_eq!(snap.get("ok"), Some(&json!(true)));
                } else {
                    assert_eq!(snap["error"]["code"], json!("provider_unavailable"));
                }

                let events = rt.run_tool(
                    "observe.events",
                    &json!({ "sessionId": sid, "cursor": 0, "limit": 20 }),
                );
                assert_eq!(events.get("ok"), Some(&json!(true)));

                let iso = rt.run_tool(
                    "window.isolation",
                    &json!({ "action": "capability_matrix" }),
                );
                assert_eq!(iso.get("ok"), Some(&json!(true)));

                let stop = rt.run_tool("observe.stop", &json!({ "sessionId": sid }));
                assert_eq!(stop.get("ok"), Some(&json!(true)));
                assert_eq!(stop["data"]["stopped"], json!(true));
            }));
        }
        for h in handles {
            h.join().expect("worker thread should not panic");
        }
    }
}
