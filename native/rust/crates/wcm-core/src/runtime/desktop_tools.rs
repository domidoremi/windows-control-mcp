use std::fs::File;
use std::io::Read;
use std::time::Instant;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::providers::capture_budget::MAX_PNG_BYTES;
use crate::providers::{ProviderError, clipboard, dom, input, screenshot, window};
use crate::result::{failure, now_ms, success, trace_id};
use crate::types::{JsonObject, ToolDefinition};

use super::{Runtime, SCREENSHOT_MIN_INTERVAL_MS, extract_xy};

const PNG_EVIDENCE_FIELDS: [&str; 11] = [
    "saveFileRequested",
    "fileSaved",
    "pngSource",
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
    let digest = initialize_png_output(&mut payload, include_pixels, byte_budget, true);
    if !include_pixels {
        return Ok(payload);
    }

    let mut bytes = Vec::new();
    // One sentinel byte distinguishes an exact-size PNG from an over-budget prefix.
    let read = open().and_then(|reader| reader.take(byte_budget as u64 + 1).read_to_end(&mut bytes));
    payload.insert("pngBytesRead".to_string(), json!(bytes.len()));
    prepare_inline_png(payload, &bytes, digest, byte_budget, read, true)
}

fn initialize_png_output(
    payload: &mut JsonObject, include_pixels: bool, byte_budget: usize, file_source: bool,
) -> Option<Value> {
    let digest = payload.remove("pngSha256");
    payload.insert("saveFileRequested".into(), json!(file_source));
    payload.insert("fileSaved".into(), json!(file_source));
    payload.insert("pngSource".into(), json!(if file_source { "file" } else { "memory" }));
    payload.insert("captureOutputCompleted".to_string(), json!(true));
    payload.insert("pngReadAttempted".to_string(), json!(include_pixels && file_source));
    payload.insert("pngReadCompleted".to_string(), json!(false));
    payload.insert("pngBytesRead".to_string(), json!(0));
    payload.insert("pngByteBudget".to_string(), json!(byte_budget));
    payload.insert("pngInlinePrepared".to_string(), json!(false));
    payload.insert("pngReadError".to_string(), Value::Null);
    payload.insert("pngReadFailureReason".to_string(), Value::Null);
    digest
}

fn prepare_memory_screenshot_pixels(
    mut payload: JsonObject, bytes: Vec<u8>, byte_budget: usize,
) -> Result<JsonObject, ProviderError> {
    let digest = initialize_png_output(&mut payload, true, byte_budget, false);
    prepare_inline_png(payload, &bytes, digest, byte_budget, Ok(bytes.len()), false)
}

fn prepare_inline_png(
    mut payload: JsonObject, bytes: &[u8], digest: Option<Value>, byte_budget: usize,
    read: std::io::Result<usize>, file_source: bool,
) -> Result<JsonObject, ProviderError> {
    let expected = payload.get("bytes").and_then(Value::as_u64);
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
        Ok(_) if bytes.is_empty() || expected != Some(bytes.len() as u64) => (
            "provider_unavailable",
            "inline_png_size_mismatch",
            format!("Could not confirm the captured PNG size after reading {} bytes.", bytes.len()),
        ),
        Ok(_) if digest.as_ref().and_then(Value::as_str) != Some(format!("{:x}", Sha256::digest(&bytes)).as_str()) => (
            "provider_unavailable",
            "inline_png_content_mismatch",
            "Could not match the inline PNG to the bytes produced by the capture provider.".into(),
        ),
        Ok(_) => {
            payload.insert("pngReadCompleted".to_string(), json!(file_source));
            payload.insert("pngInlinePrepared".to_string(), json!(true));
            payload.insert("pngBase64".to_string(), json!(BASE64_STANDARD.encode(&bytes)));
            return Ok(payload);
        }
    };
    payload.insert("ok".to_string(), json!(false));
    payload.insert("captureOutputDelivered".to_string(), json!(false));
    payload.insert("pngReadFailureReason".to_string(), json!(reason));
    payload.insert("pngReadError".to_string(), json!(message));
    Err(ProviderError::new(code, message, payload))
}

fn prepare_screenshot_output<R: Read>(
    payload: JsonObject,
    before_inline_capture: Option<window::SessionSnapshot>,
    open: impl FnOnce() -> std::io::Result<R>,
    sample_after: impl FnOnce() -> window::SessionSnapshot,
) -> Result<JsonObject, ProviderError> {
    observe_screenshot_output(
        prepare_screenshot_pixels(payload, before_inline_capture.is_some(), MAX_PNG_BYTES, open),
        before_inline_capture, sample_after,
    )
}

fn observe_screenshot_output(
    mut result: Result<JsonObject, ProviderError>,
    before_inline_capture: Option<window::SessionSnapshot>,
    sample_after: impl FnOnce() -> window::SessionSnapshot,
) -> Result<JsonObject, ProviderError> {
    if let Some(before) = before_inline_capture {
        let outer = sample_after().observation_since(before);
        let payload = match &mut result {
            Ok(data) => data,
            Err(error) => &mut error.payload,
        };
        // Only the session interval extends through readback. Keep the provider's window samples.
        let minimized_before = payload.get("windowMinimizedBefore").and_then(Value::as_bool);
        let minimized_after = payload.get("windowMinimizedAfter").and_then(Value::as_bool);
        crate::providers::action_evidence::retain_provider_observation(
            payload, outer, minimized_before, minimized_after,
        );
        let provider_safe = payload.get("backgroundSafe") == Some(&json!(true));
        payload.remove("sessionObservationReason");
        outer.attach(payload, provider_safe);
    }
    result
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
        "windowState",
        "pngPlaceholder",
        "pngDimensions",
        "captureRegion",
        "providerObservation",
        "dispatched",
        "verified",
        "visualChangeObserved",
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

fn populate_non_capture_evidence(evidence: &mut JsonObject) {
    evidence.insert("route".to_string(), json!("none"));
    evidence.insert("captureRoute".to_string(), json!("none"));
    evidence.insert("observationStatus".to_string(), json!("unavailable"));
    evidence.insert("visualChangeObserved".to_string(), Value::Null);
    screenshot::mark_capture_not_attempted(evidence);
    for key in [
        "minimizedWakeAttempted",
        "minimizedWakeApplied",
        "dispatched",
        "observationCompleted",
        "intrusiveFallbackRequired",
        "verified",
    ] {
        evidence.insert(key.to_string(), json!(false));
    }
}

struct ScreenshotReservation<'a>(&'a Runtime);

impl Drop for ScreenshotReservation<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.state.write() {
            state.screenshot_in_flight = false;
        }
    }
}

fn screenshot_validation_failure(
    runtime: &Runtime,
    tool: &ToolDefinition,
    started_at: i64,
    input_path: &str,
    message: &str,
    degraded_reason: Option<&'static str>,
) -> JsonObject {
    let mut result = runtime.validation_failure(tool, started_at, message);
    if let Some(evidence) = result.get_mut("evidence").and_then(Value::as_object_mut) {
        evidence.insert("inputPath".to_string(), json!(input_path));
        populate_non_capture_evidence(evidence);
        if let Some(reason) = degraded_reason {
            evidence.insert("degradedReason".to_string(), json!(reason));
        }
    }
    result
}

impl Runtime {
    pub(super) fn window_list(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        self.window_list_with_provider(tool, started_at, args, window::window_list_filtered)
    }

