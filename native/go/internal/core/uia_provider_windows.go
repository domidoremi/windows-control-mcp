//go:build windows

package core

import (
	"fmt"
	"strings"
	"syscall"
	"time"
	"unsafe"
)

var (
	procEnumChildWindows = user32.NewProc("EnumChildWindows")
	procGetClassNameW    = user32.NewProc("GetClassNameW")
	procIsWindowEnabled  = user32.NewProc("IsWindowEnabled")
	procGetDlgCtrlID     = user32.NewProc("GetDlgCtrlID")
	procSendMessageW     = user32.NewProc("SendMessageW")
	procSetWindowTextW   = user32.NewProc("SetWindowTextW")
	procGetParent        = user32.NewProc("GetParent")
)

const (
	nativeBMClick           = 0x00F5
	nativeWMCommand         = 0x0111
	nativeWMHScroll         = 0x0114
	nativeWMVScroll         = 0x0115
	nativeSBLineUp          = 0
	nativeSBLineDown        = 1
	nativeLBSetCurSel       = 0x0186
	nativeLBFindStringExact = 0x01A2
	nativeCBSetCurSel       = 0x014E
	nativeCBFindStringExact = 0x0158
	nativeSelectionChanged  = 1
)

var nativeMessageError = ^uintptr(0)

func nativeUiaFind(query JSONObject, timeoutMs int) (JSONObject, error) {
	_, payload, err := nativeUiaFindMatch(query, timeoutMs)
	return payload, err
}

func nativeUiaInvoke(target JSONObject, timeoutMs int) (JSONObject, error) {
	query := nativeUiaActionQuery(target)
	match, payload, err := nativeUiaFindMatch(query, timeoutMs)
	if err != nil {
		return nil, err
	}
	if match == nil {
		return nil, nativeUiaActionError("stale_target", "UIA target disappeared before invocation.", "invoke", query)
	}

	expectedRuntimeIDHash := strings.TrimSpace(stringValue(firstNonEmpty(query["runtimeIdHash"], target["runtimeIdHash"]), ""))
	currentRuntimeIDHash := nativeUiaRuntimeIDHash(match.hwnd)
	if expectedRuntimeIDHash != "" && !strings.EqualFold(expectedRuntimeIDHash, currentRuntimeIDHash) {
		return nil, nativeUiaActionError("stale_target", "UIA target runtime id changed before invocation.", "invoke", query)
	}

	pattern, err := nativeUiaInvokeLowImpact(match.hwnd)
	if err != nil {
		return nil, err
	}
	return JSONObject{
		"ok":                true,
		"provider":          "windows-go",
		"mode":              "go-win32",
		"route":             "uia",
		"action":            "invoke",
		"pattern":           pattern,
		"pointerMoved":      false,
		"foregroundChanged": false,
		"target":            payload["target"],
	}, nil
}

func nativeUiaScroll(target JSONObject, direction string, amount int, timeoutMs int) (JSONObject, error) {
	query := nativeUiaActionQuery(target)
	match, payload, err := nativeUiaFindMatch(query, timeoutMs)
	if err != nil {
		return nil, err
	}
	if match == nil {
		return nil, nativeUiaActionError("stale_target", "UIA target disappeared before scroll.", "scroll", query)
	}

	expectedRuntimeIDHash := strings.TrimSpace(stringValue(firstNonEmpty(query["runtimeIdHash"], target["runtimeIdHash"]), ""))
	currentRuntimeIDHash := nativeUiaRuntimeIDHash(match.hwnd)
	if expectedRuntimeIDHash != "" && !strings.EqualFold(expectedRuntimeIDHash, currentRuntimeIDHash) {
		return nil, nativeUiaActionError("stale_target", "UIA target runtime id changed before scroll.", "scroll", query)
	}

	steps := clampInt(amount, 1, 20)
	message, command, err := nativeUiaScrollMessage(direction)
	if err != nil {
		return nil, nativeUiaActionError("validation_failed", err.Error(), "scroll", query)
	}
	pattern, err := nativeUiaScrollLowImpact(match.hwnd, message, command, steps)
	if err != nil {
		return nil, err
	}
	return JSONObject{
		"ok":                true,
		"provider":          "windows-go",
		"mode":              "go-win32",
		"route":             "uia",
		"action":            "scroll",
		"pattern":           pattern,
		"direction":         direction,
		"amount":            steps,
		"pointerMoved":      false,
		"foregroundChanged": false,
		"target":            payload["target"],
	}, nil
}

