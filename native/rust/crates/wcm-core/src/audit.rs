use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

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

fn is_sensitive_key(key: &str) -> bool {
    let normalized: String = key
        .chars()
        .filter(|c| *c != '_' && *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    matches!(
        normalized.as_str(),
        "authorization"
            | "bearer"
            | "cookie"
            | "setcookie"
            | "password"
            | "passwd"
            | "secret"
            | "clientsecret"
            | "token"
            | "accesstoken"
            | "refreshtoken"
            | "apikey"
            | "privatekey"
            | "credential"
            | "credentials"
    )
}

pub fn redact_sensitive_value(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = JsonObject::new();
            for (k, v) in map {
                if is_sensitive_key(&k) {
                    out.insert(k, json!("[REDACTED]"));
                } else {
                    out.insert(k, redact_sensitive_value(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(redact_sensitive_value).collect()),
        other => other,
    }
}

// Windows locks also affect reads. Coordinate both sides without letting a busy
// log stall the stdio server indefinitely.
fn lock_audit(try_lock: impl Fn() -> Result<(), fs::TryLockError>) -> io::Result<()> {
    let started = Instant::now();
    loop {
        match try_lock() {
            Err(fs::TryLockError::WouldBlock) if started.elapsed() < Duration::from_millis(250) => {
                std::thread::sleep(Duration::from_millis(5));
            }
            result => return result.map_err(Into::into),
        }
    }
}

fn append_audit_line(mut file: fs::File, mut line: Vec<u8>) -> io::Result<()> {
    // Hold the same lock across the tail check and append, including short writes.
    lock_audit(|| file.try_lock())?;
    if file.seek(SeekFrom::End(0))? > 0 {
        file.seek(SeekFrom::End(-1))?;
        let mut last = [0];
        file.read_exact(&mut last)?;
        if last[0] != b'\n' {
            line.insert(0, b'\n');
        }
    }
    line.push(b'\n');
    file.write_all(&line)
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
    let sanitized = match redact_sensitive_value(Value::Object(record)) {
        Value::Object(obj) => obj,
        _ => JsonObject::new(),
    };

    let line = serde_json::to_vec(&sanitized).map_err(|e| format!("serialize audit failed: {e}"))?;
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("open audit log failed: {e}"))?;
    append_audit_line(file, line).map_err(|e| format!("write audit log failed: {e}"))?;
    Ok(sanitized)
}

#[derive(Debug)]
pub(crate) enum AuditQueryError {
    InvalidInput(&'static str, String),
    Read(io::ErrorKind),
}

fn parse_optional_audit_string<'a>(
    args: &'a JsonObject,
    key: &str,
    input_path: &'static str,
) -> Result<Option<&'a str>, AuditQueryError> {
    match args.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(AuditQueryError::InvalidInput(
            input_path,
            format!("audit.query.{key} must be a string."),
        )),
    }
}

fn parse_audit_since(args: &JsonObject) -> Result<Option<i128>, AuditQueryError> {
    let Some(since) = parse_optional_audit_string(args, "since", "$.since")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    OffsetDateTime::parse(since, &Rfc3339)
        .map(|date| Some(date.unix_timestamp_nanos()))
        .map_err(|_| {
            AuditQueryError::InvalidInput(
                "$.since",
                "audit.query.since must be an RFC 3339 timestamp with a UTC offset.".to_string(),
            )
        })
}

