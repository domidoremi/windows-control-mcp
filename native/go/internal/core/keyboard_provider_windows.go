//go:build windows

package core

import (
	"fmt"
	"strings"
	"unicode/utf16"
	"unsafe"
)

type nativeKeybdInput struct {
	vk        uint16
	scan      uint16
	flags     uint32
	time      uint32
	extraInfo uintptr
}

type nativeKeySpec struct {
	vk       uint16
	extended bool
}

const (
	nativeInputKeyboard        = 1
	nativeKeyEventFExtendedKey = 0x0001
	nativeKeyEventFKeyUp       = 0x0002
	nativeKeyEventFUnicode     = 0x0004
	nativeVKBackspace          = 0x08
	nativeVKTab                = 0x09
	nativeVKReturn             = 0x0d
	nativeVKEscape             = 0x1b
	nativeVKSpace              = 0x20
	nativeVKPageUp             = 0x21
	nativeVKPageDown           = 0x22
	nativeVKEnd                = 0x23
	nativeVKHome               = 0x24
	nativeVKLeft               = 0x25
	nativeVKUp                 = 0x26
	nativeVKRight              = 0x27
	nativeVKDown               = 0x28
	nativeVKInsert             = 0x2d
	nativeVKDelete             = 0x2e
)

func nativeKeyboardType(text string) (JSONObject, error) {
	if err := nativeSendTextInput(text); err != nil {
		payload := nativeKeyboardActionError("permission_boundary", err.Error(), "type", text, "")
		return nil, &WindowsProviderError{Code: "permission_boundary", Message: stringValue(payload["message"], ""), Payload: payload}
	}
	return nativeKeyboardActionPayload("type", text, ""), nil
}

func nativeKeyboardKey(key string) (JSONObject, error) {
	if spec, ok := nativeKeyboardKeySpec(key); ok {
		if err := nativeSendVirtualKey(spec.vk, spec.extended); err != nil {
			payload := nativeKeyboardActionError("permission_boundary", err.Error(), "key", "", key)
			return nil, &WindowsProviderError{Code: "permission_boundary", Message: stringValue(payload["message"], ""), Payload: payload}
		}
		return nativeKeyboardActionPayload("key", "", key), nil
	}
	if len([]rune(key)) == 1 {
		if err := nativeSendTextInput(key); err != nil {
			payload := nativeKeyboardActionError("permission_boundary", err.Error(), "key", "", key)
			return nil, &WindowsProviderError{Code: "permission_boundary", Message: stringValue(payload["message"], ""), Payload: payload}
		}
		return nativeKeyboardActionPayload("key", "", key), nil
	}
	payload := nativeKeyboardActionError("validation_failed", "input.key received an unsupported key.", "key", "", key)
	return nil, &WindowsProviderError{Code: "validation_failed", Message: stringValue(payload["message"], ""), Payload: payload}
}

func nativeKeyboardKeySpec(key string) (nativeKeySpec, bool) {
	normalized := strings.ToLower(strings.TrimSpace(key))
	switch normalized {
	case "enter", "return":
		return nativeKeySpec{vk: nativeVKReturn}, true
	case "escape", "esc":
		return nativeKeySpec{vk: nativeVKEscape}, true
	case "tab":
		return nativeKeySpec{vk: nativeVKTab}, true
	case "backspace", "bksp":
		return nativeKeySpec{vk: nativeVKBackspace}, true
	case "delete", "del":
		return nativeKeySpec{vk: nativeVKDelete, extended: true}, true
	case "insert", "ins":
		return nativeKeySpec{vk: nativeVKInsert, extended: true}, true
	case "home":
		return nativeKeySpec{vk: nativeVKHome, extended: true}, true
	case "end":
		return nativeKeySpec{vk: nativeVKEnd, extended: true}, true
	case "pageup", "page-up":
		return nativeKeySpec{vk: nativeVKPageUp, extended: true}, true
	case "pagedown", "page-down":
		return nativeKeySpec{vk: nativeVKPageDown, extended: true}, true
	case "arrowup", "up":
		return nativeKeySpec{vk: nativeVKUp, extended: true}, true
	case "arrowdown", "down":
		return nativeKeySpec{vk: nativeVKDown, extended: true}, true
	case "arrowleft", "left":
		return nativeKeySpec{vk: nativeVKLeft, extended: true}, true
	case "arrowright", "right":
		return nativeKeySpec{vk: nativeVKRight, extended: true}, true
	case "space":
		return nativeKeySpec{vk: nativeVKSpace}, true
	default:
		return nativeKeySpec{}, false
	}
}

