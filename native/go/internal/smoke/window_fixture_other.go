//go:build !windows

package smoke

import "fmt"

func RunFixtureWindow(options WindowFixtureOptions) error {
	return fmt.Errorf("Win32 smoke window is unsupported on this platform: %s", options.Title)
}
