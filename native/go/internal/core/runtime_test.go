package core

import (
	"bufio"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	goruntime "runtime"
	"strings"
	"sync"
	"testing"
)

func TestDefaultToolListMatchesContract(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	tools := runtime.ListTools()
	if len(tools) != len(DefaultToolNames) {
		t.Fatalf("tool count = %d, want %d", len(tools), len(DefaultToolNames))
	}
	for index, tool := range tools {
		if tool.Name != DefaultToolNames[index] {
			t.Fatalf("tool[%d] = %s, want %s", index, tool.Name, DefaultToolNames[index])
		}
	}
}

func TestHealthDebugResultIncludesOutputBudget(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	result := runtime.RunTool("health", map[string]any{})
	result = ApplyEvidenceLevel(result, "debug", 1)
	if result["ok"] != true {
		t.Fatalf("health ok = %v", result["ok"])
	}
	if result["data"] == nil {
		t.Fatalf("debug result must preserve data")
	}
	budget, ok := result["outputBudget"].(JSONObject)
	if !ok {
		t.Fatalf("missing outputBudget: %#v", result["outputBudget"])
	}
	if budget["status"] != "over-budget" {
		t.Fatalf("budget status = %v, want over-budget", budget["status"])
	}
	if budget["recommendedEvidenceLevel"] != "standard" {
		t.Fatalf("recommended evidence = %v, want standard", budget["recommendedEvidenceLevel"])
	}
}

func TestHiddenToolReturnsCapabilityDisabled(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	result := runtime.RunTool("exec.run", map[string]any{"argv": []string{"whoami"}})
	if result["ok"] != false {
		t.Fatalf("exec.run ok = %v, want false", result["ok"])
	}
	errorObject, ok := result["error"].(JSONObject)
	if !ok {
		t.Fatalf("missing error object: %#v", result["error"])
	}
	if errorObject["code"] != "capability_disabled" {
		t.Fatalf("error code = %v, want capability_disabled", errorObject["code"])
	}
}

func TestUnknownToolReturnsDiscoveryGuidance(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	result := runtime.RunTool("missing.tool", map[string]any{"evidenceLevel": "debug"})
	if result["ok"] != false {
		t.Fatalf("missing.tool ok = %v, want false", result["ok"])
	}
	errorObject := result["error"].(JSONObject)
	if errorObject["code"] != "validation_failed" {
		t.Fatalf("error code = %v, want validation_failed", errorObject["code"])
	}
	if errorObject["nextAction"] != "Use capabilities.list or tools/list to inspect supported tools." {
		t.Fatalf("nextAction = %v, want discovery guidance", errorObject["nextAction"])
	}
}

func TestProviderDiagnosticHintsStayCompactForAgents(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_HOST_DLL": filepath.Join(t.TempDir(), "missing", "WindowsControl.Host.dll"),
	})
	result := ApplyEvidenceLevel(runtime.RunTool("provider.health", map[string]any{}), "summary", nil)
	if result["ok"] != true {
		t.Fatalf("provider.health summary failed: %#v", result)
	}
	summary := result["summary"].(JSONObject)
	if summary["providerIssueCount"] == nil {
		t.Fatalf("provider diagnostics summarize provider.health data and warnings: %#v", summary)
	}
	if summary["providerActionHintsCount"] == nil {
		t.Fatalf("provider diagnostics map failures to provider.health inputs: %#v", summary)
	}
	if result["data"] != nil {
		t.Fatalf("captureReliable, false")
	}
}

func TestNativeRuntimeHasExplicitHandlersForCatalogTools(t *testing.T) {
	originalHostRunner := hostCommandRunner
	originalWindowFocus := nativeWindowFocusProvider
	originalWindowRestore := nativeWindowRestoreProvider
	originalPointerMove := nativePointerMoveProvider
	originalPointerClick := nativePointerClickProvider
	originalKeyboardType := nativeKeyboardTypeProvider
	originalKeyboardKey := nativeKeyboardKeyProvider
	originalUiaFind := nativeUiaFindProvider
	originalUiaInvoke := nativeUiaInvokeProvider
	originalUiaScroll := nativeUiaScrollProvider
	originalUiaSetValue := nativeUiaSetValueProvider
	originalUiaSelect := nativeUiaSelectProvider
	t.Cleanup(func() {
		hostCommandRunner = originalHostRunner
		nativeWindowFocusProvider = originalWindowFocus
		nativeWindowRestoreProvider = originalWindowRestore
		nativePointerMoveProvider = originalPointerMove
		nativePointerClickProvider = originalPointerClick
		nativeKeyboardTypeProvider = originalKeyboardType
		nativeKeyboardKeyProvider = originalKeyboardKey
		nativeUiaFindProvider = originalUiaFind
		nativeUiaInvokeProvider = originalUiaInvoke
		nativeUiaScrollProvider = originalUiaScroll
		nativeUiaSetValueProvider = originalUiaSetValue
		nativeUiaSelectProvider = originalUiaSelect
	})
	hostCommandRunner = func(_ RuntimeEnv, command string, _ ...string) (JSONObject, error) {
		return JSONObject{"ok": true, "provider": "windows-host", "mode": "unit", "action": command}, nil
	}
	nativeWindowFocusProvider = func(windowHandleHash string) (JSONObject, error) {
		return JSONObject{"ok": true, "provider": "windows-go", "mode": "go-win32", "action": "focus", "windowHandleHash": windowHandleHash, "foregroundChanged": false, "alreadyForeground": true, "pointerMoved": false, "keyboardInput": false, "window": JSONObject{"windowHandleHash": windowHandleHash}}, nil
	}
	nativeWindowRestoreProvider = func(windowHandleHash string) (JSONObject, error) {
		return JSONObject{"ok": true, "provider": "windows-go", "mode": "go-win32", "action": "restore", "windowHandleHash": windowHandleHash, "restoreRecommended": false, "restoreApplied": false, "foregroundChanged": false, "boundsChanged": false, "pointerMoved": false, "keyboardInput": false, "after": JSONObject{"windowHandleHash": windowHandleHash}}, nil
	}
	nativePointerMoveProvider = func(x int, y int) (JSONObject, error) {
		return JSONObject{"ok": true, "provider": "windows-go", "mode": "go-win32", "action": "move", "x": x, "y": y, "from": JSONObject{"x": x, "y": y}, "position": JSONObject{"x": x, "y": y}, "pointerMoved": false, "pointerClicked": false, "foregroundChanged": false, "keyboardInput": false}, nil
	}
	nativePointerClickProvider = func(x int, y int) (JSONObject, error) {
		return JSONObject{"ok": true, "provider": "windows-go", "mode": "go-win32", "action": "click", "x": x, "y": y, "from": JSONObject{"x": x, "y": y}, "position": JSONObject{"x": x, "y": y}, "pointerMoved": false, "pointerClicked": true, "foregroundChanged": false, "keyboardInput": false}, nil
	}
	nativeKeyboardTypeProvider = func(text string) (JSONObject, error) {
		return JSONObject{"ok": true, "provider": "windows-go", "mode": "go-win32", "action": "type", "textLength": len(text), "keyboardInput": true, "pointerMoved": false, "foregroundChanged": false}, nil
	}
	nativeKeyboardKeyProvider = func(key string) (JSONObject, error) {
		return JSONObject{"ok": true, "provider": "windows-go", "mode": "go-win32", "action": "key", "key": key, "keyboardInput": true, "pointerMoved": false, "foregroundChanged": false}, nil
	}
	nativeUiaFindProvider = func(query JSONObject, _ int) (JSONObject, error) {
		return JSONObject{"ok": true, "provider": "windows-go", "mode": "go-win32", "route": "uia", "target": JSONObject{"targetId": "uia:unit-runtime", "name": "Unit", "automationId": stringValue(query["automationId"], ""), "controlType": "Button", "className": "Button", "runtimeIdHash": "unit-runtime", "windowHandleHash": nullableString(stringValue(query["windowHandleHash"], "")), "targetScope": "window", "rootScope": "window", "bounds": JSONObject{"left": 1, "top": 1, "width": 10, "height": 10}, "isEnabled": true, "isOffscreen": false, "supportedPatterns": []string{"Invoke"}}, "latencyMs": 0}, nil
	}
	nativeUiaInvokeProvider = func(target JSONObject, _ int) (JSONObject, error) {
		return JSONObject{"ok": true, "provider": "windows-go", "mode": "go-win32", "route": "uia", "action": "invoke", "pattern": "InvokePattern", "target": target, "pointerMoved": false, "foregroundChanged": false}, nil
	}
	nativeUiaScrollProvider = func(target JSONObject, direction string, amount int, _ int) (JSONObject, error) {
		return JSONObject{"ok": true, "provider": "windows-go", "mode": "go-win32", "route": "uia", "action": "scroll", "pattern": "ScrollPattern", "direction": direction, "amount": amount, "target": target, "pointerMoved": false, "foregroundChanged": false}, nil
	}
	nativeUiaSetValueProvider = func(target JSONObject, value string, _ int) (JSONObject, error) {
		return JSONObject{"ok": true, "provider": "windows-go", "mode": "go-win32", "route": "uia", "action": "setValue", "pattern": "ValuePattern", "valueLength": len(value), "target": target, "pointerMoved": false, "foregroundChanged": false}, nil
	}
	nativeUiaSelectProvider = func(target JSONObject, value string, _ int) (JSONObject, error) {
		return JSONObject{"ok": true, "provider": "windows-go", "mode": "go-win32", "route": "uia", "action": "select", "pattern": "SelectionItemPattern", "valueLength": len(value), "target": target, "pointerMoved": false, "foregroundChanged": false}, nil
	}

	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_PROFILE":            "dev-auto",
		"WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY": "1",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":        t.TempDir(),
	})
	argsByTool := map[string]map[string]any{
		"health":             {},
		"capabilities.list":  {},
		"provider.health":    {},
		"observe.start":      {},
		"observe.snapshot":   {"sessionId": "missing-session"},
		"observe.events":     {"sessionId": "missing-session"},
		"observe.stop":       {"sessionId": "missing-session"},
		"automation.step":    {"dryRun": true, "resolve": map[string]any{"kind": "point", "query": map[string]any{"x": 1, "y": 1}, "guardBounds": map[string]any{"left": 0, "top": 0, "width": 5, "height": 5}}, "action": map[string]any{"type": "preview"}, "budget": map[string]any{"maxSteps": 2, "maxScreenshots": 0}},
		"target.resolve":     {"kind": "point", "query": map[string]any{"x": 1, "y": 1}, "guardBounds": map[string]any{"left": 0, "top": 0, "width": 5, "height": 5}},
		"target.preview":     {"targetId": "missing-target"},
		"action.click":       {"targetId": "point:1:1:unit"},
		"action.scroll":      {"targetId": "point:1:1:unit", "direction": "down"},
		"screenshot.capture": {"windowHandleHash": "missing-window"},
		"window.list":        {},
		"window.active":      {},
		"clipboard.get":      {},
		"clipboard.set":      {},
		"window.focus":       {"windowHandleHash": "unit-window"},
		"window.restore":     {"windowHandleHash": "unit-window"},
		"input.type":         {"text": "unit"},
		"input.key":          {"key": "Enter"},
		"pointer.move":       {"x": 1, "y": 1},
		"pointer.click":      {"x": 1, "y": 1},
		"exec.run":           {},
		"admin.request":      {},
		"maa.run":            {"pipeline": map[string]any{}, "dryRun": true},
		"workflow.run":       {"steps": []any{}, "dryRun": true},
		"audit.query":        {},
		"dom.find":           {"selector": "#unit"},
		"action.setValue":    {"targetId": "dom:unit", "value": "alpha"},
		"action.select":      {"targetId": "dom:unit", "value": "alpha"},
	}

	for _, name := range append(append([]string{}, DefaultToolNames...), HiddenToolNames...) {
		args, ok := argsByTool[name]
		if !ok {
			t.Fatalf("missing coverage args for %s", name)
		}
		result := runtime.RunTool(name, args)
		if evidence, ok := result["evidence"].(JSONObject); ok && evidence["nativeStatus"] == "not-ported" {
			t.Fatalf("%s returned generic not-ported evidence: %#v", name, result)
		}
		if errorObject, ok := result["error"].(JSONObject); ok && strings.Contains(stringValue(errorObject["message"], ""), "No native Go handler registered") {
			t.Fatalf("%s fell through to default handler: %#v", name, result)
		}
	}
}

func TestHiddenKeyboardHandlersUseGoWin32ProviderWhenProfileEnabled(t *testing.T) {
	originalHostRunner := hostCommandRunner
	originalKeyboardType := nativeKeyboardTypeProvider
	originalKeyboardKey := nativeKeyboardKeyProvider
	t.Cleanup(func() {
		hostCommandRunner = originalHostRunner
		nativeKeyboardTypeProvider = originalKeyboardType
		nativeKeyboardKeyProvider = originalKeyboardKey
	})
	hostCalled := false
	hostCommandRunner = func(_ RuntimeEnv, command string, _ ...string) (JSONObject, error) {
		hostCalled = true
		t.Fatalf("keyboard fallback must not call host command route: %s", command)
		return nil, nil
	}
	nativeKeyboardTypeProvider = func(text string) (JSONObject, error) {
		if text != "unit" {
			t.Fatalf("input.type text = %q, want unit", text)
		}
		return JSONObject{
			"ok":                true,
			"provider":          "windows-go",
			"mode":              "go-win32",
			"action":            "type",
			"textLength":        len(text),
			"keyboardInput":     true,
			"pointerMoved":      false,
			"foregroundChanged": false,
		}, nil
	}
	nativeKeyboardKeyProvider = func(key string) (JSONObject, error) {
		if key != "Enter" {
			t.Fatalf("input.key key = %q, want Enter", key)
		}
		return JSONObject{
			"ok":                true,
			"provider":          "windows-go",
			"mode":              "go-win32",
			"action":            "key",
			"key":               key,
			"keyboardInput":     true,
			"pointerMoved":      false,
			"foregroundChanged": false,
		}, nil
	}

	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_PROFILE": "dev-auto"})
	cases := []struct {
		name   string
		args   map[string]any
		action string
	}{
		{name: "input.type", args: map[string]any{"text": "unit"}, action: "type"},
		{name: "input.key", args: map[string]any{"key": "Enter"}, action: "key"},
	}
	for _, item := range cases {
		result := runtime.RunTool(item.name, item.args)
		if result["ok"] != true {
			t.Fatalf("%s failed: %#v", item.name, result)
		}
		data := result["data"].(JSONObject)
		action := data["action"].(JSONObject)
		if action["provider"] != "windows-go" || action["mode"] != "go-win32" || action["action"] != item.action {
			t.Fatalf("%s unexpected action payload: %#v", item.name, action)
		}
		evidence := result["evidence"].(JSONObject)
		if evidence["nativeStatus"] != "go-win32-intrusive-action" || evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" {
			t.Fatalf("%s unexpected evidence: %#v", item.name, evidence)
		}
		if evidence["keyboardInput"] != true || evidence["pointerMoved"] != false || evidence["foregroundChanged"] != false {
			t.Fatalf("%s unexpected side-effect evidence: %#v", item.name, evidence)
		}
	}
	if hostCalled {
		t.Fatalf("host command route was called")
	}
}

func TestHiddenPointerHandlersUseGoWin32ProviderWhenProfileEnabled(t *testing.T) {
	originalHostRunner := hostCommandRunner
	originalPointerMove := nativePointerMoveProvider
	originalPointerClick := nativePointerClickProvider
	t.Cleanup(func() {
		hostCommandRunner = originalHostRunner
		nativePointerMoveProvider = originalPointerMove
		nativePointerClickProvider = originalPointerClick
	})
	hostCalled := false
	hostCommandRunner = func(_ RuntimeEnv, command string, _ ...string) (JSONObject, error) {
		hostCalled = true
		t.Fatalf("pointer fallback must not call host command route: %s", command)
		return nil, nil
	}
	nativePointerMoveProvider = func(x int, y int) (JSONObject, error) {
		if x != 2 || y != 3 {
			t.Fatalf("pointer move coordinates = %d,%d, want 2,3", x, y)
		}
		return JSONObject{
			"ok":                true,
			"provider":          "windows-go",
			"mode":              "go-win32",
			"action":            "move",
			"x":                 x,
			"y":                 y,
			"from":              JSONObject{"x": 1, "y": 1},
			"position":          JSONObject{"x": x, "y": y},
			"pointerMoved":      true,
			"pointerClicked":    false,
			"foregroundChanged": false,
			"keyboardInput":     false,
		}, nil
	}
	nativePointerClickProvider = func(x int, y int) (JSONObject, error) {
		if x != 2 || y != 3 {
			t.Fatalf("pointer click coordinates = %d,%d, want 2,3", x, y)
		}
		return JSONObject{
			"ok":                true,
			"provider":          "windows-go",
			"mode":              "go-win32",
			"action":            "click",
			"x":                 x,
			"y":                 y,
			"from":              JSONObject{"x": 1, "y": 1},
			"position":          JSONObject{"x": x, "y": y},
			"pointerMoved":      true,
			"pointerClicked":    true,
			"foregroundChanged": false,
			"keyboardInput":     false,
		}, nil
	}

	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_PROFILE": "dev-auto"})
	for _, item := range []struct {
		name           string
		action         string
		pointerClicked bool
	}{
		{name: "pointer.move", action: "move", pointerClicked: false},
		{name: "pointer.click", action: "click", pointerClicked: true},
	} {
		result := runtime.RunTool(item.name, map[string]any{"x": 2, "y": 3})
		if result["ok"] != true {
			t.Fatalf("%s failed: %#v", item.name, result)
		}
		data := result["data"].(JSONObject)
		action := data["action"].(JSONObject)
		if action["provider"] != "windows-go" || action["mode"] != "go-win32" || action["action"] != item.action {
			t.Fatalf("%s unexpected action payload: %#v", item.name, action)
		}
		evidence := result["evidence"].(JSONObject)
		if evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" || evidence["mode"] != "go-win32" {
			t.Fatalf("%s unexpected provider evidence: %#v", item.name, evidence)
		}
		if evidence["nativeRuntime"] != "go" || evidence["nativeHostRoute"] != true || evidence["nativeStatus"] != "go-win32-intrusive-action" {
			t.Fatalf("%s unexpected native evidence: %#v", item.name, evidence)
		}
		if evidence["x"] != 2 || evidence["y"] != 3 || evidence["pointerMoved"] != true || evidence["pointerClicked"] != item.pointerClicked || evidence["keyboardInput"] != false {
			t.Fatalf("%s unexpected side-effect evidence: %#v", item.name, evidence)
		}
	}
	if hostCalled {
		t.Fatalf("host command route was called")
	}
}

func TestEnvEnabledKeyboardActionRequiresAcknowledgement(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_KEYBOARD": "1"})
	result := runtime.RunTool("input.type", map[string]any{"text": "unit"})
	if result["ok"] != false {
		t.Fatalf("input.type without acknowledgement should fail: %#v", result)
	}
	errorObject := result["error"].(JSONObject)
	if errorObject["code"] != "intrusive_ack_required" {
		t.Fatalf("error code = %v, want intrusive_ack_required", errorObject["code"])
	}
	evidence := result["evidence"].(JSONObject)
	recovery := evidence["recoverySummary"].(JSONObject)
	if evidence["nativeStatus"] != "go-win32-intrusive-action-gated" || evidence["provider"] != "windows-go" || recovery["nextInputPath"] != "acknowledgeIntrusive" {
		t.Fatalf("unexpected acknowledgement evidence: %#v", evidence)
	}
}

func TestEnvEnabledKeyboardActionRunsThroughGoWin32AfterAcknowledgement(t *testing.T) {
	originalHostRunner := hostCommandRunner
	originalKeyboardType := nativeKeyboardTypeProvider
	t.Cleanup(func() {
		hostCommandRunner = originalHostRunner
		nativeKeyboardTypeProvider = originalKeyboardType
	})
	hostCalled := false
	hostCommandRunner = func(_ RuntimeEnv, command string, _ ...string) (JSONObject, error) {
		hostCalled = true
		t.Fatalf("input.type must not call host command route: %s", command)
		return nil, nil
	}
	called := false
	nativeKeyboardTypeProvider = func(text string) (JSONObject, error) {
		called = true
		if text != "unit" {
			t.Fatalf("input.type text = %q, want unit", text)
		}
		return JSONObject{"ok": true, "provider": "windows-go", "mode": "go-win32", "action": "type", "textLength": len(text), "keyboardInput": true, "pointerMoved": false, "foregroundChanged": false}, nil
	}
	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_KEYBOARD": "1"})
	result := runtime.RunTool("input.type", map[string]any{
		"text":                 "unit",
		"acknowledgeIntrusive": true,
		"reason":               "unit acknowledged keyboard input",
		"expectedImpact":       []any{"keyboardInput"},
	})
	if result["ok"] != true || !called || hostCalled {
		t.Fatalf("input.type should call Go Win32 provider after acknowledgement: %#v", result)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["nativeStatus"] != "go-win32-intrusive-action" || evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" || evidence["keyboardInput"] != true {
		t.Fatalf("unexpected Go Win32 evidence: %#v", evidence)
	}
}

