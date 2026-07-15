//go:build windows

package smoke

import (
	"fmt"
	"syscall"
	"unsafe"
)

const (
	processQueryLimitedInformation = 0x1000
	processVMRead                  = 0x0010
)

var (
	processKernel32        = syscall.NewLazyDLL("kernel32.dll")
	processPSAPI           = syscall.NewLazyDLL("psapi.dll")
	processOpenProcess     = processKernel32.NewProc("OpenProcess")
	processCloseHandle     = processKernel32.NewProc("CloseHandle")
	processGetProcessTimes = processKernel32.NewProc("GetProcessTimes")
	processGetMemoryInfo   = processPSAPI.NewProc("GetProcessMemoryInfo")
)

type processFileTime struct {
	LowDateTime  uint32
	HighDateTime uint32
}

type processMemoryCounters struct {
	Size                       uint32
	PageFaultCount             uint32
	PeakWorkingSetSize         uintptr
	WorkingSetSize             uintptr
	QuotaPeakPagedPoolUsage    uintptr
	QuotaPagedPoolUsage        uintptr
	QuotaPeakNonPagedPoolUsage uintptr
	QuotaNonPagedPoolUsage     uintptr
	PagefileUsage              uintptr
	PeakPagefileUsage          uintptr
}

func readProcessStats(pid int) (processStats, error) {
	handle, _, callErr := processOpenProcess.Call(processQueryLimitedInformation|processVMRead, 0, uintptr(pid))
	if handle == 0 {
		return processStats{}, fmt.Errorf("OpenProcess(%d) failed: %v", pid, callErr)
	}
	defer processCloseHandle.Call(handle)

	memory := processMemoryCounters{Size: uint32(unsafe.Sizeof(processMemoryCounters{}))}
	ok, _, callErr := processGetMemoryInfo.Call(handle, uintptr(unsafe.Pointer(&memory)), uintptr(memory.Size))
	if ok == 0 {
		return processStats{}, fmt.Errorf("GetProcessMemoryInfo(%d) failed: %v", pid, callErr)
	}

	var creation processFileTime
	var exit processFileTime
	var kernel processFileTime
	var user processFileTime
	ok, _, callErr = processGetProcessTimes.Call(
		handle,
		uintptr(unsafe.Pointer(&creation)),
		uintptr(unsafe.Pointer(&exit)),
		uintptr(unsafe.Pointer(&kernel)),
		uintptr(unsafe.Pointer(&user)),
	)
	if ok == 0 {
		return processStats{}, fmt.Errorf("GetProcessTimes(%d) failed: %v", pid, callErr)
	}

	return processStats{
		WorkingSetBytes: uint64(memory.WorkingSetSize),
		CPUSeconds:      processFileTimeSeconds(kernel) + processFileTimeSeconds(user),
	}, nil
}

func processFileTimeSeconds(value processFileTime) float64 {
	ticks := uint64(value.HighDateTime)<<32 | uint64(value.LowDateTime)
	return float64(ticks) / 10_000_000
}
