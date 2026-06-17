package core

import (
	"context"
	"encoding/json"
	"errors"
	"math"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"strconv"
	"strings"
	"time"
)

var unknownTool = ToolDefinition{Name: "unknown", Title: "Unknown", Description: "Unknown tool", Capability: "unknown", Provider: "core", Risk: RiskRead, DefaultVisible: false, InputSchema: objectSchema(nil, nil)}
var hostCommandRunner = RunHostCommand
var nativeScreenshotCaptureProvider = nativeScreenshotCapture
var nativeWindowFocusProvider = nativeWindowFocus
var nativeWindowRestoreProvider = nativeWindowRestore
var nativePointerMoveProvider = nativePointerMove
var nativePointerClickProvider = nativePointerClick
var nativeKeyboardTypeProvider = nativeKeyboardType
var nativeKeyboardKeyProvider = nativeKeyboardKey
var nativeUiaFindProvider = nativeUiaFind
var nativeUiaInvokeProvider = nativeUiaInvoke
var nativeUiaScrollProvider = nativeUiaScroll
var nativeUiaSetValueProvider = nativeUiaSetValue
var nativeUiaSelectProvider = nativeUiaSelect

const screenshotMinIntervalMS int64 = 1000
const maxIdempotencyKeys = 100
const automationStepReplayPrefix = "automation.step:"
const workflowRunReplayPrefix = "workflow.run:"

type Runtime struct {
	env                       RuntimeEnv
	targets                   map[string]JSONObject
	sessions                  map[string]ObservationSession
	completedIdempotencyKeys  map[string]completedIdempotencyRecord
	completedIdempotencyOrder []string
	lastScreenshotAt          int64
}

type completedIdempotencyRecord struct {
	planID        string
	data          JSONObject
	sourceAuditID string
}

type ObservationSession struct {
	ID            string
	CreatedAt     int64
	ExpiresAt     int64
	Cursor        int
	Events        []JSONObject
	Hints         JSONObject
	WindowSummary []JSONObject
}

type HostCommandError struct {
	Code    string
	Message string
	Payload JSONObject
}

func (err *HostCommandError) Error() string {
	if err == nil {
		return ""
	}
	return err.Message
}

func NewRuntime(env RuntimeEnv) *Runtime {
	if env == nil {
		env = RuntimeEnvFromOS()
	}
	return &Runtime{env: env, targets: map[string]JSONObject{}, sessions: map[string]ObservationSession{}, completedIdempotencyKeys: map[string]completedIdempotencyRecord{}}
}

func RuntimeEnvFromOS() RuntimeEnv {
	env := RuntimeEnv{}
	for _, item := range os.Environ() {
		key, value, ok := strings.Cut(item, "=")
		if ok {
			env[key] = value
		}
	}
	return env
}

func (runtime *Runtime) ListTools() []ToolDefinition {
	return ListVisibleToolDefinitions(runtime.env)
}

func (runtime *Runtime) RunTool(name string, rawArgs any) JSONObject {
	startedAt := NowMS()
	tool, ok := ToolByName[name]
	args := stripResponseControlArgs(rawArgs)
	if !ok {
		return Failure(unknownTool, startedAt, "validation_failed", "Unknown tool: "+name, "Use capabilities.list or tools/list to inspect supported tools.", JSONObject{"name": name}, false)
	}
	if !IsToolEnabled(tool, runtime.env) {
		profileGateProfiles := ListProfileGateProfiles(tool.Name)
		recoverySummary := JSONObject{
			"action":                  "refresh-plan",
			"nextTool":                "same-tool",
			"nextEvidenceLevel":       "summary",
			"nextInputPath":           "env." + tool.EnableEnv,
			"nextInputValue":          "1",
			"nextInputFeasible":       false,
			"nextRetryClass":          "plan-refresh",
			"profileGateProfiles":     profileGateProfiles,
			"profileGateProfileCount": len(profileGateProfiles),
		}
		return Failure(tool, startedAt, "capability_disabled", tool.Name+" is hidden because "+tool.Capability+" is disabled.", "Set "+tool.EnableEnv+"=1 only for a trusted profile, then retry.", JSONObject{
			"enableEnv":           tool.EnableEnv,
			"defaultVisible":      tool.DefaultVisible,
			"automationProfile":   ResolveAutomationProfile(runtime.env),
			"explicitEnvOnly":     IsExplicitEnvOnlyToolName(tool.Name),
			"profileGateable":     len(profileGateProfiles) > 0,
			"profileGateProfiles": profileGateProfiles,
			"recoverySummary":     recoverySummary,
			"executionSummary":    JSONObject{"state": "blocked", "stepsRun": 0, "failedStep": tool.Name, "errorCode": "capability_disabled"},
		}, true)
	}

	switch name {
	case "health":
		return runtime.health(tool, startedAt)
	case "capabilities.list":
		return runtime.capabilities(tool, startedAt, args)
	case "provider.health":
		return runtime.providerHealth(tool, startedAt, args)
	case "observe.start":
		return runtime.observeStart(tool, startedAt, args)
	case "observe.snapshot":
		return runtime.observeSnapshot(tool, startedAt, args)
	case "observe.events":
		return runtime.observeEvents(tool, startedAt, args)
	case "observe.stop":
		return runtime.observeStop(tool, startedAt, args)
	case "automation.step":
		return runtime.automationStep(tool, startedAt, args)
	case "workflow.run":
		return runtime.workflowRun(tool, startedAt, args)
	case "audit.query":
		return runtime.auditQuery(tool, startedAt, args)
	case "admin.request":
		return runtime.adminRequest(tool, startedAt, args)
	case "exec.run":
		return runtime.execRun(tool, startedAt, args)
	case "target.resolve":
		return runtime.targetResolve(tool, startedAt, args)
	case "target.preview":
		return runtime.targetPreview(tool, startedAt, args)
	case "action.click":
		return runtime.actionClick(tool, startedAt, args)
	case "action.scroll":
		return runtime.actionScroll(tool, startedAt, args)
	case "screenshot.capture":
		return runtime.screenshotCapture(tool, startedAt, args)
	case "window.list":
		return runtime.windowList(tool, startedAt, args)
	case "window.active":
		return runtime.windowActive(tool, startedAt)
	case "clipboard.get":
		return runtime.clipboardGet(tool, startedAt, args)
	case "clipboard.set":
		return runtime.clipboardSet(tool, startedAt, args)
	case "window.focus":
		return runtime.windowFocus(tool, startedAt, args)
	case "window.restore":
		return runtime.windowRestore(tool, startedAt, args)
	case "input.type":
		return runtime.inputType(tool, startedAt, args)
	case "input.key":
		return runtime.inputKey(tool, startedAt, args)
	case "pointer.move":
		return runtime.pointerMove(tool, startedAt, args)
	case "pointer.click":
		return runtime.pointerClick(tool, startedAt, args)
	case "maa.run":
		return runtime.maaRun(tool, startedAt, args)
	case "dom.find":
		return runtime.domFind(tool, startedAt, args)
	case "action.setValue":
		return runtime.actionSetValue(tool, startedAt, args)
	case "action.select":
		return runtime.actionSelect(tool, startedAt, args)
	default:
		return Failure(tool, startedAt, "validation_failed", "No native Go handler registered for "+name+".", "Port and validate a native Go handler before enabling this tool.", JSONObject{"name": name, "nativeStatus": "not-ported"}, false)
	}
}

func (runtime *Runtime) health(tool ToolDefinition, startedAt int64) JSONObject {
	visible := []string{}
	for _, item := range runtime.ListTools() {
		visible = append(visible, item.Name)
	}
	return Success(tool, startedAt, JSONObject{
		"name":                  "windows-control-mcp",
		"version":               "0.1.0",
		"nativeRuntime":         "go",
		"pid":                   os.Getpid(),
		"platform":              runtimeGOOS(),
		"arch":                  runtimeGOARCH(),
		"go":                    runtimeVersion(),
		"defaultTools":          DefaultToolNames,
		"visibleTools":          visible,
		"hiddenTools":           HiddenToolNames,
		"trustedFullAuto":       IsTrustedFullAuto(runtime.env),
		"automationProfile":     ResolveAutomationProfile(runtime.env),
		"agentAutoStart":        false,
		"heavyProvidersStarted": false,
	}, JSONObject{
		"cwd":               mustGetwd(),
		"automationProfile": ResolveAutomationProfile(runtime.env),
		"nativeRuntime":     "go",
		"policy":            "Native Go adapter does not auto-start the agent or native providers.",
	})
}

func (runtime *Runtime) capabilities(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	includeHidden, _ := args["includeHidden"].(bool)
	visibleTools := []string{}
	enabledOptionalTools := []string{}
	for _, item := range runtime.ListTools() {
		visibleTools = append(visibleTools, item.Name)
		if !item.DefaultVisible {
			enabledOptionalTools = append(enabledOptionalTools, item.Name)
		}
	}
	tools := visibleTools
	if includeHidden {
		tools = append(append([]string{}, DefaultToolNames...), HiddenToolNames...)
		tools = appendUnique(tools, visibleTools...)
	}
	return Success(tool, startedAt, JSONObject{
		"tools":          tools,
		"defaultTools":   DefaultToolNames,
		"hiddenTools":    hiddenToolsForResponse(includeHidden),
		"capabilities":   ListCapabilityStates(runtime.env),
		"policyManifest": runtime.policyManifest(visibleTools, enabledOptionalTools),
	}, JSONObject{
		"trustedFullAuto":       IsTrustedFullAuto(runtime.env),
		"automationProfile":     ResolveAutomationProfile(runtime.env),
		"enabledOptionalTools":  enabledOptionalTools,
		"nativeRuntime":         "go",
		"heavyProvidersStarted": false,
	})
}

func (runtime *Runtime) providerHealth(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	requested := stringSlice(args["providers"])
	statuses := runtime.providerHealthStatuses()
	statuses = attachProviderActionHints(statuses, runtime.env)
	summary, warnings := summarizeProviderHealth(statuses, requested)
	result := Success(tool, startedAt, summary, JSONObject{
		"requested":     requested,
		"nativeRuntime": "go",
	})
	result["warnings"] = warnings
	return result
}

func (runtime *Runtime) observeStart(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	ttlMs := clampInt(int(numberValue(args["ttlMs"], 300000)), 1000, 1800000)
	includeWindowSummary := args["includeWindowSummary"] != false
	hints, _ := asObject(args["hints"])
	now := NowMS()
	sessionID := "obs_" + TraceID()
	windowSummary := []JSONObject{}
	session := ObservationSession{
		ID:            sessionID,
		CreatedAt:     now,
		ExpiresAt:     now + int64(ttlMs),
		Cursor:        0,
		Events:        []JSONObject{},
		Hints:         hints,
		WindowSummary: windowSummary,
	}
	if !includeWindowSummary {
		session.WindowSummary = []JSONObject{}
	}
	runtime.sessions[sessionID] = session
	return Success(tool, startedAt, JSONObject{
		"sessionId":            sessionID,
		"ttlMs":                ttlMs,
		"expiresAt":            time.UnixMilli(session.ExpiresAt).UTC().Format(time.RFC3339Nano),
		"providerState":        "lightweight",
		"initialWindowSummary": session.WindowSummary,
		"budget": JSONObject{
			"screenshotsStarted":  0,
			"fullUiaScansStarted": 0,
			"ocrJobsStarted":      0,
		},
	}, JSONObject{
		"policy":               "No screenshot, OCR, or full UIA scan was started.",
		"includeWindowSummary": includeWindowSummary,
		"nativeRuntime":        "go",
	})
}

func (runtime *Runtime) observeSnapshot(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	session, ok := runtime.liveSession(stringValue(args["sessionId"], ""))
	if !ok {
		return Failure(tool, startedAt, "target_not_found", "Observation session was not found or expired.", "Call observe.start to create a fresh session.", JSONObject{"nativeRuntime": "go"}, false)
	}
	return Success(tool, startedAt, JSONObject{
		"sessionId":    session.ID,
		"createdAt":    time.UnixMilli(session.CreatedAt).UTC().Format(time.RFC3339Nano),
		"expiresAt":    time.UnixMilli(session.ExpiresAt).UTC().Format(time.RFC3339Nano),
		"knownWindows": session.WindowSummary,
		"eventCursor":  session.Cursor,
		"budgetUsage": JSONObject{
			"eventsBuffered":      len(session.Events),
			"screenshotsStarted":  0,
			"fullUiaScansStarted": 0,
			"ocrJobsStarted":      0,
		},
	}, JSONObject{
		"cacheOnly":     true,
		"stalenessMs":   NowMS() - session.CreatedAt,
		"nativeRuntime": "go",
	})
}

func (runtime *Runtime) observeEvents(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	session, ok := runtime.liveSession(stringValue(args["sessionId"], ""))
	if !ok {
		return Failure(tool, startedAt, "target_not_found", "Observation session was not found or expired.", "Call observe.start to create a fresh session.", JSONObject{"nativeRuntime": "go"}, false)
	}
	cursor := clampInt(int(numberValue(args["cursor"], 0)), 0, len(session.Events))
	limit := clampInt(int(numberValue(args["limit"], 25)), 1, 100)
	end := cursor + limit
	if end > len(session.Events) {
		end = len(session.Events)
	}
	events := session.Events[cursor:end]
	return Success(tool, startedAt, JSONObject{
		"sessionId":  session.ID,
		"cursor":     cursor,
		"nextCursor": cursor + len(events),
		"events":     events,
		"bounded":    true,
	}, JSONObject{
		"bufferSize":    len(session.Events),
		"nativeRuntime": "go",
	})
}

func (runtime *Runtime) observeStop(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	sessionID := stringValue(args["sessionId"], "")
	_, existed := runtime.sessions[sessionID]
	delete(runtime.sessions, sessionID)
	return Success(tool, startedAt, JSONObject{
		"sessionId": sessionID,
		"stopped":   existed,
	}, JSONObject{
		"releasedBuffers": existed,
		"nativeRuntime":   "go",
	})
}

func (runtime *Runtime) liveSession(sessionID string) (ObservationSession, bool) {
	session, ok := runtime.sessions[sessionID]
	if !ok {
		return ObservationSession{}, false
	}
	if NowMS() >= session.ExpiresAt {
		delete(runtime.sessions, sessionID)
		return ObservationSession{}, false
	}
	return session, true
}

func (runtime *Runtime) windowActive(tool ToolDefinition, startedAt int64) JSONObject {
	payload, err := nativeWindowActive()
	if err != nil {
		return Failure(tool, startedAt, "provider_unavailable", err.Error(), "Run this tool on Windows, or use the .NET Windows Host diagnostic route for host-backed probes.", JSONObject{
			"provider":        "windows-go",
			"mode":            "go-win32",
			"hostTransport":   "in-process",
			"windowsStatus":   "unavailable",
			"nativeRuntime":   "go",
			"nativeHostRoute": true,
		}, true)
	}
	return Success(tool, startedAt, payload, JSONObject{
		"provider":        "windows-go",
		"mode":            stringValue(payload["mode"], "go-win32"),
		"hostTransport":   "in-process",
		"windowsStatus":   "available",
		"nativeRuntime":   "go",
		"nativeHostRoute": true,
	})
}

func (runtime *Runtime) windowList(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	limit := clampInt(int(numberValue(args["limit"], 50)), 1, 200)
	includeUntitled := args["includeUntitled"] == true
	payload, err := nativeWindowList(limit, includeUntitled)
	if err != nil {
		return Failure(tool, startedAt, "provider_unavailable", err.Error(), "Run this tool on Windows, or use the .NET Windows Host diagnostic route for host-backed probes.", JSONObject{
			"provider":        "windows-go",
			"mode":            "go-win32",
			"hostTransport":   "in-process",
			"nativeRuntime":   "go",
			"windowsStatus":   "unavailable",
			"limit":           limit,
			"includeUntitled": includeUntitled,
			"nativeHostRoute": true,
		}, true)
	}
	windowsAny := []any{}
	if windows, ok := payload["windows"].([]JSONObject); ok {
		for _, window := range windows {
			windowsAny = append(windowsAny, window)
		}
	} else if windows, ok := payload["windows"].([]any); ok {
		windowsAny = windows
	}
	count := payload["count"]
	if count == nil {
		count = len(windowsAny)
	}
	mode := stringValue(payload["mode"], "go-win32")
	windowsStatus := stringValue(payload["windowsStatus"], "available")
	return Success(tool, startedAt, JSONObject{
		"windows":   windowsAny,
		"count":     count,
		"limitedTo": limit,
	}, JSONObject{
		"provider":           "windows-go",
		"rawHandlesRedacted": true,
		"boundsProvider":     "go-win32",
		"mode":               mode,
		"windowsStatus":      windowsStatus,
		"hostTransport":      "in-process",
		"nativeRuntime":      "go",
		"nativeHostRoute":    true,
		"limit":              limit,
		"includeUntitled":    includeUntitled,
	})
}

func (runtime *Runtime) clipboardGet(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	maxChars := clampInt(int(numberValue(args["maxChars"], 200000)), 0, 200000)
	includeText := args["includeText"] == true
	payload, err := nativeClipboardGet(maxChars, includeText)
	if err != nil {
		return Failure(tool, startedAt, "provider_unavailable", err.Error(), "Run from an interactive Windows session with clipboard access, then retry clipboard.get.", JSONObject{
			"provider":        "windows-go",
			"mode":            "go-win32",
			"hostTransport":   "in-process",
			"nativeRuntime":   "go",
			"nativeHostRoute": true,
			"windowsStatus":   "unavailable",
			"includeText":     includeText,
			"textLogged":      false,
			"maxChars":        maxChars,
		}, true)
	}
	clipboard, ok := asObject(payload["clipboard"])
	if !ok {
		clipboard = JSONObject{}
	}
	mode := stringValue(payload["mode"], "go-win32")
	return Success(tool, startedAt, JSONObject{
		"clipboard": clipboard,
	}, JSONObject{
		"provider":        "windows-go",
		"textLogged":      false,
		"includeText":     includeText,
		"maxChars":        maxChars,
		"mode":            mode,
		"windowsStatus":   stringValue(payload["windowsStatus"], "available"),
		"hostTransport":   "in-process",
		"nativeRuntime":   "go",
		"nativeHostRoute": true,
	})
}

func (runtime *Runtime) clipboardSet(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	text, ok := args["text"].(string)
	if !ok {
		return Failure(tool, startedAt, "validation_failed", "clipboard.set requires text.", "Pass text as a string.", JSONObject{
			"provider":        "windows-go",
			"mode":            "go-win32",
			"hostTransport":   "in-process",
			"textLogged":      false,
			"wroteText":       false,
			"nativeRuntime":   "go",
			"nativeHostRoute": true,
		}, false)
	}
	textLength := clipboardTextLength(text)
	clipboard, err := writeClipboardText(runtime.env, text)
	if err != nil {
		return Failure(tool, startedAt, "provider_unavailable", "clipboard.set could not write clipboard text.", "Run from an interactive Windows session with clipboard access, then retry clipboard.set.", JSONObject{
			"provider":        "windows-go",
			"mode":            "go-win32",
			"hostTransport":   "in-process",
			"textLogged":      false,
			"wroteText":       false,
			"textLength":      textLength,
			"nativeRuntime":   "go",
			"nativeHostRoute": true,
			"error":           err.Error(),
		}, true)
	}
	return Success(tool, startedAt, JSONObject{"clipboard": clipboard}, JSONObject{
		"provider":        "windows-go",
		"mode":            "go-win32",
		"hostTransport":   "in-process",
		"textLogged":      false,
		"wroteText":       true,
		"textLength":      textLength,
		"nativeRuntime":   "go",
		"nativeHostRoute": true,
	})
}

func firstNonEmpty(values ...any) string {
	for _, value := range values {
		if text := strings.TrimSpace(stringValue(value, "")); text != "" {
			return text
		}
	}
	return ""
}

func targetWindowHandleHash(args JSONObject, query JSONObject) string {
	if handleHash := stringValue(args["windowHandleHash"], ""); handleHash != "" {
		return handleHash
	}
	return stringValue(query["windowHandleHash"], "")
}

func hasUiaSelector(query JSONObject) bool {
	for _, key := range []string{"name", "automationId", "controlType", "className"} {
		if strings.TrimSpace(stringValue(query[key], "")) != "" {
			return true
		}
	}
	return false
}

func uiaClickEligible(target JSONObject) bool {
	if target["isEnabled"] == false || target["isOffscreen"] == true {
		return false
	}
	patterns := stringSet(stringSlice(target["supportedPatterns"]))
	return patterns["Invoke"] || patterns["SelectionItem"]
}

