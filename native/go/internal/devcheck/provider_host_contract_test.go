package devcheck

import (
	"encoding/json"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestProviderHostContractCheckContract(t *testing.T) {
	tests := []struct {
		name       string
		mutate     func(map[string]string) map[string]string
		wantOK     bool
		want       []string
		wantMarker string
		verify     func(t *testing.T, result ProviderHostContractResult)
	}{
		{
			name:   "complete provider host contract passes",
			wantOK: true,
			verify: func(t *testing.T, result ProviderHostContractResult) {
				if result.RequiredMarkerCount != 53 {
					t.Fatalf("requiredMarkerCount = %d, want 53", result.RequiredMarkerCount)
				}
			},
		},
		{
			name: "missing provider diagnostics source fails",
			mutate: func(files map[string]string) map[string]string {
				delete(files, "native/go/internal/core/runtime.go")
				return files
			},
			want: []string{"provider_host_contract_file_missing"},
		},
		{
			name: "missing runtime provider health marker fails",
			mutate: func(files map[string]string) map[string]string {
				files["native/go/internal/core/runtime.go"] = strings.ReplaceAll(files["native/go/internal/core/runtime.go"], "func (runtime *Runtime) providerHealth(tool ToolDefinition", "func (runtime *Runtime) providerStatus(tool ToolDefinition")
				return files
			},
			want:       []string{"provider_host_contract_marker_missing"},
			wantMarker: "runtime-provider-health-tool",
		},
		{
			name: "missing desktop provider in-process marker fails",
			mutate: func(files map[string]string) map[string]string {
				files["native/go/internal/smoke/desktop_diagnostics.go"] = strings.ReplaceAll(files["native/go/internal/smoke/desktop_diagnostics.go"], "desktop-diagnostics-provider-inprocess-ok", "desktop-provider-ok")
				return files
			},
			want:       []string{"provider_host_contract_marker_missing"},
			wantMarker: "desktop-provider-inprocess",
		},
		{
			name: "missing MCP provider diagnostic hint marker fails",
			mutate: func(files map[string]string) map[string]string {
				files["native/go/internal/core/runtime_test.go"] = strings.ReplaceAll(files["native/go/internal/core/runtime_test.go"], "provider.health summary failed", "provider.status summary failed")
				return files
			},
			want:       []string{"provider_host_contract_marker_missing"},
			wantMarker: "mcp-provider-health-next-tool",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			repoPath := setupProviderHostContractRepo(t, tt.name, tt.mutate)
			result := runProviderHostContractCheck(t, repoPath)
			if result.OK != tt.wantOK {
				t.Fatalf("ok = %v, want %v; issues=%#v", result.OK, tt.wantOK, result.Issues)
			}
			codes := providerHostIssueCodes(result)
			for _, code := range tt.want {
				if !slices.Contains(codes, code) {
					t.Fatalf("issue codes %v do not include %q; issues=%#v", codes, code, result.Issues)
				}
			}
			if tt.wantMarker != "" && !providerHostIssueHasMarker(result, tt.wantMarker) {
				t.Fatalf("expected marker %q issue; issues=%#v", tt.wantMarker, result.Issues)
			}
			if tt.verify != nil {
				tt.verify(t, result)
			}
		})
	}
}

func setupProviderHostContractRepo(t *testing.T, name string, mutate func(map[string]string) map[string]string) string {
	t.Helper()
	repoPath := filepath.Join(t.TempDir(), filesystemSafeName(name))
	files := providerHostCompleteFiles()
	if mutate != nil {
		files = mutate(files)
	}
	for file, text := range files {
		writeText(t, filepath.Join(repoPath, filepath.FromSlash(file)), text)
	}
	return repoPath
}

