package devcheck

import "path/filepath"

type ProviderHostContractResult struct {
	OK                  bool               `json:"ok"`
	ProjectRoot         string             `json:"projectRoot"`
	RequiredFileCount   int                `json:"requiredFileCount"`
	RequiredMarkerCount int                `json:"requiredMarkerCount"`
	Files               []FileMarkerResult `json:"files"`
	IssueCount          int                `json:"issueCount"`
	Issues              []Issue            `json:"issues"`
}

var requiredProviderHostFiles = []FileMarkerRequirement{
	{
		Path: "native/go/internal/core/runtime.go",
		Markers: []MarkerRequirement{
			{
				ID:          "provider-health-direct-targets",
				Text:        `requested := stringSlice(args["providers"])`,
				Requirement: "provider.health must keep direct provider filters stable",
			},
			{
				ID:          "provider-health-base-statuses",
				Text:        "func (runtime *Runtime) providerHealthStatuses() []JSONObject",
				Requirement: "provider.health must compose base core, host, Maa, and DOM statuses",
			},
			{
				ID:          "provider-action-hints",
				Text:        "func providerActionHint",
				Requirement: "provider.health must expose machine-readable action hints for unavailable providers",
			},
			{
				ID:          "windows-host-action-hint",
				Text:        `"run-on-windows"`,
				Requirement: "windows-host health issues must include a Go platform action hint",
			},
			{
				ID:          "dom-action-hint",
				Text:        `"configure-endpoint"`,
				Requirement: "DOM health issues must include endpoint configuration guidance",
			},
			{
				ID:          "maa-action-hint",
				Text:        `"enable-provider-or-mock"`,
				Requirement: "Maa health issues must include provider or mock enablement guidance",
			},
			{
				ID:          "provider-health-targets",
				Text:        "requestedSet := stringSet(requested)",
				Requirement: "provider failures must map to provider.health filter inputs",
			},
			{
				ID:          "provider-health-recovery-hint",
				Text:        `nextRetryClass = "provider-health"`,
				Requirement: "provider failures must map to provider-health recovery handling",
			},
			{
				ID:          "windows-host-status-enum",
				Text:        `windowsStatus := "unsupported"`,
				Requirement: "Windows Host status values must stay bounded",
			},
			{
				ID:          "windows-host-transport-error-map",
				Text:        "func goWindowActionStatusFromCode",
				Requirement: "Windows Host transport errors must map to stable status values",
			},
			{
				ID:          "windows-host-status-evidence",
				Text:        `"windowsStatus": windowsStatus`,
				Requirement: "Windows Host calls must expose compact status evidence",
			},
			{
				ID:          "windows-host-error-evidence",
				Text:        `evidence["windowsStatus"] = goWindowActionStatusFromCode`,
				Requirement: "Windows Host failures must preserve status evidence",
			},
			{
				ID:          "windows-host-provider-status",
				Text:        `"provider":      "windows-host"`,
				Requirement: "provider.health must include Windows Host provider status",
			},
			{
				ID:          "windows-host-in-process-transport",
				Text:        `"hostTransport":   "in-process"`,
				Requirement: "Windows Host provider evidence must report Go in-process transport",
			},
			{
				ID:          "runtime-provider-health-tool",
				Text:        "func (runtime *Runtime) providerHealth(tool ToolDefinition",
				Requirement: "runtime must keep provider.health as a first-class tool implementation",
			},
			{
				ID:          "runtime-provider-health-base-statuses",
				Text:        "statuses := runtime.providerHealthStatuses()",
				Requirement: "provider.health must assemble all provider statuses",
			},
			{
				ID:          "runtime-provider-action-hints",
				Text:        "attachProviderActionHints(statuses, runtime.env)",
				Requirement: "provider.health must attach action hints before summarizing",
			},
			{
				ID:          "runtime-provider-summary",
				Text:        "summarizeProviderHealth(statuses, requested)",
				Requirement: "provider.health must return bounded counts and provider issue summaries",
			},
			{
				ID:          "runtime-provider-recovery-hint",
				Text:        `map[bool]string{true: "provider-health", false: "inspect"}`,
				Requirement: "automation failures must route provider_unavailable recovery toward provider.health",
			},
			{
				ID:          "runtime-capture-router",
				Text:        `"provider":         "capture-router"`,
				Requirement: "screenshot failures must identify capture-router fallback state",
			},
			{
				ID:          "runtime-capture-reliable-false",
				Text:        `"captureReliable":  false`,
				Requirement: "unreliable capture paths must not claim captureReliable=true",
			},
			{
				ID:          "runtime-fallback-required",
				Text:        `"fallbackRequired": true`,
				Requirement: "unreliable capture paths must mark fallbackRequired",
			},
			{
				ID:          "runtime-capture-best-provider",
				Text:        "func (runtime *Runtime) screenshotCapture",
				Requirement: "screenshot capture must continue routing through the provider selection boundary",
			},
		},
	},
	{
		Path: "native/go/internal/core/maa_provider.go",
		Markers: []MarkerRequirement{
			{
				ID:          "runtime-maa-provider-status",
				Text:        "func maaHealth",
				Requirement: "provider.health must preserve Maa provider status evidence",
			},
		},
	},
	{
		Path: "native/go/internal/core/runtime_test.go",
		Markers: []MarkerRequirement{
			{
				ID:          "test-provider-summary",
				Text:        "TestProviderHealthExposesIssueCountsAndActionHints",
				Requirement: "core tests must cover compact provider.health summary counts",
			},
			{
				ID:          "test-provider-diagnostics-summary",
				Text:        "provider diagnostics summarize provider.health data and warnings",
				Requirement: "core tests must cover provider health summaries and warnings",
			},
			{
				ID:          "test-provider-health-targets",
				Text:        "provider diagnostics map failures to provider.health inputs",
				Requirement: "core tests must cover provider failure to diagnostic input mapping",
			},
			{
				ID:          "test-provider-retry-class",
				Text:        "TestProviderDiagnosticHintsStayCompactForAgents",
				Requirement: "core tests must keep provider_unavailable retry class mapped to provider-health",
			},
			{
				ID:          "test-capture-reliability",
				Text:        "TestScreenshotCaptureRequiresTargetOrWindowHash",
				Requirement: "core tests must cover screenshot capture reliability boundaries",
			},
			{
				ID:          "test-provider-action-hints",
				Text:        "windows-host action hint missing",
				Requirement: "core tests must cover provider health action hints",
			},
			{
				ID:          "test-windows-host-action-failure",
				Text:        "TestScreenshotCaptureUsesGoWin32Provider",
				Requirement: "core tests must cover Windows Host action failure status evidence",
			},
			{
				ID:          "mcp-provider-diagnostic-hints",
				Text:        "TestProviderDiagnosticHintsStayCompactForAgents",
				Requirement: "MCP adapter tests must cover provider diagnostic hints in summary evidence",
			},
			{
				ID:          "mcp-provider-health-next-tool",
				Text:        "provider.health summary failed",
				Requirement: "MCP summary evidence must retain provider.health as the diagnostic next tool",
			},
			{
				ID:          "mcp-summary-capture-reliable",
				Text:        "captureReliable, false",
				Requirement: "MCP summary action evidence must preserve captureReliable=false",
			},
		},
	},
	{
		Path: "native/go/internal/smoke/desktop_diagnostics.go",
		Markers: []MarkerRequirement{
			{
				ID:          "desktop-provider-inprocess",
				Text:        "desktop-diagnostics-provider-inprocess-ok",
				Requirement: "desktop diagnostics smoke must cover Go in-process Windows Host evidence",
			},
			{
				ID:          "desktop-provider-health",
				Text:        "desktop-diagnostics-provider-health-ok",
				Requirement: "desktop diagnostics smoke must cover available Windows Host provider health",
			},
			{
				ID:          "desktop-windows-host-evidence",
				Text:        "validateDesktopWindowsGoEvidence",
				Requirement: "desktop diagnostics smoke must validate Windows Host status evidence",
			},
		},
	},
	{
		Path: "native/go/internal/smoke/uia_action.go",
		Markers: []MarkerRequirement{
			{
				ID:          "uia-window-ready",
				Text:        "uia-smoke-window-ready",
				Requirement: "UIA smoke must create a live test window",
			},
			{
				ID:          "uia-action-click",
				Text:        "action.click",
				Requirement: "UIA smoke must exercise low-impact action routing",
			},
		},
	},
	{
		Path: "native/go/internal/smoke/minimized_window.go",
		Markers: []MarkerRequirement{
			{
				ID:          "minimized-capture-policy",
				Text:        "minimized-capture-policy-ok",
				Requirement: "minimized-window smoke must validate captureReliable=false and fallbackRequired=true",
			},
			{
				ID:          "minimized-focus-preflight",
				Text:        "minimized-window-focus-preflight-ok",
				Requirement: "minimized-window smoke must block focus before restore",
			},
			{
				ID:          "minimized-restore",
				Text:        "minimized-window-restore-ok",
				Requirement: "minimized-window smoke must validate restore behavior",
			},
		},
	},
	{
		Path: "native/go/internal/smoke/dom_provider.go",
		Markers: []MarkerRequirement{
			{
				ID:          "dom-health",
				Text:        "dom-health-ok",
				Requirement: "DOM smoke must cover provider.health availability",
			},
			{
				ID:          "dom-capture",
				Text:        "dom-capture-ok",
				Requirement: "DOM smoke must cover reliable CDP screenshot capture",
			},
			{
				ID:          "dom-ambiguous-validation",
				Text:        "validation_failed",
				Requirement: "DOM smoke must cover ambiguous page validation failure",
			},
		},
	},
	{
		Path: "native/go/internal/smoke/maa_provider.go",
		Markers: []MarkerRequirement{
			{
				ID:          "maa-health",
				Text:        "maa-health-ok",
				Requirement: "Maa smoke must cover provider.health availability",
			},
			{
				ID:          "maa-risk-block",
				Text:        "maa-pipeline-risk-block-ok",
				Requirement: "Maa smoke must cover pipeline risk blocking",
			},
			{
				ID:          "maa-low-impact-env",
				Text:        "WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION",
				Requirement: "Maa smoke must explicitly enable the low-impact action route",
			},
		},
	},
	{
		Path: "native/go/internal/smoke/maa_native_health.go",
		Markers: []MarkerRequirement{
			{
				ID:          "maa-native-health",
				Text:        "maa-native-health-ok",
				Requirement: "Maa native health smoke must keep an explicit success marker",
			},
			{
				ID:          "maa-native-loaded",
				Text:        "nativeLoaded",
				Requirement: "Maa native health smoke must verify native provider loading",
			},
		},
	},
	{
		Path: "native/go/internal/smoke/maa_native_win32.go",
		Markers: []MarkerRequirement{
			{
				ID:          "maa-native-capture",
				Text:        "maa-native-capture-ok",
				Requirement: "Maa native Win32 smoke must cover background capture",
			},
			{
				ID:          "maa-native-click-boundary",
				Text:        "maa-native-click-permission-boundary-ok",
				Requirement: "Maa native Win32 smoke must cover isolated permission-boundary failure",
			},
			{
				ID:          "maa-native-contained-failure",
				Text:        "maa-native-capture-contained-failure-ok",
				Requirement: "Maa native Win32 smoke must cover contained provider_unavailable failure",
			},
		},
	},
}

