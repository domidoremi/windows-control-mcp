package devcheck

import (
	"path/filepath"
)

type FileMarkerRequirement struct {
	Path    string              `json:"path"`
	Markers []MarkerRequirement `json:"markers"`
}

type FileMarkerResult struct {
	Path        string         `json:"path"`
	MarkerCount int            `json:"markerCount"`
	Markers     []MarkerStatus `json:"markers"`
}

type WorkflowRecoveryContractResult struct {
	OK                  bool               `json:"ok"`
	ProjectRoot         string             `json:"projectRoot"`
	RequiredFileCount   int                `json:"requiredFileCount"`
	RequiredMarkerCount int                `json:"requiredMarkerCount"`
	Files               []FileMarkerResult `json:"files"`
	IssueCount          int                `json:"issueCount"`
	Issues              []Issue            `json:"issues"`
}

var requiredWorkflowRecoveryFiles = []FileMarkerRequirement{
	{
		Path: "native/go/internal/core/plan.go",
		Markers: []MarkerRequirement{
			{
				ID:          "runtime-patch-parse",
				Text:        `parsedRecoveryPatches := parseWorkflowRecoveryPatches(args["recoveryPatches"], len(steps))`,
				Requirement: "workflow.run must parse recoveryPatches before planning or execution",
			},
			{
				ID:          "runtime-patch-apply",
				Text:        "steps = applyWorkflowRecoveryPatches(steps, parsedRecoveryPatches.patches)",
				Requirement: "workflow.run must apply valid recovery patches before plan identity is computed",
			},
		},
	},
	{
		Path: "native/go/internal/core/runtime.go",
		Markers: []MarkerRequirement{
			{
				ID:          "runtime-patch-reject-before-execution",
				Text:        "workflow.run recoveryPatches contains an unsupported patch.",
				Requirement: "unsupported recovery patches must fail before workflow steps or audit writes",
			},
			{
				ID:          "runtime-patch-next-input",
				Text:        `workflowRecoverySummary("refine-target", stringValue(plan.recoveryPatchError["reason"], "recoveryPatches"), true, "recoveryPatches"`,
				Requirement: "rejected recovery patches must expose the next input path for repair",
			},
			{
				ID:          "runtime-expected-plan-diff",
				Text:        `planDiff("changed", tool.Name, plan.currentPlanID, expectedPlanID, idempotencyKey, plan.plannedTools, plan.planInputFields, "expectedPlanId"`,
				Requirement: "expectedPlanId mismatch must expose a compact planDiff",
			},
			{
				ID:          "runtime-idempotency-plan-diff",
				Text:        `planDiff("changed", tool.Name, plan.currentPlanID, expectedPlanID, idempotencyKey, plan.plannedTools, plan.planInputFields, "idempotencyKey"`,
				Requirement: "idempotency plan conflicts must expose a compact planDiff",
			},
			{
				ID:          "runtime-workflow-replay-namespace",
				Text:        "workflowRunReplayPrefix",
				Requirement: "workflow.run replay entries must remain namespaced separately from automation.step",
			},
			{
				ID:          "runtime-stored-patch-evidence",
				Text:        "addObjectFields(data, plan.recoveryPatchSummary)",
				Requirement: "replay and idempotency conflicts must preserve stored recovery patch evidence",
			},
			{
				ID:          "runtime-current-patch-evidence",
				Text:        "addObjectFields(evidence, plan.recoveryPatchSummary)",
				Requirement: "idempotency conflicts must expose current recovery patch evidence",
			},
			{
				ID:          "runtime-inner-patch-guidance",
				Text:        "Use patches returned by innerRecoveryWorkflowInputPatches.",
				Requirement: "invalid recovery patch failures must point callers to inner recovery patch hints",
			},
			{
				ID:          "runtime-inner-recovery-hints",
				Text:        "addObjectFields(recoverySummary, workflowInnerRecoveryHints(result, index))",
				Requirement: "workflow failures must carry bounded inner recovery hints in outer recoverySummary",
			},
			{
				ID:          "runtime-source-audit-id",
				Text:        `sourceAuditID: stringValue(audit["auditId"], "")`,
				Requirement: "completed workflow replay records must retain their source audit id",
			},
		},
	},
	{
		Path: "native/go/internal/core/workflow_recovery_patch.go",
		Markers: []MarkerRequirement{
			{
				ID:          "patch-parser-boundary",
				Text:        "func parseWorkflowRecoveryPatches",
				Requirement: "Go recovery patch parsing must stay in the native workflow recovery boundary",
			},
			{
				ID:          "patch-apply-boundary",
				Text:        "func applyWorkflowRecoveryPatches",
				Requirement: "Go recovery patch application must stay in the native workflow recovery boundary",
			},
			{
				ID:          "patch-inner-handoff",
				Text:        `hints["innerRecoveryWorkflowInputPatches"] = workflowInputPatches`,
				Requirement: "inner recovery hints must produce workflow-level recovery patch handoff data",
			},
		},
	},
	{
		Path: "native/go/internal/core/runtime_test.go",
		Markers: []MarkerRequirement{
			{
				ID:          "test-expected-plan",
				Text:        "TestWorkflowRunEnforcesExpectedPlanIDBeforeExecutingSteps",
				Requirement: "core tests must cover expectedPlanId pre-execution rejection",
			},
			{
				ID:          "test-response-control-plan-identity",
				Text:        "TestWorkflowRunIgnoresResponseControlArgsForPlanIdentityAndReplay",
				Requirement: "core tests must cover response-control exclusion from workflow plan identity",
			},
			{
				ID:          "test-workflow-replay",
				Text:        "TestWorkflowRunReplaysCompletedIdempotencyKey",
				Requirement: "core tests must cover successful workflow idempotency replay",
			},
			{
				ID:          "test-inner-single-patch",
				Text:        "TestWorkflowRunLiftsInnerRecoveryHintsFromFailedStep",
				Requirement: "core tests must cover inner recovery hints mapped to workflow patch paths",
			},
			{
				ID:          "test-invalid-recovery-patch",
				Text:        "TestWorkflowRunRejectsInvalidRecoveryPatches",
				Requirement: "core tests must reject recovery patches outside workflow step arguments",
			},
			{
				ID:          "test-partial-recovery-patch",
				Text:        "TestWorkflowRunExposesPartialRecoveryPatchStateWhenLaterPatchRejected",
				Requirement: "core tests must cover partial recovery patch evidence",
			},
			{
				ID:          "test-current-patch-conflict",
				Text:        "idempotency conflict missing current recovery patch evidence",
				Requirement: "core tests must cover current recovery patch evidence on idempotency conflicts",
			},
			{
				ID:          "test-inner-patch-preview",
				Text:        "innerRecoveryWorkflowInputPatches",
				Requirement: "core tests must cover summary-level inner recovery patch previews",
			},
			{
				ID:          "test-patch-source-audit",
				Text:        "recoveryPatchSourceAuditId",
				Requirement: "core tests must cover recovery patch audit provenance",
			},
			{
				ID:          "mcp-workflow-replay-summary",
				Text:        "TestWorkflowRunReplaysCompletedIdempotencyKey",
				Requirement: "MCP adapter tests must cover compact workflow replay summary evidence",
			},
			{
				ID:          "mcp-replay-source-audit",
				Text:        `replayEvidence["sourceAuditId"] != firstAuditID`,
				Requirement: "MCP summary evidence must retain sourceAuditId for workflow replay",
			},
			{
				ID:          "mcp-conflict-source-audit",
				Text:        "sourceAuditId mismatch",
				Requirement: "MCP summary evidence must retain sourceAuditId for workflow idempotency conflicts",
			},
			{
				ID:          "mcp-summary-no-data",
				Text:        "replay changed stored data",
				Requirement: "MCP summary evidence must keep workflow conflict data compact",
			},
			{
				ID:          "mcp-standard-source-audit",
				Text:        "missing first workflow audit",
				Requirement: "MCP standard evidence must retain sourceAuditId for workflow conflicts",
			},
		},
	},
}

