use std::fs::File;
use std::io::Read;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde_json::{Value, json};

use crate::providers::capture_budget::MAX_PNG_BYTES;
use crate::providers::{ProviderError, clipboard, dom, input, screenshot, window};
use crate::result::{failure, now_ms, success, trace_id};
use crate::types::{JsonObject, ToolDefinition};

use super::{Runtime, SCREENSHOT_MIN_INTERVAL_MS, extract_xy};

const PNG_EVIDENCE_FIELDS: [&str; 8] = [
    "captureOutputCompleted",
    "pngReadAttempted",
    "pngReadCompleted",
    "pngBytesRead",
    "pngByteBudget",
    "pngInlinePrepared",
    "pngReadError",
    "pngReadFailureReason",
];

fn prepare_screenshot_pixels<R: Read>(
    mut payload: JsonObject,
    include_pixels: bool,
    byte_budget: usize,
    open: impl FnOnce() -> std::io::Result<R>,
) -> Result<JsonObject, ProviderError> {
    // Called only after the provider reported a completed PNG output.
    payload.insert("captureOutputCompleted".to_string(), json!(true));
    payload.insert("pngReadAttempted".to_string(), json!(include_pixels));
    payload.insert("pngReadCompleted".to_string(), json!(false));
    payload.insert("pngBytesRead".to_string(), json!(0));
    payload.insert("pngByteBudget".to_string(), json!(byte_budget));
    payload.insert("pngInlinePrepared".to_string(), json!(false));
    payload.insert("pngReadError".to_string(), Value::Null);
    payload.insert("pngReadFailureReason".to_string(), Value::Null);
    if !include_pixels {
        return Ok(payload);
    }

    let mut bytes = Vec::new();
    // One sentinel byte distinguishes an exact-size PNG from an over-budget prefix.
    let read = open().and_then(|reader| reader.take(byte_budget as u64 + 1).read_to_end(&mut bytes));
    payload.insert("pngBytesRead".to_string(), json!(bytes.len()));
    let (code, reason, message) = match read {
        Err(error) => (
            "provider_unavailable",
            "inline_png_read_failed",
            format!("Reading the captured PNG for inline pixels failed: {error}"),
        ),
        Ok(_) if bytes.len() > byte_budget => (
            "budget_exceeded",
            "inline_png_budget_exceeded",
            format!(
                "Captured PNG exceeds the {byte_budget} byte inline budget; read a {} byte prefix.",
                bytes.len(),
            ),
        ),
        Ok(_) => {
            payload.insert("pngReadCompleted".to_string(), json!(true));
            payload.insert("pngInlinePrepared".to_string(), json!(true));
            payload.insert("pngBase64".to_string(), json!(BASE64_STANDARD.encode(&bytes)));
            return Ok(payload);
        }
    };
    payload.insert("pngReadFailureReason".to_string(), json!(reason));
    payload.insert("pngReadError".to_string(), json!(message));
    Err(ProviderError::new(code, message, payload))
}

fn window_capture_evidence(payload: &JsonObject) -> JsonObject {
    let mut evidence = JsonObject::new();
    evidence.insert("provider".to_string(), json!("windows-rust"));
    evidence.insert("mode".to_string(), json!("rust-win32"));
    evidence.insert("hostTransport".to_string(), json!("in-process"));
    evidence.insert("nativeRuntime".to_string(), json!("rust"));
    evidence.insert("nativeHostRoute".to_string(), json!(true));
    screenshot::copy_capture_evidence(payload, &mut evidence);
    for key in [
        "route",
        "captureMethod",
        "wokeFromMinimized",
        "minimizedWakeAttempted",
        "minimizedWakeApplied",
        "zOrderLowered",
        "wakeZOrderAtBottom",
        "wakeZOrderAboveShell",
        "wakeZOrderBoundary",
        "wakeZOrderObservationScope",
        "wakeForegroundPreserved",
        "wakeError",
    ]
    .into_iter()
    .chain(PNG_EVIDENCE_FIELDS)
    {
        if let Some(value) = payload.get(key) {
            evidence.insert(key.to_string(), value.clone());
        }
    }
    evidence
}

impl Runtime {
    pub(super) fn window_list(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        self.window_list_with_provider(tool, started_at, args, window::window_list)
    }

