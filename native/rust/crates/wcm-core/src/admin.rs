use std::fs;

use serde_json::{Value, json};

use crate::audit::runtime_dir;
use crate::result::{now_ms, trace_id};
use crate::types::{JsonObject, RuntimeEnv};

pub fn create_admin_request(
    env: &RuntimeEnv,
    args: &JsonObject,
) -> Result<JsonObject, (String, String)> {
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if action.is_empty() {
        return Err((
            "validation_failed".to_string(),
            "admin.request requires a non-empty action.".to_string(),
        ));
    }
    let reason = args
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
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
    payload.insert("createdAtMs".to_string(), json!(now_ms()));
    payload.insert("path".to_string(), json!(path.display().to_string()));

    let encoded = serde_json::to_string_pretty(&payload)
        .map_err(|e| ("internal_error".to_string(), format!("encode admin request failed: {e}")))?;
    fs::write(&path, encoded)
        .map_err(|e| ("provider_unavailable".to_string(), format!("write admin request failed: {e}")))?;
    Ok(payload)
}
