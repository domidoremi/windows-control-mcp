use std::collections::HashSet;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::catalog::{CAPTURE_REGION_SCHEMA, DEFAULT_TOOL_NAMES, EXPECTED_CONDITION_SCHEMA, UIA_QUERY_SCHEMA};
use crate::runtime::strip_response_control_args;
use crate::schema_validation::validate_against_schema;
use crate::types::JsonObject;

pub const WORKFLOW_MAX_STEPS: usize = 20;

pub(crate) fn parse_window_bounds(args: &JsonObject) -> Result<[i32; 4], AutomationPlanError> {
    if !args.get("windowHandleHash").and_then(Value::as_str).is_some_and(|hash| !hash.trim().is_empty()) {
        return Err(AutomationPlanError::new("$.windowHandleHash", "window.setBounds requires a non-blank windowHandleHash."));
    }
    let mut bounds = [0; 4];
    for (index, field) in ["left", "top", "width", "height"].into_iter().enumerate() {
        let minimum = if index < 2 { i32::MIN } else { 1 };
        bounds[index] = args.get(field).and_then(|value| integral_json_i64(value, i64::from(minimum)..=i64::from(i32::MAX)))
            .ok_or_else(|| AutomationPlanError::new(format!("$.{field}"),
                format!("window.setBounds.{field} must be an integer between {minimum} and {}.", i32::MAX)))? as i32;
    }
    for (origin, size, field) in [(bounds[0], bounds[2], "width"), (bounds[1], bounds[3], "height")] {
        if origin.checked_add(size).is_none() {
            return Err(AutomationPlanError::new(format!("$.{field}"), "Window right and bottom coordinates must fit i32."));
        }
    }
    Ok(bounds)
}

pub(crate) fn validate_clipboard_wait(args: &JsonObject) -> Result<Option<u32>, AutomationPlanError> {
    if args.get("condition").and_then(Value::as_str).map(str::trim) != Some("clipboard_changed") {
        return if args.contains_key("sinceSequenceNumber") {
            Err(AutomationPlanError::new("$.sinceSequenceNumber",
                "sinceSequenceNumber is supported only for condition=clipboard_changed."))
        } else { Ok(None) };
    }
    for field in args.keys() {
        if !matches!(field.as_str(), "condition" | "sinceSequenceNumber" | "timeoutMs" | "intervalMs") {
            return Err(AutomationPlanError::new(format!("$.{field}"),
                "Clipboard waits accept only condition, sinceSequenceNumber, timeoutMs and intervalMs."));
        }
    }
    let since = args.get("sinceSequenceNumber")
        .and_then(|value| integral_json_i64(value, 1..=i64::from(u32::MAX)))
        .ok_or_else(|| AutomationPlanError::new("$.sinceSequenceNumber",
            "clipboard_changed requires a nonzero u32 sinceSequenceNumber from clipboard.get."))?;
    Ok(Some(since as u32))
}

pub(crate) fn validate_value_wait(args: &JsonObject) -> Result<(), AutomationPlanError> {
    let value_wait = matches!(args.get("condition").and_then(Value::as_str), Some("uia_value_equals" | "dom_value_equals"));
    match args.get("expectedValue") {
        Some(_) if !value_wait => Err(AutomationPlanError::new("$.expectedValue",
            "expectedValue is supported only for condition=uia_value_equals or dom_value_equals.")),
        Some(Value::String(value)) if value.chars().count() <= 16384 => Ok(()),
        Some(_) => Err(AutomationPlanError::new("$.expectedValue",
            "expectedValue must be a string of at most 16384 Unicode scalar values.")),
        None if value_wait => Err(AutomationPlanError::new("$.expectedValue",
            "Value-equality waits require expectedValue.")),
        None => Ok(()),
    }
}

pub(crate) fn validate_range_wait(args: &JsonObject) -> Result<(), AutomationPlanError> {
    let range_wait = args.get("condition").and_then(Value::as_str) == Some("uia_range_value");
    for field in ["minimumRangeValue", "maximumRangeValue"] {
        if let Some(value) = args.get(field) {
            if !range_wait {
                return Err(AutomationPlanError::new(format!("$.{field}"),
                    "Range bounds are supported only for condition=uia_range_value."));
            }
            if !value.as_f64().is_some_and(f64::is_finite) {
                return Err(AutomationPlanError::new(format!("$.{field}"),
                    "Range bounds must be finite numbers."));
            }
        }
    }
    if range_wait {
        let minimum = args.get("minimumRangeValue").and_then(Value::as_f64);
        let maximum = args.get("maximumRangeValue").and_then(Value::as_f64);
        if minimum.is_none() && maximum.is_none() {
            return Err(AutomationPlanError::new("$.minimumRangeValue",
                "uia_range_value requires minimumRangeValue or maximumRangeValue."));
        }
        if minimum.zip(maximum).is_some_and(|(min, max)| min > max) {
            return Err(AutomationPlanError::new("$.maximumRangeValue",
                "maximumRangeValue must be at least minimumRangeValue."));
        }
    }
    Ok(())
}

pub fn is_workflow_allowlisted(tool_name: &str) -> bool {
    if DEFAULT_TOOL_NAMES.contains(&tool_name) {
        return true;
    }
    matches!(
        tool_name,
        "clipboard.set"
            | "window.focus"
            | "window.restore"
            | "action.setValue"
            | "action.select"
            | "dom.find"
            | "dom.list"
            | "input.type"
            | "input.key"
            | "pointer.move"
            | "pointer.click"
            | "exec.run"
            | "admin.request"
            | "audit.query"
            | "maa.run"
    )
}

pub fn stable_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .filter_map(|k| {
                    let v = map.get(k)?;
                    let k_json = serde_json::to_string(k).ok()?;
                    Some(format!("{k_json}:{}", stable_json(v)))
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(stable_json).collect();
            format!("[{}]", parts.join(","))
        }
        _ => serde_json::to_string(value).unwrap_or_else(|_| "null".to_string()),
    }
}

pub fn plan_id(plan_input: &Value) -> String {
    let canonical = stable_json(plan_input);
    let digest = Sha256::digest(canonical.as_bytes());
    let mut hex = String::with_capacity(24);
    for byte in &digest[..12] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    format!("plan_{hex}")
}

#[allow(clippy::too_many_arguments)]
pub fn plan_diff(
    status: &str,
    tool_name: &str,
    current_plan_id: &str,
    expected_plan_id: &str,
    idempotency_key: &str,
    planned_tools: &[String],
    plan_input_fields: &[String],
    reason: &str,
    next_input_path: &str,
    next_input_value: Value,
    next_input_feasible: bool,
) -> JsonObject {
    let comparison = if reason == "idempotencyKey" {
        "idempotencyKey"
    } else if !expected_plan_id.is_empty() {
        "expectedPlanId"
    } else {
        "none"
    };
    let mut out = JsonObject::new();
    out.insert("status".to_string(), json!(status));
    out.insert("tool".to_string(), json!(tool_name));
    out.insert("comparison".to_string(), json!(comparison));
    out.insert("reason".to_string(), json!(reason));
    out.insert("changed".to_string(), json!(status == "changed"));
    out.insert("currentPlanId".to_string(), json!(current_plan_id));
    out.insert(
        "expectedPlanId".to_string(),
        if expected_plan_id.is_empty() {
            Value::Null
        } else {
            json!(expected_plan_id)
        },
    );
    out.insert(
        "expectedPlanKnown".to_string(),
        json!(!expected_plan_id.is_empty()),
    );
    out.insert("fieldDiffAvailable".to_string(), json!(false));
    out.insert(
        "expectedPlanRefreshRequired".to_string(),
        json!(status == "changed"),
    );
    out.insert("submitPlanRequired".to_string(), json!(status == "baseline"));
    out.insert(
        "idempotencyBindingAffected".to_string(),
        json!(status == "changed" && !idempotency_key.is_empty()),
    );
    out.insert("responseControlExcluded".to_string(), json!(true));
    out.insert(
        "responseControlArgsExcluded".to_string(),
        json!(["evidenceLevel", "maxOutputTokens"]),
    );
    out.insert("planInputFields".to_string(), json!(plan_input_fields));
    out.insert("plannedTools".to_string(), json!(planned_tools));
    out.insert("nextInputPath".to_string(), json!(next_input_path));
    out.insert("nextInputValue".to_string(), next_input_value);
    out.insert("nextInputFeasible".to_string(), json!(next_input_feasible));
    out
}

#[derive(Debug, Clone)]
pub struct AutomationPlan {
    pub action_type: String,
    pub action_tool_name: String,
    pub action_call_args: JsonObject,
    pub verify_preview: bool,
    pub verify_screenshot: bool,
    pub verify_region: Option<Value>,
    pub verify_minimized_strategy: String,
    /// Arguments for the post-action window or UIA wait. The public field retains its original name.
    pub expected_window: Option<Value>,
    pub max_steps: usize,
    pub max_screenshots: usize,
    pub planned_steps: usize,
    pub planned_screenshots: usize,
    pub planned_tools: Vec<String>,
    pub planned_step_results: Vec<JsonObject>,
    pub plan_input_fields: Vec<String>,
    pub current_plan_id: String,
}

impl AutomationPlan {
    pub(crate) fn exceeded_budget_field(&self) -> Option<&'static str> {
        if self.planned_steps > self.max_steps {
            Some("$.budget.maxSteps")
        } else if self.planned_screenshots > self.max_screenshots {
            Some("$.budget.maxScreenshots")
        } else {
            None
        }
    }

    pub(crate) fn matches_expected_id(&self, expected: &str) -> bool {
        expected.is_empty() || expected == self.current_plan_id
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomationPlanError {
    pub input_path: String,
    pub message: String,
}

impl AutomationPlanError {
    fn new(input_path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            input_path: input_path.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for AutomationPlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub(crate) struct ResolveWindowError {
    pub field: &'static str,
    pub reason: &'static str,
    pub message: &'static str,
}

// Planning and execution must agree on which window the resolver can bind.
pub(crate) fn resolve_window_hash<'a>(
    kind: &str, args: &'a JsonObject,
) -> Result<Option<&'a str>, ResolveWindowError> {
    let mut selected: Option<&str> = None;
    for (field, value) in [
        ("windowHandleHash", args.get("windowHandleHash")),
        ("query.windowHandleHash", args.get("query").and_then(|q| q.get("windowHandleHash"))),
    ] {
        let Some(value) = value else { continue };
        if kind == "dom" {
            return Err(ResolveWindowError {
                field,
                reason: "target_resolve_window_handle_hash_conflict",
                message: "Omit windowHandleHash for a DOM target. Select the page with pageId, pageUrl or pageTitle.",
            });
        }
        let Some(hash) = value.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(ResolveWindowError {
                field,
                reason: "target_resolve_window_handle_hash_invalid",
                message: "Each supplied windowHandleHash must be a non-empty string.",
            });
        };
        if selected.is_some_and(|prior| !prior.eq_ignore_ascii_case(hash)) {
            return Err(ResolveWindowError {
                field: "windowHandleHash",
                reason: "target_resolve_window_handle_hash_conflict",
                message: "windowHandleHash conflicts with query.windowHandleHash.",
            });
        }
        selected = Some(hash);
    }
    if kind == "dom" && args.contains_key("sessionId") {
        return Err(ResolveWindowError {
            field: "sessionId",
            reason: "target_resolve_session_kind_unsupported",
            message: "target.resolve.sessionId cannot scope DOM targets; use pageId, pageUrl, or pageTitle.",
        });
    }
    Ok(selected)
}

pub(crate) fn integral_json_usize(value: &Value) -> Option<usize> {
    if let Some(integer) = value.as_u64() {
        return usize::try_from(integer).ok();
    }
    let number = value.as_f64()?;
    // usize::MAX rounds up to this exact, exclusive bound as f64 on x64.
    (number.fract() == 0.0 && (0.0..2.0_f64.powi(usize::BITS as i32)).contains(&number))
        .then_some(number as usize)
}

