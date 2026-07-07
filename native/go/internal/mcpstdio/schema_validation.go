package mcpstdio

import (
	"reflect"
	"strconv"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/core"
)

type schemaValidationIssue struct {
	Path     string
	Reason   string
	Expected any
	Actual   string
}

func validateMcpToolArguments(tool core.ToolDefinition, args any) *schemaValidationIssue {
	return validateAgainstSchema(args, core.WithMCPResponseControlProperties(tool.InputSchema), "$")
}

func validationFailureEvidence(tool core.ToolDefinition, args map[string]any, issue *schemaValidationIssue) core.JSONObject {
	evidence := core.JSONObject{
		"requestedTool":    tool.Name,
		"provider":         tool.Provider,
		"nativeRuntime":    "go",
		"inputPath":        issue.Path,
		"validationReason": issue.Reason,
		"expected":         issue.Expected,
		"actual":           issue.Actual,
	}
	if tool.Name == "target.resolve" {
		evidence["kind"] = stringValue(args["kind"], "")
		evidence["nativeStatus"] = "partial-target-resolver"
	}
	return evidence
}

func stringValue(value any, fallback string) string {
	text, ok := value.(string)
	if !ok || text == "" {
		return fallback
	}
	return text
}

func validateAgainstSchema(value any, schema core.JSONObject, path string) *schemaValidationIssue {
	types := schemaTypes(schema)
	if len(types) > 0 && !matchesAnyType(value, types) {
		return &schemaValidationIssue{
			Path:     path,
			Reason:   "type",
			Expected: expectedTypes(types),
			Actual:   valueType(value),
		}
	}

	if enumValues, ok := schema["enum"].([]any); ok && !matchesEnumValue(value, enumValues) {
		return &schemaValidationIssue{
			Path:     path,
			Reason:   "enum",
			Expected: enumValues,
			Actual:   valueType(value),
		}
	}
	if enumValues, ok := schema["enum"].([]string); ok && !matchesEnumStringValue(value, enumValues) {
		values := make([]any, 0, len(enumValues))
		for _, item := range enumValues {
			values = append(values, item)
		}
		return &schemaValidationIssue{
			Path:     path,
			Reason:   "enum",
			Expected: values,
			Actual:   valueType(value),
		}
	}

	if constValue, ok := schema["const"]; ok && !reflect.DeepEqual(constValue, value) {
		return &schemaValidationIssue{
			Path:     path,
			Reason:   "const",
			Expected: constValue,
			Actual:   valueType(value),
		}
	}

	if number, ok := numericValue(value); ok {
		if minimum, ok := schemaNumber(schema, "minimum"); ok && number < minimum {
			return &schemaValidationIssue{
				Path:     path,
				Reason:   "minimum",
				Expected: minimum,
				Actual:   strconv.FormatFloat(number, 'f', -1, 64),
			}
		}
		if maximum, ok := schemaNumber(schema, "maximum"); ok && number > maximum {
			return &schemaValidationIssue{
				Path:     path,
				Reason:   "maximum",
				Expected: maximum,
				Actual:   strconv.FormatFloat(number, 'f', -1, 64),
			}
		}
	}

	if items, ok := value.([]any); ok {
		if minItems, ok := schemaNumber(schema, "minItems"); ok && float64(len(items)) < minItems {
			return &schemaValidationIssue{
				Path:     path,
				Reason:   "minItems",
				Expected: minItems,
				Actual:   strconv.Itoa(len(items)),
			}
		}
		if maxItems, ok := schemaNumber(schema, "maxItems"); ok && float64(len(items)) > maxItems {
			return &schemaValidationIssue{
				Path:     path,
				Reason:   "maxItems",
				Expected: maxItems,
				Actual:   strconv.Itoa(len(items)),
			}
		}
		if itemSchema, ok := schemaObject(schema["items"]); ok {
			for index, item := range items {
				if issue := validateAgainstSchema(item, itemSchema, path+"["+strconv.Itoa(index)+"]"); issue != nil {
					return issue
				}
			}
		}
	}

	if items, ok := value.([]string); ok {
		arrayValue := make([]any, 0, len(items))
		for _, item := range items {
			arrayValue = append(arrayValue, item)
		}
		return validateAgainstSchema(arrayValue, schema, path)
	}

	if object, ok := objectValue(value); ok {
		properties := map[string]core.JSONObject{}
		if rawProperties, ok := schemaObject(schema["properties"]); ok {
			for key, property := range rawProperties {
				if propertySchema, ok := schemaObject(property); ok {
					properties[key] = propertySchema
				}
			}
		}
		required := schemaStringSlice(schema, "required")
		for _, key := range required {
			if _, ok := object[key]; !ok {
				return &schemaValidationIssue{
					Path:     path + "." + key,
					Reason:   "required",
					Expected: "present",
					Actual:   "missing",
				}
			}
		}
		if additionalProperties, ok := schema["additionalProperties"].(bool); ok && !additionalProperties {
			for key := range object {
				if _, ok := properties[key]; !ok {
					return &schemaValidationIssue{
						Path:     path + "." + key,
						Reason:   "additionalProperties",
						Expected: "not allowed",
						Actual:   "present",
					}
				}
			}
		}
		for key, propertySchema := range properties {
			if value, ok := object[key]; ok {
				if issue := validateAgainstSchema(value, propertySchema, path+"."+key); issue != nil {
					return issue
				}
			}
		}
	}

	return nil
}

