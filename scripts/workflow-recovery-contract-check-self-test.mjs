import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { assertContractOutputShape } from "./contract-output-shape.mjs";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const workflowRecoveryCheckPath = join(root, "scripts", "workflow-recovery-contract-check.mjs");
const tempDir = mkdtempSync(join(tmpdir(), "wcm-workflow-recovery-contract-"));
const tests = [];

const completeFiles = {
  "native/go/internal/core/plan.go": [
    "parsedRecoveryPatches := parseWorkflowRecoveryPatches(args[\"recoveryPatches\"], len(steps))",
    "steps = applyWorkflowRecoveryPatches(steps, parsedRecoveryPatches.patches)"
  ].join("\n"),
  "native/go/internal/core/runtime.go": [
    "workflow.run recoveryPatches contains an unsupported patch.",
    "workflowRecoverySummary(\"refine-target\", stringValue(plan.recoveryPatchError[\"reason\"], \"recoveryPatches\"), true, \"recoveryPatches\"",
    "planDiff(\"changed\", tool.Name, plan.currentPlanID, expectedPlanID, idempotencyKey, plan.plannedTools, plan.planInputFields, \"expectedPlanId\"",
    "planDiff(\"changed\", tool.Name, plan.currentPlanID, expectedPlanID, idempotencyKey, plan.plannedTools, plan.planInputFields, \"idempotencyKey\"",
    "workflowRunReplayPrefix",
    "addObjectFields(data, plan.recoveryPatchSummary)",
    "addObjectFields(evidence, plan.recoveryPatchSummary)",
    "Use patches returned by innerRecoveryWorkflowInputPatches.",
    "addObjectFields(recoverySummary, workflowInnerRecoveryHints(result, index))",
    "sourceAuditID: stringValue(audit[\"auditId\"], \"\")"
  ].join("\n"),
  "native/go/internal/core/workflow_recovery_patch.go": [
    "func parseWorkflowRecoveryPatches",
    "func applyWorkflowRecoveryPatches",
    "hints[\"innerRecoveryWorkflowInputPatches\"] = workflowInputPatches"
  ].join("\n"),
  "native/go/internal/core/runtime_test.go": [
    "TestWorkflowRunEnforcesExpectedPlanIDBeforeExecutingSteps",
    "TestWorkflowRunIgnoresResponseControlArgsForPlanIdentityAndReplay",
    "TestWorkflowRunReplaysCompletedIdempotencyKey",
    "TestWorkflowRunLiftsInnerRecoveryHintsFromFailedStep",
    "TestWorkflowRunRejectsInvalidRecoveryPatches",
    "TestWorkflowRunExposesPartialRecoveryPatchStateWhenLaterPatchRejected",
    "idempotency conflict missing current recovery patch evidence",
    "innerRecoveryWorkflowInputPatches",
    "recoveryPatchSourceAuditId",
    "replayEvidence[\"sourceAuditId\"] != firstAuditID",
    "sourceAuditId mismatch",
    "replay changed stored data",
    "missing first workflow audit"
  ].join("\n")
};

function writeText(path, text) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text, "utf8");
}

function setupRepo(name, mutate = (files) => files) {
  const repoPath = join(tempDir, name);
  const files = mutate({ ...completeFiles });
  for (const [file, text] of Object.entries(files)) {
    writeText(join(repoPath, file), text);
  }
  return repoPath;
}

function runWorkflowRecoveryCheck(repoPath) {
  const result = spawnSync(process.execPath, [workflowRecoveryCheckPath, "--root", repoPath], {
    cwd: root,
    encoding: "utf8",
    windowsHide: true
  });
  if (result.error) {
    throw result.error;
  }
  const stdout = String(result.stdout ?? "").trim();
  let json = null;
  try {
    json = JSON.parse(stdout);
  } catch (error) {
    throw new Error(`workflow_recovery_contract_check_output_not_json: ${error instanceof Error ? error.message : String(error)}; stdout=${stdout}`);
  }
  const output = {
    status: result.status ?? 1,
    json
  };
  assertContractOutputShape(output, expect);
  return output;
}

function expect(condition, message, details = {}) {
  if (!condition) {
    const error = new Error(message);
    error.details = details;
    throw error;
  }
}

function issueCodes(result) {
  return Array.isArray(result.json.issues) ? result.json.issues.map((issue) => issue.code) : [];
}

function record(name, run) {
  try {
    run();
    tests.push({ name, ok: true });
  } catch (error) {
    tests.push({
      name,
      ok: false,
      message: error instanceof Error ? error.message : String(error),
      details: error?.details ?? null
    });
  }
}

try {
  record("complete workflow recovery contract passes", () => {
    const result = runWorkflowRecoveryCheck(setupRepo("valid"));
    expect(result.status === 0, "expected complete workflow recovery contract status 0", { status: result.status, issues: result.json.issues });
    expect(result.json.requiredMarkerCount === 29, "expected twenty-nine workflow recovery markers", result.json);
  });

  record("missing runtime source file fails", () => {
    const result = runWorkflowRecoveryCheck(setupRepo("missing-runtime", (files) => {
      delete files["native/go/internal/core/runtime.go"];
      return files;
    }));
    expect(result.status !== 0, "expected missing runtime source failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("workflow_recovery_contract_file_missing"), "expected workflow_recovery_contract_file_missing", result.json.issues);
  });

  record("missing expectedPlanId test marker fails", () => {
    const result = runWorkflowRecoveryCheck(setupRepo("missing-expected-plan-test", (files) => ({
      ...files,
      "native/go/internal/core/runtime_test.go": files["native/go/internal/core/runtime_test.go"].replace("TestWorkflowRunEnforcesExpectedPlanIDBeforeExecutingSteps", "TestWorkflowRunHandlesPlanIDs")
    })));
    expect(result.status !== 0, "expected missing expectedPlanId test marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "test-expected-plan"), "expected test-expected-plan marker issue", result.json.issues);
  });

  record("missing runtime inner patch guidance marker fails", () => {
    const result = runWorkflowRecoveryCheck(setupRepo("missing-inner-patch-guidance", (files) => ({
      ...files,
      "native/go/internal/core/runtime.go": files["native/go/internal/core/runtime.go"].replace("Use patches returned by innerRecoveryWorkflowInputPatches.", "Use a valid recovery patch.")
    })));
    expect(result.status !== 0, "expected missing inner patch guidance failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "runtime-inner-patch-guidance"), "expected runtime-inner-patch-guidance marker issue", result.json.issues);
  });

  record("missing MCP workflow replay summary marker fails", () => {
    const result = runWorkflowRecoveryCheck(setupRepo("missing-mcp-workflow-replay", (files) => ({
      ...files,
      "native/go/internal/core/runtime_test.go": files["native/go/internal/core/runtime_test.go"].replace("TestWorkflowRunReplaysCompletedIdempotencyKey", "TestWorkflowRunReplaysCompletedIdempotencyConflict")
    })));
    expect(result.status !== 0, "expected missing MCP workflow replay marker failure", { status: result.status, issues: result.json.issues });
    expect(result.json.issues.some((issue) => issue.marker === "mcp-workflow-replay-summary"), "expected mcp-workflow-replay-summary marker issue", result.json.issues);
  });
} finally {
  rmSync(tempDir, { recursive: true, force: true });
}

const result = {
  ok: tests.every((test) => test.ok),
  testCount: tests.length,
  tests
};

console.log(JSON.stringify(result));

if (!result.ok) {
  process.exit(1);
}
