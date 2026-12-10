//go:build windows

package core

import (
	"fmt"
	"image"
	"os"
	"path/filepath"
	"strings"
	"unsafe"
)

var (
	procPostMessageW   = user32.NewProc("PostMessageW")
	procPrintWindow    = user32.NewProc("PrintWindow")
	procScreenToClient = user32.NewProc("ScreenToClient")
	procGetClientRect  = user32.NewProc("GetClientRect")
)

const (
	nativeWMLButtonDown        = 0x0201
	nativeWMLButtonUp          = 0x0202
	nativeWMMouseWheel         = 0x020A
	nativeWMMouseHWheel        = 0x020E
	nativeMKLButton            = 0x0001
	nativeWheelDelta           = 120
	nativePWRenderFullContent  = 0x00000002
	nativeMaaCaptureMethod     = "maa-win32-background"
	nativeMaaInputMessageRoute = "PostMessageW"
)

func nativeMaaHealth() JSONObject {
	startedAt := NowMS()
	return JSONObject{
		"provider":  "maa",
		"status":    "available",
		"latencyMs": NowMS() - startedAt,
		"warnings":  []string{},
		"evidence": JSONObject{
			"mode":               "native",
			"binding":            "go-win32",
			"nativeLoaded":       true,
			"nativeStatus":       "go-win32-maa-provider",
			"nativeRuntime":      "go",
			"hasWin32Provider":   true,
			"hasWin32Controller": true,
			"hasTasker":          false,
			"hasResource":        false,
			"win32ScreencapMethods": JSONObject{
				"background":  "PrintWindow",
				"visibleCopy": "BitBlt",
			},
			"win32InputMethods": JSONObject{
				"postMessage": nativeMaaInputMessageRoute,
				"sendMessage": "SendMessageW",
			},
		},
	}
}

func nativeMaaResolveWindowRegion(query JSONObject) (JSONObject, error) {
	window, err := nativeMaaFindWindow(query)
	if err != nil {
		return nil, err
	}
	resolvedQuery := cloneObject(query)
	for _, key := range []string{"windowTitle", "className", "windowHandleHash"} {
		if value := stringValue(window[key], ""); value != "" {
			resolvedQuery[key] = value
		}
	}
	return maaWin32Target(resolvedQuery, "native"), nil
}

func nativeMaaFindWindow(query JSONObject) (JSONObject, error) {
	windowHandleHash := strings.TrimSpace(stringValue(query["windowHandleHash"], ""))
	title := strings.TrimSpace(firstNonEmpty(query["windowTitle"], query["windowName"], query["title"]))
	className := strings.TrimSpace(stringValue(query["className"], ""))
	if windowHandleHash == "" && title == "" && className == "" {
		return nil, &maaProviderError{
			code:    "validation_failed",
			message: "Maa native Win32 targets require windowHandleHash, windowTitle/windowName/title, or className.",
			evidence: JSONObject{
				"binding":           "go-win32",
				"mode":              "native",
				"titleProvided":     false,
				"classNameProvided": false,
				"hashProvided":      false,
				"rawHandleRedacted": true,
			},
		}
	}
	if windowHandleHash != "" {
		hwnd, ok, err := nativeFindWindowByHash(windowHandleHash)
		if err != nil {
			return nil, &maaProviderError{
				code:    "provider_unavailable",
				message: err.Error(),
				evidence: JSONObject{
					"binding":           "go-win32",
					"mode":              "native",
					"windowHandleHash":  windowHandleHash,
					"rawHandleRedacted": true,
				},
			}
		}
		if !ok {
			return nil, nativeMaaTargetNotFound(title, className, 0)
		}
		return nativeMaaWindowPayload(hwnd), nil
	}

	candidateCount := 0
	var matched uintptr
	if err := nativeEnumWindows(func(hwnd uintptr) bool {
		window, ok := nativeWindowInfo(hwnd)
		if !ok {
			return true
		}
		candidateCount++
		windowTitle := stringValue(window["title"], "")
		windowClass := nativeUiaClassName(hwnd)
		titleMatches := title == "" || windowTitle == title || strings.Contains(windowTitle, title)
		classMatches := className == "" || strings.EqualFold(windowClass, className)
		if titleMatches && classMatches {
			matched = hwnd
			return false
		}
		return true
	}); err != nil {
		return nil, &maaProviderError{
			code:    "provider_unavailable",
			message: err.Error(),
			evidence: JSONObject{
				"binding":           "go-win32",
				"mode":              "native",
				"title":             title,
				"className":         className,
				"rawHandleRedacted": true,
			},
		}
	}
	if matched == 0 {
		return nil, nativeMaaTargetNotFound(title, className, candidateCount)
	}
	return nativeMaaWindowPayload(matched), nil
}

