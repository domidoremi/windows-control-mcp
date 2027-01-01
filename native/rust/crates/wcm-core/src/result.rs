use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::types::{EvidenceLevel, JsonObject, ToolDefinition};

static TRACE_COUNTER: AtomicU64 = AtomicU64::new(1);

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

pub fn trace_id() -> String {
    let seq = TRACE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let mut hasher = Sha256::new();
    hasher.update(nanos.to_le_bytes());
    hasher.update(pid.to_le_bytes());
    hasher.update(seq.to_le_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

pub fn success(
    tool: &ToolDefinition,
    started_at: i64,
    data: JsonObject,
    evidence: JsonObject,
) -> JsonObject {
    let mut out = JsonObject::new();
    out.insert("ok".to_string(), Value::Bool(true));
    out.insert(
        "capability".to_string(),
        Value::String(tool.capability.to_string()),
    );
    out.insert(
        "provider".to_string(),
        Value::String(tool.provider.to_string()),
    );
    out.insert(
        "durationMs".to_string(),
        Value::Number((now_ms().saturating_sub(started_at)).into()),
    );
    out.insert("traceId".to_string(), Value::String(trace_id()));
    out.insert("stalenessMs".to_string(), Value::Null);
    out.insert("warnings".to_string(), Value::Array(Vec::new()));
    out.insert("evidence".to_string(), Value::Object(evidence));
    out.insert("data".to_string(), Value::Object(data));
    out
}

pub fn failure(
    tool: &ToolDefinition,
    started_at: i64,
    code: &str,
    message: impl Into<String>,
    next_action: impl Into<String>,
    evidence: JsonObject,
    recoverable: bool,
) -> JsonObject {
    let mut err_obj = JsonObject::new();
    err_obj.insert("code".to_string(), Value::String(code.to_string()));
    err_obj.insert("message".to_string(), Value::String(message.into()));
    err_obj.insert(
        "capability".to_string(),
        Value::String(tool.capability.to_string()),
    );
    err_obj.insert(
        "provider".to_string(),
        Value::String(tool.provider.to_string()),
    );
    err_obj.insert("recoverable".to_string(), Value::Bool(recoverable));
    err_obj.insert("nextAction".to_string(), Value::String(next_action.into()));

    let mut out = JsonObject::new();
    out.insert("ok".to_string(), Value::Bool(false));
    out.insert(
        "capability".to_string(),
        Value::String(tool.capability.to_string()),
    );
    out.insert(
        "provider".to_string(),
        Value::String(tool.provider.to_string()),
    );
    out.insert(
        "durationMs".to_string(),
        Value::Number((now_ms().saturating_sub(started_at)).into()),
    );
    out.insert("traceId".to_string(), Value::String(trace_id()));
    out.insert("stalenessMs".to_string(), Value::Null);
    out.insert("warnings".to_string(), Value::Array(Vec::new()));
    out.insert("evidence".to_string(), Value::Object(evidence));
    out.insert("error".to_string(), Value::Object(err_obj));
    out
}

pub fn apply_evidence_level(
    result: JsonObject,
    level: Option<&str>,
    max_output_tokens: Option<&Value>,
) -> JsonObject {
    let normalized = EvidenceLevel::parse(level);
    let requested = normalize_max_output_tokens(max_output_tokens);
    let mut next = result;
    next.insert(
        "evidenceLevel".to_string(),
        Value::String(normalized.as_str().to_string()),
    );

    if normalized == EvidenceLevel::Debug {
        if !next.contains_key("summary") {
            let summary = summarize_data(next.get("data"));
            next.insert("summary".to_string(), Value::Object(summary));
        }
        let budget = output_budget(&next, normalized, requested);
        next.insert("outputBudget".to_string(), Value::Object(budget));
        return next;
    }

    let summary = summarize_data(next.get("data"));
    next.insert("summary".to_string(), Value::Object(summary));
    if normalized != EvidenceLevel::Standard {
        next.remove("data");
        let summarized_evidence = summarize_evidence(next.get("evidence"));
        next.insert("evidence".to_string(), Value::Object(summarized_evidence));
        if let Some(err_val) = next.get("error").cloned() {
            next.insert(
                "error".to_string(),
                Value::Object(summarize_error(Some(&err_val))),
            );
        }
    }

    let warning_count = next
        .get("warnings")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    next.insert("warningCount".to_string(), json!(warning_count));
    let budget = output_budget(&next, normalized, requested);
    next.insert("outputBudget".to_string(), Value::Object(budget));
    next
}

pub fn output_budget(
    result: &JsonObject,
    level: EvidenceLevel,
    requested: Option<u64>,
) -> JsonObject {
    let mut sections = [
        ("summary", "summaryBytes", 0),
        ("evidence", "evidenceBytes", 0),
        ("data", "dataBytes", 0),
        ("error", "errorBytes", 0),
        ("warnings", "warningBytes", 0),
    ];
    // Count the compact object's braces, separators and colons here. Serde handles
    // escaping and UTF-8, and each value is measured only once.
    let fields = result.iter().filter(|(key, _)| *key != "outputBudget");
    let mut payload_bytes = 2;
    for (index, (key, value)) in fields.enumerate() {
        let bytes = json_size(value);
        payload_bytes += usize::from(index > 0) + json_size(key) + 1 + bytes;
        if !value.is_null()
            && let Some((_, _, size)) = sections.iter_mut().find(|(field, _, _)| *field == key)
        {
            *size = bytes;
        }
    }
    let estimated_tokens = (payload_bytes as u64).div_ceil(4);

    let mut status = "not-requested";
    let mut recommended = level;
    let mut can_reduce = false;
    let mut minimum = false;
    if let Some(req) = requested {
        if estimated_tokens <= req {
            status = "within-budget";
        } else {
            status = "over-budget";
            match level {
                EvidenceLevel::Debug => {
                    recommended = EvidenceLevel::Standard;
                    can_reduce = true;
                }
                EvidenceLevel::Standard => {
                    recommended = EvidenceLevel::Summary;
                    can_reduce = true;
                }
                EvidenceLevel::Summary => {
                    recommended = EvidenceLevel::Summary;
                    minimum = true;
                }
            }
        }
    }

    let warning_count = result
        .get("warnings")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);

    let mut budget = JsonObject::new();
    budget.insert(
        "evidenceLevel".to_string(),
        Value::String(level.as_str().to_string()),
    );
    budget.insert("payloadBytes".to_string(), json!(payload_bytes));
    budget.insert("estimatedTokens".to_string(), json!(estimated_tokens));
    budget.insert(
        "estimateMethod".to_string(),
        Value::String("utf8-json-bytes-div-4".to_string()),
    );
    budget.insert(
        "dataIncluded".to_string(),
        Value::Bool(result.get("data").is_some_and(|v| !v.is_null())),
    );
    for (_, field, bytes) in sections {
        budget.insert(field.to_string(), json!(bytes));
    }
    budget.insert("warningCount".to_string(), json!(warning_count));
    budget.insert("status".to_string(), Value::String(status.to_string()));
    budget.insert(
        "recommendedEvidenceLevel".to_string(),
        Value::String(recommended.as_str().to_string()),
    );
    budget.insert("canReduceEvidenceLevel".to_string(), Value::Bool(can_reduce));
    budget.insert("minimumEvidenceLevelReached".to_string(), Value::Bool(minimum));
    if let Some(req) = requested {
        budget.insert("requestedMaxTokens".to_string(), json!(req));
    }
    budget
}

pub fn summarize_data(value: Option<&Value>) -> JsonObject {
    let Some(Value::Object(source)) = value else {
        return JsonObject::new();
    };
    let mut summary = JsonObject::new();
    for (key, field) in source {
        // A live document continuation cursor is usable only in direct read data.
        if key == "textNextOffset" { continue; }
        match field {
            Value::String(text) if key == "pngBase64" => {
                summary.insert("pngBase64Length".to_string(), json!(text.len()));
            }
            Value::String(text) => {
                // A saved PNG must remain addressable even when inline readback fails.
                let saved_png_path = key == "path"
                    && source.get("captureOutputCompleted") == Some(&Value::Bool(true));
                if text.len() <= 160 || saved_png_path {
                    summary.insert(key.clone(), Value::String(text.clone()));
                } else {
                    summary.insert(format!("{key}Length"), json!(text.len()));
                    let preview: String = text.chars().take(160).collect();
                    summary.insert(format!("{key}Preview"), Value::String(preview));
                }
            }
            Value::Bool(_) | Value::Number(_) | Value::Null => {
                summary.insert(key.clone(), field.clone());
            }
            // Keep the bounded impact suggestion usable as a schema-valid request field,
            // including inside a workflow's nested step receipt.
            Value::Array(items) if key == "nextInputValue"
                && source.get("nextInputPath").and_then(Value::as_str) == Some("expectedImpact")
                && items.len() == 1 && items[0].as_str().is_some_and(|s| s.len() <= 80) =>
            {
                summary.insert(key.clone(), field.clone());
            }
            Value::Array(items) => {
                summary.insert(format!("{key}Count"), json!(items.len()));
                let preview: Vec<Value> = items
                    .iter()
                    .filter_map(Value::as_str)
                    .take(8)
                    .map(|s| {
                        if s.len() > 80 {
                            Value::String(s.chars().take(80).collect())
                        } else {
                            Value::String(s.to_string())
                        }
                    })
                    .collect();
                if !preview.is_empty() {
                    summary.insert(format!("{key}Preview"), Value::Array(preview));
                }
            }
            Value::Object(_) => {
                summary.insert(key.clone(), Value::Object(summarize_data(Some(field))));
            }
        }
    }
    summary
}

pub fn summarize_evidence(value: Option<&Value>) -> JsonObject {
    summarize_data(value)
}

pub fn summarize_error(value: Option<&Value>) -> JsonObject {
    let Some(Value::Object(source)) = value else {
        return JsonObject::new();
    };
    let mut summary = JsonObject::new();
    for key in ["code", "capability", "provider", "message", "nextAction"] {
        if let Some(text) = source.get(key).and_then(Value::as_str) {
            if text.len() <= 160 {
                summary.insert(key.to_string(), Value::String(text.to_string()));
            } else {
                summary.insert(format!("{key}Length"), json!(text.len()));
                let preview: String = text.chars().take(160).collect();
                summary.insert(format!("{key}Preview"), Value::String(preview));
            }
        }
    }
    if let Some(recoverable) = source.get("recoverable").and_then(Value::as_bool) {
        summary.insert("recoverable".to_string(), Value::Bool(recoverable));
    }
    summary
}

fn normalize_max_output_tokens(value: Option<&Value>) -> Option<u64> {
    let val = value?;
    if let Some(u) = val.as_u64() {
        return (u > 0).then_some(u);
    }
    if let Some(i) = val.as_i64() {
        return (i > 0).then_some(i as u64);
    }
    if let Some(f) = val.as_f64()
        && f.is_finite()
        && f > 0.0
    {
        let floored = f.floor();
        if floored >= 1.0 && floored <= u64::MAX as f64 {
            return Some(floored as u64);
        }
    }
    None
}

struct ByteCounter(usize);

impl Write for ByteCounter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn json_size(value: &impl serde::Serialize) -> usize {
    let mut counter = ByteCounter(0);
    serde_json::to_writer(&mut counter, value).map_or(0, |()| counter.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_summaries_keep_encoded_length_without_inline_pixels() {
        for length in [96, 160, 256] {
            let image = json!({"pngBase64": "A".repeat(length), "captureRoute": "dom"});
            let metadata = json!({"pngBase64Length": length, "captureRoute": "dom"});
            let result = json!({
                "data": {"workerResult": image},
                "evidence": {"screenshotResult": {"data": image}},
            });
            for level in [None, Some("standard"), Some("debug")] {
                let output = apply_evidence_level(result.as_object().unwrap().clone(), level, None);
                assert_eq!(output["summary"]["workerResult"], metadata);
                if level.is_none() {
                    assert!(!output.contains_key("data"));
                    assert_eq!(output["evidence"]["screenshotResult"]["data"], metadata);
                } else {
                    assert_eq!(output["data"], result["data"]);
                }
            }
        }
    }

    #[test]
    fn summary_keeps_saved_png_paths_but_still_limits_other_strings() {
        for path in [
            format!(r"C:\{}\shot.png", "x".repeat(170)),
            format!(r"C:\{}\截图.png", "目录".repeat(28)),
        ] {
            let capture = json!({
                "path": path, "captureOutputCompleted": true, "pngBase64": "A".repeat(512)
            });
            let result = json!({
                "data": capture,
                "evidence": {
                    "screenshotResult": {"data": capture},
                    "failedRead": {"path": path, "captureOutputCompleted": true, "pngReadCompleted": false},
                    "failedWrite": {"path": path, "captureOutputCompleted": false},
                    "other": {"path": path}
                }
            });
            let view =
                apply_evidence_level(result.as_object().unwrap().clone(), None, Some(&json!(1)));
            assert!(!view.contains_key("data"));
            assert_eq!(view["summary"]["path"], path);
            assert_eq!(view["evidence"]["screenshotResult"]["data"]["path"], path);
            assert_eq!(view["evidence"]["failedRead"]["path"], path);
            assert_eq!(view["summary"]["pngBase64Length"], 512);
            assert!(view["summary"].get("pngBase64").is_none());
            for key in ["failedWrite", "other"] {
                assert!(view["evidence"][key].get("path").is_none());
                assert_eq!(view["evidence"][key]["pathLength"], path.len());
            }
            assert_eq!(view["outputBudget"]["status"], "over-budget");
            assert_eq!(
                view["outputBudget"]["summaryBytes"],
                serde_json::to_vec(&view["summary"]).unwrap().len()
            );
        }
    }

    #[test]
    fn output_budget_matches_compact_json_without_counting_itself() {
        let mut result = json!({
            "trace\n\"标识": "a\\b\t🚀",
            "summary": {"count": 2},
            "evidence": {"outputBudget": {"nested": true}},
            "data": ["截图".repeat(8192), null, 0.25, -1],
            "error": {"code": "timeout", "recoverable": true},
            "warnings": ["line\nbreak", "\"quoted\""],
        });
        let expected = serde_json::to_vec(&result).unwrap().len();
        let tokens = (expected as u64).div_ceil(4);
        result["outputBudget"] = json!({"payloadBytes": 999});
        let result = result.as_object().unwrap();
        let budget = output_budget(result, EvidenceLevel::Standard, Some(tokens));
        assert_eq!(budget["payloadBytes"], expected);
        assert_eq!(budget["estimatedTokens"], tokens);
        assert_eq!(budget["status"], "within-budget");
        assert_eq!(budget["warningCount"], 2);
        for (field, size) in [
            ("summary", "summaryBytes"),
            ("evidence", "evidenceBytes"),
            ("data", "dataBytes"),
            ("error", "errorBytes"),
            ("warnings", "warningBytes"),
        ] {
            assert_eq!(
                budget[size],
                serde_json::to_vec(&result[field]).unwrap().len()
            );
        }
        let smaller = output_budget(result, EvidenceLevel::Standard, Some(tokens - 1));
        assert_eq!(smaller["status"], "over-budget");
    }

    #[test]
    fn output_budget_counts_empty_objects_and_nulls_without_section_bytes() {
        for (result, expected) in [
            (json!({}), 2),
            (json!({"outputBudget": {}}), 2),
            (json!({"data": null, "outputBudget": {}}), r#"{"data":null}"#.len()),
        ] {
            let budget = output_budget(result.as_object().unwrap(), EvidenceLevel::Summary, None);
            assert_eq!(budget["payloadBytes"], expected);
            assert_eq!(budget["dataIncluded"], false);
            assert_eq!(budget["dataBytes"], 0);
            assert_eq!(budget["summaryBytes"], 0);
        }
    }
}