    fn window_list_with_provider(
        &self, tool: &ToolDefinition, started_at: i64, args: &JsonObject,
        enumerate: impl FnOnce(usize, bool) -> Result<JsonObject, ProviderError>,
    ) -> JsonObject {
        let limit = match args.get("limit") {
            None => 50,
            Some(value) => {
                let limit = value.as_f64().filter(|number| {
                    number.is_finite() && number.fract() == 0.0
                        && (1.0..=200.0).contains(number)
                });
                let Some(limit) = limit else {
                    let mut failure = self.validation_failure(
                        tool, started_at, "window.list.limit must be an integer between 1 and 200.",
                    );
                    if let Some(evidence) = failure.get_mut("evidence").and_then(Value::as_object_mut) {
                        evidence.insert("inputPath".to_string(), json!("$.limit"));
                        evidence.insert("route".to_string(), json!("none"));
                        evidence.insert("windowEnumerationAttempted".to_string(), json!(false));
                        evidence.insert("observationCompleted".to_string(), json!(false));
                        screenshot::mark_capture_not_attempted(evidence);
                        evidence.insert("dispatched".to_string(), json!(false));
                        evidence.insert("verified".to_string(), json!(false));
                        evidence.insert("visualChangeObserved".to_string(), Value::Null);
                    }
                    return failure;
                };
                limit as usize
            }
        };
        let include_untitled = args
            .get("includeUntitled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        match enumerate(limit, include_untitled) {
            Ok(payload) => {
                let windows = payload
                    .get("windows")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                let count = payload.get("count").cloned().unwrap_or_else(|| json!(0));
                let mut data = JsonObject::new();
                data.insert("windows".to_string(), windows);
                data.insert("count".to_string(), count);
                data.insert("limitedTo".to_string(), json!(limit));
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("windows-rust"));
                ev.insert("rawHandlesRedacted".to_string(), json!(true));
                ev.insert("boundsProvider".to_string(), json!("rust-win32"));
                ev.insert("mode".to_string(), json!("rust-win32"));
                ev.insert("windowsStatus".to_string(), json!("available"));
                ev.insert("hostTransport".to_string(), json!("in-process"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                ev.insert("nativeHostRoute".to_string(), json!(true));
                ev.insert("limit".to_string(), json!(limit));
                ev.insert("includeUntitled".to_string(), json!(include_untitled));
                ev.insert("windowEnumerationAttempted".to_string(), json!(true));
                ev.insert("dispatched".to_string(), json!(false));
                ev.insert("verified".to_string(), json!(false));
                ev.insert("visualChangeObserved".to_string(), Value::Null);
                for key in ["route", "truncated", "observationCompleted", "enumerationScope"] {
                    if let Some(value) = payload.get(key) {
                        data.insert(key.to_string(), value.clone());
                        ev.insert(key.to_string(), value.clone());
                    }
                }
                success(tool, started_at, data, ev)
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Run this tool on Windows with the Rust in-process Windows provider.",
            ),
        }
    }

    pub(super) fn window_active(&self, tool: &ToolDefinition, started_at: i64) -> JsonObject {
        match window::window_active() {
            Ok(payload) => {
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("windows-rust"));
                ev.insert("mode".to_string(), json!("rust-win32"));
                ev.insert("hostTransport".to_string(), json!("in-process"));
                ev.insert("windowsStatus".to_string(), json!("available"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                ev.insert("nativeHostRoute".to_string(), json!(true));
                success(tool, started_at, payload, ev)
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Run this tool on Windows with the Rust in-process Windows provider.",
            ),
        }
    }

    pub(super) fn window_focus(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let hash = args
            .get("windowHandleHash")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if hash.is_empty() {
            return self.validation_failure(tool, started_at, "window.focus requires windowHandleHash.");
        }
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        match window::window_focus(hash) {
            Ok(payload) => {
                let mut data = JsonObject::new();
                data.insert("action".to_string(), Value::Object(payload.clone()));
                data.insert("windowHandleHash".to_string(), json!(hash));
                success(tool, started_at, data, self.intrusive_action_evidence(&payload))
            }
            Err(err) => {
                let next = if err.code == "intrusive_fallback_required" {
                    "Run window.restore before retrying window.focus."
                } else {
                    "Run window.list to obtain a valid windowHandleHash."
                };
                self.windows_provider_failure(tool, started_at, &err, next)
            }
        }
    }

    pub(super) fn window_restore(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let hash = args
            .get("windowHandleHash")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if hash.is_empty() {
            return self.validation_failure(tool, started_at, "window.restore requires windowHandleHash.");
        }
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        match window::window_restore(hash) {
            Ok(payload) => {
                let mut data = JsonObject::new();
                data.insert("action".to_string(), Value::Object(payload.clone()));
                data.insert("windowHandleHash".to_string(), json!(hash));
                success(tool, started_at, data, self.intrusive_action_evidence(&payload))
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Run window.list to obtain a valid windowHandleHash.",
            ),
        }
    }

    pub(super) fn clipboard_get(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let include_text = args
            .get("includeText")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let max_chars = args
            .get("maxChars")
            .and_then(Value::as_u64)
            .unwrap_or(200_000)
            .min(200_000) as usize;
        match clipboard::clipboard_get(max_chars, include_text) {
            Ok(payload) => {
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("windows-rust"));
                ev.insert("mode".to_string(), json!("rust-win32"));
                ev.insert("hostTransport".to_string(), json!("in-process"));
                ev.insert("includeText".to_string(), json!(include_text));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                ev.insert("nativeHostRoute".to_string(), json!(true));
                success(tool, started_at, payload, ev)
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Verify clipboard access on Windows and retry.",
            ),
        }
    }

    pub(super) fn clipboard_set(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let Some(text) = args.get("text").and_then(Value::as_str) else {
            let mut ev = JsonObject::new();
            ev.insert("provider".to_string(), json!("windows-rust"));
            ev.insert("wroteText".to_string(), json!(false));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                "validation_failed",
                "clipboard.set requires string text.",
                "Pass a string text argument.",
                ev,
                false,
            );
        };
        match clipboard::clipboard_set(text) {
            Ok(payload) => {
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("windows-rust"));
                ev.insert("mode".to_string(), json!("rust-win32"));
                ev.insert("hostTransport".to_string(), json!("in-process"));
                ev.insert("wroteText".to_string(), json!(true));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                ev.insert("nativeHostRoute".to_string(), json!(true));
                success(tool, started_at, payload, ev)
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Verify clipboard access on Windows and retry.",
            ),
        }
    }

    pub(super) fn pointer_move(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let Some((x, y)) = extract_xy(args) else {
            return self.validation_failure(tool, started_at, "pointer.move requires numeric x and y.");
        };
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        match input::pointer_move(x, y) {
            Ok(payload) => {
                let mut data = JsonObject::new();
                data.insert("action".to_string(), Value::Object(payload.clone()));
                data.insert("x".to_string(), json!(x));
                data.insert("y".to_string(), json!(y));
                success(tool, started_at, data, self.intrusive_action_evidence(&payload))
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Check provider.health for Windows availability, then retry with visible screen coordinates.",
            ),
        }
    }

    pub(super) fn pointer_click(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let Some((x, y)) = extract_xy(args) else {
            return self.validation_failure(tool, started_at, "pointer.click requires numeric x and y.");
        };
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        match input::pointer_click(x, y) {
            Ok(payload) => {
                let mut data = JsonObject::new();
                data.insert("action".to_string(), Value::Object(payload.clone()));
                data.insert("x".to_string(), json!(x));
                data.insert("y".to_string(), json!(y));
                success(tool, started_at, data, self.intrusive_action_evidence(&payload))
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Check provider.health for Windows availability, then retry with visible screen coordinates.",
            ),
        }
    }

    pub(super) fn input_type(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let text = args.get("text").and_then(Value::as_str).unwrap_or("");
        if text.is_empty() {
            return self.validation_failure(tool, started_at, "input.type requires non-empty text.");
        }
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        match input::keyboard_type(text) {
            Ok(payload) => {
                let mut data = JsonObject::new();
                data.insert("action".to_string(), Value::Object(payload.clone()));
                data.insert("textLength".to_string(), json!(text.len()));
                success(tool, started_at, data, self.intrusive_action_evidence(&payload))
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Focus the target control through a trusted profile, then retry keyboard fallback.",
            ),
        }
    }

    pub(super) fn input_key(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let key = args
            .get("key")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if key.is_empty() {
            return self.validation_failure(tool, started_at, "input.key requires key.");
        }
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        match input::keyboard_key(key) {
            Ok(payload) => {
                let mut data = JsonObject::new();
                data.insert("action".to_string(), Value::Object(payload.clone()));
                data.insert("key".to_string(), json!(key));
                success(tool, started_at, data, self.intrusive_action_evidence(&payload))
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Focus the target control through a trusted profile, then retry keyboard fallback.",
            ),
        }
    }

    pub(super) fn screenshot_capture(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let now = now_ms();
        let last = self.last_screenshot_timestamp();
        let bypass_throttle = self
            .env
            .get("WINDOWS_CONTROL_MCP_DISABLE_SCREENSHOT_THROTTLE")
            .is_some_and(|v| v == "1");
        if !bypass_throttle && last > 0 && now.saturating_sub(last) < SCREENSHOT_MIN_INTERVAL_MS {
            let mut ev = JsonObject::new();
            ev.insert("provider".to_string(), json!("windows-rust"));
            ev.insert("minIntervalMs".to_string(), json!(SCREENSHOT_MIN_INTERVAL_MS));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                "budget_exceeded",
                "screenshot.capture is throttled to at most once per second.",
                "Wait briefly before requesting another screenshot.",
                ev,
                true,
            );
        }

        let include_pixels = args
            .get("includePixels")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let capture_cursor = args
            .get("captureCursor")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let minimized_strategy = screenshot::MinimizedStrategy::parse(
            args.get("minimizedStrategy").and_then(Value::as_str),
        );
        let mut window_hash = args
            .get("windowHandleHash")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if window_hash.is_empty()
            && let Some(target_id) = args.get("targetId").and_then(Value::as_str)
        {
            let Some(target) = self.get_target(target_id.trim()) else {
                return self.missing_target_failure(tool, started_at, target_id);
            };
            if target.get("route").and_then(Value::as_str) == Some("dom") {
                let runtime_dir = crate::audit::runtime_dir(&self.env);
                let out_path = runtime_dir
                    .join("screenshots")
                    .join(format!("dom_{}.png", trace_id()));
                let before_session = window::SessionSnapshot::capture();
                return match dom::dom_screenshot(&target, &out_path) {
                    Ok(mut payload) => {
                        window::SessionSnapshot::capture().observation_since(before_session).attach(&mut payload, true);
                        payload.insert("windowStateChanged".to_string(), Value::Null);
                        payload.insert("wokeFromMinimized".to_string(), json!(false));
                        payload.insert("minimizedWakeAttempted".to_string(), json!(false));
                        self.set_last_screenshot_timestamp(now_ms());
                        let payload = match prepare_screenshot_pixels(
                            payload, include_pixels, MAX_PNG_BYTES, || File::open(&out_path),
                        ) {
                            Ok(payload) => payload,
                            Err(err) => return self.windows_provider_failure(tool, started_at, &err,
                                "Inspect the completed capture path and pngReadError; use includePixels=false for metadata-only output."),
                        };
                        let mut ev = JsonObject::new();
                        ev.insert("provider".to_string(), json!("dom"));
                        ev.insert("route".to_string(), json!("dom"));
                        for key in ["captureReliable", "backgroundSafe", "foregroundPreserved", "cursorPreserved",
                            "sessionObservationReason", "windowStateChanged", "wokeFromMinimized", "minimizedWakeAttempted"]
                            .into_iter().chain(PNG_EVIDENCE_FIELDS).chain(dom::SCREENSHOT_EVIDENCE_FIELDS) {
                            if let Some(value) = payload.get(key) {
                                ev.insert(key.to_string(), value.clone());
                            }
                        }
                        ev.insert("nativeRuntime".to_string(), json!("rust"));
                        success(tool, started_at, payload, ev)
                    }
                    Err(mut err) => {
                        err.payload.insert("windowStateChanged".to_string(), Value::Null);
                        err.payload.insert("wokeFromMinimized".to_string(), json!(false));
                        err.payload.insert("minimizedWakeAttempted".to_string(), json!(false));
                        window::SessionSnapshot::capture().observation_since(before_session).attach(&mut err.payload, true);
                        self.windows_provider_failure(tool, started_at, &err,
                            "Inspect captureStage and the original error; verify the CDP endpoint or output path before retrying.")
                    },
                };
            }
            if let Some(h) = target.get("windowHandleHash").and_then(Value::as_str) {
                window_hash = h.to_string();
            }
        }
        if window_hash.is_empty() {
            return self.validation_failure(
                tool,
                started_at,
                "screenshot.capture requires an explicit windowHandleHash or targetId with a supported capture route.",
            );
        }

        let out_path = crate::audit::runtime_dir(&self.env)
            .join("screenshots")
            .join(format!("shot_{}.png", trace_id()));

        match screenshot::screenshot_capture_with_options(
            &window_hash,
            &out_path,
            screenshot::CaptureOptions {
                minimized_strategy,
                capture_cursor,
            },
        ) {
            Ok(payload) => {
                self.set_last_screenshot_timestamp(now_ms());
                let payload = match prepare_screenshot_pixels(
                    payload, include_pixels, MAX_PNG_BYTES, || File::open(&out_path),
                ) {
                    Ok(payload) => payload,
                    Err(err) => return self.windows_provider_failure(tool, started_at, &err,
                        "Inspect the completed capture path and pngReadError; use includePixels=false for metadata-only output."),
                };
                let evidence = window_capture_evidence(&payload);
                success(tool, started_at, payload, evidence)
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Verify the target window handle with window.list and retry.",
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window_list_payload(truncated: bool) -> JsonObject {
        json!({
            "windows": [{"windowHandleHash": "controlled-window"}],
            "count": 1, "route": "win32-window-list",
            "truncated": truncated, "observationCompleted": !truncated,
            "enumerationScope": "visible_titled_top_level",
        }).as_object().unwrap().clone()
    }

    #[test]
    fn window_list_preserves_integer_limits_and_omission_default() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("window.list").unwrap();
        for (args, expected) in [
            (json!({}), 50),
            (json!({"limit": 1}), 1), (json!({"limit": 1.0}), 1),
            (json!({"limit": 17}), 17), (json!({"limit": 17.0}), 17),
            (json!({"limit": 200}), 200), (json!({"limit": 200.0}), 200),
        ] {
            let result = runtime.window_list_with_provider(
                &tool, now_ms(), args.as_object().unwrap(), |limit, include_untitled| {
                    assert_eq!(limit, expected, "{args}");
                    assert!(!include_untitled);
                    Ok(window_list_payload(false))
                },
            );
            assert_eq!(result["ok"], json!(true), "{args}");
            assert_eq!(result["data"]["limitedTo"], json!(expected));
            assert_eq!(result["evidence"]["limit"], json!(expected));
        }
    }

    #[test]
    fn window_list_rejects_invalid_limits_before_enumeration() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("window.list").unwrap();
        for value in [
            Value::Null, json!(true), json!("1"), json!(1.5),
            json!(0), json!(-1), json!(201), json!(u64::MAX),
        ] {
            let attempted = std::cell::Cell::new(false);
            let args = json!({"limit": value, "includeUntitled": true});
            let result = runtime.window_list_with_provider(
                &tool, now_ms(), args.as_object().unwrap(), |_, _| {
                    attempted.set(true);
                    Ok(window_list_payload(false))
                },
            );
            assert!(!attempted.get(), "{value}");
            assert_eq!(result["error"]["code"], json!("validation_failed"), "{value}");
            assert_eq!(result["evidence"]["inputPath"], json!("$.limit"));
            for key in [
                "windowEnumerationAttempted", "captureAttempted", "captureProduced",
                "dispatched", "verified", "observationCompleted",
            ] {
                assert_eq!(result["evidence"][key], json!(false), "{value}/{key}");
            }
            assert_eq!(result["evidence"].get("visualChangeObserved"), Some(&Value::Null));
            let summary = crate::result::apply_evidence_level(result, Some("summary"), None);
            assert!(!summary.contains_key("data"));
            assert_eq!(summary["evidence"]["windowEnumerationAttempted"], json!(false));
            assert_eq!(summary["evidence"]["inputPath"], json!("$.limit"));
        }
    }

    #[test]
    fn window_list_retains_native_bounded_enumeration_evidence() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("window.list").unwrap();
        for truncated in [false, true] {
            let native = window_list_payload(truncated);
            let result = runtime.window_list_with_provider(
                &tool, now_ms(), json!({"limit": 1}).as_object().unwrap(), |_, _| Ok(native.clone()),
            );
            assert_eq!(result["evidence"]["windowEnumerationAttempted"], json!(true));
            assert_eq!(result["evidence"]["dispatched"], json!(false));
            assert_eq!(result["evidence"]["verified"], json!(false));
            assert_eq!(result["evidence"].get("visualChangeObserved"), Some(&Value::Null));
            for key in ["route", "truncated", "observationCompleted", "enumerationScope"] {
                assert_eq!(result["data"][key], native[key], "{key}/{truncated}");
                assert_eq!(result["evidence"][key], native[key], "{key}/{truncated}");
            }
            let summary = crate::result::apply_evidence_level(result, Some("summary"), None);
            assert!(!summary.contains_key("data"));
            assert_eq!(summary["evidence"]["truncated"], json!(truncated));
            assert_eq!(summary["evidence"]["observationCompleted"], json!(!truncated));
        }
    }

    #[test]
    fn window_capture_evidence_retains_cleanup_and_withheld_output_without_promoting_session_state() {
        let payload = json!({
            "route": "wgc-d3d11", "captureReliable": false,
            "wgcCleanup": {
                "apiAcknowledged": false, "resourceReleaseVerified": false,
                "errors": [{ "resource": "Direct3D11CaptureFramePool.RemoveFrameArrived" }],
            },
            "wgcCleanupFailed": true, "captureProduced": true,
            "captureFrameReadbackCompleted": true, "captureOutputDelivered": false,
            "printWindowFallbackAttempted": false,
            "foregroundPreserved": null, "cursorPreserved": false, "backgroundSafe": false,
        }).as_object().unwrap().clone();
        let evidence = window_capture_evidence(&payload);
        for (key, value) in payload {
            assert_eq!(evidence.get(&key), Some(&value), "{key}");
        }
    }

    fn captured_png_payload(route: &str) -> JsonObject {
        json!({
            "route": route,
            "captureMethod": "controlled-png-output",
            "captureReliable": false,
            "backgroundSafe": false,
            "degradedReason": "wgc_unavailable_print_window_fallback",
            "wgcError": "Controlled original capture failure.",
            "intrusiveFallbackRequired": false,
            "path": "controlled.png",
            "bytes": 123,
            "foregroundPreserved": true,
            "cursorPreserved": false,
            "sessionObservationReason": "cursor_changed",
            "windowMinimizedBefore": true,
            "windowMinimizedAfter": false,
            "windowStateChanged": true,
            "minimizedWakeAttempted": true,
            "minimizedWakeApplied": true,
            "wokeFromMinimized": true,
            "wakeZOrderAtBottom": true,
            "wakeZOrderAboveShell": null,
            "wakeZOrderBoundary": "absolute_bottom",
            "wakeZOrderObservationScope": "non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot",
            "wakeForegroundPreserved": true,
        })
        .as_object()
        .unwrap()
        .clone()
    }

    #[test]
    fn screenshot_inline_pixels_reads_an_exact_budget_png_without_claiming_delivery() {
        let path = std::env::temp_dir().join(format!("wcm-inline-png-{}.png", trace_id()));
        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, 2, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer
                .write_image_data(&[255, 0, 0, 255, 0, 255, 0, 255])
                .unwrap();
            writer.finish().unwrap();
        }
        std::fs::write(&path, &png_bytes).unwrap();
        let result = prepare_screenshot_pixels(
            captured_png_payload("print-window"), true, png_bytes.len(), || File::open(&path),
        );
        std::fs::remove_file(&path).unwrap();
        let payload = result.unwrap();
        assert_eq!(payload["captureOutputCompleted"], json!(true));
        assert_eq!(payload["pngReadAttempted"], json!(true));
        assert_eq!(payload["pngReadCompleted"], json!(true));
        assert_eq!(payload["pngBytesRead"], json!(png_bytes.len()));
        assert_eq!(payload["pngByteBudget"], json!(png_bytes.len()));
        assert_eq!(payload["pngInlinePrepared"], json!(true));
        assert_eq!(payload["pngReadError"], Value::Null);
        assert_eq!(payload["pngReadFailureReason"], Value::Null);
        assert_eq!(
            BASE64_STANDARD.decode(payload["pngBase64"].as_str().unwrap()).unwrap(),
            png_bytes,
        );
        assert!(!payload.contains_key("pixelsDelivered"));

        let evidence = window_capture_evidence(&payload);
        for key in PNG_EVIDENCE_FIELDS {
            assert_eq!(evidence[key], payload[key]);
        }
        assert!(!evidence.contains_key("pngBase64"));
        assert!(!evidence.contains_key("path"));
        let tool = crate::catalog::tool_by_name("screenshot.capture").unwrap();
        let result = success(&tool, now_ms(), payload.clone(), evidence);
        let standard = crate::result::apply_evidence_level(
            result.clone(), Some("standard"), Some(&json!(1)),
        );
        assert_eq!(standard["data"]["pngBase64"], payload["pngBase64"]);
        assert_eq!(standard["outputBudget"]["status"], json!("over-budget"));
        let summary = crate::result::apply_evidence_level(result, Some("summary"), None);
        assert!(!summary.contains_key("data"));
        assert_eq!(summary["evidence"]["pngInlinePrepared"], json!(true));
        assert_eq!(summary["evidence"]["captureReliable"], json!(false));
        assert_eq!(summary["evidence"].get("wakeZOrderAboveShell"), Some(&Value::Null));
        assert_eq!(summary["evidence"]["wakeZOrderBoundary"], json!("absolute_bottom"));
        assert_eq!(
            summary["evidence"]["wakeZOrderObservationScope"],
            json!("non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot"),
        );
    }

    #[test]
    fn screenshot_inline_pixels_disabled_does_not_open_the_file() {
        let opened = std::cell::Cell::new(false);
        let missing = std::env::temp_dir().join(format!("wcm-inline-missing-{}.png", trace_id()));
        let payload = prepare_screenshot_pixels(
            captured_png_payload("dom"), false, 4, || {
                opened.set(true);
                File::open(&missing)
            },
        ).unwrap();
        assert!(!opened.get());
        assert_eq!(payload["captureOutputCompleted"], json!(true));
        assert_eq!(payload["pngReadAttempted"], json!(false));
        assert_eq!(payload["pngReadCompleted"], json!(false));
        assert_eq!(payload["pngBytesRead"], json!(0));
        assert_eq!(payload["pngInlinePrepared"], json!(false));
        assert_eq!(payload["pngReadError"], Value::Null);
        assert!(!payload.contains_key("pngBase64"));
    }

    #[test]
    fn screenshot_inline_pixels_open_failure_retains_capture_and_wake_evidence() {
        let missing = std::env::temp_dir().join(format!("wcm-inline-missing-{}.png", trace_id()));
        for (route, at_bottom, above_shell, boundary) in [
            ("dom", true, None, "absolute_bottom"),
            ("print-window", true, None, "absolute_bottom"),
            ("dom", false, Some(true), "immediate_shell_predecessor"),
            ("print-window", false, Some(true), "immediate_shell_predecessor"),
        ] {
            let mut original = captured_png_payload(route);
            original.insert("wakeZOrderAtBottom".to_string(), json!(at_bottom));
            original.insert("wakeZOrderAboveShell".to_string(), json!(above_shell));
            original.insert("wakeZOrderBoundary".to_string(), json!(boundary));
            let error = prepare_screenshot_pixels(
                original.clone(), true, 4, || File::open(&missing),
            ).unwrap_err();
            for (key, value) in &original {
                assert_eq!(&error.payload[key], value, "{key}");
            }
            assert_eq!(error.code, "provider_unavailable");
            assert_eq!(error.payload["captureOutputCompleted"], json!(true));
            assert_eq!(error.payload["pngReadAttempted"], json!(true));
            assert_eq!(error.payload["pngReadCompleted"], json!(false));
            assert_eq!(error.payload["pngBytesRead"], json!(0));
            assert_eq!(error.payload["pngInlinePrepared"], json!(false));
            assert_eq!(error.payload["pngReadFailureReason"], json!("inline_png_read_failed"));
            assert_eq!(error.payload["pngReadError"], json!(error.message));
            assert!(!error.payload.contains_key("pngBase64"));

            let runtime = Runtime::new(crate::types::RuntimeEnv::new());
            let tool = crate::catalog::tool_by_name("screenshot.capture").unwrap();
            let result = runtime.windows_provider_failure(&tool, now_ms(), &error, "Inspect the PNG.");
            assert_eq!(result["ok"], json!(false));
            assert_eq!(result["error"]["code"], json!("provider_unavailable"));
            assert_eq!(result["evidence"]["route"], json!(route));
            assert_eq!(result["evidence"]["captureOutputCompleted"], json!(true));
            assert_eq!(result["evidence"]["minimizedWakeApplied"], json!(true));
            assert_eq!(result["evidence"]["wakeZOrderAtBottom"], json!(at_bottom));
            assert_eq!(
                result["evidence"].get("wakeZOrderAboveShell"),
                Some(&json!(above_shell)),
            );
            assert_eq!(result["evidence"]["wakeZOrderBoundary"], json!(boundary));
            assert_eq!(
                result["evidence"]["wakeZOrderObservationScope"],
                json!("non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot"),
            );
            assert_eq!(result["evidence"]["backgroundSafe"], json!(false));
            assert_eq!(result["evidence"]["cursorPreserved"], json!(false));
            assert_eq!(result["evidence"]["degradedReason"], original["degradedReason"]);
            assert!(!result.contains_key("data"));
        }
    }

    struct LateReadFailure(std::io::Cursor<Vec<u8>>);

    impl Read for LateReadFailure {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let count = self.0.read(buffer)?;
            if count == 0 {
                Err(std::io::Error::other("Controlled late PNG read failure."))
            } else {
                Ok(count)
            }
        }
    }

    #[test]
    fn screenshot_inline_pixels_late_read_failure_reports_the_partial_prefix() {
        let error = prepare_screenshot_pixels(
            captured_png_payload("print-window"), true, 8,
            || Ok(LateReadFailure(std::io::Cursor::new(vec![1, 2, 3]))),
        ).unwrap_err();
        assert_eq!(error.code, "provider_unavailable");
        assert_eq!(error.payload["pngReadFailureReason"], json!("inline_png_read_failed"));
        assert_eq!(error.payload["pngBytesRead"], json!(3));
        assert_eq!(error.payload["pngReadCompleted"], json!(false));
        assert_eq!(error.payload["pngInlinePrepared"], json!(false));
        assert!(error.message.contains("Controlled late PNG read failure."));
        assert_eq!(error.payload["captureOutputCompleted"], json!(true));
        assert_eq!(error.payload["wgcError"], json!("Controlled original capture failure."));
        assert!(!error.payload.contains_key("pngBase64"));
    }

    #[test]
    fn screenshot_inline_pixels_over_budget_reads_only_one_sentinel_byte() {
        let mut original = captured_png_payload("dom");
        original.insert("captureReliable".to_string(), json!(true));
        let error = prepare_screenshot_pixels(
            original, true, 4, || Ok(std::io::Cursor::new(vec![1; 32])),
        ).unwrap_err();
        assert_eq!(error.code, "budget_exceeded");
        assert_eq!(error.payload["pngReadFailureReason"], json!("inline_png_budget_exceeded"));
        assert_eq!(error.payload["pngByteBudget"], json!(4));
        assert_eq!(error.payload["pngBytesRead"], json!(5));
        assert_eq!(error.payload["pngReadCompleted"], json!(false));
        assert_eq!(error.payload["pngInlinePrepared"], json!(false));
        assert_eq!(error.payload["captureOutputCompleted"], json!(true));
        assert_eq!(error.payload["captureReliable"], json!(true));
        assert_eq!(error.payload["route"], json!("dom"));
        assert!(!error.payload.contains_key("pngBase64"));
    }

    #[test]
    fn screenshot_evidence_keeps_final_state_and_wake_diagnostics_without_pixels() {
        let source = json!({
            "route":"none",
            "captureReliable":false,
            "backgroundSafe":false,
            "minimizedStrategy":"background_wake",
            "minimizedWakeAttempted":true,
            "minimizedWakeApplied":true,
            "wokeFromMinimized":true,
            "windowMinimizedBefore":true,
            "windowMinimizedAfter":null,
            "windowStateChanged":null,
            "zOrderLowered":true,
            "wakeZOrderAtBottom":false,
            "wakeZOrderAboveShell":null,
            "wakeZOrderBoundary":"unconfirmed",
            "wakeZOrderObservationScope":"non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot",
            "wakeForegroundPreserved":null,
            "wakeError":"Controlled final wake observation.",
            "foregroundPreserved":true,
            "cursorPreserved":true,
            "pngBase64":"controlled pixels",
            "path":"controlled.png",
        });
        let expected = json!({
            "provider":"windows-rust",
            "mode":"rust-win32",
            "hostTransport":"in-process",
            "nativeRuntime":"rust",
            "nativeHostRoute":true,
            "route":"none",
            "captureReliable":false,
            "backgroundSafe":false,
            "minimizedStrategy":"background_wake",
            "minimizedWakeAttempted":true,
            "minimizedWakeApplied":true,
            "wokeFromMinimized":true,
            "windowMinimizedBefore":true,
            "windowMinimizedAfter":null,
            "windowStateChanged":null,
            "zOrderLowered":true,
            "wakeZOrderAtBottom":false,
            "wakeZOrderAboveShell":null,
            "wakeZOrderBoundary":"unconfirmed",
            "wakeZOrderObservationScope":"non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot",
            "wakeForegroundPreserved":null,
            "wakeError":"Controlled final wake observation.",
            "foregroundPreserved":true,
            "cursorPreserved":true,
        });
        for (above_shell, boundary) in [
            (None, "unconfirmed"),
            (Some(false), "unconfirmed"),
            (Some(true), "immediate_shell_predecessor"),
        ] {
            let mut source = source.clone();
            let mut expected = expected.clone();
            source["wakeZOrderAboveShell"] = json!(above_shell);
            source["wakeZOrderBoundary"] = json!(boundary);
            expected["wakeZOrderAboveShell"] = json!(above_shell);
            expected["wakeZOrderBoundary"] = json!(boundary);
            let evidence = window_capture_evidence(source.as_object().unwrap());
            assert_eq!(json!(evidence), expected);
        }
    }
}