func nativeUiaSetValue(target JSONObject, value string, timeoutMs int) (JSONObject, error) {
	query := nativeUiaActionQuery(target)
	match, payload, err := nativeUiaFindMatch(query, timeoutMs)
	if err != nil {
		return nil, err
	}
	if match == nil {
		return nil, nativeUiaActionError("stale_target", "UIA target disappeared before setValue.", "setValue", query)
	}

	expectedRuntimeIDHash := strings.TrimSpace(stringValue(firstNonEmpty(query["runtimeIdHash"], target["runtimeIdHash"]), ""))
	currentRuntimeIDHash := nativeUiaRuntimeIDHash(match.hwnd)
	if expectedRuntimeIDHash != "" && !strings.EqualFold(expectedRuntimeIDHash, currentRuntimeIDHash) {
		return nil, nativeUiaActionError("stale_target", "UIA target runtime id changed before setValue.", "setValue", query)
	}

	pattern, err := nativeUiaSetValueLowImpact(match.hwnd, value)
	if err != nil {
		return nil, err
	}
	return JSONObject{
		"ok":                true,
		"provider":          "windows-go",
		"mode":              "go-win32",
		"route":             "uia",
		"action":            "setValue",
		"pattern":           pattern,
		"valueLength":       len(value),
		"pointerMoved":      false,
		"foregroundChanged": false,
		"target":            payload["target"],
	}, nil
}

func nativeUiaSelect(target JSONObject, value string, timeoutMs int) (JSONObject, error) {
	query := nativeUiaActionQuery(target)
	match, payload, err := nativeUiaFindMatch(query, timeoutMs)
	if err != nil {
		return nil, err
	}
	if match == nil {
		return nil, nativeUiaActionError("stale_target", "UIA target disappeared before select.", "select", query)
	}

	expectedRuntimeIDHash := strings.TrimSpace(stringValue(firstNonEmpty(query["runtimeIdHash"], target["runtimeIdHash"]), ""))
	currentRuntimeIDHash := nativeUiaRuntimeIDHash(match.hwnd)
	if expectedRuntimeIDHash != "" && !strings.EqualFold(expectedRuntimeIDHash, currentRuntimeIDHash) {
		return nil, nativeUiaActionError("stale_target", "UIA target runtime id changed before select.", "select", query)
	}

	pattern, err := nativeUiaSelectLowImpact(match.hwnd, value)
	if err != nil {
		return nil, err
	}
	return JSONObject{
		"ok":                true,
		"provider":          "windows-go",
		"mode":              "go-win32",
		"route":             "uia",
		"action":            "select",
		"pattern":           pattern,
		"valueLength":       len(value),
		"pointerMoved":      false,
		"foregroundChanged": false,
		"target":            payload["target"],
	}, nil
}

func nativeUiaFindMatch(query JSONObject, timeoutMs int) (*nativeUiaMatch, JSONObject, error) {
	started := time.Now()
	limit := time.Duration(clampInt(timeoutMs, 50, 5000)) * time.Millisecond
	includeDesktopRoot := limit >= 250*time.Millisecond
	windowHandleHash := strings.TrimSpace(stringValue(query["windowHandleHash"], ""))
	var match *nativeUiaMatch
	for time.Since(started) <= limit {
		var err error
		match, err = nativeUiaFindOnce(query, windowHandleHash, includeDesktopRoot)
		if err != nil {
			payload := nativeUiaError("validation_failed", err.Error(), query)
			return nil, nil, &WindowsProviderError{Code: "validation_failed", Message: stringValue(payload["message"], ""), Payload: payload}
		}
		if match != nil {
			payload := JSONObject{
				"ok":        true,
				"provider":  "windows-go",
				"mode":      "go-win32",
				"route":     "uia",
				"target":    nativeUiaTargetInfo(match, windowHandleHash),
				"latencyMs": time.Since(started).Milliseconds(),
			}
			return match, payload, nil
		}
		remaining := limit - time.Since(started)
		if remaining <= 0 {
			break
		}
		if remaining > 25*time.Millisecond {
			remaining = 25 * time.Millisecond
		}
		time.Sleep(remaining)
	}
	payload := nativeUiaError("target_not_found", "No UIA element matched the query within the timeout.", query)
	return nil, nil, &WindowsProviderError{Code: "target_not_found", Message: stringValue(payload["message"], ""), Payload: payload}
}