func (runtime *Runtime) screenshotCapture(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	targetID := stringValue(args["targetId"], "")
	rememberedTarget, hasRememberedTarget := runtime.targets[targetID]
	windowHandleHash := stringValue(args["windowHandleHash"], "")
	if windowHandleHash == "" && hasRememberedTarget {
		windowHandleHash = stringValue(rememberedTarget["windowHandleHash"], "")
	}
	if targetID == "" && windowHandleHash == "" {
		return Failure(tool, startedAt, "validation_failed", "screenshot.capture requires targetId or windowHandleHash.", "Resolve a target or pass a current windowHandleHash before requesting capture.", JSONObject{
			"provider":         "capture-router",
			"captureReliable":  false,
			"fallbackRequired": true,
			"captureMethod":    "none",
			"targetRequired":   true,
			"nativeRuntime":    "go",
		}, false)
	}
	isDomTarget := strings.HasPrefix(targetID, "dom:")
	isMaaTarget := strings.HasPrefix(targetID, "maa:")
	if isDomTarget && !hasRememberedTarget {
		return Failure(tool, startedAt, "stale_target", "DOM screenshot target was not found in the runtime cache.", "Call target.resolve kind=dom immediately before screenshot.capture.", JSONObject{
			"provider":         "dom",
			"targetId":         targetID,
			"captureReliable":  false,
			"fallbackRequired": true,
			"captureMethod":    "none",
			"nativeRuntime":    "go",
		}, true)
	}
	if isMaaTarget && !hasRememberedTarget {
		return Failure(tool, startedAt, "stale_target", "Maa screenshot target was not found in the runtime cache.", "Call target.resolve with a Maa-routed target immediately before screenshot.capture.", JSONObject{
			"provider":         "maa",
			"targetId":         targetID,
			"captureReliable":  false,
			"fallbackRequired": true,
			"captureMethod":    "none",
			"nativeRuntime":    "go",
		}, true)
	}
	if targetID != "" && windowHandleHash == "" && !isDomTarget && !isMaaTarget {
		return Failure(tool, startedAt, "validation_failed", "Native Go screenshot.capture requires a target with windowHandleHash or an explicit windowHandleHash.", "Pass a windowHandleHash from window.list/window.active. Semantic target capture requires a native Go capture-route port before it can run.", JSONObject{
			"provider":         "capture-router",
			"targetId":         targetID,
			"captureReliable":  false,
			"fallbackRequired": true,
			"captureMethod":    "none",
			"nativeStatus":     "host-window-only",
			"nativeRuntime":    "go",
		}, false)
	}

	now := NowMS()
	elapsed := now - runtime.lastScreenshotAt
	if runtime.lastScreenshotAt > 0 && elapsed < screenshotMinIntervalMS {
		return Failure(tool, startedAt, "budget_exceeded", "Screenshot capture is throttled to at least 1000 ms between captures.", "Wait before retrying, or reuse the previous artifact.", JSONObject{
			"minIntervalMs":   screenshotMinIntervalMS,
			"elapsedMs":       elapsed,
			"nativeRuntime":   "go",
			"captureMethod":   "none",
			"windowState":     "unknown",
			"captureReliable": false,
		}, true)
	}

	artifactID := "screenshot_" + TraceID()
	artifactDir := filepath.Join(runtimeDir(runtime.env), "artifacts")
	if err := os.MkdirAll(artifactDir, 0o755); err != nil {
		return Failure(tool, startedAt, "provider_unavailable", err.Error(), "Check WINDOWS_CONTROL_MCP_RUNTIME_DIR permissions.", JSONObject{
			"provider":         "capture-router",
			"artifactDir":      artifactDir,
			"captureReliable":  false,
			"fallbackRequired": true,
			"nativeRuntime":    "go",
		}, true)
	}
	artifactPath := filepath.Join(artifactDir, artifactID+".png")

	if isDomTarget {
		payload, err := domCapture(runtime.env, rememberedTarget, artifactPath)
		if err != nil {
			evidence := JSONObject{
				"provider":         "dom",
				"artifactPath":     artifactPath,
				"targetId":         targetID,
				"windowState":      "unknown",
				"captureMethod":    "none",
				"captureReliable":  false,
				"fallbackRequired": true,
				"nativeRuntime":    "go",
			}
			addObjectFields(evidence, domErrorEvidence(err))
			return Failure(tool, startedAt, domErrorCode(err, "provider_unavailable"), err.Error(), "Start the DOM/CDP provider, re-resolve the target, or refine page constraints.", evidence, true)
		}
		runtime.lastScreenshotAt = now
		fileInfo, statErr := os.Stat(artifactPath)
		bytes := numberValue(payload["bytes"], 0)
		if statErr == nil {
			bytes = float64(fileInfo.Size())
		}
		data := JSONObject{
			"artifactRef":      "wcm-artifact://" + artifactID,
			"artifactPath":     artifactPath,
			"bytes":            bytes,
			"windowState":      stringValue(payload["windowState"], "content-captured"),
			"captureMethod":    stringValue(payload["captureMethod"], "cdp-page-capture"),
			"captureReliable":  payload["captureReliable"] == true,
			"stalenessMs":      0,
			"fallbackRequired": payload["fallbackRequired"] == true,
			"providerEvidence": JSONObject{
				"provider":         "dom",
				"mode":             stringValue(payload["mode"], "cdp"),
				"bounds":           JSONObject{"left": payload["left"], "top": payload["top"], "width": payload["width"], "height": payload["height"]},
				"windowHandleHash": nil,
				"targetId":         targetID,
				"fallbackRequired": payload["fallbackRequired"] == true,
				"page":             nullable(payload["page"]),
			},
		}
		return Success(tool, startedAt, data, JSONObject{
			"provider":         "dom",
			"artifactRef":      "wcm-artifact://" + artifactID,
			"artifactPath":     artifactPath,
			"captureReliable":  payload["captureReliable"] == true,
			"captureMethod":    stringValue(payload["captureMethod"], "cdp-page-capture"),
			"windowState":      stringValue(payload["windowState"], "content-captured"),
			"fallbackRequired": payload["fallbackRequired"] == true,
			"mode":             stringValue(payload["mode"], "cdp"),
			"nativeRuntime":    "go",
			"targetId":         targetID,
		})
	}

	if isMaaTarget {
		payload, err := maaCapture(rememberedTarget, artifactPath, runtime.env)
		if err != nil {
			evidence := JSONObject{
				"provider":         "maa",
				"artifactPath":     artifactPath,
				"targetId":         targetID,
				"windowState":      "unknown",
				"captureMethod":    "none",
				"captureReliable":  false,
				"fallbackRequired": true,
				"nativeRuntime":    "go",
			}
			addObjectFields(evidence, maaErrorEvidence(err))
			return Failure(tool, startedAt, maaErrorCode(err, "provider_unavailable"), err.Error(), "Check Maa provider health, enable WINDOWS_CONTROL_MCP_MAA_MOCK=1 for smoke, or configure a native Maa controller after the Go binding is ported.", evidence, true)
		}
		runtime.lastScreenshotAt = now
		fileInfo, statErr := os.Stat(artifactPath)
		bytes := numberValue(payload["bytes"], 0)
		if statErr == nil {
			bytes = float64(fileInfo.Size())
		}
		data := JSONObject{
			"artifactRef":      "wcm-artifact://" + artifactID,
			"artifactPath":     artifactPath,
			"bytes":            bytes,
			"windowState":      stringValue(payload["windowState"], "visible"),
			"captureMethod":    stringValue(payload["captureMethod"], "maa-mock-background"),
			"captureReliable":  payload["captureReliable"] == true,
			"stalenessMs":      0,
			"fallbackRequired": payload["fallbackRequired"] == true || payload["captureReliable"] != true,
			"providerEvidence": JSONObject{
				"provider":         "maa",
				"mode":             stringValue(payload["mode"], "mock"),
				"bounds":           rememberedTarget["bounds"],
				"windowHandleHash": nullableString(windowHandleHash),
				"targetId":         targetID,
				"fallbackRequired": payload["fallbackRequired"] == true || payload["captureReliable"] != true,
			},
		}
		return Success(tool, startedAt, data, JSONObject{
			"provider":         "maa",
			"artifactRef":      "wcm-artifact://" + artifactID,
			"artifactPath":     artifactPath,
			"captureReliable":  payload["captureReliable"] == true,
			"captureMethod":    stringValue(payload["captureMethod"], "maa-mock-background"),
			"windowState":      stringValue(payload["windowState"], "visible"),
			"fallbackRequired": payload["fallbackRequired"] == true || payload["captureReliable"] != true,
			"mode":             stringValue(payload["mode"], "mock"),
			"nativeRuntime":    "go",
			"targetId":         targetID,
		})
	}

	payload, err := nativeScreenshotCaptureProvider(windowHandleHash, artifactPath)
	if err != nil {
		code := "provider_unavailable"
		nextAction := "Run this tool on Windows, then retry with a current windowHandleHash."
		if hostErr := (*HostCommandError)(nil); errors.As(err, &hostErr) {
			code = hostErr.Code
			if code == "target_not_found" || code == "validation_failed" {
				nextAction = "Refresh window.list/window.active and retry with a current windowHandleHash."
			}
		}
		return Failure(tool, startedAt, code, err.Error(), nextAction, JSONObject{
			"provider":         "windows-go",
			"mode":             "go-win32",
			"artifactPath":     artifactPath,
			"targetId":         nullableString(targetID),
			"windowHandleHash": nullableString(windowHandleHash),
			"windowState":      "unknown",
			"captureMethod":    "none",
			"captureReliable":  false,
			"fallbackRequired": true,
			"hostTransport":    "in-process",
			"nativeRuntime":    "go",
			"nativeHostRoute":  true,
		}, true)
	}

	runtime.lastScreenshotAt = now
	fileInfo, statErr := os.Stat(artifactPath)
	bytes := numberValue(payload["bytes"], 0)
	if statErr == nil {
		bytes = float64(fileInfo.Size())
	}
	provider := stringValue(payload["provider"], "windows-go")
	mode := stringValue(payload["mode"], "go-win32")
	captureMethod := stringValue(payload["captureMethod"], "desktop-copy-from-screen-target-visible")
	captureReliable := payload["captureReliable"] == true
	fallbackRequired := payload["fallbackRequired"] == true || !captureReliable
	windowState := stringValue(payload["windowState"], "visible")
	hostWindowHash := stringValue(payload["windowHandleHash"], windowHandleHash)
	data := JSONObject{
		"artifactRef":      "wcm-artifact://" + artifactID,
		"artifactPath":     artifactPath,
		"bytes":            bytes,
		"windowState":      windowState,
		"captureMethod":    captureMethod,
		"captureReliable":  captureReliable,
		"stalenessMs":      0,
		"fallbackRequired": fallbackRequired,
		"providerEvidence": JSONObject{
			"provider":         provider,
			"mode":             mode,
			"bounds":           JSONObject{"left": payload["left"], "top": payload["top"], "width": payload["width"], "height": payload["height"]},
			"windowHandleHash": nullableString(hostWindowHash),
			"targetId":         nullableString(targetID),
			"fallbackRequired": fallbackRequired,
		},
	}
	return Success(tool, startedAt, data, JSONObject{
		"provider":         provider,
		"artifactRef":      "wcm-artifact://" + artifactID,
		"artifactPath":     artifactPath,
		"captureReliable":  captureReliable,
		"captureMethod":    captureMethod,
		"windowState":      windowState,
		"fallbackRequired": fallbackRequired,
		"mode":             mode,
		"windowsStatus":    stringValue(payload["windowsStatus"], "available"),
		"hostTransport":    "in-process",
		"nativeRuntime":    "go",
		"nativeHostRoute":  true,
		"windowHandleHash": nullableString(hostWindowHash),
	})
}

func (runtime *Runtime) targetResolve(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	kind := stringValue(args["kind"], "")
	query, _ := asObject(args["query"])
	if query == nil {
		query = JSONObject{}
	}
	switch kind {
	case "point":
		x := numberValue(query["x"], nan())
		y := numberValue(query["y"], nan())
		guard, _ := asObject(args["guardBounds"])
		windowHandleHash := targetWindowHandleHash(args, query)
		left := numberValue(guard["left"], nan())
		top := numberValue(guard["top"], nan())
		width := numberValue(guard["width"], nan())
		height := numberValue(guard["height"], nan())
		if !allFinite(x, y, left, top, width, height) {
			return Failure(tool, startedAt, "validation_failed", "Point targets require query.x/query.y and guardBounds.", "Provide explicit point coordinates and a guardBounds rectangle.", JSONObject{
				"provider":      "point-guard",
				"nativeRuntime": "go",
			}, false)
		}
		if x < left || y < top || x > left+width || y > top+height {
			return Failure(tool, startedAt, "validation_failed", "Point target is outside guardBounds.", "Choose a point inside the guarded target bounds.", JSONObject{
				"provider":      "point-guard",
				"guardBounds":   guard,
				"nativeRuntime": "go",
			}, false)
		}
		targetID := "point:" + strconv.Itoa(int(round(x))) + ":" + strconv.Itoa(int(round(y))) + ":" + TraceID()
		data := JSONObject{
			"targetId":          targetID,
			"route":             "guarded-point",
			"bounds":            JSONObject{"left": x, "top": y, "width": 1, "height": 1},
			"confidence":        1,
			"stalenessMs":       0,
			"revalidationToken": TraceID(),
			"actionEligible":    false,
			"windowHandleHash":  nullableString(windowHandleHash),
			"targetWindowEvidence": JSONObject{
				"captureReliable":  false,
				"windowHandleHash": nullableString(windowHandleHash),
				"reason":           "Coordinate targets require intrusive pointer capability for action.",
			},
		}
		runtime.targets[targetID] = data
		return Success(tool, startedAt, data, JSONObject{
			"provider":      "point-guard",
			"guardBounds":   guard,
			"nativeRuntime": "go",
		})
	case "window-region":
		bounds, _ := asObject(args["bounds"])
		windowHandleHash := targetWindowHandleHash(args, query)
		left := numberValue(bounds["left"], nan())
		top := numberValue(bounds["top"], nan())
		width := numberValue(bounds["width"], nan())
		height := numberValue(bounds["height"], nan())
		if !allFinite(left, top, width, height) {
			return Failure(tool, startedAt, "validation_failed", "window-region targets require bounds.", "Provide left, top, width, and height.", JSONObject{
				"provider":      "region-guard",
				"nativeRuntime": "go",
			}, false)
		}
		if isMaaWindowRegionResolve(args, query) {
			maaQuery := cloneObject(query)
			maaQuery["bounds"] = bounds
			target, err := maaResolveWindowRegion(maaQuery, runtime.env)
			if err != nil {
				evidence := JSONObject{
					"provider":          "maa",
					"rawHandleRedacted": true,
					"query":             maaQuery,
					"nativeRuntime":     "go",
				}
				addObjectFields(evidence, maaErrorEvidence(err))
				return Failure(tool, startedAt, maaErrorCode(err, "provider_unavailable"), err.Error(), "Use a current window title/className, enable Maa mock for smoke, or fall back to a preview-only region target.", evidence, true)
			}
			targetID := stringValue(target["targetId"], "")
			data := JSONObject{
				"targetId":          targetID,
				"route":             target["route"],
				"bounds":            target["bounds"],
				"confidence":        numberValue(target["confidence"], 1),
				"stalenessMs":       numberValue(target["stalenessMs"], 0),
				"revalidationToken": TraceID(),
				"actionEligible":    maaLowImpactActionEnabled(runtime.env),
				"captureMethod":     target["captureMethod"],
				"captureReliable":   target["captureReliable"] == true,
				"fallbackRequired":  target["fallbackRequired"] == true,
				"windowHandleHash":  nullableString(stringValue(target["windowHandleHash"], "")),
				"targetWindowEvidence": JSONObject{
					"captureReliable":  target["captureReliable"] == true,
					"provider":         "maa",
					"windowTitle":      nullable(target["windowTitle"]),
					"className":        nullable(target["className"]),
					"windowHandleHash": nullableString(stringValue(target["windowHandleHash"], "")),
				},
				"maa": JSONObject{
					"route":            target["route"],
					"mode":             target["mode"],
					"windowTitle":      nullable(target["windowTitle"]),
					"className":        nullable(target["className"]),
					"windowHandleHash": nullableString(stringValue(target["windowHandleHash"], "")),
				},
			}
			runtime.targets[targetID] = data
			return Success(tool, startedAt, data, JSONObject{
				"provider":          "maa",
				"route":             target["route"],
				"mode":              stringValue(target["mode"], "unknown"),
				"rawHandleRedacted": true,
				"nativeRuntime":     "go",
			})
		}
		targetID := "region:" + TraceID()
		data := JSONObject{
			"targetId":          targetID,
			"route":             "window-region",
			"bounds":            bounds,
			"confidence":        1,
			"stalenessMs":       0,
			"revalidationToken": TraceID(),
			"actionEligible":    false,
			"windowHandleHash":  nullableString(windowHandleHash),
			"targetWindowEvidence": JSONObject{
				"captureReliable":  false,
				"windowHandleHash": nullableString(windowHandleHash),
				"reason":           "Region targets are preview-only unless a semantic provider revalidates them.",
			},
		}
		runtime.targets[targetID] = data
		return Success(tool, startedAt, data, JSONObject{
			"provider":      "region-guard",
			"bounds":        bounds,
			"nativeRuntime": "go",
		})
	case "dom":
		domTool := ToolByName["dom.find"]
		if !IsToolEnabled(domTool, runtime.env) {
			return Failure(tool, startedAt, "provider_unavailable", "DOM provider is disabled.", "Set WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER=1 and WINDOWS_CONTROL_MCP_CDP_ENDPOINT for a trusted profile.", JSONObject{
				"provider":           "dom",
				"query":              query,
				"endpointConfigured": runtime.env["WINDOWS_CONTROL_MCP_CDP_ENDPOINT"] != "",
				"automationProfile":  ResolveAutomationProfile(runtime.env),
				"nativeRuntime":      "go",
			}, true)
		}
		target, err := domFindTarget(runtime.env, query)
		if err != nil {
			evidence := JSONObject{
				"provider":           "dom",
				"query":              query,
				"endpointConfigured": runtime.env["WINDOWS_CONTROL_MCP_CDP_ENDPOINT"] != "",
				"automationProfile":  ResolveAutomationProfile(runtime.env),
				"nativeRuntime":      "go",
			}
			addObjectFields(evidence, domErrorEvidence(err))
			return Failure(tool, startedAt, domErrorCode(err, "target_not_found"), err.Error(), "Check provider.health for DOM/CDP status, then refine selector/text/role or add pageId/pageUrl/pageTitle.", evidence, true)
		}
		targetID := stringValue(target["targetId"], "")
		data := cloneObject(target)
		data["targetId"] = targetID
		data["route"] = "dom"
		data["bounds"] = nullable(target["bounds"])
		data["confidence"] = 0.95
		data["stalenessMs"] = 0
		data["revalidationToken"] = TraceID()
		data["actionEligible"] = true
		data["targetWindowEvidence"] = JSONObject{"captureReliable": true, "provider": "dom", "page": nullable(target["page"])}
		data["dom"] = cloneObject(target)
		runtime.targets[targetID] = data
		return Success(tool, startedAt, data, JSONObject{
			"provider":           "dom",
			"query":              query,
			"endpointConfigured": true,
			"nativeRuntime":      "go",
		})
	case "uia":
		if !hasUiaSelector(query) {
			return Failure(tool, startedAt, "validation_failed", "UIA targets require name, automationId, controlType, or className.", "Provide a bounded UIA selector; use windowHandleHash only to scope an otherwise specific query.", JSONObject{
				"provider":        "windows-go",
				"mode":            "go-win32",
				"hostTransport":   "in-process",
				"query":           query,
				"nativeRuntime":   "go",
				"nativeHostRoute": true,
			}, false)
		}
		timeoutMs := clampInt(int(numberValue(args["timeoutMs"], 800)), 50, 5000)
		payload, err := nativeUiaFindProvider(query, timeoutMs)
		if err != nil {
			code := "provider_unavailable"
			if hostErr := (*HostCommandError)(nil); errors.As(err, &hostErr) {
				code = hostErr.Code
			}
			return Failure(tool, startedAt, code, err.Error(), "Check provider.health for Windows availability, then refine name/automationId/controlType/className.", JSONObject{
				"provider":        "windows-go",
				"mode":            "go-win32",
				"query":           query,
				"hostTransport":   "in-process",
				"nativeRuntime":   "go",
				"nativeHostRoute": true,
			}, true)
		}
		target, ok := asObject(payload["target"])
		if !ok {
			return Failure(tool, startedAt, "provider_unavailable", "Go native UIA-compatible provider returned an invalid target payload.", "Check provider.health and rerun target.resolve.", JSONObject{
				"provider":        "windows-go",
				"mode":            "go-win32",
				"query":           query,
				"hostTransport":   "in-process",
				"nativeRuntime":   "go",
				"nativeHostRoute": true,
			}, true)
		}
		targetID := stringValue(target["targetId"], "")
		if targetID == "" {
			targetID = "uia:" + TraceID()
			target["targetId"] = targetID
		}
		scopedWindowHandleHash := stringValue(target["windowHandleHash"], "")
		if scopedWindowHandleHash == "" {
			scopedWindowHandleHash = stringValue(query["windowHandleHash"], "")
		}
		captureReliable := scopedWindowHandleHash != ""
		targetWindowEvidence := JSONObject{
			"captureReliable":  captureReliable,
			"provider":         "windows-go",
			"windowHandleHash": nullableString(scopedWindowHandleHash),
			"targetScope":      stringValue(target["targetScope"], map[bool]string{true: "window", false: "foreground-or-root"}[captureReliable]),
			"rootScope":        nullableString(stringValue(target["rootScope"], "")),
		}
		data := JSONObject{
			"targetId":               targetID,
			"route":                  "uia",
			"bounds":                 target["bounds"],
			"confidence":             0.9,
			"stalenessMs":            0,
			"revalidationToken":      TraceID(),
			"actionEligible":         uiaClickEligible(target),
			"targetWindowEvidence":   targetWindowEvidence,
			"query":                  cloneObject(query),
			"uia":                    target,
			"windowHandleHash":       nullableString(scopedWindowHandleHash),
			"runtimeIdHash":          nullableString(stringValue(target["runtimeIdHash"], "")),
			"supportedPatternsCount": len(stringSlice(target["supportedPatterns"])),
		}
		runtime.targets[targetID] = data
		return Success(tool, startedAt, data, JSONObject{
			"provider":        "windows-go",
			"route":           "uia",
			"mode":            stringValue(payload["mode"], "go-win32"),
			"latencyMs":       payload["latencyMs"],
			"query":           query,
			"hostTransport":   "in-process",
			"nativeRuntime":   "go",
			"nativeHostRoute": true,
		})
	case "text", "image":
		var target JSONObject
		var err error
		if kind == "text" {
			target, err = maaResolveText(query, runtime.env)
		} else {
			target, err = maaResolveImage(query, runtime.env)
		}
		if err != nil {
			evidence := JSONObject{
				"provider":      "maa",
				"query":         query,
				"nativeRuntime": "go",
			}
			addObjectFields(evidence, maaErrorEvidence(err))
			return Failure(tool, startedAt, maaErrorCode(err, "provider_unavailable"), err.Error(), "Install/enable Maa provider, configure a Maa controller, or use WINDOWS_CONTROL_MCP_MAA_MOCK=1 for smoke validation.", evidence, true)
		}
		targetID := stringValue(target["targetId"], "")
		data := JSONObject{
			"targetId":          targetID,
			"route":             target["route"],
			"bounds":            target["bounds"],
			"confidence":        numberValue(target["confidence"], 0.8),
			"stalenessMs":       numberValue(target["stalenessMs"], 0),
			"revalidationToken": TraceID(),
			"actionEligible":    maaLowImpactActionEnabled(runtime.env),
			"captureMethod":     target["captureMethod"],
			"captureReliable":   target["captureReliable"] == true,
			"fallbackRequired":  target["fallbackRequired"] == true,
			"targetWindowEvidence": JSONObject{
				"captureReliable":  target["captureReliable"] == true,
				"provider":         "maa",
				"windowHandleHash": nullableString(firstNonEmpty(target["windowHandleHash"], query["windowHandleHash"])),
			},
			"maa": target,
		}
		runtime.targets[targetID] = data
		return Success(tool, startedAt, data, JSONObject{
			"provider":      "maa",
			"route":         target["route"],
			"mode":          stringValue(target["mode"], "unknown"),
			"query":         query,
			"nativeRuntime": "go",
		})
	default:
		return Failure(tool, startedAt, "validation_failed", "Unsupported native Go target kind: "+kind+".", "Use kind point, window-region, dom, uia, text, or image in the native Go path. Remaining semantic providers require native provider ports before execution.", JSONObject{
			"kind":          kind,
			"nativeStatus":  "partial-target-resolver",
			"nativeRuntime": "go",
		}, false)
	}
}

func (runtime *Runtime) targetPreview(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	targetID := stringValue(args["targetId"], "")
	if args["includeScreenshot"] == true {
		return Failure(tool, startedAt, "validation_failed", "target.preview includeScreenshot is unsupported.", "Use screenshot.capture with targetId or windowHandleHash for screenshot evidence.", JSONObject{
			"targetId":      targetID,
			"nativeRuntime": "go",
		}, false)
	}
	if targetID == "" {
		return Failure(tool, startedAt, "target_not_found", "Target preview requires a current resolved target id.", "Call target.resolve immediately before target.preview.", JSONObject{"nativeRuntime": "go"}, false)
	}
	target, ok := runtime.targets[targetID]
	if !ok {
		if strings.HasPrefix(targetID, "dom:") {
			return Failure(tool, startedAt, "stale_target", "DOM target preview requires a current resolved target id.", "Call target.resolve kind=dom immediately before target.preview.", JSONObject{
				"provider":      "dom",
				"targetId":      targetID,
				"nativeRuntime": "go",
			}, true)
		}
		if strings.HasPrefix(targetID, "point:") {
			parts := strings.Split(targetID, ":")
			if len(parts) >= 3 {
				x := numberValueString(parts[1], 0)
				y := numberValueString(parts[2], 0)
				return Success(tool, startedAt, JSONObject{
					"targetId":              targetID,
					"bounds":                JSONObject{"left": x, "top": y, "width": 1, "height": 1},
					"screenshotArtifactRef": nil,
					"providerEvidence":      JSONObject{"captureReliable": false, "captureMethod": "none", "previewOnly": true},
				}, JSONObject{"provider": "point-guard", "includeScreenshot": false, "nativeRuntime": "go"})
			}
		}
		if strings.HasPrefix(targetID, "maa:") {
			return Failure(tool, startedAt, "stale_target", "Maa target preview requires a current resolved target id.", "Call target.resolve with a Maa-routed target immediately before target.preview.", JSONObject{
				"provider":      "maa",
				"targetId":      targetID,
				"nativeRuntime": "go",
			}, true)
		}
		return Failure(tool, startedAt, "target_not_found", "Target preview requires a current resolved target id.", "Call target.resolve immediately before target.preview.", JSONObject{
			"targetId":      targetID,
			"nativeRuntime": "go",
		}, false)
	}
	if strings.HasPrefix(targetID, "maa:") {
		maa := objectValue(target["maa"])
		providerEvidence := JSONObject{
			"captureReliable":   target["captureReliable"] == true,
			"captureMethod":     firstNonEmpty(target["captureMethod"], target["route"], "maa"),
			"previewOnly":       true,
			"mode":              stringValue(maa["mode"], "unknown"),
			"windowHandleHash":  nullableString(stringValue(target["windowHandleHash"], "")),
			"rawHandleRedacted": true,
		}
		return Success(tool, startedAt, JSONObject{
			"targetId":              targetID,
			"bounds":                target["bounds"],
			"screenshotArtifactRef": nil,
			"providerEvidence":      providerEvidence,
		}, JSONObject{"provider": "maa", "includeScreenshot": false, "rawHandleRedacted": true, "nativeRuntime": "go"})
	}
	provider := "region-guard"
	if strings.HasPrefix(targetID, "point:") {
		provider = "point-guard"
	} else if strings.HasPrefix(targetID, "uia:") {
		provider = "windows-go"
	} else if strings.HasPrefix(targetID, "dom:") {
		provider = "dom"
	}
	providerEvidence, ok := asObject(target["targetWindowEvidence"])
	if !ok {
		providerEvidence = JSONObject{"captureReliable": false, "captureMethod": "none", "previewOnly": true}
	} else {
		providerEvidence = cloneObject(providerEvidence)
	}
	providerEvidence["previewOnly"] = true
	return Success(tool, startedAt, JSONObject{
		"targetId":              targetID,
		"bounds":                target["bounds"],
		"screenshotArtifactRef": nil,
		"providerEvidence":      providerEvidence,
	}, JSONObject{"provider": provider, "includeScreenshot": false, "nativeRuntime": "go"})
}

