//go:build !windows

package devcheck

import "fmt"

func agentSessionNativeProcessList() ([]map[string]any, string, error) {
	return nil, "", fmt.Errorf("process_inspection_unsupported_on_non_windows")
}
