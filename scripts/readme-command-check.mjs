import { existsSync, readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { isAbsolute, join, resolve } from "node:path";

const defaultRoot = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const argv = process.argv.slice(2);
const root = resolveInputPath(readOption("--root") ?? defaultRoot);
const readmeFiles = ["README.md", "README.zh-CN.md", "README.ja.md"];
const allowedPnpmBuiltins = new Set(["install"]);
const baseRequiredReadmeCommands = [
  "install",
  "build:host",
  "check:validation-matrix",
  "check:validation-self-test",
  "check:workspace",
  "check:workspace-self-test",
  "check:script-references",
  "check:script-references-self-test",
  "check:readme-commands",
  "check:readme-commands-self-test",
  "check:client-config-parity-self-test",
  "check:install-diagnostics-contract",
  "check:install-diagnostics-contract-self-test",
  "check:codex-config",
  "check:agent-session",
  "check:agent-session-self-test",
  "check:agent-readiness",
  "check:agent-readiness-self-test",
  "check:workflow-recovery-contract",
  "check:workflow-recovery-contract-self-test",
  "check:provider-host-contract",
  "check:provider-host-contract-self-test",
  "check:publication",
  "check:publication-self-test",
  "check:client-config",
  "check:go-unit"
];
const requiredReadmeProseRequirements = [
  {
    id: "matrix-resource-policy-contract",
    markers: ["validation-matrix", "summary contract", "resource policy", "resource_state_stale", "package script classification", "unclassified package scripts", "reachable validation coverage", "sufficient resource coverage", "expectedScriptFiles", "packageCheckScriptFileReferences", "untrackedCheckScriptFileReferences", "untracked_check_script_file"]
  },
  {
    id: "go-native-workspace-contract",
    markers: ["Go-native workspace", "build:ts", "TypeScript toolchain", "root TypeScript config", "archived metadata-only", "package scripts", "dependencies", "source directory", "validated dependency versions"]
  },
  {
    id: "script-reference-pnpm-cwd-contract",
    markers: ["pnpm -C/--dir/--dir=", "package scope", "outside-pnpm-dir"]
  },
  {
    id: "mcp-protocol-smoke-contract",
    markers: ["check:smoke-contract", "structuredContent", "outputSchema", "annotations", "validation_failed", "internal_error"]
  },
  {
    id: "install-diagnostics-contract",
    markers: ["smoke:install-rollback", "clientTarget", "sessionReloadRequired", "codex-toml", "runtime process", "sessionReadinessStatus", "processPreviewLimit", "runtimeProcessListTruncated", "launcherProcessListTruncated", "warningCount", "duplicate runtime process", "currentSessionToolListInspected=false", "--client-tool-list-json", "client-surface-required-tools-observed", "currentSessionToolListRequiredTools", "currentSessionToolListMissingTools", "currentSessionToolListNamespaceObserved", "go-command-unresolved", "restore-native-launcher", "missing-entry", "server-entry-invalid", "strict-mode non-zero"]
  },
  {
    id: "agent-integration-readiness-contract",
    markers: ["check:agent-readiness", "agent integration", "agent decision", "capabilities.list", "provider.health", "evidenceLevel", "maxOutputTokens", "recoverySummary", "dry-run", "expectedPlanId", "idempotencyKey"]
  },
  {
    id: "workflow-recovery-contract",
    markers: ["check:workflow-recovery-contract", "workflow.run", "expectedPlanId", "idempotencyKey", "recoveryPatches", "innerRecoveryWorkflowInputPatches"]
  },
  {
    id: "provider-host-contract",
    markers: ["check:provider-host-contract", "provider.health", "windows-host", "DOM", "Maa", "captureReliable", "fallbackRequired"]
  },
  {
    id: "publication-metadata-contract",
    markers: ["packageManifestBoundary", "private=true", "archived private package manifests", "public entrypoints", "publish metadata", "scripts", "dependencies", "files", "main", "types", "exports", "bin"]
  }
];
const issues = [];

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

function readJson(path) {
  try {
    return JSON.parse(readFileSync(path, "utf8").replace(/^\uFEFF/, ""));
  } catch (error) {
    addIssue("json_parse_failed", "Required JSON file could not be parsed.", {
      path,
      error: error instanceof Error ? error.message : String(error)
    });
    return null;
  }
}

function emptyMatrixDescription(overrides = {}) {
  return {
    phaseScripts: [],
    aggregateScripts: [],
    acceptanceCommands: [],
    summary: null,
    resourcePolicy: null,
    packageScriptClassifications: [],
    supportingPackageScripts: [],
    unclassifiedPackageScripts: [],
    expectedScriptFiles: [],
    packageCheckScriptFileReferences: [],
    untrackedCheckScriptFileReferences: [],
    ...overrides
  };
}

function readMatrixDescription() {
  const matrixPath = join(root, "scripts", "validation-matrix.mjs");
  if (!existsSync(matrixPath)) {
    addIssue("validation_matrix_missing", "validation-matrix.mjs is required to synchronize README command requirements.", {
      path: matrixPath
    });
    return emptyMatrixDescription();
  }
  const result = spawnSync(process.execPath, [matrixPath, "--root", root, "--describe"], {
    cwd: root,
    encoding: "utf8",
    windowsHide: true
  });
  const stdout = String(result.stdout ?? "").trim();
  const stderr = String(result.stderr ?? "").trim();
  let matrix = null;
  try {
    matrix = JSON.parse(stdout);
  } catch (error) {
    addIssue("validation_matrix_describe_invalid", "validation-matrix --describe must return JSON.", {
      path: matrixPath,
      stdoutPreview: preview(stdout),
      stderrPreview: preview(stderr),
      error: error instanceof Error ? error.message : String(error)
    });
    return emptyMatrixDescription();
  }
  if ((result.status ?? 1) !== 0 || result.error) {
    addIssue("validation_matrix_describe_failed", "validation-matrix --describe failed.", {
      path: matrixPath,
      status: result.status ?? 1,
      stdoutPreview: preview(stdout),
      stderrPreview: preview(stderr),
      error: result.error ? String(result.error.message ?? result.error) : null
    });
    return emptyMatrixDescription();
  }
  if (!Array.isArray(matrix.validationPhases)) {
    addIssue("validation_matrix_describe_missing_phases", "validation-matrix --describe must expose validationPhases.", {
      path: matrixPath
    });
    return emptyMatrixDescription();
  }
  if (!Array.isArray(matrix.tracks)) {
    addIssue("validation_matrix_describe_missing_tracks", "validation-matrix --describe must expose tracks.", {
      path: matrixPath
    });
    return emptyMatrixDescription();
  }
  if (typeof matrix.summary !== "object" || matrix.summary === null) {
    addIssue("validation_matrix_describe_missing_summary", "validation-matrix --describe must expose summary counts.", {
      path: matrixPath
    });
    return emptyMatrixDescription();
  }
  if (!Array.isArray(matrix.packageScriptClassifications)) {
    addIssue("validation_matrix_describe_missing_package_script_classifications", "validation-matrix --describe must expose packageScriptClassifications.", {
      path: matrixPath
    });
  }
  if (!Array.isArray(matrix.supportingPackageScripts)) {
    addIssue("validation_matrix_describe_missing_supporting_package_scripts", "validation-matrix --describe must expose supportingPackageScripts.", {
      path: matrixPath
    });
  }
  if (!Array.isArray(matrix.unclassifiedPackageScripts)) {
    addIssue("validation_matrix_describe_missing_unclassified_package_scripts", "validation-matrix --describe must expose unclassifiedPackageScripts.", {
      path: matrixPath
    });
  }
  if (!Array.isArray(matrix.expectedScriptFiles)) {
    addIssue("validation_matrix_describe_missing_expected_script_files", "validation-matrix --describe must expose expectedScriptFiles.", {
      path: matrixPath
    });
  }
  if (!Array.isArray(matrix.packageCheckScriptFileReferences)) {
    addIssue("validation_matrix_describe_missing_package_check_script_file_references", "validation-matrix --describe must expose packageCheckScriptFileReferences.", {
      path: matrixPath
    });
  }
  if (!Array.isArray(matrix.untrackedCheckScriptFileReferences)) {
    addIssue("validation_matrix_describe_missing_untracked_check_script_file_references", "validation-matrix --describe must expose untrackedCheckScriptFileReferences.", {
      path: matrixPath
    });
  }
  const phaseScripts = [...new Set(matrix.validationPhases
    .map((phase) => phase?.script)
    .filter((script) => typeof script === "string" && script.length > 0))]
    .sort();
  const aggregateScripts = [...new Set((Array.isArray(matrix.aggregateValidationEntrypoints) ? matrix.aggregateValidationEntrypoints : [])
    .map((entrypoint) => entrypoint?.script)
    .filter((script) => typeof script === "string" && script.length > 0))]
    .sort();
  const acceptanceCommands = [...new Set(matrix.tracks
    .flatMap((track) => Array.isArray(track?.acceptance) ? track.acceptance : [])
    .filter((command) => typeof command === "string" && command.length > 0))]
    .sort();
  const phaseCommands = [...new Set(matrix.validationPhases
    .flatMap((phase) => Array.isArray(phase?.commands) ? phase.commands : [])
    .filter((command) => typeof command === "string" && command.length > 0))]
    .sort();
  const phaseReachableCommands = [...new Set([...phaseScripts, ...phaseCommands])].sort();
  const matrixCommands = [...new Set([...acceptanceCommands, ...aggregateScripts, ...phaseScripts, ...phaseCommands])].sort();
  const resourceClassCounts = countValues(
    matrix.validationPhases
      .map((phase) => phase?.resourceClass)
      .filter((resourceClass) => typeof resourceClass === "string" && resourceClass.length > 0),
    ["low", "medium", "high"]
  );
  const serialPhaseOrder = matrix.validationPhases
    .map((phase) => phase?.id)
    .filter((id) => typeof id === "string" && id.length > 0);
  const aggregateEntrypoints = (Array.isArray(matrix.aggregateValidationEntrypoints) ? matrix.aggregateValidationEntrypoints : [])
    .map((entrypoint) => ({
      id: typeof entrypoint?.id === "string" ? entrypoint.id : null,
      script: typeof entrypoint?.script === "string" ? entrypoint.script : null,
      resourceClass: typeof entrypoint?.resourceClass === "string" ? entrypoint.resourceClass : null,
      mode: typeof entrypoint?.mode === "string" ? entrypoint.mode : null,
      phaseCount: Array.isArray(entrypoint?.phases) ? entrypoint.phases.length : 0
    }));
  const packageScriptClassifications = Array.isArray(matrix.packageScriptClassifications) ? matrix.packageScriptClassifications : [];
  const supportingPackageScripts = Array.isArray(matrix.supportingPackageScripts) ? matrix.supportingPackageScripts : [];
  const unclassifiedPackageScripts = Array.isArray(matrix.unclassifiedPackageScripts) ? matrix.unclassifiedPackageScripts : [];
  const expectedScriptFiles = Array.isArray(matrix.expectedScriptFiles) ? matrix.expectedScriptFiles : [];
  const packageCheckScriptFileReferences = Array.isArray(matrix.packageCheckScriptFileReferences) ? matrix.packageCheckScriptFileReferences : [];
  const untrackedCheckScriptFileReferences = Array.isArray(matrix.untrackedCheckScriptFileReferences) ? matrix.untrackedCheckScriptFileReferences : [];
  const expectedScriptFileNames = new Set(expectedScriptFiles.filter((path) => typeof path === "string" && path.length > 0));
  const supportingPackageScriptNames = new Set(supportingPackageScripts
    .map((entry) => entry?.script)
    .filter((script) => typeof script === "string" && script.length > 0));
  const classificationsByScript = new Map(packageScriptClassifications
    .filter((entry) => typeof entry?.script === "string" && entry.script.length > 0)
    .map((entry) => [entry.script, entry]));
  const supportingReachableCoverageCount = supportingPackageScripts.filter((entry) => {
    const classification = classificationsByScript.get(entry?.script);
    return Array.isArray(classification?.reachableCoveredBy) && classification.reachableCoveredBy.length > 0;
  }).length;
  const supportingSufficientCoverageCount = supportingPackageScripts.filter((entry) => {
    const classification = classificationsByScript.get(entry?.script);
    const supportingRank = resourceClassRank(entry?.resourceClass);
    const coverageRank = resourceClassRank(classification?.reachableCoverageResourceClass);
    return coverageRank !== null && supportingRank !== null && coverageRank >= supportingRank;
  }).length;
  const summaryMismatches = [
    { field: "trackCount", expected: matrix.tracks.length, actual: matrix.summary.trackCount },
    { field: "phaseCount", expected: matrix.validationPhases.length, actual: matrix.summary.phaseCount },
    {
      field: "aggregateEntrypointCount",
      expected: Array.isArray(matrix.aggregateValidationEntrypoints) ? matrix.aggregateValidationEntrypoints.length : 0,
      actual: matrix.summary.aggregateEntrypointCount
    },
    { field: "acceptanceCommandCount", expected: acceptanceCommands.length, actual: matrix.summary.acceptanceCommandCount },
    { field: "phaseReachableCommandCount", expected: phaseReachableCommands.length, actual: matrix.summary.phaseReachableCommandCount },
    { field: "matrixCommandCount", expected: matrixCommands.length, actual: matrix.summary.matrixCommandCount },
    { field: "packageScriptCount", expected: scriptNames.size, actual: matrix.summary.packageScriptCount },
    {
      field: "classifiedPackageScriptCount",
      expected: packageScriptClassifications.filter((entry) => entry?.classification !== "unclassified").length,
      actual: matrix.summary.classifiedPackageScriptCount
    },
    { field: "supportingPackageScriptCount", expected: supportingPackageScripts.length, actual: matrix.summary.supportingPackageScriptCount },
    {
      field: "supportingPackageScriptReachableCoverageCount",
      expected: supportingReachableCoverageCount,
      actual: matrix.summary.supportingPackageScriptReachableCoverageCount
    },
    {
      field: "supportingPackageScriptSufficientCoverageCount",
      expected: supportingSufficientCoverageCount,
      actual: matrix.summary.supportingPackageScriptSufficientCoverageCount
    },
    { field: "unclassifiedPackageScriptCount", expected: unclassifiedPackageScripts.length, actual: matrix.summary.unclassifiedPackageScriptCount },
    { field: "resourceClassCounts", expected: resourceClassCounts, actual: matrix.summary.resourceClassCounts },
    { field: "serialPhaseOrder", expected: serialPhaseOrder, actual: matrix.summary.serialPhaseOrder },
    { field: "aggregateEntrypoints", expected: aggregateEntrypoints, actual: matrix.summary.aggregateEntrypoints }
  ].filter((entry) => !valuesMatch(entry.actual, entry.expected));
  if (summaryMismatches.length > 0) {
    addIssue("validation_matrix_describe_summary_mismatch", "validation-matrix --describe summary counts must match exposed matrix content.", {
      path: matrixPath,
      mismatches: summaryMismatches
    });
  }
  const classificationScriptList = packageScriptClassifications
    .map((entry) => entry?.script)
    .filter((script) => typeof script === "string" && script.length > 0);
  const classificationScriptNames = new Set(classificationScriptList);
  const duplicateClassificationScripts = duplicateValues(classificationScriptList);
  if (duplicateClassificationScripts.length > 0) {
    addIssue("validation_matrix_describe_duplicate_package_script_classification", "validation-matrix --describe packageScriptClassifications must contain one entry per package script.", {
      path: matrixPath,
      scripts: duplicateClassificationScripts
    });
  }
  const unknownClassificationScripts = [...classificationScriptNames].filter((scriptName) => !scriptNames.has(scriptName)).sort();
  if (unknownClassificationScripts.length > 0) {
    addIssue("validation_matrix_describe_unknown_package_script_classification", "validation-matrix --describe packageScriptClassifications must not reference unknown package scripts.", {
      path: matrixPath,
      scripts: unknownClassificationScripts
    });
  }
  for (const [index, entry] of packageScriptClassifications.entries()) {
    const script = typeof entry?.script === "string" && entry.script.length > 0 ? entry.script : null;
    const classification = entry?.classification;
    const isUnclassified = classification === "unclassified";
    if (typeof classification !== "string" || classification.length === 0) {
      addIssue("validation_matrix_describe_package_script_classification_missing_role", "validation-matrix --describe packageScriptClassifications entries must declare a classification role.", {
        path: matrixPath,
        index,
        script
      });
    }
    if (typeof entry?.defaultBehavior !== "string" || entry.defaultBehavior.length === 0) {
      addIssue("validation_matrix_describe_package_script_classification_missing_behavior", "validation-matrix --describe packageScriptClassifications entries must describe default behavior.", {
        path: matrixPath,
        index,
        script,
        classification: typeof classification === "string" ? classification : null
      });
    }
    if (isUnclassified) {
      if (entry?.resourceClass !== null) {
        addIssue("validation_matrix_describe_package_script_classification_resource_class_invalid", "validation-matrix --describe unclassified package script entries must use resourceClass=null.", {
          path: matrixPath,
          index,
          script,
          resourceClass: entry?.resourceClass ?? null
        });
      }
      if (!Array.isArray(entry?.coveredBy) || entry.coveredBy.length > 0) {
        addIssue("validation_matrix_describe_package_script_classification_coverage_invalid", "validation-matrix --describe unclassified package script entries must expose an empty coveredBy array.", {
          path: matrixPath,
          index,
          script,
          coveredBy: Array.isArray(entry?.coveredBy) ? entry.coveredBy : null
        });
      }
      continue;
    }
    if (resourceClassRank(entry?.resourceClass) === null) {
      addIssue("validation_matrix_describe_package_script_classification_resource_class_invalid", "validation-matrix --describe classified package script entries must expose a valid resource class.", {
        path: matrixPath,
        index,
        script,
        classification: typeof classification === "string" ? classification : null,
        resourceClass: entry?.resourceClass ?? null
      });
    }
    if (!Array.isArray(entry?.coveredBy) || entry.coveredBy.length === 0 || !entry.coveredBy.every((command) => typeof command === "string" && command.length > 0)) {
      addIssue("validation_matrix_describe_package_script_classification_coverage_invalid", "validation-matrix --describe classified package script entries must expose non-empty coveredBy package script references.", {
        path: matrixPath,
        index,
        script,
        classification: typeof classification === "string" ? classification : null,
        coveredBy: Array.isArray(entry?.coveredBy) ? entry.coveredBy : null
      });
      continue;
    }
    const unknownCoveredBy = entry.coveredBy.filter((command) => !scriptNames.has(command));
    if (unknownCoveredBy.length > 0) {
      addIssue("validation_matrix_describe_package_script_classification_coverage_unknown", "validation-matrix --describe packageScriptClassifications coveredBy entries must reference existing package scripts.", {
        path: matrixPath,
        index,
        script,
        classification: typeof classification === "string" ? classification : null,
        coveredBy: unknownCoveredBy
      });
    }
  }
  const missingClassificationScripts = [...scriptNames].filter((scriptName) => !classificationScriptNames.has(scriptName));
  if (missingClassificationScripts.length > 0) {
    addIssue("validation_matrix_describe_package_script_classification_missing", "validation-matrix --describe packageScriptClassifications must cover every package script.", {
      path: matrixPath,
      scripts: missingClassificationScripts
    });
  }
  const missingSupportingClassifications = [...supportingPackageScriptNames].filter((scriptName) => !classificationsByScript.has(scriptName));
  if (missingSupportingClassifications.length > 0) {
    addIssue("validation_matrix_describe_supporting_classification_missing", "validation-matrix --describe packageScriptClassifications must include each supporting package script.", {
      path: matrixPath,
      scripts: missingSupportingClassifications
    });
  }
  const unclassifiedClassificationScripts = packageScriptClassifications
    .filter((entry) => entry?.classification === "unclassified")
    .map((entry) => entry?.script)
    .filter((script) => typeof script === "string" && script.length > 0)
    .sort();
  const unclassifiedScriptList = unclassifiedPackageScripts
    .filter((script) => typeof script === "string" && script.length > 0)
    .sort();
  const unclassifiedScriptNames = new Set(unclassifiedScriptList);
  const unknownUnclassifiedScripts = unclassifiedScriptList.filter((scriptName) => !scriptNames.has(scriptName));
  if (unknownUnclassifiedScripts.length > 0) {
    addIssue("validation_matrix_describe_unknown_unclassified_package_script", "validation-matrix --describe unclassifiedPackageScripts must not reference unknown package scripts.", {
      path: matrixPath,
      scripts: unknownUnclassifiedScripts
    });
  }
  const missingUnclassifiedScripts = unclassifiedClassificationScripts.filter((scriptName) => !unclassifiedScriptNames.has(scriptName));
  const extraUnclassifiedScripts = unclassifiedScriptList.filter((scriptName) => !unclassifiedClassificationScripts.includes(scriptName));
  if (missingUnclassifiedScripts.length > 0 || extraUnclassifiedScripts.length > 0) {
    addIssue("validation_matrix_describe_unclassified_package_scripts_mismatch", "validation-matrix --describe unclassifiedPackageScripts must match packageScriptClassifications entries marked unclassified.", {
      path: matrixPath,
      missing: missingUnclassifiedScripts,
      extra: extraUnclassifiedScripts
    });
  }
  const invalidExpectedScriptFiles = expectedScriptFiles.filter((scriptPath) => typeof scriptPath !== "string" || scriptPath.length === 0);
  if (invalidExpectedScriptFiles.length > 0) {
    addIssue("validation_matrix_describe_invalid_expected_script_file", "validation-matrix --describe expectedScriptFiles entries must be non-empty strings.", {
      path: matrixPath,
      entries: invalidExpectedScriptFiles
    });
  }
  if (untrackedCheckScriptFileReferences.length > 0) {
    addIssue("validation_matrix_describe_untracked_check_script_file_reference", "validation-matrix --describe must not expose untracked check script file references.", {
      path: matrixPath,
      references: untrackedCheckScriptFileReferences
    });
  }
  const validMatrixCheckScriptFileReferences = [];
  for (const [index, entry] of packageCheckScriptFileReferences.entries()) {
    const scriptName = typeof entry?.scriptName === "string" && entry.scriptName.length > 0 ? entry.scriptName : null;
    const scriptPath = typeof entry?.path === "string" && entry.path.length > 0 ? entry.path : null;
    if (!scriptName || !scriptPath) {
      addIssue("validation_matrix_describe_check_script_file_reference_invalid", "validation-matrix --describe packageCheckScriptFileReferences entries must expose non-empty scriptName and path.", {
        path: matrixPath,
        index,
        reference: entry
      });
      continue;
    }
    validMatrixCheckScriptFileReferences.push({ scriptName, path: scriptPath });
    if (!scriptName.startsWith("check:")) {
      addIssue("validation_matrix_describe_check_script_file_reference_non_check_script", "validation-matrix --describe packageCheckScriptFileReferences must only reference check:* package scripts.", {
        path: matrixPath,
        index,
        scriptName,
        scriptPath
      });
    }
    if (!scriptNames.has(scriptName)) {
      addIssue("validation_matrix_describe_check_script_file_reference_unknown_script", "validation-matrix --describe packageCheckScriptFileReferences must reference existing package scripts.", {
        path: matrixPath,
        index,
        scriptName,
        scriptPath
      });
    }
    if (!expectedScriptFileNames.has(scriptPath)) {
      addIssue("validation_matrix_describe_check_script_file_reference_unexpected_path", "validation-matrix --describe packageCheckScriptFileReferences paths must be listed in expectedScriptFiles.", {
        path: matrixPath,
        index,
        scriptName,
        scriptPath
      });
    }
  }
  const actualPackageCheckScriptFileReferences = Object.entries(packageJson?.scripts ?? {})
    .filter(([scriptName, command]) => scriptName.startsWith("check:") && typeof command === "string")
    .flatMap(([scriptName, command]) => extractNodeScriptFileReferences(command)
      .map((scriptPath) => ({ scriptName, path: scriptPath })));
  const matrixReferenceKeys = new Set(validMatrixCheckScriptFileReferences.map((reference) => `${reference.scriptName}\n${reference.path}`));
  const actualReferenceKeys = new Set(actualPackageCheckScriptFileReferences.map((reference) => `${reference.scriptName}\n${reference.path}`));
  const missingMatrixCheckScriptFileReferences = actualPackageCheckScriptFileReferences
    .filter((reference) => !matrixReferenceKeys.has(`${reference.scriptName}\n${reference.path}`));
  const extraMatrixCheckScriptFileReferences = validMatrixCheckScriptFileReferences
    .filter((reference) => scriptNames.has(reference.scriptName) && reference.scriptName.startsWith("check:") && !actualReferenceKeys.has(`${reference.scriptName}\n${reference.path}`));
  if (missingMatrixCheckScriptFileReferences.length > 0 || extraMatrixCheckScriptFileReferences.length > 0) {
    addIssue("validation_matrix_describe_check_script_file_references_mismatch", "validation-matrix --describe packageCheckScriptFileReferences must match check:* package scripts that call node scripts/*.mjs.", {
      path: matrixPath,
      missing: missingMatrixCheckScriptFileReferences,
      extra: extraMatrixCheckScriptFileReferences
    });
  }
  if (typeof matrix.resourcePolicy !== "object" || matrix.resourcePolicy === null) {
    addIssue("validation_matrix_describe_missing_resource_policy", "validation-matrix --describe must expose resource policy.", {
      path: matrixPath
    });
    return emptyMatrixDescription({
      phaseScripts,
      aggregateScripts,
      acceptanceCommands,
      summary: matrix.summary,
      resourcePolicy: null,
      packageScriptClassifications,
      supportingPackageScripts,
      unclassifiedPackageScripts,
      expectedScriptFiles,
      packageCheckScriptFileReferences,
      untrackedCheckScriptFileReferences
    });
  }
  const resourcePolicyMismatches = [
    { field: "defaultAllowedResourceClass", expected: "low", actual: matrix.resourcePolicy.defaultAllowedResourceClass },
    { field: "mediumRequiresSelfState", expected: true, actual: matrix.resourcePolicy.mediumRequiresSelfState },
    { field: "selfStateMaxAgeSeconds", expected: 600, actual: matrix.resourcePolicy.selfStateMaxAgeSeconds },
    { field: "highRequiresRisk", expected: "ok", actual: matrix.resourcePolicy.highRequiresRisk },
    { field: "dangerBlocksNonLow", expected: true, actual: matrix.resourcePolicy.dangerBlocksNonLow },
    { field: "serialExecution", expected: true, actual: matrix.resourcePolicy.serialExecution }
  ].filter((entry) => entry.actual !== entry.expected);
  if (resourcePolicyMismatches.length > 0) {
    addIssue("validation_matrix_describe_resource_policy_mismatch", "validation-matrix --describe resource policy must match runnable phase safety defaults.", {
      path: matrixPath,
      mismatches: resourcePolicyMismatches
    });
  }
  return {
    phaseScripts,
    aggregateScripts,
    acceptanceCommands,
    summary: matrix.summary,
    resourcePolicy: matrix.resourcePolicy,
    packageScriptClassifications,
    supportingPackageScripts,
    unclassifiedPackageScripts,
    expectedScriptFiles,
    packageCheckScriptFileReferences,
    untrackedCheckScriptFileReferences
  };
}

function preview(text) {
  const normalized = String(text ?? "").replace(/\s+/g, " ").trim();
  return normalized.length > 240 ? `${normalized.slice(0, 240)}...` : normalized;
}

function duplicateValues(values) {
  const seen = new Set();
  const duplicates = new Set();
  for (const value of values) {
    if (seen.has(value)) {
      duplicates.add(value);
    } else {
      seen.add(value);
    }
  }
  return [...duplicates].sort();
}

function countValues(values, knownKeys = []) {
  const counts = Object.fromEntries(knownKeys.map((key) => [key, 0]));
  for (const value of values) {
    counts[value] = (counts[value] ?? 0) + 1;
  }
  return counts;
}

function valuesMatch(left, right) {
  return JSON.stringify(left) === JSON.stringify(right);
}

function resourceClassRank(resourceClass) {
  const ranks = { low: 1, medium: 2, high: 3 };
  return Object.hasOwn(ranks, resourceClass) ? ranks[resourceClass] : null;
}

function normalizeScriptPath(path) {
  return String(path ?? "").replace(/\\/g, "/").replace(/^\.\//, "");
}

function extractNodeScriptFileReferences(command) {
  if (typeof command !== "string") {
    return [];
  }
  const references = [];
  const nodeScriptPattern = /\bnode(?:\.exe)?\s+("[^"]+\.mjs"|'[^']+\.mjs'|[^\s&|]+\.mjs)\b/g;
  let match = nodeScriptPattern.exec(command);
  while (match) {
    const rawPath = match[1].replace(/^["']|["']$/g, "");
    const normalizedPath = normalizeScriptPath(rawPath);
    if (normalizedPath.startsWith("scripts/")) {
      references.push(normalizedPath);
    }
    match = nodeScriptPattern.exec(command);
  }
  return [...new Set(references)].sort();
}

function extractPnpmCommands(text) {
  const commands = [];
  const pattern = /^\s*corepack\s+pnpm\s+([^\s`]+)/gm;
  let match = pattern.exec(text);
  while (match) {
    commands.push(match[1]);
    match = pattern.exec(text);
  }
  return [...new Set(commands)].sort();
}

function missingProseRequirements(text) {
  const normalizedText = String(text ?? "").replace(/\s+/g, " ");
  return requiredReadmeProseRequirements
    .map((requirement) => ({
      id: requirement.id,
      missingMarkers: requirement.markers.filter((marker) => !normalizedText.includes(marker))
    }))
    .filter((requirement) => requirement.missingMarkers.length > 0);
}

const packageJsonPath = join(root, "package.json");
const packageJson = existsSync(packageJsonPath) ? readJson(packageJsonPath) : null;
const scriptNames = new Set(Object.keys(packageJson?.scripts ?? {}));
const matrixDescription = readMatrixDescription();
const matrixPhaseScripts = matrixDescription.phaseScripts;
const matrixAggregateScripts = matrixDescription.aggregateScripts;
const matrixAcceptanceCommands = matrixDescription.acceptanceCommands;
const matrixSummary = matrixDescription.summary;
const matrixResourcePolicy = matrixDescription.resourcePolicy;
const matrixExpectedScriptFiles = matrixDescription.expectedScriptFiles;
const matrixPackageCheckScriptFileReferences = matrixDescription.packageCheckScriptFileReferences;
const matrixUntrackedCheckScriptFileReferences = matrixDescription.untrackedCheckScriptFileReferences;
const requiredReadmeCommands = [...new Set([...baseRequiredReadmeCommands, ...matrixPhaseScripts, ...matrixAggregateScripts, ...matrixAcceptanceCommands])].sort();
const readmes = [];

for (const file of readmeFiles) {
  const path = join(root, file);
  if (!existsSync(path)) {
    addIssue("readme_missing", "Localized README file is missing.", { file });
    continue;
  }
  const text = readFileSync(path, "utf8");
  const commands = extractPnpmCommands(text);
  const missingProse = missingProseRequirements(text);
  readmes.push({ file, commands, missingProseRequirements: missingProse });
  const unknownCommands = commands.filter((command) => !allowedPnpmBuiltins.has(command) && !scriptNames.has(command));
  if (unknownCommands.length > 0) {
    addIssue("unknown_readme_command", "README references a pnpm command that is not a package script or allowed builtin.", {
      file,
      commands: unknownCommands
    });
  }
  if (missingProse.length > 0) {
    addIssue("missing_required_readme_prose", "README is missing required validation contract prose markers.", {
      file,
      requirements: missingProse
    });
  }
}

const commandSets = readmes.map((readme) => readme.commands.join("\n"));
const firstCommandSet = commandSets[0] ?? "";
const mismatchedReadmes = readmes.filter((readme, index) => commandSets[index] !== firstCommandSet);
if (mismatchedReadmes.length > 0) {
  addIssue("readme_command_set_mismatch", "Localized README pnpm command sets must stay synchronized.", {
    expectedFrom: readmes[0]?.file ?? null,
    mismatched: mismatchedReadmes.map((readme) => readme.file),
    commandSets: Object.fromEntries(readmes.map((readme) => [readme.file, readme.commands]))
  });
}

const allCommands = new Set(readmes.flatMap((readme) => readme.commands));
const missingRequiredCommands = requiredReadmeCommands.filter((command) => !allCommands.has(command));
if (missingRequiredCommands.length > 0) {
  addIssue("missing_required_readme_command", "README validation command surface is missing required entries.", {
    commands: missingRequiredCommands
  });
}

const result = {
  ok: issues.length === 0,
  projectRoot: root,
  allowedPnpmBuiltins: [...allowedPnpmBuiltins].sort(),
  matrixPhaseScripts,
  matrixAggregateScripts,
  matrixAcceptanceCommands,
  matrixSummary,
  matrixResourcePolicy,
  matrixExpectedScriptFiles,
  matrixPackageCheckScriptFileReferences,
  matrixUntrackedCheckScriptFileReferences,
  requiredReadmeCommands,
  requiredReadmeProseRequirements,
  readmes,
  packageScriptCount: scriptNames.size,
  issueCount: issues.length,
  issues
};

console.log(JSON.stringify(result));

if (!result.ok) {
  process.exit(1);
}
