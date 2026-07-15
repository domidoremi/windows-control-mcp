//go:build !windows

package smoke

import "fmt"

func readProcessStats(pid int) (processStats, error) {
	return processStats{}, fmt.Errorf("process resource sampling is unsupported on this platform: pid=%d", pid)
}
