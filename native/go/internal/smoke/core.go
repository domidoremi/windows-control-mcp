package smoke

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"strings"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/core"
	"github.com/domidoremi/windows-control-mcp/native-go/internal/devcheck"
)

var coreToolResultRequiredFields = []string{
	"ok",
	"capability",
	"provider",
	"durationMs",
	"traceId",
	"stalenessMs",
	"warnings",
	"outputBudget",
	"evidence",
	"evidenceLevel",
}

var coreToolResultOptionalFields = []string{
	"warningCount",
	"summary",
	"data",
	"error",
}

var coreOutputBudgetFields = []string{
	"evidenceLevel",
	"payloadBytes",
	"estimatedTokens",
	"estimateMethod",
	"dataIncluded",
	"summaryBytes",
	"evidenceBytes",
	"dataBytes",
	"errorBytes",
	"warningBytes",
	"warningCount",
	"requestedMaxTokens",
	"status",
	"recommendedEvidenceLevel",
	"canReduceEvidenceLevel",
	"minimumEvidenceLevelReached",
}

func RunCore(ctx context.Context, root string, smokeExecutable string) ([]map[string]any, error) {
	serverPath, cleanupServer, err := BuildNativeServer(ctx, root)
	if err != nil {
		return nil, err
	}
	defer cleanupServer()

	events := []map[string]any{}
	runtimeToolCount, err := runRuntimeSmoke(ctx, serverPath)
	if err != nil {
		return nil, fmt.Errorf("runtime smoke: %w", err)
	}
	events = append(events, map[string]any{"step": "runtime-smoke-ok", "toolCount": runtimeToolCount})

	stdioToolCount, err := runMCPStdioSmoke(ctx, serverPath)
	if err != nil {
		return nil, fmt.Errorf("MCP stdio smoke: %w", err)
	}
	events = append(events, map[string]any{"step": "mcp-stdio-smoke-ok", "toolCount": stdioToolCount})

	agentToolCount, err := runMCPAgentDecisionSmoke(ctx, serverPath)
	if err != nil {
		return nil, fmt.Errorf("MCP agent decision smoke: %w", err)
	}
	events = append(events, map[string]any{"step": "mcp-agent-decision-smoke-ok", "toolCount": agentToolCount})

	fullAutoToolCount, err := runMCPStdioFullAutoSmoke(ctx, serverPath, smokeExecutable)
	if err != nil {
		return nil, fmt.Errorf("MCP dev-auto stdio smoke: %w", err)
	}
	events = append(events, map[string]any{"step": "mcp-stdio-full-auto-ok", "toolCount": fullAutoToolCount})

	lifecycle, err := devcheck.RunAgentLifecycleSmoke(devcheck.AgentLifecycleSmokeOptions{Root: root})
	if err != nil {
		return nil, fmt.Errorf("agent lifecycle smoke: %w", err)
	}
	events = append(events, map[string]any{"step": "agent-lifecycle-smoke-ok", "pid": lifecycle.PID})
	events = append(events, map[string]any{"step": "smoke-ok"})
	return events, nil
}