    fn window_list_with_provider(
        &self, tool: &ToolDefinition, started_at: i64, args: &JsonObject,
        enumerate: impl FnOnce(usize, usize, bool, window::WindowFilters<'_>) -> Result<JsonObject, ProviderError>,
    ) -> JsonObject {
        let invalid = |path: &str, message: &str| {
            let mut failure = self.validation_failure(tool, started_at, message);
            if let Some(evidence) = failure.get_mut("evidence").and_then(Value::as_object_mut) {
                evidence.insert("inputPath".to_string(), json!(path));
                evidence.insert("route".to_string(), json!("none"));
                evidence.insert("windowEnumerationAttempted".to_string(), json!(false));
                evidence.insert("observationCompleted".to_string(), json!(false));
                screenshot::mark_capture_not_attempted(evidence);
                evidence.insert("dispatched".to_string(), json!(false));
                evidence.insert("verified".to_string(), json!(false));
                evidence.insert("visualChangeObserved".to_string(), Value::Null);
            }
            failure
        };
        let limit = match args.get("limit") {
            None => 50,
            Some(value) => match crate::plan::integral_json_i64(value, 1..=200) {
                Some(limit) => limit as usize,
                None => return invalid("$.limit", "window.list.limit must be an integer between 1 and 200."),
            },
        };
        let offset = match args.get("offset") {
            None => 0,
            Some(value) => match crate::plan::integral_json_i64(value, 0..=u32::MAX as i64) {
                Some(offset) => offset as u32,
                None => return invalid("$.offset", "window.list.offset must be an integer between 0 and 4294967295."),
            },
        };
        let include_untitled = match args.get("includeUntitled") {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return invalid("$.includeUntitled", "window.list.includeUntitled must be a boolean."),
        };
        if args.contains_key("titleContains") && args.contains_key("titleExact") {
            return invalid("$.titleExact", "Specify titleContains or titleExact, never both.");
        }
        for name in ["titleContains", "titleExact", "className", "processName", "windowHandleHash"] {
            if let Some(value) = args.get(name)
                && !value.as_str().is_some_and(|text| !text.trim().is_empty())
            {
                return invalid(&format!("$.{name}"), &format!("window.list.{name} must be a non-blank string."));
            }
        }
        let title_filter = window::TitleFilter::from_query(args);
        let process_id = match args.get("processId") {
            None => None,
            Some(value) => {
                let Some(pid) = super::core_tools::window_process_id(value) else {
                    return invalid("$.processId", "window.list.processId must be an integer between 1 and 4294967295.");
                };
                Some(pid)
            }
        };
        let class_name = args.get("className").and_then(Value::as_str);
        let process_name = args.get("processName").and_then(Value::as_str);
        let filters = window::WindowFilters {
            title: title_filter, process_id, class_name, process_name,
            handle_hash: args.get("windowHandleHash").and_then(Value::as_str).map(str::trim),
        };
        let filtered = filters != window::WindowFilters::default();
        match enumerate(limit, offset as usize, include_untitled, filters) {
            Ok(mut payload) => {
                let windows = payload.remove("windows").unwrap_or_else(|| json!([]));
                let count = payload.remove("count").unwrap_or_else(|| json!(0));
                let mut data = JsonObject::new();
                // A one-row page alone does not establish a unique filtered match.
                if filtered && offset == 0
                    && payload.get("observationCompleted") == Some(&Value::Bool(true))
                    && let Some([window]) = windows.as_array().map(Vec::as_slice)
                    && let Some(hash) = window.get("windowHandleHash").and_then(Value::as_str)
                {
                    data.insert("windowHandleHash".to_string(), json!(hash));
                }
                data.insert("offset".into(), json!(offset));
                // An unreadable selector leaves the position of later matches uncertain.
                if payload.get("truncated") == Some(&Value::Bool(true))
                    && ["titleFilterComplete", "processIdFilterComplete", "classNameFilterComplete", "processNameFilterComplete"]
                        .iter().all(|key| payload.get(*key) != Some(&Value::Bool(false)))
                    && let Some(next) = offset.checked_add(limit as u32)
                {
                    data.insert("nextOffset".into(), json!(next));
                }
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
                for key in [
                    "route", "truncated", "titleFilterComplete", "observationCompleted", "enumerationScope",
                    "requestedProcessId", "processIdFilterComplete", "classNameFilterComplete",
                    "processNameFilterComplete",
                ] {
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

    pub(super) fn window_set_bounds(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        self.window_set_bounds_with_provider(tool, started_at, args, window::window_set_bounds)
    }

    fn window_set_bounds_with_provider(
        &self, tool: &ToolDefinition, started_at: i64, args: &JsonObject,
        set: impl FnOnce(&str, i32, i32, i32, i32) -> Result<JsonObject, ProviderError>,
    ) -> JsonObject {
        let [left, top, width, height] = match crate::plan::parse_window_bounds(args) {
            Ok(bounds) => bounds,
            Err(error) => {
                let mut result = self.validation_failure(tool, started_at, &error.message);
                if let Some(evidence) = result.get_mut("evidence").and_then(Value::as_object_mut) {
                    super::populate_pre_dispatch_validation_evidence(
                        tool, &Value::Object(args.clone()), &error.input_path, evidence,
                    );
                }
                return result;
            }
        };
        let hash = args["windowHandleHash"].as_str().unwrap().trim();
        match set(hash, left, top, width, height) {
            Ok(payload) => {
                // Geometry receipts contain no application text; retain the readback and
                // dispatch evidence when workflows remove the direct-call data object.
                let mut evidence = payload.clone();
                evidence.insert("hostTransport".into(), json!("in-process"));
                evidence.insert("nativeRuntime".into(), json!("rust"));
                evidence.insert("nativeHostRoute".into(), json!(true));
                success(tool, started_at, payload, evidence)
            }
            Err(error) => self.windows_provider_failure(tool, started_at, &error,
                "Inspect the current window state with window.list. Do not restore, retry or adjust geometry automatically after an unconfirmed dispatch."),
        }
    }

    pub(super) fn window_focus(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let hash = match args.get("windowHandleHash") {
            Some(Value::String(raw)) if !raw.trim().is_empty() => raw.trim(),
            _ => {
                let mut res = self.validation_failure(
                    tool,
                    started_at,
                    "window.focus requires windowHandleHash.",
                );
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!("$.windowHandleHash"));
                    ev.insert("foregroundChanged".to_string(), json!(false));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                }
                return res;
            }
        };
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
        let hash = match args.get("windowHandleHash") {
            Some(Value::String(raw)) if !raw.trim().is_empty() => raw.trim(),
            _ => {
                let mut res = self.validation_failure(
                    tool,
                    started_at,
                    "window.restore requires windowHandleHash.",
                );
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!("$.windowHandleHash"));
                    ev.insert("restoreApplied".to_string(), json!(false));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                }
                return res;
            }
        };
        let restore_maximized = match args.get("restoreMaximized") {
            None => false,
            Some(Value::Bool(value)) => *value,
            Some(_) => {
                let mut res = self.validation_failure(tool, started_at, "restoreMaximized must be a boolean.");
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".into(), json!("$.restoreMaximized"));
                    ev.insert("restoreApplied".into(), json!(false));
                    ev.insert("dispatched".into(), json!(false));
                    ev.insert("verified".into(), json!(false));
                }
                return res;
            }
        };
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        match window::window_restore_with_options(hash, restore_maximized) {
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
        self.clipboard_get_with_provider(tool, started_at, args, clipboard::clipboard_get)
    }

    fn clipboard_get_with_provider(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
        read_clipboard: impl FnOnce(usize, bool) -> Result<JsonObject, ProviderError>,
    ) -> JsonObject {
        let include_text = match args.get("includeText") {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                let mut res = self.validation_failure(
                    tool,
                    started_at,
                    "clipboard.get.includeText must be a boolean.",
                );
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!("$.includeText"));
                    ev.insert("clipboardReadAttempted".to_string(), json!(false));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                }
                return res;
            }
        };
        let max_chars = match args.get("maxChars") {
            None => 200_000usize,
            Some(value) => {
                let Some(parsed) = crate::plan::integral_json_i64(value, 0..=200_000) else {
                    let mut res = self.validation_failure(
                        tool,
                        started_at,
                        "clipboard.get.maxChars must be an integer between 0 and 200000.",
                    );
                    if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                        ev.insert("inputPath".to_string(), json!("$.maxChars"));
                        ev.insert("clipboardReadAttempted".to_string(), json!(false));
                        ev.insert("dispatched".to_string(), json!(false));
                        ev.insert("verified".to_string(), json!(false));
                    }
                    return res;
                };
                parsed as usize
            }
        };
        match read_clipboard(max_chars, include_text) {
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
        self.clipboard_set_with_provider(tool, started_at, args, clipboard::clipboard_set)
    }

    fn clipboard_set_with_provider(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
        write: impl FnOnce(&str, Option<u32>) -> Result<JsonObject, ProviderError>,
    ) -> JsonObject {
        // CF_UNICODETEXT readers stop at the first NUL, even inside a Rust string.
        let Some(text) = args.get("text").and_then(Value::as_str).filter(|s| !s.contains('\0')) else {
            let mut ev = JsonObject::new();
            ev.insert("provider".to_string(), json!("windows-rust"));
            ev.insert("inputPath".to_string(), json!("$.text"));
            ev.insert("wroteText".to_string(), json!(false));
            ev.insert("dispatched".to_string(), json!(false));
            ev.insert("verified".to_string(), json!(false));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                "validation_failed",
                "clipboard.set requires a string without NUL characters.",
                "Pass text without U+0000 to avoid truncation on Windows.",
                ev,
                false,
            );
        };
        let expected_sequence = match args.get("expectedSequenceNumber") {
            None => None,
            Some(value) => {
                let Some(parsed) = crate::plan::integral_json_i64(value, 1..=i64::from(u32::MAX)) else {
                    let mut result = self.validation_failure(
                        tool, started_at,
                        "clipboard.set.expectedSequenceNumber must be an integer between 1 and 4294967295.",
                    );
                    if let Some(evidence) = result.get_mut("evidence").and_then(Value::as_object_mut) {
                        evidence.insert("inputPath".into(), json!("$.expectedSequenceNumber"));
                        evidence.insert("wroteText".into(), json!(false));
                        evidence.insert("dispatched".into(), json!(false));
                        evidence.insert("verified".into(), json!(false));
                    }
                    return result;
                };
                Some(parsed as u32)
            }
        };
        match write(text, expected_sequence) {
            Ok(payload) => {
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("windows-rust"));
                ev.insert("mode".to_string(), json!("rust-win32"));
                ev.insert("hostTransport".to_string(), json!("in-process"));
                ev.insert("wroteText".to_string(), json!(true));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                ev.insert("nativeHostRoute".to_string(), json!(true));
                for key in ["expectedSequenceNumber", "observedSequenceNumber", "sequenceMatched"] {
                    if let Some(value) = payload.get(key) {
                        ev.insert(key.into(), value.clone());
                    }
                }
                success(tool, started_at, payload, ev)
            }
            Err(err) => {
                let clipboard_emptied =
                    err.payload.get("clipboardEmptied").and_then(Value::as_bool) == Some(true);
                let next_action = if clipboard_emptied {
                    "Do not automatically retry. Check the current clipboard; the previous contents cannot be restored by this call."
                } else if err.payload.get("sequenceMatched") == Some(&Value::Bool(false)) {
                    "Do not automatically retry. Read clipboard.get again and confirm the current clipboard before choosing a new expectedSequenceNumber."
                } else {
                    "Verify clipboard access on Windows and retry."
                };
                let mut result =
                    self.windows_provider_failure(tool, started_at, &err, next_action);
                if let Some(evidence) = result.get_mut("evidence").and_then(Value::as_object_mut) {
                    evidence.insert("clipboardEmptied".to_string(), json!(clipboard_emptied));
                    evidence.insert("wroteText".to_string(), json!(false));
                    evidence.insert("dispatched".to_string(), json!(clipboard_emptied));
                    evidence.insert("verified".to_string(), json!(false));
                }
                if clipboard_emptied
                    && let Some(error) = result.get_mut("error").and_then(Value::as_object_mut)
                {
                    error.insert("recoverable".to_string(), json!(false));
                }
                result
            }
        }
    }

    pub(super) fn pointer_move(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let (x, y) = match extract_xy(args) {
            Ok(coords) => coords,
            Err(input_path) => {
                let mut res = self.validation_failure(
                    tool,
                    started_at,
                    "pointer.move requires integer x and y within i32 bounds.",
                );
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!(input_path));
                    ev.insert("pointerMoved".to_string(), json!(false));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                }
                return res;
            }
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
        let (x, y) = match extract_xy(args) {
            Ok(coords) => coords,
            Err(input_path) => {
                let mut res = self.validation_failure(
                    tool,
                    started_at,
                    "pointer.click requires integer x and y within i32 bounds.",
                );
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!(input_path));
                    ev.insert("pointerClicked".to_string(), json!(false));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                }
                return res;
            }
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
        let text = match args.get("text") {
            Some(Value::String(raw)) if !raw.is_empty() => raw.as_str(),
            _ => {
                let mut res =
                    self.validation_failure(tool, started_at, "input.type requires non-empty text.");
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!("$.text"));
                    ev.insert("keyboardInput".to_string(), json!(false));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                }
                return res;
            }
        };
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
        let key = match args.get("key") {
            Some(Value::String(raw)) if !raw.trim().is_empty() => raw.trim(),
            _ => {
                let mut res = self.validation_failure(tool, started_at, "input.key requires key.");
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("inputPath".to_string(), json!("$.key"));
                    ev.insert("keyboardInput".to_string(), json!(false));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                }
                return res;
            }
        };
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

    fn reserve_screenshot(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        now: Instant,
    ) -> Result<Option<ScreenshotReservation<'_>>, JsonObject> {
        if self
            .env
            .get("WINDOWS_CONTROL_MCP_DISABLE_SCREENSHOT_THROTTLE")
            .is_some_and(|v| v == "1")
        {
            return Ok(None);
        }
        // Agent connections share this runtime. Do not hold the state lock during provider I/O.
        let Ok(mut state) = self.state.write() else {
            let mut ev = JsonObject::new();
            populate_non_capture_evidence(&mut ev);
            ev.insert(
                "degradedReason".into(),
                json!("screenshot_state_unavailable"),
            );
            return Err(failure(
                tool,
                started_at,
                "internal_error",
                "Screenshot throttle state is unavailable.",
                "Restart the runtime before retrying the capture.",
                ev,
                false,
            ));
        };
        let in_flight = state.screenshot_in_flight;
        // Floor elapsed milliseconds so the remaining wait rounds up.
        let retry_after_ms = state.last_screenshot_completed
            .map(|last| now.saturating_duration_since(last).as_millis())
            .filter(|&elapsed| elapsed < SCREENSHOT_MIN_INTERVAL_MS as u128)
            .map(|elapsed| SCREENSHOT_MIN_INTERVAL_MS - elapsed as i64);
        if in_flight || retry_after_ms.is_some() {
            drop(state);
            let mut ev = JsonObject::new();
            ev.insert("provider".to_string(), json!("windows-rust"));
            ev.insert("minIntervalMs".to_string(), json!(SCREENSHOT_MIN_INTERVAL_MS));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            if in_flight {
                ev.insert("degradedReason".into(), json!("screenshot_in_progress"));
            } else if let Some(ms) = retry_after_ms {
                ev.insert("retryAfterMs".into(), json!(ms));
            }
            populate_non_capture_evidence(&mut ev);
            return Err(failure(
                tool,
                started_at,
                "budget_exceeded",
                "screenshot.capture is throttled to at most once per second.",
                if in_flight {
                    "Wait for the active screenshot to finish before retrying."
                } else {
                    "Wait at least evidence.retryAfterMs milliseconds before retrying the screenshot."
                },
                ev,
                true,
            ));
        }
        state.screenshot_in_flight = true;
        Ok(Some(ScreenshotReservation(self)))
    }

    pub(super) fn screenshot_capture(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let include_pixels = match args.get("includePixels") {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                return screenshot_validation_failure(
                    self,
                    tool,
                    started_at,
                    "$.includePixels",
                    "screenshot.capture.includePixels must be a boolean.",
                    None,
                );
            }
        };
        let save_file = match args.get("saveFile") {
            None => true,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return screenshot_validation_failure(
                self, tool, started_at, "$.saveFile",
                "screenshot.capture.saveFile must be a boolean.", None,
            ),
        };
        if !save_file && !include_pixels {
            return screenshot_validation_failure(
                self, tool, started_at, "$.saveFile",
                "saveFile=false requires includePixels=true or a direct MCP includeImage=true request.", None,
            );
        }
        let capture_cursor = match args.get("captureCursor") {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                return screenshot_validation_failure(
                    self,
                    tool,
                    started_at,
                    "$.captureCursor",
                    "screenshot.capture.captureCursor must be a boolean.",
                    None,
                );
            }
        };
        let minimized_strategy = match args.get("minimizedStrategy") {
            None => screenshot::MinimizedStrategy::ReportOnly,
            Some(Value::String(raw)) if raw == "report_only" => screenshot::MinimizedStrategy::ReportOnly,
            Some(Value::String(raw)) if raw == "background_wake" => {
                screenshot::MinimizedStrategy::BackgroundWake
            }
            Some(_) => {
                return screenshot_validation_failure(
                    self,
                    tool,
                    started_at,
                    "$.minimizedStrategy",
                    "screenshot.capture.minimizedStrategy must be report_only or background_wake.",
                    Some("minimized_strategy_invalid"),
                );
            }
        };
        if let Some(reason_val) = args.get("reason")
            && !reason_val.is_string()
        {
            return screenshot_validation_failure(
                self,
                tool,
                started_at,
                "$.reason",
                "screenshot.capture.reason must be a string.",
                None,
            );
        }
        let explicit_window_hash = match args.get("windowHandleHash") {
            None => None,
            Some(Value::String(raw)) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return screenshot_validation_failure(
                        self,
                        tool,
                        started_at,
                        "$.windowHandleHash",
                        "screenshot.capture.windowHandleHash must be a non-empty string when provided.",
                        None,
                    );
                }
                Some(trimmed.to_string())
            }
            Some(_) => {
                return screenshot_validation_failure(
                    self,
                    tool,
                    started_at,
                    "$.windowHandleHash",
                    "screenshot.capture.windowHandleHash must be a string.",
                    None,
                );
            }
        };
        let target_id_opt = match args.get("targetId") {
            None => None,
            Some(Value::String(raw)) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return screenshot_validation_failure(
                        self,
                        tool,
                        started_at,
                        "$.targetId",
                        "screenshot.capture.targetId must be a non-empty string when provided.",
                        None,
                    );
                }
                Some((raw.as_str(), trimmed))
            }
            Some(_) => {
                return screenshot_validation_failure(
                    self,
                    tool,
                    started_at,
                    "$.targetId",
                    "screenshot.capture.targetId must be a string.",
                    None,
                );
            }
        };
        let region = if let Some(value) = args.get("region") {
            match screenshot::CaptureRegion::parse(value, "$.region") {
                Ok(region) => Some(region),
                Err(path) => return screenshot_validation_failure(
                    self, tool, started_at, &path,
                    "screenshot.capture.region requires nonnegative integer offsets and positive integer dimensions in pixels.",
                    None,
                ),
            }
        } else {
            None
        };
        let mut window_hash = explicit_window_hash.clone().unwrap_or_default();
        let mut dom_target: Option<JsonObject> = None;
        if let Some((raw_target_id, trimmed_target_id)) = target_id_opt {
            let Some(target) = self.get_target(trimmed_target_id) else {
                let mut res = self.missing_target_failure(tool, started_at, raw_target_id);
                if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                    populate_non_capture_evidence(ev);
                }
                return res;
            };
            if target.get("route").and_then(Value::as_str) == Some("dom") {
                if explicit_window_hash.is_some() {
                    return screenshot_validation_failure(
                        self,
                        tool,
                        started_at,
                        "$.windowHandleHash",
                        "screenshot.capture cannot combine an explicit windowHandleHash with a DOM targetId.",
                        Some("screenshot_target_window_conflict"),
                    );
                }
                if region.is_some() {
                    return screenshot_validation_failure(
                        self, tool, started_at, "$.region",
                        "screenshot.capture.region requires a native window, not a DOM target.",
                        Some("screenshot_region_unsupported"),
                    );
                }
                dom_target = Some(target);
            } else if let Some(h) = target
                .get("windowHandleHash")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(ref explicit_hash) = explicit_window_hash {
                    if !explicit_hash.eq_ignore_ascii_case(h) {
                        return screenshot_validation_failure(
                            self,
                            tool,
                            started_at,
                            "$.windowHandleHash",
                            "screenshot.capture explicit windowHandleHash conflicts with targetId's windowHandleHash.",
                            Some("screenshot_target_window_conflict"),
                        );
                    }
                } else {
                    window_hash = h.to_string();
                }
            } else if explicit_window_hash.is_some() {
                return screenshot_validation_failure(
                    self,
                    tool,
                    started_at,
                    "$.windowHandleHash",
                    "screenshot.capture cannot combine an explicit windowHandleHash with a targetId that has no windowHandleHash.",
                    Some("screenshot_target_window_conflict"),
                );
            }
        }
        if dom_target.is_none() && window_hash.is_empty() {
            let input_path = if target_id_opt.is_some() {
                "$.targetId"
            } else {
                "$.windowHandleHash"
            };
            return screenshot_validation_failure(
                self,
                tool,
                started_at,
                input_path,
                "screenshot.capture requires an explicit windowHandleHash or targetId with a supported capture route.",
                None,
            );
        }

        let reservation = match self.reserve_screenshot(tool, started_at, Instant::now()) {
            Ok(reservation) => reservation,
            Err(failure) => return failure,
        };

        if let Some(target) = dom_target {
                let out_path = save_file.then(|| crate::audit::runtime_dir(&self.env)
                    .join("screenshots")
                    .join(format!("dom_{}.png", trace_id())));
                let before_session = window::SessionSnapshot::capture();
                let capture = if let Some(path) = &out_path {
                    dom::dom_screenshot(&target, path).map(|payload| (payload, None))
                } else {
                    dom::dom_screenshot_in_memory(&target).map(|(payload, bytes)| (payload, Some(bytes)))
                };
                return match capture {
                    Ok((mut payload, memory_png)) => {
                        payload.insert("captureCursorRequested".to_string(), json!(capture_cursor));
                        payload.insert("wgcCursorSettingAcknowledged".to_string(), Value::Null);
                        window::SessionSnapshot::capture().observation_since(before_session).attach(&mut payload, true);
                        payload.insert("minimizedStrategy".to_string(), json!(minimized_strategy.as_str()));
                        payload.insert("minimizedStrategyScope".to_string(), json!("not_applied_dom_route"));
                        payload.insert("windowStateChanged".to_string(), Value::Null);
                        payload.insert("wokeFromMinimized".to_string(), json!(false));
                        payload.insert("minimizedWakeAttempted".to_string(), json!(false));
                        payload.insert("minimizedWakeApplied".to_string(), json!(false));
                        self.set_screenshot_time(now_ms(), Some(Instant::now()));
                        drop(reservation);
                        let output = if let Some(bytes) = memory_png {
                            observe_screenshot_output(
                                prepare_memory_screenshot_pixels(payload, bytes, MAX_PNG_BYTES),
                                Some(before_session), window::SessionSnapshot::capture,
                            )
                        } else {
                            prepare_screenshot_output(
                                payload, include_pixels.then_some(before_session),
                                || File::open(out_path.as_ref().expect("saved DOM PNG path")),
                                window::SessionSnapshot::capture,
                            )
                        };
                        let payload = match output {
                            Ok(payload) => payload,
                            Err(err) => return self.windows_provider_failure(tool, started_at, &err,
                                "Inspect the capture output evidence and pngReadError; use saveFile=true without includePixels or includeImage for metadata-only output."),
                        };
                        let mut ev = JsonObject::new();
                        ev.insert("provider".to_string(), json!("dom"));
                        ev.insert("route".to_string(), json!("dom"));
                        for key in ["captureCursorRequested", "wgcCursorSettingAcknowledged",
                            "captureReliable", "backgroundSafe", "foregroundPreserved", "cursorPreserved",
                            "sessionObservationReason", "providerObservation", "minimizedStrategy", "minimizedStrategyScope",
                            "windowStateChanged", "wokeFromMinimized", "minimizedWakeAttempted", "minimizedWakeApplied"]
                            .into_iter().chain(PNG_EVIDENCE_FIELDS).chain(dom::SCREENSHOT_EVIDENCE_FIELDS) {
                            if let Some(value) = payload.get(key) {
                                ev.insert(key.to_string(), value.clone());
                            }
                        }
                        ev.insert("nativeRuntime".to_string(), json!("rust"));
                        success(tool, started_at, payload, ev)
                    }
                    Err(mut err) => {
                        err.payload.insert("saveFileRequested".into(), json!(save_file));
                        err.payload.entry("fileSaved".to_string()).or_insert(json!(false));
                        err.payload.insert("captureCursorRequested".to_string(), json!(capture_cursor));
                        err.payload.insert("wgcCursorSettingAcknowledged".to_string(), Value::Null);
                        err.payload.insert("minimizedStrategy".to_string(), json!(minimized_strategy.as_str()));
                        err.payload.insert("minimizedStrategyScope".to_string(), json!("not_applied_dom_route"));
                        err.payload.insert("windowStateChanged".to_string(), Value::Null);
                        err.payload.insert("wokeFromMinimized".to_string(), json!(false));
                        err.payload.insert("minimizedWakeAttempted".to_string(), json!(false));
                        err.payload.insert("minimizedWakeApplied".to_string(), json!(false));
                        window::SessionSnapshot::capture().observation_since(before_session).attach(&mut err.payload, true);
                        self.windows_provider_failure(tool, started_at, &err,
                            "Inspect captureStage and the original error; verify the CDP endpoint or output path before retrying.")
                    },
                };
        }

        let out_path = save_file.then(|| crate::audit::runtime_dir(&self.env)
            .join("screenshots")
            .join(format!("shot_{}.png", trace_id())));

        let before_inline_capture = include_pixels.then(window::SessionSnapshot::capture);
        let options = screenshot::CaptureOptions { minimized_strategy, capture_cursor };
        let capture = if let Some(path) = &out_path {
            screenshot::screenshot_capture_with_region(&window_hash, path, options, region)
                .map(|payload| (payload, None))
        } else {
            screenshot::screenshot_capture_in_memory_with_region(&window_hash, options, region)
                .map(|(payload, bytes)| (payload, Some(bytes)))
        };
        match capture {
            Ok((payload, memory_png)) => {
                self.set_screenshot_time(now_ms(), Some(Instant::now()));
                drop(reservation);
                let output = if let Some(bytes) = memory_png {
                    observe_screenshot_output(
                        prepare_memory_screenshot_pixels(payload, bytes, MAX_PNG_BYTES),
                        before_inline_capture, window::SessionSnapshot::capture,
                    )
                } else {
                    prepare_screenshot_output(
                        payload, before_inline_capture,
                        || File::open(out_path.as_ref().expect("saved native PNG path")),
                        window::SessionSnapshot::capture,
                    )
                };
                let payload = match output {
                    Ok(payload) => payload,
                    Err(err) => return self.windows_provider_failure(tool, started_at, &err,
                        "Inspect the capture output evidence and pngReadError; use saveFile=true without includePixels or includeImage for metadata-only output."),
                };
                let evidence = window_capture_evidence(&payload);
                success(tool, started_at, payload, evidence)
            }
            Err(mut err) => {
                err.payload.insert("saveFileRequested".into(), json!(save_file));
                err.payload.entry("fileSaved".to_string()).or_insert(json!(false));
                // Region bounds can only be validated after paying for a full native frame.
                if region.is_some() && err.payload.get("captureFrameReadbackCompleted") == Some(&Value::Bool(true)) {
                    self.set_screenshot_time(now_ms(), Some(Instant::now()));
                }
                let next_action = match err.payload.get("degradedReason").and_then(Value::as_str) {
                    Some("capture_region_out_of_bounds") =>
                        "Use a region entirely inside captureFrameDimensions; offsets start at the frame's top-left.",
                    Some("capture_region_no_frame") =>
                        "Retry when the window is visible, not minimized, and has nonempty bounds.",
                    _ => "Verify the target window handle with window.list and retry.",
                };
                self.windows_provider_failure(tool, started_at, &err, next_action)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_bounds_runtime_validates_before_provider_and_retains_dispatch_evidence() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("window.setBounds").unwrap();
        let valid = json!({"windowHandleHash":" fixture ","left":-100,"top":40,"width":800,"height":600});
        for (field, value) in [("width", json!(0)), ("left", json!(i32::MAX)),
            ("height", json!(1.5)), ("top", json!("40")), ("windowHandleHash", json!(" "))] {
            let mut args = valid.clone();
            args[field] = value;
            let result = runtime.window_set_bounds_with_provider(&tool, now_ms(), args.as_object().unwrap(),
                |_,_,_,_,_| panic!("invalid geometry reached provider"));
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["dispatched"], false);
            assert_eq!(result["evidence"]["boundsSetAcknowledged"], false);
            assert_eq!(result["evidence"]["boundsVerified"], false);
        }
        for dispatched in [json!(true), Value::Null] {
            let payload = json!({"dispatched":dispatched,"boundsSetAcknowledged":false,
                "boundsMatched":true,"boundsVerified":false,"dpiContextRestored":true});
            let result = runtime.window_set_bounds_with_provider(&tool, now_ms(), valid.as_object().unwrap(),
                |hash,left,top,width,height| {
                    assert_eq!((hash,left,top,width,height), ("fixture",-100,40,800,600));
                    Err(ProviderError::new("provider_unavailable", "controlled setter failure", payload.as_object().unwrap().clone()))
                });
            assert_eq!(result["error"]["recoverable"], false);
            assert_eq!(result["evidence"]["dispatched"], dispatched);
            assert_eq!(result["evidence"]["boundsMatched"], true);
            assert_eq!(result["evidence"]["boundsVerified"], false);
        }
        let result = runtime.window_set_bounds_with_provider(&tool, now_ms(), valid.as_object().unwrap(),
            |_,_,_,_,_| Ok(json!({"dispatched":false,"boundsAlreadyMatched":true,
                "boundsMatched":true,"boundsVerified":false,"verified":false}).as_object().unwrap().clone()));
        assert_eq!(result["ok"], true);
        assert_eq!(result["data"]["boundsAlreadyMatched"], true);
        assert_eq!(result["evidence"]["boundsAlreadyMatched"], true);
        assert_eq!(result["evidence"]["verified"], false);
    }

    fn window_list_payload(truncated: bool) -> JsonObject {
        json!({
            "windows": [{"windowHandleHash": "controlled-window"}],
            "count": 1, "route": "win32-window-list",
            "truncated": truncated, "observationCompleted": !truncated,
            "enumerationScope": "visible_titled_top_level",
        }).as_object().unwrap().clone()
    }

    #[test]
    fn window_list_summary_identifies_only_a_complete_single_filtered_match() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("window.list").unwrap();
        let row = json!({
            "windowHandleHash": "controlled-window", "title": "Private sample title",
            "processId": 42, "processName": "sample-app", "titleReadComplete": true, "className": "Editor",
        });
        let other = json!({ "windowHandleHash": "another-window", "title": "Another sample", "processId": 42 });
        let filtered = json!({ "titleContains": "sample" });
        let by_pid = json!({ "processId": 42 });
        for (args, matches, truncated, filter_complete, expected) in [
            (filtered.clone(), vec![&row], false, true, true),
            (json!({"titleExact":"Private sample title"}), vec![&row], false, true, true),
            (json!({"titleExact":"Private sample title"}), vec![&row], false, false, false),
            (json!({"windowHandleHash":"controlled-window"}), vec![&row], false, true, true),
            (json!({"windowHandleHash":"controlled-window"}), vec![], false, true, false),
            (json!({"windowHandleHash":"controlled-window"}), vec![], false, false, false),
            (json!({"windowHandleHash":"controlled-window","processId":7}), vec![], false, true, false),
            (filtered.clone(), vec![], false, true, false),
            (filtered.clone(), vec![&row, &other], false, true, false),
            (json!({ "titleContains": "sample", "limit": 1 }), vec![&row], true, true, false),
            (json!({"titleContains":"sample", "offset":0.0}), vec![&row], false, true, true),
            (json!({"titleContains":"sample", "offset":1}), vec![&row], false, true, false),
            (filtered, vec![&row], false, false, false),
            (by_pid.clone(), vec![&row], false, true, true),
            (by_pid.clone(), vec![&row, &other], false, true, false),
            (json!({ "processId": 42, "limit": 1 }), vec![&row], true, true, false),
            (by_pid, vec![&row], false, false, false),
            (json!({ "processId": 42, "titleContains": "sample" }), vec![&row], false, true, true),
            (json!({"className":"Editor"}), vec![&row], false, true, true),
            (json!({"className":"Editor"}), vec![&row], false, false, false),
            (json!({"className":"Editor", "limit":1}), vec![&row], true, true, false),
            (json!({"processName":"SAMPLE-APP"}), vec![&row], false, true, true),
            (json!({"processName":"sample-app"}), vec![&row], false, false, false),
            (json!({"processName":"sample-app", "limit":1}), vec![&row], true, true, false),
            (json!({}), vec![&row], false, true, false),
        ] {
            let mut native = window_list_payload(truncated);
            if let Some(hash) = args.get("windowHandleHash") {
                // The provider echoes the request even when the window is no longer present.
                native.insert("windowHandleHash".into(), hash.clone());
            }
            native.insert("count".into(), json!(matches.len()));
            native.insert("windows".into(), json!(matches));
            if let Some(pid) = args.get("processId") {
                native.insert("requestedProcessId".into(), pid.clone());
                native.insert("processIdFilterComplete".into(), json!(filter_complete));
                native.insert("titleFilterComplete".into(), json!(true));
            } else if args.get("className").is_some() {
                native.insert("classNameFilterComplete".into(), json!(filter_complete));
                native.insert("titleFilterComplete".into(), json!(true));
            } else if args.get("processName").is_some() {
                native.insert("processNameFilterComplete".into(), json!(filter_complete));
                native.insert("titleFilterComplete".into(), json!(true));
            } else {
                native.insert("titleFilterComplete".into(), json!(filter_complete));
            }
            native.insert("observationCompleted".into(), json!(!truncated && filter_complete));
            let result = runtime.window_list_with_provider(
                &tool, now_ms(), args.as_object().unwrap(), |_, _, _, _| Ok(native),
            );
            let summary = crate::result::apply_evidence_level(result, None, None);
            assert_eq!(
                summary["summary"].get("windowHandleHash"),
                expected.then_some(&row["windowHandleHash"]),
                "{args}, truncated={truncated}, filter_complete={filter_complete}",
            );
            assert_eq!(summary["summary"]["windowsCount"], matches.len());
            assert!(!summary.contains_key("data"));
            assert!(!summary["summary"].to_string().contains("sample"));
        }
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
                &tool, now_ms(), args.as_object().unwrap(), |limit, offset, include_untitled, filters| {
                    assert_eq!(offset, 0);
                    assert_eq!(filters, window::WindowFilters::default());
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
    fn window_list_paginates_confirmed_matches_without_claiming_uniqueness() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("window.list").unwrap();
        for (offset, truncated, incomplete, next) in [
            (0, true, None, Some(1)), (3, true, None, Some(4)), (4, false, None, None),
            (u32::MAX, true, None, None),
            (1, true, Some("titleFilterComplete"), None), (1, true, Some("classNameFilterComplete"), None),
            (1, true, Some("processNameFilterComplete"), None), (1, true, Some("processIdFilterComplete"), None),
        ] {
            let args = json!({"offset":offset as f64, "limit":1, "processId":42, "className":"Editor",
                "titleContains":"sample", "processName":"app"});
            let result = runtime.window_list_with_provider(
                &tool, now_ms(), args.as_object().unwrap(), |limit, skip, _, filters| {
                    assert_eq!((limit, skip, filters.process_id), (1, offset as usize, Some(42)));
                    let mut native = window_list_payload(truncated);
                    if let Some(key) = incomplete {
                        native.insert(key.into(), json!(false));
                    }
                    Ok(native)
                },
            );
            assert_eq!(result["data"]["count"], 1);
            let summary = crate::result::apply_evidence_level(result, None, None);
            let page = &summary["summary"];
            assert_eq!(page["offset"], offset);
            assert_eq!(page.get("nextOffset").cloned(), next.map(Value::from));
            assert!(page.get("windowHandleHash").is_none());
        }
    }

    #[test]
    fn window_list_rejects_invalid_offsets_before_enumeration() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("window.list").unwrap();
        for offset in [Value::Null, json!(true), json!("1"), json!(1.5), json!(-1), json!(4294967296u64)] {
            let result = runtime.window_list_with_provider(
                &tool, now_ms(), json!({"offset":offset}).as_object().unwrap(),
                |_, _, _, _| panic!("unexpected enumeration"),
            );
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["inputPath"], "$.offset");
            assert_eq!(result["evidence"]["windowEnumerationAttempted"], false);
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
                &tool, now_ms(), args.as_object().unwrap(), |_, _, _, _| {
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
    fn window_list_rejects_invalid_text_filters_without_enumerating() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("window.list").unwrap();
        let conflict = json!({"titleContains":"Save", "titleExact":"Save"});
        let result = runtime.window_list_with_provider(
            &tool, now_ms(), conflict.as_object().unwrap(), |_, _, _, _| panic!("unexpected enumeration"),
        );
        assert_eq!(result["error"]["code"], "validation_failed");
        assert_eq!(result["evidence"]["inputPath"], "$.titleExact");
        assert_eq!(result["evidence"]["windowEnumerationAttempted"], false);
        for value in [Value::Null, json!(false), json!(1), json!(""), json!(" \t ")] {
            for field in ["titleContains", "titleExact", "className", "processName", "windowHandleHash"] {
                let args = json!({(field): value});
                let result = runtime.window_list_with_provider(
                    &tool, now_ms(), args.as_object().unwrap(), |_, _, _, _| panic!("unexpected enumeration"),
                );
                assert_eq!(result["error"]["code"], "validation_failed");
                assert_eq!(result["evidence"]["inputPath"], format!("$.{field}"));
                assert_eq!(result["evidence"]["windowEnumerationAttempted"], false);
            }
        }
    }

    #[test]
    fn window_list_rejects_invalid_process_ids_before_enumeration() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for value in [
            Value::Null, json!(true), json!("42"), json!(1.5), json!(0), json!(-1), json!(4294967296_u64),
        ] {
            let result = runtime.run_tool("window.list", &json!({"processId": value}));
            assert_eq!(result["error"]["code"], "validation_failed", "{value}");
            assert_eq!(result["evidence"]["inputPath"], "$.processId");
            assert_eq!(result["evidence"]["windowEnumerationAttempted"], false);
        }
    }

    #[test]
    fn window_list_forwards_all_filters_and_reports_unreadable_owners_in_summary() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("window.list").unwrap();
        let args = json!({"limit": 1, "processId": 42.0, "titleContains": "Report", "className": " Editor ", "processName": " MyApp ", "windowHandleHash":" ABC "});
        let result = runtime.window_list_with_provider(
            &tool, now_ms(), args.as_object().unwrap(), |limit, _, untitled, filters| {
                assert_eq!((limit, untitled), (1, false));
                assert_eq!(filters, window::WindowFilters {
                    title: Some(window::TitleFilter::Contains("report".into())), process_id: Some(42),
                    class_name: Some(" Editor "), process_name: Some(" MyApp "), handle_hash: Some("ABC"),
                });
                Ok(json!({
                    "windows": [], "count": 0, "requestedProcessId": 42,
                    "processIdFilterComplete": false, "titleFilterComplete": true, "classNameFilterComplete": true,
                    "processNameFilterComplete": false,
                    "observationCompleted": false, "truncated": false,
                }).as_object().unwrap().clone())
            },
        );
        assert_eq!(result["data"]["processIdFilterComplete"], false);
        assert_eq!(result["data"]["processNameFilterComplete"], false);
        let summary = crate::result::apply_evidence_level(result, Some("summary"), None);
        assert_eq!(summary["evidence"]["requestedProcessId"], 42);
        assert_eq!(summary["evidence"]["processIdFilterComplete"], false);
        assert_eq!(summary["evidence"]["classNameFilterComplete"], true);
        assert_eq!(summary["evidence"]["processNameFilterComplete"], false);
        assert!(!summary["evidence"].to_string().contains("MyApp"));
        assert!(!summary["evidence"].to_string().contains(" Editor "));
        assert_eq!(summary["evidence"]["titleFilterComplete"], true);
        assert_eq!(summary["evidence"]["observationCompleted"], false);
        assert_eq!(summary["evidence"]["truncated"], false);
    }

    #[test]
    fn window_list_reports_incomplete_title_filter_separately_from_truncation() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("window.list").unwrap();
        let mut native = window_list_payload(false);
        native.insert("titleFilterComplete".into(), json!(false));
        native.insert("observationCompleted".into(), json!(false));
        native.insert("enumerationScope".into(), json!("visible_title_matches"));
        let args = json!({"titleContains": " Key ", "includeUntitled": true, "limit": 1});
        let result = runtime.window_list_with_provider(
            &tool, now_ms(), args.as_object().unwrap(), |limit, _, include_untitled, filters| {
                assert_eq!(limit, 1);
                assert!(include_untitled);
                assert_eq!(filters, window::WindowFilters {
                    title: Some(window::TitleFilter::Contains(" key ".into())),
                    ..Default::default()
                });
                Ok(native)
            },
        );
        for key in ["titleFilterComplete", "truncated", "observationCompleted"] {
            assert_eq!(result["data"][key], false);
            assert_eq!(result["evidence"][key], false);
        }
        let summary = crate::result::apply_evidence_level(result, Some("summary"), None);
        assert_eq!(summary["evidence"]["titleFilterComplete"], false);
        assert_eq!(summary["evidence"]["enumerationScope"], "visible_title_matches");
        assert!(!summary["evidence"].to_string().contains(" Key "));
    }

    #[test]
    fn window_list_retains_native_bounded_enumeration_evidence() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("window.list").unwrap();
        for truncated in [false, true] {
            let native = window_list_payload(truncated);
            let result = runtime.window_list_with_provider(
                &tool, now_ms(), json!({"limit": 1}).as_object().unwrap(), |_, _, _, _| Ok(native.clone()),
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
            "dispatched": false, "verified": false, "visualChangeObserved": null,
            "captureCursorRequested": true, "wgcCursorSettingAcknowledged": false,
            "wgcCursorSettingError": "controlled setter failure",
            "wgcFrameTiming": {"withinCaptureInterval":null, "reason":"frame_timestamp_unavailable"},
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
            "windowState": "visible",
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
    fn screenshot_memory_pixels_validates_budget_and_digest_without_file_readback() {
        let png = b"provider-validated-png";
        let fixture = || {
            let mut payload = captured_png_payload("dom");
            payload.remove("path");
            payload.insert("bytes".into(), json!(png.len()));
            payload.insert("pngSha256".into(), json!(format!("{:x}", Sha256::digest(png))));
            payload
        };
        let before = window::SessionSnapshot { foreground: Some(11), cursor: Some((3, 5)) };
        let payload = observe_screenshot_output(
            prepare_memory_screenshot_pixels(fixture(), png.to_vec(), png.len()), Some(before),
            || window::SessionSnapshot { cursor: Some((4, 5)), ..before },
        ).unwrap();
        for field in ["saveFileRequested", "fileSaved", "pngReadAttempted", "pngReadCompleted"] {
            assert_eq!(payload[field], false, "{field}");
        }
        assert_eq!(payload["pngSource"], "memory");
        assert_eq!(payload["pngBytesRead"], 0);
        assert_eq!(payload["pngInlinePrepared"], true);
        assert_eq!(payload["cursorPreserved"], false);
        assert!(!payload.contains_key("path"));
        assert!(!payload.contains_key("pngSha256"));
        assert_eq!(BASE64_STANDARD.decode(payload["pngBase64"].as_str().unwrap()).unwrap(), png);
        let tool = crate::catalog::tool_by_name("screenshot.capture").unwrap();
        let result = success(&tool, now_ms(), payload.clone(), window_capture_evidence(&payload));
        let summary = crate::result::apply_evidence_level(result, Some("summary"), None);
        assert_eq!(summary["summary"]["fileSaved"], false);
        assert_eq!(summary["summary"]["pngSource"], "memory");
        assert!(!serde_json::to_string(&summary).unwrap().contains(payload["pngBase64"].as_str().unwrap()));
        for (bytes, budget, reason) in [
            (png.to_vec(), png.len() - 1, "inline_png_budget_exceeded"),
            (vec![], png.len(), "inline_png_size_mismatch"),
            (vec![1; png.len()], png.len(), "inline_png_content_mismatch"),
        ] {
            let error = prepare_memory_screenshot_pixels(fixture(), bytes, budget).unwrap_err();
            assert_eq!(error.payload["pngReadFailureReason"], reason);
            assert_eq!(error.payload["fileSaved"], false);
            assert_eq!(error.payload["pngReadAttempted"], false);
            assert_eq!(error.payload["pngInlinePrepared"], false);
            assert!(!error.payload.contains_key("pngBase64"));
            assert!(!error.payload.contains_key("path"));
        }
    }

    #[test]
    fn screenshot_inline_pixels_preserves_placeholder_status_in_summary() {
        let mut payload = json!({
            "route":"none", "captureProduced":false, "captureReliable":false,
            "width":640, "height":480, "degradedReason":"minimized_no_frame",
            "windowState":"minimized",
            "pngPlaceholder":true, "pngDimensions":{"width":1,"height":1}, "allBlackFrame":null,
        }).as_object().unwrap().clone();
        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, 1, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[0; 4]).unwrap();
            writer.finish().unwrap();
        }
        payload.insert("bytes".into(), json!(png.len()));
        payload.insert("pngSha256".into(), json!(format!("{:x}", Sha256::digest(&png))));
        let payload = prepare_screenshot_pixels(payload, true, png.len(), || Ok(png.as_slice())).unwrap();
        let evidence = window_capture_evidence(&payload);
        assert_eq!(evidence["windowState"], json!("minimized"));
        assert_eq!(evidence["pngPlaceholder"], json!(true));
        assert_eq!(evidence.get("allBlackFrame"), Some(&Value::Null));
        assert_eq!(evidence["pngDimensions"], json!({"width":1,"height":1}));
        assert_eq!(evidence["pngInlinePrepared"], json!(true));
        assert_eq!(evidence["captureProduced"], json!(false));
        assert_eq!(evidence["captureReliable"], json!(false));
        assert!(!evidence.contains_key("pngBase64"));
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
        let mut captured = captured_png_payload("print-window");
        captured.insert("bytes".into(), json!(png_bytes.len()));
        captured.insert("pngSha256".into(), json!(format!("{:x}", Sha256::digest(&png_bytes))));
        let result = prepare_screenshot_pixels(captured, true, png_bytes.len(), || File::open(&path));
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
        assert!(!payload.contains_key("pngSha256"));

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
        let mut captured = captured_png_payload("dom");
        captured.insert("pngSha256".into(), json!("internal"));
        let payload = prepare_screenshot_pixels(
            captured, false, 4, || {
                opened.set(true);
                File::open(&missing)
            },
        ).unwrap();
        assert!(!opened.get());
        assert!(!payload.contains_key("pngSha256"));
        assert_eq!(payload["captureOutputCompleted"], json!(true));
        assert_eq!(payload["pngReadAttempted"], json!(false));
        assert_eq!(payload["pngReadCompleted"], json!(false));
        assert_eq!(payload["pngBytesRead"], json!(0));
        assert_eq!(payload["pngInlinePrepared"], json!(false));
        assert_eq!(payload["pngReadError"], Value::Null);
        assert!(!payload.contains_key("pngBase64"));
    }

    #[test]
    fn screenshot_inline_pixels_rejects_same_size_replacement_or_missing_digest() {
        for route in ["wgc-d3d11", "print-window", "dom"] {
            for digest in [None, Some(Value::Null), Some(json!(format!("{:x}", Sha256::digest(b"abcd"))))] {
                let mut captured = captured_png_payload(route);
                captured.insert("bytes".into(), json!(4));
                if let Some(digest) = digest {
                    captured.insert("pngSha256".into(), digest);
                }
                let error = prepare_screenshot_pixels(captured, true, 4, || Ok(&b"abce"[..])).unwrap_err();
                assert_eq!(error.code, "provider_unavailable");
                assert_eq!(error.payload["ok"], false);
                assert_eq!(error.payload["pngReadFailureReason"], "inline_png_content_mismatch");
                assert_eq!(error.payload["pngBytesRead"], error.payload["bytes"]);
                assert_eq!(error.payload["captureOutputCompleted"], true);
                assert_eq!(error.payload["captureOutputDelivered"], false);
                assert_eq!(error.payload["pngInlinePrepared"], false);
                assert!(!error.payload.contains_key("pngBase64"));
                assert!(!error.payload.contains_key("pngSha256"));
            }
        }
    }

    #[test]
    fn screenshot_inline_pixels_rejects_empty_truncated_or_extended_output() {
        for route in ["wgc-d3d11", "print-window", "dom"] {
            for (expected, actual) in [(Some(0), 0), (Some(4), 0), (Some(4), 3), (Some(4), 5), (None, 4)] {
                let mut captured = captured_png_payload(route);
                captured.insert("ok".into(), json!(true));
                captured.insert("bytes".into(), json!(expected));
                captured.insert("captureOutputDelivered".into(), json!(true));
                let bytes = [1; 5];
                let error = prepare_screenshot_pixels(captured, true, 5, || Ok(&bytes[..actual])).unwrap_err();
                assert_eq!(error.code, "provider_unavailable");
                let evidence = error.payload;
                assert_eq!(evidence["pngReadFailureReason"], "inline_png_size_mismatch");
                assert_eq!(evidence["bytes"], json!(expected));
                assert_eq!(evidence["pngBytesRead"], actual);
                assert_eq!(evidence["route"], route);
                assert_eq!(evidence["captureOutputCompleted"], true);
                assert_eq!(evidence["minimizedWakeApplied"], true);
                for key in ["ok", "captureOutputDelivered", "pngReadCompleted", "pngInlinePrepared"] {
                    assert_eq!(evidence[key], false, "{key}");
                }
                assert!(!evidence.contains_key("pngBase64"));
            }
        }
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
            if route == "dom" {
                original.insert("provider".into(), json!("dom"));
            }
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
            assert_eq!(result["evidence"]["provider"], if route == "dom" { "dom" } else { "windows-rust" });
            assert_eq!(result["evidence"]["captureOutputCompleted"], json!(true));
            assert_eq!(result["evidence"]["captureOutputDelivered"], false);
            assert_eq!(result["evidence"]["ok"], false);
            assert_eq!(result["evidence"]["windowState"], json!("visible"));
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

    #[test]
    fn screenshot_inline_session_records_late_changes_without_losing_read_failures() {
        let before = window::SessionSnapshot { foreground: Some(11), cursor: Some((3, 5)) };
        let mut captured = captured_png_payload("print-window");
        captured.remove("sessionObservationReason");
        before.observation_since(before).attach(&mut captured, true);
        let error = prepare_screenshot_output(
            captured, Some(before), || Ok(LateReadFailure(std::io::Cursor::new(vec![1, 2, 3]))),
            || window::SessionSnapshot { cursor: Some((4, 5)), ..before },
        ).unwrap_err();
        let payload = error.payload;
        assert_eq!(payload["pngBytesRead"], 3);
        assert_eq!(payload["pngReadFailureReason"], "inline_png_read_failed");
        assert_eq!(payload["captureOutputCompleted"], true);
        assert_eq!(payload["captureOutputDelivered"], false);
        assert!(!payload.contains_key("pngBase64"));
        assert_eq!(payload["foregroundPreserved"], true);
        assert_eq!(payload["cursorPreserved"], false);
        assert_eq!(payload["backgroundSafe"], false);
        assert_eq!(payload["providerObservation"]["cursorPreserved"], true);
        assert_eq!(payload["sessionObservationReason"], "user_session_changed_during_operation");
        assert_eq!(payload["degradedReason"], "wgc_unavailable_print_window_fallback");
    }

    #[test]
    fn screenshot_inline_session_preserves_provider_and_outer_intervals() {
        let before = window::SessionSnapshot { foreground: Some(11), cursor: Some((3, 5)) };
        let changed = window::SessionSnapshot { foreground: Some(12), ..before };
        let missing = window::SessionSnapshot { cursor: None, ..before };
        for (inner, outer, route_safe) in [
            (before, changed, true), (changed, before, true),
            (before, missing, true), (missing, before, true),
            (before, before, false), (before, before, true),
        ] {
            let png = b"abcd";
            let mut captured = json!({
                "route":"windows-graphics-capture", "bytes":png.len(),
                "pngSha256":format!("{:x}", Sha256::digest(png)),
                "windowMinimizedBefore":true, "windowMinimizedAfter":false,
                "minimizedWakeApplied":true, "windowStateChanged":true,
                "dispatched":false, "verified":false, "visualChangeObserved":null,
            }).as_object().unwrap().clone();
            let provider = inner.observation_since(before);
            provider.attach(&mut captured, route_safe);
            let payload = prepare_screenshot_output(
                captured, Some(before), || Ok(png.as_slice()), || outer,
            ).unwrap();
            let evidence = window_capture_evidence(&payload);
            assert!(payload["pngBase64"].is_string());
            assert!(!evidence.contains_key("pngBase64"));
            for data in [&payload, &evidence] {
                assert_eq!(data["foregroundPreserved"], json!(outer.observation_since(before).foreground_preserved));
                assert_eq!(data["cursorPreserved"], json!(outer.observation_since(before).cursor_preserved));
                assert_eq!(data["backgroundSafe"], route_safe && inner == before && outer == before);
                assert_eq!(data["windowStateChanged"], true);
                assert_eq!(data["minimizedWakeApplied"], true);
                assert_eq!(data["dispatched"], false);
                assert_eq!(data["verified"], false);
                assert_eq!(data["visualChangeObserved"], Value::Null);
                assert_eq!(data.contains_key("sessionObservationReason"), outer != before);
                assert_eq!(data.contains_key("providerObservation"), inner != outer);
                if inner != outer {
                    let prior = &data["providerObservation"];
                    assert_eq!(prior["cursorPreserved"], json!(provider.cursor_preserved));
                    assert_eq!(prior["foregroundPreserved"], json!(provider.foreground_preserved));
                    assert_eq!(prior.get("sessionObservationReason").is_some(), inner != before);
                }
            }
        }
    }

    #[test]
    fn screenshot_inline_session_skips_metadata_only_output() {
        let original = captured_png_payload("dom");
        let data = prepare_screenshot_output::<&[u8]>(
            original.clone(), None, || panic!("unexpected read"), || panic!("unexpected sample"),
        ).unwrap();
        for (key, value) in original {
            assert_eq!(data[&key], value);
        }
        assert_eq!(data["pngReadAttempted"], false);
        assert!(!data.contains_key("providerObservation"));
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
            "windowState":"hidden",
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
            "windowState":"hidden",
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

    #[test]
    fn screenshot_reservation_blocks_both_routes_until_capture_finishes() {
        use std::time::Duration;

        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("screenshot.capture").unwrap();
        let reserve = |now| runtime.reserve_screenshot(&tool, now_ms(), now);
        runtime.set_target(
            "dom-node",
            JsonObject::from_iter([("route".into(), json!("dom"))]),
        );
        let start = Instant::now();
        let held = reserve(start).unwrap().unwrap();
        assert!(runtime.state.try_read().is_ok());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for args in [
                    json!({"windowHandleHash":"fixture"}),
                    json!({"targetId":"dom-node"}),
                ] {
                    let res = runtime.run_tool("screenshot.capture", &args);
                    assert_eq!(res["error"]["code"], "budget_exceeded");
                    let ev = &res["evidence"];
                    assert_eq!(ev["degradedReason"], "screenshot_in_progress");
                    assert!(ev.get("retryAfterMs").is_none());
                    assert_eq!(ev["minIntervalMs"], 1_000);
                    for key in ["captureAttempted", "minimizedWakeAttempted", "dispatched"] {
                        assert_eq!(ev[key], false, "{args}/{key}");
                    }
                }
            });
        });
        drop(held);
        assert_eq!(runtime.last_screenshot_timestamp(), 0);

        // A failed capture can retry immediately. Only completion starts the cooldown.
        let retry = reserve(start).unwrap().unwrap();
        let completed = start + Duration::from_secs(9);
        runtime.set_screenshot_time(10_000, Some(completed));
        assert!(reserve(completed).err().unwrap()["evidence"].get("retryAfterMs").is_none());
        drop(retry);
        for (elapsed_us, wait_ms) in [(0, 1000), (1, 1000), (435_678, 565), (999_000, 1), (999_999, 1)] {
            let cooldown = reserve(completed + Duration::from_micros(elapsed_us)).err().unwrap();
            assert_eq!(cooldown["error"]["code"], "budget_exceeded");
            assert_eq!(cooldown["evidence"]["retryAfterMs"], wait_ms);
            assert_eq!(cooldown["evidence"]["captureAttempted"], false);
        }
        assert!(reserve(completed + Duration::from_millis(1_000)).unwrap().is_some());
    }

    #[test]
    fn screenshot_cooldown_is_independent_of_wall_clock_changes() {
        use std::time::Duration;

        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("screenshot.capture").unwrap();
        let reserve = |now| runtime.reserve_screenshot(&tool, now_ms(), now);
        runtime.set_last_screenshot_timestamp(i64::MAX);
        let completed = runtime.state.read().unwrap().last_screenshot_completed.unwrap();
        assert_eq!(runtime.last_screenshot_timestamp(), i64::MAX);
        assert_eq!(reserve(completed).err().unwrap()["evidence"]["retryAfterMs"], 1_000);
        assert!(reserve(completed + Duration::from_secs(1)).unwrap().is_some());

        // A large forward wall jump must not allow an early capture either.
        runtime.set_screenshot_time(1, Some(completed));
        assert_eq!(reserve(completed + Duration::from_millis(750)).err().unwrap()["evidence"]["retryAfterMs"], 250);
        runtime.set_last_screenshot_timestamp(0);
        assert!(reserve(completed).unwrap().is_some());
        runtime.set_last_screenshot_timestamp(1);
        assert!(reserve(Instant::now()).unwrap().is_some());
    }

    #[test]
    fn screenshot_reservation_releases_on_unwind_and_rejects_unavailable_state() {
        use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("screenshot.capture").unwrap();
        let reserve = || runtime.reserve_screenshot(&tool, now_ms(), Instant::now());
        let held = reserve().unwrap().unwrap();
        let _ = catch_unwind(AssertUnwindSafe(move || {
            let _held = held;
            resume_unwind(Box::new("controlled capture failure"));
        }));
        assert!(reserve().unwrap().is_some());

        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _state = runtime.state.write().unwrap();
            resume_unwind(Box::new("controlled state failure"));
        }));
        let res = reserve().err().unwrap();
        assert_eq!(res["error"]["code"], "internal_error");
        assert_eq!(res["evidence"]["captureAttempted"], false);
        assert_eq!(
            res["evidence"]["degradedReason"],
            "screenshot_state_unavailable"
        );
    }

    #[test]
    fn screenshot_throttle_override_skips_cooldown_and_reservation() {
        let mut env = crate::types::RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_DISABLE_SCREENSHOT_THROTTLE".into(),
            "1".into(),
        );
        let runtime = Runtime::new(env);
        let tool = crate::catalog::tool_by_name("screenshot.capture").unwrap();
        let completed = Instant::now();
        runtime.set_screenshot_time(1_000, Some(completed));
        let result = runtime.reserve_screenshot(&tool, now_ms(), completed);
        assert!(result.unwrap().is_none());
        assert!(!runtime.state.read().unwrap().screenshot_in_flight);
    }

    #[test]
    fn screenshot_capture_validates_inputs_before_throttle_and_preserves_non_capture_evidence() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        // Keep the throttle active even if the test process is suspended before dispatch.
        let initial_ts = i64::MAX;
        runtime.set_screenshot_time(initial_ts, Some(Instant::now() + std::time::Duration::from_secs(3600)));

        for (args, expected_path, expected_reason) in [
            (
                json!({ "windowHandleHash": "fixture", "minimizedStrategy": "restore" }),
                "$.minimizedStrategy",
                Some("minimized_strategy_invalid"),
            ),
            (
                json!({ "windowHandleHash": "fixture", "minimizedStrategy": true }),
                "$.minimizedStrategy",
                Some("minimized_strategy_invalid"),
            ),
            (
                json!({ "windowHandleHash": "fixture", "includePixels": "true" }),
                "$.includePixels",
                None,
            ),
            (
                json!({ "windowHandleHash": "fixture", "captureCursor": 1 }),
                "$.captureCursor",
                None,
            ),
            (
                json!({ "windowHandleHash": "fixture", "reason": 42 }),
                "$.reason",
                None,
            ),
            (json!({ "windowHandleHash": 123 }), "$.windowHandleHash", None),
            (json!({ "windowHandleHash": "   " }), "$.windowHandleHash", None),
            (
                json!({ "windowHandleHash": "   ", "targetId": "missing-target" }),
                "$.windowHandleHash",
                None,
            ),
            (json!({ "targetId": 123 }), "$.targetId", None),
            (json!({ "targetId": "   " }), "$.targetId", None),
            (json!({ "targetId": "missing", "region": null }), "$.region", None),
            (json!({ "windowHandleHash": "hash-a", "region": {
                "left": 1, "top": 0, "width": 0, "height": 5,
            }}), "$.region.width", None),
            (json!({}), "$.windowHandleHash", None),
        ] {
            let res = runtime.run_tool("screenshot.capture", &args);
            assert_eq!(res["ok"], json!(false), "{args}");
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{args}");
            assert_eq!(runtime.last_screenshot_timestamp(), initial_ts, "{args}");
            let ev = &res["evidence"];
            assert_eq!(ev["inputPath"], json!(expected_path), "{args}");
            assert_eq!(ev["route"], json!("none"));
            assert_eq!(ev["captureRoute"], json!("none"));
            for key in [
                "captureAttempted",
                "captureProduced",
                "captureFrameReadbackCompleted",
                "captureOutputDelivered",
                "printWindowFallbackAttempted",
                "captureReliable",
                "minimizedWakeAttempted",
                "minimizedWakeApplied",
                "dispatched",
                "observationCompleted",
                "intrusiveFallbackRequired",
                "verified",
            ] {
                assert_eq!(ev[key], json!(false), "{args}/{key}");
            }
            assert_eq!(ev["visualChangeObserved"], Value::Null);
            if let Some(reason) = expected_reason {
                assert_eq!(ev["degradedReason"], json!(reason), "{args}");
            }
        }

        let missing = runtime.run_tool("screenshot.capture", &json!({ "targetId": "missing-target" }));
        assert_eq!(missing["error"]["code"], json!("target_not_found"));
        assert_eq!(missing["evidence"]["captureAttempted"], json!(false));
        assert_eq!(missing["evidence"]["captureRoute"], json!("none"));
        assert_eq!(missing["evidence"]["minimizedWakeAttempted"], json!(false));
        assert_eq!(missing["evidence"]["verified"], json!(false));
        let missing_dual = runtime.run_tool(
            "screenshot.capture",
            &json!({ "windowHandleHash": "hash-a", "targetId": "missing-target" }),
        );
        assert_eq!(missing_dual["error"]["code"], json!("target_not_found"));
        assert_eq!(missing_dual["evidence"]["captureAttempted"], json!(false));
        assert_eq!(runtime.last_screenshot_timestamp(), initial_ts);

        runtime.set_target(
            "uia-hash-a",
            json!({ "route": "uia", "windowHandleHash": "hash-a" })
                .as_object()
                .cloned()
                .unwrap(),
        );
        runtime.set_target(
            "dom-node",
            json!({ "route": "dom", "wsUrl": "ws://127.0.0.1:1/devtools/page/1" })
                .as_object()
                .cloned()
                .unwrap(),
        );
        runtime.set_target(
            "point-no-hash",
            json!({ "route": "point" })
                .as_object()
                .cloned()
                .unwrap(),
        );
        for conflict_args in [
            json!({ "windowHandleHash": "hash-b", "targetId": "uia-hash-a" }),
            json!({ "windowHandleHash": "hash-a", "targetId": "dom-node" }),
            json!({ "windowHandleHash": "hash-a", "targetId": "point-no-hash" }),
        ] {
            let conflict = runtime.run_tool("screenshot.capture", &conflict_args);
            assert_eq!(conflict["error"]["code"], json!("validation_failed"), "{conflict_args}");
            assert_eq!(conflict["evidence"]["inputPath"], json!("$.windowHandleHash"));
            assert_eq!(
                conflict["evidence"]["degradedReason"],
                json!("screenshot_target_window_conflict")
            );
            assert_eq!(conflict["evidence"]["captureAttempted"], json!(false));
            assert_eq!(conflict["evidence"]["minimizedWakeAttempted"], json!(false));
            assert_eq!(runtime.last_screenshot_timestamp(), initial_ts);
        }

        let dom_region = runtime.run_tool("screenshot.capture", &json!({
            "targetId": "dom-node", "region": {"left":0.0, "top":0, "width":1.0, "height":2},
        }));
        assert_eq!(dom_region["error"]["code"], "validation_failed");
        assert_eq!(dom_region["evidence"]["inputPath"], "$.region");
        assert_eq!(dom_region["evidence"]["degradedReason"], "screenshot_region_unsupported");
        assert_eq!(dom_region["evidence"]["captureAttempted"], false);
        assert_eq!(runtime.last_screenshot_timestamp(), initial_ts);

        // Consistent dual selector reaches the throttle check instead of failing conflict validation.
        let consistent_throttled = runtime.run_tool(
            "screenshot.capture",
            &json!({ "windowHandleHash": " HASH-A ", "targetId": "uia-hash-a" }),
        );
        assert_eq!(consistent_throttled["error"]["code"], json!("budget_exceeded"));

        let throttled = runtime.run_tool(
            "screenshot.capture",
            &json!({ "windowHandleHash": "valid-candidate-throttled" }),
        );
        assert_eq!(throttled["error"]["code"], json!("budget_exceeded"));
        assert_eq!(throttled["evidence"]["retryAfterMs"], 1_000);
        assert_eq!(throttled["evidence"]["captureAttempted"], json!(false));
        assert_eq!(throttled["evidence"]["captureRoute"], json!("none"));
        assert_eq!(throttled["evidence"]["minimizedWakeAttempted"], json!(false));
    }

    #[test]
    fn clipboard_get_distinguishes_provider_truncation_from_summary_previews() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("clipboard.get").unwrap();
        let read = |args: Value, clipboard: Value| {
            let raw = runtime.clipboard_get_with_provider(
                &tool, now_ms(), args.as_object().unwrap(), |_, include_text| {
                    assert_eq!(include_text, clipboard.get("text").is_some());
                    Ok(json!({"clipboard": clipboard}).as_object().unwrap().clone())
                },
            );
            let standard = crate::result::apply_evidence_level(raw.clone(), Some("standard"), None);
            assert_eq!(standard["data"]["clipboard"], clipboard);
            let summary = crate::result::apply_evidence_level(raw, None, None);
            assert!(summary.get("data").is_none());
            summary["summary"]["clipboard"].clone()
        };

        // An empty Unicode string and an unavailable format have the same length.
        for available in [true, false] {
            for sequence in [json!(u32::MAX), Value::Null] {
                let metadata = json!({"type":"text", "length":0, "textAvailable":available, "sequenceNumber":sequence});
                assert_eq!(read(json!({}), metadata.clone()), metadata);
            }
        }
        let prefix = json!({
            "type":"text", "length":3, "textAvailable":true,
            "text":"😀", "returnedLength":2, "truncated":true
        });
        assert_eq!(read(json!({"includeText":true, "maxChars":2}), prefix.clone()), prefix);

        let text = "a".repeat(161);
        let brief = read(json!({"includeText":true}), json!({
            "type":"text", "length":161, "textAvailable":true,
            "text":text, "returnedLength":161, "truncated":false
        }));
        assert_eq!(brief["textPreview"], &text[..160]);
        assert!(brief.get("text").is_none());
        assert_eq!(brief["textAvailable"], true);
        assert_eq!(brief["returnedLength"], 161);
        assert_eq!(brief["truncated"], false);
    }

    #[test]
    fn clipboard_get_and_pointer_tools_preserve_integral_floats_and_reject_invalid_bounds_before_preflight() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let clip_tool = crate::catalog::tool_by_name("clipboard.get").unwrap();
        for (args, expected_max, expected_text) in [
            (json!({}), 200_000, false),
            (json!({ "maxChars": 0, "includeText": true }), 0, true),
            (json!({ "maxChars": 128.0, "includeText": false }), 128, false),
            (json!({ "maxChars": 200_000.0 }), 200_000, false),
        ] {
            let res = runtime.clipboard_get_with_provider(
                &clip_tool,
                now_ms(),
                args.as_object().unwrap(),
                |max_chars, include_text| {
                    assert_eq!(max_chars, expected_max, "{args}");
                    assert_eq!(include_text, expected_text, "{args}");
                    Ok(json!({ "hasText": false }).as_object().unwrap().clone())
                },
            );
            assert_eq!(res["ok"], json!(true), "{args}");
        }
        for (args, expected_path) in [
            (json!({ "maxChars": -1 }), "$.maxChars"),
            (json!({ "maxChars": 200_001 }), "$.maxChars"),
            (json!({ "maxChars": 12.5 }), "$.maxChars"),
            (json!({ "maxChars": "100" }), "$.maxChars"),
            (json!({ "includeText": "true" }), "$.includeText"),
        ] {
            let called = std::cell::Cell::new(false);
            let res = runtime.clipboard_get_with_provider(
                &clip_tool,
                now_ms(),
                args.as_object().unwrap(),
                |_, _| {
                    called.set(true);
                    Ok(JsonObject::new())
                },
            );
            assert!(!called.get(), "{args}");
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{args}");
            assert_eq!(res["evidence"]["inputPath"], json!(expected_path), "{args}");
            assert_eq!(res["evidence"]["clipboardReadAttempted"], json!(false));
        }

        let mut env = crate::types::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_POINTER".to_string(), "1".to_string());
        let pointer_rt = Runtime::new(env);
        for tool_name in ["pointer.move", "pointer.click"] {
            for (args, expected_path) in [
                (json!({ "x": 1.5, "y": 2 }), "$.x"),
                (json!({ "x": 1, "y": 2.5 }), "$.y"),
                (json!({ "x": i64::from(i32::MAX) + 1, "y": 0 }), "$.x"),
                (json!({ "x": 0, "y": i64::from(i32::MIN) - 1 }), "$.y"),
            ] {
                let res = pointer_rt.run_tool(tool_name, &args);
                assert_eq!(res["error"]["code"], json!("validation_failed"), "{tool_name} {args}");
                assert_eq!(res["evidence"]["inputPath"], json!(expected_path), "{tool_name} {args}");
                assert_eq!(res["evidence"]["dispatched"], json!(false));
            }
            let preflight_blocked = pointer_rt.run_tool(tool_name, &json!({ "x": 10.0, "y": -20.0 }));
            assert_eq!(preflight_blocked["error"]["code"], json!("intrusive_ack_required"));
        }
    }

    #[test]
    fn clipboard_set_rejects_nul_before_writing_and_preserves_valid_text() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("clipboard.set").unwrap();
        for text in ["\0start", "左\0右", "end\0"] {
            let result = runtime.clipboard_set_with_provider(
                &tool,
                now_ms(),
                json!({"text": text}).as_object().unwrap(),
                |_, _| panic!("invalid text reached the clipboard"),
            );
            assert_eq!(result["error"]["code"], json!("validation_failed"));
            assert_eq!(result["evidence"]["inputPath"], json!("$.text"));
            assert_eq!(result["evidence"]["dispatched"], json!(false));
            assert_eq!(result["evidence"]["wroteText"], json!(false));
        }
        for text in ["", "中文😀\r\n", r"\0"] {
            let result = runtime.clipboard_set_with_provider(
                &tool,
                now_ms(),
                json!({"text": text}).as_object().unwrap(),
                |received, expected_sequence| {
                    assert_eq!(received, text);
                    assert_eq!(expected_sequence, None);
                    Ok(JsonObject::new())
                },
            );
            assert_eq!(result["ok"], json!(true));
        }
    }

    #[test]
    fn clipboard_set_validates_sequence_before_provider_and_preserves_guard_receipts() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("clipboard.set").unwrap();
        for value in [json!(0), json!(-1), json!(4294967296_u64), json!(1.5),
            json!("1"), json!(true), Value::Null] {
            let result = runtime.clipboard_set_with_provider(
                &tool, now_ms(),
                json!({"text":"fixture", "expectedSequenceNumber":value}).as_object().unwrap(),
                |_, _| panic!("invalid sequence reached the provider"),
            );
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["inputPath"], "$.expectedSequenceNumber");
            assert_eq!(result["evidence"]["wroteText"], false);
            assert_eq!(result["evidence"]["dispatched"], false);
        }
        for (value, expected) in [(json!(1), 1), (json!(123.0), 123), (json!(u32::MAX), u32::MAX)] {
            let raw = runtime.clipboard_set_with_provider(
                &tool, now_ms(),
                json!({"text":"fixture", "expectedSequenceNumber":value}).as_object().unwrap(),
                |text, sequence| {
                    assert_eq!(text, "fixture");
                    assert_eq!(sequence, Some(expected));
                    Ok(json!({"expectedSequenceNumber":expected, "observedSequenceNumber":expected,
                        "sequenceMatched":true}).as_object().unwrap().clone())
                },
            );
            for level in [None, Some("standard")] {
                let result = crate::apply_evidence_level(raw.clone(), level, None);
                assert_eq!(result["ok"], true);
                assert_eq!(result["summary"]["sequenceMatched"], true);
                assert_eq!(result["evidence"]["sequenceMatched"], true);
                assert_eq!(result["evidence"]["observedSequenceNumber"], expected);
            }
        }
        for observed in [json!(124), Value::Null] {
            let raw = runtime.clipboard_set_with_provider(
                &tool, now_ms(),
                json!({"text":"fixture", "expectedSequenceNumber":123}).as_object().unwrap(),
                |_, _| {
                    let mut error = ProviderError::unavailable("clipboard sequence mismatch");
                    error.payload.extend(json!({"expectedSequenceNumber":123, "observedSequenceNumber":observed,
                        "sequenceMatched":false, "clipboardEmptied":false}).as_object().unwrap().clone());
                    Err(error)
                },
            );
            for level in [None, Some("standard")] {
                let result = crate::apply_evidence_level(raw.clone(), level, None);
                assert_eq!(result["ok"], false);
                let evidence = &result["evidence"];
                assert_eq!(evidence["expectedSequenceNumber"], 123);
                assert_eq!(evidence["observedSequenceNumber"], observed);
                for key in ["sequenceMatched", "clipboardEmptied", "wroteText", "dispatched", "verified"] {
                    assert_eq!(evidence[key], false, "{key}: {result:?}");
                }
                let next = result["error"]["nextAction"].as_str().unwrap();
                assert!(next.contains("Do not automatically retry"));
                assert!(next.contains("clipboard.get"));
            }
        }
    }

    #[test]
    fn clipboard_write_receipts_distinguish_unmodified_and_emptied_on_failure() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("clipboard.set").unwrap();
        for emptied in [true, false] {
            let mut error = ProviderError::unavailable("controlled clipboard failure");
            if emptied {
                error.payload.insert("clipboardEmptied".into(), json!(true));
            }
            let raw = runtime.clipboard_set_with_provider(
                &tool,
                now_ms(),
                json!({"text": "fixture"}).as_object().unwrap(),
                |_, _| Err(error),
            );
            let result = crate::apply_evidence_level(raw, None, None);

            assert_eq!(result["ok"], json!(false));
            assert_eq!(result["error"]["recoverable"], json!(!emptied));
            assert_eq!(result["evidence"]["clipboardEmptied"], json!(emptied));
            assert_eq!(result["evidence"]["dispatched"], json!(emptied));
            assert_eq!(result["evidence"]["wroteText"], json!(false));
            assert_eq!(result["evidence"]["verified"], json!(false));
            if emptied {
                assert!(
                    result["error"]["nextAction"]
                        .as_str()
                        .unwrap()
                        .contains("Do not automatically retry")
                );
            }
        }
    }

    #[test]
    fn window_list_clipboard_set_and_intrusive_desktop_tools_validate_arguments_before_dispatch() {
        let mut env = crate::types::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".to_string(), "dev-auto".to_string());
        let runtime = Runtime::new(env);
        let wl_tool = crate::catalog::tool_by_name("window.list").unwrap();
        for bad_untitled in [json!("true"), json!(1), Value::Null] {
            let called = std::cell::Cell::new(false);
            let res = runtime.window_list_with_provider(
                &wl_tool,
                now_ms(),
                json!({ "includeUntitled": bad_untitled }).as_object().unwrap(),
                |_, _, _, _| {
                    called.set(true);
                    Ok(JsonObject::new())
                },
            );
            assert!(!called.get(), "{bad_untitled}");
            assert_eq!(res["error"]["code"], json!("validation_failed"));
            assert_eq!(res["evidence"]["inputPath"], json!("$.includeUntitled"));
            assert_eq!(res["evidence"]["windowEnumerationAttempted"], json!(false));
            assert_eq!(res["evidence"]["dispatched"], json!(false));
            assert_eq!(res["evidence"]["verified"], json!(false));
        }

        let bad_clip = runtime.run_tool("clipboard.set", &json!({ "text": 123 }));
        assert_eq!(bad_clip["error"]["code"], json!("validation_failed"));
        assert_eq!(bad_clip["evidence"]["inputPath"], json!("$.text"));
        assert_eq!(bad_clip["evidence"]["wroteText"], json!(false));
        assert_eq!(bad_clip["evidence"]["dispatched"], json!(false));
        assert_eq!(bad_clip["evidence"]["verified"], json!(false));

        for (tool_name, args, expected_path, non_exec_field) in [
            ("window.focus", json!({}), "$.windowHandleHash", "foregroundChanged"),
            ("window.focus", json!({ "windowHandleHash": "   " }), "$.windowHandleHash", "foregroundChanged"),
            ("window.focus", json!({ "windowHandleHash": 1 }), "$.windowHandleHash", "foregroundChanged"),
            ("window.restore", json!({}), "$.windowHandleHash", "restoreApplied"),
            ("window.restore", json!({ "windowHandleHash": " " }), "$.windowHandleHash", "restoreApplied"),
            ("window.restore", json!({ "windowHandleHash": "fixture", "restoreMaximized": null }), "$.restoreMaximized", "restoreApplied"),
            ("window.restore", json!({ "windowHandleHash": "fixture", "restoreMaximized": "true" }), "$.restoreMaximized", "restoreApplied"),
            ("window.restore", json!({ "windowHandleHash": "fixture", "restoreMaximized": 1 }), "$.restoreMaximized", "restoreApplied"),
            ("input.type", json!({ "text": "" }), "$.text", "keyboardInput"),
            ("input.type", json!({ "text": 42 }), "$.text", "keyboardInput"),
            ("input.key", json!({ "key": "  " }), "$.key", "keyboardInput"),
            ("input.key", json!({ "key": false }), "$.key", "keyboardInput"),
        ] {
            let res = runtime.run_tool(tool_name, &args);
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{tool_name}: {args}");
            assert_eq!(res["evidence"]["inputPath"], json!(expected_path), "{tool_name}: {args}");
            assert_eq!(res["evidence"][non_exec_field], json!(false), "{tool_name}: {args}");
            assert_eq!(res["evidence"]["dispatched"], json!(false));
            assert_eq!(res["evidence"]["verified"], json!(false));
        }
    }
}
