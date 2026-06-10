//go:build !windows

package core

import "errors"

func nativeUiaFind(_ JSONObject, _ int) (JSONObject, error) {
	return nil, errors.New("Go native UIA-compatible provider requires Windows.")
}

func nativeUiaInvoke(_ JSONObject, _ int) (JSONObject, error) {
	return nil, errors.New("Go native UIA-compatible action provider requires Windows.")
}

func nativeUiaScroll(_ JSONObject, _ string, _ int, _ int) (JSONObject, error) {
	return nil, errors.New("Go native UIA-compatible scroll provider requires Windows.")
}

func nativeUiaSetValue(_ JSONObject, _ string, _ int) (JSONObject, error) {
	return nil, errors.New("Go native UIA-compatible value provider requires Windows.")
}

func nativeUiaSelect(_ JSONObject, _ string, _ int) (JSONObject, error) {
	return nil, errors.New("Go native UIA-compatible selection provider requires Windows.")
}
