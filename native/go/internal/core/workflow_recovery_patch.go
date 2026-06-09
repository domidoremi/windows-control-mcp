package core

import (
	"regexp"
	"strconv"
	"strings"
)

type workflowRecoveryPatch struct {
	path      string
	stepIndex int
	inputPath string
	segments  []string
	value     any
}

type parsedWorkflowRecoveryPatches struct {
	patches        []workflowRecoveryPatch
	requestedCount int
	error          JSONObject
}

var workflowRecoveryPatchPathPattern = regexp.MustCompile(`^steps\.(\d+)\.arguments\.(.+)$`)

var workflowInnerRecoveryScalarFields = [][2]string{
	{"status", "innerRecoveryStatus"},
	{"action", "innerRecoveryAction"},
	{"recoveryState", "innerRecoveryState"},
	{"nextTool", "innerRecoveryNextTool"},
	{"nextEvidenceLevel", "innerRecoveryNextEvidenceLevel"},
	{"retryable", "innerRecoveryRetryable"},
	{"reason", "innerRecoveryReason"},
	{"nextPlanRequired", "innerRecoveryNextPlanRequired"},
	{"nextInputPath", "innerRecoveryNextInputPath"},
	{"nextInputValue", "innerRecoveryNextInputValue"},
	{"nextInputFeasible", "innerRecoveryNextInputFeasible"},
	{"nextRetryClass", "innerRecoveryNextRetryClass"},
	{"retryDelayMs", "innerRecoveryRetryDelayMs"},
	{"retryBudgetHint", "innerRecoveryRetryBudgetHint"},
	{"nextDiagnosticTool", "innerRecoveryNextDiagnosticTool"},
	{"nextDiagnosticEvidenceLevel", "innerRecoveryNextDiagnosticEvidenceLevel"},
	{"nextDiagnosticInputPath", "innerRecoveryNextDiagnosticInputPath"},
	{"nextDiagnosticInputValue", "innerRecoveryNextDiagnosticInputValue"},
	{"nextDiagnosticInputFeasible", "innerRecoveryNextDiagnosticInputFeasible"},
	{"failedStep", "innerRecoveryFailedStep"},
}

func parseWorkflowRecoveryPatches(value any, stepCount int) parsedWorkflowRecoveryPatches {
	if value == nil {
		return parsedWorkflowRecoveryPatches{}
	}
	rawItems, ok := value.([]any)
	if !ok {
		return parsedWorkflowRecoveryPatches{requestedCount: 1, error: workflowRecoveryPatchError("invalidRecoveryPatches", nil, nil)}
	}
	if len(rawItems) > 8 {
		return parsedWorkflowRecoveryPatches{requestedCount: len(rawItems), error: workflowRecoveryPatchError("tooManyRecoveryPatches", nil, nil)}
	}
	patches := []workflowRecoveryPatch{}
	seenPaths := map[string]bool{}
	for index, rawItem := range rawItems {
		item := objectValue(rawItem)
		path := stringValue(item["path"], "")
		if path == "" {
			return parsedWorkflowRecoveryPatches{patches: patches, requestedCount: len(rawItems), error: workflowRecoveryPatchError("missingRecoveryPatchPath", nil, index)}
		}
		value, hasValue := item["value"]
		if !hasValue || !isRecoveryPatchValue(value) {
			return parsedWorkflowRecoveryPatches{patches: patches, requestedCount: len(rawItems), error: workflowRecoveryPatchError("invalidRecoveryPatchValue", path, index)}
		}
		matches := workflowRecoveryPatchPathPattern.FindStringSubmatch(path)
		if matches == nil {
			return parsedWorkflowRecoveryPatches{patches: patches, requestedCount: len(rawItems), error: workflowRecoveryPatchError("unsupportedRecoveryPatchPath", path, index)}
		}
		stepIndex, err := strconv.Atoi(matches[1])
		if err != nil || stepIndex < 0 || stepIndex >= stepCount {
			return parsedWorkflowRecoveryPatches{patches: patches, requestedCount: len(rawItems), error: workflowRecoveryPatchError("recoveryPatchStepOutOfRange", path, index)}
		}
		inputPath := matches[2]
		if !isWorkflowArgumentInputPath(inputPath) {
			return parsedWorkflowRecoveryPatches{patches: patches, requestedCount: len(rawItems), error: workflowRecoveryPatchError("unsupportedRecoveryPatchInputPath", path, index)}
		}
		segments := strings.Split(inputPath, ".")
		for _, segment := range segments {
			if segment == "" || segment == "__proto__" || segment == "prototype" || segment == "constructor" {
				return parsedWorkflowRecoveryPatches{patches: patches, requestedCount: len(rawItems), error: workflowRecoveryPatchError("unsafeRecoveryPatchPath", path, index)}
			}
		}
		if seenPaths[path] {
			return parsedWorkflowRecoveryPatches{patches: patches, requestedCount: len(rawItems), error: workflowRecoveryPatchError("duplicateRecoveryPatchPath", path, index)}
		}
		seenPaths[path] = true
		patches = append(patches, workflowRecoveryPatch{path: path, stepIndex: stepIndex, inputPath: inputPath, segments: segments, value: value})
	}
	return parsedWorkflowRecoveryPatches{patches: patches, requestedCount: len(rawItems)}
}

