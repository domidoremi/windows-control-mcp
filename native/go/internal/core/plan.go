package core

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"math"
	"sort"
	"strconv"
	"strings"
)

const workflowMaxSteps = 20

var workflowAllowlist = stringSet(append(append([]string{}, DefaultToolNames...), []string{
	"clipboard.set",
	"window.focus",
	"window.restore",
	"action.setValue",
	"action.select",
	"dom.find",
	"input.type",
	"input.key",
	"pointer.move",
	"pointer.click",
	"exec.run",
	"admin.request",
	"audit.query",
	"maa.run",
}...))

type automationPlan struct {
	actionType              string
	actionToolName          string
	maxSteps                int
	maxScreenshots          int
	plannedSteps            int
	plannedScreenshots      int
	plannedStepResults      []JSONObject
	budget                  JSONObject
	auditRequired           bool
	sideEffects             []string
	policyClassification    JSONObject
	basePlanSummary         JSONObject
	hasExpectedVerification bool
	planInput               JSONObject
	planInputFields         []string
	currentPlanID           string
}

type workflowPlan struct {
	steps                   []JSONObject
	plannedTools            []string
	planInput               JSONObject
	planInputFields         []string
	currentPlanID           string
	recoveryPatchSummary    JSONObject
	recoveryPatchProvenance JSONObject
	recoveryPatchError      JSONObject
}

