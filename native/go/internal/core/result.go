package core

import (
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"math"
	"time"
)

func NowMS() int64 {
	return time.Now().UnixMilli()
}

func TraceID() string {
	var bytes [16]byte
	if _, err := rand.Read(bytes[:]); err != nil {
		return time.Now().UTC().Format("20060102T150405.000000000")
	}
	return hex.EncodeToString(bytes[:])
}

func Success(tool ToolDefinition, startedAt int64, data JSONObject, evidence JSONObject) JSONObject {
	if evidence == nil {
		evidence = JSONObject{}
	}
	return JSONObject{
		"ok":          true,
		"capability":  tool.Capability,
		"provider":    tool.Provider,
		"durationMs":  NowMS() - startedAt,
		"traceId":     TraceID(),
		"stalenessMs": nil,
		"warnings":    []string{},
		"evidence":    evidence,
		"data":        data,
	}
}

func Failure(tool ToolDefinition, startedAt int64, code string, message string, nextAction string, evidence JSONObject, recoverable bool) JSONObject {
	if evidence == nil {
		evidence = JSONObject{}
	}
	return JSONObject{
		"ok":          false,
		"capability":  tool.Capability,
		"provider":    tool.Provider,
		"durationMs":  NowMS() - startedAt,
		"traceId":     TraceID(),
		"stalenessMs": nil,
		"warnings":    []string{},
		"evidence":    evidence,
		"error": JSONObject{
			"code":        code,
			"message":     message,
			"capability":  tool.Capability,
			"provider":    tool.Provider,
			"recoverable": recoverable,
			"nextAction":  nextAction,
		},
	}
}

func ApplyEvidenceLevel(result JSONObject, level string, maxOutputTokens any) JSONObject {
	normalized := NormalizeEvidenceLevel(level)
	next := cloneObject(result)
	next["evidenceLevel"] = normalized

	if normalized == "debug" {
		if _, ok := next["summary"]; !ok {
			next["summary"] = SummarizeData(next["data"])
		}
		next["outputBudget"] = OutputBudget(next, normalized, normalizeMaxOutputTokens(maxOutputTokens))
		return next
	}

	next["summary"] = SummarizeData(next["data"])
	if normalized != "standard" {
		delete(next, "data")
		next["evidence"] = SummarizeEvidence(next["evidence"])
		if errValue, ok := next["error"]; ok {
			next["error"] = SummarizeError(errValue)
		}
	}
	next["warningCount"] = len(stringSlice(next["warnings"]))
	next["outputBudget"] = OutputBudget(next, normalized, normalizeMaxOutputTokens(maxOutputTokens))
	return next
}

func NormalizeEvidenceLevel(value string) string {
	if value == "standard" || value == "debug" {
		return value
	}
	return "summary"
}

func OutputBudget(result JSONObject, level string, requested *int) JSONObject {
	payload := cloneObject(result)
	delete(payload, "outputBudget")
	encoded, _ := json.Marshal(payload)
	payloadBytes := len(encoded)
	estimatedTokens := int(math.Ceil(float64(payloadBytes) / 4.0))
	status := "not-requested"
	recommended := level
	canReduce := false
	minimum := false
	if requested != nil {
		if estimatedTokens <= *requested {
			status = "within-budget"
		} else {
			status = "over-budget"
			if level == "debug" {
				recommended = "standard"
				canReduce = true
			} else if level == "standard" {
				recommended = "summary"
				canReduce = true
			} else {
				recommended = "summary"
				minimum = true
			}
		}
	}
	budget := JSONObject{
		"evidenceLevel":               level,
		"payloadBytes":                payloadBytes,
		"estimatedTokens":             estimatedTokens,
		"estimateMethod":              "utf8-json-bytes-div-4",
		"dataIncluded":                result["data"] != nil,
		"summaryBytes":                jsonSize(result["summary"]),
		"evidenceBytes":               jsonSize(result["evidence"]),
		"dataBytes":                   jsonSize(result["data"]),
		"errorBytes":                  jsonSize(result["error"]),
		"warningBytes":                jsonSize(result["warnings"]),
		"warningCount":                len(stringSlice(result["warnings"])),
		"status":                      status,
		"recommendedEvidenceLevel":    recommended,
		"canReduceEvidenceLevel":      canReduce,
		"minimumEvidenceLevelReached": minimum,
	}
	if requested != nil {
		budget["requestedMaxTokens"] = *requested
	}
	return budget
}

