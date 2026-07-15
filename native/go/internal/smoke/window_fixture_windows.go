//go:build windows

package smoke

import (
	"fmt"
	"os"
	"sync/atomic"
	"syscall"
	"unsafe"
)

const (
	fixtureWSExTopmost        = 0x00000008
	fixtureWSOverlappedWindow = 0x00CF0000
	fixtureWSVisible          = 0x10000000
	fixtureCSHRedraw          = 0x0002
	fixtureCSVRedraw          = 0x0001
	fixtureSWShow             = 5
	fixtureSWMinimize         = 6
	fixtureWMDestroy          = 0x0002
	fixtureWMClose            = 0x0010
	fixtureWMTimer            = 0x0113
	fixtureWMLButtonUp        = 0x0202
	fixtureIDCArrow           = 32512
)

var (
	fixtureUser32           = syscall.NewLazyDLL("user32.dll")
	fixtureGDI32            = syscall.NewLazyDLL("gdi32.dll")
	fixtureKernel32         = syscall.NewLazyDLL("kernel32.dll")
	fixtureRegisterClassExW = fixtureUser32.NewProc("RegisterClassExW")
	fixtureUnregisterClassW = fixtureUser32.NewProc("UnregisterClassW")
	fixtureCreateWindowExW  = fixtureUser32.NewProc("CreateWindowExW")
	fixtureDefWindowProcW   = fixtureUser32.NewProc("DefWindowProcW")
	fixtureDestroyWindow    = fixtureUser32.NewProc("DestroyWindow")
	fixtureDispatchMessageW = fixtureUser32.NewProc("DispatchMessageW")
	fixtureGetMessageW      = fixtureUser32.NewProc("GetMessageW")
	fixtureLoadCursorW      = fixtureUser32.NewProc("LoadCursorW")
	fixturePostQuitMessage  = fixtureUser32.NewProc("PostQuitMessage")
	fixtureSetTimer         = fixtureUser32.NewProc("SetTimer")
	fixtureShowWindow       = fixtureUser32.NewProc("ShowWindow")
	fixtureTranslateMessage = fixtureUser32.NewProc("TranslateMessage")
	fixtureUpdateWindow     = fixtureUser32.NewProc("UpdateWindow")
	fixtureCreateSolidBrush = fixtureGDI32.NewProc("CreateSolidBrush")
	fixtureDeleteObject     = fixtureGDI32.NewProc("DeleteObject")
	fixtureGetModuleHandleW = fixtureKernel32.NewProc("GetModuleHandleW")
	fixtureClicked          atomic.Bool
)

type fixtureWindowClass struct {
	Size        uint32
	Style       uint32
	WindowProc  uintptr
	ClassExtra  int32
	WindowExtra int32
	Instance    uintptr
	Icon        uintptr
	Cursor      uintptr
	Background  uintptr
	MenuName    *uint16
	ClassName   *uint16
	SmallIcon   uintptr
}

type fixturePoint struct {
	X int32
	Y int32
}

type fixtureMessage struct {
	Window  uintptr
	Message uint32
	WParam  uintptr
	LParam  uintptr
	Time    uint32
	Point   fixturePoint
	Private uint32
}

func RunFixtureWindow(options WindowFixtureOptions) error {
	title := options.Title
	className, err := syscall.UTF16PtrFromString(fmt.Sprintf("WindowsControlMcpSmoke_%d", os.Getpid()))
	if err != nil {
		return err
	}
	titleText, err := syscall.UTF16PtrFromString(title)
	if err != nil {
		return err
	}
	instance, _, callErr := fixtureGetModuleHandleW.Call(0)
	if instance == 0 {
		return fmt.Errorf("GetModuleHandleW failed: %v", callErr)
	}
	cursor, _, _ := fixtureLoadCursorW.Call(0, fixtureIDCArrow)
	brush, _, callErr := fixtureCreateSolidBrush.Call(uintptr(36 | 82<<8 | 118<<16))
	if brush == 0 {
		return fmt.Errorf("CreateSolidBrush failed: %v", callErr)
	}
	defer fixtureDeleteObject.Call(brush)

	fixtureClicked.Store(false)
	windowProc := syscall.NewCallback(fixtureWindowProc)
	class := fixtureWindowClass{
		Style:      fixtureCSHRedraw | fixtureCSVRedraw,
		WindowProc: windowProc,
		Instance:   instance,
		Cursor:     cursor,
		Background: brush,
		ClassName:  className,
	}
	class.Size = uint32(unsafe.Sizeof(class))
	atom, _, callErr := fixtureRegisterClassExW.Call(uintptr(unsafe.Pointer(&class)))
	if atom == 0 {
		return fmt.Errorf("RegisterClassExW failed: %v", callErr)
	}
	defer fixtureUnregisterClassW.Call(uintptr(unsafe.Pointer(className)), instance)

	window, _, callErr := fixtureCreateWindowExW.Call(
		fixtureWSExTopmost,
		uintptr(unsafe.Pointer(className)),
		uintptr(unsafe.Pointer(titleText)),
		fixtureWSOverlappedWindow|fixtureWSVisible,
		200,
		200,
		360,
		180,
		0,
		0,
		instance,
		0,
	)
	if window == 0 {
		return fmt.Errorf("CreateWindowExW failed: %v", callErr)
	}
	fixtureShowWindow.Call(window, fixtureSWShow)
	fixtureUpdateWindow.Call(window)
	if options.Minimized {
		fixtureShowWindow.Call(window, fixtureSWMinimize)
	}
	fixtureSetTimer.Call(window, 1, 60000, 0)
	fmt.Fprintln(os.Stdout, "READY")

	var message fixtureMessage
	for {
		result, _, callErr := fixtureGetMessageW.Call(uintptr(unsafe.Pointer(&message)), 0, 0, 0)
		if int32(result) == -1 {
			return fmt.Errorf("GetMessageW failed: %v", callErr)
		}
		if result == 0 {
			break
		}
		fixtureTranslateMessage.Call(uintptr(unsafe.Pointer(&message)))
		fixtureDispatchMessageW.Call(uintptr(unsafe.Pointer(&message)))
	}
	fmt.Fprintln(os.Stdout, "CLOSED")
	return nil
}

func fixtureWindowProc(window uintptr, message uint32, wParam uintptr, lParam uintptr) uintptr {
	switch message {
	case fixtureWMLButtonUp:
		if fixtureClicked.CompareAndSwap(false, true) {
			fmt.Fprintln(os.Stdout, "CLICKED")
		}
		fixtureDestroyWindow.Call(window)
		return 0
	case fixtureWMTimer, fixtureWMClose:
		fixtureDestroyWindow.Call(window)
		return 0
	case fixtureWMDestroy:
		fixturePostQuitMessage.Call(0)
		return 0
	default:
		result, _, _ := fixtureDefWindowProcW.Call(window, uintptr(message), wParam, lParam)
		return result
	}
}