func buildAutomationPlan(args JSONObject) (automationPlan, JSONObject) {
	resolveArgs := objectValue(args["resolve"])
	if len(resolveArgs) == 0 {
		return automationPlan{}, planError("automation.step requires resolve.", "Provide a resolve object with kind and target query data.")
	}
	actionArgs := objectValue(args["action"])
	actionType := stringValue(actionArgs["type"], "preview")
	if !stringSet([]string{"preview", "click", "scroll", "setValue", "select"})[actionType] {
		return automationPlan{}, planError("Unsupported automation.step action type: "+actionType, "Use preview, click, scroll, setValue, or select.")
	}
	if (actionType == "setValue" || actionType == "select") && !isString(actionArgs["value"]) {
		return automationPlan{}, planError("automation.step action "+actionType+" requires action.value.", "Provide action.value as a string.")
	}
	actionToolName := map[string]string{
		"preview":  "target.preview",
		"click":    "action.click",
		"scroll":   "action.scroll",
		"setValue": "action.setValue",
		"select":   "action.select",
	}[actionType]
	verifyArgs := objectValue(args["verify"])
	expectedVerification := objectValue(verifyArgs["expected"])
	budgetArgs := objectValue(args["budget"])
	maxSteps := boundedInt(budgetArgs["maxSteps"], 4, 1, 4)
	maxScreenshots := boundedInt(budgetArgs["maxScreenshots"], 1, 0, 1)
	hasExpectedVerification := len(expectedVerification) > 0
	plannedScreenshots := 0
	if verifyArgs["screenshot"] == true {
		plannedScreenshots = 1
	}
	plannedSteps := 2
	if verifyArgs["preview"] == true && actionType != "preview" {
		plannedSteps++
	}
	if plannedScreenshots > 0 {
		plannedSteps++
	}
	if hasExpectedVerification {
		plannedSteps++
	}

	plannedStepResults := []JSONObject{}
	addPlannedStep := func(toolName string) {
		plannedStepResults = append(plannedStepResults, JSONObject{"index": len(plannedStepResults), "tool": toolName, "planned": true})
	}
	addPlannedStep("target.resolve")
	addPlannedStep(actionToolName)
	if verifyArgs["preview"] == true && actionType != "preview" {
		addPlannedStep("target.preview")
	}
	if plannedScreenshots > 0 {
		addPlannedStep("screenshot.capture")
	}
	if hasExpectedVerification {
		addPlannedStep("automation.verify")
	}

	auditRequired := actionType != "preview" || plannedScreenshots > 0 || hasExpectedVerification
	sideEffects := []string{}
	if actionType == "click" {
		sideEffects = append(sideEffects, "semanticClick")
	}
	if actionType == "scroll" {
		sideEffects = append(sideEffects, "semanticScroll")
	}
	if actionType == "setValue" {
		sideEffects = append(sideEffects, "semanticSetValue")
	}
	if actionType == "select" {
		sideEffects = append(sideEffects, "semanticSelect")
	}
	if plannedScreenshots > 0 {
		sideEffects = append(sideEffects, "screenshotCapture")
	}
	policyLevel := "observe-only"
	if actionType != "preview" {
		policyLevel = "low-impact-action"
	} else if plannedScreenshots > 0 {
		policyLevel = "verification-capture"
	}
	policyClassification := JSONObject{
		"level":                policyLevel,
		"actionType":           actionType,
		"auditRequired":        auditRequired,
		"sideEffects":          sideEffects,
		"verificationRequired": verifyArgs["preview"] == true || plannedScreenshots > 0 || hasExpectedVerification,
	}
	plannedTools := plannedToolNames(plannedStepResults)
	basePlanSummary := JSONObject{
		"serial":                       true,
		"actionType":                   actionType,
		"policyLevel":                  policyLevel,
		"auditRequired":                auditRequired,
		"verificationRequired":         policyClassification["verificationRequired"],
		"expectedVerificationRequired": hasExpectedVerification,
		"expectedCheckCount":           len(expectedVerification),
		"expectedCheckNames":           sortedObjectKeys(expectedVerification),
		"screenshotRequested":          plannedScreenshots > 0,
		"plannedSteps":                 plannedSteps,
		"plannedScreenshots":           plannedScreenshots,
		"maxSteps":                     maxSteps,
		"maxScreenshots":               maxScreenshots,
		"plannedTools":                 plannedTools,
		"sideEffects":                  sideEffects,
	}
	budget := JSONObject{
		"maxSteps":            maxSteps,
		"maxScreenshots":      maxScreenshots,
		"plannedSteps":        plannedSteps,
		"plannedScreenshots":  plannedScreenshots,
		"screenshotAllowed":   plannedScreenshots <= maxScreenshots,
		"screenshotRequested": plannedScreenshots > 0,
	}
	actionPlanInput := JSONObject{
		"type":      actionType,
		"direction": stringValue(actionArgs["direction"], "down"),
		"amount":    numberValue(actionArgs["amount"], 3),
		"timeoutMs": nullable(actionArgs["timeoutMs"]),
	}
	if actionType == "setValue" || actionType == "select" {
		actionPlanInput["value"] = actionArgs["value"]
	}
	planInput := JSONObject{
		"resolve": resolveArgs,
		"action":  actionPlanInput,
		"verify": JSONObject{
			"preview":                 verifyArgs["preview"] == true,
			"screenshot":              verifyArgs["screenshot"] == true,
			"includeScreenshotPixels": verifyArgs["includeScreenshotPixels"] == true,
			"expected":                expectedVerification,
		},
		"budget":               budget,
		"policyClassification": policyClassification,
		"plannedStepResults":   plannedStepResults,
	}
	return automationPlan{
		actionType:              actionType,
		actionToolName:          actionToolName,
		maxSteps:                maxSteps,
		maxScreenshots:          maxScreenshots,
		plannedSteps:            plannedSteps,
		plannedScreenshots:      plannedScreenshots,
		plannedStepResults:      plannedStepResults,
		budget:                  budget,
		auditRequired:           auditRequired,
		sideEffects:             sideEffects,
		policyClassification:    policyClassification,
		basePlanSummary:         basePlanSummary,
		hasExpectedVerification: hasExpectedVerification,
		planInput:               planInput,
		planInputFields:         sortedObjectKeys(planInput),
		currentPlanID:           planID(planInput),
	}, nil
}

