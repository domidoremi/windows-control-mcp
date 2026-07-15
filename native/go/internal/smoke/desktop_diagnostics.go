package smoke

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"time"
)

func RunDesktopDiagnostics(ctx context.Context, root string, fixtureExecutable string) ([]map[string]any, error) {
	runtimeDir, err := os.MkdirTemp("", "wcm-desktop-diagnostics-")
	if err != nil {
		return nil, fmt.Errorf("create desktop diagnostics runtime directory: %w", err)
	}
	defer os.RemoveAll(runtimeDir)

	title := fmt.Sprintf("WCM Desktop Diagnostics %d-%d", os.Getpid(), time.Now().UnixMilli())
	fixture, err := StartWindowFixture(ctx, fixtureExecutable, title)
	if err != nil {
		return nil, err
	}
	defer fixture.Close()

	serverPath, cleanupServer, err := BuildNativeServer(ctx, root)
	if err != nil {
		return nil, err
	}
	defer cleanupServer()
	env := mergedProcessEnv(map[string]string{
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":              runtimeDir,
		"WINDOWS_CONTROL_MCP_ENABLE_WINDOW_FOREGROUND": "1",
		"WINDOWS_CONTROL_MCP_ENABLE_WINDOW_RESTORE":    "1",
		"WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW":          "1",
	})

	handleHash, events, err := runDesktopDiagnosticsStandard(ctx, serverPath, env, title)
	if err != nil {
		return nil, err
	}
	if err := runDesktopDiagnosticsSummary(ctx, serverPath, env, handleHash); err != nil {
		return nil, err
	}
	events = append(events, map[string]any{"step": "desktop-diagnostics-smoke-ok"})
	return events, nil
}