pub(crate) fn integral_json_i64(
    value: &Value,
    range: std::ops::RangeInclusive<i64>,
) -> Option<i64> {
    if let Some(i) = value.as_i64() {
        return range.contains(&i).then_some(i);
    }
    if let Some(u) = value.as_u64() {
        let i = i64::try_from(u).ok()?;
        return range.contains(&i).then_some(i);
    }
    let number = value.as_f64()?;
    (number.is_finite()
        && number.fract() == 0.0
        && (*range.start() as f64..=*range.end() as f64).contains(&number))
        .then_some(number as i64)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ValidatedBounds {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

impl ValidatedBounds {
    pub(crate) fn within(&self, guard: &Self) -> bool {
        self.left >= guard.left
            && self.top >= guard.top
            && (self.left + self.width) <= (guard.left + guard.width)
            && (self.top + self.height) <= (guard.top + guard.height)
    }
}

fn normalize_bounds_coordinate(raw: &Value, parsed: f64) -> Value {
    if raw.is_i64() || raw.is_u64() {
        return raw.clone();
    }
    const MAX_SAFE_INT: f64 = 9_007_199_254_740_992.0;
    if parsed.fract() == 0.0 && (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&parsed) {
        return json!(parsed as i64);
    }
    json!(parsed)
}

pub(crate) fn parse_validated_bounds(
    value: &Value,
    base_path: &str,
    require_positive_extent: bool,
) -> Result<(ValidatedBounds, JsonObject), (String, String)> {
    let Some(obj) = value.as_object() else {
        return Err((
            base_path.to_string(),
            format!("{base_path} must be an object with left, top, width, and height."),
        ));
    };
    for key in obj.keys() {
        if !matches!(key.as_str(), "left" | "top" | "width" | "height") {
            return Err((
                format!("{base_path}.{key}"),
                format!("Unsupported bounds field '{key}' at {base_path}."),
            ));
        }
    }
    let parse_coord = |field: &str| -> Result<(f64, Value), (String, String)> {
        let Some(raw) = obj.get(field) else {
            return Err((
                format!("{base_path}.{field}"),
                format!("{base_path}.{field} is required."),
            ));
        };
        let Some(num) = raw.as_f64().filter(|n| n.is_finite()) else {
            return Err((
                format!("{base_path}.{field}"),
                format!("{base_path}.{field} must be a finite number."),
            ));
        };
        Ok((num, normalize_bounds_coordinate(raw, num)))
    };
    let (left, left_val) = parse_coord("left")?;
    let (top, top_val) = parse_coord("top")?;
    let (width, width_val) = parse_coord("width")?;
    let (height, height_val) = parse_coord("height")?;
    if require_positive_extent {
        if width <= 0.0 {
            return Err((
                format!("{base_path}.width"),
                format!("{base_path}.width must be greater than 0 for window-region targets."),
            ));
        }
        if height <= 0.0 {
            return Err((
                format!("{base_path}.height"),
                format!("{base_path}.height must be greater than 0 for window-region targets."),
            ));
        }
    } else {
        if width < 0.0 {
            return Err((
                format!("{base_path}.width"),
                format!("{base_path}.width must be >= 0."),
            ));
        }
        if height < 0.0 {
            return Err((
                format!("{base_path}.height"),
                format!("{base_path}.height must be >= 0."),
            ));
        }
    }
    if !(left + width).is_finite() {
        return Err((
            format!("{base_path}.width"),
            format!("{base_path} horizontal extent overflows finite coordinates."),
        ));
    }
    if !(top + height).is_finite() {
        return Err((
            format!("{base_path}.height"),
            format!("{base_path} vertical extent overflows finite coordinates."),
        ));
    }
    let mut normalized = JsonObject::new();
    normalized.insert("left".to_string(), left_val);
    normalized.insert("top".to_string(), top_val);
    normalized.insert("width".to_string(), width_val);
    normalized.insert("height".to_string(), height_val);
    Ok((
        ValidatedBounds {
            left,
            top,
            width,
            height,
        },
        normalized,
    ))
}

fn parse_optional_plan_integer(
    obj: &JsonObject,
    key: &str,
    default: usize,
    range: std::ops::RangeInclusive<i64>,
    input_path: &'static str,
    label: &str,
) -> Result<usize, AutomationPlanError> {
    let Some(value) = obj.get(key) else {
        return Ok(default);
    };
    let parsed = integral_json_i64(value, range.clone()).ok_or_else(|| {
        AutomationPlanError::new(
            input_path,
            format!(
                "{label} must be an integer between {} and {}.",
                range.start(),
                range.end()
            ),
        )
    })?;
    Ok(parsed as usize)
}

pub fn build_automation_plan(args: &JsonObject) -> Result<AutomationPlan, String> {
    build_automation_plan_checked(args).map_err(|err| err.message)
}

fn validate_idempotency_key(args: &JsonObject) -> Result<(), (&'static str, &'static str)> {
    if args.get("replayOnly").is_some_and(|v| !v.is_boolean()) {
        return Err(("$.replayOnly", "replayOnly must be a boolean."));
    }
    if args.get("replayOnly") == Some(&Value::Bool(true)) {
        if args.get("dryRun") == Some(&Value::Bool(true)) {
            return Err(("$.replayOnly", "replayOnly cannot be combined with dryRun=true."));
        }
        if !args.contains_key("idempotencyKey") {
            return Err(("$.idempotencyKey", "replayOnly requires an idempotencyKey."));
        }
    }
    match args.get("idempotencyKey") {
        None => Ok(()),
        Some(Value::String(key)) if !key.trim().is_empty() => Ok(()),
        _ => Err(("$.idempotencyKey", "idempotencyKey must be a non-blank string when provided.")),
    }
}

pub fn build_automation_plan_checked(
    args: &JsonObject,
) -> Result<AutomationPlan, AutomationPlanError> {
    for key in args.keys() {
        if !matches!(
            key.as_str(),
            "goal"
                | "reason"
                | "dryRun"
                | "expectedPlanId"
                | "idempotencyKey"
                | "replayOnly"
                | "recordAudit"
                | "resolve"
                | "action"
                | "verify"
                | "budget"
                | "evidenceLevel"
                | "maxOutputTokens"
        ) {
            return Err(AutomationPlanError::new(
                format!("$.{key}"),
                format!("Unsupported automation.step field '{key}'."),
            ));
        }
    }
    for field in ["dryRun", "recordAudit"] {
        if let Some(value) = args.get(field) && !value.is_boolean() {
            return Err(AutomationPlanError::new(
                format!("$.{field}"),
                format!("automation.step.{field} must be a boolean."),
            ));
        }
    }
    validate_idempotency_key(args)
        .map_err(|(path, message)| AutomationPlanError::new(path, message))?;
    if args.get("recordAudit") == Some(&Value::Bool(true))
        && let Some(key) = args.get("idempotencyKey").and_then(Value::as_str)
        && key.trim().chars().nth(256).is_some()
    {
        return Err(AutomationPlanError::new(
            "$.idempotencyKey",
            "With recordAudit=true, idempotencyKey must be at most 256 characters after trimming.",
        ));
    }
    for (field, path) in [
        ("goal", "$.goal"),
        ("reason", "$.reason"),
        ("expectedPlanId", "$.expectedPlanId"),
    ] {
        if let Some(val) = args.get(field)
            && !val.is_string()
        {
            return Err(AutomationPlanError::new(
                path,
                format!("automation.step.{field} must be a string."),
            ));
        }
    }
    let Some(resolve_args) = args.get("resolve").and_then(Value::as_object) else {
        return Err(AutomationPlanError::new(
            "$.resolve",
            "automation.step requires resolve.",
        ));
    };
    if resolve_args.is_empty() {
        return Err(AutomationPlanError::new(
            "$.resolve",
            "automation.step requires non-empty resolve.",
        ));
    }
    let mut planned_resolve = resolve_args.clone();
    if let Some(timeout_val) = planned_resolve.get_mut("timeoutMs") {
        let Some(timeout_ms) = integral_json_i64(timeout_val, 50..=5000) else {
            return Err(AutomationPlanError::new(
                "$.resolve.timeoutMs",
                "automation.step resolve.timeoutMs must be an integer between 50 and 5000.",
            ));
        };
        *timeout_val = json!(timeout_ms);
    }
    for key in resolve_args.keys() {
        if !matches!(
            key.as_str(),
            "kind"
                | "query"
                | "bounds"
                | "guardBounds"
                | "windowHandleHash"
                | "sessionId"
                | "timeoutMs"
        ) {
            return Err(AutomationPlanError::new(
                format!("$.resolve.{key}"),
                format!("Unsupported automation.step resolve field '{key}'."),
            ));
        }
    }
    let resolve_kind = match resolve_args.get("kind").and_then(Value::as_str) {
        Some(kind)
            if matches!(
                kind,
                "uia" | "dom" | "text" | "ocr" | "image" | "window-region" | "point"
            ) =>
        {
            kind
        }
        _ => {
            return Err(AutomationPlanError::new(
                "$.resolve.kind",
                "automation.step resolve.kind must be one of uia, dom, text, ocr, image, window-region, or point.",
            ));
        }
    };
    if let Some(query_val) = planned_resolve.get_mut("query") {
        if resolve_kind == "uia"
            && let Some(issue) = validate_against_schema(query_val, &UIA_QUERY_SCHEMA, "$.resolve.query")
        {
            return Err(AutomationPlanError::new(issue.path, "Invalid UIA selector in resolve.query."));
        }
        let query = query_val.as_object_mut().ok_or_else(|| {
            AutomationPlanError::new(
                "$.resolve.query",
                "automation.step resolve.query must be an object.",
            )
        })?;
        if resolve_kind == "uia"
            && let Some(value) = query.get("index")
        {
            crate::providers::uia::parse_index(value)
                .map_err(|msg| AutomationPlanError::new("$.resolve.query.index", msg))?;
        } else if resolve_kind == "image"
            && let Some(value) = query.get_mut("minScore")
        {
            let score = crate::providers::vision::parse_min_score_value(value)
                .map_err(|msg| AutomationPlanError::new("$.resolve.query.minScore", msg))?;
            *value = json!(score);
        } else if matches!(resolve_kind, "text" | "ocr") {
            if let Some(value) = query.get_mut("occurrence") {
                let index = crate::providers::ocr::parse_occurrence(value)
                    .map_err(|msg| AutomationPlanError::new("$.resolve.query.occurrence", msg))?;
                *value = json!(index);
            }
            if let Some(value) = query.get_mut("region") {
                let region = crate::providers::screenshot::CaptureRegion::parse(value, "$.resolve.query.region")
                    .map_err(|path| AutomationPlanError::new(path, "Invalid OCR search rectangle in resolve.query.region."))?;
                *value = json!(region);
            }
        }
    }
    if let Some(session_val) = resolve_args.get("sessionId")
        && !session_val.is_string()
    {
        return Err(AutomationPlanError::new(
            "$.resolve.sessionId",
            "automation.step resolve.sessionId must be a string.",
        ));
    }
    let window_hash = resolve_window_hash(resolve_kind, resolve_args).map_err(|err| {
        AutomationPlanError::new(format!("$.resolve.{}", err.field), err.message)
    })?;
    let parsed_bounds = if let Some(bounds_val) = resolve_args.get("bounds") {
        let (bounds, normalized) = parse_validated_bounds(
            bounds_val,
            "$.resolve.bounds",
            resolve_kind == "window-region",
        )
        .map_err(|(path, msg)| AutomationPlanError::new(path, msg))?;
        planned_resolve.insert("bounds".to_string(), Value::Object(normalized));
        Some(bounds)
    } else {
        None
    };
    if let Some(guard_val) = resolve_args.get("guardBounds") {
        let (guard, normalized) = parse_validated_bounds(guard_val, "$.resolve.guardBounds", false)
            .map_err(|(path, msg)| AutomationPlanError::new(path, msg))?;
        planned_resolve.insert("guardBounds".to_string(), Value::Object(normalized));
        if let Some(bounds) = parsed_bounds
            && !bounds.within(&guard)
        {
            return Err(AutomationPlanError::new(
                "$.resolve.bounds",
                "automation.step resolve.bounds must lie within resolve.guardBounds.",
            ));
        }
    }

    let mut action_args = match args.get("action") {
        None => JsonObject::new(),
        Some(Value::Object(obj)) => obj.clone(),
        Some(_) => {
            return Err(AutomationPlanError::new(
                "$.action",
                "automation.step action must be an object.",
            ));
        }
    };
    for key in action_args.keys() {
        if !matches!(
            key.as_str(),
            "type" | "value" | "direction" | "amount" | "timeoutMs"
        ) {
            return Err(AutomationPlanError::new(
                format!("$.action.{key}"),
                format!("Unsupported automation.step action field '{key}'."),
            ));
        }
    }
    let action_type = match action_args.get("type") {
        None if !args.contains_key("action") => "preview".to_string(),
        None => {
            return Err(AutomationPlanError::new(
                "$.action.type",
                "automation.step action requires action.type.",
            ));
        }
        Some(Value::String(raw)) => raw.clone(),
        Some(_) => {
            return Err(AutomationPlanError::new(
                "$.action.type",
                "automation.step action.type must be a string.",
            ));
        }
    };
    if let Some(timeout_val) = action_args.get("timeoutMs") {
        let Some(timeout_ms) = integral_json_i64(timeout_val, 50..=5000) else {
            return Err(AutomationPlanError::new(
                "$.action.timeoutMs",
                "automation.step action.timeoutMs must be an integer between 50 and 5000.",
            ));
        };
        action_args.insert("timeoutMs".to_string(), json!(timeout_ms));
    }
    if let Some(amount_val) = action_args.get("amount") {
        let Some(amount) = integral_json_i64(amount_val, 1..=20) else {
            return Err(AutomationPlanError::new(
                "$.action.amount",
                "automation.step action.amount must be an integer between 1 and 20.",
            ));
        };
        action_args.insert("amount".to_string(), json!(amount));
    }
    if let Some(dir_val) = action_args.get("direction") {
        let Some(dir) = dir_val.as_str() else {
            return Err(AutomationPlanError::new(
                "$.action.direction",
                "automation.step action.direction must be up, down, left, or right.",
            ));
        };
        if !matches!(dir, "up" | "down" | "left" | "right") {
            return Err(AutomationPlanError::new(
                "$.action.direction",
                "automation.step action.direction must be up, down, left, or right.",
            ));
        }
    }
    if let Some(val) = action_args.get("value")
        && !val.is_string()
    {
        return Err(AutomationPlanError::new(
            "$.action.value",
            "automation.step action.value must be a string.",
        ));
    }
    let action_tool_name = match action_type.as_str() {
        "preview" => {
            for forbidden in ["value", "direction", "amount", "timeoutMs"] {
                if action_args.contains_key(forbidden) {
                    return Err(AutomationPlanError::new(
                        format!("$.action.{forbidden}"),
                        format!("automation.step action preview does not accept action.{forbidden}."),
                    ));
                }
            }
            "target.preview"
        }
        "click" => {
            for forbidden in ["value", "direction", "amount"] {
                if action_args.contains_key(forbidden) {
                    return Err(AutomationPlanError::new(
                        format!("$.action.{forbidden}"),
                        format!("automation.step action click does not accept action.{forbidden}."),
                    ));
                }
            }
            "action.click"
        }
        "scroll" => {
            if action_args.contains_key("value") {
                return Err(AutomationPlanError::new(
                    "$.action.value",
                    "automation.step action scroll does not accept action.value.",
                ));
            }
            if !action_args.get("direction").is_some_and(Value::is_string) {
                return Err(AutomationPlanError::new(
                    "$.action.direction",
                    "automation.step action scroll requires action.direction (up, down, left, or right).",
                ));
            }
            "action.scroll"
        }
        "setValue" => {
            for forbidden in ["direction", "amount"] {
                if action_args.contains_key(forbidden) {
                    return Err(AutomationPlanError::new(
                        format!("$.action.{forbidden}"),
                        format!("automation.step action setValue does not accept action.{forbidden}."),
                    ));
                }
            }
            if !action_args.get("value").is_some_and(Value::is_string) {
                return Err(AutomationPlanError::new(
                    "$.action.value",
                    "automation.step action setValue requires action.value.",
                ));
            }
            "action.setValue"
        }
        "select" => {
            for forbidden in ["direction", "amount"] {
                if action_args.contains_key(forbidden) {
                    return Err(AutomationPlanError::new(
                        format!("$.action.{forbidden}"),
                        format!("automation.step action select does not accept action.{forbidden}."),
                    ));
                }
            }
            if !action_args.get("value").is_some_and(Value::is_string) {
                return Err(AutomationPlanError::new(
                    "$.action.value",
                    "automation.step action select requires action.value.",
                ));
            }
            "action.select"
        }
        _ => {
            return Err(AutomationPlanError::new(
                "$.action.type",
                format!("Unsupported automation.step action type: {action_type}"),
            ));
        }
    }
    .to_string();
    let mut action_call_args = action_args.clone();
    action_call_args.remove("type");

    let mut verify_args = match args.get("verify") {
        None => JsonObject::new(),
        Some(Value::Object(obj)) => obj.clone(),
        Some(_) => {
            return Err(AutomationPlanError::new(
                "$.verify",
                "automation.step verify must be an object.",
            ));
        }
    };
    for key in verify_args.keys() {
        if !matches!(
            key.as_str(),
            "preview" | "screenshot" | "region" | "minimizedStrategy" | "expected"
        ) {
            return Err(AutomationPlanError::new(
                format!("$.verify.{key}"),
                format!("Unsupported automation.step verify field '{key}'."),
            ));
        }
    }
    let want_preview = match verify_args.get("preview") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => {
            return Err(AutomationPlanError::new(
                "$.verify.preview",
                "automation.step verify.preview must be a boolean.",
            ));
        }
    };
    let want_screenshot = match verify_args.get("screenshot") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => {
            return Err(AutomationPlanError::new(
                "$.verify.screenshot",
                "automation.step verify.screenshot must be a boolean.",
            ));
        }
    };
    if let Some(region) = verify_args.get_mut("region") {
        if let Some(issue) = validate_against_schema(region, &CAPTURE_REGION_SCHEMA, "$.verify.region") {
            return Err(AutomationPlanError::new(
                issue.path,
                "verify.region requires nonnegative integer offsets and positive integer dimensions in pixels.",
            ));
        }
        if !want_screenshot || resolve_kind == "dom" {
            return Err(AutomationPlanError::new(
                "$.verify.region",
                "verify.region requires verify.screenshot=true and a native window target.",
            ));
        }
        if matches!(resolve_kind, "point" | "window-region") && window_hash.is_none()
            && !resolve_args.get("sessionId").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty())
        {
            return Err(AutomationPlanError::new(
                "$.verify.region",
                "For point or window-region verification, supply resolve.windowHandleHash or a window-scoped resolve.sessionId.",
            ));
        }
        // JSON Schema also accepts integral floats. Bind the plan to pixel coordinates.
        for pixel in region.as_object_mut().unwrap().values_mut() {
            *pixel = json!(pixel.as_f64().unwrap() as u32);
        }
    }
    let verify_region = verify_args.get("region").cloned();
    let verify_minimized_strategy = match verify_args.get("minimizedStrategy") {
        None => "report_only".to_string(),
        Some(Value::String(raw)) if matches!(raw.as_str(), "report_only" | "background_wake") => {
            raw.clone()
        }
        Some(_) => {
            return Err(AutomationPlanError::new(
                "$.verify.minimizedStrategy",
                "automation.step verify.minimizedStrategy must be report_only or background_wake.",
            ));
        }
    };
    let expected_window = match verify_args.get("expected") {
        None => None,
        Some(Value::Object(obj)) if obj.is_empty() => None,
        Some(expected) => {
            if let Some(issue) = validate_against_schema(expected, &EXPECTED_CONDITION_SCHEMA, "$.verify.expected") {
                return Err(AutomationPlanError::new(
                    issue.path,
                    "Use a nonempty window query for window_present/window_absent. For UIA conditions supply query.windowHandleHash and a control selector; supply expectedToggleState only for uia_toggle_state, expectedExpansionState only for uia_expansion_state, at least one minimumRangeValue/maximumRangeValue bound only for uia_range_value, and expectedValue only for uia_value_equals.",
                ));
            }
            let expected_args = expected.as_object().unwrap();
            validate_value_wait(expected_args).map_err(|error| AutomationPlanError::new(
                format!("$.verify.expected{}", error.input_path.trim_start_matches('$')), error.message,
            ))?;
            validate_range_wait(expected_args).map_err(|error| AutomationPlanError::new(
                format!("$.verify.expected{}", error.input_path.trim_start_matches('$')), error.message,
            ))?;
            Some(expected.clone())
        }
    };
    let budget_args = match args.get("budget") {
        None => JsonObject::new(),
        Some(Value::Object(obj)) => obj.clone(),
        Some(_) => {
            return Err(AutomationPlanError::new(
                "$.budget",
                "automation.step budget must be an object.",
            ));
        }
    };
    for key in budget_args.keys() {
        if !matches!(key.as_str(), "maxSteps" | "maxScreenshots") {
            return Err(AutomationPlanError::new(
                format!("$.budget.{key}"),
                format!("Unsupported automation.step budget field '{key}'."),
            ));
        }
    }
    let max_steps = parse_optional_plan_integer(
        &budget_args,
        "maxSteps",
        4,
        1..=4,
        "$.budget.maxSteps",
        "automation.step budget.maxSteps",
    )?;
    let max_screenshots = parse_optional_plan_integer(
        &budget_args,
        "maxScreenshots",
        1,
        0..=1,
        "$.budget.maxScreenshots",
        "automation.step budget.maxScreenshots",
    )?;
    // Geometry targets cannot be resolved without bounds. Keep this check after
    // action, verify and budget validation so their more specific errors win.
    if parsed_bounds.is_none() && matches!(resolve_kind, "point" | "window-region") {
        return Err(AutomationPlanError::new(
            "$.resolve.bounds",
            format!("automation.step resolve.kind={resolve_kind} requires resolve.bounds."),
        ));
    }
    let verify_preview = want_preview && action_type != "preview";
    let planned_screenshots = usize::from(want_screenshot);

    let mut planned_tools = vec!["target.resolve".to_string(), action_tool_name.clone()];
    if verify_preview {
        planned_tools.push("target.preview".to_string());
    }
    if expected_window.is_some() {
        planned_tools.push("observe.waitFor".to_string());
    }
    if planned_screenshots > 0 {
        planned_tools.push("screenshot.capture".to_string());
    }

    let planned_step_results: Vec<JsonObject> = planned_tools
        .iter()
        .enumerate()
        .map(|(index, tool)| {
            let mut obj = JsonObject::new();
            obj.insert("index".to_string(), json!(index));
            obj.insert("tool".to_string(), json!(tool));
            obj.insert("planned".to_string(), json!(true));
            obj
        })
        .collect();

    let mut plan_input = JsonObject::new();
    plan_input.insert("resolve".to_string(), Value::Object(planned_resolve));
    plan_input.insert("action".to_string(), Value::Object(action_args));
    plan_input.insert("verify".to_string(), Value::Object(verify_args));
    plan_input.insert(
        "budget".to_string(),
        json!({
            "maxSteps": max_steps,
            "maxScreenshots": max_screenshots,
            "plannedSteps": planned_tools.len(),
            "plannedScreenshots": planned_screenshots,
        }),
    );
    let mut plan_input_fields: Vec<String> = plan_input.keys().cloned().collect();
    plan_input_fields.sort();
    let current_plan_id = plan_id(&Value::Object(plan_input));

    Ok(AutomationPlan {
        action_type,
        action_tool_name,
        action_call_args,
        verify_preview,
        verify_screenshot: want_screenshot,
        verify_region,
        verify_minimized_strategy,
        expected_window,
        max_steps,
        max_screenshots,
        planned_steps: planned_tools.len(),
        planned_screenshots,
        planned_tools,
        planned_step_results,
        plan_input_fields,
        current_plan_id,
    })
}

