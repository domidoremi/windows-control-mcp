package smoke

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"time"
)

type MinimizedWindowEvent struct {
	Step               string `json:"step"`
	HandleHash         string `json:"handleHash,omitempty"`
	Bytes              int64  `json:"bytes,omitempty"`
	CaptureMethod      string `json:"captureMethod,omitempty"`
	FallbackRequired   bool   `json:"fallbackRequired,omitempty"`
	Code               string `json:"code,omitempty"`
	RestoreRecommended bool   `json:"restoreRecommended,omitempty"`
	RestoreApplied     bool   `json:"restoreApplied,omitempty"`
	ForegroundChanged  bool   `json:"foregroundChanged,omitempty"`
	BoundsChanged      bool   `json:"boundsChanged,omitempty"`
	WindowsStatus      string `json:"windowsStatus,omitempty"`
}

func RunMinimizedWindow(ctx context.Context, root string, fixtureExecutable string) ([]MinimizedWindowEvent, error) {
	runtimeDir, err := os.MkdirTemp("", "wcm-minimized-")
	if err != nil {
		return nil, fmt.Errorf("create minimized smoke runtime directory: %w", err)
	}
	defer os.RemoveAll(runtimeDir)

	title := fmt.Sprintf("WCM Minimized Smoke %d-%d", os.Getpid(), time.Now().UnixMilli())
	fixture, err := StartWindowFixtureWithOptions(ctx, fixtureExecutable, WindowFixtureOptions{Title: title, Minimized: true})
	if err != nil {
		return nil, err
	}
	defer fixture.Close()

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
			"WINDOWS_CONTROL_MCP_ENABLE_WINDOW_FOREGROUND": "1",
			"WINDOWS_CONTROL_MCP_ENABLE_WINDOW_RESTORE":    "1",
			"WINDOWS_CONTROL_MCP_RUNTIME_DIR":              runtimeDir,
		}),
		"windows-control-mcp-minimized-window-smoke",
	)
	if err != nil {
		return nil, err
	}
	defer client.Close()

	window, err := findSmokeWindow(ctx, client, title, "minimized", 10*time.Second)
	if err != nil {
		return nil, err
	}
	handleHash, err := smokeString(window["handleHash"], "minimized window handleHash")
	if err != nil {
		return nil, err
	}
	events := []MinimizedWindowEvent{{Step: "minimized-window-found", HandleHash: handleHash}}

	capture, err := callSmokeTool(client, "screenshot.capture", map[string]any{
		"windowHandleHash": handleHash,
		"reason":           "minimized window reliability smoke",
		"evidenceLevel":    "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	captureData, err := smokeObject(capture["data"], "minimized screenshot data")
	if err != nil {
		return nil, err
	}
	captureEvidence, err := smokeObject(capture["evidence"], "minimized screenshot evidence")
	if err != nil {
		return nil, err
	}
	if capture["provider"] != "capture-router" || captureEvidence["provider"] != "windows-go" || captureEvidence["hostTransport"] != "in-process" || captureEvidence["nativeHostRoute"] != true {
		return nil, fmt.Errorf("minimized screenshot missing Go in-process provider evidence")
	}
	if captureData["windowState"] != "minimized" || captureData["captureReliable"] != false || captureData["fallbackRequired"] != true || captureData["captureMethod"] != "minimized-window-metadata-only" {
		return nil, fmt.Errorf("unexpected minimized capture policy: %#v", captureData)
	}
	artifactPath, err := smokeString(captureData["artifactPath"], "minimized screenshot artifactPath")
	if err != nil {
		return nil, err
	}
	artifact, err := os.Stat(artifactPath)
	if err != nil {
		return nil, fmt.Errorf("stat minimized screenshot: %w", err)
	}
	if artifact.Size() <= 0 {
		return nil, fmt.Errorf("minimized screenshot artifact is empty")
	}
	events = append(events, MinimizedWindowEvent{
		Step:             "minimized-capture-policy-ok",
		Bytes:            artifact.Size(),
		CaptureMethod:    "minimized-window-metadata-only",
		FallbackRequired: true,
	})

	focus, err := callSmokeTool(client, "window.focus", map[string]any{
		"windowHandleHash":     handleHash,
		"acknowledgeIntrusive": true,
		"expectedImpact":       []string{"foregroundMayChange"},
		"reason":               "minimized window focus preflight smoke",
		"evidenceLevel":        "standard",
	}, true)
	if err != nil {
		return nil, err
	}
	focusError, err := smokeObject(focus["error"], "minimized focus error")
	if err != nil {
		return nil, err
	}
	focusEvidence, err := smokeObject(focus["evidence"], "minimized focus evidence")
	if err != nil {
		return nil, err
	}
	if focus["provider"] != "windows-go" || focusError["code"] != "intrusive_fallback_required" {
		return nil, fmt.Errorf("unexpected minimized focus failure provider=%v code=%v", focus["provider"], focusError["code"])
	}
	if err := validateMinimizedHostEvidence(focusEvidence, handleHash); err != nil {
		return nil, err
	}
	if focusEvidence["restoreRecommended"] != true || focusEvidence["restoreApplied"] != false || focusEvidence["foregroundChanged"] != false || focusEvidence["pointerMoved"] != false || focusEvidence["keyboardInput"] != false {
		return nil, fmt.Errorf("unexpected minimized focus preflight evidence: %#v", focusEvidence)
	}
	events = append(events, MinimizedWindowEvent{
		Step:               "minimized-window-focus-preflight-ok",
		Code:               "intrusive_fallback_required",
		RestoreRecommended: true,
		WindowsStatus:      "available",
	})

	restored, err := callSmokeTool(client, "window.restore", map[string]any{
		"windowHandleHash":     handleHash,
		"acknowledgeIntrusive": true,
		"expectedImpact":       []string{"windowMayRestore"},
		"reason":               "minimized window restore smoke",
		"evidenceLevel":        "standard",
	}, false)
	if err != nil {
		return nil, err
	}
	restoreEvidence, err := smokeObject(restored["evidence"], "minimized restore evidence")
	if err != nil {
		return nil, err
	}
	if restored["provider"] != "windows-go" {
		return nil, fmt.Errorf("window.restore provider=%v, want windows-go", restored["provider"])
	}
	if err := validateMinimizedHostEvidence(restoreEvidence, handleHash); err != nil {
		return nil, err
	}
	foregroundChanged, foregroundOK := restoreEvidence["foregroundChanged"].(bool)
	boundsChanged, boundsOK := restoreEvidence["boundsChanged"].(bool)
	if restoreEvidence["restoreRecommended"] != true || restoreEvidence["restoreApplied"] != true || !foregroundOK || !boundsOK || restoreEvidence["pointerMoved"] != false || restoreEvidence["keyboardInput"] != false {
		return nil, fmt.Errorf("unexpected window.restore evidence: %#v", restoreEvidence)
	}
	events = append(events, MinimizedWindowEvent{
		Step:               "minimized-window-restore-ok",
		RestoreRecommended: true,
		RestoreApplied:     true,
		ForegroundChanged:  foregroundChanged,
		BoundsChanged:      boundsChanged,
		WindowsStatus:      "available",
	})
	events = append(events, MinimizedWindowEvent{Step: "minimized-window-smoke-ok"})

	if err := client.Close(); err != nil {
		return nil, err
	}
	return events, nil
}

func findSmokeWindow(ctx context.Context, client *MCPClient, title string, expectedState string, timeout time.Duration) (map[string]any, error) {
	deadline := time.Now().Add(timeout)
	var lastMatch map[string]any
	for time.Now().Before(deadline) {
		payload, err := callSmokeTool(client, "window.list", map[string]any{
			"limit":           200,
			"includeUntitled": true,
			"evidenceLevel":   "debug",
		}, false)
		if err != nil {
			return nil, err
		}
		data, err := smokeObject(payload["data"], "window.list data")
		if err != nil {
			return nil, err
		}
		windows, err := smokeArray(data["windows"], "window.list data.windows")
		if err != nil {
			return nil, err
		}
		for _, candidate := range windows {
			window, err := smokeObject(candidate, "window.list window")
			if err != nil {
				return nil, err
			}
			if window["title"] == title {
				lastMatch = window
				if expectedState == "" || window["windowState"] == expectedState {
					return window, nil
				}
			}
		}
		select {
		case <-ctx.Done():
			return nil, ctx.Err()
		case <-time.After(150 * time.Millisecond):
		}
	}
	return nil, fmt.Errorf("timed out waiting for window %q state=%q; lastMatch=%#v", title, expectedState, lastMatch)
}

func validateMinimizedHostEvidence(evidence map[string]any, handleHash string) error {
	if evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" || evidence["nativeHostRoute"] != true || evidence["rawHandleRedacted"] != true || evidence["windowHandleHash"] != handleHash || evidence["windowsStatus"] != "available" {
		return fmt.Errorf("invalid minimized Windows Host evidence: %#v", evidence)
	}
	return nil
}
