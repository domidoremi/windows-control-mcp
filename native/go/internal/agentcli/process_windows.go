//go:build windows

package agentcli

import (
	"syscall"
	"unsafe"
)

const (
	processQueryLimitedInformation = 0x1000
	stillActiveExitCode            = 259
	errorAccessDenied              = syscall.Errno(5)
)

var (
	kernel32DLL            = syscall.NewLazyDLL("kernel32.dll")
	procOpenProcess        = kernel32DLL.NewProc("OpenProcess")
	procGetExitCodeProcess = kernel32DLL.NewProc("GetExitCodeProcess")
	procCloseHandle        = kernel32DLL.NewProc("CloseHandle")
)

func isProcessAlive(pid int) bool {
	if pid <= 0 {
		return false
	}
	handle, _, err := procOpenProcess.Call(processQueryLimitedInformation, 0, uintptr(uint32(pid)))
	if handle == 0 {
		return err == errorAccessDenied
	}
	defer procCloseHandle.Call(handle)

	var exitCode uint32
	ok, _, _ := procGetExitCodeProcess.Call(handle, uintptr(unsafe.Pointer(&exitCode)))
	if ok == 0 {
		return false
	}
	return exitCode == stillActiveExitCode
}