func applyWorkflowRecoveryPatches(steps []JSONObject, patches []workflowRecoveryPatch) []JSONObject {
	if len(patches) == 0 {
		return steps
	}
	patched := make([]JSONObject, len(steps))
	for index, step := range steps {
		patched[index] = deepCloneObject(step)
	}
	for _, patch := range patches {
		step := patched[patch.stepIndex]
		if step == nil {
			step = JSONObject{}
			patched[patch.stepIndex] = step
		}
		arguments := objectValue(step["arguments"])
		if len(arguments) == 0 {
			arguments = JSONObject{}
			step["arguments"] = arguments
		}
		target := arguments
		for _, segment := range patch.segments[:len(patch.segments)-1] {
			next := objectValue(target[segment])
			if len(next) == 0 {
				next = JSONObject{}
				target[segment] = next
			}
			target = next
		}
		target[patch.segments[len(patch.segments)-1]] = patch.value
	}
	return patched
}

func workflowRecoveryPatchSummary(parsed parsedWorkflowRecoveryPatches) JSONObject {
	if parsed.requestedCount == 0 && len(parsed.patches) == 0 && parsed.error == nil {
		return JSONObject{}
	}
	state := "rejected"
	if parsed.error == nil && len(parsed.patches) == parsed.requestedCount {
		state = "complete"
	} else if len(parsed.patches) > 0 {
		state = "partial"
	}
	rejectedCount := 0
	if parsed.error != nil {
		rejectedCount = 1
	}
	summary := JSONObject{
		"recoveryPatchState":          state,
		"recoveryPatchCount":          parsed.requestedCount,
		"recoveryPatchAppliedCount":   len(parsed.patches),
		"recoveryPatchUnappliedCount": maxInt(0, parsed.requestedCount-len(parsed.patches)),
		"recoveryPatchRejectedCount":  rejectedCount,
		"recoveryPatchComplete":       parsed.error == nil && parsed.requestedCount > 0 && len(parsed.patches) == parsed.requestedCount,
	}
	if len(parsed.patches) > 0 {
		paths := make([]string, 0, len(parsed.patches))
		for _, patch := range parsed.patches {
			paths = append(paths, patch.path)
		}
		summary["recoveryPatchPaths"] = paths
	}
	if parsed.error != nil {
		summary["recoveryPatchRejectedReason"] = stringValue(parsed.error["reason"], "")
		summary["recoveryPatchRejectedPath"] = nullableString(stringValue(parsed.error["path"], ""))
		summary["recoveryPatchRejectedIndex"] = parsed.error["index"]
	}
	return summary
}

func workflowRecoveryPatchProvenance(args JSONObject, hasRecoveryPatches bool) JSONObject {
	if !hasRecoveryPatches {
		return JSONObject{}
	}
	sourceAuditID := stringValue(args["recoveryPatchSourceAuditId"], "")
	if sourceAuditID == "" {
		return JSONObject{}
	}
	return JSONObject{"recoveryPatchSourceAuditId": sourceAuditID}
}

func mergeObjects(objects ...JSONObject) JSONObject {
	merged := JSONObject{}
	for _, object := range objects {
		for key, value := range object {
			merged[key] = value
		}
	}
	return merged
}

func addObjectFields(target JSONObject, source JSONObject) {
	for key, value := range source {
		target[key] = value
	}
}

func workflowRecoveryPatchError(reason string, path any, index any) JSONObject {
	return JSONObject{"reason": reason, "path": path, "index": index}
}

