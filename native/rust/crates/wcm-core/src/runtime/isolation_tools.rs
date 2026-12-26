use serde_json::{Value, json};

use crate::audit::write_audit_record;
use crate::result::success;
use crate::types::{JsonObject, ToolDefinition};

use super::Runtime;

pub(super) fn replay_warning(receipt: &JsonObject) -> Option<&'static str> {
    // Only this request's progress matters. lastOperation and ttlCleanup may describe other work.
    // A missing manager or worker reply has dispatched=null, not a negative acknowledgement.
    let possible_effect = matches!(receipt.get("dispatched"), Some(Value::Bool(true) | Value::Null))
        || receipt.get("partialDispatchPossible") == Some(&Value::Bool(true))
        || receipt.get("minimizedWakeApplied") == Some(&Value::Bool(true));
    if !possible_effect {
        return None;
    }
    Some(if receipt.get("action").and_then(Value::as_str) == Some("close") {
        "Do not replay automatically. Inspect sessionId and match requestId to lastOperation. Retry close explicitly only if cleanupPending is true."
    } else {
        "Do not replay automatically. Match requestId to lastOperation on inspect(sessionId), or to expiredRequestReceipts on inspect without sessionId."
    })
}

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
                if err.payload.get("requestExpiredBeforeExecution") == Some(&Value::Bool(true)) {
                    "Request expired before execution. Inspect without sessionId and check expiredRequestReceipts by requestId."
                } else {
                    "Check the inputs and inspect the sessionId. Start the explicitly gated owned worker before capture, find or interact."
                },
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::RuntimeEnv;

    #[cfg(windows)]
    #[test]
    fn isolation_session_distinguishes_a_lost_reply_from_confirmed_queue_expiry() {
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION".into(), "1".into());
        let mut runtime = Runtime::new(env);
        runtime.isolated_sessions = crate::providers::isolated_desktop::IsolationSessions::drop_then_expire_for_test();
        let args = json!({"action":"interact", "sessionId":"fixture", "windowHandleHash":"0123456789abcdef"});
        let lost = runtime.run_tool("isolation.session", &args);
        let expired = runtime.run_tool("isolation.session", &args);
        assert_eq!(lost["error"]["code"], "provider_unavailable");
        assert_eq!(expired["error"]["code"], "timeout");
        assert_ne!(lost["evidence"]["requestId"], expired["evidence"]["requestId"]);
        for level in ["summary", "standard"] {
            for (raw, known) in [(&lost, false), (&expired, true)] {
                let res = crate::result::apply_evidence_level(raw.clone(), Some(level), None);
                let ev = &res["evidence"];
                assert_eq!(ev["requestId"], raw["evidence"]["requestId"]);
                assert_eq!(ev["sessionId"], "fixture");
                assert_eq!(ev["requestSubmitted"], true);
                assert_eq!(ev["requestCompleted"], known);
                assert_eq!(ev["requestExpiredBeforeExecution"], json!(known.then_some(true)));
                assert_eq!(ev["dispatched"], json!(known.then_some(false)));
                assert_eq!(res["error"]["recoverable"], known, "{level}");
                let next = res["error"]["nextAction"].as_str().unwrap();
                assert!(next.contains("requestId"));
                if !known {
                    assert!(next.contains("Do not replay") && next.contains("lastOperation"));
                }
            }
        }
    }

    #[test]
    fn isolation_recovery_uses_current_dispatch_not_previous_work_or_timeout_code() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("isolation.session").unwrap();
        for (payload, recoverable) in [
            (json!({"action":"launch", "requestSubmitted":true, "requestCompleted":false, "dispatched":null}), false),
            (json!({"action":"launch", "dispatched":true, "processResumeAcknowledged":true}), false),
            (json!({"action":"interact", "requestCompleted":true, "workerRequestCompleted":false, "dispatched":null}), false),
            (json!({"action":"startWorker", "partialDispatchPossible":true}), false),
            (json!({"action":"capture", "dispatched":false, "minimizedWakeApplied":true}), false),
            (json!({"action":"close", "dispatched":null, "cleanupPending":true}), false),
            (json!({"action":"capture", "requestSubmitted":false, "dispatched":false}), true),
            (json!({"action":"launch", "dispatched":false, "lastOperation":{"dispatched":true},
                "ttlCleanup":{"dispatched":true}}), true),
        ] {
            let err = crate::providers::ProviderError::new("timeout", "fixture", payload.as_object().unwrap().clone());
            let response = runtime.windows_provider_failure(&tool, crate::result::now_ms(), &err, "Inspect inputs.");
            let response = crate::result::apply_evidence_level(response, Some("summary"), None);
            assert_eq!(response["error"]["recoverable"], recoverable, "{payload}");
            let next = response["error"]["nextAction"].as_str().unwrap();
            assert_eq!(next.contains("Do not replay"), !recoverable);
            assert_eq!(next.contains("cleanupPending"), payload["action"] == "close");
            assert_eq!(response["evidence"].get("dispatched"), payload.get("dispatched"));
        }
    }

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
