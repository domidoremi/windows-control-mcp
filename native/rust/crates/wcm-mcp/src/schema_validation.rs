use serde_json::{Value, json};
use wcm_core::{JsonObject, ToolDefinition, with_mcp_response_control_properties};

const MAX_SCHEMA_DEPTH: usize = 32;

#[derive(Debug, Clone)]
pub struct SchemaValidationIssue {
    pub path: String,
    pub reason: String,
    pub expected: Value,
    pub actual: String,
}

pub fn validate_mcp_tool_arguments(
    tool: &ToolDefinition,
    args: &Value,
) -> Option<SchemaValidationIssue> {
    let schema = with_mcp_response_control_properties(&tool.input_schema);
    validate_against_schema(args, &schema, "$")
}

pub fn validation_failure_evidence(
    tool: &ToolDefinition,
    args: &Value,
    issue: &SchemaValidationIssue,
) -> JsonObject {
    let mut evidence = JsonObject::new();
    evidence.insert("requestedTool".to_string(), json!(tool.name));
    evidence.insert("provider".to_string(), json!(tool.provider));
    evidence.insert("nativeRuntime".to_string(), json!("rust"));
    evidence.insert("inputPath".to_string(), json!(issue.path));
    evidence.insert("validationReason".to_string(), json!(issue.reason));
    evidence.insert("expected".to_string(), issue.expected.clone());
    evidence.insert("actual".to_string(), json!(issue.actual));
    if matches!(
        tool.name,
        "target.resolve" | "observe.snapshot" | "observe.waitFor" | "automation.step" | "screenshot.capture"
    ) {
        // The MCP server returns validation failures before Runtime::run_tool.
        evidence.insert("route".to_string(), json!("none"));
        evidence.insert("captureRoute".to_string(), json!("none"));
        evidence.insert("observationStatus".to_string(), json!("unavailable"));
        evidence.insert("visualChangeObserved".to_string(), Value::Null);
        for field in [
            "templatePngReadAttempted", "templatePngDecodeAttempted", "templatePngValidationAttempted",
            "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
            "captureOutputDelivered", "printWindowFallbackAttempted", "captureReliable",
            "minimizedWakeAttempted", "minimizedWakeApplied", "dispatched",
            "observationCompleted", "intrusiveFallbackRequired", "verified",
        ] {
            evidence.insert(field.to_string(), json!(false));
        }
        if tool.name == "observe.waitFor" {
            evidence.insert("matched".to_string(), json!(false));
            evidence.insert("conditionVerified".to_string(), json!(false));
        }
    }
    if tool.name == "action.interact" {
        // The MCP server rejects these arguments before Runtime::run_tool.
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("dispatchPrimitiveAttempts".to_string(), json!(0));
        evidence.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(0));
        evidence.insert("captureAttempted".to_string(), json!(false));
        evidence.insert("captureProduced".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
        evidence.insert("visualChangeObserved".to_string(), Value::Null);
    }
    if matches!(
        tool.name,
        "action.click" | "action.scroll" | "action.setValue" | "action.select"
    ) {
        // Schema rejection precedes Runtime::run_tool and target routing.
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
    if tool.name == "observe.start" {
        evidence.insert("sessionStored".to_string(), json!(false));
        evidence.insert("windowEnumerationAttempted".to_string(), json!(false));
        evidence.insert("nativeUiaSubscriptionAttempted".to_string(), json!(false));
        evidence.insert("captureAttempted".to_string(), json!(false));
        evidence.insert("captureProduced".to_string(), json!(false));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if matches!(tool.name, "observe.snapshot" | "observe.events") {
        evidence.insert("windowRefreshApplied".to_string(), json!(false));
        evidence.insert("nativeEventBufferDrained".to_string(), json!(false));
        evidence.insert("captureAttempted".to_string(), json!(false));
        evidence.insert("captureProduced".to_string(), json!(false));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if tool.name == "observe.stop" {
        evidence.insert("releasedBuffers".to_string(), json!(false));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if matches!(tool.name, "capabilities.list" | "provider.health") {
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if tool.name == "target.preview" {
        evidence.insert("previewOnly".to_string(), json!(true));
        evidence.insert("captureAttempted".to_string(), json!(false));
        evidence.insert("captureProduced".to_string(), json!(false));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if tool.name == "window.list" {
        evidence.insert("route".to_string(), json!("none"));
        evidence.insert("windowEnumerationAttempted".to_string(), json!(false));
        evidence.insert("observationCompleted".to_string(), json!(false));
        evidence.insert("captureAttempted".to_string(), json!(false));
        evidence.insert("captureProduced".to_string(), json!(false));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
        evidence.insert("visualChangeObserved".to_string(), Value::Null);
    }
    if tool.name == "window.isolation" {
        evidence.insert("route".to_string(), json!("none"));
        evidence.insert("cdpDiscoveryAttempted".to_string(), json!(false));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("dispatchPrimitiveAttempts".to_string(), json!(0));
        evidence.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(0));
        evidence.insert("minimizedWakeAttempted".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if tool.name == "clipboard.get" {
        evidence.insert("clipboardReadAttempted".to_string(), json!(false));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if tool.name == "clipboard.set" {
        evidence.insert("wroteText".to_string(), json!(false));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if tool.name == "window.focus" {
        evidence.insert("foregroundChanged".to_string(), json!(false));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if tool.name == "window.restore" {
        evidence.insert("restoreApplied".to_string(), json!(false));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if matches!(tool.name, "input.type" | "input.key") {
        evidence.insert("keyboardInput".to_string(), json!(false));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if matches!(tool.name, "pointer.move" | "pointer.click") {
        let pointer_flag = if tool.name == "pointer.move" {
            "pointerMoved"
        } else {
            "pointerClicked"
        };
        evidence.insert(pointer_flag.to_string(), json!(false));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if tool.name == "exec.run" {
        evidence.insert("processSpawnAttempted".to_string(), json!(false));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if tool.name == "admin.request" {
        evidence.insert("requestCreated".to_string(), json!(false));
        evidence.insert("elevated".to_string(), json!(false));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if tool.name == "maa.run" {
        evidence.insert("pipelineExecuted".to_string(), json!(false));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if tool.name == "dom.find" {
        evidence.insert("domPageMatched".to_string(), json!(false));
        evidence.insert("domEvaluateAttempted".to_string(), json!(false));
        evidence.insert("domEvaluateResultReceived".to_string(), json!(false));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if tool.name == "audit.query" {
        evidence.insert("auditScanAttempted".to_string(), json!(false));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if matches!(tool.name, "automation.step" | "workflow.run") {
        evidence.insert("stepsRun".to_string(), json!(0));
        evidence.insert("dispatched".to_string(), json!(false));
        evidence.insert("verified".to_string(), json!(false));
    }
    if tool.name == "isolation.session" {
        // Schema rejection precedes Runtime::run_tool and the manager/worker queues.
        evidence.insert("route".to_string(), json!("none"));
        evidence.insert("captureRoute".to_string(), json!("none"));
        for field in [
            "requestSubmitted", "requestExecutionStarted", "requestExpiredBeforeExecution",
            "captureAttempted", "captureProduced", "minimizedWakeAttempted", "minimizedWakeApplied",
            "desktopSwitchAttempted", "systemInputDispatched", "dispatched", "verified",
            "observationCompleted",
        ] {
            evidence.insert(field.to_string(), json!(false));
        }
        evidence.insert("dispatchPrimitiveAttempts".to_string(), json!(0));
        evidence.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(0));
        evidence.insert("observationStatus".to_string(), json!("unavailable"));
        evidence.insert("visualChangeObserved".to_string(), Value::Null);
    }
    if tool.name == "target.resolve"
        || (tool.name == "automation.step"
            && (issue.path == "$.resolve" || issue.path.starts_with("$.resolve.")))
    {
        let resolve_args = if tool.name == "target.resolve" {
            Some(args)
        } else {
            args.get("resolve")
        };
        let kind = resolve_args
            .and_then(Value::as_object)
            .and_then(|o| o.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or("");
        evidence.insert("kind".to_string(), json!(kind));
        evidence.insert("route".to_string(), json!("none"));
        for key in [
            "resolverAttempted", "targetResolved", "targetStored",
            "uiaInitializationAttempted", "uiaSearchAttempted",
            "templatePngReadAttempted", "templatePngDecodeAttempted",
            "templatePngValidationAttempted", "captureAttempted", "captureProduced",
            "captureFrameReadbackCompleted", "captureOutputDelivered", "printWindowFallbackAttempted",
            "minimizedWakeAttempted", "minimizedWakeApplied", "dispatched", "verified",
            "observationCompleted", "captureReliable", "backgroundSafe", "intrusiveFallbackRequired",
        ] {
            evidence.insert(key.to_string(), json!(false));
        }
        evidence.insert("captureRoute".to_string(), json!("none"));
        evidence.insert("observationStatus".to_string(), json!("unavailable"));
        evidence.insert("visualChangeObserved".to_string(), Value::Null);
    }
    evidence
}

pub fn validate_against_schema(
    value: &Value,
    schema: &JsonObject,
    path: &str,
) -> Option<SchemaValidationIssue> {
    validate_against_schema_depth(value, schema, path, 0)
}

fn validate_against_schema_depth(
    value: &Value,
    schema: &JsonObject,
    path: &str,
    depth: usize,
) -> Option<SchemaValidationIssue> {
    if depth > MAX_SCHEMA_DEPTH {
        return Some(SchemaValidationIssue {
            path: path.to_string(),
            reason: "maxDepth".to_string(),
            expected: json!(MAX_SCHEMA_DEPTH),
            actual: depth.to_string(),
        });
    }
    let types = schema_types(schema);
    if !types.is_empty() && !matches_any_type(value, &types) {
        let expected = if types.len() == 1 {
            json!(types[0])
        } else {
            json!(types)
        };
        return Some(SchemaValidationIssue {
            path: path.to_string(),
            reason: "type".to_string(),
            expected,
            actual: value_type(value).to_string(),
        });
    }

    if let Some(Value::Array(enum_values)) = schema.get("enum")
        && !enum_values.iter().any(|item| item == value)
    {
        return Some(SchemaValidationIssue {
            path: path.to_string(),
            reason: "enum".to_string(),
            expected: Value::Array(enum_values.clone()),
            actual: value_type(value).to_string(),
        });
    }

    if let Some(const_val) = schema.get("const")
        && const_val != value
    {
        return Some(SchemaValidationIssue {
            path: path.to_string(),
            reason: "const".to_string(),
            expected: const_val.clone(),
            actual: value_type(value).to_string(),
        });
    }

    if let Some(num) = value.as_f64() {
        if let Some(min) = schema.get("minimum").and_then(Value::as_f64)
            && num < min
        {
            return Some(SchemaValidationIssue {
                path: path.to_string(),
                reason: "minimum".to_string(),
                expected: json!(min),
                actual: num.to_string(),
            });
        }
        if let Some(max) = schema.get("maximum").and_then(Value::as_f64)
            && num > max
        {
            return Some(SchemaValidationIssue {
                path: path.to_string(),
                reason: "maximum".to_string(),
                expected: json!(max),
                actual: num.to_string(),
            });
        }
        if let Some(ex_min) = schema.get("exclusiveMinimum").and_then(Value::as_f64)
            && num <= ex_min
        {
            return Some(SchemaValidationIssue {
                path: path.to_string(),
                reason: "exclusiveMinimum".to_string(),
                expected: json!(ex_min),
                actual: num.to_string(),
            });
        }
        if let Some(ex_max) = schema.get("exclusiveMaximum").and_then(Value::as_f64)
            && num >= ex_max
        {
            return Some(SchemaValidationIssue {
                path: path.to_string(),
                reason: "exclusiveMaximum".to_string(),
                expected: json!(ex_max),
                actual: num.to_string(),
            });
        }
    }

    if let Some(s) = value.as_str() {
        let char_len = s.chars().count();
        if let Some(min_len) = schema.get("minLength").and_then(Value::as_u64)
            && (char_len as u64) < min_len
        {
            return Some(SchemaValidationIssue {
                path: path.to_string(),
                reason: "minLength".to_string(),
                expected: json!(min_len),
                actual: char_len.to_string(),
            });
        }
        if let Some(max_len) = schema.get("maxLength").and_then(Value::as_u64)
            && (char_len as u64) > max_len
        {
            return Some(SchemaValidationIssue {
                path: path.to_string(),
                reason: "maxLength".to_string(),
                expected: json!(max_len),
                actual: char_len.to_string(),
            });
        }
    }

    if let Some(items) = value.as_array() {
        if let Some(min_items) = schema.get("minItems").and_then(Value::as_f64)
            && (items.len() as f64) < min_items
        {
            return Some(SchemaValidationIssue {
                path: path.to_string(),
                reason: "minItems".to_string(),
                expected: json!(min_items),
                actual: items.len().to_string(),
            });
        }
        if let Some(max_items) = schema.get("maxItems").and_then(Value::as_f64)
            && (items.len() as f64) > max_items
        {
            return Some(SchemaValidationIssue {
                path: path.to_string(),
                reason: "maxItems".to_string(),
                expected: json!(max_items),
                actual: items.len().to_string(),
            });
        }
        if let Some(item_schema) = schema.get("items").and_then(Value::as_object) {
            for (idx, item) in items.iter().enumerate() {
                let item_path = format!("{path}[{idx}]");
                if let Some(issue) =
                    validate_against_schema_depth(item, item_schema, &item_path, depth + 1)
                {
                    return Some(issue);
                }
            }
        }
    }

    if let Some(object) = value.as_object() {
        let properties = schema
            .get("properties")
            .and_then(Value::as_object);

        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for req in required.iter().filter_map(Value::as_str) {
                if !object.contains_key(req) {
                    return Some(SchemaValidationIssue {
                        path: format!("{path}.{req}"),
                        reason: "required".to_string(),
                        expected: json!("present"),
                        actual: "missing".to_string(),
                    });
                }
            }
        }

        if schema.get("additionalProperties").and_then(Value::as_bool) == Some(false) {
            for key in object.keys() {
                let allowed = properties.is_some_and(|props| props.contains_key(key));
                if !allowed {
                    return Some(SchemaValidationIssue {
                        path: format!("{path}.{key}"),
                        reason: "additionalProperties".to_string(),
                        expected: json!("not allowed"),
                        actual: "present".to_string(),
                    });
                }
            }
        } else if let Some(add_schema) = schema
            .get("additionalProperties")
            .and_then(Value::as_object)
        {
            for (key, val) in object {
                let defined = properties.is_some_and(|props| props.contains_key(key));
                if !defined {
                    let prop_path = format!("{path}.{key}");
                    if let Some(issue) =
                        validate_against_schema_depth(val, add_schema, &prop_path, depth + 1)
                    {
                        return Some(issue);
                    }
                }
            }
        }

        if let Some(props) = properties {
            for (key, prop_val) in props {
                if let Some(prop_schema) = prop_val.as_object()
                    && let Some(actual_val) = object.get(key)
                {
                    let prop_path = format!("{path}.{key}");
                    if let Some(issue) =
                        validate_against_schema_depth(actual_val, prop_schema, &prop_path, depth + 1)
                    {
                        return Some(issue);
                    }
                }
            }
        }
    }

    None
}

fn schema_types(schema: &JsonObject) -> Vec<&str> {
    match schema.get("type") {
        Some(Value::String(s)) => vec![s.as_str()],
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn matches_any_type(value: &Value, types: &[&str]) -> bool {
    types.iter().any(|&ty| match ty {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "number" => value.is_number(),
        "integer" => {
            value.is_i64()
                || value.is_u64()
                || value.as_f64().is_some_and(|n| n.is_finite() && n.fract() == 0.0)
        }
        "null" => value.is_null(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        _ => false,
    })
}

fn value_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn schema_obj(v: Value) -> JsonObject {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn validates_nested_objects_arrays_enums_and_numeric_bounds() {
        let schema = schema_obj(json!({
            "type": "object",
            "required": ["mode", "items"],
            "additionalProperties": false,
            "properties": {
                "mode": { "type": "string", "enum": ["fast", "safe"] },
                "count": { "type": "integer", "minimum": 1, "maximum": 10 },
                "label": { "type": "string", "minLength": 2, "maxLength": 5 },
                "items": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 3,
                    "items": {
                        "type": "object",
                        "required": ["id"],
                        "additionalProperties": false,
                        "properties": {
                            "id": { "type": "string" },
                            "weight": { "type": "number", "exclusiveMinimum": 0 }
                        }
                    }
                }
            }
        }));

        assert!(validate_against_schema(
            &json!({ "mode": "safe", "count": 3, "label": "ok", "items": [{ "id": "a", "weight": 0.5 }] }),
            &schema,
            "$"
        ).is_none());

        // Enum violation
        let issue = validate_against_schema(
            &json!({ "mode": "turbo", "items": [{ "id": "a" }] }),
            &schema,
            "$"
        ).unwrap();
        assert_eq!(issue.path, "$.mode");
        assert_eq!(issue.reason, "enum");

        // Integer type violation on float
        let issue = validate_against_schema(
            &json!({ "mode": "fast", "count": 2.5, "items": [{ "id": "a" }] }),
            &schema,
            "$"
        ).unwrap();
        assert_eq!(issue.path, "$.count");
        assert_eq!(issue.reason, "type");

        // Bounds violation
        let issue = validate_against_schema(
            &json!({ "mode": "fast", "count": 11, "items": [{ "id": "a" }] }),
            &schema,
            "$"
        ).unwrap();
        assert_eq!(issue.path, "$.count");
        assert_eq!(issue.reason, "maximum");

        // String length violation
        let issue = validate_against_schema(
            &json!({ "mode": "fast", "label": "x", "items": [{ "id": "a" }] }),
            &schema,
            "$"
        ).unwrap();
        assert_eq!(issue.path, "$.label");
        assert_eq!(issue.reason, "minLength");

        // Nested array item validation
        let issue = validate_against_schema(
            &json!({ "mode": "fast", "items": [{ "id": "a" }, { "id": "b", "weight": 0 }] }),
            &schema,
            "$"
        ).unwrap();
        assert_eq!(issue.path, "$.items[1].weight");
        assert_eq!(issue.reason, "exclusiveMinimum");

        // Additional properties rejected
        let issue = validate_against_schema(
            &json!({ "mode": "fast", "items": [{ "id": "a" }], "extra": true }),
            &schema,
            "$"
        ).unwrap();
        assert_eq!(issue.path, "$.extra");
        assert_eq!(issue.reason, "additionalProperties");
    }

    #[test]
    fn validates_additional_properties_schema_object() {
        let schema = schema_obj(json!({
            "type": "object",
            "additionalProperties": { "type": "string" }
        }));
        assert!(validate_against_schema(&json!({ "k": "v" }), &schema, "$").is_none());
        let issue = validate_against_schema(&json!({ "k": 42 }), &schema, "$").unwrap();
        assert_eq!(issue.path, "$.k");
        assert_eq!(issue.reason, "type");
    }

    #[test]
    fn visual_minimized_strategies_validate_before_dispatch_and_capture() {
        let query = json!({ "text": "synthetic", "futureQueryField": { "enabled": true } });
        for (name, args, query_path, error_path) in [
            (
                "target.resolve",
                json!({ "kind": "text", "query": query.clone() }),
                "/query",
                "$.query.minimizedStrategy",
            ),
            (
                "observe.waitFor",
                json!({ "condition": "text_present", "query": query.clone() }),
                "/query",
                "$.query.minimizedStrategy",
            ),
            (
                "automation.step",
                json!({ "resolve": { "kind": "text", "query": query } }),
                "/resolve/query",
                "$.resolve.query.minimizedStrategy",
            ),
            (
                "observe.snapshot",
                json!({ "sessionId": "session", "includeFrameDiff": true }),
                "",
                "$.minimizedStrategy",
            ),
            (
                "screenshot.capture",
                json!({ "windowHandleHash": "synthetic" }),
                "",
                "$.minimizedStrategy",
            ),
        ] {
            let tool = wcm_core::tool_by_name(name).unwrap();
            assert!(validate_mcp_tool_arguments(&tool, &args).is_none(), "{name}");
            for strategy in ["report_only", "background_wake"] {
                let mut valid = args.clone();
                valid
                    .pointer_mut(query_path)
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("minimizedStrategy".to_string(), json!(strategy));
                assert!(
                    validate_mcp_tool_arguments(&tool, &valid).is_none(),
                    "{name}: {strategy}",
                );
            }
            for (strategy, reason) in [
                (Value::Null, "type"),
                (json!(true), "type"),
                (json!(false), "type"),
                (json!("activate"), "enum"),
            ] {
                let mut invalid = args.clone();
                invalid
                    .pointer_mut(query_path)
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("minimizedStrategy".to_string(), strategy);
                let issue = validate_mcp_tool_arguments(&tool, &invalid).unwrap();
                assert_eq!(issue.path, error_path, "{name}");
                assert_eq!(issue.reason, reason, "{name}");
                let evidence = validation_failure_evidence(&tool, &invalid, &issue);
                assert_eq!(evidence["inputPath"], json!(error_path), "{name}");
                assert_eq!(evidence["dispatched"], json!(false), "{name}");
                assert_eq!(evidence["captureAttempted"], json!(false), "{name}");
                let summary = wcm_core::summarize_evidence(Some(&Value::Object(evidence)));
                assert_eq!(summary["dispatched"], json!(false), "{name}");
                assert_eq!(summary["captureAttempted"], json!(false), "{name}");
            }
        }
    }

    #[test]
    fn interaction_schema_exposes_wake_and_visual_observation_controls_on_correct_tool() {
        let interact = wcm_core::tool_by_name("action.interact").unwrap();
        let args = json!({
            "action": "click", "executionMode": "background", "windowHandleHash": "fixture",
            "x": -20, "y": 40, "minimizedStrategy": "background_wake",
            "verifyVisualChange": true, "verifyDelayMs": 20, "verifyMinChangeRatio": 0.0001
        });
        assert!(validate_mcp_tool_arguments(&interact, &args).is_none());
        for (field, value) in [
            ("minimizedStrategy", json!("activate")), ("verifyDelayMs", json!(19)),
            ("verifyDelayMs", json!(20.5)), ("verifyMinChangeRatio", json!(0.0)),
            ("x", json!(2147483648_i64)), ("x", json!(1.5)),
        ] {
            let mut invalid = args.clone();
            invalid[field] = value;
            let issue = validate_mcp_tool_arguments(&interact, &invalid).unwrap();
            assert_eq!(issue.path, format!("$.{field}"));
        }
        let click = wcm_core::tool_by_name("action.click").unwrap();
        let issue = validate_mcp_tool_arguments(&click, &json!({
            "targetId": "fixture", "verifyVisualChange": true
        })).unwrap();
        assert_eq!(issue.path, "$.verifyVisualChange");
        assert_eq!(issue.reason, "additionalProperties");
    }
}
