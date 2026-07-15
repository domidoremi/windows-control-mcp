package smoke

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
)

type MaaProviderEvent struct {
	Step           string `json:"step"`
	Mode           string `json:"mode,omitempty"`
	TargetID       string `json:"targetId,omitempty"`
	ActionCount    int    `json:"actionCount,omitempty"`
	BlockedActions int    `json:"blockedActions,omitempty"`
}

func RunMaaProvider(ctx context.Context, root string) ([]MaaProviderEvent, error) {
	runtimeDir, err := os.MkdirTemp("", "wcm-maa-provider-")
	if err != nil {
		return nil, fmt.Errorf("create Maa provider runtime directory: %w", err)
	}
	defer os.RemoveAll(runtimeDir)

	serverPath, cleanupServer, err := BuildNativeServer(ctx, root)
	if err != nil {
		return nil, err
	}
	defer cleanupServer()

	client, err := StartMCPClient(
		ctx,
		serverPath,
		filepath.Dir(serverPath),
		mergedProcessEnv(map[string]string{
			"WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION": "1",
			"WINDOWS_CONTROL_MCP_ENABLE_MAA_PIPELINE":          "1",
			"WINDOWS_CONTROL_MCP_MAA_MOCK":                     "1",
			"WINDOWS_CONTROL_MCP_RUNTIME_DIR":                  runtimeDir,
		}),
		"windows-control-mcp-maa-provider",
	)
	if err != nil {
		return nil, err
	}
	defer client.Close()

	events := []MaaProviderEvent{}
	health, err := callSmokeTool(client, "provider.health", map[string]any{
		"providers":     []string{"maa"},
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	healthData, err := smokeObject(health["data"], "provider.health data")
	if err != nil {
		return nil, err
	}
	providers, err := smokeArray(healthData["providers"], "provider.health data.providers")
	if err != nil {
		return nil, err
	}
	if len(providers) != 1 {
		return nil, fmt.Errorf("provider.health maa returned %d providers, want 1", len(providers))
	}
	maa, err := smokeObject(providers[0], "provider.health data.providers[0]")
	if err != nil {
		return nil, err
	}
	maaEvidence, err := smokeObject(maa["evidence"], "provider.health Maa evidence")
	if err != nil {
		return nil, err
	}
	if maa["provider"] != "maa" || maa["status"] != "available" || maaEvidence["mode"] != "mock" {
		return nil, fmt.Errorf("unexpected Maa mock health: provider=%v status=%v mode=%v", maa["provider"], maa["status"], maaEvidence["mode"])
	}
	events = append(events, MaaProviderEvent{Step: "maa-health-ok", Mode: "mock"})

	text, err := callSmokeTool(client, "target.resolve", map[string]any{
		"kind": "text",
		"query": map[string]any{
			"text":             "Start",
			"bounds":           map[string]any{"left": 10, "top": 20, "width": 140, "height": 48},
			"windowHandleHash": "mock-window",
		},
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	textData, err := validateMaaResolvedTarget(text, "maa-ocr")
	if err != nil {
		return nil, err
	}
	textTargetID, err := smokeString(textData["targetId"], "target.resolve text targetId")
	if err != nil {
		return nil, err
	}
	events = append(events, MaaProviderEvent{Step: "maa-ocr-resolve-ok", TargetID: textTargetID})

	image, err := callSmokeTool(client, "target.resolve", map[string]any{
		"kind": "image",
		"query": map[string]any{
			"templateRef":      "mock-template",
			"bounds":           map[string]any{"left": 30, "top": 40, "width": 160, "height": 60},
			"windowHandleHash": "mock-window",
		},
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	imageData, err := validateMaaResolvedTarget(image, "maa-template")
	if err != nil {
		return nil, err
	}
	imageTargetID, err := smokeString(imageData["targetId"], "target.resolve image targetId")
	if err != nil {
		return nil, err
	}
	events = append(events, MaaProviderEvent{Step: "maa-template-resolve-ok", TargetID: imageTargetID})

	click, err := callSmokeTool(client, "action.click", map[string]any{
		"targetId":      textTargetID,
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	clickTargetID, clickMode, err := validateMaaAction(click, "action.click")
	if err != nil {
		return nil, err
	}
	events = append(events, MaaProviderEvent{Step: "maa-click-ok", TargetID: clickTargetID, Mode: clickMode})

	scroll, err := callSmokeTool(client, "action.scroll", map[string]any{
		"targetId":      imageTargetID,
		"direction":     "down",
		"amount":        2,
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	scrollTargetID, scrollMode, err := validateMaaAction(scroll, "action.scroll")
	if err != nil {
		return nil, err
	}
	events = append(events, MaaProviderEvent{Step: "maa-scroll-ok", TargetID: scrollTargetID, Mode: scrollMode})

	dryRun, err := callSmokeTool(client, "maa.run", map[string]any{
		"pipeline": map[string]any{
			"tasks": []any{
				map[string]any{"action": "Click", "target": "Start"},
				map[string]any{"action": "Wait", "ms": 100},
			},
		},
		"acknowledgeIntrusive": true,
		"expectedImpact":       []string{"maaPipelineTask"},
		"reason":               "maa provider smoke",
		"evidenceLevel":        "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	dryRunData, err := smokeObject(dryRun["data"], "maa.run dryRun data")
	if err != nil {
		return nil, err
	}
	pipeline, err := smokeObject(dryRunData["pipeline"], "maa.run dryRun data.pipeline")
	if err != nil {
		return nil, err
	}
	dryRunEvidence, err := smokeObject(dryRun["evidence"], "maa.run dryRun evidence")
	if err != nil {
		return nil, err
	}
	blockedActions, err := smokeArray(dryRunEvidence["blockedActions"], "maa.run dryRun blockedActions")
	if err != nil {
		return nil, err
	}
	if pipeline["dryRun"] != true || len(blockedActions) != 0 {
		return nil, fmt.Errorf("unexpected Maa dry-run result: dryRun=%v blockedActions=%d", pipeline["dryRun"], len(blockedActions))
	}
	actionCount, err := smokeInt(dryRunEvidence["actionCount"], "maa.run dryRun actionCount")
	if err != nil {
		return nil, err
	}
	events = append(events, MaaProviderEvent{Step: "maa-pipeline-dry-run-ok", ActionCount: actionCount})

	blocked, err := callSmokeTool(client, "maa.run", map[string]any{
		"pipeline": map[string]any{
			"tasks": []any{map[string]any{"action": "Command", "command": "whoami"}},
		},
		"acknowledgeIntrusive": true,
		"expectedImpact":       []string{"maaPipelineTask"},
		"reason":               "maa provider smoke",
		"evidenceLevel":        "debug",
	}, true)
	if err != nil {
		return nil, err
	}
	blockedError, err := smokeObject(blocked["error"], "maa.run blocked error")
	if err != nil {
		return nil, err
	}
	blockedEvidence, err := smokeObject(blocked["evidence"], "maa.run blocked evidence")
	if err != nil {
		return nil, err
	}
	blockedList, err := smokeArray(blockedEvidence["blockedActions"], "maa.run blocked blockedActions")
	if err != nil {
		return nil, err
	}
	if blockedError["code"] != "validation_failed" || len(blockedList) != 1 {
		return nil, fmt.Errorf("unexpected Maa risk block: code=%v blockedActions=%d", blockedError["code"], len(blockedList))
	}
	events = append(events, MaaProviderEvent{Step: "maa-pipeline-risk-block-ok", BlockedActions: len(blockedList)})
	events = append(events, MaaProviderEvent{Step: "maa-provider-smoke-ok"})

	if err := client.Close(); err != nil {
		return nil, err
	}
	return events, nil
}

func callSmokeTool(client *MCPClient, name string, arguments map[string]any, expectError bool) (map[string]any, error) {
	result, err := client.CallTool(name, arguments)
	if err != nil {
		return nil, err
	}
	payload, err := result.TextPayload()
	if err != nil {
		return nil, err
	}
	if result.IsError != expectError {
		return nil, fmt.Errorf("%s isError=%v, want %v", name, result.IsError, expectError)
	}
	if !expectError && payload["ok"] != true {
		return nil, fmt.Errorf("%s reported ok=%v", name, payload["ok"])
	}
	return payload, nil
}

func validateMaaResolvedTarget(payload map[string]any, route string) (map[string]any, error) {
	data, err := smokeObject(payload["data"], "target.resolve data")
	if err != nil {
		return nil, err
	}
	windowEvidence, err := smokeObject(data["targetWindowEvidence"], "target.resolve targetWindowEvidence")
	if err != nil {
		return nil, err
	}
	maa, err := smokeObject(data["maa"], "target.resolve maa")
	if err != nil {
		return nil, err
	}
	if data["route"] != route || data["actionEligible"] != true || windowEvidence["captureReliable"] != false || maa["captureReliable"] != false {
		return nil, fmt.Errorf("unexpected Maa target: route=%v actionEligible=%v windowCaptureReliable=%v maaCaptureReliable=%v", data["route"], data["actionEligible"], windowEvidence["captureReliable"], maa["captureReliable"])
	}
	return data, nil
}

func validateMaaAction(payload map[string]any, label string) (string, string, error) {
	data, err := smokeObject(payload["data"], label+" data")
	if err != nil {
		return "", "", err
	}
	evidence, err := smokeObject(payload["evidence"], label+" evidence")
	if err != nil {
		return "", "", err
	}
	if data["route"] != "maa" || evidence["pointerMoved"] != false || evidence["foregroundChanged"] != false {
		return "", "", fmt.Errorf("unexpected %s Maa action evidence", label)
	}
	targetID, err := smokeString(data["targetId"], label+" targetId")
	if err != nil {
		return "", "", err
	}
	mode, err := smokeString(evidence["mode"], label+" mode")
	if err != nil {
		return "", "", err
	}
	return targetID, mode, nil
}

func smokeArray(value any, path string) ([]any, error) {
	items, ok := value.([]any)
	if !ok {
		return nil, fmt.Errorf("%s must be an array", path)
	}
	return items, nil
}

func smokeString(value any, path string) (string, error) {
	text, ok := value.(string)
	if !ok || text == "" {
		return "", fmt.Errorf("%s must be a non-empty string", path)
	}
	return text, nil
}

func smokeInt(value any, path string) (int, error) {
	number, ok := value.(float64)
	if !ok || number < 0 || number != float64(int(number)) {
		return 0, fmt.Errorf("%s must be a non-negative integer", path)
	}
	return int(number), nil
}