func nativeMaaTargetNotFound(title string, className string, candidateCount int) error {
	return &maaProviderError{
		code:    "target_not_found",
		message: "Maa native Win32 window query did not match a current desktop window.",
		evidence: JSONObject{
			"binding":           "go-win32",
			"mode":              "native",
			"title":             title,
			"className":         className,
			"candidateCount":    candidateCount,
			"rawHandleRedacted": true,
		},
	}
}

func nativeMaaWindowPayload(hwnd uintptr) JSONObject {
	window, _ := nativeWindowInfo(hwnd)
	return JSONObject{
		"windowHandleHash": stringValue(window["handleHash"], ""),
		"windowTitle":      stringValue(window["title"], ""),
		"className":        nativeUiaClassName(hwnd),
		"bounds":           nullable(window["bounds"]),
		"windowState":      nullable(window["windowState"]),
	}
}

func nativeMaaCapture(target JSONObject, outputPath string) (JSONObject, error) {
	hwnd, windowHandleHash, err := nativeMaaTargetWindow(target, "capture")
	if err != nil {
		return nil, err
	}
	rect, rectOK := nativeWindowRect(hwnd)
	if !rectOK {
		return nil, nativeMaaProviderUnavailable("GetWindowRect failed for Maa native capture.", windowHandleHash, JSONObject{})
	}
	width := int(rect.right - rect.left)
	height := int(rect.bottom - rect.top)
	if width < 1 {
		width = 1
	}
	if height < 1 {
		height = 1
	}
	if err := os.MkdirAll(filepath.Dir(outputPath), 0o755); err != nil {
		return nil, err
	}
	if err := nativeMaaPrintWindowPNG(hwnd, width, height, outputPath); err != nil {
		return nil, nativeMaaProviderUnavailable("Maa native Win32 background capture failed.", windowHandleHash, JSONObject{"error": err.Error()})
	}
	fileInfo, err := os.Stat(outputPath)
	if err != nil {
		return nil, err
	}
	minimized, _, _ := procIsIconic.Call(hwnd)
	windowState := "visible"
	if minimized != 0 {
		windowState = "minimized"
	}
	return JSONObject{
		"provider":         "maa",
		"mode":             "native",
		"captureMethod":    nativeMaaCaptureMethod,
		"captureReliable":  true,
		"fallbackRequired": false,
		"windowState":      windowState,
		"path":             outputPath,
		"targetId":         target["targetId"],
		"bytes":            fileInfo.Size(),
		"width":            width,
		"height":           height,
		"windowHandleHash": windowHandleHash,
	}, nil
}

func nativeMaaPrintWindowPNG(hwnd uintptr, width int, height int, outputPath string) error {
	screenDC, _, callErr := procGetDC.Call(0)
	if screenDC == 0 {
		return nativeScreenshotCallError("GetDC", callErr)
	}
	defer procReleaseDC.Call(0, screenDC)

	memoryDC, _, callErr := procCreateCompatibleDC.Call(screenDC)
	if memoryDC == 0 {
		return nativeScreenshotCallError("CreateCompatibleDC", callErr)
	}
	defer procDeleteDC.Call(memoryDC)

	info := nativeBitmapInfo{}
	info.header.size = uint32(unsafe.Sizeof(info.header))
	info.header.width = int32(width)
	info.header.height = -int32(height)
	info.header.planes = nativeBitmapPlanes
	info.header.bitCount = nativeBitmapBitSize
	info.header.compression = nativeBIRGB
	info.header.sizeImage = uint32(width * height * 4)

	var bits uintptr
	bitmap, _, callErr := procCreateDIBSection.Call(
		memoryDC,
		uintptr(unsafe.Pointer(&info)),
		nativeDIBRGBColors,
		uintptr(unsafe.Pointer(&bits)),
		0,
		0,
	)
	if bitmap == 0 || bits == 0 {
		return nativeScreenshotCallError("CreateDIBSection", callErr)
	}
	defer procDeleteObject.Call(bitmap)

	previous, _, _ := procSelectObject.Call(memoryDC, bitmap)
	if previous == 0 {
		return nativeScreenshotCallError("SelectObject(bitmap)", nil)
	}
	defer procSelectObject.Call(memoryDC, previous)

	ok, _, callErr := procPrintWindow.Call(hwnd, memoryDC, nativePWRenderFullContent)
	if ok == 0 {
		ok, _, callErr = procPrintWindow.Call(hwnd, memoryDC, 0)
	}
	if ok == 0 {
		return nativeScreenshotCallError("PrintWindow", callErr)
	}
	procGdiFlush.Call()

	source := unsafe.Slice((*byte)(unsafe.Pointer(bits)), width*height*4)
	imageBuffer := image.NewRGBA(image.Rect(0, 0, width, height))
	for pixel := 0; pixel < width*height; pixel++ {
		sourceIndex := pixel * 4
		destIndex := pixel * 4
		imageBuffer.Pix[destIndex] = source[sourceIndex+2]
		imageBuffer.Pix[destIndex+1] = source[sourceIndex+1]
		imageBuffer.Pix[destIndex+2] = source[sourceIndex]
		imageBuffer.Pix[destIndex+3] = 0xff
	}
	return nativeWritePNG(outputPath, imageBuffer)
}