func runDesktopDiagnosticsStandard(ctx context.Context, serverPath string, env []string, title string) (string, []map[string]any, error) {
	client, err := StartMCPClient(ctx, serverPath, filepath.Dir(serverPath), env, "windows-control-mcp-desktop-diagnostics")
	if err != nil {
		return "", nil, err
	}
	defer client.Close()
	events := []map[string]any{}

	health, err := callSmokeTool(client, "provider.health", map[string]any{
		"providers":     []string{"windows-host"},
		"evidenceLevel": "standard",
	}, false)
	if err != nil {
		return "", nil, err
	}
	healthData, err := smokeObject(health["data"], "desktop provider.health data")
	if err != nil {
		return "", nil, err
	}
	providers, err := smokeArray(healthData["providers"], "desktop provider.health providers")
	if err != nil {
		return "", nil, err
	}
	actionHints, err := smokeArray(healthData["providerActionHints"], "desktop provider.health action hints")
	if err != nil {
		return "", nil, err
	}
	if len(providers) != 1 || len(actionHints) != 0 {
		return "", nil, fmt.Errorf("desktop provider.health providers=%d actionHints=%d", len(providers), len(actionHints))
	}
	provider, err := smokeObject(providers[0], "desktop windows-host provider")
	if err != nil {
		return "", nil, err
	}
	providerEvidence, err := smokeObject(provider["evidence"], "desktop windows-host provider evidence")
	if err != nil {
		return "", nil, err
	}
	_, hasActionHint := provider["actionHint"]
	if provider["provider"] != "windows-host" || provider["status"] != "available" || provider["windowsStatus"] != "available" || providerEvidence["hostTransport"] != "in-process" || providerEvidence["nativeRuntime"] != "go" || hasActionHint {
		return "", nil, fmt.Errorf("unexpected desktop windows-host provider: %#v", provider)
	}
	events = append(events,
		map[string]any{
			"step":          "desktop-diagnostics-provider-inprocess-ok",
			"provider":      "windows-host",
			"hostTransport": "in-process",
			"nativeRuntime": "go",
		},
		map[string]any{
			"step":          "desktop-diagnostics-provider-health-ok",
			"provider":      "windows-host",
			"windowsStatus": "available",
		},
	)

	listed, targetWindow, err := findDesktopDiagnosticsWindow(ctx, client, title, 10*time.Second)
	if err != nil {
		return "", nil, err
	}
	if listed["provider"] != "windows-go" {
		return "", nil, fmt.Errorf("desktop window.list provider=%v, want windows-go", listed["provider"])
	}
	listedEvidence, err := smokeObject(listed["evidence"], "desktop window.list evidence")
	if err != nil {
		return "", nil, err
	}
	if err := validateDesktopWindowsGoEvidence(listedEvidence, "window.list"); err != nil {
		return "", nil, err
	}
	handleHash, err := smokeString(targetWindow["handleHash"], "desktop target window handleHash")
	if err != nil {
		return "", nil, err
	}
	listedData, err := smokeObject(listed["data"], "desktop window.list data")
	if err != nil {
		return "", nil, err
	}
	count, err := smokeInt(listedData["count"], "desktop window.list count")
	if err != nil {
		return "", nil, err
	}
	windowState, _ := targetWindow["windowState"].(string)
	if windowState == "" {
		windowState = "unknown"
	}
	events = append(events, map[string]any{
		"step":                "desktop-diagnostics-window-list-ok",
		"count":               count,
		"targetTitleLength":   len(title),
		"selectedWindowState": windowState,
	})

	active, err := callSmokeTool(client, "window.active", map[string]any{"evidenceLevel": "standard"}, false)
	if err != nil {
		return "", nil, err
	}
	if active["provider"] != "windows-go" {
		return "", nil, fmt.Errorf("desktop window.active provider=%v, want windows-go", active["provider"])
	}
	activeEvidence, err := smokeObject(active["evidence"], "desktop window.active evidence")
	if err != nil {
		return "", nil, err
	}
	if err := validateDesktopWindowsGoEvidence(activeEvidence, "window.active"); err != nil {
		return "", nil, err
	}
	activeData, err := smokeObject(active["data"], "desktop window.active data")
	if err != nil {
		return "", nil, err
	}
	activeWindow, err := smokeObject(activeData["active"], "desktop window.active data.active")
	if err != nil {
		return "", nil, err
	}
	if _, err := smokeString(activeWindow["handleHash"], "desktop active window handleHash"); err != nil {
		return "", nil, err
	}
	permissionBoundary, _ := activeData["permissionBoundary"].(string)
	if permissionBoundary == "" {
		permissionBoundary = "unknown"
	}
	events = append(events, map[string]any{
		"step":               "desktop-diagnostics-window-active-ok",
		"hasActive":          true,
		"permissionBoundary": permissionBoundary,
	})

	restored, err := callSmokeTool(client, "window.restore", desktopRestoreArguments(handleHash, "desktop diagnostics smoke restores its fixture window", "standard"), false)
	if err != nil {
		return "", nil, err
	}
	restoreEvidence, err := validateDesktopRestore(restored, handleHash, false)
	if err != nil {
		return "", nil, err
	}
	events = append(events, map[string]any{
		"step":               "desktop-diagnostics-window-restore-ok",
		"restoreRecommended": restoreEvidence["restoreRecommended"],
		"restoreApplied":     restoreEvidence["restoreApplied"],
		"foregroundChanged":  restoreEvidence["foregroundChanged"],
		"boundsChanged":      restoreEvidence["boundsChanged"],
		"windowsStatus":      restoreEvidence["windowsStatus"],
	})

	focusEvent, err := runDesktopFocus(client, handleHash, "standard")
	if err != nil {
		return "", nil, err
	}
	events = append(events, focusEvent)

	capture, err := callSmokeTool(client, "screenshot.capture", map[string]any{
		"windowHandleHash": handleHash,
		"reason":           "desktop diagnostics smoke captures its fixture window",
		"evidenceLevel":    "standard",
	}, false)
	if err != nil {
		return "", nil, err
	}
	captureEvent, err := validateDesktopCapture(capture, false)
	if err != nil {
		return "", nil, err
	}
	events = append(events, captureEvent)

	if err := waitDesktopContext(ctx, 1100*time.Millisecond); err != nil {
		return "", nil, err
	}
	workflow, err := callSmokeTool(client, "workflow.run", desktopWorkflowArguments(handleHash, "standard"), false)
	if err != nil {
		return "", nil, err
	}
	workflowEvent, err := validateDesktopWorkflow(workflow, false)
	if err != nil {
		return "", nil, err
	}
	events = append(events, workflowEvent)

	if err := client.Close(); err != nil {
		return "", nil, err
	}
	return handleHash, events, nil
}