func (runtime *Runtime) actionClick(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	targetID := stringValue(args["targetId"], "")
	if targetID == "" {
		return Failure(tool, startedAt, "validation_failed", "action.click requires targetId.", "Resolve a target first, then pass targetId.", JSONObject{"nativeRuntime": "go"}, false)
	}
	if strings.HasPrefix(targetID, "maa:") {
		target, ok := runtime.targets[targetID]
		if !ok {
			return Failure(tool, startedAt, "stale_target", "Maa click target was not found in the runtime cache.", "Call target.resolve kind=text or kind=image immediately before action.click.", JSONObject{
				"provider":      "maa",
				"targetId":      targetID,
				"nativeRuntime": "go",
			}, true)
		}
		if !maaLowImpactActionEnabled(runtime.env) {
			return Failure(tool, startedAt, "capability_disabled", "Maa low-impact action route is disabled.", "Set WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION=1 only for a trusted profile, then retry.", JSONObject{
				"provider":          "maa",
				"targetId":          targetID,
				"enableEnv":         "WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION",
				"automationProfile": ResolveAutomationProfile(runtime.env),
				"nativeRuntime":     "go",
			}, true)
		}
		action, err := maaClick(target, runtime.env)
		if err != nil {
			evidence := JSONObject{"provider": "maa", "targetId": targetID, "pointerMoved": false, "foregroundChanged": false, "nativeRuntime": "go"}
			addObjectFields(evidence, maaErrorEvidence(err))
			return Failure(tool, startedAt, maaErrorCode(err, "provider_unavailable"), err.Error(), "Check Maa provider health and re-resolve the target before retrying.", evidence, true)
		}
		return Success(tool, startedAt, JSONObject{
			"action":   action,
			"route":    "maa",
			"targetId": targetID,
		}, JSONObject{
			"provider":          "maa",
			"targetId":          targetID,
			"pointerMoved":      false,
			"foregroundChanged": false,
			"mode":              stringValue(action["mode"], "unknown"),
			"nativeRuntime":     "go",
		})
	}
	if strings.HasPrefix(targetID, "point:") || strings.HasPrefix(targetID, "region:") {
		return Failure(tool, startedAt, "intrusive_fallback_required", "This target can only be clicked through an intrusive pointer fallback.", "Use a UIA/DOM semantic target, or explicitly enable pointer fallback in a trusted profile.", JSONObject{
			"provider":      "action-router",
			"targetId":      targetID,
			"pointerMoved":  false,
			"nativeRuntime": "go",
		}, true)
	}
	if strings.HasPrefix(targetID, "dom:") {
		target, ok := runtime.targets[targetID]
		if !ok {
			return Failure(tool, startedAt, "stale_target", "DOM click target was not found in the runtime cache.", "Call target.resolve kind=dom immediately before action.click.", JSONObject{
				"provider":      "dom",
				"targetId":      targetID,
				"nativeRuntime": "go",
			}, true)
		}
		action, err := domClick(runtime.env, target)
		if err != nil {
			evidence := JSONObject{"provider": "dom", "targetId": targetID, "pointerMoved": false, "foregroundChanged": false, "nativeRuntime": "go"}
			addObjectFields(evidence, domErrorEvidence(err))
			return Failure(tool, startedAt, domErrorCode(err, "provider_unavailable"), err.Error(), "Check DOM provider health and re-resolve the target before retrying.", evidence, true)
		}
		return Success(tool, startedAt, JSONObject{
			"action":   action,
			"route":    "dom",
			"targetId": targetID,
		}, JSONObject{
			"provider":          "dom",
			"targetId":          targetID,
			"pointerMoved":      false,
			"foregroundChanged": false,
			"mode":              "cdp",
			"nativeRuntime":     "go",
		})
	}
	if strings.HasPrefix(targetID, "uia:") {
		target, ok := runtime.targets[targetID]
		if !ok {
			return Failure(tool, startedAt, "stale_target", "UIA click target was not found in the runtime cache.", "Call target.resolve kind=uia immediately before action.click.", JSONObject{
				"provider":        "windows-go",
				"targetId":        targetID,
				"hostTransport":   "in-process",
				"nativeRuntime":   "go",
				"nativeHostRoute": true,
			}, true)
		}
		timeoutMs := clampInt(int(numberValue(args["timeoutMs"], 800)), 50, 5000)
		payload, err := nativeUiaInvokeProvider(target, timeoutMs)
		if err != nil {
			code := "provider_unavailable"
			if hostErr := (*HostCommandError)(nil); errors.As(err, &hostErr) {
				code = hostErr.Code
			}
			return Failure(tool, startedAt, code, err.Error(), "Re-resolve the UIA target and retry, or use an explicit fallback when only intrusive input remains.", JSONObject{
				"provider":          "windows-go",
				"targetId":          targetID,
				"pointerMoved":      false,
				"foregroundChanged": false,
				"mode":              "go-win32",
				"hostTransport":     "in-process",
				"nativeRuntime":     "go",
				"nativeHostRoute":   true,
			}, true)
		}
		pattern := nullableString(stringValue(payload["pattern"], ""))
		action := JSONObject{
			"type":              "click",
			"provider":          "windows-go",
			"route":             "uia",
			"targetId":          targetID,
			"pattern":           pattern,
			"pointerMoved":      false,
			"foregroundChanged": false,
		}
		return Success(tool, startedAt, JSONObject{
			"action":   action,
			"route":    "uia",
			"targetId": targetID,
		}, JSONObject{
			"provider":          "windows-go",
			"targetId":          targetID,
			"pattern":           pattern,
			"pointerMoved":      false,
			"foregroundChanged": false,
			"mode":              stringValue(payload["mode"], "go-win32"),
			"hostTransport":     "in-process",
			"nativeRuntime":     "go",
			"nativeHostRoute":   true,
		})
	}
	return Failure(tool, startedAt, "provider_unavailable", "No native Go low-impact click provider is available for this target.", "Resolve a native point/window-region target for preview-only validation, or port the required semantic provider before execution.", JSONObject{
		"targetId":      targetID,
		"nativeStatus":  "partial-action-router",
		"nativeRuntime": "go",
	}, true)
}

func (runtime *Runtime) actionScroll(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	targetID := stringValue(args["targetId"], "")
	if targetID == "" {
		return Failure(tool, startedAt, "validation_failed", "action.scroll requires targetId.", "Resolve a target first, then pass targetId and direction.", JSONObject{"nativeRuntime": "go"}, false)
	}
	direction := stringValue(args["direction"], "down")
	amount := boundedInt(args["amount"], 3, 1, 20)
	if strings.HasPrefix(targetID, "maa:") {
		target, ok := runtime.targets[targetID]
		if !ok {
			return Failure(tool, startedAt, "stale_target", "Maa scroll target was not found in the runtime cache.", "Call target.resolve kind=text or kind=image immediately before action.scroll.", JSONObject{
				"provider":      "maa",
				"targetId":      targetID,
				"direction":     direction,
				"nativeRuntime": "go",
			}, true)
		}
		if !maaLowImpactActionEnabled(runtime.env) {
			return Failure(tool, startedAt, "capability_disabled", "Maa low-impact action route is disabled.", "Set WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION=1 only for a trusted profile, then retry.", JSONObject{
				"provider":          "maa",
				"targetId":          targetID,
				"direction":         direction,
				"enableEnv":         "WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION",
				"automationProfile": ResolveAutomationProfile(runtime.env),
				"nativeRuntime":     "go",
			}, true)
		}
		action, err := maaScroll(target, direction, amount, runtime.env)
		if err != nil {
			evidence := JSONObject{"provider": "maa", "targetId": targetID, "direction": direction, "amount": amount, "pointerMoved": false, "foregroundChanged": false, "nativeRuntime": "go"}
			addObjectFields(evidence, maaErrorEvidence(err))
			return Failure(tool, startedAt, maaErrorCode(err, "provider_unavailable"), err.Error(), "Check Maa provider health and re-resolve the target before retrying.", evidence, true)
		}
		return Success(tool, startedAt, JSONObject{
			"action":   action,
			"route":    "maa",
			"targetId": targetID,
		}, JSONObject{
			"provider":          "maa",
			"targetId":          targetID,
			"direction":         direction,
			"amount":            amount,
			"pointerMoved":      false,
			"foregroundChanged": false,
			"mode":              stringValue(action["mode"], "unknown"),
			"nativeRuntime":     "go",
		})
	}
	if strings.HasPrefix(targetID, "point:") || strings.HasPrefix(targetID, "region:") {
		return Failure(tool, startedAt, "intrusive_fallback_required", "No low-impact scroll provider is available for this target in the lightweight runtime.", "Use UIA ScrollPattern, DOM scroll, or explicitly enable intrusive wheel fallback in a trusted profile.", JSONObject{
			"provider":      "action-router",
			"targetId":      targetID,
			"direction":     direction,
			"pointerMoved":  false,
			"nativeRuntime": "go",
		}, true)
	}
	if strings.HasPrefix(targetID, "dom:") {
		target, ok := runtime.targets[targetID]
		if !ok {
			return Failure(tool, startedAt, "stale_target", "DOM scroll target was not found in the runtime cache.", "Call target.resolve kind=dom immediately before action.scroll.", JSONObject{
				"provider":      "dom",
				"targetId":      targetID,
				"direction":     direction,
				"nativeRuntime": "go",
			}, true)
		}
		action, err := domScroll(runtime.env, target, direction, amount)
		if err != nil {
			evidence := JSONObject{"provider": "dom", "targetId": targetID, "direction": direction, "amount": amount, "pointerMoved": false, "foregroundChanged": false, "nativeRuntime": "go"}
			addObjectFields(evidence, domErrorEvidence(err))
			return Failure(tool, startedAt, domErrorCode(err, "provider_unavailable"), err.Error(), "Check DOM provider health and re-resolve the target before retrying.", evidence, true)
		}
		actualDirection := stringValue(action["direction"], direction)
		actualAmount := int(numberValue(action["amount"], float64(amount)))
		return Success(tool, startedAt, JSONObject{
			"action":   action,
			"route":    "dom",
			"targetId": targetID,
		}, JSONObject{
			"provider":          "dom",
			"targetId":          targetID,
			"direction":         actualDirection,
			"amount":            actualAmount,
			"pointerMoved":      false,
			"foregroundChanged": false,
			"mode":              "cdp",
			"nativeRuntime":     "go",
		})
	}
	if strings.HasPrefix(targetID, "uia:") {
		target, ok := runtime.targets[targetID]
		if !ok {
			return Failure(tool, startedAt, "stale_target", "UIA scroll target was not found in the runtime cache.", "Call target.resolve kind=uia immediately before action.scroll.", JSONObject{
				"provider":        "windows-go",
				"targetId":        targetID,
				"direction":       direction,
				"hostTransport":   "in-process",
				"nativeRuntime":   "go",
				"nativeHostRoute": true,
			}, true)
		}
		timeoutMs := clampInt(int(numberValue(args["timeoutMs"], 800)), 50, 5000)
		payload, err := nativeUiaScrollProvider(target, direction, amount, timeoutMs)
		if err != nil {
			code := "provider_unavailable"
			if hostErr := (*HostCommandError)(nil); errors.As(err, &hostErr) {
				code = hostErr.Code
			}
			return Failure(tool, startedAt, code, err.Error(), "Re-resolve a UIA ScrollPattern target, or explicitly enable an intrusive wheel fallback in a trusted profile.", JSONObject{
				"provider":          "windows-go",
				"targetId":          targetID,
				"direction":         direction,
				"amount":            amount,
				"pointerMoved":      false,
				"foregroundChanged": false,
				"mode":              "go-win32",
				"hostTransport":     "in-process",
				"nativeRuntime":     "go",
				"nativeHostRoute":   true,
			}, true)
		}
		pattern := nullableString(stringValue(payload["pattern"], ""))
		actualDirection := stringValue(payload["direction"], direction)
		actualAmount := int(numberValue(payload["amount"], float64(amount)))
		action := JSONObject{
			"type":              "scroll",
			"provider":          "windows-go",
			"route":             "uia",
			"targetId":          targetID,
			"direction":         actualDirection,
			"amount":            actualAmount,
			"pattern":           pattern,
			"pointerMoved":      false,
			"foregroundChanged": false,
		}
		return Success(tool, startedAt, JSONObject{
			"action":   action,
			"route":    "uia",
			"targetId": targetID,
		}, JSONObject{
			"provider":          "windows-go",
			"targetId":          targetID,
			"direction":         actualDirection,
			"amount":            actualAmount,
			"pattern":           pattern,
			"pointerMoved":      false,
			"foregroundChanged": false,
			"mode":              stringValue(payload["mode"], "go-win32"),
			"hostTransport":     "in-process",
			"nativeRuntime":     "go",
			"nativeHostRoute":   true,
		})
	}
	return Failure(tool, startedAt, "provider_unavailable", "No native Go low-impact scroll provider is available for this target.", "Resolve a native point/window-region target for preview-only validation, or port the required semantic provider before execution.", JSONObject{
		"targetId":      targetID,
		"direction":     direction,
		"amount":        amount,
		"nativeStatus":  "partial-action-router",
		"nativeRuntime": "go",
	}, true)
}

func (runtime *Runtime) actionSetValue(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	targetID := stringValue(args["targetId"], "")
	value, hasValue := args["value"].(string)
	if !hasValue {
		return Failure(tool, startedAt, "validation_failed", "action.setValue requires value.", "Provide value as a string.", JSONObject{
			"provider":      "action-router",
			"targetId":      nullableString(targetID),
			"nativeRuntime": "go",
		}, false)
	}
	if targetID == "" {
		return Failure(tool, startedAt, "validation_failed", "action.setValue requires targetId.", "Resolve a target first, then pass targetId and value.", JSONObject{
			"provider":      "action-router",
			"valueLength":   len(value),
			"nativeRuntime": "go",
		}, false)
	}
	if strings.HasPrefix(targetID, "dom:") {
		target, ok := runtime.targets[targetID]
		if !ok {
			return Failure(tool, startedAt, "stale_target", "DOM setValue target was not found in the runtime cache.", "Call target.resolve kind=dom immediately before action.setValue.", JSONObject{
				"provider":      "dom",
				"targetId":      targetID,
				"valueLength":   len(value),
				"nativeRuntime": "go",
			}, true)
		}
		action, err := domSetValue(runtime.env, target, value)
		if err != nil {
			evidence := JSONObject{"provider": "dom", "targetId": targetID, "valueLength": len(value), "pointerMoved": false, "foregroundChanged": false, "nativeRuntime": "go"}
			addObjectFields(evidence, domErrorEvidence(err))
			return Failure(tool, startedAt, domErrorCode(err, "provider_unavailable"), err.Error(), "Check DOM provider health, re-resolve the target, or use a target with value/contenteditable support.", evidence, true)
		}
		return Success(tool, startedAt, JSONObject{
			"action":      action,
			"route":       "dom",
			"targetId":    targetID,
			"valueLength": len(value),
		}, JSONObject{
			"provider":          "dom",
			"targetId":          targetID,
			"valueLength":       len(value),
			"pointerMoved":      false,
			"foregroundChanged": false,
			"mode":              "cdp",
			"nativeRuntime":     "go",
		})
	}
	if strings.HasPrefix(targetID, "uia:") {
		return runtime.uiaSetValueAction(tool, startedAt, args, targetID, value)
	}
	return runtime.semanticActionNotPorted(tool, startedAt, targetID, value, "setValue")
}

func (runtime *Runtime) actionSelect(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	targetID := stringValue(args["targetId"], "")
	value, hasValue := args["value"].(string)
	if !hasValue {
		return Failure(tool, startedAt, "validation_failed", "action.select requires value.", "Provide value as a string.", JSONObject{
			"provider":      "action-router",
			"targetId":      nullableString(targetID),
			"nativeRuntime": "go",
		}, false)
	}
	if targetID == "" {
		return Failure(tool, startedAt, "validation_failed", "action.select requires targetId.", "Resolve a target first, then pass targetId and value.", JSONObject{
			"provider":      "action-router",
			"valueLength":   len(value),
			"nativeRuntime": "go",
		}, false)
	}
	if strings.HasPrefix(targetID, "dom:") {
		target, ok := runtime.targets[targetID]
		if !ok {
			return Failure(tool, startedAt, "stale_target", "DOM select target was not found in the runtime cache.", "Call target.resolve kind=dom immediately before action.select.", JSONObject{
				"provider":      "dom",
				"targetId":      targetID,
				"valueLength":   len(value),
				"nativeRuntime": "go",
			}, true)
		}
		action, err := domSelect(runtime.env, target, value)
		if err != nil {
			evidence := JSONObject{"provider": "dom", "targetId": targetID, "valueLength": len(value), "pointerMoved": false, "foregroundChanged": false, "nativeRuntime": "go"}
			addObjectFields(evidence, domErrorEvidence(err))
			return Failure(tool, startedAt, domErrorCode(err, "provider_unavailable"), err.Error(), "Check DOM provider health, re-resolve the target, or use a select element with a matching option.", evidence, true)
		}
		return Success(tool, startedAt, JSONObject{
			"action":      action,
			"route":       "dom",
			"targetId":    targetID,
			"valueLength": len(value),
		}, JSONObject{
			"provider":          "dom",
			"targetId":          targetID,
			"valueLength":       len(value),
			"pointerMoved":      false,
			"foregroundChanged": false,
			"mode":              "cdp",
			"nativeRuntime":     "go",
		})
	}
	if strings.HasPrefix(targetID, "uia:") {
		return runtime.uiaSelectAction(tool, startedAt, args, targetID, value)
	}
	return runtime.semanticActionNotPorted(tool, startedAt, targetID, value, "select")
}

func (runtime *Runtime) uiaSelectAction(tool ToolDefinition, startedAt int64, args JSONObject, targetID string, value string) JSONObject {
	target, ok := runtime.targets[targetID]
	if !ok {
		return Failure(tool, startedAt, "stale_target", "UIA select target was not found in the runtime cache.", "Call target.resolve kind=uia immediately before action.select.", JSONObject{
			"provider":        "windows-go",
			"targetId":        targetID,
			"valueLength":     len(value),
			"hostTransport":   "in-process",
			"nativeRuntime":   "go",
			"nativeHostRoute": true,
		}, true)
	}
	timeoutMs := clampInt(int(numberValue(args["timeoutMs"], 800)), 50, 5000)
	payload, err := nativeUiaSelectProvider(target, value, timeoutMs)
	if err != nil {
		code := "provider_unavailable"
		if hostErr := (*HostCommandError)(nil); errors.As(err, &hostErr) {
			code = hostErr.Code
		}
		return Failure(tool, startedAt, code, err.Error(), "Re-resolve a UIA SelectionItem target or selectable container, or explicitly enable pointer fallback in a trusted profile.", JSONObject{
			"provider":          "windows-go",
			"targetId":          targetID,
			"valueLength":       len(value),
			"pointerMoved":      false,
			"foregroundChanged": false,
			"mode":              "go-win32",
			"hostTransport":     "in-process",
			"nativeRuntime":     "go",
			"nativeHostRoute":   true,
		}, true)
	}
	pattern := nullableString(stringValue(payload["pattern"], ""))
	action := JSONObject{
		"type":              "select",
		"provider":          "windows-go",
		"route":             "uia",
		"targetId":          targetID,
		"valueLength":       len(value),
		"pattern":           pattern,
		"pointerMoved":      false,
		"foregroundChanged": false,
	}
	return Success(tool, startedAt, JSONObject{
		"action":      action,
		"route":       "uia",
		"targetId":    targetID,
		"valueLength": len(value),
	}, JSONObject{
		"provider":          "windows-go",
		"targetId":          targetID,
		"valueLength":       len(value),
		"pattern":           pattern,
		"pointerMoved":      false,
		"foregroundChanged": false,
		"mode":              stringValue(payload["mode"], "go-win32"),
		"hostTransport":     "in-process",
		"nativeRuntime":     "go",
		"nativeHostRoute":   true,
	})
}

func (runtime *Runtime) uiaSetValueAction(tool ToolDefinition, startedAt int64, args JSONObject, targetID string, value string) JSONObject {
	target, ok := runtime.targets[targetID]
	if !ok {
		return Failure(tool, startedAt, "stale_target", "UIA setValue target was not found in the runtime cache.", "Call target.resolve kind=uia immediately before action.setValue.", JSONObject{
			"provider":        "windows-go",
			"targetId":        targetID,
			"valueLength":     len(value),
			"hostTransport":   "in-process",
			"nativeRuntime":   "go",
			"nativeHostRoute": true,
		}, true)
	}
	timeoutMs := clampInt(int(numberValue(args["timeoutMs"], 800)), 50, 5000)
	payload, err := nativeUiaSetValueProvider(target, value, timeoutMs)
	if err != nil {
		code := "provider_unavailable"
		if hostErr := (*HostCommandError)(nil); errors.As(err, &hostErr) {
			code = hostErr.Code
		}
		return Failure(tool, startedAt, code, err.Error(), "Re-resolve a UIA ValuePattern target, or explicitly enable keyboard fallback in a trusted profile.", JSONObject{
			"provider":          "windows-go",
			"targetId":          targetID,
			"valueLength":       len(value),
			"pointerMoved":      false,
			"foregroundChanged": false,
			"mode":              "go-win32",
			"hostTransport":     "in-process",
			"nativeRuntime":     "go",
			"nativeHostRoute":   true,
		}, true)
	}
	pattern := nullableString(stringValue(payload["pattern"], ""))
	action := JSONObject{
		"type":              "setValue",
		"provider":          "windows-go",
		"route":             "uia",
		"targetId":          targetID,
		"valueLength":       len(value),
		"pattern":           pattern,
		"pointerMoved":      false,
		"foregroundChanged": false,
	}
	return Success(tool, startedAt, JSONObject{
		"action":      action,
		"route":       "uia",
		"targetId":    targetID,
		"valueLength": len(value),
	}, JSONObject{
		"provider":          "windows-go",
		"targetId":          targetID,
		"valueLength":       len(value),
		"pattern":           pattern,
		"pointerMoved":      false,
		"foregroundChanged": false,
		"mode":              stringValue(payload["mode"], "go-win32"),
		"hostTransport":     "in-process",
		"nativeRuntime":     "go",
		"nativeHostRoute":   true,
	})
}