func TestWindowFocusRestoreUseGoWin32ProviderWhenProfileEnabled(t *testing.T) {
	originalHostRunner := hostCommandRunner
	originalWindowFocus := nativeWindowFocusProvider
	originalWindowRestore := nativeWindowRestoreProvider
	t.Cleanup(func() {
		hostCommandRunner = originalHostRunner
		nativeWindowFocusProvider = originalWindowFocus
		nativeWindowRestoreProvider = originalWindowRestore
	})
	hostCalled := false
	hostCommandRunner = func(_ RuntimeEnv, command string, _ ...string) (JSONObject, error) {
		hostCalled = true
		t.Fatalf("window focus/restore must not call host command route: %s", command)
		return nil, nil
	}
	nativeWindowFocusProvider = func(windowHandleHash string) (JSONObject, error) {
		if windowHandleHash != "unit-window" {
			t.Fatalf("focus hash = %q, want unit-window", windowHandleHash)
		}
		return JSONObject{
			"ok":                true,
			"provider":          "windows-go",
			"mode":              "go-win32",
			"action":            "focus",
			"windowHandleHash":  windowHandleHash,
			"foregroundChanged": true,
			"alreadyForeground": false,
			"pointerMoved":      false,
			"keyboardInput":     false,
			"window":            JSONObject{"windowHandleHash": windowHandleHash},
		}, nil
	}
	nativeWindowRestoreProvider = func(windowHandleHash string) (JSONObject, error) {
		if windowHandleHash != "unit-window" {
			t.Fatalf("restore hash = %q, want unit-window", windowHandleHash)
		}
		return JSONObject{
			"ok":                 true,
			"provider":           "windows-go",
			"mode":               "go-win32",
			"action":             "restore",
			"windowHandleHash":   windowHandleHash,
			"restoreRecommended": true,
			"restoreApplied":     true,
			"foregroundChanged":  true,
			"boundsChanged":      true,
			"pointerMoved":       false,
			"keyboardInput":      false,
			"after":              JSONObject{"windowHandleHash": windowHandleHash},
		}, nil
	}

	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_PROFILE": "dev-auto"})
	for _, item := range []struct {
		name   string
		action string
	}{
		{name: "window.focus", action: "focus"},
		{name: "window.restore", action: "restore"},
	} {
		result := runtime.RunTool(item.name, map[string]any{"windowHandleHash": "unit-window"})
		if result["ok"] != true {
			t.Fatalf("%s failed: %#v", item.name, result)
		}
		data := result["data"].(JSONObject)
		action := data["action"].(JSONObject)
		if action["provider"] != "windows-go" || action["mode"] != "go-win32" || action["action"] != item.action {
			t.Fatalf("%s unexpected action payload: %#v", item.name, action)
		}
		evidence := result["evidence"].(JSONObject)
		if evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" || evidence["mode"] != "go-win32" {
			t.Fatalf("%s unexpected provider evidence: %#v", item.name, evidence)
		}
		if evidence["nativeRuntime"] != "go" || evidence["nativeHostRoute"] != true || evidence["nativeStatus"] != "go-win32-intrusive-action" {
			t.Fatalf("%s unexpected native evidence: %#v", item.name, evidence)
		}
		if evidence["windowsStatus"] != "available" {
			t.Fatalf("%s windowsStatus = %v, want available", item.name, evidence["windowsStatus"])
		}
		if evidence["windowHandleHash"] != "unit-window" || evidence["rawHandleRedacted"] != true || evidence["pointerMoved"] != false || evidence["keyboardInput"] != false {
			t.Fatalf("%s unexpected side-effect evidence: %#v", item.name, evidence)
		}
	}
	if hostCalled {
		t.Fatalf("host command route was called")
	}
}

func TestEnvEnabledPointerActionRequiresAcknowledgement(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_POINTER": "1"})
	result := runtime.RunTool("pointer.move", map[string]any{"x": 2, "y": 3})
	if result["ok"] != false {
		t.Fatalf("pointer.move without acknowledgement should fail: %#v", result)
	}
	errorObject := result["error"].(JSONObject)
	if errorObject["code"] != "intrusive_ack_required" {
		t.Fatalf("error code = %v, want intrusive_ack_required", errorObject["code"])
	}
	evidence := result["evidence"].(JSONObject)
	recovery := evidence["recoverySummary"].(JSONObject)
	if evidence["nativeStatus"] != "go-win32-intrusive-action-gated" || evidence["provider"] != "windows-go" || recovery["nextInputPath"] != "acknowledgeIntrusive" {
		t.Fatalf("unexpected acknowledgement evidence: %#v", evidence)
	}
}

func TestEnvEnabledPointerActionRunsThroughGoWin32AfterAcknowledgement(t *testing.T) {
	originalHostRunner := hostCommandRunner
	originalPointerMove := nativePointerMoveProvider
	t.Cleanup(func() {
		hostCommandRunner = originalHostRunner
		nativePointerMoveProvider = originalPointerMove
	})
	hostCalled := false
	hostCommandRunner = func(_ RuntimeEnv, command string, _ ...string) (JSONObject, error) {
		hostCalled = true
		t.Fatalf("pointer.move must not call host command route: %s", command)
		return nil, nil
	}
	called := false
	nativePointerMoveProvider = func(x int, y int) (JSONObject, error) {
		called = true
		if x != 2 || y != 3 {
			t.Fatalf("pointer.move coordinates = %d,%d, want 2,3", x, y)
		}
		return JSONObject{"ok": true, "provider": "windows-go", "mode": "go-win32", "action": "move", "x": 2, "y": 3, "from": JSONObject{"x": 1, "y": 1}, "position": JSONObject{"x": 2, "y": 3}, "pointerMoved": true, "pointerClicked": false, "foregroundChanged": false, "keyboardInput": false}, nil
	}
	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_POINTER": "1"})
	result := runtime.RunTool("pointer.move", map[string]any{
		"x":                    2,
		"y":                    3,
		"acknowledgeIntrusive": true,
		"reason":               "unit acknowledged pointer movement",
		"expectedImpact":       []any{"pointerMoved"},
	})
	if result["ok"] != true || !called || hostCalled {
		t.Fatalf("pointer.move should call Go Win32 provider after acknowledgement: %#v", result)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["nativeStatus"] != "go-win32-intrusive-action" || evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" || evidence["pointerMoved"] != true {
		t.Fatalf("unexpected Go Win32 evidence: %#v", evidence)
	}
}

func TestHiddenOptionalProviderHandlersReturnExplicitNativeBoundary(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_PROFILE": "dev-auto"})
	for name, args := range map[string]map[string]any{
		"action.setValue": {"targetId": "maa:unit", "value": "alpha"},
		"action.select":   {"targetId": "maa:unit", "value": "alpha"},
	} {
		result := runtime.RunTool(name, args)
		if result["ok"] != false {
			t.Fatalf("%s ok = %v, want false", name, result["ok"])
		}
		errorObject := result["error"].(JSONObject)
		if errorObject["code"] != "provider_unavailable" || errorObject["recoverable"] != true {
			t.Fatalf("%s unexpected error: %#v", name, errorObject)
		}
		evidence := result["evidence"].(JSONObject)
		if evidence["nativeStatus"] == nil || evidence["nativeStatus"] == "not-ported" {
			t.Fatalf("%s missing explicit nativeStatus: %#v", name, evidence)
		}
	}
}

func TestDomProviderRequiresConfiguredEndpoint(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_PROFILE": "dev-auto"})
	result := runtime.RunTool("dom.find", map[string]any{"selector": "#unit"})
	if result["ok"] != false {
		t.Fatalf("dom.find ok = %v, want false", result["ok"])
	}
	errorObject := result["error"].(JSONObject)
	if errorObject["code"] != "provider_unavailable" || errorObject["recoverable"] != true {
		t.Fatalf("unexpected dom.find error: %#v", errorObject)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["provider"] != "dom" || evidence["endpointConfigured"] != false || evidence["nativeRuntime"] != "go" {
		t.Fatalf("unexpected dom.find evidence: %#v", evidence)
	}
}

func TestDomProviderRunsAgainstMockCdp(t *testing.T) {
	server := newMockCdpServer(t)
	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_PROFILE":      "dev-auto",
		"WINDOWS_CONTROL_MCP_CDP_ENDPOINT": server.endpoint(),
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":  t.TempDir(),
	})

	health := runtime.RunTool("provider.health", map[string]any{"providers": []string{"dom"}})
	if health["ok"] != true {
		t.Fatalf("provider.health dom failed: %#v", health)
	}
	providers := health["data"].(JSONObject)["providers"].([]JSONObject)
	if len(providers) != 1 || providers[0]["status"] != "available" {
		t.Fatalf("unexpected dom provider status: %#v", providers)
	}
	healthEvidence := providers[0]["evidence"].(JSONObject)
	if healthEvidence["browser"] != "MockChrome/1.0" || healthEvidence["pageCount"] != 1 {
		t.Fatalf("unexpected dom provider evidence: %#v", healthEvidence)
	}

	found := runtime.RunTool("dom.find", map[string]any{"selector": "#save", "text": "Save"})
	if found["ok"] != true {
		t.Fatalf("dom.find failed: %#v", found)
	}
	foundTarget := found["data"].(JSONObject)["target"].(JSONObject)
	if foundTarget["route"] != "dom" || foundTarget["actionEligible"] != true {
		t.Fatalf("unexpected dom.find target: %#v", foundTarget)
	}

	resolved := runtime.RunTool("target.resolve", map[string]any{"kind": "dom", "query": map[string]any{"selector": "#save", "text": "Save"}})
	if resolved["ok"] != true {
		t.Fatalf("target.resolve dom failed: %#v", resolved)
	}
	resolvedData := resolved["data"].(JSONObject)
	targetID := resolvedData["targetId"].(string)
	if resolvedData["route"] != "dom" || resolvedData["actionEligible"] != true {
		t.Fatalf("unexpected target.resolve dom data: %#v", resolvedData)
	}
	targetEvidence := resolvedData["targetWindowEvidence"].(JSONObject)
	if targetEvidence["provider"] != "dom" || targetEvidence["captureReliable"] != true {
		t.Fatalf("unexpected target window evidence: %#v", targetEvidence)
	}

	preview := runtime.RunTool("target.preview", map[string]any{"targetId": targetID})
	if preview["ok"] != true {
		t.Fatalf("target.preview dom failed: %#v", preview)
	}
	previewEvidence := preview["data"].(JSONObject)["providerEvidence"].(JSONObject)
	if previewEvidence["provider"] != "dom" || previewEvidence["previewOnly"] != true {
		t.Fatalf("unexpected target.preview dom evidence: %#v", previewEvidence)
	}

	clicked := runtime.RunTool("action.click", map[string]any{"targetId": targetID})
	if clicked["ok"] != true {
		t.Fatalf("action.click dom failed: %#v", clicked)
	}
	if clicked["data"].(JSONObject)["route"] != "dom" || clicked["evidence"].(JSONObject)["pointerMoved"] != false {
		t.Fatalf("unexpected action.click dom result: %#v", clicked)
	}

	scrolled := runtime.RunTool("action.scroll", map[string]any{"targetId": targetID, "direction": "down", "amount": 2})
	if scrolled["ok"] != true {
		t.Fatalf("action.scroll dom failed: %#v", scrolled)
	}
	if scrolled["data"].(JSONObject)["route"] != "dom" || scrolled["evidence"].(JSONObject)["pointerMoved"] != false {
		t.Fatalf("unexpected action.scroll dom result: %#v", scrolled)
	}

	setValue := runtime.RunTool("action.setValue", map[string]any{"targetId": targetID, "value": "alpha"})
	if setValue["ok"] != true {
		t.Fatalf("action.setValue dom failed: %#v", setValue)
	}
	setValueAction := setValue["data"].(JSONObject)["action"].(JSONObject)
	if setValueAction["action"] != "setValue" || setValueAction["valueLength"] != float64(5) {
		t.Fatalf("unexpected action.setValue dom action: %#v", setValueAction)
	}
	if _, exists := setValueAction["value"]; exists {
		t.Fatalf("action.setValue must not expose raw value: %#v", setValueAction)
	}

	selected := runtime.RunTool("action.select", map[string]any{"targetId": targetID, "value": "alpha"})
	if selected["ok"] != true {
		t.Fatalf("action.select dom failed: %#v", selected)
	}
	selectedAction := selected["data"].(JSONObject)["action"].(JSONObject)
	if selectedAction["action"] != "select" || selectedAction["valueLength"] != float64(5) {
		t.Fatalf("unexpected action.select dom action: %#v", selectedAction)
	}
	if _, exists := selectedAction["value"]; exists {
		t.Fatalf("action.select must not expose raw value: %#v", selectedAction)
	}

	captured := runtime.RunTool("screenshot.capture", map[string]any{"targetId": targetID})
	if captured["ok"] != true {
		t.Fatalf("screenshot.capture dom failed: %#v", captured)
	}
	captureData := captured["data"].(JSONObject)
	if captureData["captureMethod"] != "cdp-page-capture" || captureData["captureReliable"] != true || captureData["fallbackRequired"] != false {
		t.Fatalf("unexpected dom capture data: %#v", captureData)
	}
	capturePath := captureData["artifactPath"].(string)
	captureInfo, err := os.Stat(capturePath)
	if err != nil || captureInfo.Size() == 0 {
		t.Fatalf("dom capture artifact was not written: path=%s size=%d err=%v", capturePath, captureInfoSize(captureInfo), err)
	}

	server.setPages([]domCdpPage{
		{ID: "page-1", Type: "page", Title: "Mock Page", URL: "https://example.test/"},
		{ID: "page-2", Type: "page", Title: "Other Page", URL: "https://example.test/other"},
	})
	ambiguous := runtime.RunTool("dom.find", map[string]any{"selector": "#save", "text": "Save"})
	if ambiguous["ok"] != false {
		t.Fatalf("ambiguous dom.find should fail: %#v", ambiguous)
	}
	if ambiguous["error"].(JSONObject)["code"] != "validation_failed" || ambiguous["evidence"].(JSONObject)["pageCount"] != 2 {
		t.Fatalf("unexpected ambiguous dom.find result: %#v", ambiguous)
	}

	constrained := runtime.RunTool("dom.find", map[string]any{"selector": "#save", "text": "Save", "pageId": "page-1"})
	if constrained["ok"] != true {
		t.Fatalf("page-constrained dom.find failed: %#v", constrained)
	}
	constrainedTarget := constrained["data"].(JSONObject)["target"].(JSONObject)
	constrainedID := constrainedTarget["targetId"].(string)
	if constrainedTarget["page"].(JSONObject)["id"] != "page-1" {
		t.Fatalf("unexpected constrained dom target: %#v", constrainedTarget)
	}

	server.setPages([]domCdpPage{
		{ID: "page-2", Type: "page", Title: "Other Page", URL: "https://example.test/other"},
	})
	runtime.lastScreenshotAt = 0
	staleCapture := runtime.RunTool("screenshot.capture", map[string]any{"targetId": constrainedID})
	if staleCapture["ok"] != false || staleCapture["error"].(JSONObject)["code"] != "stale_target" {
		t.Fatalf("stale dom capture should fail with stale_target: %#v", staleCapture)
	}
	if staleCapture["evidence"].(JSONObject)["captureReliable"] != false {
		t.Fatalf("stale dom capture must not claim reliability: %#v", staleCapture)
	}
}

func TestProviderHealthExposesIssueCountsAndActionHints(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_HOST_DLL": filepath.Join(t.TempDir(), "missing", "WindowsControl.Host.dll"),
	})

	result := runtime.RunTool("provider.health", map[string]any{})
	if result["ok"] != true {
		t.Fatalf("provider.health failed: %#v", result)
	}

	data := result["data"].(JSONObject)
	providers := data["providers"].([]JSONObject)
	issueProviders := data["issueProviders"].([]string)
	actionHints := data["providerActionHints"].([]JSONObject)
	if len(providers) < 4 {
		t.Fatalf("providers too short: %#v", providers)
	}
	if data["providerAvailableCount"] == nil || data["providerIssueCount"] == nil {
		t.Fatalf("missing provider counts: %#v", data)
	}
	if len(issueProviders) != int(data["providerIssueCount"].(int)) {
		t.Fatalf("issueProviders length mismatch: %#v", data)
	}
	if len(actionHints) != len(issueProviders) {
		t.Fatalf("providerActionHints length mismatch: %#v", data)
	}

	var windowsHost JSONObject
	for _, provider := range providers {
		if provider["provider"] == "windows-host" {
			windowsHost = provider
			break
		}
	}
	if windowsHost == nil {
		t.Fatalf("windows-host provider missing: %#v", providers)
	}
	if windowsHost["status"] == "available" {
		t.Fatalf("windows-host should not be available with missing host DLL: %#v", windowsHost)
	}
	if windowsHost["windowsStatus"] != "unavailable" {
		t.Fatalf("windows-host windowsStatus = %v, want unavailable", windowsHost["windowsStatus"])
	}

	foundHint := false
	for _, hint := range actionHints {
		if hint["provider"] == "windows-host" {
			foundHint = true
			if hint["action"] != "build-host-probe" || hint["inputPath"] != "WINDOWS_CONTROL_MCP_HOST_TRANSPORT" || hint["feasible"] != false {
				t.Fatalf("unexpected windows-host action hint: %#v", hint)
			}
		}
	}
	if !foundHint {
		t.Fatalf("windows-host action hint missing: %#v", actionHints)
	}
}

func TestProviderHealthTracksUnknownRequestedProviders(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	result := runtime.RunTool("provider.health", map[string]any{"providers": []string{"core", "missing-provider"}})
	if result["ok"] != true {
		t.Fatalf("provider.health filtered failed: %#v", result)
	}

	data := result["data"].(JSONObject)
	providers := data["providers"].([]JSONObject)
	if len(providers) != 1 || providers[0]["provider"] != "core" {
		t.Fatalf("unexpected filtered providers: %#v", providers)
	}
	if data["requestedProviderCount"] != 2 {
		t.Fatalf("requestedProviderCount = %v, want 2", data["requestedProviderCount"])
	}
	if data["unknownRequestedProviderCount"] != 1 {
		t.Fatalf("unknownRequestedProviderCount = %v, want 1", data["unknownRequestedProviderCount"])
	}
	if unknown := data["unknownRequestedProviders"].([]string); len(unknown) != 1 || unknown[0] != "missing-provider" {
		t.Fatalf("unexpected unknownRequestedProviders: %#v", data["unknownRequestedProviders"])
	}
	warnings := result["warnings"].([]string)
	if len(warnings) == 0 || warnings[len(warnings)-1] != "Unknown requested provider: missing-provider" {
		t.Fatalf("missing unknown requested provider warning: %#v", warnings)
	}
}

