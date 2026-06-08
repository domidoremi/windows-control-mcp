import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { assertContractOutputShape } from "./contract-output-shape.mjs";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const matrixPath = join(root, "scripts", "validation-matrix.mjs");
const packageJsonPath = join(root, "package.json");
const tempDir = mkdtempSync(join(tmpdir(), "wcm-validation-matrix-"));
const tests = [];

function runMatrix(args, options = {}) {
  const result = spawnSync(process.execPath, [options.matrixPath ?? matrixPath, ...args], {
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
    throw new Error(`matrix_output_not_json: ${error instanceof Error ? error.message : String(error)}; stdout=${stdout}`);
  }
  const output = {
    status: result.status ?? 1,
    stderr: result.stderr ?? "",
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

function writeState(path, risk, options = {}) {
  writeFileSync(path, `\uFEFF${JSON.stringify({
    generatedAt: options.generatedAt ?? new Date().toISOString(),
    mode: "PreHeavy",
    memory: {
      risk,
      freePhysicalGB: risk === "ok" ? 16 : 2,
      usedPercent: risk === "ok" ? 50 : 93
    },
    registered: {
      running: 0
    },
    codexRelated: {
      unattributed: 0
    },
    requiredBehavior: ["self-test"]
  })}`, "utf8");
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

const okStatePath = join(tempDir, "state-ok.json");
const dangerStatePath = join(tempDir, "state-danger.json");
const lowMemoryStatePath = join(tempDir, "state-low-memory.json");
const staleStatePath = join(tempDir, "state-stale.json");
const invalidStatePath = join(tempDir, "invalid-state.json");
const missingStatePath = join(tempDir, "missing-state.json");
const noProjectsScriptPath = join(tempDir, "no-projects-output.mjs");
const packageOverridePath = join(tempDir, "package.json");
const missingPackageScriptPath = join(tempDir, "missing-package-script.json");
const unclassifiedPackageScriptPath = join(tempDir, "unclassified-package-script.json");
const missingSupportingPackageScriptPath = join(tempDir, "missing-supporting-package-script.json");
const untrackedCheckScriptFilePath = join(tempDir, "untracked-check-script-file.json");
const missingScriptRoot = join(tempDir, "missing-script-root");

try {
  writeState(okStatePath, "ok");
  writeState(dangerStatePath, "danger");
  writeState(lowMemoryStatePath, "low-memory");
  writeState(staleStatePath, "ok", { generatedAt: new Date(Date.now() - 3600_000).toISOString() });
  writeFileSync(invalidStatePath, "{\"generatedAt\":\"2026-06-07T00:00:00.000Z\",", "utf8");
  writeFileSync(
    noProjectsScriptPath,
    "console.log('No projects matched the filters in \"G:\\\\Project\\\\windows-control-mcp\"');\n",
    "utf8"
  );
  const packageOverride = JSON.parse(readFileSync(packageJsonPath, "utf8").replace(/^\uFEFF/, ""));
  packageOverride.scripts = {
    ...packageOverride.scripts,
    "build:ts": `${process.execPath} ${noProjectsScriptPath}`
  };
  writeFileSync(packageOverridePath, JSON.stringify(packageOverride, null, 2), "utf8");
  const missingPackageScript = JSON.parse(readFileSync(packageJsonPath, "utf8").replace(/^\uFEFF/, ""));
  delete missingPackageScript.scripts["check:client-config"];
  writeFileSync(missingPackageScriptPath, JSON.stringify(missingPackageScript, null, 2), "utf8");
  const unclassifiedPackageScript = JSON.parse(readFileSync(packageJsonPath, "utf8").replace(/^\uFEFF/, ""));
  unclassifiedPackageScript.scripts["smoke:unclassified"] = "node -e \"process.exit(0)\"";
  writeFileSync(unclassifiedPackageScriptPath, JSON.stringify(unclassifiedPackageScript, null, 2), "utf8");
  const missingSupportingPackageScript = JSON.parse(readFileSync(packageJsonPath, "utf8").replace(/^\uFEFF/, ""));
  delete missingSupportingPackageScript.scripts["smoke:performance"];
  writeFileSync(missingSupportingPackageScriptPath, JSON.stringify(missingSupportingPackageScript, null, 2), "utf8");
  const untrackedCheckScriptFile = JSON.parse(readFileSync(packageJsonPath, "utf8").replace(/^\uFEFF/, ""));
  untrackedCheckScriptFile.scripts["check:workspace"] = "node scripts/optional-smoke.mjs";
  writeFileSync(untrackedCheckScriptFilePath, JSON.stringify(untrackedCheckScriptFile, null, 2), "utf8");
  const unreachableAcceptancePackage = JSON.parse(readFileSync(packageJsonPath, "utf8").replace(/^\uFEFF/, ""));
  unreachableAcceptancePackage.scripts["check:unreachable-acceptance"] = "node -e \"process.exit(0)\"";
  const unreachableAcceptancePackagePath = join(tempDir, "unreachable-acceptance-package.json");
  writeFileSync(unreachableAcceptancePackagePath, JSON.stringify(unreachableAcceptancePackage, null, 2), "utf8");
  const unreachableAcceptanceMatrixPath = join(tempDir, "validation-matrix-unreachable-acceptance.mjs");
  writeFileSync(
    unreachableAcceptanceMatrixPath,
    readFileSync(matrixPath, "utf8").replace(
      'acceptance: ["check:publication", "check:publication-self-test"]',
      'acceptance: ["check:publication", "check:publication-self-test", "check:unreachable-acceptance"]'
    ),
    "utf8"
  );
  const duplicateIdsMatrixPath = join(tempDir, "validation-matrix-duplicate-ids.mjs");
  writeFileSync(
    duplicateIdsMatrixPath,
    readFileSync(matrixPath, "utf8")
      .replace('id: "p5-publication-boundary"', 'id: "p0-doc-command-boundary"')
      .replace('id: "host-provider-smoke"', 'id: "core-smoke"'),
    "utf8"
  );
  const duplicatePhaseScriptMatrixPath = join(tempDir, "validation-matrix-duplicate-phase-script.mjs");
  writeFileSync(
    duplicatePhaseScriptMatrixPath,
    readFileSync(matrixPath, "utf8").replace('script: "check:host-provider"', 'script: "check:core-smoke"'),
    "utf8"
  );
  const duplicatePhaseCommandMatrixPath = join(tempDir, "validation-matrix-duplicate-phase-command.mjs");
  writeFileSync(
    duplicatePhaseCommandMatrixPath,
    readFileSync(matrixPath, "utf8").replace(
      '"check:workspace", "check:script-references-self-test"',
      '"check:workspace", "check:workspace", "check:script-references-self-test"'
    ),
    "utf8"
  );
  const missingPnpmDirMarkerMatrixPath = join(tempDir, "validation-matrix-missing-pnpm-dir-marker.mjs");
  writeFileSync(
    missingPnpmDirMarkerMatrixPath,
    readFileSync(matrixPath, "utf8").replace("filtered-pnpm-exec/pnpm-dir/powershell-command", "filtered-pnpm-exec/powershell-command"),
    "utf8"
  );
  const missingProtocolAnnotationsMarkerMatrixPath = join(tempDir, "validation-matrix-missing-protocol-annotations-marker.mjs");
  writeFileSync(
    missingProtocolAnnotationsMarkerMatrixPath,
    readFileSync(matrixPath, "utf8").replace("structuredContent, outputSchema, annotations, error codes", "structuredContent, outputSchema, error codes"),
    "utf8"
  );
  const missingInstallNextActionsMarkerMatrixPath = join(tempDir, "validation-matrix-missing-install-next-actions-marker.mjs");
  writeFileSync(
    missingInstallNextActionsMarkerMatrixPath,
    readFileSync(matrixPath, "utf8").replace("configStatus, issues, warnings, nextActions, strict-mode failures, Codex TOML target diagnostics, agent session runtime process diagnostics, bounded process previews, sessionReadinessStatus, duplicate runtime process warnings, currentSessionToolListInspected=false evidence, caller-supplied client tool-list evidence, required client surface tools, missing client surface tools, namespace observed evidence, and Node/PowerShell", "configStatus, issues, warnings, strict-mode failures, Codex TOML target diagnostics, agent session runtime process diagnostics, bounded process previews, sessionReadinessStatus, duplicate runtime process warnings, currentSessionToolListInspected=false evidence, caller-supplied client tool-list evidence, required client surface tools, missing client surface tools, namespace observed evidence, and Node/PowerShell"),
    "utf8"
  );
  const missingInstallWarningsMarkerMatrixPath = join(tempDir, "validation-matrix-missing-install-warnings-marker.mjs");
  writeFileSync(
    missingInstallWarningsMarkerMatrixPath,
    readFileSync(matrixPath, "utf8").replace("configStatus, issues, warnings, nextActions", "configStatus, issues, nextActions"),
    "utf8"
  );
  const missingInstallCodexTomlMarkerMatrixPath = join(tempDir, "validation-matrix-missing-install-codex-toml-marker.mjs");
  writeFileSync(
    missingInstallCodexTomlMarkerMatrixPath,
    readFileSync(matrixPath, "utf8").replace("strict-mode failures, Codex TOML target diagnostics, agent session runtime process diagnostics", "strict-mode failures, agent session runtime process diagnostics"),
    "utf8"
  );
  const missingInstallRuntimeProcessMarkerMatrixPath = join(tempDir, "validation-matrix-missing-install-runtime-process-marker.mjs");
  writeFileSync(
    missingInstallRuntimeProcessMarkerMatrixPath,
    readFileSync(matrixPath, "utf8").replace("agent session runtime process diagnostics, ", ""),
    "utf8"
  );
  const missingInstallBoundedProcessMarkerMatrixPath = join(tempDir, "validation-matrix-missing-install-bounded-process-marker.mjs");
  writeFileSync(
    missingInstallBoundedProcessMarkerMatrixPath,
    readFileSync(matrixPath, "utf8").replace("bounded process previews, ", ""),
    "utf8"
  );
  const missingInstallReadinessMarkerMatrixPath = join(tempDir, "validation-matrix-missing-install-readiness-marker.mjs");
  writeFileSync(
    missingInstallReadinessMarkerMatrixPath,
    readFileSync(matrixPath, "utf8").replace("sessionReadinessStatus, ", ""),
    "utf8"
  );
  const missingInstallDuplicateRuntimeMarkerMatrixPath = join(tempDir, "validation-matrix-missing-install-duplicate-runtime-marker.mjs");
  writeFileSync(
    missingInstallDuplicateRuntimeMarkerMatrixPath,
    readFileSync(matrixPath, "utf8").replace("duplicate runtime process warnings, ", ""),
    "utf8"
  );
  const missingInstallCurrentSessionMarkerMatrixPath = join(tempDir, "validation-matrix-missing-install-current-session-marker.mjs");
  writeFileSync(
    missingInstallCurrentSessionMarkerMatrixPath,
    readFileSync(matrixPath, "utf8").replace("currentSessionToolListInspected=false evidence, ", ""),
    "utf8"
  );
  const missingInstallClientToolListMarkerMatrixPath = join(tempDir, "validation-matrix-missing-install-client-tool-list-marker.mjs");
  writeFileSync(
    missingInstallClientToolListMarkerMatrixPath,
    readFileSync(matrixPath, "utf8").replace("caller-supplied client tool-list evidence, ", ""),
    "utf8"
  );
  const missingWorkflowRecoveryPatchMarkerMatrixPath = join(tempDir, "validation-matrix-missing-workflow-recovery-patch-marker.mjs");
  writeFileSync(
    missingWorkflowRecoveryPatchMarkerMatrixPath,
    readFileSync(matrixPath, "utf8").replace("plan identity, replay, audit behavior, recovery patch behavior, summary evidence, and inner recovery workflow patch hints", "plan identity, replay, audit behavior, summary evidence, and inner recovery workflow patch hints"),
    "utf8"
  );
  const missingProviderHealthMarkerMatrixPath = join(tempDir, "validation-matrix-missing-provider-health-marker.mjs");
  writeFileSync(
    missingProviderHealthMarkerMatrixPath,
    readFileSync(matrixPath, "utf8").replace("provider.health diagnostics, Windows Host status evidence", "provider diagnostics, Windows Host status evidence"),
    "utf8"
  );
  const missingApprovedBinMarkerMatrixPath = join(tempDir, "validation-matrix-missing-approved-bin-marker.mjs");
  writeFileSync(
    missingApprovedBinMarkerMatrixPath,
    readFileSync(matrixPath, "utf8").replace("package files, approved bin commands, entrypoints", "package files, entrypoints"),
    "utf8"
  );
  const missingSupportingCoverageMatrixPath = join(tempDir, "validation-matrix-missing-supporting-coverage.mjs");
  writeFileSync(
    missingSupportingCoverageMatrixPath,
    readFileSync(matrixPath, "utf8").replace(
      'coveredBy: ["smoke:host-named-pipe", "smoke:host-exec-probe", "smoke:uia-action"]',
      'coveredBy: ["smoke:missing-performance-coverage"]'
    ),
    "utf8"
  );
  const unreachableSupportingCoverageMatrixPath = join(tempDir, "validation-matrix-unreachable-supporting-coverage.mjs");
  writeFileSync(
    unreachableSupportingCoverageMatrixPath,
    readFileSync(matrixPath, "utf8").replace(
      'coveredBy: ["smoke:host-named-pipe", "smoke:host-exec-probe", "smoke:uia-action"]',
      'coveredBy: ["smoke:agent-lifecycle"]'
    ),
    "utf8"
  );
  const insufficientSupportingCoverageMatrixPath = join(tempDir, "validation-matrix-insufficient-supporting-coverage.mjs");
  writeFileSync(
    insufficientSupportingCoverageMatrixPath,
    readFileSync(matrixPath, "utf8").replace(
      'coveredBy: ["smoke:host-named-pipe", "smoke:host-exec-probe", "smoke:uia-action"]',
      'coveredBy: ["smoke"]'
    ),
    "utf8"
  );
  const mismatchedPhaseScript = JSON.parse(readFileSync(packageJsonPath, "utf8").replace(/^\uFEFF/, ""));
  mismatchedPhaseScript.scripts["check:core-smoke"] = "node scripts/validation-matrix.mjs --phase lightweight --run --allow-resource medium";
  const mismatchedPhaseScriptPath = join(tempDir, "mismatched-phase-script.json");
  writeFileSync(mismatchedPhaseScriptPath, JSON.stringify(mismatchedPhaseScript, null, 2), "utf8");
  const mismatchedAggregateScript = JSON.parse(readFileSync(packageJsonPath, "utf8").replace(/^\uFEFF/, ""));
  mismatchedAggregateScript.scripts["check:all"] = "node scripts/validation-matrix.mjs --run-all --allow-resource medium";
  const mismatchedAggregateScriptPath = join(tempDir, "mismatched-aggregate-script.json");
  writeFileSync(mismatchedAggregateScriptPath, JSON.stringify(mismatchedAggregateScript, null, 2), "utf8");
  mkdirSync(missingScriptRoot, { recursive: true });
  writeFileSync(join(missingScriptRoot, "package.json"), JSON.stringify(JSON.parse(readFileSync(packageJsonPath, "utf8").replace(/^\uFEFF/, "")), null, 2), "utf8");

  record("bom self-state is accepted", () => {
    const result = runMatrix(["--self-state-path", okStatePath]);
    expect(result.status === 0, "expected matrix status 0", { status: result.status, issues: result.json.issues });
    expect(result.json.resourceState?.available === true, "expected resourceState.available=true", result.json.resourceState);
    expect(result.json.resourceState?.risk === "ok", "expected resourceState.risk=ok", result.json.resourceState);
    expect(result.json.resourceState?.readAttempts === 1, "expected one successful read attempt", result.json.resourceState);
    expect(result.json.resourceState?.fresh === true, "expected fresh self-state", result.json.resourceState);
    expect(typeof result.json.resourceState?.ageSeconds === "number", "expected self-state ageSeconds", result.json.resourceState);
  });

  record("invalid self-state reports retry attempts", () => {
    const result = runMatrix(["--self-state-path", invalidStatePath]);
    expect(result.status === 0, "expected invalid self-state to keep low-resource matrix status 0", { status: result.status, issues: result.json.issues });
    expect(result.json.resourceState?.available === false, "expected invalid self-state unavailable", result.json.resourceState);
    expect(result.json.resourceState?.readAttempts === 3, "expected three self-state read attempts", result.json.resourceState);
    expect(typeof result.json.resourceState?.readError === "string", "expected readError string", result.json.resourceState);
  });

  record("describe exposes matrix phase entrypoints and track acceptance", () => {
    const result = runMatrix(["--describe"]);
    expect(result.status === 0, "expected describe status 0", { status: result.status, json: result.json });
    const phaseScripts = Array.isArray(result.json.validationPhases)
      ? result.json.validationPhases.map((phase) => phase.script)
      : [];
    const aggregateScripts = Array.isArray(result.json.aggregateValidationEntrypoints)
      ? result.json.aggregateValidationEntrypoints.map((entrypoint) => entrypoint.script)
      : [];
    const acceptanceCommands = Array.isArray(result.json.tracks)
      ? result.json.tracks.flatMap((track) => Array.isArray(track.acceptance) ? track.acceptance : [])
      : [];
    expect(phaseScripts.includes("check:lightweight"), "expected lightweight phase script", phaseScripts);
    expect(phaseScripts.includes("check:host-provider"), "expected host provider phase script", phaseScripts);
    expect(aggregateScripts.includes("check:all"), "expected aggregate check:all script", aggregateScripts);
    expect(result.json.phaseReachableCommands.includes("check:diff-whitespace"), "expected diff whitespace phase command", result.json.phaseReachableCommands);
    expect(result.json.validationEntrypointCommands.includes("check:all"), "expected check:all validation entrypoint", result.json.validationEntrypointCommands);
    expect(acceptanceCommands.includes("check:readme-commands"), "expected README command guard acceptance", acceptanceCommands);
    expect(acceptanceCommands.includes("check:diff-whitespace"), "expected diff whitespace acceptance", acceptanceCommands);
    expect(acceptanceCommands.includes("check:all"), "expected check:all delivery acceptance", acceptanceCommands);
    expect(acceptanceCommands.includes("smoke:install-rollback"), "expected install rollback acceptance", acceptanceCommands);
    expect(acceptanceCommands.includes("check:provider-host-contract"), "expected provider host contract acceptance", acceptanceCommands);
    expect(acceptanceCommands.includes("check:provider-host-contract-self-test"), "expected provider host contract self-test acceptance", acceptanceCommands);
    expect(acceptanceCommands.includes("check:workflow-recovery-contract"), "expected workflow recovery contract acceptance", acceptanceCommands);
    expect(acceptanceCommands.includes("check:workflow-recovery-contract-self-test"), "expected workflow recovery contract self-test acceptance", acceptanceCommands);
    expect(result.json.summary?.trackCount === result.json.tracks.length, "expected summary track count", result.json.summary);
    expect(result.json.summary?.phaseCount === result.json.validationPhases.length, "expected summary phase count", result.json.summary);
    expect(result.json.summary?.aggregateEntrypointCount === result.json.aggregateValidationEntrypoints.length, "expected summary aggregate count", result.json.summary);
    expect(result.json.summary?.packageScriptCount === result.json.packageScriptClassifications.length, "expected summary package script count", result.json.summary);
    expect(result.json.summary?.classifiedPackageScriptCount === result.json.packageScriptClassifications.length, "expected all package scripts classified", result.json.summary);
    expect(result.json.summary?.supportingPackageScriptCount === result.json.supportingPackageScripts.length, "expected supporting package script count", result.json.summary);
    expect(result.json.summary?.supportingPackageScriptReachableCoverageCount === result.json.supportingPackageScripts.length, "expected all supporting package scripts to have reachable coverage", result.json.summary);
    expect(result.json.summary?.supportingPackageScriptSufficientCoverageCount === result.json.supportingPackageScripts.length, "expected all supporting package scripts to have sufficient resource coverage", result.json.summary);
    expect(result.json.summary?.unclassifiedPackageScriptCount === 0, "expected zero unclassified package scripts", result.json.summary);
    expect(result.json.summary?.resourceClassCounts?.low === 1, "expected one low-resource phase", result.json.summary);
    expect(result.json.summary?.resourceClassCounts?.medium === 2, "expected two medium-resource phases", result.json.summary);
    expect(result.json.summary?.resourceClassCounts?.high === 1, "expected one high-resource phase", result.json.summary);
    expect(
      Array.isArray(result.json.summary?.serialPhaseOrder)
        && result.json.summary.serialPhaseOrder.join(",") === "lightweight,typescript-and-unit,core-smoke,host-provider-smoke",
      "expected summary serial phase order",
      result.json.summary
    );
    expect(
      result.json.summary?.aggregateEntrypoints?.some((entrypoint) => entrypoint.script === "check:all" && entrypoint.mode === "run-all" && entrypoint.phaseCount === 4),
      "expected summary aggregate entrypoint",
      result.json.summary
    );
    expect(Array.isArray(result.json.matrixCommands), "expected matrixCommands in describe output", result.json);
    expect(Array.isArray(result.json.phaseReachableCommands), "expected phaseReachableCommands in describe output", result.json);
    expect(Array.isArray(result.json.validationEntrypointCommands), "expected validationEntrypointCommands in describe output", result.json);
    expect(Array.isArray(result.json.supportingPackageScripts), "expected supportingPackageScripts in describe output", result.json);
    expect(Array.isArray(result.json.packageScriptClassifications), "expected packageScriptClassifications in describe output", result.json);
    expect(Array.isArray(result.json.unclassifiedPackageScripts) && result.json.unclassifiedPackageScripts.length === 0, "expected no unclassified package scripts in describe output", result.json);
    expect(
      result.json.packageScriptClassifications.some((entry) => entry.script === "smoke:performance" && entry.classification === "manual-release-smoke" && entry.resourceClass === "high" && entry.reachableCoverageResourceClass === "high" && entry.reachableCoveredBy.includes("smoke:host-named-pipe")),
      "expected performance smoke manual release classification",
      result.json.packageScriptClassifications
    );
    expect(
      result.json.packageScriptClassifications.some((entry) => entry.script === "start:agent" && entry.classification === "manual-agent-lifecycle" && entry.coveredBy.includes("smoke") && entry.reachableCoveredBy.includes("smoke")),
      "expected agent lifecycle manual classification",
      result.json.packageScriptClassifications
    );
    expect(Array.isArray(result.json.duplicateTrackIds) && result.json.duplicateTrackIds.length === 0, "expected empty duplicateTrackIds in describe output", result.json);
    expect(Array.isArray(result.json.duplicatePhaseIds) && result.json.duplicatePhaseIds.length === 0, "expected empty duplicatePhaseIds in describe output", result.json);
    expect(Array.isArray(result.json.duplicatePhaseScripts) && result.json.duplicatePhaseScripts.length === 0, "expected empty duplicatePhaseScripts in describe output", result.json);
    expect(Array.isArray(result.json.duplicatePhaseCommands) && result.json.duplicatePhaseCommands.length === 0, "expected empty duplicatePhaseCommands in describe output", result.json);
    expect(Array.isArray(result.json.duplicateSupportingPackageScripts) && result.json.duplicateSupportingPackageScripts.length === 0, "expected empty duplicateSupportingPackageScripts in describe output", result.json);
    expect(typeof result.json.packageJsonPath === "string" && result.json.packageJsonPath.endsWith("package.json"), "expected packageJsonPath in describe output", result.json);
    expect(Array.isArray(result.json.expectedScriptFiles), "expected expectedScriptFiles in describe output", result.json);
    expect(result.json.expectedScriptFiles.includes("scripts/contract-output-shape.mjs"), "expected contract output helper in expectedScriptFiles", result.json.expectedScriptFiles);
    expect(Array.isArray(result.json.packageCheckScriptFileReferences), "expected packageCheckScriptFileReferences in describe output", result.json);
    expect(
      result.json.packageCheckScriptFileReferences.some((reference) => reference.scriptName === "check:validation-matrix" && reference.path === "scripts/validation-matrix.mjs"),
      "expected check package script file references in describe output",
      result.json.packageCheckScriptFileReferences
    );
    expect(Array.isArray(result.json.untrackedCheckScriptFileReferences) && result.json.untrackedCheckScriptFileReferences.length === 0, "expected empty untracked check script references", result.json);
    expect(result.json.resourcePolicy?.defaultAllowedResourceClass === "low", "expected low default resource policy", result.json.resourcePolicy);
    expect(result.json.resourcePolicy?.mediumRequiresSelfState === true, "expected medium self-state requirement", result.json.resourcePolicy);
    expect(result.json.resourcePolicy?.selfStateMaxAgeSeconds === 600, "expected self-state freshness limit", result.json.resourcePolicy);
    expect(result.json.resourcePolicy?.highRequiresRisk === "ok", "expected high risk requirement", result.json.resourcePolicy);
    expect(result.json.resourcePolicy?.dangerBlocksNonLow === true, "expected danger risk block", result.json.resourcePolicy);
    expect(result.json.resourcePolicy?.serialExecution === true, "expected serial execution policy", result.json.resourcePolicy);
    const trackById = new Map(result.json.tracks.map((track) => [track.id, track]));
    expect(
      trackById.get("p0-delivery-stability")?.defaultBehavior?.includes("classify every package script"),
      "expected delivery stability package-script classification marker",
      trackById.get("p0-delivery-stability")
    );
    expect(
      trackById.get("p1-mcp-protocol-contract")?.defaultBehavior?.includes("annotations"),
      "expected protocol track annotations contract marker",
      trackById.get("p1-mcp-protocol-contract")
    );
    expect(
      trackById.get("p2-install-diagnostics")?.defaultBehavior?.includes("nextActions"),
      "expected install diagnostics track nextActions contract marker",
      trackById.get("p2-install-diagnostics")
    );
    expect(
      trackById.get("p2-install-diagnostics")?.defaultBehavior?.includes("issues, warnings, nextActions"),
      "expected install diagnostics track warnings contract marker",
      trackById.get("p2-install-diagnostics")
    );
    expect(
      trackById.get("p2-install-diagnostics")?.defaultBehavior?.includes("Codex TOML"),
      "expected install diagnostics track Codex TOML contract marker",
      trackById.get("p2-install-diagnostics")
    );
    expect(
      trackById.get("p2-install-diagnostics")?.defaultBehavior?.includes("agent session runtime process"),
      "expected install diagnostics track agent session runtime process contract marker",
      trackById.get("p2-install-diagnostics")
    );
    expect(
      trackById.get("p2-install-diagnostics")?.defaultBehavior?.includes("bounded process previews"),
      "expected install diagnostics track bounded process previews marker",
      trackById.get("p2-install-diagnostics")
    );
    expect(
      trackById.get("p2-install-diagnostics")?.defaultBehavior?.includes("sessionReadinessStatus"),
      "expected install diagnostics track session readiness marker",
      trackById.get("p2-install-diagnostics")
    );
    expect(
      trackById.get("p2-install-diagnostics")?.defaultBehavior?.includes("duplicate runtime process"),
      "expected install diagnostics track duplicate runtime process marker",
      trackById.get("p2-install-diagnostics")
    );
    expect(
      trackById.get("p2-install-diagnostics")?.defaultBehavior?.includes("currentSessionToolListInspected=false"),
      "expected install diagnostics track current session tool-list boundary marker",
      trackById.get("p2-install-diagnostics")
    );
    expect(
      trackById.get("p2-install-diagnostics")?.defaultBehavior?.includes("caller-supplied client tool-list evidence"),
      "expected install diagnostics track client tool-list evidence marker",
      trackById.get("p2-install-diagnostics")
    );
    expect(
      trackById.get("p2-install-diagnostics")?.defaultBehavior?.includes("required client surface tools"),
      "expected install diagnostics track required client surface tools marker",
      trackById.get("p2-install-diagnostics")
    );
    expect(
      trackById.get("p2-install-diagnostics")?.defaultBehavior?.includes("missing client surface tools"),
      "expected install diagnostics track missing client surface tools marker",
      trackById.get("p2-install-diagnostics")
    );
    expect(
      trackById.get("p2-install-diagnostics")?.defaultBehavior?.includes("namespace observed evidence"),
      "expected install diagnostics track namespace observed evidence marker",
      trackById.get("p2-install-diagnostics")
    );
    expect(
      trackById.get("p3-provider-host-stability")?.defaultBehavior?.includes("provider.health"),
      "expected provider host track provider.health contract marker",
      trackById.get("p3-provider-host-stability")
    );
    expect(
      trackById.get("p3-provider-host-stability")?.defaultBehavior?.includes("captureReliable/fallbackRequired"),
      "expected provider host track capture reliability contract marker",
      trackById.get("p3-provider-host-stability")
    );
    expect(
      trackById.get("p4-workflow-recovery")?.defaultBehavior?.includes("recovery patch"),
      "expected workflow recovery track recovery patch contract marker",
      trackById.get("p4-workflow-recovery")
    );
    expect(
      trackById.get("p4-workflow-recovery")?.defaultBehavior?.includes("inner recovery"),
      "expected workflow recovery track inner recovery contract marker",
      trackById.get("p4-workflow-recovery")
    );
    expect(
      trackById.get("p0-workspace-boundary")?.defaultBehavior?.includes("pnpm-dir"),
      "expected workspace track pnpm-dir contract marker",
      trackById.get("p0-workspace-boundary")
    );
    expect(
      trackById.get("p0-workspace-boundary")?.defaultBehavior?.includes("root/workspace/package"),
      "expected workspace track package-scope contract marker",
      trackById.get("p0-workspace-boundary")
    );
    expect(
      trackById.get("p5-publication-boundary")?.defaultBehavior?.includes("approved bin commands"),
      "expected publication track approved bin contract marker",
      trackById.get("p5-publication-boundary")
    );
    expect(result.json.issueCount === 0, "expected zero describe issues", result.json);
    expect(Array.isArray(result.json.issues) && result.json.issues.length === 0, "expected empty describe issues", result.json);
  });

  record("medium phase requires self-state evidence", () => {
    const result = runMatrix([
      "--phase", "typescript-and-unit",
      "--run",
      "--allow-resource", "medium",
      "--self-state-path", missingStatePath
    ]);
    expect(result.status !== 0, "expected missing self-state to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("resource_state_missing"), "expected resource_state_missing", result.json.issues);
    expect(result.json.runResults.length === 0, "expected commands not to run", result.json.runResults);
  });

  record("invalid medium self-state carries retry evidence in issue", () => {
    const result = runMatrix([
      "--phase", "typescript-and-unit",
      "--run",
      "--allow-resource", "medium",
      "--self-state-path", invalidStatePath
    ]);
    expect(result.status !== 0, "expected invalid self-state to fail medium phase", { status: result.status, issues: result.json.issues });
    const issue = result.json.issues.find((item) => item.code === "resource_state_missing");
    expect(issue, "expected resource_state_missing", result.json.issues);
    expect(issue.readAttempts === 3, "expected issue retry attempts", issue);
    expect(typeof issue.readError === "string" && issue.readError.length > 0, "expected issue readError", issue);
    expect(result.json.runResults.length === 0, "expected commands not to run", result.json.runResults);
  });

  record("stale medium self-state blocks before commands", () => {
    const result = runMatrix([
      "--phase", "typescript-and-unit",
      "--run",
      "--allow-resource", "medium",
      "--self-state-path", staleStatePath
    ]);
    expect(result.status !== 0, "expected stale self-state to fail medium phase", { status: result.status, issues: result.json.issues });
    const issue = result.json.issues.find((item) => item.code === "resource_state_stale");
    expect(issue, "expected resource_state_stale", result.json.issues);
    expect(issue.maxAgeSeconds === 600, "expected maxAgeSeconds detail", issue);
    expect(typeof issue.ageSeconds === "number" && issue.ageSeconds > 600, "expected stale ageSeconds detail", issue);
    expect(result.json.resourceState?.fresh === false, "expected stale resourceState.fresh=false", result.json.resourceState);
    expect(result.json.runResults.length === 0, "expected commands not to run", result.json.runResults);
  });

  record("danger risk blocks non-low phase before commands", () => {
    const result = runMatrix([
      "--phase", "typescript-and-unit",
      "--run",
      "--allow-resource", "medium",
      "--self-state-path", dangerStatePath
    ]);
    expect(result.status !== 0, "expected danger risk to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("resource_risk_blocks_phase"), "expected resource_risk_blocks_phase", result.json.issues);
    expect(result.json.runResults.length === 0, "expected commands not to run", result.json.runResults);
  });

  record("danger risk blocks core smoke before commands", () => {
    const result = runMatrix([
      "--phase", "core-smoke",
      "--run",
      "--allow-resource", "medium",
      "--self-state-path", dangerStatePath
    ]);
    expect(result.status !== 0, "expected danger risk to fail core smoke", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("resource_risk_blocks_phase"), "expected resource_risk_blocks_phase", result.json.issues);
    expect(result.json.issues.some((issue) => issue.phase === "core-smoke"), "expected core-smoke resource issue", result.json.issues);
    expect(result.json.runResults.length === 0, "expected commands not to run", result.json.runResults);
  });

  record("high phase requires ok risk before commands", () => {
    const result = runMatrix([
      "--phase", "host-provider-smoke",
      "--run",
      "--allow-resource", "high",
      "--self-state-path", lowMemoryStatePath
    ]);
    expect(result.status !== 0, "expected low-memory high phase to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("resource_risk_blocks_phase"), "expected resource_risk_blocks_phase", result.json.issues);
    expect(result.json.runResults.length === 0, "expected commands not to run", result.json.runResults);
  });

  record("run-all requires high resource allowance before commands", () => {
    const result = runMatrix([
      "--run-all",
      "--self-state-path", okStatePath
    ]);
    expect(result.status !== 0, "expected run-all without high allowance to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("resource_class_not_allowed"), "expected resource_class_not_allowed", result.json.issues);
    expect(result.json.issues.some((issue) => issue.phase === "host-provider-smoke"), "expected host-provider-smoke allowance issue", result.json.issues);
    expect(result.json.runResults.length === 0, "expected commands not to run", result.json.runResults);
  });

  record("run-all blocks high phase unless risk is ok", () => {
    const result = runMatrix([
      "--run-all",
      "--allow-resource", "high",
      "--self-state-path", lowMemoryStatePath
    ]);
    expect(result.status !== 0, "expected run-all low-memory high phase to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("resource_risk_blocks_phase"), "expected resource_risk_blocks_phase", result.json.issues);
    expect(result.json.issues.some((issue) => issue.phase === "host-provider-smoke"), "expected host-provider-smoke risk issue", result.json.issues);
    expect(result.json.runResults.length === 0, "expected commands not to run", result.json.runResults);
  });

  record("run-all danger risk blocks before commands", () => {
    const result = runMatrix([
      "--run-all",
      "--allow-resource", "high",
      "--self-state-path", dangerStatePath
    ]);
    expect(result.status !== 0, "expected run-all danger risk to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("resource_risk_blocks_phase"), "expected resource_risk_blocks_phase", result.json.issues);
    for (const phase of ["typescript-and-unit", "core-smoke", "host-provider-smoke"]) {
      expect(result.json.issues.some((issue) => issue.phase === phase), `expected ${phase} resource issue`, result.json.issues);
    }
    expect(result.json.runResults.length === 0, "expected commands not to run", result.json.runResults);
  });

  record("run-all rejects phase run mode conflicts before commands", () => {
    const result = runMatrix([
      "--run-all",
      "--phase", "lightweight",
      "--run",
      "--allow-resource", "high",
      "--self-state-path", okStatePath
    ]);
    expect(result.status !== 0, "expected run-all phase conflict to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("run_mode_conflict"), "expected run_mode_conflict", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.selectedPhaseId === "lightweight" && issue.runSelectedPhase === true),
      "expected conflict issue to expose selected phase and run flag",
      result.json.issues
    );
    expect(result.json.runResults.length === 0, "expected commands not to run", result.json.runResults);
  });

  record("workspace filter no-projects output fails the phase", () => {
    const result = runMatrix([
      "--phase", "typescript-and-unit",
      "--run",
      "--allow-resource", "medium",
      "--self-state-path", okStatePath,
      "--package-json-path", packageOverridePath
    ]);
    expect(result.status !== 0, "expected no-projects output to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("phase_command_failed"), "expected phase_command_failed", result.json.issues);
    expect(result.json.runResults[0]?.error === "workspace_filter_matched_no_projects", "expected no-projects error marker", result.json.runResults);
  });

  record("missing matrix package script fails before phase execution", () => {
    const result = runMatrix(["--package-json-path", missingPackageScriptPath]);
    expect(result.status !== 0, "expected missing package script to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("missing_package_script"), "expected missing_package_script", result.json.issues);
    expect(result.json.issues.some((issue) => issue.command === "check:client-config"), "expected missing check:client-config command", result.json.issues);
  });

  record("unclassified package script fails before phase execution", () => {
    const result = runMatrix(["--package-json-path", unclassifiedPackageScriptPath]);
    expect(result.status !== 0, "expected unclassified package script to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("unclassified_package_script"), "expected unclassified_package_script", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.scripts) && issue.scripts.includes("smoke:unclassified")),
      "expected smoke:unclassified issue detail",
      result.json.issues
    );
  });

  record("missing supporting package script fails before phase execution", () => {
    const result = runMatrix(["--package-json-path", missingSupportingPackageScriptPath]);
    expect(result.status !== 0, "expected missing supporting package script to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("missing_supporting_package_script"), "expected missing_supporting_package_script", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.script === "smoke:performance" && issue.role === "manual-release-smoke"),
      "expected smoke:performance supporting script detail",
      result.json.issues
    );
  });

  record("untracked check script file fails before phase execution", () => {
    const result = runMatrix(["--package-json-path", untrackedCheckScriptFilePath]);
    expect(result.status !== 0, "expected untracked check script file to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("untracked_check_script_file"), "expected untracked_check_script_file", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.references)
        && issue.references.some((reference) => reference.scriptName === "check:workspace" && reference.path === "scripts/optional-smoke.mjs")),
      "expected check:workspace optional-smoke reference detail",
      result.json.issues
    );
  });

  record("missing supporting package coverage fails", () => {
    const result = runMatrix(["--root", root], { matrixPath: missingSupportingCoverageMatrixPath });
    expect(result.status !== 0, "expected missing supporting package coverage to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("supporting_package_script_coverage_missing"), "expected supporting_package_script_coverage_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.script === "smoke:performance" && issue.coveredBy === "smoke:missing-performance-coverage"),
      "expected missing performance coverage detail",
      result.json.issues
    );
  });

  record("unreachable supporting package coverage fails", () => {
    const result = runMatrix(["--root", root], { matrixPath: unreachableSupportingCoverageMatrixPath });
    expect(result.status !== 0, "expected unreachable supporting package coverage to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("supporting_package_script_coverage_unreachable"), "expected supporting_package_script_coverage_unreachable", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.script === "smoke:performance" && Array.isArray(issue.coveredBy) && issue.coveredBy.includes("smoke:agent-lifecycle")),
      "expected unreachable performance coverage detail",
      result.json.issues
    );
  });

  record("insufficient supporting package coverage resource class fails", () => {
    const result = runMatrix(["--root", root], { matrixPath: insufficientSupportingCoverageMatrixPath });
    expect(result.status !== 0, "expected insufficient supporting package coverage resource class to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("supporting_package_script_coverage_resource_class_insufficient"), "expected supporting_package_script_coverage_resource_class_insufficient", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.script === "smoke:performance" && issue.resourceClass === "high" && issue.reachableCoverageResourceClass === "medium"),
      "expected insufficient performance coverage resource-class detail",
      result.json.issues
    );
  });

  record("matrix phase package script mismatch fails", () => {
    const result = runMatrix(["--package-json-path", mismatchedPhaseScriptPath]);
    expect(result.status !== 0, "expected mismatched phase script to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("phase_script_mismatch"), "expected phase_script_mismatch", result.json.issues);
    expect(result.json.issues.some((issue) => issue.scriptName === "check:core-smoke" && issue.phase === "core-smoke"), "expected check:core-smoke phase mismatch", result.json.issues);
  });

  record("matrix aggregate package script mismatch fails", () => {
    const result = runMatrix(["--package-json-path", mismatchedAggregateScriptPath]);
    expect(result.status !== 0, "expected mismatched aggregate script to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("aggregate_script_mismatch"), "expected aggregate_script_mismatch", result.json.issues);
    expect(result.json.issues.some((issue) => issue.scriptName === "check:all" && issue.mode === "run-all"), "expected check:all aggregate mismatch", result.json.issues);
  });

  record("unreachable track acceptance command fails", () => {
    const result = runMatrix([
      "--root", root,
      "--package-json-path", unreachableAcceptancePackagePath
    ], { matrixPath: unreachableAcceptanceMatrixPath });
    expect(result.status !== 0, "expected unreachable acceptance command to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("acceptance_command_unreachable"), "expected acceptance_command_unreachable", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.commands) && issue.commands.includes("check:unreachable-acceptance")),
      "expected unreachable acceptance command in issue",
      result.json.issues
    );
  });

  record("duplicate track and phase ids fail", () => {
    const result = runMatrix(["--root", root], { matrixPath: duplicateIdsMatrixPath });
    expect(result.status !== 0, "expected duplicate ids to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("duplicate_track_id"), "expected duplicate_track_id", result.json.issues);
    expect(issueCodes(result).includes("duplicate_phase_id"), "expected duplicate_phase_id", result.json.issues);
  });

  record("duplicate phase scripts fail", () => {
    const result = runMatrix(["--root", root], { matrixPath: duplicatePhaseScriptMatrixPath });
    expect(result.status !== 0, "expected duplicate phase scripts to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("duplicate_phase_script"), "expected duplicate_phase_script", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.scripts) && issue.scripts.includes("check:core-smoke")),
      "expected check:core-smoke duplicate phase script",
      result.json.issues
    );
  });

  record("duplicate phase commands fail", () => {
    const result = runMatrix(["--root", root], { matrixPath: duplicatePhaseCommandMatrixPath });
    expect(result.status !== 0, "expected duplicate phase commands to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("duplicate_phase_command"), "expected duplicate_phase_command", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.phase === "lightweight" && Array.isArray(issue.commands) && issue.commands.includes("check:workspace")),
      "expected lightweight duplicate check:workspace command",
      result.json.issues
    );
  });

  record("missing workspace track pnpm-dir marker fails", () => {
    const result = runMatrix(["--root", root], { matrixPath: missingPnpmDirMarkerMatrixPath });
    expect(result.status !== 0, "expected missing pnpm-dir marker to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("track_default_behavior_marker_missing"), "expected track_default_behavior_marker_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.track === "p0-workspace-boundary" && Array.isArray(issue.markers) && issue.markers.includes("pnpm-dir")),
      "expected p0-workspace-boundary missing pnpm-dir marker",
      result.json.issues
    );
  });

  record("missing protocol annotations marker fails", () => {
    const result = runMatrix(["--root", root], { matrixPath: missingProtocolAnnotationsMarkerMatrixPath });
    expect(result.status !== 0, "expected missing protocol annotations marker to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("track_default_behavior_marker_missing"), "expected track_default_behavior_marker_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.track === "p1-mcp-protocol-contract" && Array.isArray(issue.markers) && issue.markers.includes("annotations")),
      "expected p1-mcp-protocol-contract missing annotations marker",
      result.json.issues
    );
  });

  record("missing install diagnostics nextActions marker fails", () => {
    const result = runMatrix(["--root", root], { matrixPath: missingInstallNextActionsMarkerMatrixPath });
    expect(result.status !== 0, "expected missing install diagnostics nextActions marker to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("track_default_behavior_marker_missing"), "expected track_default_behavior_marker_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.track === "p2-install-diagnostics" && Array.isArray(issue.markers) && issue.markers.includes("nextActions")),
      "expected p2-install-diagnostics missing nextActions marker",
      result.json.issues
    );
  });

  record("missing install diagnostics warnings marker fails", () => {
    const result = runMatrix(["--root", root], { matrixPath: missingInstallWarningsMarkerMatrixPath });
    expect(result.status !== 0, "expected missing install diagnostics warnings marker to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("track_default_behavior_marker_missing"), "expected track_default_behavior_marker_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.track === "p2-install-diagnostics" && Array.isArray(issue.markers) && issue.markers.includes("issues, warnings, nextActions")),
      "expected p2-install-diagnostics missing warnings marker",
      result.json.issues
    );
  });

  record("missing install diagnostics Codex TOML marker fails", () => {
    const result = runMatrix(["--root", root], { matrixPath: missingInstallCodexTomlMarkerMatrixPath });
    expect(result.status !== 0, "expected missing install diagnostics Codex TOML marker to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("track_default_behavior_marker_missing"), "expected track_default_behavior_marker_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.track === "p2-install-diagnostics" && Array.isArray(issue.markers) && issue.markers.includes("Codex TOML")),
      "expected p2-install-diagnostics missing Codex TOML marker",
      result.json.issues
    );
  });

  record("missing install diagnostics runtime process marker fails", () => {
    const result = runMatrix(["--root", root], { matrixPath: missingInstallRuntimeProcessMarkerMatrixPath });
    expect(result.status !== 0, "expected missing install diagnostics runtime process marker to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("track_default_behavior_marker_missing"), "expected track_default_behavior_marker_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.track === "p2-install-diagnostics" && Array.isArray(issue.markers) && issue.markers.includes("agent session runtime process")),
      "expected p2-install-diagnostics missing agent session runtime process marker",
      result.json.issues
    );
  });

  record("missing install diagnostics bounded process marker fails", () => {
    const result = runMatrix(["--root", root], { matrixPath: missingInstallBoundedProcessMarkerMatrixPath });
    expect(result.status !== 0, "expected missing install diagnostics bounded process marker to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("track_default_behavior_marker_missing"), "expected track_default_behavior_marker_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.track === "p2-install-diagnostics" && Array.isArray(issue.markers) && issue.markers.includes("bounded process previews")),
      "expected p2-install-diagnostics missing bounded process previews marker",
      result.json.issues
    );
  });

  record("missing install diagnostics readiness marker fails", () => {
    const result = runMatrix(["--root", root], { matrixPath: missingInstallReadinessMarkerMatrixPath });
    expect(result.status !== 0, "expected missing install diagnostics readiness marker to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("track_default_behavior_marker_missing"), "expected track_default_behavior_marker_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.track === "p2-install-diagnostics" && Array.isArray(issue.markers) && issue.markers.includes("sessionReadinessStatus")),
      "expected p2-install-diagnostics missing sessionReadinessStatus marker",
      result.json.issues
    );
  });

  record("missing install diagnostics duplicate runtime marker fails", () => {
    const result = runMatrix(["--root", root], { matrixPath: missingInstallDuplicateRuntimeMarkerMatrixPath });
    expect(result.status !== 0, "expected missing install diagnostics duplicate runtime marker to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("track_default_behavior_marker_missing"), "expected track_default_behavior_marker_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.track === "p2-install-diagnostics" && Array.isArray(issue.markers) && issue.markers.includes("duplicate runtime process")),
      "expected p2-install-diagnostics missing duplicate runtime process marker",
      result.json.issues
    );
  });

  record("missing install diagnostics current-session boundary marker fails", () => {
    const result = runMatrix(["--root", root], { matrixPath: missingInstallCurrentSessionMarkerMatrixPath });
    expect(result.status !== 0, "expected missing install diagnostics current-session boundary marker to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("track_default_behavior_marker_missing"), "expected track_default_behavior_marker_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.track === "p2-install-diagnostics" && Array.isArray(issue.markers) && issue.markers.includes("currentSessionToolListInspected=false")),
      "expected p2-install-diagnostics missing currentSessionToolListInspected=false marker",
      result.json.issues
    );
  });

  record("missing install diagnostics client tool-list marker fails", () => {
    const result = runMatrix(["--root", root], { matrixPath: missingInstallClientToolListMarkerMatrixPath });
    expect(result.status !== 0, "expected missing install diagnostics client tool-list marker to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("track_default_behavior_marker_missing"), "expected track_default_behavior_marker_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.track === "p2-install-diagnostics" && Array.isArray(issue.markers) && issue.markers.includes("caller-supplied client tool-list evidence")),
      "expected p2-install-diagnostics missing caller-supplied client tool-list evidence marker",
      result.json.issues
    );
  });

  record("missing workflow recovery patch marker fails", () => {
    const result = runMatrix(["--root", root], { matrixPath: missingWorkflowRecoveryPatchMarkerMatrixPath });
    expect(result.status !== 0, "expected missing workflow recovery patch marker to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("track_default_behavior_marker_missing"), "expected track_default_behavior_marker_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.track === "p4-workflow-recovery" && Array.isArray(issue.markers) && issue.markers.includes("recovery patch")),
      "expected p4-workflow-recovery missing recovery patch marker",
      result.json.issues
    );
  });

  record("missing provider health marker fails", () => {
    const result = runMatrix(["--root", root], { matrixPath: missingProviderHealthMarkerMatrixPath });
    expect(result.status !== 0, "expected missing provider health marker to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("track_default_behavior_marker_missing"), "expected track_default_behavior_marker_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.track === "p3-provider-host-stability" && Array.isArray(issue.markers) && issue.markers.includes("provider.health")),
      "expected p3-provider-host-stability missing provider.health marker",
      result.json.issues
    );
  });

  record("missing publication approved bin marker fails", () => {
    const result = runMatrix(["--root", root], { matrixPath: missingApprovedBinMarkerMatrixPath });
    expect(result.status !== 0, "expected missing approved bin marker to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("track_default_behavior_marker_missing"), "expected track_default_behavior_marker_missing", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.track === "p5-publication-boundary" && Array.isArray(issue.markers) && issue.markers.includes("approved bin commands")),
      "expected p5-publication-boundary missing approved bin marker",
      result.json.issues
    );
  });

  record("missing expected validation script files fail", () => {
    const result = runMatrix(["--root", missingScriptRoot]);
    expect(result.status !== 0, "expected missing expected script files to fail", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("missing_script_file"), "expected missing_script_file", result.json.issues);
    expect(result.json.issues.some((issue) => Array.isArray(issue.paths) && issue.paths.includes("scripts/validation-matrix.mjs")), "expected missing validation matrix path", result.json.issues);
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
