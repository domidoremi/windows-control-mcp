package devcheck

import "path/filepath"

type InstallDiagnosticsContractResult struct {
	OK                  bool           `json:"ok"`
	ProjectRoot         string         `json:"projectRoot"`
	SmokePath           string         `json:"smokePath"`
	RequiredMarkerCount int            `json:"requiredMarkerCount"`
	RequiredMarkers     []MarkerStatus `json:"requiredMarkers"`
	IssueCount          int            `json:"issueCount"`
	Issues              []Issue        `json:"issues"`
}

var requiredInstallDiagnosticsMarkers = []MarkerRequirement{
	{
		ID:          "install-apply",
		Text:        "install-dev.ps1",
		Requirement: "install rollback smoke must exercise the local install script",
	},
	{
		ID:          "rollback-apply",
		Text:        "uninstall-dev.ps1",
		Requirement: "install rollback smoke must exercise rollback through the uninstall script",
	},
	{
		ID:          "powershell-client-config",
		Text:        "check-client-config.ps1",
		Requirement: "install rollback smoke must validate the PowerShell client-config checker",
	},
	{
		ID:          "node-client-config",
		Text:        "check-client-config.mjs",
		Requirement: "install rollback smoke must validate the Node client-config checker",
	},
	{
		ID:          "agent-session-diagnostics",
		Text:        "agent-session-diagnostics.mjs",
		Requirement: "install rollback smoke must validate agent-session diagnostics",
	},
	{
		ID:          "configured-status",
		Text:        `configStatus, "configured"`,
		Requirement: "install rollback smoke must validate configured-state diagnostics",
	},
	{
		ID:          "client-target",
		Text:        "clientTarget",
		Requirement: "install rollback smoke must validate client target metadata",
	},
	{
		ID:          "session-reload-required",
		Text:        "sessionReloadRequired",
		Requirement: "install diagnostics must tell agent clients that config changes require a client session reload",
	},
	{
		ID:          "codex-toml-target",
		Text:        "codex-toml",
		Requirement: "install diagnostics must distinguish Codex TOML MCP config from mcpServers JSON targets",
	},
	{
		ID:          "runtime-process-status",
		Text:        "runtimeProcessStatus",
		Requirement: "agent session diagnostics must report runtime process status",
	},
	{
		ID:          "session-readiness-status",
		Text:        "sessionReadinessStatus",
		Requirement: "agent session diagnostics must report machine-readable readiness status",
	},
	{
		ID:          "process-preview-limit",
		Text:        "processPreviewLimit",
		Requirement: "agent session diagnostics must report the bounded process preview limit",
	},
	{
		ID:          "runtime-process-list-truncated",
		Text:        "runtimeProcessListTruncated",
		Requirement: "agent session diagnostics must report whether runtime process previews were truncated",
	},
	{
		ID:          "launcher-process-list-truncated",
		Text:        "launcherProcessListTruncated",
		Requirement: "agent session diagnostics must report whether launcher process previews were truncated",
	},
	{
		ID:          "warning-count",
		Text:        "warningCount",
		Requirement: "agent session diagnostics must report non-failing warnings",
	},
	{
		ID:          "duplicate-runtime-process",
		Text:        "duplicate_runtime_processes_observed",
		Requirement: "agent session diagnostics must warn about duplicate runtime processes",
	},
	{
		ID:          "current-session-tool-list-boundary",
		Text:        "currentSessionToolListInspected",
		Requirement: "agent session diagnostics must preserve the current-session tool-list inspection boundary",
	},
	{
		ID:          "client-tool-list-input",
		Text:        "--client-tool-list-json",
		Requirement: "agent session diagnostics must accept caller-supplied client tool-list evidence",
	},
	{
		ID:          "client-surface-tool-list-observed",
		Text:        "client-surface-required-tools-observed",
		Requirement: "agent session diagnostics must verify required tools when client-surface evidence is supplied",
	},
	{
		ID:          "client-surface-required-tools",
		Text:        "currentSessionToolListRequiredTools",
		Requirement: "agent session diagnostics must report required client-surface entry tools",
	},
	{
		ID:          "client-surface-missing-tools",
		Text:        "currentSessionToolListMissingTools",
		Requirement: "agent session diagnostics must report missing required client-surface entry tools",
	},
	{
		ID:          "client-surface-namespace-observed",
		Text:        "currentSessionToolListNamespaceObserved",
		Requirement: "agent session diagnostics must report whether client-surface evidence included the windows-control-mcp namespace",
	},
	{
		ID:          "go-command-unresolved",
		Text:        `"go-command-unresolved"`,
		Requirement: "install rollback smoke must validate go-command-unresolved diagnostics",
	},
	{
		ID:          "missing-config",
		Text:        `"missing-config"`,
		Requirement: "install rollback smoke must validate missing-config diagnostics",
	},
	{
		ID:          "missing-entry",
		Text:        `"missing-entry"`,
		Requirement: "install rollback smoke must validate missing-entry diagnostics",
	},
	{
		ID:          "parse-error",
		Text:        `"parse-error"`,
		Requirement: "install rollback smoke must validate parse-error diagnostics",
	},
	{
		ID:          "stale-path",
		Text:        `"old_client_source_path"`,
		Requirement: "install rollback smoke must validate stale source-path diagnostics",
	},
	{
		ID:          "invalid-profile",
		Text:        `"profile_invalid"`,
		Requirement: "install rollback smoke must validate invalid automation profile diagnostics",
	},
	{
		ID:          "profile-mismatch",
		Text:        `"profile_mismatch"`,
		Requirement: "install rollback smoke must validate expected profile mismatch diagnostics",
	},
	{
		ID:          "server-missing",
		Text:        `"server-missing"`,
		Requirement: "install rollback smoke must validate server-missing diagnostics",
	},
	{
		ID:          "server-entry-invalid",
		Text:        `"server-entry-invalid"`,
		Requirement: "install rollback smoke must validate server-entry-invalid diagnostics",
	},
	{
		ID:          "restore-native-launcher",
		Text:        `"restore-native-launcher"`,
		Requirement: "install rollback smoke must direct native launcher repair instead of TypeScript rebuild",
	},
	{
		ID:          "strict-nonzero",
		Text:        "assert.notEqual(result.code, 0)",
		Requirement: "install rollback smoke must validate strict-mode non-zero checker failures",
	},
}