func TestMaaProviderMockRoutesRunInNativeGo(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_PROFILE":                      "dev-auto",
		"WINDOWS_CONTROL_MCP_MAA_MOCK":                     "1",
		"WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION": "1",
		"WINDOWS_CONTROL_MCP_ENABLE_MAA_PIPELINE":          "1",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":                  t.TempDir(),
	})

	health := runtime.RunTool("provider.health", map[string]any{"providers": []string{"maa"}})
	if health["ok"] != true {
		t.Fatalf("provider.health maa failed: %#v", health)
	}
	providers := health["data"].(JSONObject)["providers"].([]JSONObject)
	if len(providers) != 1 || providers[0]["status"] != "available" {
		t.Fatalf("unexpected maa provider status: %#v", providers)
	}
	if evidence := providers[0]["evidence"].(JSONObject); evidence["mode"] != "mock" || evidence["nativeLoaded"] != false {
		t.Fatalf("unexpected maa health evidence: %#v", evidence)
	}

	text := runtime.RunTool("target.resolve", map[string]any{
		"kind": "text",
		"query": map[string]any{
			"text":             "Start",
			"bounds":           map[string]any{"left": 10, "top": 20, "width": 140, "height": 48},
			"windowHandleHash": "mock-window",
		},
	})
	if text["ok"] != true {
		t.Fatalf("target.resolve text failed: %#v", text)
	}
	textData := text["data"].(JSONObject)
	textTargetID := textData["targetId"].(string)
	if textData["route"] != "maa-ocr" || textData["actionEligible"] != true || textData["captureReliable"] != false {
		t.Fatalf("unexpected maa text target: %#v", textData)
	}
	if maa := textData["maa"].(JSONObject); maa["captureReliable"] != false || maa["fallbackRequired"] != true {
		t.Fatalf("unexpected maa text payload: %#v", maa)
	}

	image := runtime.RunTool("target.resolve", map[string]any{
		"kind": "image",
		"query": map[string]any{
			"templateRef":      "mock-template",
			"bounds":           map[string]any{"left": 30, "top": 40, "width": 160, "height": 60},
			"windowHandleHash": "mock-window",
		},
	})
	if image["ok"] != true {
		t.Fatalf("target.resolve image failed: %#v", image)
	}
	imageData := image["data"].(JSONObject)
	imageTargetID := imageData["targetId"].(string)
	if imageData["route"] != "maa-template" || imageData["actionEligible"] != true {
		t.Fatalf("unexpected maa image target: %#v", imageData)
	}

	preview := runtime.RunTool("target.preview", map[string]any{"targetId": textTargetID})
	if preview["ok"] != true {
		t.Fatalf("target.preview maa failed: %#v", preview)
	}
	previewEvidence := preview["data"].(JSONObject)["providerEvidence"].(JSONObject)
	if previewEvidence["captureReliable"] != false || previewEvidence["mode"] != "mock" || previewEvidence["rawHandleRedacted"] != true {
		t.Fatalf("unexpected maa preview evidence: %#v", previewEvidence)
	}

	click := runtime.RunTool("action.click", map[string]any{"targetId": textTargetID})
	if click["ok"] != true {
		t.Fatalf("action.click maa failed: %#v", click)
	}
	if click["data"].(JSONObject)["route"] != "maa" || click["evidence"].(JSONObject)["pointerMoved"] != false || click["evidence"].(JSONObject)["foregroundChanged"] != false {
		t.Fatalf("unexpected maa click result: %#v", click)
	}

	scroll := runtime.RunTool("action.scroll", map[string]any{"targetId": imageTargetID, "direction": "down", "amount": 2})
	if scroll["ok"] != true {
		t.Fatalf("action.scroll maa failed: %#v", scroll)
	}
	if scroll["data"].(JSONObject)["route"] != "maa" || scroll["evidence"].(JSONObject)["pointerMoved"] != false || scroll["evidence"].(JSONObject)["foregroundChanged"] != false {
		t.Fatalf("unexpected maa scroll result: %#v", scroll)
	}

	captured := runtime.RunTool("screenshot.capture", map[string]any{"targetId": textTargetID})
	if captured["ok"] != true {
		t.Fatalf("screenshot.capture maa failed: %#v", captured)
	}
	captureData := captured["data"].(JSONObject)
	if captureData["captureMethod"] != "maa-mock-background" || captureData["captureReliable"] != false || captureData["fallbackRequired"] != true {
		t.Fatalf("unexpected maa capture data: %#v", captureData)
	}
	captureInfo, err := os.Stat(captureData["artifactPath"].(string))
	if err != nil || captureInfo.Size() == 0 {
		t.Fatalf("maa capture artifact was not written: size=%d err=%v", captureInfoSize(captureInfo), err)
	}

	pipelineArgs := map[string]any{
		"pipeline": map[string]any{"tasks": []any{
			map[string]any{"action": "Click", "target": "Start"},
			map[string]any{"action": "Wait", "ms": 100},
		}},
		"expectedImpact": []any{"maaPipelineTask"},
		"reason":         "maa provider unit smoke",
	}
	dryRun := runtime.RunTool("maa.run", pipelineArgs)
	if dryRun["ok"] != true {
		t.Fatalf("maa.run dry-run failed: %#v", dryRun)
	}
	dryRunPipeline := dryRun["data"].(JSONObject)["pipeline"].(JSONObject)
	if dryRunPipeline["dryRun"] != true || dryRunPipeline["execute"] != false || dryRunPipeline["actionCount"] != 2 {
		t.Fatalf("unexpected maa dry-run pipeline: %#v", dryRunPipeline)
	}
	if auditID := stringValue(dryRun["evidence"].(JSONObject)["auditId"], ""); auditID == "" {
		t.Fatalf("maa.run dry-run did not write audit: %#v", dryRun["evidence"])
	}

	execute := runtime.RunTool("maa.run", map[string]any{
		"pipeline":         pipelineArgs["pipeline"],
		"execute":          true,
		"windowHandleHash": "mock-window",
		"expectedImpact":   []any{"maaPipelineTask"},
		"reason":           "maa provider unit execute",
	})
	if execute["ok"] != true {
		t.Fatalf("maa.run mock execute failed: %#v", execute)
	}
	executePipeline := execute["data"].(JSONObject)["pipeline"].(JSONObject)
	if executePipeline["execute"] != true || executePipeline["execution"] != "mock-executed" {
		t.Fatalf("unexpected maa mock execute pipeline: %#v", executePipeline)
	}

	blocked := runtime.RunTool("maa.run", map[string]any{
		"pipeline":       map[string]any{"tasks": []any{map[string]any{"action": "Command", "command": "whoami"}}},
		"expectedImpact": []any{"maaPipelineTask"},
		"reason":         "maa provider unit risk",
	})
	if blocked["ok"] != false || blocked["error"].(JSONObject)["code"] != "validation_failed" {
		t.Fatalf("maa.run high-risk pipeline should fail: %#v", blocked)
	}
	blockedActions := blocked["evidence"].(JSONObject)["blockedActions"].([]JSONObject)
	if len(blockedActions) != 1 || blockedActions[0]["action"] != "Command" {
		t.Fatalf("unexpected maa blocked actions: %#v", blockedActions)
	}
}

func TestMaaProviderNativeWin32RoutesRunInNativeGo(t *testing.T) {
	originalHealth := nativeMaaHealthProvider
	originalResolve := nativeMaaResolveWindowRegionProvider
	originalCapture := nativeMaaCaptureProvider
	originalClick := nativeMaaClickProvider
	originalScroll := nativeMaaScrollProvider
	t.Cleanup(func() {
		nativeMaaHealthProvider = originalHealth
		nativeMaaResolveWindowRegionProvider = originalResolve
		nativeMaaCaptureProvider = originalCapture
		nativeMaaClickProvider = originalClick
		nativeMaaScrollProvider = originalScroll
	})

	nativeMaaHealthProvider = func() JSONObject {
		return JSONObject{
			"provider": "maa",
			"status":   "available",
			"evidence": JSONObject{
				"mode":             "native",
				"binding":          "go-win32",
				"nativeLoaded":     true,
				"nativeRuntime":    "go",
				"hasWin32Provider": true,
			},
		}
	}
	nativeMaaResolveWindowRegionProvider = func(query JSONObject) (JSONObject, error) {
		if stringValue(query["windowTitle"], "") != "Unit Maa Window" {
			t.Fatalf("windowTitle = %v, want Unit Maa Window", query["windowTitle"])
		}
		bounds := objectValue(query["bounds"])
		if numberValue(bounds["left"], 0) != 10 || numberValue(bounds["top"], 0) != 20 {
			t.Fatalf("unexpected Maa bounds: %#v", bounds)
		}
		resolved := cloneObject(query)
		resolved["windowTitle"] = "Unit Maa Window"
		resolved["className"] = "UnitMaaClass"
		resolved["windowHandleHash"] = "unit-maa-window"
		return maaWin32Target(resolved, "native"), nil
	}
	nativeMaaCaptureProvider = func(target JSONObject, outputPath string) (JSONObject, error) {
		if stringValue(target["windowHandleHash"], "") != "unit-maa-window" {
			t.Fatalf("capture target missing windowHandleHash: %#v", target)
		}
		if err := os.WriteFile(outputPath, []byte("unit-maa-png"), 0o644); err != nil {
			t.Fatalf("write Maa capture artifact: %v", err)
		}
		return JSONObject{
			"provider":         "maa",
			"mode":             "native",
			"captureMethod":    "maa-win32-background",
			"captureReliable":  true,
			"fallbackRequired": false,
			"windowState":      "visible",
			"path":             outputPath,
			"targetId":         target["targetId"],
			"bytes":            12,
			"windowHandleHash": "unit-maa-window",
		}, nil
	}
	nativeMaaClickProvider = func(target JSONObject) (JSONObject, error) {
		if stringValue(target["windowHandleHash"], "") != "unit-maa-window" {
			t.Fatalf("click target missing windowHandleHash: %#v", target)
		}
		return JSONObject{
			"route":             "maa",
			"mode":              "native",
			"action":            "click",
			"targetId":          target["targetId"],
			"pointerMoved":      false,
			"foregroundChanged": false,
			"win32Message":      "PostMessageW",
			"point":             JSONObject{"x": 70, "y": 45},
		}, nil
	}
	nativeMaaScrollProvider = func(target JSONObject, direction string, amount int) (JSONObject, error) {
		if direction != "down" || amount != 2 {
			t.Fatalf("unexpected Maa scroll args: direction=%q amount=%d", direction, amount)
		}
		return JSONObject{
			"route":             "maa",
			"mode":              "native",
			"action":            "scroll",
			"targetId":          target["targetId"],
			"direction":         direction,
			"amount":            amount,
			"pointerMoved":      false,
			"foregroundChanged": false,
			"win32Message":      "PostMessageW",
			"wheelDelta":        JSONObject{"dx": 0, "dy": -240},
		}, nil
	}

	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_PROFILE":                      "dev-auto",
		"WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION": "1",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":                  t.TempDir(),
	})

	health := runtime.RunTool("provider.health", map[string]any{"providers": []string{"maa"}})
	if health["ok"] != true {
		t.Fatalf("provider.health maa native failed: %#v", health)
	}
	provider := health["data"].(JSONObject)["providers"].([]JSONObject)[0]
	if provider["status"] != "available" {
		t.Fatalf("unexpected Maa native health: %#v", provider)
	}
	if evidence := provider["evidence"].(JSONObject); evidence["mode"] != "native" || evidence["binding"] != "go-win32" || evidence["nativeLoaded"] != true {
		t.Fatalf("unexpected Maa native health evidence: %#v", evidence)
	}

	resolved := runtime.RunTool("target.resolve", map[string]any{
		"kind":     "window-region",
		"provider": "maa",
		"query": map[string]any{
			"windowTitle": "Unit Maa Window",
		},
		"bounds": map[string]any{"left": 10, "top": 20, "width": 120, "height": 50},
	})
	if resolved["ok"] != true {
		t.Fatalf("target.resolve Maa native window-region failed: %#v", resolved)
	}
	data := resolved["data"].(JSONObject)
	targetID := data["targetId"].(string)
	if data["route"] != "maa-win32-region" || data["captureReliable"] != true || data["windowHandleHash"] != "unit-maa-window" {
		t.Fatalf("unexpected Maa native target: %#v", data)
	}
	if maa := data["maa"].(JSONObject); maa["mode"] != "native" || maa["windowHandleHash"] != "unit-maa-window" {
		t.Fatalf("unexpected Maa native target evidence: %#v", maa)
	}

	preview := runtime.RunTool("target.preview", map[string]any{"targetId": targetID})
	if preview["ok"] != true {
		t.Fatalf("target.preview Maa native failed: %#v", preview)
	}
	previewEvidence := preview["data"].(JSONObject)["providerEvidence"].(JSONObject)
	if previewEvidence["captureReliable"] != true || previewEvidence["captureMethod"] != "maa-win32-background" || previewEvidence["mode"] != "native" {
		t.Fatalf("unexpected Maa native preview evidence: %#v", previewEvidence)
	}

	click := runtime.RunTool("action.click", map[string]any{"targetId": targetID})
	if click["ok"] != true {
		t.Fatalf("action.click Maa native failed: %#v", click)
	}
	if click["evidence"].(JSONObject)["mode"] != "native" || click["evidence"].(JSONObject)["pointerMoved"] != false {
		t.Fatalf("unexpected Maa native click evidence: %#v", click)
	}

	scroll := runtime.RunTool("action.scroll", map[string]any{"targetId": targetID, "direction": "down", "amount": 2})
	if scroll["ok"] != true {
		t.Fatalf("action.scroll Maa native failed: %#v", scroll)
	}
	if scroll["evidence"].(JSONObject)["mode"] != "native" || scroll["evidence"].(JSONObject)["foregroundChanged"] != false {
		t.Fatalf("unexpected Maa native scroll evidence: %#v", scroll)
	}

	captured := runtime.RunTool("screenshot.capture", map[string]any{"targetId": targetID})
	if captured["ok"] != true {
		t.Fatalf("screenshot.capture Maa native failed: %#v", captured)
	}
	captureData := captured["data"].(JSONObject)
	if captureData["captureMethod"] != "maa-win32-background" || captureData["captureReliable"] != true || captureData["fallbackRequired"] != false {
		t.Fatalf("unexpected Maa native capture data: %#v", captureData)
	}
	captureInfo, err := os.Stat(captureData["artifactPath"].(string))
	if err != nil || captureInfo.Size() == 0 {
		t.Fatalf("Maa native capture artifact was not written: size=%d err=%v", captureInfoSize(captureInfo), err)
	}
}

func TestMaaSemanticRoutesReturnExplicitGoAdapterBoundary(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_ENABLE_MAA_PIPELINE": "1",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":         t.TempDir(),
	})

	text := runtime.RunTool("target.resolve", map[string]any{
		"kind":  "text",
		"query": map[string]any{"text": "Start"},
	})
	if text["ok"] != false || text["error"].(JSONObject)["code"] != "provider_unavailable" {
		t.Fatalf("Maa text without adapter should fail explicitly: %#v", text)
	}
	textEvidence := text["evidence"].(JSONObject)
	if textEvidence["binding"] != "go-maa-semantic-adapter" || textEvidence["nativeStatus"] != "maa-ocr-adapter-not-ported" {
		t.Fatalf("unexpected Maa text boundary evidence: %#v", textEvidence)
	}

	image := runtime.RunTool("target.resolve", map[string]any{
		"kind":  "image",
		"query": map[string]any{"templateRef": "start-button"},
	})
	if image["ok"] != false || image["error"].(JSONObject)["code"] != "provider_unavailable" {
		t.Fatalf("Maa image without adapter should fail explicitly: %#v", image)
	}
	imageEvidence := image["evidence"].(JSONObject)
	if imageEvidence["binding"] != "go-maa-semantic-adapter" || imageEvidence["nativeStatus"] != "maa-template-adapter-not-ported" {
		t.Fatalf("unexpected Maa image boundary evidence: %#v", imageEvidence)
	}

	execute := runtime.RunTool("maa.run", map[string]any{
		"pipeline":         map[string]any{"tasks": []any{map[string]any{"action": "Click", "target": "Start"}}},
		"execute":          true,
		"windowHandleHash": "unit-window",
		"expectedImpact":   []any{"maaPipelineTask"},
		"reason":           "unit native Maa execution boundary",
	})
	if execute["ok"] != false || execute["error"].(JSONObject)["code"] != "provider_unavailable" {
		t.Fatalf("Maa execute without task adapter should fail explicitly: %#v", execute)
	}
	if execute["evidence"].(JSONObject)["nativeStatus"] != "maa-pipeline-execution-not-ported" {
		t.Fatalf("unexpected Maa execute boundary evidence: %#v", execute["evidence"])
	}
}

func TestMaaRunRequiresImpactOutsideTrustedProfile(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_ENABLE_MAA_PIPELINE": "1",
		"WINDOWS_CONTROL_MCP_MAA_MOCK":            "1",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":         t.TempDir(),
	})
	result := runtime.RunTool("maa.run", map[string]any{
		"pipeline": map[string]any{"tasks": []any{map[string]any{"action": "Click", "target": "Start"}}},
		"reason":   "manual maa pipeline without impact",
	})
	if result["ok"] != false {
		t.Fatalf("maa.run without impact should fail: %#v", result)
	}
	if result["error"].(JSONObject)["code"] != "intrusive_ack_required" {
		t.Fatalf("unexpected maa.run error: %#v", result)
	}
}

type mockCdpServer struct {
	t      *testing.T
	server *httptest.Server
	mu     sync.Mutex
	pages  []domCdpPage
}

func newMockCdpServer(t *testing.T) *mockCdpServer {
	mock := &mockCdpServer{
		t: t,
		pages: []domCdpPage{{
			ID:    "page-1",
			Type:  "page",
			Title: "Mock Page",
			URL:   "https://example.test/",
		}},
	}
	mux := http.NewServeMux()
	mux.HandleFunc("/json/version", mock.handleVersion)
	mux.HandleFunc("/json/list", mock.handleList)
	mux.HandleFunc("/devtools/page/", mock.handleWebSocket)
	mock.server = httptest.NewServer(mux)
	t.Cleanup(mock.server.Close)
	return mock
}

func (mock *mockCdpServer) endpoint() string {
	return mock.server.URL
}

func (mock *mockCdpServer) setPages(pages []domCdpPage) {
	mock.mu.Lock()
	defer mock.mu.Unlock()
	mock.pages = append([]domCdpPage{}, pages...)
}

func (mock *mockCdpServer) pagesWithSockets() []domCdpPage {
	mock.mu.Lock()
	defer mock.mu.Unlock()
	pages := make([]domCdpPage, 0, len(mock.pages))
	for _, page := range mock.pages {
		next := page
		if next.Type == "" {
			next.Type = "page"
		}
		if next.WebSocketDebuggerURL == "" && next.ID != "" {
			next.WebSocketDebuggerURL = strings.Replace(mock.server.URL, "http://", "ws://", 1) + "/devtools/page/" + next.ID
		}
		pages = append(pages, next)
	}
	return pages
}

func (mock *mockCdpServer) handleVersion(response http.ResponseWriter, _ *http.Request) {
	response.Header().Set("content-type", "application/json")
	_ = json.NewEncoder(response).Encode(JSONObject{"Browser": "MockChrome/1.0", "Protocol-Version": "1.3"})
}

func (mock *mockCdpServer) handleList(response http.ResponseWriter, _ *http.Request) {
	response.Header().Set("content-type", "application/json")
	_ = json.NewEncoder(response).Encode(mock.pagesWithSockets())
}

func (mock *mockCdpServer) handleWebSocket(response http.ResponseWriter, request *http.Request) {
	hijacker, ok := response.(http.Hijacker)
	if !ok {
		http.Error(response, "websocket hijack unavailable", http.StatusInternalServerError)
		return
	}
	conn, readWriter, err := hijacker.Hijack()
	if err != nil {
		mock.t.Errorf("hijack websocket: %v", err)
		return
	}
	mock.handleWebSocketConn(conn, readWriter.Reader, request.Header.Get("Sec-WebSocket-Key"))
}

func (mock *mockCdpServer) handleWebSocketConn(conn net.Conn, reader *bufio.Reader, key string) {
	defer conn.Close()
	accept := websocketAccept(key)
	_, _ = conn.Write([]byte(strings.Join([]string{
		"HTTP/1.1 101 Switching Protocols",
		"Upgrade: websocket",
		"Connection: Upgrade",
		"Sec-WebSocket-Accept: " + accept,
		"",
		"",
	}, "\r\n")))
	payload, opcode, err := readWebSocketFrame(reader)
	if err != nil {
		mock.t.Errorf("read websocket frame: %v", err)
		return
	}
	if opcode == 8 {
		_, _ = conn.Write([]byte{0x88, 0x00})
		return
	}
	message := JSONObject{}
	if err := json.Unmarshal(payload, &message); err != nil {
		mock.t.Errorf("decode websocket payload: %v", err)
		return
	}
	response := mock.cdpResponse(message)
	encoded, err := json.Marshal(response)
	if err != nil {
		mock.t.Errorf("encode websocket response: %v", err)
		return
	}
	_, _ = conn.Write(unmaskedWebSocketTextFrame(encoded))
}

func (mock *mockCdpServer) cdpResponse(message JSONObject) JSONObject {
	method := stringValue(message["method"], "")
	id := message["id"]
	if method == "Page.captureScreenshot" {
		return JSONObject{
			"id": id,
			"result": JSONObject{
				"data": base64.StdEncoding.EncodeToString([]byte("mock-png")),
			},
		}
	}
	if method != "Runtime.evaluate" {
		return JSONObject{"id": id, "error": JSONObject{"message": "unsupported mock method: " + method}}
	}
	params := objectValue(message["params"])
	expression := stringValue(params["expression"], "")
	value := JSONObject{
		"found":   true,
		"tagName": "BUTTON",
		"id":      "save",
		"role":    "button",
		"name":    "Save",
		"bounds":  JSONObject{"left": float64(10), "top": float64(20), "width": float64(80), "height": float64(24)},
		"href":    nil,
	}
	switch {
	case strings.Contains(expression, `action: "click"`):
		value = JSONObject{"ok": true, "action": "click", "bounds": JSONObject{"left": float64(10), "top": float64(20), "width": float64(80), "height": float64(24)}}
	case strings.Contains(expression, `action: "scroll"`):
		value = JSONObject{"ok": true, "action": "scroll", "direction": "down", "amount": float64(2), "bounds": JSONObject{"left": float64(10), "top": float64(20), "width": float64(80), "height": float64(24)}}
	case strings.Contains(expression, `action: "setValue"`):
		value = JSONObject{"ok": true, "action": "setValue", "valueLength": float64(5), "bounds": JSONObject{"left": float64(10), "top": float64(20), "width": float64(80), "height": float64(24)}}
	case strings.Contains(expression, `action: "select"`):
		value = JSONObject{"ok": true, "action": "select", "selectedIndex": float64(1), "optionCount": float64(2), "valueLength": float64(5), "bounds": JSONObject{"left": float64(10), "top": float64(20), "width": float64(80), "height": float64(24)}}
	}
	return JSONObject{
		"id": id,
		"result": JSONObject{
			"result": JSONObject{
				"value": value,
			},
		},
	}
}

