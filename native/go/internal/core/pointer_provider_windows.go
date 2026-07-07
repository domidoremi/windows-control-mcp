//go:build windows

package core

import (
	"fmt"
	"unsafe"
)

type nativePoint struct {
	x int32
	y int32
}

type nativeMouseInput struct {
	dx        int32
	dy        int32
	mouseData uint32
	flags     uint32
	time      uint32
	extraInfo uintptr
}

type nativeInput struct {
	inputType uint32
	mouse     nativeMouseInput
}

var (
	procGetCursorPos = user32.NewProc("GetCursorPos")
	procSetCursorPos = user32.NewProc("SetCursorPos")
	procSendInput    = user32.NewProc("SendInput")
)

const (
	nativeInputMouse          = 0
	nativeMouseEventFLeftDown = 0x0002
	nativeMouseEventFLeftUp   = 0x0004
)

func nativePointerMove(x int, y int) (JSONObject, error) {
	before, beforeOK := nativeCursorPosition()
	ok, _, callErr := procSetCursorPos.Call(uintptr(int32(x)), uintptr(int32(y)))
	if ok == 0 {
		payload := nativePointerActionError("permission_boundary", "Windows rejected pointer movement.", "move", x, y)
		return nil, &WindowsProviderError{Code: "permission_boundary", Message: stringValue(payload["message"], ""), Payload: payload}
	}
	after, afterOK := nativeCursorPosition()
	if !beforeOK {
		before = after
	}
	if !afterOK {
		return nil, fmt.Errorf("GetCursorPos failed after SetCursorPos: %v", callErr)
	}
	return nativePointerActionPayload("move", x, y, before, after, false), nil
}

func nativePointerClick(x int, y int) (JSONObject, error) {
	before, beforeOK := nativeCursorPosition()
	ok, _, callErr := procSetCursorPos.Call(uintptr(int32(x)), uintptr(int32(y)))
	if ok == 0 {
		payload := nativePointerActionError("permission_boundary", "Windows rejected pointer movement.", "click", x, y)
		return nil, &WindowsProviderError{Code: "permission_boundary", Message: stringValue(payload["message"], ""), Payload: payload}
	}
	if !beforeOK {
		before = nativePoint{x: int32(x), y: int32(y)}
	}
	if err := nativeSendLeftClick(); err != nil {
		payload := nativePointerActionError("permission_boundary", err.Error(), "click", x, y)
		return nil, &WindowsProviderError{Code: "permission_boundary", Message: stringValue(payload["message"], ""), Payload: payload}
	}
	after, afterOK := nativeCursorPosition()
	if !afterOK {
		return nil, fmt.Errorf("GetCursorPos failed after pointer click: %v", callErr)
	}
	return nativePointerActionPayload("click", x, y, before, after, true), nil
}

func nativeCursorPosition() (nativePoint, bool) {
	var point nativePoint
	ok, _, _ := procGetCursorPos.Call(uintptr(unsafe.Pointer(&point)))
	return point, ok != 0
}

func nativeSendLeftClick() error {
	inputs := []nativeInput{
		{inputType: nativeInputMouse, mouse: nativeMouseInput{flags: nativeMouseEventFLeftDown}},
		{inputType: nativeInputMouse, mouse: nativeMouseInput{flags: nativeMouseEventFLeftUp}},
	}
	sent, _, callErr := procSendInput.Call(
		uintptr(len(inputs)),
		uintptr(unsafe.Pointer(&inputs[0])),
		unsafe.Sizeof(nativeInput{}),
	)
	if sent != uintptr(len(inputs)) {
		return fmt.Errorf("Windows rejected pointer click input: %v", callErr)
	}
	return nil
}

func nativePointerActionPayload(action string, x int, y int, before nativePoint, after nativePoint, pointerClicked bool) JSONObject {
	return JSONObject{
		"ok":                true,
		"provider":          "windows-go",
		"mode":              "go-win32",
		"action":            action,
		"x":                 x,
		"y":                 y,
		"from":              JSONObject{"x": int(before.x), "y": int(before.y)},
		"position":          JSONObject{"x": int(after.x), "y": int(after.y)},
		"pointerMoved":      before.x != after.x || before.y != after.y,
		"pointerClicked":    pointerClicked,
		"foregroundChanged": false,
		"keyboardInput":     false,
	}
}

func nativePointerActionError(code string, message string, action string, x int, y int) JSONObject {
	return JSONObject{
		"ok":                false,
		"provider":          "windows-go",
		"mode":              "go-win32",
		"code":              code,
		"message":           message,
		"action":            action,
		"x":                 x,
		"y":                 y,
		"pointerMoved":      false,
		"pointerClicked":    false,
		"foregroundChanged": false,
		"keyboardInput":     false,
	}
}