type providerHostContractChecker struct {
	root   string
	issues []Issue
}

func CheckProviderHostContract(root string) ProviderHostContractResult {
	if root == "" {
		root = DefaultRoot()
	}
	absoluteRoot, err := filepath.Abs(root)
	if err == nil {
		root = absoluteRoot
	}
	checker := &providerHostContractChecker{
		root:   filepath.Clean(root),
		issues: []Issue{},
	}
	return checker.check()
}

func (checker *providerHostContractChecker) check() ProviderHostContractResult {
	fileResults := make([]FileMarkerResult, 0, len(requiredProviderHostFiles))
	for _, fileRequirement := range requiredProviderHostFiles {
		path := filepath.Join(checker.root, filepath.FromSlash(fileRequirement.Path))
		text, present := readOptionalUTF8(path)
		if !present {
			checker.addIssue("provider_host_contract_file_missing", "Required provider/host contract source file is missing.", map[string]any{
				"path": fileRequirement.Path,
			})
		}
		markerResults := make([]MarkerStatus, 0, len(fileRequirement.Markers))
		for _, marker := range fileRequirement.Markers {
			markerPresent := present && containsText(text, marker.Text)
			if !markerPresent {
				checker.addIssue("provider_host_contract_marker_missing", "Provider/host contract marker is missing.", map[string]any{
					"path":        fileRequirement.Path,
					"marker":      marker.ID,
					"requirement": marker.Requirement,
				})
			}
			markerResults = append(markerResults, MarkerStatus{
				ID:          marker.ID,
				Requirement: marker.Requirement,
				Present:     markerPresent,
			})
		}
		fileResults = append(fileResults, FileMarkerResult{
			Path:        fileRequirement.Path,
			MarkerCount: len(markerResults),
			Markers:     markerResults,
		})
	}
	return ProviderHostContractResult{
		OK:                  len(checker.issues) == 0,
		ProjectRoot:         checker.root,
		RequiredFileCount:   len(requiredProviderHostFiles),
		RequiredMarkerCount: providerHostMarkerCount(),
		Files:               fileResults,
		IssueCount:          len(checker.issues),
		Issues:              checker.issues,
	}
}

func (checker *providerHostContractChecker) addIssue(code string, message string, details map[string]any) {
	issue := Issue{
		"code":    code,
		"message": message,
	}
	for key, value := range details {
		issue[key] = value
	}
	checker.issues = append(checker.issues, issue)
}

func providerHostMarkerCount() int {
	count := 0
	for _, file := range requiredProviderHostFiles {
		count += len(file.Markers)
	}
	return count
}