func unmaskedWebSocketTextFrame(payload []byte) []byte {
	frame := []byte{0x81}
	length := len(payload)
	if length < 126 {
		frame = append(frame, byte(length))
	} else if length <= 0xffff {
		frame = append(frame, 126, 0, 0)
		binary.BigEndian.PutUint16(frame[len(frame)-2:], uint16(length))
	} else {
		frame = append(frame, 127, 0, 0, 0, 0, 0, 0, 0, 0)
		binary.BigEndian.PutUint64(frame[len(frame)-8:], uint64(length))
	}
	return append(frame, payload...)
}

func captureInfoSize(info os.FileInfo) int64 {
	if info == nil {
		return 0
	}
	return info.Size()
}

func TestAuditQueryStaysExplicitEnvOnly(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_PROFILE": "dev-auto"})
	for _, tool := range runtime.ListTools() {
		if tool.Name == "audit.query" {
			t.Fatalf("audit.query must not be enabled by automation profile")
		}
	}

	result := NewRuntime(RuntimeEnv{}).RunTool("audit.query", map[string]any{})
	if result["ok"] != false {
		t.Fatalf("audit.query ok = %v, want false", result["ok"])
	}
	errorObject := result["error"].(JSONObject)
	if errorObject["code"] != "capability_disabled" {
		t.Fatalf("error code = %v, want capability_disabled", errorObject["code"])
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["explicitEnvOnly"] != true || evidence["profileGateable"] != false {
		t.Fatalf("unexpected audit.query gate evidence: %#v", evidence)
	}
	profiles := evidence["profileGateProfiles"].([]string)
	if len(profiles) != 0 {
		t.Fatalf("profileGateProfiles = %#v, want empty", profiles)
	}

	capabilities := NewRuntime(RuntimeEnv{}).RunTool("capabilities.list", map[string]any{"includeHidden": true})
	manifest := capabilities["data"].(JSONObject)["policyManifest"].(JSONObject)
	if manifest["explicitEnvOnlyToolCount"] != 1 || manifest["internalQueryToolCount"] != 1 {
		t.Fatalf("unexpected policy manifest query counts: %#v", manifest)
	}
	if !stringSet(manifest["explicitEnvOnlyTools"].([]string))["audit.query"] {
		t.Fatalf("explicit env tools missing audit.query: %#v", manifest["explicitEnvOnlyTools"])
	}
}

func TestAuditQueryEmptyWhenEnabled(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY": "1",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":        t.TempDir(),
	})
	if !toolNamePresent(runtime.ListTools(), "audit.query") {
		t.Fatalf("audit.query should be visible when env enabled")
	}

	result := runtime.RunTool("audit.query", map[string]any{})
	if result["ok"] != true {
		t.Fatalf("audit.query failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	if data["auditDirPresent"] != false || data["auditRecordCount"] != 0 {
		t.Fatalf("unexpected empty audit query data: %#v", data)
	}
	if records := data["auditRecords"].([]JSONObject); len(records) != 0 {
		t.Fatalf("audit records = %#v, want empty", records)
	}
}

func TestAuditQueryReturnsCompactRecords(t *testing.T) {
	runtimeDir := t.TempDir()
	auditDir := filepath.Join(runtimeDir, "audit")
	if err := os.MkdirAll(auditDir, 0o755); err != nil {
		t.Fatalf("create audit dir: %v", err)
	}
	record := JSONObject{
		"id":         "audit_unit",
		"createdAt":  "2026-06-01T12:00:00.000Z",
		"action":     "exec.run",
		"capability": "exec.run",
		"profile":    "system-auto",
		"reason":     "system-auto profile: exec.run",
		"summary": JSONObject{
			"planId":                     "plan_unit",
			"expectedPlanId":             "plan_expected",
			"idempotencyKey":             "idem_unit",
			"sourceAuditId":              "audit_source",
			"recoveryPatchSourceAuditId": "audit_recovery",
			"exitCode":                   0,
			"shell":                      false,
		},
	}
	encoded, err := json.MarshalIndent(record, "", "  ")
	if err != nil {
		t.Fatalf("encode audit record: %v", err)
	}
	if err := os.WriteFile(filepath.Join(auditDir, "audit_unit.json"), encoded, 0o644); err != nil {
		t.Fatalf("write audit record: %v", err)
	}

	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY": "1",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":        runtimeDir,
	})
	rejected := runtime.RunTool("audit.query", map[string]any{"includeSummary": true})
	if rejected["ok"] != false || rejected["error"].(JSONObject)["code"] != "validation_failed" {
		t.Fatalf("includeSummary without auditId should fail: %#v", rejected)
	}

	list := runtime.RunTool("audit.query", map[string]any{
		"action":  "exec.run",
		"outcome": "success",
		"limit":   5,
	})
	if list["ok"] != true {
		t.Fatalf("audit.query list failed: %#v", list)
	}
	data := list["data"].(JSONObject)
	if data["auditDirPresent"] != true || data["auditRecordCount"] != 1 {
		t.Fatalf("unexpected audit query data: %#v", data)
	}
	records := data["auditRecords"].([]JSONObject)
	if records[0]["auditId"] != "audit_unit" || records[0]["action"] != "exec.run" || records[0]["outcome"] != "success" {
		t.Fatalf("unexpected compact record: %#v", records[0])
	}
	if _, exists := records[0]["summary"]; exists {
		t.Fatalf("summary should be omitted by default: %#v", records[0])
	}
	if records[0]["idempotencyKey"] != "idem_unit" || records[0]["reasonPreview"] != "system-auto profile: exec.run" {
		t.Fatalf("missing compact summary fields: %#v", records[0])
	}

	withSummary := runtime.RunTool("audit.query", map[string]any{
		"auditId":        "audit_unit",
		"includeSummary": true,
	})
	if withSummary["ok"] != true {
		t.Fatalf("audit.query with summary failed: %#v", withSummary)
	}
	summaryRecords := withSummary["data"].(JSONObject)["auditRecords"].([]JSONObject)
	summary := summaryRecords[0]["summary"].(JSONObject)
	if exitCode, ok := numericValue(summary["exitCode"]); !ok || exitCode != 0 {
		t.Fatalf("summary exitCode = %#v", summary["exitCode"])
	}

	invalid := runtime.RunTool("audit.query", map[string]any{"sourceAuditId": "not-a-safe-id"})
	if invalid["ok"] != false || invalid["error"].(JSONObject)["code"] != "validation_failed" {
		t.Fatalf("invalid sourceAuditId should fail: %#v", invalid)
	}
}

func TestAdminRequestWritesPendingRequestAndAuditRecord(t *testing.T) {
	runtimeDir := t.TempDir()
	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_ENABLE_ADMIN_REQUEST": "1",
		"WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY":   "1",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":          runtimeDir,
	})

	missingAck := runtime.RunTool("admin.request", map[string]any{"action": "inspect service state"})
	if missingAck["ok"] != false || missingAck["error"].(JSONObject)["code"] != "intrusive_ack_required" {
		t.Fatalf("admin.request without acknowledgement should fail: %#v", missingAck)
	}
	missingAckEvidence := missingAck["evidence"].(JSONObject)
	missingAckRecovery := missingAckEvidence["recoverySummary"].(JSONObject)
	if missingAckEvidence["nativeStatus"] != "system-intrusive-action-gated" || missingAckRecovery["nextInputPath"] != "acknowledgeIntrusive" {
		t.Fatalf("unexpected admin.request missing acknowledgement evidence: %#v", missingAckEvidence)
	}

	missingReason := runtime.RunTool("admin.request", map[string]any{
		"action":               "inspect service state",
		"acknowledgeIntrusive": true,
	})
	if missingReason["ok"] != false || missingReason["error"].(JSONObject)["code"] != "intrusive_ack_required" {
		t.Fatalf("admin.request without reason should fail intrusive preflight: %#v", missingReason)
	}

	result := runtime.RunTool("admin.request", map[string]any{
		"action":               "inspect service state",
		"reason":               "unit test",
		"acknowledgeIntrusive": true,
		"expectedImpact":       []any{"pending admin broker review"},
	})
	if result["ok"] != true {
		t.Fatalf("admin.request failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	path := stringValue(data["path"], "")
	if path == "" {
		t.Fatalf("missing pending request path: %#v", data)
	}
	content, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("pending request was not written: %v", err)
	}
	var written map[string]any
	if err := json.Unmarshal(content, &written); err != nil {
		t.Fatalf("pending request is invalid JSON: %v", err)
	}
	if written["status"] != "pending" || written["action"] != "inspect service state" || written["brokerRequired"] != true {
		t.Fatalf("unexpected pending request: %#v", written)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["noElevationPerformed"] != true || evidence["brokerRequired"] != true {
		t.Fatalf("unexpected admin evidence: %#v", evidence)
	}
	if stringValue(evidence["auditPath"], "") == "" || stringValue(evidence["auditId"], "") == "" {
		t.Fatalf("missing audit evidence: %#v", evidence)
	}

	query := runtime.RunTool("audit.query", map[string]any{"action": "admin.request"})
	if query["ok"] != true {
		t.Fatalf("audit.query after admin.request failed: %#v", query)
	}
	queryData := query["data"].(JSONObject)
	if queryData["auditRecordCount"] != 1 {
		t.Fatalf("auditRecordCount = %v, want 1: %#v", queryData["auditRecordCount"], queryData)
	}
	records := queryData["auditRecords"].([]JSONObject)
	if records[0]["action"] != "admin.request" || records[0]["outcome"] != "unknown" {
		t.Fatalf("unexpected audit record: %#v", records[0])
	}
	if records[0]["reasonPreview"] != "unit test" {
		t.Fatalf("reasonPreview = %v, want unit test", records[0]["reasonPreview"])
	}
}

func TestClipboardSetRequiresEnvAndDoesNotLogText(t *testing.T) {
	blocked := NewRuntime(RuntimeEnv{}).RunTool("clipboard.set", map[string]any{"text": "secret text"})
	if blocked["ok"] != false || blocked["error"].(JSONObject)["code"] != "capability_disabled" {
		t.Fatalf("clipboard.set should be hidden by default: %#v", blocked)
	}

	originalWriter := clipboardWriter
	t.Cleanup(func() { clipboardWriter = originalWriter })
	var capturedText string
	clipboardWriter = func(_ RuntimeEnv, text string) (JSONObject, error) {
		capturedText = text
		return JSONObject{"type": "text", "length": clipboardTextLength(text)}, nil
	}

	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_ENABLE_CLIPBOARD_WRITE": "1"})
	result := runtime.RunTool("clipboard.set", map[string]any{"text": "secret text"})
	if result["ok"] != true {
		t.Fatalf("clipboard.set failed: %#v", result)
	}
	if capturedText != "secret text" {
		t.Fatalf("writer text = %q", capturedText)
	}
	data := result["data"].(JSONObject)
	clipboard := data["clipboard"].(JSONObject)
	if clipboard["type"] != "text" || clipboard["length"] != clipboardTextLength("secret text") {
		t.Fatalf("unexpected clipboard payload: %#v", clipboard)
	}
	if _, exists := clipboard["text"]; exists {
		t.Fatalf("clipboard.set must not echo clipboard text: %#v", clipboard)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["textLogged"] != false || evidence["wroteText"] != true || evidence["textLength"] != clipboardTextLength("secret text") {
		t.Fatalf("unexpected clipboard evidence: %#v", evidence)
	}
	if evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" || evidence["mode"] != "go-win32" {
		t.Fatalf("unexpected clipboard evidence: %#v", evidence)
	}

	invalid := runtime.RunTool("clipboard.set", map[string]any{})
	if invalid["ok"] != false || invalid["error"].(JSONObject)["code"] != "validation_failed" {
		t.Fatalf("missing text should fail validation: %#v", invalid)
	}
	invalidEvidence := invalid["evidence"].(JSONObject)
	if invalidEvidence["provider"] != "windows-go" || invalidEvidence["wroteText"] != false {
		t.Fatalf("unexpected invalid clipboard evidence: %#v", invalidEvidence)
	}
}

func TestClipboardTextLengthUsesUTF16CodeUnits(t *testing.T) {
	if clipboardTextLength("a\U0001F680") != 3 {
		t.Fatalf("clipboardTextLength should count UTF-16 code units")
	}
}

func TestExecRunUsesArgvOnlyAndWritesAuditRecord(t *testing.T) {
	runtimeDir := t.TempDir()
	missingAck := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_ENABLE_EXEC": "1"}).RunTool("exec.run", map[string]any{"argv": []any{}})
	if missingAck["ok"] != false || missingAck["error"].(JSONObject)["code"] != "intrusive_ack_required" {
		t.Fatalf("exec.run without acknowledgement should fail intrusive preflight: %#v", missingAck)
	}
	missingAckEvidence := missingAck["evidence"].(JSONObject)
	if missingAckEvidence["nativeStatus"] != "system-intrusive-action-gated" || missingAckEvidence["provider"] != "exec" {
		t.Fatalf("unexpected exec.run preflight evidence: %#v", missingAckEvidence)
	}

	invalid := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_ENABLE_EXEC": "1"}).RunTool("exec.run", map[string]any{
		"argv":                 []any{},
		"acknowledgeIntrusive": true,
		"reason":               "unit test invalid argv",
	})
	if invalid["ok"] != false || invalid["error"].(JSONObject)["code"] != "validation_failed" {
		t.Fatalf("empty argv should fail validation after acknowledgement: %#v", invalid)
	}

	originalRunner := argvRunner
	t.Cleanup(func() { argvRunner = originalRunner })
	argvRunner = func(input execInput) (JSONObject, error) {
		argv := stringSlice(input.argv)
		return JSONObject{
			"argv":        argv,
			"cwd":         nil,
			"exitCode":    0,
			"stdout":      "argv-only\n",
			"stderr":      "",
			"stdoutBytes": len("argv-only\n"),
			"stderrBytes": 0,
			"timedOut":    false,
			"shell":       false,
		}, nil
	}

	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_ENABLE_EXEC":        "1",
		"WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY": "1",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":        runtimeDir,
	})
	result := runtime.RunTool("exec.run", map[string]any{
		"argv":                 []any{"node", "-e", "console.log('argv-only')"},
		"acknowledgeIntrusive": true,
		"reason":               "unit test",
	})
	if result["ok"] != true {
		t.Fatalf("exec.run failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	execution := data["execution"].(JSONObject)
	if execution["shell"] != false || execution["stdout"] != "argv-only\n" {
		t.Fatalf("unexpected execution payload: %#v", execution)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["argvOnly"] != true || evidence["shell"] != false || stringValue(evidence["auditPath"], "") == "" {
		t.Fatalf("unexpected exec evidence: %#v", evidence)
	}

	query := runtime.RunTool("audit.query", map[string]any{"action": "exec.run", "outcome": "success"})
	if query["ok"] != true {
		t.Fatalf("audit.query after exec.run failed: %#v", query)
	}
	queryData := query["data"].(JSONObject)
	if queryData["auditRecordCount"] != 1 {
		t.Fatalf("auditRecordCount = %v, want 1: %#v", queryData["auditRecordCount"], queryData)
	}
	records := queryData["auditRecords"].([]JSONObject)
	if records[0]["auditId"] != data["auditId"] || records[0]["exitCode"] != float64(0) || records[0]["shell"] != false {
		t.Fatalf("unexpected exec audit record: %#v", records[0])
	}
}

func TestObserveSessionLifecycle(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	start := runtime.RunTool("observe.start", map[string]any{
		"ttlMs":                500,
		"includeWindowSummary": false,
		"hints":                map[string]any{"goal": "native observe test"},
	})
	if start["ok"] != true {
		t.Fatalf("observe.start failed: %#v", start)
	}
	startData := start["data"].(JSONObject)
	sessionID, ok := startData["sessionId"].(string)
	if !ok || sessionID == "" {
		t.Fatalf("missing sessionId: %#v", startData["sessionId"])
	}
	if startData["ttlMs"] != 1000 {
		t.Fatalf("ttlMs = %v, want clamp to 1000", startData["ttlMs"])
	}
	budget := startData["budget"].(JSONObject)
	if budget["screenshotsStarted"] != 0 || budget["fullUiaScansStarted"] != 0 || budget["ocrJobsStarted"] != 0 {
		t.Fatalf("unexpected budget: %#v", budget)
	}

	snapshot := runtime.RunTool("observe.snapshot", map[string]any{"sessionId": sessionID})
	if snapshot["ok"] != true {
		t.Fatalf("observe.snapshot failed: %#v", snapshot)
	}
	snapshotData := snapshot["data"].(JSONObject)
	if snapshotData["sessionId"] != sessionID {
		t.Fatalf("snapshot sessionId = %v, want %s", snapshotData["sessionId"], sessionID)
	}
	if _, ok := snapshotData["knownWindows"].([]JSONObject); !ok {
		t.Fatalf("knownWindows should be an array: %#v", snapshotData["knownWindows"])
	}

	events := runtime.RunTool("observe.events", map[string]any{"sessionId": sessionID, "cursor": 0, "limit": 500})
	if events["ok"] != true {
		t.Fatalf("observe.events failed: %#v", events)
	}
	eventsData := events["data"].(JSONObject)
	if eventsData["nextCursor"] != 0 || eventsData["bounded"] != true {
		t.Fatalf("unexpected events data: %#v", eventsData)
	}

	stop := runtime.RunTool("observe.stop", map[string]any{"sessionId": sessionID})
	if stop["ok"] != true {
		t.Fatalf("observe.stop failed: %#v", stop)
	}
	stopData := stop["data"].(JSONObject)
	if stopData["stopped"] != true {
		t.Fatalf("stopped = %v, want true", stopData["stopped"])
	}
	missing := runtime.RunTool("observe.snapshot", map[string]any{"sessionId": sessionID})
	if missing["ok"] != false {
		t.Fatalf("snapshot after stop ok = %v, want false", missing["ok"])
	}
	errorObject := missing["error"].(JSONObject)
	if errorObject["code"] != "target_not_found" {
		t.Fatalf("error code = %v, want target_not_found", errorObject["code"])
	}
}

func TestWindowListUsesGoWin32WithoutHostDll(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_HOST_DLL": filepath.Join(t.TempDir(), "missing", "WindowsControl.Host.dll"),
	})
	result := runtime.RunTool("window.list", map[string]any{"limit": 500, "includeUntitled": true})
	evidence := result["evidence"].(JSONObject)
	if evidence["limit"] != 200 {
		t.Fatalf("limit evidence = %v, want 200", evidence["limit"])
	}
	if evidence["includeUntitled"] != true {
		t.Fatalf("includeUntitled evidence = %v, want true", evidence["includeUntitled"])
	}
	if evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" || evidence["mode"] != "go-win32" {
		t.Fatalf("unexpected evidence: %#v", evidence)
	}
	if goruntime.GOOS != "windows" {
		if result["ok"] != false {
			t.Fatalf("window.list ok = %v, want false on non-Windows", result["ok"])
		}
		errorObject := result["error"].(JSONObject)
		if errorObject["code"] != "provider_unavailable" || errorObject["recoverable"] != true {
			t.Fatalf("unexpected error object: %#v", errorObject)
		}
		return
	}
	if result["ok"] != true {
		t.Fatalf("window.list failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	if data["limitedTo"] != 200 {
		t.Fatalf("limitedTo = %v, want 200", data["limitedTo"])
	}
	if _, ok := data["windows"].([]any); !ok {
		t.Fatalf("windows should be an array: %#v", data["windows"])
	}
}