func nativeSendTextInput(text string) error {
	normalized := strings.ReplaceAll(strings.ReplaceAll(text, "\r\n", "\n"), "\r", "\n")
	inputs := []nativeInput{}
	for _, unit := range utf16.Encode([]rune(normalized)) {
		if unit == '\n' {
			inputs = appendKeyboardVirtualKey(inputs, nativeVKReturn, false)
			continue
		}
		inputs = appendKeyboardUnicode(inputs, unit)
	}
	return nativeSendInputEvents(inputs, "keyboard input")
}

func nativeSendVirtualKey(vk uint16, extended bool) error {
	inputs := appendKeyboardVirtualKey(nil, vk, extended)
	return nativeSendInputEvents(inputs, "keyboard key")
}

func appendKeyboardVirtualKey(inputs []nativeInput, vk uint16, extended bool) []nativeInput {
	flags := uint32(0)
	if extended {
		flags |= nativeKeyEventFExtendedKey
	}
	inputs = append(inputs, nativeKeyboardInput(vk, 0, flags))
	inputs = append(inputs, nativeKeyboardInput(vk, 0, flags|nativeKeyEventFKeyUp))
	return inputs
}

func appendKeyboardUnicode(inputs []nativeInput, unit uint16) []nativeInput {
	inputs = append(inputs, nativeKeyboardInput(0, unit, nativeKeyEventFUnicode))
	inputs = append(inputs, nativeKeyboardInput(0, unit, nativeKeyEventFUnicode|nativeKeyEventFKeyUp))
	return inputs
}

func nativeKeyboardInput(vk uint16, scan uint16, flags uint32) nativeInput {
	input := nativeInput{inputType: nativeInputKeyboard}
	keyboard := nativeKeybdInput{vk: vk, scan: scan, flags: flags}
	*(*nativeKeybdInput)(unsafe.Pointer(&input.mouse)) = keyboard
	return input
}

func nativeSendInputEvents(inputs []nativeInput, action string) error {
	if len(inputs) == 0 {
		return nil
	}
	sent, _, callErr := procSendInput.Call(
		uintptr(len(inputs)),
		uintptr(unsafe.Pointer(&inputs[0])),
		unsafe.Sizeof(nativeInput{}),
	)
	if sent != uintptr(len(inputs)) {
		return fmt.Errorf("Windows rejected %s: %v", action, callErr)
	}
	return nil
}

func nativeKeyboardActionPayload(action string, text string, key string) JSONObject {
	payload := JSONObject{
		"ok":                true,
		"provider":          "windows-go",
		"mode":              "go-win32",
		"action":            action,
		"keyboardInput":     true,
		"pointerMoved":      false,
		"foregroundChanged": false,
	}
	if action == "type" {
		payload["textLength"] = len(text)
	}
	if action == "key" {
		payload["key"] = key
	}
	return payload
}

func nativeKeyboardActionError(code string, message string, action string, text string, key string) JSONObject {
	payload := JSONObject{
		"ok":                false,
		"provider":          "windows-go",
		"mode":              "go-win32",
		"code":              code,
		"message":           message,
		"action":            action,
		"keyboardInput":     false,
		"pointerMoved":      false,
		"foregroundChanged": false,
	}
	if action == "type" {
		payload["textLength"] = len(text)
	}
	if action == "key" {
		payload["key"] = key
	}
	return payload
}
