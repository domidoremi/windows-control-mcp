use serde_json::{Value, json};

use crate::audit::write_audit_record;
use crate::result::success;
use crate::types::{JsonObject, ToolDefinition};

use super::Runtime;

impl Runtime {
    pub(super) fn isolation_session(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        // Process launch reuses the exec preflight. Closing an already admitted
        // session is explicit cleanup, not a new process execution authorization.
        if matches!(
            args.get("action").and_then(Value::as_str),
            Some("launch" | "startWorker")
        ) && crate::providers::isolated_desktop::request_args_valid(args)
            && let Some(mut blocked) = self.intrusive_action_preflight(tool, started_at, args)
        {
            if let Some(ev) = blocked.get_mut("evidence").and_then(Value::as_object_mut) {
                for (key, value) in crate::providers::isolated_desktop::evidence(
                    args.get("action")
                        .and_then(Value::as_str)
                        .unwrap_or("launch"),
                    args.get("sessionId").and_then(Value::as_str),
                ) {
                    ev.entry(key).or_insert(value);
                }
            }
            return blocked;
        }
        match self.isolated_sessions.execute(args) {
            Ok(data) => {
                let mut ev = data.clone();
                if let Some(worker) = ev.get_mut("workerResult").and_then(Value::as_object_mut) {
                    worker.remove("pngBase64");
                }
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                if matches!(data.get("action").and_then(Value::as_str), Some("create" | "launch" | "close" | "startWorker" | "interact")) {
                    // Do not persist application titles or command arguments.
                    let mut summary = JsonObject::new();
                    for key in ["action", "sessionId", "dispatched", "processAdmissionVerified", "cleanupPending", "closed", "verified"] {
                        if let Some(value) = data.get(key) {
                            summary.insert(key.to_string(), value.clone());
                        }
                    }
                    let record = json!({"action": tool.name, "capability": tool.capability, "summary": summary})
                        .as_object().cloned().unwrap_or_default();
                    if let Ok(record) = write_audit_record(&self.env, record)
                        && let Some(id) = record.get("auditId")
                    {
                        ev.insert("auditId".to_string(), id.clone());
                    }
                }
                success(tool, started_at, data, ev)
            }
            Err(err) => self.windows_provider_failure(
                tool, started_at, &err,
                "Inspect this sessionId and its lastOperation before retrying. A timeout may follow process creation or an application action; do not replay launch or interaction automatically. Start the explicitly gated owned worker before capture/find/interact. System input, message fallback, and arbitrary-app support are not provided.",
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::RuntimeEnv;

    #[test]
    fn isolated_capture_failure_retains_native_unknowns_in_standard_and_summary_evidence() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("isolation.session").unwrap();
        let native = json!({
            "captureRoute": null, "captureReliable": false, "captureAttempted": true,
            "captureProduced": false, "captureFrameReadbackCompleted": true,
            "captureOutputDelivered": null, "printWindowFallbackAttempted": false,
            "captureFrameDimensions": { "width": 3, "height": 2 },
            "captureFrameByteCount": 24, "captureFrameByteBudget": 16,
            "captureStage": "frame_budget", "workerCaptureObservationStage": "reply_unavailable",
            "wgcCleanup": { "apiAcknowledged": false, "resourceReleaseVerified": false },
            "workerCleanup": { "workerExitObserved": true, "workerIoReleased": false },
            "workerCleanupFailure": { "errorCode": "timeout" },
            "minimizedWakeApplied": true, "windowStateChanged": true,
            "workerBackgroundSafe": false, "wakeForegroundPreserved": null, "verified": false,
        }).as_object().unwrap().clone();
        let mut payload = native.clone();
        payload.insert("lastOperation".to_string(), json!(native));
        let error = crate::providers::ProviderError::new("timeout", "Original failure.", payload);
        for level in ["standard", "summary"] {
            let result = crate::result::apply_evidence_level(
                runtime.windows_provider_failure(&tool, crate::result::now_ms(), &error, "Inspect before retry."),
                Some(level), None,
            );
            assert_eq!(result["ok"], json!(false));
            assert_eq!(result["error"]["code"], json!("timeout"));
            assert_eq!(result["error"]["message"], json!("Original failure."));
            for (key, value) in &native {
                assert_eq!(result["evidence"].get(key), Some(value), "{key}: {level}");
                assert_eq!(result["evidence"]["lastOperation"].get(key), Some(value), "{key}: {level}");
            }
        }
    }

    #[test]
    fn isolated_process_tool_is_explicit_env_only_and_launch_reuses_exec_preflight() {
        let mut env = RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_PROFILE".to_string(),
            "dev-auto".to_string(),
        );
        let disabled = Runtime::new(env.clone()).run_tool("isolation.session", &json!({}));
        assert_eq!(disabled["error"]["code"], json!("capability_disabled"));
        env.insert(
            "WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION".to_string(),
            "1".to_string(),
        );
        let runtime = Runtime::new(env);
        let blocked = runtime.run_tool(
            "isolation.session",
            &json!({"action":"launch","sessionId":"missing","executable":"missing.exe"}),
        );
        assert_eq!(blocked["error"]["code"], json!("intrusive_ack_required"));
        assert_eq!(blocked["evidence"]["requestSubmitted"], json!(false));
        assert_eq!(blocked["evidence"]["route"], json!("win32-owned-desktop"));
        assert_eq!(blocked["evidence"]["dispatched"], json!(false));
        let invalid =
            runtime.run_tool("isolation.session", &json!({"action":"create","ttlMs":1.5}));
        assert_eq!(invalid["error"]["code"], json!("validation_failed"));
        for (bad_args, expected_path) in [
            (json!({"action": 123}), "$.action"),
            (
                json!({"action": "launch", "sessionId": "missing", "executable": "missing.exe", "arguments": [1]}),
                "$.arguments[0]",
            ),
            (
                json!({"action": "interact", "sessionId": "missing", "windowHandleHash": "0123456789abcdef", "operation": false}),
                "$.operation",
            ),
            (
                json!({"action": "interact", "sessionId": "missing", "windowHandleHash": "0123456789abcdef", "operation": "scroll", "direction": 1}),
                "$.direction",
            ),
        ] {
            let rejected = runtime.run_tool("isolation.session", &bad_args);
            assert_eq!(rejected["error"]["code"], json!("validation_failed"), "{bad_args}");
            assert_eq!(rejected["evidence"]["inputPath"], json!(expected_path), "{bad_args}");
            assert_eq!(rejected["evidence"]["requestSubmitted"], json!(false), "{bad_args}");
            assert_eq!(rejected["evidence"]["dispatched"], json!(false), "{bad_args}");
            assert_eq!(rejected["evidence"]["verified"], json!(false), "{bad_args}");
        }
        #[cfg(windows)]
        {
            let idle = runtime.run_tool("isolation.session", &json!({}));
            assert_eq!(idle["data"]["managerStarted"], json!(false));
            assert_eq!(idle["data"]["isolatedInteractionImplemented"], json!(true));
            assert_eq!(idle["data"]["workerReady"], json!(false));
            assert_eq!(idle["data"]["verified"], json!(false));
        }
    }
}