func runRuntimeSmoke(ctx context.Context, serverPath string) (int, error) {
	toolCount := 0
	err := withCoreClient(ctx, serverPath, "windows-control-mcp-runtime-smoke", nil, func(client *MCPClient) error {
		tools, err := client.ListTools()
		if err != nil {
			return err
		}
		names, err := coreToolNames(tools)
		if err != nil {
			return err
		}
		if !reflect.DeepEqual(names, core.DefaultToolNames) {
			return fmt.Errorf("default tool list changed: got %v want %v", names, core.DefaultToolNames)
		}
		toolCount = len(names)
		for _, name := range core.HiddenToolNames {
			if coreContainsString(names, name) {
				return fmt.Errorf("hidden tool %s leaked into the default catalog", name)
			}
		}

		hidden, err := callSmokeTool(client, "exec.run", map[string]any{"argv": []string{"whoami"}}, true)
		if err != nil {
			return err
		}
		if err := coreExpectObjectField(hidden, "error", "hidden exec.run", "code", "capability_disabled"); err != nil {
			return err
		}

		health, err := callSmokeTool(client, "health", map[string]any{"evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		healthData, err := smokeObject(health["data"], "health data")
		if err != nil {
			return err
		}
		if healthData["agentAutoStart"] != false || healthData["heavyProvidersStarted"] != false {
			return fmt.Errorf("health started agent or heavy providers: %#v", healthData)
		}

		observe, err := callSmokeTool(client, "observe.start", map[string]any{"ttlMs": 300000, "evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		observeData, err := smokeObject(observe["data"], "observe.start data")
		if err != nil {
			return err
		}
		sessionID, err := smokeString(observeData["sessionId"], "observe.start sessionId")
		if err != nil {
			return err
		}
		snapshot, err := callSmokeTool(client, "observe.snapshot", map[string]any{"sessionId": sessionID, "evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		snapshotData, err := smokeObject(snapshot["data"], "observe.snapshot data")
		if err != nil {
			return err
		}
		if snapshotData["sessionId"] != sessionID {
			return fmt.Errorf("observe.snapshot sessionId=%v, want %s", snapshotData["sessionId"], sessionID)
		}
		if _, err := smokeArray(snapshotData["knownWindows"], "observe.snapshot knownWindows"); err != nil {
			return err
		}
		events, err := callSmokeTool(client, "observe.events", map[string]any{"sessionId": sessionID, "cursor": 0, "evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		eventsData, err := smokeObject(events["data"], "observe.events data")
		if err != nil {
			return err
		}
		if eventsData["sessionId"] != sessionID {
			return fmt.Errorf("observe.events sessionId=%v, want %s", eventsData["sessionId"], sessionID)
		}
		if _, err := smokeInt(eventsData["nextCursor"], "observe.events nextCursor"); err != nil {
			return err
		}
		if _, err := callSmokeTool(client, "observe.stop", map[string]any{"sessionId": sessionID, "evidenceLevel": "debug"}, false); err != nil {
			return err
		}

		point, err := callSmokeTool(client, "target.resolve", corePointResolveArguments(), false)
		if err != nil {
			return err
		}
		pointData, err := smokeObject(point["data"], "target.resolve point data")
		if err != nil {
			return err
		}
		if pointData["actionEligible"] != false {
			return fmt.Errorf("guarded point actionEligible=%v, want false", pointData["actionEligible"])
		}
		targetID, err := smokeString(pointData["targetId"], "target.resolve point targetId")
		if err != nil {
			return err
		}
		click, err := callSmokeTool(client, "action.click", map[string]any{"targetId": targetID, "evidenceLevel": "debug"}, true)
		if err != nil {
			return err
		}
		if err := coreExpectObjectField(click, "error", "action.click point", "code", "intrusive_fallback_required"); err != nil {
			return err
		}

		step, err := callSmokeTool(client, "automation.step", corePreviewStepArguments("debug"), false)
		if err != nil {
			return err
		}
		stepData, err := smokeObject(step["data"], "automation.step preview data")
		if err != nil {
			return err
		}
		resolvedTarget, err := smokeObject(stepData["resolvedTarget"], "automation.step preview resolvedTarget")
		if err != nil {
			return err
		}
		if resolvedTarget["route"] != "guarded-point" {
			return fmt.Errorf("preview route=%v, want guarded-point", resolvedTarget["route"])
		}
		if err := coreExpectStepTools(stepData["stepResults"], []string{"target.resolve", "target.preview"}, "automation.step preview"); err != nil {
			return err
		}
		if err := coreValidatePreviewPolicy(stepData, step["evidence"]); err != nil {
			return err
		}

		plan, err := callSmokeTool(client, "automation.step", coreDryRunStepArguments("debug"), false)
		if err != nil {
			return err
		}
		planData, err := smokeObject(plan["data"], "automation.step dry-run data")
		if err != nil {
			return err
		}
		if planData["dryRun"] != true || planData["planAccepted"] != true || !smokeNonEmptyString(planData["planId"]) {
			return fmt.Errorf("invalid dry-run plan state: %#v", planData)
		}
		if err := coreExpectStepTools(planData["plannedStepResults"], []string{"target.resolve", "action.click", "target.preview"}, "automation.step dry-run plan"); err != nil {
			return err
		}
		stepResults, err := smokeArray(planData["stepResults"], "automation.step dry-run stepResults")
		if err != nil {
			return err
		}
		if len(stepResults) != 0 || coreObjectHasField(plan["evidence"], "auditPath") {
			return fmt.Errorf("dry-run plan executed steps or wrote audit evidence")
		}
		return nil
	})
	return toolCount, err
}

func runMCPStdioSmoke(ctx context.Context, serverPath string) (int, error) {
	toolCount := 0
	err := withCoreClient(ctx, serverPath, "windows-control-mcp-stdio-smoke", nil, func(client *MCPClient) error {
		tools, err := client.ListTools()
		if err != nil {
			return err
		}
		names, err := coreToolNames(tools)
		if err != nil {
			return err
		}
		if !reflect.DeepEqual(names, core.DefaultToolNames) {
			return fmt.Errorf("default tools/list changed: got %v want %v", names, core.DefaultToolNames)
		}
		toolCount = len(names)
		toolsByName := map[string]map[string]any{}
		for _, tool := range tools {
			name, _ := tool["name"].(string)
			toolsByName[name] = tool
			if err := assertToolResultOutputSchema(tool, name); err != nil {
				return err
			}
			inputSchema, err := smokeObject(tool["inputSchema"], name+" inputSchema")
			if err != nil {
				return err
			}
			properties, err := smokeObject(inputSchema["properties"], name+" inputSchema properties")
			if err != nil {
				return err
			}
			evidenceLevel, err := smokeObject(properties["evidenceLevel"], name+" evidenceLevel schema")
			if err != nil {
				return err
			}
			evidenceLevels, err := smokeStringArray(evidenceLevel["enum"], name+" evidenceLevel enum")
			if err != nil || !coreContainsString(evidenceLevels, "summary") {
				return fmt.Errorf("%s evidenceLevel schema must include summary", name)
			}
			maxOutputTokens, err := smokeObject(properties["maxOutputTokens"], name+" maxOutputTokens schema")
			if err != nil {
				return err
			}
			minimum, err := smokeInt(maxOutputTokens["minimum"], name+" maxOutputTokens minimum")
			if err != nil || minimum != 1 {
				return fmt.Errorf("%s maxOutputTokens minimum=%v, want 1", name, maxOutputTokens["minimum"])
			}
			meta, err := smokeObject(tool["_meta"], name+" metadata")
			if err != nil {
				return err
			}
			for _, key := range []string{"windows-control-mcp/capability", "windows-control-mcp/provider", "windows-control-mcp/risk"} {
				if !smokeNonEmptyString(meta[key]) {
					return fmt.Errorf("%s metadata %s must be a non-empty string", name, key)
				}
			}
			if _, ok := meta["windows-control-mcp/defaultVisible"].(bool); !ok {
				return fmt.Errorf("%s defaultVisible metadata must be boolean", name)
			}
		}

		healthTool := toolsByName["health"]
		annotations, err := smokeObject(healthTool["annotations"], "health annotations")
		if err != nil {
			return err
		}
		meta, err := smokeObject(healthTool["_meta"], "health metadata")
		if err != nil {
			return err
		}
		if annotations["readOnlyHint"] != true || annotations["destructiveHint"] != false || annotations["idempotentHint"] != true ||
			meta["windows-control-mcp/capability"] != "core.health" || meta["windows-control-mcp/provider"] != "core" ||
			meta["windows-control-mcp/risk"] != "read" || meta["windows-control-mcp/defaultVisible"] != true {
			return fmt.Errorf("health annotations or metadata changed: annotations=%#v meta=%#v", annotations, meta)
		}

		hidden, err := callSmokeTool(client, "exec.run", map[string]any{"argv": []string{"whoami"}}, true)
		if err != nil {
			return err
		}
		if err := coreExpectObjectField(hidden, "error", "hidden exec.run", "code", "capability_disabled"); err != nil {
			return err
		}

		unknown, err := callSmokeTool(client, "missing.tool", map[string]any{"evidenceLevel": "debug"}, true)
		if err != nil {
			return err
		}
		unknownError, err := smokeObject(unknown["error"], "unknown tool error")
		if err != nil {
			return err
		}
		unknownEvidence, err := smokeObject(unknown["evidence"], "unknown tool evidence")
		if err != nil {
			return err
		}
		if unknownError["code"] != "validation_failed" || unknownError["capability"] != "unknown" || unknownError["recoverable"] != false || unknownEvidence["name"] != "missing.tool" {
			return fmt.Errorf("unexpected unknown-tool failure: error=%#v evidence=%#v", unknownError, unknownEvidence)
		}

		invalid, err := callSmokeTool(client, "target.resolve", map[string]any{"query": map[string]any{"text": "Save"}, "evidenceLevel": "debug"}, true)
		if err != nil {
			return err
		}
		invalidError, err := smokeObject(invalid["error"], "invalid target.resolve error")
		if err != nil {
			return err
		}
		invalidEvidence, err := smokeObject(invalid["evidence"], "invalid target.resolve evidence")
		if err != nil {
			return err
		}
		if invalidError["code"] != "validation_failed" || invalidError["capability"] != "target.resolve" ||
			!smokeNonEmptyString(invalidEvidence["validationReason"]) || invalidEvidence["kind"] != "" ||
			invalidEvidence["nativeStatus"] != "partial-target-resolver" ||
			invalidError["nextAction"] != "Fix the reported input path and retry the tool call." {
			return fmt.Errorf("unexpected argument validation failure: error=%#v evidence=%#v", invalidError, invalidEvidence)
		}

		health, err := callSmokeTool(client, "health", map[string]any{"evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		healthData, err := smokeObject(health["data"], "stdio health data")
		if err != nil {
			return err
		}
		if healthData["agentAutoStart"] != false || health["evidenceLevel"] != "debug" {
			return fmt.Errorf("unexpected stdio health state: %#v", health)
		}

		step, err := callSmokeTool(client, "automation.step", corePreviewStepArguments(""), false)
		if err != nil {
			return err
		}
		if _, exists := step["data"]; exists {
			return fmt.Errorf("summary automation.step preview must omit data")
		}
		stepSummary, err := smokeObject(step["summary"], "summary automation.step preview")
		if err != nil {
			return err
		}
		resolved, err := smokeObject(stepSummary["resolvedTarget"], "summary preview resolvedTarget")
		if err != nil {
			return err
		}
		action, err := smokeObject(stepSummary["actionResult"], "summary preview actionResult")
		if err != nil {
			return err
		}
		if resolved["route"] != "guarded-point" || resolved["actionEligible"] != false || action["route"] != "guarded-point" || action["type"] != "preview" {
			return fmt.Errorf("unexpected summary preview route: resolved=%#v action=%#v", resolved, action)
		}
		if err := coreValidatePreviewPolicy(stepSummary, step["evidence"]); err != nil {
			return err
		}

		plan, err := callSmokeTool(client, "automation.step", coreDryRunStepArguments(""), false)
		if err != nil {
			return err
		}
		if _, exists := plan["data"]; exists {
			return fmt.Errorf("summary automation.step dry-run must omit data")
		}
		planSummary, err := smokeObject(plan["summary"], "summary automation.step dry-run")
		if err != nil {
			return err
		}
		stepSummaryObject, err := smokeObject(planSummary["stepSummary"], "summary dry-run stepSummary")
		if err != nil {
			return err
		}
		plannedPreview, err := smokeStringArray(stepSummaryObject["plannedToolsPreview"], "summary dry-run plannedToolsPreview")
		if err != nil {
			return err
		}
		runPreview, err := smokeStringArray(stepSummaryObject["runToolsPreview"], "summary dry-run runToolsPreview")
		if err != nil {
			return err
		}
		plannedCount, err := smokeInt(planSummary["plannedStepResultsCount"], "summary dry-run plannedStepResultsCount")
		if err != nil {
			return err
		}
		stepCount, err := smokeInt(planSummary["stepResultsCount"], "summary dry-run stepResultsCount")
		if err != nil {
			return err
		}
		runCount, err := smokeInt(stepSummaryObject["runCount"], "summary dry-run runCount")
		if err != nil {
			return err
		}
		if planSummary["dryRun"] != true || planSummary["planAccepted"] != true || !smokeNonEmptyString(planSummary["planId"]) ||
			plannedCount != 3 || stepCount != 0 || runCount != 0 ||
			!reflect.DeepEqual(plannedPreview, []string{"target.resolve", "action.click", "target.preview"}) || len(runPreview) != 0 ||
			coreObjectHasField(plan["evidence"], "auditPath") || coreObjectHasField(step["evidence"], "auditPath") {
			return fmt.Errorf("unexpected summary dry-run plan: %#v", planSummary)
		}
		return nil
	})
	return toolCount, err
}

func runMCPAgentDecisionSmoke(ctx context.Context, serverPath string) (int, error) {
	toolCount := 0
	err := withCoreClient(ctx, serverPath, "windows-control-mcp-agent-decision-smoke", nil, func(client *MCPClient) error {
		tools, err := client.ListTools()
		if err != nil {
			return err
		}
		names, err := coreToolNames(tools)
		if err != nil {
			return err
		}
		toolCount = len(names)
		for _, name := range []string{"health", "capabilities.list", "provider.health"} {
			if !coreContainsString(names, name) {
				return fmt.Errorf("agent discovery must expose %s", name)
			}
		}
		for _, name := range []string{"exec.run", "workflow.run"} {
			if coreContainsString(names, name) {
				return fmt.Errorf("default agent profile must hide %s", name)
			}
		}
		toolsByName := map[string]map[string]any{}
		for _, tool := range tools {
			name, _ := tool["name"].(string)
			toolsByName[name] = tool
		}
		capabilityAnnotations, err := smokeObject(toolsByName["capabilities.list"]["annotations"], "capabilities.list annotations")
		if err != nil {
			return err
		}
		providerMeta, err := smokeObject(toolsByName["provider.health"]["_meta"], "provider.health metadata")
		if err != nil {
			return err
		}
		if capabilityAnnotations["readOnlyHint"] != true || providerMeta["windows-control-mcp/risk"] != "read" {
			return fmt.Errorf("agent discovery metadata changed")
		}

		health, err := callSmokeTool(client, "health", map[string]any{"evidenceLevel": "debug", "maxOutputTokens": 700}, false)
		if err != nil {
			return err
		}
		healthData, err := smokeObject(health["data"], "agent health data")
		if err != nil {
			return err
		}
		if healthData["agentAutoStart"] != false {
			return fmt.Errorf("agent health auto-started the agent")
		}
		if err := coreExpectBudget(health, 700, "agent health"); err != nil {
			return err
		}

		capabilities, err := callSmokeTool(client, "capabilities.list", map[string]any{"includeHidden": true, "evidenceLevel": "summary", "maxOutputTokens": 900}, false)
		if err != nil {
			return err
		}
		if _, exists := capabilities["data"]; exists {
			return fmt.Errorf("summary capabilities.list must omit data")
		}
		if err := coreExpectBudget(capabilities, 900, "agent capabilities"); err != nil {
			return err
		}
		capabilitiesSummary, err := smokeObject(capabilities["summary"], "agent capabilities summary")
		if err != nil {
			return err
		}
		policyManifest, err := smokeObject(capabilitiesSummary["policyManifest"], "agent capabilities policyManifest")
		if err != nil {
			return err
		}
		hiddenCount, err := smokeInt(policyManifest["hiddenToolCount"], "agent capabilities hiddenToolCount")
		if err != nil {
			return err
		}
		hiddenPreview, err := smokeStringArray(policyManifest["hiddenToolsPreview"], "agent capabilities hiddenToolsPreview")
		if err != nil {
			return err
		}
		if policyManifest["hiddenToolScope"] != "profile-gateable-hidden-tools" || hiddenCount != len(core.HiddenToolNames) || !coreContainsString(hiddenPreview, "exec.run") {
			return fmt.Errorf("unexpected agent capability policy manifest: %#v", policyManifest)
		}

		unknown, err := callSmokeTool(client, "missing.tool", map[string]any{"evidenceLevel": "summary", "maxOutputTokens": 300}, true)
		if err != nil {
			return err
		}
		unknownError, err := smokeObject(unknown["error"], "agent unknown tool error")
		if err != nil {
			return err
		}
		if unknownError["code"] != "validation_failed" || unknownError["nextAction"] != "Use capabilities.list or tools/list to inspect supported tools." {
			return fmt.Errorf("unexpected agent unknown-tool recovery: %#v", unknownError)
		}
		if err := coreExpectBudget(unknown, 300, "agent unknown tool"); err != nil {
			return err
		}

		gated, err := callSmokeTool(client, "exec.run", map[string]any{"argv": []string{"whoami"}, "evidenceLevel": "summary", "maxOutputTokens": 800}, true)
		if err != nil {
			return err
		}
		gatedError, err := smokeObject(gated["error"], "agent gated tool error")
		if err != nil {
			return err
		}
		gatedEvidence, err := smokeObject(gated["evidence"], "agent gated tool evidence")
		if err != nil {
			return err
		}
		recovery, err := smokeObject(gatedEvidence["recoverySummary"], "agent gated recoverySummary")
		if err != nil {
			return err
		}
		profilePreview, err := smokeStringArray(recovery["profileGateProfilesPreview"], "agent gated profile preview")
		if err != nil {
			return err
		}
		if gatedError["code"] != "capability_disabled" || recovery["action"] != "refresh-plan" || recovery["nextTool"] != "same-tool" ||
			recovery["nextEvidenceLevel"] != "summary" || recovery["nextInputPath"] != "env.WINDOWS_CONTROL_MCP_ENABLE_EXEC" ||
			recovery["nextInputFeasible"] != false || !coreContainsString(profilePreview, "dev-auto") {
			return fmt.Errorf("unexpected gated-tool recovery: %#v", recovery)
		}

		provider, err := callSmokeTool(client, "provider.health", map[string]any{"providers": []string{"core"}, "evidenceLevel": "summary", "maxOutputTokens": 900}, false)
		if err != nil {
			return err
		}
		providerSummary, err := smokeObject(provider["summary"], "agent provider summary")
		if err != nil {
			return err
		}
		providerEvidence, err := smokeObject(provider["evidence"], "agent provider evidence")
		if err != nil {
			return err
		}
		requestedCount, err := smokeInt(providerSummary["requestedProviderCount"], "agent provider requestedProviderCount")
		if err != nil {
			return err
		}
		requestedPreview, err := smokeStringArray(providerEvidence["requestedPreview"], "agent provider requestedPreview")
		if err != nil {
			return err
		}
		if provider["capability"] != "provider.health" || requestedCount != 1 || !reflect.DeepEqual(requestedPreview, []string{"core"}) {
			return fmt.Errorf("unexpected agent provider diagnostics: %#v", provider)
		}

		stepArguments := coreAgentStepArguments()
		plannedArguments := coreCopyMap(stepArguments)
		plannedArguments["dryRun"] = true
		plannedArguments["evidenceLevel"] = "summary"
		plannedArguments["maxOutputTokens"] = 900
		planned, err := callSmokeTool(client, "automation.step", plannedArguments, false)
		if err != nil {
			return err
		}
		if _, exists := planned["data"]; exists {
			return fmt.Errorf("agent plan-first summary must omit data")
		}
		plannedSummary, err := smokeObject(planned["summary"], "agent plan-first summary")
		if err != nil {
			return err
		}
		plannedRecovery, err := smokeObject(plannedSummary["recoverySummary"], "agent plan-first recoverySummary")
		if err != nil {
			return err
		}
		expectedPlanID, err := smokeString(plannedRecovery["nextInputValue"], "agent plan-first expectedPlanId")
		if err != nil {
			return err
		}
		if plannedSummary["dryRun"] != true || plannedRecovery["action"] != "submit-plan" || plannedRecovery["nextTool"] != "automation.step" ||
			plannedRecovery["nextInputPath"] != "expectedPlanId" || plannedRecovery["nextInputFeasible"] != true {
			return fmt.Errorf("unexpected plan-first recovery: %#v", plannedRecovery)
		}

		acceptedArguments := coreCopyMap(stepArguments)
		acceptedArguments["expectedPlanId"] = expectedPlanID
		acceptedArguments["idempotencyKey"] = "agent-decision-preview"
		acceptedArguments["evidenceLevel"] = "summary"
		acceptedArguments["maxOutputTokens"] = 900
		accepted, err := callSmokeTool(client, "automation.step", acceptedArguments, false)
		if err != nil {
			return err
		}
		acceptedSummary, err := smokeObject(accepted["summary"], "agent accepted plan summary")
		if err != nil {
			return err
		}
		acceptedEvidence, err := smokeObject(accepted["evidence"], "agent accepted plan evidence")
		if err != nil {
			return err
		}
		acceptedRecovery, err := smokeObject(acceptedSummary["recoverySummary"], "agent accepted recoverySummary")
		if err != nil {
			return err
		}
		acceptedStepSummary, err := smokeObject(acceptedSummary["stepSummary"], "agent accepted stepSummary")
		if err != nil {
			return err
		}
		runCount, err := smokeInt(acceptedStepSummary["runCount"], "agent accepted runCount")
		if err != nil {
			return err
		}
		runTools, err := smokeStringArray(acceptedStepSummary["runToolsPreview"], "agent accepted runToolsPreview")
		if err != nil {
			return err
		}
		if acceptedSummary["planAccepted"] != true || acceptedEvidence["expectedPlanId"] != expectedPlanID ||
			acceptedEvidence["idempotencyKey"] != "agent-decision-preview" || acceptedRecovery["action"] != "none" ||
			runCount != 2 || !reflect.DeepEqual(runTools, []string{"target.resolve", "target.preview"}) {
			return fmt.Errorf("unexpected accepted agent plan: summary=%#v evidence=%#v", acceptedSummary, acceptedEvidence)
		}
		return nil
	})
	return toolCount, err
}

func runMCPStdioFullAutoSmoke(ctx context.Context, serverPath string, smokeExecutable string) (int, error) {
	toolCount := 0
	err := withCoreClient(ctx, serverPath, "windows-control-mcp-full-auto-smoke", map[string]string{
		"WINDOWS_CONTROL_MCP_PROFILE": "dev-auto",
	}, func(client *MCPClient) error {
		tools, err := client.ListTools()
		if err != nil {
			return err
		}
		names, err := coreToolNames(tools)
		if err != nil {
			return err
		}
		toolCount = len(names)
		if len(names) != len(core.DefaultToolNames)+len(core.HiddenToolNames) {
			return fmt.Errorf("dev-auto tool count=%d, want %d", len(names), len(core.DefaultToolNames)+len(core.HiddenToolNames))
		}
		toolsByName := map[string]map[string]any{}
		for _, tool := range tools {
			name, _ := tool["name"].(string)
			toolsByName[name] = tool
		}
		for _, name := range core.HiddenToolNames {
			if !coreContainsString(names, name) {
				return fmt.Errorf("%s must be visible in dev-auto MCP stdio", name)
			}
		}
		execTool := toolsByName["exec.run"]
		if err := assertToolResultOutputSchema(execTool, "exec.run"); err != nil {
			return err
		}
		annotations, err := smokeObject(execTool["annotations"], "exec.run annotations")
		if err != nil {
			return err
		}
		meta, err := smokeObject(execTool["_meta"], "exec.run metadata")
		if err != nil {
			return err
		}
		if annotations["destructiveHint"] != true || meta["windows-control-mcp/capability"] != "exec.run" ||
			meta["windows-control-mcp/provider"] != "exec" || meta["windows-control-mcp/risk"] != "exec" ||
			meta["windows-control-mcp/defaultVisible"] != false || meta["windows-control-mcp/enableEnv"] != "WINDOWS_CONTROL_MCP_ENABLE_EXEC" {
			return fmt.Errorf("exec.run annotations or metadata changed: annotations=%#v meta=%#v", annotations, meta)
		}

		execPayload, err := callSmokeTool(client, "exec.run", map[string]any{
			"argv":          []string{smokeExecutable, "echo", "mcp-full-auto"},
			"evidenceLevel": "debug",
		}, false)
		if err != nil {
			return err
		}
		evidence, err := smokeObject(execPayload["evidence"], "dev-auto exec.run evidence")
		if err != nil {
			return err
		}
		data, err := smokeObject(execPayload["data"], "dev-auto exec.run data")
		if err != nil {
			return err
		}
		execution, err := smokeObject(data["execution"], "dev-auto exec.run execution")
		if err != nil {
			return err
		}
		stdout, _ := execution["stdout"].(string)
		if evidence["trustedFullAuto"] != true || strings.TrimSpace(stdout) != "mcp-full-auto" {
			return fmt.Errorf("unexpected dev-auto exec result: evidence=%#v execution=%#v", evidence, execution)
		}
		return nil
	})
	return toolCount, err
}

func withCoreClient(ctx context.Context, serverPath string, name string, overrides map[string]string, run func(*MCPClient) error) error {
	runtimeDir, err := os.MkdirTemp("", "wcm-core-smoke-")
	if err != nil {
		return fmt.Errorf("create core smoke runtime directory: %w", err)
	}
	defer os.RemoveAll(runtimeDir)

	env := map[string]string{
		"WINDOWS_CONTROL_MCP_FULL_AUTO":         "0",
		"WINDOWS_CONTROL_MCP_PROFILE":           "",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":       runtimeDir,
		"WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO": "0",
	}
	for _, tool := range core.ToolCatalog {
		if tool.EnableEnv != "" {
			env[tool.EnableEnv] = "0"
		}
	}
	for key, value := range overrides {
		env[key] = value
	}
	client, err := StartMCPClient(ctx, serverPath, filepath.Dir(serverPath), mergedProcessEnv(env), name)
	if err != nil {
		return err
	}
	runErr := run(client)
	closeErr := client.Close()
	if runErr != nil {
		return runErr
	}
	return closeErr
}

func assertToolResultOutputSchema(tool map[string]any, label string) error {
	outputSchema, err := smokeObject(tool["outputSchema"], label+" outputSchema")
	if err != nil {
		return err
	}
	if outputSchema["type"] != "object" {
		return fmt.Errorf("%s outputSchema type=%v, want object", label, outputSchema["type"])
	}
	properties, err := smokeObject(outputSchema["properties"], label+" outputSchema properties")
	if err != nil {
		return err
	}
	required, err := smokeStringArray(outputSchema["required"], label+" outputSchema required")
	if err != nil {
		return err
	}
	for _, field := range coreToolResultRequiredFields {
		if !coreContainsString(required, field) {
			return fmt.Errorf("%s outputSchema must require %s", label, field)
		}
		if _, err := smokeObject(properties[field], label+" outputSchema "+field); err != nil {
			return err
		}
	}
	for _, field := range coreToolResultOptionalFields {
		if coreContainsString(required, field) {
			return fmt.Errorf("%s outputSchema must not require %s", label, field)
		}
		if _, err := smokeObject(properties[field], label+" outputSchema "+field); err != nil {
			return err
		}
	}

	outputBudget, err := smokeObject(properties["outputBudget"], label+" outputBudget schema")
	if err != nil {
		return err
	}
	outputBudgetProperties, err := smokeObject(outputBudget["properties"], label+" outputBudget properties")
	if err != nil {
		return err
	}
	outputBudgetRequired, err := smokeStringArray(outputBudget["required"], label+" outputBudget required")
	if err != nil {
		return err
	}
	for _, field := range coreOutputBudgetFields {
		if _, err := smokeObject(outputBudgetProperties[field], label+" outputBudget "+field); err != nil {
			return err
		}
		if field != "requestedMaxTokens" && !coreContainsString(outputBudgetRequired, field) {
			return fmt.Errorf("%s outputBudget must require %s", label, field)
		}
	}

	errorSchema, err := smokeObject(properties["error"], label+" error schema")
	if err != nil {
		return err
	}
	errorProperties, err := smokeObject(errorSchema["properties"], label+" error properties")
	if err != nil {
		return err
	}
	codeSchema, err := smokeObject(errorProperties["code"], label+" error code schema")
	if err != nil {
		return err
	}
	errorCodes, err := smokeStringArray(codeSchema["enum"], label+" error code enum")
	if err != nil {
		return err
	}
	errorRequired, err := smokeStringArray(errorSchema["required"], label+" error required")
	if err != nil {
		return err
	}
	if !reflect.DeepEqual(errorCodes, core.ToolErrorCodes) || !reflect.DeepEqual(errorRequired, []string{"code", "recoverable"}) {
		return fmt.Errorf("%s error schema changed: codes=%v required=%v", label, errorCodes, errorRequired)
	}
	return nil
}

func corePointResolveArguments() map[string]any {
	return map[string]any{
		"kind":          "point",
		"query":         map[string]any{"x": 4, "y": 5},
		"guardBounds":   map[string]any{"left": 0, "top": 0, "width": 10, "height": 10},
		"evidenceLevel": "debug",
	}
}

func corePreviewStepArguments(evidenceLevel string) map[string]any {
	arguments := map[string]any{
		"resolve": map[string]any{
			"kind":        "point",
			"query":       map[string]any{"x": 4, "y": 5},
			"guardBounds": map[string]any{"left": 0, "top": 0, "width": 10, "height": 10},
		},
		"action": map[string]any{"type": "preview"},
	}
	if evidenceLevel != "" {
		arguments["evidenceLevel"] = evidenceLevel
	}
	return arguments
}

func coreDryRunStepArguments(evidenceLevel string) map[string]any {
	arguments := map[string]any{
		"dryRun": true,
		"resolve": map[string]any{
			"kind":        "point",
			"query":       map[string]any{"x": 4, "y": 5},
			"guardBounds": map[string]any{"left": 0, "top": 0, "width": 10, "height": 10},
		},
		"action": map[string]any{"type": "click"},
		"verify": map[string]any{"preview": true},
		"budget": map[string]any{"maxSteps": 3, "maxScreenshots": 0},
	}
	if evidenceLevel != "" {
		arguments["evidenceLevel"] = evidenceLevel
	}
	return arguments
}

func coreAgentStepArguments() map[string]any {
	return map[string]any{
		"goal":   "agent integration plan gate",
		"reason": "agent decision dry run",
		"resolve": map[string]any{
			"kind":        "point",
			"query":       map[string]any{"x": 4, "y": 5},
			"guardBounds": map[string]any{"left": 0, "top": 0, "width": 10, "height": 10},
		},
		"action": map[string]any{"type": "preview"},
		"budget": map[string]any{"maxSteps": 2, "maxScreenshots": 0},
	}
}

func coreValidatePreviewPolicy(data map[string]any, evidence any) error {
	budget, err := smokeObject(data["budget"], "automation.step preview budget")
	if err != nil {
		return err
	}
	policy, err := smokeObject(data["policyClassification"], "automation.step preview policyClassification")
	if err != nil {
		return err
	}
	plannedSteps, err := smokeInt(budget["plannedSteps"], "automation.step preview plannedSteps")
	if err != nil {
		return err
	}
	plannedScreenshots, err := smokeInt(budget["plannedScreenshots"], "automation.step preview plannedScreenshots")
	if err != nil {
		return err
	}
	if data["auditRequired"] != false || plannedSteps != 2 || plannedScreenshots != 0 || policy["level"] != "observe-only" || coreObjectHasField(evidence, "auditPath") {
		return fmt.Errorf("unexpected automation.step preview policy: %#v", data)
	}
	return nil
}

func coreExpectStepTools(value any, want []string, label string) error {
	steps, err := smokeArray(value, label+" stepResults")
	if err != nil {
		return err
	}
	tools := make([]string, 0, len(steps))
	for index, item := range steps {
		step, err := smokeObject(item, fmt.Sprintf("%s stepResults[%d]", label, index))
		if err != nil {
			return err
		}
		tool, err := smokeString(step["tool"], fmt.Sprintf("%s stepResults[%d].tool", label, index))
		if err != nil {
			return err
		}
		tools = append(tools, tool)
	}
	if !reflect.DeepEqual(tools, want) {
		return fmt.Errorf("%s tools=%v, want %v", label, tools, want)
	}
	return nil
}

func coreToolNames(tools []map[string]any) ([]string, error) {
	names := make([]string, 0, len(tools))
	for index, tool := range tools {
		name, err := smokeString(tool["name"], fmt.Sprintf("tools[%d].name", index))
		if err != nil {
			return nil, err
		}
		names = append(names, name)
	}
	return names, nil
}

func coreExpectObjectField(payload map[string]any, objectField string, label string, field string, want any) error {
	object, err := smokeObject(payload[objectField], label+" "+objectField)
	if err != nil {
		return err
	}
	if !reflect.DeepEqual(object[field], want) {
		return fmt.Errorf("%s %s=%v, want %v", label, field, object[field], want)
	}
	return nil
}

func coreExpectBudget(payload map[string]any, want int, label string) error {
	budget, err := smokeObject(payload["outputBudget"], label+" outputBudget")
	if err != nil {
		return err
	}
	actual, err := smokeInt(budget["requestedMaxTokens"], label+" requestedMaxTokens")
	if err != nil {
		return err
	}
	if actual != want {
		return fmt.Errorf("%s requestedMaxTokens=%d, want %d", label, actual, want)
	}
	return nil
}

func coreObjectHasField(value any, field string) bool {
	object, ok := value.(map[string]any)
	if !ok {
		return false
	}
	_, exists := object[field]
	return exists
}

func coreContainsString(values []string, target string) bool {
	for _, value := range values {
		if value == target {
			return true
		}
	}
	return false
}

func coreCopyMap(source map[string]any) map[string]any {
	next := make(map[string]any, len(source))
	for key, value := range source {
		next[key] = value
	}
	return next
}
