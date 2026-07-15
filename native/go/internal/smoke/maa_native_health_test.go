package smoke

import (
	"strings"
	"testing"
)

func TestValidateMaaNativeHealth(t *testing.T) {
	payload := maaNativeHealthFixture()
	result, err := validateMaaNativeHealth(payload)
	if err != nil {
		t.Fatalf("validateMaaNativeHealth() error = %v", err)
	}
	if result.Step != "maa-native-health-ok" || result.Binding != "go-win32" || result.Background != "PrintWindow" || result.PostMessage != "PostMessageW" {
		t.Fatalf("result = %#v", result)
	}
}

func TestValidateMaaNativeHealthRejectsMockProvider(t *testing.T) {
	payload := maaNativeHealthFixture()
	provider := payload["data"].(map[string]any)["providers"].([]any)[0].(map[string]any)
	provider["evidence"].(map[string]any)["nativeLoaded"] = false

	_, err := validateMaaNativeHealth(payload)
	if err == nil || !strings.Contains(err.Error(), "nativeLoaded=false, want true") {
		t.Fatalf("error = %v", err)
	}
}

func maaNativeHealthFixture() map[string]any {
	return map[string]any{
		"ok": true,
		"data": map[string]any{
			"providers": []any{
				map[string]any{
					"provider": "maa",
					"status":   "available",
					"evidence": map[string]any{
						"mode":               "native",
						"binding":            "go-win32",
						"nativeLoaded":       true,
						"hasWin32Provider":   true,
						"hasWin32Controller": true,
						"hasTasker":          false,
						"hasResource":        false,
						"win32ScreencapMethods": map[string]any{
							"background": "PrintWindow",
						},
						"win32InputMethods": map[string]any{
							"postMessage": "PostMessageW",
						},
					},
				},
			},
		},
	}
}
