package smoke

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"reflect"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/core"
)

func RunNativeGo(ctx context.Context, root string, smokeExecutable string) (map[string]any, error) {
	runtimeDir, err := os.MkdirTemp("", "wcm-native-go-")
	if err != nil {
		return nil, fmt.Errorf("create native Go smoke runtime directory: %w", err)
	}
	defer os.RemoveAll(runtimeDir)

	serverPath, cleanupServer, err := BuildNativeServer(ctx, root)
	if err != nil {
		return nil, err
	}
	defer cleanupServer()

	result := map[string]any{
		"step":       "native-go-smoke-ok",
		"runtimeDir": runtimeDir,
	}
	stages := []func() (map[string]any, error){
		func() (map[string]any, error) {
			return runNativeDefaultSmoke(ctx, serverPath, runtimeDir)
		},
		func() (map[string]any, error) {
			return runNativeAuditSmoke(ctx, serverPath, runtimeDir, smokeExecutable)
		},
		func() (map[string]any, error) {
			return runNativeHiddenBoundarySmoke(ctx, serverPath, runtimeDir)
		},
		func() (map[string]any, error) {
			return runNativeWorkflowSmoke(ctx, serverPath, runtimeDir)
		},
	}
	for _, stage := range stages {
		stageResult, err := stage()
		if err != nil {
			return nil, err
		}
		for key, value := range stageResult {
			result[key] = value
		}
	}
	return result, nil
}