func runDesktopDiagnosticsSummary(ctx context.Context, serverPath string, env []string, handleHash string) error {
	client, err := StartMCPClient(ctx, serverPath, filepath.Dir(serverPath), env, "windows-control-mcp-desktop-diagnostics-summary")
	if err != nil {
		return err
	}
	defer client.Close()

	restored, err := callSmokeTool(client, "window.restore", desktopRestoreArguments(handleHash, "desktop diagnostics summary smoke restores its fixture window", "summary"), false)
	if err != nil {
		return err
	}
	if _, err := validateDesktopRestore(restored, handleHash, true); err != nil {
		return err
	}

	if _, err := runDesktopFocus(client, handleHash, "summary"); err != nil {
		return err
	}

	capture, err := callSmokeTool(client, "screenshot.capture", map[string]any{
		"windowHandleHash": handleHash,
		"reason":           "desktop diagnostics summary smoke captures its fixture window",
		"evidenceLevel":    "summary",
	}, false)
	if err != nil {
		return err
	}
	if _, err := validateDesktopCapture(capture, true); err != nil {
		return err
	}

	if err := waitDesktopContext(ctx, 1100*time.Millisecond); err != nil {
		return err
	}
	workflow, err := callSmokeTool(client, "workflow.run", desktopWorkflowArguments(handleHash, "summary"), false)
	if err != nil {
		return err
	}
	if _, err := validateDesktopWorkflow(workflow, true); err != nil {
		return err
	}
	return client.Close()
}

func findDesktopDiagnosticsWindow(ctx context.Context, client *MCPClient, title string, timeout time.Duration) (map[string]any, map[string]any, error) {
	deadline := time.Now().Add(timeout)
	for time.Now().Before(deadline) {
		payload, err := callSmokeTool(client, "window.list", map[string]any{
			"limit":           200,
			"includeUntitled": true,
			"evidenceLevel":   "standard",
		}, false)
		if err != nil {
			return nil, nil, err
		}
		data, err := smokeObject(payload["data"], "desktop window.list data")
		if err != nil {
			return nil, nil, err
		}
		windows, err := smokeArray(data["windows"], "desktop window.list windows")
		if err != nil {
			return nil, nil, err
		}
		for _, candidate := range windows {
			window, err := smokeObject(candidate, "desktop window.list window")
			if err != nil {
				return nil, nil, err
			}
			if window["title"] == title {
				return payload, window, nil
			}
		}
		if err := waitDesktopContext(ctx, 150*time.Millisecond); err != nil {
			return nil, nil, err
		}
	}
	return nil, nil, fmt.Errorf("timed out waiting for desktop diagnostics window %q", title)
}

func validateDesktopWindowsGoEvidence(evidence map[string]any, label string) error {
	if evidence["windowsStatus"] != "available" || evidence["provider"] != "windows-go" || evidence["mode"] != "go-win32" || evidence["hostTransport"] != "in-process" || evidence["nativeHostRoute"] != true {
		return fmt.Errorf("invalid %s Windows Go evidence: %#v", label, evidence)
	}
	return nil
}

func validateDesktopRestore(payload map[string]any, handleHash string, summary bool) (map[string]any, error) {
	if payload["provider"] != "windows-go" {
		return nil, fmt.Errorf("window.restore provider=%v, want windows-go", payload["provider"])
	}
	if summary {
		if _, exists := payload["data"]; exists {
			return nil, fmt.Errorf("summary window.restore must omit data")
		}
	}
	evidence, err := smokeObject(payload["evidence"], "desktop window.restore evidence")
	if err != nil {
		return nil, err
	}
	if err := validateDesktopWindowsGoEvidence(evidence, "window.restore"); err != nil {
		return nil, err
	}
	if evidence["rawHandleRedacted"] != true || evidence["windowHandleHash"] != handleHash || evidence["pointerMoved"] != false || evidence["keyboardInput"] != false {
		return nil, fmt.Errorf("invalid desktop window.restore evidence: %#v", evidence)
	}
	for _, field := range []string{"restoreRecommended", "restoreApplied", "foregroundChanged", "boundsChanged"} {
		if _, ok := evidence[field].(bool); !ok {
			return nil, fmt.Errorf("window.restore evidence %s must be boolean", field)
		}
	}
	return evidence, nil
}