func nativeMaaClick(target JSONObject) (JSONObject, error) {
	hwnd, windowHandleHash, err := nativeMaaTargetWindow(target, "click")
	if err != nil {
		return nil, err
	}
	point := maaCenterOfBounds(objectValue(target["bounds"]))
	clientPt, clientRect, err := nativeMaaScreenToClientPoint(hwnd, point)
	if err != nil {
		return nil, nativeMaaProviderUnavailable(err.Error(), windowHandleHash, JSONObject{
			"action": "click",
			"point":  point,
		})
	}
	clientPoint := JSONObject{"x": int(clientPt.x), "y": int(clientPt.y)}
	if !nativeMaaValidateClientPoint(clientPt, clientRect) {
		return nil, &maaProviderError{
			code:    "validation_failed",
			message: "Maa native click point falls outside the target window client area.",
			evidence: JSONObject{
				"binding":           "go-win32",
				"mode":              "native",
				"action":            "click",
				"targetId":          target["targetId"],
				"point":             point,
				"clientPoint":       clientPoint,
				"clientBounds":      nativeBounds(clientRect),
				"pointerMoved":      false,
				"foregroundChanged": false,
				"rawHandleRedacted": true,
			},
		}
	}
	lParam := nativeMaaLParam(int(clientPt.x), int(clientPt.y))
	down, _, _ := procPostMessageW.Call(hwnd, nativeWMLButtonDown, nativeMKLButton, lParam)
	up, _, _ := procPostMessageW.Call(hwnd, nativeWMLButtonUp, 0, lParam)
	if down == 0 || up == 0 {
		return nil, nativeMaaPermissionBoundary("Maa native PostMessage click was rejected by the target window.", target, JSONObject{"point": point, "clientPoint": clientPoint})
	}
	return JSONObject{
		"route":             "maa",
		"mode":              "native",
		"action":            "click",
		"targetId":          target["targetId"],
		"pointerMoved":      false,
		"foregroundChanged": false,
		"win32Message":      nativeMaaInputMessageRoute,
		"point":             point,
		"clientPoint":       clientPoint,
	}, nil
}

func nativeMaaScreenToClientPoint(hwnd uintptr, screenPoint JSONObject) (nativePoint, nativeRect, error) {
	pt := nativePoint{
		x: int32(int(numberValue(screenPoint["x"], 0))),
		y: int32(int(numberValue(screenPoint["y"], 0))),
	}
	if ok, _, _ := procScreenToClient.Call(hwnd, uintptr(unsafe.Pointer(&pt))); ok == 0 {
		return nativePoint{}, nativeRect{}, fmt.Errorf("ScreenToClient failed for Maa native click target")
	}
	var clientRect nativeRect
	if ok, _, _ := procGetClientRect.Call(hwnd, uintptr(unsafe.Pointer(&clientRect))); ok == 0 {
		return nativePoint{}, nativeRect{}, fmt.Errorf("GetClientRect failed for Maa native click target")
	}
	return pt, clientRect, nil
}

func nativeMaaValidateClientPoint(pt nativePoint, clientRect nativeRect) bool {
	if clientRect.right <= clientRect.left || clientRect.bottom <= clientRect.top {
		return false
	}
	return pt.x >= clientRect.left && pt.x < clientRect.right && pt.y >= clientRect.top && pt.y < clientRect.bottom
}

