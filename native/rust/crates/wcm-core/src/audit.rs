use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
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

impl From<io::Error> for AuditQueryError {
    fn from(err: io::Error) -> Self {
        Self::Read(err.kind())
    }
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

fn parse_audit_time(
    args: &JsonObject, key: &str, path: &'static str,
) -> Result<Option<i128>, AuditQueryError> {
    let Some(timestamp) = parse_optional_audit_string(args, key, path)?
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    OffsetDateTime::parse(timestamp, &Rfc3339)
        .map(|date| Some(date.unix_timestamp_nanos()))
        .map_err(|_| {
            AuditQueryError::InvalidInput(
                path,
                format!("audit.query.{key} must be an RFC 3339 timestamp with a UTC offset."),
            )
        })
}

pub(crate) struct AuditWindow<'a> {
    since_ns: Option<i128>,
    before_ns: Option<i128>,
    cursor: Option<AuditCursor<'a>>,
}

// Shared by workflow preflight and dispatch. Cursor continuity depends on the live
// log and is only checked under the read lock during dispatch.
pub(crate) fn parse_audit_window(args: &JsonObject) -> Result<AuditWindow<'_>, AuditQueryError> {
    let since_ns = parse_audit_time(args, "since", "$.since")?;
    let before_ns = parse_audit_time(args, "before", "$.before")?;
    if let (Some(since), Some(before)) = (since_ns, before_ns) && since >= before {
        return Err(AuditQueryError::InvalidInput(
            "$.before", "audit.query.before must be later than since.".into(),
        ));
    }
    let cursor = parse_optional_audit_string(args, "cursor", "$.cursor")?
        .map(AuditCursor::parse)
        .transpose()?;
    Ok(AuditWindow { since_ns, before_ns, cursor })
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
    // Match workflow.run's stored identifiers, keeping blank filters explicit.
    let filter_idemp =
        parse_optional_audit_string(args, "idempotencyKey", "$.idempotencyKey")?.map(str::trim);
    let filter_source = parse_optional_audit_string(args, "sourceAuditId", "$.sourceAuditId")?;
    let filter_patch_source = parse_optional_audit_string(
        args,
        "recoveryPatchSourceAuditId",
        "$.recoveryPatchSourceAuditId",
    )?
    .map(str::trim);
    let filter_action = parse_optional_audit_string(args, "action", "$.action")?;
    let AuditWindow { since_ns, before_ns, cursor } = parse_audit_window(args)?;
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
    let filters = AuditFilters {
        fields: [
            ("auditId", filter_audit_id),
            ("planId", filter_plan_id),
            ("idempotencyKey", filter_idemp),
            ("sourceAuditId", filter_source),
            ("recoveryPatchSourceAuditId", filter_patch_source),
            ("action", filter_action),
            ("outcome", filter_outcome),
        ],
        since_ns,
        before_ns,
    };
    query_audit_records_filtered(env, limit, max_scan, include_summary, filters, cursor)
}

pub fn query_audit_records(env: &RuntimeEnv, args: &JsonObject) -> JsonObject {
    // Never turn a malformed filter into a broader query.
    query_audit_records_checked(env, args).unwrap_or_else(|_| {
        let mut result = audit_query_result(Vec::new(), 0, 0, false);
        result.insert("scanComplete".to_string(), json!(false));
        result
    })
}

const AUDIT_BLOCK_BYTES: usize = 8192;

#[derive(serde::Serialize)]
struct AuditFilters<'a> {
    fields: [(&'static str, Option<&'a str>); 7],
    since_ns: Option<i128>,
    // Preserve existing v1 cursors when no upper bound was requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    before_ns: Option<i128>,
}

