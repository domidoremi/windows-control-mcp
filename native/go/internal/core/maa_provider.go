package core

import (
	"encoding/base64"
	"errors"
	"os"
	"strconv"
	"strings"
)

const maaMockScreenshotBase64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/p9sAAAAASUVORK5CYII="

var maaHighRiskActions = map[string]bool{
	"Command":    true,
	"Custom":     true,
	"StartApp":   true,
	"StopApp":    true,
	"Shell":      true,
	"PowerShell": true,
	"Exec":       true,
	"Adb":        true,
	"Install":    true,
	"Uninstall":  true,
}

var maaPipelineActionKeys = map[string]bool{
	"action": true,
	"type":   true,
	"name":   true,
}

type maaProviderError struct {
	code     string
	message  string
	evidence JSONObject
}

func (err *maaProviderError) Error() string {
	if err == nil {
		return ""
	}
	return err.message
}

func maaErrorCode(err error, fallback string) string {
	var maaErr *maaProviderError
	if errors.As(err, &maaErr) && maaErr.code != "" {
		return maaErr.code
	}
	return fallback
}

func maaErrorEvidence(err error) JSONObject {
	var maaErr *maaProviderError
	if errors.As(err, &maaErr) {
		return cloneObject(maaErr.evidence)
	}
	return JSONObject{}
}

func maaMockEnabled(env RuntimeEnv) bool {
	return env["WINDOWS_CONTROL_MCP_MAA_MOCK"] == "1"
}

func maaLowImpactActionEnabled(env RuntimeEnv) bool {
	if env["WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION"] == "1" {
		return true
	}
	switch ResolveAutomationProfile(env) {
	case "desktop-auto", "input-auto", "system-auto", "dev-auto":
		return true
	default:
		return false
	}
}

func maaHealth(env RuntimeEnv) JSONObject {
	startedAt := NowMS()
	if maaMockEnabled(env) {
		return JSONObject{
			"provider":  "maa",
			"status":    "available",
			"latencyMs": NowMS() - startedAt,
			"warnings":  []string{"Maa provider is running in mock mode for smoke validation."},
			"evidence": JSONObject{
				"mode":          "mock",
				"binding":       "@maaxyz/maa-node",
				"nativeLoaded":  false,
				"nativeRuntime": "go",
			},
		}
	}
	return JSONObject{
		"provider":  "maa",
		"status":    "warning",
		"latencyMs": NowMS() - startedAt,
		"warnings":  []string{"Maa native binding is not ported to the Go runtime yet."},
		"evidence": JSONObject{
			"mode":          "unavailable",
			"binding":       "@maaxyz/maa-node",
			"nativeLoaded":  false,
			"nativeStatus":  "native-binding-not-ported",
			"nativeRuntime": "go",
		},
	}
}

func maaTargetBounds(query JSONObject) JSONObject {
	bounds := objectValue(query["bounds"])
	left := numberValue(bounds["left"], 0)
	top := numberValue(bounds["top"], 0)
	width := numberValue(bounds["width"], 120)
	height := numberValue(bounds["height"], 40)
	if width < 1 {
		width = 1
	}
	if height < 1 {
		height = 1
	}
	return JSONObject{"left": left, "top": top, "width": width, "height": height}
}

func maaCenterOfBounds(bounds JSONObject) JSONObject {
	x := round(numberValue(bounds["left"], 0) + numberValue(bounds["width"], 1)/2)
	y := round(numberValue(bounds["top"], 0) + numberValue(bounds["height"], 1)/2)
	return JSONObject{"x": x, "y": y}
}

func maaTarget(route string, query JSONObject, mode string) JSONObject {
	captureReliable := mode == "native"
	return JSONObject{
		"targetId":         "maa:" + route + ":" + TraceID(),
		"route":            route,
		"provider":         "maa",
		"mode":             mode,
		"bounds":           maaTargetBounds(query),
		"confidence":       map[string]float64{"maa-ocr": 0.82, "maa-template": 0.86}[route],
		"stalenessMs":      0,
		"query":            cloneObject(query),
		"windowHandleHash": nullableString(stringValue(query["windowHandleHash"], "")),
		"captureMethod":    map[bool]string{true: route, false: "maa-mock-resolver"}[captureReliable],
		"captureReliable":  captureReliable,
		"fallbackRequired": !captureReliable,
		"actionEligible":   false,
	}
}

