package smoke

import (
	"context"
	"fmt"
	"math"
	"os"
	"path/filepath"
	"sort"
	"time"
)

func RunPerformance(ctx context.Context, root string, fixtureExecutable string) ([]map[string]any, error) {
	runtimeDir, err := os.MkdirTemp("", "wcm-performance-")
	if err != nil {
		return nil, fmt.Errorf("create performance smoke runtime directory: %w", err)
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
		mergedProcessEnv(map[string]string{"WINDOWS_CONTROL_MCP_RUNTIME_DIR": filepath.Join(runtimeDir, "native-runtime")}),
		"windows-control-mcp-performance-smoke",
	)
	if err != nil {
		return nil, err
	}
	defer client.Close()

	events := make([]map[string]any, 0, 8)
	health, err := measurePerformance("health", 25, 200, func() error {
		_, err := callSmokeTool(client, "health", map[string]any{"evidenceLevel": "standard"}, false)
		return err
	})
	if err != nil {
		return nil, err
	}
	events = append(events, health)

	capabilities, err := measurePerformance("capabilities.list", 25, 200, func() error {
		_, err := callSmokeTool(client, "capabilities.list", map[string]any{"evidenceLevel": "standard"}, false)
		return err
	})
	if err != nil {
		return nil, err
	}
	events = append(events, capabilities)

	guardedPoint, err := measurePerformance("target.resolve guarded point", 25, 50, func() error {
		payload, err := callSmokeTool(client, "target.resolve", map[string]any{
			"kind":          "point",
			"query":         map[string]any{"x": 1, "y": 1},
			"guardBounds":   map[string]any{"left": 0, "top": 0, "width": 2, "height": 2},
			"evidenceLevel": "standard",
		}, false)
		if err != nil {
			return err
		}
		data, err := smokeObject(payload["data"], "performance guarded point data")
		if err != nil {
			return err
		}
		if data["route"] != "guarded-point" {
			return fmt.Errorf("performance guarded point route=%v", data["route"])
		}
		return nil
	})
	if err != nil {
		return nil, err
	}
	events = append(events, guardedPoint)

	if err := validatePerformanceWindowList(client); err != nil {
		return nil, err
	}
	windowList, err := measurePerformance("window.list native-go", 10, 250, func() error {
		return validatePerformanceWindowList(client)
	})
	if err != nil {
		return nil, err
	}
	events = append(events, windowList)

	title := fmt.Sprintf("WCM Perf UIA %d-%d", os.Getpid(), time.Now().UnixMilli())
	fixture, err := StartWindowFixtureWithOptions(ctx, fixtureExecutable, WindowFixtureOptions{Title: title, UIAControls: true})
	if err != nil {
		return nil, err
	}
	defer fixture.Close()
	window, err := findSmokeWindow(ctx, client, title, "", 10*time.Second)
	if err != nil {
		return nil, err
	}
	handleHash, err := smokeString(window["handleHash"], "performance UIA window handleHash")
	if err != nil {
		return nil, err
	}
	uiaResolve, err := measurePerformance("target.resolve uia", 10, 800, func() error {
		payload, err := callSmokeTool(client, "target.resolve", map[string]any{
			"kind": "uia",
			"query": map[string]any{
				"controlType":      "Button",
				"windowHandleHash": handleHash,
			},
			"timeoutMs":     3000,
			"evidenceLevel": "debug",
		}, false)
		if err != nil {
			return err
		}
		data, err := smokeObject(payload["data"], "performance UIA target data")
		if err != nil {
			return err
		}
		windowEvidence, err := smokeObject(data["targetWindowEvidence"], "performance UIA targetWindowEvidence")
		if err != nil {
			return err
		}
		if data["route"] != "uia" || windowEvidence["targetScope"] != "window" {
			return fmt.Errorf("unexpected performance UIA target route=%v targetScope=%v", data["route"], windowEvidence["targetScope"])
		}
		return nil
	})
	if err != nil {
		return nil, err
	}
	events = append(events, uiaResolve)

	activePayload, err := callSmokeTool(client, "window.active", map[string]any{"evidenceLevel": "debug"}, false)
	if err != nil {
		return nil, err
	}
	activeData, err := smokeObject(activePayload["data"], "performance window.active data")
	if err != nil {
		return nil, err
	}
	active, err := smokeObject(activeData["active"], "performance window.active data.active")
	if err != nil {
		return nil, err
	}
	activeHandleHash, err := smokeString(active["handleHash"], "performance active handleHash")
	if err != nil {
		return nil, err
	}
	firstCapture, err := performanceCapture(client, activeHandleHash)
	if err != nil {
		return nil, err
	}
	firstErrorCode := nestedString(firstCapture, "error", "code")
	if firstCapture["ok"] != true && firstErrorCode != "provider_unavailable" {
		return nil, fmt.Errorf("unexpected first performance capture: %#v", firstCapture)
	}
	secondCapture, err := performanceCapture(client, activeHandleHash)
	if err != nil {
		return nil, err
	}
	if secondCapture["ok"] != false || nestedString(secondCapture, "error", "code") != "budget_exceeded" {
		return nil, fmt.Errorf("unexpected second performance capture: %#v", secondCapture)
	}
	events = append(events, map[string]any{
		"label":          "screenshot throttle",
		"minIntervalMs":  1000,
		"observed":       "budget_exceeded on immediate retry",
		"firstCaptureOk": firstCapture["ok"] == true,
	})

	pid, err := client.PID()
	if err != nil {
		return nil, err
	}
	if err := waitPerformanceContext(ctx, time.Second); err != nil {
		return nil, err
	}
	statsA, err := readProcessStats(pid)
	if err != nil {
		return nil, err
	}
	startedIdle := time.Now()
	if err := waitPerformanceContext(ctx, time.Second); err != nil {
		return nil, err
	}
	statsB, err := readProcessStats(pid)
	if err != nil {
		return nil, err
	}
	elapsedSeconds := time.Since(startedIdle).Seconds()
	rssMB := math.Round((float64(statsB.WorkingSetBytes)/1024/1024)*100) / 100
	idleCPUPercent := math.Max(0, (statsB.CPUSeconds-statsA.CPUSeconds)/elapsedSeconds*100)
	events = append(events, map[string]any{
		"label":                "native stdio resources",
		"rssMb":                rssMB,
		"rssBudgetMb":          150,
		"idleCpuPercent":       math.Round(idleCPUPercent*100) / 100,
		"idleCpuBudgetPercent": 1,
		"pid":                  pid,
	})
	if rssMB >= 150 {
		return nil, fmt.Errorf("native stdio RSS %.2fMB exceeded 150MB", rssMB)
	}
	if idleCPUPercent >= 1 {
		return nil, fmt.Errorf("native stdio idle CPU %.2f%% exceeded 1%%", idleCPUPercent)
	}
	events = append(events, map[string]any{"step": "performance-smoke-ok"})

	if err := client.Close(); err != nil {
		return nil, err
	}
	return events, nil
}

