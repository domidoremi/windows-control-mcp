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
)

func nativeUiaFind(query JSONObject, timeoutMs int) (JSONObject, error) {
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
			return nil, &HostCommandError{Code: "validation_failed", Message: stringValue(payload["message"], ""), Payload: payload}
		}
		if match != nil {
			return JSONObject{
				"ok":        true,
				"provider":  "windows-go",
				"mode":      "go-win32",
				"route":     "uia",
				"target":    nativeUiaTargetInfo(match, windowHandleHash),
				"latencyMs": time.Since(started).Milliseconds(),
			}, nil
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
	return nil, &HostCommandError{Code: "target_not_found", Message: stringValue(payload["message"], ""), Payload: payload}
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
		return nativeUiaFindInRoot(root, root, "window", "window", query), nil
	}

	foreground, _, _ := procGetForegroundWindow.Call()
	if foreground != 0 {
		if match := nativeUiaFindInRoot(foreground, foreground, "foreground", "foreground-or-root", query); match != nil {
			return match, nil
		}
	}
	if !includeDesktopRoot {
		return nil, nil
	}

	var matched *nativeUiaMatch
	callback := syscall.NewCallback(func(hwnd uintptr, _ uintptr) uintptr {
		if matched != nil {
			return 0
		}
		if match := nativeUiaFindInRoot(hwnd, hwnd, "desktop-root", "foreground-or-root", query); match != nil {
			matched = match
			return 0
		}
		return 1
	})
	procEnumWindows.Call(callback, 0)
	return matched, nil
}

func nativeUiaFindInRoot(hwnd uintptr, rootHwnd uintptr, rootScope string, targetScope string, query JSONObject) *nativeUiaMatch {
	if nativeUiaElementMatches(hwnd, query) {
		return &nativeUiaMatch{hwnd: hwnd, rootHwnd: rootHwnd, rootScope: rootScope, targetScope: targetScope}
	}
	var matched uintptr
	callback := syscall.NewCallback(func(child uintptr, _ uintptr) uintptr {
		if matched != 0 {
			return 0
		}
		if nativeUiaElementMatches(child, query) {
			matched = child
			return 0
		}
		return 1
	})
	procEnumChildWindows.Call(hwnd, callback, 0)
	if matched == 0 {
		return nil
	}
	return &nativeUiaMatch{hwnd: matched, rootHwnd: rootHwnd, rootScope: rootScope, targetScope: targetScope}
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

func nativeIsTopLevelWindow(hwnd uintptr) bool {
	var isTopLevel bool
	callback := syscall.NewCallback(func(candidate uintptr, _ uintptr) uintptr {
		if candidate == hwnd {
			isTopLevel = true
			return 0
		}
		return 1
	})
	procEnumWindows.Call(callback, 0)
	return isTopLevel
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