func buildWorkflowPlan(args JSONObject) (workflowPlan, JSONObject) {
	rawSteps, ok := args["steps"].([]any)
	if !ok {
		return workflowPlan{}, planError("workflow.run requires 1-20 steps.", "Provide a non-empty serial workflow with at most 20 steps.")
	}
	if len(rawSteps) == 0 || len(rawSteps) > workflowMaxSteps {
		return workflowPlan{}, planError("workflow.run requires 1-20 steps.", "Provide a non-empty serial workflow with at most 20 steps.")
	}
	steps := make([]JSONObject, 0, len(rawSteps))
	plannedTools := make([]string, 0, len(rawSteps))
	planSteps := make([]JSONObject, 0, len(rawSteps))
	for _, rawStep := range rawSteps {
		step := objectValue(rawStep)
		arguments := stripResponseControlArgs(step["arguments"])
		toolName := stringValue(step["tool"], "")
		normalized := JSONObject{"tool": toolName, "arguments": arguments}
		steps = append(steps, normalized)
		plannedTools = append(plannedTools, toolName)
		planSteps = append(planSteps, normalized)
	}
	parsedRecoveryPatches := parseWorkflowRecoveryPatches(args["recoveryPatches"], len(steps))
	steps = applyWorkflowRecoveryPatches(steps, parsedRecoveryPatches.patches)
	plannedTools = make([]string, 0, len(steps))
	planSteps = make([]JSONObject, 0, len(steps))
	for _, step := range steps {
		toolName := stringValue(step["tool"], "")
		plannedTools = append(plannedTools, toolName)
		planSteps = append(planSteps, step)
	}
	recoveryPatchSummary := workflowRecoveryPatchSummary(parsedRecoveryPatches)
	recoveryPatchProvenance := workflowRecoveryPatchProvenance(args, parsedRecoveryPatches.requestedCount > 0)
	planInput := JSONObject{"steps": planSteps, "serial": true, "maxSteps": workflowMaxSteps}
	addObjectFields(planInput, recoveryPatchSummary)
	addObjectFields(planInput, recoveryPatchProvenance)
	return workflowPlan{
		steps:                   steps,
		plannedTools:            plannedTools,
		planInput:               planInput,
		planInputFields:         sortedObjectKeys(planInput),
		currentPlanID:           planID(planInput),
		recoveryPatchSummary:    recoveryPatchSummary,
		recoveryPatchProvenance: recoveryPatchProvenance,
		recoveryPatchError:      parsedRecoveryPatches.error,
	}, nil
}

func automationPlanSummary(base JSONObject, status string, readyToRun bool, willExecute bool, blockedReason any, recommendedAction string) JSONObject {
	next := cloneObject(base)
	next["status"] = status
	next["readyToRun"] = readyToRun
	next["willExecute"] = willExecute
	next["blockedReason"] = blockedReason
	next["recommendedAction"] = recommendedAction
	return next
}

func automationAuditSummary(auditRequired bool, state string, reason string) JSONObject {
	required := auditRequired
	if reason == "not-required" {
		required = false
	}
	return JSONObject{"state": state, "required": required, "willWrite": false, "written": false, "reason": reason}
}

func automationRecoverySummary(action string, reason any, nextPlanRequired bool, nextInputPath any, nextInputValue any, nextInputFeasible bool, nextRetryClass string) JSONObject {
	return JSONObject{
		"status":            map[bool]string{true: "not-needed", false: "recommended"}[action == "none"],
		"action":            action,
		"recoveryState":     automationRecoveryState(action, nextInputPath, nextRetryClass),
		"nextTool":          map[bool]any{true: nil, false: "automation.step"}[action == "none"],
		"nextEvidenceLevel": map[bool]string{true: "standard", false: "summary"}[action == "inspect-step-results"],
		"retryable":         action != "none",
		"reason":            reason,
		"nextPlanRequired":  nextPlanRequired,
		"nextInputPath":     nextInputPath,
		"nextInputValue":    nextInputValue,
		"nextInputFeasible": nextInputFeasible,
		"nextRetryClass":    nextRetryClass,
	}
}

func automationExecutionSummary(plannedSteps int, plannedScreenshots int, state string, failedStep any, errorCode any) JSONObject {
	summary := JSONObject{"state": state, "serial": true, "plannedSteps": plannedSteps, "plannedScreenshots": plannedScreenshots, "stepsRun": 0, "stoppedAt": nil}
	if failedStep != nil {
		summary["failedStep"] = failedStep
	}
	if errorCode != nil {
		summary["errorCode"] = errorCode
	}
	return summary
}