func (runtime *Runtime) semanticActionNotPorted(tool ToolDefinition, startedAt int64, targetID string, value string, actionName string) JSONObject {
	if strings.HasPrefix(targetID, "point:") || strings.HasPrefix(targetID, "region:") {
		return Failure(tool, startedAt, "intrusive_fallback_required", "No low-impact "+actionName+" provider is available for this target.", "Resolve a UIA or DOM semantic target, or explicitly enable intrusive input fallback in a trusted profile.", JSONObject{
			"provider":          "action-router",
			"targetId":          targetID,
			"valueLength":       len(value),
			"pointerMoved":      false,
			"keyboardInput":     false,
			"foregroundChanged": false,
			"nativeStatus":      "partial-action-router",
			"nativeRuntime":     "go",
		}, true)
	}
	provider := "action-router"
	if strings.HasPrefix(targetID, "dom:") {
		provider = "dom"
	} else if strings.HasPrefix(targetID, "uia:") {
		provider = "windows-host"
	}
	return Failure(tool, startedAt, "provider_unavailable", "Native Go "+tool.Name+" does not yet include the "+provider+" provider action.", "Port and validate the native Go "+provider+" provider action before executing this semantic action.", JSONObject{
		"provider":          provider,
		"targetId":          targetID,
		"valueLength":       len(value),
		"pointerMoved":      false,
		"keyboardInput":     false,
		"foregroundChanged": false,
		"nativeStatus":      "provider-action-not-ported",
		"nativeRuntime":     "go",
	}, true)
}

func (runtime *Runtime) domFind(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	selector := stringValue(args["selector"], "")
	text := stringValue(args["text"], "")
	role := stringValue(args["role"], "")
	if selector == "" && text == "" && role == "" {
		return Failure(tool, startedAt, "validation_failed", "dom.find requires selector, text, or role.", "Pass at least one DOM query field and an optional page constraint.", JSONObject{
			"provider":      "dom",
			"nativeRuntime": "go",
		}, false)
	}
	target, err := domFindTarget(runtime.env, args)
	if err != nil {
		evidence := JSONObject{
			"provider":           "dom",
			"selector":           nullableString(selector),
			"text":               nullableString(text),
			"role":               nullableString(role),
			"endpointConfigured": runtime.env["WINDOWS_CONTROL_MCP_CDP_ENDPOINT"] != "",
			"automationProfile":  ResolveAutomationProfile(runtime.env),
			"nativeRuntime":      "go",
		}
		addObjectFields(evidence, domErrorEvidence(err))
		return Failure(tool, startedAt, domErrorCode(err, "provider_unavailable"), err.Error(), "Set WINDOWS_CONTROL_MCP_CDP_ENDPOINT to a live CDP endpoint and refine selector/text/role/page constraints.", evidence, true)
	}
	targetID := stringValue(target["targetId"], "")
	target["actionEligible"] = true
	target["targetWindowEvidence"] = JSONObject{"captureReliable": true, "provider": "dom", "page": nullable(target["page"])}
	runtime.targets[targetID] = target
	return Success(tool, startedAt, JSONObject{
		"target": target,
	}, JSONObject{
		"provider":      "dom",
		"selector":      nullableString(selector),
		"text":          nullableString(text),
		"role":          nullableString(role),
		"nativeRuntime": "go",
	})
}

func (runtime *Runtime) domProviderStatus() JSONObject {
	if !IsToolEnabled(ToolByName["dom.find"], runtime.env) {
		return JSONObject{
			"provider":  "dom",
			"status":    "disabled",
			"latencyMs": 0,
			"warnings":  []string{"DOM provider is disabled by default."},
			"evidence": JSONObject{
				"endpointConfigured": runtime.env["WINDOWS_CONTROL_MCP_CDP_ENDPOINT"] != "",
				"automationProfile":  ResolveAutomationProfile(runtime.env),
				"nativeRuntime":      "go",
			},
		}
	}
	started := NowMS()
	health, err := domHealth(runtime.env)
	if err != nil {
		evidence := JSONObject{
			"endpointConfigured": runtime.env["WINDOWS_CONTROL_MCP_CDP_ENDPOINT"] != "",
			"automationProfile":  ResolveAutomationProfile(runtime.env),
			"nativeRuntime":      "go",
		}
		addObjectFields(evidence, domErrorEvidence(err))
		return JSONObject{
			"provider":  "dom",
			"status":    "unavailable",
			"latencyMs": NowMS() - started,
			"warnings":  []string{err.Error()},
			"evidence":  evidence,
		}
	}
	health["nativeRuntime"] = "go"
	return JSONObject{
		"provider":  "dom",
		"status":    "available",
		"latencyMs": NowMS() - started,
		"warnings":  []string{},
		"evidence":  health,
	}
}

func (runtime *Runtime) windowFocus(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	windowHandleHash := stringValue(args["windowHandleHash"], "")
	if windowHandleHash == "" {
		return Failure(tool, startedAt, "validation_failed", "window.focus requires windowHandleHash.", "Pass a handle hash from window.list or window.active.", JSONObject{
			"provider":          "windows-go",
			"mode":              "go-win32",
			"hostTransport":     "in-process",
			"rawHandleRedacted": true,
			"nativeRuntime":     "go",
			"nativeHostRoute":   true,
		}, false)
	}
	if blocked := runtime.intrusiveGoWindowActionPreflight(tool, startedAt, args); blocked != nil {
		return blocked
	}
	payload, err := nativeWindowFocusProvider(windowHandleHash)
	defaultEvidence := JSONObject{
		"windowHandleHash":  windowHandleHash,
		"rawHandleRedacted": true,
		"foregroundChanged": false,
		"pointerMoved":      false,
		"keyboardInput":     false,
	}
	if err != nil {
		return runtime.intrusiveGoWindowActionFailure(tool, startedAt, err, "Use window.list to refresh the handle hash, or retry after user interaction if Windows denied foreground activation.", defaultEvidence)
	}
	return runtime.intrusiveGoWindowActionSuccess(tool, startedAt, JSONObject{
		"action":           payload,
		"windowHandleHash": windowHandleHash,
		"window":           nullable(payload["window"]),
	}, payload, defaultEvidence)
}

func (runtime *Runtime) windowRestore(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	windowHandleHash := stringValue(args["windowHandleHash"], "")
	if windowHandleHash == "" {
		return Failure(tool, startedAt, "validation_failed", "window.restore requires windowHandleHash.", "Pass a handle hash from window.list or window.active.", JSONObject{
			"provider":          "windows-go",
			"mode":              "go-win32",
			"hostTransport":     "in-process",
			"rawHandleRedacted": true,
			"nativeRuntime":     "go",
			"nativeHostRoute":   true,
		}, false)
	}
	if blocked := runtime.intrusiveGoWindowActionPreflight(tool, startedAt, args); blocked != nil {
		return blocked
	}
	payload, err := nativeWindowRestoreProvider(windowHandleHash)
	defaultEvidence := JSONObject{
		"windowHandleHash":   windowHandleHash,
		"rawHandleRedacted":  true,
		"restoreRecommended": false,
		"restoreApplied":     false,
		"foregroundChanged":  false,
		"boundsChanged":      false,
		"pointerMoved":       false,
		"keyboardInput":      false,
	}
	if err != nil {
		return runtime.intrusiveGoWindowActionFailure(tool, startedAt, err, "Use window.list to refresh the handle hash, or retry after the target window becomes available.", defaultEvidence)
	}
	return runtime.intrusiveGoWindowActionSuccess(tool, startedAt, JSONObject{
		"action":           payload,
		"windowHandleHash": windowHandleHash,
		"window":           nullable(payload["after"]),
	}, payload, defaultEvidence)
}

func (runtime *Runtime) pointerMove(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	x := numberValue(args["x"], nan())
	y := numberValue(args["y"], nan())
	if !allFinite(x, y) {
		return Failure(tool, startedAt, "validation_failed", "pointer.move requires numeric x and y.", "Pass screen coordinates from target.preview, screenshot evidence, or a guarded point target.", JSONObject{
			"provider":        "windows-go",
			"mode":            "go-win32",
			"hostTransport":   "in-process",
			"pointerMoved":    false,
			"nativeRuntime":   "go",
			"nativeHostRoute": true,
		}, false)
	}
	if blocked := runtime.intrusiveGoWindowActionPreflight(tool, startedAt, args); blocked != nil {
		return blocked
	}
	safeX := int(math.Trunc(x))
	safeY := int(math.Trunc(y))
	payload, err := nativePointerMoveProvider(safeX, safeY)
	defaultEvidence := JSONObject{
		"x":                 safeX,
		"y":                 safeY,
		"pointerMoved":      false,
		"foregroundChanged": false,
		"keyboardInput":     false,
	}
	if err != nil {
		return runtime.intrusiveGoWindowActionFailure(tool, startedAt, err, "Check provider.health for Windows availability, then retry with visible screen coordinates.", defaultEvidence)
	}
	return runtime.intrusiveGoWindowActionSuccess(tool, startedAt, JSONObject{
		"action": payload,
		"x":      safeX,
		"y":      safeY,
	}, payload, defaultEvidence)
}

func (runtime *Runtime) pointerClick(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	x := numberValue(args["x"], nan())
	y := numberValue(args["y"], nan())
	if !allFinite(x, y) {
		return Failure(tool, startedAt, "validation_failed", "pointer.click requires numeric x and y.", "Pass screen coordinates from target.preview, screenshot evidence, or a guarded point target.", JSONObject{
			"provider":        "windows-go",
			"mode":            "go-win32",
			"hostTransport":   "in-process",
			"pointerMoved":    false,
			"pointerClicked":  false,
			"nativeRuntime":   "go",
			"nativeHostRoute": true,
		}, false)
	}
	if blocked := runtime.intrusiveGoWindowActionPreflight(tool, startedAt, args); blocked != nil {
		return blocked
	}
	safeX := int(math.Trunc(x))
	safeY := int(math.Trunc(y))
	payload, err := nativePointerClickProvider(safeX, safeY)
	defaultEvidence := JSONObject{
		"x":                 safeX,
		"y":                 safeY,
		"pointerMoved":      false,
		"pointerClicked":    false,
		"foregroundChanged": false,
		"keyboardInput":     false,
	}
	if err != nil {
		return runtime.intrusiveGoWindowActionFailure(tool, startedAt, err, "Check provider.health for Windows availability, then retry with visible screen coordinates.", defaultEvidence)
	}
	return runtime.intrusiveGoWindowActionSuccess(tool, startedAt, JSONObject{
		"action": payload,
		"x":      safeX,
		"y":      safeY,
	}, payload, defaultEvidence)
}

func (runtime *Runtime) inputType(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	text, ok := args["text"].(string)
	if !ok || text == "" {
		return Failure(tool, startedAt, "validation_failed", "input.type requires non-empty text.", "Pass text to type into the active focused control.", JSONObject{
			"provider":        "windows-go",
			"mode":            "go-win32",
			"hostTransport":   "in-process",
			"keyboardInput":   false,
			"nativeRuntime":   "go",
			"nativeHostRoute": true,
		}, false)
	}
	if blocked := runtime.intrusiveGoWindowActionPreflight(tool, startedAt, args); blocked != nil {
		return blocked
	}
	payload, err := nativeKeyboardTypeProvider(text)
	defaultEvidence := JSONObject{
		"textLength":        len(text),
		"keyboardInput":     false,
		"pointerMoved":      false,
		"foregroundChanged": false,
	}
	if err != nil {
		return runtime.intrusiveGoWindowActionFailure(tool, startedAt, err, "Focus the target control through a trusted profile, then retry keyboard fallback.", defaultEvidence)
	}
	return runtime.intrusiveGoWindowActionSuccess(tool, startedAt, JSONObject{
		"action":     payload,
		"textLength": len(text),
	}, payload, defaultEvidence)
}

func (runtime *Runtime) inputKey(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	key := strings.TrimSpace(stringValue(args["key"], ""))
	if key == "" {
		return Failure(tool, startedAt, "validation_failed", "input.key requires key.", "Pass a supported key name such as Enter, Escape, Tab, Backspace, Delete, or ArrowDown.", JSONObject{
			"provider":        "windows-go",
			"mode":            "go-win32",
			"hostTransport":   "in-process",
			"keyboardInput":   false,
			"nativeRuntime":   "go",
			"nativeHostRoute": true,
		}, false)
	}
	if blocked := runtime.intrusiveGoWindowActionPreflight(tool, startedAt, args); blocked != nil {
		return blocked
	}
	payload, err := nativeKeyboardKeyProvider(key)
	defaultEvidence := JSONObject{
		"key":               key,
		"keyboardInput":     false,
		"pointerMoved":      false,
		"foregroundChanged": false,
	}
	if err != nil {
		return runtime.intrusiveGoWindowActionFailure(tool, startedAt, err, "Focus the target control through a trusted profile, then retry keyboard fallback.", defaultEvidence)
	}
	return runtime.intrusiveGoWindowActionSuccess(tool, startedAt, JSONObject{
		"action": payload,
		"key":    key,
	}, payload, defaultEvidence)
}

type intrusivePreflightFailureFunc func(ToolDefinition, int64, string, string, any, bool, any, string, string) JSONObject

func (runtime *Runtime) intrusiveHostActionPreflight(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	return runtime.intrusiveActionPreflight(tool, startedAt, args, runtime.intrusiveHostActionPreflightFailure)
}

func (runtime *Runtime) intrusiveGoWindowActionPreflight(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	return runtime.intrusiveActionPreflight(tool, startedAt, args, runtime.intrusiveGoWindowActionPreflightFailure)
}

func (runtime *Runtime) intrusiveSystemActionPreflight(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	return runtime.intrusiveActionPreflight(tool, startedAt, args, runtime.intrusiveSystemActionPreflightFailure)
}

func (runtime *Runtime) intrusiveActionPreflight(tool ToolDefinition, startedAt int64, args JSONObject, preflightFailure intrusivePreflightFailureFunc) JSONObject {
	if IsToolEnabledByProfile(tool, runtime.env) {
		return nil
	}
	if args["acknowledgeIntrusive"] != true {
		return preflightFailure(tool, startedAt, "acknowledgeIntrusive", "acknowledgeIntrusive", true, true, nil, tool.Name+" requires acknowledgeIntrusive=true.", "Provide acknowledgeIntrusive=true, reason, and expectedImpact after reviewing the risk.")
	}
	if strings.TrimSpace(stringValue(args["reason"], "")) == "" {
		return preflightFailure(tool, startedAt, "reason", "reason", nil, false, nil, tool.Name+" requires a reason.", "Provide a concise reason for the intrusive operation.")
	}
	if tool.Risk == RiskIntrusive {
		requiredImpact := requiredIntrusiveImpact(tool)
		if !stringSet(stringSlice(args["expectedImpact"]))[requiredImpact] {
			return preflightFailure(tool, startedAt, "expectedImpact", "expectedImpact", requiredImpact, true, requiredImpact, tool.Name+" requires expectedImpact to include "+requiredImpact+".", "Add the required expectedImpact after reviewing the visible side effect.")
		}
	}
	return nil
}

func (runtime *Runtime) intrusiveHostActionPreflightFailure(tool ToolDefinition, startedAt int64, reason string, nextInputPath string, nextInputValue any, nextInputFeasible bool, requiredImpact any, message string, nextAction string) JSONObject {
	planSummary := JSONObject{"status": "plan-blocked", "readyToRun": false, "willExecute": false, "blockedReason": reason, "recommendedAction": "submit-plan"}
	auditSummary := JSONObject{"state": "skipped-plan-blocked", "required": false, "willWrite": false, "written": false, "reason": reason}
	recoverySummary := JSONObject{
		"status":            "recommended",
		"action":            "submit-plan",
		"recoveryState":     "ready-to-submit",
		"nextTool":          "same-tool",
		"nextEvidenceLevel": "summary",
		"retryable":         true,
		"reason":            reason,
		"nextPlanRequired":  false,
		"nextInputPath":     nextInputPath,
		"nextInputValue":    nextInputValue,
		"nextInputFeasible": nextInputFeasible,
		"nextRetryClass":    "input-refinement",
	}
	executionSummary := JSONObject{"state": "blocked", "serial": true, "plannedSteps": 1, "stepsRun": 0, "stoppedAt": nil, "failedStep": tool.Name, "errorCode": "intrusive_ack_required"}
	evidence := JSONObject{
		"risk":               tool.Risk,
		"automationProfile":  ResolveAutomationProfile(runtime.env),
		"trustedFullAuto":    IsTrustedFullAuto(runtime.env),
		"planSummary":        planSummary,
		"auditSummary":       auditSummary,
		"recoverySummary":    recoverySummary,
		"executionSummary":   executionSummary,
		"provider":           "windows-host",
		"nativeStatus":       "host-intrusive-action-gated",
		"nativeRuntime":      "go",
		"acknowledgementVia": "tool-arguments",
	}
	if requiredImpact != nil {
		evidence["requiredImpact"] = requiredImpact
	}
	return Failure(tool, startedAt, "intrusive_ack_required", message, nextAction, evidence, true)
}

func (runtime *Runtime) intrusiveGoWindowActionPreflightFailure(tool ToolDefinition, startedAt int64, reason string, nextInputPath string, nextInputValue any, nextInputFeasible bool, requiredImpact any, message string, nextAction string) JSONObject {
	planSummary := JSONObject{"status": "plan-blocked", "readyToRun": false, "willExecute": false, "blockedReason": reason, "recommendedAction": "submit-plan"}
	auditSummary := JSONObject{"state": "skipped-plan-blocked", "required": false, "willWrite": false, "written": false, "reason": reason}
	recoverySummary := JSONObject{
		"status":            "recommended",
		"action":            "submit-plan",
		"recoveryState":     "ready-to-submit",
		"nextTool":          "same-tool",
		"nextEvidenceLevel": "summary",
		"retryable":         true,
		"reason":            reason,
		"nextPlanRequired":  false,
		"nextInputPath":     nextInputPath,
		"nextInputValue":    nextInputValue,
		"nextInputFeasible": nextInputFeasible,
		"nextRetryClass":    "input-refinement",
	}
	executionSummary := JSONObject{"state": "blocked", "serial": true, "plannedSteps": 1, "stepsRun": 0, "stoppedAt": nil, "failedStep": tool.Name, "errorCode": "intrusive_ack_required"}
	evidence := JSONObject{
		"risk":               tool.Risk,
		"automationProfile":  ResolveAutomationProfile(runtime.env),
		"trustedFullAuto":    IsTrustedFullAuto(runtime.env),
		"planSummary":        planSummary,
		"auditSummary":       auditSummary,
		"recoverySummary":    recoverySummary,
		"executionSummary":   executionSummary,
		"provider":           "windows-go",
		"mode":               "go-win32",
		"hostTransport":      "in-process",
		"nativeStatus":       "go-win32-intrusive-action-gated",
		"nativeRuntime":      "go",
		"nativeHostRoute":    true,
		"acknowledgementVia": "tool-arguments",
	}
	if requiredImpact != nil {
		evidence["requiredImpact"] = requiredImpact
	}
	return Failure(tool, startedAt, "intrusive_ack_required", message, nextAction, evidence, true)
}

func (runtime *Runtime) intrusiveSystemActionPreflightFailure(tool ToolDefinition, startedAt int64, reason string, nextInputPath string, nextInputValue any, nextInputFeasible bool, requiredImpact any, message string, nextAction string) JSONObject {
	planSummary := JSONObject{"status": "plan-blocked", "readyToRun": false, "willExecute": false, "blockedReason": reason, "recommendedAction": "submit-plan"}
	auditSummary := JSONObject{"state": "skipped-plan-blocked", "required": false, "willWrite": false, "written": false, "reason": reason}
	recoverySummary := JSONObject{
		"status":            "recommended",
		"action":            "submit-plan",
		"recoveryState":     "ready-to-submit",
		"nextTool":          "same-tool",
		"nextEvidenceLevel": "summary",
		"retryable":         true,
		"reason":            reason,
		"nextPlanRequired":  false,
		"nextInputPath":     nextInputPath,
		"nextInputValue":    nextInputValue,
		"nextInputFeasible": nextInputFeasible,
		"nextRetryClass":    "input-refinement",
	}
	executionSummary := JSONObject{"state": "blocked", "serial": true, "plannedSteps": 1, "stepsRun": 0, "stoppedAt": nil, "failedStep": tool.Name, "errorCode": "intrusive_ack_required"}
	evidence := JSONObject{
		"risk":               tool.Risk,
		"automationProfile":  ResolveAutomationProfile(runtime.env),
		"trustedFullAuto":    IsTrustedFullAuto(runtime.env),
		"planSummary":        planSummary,
		"auditSummary":       auditSummary,
		"recoverySummary":    recoverySummary,
		"executionSummary":   executionSummary,
		"provider":           tool.Provider,
		"nativeStatus":       "system-intrusive-action-gated",
		"nativeRuntime":      "go",
		"acknowledgementVia": "tool-arguments",
	}
	if requiredImpact != nil {
		evidence["requiredImpact"] = requiredImpact
	}
	return Failure(tool, startedAt, "intrusive_ack_required", message, nextAction, evidence, true)
}

func (runtime *Runtime) intrusiveHostActionSuccess(tool ToolDefinition, startedAt int64, data JSONObject, action JSONObject, evidence JSONObject) JSONObject {
	return Success(tool, startedAt, data, runtime.intrusiveHostActionEvidence(action, evidence))
}

func (runtime *Runtime) intrusiveHostActionFailure(tool ToolDefinition, startedAt int64, err error, nextAction string, evidence JSONObject) JSONObject {
	code := "provider_unavailable"
	message := err.Error()
	action := JSONObject{}
	if hostErr := (*HostCommandError)(nil); errors.As(err, &hostErr) {
		code = hostErr.Code
		message = hostErr.Message
		action = hostErr.Payload
	}
	return Failure(tool, startedAt, code, message, nextAction, runtime.intrusiveHostActionEvidence(action, evidence), true)
}

func (runtime *Runtime) intrusiveHostActionEvidence(action JSONObject, evidence JSONObject) JSONObject {
	if evidence == nil {
		evidence = JSONObject{}
	} else {
		evidence = cloneObject(evidence)
	}
	evidence["provider"] = "windows-host"
	evidence["hostTransport"] = stringValue(action["mode"], "exec-probe")
	evidence["hostDll"] = HostDLLPath(runtime.env)
	evidence["trustedFullAuto"] = IsTrustedFullAuto(runtime.env)
	evidence["automationProfile"] = ResolveAutomationProfile(runtime.env)
	evidence["nativeStatus"] = "host-intrusive-action"
	evidence["nativeRuntime"] = "go"
	for _, key := range []string{"mode", "action", "windowHandleHash", "restoreRecommended", "restoreApplied", "foregroundChanged", "boundsChanged", "pointerMoved", "pointerClicked", "keyboardInput", "alreadyForeground", "x", "y", "textLength", "key", "code", "message"} {
		if value, ok := action[key]; ok {
			evidence[key] = value
		}
	}
	return evidence
}

func (runtime *Runtime) intrusiveGoWindowActionSuccess(tool ToolDefinition, startedAt int64, data JSONObject, action JSONObject, evidence JSONObject) JSONObject {
	return Success(tool, startedAt, data, runtime.intrusiveGoWindowActionEvidence(action, evidence))
}

func (runtime *Runtime) intrusiveGoWindowActionFailure(tool ToolDefinition, startedAt int64, err error, nextAction string, evidence JSONObject) JSONObject {
	code := "provider_unavailable"
	message := err.Error()
	action := JSONObject{}
	if hostErr := (*HostCommandError)(nil); errors.As(err, &hostErr) {
		code = hostErr.Code
		message = hostErr.Message
		action = hostErr.Payload
	}
	if tool.Name == "window.focus" && code == "intrusive_fallback_required" {
		nextAction = "Run window.restore before retrying window.focus."
	}
	return Failure(tool, startedAt, code, message, nextAction, runtime.intrusiveGoWindowActionEvidence(action, evidence), true)
}

