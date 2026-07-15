package smoke

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"time"
)

type UIAActionEvent struct {
	Step       string   `json:"step"`
	Title      string   `json:"title,omitempty"`
	HandleHash string   `json:"handleHash,omitempty"`
	TargetID   string   `json:"targetId,omitempty"`
	Patterns   []string `json:"patterns,omitempty"`
	Pattern    string   `json:"pattern,omitempty"`
}

func RunUIAAction(ctx context.Context, root string, fixtureExecutable string) ([]UIAActionEvent, error) {
	runtimeDir, err := os.MkdirTemp("", "wcm-uia-action-")
	if err != nil {
		return nil, fmt.Errorf("create UIA smoke runtime directory: %w", err)
	}
	defer os.RemoveAll(runtimeDir)

	title := fmt.Sprintf("WCM UIA Smoke %d-%d", os.Getpid(), time.Now().UnixMilli())
	fixture, err := StartWindowFixtureWithOptions(ctx, fixtureExecutable, WindowFixtureOptions{Title: title, UIAControls: true})
	if err != nil {
		return nil, err
	}
	defer fixture.Close()
	events := []UIAActionEvent{{Step: "uia-smoke-window-ready", Title: title}}

	serverPath, cleanupServer, err := BuildNativeServer(ctx, root)
	if err != nil {
		return nil, err
	}
	defer cleanupServer()
	client, err := StartMCPClient(
		ctx,
		serverPath,
		filepath.Dir(serverPath),
		mergedProcessEnv(map[string]string{"WINDOWS_CONTROL_MCP_RUNTIME_DIR": runtimeDir}),
		"windows-control-mcp-uia-action-smoke",
	)
	if err != nil {
		return nil, err
	}
	defer client.Close()

	window, err := findSmokeWindow(ctx, client, title, "", 10*time.Second)
	if err != nil {
		return nil, err
	}
	handleHash, err := smokeString(window["handleHash"], "UIA smoke window handleHash")
	if err != nil {
		return nil, err
	}
	events = append(events, UIAActionEvent{Step: "uia-smoke-window-found", HandleHash: handleHash})

	scrollTargetPayload, err := callSmokeTool(client, "target.resolve", map[string]any{
		"kind": "uia",
		"query": map[string]any{
			"controlType":      "List",
			"windowHandleHash": handleHash,
		},
		"timeoutMs":     3000,
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	scrollTargetID, scrollPatterns, err := validateUIAResolvedTarget(scrollTargetPayload, handleHash, false)
	if err != nil {
		return nil, err
	}
	events = append(events, UIAActionEvent{Step: "uia-resolve-scroll-ok", TargetID: scrollTargetID, Patterns: scrollPatterns})

	if err := previewUIATarget(client, scrollTargetID, handleHash); err != nil {
		return nil, err
	}
	events = append(events, UIAActionEvent{Step: "uia-preview-scroll-ok", TargetID: scrollTargetID})

	scrollPayload, err := callSmokeTool(client, "action.scroll", map[string]any{
		"targetId":      scrollTargetID,
		"direction":     "down",
		"amount":        1,
		"timeoutMs":     3000,
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	scrollPattern, err := validateUIAAction(scrollPayload, "action.scroll", true)
	if err != nil {
		return nil, err
	}
	events = append(events, UIAActionEvent{Step: "uia-scroll-ok", Pattern: scrollPattern})

	buttonTargetPayload, err := callSmokeTool(client, "target.resolve", map[string]any{
		"kind": "uia",
		"query": map[string]any{
			"controlType":      "Button",
			"windowHandleHash": handleHash,
		},
		"timeoutMs":     3000,
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	buttonTargetID, buttonPatterns, err := validateUIAResolvedTarget(buttonTargetPayload, handleHash, true)
	if err != nil {
		return nil, err
	}
	events = append(events, UIAActionEvent{Step: "uia-resolve-button-ok", TargetID: buttonTargetID, Patterns: buttonPatterns})

	if err := previewUIATarget(client, buttonTargetID, handleHash); err != nil {
		return nil, err
	}
	events = append(events, UIAActionEvent{Step: "uia-preview-button-ok", TargetID: buttonTargetID})

	clickPayload, err := callSmokeTool(client, "action.click", map[string]any{
		"targetId":      buttonTargetID,
		"timeoutMs":     3000,
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	clickPattern, err := validateUIAAction(clickPayload, "action.click", false)
	if err != nil {
		return nil, err
	}
	events = append(events, UIAActionEvent{Step: "uia-click-ok", Pattern: clickPattern})
	if _, err := fixture.WaitForLine("CLICKED", 10*time.Second); err != nil {
		return nil, err
	}
	if err := fixture.Wait(); err != nil {
		return nil, err
	}
	events = append(events, UIAActionEvent{Step: "uia-action-smoke-ok"})

	if err := client.Close(); err != nil {
		return nil, err
	}
	return events, nil
}

func validateUIAResolvedTarget(payload map[string]any, handleHash string, requireActionEligible bool) (string, []string, error) {
	data, err := smokeObject(payload["data"], "target.resolve UIA data")
	if err != nil {
		return "", nil, err
	}
	windowEvidence, err := smokeObject(data["targetWindowEvidence"], "target.resolve UIA targetWindowEvidence")
	if err != nil {
		return "", nil, err
	}
	uia, err := smokeObject(data["uia"], "target.resolve UIA data.uia")
	if err != nil {
		return "", nil, err
	}
	targetID, err := smokeString(data["targetId"], "target.resolve UIA targetId")
	if err != nil {
		return "", nil, err
	}
	patterns, err := smokeStringArray(uia["supportedPatterns"], "target.resolve UIA supportedPatterns")
	if err != nil {
		return "", nil, err
	}
	if _, ok := data["confidence"].(float64); !ok {
		return "", nil, fmt.Errorf("target.resolve UIA confidence must be numeric")
	}
	staleness, err := smokeInt(data["stalenessMs"], "target.resolve UIA stalenessMs")
	if err != nil {
		return "", nil, err
	}
	if data["route"] != "uia" || staleness != 0 || (requireActionEligible && data["actionEligible"] != true) {
		return "", nil, fmt.Errorf("unexpected resolved UIA target route=%v stalenessMs=%d actionEligible=%v", data["route"], staleness, data["actionEligible"])
	}
	if err := validateUIAWindowEvidence(windowEvidence, handleHash, false); err != nil {
		return "", nil, err
	}
	return targetID, patterns, nil
}

func previewUIATarget(client *MCPClient, targetID string, handleHash string) error {
	payload, err := callSmokeTool(client, "target.preview", map[string]any{
		"targetId":      targetID,
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return err
	}
	data, err := smokeObject(payload["data"], "target.preview UIA data")
	if err != nil {
		return err
	}
	providerEvidence, err := smokeObject(data["providerEvidence"], "target.preview UIA providerEvidence")
	if err != nil {
		return err
	}
	if data["targetId"] != targetID {
		return fmt.Errorf("target.preview UIA targetId=%v, want %s", data["targetId"], targetID)
	}
	return validateUIAWindowEvidence(providerEvidence, handleHash, true)
}

func validateUIAWindowEvidence(evidence map[string]any, handleHash string, preview bool) error {
	if evidence["provider"] != "windows-go" || evidence["captureReliable"] != true || evidence["windowHandleHash"] != handleHash || evidence["targetScope"] != "window" {
		return fmt.Errorf("invalid UIA window evidence: %#v", evidence)
	}
	if preview && evidence["previewOnly"] != true {
		return fmt.Errorf("UIA preview evidence missing previewOnly=true: %#v", evidence)
	}
	return nil
}

func validateUIAAction(payload map[string]any, label string, allowForegroundChange bool) (string, error) {
	data, err := smokeObject(payload["data"], label+" UIA data")
	if err != nil {
		return "", err
	}
	evidence, err := smokeObject(payload["evidence"], label+" UIA evidence")
	if err != nil {
		return "", err
	}
	pattern, err := smokeString(evidence["pattern"], label+" UIA pattern")
	if err != nil {
		return "", err
	}
	if data["route"] != "uia" || evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" || evidence["pointerMoved"] != false {
		return "", fmt.Errorf("unexpected %s UIA evidence: %#v", label, evidence)
	}
	if !allowForegroundChange && evidence["foregroundChanged"] != false {
		return "", fmt.Errorf("%s changed the foreground window", label)
	}
	return pattern, nil
}

func smokeStringArray(value any, path string) ([]string, error) {
	items, err := smokeArray(value, path)
	if err != nil {
		return nil, err
	}
	values := make([]string, 0, len(items))
	for index, item := range items {
		text, ok := item.(string)
		if !ok || text == "" {
			return nil, fmt.Errorf("%s[%d] must be a non-empty string", path, index)
		}
		values = append(values, text)
	}
	return values, nil
}
