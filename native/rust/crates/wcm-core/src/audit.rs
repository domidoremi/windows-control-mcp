use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::result::{now_ms, trace_id};
use crate::types::{JsonObject, RuntimeEnv};

pub fn runtime_dir(env: &RuntimeEnv) -> PathBuf {
    if let Some(dir) = env.get("WINDOWS_CONTROL_MCP_RUNTIME_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    std::env::temp_dir().join("windows-control-mcp")
}

pub fn audit_log_path(env: &RuntimeEnv) -> PathBuf {
    runtime_dir(env).join("audit.jsonl")
}

pub fn write_audit_record(env: &RuntimeEnv, mut record: JsonObject) -> Result<JsonObject, String> {
    let path = audit_log_path(env);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create audit dir failed: {e}"))?;
    }
    let audit_id = format!("aud_{}", trace_id());
    record.insert("auditId".to_string(), json!(audit_id));
    record.insert("timestampMs".to_string(), json!(now_ms()));
    if !record.contains_key("outcome") {
        record.insert("outcome".to_string(), json!("success"));
    }

    let line = serde_json::to_string(&record).map_err(|e| format!("serialize audit failed: {e}"))?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("open audit log failed: {e}"))?;
    writeln!(file, "{line}").map_err(|e| format!("write audit log failed: {e}"))?;
    Ok(record)
}

pub fn query_audit_records(env: &RuntimeEnv, args: &JsonObject) -> JsonObject {
    let path = audit_log_path(env);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(10)
        .clamp(1, 50) as usize;
    let max_scan = args
        .get("maxScan")
        .and_then(Value::as_u64)
        .unwrap_or(200)
        .clamp(1, 1000) as usize;
    let include_summary = args
        .get("includeSummary")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let filter_audit_id = args.get("auditId").and_then(Value::as_str);
    let filter_plan_id = args.get("planId").and_then(Value::as_str);
    let filter_idemp = args.get("idempotencyKey").and_then(Value::as_str);
    let filter_source = args.get("sourceAuditId").and_then(Value::as_str);
    let filter_patch_source = args.get("recoveryPatchSourceAuditId").and_then(Value::as_str);
    let filter_action = args.get("action").and_then(Value::as_str);
    let filter_outcome = args.get("outcome").and_then(Value::as_str);

    let mut matched: Vec<Value> = Vec::new();
    let mut scanned = 0usize;

    if let Ok(file) = fs::File::open(&path) {
        let lines: Vec<String> = BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .collect();
        for line in lines.into_iter().rev() {
            if scanned >= max_scan || matched.len() >= limit {
                break;
            }
            scanned += 1;
            let Ok(Value::Object(mut rec)) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(id) = filter_audit_id
                && rec.get("auditId").and_then(Value::as_str) != Some(id)
            {
                continue;
            }
            if let Some(pid) = filter_plan_id
                && rec.get("planId").and_then(Value::as_str) != Some(pid)
            {
                continue;
            }
            if let Some(ik) = filter_idemp
                && rec.get("idempotencyKey").and_then(Value::as_str) != Some(ik)
            {
                continue;
            }
            if let Some(src) = filter_source
                && rec.get("sourceAuditId").and_then(Value::as_str) != Some(src)
            {
                continue;
            }
            if let Some(psrc) = filter_patch_source
                && rec.get("recoveryPatchSourceAuditId").and_then(Value::as_str) != Some(psrc)
            {
                continue;
            }
            if let Some(act) = filter_action
                && rec.get("action").and_then(Value::as_str) != Some(act)
            {
                continue;
            }
            if let Some(out) = filter_outcome
                && rec.get("outcome").and_then(Value::as_str) != Some(out)
            {
                continue;
            }
            if !include_summary {
                rec.remove("summary");
            }
            matched.push(Value::Object(rec));
        }
    }

    let mut data = JsonObject::new();
    data.insert("count".to_string(), json!(matched.len()));
    data.insert("scanned".to_string(), json!(scanned));
    data.insert("records".to_string(), Value::Array(matched));
    data
}