func SummarizeData(value any) JSONObject {
	source, ok := asObject(value)
	if !ok {
		return JSONObject{}
	}
	summary := JSONObject{}
	for key, field := range source {
		switch typed := field.(type) {
		case string:
			if len(typed) <= 160 {
				summary[key] = typed
			} else {
				summary[key+"Length"] = len(typed)
				summary[key+"Preview"] = typed[:160]
			}
		case bool, int, int64, float64, nil:
			summary[key] = typed
		case []string:
			summary[key+"Count"] = len(typed)
			summary[key+"Preview"] = previewStrings(typed, 8)
		case []JSONObject:
			summary[key+"Count"] = len(typed)
		case []any:
			summary[key+"Count"] = len(typed)
			summary[key+"Preview"] = previewAnyStrings(typed, 8)
		case JSONObject:
			summary[key] = SummarizeData(typed)
		case map[string]any:
			summary[key] = SummarizeData(JSONObject(typed))
		}
	}
	return summary
}

func SummarizeEvidence(value any) JSONObject {
	return SummarizeData(value)
}

func SummarizeError(value any) JSONObject {
	source, ok := asObject(value)
	if !ok {
		return JSONObject{}
	}
	summary := JSONObject{}
	for _, key := range []string{"code", "capability", "provider", "message", "nextAction"} {
		if text, ok := source[key].(string); ok {
			if len(text) <= 160 {
				summary[key] = text
			} else {
				summary[key+"Length"] = len(text)
				summary[key+"Preview"] = text[:160]
			}
		}
	}
	if recoverable, ok := source["recoverable"].(bool); ok {
		summary["recoverable"] = recoverable
	}
	return summary
}

func normalizeMaxOutputTokens(value any) *int {
	switch typed := value.(type) {
	case int:
		if typed > 0 {
			return &typed
		}
	case float64:
		if typed > 0 && !math.IsNaN(typed) && !math.IsInf(typed, 0) {
			next := int(math.Floor(typed))
			return &next
		}
	}
	return nil
}

func jsonSize(value any) int {
	if value == nil {
		return 0
	}
	encoded, _ := json.Marshal(value)
	return len(encoded)
}

func cloneObject(source JSONObject) JSONObject {
	next := JSONObject{}
	for key, value := range source {
		next[key] = value
	}
	return next
}

func asObject(value any) (JSONObject, bool) {
	switch typed := value.(type) {
	case JSONObject:
		return typed, true
	case map[string]any:
		return JSONObject(typed), true
	default:
		return nil, false
	}
}

func stringSlice(value any) []string {
	if items, ok := value.([]string); ok {
		return items
	}
	if items, ok := value.([]any); ok {
		result := []string{}
		for _, item := range items {
			if text, ok := item.(string); ok {
				result = append(result, text)
			}
		}
		return result
	}
	return nil
}

func previewStrings(values []string, limit int) []string {
	if len(values) < limit {
		limit = len(values)
	}
	result := make([]string, 0, limit)
	for _, value := range values[:limit] {
		if len(value) > 80 {
			result = append(result, value[:80])
		} else {
			result = append(result, value)
		}
	}
	return result
}

func previewAnyStrings(values []any, limit int) []string {
	result := []string{}
	for _, value := range values {
		if text, ok := value.(string); ok {
			result = append(result, text)
			if len(result) >= limit {
				break
			}
		}
	}
	return previewStrings(result, limit)
}
