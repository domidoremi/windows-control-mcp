//go:build windows

package core

import (
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"unsafe"
)

type nativeRect struct {
	left   int32
	top    int32
	right  int32
	bottom int32
}

type nativeLastInputInfo struct {
	cbSize uint32
	dwTime uint32
}

var (
	user32                         = syscall.NewLazyDLL("user32.dll")
	kernel32                       = syscall.NewLazyDLL("kernel32.dll")
	procEnumWindows                = user32.NewProc("EnumWindows")
	procGetForegroundWindow        = user32.NewProc("GetForegroundWindow")
	procGetWindowThreadProcessID   = user32.NewProc("GetWindowThreadProcessId")
	procGetWindowRect              = user32.NewProc("GetWindowRect")
	procGetWindowTextLengthW       = user32.NewProc("GetWindowTextLengthW")
	procGetWindowTextW             = user32.NewProc("GetWindowTextW")
	procIsIconic                   = user32.NewProc("IsIconic")
	procIsZoomed                   = user32.NewProc("IsZoomed")
	procIsWindowVisible            = user32.NewProc("IsWindowVisible")
	procGetLastInputInfo           = user32.NewProc("GetLastInputInfo")
	procSetForegroundWindow        = user32.NewProc("SetForegroundWindow")
	procShowWindow                 = user32.NewProc("ShowWindow")
	procOpenProcess                = kernel32.NewProc("OpenProcess")
	procCloseHandle                = kernel32.NewProc("CloseHandle")
	procQueryFullProcessImageNameW = kernel32.NewProc("QueryFullProcessImageNameW")
	procGetTickCount               = kernel32.NewProc("GetTickCount")

	enumWindowsMu           sync.Mutex
	enumWindowsCurrent      func(hwnd uintptr) bool
	enumWindowsCallbackProc = syscall.NewCallback(func(hwnd uintptr, _ uintptr) uintptr {
		if enumWindowsCurrent == nil {
			return 0
		}
		if enumWindowsCurrent(hwnd) {
			return 1
		}
		return 0
	})

	enumChildWindowsMu           sync.Mutex
	enumChildWindowsCurrent      func(hwnd uintptr) bool
	enumChildWindowsCallbackProc = syscall.NewCallback(func(hwnd uintptr, _ uintptr) uintptr {
		if enumChildWindowsCurrent == nil {
			return 0
		}
		if enumChildWindowsCurrent(hwnd) {
			return 1
		}
		return 0
	})
)

const processQueryLimitedInformation = 0x1000
const nativeSWRestore = 9

func nativeWindowList(limit int, includeUntitled bool) (JSONObject, error) {
	safeLimit := clampInt(limit, 1, 200)
	windows := []JSONObject{}
	err := nativeEnumWindows(func(hwnd uintptr) bool {
		if len(windows) >= safeLimit {
			return false
		}
		window, ok := nativeWindowInfo(hwnd)
		if !ok {
			return true
		}
		if !includeUntitled && strings.TrimSpace(stringValue(window["title"], "")) == "" {
			return true
		}
		windows = append(windows, window)
		return true
	})
	if err != nil && len(windows) == 0 {
		return nil, fmt.Errorf("EnumWindows failed: %v", err)
	}
	return JSONObject{
		"ok":       true,
		"provider": "windows-go",
		"mode":     "go-win32",
		"windows":  windows,
		"count":    len(windows),
	}, nil
}

func nativeWindowActive() (JSONObject, error) {
	hwnd, _, _ := procGetForegroundWindow.Call()
	if hwnd == 0 {
		return JSONObject{
			"ok":                 true,
			"provider":           "windows-go",
			"mode":               "go-win32",
			"active":             nil,
			"lastInputAgeMs":     nativeLastInputAgeMS(),
			"permissionBoundary": "unknown",
		}, nil
	}
	var active any
	if window, ok := nativeWindowInfo(hwnd); ok {
		active = window
	}
	return JSONObject{
		"ok":                 true,
		"provider":           "windows-go",
		"mode":               "go-win32",
		"active":             active,
		"lastInputAgeMs":     nativeLastInputAgeMS(),
		"permissionBoundary": "unknown",
	}, nil
}