func workflowInnerRecoveryHints(result JSONObject, stepIndex int) JSONObject {
	evidence := objectValue(result["evidence"])
	inner := objectValue(evidence["recoverySummary"])
	if len(inner) == 0 {
		return JSONObject{}
	}
	hints := JSONObject{}
	for _, pair := range workflowInnerRecoveryScalarFields {
		value, exists := inner[pair[0]]
		if !exists {
			continue
		}
		if isRecoveryPatchValue(value) {
			hints[pair[1]] = value
		}
	}
	workflowInputPatches := []JSONObject{}
	nextInputPaths := boundedStringSlice(inner["nextInputPaths"], 8)
	if len(nextInputPaths) > 0 {
		hints["innerRecoveryNextInputPaths"] = nextInputPaths
		workflowInputPaths := []string{}
		for _, inputPath := range nextInputPaths {
			if isWorkflowArgumentInputPath(inputPath) {
				workflowInputPaths = append(workflowInputPaths, workflowInputPath(stepIndex, inputPath))
			}
		}
		if len(workflowInputPaths) > 0 {
			hints["innerRecoveryWorkflowInputPaths"] = workflowInputPaths
			if feasible, ok := inner["nextInputFeasible"].(bool); ok {
				hints["innerRecoveryWorkflowInputFeasible"] = feasible
			}
		}
		if len(nextInputPaths) == 1 {
			if patch := workflowRecoveryInputPatch(stepIndex, nextInputPaths[0], inner["nextInputValue"], inner["nextInputFeasible"]); patch != nil {
				workflowInputPatches = append(workflowInputPatches, patch)
			}
		}
	}
	nextInputPath := stringValue(inner["nextInputPath"], "")
	if isWorkflowArgumentInputPath(nextInputPath) {
		hints["innerRecoveryWorkflowInputPath"] = workflowInputPath(stepIndex, nextInputPath)
		if feasible, ok := inner["nextInputFeasible"].(bool); ok {
			hints["innerRecoveryWorkflowInputFeasible"] = feasible
		}
		if isRecoveryPatchValue(inner["nextInputValue"]) {
			hints["innerRecoveryWorkflowInputValue"] = inner["nextInputValue"]
		}
		if patch := workflowRecoveryInputPatch(stepIndex, nextInputPath, inner["nextInputValue"], inner["nextInputFeasible"]); patch != nil && !workflowInputPatchPathPresent(workflowInputPatches, stringValue(patch["path"], "")) {
			workflowInputPatches = append(workflowInputPatches, patch)
		}
	}
	if len(workflowInputPatches) > 0 {
		hints["innerRecoveryWorkflowInputPatchReady"] = true
		if len(workflowInputPatches) > 8 {
			workflowInputPatches = workflowInputPatches[:8]
		}
		hints["innerRecoveryWorkflowInputPatches"] = workflowInputPatches
	}
	nextDiagnosticProviders := boundedStringSlice(inner["nextDiagnosticProviders"], 4)
	if len(nextDiagnosticProviders) > 0 {
		hints["innerRecoveryNextDiagnosticProviders"] = nextDiagnosticProviders
	}
	return hints
}

func workflowInputPath(stepIndex int, inputPath string) string {
	return "steps." + strconv.Itoa(stepIndex) + ".arguments." + inputPath
}

func workflowRecoveryInputPatch(stepIndex int, inputPath string, value any, feasible any) JSONObject {
	if feasible != true || !isWorkflowArgumentInputPath(inputPath) || !isRecoveryPatchValue(value) {
		return nil
	}
	return JSONObject{
		"path":            workflowInputPath(stepIndex, inputPath),
		"value":           value,
		"sourceStepIndex": stepIndex,
		"sourceInputPath": inputPath,
	}
}

func workflowInputPatchPathPresent(patches []JSONObject, path string) bool {
	for _, patch := range patches {
		if stringValue(patch["path"], "") == path {
			return true
		}
	}
	return false
}

func boundedStringSlice(value any, limit int) []string {
	items := stringSlice(value)
	if len(items) > limit {
		return items[:limit]
	}
	return items
}

func isWorkflowArgumentInputPath(inputPath string) bool {
	if inputPath == "" {
		return false
	}
	if strings.HasPrefix(inputPath, "env.") || strings.HasPrefix(inputPath, "external.") || inputPath == "automationProfile" || inputPath == "providers" {
		return false
	}
	upperEnv := true
	for _, char := range inputPath {
		if !((char >= 'A' && char <= 'Z') || (char >= '0' && char <= '9') || char == '_') {
			upperEnv = false
			break
		}
	}
	return !upperEnv
}

func isRecoveryPatchValue(value any) bool {
	switch value.(type) {
	case string, int, int64, float64, bool, nil:
		return true
	default:
		return false
	}
}

func deepCloneObject(source JSONObject) JSONObject {
	clone, ok := deepCloneValue(source).(JSONObject)
	if !ok {
		return JSONObject{}
	}
	return clone
}

func deepCloneValue(value any) any {
	switch typed := value.(type) {
	case JSONObject:
		next := JSONObject{}
		for key, item := range typed {
			next[key] = deepCloneValue(item)
		}
		return next
	case map[string]any:
		return deepCloneValue(JSONObject(typed))
	case []JSONObject:
		next := make([]JSONObject, len(typed))
		for index, item := range typed {
			next[index] = deepCloneObject(item)
		}
		return next
	case []any:
		next := make([]any, len(typed))
		for index, item := range typed {
			next[index] = deepCloneValue(item)
		}
		return next
	default:
		return value
	}
}

func maxInt(left int, right int) int {
	if left > right {
		return left
	}
	return right
}
