//go:build !windows

package core

func nativeMaaHealth() JSONObject {
	startedAt := NowMS()
	return JSONObject{
		"provider":  "maa",
		"status":    "warning",
		"latencyMs": NowMS() - startedAt,
		"warnings":  []string{"Maa Go Win32 provider requires Windows."},
		"evidence": JSONObject{
			"mode":          "unavailable",
			"binding":       "go-win32",
			"nativeLoaded":  false,
			"nativeStatus":  "windows-required",
			"nativeRuntime": "go",
		},
	}
}

func nativeMaaResolveWindowRegion(query JSONObject) (JSONObject, error) {
	return nil, &maaProviderError{
		code:    "provider_unavailable",
		message: "Maa native Win32 resolver requires Windows.",
		evidence: JSONObject{
			"binding":           "go-win32",
			"mode":              "unavailable",
			"query":             query,
			"nativeStatus":      "windows-required",
			"rawHandleRedacted": true,
		},
	}
}

func nativeMaaCapture(target JSONObject, _ string) (JSONObject, error) {
	return nil, &maaProviderError{
		code:    "provider_unavailable",
		message: "Maa native Win32 capture requires Windows.",
		evidence: JSONObject{
			"binding":           "go-win32",
			"mode":              "unavailable",
			"targetId":          target["targetId"],
			"captureReliable":   false,
			"fallbackRequired":  true,
			"nativeStatus":      "windows-required",
			"rawHandleRedacted": true,
		},
	}
}

func nativeMaaClick(target JSONObject) (JSONObject, error) {
	return nil, &maaProviderError{
		code:    "provider_unavailable",
		message: "Maa native Win32 click requires Windows.",
		evidence: JSONObject{
			"binding":           "go-win32",
			"mode":              "unavailable",
			"targetId":          target["targetId"],
			"pointerMoved":      false,
			"foregroundChanged": false,
			"nativeStatus":      "windows-required",
			"rawHandleRedacted": true,
		},
	}
}

func nativeMaaScroll(target JSONObject, direction string, amount int) (JSONObject, error) {
	return nil, &maaProviderError{
		code:    "provider_unavailable",
		message: "Maa native Win32 scroll requires Windows.",
		evidence: JSONObject{
			"binding":           "go-win32",
			"mode":              "unavailable",
			"targetId":          target["targetId"],
			"direction":         direction,
			"amount":            amount,
			"pointerMoved":      false,
			"foregroundChanged": false,
			"nativeStatus":      "windows-required",
			"rawHandleRedacted": true,
		},
	}
}
