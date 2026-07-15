package devcheck

import (
	"encoding/json"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestInstallDiagnosticsContractCheckContract(t *testing.T) {
	tests := []struct {
		name       string
		smokeText  *string
		wantOK     bool
		want       []string
		wantMarker string
		verify     func(t *testing.T, result InstallDiagnosticsContractResult)
	}{
		{
			name:      "complete install diagnostics contract passes",
			smokeText: stringPointer(completeInstallDiagnosticsSmokeText),
			wantOK:    true,
			verify: func(t *testing.T, result InstallDiagnosticsContractResult) {
				if result.RequiredMarkerCount != 33 {
					t.Fatalf("requiredMarkerCount = %d, want 33", result.RequiredMarkerCount)
				}
			},
		},
		{
			name: "missing install rollback smoke script fails",
			want: []string{"install_rollback_smoke_missing"},
		},
		{
			name:       "missing server-entry-invalid diagnostics marker fails",
			smokeText:  stringPointer(strings.ReplaceAll(completeInstallDiagnosticsSmokeText, `"server-entry-invalid"`, `"server-entry-missing"`)),
			want:       []string{"install_diagnostics_marker_missing"},
			wantMarker: "server-entry-invalid",
		},
		{
			name:       "missing client target diagnostics marker fails",
			smokeText:  stringPointer(strings.ReplaceAll(completeInstallDiagnosticsSmokeText, "clientTarget", "clientConfigTarget")),
			want:       []string{"install_diagnostics_marker_missing"},
			wantMarker: "client-target",
		},
		{
			name:       "missing codex toml diagnostics marker fails",
			smokeText:  stringPointer(strings.ReplaceAll(completeInstallDiagnosticsSmokeText, "codex-toml", "mcp-json-only")),
			want:       []string{"install_diagnostics_marker_missing"},
			wantMarker: "codex-toml-target",
		},
		{
			name:       "missing agent session diagnostics marker fails",
			smokeText:  stringPointer(strings.ReplaceAll(completeInstallDiagnosticsSmokeText, "devcheck.CheckAgentSession(", "devcheck.CheckClientSession(")),
			want:       []string{"install_diagnostics_marker_missing"},
			wantMarker: "agent-session-diagnostics",
		},
		{
			name:       "missing session readiness marker fails",
			smokeText:  stringPointer(strings.ReplaceAll(completeInstallDiagnosticsSmokeText, "sessionReadinessStatus", "sessionStatus")),
			want:       []string{"install_diagnostics_marker_missing"},
			wantMarker: "session-readiness-status",
		},
		{
			name:       "missing warning count marker fails",
			smokeText:  stringPointer(strings.ReplaceAll(completeInstallDiagnosticsSmokeText, "warningCount", "noticeCount")),
			want:       []string{"install_diagnostics_marker_missing"},
			wantMarker: "warning-count",
		},
		{
			name:       "missing process preview limit marker fails",
			smokeText:  stringPointer(strings.ReplaceAll(completeInstallDiagnosticsSmokeText, "processPreviewLimit", "processLimit")),
			want:       []string{"install_diagnostics_marker_missing"},
			wantMarker: "process-preview-limit",
		},
		{
			name:       "missing runtime process truncation marker fails",
			smokeText:  stringPointer(strings.ReplaceAll(completeInstallDiagnosticsSmokeText, "runtimeProcessListTruncated", "runtimeProcessListBounded")),
			want:       []string{"install_diagnostics_marker_missing"},
			wantMarker: "runtime-process-list-truncated",
		},
		{
			name:       "missing launcher process truncation marker fails",
			smokeText:  stringPointer(strings.ReplaceAll(completeInstallDiagnosticsSmokeText, "launcherProcessListTruncated", "launcherProcessListBounded")),
			want:       []string{"install_diagnostics_marker_missing"},
			wantMarker: "launcher-process-list-truncated",
		},
		{
			name:       "missing duplicate runtime marker fails",
			smokeText:  stringPointer(strings.ReplaceAll(completeInstallDiagnosticsSmokeText, "duplicate_runtime_processes_observed", "multiple_runtime_processes_seen")),
			want:       []string{"install_diagnostics_marker_missing"},
			wantMarker: "duplicate-runtime-process",
		},
		{
			name:       "missing client surface tool-list marker fails",
			smokeText:  stringPointer(strings.ReplaceAll(completeInstallDiagnosticsSmokeText, "ClientToolListPath:", "ClientToolsPath:")),
			want:       []string{"install_diagnostics_marker_missing"},
			wantMarker: "client-tool-list-input",
		},
		{
			name:       "missing strict nonzero marker fails",
			smokeText:  stringPointer(strings.ReplaceAll(completeInstallDiagnosticsSmokeText, "assertStrictFailure", "assertDiagnosticResult")),
			want:       []string{"install_diagnostics_marker_missing"},
			wantMarker: "strict-nonzero",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			repoPath := setupInstallDiagnosticsContractRepo(t, tt.name, tt.smokeText)
			result := runInstallDiagnosticsContractCheck(t, repoPath)
			if result.OK != tt.wantOK {
				t.Fatalf("ok = %v, want %v; issues=%#v", result.OK, tt.wantOK, result.Issues)
			}
			codes := installDiagnosticsIssueCodes(result)
			for _, code := range tt.want {
				if !slices.Contains(codes, code) {
					t.Fatalf("issue codes %v do not include %q; issues=%#v", codes, code, result.Issues)
				}
			}
			if tt.wantMarker != "" && !installDiagnosticsIssueHasMarker(result, tt.wantMarker) {
				t.Fatalf("expected marker %q issue; issues=%#v", tt.wantMarker, result.Issues)
			}
			if tt.verify != nil {
				tt.verify(t, result)
			}
		})
	}
}