type nativeUiaMatch struct {
	hwnd        uintptr
	rootHwnd    uintptr
	rootScope   string
	targetScope string
}

func nativeUiaFindOnce(query JSONObject, windowHandleHash string, includeDesktopRoot bool) (*nativeUiaMatch, error) {
	if windowHandleHash != "" {
		root, ok, err := nativeFindWindowByHash(windowHandleHash)
		if err != nil {
			return nil, err
		}
		if !ok {
			return nil, fmt.Errorf("windowHandleHash did not match a current top-level window")
		}
		return nativeUiaFindInRoot(root, root, "window", "window", query)
	}

	foreground, _, _ := procGetForegroundWindow.Call()
	if foreground != 0 {
		if match, err := nativeUiaFindInRoot(foreground, foreground, "foreground", "foreground-or-root", query); err != nil {
			return nil, err
		} else if match != nil {
			return match, nil
		}
	}
	if !includeDesktopRoot {
		return nil, nil
	}

	var matched *nativeUiaMatch
	var findErr error
	err := nativeEnumWindows(func(hwnd uintptr) bool {
		if matched != nil || findErr != nil {
			return false
		}
		match, err := nativeUiaFindInRoot(hwnd, hwnd, "desktop-root", "foreground-or-root", query)
		if err != nil {
			findErr = err
			return false
		}
		if match != nil {
			matched = match
			return false
		}
		return true
	})
	if err != nil {
		return nil, err
	}
	if findErr != nil {
		return nil, findErr
	}
	return matched, nil
}

func nativeUiaFindInRoot(hwnd uintptr, rootHwnd uintptr, rootScope string, targetScope string, query JSONObject) (*nativeUiaMatch, error) {
	if nativeUiaElementMatches(hwnd, query) {
		return &nativeUiaMatch{hwnd: hwnd, rootHwnd: rootHwnd, rootScope: rootScope, targetScope: targetScope}, nil
	}
	var matched uintptr
	err := nativeEnumChildWindows(hwnd, func(child uintptr) bool {
		if matched != 0 {
			return false
		}
		if nativeUiaElementMatches(child, query) {
			matched = child
			return false
		}
		return true
	})
	if err != nil {
		return nil, err
	}
	if matched == 0 {
		return nil, nil
	}
	return &nativeUiaMatch{hwnd: matched, rootHwnd: rootHwnd, rootScope: rootScope, targetScope: targetScope}, nil
}

func nativeUiaElementMatches(hwnd uintptr, query JSONObject) bool {
	if visible, _, _ := procIsWindowVisible.Call(hwnd); visible == 0 {
		return false
	}
	if name := strings.TrimSpace(stringValue(query["name"], "")); name != "" && nativeWindowTitle(hwnd) != name {
		return false
	}
	if automationID := strings.TrimSpace(stringValue(query["automationId"], "")); automationID != "" && nativeUiaAutomationID(hwnd) != automationID {
		return false
	}
	if className := strings.TrimSpace(stringValue(query["className"], "")); className != "" && !strings.EqualFold(nativeUiaClassName(hwnd), className) {
		return false
	}
	if controlType := strings.TrimSpace(stringValue(query["controlType"], "")); controlType != "" && !strings.EqualFold(nativeUiaControlType(hwnd), nativeNormalizeControlType(controlType)) {
		return false
	}
	if runtimeIDHash := strings.TrimSpace(stringValue(query["runtimeIdHash"], "")); runtimeIDHash != "" && !strings.EqualFold(nativeUiaRuntimeIDHash(hwnd), runtimeIDHash) {
		return false
	}
	return true
}

