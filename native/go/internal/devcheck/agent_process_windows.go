//go:build windows

package devcheck

import (
	"fmt"
	"syscall"
	"unsafe"
)

const (
	agentSessionTH32CSProcess               = 0x00000002
	agentSessionProcessQueryLimitedInfo     = 0x1000
	agentSessionProcessCommandLineInfoClass = 60
	agentSessionMaxProcessPath              = 32768
)

var (
	agentSessionKernel32                   = syscall.NewLazyDLL("kernel32.dll")
	agentSessionNtdll                      = syscall.NewLazyDLL("ntdll.dll")
	agentSessionCreateToolhelp32Snapshot   = agentSessionKernel32.NewProc("CreateToolhelp32Snapshot")
	agentSessionProcess32FirstW            = agentSessionKernel32.NewProc("Process32FirstW")
	agentSessionProcess32NextW             = agentSessionKernel32.NewProc("Process32NextW")
	agentSessionOpenProcess                = agentSessionKernel32.NewProc("OpenProcess")
	agentSessionQueryFullProcessImageNameW = agentSessionKernel32.NewProc("QueryFullProcessImageNameW")
	agentSessionCloseHandle                = agentSessionKernel32.NewProc("CloseHandle")
	agentSessionNtQueryInformationProcess  = agentSessionNtdll.NewProc("NtQueryInformationProcess")
)

type agentSessionProcessEntry32 struct {
	Size              uint32
	Usage             uint32
	ProcessID         uint32
	DefaultHeapID     uintptr
	ModuleID          uint32
	Threads           uint32
	ParentProcessID   uint32
	PriorityClassBase int32
	Flags             uint32
	ExeFile           [syscall.MAX_PATH]uint16
}

type agentSessionUnicodeString struct {
	Length        uint16
	MaximumLength uint16
	Buffer        *uint16
}

func agentSessionNativeProcessList() ([]map[string]any, string, error) {
	const source = "win32-native-process-snapshot"
	snapshot, _, callErr := agentSessionCreateToolhelp32Snapshot.Call(agentSessionTH32CSProcess, 0)
	if snapshot == ^uintptr(0) {
		return nil, source, fmt.Errorf("CreateToolhelp32Snapshot failed: %v", callErr)
	}
	defer agentSessionCloseHandle.Call(snapshot)

	entry := agentSessionProcessEntry32{Size: uint32(unsafe.Sizeof(agentSessionProcessEntry32{}))}
	ok, _, callErr := agentSessionProcess32FirstW.Call(snapshot, uintptr(unsafe.Pointer(&entry)))
	if ok == 0 {
		return nil, source, fmt.Errorf("Process32FirstW failed: %v", callErr)
	}

	processes := []map[string]any{}
	for {
		executableName := syscall.UTF16ToString(entry.ExeFile[:])
		executablePath, commandLine := agentSessionNativeProcessDetails(entry.ProcessID, executableName)
		processes = append(processes, map[string]any{
			"ProcessId":       int(entry.ProcessID),
			"ParentProcessId": int(entry.ParentProcessID),
			"ExecutablePath":  nullableString(executablePath),
			"CommandLine":     nullableString(commandLine),
		})

		entry = agentSessionProcessEntry32{Size: uint32(unsafe.Sizeof(agentSessionProcessEntry32{}))}
		next, _, _ := agentSessionProcess32NextW.Call(snapshot, uintptr(unsafe.Pointer(&entry)))
		if next == 0 {
			break
		}
	}
	return processes, source, nil
}

func agentSessionNativeProcessDetails(pid uint32, fallbackExecutable string) (string, string) {
	executablePath := fallbackExecutable
	handle, _, _ := agentSessionOpenProcess.Call(agentSessionProcessQueryLimitedInfo, 0, uintptr(pid))
	if handle == 0 {
		return executablePath, ""
	}
	defer agentSessionCloseHandle.Call(handle)

	buffer := make([]uint16, agentSessionMaxProcessPath)
	size := uint32(len(buffer))
	if ok, _, _ := agentSessionQueryFullProcessImageNameW.Call(
		handle,
		0,
		uintptr(unsafe.Pointer(&buffer[0])),
		uintptr(unsafe.Pointer(&size)),
	); ok != 0 && size > 0 && size <= uint32(len(buffer)) {
		executablePath = syscall.UTF16ToString(buffer[:size])
	}
	return executablePath, agentSessionNativeProcessCommandLine(handle)
}

func agentSessionNativeProcessCommandLine(handle uintptr) string {
	var required uint32
	agentSessionNtQueryInformationProcess.Call(
		handle,
		agentSessionProcessCommandLineInfoClass,
		0,
		0,
		uintptr(unsafe.Pointer(&required)),
	)
	if required < uint32(unsafe.Sizeof(agentSessionUnicodeString{})) {
		return ""
	}

	buffer := make([]byte, int(required)+2)
	status, _, _ := agentSessionNtQueryInformationProcess.Call(
		handle,
		agentSessionProcessCommandLineInfoClass,
		uintptr(unsafe.Pointer(&buffer[0])),
		uintptr(required),
		uintptr(unsafe.Pointer(&required)),
	)
	if int32(status) < 0 {
		return ""
	}

	value := (*agentSessionUnicodeString)(unsafe.Pointer(&buffer[0]))
	if value.Buffer == nil || value.Length == 0 || value.Length%2 != 0 {
		return ""
	}
	base := uintptr(unsafe.Pointer(&buffer[0]))
	end := base + uintptr(len(buffer))
	start := uintptr(unsafe.Pointer(value.Buffer))
	length := uintptr(value.Length)
	if start < base || start > end || length > end-start {
		return ""
	}
	return syscall.UTF16ToString(unsafe.Slice(value.Buffer, int(value.Length/2)))
}