func maaWin32Target(query JSONObject, mode string) JSONObject {
	captureReliable := mode == "native"
	windowTitle := firstNonEmpty(query["windowTitle"], query["windowName"], query["title"], "mock-window")
	className := firstNonEmpty(query["className"], "mock-class")
	return JSONObject{
		"targetId":         "maa:maa-win32-region:" + TraceID(),
		"route":            "maa-win32-region",
		"provider":         "maa",
		"mode":             mode,
		"bounds":           maaTargetBounds(query),
		"confidence":       1,
		"stalenessMs":      0,
		"query":            cloneObject(query),
		"windowTitle":      nullableString(windowTitle),
		"className":        nullableString(className),
		"captureMethod":    map[bool]string{true: "maa-win32-background", false: "maa-mock-background"}[captureReliable],
		"captureReliable":  captureReliable,
		"fallbackRequired": !captureReliable,
		"actionEligible":   true,
	}
}

func maaResolveText(query JSONObject, env RuntimeEnv) (JSONObject, error) {
	if strings.TrimSpace(stringValue(query["text"], "")) == "" {
		return nil, &maaProviderError{code: "validation_failed", message: "Maa OCR resolver requires query.text.", evidence: JSONObject{"query": query}}
	}
	if !maaMockEnabled(env) {
		return nil, &maaProviderError{
			code:    "provider_unavailable",
			message: "Native Maa OCR adapter requires a configured Maa controller profile.",
			evidence: JSONObject{
				"binding":              "@maaxyz/maa-node",
				"mode":                 "unavailable",
				"controllerConfigured": env["WINDOWS_CONTROL_MCP_MAA_CONTROLLER"] != "",
				"nativeStatus":         "native-binding-not-ported",
			},
		}
	}
	return maaTarget("maa-ocr", query, "mock"), nil
}

func maaResolveImage(query JSONObject, env RuntimeEnv) (JSONObject, error) {
	if strings.TrimSpace(stringValue(query["templateRef"], "")) == "" && strings.TrimSpace(stringValue(query["templatePath"], "")) == "" {
		return nil, &maaProviderError{code: "validation_failed", message: "Maa TemplateMatch resolver requires query.templateRef or query.templatePath.", evidence: JSONObject{"query": query}}
	}
	if !maaMockEnabled(env) {
		return nil, &maaProviderError{
			code:    "provider_unavailable",
			message: "Native Maa TemplateMatch adapter requires a configured Maa controller profile.",
			evidence: JSONObject{
				"binding":              "@maaxyz/maa-node",
				"mode":                 "unavailable",
				"controllerConfigured": env["WINDOWS_CONTROL_MCP_MAA_CONTROLLER"] != "",
				"nativeStatus":         "native-binding-not-ported",
			},
		}
	}
	return maaTarget("maa-template", query, "mock"), nil
}

func maaResolveWindowRegion(query JSONObject, env RuntimeEnv) (JSONObject, error) {
	if !maaMockEnabled(env) {
		return nil, &maaProviderError{
			code:    "provider_unavailable",
			message: "Maa native Win32 resolver is unavailable because the Go runtime does not include the Maa native binding yet.",
			evidence: JSONObject{
				"binding":              "@maaxyz/maa-node",
				"mode":                 "unavailable",
				"controllerConfigured": env["WINDOWS_CONTROL_MCP_MAA_CONTROLLER"] != "",
				"nativeStatus":         "native-binding-not-ported",
				"rawHandleRedacted":    true,
			},
		}
	}
	return maaWin32Target(query, "mock"), nil
}

func maaCapture(target JSONObject, outputPath string, env RuntimeEnv) (JSONObject, error) {
	if !maaMockEnabled(env) {
		return nil, &maaProviderError{
			code:    "provider_unavailable",
			message: "Native Maa screenshot capture requires a configured Maa controller profile.",
			evidence: JSONObject{
				"binding":              "@maaxyz/maa-node",
				"mode":                 "unavailable",
				"controllerConfigured": env["WINDOWS_CONTROL_MCP_MAA_CONTROLLER"] != "",
				"nativeStatus":         "native-binding-not-ported",
			},
		}
	}
	bytes, err := base64.StdEncoding.DecodeString(maaMockScreenshotBase64)
	if err != nil {
		return nil, err
	}
	if err := os.WriteFile(outputPath, bytes, 0o644); err != nil {
		return nil, err
	}
	return JSONObject{
		"provider":         "maa",
		"mode":             "mock",
		"captureMethod":    "maa-mock-background",
		"captureReliable":  false,
		"fallbackRequired": true,
		"windowState":      "visible",
		"path":             outputPath,
		"targetId":         target["targetId"],
		"bytes":            len(bytes),
	}, nil
}

func maaClick(target JSONObject, env RuntimeEnv) (JSONObject, error) {
	if !maaMockEnabled(env) {
		return nil, &maaProviderError{
			code:    "provider_unavailable",
			message: "Maa low-impact click is unavailable because the Go runtime does not include the Maa native binding yet.",
			evidence: JSONObject{
				"mode":         "unavailable",
				"nativeStatus": "native-binding-not-ported",
			},
		}
	}
	return JSONObject{
		"route":             "maa",
		"mode":              "mock",
		"action":            "click",
		"targetId":          target["targetId"],
		"pointerMoved":      false,
		"foregroundChanged": false,
		"win32Message":      "PostMessage",
		"point":             maaCenterOfBounds(objectValue(target["bounds"])),
	}, nil
}

