//go:build !windows

package core

import "errors"

func nativeWindowList(_ int, _ bool) (JSONObject, error) {
	return nil, errors.New("Go native window provider requires Windows.")
}

func nativeWindowActive() (JSONObject, error) {
	return nil, errors.New("Go native window provider requires Windows.")
}