func nativeUiaTargetInfo(match *nativeUiaMatch, requestedWindowHandleHash string) JSONObject {
	hwnd := match.hwnd
	var processID uint32
	procGetWindowThreadProcessID.Call(hwnd, uintptr(unsafe.Pointer(&processID)))
	rect, rectOK := nativeWindowRect(hwnd)
	if !rectOK {
		rect = nativeRect{}
	}
	visible, _, _ := procIsWindowVisible.Call(hwnd)
	enabled, _, _ := procIsWindowEnabled.Call(hwnd)
	runtimeIDHash := nativeUiaRuntimeIDHash(hwnd)
	return JSONObject{
		"targetId":          "uia:" + runtimeIDHash,
		"name":              nativeWindowTitle(hwnd),
		"automationId":      nativeUiaAutomationID(hwnd),
		"className":         nativeUiaClassName(hwnd),
		"controlType":       nativeUiaControlType(hwnd),
		"processId":         int(processID),
		"runtimeIdHash":     runtimeIDHash,
		"rootRuntimeIdHash": nativeUiaRuntimeIDHash(match.rootHwnd),
		"windowHandleHash":  nullableString(requestedWindowHandleHash),
		"rootScope":         match.rootScope,
		"targetScope":       match.targetScope,
		"captureReliable":   requestedWindowHandleHash != "",
		"bounds":            nativeBounds(rect),
		"isEnabled":         enabled != 0,
		"isOffscreen":       visible == 0 || rect.right <= rect.left || rect.bottom <= rect.top,
		"supportedPatterns": nativeUiaSupportedPatterns(hwnd),
	}
}

func nativeUiaClassName(hwnd uintptr) string {
	buffer := make([]uint16, 256)
	copied, _, _ := procGetClassNameW.Call(hwnd, uintptr(unsafe.Pointer(&buffer[0])), uintptr(len(buffer)))
	if copied == 0 {
		return ""
	}
	return syscall.UTF16ToString(buffer[:copied])
}

func nativeUiaAutomationID(hwnd uintptr) string {
	id, _, _ := procGetDlgCtrlID.Call(hwnd)
	if int32(id) <= 0 {
		return ""
	}
	return fmt.Sprintf("%d", int32(id))
}

func nativeUiaRuntimeIDHash(hwnd uintptr) string {
	return nativeHashText(fmt.Sprintf("hwnd:%d", uint64(hwnd)))
}

func nativeNormalizeControlType(value string) string {
	normalized := strings.ReplaceAll(value, "ControlType.", "")
	normalized = strings.ReplaceAll(normalized, " ", "")
	return normalized
}

func nativeUiaControlType(hwnd uintptr) string {
	className := strings.ToLower(nativeUiaClassName(hwnd))
	switch {
	case className == "":
		return "Window"
	case strings.Contains(className, "button"):
		return "Button"
	case strings.Contains(className, "edit"):
		return "Edit"
	case strings.Contains(className, "combobox"):
		return "ComboBox"
	case strings.Contains(className, "listbox") || strings.Contains(className, "listview"):
		return "List"
	case strings.Contains(className, "tree"):
		return "Tree"
	case strings.Contains(className, "static"):
		return "Text"
	case strings.Contains(className, "toolbar"):
		return "ToolBar"
	case strings.Contains(className, "menu"):
		return "Menu"
	default:
		if nativeIsTopLevelWindow(hwnd) {
			return "Window"
		}
		return "Custom"
	}
}

func nativeUiaSupportedPatterns(hwnd uintptr) []string {
	controlType := nativeUiaControlType(hwnd)
	switch controlType {
	case "Button":
		return []string{"Invoke"}
	case "Edit":
		return []string{"Value"}
	case "ComboBox", "List":
		return []string{"SelectionItem"}
	default:
		return []string{}
	}
}

func nativeUiaInvokeLowImpact(hwnd uintptr) (string, error) {
	enabled, _, _ := procIsWindowEnabled.Call(hwnd)
	if enabled == 0 {
		return "", nativeUiaActionError("intrusive_fallback_required", "UIA target is disabled.", "invoke", JSONObject{"runtimeIdHash": nativeUiaRuntimeIDHash(hwnd)})
	}
	if nativeUiaControlType(hwnd) != "Button" {
		return "", nativeUiaActionError("intrusive_fallback_required", "UIA element does not expose a supported Go-native semantic action pattern.", "invoke", JSONObject{"runtimeIdHash": nativeUiaRuntimeIDHash(hwnd), "controlType": nativeUiaControlType(hwnd)})
	}
	procSendMessageW.Call(hwnd, nativeBMClick, 0, 0)
	return "InvokePattern", nil
}