func nativeWindowFocus(windowHandleHash string) (JSONObject, error) {
	hwnd, ok, err := nativeFindWindowByHash(windowHandleHash)
	if err != nil {
		return nil, err
	}
	if !ok {
		payload := nativeWindowActionError("target_not_found", "windowHandleHash did not match a current top-level window.", "focus", windowHandleHash)
		return nil, &WindowsProviderError{Code: "target_not_found", Message: stringValue(payload["message"], ""), Payload: payload}
	}

	beforeForeground, _, _ := procGetForegroundWindow.Call()
	minimized, _, _ := procIsIconic.Call(hwnd)
	if minimized != 0 {
		payload := nativeWindowActionPayload("focus", windowHandleHash)
		payload["ok"] = false
		payload["code"] = "intrusive_fallback_required"
		payload["message"] = "window.focus requires window.restore before foreground activation for minimized windows."
		payload["restoreRecommended"] = true
		payload["restoreApplied"] = false
		payload["foregroundChanged"] = false
		payload["before"] = nativeWindowStateSnapshotForHandle(hwnd)
		return nil, &WindowsProviderError{Code: "intrusive_fallback_required", Message: stringValue(payload["message"], ""), Payload: payload}
	}

	allowed, _, _ := procSetForegroundWindow.Call(hwnd)
	afterForeground, _, _ := procGetForegroundWindow.Call()
	if allowed == 0 && afterForeground != hwnd {
		payload := nativeWindowActionError("permission_boundary", "Windows rejected foreground activation for the requested window.", "focus", windowHandleHash)
		return nil, &WindowsProviderError{Code: "permission_boundary", Message: stringValue(payload["message"], ""), Payload: payload}
	}

	payload := nativeWindowActionPayload("focus", windowHandleHash)
	payload["foregroundChanged"] = afterForeground == hwnd && beforeForeground != afterForeground
	payload["alreadyForeground"] = beforeForeground == hwnd && afterForeground == hwnd
	payload["window"] = nativeWindowInfoOrSnapshot(hwnd)
	return payload, nil
}

func nativeWindowRestore(windowHandleHash string) (JSONObject, error) {
	hwnd, ok, err := nativeFindWindowByHash(windowHandleHash)
	if err != nil {
		return nil, err
	}
	if !ok {
		payload := nativeWindowActionError("target_not_found", "windowHandleHash did not match a current top-level window.", "restore", windowHandleHash)
		return nil, &WindowsProviderError{Code: "target_not_found", Message: stringValue(payload["message"], ""), Payload: payload}
	}

	beforeForeground, _, _ := procGetForegroundWindow.Call()
	beforeRect, beforeRectOK := nativeWindowRect(hwnd)
	wasMinimized, _, _ := procIsIconic.Call(hwnd)
	restoreRecommended := wasMinimized != 0
	if restoreRecommended {
		procShowWindow.Call(hwnd, nativeSWRestore)
	}
	afterMinimized, _, _ := procIsIconic.Call(hwnd)
	restoreApplied := restoreRecommended && afterMinimized == 0
	afterRect, afterRectOK := nativeWindowRect(hwnd)
	afterForeground, _, _ := procGetForegroundWindow.Call()

	payload := nativeWindowActionPayload("restore", windowHandleHash)
	payload["restoreRecommended"] = restoreRecommended
	payload["restoreApplied"] = restoreApplied
	payload["foregroundChanged"] = beforeForeground != afterForeground
	payload["boundsChanged"] = beforeRectOK && afterRectOK && !nativeRectEquals(beforeRect, afterRect)
	payload["before"] = nativeWindowStateSnapshot(beforeRect, wasMinimized != 0)
	payload["after"] = nativeWindowInfoOrSnapshot(hwnd)
	return payload, nil
}

