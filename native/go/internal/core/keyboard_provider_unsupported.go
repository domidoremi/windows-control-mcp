//go:build !windows

package core

import "errors"

func nativeKeyboardType(_ string) (JSONObject, error) {
	return nil, errors.New("Go native keyboard provider requires Windows.")
}

func nativeKeyboardKey(_ string) (JSONObject, error) {
	return nil, errors.New("Go native keyboard provider requires Windows.")
}
