use serde_json::{Value, json};
use wcm_core::{JsonObject, ToolDefinition, catalog::mcp_tool_definition};

pub use wcm_core::schema_validation::{SchemaValidationIssue, validate_against_schema};

pub fn validate_mcp_tool_arguments(
    tool: &ToolDefinition,
    args: &Value,
) -> Option<SchemaValidationIssue> {
    validate_against_schema(args, &mcp_tool_definition(tool).input_schema, "$")
}

pub fn validation_failure_evidence(
    tool: &ToolDefinition,
    args: &Value,
    issue: &SchemaValidationIssue,
) -> JsonObject {
    let mut evidence = JsonObject::new();
    wcm_core::runtime::populate_pre_dispatch_validation_evidence(tool, args, &issue.path, &mut evidence);
    evidence.insert("provider".to_string(), json!(tool.provider));
    evidence.insert("nativeRuntime".to_string(), json!("rust"));
    evidence.insert("inputPath".to_string(), json!(issue.path));
    evidence.insert("validationReason".to_string(), json!(issue.reason));
    evidence.insert("expected".to_string(), issue.expected.clone());
    evidence.insert("actual".to_string(), json!(issue.actual));
    evidence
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
    fn validates_if_then_else_and_not_conditionals() {
        let schema = schema_obj(json!({
            "type": "object",
            "properties": {
                "mode": { "type": "string" },
                "value": { "type": "string" }
            },
            "if": {
                "properties": { "mode": { "const": "strict" } },
                "required": ["mode"]
            },
            "then": { "required": ["value"] },
            "else": { "not": { "required": ["value"] } }
        }));

        assert!(
            validate_against_schema(&json!({"mode": "strict", "value": "ok"}), &schema, "$")
                .is_none()
        );
        let issue = validate_against_schema(&json!({"mode": "strict"}), &schema, "$").unwrap();
        assert_eq!(issue.path, "$.value");
        assert_eq!(issue.reason, "required");

        assert!(validate_against_schema(&json!({"mode": "normal"}), &schema, "$").is_none());
        let issue = validate_against_schema(
            &json!({"mode": "normal", "value": "unexpected"}),
            &schema,
            "$",
        )
        .unwrap();
        assert_eq!(issue.path, "$.value");
        assert_eq!(issue.reason, "not");
    }

    #[test]
    fn window_wait_schema_scopes_selector_checks_to_window_conditions() {
        let tool = wcm_core::tool_by_name("observe.waitFor").unwrap();
        for args in [
            json!({"condition":"window_present", "windowHandleHash":"h"}),
            json!({"condition":"window_absent", "windowHandleHash":"h", "query":{}}),
            json!({"condition":"window_present", "query":{"processId":42.0, "className":"Dialog"}}),
            json!({"condition":"uia_present", "query":{"name":"Save"}}),
            json!({"condition":"text_absent", "query":{"text":"Save", "occurrence":1}}),
        ] {
            assert!(validate_mcp_tool_arguments(&tool, &args).is_none(), "{args}");
        }
        for (args, path) in [
            (json!({"condition":"window_absent"}), "$.query"),
            (json!({"condition":"window_present", "query":{}}), "$.query"),
            (json!({"condition":"window_present", "query":{"processId":42, "titleContain":"Save"}}), "$.query.titleContain"),
            (json!({"condition":"window_absent", "windowHandleHash":"h", "query":{"name":"Save"}}), "$.query.name"),
            (json!({"condition":"window_present", "windowHandleHash":" "}), "$.windowHandleHash"),
        ] {
            let issue = validate_mcp_tool_arguments(&tool, &args).unwrap();
            assert_eq!(issue.path, path, "{args}");
        }
    }

    #[test]
    fn boolean_wait_schema_accepts_all_control_selectors_and_window_sources() {
        let tool = wcm_core::tool_by_name("observe.waitFor").unwrap();
        for condition in ["uia_enabled", "uia_disabled", "uia_onscreen", "uia_offscreen", "uia_selected", "uia_unselected"] {
            for field in ["name", "nameExact", "automationId", "controlType", "className", "runtimeIdHash"] {
                let args = json!({"condition":condition, "windowHandleHash":"w", "query":{(field):"Save"}});
                assert!(validate_mcp_tool_arguments(&tool, &args).is_none(), "{args}");
            }
            for args in [
                json!({"condition":condition, "query":{"windowHandleHash":"w", "automationId":"save",
                      "controlType":"Button", "index":1}}),
                json!({"condition":condition, "sessionId":"obs_pending", "query":{"nameExact":"Save"}}),
            ] {
                assert!(validate_mcp_tool_arguments(&tool, &args).is_none(), "{args}");
            }
        }
    }

    #[test]
    fn boolean_wait_schema_rejects_ambiguous_targets_and_unsupported_expectations() {
        let tool = wcm_core::tool_by_name("observe.waitFor").unwrap();
        for condition in ["uia_enabled", "uia_disabled", "uia_onscreen", "uia_offscreen", "uia_selected", "uia_unselected"] {
            for (mut args, path, reason) in [
                (json!({"windowHandleHash":"w"}), "$.query", "required"),
                (json!({"windowHandleHash":"w", "query":{}}), "$.query", "anyOf"),
                (json!({"sessionId":"obs_pending", "query":{"index":0}}), "$.query", "anyOf"),
                (json!({"query":{"windowHandleHash":"w", "index":1}}), "$.query", "anyOf"),
                (json!({"query":{"name":"Save"}}), "$.windowHandleHash", "required"),
                (json!({"windowHandleHash":" ", "query":{"name":"Save"}}), "$.windowHandleHash", "pattern"),
                (json!({"sessionId":" ", "query":{"name":"Save"}}), "$.sessionId", "pattern"),
                (json!({"query":{"windowHandleHash":" ", "name":"Save"}}), "$.query.windowHandleHash", "pattern"),
                (json!({"sessionId":"s", "query":{"name":"\t"}}), "$.query.name", "pattern"),
                (json!({"sessionId":"s", "query":{"name":"A", "nameExact":"A"}}), "$.query.nameExact", "not"),
                (json!({"sessionId":"s", "query":{"id":"save"}}), "$.query.id", "additionalProperties"),
                (json!({"sessionId":"s", "query":{"name":"A"}, "expectedToggleState":"on"}), "$.expectedToggleState", "not"),
                (json!({"sessionId":"s", "query":{"name":"A"}, "expectedEnabled":true}), "$.expectedEnabled", "additionalProperties"),
            ] {
                args["condition"] = json!(condition);
                let issue = validate_mcp_tool_arguments(&tool, &args).unwrap();
                assert_eq!(issue.path, path, "{args}");
                assert_eq!(issue.reason, reason, "{args}");
            }
        }
    }

    #[test]
    fn observe_wait_for_conditional_schema_rejects_toggle_state_mismatch() {
        let tool = wcm_core::tool_by_name("observe.waitFor").expect("catalog tool");
        assert!(
            validate_mcp_tool_arguments(
                &tool,
                &json!({ "condition": "uia_toggle_state", "expectedToggleState": "on" })
            )
            .is_none()
        );

        let missing =
            validate_mcp_tool_arguments(&tool, &json!({ "condition": "uia_toggle_state" }))
                .expect("toggle condition requires expected state");
        assert_eq!(missing.path, "$.expectedToggleState");
        assert_eq!(missing.reason, "required");

        let unsupported = validate_mcp_tool_arguments(
            &tool,
            &json!({ "condition": "text_present", "expectedToggleState": "on" }),
        )
        .expect("toggle state is unsupported for text conditions");
        assert_eq!(unsupported.path, "$.expectedToggleState");
        assert_eq!(unsupported.reason, "not");
    }

    #[test]
    fn rejects_whitespace_only_nonblank_target_before_dispatch() {
        let tool = wcm_core::tool_by_name("observe.start").expect("catalog tool");
        let issue = validate_mcp_tool_arguments(
            &tool,
            &json!({ "includeUiaEvents": true, "windowHandleHash": "  \t" }),
        )
        .expect("windowHandleHash must contain a non-whitespace character");
        assert_eq!(issue.path, "$.windowHandleHash");
        assert_eq!(issue.reason, "pattern");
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
