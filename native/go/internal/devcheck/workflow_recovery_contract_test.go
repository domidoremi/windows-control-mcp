package devcheck

import (
	"encoding/json"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestWorkflowRecoveryContractCheckContract(t *testing.T) {
	tests := []struct {
		name       string
		mutate     func(map[string]string) map[string]string
		wantOK     bool
		want       []string
		wantMarker string
		verify     func(t *testing.T, result WorkflowRecoveryContractResult)
	}{
		{
			name:   "complete workflow recovery contract passes",
			wantOK: true,
			verify: func(t *testing.T, result WorkflowRecoveryContractResult) {
				if result.RequiredMarkerCount != 29 {
					t.Fatalf("requiredMarkerCount = %d, want 29", result.RequiredMarkerCount)
				}
			},
		},
		{
			name: "missing runtime source file fails",
			mutate: func(files map[string]string) map[string]string {
				delete(files, "native/go/internal/core/runtime.go")
				return files
			},
			want: []string{"workflow_recovery_contract_file_missing"},
		},
		{
			name: "missing expectedPlanId test marker fails",
			mutate: func(files map[string]string) map[string]string {
				files["native/go/internal/core/runtime_test.go"] = strings.ReplaceAll(files["native/go/internal/core/runtime_test.go"], "TestWorkflowRunEnforcesExpectedPlanIDBeforeExecutingSteps", "TestWorkflowRunHandlesPlanIDs")
				return files
			},
			want:       []string{"workflow_recovery_contract_marker_missing"},
			wantMarker: "test-expected-plan",
		},
		{
			name: "missing runtime inner patch guidance marker fails",
			mutate: func(files map[string]string) map[string]string {
				files["native/go/internal/core/runtime.go"] = strings.ReplaceAll(files["native/go/internal/core/runtime.go"], "Use patches returned by innerRecoveryWorkflowInputPatches.", "Use a valid recovery patch.")
				return files
			},
			want:       []string{"workflow_recovery_contract_marker_missing"},
			wantMarker: "runtime-inner-patch-guidance",
		},
		{
			name: "missing MCP workflow replay summary marker fails",
			mutate: func(files map[string]string) map[string]string {
				files["native/go/internal/core/runtime_test.go"] = strings.ReplaceAll(files["native/go/internal/core/runtime_test.go"], "TestWorkflowRunReplaysCompletedIdempotencyKey", "TestWorkflowRunReplaysCompletedIdempotencyConflict")
				return files
			},
			want:       []string{"workflow_recovery_contract_marker_missing"},
			wantMarker: "mcp-workflow-replay-summary",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			repoPath := setupWorkflowRecoveryContractRepo(t, tt.name, tt.mutate)
			result := runWorkflowRecoveryContractCheck(t, repoPath)
			if result.OK != tt.wantOK {
				t.Fatalf("ok = %v, want %v; issues=%#v", result.OK, tt.wantOK, result.Issues)
			}
			codes := workflowRecoveryIssueCodes(result)
			for _, code := range tt.want {
				if !slices.Contains(codes, code) {
					t.Fatalf("issue codes %v do not include %q; issues=%#v", codes, code, result.Issues)
				}
			}
			if tt.wantMarker != "" && !workflowRecoveryIssueHasMarker(result, tt.wantMarker) {
				t.Fatalf("expected marker %q issue; issues=%#v", tt.wantMarker, result.Issues)
			}
			if tt.verify != nil {
				tt.verify(t, result)
			}
		})
	}
}

func setupWorkflowRecoveryContractRepo(t *testing.T, name string, mutate func(map[string]string) map[string]string) string {
	t.Helper()
	repoPath := filepath.Join(t.TempDir(), filesystemSafeName(name))
	files := workflowRecoveryCompleteFiles()
	if mutate != nil {
		files = mutate(files)
	}
	for file, text := range files {
		writeText(t, filepath.Join(repoPath, filepath.FromSlash(file)), text)
	}
	return repoPath
}

