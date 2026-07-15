//go:build windows

package devcheck

import (
	"os"
	"testing"
)

func TestAgentSessionCheckContractNativeProcessList(t *testing.T) {
	processes, source, err := agentSessionNativeProcessList()
	if err != nil {
		t.Fatalf("native process list: %v", err)
	}
	if source != "win32-native-process-snapshot" {
		t.Fatalf("source = %q", source)
	}
	currentPID := os.Getpid()
	for _, process := range processes {
		if agentSessionInt(process["ProcessId"]) != currentPID {
			continue
		}
		if agentSessionString(process["ExecutablePath"]) == "" {
			t.Fatalf("current process executable path is empty: %#v", process)
		}
		if agentSessionString(process["CommandLine"]) == "" {
			t.Fatalf("current process command line is empty: %#v", process)
		}
		return
	}
	t.Fatalf("current process %d not found in %d entries", currentPID, len(processes))
}
