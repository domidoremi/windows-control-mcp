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

func TestNativeMaaValidateClientPoint(t *testing.T) {
	rect := nativeRect{left: 0, top: 0, right: 800, bottom: 600}
	cases := []struct {
		name string
		pt   nativePoint
		rect nativeRect
		want bool
	}{
		{name: "origin inside", pt: nativePoint{x: 0, y: 0}, rect: rect, want: true},
		{name: "center inside", pt: nativePoint{x: 400, y: 300}, rect: rect, want: true},
		{name: "max inside corner", pt: nativePoint{x: 799, y: 599}, rect: rect, want: true},
		{name: "negative x outside", pt: nativePoint{x: -1, y: 10}, rect: rect, want: false},
		{name: "negative y outside (titlebar)", pt: nativePoint{x: 10, y: -5}, rect: rect, want: false},
		{name: "right edge exclusive", pt: nativePoint{x: 800, y: 10}, rect: rect, want: false},
		{name: "bottom edge exclusive", pt: nativePoint{x: 10, y: 600}, rect: rect, want: false},
		{name: "empty client rect", pt: nativePoint{x: 0, y: 0}, rect: nativeRect{}, want: false},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			if got := nativeMaaValidateClientPoint(tc.pt, tc.rect); got != tc.want {
				t.Fatalf("nativeMaaValidateClientPoint(%+v, %+v) = %v, want %v", tc.pt, tc.rect, got, tc.want)
			}
		})
	}
}

func TestNativeMaaScreenToClientPointInvalidHandle(t *testing.T) {
	if _, _, err := nativeMaaScreenToClientPoint(0, JSONObject{"x": 10, "y": 20}); err == nil {
		t.Fatalf("expected error for zero HWND")
	}
}