func schemaTypes(schema core.JSONObject) []string {
	rawType, ok := schema["type"]
	if !ok {
		return nil
	}
	switch typed := rawType.(type) {
	case string:
		return []string{typed}
	case []string:
		return append([]string{}, typed...)
	case []any:
		values := []string{}
		for _, item := range typed {
			if text, ok := item.(string); ok && text != "" {
				values = append(values, text)
			}
		}
		return values
	default:
		return nil
	}
}

func matchesAnyType(value any, types []string) bool {
	for _, typeName := range types {
		if matchesSchemaType(value, typeName) {
			return true
		}
	}
	return false
}

func matchesSchemaType(value any, typeName string) bool {
	switch typeName {
	case "object":
		_, ok := objectValue(value)
		return ok
	case "array":
		switch value.(type) {
		case []any, []string:
			return true
		default:
			return false
		}
	case "number":
		_, ok := numericValue(value)
		return ok
	case "null":
		return value == nil
	case "string":
		_, ok := value.(string)
		return ok
	case "boolean":
		_, ok := value.(bool)
		return ok
	default:
		return false
	}
}

func expectedTypes(types []string) any {
	if len(types) == 1 {
		return types[0]
	}
	values := make([]any, 0, len(types))
	for _, item := range types {
		values = append(values, item)
	}
	return values
}

func schemaObject(value any) (core.JSONObject, bool) {
	switch typed := value.(type) {
	case core.JSONObject:
		return typed, true
	case map[string]any:
		return core.JSONObject(typed), true
	default:
		return nil, false
	}
}

func objectValue(value any) (core.JSONObject, bool) {
	switch typed := value.(type) {
	case core.JSONObject:
		return typed, true
	case map[string]any:
		return core.JSONObject(typed), true
	default:
		return nil, false
	}
}

func schemaNumber(schema core.JSONObject, key string) (float64, bool) {
	value, ok := schema[key]
	if !ok {
		return 0, false
	}
	return numericValue(value)
}

func schemaStringSlice(schema core.JSONObject, key string) []string {
	value, ok := schema[key]
	if !ok {
		return nil
	}
	switch typed := value.(type) {
	case []string:
		return append([]string{}, typed...)
	case []any:
		result := []string{}
		for _, item := range typed {
			if text, ok := item.(string); ok && text != "" {
				result = append(result, text)
			}
		}
		return result
	default:
		return nil
	}
}

func numericValue(value any) (float64, bool) {
	switch typed := value.(type) {
	case int:
		return float64(typed), true
	case int8:
		return float64(typed), true
	case int16:
		return float64(typed), true
	case int32:
		return float64(typed), true
	case int64:
		return float64(typed), true
	case uint:
		return float64(typed), true
	case uint8:
		return float64(typed), true
	case uint16:
		return float64(typed), true
	case uint32:
		return float64(typed), true
	case uint64:
		return float64(typed), true
	case float32:
		return float64(typed), true
	case float64:
		return typed, true
	default:
		return 0, false
	}
}

func valueType(value any) string {
	if value == nil {
		return "null"
	}
	switch typed := value.(type) {
	case []any, []string:
		return "array"
	case float32, float64, int, int8, int16, int32, int64, uint, uint8, uint16, uint32, uint64:
		if number, ok := numericValue(typed); ok {
			if number != number || number > 1e308 || number < -1e308 {
				return "non-finite-number"
			}
		}
		return "number"
	case bool:
		return "boolean"
	case string:
		return "string"
	case core.JSONObject, map[string]any:
		return "object"
	default:
		return reflect.TypeOf(value).String()
	}
}

func matchesEnumValue(value any, enumValues []any) bool {
	for _, item := range enumValues {
		if reflect.DeepEqual(item, value) {
			return true
		}
	}
	return false
}

func matchesEnumStringValue(value any, enumValues []string) bool {
	text, ok := value.(string)
	if !ok {
		return false
	}
	for _, item := range enumValues {
		if item == text {
			return true
		}
	}
	return false
}