pub(crate) fn query_audit_records_checked(
    env: &RuntimeEnv,
    args: &JsonObject,
) -> Result<JsonObject, AuditQueryError> {
    let limit = match args.get("limit") {
        None => 10usize,
        Some(val) => {
            let Some(parsed) = crate::plan::integral_json_i64(val, 1..=50) else {
                return Err(AuditQueryError::InvalidInput(
                    "$.limit",
                    "audit.query.limit must be an integer between 1 and 50.".to_string(),
                ));
            };
            parsed as usize
        }
    };
    let max_scan = match args.get("maxScan") {
        None => 200usize,
        Some(val) => {
            let Some(parsed) = crate::plan::integral_json_i64(val, 1..=1000) else {
                return Err(AuditQueryError::InvalidInput(
                    "$.maxScan",
                    "audit.query.maxScan must be an integer between 1 and 1000.".to_string(),
                ));
            };
            parsed as usize
        }
    };
    let include_summary = match args.get("includeSummary") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => {
            return Err(AuditQueryError::InvalidInput(
                "$.includeSummary",
                "audit.query.includeSummary must be a boolean.".to_string(),
            ));
        }
    };
    let filter_audit_id = parse_optional_audit_string(args, "auditId", "$.auditId")?;
    let filter_plan_id = parse_optional_audit_string(args, "planId", "$.planId")?;
    let filter_idemp = parse_optional_audit_string(args, "idempotencyKey", "$.idempotencyKey")?;
    let filter_source = parse_optional_audit_string(args, "sourceAuditId", "$.sourceAuditId")?;
    let filter_patch_source = parse_optional_audit_string(
        args,
        "recoveryPatchSourceAuditId",
        "$.recoveryPatchSourceAuditId",
    )?;
    let filter_action = parse_optional_audit_string(args, "action", "$.action")?;
    let since_ns = parse_audit_since(args)?;
    let filter_outcome = match args.get("outcome") {
        None => None,
        Some(Value::String(s)) if matches!(s.as_str(), "success" | "failure") => Some(s.as_str()),
        Some(_) => {
            return Err(AuditQueryError::InvalidInput(
                "$.outcome",
                "audit.query.outcome must be success or failure.".to_string(),
            ));
        }
    };
    query_audit_records_filtered(
        env,
        limit,
        max_scan,
        include_summary,
        filter_audit_id,
        filter_plan_id,
        filter_idemp,
        filter_source,
        filter_patch_source,
        filter_action,
        filter_outcome,
        since_ns,
    )
    .map_err(|err| AuditQueryError::Read(err.kind()))
}

pub fn query_audit_records(env: &RuntimeEnv, args: &JsonObject) -> JsonObject {
    // This infallible entry point must not broaden a malformed time filter to all records.
    let Ok(since_ns) = parse_audit_since(args) else {
        return audit_query_result(Vec::new(), 0);
    };
    let limit = args
        .get("limit")
        .and_then(|v| crate::plan::integral_json_i64(v, 1..=50))
        .unwrap_or(10)
        .clamp(1, 50) as usize;
    let max_scan = args
        .get("maxScan")
        .and_then(|v| crate::plan::integral_json_i64(v, 1..=1000))
        .unwrap_or(200)
        .clamp(1, 1000) as usize;
    let include_summary = args
        .get("includeSummary")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    query_audit_records_filtered(
        env,
        limit,
        max_scan,
        include_summary,
        args.get("auditId").and_then(Value::as_str),
        args.get("planId").and_then(Value::as_str),
        args.get("idempotencyKey").and_then(Value::as_str),
        args.get("sourceAuditId").and_then(Value::as_str),
        args.get("recoveryPatchSourceAuditId").and_then(Value::as_str),
        args.get("action").and_then(Value::as_str),
        args.get("outcome").and_then(Value::as_str),
        since_ns,
    )
    .unwrap_or_else(|_| audit_query_result(Vec::new(), 0))
}

const AUDIT_BLOCK_BYTES: usize = 8192;

fn read_audit_tail(mut reader: impl Read + Seek, max_scan: usize) -> io::Result<Vec<Vec<u8>>> {
    // Fix the end offset once so concurrent appends belong to the next query.
    let end = reader.seek(SeekFrom::End(0))?;
    let mut offset = end;
    let mut block = [0; AUDIT_BLOCK_BYTES];
    let mut lines = Vec::new();
    let mut line = Vec::new();
    while offset > 0 {
        let len = offset.min(block.len() as u64) as usize;
        offset -= len as u64;
        reader.seek(SeekFrom::Start(offset))?;
        reader.read_exact(&mut block[..len])?;
        for (i, &byte) in block[..len].iter().enumerate().rev() {
            if byte != b'\n' {
                line.push(byte);
            } else if offset + i as u64 + 1 != end {
                // A final LF terminates the last record; other empty lines count as scan slots.
                line.reverse();
                lines.push(std::mem::take(&mut line));
                if lines.len() == max_scan {
                    return Ok(lines);
                }
            }
        }
    }
    if end > 0 {
        line.reverse();
        lines.push(line);
    }
    Ok(lines)
}

