use serde_json::{Value, json};

use crate::providers::{bg_input, dom, input, maa, ocr, screenshot, uia, vision, window};
use crate::result::{failure, success, trace_id};
use crate::types::{JsonObject, ToolDefinition};

use super::Runtime;

impl Runtime {
    pub(super) fn target_resolve(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let kind = args.get("kind").and_then(Value::as_str).unwrap_or("");
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(800)
            .clamp(50, 5000);

        match kind {
            "uia" => {
                let query = args
                    .get("query")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                match uia::uia_find(&query, timeout_ms) {
                    Ok(payload) => {
                        let mut target = payload
                            .get("target")
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default();
                        target.insert("kind".to_string(), json!("uia"));
                        target.insert("route".to_string(), json!("uia"));
                        let target_id = target
                            .get("targetId")
                            .and_then(Value::as_str)
                            .map(ToString::to_string)
                            .unwrap_or_else(|| format!("uia:{}", trace_id()));
                        target.insert("targetId".to_string(), json!(target_id));
                        self.set_target(target_id.clone(), target.clone());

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
                        success(tool, started_at, data, ev)
                    }
                    Err(err) => self.windows_provider_failure(
                        tool,
                        started_at,
                        &err,
                        "Verify the UIA selector or target windowHandleHash and retry.",
                    ),
                }
            }
            "dom" => {
                let query = args
                    .get("query")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                self.resolve_dom_target(tool, started_at, &query)
            }
            "text" | "ocr" => {
                let query = args
                    .get("query")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                match ocr::ocr_find_in_window(&query) {
                    Ok(payload) => {
                        let target = payload
                            .get("target")
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default();
                        let target_id = target
                            .get("targetId")
                            .and_then(Value::as_str)
                            .map(ToString::to_string)
                            .unwrap_or_else(|| format!("ocr:{}", trace_id()));
                        self.set_target(target_id.clone(), target.clone());

                        let mut data = JsonObject::new();
                        data.insert("targetId".to_string(), json!(target_id));
                        data.insert("kind".to_string(), json!("ocr"));
                        data.insert("target".to_string(), Value::Object(target));
                        for key in ["language", "captureRoute", "matchCount", "latencyMs"] {
                            if let Some(v) = payload.get(key) {
                                data.insert(key.to_string(), v.clone());
                            }
                        }
                        let mut ev = JsonObject::new();
                        ev.insert("provider".to_string(), json!("windows-rust"));
                        ev.insert("mode".to_string(), json!("rust-winrt-ocr"));
                        ev.insert("route".to_string(), json!("winrt-ocr"));
                        ev.insert("backgroundSafe".to_string(), json!(true));
                        ev.insert("nativeRuntime".to_string(), json!("rust"));
                        if let Some(cr) = payload.get("captureRoute") {
                            ev.insert("captureRoute".to_string(), cr.clone());
                        }
                        success(tool, started_at, data, ev)
                    }
                    Err(err) => self.windows_provider_failure(
                        tool,
                        started_at,
                        &err,
                        "Verify windowHandleHash and query.text; ensure the window is not minimized.",
                    ),
                }
            }
            "image" => {
                let query = args
                    .get("query")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                match vision::image_find_in_window(&query) {
                    Ok(payload) => {
                        let target = payload
                            .get("target")
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default();
                        let target_id = target
                            .get("targetId")
                            .and_then(Value::as_str)
                            .map(ToString::to_string)
                            .unwrap_or_else(|| format!("image:{}", trace_id()));
                        self.set_target(target_id.clone(), target.clone());

                        let mut data = JsonObject::new();
                        data.insert("targetId".to_string(), json!(target_id));
                        data.insert("kind".to_string(), json!("image"));
                        data.insert("target".to_string(), Value::Object(target));
                        for key in ["score", "captureRoute", "latencyMs"] {
                            if let Some(v) = payload.get(key) {
                                data.insert(key.to_string(), v.clone());
                            }
                        }
                        let mut ev = JsonObject::new();
                        ev.insert("provider".to_string(), json!("windows-rust"));
                        ev.insert("mode".to_string(), json!("rust-image-template"));
                        ev.insert("route".to_string(), json!("image-template"));
                        ev.insert("backgroundSafe".to_string(), json!(true));
                        ev.insert("nativeRuntime".to_string(), json!("rust"));
                        if let Some(cr) = payload.get("captureRoute") {
                            ev.insert("captureRoute".to_string(), cr.clone());
                        }
                        success(tool, started_at, data, ev)
                    }
                    Err(err) => self.windows_provider_failure(
                        tool,
                        started_at,
                        &err,
                        "Verify windowHandleHash and query.templateBase64/templatePath; lower minScore if needed.",
                    ),
                }
            }
            "point" | "window-region" => {
                let Some(bounds) = args.get("bounds").and_then(Value::as_object) else {
                    return self.validation_failure(
                        tool,
                        started_at,
                        &format!("target.resolve(kind={kind}) requires bounds."),
                    );
                };
                let target_id = format!("{kind}:{}", trace_id());
                let mut target = JsonObject::new();
                target.insert("targetId".to_string(), json!(target_id));
                target.insert("kind".to_string(), json!(kind));
                target.insert("route".to_string(), json!(kind));
                target.insert("bounds".to_string(), Value::Object(bounds.clone()));
                if let Some(guard) = args.get("guardBounds") {
                    target.insert("guardBounds".to_string(), guard.clone());
                }
                if let Some(query) = args.get("query").and_then(Value::as_object)
                    && let Some(h) = query.get("windowHandleHash")
                {
                    target.insert("windowHandleHash".to_string(), h.clone());
                }
                self.set_target(target_id.clone(), target.clone());

                let mut data = JsonObject::new();
                data.insert("targetId".to_string(), json!(target_id));
                data.insert("kind".to_string(), json!(kind));
                data.insert("target".to_string(), Value::Object(target));
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("resolver"));
                ev.insert("route".to_string(), json!(kind));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                success(tool, started_at, data, ev)
            }
            _ => {
                let mut ev = JsonObject::new();
                ev.insert("kind".to_string(), json!(kind));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                failure(
                    tool,
                    started_at,
                    "provider_unavailable",
                    format!("Target resolver for kind={kind} is not yet configured."),
                    "Use kind=uia, kind=point, or kind=window-region, or configure the DOM/OCR provider.",
                    ev,
                    true,
                )
            }
        }
    }

    pub(super) fn target_preview(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let target_id = args.get("targetId").and_then(Value::as_str).unwrap_or("");
        let Some(target) = self.get_target(target_id) else {
            let mut ev = JsonObject::new();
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
        let mut data = JsonObject::new();
        data.insert("targetId".to_string(), json!(target_id));
        data.insert("target".to_string(), Value::Object(target));
        data.insert("previewOnly".to_string(), json!(true));
        let mut ev = JsonObject::new();
        ev.insert("provider".to_string(), json!("resolver"));
        ev.insert("previewOnly".to_string(), json!(true));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, ev)
    }

    pub(super) fn action_click(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let target_id = args.get("targetId").and_then(Value::as_str).unwrap_or("");
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(800)
            .clamp(50, 5000);
        let Some(target) = self.get_target(target_id) else {
            return self.missing_target_failure(tool, started_at, target_id);
        };
        let route = target.get("route").and_then(Value::as_str).unwrap_or("");
        if route == "dom" {
            return match dom::dom_action(&target, "click", None, None, 1) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("dom"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(tool, started_at, &err, "Re-resolve DOM target."),
            };
        }
        if route == "maa" {
            return match maa::native_maa_click(&target) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("maa"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(tool, started_at, &err, "Verify Maa target bounds."),
            };
        }
        if route == "uia" {
            return match uia::uia_invoke(&target, timeout_ms) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("windows-rust"));
                    ev.insert("mode".to_string(), json!("rust-uia"));
                    ev.insert("hostTransport".to_string(), json!("in-process"));
                    ev.insert("foregroundChanged".to_string(), json!(false));
                    ev.insert("pointerMoved".to_string(), json!(false));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    if let Some(p) = payload.get("pattern") {
                        ev.insert("pattern".to_string(), p.clone());
                    }
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(
                    tool,
                    started_at,
                    &err,
                    "Re-resolve the target or use an intrusive fallback tool when authorized.",
                ),
            };
        }
        let mut ev = JsonObject::new();
        ev.insert("targetId".to_string(), json!(target_id));
        ev.insert("route".to_string(), json!(route));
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
        let target_id = args.get("targetId").and_then(Value::as_str).unwrap_or("");
        let direction = args.get("direction").and_then(Value::as_str).unwrap_or("down");
        let amount = args
            .get("amount")
            .and_then(Value::as_u64)
            .unwrap_or(3)
            .clamp(1, 20) as usize;
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(800)
            .clamp(50, 5000);
        let Some(target) = self.get_target(target_id) else {
            return self.missing_target_failure(tool, started_at, target_id);
        };
        let route = target.get("route").and_then(Value::as_str).unwrap_or("");
        if route == "dom" {
            return match dom::dom_action(&target, "scroll", None, Some(direction), amount) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("dom"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(tool, started_at, &err, "Re-resolve DOM target."),
            };
        }
        if route == "maa" {
            return match maa::native_maa_scroll(&target, direction, amount) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("maa"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(tool, started_at, &err, "Verify Maa target window."),
            };
        }
        if route == "uia" {
            return match uia::uia_scroll(&target, direction, amount, timeout_ms) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("windows-rust"));
                    ev.insert("mode".to_string(), json!("rust-uia"));
                    ev.insert("hostTransport".to_string(), json!("in-process"));
                    ev.insert("direction".to_string(), json!(direction));
                    ev.insert("amount".to_string(), json!(amount));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(
                    tool,
                    started_at,
                    &err,
                    "Re-resolve the target or use an intrusive fallback tool when authorized.",
                ),
            };
        }
        let mut ev = JsonObject::new();
        ev.insert("targetId".to_string(), json!(target_id));
        ev.insert("route".to_string(), json!(route));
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
        let target_id = args.get("targetId").and_then(Value::as_str).unwrap_or("");
        let value = args.get("value").and_then(Value::as_str).unwrap_or("");
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(800)
            .clamp(50, 5000);
        let Some(target) = self.get_target(target_id) else {
            return self.missing_target_failure(tool, started_at, target_id);
        };
        let route = target.get("route").and_then(Value::as_str).unwrap_or("");
        if route == "dom" {
            return match dom::dom_action(&target, "setValue", Some(value), None, 1) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("dom"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(tool, started_at, &err, "Re-resolve DOM target."),
            };
        }
        if route == "uia" {
            return match uia::uia_set_value(&target, value, timeout_ms) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("windows-rust"));
                    ev.insert("mode".to_string(), json!("rust-uia"));
                    ev.insert("hostTransport".to_string(), json!("in-process"));
                    ev.insert("pattern".to_string(), json!("ValuePattern"));
                    ev.insert("valueLength".to_string(), json!(value.len()));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(
                    tool,
                    started_at,
                    &err,
                    "Re-resolve the target or use input.type when authorized.",
                ),
            };
        }
        let mut ev = JsonObject::new();
        ev.insert("targetId".to_string(), json!(target_id));
        ev.insert("route".to_string(), json!(route));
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
        let target_id = args.get("targetId").and_then(Value::as_str).unwrap_or("");
        let value = args.get("value").and_then(Value::as_str).unwrap_or("");
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(800)
            .clamp(50, 5000);
        let Some(target) = self.get_target(target_id) else {
            return self.missing_target_failure(tool, started_at, target_id);
        };
        let route = target.get("route").and_then(Value::as_str).unwrap_or("");
        if route == "dom" {
            return match dom::dom_action(&target, "select", Some(value), None, 1) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("dom"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(tool, started_at, &err, "Re-resolve DOM target."),
            };
        }
        if route == "uia" {
            return match uia::uia_select(&target, value, timeout_ms) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("windows-rust"));
                    ev.insert("mode".to_string(), json!("rust-uia"));
                    ev.insert("hostTransport".to_string(), json!("in-process"));
                    ev.insert("pattern".to_string(), json!("SelectionItemPattern"));
                    ev.insert("valueLength".to_string(), json!(value.len()));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(
                    tool,
                    started_at,
                    &err,
                    "Re-resolve the target and verify selectable child items.",
                ),
            };
        }
        let mut ev = JsonObject::new();
        ev.insert("targetId".to_string(), json!(target_id));
        ev.insert("route".to_string(), json!(route));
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

    pub(super) fn action_interact(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let execution_mode = args
            .get("executionMode")
            .and_then(Value::as_str)
            .unwrap_or("auto")
            .trim();
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(800)
            .clamp(50, 5000);

        let target_opt = args
            .get("targetId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|id| (id.to_string(), self.get_target(id)));

        if let Some((ref id, None)) = target_opt {
            return self.missing_target_failure(tool, started_at, id);
        }
        let target = target_opt.and_then(|(_, t)| t);
        let target_route = target
            .as_ref()
            .and_then(|t| t.get("route"))
            .and_then(Value::as_str)
            .unwrap_or("");

        // 1. Explicit intrusive mode: strictly gated by intrusive_action_preflight.
        if execution_mode == "intrusive" {
            if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
                return blocked;
            }
            return self.action_interact_intrusive(tool, started_at, action, args, target.as_ref());
        }

        // 2. DOM / CDP route (background-safe for all human-like actions via CDP Input.*).
        if target_route == "dom"
            && let Some(ref t) = target
        {
            return match dom::dom_input_dispatch(t, action, args) {
                Ok(mut payload) => {
                    payload.insert("dispatched".to_string(), json!(true));
                    payload.insert("verified".to_string(), json!(false));
                    payload.insert("verificationMethod".to_string(), json!("cdp_ack_only"));
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("dom"));
                    ev.insert("route".to_string(), json!("cdp-input"));
                    ev.insert("executionMode".to_string(), json!(execution_mode));
                    ev.insert("backgroundSafe".to_string(), json!(true));
                    ev.insert("dispatched".to_string(), json!(true));
                    ev.insert("verified".to_string(), json!(false));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(
                    tool,
                    started_at,
                    &err,
                    "Verify CDP page connection and target selector, then retry.",
                ),
            };
        }

        // 3. Semantic UIA route when executionMode is "semantic" or "auto".
        if (execution_mode == "semantic" || execution_mode == "auto")
            && target_route == "uia"
            && let Some(ref t) = target
        {
            let semantic_res = match action {
                "click" => Some(uia::uia_invoke(t, timeout_ms)),
                "typeText" => {
                    let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                    if text.is_empty() {
                        return self.validation_failure(
                            tool,
                            started_at,
                            "action.interact(typeText) requires non-empty text.",
                        );
                    }
                    Some(uia::uia_set_value(t, text, timeout_ms))
                }
                "scroll" => {
                    let dy = args.get("deltaY").and_then(Value::as_i64).unwrap_or(-120);
                    let dx = args.get("deltaX").and_then(Value::as_i64).unwrap_or(0);
                    let dir = if dy > 0 {
                        "up"
                    } else if dy < 0 {
                        "down"
                    } else if dx < 0 {
                        "left"
                    } else {
                        "right"
                    };
                    Some(uia::uia_scroll(t, dir, 3, timeout_ms))
                }
                _ => None,
            };
            if let Some(Ok(mut payload)) = semantic_res {
                payload.insert("route".to_string(), json!("uia-semantic"));
                payload.insert("backgroundSafe".to_string(), json!(true));
                payload.insert("dispatched".to_string(), json!(true));
                payload.insert("verified".to_string(), json!(false));
                payload.insert("verificationMethod".to_string(), json!("uia_api_ack_only"));
                payload.insert("intrusiveFallbackRequired".to_string(), json!(false));
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("windows-rust"));
                ev.insert("route".to_string(), json!("uia-semantic"));
                ev.insert("executionMode".to_string(), json!(execution_mode));
                ev.insert("backgroundSafe".to_string(), json!(true));
                ev.insert("dispatched".to_string(), json!(true));
                ev.insert("verified".to_string(), json!(false));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                return success(tool, started_at, payload, ev);
            }
            if execution_mode == "semantic" {
                let mut ev = JsonObject::new();
                ev.insert("route".to_string(), json!("uia-semantic"));
                ev.insert("executionMode".to_string(), json!("semantic"));
                ev.insert("backgroundSafe".to_string(), json!(true));
                ev.insert("intrusiveFallbackRequired".to_string(), json!(false));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                return failure(
                    tool,
                    started_at,
                    "intrusive_fallback_required",
                    format!("Semantic UIA route does not support action '{action}' on this target."),
                    "Retry with executionMode='background' or 'auto' to use Win32 background messages.",
                    ev,
                    true,
                );
            }
        }

        if execution_mode == "semantic" {
            let mut ev = JsonObject::new();
            ev.insert("route".to_string(), json!("none"));
            ev.insert("executionMode".to_string(), json!("semantic"));
            ev.insert("backgroundSafe".to_string(), json!(true));
            ev.insert("intrusiveFallbackRequired".to_string(), json!(false));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                "intrusive_fallback_required",
                "executionMode='semantic' requires a UIA or DOM targetId.",
                "Resolve a UIA/DOM target or use executionMode='background' with windowHandleHash.",
                ev,
                true,
            );
        }

        // 4. Background Win32 message route (auto / background).
        let window_hash = args
            .get("windowHandleHash")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                target
                    .as_ref()
                    .and_then(|t| t.get("windowHandleHash"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("");

        if window_hash.is_empty() {
            return self.validation_failure(
                tool,
                started_at,
                "action.interact requires windowHandleHash or a targetId with windowHandleHash/DOM route.",
            );
        }

        #[cfg(windows)]
        {
            let minimized_strategy = args
                .get("minimizedStrategy")
                .and_then(Value::as_str)
                .unwrap_or("report_only")
                .trim();
            let verify_visual = args
                .get("verifyVisualChange")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let verify_delay_ms = args
                .get("verifyDelayMs")
                .and_then(Value::as_u64)
                .unwrap_or(80)
                .clamp(20, 1000);
            let verify_min_ratio = args
                .get("verifyMinChangeRatio")
                .and_then(Value::as_f64)
                .unwrap_or(0.001)
                .clamp(0.0001, 1.0);

            let before_cursor = window::cursor_pos();
            let before_fg = window::foreground_hwnd_raw();
            let mut woke_from_minimized = false;
            let mut wake_fg_preserved = true;

            if window::is_window_minimized(window_hash) == Some(true) {
                if minimized_strategy == "background_wake" {
                    if let Some(wake) = window::wake_window_by_hash_background(window_hash) {
                        woke_from_minimized = wake.applied;
                        wake_fg_preserved = wake.foreground_preserved;
                        if wake.applied {
                            std::thread::sleep(std::time::Duration::from_millis(50));
                        }
                    }
                    if window::is_window_minimized(window_hash) == Some(true) {
                        let mut ev = JsonObject::new();
                        ev.insert("route".to_string(), json!("none"));
                        ev.insert("degradedReason".to_string(), json!("minimized_wake_failed"));
                        ev.insert("windowStateChanged".to_string(), json!(false));
                        ev.insert("wokeFromMinimized".to_string(), json!(false));
                        ev.insert("foregroundPreserved".to_string(), json!(wake_fg_preserved));
                        ev.insert(
                            "cursorPreserved".to_string(),
                            json!(before_cursor == window::cursor_pos()),
                        );
                        ev.insert("dispatched".to_string(), json!(false));
                        ev.insert("verified".to_string(), json!(false));
                        ev.insert("intrusiveFallbackRequired".to_string(), json!(false));
                        ev.insert("nativeRuntime".to_string(), json!("rust"));
                        return failure(
                            tool,
                            started_at,
                            "provider_unavailable",
                            "Background wake did not restore the minimized target window.",
                            "Verify window state or use an application-specific API or isolated session.",
                            ev,
                            true,
                        );
                    }
                } else {
                    let mut ev = JsonObject::new();
                    ev.insert("route".to_string(), json!("none"));
                    ev.insert("degradedReason".to_string(), json!("minimized_no_frame"));
                    ev.insert("windowStateChanged".to_string(), json!(false));
                    ev.insert("wokeFromMinimized".to_string(), json!(false));
                    ev.insert("foregroundPreserved".to_string(), json!(true));
                    ev.insert("cursorPreserved".to_string(), json!(true));
                    ev.insert("dispatched".to_string(), json!(false));
                    ev.insert("verified".to_string(), json!(false));
                    ev.insert("intrusiveFallbackRequired".to_string(), json!(false));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    return failure(
                        tool,
                        started_at,
                        "provider_unavailable",
                        "Target window is minimized; background action blocked under minimizedStrategy=report_only.",
                        "Retry with minimizedStrategy='background_wake' to wake the window without activating it.",
                        ev,
                        true,
                    );
                }
            }

            let baseline_frame = if verify_visual {
                screenshot::capture_window_rgba(window_hash).ok()
            } else {
                None
            };

            let coord_space = bg_input::CoordSpace::parse(
                args.get("coordSpace").and_then(Value::as_str),
            );
            let button = if action == "rightClick" {
                bg_input::MouseButton::Right
            } else {
                bg_input::MouseButton::parse(args.get("button").and_then(Value::as_str))
            };
            let point = extract_point_from_args_or_target(args, target.as_ref());

            let bg_result = match action {
                "click" | "rightClick" => {
                    let Some((x, y)) = point else {
                        return self.validation_failure(
                            tool,
                            started_at,
                            "action.interact(click) requires x/y or a targetId with bounds.",
                        );
                    };
                    bg_input::bg_click(window_hash, x, y, coord_space, button)
                }
                "doubleClick" => {
                    let Some((x, y)) = point else {
                        return self.validation_failure(
                            tool,
                            started_at,
                            "action.interact(doubleClick) requires x/y or a targetId with bounds.",
                        );
                    };
                    bg_input::bg_double_click(window_hash, x, y, coord_space, button)
                }
                "longPress" => {
                    let Some((x, y)) = point else {
                        return self.validation_failure(
                            tool,
                            started_at,
                            "action.interact(longPress) requires x/y or a targetId with bounds.",
                        );
                    };
                    let duration_ms = args
                        .get("durationMs")
                        .and_then(Value::as_u64)
                        .unwrap_or(500);
                    bg_input::bg_long_press(window_hash, x, y, coord_space, button, duration_ms)
                }
                "hover" => {
                    let Some((x, y)) = point else {
                        return self.validation_failure(
                            tool,
                            started_at,
                            "action.interact(hover) requires x/y or a targetId with bounds.",
                        );
                    };
                    bg_input::bg_hover(window_hash, x, y, coord_space)
                }
                "drag" => {
                    let Some((fx, fy)) = point else {
                        return self.validation_failure(
                            tool,
                            started_at,
                            "action.interact(drag) requires start x/y or a targetId with bounds.",
                        );
                    };
                    let Some((tx, ty)) = args
                        .get("toX")
                        .and_then(Value::as_i64)
                        .zip(args.get("toY").and_then(Value::as_i64))
                        .map(|(x, y)| (x as i32, y as i32))
                    else {
                        return self.validation_failure(
                            tool,
                            started_at,
                            "action.interact(drag) requires numeric toX and toY.",
                        );
                    };
                    let duration_ms = args
                        .get("durationMs")
                        .and_then(Value::as_u64)
                        .unwrap_or(150);
                    let steps = args
                        .get("steps")
                        .and_then(Value::as_u64)
                        .unwrap_or(10) as usize;
                    bg_input::bg_drag(
                        window_hash,
                        fx,
                        fy,
                        tx,
                        ty,
                        coord_space,
                        button,
                        duration_ms,
                        steps,
                    )
                }
                "scroll" => {
                    let Some((x, y)) = point else {
                        return self.validation_failure(
                            tool,
                            started_at,
                            "action.interact(scroll) requires x/y or a targetId with bounds.",
                        );
                    };
                    let dx = args.get("deltaX").and_then(Value::as_i64).unwrap_or(0) as i32;
                    let dy = args.get("deltaY").and_then(Value::as_i64).unwrap_or(-120) as i32;
                    bg_input::bg_scroll(window_hash, x, y, coord_space, dx, dy)
                }
                "typeText" => {
                    let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                    if text.is_empty() {
                        return self.validation_failure(
                            tool,
                            started_at,
                            "action.interact(typeText) requires non-empty text.",
                        );
                    }
                    bg_input::bg_type_text(window_hash, text)
                }
                "pressKey" => {
                    let key = args.get("key").and_then(Value::as_str).unwrap_or("").trim();
                    if key.is_empty() {
                        return self.validation_failure(
                            tool,
                            started_at,
                            "action.interact(pressKey) requires non-empty key.",
                        );
                    }
                    let hold_ms = args.get("durationMs").and_then(Value::as_u64).unwrap_or(0);
                    bg_input::bg_press_key(window_hash, key, hold_ms)
                }
                "hotkey" => {
                    let keys = extract_hotkey_args(args);
                    if keys.is_empty() {
                        return self.validation_failure(
                            tool,
                            started_at,
                            "action.interact(hotkey) requires keys array or combo string.",
                        );
                    }
                    bg_input::bg_hotkey(window_hash, &keys)
                }
                other => {
                    return self.validation_failure(
                        tool,
                        started_at,
                        &format!("Unsupported action.interact action: {other}"),
                    );
                }
            };

            match bg_result {
                Ok(mut payload) => {
                    let mut verified = false;
                    let mut verification_method = "none";
                    if let Some(baseline) = baseline_frame {
                        std::thread::sleep(std::time::Duration::from_millis(verify_delay_ms));
                        if let Ok(after) = screenshot::capture_window_rgba(window_hash) {
                            let resized =
                                after.width != baseline.width || after.height != baseline.height;
                            let diff = if resized {
                                vision::FrameDiff {
                                    changed_pixels: (after.width as u64) * (after.height as u64),
                                    sampled_pixels: (after.width as u64) * (after.height as u64),
                                    changed_ratio: 1.0,
                                    mean_abs_diff: 255.0,
                                    changed_bounds: Some((0, 0, after.width, after.height)),
                                }
                            } else {
                                vision::compute_frame_diff(
                                    &baseline.rgba,
                                    &after.rgba,
                                    after.width,
                                    after.height,
                                    16,
                                )
                            };
                            verified = resized || diff.changed_ratio >= verify_min_ratio;
                            verification_method = "frame-diff";
                            payload.insert(
                                "verification".to_string(),
                                json!({
                                    "method": "frame-diff",
                                    "verified": verified,
                                    "resized": resized,
                                    "changedRatio": diff.changed_ratio,
                                    "changedPixels": diff.changed_pixels,
                                    "captureRoute": after.route,
                                }),
                            );
                        }
                    }

                    let foreground_preserved =
                        wake_fg_preserved && before_fg == window::foreground_hwnd_raw();
                    let cursor_preserved = before_cursor == window::cursor_pos();
                    payload.insert("dispatched".to_string(), json!(true));
                    payload.insert("verified".to_string(), json!(verified));
                    payload.insert("verificationMethod".to_string(), json!(verification_method));
                    payload.insert("windowStateChanged".to_string(), json!(woke_from_minimized));
                    payload.insert("wokeFromMinimized".to_string(), json!(woke_from_minimized));
                    payload.insert("foregroundPreserved".to_string(), json!(foreground_preserved));
                    payload.insert("cursorPreserved".to_string(), json!(cursor_preserved));

                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("windows-rust"));
                    ev.insert("executionMode".to_string(), json!(execution_mode));
                    ev.insert("dispatched".to_string(), json!(true));
                    ev.insert("verified".to_string(), json!(verified));
                    ev.insert("verificationMethod".to_string(), json!(verification_method));
                    ev.insert("windowStateChanged".to_string(), json!(woke_from_minimized));
                    ev.insert("wokeFromMinimized".to_string(), json!(woke_from_minimized));
                    ev.insert("foregroundPreserved".to_string(), json!(foreground_preserved));
                    ev.insert("cursorPreserved".to_string(), json!(cursor_preserved));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    for key in [
                        "route",
                        "backgroundSafe",
                        "degradedReason",
                        "intrusiveFallbackRequired",
                        "pointerMoved",
                        "foregroundChanged",
                    ] {
                        if let Some(v) = payload.get(key) {
                            ev.insert(key.to_string(), v.clone());
                        }
                    }
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(
                    tool,
                    started_at,
                    &err,
                    "Verify windowHandleHash with window.list; if blocked by UIPI, run with matching privilege or explicit intrusive mode.",
                ),
            }
        }

        #[cfg(not(windows))]
        {
            let _ = (action, window_hash);
            let mut ev = JsonObject::new();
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

    fn action_interact_intrusive(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        action: &str,
        args: &JsonObject,
        target: Option<&JsonObject>,
    ) -> JsonObject {
        match action {
            "click" => {
                let Some((x, y)) = extract_point_from_args_or_target(args, target) else {
                    return self.validation_failure(
                        tool,
                        started_at,
                        "Intrusive click requires x/y or target bounds.",
                    );
                };
                match input::pointer_click(x, y) {
                    Ok(mut payload) => {
                        payload.insert("route".to_string(), json!("win32-intrusive-sendinput"));
                        payload.insert("backgroundSafe".to_string(), json!(false));
                        payload.insert("intrusiveFallbackRequired".to_string(), json!(false));
                        success(tool, started_at, payload.clone(), self.intrusive_action_evidence(&payload))
                    }
                    Err(err) => self.windows_provider_failure(tool, started_at, &err, "Retry with visible screen coordinates."),
                }
            }
            "typeText" => {
                let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                if text.is_empty() {
                    return self.validation_failure(tool, started_at, "Intrusive typeText requires text.");
                }
                match input::keyboard_type(text) {
                    Ok(mut payload) => {
                        payload.insert("route".to_string(), json!("win32-intrusive-sendinput"));
                        payload.insert("backgroundSafe".to_string(), json!(false));
                        payload.insert("intrusiveFallbackRequired".to_string(), json!(false));
                        success(tool, started_at, payload.clone(), self.intrusive_action_evidence(&payload))
                    }
                    Err(err) => self.windows_provider_failure(tool, started_at, &err, "Focus target and retry."),
                }
            }
            "pressKey" => {
                let key = args.get("key").and_then(Value::as_str).unwrap_or("").trim();
                if key.is_empty() {
                    return self.validation_failure(tool, started_at, "Intrusive pressKey requires key.");
                }
                match input::keyboard_key(key) {
                    Ok(mut payload) => {
                        payload.insert("route".to_string(), json!("win32-intrusive-sendinput"));
                        payload.insert("backgroundSafe".to_string(), json!(false));
                        payload.insert("intrusiveFallbackRequired".to_string(), json!(false));
                        success(tool, started_at, payload.clone(), self.intrusive_action_evidence(&payload))
                    }
                    Err(err) => self.windows_provider_failure(tool, started_at, &err, "Focus target and retry."),
                }
            }
            other => self.validation_failure(
                tool,
                started_at,
                &format!("Intrusive executionMode currently supports click, typeText, and pressKey (got '{other}')."),
            ),
        }
    }
}

fn extract_point_from_args_or_target(
    args: &JsonObject,
    target: Option<&JsonObject>,
) -> Option<(i32, i32)> {
    if let (Some(x), Some(y)) = (
        args.get("x").and_then(Value::as_i64),
        args.get("y").and_then(Value::as_i64),
    ) {
        return Some((x as i32, y as i32));
    }
    if let Some(bounds) = target
        .and_then(|t| t.get("bounds"))
        .and_then(Value::as_object)
    {
        let left = bounds.get("left").and_then(Value::as_i64).unwrap_or(0);
        let top = bounds.get("top").and_then(Value::as_i64).unwrap_or(0);
        let width = bounds.get("width").and_then(Value::as_i64).unwrap_or(0);
        let height = bounds.get("height").and_then(Value::as_i64).unwrap_or(0);
        return Some(((left + width / 2) as i32, (top + height / 2) as i32));
    }
    None
}

#[cfg(windows)]
fn extract_hotkey_args(args: &JsonObject) -> Vec<String> {
    if let Some(arr) = args.get("keys").and_then(Value::as_array) {
        return arr
            .iter()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    if let Some(combo) = args.get("combo").and_then(Value::as_str) {
        return bg_input::parse_hotkey_combo(combo);
    }
    Vec::new()
}
