//go:build windows

package core

import (
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"path/filepath"
	"strings"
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
	procOpenProcess                = kernel32.NewProc("OpenProcess")
	procCloseHandle                = kernel32.NewProc("CloseHandle")
	procQueryFullProcessImageNameW = kernel32.NewProc("QueryFullProcessImageNameW")
	procGetTickCount               = kernel32.NewProc("GetTickCount")
)

const processQueryLimitedInformation = 0x1000

func nativeWindowList(limit int, includeUntitled bool) (JSONObject, error) {
	safeLimit := clampInt(limit, 1, 200)
	windows := []JSONObject{}
	callback := syscall.NewCallback(func(hwnd uintptr, _ uintptr) uintptr {
		if len(windows) >= safeLimit {
			return 0
		}
		window, ok := nativeWindowInfo(hwnd)
		if !ok {
			return 1
		}
		if !includeUntitled && strings.TrimSpace(stringValue(window["title"], "")) == "" {
			return 1
		}
		windows = append(windows, window)
		return 1
	})
	ret, _, callErr := procEnumWindows.Call(callback, 0)
	if ret == 0 && len(windows) == 0 {
		return nil, fmt.Errorf("EnumWindows failed: %v", callErr)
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
