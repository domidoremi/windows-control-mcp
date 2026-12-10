use serde_json::{Value, json};
use wcm_core::{JsonObject, ToolDefinition, with_mcp_response_control_properties};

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
    if tool.name == "target.resolve" {
        let kind = args
            .as_object()
            .and_then(|o| o.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or("");
        evidence.insert("kind".to_string(), json!(kind));
    }
    evidence
}

pub fn validate_against_schema(
    value: &Value,
    schema: &JsonObject,
    path: &str,
) -> Option<SchemaValidationIssue> {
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
                if let Some(issue) = validate_against_schema(item, item_schema, &item_path) {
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
        }

        if let Some(props) = properties {
            for (key, prop_val) in props {
                if let Some(prop_schema) = prop_val.as_object()
                    && let Some(actual_val) = object.get(key)
                {
                    let prop_path = format!("{path}.{key}");
                    if let Some(issue) = validate_against_schema(actual_val, prop_schema, &prop_path)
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