#[allow(clippy::too_many_arguments)]
fn query_audit_records_filtered(
    env: &RuntimeEnv,
    limit: usize,
    max_scan: usize,
    include_summary: bool,
    filter_audit_id: Option<&str>,
    filter_plan_id: Option<&str>,
    filter_idemp: Option<&str>,
    filter_source: Option<&str>,
    filter_patch_source: Option<&str>,
    filter_action: Option<&str>,
    filter_outcome: Option<&str>,
    since_ns: Option<i128>,
) -> io::Result<JsonObject> {
    let file = match fs::File::open(audit_log_path(env)) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(audit_query_result(Vec::new(), 0));
        }
        Err(err) => return Err(err),
    };
    let mut matched: Vec<Value> = Vec::new();
    let mut scanned = 0usize;
    lock_audit(|| file.try_lock_shared())?;
    for line in read_audit_tail(file, max_scan)? {
        if matched.len() >= limit {
            break;
        }
        scanned += 1;
        let Ok(Value::Object(mut rec)) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if let Some(since) = since_ns {
            let Some(ms) = rec.get("timestampMs").and_then(Value::as_i64) else {
                continue;
            };
            if i128::from(ms) * 1_000_000 < since {
                continue;
            }
        }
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

    Ok(audit_query_result(matched, scanned))
}

