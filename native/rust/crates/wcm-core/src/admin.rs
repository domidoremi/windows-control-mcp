use std::fs;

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
    payload.insert("createdAtMs".to_string(), json!(now_ms()));
    payload.insert("path".to_string(), json!(path.display().to_string()));

    let encoded = serde_json::to_string_pretty(&payload)
        .map_err(|e| ("internal_error".to_string(), format!("encode admin request failed: {e}")))?;
    fs::write(&path, encoded)
        .map_err(|e| ("provider_unavailable".to_string(), format!("write admin request failed: {e}")))?;
    Ok(payload)
}