func runNativeDefaultSmoke(ctx context.Context, serverPath string, runtimeDir string) (map[string]any, error) {
	result := map[string]any{}
	err := withNativeGoClient(ctx, serverPath, runtimeDir, "windows-control-mcp-native-default-smoke", nil, func(client *MCPClient) error {
		tools, err := client.ListTools()
		if err != nil {
			return err
		}
		names, err := coreToolNames(tools)
		if err != nil {
			return err
		}
		if !reflect.DeepEqual(names, core.DefaultToolNames) {
			return fmt.Errorf("native default tools/list=%v, want %v", names, core.DefaultToolNames)
		}
		toolsByName := map[string]map[string]any{}
		for _, tool := range tools {
			name, _ := tool["name"].(string)
			toolsByName[name] = tool
			if err := assertToolResultOutputSchema(tool, name); err != nil {
				return err
			}
			if err := assertNativeToolAnnotations(tool, name); err != nil {
				return err
			}
			meta, err := smokeObject(tool["_meta"], name+" metadata")
			if err != nil {
				return err
			}
			for _, field := range []string{"windows-control-mcp/capability", "windows-control-mcp/provider"} {
				if !smokeNonEmptyString(meta[field]) {
					return fmt.Errorf("%s metadata %s must be a non-empty string", name, field)
				}
			}
			if _, ok := meta["windows-control-mcp/defaultVisible"].(bool); !ok {
				return fmt.Errorf("%s defaultVisible metadata must be boolean", name)
			}
			if err := assertNativeInputResponseControls(tool, name); err != nil {
				return err
			}
		}
		for name, provider := range map[string]string{
			"health":        "core",
			"window.list":   "windows-go",
			"window.active": "windows-go",
			"clipboard.get": "windows-go",
		} {
			meta, err := smokeObject(toolsByName[name]["_meta"], name+" metadata")
			if err != nil {
				return err
			}
			if meta["windows-control-mcp/provider"] != provider {
				return fmt.Errorf("%s provider metadata=%v, want %s", name, meta["windows-control-mcp/provider"], provider)
			}
		}
		for _, name := range []string{"workflow.run", "audit.query"} {
			if _, visible := toolsByName[name]; visible {
				return fmt.Errorf("%s must be hidden by default", name)
			}
		}

		for _, hidden := range []struct {
			name      string
			arguments map[string]any
		}{
			{name: "exec.run", arguments: map[string]any{"argv": []string{"whoami"}}},
			{
				name: "workflow.run",
				arguments: map[string]any{
					"dryRun": true,
					"steps":  []any{map[string]any{"tool": "health", "arguments": map[string]any{}}},
				},
			},
			{name: "admin.request", arguments: map[string]any{"action": "inspect service state", "reason": "native go smoke"}},
			{name: "clipboard.set", arguments: map[string]any{"text": "native go smoke"}},
		} {
			payload, err := callSmokeTool(client, hidden.name, hidden.arguments, true)
			if err != nil {
				return err
			}
			if err := coreExpectObjectField(payload, "error", hidden.name+" hidden", "code", "capability_disabled"); err != nil {
				return err
			}
		}
		hiddenAudit, err := callSmokeTool(client, "audit.query", map[string]any{}, true)
		if err != nil {
			return err
		}
		if err := coreExpectObjectField(hiddenAudit, "error", "audit.query hidden", "code", "capability_disabled"); err != nil {
			return err
		}
		hiddenAuditEvidence, err := smokeObject(hiddenAudit["evidence"], "audit.query hidden evidence")
		if err != nil {
			return err
		}
		if hiddenAuditEvidence["explicitEnvOnly"] != true || hiddenAuditEvidence["profileGateable"] != false {
			return fmt.Errorf("audit.query hidden boundary changed: %#v", hiddenAuditEvidence)
		}

		health, err := callSmokeTool(client, "health", map[string]any{"evidenceLevel": "debug", "maxOutputTokens": 1}, false)
		if err != nil {
			return err
		}
		healthData, err := smokeObject(health["data"], "native health data")
		if err != nil {
			return err
		}
		healthBudget, err := smokeObject(health["outputBudget"], "native health outputBudget")
		if err != nil {
			return err
		}
		if healthData["nativeRuntime"] != "go" || healthBudget["status"] != "over-budget" || healthBudget["recommendedEvidenceLevel"] != "standard" {
			return fmt.Errorf("unexpected native health result: data=%#v outputBudget=%#v", healthData, healthBudget)
		}

		capabilities, err := callSmokeTool(client, "capabilities.list", map[string]any{"evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		capabilitiesData, err := smokeObject(capabilities["data"], "native capabilities data")
		if err != nil {
			return err
		}
		defaultTools, err := smokeStringArray(capabilitiesData["defaultTools"], "native capabilities defaultTools")
		if err != nil {
			return err
		}
		visibleTools, err := smokeStringArray(capabilitiesData["tools"], "native capabilities tools")
		if err != nil {
			return err
		}
		if !reflect.DeepEqual(defaultTools, core.DefaultToolNames) || !reflect.DeepEqual(visibleTools, core.DefaultToolNames) {
			return fmt.Errorf("native capabilities default or visible tools changed")
		}

		observeStart, err := callSmokeTool(client, "observe.start", map[string]any{
			"ttlMs":                300000,
			"includeWindowSummary": false,
			"evidenceLevel":        "debug",
		}, false)
		if err != nil {
			return err
		}
		observeStartData, err := smokeObject(observeStart["data"], "native observe.start data")
		if err != nil {
			return err
		}
		sessionID, err := smokeString(observeStartData["sessionId"], "native observe.start sessionId")
		if err != nil {
			return err
		}
		observeBudget, err := smokeObject(observeStartData["budget"], "native observe.start budget")
		if err != nil {
			return err
		}
		if observeStartData["providerState"] != "lightweight" || !nativeZeroBudget(observeBudget) {
			return fmt.Errorf("observe.start started a heavy provider: %#v", observeStartData)
		}

		observeSnapshot, err := callSmokeTool(client, "observe.snapshot", map[string]any{"sessionId": sessionID, "evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		observeSnapshotData, err := smokeObject(observeSnapshot["data"], "native observe.snapshot data")
		if err != nil {
			return err
		}
		if observeSnapshotData["sessionId"] != sessionID {
			return fmt.Errorf("observe.snapshot sessionId=%v, want %s", observeSnapshotData["sessionId"], sessionID)
		}
		if _, err := smokeArray(observeSnapshotData["knownWindows"], "native observe.snapshot knownWindows"); err != nil {
			return err
		}
		budgetUsage, err := smokeObject(observeSnapshotData["budgetUsage"], "native observe.snapshot budgetUsage")
		if err != nil {
			return err
		}
		if screenshots, err := smokeInt(budgetUsage["screenshotsStarted"], "native observe.snapshot screenshotsStarted"); err != nil || screenshots != 0 {
			return fmt.Errorf("observe.snapshot screenshotsStarted=%v, want 0", budgetUsage["screenshotsStarted"])
		}

		observeEvents, err := callSmokeTool(client, "observe.events", map[string]any{"sessionId": sessionID, "cursor": 0, "limit": 100, "evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		observeEventsData, err := smokeObject(observeEvents["data"], "native observe.events data")
		if err != nil {
			return err
		}
		nextCursor, err := smokeInt(observeEventsData["nextCursor"], "native observe.events nextCursor")
		if err != nil {
			return err
		}
		if observeEventsData["sessionId"] != sessionID || nextCursor != 0 || observeEventsData["bounded"] != true {
			return fmt.Errorf("unexpected observe.events state: %#v", observeEventsData)
		}

		observeStop, err := callSmokeTool(client, "observe.stop", map[string]any{"sessionId": sessionID, "evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		observeStopData, err := smokeObject(observeStop["data"], "native observe.stop data")
		if err != nil {
			return err
		}
		if observeStopData["stopped"] != true {
			return fmt.Errorf("observe.stop stopped=%v, want true", observeStopData["stopped"])
		}

		providerHealth, err := callSmokeTool(client, "provider.health", map[string]any{"providers": []string{"windows-host"}, "evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		providerHealthData, err := smokeObject(providerHealth["data"], "native provider.health data")
		if err != nil {
			return err
		}
		providers, err := smokeArray(providerHealthData["providers"], "native provider.health providers")
		if err != nil {
			return err
		}
		windowsHost, err := nativeFindObject(providers, "provider", "windows-host", "native provider.health windows-host")
		if err != nil {
			return err
		}
		windowsHostEvidence, err := smokeObject(windowsHost["evidence"], "native provider.health windows-host evidence")
		if err != nil {
			return err
		}
		if windowsHostEvidence["hostTransport"] != "in-process" || windowsHostEvidence["nativeRuntime"] != "go" {
			return fmt.Errorf("windows-host is not using the Go in-process route: %#v", windowsHostEvidence)
		}

		windows, err := callSmokeTool(client, "window.list", map[string]any{"limit": 5, "evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		windowsData, err := smokeObject(windows["data"], "native window.list data")
		if err != nil {
			return err
		}
		windowsEvidence, err := smokeObject(windows["evidence"], "native window.list evidence")
		if err != nil {
			return err
		}
		windowItems, err := smokeArray(windowsData["windows"], "native window.list windows")
		if err != nil {
			return err
		}
		limitedTo, err := smokeInt(windowsData["limitedTo"], "native window.list limitedTo")
		if err != nil {
			return err
		}
		if limitedTo != 5 || !nativeWindowsGoEvidence(windowsEvidence) {
			return fmt.Errorf("unexpected native window.list result: data=%#v evidence=%#v", windowsData, windowsEvidence)
		}

		active, err := callSmokeTool(client, "window.active", map[string]any{"evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		activeData, err := smokeObject(active["data"], "native window.active data")
		if err != nil {
			return err
		}
		activeEvidence, err := smokeObject(active["evidence"], "native window.active evidence")
		if err != nil {
			return err
		}
		activeWindow, err := smokeObject(activeData["active"], "native window.active active")
		if err != nil {
			return err
		}
		activeHandleHash, err := smokeString(activeWindow["handleHash"], "native window.active handleHash")
		if err != nil {
			return err
		}
		if !nativeWindowsGoEvidence(activeEvidence) {
			return fmt.Errorf("unexpected native window.active evidence: %#v", activeEvidence)
		}

		screenshot, err := callSmokeTool(client, "screenshot.capture", map[string]any{"windowHandleHash": activeHandleHash, "evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		screenshotData, err := smokeObject(screenshot["data"], "native screenshot.capture data")
		if err != nil {
			return err
		}
		screenshotEvidence, err := smokeObject(screenshot["evidence"], "native screenshot.capture evidence")
		if err != nil {
			return err
		}
		artifactRef, err := smokeString(screenshotData["artifactRef"], "native screenshot.capture artifactRef")
		if err != nil {
			return err
		}
		artifactPath, err := smokeString(screenshotData["artifactPath"], "native screenshot.capture artifactPath")
		if err != nil {
			return err
		}
		artifact, err := os.Stat(artifactPath)
		if err != nil {
			return fmt.Errorf("stat native screenshot artifact: %w", err)
		}
		if artifact.Size() <= 0 || len(artifactRef) < len("wcm-artifact://screenshot_") || artifactRef[:len("wcm-artifact://screenshot_")] != "wcm-artifact://screenshot_" ||
			screenshotData["captureReliable"] != false || screenshotData["fallbackRequired"] != true || !nativeWindowsGoEvidence(screenshotEvidence) {
			return fmt.Errorf("unexpected native screenshot result: data=%#v evidence=%#v", screenshotData, screenshotEvidence)
		}

		uiaMissingSelector, err := callSmokeTool(client, "target.resolve", map[string]any{
			"kind": "uia", "query": map[string]any{"windowHandleHash": activeHandleHash}, "evidenceLevel": "debug",
		}, true)
		if err != nil {
			return err
		}
		if err := nativeValidateWindowsFailure(uiaMissingSelector, "validation_failed", "target.resolve UIA missing selector"); err != nil {
			return err
		}

		uiaMissingTarget, err := callSmokeTool(client, "target.resolve", map[string]any{
			"kind": "uia", "query": map[string]any{"name": "windows-control-mcp-missing-uia-target"}, "timeoutMs": 50, "evidenceLevel": "debug",
		}, true)
		if err != nil {
			return err
		}
		if err := nativeValidateWindowsFailure(uiaMissingTarget, "target_not_found", "target.resolve UIA missing target"); err != nil {
			return err
		}

		clipboard, err := callSmokeTool(client, "clipboard.get", map[string]any{"maxChars": 128, "evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		clipboardData, err := smokeObject(clipboard["data"], "native clipboard.get data")
		if err != nil {
			return err
		}
		clipboardValue, err := smokeObject(clipboardData["clipboard"], "native clipboard.get clipboard")
		if err != nil {
			return err
		}
		clipboardEvidence, err := smokeObject(clipboard["evidence"], "native clipboard.get evidence")
		if err != nil {
			return err
		}
		if clipboardValue["type"] != "text" || coreObjectHasField(clipboardValue, "text") || !nativeWindowsGoEvidence(clipboardEvidence) ||
			clipboardEvidence["textLogged"] != false || clipboardEvidence["includeText"] != false {
			return fmt.Errorf("unexpected native clipboard result: data=%#v evidence=%#v", clipboardData, clipboardEvidence)
		}

		target, err := callSmokeTool(client, "target.resolve", corePointResolveArguments(), false)
		if err != nil {
			return err
		}
		targetData, err := smokeObject(target["data"], "native target.resolve point data")
		if err != nil {
			return err
		}
		targetEvidence, err := smokeObject(target["evidence"], "native target.resolve point evidence")
		if err != nil {
			return err
		}
		targetID, err := smokeString(targetData["targetId"], "native target.resolve point targetId")
		if err != nil {
			return err
		}
		if targetData["route"] != "guarded-point" || targetData["actionEligible"] != false || targetEvidence["provider"] != "point-guard" {
			return fmt.Errorf("unexpected guarded point result: data=%#v evidence=%#v", targetData, targetEvidence)
		}

		preview, err := callSmokeTool(client, "target.preview", map[string]any{"targetId": targetID, "evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		previewData, err := smokeObject(preview["data"], "native target.preview point data")
		if err != nil {
			return err
		}
		providerEvidence, err := smokeObject(previewData["providerEvidence"], "native target.preview point providerEvidence")
		if err != nil {
			return err
		}
		if previewData["targetId"] != targetID || providerEvidence["previewOnly"] != true || providerEvidence["captureReliable"] != false {
			return fmt.Errorf("unexpected guarded point preview: %#v", previewData)
		}

		click, err := callSmokeTool(client, "action.click", map[string]any{"targetId": targetID, "evidenceLevel": "debug"}, true)
		if err != nil {
			return err
		}
		clickError, err := smokeObject(click["error"], "native action.click point error")
		if err != nil {
			return err
		}
		clickEvidence, err := smokeObject(click["evidence"], "native action.click point evidence")
		if err != nil {
			return err
		}
		if clickError["code"] != "intrusive_fallback_required" || clickEvidence["pointerMoved"] != false {
			return fmt.Errorf("unexpected guarded point click failure: error=%#v evidence=%#v", clickError, clickEvidence)
		}

		staleClick, err := callSmokeTool(client, "action.click", map[string]any{"targetId": "uia:missing-native-go-smoke-target", "evidenceLevel": "debug"}, true)
		if err != nil {
			return err
		}
		if err := nativeValidateWindowsFailure(staleClick, "stale_target", "action.click stale UIA"); err != nil {
			return err
		}
		staleScroll, err := callSmokeTool(client, "action.scroll", map[string]any{
			"targetId": "uia:missing-native-go-smoke-target", "direction": "down", "evidenceLevel": "debug",
		}, true)
		if err != nil {
			return err
		}
		if err := nativeValidateWindowsFailure(staleScroll, "stale_target", "action.scroll stale UIA"); err != nil {
			return err
		}
		scroll, err := callSmokeTool(client, "action.scroll", map[string]any{"targetId": targetID, "direction": "down", "evidenceLevel": "debug"}, true)
		if err != nil {
			return err
		}
		scrollError, err := smokeObject(scroll["error"], "native action.scroll point error")
		if err != nil {
			return err
		}
		scrollEvidence, err := smokeObject(scroll["evidence"], "native action.scroll point evidence")
		if err != nil {
			return err
		}
		if scrollError["code"] != "intrusive_fallback_required" || scrollEvidence["pointerMoved"] != false || scrollEvidence["direction"] != "down" {
			return fmt.Errorf("unexpected guarded point scroll failure: error=%#v evidence=%#v", scrollError, scrollEvidence)
		}

		result = map[string]any{
			"defaultToolCount":   len(names),
			"observeStopped":     observeStopData["stopped"],
			"windowCount":        len(windowItems),
			"screenshotBytes":    artifact.Size(),
			"uiaMissingCode":     "target_not_found",
			"clipboardType":      clipboardValue["type"],
			"targetRoute":        targetData["route"],
			"pointActionCode":    clickError["code"],
			"staleUiaClickCode":  "stale_target",
			"staleUiaScrollCode": "stale_target",
		}
		return nil
	})
	if err != nil {
		return nil, fmt.Errorf("native default smoke: %w", err)
	}
	return result, nil
}

func withNativeGoClient(ctx context.Context, serverPath string, runtimeDir string, name string, overrides map[string]string, run func(*MCPClient) error) error {
	env := map[string]string{
		"WINDOWS_CONTROL_MCP_CDP_ENDPOINT":                 "",
		"WINDOWS_CONTROL_MCP_FULL_AUTO":                    "0",
		"WINDOWS_CONTROL_MCP_MAA_CONTROLLER":               "",
		"WINDOWS_CONTROL_MCP_MAA_MOCK":                     "0",
		"WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION": "0",
		"WINDOWS_CONTROL_MCP_PROFILE":                      "",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":                  runtimeDir,
		"WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO":            "0",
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

func assertNativeToolAnnotations(tool map[string]any, label string) error {
	meta, err := smokeObject(tool["_meta"], label+" metadata")
	if err != nil {
		return err
	}
	annotations, err := smokeObject(tool["annotations"], label+" annotations")
	if err != nil {
		return err
	}
	risk, err := smokeString(meta["windows-control-mcp/risk"], label+" risk metadata")
	if err != nil {
		return err
	}
	provider, err := smokeString(meta["windows-control-mcp/provider"], label+" provider metadata")
	if err != nil {
		return err
	}
	readOnly := risk == "read" || risk == "observe"
	if annotations["readOnlyHint"] != readOnly || annotations["destructiveHint"] != !readOnly ||
		annotations["idempotentHint"] != readOnly || annotations["openWorldHint"] != (provider != "core") {
		return fmt.Errorf("%s annotations do not match risk/provider metadata: annotations=%#v meta=%#v", label, annotations, meta)
	}
	return nil
}

func assertNativeInputResponseControls(tool map[string]any, label string) error {
	inputSchema, err := smokeObject(tool["inputSchema"], label+" inputSchema")
	if err != nil {
		return err
	}
	properties, err := smokeObject(inputSchema["properties"], label+" inputSchema properties")
	if err != nil {
		return err
	}
	evidenceLevel, err := smokeObject(properties["evidenceLevel"], label+" evidenceLevel schema")
	if err != nil {
		return err
	}
	evidenceLevels, err := smokeStringArray(evidenceLevel["enum"], label+" evidenceLevel enum")
	if err != nil || !coreContainsString(evidenceLevels, "summary") {
		return fmt.Errorf("%s evidenceLevel schema must include summary", label)
	}
	maxOutputTokens, err := smokeObject(properties["maxOutputTokens"], label+" maxOutputTokens schema")
	if err != nil {
		return err
	}
	minimum, err := smokeInt(maxOutputTokens["minimum"], label+" maxOutputTokens minimum")
	if err != nil || minimum != 1 {
		return fmt.Errorf("%s maxOutputTokens minimum=%v, want 1", label, maxOutputTokens["minimum"])
	}
	return nil
}

func nativeZeroBudget(budget map[string]any) bool {
	for _, field := range []string{"screenshotsStarted", "fullUiaScansStarted", "ocrJobsStarted"} {
		value, err := smokeInt(budget[field], "native observe budget "+field)
		if err != nil || value != 0 {
			return false
		}
	}
	return true
}

func nativeFindObject(items []any, field string, value any, label string) (map[string]any, error) {
	for index, item := range items {
		object, err := smokeObject(item, fmt.Sprintf("%s[%d]", label, index))
		if err != nil {
			return nil, err
		}
		if reflect.DeepEqual(object[field], value) {
			return object, nil
		}
	}
	return nil, fmt.Errorf("%s did not contain %s=%v", label, field, value)
}

func nativeWindowsGoEvidence(evidence map[string]any) bool {
	return evidence["provider"] == "windows-go" && evidence["hostTransport"] == "in-process" &&
		evidence["mode"] == "go-win32" && evidence["nativeHostRoute"] == true
}

func nativeValidateWindowsFailure(payload map[string]any, code string, label string) error {
	errorObject, err := smokeObject(payload["error"], label+" error")
	if err != nil {
		return err
	}
	evidence, err := smokeObject(payload["evidence"], label+" evidence")
	if err != nil {
		return err
	}
	if errorObject["code"] != code || evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" {
		return fmt.Errorf("unexpected %s failure: error=%#v evidence=%#v", label, errorObject, evidence)
	}
	return nil
}