func nativeMaaScroll(target JSONObject, direction string, amount int) (JSONObject, error) {
	hwnd, _, err := nativeMaaTargetWindow(target, "scroll")
	if err != nil {
		return nil, err
	}
	step := clampInt(amount, 1, 20) * nativeWheelDelta
	dx := 0
	dy := 0
	message := nativeWMMouseWheel
	switch strings.ToLower(strings.TrimSpace(direction)) {
	case "up":
		dy = step
	case "down":
		dy = -step
	case "left":
		dx = step
		message = nativeWMMouseHWheel
	case "right":
		dx = -step
		message = nativeWMMouseHWheel
	default:
		return nil, &maaProviderError{
			code:    "validation_failed",
			message: "Unsupported Maa native scroll direction: " + direction,
			evidence: JSONObject{
				"mode":      "native",
				"direction": direction,
			},
		}
	}
	delta := dy
	if message == nativeWMMouseHWheel {
		delta = dx
	}
	point := maaCenterOfBounds(objectValue(target["bounds"]))
	x := int(numberValue(point["x"], 0))
	y := int(numberValue(point["y"], 0))
	ok, _, _ := procPostMessageW.Call(hwnd, uintptr(message), nativeMaaWheelWParam(delta), nativeMaaLParam(x, y))
	if ok == 0 {
		return nil, nativeMaaPermissionBoundary("Maa native PostMessage scroll was rejected by the target window.", target, JSONObject{"wheelDelta": JSONObject{"dx": dx, "dy": dy}})
	}
	return JSONObject{
		"route":             "maa",
		"mode":              "native",
		"action":            "scroll",
		"targetId":          target["targetId"],
		"direction":         direction,
		"amount":            clampInt(amount, 1, 20),
		"pointerMoved":      false,
		"foregroundChanged": false,
		"win32Message":      nativeMaaInputMessageRoute,
		"wheelDelta":        JSONObject{"dx": dx, "dy": dy},
	}, nil
}

func nativeMaaTargetWindow(target JSONObject, action string) (uintptr, string, error) {
	maa := objectValue(target["maa"])
	windowHandleHash := strings.TrimSpace(firstNonEmpty(target["windowHandleHash"], maa["windowHandleHash"]))
	if windowHandleHash == "" {
		return 0, "", &maaProviderError{
			code:    "validation_failed",
			message: "Maa native " + action + " requires a resolved windowHandleHash.",
			evidence: JSONObject{
				"mode":              "native",
				"targetId":          target["targetId"],
				"rawHandleRedacted": true,
			},
		}
	}
	hwnd, ok, err := nativeFindWindowByHash(windowHandleHash)
	if err != nil {
		return 0, windowHandleHash, nativeMaaProviderUnavailable(err.Error(), windowHandleHash, JSONObject{"action": action})
	}
	if !ok {
		return 0, windowHandleHash, &maaProviderError{
			code:    "target_not_found",
			message: "Maa native target window is no longer available.",
			evidence: JSONObject{
				"mode":              "native",
				"action":            action,
				"windowHandleHash":  windowHandleHash,
				"rawHandleRedacted": true,
			},
		}
	}
	return hwnd, windowHandleHash, nil
}

func nativeMaaProviderUnavailable(message string, windowHandleHash string, evidence JSONObject) error {
	payload := JSONObject{
		"binding":           "go-win32",
		"mode":              "native",
		"windowHandleHash":  nullableString(windowHandleHash),
		"captureReliable":   false,
		"fallbackRequired":  true,
		"rawHandleRedacted": true,
	}
	addObjectFields(payload, evidence)
	return &maaProviderError{code: "provider_unavailable", message: message, evidence: payload}
}

func nativeMaaPermissionBoundary(message string, target JSONObject, evidence JSONObject) error {
	payload := JSONObject{
		"binding":           "go-win32",
		"mode":              "native",
		"targetId":          target["targetId"],
		"pointerMoved":      false,
		"foregroundChanged": false,
		"rawHandleRedacted": true,
	}
	addObjectFields(payload, evidence)
	return &maaProviderError{code: "permission_boundary", message: message, evidence: payload}
}

func nativeMaaLParam(x int, y int) uintptr {
	return uintptr(uint32(uint16(int16(x))) | uint32(uint16(int16(y)))<<16)
}

func nativeMaaWheelWParam(delta int) uintptr {
	return uintptr(uint32(uint16(int16(delta))) << 16)
}