func (runtime *Runtime) intrusiveGoWindowActionEvidence(action JSONObject, evidence JSONObject) JSONObject {
	if evidence == nil {
		evidence = JSONObject{}
	} else {
		evidence = cloneObject(evidence)
	}
	evidence["provider"] = "windows-go"
	evidence["hostTransport"] = "in-process"
	evidence["trustedFullAuto"] = IsTrustedFullAuto(runtime.env)
	evidence["automationProfile"] = ResolveAutomationProfile(runtime.env)
	evidence["nativeStatus"] = "go-win32-intrusive-action"
	evidence["nativeRuntime"] = "go"
	evidence["nativeHostRoute"] = true
	evidence["mode"] = stringValue(action["mode"], "go-win32")
	if _, ok := evidence["windowsStatus"]; !ok {
		evidence["windowsStatus"] = goWindowActionStatusFromCode(stringValue(action["code"], ""))
	}
	if reason := stringValue(action["message"], ""); reason != "" {
		evidence["windowsStatusReason"] = reason
	}
	for _, key := range []string{"action", "windowHandleHash", "restoreRecommended", "restoreApplied", "foregroundChanged", "boundsChanged", "pointerMoved", "pointerClicked", "keyboardInput", "alreadyForeground", "x", "y", "from", "position", "textLength", "key", "code", "message"} {
		if value, ok := action[key]; ok {
			evidence[key] = value
		}
	}
	return evidence
}

func goWindowActionStatusFromCode(code string) string {
	switch strings.TrimSpace(strings.ToLower(code)) {
	case "", "target_not_found", "intrusive_fallback_required":
		return "available"
	case "permission_boundary":
		return "permission_denied"
	default:
		return "unavailable"
	}
}

func requiredIntrusiveImpact(tool ToolDefinition) string {
	if tool.Name == "window.focus" {
		return "foregroundMayChange"
	}
	if tool.Name == "window.restore" {
		return "windowMayRestore"
	}
	if tool.Name == "pointer.click" {
		return "pointerClicked"
	}
	if tool.Capability == "input.keyboard" {
		return "keyboardInput"
	}
	return "pointerMoved"
}

func (runtime *Runtime) maaRun(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	if !IsTrustedFullAuto(runtime.env) && !maaRunHasRequiredImpact(args) {
		return Failure(tool, startedAt, "intrusive_ack_required", "maa.run requires expectedImpact to include maaPipelineTask or appAutomation.", "Add the required expectedImpact after reviewing the automation scope.", JSONObject{
			"provider":          "maa",
			"requiredImpact":    []string{"maaPipelineTask", "appAutomation"},
			"automationProfile": ResolveAutomationProfile(runtime.env),
			"nativeRuntime":     "go",
		}, true)
	}
	pipeline, err := maaRunPipeline(args, runtime.env)
	if err != nil {
		evidence := JSONObject{
			"provider":          "maa",
			"automationProfile": ResolveAutomationProfile(runtime.env),
			"trustedFullAuto":   IsTrustedFullAuto(runtime.env),
			"nativeRuntime":     "go",
		}
		addObjectFields(evidence, maaErrorEvidence(err))
		return Failure(tool, startedAt, maaErrorCode(err, "provider_unavailable"), err.Error(), "Use a safe Maa pipeline, provide a target window handle for execution, or configure the Maa provider.", evidence, true)
	}
	reason := stringValue(args["reason"], "")
	if reason == "" && IsTrustedFullAuto(runtime.env) {
		reason = fullAutoReason(tool, runtime.env)
	}
	audit, err := writeAuditRecord(runtime.env, JSONObject{
		"action":     tool.Name,
		"capability": tool.Capability,
		"profile":    ResolveAutomationProfile(runtime.env),
		"reason":     reason,
		"summary": JSONObject{
			"dryRun":         pipeline["dryRun"],
			"execute":        pipeline["execute"],
			"actionCount":    pipeline["actionCount"],
			"blockedActions": pipeline["blockedActions"],
			"mode":           stringValue(pipeline["mode"], "unknown"),
		},
	})
	if err != nil {
		return Failure(tool, startedAt, "provider_unavailable", "maa.run could not write the audit record.", "Check WINDOWS_CONTROL_MCP_RUNTIME_DIR permissions.", JSONObject{
			"provider":          "maa",
			"automationProfile": ResolveAutomationProfile(runtime.env),
			"nativeRuntime":     "go",
			"auditError":        err.Error(),
		}, true)
	}
	return Success(tool, startedAt, JSONObject{
		"pipeline": pipeline,
	}, JSONObject{
		"provider":          "maa",
		"auditId":           audit["auditId"],
		"auditPath":         audit["auditPath"],
		"dryRun":            pipeline["dryRun"],
		"execute":           pipeline["execute"],
		"actionCount":       pipeline["actionCount"],
		"blockedActions":    pipeline["blockedActions"],
		"mode":              stringValue(pipeline["mode"], "unknown"),
		"automationProfile": ResolveAutomationProfile(runtime.env),
		"trustedFullAuto":   IsTrustedFullAuto(runtime.env),
		"nativeRuntime":     "go",
	})
}

func (runtime *Runtime) automationStep(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	plan, planErr := buildAutomationPlan(args)
	if planErr != nil {
		return Failure(tool, startedAt, "validation_failed", stringValue(planErr["message"], "automation.step plan validation failed."), stringValue(planErr["nextAction"], "Fix the automation.step arguments."), JSONObject{"automationProfile": ResolveAutomationProfile(runtime.env)}, true)
	}
	if plan.plannedSteps > plan.maxSteps {
		return runtime.automationStepBudgetFailure(tool, startedAt, plan, "maxSteps", "budget.maxSteps", plan.plannedSteps)
	}
	if plan.plannedScreenshots > plan.maxScreenshots {
		return runtime.automationStepBudgetFailure(tool, startedAt, plan, "maxScreenshots", "budget.maxScreenshots", plan.plannedScreenshots)
	}
	actionTool := ToolByName[plan.actionToolName]
	if !actionTool.DefaultVisible && !IsToolEnabled(actionTool, runtime.env) {
		planSummary := automationPlanSummary(plan.basePlanSummary, "plan-blocked", false, false, "capability", "enable-capability")
		auditSummary := automationAuditSummary(plan.auditRequired, "skipped-plan-blocked", "capability_disabled")
		recoverySummary := automationRecoverySummary("refresh-plan", "capability_disabled", true, "env."+actionTool.EnableEnv, "1", false, "plan-refresh")
		recoverySummary["profileGateProfiles"] = ListProfileGateProfiles(actionTool.Name)
		executionSummary := automationExecutionSummary(plan.plannedSteps, plan.plannedScreenshots, "blocked", actionTool.Name, "capability_disabled")
		return Failure(tool, startedAt, "capability_disabled", actionTool.Name+" is hidden because "+actionTool.Capability+" is disabled.", "Enable the optional semantic action gate only for a trusted profile, then retry.", JSONObject{
			"automationProfile":    ResolveAutomationProfile(runtime.env),
			"enableEnv":            actionTool.EnableEnv,
			"defaultVisible":       actionTool.DefaultVisible,
			"profileGateable":      len(ListProfileGateProfiles(actionTool.Name)) > 0,
			"profileGateProfiles":  ListProfileGateProfiles(actionTool.Name),
			"budget":               plan.budget,
			"plannedSteps":         plan.plannedSteps,
			"plannedScreenshots":   plan.plannedScreenshots,
			"plannedStepResults":   plan.plannedStepResults,
			"policyClassification": plan.policyClassification,
			"planSummary":          planSummary,
			"auditSummary":         auditSummary,
			"recoverySummary":      recoverySummary,
			"executionSummary":     executionSummary,
		}, true)
	}

	dryRun := args["dryRun"] == true
	expectedPlanID := stringValue(args["expectedPlanId"], "")
	idempotencyKey := stringValue(args["idempotencyKey"], "")
	planAccepted := expectedPlanID == "" || expectedPlanID == plan.currentPlanID
	plannedTools := plannedToolNames(plan.plannedStepResults)
	if !planAccepted {
		planSummary := automationPlanSummary(plan.basePlanSummary, "plan-blocked", false, false, "expectedPlanId", "refresh-plan")
		auditSummary := automationAuditSummary(plan.auditRequired, "skipped-plan-blocked", "expectedPlanId")
		recoverySummary := automationRecoverySummary("refresh-plan", "expectedPlanId", true, "expectedPlanId", plan.currentPlanID, true, "plan-refresh")
		executionSummary := automationExecutionSummary(plan.plannedSteps, plan.plannedScreenshots, "blocked", "plan", "validation_failed")
		diff := planDiff("changed", tool.Name, plan.currentPlanID, expectedPlanID, idempotencyKey, plannedTools, plan.planInputFields, "expectedPlanId", "expectedPlanId", plan.currentPlanID, true)
		return Failure(tool, startedAt, "validation_failed", "automation.step expectedPlanId does not match the current plan.", "Run dryRun again or pass the matching planId for the current arguments.", JSONObject{
			"automationProfile":    ResolveAutomationProfile(runtime.env),
			"planId":               plan.currentPlanID,
			"expectedPlanId":       expectedPlanID,
			"planAccepted":         false,
			"budget":               plan.budget,
			"plannedSteps":         plan.plannedSteps,
			"plannedScreenshots":   plan.plannedScreenshots,
			"plannedStepResults":   plan.plannedStepResults,
			"policyClassification": plan.policyClassification,
			"planDiff":             diff,
			"planSummary":          planSummary,
			"auditSummary":         auditSummary,
			"recoverySummary":      recoverySummary,
			"executionSummary":     executionSummary,
		}, true)
	}

	planSummary := automationPlanSummary(plan.basePlanSummary, "ready", true, !dryRun, nil, map[bool]string{true: "submit-plan", false: "execute"}[dryRun])
	recoverySummary := automationRecoverySummary(map[bool]string{true: "submit-plan", false: "none"}[dryRun], map[bool]any{true: "dryRun", false: nil}[dryRun], false, map[bool]any{true: "expectedPlanId", false: nil}[dryRun], map[bool]any{true: plan.currentPlanID, false: nil}[dryRun], dryRun, map[bool]string{true: "plan-refresh", false: "none"}[dryRun])
	if !dryRun && idempotencyKey != "" {
		replayKey := automationStepReplayPrefix + idempotencyKey
		if replay, ok := runtime.completedIdempotencyKeys[replayKey]; ok {
			if replay.planID != plan.currentPlanID {
				blockedPlanSummary := automationPlanSummary(plan.basePlanSummary, "plan-blocked", false, false, "idempotencyKey", "change-idempotency-key")
				auditSummary := automationAuditSummary(plan.auditRequired, "skipped-plan-blocked", "idempotencyKey")
				replayRecoverySummary := automationRecoverySummary("change-idempotency-key", "idempotencyKey", true, "idempotencyKey", nil, false, "idempotency-refresh")
				executionSummary := automationExecutionSummary(plan.plannedSteps, plan.plannedScreenshots, "blocked", "plan", "validation_failed")
				diff := planDiff("changed", tool.Name, plan.currentPlanID, expectedPlanID, idempotencyKey, plannedTools, plan.planInputFields, "idempotencyKey", "idempotencyKey", nil, false)
				evidence := JSONObject{
					"automationProfile":    ResolveAutomationProfile(runtime.env),
					"replay":               false,
					"idempotencyKey":       idempotencyKey,
					"planId":               plan.currentPlanID,
					"previousPlanId":       replay.planID,
					"expectedPlanId":       nullableString(expectedPlanID),
					"planAccepted":         true,
					"budget":               plan.budget,
					"plannedSteps":         plan.plannedSteps,
					"plannedScreenshots":   plan.plannedScreenshots,
					"plannedStepResults":   plan.plannedStepResults,
					"policyClassification": plan.policyClassification,
					"planDiff":             diff,
					"planSummary":          blockedPlanSummary,
					"auditSummary":         auditSummary,
					"recoverySummary":      replayRecoverySummary,
					"executionSummary":     executionSummary,
				}
				if replay.sourceAuditID != "" {
					evidence["sourceAuditId"] = replay.sourceAuditID
				}
				return Failure(tool, startedAt, "validation_failed", "automation.step idempotencyKey is already bound to a different plan.", "Reuse the key only with the same planId, or provide a new idempotencyKey for the changed arguments.", evidence, true)
			}
			replayPlanSummary := automationPlanSummary(plan.basePlanSummary, "replay", true, false, nil, "use-replay")
			auditSummary := automationAuditSummary(false, "replay-not-written", "idempotency-replay")
			replayRecoverySummary := automationRecoverySummary("use-replay", "idempotency-replay", false, nil, nil, false, "none")
			replayRecoverySummary["retryable"] = false
			executionSummary := automationExecutionSummary(plan.plannedSteps, plan.plannedScreenshots, "replay", nil, nil)
			data := cloneObject(replay.data)
			data["planSummary"] = replayPlanSummary
			data["auditSummary"] = auditSummary
			data["recoverySummary"] = replayRecoverySummary
			data["executionSummary"] = executionSummary
			data["replay"] = true
			data["idempotencyKey"] = idempotencyKey
			if replay.sourceAuditID != "" {
				data["sourceAuditId"] = replay.sourceAuditID
			}
			evidence := JSONObject{
				"automationProfile":  ResolveAutomationProfile(runtime.env),
				"replay":             true,
				"idempotencyKey":     idempotencyKey,
				"planId":             plan.currentPlanID,
				"expectedPlanId":     nullableString(expectedPlanID),
				"planAccepted":       true,
				"serial":             true,
				"planSummary":        replayPlanSummary,
				"auditSummary":       auditSummary,
				"recoverySummary":    replayRecoverySummary,
				"executionSummary":   executionSummary,
				"nativeStatus":       automationStepNativeStatus(plan),
				"verificationStatus": data["verificationStatus"],
			}
			if replay.sourceAuditID != "" {
				evidence["sourceAuditId"] = replay.sourceAuditID
			}
			return Success(tool, startedAt, data, evidence)
		}
	}
	if !dryRun {
		return runtime.automationStepExecute(tool, startedAt, args, plan, expectedPlanID, idempotencyKey, planSummary, recoverySummary, plannedTools)
	}

	auditReason := "not-required"
	if plan.auditRequired {
		auditReason = "dryRun"
	}
	auditSummary := automationAuditSummary(plan.auditRequired, "skipped-dry-run", auditReason)
	executionSummary := automationExecutionSummary(plan.plannedSteps, plan.plannedScreenshots, "dry-run", nil, nil)
	diffStatus := "baseline"
	if expectedPlanID != "" {
		diffStatus = "matched"
	}
	diff := planDiff(diffStatus, tool.Name, plan.currentPlanID, expectedPlanID, idempotencyKey, plannedTools, plan.planInputFields, "dryRun", "expectedPlanId", plan.currentPlanID, true)
	stepSummary := JSONObject{"plannedCount": plan.plannedSteps, "runCount": 0, "failedCount": 0, "plannedTools": plannedTools, "runTools": []string{}}
	data := JSONObject{
		"dryRun":               true,
		"planId":               plan.currentPlanID,
		"expectedPlanId":       nullableString(expectedPlanID),
		"planAccepted":         true,
		"idempotencyKey":       nullableString(idempotencyKey),
		"goal":                 stringValue(args["goal"], ""),
		"actionResult":         nil,
		"verification":         JSONObject{},
		"verificationStatus":   map[bool]string{true: "not-run", false: "not-requested"}[plan.hasExpectedVerification],
		"verificationChecks":   []JSONObject{},
		"planSummary":          planSummary,
		"auditSummary":         auditSummary,
		"recoverySummary":      recoverySummary,
		"executionSummary":     executionSummary,
		"policyClassification": plan.policyClassification,
		"sideEffects":          plan.sideEffects,
		"budget":               plan.budget,
		"plannedSteps":         plan.plannedSteps,
		"plannedScreenshots":   plan.plannedScreenshots,
		"plannedStepResults":   plan.plannedStepResults,
		"planDiff":             diff,
		"stepResults":          []JSONObject{},
		"stepSummary":          stepSummary,
		"auditRequired":        plan.auditRequired,
	}
	evidence := cloneObject(data)
	evidence["automationProfile"] = ResolveAutomationProfile(runtime.env)
	evidence["serial"] = true
	evidence["route"] = nil
	return Success(tool, startedAt, data, evidence)
}

