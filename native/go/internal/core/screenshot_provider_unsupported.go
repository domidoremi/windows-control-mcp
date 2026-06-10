//go:build !windows

package core

import "errors"

func nativeScreenshotCapture(_ string, _ string) (JSONObject, error) {
	return nil, errors.New("Go native screenshot provider requires Windows.")
}
