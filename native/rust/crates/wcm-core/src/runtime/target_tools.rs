use serde_json::{Value, json};

use crate::providers::{ProviderError, bg_input, dom, input, maa, ocr, screenshot, uia, vision, window};
use crate::providers::action_evidence::{attach_session, copy_action_evidence, minimized_state, retain_provider_observation};
use crate::result::{failure, success, trace_id};
use crate::types::{JsonObject, ToolDefinition};

use super::Runtime;

pub(super) const PREVIEW_TARGET_REQUIRED: &str = "target.preview requires a non-empty string targetId.";
pub(super) const PREVIEW_NO_CAPTURE: &str =
    "target.preview is read-only and does not capture screenshots; call screenshot.capture with targetId instead of includeScreenshot=true.";

pub(super) fn mark_cached_preview(fields: &mut JsonObject) {
    fields.insert("previewOnly".into(), json!(true));
    fields.insert("cacheOnly".into(), json!(true));
    for key in ["liveReadAttempted", "captureAttempted", "captureProduced", "dispatched", "verified"] {
        fields.insert(key.into(), json!(false));
    }
}

pub(super) fn mark_target_read_not_attempted(fields: &mut JsonObject) {
    for key in ["liveReadAttempted", "valueReadAttempted", "textReadAttempted", "rangeValueReadAttempted", "scrollReadAttempted", "captureAttempted", "captureProduced",
        "minimizedWakeAttempted", "targetStored", "dispatched", "verified", "observationCompleted"] {
        fields.insert(key.into(), json!(false));
    }
}

enum IntrusiveAction<'a> {
    Click(i32, i32, Option<&'a str>),
    Keyboard(input::KeyboardAction<'a>, Option<&'a str>),
}

pub(super) fn prepare_uia_target(mut payload: JsonObject) -> Result<(JsonObject, String, JsonObject), ProviderError> {
    let target = payload.remove("target");
    let Some(Value::Object(mut target)) = target else {
        return Err(incomplete_uia_target(payload));
    };
    let Some(id) = target.get("targetId").and_then(Value::as_str)
        .filter(|id| !id.is_empty() && *id == id.trim()).map(str::to_owned)
    else {
        return Err(incomplete_uia_target(payload));
    };
    target.insert("kind".to_string(), json!("uia"));
    target.insert("route".to_string(), json!("uia"));
    Ok((payload, id, target))
}

fn incomplete_uia_target(mut payload: JsonObject) -> ProviderError {
    for key in ["ok", "targetResolved", "targetStored", "observationCompleted"] {
        payload.insert(key.to_string(), json!(false));
    }
    payload.insert("degradedReason".to_string(), json!("uia_target_id_missing"));
    payload.insert("observationStatus".to_string(), json!("incomplete"));
    ProviderError::new("provider_unavailable", "UIA returned no usable target ID.", payload)
}

fn window_read_validation_failure(tool: &ToolDefinition, started_at: i64, args: &Value) -> Option<JsonObject> {
    let issue = crate::schema_validation::validate_against_schema(args, &tool.input_schema, "$")?;
    let mut ev = JsonObject::new();
    super::populate_pre_dispatch_validation_evidence(tool, args, &issue.path, &mut ev);
    ev.insert("inputPath".into(), json!(issue.path));
    ev.insert("validationReason".into(), json!(issue.reason));
    ev.insert("expected".into(), issue.expected);
    Some(failure(tool, started_at, "validation_failed",
        format!("Invalid {} argument at {}.", tool.name, issue.path),
        "Supply windowHandleHash from window.list and check the indicated field.", ev, false))
}

impl Runtime {
    pub(super) fn ocr_read(
        &self, tool: &ToolDefinition, started_at: i64, args: &Value,
        read: impl FnOnce(&JsonObject) -> Result<(Vec<Value>, JsonObject), ProviderError>,
    ) -> JsonObject {
        if let Some(invalid) = window_read_validation_failure(tool, started_at, args) {
            return invalid;
        }
        let (items, mut evidence) = match read(args.as_object().expect("validated OCR request")) {
            Ok(page) => page,
            Err(mut err) => {
                err.payload.insert("targetStored".into(), json!(false));
                let next = match err.code.as_str() {
                    "target_not_found" => "Refresh window.list and use a current windowHandleHash.",
                    "validation_failed" => "Check the requested region against the captured window dimensions.",
                    _ => "Check window visibility, frame reliability and Windows OCR language availability.",
                };
                return self.windows_provider_failure(tool, started_at, &err, next);
            }
        };
        let mut data = JsonObject::new();
        data.insert("windowHandleHash".into(), json!(args["windowHandleHash"].as_str().unwrap().trim()));
        data.insert("count".into(), json!(items.len()));
        for key in ["language", "ocrRegion", "granularity", "offset", "limitedTo", "totalLines", "totalWords",
            "truncated", "nextOffset", "textTruncated"] {
            if let Some(value) = evidence.get(key) {
                data.insert(key.into(), value.clone());
            }
        }
        // Keep recognized text out of evidence, summaries and workflow receipts.
        let key = if args["granularity"] == "word" { "words" } else { "lines" };
        data.insert(key.into(), Value::Array(items));
        evidence.insert("targetStored".into(), json!(false));
        success(tool, started_at, data, evidence)
    }

    pub(super) fn target_list(
        &self, tool: &ToolDefinition, started_at: i64, args: &Value,
        list: impl FnOnce(uia::ControlListRoot<'_>, uia::ControlFilter<'_>, usize, usize, u64) -> Result<(Vec<Value>, JsonObject), ProviderError>,
    ) -> JsonObject {
        if let Some(invalid) = window_read_validation_failure(tool, started_at, args) {
            return invalid;
        }
        let root_id = args["rootTargetId"].as_str().map(str::trim);
        let root = if let Some(id) = root_id {
            let target = self.get_target(id);
            let code = if target.is_none() { "target_not_found" } else { "unsupported_target" };
            let valid = target.as_ref().is_some_and(|target| {
                target.get("kind").and_then(Value::as_str) == Some("uia")
                    && ["windowHandleHash", "runtimeIdHash"].iter().all(|key| {
                        target.get(*key).and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty())
                    })
            });
            if !valid {
                let mut ev = JsonObject::new();
                mark_target_read_not_attempted(&mut ev);
                ev.insert("uiaSearchAttempted".into(), json!(false));
                return failure(tool, started_at, code,
                    "rootTargetId must identify a cached UIA target with window and runtime identity.",
                    "Resolve the container with target.resolve kind=uia before listing its descendants.", ev, false);
            }
            target
        } else { None };
        let window = root.as_ref().and_then(|target| target.get("windowHandleHash"))
            .or_else(|| args.get("windowHandleHash")).and_then(Value::as_str).expect("validated list scope").trim();
        let scope = root.as_ref().map_or(uia::ControlListRoot::Window(window), uia::ControlListRoot::Target);
        let filter = uia::ControlFilter {
            control_type: args["controlType"].as_str().map(str::trim),
            class_name: args["className"].as_str().map(str::trim),
            automation_id: args["automationId"].as_str().map(str::trim),
            name: args["nameExact"].as_str().or_else(|| args["name"].as_str().map(str::trim)),
            exact_name: args.get("nameExact").is_some(),
            is_enabled: args["isEnabled"].as_bool(),
            is_offscreen: args["isOffscreen"].as_bool(),
            is_selected: args["isSelected"].as_bool(),
        };
        let offset = args["offset"].as_f64().unwrap_or(0.0) as usize;
        let limit = args["limit"].as_f64().unwrap_or(20.0) as usize;
        let timeout = args["timeoutMs"].as_f64().unwrap_or(1000.0) as u64;
        let (controls, mut payload) = match list(scope, filter, offset, limit, timeout) {
            Ok(result) => result,
            Err(mut err) => {
                err.payload.insert("targetStored".into(), json!(false));
                err.payload.insert("dispatched".into(), json!(false));
                err.payload.insert("searchComplete".into(), json!(false));
                let next = match err.code.as_str() {
                    "timeout" => "Check window responsiveness and uiaSearchTiming before retrying target.list.",
                    "stale_target" => "Resolve the intended container again in its original window before listing descendants.",
                    "target_not_found" => "Refresh window.list and use a current windowHandleHash.",
                    _ => "Check UI Automation availability and the target window before retrying.",
                };
                return self.windows_provider_failure(tool, started_at, &err, next);
            }
        };
        payload.insert("targetStored".into(), json!(false));
        payload.insert("provider".into(), json!("windows-rust"));
        payload.insert("nativeRuntime".into(), json!("rust"));
        let mut data = JsonObject::new();
        data.insert("windowHandleHash".into(), json!(window));
        if let Some(id) = root_id { data.insert("rootTargetId".into(), json!(id)); }
        data.insert("offset".into(), json!(offset));
        if payload.get("truncationReason").and_then(Value::as_str) == Some("result_limit") {
            data.insert("nextOffset".into(), json!(offset + controls.len()));
        }
        data.insert("count".into(), json!(controls.len()));
        data.insert("controls".into(), Value::Array(controls));
        data.insert("limitedTo".into(), json!(limit));
        for key in ["searchComplete", "truncated", "truncationReason"] {
            if let Some(value) = payload.get(key) {
                data.insert(key.into(), value.clone());
            }
        }
        success(tool, started_at, data, payload)
    }

    pub(super) fn target_resolve(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        self.target_resolve_with_uia_provider(tool, started_at, args, uia::uia_find)
    }

    fn target_resolve_with_uia_provider(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
        find_uia: impl FnOnce(&JsonObject, u64) -> Result<JsonObject, ProviderError>,
    ) -> JsonObject {
        let kind_hint = args.get("kind").and_then(Value::as_str).unwrap_or("");
        let timeout_ms = match args.get("timeoutMs") {
            None => 800,
            Some(value) => {
                let Some(timeout_ms) = interaction_integer_value(value, 50..=5000) else {
                    return self.target_resolve_validation_failure(
                        tool,
                        started_at,
                        kind_hint,
                        "$.timeoutMs",
                        "target_resolve_timeout_invalid",
                        "target.resolve.timeoutMs must be an integer between 50 and 5000.",
                    );
                };
                timeout_ms as u64
            }
        };
        for key in args.keys() {
            if !matches!(
                key.as_str(),
                "kind"
                    | "query"
                    | "bounds"
                    | "guardBounds"
                    | "windowHandleHash"
                    | "sessionId"
                    | "timeoutMs"
                    | "evidenceLevel"
                    | "maxOutputTokens"
            ) {
                return self.target_resolve_validation_failure(
                    tool,
                    started_at,
                    kind_hint,
                    &format!("$.{key}"),
                    "target_resolve_argument_invalid",
                    &format!("Unsupported target.resolve field '{key}'."),
                );
            }
        }
        let kind = match args.get("kind").and_then(Value::as_str) {
            Some(raw)
                if matches!(
                    raw,
                    "uia" | "dom" | "text" | "ocr" | "image" | "window-region" | "point"
                ) =>
            {
                raw
            }
            _ => {
                return self.target_resolve_validation_failure(
                    tool,
                    started_at,
                    kind_hint,
                    "$.kind",
                    "target_resolve_kind_invalid",
                    "target.resolve.kind must be one of uia, dom, text, ocr, image, window-region, or point.",
                );
            }
        };
        let mut query = match args.get("query") {
            None => JsonObject::new(),
            Some(Value::Object(obj)) => obj.clone(),
            Some(_) => {
                return self.target_resolve_validation_failure(
                    tool,
                    started_at,
                    kind,
                    "$.query",
                    "target_resolve_query_invalid",
                    "target.resolve.query must be an object.",
                );
            }
        };
        let session_id = match args.get("sessionId") {
            None => None,
            Some(Value::String(raw)) if !raw.trim().is_empty() => Some(raw.trim().to_string()),
            Some(_) => {
                return self.target_resolve_validation_failure(
                    tool,
                    started_at,
                    kind,
                    "$.sessionId",
                    "target_resolve_session_id_invalid",
                    "target.resolve.sessionId must be a non-empty string.",
                );
            }
        };
        let mut resolved_window_hash = match crate::plan::resolve_window_hash(kind, args) {
            Ok(hash) => hash.map(str::to_string),
            Err(err) => {
                return self.target_resolve_validation_failure(
                    tool,
                    started_at,
                    kind,
                    &format!("$.{}", err.field),
                    err.reason,
                    err.message,
                );
            }
        };
        if kind == "uia"
            && let Some(raw) = args.get("query")
            && let Some(issue) = crate::schema_validation::validate_against_schema(
                raw, &crate::catalog::UIA_QUERY_SCHEMA, "$.query",
            )
        {
            return self.target_resolve_validation_failure(
                tool, started_at, kind, &issue.path, "uia_query_selector_invalid",
                "Use non-blank UIA selectors. Specify name for a substring or nameExact for the full name, never both.",
            );
        }
        if let Some(session_id) = session_id {
            let Some(hint) = self.with_live_session(&session_id, |session| {
                session.hints.get("windowHandleHash").and_then(Value::as_str)
                    .map(str::trim).filter(|hash| !hash.is_empty()).map(str::to_owned)
            }) else {
                return self.target_resolve_missing_session_failure(tool, started_at, kind);
            };
            let Some(session_hash) = hint else {
                return self.target_resolve_validation_failure(
                    tool,
                    started_at,
                    kind,
                    "$.sessionId",
                    "target_resolve_session_window_hint_missing",
                    "target.resolve.sessionId requires an observation session with an explicit windowHandleHash hint.",
                );
            };
            if resolved_window_hash
                .as_deref()
                .is_some_and(|hash| !hash.eq_ignore_ascii_case(&session_hash))
            {
                return self.target_resolve_validation_failure(
                    tool,
                    started_at,
                    kind,
                    if args.contains_key("windowHandleHash") {
                        "$.windowHandleHash"
                    } else {
                        "$.query.windowHandleHash"
                    },
                    "target_resolve_session_window_mismatch",
                    "The target.resolve windowHandleHash must match the observation session's window hint.",
                );
            }
            resolved_window_hash = Some(session_hash);
        }
        if let Some(hash) = &resolved_window_hash {
            query.insert("windowHandleHash".to_string(), json!(hash));
        }
        let parsed_bounds = match args.get("bounds") {
            None => None,
            Some(bounds_val) => {
                match crate::plan::parse_validated_bounds(
                    bounds_val,
                    "$.bounds",
                    kind == "window-region",
                ) {
                    Ok(parsed) => Some(parsed),
                    Err((path, message)) => {
                        return self.target_resolve_validation_failure(
                            tool,
                            started_at,
                            kind,
                            &path,
                            "target_bounds_invalid",
                            &message,
                        );
                    }
                }
            }
        };
        let parsed_guard = match args.get("guardBounds") {
            None => None,
            Some(guard_val) => {
                match crate::plan::parse_validated_bounds(guard_val, "$.guardBounds", false) {
                    Ok(parsed) => Some(parsed),
                    Err((path, message)) => {
                        return self.target_resolve_validation_failure(
                            tool,
                            started_at,
                            kind,
                            &path,
                            "target_guard_bounds_invalid",
                            &message,
                        );
                    }
                }
            }
        };
        if let (Some((bounds, _)), Some((guard, _))) = (&parsed_bounds, &parsed_guard)
            && !bounds.within(guard)
        {
            let mut rejected = self.target_resolve_validation_failure(
                tool,
                started_at,
                kind,
                "$.bounds",
                "target_bounds_outside_guard_bounds",
                "target.resolve bounds must lie within guardBounds.",
            );
            if let Some(ev) = rejected.get_mut("evidence").and_then(Value::as_object_mut) {
                ev.insert("guardBoundsChecked".to_string(), json!(true));
                ev.insert("withinGuardBounds".to_string(), json!(false));
            }
            return rejected;
        }

        let guard = parsed_guard.as_ref().map(|(bounds, _)| bounds);
        let mut result = match kind {
            "uia" => {
                match find_uia(&query, timeout_ms).and_then(prepare_uia_target) {
                    Ok((payload, target_id, target)) => {
                        let mut data = JsonObject::new();
                        data.insert("targetId".to_string(), json!(target_id));
                        data.insert("kind".to_string(), json!("uia"));
                        data.insert("target".to_string(), Value::Object(target));
                        if let Some(lat) = payload.get("latencyMs") {
                            data.insert("latencyMs".to_string(), lat.clone());
                        }
                        let mut ev = JsonObject::new();
                        ev.insert("provider".to_string(), json!("windows-rust"));
                        ev.insert("mode".to_string(), json!("rust-uia"));
                        ev.insert("route".to_string(), json!("uia"));
                        ev.insert("hostTransport".to_string(), json!("in-process"));
                        ev.insert("nativeRuntime".to_string(), json!("rust"));
                        ev.insert("nativeHostRoute".to_string(), json!(true));
                        screenshot::copy_capture_evidence(&payload, &mut data);
                        screenshot::copy_capture_evidence(&payload, &mut ev);
                        for key in [
                            "route", "dispatched", "verified", "visualChangeObserved",
                            "requestedIndex", "uiaSearchTiming", "searchComplete", "visitedNodes",
                            "maxDepthReached", "truncated", "truncationReason", "providerReadError",
                        ] {
                            if let Some(value) = payload.get(key) {
                                data.insert(key.to_string(), value.clone());
                                ev.insert(key.to_string(), value.clone());
                            }
                        }
                        self.finish_dynamic_resolution(tool, started_at, guard, data, ev)
                    }
                    Err(err) => {
                        let next = if err.code == "timeout" && err.payload.get("uiaSearchTiming")
                            .and_then(|timing| timing.get("budgetExpiredBeforeTraversal")) == Some(&Value::Bool(true))
                        {
                            if timeout_ms < 5000 {
                                "No controls were searched. Check window responsiveness and uiaSearchTiming, then retry target.resolve with a larger timeoutMs (up to 5000)."
                            } else {
                                "No controls were searched. Check window responsiveness and uiaSearchTiming. timeoutMs is already at its maximum (5000)."
                            }
                        } else if err.code == "stale_target" {
                            "The control changed during lookup. Inspect mismatchedSelector, refresh target.list in the same window and resolve the intended control again."
                        } else {
                            "Verify the UIA selector or target windowHandleHash and retry."
                        };
                        self.windows_provider_failure(tool, started_at, &err, next)
                    }
                }
            }
            "dom" => {
                self.resolve_dom_target(tool, started_at, &query, guard)
            }
            "text" | "ocr" => {
                match ocr::ocr_find_in_window(&query) {
                    Ok(payload) => self.visual_resolve_success(tool, started_at, "ocr", payload, guard),
                    Err(err) => self.windows_provider_failure(
                        tool,
                        started_at,
                        &err,
                        if err.payload.get("observationStatus").and_then(Value::as_str) == Some("not_found") {
                            "Check occurrence against matchCount. To inspect text, use ocr.read with the same window, region and language at evidenceLevel=standard."
                        } else if err.payload.contains_key("ocrRegion") || err.payload.get("degradedReason").and_then(Value::as_str) == Some("ocr_region_invalid") {
                            "Check query.region against the captured frame, then verify query.text and the OCR language. Do not infer absence from an incomplete read."
                        } else {
                            "Inspect windowHandleHash, query.text and query.minimizedStrategy; explicit background_wake permits restoration but does not preserve minimized state."
                        },
                    ),
                }
            }
            "image" => {
                match vision::image_find_in_window(&query) {
                    Ok(payload) => self.visual_resolve_success(tool, started_at, "image", payload, guard),
                    Err(err) => {
                        let next_action = if err.payload.get("degradedReason").and_then(Value::as_str) == Some("image_match_budget_exceeded") {
                            vision::IMAGE_MATCH_BUDGET_NEXT_ACTION
                        } else if err.payload.get("degradedReason").and_then(Value::as_str) == Some("image_template_does_not_fit") {
                            vision::IMAGE_TEMPLATE_FIT_NEXT_ACTION
                        } else if err.payload.get("degradedReason").and_then(Value::as_str) == Some("minimized_no_frame") {
                            vision::IMAGE_MINIMIZED_NO_FRAME_NEXT_ACTION
                        } else if err.payload.contains_key("templatePngStage") {
                            "Inspect templatePngStage and the original error; verify the input path/encoding and provide a complete PNG within its byte budgets."
                        } else if err.payload.get("degradedReason").and_then(Value::as_str) == Some("image_min_score_invalid") {
                            "Set query.minScore to a number between 0.1 and 1.0, or omit it to use 0.9; no template read, matching, capture or wake was attempted."
                        } else if err.payload.get("degradedReason").and_then(Value::as_str) == Some("image_region_invalid") {
                            "Correct query.region: left/top must be nonnegative u32 integers and width/height positive u32 integers; no template read, matching or capture was attempted."
                        } else if err.payload.get("degradedReason").and_then(Value::as_str) == Some("minimized_strategy_invalid") {
                            "Set query.minimizedStrategy to report_only (default) or explicitly allow background_wake; no template read or capture was attempted."
                        } else {
                            "Verify windowHandleHash and query.templateBase64/templatePath; lower minScore if needed."
                        };
                        self.windows_provider_failure(tool, started_at, &err, next_action)
                    }
                }
            }
            "point" | "window-region" => (|| {
                let Some((_, normalized_bounds)) = parsed_bounds else {
                    return self.target_resolve_validation_failure(
                        tool,
                        started_at,
                        kind,
                        "$.bounds",
                        "target_bounds_missing",
                        &format!("target.resolve(kind={kind}) requires bounds."),
                    );
                };
                let target_id = format!("{kind}:{}", trace_id());
                let mut target = JsonObject::new();
                target.insert("targetId".to_string(), json!(target_id));
                target.insert("kind".to_string(), json!(kind));
                target.insert("route".to_string(), json!(kind));
                target.insert("bounds".to_string(), Value::Object(normalized_bounds));
                let guard_checked = parsed_guard.is_some();
                if let Some((_, normalized_guard)) = parsed_guard {
                    target.insert("guardBounds".to_string(), Value::Object(normalized_guard));
                }
                if let Some(h) = resolved_window_hash {
                    target.insert("windowHandleHash".to_string(), json!(h));
                }
                self.set_target(target_id.clone(), target.clone());

                let mut data = JsonObject::new();
                data.insert("targetId".to_string(), json!(target_id));
                data.insert("kind".to_string(), json!(kind));
                data.insert("target".to_string(), Value::Object(target));
                data.insert("resolverAttempted".to_string(), json!(true));
                data.insert("targetResolved".to_string(), json!(true));
                data.insert("targetStored".to_string(), json!(true));
                data.insert("guardBoundsChecked".to_string(), json!(guard_checked));
                data.insert(
                    "withinGuardBounds".to_string(),
                    if guard_checked { json!(true) } else { Value::Null },
                );
                data.insert("dispatched".to_string(), json!(false));
                data.insert("verified".to_string(), json!(false));
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("resolver"));
                ev.insert("route".to_string(), json!(kind));
                ev.insert("resolverAttempted".to_string(), json!(true));
                ev.insert("targetResolved".to_string(), json!(true));
                ev.insert("targetStored".to_string(), json!(true));
                ev.insert("guardBoundsChecked".to_string(), json!(guard_checked));
                ev.insert(
                    "withinGuardBounds".to_string(),
                    if guard_checked { json!(true) } else { Value::Null },
                );
                ev.insert("dispatched".to_string(), json!(false));
                ev.insert("verified".to_string(), json!(false));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                success(tool, started_at, data, ev)
            })(),
            _ => unreachable!("target.resolve kind was validated before dispatch"),
        };
        // This is a UIA search budget, not a deadline for the other resolvers.
        for section in ["data", "evidence"] {
            if let Some(payload) = result.get_mut(section).and_then(Value::as_object_mut) {
                payload.insert("timeoutMs".to_string(), json!(timeout_ms));
                payload.insert("timeoutScope".to_string(), json!(
                    if kind == "uia" { "uia_search" } else { "not_applied" }
                ));
            }
        }
        result
    }

    fn target_resolve_missing_session_failure(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        kind: &str,
    ) -> JsonObject {
        let mut evidence = JsonObject::new();
        let raw_args = json!({ "kind": kind });
        super::populate_pre_dispatch_validation_evidence(
            tool,
            &raw_args,
            "$.sessionId",
            &mut evidence,
        );
        evidence.insert("inputPath".to_string(), json!("$.sessionId"));
        evidence.insert(
            "degradedReason".to_string(),
            json!("observation_session_unavailable"),
        );
        failure(
            tool,
            started_at,
            "target_not_found",
            "Observation session was not found or expired.",
            "Call observe.start to create a fresh session with a windowHandleHash hint.",
            evidence,
            true,
        )
    }

    fn visual_resolve_success(
        &self, tool: &ToolDefinition, started_at: i64, kind: &str, mut payload: JsonObject,
        guard: Option<&crate::plan::ValidatedBounds>,
    ) -> JsonObject {
        let target = payload.remove("target").unwrap_or(Value::Null);
        let Some(target_id) = target.get("targetId").and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty()) else {
            payload.insert("ok".to_string(), json!(false));
            payload.insert("degradedReason".to_string(), json!("visual_target_id_missing"));
            return self.windows_provider_failure(
                tool, started_at,
                &ProviderError::new("provider_unavailable", "Visual resolver returned no target ID.", payload),
                "Resolve the visual target again before requesting an action.",
            );
        };
        let mut data = JsonObject::new();
        data.insert("targetId".to_string(), json!(target_id));
        data.insert("kind".to_string(), json!(kind));
        data.insert("target".to_string(), target);
        for key in ["language", "score", "latencyMs"] {
            if let Some(value) = payload.get(key) {
                data.insert(key.to_string(), value.clone());
            }
        }
        let mut evidence = JsonObject::new();
        evidence.insert("provider".to_string(), json!("windows-rust"));
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        evidence.insert("mode".to_string(), json!(if kind == "ocr" { "rust-winrt-ocr" } else { "rust-image-template" }));
        for destination in [&mut data, &mut evidence] {
            screenshot::copy_capture_evidence(&payload, destination);
            for key in ["route", "imageMatch", "dispatched", "verified", "visualChangeObserved"] {
                if let Some(value) = payload.get(key) {
                    destination.insert(key.to_string(), value.clone());
                }
            }
        }
        self.finish_dynamic_resolution(tool, started_at, guard, data, evidence)
    }

    pub(super) fn finish_dynamic_resolution(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        guard: Option<&crate::plan::ValidatedBounds>,
        mut data: JsonObject,
        mut evidence: JsonObject,
    ) -> JsonObject {
        // Validate the provider's observed rectangle before publishing or replacing a target.
        let target = data.get("target").and_then(Value::as_object);
        if let Some(guard) = guard {
            let within = target.and_then(|target| target.get("bounds"))
                .and_then(|value| crate::plan::parse_validated_bounds(value, "target.bounds", true).ok())
                .map(|(bounds, _)| bounds.within(guard));
            evidence.insert("guardBoundsChecked".into(), json!(within.is_some()));
            evidence.insert("withinGuardBounds".into(), json!(within));
            if within != Some(true) {
                let (reason, message) = if within.is_some() {
                    ("resolved_bounds_outside_guard_bounds", "The resolved target extends outside guardBounds.")
                } else {
                    ("resolved_bounds_unavailable", "The resolved target has no usable positive-area bounds.")
                };
                if let Some(previous) = evidence.insert("degradedReason".into(), json!(reason))
                    && previous.is_string()
                {
                    evidence.insert("captureDegradedReason".into(), previous);
                }
                evidence.insert("resolverAttempted".into(), json!(true));
                for key in ["targetResolved", "targetStored", "dispatched", "verified"] {
                    evidence.insert(key.into(), json!(false));
                }
                return failure(
                    tool, started_at, "target_not_found", message,
                    "Check the match and guardBounds in the target coordinate space. No target was stored or action dispatched.",
                    evidence, true,
                );
            }
        }
        if let Some(target) = target
            && let Some(id) = target.get("targetId").and_then(Value::as_str).filter(|id| !id.is_empty())
        {
            self.set_target(id, target.clone());
        }
        if guard.is_some() {
            data.insert("guardBoundsChecked".into(), json!(true));
            data.insert("withinGuardBounds".into(), json!(true));
        }
        success(tool, started_at, data, evidence)
    }

    fn target_resolve_validation_failure(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        kind: &str,
        input_path: &str,
        degraded_reason: &str,
        message: &str,
    ) -> JsonObject {
        let mut rejected = self.validation_failure(tool, started_at, message);
        if let Some(evidence) = rejected.get_mut("evidence").and_then(Value::as_object_mut) {
            evidence.insert("inputPath".to_string(), json!(input_path));
            evidence.insert("kind".to_string(), json!(kind));
            evidence.insert("route".to_string(), json!("none"));
            evidence.insert("degradedReason".to_string(), json!(degraded_reason));
            for key in [
                "resolverAttempted",
                "targetResolved",
                "targetStored",
                "uiaInitializationAttempted",
                "uiaSearchAttempted",
                "templatePngReadAttempted",
                "templatePngDecodeAttempted",
                "templatePngValidationAttempted",
                "minimizedWakeAttempted",
                "minimizedWakeApplied",
                "dispatched",
                "verified",
                "observationCompleted",
                "backgroundSafe",
                "intrusiveFallbackRequired",
            ] {
                evidence.insert(key.to_string(), json!(false));
            }
            screenshot::mark_capture_not_attempted(evidence);
            evidence.insert("observationStatus".to_string(), json!("unavailable"));
            evidence.insert("visualChangeObserved".to_string(), Value::Null);
        }
        rejected
    }

    pub(super) fn target_read(
        &self, tool: &ToolDefinition, started_at: i64, args: &Value,
        read: impl FnOnce(&JsonObject, bool, bool, bool, bool, bool, usize, u64, usize) -> Result<JsonObject, ProviderError>,
    ) -> JsonObject {
        let mut evidence = JsonObject::new();
        mark_target_read_not_attempted(&mut evidence);
        if let Some(issue) = crate::schema_validation::validate_against_schema(args, &tool.input_schema, "$") {
            evidence.insert("inputPath".into(), json!(issue.path));
            return failure(tool, started_at, "validation_failed", "Invalid target.read arguments.",
                "Supply a targetId from target.resolve and check the indicated field.", evidence, false);
        }
        let id = args["targetId"].as_str().unwrap().trim();
        let Some(target) = self.get_target(id) else {
            return failure(tool, started_at, "target_not_found", "Target was not found in this runtime.",
                "Call target.resolve to obtain a current targetId.", evidence, true);
        };
        let include_value = args["includeValue"].as_bool().unwrap_or(false);
        let include_text = args["includeText"].as_bool().unwrap_or(false);
        let selection = args["textScope"].as_str() == Some("selection");
        let include_range_value = args["includeRangeValue"].as_bool().unwrap_or(false);
        let include_scroll = args["includeScroll"].as_bool().unwrap_or(false);
        let dom = target.get("kind").and_then(Value::as_str) == Some("dom");
        if dom {
            for (field, requested) in [("textScope", selection), ("includeRangeValue", include_range_value), ("textOffset", args.get("textOffset").is_some())] {
                if requested {
                    evidence.insert("inputPath".into(), json!(format!("$.{field}")));
                    return failure(tool, started_at, "validation_failed",
                        "DOM target.read supports form state, optional value, document text and element scroll metrics.",
                        "Omit textOffset; use textScope=document and omit includeRangeValue or set it to false.", evidence, false);
                }
            }
        } else if target.get("kind").and_then(Value::as_str) != Some("uia")
            || ["windowHandleHash", "runtimeIdHash"].iter().any(|key|
                target.get(*key).and_then(Value::as_str).is_none_or(|value| value.trim().is_empty())) {
            return failure(tool, started_at, "validation_failed",
                "target.read requires a DOM target or a window-scoped UIA target with runtime identity.",
                "Call target.resolve with kind=dom or with kind=uia and an explicit windowHandleHash.", evidence, false);
        }
        let max_chars = args["maxChars"].as_f64().unwrap_or(4096.0) as usize;
        let timeout = args["timeoutMs"].as_f64().unwrap_or(1000.0) as u64;
        evidence.insert("liveReadAttempted".into(), json!(true));
        let text_offset = args["textOffset"].as_f64().unwrap_or(0.0) as usize;
        let mut data = match read(&target, include_value, include_text, selection, include_range_value, include_scroll, max_chars, timeout, text_offset) {
            Ok(data) => data,
            Err(mut err) => {
                evidence.extend(err.payload);
                err.payload = evidence;
                return self.windows_provider_failure(tool, started_at, &err,
                    "Refresh target.resolve after a locator, identity or target failure; inspect the read diagnostics before retrying.");
            }
        };
        data.insert("targetId".into(), json!(id));
        data.insert("includeValue".into(), json!(include_value));
        data.insert("includeText".into(), json!(include_text));
        data.insert("textScope".into(), json!(if selection { "selection" } else { "document" }));
        data.insert("includeRangeValue".into(), json!(include_range_value));
        data.insert("includeScroll".into(), json!(include_scroll));
        data.insert("maxChars".into(), json!(max_chars));
        // Object arrays keep sampled content out of recursive summaries and workflow receipts.
        for (key, value) in &data {
            // Continuation cursors are direct-read data, never workflow/replay receipts.
            if !matches!(key.as_str(), "values" | "texts" | "rangeValues" | "scrollValues" | "textNextOffset") { evidence.insert(key.clone(), value.clone()); }
        }
        evidence.insert("observationCompleted".into(), json!(true));
        success(tool, started_at, data, evidence)
    }

    pub(super) fn target_preview(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let target_id = match args.get("targetId") {
            Some(Value::String(raw)) if !raw.trim().is_empty() => raw.trim(),
            _ => {
                return self.target_preview_validation_failure(
                    tool,
                    started_at,
                    "$.targetId",
                    PREVIEW_TARGET_REQUIRED,
                );
            }
        };
        match args.get("includeScreenshot") {
            None | Some(Value::Bool(false)) => {}
            Some(Value::Bool(true)) => {
                return self.target_preview_validation_failure(
                    tool,
                    started_at,
                    "$.includeScreenshot",
                    PREVIEW_NO_CAPTURE,
                );
            }
            Some(_) => {
                return self.target_preview_validation_failure(
                    tool,
                    started_at,
                    "$.includeScreenshot",
                    "target.preview.includeScreenshot must be a boolean.",
                );
            }
        }
        let mut ev = JsonObject::new();
        mark_cached_preview(&mut ev);
        let Some(target) = self.cached_target(target_id) else {
            ev.insert("targetId".to_string(), json!(target_id));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                "target_not_found",
                "Target was not found in the current runtime session.",
                "Call target.resolve to obtain a fresh targetId.",
                ev,
                true,
            );
        };
        // Cache residence is not a measurement of when the UI was last observed.
        ev.insert("cacheAgeMs".into(), json!(target.stored_at.elapsed().as_millis()));
        let mut data = ev.clone();
        data.insert("targetId".to_string(), json!(target_id));
        data.insert("target".to_string(), Value::Object(target.value.as_ref().clone()));
        ev.insert("provider".to_string(), json!("resolver"));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, ev)
    }

    fn target_preview_validation_failure(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        input_path: &'static str,
        message: &str,
    ) -> JsonObject {
        let mut res = self.validation_failure(tool, started_at, message);
        if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
            ev.insert("inputPath".to_string(), json!(input_path));
            mark_cached_preview(ev);
        }
        res
    }

    pub(super) fn action_click(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        self.observe_legacy_action(args, |target| {
            self.action_click_dispatch_with_uia(tool, started_at, args, target, &LegacySemanticUiaOps::live())
        })
    }

    fn action_click_dispatch_with_uia(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
        target: Option<&JsonObject>,
        uia_ops: &LegacySemanticUiaOps<'_>,
    ) -> JsonObject {
        let target_id = match parse_legacy_target_id(args, tool.name) {
            Ok(id) => id,
            Err((path, msg)) => return self.legacy_action_validation_failure(tool, started_at, path, &msg),
        };
        let timeout_ms = match parse_legacy_timeout_ms(args, tool.name) {
            Ok(ms) => ms,
            Err((path, msg)) => return self.legacy_action_validation_failure(tool, started_at, path, &msg),
        };
        let Some(target) = target else {
            return self.missing_target_failure(tool, started_at, target_id);
        };
        let route = target.get("route").and_then(Value::as_str).unwrap_or("");
        if route == "dom" {
            return match dom::dom_action(target, "click", None, None, 1) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("dom"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.interaction_provider_failure(tool, started_at, &err, "dom-script", "Re-resolve DOM target."),
            };
        }
        if route == "maa" {
            return match maa::native_maa_click(target) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("maa"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.interaction_provider_failure(tool, started_at, &err, "win32-bg-message", "Verify Maa target bounds."),
            };
        }
        if route == "uia" {
            return match (uia_ops.invoke)(target, timeout_ms) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("windows-rust"));
                    ev.insert("mode".to_string(), json!("rust-uia"));
                    ev.insert("hostTransport".to_string(), json!("in-process"));
                    ev.insert("timeoutMs".to_string(), json!(timeout_ms));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    if let Some(p) = payload.get("pattern") {
                        ev.insert("pattern".to_string(), p.clone());
                    }
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.interaction_provider_failure(
                    tool,
                    started_at,
                    &err,
                    "uia-semantic",
                    "Re-resolve the target or use an intrusive fallback tool when authorized.",
                ),
            };
        }
        let mut ev = JsonObject::new();
        ev.insert("targetId".to_string(), json!(target_id));
        ev.insert("route".to_string(), json!("none"));
        ev.insert("targetRoute".to_string(), json!(route));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        failure(
            tool,
            started_at,
            "intrusive_fallback_required",
            format!("Target route '{route}' does not support low-impact semantic click."),
            "Use pointer.click with explicit intrusive acknowledgement or resolve a UIA/DOM target.",
            ev,
            true,
        )
    }

    pub(super) fn action_scroll(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        self.observe_legacy_action(args, |target| {
            self.action_scroll_dispatch_with_uia(tool, started_at, args, target, &LegacySemanticUiaOps::live())
        })
    }

    fn action_scroll_dispatch_with_uia(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
        target: Option<&JsonObject>,
        uia_ops: &LegacySemanticUiaOps<'_>,
    ) -> JsonObject {
        let target_id = match parse_legacy_target_id(args, tool.name) {
            Ok(id) => id,
            Err((path, msg)) => return self.legacy_action_validation_failure(tool, started_at, path, &msg),
        };
        let direction = match args.get("direction") {
            Some(Value::String(raw)) if matches!(raw.as_str(), "up" | "down" | "left" | "right") => {
                raw.as_str()
            }
            _ => {
                return self.legacy_action_validation_failure(
                    tool,
                    started_at,
                    "$.direction",
                    "action.scroll.direction must be up, down, left, or right.",
                );
            }
        };
        let amount = match args.get("amount") {
            None => 3usize,
            Some(val) => {
                let Some(parsed) = interaction_integer_value(val, 1..=20) else {
                    return self.legacy_action_validation_failure(
                        tool,
                        started_at,
                        "$.amount",
                        "action.scroll.amount must be an integer between 1 and 20.",
                    );
                };
                parsed as usize
            }
        };
        let timeout_ms = match parse_legacy_timeout_ms(args, tool.name) {
            Ok(ms) => ms,
            Err((path, msg)) => return self.legacy_action_validation_failure(tool, started_at, path, &msg),
        };
        let Some(target) = target else {
            return self.missing_target_failure(tool, started_at, target_id);
        };
        let route = target.get("route").and_then(Value::as_str).unwrap_or("");
        if route == "dom" {
            return match dom::dom_action(target, "scroll", None, Some(direction), amount) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("dom"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.interaction_provider_failure(tool, started_at, &err, "dom-script", "Re-resolve DOM target."),
            };
        }
        if route == "maa" {
            return match maa::native_maa_scroll(target, direction, amount) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("maa"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.interaction_provider_failure(tool, started_at, &err, "win32-bg-message", "Verify Maa target window."),
            };
        }
        if route == "uia" {
            return match (uia_ops.scroll)(target, direction, amount, timeout_ms) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("windows-rust"));
                    ev.insert("mode".to_string(), json!("rust-uia"));
                    ev.insert("hostTransport".to_string(), json!("in-process"));
                    ev.insert("direction".to_string(), json!(direction));
                    ev.insert("amount".to_string(), json!(amount));
                    ev.insert("timeoutMs".to_string(), json!(timeout_ms));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(mut err) => {
                    err.payload.insert("direction".to_string(), json!(direction));
                    err.payload.insert("amount".to_string(), json!(amount));
                    err.payload.insert("timeoutMs".to_string(), json!(timeout_ms));
                    self.interaction_provider_failure(
                        tool, started_at, &err, "uia-semantic",
                        "Re-resolve the target or use an intrusive fallback tool when authorized.",
                    )
                }
            };
        }
        let mut ev = JsonObject::new();
        ev.insert("targetId".to_string(), json!(target_id));
        ev.insert("route".to_string(), json!("none"));
        ev.insert("targetRoute".to_string(), json!(route));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        failure(
            tool,
            started_at,
            "intrusive_fallback_required",
            format!("Target route '{route}' does not support low-impact semantic scroll."),
            "Resolve a UIA or DOM scrollable target.",
            ev,
            true,
        )
    }

    pub(super) fn action_set_value(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        self.observe_legacy_action(args, |target| {
            self.action_set_value_dispatch_with_uia(tool, started_at, args, target, &LegacySemanticUiaOps::live())
        })
    }

    fn action_set_value_dispatch_with_uia(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
        target: Option<&JsonObject>,
        uia_ops: &LegacySemanticUiaOps<'_>,
    ) -> JsonObject {
        let target_id = match parse_legacy_target_id(args, tool.name) {
            Ok(id) => id,
            Err((path, msg)) => return self.legacy_action_validation_failure(tool, started_at, path, &msg),
        };
        let Some(value) = args.get("value").and_then(Value::as_str) else {
            return self.legacy_action_validation_failure(
                tool,
                started_at,
                "$.value",
                "action.setValue.value must be a string.",
            );
        };
        let timeout_ms = match parse_legacy_timeout_ms(args, tool.name) {
            Ok(ms) => ms,
            Err((path, msg)) => return self.legacy_action_validation_failure(tool, started_at, path, &msg),
        };
        let Some(target) = target else {
            return self.missing_target_failure(tool, started_at, target_id);
        };
        let route = target.get("route").and_then(Value::as_str).unwrap_or("");
        if route == "dom" {
            return match dom::dom_action(target, "setValue", Some(value), None, 1) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("dom"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.interaction_provider_failure(
                    tool, started_at, &err, "dom-script",
                    "Re-resolve the DOM target and supply a value the input can preserve exactly.",
                ),
            };
        }
        if route == "uia" {
            return match (uia_ops.set_value)(target, value, timeout_ms) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("windows-rust"));
                    ev.insert("mode".to_string(), json!("rust-uia"));
                    ev.insert("hostTransport".to_string(), json!("in-process"));
                    ev.insert("pattern".to_string(), json!("ValuePattern"));
                    ev.insert("valueLength".to_string(), json!(value.len()));
                    ev.insert("timeoutMs".to_string(), json!(timeout_ms));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.interaction_provider_failure(
                    tool,
                    started_at,
                    &err,
                    "uia-semantic",
                    "Re-resolve the target or use input.type when authorized.",
                ),
            };
        }
        let mut ev = JsonObject::new();
        ev.insert("targetId".to_string(), json!(target_id));
        ev.insert("route".to_string(), json!("none"));
        ev.insert("targetRoute".to_string(), json!(route));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        failure(
            tool,
            started_at,
            "intrusive_fallback_required",
            format!("Target route '{route}' does not support semantic setValue."),
            "Resolve a UIA ValuePattern or DOM input target.",
            ev,
            true,
        )
    }

    pub(super) fn action_select(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        self.observe_legacy_action(args, |target| {
            self.action_select_dispatch_with_uia(tool, started_at, args, target, &LegacySemanticUiaOps::live())
        })
    }

    fn action_select_dispatch_with_uia(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
        target: Option<&JsonObject>,
        uia_ops: &LegacySemanticUiaOps<'_>,
    ) -> JsonObject {
        let target_id = match parse_legacy_target_id(args, tool.name) {
            Ok(id) => id,
            Err((path, msg)) => return self.legacy_action_validation_failure(tool, started_at, path, &msg),
        };
        let Some(value) = args.get("value").and_then(Value::as_str) else {
            return self.legacy_action_validation_failure(
                tool,
                started_at,
                "$.value",
                "action.select.value must be a string.",
            );
        };
        let timeout_ms = match parse_legacy_timeout_ms(args, tool.name) {
            Ok(ms) => ms,
            Err((path, msg)) => return self.legacy_action_validation_failure(tool, started_at, path, &msg),
        };
        let Some(target) = target else {
            return self.missing_target_failure(tool, started_at, target_id);
        };
        let route = target.get("route").and_then(Value::as_str).unwrap_or("");
        if route == "dom" {
            return match dom::dom_action(target, "select", Some(value), None, 1) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("dom"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.interaction_provider_failure(tool, started_at, &err, "dom-script", "Re-resolve DOM target."),
            };
        }
        if route == "uia" {
            return match (uia_ops.select)(target, value, timeout_ms) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("windows-rust"));
                    ev.insert("mode".to_string(), json!("rust-uia"));
                    ev.insert("hostTransport".to_string(), json!("in-process"));
                    ev.insert("pattern".to_string(), json!("SelectionItemPattern"));
                    ev.insert("valueLength".to_string(), json!(value.len()));
                    ev.insert("timeoutMs".to_string(), json!(timeout_ms));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.interaction_provider_failure(
                    tool,
                    started_at,
                    &err,
                    "uia-semantic",
                    "Re-resolve the target and verify selectable child items.",
                ),
            };
        }
        let mut ev = JsonObject::new();
        ev.insert("targetId".to_string(), json!(target_id));
        ev.insert("route".to_string(), json!("none"));
        ev.insert("targetRoute".to_string(), json!(route));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        failure(
            tool,
            started_at,
            "intrusive_fallback_required",
            format!("Target route '{route}' does not support semantic select."),
            "Resolve a UIA SelectionItemPattern or DOM select target.",
            ev,
            true,
        )
    }

    fn interaction_target(&self, args: &JsonObject) -> Option<JsonObject> {
        args.get("targetId").and_then(Value::as_str).map(str::trim)
            .filter(|id| !id.is_empty()).and_then(|id| self.get_target(id))
    }

    fn observe_legacy_action(
        &self,
        args: &JsonObject,
        dispatch: impl FnOnce(Option<&JsonObject>) -> JsonObject,
    ) -> JsonObject {
        let before = window::SessionSnapshot::capture();
        let target = self.interaction_target(args);
        let hash = target.as_ref().and_then(interaction_window_hash);
        let minimized_before = minimized_state(hash);
        let result = dispatch(target.as_ref());
        let minimized_after = minimized_state(hash);
        let after = window::SessionSnapshot::capture();
        finish_legacy_action_observation(result, before, after, minimized_before, minimized_after)
    }

    pub(super) fn action_interact(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        self.action_interact_dispatch_with_uia(tool, started_at, args, &mut None, &UiaSemanticOps::live())
    }

    fn action_interact_dispatch_with_uia(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
        wake: &mut Option<window::BackgroundWakeOutcome>,
        uia_ops: &UiaSemanticOps<'_>,
    ) -> JsonObject {
        let before_session = window::SessionSnapshot::capture();
        // Resolve once so session samples and dispatch refer to the same cached target.
        let target = self.interaction_target(args);
        let explicit = interaction_window_hash(args);
        let cached = target.as_ref().and_then(interaction_window_hash);
        let dom = target.as_ref().and_then(|t| t.get("route")).and_then(Value::as_str) == Some("dom");
        let conflict = explicit.is_some_and(|hash| {
            dom || cached.is_some_and(|bound| !bound.eq_ignore_ascii_case(hash))
        });
        let window_hash = if conflict { None } else { explicit.or(cached) };
        #[cfg(windows)]
        let minimized_before = window_hash.and_then(window::is_window_minimized);
        #[cfg(not(windows))]
        let minimized_before: Option<bool> = None;
        let mut result = if conflict {
            self.action_interact_validation_failure(
                tool, started_at, Some("$.windowHandleHash"),
                if dom {
                    "Omit windowHandleHash for a DOM target."
                } else {
                    "windowHandleHash conflicts with the window bound to targetId."
                },
            )
        } else {
            self.action_interact_dispatch(tool, started_at, args, wake, uia_ops, (target.as_ref(), window_hash))
        };
        #[cfg(windows)]
        let minimized_after = window_hash.and_then(window::is_window_minimized);
        #[cfg(not(windows))]
        let minimized_after: Option<bool> = None;
        let observation = window::SessionSnapshot::capture().observation_since(before_session);
        let intrusive = args.get("executionMode").and_then(Value::as_str).map(str::trim) == Some("intrusive");
        let ok = result.get("ok").and_then(Value::as_bool) == Some(true);
        for key in ["data", "evidence"] {
            if let Some(payload) = result.get_mut(key).and_then(Value::as_object_mut) {
                payload.entry("route".to_string()).or_insert(json!("none"));
                payload.entry("dispatched".to_string()).or_insert(json!(ok));
                payload.entry("verified".to_string()).or_insert(json!(false));
                payload.entry("visualChangeObserved".to_string()).or_insert(Value::Null);
                payload.entry("verificationMethod".to_string()).or_insert(json!("none"));
                payload.entry("captureReliable".to_string()).or_insert(Value::Null);
                payload.entry("intrusiveFallbackRequired".to_string()).or_insert(json!(false));
                retain_provider_observation(payload, observation, minimized_before, minimized_after);
                if args.get("verifyVisualChange").and_then(Value::as_bool) == Some(true)
                    && !payload.contains_key("verification")
                {
                    payload.insert("verification".to_string(), json!({
                        "method": "frame-diff-observation", "status": "not_performed",
                        "observationCompleted": false, "verified": false, "visualChangeObserved": null,
                        "reason": "visual_check_requires_successful_explicit_background_message_dispatch"
                    }));
                }
                attach_interaction_window_state(payload, minimized_before, minimized_after, wake.as_ref());
                attach_interaction_session(payload, observation, intrusive);
                payload.insert("foregroundChanged".to_string(), json!(observation.foreground_preserved.map(|preserved| !preserved)));
                payload.insert("pointerMoved".to_string(), json!(observation.cursor_preserved.map(|preserved| !preserved)));
            }
        }
        result
    }

    fn action_interact_dispatch(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
        wake_outcome: &mut Option<window::BackgroundWakeOutcome>,
        uia_ops: &UiaSemanticOps<'_>,
        (target, window_hash): (Option<&JsonObject>, Option<&str>),
    ) -> JsonObject {
        for key in args.keys() {
            if !matches!(
                key.as_str(),
                "action"
                    | "executionMode"
                    | "windowHandleHash"
                    | "targetId"
                    | "x"
                    | "y"
                    | "toX"
                    | "toY"
                    | "coordSpace"
                    | "button"
                    | "durationMs"
                    | "steps"
                    | "deltaX"
                    | "deltaY"
                    | "text"
                    | "rangeValue"
                    | "toggleState"
                    | "horizontalPercent"
                    | "verticalPercent"
                    | "key"
                    | "keys"
                    | "combo"
                    | "timeoutMs"
                    | "minimizedStrategy"
                    | "verifyVisualChange"
                    | "verifyDelayMs"
                    | "verifyMinChangeRatio"
                    | "acknowledgeIntrusive"
                    | "expectedImpact"
                    | "reason"
            ) {
                return self.action_interact_validation_failure(
                    tool,
                    started_at,
                    Some(&format!("$.{key}")),
                    &format!("Unsupported action.interact field '{key}'."),
                );
            }
        }
        let action = match args.get("action").and_then(Value::as_str).map(str::trim) {
            Some(raw)
                if matches!(
                    raw,
                    "click"
                        | "doubleClick"
                        | "rightClick"
                        | "longPress"
                        | "drag"
                        | "hover"
                        | "scroll"
                        | "scrollIntoView"
                        | "setRangeValue"
                        | "setToggleState"
                        | "setScrollPercent"
                        | "expand"
                        | "collapse"
                        | "typeText"
                        | "pressKey"
                        | "hotkey"
                ) =>
            {
                raw
            }
            _ => {
                return self.action_interact_validation_failure(
                    tool,
                    started_at,
                    Some("$.action"),
                    "action.interact.action must be one of click, doubleClick, rightClick, longPress, drag, hover, scroll, scrollIntoView, setRangeValue, setToggleState, setScrollPercent, expand, collapse, typeText, pressKey, or hotkey.",
                );
            }
        };
        let range_value = if action == "setRangeValue" {
            match args.get("rangeValue").and_then(Value::as_f64).filter(|value| value.is_finite()) {
                Some(value) => Some(value),
                None => return self.action_interact_validation_failure(
                    tool, started_at, Some("$.rangeValue"),
                    "setRangeValue requires a finite JSON number in rangeValue.",
                ),
            }
        } else {
            if args.contains_key("rangeValue") {
                return self.action_interact_validation_failure(
                    tool, started_at, Some("$.rangeValue"),
                    "rangeValue is only accepted for setRangeValue.",
                );
            }
            None
        };
        let toggle_state = if action == "setToggleState" {
            match args.get("toggleState").and_then(Value::as_str) {
                Some("on") => Some(true),
                Some("off") => Some(false),
                _ => return self.action_interact_validation_failure(
                    tool, started_at, Some("$.toggleState"),
                    "setToggleState requires toggleState on or off.",
                ),
            }
        } else {
            if args.contains_key("toggleState") {
                return self.action_interact_validation_failure(
                    tool, started_at, Some("$.toggleState"),
                    "toggleState is only accepted for setToggleState.",
                );
            }
            None
        };
        let mut scroll_percent = [None, None];
        for (index, field) in ["horizontalPercent", "verticalPercent"].iter().enumerate() {
            if let Some(value) = args.get(*field) {
                if action != "setScrollPercent" {
                    return self.action_interact_validation_failure(tool, started_at, Some(&format!("$.{field}")),
                        "Scroll percentages are only accepted for setScrollPercent.");
                }
                let Some(value) = value.as_f64().filter(|value| value.is_finite() && (0.0..=100.0).contains(value)) else {
                    return self.action_interact_validation_failure(tool, started_at, Some(&format!("$.{field}")),
                        "Scroll percentages must be finite JSON numbers from 0 through 100.");
                };
                scroll_percent[index] = Some(value);
            }
        }
        if action == "setScrollPercent" && scroll_percent.iter().all(Option::is_none) {
            return self.action_interact_validation_failure(tool, started_at, Some("$.horizontalPercent"),
                "setScrollPercent requires horizontalPercent or verticalPercent.");
        }
        let execution_mode = match args.get("executionMode") {
            None => "auto",
            Some(Value::String(raw)) => raw.trim(),
            Some(_) => {
                return self.action_interact_validation_failure(
                    tool,
                    started_at,
                    Some("$.executionMode"),
                    "Unsupported action.interact executionMode.",
                );
            }
        };
        if !matches!(execution_mode, "auto" | "background" | "semantic" | "intrusive") {
            return self.action_interact_validation_failure(
                tool,
                started_at,
                Some("$.executionMode"),
                "Unsupported action.interact executionMode.",
            );
        }
        let timeout_ms = match args.get("timeoutMs") {
            None => 800,
            Some(value) => {
                let Some(timeout_ms) = interaction_integer_value(value, 50..=5000) else {
                    return self.action_interact_validation_failure(
                        tool,
                        started_at,
                        Some("$.timeoutMs"),
                        "action.interact.timeoutMs must be an integer between 50 and 5000.",
                    );
                };
                timeout_ms as u64
            }
        };
        if let Some(hash_val) = args.get("windowHandleHash")
            && hash_val.as_str().map(str::trim).filter(|s| !s.is_empty()).is_none()
        {
            return self.action_interact_validation_failure(
                tool,
                started_at,
                Some("$.windowHandleHash"),
                "action.interact.windowHandleHash must be a non-empty string when provided.",
            );
        }
        let verify_visual = match args.get("verifyVisualChange") {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                return self.action_interact_validation_failure(
                    tool,
                    started_at,
                    Some("$.verifyVisualChange"),
                    "action.interact.verifyVisualChange must be a boolean.",
                );
            }
        };
        let verify_delay_ms = match parse_interact_integer_arg(args, "verifyDelayMs", 80, 20..=1000) {
            Ok(value) => value as u64,
            Err((path, message)) => {
                return self.action_interact_validation_failure(
                    tool,
                    started_at,
                    Some(path),
                    &message,
                );
            }
        };
        let verify_min_ratio = match args.get("verifyMinChangeRatio") {
            None => 0.001,
            Some(value) => {
                let Some(ratio) = value
                    .as_f64()
                    .filter(|ratio| ratio.is_finite() && (0.0001..=1.0).contains(ratio))
                else {
                    return self.action_interact_validation_failure(
                        tool,
                        started_at,
                        Some("$.verifyMinChangeRatio"),
                        "action.interact.verifyMinChangeRatio must be a number between 0.0001 and 1.0.",
                    );
                };
                ratio
            }
        };

        match args.get("targetId") {
            None => {}
            Some(Value::String(raw)) if !raw.trim().is_empty() => {
                if target.is_none() {
                    return self.missing_target_failure(tool, started_at, raw.trim());
                }
            }
            Some(_) => {
                return self.action_interact_validation_failure(
                    tool,
                    started_at,
                    Some("$.targetId"),
                    "action.interact.targetId must be a non-empty string.",
                );
            }
        }

        let target_route = target
            .and_then(|t| t.get("route"))
            .and_then(Value::as_str)
            .unwrap_or("");

        if action == "scrollIntoView"
            && (!matches!(execution_mode, "auto" | "semantic") || !matches!(target_route, "uia" | "dom"))
        {
            return self.action_interact_validation_failure(tool, started_at, Some("$.action"),
                "scrollIntoView requires a resolved UIA or DOM target and executionMode auto or semantic; no fallback is available.");
        }
        if action == "setToggleState"
            && (!matches!(execution_mode, "auto" | "semantic") || !matches!(target_route, "uia" | "dom"))
        {
            return self.action_interact_validation_failure(tool, started_at, Some("$.action"),
                "setToggleState requires a resolved UIA or native DOM checkbox target and executionMode auto or semantic; no fallback is available.");
        }
        if matches!(action, "expand" | "collapse")
            && (!matches!(execution_mode, "auto" | "semantic") || !matches!(target_route, "uia" | "dom"))
        {
            return self.action_interact_validation_failure(tool, started_at, Some("$.action"),
                "Expansion requires a resolved UIA or native DOM details target and executionMode auto or semantic; no fallback is available.");
        }
        if matches!(action, "setRangeValue" | "setScrollPercent")
            && (!matches!(execution_mode, "auto" | "semantic") || target_route != "uia")
        {
            return self.action_interact_validation_failure(
                tool, started_at, Some("$.action"),
                "This action requires a resolved UIA target and executionMode auto or semantic; no fallback is available.",
            );
        }

        if action == "setScrollPercent" && !target.is_some_and(|target|
            ["windowHandleHash", "runtimeIdHash"].iter().all(|key|
                target.get(*key).and_then(Value::as_str).is_some_and(|value| !value.trim().is_empty())))
        {
            return self.action_interact_validation_failure(tool, started_at, Some("$.targetId"),
                "setScrollPercent requires an already resolved window-scoped UIA runtime identity.");
        }

        // 1. Explicit intrusive mode: strictly gated by intrusive_action_preflight.
        if execution_mode == "intrusive" {
            let planned = match self.plan_intrusive_action(tool, started_at, action, args, (target, window_hash)) {
                Ok(planned) => planned,
                Err(invalid) => return invalid,
            };
            if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
                return blocked;
            }
            return self.action_interact_intrusive(tool, started_at, planned);
        }

        if matches!(action, "expand" | "collapse") && target_route == "dom" && let Some(t) = target {
            return match dom::dom_set_expansion(t, action == "expand", timeout_ms) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".into(), json!("dom"));
                    ev.insert("executionMode".into(), json!(execution_mode));
                    ev.insert("nativeRuntime".into(), json!("rust"));
                    copy_action_evidence(&payload, &mut ev);
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.interaction_provider_failure(tool, started_at, &err, "dom-script",
                    "Inspect the details element and page before retrying; do not automatically repeat a dispatched or unconfirmed state change."),
            };
        }

        if action == "setToggleState" && target_route == "dom"
            && let (Some(t), Some(on)) = (target, toggle_state) {
            return match dom::dom_set_toggle_state(t, on, timeout_ms) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".into(), json!("dom"));
                    ev.insert("executionMode".into(), json!(execution_mode));
                    ev.insert("nativeRuntime".into(), json!("rust"));
                    copy_action_evidence(&payload, &mut ev);
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.interaction_provider_failure(tool, started_at, &err, "dom-script",
                    "Inspect the checkbox and page before retrying; do not automatically repeat a dispatched or unconfirmed click."),
            };
        }

        // DOM scrolling is a semantic script, never CDP pointer/key input.
        if action == "scrollIntoView" && target_route == "dom" && let Some(t) = target {
            return match dom::dom_scroll_into_view(t, timeout_ms) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".into(), json!("dom"));
                    ev.insert("executionMode".into(), json!(execution_mode));
                    ev.insert("nativeRuntime".into(), json!("rust"));
                    copy_action_evidence(&payload, &mut ev);
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.interaction_provider_failure(tool, started_at, &err, "dom-script",
                    "Resolve the DOM target again and check its current state before retrying."),
            };
        }

        // 2. DOM / CDP route. A protocol acknowledgement is not an outcome assertion.
        if target_route == "dom"
            && let Some(t) = target
        {
            return match dom::dom_input_dispatch(t, action, args) {
                Ok(mut payload) => {
                    let dispatched = payload
                        .get("dispatched")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let verification_method = if dispatched { "cdp_ack_only" } else { "none" };
                    payload.insert("dispatched".to_string(), json!(dispatched));
                    payload.insert("verified".to_string(), json!(false));
                    payload.insert(
                        "verificationMethod".to_string(),
                        json!(verification_method),
                    );
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("dom"));
                    ev.insert("route".to_string(), json!("cdp-input"));
                    ev.insert("executionMode".to_string(), json!(execution_mode));
                    ev.insert("dispatched".to_string(), json!(dispatched));
                    ev.insert("verified".to_string(), json!(false));
                    ev.insert(
                        "verificationMethod".to_string(),
                        json!(verification_method),
                    );
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    copy_action_evidence(&payload, &mut ev);
                    success(tool, started_at, payload, ev)
                }
                Err(err) => {
                    let next_action = if err.code == "validation_failed" {
                        "Correct the invalid DOM interaction argument and retry; no CDP command was dispatched."
                    } else if err.payload.get("dispatched") == Some(&json!(false))
                        && (err.code == "stale_target" || err.payload.contains_key("domHitTestPhase"))
                    {
                        "No input was dispatched. Check target visibility and overlap, then resolve the DOM target again."
                    } else if err.payload.get("dispatched") == Some(&json!(false)) {
                        "Verify the DOM target and CDP endpoint before retrying; no input was dispatched."
                    } else {
                        "Inspect CDP state before retrying; the failed request may have partially executed."
                    };
                    self.interaction_provider_failure(tool, started_at, &err, "cdp-input", next_action)
                }
            };
        }

        // 3. Semantic UIA route when executionMode is "semantic" or "auto".
        if (execution_mode == "semantic" || execution_mode == "auto")
            && target_route == "uia"
            && let Some(t) = target
        {
            let semantic_res = match action {
                "scrollIntoView" => Some((uia_ops.scroll_into_view)(t, timeout_ms)),
                "setRangeValue" => range_value.map(|value| (uia_ops.set_range_value)(t, value, timeout_ms)),
                "setToggleState" => toggle_state.map(|on| (uia_ops.set_toggle_state)(t, on, timeout_ms)),
                "setScrollPercent" => Some((uia_ops.set_scroll_percent)(t, scroll_percent[0], scroll_percent[1], timeout_ms)),
                "expand" | "collapse" => Some((uia_ops.set_expansion)(t, action == "expand", timeout_ms)),
                "click" => match parse_interact_button(action, args) {
                    Ok(bg_input::MouseButton::Left) => Some((uia_ops.invoke)(t, timeout_ms)),
                    Ok(_) => None,
                    Err((path, message)) => return self.action_interact_validation_failure(
                        tool, started_at, Some(path), &message,
                    ),
                },
                "typeText" => {
                    let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                    if text.is_empty() {
                        return self.action_interact_validation_failure(
                            tool,
                            started_at,
                            Some("$.text"),
                            "action.interact(typeText) requires non-empty text.",
                        );
                    }
                    Some((uia_ops.set_value)(t, text, timeout_ms))
                }
                "scroll" => {
                    let dx = match parse_interact_integer_arg(
                        args,
                        "deltaX",
                        0,
                        i64::from(i32::MIN)..=i64::from(i32::MAX),
                    ) {
                        Ok(value) => value as i32,
                        Err((path, message)) => {
                            return self.action_interact_validation_failure(
                                tool,
                                started_at,
                                Some(path),
                                &message,
                            );
                        }
                    };
                    let dy = match parse_interact_integer_arg(
                        args,
                        "deltaY",
                        crate::providers::default_scroll_delta_y(args),
                        i64::from(i32::MIN)..=i64::from(i32::MAX),
                    ) {
                        Ok(value) => value as i32,
                        Err((path, message)) => {
                            return self.action_interact_validation_failure(
                                tool,
                                started_at,
                                Some(path),
                                &message,
                            );
                        }
                    };
                    if dx != 0 && dy != 0 {
                        return self.action_interact_validation_failure(
                            tool, started_at, Some("$.deltaY"),
                            "UIA semantic scroll supports one axis per call. Supply only deltaX or deltaY.",
                        );
                    }
                    if dx == 0 && dy == 0 {
                        let mut payload = JsonObject::new();
                        payload.insert("ok".to_string(), json!(true));
                        payload.insert("provider".to_string(), json!("windows-rust"));
                        payload.insert("mode".to_string(), json!("rust-uia"));
                        payload.insert("route".to_string(), json!("uia-semantic"));
                        payload.insert("action".to_string(), json!("scroll"));
                        payload.insert("dispatched".to_string(), json!(false));
                        payload.insert("dispatchStage".to_string(), json!("before_dispatch"));
                        payload.insert("dispatchPrimitiveAttempts".to_string(), json!(0));
                        payload.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(0));
                        payload.insert("partialDispatchPossible".to_string(), json!(false));
                        payload.insert("fallbackAttempted".to_string(), json!(false));
                        payload.insert("intrusiveFallbackRequired".to_string(), json!(false));
                        payload.insert("noOp".to_string(), json!(true));
                        payload.insert("noOpReason".to_string(), json!("zero_scroll_delta"));
                        payload.insert("deltaX".to_string(), json!(0));
                        payload.insert("deltaY".to_string(), json!(0));
                        payload.insert("timeoutMs".to_string(), json!(timeout_ms));
                        payload.insert("verified".to_string(), json!(false));
                        payload.insert("verificationMethod".to_string(), json!("none"));
                        payload.insert("visualChangeObserved".to_string(), Value::Null);
                        let mut ev = JsonObject::new();
                        ev.insert("provider".to_string(), json!("windows-rust"));
                        ev.insert("route".to_string(), json!("uia-semantic"));
                        ev.insert("executionMode".to_string(), json!(execution_mode));
                        ev.insert("timeoutMs".to_string(), json!(timeout_ms));
                        ev.insert("nativeRuntime".to_string(), json!("rust"));
                        copy_action_evidence(&payload, &mut ev);
                        return success(tool, started_at, payload, ev);
                    }
                    let dir = if dy > 0 {
                        "up"
                    } else if dy < 0 {
                        "down"
                    } else if dx < 0 {
                        "left"
                    } else {
                        "right"
                    };
                    let steps = 3;
                    let mut result = (uia_ops.scroll)(t, dir, steps, timeout_ms);
                    let payload = match &mut result {
                        Ok(data) => data,
                        Err(error) => &mut error.payload,
                    };
                    payload.entry("direction".to_string()).or_insert(json!(dir));
                    payload.entry("amount".to_string()).or_insert(json!(steps));
                    payload.insert("deltaX".to_string(), json!(dx));
                    payload.insert("deltaY".to_string(), json!(dy));
                    payload.insert("timeoutMs".to_string(), json!(timeout_ms));
                    Some(result)
                }
                _ => None,
            };
            if let Some(semantic_res) = semantic_res {
                return match semantic_res {
                    Ok(mut payload) => {
                        payload.insert("route".to_string(), json!("uia-semantic"));
                        payload.entry("dispatched".to_string()).or_insert(json!(true));
                        payload.entry("verified".to_string()).or_insert(json!(false));
                        payload.entry("verificationMethod".to_string()).or_insert(json!("uia_api_ack_only"));
                        payload.insert("intrusiveFallbackRequired".to_string(), json!(false));
                        payload.insert("timeoutMs".to_string(), json!(timeout_ms));
                        let mut ev = JsonObject::new();
                        ev.insert("provider".to_string(), json!("windows-rust"));
                        ev.insert("route".to_string(), json!("uia-semantic"));
                        ev.insert("executionMode".to_string(), json!(execution_mode));
                        ev.insert("timeoutMs".to_string(), json!(timeout_ms));
                        ev.insert("nativeRuntime".to_string(), json!("rust"));
                        for key in ["direction", "amount", "pattern"] {
                            if let Some(val) = payload.get(key) {
                                ev.insert(key.to_string(), val.clone());
                            }
                        }
                        copy_action_evidence(&payload, &mut ev);
                        success(tool, started_at, payload, ev)
                    }
                    Err(err) => self.interaction_provider_failure(
                        tool, started_at, &err, "uia-semantic",
                        "Inspect UIA state before retrying; no message or system-input fallback was attempted.",
                    ),
                };
            } else {
                let mut ev = JsonObject::new();
                mark_interaction_blocked(&mut ev);
                ev.insert("route".to_string(), json!("uia-semantic"));
                ev.insert("executionMode".to_string(), json!(execution_mode));
                ev.insert("degradedReason".to_string(), json!("semantic_action_unsupported"));
                if action == "click" {
                    ev.insert("button".to_string(), args["button"].clone());
                }
                ev.insert("backgroundSafe".to_string(), json!(true));
                ev.insert("intrusiveFallbackRequired".to_string(), json!(false));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                return failure(
                    tool,
                    started_at,
                    "provider_unavailable",
                    if action == "click" {
                        "Semantic UIA click supports only the default left button.".to_string()
                    } else {
                        format!("Semantic UIA route does not support action '{action}' on this target.")
                    },
                    "Select an application-specific route; use explicit background messages only for a compatible application and action.",
                    ev,
                    true,
                );
            }
        }

        if execution_mode == "semantic" || execution_mode == "auto" {
            let mut ev = JsonObject::new();
            mark_interaction_blocked(&mut ev);
            ev.insert("executionMode".to_string(), json!(execution_mode));
            ev.insert("degradedReason".to_string(), json!("semantic_route_unavailable"));
            ev.insert("backgroundSafe".to_string(), json!(true));
            ev.insert("intrusiveFallbackRequired".to_string(), json!(false));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                "provider_unavailable",
                "No supported semantic route was selected; background messages require explicit executionMode='background'.",
                "Resolve a UIA/DOM target or select a tested application-specific background route.",
                ev,
                true,
            );
        }

        // 4. Explicit background Win32 message route for compatible applications.
        let Some(window_hash) = window_hash else {
            return self.action_interact_validation_failure(
                tool,
                started_at,
                Some("$.windowHandleHash"),
                "action.interact requires windowHandleHash or a targetId with windowHandleHash/DOM route.",
            );
        };

        #[cfg(windows)]
        {
            let prepared = match BackgroundAction::parse(action, args, target) {
                Ok(prepared) => prepared,
                Err((path, message)) => {
                    return self.action_interact_validation_failure(
                        tool,
                        started_at,
                        Some(path),
                        &message,
                    );
                }
            };
            let scroll_deltas = match &prepared {
                BackgroundAction::Scroll(_, _, dx, dy) => Some((*dx, *dy)),
                _ => None,
            };
            let mut result = (|| {
                let coord_space = match args.get("coordSpace") {
                    None => bg_input::CoordSpace::Screen,
                    Some(Value::String(raw)) => match raw.trim().to_ascii_lowercase().as_str() {
                        "screen" => bg_input::CoordSpace::Screen,
                        "client" => bg_input::CoordSpace::Client,
                        _ => {
                            return self.action_interact_validation_failure(
                                tool,
                                started_at,
                                Some("$.coordSpace"),
                                "action.interact.coordSpace must be screen or client.",
                            );
                        }
                    },
                    Some(_) => {
                        return self.action_interact_validation_failure(
                            tool,
                            started_at,
                            Some("$.coordSpace"),
                            "action.interact.coordSpace must be screen or client.",
                        );
                    }
                };
                if let Err(mut err) = prepared.validate_before_wake(coord_space) {
                    screenshot::mark_capture_not_attempted(&mut err.payload);
                    return self.interaction_provider_failure(
                        tool, started_at, &err, "win32-bg-message",
                        "Use Win32 wheel deltas and screen coordinates in the signed 16-bit range or select a semantic route.",
                    );
                }
                let no_op = prepared.is_no_op();
                let minimized_strategy = match args.get("minimizedStrategy") {
                    None => "report_only",
                    Some(Value::String(raw)) => match raw.trim() {
                        "report_only" => "report_only",
                        "background_wake" => "background_wake",
                        _ => {
                            return self.action_interact_validation_failure(
                                tool,
                                started_at,
                                Some("$.minimizedStrategy"),
                                "action.interact.minimizedStrategy must be report_only or background_wake.",
                            );
                        }
                    },
                    Some(_) => {
                        return self.action_interact_validation_failure(
                            tool,
                            started_at,
                            Some("$.minimizedStrategy"),
                            "action.interact.minimizedStrategy must be report_only or background_wake.",
                        );
                    }
                };

                let mut wake_target = None;
                if !no_op && window::is_window_minimized(window_hash) == Some(true) {
                    if minimized_strategy != "background_wake" {
                        return minimized_action_blocked(tool, started_at, minimized_strategy);
                    }
                    let Some((target, outcome)) = window::wake_interaction_target(window_hash) else {
                        return minimized_action_blocked(tool, started_at, minimized_strategy);
                    };
                    let wake = wake_outcome.insert(outcome);
                    if !wake.safe_to_continue() || target.is_none() {
                        return minimized_action_blocked(tool, started_at, minimized_strategy);
                    }
                    wake_target = target;
                }

                let minimized_after_wake = wake_target.and_then(|_| window::is_window_minimized(window_hash));
                let visual_target = || window::visual_target_by_hash(window_hash);
                let capture = |target| screenshot::capture_interaction_frame(window_hash, target);
                let (top, baseline_frame) = match interaction_preflight(
                    wake_target, verify_visual && !no_op, visual_target, capture, minimized_after_wake,
                ) {
                    Ok(preflight) => preflight,
                    Err(mut err) => {
                        err.payload.insert("minimizedStrategy".into(), json!(minimized_strategy));
                        return self.interaction_provider_failure(
                            tool, started_at, &err, "none",
                            "Check window state and resolve the target again. No message was sent.",
                        );
                    }
                };
                let bg_result = prepared.dispatch(top, window_hash, coord_space);

                match bg_result {
                    Ok(mut payload) => {
                        let mut verification_method = "none";
                        let dispatched = payload.get("dispatched") == Some(&json!(true));
                        if dispatched && let Some((owner, baseline)) = baseline_frame {
                            let visual_observation = match baseline {
                                Err(err) => failed_visual_observation("before", &err),
                                Ok(baseline) => {
                                    std::thread::sleep(std::time::Duration::from_millis(verify_delay_ms));
                                    observe_interaction_after(&baseline, owner, visual_target, capture, verify_min_ratio)
                                }
                            };
                            verification_method = "frame-diff-observation";
                            payload.insert("captureReliable".to_string(), visual_observation["captureReliable"].clone());
                            payload.insert("visualChangeObserved".to_string(), visual_observation["visualChangeObserved"].clone());
                            if visual_observation.get("status").and_then(Value::as_str) == Some("unavailable") {
                                payload.insert("degradedReason".to_string(), json!("visual_observation_unavailable"));
                            }
                            payload.insert("verification".to_string(), json!(visual_observation));
                        } else if verify_visual && !dispatched {
                            payload.insert("verification".to_string(), json!({
                                "method": "frame-diff-observation", "status": "not_performed",
                                "observationCompleted": false, "verified": false, "visualChangeObserved": null,
                                "reason": "action_not_dispatched"
                            }));
                        }

                        payload.insert("verified".to_string(), json!(false));
                        payload.insert("verificationMethod".to_string(), json!(verification_method));
                        if dispatched {
                            payload.entry("degradedReason".to_string()).or_insert(json!("background_message_acceptance_unverified"));
                        }

                        let mut ev = JsonObject::new();
                        ev.insert("provider".to_string(), json!("windows-rust"));
                        ev.insert("executionMode".to_string(), json!(execution_mode));
                        ev.insert("nativeRuntime".to_string(), json!("rust"));
                        copy_action_evidence(&payload, &mut ev);
                        for key in [
                            "captureReliable",
                            "verification",
                        ] {
                            if let Some(v) = payload.get(key) {
                                ev.insert(key.to_string(), v.clone());
                            }
                        }
                        success(tool, started_at, payload, ev)
                    }
                    Err(err) => {
                        let mut result = self.interaction_provider_failure(
                            tool, started_at, &err, "win32-bg-message",
                            "No message was queued. Inspect the target or use an application-specific API if this route is incompatible.",
                        );
                        if let Some((_, baseline)) = baseline_frame
                            && let Some(evidence) = result.get_mut("evidence").and_then(Value::as_object_mut)
                        {
                            let verification = match baseline {
                                Err(err) => failed_visual_observation("before", &err),
                                Ok(baseline) => skipped_visual_observation(
                                    &baseline, err.payload.get("dispatched").and_then(Value::as_bool),
                                ),
                            };
                            evidence.insert("verification".to_string(), json!(verification));
                        }
                        result
                    },
                }
            })();
            if let Some((dx, dy)) = scroll_deltas {
                for key in ["data", "evidence"] {
                    if let Some(payload) = result.get_mut(key).and_then(Value::as_object_mut) {
                        payload.insert("deltaX".into(), json!(dx));
                        payload.insert("deltaY".into(), json!(dy));
                    }
                }
            }
            result
        }

        #[cfg(not(windows))]
        {
            let _ = (action, window_hash, wake_outcome);
            let mut ev = JsonObject::new();
            mark_interaction_blocked(&mut ev);
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            failure(
                tool,
                started_at,
                "provider_unavailable",
                "Background Win32 interaction is only available on Windows.",
                "Run this tool on Windows.",
                ev,
                false,
            )
        }
    }

    fn interaction_provider_failure(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        err: &crate::providers::ProviderError,
        route: &str,
        next_action: &str,
    ) -> JsonObject {
        let mut err = err.clone();
        err.payload.entry("route".to_string()).or_insert(json!(route));
        err.payload.entry("degradedReason".to_string()).or_insert(json!("provider_action_failed"));
        err.payload.entry("dispatched".to_string()).or_insert(Value::Null);
        err.payload.entry("partialDispatchPossible".to_string()).or_insert(json!(true));
        err.payload.insert("verified".to_string(), json!(false));
        err.payload.insert("fallbackAttempted".to_string(), json!(false));
        self.windows_provider_failure(tool, started_at, &err, next_action)
    }

    fn action_interact_validation_failure(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        input_path: Option<&str>,
        message: &str,
    ) -> JsonObject {
        let mut result = self.validation_failure(tool, started_at, message);
        if let Some(evidence) = result.get_mut("evidence").and_then(Value::as_object_mut) {
            if let Some(path) = input_path {
                evidence.insert("inputPath".to_string(), json!(path));
            }
            mark_interaction_blocked(evidence);
        }
        result
    }

    fn legacy_action_validation_failure(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        input_path: &'static str,
        message: &str,
    ) -> JsonObject {
        let mut result = self.validation_failure(tool, started_at, message);
        if let Some(evidence) = result.get_mut("evidence").and_then(Value::as_object_mut) {
            evidence.insert("inputPath".to_string(), json!(input_path));
            mark_action_blocked_before_dispatch(evidence);
        }
        result
    }

    fn plan_intrusive_action<'a>(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        action: &str,
        args: &'a JsonObject,
        (target, window_hash): (Option<&JsonObject>, Option<&'a str>),
    ) -> Result<IntrusiveAction<'a>, JsonObject> {
        match action {
            "click" => {
                // The system click provider only emits a left click at a screen point.
                if !matches!(parse_interact_button(action, args), Ok(bg_input::MouseButton::Left)) {
                    return Err(self.action_interact_validation_failure(
                        tool,
                        started_at,
                        Some("$.button"),
                        "Intrusive click supports only the left mouse button.",
                    ));
                }
                if let Some(space) = args.get("coordSpace")
                    && !space.as_str().is_some_and(|s| s.trim().eq_ignore_ascii_case("screen"))
                {
                    return Err(self.action_interact_validation_failure(
                        tool,
                        started_at,
                        Some("$.coordSpace"),
                        "Intrusive click requires screen coordinates, not client coordinates.",
                    ));
                }
                if !args.contains_key("x") && !args.contains_key("y")
                    && target.and_then(|t| t.get("route")).and_then(Value::as_str) == Some("dom")
                {
                    return Err(self.action_interact_validation_failure(
                        tool,
                        started_at,
                        Some("$.x"),
                        "DOM bounds are viewport-relative. Provide explicit screen x and y for intrusive click.",
                    ));
                }
                let Some((x, y)) = extract_point_from_args_or_target(args, target) else {
                    let path = if args.contains_key("x") || args.contains_key("y") {
                        let i32_range = i64::from(i32::MIN)..=i64::from(i32::MAX);
                        if args
                            .get("x")
                            .and_then(|v| interaction_integer_value(v, i32_range))
                            .is_some()
                        {
                            "$.y"
                        } else {
                            "$.x"
                        }
                    } else {
                        "$.x"
                    };
                    return Err(self.action_interact_validation_failure(
                        tool,
                        started_at,
                        Some(path),
                        "Intrusive click requires i32 x/y or non-empty target bounds.",
                    ));
                };
                Ok(IntrusiveAction::Click(x, y, window_hash))
            }
            "typeText" | "pressKey" | "hotkey" if target.is_some() => {
                let mut result = self.action_interact_validation_failure(
                    tool, started_at, Some("$.targetId"),
                    "Intrusive keyboard input cannot address a targetId. Use a supported semantic action for the element.",
                );
                if let Some(ev) = result.get_mut("evidence").and_then(Value::as_object_mut) {
                    ev.insert("keyboardInput".into(), json!(false));
                }
                Err(result)
            }
            "typeText" | "pressKey" => {
                let command = if action == "typeText" {
                    let Some(text) = args.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                        return Err(self.action_interact_validation_failure(
                            tool, started_at, Some("$.text"), "Intrusive typeText requires non-empty text.",
                        ));
                    };
                    input::KeyboardAction::Type(text)
                } else {
                    let Some(key) = args.get("key").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
                        return Err(self.action_interact_validation_failure(
                            tool, started_at, Some("$.key"), "Intrusive pressKey requires non-empty key.",
                        ));
                    };
                    input::KeyboardAction::Key(key)
                };
                Ok(IntrusiveAction::Keyboard(command, window_hash))
            }
            "hotkey" => {
                let path = if args.contains_key("keys") { "$.keys" } else { "$.combo" };
                let keys = if args.contains_key("keys") && args.contains_key("combo") {
                    Err("Intrusive hotkey requires either keys or combo, not both.".to_string())
                } else {
                    extract_hotkey_args(args)
                };
                let chord = keys.and_then(|keys| input::validate_hotkey(&keys)).map_err(|message|
                    self.action_interact_validation_failure(tool, started_at, Some(path), &message))?;
                Ok(IntrusiveAction::Keyboard(input::KeyboardAction::Hotkey(chord), window_hash))
            }
            other => Err(self.action_interact_validation_failure(
                tool, started_at, Some("$.action"),
                &format!("Intrusive executionMode currently supports click, typeText, pressKey, and hotkey (got '{other}')."),
            )),
        }
    }

    fn action_interact_intrusive(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        action: IntrusiveAction<'_>,
    ) -> JsonObject {
        let (result, next_action) = match action {
            IntrusiveAction::Click(x, y, Some(hash)) => (
                input::pointer_click_bound(x, y, hash),
                "Check that the requested window is visible at the screen point before continuing.",
            ),
            IntrusiveAction::Click(x, y, None) => (input::pointer_click(x, y), "Retry with visible screen coordinates."),
            IntrusiveAction::Keyboard(command, expected_window) => (
                input::keyboard_input(command, expected_window),
                "Review the keyboard request and check the foreground window and focused control before continuing.",
            ),
        };
        match result {
            Ok(mut payload) => {
                payload.insert("backgroundSafe".to_string(), json!(false));
                payload.insert("intrusiveFallbackRequired".to_string(), json!(false));
                let evidence = self.intrusive_action_evidence(&payload);
                success(tool, started_at, payload, evidence)
            }
            Err(err) => self.windows_provider_failure(tool, started_at, &err, next_action),
        }
    }
}

pub(super) fn mark_interaction_blocked(evidence: &mut JsonObject) {
    mark_action_blocked_before_dispatch(evidence);
    screenshot::mark_capture_not_attempted(evidence);
}

pub(super) fn mark_action_blocked_before_dispatch(evidence: &mut JsonObject) {
    evidence.insert("route".to_string(), json!("none"));
    evidence.insert("dispatched".to_string(), json!(false));
    evidence.insert("dispatchStage".to_string(), json!("before_dispatch"));
    evidence.insert("dispatchPrimitiveAttempts".to_string(), json!(0));
    evidence.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(0));
    evidence.insert("partialDispatchPossible".to_string(), json!(false));
    evidence.insert("fallbackAttempted".to_string(), json!(false));
    evidence.insert("verified".to_string(), json!(false));
    evidence.insert("visualChangeObserved".to_string(), Value::Null);
}

#[cfg(windows)]
fn minimized_action_blocked(tool: &ToolDefinition, started_at: i64, strategy: &str) -> JsonObject {
    let mut evidence = JsonObject::new();
    mark_interaction_blocked(&mut evidence);
    let (reason, message, next_action) = if strategy == "background_wake" {
        evidence.insert("backgroundSafe".to_string(), json!(false));
        (
            "minimized_wake_failed",
            "Background wake could not confirm target identity, restoration, bottom placement and unchanged foreground and cursor samples.",
            "Verify window state or use an application-specific API or isolated session.",
        )
    } else {
        (
            "minimized_no_frame",
            "Target window is minimized; background action blocked under minimizedStrategy=report_only.",
            "Use minimizedStrategy='background_wake' only if restoring the window is acceptable.",
        )
    };
    evidence.insert("minimizedStrategy".to_string(), json!(strategy));
    evidence.insert("degradedReason".to_string(), json!(reason));
    evidence.insert("intrusiveFallbackRequired".to_string(), json!(false));
    evidence.insert("nativeRuntime".to_string(), json!("rust"));
    failure(tool, started_at, "provider_unavailable", message, next_action, evidence, true)
}

fn finish_legacy_action_observation(
    mut result: JsonObject,
    before: window::SessionSnapshot,
    after: window::SessionSnapshot,
    minimized_before: Option<bool>,
    minimized_after: Option<bool>,
) -> JsonObject {
    let source = result.get("data").and_then(Value::as_object).cloned();
    if let Some(source) = source
        && let Some(evidence) = result.get_mut("evidence").and_then(Value::as_object_mut)
    {
        copy_action_evidence(&source, evidence);
    }
    let observation = after.observation_since(before);
    // Provider failures already carry precise dispatch progress. A router failure
    // without provider evidence occurs before any action primitive.
    for key in ["data", "evidence"] {
        if let Some(payload) = result.get_mut(key).and_then(Value::as_object_mut) {
            payload.entry("route".to_string()).or_insert(json!("none"));
            payload.entry("dispatched".to_string()).or_insert(json!(false));
            payload.entry("dispatchStage".to_string()).or_insert(json!("before_dispatch"));
            payload.entry("partialDispatchPossible".to_string()).or_insert(json!(false));
            payload.entry("verified".to_string()).or_insert(json!(false));
            payload.entry("visualChangeObserved".to_string()).or_insert(Value::Null);
            payload.entry("fallbackAttempted".to_string()).or_insert(json!(false));
            retain_provider_observation(payload, observation, minimized_before, minimized_after);
            attach_session(payload, before, after, minimized_before, minimized_after);
        }
    }
    result
}

fn extract_point_from_args_or_target(
    args: &JsonObject,
    target: Option<&JsonObject>,
) -> Option<(i32, i32)> {
    if args.contains_key("x") || args.contains_key("y") {
        return Some((
            interaction_integer_value(args.get("x")?, i64::from(i32::MIN)..=i64::from(i32::MAX))? as i32,
            interaction_integer_value(args.get("y")?, i64::from(i32::MIN)..=i64::from(i32::MAX))? as i32,
        ));
    }
    if let Some(bounds) = target
        .and_then(|t| t.get("bounds"))
        .and_then(Value::as_object)
    {
        let left = interaction_integer_value(bounds.get("left")?, i64::MIN..=i64::MAX)?;
        let top = interaction_integer_value(bounds.get("top")?, i64::MIN..=i64::MAX)?;
        let width = interaction_integer_value(bounds.get("width")?, 0..=i64::MAX)?;
        let height = interaction_integer_value(bounds.get("height")?, 0..=i64::MAX)?;
        let is_point_target =
            target.and_then(|t| t.get("kind")).and_then(Value::as_str) == Some("point");
        if !is_point_target && (width <= 0 || height <= 0) {
            return None;
        }
        return Some((
            i32::try_from(left.checked_add(width / 2)?).ok()?,
            i32::try_from(top.checked_add(height / 2)?).ok()?,
        ));
    }
    None
}

fn interaction_integer_value(value: &Value, range: std::ops::RangeInclusive<i64>) -> Option<i64> {
    crate::plan::integral_json_i64(value, range)
}

fn parse_legacy_target_id<'a>(
    args: &'a JsonObject,
    tool_name: &str,
) -> Result<&'a str, (&'static str, String)> {
    match args.get("targetId") {
        Some(Value::String(raw)) if !raw.trim().is_empty() => Ok(raw.trim()),
        _ => Err((
            "$.targetId",
            format!("{tool_name}.targetId must be a non-empty string."),
        )),
    }
}

fn parse_legacy_timeout_ms(
    args: &JsonObject,
    tool_name: &str,
) -> Result<u64, (&'static str, String)> {
    let Some(value) = args.get("timeoutMs") else {
        return Ok(800);
    };
    interaction_integer_value(value, 50..=5000)
        .map(|ms| ms as u64)
        .ok_or_else(|| {
            (
                "$.timeoutMs",
                format!("{tool_name}.timeoutMs must be an integer between 50 and 5000."),
            )
        })
}

type UiaInvokeFn<'a> = &'a dyn Fn(&JsonObject, u64) -> Result<JsonObject, ProviderError>;
type UiaSetValueFn<'a> = &'a dyn Fn(&JsonObject, &str, u64) -> Result<JsonObject, ProviderError>;
type UiaSetRangeValueFn<'a> = &'a dyn Fn(&JsonObject, f64, u64) -> Result<JsonObject, ProviderError>;
type UiaSetScrollPercentFn<'a> = &'a dyn Fn(&JsonObject, Option<f64>, Option<f64>, u64) -> Result<JsonObject, ProviderError>;
type UiaSelectFn<'a> = &'a dyn Fn(&JsonObject, &str, u64) -> Result<JsonObject, ProviderError>;
type UiaScrollFn<'a> =
    &'a dyn Fn(&JsonObject, &str, usize, u64) -> Result<JsonObject, ProviderError>;

struct LegacySemanticUiaOps<'a> {
    invoke: UiaInvokeFn<'a>,
    scroll: UiaScrollFn<'a>,
    set_value: UiaSetValueFn<'a>,
    select: UiaSelectFn<'a>,
}

impl LegacySemanticUiaOps<'static> {
    fn live() -> Self {
        Self {
            invoke: &uia::uia_invoke,
            scroll: &uia::uia_scroll,
            set_value: &uia::uia_set_value,
            select: &uia::uia_select,
        }
    }
}

struct UiaSemanticOps<'a> {
    invoke: UiaInvokeFn<'a>,
    set_expansion: &'a dyn Fn(&JsonObject, bool, u64) -> Result<JsonObject, ProviderError>,
    set_toggle_state: &'a dyn Fn(&JsonObject, bool, u64) -> Result<JsonObject, ProviderError>,
    set_range_value: UiaSetRangeValueFn<'a>,
    set_scroll_percent: UiaSetScrollPercentFn<'a>,
    set_value: UiaSetValueFn<'a>,
    scroll: UiaScrollFn<'a>,
    scroll_into_view: UiaInvokeFn<'a>,
}

impl UiaSemanticOps<'static> {
    fn live() -> Self {
        Self {
            invoke: &uia::uia_invoke,
            set_expansion: &uia::uia_set_expansion,
            set_toggle_state: &uia::uia_set_toggle_state,
            set_range_value: &uia::uia_set_range_value,
            set_scroll_percent: &uia::uia_set_scroll_percent,
            set_value: &uia::uia_set_value,
            scroll: &uia::uia_scroll,
            scroll_into_view: &uia::uia_scroll_into_view,
        }
    }
}

fn interact_field_path(name: &str) -> &'static str {
    match name {
        "x" => "$.x",
        "y" => "$.y",
        "toX" => "$.toX",
        "toY" => "$.toY",
        "button" => "$.button",
        "durationMs" => "$.durationMs",
        "steps" => "$.steps",
        "deltaX" => "$.deltaX",
        "deltaY" => "$.deltaY",
        "verifyDelayMs" => "$.verifyDelayMs",
        _ => "$",
    }
}

fn parse_interact_button(action: &str, args: &JsonObject) -> Result<bg_input::MouseButton, (&'static str, String)> {
    use bg_input::MouseButton;
    match args.get("button") {
        None if action == "rightClick" => Ok(MouseButton::Right),
        None => Ok(MouseButton::Left),
        Some(value) => match value.as_str().map(|raw| raw.trim().to_ascii_lowercase()).as_deref() {
            Some("left") => Ok(MouseButton::Left),
            Some("right") => Ok(MouseButton::Right),
            Some("middle") => Ok(MouseButton::Middle),
            _ => Err(("$.button", "action.interact.button must be left, right, or middle.".to_string())),
        },
    }
}

fn parse_interact_integer_arg(
    args: &JsonObject,
    name: &str,
    default: i64,
    range: std::ops::RangeInclusive<i64>,
) -> Result<i64, (&'static str, String)> {
    let Some(value) = args.get(name) else {
        return Ok(default);
    };
    interaction_integer_value(value, range.clone()).ok_or_else(|| {
        (
            interact_field_path(name),
            format!(
                "action.interact.{name} must be an integer between {} and {}.",
                range.start(),
                range.end()
            ),
        )
    })
}

fn extract_hotkey_args(args: &JsonObject) -> Result<Vec<String>, String> {
    if let Some(value) = args.get("keys") {
        let invalid = || "action.interact(hotkey).keys must be an array of non-empty strings.".to_string();
        let arr = value.as_array().ok_or_else(invalid)?;
        return arr
            .iter()
            .map(|value| value.as_str().map(str::trim).filter(|key| !key.is_empty())
                .map(str::to_string).ok_or_else(invalid))
            .collect();
    }
    if let Some(combo) = args.get("combo").and_then(Value::as_str) {
        return Ok(bg_input::parse_hotkey_combo(combo));
    }
    Ok(Vec::new())
}

#[cfg(windows)]
enum BackgroundAction<'a> {
    Click(i32, i32, bg_input::MouseButton, bool),
    LongPress(i32, i32, bg_input::MouseButton, u64),
    Hover(i32, i32),
    Drag((i32, i32), (i32, i32), bg_input::MouseButton, u64, usize),
    Scroll(i32, i32, i32, i32),
    TypeText(&'a str),
    PressKey(&'a str, u64),
    Hotkey(Vec<String>),
}

#[cfg(windows)]
impl<'a> BackgroundAction<'a> {
    fn is_no_op(&self) -> bool {
        matches!(self, Self::Scroll(_, _, 0, 0))
    }

    fn validate_before_wake(&self, space: bg_input::CoordSpace) -> Result<(), crate::providers::ProviderError> {
        if let Self::Scroll(x, y, dx, dy) = self {
            bg_input::checked_wheel_deltas(*dx, *dy)?;
            // Client points need a current window for conversion to screen coordinates.
            if space == bg_input::CoordSpace::Screen && !self.is_no_op() {
                bg_input::checked_message_lparam(*x, *y, space)?;
            }
        }
        Ok(())
    }

    /// Prepare inputs before any wake or dispatch changes the target window.
    fn parse(
        action: &str,
        args: &'a JsonObject,
        target: Option<&JsonObject>,
    ) -> Result<Self, (&'static str, String)> {
        let point = || {
            if !args.contains_key("x") && !args.contains_key("y")
                && matches!(target.and_then(|t| t.get("route")).and_then(Value::as_str),
                    Some("uia" | "ocr" | "image-template"))
                && args.get("coordSpace").and_then(Value::as_str)
                    .is_some_and(|space| space.trim().eq_ignore_ascii_case("client"))
            {
                return Err(("$.coordSpace",
                    "Resolved bounds are in screen pixels. Use screen coordinates or provide explicit client x and y.".to_string()));
            }
            extract_point_from_args_or_target(args, target).ok_or_else(|| {
                let path = if args.contains_key("x") || args.contains_key("y") {
                    let i32_range = i64::from(i32::MIN)..=i64::from(i32::MAX);
                    if args
                        .get("x")
                        .and_then(|v| interaction_integer_value(v, i32_range))
                        .is_some()
                    {
                        "$.y"
                    } else {
                        "$.x"
                    }
                } else {
                    "$.x"
                };
                (
                    path,
                    format!("action.interact({action}) requires i32 x/y or non-empty target bounds."),
                )
            })
        };
        let button = parse_interact_button(action, args)?;
        let duration = |default| parse_interact_integer_arg(args, "durationMs", default, 0..=10000)
            .map(|value| value as u64);
        match action {
            "click" | "rightClick" | "doubleClick" => {
                let (x, y) = point()?;
                Ok(Self::Click(x, y, button, action == "doubleClick"))
            }
            "longPress" => {
                let (x, y) = point()?;
                Ok(Self::LongPress(x, y, button, duration(500)?))
            }
            "hover" => {
                let (x, y) = point()?;
                Ok(Self::Hover(x, y))
            }
            "drag" => {
                let start = point()?;
                let i32_range = i64::from(i32::MIN)..=i64::from(i32::MAX);
                let to_x = args
                    .get("toX")
                    .and_then(|value| interaction_integer_value(value, i32_range.clone()))
                    .ok_or_else(|| {
                        (
                            "$.toX",
                            "action.interact(drag) requires i32 toX and toY.".to_string(),
                        )
                    })?;
                let to_y = args
                    .get("toY")
                    .and_then(|value| interaction_integer_value(value, i32_range))
                    .ok_or_else(|| {
                        (
                            "$.toY",
                            "action.interact(drag) requires i32 toX and toY.".to_string(),
                        )
                    })?;
                let steps = parse_interact_integer_arg(args, "steps", 10, 1..=200)? as usize;
                Ok(Self::Drag(start, (to_x as i32, to_y as i32), button, duration(150)?, steps))
            }
            "scroll" => {
                let (x, y) = point()?;
                let dx = parse_interact_integer_arg(args, "deltaX", 0, i64::from(i32::MIN)..=i64::from(i32::MAX))? as i32;
                let dy = parse_interact_integer_arg(
                    args, "deltaY", crate::providers::default_scroll_delta_y(args),
                    i64::from(i32::MIN)..=i64::from(i32::MAX),
                )? as i32;
                Ok(Self::Scroll(x, y, dx, dy))
            }
            "typeText" => {
                let text = args.get("text").and_then(Value::as_str).filter(|text| !text.is_empty())
                    .ok_or_else(|| ("$.text", "action.interact(typeText) requires non-empty text.".to_string()))?;
                Ok(Self::TypeText(text))
            }
            "pressKey" => {
                let key = args.get("key").and_then(Value::as_str).map(str::trim)
                    .filter(|key| bg_input::parse_virtual_key(key).is_some())
                    .ok_or_else(|| ("$.key", "action.interact(pressKey) requires a supported key.".to_string()))?;
                Ok(Self::PressKey(key, duration(0)?))
            }
            "hotkey" => {
                let hotkey_path = if args.contains_key("keys") { "$.keys" } else { "$.combo" };
                let keys = extract_hotkey_args(args).map_err(|msg| (hotkey_path, msg))?;
                if keys.is_empty() || keys.iter().any(|key| bg_input::parse_virtual_key(key).is_none()) {
                    return Err((
                        hotkey_path,
                        "action.interact(hotkey) requires supported keys or a combo string.".to_string(),
                    ));
                }
                Ok(Self::Hotkey(keys))
            }
            _ => Err(("$.action", format!("Unsupported action.interact action: {action}"))),
        }
    }

    fn dispatch(
        self, top: Option<VisualTarget>, hash: &str, space: bg_input::CoordSpace,
    ) -> Result<JsonObject, ProviderError> {
        // Keep provider lookup and its diagnostics for requests without a wake or visual baseline.
        macro_rules! dispatch {
            ($lookup:ident, $bound:ident, $($arg:expr),+) => {
                match top {
                    Some(owner) => bg_input::$bound(owner, hash, $($arg),+),
                    None => bg_input::$lookup(hash, $($arg),+),
                }
            };
        }
        let planned_button = match &self {
            Self::Click(_, _, button, _) | Self::LongPress(_, _, button, _)
            | Self::Drag(_, _, button, _, _) => Some(button.as_str()),
            _ => None,
        };
        let mut result = match self {
            Self::Click(x, y, button, false) => dispatch!(bg_click, bg_click_bound, x, y, space, button),
            Self::Click(x, y, button, true) => dispatch!(bg_double_click, bg_double_click_bound, x, y, space, button),
            Self::LongPress(x, y, button, ms) => dispatch!(bg_long_press, bg_long_press_bound, x, y, space, button, ms),
            Self::Hover(x, y) => dispatch!(bg_hover, bg_hover_bound, x, y, space),
            Self::Drag((x, y), (tx, ty), button, ms, steps) => dispatch!(bg_drag, bg_drag_bound, x, y, tx, ty, space, button, ms, steps),
            Self::Scroll(x, y, dx, dy) => dispatch!(bg_scroll, bg_scroll_bound, x, y, space, dx, dy),
            Self::TypeText(text) => dispatch!(bg_type_text, bg_type_text_bound, text),
            Self::PressKey(key, ms) => dispatch!(bg_press_key, bg_press_key_bound, key, ms),
            Self::Hotkey(keys) => dispatch!(bg_hotkey, bg_hotkey_bound, &keys),
        };
        if let (Err(error), Some(button)) = (&mut result, planned_button) {
            error.payload.insert("button".to_string(), json!(button));
        }
        result
    }
}

fn interaction_window_hash(source: &JsonObject) -> Option<&str> {
    source.get("windowHandleHash").and_then(Value::as_str).map(str::trim).filter(|hash| !hash.is_empty())
}

fn attach_interaction_window_state(
    payload: &mut JsonObject, before: Option<bool>, after: Option<bool>, wake: Option<&window::BackgroundWakeOutcome>,
) {
    let top_identity_lost = |receipt: &JsonObject| {
        receipt.get("targetIdentityScope").and_then(Value::as_str) == Some("top_level_thread_process")
            && receipt.get("targetIdentityMatched") == Some(&Value::Bool(false))
    };
    let identity_lost = payload.get("visualTargetIdentityMatched")
        .or_else(|| payload.get("verification")?.get("visualTargetIdentityMatched"))
        .is_some_and(|value| value.as_bool() != Some(true))
        || top_identity_lost(payload)
        || payload.get("cleanupErrors").and_then(Value::as_array).is_some_and(|errors| {
            errors.iter().filter_map(Value::as_object).any(top_identity_lost)
        });
    let after = after.filter(|_| !identity_lost);
    if identity_lost {
        payload.insert("backgroundSafe".to_string(), json!(false));
    }
    let after = if let Some(wake) = wake {
        wake.attach(payload);
        wake.trusted_final_sample(after)
    } else {
        payload.insert("minimizedWakeAttempted".to_string(), json!(false));
        payload.insert("minimizedWakeApplied".to_string(), json!(false));
        payload.insert("wokeFromMinimized".to_string(), json!(before.zip(after).map(|(a, b)| a && !b)));
        after
    };
    // A recorded wake can be followed by another minimize or a lost final sample.
    payload.insert("windowMinimizedBefore".to_string(), json!(before));
    payload.insert("windowMinimizedAfter".to_string(), json!(after));
    payload.insert("windowStateChanged".to_string(), json!(before.zip(after).map(|(a, b)| a != b)));
}

fn attach_interaction_session(payload: &mut JsonObject, observation: window::SessionObservation, intrusive: bool) {
    let route_safe = !intrusive && payload.get("backgroundSafe").and_then(Value::as_bool).unwrap_or(true)
        && visual_capture_samples_safe(payload);
    observation.attach(payload, route_safe);
}

fn visual_capture_samples_safe(payload: &JsonObject) -> bool {
    let Some(check) = payload.get("verification") else { return true };
    if check.get("method").and_then(Value::as_str) != Some("frame-diff-observation") {
        return true;
    }
    // A skipped check has no samples unless a baseline was already taken.
    [check.get("beforeCapture"), check.get("afterCapture"), check.pointer("/error/evidence")]
        .into_iter().flatten().all(|sample| sample.get("backgroundSafe").and_then(Value::as_bool) == Some(true))
}

#[cfg(windows)]
use window::VisualTarget;

#[cfg(windows)]
type InteractionFrame = Result<screenshot::InMemoryFrame, ProviderError>;

#[cfg(windows)]
fn visual_target_loss(phase: &str, matched: Option<bool>, sample: Option<&InteractionFrame>) -> JsonObject {
    let mut evidence = json!({
        "visualTargetIdentityMatched": matched, "visualTargetIdentityPhase": phase,
        "visualTargetIdentityScope": "top_level_hwnd_thread_process",
        "backgroundSafe": false, "captureReliable": false, "observationCompleted": false,
        "visualChangeObserved": null, "verified": false,
        "degradedReason": if matched.is_some() { "visual_target_identity_changed" } else { "visual_target_identity_unavailable" },
    }).as_object().cloned().unwrap_or_default();
    if let Some(sample) = sample {
        let mut receipt = match sample {
            Ok(frame) => frame_capture_evidence(frame),
            Err(err) => {
                let mut receipt = err.payload.clone();
                receipt.insert("error".into(), json!({"code":err.code, "message":err.message}));
                receipt
            }
        };
        // A readback can complete without yielding a frame for the original target.
        for key in ["captureOutputDelivered", "captureReliable", "backgroundSafe"] {
            receipt.insert(key.into(), json!(false));
        }
        for key in ["windowMinimizedAfter", "windowStateChanged", "wokeFromMinimized"] {
            receipt.insert(key.into(), Value::Null);
        }
        for key in ["captureAttempted", "captureProduced", "captureFrameReadbackCompleted", "captureOutputDelivered", "printWindowFallbackAttempted"] {
            evidence.insert(key.into(), receipt.get(key).cloned().unwrap_or(Value::Null));
        }
        evidence.insert("captureRoute".into(), receipt.get("captureRoute").or_else(|| receipt.get("route")).cloned().unwrap_or(Value::Null));
        let key = if phase == "after_baseline" { "beforeCapture" } else { "afterCapture" };
        evidence.insert(key.into(), json!(receipt));
    } else {
        screenshot::mark_capture_not_attempted(&mut evidence);
    }
    evidence
}

#[cfg(windows)]
type InteractionPreflight = (Option<VisualTarget>, Option<(VisualTarget, InteractionFrame)>);

#[cfg(windows)]
fn interaction_sample_match(sample: &InteractionFrame, current: impl FnOnce() -> Option<bool>) -> Option<bool> {
    if let Err(error) = sample && let Some(matched) = error.payload.get("visualTargetIdentityMatched") {
        return matched.as_bool();
    }
    current()
}

#[cfg(windows)]
fn blocked_baseline_error(
    sample: &InteractionFrame, minimized_at_recheck: bool, reason: &str, message: &str,
) -> ProviderError {
    let verification = match sample {
        Err(err) => failed_visual_observation("before", err),
        Ok(frame) => skipped_visual_report(frame, reason),
    };
    let mut evidence = json!({
        "visualTargetIdentityMatched": true, "visualTargetIdentityPhase": "after_baseline",
        "visualTargetIdentityScope": "top_level_hwnd_thread_process",
        "windowMinimizedAtBaselineRecheck": minimized_at_recheck,
        "degradedReason": reason, "verification": verification,
        "verificationMethod": "frame-diff-observation", "observationCompleted": false,
    }).as_object().cloned().unwrap_or_default();
    mark_action_blocked_before_dispatch(&mut evidence);
    ProviderError::new("provider_unavailable", message, evidence)
}

#[cfg(windows)]
fn baseline_session_confirmed(sample: &InteractionFrame) -> bool {
    match sample {
        Ok(frame) => frame.session_observation.foreground_preserved == Some(true)
            && frame.session_observation.cursor_preserved == Some(true),
        Err(err) => {
            // An unavailable optional check with no capture or samples is not a
            // session observation. Checked captures include samples even on error.
            match (err.payload.get("foregroundPreserved"), err.payload.get("cursorPreserved")) {
                (None, None) => err.payload.get("captureAttempted") != Some(&Value::Bool(true)),
                (Some(Value::Bool(true)), Some(Value::Bool(true))) => true,
                _ => false,
            }
        }
    }
}

#[cfg(windows)]
fn interaction_preflight(
    wake_target: Option<VisualTarget>, verify_visual: bool, mut target: impl FnMut() -> Option<VisualTarget>,
    capture: impl FnOnce(VisualTarget) -> InteractionFrame, minimized_after_wake: Option<bool>,
) -> Result<InteractionPreflight, ProviderError> {
    if !verify_visual && wake_target.is_none() {
        return Ok((None, None));
    }
    let current = target();
    let (phase, matched, sample) = if wake_target.is_some() && current != wake_target {
        ("after_wake", current.map(|_| false), None)
    } else if let Some(owner) = current {
        if wake_target.is_some() && minimized_after_wake != Some(false) {
            let mut evidence = json!({
                "visualTargetIdentityMatched": true, "visualTargetIdentityPhase": "after_wake",
                "visualTargetIdentityScope": "top_level_hwnd_thread_process",
                "windowMinimizedAtWakeRecheck": minimized_after_wake,
                "backgroundSafe": false, "degradedReason": "minimized_wake_failed",
                "intrusiveFallbackRequired": false,
            }).as_object().cloned().unwrap_or_default();
            mark_interaction_blocked(&mut evidence);
            let message = if minimized_after_wake == Some(true) {
                "Target was minimized again after background wake."
            } else {
                "Target minimized state was unavailable after background wake."
            };
            return Err(ProviderError::new("provider_unavailable", message, evidence));
        }
        if !verify_visual {
            return Ok((Some(owner), None));
        }
        let sample = capture(owner);
        let minimized_at_recheck = unsafe { windows::Win32::UI::WindowsAndMessaging::IsIconic(owner.0) }.as_bool();
        let matched = interaction_sample_match(&sample, || target().map(|current| current == owner));
        if matched == Some(true) {
            // The target can minimize after the initial policy check, including after a wake.
            let minimized = match &sample {
                Ok(frame) => frame.window_minimized_after == Some(true),
                Err(err) => err.payload.get("windowMinimizedAfter") == Some(&Value::Bool(true))
                    || err.payload.get("degradedReason").and_then(Value::as_str) == Some("minimized_no_frame"),
            };
            if minimized || minimized_at_recheck {
                return Err(blocked_baseline_error(
                    &sample, minimized_at_recheck, "target_minimized_during_baseline",
                    "Target was minimized during baseline capture.",
                ));
            }
            if !baseline_session_confirmed(&sample) {
                let mut error = blocked_baseline_error(
                    &sample, minimized_at_recheck, "baseline_session_unconfirmed",
                    "Baseline capture could not confirm unchanged foreground and cursor. No message was sent.",
                );
                error.payload.insert("backgroundSafe".into(), json!(false));
                return Err(error);
            }
            return Ok((Some(owner), Some((owner, sample))));
        }
        ("after_baseline", matched, Some(sample))
    } else {
        ("before_baseline", None, None)
    };
    let mut evidence = visual_target_loss(phase, matched, sample.as_ref());
    mark_action_blocked_before_dispatch(&mut evidence);
    Err(ProviderError::new("target_not_found", "Window identity could not be confirmed before dispatch.", evidence))
}

#[cfg(windows)]
fn observe_interaction_after(
    before: &screenshot::InMemoryFrame, owner: VisualTarget, mut target: impl FnMut() -> Option<VisualTarget>,
    capture: impl FnOnce(VisualTarget) -> InteractionFrame, min_ratio: f64,
) -> JsonObject {
    let mut matches = || target().map(|current| current == owner);
    let matched = matches();
    let mut report = if matched != Some(true) {
        visual_target_loss("before_followup", matched, None)
    } else {
        let sample = capture(owner);
        let matched = interaction_sample_match(&sample, matches);
        if matched != Some(true) {
            visual_target_loss("after_followup", matched, Some(&sample))
        } else {
            match sample {
                Ok(after) => return frame_diff_observation(before, &after, min_ratio),
                Err(err) => failed_visual_observation("after", &err),
            }
        }
    };
    report.insert("method".into(), json!("frame-diff-observation"));
    report.insert("status".into(), json!("unavailable"));
    report.insert("beforeCapture".into(), json!(frame_capture_evidence(before)));
    report
}

#[cfg(windows)]
fn frame_capture_evidence(frame: &screenshot::InMemoryFrame) -> JsonObject {
    frame.capture_evidence()
}

#[cfg(windows)]
fn failed_visual_observation(stage: &str, err: &crate::providers::ProviderError) -> JsonObject {
    json!({
        "method": "frame-diff-observation",
        "status": "unavailable",
        "stage": stage,
        "observationCompleted": false,
        "verified": false,
        "captureReliable": false,
        "visualChangeObserved": null,
        "error": { "code": err.code, "message": err.message, "evidence": err.payload }
    }).as_object().cloned().unwrap_or_default()
}

#[cfg(windows)]
fn skipped_visual_observation(
    before: &screenshot::InMemoryFrame, dispatched: Option<bool>,
) -> JsonObject {
    skipped_visual_report(before, match dispatched {
        Some(true) => "provider_failed_after_dispatch",
        Some(false) => "action_dispatch_failed",
        None => "action_dispatch_partial_or_unconfirmed",
    })
}

#[cfg(windows)]
fn skipped_visual_report(before: &screenshot::InMemoryFrame, reason: &str) -> JsonObject {
    json!({
        "method": "frame-diff-observation",
        "status": "not_performed",
        "observationCompleted": false,
        "reason": reason,
        "verified": false,
        "visualChangeObserved": null,
        "beforeCapture": frame_capture_evidence(before),
    }).as_object().cloned().unwrap_or_default()
}

#[cfg(windows)]
fn frame_diff_observation(before: &screenshot::InMemoryFrame, after: &screenshot::InMemoryFrame, min_ratio: f64) -> JsonObject {
    const CHANNEL_THRESHOLD: u8 = 16;
    let resized = before.width != after.width || before.height != after.height;
    let reliable = !before.all_black && !after.all_black;
    let same_route = before.route == after.route;
    let unavailable = if !same_route {
        Some("capture_route_changed")
    } else if !reliable {
        Some("capture_unreliable")
    } else if after.predates(before) {
        Some("older_wgc_composition")
    } else {
        None
    };
    let comparable = unavailable.is_none();
    let diff = (comparable && !resized).then(|| vision::compute_frame_diff(
        &before.rgba, &after.rgba, after.width, after.height, CHANNEL_THRESHOLD,
    ));
    let changed = resized || diff.as_ref().is_some_and(|diff| diff.changed_pixels > 0);
    json!({
        "method": "frame-diff-observation",
        "status": if !comparable { "unavailable" } else if changed { "change_observed" } else { "no_change_observed" },
        "verified": false,
        "reason": unavailable.unwrap_or("frame_change_does_not_verify_intended_outcome"),
        "captureReliable": reliable,
        "observationCompleted": comparable,
        "visualChangeObserved": comparable.then_some(changed),
        "resized": comparable.then_some(resized),
        "channelThreshold": CHANNEL_THRESHOLD,
        "minChangeRatio": min_ratio,
        "changeRatioMet": diff.as_ref().map(|diff| diff.changed_ratio >= min_ratio),
        "sampledPixels": diff.as_ref().map(|diff| diff.sampled_pixels),
        "changedRatio": diff.as_ref().map(|diff| diff.changed_ratio),
        "changedPixels": diff.as_ref().map(|diff| diff.changed_pixels),
        "captureRoute": after.route,
        "beforeCapture": frame_capture_evidence(before),
        "afterCapture": frame_capture_evidence(after)
    }).as_object().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_read_returns_text_only_in_detailed_data_and_keeps_page_progress() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("ocr.read").unwrap();
        let args = json!({"windowHandleHash":" fixture ", "offset":3, "limit":1, "language":"en-US",
            "region":{"left":1, "top":0, "width":40, "height":10}});
        let raw = runtime.ocr_read(&tool, crate::result::now_ms(), &args, |query| {
            assert_eq!(query, args.as_object().unwrap());
            let lines = vec![json!({"text":"Private label", "index":3, "textTruncated":true})];
            let ev = json!({"totalLines":5, "truncated":true, "offset":3, "limitedTo":1, "nextOffset":4,
                "textTruncated":true, "language":"en-US", "ocrRegion":query["region"], "ocrResultDelivered":true});
            Ok((lines, ev.as_object().unwrap().clone()))
        });
        for level in ["standard", "debug", "summary"] {
            let result = crate::result::apply_evidence_level(raw.clone(), Some(level), None);
            assert_eq!(result["ok"], true);
            let summary = &result["summary"];
            assert_eq!(summary["windowHandleHash"], "fixture");
            assert_eq!(summary["nextOffset"], 4);
            assert_eq!(summary["count"], 1);
            assert_eq!(summary["totalLines"], 5);
            assert_eq!(summary["textTruncated"], true);
            assert_eq!(summary["ocrRegion"], args["region"]);
            assert_eq!(result["evidence"]["targetStored"], false);
            assert!(!summary.to_string().contains("Private label"));
            assert!(!result["evidence"].to_string().contains("Private label"));
            if level == "summary" {
                assert!(!result.contains_key("data"));
            } else {
                assert_eq!(result["data"]["lines"][0]["text"], "Private label");
            }
        }
    }

    #[test]
    fn ocr_read_word_text_is_confined_to_detailed_words() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("ocr.read").unwrap();
        let args = json!({"windowHandleHash":"fixture", "granularity":"word", "limit":1});
        let raw = runtime.ocr_read(&tool, crate::result::now_ms(), &args, |query| {
            assert_eq!(query["granularity"], "word");
            let words = vec![json!({"text":"PrivateWord", "index":0, "lineIndex":0, "wordIndex":0})];
            let ev = json!({"granularity":"word", "totalWords":4, "totalLines":2, "nextOffset":1});
            Ok((words, ev.as_object().unwrap().clone()))
        });
        for level in ["summary", "standard", "debug"] {
            let mut result = crate::result::apply_evidence_level(raw.clone(), Some(level), None);
            assert_eq!(result["ok"], true);
            let summary = &result["summary"];
            assert_eq!(summary["granularity"], "word");
            assert_eq!(summary["totalWords"], 4);
            assert_eq!(summary["totalLines"], 2);
            assert_eq!(summary["count"], 1);
            assert_eq!(summary["nextOffset"], 1);
            if level != "summary" {
                let data = result.remove("data").unwrap();
                assert!(data.get("lines").is_none());
                assert_eq!(data["words"][0]["text"], "PrivateWord");
            }
            assert!(!serde_json::to_string(&result).unwrap().contains("PrivateWord"));
        }
    }

    #[test]
    fn ocr_read_rejects_bad_scope_and_distinguishes_failed_recognition_from_empty_pages() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("ocr.read").unwrap();
        let bad = runtime.ocr_read(&tool, crate::result::now_ms(), &json!({"windowHandleHash":"  "}), |_| panic!());
        assert_eq!(bad["evidence"]["inputPath"], "$.windowHandleHash");
        assert_eq!(bad["evidence"]["captureAttempted"], false);
        assert_eq!(bad["evidence"]["ocrRecognitionAttempted"], false);
        let failed = runtime.ocr_read(&tool, crate::result::now_ms(), &json!({"windowHandleHash":"sample"}), |_| {
            let evidence = json!({"captureProduced":true, "ocrResultDelivered":false, "dispatched":false});
            Err(ProviderError::new("provider_unavailable", "Recognition failed", evidence.as_object().unwrap().clone()))
        });
        assert_eq!(failed["error"]["code"], "provider_unavailable");
        assert_eq!(failed["evidence"]["captureProduced"], true);
        assert_eq!(failed["evidence"]["ocrResultDelivered"], false);
        assert!(!failed.contains_key("data"));
    }

    #[test]
    fn target_list_container_scope_requires_identity_and_preserves_cached_target() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.list").unwrap();
        let target = json!({"kind":"uia","windowHandleHash":"fixture","runtimeIdHash":"root-runtime",
            "name":"private container label","bounds":{"left":1,"top":2,"width":3,"height":4}});
        runtime.set_target("root", target.as_object().unwrap().clone());
        let before = runtime.cached_target("root").unwrap();
        let result = runtime.target_list(&tool, 0, &json!({"rootTargetId":" root ","nameExact":"Save","offset":1,"limit":2}),
            |root, filter, offset, limit, timeout| {
                let uia::ControlListRoot::Target(actual) = root else { panic!("expected container scope") };
                assert_eq!(actual, target.as_object().unwrap());
                assert_eq!((filter.name, filter.exact_name, offset, limit, timeout), (Some("Save"), true, 1, 2, 1000));
                Ok((vec![json!({"runtimeIdHash":"child"})], json!({"searchComplete":true}).as_object().unwrap().clone()))
            });
        assert_eq!(result["ok"], true);
        assert_eq!(result["data"]["windowHandleHash"], "fixture");
        assert_eq!(result["data"]["rootTargetId"], "root");
        assert_eq!(runtime.get_target("root"), Some(target.as_object().unwrap().clone()));
        assert_eq!(runtime.cached_target("root").unwrap().stored_at, before.stored_at);
        assert!(!serde_json::to_string(&result).unwrap().contains("private container label"));
        for args in [json!({"rootTargetId":"missing"}), json!({"rootTargetId":"root","windowHandleHash":"fixture"}),
            json!({"rootTargetId":""}), json!({"rootTargetId":42}), json!({"rootTargetId":" 	"})] {
            let rejected = runtime.target_list(&tool, 0, &args, |_,_,_,_,_| panic!("invalid scope must not reach UIA"));
            assert_eq!(rejected["ok"], false, "{rejected:?}");
        }
        for target in [json!({"kind":"dom","windowHandleHash":"w","runtimeIdHash":"r"}),
            json!({"kind":"uia","windowHandleHash":"w"}), json!({"kind":"uia","runtimeIdHash":"r"}),
            json!({"kind":"uia","windowHandleHash":"w","runtimeIdHash":" "})] {
            runtime.set_target("invalid", target.as_object().unwrap().clone());
            let rejected = runtime.target_list(&tool, 0, &json!({"rootTargetId":"invalid"}),
                |_,_,_,_,_| panic!("invalid identity must not reach UIA"));
            assert_eq!(rejected["error"]["code"], "unsupported_target");
            assert_eq!(rejected["evidence"]["uiaSearchAttempted"], false);
        }
    }

    #[test]
    fn target_list_scopes_the_provider_without_caching_or_summarizing_labels() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.list").unwrap();
        for (args, expected) in [
            (json!({"windowHandleHash":" fixture "}), (None, 0, 20, 1000)),
            (json!({"windowHandleHash":"fixture", "offset":5.0, "limit":1.0, "timeoutMs":50}), (None, 5, 1, 50)),
            (json!({"windowHandleHash":"fixture", "limit":50, "timeoutMs":5000.0,
                "controlType":" Button ", "isEnabled":true, "isOffscreen":false}), (Some("Button"), 0, 50, 5000)),
            (json!({"windowHandleHash":"fixture", "isEnabled":false}), (None, 0, 20, 1000)),
            (json!({"windowHandleHash":"fixture", "isSelected":true}), (None, 0, 20, 1000)),
            (json!({"windowHandleHash":"fixture", "isSelected":false}), (None, 0, 20, 1000)),
            (json!({"windowHandleHash":"fixture", "name":" Fix "}), (None, 0, 20, 1000)),
            (json!({"windowHandleHash":"fixture", "nameExact":" Fixture label "}), (None, 0, 20, 1000)),
            (json!({"windowHandleHash":"fixture", "automationId":" sAvE "}), (None, 0, 20, 1000)),
            (json!({"windowHandleHash":"fixture", "className":" bUtToN "}), (None, 0, 20, 1000)),
        ] {
            let result = runtime.target_list(&tool, crate::result::now_ms(), &args, |window, filter, offset, limit, timeout| {
                assert!(matches!(window, uia::ControlListRoot::Window("fixture")));
                assert_eq!((filter.control_type, offset, limit, timeout), expected);
                assert_eq!(filter.exact_name, args.get("nameExact").is_some());
                assert_eq!(filter.automation_id, args["automationId"].as_str().map(str::trim));
                assert_eq!(filter.class_name, args["className"].as_str().map(str::trim));
                assert_eq!(filter.name, args["nameExact"].as_str().or(args["name"].as_str().map(|_| "Fix")));
                assert_eq!(json!(filter.is_enabled), args["isEnabled"]);
                assert_eq!(json!(filter.is_offscreen), args["isOffscreen"]);
                assert_eq!(json!(filter.is_selected), args["isSelected"]);
                let controls = vec![json!({"name":"Fixture label", "runtimeIdHash":"abc"})];
                let evidence = json!({"searchComplete":false, "truncated":true, "truncationReason":"timeout",
                    "dispatched":false, "captureAttempted":false});
                Ok((controls, evidence.as_object().unwrap().clone()))
            });
            assert_eq!(result["ok"], true);
            assert_eq!(result["data"]["controls"][0]["name"], "Fixture label");
            assert_eq!(result["data"]["searchComplete"], false);
            assert_eq!(result["data"]["truncationReason"], "timeout");
            assert_eq!(result["data"]["offset"], expected.1);
            assert!(result["data"].get("nextOffset").is_none());
            assert_eq!(result["evidence"]["targetStored"], false);
            assert!(runtime.get_target("uia:abc").is_none());
            let summary = crate::result::apply_evidence_level(result, Some("summary"), None);
            assert_eq!(summary["summary"]["controlsCount"], 1);
            assert!(!serde_json::to_string(&summary).unwrap().contains("Fixture label"));
        }
    }

    #[test]
    fn target_list_and_resolve_preserve_unknown_uia_states_through_cached_preview() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let list = crate::catalog::tool_by_name("target.list").unwrap();
        let resolve = crate::catalog::tool_by_name("target.resolve").unwrap();
        let window = json!({"windowHandleHash":"fixture"});
        for (rid, (listed_enabled, listed_offscreen), (resolved_enabled, resolved_offscreen)) in [
            ("a", (None, Some(false)), (Some(false), None)),
            ("b", (Some(false), None), (None, Some(false))),
        ] {
            let listed = runtime.target_list(&list, crate::result::now_ms(), &window, |_, _, _, _, _| {
                let row = json!({"runtimeIdHash":rid, "isEnabled":listed_enabled, "isOffscreen":listed_offscreen});
                Ok((vec![row], JsonObject::new()))
            });
            let row = &listed["data"]["controls"][0];
            assert_eq!(row.get("isEnabled"), Some(&json!(listed_enabled)));
            assert_eq!(row.get("isOffscreen"), Some(&json!(listed_offscreen)));
            let id = format!("uia:{rid}");
            assert!(runtime.get_target(&id).is_none());

            // The live read can differ from discovery. Only the resolved snapshot is cached.
            let args = json!({"kind":"uia", "windowHandleHash":"fixture", "query":{"runtimeIdHash":row["runtimeIdHash"]}});
            let resolved = runtime.target_resolve_with_uia_provider(
                &resolve, crate::result::now_ms(), args.as_object().unwrap(), |query, _| {
                    assert_eq!(query["runtimeIdHash"], rid);
                    Ok(json!({"target":{"targetId":id, "runtimeIdHash":rid,
                        "isEnabled":resolved_enabled, "isOffscreen":resolved_offscreen}}).as_object().unwrap().clone())
                },
            );
            assert_eq!(resolved["ok"], true, "{resolved:?}");
            let target = &resolved["data"]["target"];
            assert_eq!(target.get("isEnabled"), Some(&json!(resolved_enabled)));
            assert_eq!(target.get("isOffscreen"), Some(&json!(resolved_offscreen)));
            let stored_at = runtime.cached_target(&id).unwrap().stored_at;
            let preview = runtime.run_tool("target.preview", &json!({"targetId":id}));
            assert_eq!(&preview["data"]["target"], target);
            assert_eq!(runtime.cached_target(&id).unwrap().stored_at, stored_at);
        }
    }

    #[test]
    fn target_list_next_offset_survives_summary_without_control_labels() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.list").unwrap();
        let args = json!({"windowHandleHash":"fixture", "offset":50,"limit":1});
        let result = runtime.target_list(&tool, crate::result::now_ms(), &args, |_, _, _, _, _| {
            let ev = json!({"searchComplete":false,"truncated":true,"truncationReason":"result_limit"});
            Ok((vec![json!({"name":"Export"})], ev.as_object().unwrap().clone()))
        });
        assert_eq!(result["data"]["nextOffset"], 51);
        let summary = crate::result::apply_evidence_level(result, Some("summary"), None);
        assert_eq!(summary["summary"]["offset"], 50);
        assert_eq!(summary["summary"]["nextOffset"], 51);
        assert!(!serde_json::to_string(&summary).unwrap().contains("Export"));
    }

    #[test]
    fn target_list_automation_id_validates_before_search_and_keeps_unknown_matches_incomplete() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.list").unwrap();
        for id in [json!(""), json!(" \t"), Value::Null, json!(42), json!(false)] {
            let result = runtime.target_list(&tool, crate::result::now_ms(),
                &json!({"windowHandleHash":"fixture", "automationId":id}),
                |_, _, _, _, _| panic!("invalid automation ID must not search"));
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["inputPath"], "$.automationId");
            assert_eq!(result["evidence"]["uiaSearchAttempted"], false);
        }
        let result = runtime.target_list(&tool, crate::result::now_ms(),
            &json!({"windowHandleHash":"fixture", "automationId":"Save", "offset":5, "limit":1}),
            |_, filter, _, _, _| {
                assert_eq!(filter.automation_id, Some("Save"));
                Ok((vec![json!({"automationId":"Save"})], json!({
                    "searchComplete":false, "truncated":true, "truncationReason":"automation_id_unavailable",
                }).as_object().unwrap().clone()))
            });
        assert_eq!(result["data"]["searchComplete"], false);
        assert_eq!(result["data"]["truncationReason"], "automation_id_unavailable");
        assert!(result["data"].get("nextOffset").is_none());
        assert_eq!(result["evidence"]["targetStored"], false);
    }

    #[test]
    fn target_list_unknown_class_preserves_incomplete_scan_without_next_offset() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.list").unwrap();
        let result = runtime.target_list(&tool, crate::result::now_ms(),
            &json!({"windowHandleHash":"fixture", "className":" Button ", "offset":5, "limit":1}),
            |_, filter, _, _, _| {
                assert_eq!(filter.class_name, Some("Button"));
                Ok((vec![], json!({
                    "searchComplete":false, "truncated":true, "truncationReason":"class_name_unavailable",
                }).as_object().unwrap().clone()))
            });
        assert_eq!(result["data"]["searchComplete"], false);
        assert_eq!(result["data"]["truncationReason"], "class_name_unavailable");
        assert!(result["data"].get("nextOffset").is_none());
        assert_eq!(result["evidence"]["targetStored"], false);
    }

    #[test]
    fn target_list_selected_filter_validates_before_provider_and_workflow_execution() {
        let mut env = crate::types::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
        let runtime = Runtime::new(env);
        let tool = crate::catalog::tool_by_name("target.list").unwrap();
        for selected in [Value::Null, json!("true"), json!(0), json!([])] {
            let args = json!({"windowHandleHash":"fixture","isSelected":selected});
            let result = runtime.target_list(&tool, crate::result::now_ms(), &args, |_, _, _, _, _| {
                panic!("invalid selection filter reached provider");
            });
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["inputPath"], "$.isSelected");
            assert_eq!(result["evidence"]["uiaSearchAttempted"], false);
            let workflow = runtime.run_tool("workflow.run", &json!({"dryRun":true,"steps":[
                {"tool":"target.list","arguments":args}
            ]}));
            assert_eq!(workflow["error"]["code"], "validation_failed", "{workflow:?}");
            assert_eq!(workflow["evidence"]["inputPath"], "$.steps[0].arguments.isSelected");
            assert_eq!(workflow["evidence"]["stepsRun"], 0);
        }
        for selected in [false, true] {
            let workflow = runtime.run_tool("workflow.run", &json!({"dryRun":true,"steps":[
                {"tool":"target.list","arguments":{"windowHandleHash":"fixture","isSelected":selected}}
            ]}));
            assert_eq!(workflow["ok"], true, "{workflow:?}");
            assert_eq!(workflow["evidence"]["stepsRun"], 0);
        }
    }

    #[test]
    fn target_list_validates_business_fields_and_preserves_setup_failure() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let invalid = runtime.run_tool("target.list", &json!({
            "windowHandleHash":"fixture", "evidenceLevel":"standard", "maxOutputTokens":2000, "limit":51,
        }));
        assert_eq!(invalid["error"]["code"], "validation_failed");
        assert_eq!(invalid["evidence"]["inputPath"], "$.limit");
        assert_eq!(invalid["evidence"]["uiaSearchAttempted"], false);
        let tool = crate::catalog::tool_by_name("target.list").unwrap();
        let args = json!({"windowHandleHash":"fixture"});
        let failed = runtime.target_list(&tool, crate::result::now_ms(), &args, |_, _, _, _, _| {
            Err(ProviderError::new("timeout", "Window binding timed out.", json!({
                "uiaSearchTiming":{"budgetExpiredBeforeTraversal":true}, "visitedNodes":0,
            }).as_object().unwrap().clone()))
        });
        assert_eq!(failed["error"]["code"], "timeout");
        assert_eq!(failed["evidence"]["uiaSearchTiming"]["budgetExpiredBeforeTraversal"], true);
        for key in ["targetStored", "dispatched", "searchComplete"] {
            assert_eq!(failed["evidence"][key], false);
        }
    }

    #[test]
    fn legacy_scroll_failure_retains_plan_before_and_during_dispatch() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.scroll").unwrap();
        let args = json!({"targetId":"fixture", "direction":"left", "amount":7, "timeoutMs":450});
        let target = json!({"route":"uia"});
        for partial in [false, true] {
            let scroll = |_: &JsonObject, direction: &str, amount: usize, timeout_ms: u64| {
                assert_eq!((direction, amount, timeout_ms), ("left", 7, 450));
                Err(ProviderError::new("intrusive_fallback_required", "scroll failed", json!({
                    "dispatched":partial, "partialDispatchPossible":partial,
                    "dispatchPrimitiveAttempts":if partial { 2 } else { 0 },
                    "dispatchPrimitiveAcknowledgements":usize::from(partial),
                    "scrollChangeObserved":partial.then_some(true), "scrollDirectionVerified":false,
                    "visualChangeObserved":null,
                }).as_object().unwrap().clone()))
            };
            let ops = LegacySemanticUiaOps { scroll: &scroll, ..LegacySemanticUiaOps::live() };
            let result = runtime.action_scroll_dispatch_with_uia(
                &tool, crate::result::now_ms(), args.as_object().unwrap(), target.as_object(), &ops,
            );
            assert_eq!(result["error"]["code"], "intrusive_fallback_required");
            assert_eq!(result["error"]["recoverable"], !partial);
            let ev = &result["evidence"];
            assert_eq!(ev["direction"], "left");
            assert_eq!(ev["amount"], 7);
            assert_eq!(ev["timeoutMs"], 450);
            assert_eq!(ev["dispatched"], partial);
            assert_eq!(ev["dispatchPrimitiveAttempts"], if partial { 2 } else { 0 });
            assert_eq!(ev["dispatchPrimitiveAcknowledgements"], usize::from(partial));
            assert_eq!(ev["scrollChangeObserved"], json!(partial.then_some(true)));
            assert_eq!(ev["scrollDirectionVerified"], false);
            assert_eq!(ev["verified"], false);
            assert_eq!(ev["fallbackAttempted"], false);
        }
    }

    #[test]
    fn visual_resolution_keeps_provider_observations_without_verifying_actions() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.resolve").unwrap();
        for (kind, route) in [("ocr", "winrt-ocr"), ("image", "image-template")] {
            let mut payload = json!({
                "target": {"targetId": kind, "kind": kind}, "route": route,
                "captureRoute": "wgc", "minimizedWakeApplied": true,
                "foregroundPreserved": true, "cursorPreserved": false,
                "dispatched": false, "visualChangeObserved": null, "verified": false,
            });
            if kind == "ocr" {
                payload["matchCount"] = json!(3);
                payload["occurrence"] = json!(1);
                payload["ocrRegion"] = json!({"left":2,"top":4,"width":10,"height":20});
                payload["ocrResultDelivered"] = json!(true);
            } else {
                payload["imageMatch"] = json!({"completed": true});
                payload["score"] = json!(0.97);
            }
            let result = runtime.visual_resolve_success(
                &tool, crate::result::now_ms(), kind, payload.as_object().unwrap().clone(), None,
            );
            assert_eq!(result["data"]["target"], payload["target"]);
            for view in [&result["data"], &result["evidence"]] {
                for (key, expected) in payload.as_object().unwrap() {
                    if key != "target" && key != "score" {
                        assert_eq!(view.get(key), Some(expected), "{kind} {key}");
                    }
                }
            }
        }
    }

    #[test]
    fn visual_guard_checks_screen_not_frame_bounds_and_keeps_capture_evidence() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.resolve").unwrap();
        let frame = json!({"left":1,"top":1,"width":2,"height":2});
        let guard = crate::plan::parse_validated_bounds(&frame, "guardBounds", false).unwrap().0;
        for kind in ["ocr", "image"] {
            let payload = json!({
                "target":{"targetId":kind,"frameBounds":frame,"bounds":{"left":1,"top":2,"width":2,"height":2}},
                "captureAttempted":true,"captureProduced":true,"minimizedWakeApplied":true,
                "captureRoute":"printwindow","degradedReason":"wgc_capture_failed"
            });
            let result = runtime.visual_resolve_success(
                &tool, crate::result::now_ms(), kind, payload.as_object().unwrap().clone(), Some(&guard),
            );
            assert_eq!(result["ok"], false);
            let ev = &result["evidence"];
            assert_eq!(ev["guardBoundsChecked"], true);
            assert_eq!(ev["withinGuardBounds"], false);
            assert_eq!(ev["minimizedWakeApplied"], true);
            assert_eq!(ev["captureProduced"], true);
            assert_eq!(ev["captureDegradedReason"], "wgc_capture_failed");
            assert_eq!(ev["dispatched"], false);
            assert_eq!(ev["verified"], false);
            assert!(runtime.get_target(kind).is_none());
        }
    }

    #[test]
    fn visual_resolution_does_not_cache_an_incomplete_target() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.resolve").unwrap();
        let result = runtime.visual_resolve_success(
            &tool, crate::result::now_ms(), "ocr",
            json!({"target": {"targetId": " "}, "route": "winrt-ocr", "dispatched": false})
                .as_object().unwrap().clone(),
            None,
        );
        assert_eq!(result["ok"], false);
        assert_eq!(result["evidence"]["degradedReason"], "visual_target_id_missing");
        assert_eq!(result["evidence"]["dispatched"], false);
        assert!(runtime.state.read().unwrap().targets.is_empty());
    }

    #[test]
    fn uia_selectors_cannot_silently_fall_back_to_the_window_root() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.resolve").unwrap();
        for (key, value) in [
            ("nameContains", "Save"), ("automationID", "42"), ("name", "  "), ("nameExact", "　"),
            ("automationId", ""), ("controlType", "　"), ("className", " "), ("runtimeIdHash", " "),
        ] {
            let args = json!({"kind":"uia", "windowHandleHash":"fixture", "query":{(key):value}});
            let result = runtime.target_resolve_with_uia_provider(
                &tool, crate::result::now_ms(), args.as_object().unwrap(), |_, _| panic!("unexpected lookup"),
            );
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["inputPath"], format!("$.query.{key}"));
            assert_eq!(result["evidence"]["targetStored"], false);
            let plan = json!({"resolve":args, "dryRun":true});
            let preview = runtime.run_tool("automation.step", &plan);
            assert_eq!(preview["evidence"]["inputPath"], format!("$.resolve.query.{key}"));
        }
        assert!(runtime.state.read().unwrap().targets.is_empty());
        for mut query in [json!({}), json!({"nameExact":" Save "}), json!({"name":"Save", "automationId":"42", "controlType":"Button",
            "className":"Button", "runtimeIdHash":"item", "index":0.0})] {
            let args = json!({"kind":"uia", "windowHandleHash":"fixture", "query":query});
            query["windowHandleHash"] = json!("fixture");
            let result = runtime.target_resolve_with_uia_provider(
                &tool, crate::result::now_ms(), args.as_object().unwrap(), |actual, _| {
                    assert_eq!(actual, query.as_object().unwrap());
                    Ok(json!({"target":{"targetId":"matched"}}).as_object().unwrap().clone())
                },
            );
            assert_eq!(result["ok"], true);
        }
    }

    #[test]
    fn uia_guard_requires_a_measurable_match_and_accepts_exact_edges() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.resolve").unwrap();
        let guard = json!({"left":-30,"top":4,"width":10,"height":20});
        let args = json!({"kind":"uia", "query":{"name":"fixture"}, "guardBounds":guard});
        let resolve = |target: Value| runtime.target_resolve_with_uia_provider(
            &tool, crate::result::now_ms(), args.as_object().unwrap(), |_, _| {
                Ok(json!({"route":"uia", "target":target, "visitedNodes":3,
                    "observationCompleted":true, "observationStatus":"found"})
                    .as_object().unwrap().clone())
            },
        );
        for target in [
            json!({"targetId":"fixture"}),
            json!({"targetId":"fixture", "bounds":{"left":-30,"top":4,"width":10,"height":0}}),
            json!({"targetId":"fixture", "bounds":{"left":-30,"top":4,"width":"10","height":20}}),
        ] {
            let rejected = resolve(target);
            assert_eq!(rejected["ok"], false);
            let ev = &rejected["evidence"];
            assert_eq!(ev["degradedReason"], "resolved_bounds_unavailable");
            assert_eq!(ev["guardBoundsChecked"], false);
            assert_eq!(ev.get("withinGuardBounds"), Some(&Value::Null));
            assert_eq!(ev["resolverAttempted"], true);
            assert_eq!(ev["visitedNodes"], 3);
            assert_eq!(ev["timeoutScope"], "uia_search");
            assert_eq!(ev["targetStored"], false);
            assert!(runtime.get_target("fixture").is_none());
        }
        let accepted = resolve(json!({"targetId":"fixture", "bounds":guard}));
        assert_eq!(accepted["ok"], true);
        for section in [&accepted["data"], &accepted["evidence"]] {
            assert_eq!(section["guardBoundsChecked"], true);
            assert_eq!(section["withinGuardBounds"], true);
        }
        assert_eq!(runtime.get_target("fixture").unwrap()["bounds"], guard);
        let rejected = resolve(json!({"targetId":"fixture",
            "bounds":{"left":-30,"top":4,"width":11,"height":20}}));
        assert_eq!(rejected["ok"], false);
        assert_eq!(rejected["evidence"]["degradedReason"], "resolved_bounds_outside_guard_bounds");
        assert_eq!(rejected["evidence"]["targetStored"], false);
        assert_eq!(runtime.get_target("fixture").unwrap()["bounds"], guard);
    }

    #[test]
    fn uia_resolution_rejects_invalid_target_ids_without_creating_a_substitute() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.resolve").unwrap();
        let args = json!({"kind":"uia", "query":{"name":"fixture"}});
        for target in [Value::Null, json!({}), json!({"targetId":2}), json!({"targetId":""}),
            json!({"targetId":"  "}), json!({"targetId":" padded"})] {
            let result = runtime.target_resolve_with_uia_provider(
                &tool, crate::result::now_ms(), args.as_object().unwrap(), |_, _| {
                    Ok(json!({"route":"uia", "target":target, "dispatched":false, "verified":false})
                        .as_object().unwrap().clone())
                },
            );
            assert_eq!(result["error"]["code"], "provider_unavailable");
            assert_eq!(result["evidence"]["degradedReason"], "uia_target_id_missing");
            assert_eq!(result["evidence"]["targetStored"], false);
            assert_eq!(result["evidence"]["timeoutScope"], "uia_search");
            assert!(runtime.state.read().unwrap().targets.is_empty());
        }
    }

    #[test]
    fn target_resolve_exposes_stale_readback_without_caching_a_replacement() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.resolve").unwrap();
        let args = json!({"kind":"uia", "query":{"runtimeIdHash":"A"}});
        let result = runtime.target_resolve_with_uia_provider(
            &tool, crate::result::now_ms(), args.as_object().unwrap(), |_, _| {
                Err(ProviderError::new("stale_target", "UIA runtime ID changed.", json!({
                    "uiaFailureStage":"target_readback", "mismatchedSelector":"runtimeIdHash",
                    "targetResolved":false, "dispatched":false,
                }).as_object().unwrap().clone()))
            },
        );
        assert_eq!(result["error"]["code"], "stale_target");
        assert!(result["error"]["nextAction"].as_str().unwrap().contains("target.list"));
        assert_eq!(result["evidence"]["mismatchedSelector"], "runtimeIdHash");
        assert_eq!(result["evidence"]["uiaFailureStage"], "target_readback");
        assert_eq!(result["evidence"]["dispatched"], false);
        assert!(runtime.state.read().unwrap().targets.is_empty());
    }

    #[test]
    fn target_resolve_timeout_distinguishes_expired_setup_from_a_selector_miss() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.resolve").unwrap();
        for (budget, setup, expected) in [
            (1000, true, "larger timeoutMs"), (5000, true, "already at its maximum"),
            (1000, false, "Verify the UIA selector"),
        ] {
            let args = json!({"kind":"uia", "timeoutMs":budget, "query":{"nameExact":"Save"}});
            let code = if setup { "timeout" } else { "target_not_found" };
            let result = runtime.target_resolve_with_uia_provider(
                &tool, crate::result::now_ms(), args.as_object().unwrap(), |_, _| {
                    Err(ProviderError::new(code, "UIA search failed.", json!({
                        "uiaSearchTiming":{"budgetExpiredBeforeTraversal":setup, "budgetMs":budget},
                        "dispatched":false,
                    }).as_object().unwrap().clone()))
                },
            );
            assert_eq!(result["error"]["code"], code);
            assert!(result["error"]["nextAction"].as_str().unwrap().contains(expected));
            assert_eq!(result["evidence"]["uiaSearchTiming"]["budgetMs"], budget);
        }
    }

    #[test]
    fn target_resolve_timeout_preserves_integral_values_and_omission_defaults() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.resolve").unwrap();
        for (value, expected) in [
            (Some(json!(50.0)), 50), (Some(json!(5000.0)), 5000),
            (Some(json!(50)), 50), (Some(json!(5000)), 5000),
            (Some(json!(800.0)), 800), (None, 800),
        ] {
            let mut args = json!({"kind":"uia","query":{"name":"Budget fixture"}})
                .as_object().cloned().unwrap();
            if let Some(value) = value {
                args.insert("timeoutMs".to_string(), value);
            }
            let observed_budget = std::cell::Cell::new(None);
            let result = runtime.target_resolve_with_uia_provider(
                &tool, crate::result::now_ms(), &args, |query, timeout_ms| {
                    assert_eq!(query["name"], json!("Budget fixture"));
                    observed_budget.set(Some(timeout_ms));
                    Ok(json!({"route":"uia", "dispatched":false, "verified":false,
                        "visualChangeObserved":null, "captureRoute":"none", "uiaSearchTiming":{
                        "budgetMs":timeout_ms,"rootResolutionMs":0,"walkerInitializationMs":0,
                        "traversalMs":0,"elapsedMs":0,"budgetExpiredBeforeTraversal":false,
                        "scope":"synthetic",
                    },"target":{
                        "name":"Budget fixture","targetId":format!("budget-{expected}"),
                    }}).as_object().cloned().unwrap())
                },
            );
            assert_eq!(observed_budget.get(), Some(expected), "{args:?}");
            assert_eq!(result["ok"], json!(true), "{result:?}");
            for section in ["data", "evidence"] {
                assert_eq!(result[section]["timeoutMs"], json!(expected));
                assert_eq!(result[section]["timeoutScope"], json!("uia_search"));
                assert_eq!(result[section]["route"], "uia");
                assert_eq!(result[section]["captureRoute"], "none");
                assert_eq!(result[section]["dispatched"], false);
                assert_eq!(result[section]["verified"], false);
                assert_eq!(result[section].get("visualChangeObserved"), Some(&Value::Null));
                assert_eq!(result[section]["uiaSearchTiming"]["budgetMs"], json!(expected));
                assert_eq!(result[section]["uiaSearchTiming"]["rootResolutionMs"], json!(0));
                assert_eq!(result[section]["uiaSearchTiming"]["scope"], json!("synthetic"));
            }
        }
        for kind in ["point", "window-region"] {
            let result = runtime.run_tool("target.resolve", &json!({
                "kind":kind,"bounds":{"left":0,"top":0,"width":1,"height":1},"timeoutMs":50.0,
            }));
            assert_eq!(result["ok"], json!(true), "{result:?}");
            for section in ["data", "evidence"] {
                assert_eq!(result[section]["timeoutMs"], json!(50));
                assert_eq!(result[section]["timeoutScope"], json!("not_applied"));
            }
        }
    }

    #[test]
    fn target_resolve_timeout_rejects_invalid_values_before_routes_or_target_storage() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.resolve").unwrap();
        for kind in ["point", "window-region", "uia", "dom", "text", "ocr", "image"] {
            for value in [
                Value::Null, json!(true), json!("50"), json!([]), json!({}),
                json!(50.5), json!(49), json!(5001), json!(-1), json!(u64::MAX),
            ] {
                let args = json!({
                    "kind":kind,"bounds":{"left":0,"top":0,"width":1,"height":1},
                    "query":{"windowHandleHash":"unresolved-budget-fixture",
                        "name":"Budget fixture","text":"expected","templateBase64":"not-png",
                        "minimizedStrategy":"background_wake"},
                    "timeoutMs":value,
                }).as_object().cloned().unwrap();
                let uia_calls = std::cell::Cell::new(0);
                let result = runtime.target_resolve_with_uia_provider(
                    &tool, crate::result::now_ms(), &args, |_, _| {
                        uia_calls.set(uia_calls.get() + 1);
                        Err(ProviderError::unavailable("Unexpected budget fixture lookup."))
                    },
                );
                assert_eq!(result["ok"], json!(false), "{kind}/{value}: {result:?}");
                assert_eq!(result["error"]["code"], json!("validation_failed"));
                let evidence = &result["evidence"];
                assert_eq!(evidence["inputPath"], json!("$.timeoutMs"));
                assert_eq!(evidence["route"], json!("none"));
                for key in [
                    "resolverAttempted", "targetResolved", "targetStored",
                    "uiaInitializationAttempted", "uiaSearchAttempted",
                    "templatePngReadAttempted", "templatePngDecodeAttempted",
                    "templatePngValidationAttempted", "captureAttempted", "captureProduced",
                    "minimizedWakeAttempted", "minimizedWakeApplied", "dispatched", "verified",
                ] {
                    assert_eq!(evidence[key], json!(false), "{kind}/{value}/{key}");
                }
                assert_eq!(evidence.get("visualChangeObserved"), Some(&Value::Null));
                assert_eq!(uia_calls.get(), 0);
                assert!(runtime.state.read().unwrap().targets.is_empty());
                assert!(!result.contains_key("data"));
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn native_visual_resolve_rejects_invalid_strategy_before_capture_or_template_read() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for kind in ["text", "ocr", "image"] {
            for strategy in [json!(null), json!(true), json!("restore")] {
                let result = runtime.run_tool("target.resolve", &json!({
                    "kind": kind,
                    "query": {
                        "windowHandleHash": "not-a-window", "text": "expected",
                        "templateBase64": "invalid", "minimizedStrategy": strategy,
                    },
                }));
                assert_eq!(result["ok"], json!(false));
                assert_eq!(result["error"]["code"], json!("validation_failed"));
                let evidence = &result["evidence"];
                assert_eq!(evidence["degradedReason"], json!("minimized_strategy_invalid"));
                assert_eq!(evidence["captureAttempted"], json!(false));
                assert_eq!(evidence["captureProduced"], json!(false));
                assert_eq!(evidence["dispatched"], json!(false));
                assert_eq!(evidence["observationCompleted"], json!(false));
                assert_eq!(evidence["observationStatus"], json!("unavailable"));
                assert_eq!(evidence["verified"], json!(false));
                assert!(evidence.get("templatePngStage").is_none());
                assert!(!result.contains_key("data"));
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn image_template_input_failure_keeps_stages_session_evidence_and_input_repair_hint() {
        use base64::Engine as _;

        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let missing = std::env::temp_dir()
            .join(format!("wcm-missing-template-{}.png", crate::result::trace_id()));
        for (query, source, stage) in [
            (
                json!({
                    "windowHandleHash": "not-a-window",
                    "templateBase64": base64::engine::general_purpose::STANDARD.encode(b"not PNG"),
                }),
                "base64",
                "png_validation",
            ),
            (
                json!({"windowHandleHash": "not-a-window", "templatePath": missing.display().to_string()}),
                "file",
                "file_open",
            ),
        ] {
            let result = runtime.run_tool("target.resolve", &json!({"kind": "image", "query": query}));
            assert_eq!(result["ok"], json!(false));
            assert_eq!(result["error"]["code"], json!("validation_failed"));
            let evidence = &result["evidence"];
            assert_eq!(evidence["route"], json!("image-template"));
            assert_eq!(evidence["templatePngSource"], json!(source));
            assert_eq!(evidence["templatePngStage"], json!(stage));
            assert_eq!(evidence["templatePngByteBudget"], json!(16 * 1024 * 1024));
            assert_eq!(evidence["captureAttempted"], json!(false));
            assert_eq!(evidence["captureReliable"], json!(false));
            assert_eq!(evidence["verified"], json!(false));
            assert_eq!(evidence["intrusiveFallbackRequired"], json!(false));
            for key in ["foregroundPreserved", "cursorPreserved", "backgroundSafe"] {
                assert!(evidence.get(key).is_some(), "{key}");
            }
            if source == "base64" {
                assert_eq!(evidence["templatePngBytesDecoded"], json!(7));
                assert_eq!(evidence["templatePngDecodeCompleted"], json!(true));
                assert_eq!(evidence["templatePngValidationAttempted"], json!(true));
            } else {
                assert_eq!(evidence["templatePngBytesRead"], json!(0));
                assert_eq!(evidence["templatePngReadAttempted"], json!(false));
                assert_eq!(evidence["templatePngValidationAttempted"], json!(false));
            }
            let next_action = result["error"]["nextAction"].as_str().unwrap();
            assert!(next_action.contains("templatePngStage"));
            assert!(next_action.contains("byte budgets"));
            assert!(!next_action.contains("lower minScore"));
            assert!(!result.contains_key("data"));
        }
        assert!(!missing.exists());
    }

    #[cfg(windows)]
    #[test]
    fn image_region_validation_runtime_retains_repair_hint_without_storing_a_target() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let result = runtime.run_tool("target.resolve", &json!({
            "kind": "image", "query": {
                "windowHandleHash": "not-a-window", "minimizedStrategy": "background_wake",
                "region": {"left": 4294967296u64, "top": 0, "width": 2, "height": 2},
                "templateBase64": "!",
            }
        }));
        let evidence = &result["evidence"];
        println!("image-region-runtime-probe={}", json!({
            "ok": result["ok"], "error": result["error"], "evidence": evidence,
            "targetStored": !runtime.state.read().unwrap().targets.is_empty(),
        }));
        assert_eq!(result["ok"], json!(false));
        assert_eq!(result["error"]["code"], json!("validation_failed"));
        assert_eq!(evidence["degradedReason"], json!("image_region_invalid"));
        assert_eq!(evidence["inputPath"], json!("$.query.region.left"));
        assert_eq!(evidence["regionValidationAttempted"], json!(true));
        assert_eq!(evidence["regionValidated"], json!(false));
        assert_eq!(evidence["route"], json!("none"));
        for key in [
            "captureAttempted", "captureProduced", "captureFrameReadbackCompleted", "captureOutputDelivered",
            "templatePngReadAttempted", "templatePngDecodeAttempted", "templatePngValidationAttempted",
            "minimizedWakeAttempted", "minimizedWakeApplied", "dispatched", "verified",
        ] {
            assert_eq!(evidence[key], json!(false), "{key}");
        }
        let hint = result["error"]["nextAction"].as_str().unwrap();
        assert!(hint.contains("Correct query.region"));
        assert!(!hint.contains("lower minScore"));
        assert!(runtime.state.read().unwrap().targets.is_empty());
        assert!(!result.contains_key("data"));
    }

    #[test]
    fn semantic_click_only_invokes_the_default_button() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        runtime.set_target("uia-only", json!({"route":"uia"}).as_object().unwrap().clone());
        let calls = std::cell::Cell::new(0);
        let invoke = |_: &JsonObject, _: u64| {
            calls.set(calls.get() + 1);
            Ok(JsonObject::new())
        };
        let ops = UiaSemanticOps { invoke: &invoke, ..UiaSemanticOps::live() };
        for mode in ["auto", "semantic"] {
            for button in [Some(json!("right")), Some(json!("middle")), Some(json!("other")),
                Some(Value::Null), Some(json!(1)), Some(json!("left")), None] {
                let mut args = json!({"action":"click", "targetId":"uia-only", "executionMode":mode});
                if let Some(value) = &button {
                    args["button"] = value.clone();
                }
                let mut wake = None;
                calls.set(0);
                let result = runtime.action_interact_dispatch_with_uia(
                    &tool, crate::result::now_ms(), args.as_object().unwrap(), &mut wake, &ops,
                );
                let allowed = button.is_none() || button == Some(json!("left"));
                assert_eq!(calls.get(), i32::from(allowed), "{args}");
                assert_eq!(result["ok"], allowed, "{args}");
                assert!(wake.is_none());
                let ev = &result["evidence"];
                assert_eq!(ev["dispatched"], allowed);
                assert_eq!(ev["verified"], false);
                if allowed { continue; }
                assert_eq!(ev["fallbackAttempted"], false);
                assert_eq!(ev["dispatchPrimitiveAttempts"], 0);
                assert_eq!(ev.get("visualChangeObserved"), Some(&Value::Null));
                if matches!(args["button"].as_str(), Some("right" | "middle")) {
                    assert_eq!(ev["degradedReason"], "semantic_action_unsupported");
                    assert_eq!(ev["button"], args["button"]);
                } else {
                    assert_eq!(result["error"]["code"], "validation_failed");
                    assert_eq!(ev["inputPath"], "$.button");
                }
            }
        }
    }

    #[test]
    fn auto_mode_does_not_fall_back_to_unselected_window_messages() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        runtime.set_target("uia-only", json!({"route":"uia"}).as_object().unwrap().clone());
        for (args, route, reason) in [
            (json!({"action":"click", "windowHandleHash":"not-a-window", "x":1, "y":1}),
                "none", Some("semantic_route_unavailable")),
            (json!({"action":"hover", "targetId":"uia-only", "executionMode":"semantic"}),
                "uia-semantic", Some("semantic_action_unsupported")),
            (json!({"action":"click", "targetId":"missing"}), "none", None),
        ] {
            let result = runtime.run_tool("action.interact", &args);
            assert_eq!(result["ok"], false);
            let evidence = &result["evidence"];
            if let Some(reason) = reason {
                assert_eq!(evidence["degradedReason"], reason);
            } else {
                assert_eq!(result["error"]["code"], "target_not_found");
                assert_eq!(evidence["targetId"], "missing");
            }
            assert_eq!(evidence["route"], route);
            assert_eq!(evidence["dispatchStage"], "before_dispatch");
            assert_eq!(evidence["dispatchPrimitiveAttempts"], 0);
            assert_eq!(evidence["dispatchPrimitiveAcknowledgements"], 0);
            assert_eq!(evidence.get("visualChangeObserved"), Some(&Value::Null));
            for key in ["dispatched", "partialDispatchPossible", "fallbackAttempted", "captureAttempted",
                "minimizedWakeAttempted", "intrusiveFallbackRequired", "verified"] {
                assert_eq!(evidence[key], false, "{args} {key}");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn failed_uia_route_retains_error_and_does_not_dispatch_messages() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        runtime.set_target("missing-uia", json!({
            "route": "uia", "windowHandleHash": "not-a-window", "automationId": "synthetic-missing"
        }).as_object().cloned().unwrap());
        let result = runtime.run_tool("action.interact", &json!({
            "action": "click", "targetId": "missing-uia", "executionMode": "auto", "timeoutMs": 50
        }));
        assert_eq!(result["ok"], json!(false));
        assert_eq!(result["evidence"]["route"], json!("uia-semantic"));
        assert_eq!(result["evidence"]["fallbackAttempted"], json!(false));
        assert_eq!(result["evidence"]["dispatched"], json!(false));
        assert_eq!(result["evidence"]["partialDispatchPossible"], json!(false));
        assert_eq!(result["evidence"]["dispatchPrimitiveAcknowledgements"], json!(0));
        assert!(result["error"]["message"].as_str().is_some_and(|message| !message.is_empty()));
    }

    #[test]
    fn provider_failure_retains_precise_route_and_partial_dispatch_evidence() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.click").unwrap();
        for partial in [false, true] {
            let mut payload = JsonObject::new();
            payload.insert("route".to_string(), json!("actual-provider-route"));
            payload.insert("dispatched".to_string(), if partial { Value::Null } else { json!(false) });
            payload.insert("partialDispatchPossible".to_string(), json!(partial));
            payload.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(usize::from(partial)));
            payload.insert("cleanupPrimitiveAttempts".to_string(), json!(usize::from(partial)));
            payload.insert("cleanupPrimitiveAcknowledgements".to_string(), json!(0));
            payload.insert("cleanupDispatchAcknowledged".to_string(), if partial { json!(false) } else { Value::Null });
            payload.insert("pendingReleaseCount".to_string(), json!(usize::from(partial)));
            payload.insert("inputStateVerified".to_string(), json!(false));
            if partial {
                payload.insert("cleanupErrors".to_string(), json!([{ "code": "target_not_found", "primitive": "release" }]));
            }
            let err = crate::providers::ProviderError::new("provider_action_failed", "fixture failure", payload);
            let result = runtime.interaction_provider_failure(&tool, crate::result::now_ms(), &err, "fallback-route", "Inspect target state.");
            assert_eq!(result["evidence"]["route"], json!("actual-provider-route"));
            assert_eq!(result["evidence"]["dispatched"], if partial { Value::Null } else { json!(false) });
            assert_eq!(result["evidence"]["partialDispatchPossible"], json!(partial));
            assert_eq!(result["evidence"]["dispatchPrimitiveAcknowledgements"], json!(usize::from(partial)));
            assert_eq!(result["evidence"]["cleanupPrimitiveAttempts"], json!(usize::from(partial)));
            assert_eq!(result["evidence"]["pendingReleaseCount"], json!(usize::from(partial)));
            assert_eq!(result["evidence"]["inputStateVerified"], json!(false));
            if partial {
                assert_eq!(result["evidence"]["cleanupErrors"][0]["code"], json!("target_not_found"));
            }
            assert_eq!(result["evidence"]["verified"], json!(false));
            assert_eq!(result["error"]["message"], json!("fixture failure"));
        }
    }

    fn legacy_observed_result(
        before: window::SessionSnapshot,
        after: window::SessionSnapshot,
        minimized_before: Option<bool>,
        minimized_after: Option<bool>,
    ) -> JsonObject {
        let mut provider = json!({
            "route": "win32-bg-message", "dispatched": true, "dispatchStage": "acknowledged",
            "dispatchPrimitiveAttempts": 2, "dispatchPrimitiveAcknowledgements": 2,
            "partialDispatchPossible": false, "verified": false, "visualChangeObserved": null,
            "fallbackAttempted": false, "dpiContextRestored": true,
        }).as_object().unwrap().clone();
        attach_session(&mut provider, before, after, minimized_before, minimized_after);
        json!({"ok": true, "data": provider, "evidence": {"provider": "fixture"}})
            .as_object().unwrap().clone()
    }

    #[test]
    fn legacy_action_session_observes_outer_changes_after_provider_acknowledgement() {
        let before = window::SessionSnapshot { foreground: Some(11), cursor: Some((10, 20)) };
        let after = window::SessionSnapshot { foreground: Some(22), cursor: Some((11, 20)) };
        let result = finish_legacy_action_observation(
            legacy_observed_result(before, before, Some(false), Some(false)),
            before, after, Some(false), Some(false),
        );
        println!("legacy-action-outer-probe={}", json!({"result": result}));
        assert_eq!(result["ok"], json!(true));
        for key in ["data", "evidence"] {
            let payload = result[key].as_object().unwrap();
            assert_eq!(payload["foregroundPreserved"], json!(false), "{key}");
            assert_eq!(payload["cursorPreserved"], json!(false), "{key}");
            assert_eq!(payload["foregroundChanged"], json!(true), "{key}");
            assert_eq!(payload["pointerMoved"], json!(true), "{key}");
            assert_eq!(payload["backgroundSafe"], json!(false), "{key}");
            assert_eq!(payload["providerObservation"]["foregroundPreserved"], json!(true));
            assert_eq!(payload["providerObservation"]["cursorPreserved"], json!(true));
            assert_eq!(payload["dispatched"], json!(true));
            assert_eq!(payload["dispatchPrimitiveAcknowledgements"], json!(2));
            assert_eq!(payload["verified"], json!(false));
            assert_eq!(payload["visualChangeObserved"], Value::Null);
        }
        for level in ["summary", "standard", "debug"] {
            let formatted = crate::result::apply_evidence_level(result.clone(), Some(level), None);
            assert_eq!(formatted["evidence"]["cursorPreserved"], json!(false));
            assert_eq!(formatted["evidence"]["backgroundSafe"], json!(false));
            assert_eq!(formatted["evidence"]["providerObservation"]["cursorPreserved"], json!(true));
            assert_eq!(formatted["evidence"]["dispatchPrimitiveAcknowledgements"], json!(2));
            assert_eq!(formatted["evidence"]["verified"], json!(false));
            assert_eq!(formatted.contains_key("data"), level != "summary");
        }
    }

    #[test]
    fn legacy_action_session_retains_changed_and_unknown_provider_intervals() {
        let outer = window::SessionSnapshot { foreground: Some(11), cursor: Some((10, 20)) };
        let changed = window::SessionSnapshot { foreground: Some(22), cursor: Some((11, 20)) };
        for (provider_before, provider_after) in [
            (outer, changed), (window::SessionSnapshot::default(), window::SessionSnapshot::default()),
        ] {
            let provider_observation = provider_after.observation_since(provider_before);
            let result = finish_legacy_action_observation(
                legacy_observed_result(provider_before, provider_after, Some(true), Some(false)),
                outer, outer, Some(false), Some(false),
            );
            println!("legacy-action-provider-probe={}", json!({"result": result}));
            for key in ["data", "evidence"] {
                let payload = result[key].as_object().unwrap();
                assert_eq!(payload["foregroundPreserved"], json!(true), "{key}");
                assert_eq!(payload["cursorPreserved"], json!(true), "{key}");
                assert_eq!(payload["backgroundSafe"], json!(false), "{key}");
                assert_eq!(payload["providerObservation"]["foregroundPreserved"],
                    json!(provider_observation.foreground_preserved));
                assert_eq!(payload["providerObservation"]["cursorPreserved"],
                    json!(provider_observation.cursor_preserved));
                assert_eq!(payload["providerObservation"]["windowStateChanged"], json!(true));
                assert_eq!(payload["providerObservation"]["wokeFromMinimized"], json!(true));
                assert_eq!(payload["dispatched"], json!(true));
                assert_eq!(payload["verified"], json!(false));
            }
        }
    }

    #[test]
    fn legacy_action_session_reports_outer_minimized_state_change() {
        let outer = window::SessionSnapshot { foreground: Some(11), cursor: Some((10, 20)) };
        let result = finish_legacy_action_observation(
            legacy_observed_result(outer, outer, Some(false), Some(false)),
            outer, outer, Some(true), Some(false),
        );
        println!("legacy-action-minimized-probe={}", json!({"result": result}));
        for key in ["data", "evidence"] {
            let payload = result[key].as_object().unwrap();
            assert_eq!(payload["windowMinimizedBefore"], json!(true), "{key}");
            assert_eq!(payload["windowMinimizedAfter"], json!(false), "{key}");
            assert_eq!(payload["windowStateChanged"], json!(true), "{key}");
            assert_eq!(payload["wokeFromMinimized"], json!(true), "{key}");
            assert_eq!(payload["minimizedWakeAttempted"], json!(false));
            assert_eq!(payload["providerObservation"]["windowStateChanged"], json!(false));
            assert_eq!(payload["foregroundPreserved"], json!(true));
            assert_eq!(payload["cursorPreserved"], json!(true));
            assert_eq!(payload["verified"], json!(false));
        }
    }

    #[test]
    fn legacy_action_session_preserves_failed_partial_dispatch_and_cleanup() {
        let before = window::SessionSnapshot { foreground: Some(11), cursor: Some((10, 20)) };
        let after = window::SessionSnapshot { foreground: Some(11), cursor: Some((11, 20)) };
        let mut provider = legacy_observed_result(before, before, Some(false), Some(false));
        let mut evidence = provider.remove("data").unwrap().as_object().unwrap().clone();
        evidence.insert("dispatched".to_string(), Value::Null);
        evidence.insert("dispatchStage".to_string(), json!("partial_or_unconfirmed"));
        evidence.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(1));
        evidence.insert("partialDispatchPossible".to_string(), json!(true));
        evidence.insert("cleanupPrimitiveAttempts".to_string(), json!(1));
        evidence.insert("cleanupPrimitiveAcknowledgements".to_string(), json!(0));
        evidence.insert("pendingReleaseCount".to_string(), json!(1));
        evidence.insert("cleanupErrors".to_string(), json!([{"code": "target_not_found"}]));
        provider.insert("ok".to_string(), json!(false));
        let original_error = json!({"code": "provider_action_failed", "message": "queue rejected"});
        provider.insert("error".to_string(), original_error.clone());
        provider.insert("evidence".to_string(), Value::Object(evidence));
        let result = finish_legacy_action_observation(provider, before, after, Some(false), Some(false));
        println!("legacy-action-failure-probe={}", json!({"result": result}));
        assert_eq!(result["ok"], json!(false));
        assert_eq!(result["error"], original_error);
        assert!(!result.contains_key("data"));
        let evidence = result["evidence"].as_object().unwrap();
        assert_eq!(evidence["cursorPreserved"], json!(false));
        assert_eq!(evidence["backgroundSafe"], json!(false));
        assert_eq!(evidence["providerObservation"]["cursorPreserved"], json!(true));
        assert_eq!(evidence["dispatched"], Value::Null);
        assert_eq!(evidence["dispatchStage"], json!("partial_or_unconfirmed"));
        assert_eq!(evidence["dispatchPrimitiveAcknowledgements"], json!(1));
        assert_eq!(evidence["partialDispatchPossible"], json!(true));
        assert_eq!(evidence["cleanupPrimitiveAttempts"], json!(1));
        assert_eq!(evidence["pendingReleaseCount"], json!(1));
        assert_eq!(evidence["cleanupErrors"][0]["code"], json!("target_not_found"));
        assert_eq!(evidence["verified"], json!(false));
    }

    #[test]
    fn legacy_action_session_keeps_stable_control_and_router_failure_defaults() {
        let outer = window::SessionSnapshot { foreground: Some(11), cursor: Some((10, 20)) };
        let stable = finish_legacy_action_observation(
            legacy_observed_result(outer, outer, Some(false), Some(false)),
            outer, outer, Some(false), Some(false),
        );
        for key in ["data", "evidence"] {
            let payload = stable[key].as_object().unwrap();
            assert_eq!(payload["backgroundSafe"], json!(true));
            assert_eq!(payload["dispatched"], json!(true));
            assert_eq!(payload["verified"], json!(false));
            assert!(!payload.contains_key("providerObservation"));
        }
        let original_error = json!({"code": "target_not_found", "message": "missing target"});
        let rejected = finish_legacy_action_observation(
            json!({"ok": false, "error": original_error, "evidence": {}}).as_object().unwrap().clone(),
            outer, outer, None, None,
        );
        assert_eq!(rejected["error"], original_error);
        assert!(!rejected.contains_key("data"));
        assert_eq!(rejected["evidence"]["route"], json!("none"));
        assert_eq!(rejected["evidence"]["dispatched"], json!(false));
        assert_eq!(rejected["evidence"]["verified"], json!(false));
        assert_eq!(rejected["evidence"]["windowStateChanged"], Value::Null);
        assert!(!rejected["evidence"].as_object().unwrap().contains_key("providerObservation"));
    }

    #[test]
    fn legacy_actions_dispatch_the_observed_target_even_if_the_cache_entry_is_replaced() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let args = json!({"targetId":"  edit\t", "value":"fixture", "direction":"up"});
        let args = args.as_object().unwrap();
        let check = |target: &JsonObject| -> Result<JsonObject, ProviderError> {
            assert_eq!(target["windowHandleHash"], "synthetic-original");
            Ok(json!({"route":"uia-semantic", "dispatched":true, "verified":false})
                .as_object().unwrap().clone())
        };
        let ops = LegacySemanticUiaOps {
            invoke: &|target, _| check(target),
            scroll: &|target, _, _, _| check(target),
            set_value: &|target, _, _| check(target),
            select: &|target, _, _| check(target),
        };
        for name in ["action.click", "action.scroll", "action.setValue", "action.select"] {
            let tool = crate::catalog::tool_by_name(name).unwrap();
            let start = crate::result::now_ms();
            runtime.set_target("edit", json!({"route":"uia", "windowHandleHash":"synthetic-original"})
                .as_object().unwrap().clone());
            let result = runtime.observe_legacy_action(args, |target| {
                runtime.set_target("edit", json!({"route":"uia", "windowHandleHash":"synthetic-replacement"})
                    .as_object().unwrap().clone());
                match name {
                    "action.click" => runtime.action_click_dispatch_with_uia(&tool, start, args, target, &ops),
                    "action.scroll" => runtime.action_scroll_dispatch_with_uia(&tool, start, args, target, &ops),
                    "action.setValue" => runtime.action_set_value_dispatch_with_uia(&tool, start, args, target, &ops),
                    _ => runtime.action_select_dispatch_with_uia(&tool, start, args, target, &ops),
                }
            });
            assert_eq!(result["ok"], true, "{name}: {result:?}");
            assert_eq!(result["evidence"]["dispatched"], true);
            assert_eq!(result["evidence"]["verified"], false);
            assert_eq!(result["evidence"]["visualChangeObserved"], Value::Null);
            assert_eq!(runtime.get_target("edit").unwrap()["windowHandleHash"], "synthetic-replacement");
        }
    }

    #[test]
    fn legacy_router_failure_reports_no_dispatch_with_session_observations() {
        let mut env = crate::types::RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS".to_string(), "1".to_string());
        let runtime = Runtime::new(env);
        for tool in ["action.click", "action.scroll", "action.setValue", "action.select"] {
            let args = match tool {
                "action.click" => json!({ "targetId": "missing" }),
                "action.scroll" => json!({ "targetId": "missing", "direction": "left" }),
                _ => json!({ "targetId": "missing", "value": "fixture" }),
            };
            let result = runtime.run_tool(tool, &args);
            assert_eq!(result["ok"], json!(false));
            assert_eq!(result["evidence"]["route"], json!("none"));
            assert_eq!(result["evidence"]["dispatched"], json!(false));
            assert_eq!(result["evidence"]["partialDispatchPossible"], json!(false));
            assert_eq!(result["evidence"]["verified"], json!(false));
            assert!(result["evidence"].get("foregroundPreserved").is_some());
            assert!(result["evidence"].get("cursorPreserved").is_some());
        }
    }

    #[cfg(windows)]
    fn frame(width: u32, height: u32, color: [u8; 4]) -> screenshot::InMemoryFrame {
        screenshot::InMemoryFrame {
            route: "wgc-d3d11", degraded_reason: None, wgc_error: None,
            wgc_runtime_lifetime: None,
            wgc_cleanup: None,
            width, height, left: 0, top: 0, rgba: color.repeat((width * height) as usize),
            all_black: false,
            session_observation: window::SessionObservation::default(),
            window_minimized_before: Some(false), window_minimized_after: Some(false),
            minimized_strategy: screenshot::MinimizedStrategy::ReportOnly, window_wake: None,
            print_window_source_dimensions: None,
            print_window_worker: None,
            frame_byte_budget: None,
            capture_cursor: false, wgc_observation: Default::default(),
        }
    }

    #[test]
    fn interaction_window_state_keeps_wake_history_separate_from_net_change() {
        let wake = window::BackgroundWakeOutcome {
            identity_phase: crate::providers::window::WakeIdentityPhase::Readback, identity_matched: Some(true),
            was_minimized: true, still_minimized: false, foreground_preserved: Some(false), cursor_preserved: Some(true),
            applied: true, z_order_lowered: true, z_order_at_bottom: Some(true),
            z_order_above_shell: None, settled_z_order: (None, None), error: Some("foreground changed".to_string()),
        };
        for (after, changed) in [(Some(true), Some(false)), (Some(false), Some(true)), (None, None)] {
            let mut payload = json!({"dispatched":false,"verified":false}).as_object().unwrap().clone();
            attach_interaction_window_state(&mut payload, Some(true), after, Some(&wake));
            assert_eq!(payload["windowMinimizedBefore"], true);
            assert_eq!(payload["windowMinimizedAfter"], json!(after));
            assert_eq!(payload["windowStateChanged"], json!(changed));
            assert_eq!(payload["minimizedWakeAttempted"], true);
            assert_eq!(payload["minimizedWakeApplied"], true);
            assert_eq!(payload["wokeFromMinimized"], true);
            assert_eq!(payload["wakeForegroundPreserved"], false);
            assert_eq!(payload["wakeError"], "foreground changed");
            assert_eq!(payload["dispatched"], false);
            assert_eq!(payload["verified"], false);
        }
        let mut payload = JsonObject::new();
        attach_interaction_window_state(&mut payload, Some(true), Some(false), None);
        assert_eq!(payload["minimizedWakeAttempted"], false);
        assert_eq!(payload["minimizedWakeApplied"], false);
        assert_eq!(payload["wokeFromMinimized"], true);
        assert_eq!(payload["windowStateChanged"], true);
    }

    #[cfg(windows)]
    #[test]
    fn interaction_window_state_masks_top_identity_loss_and_keeps_child_only_state() {
        for (scope, cleanup, expected_after) in [
            ("top_level_thread_process", false, None),
            ("top_level_thread_process", true, None),
            ("thread_process", false, Some(false)),
            ("thread_process", true, Some(false)),
        ] {
            let failure = json!({"targetIdentityScope":scope, "targetIdentityMatched":false});
            let mut payload = json!({
                "dispatched":null, "dispatchPrimitiveAcknowledgements":1, "verified":false,
                "backgroundSafe":false, "pendingReleaseCount":1,
            }).as_object().unwrap().clone();
            if cleanup {
                payload.insert("targetIdentityScope".into(), json!("thread_process"));
                payload.insert("targetIdentityMatched".into(), json!(true));
                payload.insert("cleanupErrors".into(), json!([failure]));
            } else {
                payload.extend(failure.as_object().unwrap().clone());
            }
            attach_interaction_window_state(&mut payload, Some(true), Some(false), None);
            assert_eq!(payload["windowMinimizedBefore"], true);
            assert_eq!(payload["windowMinimizedAfter"], json!(expected_after));
            assert_eq!(payload["windowStateChanged"], json!(expected_after.map(|after| !after)));
            assert_eq!(payload["dispatched"], Value::Null);
            assert_eq!(payload["dispatchPrimitiveAcknowledgements"], 1);
            assert_eq!(payload["pendingReleaseCount"], 1);
            assert_eq!(payload["backgroundSafe"], false);
            assert_eq!(payload["verified"], false);
        }
    }

    #[cfg(windows)]
    #[test]
    fn minimized_action_blocks_preserve_wake_outcome_without_capture_or_dispatch() {
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        let unsafe_wake = window::BackgroundWakeOutcome {
            identity_phase: crate::providers::window::WakeIdentityPhase::Readback, identity_matched: Some(true),
            was_minimized: true, still_minimized: false, foreground_preserved: Some(false), cursor_preserved: Some(true),
            applied: true, z_order_lowered: true, z_order_at_bottom: Some(true),
            z_order_above_shell: None, settled_z_order: (None, None), error: Some("foreground changed".into()),
        };
        let outer = window::SessionObservation { foreground_preserved: Some(true), cursor_preserved: Some(true) };
        let cursor_change = window::BackgroundWakeOutcome {
            cursor_preserved: Some(false), foreground_preserved: Some(true), error: None, ..unsafe_wake.clone()
        };
        let owner_change = window::BackgroundWakeOutcome {
            identity_phase: window::WakeIdentityPhase::AfterSettle, identity_matched: Some(false),
            foreground_preserved: Some(true), error: Some("owner changed".into()), ..unsafe_wake.clone()
        };
        let raised = window::BackgroundWakeOutcome {
            identity_phase: window::WakeIdentityPhase::AfterSettle, foreground_preserved: Some(true),
            settled_z_order: (Some(false), Some(false)), error: Some("placement changed".into()), ..unsafe_wake.clone()
        };
        for (strategy, reason, wake) in [
            ("report_only", "minimized_no_frame", None),
            ("background_wake", "minimized_wake_failed", Some(&unsafe_wake)),
            ("background_wake", "minimized_wake_failed", Some(&cursor_change)),
            ("background_wake", "minimized_wake_failed", Some(&owner_change)),
            ("background_wake", "minimized_wake_failed", Some(&raised)),
        ] {
            let mut result = minimized_action_blocked(&tool, crate::result::now_ms(), strategy);
            assert_eq!(result["error"]["code"], "provider_unavailable");
            let evidence = result.get_mut("evidence").unwrap().as_object_mut().unwrap();
            attach_interaction_window_state(evidence, Some(true), Some(wake.is_none()), wake);
            attach_interaction_session(evidence, outer, false);
            assert_eq!(evidence["minimizedStrategy"], strategy);
            assert_eq!(evidence["degradedReason"], reason);
            assert_eq!(evidence["minimizedWakeApplied"], wake.is_some());
            if wake == Some(&raised) {
                assert_eq!(evidence["wakeZOrderBoundary"], "absolute_bottom");
                assert_eq!(evidence["wakeSettledZOrder"]["boundary"], "unconfirmed");
            }
            if wake == Some(&owner_change) {
                assert_eq!(evidence["windowStateChanged"], Value::Null);
                assert_eq!(evidence["windowMinimizedAfter"], Value::Null);
                assert_eq!(evidence["wakeTargetIdentityMatched"], false);
            } else {
                assert_eq!(evidence["windowStateChanged"], wake.is_some());
            }
            assert_eq!(evidence["backgroundSafe"], wake.is_none());
            assert_eq!(evidence["foregroundPreserved"], true);
            assert_eq!(evidence["cursorPreserved"], true);
            if let Some(wake) = wake {
                assert!(!wake.safe_to_continue());
                assert_eq!(evidence["wakeForegroundPreserved"], json!(wake.foreground_preserved));
                assert_eq!(evidence["wakeCursorPreserved"], json!(wake.cursor_preserved));
                assert_eq!(evidence.get("wakeError").and_then(Value::as_str), wake.error.as_deref());
            }
            assert_eq!(evidence["route"], "none");
            assert_eq!(evidence["captureRoute"], "none");
            assert_eq!(evidence["dispatchStage"], "before_dispatch");
            assert_eq!(evidence["dispatchPrimitiveAttempts"], 0);
            assert_eq!(evidence["dispatchPrimitiveAcknowledgements"], 0);
            assert_eq!(evidence["visualChangeObserved"], Value::Null);
            for key in ["captureAttempted", "captureProduced", "dispatched", "partialDispatchPossible",
                "fallbackAttempted", "intrusiveFallbackRequired", "verified"] {
                assert_eq!(evidence[key], false, "{key}");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn restored_target_must_match_before_dispatch_with_or_without_visual_checks() {
        use windows::Win32::Foundation::HWND;
        let owner = (HWND(std::ptr::dangling_mut()), window::TargetIdentity { thread: 11, process: 22 });
        let wake = window::BackgroundWakeOutcome {
            identity_phase: window::WakeIdentityPhase::AfterSettle, identity_matched: Some(true),
            was_minimized: true, still_minimized: false, foreground_preserved: Some(true), cursor_preserved: Some(true),
            applied: true, z_order_lowered: true, z_order_at_bottom: Some(true), z_order_above_shell: None, settled_z_order: (Some(true), None), error: None,
        };
        for verify in [false, true] {
            for observed in [
                None, Some((HWND::default(), owner.1)),
                Some((owner.0, window::TargetIdentity { thread: 12, ..owner.1 })),
                Some((owner.0, window::TargetIdentity { process: 23, ..owner.1 })),
            ] {
                let err = interaction_preflight(Some(owner), verify, || observed, |_| unreachable!(), observed.map(|_| false)).err().unwrap();
                assert_eq!(err.code, "target_not_found");
                let mut evidence = err.payload;
                attach_interaction_window_state(&mut evidence, Some(true), Some(false), Some(&wake));
                assert_eq!(evidence["visualTargetIdentityPhase"], "after_wake");
                assert!(!evidence.contains_key("windowMinimizedAtWakeRecheck"));
                assert_eq!(evidence["visualTargetIdentityMatched"], json!(observed.map(|_| false)));
                assert_eq!(evidence["minimizedWakeApplied"], true);
                assert_eq!(evidence["wakeTargetIdentityMatched"], true);
                assert_eq!(evidence["dispatchPrimitiveAttempts"], 0);
                for key in ["captureAttempted", "dispatched", "verified", "backgroundSafe", "fallbackAttempted"] {
                    assert_eq!(evidence[key], false, "{key}");
                }
                for key in ["windowMinimizedAfter", "windowStateChanged", "visualChangeObserved"] {
                    assert_eq!(evidence[key], Value::Null, "{key}");
                }
            }
            for minimized in [None, Some(true)] {
                let error = interaction_preflight(Some(owner), verify, || Some(owner), |_| unreachable!(), minimized)
                    .err().expect("blocked wake must retain its recheck sample");
                assert_eq!(error.code, "provider_unavailable");
                let mut ev = error.payload;
                // A later restore must not erase the reason dispatch was blocked.
                attach_interaction_window_state(&mut ev, Some(true), Some(false), Some(&wake));
                attach_interaction_session(&mut ev, window::SessionObservation {
                    foreground_preserved: Some(true), cursor_preserved: Some(true),
                }, false);
                assert_eq!(ev["degradedReason"], "minimized_wake_failed");
                assert_eq!(ev["visualTargetIdentityMatched"], true);
                assert_eq!(ev["visualTargetIdentityPhase"], "after_wake");
                assert_eq!(ev.get("windowMinimizedAtWakeRecheck"), Some(&json!(minimized)));
                assert_eq!(ev["windowMinimizedAfter"], false);
                assert_eq!(ev["windowStateChanged"], true);
                assert_eq!(ev["minimizedWakeApplied"], true);
                assert_eq!(ev["wakeSettledZOrder"]["boundary"], "absolute_bottom");
                assert_eq!(ev["foregroundPreserved"], true);
                assert_eq!(ev["cursorPreserved"], true);
                assert_eq!(ev["dispatchPrimitiveAttempts"], 0);
                assert_eq!(ev["dispatchPrimitiveAcknowledgements"], 0);
                assert_eq!(ev.get("visualChangeObserved"), Some(&Value::Null));
                for field in ["backgroundSafe", "captureAttempted", "dispatched", "verified", "fallbackAttempted"] {
                    assert_eq!(ev[field], false, "{field}");
                }
            }
            let (top, baseline) = interaction_preflight(Some(owner), verify, || Some(owner), |target| {
                assert!(target == owner);
                assert!(verify);
                let mut sample = frame(1, 1, [1, 2, 3, 255]);
                sample.session_observation = window::SessionObservation { foreground_preserved: Some(true), cursor_preserved: Some(true) };
                Ok(sample)
            }, Some(false)).unwrap();
            assert!(top == Some(owner));
            assert_eq!(baseline.is_some(), verify);
        }
        let (top, baseline) = interaction_preflight(None, false, || unreachable!(), |_| unreachable!(), None).unwrap();
        assert!(top.is_none() && baseline.is_none());
    }

    #[cfg(windows)]
    #[test]
    fn live_interaction_recheck_blocks_reminimized_window_after_settled_wake() {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, IsIconic, ShowWindow, SW_SHOWMINNOACTIVE,
            WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW,
        };
        use windows::core::w;

        struct Window(HWND);
        impl Drop for Window {
            fn drop(&mut self) {
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }
        let before = window::SessionSnapshot::capture();
        let target = Window(unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE, w!("STATIC"), w!("WCM wake recheck"),
                WS_OVERLAPPEDWINDOW, 140, 140, 120, 80, None, None, None, None,
            )
        }.unwrap());
        let hwnd = target.0;
        let hash = window::hash_handle_from_hwnd(hwnd);
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWMINNOACTIVE) };
        let initial = window::is_window_minimized(&hash);
        assert_eq!(initial, Some(true));
        let (owner, wake) = window::wake_interaction_target(&hash).unwrap();
        assert!(wake.applied && wake.safe_to_continue(), "{wake:?}");
        assert!(!unsafe { IsIconic(hwnd) }.as_bool());
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWMINNOACTIVE) };
        let error = interaction_preflight(
            owner, true, || window::visual_target_by_hash(&hash), |_| panic!("unexpected capture"),
            window::is_window_minimized(&hash),
        ).err().expect("re-minimization must block dispatch");
        let mut evidence = error.payload;
        attach_interaction_window_state(&mut evidence, initial, window::is_window_minimized(&hash), Some(&wake));
        assert!(unsafe { IsIconic(hwnd) }.as_bool());
        drop(target);
        let after = window::SessionSnapshot::capture();
        attach_interaction_session(&mut evidence, after.observation_since(before), false);
        eprintln!("wake-recheck={evidence:?} before={before:?} after={after:?}");
        assert_eq!(evidence["degradedReason"], "minimized_wake_failed");
        assert_eq!(evidence["wakeSettledMinimized"], false);
        for key in ["windowMinimizedBefore", "minimizedWakeApplied", "windowMinimizedAtWakeRecheck",
            "windowMinimizedAfter", "foregroundPreserved", "cursorPreserved"] {
            assert_eq!(evidence[key], true, "{key}");
        }
        for key in ["windowStateChanged", "captureAttempted", "dispatched", "verified"] {
            assert_eq!(evidence[key], false, "{key}");
        }
        assert_eq!(evidence["dispatchPrimitiveAttempts"], 0);
        assert_eq!(evidence["dispatchPrimitiveAcknowledgements"], 0);
        assert_eq!(evidence.get("visualChangeObserved"), Some(&Value::Null));
        assert_eq!(before, after);
    }

    #[cfg(windows)]
    #[test]
    fn minimized_visual_baseline_blocks_dispatch_and_retains_samples() {
        let owner = (windows::Win32::Foundation::HWND::default(), window::TargetIdentity { thread: 11, process: 22 });
        for wake in [None, Some(owner)] {
            for (reason, after) in [("minimized_no_frame", Some(false)), ("capture_failed", Some(true))] {
                let capture = |_| {
                    let mut error = ProviderError::unavailable("baseline failed");
                    error.payload = json!({
                        "degradedReason": reason, "windowMinimizedAfter": after,
                        "foregroundPreserved": true, "cursorPreserved": false, "backgroundSafe": false,
                        "captureAttempted": reason != "minimized_no_frame",
                    }).as_object().cloned().unwrap();
                    Err(error)
                };
                let error = interaction_preflight(wake, true, || Some(owner), capture, Some(false))
                    .err().expect("minimized baseline permitted dispatch");
                let ev = error.payload;
                assert_eq!(ev["dispatchPrimitiveAttempts"], 0);
                assert_eq!(ev["dispatched"], false);
                assert_eq!(ev["verified"], false);
                assert_eq!(ev["visualTargetIdentityMatched"], true);
                let sample = &ev["verification"]["error"]["evidence"];
                assert_eq!(sample["degradedReason"], reason);
                assert_eq!(sample["windowMinimizedAfter"], json!(after));
                assert_eq!(sample["foregroundPreserved"], true);
                assert_eq!(sample["cursorPreserved"], false);
                assert!(!visual_capture_samples_safe(&ev));
            }
            let mut baseline = frame(1, 1, [1, 2, 3, 255]);
            baseline.window_minimized_after = Some(true);
            let error = interaction_preflight(wake, true, || Some(owner), |_| Ok(baseline), Some(false))
                .err().expect("target minimized after readback");
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
            assert_eq!(error.payload["verification"]["beforeCapture"]["windowMinimizedAfter"], true);
        }
        let unavailable = |_| Err(ProviderError::unavailable("ordinary capture failure"));
        assert!(interaction_preflight(None, true, || Some(owner), unavailable, None).unwrap().1.is_some());
    }

    #[cfg(windows)]
    #[test]
    fn visual_baseline_session_loss_blocks_messages_even_if_capture_failed() {
        let owner = (windows::Win32::Foundation::HWND::default(), window::TargetIdentity { thread: 11, process: 22 });
        let outer = window::SessionObservation { foreground_preserved: Some(true), cursor_preserved: Some(true) };
        for wake in [None, Some(owner)] {
            for (foreground, cursor) in [(Some(false), Some(true)), (Some(true), Some(false)), (None, Some(true)), (Some(true), None)] {
                let session = window::SessionObservation { foreground_preserved: foreground, cursor_preserved: cursor };
                let mut baseline = frame(1, 1, [1, 2, 3, 255]);
                baseline.session_observation = session;
                let mut failure = ProviderError::unavailable("baseline timeout");
                failure.payload.insert("captureAttempted".into(), json!(true));
                session.attach(&mut failure.payload, true);
                for sample in [Ok(baseline), Err(failure)] {
                    let failed = sample.is_err();
                    let error = interaction_preflight(wake, true, || Some(owner), |_| sample, Some(false))
                        .err().expect("unsafe baseline permitted dispatch");
                    let mut ev = error.payload;
                    attach_interaction_session(&mut ev, outer, false);
                    assert_eq!(ev["degradedReason"], "baseline_session_unconfirmed");
                    assert_eq!(ev["dispatchStage"], "before_dispatch");
                    assert_eq!(ev["dispatchPrimitiveAttempts"], 0);
                    assert_eq!(ev["dispatchPrimitiveAcknowledgements"], 0);
                    for key in ["dispatched", "verified", "backgroundSafe", "fallbackAttempted", "observationCompleted"] {
                        assert_eq!(ev[key], false, "{key}");
                    }
                    assert_eq!(ev.get("visualChangeObserved"), Some(&Value::Null));
                    let check = &ev["verification"];
                    let read = if failed {
                        assert_eq!(check["error"]["message"], "baseline timeout");
                        &check["error"]["evidence"]
                    } else {
                        assert_eq!(check["beforeCapture"]["captureProduced"], true);
                        &check["beforeCapture"]
                    };
                    assert_eq!(read["captureAttempted"], true);
                    assert_eq!(read["foregroundPreserved"], json!(foreground));
                    assert_eq!(read["cursorPreserved"], json!(cursor));
                }
            }
            let mut error = ProviderError::unavailable("capture failed with preserved session");
            outer.attach(&mut error.payload, true);
            error.payload.insert("captureAttempted".into(), json!(true));
            for missing in ["foregroundPreserved", "cursorPreserved", "both"] {
                let mut incomplete = error.clone();
                for key in ["foregroundPreserved", "cursorPreserved"] {
                    if missing == key || missing == "both" {
                        incomplete.payload.remove(key);
                    }
                }
                let blocked = interaction_preflight(wake, true, || Some(owner), |_| Err(incomplete), Some(false))
                    .err().expect("incomplete samples permitted dispatch");
                assert_eq!(blocked.payload["backgroundSafe"], false);
                assert_eq!(blocked.payload["dispatched"], false);
            }
            let (_, baseline) = interaction_preflight(wake, true, || Some(owner), |_| Err(error), Some(false)).unwrap();
            assert!(baseline.unwrap().1.is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn failed_visual_followup_preserves_baseline_and_does_not_erase_dispatch() {
        let owner = (windows::Win32::Foundation::HWND::default(), window::TargetIdentity { thread: 11, process: 22 });
        let outer = window::SessionObservation { foreground_preserved: Some(true), cursor_preserved: Some(true) };
        let mut before = frame(1, 1, [1, 2, 3, 255]);
        before.session_observation = outer;
        let mut error = ProviderError::unavailable("followup timeout");
        window::SessionObservation { cursor_preserved: Some(false), ..outer }.attach(&mut error.payload, true);
        let report = observe_interaction_after(&before, owner, || Some(owner), |_| Err(error), 0.01);
        assert_eq!(report["beforeCapture"], json!(before.capture_evidence()));
        assert_eq!(report["stage"], "after");
        assert_eq!(report["error"]["message"], "followup timeout");
        assert_eq!(report["error"]["evidence"]["cursorPreserved"], false);
        assert_eq!(report["visualChangeObserved"], Value::Null);
        assert_eq!(report["verified"], false);
        let mut payload = json!({"verification":report,"dispatched":true}).as_object().unwrap().clone();
        attach_interaction_session(&mut payload, outer, false);
        assert_eq!(payload["dispatched"], true);
        assert_eq!(payload["backgroundSafe"], false);
    }

    #[cfg(windows)]
    #[test]
    fn fallback_target_loss_blocks_dispatch_even_if_later_samples_match() {
        let owner = (windows::Win32::Foundation::HWND::default(), window::TargetIdentity { thread: 11, process: 22 });
        for matched in [None, Some(false)] {
            let capture = |target| {
                assert!(target == owner);
                Err(screenshot::fallback_identity_error(matched))
            };
            let error = interaction_preflight(None, true, || Some(owner), capture, None).err().unwrap();
            assert_eq!(error.payload["dispatched"], false);
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
            assert_eq!(error.payload["beforeCapture"]["visualTargetIdentityPhase"], "before_fallback");
            let report = observe_interaction_after(&frame(1, 1, [1, 2, 3, 255]), owner, || Some(owner), capture, 0.01);
            assert_eq!(report["visualTargetIdentityMatched"], json!(matched));
            assert_eq!(report["afterCapture"]["visualTargetIdentityPhase"], "before_fallback");
            assert_eq!(report["visualChangeObserved"], Value::Null);
        }
    }

    #[cfg(windows)]
    #[test]
    fn visual_baseline_loss_blocks_dispatch_and_preserves_capture_progress() {
        let owner = (windows::Win32::Foundation::HWND::default(), window::TargetIdentity { thread: 11, process: 22 });
        let missing = interaction_preflight(None, true, || None, |_| unreachable!(), None).err().unwrap();
        assert_eq!(missing.payload["visualTargetIdentityPhase"], "before_baseline");
        assert_eq!(missing.payload["captureAttempted"], false);
        let other = (owner.0, window::TargetIdentity { thread: 11, process: 33 });
        for observed in [None, Some(other)] {
            for failed in [true, false] {
                let mut targets = [Some(owner), observed].into_iter();
                let err = interaction_preflight(None, true, || targets.next().unwrap(), |_| {
                    if failed {
                        let mut err = ProviderError::unavailable("capture stopped");
                        err.payload.insert("captureAttempted".into(), json!(true));
                        err.payload.insert("wgcError".into(), json!("timeout"));
                        Err(err)
                    } else { Ok(frame(1, 1, [1, 2, 3, 255])) }
                }, None).err().unwrap();
                let mut evidence = err.payload;
                attach_interaction_window_state(&mut evidence, Some(true), Some(false), None);
                assert_eq!(evidence["visualTargetIdentityMatched"], json!(observed.map(|_| false)));
                assert_eq!(evidence["visualTargetIdentityPhase"], "after_baseline");
                assert_eq!(evidence["captureAttempted"], true);
                assert_eq!(evidence["captureOutputDelivered"], false);
                for key in ["captureReliable", "captureOutputDelivered", "backgroundSafe"] {
                    assert_eq!(evidence["beforeCapture"][key], false, "{key}");
                }
                for key in ["windowMinimizedAfter", "windowStateChanged", "wokeFromMinimized"] {
                    assert_eq!(evidence["beforeCapture"][key], Value::Null, "{key}");
                }
                assert_eq!(evidence["dispatchStage"], "before_dispatch");
                assert_eq!(evidence["dispatchPrimitiveAttempts"], 0);
                for key in ["dispatched", "verified", "backgroundSafe", "captureReliable", "fallbackAttempted"] {
                    assert_eq!(evidence[key], false, "{key}");
                }
                for key in ["windowMinimizedAfter", "windowStateChanged", "wokeFromMinimized", "visualChangeObserved"] {
                    assert_eq!(evidence[key], Value::Null, "{key}");
                }
                if failed {
                    assert_eq!(evidence["beforeCapture"]["wgcError"], "timeout");
                    assert_eq!(evidence["beforeCapture"]["error"]["message"], "capture stopped");
                } else {
                    assert_eq!(evidence["captureProduced"], true);
                    assert_eq!(evidence["captureFrameReadbackCompleted"], true);
                    assert_eq!(evidence["captureRoute"], "wgc-d3d11");
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn visual_followup_loss_prevents_difference_without_erasing_dispatch() {
        let owner = (windows::Win32::Foundation::HWND::default(), window::TargetIdentity { thread: 11, process: 22 });
        let other = (owner.0, window::TargetIdentity { thread: 33, process: 22 });
        let mut sample = frame(1, 1, [1, 2, 3, 255]);
        sample.session_observation = window::SessionObservation { foreground_preserved: Some(true), cursor_preserved: Some(true) };
        let (_, baseline) = interaction_preflight(None, true, || Some(owner), |_| Ok(sample), None).unwrap();
        let (_, before) = baseline.unwrap();
        let before = before.unwrap();
        let capture = |target| { assert!(target == owner); Ok(frame(1, 1, [200, 2, 3, 255])) };
        for observed in [None, Some(other)] {
            for early in [true, false] {
                let mut targets = [if early { observed } else { Some(owner) }, observed].into_iter();
                let report = observe_interaction_after(&before, owner, || targets.next().unwrap(),
                    |hwnd| { assert!(!early); capture(hwnd) }, 0.01);
                assert_eq!(report["visualTargetIdentityMatched"], json!(observed.map(|_| false)));
                assert_eq!(report["status"], "unavailable");
                assert_eq!(report["captureAttempted"], !early);
                assert_eq!(report["visualChangeObserved"], Value::Null);
                assert_eq!(report["verified"], false);
                assert_eq!(report["beforeCapture"]["captureProduced"], true);
                assert_eq!(report["beforeCapture"]["captureOutputDelivered"], true);
                assert_eq!(report["beforeCapture"]["captureReliable"], true);
                assert_eq!(report["captureOutputDelivered"], false);
                assert_eq!(report.contains_key("afterCapture"), !early);
                if !early {
                    assert_eq!(report["afterCapture"]["captureProduced"], true);
                    assert_eq!(report["afterCapture"]["captureFrameReadbackCompleted"], true);
                    for key in ["captureReliable", "captureOutputDelivered", "backgroundSafe"] {
                        assert_eq!(report["afterCapture"][key], false, "{key}");
                    }
                    assert_eq!(report["afterCapture"]["windowMinimizedAfter"], Value::Null);
                }
                let mut payload = json!({"verification":report, "dispatched":true}).as_object().unwrap().clone();
                attach_interaction_window_state(&mut payload, Some(false), Some(true), None);
                assert_eq!(payload["dispatched"], true);
                assert_eq!(payload["windowStateChanged"], Value::Null);
                assert_eq!(payload["backgroundSafe"], false);
            }
        }
        let report = observe_interaction_after(&before, owner, || Some(owner), capture, 0.01);
        assert_eq!(report["visualChangeObserved"], true);
        assert_eq!(report["verified"], false);
    }

    #[cfg(windows)]
    #[test]
    fn frame_capture_samples_constrain_background_safety_even_with_preserved_outer_endpoints() {
        let outer = window::SessionObservation { foreground_preserved: Some(true), cursor_preserved: Some(true) };
        let mut safe = frame(1, 1, [20, 200, 20, 255]);
        safe.session_observation = outer;
        let mut changed = safe.clone();
        changed.session_observation.foreground_preserved = Some(false);
        let mut unknown = safe.clone();
        unknown.session_observation.cursor_preserved = None;
        let error = crate::providers::ProviderError::unavailable("no session sample");
        for (check, expected) in [
            (frame_diff_observation(&safe, &safe, 0.01), true),
            (frame_diff_observation(&changed, &safe, 0.01), false),
            (frame_diff_observation(&safe, &unknown, 0.01), false),
            (skipped_visual_observation(&changed, Some(true)), false),
            (skipped_visual_observation(&safe, Some(false)), true),
            (failed_visual_observation("before", &error), false),
        ] {
            for (provider_safe, intrusive) in [(true, false), (false, false), (true, true)] {
                let mut payload = json!({"verification":check,"backgroundSafe":provider_safe})
                    .as_object().unwrap().clone();
                attach_interaction_session(&mut payload, outer, intrusive);
                assert_eq!(payload["backgroundSafe"], json!(expected && provider_safe && !intrusive));
                assert_eq!(payload["foregroundPreserved"], json!(true));
                assert_eq!(payload["cursorPreserved"], json!(true));
                assert_eq!(payload["verification"], json!(check));
            }
        }
        let mut no_capture = json!({"verification":{"method":"frame-diff-observation","status":"not_performed"}})
            .as_object().unwrap().clone();
        attach_interaction_session(&mut no_capture, outer, false);
        assert_eq!(no_capture["backgroundSafe"], json!(true));
    }

    #[cfg(windows)]
    #[test]
    fn visual_action_discards_an_older_wgc_followup_without_erasing_dispatch() {
        let mut before = frame(1, 1, [20, 200, 20, 255]);
        let outer = window::SessionObservation { foreground_preserved: Some(true), cursor_preserved: Some(true) };
        before.session_observation = outer;
        before.wgc_observation.composed_100ns = Some(100);
        for size in [1, 2] {
            let mut after = frame(size, size, [20, 20, 240, 255]);
            after.session_observation = outer;
            after.wgc_observation.composed_100ns = Some(99);
            after.session_observation.cursor_preserved = Some(false);
            let report = frame_diff_observation(&before, &after, 0.01);
            assert_eq!(report["reason"], "older_wgc_composition");
            assert_eq!(report["status"], "unavailable");
            assert_eq!(report["observationCompleted"], false);
            assert_eq!(report["verified"], false);
            assert_eq!(report["afterCapture"]["cursorPreserved"], false);
            for key in ["visualChangeObserved", "resized", "changeRatioMet", "changedPixels"] {
                assert_eq!(report[key], Value::Null);
            }
            let mut payload = json!({"verification":report, "dispatched":true}).as_object().unwrap().clone();
            attach_interaction_window_state(&mut payload, Some(false), Some(false), None);
            attach_interaction_session(&mut payload, outer, false);
            assert_eq!(payload["dispatched"], true);
            assert_eq!(payload["backgroundSafe"], false);
            let mut fallback = before.clone();
            fallback.route = "print-window";
            after.route = "print-window";
            assert_eq!(frame_diff_observation(&fallback, &after, 0.01)["visualChangeObserved"], true);
        }
    }

    #[cfg(windows)]
    #[test]
    fn frame_diff_requires_reliable_frames_from_the_same_route() {
        let before = frame(4, 4, [20, 200, 20, 255]);
        for size in [4, 5] {
            let mut fallback = frame(size, size, [20, 20, 240, 255]);
            fallback.route = "print-window";
            fallback.degraded_reason = Some("wgc_unavailable");
            fallback.session_observation.foreground_preserved = Some(false);
            for (first, last) in [(&before, &fallback), (&fallback, &before)] {
                let report = frame_diff_observation(first, last, 0.001);
                assert_eq!(report["status"], json!("unavailable"));
                assert_eq!(report["reason"], json!("capture_route_changed"));
                assert_eq!(report["verified"], json!(false));
                assert_eq!(report["observationCompleted"], json!(false));
                assert_eq!(report["captureReliable"], json!(true));
                assert_eq!(report["beforeCapture"]["route"], json!(first.route));
                assert_eq!(report["afterCapture"]["route"], json!(last.route));
                let sample = if first.route == fallback.route { "beforeCapture" } else { "afterCapture" };
                assert_eq!(report[sample]["degradedReason"], json!("wgc_unavailable"));
                assert_eq!(report[sample]["foregroundPreserved"], json!(false));
                for key in ["visualChangeObserved", "resized", "changedRatio", "changedPixels", "sampledPixels", "changeRatioMet"] {
                    assert_eq!(report[key], Value::Null, "{key}");
                }
            }
            let mut black = frame(size, size, [0, 0, 0, 255]);
            black.all_black = true;
            let report = frame_diff_observation(&before, &black, 0.001);
            assert_eq!(report["captureReliable"], json!(false));
            assert_eq!(report["reason"], json!("capture_unreliable"));
            assert_eq!(report["changeRatioMet"], Value::Null);
            assert_eq!(report["changedPixels"], Value::Null);
            assert_eq!(report["resized"], Value::Null);
            assert_eq!(report["visualChangeObserved"], Value::Null);
        }
    }

    #[cfg(windows)]
    #[test]
    fn visual_action_reports_small_changes_without_claiming_the_threshold_or_action() {
        let before = frame(2, 1, [20, 200, 20, 255]);
        let mut after = before.clone();
        after.rgba[0] += 16;
        after.rgba[4] += 15;
        for (min_ratio, met) in [(0.75, false), (0.5, true)] {
            let report = frame_diff_observation(&before, &after, min_ratio);
            assert_eq!(report["status"], json!("change_observed"));
            assert_eq!(report["visualChangeObserved"], json!(true));
            assert_eq!(report["channelThreshold"], json!(16));
            assert_eq!(report["minChangeRatio"], json!(min_ratio));
            assert_eq!(report["sampledPixels"], json!(2));
            assert_eq!(report["changedPixels"], json!(1));
            assert_eq!(report["changedRatio"], json!(0.5));
            assert_eq!(report["changeRatioMet"], json!(met));
            assert_eq!(report["verified"], json!(false));
        }
    }

    #[cfg(windows)]
    #[test]
    fn frame_changes_and_resizes_do_not_verify_intended_actions() {
        let before = frame(4, 4, [20, 200, 20, 255]);
        let same = frame_diff_observation(&before, &before, 0.001);
        assert_eq!(same["visualChangeObserved"], json!(false));
        assert_eq!(same["changeRatioMet"], json!(false));
        assert_eq!(same["verified"], json!(false));
        let after = frame(4, 4, [20, 20, 240, 255]);
        let changed = frame_diff_observation(&before, &after, 0.001);
        assert_eq!(changed["visualChangeObserved"], json!(true));
        assert_eq!(changed["verified"], json!(false));
        let resized = frame_diff_observation(&before, &frame(5, 5, [20, 200, 20, 255]), 0.001);
        assert_eq!(resized["resized"], json!(true));
        assert_eq!(resized["visualChangeObserved"], json!(true));
        assert_eq!(resized["verified"], json!(false));
        assert_eq!(resized["changedRatio"], Value::Null);
        assert_eq!(resized["changeRatioMet"], Value::Null);
    }

    #[cfg(windows)]
    #[test]
    fn failed_visual_observation_retains_provider_diagnostics() {
        let mut error = crate::providers::ProviderError::unavailable("synthetic capture failure");
        error.payload.insert("wgcError".to_string(), json!("synthetic WGC timeout"));
        for stage in ["before", "after"] {
            let observation = failed_visual_observation(stage, &error);
            assert_eq!(observation["stage"], stage);
            assert_eq!(observation["status"], json!("unavailable"));
            assert_eq!(observation["observationCompleted"], false);
            assert_eq!(observation["visualChangeObserved"], Value::Null);
            assert_eq!(observation["verified"], json!(false));
            assert_eq!(observation["error"]["message"], json!("synthetic capture failure"));
            assert_eq!(observation["error"]["evidence"]["wgcError"], json!("synthetic WGC timeout"));
        }
    }

    #[cfg(windows)]
    #[test]
    fn skipped_visual_observation_distinguishes_post_dispatch_provider_failure() {
        let baseline = frame(4, 4, [20, 200, 20, 255]);
        for (dispatched, reason) in [
            (Some(true), "provider_failed_after_dispatch"),
            (Some(false), "action_dispatch_failed"),
            (None, "action_dispatch_partial_or_unconfirmed"),
        ] {
            let observation = skipped_visual_observation(&baseline, dispatched);
            assert_eq!(observation["status"], json!("not_performed"));
            assert_eq!(observation["observationCompleted"], false);
            assert_eq!(observation["reason"], json!(reason));
            assert_eq!(observation["verified"], json!(false));
            assert_eq!(observation["visualChangeObserved"], Value::Null);
            assert_eq!(observation["beforeCapture"]["route"], json!(baseline.route));
            assert!(observation.get("afterCapture").is_none());
        }
    }

    #[cfg(windows)]
    #[test]
    fn background_click_defaults_survive_client_schema_defaults() {
        let schema = crate::catalog::tool_by_name("action.interact").unwrap().input_schema;
        let mut args = json!({"x": 1, "y": 2});
        if let Some(default) = schema["properties"]["button"].get("default") {
            args["button"] = default.clone();
        }
        for (action, expected) in [("click", "left"), ("rightClick", "right"), ("doubleClick", "left")] {
            let parsed = BackgroundAction::parse(action, args.as_object().unwrap(), None).unwrap();
            let BackgroundAction::Click(_, _, button, _) = parsed else { panic!("{action}") };
            assert_eq!(button.as_str(), expected, "{action}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn background_failed_pointer_dispatch_retains_planned_button() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for (action, button, expected) in [
            ("rightClick", None, "right"), ("rightClick", Some("left"), "left"),
            ("longPress", Some("middle"), "middle"), ("drag", Some("right"), "right"),
        ] {
            let mut args = json!({
                "executionMode": "background", "action": action, "windowHandleHash": "not-a-window",
                "x": 1, "y": 2, "toX": 3, "toY": 4,
            });
            if let Some(button) = button {
                args["button"] = json!(button);
            }
            let result = runtime.run_tool("action.interact", &args);
            let ev = &result["evidence"];
            assert_eq!(result["ok"], false);
            assert_eq!(ev["dispatchPrimitiveAttempts"], 0);
            assert_eq!(ev["dispatched"], false);
            assert_eq!(ev["verified"], false);
            assert_eq!(ev["button"], expected, "{action}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn background_scroll_integral_zero_delta_remains_no_op() {
        for value in [json!(0), json!(0.0)] {
            let args = json!({ "x": 1, "y": 2, "deltaX": value, "deltaY": value });
            let parsed = BackgroundAction::parse("scroll", args.as_object().unwrap(), None).unwrap();
            assert!(parsed.is_no_op(), "Integral zero must not select the default wheel delta: {args}");
            assert!(matches!(parsed, BackgroundAction::Scroll(1, 2, 0, 0)));
        }
        let args = json!({ "x": 1, "y": 2, "deltaX": 35.0, "deltaY": -10.0 });
        let parsed = BackgroundAction::parse("scroll", args.as_object().unwrap(), None).unwrap();
        assert!(matches!(parsed, BackgroundAction::Scroll(1, 2, 35, -10)));
        for dx in [0, 35, -35] {
            let args = json!({"x":1, "y":2, "deltaX":dx});
            let parsed = BackgroundAction::parse("scroll", args.as_object().unwrap(), None).unwrap();
            assert!(matches!(parsed, BackgroundAction::Scroll(1, 2, actual, 0) if actual == dx));
        }
    }

    #[cfg(windows)]
    #[test]
    fn background_action_preserves_integral_points_and_drag_endpoints() {
        for (x, y) in [(-1, 2), (i32::MIN, i32::MAX)] {
            let args = json!({ "x": f64::from(x), "y": f64::from(y) });
            let parsed = BackgroundAction::parse("click", args.as_object().unwrap(), None).unwrap();
            assert!(matches!(parsed, BackgroundAction::Click(px, py, _, false) if (px, py) == (x, y)));
        }
        let args = json!({ "x": 1, "y": 2, "toX": 3.0, "toY": 4.0 });
        let parsed = BackgroundAction::parse("drag", args.as_object().unwrap(), None).unwrap();
        assert!(matches!(parsed, BackgroundAction::Drag((1, 2), (3, 4), _, 150, 10)));
        let target = json!({ "bounds": { "left": 10, "top": 20, "width": 8, "height": 6 } });
        assert_eq!(
            extract_point_from_args_or_target(&JsonObject::new(), target.as_object()),
            Some((14, 23)),
        );
        let invalid = json!({ "x": 1.5, "y": 2 });
        assert_eq!(
            extract_point_from_args_or_target(invalid.as_object().unwrap(), target.as_object()),
            None,
        );
    }

    #[cfg(windows)]
    #[test]
    fn background_action_preserves_integral_timing_and_steps() {
        let args = json!({ "x": 1, "y": 2, "durationMs": 100.0 });
        let parsed = BackgroundAction::parse("longPress", args.as_object().unwrap(), None).unwrap();
        assert!(matches!(parsed, BackgroundAction::LongPress(1, 2, _, 100)));
        let args = json!({ "x": 1, "y": 2, "toX": 3, "toY": 4, "durationMs": 125.0, "steps": 3.0 });
        let parsed = BackgroundAction::parse("drag", args.as_object().unwrap(), None).unwrap();
        assert!(matches!(parsed, BackgroundAction::Drag((1, 2), (3, 4), _, 125, 3)));
        let args = json!({ "key": "Enter", "durationMs": 10.0 });
        let parsed = BackgroundAction::parse("pressKey", args.as_object().unwrap(), None).unwrap();
        assert!(matches!(parsed, BackgroundAction::PressKey("Enter", 10)));
        for duration in [0, 10000] {
            let args = json!({ "x": 1, "y": 2, "durationMs": f64::from(duration) });
            let parsed = BackgroundAction::parse("longPress", args.as_object().unwrap(), None).unwrap();
            assert!(matches!(parsed, BackgroundAction::LongPress(1, 2, _, ms) if ms == duration as u64));
        }
        for steps in [1, 200] {
            let args = json!({ "x": 1, "y": 2, "toX": 3, "toY": 4, "steps": f64::from(steps) });
            let parsed = BackgroundAction::parse("drag", args.as_object().unwrap(), None).unwrap();
            assert!(matches!(parsed, BackgroundAction::Drag((1, 2), (3, 4), _, 150, count) if count == steps as usize));
        }
    }

    #[cfg(windows)]
    #[test]
    fn background_action_rejects_invalid_explicit_numeric_settings_before_wake() {
        for (action, field, values) in [
            ("scroll", "deltaX", vec![Value::Null, json!(true), json!("0"), json!(0.5), json!(2147483648_i64)]),
            ("scroll", "deltaY", vec![Value::Null, json!(-0.5), json!(-2147483649_i64)]),
            ("longPress", "durationMs", vec![Value::Null, json!(true), json!("100"), json!(100.5), json!(-1), json!(10001)]),
            ("drag", "steps", vec![Value::Null, json!(true), json!("3"), json!(3.5), json!(0), json!(201)]),
        ] {
            for value in values {
                let mut args = json!({ "x": 1, "y": 2, "toX": 3, "toY": 4 }).as_object().cloned().unwrap();
                args.insert(field.to_string(), value.clone());
                assert!(
                    BackgroundAction::parse(action, &args, None).is_err(),
                    "Explicit invalid {field} must not use a default or clamp: {value}",
                );
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn background_integer_arguments_preserve_bounds_and_validate_observation_delay() {
        for (field, default, minimum, maximum) in [
            ("deltaX", 0, i64::from(i32::MIN), i64::from(i32::MAX)),
            ("deltaY", -120, i64::from(i32::MIN), i64::from(i32::MAX)),
            ("durationMs", 500, 0, 10000),
            ("steps", 10, 1, 200),
            ("verifyDelayMs", 80, 20, 1000),
        ] {
            assert_eq!(
                parse_interact_integer_arg(&JsonObject::new(), field, default, minimum..=maximum).unwrap(),
                default,
            );
            for value in [json!(minimum), json!(maximum), json!(minimum as f64), json!(maximum as f64)] {
                let mut args = JsonObject::new();
                args.insert(field.to_string(), value.clone());
                let parsed = parse_interact_integer_arg(&args, field, default, minimum..=maximum).unwrap();
                assert_eq!(parsed as f64, value.as_f64().unwrap());
            }
            for value in [Value::Null, json!(true), json!("100"), json!(minimum as f64 + 0.5), json!(minimum - 1), json!(maximum + 1)] {
                let mut args = JsonObject::new();
                args.insert(field.to_string(), value.clone());
                let (path, _) = parse_interact_integer_arg(&args, field, default, minimum..=maximum)
                    .expect_err(&format!("{field}: {value}"));
                assert_eq!(path, format!("$.{field}"), "{field}: {value}");
            }
        }
        let args = json!({ "verifyDelayMs": 100.0 });
        assert_eq!(parse_interact_integer_arg(args.as_object().unwrap(), "verifyDelayMs", 80, 20..=1000).unwrap(), 100);
    }

    #[cfg(windows)]
    #[test]
    fn background_input_validation_marks_no_dispatch_or_capture() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for (action, field, value) in [
            ("longPress", "durationMs", json!(100.5)),
            ("drag", "steps", json!(3.5)),
            ("scroll", "deltaY", Value::Null),
            ("click", "verifyDelayMs", json!(100.5)),
        ] {
            let mut args = json!({
                "action": action, "executionMode": "background", "windowHandleHash": "not-a-window",
                "x": 1, "y": 2, "toX": 3, "toY": 4,
                "minimizedStrategy": "background_wake", "verifyVisualChange": true,
            }).as_object().cloned().unwrap();
            args.insert(field.to_string(), value);
            let result = runtime.run_tool("action.interact", &Value::Object(args));
            assert_eq!(result["error"]["code"], json!("validation_failed"), "{result:?}");
            let evidence = &result["evidence"];
            assert_eq!(evidence["dispatched"], json!(false));
            assert_eq!(evidence["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(evidence["dispatchPrimitiveAcknowledgements"], json!(0));
            assert_eq!(evidence["captureAttempted"], json!(false));
            assert_eq!(evidence["captureProduced"], json!(false));
            assert_eq!(evidence["minimizedWakeAttempted"], json!(false));
            assert_eq!(evidence["windowStateChanged"], Value::Null);
            assert_eq!(evidence["visualChangeObserved"], Value::Null);
            assert_eq!(evidence["verified"], json!(false));
            assert!(evidence["verification"].get("beforeCapture").is_none());
        }
    }

    #[cfg(windows)]
    #[test]
    fn background_scroll_target_failures_keep_parsed_deltas() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for (deltas, dx, dy) in [
            (json!({}), 0, -120),
            (json!({ "deltaX": -15, "deltaY": 120 }), -15, 120),
            (json!({ "deltaX": 15 }), 15, 0),
        ] {
            for verify in [false, true] {
                for level in ["summary", "standard"] {
                    let mut args = json!({
                        "action": "scroll", "executionMode": "background",
                        "windowHandleHash": "not-a-window", "x": 10, "y": 20,
                        "coordSpace": "client", "verifyVisualChange": verify,
                        "evidenceLevel": level,
                    }).as_object().cloned().unwrap();
                    args.extend(deltas.as_object().unwrap().clone());
                    let result = runtime.run_tool("action.interact", &Value::Object(args));
                    let result = crate::result::apply_evidence_level(result, Some(level), None);
                    assert_eq!(result["error"]["code"], "target_not_found", "{result:?}");
                    let ev = &result["evidence"];
                    assert_eq!(ev["deltaX"], dx, "{result:?}");
                    assert_eq!(ev["deltaY"], dy, "{result:?}");
                    assert_eq!(ev["dispatched"], false);
                    assert_eq!(ev["partialDispatchPossible"], false);
                    assert_eq!(ev["dispatchPrimitiveAttempts"], 0);
                    assert_eq!(ev["dispatchPrimitiveAcknowledgements"], 0);
                    assert_eq!(ev["visualChangeObserved"], Value::Null);
                    assert_eq!(ev["verified"], false);
                    assert!(ev.get("foregroundPreserved").is_some());
                    assert!(ev.get("cursorPreserved").is_some());
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn background_wheel_rejects_either_oversized_axis_before_wake_or_partial_dispatch() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for (dx, dy) in [(32768, -120), (120, -32769), (i32::MIN, i32::MAX)] {
            for space in ["screen", "client"] {
                for level in ["summary", "standard"] {
                    let result = runtime.run_tool("action.interact", &json!({
                        "action":"scroll", "executionMode":"background", "windowHandleHash":"not-a-window",
                        "coordSpace":space, "x":10, "y":20, "deltaX":dx, "deltaY":dy,
                        "minimizedStrategy":"background_wake", "verifyVisualChange":true, "evidenceLevel":level,
                    }));
                    let result = crate::result::apply_evidence_level(result, Some(level), None);
                    assert_eq!(result["error"]["code"], "validation_failed", "{result:?}");
                    let ev = &result["evidence"];
                    assert_eq!(ev["degradedReason"], "message_wheel_delta_out_of_range");
                    assert_eq!(ev["route"], "win32-bg-message");
                    assert_eq!(ev["deltaX"], dx);
                    assert_eq!(ev["deltaY"], dy);
                    assert_eq!(ev["dispatchStage"], "before_dispatch");
                    assert_eq!(ev["dispatchPrimitiveAttempts"], 0);
                    assert_eq!(ev["dispatchPrimitiveAcknowledgements"], 0);
                    assert_eq!(ev.get("visualChangeObserved"), Some(&Value::Null));
                    for field in ["minimizedWakeAttempted", "captureAttempted", "dispatched",
                        "partialDispatchPossible", "verified"] {
                        assert_eq!(ev[field], false, "{level} {space} {field}");
                    }
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn out_of_range_scroll_reports_no_wake_capture_or_dispatch_at_both_evidence_levels() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for level in ["standard", "summary"] {
            for verify in [false, true] {
                let result = runtime.run_tool("action.interact", &json!({
                    "action":"scroll", "executionMode":"background", "windowHandleHash":"not-a-window",
                    "coordSpace":"screen", "x":32768, "y":0, "deltaY":-120,
                    "minimizedStrategy":"background_wake", "verifyVisualChange":verify, "evidenceLevel":level,
                }));
                assert_eq!(result["error"]["code"], "validation_failed");
                let evidence = &result["evidence"];
                assert_eq!(evidence["degradedReason"], "message_coordinate_out_of_range");
                assert_eq!(evidence["route"], "win32-bg-message");
                assert_eq!(evidence["captureRoute"], "none");
                assert_eq!(evidence["dispatchPrimitiveAttempts"], 0);
                assert_eq!(evidence.get("visualChangeObserved"), Some(&Value::Null));
                for key in ["minimizedWakeAttempted", "captureAttempted", "captureProduced",
                    "captureOutputDelivered", "printWindowFallbackAttempted", "dispatched", "verified"] {
                    assert_eq!(evidence[key], false, "{level}: {key}");
                }
                if verify {
                    assert_eq!(evidence["verification"]["status"], "not_performed");
                    assert_eq!(evidence["verification"]["observationCompleted"], false);
                    assert_eq!(evidence["verification"].get("visualChangeObserved"), Some(&Value::Null));
                } else {
                    assert!(evidence.get("verification").is_none());
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn background_hotkeys_validate_complete_arguments_before_wake_or_capture() {
        for args in [
            json!({ "keys": [" Ctrl ", " a "] }),
            json!({ "combo": " Ctrl + a " }),
            json!({ "keys": ["Ctrl", "a"], "combo": "unsupported" }),
        ] {
            let action = BackgroundAction::parse("hotkey", args.as_object().unwrap(), None).unwrap();
            assert!(matches!(action, BackgroundAction::Hotkey(keys) if keys == ["Ctrl", "a"]));
        }
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for args in [
            json!({ "keys": ["Ctrl", "", "a"] }),
            json!({ "keys": ["Ctrl", " ", "a"] }),
            json!({ "keys": ["Ctrl", 1, "a"] }),
            json!({ "keys": "Ctrl+a", "combo": "Ctrl+a" }),
            json!({ "keys": null, "combo": "Ctrl+a" }),
            json!({ "keys": [] }),
            json!({ "combo": "+Ctrl+a" }),
            json!({ "combo": "Ctrl++a" }),
            json!({ "combo": "Ctrl+a+" }),
            json!({ "combo": "Ctrl+  +a" }),
        ] {
            assert!(BackgroundAction::parse("hotkey", args.as_object().unwrap(), None).is_err(), "{args}");
            let mut args = args.as_object().cloned().unwrap();
            args.extend(json!({
                "action": "hotkey", "executionMode": "background", "windowHandleHash": "not-a-window",
                "minimizedStrategy": "background_wake", "verifyVisualChange": true,
            }).as_object().cloned().unwrap());
            let result = runtime.run_tool("action.interact", &Value::Object(args));
            assert_eq!(result["error"]["code"], json!("validation_failed"), "{result:?}");
            let evidence = &result["evidence"];
            assert_eq!(evidence["dispatched"], json!(false));
            assert_eq!(evidence["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(evidence["dispatchPrimitiveAcknowledgements"], json!(0));
            assert_eq!(evidence["captureAttempted"], json!(false));
            assert_eq!(evidence["captureProduced"], json!(false));
            assert_eq!(evidence["minimizedWakeAttempted"], json!(false));
            assert_eq!(evidence["windowStateChanged"], Value::Null);
            assert_eq!(evidence["verified"], json!(false));
        }
    }

    #[cfg(windows)]
    #[test]
    fn background_action_is_validated_before_waking_target() {
        for args in [
            json!({ "x": 1 }), json!({ "x": 1.5, "y": 2 }), json!({ "x": 2147483648_i64, "y": 2 })
        ] {
            assert!(BackgroundAction::parse("click", args.as_object().unwrap(), None).is_err());
        }
        assert!(BackgroundAction::parse("pressKey", json!({ "key": "unsupported" }).as_object().unwrap(), None).is_err());
        assert!(BackgroundAction::parse("click", json!({ "x": -1, "y": 2 }).as_object().unwrap(), None).is_ok());
        let zero_scroll = json!({ "x": 1, "y": 2, "deltaX": 0, "deltaY": 0 });
        assert!(BackgroundAction::parse("scroll", zero_scroll.as_object().unwrap(), None).unwrap().is_no_op());
        let default_scroll = json!({ "x": 1, "y": 2 });
        assert!(!BackgroundAction::parse("scroll", default_scroll.as_object().unwrap(), None).unwrap().is_no_op());
    }

    #[cfg(windows)]
    #[test]
    fn screen_scroll_range_validation_precedes_wake_except_for_zero_delta() {
        let invalid_scroll = json!({ "x": 40000, "y": -40000, "deltaX": 0, "deltaY": -120 });
        let action = BackgroundAction::parse("scroll", invalid_scroll.as_object().unwrap(), None).unwrap();
        let error = action.validate_before_wake(bg_input::CoordSpace::Screen).unwrap_err();
        assert_eq!(error.payload["messagePoint"], json!({ "x": 40000, "y": -40000 }));
        assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(0));
        assert_eq!(error.payload["dispatched"], json!(false));
        // Client-space scroll still needs conversion to its final screen point.
        assert!(action.validate_before_wake(bg_input::CoordSpace::Client).is_ok());
        let zero_scroll = json!({ "x": 40000, "y": -40000, "deltaX": 0, "deltaY": 0 });
        let no_op = BackgroundAction::parse("scroll", zero_scroll.as_object().unwrap(), None).unwrap();
        assert!(no_op.is_no_op());
        assert!(no_op.validate_before_wake(bg_input::CoordSpace::Screen).is_ok());
    }

    #[test]
    fn uia_text_routes_preserve_scoped_readback_at_each_evidence_level() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        runtime.set_target("edit", json!({"route":"uia"}).as_object().unwrap().clone());
        let write = |_: &JsonObject, _: &str, _: u64| {
            Ok(json!({
                "verificationMethod":"uia_value_readback", "dispatched":true, "verified":false,
                "route":"uia-semantic", "valueReadBefore":"observed", "valueReadAfter":"observed",
                "valueChangeObserved":false, "expectedValueObserved":true, "valueVerified":true,
                "visualChangeObserved":null
            }).as_object().unwrap().clone())
        };
        let args = json!({"targetId":"edit", "value":"fixture text"});
        let args = args.as_object().unwrap();
        let legacy = runtime.observe_legacy_action(args, |target| runtime.action_set_value_dispatch_with_uia(
            &crate::catalog::tool_by_name("action.setValue").unwrap(), crate::result::now_ms(), args, target,
            &LegacySemanticUiaOps { set_value: &write, ..LegacySemanticUiaOps::live() },
        ));
        let interact = runtime.action_interact_dispatch_with_uia(
            &crate::catalog::tool_by_name("action.interact").unwrap(), crate::result::now_ms(),
            json!({"targetId":"edit", "action":"typeText", "text":"fixture text"}).as_object().unwrap(),
            &mut None, &UiaSemanticOps { set_value: &write, ..UiaSemanticOps::live() },
        );
        for result in [legacy, interact] {
            assert_eq!(result["ok"], json!(true), "{result:?}");
            for level in ["standard", "summary"] {
                let view = crate::result::apply_evidence_level(result.clone(), Some(level), None);
                for key in ["evidence", if level == "standard" { "data" } else { "summary" }] {
                    assert_eq!(view[key]["verificationMethod"], json!("uia_value_readback"));
                    assert_eq!(view[key]["valueVerified"], json!(true));
                    assert_eq!(view[key]["valueChangeObserved"], json!(false));
                    assert_eq!(view[key]["expectedValueObserved"], json!(true));
                    assert_eq!(view[key]["verified"], json!(false));
                }
                assert!(!Value::Object(view).to_string().contains("fixture text"));
            }
        }
    }

    #[test]
    fn set_scroll_percent_routes_axes_and_preserves_only_comparison_flags() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        runtime.set_target("scroll", json!({"route":"uia","windowHandleHash":"fixture","runtimeIdHash":"scroll-id"}).as_object().unwrap().clone());
        let requests = std::cell::RefCell::new(Vec::new());
        let set = |_: &JsonObject, horizontal: Option<f64>, vertical: Option<f64>, timeout: u64| {
            requests.borrow_mut().push((horizontal, vertical));
            assert_eq!(timeout, 250);
            Ok(json!({"scrollPercentSetAcknowledged":true,"scrollPercentAlreadyMatched":false,
                "scrollPercentChangeObserved":true,"scrollPercentMatched":true,"scrollPercentVerified":true,
                "horizontalScrollPercentMatched":horizontal.map(|_| true),"verticalScrollPercentMatched":vertical.map(|_| true),
                "dispatched":true,"dispatchPrimitiveAttempts":1,"dispatchPrimitiveAcknowledgements":1,"verified":false
            }).as_object().unwrap().clone())
        };
        let ops = UiaSemanticOps { set_scroll_percent: &set, ..UiaSemanticOps::live() };
        for positions in [json!({"horizontalPercent":0}),json!({"verticalPercent":100}),json!({"horizontalPercent":23.75,"verticalPercent":75.5})] {
            let mut args = json!({"action":"setScrollPercent","targetId":"scroll","timeoutMs":250});
            args.as_object_mut().unwrap().extend(positions.as_object().unwrap().clone());
            let result = runtime.action_interact_dispatch_with_uia(&tool, 0, args.as_object().unwrap(), &mut None, &ops);
            assert_eq!(result["ok"], true, "{result:?}");
            for level in ["standard","summary","debug"] {
                let view = crate::result::apply_evidence_level(result.clone(), Some(level), None);
                for section in ["evidence",if level == "summary" {"summary"} else {"data"}] {
                    assert_eq!(view[section]["scrollPercentSetAcknowledged"], true);
                    assert_eq!(view[section]["scrollPercentVerified"], true);
                    assert_eq!(view[section]["verified"], false);
                    for field in ["horizontalPercent","verticalPercent","scrollValues"] { assert!(view[section].get(field).is_none()); }
                }
                assert!(!Value::Object(view).to_string().contains("23.75"));
            }
        }
        assert_eq!(*requests.borrow(), vec![(Some(0.0),None),(None,Some(100.0)),(Some(23.75),Some(75.5))]);
        let failed = |_: &JsonObject, _: Option<f64>, _: Option<f64>, _: u64| Err(ProviderError::new(
            "stale_target", "Synthetic identity loss after dispatch.", json!({
                "dispatched":true,"dispatchStage":"partially_dispatched","dispatchPrimitiveAttempts":1,
                "dispatchPrimitiveAcknowledgements":1,"partialDispatchPossible":true,
                "scrollPercentSetAcknowledged":true,"scrollPercentVerified":false,"scrollPercentMatched":null
            }).as_object().unwrap().clone()));
        let ops = UiaSemanticOps { set_scroll_percent: &failed, ..UiaSemanticOps::live() };
        let result = runtime.action_interact_dispatch_with_uia(&tool,0,
            json!({"action":"setScrollPercent","targetId":"scroll","verticalPercent":100}).as_object().unwrap(),&mut None,&ops);
        assert_eq!(result["ok"], false);
        assert_eq!(result["evidence"]["scrollPercentSetAcknowledged"], true);
        assert_eq!(result["evidence"]["scrollPercentMatched"], Value::Null);
        assert_eq!(result["evidence"]["scrollPercentVerified"], false);
        assert_eq!(result["error"]["recoverable"], false);
    }

    #[test]
    fn set_scroll_percent_rejects_invalid_parameters_and_non_uia_routes_without_provider_calls() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        runtime.set_target("scroll",json!({"route":"uia","windowHandleHash":"fixture","runtimeIdHash":"id"}).as_object().unwrap().clone());
        let set = |_: &JsonObject, _: Option<f64>, _: Option<f64>, _: u64| -> Result<JsonObject,ProviderError> { panic!("invalid scroll request reached provider") };
        let ops = UiaSemanticOps { set_scroll_percent: &set, ..UiaSemanticOps::live() };
        let base=json!({"action":"setScrollPercent","targetId":"scroll","verticalPercent":50});
        let mut cases=vec![json!({"action":"setScrollPercent","targetId":"scroll"}),json!({"action":"setScrollPercent","verticalPercent":0})];
        for patch in [json!({"verticalPercent":-1}),json!({"horizontalPercent":101}),json!({"verticalPercent":"50"}),
            json!({"verticalPercent":null}),json!({"horizontalPercent":true}),json!({"executionMode":"background"}),
            json!({"executionMode":"intrusive"}),json!({"windowHandleHash":"other"}),json!({"rangeValue":1}),
            json!({"toggleState":"on"}),json!({"action":"click"})] {
            let mut args=base.clone(); args.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone()); cases.push(args);
        }
        for route in ["dom","point","ocr","image","uia"] {
            runtime.set_target(route,json!({"route":route}).as_object().unwrap().clone());
            let mut args=base.clone(); args["targetId"]=json!(route); cases.push(args);
        }
        for args in cases {
            let mut wake=None;
            let result=runtime.action_interact_dispatch_with_uia(&tool,0,args.as_object().unwrap(),&mut wake,&ops);
            assert_eq!(result["ok"],false,"{result:?}");
            assert_eq!(result["evidence"]["dispatched"],false);
            assert_eq!(result["evidence"]["fallbackAttempted"],false);
            assert!(wake.is_none());
        }
    }

    #[test]
    fn set_toggle_state_routes_explicit_states_and_preserves_receipts() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        runtime.set_target("switch", json!({"route":"uia","windowHandleHash":"fixture","runtimeIdHash":"switch-id"}).as_object().unwrap().clone());
        let calls = std::cell::Cell::new(0);
        let set = |_: &JsonObject, on: bool, timeout: u64| {
            calls.set(calls.get()+1);
            assert_eq!(timeout, 250);
            let state = if on { "on" } else { "off" };
            Ok(json!({"toggleStateBefore":state,"toggleStateAfter":state,"expectedToggleState":state,
                "toggleAlreadySatisfied":true,"toggleSetAcknowledged":false,"toggleStateVerified":false,
                "noOp":true,"dispatched":false,"dispatchPrimitiveAttempts":0,"verified":false
            }).as_object().unwrap().clone())
        };
        let ops = UiaSemanticOps { set_toggle_state: &set, ..UiaSemanticOps::live() };
        for state in ["on", "off"] {
            for mode in ["auto", "semantic"] {
                let args = json!({"action":"setToggleState","targetId":"switch","toggleState":state,"executionMode":mode,"timeoutMs":250});
                let result = runtime.action_interact_dispatch_with_uia(&tool, 0, args.as_object().unwrap(), &mut None, &ops);
                assert_eq!(result["ok"], true, "{result:?}");
                for level in ["standard", "summary"] {
                    let view = crate::result::apply_evidence_level(result.clone(), Some(level), None);
                    for section in ["evidence", if level == "standard" { "data" } else { "summary" }] {
                        assert_eq!(view[section]["toggleStateAfter"], state);
                        assert_eq!(view[section]["expectedToggleState"], state);
                        assert_eq!(view[section]["toggleAlreadySatisfied"], true);
                        assert_eq!(view[section]["toggleStateVerified"], false);
                    }
                }
            }
        }
        assert_eq!(calls.get(), 4);
    }

    #[test]
    fn set_toggle_state_failure_preserves_uncertain_dispatch_without_safe_retry() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        runtime.set_target("switch", json!({"route":"uia"}).as_object().unwrap().clone());
        for acknowledged in [false, true] {
            let set = |_: &JsonObject, _: bool, _: u64| Err(ProviderError::new(
                "stale_target", "fixture identity loss", json!({"dispatched":null,
                    "dispatchPrimitiveAttempts":1,"dispatchPrimitiveAcknowledgements":usize::from(acknowledged),
                    "partialDispatchPossible":true,"expectedToggleState":"on","toggleStateBefore":null,
                    "toggleStateAfter":null,"toggleSetAcknowledged":acknowledged,"toggleStateVerified":false,
                    "toggleAlreadySatisfied":false,"fallbackAttempted":false
                }).as_object().unwrap().clone()));
            let ops = UiaSemanticOps { set_toggle_state: &set, ..UiaSemanticOps::live() };
            let result = runtime.action_interact_dispatch_with_uia(&tool, 0,
                json!({"action":"setToggleState","targetId":"switch","toggleState":"on"}).as_object().unwrap(), &mut None, &ops);
            assert_eq!(result["ok"], false);
            assert_eq!(result["evidence"]["dispatchPrimitiveAttempts"], 1);
            assert_eq!(result["evidence"]["toggleSetAcknowledged"], acknowledged);
            assert_eq!(result["evidence"]["toggleStateAfter"], Value::Null);
            assert_eq!(result["evidence"]["toggleStateVerified"], false);
            assert_eq!(result["error"]["recoverable"], false);
        }
    }

    #[test]
    fn set_toggle_state_rejects_invalid_fields_modes_and_routes_without_provider_calls() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        runtime.set_target("switch", json!({"route":"uia","windowHandleHash":"fixture"}).as_object().unwrap().clone());
        let set = |_: &JsonObject, _: bool, _: u64| -> Result<JsonObject, ProviderError> { panic!("invalid request reached provider") };
        let ops = UiaSemanticOps { set_toggle_state: &set, ..UiaSemanticOps::live() };
        for args in [
            json!({"action":"setToggleState","targetId":"switch"}),
            json!({"action":"setToggleState","targetId":"switch","toggleState":true}),
            json!({"action":"setToggleState","targetId":"switch","toggleState":" on"}),
            json!({"action":"setToggleState","targetId":"switch","toggleState":"indeterminate"}),
            json!({"action":"click","targetId":"switch","toggleState":"on"}),
            json!({"action":"setToggleState","toggleState":"on"}),
            json!({"action":"setToggleState","targetId":"switch","toggleState":"on","rangeValue":0}),
            json!({"action":"setToggleState","targetId":"switch","toggleState":"off","executionMode":"background"}),
            json!({"action":"setToggleState","targetId":"switch","toggleState":"on","executionMode":"intrusive"}),
            json!({"action":"setToggleState","targetId":"switch","toggleState":"on","windowHandleHash":"other"}),
        ] {
            let mut wake = None;
            let result = runtime.action_interact_dispatch_with_uia(&tool, 0, args.as_object().unwrap(), &mut wake, &ops);
            assert_eq!(result["ok"], false, "{result:?}");
            assert_eq!(result["evidence"]["dispatched"], false);
            assert!(wake.is_none());
        }
        for route in ["point", "ocr", "image"] {
            runtime.set_target("other", json!({"route":route}).as_object().unwrap().clone());
            let result = runtime.action_interact_dispatch_with_uia(&tool, 0,
                json!({"action":"setToggleState","targetId":"other","toggleState":"on"}).as_object().unwrap(), &mut None, &ops);
            assert_eq!(result["error"]["code"], "validation_failed");
        }
        runtime.set_target("dom", json!({"route":"dom","wsUrl":"ws://127.0.0.1:1/page","selector":"#fixture"}).as_object().unwrap().clone());
        for mode in ["background", "intrusive"] {
            let result = runtime.action_interact_dispatch_with_uia(&tool, 0,
                json!({"action":"setToggleState","targetId":"dom","toggleState":"on","executionMode":mode}).as_object().unwrap(), &mut None, &ops);
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["dispatched"], false);
        }
    }

    #[test]
    fn explicit_expansion_routes_requested_state_and_preserves_no_op_receipts() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        runtime.set_target("item", json!({"route":"uia","windowHandleHash":"fixture"}).as_object().unwrap().clone());
        let calls = std::cell::Cell::new(0);
        let expand = |_: &JsonObject, expanded: bool, timeout: u64| {
            calls.set(calls.get() + 1);
            assert_eq!(timeout, 250);
            let state = if expanded { "expanded" } else { "collapsed" };
            Ok(json!({"expansionStateBefore":state,"expansionStateAfter":state,
                "expectedExpansionState":state,"expansionAlreadySatisfied":true,
                "expansionSetAcknowledged":false,"expansionChangeObserved":false,"expansionVerified":false,
                "noOp":true,"noOpReason":"already_in_requested_state","dispatched":false,
                "dispatchPrimitiveAttempts":0,"dispatchPrimitiveAcknowledgements":0,
                "verified":false,"fallbackAttempted":false
            }).as_object().unwrap().clone())
        };
        let ops = UiaSemanticOps { set_expansion: &expand, ..UiaSemanticOps::live() };
        for action in ["expand", "collapse"] {
            for mode in ["auto", "semantic"] {
                let args = json!({"action":action,"targetId":"item","executionMode":mode,"timeoutMs":250});
                let result = runtime.action_interact_dispatch_with_uia(&tool, 0, args.as_object().unwrap(), &mut None, &ops);
                assert_eq!(result["ok"], true, "{result:?}");
                for level in ["standard", "summary"] {
                    let view = crate::result::apply_evidence_level(result.clone(), Some(level), None);
                    for section in ["evidence", if level == "standard" { "data" } else { "summary" }] {
                        assert_eq!(view[section]["expansionStateAfter"], if action == "expand" { "expanded" } else { "collapsed" });
                        assert_eq!(view[section]["expansionAlreadySatisfied"], true);
                        assert_eq!(view[section]["expansionSetAcknowledged"], false);
                        assert_eq!(view[section]["expansionVerified"], false);
                        assert_eq!(view[section]["noOp"], true);
                        assert_eq!(view[section]["dispatched"], false);
                    }
                }
            }
            for args in [
                json!({"action":action}),
                json!({"action":action,"targetId":"item","executionMode":"background"}),
                json!({"action":action,"targetId":"item","executionMode":"intrusive"}),
                json!({"action":action,"targetId":"item","rangeValue":25}),
                json!({"action":action,"targetId":"item","windowHandleHash":"conflict"}),
            ] {
                let mut wake = None;
                let result = runtime.action_interact_dispatch_with_uia(&tool, 0, args.as_object().unwrap(), &mut wake, &ops);
                assert_eq!(result["ok"], false, "{result:?}");
                assert_eq!(result["evidence"]["dispatched"], false);
                assert_eq!(result["evidence"]["fallbackAttempted"], false);
                assert!(wake.is_none());
            }
            for route in ["point", "ocr", "image"] {
                runtime.set_target("other", json!({"route":route}).as_object().unwrap().clone());
                let result = runtime.action_interact_dispatch_with_uia(&tool, 0,
                    json!({"action":action,"targetId":"other"}).as_object().unwrap(), &mut None, &ops);
                assert_eq!(result["error"]["code"], "validation_failed");
                assert_eq!(result["evidence"]["dispatched"], false);
            }
        }
        assert_eq!(calls.get(), 4);
    }

    #[test]
    fn dom_expansion_rejects_nonsemantic_modes_before_dispatch() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        runtime.set_target("details", json!({"route":"dom","wsUrl":"ws://127.0.0.1:1/page","selector":"#details"})
            .as_object().unwrap().clone());
        for action in ["expand", "collapse"] {
            for mode in ["background", "intrusive"] {
                let result = runtime.run_tool("action.interact", &json!({"action":action,
                    "targetId":"details","executionMode":mode,"timeoutMs":50}));
                assert_eq!(result["error"]["code"], "validation_failed", "{result:?}");
                assert_eq!(result["evidence"]["dispatched"], false);
                assert_eq!(result["evidence"]["dispatchPrimitiveAttempts"], 0);
                assert_eq!(result["evidence"]["fallbackAttempted"], false);
                assert_eq!(result["evidence"]["captureAttempted"], false);
            }
        }
    }

    #[test]
    fn set_range_value_routes_numeric_requests_without_fallback_or_sample_receipts() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        runtime.set_target("slider", json!({"route":"uia","windowHandleHash":"fixture","runtimeIdHash":"range-id"}).as_object().unwrap().clone());
        let calls = std::cell::Cell::new(0);
        let write = |_: &JsonObject, value: f64, timeout: u64| {
            calls.set(calls.get() + 1);
            assert!([0.0, -23.75, 0.5].contains(&value));
            assert_eq!(timeout, 250);
            Ok(json!({"rangeValueSetAcknowledged":true,"rangeValueReadBefore":"observed",
                "rangeValueReadAfter":"observed","rangeValueChangeObserved":false,
                "expectedRangeValueObserved":true,"rangeValueVerified":true,
                "dispatched":true,"verified":false,"verificationMethod":"uia_range_value_readback",
                "fallbackAttempted":false,"dispatchPrimitiveAttempts":1,"dispatchPrimitiveAcknowledgements":1
            }).as_object().unwrap().clone())
        };
        let ops = UiaSemanticOps { set_range_value: &write, ..UiaSemanticOps::live() };
        for (mode, value) in [(None, 0.0), (Some("auto"), -23.75), (Some("semantic"), 0.5)] {
            let mut args = json!({"action":"setRangeValue","targetId":"slider","rangeValue":value,"timeoutMs":250});
            if let Some(mode) = mode { args["executionMode"] = json!(mode); }
            let result = runtime.action_interact_dispatch_with_uia(&tool, 0, args.as_object().unwrap(), &mut None, &ops);
            assert_eq!(result["ok"], true, "{result:?}");
            for level in ["standard", "summary"] {
                let view = crate::result::apply_evidence_level(result.clone(), Some(level), None);
                for section in ["evidence", if level == "standard" { "data" } else { "summary" }] {
                    assert_eq!(view[section]["rangeValueSetAcknowledged"], true);
                    assert_eq!(view[section]["rangeValueVerified"], true);
                    assert_eq!(view[section]["rangeValueChangeObserved"], false);
                    assert_eq!(view[section]["verified"], false);
                    for field in ["rangeValue","rangeValues","minimum","maximum"] {
                        assert!(view[section].get(field).is_none());
                    }
                }
                assert!(!Value::Object(view).to_string().contains("-23.75"));
            }
        }
        assert_eq!(calls.get(), 3);
        for args in [
            json!({"action":"setRangeValue","targetId":"slider"}),
            json!({"action":"setRangeValue","targetId":"slider","rangeValue":"25"}),
            json!({"action":"setRangeValue","targetId":"slider","rangeValue":null}),
            json!({"action":"click","targetId":"slider","rangeValue":25}),
            json!({"action":"setRangeValue","targetId":"slider","rangeValue":25,"executionMode":"background"}),
            json!({"action":"setRangeValue","targetId":"slider","rangeValue":25,"executionMode":"intrusive"}),
            json!({"action":"setRangeValue","targetId":"slider","rangeValue":25,"windowHandleHash":"conflict"}),
            json!({"action":"setRangeValue","rangeValue":25}),
        ] {
            let mut wake = None;
            let result = runtime.action_interact_dispatch_with_uia(&tool, 0, args.as_object().unwrap(), &mut wake, &ops);
            assert_eq!(result["ok"], false, "{result:?}");
            assert_eq!(result["evidence"]["dispatched"], false);
            assert_eq!(result["evidence"]["fallbackAttempted"], false);
            assert!(wake.is_none());
        }
        for route in ["dom", "point", "ocr", "image"] {
            runtime.set_target("other", json!({"route":route}).as_object().unwrap().clone());
            let result = runtime.action_interact_dispatch_with_uia(&tool, 0,
                json!({"action":"setRangeValue","targetId":"other","rangeValue":25}).as_object().unwrap(), &mut None, &ops);
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["dispatched"], false);
        }
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn set_range_value_failure_retains_acknowledgement_and_uncertain_dispatch() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        runtime.set_target("slider", json!({"route":"uia"}).as_object().unwrap().clone());
        for (dispatched, attempted, acknowledged) in [(Some(false), false, false), (None, true, false), (None, true, true)] {
            let write = |_: &JsonObject, _: f64, _: u64| Err(ProviderError::new(
                "stale_target", "fixture failure", json!({"dispatched":dispatched,
                    "dispatchPrimitiveAttempts":usize::from(attempted),
                    "dispatchPrimitiveAcknowledgements":usize::from(acknowledged),
                    "partialDispatchPossible":attempted,
                    "rangeValueSetAcknowledged":acknowledged,
                    "expectedRangeValueObserved":null,"rangeValueVerified":false,"fallbackAttempted":false
                }).as_object().unwrap().clone()));
            let ops = UiaSemanticOps { set_range_value: &write, ..UiaSemanticOps::live() };
            let result = runtime.action_interact_dispatch_with_uia(&tool, 0,
                json!({"action":"setRangeValue","targetId":"slider","rangeValue":25}).as_object().unwrap(), &mut None, &ops);
            assert_eq!(result["ok"], false);
            assert_eq!(result["evidence"]["dispatched"], json!(dispatched));
            assert_eq!(result["evidence"]["rangeValueSetAcknowledged"], acknowledged);
            assert_eq!(result["evidence"]["expectedRangeValueObserved"], Value::Null);
            assert_eq!(result["evidence"]["rangeValueVerified"], false);
            if attempted { assert_eq!(result["error"]["recoverable"], false); }
        }
    }

    #[test]
    fn scroll_into_view_preserves_uia_observations_and_rejects_nonsemantic_modes() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        runtime.set_target("item", json!({"route":"uia"}).as_object().unwrap().clone());
        let calls = std::cell::Cell::new(0);
        let bring = |_: &JsonObject, timeout: u64| {
            calls.set(calls.get() + 1);
            assert_eq!(timeout, 250);
            Ok(json!({
                "scrollIntoViewAcknowledged":true, "offscreenBefore":true, "offscreenAfter":false,
                "targetInViewObserved":true, "dispatched":true, "verified":false,
                "verificationMethod":"uia_scroll_item_readback", "fallbackAttempted":false,
                "dispatchPrimitiveAttempts":1, "dispatchPrimitiveAcknowledgements":1
            }).as_object().unwrap().clone())
        };
        let unexpected = |_: &JsonObject, _: u64| -> Result<JsonObject, ProviderError> { panic!("unexpected invoke") };
        let ops = UiaSemanticOps { scroll_into_view: &bring, invoke: &unexpected, ..UiaSemanticOps::live() };
        for mode in [None, Some("auto"), Some("semantic")] {
            let mut args = json!({"action":"scrollIntoView", "targetId":"item", "timeoutMs":250});
            if let Some(mode) = mode { args["executionMode"] = json!(mode); }
            let result = runtime.action_interact_dispatch_with_uia(
                &tool, 0, args.as_object().unwrap(), &mut None, &ops,
            );
            assert_eq!(result["ok"], true, "{result:?}");
            for level in ["standard", "summary"] {
                let view = crate::result::apply_evidence_level(result.clone(), Some(level), None);
                for section in ["evidence", if level == "standard" { "data" } else { "summary" }] {
                    assert_eq!(view[section]["scrollIntoViewAcknowledged"], true);
                    assert_eq!(view[section]["offscreenBefore"], true);
                    assert_eq!(view[section]["offscreenAfter"], false);
                    assert_eq!(view[section]["targetInViewObserved"], true);
                    assert_eq!(view[section]["verified"], false);
                    assert_eq!(view[section]["fallbackAttempted"], false);
                }
            }
        }
        assert_eq!(calls.get(), 3);
        for (mode, route) in [("background", "uia"), ("intrusive", "uia"), ("background", "dom"), ("intrusive", "dom"), ("semantic", "point")] {
            runtime.set_target("other", json!({"route":route, "windowHandleHash":"not-a-window"}).as_object().unwrap().clone());
            let args = json!({"action":"scrollIntoView", "targetId":"other", "executionMode":mode});
            let mut wake = None;
            let result = runtime.action_interact_dispatch_with_uia(&tool, 0, args.as_object().unwrap(), &mut wake, &ops);
            assert_eq!(result["error"]["code"], "validation_failed", "{result:?}");
            assert_eq!(result["evidence"]["dispatched"], false);
            assert_eq!(result["evidence"]["fallbackAttempted"], false);
            assert!(wake.is_none());
        }
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn scroll_into_view_failure_preserves_dispatch_and_blocks_blind_retry() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        runtime.set_target("item", json!({"route":"uia"}).as_object().unwrap().clone());
        for attempted in [false, true] {
            let bring = |_: &JsonObject, _: u64| {
                Err(ProviderError::new(if attempted { "provider_error" } else { "stale_target" }, "fixture failure", json!({
                    "dispatched":attempted, "dispatchPrimitiveAttempts":usize::from(attempted),
                    "dispatchPrimitiveAcknowledgements":0, "partialDispatchPossible":attempted,
                    "scrollIntoViewAcknowledged":false, "offscreenBefore":true,
                    "offscreenAfter":null, "targetInViewObserved":null, "fallbackAttempted":false
                }).as_object().unwrap().clone()))
            };
            let ops = UiaSemanticOps { scroll_into_view: &bring, ..UiaSemanticOps::live() };
            let result = runtime.action_interact_dispatch_with_uia(&tool, 0,
                json!({"action":"scrollIntoView", "targetId":"item"}).as_object().unwrap(), &mut None, &ops);
            assert_eq!(result["ok"], false);
            assert_eq!(result["evidence"]["dispatched"], attempted);
            assert_eq!(result["evidence"]["offscreenAfter"], Value::Null);
            assert_eq!(result["evidence"]["targetInViewObserved"], Value::Null);
            assert_eq!(result["evidence"]["scrollIntoViewAcknowledged"], false);
            assert_eq!(result["evidence"]["fallbackAttempted"], false);
            if attempted {
                assert_eq!(result["error"]["recoverable"], false);
                assert!(result["error"]["nextAction"].as_str().unwrap().contains("Do not repeat"));
            }
        }
    }

    #[test]
    fn semantic_scroll_failure_keeps_request_separate_from_partial_readback() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        runtime.set_target("scroll-test", json!({"route":"uia"}).as_object().unwrap().clone());
        let scroll = |_: &JsonObject, direction: &str, amount: usize, timeout_ms: u64| {
            assert_eq!((direction, amount, timeout_ms), ("right", 3, 250));
            Err(ProviderError::new("intrusive_fallback_required", "second step failed", json!({
                "dispatched":true, "dispatchPrimitiveAttempts":2, "dispatchPrimitiveAcknowledgements":1,
                "partialDispatchPossible":true, "scrollPercentBefore":20, "scrollPercentAfter":25,
                "scrollChangeObserved":true, "expectedScrollDirectionObserved":true,
                "scrollDirectionVerified":false, "visualChangeObserved":null,
            }).as_object().unwrap().clone()))
        };
        let ops = UiaSemanticOps { scroll: &scroll, ..UiaSemanticOps::live() };
        let args = json!({"action":"scroll", "targetId":"scroll-test", "deltaX":40, "timeoutMs":250});
        let result = runtime.action_interact_dispatch_with_uia(
            &tool, crate::result::now_ms(), args.as_object().unwrap(), &mut None, &ops,
        );
        assert_eq!(result["error"]["code"], "intrusive_fallback_required");
        assert_eq!(result["error"]["recoverable"], false);
        assert!(result["error"]["nextAction"].as_str().unwrap().contains("Do not repeat"));
        let ev = &result["evidence"];
        assert_eq!(ev["direction"], "right");
        assert_eq!(ev["amount"], 3);
        assert_eq!(ev["deltaX"], 40);
        assert_eq!(ev["deltaY"], 0);
        assert_eq!(ev["timeoutMs"], 250);
        assert_eq!(ev["dispatchPrimitiveAttempts"], 2);
        assert_eq!(ev["dispatchPrimitiveAcknowledgements"], 1);
        assert_eq!(ev["dispatched"], true);
        assert_eq!(ev["partialDispatchPossible"], true);
        assert_eq!(ev["scrollChangeObserved"], true);
        assert_eq!(ev["expectedScrollDirectionObserved"], true);
        assert_eq!(ev["scrollDirectionVerified"], false);
        assert_eq!(ev.get("visualChangeObserved"), Some(&Value::Null));
        assert_eq!(ev["verified"], false);
        assert_eq!(ev["fallbackAttempted"], false);
    }

    #[test]
    fn action_interact_timeout_and_semantic_scroll_preserve_integral_values_and_reject_invalid_inputs() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        runtime.set_target(
            "semantic-uia",
            json!({
                "route": "uia",
                "windowHandleHash": "not-a-window",
                "automationId": "synthetic-semantic-uia"
            })
            .as_object()
            .cloned()
            .unwrap(),
        );

        // Reject invalid timeoutMs before any UIA call or target lookup side effects.
        for invalid_timeout in [
            Value::Null,
            json!(true),
            json!("50"),
            json!([]),
            json!({}),
            json!(50.5),
            json!(49),
            json!(5001),
            json!(-1),
            json!(u64::MAX),
        ] {
            let uia_calls = std::cell::Cell::new(0);
            let invoke = |_: &JsonObject, _: u64| -> Result<JsonObject, ProviderError> {
                uia_calls.set(uia_calls.get() + 1);
                Ok(JsonObject::new())
            };
            let set_value = |_: &JsonObject, _: &str, _: u64| -> Result<JsonObject, ProviderError> {
                uia_calls.set(uia_calls.get() + 1);
                Ok(JsonObject::new())
            };
            let scroll = |_: &JsonObject, _: &str, _: usize, _: u64| -> Result<JsonObject, ProviderError> {
                uia_calls.set(uia_calls.get() + 1);
                Ok(JsonObject::new())
            };
            let ops = UiaSemanticOps {
                invoke: &invoke,
                set_value: &set_value,
                scroll: &scroll,
                ..UiaSemanticOps::live()
            };
            let args = json!({
                "action": "click",
                "targetId": "semantic-uia",
                "executionMode": "semantic",
                "timeoutMs": invalid_timeout,
            })
            .as_object()
            .cloned()
            .unwrap();
            let mut wake = None;
            let result = runtime.action_interact_dispatch_with_uia(
                &tool,
                crate::result::now_ms(),
                &args,
                &mut wake,
                &ops,
            );
            assert_eq!(result["ok"], json!(false), "{result:?}");
            assert_eq!(result["error"]["code"], json!("validation_failed"));
            assert_eq!(result["evidence"]["inputPath"], json!("$.timeoutMs"));
            assert_eq!(result["evidence"]["route"], json!("none"));
            assert_eq!(result["evidence"]["dispatched"], json!(false));
            assert_eq!(result["evidence"]["dispatchStage"], json!("before_dispatch"));
            assert_eq!(result["evidence"]["partialDispatchPossible"], json!(false));
            assert_eq!(result["evidence"]["verified"], json!(false));
            assert_eq!(uia_calls.get(), 0);
            assert!(wake.is_none());
        }

        // Preserve integral JSON floats for timeoutMs and semantic scroll deltaX/deltaY without direction inversion.
        for (args, expected_dir, expected_timeout, expected_dx, expected_dy) in [
            (json!({"action":"scroll", "targetId":"semantic-uia"}), "down", 800, 0, -120),
            (json!({"action":"scroll", "targetId":"semantic-uia", "deltaX":-40.0}), "left", 800, -40, 0),
            (json!({"action":"scroll", "targetId":"semantic-uia", "deltaX":40000}), "right", 800, 40000, 0),
            (json!({"action":"scroll", "targetId":"semantic-uia", "windowHandleHash":" NOT-a-WINDOW ", "deltaX":40}), "right", 800, 40, 0),
            (
                json!({ "action": "scroll", "targetId": "semantic-uia", "executionMode": "semantic", "deltaY": 120.0, "timeoutMs": 50.0 }),
                "up",
                50_u64,
                0,
                120,
            ),
            (
                json!({ "action": "scroll", "targetId": "semantic-uia", "executionMode": "auto", "deltaY": -120.0, "timeoutMs": 5000.0 }),
                "down",
                5000_u64,
                0,
                -120,
            ),
            (
                json!({ "action": "scroll", "targetId": "semantic-uia", "deltaX": -40.0, "deltaY": 0.0 }),
                "left",
                800_u64,
                -40,
                0,
            ),
            (
                json!({ "action": "scroll", "targetId": "semantic-uia", "deltaX": 40.0, "deltaY": 0 }),
                "right",
                800_u64,
                40,
                0,
            ),
        ] {
            let observed = std::cell::RefCell::new(None);
            let invoke = |_: &JsonObject, _: u64| -> Result<JsonObject, ProviderError> {
                panic!("unexpected invoke");
            };
            let set_value = |_: &JsonObject, _: &str, _: u64| -> Result<JsonObject, ProviderError> {
                panic!("unexpected set_value");
            };
            let scroll = |_: &JsonObject, dir: &str, amount: usize, timeout_ms: u64| -> Result<JsonObject, ProviderError> {
                *observed.borrow_mut() = Some((dir.to_string(), amount, timeout_ms));
                Ok(json!({ "action": "scroll", "direction": dir, "amount": amount })
                    .as_object()
                    .cloned()
                    .unwrap())
            };
            let ops = UiaSemanticOps {
                invoke: &invoke,
                set_value: &set_value,
                scroll: &scroll,
                ..UiaSemanticOps::live()
            };
            let mut wake = None;
            let result = runtime.action_interact_dispatch_with_uia(
                &tool,
                crate::result::now_ms(),
                args.as_object().unwrap(),
                &mut wake,
                &ops,
            );
            assert_eq!(
                *observed.borrow(),
                Some((expected_dir.to_string(), 3, expected_timeout))
            );
            assert_eq!(result["ok"], json!(true), "{result:?}");
            for section in ["data", "evidence"] {
                assert_eq!(result[section]["route"], json!("uia-semantic"));
                assert_eq!(result[section]["dispatched"], json!(true));
                assert_eq!(result[section]["verified"], json!(false));
                assert_eq!(result[section]["verificationMethod"], json!("uia_api_ack_only"));
                assert_eq!(result[section]["direction"], json!(expected_dir));
                assert_eq!(result[section]["amount"], json!(3));
                assert_eq!(result[section]["deltaX"], json!(expected_dx));
                assert_eq!(result[section]["deltaY"], json!(expected_dy));
                assert_eq!(result[section]["timeoutMs"], json!(expected_timeout));
            }
        }

        // Zero semantic scroll delta is a non-dispatched no-op and must not scroll right.
        for zero_args in [
            json!({ "action": "scroll", "targetId": "semantic-uia", "deltaX": 0.0 }),
            json!({ "action": "scroll", "targetId": "semantic-uia", "executionMode": "semantic", "deltaY": 0 }),
            json!({ "action": "scroll", "targetId": "semantic-uia", "executionMode": "auto", "deltaX": 0.0, "deltaY": 0.0, "verifyVisualChange": true }),
        ] {
            let result = runtime.run_tool("action.interact", &zero_args);
            assert_eq!(result["ok"], json!(true), "{result:?}");
            for section in ["data", "evidence"] {
                assert_eq!(result[section]["route"], json!("uia-semantic"));
                assert_eq!(result[section]["dispatched"], json!(false));
                assert_eq!(result[section]["dispatchStage"], json!("before_dispatch"));
                assert_eq!(result[section]["dispatchPrimitiveAttempts"], json!(0));
                assert_eq!(result[section]["dispatchPrimitiveAcknowledgements"], json!(0));
                assert_eq!(result[section]["noOp"], json!(true));
                assert_eq!(result[section]["noOpReason"], json!("zero_scroll_delta"));
                assert_eq!(result[section]["deltaX"], json!(0));
                assert_eq!(result[section]["deltaY"], json!(0));
                assert_eq!(result[section]["verified"], json!(false));
                assert_eq!(result[section]["verificationMethod"], json!("none"));
            }
        }

        let diagonal = runtime.run_tool("action.interact", &json!({
            "action":"scroll", "targetId":"semantic-uia", "deltaX":40, "deltaY":-120,
        }));
        assert_eq!(diagonal["error"]["code"], json!("validation_failed"));
        assert_eq!(diagonal["evidence"]["inputPath"], json!("$.deltaY"));
        assert_eq!(diagonal["evidence"]["dispatchPrimitiveAttempts"], json!(0));
        assert_eq!(diagonal["evidence"]["dispatched"], json!(false));

        // Explicit invalid deltaX/deltaY on semantic scroll reject before invoking UIA.
        for (field, invalid_val, expected_path) in [
            ("deltaX", json!(0.5), "$.deltaX"),
            ("deltaX", json!("0"), "$.deltaX"),
            ("deltaY", Value::Null, "$.deltaY"),
            ("deltaY", json!(i64::from(i32::MAX) + 1), "$.deltaY"),
        ] {
            let mut args = json!({
                "action": "scroll",
                "targetId": "semantic-uia",
                "executionMode": "semantic"
            })
            .as_object()
            .cloned()
            .unwrap();
            args.insert(field.to_string(), invalid_val);
            let result = runtime.run_tool("action.interact", &Value::Object(args));
            assert_eq!(result["ok"], json!(false), "{result:?}");
            assert_eq!(result["error"]["code"], json!("validation_failed"));
            assert_eq!(result["evidence"]["inputPath"], json!(expected_path));
            assert_eq!(result["evidence"]["route"], json!("none"));
            assert_eq!(result["evidence"]["dispatched"], json!(false));
            assert_eq!(result["evidence"]["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(result["evidence"]["verified"], json!(false));
        }
    }

    #[cfg(windows)]
    #[test]
    fn background_client_coordinates_never_reinterpret_resolved_screen_bounds() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for route in ["uia", "ocr", "image-template"] {
            let target = json!({
                "route":route, "windowHandleHash":"not-a-window",
                "bounds":{"left":-300,"top":600,"width":40,"height":20}
            });
            runtime.set_target(route, target.as_object().unwrap().clone());
            for action in ["click", "doubleClick", "rightClick", "longPress", "hover", "drag", "scroll"] {
                let args = json!({
                    "action":action, "targetId":route, "executionMode":"background",
                    "coordSpace":" CLIENT ", "toX":90, "toY":100, "deltaY":-120,
                    "minimizedStrategy":"background_wake", "verifyVisualChange":true,
                });
                let result = runtime.run_tool("action.interact", &args);
                assert_eq!(result["error"]["code"], "validation_failed", "{route} {action}: {result:?}");
                let evidence = &result["evidence"];
                assert_eq!(evidence["inputPath"], "$.coordSpace");
                for key in ["minimizedWakeAttempted", "captureAttempted", "dispatched", "verified"] {
                    assert_eq!(evidence[key], false, "{key}");
                }
                assert!(evidence["visualChangeObserved"].is_null());
            }
            for (args, expected) in [
                (json!({}), (-280, 610)),
                (json!({"coordSpace":"screen"}), (-280, 610)),
                (json!({"coordSpace":"client", "x":12, "y":34}), (12, 34)),
            ] {
                let prepared = BackgroundAction::parse("hover", args.as_object().unwrap(), target.as_object()).unwrap();
                let BackgroundAction::Hover(x, y) = prepared else { panic!("hover") };
                assert_eq!((x, y), expected);
            }
            for (args, path) in [
                (json!({"coordSpace":"client", "x":10}), "$.y"),
                (json!({"coordSpace":"client", "y":20}), "$.x"),
            ] {
                let Err((missing, _)) = BackgroundAction::parse("click", args.as_object().unwrap(), target.as_object())
                    else { panic!("partial client point accepted") };
                assert_eq!(missing, path);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn background_action_rejects_invalid_button_coord_space_strategy_and_ratio_before_wake() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for (extra, expected_path) in [
            (json!({ "button": "primary" }), "$.button"),
            (json!({ "button": 2 }), "$.button"),
            (json!({ "coordSpace": "window" }), "$.coordSpace"),
            (json!({ "coordSpace": true }), "$.coordSpace"),
            (json!({ "minimizedStrategy": "restore" }), "$.minimizedStrategy"),
            (json!({ "minimizedStrategy": 1 }), "$.minimizedStrategy"),
            (json!({ "verifyVisualChange": "true" }), "$.verifyVisualChange"),
            (json!({ "verifyMinChangeRatio": 0.0 }), "$.verifyMinChangeRatio"),
            (json!({ "verifyMinChangeRatio": 1.5 }), "$.verifyMinChangeRatio"),
            (json!({ "verifyMinChangeRatio": "0.01" }), "$.verifyMinChangeRatio"),
        ] {
            let mut args = json!({
                "action": "click",
                "executionMode": "background",
                "windowHandleHash": "not-a-window",
                "x": 10,
                "y": 20,
            })
            .as_object()
            .cloned()
            .unwrap();
            for (k, v) in extra.as_object().unwrap() {
                args.insert(k.clone(), v.clone());
            }
            let result = runtime.run_tool("action.interact", &Value::Object(args));
            assert_eq!(result["ok"], json!(false), "{result:?}");
            assert_eq!(result["error"]["code"], json!("validation_failed"));
            assert_eq!(result["evidence"]["inputPath"], json!(expected_path));
            assert_eq!(result["evidence"]["dispatched"], json!(false));
            assert_eq!(result["evidence"]["captureAttempted"], json!(false));
            assert_eq!(result["evidence"]["minimizedWakeAttempted"], json!(false));
            assert_eq!(result["evidence"]["verified"], json!(false));
        }
    }

    #[test]
    fn legacy_semantic_actions_preserve_integral_floats_and_reject_invalid_inputs_before_dispatch() {
        let mut env = crate::types::RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS".to_string(),
            "1".to_string(),
        );
        let runtime = Runtime::new(env);
        runtime.set_target(
            "semantic-uia",
            json!({
                "route": "uia",
                "windowHandleHash": "not-a-window",
                "automationId": "synthetic-legacy-semantic-uia"
            })
            .as_object()
            .cloned()
            .unwrap(),
        );

        // Preserve integral JSON floats for timeoutMs and scroll amount without losing budgets.
        let click_tool = crate::catalog::tool_by_name("action.click").unwrap();
        let scroll_tool = crate::catalog::tool_by_name("action.scroll").unwrap();
        let set_val_tool = crate::catalog::tool_by_name("action.setValue").unwrap();
        let select_tool = crate::catalog::tool_by_name("action.select").unwrap();

        let observed_click = std::cell::Cell::new(0_u64);
        let observed_scroll = std::cell::RefCell::new(None);
        let observed_set_val = std::cell::RefCell::new(None);
        let observed_select = std::cell::RefCell::new(None);

        let invoke = |_: &JsonObject, timeout_ms: u64| -> Result<JsonObject, ProviderError> {
            observed_click.set(timeout_ms);
            Ok(json!({ "route": "uia-semantic", "dispatched": true, "verified": false })
                .as_object()
                .cloned()
                .unwrap())
        };
        let scroll = |_: &JsonObject, dir: &str, amount: usize, timeout_ms: u64| -> Result<JsonObject, ProviderError> {
            *observed_scroll.borrow_mut() = Some((dir.to_string(), amount, timeout_ms));
            Ok(json!({ "route": "uia-semantic", "dispatched": true, "verified": false })
                .as_object()
                .cloned()
                .unwrap())
        };
        let set_value = |_: &JsonObject, val: &str, timeout_ms: u64| -> Result<JsonObject, ProviderError> {
            *observed_set_val.borrow_mut() = Some((val.to_string(), timeout_ms));
            Ok(json!({ "route": "uia-semantic", "dispatched": true, "verified": false })
                .as_object()
                .cloned()
                .unwrap())
        };
        let select = |_: &JsonObject, val: &str, timeout_ms: u64| -> Result<JsonObject, ProviderError> {
            *observed_select.borrow_mut() = Some((val.to_string(), timeout_ms));
            Ok(json!({ "route": "uia-semantic", "dispatched": true, "verified": false })
                .as_object()
                .cloned()
                .unwrap())
        };
        let ops = LegacySemanticUiaOps {
            invoke: &invoke,
            scroll: &scroll,
            set_value: &set_value,
            select: &select,
        };

        let cached = runtime.get_target("semantic-uia");
        let res_click = runtime.action_click_dispatch_with_uia(
            &click_tool,
            crate::result::now_ms(),
            json!({ "targetId": "semantic-uia", "timeoutMs": 50.0 }).as_object().unwrap(),
            cached.as_ref(),
            &ops,
        );
        assert_eq!(res_click["ok"], json!(true));
        assert_eq!(observed_click.get(), 50);
        assert_eq!(res_click["evidence"]["timeoutMs"], json!(50));

        let res_scroll = runtime.action_scroll_dispatch_with_uia(
            &scroll_tool,
            crate::result::now_ms(),
            json!({ "targetId": "semantic-uia", "direction": "up", "amount": 7.0, "timeoutMs": 1200.0 })
                .as_object()
                .unwrap(),
            cached.as_ref(),
            &ops,
        );
        assert_eq!(res_scroll["ok"], json!(true));
        assert_eq!(*observed_scroll.borrow(), Some(("up".to_string(), 7, 1200)));
        assert_eq!(res_scroll["evidence"]["amount"], json!(7));
        assert_eq!(res_scroll["evidence"]["timeoutMs"], json!(1200));

        let res_set = runtime.action_set_value_dispatch_with_uia(
            &set_val_tool,
            crate::result::now_ms(),
            json!({ "targetId": "semantic-uia", "value": "", "timeoutMs": 60.0 })
                .as_object()
                .unwrap(),
            cached.as_ref(),
            &ops,
        );
        assert_eq!(res_set["ok"], json!(true));
        assert_eq!(*observed_set_val.borrow(), Some((String::new(), 60)));
        assert_eq!(res_set["evidence"]["timeoutMs"], json!(60));

        let res_select = runtime.action_select_dispatch_with_uia(
            &select_tool,
            crate::result::now_ms(),
            json!({ "targetId": "semantic-uia", "value": "opt-1", "timeoutMs": 5000.0 })
                .as_object()
                .unwrap(),
            cached.as_ref(),
            &ops,
        );
        assert_eq!(res_select["ok"], json!(true));
        assert_eq!(*observed_select.borrow(), Some(("opt-1".to_string(), 5000)));
        assert_eq!(res_select["evidence"]["timeoutMs"], json!(5000));

        // Reject invalid explicit inputs before target lookup or provider dispatch.
        for (tool_name, args, expected_path) in [
            ("action.click", json!({ "timeoutMs": 800 }), "$.targetId"),
            ("action.click", json!({ "targetId": " ", "timeoutMs": 800 }), "$.targetId"),
            ("action.click", json!({ "targetId": "missing", "timeoutMs": 49 }), "$.timeoutMs"),
            ("action.click", json!({ "targetId": "semantic-uia", "timeoutMs": 50.5 }), "$.timeoutMs"),
            ("action.click", json!({ "targetId": "semantic-uia", "timeoutMs": "50" }), "$.timeoutMs"),
            ("action.scroll", json!({ "targetId": "missing" }), "$.direction"),
            ("action.scroll", json!({ "targetId": "semantic-uia", "direction": "sideways" }), "$.direction"),
            ("action.scroll", json!({ "targetId": "semantic-uia", "direction": 1 }), "$.direction"),
            ("action.scroll", json!({ "targetId": "missing", "direction": "down", "amount": 0 }), "$.amount"),
            ("action.scroll", json!({ "targetId": "semantic-uia", "direction": "down", "amount": 21 }), "$.amount"),
            ("action.scroll", json!({ "targetId": "semantic-uia", "direction": "down", "amount": 2.5 }), "$.amount"),
            ("action.scroll", json!({ "targetId": "semantic-uia", "direction": "down", "timeoutMs": 5001 }), "$.timeoutMs"),
            ("action.setValue", json!({ "targetId": "missing" }), "$.value"),
            ("action.setValue", json!({ "targetId": "semantic-uia", "value": 123 }), "$.value"),
            ("action.setValue", json!({ "targetId": "semantic-uia", "value": "ok", "timeoutMs": null }), "$.timeoutMs"),
            ("action.select", json!({ "targetId": "missing" }), "$.value"),
            ("action.select", json!({ "targetId": "semantic-uia", "value": false }), "$.value"),
            ("action.select", json!({ "targetId": "semantic-uia", "value": "ok", "timeoutMs": 10 }), "$.timeoutMs"),
        ] {
            let result = runtime.run_tool(tool_name, &args);
            assert_eq!(result["ok"], json!(false), "{tool_name}: {args}");
            assert_eq!(result["error"]["code"], json!("validation_failed"), "{tool_name}: {args}");
            let evidence = &result["evidence"];
            assert_eq!(evidence["inputPath"], json!(expected_path), "{tool_name}: {args}");
            assert_eq!(evidence["route"], json!("none"));
            assert_eq!(evidence["dispatched"], json!(false));
            assert_eq!(evidence["dispatchStage"], json!("before_dispatch"));
            assert_eq!(evidence["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(evidence["dispatchPrimitiveAcknowledgements"], json!(0));
            assert_eq!(evidence["partialDispatchPossible"], json!(false));
            assert_eq!(evidence["verified"], json!(false));
            assert_eq!(evidence["visualChangeObserved"], Value::Null);
            assert!(evidence.get("foregroundPreserved").is_some());
            assert!(evidence.get("cursorPreserved").is_some());
            assert!(!result.contains_key("data"));
        }
    }

    #[test]
    fn target_read_validates_before_provider_and_requires_scoped_uia_identity() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.read").unwrap();
        for args in [json!({}), json!({"targetId":" "}), json!({"targetId":"id","includeValue":1}),
            json!({"targetId":"id","includeText":null}),
            json!({"targetId":"id","includeRangeValue":1}),
            json!({"targetId":"id","includeScroll":null}),
            json!({"targetId":"id","maxChars":0}), json!({"targetId":"id","maxChars":16385}),
            json!({"targetId":"id","timeoutMs":49}), json!({"targetId":"id","unknown":true})] {
            let result = runtime.target_read(&tool, 0, &args, |_,_,_,_,_,_,_,_,_| panic!("invalid read called provider"));
            assert_eq!(result["error"]["code"], "validation_failed", "{args}");
            assert_eq!(result["evidence"]["liveReadAttempted"], false);
            assert_eq!(result["evidence"]["valueReadAttempted"], false);
            assert_eq!(result["evidence"]["textReadAttempted"], false);
            assert_eq!(result["evidence"]["rangeValueReadAttempted"], false);
            assert_eq!(result["evidence"]["scrollReadAttempted"], false);
        }
        let missing = runtime.target_read(&tool, 0, &json!({"targetId":"id"}), |_,_,_,_,_,_,_,_,_| panic!("missing target"));
        assert_eq!(missing["error"]["code"], "target_not_found");
        for target in [json!({"kind":"point"}), json!({"kind":"uia","runtimeIdHash":"rid"}),
            json!({"kind":"uia","windowHandleHash":"window"})] {
            runtime.set_target("id", target.as_object().unwrap().clone());
            let result = runtime.target_read(&tool, 0, &json!({"targetId":"id"}), |_,_,_,_,_,_,_,_,_| panic!("unsupported scope"));
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["liveReadAttempted"], false);
        }
    }

    #[test]
    fn target_read_dom_routes_live_samples_without_refreshing_the_locator() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.read").unwrap();
        let target = json!({"kind":"dom","route":"dom","wsUrl":"ws://127.0.0.1:1/page/fixture",
            "selector":"#entry","text":"","role":""});
        runtime.set_target("dom", target.as_object().unwrap().clone());
        let stored_at = runtime.cached_target("dom").unwrap().stored_at;
        for field in ["includeRangeValue"] {
            let result = runtime.target_read(&tool, 0, &json!({"targetId":"dom",(field):true}),
                |_,_,_,_,_,_,_,_,_| panic!("unsupported DOM content reached provider"));
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["inputPath"], format!("$.{field}"));
            assert_eq!(result["evidence"]["liveReadAttempted"], false);
        }
        let result = runtime.target_read(&tool, 0, &json!({"targetId":"dom","includeValue":true,
            "includeText":true,"includeRangeValue":false,"includeScroll":true,"maxChars":3,"timeoutMs":100}),
            |actual, value, text, selection, range, scroll, limit, timeout, offset| {
                assert_eq!(actual, target.as_object().unwrap()); assert_eq!(offset, 0);
                assert_eq!((value,text,selection,range,scroll,limit,timeout), (true,true,false,false,true,3,100));
                Ok(json!({"provider":"dom","identitySemantics":"locator_requery",
                    "isEnabled":true,"valueObservation":"observed","values":[{"text":"私密🪟"}],
                    "textObservation":"observed","texts":[{"text":"正文🪟"}],
                    "scrollReadAttempted":true,"scrollObservation":"observed",
                    "scrollValues":[{"unit":"css_px","scope":"resolved_element","scrollLeft":-47.125,"scrollTop":73.625,
                        "scrollWidth":840.0,"scrollHeight":1200.0,"clientWidth":420.0,"clientHeight":300.0}]}).as_object().unwrap().clone())
            });
        assert_eq!(result["ok"], true);
        assert_eq!(result["data"]["values"], json!([{"text":"私密🪟"}]));
        assert_eq!(result["data"]["texts"], json!([{"text":"正文🪟"}]));
        assert_eq!(result["data"]["includeScroll"], true);
        assert_eq!(result["data"]["scrollValues"][0]["scrollLeft"], -47.125);
        assert_eq!(result["data"]["scrollValues"][0]["scrollTop"], 73.625);
        assert_eq!(result["evidence"]["scrollReadAttempted"], true);
        assert_eq!(result["evidence"]["scrollObservation"], "observed");
        assert!(result["evidence"].get("scrollValues").is_none());
        assert_eq!(result["evidence"]["identitySemantics"], "locator_requery");
        assert_eq!(result["evidence"]["dispatched"], false);
        assert!(!serde_json::to_string(&result["evidence"]).unwrap().contains("私密"));
        assert!(!serde_json::to_string(&result["evidence"]).unwrap().contains("正文"));
        assert!(!serde_json::to_string(&result["evidence"]).unwrap().contains("-47.125"));
        assert!(!serde_json::to_string(&result["evidence"]).unwrap().contains("73.625"));
        let summary = crate::result::apply_evidence_level(result, None, None);
        assert!(!serde_json::to_string(&summary).unwrap().contains("私密"));
        assert!(!serde_json::to_string(&summary).unwrap().contains("正文"));
        assert!(!serde_json::to_string(&summary).unwrap().contains("-47.125"));
        assert!(!serde_json::to_string(&summary).unwrap().contains("73.625"));
        assert_eq!(summary["summary"]["textsCount"], 1);
        assert_eq!(summary["summary"]["valuesCount"], 1);
        assert_eq!(summary["summary"]["scrollValuesCount"], 1);
        assert_eq!(runtime.cached_target("dom").unwrap().stored_at, stored_at);
        assert_eq!(runtime.get_target("dom").unwrap(), target.as_object().unwrap().clone());
    }

    #[test]
    fn target_read_keeps_value_only_in_data_without_refreshing_cached_target() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.read").unwrap();
        let target = json!({"kind":"uia","windowHandleHash":"window","runtimeIdHash":"rid","name":"cached"});
        runtime.set_target("id", target.as_object().unwrap().clone());
        let stored_at = runtime.cached_target("id").unwrap().stored_at;
        for flags in 0..16 {
            let (include, include_text, include_range, include_scroll) = (flags & 1 != 0, flags & 2 != 0, flags & 4 != 0, flags & 8 != 0);
            let result = runtime.target_read(&tool, 0, &json!({"targetId":" id ","includeValue":include,"includeText":include_text,"includeRangeValue":include_range,"includeScroll":include_scroll,"maxChars":4.0,"timeoutMs":50.0}),
                |actual, requested, requested_text, selection, requested_range, scroll, limit, timeout, offset| {
                    assert_eq!(actual, target.as_object().unwrap()); assert_eq!(offset, 0);
                    assert_eq!((requested,limit,timeout), (include,4,50));
                    assert_eq!(requested_text, include_text);
                    assert!(!selection);
                    assert_eq!(scroll, include_scroll);
                    assert_eq!(requested_range, include_range);
                    Ok(json!({"isEnabled":true,"isSelected":null,"valueObservation":if include {"observed"} else {"not_requested"},
                        "valueReadAttempted":include,"values":if include {json!([{"text":"synthetic-text"}])} else {json!([])},
                        "textReadAttempted":include_text,"texts":if include_text {json!([{"text":"synthetic-document"}])} else {json!([])},
                        "rangeValueReadAttempted":include_range,"rangeValues":if include_range {json!([{"value":-23.75,"minimum":-40.0,"maximum":100.0,"smallChange":null,"largeChange":10.0,"isReadOnly":false}])} else {json!([])},
                        "scrollReadAttempted":include_scroll,"scrollObservation":if include_scroll {"observed"} else {"not_requested"},
                        "scrollValues":if include_scroll {json!([{"horizontalScrollable":true,"horizontalPercent":37.625,"horizontalViewSize":12.75}])} else {json!([])}
                    }).as_object().unwrap().clone())
                });
            assert_eq!(result["ok"], true);
            assert_eq!(result["evidence"]["dispatched"], false);
            assert!(!serde_json::to_string(&result["evidence"]).unwrap().contains("synthetic-text"));
            assert_eq!(result["data"]["includeText"], include_text);
            assert_eq!(result["data"]["texts"].as_array().unwrap().len(), usize::from(include_text));
            assert!(!serde_json::to_string(&result["evidence"]).unwrap().contains("synthetic-document"));
            assert!(result["evidence"].get("texts").is_none());
            assert_eq!(result["data"]["includeRangeValue"], include_range);
            assert_eq!(result["data"]["rangeValues"].as_array().unwrap().len(), usize::from(include_range));
            assert!(result["evidence"].get("rangeValues").is_none());
            assert!(!serde_json::to_string(&result["evidence"]).unwrap().contains("-23.75"));
            assert_eq!(result["data"]["includeScroll"], include_scroll);
            assert_eq!(result["data"]["scrollValues"].as_array().unwrap().len(), usize::from(include_scroll));
            assert_eq!(result["evidence"]["scrollReadAttempted"], include_scroll);
            assert!(result["evidence"].get("scrollValues").is_none());
            assert!(!serde_json::to_string(&result["evidence"]).unwrap().contains("37.625"));
            let summary = crate::result::apply_evidence_level(result, None, None);
            assert!(!serde_json::to_string(&summary).unwrap().contains("synthetic-text"));
            assert!(!serde_json::to_string(&summary).unwrap().contains("synthetic-document"));
            assert_eq!(summary["summary"]["valuesCount"], usize::from(include));
            assert_eq!(summary["summary"]["textsCount"], usize::from(include_text));
            assert_eq!(summary["summary"]["rangeValuesCount"], usize::from(include_range));
            assert_eq!(summary["summary"]["scrollValuesCount"], usize::from(include_scroll));
            assert!(!serde_json::to_string(&summary).unwrap().contains("37.625"));
            assert!(!serde_json::to_string(&summary).unwrap().contains("-23.75"));
        }
        assert_eq!(runtime.cached_target("id").unwrap().stored_at, stored_at);
        assert_eq!(runtime.get_target("id").unwrap(), target.as_object().unwrap().clone());
        let failed = runtime.target_read(&tool, 0, &json!({"targetId":"id"}), |_,_,_,_,_,_,_,_,_|
            Err(ProviderError::new("stale_target","Synthetic identity mismatch",JsonObject::new())));
        assert_eq!(failed["error"]["code"], "stale_target");
        assert_eq!(failed["evidence"]["liveReadAttempted"], true);
        assert_eq!(failed["evidence"]["dispatched"], false);
    }

    #[test]
    fn target_read_pagination_routes_offsets_and_keeps_cursor_in_direct_data() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.read").unwrap();
        runtime.set_target("id", json!({"kind":"uia","windowHandleHash":"window","runtimeIdHash":"rid"}).as_object().unwrap().clone());
        for offset in [0, 1, 65536] {
            let result = runtime.target_read(&tool, 0, &json!({"targetId":"id","includeText":true,"textOffset":offset}),
                |_,_,text,selection,_,_,limit,timeout,actual_offset| {
                    assert!(text && !selection);
                    assert_eq!((actual_offset,limit,timeout), (offset,4096,1000));
                    Ok(json!({"texts":[{"text":"synthetic-page"}],"textOffset":offset,"textNextOffset":offset+1,
                        "textConsistency":"live_sequential_not_snapshot"}).as_object().unwrap().clone())
                });
            assert_eq!(result["ok"], true);
            assert_eq!(result["data"]["textNextOffset"], offset+1);
            assert!(result["evidence"].get("textNextOffset").is_none());
            let summary = crate::result::apply_evidence_level(result, None, None);
            assert!(!serde_json::to_string(&summary).unwrap().contains("textNextOffset"));
            assert!(!serde_json::to_string(&summary).unwrap().contains("synthetic-page"));
        }
        runtime.set_target("dom", json!({"kind":"dom"}).as_object().unwrap().clone());
        for offset in [0,1,65536] {
            let rejected = runtime.target_read(&tool, 0, &json!({"targetId":"dom","includeText":true,"textOffset":offset}),
                |_,_,_,_,_,_,_,_,_| panic!("DOM offset reached provider"));
            assert_eq!(rejected["error"]["code"], "validation_failed");
            assert_eq!(rejected["evidence"]["inputPath"], "$.textOffset");
            assert_eq!(rejected["evidence"]["liveReadAttempted"], false);
        }
    }

    #[test]
    fn target_read_selection_requires_explicit_text_and_keeps_ranges_only_in_data() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("target.read").unwrap();
        for args in [
            json!({"targetId":"id","textScope":"selection"}),
            json!({"targetId":"id","textScope":"selection","includeText":false}),
            json!({"targetId":"id","textScope":"invalid","includeText":true}),
        ] {
            let result = runtime.target_read(&tool, 0, &args, |_,_,_,_,_,_,_,_,_| panic!("invalid scope reached provider"));
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["liveReadAttempted"], false);
        }
        runtime.set_target("id", json!({"kind":"uia","windowHandleHash":"window","runtimeIdHash":"rid"}).as_object().unwrap().clone());
        let result = runtime.target_read(&tool, 0, &json!({
            "targetId":"id","textScope":"selection","includeText":true,"maxChars":4
        }), |_, value, text, selection, range, scroll, limit, timeout, offset| {
            assert_eq!((value,text,selection,range,scroll,limit,timeout), (false,true,true,false,false,4,1000)); assert_eq!(offset, 0);
            Ok(json!({"textObservation":"observed","textReturnedChars":4,"textTruncated":false,
                "selectionRangeCount":2,"selectionRangesInspected":2,"selectionCollapsedRanges":0,
                "texts":[{"rangeIndex":0,"text":"甲😀"},{"rangeIndex":1,"text":"乙丙"}]}).as_object().unwrap().clone())
        });
        assert_eq!(result["ok"], true);
        assert_eq!(result["data"]["texts"][1]["rangeIndex"], 1);
        assert_eq!(result["data"]["textScope"], "selection");
        assert_eq!(result["evidence"]["textScope"], "selection");
        assert!(result["evidence"].get("texts").is_none());
        assert!(!serde_json::to_string(&result["evidence"]).unwrap().contains("甲"));
        let summary = crate::result::apply_evidence_level(result, None, None);
        assert_eq!(summary["summary"]["textsCount"], 2);
        assert!(!serde_json::to_string(&summary).unwrap().contains("乙丙"));
        runtime.set_target("id", json!({"kind":"dom"}).as_object().unwrap().clone());
        let rejected = runtime.target_read(&tool, 0, &json!({
            "targetId":"id","textScope":"selection","includeText":true
        }), |_,_,_,_,_,_,_,_,_| panic!("DOM selection reached provider"));
        assert_eq!(rejected["error"]["code"], "validation_failed");
        assert_eq!(rejected["evidence"]["liveReadAttempted"], false);
    }

    #[test]
    fn target_preview_reports_time_in_cache_without_refreshing_or_promoting_the_entry() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let id = "uia:cached";
        let preview = || runtime.run_tool("target.preview", &json!({"targetId":id}));
        runtime.set_target(id, JsonObject::from_iter([("name".into(), json!("before"))]));
        let original = {
            let mut state = runtime.state.write().unwrap();
            let entry = state.targets.get_mut(id).unwrap();
            entry.stored_at -= std::time::Duration::from_secs(2);
            entry.stored_at
        };
        let first = preview();
        assert_eq!(first["data"]["target"]["name"], "before");
        assert!(first["data"]["cacheAgeMs"].as_u64().unwrap() >= 2_000);
        assert_eq!(first["evidence"]["cacheAgeMs"], first["data"]["cacheAgeMs"]);
        assert_eq!(first["stalenessMs"], Value::Null);
        assert_eq!(runtime.cached_target(id).unwrap().stored_at, original);

        runtime.set_target(id, JsonObject::from_iter([("name".into(), json!("after"))]));
        assert!(runtime.cached_target(id).unwrap().stored_at > original);
        for i in 1..crate::runtime::MAX_TARGETS {
            runtime.set_target(format!("other:{i}"), JsonObject::new());
        }
        assert_eq!(preview()["data"]["target"], json!({"name":"after"}));
        runtime.set_target("last", JsonObject::new());
        let missing = preview();
        assert_eq!(missing["error"]["code"], "target_not_found");
        assert!(missing["evidence"].get("cacheAgeMs").is_none());
    }

    #[test]
    fn target_preview_rejects_include_screenshot_and_reports_read_only_non_capture_evidence() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let mut stored = JsonObject::new();
        stored.insert("targetId".to_string(), json!("point:test-preview"));
        stored.insert("kind".to_string(), json!("point"));
        stored.insert("route".to_string(), json!("point"));
        runtime.set_target("point:test-preview", stored);

        for ok_args in [
            json!({ "targetId": "point:test-preview" }),
            json!({ "targetId": "point:test-preview", "includeScreenshot": false }),
        ] {
            let ok_res = runtime.run_tool("target.preview", &ok_args);
            assert_eq!(ok_res["ok"], json!(true), "{ok_args}");
            for section in [&ok_res["data"], &ok_res["evidence"]] {
                assert_eq!(section["previewOnly"], json!(true));
                assert_eq!(section["cacheOnly"], true);
                assert_eq!(section["liveReadAttempted"], false);
                assert_eq!(section["captureAttempted"], json!(false));
                assert_eq!(section["captureProduced"], json!(false));
                assert_eq!(section["dispatched"], json!(false));
                assert_eq!(section["verified"], json!(false));
            }
        }

        let missing = runtime.run_tool("target.preview", &json!({ "targetId": "point:missing" }));
        assert_eq!(missing["error"]["code"], json!("target_not_found"));
        assert_eq!(missing["evidence"]["previewOnly"], json!(true));
        assert_eq!(missing["evidence"]["cacheOnly"], true);
        assert_eq!(missing["evidence"]["liveReadAttempted"], false);
        assert_eq!(missing["evidence"]["captureAttempted"], json!(false));
        assert_eq!(missing["evidence"]["dispatched"], json!(false));
        assert_eq!(missing["evidence"]["verified"], json!(false));

        for (bad_args, expected_path) in [
            (json!({}), "$.targetId"),
            (json!({ "targetId": "  " }), "$.targetId"),
            (json!({ "targetId": 99 }), "$.targetId"),
            (
                json!({ "targetId": "point:test-preview", "includeScreenshot": true }),
                "$.includeScreenshot",
            ),
            (
                json!({ "targetId": "point:test-preview", "includeScreenshot": "false" }),
                "$.includeScreenshot",
            ),
        ] {
            let res = runtime.run_tool("target.preview", &bad_args);
            assert_eq!(res["ok"], json!(false), "{bad_args}");
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{bad_args}");
            assert_eq!(res["evidence"]["inputPath"], json!(expected_path), "{bad_args}");
            assert_eq!(res["evidence"]["previewOnly"], json!(true));
            assert_eq!(res["evidence"]["liveReadAttempted"], false);
            assert!(res["evidence"].get("cacheAgeMs").is_none());
            assert_eq!(res["evidence"]["captureAttempted"], json!(false));
            assert_eq!(res["evidence"]["captureProduced"], json!(false));
            assert_eq!(res["evidence"]["dispatched"], json!(false));
            assert_eq!(res["evidence"]["verified"], json!(false));
        }
    }

    #[test]
    fn target_resolve_enforces_geometry_guard_bounds_and_common_inputs_before_target_storage() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());

        // Valid guarded point (including zero-extent point and top-level windowHandleHash) stores normalized target.
        let guarded_ok = runtime.run_tool(
            "target.resolve",
            &json!({
                "kind": "point",
                "bounds": { "left": 25.0, "top": 30.0, "width": 0.0, "height": 0.0 },
                "guardBounds": { "left": 0, "top": 0, "width": 100, "height": 100 },
                "windowHandleHash": " 0123456789ABCDEF ",
                "query": { "windowHandleHash": "0123456789abcdef" }
            }),
        );
        assert_eq!(guarded_ok["ok"], json!(true), "{guarded_ok:?}");
        let stored_id = guarded_ok["data"]["targetId"].as_str().unwrap();
        let stored = runtime.get_target(stored_id).unwrap();
        assert_eq!(
            stored["bounds"],
            json!({ "left": 25, "top": 30, "width": 0, "height": 0 })
        );
        assert_eq!(stored["windowHandleHash"], json!("0123456789abcdef"));
        assert_eq!(
            extract_point_from_args_or_target(&JsonObject::new(), Some(&stored)),
            Some((25, 30))
        );
        for section in [&guarded_ok["data"], &guarded_ok["evidence"]] {
            assert_eq!(section["resolverAttempted"], json!(true));
            assert_eq!(section["targetResolved"], json!(true));
            assert_eq!(section["targetStored"], json!(true));
            assert_eq!(section["guardBoundsChecked"], json!(true));
            assert_eq!(section["withinGuardBounds"], json!(true));
            assert_eq!(section["dispatched"], json!(false));
            assert_eq!(section["verified"], json!(false));
        }

        let before_count = runtime.state.read().unwrap().targets.len();
        for (bad_args, expected_path) in [
            (json!({}), "$.kind"),
            (json!({ "kind": 123 }), "$.kind"),
            (json!({ "kind": "unknown" }), "$.kind"),
            (json!({ "kind": "point", "extraField": true }), "$.extraField"),
            (json!({ "kind": "uia", "query": "not-an-object" }), "$.query"),
            (json!({ "kind": "point", "sessionId": "   ", "bounds": { "left": 0, "top": 0, "width": 1, "height": 1 } }), "$.sessionId"),
            (json!({ "kind": "dom", "windowHandleHash": "abc", "query": { "selector": "button" } }), "$.windowHandleHash"),
            (json!({ "kind": "dom", "query": { "windowHandleHash": "abc", "selector": "button" } }), "$.query.windowHandleHash"),
            (json!({ "kind": "point", "sessionId": 42, "bounds": { "left": 0, "top": 0, "width": 1, "height": 1 } }), "$.sessionId"),
            (json!({ "kind": "point", "windowHandleHash": "   ", "bounds": { "left": 0, "top": 0, "width": 1, "height": 1 } }), "$.windowHandleHash"),
            (
                json!({
                    "kind": "point",
                    "windowHandleHash": "aaaa",
                    "query": { "windowHandleHash": "bbbb" },
                    "bounds": { "left": 0, "top": 0, "width": 1, "height": 1 }
                }),
                "$.windowHandleHash",
            ),
            (json!({ "kind": "point" }), "$.bounds"),
            (json!({ "kind": "point", "bounds": "bad" }), "$.bounds"),
            (json!({ "kind": "point", "bounds": { "left": 0, "top": 0, "width": 1 } }), "$.bounds.height"),
            (json!({ "kind": "point", "bounds": { "left": 0, "top": 0, "width": -1, "height": 1 } }), "$.bounds.width"),
            (json!({ "kind": "point", "bounds": { "left": 0, "top": 0, "width": 1, "height": 1, "extra": 2 } }), "$.bounds.extra"),
            (json!({ "kind": "window-region", "bounds": { "left": 0, "top": 0, "width": 0, "height": 10 } }), "$.bounds.width"),
            (json!({ "kind": "window-region", "bounds": { "left": 0, "top": 0, "width": 10, "height": 0 } }), "$.bounds.height"),
            (
                json!({
                    "kind": "point",
                    "bounds": { "left": 10, "top": 10, "width": 20, "height": 20 },
                    "guardBounds": { "left": 0, "top": 0, "width": -5, "height": 100 }
                }),
                "$.guardBounds.width",
            ),
            (
                json!({
                    "kind": "point",
                    "bounds": { "left": 90, "top": 10, "width": 20, "height": 20 },
                    "guardBounds": { "left": 0, "top": 0, "width": 100, "height": 100 }
                }),
                "$.bounds",
            ),
            (
                json!({
                    "kind": "window-region",
                    "bounds": { "left": 0, "top": 0, "width": 10, "height": 10 },
                    "query": { "windowHandleHash": 123 }
                }),
                "$.query.windowHandleHash",
            ),
        ] {
            let res = runtime.run_tool("target.resolve", &bad_args);
            assert_eq!(res["ok"], json!(false), "{bad_args}: {res:?}");
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{bad_args}");
            let ev = &res["evidence"];
            assert_eq!(ev["inputPath"], json!(expected_path), "{bad_args}: {ev}");
            assert_eq!(ev["route"], json!("none"), "{bad_args}");
            if bad_args["kind"] == "dom" {
                assert_eq!(ev["degradedReason"], "target_resolve_window_handle_hash_conflict");
                assert_eq!(ev.get("visualChangeObserved"), Some(&Value::Null));
            }
            for key in [
                "resolverAttempted",
                "targetResolved",
                "targetStored",
                "captureAttempted",
                "captureProduced",
                "minimizedWakeAttempted",
                "minimizedWakeApplied",
                "dispatched",
                "verified",
            ] {
                assert_eq!(ev[key], json!(false), "{bad_args}/{key}");
            }
            assert!(!res.contains_key("data"), "{bad_args}");
        }
        assert_eq!(runtime.state.read().unwrap().targets.len(), before_count);
    }

    #[test]
    fn target_resolve_scopes_to_a_live_observation_session_window_hint() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let started = runtime.run_tool(
            "observe.start",
            &json!({
                "windowHandleHash": " controlled-window ",
                "includeWindowSummary": false
            }),
        );
        assert_eq!(started["ok"], json!(true), "{started:?}");
        let session_id = started["data"]["sessionId"].as_str().unwrap();

        let resolved = runtime.run_tool(
            "target.resolve",
            &json!({
                "kind": "point",
                "sessionId": session_id,
                "bounds": { "left": 1, "top": 2, "width": 1, "height": 1 }
            }),
        );
        assert_eq!(resolved["ok"], json!(true), "{resolved:?}");
        assert_eq!(resolved["data"]["target"]["windowHandleHash"], json!("controlled-window"));
        assert_eq!(resolved["evidence"]["targetStored"], json!(true));
        assert_eq!(resolved["evidence"]["dispatched"], json!(false));

        let matching_explicit_hash = runtime.run_tool(
            "target.resolve",
            &json!({
                "kind": "point",
                "sessionId": session_id,
                "query": { "windowHandleHash": "CONTROLLED-WINDOW" },
                "bounds": { "left": 1, "top": 2, "width": 1, "height": 1 }
            }),
        );
        assert_eq!(matching_explicit_hash["ok"], json!(true), "{matching_explicit_hash:?}");
        assert_eq!(
            matching_explicit_hash["data"]["target"]["windowHandleHash"],
            json!("controlled-window")
        );
    }

    #[test]
    fn target_resolve_rejects_session_window_mismatch_and_dom_scope_before_storage() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let started = runtime.run_tool(
            "observe.start",
            &json!({
                "windowHandleHash": "controlled-window",
                "includeWindowSummary": false
            }),
        );
        assert_eq!(started["ok"], json!(true), "{started:?}");
        let session_id = started["data"]["sessionId"].as_str().unwrap();
        let before_count = runtime.state.read().unwrap().targets.len();

        for (args, expected_path) in [
            (
                json!({
                    "kind": "point", "sessionId": session_id,
                    "windowHandleHash": "other-window",
                    "bounds": { "left": 1, "top": 2, "width": 1, "height": 1 }
                }),
                "$.windowHandleHash",
            ),
            (
                json!({
                    "kind": "point", "sessionId": session_id,
                    "query": { "windowHandleHash": "other-window" },
                    "bounds": { "left": 1, "top": 2, "width": 1, "height": 1 }
                }),
                "$.query.windowHandleHash",
            ),
            (json!({ "kind": "dom", "sessionId": session_id }), "$.sessionId"),
        ] {
            let result = runtime.run_tool("target.resolve", &args);
            assert_eq!(result["ok"], json!(false), "{args}: {result:?}");
            assert_eq!(result["error"]["code"], json!("validation_failed"), "{args}: {result:?}");
            assert_eq!(result["evidence"]["inputPath"], json!(expected_path), "{args}: {result:?}");
            assert_eq!(result["evidence"]["route"], json!("none"), "{args}: {result:?}");
            assert_eq!(result["evidence"]["targetStored"], json!(false), "{args}: {result:?}");
        }
        assert_eq!(runtime.state.read().unwrap().targets.len(), before_count);
    }

    #[test]
    fn target_resolve_requires_a_live_session_with_an_explicit_window_hint() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let unscoped = runtime.run_tool(
            "observe.start",
            &json!({ "includeWindowSummary": false }),
        );
        assert_eq!(unscoped["ok"], json!(true), "{unscoped:?}");
        let unscoped_id = unscoped["data"]["sessionId"].as_str().unwrap();
        let missing_hint = runtime.run_tool(
            "target.resolve",
            &json!({
                "kind": "point", "sessionId": unscoped_id,
                "bounds": { "left": 1, "top": 2, "width": 1, "height": 1 }
            }),
        );
        assert_eq!(missing_hint["ok"], json!(false), "{missing_hint:?}");
        assert_eq!(missing_hint["error"]["code"], json!("validation_failed"));
        assert_eq!(missing_hint["evidence"]["inputPath"], json!("$.sessionId"));
        assert_eq!(missing_hint["evidence"]["targetStored"], json!(false));

        let expired = runtime.run_tool(
            "observe.start",
            &json!({
                "windowHandleHash": "controlled-window",
                "includeWindowSummary": false
            }),
        );
        assert_eq!(expired["ok"], json!(true), "{expired:?}");
        let expired_id = expired["data"]["sessionId"].as_str().unwrap().to_string();
        runtime.state.write().unwrap().sessions.get_mut(&expired_id).unwrap().expires_at =
            crate::result::now_ms().saturating_sub(1);
        let stale = runtime.run_tool(
            "target.resolve",
            &json!({
                "kind": "point", "sessionId": expired_id,
                "bounds": { "left": 1, "top": 2, "width": 1, "height": 1 }
            }),
        );
        assert_eq!(stale["ok"], json!(false), "{stale:?}");
        assert_eq!(stale["error"]["code"], json!("target_not_found"));
        assert_eq!(stale["evidence"]["degradedReason"], json!("observation_session_unavailable"));
        assert_eq!(stale["evidence"]["targetStored"], json!(false));
    }

    #[test]
    fn action_interact_rejects_blank_target_before_window_or_coordinate_routing() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        for mode in ["background", "auto", "semantic", "intrusive"] {
            for id in ["", "  \t", "\u{3000}"] {
                let args = json!({
                    "action":"click", "executionMode":mode, "targetId":id,
                    "windowHandleHash":"synthetic-window", "x":10, "y":20,
                    "minimizedStrategy":"background_wake", "verifyVisualChange":true
                });
                let result = runtime.run_tool("action.interact", &args);
                assert_eq!(result["ok"], false, "{args}: {result:?}");
                assert_eq!(result["error"]["code"], "validation_failed", "{args}: {result:?}");
                let ev = &result["evidence"];
                assert_eq!(ev["inputPath"], "$.targetId", "{args}: {ev}");
                assert_eq!(ev["route"], "none");
                assert_eq!(ev["dispatchPrimitiveAttempts"], 0);
                for key in ["dispatched", "verified", "minimizedWakeAttempted", "captureAttempted"] {
                    assert_eq!(ev[key], false, "{args}: {key}");
                }
                assert_eq!(ev.get("visualChangeObserved"), Some(&Value::Null));
                assert!(ev.get("foregroundPreserved").is_some() && ev.get("cursorPreserved").is_some());
            }
        }
    }

    #[test]
    fn intrusive_keyboard_rejects_element_targets_before_requesting_authorization() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        for route in ["point", "uia", "dom"] {
            let mut target = json!({"route":route});
            if route != "dom" {
                target["windowHandleHash"] = json!("synthetic");
            }
            for (action, field, value) in [("typeText", "text", "sample"), ("pressKey", "key", "Enter"), ("hotkey", "combo", "Ctrl+A")] {
                let args = json!({"executionMode":"intrusive", "action":action, "targetId":"saved", field:value});
                // Only validate arguments, never call the system input provider.
                let Err(result) = runtime.plan_intrusive_action(
                    &tool, crate::result::now_ms(), action, args.as_object().unwrap(), (target.as_object(), None),
                ) else { panic!("SendInput cannot direct keyboard events to a resolved element") };
                assert_eq!(result["error"]["code"], "validation_failed");
                let ev = &result["evidence"];
                assert_eq!(ev["inputPath"], "$.targetId");
                assert_eq!(ev["keyboardInput"], false);
                assert_eq!(ev["dispatched"], false);
                assert_eq!(ev["dispatchPrimitiveAttempts"], 0);
                assert_eq!(ev["fallbackAttempted"], false);
            }
        }
    }

    #[test]
    fn intrusive_hotkey_validates_before_authorization_and_keeps_the_window_guard() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        for shape in [json!({"keys":[" Ctrl "," a "]}), json!({"combo":" Ctrl + a "})] {
            let mut args = shape.as_object().unwrap().clone();
            args.insert("windowHandleHash".into(), json!(" ABC "));
            let plan = runtime.plan_intrusive_action(&tool, 0, "hotkey", &args,
                (None, interaction_window_hash(&args))).unwrap();
            let IntrusiveAction::Keyboard(input::KeyboardAction::Hotkey(keys), hash) = plan
                else { panic!("expected hotkey plan") };
            assert_eq!(hash, Some("ABC"));
            assert_eq!(keys.iter().map(|key| key.vk).collect::<Vec<_>>(), [0x11, 0x41]);
        }
        for shape in [json!({}), json!({"keys":[]}), json!({"keys":["Ctrl",""]}),
            json!({"keys":["Ctrl",42]}), json!({"keys":"Ctrl+A"}),
            json!({"combo":"Ctrl++A"}), json!({"combo":"A+Ctrl"}),
            json!({"combo":"Ctrl+RCtrl+A"}), json!({"combo":"Ctrl+Unknown"}),
            json!({"keys":["Ctrl","A"],"combo":"Ctrl+A"})] {
            let args = shape.as_object().unwrap();
            let Err(result) = runtime.plan_intrusive_action(&tool, 0, "hotkey", args, (None, None))
                else { panic!("invalid hotkey accepted: {shape}") };
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["dispatched"], false);
            assert_eq!(result["evidence"]["dispatchPrimitiveAttempts"], 0);
        }
    }

    #[test]
    fn intrusive_keyboard_keeps_the_requested_foreground_guard_in_the_validated_plan() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        for mut args in [json!({"action":"typeText", "text":" A "}), json!({"action":"pressKey", "key":" Enter "})] {
            for expected in [None, Some("ABC")] {
                if expected.is_some() {
                    args["windowHandleHash"] = json!(" ABC ");
                }
                let action = args["action"].as_str().unwrap();
                let args = args.as_object().unwrap();
                let plan = runtime.plan_intrusive_action(
                    &tool, crate::result::now_ms(), action, args, (None, interaction_window_hash(args)),
                ).unwrap();
                let IntrusiveAction::Keyboard(keyboard, hash) = plan else { panic!("expected keyboard input") };
                assert_eq!(hash, expected);
                match keyboard {
                    input::KeyboardAction::Type(text) => assert_eq!(text, " A "),
                    input::KeyboardAction::Key(key) => assert_eq!(key, "Enter"),
                    input::KeyboardAction::Hotkey(_) => panic!("expected single key or text"),
                }
            }
        }
    }

    #[test]
    fn intrusive_click_keeps_the_resolved_window_for_cached_and_explicit_points() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        let target = json!({
            "route":"point", "kind":"point", "bounds":{"left":-10, "top":20, "width":4, "height":6},
            "windowHandleHash":" cached "
        });
        for (args, cached, point, expected) in [
            (json!({"targetId":"saved"}), target.as_object(), (-8, 23), Some("cached")),
            (json!({"targetId":"saved", "x":2, "y":3}), target.as_object(), (2, 3), Some("cached")),
            (json!({"windowHandleHash":" explicit ", "x":2, "y":3}), None, (2, 3), Some("explicit")),
            (json!({"x":2, "y":3}), None, (2, 3), None),
        ] {
            let args = args.as_object().unwrap();
            let hash = interaction_window_hash(args).or_else(|| cached.and_then(interaction_window_hash));
            let plan = runtime.plan_intrusive_action(
                &tool, crate::result::now_ms(), "click", args, (cached, hash),
            ).unwrap();
            let IntrusiveAction::Click(x, y, guard) = plan else { panic!("expected click") };
            assert_eq!(((x, y), guard), (point, expected));
        }
    }

    #[test]
    fn action_interact_rejects_conflicting_window_selectors_before_routing() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        let tool = crate::catalog::tool_by_name("action.interact").unwrap();
        for (route, mode) in [
            ("uia", "auto"), ("uia", "semantic"), ("point", "background"),
            ("dom", "auto"), ("point", "intrusive"),
        ] {
            let mut target = json!({"route":route, "x":10, "y":20});
            if route != "dom" {
                target["windowHandleHash"] = json!("synthetic-a");
            }
            runtime.set_target("cached", target.as_object().unwrap().clone());
            let args = json!({
                "action":"click", "targetId":" cached ", "windowHandleHash":"synthetic-b",
                "executionMode":mode, "verifyVisualChange":true, "minimizedStrategy":"background_wake"
            });
            let result = runtime.action_interact(&tool, crate::result::now_ms(), args.as_object().unwrap());
            assert_eq!(result["ok"], false, "{route}/{mode}: {result:?}");
            assert_eq!(result["error"]["code"], "validation_failed");
            let ev = &result["evidence"];
            assert_eq!(ev["inputPath"], "$.windowHandleHash");
            assert_eq!(ev["route"], "none");
            assert_eq!(ev["dispatchPrimitiveAttempts"], 0);
            for key in ["dispatched", "partialDispatchPossible", "fallbackAttempted", "verified",
                        "minimizedWakeAttempted", "minimizedWakeApplied", "captureAttempted"] {
                assert_eq!(ev[key], false, "{route}/{mode}: {key}");
            }
            for key in ["windowMinimizedBefore", "windowMinimizedAfter", "windowStateChanged", "visualChangeObserved"] {
                assert_eq!(ev.get(key), Some(&Value::Null), "{route}/{mode}: {key}");
            }
            assert_eq!(ev["verification"]["observationCompleted"], false);
            assert!(ev.get("foregroundPreserved").is_some() && ev.get("cursorPreserved").is_some());
        }
    }

    #[test]
    fn action_interact_rejects_unknown_fields_invalid_action_hash_and_intrusive_arguments_before_preflight_or_dispatch() {
        let runtime = Runtime::new(crate::types::RuntimeEnv::new());
        runtime.set_target(
            "uia-btn",
            json!({
                "route": "uia",
                "windowHandleHash": "not-a-window",
                "automationId": "btn-ok"
            })
            .as_object()
            .cloned()
            .unwrap(),
        );
        for (bad_args, expected_path) in [
            (json!({ "action": "click", "unexpectedField": true }), "$.unexpectedField"),
            (json!({ "action": 123 }), "$.action"),
            (json!({ "action": "tripleClick", "targetId": "uia-btn" }), "$.action"),
            (json!({ "action": "click", "windowHandleHash": 123 }), "$.windowHandleHash"),
            (json!({ "action": "click", "windowHandleHash": "   " }), "$.windowHandleHash"),
            (
                json!({ "action": "click", "targetId": "uia-btn", "verifyVisualChange": "true" }),
                "$.verifyVisualChange",
            ),
            (
                json!({ "action": "click", "targetId": "uia-btn", "verifyDelayMs": 10 }),
                "$.verifyDelayMs",
            ),
            (
                json!({ "action": "click", "targetId": "uia-btn", "verifyMinChangeRatio": 2.0 }),
                "$.verifyMinChangeRatio",
            ),
            (
                json!({ "action": "click", "executionMode": "background", "x": 10, "y": 20 }),
                "$.windowHandleHash",
            ),
            (
                json!({ "action": "drag", "executionMode": "intrusive", "x": 10, "y": 20, "toX": 30, "toY": 40 }),
                "$.action",
            ),
            (
                json!({ "action": "click", "executionMode": "intrusive", "x": 10 }),
                "$.y",
            ),
            (
                json!({ "action": "click", "executionMode": "intrusive", "x": 1.5, "y": 20 }),
                "$.x",
            ),
            (
                json!({ "action": "click", "executionMode": "intrusive", "x": 1, "y": 2, "button": 42 }),
                "$.button",
            ),
            (
                json!({ "action": "click", "executionMode": "intrusive", "x": 1, "y": 2, "coordSpace": "window" }),
                "$.coordSpace",
            ),
            (
                json!({ "action": "click", "executionMode": "intrusive", "x": 1, "y": 2, "coordSpace": false }),
                "$.coordSpace",
            ),
            (
                json!({ "action": "typeText", "executionMode": "intrusive", "text": 123 }),
                "$.text",
            ),
            (
                json!({ "action": "pressKey", "executionMode": "intrusive", "key": "   " }),
                "$.key",
            ),
        ] {
            let res = runtime.run_tool("action.interact", &bad_args);
            assert_eq!(res["ok"], json!(false), "{bad_args}: {res:?}");
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{bad_args}: {res:?}");
            let ev = &res["evidence"];
            assert_eq!(ev["inputPath"], json!(expected_path), "{bad_args}: {ev}");
            assert_eq!(ev["route"], json!("none"), "{bad_args}");
            assert_eq!(ev["dispatched"], json!(false), "{bad_args}");
            assert_eq!(ev["dispatchStage"], json!("before_dispatch"), "{bad_args}");
            assert_eq!(ev["dispatchPrimitiveAttempts"], json!(0), "{bad_args}");
            assert_eq!(ev["captureAttempted"], json!(false), "{bad_args}");
            assert_eq!(ev["verified"], json!(false), "{bad_args}");
        }
    }
}