type workflowRecoveryContractChecker struct {
	root   string
	issues []Issue
}

func CheckWorkflowRecoveryContract(root string) WorkflowRecoveryContractResult {
	if root == "" {
		root = DefaultRoot()
	}
	absoluteRoot, err := filepath.Abs(root)
	if err == nil {
		root = absoluteRoot
	}
	checker := &workflowRecoveryContractChecker{
		root:   filepath.Clean(root),
		issues: []Issue{},
	}
	return checker.check()
}

func (checker *workflowRecoveryContractChecker) check() WorkflowRecoveryContractResult {
	fileResults := make([]FileMarkerResult, 0, len(requiredWorkflowRecoveryFiles))
	for _, fileRequirement := range requiredWorkflowRecoveryFiles {
		path := filepath.Join(checker.root, filepath.FromSlash(fileRequirement.Path))
		text, present := readOptionalUTF8(path)
		if !present {
			checker.addIssue("workflow_recovery_contract_file_missing", "Required workflow recovery contract source file is missing.", map[string]any{
				"path": fileRequirement.Path,
			})
		}
		markerResults := make([]MarkerStatus, 0, len(fileRequirement.Markers))
		for _, marker := range fileRequirement.Markers {
			markerPresent := present && containsText(text, marker.Text)
			if !markerPresent {
				checker.addIssue("workflow_recovery_contract_marker_missing", "Workflow recovery contract marker is missing.", map[string]any{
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
	return WorkflowRecoveryContractResult{
		OK:                  len(checker.issues) == 0,
		ProjectRoot:         checker.root,
		RequiredFileCount:   len(requiredWorkflowRecoveryFiles),
		RequiredMarkerCount: workflowRecoveryMarkerCount(),
		Files:               fileResults,
		IssueCount:          len(checker.issues),
		Issues:              checker.issues,
	}
}

func (checker *workflowRecoveryContractChecker) addIssue(code string, message string, details map[string]any) {
	issue := Issue{
		"code":    code,
		"message": message,
	}
	for key, value := range details {
		issue[key] = value
	}
	checker.issues = append(checker.issues, issue)
}

func workflowRecoveryMarkerCount() int {
	count := 0
	for _, file := range requiredWorkflowRecoveryFiles {
		count += len(file.Markers)
	}
	return count
}