impl AuditFilters<'_> {
    fn select(&self, line: &[u8]) -> Result<Option<JsonObject>, ()> {
        let Ok(Value::Object(rec)) = serde_json::from_slice::<Value>(line) else {
            return Err(());
        };
        if self.since_ns.is_some() || self.before_ns.is_some() {
            let ms = rec.get("timestampMs").and_then(Value::as_i64).ok_or(())?;
            let ns = i128::from(ms) * 1_000_000;
            if self.since_ns.is_some_and(|since| ns < since)
                || self.before_ns.is_some_and(|before| ns >= before)
            {
                return Ok(None);
            }
        }
        let matches = self.fields.iter().all(|(key, expected)| {
            expected.is_none() || rec.get(*key).and_then(Value::as_str) == *expected
        });
        Ok(matches.then_some(rec))
    }

    // Bind the continuation to the normalized filters and a bounded sample immediately
    // before the next page boundary. Appends never move this boundary. This detects
    // stale cursors, not arbitrary edits to other parts of the append-only log.
    fn cursor(&self, file: &mut fs::File, before: u64, has_gaps: bool) -> io::Result<String> {
        let mut block = [0; AUDIT_BLOCK_BYTES];
        let len = before.min(block.len() as u64) as usize;
        file.seek(SeekFrom::Start(before - len as u64))?;
        file.read_exact(&mut block[..len])?;
        let prefix = format!("v1:{before}:{}:", u8::from(has_gaps));
        let mut digest = Sha256::new();
        digest.update(prefix.as_bytes());
        serde_json::to_writer(&mut digest, self)?;
        digest.update(&block[..len]);
        Ok(format!("{prefix}{:x}", digest.finalize()))
    }
}

struct AuditCursor<'a> {
    raw: &'a str,
    before: u64,
    has_gaps: bool,
}

impl<'a> AuditCursor<'a> {
    fn invalid() -> AuditQueryError {
        AuditQueryError::InvalidInput(
            "$.cursor",
            "Use the last nextCursor with the same audit filters, or omit cursor to restart after a log change.".into(),
        )
    }

    fn parse(raw: &'a str) -> Result<Self, AuditQueryError> {
        if raw.len() > 90 {
            return Err(Self::invalid());
        }
        let mut parts = raw.split(':');
        let (Some("v1"), Some(position), Some(flag @ ("0" | "1")), Some(hash), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return Err(Self::invalid());
        };
        let before = position.parse::<u64>().map_err(|_| Self::invalid())?;
        if before == 0 || hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Self::invalid());
        }
        Ok(Self {
            raw,
            before,
            has_gaps: flag == "1",
        })
    }
}

// Visit newest first, stopping as soon as either the match limit or scan budget
// is reached. Return the exclusive byte boundary of the remaining older lines.
fn scan_audit_tail(
    reader: &mut (impl Read + Seek),
    end: u64,
    mut visit: impl FnMut(&[u8]) -> bool,
) -> io::Result<u64> {
    let mut offset = end;
    let mut block = [0; AUDIT_BLOCK_BYTES];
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
                if !visit(&line) {
                    return Ok(offset + i as u64 + 1);
                }
                line.clear();
            }
        }
    }
    if end > 0 {
        line.reverse();
        visit(&line);
    }
    Ok(0)
}

fn query_audit_records_filtered(
    env: &RuntimeEnv,
    limit: usize,
    max_scan: usize,
    include_summary: bool,
    filters: AuditFilters<'_>,
    cursor: Option<AuditCursor<'_>>,
) -> Result<JsonObject, AuditQueryError> {
    let mut file = match fs::File::open(audit_log_path(env)) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if cursor.is_some() {
                return Err(AuditCursor::invalid());
            }
            return Ok(audit_query_result(Vec::new(), 0, 0, false));
        }
        Err(err) => return Err(err.into()),
    };
    lock_audit(|| file.try_lock_shared())?;
    let mut end = file.seek(SeekFrom::End(0))?;
    let mut has_gaps = false;
    if let Some(cursor) = cursor {
        if cursor.before >= end
            || filters.cursor(&mut file, cursor.before, cursor.has_gaps)? != cursor.raw
        {
            return Err(AuditCursor::invalid());
        }
        end = cursor.before;
        has_gaps = cursor.has_gaps;
    }
    let mut matched = Vec::new();
    let mut scanned = 0;
    let mut unreadable = 0;
    let before = scan_audit_tail(&mut file, end, |line| {
        scanned += 1;
        match filters.select(line) {
            Err(()) => unreadable += 1,
            Ok(None) => (),
            Ok(Some(mut rec)) => {
                if !include_summary {
                    rec.remove("summary");
                }
                matched.push(Value::Object(rec));
            }
        }
        matched.len() < limit && scanned < max_scan
    })?;
    let mut result = audit_query_result(matched, scanned, unreadable, before > 0);
    if has_gaps {
        result.insert("scanComplete".into(), json!(false));
    }
    if before > 0 {
        let next = filters.cursor(&mut file, before, has_gaps || unreadable > 0)?;
        result.insert("nextCursor".into(), json!(next));
    }
    Ok(result)
}

