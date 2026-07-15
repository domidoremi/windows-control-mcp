package smoke

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
)

type MaaNativeHealthResult struct {
	Step        string `json:"step"`
	Binding     string `json:"binding"`
	Background  string `json:"background"`
	PostMessage string `json:"postMessage"`
}

func RunMaaNativeHealth(ctx context.Context, root string) (MaaNativeHealthResult, error) {
	runtimeDir, err := os.MkdirTemp("", "wcm-maa-native-health-")
	if err != nil {
		return MaaNativeHealthResult{}, fmt.Errorf("create Maa health runtime directory: %w", err)
	}
	defer os.RemoveAll(runtimeDir)

	serverPath, cleanupServer, err := BuildNativeServer(ctx, root)
	if err != nil {
		return MaaNativeHealthResult{}, err
	}
	defer cleanupServer()

	client, err := StartMCPClient(
		ctx,
		serverPath,
		filepath.Dir(serverPath),
		mergedProcessEnv(map[string]string{
			"WINDOWS_CONTROL_MCP_MAA_MOCK":    "0",
			"WINDOWS_CONTROL_MCP_RUNTIME_DIR": runtimeDir,
		}),
		"windows-control-mcp-maa-native-health-smoke",
	)
	if err != nil {
		return MaaNativeHealthResult{}, err
	}
	defer client.Close()

	toolResult, err := client.CallTool("provider.health", map[string]any{
		"providers":     []string{"maa"},
		"evidenceLevel": "debug",
	})
	if err != nil {
		return MaaNativeHealthResult{}, err
	}
	if toolResult.IsError {
		return MaaNativeHealthResult{}, fmt.Errorf("provider.health maa returned isError=true")
	}
	payload, err := toolResult.TextPayload()
	if err != nil {
		return MaaNativeHealthResult{}, err
	}
	result, err := validateMaaNativeHealth(payload)
	if err != nil {
		return MaaNativeHealthResult{}, err
	}
	if err := client.Close(); err != nil {
		return MaaNativeHealthResult{}, err
	}
	return result, nil
}

func validateMaaNativeHealth(payload map[string]any) (MaaNativeHealthResult, error) {
	if payload["ok"] != true {
		return MaaNativeHealthResult{}, fmt.Errorf("provider.health maa reported ok=%v", payload["ok"])
	}
	data, err := smokeObject(payload["data"], "data")
	if err != nil {
		return MaaNativeHealthResult{}, err
	}
	providers, ok := data["providers"].([]any)
	if !ok || len(providers) != 1 {
		return MaaNativeHealthResult{}, fmt.Errorf("provider.health maa providers must contain one entry")
	}
	maa, err := smokeObject(providers[0], "data.providers[0]")
	if err != nil {
		return MaaNativeHealthResult{}, err
	}
	if maa["provider"] != "maa" || maa["status"] != "available" {
		return MaaNativeHealthResult{}, fmt.Errorf("unexpected Maa provider status: provider=%v status=%v", maa["provider"], maa["status"])
	}
	evidence, err := smokeObject(maa["evidence"], "data.providers[0].evidence")
	if err != nil {
		return MaaNativeHealthResult{}, err
	}
	for key, expected := range map[string]any{
		"mode":               "native",
		"binding":            "go-win32",
		"nativeLoaded":       true,
		"hasWin32Provider":   true,
		"hasWin32Controller": true,
		"hasTasker":          false,
		"hasResource":        false,
	} {
		if evidence[key] != expected {
			return MaaNativeHealthResult{}, fmt.Errorf("Maa evidence %s=%v, want %v", key, evidence[key], expected)
		}
	}
	screencap, err := smokeObject(evidence["win32ScreencapMethods"], "win32ScreencapMethods")
	if err != nil {
		return MaaNativeHealthResult{}, err
	}
	input, err := smokeObject(evidence["win32InputMethods"], "win32InputMethods")
	if err != nil {
		return MaaNativeHealthResult{}, err
	}
	if screencap["background"] != "PrintWindow" {
		return MaaNativeHealthResult{}, fmt.Errorf("Maa background capture=%v, want PrintWindow", screencap["background"])
	}
	if input["postMessage"] != "PostMessageW" {
		return MaaNativeHealthResult{}, fmt.Errorf("Maa postMessage=%v, want PostMessageW", input["postMessage"])
	}
	return MaaNativeHealthResult{
		Step:        "maa-native-health-ok",
		Binding:     "go-win32",
		Background:  "PrintWindow",
		PostMessage: "PostMessageW",
	}, nil
}

func smokeObject(value any, path string) (map[string]any, error) {
	object, ok := value.(map[string]any)
	if !ok {
		return nil, fmt.Errorf("%s must be an object", path)
	}
	return object, nil
}
