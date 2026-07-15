package smoke

import (
	"context"
	"fmt"
	"reflect"
)

func runNativeWorkflowSmoke(ctx context.Context, serverPath string, runtimeDir string) (map[string]any, error) {
	result := map[string]any{}
	err := withNativeGoClient(ctx, serverPath, runtimeDir, "windows-control-mcp-native-workflow-smoke", map[string]string{
		"WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW": "1",
	}, func(client *MCPClient) error {
		names, err := client.ListToolNames()
		if err != nil {
			return err
		}
		if !coreContainsString(names, "workflow.run") {
			return fmt.Errorf("workflow.run must be visible when explicitly enabled")
		}

		automationPlan, err := callSmokeTool(client, "automation.step", map[string]any{
			"dryRun":  true,
			"resolve": map[string]any{"kind": "point", "query": map[string]any{"x": 10, "y": 12}},
			"action":  map[string]any{"type": "click"},
			"reason":  "native go smoke",
		}, false)
		if err != nil {
			return err
		}
		if _, exists := automationPlan["data"]; exists {
			return fmt.Errorf("automation.step dry-run summary must omit data")
		}
		automationSummary, err := smokeObject(automationPlan["summary"], "native automation.step dry-run summary")
		if err != nil {
			return err
		}
		automationPlanID, err := smokeString(automationSummary["planId"], "native automation.step dry-run planId")
		if err != nil {
			return err
		}
		automationRecovery, err := smokeObject(automationSummary["recoverySummary"], "native automation.step dry-run recoverySummary")
		if err != nil {
			return err
		}
		automationExecution, err := smokeObject(automationSummary["executionSummary"], "native automation.step dry-run executionSummary")
		if err != nil {
			return err
		}
		automationStepsRun, err := smokeInt(automationExecution["stepsRun"], "native automation.step dry-run execution stepsRun")
		if err != nil {
			return err
		}
		if automationSummary["dryRun"] != true || coreObjectHasField(automationSummary, "stepsRun") || automationStepsRun != 0 ||
			automationRecovery["action"] != "submit-plan" || automationRecovery["nextInputPath"] != "expectedPlanId" ||
			automationRecovery["nextInputValue"] != automationPlanID {
			return fmt.Errorf("unexpected native automation.step dry-run summary: %#v", automationSummary)
		}

		blockedClick, err := callSmokeTool(client, "automation.step", map[string]any{
			"dryRun": false,
			"resolve": map[string]any{
				"kind": "point", "query": map[string]any{"x": 10, "y": 12},
				"guardBounds": map[string]any{"left": 0, "top": 0, "width": 30, "height": 30},
			},
			"action":        map[string]any{"type": "click"},
			"budget":        map[string]any{"maxSteps": 2, "maxScreenshots": 0},
			"evidenceLevel": "debug",
			"reason":        "native go smoke",
		}, true)
		if err != nil {
			return err
		}
		blockedError, err := smokeObject(blockedClick["error"], "native automation.step blocked click error")
		if err != nil {
			return err
		}
		blockedEvidence, err := smokeObject(blockedClick["evidence"], "native automation.step blocked click evidence")
		if err != nil {
			return err
		}
		blockedStepSummary, err := smokeObject(blockedEvidence["stepSummary"], "native automation.step blocked click stepSummary")
		if err != nil {
			return err
		}
		blockedRunCount, err := smokeInt(blockedStepSummary["runCount"], "native automation.step blocked click runCount")
		if err != nil {
			return err
		}
		if blockedError["code"] != "intrusive_fallback_required" || blockedEvidence["nativeStatus"] != "semantic-action-executor" ||
			blockedEvidence["actionPreflight"] != "actionEligibility" || blockedRunCount != 2 {
			return fmt.Errorf("unexpected native automation.step click preflight: error=%#v evidence=%#v", blockedError, blockedEvidence)
		}

		previewArguments := map[string]any{
			"resolve": map[string]any{"kind": "window-region", "bounds": map[string]any{"left": 1, "top": 2, "width": 30, "height": 40}},
			"action":  map[string]any{"type": "preview"},
			"budget":  map[string]any{"maxSteps": 2, "maxScreenshots": 0},
			"reason":  "native go smoke",
		}
		previewPlanArguments := coreCopyMap(previewArguments)
		previewPlanArguments["dryRun"] = true
		previewPlan, err := callSmokeTool(client, "automation.step", previewPlanArguments, false)
		if err != nil {
			return err
		}
		previewPlanSummary, err := smokeObject(previewPlan["summary"], "native automation.step preview plan summary")
		if err != nil {
			return err
		}
		previewPlanID, err := smokeString(previewPlanSummary["planId"], "native automation.step preview planId")
		if err != nil {
			return err
		}
		previewPlanRecovery, err := smokeObject(previewPlanSummary["recoverySummary"], "native automation.step preview plan recoverySummary")
		if err != nil {
			return err
		}
		if previewPlanSummary["dryRun"] != true || previewPlanRecovery["nextInputValue"] != previewPlanID {
			return fmt.Errorf("unexpected native preview plan: %#v", previewPlanSummary)
		}

		previewArguments["dryRun"] = false
		previewArguments["expectedPlanId"] = previewPlanID
		preview, err := callSmokeTool(client, "automation.step", previewArguments, false)
		if err != nil {
			return err
		}
		if _, exists := preview["data"]; exists {
			return fmt.Errorf("automation.step preview summary must omit data")
		}
		previewSummary, err := smokeObject(preview["summary"], "native automation.step preview summary")
		if err != nil {
			return err
		}
		previewExecution, err := smokeObject(previewSummary["executionSummary"], "native automation.step preview executionSummary")
		if err != nil {
			return err
		}
		previewStepSummary, err := smokeObject(previewSummary["stepSummary"], "native automation.step preview stepSummary")
		if err != nil {
			return err
		}
		if err := nativeValidateExecutionCounts(previewSummary, previewExecution, previewStepSummary, 2, 0); err != nil {
			return fmt.Errorf("native automation.step preview: %w", err)
		}
		if previewSummary["dryRun"] != false || previewSummary["auditRequired"] != false || !smokeNonEmptyString(previewSummary["targetId"]) {
			return fmt.Errorf("unexpected native automation.step preview summary: %#v", previewSummary)
		}

		verifyArguments := map[string]any{
			"resolve": map[string]any{"kind": "window-region", "bounds": map[string]any{"left": 3, "top": 4, "width": 20, "height": 25}},
			"action":  map[string]any{"type": "preview"},
			"verify": map[string]any{"expected": map[string]any{
				"route": "window-region", "actionType": "preview", "actionProvider": "resolver", "previewCaptureReliable": false,
			}},
			"budget":         map[string]any{"maxSteps": 3, "maxScreenshots": 0},
			"idempotencyKey": "native-go-smoke-preview-verify",
			"reason":         "native go smoke",
		}
		verifyPlanArguments := coreCopyMap(verifyArguments)
		verifyPlanArguments["dryRun"] = true
		verifyPlan, err := callSmokeTool(client, "automation.step", verifyPlanArguments, false)
		if err != nil {
			return err
		}
		verifyPlanSummary, err := smokeObject(verifyPlan["summary"], "native automation.step verify plan summary")
		if err != nil {
			return err
		}
		verifyPlanID, err := smokeString(verifyPlanSummary["planId"], "native automation.step verify planId")
		if err != nil {
			return err
		}
		if verifyPlanSummary["verificationStatus"] != "not-run" || verifyPlanSummary["auditRequired"] != true {
			return fmt.Errorf("unexpected native verification plan: %#v", verifyPlanSummary)
		}

		verifyArguments["dryRun"] = false
		verifyArguments["expectedPlanId"] = verifyPlanID
		verified, err := callSmokeTool(client, "automation.step", verifyArguments, false)
		if err != nil {
			return err
		}
		verifiedSummary, err := smokeObject(verified["summary"], "native automation.step verify summary")
		if err != nil {
			return err
		}
		verifiedEvidence, err := smokeObject(verified["evidence"], "native automation.step verify evidence")
		if err != nil {
			return err
		}
		verifyCount, err := smokeInt(verifiedSummary["verificationCheckCount"], "native automation.step verify check count")
		if err != nil {
			return err
		}
		verifiedSteps, err := smokeInt(verifiedSummary["stepsRun"], "native automation.step verify stepsRun")
		if err != nil {
			return err
		}
		verifiedStepSummary, err := smokeObject(verifiedSummary["stepSummary"], "native automation.step verify stepSummary")
		if err != nil {
			return err
		}
		verifiedRunCount, err := smokeInt(verifiedStepSummary["runCount"], "native automation.step verify runCount")
		if err != nil {
			return err
		}
		verifyAuditID, err := smokeString(verifiedEvidence["auditId"], "native automation.step verify auditId")
		if err != nil {
			return err
		}
		if verifiedSummary["verificationStatus"] != "passed" || verifyCount != 4 || verifiedSteps != 3 || verifiedRunCount != 3 || verifiedSummary["auditRequired"] != true {
			return fmt.Errorf("unexpected native automation.step verification: %#v", verifiedSummary)
		}

		active, err := callSmokeTool(client, "window.active", map[string]any{"evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		activeData, err := smokeObject(active["data"], "native screenshot workflow window.active data")
		if err != nil {
			return err
		}
		activeWindow, err := smokeObject(activeData["active"], "native screenshot workflow active window")
		if err != nil {
			return err
		}
		activeHandleHash, err := smokeString(activeWindow["handleHash"], "native screenshot workflow active handleHash")
		if err != nil {
			return err
		}

		screenshotArguments := map[string]any{
			"resolve": map[string]any{
				"kind": "window-region", "windowHandleHash": activeHandleHash,
				"bounds": map[string]any{"left": 4, "top": 5, "width": 24, "height": 28},
			},
			"action": map[string]any{"type": "preview"},
			"verify": map[string]any{
				"screenshot": true,
				"expected":   map[string]any{"actionType": "preview", "screenshotCaptureReliable": false},
			},
			"budget":         map[string]any{"maxSteps": 4, "maxScreenshots": 1},
			"idempotencyKey": "native-go-smoke-preview-screenshot",
			"reason":         "native go smoke",
		}
		screenshotPlanArguments := coreCopyMap(screenshotArguments)
		screenshotPlanArguments["dryRun"] = true
		screenshotPlan, err := callSmokeTool(client, "automation.step", screenshotPlanArguments, false)
		if err != nil {
			return err
		}
		screenshotPlanSummary, err := smokeObject(screenshotPlan["summary"], "native automation.step screenshot plan summary")
		if err != nil {
			return err
		}
		screenshotPlanID, err := smokeString(screenshotPlanSummary["planId"], "native automation.step screenshot planId")
		if err != nil {
			return err
		}
		plannedScreenshots, err := smokeInt(screenshotPlanSummary["plannedScreenshots"], "native automation.step screenshot plannedScreenshots")
		if err != nil {
			return err
		}
		if screenshotPlanSummary["auditRequired"] != true || plannedScreenshots != 1 {
			return fmt.Errorf("unexpected native screenshot verification plan: %#v", screenshotPlanSummary)
		}

		screenshotArguments["dryRun"] = false
		screenshotArguments["expectedPlanId"] = screenshotPlanID
		screenshot, err := callSmokeTool(client, "automation.step", screenshotArguments, false)
		if err != nil {
			return err
		}
		screenshotSummary, err := smokeObject(screenshot["summary"], "native automation.step screenshot summary")
		if err != nil {
			return err
		}
		screenshotEvidence, err := smokeObject(screenshot["evidence"], "native automation.step screenshot evidence")
		if err != nil {
			return err
		}
		screenshotChecks, err := smokeInt(screenshotSummary["verificationCheckCount"], "native automation.step screenshot verificationCheckCount")
		if err != nil {
			return err
		}
		screenshotSteps, err := smokeInt(screenshotSummary["stepsRun"], "native automation.step screenshot stepsRun")
		if err != nil {
			return err
		}
		screenshotStepSummary, err := smokeObject(screenshotSummary["stepSummary"], "native automation.step screenshot stepSummary")
		if err != nil {
			return err
		}
		screenshotRunCount, err := smokeInt(screenshotStepSummary["runCount"], "native automation.step screenshot runCount")
		if err != nil {
			return err
		}
		screenshotAuditID, err := smokeString(screenshotEvidence["auditId"], "native automation.step screenshot auditId")
		if err != nil {
			return err
		}
		if screenshotSummary["verificationStatus"] != "passed" || screenshotChecks != 2 || screenshotSteps != 4 || screenshotRunCount != 4 || screenshotSummary["auditRequired"] != true {
			return fmt.Errorf("unexpected native screenshot verification: %#v", screenshotSummary)
		}

		workflowSteps := []any{
			map[string]any{"tool": "health", "arguments": map[string]any{}},
			map[string]any{"tool": "capabilities.list", "arguments": map[string]any{}},
		}
		workflowPlan, err := callSmokeTool(client, "workflow.run", map[string]any{
			"dryRun": true, "acknowledgeIntrusive": true, "steps": workflowSteps, "reason": "native go smoke",
		}, false)
		if err != nil {
			return err
		}
		if _, exists := workflowPlan["data"]; exists {
			return fmt.Errorf("workflow.run dry-run summary must omit data")
		}
		workflowSummary, err := smokeObject(workflowPlan["summary"], "native workflow.run plan summary")
		if err != nil {
			return err
		}
		workflowPlanID, err := smokeString(workflowSummary["planId"], "native workflow.run planId")
		if err != nil {
			return err
		}
		workflowStepSummary, err := smokeObject(workflowSummary["stepSummary"], "native workflow.run plan stepSummary")
		if err != nil {
			return err
		}
		plannedCount, err := smokeInt(workflowStepSummary["plannedCount"], "native workflow.run planned count")
		if err != nil {
			return err
		}
		plannedTools, err := smokeStringArray(workflowStepSummary["plannedToolsPreview"], "native workflow.run planned tools")
		if err != nil {
			return err
		}
		workflowRecovery, err := smokeObject(workflowSummary["recoverySummary"], "native workflow.run plan recoverySummary")
		if err != nil {
			return err
		}
		workflowStepsRun, err := smokeInt(workflowSummary["stepsRun"], "native workflow.run plan stepsRun")
		if err != nil {
			return err
		}
		if workflowSummary["dryRun"] != true || workflowStepsRun != 0 || plannedCount != 2 ||
			!reflect.DeepEqual(plannedTools, []string{"health", "capabilities.list"}) || workflowRecovery["action"] != "submit-plan" ||
			workflowRecovery["nextInputPath"] != "expectedPlanId" || workflowRecovery["nextInputValue"] != workflowPlanID {
			return fmt.Errorf("unexpected native workflow plan: %#v", workflowSummary)
		}

		workflow, err := callSmokeTool(client, "workflow.run", map[string]any{
			"acknowledgeIntrusive": true, "steps": workflowSteps, "expectedPlanId": workflowPlanID, "reason": "native go smoke",
		}, false)
		if err != nil {
			return err
		}
		if _, exists := workflow["data"]; exists {
			return fmt.Errorf("workflow.run execution summary must omit data")
		}
		executedWorkflowSummary, err := smokeObject(workflow["summary"], "native workflow.run execution summary")
		if err != nil {
			return err
		}
		executedWorkflowEvidence, err := smokeObject(workflow["evidence"], "native workflow.run execution evidence")
		if err != nil {
			return err
		}
		executedStepSummary, err := smokeObject(executedWorkflowSummary["stepSummary"], "native workflow.run execution stepSummary")
		if err != nil {
			return err
		}
		executedExecution, err := smokeObject(executedWorkflowSummary["executionSummary"], "native workflow.run execution executionSummary")
		if err != nil {
			return err
		}
		if err := nativeValidateExecutionCounts(executedWorkflowSummary, executedExecution, executedStepSummary, 2, 0); err != nil {
			return fmt.Errorf("native workflow.run execution: %w", err)
		}
		workflowAuditID, err := smokeString(executedWorkflowEvidence["auditId"], "native workflow.run execution auditId")
		if err != nil {
			return err
		}
		if executedWorkflowSummary["dryRun"] != false {
			return fmt.Errorf("native workflow.run execution dryRun=%v, want false", executedWorkflowSummary["dryRun"])
		}

		result = map[string]any{
			"workflowToolCount":           len(names),
			"automationPlanId":            automationPlanID,
			"automationPreviewPlanId":     previewPlanID,
			"automationVerifyPlanId":      verifyPlanID,
			"automationVerifyAuditId":     verifyAuditID,
			"automationScreenshotPlanId":  screenshotPlanID,
			"automationScreenshotAuditId": screenshotAuditID,
			"workflowPlanId":              workflowPlanID,
			"workflowAuditId":             workflowAuditID,
		}
		return nil
	})
	if err != nil {
		return nil, fmt.Errorf("native workflow smoke: %w", err)
	}
	return result, nil
}

func nativeValidateExecutionCounts(summary map[string]any, execution map[string]any, stepSummary map[string]any, wantRun int, wantFailed int) error {
	stepsRun, err := smokeInt(summary["stepsRun"], "native execution stepsRun")
	if err != nil {
		return err
	}
	executionSteps, err := smokeInt(execution["stepsRun"], "native executionSummary stepsRun")
	if err != nil {
		return err
	}
	runCount, err := smokeInt(stepSummary["runCount"], "native stepSummary runCount")
	if err != nil {
		return err
	}
	failedCount, err := smokeInt(stepSummary["failedCount"], "native stepSummary failedCount")
	if err != nil {
		return err
	}
	if stepsRun != wantRun || executionSteps != wantRun || runCount != wantRun || failedCount != wantFailed || execution["state"] != "completed" {
		return fmt.Errorf("execution counts changed: summary=%#v execution=%#v stepSummary=%#v", summary, execution, stepSummary)
	}
	return nil
}