func (runtime *Runtime) automationStepExecute(tool ToolDefinition, startedAt int64, args JSONObject, plan automationPlan, expectedPlanID string, idempotencyKey string, planSummary JSONObject, recoverySummary JSONObject, plannedTools []string) JSONObject {
	resolveTool := ToolByName["target.resolve"]
	previewTool := ToolByName["target.preview"]
	screenshotTool := ToolByName["screenshot.capture"]
	actionTool := ToolByName[plan.actionToolName]
	verifyArgs := objectValue(args["verify"])
	expectedVerification := objectValue(verifyArgs["expected"])
	resolveArgs := cloneObject(objectValue(args["resolve"]))
	actionArgs := objectValue(args["action"])
	resolveResult := runtime.targetResolve(resolveTool, NowMS(), resolveArgs)
	stepResults := []JSONObject{
		automationStepResult(0, "target.resolve", resolveResult),
	}
	if resolveResult["ok"] != true {
		executionSummary := automationExecutionSummary(plan.plannedSteps, plan.plannedScreenshots, "failed", "target.resolve", errorCode(resolveResult))
		executionSummary["stepsRun"] = 1
		return Failure(tool, startedAt, errorCode(resolveResult), errorMessage(resolveResult, "automation.step target.resolve failed."), errorNextAction(resolveResult, "Refine automation.step resolve input and retry."), JSONObject{
			"automationProfile":    ResolveAutomationProfile(runtime.env),
			"nativeStatus":         automationStepNativeStatus(plan),
			"planId":               plan.currentPlanID,
			"expectedPlanId":       nullableString(expectedPlanID),
			"planAccepted":         true,
			"idempotencyKey":       nullableString(idempotencyKey),
			"budget":               plan.budget,
			"plannedSteps":         plan.plannedSteps,
			"plannedScreenshots":   plan.plannedScreenshots,
			"plannedStepResults":   plan.plannedStepResults,
			"stepResults":          stepResults,
			"stepSummary":          automationStepSummary(plan.plannedSteps, plannedTools, stepResults),
			"policyClassification": plan.policyClassification,
			"planSummary":          planSummary,
			"recoverySummary":      automationRecoverySummary("refine-target", "target.resolve", true, "resolve", nil, true, "input-refinement"),
			"executionSummary":     executionSummary,
		}, true)
	}
	resolveData, _ := asObject(resolveResult["data"])
	targetID := stringValue(resolveData["targetId"], "")
	resolvedTarget := automationResolvedTarget(resolveData)
	verification := JSONObject{}
	actionResult := JSONObject{}
	nextIndex := len(stepResults)
	if plan.actionType == "preview" {
		previewResult := runtime.targetPreview(previewTool, NowMS(), JSONObject{"targetId": targetID, "includeScreenshot": false})
		stepResults = append(stepResults, automationStepResult(nextIndex, "target.preview", previewResult))
		if previewResult["ok"] != true {
			executionSummary := automationExecutionSummary(plan.plannedSteps, plan.plannedScreenshots, "failed", "target.preview", errorCode(previewResult))
			executionSummary["stepsRun"] = len(stepResults)
			return Failure(tool, startedAt, errorCode(previewResult), errorMessage(previewResult, "automation.step target.preview failed."), errorNextAction(previewResult, "Resolve a fresh target and retry preview."), JSONObject{
				"automationProfile":    ResolveAutomationProfile(runtime.env),
				"nativeStatus":         automationStepNativeStatus(plan),
				"planId":               plan.currentPlanID,
				"expectedPlanId":       nullableString(expectedPlanID),
				"planAccepted":         true,
				"idempotencyKey":       nullableString(idempotencyKey),
				"budget":               plan.budget,
				"plannedSteps":         plan.plannedSteps,
				"plannedScreenshots":   plan.plannedScreenshots,
				"plannedStepResults":   plan.plannedStepResults,
				"stepResults":          stepResults,
				"stepSummary":          automationStepSummary(plan.plannedSteps, plannedTools, stepResults),
				"policyClassification": plan.policyClassification,
				"planSummary":          planSummary,
				"recoverySummary":      automationRecoverySummary("inspect-step-results", "target.preview", false, nil, nil, false, "provider-health"),
				"executionSummary":     executionSummary,
			}, true)
		}
		previewData, _ := asObject(previewResult["data"])
		providerEvidence := objectValue(previewData["providerEvidence"])
		actionResult = cloneObject(previewData)
		actionResult["type"] = "preview"
		actionResult["provider"] = stringValue(previewResult["provider"], "")
		actionResult["route"] = stringValue(resolvedTarget["route"], "")
		actionResult["targetId"] = targetID
		actionResult["captureReliable"] = nullable(providerEvidence["captureReliable"])
	} else {
		if resolvedTarget["actionEligible"] == false {
			blockedResult := Failure(actionTool, NowMS(), "intrusive_fallback_required", automationStepIneligibleActionMessage(plan.actionType), automationStepIneligibleActionNextAction(plan.actionType), JSONObject{
				"provider":       "action-router",
				"targetId":       targetID,
				"route":          resolvedTarget["route"],
				"actionEligible": false,
				"preflight":      "actionEligibility",
				"nativeRuntime":  "go",
			}, true)
			stepResults = append(stepResults, automationStepResult(nextIndex, plan.actionToolName, blockedResult))
			return runtime.automationStepStopFailure(tool, startedAt, args, plan, expectedPlanID, idempotencyKey, planSummary, plannedTools, stepResults, blockedResult, automationStepIneligibleStopMessage(plan.actionType), JSONObject{
				"targetId":        targetID,
				"route":           resolvedTarget["route"],
				"resolvedTarget":  resolvedTarget,
				"actionEligible":  false,
				"actionPreflight": "actionEligibility",
				"verification":    verification,
			})
		}
		actionCallArgs := JSONObject{"targetId": targetID}
		if actionArgs["timeoutMs"] != nil {
			actionCallArgs["timeoutMs"] = actionArgs["timeoutMs"]
		}
		if plan.actionType == "scroll" {
			actionCallArgs["direction"] = stringValue(actionArgs["direction"], "down")
			actionCallArgs["amount"] = numberValue(actionArgs["amount"], 3)
		}
		if plan.actionType == "setValue" || plan.actionType == "select" {
			actionCallArgs["value"] = actionArgs["value"]
		}
		actionExecutionResult := runtime.automationStepRunAction(actionTool, NowMS(), plan.actionType, actionCallArgs)
		stepResults = append(stepResults, automationStepResult(nextIndex, plan.actionToolName, actionExecutionResult))
		if actionExecutionResult["ok"] != true {
			return runtime.automationStepStopFailure(tool, startedAt, args, plan, expectedPlanID, idempotencyKey, planSummary, plannedTools, stepResults, actionExecutionResult, automationStepActionFailureMessage(plan.actionType), JSONObject{
				"targetId":       targetID,
				"route":          resolvedTarget["route"],
				"resolvedTarget": resolvedTarget,
				"verification":   verification,
			})
		}
		actionResult = automationStepActionResult(plan.actionType, actionExecutionResult, actionArgs, targetID)
	}
	if verifyArgs["preview"] == true && plan.actionType != "preview" {
		previewResult := runtime.targetPreview(previewTool, NowMS(), JSONObject{"targetId": targetID, "includeScreenshot": false})
		stepResults = append(stepResults, automationStepResult(len(stepResults), "target.preview", previewResult))
		if previewResult["ok"] != true {
			return runtime.automationStepStopFailure(tool, startedAt, args, plan, expectedPlanID, idempotencyKey, planSummary, plannedTools, stepResults, previewResult, "automation.step stopped during preview verification.", JSONObject{
				"targetId":       targetID,
				"route":          resolvedTarget["route"],
				"resolvedTarget": resolvedTarget,
				"actionResult":   actionResult,
				"verification":   verification,
			})
		}
		previewData := objectValue(previewResult["data"])
		providerEvidence := objectValue(previewData["providerEvidence"])
		verification["preview"] = JSONObject{
			"provider":        stringValue(previewResult["provider"], ""),
			"bounds":          nullable(previewData["bounds"]),
			"captureReliable": nullable(providerEvidence["captureReliable"]),
		}
	}
	if verifyArgs["screenshot"] == true {
		screenshotArgs := JSONObject{
			"targetId":        targetID,
			"includePixels":   verifyArgs["includeScreenshotPixels"] == true,
			"reason":          stringValue(args["reason"], stringValue(args["goal"], "automation.step")),
			"evidenceLevel":   "debug",
			"maxOutputTokens": args["maxOutputTokens"],
		}
		if windowHandleHash := stringValue(resolveData["windowHandleHash"], ""); windowHandleHash != "" {
			screenshotArgs["windowHandleHash"] = windowHandleHash
		}
		screenshotResult := runtime.screenshotCapture(screenshotTool, NowMS(), screenshotArgs)
		stepResults = append(stepResults, automationStepResult(len(stepResults), "screenshot.capture", screenshotResult))
		if screenshotResult["ok"] != true {
			return runtime.automationStepScreenshotFailure(tool, startedAt, args, plan, expectedPlanID, idempotencyKey, planSummary, plannedTools, stepResults, resolvedTarget, actionResult, verification, screenshotResult)
		}
		screenshotData, _ := asObject(screenshotResult["data"])
		verification["screenshot"] = JSONObject{
			"provider":         stringValue(screenshotResult["provider"], ""),
			"artifactRef":      nullable(screenshotData["artifactRef"]),
			"bytes":            nullable(screenshotData["bytes"]),
			"captureReliable":  nullable(screenshotData["captureReliable"]),
			"fallbackRequired": nullable(screenshotData["fallbackRequired"]),
		}
	}
	verificationEvaluation := evaluateAutomationVerification(expectedVerification, resolvedTarget, verification, plan.actionType, actionResult)
	verification["status"] = verificationEvaluation["status"]
	verification["checks"] = verificationEvaluation["checks"]
	verification["checkCount"] = verificationEvaluation["checkCount"]
	verification["failedCount"] = verificationEvaluation["failedCount"]
	verification["failedCheckNames"] = verificationEvaluation["failedCheckNames"]
	if plan.hasExpectedVerification {
		verifyEvidence := JSONObject{
			"targetId":                     targetID,
			"route":                        resolvedTarget["route"],
			"verificationStatus":           verificationEvaluation["status"],
			"verificationCheckCount":       verificationEvaluation["checkCount"],
			"verificationFailedCount":      verificationEvaluation["failedCount"],
			"verificationFailedCheckNames": verificationEvaluation["failedCheckNames"],
			"verificationChecks":           verificationEvaluation["checks"],
			"nativeRuntime":                "go",
		}
		var verifyResult JSONObject
		if verificationEvaluation["status"] == "failed" {
			verifyResult = Failure(tool, NowMS(), "verification_failed", "automation.step verification expectations were not met.", "Inspect verificationChecks, refine verify.expected, or resolve a target that satisfies the expected state.", verifyEvidence, true)
		} else {
			verifyResult = Success(tool, NowMS(), JSONObject{
				"targetId":                     targetID,
				"route":                        resolvedTarget["route"],
				"verificationStatus":           verificationEvaluation["status"],
				"verificationCheckCount":       verificationEvaluation["checkCount"],
				"verificationFailedCount":      verificationEvaluation["failedCount"],
				"verificationFailedCheckNames": verificationEvaluation["failedCheckNames"],
				"verificationChecks":           verificationEvaluation["checks"],
			}, verifyEvidence)
		}
		stepResults = append(stepResults, automationStepResult(len(stepResults), "automation.verify", verifyResult))
	}
	executionSummary := automationExecutionSummary(plan.plannedSteps, plan.plannedScreenshots, "completed", nil, nil)
	executionSummary["stepsRun"] = len(stepResults)
	if len(stepResults) > 0 {
		executionSummary["lastStep"] = stepResults[len(stepResults)-1]["tool"]
	}
	diffStatus := "matched"
	if expectedPlanID == "" {
		diffStatus = "baseline"
	}
	diff := planDiff(diffStatus, tool.Name, plan.currentPlanID, expectedPlanID, idempotencyKey, plannedTools, plan.planInputFields, "execute", "expectedPlanId", plan.currentPlanID, expectedPlanID == "")
	stepSummary := automationStepSummary(plan.plannedSteps, plannedTools, stepResults)
	recoverySummary = automationRecoverySummary("none", nil, false, nil, nil, false, "none")
	if verificationEvaluation["status"] == "failed" {
		executionSummary = automationExecutionSummary(plan.plannedSteps, plan.plannedScreenshots, "stopped", "automation.verify", "verification_failed")
		executionSummary["stepsRun"] = len(stepResults)
		executionSummary["stoppedAt"] = len(stepResults) - 1
		executionSummary["lastStep"] = "automation.verify"
		recoverySummary = automationRecoverySummary("refine-verification", "verification_failed", false, "verify.expected", nil, false, "input-refinement")
		recoverySummary["failedStep"] = "automation.verify"
		recoverySummary["failedCheckNames"] = verificationEvaluation["failedCheckNames"]
		recoverySummary["nextInputPaths"] = verificationInputPaths(verificationEvaluation["failedCheckNames"])
		auditSummary := automationAuditSummary(plan.auditRequired, "written", "failure")
		audit := runtime.automationStepWriteAudit(tool, plan, args, expectedPlanID, idempotencyKey, "failure", auditSummary, recoverySummary, executionSummary, stepResults, JSONObject{
			"targetId":                          targetID,
			"route":                             resolvedTarget["route"],
			"resolvedTarget":                    resolvedTarget,
			"actionResult":                      actionResult,
			"verification":                      verification,
			"verificationStatus":                verificationEvaluation["status"],
			"verificationCheckCount":            verificationEvaluation["checkCount"],
			"verificationFailedCount":           verificationEvaluation["failedCount"],
			"verificationFailedCheckNames":      verificationEvaluation["failedCheckNames"],
			"verificationChecks":                verificationEvaluation["checks"],
			"verificationFailedCheckInputPaths": recoverySummary["nextInputPaths"],
		})
		auditSummary = automationFinalAuditSummary(auditSummary, "failure", audit)
		evidence := JSONObject{
			"automationProfile":            ResolveAutomationProfile(runtime.env),
			"nativeStatus":                 automationStepNativeStatus(plan),
			"planId":                       plan.currentPlanID,
			"expectedPlanId":               nullableString(expectedPlanID),
			"planAccepted":                 true,
			"idempotencyKey":               nullableString(idempotencyKey),
			"budget":                       plan.budget,
			"plannedSteps":                 plan.plannedSteps,
			"plannedScreenshots":           plan.plannedScreenshots,
			"plannedStepResults":           plan.plannedStepResults,
			"stepResults":                  stepResults,
			"stepSummary":                  automationStepSummary(plan.plannedSteps, plannedTools, stepResults),
			"policyClassification":         plan.policyClassification,
			"planSummary":                  planSummary,
			"auditSummary":                 auditSummary,
			"recoverySummary":              recoverySummary,
			"executionSummary":             executionSummary,
			"resolvedTarget":               resolvedTarget,
			"actionResult":                 actionResult,
			"verification":                 verification,
			"verificationStatus":           verificationEvaluation["status"],
			"verificationCheckCount":       verificationEvaluation["checkCount"],
			"verificationFailedCount":      verificationEvaluation["failedCount"],
			"verificationFailedCheckNames": verificationEvaluation["failedCheckNames"],
			"verificationChecks":           verificationEvaluation["checks"],
			"auditRequired":                plan.auditRequired,
			"targetId":                     targetID,
			"route":                        resolvedTarget["route"],
		}
		addObjectFields(evidence, audit)
		return Failure(tool, startedAt, "verification_failed", "automation.step verification expectations were not met.", "Inspect verificationChecks, refine verify.expected, or resolve a target that satisfies the expected state.", evidence, true)
	}
	auditSummary := automationAuditSummary(plan.auditRequired, map[bool]string{true: "written", false: "skipped-not-required"}[plan.auditRequired], map[bool]string{true: "success", false: "not-required"}[plan.auditRequired])
	audit := runtime.automationStepWriteAudit(tool, plan, args, expectedPlanID, idempotencyKey, "success", auditSummary, recoverySummary, executionSummary, stepResults, JSONObject{
		"targetId":                     targetID,
		"route":                        resolvedTarget["route"],
		"resolvedTarget":               resolvedTarget,
		"actionResult":                 actionResult,
		"verification":                 verification,
		"verificationStatus":           verificationEvaluation["status"],
		"verificationCheckCount":       verificationEvaluation["checkCount"],
		"verificationFailedCount":      verificationEvaluation["failedCount"],
		"verificationFailedCheckNames": verificationEvaluation["failedCheckNames"],
		"verificationChecks":           verificationEvaluation["checks"],
	})
	auditSummary = automationFinalAuditSummary(auditSummary, "success", audit)
	data := JSONObject{
		"dryRun":                       false,
		"planId":                       plan.currentPlanID,
		"expectedPlanId":               nullableString(expectedPlanID),
		"planAccepted":                 true,
		"idempotencyKey":               nullableString(idempotencyKey),
		"goal":                         stringValue(args["goal"], ""),
		"resolvedTarget":               resolvedTarget,
		"actionResult":                 actionResult,
		"verification":                 verification,
		"verificationStatus":           verificationEvaluation["status"],
		"verificationChecks":           verificationEvaluation["checks"],
		"verificationCheckCount":       verificationEvaluation["checkCount"],
		"verificationFailedCount":      verificationEvaluation["failedCount"],
		"verificationFailedCheckNames": verificationEvaluation["failedCheckNames"],
		"planSummary":                  planSummary,
		"auditSummary":                 auditSummary,
		"recoverySummary":              recoverySummary,
		"executionSummary":             executionSummary,
		"policyClassification":         plan.policyClassification,
		"sideEffects":                  plan.sideEffects,
		"budget":                       plan.budget,
		"plannedSteps":                 plan.plannedSteps,
		"plannedScreenshots":           plan.plannedScreenshots,
		"plannedStepResults":           plan.plannedStepResults,
		"planDiff":                     diff,
		"stepResults":                  stepResults,
		"stepSummary":                  stepSummary,
		"auditRequired":                plan.auditRequired,
		"stepsRun":                     len(stepResults),
		"targetId":                     targetID,
	}
	addObjectFields(data, audit)
	if idempotencyKey != "" {
		runtime.rememberCompletedIdempotencyRecord(automationStepReplayPrefix+idempotencyKey, completedIdempotencyRecord{
			planID:        plan.currentPlanID,
			data:          data,
			sourceAuditID: stringValue(audit["auditId"], ""),
		})
	}
	evidence := cloneObject(data)
	evidence["automationProfile"] = ResolveAutomationProfile(runtime.env)
	evidence["serial"] = true
	evidence["nativeStatus"] = automationStepNativeStatus(plan)
	evidence["route"] = stringValue(resolvedTarget["route"], "")
	return Success(tool, startedAt, data, evidence)
}

func (runtime *Runtime) automationStepRunAction(tool ToolDefinition, startedAt int64, actionType string, args JSONObject) JSONObject {
	switch actionType {
	case "click":
		return runtime.actionClick(tool, startedAt, args)
	case "scroll":
		return runtime.actionScroll(tool, startedAt, args)
	case "setValue":
		return runtime.actionSetValue(tool, startedAt, args)
	case "select":
		return runtime.actionSelect(tool, startedAt, args)
	default:
		return Failure(tool, startedAt, "validation_failed", "Unsupported automation.step action type: "+actionType+".", "Use preview, click, scroll, setValue, or select.", JSONObject{"nativeRuntime": "go"}, false)
	}
}

func automationStepActionResult(actionType string, result JSONObject, actionArgs JSONObject, targetID string) JSONObject {
	data := objectValue(result["data"])
	evidence := objectValue(result["evidence"])
	action := objectValue(data["action"])
	route := data["route"]
	if route == nil {
		route = action["route"]
	}
	output := JSONObject{
		"type":              actionType,
		"provider":          stringValue(result["provider"], ""),
		"route":             nullable(route),
		"targetId":          targetID,
		"pointerMoved":      nullable(evidence["pointerMoved"]),
		"foregroundChanged": nullable(evidence["foregroundChanged"]),
	}
	if actionType == "click" {
		pointerClicked := evidence["pointerClicked"]
		if pointerClicked == nil {
			pointerClicked = action["pointerClicked"]
		}
		output["pointerClicked"] = nullable(pointerClicked)
	}
	if actionType == "scroll" {
		output["direction"] = stringValue(evidence["direction"], stringValue(actionArgs["direction"], "down"))
		output["amount"] = numberValue(evidence["amount"], numberValue(actionArgs["amount"], 3))
	}
	if actionType == "setValue" || actionType == "select" {
		valueLength := data["valueLength"]
		if valueLength == nil {
			valueLength = evidence["valueLength"]
		}
		output["valueLength"] = nullable(valueLength)
		output["bounds"] = nullable(action["bounds"])
	}
	return output
}

func (runtime *Runtime) automationStepStopFailure(tool ToolDefinition, startedAt int64, args JSONObject, plan automationPlan, expectedPlanID string, idempotencyKey string, planSummary JSONObject, plannedTools []string, stepResults []JSONObject, result JSONObject, message string, extra JSONObject) JSONObject {
	code := errorCode(result)
	stoppedAt := len(stepResults) - 1
	failedStep := ""
	if stoppedAt >= 0 {
		failedStep = stringValue(stepResults[stoppedAt]["tool"], "")
	}
	executionSummary := automationExecutionSummary(plan.plannedSteps, plan.plannedScreenshots, "stopped", failedStep, code)
	executionSummary["stepsRun"] = len(stepResults)
	executionSummary["stoppedAt"] = stoppedAt
	executionSummary["lastStep"] = failedStep
	executionSummary["failedTraceId"] = result["traceId"]

	recoveryAction := "inspect-step-results"
	nextRetryClass := "inspect"
	nextInputPath := any(nil)
	nextInputValue := any(nil)
	nextPlanRequired := false
	nextInputFeasible := false
	nextInputPaths := []string{}
	switch code {
	case "intrusive_fallback_required":
		recoveryAction = "refine-target"
		nextRetryClass = "input-refinement"
		nextInputPath = "resolve.query"
		nextInputPaths = []string{"resolve.kind", "resolve.query", "action.type"}
		if plan.actionType == "setValue" || plan.actionType == "select" {
			nextInputPaths = append(nextInputPaths, "action.value")
		}
	case "target_not_found", "stale_target":
		recoveryAction = "refine-target"
		nextRetryClass = "input-refinement"
		nextPlanRequired = true
		nextInputPath = "resolve"
		nextInputFeasible = true
		nextInputPaths = []string{"resolve.kind", "resolve.query"}
	case "provider_unavailable":
		nextRetryClass = "provider-health"
	case "budget_exceeded":
		if retryDelay, ok := retryDelayMsFromEvidence(objectValue(result["evidence"])); ok {
			recoveryAction = "wait-and-retry"
			nextRetryClass = "wait"
			nextInputPath = "budget.maxScreenshots"
			nextInputPaths = []string{"budget.maxScreenshots"}
			nextInputValue = retryDelay
		}
	}
	recoverySummary := automationRecoverySummary(recoveryAction, code, nextPlanRequired, nextInputPath, nextInputValue, nextInputFeasible, nextRetryClass)
	recoverySummary["failedStep"] = nullableString(failedStep)
	recoverySummary["nextInputPaths"] = nextInputPaths
	if nextRetryClass == "wait" {
		recoverySummary["retryDelayMs"] = nextInputValue
		recoverySummary["retryBudgetHint"] = "screenshot.throttle"
	}

	auditSummary := automationAuditSummary(plan.auditRequired, map[bool]string{true: "written", false: "not-required"}[plan.auditRequired], map[bool]string{true: "failure", false: "not-required"}[plan.auditRequired])
	audit := runtime.automationStepWriteAudit(tool, plan, args, expectedPlanID, idempotencyKey, "failure", auditSummary, recoverySummary, executionSummary, stepResults, JSONObject{
		"targetId":        extra["targetId"],
		"route":           extra["route"],
		"resolvedTarget":  extra["resolvedTarget"],
		"actionResult":    extra["actionResult"],
		"actionEligible":  extra["actionEligible"],
		"actionPreflight": extra["actionPreflight"],
		"verification":    extra["verification"],
		"stoppedAt":       stoppedAt,
		"errorCode":       code,
	})
	auditSummary = automationFinalAuditSummary(auditSummary, "failure", audit)
	evidence := JSONObject{
		"automationProfile":    ResolveAutomationProfile(runtime.env),
		"nativeStatus":         automationStepNativeStatus(plan),
		"planId":               plan.currentPlanID,
		"expectedPlanId":       nullableString(expectedPlanID),
		"planAccepted":         true,
		"idempotencyKey":       nullableString(idempotencyKey),
		"budget":               plan.budget,
		"plannedSteps":         plan.plannedSteps,
		"plannedScreenshots":   plan.plannedScreenshots,
		"plannedStepResults":   plan.plannedStepResults,
		"stepResults":          stepResults,
		"stepSummary":          automationStepSummary(plan.plannedSteps, plannedTools, stepResults),
		"policyClassification": plan.policyClassification,
		"planSummary":          planSummary,
		"auditSummary":         auditSummary,
		"recoverySummary":      recoverySummary,
		"executionSummary":     executionSummary,
		"auditRequired":        plan.auditRequired,
		"stoppedAt":            stoppedAt,
		"errorCode":            code,
	}
	addObjectFields(evidence, extra)
	addObjectFields(evidence, audit)
	return Failure(tool, startedAt, code, message, "Inspect stepResults, refine the target or provider configuration, then retry.", evidence, true)
}

func automationStepIneligibleActionMessage(actionType string) string {
	switch actionType {
	case "click":
		return "Resolved target is not eligible for low-impact click."
	case "scroll":
		return "Resolved target is not eligible for low-impact scroll."
	case "setValue":
		return "Resolved target is not eligible for low-impact setValue."
	case "select":
		return "Resolved target is not eligible for low-impact select."
	default:
		return "Resolved target is not eligible for the requested low-impact action."
	}
}

func automationStepIneligibleActionNextAction(actionType string) string {
	if actionType == "setValue" || actionType == "select" {
		return "Resolve a semantic UIA or DOM target with actionEligible=true, or run preview-only verification."
	}
	return "Resolve a semantic UIA, DOM, or Maa target with actionEligible=true, or run preview-only verification."
}

func automationStepIneligibleStopMessage(actionType string) string {
	switch actionType {
	case "click":
		return "automation.step stopped before clicking because the resolved target is not action eligible."
	case "scroll":
		return "automation.step stopped before scrolling because the resolved target is not action eligible."
	case "setValue":
		return "automation.step stopped before setting a value because the resolved target is not action eligible."
	case "select":
		return "automation.step stopped before selecting a value because the resolved target is not action eligible."
	default:
		return "automation.step stopped before action execution because the resolved target is not action eligible."
	}
}

func automationStepActionFailureMessage(actionType string) string {
	switch actionType {
	case "click":
		return "automation.step stopped while clicking the target."
	case "scroll":
		return "automation.step stopped while scrolling the target."
	case "setValue":
		return "automation.step stopped while setting the target value."
	case "select":
		return "automation.step stopped while selecting the target value."
	default:
		return "automation.step stopped while executing the target action."
	}
}

func (runtime *Runtime) automationStepScreenshotFailure(tool ToolDefinition, startedAt int64, args JSONObject, plan automationPlan, expectedPlanID string, idempotencyKey string, planSummary JSONObject, plannedTools []string, stepResults []JSONObject, resolvedTarget JSONObject, actionResult JSONObject, verification JSONObject, screenshotResult JSONObject) JSONObject {
	code := errorCode(screenshotResult)
	executionSummary := automationExecutionSummary(plan.plannedSteps, plan.plannedScreenshots, "stopped", "screenshot.capture", code)
	executionSummary["stepsRun"] = len(stepResults)
	executionSummary["stoppedAt"] = len(stepResults) - 1
	executionSummary["lastStep"] = "screenshot.capture"

	recoverySummary := automationRecoverySummary("inspect-step-results", code, false, nil, nil, false, map[bool]string{true: "provider-health", false: "inspect"}[code == "provider_unavailable"])
	recoverySummary["failedStep"] = "screenshot.capture"
	recoverySummary["nextInputPaths"] = []string{}
	recoverySummary["retryDelayMs"] = nil
	recoverySummary["retryBudgetHint"] = nil
	if retryDelay, ok := retryDelayMsFromEvidence(objectValue(screenshotResult["evidence"])); code == "budget_exceeded" && ok {
		recoverySummary = automationRecoverySummary("wait-and-retry", code, false, nil, nil, false, "wait")
		recoverySummary["failedStep"] = "screenshot.capture"
		recoverySummary["nextInputPaths"] = []string{"budget.maxScreenshots"}
		recoverySummary["retryDelayMs"] = retryDelay
		recoverySummary["retryBudgetHint"] = "screenshot.throttle"
	}

	auditSummary := automationAuditSummary(plan.auditRequired, map[bool]string{true: "written", false: "not-required"}[plan.auditRequired], map[bool]string{true: "failure", false: "not-required"}[plan.auditRequired])
	audit := runtime.automationStepWriteAudit(tool, plan, args, expectedPlanID, idempotencyKey, "failure", auditSummary, recoverySummary, executionSummary, stepResults, JSONObject{
		"targetId":       resolvedTarget["targetId"],
		"route":          resolvedTarget["route"],
		"resolvedTarget": resolvedTarget,
		"actionResult":   actionResult,
		"verification":   verification,
		"stoppedAt":      len(stepResults) - 1,
		"errorCode":      code,
	})
	auditSummary = automationFinalAuditSummary(auditSummary, "failure", audit)

	evidence := JSONObject{
		"automationProfile":    ResolveAutomationProfile(runtime.env),
		"nativeStatus":         automationStepNativeStatus(plan),
		"planId":               plan.currentPlanID,
		"expectedPlanId":       nullableString(expectedPlanID),
		"planAccepted":         true,
		"idempotencyKey":       nullableString(idempotencyKey),
		"budget":               plan.budget,
		"plannedSteps":         plan.plannedSteps,
		"plannedScreenshots":   plan.plannedScreenshots,
		"plannedStepResults":   plan.plannedStepResults,
		"stepResults":          stepResults,
		"stepSummary":          automationStepSummary(plan.plannedSteps, plannedTools, stepResults),
		"policyClassification": plan.policyClassification,
		"planSummary":          planSummary,
		"auditSummary":         auditSummary,
		"recoverySummary":      recoverySummary,
		"executionSummary":     executionSummary,
		"resolvedTarget":       resolvedTarget,
		"actionResult":         actionResult,
		"verification":         verification,
		"auditRequired":        plan.auditRequired,
		"targetId":             resolvedTarget["targetId"],
		"route":                resolvedTarget["route"],
		"stoppedAt":            len(stepResults) - 1,
		"errorCode":            code,
	}
	addObjectFields(evidence, audit)
	return Failure(tool, startedAt, code, "automation.step stopped during screenshot verification.", "Inspect stepResults, refine the target or provider configuration, then retry.", evidence, true)
}

func automationStepNativeStatus(plan automationPlan) string {
	if plan.actionType != "preview" {
		if plan.plannedScreenshots > 0 {
			return "semantic-action-screenshot-verification-executor"
		}
		return "semantic-action-executor"
	}
	if plan.plannedScreenshots > 0 {
		return "preview-screenshot-verification-executor"
	}
	return "observe-only-preview-executor"
}

func retryDelayMsFromEvidence(evidence JSONObject) (int64, bool) {
	minIntervalMs := numberValue(evidence["minIntervalMs"], nan())
	elapsedMs := numberValue(evidence["elapsedMs"], nan())
	if !allFinite(minIntervalMs, elapsedMs) {
		return 0, false
	}
	delay := math.Ceil(minIntervalMs - elapsedMs)
	if delay < 0 {
		delay = 0
	}
	return int64(delay), true
}