func workflowPlanSummary(plan workflowPlan, status string, readyToRun bool, willExecute bool, blockedReason any, recommendedAction string) JSONObject {
	summary := JSONObject{
		"serial":            true,
		"status":            status,
		"readyToRun":        readyToRun,
		"willExecute":       willExecute,
		"blockedReason":     blockedReason,
		"recommendedAction": recommendedAction,
		"plannedSteps":      len(plan.steps),
		"maxSteps":          workflowMaxSteps,
		"plannedTools":      plan.plannedTools,
	}
	addObjectFields(summary, plan.recoveryPatchSummary)
	addObjectFields(summary, plan.recoveryPatchProvenance)
	return summary
}

func workflowAuditSummary(state string, reason string) JSONObject {
	return JSONObject{"state": state, "required": true, "willWrite": false, "written": false, "reason": reason}
}

func workflowRecoverySummary(action string, reason any, nextPlanRequired bool, nextInputPath any, nextInputValue any, nextInputFeasible bool, nextRetryClass string) JSONObject {
	return JSONObject{
		"status":            map[bool]string{true: "not-needed", false: "recommended"}[action == "none"],
		"action":            action,
		"recoveryState":     workflowRecoveryState(action, nextInputPath),
		"nextTool":          map[bool]any{true: nil, false: "workflow.run"}[action == "none"],
		"nextEvidenceLevel": map[bool]string{true: "standard", false: "summary"}[action == "inspect-step-results"],
		"retryable":         action != "none",
		"reason":            reason,
		"nextPlanRequired":  nextPlanRequired,
		"nextInputPath":     nextInputPath,
		"nextInputValue":    nextInputValue,
		"nextInputFeasible": nextInputFeasible,
		"nextRetryClass":    nextRetryClass,
	}
}

func workflowExecutionSummary(state string, plannedSteps int, failedStep any, errorCode any) JSONObject {
	summary := JSONObject{"state": state, "serial": true, "plannedSteps": plannedSteps, "stepsRun": 0, "stoppedAt": nil}
	if failedStep != nil {
		summary["failedStep"] = failedStep
	}
	if errorCode != nil {
		summary["errorCode"] = errorCode
	}
	return summary
}

func planDiff(status string, toolName string, currentPlanID string, expectedPlanID string, idempotencyKey string, plannedTools []string, planInputFields []string, reason string, nextInputPath string, nextInputValue any, nextInputFeasible bool) JSONObject {
	expected := any(nil)
	if expectedPlanID != "" {
		expected = expectedPlanID
	}
	comparison := "none"
	if reason == "idempotencyKey" {
		comparison = "idempotencyKey"
	} else if expectedPlanID != "" {
		comparison = "expectedPlanId"
	}
	return JSONObject{
		"status":                      status,
		"tool":                        toolName,
		"comparison":                  comparison,
		"reason":                      reason,
		"changed":                     status == "changed",
		"currentPlanId":               currentPlanID,
		"expectedPlanId":              expected,
		"expectedPlanKnown":           expectedPlanID != "",
		"fieldDiffAvailable":          false,
		"expectedPlanRefreshRequired": status == "changed",
		"submitPlanRequired":          status == "baseline",
		"idempotencyBindingAffected":  status == "changed" && idempotencyKey != "",
		"responseControlExcluded":     true,
		"responseControlArgsExcluded": []string{"evidenceLevel", "maxOutputTokens"},
		"planInputFields":             planInputFields,
		"plannedTools":                plannedTools,
		"nextInputPath":               nextInputPath,
		"nextInputValue":              nextInputValue,
		"nextInputFeasible":           nextInputFeasible,
	}
}

func planID(value any) string {
	sum := sha256.Sum256([]byte(stableJSON(value)))
	return "plan_" + hex.EncodeToString(sum[:])[:24]
}