func workflowRecoveryCompleteFiles() map[string]string {
	return map[string]string{
		"native/go/internal/core/plan.go": strings.Join([]string{
			`parsedRecoveryPatches := parseWorkflowRecoveryPatches(args["recoveryPatches"], len(steps))`,
			"steps = applyWorkflowRecoveryPatches(steps, parsedRecoveryPatches.patches)",
		}, "\n"),
		"native/go/internal/core/runtime.go": strings.Join([]string{
			"workflow.run recoveryPatches contains an unsupported patch.",
			`workflowRecoverySummary("refine-target", stringValue(plan.recoveryPatchError["reason"], "recoveryPatches"), true, "recoveryPatches"`,
			`planDiff("changed", tool.Name, plan.currentPlanID, expectedPlanID, idempotencyKey, plan.plannedTools, plan.planInputFields, "expectedPlanId"`,
			`planDiff("changed", tool.Name, plan.currentPlanID, expectedPlanID, idempotencyKey, plan.plannedTools, plan.planInputFields, "idempotencyKey"`,
			"workflowRunReplayPrefix",
			"addObjectFields(data, plan.recoveryPatchSummary)",
			"addObjectFields(evidence, plan.recoveryPatchSummary)",
			"Use patches returned by innerRecoveryWorkflowInputPatches.",
			"addObjectFields(recoverySummary, workflowInnerRecoveryHints(result, index))",
			`sourceAuditID: stringValue(audit["auditId"], "")`,
		}, "\n"),
		"native/go/internal/core/workflow_recovery_patch.go": strings.Join([]string{
			"func parseWorkflowRecoveryPatches",
			"func applyWorkflowRecoveryPatches",
			`hints["innerRecoveryWorkflowInputPatches"] = workflowInputPatches`,
		}, "\n"),
		"native/go/internal/core/runtime_test.go": strings.Join([]string{
			"TestWorkflowRunEnforcesExpectedPlanIDBeforeExecutingSteps",
			"TestWorkflowRunIgnoresResponseControlArgsForPlanIdentityAndReplay",
			"TestWorkflowRunReplaysCompletedIdempotencyKey",
			"TestWorkflowRunLiftsInnerRecoveryHintsFromFailedStep",
			"TestWorkflowRunRejectsInvalidRecoveryPatches",
			"TestWorkflowRunExposesPartialRecoveryPatchStateWhenLaterPatchRejected",
			"idempotency conflict missing current recovery patch evidence",
			"innerRecoveryWorkflowInputPatches",
			"recoveryPatchSourceAuditId",
			`replayEvidence["sourceAuditId"] != firstAuditID`,
			"sourceAuditId mismatch",
			"replay changed stored data",
			"missing first workflow audit",
		}, "\n"),
	}
}

func runWorkflowRecoveryContractCheck(t *testing.T, repoPath string) WorkflowRecoveryContractResult {
	t.Helper()
	result := CheckWorkflowRecoveryContract(repoPath)
	payload, err := json.Marshal(result)
	if err != nil {
		t.Fatalf("workflow recovery contract result must marshal as JSON: %v", err)
	}
	var decoded WorkflowRecoveryContractResult
	if err := json.Unmarshal(payload, &decoded); err != nil {
		t.Fatalf("workflow recovery contract output must unmarshal as JSON: %v", err)
	}
	return decoded
}

func workflowRecoveryIssueCodes(result WorkflowRecoveryContractResult) []string {
	codes := make([]string, 0, len(result.Issues))
	for _, issue := range result.Issues {
		if code, ok := issue["code"].(string); ok {
			codes = append(codes, code)
		}
	}
	return codes
}

func workflowRecoveryIssueHasMarker(result WorkflowRecoveryContractResult, marker string) bool {
	for _, issue := range result.Issues {
		if issue["marker"] == marker {
			return true
		}
	}
	return false
}
