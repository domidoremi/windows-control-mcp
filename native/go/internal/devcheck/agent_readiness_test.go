package devcheck

import (
	"encoding/json"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestAgentReadinessCheckContract(t *testing.T) {
	tests := []struct {
		name       string
		mutate     func(map[string]string) map[string]string
		wantOK     bool
		want       []string
		wantMarker string
		verify     func(t *testing.T, result AgentReadinessResult)
	}{
		{
			name:   "complete agent readiness contract passes",
			wantOK: true,
			verify: func(t *testing.T, result AgentReadinessResult) {
				if result.RequiredFileCount != 6 {
					t.Fatalf("requiredFileCount = %d, want 6", result.RequiredFileCount)
				}
				if result.RequiredMarkerCount != 39 {
					t.Fatalf("requiredMarkerCount = %d, want 39", result.RequiredMarkerCount)
				}
			},
		},
		{
			name: "missing tool catalog source fails",
			mutate: func(files map[string]string) map[string]string {
				delete(files, "native/go/internal/core/catalog.go")
				return files
			},
			want: []string{"agent_readiness_file_missing"},
		},
		{
			name: "missing response control marker fails",
			mutate: func(files map[string]string) map[string]string {
				files["native/go/internal/core/catalog.go"] = strings.ReplaceAll(files["native/go/internal/core/catalog.go"], "var maxOutputTokensSchema", "var outputSizeSchema")
				return files
			},
			want:       []string{"agent_readiness_marker_missing"},
			wantMarker: "response-control-output-budget",
		},
		{
			name: "missing runtime discovery hint fails",
			mutate: func(files map[string]string) map[string]string {
				files["native/go/internal/core/runtime.go"] = strings.ReplaceAll(files["native/go/internal/core/runtime.go"], "Use capabilities.list or tools/list to inspect supported tools.", "Inspect supported tools.")
				return files
			},
			want:       []string{"agent_readiness_marker_missing"},
			wantMarker: "unknown-tool-discovery-hint",
		},
		{
			name: "missing summary nextTool marker fails",
			mutate: func(files map[string]string) map[string]string {
				files["native/go/internal/core/plan.go"] = strings.ReplaceAll(files["native/go/internal/core/plan.go"], `"nextTool"`, `"nextActionTool"`)
				return files
			},
			want:       []string{"agent_readiness_marker_missing"},
			wantMarker: "summary-next-tool",
		},
		{
			name: "missing mcp adapter output budget marker fails",
			mutate: func(files map[string]string) map[string]string {
				files["native/go/internal/mcpstdio/server.go"] = strings.ReplaceAll(files["native/go/internal/mcpstdio/server.go"], "outputBudget", "outputSummary")
				return files
			},
			want:       []string{"agent_readiness_marker_missing"},
			wantMarker: "mcp-output-budget-schema",
		},
		{
			name: "missing unit recovery marker fails",
			mutate: func(files map[string]string) map[string]string {
				files["native/go/internal/core/runtime_test.go"] = strings.ReplaceAll(files["native/go/internal/core/runtime_test.go"], "Use capabilities.list or tools/list to inspect supported tools.", "Inspect supported tools.")
				return files
			},
			want:       []string{"agent_readiness_marker_missing"},
			wantMarker: "unit-provider-diagnostic-recovery",
		},
		{
			name: "missing smoke plan marker fails",
			mutate: func(files map[string]string) map[string]string {
				files["native/go/internal/smoke/core.go"] = strings.ReplaceAll(files["native/go/internal/smoke/core.go"], `plannedArguments["dryRun"] = true`, `plannedArguments["dryRun"] = false`)
				return files
			},
			want:       []string{"agent_readiness_marker_missing"},
			wantMarker: "smoke-plan-first-action",
		},
		{
			name: "missing agent decision smoke marker fails",
			mutate: func(files map[string]string) map[string]string {
				files["native/go/internal/smoke/core.go"] = strings.ReplaceAll(files["native/go/internal/smoke/core.go"], "runMCPAgentDecisionSmoke", "runMCPClientSmoke")
				return files
			},
			want:       []string{"agent_readiness_marker_missing"},
			wantMarker: "smoke-agent-decision-flow",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			repoPath := setupAgentReadinessRepo(t, tt.name, tt.mutate)
			result := runAgentReadinessCheck(t, repoPath)
			if result.OK != tt.wantOK {
				t.Fatalf("ok = %v, want %v; issues=%#v", result.OK, tt.wantOK, result.Issues)
			}
			codes := agentReadinessIssueCodes(result)
			for _, code := range tt.want {
				if !slices.Contains(codes, code) {
					t.Fatalf("issue codes %v do not include %q; issues=%#v", codes, code, result.Issues)
				}
			}
			if tt.wantMarker != "" && !agentReadinessIssueHasMarker(result, tt.wantMarker) {
				t.Fatalf("expected marker %q issue; issues=%#v", tt.wantMarker, result.Issues)
			}
			if tt.verify != nil {
				tt.verify(t, result)
			}
		})
	}
}