fn audit_query_result(
    matched: Vec<Value>,
    scanned: usize,
    unreadable: usize,
    truncated: bool,
) -> JsonObject {
    let mut data = JsonObject::new();
    data.insert("count".to_string(), json!(matched.len()));
    data.insert("scanned".to_string(), json!(scanned));
    data.insert("scanTruncated".to_string(), json!(truncated));
    data.insert("unreadableRecords".to_string(), json!(unreadable));
    data.insert(
        "scanComplete".to_string(),
        json!(!truncated && unreadable == 0),
    );
    data.insert("records".to_string(), Value::Array(matched));
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_audit_tail(
        mut reader: impl Read + Seek,
        max_scan: usize,
    ) -> io::Result<(Vec<Vec<u8>>, bool)> {
        let end = reader.seek(SeekFrom::End(0))?;
        let mut lines = Vec::new();
        let before = scan_audit_tail(&mut reader, end, |line| {
            lines.push(line.to_vec());
            lines.len() < max_scan
        })?;
        Ok((lines, before > 0))
    }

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
        let (tail, truncated) = read_audit_tail(&mut reader, 1).unwrap();
        assert_eq!(tail, [b"{}".to_vec()]);
        assert!(truncated);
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
                let (tail, truncated) = read_audit_tail(io::Cursor::new(log), max_scan).unwrap();
                assert_eq!(tail, expected[..max_scan.min(expected.len())]);
                assert_eq!(truncated, expected.len() > max_scan);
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
    fn audit_query_matches_workflow_identifiers_without_broadening_invalid_filters() {
        let dir = std::env::temp_dir().join(format!("wcm-audit-keys-{}", trace_id()));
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
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(),
            dir.display().to_string(),
        );
        let runtime = crate::Runtime::new(env.clone());
        let args = json!({
            "steps": [{"tool": "health", "arguments": {}}],
            "idempotencyKey": " shared key ",
            "recoveryPatchSourceAuditId": "\taud_source\n"
        });
        let workflow = runtime.run_tool("workflow.run", &args);
        let by_key = runtime.run_tool(
            "audit.query",
            &json!({"idempotencyKey": args["idempotencyKey"]}),
        );
        let by_source = runtime.run_tool(
            "audit.query",
            &json!({
                "recoveryPatchSourceAuditId": args["recoveryPatchSourceAuditId"]
            }),
        );
        let blank = runtime.run_tool("audit.query", &json!({"idempotencyKey": " "}));
        let invalid = query_audit_records(&env, json!({"planId": 42}).as_object().unwrap());
        fs::remove_file(audit_log_path(&env)).unwrap();
        fs::remove_dir(dir).unwrap();

        assert_eq!(workflow["ok"], true);
        assert_eq!(invalid["count"], 0);
        assert_eq!(invalid["scanned"], 0);
        assert_eq!(invalid["scanComplete"], false);
        for query in [by_key, by_source] {
            assert_eq!(query["data"]["count"], 1);
            assert_eq!(
                query["data"]["records"][0]["auditId"],
                workflow["data"]["auditId"]
            );
        }
        assert_eq!(blank["data"]["count"], 0);
    }

    #[test]
    fn audit_query_distinguishes_incomplete_scans_from_no_matches() {
        let dir = std::env::temp_dir().join(format!("wcm-audit-coverage-{}", trace_id()));
        let mut env = RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(),
            dir.display().to_string(),
        );
        let query =
            |args: Value| query_audit_records_checked(&env, args.as_object().unwrap()).unwrap();
        let path = audit_log_path(&env);
        let missing = query(json!({}));
        fs::create_dir(&dir).unwrap();
        fs::write(&path, b"{\"action\":\"old\"}\n{\"action\":\"new\"}\n").unwrap();
        let limited = query(json!({"limit": 1}));
        let partial = query(json!({"maxScan": 1, "action": "old"}));
        let full = query(json!({"maxScan": 2, "action": "other"}));
        fs::write(&path, b"{\"action\":\"old\"}\n{\"action\":").unwrap();
        let damaged = query(json!({"action": "other"}));
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();

        assert_eq!(missing["scanComplete"], true);
        assert_eq!(partial["count"], 0);
        for result in [limited, partial] {
            assert_eq!(result["scanned"], 1);
            assert_eq!(result["scanComplete"], false);
            assert_eq!(result["scanTruncated"], true);
            assert_eq!(result["unreadableRecords"], 0);
        }
        assert_eq!(full["count"], 0);
        assert_eq!(full["scanComplete"], true);
        assert_eq!(full["scanTruncated"], false);
        assert_eq!(damaged["count"], 0);
        assert_eq!(damaged["scanComplete"], false);
        assert_eq!(damaged["scanTruncated"], false);
        assert_eq!(damaged["unreadableRecords"], 1);
    }

    #[test]
    fn audit_cursor_reaches_older_matches_without_repeating_or_skipping_rows() {
        let dir = std::env::temp_dir().join(format!("wcm-audit-page-{}", trace_id()));
        let mut env = RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(),
            dir.display().to_string(),
        );
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".into(), "1".into());
        let runtime = crate::Runtime::new(env.clone());
        let path = audit_log_path(&env);
        fs::create_dir(&dir).unwrap();
        let record = |id: &str| json!({"auditId": id, "idempotencyKey": "job", "summary": {"failedStepIndex": 2}});
        let newer = "{\"action\":\"other\"}\n".repeat(1000);
        let log = format!("{}\r\n{}\n{newer}", record("one"), record("two"));
        fs::write(&path, log).unwrap();

        let query = |args: Value| runtime.run_tool("audit.query", &args);
        let first = query(json!({"idempotencyKey": " job ", "maxScan": 1000}));
        let compact = crate::result::apply_evidence_level(first.clone(), None, None);
        let cursor = &compact["summary"]["nextCursor"];
        write_audit_record(&env, record("new").as_object().unwrap().clone()).unwrap();
        let second = query(json!({"idempotencyKey": "job", "limit": 1, "cursor": cursor}));
        let last = query(json!({
            "idempotencyKey": "job", "includeSummary": true,
            "cursor": second["data"]["nextCursor"],
        }));
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();

        assert_eq!(first["data"]["count"], 0);
        assert_eq!(first["data"]["scanned"], 1000);
        assert_eq!(first["data"]["scanTruncated"], true);
        assert!(cursor.is_string());
        assert_eq!(second["data"]["scanned"], 1);
        assert_eq!(second["data"]["records"][0]["auditId"], "two");
        assert!(second["data"]["records"][0].get("summary").is_none());
        assert_eq!(last["data"]["records"], json!([record("one")]));
        assert_eq!(last["data"]["scanComplete"], true);
        assert!(last["data"].get("nextCursor").is_none());
    }

    #[test]
    fn audit_cursor_preserves_gaps_and_rejects_stale_or_unrelated_queries() {
        let dir = std::env::temp_dir().join(format!("wcm-audit-gap-{}", trace_id()));
        let mut env = RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(),
            dir.display().to_string(),
        );
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".into(), "1".into());
        let runtime = crate::Runtime::new(env.clone());
        let query = |args: Value| runtime.run_tool("audit.query", &args);
        let path = audit_log_path(&env);
        fs::create_dir(&dir).unwrap();
        fs::write(&path, b"{\"action\":\"old\"}\n{}\n\xff").unwrap();
        let first = query(json!({"action": "old", "maxScan": 1}));
        let cursor = &first["data"]["nextCursor"];
        let args = json!({"action": "old", "cursor": cursor});
        let next = query(args.clone());
        let unrelated = query(json!({"cursor": cursor}));
        let invalid = query(json!({"cursor": "invalid"}));
        fs::write(&path, b"{\"action\":\"new\"}\n{}\n{}").unwrap();
        let replaced = query(args.clone());
        fs::write(&path, b"{}\n").unwrap();
        let truncated = query(args.clone());
        fs::remove_file(path).unwrap();
        let missing = query(args);
        fs::remove_dir(dir).unwrap();

        assert_eq!(first["data"]["unreadableRecords"], 1);
        assert_eq!(next["data"]["count"], 1);
        assert_eq!(next["data"]["unreadableRecords"], 0);
        assert_eq!(next["data"]["scanTruncated"], false);
        assert_eq!(next["data"]["scanComplete"], false);
        for result in [unrelated, invalid, replaced, truncated, missing] {
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["inputPath"], "$.cursor");
            assert_eq!(result["evidence"]["auditScanAttempted"], false);
        }
    }

    #[test]
    fn audit_before_is_exclusive_and_pages_bind_the_normalized_time_interval() {
        let dir = std::env::temp_dir().join(format!("wcm-audit-window-{}", trace_id()));
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_RUNTIME_DIR".into(), dir.display().to_string());
        let path = audit_log_path(&env);
        fs::create_dir(&dir).unwrap();
        let rows = [1000, 999, 1001, 1002].map(|ms| json!({"timestampMs":ms}).to_string());
        fs::write(&path, format!("{}\n{{}}\n", rows.join("\n"))).unwrap();
        let query = |args: Value| query_audit_records_checked(&env, args.as_object().unwrap());
        let upper = "1970-01-01T00:00:01.002Z";
        let lower = "1970-01-01T00:00:01Z";
        let first = query(json!({"since":lower, "before":upper, "maxScan":2})).unwrap();
        let cursor = &first["nextCursor"];
        let second = query(json!({
            "since":lower, "before":"1970-01-01T08:00:01.002+08:00", "cursor":cursor,
        })).unwrap();
        let removed = query(json!({"since":lower, "cursor":cursor}));
        let changed = query(json!({"since":lower, "before":"1970-01-01T00:00:02Z", "cursor":cursor}));
        let precise = query(json!({"before":"1970-01-01T00:00:01.000000001Z"})).unwrap();
        let blank = query(json!({"before":"  "})).unwrap();
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();

        assert_eq!(first["count"], 0);
        assert_eq!(first["unreadableRecords"], 1);
        assert_eq!(first["scanTruncated"], true);
        assert_eq!(second["records"], json!([{"timestampMs":1001}, {"timestampMs":1000}]));
        assert_eq!(second["scanComplete"], false);
        for result in [removed, changed] {
            assert!(matches!(result, Err(AuditQueryError::InvalidInput("$.cursor", _))));
        }
        assert_eq!(precise["records"], json!([{"timestampMs":999}, {"timestampMs":1000}]));
        assert_eq!(precise["unreadableRecords"], 1);
        assert_eq!(blank["count"], 5);
        assert_eq!(blank["scanComplete"], true);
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
        assert_eq!(inclusive["unreadableRecords"], 1);
        assert_eq!(inclusive["scanComplete"], false);
        assert_eq!(unfiltered["scanComplete"], true);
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
