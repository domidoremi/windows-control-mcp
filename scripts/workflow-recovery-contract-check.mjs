import { existsSync, readFileSync } from "node:fs";
import { isAbsolute, join, resolve } from "node:path";

const defaultRoot = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const argv = process.argv.slice(2);
const root = resolveInputPath(readOption("--root") ?? defaultRoot);
const issues = [];

const requiredFiles = [
  {
    path: "native/go/internal/core/plan.go",
    markers: [
      {
        id: "runtime-patch-parse",
        text: 'parsedRecoveryPatches := parseWorkflowRecoveryPatches(args["recoveryPatches"], len(steps))',
        requirement: "workflow.run must parse recoveryPatches before planning or execution"
      },
      {
        id: "runtime-patch-apply",
        text: "steps = applyWorkflowRecoveryPatches(steps, parsedRecoveryPatches.patches)",
        requirement: "workflow.run must apply valid recovery patches before plan identity is computed"
      }
    ]
  },
  {
    path: "native/go/internal/core/runtime.go",
    markers: [
      {
        id: "runtime-patch-reject-before-execution",
        text: "workflow.run recoveryPatches contains an unsupported patch.",
        requirement: "unsupported recovery patches must fail before workflow steps or audit writes"
      },
      {
        id: "runtime-patch-next-input",
        text: 'workflowRecoverySummary("refine-target", stringValue(plan.recoveryPatchError["reason"], "recoveryPatches"), true, "recoveryPatches"',
        requirement: "rejected recovery patches must expose the next input path for repair"
      },
      {
        id: "runtime-expected-plan-diff",
        text: 'planDiff("changed", tool.Name, plan.currentPlanID, expectedPlanID, idempotencyKey, plan.plannedTools, plan.planInputFields, "expectedPlanId"',
        requirement: "expectedPlanId mismatch must expose a compact planDiff"
      },
      {
        id: "runtime-idempotency-plan-diff",
        text: 'planDiff("changed", tool.Name, plan.currentPlanID, expectedPlanID, idempotencyKey, plan.plannedTools, plan.planInputFields, "idempotencyKey"',
        requirement: "idempotency plan conflicts must expose a compact planDiff"
      },
      {
        id: "runtime-workflow-replay-namespace",
        text: "workflowRunReplayPrefix",
        requirement: "workflow.run replay entries must remain namespaced separately from automation.step"
      },
      {
        id: "runtime-stored-patch-evidence",
        text: "addObjectFields(data, plan.recoveryPatchSummary)",
        requirement: "replay and idempotency conflicts must preserve stored recovery patch evidence"
      },
      {
        id: "runtime-current-patch-evidence",
        text: "addObjectFields(evidence, plan.recoveryPatchSummary)",
        requirement: "idempotency conflicts must expose current recovery patch evidence"
      },
      {
        id: "runtime-inner-patch-guidance",
        text: "Use patches returned by innerRecoveryWorkflowInputPatches.",
        requirement: "invalid recovery patch failures must point callers to inner recovery patch hints"
      },
      {
        id: "runtime-inner-recovery-hints",
        text: "addObjectFields(recoverySummary, workflowInnerRecoveryHints(result, index))",
        requirement: "workflow failures must carry bounded inner recovery hints in outer recoverySummary"
      },
      {
        id: "runtime-source-audit-id",
        text: 'sourceAuditID: stringValue(audit["auditId"], "")',
        requirement: "completed workflow replay records must retain their source audit id"
      }
    ]
  },
  {
    path: "native/go/internal/core/workflow_recovery_patch.go",
    markers: [
      {
        id: "patch-parser-boundary",
        text: "func parseWorkflowRecoveryPatches",
        requirement: "Go recovery patch parsing must stay in the native workflow recovery boundary"
      },
      {
        id: "patch-apply-boundary",
        text: "func applyWorkflowRecoveryPatches",
        requirement: "Go recovery patch application must stay in the native workflow recovery boundary"
      },
      {
        id: "patch-inner-handoff",
        text: 'hints["innerRecoveryWorkflowInputPatches"] = workflowInputPatches',
        requirement: "inner recovery hints must produce workflow-level recovery patch handoff data"
      }
    ]
  },
  {
    path: "native/go/internal/core/runtime_test.go",
    markers: [
      {
        id: "test-expected-plan",
        text: "TestWorkflowRunEnforcesExpectedPlanIDBeforeExecutingSteps",
        requirement: "core tests must cover expectedPlanId pre-execution rejection"
      },
      {
        id: "test-response-control-plan-identity",
        text: "TestWorkflowRunIgnoresResponseControlArgsForPlanIdentityAndReplay",
        requirement: "core tests must cover response-control exclusion from workflow plan identity"
      },
      {
        id: "test-workflow-replay",
        text: "TestWorkflowRunReplaysCompletedIdempotencyKey",
        requirement: "core tests must cover successful workflow idempotency replay"
      },
      {
        id: "test-inner-single-patch",
        text: "TestWorkflowRunLiftsInnerRecoveryHintsFromFailedStep",
        requirement: "core tests must cover inner recovery hints mapped to workflow patch paths"
      },
      {
        id: "test-invalid-recovery-patch",
        text: "TestWorkflowRunRejectsInvalidRecoveryPatches",
        requirement: "core tests must reject recovery patches outside workflow step arguments"
      },
      {
        id: "test-partial-recovery-patch",
        text: "TestWorkflowRunExposesPartialRecoveryPatchStateWhenLaterPatchRejected",
        requirement: "core tests must cover partial recovery patch evidence"
      },
      {
        id: "test-current-patch-conflict",
        text: "idempotency conflict missing current recovery patch evidence",
        requirement: "core tests must cover current recovery patch evidence on idempotency conflicts"
      },
      {
        id: "test-inner-patch-preview",
        text: "innerRecoveryWorkflowInputPatches",
        requirement: "core tests must cover summary-level inner recovery patch previews"
      },
      {
        id: "test-patch-source-audit",
        text: "recoveryPatchSourceAuditId",
        requirement: "core tests must cover recovery patch audit provenance"
      },
      {
        id: "mcp-workflow-replay-summary",
        text: "TestWorkflowRunReplaysCompletedIdempotencyKey",
        requirement: "MCP adapter tests must cover compact workflow replay summary evidence"
      },
      {
        id: "mcp-replay-source-audit",
        text: "replayEvidence[\"sourceAuditId\"] != firstAuditID",
        requirement: "MCP summary evidence must retain sourceAuditId for workflow replay"
      },
      {
        id: "mcp-conflict-source-audit",
        text: "sourceAuditId mismatch",
        requirement: "MCP summary evidence must retain sourceAuditId for workflow idempotency conflicts"
      },
      {
        id: "mcp-summary-no-data",
        text: "replay changed stored data",
        requirement: "MCP summary evidence must keep workflow conflict data compact"
      },
      {
        id: "mcp-standard-source-audit",
        text: "missing first workflow audit",
        requirement: "MCP standard evidence must retain sourceAuditId for workflow conflicts"
      }
    ]
  }
];

