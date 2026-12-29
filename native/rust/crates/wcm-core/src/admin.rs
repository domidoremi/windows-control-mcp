use std::fs;
use std::io::{self, Write};
use std::path::Path;

use serde_json::{Value, json};

use crate::audit::runtime_dir;
use crate::result::{now_ms, trace_id};
use crate::types::{JsonObject, RuntimeEnv};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedAdminArgs {
    pub action: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminValidationError {
    pub input_path: String,
    pub message: String,
}

pub fn validate_admin_request_args(
    args: &JsonObject,
) -> Result<ValidatedAdminArgs, AdminValidationError> {
    let action = match args.get("action") {
        Some(Value::String(raw)) if !raw.trim().is_empty() => raw.trim().to_string(),
        _ => {
            return Err(AdminValidationError {
                input_path: "$.action".to_string(),
                message: "admin.request requires a non-empty action.".to_string(),
            });
        }
    };
    let reason = match args.get("reason") {
        None => String::new(),
        Some(Value::String(raw)) => raw.trim().to_string(),
        Some(_) => {
            return Err(AdminValidationError {
                input_path: "$.reason".to_string(),
                message: "admin.request.reason must be a string.".to_string(),
            });
        }
    };
    if let Some(ack) = args.get("acknowledgeIntrusive")
        && !ack.is_boolean()
    {
        return Err(AdminValidationError {
            input_path: "$.acknowledgeIntrusive".to_string(),
            message: "admin.request.acknowledgeIntrusive must be a boolean.".to_string(),
        });
    }
    if let Some(impacts_val) = args.get("expectedImpact") {
        let Some(items) = impacts_val.as_array() else {
            return Err(AdminValidationError {
                input_path: "$.expectedImpact".to_string(),
                message: "admin.request.expectedImpact must be an array of strings.".to_string(),
            });
        };
        for (idx, item) in items.iter().enumerate() {
            if !item.is_string() {
                return Err(AdminValidationError {
                    input_path: format!("$.expectedImpact[{idx}]"),
                    message: "admin.request.expectedImpact items must be strings.".to_string(),
                });
            }
        }
    }
    Ok(ValidatedAdminArgs { action, reason })
}

pub fn create_admin_request(
    env: &RuntimeEnv,
    args: &JsonObject,
) -> Result<JsonObject, (String, String)> {
    let ValidatedAdminArgs { action, reason } = validate_admin_request_args(args)
        .map_err(|err| ("validation_failed".to_string(), err.message))?;
    let request_id = format!("adm_{}", trace_id());
    let dir = runtime_dir(env).join("admin-requests");
    fs::create_dir_all(&dir)
        .map_err(|e| ("provider_unavailable".to_string(), format!("create admin-requests dir failed: {e}")))?;
    let path = dir.join(format!("{request_id}.json"));

    let mut payload = JsonObject::new();
    payload.insert("requestId".to_string(), json!(request_id));
    payload.insert("status".to_string(), json!("pending-user-approval"));
    payload.insert("elevated".to_string(), json!(false));
    payload.insert("action".to_string(), json!(action));
    payload.insert("reason".to_string(), json!(reason));
    if let Some(impacts) = args.get("expectedImpact") {
        payload.insert("expectedImpact".to_string(), impacts.clone());
    }
    payload.insert("createdAtMs".to_string(), json!(now_ms()));
    payload.insert("path".to_string(), json!(path.display().to_string()));

    let encoded = serde_json::to_string_pretty(&payload)
        .map_err(|e| ("internal_error".to_string(), format!("encode admin request failed: {e}")))?;
    publish_request(&path, encoded.as_bytes())
        .map_err(|e| ("provider_unavailable".to_string(), format!("write admin request failed: {e}")))?;
    Ok(payload)
}

fn publish_request(path: &Path, encoded: &[u8]) -> io::Result<()> {
    // Reserve this request ID while writing. Readers only consume complete .json files.
    let pending = path.with_extension("tmp");
    let mut file = fs::File::create_new(&pending)?;
    let written = file.write_all(encoded).and_then(|()| file.sync_all());
    drop(file);
    let published = written.and_then(|()| {
        if path.try_exists()? {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        fs::rename(&pending, path)
    });
    if let Err(err) = published {
        if let Err(cleanup) = fs::remove_file(&pending)
            && cleanup.kind() != io::ErrorKind::NotFound
        {
            return Err(io::Error::new(err.kind(), format!("{err}; remove pending request: {cleanup}")));
        }
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Runtime, apply_evidence_level};

    struct TestAdminDirectory(std::path::PathBuf);

    impl TestAdminDirectory {
        fn new() -> Self {
            let path = std::env::current_dir()
                .expect("test cwd")
                .join(format!(".tmp-wcm-rust-test-admin-{}", trace_id()));
            fs::create_dir(&path).expect("create test admin directory");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestAdminDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn publication_preserves_existing_and_in_progress_requests() {
        let dir = TestAdminDirectory::new();
        let path = dir.path().join("request.json");
        let pending = path.with_extension("tmp");
        fs::write(&pending, b"writing").unwrap();
        assert_eq!(publish_request(&path, b"other").unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&pending).unwrap(), b"writing");
        assert!(!path.exists());
        fs::remove_file(&pending).unwrap();
        publish_request(&path, b"first").unwrap();
        assert_eq!(publish_request(&path, b"second").unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"first");
        assert!(!pending.exists());
    }

    #[test]
    fn request_and_audit_failures_have_distinct_receipts() {
        let dir = TestAdminDirectory::new();
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_ADMIN_REQUEST".into(), "1".into());
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(),
            dir.path().display().to_string(),
        );
        let runtime = Runtime::new(env);
        let args = json!({
            "action": "restart-service", "reason": "fixture", "acknowledgeIntrusive": true
        });
        let requests = dir.path().join("admin-requests");
        fs::write(&requests, b"occupied").unwrap();
        let failed = runtime.run_tool("admin.request", &args);
        assert_eq!(failed["ok"], false);
        assert_eq!(failed["evidence"]["requestCreated"], false);
        assert_eq!(failed["evidence"]["elevated"], false);
        assert!(!dir.path().join("audit.jsonl").exists());
        fs::remove_file(&requests).unwrap();
        fs::create_dir(dir.path().join("audit.jsonl")).unwrap();
        let created = runtime.run_tool("admin.request", &args);
        assert_eq!(created["ok"], true);
        assert_eq!(created["evidence"]["requestCreated"], true);
        assert_eq!(created["evidence"]["requestId"], created["data"]["requestId"]);
        assert_eq!(created["evidence"]["auditRecorded"], false);
        assert!(created["evidence"].get("auditId").is_none());
        assert_eq!(fs::read_dir(requests).unwrap().count(), 1);
    }

    #[test]
    fn pending_request_keeps_declared_impact_out_of_audit_and_links_workflow_receipt() {
        let dir = TestAdminDirectory::new();
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(),
            dir.path().display().to_string(),
        );
        let runtime = Runtime::new(env.clone());
        let impacts = json!(["serviceInterruption", "未保存的内容"]);
        let args = json!({
            "idempotencyKey": "pending-request",
            "steps": [
                {"tool": "health"},
                {"tool": "admin.request", "arguments": {
                    "action": "restart-service", "reason": "fixture", "expectedImpact": impacts
                }}
            ]
        });
        let result = runtime.run_tool("workflow.run", &args);
        assert_eq!(result["ok"], true, "{result:?}");
        let replay = apply_evidence_level(runtime.run_tool("workflow.run", &args), None, None);
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".into(), "1".into());
        let recovered = Runtime::new(env).run_tool(
            "audit.query",
            &json!({"idempotencyKey": "pending-request", "includeSummary": true}),
        );
        let files: Vec<_> = fs::read_dir(dir.path().join("admin-requests"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        let request: Value = serde_json::from_slice(&fs::read(&files[0]).unwrap()).unwrap();
        let audit = fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();

        assert_eq!(files.len(), 1);
        assert_eq!(request["expectedImpact"], impacts);
        assert_eq!(request["status"], "pending-user-approval");
        assert_eq!(request["elevated"], false);
        assert!(!audit.contains("serviceInterruption"));
        assert!(audit.contains(request["requestId"].as_str().unwrap()));
        let summary = apply_evidence_level(result, Some("summary"), None);
        assert_eq!(summary["summary"]["adminRequestIds"], json!({"1": request["requestId"]}));
        assert_eq!(summary["evidence"]["auditRecorded"], true);
        assert_eq!(recovered["data"]["count"], 1);
        let record = &recovered["data"]["records"][0];
        assert_eq!(record["auditId"], summary["evidence"]["auditId"]);
        assert_eq!(record["summary"], json!({"adminRequestIds": {"1": request["requestId"]}}));
        assert_eq!(replay["summary"]["adminRequestIds"], summary["summary"]["adminRequestIds"]);
        assert_eq!(replay["summary"]["replayed"], true);
        assert_eq!(replay["evidence"]["stepsRun"], 0);
        assert!(replay["evidence"].get("stepReceipts").is_none());
        let receipt = &summary["evidence"]["stepReceipts"]["1"]["result"]["evidence"];
        assert_eq!(receipt["requestCreated"], true);
        assert_eq!(receipt["requestId"], request["requestId"]);
        assert_eq!(receipt["status"], request["status"]);
        assert_eq!(receipt["elevated"], false);
        assert_eq!(receipt["auditRecorded"], true);
        assert!(receipt.get("expectedImpact").is_none());
    }

    #[test]
    fn failed_workflow_retains_only_published_request_ids_even_when_audit_is_unavailable() {
        for writable in [true, false] {
            let dir = TestAdminDirectory::new();
            if !writable {
                fs::create_dir(dir.path().join("audit.jsonl")).unwrap();
            }
            let mut env = RuntimeEnv::new();
            env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
            env.insert(
                "WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(),
                dir.path().display().to_string(),
            );
            env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".into(), "1".into());
            let request = json!({"tool": "admin.request", "arguments": {"action": "fixture"}});
            let result = Runtime::new(env.clone()).run_tool("workflow.run", &json!({
                "idempotencyKey": "partial",
                "steps": [
                    request, {"tool": "health"}, request,
                    {"tool": "target.preview", "arguments": {"targetId": "missing-fixture"}},
                    request
                ]
            }));
            let runtime = Runtime::new(env);
            let query = json!({"idempotencyKey": "partial", "outcome": "failure"});
            let without_summary = runtime.run_tool("audit.query", &query);
            let mut with_summary = query;
            with_summary["includeSummary"] = json!(true);
            let recovered = runtime.run_tool("audit.query", &with_summary);
            let files = fs::read_dir(dir.path().join("admin-requests"))
                .unwrap()
                .count();

            assert_eq!(files, 2);
            let summary = apply_evidence_level(result, None, None);
            let evidence = &summary["evidence"];
            assert_eq!(summary["ok"], false);
            assert_eq!(evidence["failedStepIndex"], 3);
            assert_eq!(evidence["auditRecorded"], writable);
            let steps = &evidence["stepReceipts"];
            let ids = json!({
                "0": steps["0"]["result"]["evidence"]["requestId"],
                "2": steps["2"]["result"]["evidence"]["requestId"]
            });
            assert_ne!(ids["0"], ids["2"]);
            assert_eq!(evidence["adminRequestIds"], ids);
            if writable {
                assert_eq!(without_summary["data"]["count"], 1);
                assert!(without_summary["data"]["records"][0].get("summary").is_none());
                assert_eq!(recovered["data"]["count"], 1);
                let record = &recovered["data"]["records"][0];
                assert_eq!(record["auditId"], evidence["auditId"]);
                assert_eq!(record["summary"], json!({
                    "adminRequestIds": ids,
                    "failedStepIndex": 3,
                    "failedStep": "target.preview",
                    "sideEffectObserved": true
                }));
            } else {
                assert!(evidence.get("auditId").is_none());
                assert_eq!(recovered["ok"], false);
            }
        }
    }
}
