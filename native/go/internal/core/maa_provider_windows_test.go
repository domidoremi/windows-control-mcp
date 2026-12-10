//go:build windows

package core

import (
	"errors"
	"testing"
)

func TestNativeMaaFindWindowValidationAndRepeatedLookup(t *testing.T) {
	if _, err := nativeMaaFindWindow(JSONObject{}); err == nil {
		t.Fatalf("expected validation error for empty query")
	} else {
		var maaErr *maaProviderError
		if !errors.As(err, &maaErr) || maaErr.code != "validation_failed" {
			t.Fatalf("unexpected error for empty query: %v", err)
		}
	}

	// Repeated lookups must reuse the cached EnumWindows callback instead of
	// allocating new syscall.NewCallback slots on every call.
	query := JSONObject{"windowTitle": "__windows_control_mcp_nonexistent_window_title__"}
	for i := 0; i < 2050; i++ {
		_, err := nativeMaaFindWindow(query)
		if err == nil {
			t.Fatalf("iteration %d: expected target_not_found error, got nil", i)
		}
		var maaErr *maaProviderError
		if !errors.As(err, &maaErr) || maaErr.code != "target_not_found" {
			t.Fatalf("iteration %d: unexpected error: %v", i, err)
		}
	}
}
