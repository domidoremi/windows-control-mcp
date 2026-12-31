use serde_json::{Value, json};

use crate::types::JsonObject;

const MAX_SCHEMA_DEPTH: usize = 32;

#[derive(Debug, Clone)]
pub struct SchemaValidationIssue {
    pub path: String,
    pub reason: String,
    pub expected: Value,
    pub actual: String,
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

    // The catalog uses JSON Schema conditionals for arguments whose validity
    // depends on another field (for example, observe.waitFor's
    // expectedToggleState).  Keep the branch validation in this small
    // validator rather than relying on the runtime to reject calls after the
    // published schema has already accepted them.
    if let Some(if_schema) = schema.get("if").and_then(Value::as_object) {
        let condition_matches =
            validate_against_schema_depth(value, if_schema, path, depth + 1).is_none();
        let branch = if condition_matches {
            schema.get("then")
        } else {
            schema.get("else")
        };
        if let Some(branch_schema) = branch.and_then(Value::as_object)
            && let Some(issue) =
                validate_against_schema_depth(value, branch_schema, path, depth + 1)
        {
            return Some(issue);
        }
    }

    if let Some(not_schema) = schema.get("not").and_then(Value::as_object)
        && validate_against_schema_depth(value, not_schema, path, depth + 1).is_none()
    {
        // Required-only `not` schemas are common in the catalog. Point at the
        // rejected field when possible so clients can repair the request
        // without having to interpret a schema-level error.
        let issue_path = not_schema
            .get("required")
            .and_then(Value::as_array)
            .and_then(|required| required.first())
            .and_then(Value::as_str)
            .map_or_else(|| path.to_string(), |field| format!("{path}.{field}"));
        return Some(SchemaValidationIssue {
            path: issue_path,
            reason: "not".to_string(),
            expected: json!("schema must not match"),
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

        // The catalog currently uses the JSON Schema `\\S` pattern for
        // nonblank identifiers.  Enforce that contract before dispatch so a
        // whitespace-only value cannot reach a provider and fail later with a
        // less actionable runtime error.  Keep unsupported patterns for the
        // runtime, rather than pretending this small validator is a regex
        // engine.
        if schema.get("pattern").and_then(Value::as_str) == Some(r"\S")
            && !s.chars().any(|character| !character.is_whitespace())
        {
            return Some(SchemaValidationIssue {
                path: path.to_string(),
                reason: "pattern".to_string(),
                expected: json!(r"\S"),
                actual: value_type(value).to_string(),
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

    // Check alternatives last so unknown fields and malformed selectors retain
    // their specific paths instead of being reported as missing alternatives.
    if let Some(Value::Array(choices)) = schema.get("anyOf")
        && !choices.iter().any(|choice| match choice {
            Value::Bool(valid) => *valid,
            Value::Object(branch) => validate_against_schema_depth(value, branch, path, depth + 1).is_none(),
            _ => false,
        })
    {
        return Some(SchemaValidationIssue {
            path: path.to_string(),
            reason: "anyOf".to_string(),
            expected: Value::Array(choices.clone()),
            actual: value_type(value).to_string(),
        });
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