const completeInstallDiagnosticsSmokeText = `package smoke
func RunInstallRollback() {
	installDryRun, installed := devinstall.Install(), devinstall.Install()
	_ = installDryRun
	_ = installed
	devinstall.Uninstall()
	devcheck.CheckClientConfig()
	devcheck.CheckAgentSession()
	installRollbackConfigured()
	_ = "clientTarget"
	_ = "sessionReloadRequired"
	_ = "codex-toml"
	_ = "runtimeProcessStatus"
	_ = "sessionReadinessStatus"
	_ = "processPreviewLimit"
	_ = "runtimeProcessListTruncated"
	_ = "launcherProcessListTruncated"
	_ = "warningCount"
	_ = "duplicate_runtime_processes_observed"
	_ = "currentSessionToolListInspected"
	_ = AgentSessionOptions{ClientToolListPath: "fixture"}
	_ = "client-surface-required-tools-observed"
	_ = "currentSessionToolListRequiredTools"
	_ = "currentSessionToolListMissingTools"
	_ = "currentSessionToolListNamespaceObserved"
	assertStrictFailure("go-command-unresolved")
	_ = "missing-config"
	_ = "missing-entry"
	_ = "parse-error"
	_ = "old_client_source_path"
	_ = "profile_invalid"
	_ = "profile_mismatch"
	_ = "server-missing"
	_ = "server-entry-invalid"
	_ = "restore-native-launcher"
}`

func setupInstallDiagnosticsContractRepo(t *testing.T, name string, smokeText *string) string {
	t.Helper()
	repoPath := filepath.Join(t.TempDir(), filesystemSafeName(name))
	if smokeText != nil {
		writeText(t, filepath.Join(repoPath, "native", "go", "internal", "smoke", "install_rollback.go"), *smokeText)
	}
	return repoPath
}

func runInstallDiagnosticsContractCheck(t *testing.T, repoPath string) InstallDiagnosticsContractResult {
	t.Helper()
	result := CheckInstallDiagnosticsContract(repoPath)
	payload, err := json.Marshal(result)
	if err != nil {
		t.Fatalf("install diagnostics contract result must marshal as JSON: %v", err)
	}
	var decoded InstallDiagnosticsContractResult
	if err := json.Unmarshal(payload, &decoded); err != nil {
		t.Fatalf("install diagnostics contract output must unmarshal as JSON: %v", err)
	}
	return decoded
}

func installDiagnosticsIssueCodes(result InstallDiagnosticsContractResult) []string {
	codes := make([]string, 0, len(result.Issues))
	for _, issue := range result.Issues {
		if code, ok := issue["code"].(string); ok {
			codes = append(codes, code)
		}
	}
	return codes
}

func installDiagnosticsIssueHasMarker(result InstallDiagnosticsContractResult, marker string) bool {
	for _, issue := range result.Issues {
		if issue["marker"] == marker {
			return true
		}
	}
	return false
}