func measurePerformance(label string, iterations int, budgetMS float64, action func() error) (map[string]any, error) {
	values := make([]float64, 0, iterations)
	for index := 0; index < iterations; index++ {
		started := time.Now()
		if err := action(); err != nil {
			return nil, fmt.Errorf("%s iteration %d: %w", label, index+1, err)
		}
		values = append(values, float64(time.Since(started).Microseconds())/1000)
	}
	sort.Float64s(values)
	percentileIndex := int(math.Ceil(0.95*float64(len(values)))) - 1
	if percentileIndex < 0 {
		percentileIndex = 0
	}
	p95 := values[percentileIndex]
	result := map[string]any{
		"label":      label,
		"iterations": iterations,
		"p95":        math.Round(p95*100) / 100,
		"budgetMs":   budgetMS,
	}
	if p95 > budgetMS {
		return nil, fmt.Errorf("%s p95 %.2fms exceeded %.2fms", label, p95, budgetMS)
	}
	return result, nil
}

func validatePerformanceWindowList(client *MCPClient) error {
	payload, err := callSmokeTool(client, "window.list", map[string]any{
		"limit":         50,
		"evidenceLevel": "standard",
	}, false)
	if err != nil {
		return err
	}
	data, err := smokeObject(payload["data"], "performance window.list data")
	if err != nil {
		return err
	}
	_, err = smokeArray(data["windows"], "performance window.list data.windows")
	return err
}

func performanceCapture(client *MCPClient, handleHash string) (map[string]any, error) {
	result, err := client.CallTool("screenshot.capture", map[string]any{
		"windowHandleHash": handleHash,
		"evidenceLevel":    "standard",
	})
	if err != nil {
		return nil, err
	}
	return result.TextPayload()
}

func nestedString(payload map[string]any, objectKey string, valueKey string) string {
	object, ok := payload[objectKey].(map[string]any)
	if !ok {
		return ""
	}
	value, _ := object[valueKey].(string)
	return value
}

func waitPerformanceContext(ctx context.Context, duration time.Duration) error {
	timer := time.NewTimer(duration)
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-timer.C:
		return nil
	}
}
