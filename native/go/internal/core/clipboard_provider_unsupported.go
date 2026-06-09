//go:build !windows

package core

import "errors"

func nativeClipboardGet(_ int, _ bool) (JSONObject, error) {
	return nil, errors.New("Go native clipboard provider requires Windows.")
}

func nativeClipboardSet(_ RuntimeEnv, _ string) (JSONObject, error) {
	return nil, errors.New("Go native clipboard provider requires Windows.")
}