func nativeWindowInfo(hwnd uintptr) (JSONObject, bool) {
	visible, _, _ := procIsWindowVisible.Call(hwnd)
	if visible == 0 {
		return nil, false
	}
	var processID uint32
	procGetWindowThreadProcessID.Call(hwnd, uintptr(unsafe.Pointer(&processID)))
	title := nativeWindowTitle(hwnd)
	rect, rectOK := nativeWindowRect(hwnd)
	if !rectOK {
		rect = nativeRect{}
	}
	minimized, _, _ := procIsIconic.Call(hwnd)
	maximized, _, _ := procIsZoomed.Call(hwnd)
	return JSONObject{
		"processId":     int(processID),
		"processName":   nativeProcessName(processID),
		"title":         title,
		"handleHash":    nativeHashHandle(hwnd),
		"bounds":        nativeBounds(rect),
		"windowState":   map[bool]string{true: "minimized", false: "unknown"}[minimized != 0],
		"minimized":     minimized != 0,
		"maximized":     maximized != 0,
		"integrityHint": "unknown",
	}, true
}

func nativeFindWindowByHash(windowHandleHash string) (uintptr, bool, error) {
	requested := strings.ToLower(strings.TrimSpace(windowHandleHash))
	if requested == "" {
		return 0, false, nil
	}
	foreground, _, _ := procGetForegroundWindow.Call()
	if foreground != 0 && nativeHashHandle(foreground) == requested {
		if _, ok := nativeWindowInfo(foreground); ok {
			return foreground, true, nil
		}
	}
	var matched uintptr
	err := nativeEnumWindows(func(hwnd uintptr) bool {
		if matched == 0 && nativeHashHandle(hwnd) == requested {
			if _, ok := nativeWindowInfo(hwnd); !ok {
				return true
			}
			matched = hwnd
			return false
		}
		return true
	})
	if matched != 0 {
		return matched, true, nil
	}
	if err != nil {
		return 0, false, fmt.Errorf("EnumWindows failed while resolving windowHandleHash: %v", err)
	}
	return 0, false, nil
}

func nativeWindowInfoOrSnapshot(hwnd uintptr) JSONObject {
	if window, ok := nativeWindowInfo(hwnd); ok {
		return window
	}
	return nativeWindowStateSnapshotForHandle(hwnd)
}

func nativeWindowStateSnapshotForHandle(hwnd uintptr) JSONObject {
	rect, _ := nativeWindowRect(hwnd)
	minimized, _, _ := procIsIconic.Call(hwnd)
	return nativeWindowStateSnapshot(rect, minimized != 0)
}

func nativeWindowStateSnapshot(rect nativeRect, minimized bool) JSONObject {
	state := "visible"
	if minimized {
		state = "minimized"
	}
	return JSONObject{
		"bounds":      nativeBounds(rect),
		"windowState": state,
		"minimized":   minimized,
	}
}

func nativeWindowActionPayload(action string, windowHandleHash string) JSONObject {
	return JSONObject{
		"ok":                true,
		"provider":          "windows-go",
		"mode":              "go-win32",
		"action":            action,
		"windowHandleHash":  windowHandleHash,
		"pointerMoved":      false,
		"keyboardInput":     false,
		"foregroundChanged": false,
	}
}

func nativeWindowActionError(code string, message string, action string, windowHandleHash string) JSONObject {
	payload := nativeWindowActionPayload(action, windowHandleHash)
	payload["ok"] = false
	payload["code"] = code
	payload["message"] = message
	return payload
}

func nativeRectEquals(left nativeRect, right nativeRect) bool {
	return left.left == right.left && left.top == right.top && left.right == right.right && left.bottom == right.bottom
}