function readOption(name) {
  const index = argv.indexOf(name);
  if (index !== -1) {
    return argv[index + 1] ?? null;
  }
  const prefix = `${name}=`;
  const inline = argv.find((item) => item.startsWith(prefix));
  return inline ? inline.slice(prefix.length) : null;
}

function resolveInputPath(path) {
  return isAbsolute(path) ? path : join(defaultRoot, path);
}

function addIssue(code, message, details = {}) {
  issues.push({ code, message, ...details });
}

const fileResults = [];

for (const fileRequirement of requiredFiles) {
  const path = join(root, fileRequirement.path);
  const text = existsSync(path) ? readFileSync(path, "utf8").replace(/^\uFEFF/, "") : null;
  if (text === null) {
    addIssue("workflow_recovery_contract_file_missing", "Required workflow recovery contract source file is missing.", {
      path: fileRequirement.path
    });
  }
  const markerResults = fileRequirement.markers.map((marker) => {
    const present = text === null ? false : text.includes(marker.text);
    if (!present) {
      addIssue("workflow_recovery_contract_marker_missing", "Workflow recovery contract marker is missing.", {
        path: fileRequirement.path,
        marker: marker.id,
        requirement: marker.requirement
      });
    }
    return {
      id: marker.id,
      requirement: marker.requirement,
      present
    };
  });
  fileResults.push({
    path: fileRequirement.path,
    markerCount: markerResults.length,
    markers: markerResults
  });
}

const result = {
  ok: issues.length === 0,
  projectRoot: root,
  requiredFileCount: requiredFiles.length,
  requiredMarkerCount: requiredFiles.reduce((count, file) => count + file.markers.length, 0),
  files: fileResults,
  issueCount: issues.length,
  issues
};

console.log(JSON.stringify(result));

if (!result.ok) {
  process.exit(1);
}