func nativeUiaScrollLowImpact(hwnd uintptr, message uintptr, command uintptr, steps int) (string, error) {
	enabled, _, _ := procIsWindowEnabled.Call(hwnd)
	if enabled == 0 {
		return "", nativeUiaActionError("intrusive_fallback_required", "UIA target is disabled.", "scroll", JSONObject{"runtimeIdHash": nativeUiaRuntimeIDHash(hwnd)})
	}
	controlType := nativeUiaControlType(hwnd)
	switch controlType {
	case "List", "ComboBox", "Tree", "Window", "Custom":
	default:
		return "", nativeUiaActionError("intrusive_fallback_required", "UIA element does not expose a supported Go-native scroll pattern.", "scroll", JSONObject{"runtimeIdHash": nativeUiaRuntimeIDHash(hwnd), "controlType": controlType})
	}
	for i := 0; i < steps; i++ {
		procSendMessageW.Call(hwnd, message, command, 0)
	}
	return "ScrollPattern", nil
}

func nativeUiaScrollMessage(direction string) (uintptr, uintptr, error) {
	switch strings.ToLower(strings.TrimSpace(direction)) {
	case "up":
		return nativeWMVScroll, nativeSBLineUp, nil
	case "down":
		return nativeWMVScroll, nativeSBLineDown, nil
	case "left":
		return nativeWMHScroll, nativeSBLineUp, nil
	case "right":
		return nativeWMHScroll, nativeSBLineDown, nil
	default:
		return 0, 0, fmt.Errorf("unsupported scroll direction: %s", direction)
	}
}

func nativeUiaSetValueLowImpact(hwnd uintptr, value string) (string, error) {
	enabled, _, _ := procIsWindowEnabled.Call(hwnd)
	if enabled == 0 {
		return "", nativeUiaActionError("intrusive_fallback_required", "UIA target is disabled.", "setValue", JSONObject{"runtimeIdHash": nativeUiaRuntimeIDHash(hwnd)})
	}
	controlType := nativeUiaControlType(hwnd)
	switch controlType {
	case "Edit", "ComboBox":
	default:
		return "", nativeUiaActionError("intrusive_fallback_required", "UIA element does not expose a supported Go-native value pattern.", "setValue", JSONObject{"runtimeIdHash": nativeUiaRuntimeIDHash(hwnd), "controlType": controlType})
	}
	valuePtr, err := syscall.UTF16PtrFromString(value)
	if err != nil {
		return "", nativeUiaActionError("validation_failed", "UIA setValue received text that cannot be encoded for Win32.", "setValue", JSONObject{"runtimeIdHash": nativeUiaRuntimeIDHash(hwnd)})
	}
	wrote, _, callErr := procSetWindowTextW.Call(hwnd, uintptr(unsafe.Pointer(valuePtr)))
	if wrote == 0 {
		message := "Windows rejected UIA-compatible value update."
		if callErr != syscall.Errno(0) {
			message = fmt.Sprintf("%s %v", message, callErr)
		}
		return "", nativeUiaActionError("permission_boundary", message, "setValue", JSONObject{"runtimeIdHash": nativeUiaRuntimeIDHash(hwnd), "controlType": controlType})
	}
	return "ValuePattern", nil
}