func TestWindowListUsesGoWin32Provider(t *testing.T) {
	if goruntime.GOOS != "windows" {
		t.Skip("Go native window provider requires Windows")
	}
	runtime := NewRuntime(RuntimeEnv{})
	result := runtime.RunTool("window.list", map[string]any{"limit": 5})
	if result["ok"] != true {
		t.Fatalf("window.list failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	if data["limitedTo"] != 5 {
		t.Fatalf("limitedTo = %v, want 5", data["limitedTo"])
	}
	if _, ok := data["windows"].([]any); !ok {
		t.Fatalf("windows should be an array: %#v", data["windows"])
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" || evidence["mode"] != "go-win32" {
		t.Fatalf("unexpected evidence: %#v", evidence)
	}
	if evidence["boundsProvider"] != "go-win32" || evidence["nativeHostRoute"] != true {
		t.Fatalf("unexpected native window evidence: %#v", evidence)
	}
}

func TestClipboardGetUnsupportedPlatformReturnsProviderUnavailable(t *testing.T) {
	if goruntime.GOOS == "windows" {
		t.Skip("Go native clipboard provider is available on Windows")
	}
	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_HOST_DLL": filepath.Join(t.TempDir(), "missing", "WindowsControl.Host.dll"),
	})
	result := runtime.RunTool("clipboard.get", map[string]any{"maxChars": 500000, "includeText": true})
	if result["ok"] != false {
		t.Fatalf("clipboard.get ok = %v, want false", result["ok"])
	}
	errorObject := result["error"].(JSONObject)
	if errorObject["code"] != "provider_unavailable" || errorObject["recoverable"] != true {
		t.Fatalf("unexpected error object: %#v", errorObject)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["maxChars"] != 200000 {
		t.Fatalf("maxChars evidence = %v, want 200000", evidence["maxChars"])
	}
	if evidence["includeText"] != true || evidence["textLogged"] != false {
		t.Fatalf("unexpected clipboard evidence: %#v", evidence)
	}
	if evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" || evidence["mode"] != "go-win32" {
		t.Fatalf("unexpected native clipboard evidence: %#v", evidence)
	}
}

func TestClipboardGetIgnoresMissingHostOnWindows(t *testing.T) {
	if goruntime.GOOS != "windows" {
		t.Skip("Go native clipboard provider requires Windows")
	}
	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_HOST_DLL": filepath.Join(t.TempDir(), "missing", "WindowsControl.Host.dll"),
	})
	result := runtime.RunTool("clipboard.get", map[string]any{"maxChars": 500000})
	if result["ok"] != true {
		evidence := result["evidence"].(JSONObject)
		if evidence["provider"] == "windows-go" && evidence["hostTransport"] == "in-process" {
			t.Skipf("Go native clipboard provider is unavailable in this session: %#v", result)
		}
		t.Fatalf("clipboard.get failed: %#v", result)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" || evidence["mode"] != "go-win32" {
		t.Fatalf("unexpected evidence: %#v", evidence)
	}
	if evidence["maxChars"] != 200000 || evidence["nativeHostRoute"] != true {
		t.Fatalf("unexpected native clipboard evidence: %#v", evidence)
	}
}