func providerHostCompleteFiles() map[string]string {
	return map[string]string{
		"native/go/internal/core/runtime.go": strings.Join([]string{
			`requested := stringSlice(args["providers"])`,
			"func (runtime *Runtime) providerHealthStatuses() []JSONObject",
			"func providerActionHint",
			`"run-on-windows"`,
			`"configure-endpoint"`,
			`"enable-provider-or-mock"`,
			"requestedSet := stringSet(requested)",
			`nextRetryClass = "provider-health"`,
			`windowsStatus := "unsupported"`,
			"func goWindowActionStatusFromCode",
			`"windowsStatus": windowsStatus`,
			`evidence["windowsStatus"] = goWindowActionStatusFromCode`,
			`"provider":      "windows-host"`,
			`"hostTransport":   "in-process"`,
			"func (runtime *Runtime) providerHealth(tool ToolDefinition",
			"statuses := runtime.providerHealthStatuses()",
			"attachProviderActionHints(statuses, runtime.env)",
			"summarizeProviderHealth(statuses, requested)",
			`map[bool]string{true: "provider-health", false: "inspect"}`,
			`"provider":         "capture-router"`,
			`"captureReliable":  false`,
			`"fallbackRequired": true`,
			"func (runtime *Runtime) screenshotCapture",
		}, "\n"),
		"native/go/internal/core/maa_provider.go": strings.Join([]string{
			"func maaHealth",
		}, "\n"),
		"native/go/internal/core/runtime_test.go": strings.Join([]string{
			"TestProviderHealthExposesIssueCountsAndActionHints",
			"provider diagnostics summarize provider.health data and warnings",
			"provider diagnostics map failures to provider.health inputs",
			"TestProviderDiagnosticHintsStayCompactForAgents",
			"TestScreenshotCaptureRequiresTargetOrWindowHash",
			"windows-host action hint missing",
			"TestScreenshotCaptureUsesGoWin32Provider",
			"TestProviderDiagnosticHintsStayCompactForAgents",
			"provider.health summary failed",
			"captureReliable, false",
		}, "\n"),
		"native/go/internal/smoke/desktop_diagnostics.go": strings.Join([]string{
			"desktop-diagnostics-provider-inprocess-ok",
			"desktop-diagnostics-provider-health-ok",
			"validateDesktopWindowsGoEvidence",
		}, "\n"),
		"native/go/internal/smoke/uia_action.go": strings.Join([]string{
			"uia-smoke-window-ready",
			"action.click",
		}, "\n"),
		"native/go/internal/smoke/minimized_window.go": strings.Join([]string{
			"minimized-capture-policy-ok",
			"minimized-window-focus-preflight-ok",
			"minimized-window-restore-ok",
		}, "\n"),
		"native/go/internal/smoke/dom_provider.go": strings.Join([]string{
			"dom-health-ok",
			"dom-capture-ok",
			"validation_failed",
		}, "\n"),
		"native/go/internal/smoke/maa_provider.go": strings.Join([]string{
			"maa-health-ok",
			"maa-pipeline-risk-block-ok",
			"WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION",
		}, "\n"),
		"native/go/internal/smoke/maa_native_health.go": strings.Join([]string{
			"maa-native-health-ok",
			"nativeLoaded",
		}, "\n"),
		"native/go/internal/smoke/maa_native_win32.go": strings.Join([]string{
			"maa-native-capture-ok",
			"maa-native-click-permission-boundary-ok",
			"maa-native-capture-contained-failure-ok",
		}, "\n"),
	}
}

func runProviderHostContractCheck(t *testing.T, repoPath string) ProviderHostContractResult {
	t.Helper()
	result := CheckProviderHostContract(repoPath)
	payload, err := json.Marshal(result)
	if err != nil {
		t.Fatalf("provider host contract result must marshal as JSON: %v", err)
	}
	var decoded ProviderHostContractResult
	if err := json.Unmarshal(payload, &decoded); err != nil {
		t.Fatalf("provider host contract output must unmarshal as JSON: %v", err)
	}
	return decoded
}

func providerHostIssueCodes(result ProviderHostContractResult) []string {
	codes := make([]string, 0, len(result.Issues))
	for _, issue := range result.Issues {
		if code, ok := issue["code"].(string); ok {
			codes = append(codes, code)
		}
	}
	return codes
}

func providerHostIssueHasMarker(result ProviderHostContractResult, marker string) bool {
	for _, issue := range result.Issues {
		if issue["marker"] == marker {
			return true
		}
	}
	return false
}