func setupAgentReadinessRepo(t *testing.T, name string, mutate func(map[string]string) map[string]string) string {
	t.Helper()
	repoPath := filepath.Join(t.TempDir(), filesystemSafeName(name))
	files := agentReadinessCompleteFiles()
	if mutate != nil {
		files = mutate(files)
	}
	for file, text := range files {
		writeText(t, filepath.Join(repoPath, filepath.FromSlash(file)), text)
	}
	return repoPath
}

func agentReadinessCompleteFiles() map[string]string {
	return map[string]string{
		"native/go/internal/core/catalog.go": strings.Join([]string{
			`"health"`,
			`"capabilities.list"`,
			`"provider.health"`,
			"var evidenceLevelSchema",
			"var maxOutputTokensSchema",
			`"expectedPlanId": JSONObject{"type": "string"}`,
			`"idempotencyKey": JSONObject{"type": "string"}`,
			`"exec.run"`,
			`"workflow.run"`,
		}, "\n"),
		"native/go/internal/core/runtime.go": strings.Join([]string{
			`"agentAutoStart":        false`,
			`"policyManifest": runtime.policyManifest`,
			"Use capabilities.list or tools/list to inspect supported tools.",
			"Check provider.health",
			`"recoverySummary"`,
			"nextEvidenceLevel",
			"nextInputPath",
		}, "\n"),
		"native/go/internal/core/plan.go": strings.Join([]string{
			`"nextTool"`,
			`"nextEvidenceLevel"`,
			`"nextInputPath"`,
		}, "\n"),
		"native/go/internal/mcpstdio/server.go": strings.Join([]string{
			"structuredContent",
			"outputBudget",
			"ApplyEvidenceLevel",
			"maxOutputTokens",
			"annotations",
		}, "\n"),
		"native/go/internal/core/runtime_test.go": strings.Join([]string{
			"TestHealthDebugResultIncludesOutputBudget",
			"recommended evidence =",
			"TestDefaultToolListMatchesContract",
			"Use capabilities.list or tools/list to inspect supported tools.",
			"expectedPlanId",
			"idempotencyKey",
		}, "\n"),
		"native/go/internal/smoke/core.go": strings.Join([]string{
			"StartMCPClient",
			"func runMCPAgentDecisionSmoke(",
			"mcp-agent-decision-smoke-ok",
			"outputBudget",
			"maxOutputTokens",
			"agentAutoStart",
			`plannedArguments["dryRun"] = true`,
			`acceptedArguments["idempotencyKey"] = "agent-decision-preview"`,
			"env.WINDOWS_CONTROL_MCP_ENABLE_EXEC",
		}, "\n"),
	}
}

func runAgentReadinessCheck(t *testing.T, repoPath string) AgentReadinessResult {
	t.Helper()
	result := CheckAgentReadiness(repoPath)
	payload, err := json.Marshal(result)
	if err != nil {
		t.Fatalf("agent readiness result must marshal as JSON: %v", err)
	}
	var decoded AgentReadinessResult
	if err := json.Unmarshal(payload, &decoded); err != nil {
		t.Fatalf("agent readiness output must unmarshal as JSON: %v", err)
	}
	return decoded
}

func agentReadinessIssueCodes(result AgentReadinessResult) []string {
	codes := make([]string, 0, len(result.Issues))
	for _, issue := range result.Issues {
		if code, ok := issue["code"].(string); ok {
			codes = append(codes, code)
		}
	}
	return codes
}

func agentReadinessIssueHasMarker(result AgentReadinessResult, marker string) bool {
	for _, issue := range result.Issues {
		if issue["marker"] == marker {
			return true
		}
	}
	return false
}
