use serde_json::{Value, json};

use crate::providers::{dom, maa, uia};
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
}