#[derive(Debug, Clone)]
pub struct WorkflowStep {
    pub tool: String,
    pub arguments: JsonObject,
    pub session_from_step: Option<usize>,
    pub window_from_step: Option<usize>,
    pub target_from_step: Option<usize>,
    pub always_run: bool,
}

#[derive(Debug, Clone)]
pub struct WorkflowPlan {
    pub steps: Vec<WorkflowStep>,
    pub planned_tools: Vec<String>,
    pub plan_input_fields: Vec<String>,
    pub current_plan_id: String,
    pub applied_patch_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowPlanError {
    pub input_path: String,
    pub message: String,
}

impl WorkflowPlanError {
    fn new(input_path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            input_path: input_path.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for WorkflowPlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub fn build_workflow_plan(args: &JsonObject) -> Result<WorkflowPlan, String> {
    build_workflow_plan_checked(args).map_err(|err| err.message)
}

pub fn build_workflow_plan_checked(
    args: &JsonObject,
) -> Result<WorkflowPlan, WorkflowPlanError> {
    for key in args.keys() {
        if !matches!(
            key.as_str(),
            "steps"
                | "recoveryPatches"
                | "dryRun"
                | "expectedPlanId"
                | "idempotencyKey"
                | "replayOnly"
                | "recoveryPatchSourceAuditId"
                | "acknowledgeIntrusive"
                | "reason"
                | "evidenceLevel"
                | "maxOutputTokens"
        ) {
            return Err(WorkflowPlanError::new(
                format!("$.{key}"),
                format!("Unsupported workflow.run field '{key}'."),
            ));
        }
    }
    validate_idempotency_key(args)
        .map_err(|(path, message)| WorkflowPlanError::new(path, message))?;
    let Some(raw_steps) = args.get("steps").and_then(Value::as_array) else {
        return Err(WorkflowPlanError::new(
            "$.steps",
            "workflow.run requires 1-20 steps.",
        ));
    };
    if raw_steps.is_empty() || raw_steps.len() > WORKFLOW_MAX_STEPS {
        return Err(WorkflowPlanError::new(
            "$.steps",
            "workflow.run requires 1-20 steps.",
        ));
    }

    let mut steps = Vec::with_capacity(raw_steps.len());
    for (step_idx, raw) in raw_steps.iter().enumerate() {
        let Some(obj) = raw.as_object() else {
            return Err(WorkflowPlanError::new(
                format!("$.steps[{step_idx}]"),
                "Each workflow step must be an object.",
            ));
        };
        for key in obj.keys() {
            if !matches!(key.as_str(), "tool" | "arguments" | "sessionFromStep" | "windowFromStep" | "targetFromStep" | "alwaysRun") {
                return Err(WorkflowPlanError::new(
                    format!("$.steps[{step_idx}].{key}"),
                    format!("Unsupported workflow step field '{key}'."),
                ));
            }
        }
        let tool = obj
            .get("tool")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !is_workflow_allowlisted(&tool) {
            return Err(WorkflowPlanError::new(
                format!("$.steps[{step_idx}].tool"),
                format!("Workflow step tool '{tool}' is not allowlisted."),
            ));
        }
        let arguments = match obj.get("arguments") {
            None => JsonObject::new(),
            Some(raw_args) if raw_args.is_object() => strip_response_control_args(raw_args),
            Some(_) => {
                return Err(WorkflowPlanError::new(
                    format!("$.steps[{step_idx}].arguments"),
                    "Each workflow step arguments field must be an object.",
                ));
            }
        };
        if obj.contains_key("targetFromStep")
            && (obj.contains_key("sessionFromStep") || obj.contains_key("windowFromStep")) {
            return Err(WorkflowPlanError::new(
                format!("$.steps[{step_idx}].targetFromStep"), "Choose targetFromStep, windowFromStep or sessionFromStep, not multiple bindings.",
            ));
        }
        let session_from_step = match obj.get("sessionFromStep") {
            None => None,
            Some(value) => {
                let path = format!("$.steps[{step_idx}].sessionFromStep");
                if !matches!(tool.as_str(),
                    "observe.snapshot" | "observe.events" | "observe.waitFor" | "observe.stop" | "target.resolve"
                ) {
                    return Err(WorkflowPlanError::new(
                        path, "Only observe.snapshot, observe.events, observe.waitFor, observe.stop and target.resolve accept sessionFromStep.",
                    ));
                }
                let Some(index) = integral_json_i64(value, 0..=(step_idx as i64 - 1)) else {
                    return Err(WorkflowPlanError::new(
                        path, "sessionFromStep must be the zero-based index of an earlier step.",
                    ));
                };
                Some(index as usize)
            }
        };
        let window_from_step = match obj.get("windowFromStep") {
            None => None,
            Some(value) => {
                let path = format!("$.steps[{step_idx}].windowFromStep");
                if !matches!(tool.as_str(), "observe.start" | "observe.waitFor" | "screenshot.capture" | "ocr.read" | "target.resolve" | "target.list" | "window.setBounds") {
                    return Err(WorkflowPlanError::new(path, "Only observe.start, observe.waitFor, screenshot.capture, ocr.read, target.resolve, target.list and window.setBounds accept windowFromStep."));
                }
                if session_from_step.is_some() {
                    return Err(WorkflowPlanError::new(path, "Choose windowFromStep or sessionFromStep, not both."));
                }
                let Some(index) = integral_json_i64(value, 0..=(step_idx as i64 - 1)) else {
                    return Err(WorkflowPlanError::new(
                        path, "windowFromStep must be the zero-based index of an earlier step.",
                    ));
                };
                Some(index as usize)
            }
        };
        let target_from_step = match obj.get("targetFromStep") {
            None => None,
            Some(value) => {
                let path = format!("$.steps[{step_idx}].targetFromStep");
                if !matches!(tool.as_str(), "target.read" | "target.preview" | "target.list" | "screenshot.capture" | "action.interact" | "action.setValue" | "action.select") {
                    return Err(WorkflowPlanError::new(path, "Only target.read, target.preview, target.list, screenshot.capture, action.interact, action.setValue and action.select accept targetFromStep."));
                }
                let Some(index) = integral_json_i64(value, 0..=(step_idx as i64 - 1)) else {
                    return Err(WorkflowPlanError::new(path, "targetFromStep must be the zero-based index of an earlier target.resolve step."));
                };
                Some(index as usize)
            }
        };
        let always_run = match obj.get("alwaysRun") {
            None => false,
            Some(Value::Bool(flag)) if tool == "observe.stop" && session_from_step.is_some() => *flag,
            Some(_) => return Err(WorkflowPlanError::new(
                format!("$.steps[{step_idx}].alwaysRun"),
                "alwaysRun must be a boolean on an observe.stop step with sessionFromStep.",
            )),
        };
        steps.push(WorkflowStep { tool, arguments, session_from_step, window_from_step, target_from_step, always_run });
    }

    let mut applied_patch_count = 0usize;
    if let Some(raw_patches) = args.get("recoveryPatches") {
        let Some(patches) = raw_patches.as_array() else {
            return Err(WorkflowPlanError::new(
                "$.recoveryPatches",
                "workflow.run recoveryPatches must be an array.",
            ));
        };
        if patches.len() > 8 {
            return Err(WorkflowPlanError::new(
                "$.recoveryPatches",
                "workflow.run recoveryPatches must contain at most 8 patches.",
            ));
        }
        let mut patched_indices = HashSet::new();
        for (patch_idx, patch) in patches.iter().enumerate() {
            let Some(pobj) = patch.as_object() else {
                return Err(WorkflowPlanError::new(
                    format!("$.recoveryPatches[{patch_idx}]"),
                    "Each recoveryPatch must be an object.",
                ));
            };
            for key in pobj.keys() {
                if !matches!(key.as_str(), "stepIndex" | "arguments") {
                    return Err(WorkflowPlanError::new(
                        format!("$.recoveryPatches[{patch_idx}].{key}"),
                        format!("Unsupported recoveryPatch field '{key}'."),
                    ));
                }
            }
            let Some(idx) = pobj
                .get("stepIndex")
                .and_then(|v| integral_json_i64(v, 0..=19))
            else {
                return Err(WorkflowPlanError::new(
                    format!("$.recoveryPatches[{patch_idx}].stepIndex"),
                    "recoveryPatch requires integer stepIndex between 0 and 19.",
                ));
            };
            let idx = idx as usize;
            if idx >= steps.len() {
                return Err(WorkflowPlanError::new(
                    format!("$.recoveryPatches[{patch_idx}].stepIndex"),
                    format!("recoveryPatch stepIndex {idx} is out of range."),
                ));
            }
            if !patched_indices.insert(idx) {
                return Err(WorkflowPlanError::new(
                    format!("$.recoveryPatches[{patch_idx}].stepIndex"),
                    format!("Duplicate recoveryPatch for stepIndex {idx}."),
                ));
            }
            if let Some(raw_updates) = pobj.get("arguments") {
                let Some(arg_updates) = raw_updates.as_object() else {
                    return Err(WorkflowPlanError::new(
                        format!("$.recoveryPatches[{patch_idx}].arguments"),
                        "recoveryPatch arguments must be an object.",
                    ));
                };
                for (k, v) in arg_updates {
                    if matches!(k.as_str(), "evidenceLevel" | "maxOutputTokens") {
                        continue;
                    }
                    steps[idx].arguments.insert(k.clone(), v.clone());
                }
            }
            applied_patch_count += 1;
        }
    }

    // Check the final arguments: patches must not redirect a bound step.
    let mut stopped = HashSet::new();
    for (index, step) in steps.iter().enumerate() {
        if step.tool == "observe.waitFor" {
            validate_clipboard_wait(&step.arguments).map_err(|error| WorkflowPlanError::new(
                format!("$.steps[{index}].arguments{}", error.input_path.trim_start_matches('$')), error.message))?;
            if step.arguments.get("condition").and_then(Value::as_str) == Some("clipboard_changed") {
                for (field, bound) in [("sessionFromStep", step.session_from_step.is_some()),
                    ("windowFromStep", step.window_from_step.is_some())] {
                    if bound { return Err(WorkflowPlanError::new(format!("$.steps[{index}].{field}"),
                        "Clipboard waits do not accept native session or window bindings.")); }
                }
            }
        }
        if step.tool == "screenshot.capture" && step.arguments.get("saveFile") == Some(&Value::Bool(false)) {
            return Err(WorkflowPlanError::new(
                format!("$.steps[{index}].arguments.saveFile"),
                "Workflow screenshot steps require saved-file output; use a direct screenshot.capture for saveFile=false.",
            ));
        }
        if step.tool == "observe.waitFor"
            && matches!(step.arguments.get("condition").and_then(Value::as_str),
                Some("dom_present" | "dom_absent" | "dom_value_equals" | "dom_expansion_state" | "dom_enabled" | "dom_disabled"))
        {
            for (field, bound) in [("sessionFromStep", step.session_from_step.is_some()),
                ("windowFromStep", step.window_from_step.is_some())] {
                if bound {
                    return Err(WorkflowPlanError::new(
                        format!("$.steps[{index}].{field}"),
                        "DOM waits use page selectors and do not accept native session or window bindings.",
                    ));
                }
            }
        }
        if let Some(source) = step.target_from_step {
            let resolve = &steps[source];
            if resolve.tool != "target.resolve" {
                return Err(WorkflowPlanError::new(
                    format!("$.steps[{index}].targetFromStep"), "Reference an earlier target.resolve step.",
                ));
            }
            for field in ["targetId", "windowHandleHash"] {
                if step.arguments.contains_key(field) {
                    return Err(WorkflowPlanError::new(
                        format!("$.steps[{index}].arguments.{field}"), "Omit explicit target and window IDs when using targetFromStep.",
                    ));
                }
            }
            if step.tool == "target.list" {
                if step.arguments.contains_key("rootTargetId") {
                    return Err(WorkflowPlanError::new(
                        format!("$.steps[{index}].arguments.rootTargetId"),
                        "Omit rootTargetId when targetFromStep selects the container.",
                    ));
                }
                let session_scoped = resolve.session_from_step.is_some_and(|session| {
                    let start = &steps[session];
                    start.window_from_step.is_some() || start.arguments.get("windowHandleHash")
                        .or_else(|| start.arguments.get("hints")?.get("windowHandleHash"))
                        .and_then(Value::as_str).is_some_and(|hash| !hash.trim().is_empty())
                });
                let scoped = resolve.window_from_step.is_some() || session_scoped
                    || resolve_window_hash("uia", &resolve.arguments).ok().flatten().is_some();
                if resolve.arguments.get("kind").and_then(Value::as_str) != Some("uia") || !scoped {
                    return Err(WorkflowPlanError::new(
                        format!("$.steps[{index}].targetFromStep"),
                        "target.list requires a window-scoped UIA target.resolve source.",
                    ));
                }
            }
            if matches!(step.tool.as_str(), "action.setValue" | "action.select")
                && !matches!(resolve.arguments.get("kind").and_then(Value::as_str), Some("uia" | "dom"))
            {
                return Err(WorkflowPlanError::new(
                    format!("$.steps[{index}].targetFromStep"),
                    "Form actions require a DOM or UIA target.resolve source.",
                ));
            }
            if step.tool == "action.interact" && matches!(step.arguments.get("action").and_then(Value::as_str), Some("setToggleState" | "setScrollPercent")) {
                let scoped = resolve.window_from_step.is_some() || resolve.session_from_step.is_some()
                    || resolve_window_hash("uia", &resolve.arguments).ok().flatten().is_some();
                if resolve.arguments.get("kind").and_then(Value::as_str) != Some("uia") || !scoped {
                    return Err(WorkflowPlanError::new(
                        format!("$.steps[{index}].targetFromStep"),
                        "This state-setting action requires a window-scoped UIA target.resolve source.",
                    ));
                }
            }
            if step.tool == "target.read" {
                let scoped = resolve.window_from_step.is_some() || resolve.session_from_step.is_some()
                    || resolve_window_hash("uia", &resolve.arguments).ok().flatten().is_some();
                let kind = resolve.arguments.get("kind").and_then(Value::as_str);
                if kind != Some("dom") && (kind != Some("uia") || !scoped) {
                    return Err(WorkflowPlanError::new(
                        format!("$.steps[{index}].targetFromStep"), "target.read requires a DOM or window-scoped UIA target.resolve source.",
                    ));
                }
                if kind == Some("dom") {
                    if step.arguments.contains_key("textOffset") {
                        return Err(WorkflowPlanError::new(
                            format!("$.steps[{index}].arguments.textOffset"),
                            "DOM target.read does not support textOffset, including zero.",
                        ));
                    }
                    if step.arguments.get("textScope").and_then(Value::as_str) == Some("selection") {
                        return Err(WorkflowPlanError::new(
                            format!("$.steps[{index}].arguments.textScope"),
                            "DOM target.read supports document text only, not selection.",
                        ));
                    }
                    for field in ["includeRangeValue"] {
                        if step.arguments.get(field) == Some(&Value::Bool(true)) {
                            return Err(WorkflowPlanError::new(
                                format!("$.steps[{index}].arguments.{field}"),
                                "DOM target.read supports form state, optional value, document text and element scroll metrics.",
                            ));
                        }
                    }
                }
            }
        }
        if let Some(source) = step.window_from_step {
            if step.tool == "target.list" && step.arguments.contains_key("rootTargetId") {
                return Err(WorkflowPlanError::new(
                    format!("$.steps[{index}].arguments.rootTargetId"),
                    "Omit rootTargetId when windowFromStep selects the window.",
                ));
            }
            let lookup = &steps[source];
            if lookup.tool == "window.list"
                && lookup.arguments.get("offset").and_then(Value::as_f64).is_some_and(|offset| offset > 0.0)
            {
                return Err(WorkflowPlanError::new(
                    format!("$.steps[{source}].arguments.offset"),
                    "A later window.list page cannot establish a unique match for windowFromStep. Omit offset or set it to zero.",
                ));
            }
            let filtered = match lookup.tool.as_str() {
                "window.list" => ["windowHandleHash", "processName", "processId", "titleContains", "titleExact", "className"]
                    .iter().any(|key| lookup.arguments.contains_key(*key)),
                // The wait schema requires a window selector and checks its fields during preflight.
                "observe.waitFor" => lookup.arguments.get("condition").and_then(Value::as_str) == Some("window_present"),
                _ => false,
            };
            if !filtered {
                return Err(WorkflowPlanError::new(
                    format!("$.steps[{index}].windowFromStep"),
                    "Reference an earlier filtered window.list or observe.waitFor with condition=window_present.",
                ));
            }
            if matches!(step.tool.as_str(), "screenshot.capture" | "ocr.read" | "target.list" | "window.setBounds") && step.arguments.contains_key("targetId") {
                return Err(WorkflowPlanError::new(
                    format!("$.steps[{index}].arguments.targetId"),
                    "Omit targetId when windowFromStep selects the window.",
                ));
            }
            if step.arguments.contains_key("sessionId") {
                return Err(WorkflowPlanError::new(
                    format!("$.steps[{index}].arguments.sessionId"),
                    "Omit sessionId when windowFromStep selects the window.",
                ));
            }
            if step.tool == "target.resolve" && step.arguments.get("kind").and_then(Value::as_str) == Some("dom") {
                return Err(WorkflowPlanError::new(
                    format!("$.steps[{index}].arguments.kind"),
                    "DOM targets use page selectors. Omit windowFromStep.",
                ));
            }
            if step.tool == "observe.waitFor"
                && matches!(step.arguments.get("condition").and_then(Value::as_str), Some("window_present" | "window_absent"))
            {
                return Err(WorkflowPlanError::new(
                    format!("$.steps[{index}].arguments.condition"),
                    "Use windowFromStep for a UIA, text, image or frame wait, not a window search.",
                ));
            }
            if step.arguments.contains_key("requestKey") {
                return Err(WorkflowPlanError::new(
                    format!("$.steps[{index}].arguments.requestKey"),
                    "Omit requestKey with windowFromStep. Use workflow idempotencyKey for retries.",
                ));
            }
        }
        if step.window_from_step.is_some()
            || step.session_from_step.is_some_and(|source| steps[source].window_from_step.is_some())
        {
            for (field, value) in [
                ("windowHandleHash", step.arguments.get("windowHandleHash")),
                ("hints.windowHandleHash", step.arguments.get("hints").and_then(|v| v.get("windowHandleHash"))),
                ("query.windowHandleHash", step.arguments.get("query").and_then(|v| v.get("windowHandleHash"))),
            ] {
                if value.is_some() {
                    return Err(WorkflowPlanError::new(
                        format!("$.steps[{index}].arguments.{field}"),
                        "Omit window hashes when windowFromStep selects the window.",
                    ));
                }
            }
        }
        let Some(source) = step.session_from_step else { continue };
        let start = &steps[source];
        if start.tool != "observe.start" || start.arguments.contains_key("requestKey") {
            return Err(WorkflowPlanError::new(
                format!("$.steps[{index}].sessionFromStep"),
                "Reference an earlier observe.start without requestKey. Use workflow idempotencyKey for retries.",
            ));
        }
        if step.arguments.contains_key("sessionId") {
            return Err(WorkflowPlanError::new(
                format!("$.steps[{index}].arguments.sessionId"),
                "Omit sessionId when using sessionFromStep.",
            ));
        }
        if stopped.contains(&source) {
            return Err(WorkflowPlanError::new(
                format!("$.steps[{index}].sessionFromStep"),
                "Cannot reference a session after its observe.stop step.",
            ));
        }
        if step.tool == "observe.stop" {
            stopped.insert(source);
        }
    }

    let planned_tools: Vec<String> = steps.iter().map(|s| s.tool.clone()).collect();
    let plan_steps: Vec<Value> = steps
        .iter()
        .map(|s| {
            let mut item = json!({ "tool": s.tool, "arguments": s.arguments });
            if let Some(source) = s.session_from_step {
                item["sessionFromStep"] = json!(source);
            }
            if let Some(source) = s.window_from_step {
                item["windowFromStep"] = json!(source);
            }
            if let Some(source) = s.target_from_step {
                item["targetFromStep"] = json!(source);
            }
            if s.always_run {
                item["alwaysRun"] = json!(true);
            }
            item
        })
        .collect();
    let mut plan_input = JsonObject::new();
    plan_input.insert("steps".to_string(), Value::Array(plan_steps));
    plan_input.insert("serial".to_string(), json!(true));
    plan_input.insert("maxSteps".to_string(), json!(WORKFLOW_MAX_STEPS));
    plan_input.insert(
        "appliedRecoveryPatchCount".to_string(),
        json!(applied_patch_count),
    );
    let mut plan_input_fields: Vec<String> = plan_input.keys().cloned().collect();
    plan_input_fields.sort();
    let current_plan_id = plan_id(&Value::Object(plan_input));

    Ok(WorkflowPlan {
        steps,
        planned_tools,
        plan_input_fields,
        current_plan_id,
        applied_patch_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_clipboard_wait_validates_patched_baseline_and_rejects_bindings() {
        for baseline in [json!(1), json!(u32::MAX), json!(41.0)] {
            let args = json!({"steps":[{"tool":"observe.waitFor","arguments":{"condition":"clipboard_changed","sinceSequenceNumber":baseline}}]});
            assert!(build_workflow_plan_checked(args.as_object().unwrap()).is_ok(), "{args}");
        }
        for (binding, source) in [
            ("sessionFromStep", json!({"tool":"observe.start","arguments":{"windowHandleHash":"fixture"}})),
            ("windowFromStep", json!({"tool":"window.list","arguments":{"className":"Fixture"}})),
        ] {
            let mut args = json!({"steps":[source,{"tool":"observe.waitFor","arguments":{"condition":"clipboard_changed","sinceSequenceNumber":41}}]});
            args["steps"][1][binding] = json!(0);
            assert_eq!(build_workflow_plan_checked(args.as_object().unwrap()).unwrap_err().input_path, format!("$.steps[1].{binding}"));
        }
        for (patch, field) in [
            (json!({"sinceSequenceNumber":0}), "sinceSequenceNumber"),
            (json!({"query":{}}), "query"),
            (json!({"condition":"window_present"}), "sinceSequenceNumber"),
        ] {
            let args = json!({"steps":[{"tool":"observe.waitFor","arguments":{"condition":"clipboard_changed","sinceSequenceNumber":41}}],
                "recoveryPatches":[{"stepIndex":0,"arguments":patch}]});
            assert_eq!(build_workflow_plan_checked(args.as_object().unwrap()).unwrap_err().input_path, format!("$.steps[0].arguments.{field}"));
        }
    }

    #[test]
    fn window_bounds_parse_preserves_integral_coordinates_at_i32_edges() {
        for (args, expected) in [
            (json!({"windowHandleHash":"fixture","left":-100.0,"top":40.0,"width":800.0,"height":600.0}), [-100,40,800,600]),
            (json!({"windowHandleHash":"fixture","left":i32::MIN,"top":0,"width":i32::MAX,"height":i32::MAX}), [i32::MIN,0,i32::MAX,i32::MAX]),
            (json!({"windowHandleHash":"fixture","left":i32::MAX-1,"top":i32::MIN,"width":1,"height":1}), [i32::MAX-1,i32::MIN,1,1]),
        ] {
            assert_eq!(parse_window_bounds(args.as_object().unwrap()).unwrap(), expected);
        }
    }

    #[test]
    fn stable_json_and_plan_id_are_key_order_independent() {
        let a = json!({ "b": 1, "a": { "z": true, "m": [1, 2] } });
        let b = json!({ "a": { "m": [1, 2], "z": true }, "b": 1 });
        assert_eq!(stable_json(&a), stable_json(&b));
        assert_eq!(plan_id(&a), plan_id(&b));
    }

    #[test]
    fn plan_diff_builds_structured_mismatch_and_match_evidence() {
        let tools = vec!["observe.snapshot".to_string()];
        let fields = vec!["steps".to_string()];
        let mismatch = plan_diff(
            "changed",
            "workflow.run",
            "plan_curr",
            "plan_old",
            "idem_1",
            &tools,
            &fields,
            "plan changed",
            "expectedPlanId",
            json!("plan_curr"),
            true,
        );
        assert_eq!(mismatch["status"], json!("changed"));
        assert_eq!(mismatch["changed"], json!(true));
        assert_eq!(mismatch["currentPlanId"], json!("plan_curr"));
        assert_eq!(mismatch["expectedPlanId"], json!("plan_old"));
        assert_eq!(mismatch["idempotencyBindingAffected"], json!(true));
        assert_eq!(mismatch["nextInputFeasible"], json!(true));

        let matched = plan_diff(
            "matched",
            "workflow.run",
            "plan_curr",
            "plan_curr",
            "idem_1",
            &tools,
            &fields,
            "matched",
            "",
            Value::Null,
            false,
        );
        assert_eq!(matched["status"], json!("matched"));
        assert_eq!(matched["changed"], json!(false));
    }

    #[test]
    fn workflow_dom_waits_reject_native_bindings_after_recovery_patches() {
        let plan = |args: Value| build_workflow_plan_checked(args.as_object().unwrap());
        let wait_args = json!({"condition":"dom_expansion_state","expectedExpansionState":"expanded",
            "query":{"selector":"details"}});
        let plain = json!({"steps":[{"tool":"observe.waitFor","arguments":wait_args}]});
        assert!(plan(plain).is_ok());
        for (binding, source) in [
            ("sessionFromStep",json!({"tool":"observe.start","arguments":{"windowHandleHash":"w"}})),
            ("windowFromStep",json!({"tool":"window.list","arguments":{"className":"Dialog"}})),
        ] {
            for condition in ["dom_present","dom_absent","dom_value_equals","dom_expansion_state","dom_enabled","dom_disabled"] {
                let mut args = json!({"steps":[source,{"tool":"observe.waitFor","arguments":wait_args}]});
                args["steps"][1][binding] = json!(0);
                args["steps"][1]["arguments"]["condition"] = json!(condition);
                assert_eq!(plan(args.clone()).unwrap_err().input_path, format!("$.steps[1].{binding}"));
                args["steps"][1]["arguments"] = json!({"condition":"uia_expansion_state",
                    "expectedExpansionState":"expanded","query":{"automationId":"tree"}});
                args["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{"condition":condition}}]);
                assert_eq!(plan(args).unwrap_err().input_path, format!("$.steps[1].{binding}"));
            }
        }
    }

    #[test]
    fn workflow_allowlist_and_empty_steps_validation() {
        assert!(is_workflow_allowlisted("observe.snapshot"));
        assert!(is_workflow_allowlisted("exec.run"));
        assert!(is_workflow_allowlisted("automation.step"));
        assert!(!is_workflow_allowlisted("workflow.run"));
        assert!(!is_workflow_allowlisted("nonexistent.tool"));
        let mut args = JsonObject::new();
        args.insert("steps".to_string(), json!([]));
        let err = build_workflow_plan(&args).unwrap_err();
        assert!(!err.is_empty());
    }

    #[test]
    fn automation_plan_validates_action_and_budget_contracts_and_normalizes_integral_floats() {
        let point_bounds = json!({ "kind": "point", "bounds": { "left": 1, "top": 2, "width": 0, "height": 0 } });
        let int_plan = build_automation_plan_checked(
            json!({
                "resolve": point_bounds,
                "action": { "type": "scroll", "direction": "down", "amount": 5, "timeoutMs": 500 },
                "budget": { "maxSteps": 3, "maxScreenshots": 0 },
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        let float_plan = build_automation_plan_checked(
            json!({
                "resolve": point_bounds,
                "action": { "type": "scroll", "direction": "down", "amount": 5.0, "timeoutMs": 500.0 },
                "budget": { "maxSteps": 3.0, "maxScreenshots": 0.0 },
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        assert_eq!(int_plan.max_steps, 3);
        assert_eq!(int_plan.max_screenshots, 0);
        assert_eq!(int_plan.current_plan_id, float_plan.current_plan_id);
        assert_eq!(
            float_plan.action_call_args,
            json!({ "direction": "down", "amount": 5, "timeoutMs": 500 })
                .as_object()
                .cloned()
                .unwrap()
        );

        for (args, expected_path) in [
            (
                json!({ "resolve": { "kind": "point" }, "unknownTop": 1 }),
                "$.unknownTop",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "click", "extra": true } }),
                "$.action.extra",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "preview", "timeoutMs": 500 } }),
                "$.action.timeoutMs",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "click", "direction": "up" } }),
                "$.action.direction",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "scroll", "direction": "up", "value": "x" } }),
                "$.action.value",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "setValue", "value": "x", "amount": 2 } }),
                "$.action.amount",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "select", "value": "x", "direction": "down" } }),
                "$.action.direction",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "budget": { "extraBudget": 1 } }),
                "$.budget.extraBudget",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "scroll" } }),
                "$.action.direction",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "scroll", "direction": "sideways" } }),
                "$.action.direction",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "scroll", "direction": "up", "amount": 2.5 } }),
                "$.action.amount",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "scroll", "direction": "up", "amount": 0 } }),
                "$.action.amount",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "scroll", "direction": "up", "amount": 21 } }),
                "$.action.amount",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "click", "timeoutMs": 49 } }),
                "$.action.timeoutMs",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "click", "timeoutMs": 50.5 } }),
                "$.action.timeoutMs",
            ),
            (
                json!({ "resolve": { "kind": "point", "timeoutMs": 50.5 }, "action": { "type": "preview" } }),
                "$.resolve.timeoutMs",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "preview" }, "budget": { "maxSteps": 0 } }),
                "$.budget.maxSteps",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "preview" }, "budget": { "maxSteps": 5 } }),
                "$.budget.maxSteps",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "preview" }, "budget": { "maxSteps": 2.5 } }),
                "$.budget.maxSteps",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "preview" }, "budget": { "maxScreenshots": -1 } }),
                "$.budget.maxScreenshots",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "preview" }, "budget": { "maxScreenshots": 2 } }),
                "$.budget.maxScreenshots",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "action": { "type": "preview" }, "budget": { "maxScreenshots": 0.5 } }),
                "$.budget.maxScreenshots",
            ),
        ] {
            let err = build_automation_plan_checked(args.as_object().unwrap()).unwrap_err();
            assert_eq!(err.input_path, expected_path, "{args}");
        }
    }

    #[test]
    fn workflow_target_bindings_validate_sources_conflicts_and_plan_identity() {
        let plan = |args: Value| build_workflow_plan_checked(args.as_object().unwrap());
        let resolve = json!({"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}});
        let from = |index: Value| plan(json!({"steps":[resolve, resolve, {"tool":"target.read","targetFromStep":index}]}));
        let original = from(json!(0)).unwrap().current_plan_id;
        assert_eq!(from(json!(0.0)).unwrap().current_plan_id, original);
        assert_ne!(from(json!(1)).unwrap().current_plan_id, original);
        for index in [json!(-1),json!(0.5),json!("0"),json!(null),json!(2),json!(3)] {
            assert_eq!(from(index).unwrap_err().input_path, "$.steps[2].targetFromStep");
        }
        for tool in ["target.read", "target.preview", "target.list", "screenshot.capture", "action.interact", "action.setValue", "action.select"] {
            let consumer = json!({"tool":tool,"targetFromStep":0});
            assert!(plan(json!({"steps":[resolve,consumer]})).is_ok());
            for field in ["targetId", "windowHandleHash"] {
                let args = json!({"steps":[resolve,consumer],"recoveryPatches":[
                    {"stepIndex":1,"arguments":{(field):"conflict"}}
                ]});
                assert_eq!(plan(args).unwrap_err().input_path, format!("$.steps[1].arguments.{field}"));
            }
            for field in ["sessionFromStep", "windowFromStep"] {
                let mut step = consumer.clone();
                step[field] = json!(0);
                assert_eq!(plan(json!({"steps":[resolve,step]})).unwrap_err().input_path, "$.steps[1].targetFromStep");
            }
            assert_eq!(plan(json!({"steps":[{"tool":"health"},consumer]})).unwrap_err().input_path, "$.steps[1].targetFromStep");
        }
        for tool in ["health", "action.click", "target.resolve"] {
            assert_eq!(plan(json!({"steps":[resolve,{"tool":tool,"targetFromStep":0}]})).unwrap_err().input_path, "$.steps[1].targetFromStep");
        }
        for arguments in [json!({"kind":"point"}),json!({"kind":"uia"})] {
            assert_eq!(plan(json!({"steps":[{"tool":"target.resolve","arguments":arguments},
                {"tool":"target.read","targetFromStep":0}]})).unwrap_err().input_path, "$.steps[1].targetFromStep");
        }
        assert!(plan(json!({"steps":[{"tool":"window.list","arguments":{"processId":42}},
            {"tool":"target.resolve","windowFromStep":0,"arguments":{"kind":"uia"}},
            {"tool":"target.read","targetFromStep":1}]})).is_ok());
        let patched = plan(json!({"steps":[resolve,{"tool":"target.read","targetFromStep":0}],
            "recoveryPatches":[{"stepIndex":0,"arguments":{"kind":"point"}}]})).unwrap_err();
        assert_eq!(patched.input_path, "$.steps[1].targetFromStep");
    }

    #[test]
    fn workflow_form_bindings_preserve_values_and_validate_patched_sources() {
        let plan = |args: Value| build_workflow_plan_checked(args.as_object().unwrap());
        for tool in ["action.setValue", "action.select"] {
            let consumer = json!({"tool":tool,"targetFromStep":0,"arguments":{"value":""}});
            let base = json!({"steps":[
                {"tool":"target.resolve","arguments":{"kind":"uia"}}, consumer
            ]});
            let original = plan(base.clone()).unwrap();
            assert_eq!(original.steps[1].arguments["value"], "");
            for kind in ["uia", "dom"] {
                let mut args = base.clone();
                args["steps"][0]["arguments"] = json!({"kind":kind,"query":{"name":"Name"}});
                let before = plan(args.clone()).unwrap().current_plan_id;
                args["steps"][1]["arguments"]["value"] = json!("form-value");
                assert_ne!(plan(args).unwrap().current_plan_id, before);
            }
            for source in ["point", "ocr", "image"] {
                for patched in [false, true] {
                    let mut args = base.clone();
                    if patched {
                        args["recoveryPatches"] = json!([{"stepIndex":0,"arguments":{"kind":source}}]);
                    } else {
                        args["steps"][0]["arguments"]["kind"] = json!(source);
                    }
                    assert_eq!(plan(args).unwrap_err().input_path, "$.steps[1].targetFromStep");
                }
            }
            for field in ["targetId", "windowHandleHash"] {
                let mut args = base.clone();
                args["steps"][1]["arguments"][field] = json!("conflict");
                assert_eq!(plan(args).unwrap_err().input_path, format!("$.steps[1].arguments.{field}"));
            }
            for index in [json!(-1),json!(0.5),json!("0"),json!(1),json!(2)] {
                let mut args = base.clone();
                args["steps"][1]["targetFromStep"] = index;
                assert_eq!(plan(args).unwrap_err().input_path, "$.steps[1].targetFromStep");
            }
            for source in [
                json!({"tool":"target.resolve","windowFromStep":0,"arguments":{"kind":"uia"}}),
                json!({"tool":"target.resolve","sessionFromStep":1,"arguments":{"kind":"uia"}}),
            ] {
                assert!(plan(json!({"steps":[
                    {"tool":"window.list","arguments":{"processId":42}},
                    {"tool":"observe.start","windowFromStep":0},
                    source, {"tool":tool,"targetFromStep":2,"arguments":{"value":"choice"}}
                ]})).is_ok());
            }
        }
    }

    #[test]
    fn workflow_set_toggle_state_requires_scoped_uia_after_recovery_patches() {
        let base = json!({"steps":[
            {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}},
            {"tool":"action.interact","targetFromStep":0,"arguments":{"action":"setToggleState","toggleState":"on"}}
        ]});
        assert!(build_workflow_plan_checked(base.as_object().unwrap()).is_ok());
        for arguments in [json!({"kind":"dom"}), json!({"kind":"point"}), json!({"kind":"uia"})] {
            let mut args = base.clone();
            args["steps"][0]["arguments"] = arguments;
            assert_eq!(build_workflow_plan_checked(args.as_object().unwrap()).unwrap_err().input_path, "$.steps[1].targetFromStep");
        }
        let mut patched = base.clone();
        patched["recoveryPatches"] = json!([{"stepIndex":0,"arguments":{"kind":"dom"}}]);
        assert_eq!(build_workflow_plan_checked(patched.as_object().unwrap()).unwrap_err().input_path, "$.steps[1].targetFromStep");
        patched["steps"][1]["arguments"] = json!({"action":"click"});
        patched["recoveryPatches"] = json!([{"stepIndex":0,"arguments":{"kind":"dom"}},
            {"stepIndex":1,"arguments":{"action":"setToggleState","toggleState":"off"}}]);
        assert_eq!(build_workflow_plan_checked(patched.as_object().unwrap()).unwrap_err().input_path, "$.steps[1].targetFromStep");
    }

    #[test]
    fn workflow_scroll_percent_requires_final_scoped_uia_source() {
        let base=json!({"steps":[
            {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}},
            {"tool":"action.interact","targetFromStep":0,"arguments":{"action":"setScrollPercent","verticalPercent":100}}
        ]});
        assert!(build_workflow_plan_checked(base.as_object().unwrap()).is_ok());
        for source in [json!({"kind":"dom"}),json!({"kind":"uia"}),json!({"kind":"point"})] {
            let mut args=base.clone(); args["steps"][0]["arguments"]=source;
            assert_eq!(build_workflow_plan_checked(args.as_object().unwrap()).unwrap_err().input_path,"$.steps[1].targetFromStep");
        }
        let mut patched=base.clone();
        patched["recoveryPatches"]=json!([{"stepIndex":0,"arguments":{"kind":"dom"}}]);
        assert_eq!(build_workflow_plan_checked(patched.as_object().unwrap()).unwrap_err().input_path,"$.steps[1].targetFromStep");
        patched["steps"][1]["arguments"]=json!({"action":"click"});
        patched["recoveryPatches"]=json!([{"stepIndex":0,"arguments":{"kind":"dom"}},
            {"stepIndex":1,"arguments":{"action":"setScrollPercent","verticalPercent":100}}]);
        assert_eq!(build_workflow_plan_checked(patched.as_object().unwrap()).unwrap_err().input_path,"$.steps[1].targetFromStep");
    }

    #[test]
    fn workflow_dom_read_bindings_validate_final_flags_before_execution() {
        let plan = |args: Value| build_workflow_plan_checked(args.as_object().unwrap());
        let resolve = json!({"tool":"target.resolve","arguments":{"kind":"dom","query":{"selector":"#entry"}}});
        let read = json!({"tool":"target.read","targetFromStep":0,"arguments":{"includeValue":true}});
        let base = json!({"steps":[resolve,read]});
        assert!(plan(base.clone()).is_ok());
        for field in ["includeRangeValue"] {
            for patched in [false, true] {
                let mut args = base.clone();
                if patched {
                    args["recoveryPatches"] = json!([{ "stepIndex":1,"arguments":{(field):true} }]);
                } else {
                    args["steps"][1]["arguments"][field] = json!(true);
                }
                assert_eq!(plan(args).unwrap_err().input_path, format!("$.steps[1].arguments.{field}"));
            }
            let mut allowed = base.clone();
            allowed["steps"][1]["arguments"][field] = json!(false);
            assert!(plan(allowed).is_ok());
        }
        for include_scroll in [false, true] {
            for patched in [false, true] {
                let mut args = base.clone();
                if patched {
                    args["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{"includeScroll":include_scroll}}]);
                } else {
                    args["steps"][1]["arguments"]["includeScroll"] = json!(include_scroll);
                }
                assert!(plan(args).is_ok());
            }
        }
        for scope in [None, Some("document")] {
            let mut args = base.clone();
            args["steps"][1]["arguments"]["includeText"] = json!(true);
            if let Some(scope) = scope { args["steps"][1]["arguments"]["textScope"] = json!(scope); }
            assert!(plan(args.clone()).is_ok());
            args["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{"textScope":"selection"}}]);
            assert_eq!(plan(args).unwrap_err().input_path, "$.steps[1].arguments.textScope");
        }
    }

    #[test]
    fn workflow_document_text_offset_rejects_dom_after_read_and_source_patches() {
        let plan = |args: Value| build_workflow_plan_checked(args.as_object().unwrap());
        let base = json!({"steps":[
            {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}},
            {"tool":"target.read","targetFromStep":0,"arguments":{"includeText":true,"textOffset":0}}
        ]});
        let first_id = plan(base.clone()).unwrap().current_plan_id;
        let mut later = base.clone();
        later["steps"][1]["arguments"]["textOffset"] = json!(65536);
        assert_ne!(first_id, plan(later).unwrap().current_plan_id);
        for offset in [0, 1, 65536] {
            for read_patch in [false, true] {
                for source_patch in [false, true] {
                    let mut args = base.clone();
                    let mut patches = Vec::new();
                    if source_patch {
                        patches.push(json!({"stepIndex":0,"arguments":{"kind":"dom","query":{"selector":"#article"}}}));
                    } else {
                        args["steps"][0]["arguments"] = json!({"kind":"dom","query":{"selector":"#article"}});
                    }
                    if read_patch {
                        args["steps"][1]["arguments"].as_object_mut().unwrap().remove("textOffset");
                        patches.push(json!({"stepIndex":1,"arguments":{"textOffset":offset}}));
                    } else {
                        args["steps"][1]["arguments"]["textOffset"] = json!(offset);
                    }
                    args["recoveryPatches"] = json!(patches);
                    assert_eq!(plan(args).unwrap_err().input_path, "$.steps[1].arguments.textOffset");
                }
            }
        }
        let mut dom_without_offset = base;
        dom_without_offset["steps"][0]["arguments"] = json!({"kind":"dom","query":{"selector":"#article"}});
        dom_without_offset["steps"][1]["arguments"].as_object_mut().unwrap().remove("textOffset");
        assert!(plan(dom_without_offset).is_ok());
    }

    #[test]
    fn workflow_selection_read_binds_scope_into_plan_identity_and_rejects_dom() {
        let plan = |args: Value| build_workflow_plan_checked(args.as_object().unwrap());
        let base = json!({"steps":[
            {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}},
            {"tool":"target.read","targetFromStep":0,"arguments":{"includeText":true,"textScope":"selection"}}
        ]});
        assert!(plan(base.clone()).is_ok());
        let mut document = base.clone();
        document["steps"][1]["arguments"]["textScope"] = json!("document");
        assert_ne!(plan(base.clone()).unwrap().current_plan_id, plan(document).unwrap().current_plan_id);
        let mut dom = base;
        dom["steps"][0]["arguments"] = json!({"kind":"dom","query":{"selector":"#entry"}});
        assert_eq!(plan(dom).unwrap_err().input_path, "$.steps[1].arguments.textScope");
    }

    #[test]
    fn workflow_window_bindings_require_a_filtered_source_and_identify_the_plan() {
        let plan = |args: Value| build_workflow_plan_checked(args.as_object().unwrap());
        let list = json!({"tool":"window.list","arguments":{"processId":42}});
        let from = |index: Value| plan(json!({"steps":[
            list, list, {"tool":"observe.start","windowFromStep":index}
        ]}));
        let original = from(json!(0)).unwrap().current_plan_id;
        assert_eq!(from(json!(0.0)).unwrap().current_plan_id, original);
        assert_ne!(from(json!(1)).unwrap().current_plan_id, original);
        for index in [json!(-1), json!(0.5), json!("1"), json!(null), json!(2), json!(3)] {
            assert_eq!(from(index).unwrap_err().input_path, "$.steps[2].windowFromStep");
        }
        let start = json!({"tool":"observe.start","windowFromStep":0});
        let wait = json!({"tool":"observe.waitFor","windowFromStep":0,"arguments":{"condition":"frame_changed"}});
        let resolve = json!({"tool":"target.resolve","windowFromStep":0,"arguments":{"kind":"uia"}});
        let controls = json!({"tool":"target.list","windowFromStep":0});
        let ocr = json!({"tool":"ocr.read","windowFromStep":0});
        let bounds = json!({"tool":"window.setBounds","windowFromStep":0,"arguments":{"left":-100,"top":40,"width":800,"height":600}});
        for consumer in [&start, &wait, &resolve, &controls, &ocr, &bounds, &json!({"tool":"screenshot.capture","windowFromStep":0})] {
            let page = |offset: Value| plan(json!({"steps":[list, consumer],
                "recoveryPatches":[{"stepIndex":0,"arguments":{"processId":42,"offset":offset}}]
            }));
            assert!(page(json!(0.0)).is_ok());
            assert_eq!(page(json!(1)).unwrap_err().input_path, "$.steps[0].arguments.offset");
        }
        let unfiltered = json!({"tool":"window.list","arguments":{"limit":1}});
        for steps in [
            json!([list,{"tool":"target.preview","windowFromStep":0}]),
            json!([unfiltered,resolve]),
            json!([{"tool":"health"},start]), json!([unfiltered,start]),
        ] {
            let err = plan(json!({"steps":steps})).unwrap_err();
            assert_eq!(err.input_path, "$.steps[1].windowFromStep");
        }
        assert!(plan(json!({"steps":[unfiltered,start],
            "recoveryPatches":[{"stepIndex":0,"arguments":{"className":"Static"}}]
        })).is_ok());
        let by_name = |name: &str| plan(json!({"steps":[unfiltered,start],
            "recoveryPatches":[{"stepIndex":0,"arguments":{"processName":name}}]
        })).unwrap().current_plan_id;
        assert_ne!(by_name("Editor"), by_name("Viewer"));
        let by_hash = |hash: &str| plan(json!({"steps":[unfiltered,start],
            "recoveryPatches":[{"stepIndex":0,"arguments":{"windowHandleHash":hash}}]
        })).unwrap().current_plan_id;
        assert_ne!(by_hash("first"), by_hash("second"));
    }

    #[test]
    fn workflow_ocr_read_window_binding_checks_effective_sources_and_selectors() {
        let plan = |args: Value| build_workflow_plan_checked(args.as_object().unwrap());
        let list = json!({"tool":"window.list","arguments":{"processName":"Editor"}});
        let read = json!({"tool":"ocr.read","windowFromStep":0,"arguments":{
            "granularity":"word","offset":20,"limit":10,
            "region":{"left":10,"top":20,"width":100,"height":50}
        }});
        let base = json!({"steps":[list,read]});
        let original = plan(base.clone()).unwrap();
        assert_eq!(original.steps[1].window_from_step, Some(0));
        assert!(!original.steps[1].arguments.contains_key("windowHandleHash"));
        assert_eq!(original.steps[1].arguments["granularity"], "word");
        assert_eq!(original.steps[1].arguments["offset"], 20);
        for source in [list.clone(), json!({"tool":"observe.waitFor","arguments":{
            "condition":"window_present","query":{"titleExact":"Report"}
        }})] {
            let mut args = base.clone();
            args["steps"][0] = source;
            assert!(plan(args).is_ok());
        }
        for index in [json!(-1), json!(0.5), json!("0"), json!(null), json!(1), json!(2)] {
            let mut args = base.clone();
            args["steps"][1]["windowFromStep"] = index;
            assert_eq!(plan(args).unwrap_err().input_path, "$.steps[1].windowFromStep");
        }
        let mut integral_index = base.clone();
        integral_index["steps"][1]["windowFromStep"] = json!(0.0);
        assert_eq!(plan(integral_index).unwrap().current_plan_id, original.current_plan_id);
        let mut second_source = json!({"steps":[list,list,read]});
        let first_id = plan(second_source.clone()).unwrap().current_plan_id;
        second_source["steps"][2]["windowFromStep"] = json!(1);
        assert_ne!(plan(second_source).unwrap().current_plan_id, first_id);
        for source in [
            json!({"tool":"window.list","arguments":{"limit":1}}),
            json!({"tool":"health"}),
            json!({"tool":"observe.waitFor","arguments":{
                "condition":"window_absent","query":{"titleExact":"Report"}
            }}),
        ] {
            let mut args = base.clone();
            args["steps"][0] = source;
            assert_eq!(plan(args).unwrap_err().input_path, "$.steps[1].windowFromStep");
        }
        for (patch, field) in [
            (json!({"targetId":"other"}), "targetId"),
            (json!({"sessionId":"other"}), "sessionId"),
            (json!({"windowHandleHash":"window_pending"}), "windowHandleHash"),
            (json!({"hints":{"windowHandleHash":"other"}}), "hints.windowHandleHash"),
            (json!({"query":{"windowHandleHash":"other"}}), "query.windowHandleHash"),
        ] {
            for via_patch in [false, true] {
                let mut args = base.clone();
                if via_patch {
                    args["recoveryPatches"] = json!([{"stepIndex":1,"arguments":patch}]);
                } else {
                    args["steps"][1]["arguments"].as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
                }
                assert_eq!(plan(args).unwrap_err().input_path, format!("$.steps[1].arguments.{field}"));
            }
        }
        for via_patch in [false, true] {
            let mut args = base.clone();
            if via_patch {
                args["recoveryPatches"] = json!([{"stepIndex":0,"arguments":{"offset":1}}]);
            } else {
                args["steps"][0]["arguments"]["offset"] = json!(1);
            }
            assert_eq!(plan(args).unwrap_err().input_path, "$.steps[0].arguments.offset");
        }
        let mut patched_source = base.clone();
        patched_source["steps"][0] = json!({"tool":"window.list","arguments":{"limit":1}});
        patched_source["recoveryPatches"] = json!([{"stepIndex":0,"arguments":{"titleExact":"Report","offset":0.0}}]);
        assert!(plan(patched_source).is_ok());
        let mut patched_wait = base.clone();
        patched_wait["steps"][0] = json!({"tool":"observe.waitFor","arguments":{
            "condition":"window_present","query":{"titleExact":"Report"}
        }});
        patched_wait["recoveryPatches"] = json!([{"stepIndex":0,"arguments":{"condition":"window_absent"}}]);
        assert_eq!(plan(patched_wait.clone()).unwrap_err().input_path, "$.steps[1].windowFromStep");
        patched_wait["steps"][0]["arguments"]["condition"] = json!("window_absent");
        patched_wait["recoveryPatches"][0]["arguments"]["condition"] = json!("window_present");
        assert!(plan(patched_wait).is_ok());
        let mut patched_page = base.clone();
        patched_page["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{"offset":30}}]);
        let page = plan(patched_page).unwrap();
        assert_eq!(page.steps[1].arguments["offset"], 30);
        assert_ne!(page.current_plan_id, original.current_plan_id);
        for field in ["sessionFromStep", "targetFromStep", "alwaysRun"] {
            let mut args = base.clone();
            args["steps"][1][field] = if field == "alwaysRun" { json!(true) } else { json!(0) };
            assert_eq!(plan(args).unwrap_err().input_path, format!("$.steps[1].{field}"));
        }
    }

    #[test]
    fn workflow_target_list_container_binding_preserves_filters_and_plan_identity() {
        let plan = |args: Value| build_workflow_plan_checked(args.as_object().unwrap());
        let resolve = json!({"tool":"target.resolve","arguments":{"kind":"uia",
            "query":{"windowHandleHash":"fixture","automationId":"ScopeA"}}});
        let controls = json!({"tool":"target.list","targetFromStep":0,"arguments":{
            "controlType":"Button","nameExact":"Shared descendant","isEnabled":true,"offset":1,"limit":2}});
        let base = json!({"steps":[resolve,resolve,controls]});
        let original = plan(base.clone()).unwrap();
        assert_eq!(original.steps[2].target_from_step, Some(0));
        assert_eq!(original.steps[2].arguments, controls["arguments"].as_object().unwrap().clone());
        assert!(!original.steps[2].arguments.contains_key("rootTargetId"));
        assert!(!original.steps[2].arguments.contains_key("targetId"));
        let mut second_source = base.clone();
        second_source["steps"][2]["targetFromStep"] = json!(1);
        assert_ne!(plan(second_source).unwrap().current_plan_id, original.current_plan_id);
        let mut normalized = base.clone();
        normalized["steps"][2]["targetFromStep"] = json!(0.0);
        assert_eq!(plan(normalized).unwrap().current_plan_id, original.current_plan_id);
        let mut paged = base.clone();
        paged["recoveryPatches"] = json!([{"stepIndex":2,"arguments":{"offset":2}}]);
        let patched = plan(paged).unwrap();
        assert_eq!(patched.steps[2].arguments["offset"], 2);
        assert_ne!(patched.current_plan_id, original.current_plan_id);
        for field in ["rootTargetId", "targetId", "windowHandleHash"] {
            for via_patch in [false, true] {
                let mut args = base.clone();
                if via_patch {
                    args["recoveryPatches"] = json!([{"stepIndex":2,"arguments":{(field):"other"}}]);
                } else {
                    args["steps"][2]["arguments"][field] = json!("other");
                }
                assert_eq!(plan(args).unwrap_err().input_path, format!("$.steps[2].arguments.{field}"));
            }
        }
    }

    #[test]
    fn workflow_target_list_container_binding_requires_final_scoped_uia_source() {
        let plan = |args: Value| build_workflow_plan_checked(args.as_object().unwrap());
        let controls = json!({"tool":"target.list","targetFromStep":0});
        let source = json!({"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}});
        let base = json!({"steps":[source,controls]});
        assert!(plan(base.clone()).is_ok());
        for kind in ["dom","point","ocr","image","window-region"] {
            for via_patch in [false, true] {
                let mut args = base.clone();
                if via_patch {
                    args["recoveryPatches"] = json!([{"stepIndex":0,"arguments":{"kind":kind}}]);
                } else {
                    args["steps"][0]["arguments"]["kind"] = json!(kind);
                }
                assert_eq!(plan(args).unwrap_err().input_path, "$.steps[1].targetFromStep");
            }
        }
        for arguments in [json!({"kind":"uia"}),
            json!({"kind":"uia","windowHandleHash":" "}),
            json!({"kind":"uia","windowHandleHash":null}),
            json!({"kind":"uia","windowHandleHash":"fixture","query":{"windowHandleHash":"other"}}),
        ] {
            let mut args = base.clone();
            args["steps"][0]["arguments"] = arguments;
            assert_eq!(plan(args).unwrap_err().input_path, "$.steps[1].targetFromStep");
        }
        let mut patched_scope = base.clone();
        patched_scope["recoveryPatches"] = json!([{"stepIndex":0,"arguments":{"windowHandleHash":null}}]);
        assert_eq!(plan(patched_scope).unwrap_err().input_path, "$.steps[1].targetFromStep");
        let mut repaired_scope = base.clone();
        repaired_scope["steps"][0]["arguments"] = json!({"kind":"uia"});
        repaired_scope["recoveryPatches"] = json!([{"stepIndex":0,"arguments":{"query":{"windowHandleHash":"fixture"}}}]);
        assert!(plan(repaired_scope).is_ok());
        for index in [json!(-1),json!(0.5),json!("0"),json!(null),json!(1),json!(2)] {
            let mut args = base.clone();
            args["steps"][1]["targetFromStep"] = index;
            assert_eq!(plan(args).unwrap_err().input_path, "$.steps[1].targetFromStep");
        }
    }

    #[test]
    fn workflow_target_list_container_binding_accepts_only_scoped_session_chains() {
        let plan = |args: Value| build_workflow_plan_checked(args.as_object().unwrap());
        let window = json!({"tool":"window.list","arguments":{"processId":42}});
        let controls = json!({"tool":"target.list","targetFromStep":2});
        let resolve = json!({"tool":"target.resolve","sessionFromStep":1,"arguments":{"kind":"uia"}});
        for start in [json!({"tool":"observe.start","windowFromStep":0}),
            json!({"tool":"observe.start","arguments":{"windowHandleHash":"fixture"}}),
            json!({"tool":"observe.start","arguments":{"hints":{"windowHandleHash":"fixture"}}}),
        ] {
            assert!(plan(json!({"steps":[window,start,resolve,controls]})).is_ok());
        }
        assert!(plan(json!({"steps":[window,{"tool":"observe.start"},
            {"tool":"target.resolve","windowFromStep":0,"arguments":{"kind":"uia"}},controls]})).is_ok());
        for start in [json!({"tool":"observe.start"}),
            json!({"tool":"observe.start","arguments":{"windowHandleHash":" "}}),
            json!({"tool":"observe.start","arguments":{"hints":{"windowHandleHash":null}}}),
        ] {
            assert_eq!(plan(json!({"steps":[window,start,resolve,controls]})).unwrap_err().input_path, "$.steps[3].targetFromStep");
        }
        let mut patched = json!({"steps":[window,
            {"tool":"observe.start","arguments":{"hints":{"windowHandleHash":"fixture"}}},resolve,controls],
            "recoveryPatches":[{"stepIndex":1,"arguments":{"hints":{}}}]});
        assert_eq!(plan(patched.clone()).unwrap_err().input_path, "$.steps[3].targetFromStep");
        patched["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{"requestKey":"other"}}]);
        assert_eq!(plan(patched).unwrap_err().input_path, "$.steps[2].sessionFromStep");
    }

    #[test]
    fn workflow_target_list_window_binding_checks_patched_sources_and_selectors() {
        let plan = |args: Value| build_workflow_plan_checked(args.as_object().unwrap());
        let scoped = json!({"steps":[{"tool":"target.list","arguments":{"rootTargetId":"container","limit":1}}]});
        let root_plan = plan(scoped.clone()).unwrap();
        assert_eq!(root_plan.steps[0].arguments["rootTargetId"], "container");
        assert!(!root_plan.steps[0].arguments.contains_key("windowHandleHash"));
        let list = json!({"tool":"window.list","arguments":{"processId":42}});
        let controls = json!({"tool":"target.list","windowFromStep":0,
            "arguments":{"controlType":"Button","offset":20,"limit":10}});
        let base = json!({"steps":[list,controls]});
        let original = plan(base.clone()).unwrap();
        assert_eq!(original.steps[1].window_from_step, Some(0));
        assert!(!original.steps[1].arguments.contains_key("windowHandleHash"));
        assert_eq!(original.steps[1].arguments["offset"], 20);
        let mut wait = base.clone();
        wait["steps"][0] = json!({"tool":"observe.waitFor","arguments":{
            "condition":"window_present","query":{"className":"Dialog"}
        }});
        assert!(plan(wait.clone()).is_ok());
        wait["recoveryPatches"] = json!([{"stepIndex":0,"arguments":{"condition":"window_absent"}}]);
        assert_eq!(plan(wait.clone()).unwrap_err().input_path, "$.steps[1].windowFromStep");
        wait["steps"][0]["arguments"]["condition"] = json!("window_absent");
        wait["recoveryPatches"][0]["arguments"]["condition"] = json!("window_present");
        assert!(plan(wait).is_ok());
        let mut unfiltered = base.clone();
        unfiltered["steps"][0] = json!({"tool":"window.list","arguments":{"limit":1}});
        assert_eq!(plan(unfiltered.clone()).unwrap_err().input_path, "$.steps[1].windowFromStep");
        unfiltered["recoveryPatches"] = json!([{"stepIndex":0,"arguments":{"titleExact":"Dialog"}}]);
        assert!(plan(unfiltered).is_ok());
        for (patch, field) in [
            (json!({"rootTargetId":"container"}), "rootTargetId"),
            (json!({"targetId":"other"}), "targetId"),
            (json!({"sessionId":"other"}), "sessionId"),
            (json!({"windowHandleHash":"window_pending"}), "windowHandleHash"),
            (json!({"hints":{"windowHandleHash":"other"}}), "hints.windowHandleHash"),
            (json!({"query":{"windowHandleHash":"other"}}), "query.windowHandleHash"),
        ] {
            for via_patch in [false, true] {
                let mut args = base.clone();
                if via_patch {
                    args["recoveryPatches"] = json!([{"stepIndex":1,"arguments":patch}]);
                } else {
                    args["steps"][1]["arguments"].as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
                }
                assert_eq!(plan(args).unwrap_err().input_path, format!("$.steps[1].arguments.{field}"));
            }
        }
        for index in [json!(-1), json!(0.5), json!("0"), json!(null), json!(1)] {
            let mut args = base.clone();
            args["steps"][1]["windowFromStep"] = index;
            assert_eq!(plan(args).unwrap_err().input_path, "$.steps[1].windowFromStep");
        }
        let mut second_source = json!({"steps":[list,list,controls]});
        let first_id = plan(second_source.clone()).unwrap().current_plan_id;
        second_source["steps"][2]["windowFromStep"] = json!(1);
        assert_ne!(plan(second_source).unwrap().current_plan_id, first_id);
        let mut paged = base.clone();
        paged["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{"offset":30}}]);
        let paged_plan = plan(paged).unwrap();
        assert_eq!(paged_plan.steps[1].arguments["offset"], 30);
        assert_ne!(paged_plan.current_plan_id, original.current_plan_id);
        for field in ["sessionFromStep", "targetFromStep", "alwaysRun"] {
            let mut args = base.clone();
            args["steps"][1][field] = if field == "alwaysRun" { json!(true) } else { json!(0) };
            assert_eq!(plan(args).unwrap_err().input_path, format!("$.steps[1].{field}"));
        }
    }

    #[test]
    fn workflow_window_bounds_binding_checks_effective_sources_and_selectors() {
        let plan = |args: Value| build_workflow_plan_checked(args.as_object().unwrap());
        let list = json!({"tool":"window.list","arguments":{"titleExact":"Layout"}});
        let bounds = json!({"tool":"window.setBounds","windowFromStep":0,"arguments":{
            "left":-100,"top":40,"width":800,"height":600
        }});
        let base = json!({"steps":[list,bounds]});
        let original = plan(base.clone()).unwrap();
        assert_eq!(original.steps[1].window_from_step, Some(0));
        assert!(!original.steps[1].arguments.contains_key("windowHandleHash"));
        for source in [list, json!({"tool":"observe.waitFor","arguments":{
            "condition":"window_present","query":{"className":"Layout"}
        }})] {
            let mut args = base.clone();
            args["steps"][0] = source;
            assert!(plan(args).is_ok());
        }
        let mut changed = base.clone();
        changed["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{"left":-200}}]);
        let patched = plan(changed).unwrap();
        assert_eq!(patched.steps[1].arguments["left"], -200);
        assert_ne!(patched.current_plan_id, original.current_plan_id);
        for (patch, field) in [
            (json!({"targetId":"other"}), "targetId"),
            (json!({"sessionId":"other"}), "sessionId"),
            (json!({"windowHandleHash":"window_pending"}), "windowHandleHash"),
            (json!({"hints":{"windowHandleHash":"other"}}), "hints.windowHandleHash"),
            (json!({"query":{"windowHandleHash":"other"}}), "query.windowHandleHash"),
        ] {
            for via_patch in [false, true] {
                let mut args = base.clone();
                if via_patch {
                    args["recoveryPatches"] = json!([{"stepIndex":1,"arguments":patch}]);
                } else {
                    args["steps"][1]["arguments"].as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
                }
                assert_eq!(plan(args).unwrap_err().input_path, format!("$.steps[1].arguments.{field}"));
            }
        }
        for (source, patch, path) in [
            (base["steps"][0].clone(), json!({"offset":1}), "$.steps[0].arguments.offset"),
            (json!({"tool":"window.list","arguments":{"limit":1}}), json!({"limit":2}), "$.steps[1].windowFromStep"),
            (json!({"tool":"observe.waitFor","arguments":{"condition":"window_present","query":{"className":"Layout"}}}),
                json!({"condition":"window_absent"}), "$.steps[1].windowFromStep"),
        ] {
            let mut args = base.clone();
            args["steps"][0] = source;
            args["recoveryPatches"] = json!([{"stepIndex":0,"arguments":patch}]);
            assert_eq!(plan(args).unwrap_err().input_path, path);
        }
        for (field, value, path) in [
            ("sessionFromStep", json!(0), "$.steps[1].sessionFromStep"),
            ("targetFromStep", json!(0), "$.steps[1].targetFromStep"),
            ("alwaysRun", json!(true), "$.steps[1].alwaysRun"),
        ] {
            let mut args = base.clone();
            args["steps"][1][field] = value;
            assert_eq!(plan(args).unwrap_err().input_path, path);
        }
    }

    #[test]
    fn workflow_session_bindings_are_part_of_the_plan_and_require_a_live_source() {
        let plan = |args: Value| build_workflow_plan_checked(args.as_object().unwrap());
        let start = json!({"tool":"observe.start"});
        let read = json!({"tool":"observe.events", "sessionFromStep":0});
        let stop = json!({"tool":"observe.stop", "sessionFromStep":0});
        let from = |index: Value| plan(json!({"steps":[
            start, start, {"tool":"observe.snapshot", "sessionFromStep":index}
        ]}));
        let original = from(json!(0)).unwrap().current_plan_id;
        assert_eq!(from(json!(0.0)).unwrap().current_plan_id, original);
        assert_ne!(from(json!(1)).unwrap().current_plan_id, original);
        for index in [json!(-1), json!(0.5), json!("1"), json!(null), json!(2), json!(3)] {
            assert_eq!(from(index).unwrap_err().input_path, "$.steps[2].sessionFromStep");
        }
        let keyed = json!({"tool":"observe.start", "arguments":{"requestKey":"existing"}});
        assert!(plan(json!({"steps":[keyed]})).is_ok());
        for (steps, index) in [
            (json!([read, start]), 0),
            (json!([{"tool":"health"}, read]), 1),
            (json!([keyed, stop]), 1),
            (json!([start, {"tool":"health", "sessionFromStep":0}]), 1),
            (json!([start, stop, stop]), 2),
            (json!([start, stop, read]), 2),
        ] {
            let err = plan(json!({"steps":steps})).unwrap_err();
            assert_eq!(err.input_path, format!("$.steps[{index}].sessionFromStep"), "{steps}");
        }
    }

    #[test]
    fn workflow_always_run_is_opt_in_and_cannot_redirect_cleanup() {
        let plan = |args: Value| build_workflow_plan_checked(args.as_object().unwrap());
        let start = json!({"tool":"observe.start"});
        let stop = json!({"tool":"observe.stop", "sessionFromStep":0, "alwaysRun":true});
        let mut args = json!({"steps":[start, stop]});
        let marked = plan(args.clone()).unwrap().current_plan_id;
        args["steps"][1]["alwaysRun"] = json!(false);
        let disabled = plan(args.clone()).unwrap().current_plan_id;
        args["steps"][1].as_object_mut().unwrap().remove("alwaysRun");
        assert_eq!(plan(args).unwrap().current_plan_id, disabled);
        assert_ne!(marked, disabled);
        for step in [
            json!({"tool":"observe.stop", "sessionFromStep":0, "alwaysRun":"true"}),
            json!({"tool":"observe.stop", "sessionFromStep":0, "alwaysRun":null}),
            json!({"tool":"observe.stop", "arguments":{"sessionId":"other"}, "alwaysRun":true}),
            json!({"tool":"observe.events", "sessionFromStep":0, "alwaysRun":true}),
            json!({"tool":"health", "alwaysRun":false}),
        ] {
            let error = plan(json!({"steps":[start, step]})).unwrap_err();
            assert_eq!(error.input_path, "$.steps[1].alwaysRun");
        }
        for (patch, path) in [
            (json!({"stepIndex":0,"arguments":{"requestKey":"existing"}}), "$.steps[1].sessionFromStep"),
            (json!({"stepIndex":1,"arguments":{"sessionId":"other"}}), "$.steps[1].arguments.sessionId"),
        ] {
            let err = plan(json!({"steps":[start, stop],"recoveryPatches":[patch]})).unwrap_err();
            assert_eq!(err.input_path, path);
        }
    }

    #[test]
    fn workflow_plan_validates_recovery_patches_and_normalizes_integral_float_step_indices() {
        let p_int = build_workflow_plan(
            json!({
                "steps": [{ "tool": "health", "arguments": { "evidenceLevel": "debug" } }],
                "recoveryPatches": [{ "stepIndex": 0, "arguments": { "evidenceLevel": "summary" } }]
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        let p_float = build_workflow_plan(
            json!({
                "steps": [{ "tool": "health" }],
                "recoveryPatches": [{ "stepIndex": 0.0, "arguments": {} }]
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        assert_eq!(p_int.applied_patch_count, 1);
        assert_eq!(p_int.current_plan_id, p_float.current_plan_id);

        for (invalid, expected_path) in [
            (json!({ "steps": [{ "tool": "health" }], "unknownTop": 1 }), "$.unknownTop"),
            (json!({}), "$.steps"),
            (json!({ "steps": [] }), "$.steps"),
            (json!({ "steps": ["bad"] }), "$.steps[0]"),
            (json!({ "steps": [{ "tool": "health", "extra": true }] }), "$.steps[0].extra"),
            (json!({ "steps": [{ "tool": "workflow.run" }] }), "$.steps[0].tool"),
            (json!({ "steps": [{ "tool": "health", "arguments": "bad" }] }), "$.steps[0].arguments"),
            (json!({ "steps": [{ "tool": "health" }], "recoveryPatches": "bad" }), "$.recoveryPatches"),
            (json!({ "steps": [{ "tool": "health" }], "recoveryPatches": ["bad"] }), "$.recoveryPatches[0]"),
            (json!({ "steps": [{ "tool": "health" }], "recoveryPatches": [{ "stepIndex": 0.5 }] }), "$.recoveryPatches[0].stepIndex"),
            (json!({ "steps": [{ "tool": "health" }], "recoveryPatches": [{ "stepIndex": -1 }] }), "$.recoveryPatches[0].stepIndex"),
            (json!({ "steps": [{ "tool": "health" }], "recoveryPatches": [{ "stepIndex": 1 }] }), "$.recoveryPatches[0].stepIndex"),
            (
                json!({
                    "steps": [{ "tool": "health" }],
                    "recoveryPatches": [{ "stepIndex": 0 }, { "stepIndex": 0 }]
                }),
                "$.recoveryPatches[1].stepIndex",
            ),
            (json!({ "steps": [{ "tool": "health" }], "recoveryPatches": [{ "stepIndex": 0, "extra": 1 }] }), "$.recoveryPatches[0].extra"),
            (json!({ "steps": [{ "tool": "health" }], "recoveryPatches": [{ "stepIndex": 0, "arguments": "bad" }] }), "$.recoveryPatches[0].arguments"),
            (
                json!({
                    "steps": [{ "tool": "health" }],
                    "recoveryPatches": [
                        { "stepIndex": 0 }, { "stepIndex": 1 }, { "stepIndex": 2 }, { "stepIndex": 3 },
                        { "stepIndex": 4 }, { "stepIndex": 5 }, { "stepIndex": 6 }, { "stepIndex": 7 },
                        { "stepIndex": 8 }
                    ]
                }),
                "$.recoveryPatches",
            ),
        ] {
            let err = build_workflow_plan_checked(invalid.as_object().unwrap()).unwrap_err();
            assert_eq!(err.input_path, expected_path, "{invalid}");
            assert!(build_workflow_plan(invalid.as_object().unwrap()).is_err());
        }
    }

    #[test]
    fn automation_plan_binds_uia_state_to_the_selector_and_one_wait_step() {
        let mut args = json!({
            "resolve":{"kind":"point","bounds":{"left":1,"top":1,"width":0,"height":0}},
            "action":{"type":"click"},
            "verify":{"preview":true,"expected":{
                "condition":"uia_enabled", "query":{"windowHandleHash":"first", "automationId":"save", "index":0}
            }}
        });
        let build = |args: &Value| build_automation_plan_checked(args.as_object().unwrap());
        let plan = build(&args).unwrap();
        assert_eq!(plan.planned_tools, ["target.resolve", "action.click", "target.preview", "observe.waitFor"]);
        assert_eq!(plan.planned_screenshots, 0);
        assert_eq!(plan.exceeded_budget_field(), None);
        assert_eq!(plan.expected_window.as_ref(), Some(&args["verify"]["expected"]));
        for (field, value) in [("windowHandleHash", json!("second")), ("automationId", json!("next")), ("index", json!(1))] {
            let mut changed = args.clone();
            changed["verify"]["expected"]["query"][field] = value;
            assert_ne!(build(&changed).unwrap().current_plan_id, plan.current_plan_id);
        }
        args["verify"]["expected"]["condition"] = json!("uia_disabled");
        assert_ne!(build(&args).unwrap().current_plan_id, plan.current_plan_id);
        args["verify"]["expected"]["condition"] = json!("uia_toggle_state");
        assert_eq!(build(&args).unwrap_err().input_path, "$.verify.expected.expectedToggleState");
        args["verify"]["expected"]["expectedToggleState"] = json!("on");
        let toggle = build(&args).unwrap();
        args["verify"]["expected"]["expectedToggleState"] = json!("off");
        assert_ne!(build(&args).unwrap().current_plan_id, toggle.current_plan_id);
        args["verify"]["expected"].as_object_mut().unwrap().remove("expectedToggleState");
        args["verify"]["expected"]["condition"] = json!("uia_expansion_state");
        assert_eq!(build(&args).unwrap_err().input_path, "$.verify.expected.expectedExpansionState");
        let mut previous_id = None;
        for state in ["collapsed", "expanded", "partiallyExpanded", "leafNode"] {
            args["verify"]["expected"]["expectedExpansionState"] = json!(state);
            let expansion = build(&args).unwrap();
            assert_eq!(expansion.planned_tools, ["target.resolve", "action.click", "target.preview", "observe.waitFor"]);
            assert_eq!(expansion.planned_steps, 4);
            assert_eq!(expansion.expected_window.as_ref(), Some(&args["verify"]["expected"]));
            assert_ne!(previous_id.as_ref(), Some(&expansion.current_plan_id));
            previous_id = Some(expansion.current_plan_id);
        }
        args["verify"]["screenshot"] = json!(true);
        assert_eq!(build(&args).unwrap().exceeded_budget_field(), Some("$.budget.maxSteps"));
    }

    #[test]
    fn value_wait_validation_preserves_empty_unicode_and_excludes_other_conditions() {
        for expected in [String::new(), " \t\n".into(), "中文🪟".repeat(5461), "🪟".repeat(16384)] {
            for condition in ["uia_value_equals", "dom_value_equals"] {
                assert!(validate_value_wait(json!({
                    "condition":condition, "expectedValue":expected
                }).as_object().unwrap()).is_ok());
            }
        }
        for args in [
            json!({"condition":"uia_value_equals"}),
            json!({"condition":"uia_value_equals","expectedValue":null}),
            json!({"condition":"uia_value_equals","expectedValue":false}),
            json!({"condition":"uia_value_equals","expectedValue":"🪟".repeat(16385)}),
            json!({"condition":"dom_value_equals"}),
            json!({"condition":"dom_value_equals","expectedValue":false}),
            json!({"condition":"dom_value_equals","expectedValue":"🪟".repeat(16385)}),
            json!({"condition":"uia_present","expectedValue":""}),
            json!({"expectedValue":"fixture-private-expected"}),
        ] {
            let error = validate_value_wait(args.as_object().unwrap()).unwrap_err();
            assert_eq!(error.input_path, "$.expectedValue");
            assert!(!error.message.contains("fixture-private-expected"));
        }
        assert!(validate_value_wait(json!({"condition":"uia_enabled"}).as_object().unwrap()).is_ok());
    }

    #[test]
    fn automation_plan_binds_exact_value_expectations_before_actions() {
        let mut args = json!({
            "resolve":{"kind":"point","bounds":{"left":1,"top":1,"width":0,"height":0}},
            "action":{"type":"click"},
            "verify":{"expected":{"condition":"uia_value_equals","expectedValue":"",
                "query":{"windowHandleHash":"fixture","automationId":"entry"}}}
        });
        let build = |args: &Value| build_automation_plan_checked(args.as_object().unwrap());
        let mut ids = HashSet::new();
        for expected in ["", " ", "Save", "save", "中文🪟", "é", "e\u{301}"] {
            args["verify"]["expected"]["expectedValue"] = json!(expected);
            let plan = build(&args).unwrap();
            assert_eq!(plan.planned_tools, ["target.resolve", "action.click", "observe.waitFor"]);
            assert_eq!(plan.planned_screenshots, 0);
            assert_eq!(plan.expected_window.as_ref().unwrap()["expectedValue"], expected);
            assert!(ids.insert(plan.current_plan_id));
        }
        for invalid in [Value::Null, json!(false), json!("🪟".repeat(16385))] {
            args["verify"]["expected"]["expectedValue"] = invalid;
            assert_eq!(build(&args).unwrap_err().input_path, "$.verify.expected.expectedValue");
        }
        args["verify"]["expected"]["expectedValue"] = json!("");
        args["verify"]["expected"]["condition"] = json!("dom_value_equals");
        assert!(build(&args).is_err());
        args["verify"]["expected"]["condition"] = json!("uia_enabled");
        assert_eq!(build(&args).unwrap_err().input_path, "$.verify.expected.expectedValue");
    }

    #[test]
    fn automation_plan_binds_range_bounds_and_rejects_reversed_interval_before_actions() {
        let mut args = json!({
            "resolve":{"kind":"point","bounds":{"left":1,"top":1,"width":0,"height":0}},
            "action":{"type":"click"},
            "verify":{"expected":{"condition":"uia_range_value","minimumRangeValue":80,
                "query":{"windowHandleHash":"fixture","automationId":"progress"}}}
        });
        let build = |args: &Value| build_automation_plan_checked(args.as_object().unwrap());
        let first = build(&args).unwrap();
        assert_eq!(first.planned_tools, ["target.resolve", "action.click", "observe.waitFor"]);
        assert_eq!(first.planned_screenshots, 0);
        args["verify"]["expected"]["maximumRangeValue"] = json!(100);
        assert_ne!(first.current_plan_id, build(&args).unwrap().current_plan_id);
        args["verify"]["expected"]["maximumRangeValue"] = json!(79);
        assert_eq!(build(&args).unwrap_err().input_path, "$.verify.expected.maximumRangeValue");
        args["verify"]["expected"]["maximumRangeValue"] = json!(80);
        assert!(build(&args).is_ok());
    }

    #[test]
    fn automation_plan_binds_window_condition_to_id_and_step_budget() {
        let mut args = json!({
            "resolve":{"kind":"point","bounds":{"left":1,"top":1,"width":0,"height":0}},
            "action":{"type":"click"},
            "verify":{"screenshot":true,"expected":{
                "condition":"window_present", "query":{"className":"Dialog", "processId":1.0},
                "timeoutMs":50, "intervalMs":2000
            }}
        });
        let build = |args: &Value| build_automation_plan_checked(args.as_object().unwrap());
        let plan = build(&args).unwrap();
        assert_eq!(plan.planned_tools, ["target.resolve", "action.click", "observe.waitFor", "screenshot.capture"]);
        assert_eq!(plan.planned_steps, 4);
        assert_eq!(plan.planned_screenshots, 1);
        assert_eq!(plan.exceeded_budget_field(), None);
        args["verify"]["expected"]["condition"] = json!("window_absent");
        assert_ne!(build(&args).unwrap().current_plan_id, plan.current_plan_id);
        args["budget"] = json!({"maxSteps":3});
        assert_eq!(build(&args).unwrap().exceeded_budget_field(), Some("$.budget.maxSteps"));
        for (key, value, path) in [
            ("query", json!({"title":"Dialog"}), "query.title"),
            ("query", json!({"className":" "}), "query.className"),
            ("query", json!({"processId":1.5}), "query.processId"),
            ("condition", json!("image_present"), "condition"),
            ("timeoutMs", json!(30001), "timeoutMs"),
            ("intervalMs", json!(49), "intervalMs"),
            ("sessionId", json!("test"), "sessionId"),
        ] {
            let mut invalid = args.clone();
            invalid["verify"]["expected"][key] = value;
            assert_eq!(build(&invalid).unwrap_err().input_path, format!("$.verify.expected.{path}"));
        }
    }

    #[test]
    fn automation_plan_validates_verify_fields_and_eliminates_phantom_verify_step() {
        let point_bounds = json!({ "kind": "point", "bounds": { "left": 1, "top": 2, "width": 0, "height": 0 } });
        let base_no_verify = build_automation_plan_checked(
            json!({
                "resolve": point_bounds,
                "action": { "type": "preview" }
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            base_no_verify.planned_tools,
            vec!["target.resolve", "target.preview"]
        );
        assert!(!base_no_verify.verify_preview);
        assert!(!base_no_verify.verify_screenshot);

        // Preview action with verify.preview=true does not schedule a redundant target.preview.
        let preview_with_verify_preview = build_automation_plan_checked(
            json!({
                "resolve": point_bounds,
                "action": { "type": "preview" },
                "verify": { "preview": true, "expected": {} }
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        assert!(!preview_with_verify_preview.verify_preview);
        assert_eq!(
            preview_with_verify_preview.planned_tools,
            vec!["target.resolve", "target.preview"]
        );

        // Non-preview action with verify.preview=true and verify.screenshot=true schedules concrete tools.
        let click_with_verify = build_automation_plan_checked(
            json!({
                "resolve": { "kind": "uia" },
                "action": { "type": "click" },
                "verify": {
                    "preview": true,
                    "screenshot": true,
                    "minimizedStrategy": "background_wake"
                }
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        assert!(click_with_verify.verify_preview);
        assert!(click_with_verify.verify_screenshot);
        assert_eq!(click_with_verify.verify_minimized_strategy, "background_wake");
        assert_eq!(
            click_with_verify.planned_tools,
            vec![
                "target.resolve",
                "action.click",
                "target.preview",
                "screenshot.capture"
            ]
        );
        assert!(!click_with_verify
            .planned_tools
            .iter()
            .any(|t| t == "automation.verify"));

        for (args, expected_path) in [
            (
                json!({ "resolve": { "kind": "point" }, "verify": "bad" }),
                "$.verify",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "verify": { "unknown": true } }),
                "$.verify.unknown",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "verify": { "preview": "true" } }),
                "$.verify.preview",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "verify": { "screenshot": 1 } }),
                "$.verify.screenshot",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "verify": { "minimizedStrategy": "activate" } }),
                "$.verify.minimizedStrategy",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "verify": { "expected": { "text": "done" } } }),
                "$.verify.expected",
            ),
            (
                json!({ "resolve": { "kind": "point" }, "verify": { "expected": true } }),
                "$.verify.expected",
            ),
            (
                json!({ "resolve": { "kind": "unknown" } }),
                "$.resolve.kind",
            ),
            (
                json!({ "resolve": { "kind": "point", "extra": 1 } }),
                "$.resolve.extra",
            ),
            (
                json!({ "resolve": { "kind": "uia", "query": "bad" } }),
                "$.resolve.query",
            ),
            (
                json!({ "resolve": { "kind": "dom", "windowHandleHash": "abc", "query": { "selector": "button" } } }),
                "$.resolve.windowHandleHash",
            ),
            (
                json!({ "resolve": { "kind": "dom", "query": { "windowHandleHash": "abc", "selector": "button" } } }),
                "$.resolve.query.windowHandleHash",
            ),
            (
                json!({ "resolve": { "kind": "uia", "windowHandleHash": "abc", "query": { "windowHandleHash": "def" } } }),
                "$.resolve.windowHandleHash",
            ),
            (
                json!({ "resolve": { "kind": "uia", "query": { "windowHandleHash": " " } } }),
                "$.resolve.query.windowHandleHash",
            ),
            (
                json!({ "resolve": { "kind": "window-region", "bounds": { "left": 0, "top": 0, "width": 0, "height": 10 } } }),
                "$.resolve.bounds.width",
            ),
            (
                json!({
                    "resolve": {
                        "kind": "point",
                        "bounds": { "left": 50, "top": 50, "width": 10, "height": 10 },
                        "guardBounds": { "left": 0, "top": 0, "width": 40, "height": 40 }
                    }
                }),
                "$.resolve.bounds",
            ),
        ] {
            let err = build_automation_plan_checked(args.as_object().unwrap()).unwrap_err();
            assert_eq!(err.input_path, expected_path, "{args}");
        }
    }
}