func nativeWindowTitle(hwnd uintptr) string {
	length, _, _ := procGetWindowTextLengthW.Call(hwnd)
	if length == 0 {
		return ""
	}
	buffer := make([]uint16, int(length)+1)
	copied, _, _ := procGetWindowTextW.Call(hwnd, uintptr(unsafe.Pointer(&buffer[0])), uintptr(len(buffer)))
	if copied == 0 {
		return ""
	}
	return syscall.UTF16ToString(buffer[:copied])
}

func nativeWindowRect(hwnd uintptr) (nativeRect, bool) {
	var rect nativeRect
	ok, _, _ := procGetWindowRect.Call(hwnd, uintptr(unsafe.Pointer(&rect)))
	return rect, ok != 0
}

func nativeBounds(rect nativeRect) JSONObject {
	width := int(rect.right - rect.left)
	height := int(rect.bottom - rect.top)
	if width < 0 {
		width = 0
	}
	if height < 0 {
		height = 0
	}
	return JSONObject{
		"left":   int(rect.left),
		"top":    int(rect.top),
		"width":  width,
		"height": height,
	}
}

func nativeProcessName(processID uint32) string {
	if processID == 0 {
		return ""
	}
	handle, _, _ := procOpenProcess.Call(processQueryLimitedInformation, 0, uintptr(processID))
	if handle == 0 {
		return ""
	}
	defer procCloseHandle.Call(handle)
	buffer := make([]uint16, syscall.MAX_PATH)
	size := uint32(len(buffer))
	ok, _, _ := procQueryFullProcessImageNameW.Call(handle, 0, uintptr(unsafe.Pointer(&buffer[0])), uintptr(unsafe.Pointer(&size)))
	if ok == 0 || size == 0 {
		return ""
	}
	path := syscall.UTF16ToString(buffer[:size])
	base := filepath.Base(path)
	return strings.TrimSuffix(base, filepath.Ext(base))
}

func nativeLastInputAgeMS() any {
	info := nativeLastInputInfo{cbSize: uint32(unsafe.Sizeof(nativeLastInputInfo{}))}
	ok, _, _ := procGetLastInputInfo.Call(uintptr(unsafe.Pointer(&info)))
	if ok == 0 {
		return nil
	}
	tick, _, _ := procGetTickCount.Call()
	current := uint32(tick)
	if current < info.dwTime {
		return nil
	}
	return int(current - info.dwTime)
}

func nativeHashHandle(hwnd uintptr) string {
	return nativeHashText(fmt.Sprintf("%d", int64(hwnd)))
}

func nativeHashText(text string) string {
	sum := sha256.Sum256([]byte(text))
	return strings.ToLower(hex.EncodeToString(sum[:]))[:16]
}

func nativeEnumWindows(fn func(hwnd uintptr) bool) error {
	enumWindowsMu.Lock()
	defer enumWindowsMu.Unlock()

	stopped := false
	enumWindowsCurrent = func(hwnd uintptr) bool {
		cont := fn(hwnd)
		if !cont {
			stopped = true
		}
		return cont
	}
	defer func() {
		enumWindowsCurrent = nil
	}()

	ret, _, callErr := procEnumWindows.Call(enumWindowsCallbackProc, 0)
	if ret == 0 && !stopped && callErr != syscall.Errno(0) {
		return fmt.Errorf("%v", callErr)
	}
	return nil
}

func nativeEnumChildWindows(parent uintptr, fn func(hwnd uintptr) bool) error {
	enumChildWindowsMu.Lock()
	defer enumChildWindowsMu.Unlock()

	stopped := false
	enumChildWindowsCurrent = func(hwnd uintptr) bool {
		cont := fn(hwnd)
		if !cont {
			stopped = true
		}
		return cont
	}
	defer func() {
		enumChildWindowsCurrent = nil
	}()

	ret, _, callErr := procEnumChildWindows.Call(parent, enumChildWindowsCallbackProc, 0)
	if ret == 0 && !stopped && callErr != syscall.Errno(0) {
		return fmt.Errorf("%v", callErr)
	}
	return nil
}