func automationResolvedTarget(resolveData JSONObject) JSONObject {
	return JSONObject{
		"targetId":       stringValue(resolveData["targetId"], ""),
		"route":          nullable(resolveData["route"]),
		"bounds":         nullable(resolveData["bounds"]),
		"confidence":     nullable(resolveData["confidence"]),
		"stalenessMs":    nullable(resolveData["stalenessMs"]),
		"actionEligible": nullable(resolveData["actionEligible"]),
	}
}

func evaluateAutomationVerification(expected JSONObject, resolvedTarget JSONObject, verification JSONObject, actionType string, actionResult JSONObject) JSONObject {
	checks := []JSONObject{}
	addCheck := func(name string, actualValue any) {
		expectedValue, hasExpected := expected[name]
		if !hasExpected {
			return
		}
		checks = append(checks, JSONObject{
			"name":     name,
			"expected": expectedValue,
			"actual":   nullable(actualValue),
			"passed":   jsonScalarEqual(expectedValue, actualValue),
		})
	}
	addMinimumCheck := func(name string, actualValue any) {
		expectedValue, hasExpected := expected[name]
		if !hasExpected {
			return
		}
		minimum := numberValue(expectedValue, nan())
		actual := numberValue(actualValue, nan())
		var actualOutput any
		if allFinite(actual) {
			actualOutput = actual
		}
		checks = append(checks, JSONObject{
			"name":            name,
			"expectedMinimum": expectedValue,
			"actual":          actualOutput,
			"passed":          allFinite(minimum, actual) && actual >= minimum,
		})
	}
	addMaximumCheck := func(name string, actualValue any) {
		expectedValue, hasExpected := expected[name]
		if !hasExpected {
			return
		}
		maximum := numberValue(expectedValue, nan())
		actual := numberValue(actualValue, nan())
		var actualOutput any
		if allFinite(actual) {
			actualOutput = actual
		}
		checks = append(checks, JSONObject{
			"name":            name,
			"expectedMaximum": expectedValue,
			"actual":          actualOutput,
			"passed":          allFinite(maximum, actual) && actual <= maximum,
		})
	}

	route := actionResult["route"]
	if route == nil {
		route = resolvedTarget["route"]
	}
	addCheck("route", route)
	addCheck("actionEligible", resolvedTarget["actionEligible"])
	addMinimumCheck("minConfidence", resolvedTarget["confidence"])
	addMaximumCheck("maxStalenessMs", resolvedTarget["stalenessMs"])

	preview := objectValue(verification["preview"])
	previewCaptureReliable := preview["captureReliable"]
	if previewCaptureReliable == nil && actionType == "preview" {
		previewCaptureReliable = actionResult["captureReliable"]
	}
	addCheck("previewCaptureReliable", previewCaptureReliable)

	screenshot := objectValue(verification["screenshot"])
	addCheck("screenshotCaptureReliable", screenshot["captureReliable"])
	actualActionType := actionResult["type"]
	if actualActionType == nil {
		actualActionType = actionType
	}
	addCheck("actionType", actualActionType)
	addCheck("actionProvider", actionResult["provider"])
	addCheck("pointerMoved", actionResult["pointerMoved"])
	addCheck("pointerClicked", actionResult["pointerClicked"])
	addCheck("foregroundChanged", actionResult["foregroundChanged"])
	addCheck("valueLength", actionResult["valueLength"])

	failedCount := 0
	failedNames := []string{}
	for _, check := range checks {
		if check["passed"] == false {
			failedCount++
			if name := stringValue(check["name"], ""); name != "" && len(failedNames) < 8 {
				failedNames = append(failedNames, name)
			}
		}
	}
	status := "not-requested"
	if len(checks) > 0 {
		status = "passed"
	}
	if len(failedNames) > 0 {
		status = "failed"
	}
	return JSONObject{
		"status":           status,
		"checks":           checks,
		"checkCount":       len(checks),
		"failedCount":      failedCount,
		"failedCheckNames": failedNames,
	}
}

func jsonScalarEqual(expected any, actual any) bool {
	if expectedNumber, ok := numericValue(expected); ok {
		if actualNumber, actualOK := numericValue(actual); actualOK {
			return expectedNumber == actualNumber
		}
	}
	return reflect.DeepEqual(expected, actual)
}

func verificationInputPaths(rawFailedNames any) []string {
	failedNames := stringSlice(rawFailedNames)
	paths := make([]string, 0, len(failedNames))
	for _, name := range failedNames {
		paths = append(paths, "verify.expected."+name)
	}
	return paths
}

func automationFinalAuditSummary(summary JSONObject, outcome string, audit JSONObject) JSONObject {
	next := cloneObject(summary)
	if stringValue(next["reason"], "") != "not-required" {
		next["willWrite"] = true
		next["written"] = audit["auditId"] != nil
	}
	next["outcome"] = outcome
	if audit["auditId"] != nil {
		next["audit"] = audit
	}
	if audit["auditError"] != nil {
		next["auditError"] = audit["auditError"]
	}
	return next
}

func (runtime *Runtime) automationStepWriteAudit(tool ToolDefinition, plan automationPlan, args JSONObject, expectedPlanID string, idempotencyKey string, outcome string, auditSummary JSONObject, recoverySummary JSONObject, executionSummary JSONObject, stepResults []JSONObject, extra JSONObject) JSONObject {
	if !plan.auditRequired {
		return JSONObject{}
	}
	summary := JSONObject{
		"outcome":              outcome,
		"goal":                 stringValue(args["goal"], ""),
		"planId":               plan.currentPlanID,
		"expectedPlanId":       nullableString(expectedPlanID),
		"planAccepted":         true,
		"idempotencyKey":       nullableString(idempotencyKey),
		"planSummary":          automationPlanSummary(plan.basePlanSummary, "ready", true, true, nil, "execute"),
		"policyClassification": plan.policyClassification,
		"sideEffects":          plan.sideEffects,
		"auditRequired":        plan.auditRequired,
		"auditSummary":         auditSummary,
		"recoverySummary":      recoverySummary,
		"executionSummary":     executionSummary,
		"budget":               plan.budget,
		"plannedSteps":         plan.plannedSteps,
		"plannedScreenshots":   plan.plannedScreenshots,
		"stepsRun":             len(stepResults),
		"stepResults":          stepResults,
	}
	addObjectFields(summary, extra)
	audit, err := writeAuditRecord(runtime.env, JSONObject{
		"action":     tool.Name,
		"capability": tool.Capability,
		"profile":    ResolveAutomationProfile(runtime.env),
		"reason":     stringValue(args["reason"], stringValue(args["goal"], "automation.step")),
		"summary":    summary,
	})
	if err != nil {
		return JSONObject{"auditError": err.Error()}
	}
	return audit
}

func automationStepResult(index int, toolName string, result JSONObject) JSONObject {
	stepResult := JSONObject{
		"index":      index,
		"tool":       toolName,
		"ok":         result["ok"] == true,
		"durationMs": result["durationMs"],
		"traceId":    stringValue(result["traceId"], ""),
		"errorCode":  nil,
		"evidence":   workflowStepEvidence(result),
	}
	if errorObject, ok := asObject(result["error"]); ok {
		stepResult["errorCode"] = errorObject["code"]
	}
	return stepResult
}

func automationStepSummary(plannedCount int, plannedTools []string, stepResults []JSONObject) JSONObject {
	runTools := make([]string, 0, len(stepResults))
	failedCount := 0
	for _, stepResult := range stepResults {
		runTools = append(runTools, stringValue(stepResult["tool"], ""))
		if stepResult["ok"] != true {
			failedCount++
		}
	}
	return JSONObject{
		"plannedCount": plannedCount,
		"runCount":     len(stepResults),
		"failedCount":  failedCount,
		"plannedTools": plannedTools,
		"runTools":     runTools,
	}
}

func errorCode(result JSONObject) string {
	if errorObject, ok := asObject(result["error"]); ok {
		return stringValue(errorObject["code"], "validation_failed")
	}
	return "validation_failed"
}

func errorMessage(result JSONObject, fallback string) string {
	if errorObject, ok := asObject(result["error"]); ok {
		return stringValue(errorObject["message"], fallback)
	}
	return fallback
}

func errorNextAction(result JSONObject, fallback string) string {
	if errorObject, ok := asObject(result["error"]); ok {
		return stringValue(errorObject["nextAction"], fallback)
	}
	return fallback
}

func (runtime *Runtime) automationStepBudgetFailure(tool ToolDefinition, startedAt int64, plan automationPlan, reason string, inputPath string, inputValue int) JSONObject {
	planSummary := automationPlanSummary(plan.basePlanSummary, "budget-blocked", false, false, reason, "adjust-budget")
	auditSummary := automationAuditSummary(plan.auditRequired, "skipped-budget", reason)
	recoverySummary := automationRecoverySummary("adjust-budget", reason, true, inputPath, inputValue, true, "budget-adjustment")
	recoverySummary["retryBudgetHint"] = inputPath
	executionSummary := automationExecutionSummary(plan.plannedSteps, plan.plannedScreenshots, "blocked", "budget", "budget_exceeded")
	return Failure(tool, startedAt, "budget_exceeded", "automation.step planned work exceeds "+inputPath+".", "Increase the budget or remove preview/screenshot verification.", JSONObject{
		"automationProfile":    ResolveAutomationProfile(runtime.env),
		"budget":               plan.budget,
		"plannedSteps":         plan.plannedSteps,
		"plannedScreenshots":   plan.plannedScreenshots,
		"plannedStepResults":   plan.plannedStepResults,
		"policyClassification": plan.policyClassification,
		"planSummary":          planSummary,
		"auditSummary":         auditSummary,
		"recoverySummary":      recoverySummary,
		"executionSummary":     executionSummary,
	}, true)
}

func (runtime *Runtime) workflowRun(tool ToolDefinition, startedAt int64, args JSONObject) JSONObject {
	if blocked := runtime.intrusiveSystemActionPreflight(tool, startedAt, args); blocked != nil {
		return blocked
	}
	plan, planErr := buildWorkflowPlan(args)
	if planErr != nil {
		return Failure(tool, startedAt, "validation_failed", stringValue(planErr["message"], "workflow.run plan validation failed."), stringValue(planErr["nextAction"], "Fix the workflow.run arguments."), JSONObject{"automationProfile": ResolveAutomationProfile(runtime.env)}, true)
	}
	dryRun := args["dryRun"] == true
	expectedPlanID := stringValue(args["expectedPlanId"], "")
	idempotencyKey := stringValue(args["idempotencyKey"], "")
	profile := ResolveAutomationProfile(runtime.env)

	if plan.recoveryPatchError != nil {
		planSummary := workflowPlanSummary(plan, "plan-blocked", false, false, "recoveryPatches", "refine-target")
		auditSummary := workflowAuditSummary("skipped-plan-blocked", "recoveryPatches")
		recoverySummary := workflowRecoverySummary("refine-target", stringValue(plan.recoveryPatchError["reason"], "recoveryPatches"), true, "recoveryPatches", nil, false, "input-refinement")
		recoverySummary["failedStep"] = "recoveryPatches"
		executionSummary := workflowExecutionSummary("blocked", len(plan.steps), "recoveryPatches", "validation_failed")
		evidence := JSONObject{
			"automationProfile": ResolveAutomationProfile(runtime.env),
			"planAccepted":      false,
			"serial":            true,
			"maxSteps":          workflowMaxSteps,
			"plannedSteps":      len(plan.steps),
			"planSummary":       planSummary,
			"auditSummary":      auditSummary,
			"recoverySummary":   recoverySummary,
			"executionSummary":  executionSummary,
		}
		addObjectFields(evidence, plan.recoveryPatchSummary)
		addObjectFields(evidence, plan.recoveryPatchProvenance)
		return Failure(tool, startedAt, "validation_failed", "workflow.run recoveryPatches contains an unsupported patch.", "Use patches returned by innerRecoveryWorkflowInputPatches.", evidence, true)
	}

	for index, step := range plan.steps {
		stepTool := stringValue(step["tool"], "")
		if !workflowAllowlist[stepTool] || stepTool == "workflow.run" {
			return runtime.workflowPlanBlocked(tool, startedAt, plan, "validation_failed", "Workflow step uses a disallowed tool: "+stepTool, "Use only the internal Windows Control MCP workflow allowlist.", "workflowAllowlist", "refine-target", "steps."+strconv.Itoa(index)+".tool", nil, false, index, stepTool)
		}
		if isWorkflowSystemTool(stepTool) && profile != "system-auto" && profile != "dev-auto" {
			return runtime.workflowPlanBlocked(tool, startedAt, plan, "capability_disabled", "Workflow step requires system-auto or dev-auto: "+stepTool, "Use desktop workflow steps only, or enable a system automation profile for exec/admin/Maa pipeline steps.", "automationProfile", "refresh-plan", "automationProfile", "system-auto", false, index, stepTool)
		}
		if isWorkflowPhysicalInputTool(stepTool) && profile != "input-auto" && profile != "dev-auto" {
			return runtime.workflowPlanBlocked(tool, startedAt, plan, "capability_disabled", "Workflow step requires input-auto or dev-auto: "+stepTool, "Use non-physical workflow steps, or enable dev-auto for workflows that require pointer or keyboard fallback.", "automationProfile", "refresh-plan", "automationProfile", "dev-auto", false, index, stepTool)
		}
	}

	planAccepted := expectedPlanID == "" || expectedPlanID == plan.currentPlanID
	if !planAccepted {
		planSummary := workflowPlanSummary(plan, "plan-blocked", false, false, "expectedPlanId", "refresh-plan")
		auditSummary := workflowAuditSummary("skipped-plan-blocked", "expectedPlanId")
		recoverySummary := workflowRecoverySummary("refresh-plan", "expectedPlanId", true, "expectedPlanId", plan.currentPlanID, true, "plan-refresh")
		executionSummary := workflowExecutionSummary("blocked", len(plan.steps), "plan", "validation_failed")
		diff := planDiff("changed", tool.Name, plan.currentPlanID, expectedPlanID, idempotencyKey, plan.plannedTools, plan.planInputFields, "expectedPlanId", "expectedPlanId", plan.currentPlanID, true)
		evidence := JSONObject{
			"automationProfile": ResolveAutomationProfile(runtime.env),
			"dryRun":            false,
			"replay":            false,
			"planId":            plan.currentPlanID,
			"expectedPlanId":    expectedPlanID,
			"idempotencyKey":    nullableString(idempotencyKey),
			"planAccepted":      false,
			"serial":            true,
			"maxSteps":          workflowMaxSteps,
			"plannedSteps":      len(plan.steps),
			"planDiff":          diff,
			"planSummary":       planSummary,
			"auditSummary":      auditSummary,
			"recoverySummary":   recoverySummary,
			"executionSummary":  executionSummary,
		}
		addObjectFields(evidence, plan.recoveryPatchSummary)
		addObjectFields(evidence, plan.recoveryPatchProvenance)
		return Failure(tool, startedAt, "validation_failed", "workflow.run expectedPlanId does not match the current plan.", "Run dryRun again or pass the matching planId for the current workflow steps.", evidence, true)
	}

	planSummary := workflowPlanSummary(plan, "ready", true, !dryRun, nil, map[bool]string{true: "submit-plan", false: "execute"}[dryRun])
	recoverySummary := workflowRecoverySummary(map[bool]string{true: "submit-plan", false: "none"}[dryRun], map[bool]any{true: "dryRun", false: nil}[dryRun], false, map[bool]any{true: "expectedPlanId", false: nil}[dryRun], map[bool]any{true: plan.currentPlanID, false: nil}[dryRun], dryRun, map[bool]string{true: "plan-refresh", false: "none"}[dryRun])
	if !dryRun && idempotencyKey != "" {
		replayKey := workflowRunReplayPrefix + idempotencyKey
		if replay, ok := runtime.completedIdempotencyKeys[replayKey]; ok {
			if replay.planID != plan.currentPlanID {
				blockedPlanSummary := workflowPlanSummary(plan, "plan-blocked", false, false, "idempotencyKey", "change-idempotency-key")
				auditSummary := workflowAuditSummary("skipped-plan-blocked", "idempotencyKey")
				recoverySummary := workflowRecoverySummary("change-idempotency-key", "idempotencyKey", true, "idempotencyKey", nil, false, "idempotency-refresh")
				executionSummary := workflowExecutionSummary("blocked", len(plan.steps), "plan", "validation_failed")
				diff := planDiff("changed", tool.Name, plan.currentPlanID, expectedPlanID, idempotencyKey, plan.plannedTools, plan.planInputFields, "idempotencyKey", "idempotencyKey", nil, false)
				evidence := JSONObject{
					"automationProfile": ResolveAutomationProfile(runtime.env),
					"dryRun":            false,
					"replay":            false,
					"idempotencyKey":    idempotencyKey,
					"planId":            plan.currentPlanID,
					"previousPlanId":    replay.planID,
					"expectedPlanId":    nullableString(expectedPlanID),
					"planAccepted":      true,
					"serial":            true,
					"maxSteps":          workflowMaxSteps,
					"plannedSteps":      len(plan.steps),
					"planDiff":          diff,
					"planSummary":       blockedPlanSummary,
					"auditSummary":      auditSummary,
					"recoverySummary":   recoverySummary,
					"executionSummary":  executionSummary,
				}
				addObjectFields(evidence, plan.recoveryPatchSummary)
				addObjectFields(evidence, plan.recoveryPatchProvenance)
				if replay.sourceAuditID != "" {
					evidence["sourceAuditId"] = replay.sourceAuditID
				}
				return Failure(tool, startedAt, "validation_failed", "workflow.run idempotencyKey is already bound to a different plan.", "Reuse the key only with the same planId, or provide a new idempotencyKey for the changed workflow steps.", evidence, true)
			}
			replayPlanSummary := workflowPlanSummary(plan, "replay", true, false, nil, "use-replay")
			auditSummary := workflowAuditSummary("replay-not-written", "idempotency-replay")
			replayRecoverySummary := workflowRecoverySummary("use-replay", "idempotency-replay", false, nil, nil, false, "none")
			replayRecoverySummary["retryable"] = false
			executionSummary := workflowExecutionSummary("replay", len(plan.steps), nil, nil)
			data := cloneObject(replay.data)
			data["planSummary"] = replayPlanSummary
			data["auditSummary"] = auditSummary
			data["recoverySummary"] = replayRecoverySummary
			data["executionSummary"] = executionSummary
			data["replay"] = true
			data["idempotencyKey"] = idempotencyKey
			addObjectFields(data, plan.recoveryPatchSummary)
			addObjectFields(data, plan.recoveryPatchProvenance)
			if replay.sourceAuditID != "" {
				data["sourceAuditId"] = replay.sourceAuditID
			}
			evidence := JSONObject{
				"automationProfile": ResolveAutomationProfile(runtime.env),
				"trustedFullAuto":   IsTrustedFullAuto(runtime.env),
				"replay":            true,
				"idempotencyKey":    idempotencyKey,
				"planId":            plan.currentPlanID,
				"expectedPlanId":    nullableString(expectedPlanID),
				"planAccepted":      true,
				"serial":            true,
				"maxSteps":          workflowMaxSteps,
				"plannedSteps":      len(plan.steps),
				"planSummary":       replayPlanSummary,
				"auditSummary":      auditSummary,
				"recoverySummary":   replayRecoverySummary,
				"executionSummary":  executionSummary,
			}
			addObjectFields(evidence, plan.recoveryPatchSummary)
			addObjectFields(evidence, plan.recoveryPatchProvenance)
			if replay.sourceAuditID != "" {
				evidence["sourceAuditId"] = replay.sourceAuditID
			}
			return Success(tool, startedAt, data, evidence)
		}
	}
	if dryRun {
		auditSummary := workflowAuditSummary("skipped-dry-run", "dryRun")
		executionSummary := workflowExecutionSummary("dry-run", len(plan.steps), nil, nil)
		diffStatus := "baseline"
		if expectedPlanID != "" {
			diffStatus = "matched"
		}
		diff := planDiff(diffStatus, tool.Name, plan.currentPlanID, expectedPlanID, idempotencyKey, plan.plannedTools, plan.planInputFields, "dryRun", "expectedPlanId", plan.currentPlanID, true)
		stepSummary := JSONObject{"plannedCount": len(plan.steps), "runCount": 0, "failedCount": 0, "plannedTools": plan.plannedTools, "runTools": []string{}}
		data := JSONObject{
			"dryRun":           true,
			"planId":           plan.currentPlanID,
			"expectedPlanId":   nullableString(expectedPlanID),
			"idempotencyKey":   nullableString(idempotencyKey),
			"planAccepted":     true,
			"stepsRun":         0,
			"stepResults":      []JSONObject{},
			"stepSummary":      stepSummary,
			"planSummary":      planSummary,
			"auditSummary":     auditSummary,
			"recoverySummary":  recoverySummary,
			"executionSummary": executionSummary,
			"planDiff":         diff,
		}
		addObjectFields(data, plan.recoveryPatchSummary)
		addObjectFields(data, plan.recoveryPatchProvenance)
		evidence := cloneObject(data)
		evidence["automationProfile"] = ResolveAutomationProfile(runtime.env)
		evidence["trustedFullAuto"] = IsTrustedFullAuto(runtime.env)
		evidence["serial"] = true
		evidence["maxSteps"] = workflowMaxSteps
		evidence["plannedSteps"] = len(plan.steps)
		return Success(tool, startedAt, data, evidence)
	}

	return runtime.workflowExecute(tool, startedAt, args, plan, planSummary, expectedPlanID, idempotencyKey)
}