type installDiagnosticsContractChecker struct {
	root   string
	issues []Issue
}

func CheckInstallDiagnosticsContract(root string) InstallDiagnosticsContractResult {
	if root == "" {
		root = DefaultRoot()
	}
	absoluteRoot, err := filepath.Abs(root)
	if err == nil {
		root = absoluteRoot
	}
	checker := &installDiagnosticsContractChecker{
		root:   filepath.Clean(root),
		issues: []Issue{},
	}
	return checker.check()
}

func (checker *installDiagnosticsContractChecker) check() InstallDiagnosticsContractResult {
	smokePath := filepath.Join(checker.root, "scripts", "install-rollback-smoke.mjs")
	text, present := readOptionalUTF8(smokePath)
	if !present {
		checker.addIssue("install_rollback_smoke_missing", "Install rollback smoke script is missing.", map[string]any{
			"path": smokePath,
		})
	}
	for _, marker := range requiredInstallDiagnosticsMarkers {
		if present && containsText(text, marker.Text) {
			continue
		}
		checker.addIssue("install_diagnostics_marker_missing", "Install rollback smoke script is missing required diagnostics coverage.", map[string]any{
			"marker":      marker.ID,
			"requirement": marker.Requirement,
		})
	}
	return InstallDiagnosticsContractResult{
		OK:                  len(checker.issues) == 0,
		ProjectRoot:         checker.root,
		SmokePath:           smokePath,
		RequiredMarkerCount: len(requiredInstallDiagnosticsMarkers),
		RequiredMarkers:     markerStatuses(text, present, requiredInstallDiagnosticsMarkers),
		IssueCount:          len(checker.issues),
		Issues:              checker.issues,
	}
}

func (checker *installDiagnosticsContractChecker) addIssue(code string, message string, details map[string]any) {
	issue := Issue{
		"code":    code,
		"message": message,
	}
	for key, value := range details {
		issue[key] = value
	}
	checker.issues = append(checker.issues, issue)
}