func maaScroll(target JSONObject, direction string, amount int, env RuntimeEnv) (JSONObject, error) {
	if !maaMockEnabled(env) {
		return nil, &maaProviderError{
			code:    "provider_unavailable",
			message: "Maa low-impact scroll is unavailable because the Go runtime does not include the Maa native binding yet.",
			evidence: JSONObject{
				"mode":         "unavailable",
				"nativeStatus": "native-binding-not-ported",
			},
		}
	}
	return JSONObject{
		"route":             "maa",
		"mode":              "mock",
		"action":            "scroll",
		"targetId":          target["targetId"],
		"direction":         direction,
		"amount":            clampInt(amount, 1, 20),
		"pointerMoved":      false,
		"foregroundChanged": false,
		"win32Message":      "PostMessage",
	}, nil
}

func maaRunPipeline(args JSONObject, env RuntimeEnv) (JSONObject, error) {
	pipeline, ok := asObject(args["pipeline"])
	if !ok || len(pipeline) == 0 {
		return nil, &maaProviderError{code: "validation_failed", message: "maa.run requires a pipeline object.", evidence: JSONObject{"pipelineProvided": false}}
	}
	blockedActions := []JSONObject{}
	actionCount := scanMaaPipelineNode(pipeline, "pipeline", &blockedActions)
	if len(blockedActions) > 0 {
		return nil, &maaProviderError{code: "validation_failed", message: "Maa pipeline contains high-risk actions that are blocked by policy.", evidence: JSONObject{
			"blockedActions": blockedActions,
			"actionCount":    actionCount,
		}}
	}
	execute := args["execute"] == true
	windowHandleHash := strings.TrimSpace(stringValue(args["windowHandleHash"], ""))
	if execute && windowHandleHash == "" {
		return nil, &maaProviderError{code: "validation_failed", message: "Maa pipeline real execution requires windowHandleHash.", evidence: JSONObject{
			"execute":                  execute,
			"windowHandleHashProvided": false,
		}}
	}
	mode := "dry-run"
	if maaMockEnabled(env) {
		mode = "mock"
	}
	if execute && !maaMockEnabled(env) {
		return nil, &maaProviderError{code: "provider_unavailable", message: "Native Maa pipeline execution requires a configured Maa controller profile.", evidence: JSONObject{
			"mode":                 "unavailable",
			"controllerConfigured": env["WINDOWS_CONTROL_MCP_MAA_CONTROLLER"] != "",
			"nativeStatus":         "native-binding-not-ported",
		}}
	}
	return JSONObject{
		"mode":             mode,
		"dryRun":           !execute,
		"execute":          execute,
		"scanned":          true,
		"actionCount":      actionCount,
		"blockedActions":   blockedActions,
		"windowHandleHash": nullableString(windowHandleHash),
		"execution":        map[bool]string{true: "mock-executed", false: "skipped"}[execute],
	}, nil
}

func scanMaaPipelineNode(value any, path string, blockedActions *[]JSONObject) int {
	switch typed := value.(type) {
	case []any:
		count := 0
		for index, item := range typed {
			count += scanMaaPipelineNode(item, path+"["+strconv.Itoa(index)+"]", blockedActions)
		}
		return count
	case []JSONObject:
		count := 0
		for index, item := range typed {
			count += scanMaaPipelineNode(item, path+"["+strconv.Itoa(index)+"]", blockedActions)
		}
		return count
	}
	object, ok := asObject(value)
	if !ok {
		return 0
	}
	actionCount := 0
	for key, child := range object {
		childPath := key
		if path != "" {
			childPath = path + "." + key
		}
		if text, ok := child.(string); ok && maaPipelineActionKeys[key] {
			actionCount++
			if maaHighRiskActions[text] {
				*blockedActions = append(*blockedActions, JSONObject{"path": childPath, "action": text})
				continue
			}
		}
		actionCount += scanMaaPipelineNode(child, childPath, blockedActions)
	}
	return actionCount
}

func maaRunHasRequiredImpact(args JSONObject) bool {
	impacts := stringSet(stringSlice(args["expectedImpact"]))
	return impacts["maaPipelineTask"] || impacts["appAutomation"]
}

func isMaaWindowRegionResolve(args JSONObject, query JSONObject) bool {
	if stringValue(args["provider"], "") == "maa" || stringValue(query["provider"], "") == "maa" {
		return true
	}
	for _, key := range []string{"windowTitle", "windowName", "title", "className"} {
		if strings.TrimSpace(stringValue(query[key], "")) != "" {
			return true
		}
	}
	return false
}