func stableJSON(value any) string {
	switch typed := value.(type) {
	case JSONObject:
		keys := sortedObjectKeys(typed)
		parts := make([]string, 0, len(keys))
		for _, key := range keys {
			parts = append(parts, strconv.Quote(key)+":"+stableJSON(typed[key]))
		}
		return "{" + strings.Join(parts, ",") + "}"
	case map[string]any:
		return stableJSON(JSONObject(typed))
	case []JSONObject:
		parts := make([]string, 0, len(typed))
		for _, item := range typed {
			parts = append(parts, stableJSON(item))
		}
		return "[" + strings.Join(parts, ",") + "]"
	case []any:
		parts := make([]string, 0, len(typed))
		for _, item := range typed {
			parts = append(parts, stableJSON(item))
		}
		return "[" + strings.Join(parts, ",") + "]"
	default:
		encoded, _ := json.Marshal(value)
		return string(encoded)
	}
}

func objectValue(value any) JSONObject {
	object, _ := asObject(value)
	if object == nil {
		return JSONObject{}
	}
	return object
}

func sortedObjectKeys(object JSONObject) []string {
	keys := make([]string, 0, len(object))
	for key := range object {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	return keys
}

func plannedToolNames(steps []JSONObject) []string {
	names := make([]string, 0, len(steps))
	for _, step := range steps {
		names = append(names, stringValue(step["tool"], ""))
	}
	return names
}

func boundedInt(value any, fallback int, min int, max int) int {
	number := int(math.Trunc(numberValue(value, float64(fallback))))
	if number < min {
		return min
	}
	if number > max {
		return max
	}
	return number
}

func numberValue(value any, fallback float64) float64 {
	switch typed := value.(type) {
	case int:
		return float64(typed)
	case int64:
		return float64(typed)
	case float64:
		if !math.IsNaN(typed) && !math.IsInf(typed, 0) {
			return typed
		}
	}
	return fallback
}

func stringValue(value any, fallback string) string {
	if text, ok := value.(string); ok {
		return text
	}
	return fallback
}

func isString(value any) bool {
	_, ok := value.(string)
	return ok
}

func nullable(value any) any {
	if value == nil {
		return nil
	}
	return value
}

func nullableString(value string) any {
	if value == "" {
		return nil
	}
	return value
}

func isWorkflowSystemTool(name string) bool {
	return name == "exec.run" || name == "admin.request" || name == "maa.run"
}

func isWorkflowPhysicalInputTool(name string) bool {
	return name == "input.type" || name == "input.key" || name == "pointer.move" || name == "pointer.click"
}

func planError(message string, nextAction string) JSONObject {
	return JSONObject{"message": message, "nextAction": nextAction}
}

func automationRecoveryState(action string, nextInputPath any, retryClass string) string {
	if action == "none" {
		return "not-needed"
	}
	if action == "submit-plan" {
		return "ready-to-submit"
	}
	if action == "refresh-plan" {
		return "refresh-plan"
	}
	if action == "use-replay" {
		return "use-replay"
	}
	if action == "adjust-budget" {
		if nextInputPath == "budget.maxScreenshots" {
			return "adjust-screenshot-budget"
		}
		return "adjust-step-budget"
	}
	if action == "wait-and-retry" {
		return "wait-for-screenshot-throttle"
	}
	if action == "refine-verification" {
		return "refine-verification"
	}
	if action == "refine-target" {
		return "refine-tool-input"
	}
	if action == "change-idempotency-key" {
		return "idempotency-conflict"
	}
	if retryClass == "provider-health" {
		return "provider-health"
	}
	return "inspect-step-results"
}

func workflowRecoveryState(action string, nextInputPath any) string {
	if action == "none" {
		return "not-needed"
	}
	if action == "submit-plan" {
		return "ready-to-submit"
	}
	if action == "use-replay" {
		return "use-replay"
	}
	if action == "change-idempotency-key" {
		return "idempotency-conflict"
	}
	if action == "inspect-step-results" {
		return "inspect-step-results"
	}
	if action == "refresh-plan" {
		if nextInputPath == "expectedPlanId" {
			return "refresh-plan-id"
		}
		return "refresh-plan"
	}
	if action == "refine-target" || nextInputPath != nil {
		return "refine-workflow-input"
	}
	return "inspect-step-results"
}