func TestClipboardGetUsesGoWin32MetadataByDefault(t *testing.T) {
	if goruntime.GOOS != "windows" {
		t.Skip("Go native clipboard provider requires Windows")
	}
	runtime := NewRuntime(RuntimeEnv{})
	result := runtime.RunTool("clipboard.get", map[string]any{"maxChars": 128})
	if result["ok"] != true {
		evidence := result["evidence"].(JSONObject)
		if evidence["provider"] == "windows-go" && evidence["hostTransport"] == "in-process" {
			t.Skipf("Go native clipboard provider is unavailable in this session: %#v", result)
		}
		t.Fatalf("clipboard.get failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	clipboard := data["clipboard"].(JSONObject)
	if clipboard["type"] != "text" {
		t.Fatalf("clipboard type = %v, want text", clipboard["type"])
	}
	if _, exists := clipboard["text"]; exists {
		t.Fatalf("clipboard text must be omitted by default: %#v", clipboard)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["textLogged"] != false || evidence["includeText"] != false {
		t.Fatalf("unexpected evidence: %#v", evidence)
	}
	if evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" || evidence["mode"] != "go-win32" {
		t.Fatalf("unexpected native clipboard evidence: %#v", evidence)
	}
}

func TestScreenshotCaptureRequiresTargetOrWindowHash(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	result := runtime.RunTool("screenshot.capture", map[string]any{})
	if result["ok"] != false {
		t.Fatalf("screenshot.capture ok = %v, want false", result["ok"])
	}
	errorObject := result["error"].(JSONObject)
	if errorObject["code"] != "validation_failed" || errorObject["recoverable"] != false {
		t.Fatalf("unexpected error object: %#v", errorObject)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["captureReliable"] != false || evidence["fallbackRequired"] != true || evidence["targetRequired"] != true {
		t.Fatalf("unexpected screenshot evidence: %#v", evidence)
	}
}

func TestScreenshotCaptureUsesGoWin32Provider(t *testing.T) {
	originalScreenshotCapture := nativeScreenshotCaptureProvider
	t.Cleanup(func() { nativeScreenshotCaptureProvider = originalScreenshotCapture })
	nativeScreenshotCaptureProvider = func(windowHandleHash string, outputPath string) (JSONObject, error) {
		if windowHandleHash != "unit-window" {
			t.Fatalf("windowHandleHash = %q, want unit-window", windowHandleHash)
		}
		if err := os.WriteFile(outputPath, []byte("unit-png"), 0o644); err != nil {
			t.Fatalf("write screenshot artifact: %v", err)
		}
		return JSONObject{
			"provider":         "windows-go",
			"mode":             "go-win32",
			"captureMethod":    "desktop-copy-from-screen-target-visible",
			"captureReliable":  false,
			"fallbackRequired": true,
			"windowState":      "visible",
			"windowHandleHash": windowHandleHash,
			"left":             1,
			"top":              2,
			"width":            30,
			"height":           40,
			"bytes":            8,
			"windowsStatus":    "available",
		}, nil
	}

	env := RuntimeEnv{"WINDOWS_CONTROL_MCP_RUNTIME_DIR": t.TempDir()}
	runtime := NewRuntime(env)

	result := runtime.RunTool("screenshot.capture", map[string]any{"windowHandleHash": "unit-window"})
	if result["ok"] != true {
		t.Fatalf("screenshot.capture failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	if data["artifactRef"] == "" || data["artifactPath"] == "" {
		t.Fatalf("missing artifact data: %#v", data)
	}
	artifactPath := data["artifactPath"].(string)
	info, err := os.Stat(artifactPath)
	if err != nil {
		t.Fatalf("artifact was not written: %v", err)
	}
	if info.Size() <= 0 {
		t.Fatalf("artifact size = %d, want > 0", info.Size())
	}
	if data["captureReliable"] != false || data["fallbackRequired"] != true {
		t.Fatalf("unexpected capture reliability: %#v", data)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" || evidence["mode"] != "go-win32" || evidence["nativeHostRoute"] != true {
		t.Fatalf("unexpected evidence: %#v", evidence)
	}
}

func TestTargetResolvePointAndPreview(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	result := runtime.RunTool("target.resolve", map[string]any{
		"kind":        "point",
		"query":       map[string]any{"x": 4, "y": 5},
		"guardBounds": map[string]any{"left": 0, "top": 0, "width": 10, "height": 10},
	})
	if result["ok"] != true {
		t.Fatalf("target.resolve point failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	if data["route"] != "guarded-point" || data["actionEligible"] != false {
		t.Fatalf("unexpected point target data: %#v", data)
	}
	targetID, ok := data["targetId"].(string)
	if !ok || targetID == "" {
		t.Fatalf("missing targetId: %#v", data["targetId"])
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["provider"] != "point-guard" {
		t.Fatalf("provider = %v, want point-guard", evidence["provider"])
	}

	preview := runtime.RunTool("target.preview", map[string]any{"targetId": targetID})
	if preview["ok"] != true {
		t.Fatalf("target.preview failed: %#v", preview)
	}
	previewData := preview["data"].(JSONObject)
	if previewData["targetId"] != targetID {
		t.Fatalf("preview targetId = %v, want %s", previewData["targetId"], targetID)
	}
	providerEvidence := previewData["providerEvidence"].(JSONObject)
	if providerEvidence["previewOnly"] != true || providerEvidence["captureReliable"] != false {
		t.Fatalf("unexpected provider evidence: %#v", providerEvidence)
	}
}

func TestTargetResolvePointOutsideGuardFails(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	result := runtime.RunTool("target.resolve", map[string]any{
		"kind":        "point",
		"query":       map[string]any{"x": 14, "y": 5},
		"guardBounds": map[string]any{"left": 0, "top": 0, "width": 10, "height": 10},
	})
	if result["ok"] != false {
		t.Fatalf("target.resolve ok = %v, want false", result["ok"])
	}
	errorObject := result["error"].(JSONObject)
	if errorObject["code"] != "validation_failed" {
		t.Fatalf("error code = %v, want validation_failed", errorObject["code"])
	}
}

func TestTargetResolveWindowRegionAndPreview(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	result := runtime.RunTool("target.resolve", map[string]any{
		"kind":   "window-region",
		"bounds": map[string]any{"left": 1, "top": 2, "width": 30, "height": 40},
	})
	if result["ok"] != true {
		t.Fatalf("target.resolve window-region failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	if data["route"] != "window-region" || data["actionEligible"] != false {
		t.Fatalf("unexpected region target data: %#v", data)
	}
	targetID := data["targetId"].(string)
	preview := runtime.RunTool("target.preview", map[string]any{"targetId": targetID})
	if preview["ok"] != true {
		t.Fatalf("target.preview region failed: %#v", preview)
	}
	evidence := preview["evidence"].(JSONObject)
	if evidence["provider"] != "region-guard" {
		t.Fatalf("provider = %v, want region-guard", evidence["provider"])
	}
}

func TestTargetResolveUiaRequiresSelector(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	result := runtime.RunTool("target.resolve", map[string]any{"kind": "uia", "query": map[string]any{"windowHandleHash": "unit-window"}})
	if result["ok"] != false {
		t.Fatalf("target.resolve uia ok = %v, want false", result["ok"])
	}
	errorObject := result["error"].(JSONObject)
	if errorObject["code"] != "validation_failed" {
		t.Fatalf("error code = %v, want validation_failed", errorObject["code"])
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" {
		t.Fatalf("unexpected evidence: %#v", evidence)
	}
}

func TestTargetResolveUiaStoresQueryForAction(t *testing.T) {
	originalHostRunner := hostCommandRunner
	originalUiaFind := nativeUiaFindProvider
	t.Cleanup(func() {
		hostCommandRunner = originalHostRunner
		nativeUiaFindProvider = originalUiaFind
	})
	hostCommandRunner = func(_ RuntimeEnv, command string, _ ...string) (JSONObject, error) {
		t.Fatalf("target.resolve uia must not call host command route: %s", command)
		return nil, nil
	}
	nativeUiaFindProvider = func(query JSONObject, _ int) (JSONObject, error) {
		if query["automationId"] != "saveButton" || query["windowHandleHash"] != "unit-window" {
			t.Fatalf("unexpected uia query: %#v", query)
		}
		return JSONObject{
			"provider": "windows-go",
			"mode":     "go-win32",
			"route":    "uia",
			"target": JSONObject{
				"targetId":          "uia:unit-runtime",
				"name":              "Save",
				"automationId":      "saveButton",
				"controlType":       "Button",
				"className":         "Button",
				"runtimeIdHash":     "unit-runtime",
				"windowHandleHash":  "unit-window",
				"targetScope":       "window",
				"rootScope":         "window",
				"bounds":            JSONObject{"left": 1, "top": 2, "width": 30, "height": 20},
				"isEnabled":         true,
				"isOffscreen":       false,
				"supportedPatterns": []string{"Invoke"},
			},
			"latencyMs": 0,
		}, nil
	}

	runtime := NewRuntime(RuntimeEnv{})
	result := runtime.RunTool("target.resolve", map[string]any{
		"kind": "uia",
		"query": map[string]any{
			"automationId":       "saveButton",
			"controlType":        "Button",
			"windowHandleHash":   "unit-window",
			"ignoredNonSelector": "ignored",
		},
	})
	if result["ok"] != true {
		t.Fatalf("target.resolve uia failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	query := data["query"].(JSONObject)
	if query["automationId"] != "saveButton" || query["windowHandleHash"] != "unit-window" {
		t.Fatalf("target query was not stored: %#v", data)
	}
	if data["actionEligible"] != true || data["windowHandleHash"] != "unit-window" {
		t.Fatalf("unexpected uia target data: %#v", data)
	}
}

func TestTargetResolveUiaUsesGoWin32Provider(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	active := runtime.RunTool("window.active", map[string]any{})
	if active["ok"] != true {
		t.Fatalf("window.active failed: %#v", active)
	}
	activeData := active["data"].(JSONObject)
	activeWindow, ok := asObject(activeData["active"])
	if !ok {
		t.Skip("No active window is available for UIA resolve")
	}
	handleHash := stringValue(activeWindow["handleHash"], "")
	title := stringValue(activeWindow["title"], "")
	if handleHash == "" || title == "" {
		t.Skip("Active window does not expose handleHash and title")
	}

	result := runtime.RunTool("target.resolve", map[string]any{
		"kind":      "uia",
		"query":     map[string]any{"name": title, "controlType": "Window", "windowHandleHash": handleHash},
		"timeoutMs": 500,
	})
	if result["ok"] != true {
		errorObject := result["error"].(JSONObject)
		if errorObject["code"] == "target_not_found" {
			t.Skipf("Active window is not a stable UIA target for this selector: %#v", result)
		}
	}
	if result["ok"] != true {
		t.Fatalf("target.resolve uia failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	if data["route"] != "uia" {
		t.Fatalf("route = %v, want uia", data["route"])
	}
	targetID := data["targetId"].(string)
	targetEvidence := data["targetWindowEvidence"].(JSONObject)
	if targetEvidence["provider"] != "windows-go" || targetEvidence["captureReliable"] != true || targetEvidence["targetScope"] != "window" {
		t.Fatalf("unexpected target evidence: %#v", targetEvidence)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" || evidence["mode"] != "go-win32" {
		t.Fatalf("unexpected evidence: %#v", evidence)
	}

	preview := runtime.RunTool("target.preview", map[string]any{"targetId": targetID})
	if preview["ok"] != true {
		t.Fatalf("target.preview uia failed: %#v", preview)
	}
	previewData := preview["data"].(JSONObject)
	previewEvidence := previewData["providerEvidence"].(JSONObject)
	if previewEvidence["provider"] != "windows-go" || previewEvidence["captureReliable"] != true || previewEvidence["previewOnly"] != true {
		t.Fatalf("unexpected preview evidence: %#v", previewEvidence)
	}
}

func TestTargetResolveUiaPreservesGoWin32TargetNotFound(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	result := runtime.RunTool("target.resolve", map[string]any{
		"kind":      "uia",
		"query":     map[string]any{"name": "windows-control-mcp-missing-uia-target"},
		"timeoutMs": 50,
	})
	if result["ok"] != false {
		t.Fatalf("target.resolve missing uia ok = %v, want false", result["ok"])
	}
	errorObject := result["error"].(JSONObject)
	if errorObject["code"] != "target_not_found" || errorObject["recoverable"] != true {
		t.Fatalf("unexpected error object: %#v", errorObject)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["provider"] != "windows-go" || evidence["hostTransport"] != "in-process" {
		t.Fatalf("unexpected evidence: %#v", evidence)
	}
}

func TestTargetResolveUnportedSemanticKindStaysExplicitlyPartial(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	result := runtime.RunTool("target.resolve", map[string]any{"kind": "accessibility", "query": map[string]any{}})
	if result["ok"] != false {
		t.Fatalf("target.resolve accessibility ok = %v, want false", result["ok"])
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["nativeStatus"] != "partial-target-resolver" {
		t.Fatalf("nativeStatus = %v, want partial-target-resolver", evidence["nativeStatus"])
	}
}

func TestActionClickInvokesCachedUiaTarget(t *testing.T) {
	originalHostRunner := hostCommandRunner
	originalUiaInvoke := nativeUiaInvokeProvider
	t.Cleanup(func() {
		hostCommandRunner = originalHostRunner
		nativeUiaInvokeProvider = originalUiaInvoke
	})
	hostCommandRunner = func(_ RuntimeEnv, command string, _ ...string) (JSONObject, error) {
		t.Fatalf("action.click uia must not call host command route: %s", command)
		return nil, nil
	}
	nativeUiaInvokeProvider = func(target JSONObject, _ int) (JSONObject, error) {
		query := objectValue(target["query"])
		if query["automationId"] != "saveButton" || query["controlType"] != "Button" || query["windowHandleHash"] != "unit-window" || query["runtimeIdHash"] != "unit-runtime" {
			t.Fatalf("unexpected native uia invoke target: %#v", target)
		}
		return JSONObject{
			"provider":          "windows-go",
			"mode":              "go-win32",
			"route":             "uia",
			"action":            "invoke",
			"pattern":           "InvokePattern",
			"pointerMoved":      false,
			"foregroundChanged": false,
		}, nil
	}

	runtime := NewRuntime(RuntimeEnv{})
	runtime.targets["uia:unit-runtime"] = JSONObject{
		"targetId":         "uia:unit-runtime",
		"route":            "uia",
		"query":            JSONObject{"automationId": "saveButton", "controlType": "Button", "windowHandleHash": "unit-window", "runtimeIdHash": "unit-runtime"},
		"windowHandleHash": "unit-window",
		"uia": JSONObject{
			"automationId": "saveButton",
			"controlType":  "Button",
		},
	}

	result := runtime.RunTool("action.click", map[string]any{"targetId": "uia:unit-runtime"})
	if result["ok"] != true {
		t.Fatalf("action.click uia failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	action := data["action"].(JSONObject)
	if data["route"] != "uia" || action["pattern"] != "InvokePattern" || action["pointerMoved"] != false {
		t.Fatalf("unexpected action data: %#v", data)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["provider"] != "windows-go" || evidence["foregroundChanged"] != false || evidence["hostTransport"] != "in-process" {
		t.Fatalf("unexpected action evidence: %#v", evidence)
	}
}

func TestActionScrollInvokesCachedUiaTarget(t *testing.T) {
	originalHostRunner := hostCommandRunner
	originalUiaScroll := nativeUiaScrollProvider
	t.Cleanup(func() {
		hostCommandRunner = originalHostRunner
		nativeUiaScrollProvider = originalUiaScroll
	})
	hostCommandRunner = func(_ RuntimeEnv, command string, _ ...string) (JSONObject, error) {
		t.Fatalf("action.scroll uia must not call host command route: %s", command)
		return nil, nil
	}
	nativeUiaScrollProvider = func(target JSONObject, direction string, amount int, _ int) (JSONObject, error) {
		query := objectValue(target["query"])
		if query["automationId"] != "listBox" || query["controlType"] != "List" || query["windowHandleHash"] != "unit-window" || query["runtimeIdHash"] != "unit-runtime" {
			t.Fatalf("unexpected native uia scroll target: %#v", target)
		}
		if direction != "left" || amount != 20 {
			t.Fatalf("unexpected native uia scroll args: direction=%s amount=%d", direction, amount)
		}
		return JSONObject{
			"provider":          "windows-go",
			"mode":              "go-win32",
			"route":             "uia",
			"action":            "scroll",
			"pattern":           "ScrollPattern",
			"direction":         "left",
			"amount":            20,
			"pointerMoved":      false,
			"foregroundChanged": false,
		}, nil
	}

	runtime := NewRuntime(RuntimeEnv{})
	runtime.targets["uia:unit-runtime"] = JSONObject{
		"targetId":         "uia:unit-runtime",
		"route":            "uia",
		"query":            JSONObject{"automationId": "listBox", "controlType": "List", "windowHandleHash": "unit-window", "runtimeIdHash": "unit-runtime"},
		"windowHandleHash": "unit-window",
		"uia": JSONObject{
			"automationId": "listBox",
			"controlType":  "List",
		},
	}

	result := runtime.RunTool("action.scroll", map[string]any{"targetId": "uia:unit-runtime", "direction": "left", "amount": 99})
	if result["ok"] != true {
		t.Fatalf("action.scroll uia failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	action := data["action"].(JSONObject)
	if data["route"] != "uia" || action["pattern"] != "ScrollPattern" || action["amount"] != 20 || action["pointerMoved"] != false {
		t.Fatalf("unexpected action data: %#v", data)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["provider"] != "windows-go" || evidence["direction"] != "left" || evidence["amount"] != 20 || evidence["hostTransport"] != "in-process" {
		t.Fatalf("unexpected action evidence: %#v", evidence)
	}
}

func TestActionSetValueInvokesCachedUiaTarget(t *testing.T) {
	originalHostRunner := hostCommandRunner
	originalUiaSetValue := nativeUiaSetValueProvider
	t.Cleanup(func() {
		hostCommandRunner = originalHostRunner
		nativeUiaSetValueProvider = originalUiaSetValue
	})
	hostCommandRunner = func(_ RuntimeEnv, command string, _ ...string) (JSONObject, error) {
		t.Fatalf("action.setValue uia must not call host command route: %s", command)
		return nil, nil
	}
	nativeUiaSetValueProvider = func(target JSONObject, value string, _ int) (JSONObject, error) {
		query := objectValue(target["query"])
		if query["automationId"] != "inputBox" || query["controlType"] != "Edit" || query["windowHandleHash"] != "unit-window" || query["runtimeIdHash"] != "unit-runtime" {
			t.Fatalf("unexpected native uia setValue target: %#v", target)
		}
		if value != "alpha" {
			t.Fatalf("unexpected native uia setValue value: %s", value)
		}
		return JSONObject{
			"provider":          "windows-go",
			"mode":              "go-win32",
			"route":             "uia",
			"action":            "setValue",
			"pattern":           "ValuePattern",
			"valueLength":       5,
			"pointerMoved":      false,
			"foregroundChanged": false,
		}, nil
	}

	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_PROFILE": "dev-auto"})
	runtime.targets["uia:unit-runtime"] = JSONObject{
		"targetId": "uia:unit-runtime",
		"route":    "uia",
		"query":    JSONObject{"automationId": "inputBox", "controlType": "Edit", "windowHandleHash": "unit-window", "runtimeIdHash": "unit-runtime"},
		"uia":      JSONObject{"automationId": "inputBox", "controlType": "Edit"},
	}

	result := runtime.RunTool("action.setValue", map[string]any{"targetId": "uia:unit-runtime", "value": "alpha"})
	if result["ok"] != true {
		t.Fatalf("action.setValue uia failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	action := data["action"].(JSONObject)
	if data["route"] != "uia" || data["valueLength"] != 5 || action["pattern"] != "ValuePattern" || action["valueLength"] != 5 {
		t.Fatalf("unexpected action data: %#v", data)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["provider"] != "windows-go" || evidence["valueLength"] != 5 || evidence["pattern"] != "ValuePattern" || evidence["hostTransport"] != "in-process" {
		t.Fatalf("unexpected action evidence: %#v", evidence)
	}
	if _, ok := evidence["value"]; ok {
		t.Fatalf("evidence must not include raw value: %#v", evidence)
	}
}

func TestActionSelectInvokesCachedUiaTarget(t *testing.T) {
	originalHostRunner := hostCommandRunner
	originalUiaSelect := nativeUiaSelectProvider
	t.Cleanup(func() {
		hostCommandRunner = originalHostRunner
		nativeUiaSelectProvider = originalUiaSelect
	})
	hostCommandRunner = func(_ RuntimeEnv, command string, _ ...string) (JSONObject, error) {
		t.Fatalf("action.select uia must not call host command route: %s", command)
		return nil, nil
	}
	nativeUiaSelectProvider = func(target JSONObject, value string, _ int) (JSONObject, error) {
		query := objectValue(target["query"])
		if query["automationId"] != "optionList" || query["controlType"] != "List" || query["windowHandleHash"] != "unit-window" || query["runtimeIdHash"] != "unit-runtime" {
			t.Fatalf("unexpected native uia select target: %#v", target)
		}
		if value != "beta" {
			t.Fatalf("unexpected native uia select value: %s", value)
		}
		return JSONObject{
			"provider":          "windows-go",
			"mode":              "go-win32",
			"route":             "uia",
			"action":            "select",
			"pattern":           "SelectionItemPattern",
			"valueLength":       4,
			"pointerMoved":      false,
			"foregroundChanged": false,
		}, nil
	}

	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_PROFILE": "dev-auto"})
	runtime.targets["uia:unit-runtime"] = JSONObject{
		"targetId": "uia:unit-runtime",
		"route":    "uia",
		"query":    JSONObject{"automationId": "optionList", "controlType": "List", "windowHandleHash": "unit-window", "runtimeIdHash": "unit-runtime"},
		"uia":      JSONObject{"automationId": "optionList", "controlType": "List"},
	}

	result := runtime.RunTool("action.select", map[string]any{"targetId": "uia:unit-runtime", "value": "beta"})
	if result["ok"] != true {
		t.Fatalf("action.select uia failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	action := data["action"].(JSONObject)
	if data["route"] != "uia" || data["valueLength"] != 4 || action["pattern"] != "SelectionItemPattern" || action["valueLength"] != 4 {
		t.Fatalf("unexpected action data: %#v", data)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["provider"] != "windows-go" || evidence["valueLength"] != 4 || evidence["pattern"] != "SelectionItemPattern" || evidence["hostTransport"] != "in-process" {
		t.Fatalf("unexpected action evidence: %#v", evidence)
	}
	if _, ok := evidence["value"]; ok {
		t.Fatalf("evidence must not include raw value: %#v", evidence)
	}
}

func TestActionClickAndScrollRequireIntrusiveFallbackForPointTarget(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	resolved := runtime.RunTool("target.resolve", map[string]any{
		"kind":        "point",
		"query":       map[string]any{"x": 4, "y": 5},
		"guardBounds": map[string]any{"left": 0, "top": 0, "width": 10, "height": 10},
	})
	if resolved["ok"] != true {
		t.Fatalf("target.resolve point failed: %#v", resolved)
	}
	targetID := resolved["data"].(JSONObject)["targetId"].(string)

	click := runtime.RunTool("action.click", map[string]any{"targetId": targetID})
	if click["ok"] != false {
		t.Fatalf("action.click ok = %v, want false", click["ok"])
	}
	clickError := click["error"].(JSONObject)
	if clickError["code"] != "intrusive_fallback_required" || clickError["recoverable"] != true {
		t.Fatalf("unexpected click error: %#v", clickError)
	}
	clickEvidence := click["evidence"].(JSONObject)
	if clickEvidence["pointerMoved"] != false {
		t.Fatalf("click pointerMoved = %v, want false", clickEvidence["pointerMoved"])
	}

	scroll := runtime.RunTool("action.scroll", map[string]any{"targetId": targetID, "direction": "down"})
	if scroll["ok"] != false {
		t.Fatalf("action.scroll ok = %v, want false", scroll["ok"])
	}
	scrollError := scroll["error"].(JSONObject)
	if scrollError["code"] != "intrusive_fallback_required" || scrollError["recoverable"] != true {
		t.Fatalf("unexpected scroll error: %#v", scrollError)
	}
	scrollEvidence := scroll["evidence"].(JSONObject)
	if scrollEvidence["pointerMoved"] != false || scrollEvidence["direction"] != "down" {
		t.Fatalf("unexpected scroll evidence: %#v", scrollEvidence)
	}
}

func TestAutomationStepDryRunPlansWithoutExecuting(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	args := map[string]any{
		"dryRun": true,
		"resolve": map[string]any{
			"kind":        "point",
			"query":       map[string]any{"x": 4, "y": 5},
			"guardBounds": map[string]any{"left": 0, "top": 0, "width": 10, "height": 10},
		},
		"action": map[string]any{"type": "click"},
		"verify": map[string]any{"preview": true},
		"budget": map[string]any{"maxSteps": 3, "maxScreenshots": 0},
	}
	result := runtime.RunTool("automation.step", args)
	if result["ok"] != true {
		t.Fatalf("automation.step dryRun failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	if data["dryRun"] != true {
		t.Fatalf("dryRun = %v, want true", data["dryRun"])
	}
	if data["planAccepted"] != true {
		t.Fatalf("planAccepted = %v, want true", data["planAccepted"])
	}
	if data["stepsRun"] != nil {
		t.Fatalf("automation.step should not expose workflow stepsRun: %#v", data["stepsRun"])
	}
	if data["plannedSteps"] != 3 {
		t.Fatalf("plannedSteps = %v, want 3", data["plannedSteps"])
	}
	recovery := data["recoverySummary"].(JSONObject)
	if recovery["action"] != "submit-plan" {
		t.Fatalf("recovery action = %v, want submit-plan", recovery["action"])
	}
	if recovery["nextInputPath"] != "expectedPlanId" {
		t.Fatalf("nextInputPath = %v, want expectedPlanId", recovery["nextInputPath"])
	}
	if recovery["nextInputValue"] != data["planId"] {
		t.Fatalf("nextInputValue = %v, want planId %v", recovery["nextInputValue"], data["planId"])
	}
	execution := data["executionSummary"].(JSONObject)
	if execution["state"] != "dry-run" || execution["stepsRun"] != 0 {
		t.Fatalf("unexpected execution summary: %#v", execution)
	}

	repeated := runtime.RunTool("automation.step", args)
	repeatedData := repeated["data"].(JSONObject)
	if repeatedData["planId"] != data["planId"] {
		t.Fatalf("planId should be stable: %v != %v", repeatedData["planId"], data["planId"])
	}
}

func TestAutomationStepExecutesObserveOnlyPreview(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	args := map[string]any{
		"dryRun": true,
		"resolve": map[string]any{
			"kind":   "window-region",
			"bounds": map[string]any{"left": 1, "top": 2, "width": 30, "height": 40},
		},
		"action": map[string]any{"type": "preview"},
		"budget": map[string]any{"maxSteps": 2, "maxScreenshots": 0},
	}
	dryRun := runtime.RunTool("automation.step", args)
	if dryRun["ok"] != true {
		t.Fatalf("automation.step preview dryRun failed: %#v", dryRun)
	}
	dryRunData := dryRun["data"].(JSONObject)
	planID := dryRunData["planId"].(string)

	executeArgs := map[string]any{
		"dryRun":         false,
		"expectedPlanId": planID,
		"resolve": map[string]any{
			"kind":   "window-region",
			"bounds": map[string]any{"left": 1, "top": 2, "width": 30, "height": 40},
		},
		"action": map[string]any{"type": "preview"},
		"budget": map[string]any{"maxSteps": 2, "maxScreenshots": 0},
	}
	result := runtime.RunTool("automation.step", executeArgs)
	if result["ok"] != true {
		t.Fatalf("automation.step preview execution failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	if data["dryRun"] != false || data["planAccepted"] != true {
		t.Fatalf("unexpected execution data: %#v", data)
	}
	if data["stepsRun"] != 2 {
		t.Fatalf("stepsRun = %v, want 2", data["stepsRun"])
	}
	if data["auditRequired"] != false {
		t.Fatalf("auditRequired = %v, want false", data["auditRequired"])
	}
	actionResult := data["actionResult"].(JSONObject)
	if stringValue(actionResult["targetId"], "") == "" {
		t.Fatalf("actionResult targetId missing: %#v", actionResult)
	}
	execution := data["executionSummary"].(JSONObject)
	if execution["state"] != "completed" || execution["stepsRun"] != 2 {
		t.Fatalf("unexpected execution summary: %#v", execution)
	}
	stepSummary := data["stepSummary"].(JSONObject)
	if stepSummary["runCount"] != 2 || stepSummary["failedCount"] != 0 {
		t.Fatalf("unexpected step summary: %#v", stepSummary)
	}
	stepResults := data["stepResults"].([]JSONObject)
	if len(stepResults) != 2 || stepResults[0]["ok"] != true || stepResults[1]["ok"] != true {
		t.Fatalf("unexpected step results: %#v", stepResults)
	}
}

func TestAutomationStepExecutesPreviewExpectedVerification(t *testing.T) {
	runtimeDir := t.TempDir()
	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_RUNTIME_DIR": runtimeDir})
	args := map[string]any{
		"dryRun": true,
		"resolve": map[string]any{
			"kind":   "window-region",
			"bounds": map[string]any{"left": 1, "top": 2, "width": 30, "height": 40},
		},
		"action": map[string]any{"type": "preview"},
		"verify": map[string]any{"expected": map[string]any{
			"route":                  "window-region",
			"actionType":             "preview",
			"actionProvider":         "resolver",
			"previewCaptureReliable": false,
			"actionEligible":         false,
			"minConfidence":          1,
			"maxStalenessMs":         0,
		}},
		"budget":         map[string]any{"maxSteps": 3, "maxScreenshots": 0},
		"idempotencyKey": "preview-verify-unit",
	}
	dryRun := runtime.RunTool("automation.step", args)
	if dryRun["ok"] != true {
		t.Fatalf("automation.step expected verification dryRun failed: %#v", dryRun)
	}
	planID := dryRun["data"].(JSONObject)["planId"].(string)
	executeArgs := cloneObject(objectValue(args))
	executeArgs["dryRun"] = false
	executeArgs["expectedPlanId"] = planID

	result := runtime.RunTool("automation.step", executeArgs)
	if result["ok"] != true {
		t.Fatalf("automation.step expected verification execution failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	if data["verificationStatus"] != "passed" || data["verificationCheckCount"] != 7 || data["verificationFailedCount"] != 0 {
		t.Fatalf("unexpected verification fields: %#v", data)
	}
	if data["auditRequired"] != true || stringValue(data["auditId"], "") == "" {
		t.Fatalf("expected verification should write audit: %#v", data)
	}
	stepResults := data["stepResults"].([]JSONObject)
	if len(stepResults) != 3 || stepResults[2]["tool"] != "automation.verify" || stepResults[2]["ok"] != true {
		t.Fatalf("unexpected step results: %#v", stepResults)
	}
	execution := data["executionSummary"].(JSONObject)
	if execution["state"] != "completed" || execution["stepsRun"] != 3 || execution["lastStep"] != "automation.verify" {
		t.Fatalf("unexpected execution summary: %#v", execution)
	}

	replay := runtime.RunTool("automation.step", executeArgs)
	if replay["ok"] != true {
		t.Fatalf("automation.step replay failed: %#v", replay)
	}
	replayData := replay["data"].(JSONObject)
	replayExecution := replayData["executionSummary"].(JSONObject)
	replayRecovery := replayData["recoverySummary"].(JSONObject)
	if replayData["replay"] != true || replayExecution["state"] != "replay" || replayRecovery["recoveryState"] != "use-replay" {
		t.Fatalf("unexpected replay data: %#v", replayData)
	}
}

func TestAutomationStepExecutesPreviewScreenshotVerification(t *testing.T) {
	originalHostRunner := hostCommandRunner
	originalScreenshotCapture := nativeScreenshotCaptureProvider
	t.Cleanup(func() {
		hostCommandRunner = originalHostRunner
		nativeScreenshotCaptureProvider = originalScreenshotCapture
	})
	hostCommandRunner = func(_ RuntimeEnv, command string, _ ...string) (JSONObject, error) {
		t.Fatalf("screenshot verification must not call host command route: %s", command)
		return nil, nil
	}
	nativeScreenshotCaptureProvider = func(windowHandleHash string, outputPath string) (JSONObject, error) {
		if outputPath == "" || windowHandleHash != "unit-window-hash" {
			t.Fatalf("unexpected screenshot provider args: hash=%q output=%q", windowHandleHash, outputPath)
		}
		if err := os.WriteFile(outputPath, []byte("unit-png"), 0o644); err != nil {
			t.Fatalf("write screenshot artifact: %v", err)
		}
		return JSONObject{
			"provider":         "windows-go",
			"mode":             "go-win32",
			"captureMethod":    "unit-capture",
			"captureReliable":  true,
			"fallbackRequired": false,
			"windowState":      "visible",
			"windowHandleHash": windowHandleHash,
			"left":             1,
			"top":              2,
			"width":            30,
			"height":           40,
		}, nil
	}

	runtimeDir := t.TempDir()
	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_RUNTIME_DIR": runtimeDir})
	result := runtime.RunTool("automation.step", map[string]any{
		"dryRun": false,
		"resolve": map[string]any{
			"kind":             "window-region",
			"windowHandleHash": "unit-window-hash",
			"bounds":           map[string]any{"left": 1, "top": 2, "width": 30, "height": 40},
		},
		"action": map[string]any{"type": "preview"},
		"verify": map[string]any{
			"screenshot": true,
			"expected": map[string]any{
				"screenshotCaptureReliable": true,
				"actionType":                "preview",
			},
		},
		"budget": map[string]any{"maxSteps": 4, "maxScreenshots": 1},
		"reason": "unit screenshot verification",
	})
	if result["ok"] != true {
		t.Fatalf("automation.step screenshot verification failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	if data["verificationStatus"] != "passed" || data["verificationCheckCount"] != 2 || data["verificationFailedCount"] != 0 {
		t.Fatalf("unexpected verification fields: %#v", data)
	}
	if data["auditRequired"] != true || stringValue(data["auditId"], "") == "" {
		t.Fatalf("expected screenshot verification audit: %#v", data)
	}
	verification := data["verification"].(JSONObject)
	screenshot := verification["screenshot"].(JSONObject)
	if screenshot["captureReliable"] != true || stringValue(screenshot["artifactRef"], "") == "" {
		t.Fatalf("unexpected screenshot verification payload: %#v", screenshot)
	}
	stepResults := data["stepResults"].([]JSONObject)
	if len(stepResults) != 4 || stepResults[2]["tool"] != "screenshot.capture" || stepResults[3]["tool"] != "automation.verify" {
		t.Fatalf("unexpected step results: %#v", stepResults)
	}
	execution := data["executionSummary"].(JSONObject)
	if execution["state"] != "completed" || execution["stepsRun"] != 4 || execution["lastStep"] != "automation.verify" {
		t.Fatalf("unexpected execution summary: %#v", execution)
	}
}

func TestAutomationStepScreenshotThrottleRecovery(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_RUNTIME_DIR": t.TempDir()})
	runtime.lastScreenshotAt = NowMS() - 250

	result := runtime.RunTool("automation.step", map[string]any{
		"dryRun": false,
		"resolve": map[string]any{
			"kind":             "window-region",
			"windowHandleHash": "unit-window-hash",
			"bounds":           map[string]any{"left": 1, "top": 2, "width": 30, "height": 40},
		},
		"action": map[string]any{"type": "preview"},
		"verify": map[string]any{
			"screenshot": true,
		},
		"budget": map[string]any{"maxSteps": 3, "maxScreenshots": 1},
		"reason": "unit screenshot throttle",
	})
	if result["ok"] != false {
		t.Fatalf("automation.step screenshot throttle should fail: %#v", result)
	}
	errorObject := result["error"].(JSONObject)
	if errorObject["code"] != "budget_exceeded" {
		t.Fatalf("error code = %v, want budget_exceeded", errorObject["code"])
	}
	evidence := result["evidence"].(JSONObject)
	recovery := evidence["recoverySummary"].(JSONObject)
	if recovery["action"] != "wait-and-retry" || recovery["recoveryState"] != "wait-for-screenshot-throttle" || recovery["nextRetryClass"] != "wait" {
		t.Fatalf("unexpected recovery summary: %#v", recovery)
	}
	if retryDelay, ok := recovery["retryDelayMs"].(int64); !ok || retryDelay <= 0 || retryDelay > screenshotMinIntervalMS {
		t.Fatalf("unexpected retry delay: %#v", recovery["retryDelayMs"])
	}
	if recovery["retryBudgetHint"] != "screenshot.throttle" {
		t.Fatalf("unexpected retry budget hint: %#v", recovery)
	}
	stepResults := evidence["stepResults"].([]JSONObject)
	if len(stepResults) != 3 || stepResults[2]["tool"] != "screenshot.capture" || stepResults[2]["ok"] != false {
		t.Fatalf("unexpected step results: %#v", stepResults)
	}
}

func TestAutomationStepPreviewVerificationFailureDoesNotBindIdempotencyKey(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	failedArgs := map[string]any{
		"dryRun": false,
		"resolve": map[string]any{
			"kind":   "window-region",
			"bounds": map[string]any{"left": 1, "top": 2, "width": 30, "height": 40},
		},
		"action": map[string]any{"type": "preview"},
		"verify": map[string]any{"expected": map[string]any{
			"route":                  "uia",
			"minConfidence":          2,
			"previewCaptureReliable": true,
		}},
		"budget":         map[string]any{"maxSteps": 3, "maxScreenshots": 0},
		"idempotencyKey": "preview-verify-failure-unit",
	}
	failed := runtime.RunTool("automation.step", failedArgs)
	if failed["ok"] != false {
		t.Fatalf("automation.step verification should fail: %#v", failed)
	}
	errorObject := failed["error"].(JSONObject)
	if errorObject["code"] != "verification_failed" {
		t.Fatalf("error code = %v, want verification_failed", errorObject["code"])
	}
	evidence := failed["evidence"].(JSONObject)
	if evidence["verificationStatus"] != "failed" || evidence["verificationFailedCount"] != 3 {
		t.Fatalf("unexpected failure evidence: %#v", evidence)
	}
	recovery := evidence["recoverySummary"].(JSONObject)
	if recovery["action"] != "refine-verification" || recovery["recoveryState"] != "refine-verification" || recovery["nextInputPath"] != "verify.expected" {
		t.Fatalf("unexpected recovery summary: %#v", recovery)
	}

	fixedArgs := cloneObject(objectValue(failedArgs))
	fixedArgs["verify"] = map[string]any{"expected": map[string]any{
		"route":                  "window-region",
		"minConfidence":          1,
		"previewCaptureReliable": false,
	}}
	fixed := runtime.RunTool("automation.step", fixedArgs)
	if fixed["ok"] != true {
		t.Fatalf("fixed verification should not hit idempotency conflict after failed run: %#v", fixed)
	}
}

func TestAutomationVerificationFailureCountIncludesCappedNames(t *testing.T) {
	evaluation := evaluateAutomationVerification(JSONObject{
		"route":                     "uia",
		"actionEligible":            true,
		"minConfidence":             2,
		"maxStalenessMs":            0,
		"previewCaptureReliable":    true,
		"screenshotCaptureReliable": true,
		"actionType":                "click",
		"actionProvider":            "windows-host",
		"pointerMoved":              true,
		"pointerClicked":            true,
		"foregroundChanged":         true,
		"valueLength":               8,
	}, JSONObject{
		"route":          "window-region",
		"actionEligible": false,
		"confidence":     1,
		"stalenessMs":    5,
	}, JSONObject{}, "preview", JSONObject{
		"type":            "preview",
		"provider":        "resolver",
		"captureReliable": false,
	})

	if evaluation["checkCount"] != 12 || evaluation["failedCount"] != 12 {
		t.Fatalf("unexpected verification counts: %#v", evaluation)
	}
	failedNames := evaluation["failedCheckNames"].([]string)
	if len(failedNames) != 8 || failedNames[0] != "route" || failedNames[7] != "actionProvider" {
		t.Fatalf("unexpected capped failed names: %#v", failedNames)
	}
}

func TestAutomationStepBlocksIneligibleActionBeforeExecution(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_RUNTIME_DIR": t.TempDir()})
	args := map[string]any{
		"dryRun": false,
		"resolve": map[string]any{
			"kind":        "point",
			"query":       map[string]any{"x": 4, "y": 5},
			"guardBounds": map[string]any{"left": 0, "top": 0, "width": 10, "height": 10},
		},
		"action": map[string]any{"type": "click"},
		"budget": map[string]any{"maxSteps": 2, "maxScreenshots": 0},
	}
	result := runtime.RunTool("automation.step", args)
	if result["ok"] != false {
		t.Fatalf("automation.step click execution ok = %v, want false", result["ok"])
	}
	errorObject := result["error"].(JSONObject)
	if errorObject["code"] != "intrusive_fallback_required" {
		t.Fatalf("error code = %v, want intrusive_fallback_required", errorObject["code"])
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["nativeStatus"] != "semantic-action-executor" || evidence["actionPreflight"] != "actionEligibility" || evidence["actionEligible"] != false {
		t.Fatalf("unexpected action preflight evidence: %#v", evidence)
	}
	stepResults := evidence["stepResults"].([]JSONObject)
	if len(stepResults) != 2 || stepResults[1]["tool"] != "action.click" || stepResults[1]["ok"] != false {
		t.Fatalf("unexpected step results: %#v", stepResults)
	}
	recovery := evidence["recoverySummary"].(JSONObject)
	if recovery["action"] != "refine-target" || recovery["failedStep"] != "action.click" {
		t.Fatalf("unexpected recovery summary: %#v", recovery)
	}
}

func TestAutomationStepExecutesUiaClickActionAndVerification(t *testing.T) {
	originalHostRunner := hostCommandRunner
	originalUiaFind := nativeUiaFindProvider
	originalUiaInvoke := nativeUiaInvokeProvider
	t.Cleanup(func() {
		hostCommandRunner = originalHostRunner
		nativeUiaFindProvider = originalUiaFind
		nativeUiaInvokeProvider = originalUiaInvoke
	})
	nativeUiaFindProvider = func(query JSONObject, _ int) (JSONObject, error) {
		if query["automationId"] != "saveButton" || query["windowHandleHash"] != "unit-window" {
			t.Fatalf("unexpected uia query: %#v", query)
		}
		return JSONObject{
			"provider": "windows-go",
			"mode":     "go-win32",
			"target": JSONObject{
				"targetId":          "uia:unit-runtime",
				"name":              "Save",
				"automationId":      "saveButton",
				"controlType":       "Button",
				"className":         "Button",
				"runtimeIdHash":     "unit-runtime",
				"windowHandleHash":  "unit-window",
				"targetScope":       "window",
				"bounds":            JSONObject{"left": 1, "top": 2, "width": 30, "height": 20},
				"isEnabled":         true,
				"isOffscreen":       false,
				"supportedPatterns": []string{"Invoke"},
			},
		}, nil
	}
	nativeUiaInvokeProvider = func(target JSONObject, _ int) (JSONObject, error) {
		query := objectValue(target["query"])
		if query["automationId"] != "saveButton" || query["controlType"] != "Button" || query["windowHandleHash"] != "unit-window" {
			t.Fatalf("unexpected native uia invoke target: %#v", target)
		}
		return JSONObject{
			"provider":          "windows-go",
			"mode":              "go-win32",
			"pattern":           "InvokePattern",
			"pointerMoved":      false,
			"foregroundChanged": false,
		}, nil
	}
	hostCommandRunner = func(_ RuntimeEnv, command string, _ ...string) (JSONObject, error) {
		t.Fatalf("automation.step uia click must not call host command route: %s", command)
		return nil, nil
	}

	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_RUNTIME_DIR": t.TempDir()})
	args := map[string]any{
		"dryRun": false,
		"resolve": map[string]any{
			"kind": "uia",
			"query": map[string]any{
				"automationId":     "saveButton",
				"controlType":      "Button",
				"windowHandleHash": "unit-window",
			},
		},
		"action": map[string]any{"type": "click", "timeoutMs": 900},
		"verify": map[string]any{
			"preview": true,
			"expected": map[string]any{
				"route":                  "uia",
				"actionEligible":         true,
				"actionType":             "click",
				"actionProvider":         "action-router",
				"pointerMoved":           false,
				"foregroundChanged":      false,
				"previewCaptureReliable": true,
			},
		},
		"budget":         map[string]any{"maxSteps": 4, "maxScreenshots": 0},
		"idempotencyKey": "uia-click-action-unit",
	}
	result := runtime.RunTool("automation.step", args)
	if result["ok"] != true {
		t.Fatalf("automation.step uia click failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	if data["stepsRun"] != 4 || data["verificationStatus"] != "passed" || data["auditRequired"] != true || stringValue(data["auditId"], "") == "" {
		t.Fatalf("unexpected execution data: %#v", data)
	}
	actionResult := data["actionResult"].(JSONObject)
	if actionResult["type"] != "click" || actionResult["provider"] != "action-router" || actionResult["route"] != "uia" || actionResult["pointerMoved"] != false {
		t.Fatalf("unexpected action result: %#v", actionResult)
	}
	stepResults := data["stepResults"].([]JSONObject)
	if len(stepResults) != 4 || stepResults[1]["tool"] != "action.click" || stepResults[2]["tool"] != "target.preview" || stepResults[3]["tool"] != "automation.verify" {
		t.Fatalf("unexpected step results: %#v", stepResults)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["nativeStatus"] != "semantic-action-executor" {
		t.Fatalf("nativeStatus = %v, want semantic-action-executor", evidence["nativeStatus"])
	}

	replay := runtime.RunTool("automation.step", args)
	if replay["ok"] != true {
		t.Fatalf("automation.step action replay failed: %#v", replay)
	}
	replayData := replay["data"].(JSONObject)
	if replayData["replay"] != true {
		t.Fatalf("expected replay data: %#v", replayData)
	}
}

func TestAutomationStepExecutesUiaSetValueWithoutRawValueEvidence(t *testing.T) {
	originalHostRunner := hostCommandRunner
	originalUiaFind := nativeUiaFindProvider
	originalUiaSetValue := nativeUiaSetValueProvider
	t.Cleanup(func() {
		hostCommandRunner = originalHostRunner
		nativeUiaFindProvider = originalUiaFind
		nativeUiaSetValueProvider = originalUiaSetValue
	})
	nativeUiaFindProvider = func(query JSONObject, _ int) (JSONObject, error) {
		if query["automationId"] != "inputBox" || query["windowHandleHash"] != "unit-window" {
			t.Fatalf("unexpected uia query: %#v", query)
		}
		return JSONObject{
			"provider": "windows-go",
			"mode":     "go-win32",
			"target": JSONObject{
				"targetId":          "uia:input-runtime",
				"name":              "Input",
				"automationId":      "inputBox",
				"controlType":       "Edit",
				"runtimeIdHash":     "input-runtime",
				"windowHandleHash":  "unit-window",
				"bounds":            JSONObject{"left": 1, "top": 2, "width": 90, "height": 20},
				"isEnabled":         true,
				"isOffscreen":       false,
				"supportedPatterns": []string{"Invoke", "Value"},
			},
		}, nil
	}
	nativeUiaSetValueProvider = func(target JSONObject, value string, _ int) (JSONObject, error) {
		query := objectValue(target["query"])
		if query["automationId"] != "inputBox" || query["controlType"] != "Edit" || query["windowHandleHash"] != "unit-window" {
			t.Fatalf("unexpected native uia setValue target: %#v", target)
		}
		if value != "alpha" {
			t.Fatalf("unexpected native uia setValue value: %s", value)
		}
		return JSONObject{
			"provider":          "windows-go",
			"mode":              "go-win32",
			"pattern":           "ValuePattern",
			"valueLength":       5,
			"pointerMoved":      false,
			"foregroundChanged": false,
		}, nil
	}
	hostCommandRunner = func(_ RuntimeEnv, command string, _ ...string) (JSONObject, error) {
		t.Fatalf("automation.step uia setValue must not call host command route: %s", command)
		return nil, nil
	}

	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_PROFILE":     "dev-auto",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR": t.TempDir(),
	})
	result := runtime.RunTool("automation.step", map[string]any{
		"dryRun": false,
		"resolve": map[string]any{
			"kind": "uia",
			"query": map[string]any{
				"automationId":     "inputBox",
				"controlType":      "Edit",
				"windowHandleHash": "unit-window",
			},
		},
		"action": map[string]any{"type": "setValue", "value": "alpha"},
		"verify": map[string]any{"expected": map[string]any{
			"route":             "uia",
			"actionType":        "setValue",
			"actionProvider":    "action-router",
			"valueLength":       5,
			"pointerMoved":      false,
			"foregroundChanged": false,
		}},
		"budget": map[string]any{"maxSteps": 3, "maxScreenshots": 0},
	})
	if result["ok"] != true {
		t.Fatalf("automation.step uia setValue failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	actionResult := data["actionResult"].(JSONObject)
	if actionResult["valueLength"] != 5 || actionResult["provider"] != "action-router" {
		t.Fatalf("unexpected action result: %#v", actionResult)
	}
	if _, ok := actionResult["value"]; ok {
		t.Fatalf("actionResult must not include raw value: %#v", actionResult)
	}
	evidence := result["evidence"].(JSONObject)
	if _, ok := evidence["value"]; ok {
		t.Fatalf("evidence must not include raw value: %#v", evidence)
	}
}

func TestAutomationStepExecutesUiaSelectWithoutRawValueEvidence(t *testing.T) {
	originalHostRunner := hostCommandRunner
	originalUiaFind := nativeUiaFindProvider
	originalUiaSelect := nativeUiaSelectProvider
	t.Cleanup(func() {
		hostCommandRunner = originalHostRunner
		nativeUiaFindProvider = originalUiaFind
		nativeUiaSelectProvider = originalUiaSelect
	})
	nativeUiaFindProvider = func(query JSONObject, _ int) (JSONObject, error) {
		if query["automationId"] != "optionList" || query["windowHandleHash"] != "unit-window" {
			t.Fatalf("unexpected uia query: %#v", query)
		}
		return JSONObject{
			"provider": "windows-go",
			"mode":     "go-win32",
			"target": JSONObject{
				"targetId":          "uia:select-runtime",
				"name":              "Options",
				"automationId":      "optionList",
				"controlType":       "List",
				"runtimeIdHash":     "select-runtime",
				"windowHandleHash":  "unit-window",
				"bounds":            JSONObject{"left": 1, "top": 2, "width": 90, "height": 60},
				"isEnabled":         true,
				"isOffscreen":       false,
				"supportedPatterns": []string{"SelectionItem"},
			},
		}, nil
	}
	nativeUiaSelectProvider = func(target JSONObject, value string, _ int) (JSONObject, error) {
		query := objectValue(target["query"])
		if query["automationId"] != "optionList" || query["controlType"] != "List" || query["windowHandleHash"] != "unit-window" {
			t.Fatalf("unexpected native uia select target: %#v", target)
		}
		if value != "beta" {
			t.Fatalf("unexpected native uia select value: %s", value)
		}
		return JSONObject{
			"provider":          "windows-go",
			"mode":              "go-win32",
			"pattern":           "SelectionItemPattern",
			"valueLength":       4,
			"pointerMoved":      false,
			"foregroundChanged": false,
		}, nil
	}
	hostCommandRunner = func(_ RuntimeEnv, command string, _ ...string) (JSONObject, error) {
		t.Fatalf("automation.step uia select must not call host command route: %s", command)
		return nil, nil
	}

	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_PROFILE":     "dev-auto",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR": t.TempDir(),
	})
	result := runtime.RunTool("automation.step", map[string]any{
		"dryRun": false,
		"resolve": map[string]any{
			"kind": "uia",
			"query": map[string]any{
				"automationId":     "optionList",
				"controlType":      "List",
				"windowHandleHash": "unit-window",
			},
		},
		"action": map[string]any{"type": "select", "value": "beta"},
		"verify": map[string]any{"expected": map[string]any{
			"route":             "uia",
			"actionType":        "select",
			"actionProvider":    "action-router",
			"valueLength":       4,
			"pointerMoved":      false,
			"foregroundChanged": false,
		}},
		"budget": map[string]any{"maxSteps": 3, "maxScreenshots": 0},
	})
	if result["ok"] != true {
		t.Fatalf("automation.step uia select failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	actionResult := data["actionResult"].(JSONObject)
	if actionResult["valueLength"] != 4 || actionResult["provider"] != "action-router" {
		t.Fatalf("unexpected action result: %#v", actionResult)
	}
	if _, ok := actionResult["value"]; ok {
		t.Fatalf("actionResult must not include raw value: %#v", actionResult)
	}
	evidence := result["evidence"].(JSONObject)
	if _, ok := evidence["value"]; ok {
		t.Fatalf("evidence must not include raw value: %#v", evidence)
	}
}

func TestWorkflowRunDryRunPlansWhenEnabled(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW": "1"})
	args := map[string]any{
		"dryRun": true,
		"steps": []any{
			map[string]any{"tool": "health", "arguments": map[string]any{}},
			map[string]any{"tool": "capabilities.list", "arguments": map[string]any{"includeHidden": true}},
		},
	}
	result := runtime.RunTool("workflow.run", args)
	if result["ok"] != false {
		t.Fatalf("workflow.run dryRun without acknowledgement should fail: %#v", result)
	}
	errorObject := result["error"].(JSONObject)
	if errorObject["code"] != "intrusive_ack_required" {
		t.Fatalf("error code = %v, want intrusive_ack_required", errorObject["code"])
	}
	evidence := result["evidence"].(JSONObject)
	recovery := evidence["recoverySummary"].(JSONObject)
	if evidence["nativeStatus"] != "system-intrusive-action-gated" || evidence["provider"] != "workflow" || recovery["nextInputPath"] != "acknowledgeIntrusive" {
		t.Fatalf("unexpected workflow preflight evidence: %#v", evidence)
	}
	args["acknowledgeIntrusive"] = true
	args["reason"] = "unit workflow dry-run"
	result = runtime.RunTool("workflow.run", args)
	if result["ok"] != true {
		t.Fatalf("workflow.run dryRun failed after acknowledgement: %#v", result)
	}
	data := result["data"].(JSONObject)
	if data["dryRun"] != true {
		t.Fatalf("dryRun = %v, want true", data["dryRun"])
	}
	if data["planAccepted"] != true {
		t.Fatalf("planAccepted = %v, want true", data["planAccepted"])
	}
	summary := data["stepSummary"].(JSONObject)
	if summary["plannedCount"] != 2 || summary["runCount"] != 0 {
		t.Fatalf("unexpected step summary: %#v", summary)
	}
	planRecovery := data["recoverySummary"].(JSONObject)
	if planRecovery["action"] != "submit-plan" || planRecovery["nextInputValue"] != data["planId"] {
		t.Fatalf("unexpected recovery summary: %#v", planRecovery)
	}
	execution := data["executionSummary"].(JSONObject)
	if execution["state"] != "dry-run" || execution["stepsRun"] != 0 {
		t.Fatalf("unexpected execution summary: %#v", execution)
	}
}

func TestWorkflowRunEnforcesExpectedPlanIDBeforeExecutingSteps(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW": "1"})
	args := map[string]any{
		"dryRun":               true,
		"acknowledgeIntrusive": true,
		"reason":               "unit workflow expected plan",
		"steps": []any{
			map[string]any{"tool": "health", "arguments": map[string]any{}},
		},
	}
	plan := runtime.RunTool("workflow.run", args)
	if plan["ok"] != true {
		t.Fatalf("workflow.run dryRun failed: %#v", plan)
	}
	planID := stringValue(plan["data"].(JSONObject)["planId"], "")
	if planID == "" {
		t.Fatalf("dryRun did not return planId: %#v", plan)
	}

	executeArgs := cloneObject(objectValue(args))
	executeArgs["dryRun"] = false
	executeArgs["expectedPlanId"] = "stale-plan"
	result := runtime.RunTool("workflow.run", executeArgs)
	if result["ok"] != false {
		t.Fatalf("workflow.run should reject stale expectedPlanId: %#v", result)
	}
	errorObject := result["error"].(JSONObject)
	if errorObject["code"] != "validation_failed" {
		t.Fatalf("error code = %v, want validation_failed", errorObject["code"])
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["planAccepted"] != false || evidence["planId"] != planID || evidence["expectedPlanId"] != "stale-plan" {
		t.Fatalf("unexpected expectedPlanId evidence: %#v", evidence)
	}
	recovery := evidence["recoverySummary"].(JSONObject)
	if recovery["nextInputPath"] != "expectedPlanId" || recovery["nextInputValue"] != planID {
		t.Fatalf("unexpected expectedPlanId recovery summary: %#v", recovery)
	}
	diff := evidence["planDiff"].(JSONObject)
	if diff["comparison"] != "expectedPlanId" || diff["responseControlExcluded"] != true {
		t.Fatalf("unexpected expectedPlanId plan diff: %#v", diff)
	}
	execution := evidence["executionSummary"].(JSONObject)
	if execution["state"] != "blocked" || execution["stepsRun"] != 0 {
		t.Fatalf("workflow.run executed despite stale plan: %#v", execution)
	}
}

func TestWorkflowRunIgnoresResponseControlArgsForPlanIdentityAndReplay(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW": "1"})
	baseArgs := map[string]any{
		"dryRun":               true,
		"acknowledgeIntrusive": true,
		"reason":               "unit workflow response control",
		"steps": []any{
			map[string]any{"tool": "health", "arguments": map[string]any{}},
		},
	}
	withResponseControlArgs := map[string]any{
		"dryRun":               true,
		"acknowledgeIntrusive": true,
		"reason":               "unit workflow response control",
		"steps": []any{
			map[string]any{"tool": "health", "arguments": map[string]any{"evidenceLevel": "debug", "maxOutputTokens": 128}},
		},
	}
	base := runtime.RunTool("workflow.run", baseArgs)
	if base["ok"] != true {
		t.Fatalf("base workflow dryRun failed: %#v", base)
	}
	withResponseControl := runtime.RunTool("workflow.run", withResponseControlArgs)
	if withResponseControl["ok"] != true {
		t.Fatalf("response-control workflow dryRun failed: %#v", withResponseControl)
	}
	baseData := base["data"].(JSONObject)
	responseControlData := withResponseControl["data"].(JSONObject)
	if baseData["planId"] != responseControlData["planId"] {
		t.Fatalf("response control args changed workflow plan identity: base=%#v responseControl=%#v", baseData, responseControlData)
	}
	diff := responseControlData["planDiff"].(JSONObject)
	excludedArgs := diff["responseControlArgsExcluded"].([]string)
	if diff["responseControlExcluded"] != true || len(excludedArgs) != 2 || excludedArgs[0] != "evidenceLevel" || excludedArgs[1] != "maxOutputTokens" {
		t.Fatalf("workflow plan diff missing response-control exclusion evidence: %#v", diff)
	}

	executeBaseArgs := map[string]any{
		"dryRun":               false,
		"acknowledgeIntrusive": true,
		"idempotencyKey":       "response-control-replay-unit",
		"reason":               "unit workflow response-control replay",
		"steps": []any{
			map[string]any{"tool": "health", "arguments": map[string]any{}},
		},
	}
	executeResponseControlArgs := map[string]any{
		"dryRun":               false,
		"acknowledgeIntrusive": true,
		"idempotencyKey":       "response-control-replay-unit",
		"reason":               "unit workflow response-control replay",
		"steps": []any{
			map[string]any{"tool": "health", "arguments": map[string]any{"evidenceLevel": "debug", "maxOutputTokens": 128}},
		},
	}
	first := runtime.RunTool("workflow.run", executeBaseArgs)
	if first["ok"] != true {
		t.Fatalf("initial response-control workflow execution failed: %#v", first)
	}
	replay := runtime.RunTool("workflow.run", executeResponseControlArgs)
	if replay["ok"] != true {
		t.Fatalf("response-control workflow replay failed: %#v", replay)
	}
	replayData := replay["data"].(JSONObject)
	if replayData["replay"] != true || replayData["idempotencyKey"] != "response-control-replay-unit" {
		t.Fatalf("response control args should not prevent workflow replay: %#v", replayData)
	}
}

func TestWorkflowRunExecutesSafeSerialStepsAndWritesAudit(t *testing.T) {
	runtimeDir := t.TempDir()
	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW":    "1",
		"WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY": "1",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":        runtimeDir,
	})
	args := map[string]any{
		"acknowledgeIntrusive": true,
		"steps": []any{
			map[string]any{"tool": "health", "arguments": map[string]any{}},
			map[string]any{"tool": "capabilities.list", "arguments": map[string]any{}},
		},
		"reason": "unit test workflow",
	}
	result := runtime.RunTool("workflow.run", args)
	if result["ok"] != true {
		t.Fatalf("workflow.run execution failed: %#v", result)
	}
	data := result["data"].(JSONObject)
	if data["dryRun"] != false || data["stepsRun"] != 2 {
		t.Fatalf("unexpected workflow data: %#v", data)
	}
	stepSummary := data["stepSummary"].(JSONObject)
	if stepSummary["runCount"] != 2 || stepSummary["failedCount"] != 0 {
		t.Fatalf("unexpected step summary: %#v", stepSummary)
	}
	execution := data["executionSummary"].(JSONObject)
	if execution["state"] != "completed" || execution["stepsRun"] != 2 {
		t.Fatalf("unexpected execution summary: %#v", execution)
	}
	evidence := result["evidence"].(JSONObject)
	if stringValue(evidence["auditPath"], "") == "" || stringValue(evidence["auditId"], "") == "" {
		t.Fatalf("missing workflow audit evidence: %#v", evidence)
	}

	query := runtime.RunTool("audit.query", map[string]any{"action": "workflow.run", "outcome": "success"})
	if query["ok"] != true {
		t.Fatalf("audit.query workflow failed: %#v", query)
	}
	queryData := query["data"].(JSONObject)
	if queryData["auditRecordCount"] != 1 {
		t.Fatalf("auditRecordCount = %v, want 1: %#v", queryData["auditRecordCount"], queryData)
	}
	records := queryData["auditRecords"].([]JSONObject)
	if records[0]["auditId"] != evidence["auditId"] || records[0]["stepsRun"] != float64(2) {
		t.Fatalf("unexpected workflow audit record: %#v", records[0])
	}
}

func TestWorkflowRunReplaysCompletedIdempotencyKey(t *testing.T) {
	runtimeDir := t.TempDir()
	originalRunner := argvRunner
	t.Cleanup(func() { argvRunner = originalRunner })
	runCount := 0
	argvRunner = func(input execInput) (JSONObject, error) {
		runCount++
		return JSONObject{
			"argv":        stringSlice(input.argv),
			"cwd":         nil,
			"exitCode":    0,
			"stdout":      "workflow replay\n",
			"stderr":      "",
			"stdoutBytes": len("workflow replay\n"),
			"stderrBytes": 0,
			"timedOut":    false,
			"shell":       false,
		}, nil
	}

	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW":    "1",
		"WINDOWS_CONTROL_MCP_ENABLE_EXEC":        "1",
		"WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY": "1",
		"WINDOWS_CONTROL_MCP_PROFILE":            "dev-auto",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":        runtimeDir,
	})
	args := map[string]any{
		"idempotencyKey":       "idem-workflow-unit",
		"acknowledgeIntrusive": true,
		"steps": []any{
			map[string]any{"tool": "exec.run", "arguments": map[string]any{"argv": []any{"unit", "workflow-replay"}, "reason": "unit workflow step"}},
		},
		"reason": "unit workflow replay",
	}
	first := runtime.RunTool("workflow.run", args)
	if first["ok"] != true {
		t.Fatalf("initial workflow.run failed: %#v", first)
	}
	if runCount != 1 {
		t.Fatalf("runCount after first execution = %d, want 1", runCount)
	}
	firstData := first["data"].(JSONObject)
	firstEvidence := first["evidence"].(JSONObject)
	firstAuditID := stringValue(firstEvidence["auditId"], "")
	if firstAuditID == "" {
		t.Fatalf("missing first workflow audit: %#v", firstEvidence)
	}

	replay := runtime.RunTool("workflow.run", args)
	if replay["ok"] != true {
		t.Fatalf("workflow.run replay failed: %#v", replay)
	}
	if runCount != 1 {
		t.Fatalf("replay re-executed workflow steps, runCount = %d", runCount)
	}
	replayData := replay["data"].(JSONObject)
	replayEvidence := replay["evidence"].(JSONObject)
	if replayData["replay"] != true || replayEvidence["replay"] != true {
		t.Fatalf("missing replay markers: data=%#v evidence=%#v", replayData, replayEvidence)
	}
	if replayEvidence["sourceAuditId"] != firstAuditID {
		t.Fatalf("replayEvidence[\"sourceAuditId\"] != firstAuditID: %#v", replayEvidence)
	}
	if replayData["sourceAuditId"] != firstAuditID || replayEvidence["sourceAuditId"] != firstAuditID {
		t.Fatalf("sourceAuditId mismatch: data=%#v evidence=%#v first=%s", replayData, replayEvidence, firstAuditID)
	}
	if replayData["planId"] != firstData["planId"] || replayData["stepsRun"] != firstData["stepsRun"] {
		t.Fatalf("replay changed stored data: first=%#v replay=%#v", firstData, replayData)
	}
	recovery := replayData["recoverySummary"].(JSONObject)
	if recovery["action"] != "use-replay" || recovery["retryable"] != false {
		t.Fatalf("unexpected replay recovery summary: %#v", recovery)
	}

	query := runtime.RunTool("audit.query", map[string]any{"action": "workflow.run", "outcome": "success"})
	if query["ok"] != true {
		t.Fatalf("audit.query workflow replay failed: %#v", query)
	}
	queryData := query["data"].(JSONObject)
	if queryData["auditRecordCount"] != 1 {
		t.Fatalf("replay should not write a second workflow audit record: %#v", queryData)
	}
}

func TestWorkflowRunAppliesRecoveryPatchesBeforePlanningAndExecution(t *testing.T) {
	runtimeDir := t.TempDir()
	originalRunner := argvRunner
	t.Cleanup(func() { argvRunner = originalRunner })
	var capturedCwd string
	argvRunner = func(input execInput) (JSONObject, error) {
		capturedCwd = stringValue(input.cwd, "")
		argv := stringSlice(input.argv)
		return JSONObject{
			"argv":        argv,
			"cwd":         nullableString(capturedCwd),
			"exitCode":    0,
			"stdout":      strings.Join(argv, " ") + "\n",
			"stderr":      "",
			"stdoutBytes": len(strings.Join(argv, " ") + "\n"),
			"stderrBytes": 0,
			"timedOut":    false,
			"shell":       false,
		}, nil
	}

	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW":    "1",
		"WINDOWS_CONTROL_MCP_ENABLE_EXEC":        "1",
		"WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY": "1",
		"WINDOWS_CONTROL_MCP_PROFILE":            "dev-auto",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":        runtimeDir,
	})
	baseArgs := map[string]any{
		"dryRun":               true,
		"acknowledgeIntrusive": true,
		"steps": []any{
			map[string]any{"tool": "exec.run", "arguments": map[string]any{"argv": []any{"unit", "workflow-patch"}, "cwd": "before", "reason": "unit workflow patch"}},
		},
	}
	base := runtime.RunTool("workflow.run", baseArgs)
	if base["ok"] != true {
		t.Fatalf("base workflow dry-run failed: %#v", base)
	}
	baseData := base["data"].(JSONObject)
	patchedArgs := map[string]any{
		"dryRun":               true,
		"acknowledgeIntrusive": true,
		"steps": []any{
			map[string]any{"tool": "exec.run", "arguments": map[string]any{"argv": []any{"unit", "workflow-patch"}, "cwd": "before", "reason": "unit workflow patch"}},
		},
		"recoveryPatches": []any{
			map[string]any{"path": "steps.0.arguments.cwd", "value": "after"},
		},
		"recoveryPatchSourceAuditId": "audit_source",
	}
	patched := runtime.RunTool("workflow.run", patchedArgs)
	if patched["ok"] != true {
		t.Fatalf("patched workflow dry-run failed: %#v", patched)
	}
	patchedData := patched["data"].(JSONObject)
	if patchedData["planId"] == baseData["planId"] {
		t.Fatalf("recovery patch should affect plan identity: base=%v patched=%v", baseData["planId"], patchedData["planId"])
	}
	if patchedData["recoveryPatchState"] != "complete" || patchedData["recoveryPatchComplete"] != true || patchedData["recoveryPatchSourceAuditId"] != "audit_source" {
		t.Fatalf("unexpected recovery patch data: %#v", patchedData)
	}
	paths := patchedData["recoveryPatchPaths"].([]string)
	if len(paths) != 1 || paths[0] != "steps.0.arguments.cwd" {
		t.Fatalf("unexpected recovery patch paths: %#v", paths)
	}
	planSummary := patchedData["planSummary"].(JSONObject)
	if planSummary["recoveryPatchComplete"] != true {
		t.Fatalf("planSummary missing patch evidence: %#v", planSummary)
	}

	executedArgs := map[string]any{
		"dryRun":               false,
		"acknowledgeIntrusive": true,
		"steps": []any{
			map[string]any{"tool": "exec.run", "arguments": map[string]any{"argv": []any{"unit", "workflow-patch"}, "cwd": "before", "reason": "unit workflow patch"}},
		},
		"recoveryPatches": []any{
			map[string]any{"path": "steps.0.arguments.cwd", "value": "after"},
		},
		"recoveryPatchSourceAuditId": "audit_source",
		"expectedPlanId":             patchedData["planId"],
	}
	executed := runtime.RunTool("workflow.run", executedArgs)
	if executed["ok"] != true {
		t.Fatalf("patched workflow execution failed: %#v", executed)
	}
	if capturedCwd != "after" {
		t.Fatalf("recovery patch was not applied to execution cwd: %q", capturedCwd)
	}
	query := runtime.RunTool("audit.query", map[string]any{"action": "workflow.run", "recoveryPatchSourceAuditId": "audit_source"})
	if query["ok"] != true {
		t.Fatalf("audit.query patched workflow failed: %#v", query)
	}
	queryData := query["data"].(JSONObject)
	if queryData["auditRecordCount"] != 1 {
		t.Fatalf("patched workflow audit missing recovery source: %#v", queryData)
	}
}

func TestWorkflowRunRejectsInvalidRecoveryPatches(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW": "1"})
	result := runtime.RunTool("workflow.run", map[string]any{
		"dryRun":               true,
		"acknowledgeIntrusive": true,
		"reason":               "unit invalid recovery patch",
		"steps": []any{
			map[string]any{"tool": "health", "arguments": map[string]any{}},
		},
		"recoveryPatches": []any{
			map[string]any{"path": "steps.0.arguments.env.SECRET", "value": "blocked"},
		},
	})
	if result["ok"] != false {
		t.Fatalf("invalid recovery patch should fail: %#v", result)
	}
	errorObject := result["error"].(JSONObject)
	if errorObject["code"] != "validation_failed" {
		t.Fatalf("error code = %v, want validation_failed", errorObject["code"])
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["recoveryPatchState"] != "rejected" || evidence["recoveryPatchRejectedReason"] != "unsupportedRecoveryPatchInputPath" {
		t.Fatalf("unexpected recovery patch evidence: %#v", evidence)
	}
	recovery := evidence["recoverySummary"].(JSONObject)
	if recovery["nextInputPath"] != "recoveryPatches" || recovery["failedStep"] != "recoveryPatches" {
		t.Fatalf("unexpected recovery summary: %#v", recovery)
	}
}

func TestWorkflowRunExposesPartialRecoveryPatchStateWhenLaterPatchRejected(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{"WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW": "1"})
	result := runtime.RunTool("workflow.run", map[string]any{
		"dryRun":               true,
		"acknowledgeIntrusive": true,
		"reason":               "unit partial recovery patch",
		"steps": []any{
			map[string]any{"tool": "health", "arguments": map[string]any{}},
		},
		"recoveryPatches": []any{
			map[string]any{"path": "steps.0.arguments.reason", "value": "patched"},
			map[string]any{"path": "steps.0.arguments.env.SECRET", "value": "blocked"},
		},
	})
	if result["ok"] != false {
		t.Fatalf("partial invalid recovery patch should fail: %#v", result)
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["recoveryPatchState"] != "partial" || evidence["recoveryPatchAppliedCount"] != 1 || evidence["recoveryPatchRejectedReason"] != "unsupportedRecoveryPatchInputPath" {
		t.Fatalf("unexpected partial recovery patch evidence: %#v", evidence)
	}
	paths := evidence["recoveryPatchPaths"].([]string)
	if len(paths) != 1 || paths[0] != "steps.0.arguments.reason" {
		t.Fatalf("unexpected partial recovery patch paths: %#v", paths)
	}
}

func TestWorkflowRunLiftsInnerRecoveryHintsFromFailedStep(t *testing.T) {
	runtimeDir := t.TempDir()
	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW": "1",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":     runtimeDir,
	})
	result := runtime.RunTool("workflow.run", map[string]any{
		"acknowledgeIntrusive": true,
		"steps": []any{
			map[string]any{
				"tool": "automation.step",
				"arguments": map[string]any{
					"dryRun":         false,
					"expectedPlanId": "stale-plan",
					"resolve":        map[string]any{"kind": "point", "query": map[string]any{"x": 5, "y": 5}, "guardBounds": map[string]any{"left": 0, "top": 0, "width": 20, "height": 20}},
				},
			},
		},
		"reason": "unit inner recovery",
	})
	if result["ok"] != false {
		t.Fatalf("workflow.run should fail on inner automation.step: %#v", result)
	}
	evidence := result["evidence"].(JSONObject)
	recovery := evidence["recoverySummary"].(JSONObject)
	if recovery["action"] != "inspect-step-results" || recovery["innerRecoveryAction"] != "refresh-plan" {
		t.Fatalf("unexpected lifted recovery summary: %#v", recovery)
	}
	if recovery["innerRecoveryWorkflowInputPatchReady"] != true {
		t.Fatalf("expected workflow input patch hint: %#v", recovery)
	}
	patches := recovery["innerRecoveryWorkflowInputPatches"].([]JSONObject)
	if len(patches) != 1 {
		t.Fatalf("innerRecoveryWorkflowInputPatches = %#v, want one", patches)
	}
	patch := patches[0]
	if patch["path"] != "steps.0.arguments.expectedPlanId" || patch["value"] == nil || patch["sourceInputPath"] != "expectedPlanId" {
		t.Fatalf("unexpected workflow input patch: %#v", patch)
	}
}

func TestWorkflowRunRejectsIdempotencyKeyBoundToDifferentPlan(t *testing.T) {
	runtimeDir := t.TempDir()
	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW": "1",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":     runtimeDir,
	})
	firstArgs := map[string]any{
		"idempotencyKey":       "idem-conflict-unit",
		"acknowledgeIntrusive": true,
		"reason":               "unit workflow idempotency",
		"steps": []any{
			map[string]any{"tool": "health", "arguments": map[string]any{}},
		},
	}
	first := runtime.RunTool("workflow.run", firstArgs)
	if first["ok"] != true {
		t.Fatalf("initial workflow.run failed: %#v", first)
	}
	changed := runtime.RunTool("workflow.run", map[string]any{
		"idempotencyKey":       "idem-conflict-unit",
		"acknowledgeIntrusive": true,
		"reason":               "unit workflow idempotency changed plan",
		"steps": []any{
			map[string]any{"tool": "capabilities.list", "arguments": map[string]any{}},
		},
		"recoveryPatches": []any{
			map[string]any{"path": "steps.0.arguments.includeHidden", "value": true},
		},
	})
	if changed["ok"] != false {
		t.Fatalf("changed workflow should fail idempotency binding: %#v", changed)
	}
	errorObject := changed["error"].(JSONObject)
	if errorObject["code"] != "validation_failed" {
		t.Fatalf("error code = %v, want validation_failed", errorObject["code"])
	}
	evidence := changed["evidence"].(JSONObject)
	if evidence["replay"] != false || evidence["previousPlanId"] == evidence["planId"] {
		t.Fatalf("unexpected idempotency conflict evidence: %#v", evidence)
	}
	if evidence["recoveryPatchState"] != "complete" || evidence["recoveryPatchComplete"] != true {
		t.Fatalf("idempotency conflict missing current recovery patch evidence: %#v", evidence)
	}
	recovery := evidence["recoverySummary"].(JSONObject)
	if recovery["action"] != "change-idempotency-key" || recovery["nextInputPath"] != "idempotencyKey" {
		t.Fatalf("unexpected recovery summary: %#v", recovery)
	}
	diff := evidence["planDiff"].(JSONObject)
	if diff["comparison"] != "idempotencyKey" || diff["idempotencyBindingAffected"] != true {
		t.Fatalf("unexpected plan diff: %#v", diff)
	}
}

func TestWorkflowRunStopsOnFailedStepAndWritesFailureAudit(t *testing.T) {
	runtimeDir := t.TempDir()
	runtime := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW":    "1",
		"WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY": "1",
		"WINDOWS_CONTROL_MCP_RUNTIME_DIR":        runtimeDir,
	})
	result := runtime.RunTool("workflow.run", map[string]any{
		"acknowledgeIntrusive": true,
		"steps": []any{
			map[string]any{"tool": "health", "arguments": map[string]any{}},
			map[string]any{"tool": "observe.snapshot", "arguments": map[string]any{"sessionId": "missing-session"}},
		},
		"reason": "unit test workflow failure",
	})
	if result["ok"] != false {
		t.Fatalf("workflow.run failure should stop: %#v", result)
	}
	errorObject := result["error"].(JSONObject)
	if errorObject["code"] != "target_not_found" {
		t.Fatalf("error code = %v, want target_not_found", errorObject["code"])
	}
	evidence := result["evidence"].(JSONObject)
	if evidence["stepsRun"] != 2 || evidence["stoppedAt"] != 1 {
		t.Fatalf("unexpected failure evidence: %#v", evidence)
	}
	if stringValue(evidence["auditPath"], "") == "" || stringValue(evidence["auditId"], "") == "" {
		t.Fatalf("missing workflow failure audit evidence: %#v", evidence)
	}

	query := runtime.RunTool("audit.query", map[string]any{"action": "workflow.run", "outcome": "failure"})
	if query["ok"] != true {
		t.Fatalf("audit.query workflow failure failed: %#v", query)
	}
	queryData := query["data"].(JSONObject)
	if queryData["auditRecordCount"] != 1 {
		t.Fatalf("auditRecordCount = %v, want 1: %#v", queryData["auditRecordCount"], queryData)
	}
}

func TestWorkflowRunStaysHiddenByDefault(t *testing.T) {
	runtime := NewRuntime(RuntimeEnv{})
	result := runtime.RunTool("workflow.run", map[string]any{
		"dryRun": true,
		"steps":  []any{map[string]any{"tool": "health", "arguments": map[string]any{}}},
	})
	if result["ok"] != false {
		t.Fatalf("workflow.run ok = %v, want false", result["ok"])
	}
	errorObject := result["error"].(JSONObject)
	if errorObject["code"] != "capability_disabled" {
		t.Fatalf("error code = %v, want capability_disabled", errorObject["code"])
	}
}

func toolNamePresent(tools []ToolDefinition, name string) bool {
	for _, tool := range tools {
		if tool.Name == name {
			return true
		}
	}
	return false
}