func (runtime *Runtime) workflowExecute(tool ToolDefinition, startedAt int64, args JSONObject, plan workflowPlan, planSummary JSONObject, expectedPlanID string, idempotencyKey string) JSONObject {
	reason := stringValue(args["reason"], "")
	if reason == "" && IsTrustedFullAuto(runtime.env) {
		reason = fullAutoReason(tool, runtime.env)
	}
	stepResults := []JSONObject{}
	runTools := []string{}
	for index, step := range plan.steps {
		stepTool := stringValue(step["tool"], "")
		stepArgs := objectValue(step["arguments"])
		stepStartedAt := NowMS()
		result := runtime.RunTool(stepTool, stepArgs)
		runTools = append(runTools, stepTool)
		stepResult := JSONObject{
			"index":      index,
			"tool":       stepTool,
			"ok":         result["ok"] == true,
			"durationMs": NowMS() - stepStartedAt,
			"traceId":    stringValue(result["traceId"], ""),
			"errorCode":  nil,
			"evidence":   workflowStepEvidence(result),
		}
		if errorObject, ok := asObject(result["error"]); ok {
			stepResult["errorCode"] = errorObject["code"]
		}
		stepResults = append(stepResults, stepResult)
		if result["ok"] != true {
			errorCode := stringValue(stepResult["errorCode"], "validation_failed")
			auditSummary := workflowAuditSummary("written", "failure")
			auditSummary["outcome"] = "failure"
			auditSummary["willWrite"] = true
			auditSummary["written"] = true
			recoverySummary := workflowRecoverySummary("inspect-step-results", errorCode, false, nil, nil, false, "inspect-step-results")
			addObjectFields(recoverySummary, workflowInnerRecoveryHints(result, index))
			executionSummary := workflowExecutionSummary("stopped", len(plan.steps), stepTool, errorCode)
			executionSummary["stepsRun"] = len(stepResults)
			executionSummary["stoppedAt"] = index
			stepSummary := JSONObject{"plannedCount": len(plan.steps), "runCount": len(stepResults), "failedCount": 1, "plannedTools": plan.plannedTools, "runTools": runTools}
			audit := runtime.workflowWriteAudit(tool, plan, reason, expectedPlanID, idempotencyKey, "failure", auditSummary, recoverySummary, executionSummary, stepResults)
			if auditID := stringValue(audit["auditId"], ""); auditID != "" {
				auditSummary["auditId"] = auditID
			}
			evidence := JSONObject{
				"reason":            reason,
				"planId":            plan.currentPlanID,
				"expectedPlanId":    nullableString(expectedPlanID),
				"idempotencyKey":    nullableString(idempotencyKey),
				"planAccepted":      true,
				"serial":            true,
				"maxSteps":          workflowMaxSteps,
				"plannedSteps":      len(plan.steps),
				"stepsRun":          len(stepResults),
				"stoppedAt":         index,
				"failedTraceId":     stringValue(stepResult["traceId"], ""),
				"stepResults":       stepResults,
				"stepSummary":       stepSummary,
				"planSummary":       planSummary,
				"auditSummary":      auditSummary,
				"recoverySummary":   recoverySummary,
				"executionSummary":  executionSummary,
				"automationProfile": ResolveAutomationProfile(runtime.env),
				"trustedFullAuto":   IsTrustedFullAuto(runtime.env),
			}
			for key, value := range audit {
				evidence[key] = value
			}
			addObjectFields(evidence, plan.recoveryPatchSummary)
			addObjectFields(evidence, plan.recoveryPatchProvenance)
			return Failure(tool, startedAt, errorCode, "Workflow stopped at step "+strconv.Itoa(index)+": "+stepTool, "Inspect stepResults and fix the failing step before retrying.", evidence, true)
		}
	}

	recoverySummary := workflowRecoverySummary("none", nil, false, nil, nil, false, "none")
	executionSummary := workflowExecutionSummary("completed", len(plan.steps), nil, nil)
	executionSummary["stepsRun"] = len(stepResults)
	if len(stepResults) > 0 {
		executionSummary["lastStep"] = stepResults[len(stepResults)-1]["tool"]
	}
	auditSummary := workflowAuditSummary("written", "success")
	auditSummary["outcome"] = "success"
	auditSummary["willWrite"] = true
	auditSummary["written"] = true
	stepSummary := JSONObject{"plannedCount": len(plan.steps), "runCount": len(stepResults), "failedCount": 0, "plannedTools": plan.plannedTools, "runTools": runTools}
	audit := runtime.workflowWriteAudit(tool, plan, reason, expectedPlanID, idempotencyKey, "success", auditSummary, recoverySummary, executionSummary, stepResults)
	if auditID := stringValue(audit["auditId"], ""); auditID != "" {
		auditSummary["auditId"] = auditID
	}
	data := JSONObject{
		"dryRun":           false,
		"planId":           plan.currentPlanID,
		"expectedPlanId":   nullableString(expectedPlanID),
		"idempotencyKey":   nullableString(idempotencyKey),
		"planAccepted":     true,
		"stepsRun":         len(stepResults),
		"stepResults":      stepResults,
		"stepSummary":      stepSummary,
		"planSummary":      planSummary,
		"auditSummary":     auditSummary,
		"recoverySummary":  recoverySummary,
		"executionSummary": executionSummary,
	}
	addObjectFields(data, plan.recoveryPatchSummary)
	addObjectFields(data, plan.recoveryPatchProvenance)
	evidence := cloneObject(data)
	evidence["serial"] = true
	evidence["maxSteps"] = workflowMaxSteps
	evidence["reason"] = reason
	evidence["automationProfile"] = ResolveAutomationProfile(runtime.env)
	evidence["trustedFullAuto"] = IsTrustedFullAuto(runtime.env)
	for key, value := range audit {
		evidence[key] = value
	}
	if idempotencyKey != "" {
		runtime.rememberCompletedIdempotencyRecord(workflowRunReplayPrefix+idempotencyKey, completedIdempotencyRecord{
			planID:        plan.currentPlanID,
			data:          data,
			sourceAuditID: stringValue(audit["auditId"], ""),
		})
	}
	return Success(tool, startedAt, data, evidence)
}

func (runtime *Runtime) rememberCompletedIdempotencyRecord(replayKey string, record completedIdempotencyRecord) {
	if runtime.completedIdempotencyKeys == nil {
		runtime.completedIdempotencyKeys = map[string]completedIdempotencyRecord{}
	}
	if _, exists := runtime.completedIdempotencyKeys[replayKey]; !exists {
		runtime.completedIdempotencyOrder = append(runtime.completedIdempotencyOrder, replayKey)
	}
	runtime.completedIdempotencyKeys[replayKey] = record
	replayPrefix := ""
	if index := strings.Index(replayKey, ":"); index >= 0 {
		replayPrefix = replayKey[:index+1]
	}
	namespaceCount := 0
	for key := range runtime.completedIdempotencyKeys {
		if replayPrefix == "" || strings.HasPrefix(key, replayPrefix) {
			namespaceCount++
		}
	}
	for namespaceCount > maxIdempotencyKeys {
		oldestIndex := -1
		oldestKey := ""
		for index, key := range runtime.completedIdempotencyOrder {
			if replayPrefix == "" || strings.HasPrefix(key, replayPrefix) {
				oldestIndex = index
				oldestKey = key
				break
			}
		}
		if oldestIndex < 0 {
			break
		}
		delete(runtime.completedIdempotencyKeys, oldestKey)
		runtime.completedIdempotencyOrder = append(runtime.completedIdempotencyOrder[:oldestIndex], runtime.completedIdempotencyOrder[oldestIndex+1:]...)
		namespaceCount--
	}
}

func (runtime *Runtime) workflowWriteAudit(tool ToolDefinition, plan workflowPlan, reason string, expectedPlanID string, idempotencyKey string, outcome string, auditSummary JSONObject, recoverySummary JSONObject, executionSummary JSONObject, stepResults []JSONObject) JSONObject {
	summary := JSONObject{
		"outcome":          outcome,
		"planId":           plan.currentPlanID,
		"expectedPlanId":   nullableString(expectedPlanID),
		"idempotencyKey":   nullableString(idempotencyKey),
		"planAccepted":     true,
		"planSummary":      workflowPlanSummary(plan, "ready", true, true, nil, "execute"),
		"auditSummary":     auditSummary,
		"recoverySummary":  recoverySummary,
		"executionSummary": executionSummary,
		"stepsRun":         len(stepResults),
		"stepResults":      stepResults,
	}
	addObjectFields(summary, plan.recoveryPatchSummary)
	addObjectFields(summary, plan.recoveryPatchProvenance)
	audit, err := writeAuditRecord(runtime.env, JSONObject{
		"action":     tool.Name,
		"capability": tool.Capability,
		"profile":    ResolveAutomationProfile(runtime.env),
		"reason":     reason,
		"summary":    summary,
	})
	if err != nil {
		return JSONObject{"auditError": err.Error()}
	}
	return audit
}

func workflowStepEvidence(result JSONObject) JSONObject {
	evidence := JSONObject{
		"ok":         result["ok"] == true,
		"capability": stringValue(result["capability"], ""),
		"provider":   stringValue(result["provider"], ""),
	}
	if errorObject, ok := asObject(result["error"]); ok {
		evidence["errorCode"] = errorObject["code"]
	}
	if outputBudget, ok := asObject(result["outputBudget"]); ok {
		evidence["outputBudget"] = outputBudget
	}
	return evidence
}

func (runtime *Runtime) workflowPlanBlocked(tool ToolDefinition, startedAt int64, plan workflowPlan, code string, message string, nextAction string, blockedReason string, recoveryAction string, nextInputPath string, nextInputValue any, nextInputFeasible bool, failedStepIndex int, stepTool string) JSONObject {
	planSummary := workflowPlanSummary(plan, "plan-blocked", false, false, blockedReason, "refresh-plan")
	auditSummary := workflowAuditSummary("skipped-plan-blocked", blockedReason)
	recoverySummary := workflowRecoverySummary(recoveryAction, blockedReason, true, nextInputPath, nextInputValue, nextInputFeasible, "plan-refresh")
	if recoveryAction == "refine-target" {
		recoverySummary["nextRetryClass"] = "input-refinement"
	}
	executionSummary := workflowExecutionSummary("blocked", len(plan.steps), nextInputPath, code)
	evidence := JSONObject{
		"automationProfile": ResolveAutomationProfile(runtime.env),
		"planId":            plan.currentPlanID,
		"expectedPlanId":    nil,
		"planAccepted":      true,
		"serial":            true,
		"maxSteps":          workflowMaxSteps,
		"plannedSteps":      len(plan.steps),
		"failedStepIndex":   failedStepIndex,
		"stepTool":          stepTool,
		"planSummary":       planSummary,
		"auditSummary":      auditSummary,
		"recoverySummary":   recoverySummary,
		"executionSummary":  executionSummary,
	}
	addObjectFields(evidence, plan.recoveryPatchSummary)
	addObjectFields(evidence, plan.recoveryPatchProvenance)
	return Failure(tool, startedAt, code, message, nextAction, evidence, true)
}

func (runtime *Runtime) policyManifest(visibleTools []string, enabledOptionalTools []string) JSONObject {
	profile := ResolveAutomationProfile(runtime.env)
	return JSONObject{
		"automationProfile":     profile,
		"profileSource":         profileSource(runtime.env),
		"legacyProfileAlias":    runtime.env["WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO"] == "1" || lower(runtime.env["WINDOWS_CONTROL_MCP_PROFILE"]) == "full-auto",
		"trustedFullAuto":       IsTrustedFullAuto(runtime.env),
		"acknowledgementWaived": profile != "manual",
		"policyMode":            map[bool]string{true: "manual-gated", false: "profile-automation"}[profile == "manual"],
		"publicSurface":         "default-lightweight",
		"defaultEvidenceLevel":  "summary",
		"outputBudgetHint":      "maxOutputTokens",
		"responseControlArgs":   []string{"evidenceLevel", "maxOutputTokens"},
		"responseControlArgsExcludedFromPlanIdentity": true,
		"planIdentityExcludedArgs":                    []string{"evidenceLevel", "maxOutputTokens"},
		"publicToolCount":                             len(DefaultToolNames),
		"hiddenToolScope":                             "profile-gateable-hidden-tools",
		"visibleToolCount":                            len(visibleTools),
		"hiddenToolCount":                             len(HiddenToolNames),
		"hiddenTools":                                 HiddenToolNames,
		"enabledOptionalToolCount":                    len(enabledOptionalTools),
		"enabledOptionalTools":                        enabledOptionalTools,
		"defaultClosedLoopTools":                      []string{"automation.step"},
		"workflowTools":                               []string{"workflow.run"},
		"auditRequiredToolCount":                      len(AuditRequiredToolNames),
		"auditRequiredTools":                          AuditRequiredToolNames,
		"auditRequiredVisibleToolCount":               countVisibleTools(visibleTools, AuditRequiredToolNames),
		"auditRequiredVisibleTools":                   intersectTools(visibleTools, AuditRequiredToolNames),
		"internalQueryToolCount":                      len(InternalQueryToolNames),
		"internalQueryTools":                          InternalQueryToolNames,
		"explicitEnvOnlyToolCount":                    len(ExplicitEnvOnlyToolNames),
		"explicitEnvOnlyTools":                        ExplicitEnvOnlyToolNames,
		"envGatedToolCount":                           len(ListEnvGatedToolNames()),
		"envGatedTools":                               ListEnvGatedToolNames(),
		"hostTransport":                               runtime.envOrDefault("WINDOWS_CONTROL_MCP_HOST_TRANSPORT", "named-pipe"),
		"agentAutoStart":                              false,
		"heavyProvidersStarted":                       false,
		"targetBindingRequired":                       true,
		"screenshotTargetRequired":                    true,
		"clipboardTextOptIn":                          true,
		"argvOnlyExec":                                true,
		"silentTargetFallbackAllowed":                 false,
		"nativeRuntime":                               "go",
		"currentProfileGate":                          ProfileGateManifest(profile),
		"profileGateCount":                            len(AutomationProfileNames),
		"profileGates":                                ListProfileGateManifests(),
	}
}

func countVisibleTools(visibleTools []string, names []string) int {
	return len(intersectTools(visibleTools, names))
}

func intersectTools(visibleTools []string, names []string) []string {
	visible := stringSet(visibleTools)
	result := []string{}
	for _, name := range names {
		if visible[name] {
			result = append(result, name)
		}
	}
	return result
}

func (runtime *Runtime) envOrDefault(key string, fallback string) string {
	if value := runtime.env[key]; value != "" {
		return value
	}
	return fallback
}

func stripResponseControlArgs(value any) JSONObject {
	args, _ := asObject(value)
	next := JSONObject{}
	for key, item := range args {
		if key != "evidenceLevel" && key != "maxOutputTokens" {
			next[key] = item
		}
	}
	return next
}

func ListProfileGateProfiles(name string) []string {
	profiles := []string{}
	for _, profile := range AutomationProfileNames {
		if stringSet(ListAutomationProfileToolNames(profile))[name] {
			profiles = append(profiles, profile)
		}
	}
	return profiles
}

func hiddenToolsForResponse(includeHidden bool) []string {
	if includeHidden {
		return HiddenToolNames
	}
	return []string{}
}

func appendUnique(base []string, values ...string) []string {
	seen := stringSet(base)
	for _, value := range values {
		if !seen[value] {
			base = append(base, value)
			seen[value] = true
		}
	}
	return base
}

func HostDLLPath(env RuntimeEnv) string {
	if value := env["WINDOWS_CONTROL_MCP_HOST_DLL"]; value != "" {
		return value
	}
	root := repositoryRoot()
	return filepath.Join(root, "host", "WindowsControl.Host", "bin", "Release", "net10.0-windows", "WindowsControl.Host.dll")
}

func RunHostCommand(env RuntimeEnv, command string, args ...string) (JSONObject, error) {
	dll := HostDLLPath(env)
	if !fileExists(dll) {
		return nil, errors.New("Windows host exec-probe is not built: " + dll)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	cmdArgs := append([]string{dll, command}, args...)
	cmd := exec.CommandContext(ctx, "dotnet", cmdArgs...)
	output, err := cmd.Output()
	if err != nil {
		if len(output) == 0 {
			return nil, err
		}
	}
	var payload JSONObject
	if err := json.Unmarshal(output, &payload); err != nil {
		return nil, err
	}
	if ok, _ := payload["ok"].(bool); !ok {
		code, _ := payload["code"].(string)
		message, _ := payload["message"].(string)
		if code == "" {
			code = "provider_unavailable"
		}
		if message == "" {
			message = code
		}
		return nil, &HostCommandError{Code: code, Message: message, Payload: payload}
	}
	return payload, nil
}

func clampInt(value int, min int, max int) int {
	if value < min {
		return min
	}
	if value > max {
		return max
	}
	return value
}

func nan() float64 {
	return math.NaN()
}

func allFinite(values ...float64) bool {
	for _, value := range values {
		if math.IsNaN(value) || math.IsInf(value, 0) {
			return false
		}
	}
	return true
}

func round(value float64) float64 {
	return math.Round(value)
}

func numberValueString(value string, fallback float64) float64 {
	parsed, err := strconv.ParseFloat(value, 64)
	if err != nil || math.IsNaN(parsed) || math.IsInf(parsed, 0) {
		return fallback
	}
	return parsed
}

func repositoryRoot() string {
	wd, err := os.Getwd()
	if err != nil {
		return "."
	}
	dir := wd
	for {
		if fileExists(filepath.Join(dir, "package.json")) && fileExists(filepath.Join(dir, "host", "WindowsControl.Host", "WindowsControl.Host.csproj")) {
			return dir
		}
		parent := filepath.Dir(dir)
		if parent == dir {
			return wd
		}
		dir = parent
	}
}

func runtimeDir(env RuntimeEnv) string {
	if value := env["WINDOWS_CONTROL_MCP_RUNTIME_DIR"]; value != "" {
		return value
	}
	if value := env["LOCALAPPDATA"]; value != "" {
		return filepath.Join(value, "WindowsControlMcp")
	}
	return filepath.Join(os.TempDir(), "WindowsControlMcp")
}

func hostStatus(env RuntimeEnv) string {
	if fileExists(HostDLLPath(env)) {
		return "available"
	}
	return "unavailable"
}

func hostWarnings(env RuntimeEnv) []string {
	if fileExists(HostDLLPath(env)) {
		return []string{}
	}
	return []string{"Windows host is not built."}
}

func (runtime *Runtime) providerHealthStatuses() []JSONObject {
	hostBuilt := fileExists(HostDLLPath(runtime.env))
	hostSupported := runtimeGOOS() == "windows"
	return []JSONObject{
		{
			"provider":  "core",
			"status":    "available",
			"latencyMs": 0,
			"warnings":  []string{},
			"evidence": JSONObject{
				"pid":           os.Getpid(),
				"adapterOnly":   true,
				"nativeRuntime": "go",
			},
		},
		{
			"provider":  "powershell-probe",
			"status":    map[bool]string{true: "available", false: "unavailable"}[hostSupported],
			"latencyMs": 0,
			"warnings":  map[bool][]string{true: []string{}, false: []string{"PowerShell Windows probes require win32 platform."}}[hostSupported],
			"evidence":  JSONObject{"platform": runtimeGOOS()},
		},
		{
			"provider":  "agent",
			"status":    "disabled",
			"latencyMs": 0,
			"warnings":  []string{"MCP adapter does not auto-start the agent."},
			"evidence":  JSONObject{"port": int(numberValueString(runtime.envOrDefault("WINDOWS_CONTROL_MCP_AGENT_PORT", "43127"), 43127))},
		},
		createWindowsHostProviderStatus(runtime.env, hostBuilt, hostSupported),
		maaHealth(runtime.env),
		runtime.domProviderStatus(),
	}
}

func createWindowsHostProviderStatus(env RuntimeEnv, hostBuilt bool, hostSupported bool) JSONObject {
	windowsStatus := "unsupported"
	status := "warning"
	warnings := []string{"Native .NET host requires win32 platform."}
	if hostSupported {
		if hostBuilt {
			windowsStatus = "available"
			status = "available"
			warnings = []string{"Native .NET host exec-probe is available; named-pipe server mode is implemented and smoke-tested."}
		} else {
			windowsStatus = "unavailable"
			status = "warning"
			warnings = []string{"Native .NET host exec-probe is not built; using lightweight probes where possible."}
		}
	}
	return JSONObject{
		"provider":      "windows-host",
		"status":        status,
		"windowsStatus": windowsStatus,
		"latencyMs":     0,
		"warnings":      warnings,
		"evidence": JSONObject{
			"transport":     runtimeEnvOrDefault(env, "WINDOWS_CONTROL_MCP_HOST_TRANSPORT", "named-pipe"),
			"hostDll":       HostDLLPath(env),
			"hostBuilt":     hostBuilt,
			"hostTransport": runtimeEnvOrDefault(env, "WINDOWS_CONTROL_MCP_HOST_TRANSPORT", "named-pipe"),
			"windowsStatus": windowsStatus,
		},
	}
}

func attachProviderActionHints(statuses []JSONObject, env RuntimeEnv) []JSONObject {
	result := make([]JSONObject, 0, len(statuses))
	for _, status := range statuses {
		next := cloneObject(status)
		if hint := providerActionHint(status, env); hint != nil {
			next["actionHint"] = hint
		}
		result = append(result, next)
	}
	return result
}

func providerActionHint(status JSONObject, env RuntimeEnv) JSONObject {
	if stringValue(status["status"], "available") == "available" {
		return nil
	}
	provider := stringValue(status["provider"], "")
	switch provider {
	case "agent":
		return JSONObject{
			"provider":   provider,
			"action":     "start-agent",
			"inputPath":  "external.agent",
			"inputValue": int(numberValueString(runtimeEnvOrDefault(env, "WINDOWS_CONTROL_MCP_AGENT_PORT", "43127"), 43127)),
			"feasible":   false,
		}
	case "dom":
		return JSONObject{
			"provider":   provider,
			"action":     "configure-endpoint",
			"inputPath":  "WINDOWS_CONTROL_MCP_CDP_ENDPOINT",
			"inputValue": env["WINDOWS_CONTROL_MCP_CDP_ENDPOINT"] != "",
			"feasible":   false,
		}
	case "maa":
		return JSONObject{
			"provider":   provider,
			"action":     "enable-provider-or-mock",
			"inputPath":  "WINDOWS_CONTROL_MCP_MAA_MOCK",
			"inputValue": env["WINDOWS_CONTROL_MCP_MAA_MOCK"] == "1",
			"feasible":   false,
		}
	case "windows-host":
		return JSONObject{
			"provider":   provider,
			"action":     "build-host-probe",
			"inputPath":  "WINDOWS_CONTROL_MCP_HOST_TRANSPORT",
			"inputValue": runtimeEnvOrDefault(env, "WINDOWS_CONTROL_MCP_HOST_TRANSPORT", "named-pipe"),
			"feasible":   false,
		}
	case "powershell-probe":
		return JSONObject{
			"provider":   provider,
			"action":     "run-on-windows",
			"inputPath":  "process.platform",
			"inputValue": runtimeGOOS(),
			"feasible":   false,
		}
	default:
		return JSONObject{
			"provider":   provider,
			"action":     "inspect-provider",
			"inputPath":  "provider.health.providers",
			"inputValue": provider,
			"feasible":   false,
		}
	}
}

func summarizeProviderHealth(statuses []JSONObject, requested []string) (JSONObject, []string) {
	requestedSet := stringSet(requested)
	filtered := []JSONObject{}
	knownProviders := map[string]bool{}
	for _, status := range statuses {
		provider := stringValue(status["provider"], "")
		if provider == "" {
			continue
		}
		knownProviders[provider] = true
		if len(requestedSet) == 0 || requestedSet[provider] {
			filtered = append(filtered, status)
		}
	}
	unknownRequested := []string{}
	for _, provider := range requested {
		if !knownProviders[provider] {
			unknownRequested = append(unknownRequested, provider)
		}
	}

	issueProviders := []string{}
	providerActionHints := []JSONObject{}
	warnings := []string{}
	for _, status := range filtered {
		statusWarnings := stringSlice(status["warnings"])
		warnings = append(warnings, statusWarnings...)
		if stringValue(status["status"], "available") != "available" {
			issueProviders = append(issueProviders, stringValue(status["provider"], ""))
		}
		if hint, ok := asObject(status["actionHint"]); ok && hint != nil {
			providerActionHints = append(providerActionHints, hint)
		}
	}
	for _, provider := range unknownRequested {
		warnings = append(warnings, "Unknown requested provider: "+provider)
	}

	return JSONObject{
		"providers":                     filtered,
		"requestedProviderCount":       len(requested),
		"unknownRequestedProviderCount": len(unknownRequested),
		"unknownRequestedProviders":    unknownRequested,
		"providerAvailableCount":       countProviderStatus(filtered, "available"),
		"providerIssueCount":           len(issueProviders),
		"providerDisabledCount":        countProviderStatus(filtered, "disabled"),
		"providerUnavailableCount":     countProviderStatus(filtered, "unavailable"),
		"providerWarningCount":         countProviderStatus(filtered, "warning"),
		"issueProviders":               issueProviders,
		"providerActionHints":          providerActionHints,
	}, warnings
}

func runtimeEnvOrDefault(env RuntimeEnv, key string, fallback string) string {
	if value := env[key]; value != "" {
		return value
	}
	return fallback
}

func providerStatusFromEnv(env RuntimeEnv, key string) string {
	if env[key] != "" {
		return "available"
	}
	return "disabled"
}

func countProviderStatus(statuses []JSONObject, status string) int {
	count := 0
	for _, item := range statuses {
		if item["status"] == status {
			count++
		}
	}
	return count
}

func profileSource(env RuntimeEnv) string {
	if env["WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO"] == "1" {
		return "WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO"
	}
	if env["WINDOWS_CONTROL_MCP_PROFILE"] != "" {
		return "WINDOWS_CONTROL_MCP_PROFILE"
	}
	return "manual-default"
}

func fileExists(path string) bool {
	info, err := os.Stat(path)
	return err == nil && !info.IsDir()
}

func mustGetwd() string {
	wd, err := os.Getwd()
	if err != nil {
		return ""
	}
	return wd
}

func runtimeGOOS() string {
	return runtime.GOOS
}

func runtimeGOARCH() string {
	return runtime.GOARCH
}

func runtimeVersion() string {
	return runtime.Version()
}
