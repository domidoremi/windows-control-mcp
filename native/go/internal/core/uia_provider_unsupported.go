//go:build !windows

package core

import "errors"

func nativeUiaFind(_ JSONObject, _ int) (JSONObject, error) {
	return nil, errors.New("Go native UIA-compatible provider requires Windows.")
}