fn audit_query_result(matched: Vec<Value>, scanned: usize) -> JsonObject {
    let mut data = JsonObject::new();
    data.insert("count".to_string(), json!(matched.len()));
    data.insert("scanned".to_string(), json!(scanned));
    data.insert("records".to_string(), Value::Array(matched));
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TailOnly(io::Cursor<Vec<u8>>);

    impl Seek for TailOnly {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.0.seek(pos)
        }
    }

    impl Read for TailOnly {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0.position() < AUDIT_BLOCK_BYTES as u64 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            self.0.read(buf)
        }
    }

    #[test]
    fn audit_tail_skips_old_blocks_and_propagates_errors_in_required_blocks() {
        let mut log = vec![b'x'; 2 * AUDIT_BLOCK_BYTES - 4];
        log.extend_from_slice(b"\n{}\n");
        let mut reader = TailOnly(io::Cursor::new(log));
        assert_eq!(read_audit_tail(&mut reader, 1).unwrap(), [b"{}".to_vec()]);
        let err = read_audit_tail(reader, 2).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn audit_tail_preserves_line_boundaries_across_blocks() {
        use std::io::BufRead;

        let long = format!("before\n{}\nafter", "日志".repeat(AUDIT_BLOCK_BYTES));
        for log in ["", "\n", "\n\n", "one\n\nlast", "one\r\ntwo\r\n", &long] {
            let mut expected = BufRead::split(log.as_bytes(), b'\n')
                .map(Result::unwrap)
                .collect::<Vec<_>>();
            expected.reverse();
            for max_scan in 1..=4 {
                let tail = read_audit_tail(io::Cursor::new(log), max_scan).unwrap();
                assert_eq!(tail, expected[..max_scan.min(expected.len())]);
            }
        }
    }

    #[test]
    fn audit_append_preserves_unterminated_records_and_isolates_partial_tails() {
        let dir = std::env::temp_dir().join(format!("wcm-audit-append-{}", trace_id()));
        let mut env = RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(),
            dir.display().to_string(),
        );
        let path = audit_log_path(&env);
        let mut args = JsonObject::new();
        args.insert("maxScan".to_string(), json!(2));
        for (prefix, old_record) in [
            ("{\"auditId\":\"old\"}", true),
            ("{\"auditId\":", false),
            ("{\"auditId\":\"old\"}\n", true),
            ("{\"auditId\":\"old\"}\r\n", true),
            ("", false),
        ] {
            fs::create_dir(&dir).unwrap();
            fs::write(&path, prefix).unwrap();
            let written = write_audit_record(&env, JsonObject::new()).unwrap();
            let result = query_audit_records_checked(&env, &args).unwrap();
            let log = fs::read_to_string(&path).unwrap();
            fs::remove_file(&path).unwrap();
            fs::remove_dir(&dir).unwrap();
            assert_eq!(
                result["records"][0]["auditId"], written["auditId"],
                "{prefix:?}"
            );
            assert_eq!(result["count"], if old_record { 2 } else { 1 });
            if old_record {
                assert_eq!(result["records"][1]["auditId"], "old");
            }
            assert!(log.starts_with(prefix));
            assert!(log.ends_with('\n'));
            assert_eq!(log.lines().count(), if prefix.is_empty() { 1 } else { 2 });
        }
    }

    #[test]
    fn simultaneous_audit_appends_share_one_repaired_boundary() {
        let dir = std::env::temp_dir().join(format!("wcm-audit-writers-{}", trace_id()));
        fs::create_dir(&dir).unwrap();
        let mut env = RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(),
            dir.display().to_string(),
        );
        let path = audit_log_path(&env);
        fs::write(&path, r#"{"auditId":"old"}"#).unwrap();
        let start = std::sync::Barrier::new(2);
        let append = || {
            start.wait();
            write_audit_record(&env, JsonObject::new()).unwrap()
        };
        let (first, second) = std::thread::scope(|scope| {
            let writer = scope.spawn(append);
            (append(), writer.join().unwrap())
        });
        let mut args = JsonObject::new();
        args.insert("maxScan".to_string(), json!(3));
        let result = query_audit_records_checked(&env, &args).unwrap();
        fs::remove_file(&path).unwrap();
        fs::remove_dir(dir).unwrap();

        assert_eq!(result["count"], 3);
        assert_eq!(result["records"][2]["auditId"], "old");
        let records = result["records"].as_array().unwrap();
        for written in [first, second] {
            assert!(records.iter().any(|r| r["auditId"] == written["auditId"]));
        }
    }

    #[test]
    fn write_and_query_audit_redacts_secrets_and_filters_records() {
        let dir = std::env::temp_dir().join(format!(
            "wcm-audit-unit-{}",
            trace_id()
        ));
        let mut env = RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(),
            dir.display().to_string(),
        );

        let mut rec1 = JsonObject::new();
        rec1.insert("action".to_string(), json!("workflow.run"));
        rec1.insert("planId".to_string(), json!("plan_abc"));
        rec1.insert("idempotencyKey".to_string(), json!("idem_1"));
        rec1.insert("maxOutputTokens".to_string(), json!(512));
        rec1.insert("authorization".to_string(), json!("Bearer super-secret"));
        rec1.insert(
            "summary".to_string(),
            json!({ "api_key": "k-123", "nested": [{ "password": "pw", "safe": "ok" }] }),
        );
        let written = write_audit_record(&env, rec1).unwrap();
        assert_eq!(written["authorization"], json!("[REDACTED]"));
        assert_eq!(written["idempotencyKey"], json!("idem_1"));
        assert_eq!(written["maxOutputTokens"], json!(512));
        assert_eq!(written["summary"]["api_key"], json!("[REDACTED]"));
        assert_eq!(written["summary"]["nested"][0]["password"], json!("[REDACTED]"));
        assert_eq!(written["summary"]["nested"][0]["safe"], json!("ok"));

        let mut q = JsonObject::new();
        q.insert("planId".to_string(), json!("plan_abc"));
        q.insert("includeSummary".to_string(), json!(false));
        let res_no_sum = query_audit_records(&env, &q);
        assert_eq!(res_no_sum["count"], json!(1));
        assert!(res_no_sum["records"][0].get("summary").is_none());

        q.insert("includeSummary".to_string(), json!(true));
        let res_with_sum = query_audit_records(&env, &q);
        assert_eq!(res_with_sum["count"], json!(1));
        assert_eq!(
            res_with_sum["records"][0]["summary"]["api_key"],
            json!("[REDACTED]")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_since_is_inclusive_and_preserves_submillisecond_cutoffs() {
        let dir = std::env::temp_dir().join(format!("wcm-audit-since-{}", trace_id()));
        fs::create_dir(&dir).unwrap();
        let mut env = RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(),
            dir.display().to_string(),
        );
        let path = audit_log_path(&env);
        fs::write(
            &path,
            concat!(
                "{\"timestampMs\":999}\n",
                "{\"timestampMs\":1000}\n",
                "{\"timestampMs\":1001}\n",
                "{\"action\":\"undated\"}\n",
            ),
        )
        .unwrap();
        let mut args = JsonObject::new();
        args.insert("since".to_string(), json!("1970-01-01T08:00:01+08:00"));
        let inclusive = query_audit_records_checked(&env, &args).unwrap();
        args.insert("since".to_string(), json!("1970-01-01T00:00:01.000000001Z"));
        let later = query_audit_records(&env, &args);
        args.insert("since".to_string(), json!(" "));
        let unfiltered = query_audit_records_checked(&env, &args).unwrap();
        args.insert("since".to_string(), json!("not-a-date"));
        let invalid = query_audit_records(&env, &args);
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();

        assert_eq!(inclusive["scanned"], 4);
        assert_eq!(
            inclusive["records"],
            json!([{"timestampMs": 1001}, {"timestampMs": 1000}])
        );
        assert_eq!(later["records"], json!([{"timestampMs": 1001}]));
        assert_eq!(unfiltered["count"], 4);
        assert_eq!(invalid["scanned"], 0);
        assert_eq!(invalid["count"], 0);
    }

    #[test]
    fn query_audit_records_counts_invalid_utf8_without_losing_newer_records() {
        let dir = std::env::temp_dir().join(format!("wcm-audit-encoding-{}", trace_id()));
        fs::create_dir(&dir).unwrap();
        let mut env = RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(),
            dir.display().to_string(),
        );
        let path = audit_log_path(&env);
        fs::write(&path, b"{\"action\":\"old\"}\r\n\xff\n{\"action\":\"new\"}\r\n").unwrap();
        let mut args = JsonObject::new();
        args.insert("maxScan".to_string(), json!(2));
        let tail = query_audit_records_checked(&env, &args).unwrap();
        args.insert("maxScan".to_string(), json!(3));
        let all = query_audit_records(&env, &args);
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();

        assert_eq!(tail["scanned"], 2);
        assert_eq!(tail["count"], 1);
        assert_eq!(tail["records"], json!([{"action": "new"}]));
        assert_eq!(all["scanned"], 3);
        assert_eq!(all["records"], json!([{"action": "new"}, {"action": "old"}]));
    }

    #[test]
    fn query_audit_records_bounds_tail_scan_to_max_scan() {
        let dir = std::env::temp_dir().join(format!("wcm-audit-ring-{}", trace_id()));
        let mut env = RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(),
            dir.display().to_string(),
        );
        for i in 0..20 {
            let mut rec = JsonObject::new();
            rec.insert("action".to_string(), json!(format!("act_{i}")));
            write_audit_record(&env, rec).unwrap();
        }
        let mut q = JsonObject::new();
        q.insert("maxScan".to_string(), json!(5));
        q.insert("limit".to_string(), json!(10));
        let res = query_audit_records(&env, &q);
        assert_eq!(res["scanned"], json!(5));
        assert_eq!(res["count"], json!(5));
        assert_eq!(res["records"][0]["action"], json!("act_19"));
        assert_eq!(res["records"][4]["action"], json!("act_15"));
        let _ = fs::remove_dir_all(&dir);
    }
}