func runDesktopFocus(client *MCPClient, handleHash string, evidenceLevel string) (map[string]any, error) {
	result, err := client.CallTool("window.focus", map[string]any{
		"windowHandleHash":     handleHash,
		"acknowledgeIntrusive": true,
		"expectedImpact":       []string{"foregroundMayChange"},
		"reason":               "desktop diagnostics " + evidenceLevel + " smoke focuses its fixture window",
		"evidenceLevel":        evidenceLevel,
	})
	if err != nil {
		return nil, err
	}
	payload, err := result.TextPayload()
	if err != nil {
		return nil, err
	}
	if payload["provider"] != "windows-go" {
		return nil, fmt.Errorf("window.focus provider=%v, want windows-go", payload["provider"])
	}
	if evidenceLevel == "summary" {
		if _, exists := payload["data"]; exists {
			return nil, fmt.Errorf("summary window.focus must omit data")
		}
	}
	evidence, err := smokeObject(payload["evidence"], "desktop window.focus evidence")
	if err != nil {
		return nil, err
	}
	if evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" || evidence["rawHandleRedacted"] != true || evidence["windowHandleHash"] != handleHash || evidence["pointerMoved"] != false || evidence["keyboardInput"] != false {
		return nil, fmt.Errorf("invalid desktop window.focus evidence: %#v", evidence)
	}
	if payload["ok"] == true {
		if result.IsError {
			return nil, fmt.Errorf("successful window.focus returned isError=true")
		}
		if err := validateDesktopWindowsGoEvidence(evidence, "window.focus"); err != nil {
			return nil, err
		}
		alreadyForeground, alreadyOK := evidence["alreadyForeground"].(bool)
		foregroundChanged, changedOK := evidence["foregroundChanged"].(bool)
		if !alreadyOK || !changedOK {
			return nil, fmt.Errorf("window.focus success evidence missing boolean state")
		}
		return map[string]any{
			"step":              "desktop-diagnostics-window-focus-ok",
			"alreadyForeground": alreadyForeground,
			"foregroundChanged": foregroundChanged,
			"windowsStatus":     evidence["windowsStatus"],
		}, nil
	}
	if !result.IsError {
		return nil, fmt.Errorf("failed window.focus returned isError=false")
	}
	errorObject, err := smokeObject(payload["error"], "desktop window.focus error")
	if err != nil {
		return nil, err
	}
	if errorObject["code"] != "permission_boundary" || evidence["windowsStatus"] != "permission_denied" || evidence["foregroundChanged"] != false {
		return nil, fmt.Errorf("unexpected window.focus failure error=%#v evidence=%#v", errorObject, evidence)
	}
	return map[string]any{
		"step":          "desktop-diagnostics-window-focus-denied-ok",
		"code":          "permission_boundary",
		"windowsStatus": "permission_denied",
	}, nil
}

func validateDesktopCapture(payload map[string]any, summary bool) (map[string]any, error) {
	if payload["provider"] != "capture-router" {
		return nil, fmt.Errorf("desktop screenshot provider=%v, want capture-router", payload["provider"])
	}
	evidence, err := smokeObject(payload["evidence"], "desktop screenshot evidence")
	if err != nil {
		return nil, err
	}
	if err := validateDesktopWindowsGoEvidence(evidence, "screenshot.capture"); err != nil {
		return nil, err
	}
	if evidence["captureReliable"] != false || evidence["fallbackRequired"] != true {
		return nil, fmt.Errorf("unexpected desktop screenshot evidence policy: %#v", evidence)
	}
	if summary {
		if _, exists := payload["data"]; exists {
			return nil, fmt.Errorf("summary screenshot.capture must omit data")
		}
		if !smokeNonEmptyString(evidence["artifactPath"]) || !smokeNonEmptyString(evidence["artifactRef"]) {
			return nil, fmt.Errorf("summary screenshot.capture missing artifact references")
		}
		summaryObject, err := smokeObject(payload["summary"], "desktop screenshot summary")
		if err != nil {
			return nil, err
		}
		if summaryObject["captureReliable"] != false || summaryObject["fallbackRequired"] != true {
			return nil, fmt.Errorf("unexpected desktop screenshot summary: %#v", summaryObject)
		}
		return nil, nil
	}
	data, err := smokeObject(payload["data"], "desktop screenshot data")
	if err != nil {
		return nil, err
	}
	artifactPath, err := smokeString(data["artifactPath"], "desktop screenshot artifactPath")
	if err != nil {
		return nil, err
	}
	file, err := os.Stat(artifactPath)
	if err != nil {
		return nil, fmt.Errorf("stat desktop screenshot: %w", err)
	}
	captureMethod, err := smokeString(data["captureMethod"], "desktop screenshot captureMethod")
	if err != nil {
		return nil, err
	}
	if file.Size() <= 0 || data["captureReliable"] != false || data["fallbackRequired"] != true {
		return nil, fmt.Errorf("unexpected desktop screenshot data policy: %#v", data)
	}
	return map[string]any{
		"step":             "desktop-diagnostics-screenshot-policy-ok",
		"bytes":            file.Size(),
		"captureMethod":    captureMethod,
		"captureReliable":  false,
		"fallbackRequired": true,
	}, nil
}

