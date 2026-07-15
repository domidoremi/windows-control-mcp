package smoke

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"time"
)

type MaaNativeWin32Event struct {
	Step              string `json:"step"`
	TargetID          string `json:"targetId,omitempty"`
	Bytes             int64  `json:"bytes,omitempty"`
	Method            string `json:"method,omitempty"`
	Mode              string `json:"mode,omitempty"`
	Code              string `json:"code,omitempty"`
	RawHandleRedacted bool   `json:"rawHandleRedacted,omitempty"`
}

func RunMaaNativeWin32(ctx context.Context, root string, fixtureExecutable string) ([]MaaNativeWin32Event, error) {
	runtimeDir, err := os.MkdirTemp("", "wcm-maa-native-")
	if err != nil {
		return nil, fmt.Errorf("create Maa native runtime directory: %w", err)
	}
	defer os.RemoveAll(runtimeDir)

	title := fmt.Sprintf("WCM Maa Native %d-%d", os.Getpid(), time.Now().UnixMilli())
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
	client, err := StartMCPClient(
		ctx,
		serverPath,
		filepath.Dir(serverPath),
		mergedProcessEnv(map[string]string{
			"WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION": "1",
			"WINDOWS_CONTROL_MCP_MAA_MOCK":                     "0",
			"WINDOWS_CONTROL_MCP_RUNTIME_DIR":                  runtimeDir,
		}),
		"windows-control-mcp-maa-native-win32-smoke",
	)
	if err != nil {
		return nil, err
	}
	defer client.Close()

	events := []MaaNativeWin32Event{}
	targetPayload, err := callSmokeTool(client, "target.resolve", map[string]any{
		"kind": "window-region",
		"query": map[string]any{
			"provider":    "maa",
			"windowTitle": title,
		},
		"bounds":        map[string]any{"left": 30, "top": 40, "width": 260, "height": 80},
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	targetData, err := smokeObject(targetPayload["data"], "target.resolve Maa native data")
	if err != nil {
		return nil, err
	}
	targetMaa, err := smokeObject(targetData["maa"], "target.resolve Maa native data.maa")
	if err != nil {
		return nil, err
	}
	targetEvidence, err := smokeObject(targetPayload["evidence"], "target.resolve Maa native evidence")
	if err != nil {
		return nil, err
	}
	targetID, err := smokeString(targetData["targetId"], "target.resolve Maa native targetId")
	if err != nil {
		return nil, err
	}
	if targetData["route"] != "maa-win32-region" || targetMaa["mode"] != "native" || targetEvidence["rawHandleRedacted"] != true {
		return nil, fmt.Errorf("unexpected Maa native target route=%v mode=%v rawHandleRedacted=%v", targetData["route"], targetMaa["mode"], targetEvidence["rawHandleRedacted"])
	}
	events = append(events, MaaNativeWin32Event{Step: "maa-native-resolve-ok", TargetID: targetID})

	captureResult, err := client.CallTool("screenshot.capture", map[string]any{
		"targetId":      targetID,
		"evidenceLevel": "debug",
	})
	if err != nil {
		return nil, err
	}
	capture, err := captureResult.TextPayload()
	if err != nil {
		return nil, err
	}
	if !captureResult.IsError && capture["ok"] == true {
		captureData, err := smokeObject(capture["data"], "screenshot.capture Maa native data")
		if err != nil {
			return nil, err
		}
		artifactPath, err := smokeString(captureData["artifactPath"], "screenshot.capture Maa native artifactPath")
		if err != nil {
			return nil, err
		}
		file, err := os.Stat(artifactPath)
		if err != nil {
			return nil, fmt.Errorf("stat Maa native capture: %w", err)
		}
		if captureData["captureMethod"] != "maa-win32-background" || captureData["captureReliable"] != true || file.Size() <= 0 {
			return nil, fmt.Errorf("unexpected Maa native capture method=%v reliable=%v bytes=%d", captureData["captureMethod"], captureData["captureReliable"], file.Size())
		}
		events = append(events, MaaNativeWin32Event{Step: "maa-native-capture-ok", Bytes: file.Size(), Method: "maa-win32-background"})

		clickResult, err := client.CallTool("action.click", map[string]any{
			"targetId":      targetID,
			"evidenceLevel": "debug",
		})
		if err != nil {
			return nil, err
		}
		click, err := clickResult.TextPayload()
		if err != nil {
			return nil, err
		}
		if !clickResult.IsError && click["ok"] == true {
			clickData, err := smokeObject(click["data"], "action.click Maa native data")
			if err != nil {
				return nil, err
			}
			clickEvidence, err := smokeObject(click["evidence"], "action.click Maa native evidence")
			if err != nil {
				return nil, err
			}
			if clickData["route"] != "maa" || clickEvidence["pointerMoved"] != false || clickEvidence["foregroundChanged"] != false {
				return nil, fmt.Errorf("unexpected Maa native click evidence")
			}
			mode, err := smokeString(clickEvidence["mode"], "action.click Maa native mode")
			if err != nil {
				return nil, err
			}
			events = append(events, MaaNativeWin32Event{Step: "maa-native-click-ok", Mode: mode})
			if _, err := fixture.WaitForLine("CLICKED", 10*time.Second); err != nil {
				return nil, err
			}
			if err := fixture.Wait(); err != nil {
				return nil, err
			}
		} else {
			clickError, err := smokeObject(click["error"], "action.click Maa native error")
			if err != nil {
				return nil, err
			}
			clickEvidence, err := smokeObject(click["evidence"], "action.click Maa native evidence")
			if err != nil {
				return nil, err
			}
			if clickError["code"] != "permission_boundary" || clickError["provider"] != "maa" || clickEvidence["rawHandleRedacted"] != true {
				return nil, fmt.Errorf("unexpected Maa native click failure code=%v provider=%v rawHandleRedacted=%v", clickError["code"], clickError["provider"], clickEvidence["rawHandleRedacted"])
			}
			events = append(events, MaaNativeWin32Event{Step: "maa-native-click-permission-boundary-ok", Code: "permission_boundary", RawHandleRedacted: true})
		}
	} else {
		captureError, err := smokeObject(capture["error"], "screenshot.capture Maa native error")
		if err != nil {
			return nil, err
		}
		captureEvidence, err := smokeObject(capture["evidence"], "screenshot.capture Maa native evidence")
		if err != nil {
			return nil, err
		}
		if captureError["code"] != "provider_unavailable" || captureError["provider"] != "maa" || captureEvidence["captureReliable"] != false || captureEvidence["fallbackRequired"] != true || captureEvidence["rawHandleRedacted"] != true {
			return nil, fmt.Errorf("unexpected Maa native capture failure")
		}
		events = append(events, MaaNativeWin32Event{Step: "maa-native-capture-contained-failure-ok", Code: "provider_unavailable", RawHandleRedacted: true})
	}
	events = append(events, MaaNativeWin32Event{Step: "maa-native-win32-smoke-ok"})
	if err := client.Close(); err != nil {
		return nil, err
	}
	return events, nil
}
