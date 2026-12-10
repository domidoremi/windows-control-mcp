//go:build windows

package core

import (
	"fmt"
	"syscall"
	"time"
	"unicode/utf16"
	"unsafe"
)

const clipboardFormatUnicodeText = 13
const clipboardGlobalMoveable = 0x0002

var (
	clipboardUser32                = syscall.NewLazyDLL("user32.dll")
	clipboardKernel32              = syscall.NewLazyDLL("kernel32.dll")
	procOpenClipboard              = clipboardUser32.NewProc("OpenClipboard")
	procCloseClipboard             = clipboardUser32.NewProc("CloseClipboard")
	procEmptyClipboard             = clipboardUser32.NewProc("EmptyClipboard")
	procIsClipboardFormatAvailable = clipboardUser32.NewProc("IsClipboardFormatAvailable")
	procGetClipboardData           = clipboardUser32.NewProc("GetClipboardData")
	procSetClipboardData           = clipboardUser32.NewProc("SetClipboardData")
	procGlobalAlloc                = clipboardKernel32.NewProc("GlobalAlloc")
	procGlobalFree                 = clipboardKernel32.NewProc("GlobalFree")
	procGlobalLock                 = clipboardKernel32.NewProc("GlobalLock")
	procGlobalUnlock               = clipboardKernel32.NewProc("GlobalUnlock")
	procGlobalSize                 = clipboardKernel32.NewProc("GlobalSize")
	procRtlMoveMemory              = clipboardKernel32.NewProc("RtlMoveMemory")
)

func nativeClipboardGet(maxChars int, includeText bool) (JSONObject, error) {
	safeMax := clampInt(maxChars, 0, 200000)
	if err := nativeOpenClipboardWithRetry(); err != nil {
		return nil, err
	}
	defer procCloseClipboard.Call()

	available, _, _ := procIsClipboardFormatAvailable.Call(clipboardFormatUnicodeText)
	clipboard := JSONObject{"type": "text", "length": 0}
	if available == 0 {
		if includeText {
			clipboard["text"] = ""
		}
		return nativeClipboardPayload(clipboard), nil
	}

	handle, _, callErr := procGetClipboardData.Call(clipboardFormatUnicodeText)
	if handle == 0 {
		return nil, nativeClipboardCallError("GetClipboardData(CF_UNICODETEXT)", callErr)
	}

	data, _, callErr := procGlobalLock.Call(handle)
	if data == 0 {
		return nil, nativeClipboardCallError("GlobalLock(clipboard)", callErr)
	}
	defer procGlobalUnlock.Call(handle)

	size, _, _ := procGlobalSize.Call(handle)
	units := nativeClipboardUTF16Units(data, size)
	clipboard["length"] = len(units)
	if includeText {
		clipboard["text"] = string(utf16.Decode(nativeClipboardTruncateUnits(units, safeMax)))
	}
	return nativeClipboardPayload(clipboard), nil
}

func nativeClipboardSet(_ RuntimeEnv, text string) (JSONObject, error) {
	units := utf16.Encode([]rune(text))
	if len(units) > (int(^uint(0)>>1)/2)-1 {
		return nil, fmt.Errorf("clipboard text is too large")
	}
	if err := nativeOpenClipboardWithRetry(); err != nil {
		return nil, err
	}
	defer procCloseClipboard.Call()

	ok, _, callErr := procEmptyClipboard.Call()
	if ok == 0 {
		return nil, nativeClipboardCallError("EmptyClipboard", callErr)
	}

	byteSize := uintptr((len(units) + 1) * 2)
	handle, _, callErr := procGlobalAlloc.Call(clipboardGlobalMoveable, byteSize)
	if handle == 0 {
		return nil, nativeClipboardCallError("GlobalAlloc(clipboard)", callErr)
	}

	data, _, callErr := procGlobalLock.Call(handle)
	if data == 0 {
		procGlobalFree.Call(handle)
		return nil, nativeClipboardCallError("GlobalLock(clipboard)", callErr)
	}
	buffer := make([]uint16, len(units)+1)
	copy(buffer, units)
	procRtlMoveMemory.Call(data, uintptr(unsafe.Pointer(&buffer[0])), byteSize)
	procGlobalUnlock.Call(handle)

	set, _, callErr := procSetClipboardData.Call(clipboardFormatUnicodeText, handle)
	if set == 0 {
		procGlobalFree.Call(handle)
		return nil, nativeClipboardCallError("SetClipboardData(CF_UNICODETEXT)", callErr)
	}

	return JSONObject{"type": "text", "length": len(units)}, nil
}

func nativeOpenClipboardWithRetry() error {
	var lastErr error
	for attempt := 0; attempt < 5; attempt++ {
		ok, _, callErr := procOpenClipboard.Call(0)
		if ok != 0 {
			return nil
		}
		lastErr = callErr
		if attempt < 4 {
			time.Sleep(20 * time.Millisecond)
		}
	}
	return nativeClipboardCallError("OpenClipboard", lastErr)
}

func nativeClipboardUTF16Units(data uintptr, byteSize uintptr) []uint16 {
	if data == 0 || byteSize < 2 {
		return nil
	}
	maxUnits := byteSize / 2
	maxInt := uintptr(int(^uint(0) >> 1))
	if maxUnits > maxInt {
		maxUnits = maxInt
	}
	units := make([]uint16, int(maxUnits))
	procRtlMoveMemory.Call(uintptr(unsafe.Pointer(&units[0])), data, maxUnits*2)
	for index, unit := range units {
		if unit == 0 {
			return units[:index]
		}
	}
	return units
}

func nativeClipboardTruncateUnits(units []uint16, maxChars int) []uint16 {
	if maxChars <= 0 || len(units) == 0 {
		return nil
	}
	if len(units) <= maxChars {
		return units
	}
	truncated := units[:maxChars]
	last := truncated[len(truncated)-1]
	if last >= 0xD800 && last <= 0xDBFF {
		return truncated[:len(truncated)-1]
	}
	return truncated
}

func nativeClipboardPayload(clipboard JSONObject) JSONObject {
	return JSONObject{
		"ok":        true,
		"provider":  "windows-go",
		"mode":      "go-win32",
		"clipboard": clipboard,
	}
}

func nativeClipboardCallError(action string, err error) error {
	if err == nil {
		return fmt.Errorf("%s failed", action)
	}
	if errno, ok := err.(syscall.Errno); ok && errno == 0 {
		return fmt.Errorf("%s failed", action)
	}
	return fmt.Errorf("%s failed: %v", action, err)
}