func validateDesktopWorkflow(payload map[string]any, summary bool) (map[string]any, error) {
	evidence, err := smokeObject(payload["evidence"], "desktop workflow evidence")
	if err != nil {
		return nil, err
	}
	stepsRun, err := smokeInt(evidence["stepsRun"], "desktop workflow evidence stepsRun")
	if err != nil {
		return nil, err
	}
	if stepsRun != 2 || !smokeNonEmptyString(evidence["auditPath"]) {
		return nil, fmt.Errorf("unexpected desktop workflow evidence: %#v", evidence)
	}
	if summary {
		if _, exists := payload["data"]; exists {
			return nil, fmt.Errorf("summary workflow.run must omit data")
		}
		summaryObject, err := smokeObject(payload["summary"], "desktop workflow summary")
		if err != nil {
			return nil, err
		}
		stepSummary, err := smokeObject(summaryObject["stepSummary"], "desktop workflow stepSummary")
		if err != nil {
			return nil, err
		}
		runCount, err := smokeInt(stepSummary["runCount"], "desktop workflow summary runCount")
		if err != nil {
			return nil, err
		}
		preview, err := smokeStringArray(stepSummary["runToolsPreview"], "desktop workflow runToolsPreview")
		if err != nil {
			return nil, err
		}
		if runCount != 2 || len(preview) != 2 || preview[0] != "window.restore" || preview[1] != "screenshot.capture" {
			return nil, fmt.Errorf("unexpected desktop workflow summary: %#v", summaryObject)
		}
		return nil, nil
	}
	if evidence["serial"] != true {
		return nil, fmt.Errorf("desktop workflow must report serial=true")
	}
	data, err := smokeObject(payload["data"], "desktop workflow data")
	if err != nil {
		return nil, err
	}
	dataStepsRun, err := smokeInt(data["stepsRun"], "desktop workflow data stepsRun")
	if err != nil {
		return nil, err
	}
	stepResults, err := smokeArray(data["stepResults"], "desktop workflow stepResults")
	if err != nil {
		return nil, err
	}
	if dataStepsRun != 2 || len(stepResults) != 2 {
		return nil, fmt.Errorf("unexpected desktop workflow data: %#v", data)
	}
	restoreStep, err := smokeObject(stepResults[0], "desktop workflow restore step")
	if err != nil {
		return nil, err
	}
	captureStep, err := smokeObject(stepResults[1], "desktop workflow capture step")
	if err != nil {
		return nil, err
	}
	restoreEvidence, err := smokeObject(restoreStep["evidence"], "desktop workflow restore evidence")
	if err != nil {
		return nil, err
	}
	captureEvidence, err := smokeObject(captureStep["evidence"], "desktop workflow capture evidence")
	if err != nil {
		return nil, err
	}
	if restoreStep["tool"] != "window.restore" || restoreStep["ok"] != true || restoreEvidence["provider"] != "windows-go" || captureStep["tool"] != "screenshot.capture" || captureStep["ok"] != true || captureEvidence["provider"] != "capture-router" {
		return nil, fmt.Errorf("unexpected desktop workflow steps: %#v", stepResults)
	}
	return map[string]any{
		"step":            "desktop-diagnostics-workflow-ok",
		"stepsRun":        dataStepsRun,
		"restoreProvider": restoreEvidence["provider"],
		"captureProvider": captureEvidence["provider"],
	}, nil
}

func desktopRestoreArguments(handleHash string, reason string, evidenceLevel string) map[string]any {
	return map[string]any{
		"windowHandleHash":     handleHash,
		"acknowledgeIntrusive": true,
		"expectedImpact":       []string{"windowMayRestore"},
		"reason":               reason,
		"evidenceLevel":        evidenceLevel,
	}
}

func desktopWorkflowArguments(handleHash string, evidenceLevel string) map[string]any {
	return map[string]any{
		"acknowledgeIntrusive": true,
		"reason":               "desktop diagnostics " + evidenceLevel + " smoke runs restore and screenshot as a serial workflow",
		"evidenceLevel":        evidenceLevel,
		"steps": []any{
			map[string]any{
				"tool": "window.restore",
				"arguments": map[string]any{
					"windowHandleHash":     handleHash,
					"acknowledgeIntrusive": true,
					"expectedImpact":       []string{"windowMayRestore"},
					"reason":               "desktop diagnostics workflow restores its fixture window",
				},
			},
			map[string]any{
				"tool": "screenshot.capture",
				"arguments": map[string]any{
					"windowHandleHash": handleHash,
					"reason":           "desktop diagnostics workflow captures its fixture window",
				},
			},
		},
	}
}

func waitDesktopContext(ctx context.Context, duration time.Duration) error {
	timer := time.NewTimer(duration)
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-timer.C:
		return nil
	}
}
