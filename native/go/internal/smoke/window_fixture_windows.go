//go:build windows

package smoke

import (
	"fmt"
	"os"
	"runtime"
	"sync/atomic"
	"syscall"
	"unsafe"
)

const (
	fixtureWSExTopmost        = 0x00000008
	fixtureWSOverlappedWindow = 0x00CF0000
	fixtureWSVisible          = 0x10000000
	fixtureWSChild            = 0x40000000
	fixtureWSVScroll          = 0x00200000
	fixtureWSBorder           = 0x00800000
	fixtureWSTabStop          = 0x00010000
	fixtureLBSNotify          = 0x0001
	fixtureCSHRedraw          = 0x0002
	fixtureCSVRedraw          = 0x0001
	fixtureSWShow             = 5
	fixtureSWMinimize         = 6
	fixtureWMDestroy          = 0x0002
	fixtureWMClose            = 0x0010
	fixtureWMCommand          = 0x0111
	fixtureWMTimer            = 0x0113
	fixtureWMLButtonUp        = 0x0202
	fixtureLBAddString        = 0x0180
	fixtureIDCArrow           = 32512
	fixtureListControlID      = 1001
	fixtureButtonControlID    = 1002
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
	fixtureSendMessageW     = fixtureUser32.NewProc("SendMessageW")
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
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()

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
		fixtureWindowWidth(options),
		fixtureWindowHeight(options),
		0,
		0,
		instance,
		0,
	)
	if window == 0 {
		return fmt.Errorf("CreateWindowExW failed: %v", callErr)
	}
	if options.UIAControls {
		if err := createFixtureUIAControls(window, instance, title); err != nil {
			fixtureDestroyWindow.Call(window)
			return err
		}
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
	case fixtureWMCommand:
		controlID := uint16(wParam & 0xffff)
		notification := uint16((wParam >> 16) & 0xffff)
		if controlID == fixtureButtonControlID && notification == 0 {
			if fixtureClicked.CompareAndSwap(false, true) {
				fmt.Fprintln(os.Stdout, "CLICKED")
			}
			fixtureDestroyWindow.Call(window)
			return 0
		}
		result, _, _ := fixtureDefWindowProcW.Call(window, uintptr(message), wParam, lParam)
		return result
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

func fixtureWindowWidth(options WindowFixtureOptions) uintptr {
	if options.UIAControls {
		return 460
	}
	return 360
}

func fixtureWindowHeight(options WindowFixtureOptions) uintptr {
	if options.UIAControls {
		return 300
	}
	return 180
}

func createFixtureUIAControls(parent uintptr, instance uintptr, title string) error {
	listClass, err := syscall.UTF16PtrFromString("LISTBOX")
	if err != nil {
		return err
	}
	emptyText, err := syscall.UTF16PtrFromString("")
	if err != nil {
		return err
	}
	list, _, callErr := fixtureCreateWindowExW.Call(
		0,
		uintptr(unsafe.Pointer(listClass)),
		uintptr(unsafe.Pointer(emptyText)),
		fixtureWSChild|fixtureWSVisible|fixtureWSVScroll|fixtureWSBorder|fixtureLBSNotify,
		16,
		16,
		410,
		160,
		parent,
		fixtureListControlID,
		instance,
		0,
	)
	if list == 0 {
		return fmt.Errorf("create UIA list fixture: %v", callErr)
	}
	for index := 0; index <= 80; index++ {
		item, itemErr := syscall.UTF16PtrFromString(fmt.Sprintf("Item %d", index))
		if itemErr != nil {
			return itemErr
		}
		fixtureSendMessageW.Call(list, fixtureLBAddString, 0, uintptr(unsafe.Pointer(item)))
	}

	buttonClass, err := syscall.UTF16PtrFromString("BUTTON")
	if err != nil {
		return err
	}
	buttonText, err := syscall.UTF16PtrFromString("Close " + title)
	if err != nil {
		return err
	}
	button, _, callErr := fixtureCreateWindowExW.Call(
		0,
		uintptr(unsafe.Pointer(buttonClass)),
		uintptr(unsafe.Pointer(buttonText)),
		fixtureWSChild|fixtureWSVisible|fixtureWSTabStop,
		16,
		192,
		410,
		36,
		parent,
		fixtureButtonControlID,
		instance,
		0,
	)
	if button == 0 {
		return fmt.Errorf("create UIA button fixture: %v", callErr)
	}
	return nil
}
