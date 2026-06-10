//go:build !windows

package core

import "errors"

func nativePointerMove(_ int, _ int) (JSONObject, error) {
	return nil, errors.New("Go native pointer provider requires Windows.")
}

func nativePointerClick(_ int, _ int) (JSONObject, error) {
	return nil, errors.New("Go native pointer provider requires Windows.")
}
