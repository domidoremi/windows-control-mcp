package smoke

import (
	"context"
	"fmt"
	"os"
	"strings"
)

func runNativeAuditSmoke(ctx context.Context, serverPath string, runtimeDir string, smokeExecutable string) (map[string]any, error) {
	result := map[string]any{}
	err := withNativeGoClient(ctx, serverPath, runtimeDir, "windows-control-mcp-native-audit-smoke", map[string]string{
		"WINDOWS_CONTROL_MCP_ENABLE_ADMIN_REQUEST": "1",
		"WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY":   "1",
		"WINDOWS_CONTROL_MCP_ENABLE_EXEC":          "1",
	}, func(client *MCPClient) error {
		names, err := client.ListToolNames()
		if err != nil {
			return err
		}
		for _, name := range []string{"audit.query", "admin.request", "exec.run"} {
			if !coreContainsString(names, name) {
				return fmt.Errorf("%s must be visible when explicitly enabled", name)
			}
		}

		emptyQuery, err := callSmokeTool(client, "audit.query", map[string]any{"evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		emptyData, err := smokeObject(emptyQuery["data"], "native audit.query empty data")
		if err != nil {
			return err
		}
		emptyRecords, err := smokeArray(emptyData["auditRecords"], "native audit.query empty records")
		if err != nil {
			return err
		}
		emptyCount, err := smokeInt(emptyData["auditRecordCount"], "native audit.query empty count")
		if err != nil {
			return err
		}
		if emptyData["auditDirPresent"] != false || emptyCount != 0 || len(emptyRecords) != 0 {
			return fmt.Errorf("unexpected empty audit query: %#v", emptyData)
		}

		admin, err := callSmokeTool(client, "admin.request", map[string]any{
			"action":               "inspect service state",
			"acknowledgeIntrusive": true,
			"reason":               "native go smoke",
			"expectedImpact":       []string{"pending admin broker review"},
			"evidenceLevel":        "debug",
		}, false)
		if err != nil {
			return err
		}
		adminData, err := smokeObject(admin["data"], "native admin.request data")
		if err != nil {
			return err
		}
		adminRequest, err := smokeObject(adminData["request"], "native admin.request request")
		if err != nil {
			return err
		}
		adminEvidence, err := smokeObject(admin["evidence"], "native admin.request evidence")
		if err != nil {
			return err
		}
		adminAuditID, err := smokeString(adminEvidence["auditId"], "native admin.request auditId")
		if err != nil {
			return err
		}
		adminRequestID, err := smokeString(adminRequest["id"], "native admin.request id")
		if err != nil {
			return err
		}
		if adminRequest["status"] != "pending" || adminEvidence["noElevationPerformed"] != true {
			return fmt.Errorf("unexpected admin.request result: request=%#v evidence=%#v", adminRequest, adminEvidence)
		}

		query, err := callSmokeTool(client, "audit.query", map[string]any{"action": "admin.request", "evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		queryData, err := smokeObject(query["data"], "native audit.query admin data")
		if err != nil {
			return err
		}
		queryRecords, err := smokeArray(queryData["auditRecords"], "native audit.query admin records")
		if err != nil {
			return err
		}
		queryCount, err := smokeInt(queryData["auditRecordCount"], "native audit.query admin count")
		if err != nil {
			return err
		}
		if queryCount != 1 || len(queryRecords) != 1 {
			return fmt.Errorf("audit.query admin returned %d records, want 1", len(queryRecords))
		}
		adminRecord, err := smokeObject(queryRecords[0], "native audit.query admin record")
		if err != nil {
			return err
		}
		if adminRecord["auditId"] != adminAuditID || adminRecord["outcome"] != "unknown" {
			return fmt.Errorf("unexpected admin audit record: %#v", adminRecord)
		}

		execPayload, err := callSmokeTool(client, "exec.run", map[string]any{
			"argv":                 []string{smokeExecutable, "echo", "native-exec"},
			"acknowledgeIntrusive": true,
			"reason":               "native go smoke",
			"evidenceLevel":        "debug",
		}, false)
		if err != nil {
			return err
		}
		execData, err := smokeObject(execPayload["data"], "native exec.run data")
		if err != nil {
			return err
		}
		execution, err := smokeObject(execData["execution"], "native exec.run execution")
		if err != nil {
			return err
		}
		execEvidence, err := smokeObject(execPayload["evidence"], "native exec.run evidence")
		if err != nil {
			return err
		}
		execAuditID, err := smokeString(execData["auditId"], "native exec.run auditId")
		if err != nil {
			return err
		}
		stdout, _ := execution["stdout"].(string)
		if execution["shell"] != false || strings.TrimSpace(stdout) != "native-exec" || execEvidence["argvOnly"] != true {
			return fmt.Errorf("unexpected native exec.run result: execution=%#v evidence=%#v", execution, execEvidence)
		}

		execAudit, err := callSmokeTool(client, "audit.query", map[string]any{"action": "exec.run", "outcome": "success", "evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		execAuditData, err := smokeObject(execAudit["data"], "native audit.query exec data")
		if err != nil {
			return err
		}
		execRecords, err := smokeArray(execAuditData["auditRecords"], "native audit.query exec records")
		if err != nil {
			return err
		}
		execCount, err := smokeInt(execAuditData["auditRecordCount"], "native audit.query exec count")
		if err != nil {
			return err
		}
		if execCount != 1 || len(execRecords) != 1 {
			return fmt.Errorf("audit.query exec returned %d records, want 1", len(execRecords))
		}
		execRecord, err := smokeObject(execRecords[0], "native audit.query exec record")
		if err != nil {
			return err
		}
		if execRecord["auditId"] != execAuditID {
			return fmt.Errorf("audit.query exec auditId=%v, want %s", execRecord["auditId"], execAuditID)
		}

		result = map[string]any{
			"auditToolCount":   len(names),
			"auditRecordCount": queryCount,
			"adminRequestId":   adminRequestID,
			"execAuditId":      execAuditID,
		}
		return nil
	})
	if err != nil {
		return nil, fmt.Errorf("native audit smoke: %w", err)
	}
	return result, nil
}

func runNativeHiddenBoundarySmoke(ctx context.Context, serverPath string, runtimeDir string) (map[string]any, error) {
	result := map[string]any{}
	err := withNativeGoClient(ctx, serverPath, runtimeDir, "windows-control-mcp-native-hidden-boundary-smoke", map[string]string{
		"WINDOWS_CONTROL_MCP_PROFILE":                      "dev-auto",
		"WINDOWS_CONTROL_MCP_MAA_MOCK":                     "1",
		"WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION": "1",
	}, func(client *MCPClient) error {
		tools, err := client.ListTools()
		if err != nil {
			return err
		}
		names, err := coreToolNames(tools)
		if err != nil {
			return err
		}
		toolsByName := map[string]map[string]any{}
		for _, tool := range tools {
			name, _ := tool["name"].(string)
			toolsByName[name] = tool
		}
		for _, name := range []string{
			"clipboard.set", "window.focus", "window.restore", "input.type", "input.key", "pointer.move", "pointer.click",
			"dom.find", "action.setValue", "action.select", "maa.run",
		} {
			if !coreContainsString(names, name) {
				return fmt.Errorf("%s must be visible in dev-auto", name)
			}
		}
		for _, name := range []string{"input.type", "input.key", "pointer.move", "pointer.click"} {
			meta, err := smokeObject(toolsByName[name]["_meta"], name+" metadata")
			if err != nil {
				return err
			}
			if meta["windows-control-mcp/provider"] != "windows-go" {
				return fmt.Errorf("%s provider metadata=%v, want windows-go", name, meta["windows-control-mcp/provider"])
			}
		}
		if coreContainsString(names, "audit.query") {
			return fmt.Errorf("audit.query must remain explicit env-only in dev-auto")
		}

		cases := []nativeBoundaryCase{
			{name: "clipboard.set", arguments: map[string]any{}, errorCode: "validation_failed", provider: "windows-go"},
			{name: "window.focus", arguments: map[string]any{}, errorCode: "validation_failed", provider: "windows-go"},
			{name: "window.restore", arguments: map[string]any{}, errorCode: "validation_failed", provider: "windows-go"},
			{name: "dom.find", arguments: map[string]any{"selector": "#unit"}, errorCode: "provider_unavailable", provider: "dom", endpointConfigured: nativeBoolPointer(false)},
			{name: "action.setValue", arguments: map[string]any{"targetId": "dom:unit", "value": "alpha"}, errorCode: "stale_target", provider: "dom", valueLength: nativeIntPointer(5)},
			{name: "action.select", arguments: map[string]any{"targetId": "dom:unit", "value": "alpha"}, errorCode: "stale_target", provider: "dom", valueLength: nativeIntPointer(5)},
		}
		for _, item := range cases {
			arguments := coreCopyMap(item.arguments)
			arguments["evidenceLevel"] = "debug"
			payload, err := callSmokeTool(client, item.name, arguments, true)
			if err != nil {
				return err
			}
			if err := validateNativeBoundaryCase(payload, item); err != nil {
				return err
			}
		}

		maaHealth, err := callSmokeTool(client, "provider.health", map[string]any{"providers": []string{"maa"}, "evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		maaHealthData, err := smokeObject(maaHealth["data"], "native Maa provider.health data")
		if err != nil {
			return err
		}
		providers, err := smokeArray(maaHealthData["providers"], "native Maa provider.health providers")
		if err != nil {
			return err
		}
		maaProvider, err := nativeFindObject(providers, "provider", "maa", "native Maa provider.health")
		if err != nil {
			return err
		}
		maaEvidence, err := smokeObject(maaProvider["evidence"], "native Maa provider.health evidence")
		if err != nil {
			return err
		}
		if maaProvider["status"] != "available" || maaEvidence["mode"] != "mock" {
			return fmt.Errorf("unexpected native Maa health: provider=%#v evidence=%#v", maaProvider, maaEvidence)
		}

		maaText, err := callSmokeTool(client, "target.resolve", map[string]any{
			"kind": "text",
			"query": map[string]any{
				"text": "Start", "bounds": map[string]any{"left": 10, "top": 20, "width": 140, "height": 48}, "windowHandleHash": "mock-window",
			},
			"evidenceLevel": "debug",
		}, false)
		if err != nil {
			return err
		}
		maaTextData, err := smokeObject(maaText["data"], "native Maa text target data")
		if err != nil {
			return err
		}
		maaTextDetails, err := smokeObject(maaTextData["maa"], "native Maa text target details")
		if err != nil {
			return err
		}
		maaTextTargetID, err := smokeString(maaTextData["targetId"], "native Maa text targetId")
		if err != nil {
			return err
		}
		if maaTextData["route"] != "maa-ocr" || maaTextData["actionEligible"] != true || maaTextDetails["captureReliable"] != false {
			return fmt.Errorf("unexpected native Maa text target: %#v", maaTextData)
		}

		maaImage, err := callSmokeTool(client, "target.resolve", map[string]any{
			"kind": "image",
			"query": map[string]any{
				"templateRef": "mock-template", "bounds": map[string]any{"left": 30, "top": 40, "width": 160, "height": 60}, "windowHandleHash": "mock-window",
			},
			"evidenceLevel": "debug",
		}, false)
		if err != nil {
			return err
		}
		maaImageData, err := smokeObject(maaImage["data"], "native Maa image target data")
		if err != nil {
			return err
		}
		maaImageTargetID, err := smokeString(maaImageData["targetId"], "native Maa image targetId")
		if err != nil {
			return err
		}
		if maaImageData["route"] != "maa-template" || maaImageData["actionEligible"] != true {
			return fmt.Errorf("unexpected native Maa image target: %#v", maaImageData)
		}

		maaPreview, err := callSmokeTool(client, "target.preview", map[string]any{"targetId": maaTextTargetID, "evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		maaPreviewData, err := smokeObject(maaPreview["data"], "native Maa preview data")
		if err != nil {
			return err
		}
		maaPreviewEvidence, err := smokeObject(maaPreviewData["providerEvidence"], "native Maa preview providerEvidence")
		if err != nil {
			return err
		}
		if maaPreviewEvidence["captureReliable"] != false || maaPreviewEvidence["mode"] != "mock" {
			return fmt.Errorf("unexpected native Maa preview: %#v", maaPreviewEvidence)
		}

		maaClick, err := callSmokeTool(client, "action.click", map[string]any{"targetId": maaTextTargetID, "evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		if err := validateNativeMaaAction(maaClick, "maa", "native Maa click"); err != nil {
			return err
		}
		maaScroll, err := callSmokeTool(client, "action.scroll", map[string]any{
			"targetId": maaImageTargetID, "direction": "down", "amount": 2, "evidenceLevel": "debug",
		}, false)
		if err != nil {
			return err
		}
		if err := validateNativeMaaAction(maaScroll, "maa", "native Maa scroll"); err != nil {
			return err
		}

		maaScreenshot, err := callSmokeTool(client, "screenshot.capture", map[string]any{"targetId": maaTextTargetID, "evidenceLevel": "debug"}, false)
		if err != nil {
			return err
		}
		maaScreenshotData, err := smokeObject(maaScreenshot["data"], "native Maa screenshot data")
		if err != nil {
			return err
		}
		maaScreenshotPath, err := smokeString(maaScreenshotData["artifactPath"], "native Maa screenshot artifactPath")
		if err != nil {
			return err
		}
		maaScreenshotFile, err := os.Stat(maaScreenshotPath)
		if err != nil {
			return fmt.Errorf("stat native Maa screenshot: %w", err)
		}
		if maaScreenshotFile.Size() <= 0 || maaScreenshotData["captureMethod"] != "maa-mock-background" ||
			maaScreenshotData["captureReliable"] != false || maaScreenshotData["fallbackRequired"] != true {
			return fmt.Errorf("unexpected native Maa screenshot: %#v", maaScreenshotData)
		}

		maaDryRun, err := callSmokeTool(client, "maa.run", map[string]any{
			"pipeline": map[string]any{"tasks": []any{
				map[string]any{"action": "Click", "target": "Start"},
				map[string]any{"action": "Wait", "ms": 100},
			}},
			"expectedImpact": []string{"maaPipelineTask"},
			"reason":         "native go smoke",
			"evidenceLevel":  "debug",
		}, false)
		if err != nil {
			return err
		}
		maaDryRunData, err := smokeObject(maaDryRun["data"], "native maa.run dry-run data")
		if err != nil {
			return err
		}
		maaPipeline, err := smokeObject(maaDryRunData["pipeline"], "native maa.run dry-run pipeline")
		if err != nil {
			return err
		}
		maaDryRunEvidence, err := smokeObject(maaDryRun["evidence"], "native maa.run dry-run evidence")
		if err != nil {
			return err
		}
		actionCount, err := smokeInt(maaDryRunEvidence["actionCount"], "native maa.run actionCount")
		if err != nil {
			return err
		}
		if _, err := smokeArray(maaDryRunEvidence["blockedActions"], "native maa.run blockedActions"); err != nil {
			return err
		}
		if maaPipeline["dryRun"] != true || actionCount != 2 {
			return fmt.Errorf("unexpected native maa.run dry-run: data=%#v evidence=%#v", maaDryRunData, maaDryRunEvidence)
		}

		maaBlocked, err := callSmokeTool(client, "maa.run", map[string]any{
			"pipeline":       map[string]any{"tasks": []any{map[string]any{"action": "Command", "command": "whoami"}}},
			"expectedImpact": []string{"maaPipelineTask"},
			"reason":         "native go smoke",
			"evidenceLevel":  "debug",
		}, true)
		if err != nil {
			return err
		}
		maaBlockedError, err := smokeObject(maaBlocked["error"], "native maa.run blocked error")
		if err != nil {
			return err
		}
		maaBlockedEvidence, err := smokeObject(maaBlocked["evidence"], "native maa.run blocked evidence")
		if err != nil {
			return err
		}
		blockedActions, err := smokeArray(maaBlockedEvidence["blockedActions"], "native maa.run blocked actions")
		if err != nil {
			return err
		}
		if maaBlockedError["code"] != "validation_failed" || len(blockedActions) != 1 {
			return fmt.Errorf("unexpected blocked Maa pipeline: error=%#v evidence=%#v", maaBlockedError, maaBlockedEvidence)
		}

		for _, actionName := range []string{"action.setValue", "action.select"} {
			payload, err := callSmokeTool(client, actionName, map[string]any{
				"targetId": "uia:missing-native-go-smoke-target", "value": "alpha", "evidenceLevel": "debug",
			}, true)
			if err != nil {
				return err
			}
			errorObject, err := smokeObject(payload["error"], actionName+" stale UIA error")
			if err != nil {
				return err
			}
			evidence, err := smokeObject(payload["evidence"], actionName+" stale UIA evidence")
			if err != nil {
				return err
			}
			if errorObject["code"] != "stale_target" || evidence["provider"] != "windows-go" || evidence["valueLength"] != float64(5) {
				return fmt.Errorf("unexpected %s stale UIA result: error=%#v evidence=%#v", actionName, errorObject, evidence)
			}
		}

		result = map[string]any{
			"hiddenBoundaryToolCount": len(names),
			"hiddenBoundaryCaseCount": len(cases),
			"maaTargetRoute":          maaTextData["route"],
			"maaScreenshotBytes":      maaScreenshotFile.Size(),
			"maaPipelineActionCount":  actionCount,
			"staleUiaSetValueCode":    "stale_target",
			"staleUiaSelectCode":      "stale_target",
		}
		return nil
	})
	if err != nil {
		return nil, fmt.Errorf("native hidden boundary smoke: %w", err)
	}

	intrusiveResult, err := runNativeIntrusiveGateSmoke(ctx, serverPath, runtimeDir)
	if err != nil {
		return nil, err
	}
	for key, value := range intrusiveResult {
		result[key] = value
	}
	return result, nil
}

func runNativeIntrusiveGateSmoke(ctx context.Context, serverPath string, runtimeDir string) (map[string]any, error) {
	result := map[string]any{}
	err := withNativeGoClient(ctx, serverPath, runtimeDir, "windows-control-mcp-native-intrusive-gate-smoke", map[string]string{
		"WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_POINTER":  "1",
		"WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_KEYBOARD": "1",
	}, func(client *MCPClient) error {
		names, err := client.ListToolNames()
		if err != nil {
			return err
		}
		for _, name := range []string{"pointer.move", "input.type"} {
			if !coreContainsString(names, name) {
				return fmt.Errorf("%s must be visible when explicitly enabled", name)
			}
		}
		cases := []struct {
			name      string
			arguments map[string]any
		}{
			{name: "pointer.move", arguments: map[string]any{"x": 1, "y": 1, "evidenceLevel": "debug"}},
			{name: "input.type", arguments: map[string]any{"text": "unit", "evidenceLevel": "debug"}},
		}
		for _, item := range cases {
			payload, err := callSmokeTool(client, item.name, item.arguments, true)
			if err != nil {
				return err
			}
			errorObject, err := smokeObject(payload["error"], item.name+" acknowledgement error")
			if err != nil {
				return err
			}
			evidence, err := smokeObject(payload["evidence"], item.name+" acknowledgement evidence")
			if err != nil {
				return err
			}
			recovery, err := smokeObject(evidence["recoverySummary"], item.name+" acknowledgement recoverySummary")
			if err != nil {
				return err
			}
			if errorObject["code"] != "intrusive_ack_required" || evidence["provider"] != "windows-go" ||
				evidence["nativeStatus"] != "go-win32-intrusive-action-gated" || recovery["nextInputPath"] != "acknowledgeIntrusive" {
				return fmt.Errorf("unexpected %s acknowledgement gate: error=%#v evidence=%#v", item.name, errorObject, evidence)
			}
		}
		result["intrusiveGateToolCount"] = len(names)
		return nil
	})
	if err != nil {
		return nil, fmt.Errorf("native intrusive gate smoke: %w", err)
	}
	return result, nil
}

type nativeBoundaryCase struct {
	name               string
	arguments          map[string]any
	errorCode          string
	provider           string
	endpointConfigured *bool
	valueLength        *int
}

func validateNativeBoundaryCase(payload map[string]any, item nativeBoundaryCase) error {
	errorObject, err := smokeObject(payload["error"], item.name+" boundary error")
	if err != nil {
		return err
	}
	evidence, err := smokeObject(payload["evidence"], item.name+" boundary evidence")
	if err != nil {
		return err
	}
	message, _ := errorObject["message"].(string)
	if strings.Contains(message, "Catalog-to-handler invariant failed") || errorObject["code"] != item.errorCode ||
		evidence["provider"] != item.provider || evidence["nativeRuntime"] != "go" {
		return fmt.Errorf("unexpected %s boundary: error=%#v evidence=%#v", item.name, errorObject, evidence)
	}
	if item.endpointConfigured != nil && evidence["endpointConfigured"] != *item.endpointConfigured {
		return fmt.Errorf("%s endpointConfigured=%v, want %v", item.name, evidence["endpointConfigured"], *item.endpointConfigured)
	}
	if item.valueLength != nil {
		length, err := smokeInt(evidence["valueLength"], item.name+" valueLength")
		if err != nil || length != *item.valueLength {
			return fmt.Errorf("%s valueLength=%v, want %d", item.name, evidence["valueLength"], *item.valueLength)
		}
	}
	for _, oldStatus := range []string{"provider-not-ported", "provider-action-not-ported", "not-ported"} {
		if evidence["nativeStatus"] == oldStatus {
			return fmt.Errorf("%s retained legacy nativeStatus=%s", item.name, oldStatus)
		}
	}
	return nil
}

func validateNativeMaaAction(payload map[string]any, route string, label string) error {
	data, err := smokeObject(payload["data"], label+" data")
	if err != nil {
		return err
	}
	evidence, err := smokeObject(payload["evidence"], label+" evidence")
	if err != nil {
		return err
	}
	if data["route"] != route || evidence["pointerMoved"] != false || evidence["foregroundChanged"] != false {
		return fmt.Errorf("unexpected %s result: data=%#v evidence=%#v", label, data, evidence)
	}
	return nil
}

func nativeBoolPointer(value bool) *bool {
	return &value
}

func nativeIntPointer(value int) *int {
	return &value
}