func nativeUiaSelectLowImpact(hwnd uintptr, value string) (string, error) {
	enabled, _, _ := procIsWindowEnabled.Call(hwnd)
	if enabled == 0 {
		return "", nativeUiaActionError("intrusive_fallback_required", "UIA target is disabled.", "select", JSONObject{"runtimeIdHash": nativeUiaRuntimeIDHash(hwnd)})
	}
	valuePtr, err := syscall.UTF16PtrFromString(value)
	if err != nil {
		return "", nativeUiaActionError("validation_failed", "UIA select received text that cannot be encoded for Win32.", "select", JSONObject{"runtimeIdHash": nativeUiaRuntimeIDHash(hwnd)})
	}
	className := strings.ToLower(nativeUiaClassName(hwnd))
	switch {
	case strings.Contains(className, "listbox"):
		index, _, _ := procSendMessageW.Call(hwnd, nativeLBFindStringExact, nativeMessageError, uintptr(unsafe.Pointer(valuePtr)))
		if index == nativeMessageError {
			return "", nativeUiaActionError("target_not_found", "UIA select value did not match an available selection item.", "select", JSONObject{"runtimeIdHash": nativeUiaRuntimeIDHash(hwnd), "valueLength": len(value)})
		}
		selected, _, _ := procSendMessageW.Call(hwnd, nativeLBSetCurSel, index, 0)
		if selected == nativeMessageError {
			return "", nativeUiaActionError("permission_boundary", "Windows rejected UIA-compatible list selection update.", "select", JSONObject{"runtimeIdHash": nativeUiaRuntimeIDHash(hwnd), "valueLength": len(value)})
		}
		nativeUiaNotifySelectionChanged(hwnd)
	case strings.Contains(className, "combobox"):
		index, _, _ := procSendMessageW.Call(hwnd, nativeCBFindStringExact, nativeMessageError, uintptr(unsafe.Pointer(valuePtr)))
		if index == nativeMessageError {
			return "", nativeUiaActionError("target_not_found", "UIA select value did not match an available selection item.", "select", JSONObject{"runtimeIdHash": nativeUiaRuntimeIDHash(hwnd), "valueLength": len(value)})
		}
		selected, _, _ := procSendMessageW.Call(hwnd, nativeCBSetCurSel, index, 0)
		if selected == nativeMessageError {
			return "", nativeUiaActionError("permission_boundary", "Windows rejected UIA-compatible combo selection update.", "select", JSONObject{"runtimeIdHash": nativeUiaRuntimeIDHash(hwnd), "valueLength": len(value)})
		}
		nativeUiaNotifySelectionChanged(hwnd)
	default:
		return "", nativeUiaActionError("intrusive_fallback_required", "UIA element does not expose a supported Go-native selection pattern.", "select", JSONObject{"runtimeIdHash": nativeUiaRuntimeIDHash(hwnd), "controlType": nativeUiaControlType(hwnd)})
	}
	return "SelectionItemPattern", nil
}

func nativeUiaNotifySelectionChanged(hwnd uintptr) {
	parent, _, _ := procGetParent.Call(hwnd)
	if parent == 0 {
		return
	}
	controlID, _, _ := procGetDlgCtrlID.Call(hwnd)
	wParam := uintptr(uint16(int32(controlID))) | (nativeSelectionChanged << 16)
	procSendMessageW.Call(parent, nativeWMCommand, wParam, hwnd)
}

func nativeUiaActionQuery(target JSONObject) JSONObject {
	query := objectValue(target["query"])
	uia := objectValue(target["uia"])
	actionQuery := JSONObject{}
	nativeUiaSetOptionalQueryField(actionQuery, "name", firstNonEmpty(query["name"], uia["name"], target["name"]))
	nativeUiaSetOptionalQueryField(actionQuery, "automationId", firstNonEmpty(query["automationId"], uia["automationId"], target["automationId"]))
	nativeUiaSetOptionalQueryField(actionQuery, "controlType", firstNonEmpty(query["controlType"], uia["controlType"], target["controlType"]))
	nativeUiaSetOptionalQueryField(actionQuery, "className", firstNonEmpty(query["className"], uia["className"], target["className"]))
	nativeUiaSetOptionalQueryField(actionQuery, "windowHandleHash", firstNonEmpty(query["windowHandleHash"], uia["windowHandleHash"], target["windowHandleHash"]))
	nativeUiaSetOptionalQueryField(actionQuery, "runtimeIdHash", firstNonEmpty(query["runtimeIdHash"], uia["runtimeIdHash"], target["runtimeIdHash"]))
	return actionQuery
}

func nativeUiaSetOptionalQueryField(query JSONObject, key string, value any) {
	if text := strings.TrimSpace(stringValue(value, "")); text != "" {
		query[key] = text
	}
}

func nativeIsTopLevelWindow(hwnd uintptr) bool {
	parent, _, _ := procGetParent.Call(hwnd)
	return parent == 0
}

func nativeUiaError(code string, message string, query JSONObject) JSONObject {
	return JSONObject{
		"ok":       false,
		"provider": "windows-go",
		"mode":     "go-win32",
		"route":    "uia",
		"code":     code,
		"message":  message,
		"query":    cloneObject(query),
	}
}

func nativeUiaActionError(code string, message string, action string, query JSONObject) error {
	payload := nativeUiaError(code, message, query)
	payload["action"] = action
	return &WindowsProviderError{Code: code, Message: message, Payload: payload}
}
