//go:build windows

package core

import (
	"fmt"
	"image"
	"image/color"
	"image/png"
	"os"
	"path/filepath"
	"syscall"
	"unsafe"
)

type nativeBitmapInfoHeader struct {
	size          uint32
	width         int32
	height        int32
	planes        uint16
	bitCount      uint16
	compression   uint32
	sizeImage     uint32
	xPelsPerMeter int32
	yPelsPerMeter int32
	clrUsed       uint32
	clrImportant  uint32
}

type nativeBitmapInfo struct {
	header nativeBitmapInfoHeader
	colors [1]uint32
}

var (
	gdi32                  = syscall.NewLazyDLL("gdi32.dll")
	procGetDC              = user32.NewProc("GetDC")
	procReleaseDC          = user32.NewProc("ReleaseDC")
	procCreateCompatibleDC = gdi32.NewProc("CreateCompatibleDC")
	procDeleteDC           = gdi32.NewProc("DeleteDC")
	procCreateDIBSection   = gdi32.NewProc("CreateDIBSection")
	procSelectObject       = gdi32.NewProc("SelectObject")
	procDeleteObject       = gdi32.NewProc("DeleteObject")
	procBitBlt             = gdi32.NewProc("BitBlt")
	procGdiFlush           = gdi32.NewProc("GdiFlush")
)

const (
	nativeSRCCOPY       = 0x00CC0020
	nativeCAPTUREBLT    = 0x40000000
	nativeBIRGB         = 0
	nativeDIBRGBColors  = 0
	nativeBitmapPlanes  = 1
	nativeBitmapBitSize = 32
)

func nativeScreenshotCapture(windowHandleHash string, outputPath string) (JSONObject, error) {
	hwnd, ok, err := nativeFindWindowByHash(windowHandleHash)
	if err != nil {
		return nil, err
	}
	if !ok {
		payload := nativeScreenshotError("target_not_found", "windowHandleHash did not match a current top-level window.", windowHandleHash)
		return nil, &WindowsProviderError{Code: "target_not_found", Message: stringValue(payload["message"], ""), Payload: payload}
	}

	rect, rectOK := nativeWindowRect(hwnd)
	if !rectOK {
		return nil, nativeScreenshotCallError("GetWindowRect", nil)
	}
	minimized, _, _ := procIsIconic.Call(hwnd)
	left := int(rect.left)
	top := int(rect.top)
	width := int(rect.right - rect.left)
	height := int(rect.bottom - rect.top)
	if width < 0 {
		width = 0
	}
	if height < 0 {
		height = 0
	}

	if err := os.MkdirAll(filepath.Dir(outputPath), 0o755); err != nil {
		return nil, err
	}

	captureMethod := "desktop-copy-from-screen-target-visible"
	windowState := "visible"
	if minimized != 0 {
		captureMethod = "minimized-window-metadata-only"
		windowState = "minimized"
		if err := nativeWriteTransparentPNG(outputPath); err != nil {
			return nil, err
		}
		return nativeScreenshotPayload(outputPath, windowHandleHash, left, top, width, height, captureMethod, windowState)
	}

	captureWidth := width
	captureHeight := height
	if captureWidth < 1 {
		captureWidth = 1
	}
	if captureHeight < 1 {
		captureHeight = 1
	}
	if err := nativeCaptureScreenRectPNG(left, top, captureWidth, captureHeight, outputPath); err != nil {
		return nil, err
	}
	return nativeScreenshotPayload(outputPath, windowHandleHash, left, top, captureWidth, captureHeight, captureMethod, windowState)
}

func nativeCaptureScreenRectPNG(left int, top int, width int, height int, outputPath string) error {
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

	ok, _, callErr := procBitBlt.Call(
		memoryDC,
		0,
		0,
		uintptr(width),
		uintptr(height),
		screenDC,
		uintptr(int32(left)),
		uintptr(int32(top)),
		nativeSRCCOPY|nativeCAPTUREBLT,
	)
	if ok == 0 {
		return nativeScreenshotCallError("BitBlt", callErr)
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

func nativeWriteTransparentPNG(outputPath string) error {
	imageBuffer := image.NewRGBA(image.Rect(0, 0, 1, 1))
	imageBuffer.SetRGBA(0, 0, color.RGBA{R: 0, G: 0, B: 0, A: 0})
	return nativeWritePNG(outputPath, imageBuffer)
}

func nativeWritePNG(outputPath string, imageBuffer image.Image) error {
	file, err := os.Create(outputPath)
	if err != nil {
		return err
	}
	defer file.Close()
	return png.Encode(file, imageBuffer)
}

func nativeScreenshotPayload(outputPath string, windowHandleHash string, left int, top int, width int, height int, captureMethod string, windowState string) (JSONObject, error) {
	fileInfo, err := os.Stat(outputPath)
	if err != nil {
		return nil, err
	}
	return JSONObject{
		"ok":               true,
		"provider":         "windows-go",
		"mode":             "go-win32",
		"path":             outputPath,
		"bytes":            fileInfo.Size(),
		"width":            width,
		"height":           height,
		"left":             left,
		"top":              top,
		"captureMethod":    captureMethod,
		"captureReliable":  false,
		"fallbackRequired": true,
		"windowState":      windowState,
		"windowHandleHash": windowHandleHash,
		"windowsStatus":    "available",
	}, nil
}

func nativeScreenshotError(code string, message string, windowHandleHash string) JSONObject {
	return JSONObject{
		"ok":               false,
		"provider":         "windows-go",
		"mode":             "go-win32",
		"code":             code,
		"message":          message,
		"captureMethod":    "none",
		"captureReliable":  false,
		"fallbackRequired": true,
		"windowHandleHash": windowHandleHash,
		"windowsStatus":    "available",
	}
}

func nativeScreenshotCallError(action string, err error) error {
	if err == nil {
		return fmt.Errorf("%s failed", action)
	}
	if errno, ok := err.(syscall.Errno); ok && errno == 0 {
		return fmt.Errorf("%s failed", action)
	}
	return fmt.Errorf("%s failed: %v", action, err)
}
