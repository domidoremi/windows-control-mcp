import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { assertContractOutputShape } from "./contract-output-shape.mjs";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const readmeCheckPath = join(root, "scripts", "readme-command-check.mjs");
const tempDir = mkdtempSync(join(tmpdir(), "wcm-readme-command-check-"));
const tests = [];
const baseCommands = [
  "install",
  "build:host",
  "check:validation-matrix",
  "check:validation-self-test",
  "check:diff-whitespace",
  "check:workspace",
  "check:workspace-self-test",
  "check:script-references",
  "check:script-references-self-test",
  "check:smoke-contract",
  "check:smoke-contract-self-test",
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
  "check:lightweight",
  "check:go-unit",
  "check:core-smoke",
  "check:host-provider",
  "check:all",
  "check:publication",
  "check:publication-self-test",
  "check:client-config",
  "smoke:install-rollback",
  "smoke:optional",
  "smoke"
];
const baseReadmeProse = [
  "`check:validation-matrix` returns summary counts, the matrix summary contract, package script classification, unclassified package scripts, reachable validation coverage, sufficient resource coverage, expectedScriptFiles, packageCheckScriptFileReferences, untrackedCheckScriptFileReferences, and untracked_check_script_file.",
  "`check:validation-matrix --describe` exposes the runnable resource policy and returns `resource_state_stale` for stale evidence.",
  "`check:workspace` validates the Go-native workspace boundary, rejects build:ts aliases, rejects TypeScript toolchain dependencies, rejects root TypeScript config files, keeps archived metadata-only package manifests free of package scripts, dependencies, and source directory content, and rejects root external Node dependencies.",
  "`check:script-references` validates pnpm -C/--dir/--dir= cwd-selected local script files, package scope invocations, and outside-pnpm-dir failure paths.",
  "`check:smoke-contract` validates structuredContent parity, outputSchema stability, annotations, validation_failed error-code evidence, and internal_error adapter failure coverage.",
  "`smoke:install-rollback` validates clientTarget metadata, sessionReloadRequired diagnostics, codex-toml target diagnostics, runtime process diagnostics, sessionReadinessStatus diagnostics, processPreviewLimit diagnostics, runtimeProcessListTruncated diagnostics, launcherProcessListTruncated diagnostics, warningCount diagnostics, duplicate runtime process diagnostics, currentSessionToolListInspected=false boundary evidence, --client-tool-list-json client-surface-required-tools-observed evidence, currentSessionToolListRequiredTools, currentSessionToolListMissingTools, currentSessionToolListNamespaceObserved, go-command-unresolved diagnostics, restore-native-launcher diagnostics, missing-entry diagnostics, server-entry-invalid diagnostics, and strict-mode non-zero failure behavior.",
  "`check:agent-readiness` validates agent integration readiness markers for agent decision stdio simulation, capabilities.list, provider.health, evidenceLevel, maxOutputTokens, recoverySummary, dry-run plan gates, expectedPlanId, and idempotencyKey.",
  "`check:workflow-recovery-contract` validates workflow.run expectedPlanId, idempotencyKey, recoveryPatches, and innerRecoveryWorkflowInputPatches contract markers.",
  "`check:provider-host-contract` validates provider.health, windows-host, DOM, Maa, captureReliable, and fallbackRequired contract markers.",
  "`check:publication` returns `packageManifestBoundary` and validates private=true for archived private package manifests while rejecting public entrypoints, publish metadata, scripts, dependencies, files, main, types, exports, and bin package surfaces."
].join("\n");

function writeJson(path, value) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, JSON.stringify(value, null, 2), "utf8");
}

function writeText(path, text) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text, "utf8");
}

function readmeText(commands, prose = baseReadmeProse) {
  return [
    "# README",
    "",
    prose,
    "",
    "```powershell",
    ...commands.map((command) => `corepack pnpm ${command}`),
    "```",
    ""
  ].join("\n");
}

function unique(values) {
  return [...new Set(values)].sort();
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
  return unique(references);
}

function countValues(values, knownKeys = []) {
  const counts = Object.fromEntries(knownKeys.map((key) => [key, 0]));
  for (const value of values) {
    counts[value] = (counts[value] ?? 0) + 1;
  }
  return counts;
}

function matrixText(phaseScripts, acceptanceCommands, packageJson, options = {}) {
  const aggregateScripts = Array.isArray(options.aggregateScripts) ? options.aggregateScripts : [];
  const phaseEntries = phaseScripts.map((script, index) => ({
    id: options.phaseIds?.[script] ?? `phase-${index + 1}`,
    script,
    resourceClass: options.phaseResourceClasses?.[script] ?? "low",
    commands: Array.isArray(options.phaseCommands?.[script]) ? options.phaseCommands[script] : [script]
  }));
  const aggregateEntries = aggregateScripts.map((script, index) => ({
    id: options.aggregateIds?.[script] ?? `aggregate-${index + 1}`,
    script,
    resourceClass: options.aggregateResourceClasses?.[script] ?? "high",
    mode: options.aggregateModes?.[script] ?? "run-all",
    phases: Array.isArray(options.aggregatePhases?.[script]) ? options.aggregatePhases[script] : phaseEntries.map((entry) => entry.id)
  }));
  const phaseCommands = unique(phaseEntries.flatMap((entry) => entry.commands));
  const phaseReachableCommands = unique([...phaseScripts, ...phaseCommands]);
  const matrixCommands = unique([...acceptanceCommands, ...aggregateScripts, ...phaseScripts, ...phaseCommands]);
  const resourceClassCounts = countValues(phaseEntries.map((entry) => entry.resourceClass), ["low", "medium", "high"]);
  const serialPhaseOrder = phaseEntries.map((entry) => entry.id);
  const aggregateEntrypoints = aggregateEntries.map((entry) => ({
    id: entry.id,
    script: entry.script,
    resourceClass: entry.resourceClass,
    mode: entry.mode,
    phaseCount: entry.phases.length
  }));
  const packageScriptNames = Object.keys(packageJson.scripts ?? {}).sort();
  const defaultPackageCheckScriptFileReferences = Object.entries(packageJson.scripts ?? {})
    .filter(([scriptName, command]) => scriptName.startsWith("check:") && typeof command === "string")
    .flatMap(([scriptName, command]) => extractNodeScriptFileReferences(command)
      .map((path) => ({ scriptName, path })));
  const defaultExpectedScriptFiles = unique(defaultPackageCheckScriptFileReferences.map((entry) => entry.path));
  const expectedScriptFiles = options.omitExpectedScriptFiles
    ? null
    : (Array.isArray(options.expectedScriptFiles) ? options.expectedScriptFiles : defaultExpectedScriptFiles);
  const packageCheckScriptFileReferences = options.omitPackageCheckScriptFileReferences
    ? null
    : (Array.isArray(options.packageCheckScriptFileReferences) ? options.packageCheckScriptFileReferences : defaultPackageCheckScriptFileReferences);
  const expectedScriptFileSet = new Set(Array.isArray(expectedScriptFiles) ? expectedScriptFiles : []);
  const untrackedCheckScriptFileReferences = options.omitUntrackedCheckScriptFileReferences
    ? null
    : (Array.isArray(options.untrackedCheckScriptFileReferences)
      ? options.untrackedCheckScriptFileReferences
      : (Array.isArray(packageCheckScriptFileReferences) ? packageCheckScriptFileReferences.filter((entry) => !expectedScriptFileSet.has(entry.path)) : []));
  const supportingPackageScripts = options.omitSupportingPackageScripts
    ? null
    : (Array.isArray(options.supportingPackageScripts) ? options.supportingPackageScripts : []);
  const unclassifiedPackageScripts = options.omitUnclassifiedPackageScripts
    ? null
    : (Array.isArray(options.unclassifiedPackageScripts) ? options.unclassifiedPackageScripts : []);
  const packageScriptClassifications = options.omitPackageScriptClassifications
    ? null
    : (Array.isArray(options.packageScriptClassifications)
      ? options.packageScriptClassifications
      : packageScriptNames.map((script) => ({
        script,
        classification: "validation-matrix",
        resourceClass: "low",
        coveredBy: [script],
        defaultBehavior: "fixture validation matrix package script"
      })));
  const classificationSource = Array.isArray(packageScriptClassifications) ? packageScriptClassifications : [];
  const supportingSource = Array.isArray(supportingPackageScripts) ? supportingPackageScripts : [];
  const unclassifiedSource = Array.isArray(unclassifiedPackageScripts) ? unclassifiedPackageScripts : [];
  const classificationsByScript = new Map(classificationSource.map((entry) => [entry.script, entry]));
  const rank = { low: 1, medium: 2, high: 3 };
  const reachableCoverageCount = supportingSource.filter((entry) => {
    const classification = classificationsByScript.get(entry.script);
    return Array.isArray(classification?.reachableCoveredBy) && classification.reachableCoveredBy.length > 0;
  }).length;
  const sufficientCoverageCount = supportingSource.filter((entry) => {
    const classification = classificationsByScript.get(entry.script);
    return rank[classification?.reachableCoverageResourceClass] >= rank[entry.resourceClass];
  }).length;
  const summaryText = options.omitSummary
    ? ""
    : `const summary = { trackCount: ${options.summaryTrackCount ?? 1}, phaseCount: ${options.summaryPhaseCount ?? "validationPhases.length"}, aggregateEntrypointCount: ${options.summaryAggregateEntrypointCount ?? "aggregateValidationEntrypoints.length"}, acceptanceCommandCount: ${options.summaryAcceptanceCommandCount ?? JSON.stringify(acceptanceCommands)}.length, phaseReachableCommandCount: ${options.summaryPhaseReachableCommandCount ?? phaseReachableCommands.length}, matrixCommandCount: ${options.summaryMatrixCommandCount ?? matrixCommands.length}, packageScriptCount: ${options.summaryPackageScriptCount ?? packageScriptNames.length}, classifiedPackageScriptCount: ${options.summaryClassifiedPackageScriptCount ?? classificationSource.filter((entry) => entry.classification !== "unclassified").length}, supportingPackageScriptCount: ${options.summarySupportingPackageScriptCount ?? supportingSource.length}, supportingPackageScriptReachableCoverageCount: ${options.summarySupportingPackageScriptReachableCoverageCount ?? reachableCoverageCount}, supportingPackageScriptSufficientCoverageCount: ${options.summarySupportingPackageScriptSufficientCoverageCount ?? sufficientCoverageCount}, unclassifiedPackageScriptCount: ${options.summaryUnclassifiedPackageScriptCount ?? unclassifiedSource.length}, resourceClassCounts: ${JSON.stringify(options.summaryResourceClassCounts ?? resourceClassCounts)}, serialPhaseOrder: ${JSON.stringify(options.summarySerialPhaseOrder ?? serialPhaseOrder)}, aggregateEntrypoints: ${JSON.stringify(options.summaryAggregateEntrypoints ?? aggregateEntrypoints)} };\n`;
  const resourcePolicyText = options.omitResourcePolicy
    ? ""
    : `const resourcePolicy = { defaultAllowedResourceClass: ${JSON.stringify(options.resourcePolicyDefaultAllowedResourceClass ?? "low")}, mediumRequiresSelfState: ${options.resourcePolicyMediumRequiresSelfState ?? true}, selfStateMaxAgeSeconds: ${options.resourcePolicySelfStateMaxAgeSeconds ?? 600}, highRequiresRisk: ${JSON.stringify(options.resourcePolicyHighRequiresRisk ?? "ok")}, dangerBlocksNonLow: ${options.resourcePolicyDangerBlocksNonLow ?? true}, serialExecution: ${options.resourcePolicySerialExecution ?? true} };\n`;
  return [
    `const validationPhases = ${JSON.stringify(phaseEntries)};`,
    `const aggregateValidationEntrypoints = ${JSON.stringify(aggregateEntries)};`,
    ...(options.omitTracks
      ? []
      : [
        "const tracks = [",
        `  { acceptance: ${JSON.stringify(acceptanceCommands)} },`,
    "];"
      ]),
    ...(packageScriptClassifications === null ? [] : [`const packageScriptClassifications = ${JSON.stringify(packageScriptClassifications)};`]),
    ...(supportingPackageScripts === null ? [] : [`const supportingPackageScripts = ${JSON.stringify(supportingPackageScripts)};`]),
    ...(unclassifiedPackageScripts === null ? [] : [`const unclassifiedPackageScripts = ${JSON.stringify(unclassifiedPackageScripts)};`]),
    ...(expectedScriptFiles === null ? [] : [`const expectedScriptFiles = ${JSON.stringify(expectedScriptFiles)};`]),
    ...(packageCheckScriptFileReferences === null ? [] : [`const packageCheckScriptFileReferences = ${JSON.stringify(packageCheckScriptFileReferences)};`]),
    ...(untrackedCheckScriptFileReferences === null ? [] : [`const untrackedCheckScriptFileReferences = ${JSON.stringify(untrackedCheckScriptFileReferences)};`]),
    summaryText.trimEnd(),
    resourcePolicyText.trimEnd(),
    "if (process.argv.includes(\"--describe\")) {",
    "  const payload = { ok: true, validationPhases, aggregateValidationEntrypoints };",
    "  if (typeof summary !== \"undefined\") payload.summary = summary;",
    "  if (typeof tracks !== \"undefined\") payload.tracks = tracks;",
    "  if (typeof packageScriptClassifications !== \"undefined\") payload.packageScriptClassifications = packageScriptClassifications;",
    "  if (typeof supportingPackageScripts !== \"undefined\") payload.supportingPackageScripts = supportingPackageScripts;",
    "  if (typeof unclassifiedPackageScripts !== \"undefined\") payload.unclassifiedPackageScripts = unclassifiedPackageScripts;",
    "  if (typeof expectedScriptFiles !== \"undefined\") payload.expectedScriptFiles = expectedScriptFiles;",
    "  if (typeof packageCheckScriptFileReferences !== \"undefined\") payload.packageCheckScriptFileReferences = packageCheckScriptFileReferences;",
    "  if (typeof untrackedCheckScriptFileReferences !== \"undefined\") payload.untrackedCheckScriptFileReferences = untrackedCheckScriptFileReferences;",
    "  if (typeof resourcePolicy !== \"undefined\") payload.resourcePolicy = resourcePolicy;",
    "  console.log(JSON.stringify(payload));",
    "} else {",
    "  console.log(JSON.stringify({ ok: true }));",
    "}",
    ""
  ].join("\n");
}

function setupRepo(name, mutate = () => {}) {
  const repoPath = join(tempDir, name);
  const commandsByReadme = {
    "README.md": [...baseCommands],
    "README.zh-CN.md": [...baseCommands],
    "README.ja.md": [...baseCommands]
  };
  const proseByReadme = {
    "README.md": baseReadmeProse,
    "README.zh-CN.md": baseReadmeProse,
    "README.ja.md": baseReadmeProse
  };
  const matrixPhaseScripts = ["check:lightweight", "check:go-unit", "check:core-smoke", "check:host-provider"];
  const matrixAggregateScripts = ["check:all"];
  const matrixAcceptanceCommands = ["check:lightweight", "check:diff-whitespace", "smoke:install-rollback", "smoke:optional", "smoke"];
  const matrixOptions = { omitTracks: false, aggregateScripts: matrixAggregateScripts };
  const packageJson = {
    name: "fixture",
    private: true,
    scripts: Object.fromEntries(
      baseCommands
        .filter((command) => command !== "install")
        .map((command) => [command, "node -e \"process.exit(0)\""])
    )
  };
  mutate({ commandsByReadme, proseByReadme, matrixPhaseScripts, matrixAggregateScripts, matrixAcceptanceCommands, matrixOptions, packageJson });
  matrixOptions.aggregateScripts = matrixAggregateScripts;
  writeJson(join(repoPath, "package.json"), packageJson);
  writeText(join(repoPath, "scripts", "validation-matrix.mjs"), matrixText(matrixPhaseScripts, matrixAcceptanceCommands, packageJson, matrixOptions));
  for (const [file, commands] of Object.entries(commandsByReadme)) {
    writeText(join(repoPath, file), readmeText(commands, proseByReadme[file]));
  }
  return repoPath;
}

function runReadmeCheck(repoPath) {
  const result = spawnSync(process.execPath, [readmeCheckPath, "--root", repoPath], {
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
    throw new Error(`readme_command_check_output_not_json: ${error instanceof Error ? error.message : String(error)}; stdout=${stdout}`);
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
  record("valid synchronized README command sets pass", () => {
    const result = runReadmeCheck(setupRepo("valid"));
    expect(result.status === 0, "expected valid README command set status 0", { status: result.status, issues: result.json.issues });
    expect(result.json.readmes.length === 3, "expected three README files", result.json.readmes);
  });

  record("unknown README package command fails", () => {
    const result = runReadmeCheck(setupRepo("unknown-command", ({ commandsByReadme }) => {
      commandsByReadme["README.md"].push("check:typo");
    }));
    expect(result.status !== 0, "expected unknown command failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("unknown_readme_command"), "expected unknown_readme_command", result.json.issues);
  });

  record("localized README command mismatch fails", () => {
    const result = runReadmeCheck(setupRepo("mismatch", ({ commandsByReadme }) => {
      commandsByReadme["README.ja.md"] = commandsByReadme["README.ja.md"].filter((command) => command !== "check:workspace");
    }));
    expect(result.status !== 0, "expected README command mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("readme_command_set_mismatch"), "expected readme_command_set_mismatch", result.json.issues);
  });

  record("required command missing from all READMEs fails", () => {
    const result = runReadmeCheck(setupRepo("missing-required", ({ commandsByReadme }) => {
      for (const file of Object.keys(commandsByReadme)) {
        commandsByReadme[file] = commandsByReadme[file].filter((command) => command !== "check:readme-commands");
      }
    }));
    expect(result.status !== 0, "expected missing required command failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("missing_required_readme_command"), "expected missing_required_readme_command", result.json.issues);
  });

  record("required README prose marker missing fails", () => {
    const result = runReadmeCheck(setupRepo("missing-required-prose", ({ proseByReadme }) => {
      proseByReadme["README.md"] = proseByReadme["README.md"].replace("publish metadata", "publish configuration");
    }));
    expect(result.status !== 0, "expected missing README prose marker failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("missing_required_readme_prose"), "expected missing_required_readme_prose", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.file === "README.md" && issue.requirements?.some((requirement) => requirement.missingMarkers.includes("publish metadata"))),
      "expected missing publish metadata marker detail",
      result.json.issues
    );
  });

  record("required README pnpm cwd prose marker missing fails", () => {
    const result = runReadmeCheck(setupRepo("missing-pnpm-cwd-prose", ({ proseByReadme }) => {
      proseByReadme["README.md"] = proseByReadme["README.md"].replace("pnpm -C/--dir/--dir=", "pnpm cwd");
    }));
    expect(result.status !== 0, "expected missing README pnpm cwd prose marker failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("missing_required_readme_prose"), "expected missing_required_readme_prose", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.file === "README.md" && issue.requirements?.some((requirement) => requirement.id === "script-reference-pnpm-cwd-contract" && requirement.missingMarkers.includes("pnpm -C/--dir/--dir="))),
      "expected missing pnpm -C/--dir/--dir= marker detail",
      result.json.issues
    );
  });

  record("required README exports prose marker missing fails", () => {
    const result = runReadmeCheck(setupRepo("missing-exports-prose", ({ proseByReadme }) => {
      proseByReadme["README.md"] = proseByReadme["README.md"].replace("exports", "export map");
    }));
    expect(result.status !== 0, "expected missing README exports prose marker failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("missing_required_readme_prose"), "expected missing_required_readme_prose", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.file === "README.md" && issue.requirements?.some((requirement) => requirement.id === "publication-metadata-contract" && requirement.missingMarkers.includes("exports"))),
      "expected missing exports marker detail",
      result.json.issues
    );
  });

  record("required README protocol smoke prose marker missing fails", () => {
    const result = runReadmeCheck(setupRepo("missing-protocol-smoke-prose", ({ proseByReadme }) => {
      proseByReadme["README.md"] = proseByReadme["README.md"].replace("annotations", "metadata hints");
    }));
    expect(result.status !== 0, "expected missing README protocol smoke prose marker failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("missing_required_readme_prose"), "expected missing_required_readme_prose", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.file === "README.md" && issue.requirements?.some((requirement) => requirement.id === "mcp-protocol-smoke-contract" && requirement.missingMarkers.includes("annotations"))),
      "expected missing annotations marker detail",
      result.json.issues
    );
  });

  record("required README install diagnostics prose marker missing fails", () => {
    const result = runReadmeCheck(setupRepo("missing-install-diagnostics-prose", ({ proseByReadme }) => {
      proseByReadme["README.md"] = proseByReadme["README.md"].replace("server-entry-invalid", "server entry invalid");
    }));
    expect(result.status !== 0, "expected missing README install diagnostics prose marker failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("missing_required_readme_prose"), "expected missing_required_readme_prose", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.file === "README.md" && issue.requirements?.some((requirement) => requirement.id === "install-diagnostics-contract" && requirement.missingMarkers.includes("server-entry-invalid"))),
      "expected missing server-entry-invalid marker detail",
      result.json.issues
    );
  });

  record("required README workflow recovery prose marker missing fails", () => {
    const result = runReadmeCheck(setupRepo("missing-workflow-recovery-prose", ({ proseByReadme }) => {
      proseByReadme["README.md"] = proseByReadme["README.md"].replace("innerRecoveryWorkflowInputPatches", "inner recovery patches");
    }));
    expect(result.status !== 0, "expected missing README workflow recovery marker failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("missing_required_readme_prose"), "expected missing_required_readme_prose", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.file === "README.md" && issue.requirements?.some((requirement) => requirement.id === "workflow-recovery-contract" && requirement.missingMarkers.includes("innerRecoveryWorkflowInputPatches"))),
      "expected missing innerRecoveryWorkflowInputPatches marker detail",
      result.json.issues
    );
  });

  record("required README provider host prose marker missing fails", () => {
    const result = runReadmeCheck(setupRepo("missing-provider-host-prose", ({ proseByReadme }) => {
      proseByReadme["README.md"] = proseByReadme["README.md"].replace("captureReliable", "capture reliability");
    }));
    expect(result.status !== 0, "expected missing README provider host marker failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("missing_required_readme_prose"), "expected missing_required_readme_prose", result.json.issues);
    expect(
      result.json.issues.some((issue) => issue.file === "README.md" && issue.requirements?.some((requirement) => requirement.id === "provider-host-contract" && requirement.missingMarkers.includes("captureReliable"))),
      "expected missing captureReliable marker detail",
      result.json.issues
    );
  });

  record("matrix phase entrypoint missing from README fails", () => {
    const result = runReadmeCheck(setupRepo("missing-matrix-phase", ({ matrixPhaseScripts, packageJson }) => {
      matrixPhaseScripts.push("check:release-smoke");
      packageJson.scripts["check:release-smoke"] = "node -e \"process.exit(0)\"";
    }));
    expect(result.status !== 0, "expected matrix phase entrypoint missing from README failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("missing_required_readme_command"), "expected missing_required_readme_command", result.json.issues);
    expect(result.json.issues.some((issue) => Array.isArray(issue.commands) && issue.commands.includes("check:release-smoke")), "expected missing check:release-smoke", result.json.issues);
  });

  record("matrix aggregate entrypoint missing from README fails", () => {
    const result = runReadmeCheck(setupRepo("missing-matrix-aggregate", ({ matrixAggregateScripts, packageJson }) => {
      matrixAggregateScripts.push("check:release-all");
      packageJson.scripts["check:release-all"] = "node -e \"process.exit(0)\"";
    }));
    expect(result.status !== 0, "expected matrix aggregate entrypoint missing from README failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("missing_required_readme_command"), "expected missing_required_readme_command", result.json.issues);
    expect(result.json.issues.some((issue) => Array.isArray(issue.commands) && issue.commands.includes("check:release-all")), "expected missing check:release-all", result.json.issues);
  });

  record("matrix acceptance command missing from README fails", () => {
    const result = runReadmeCheck(setupRepo("missing-matrix-acceptance", ({ matrixAcceptanceCommands, packageJson }) => {
      matrixAcceptanceCommands.push("smoke:release");
      packageJson.scripts["smoke:release"] = "node -e \"process.exit(0)\"";
    }));
    expect(result.status !== 0, "expected matrix acceptance command missing from README failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("missing_required_readme_command"), "expected missing_required_readme_command", result.json.issues);
    expect(result.json.issues.some((issue) => Array.isArray(issue.commands) && issue.commands.includes("smoke:release")), "expected missing smoke:release", result.json.issues);
  });

  record("matrix describe missing tracks fails", () => {
    const result = runReadmeCheck(setupRepo("missing-matrix-tracks", ({ matrixOptions }) => {
      matrixOptions.omitTracks = true;
    }));
    expect(result.status !== 0, "expected matrix describe missing tracks failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("validation_matrix_describe_missing_tracks"), "expected validation_matrix_describe_missing_tracks", result.json.issues);
  });

  record("matrix describe missing summary fails", () => {
    const result = runReadmeCheck(setupRepo("missing-matrix-summary", ({ matrixOptions }) => {
      matrixOptions.omitSummary = true;
    }));
    expect(result.status !== 0, "expected matrix describe missing summary failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("validation_matrix_describe_missing_summary"), "expected validation_matrix_describe_missing_summary", result.json.issues);
  });

  record("matrix describe missing package script classifications fails", () => {
    const result = runReadmeCheck(setupRepo("missing-package-script-classifications", ({ matrixOptions }) => {
      matrixOptions.omitPackageScriptClassifications = true;
    }));
    expect(result.status !== 0, "expected matrix describe missing package script classifications failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_missing_package_script_classifications"),
      "expected validation_matrix_describe_missing_package_script_classifications",
      result.json.issues
    );
  });

  record("matrix describe missing supporting package scripts fails", () => {
    const result = runReadmeCheck(setupRepo("missing-supporting-package-scripts", ({ matrixOptions }) => {
      matrixOptions.omitSupportingPackageScripts = true;
    }));
    expect(result.status !== 0, "expected matrix describe missing supporting package scripts failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_missing_supporting_package_scripts"),
      "expected validation_matrix_describe_missing_supporting_package_scripts",
      result.json.issues
    );
  });

  record("matrix describe missing unclassified package scripts fails", () => {
    const result = runReadmeCheck(setupRepo("missing-unclassified-package-scripts", ({ matrixOptions }) => {
      matrixOptions.omitUnclassifiedPackageScripts = true;
    }));
    expect(result.status !== 0, "expected matrix describe missing unclassified package scripts failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_missing_unclassified_package_scripts"),
      "expected validation_matrix_describe_missing_unclassified_package_scripts",
      result.json.issues
    );
  });

  record("matrix describe missing expected script files fails", () => {
    const result = runReadmeCheck(setupRepo("missing-expected-script-files", ({ matrixOptions }) => {
      matrixOptions.omitExpectedScriptFiles = true;
    }));
    expect(result.status !== 0, "expected matrix describe missing expected script files failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_missing_expected_script_files"),
      "expected validation_matrix_describe_missing_expected_script_files",
      result.json.issues
    );
  });

  record("matrix describe missing package check script file references fails", () => {
    const result = runReadmeCheck(setupRepo("missing-package-check-script-file-references", ({ matrixOptions }) => {
      matrixOptions.omitPackageCheckScriptFileReferences = true;
    }));
    expect(result.status !== 0, "expected matrix describe missing package check script file references failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_missing_package_check_script_file_references"),
      "expected validation_matrix_describe_missing_package_check_script_file_references",
      result.json.issues
    );
  });

  record("matrix describe missing untracked check script file references fails", () => {
    const result = runReadmeCheck(setupRepo("missing-untracked-check-script-file-references", ({ matrixOptions }) => {
      matrixOptions.omitUntrackedCheckScriptFileReferences = true;
    }));
    expect(result.status !== 0, "expected matrix describe missing untracked check script file references failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_missing_untracked_check_script_file_references"),
      "expected validation_matrix_describe_missing_untracked_check_script_file_references",
      result.json.issues
    );
  });

  record("matrix describe untracked check script file reference fails", () => {
    const result = runReadmeCheck(setupRepo("untracked-check-script-file-reference", ({ matrixOptions }) => {
      matrixOptions.packageCheckScriptFileReferences = [{ scriptName: "check:workspace", path: "scripts/workspace-check.mjs" }];
      matrixOptions.expectedScriptFiles = [];
      matrixOptions.untrackedCheckScriptFileReferences = [{ scriptName: "check:workspace", path: "scripts/workspace-check.mjs" }];
    }));
    expect(result.status !== 0, "expected untracked check script file reference failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_untracked_check_script_file_reference"),
      "expected validation_matrix_describe_untracked_check_script_file_reference",
      result.json.issues
    );
  });

  record("matrix describe unknown check script file reference fails", () => {
    const result = runReadmeCheck(setupRepo("unknown-check-script-file-reference", ({ matrixOptions }) => {
      matrixOptions.expectedScriptFiles = ["scripts/unknown-check.mjs"];
      matrixOptions.packageCheckScriptFileReferences = [{ scriptName: "check:unknown", path: "scripts/unknown-check.mjs" }];
    }));
    expect(result.status !== 0, "expected unknown check script file reference failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_check_script_file_reference_unknown_script"),
      "expected validation_matrix_describe_check_script_file_reference_unknown_script",
      result.json.issues
    );
  });

  record("matrix describe check script file reference outside expected files fails", () => {
    const result = runReadmeCheck(setupRepo("check-script-file-reference-outside-expected", ({ matrixOptions }) => {
      matrixOptions.expectedScriptFiles = ["scripts/readme-command-check.mjs"];
      matrixOptions.packageCheckScriptFileReferences = [{ scriptName: "check:workspace", path: "scripts/workspace-check.mjs" }];
    }));
    expect(result.status !== 0, "expected check script file reference outside expected files failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_check_script_file_reference_unexpected_path"),
      "expected validation_matrix_describe_check_script_file_reference_unexpected_path",
      result.json.issues
    );
  });

  record("matrix describe check script file reference mismatch fails", () => {
    const result = runReadmeCheck(setupRepo("check-script-file-reference-mismatch", ({ matrixOptions, packageJson }) => {
      packageJson.scripts["check:workspace"] = "node scripts/workspace-check.mjs";
      matrixOptions.expectedScriptFiles = ["scripts/workspace-check.mjs"];
      matrixOptions.packageCheckScriptFileReferences = [];
    }));
    expect(result.status !== 0, "expected check script file reference mismatch failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_check_script_file_references_mismatch"),
      "expected validation_matrix_describe_check_script_file_references_mismatch",
      result.json.issues
    );
  });

  record("matrix describe duplicate package script classification fails", () => {
    const result = runReadmeCheck(setupRepo("duplicate-package-script-classification", ({ matrixOptions, packageJson }) => {
      const scriptNames = Object.keys(packageJson.scripts).sort();
      matrixOptions.packageScriptClassifications = [
        ...scriptNames.map((script) => ({
          script,
          classification: "validation-matrix",
          resourceClass: "low",
          coveredBy: [script]
        })),
        {
          script: "check:workspace",
          classification: "validation-matrix",
          resourceClass: "low",
          coveredBy: ["check:workspace"]
        }
      ];
    }));
    expect(result.status !== 0, "expected duplicate package script classification failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_duplicate_package_script_classification"),
      "expected validation_matrix_describe_duplicate_package_script_classification",
      result.json.issues
    );
  });

  record("matrix describe unknown package script classification fails", () => {
    const result = runReadmeCheck(setupRepo("unknown-package-script-classification", ({ matrixOptions, packageJson }) => {
      const scriptNames = Object.keys(packageJson.scripts).sort();
      matrixOptions.packageScriptClassifications = [
        ...scriptNames.map((script) => ({
          script,
          classification: "validation-matrix",
          resourceClass: "low",
          coveredBy: [script]
        })),
        {
          script: "check:unknown",
          classification: "validation-matrix",
          resourceClass: "low",
          coveredBy: ["check:unknown"]
        }
      ];
    }));
    expect(result.status !== 0, "expected unknown package script classification failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_unknown_package_script_classification"),
      "expected validation_matrix_describe_unknown_package_script_classification",
      result.json.issues
    );
  });

  record("matrix describe package script classification missing role fails", () => {
    const result = runReadmeCheck(setupRepo("package-script-classification-missing-role", ({ matrixOptions, packageJson }) => {
      const scriptNames = Object.keys(packageJson.scripts).sort();
      matrixOptions.packageScriptClassifications = scriptNames.map((script) => ({
        script,
        ...(script === "check:workspace" ? {} : { classification: "validation-matrix" }),
        resourceClass: "low",
        coveredBy: [script],
        defaultBehavior: "fixture"
      }));
    }));
    expect(result.status !== 0, "expected package script classification missing role failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_package_script_classification_missing_role"),
      "expected validation_matrix_describe_package_script_classification_missing_role",
      result.json.issues
    );
  });

  record("matrix describe package script classification invalid resource class fails", () => {
    const result = runReadmeCheck(setupRepo("package-script-classification-invalid-resource-class", ({ matrixOptions, packageJson }) => {
      const scriptNames = Object.keys(packageJson.scripts).sort();
      matrixOptions.packageScriptClassifications = scriptNames.map((script) => ({
        script,
        classification: "validation-matrix",
        resourceClass: script === "check:workspace" ? "extreme" : "low",
        coveredBy: [script],
        defaultBehavior: "fixture"
      }));
    }));
    expect(result.status !== 0, "expected package script classification invalid resource class failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_package_script_classification_resource_class_invalid"),
      "expected validation_matrix_describe_package_script_classification_resource_class_invalid",
      result.json.issues
    );
  });

  record("matrix describe package script classification empty coverage fails", () => {
    const result = runReadmeCheck(setupRepo("package-script-classification-empty-coverage", ({ matrixOptions, packageJson }) => {
      const scriptNames = Object.keys(packageJson.scripts).sort();
      matrixOptions.packageScriptClassifications = scriptNames.map((script) => ({
        script,
        classification: "validation-matrix",
        resourceClass: "low",
        coveredBy: script === "check:workspace" ? [] : [script],
        defaultBehavior: "fixture"
      }));
    }));
    expect(result.status !== 0, "expected package script classification empty coverage failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_package_script_classification_coverage_invalid"),
      "expected validation_matrix_describe_package_script_classification_coverage_invalid",
      result.json.issues
    );
  });

  record("matrix describe package script classification unknown coverage fails", () => {
    const result = runReadmeCheck(setupRepo("package-script-classification-unknown-coverage", ({ matrixOptions, packageJson }) => {
      const scriptNames = Object.keys(packageJson.scripts).sort();
      matrixOptions.packageScriptClassifications = scriptNames.map((script) => ({
        script,
        classification: "validation-matrix",
        resourceClass: "low",
        coveredBy: script === "check:workspace" ? ["check:unknown"] : [script],
        defaultBehavior: "fixture"
      }));
    }));
    expect(result.status !== 0, "expected package script classification unknown coverage failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_package_script_classification_coverage_unknown"),
      "expected validation_matrix_describe_package_script_classification_coverage_unknown",
      result.json.issues
    );
  });

  record("matrix describe package script classification missing behavior fails", () => {
    const result = runReadmeCheck(setupRepo("package-script-classification-missing-behavior", ({ matrixOptions, packageJson }) => {
      const scriptNames = Object.keys(packageJson.scripts).sort();
      matrixOptions.packageScriptClassifications = scriptNames.map((script) => ({
        script,
        classification: "validation-matrix",
        resourceClass: "low",
        coveredBy: [script],
        ...(script === "check:workspace" ? {} : { defaultBehavior: "fixture" })
      }));
    }));
    expect(result.status !== 0, "expected package script classification missing behavior failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_package_script_classification_missing_behavior"),
      "expected validation_matrix_describe_package_script_classification_missing_behavior",
      result.json.issues
    );
  });

  record("matrix describe unknown unclassified package script fails", () => {
    const result = runReadmeCheck(setupRepo("unknown-unclassified-package-script", ({ matrixOptions }) => {
      matrixOptions.unclassifiedPackageScripts = ["check:unknown"];
    }));
    expect(result.status !== 0, "expected unknown unclassified package script failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_unknown_unclassified_package_script"),
      "expected validation_matrix_describe_unknown_unclassified_package_script",
      result.json.issues
    );
  });

  record("matrix describe summary count mismatch fails", () => {
    const result = runReadmeCheck(setupRepo("matrix-summary-mismatch", ({ matrixOptions }) => {
      matrixOptions.summaryPhaseCount = 99;
    }));
    expect(result.status !== 0, "expected matrix describe summary mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("validation_matrix_describe_summary_mismatch"), "expected validation_matrix_describe_summary_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.mismatches) && issue.mismatches.some((entry) => entry.field === "phaseCount")),
      "expected phaseCount mismatch detail",
      result.json.issues
    );
  });

  record("matrix describe phase reachable summary mismatch fails", () => {
    const result = runReadmeCheck(setupRepo("matrix-phase-reachable-summary-mismatch", ({ matrixOptions }) => {
      matrixOptions.summaryPhaseReachableCommandCount = 99;
    }));
    expect(result.status !== 0, "expected matrix phase reachable summary mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("validation_matrix_describe_summary_mismatch"), "expected validation_matrix_describe_summary_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.mismatches) && issue.mismatches.some((entry) => entry.field === "phaseReachableCommandCount")),
      "expected phaseReachableCommandCount mismatch detail",
      result.json.issues
    );
  });

  record("matrix describe matrix command summary mismatch fails", () => {
    const result = runReadmeCheck(setupRepo("matrix-command-summary-mismatch", ({ matrixOptions }) => {
      matrixOptions.summaryMatrixCommandCount = 99;
    }));
    expect(result.status !== 0, "expected matrix command summary mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("validation_matrix_describe_summary_mismatch"), "expected validation_matrix_describe_summary_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.mismatches) && issue.mismatches.some((entry) => entry.field === "matrixCommandCount")),
      "expected matrixCommandCount mismatch detail",
      result.json.issues
    );
  });

  record("matrix describe resource class summary mismatch fails", () => {
    const result = runReadmeCheck(setupRepo("matrix-resource-class-summary-mismatch", ({ matrixOptions }) => {
      matrixOptions.summaryResourceClassCounts = { low: 0, medium: 0, high: 0 };
    }));
    expect(result.status !== 0, "expected matrix resource class summary mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("validation_matrix_describe_summary_mismatch"), "expected validation_matrix_describe_summary_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.mismatches) && issue.mismatches.some((entry) => entry.field === "resourceClassCounts")),
      "expected resourceClassCounts mismatch detail",
      result.json.issues
    );
  });

  record("matrix describe serial phase order summary mismatch fails", () => {
    const result = runReadmeCheck(setupRepo("matrix-serial-phase-order-summary-mismatch", ({ matrixOptions }) => {
      matrixOptions.summarySerialPhaseOrder = ["wrong-phase"];
    }));
    expect(result.status !== 0, "expected matrix serial phase order summary mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("validation_matrix_describe_summary_mismatch"), "expected validation_matrix_describe_summary_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.mismatches) && issue.mismatches.some((entry) => entry.field === "serialPhaseOrder")),
      "expected serialPhaseOrder mismatch detail",
      result.json.issues
    );
  });

  record("matrix describe aggregate entrypoint summary mismatch fails", () => {
    const result = runReadmeCheck(setupRepo("matrix-aggregate-entrypoint-summary-mismatch", ({ matrixOptions }) => {
      matrixOptions.summaryAggregateEntrypoints = [];
    }));
    expect(result.status !== 0, "expected matrix aggregate entrypoint summary mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("validation_matrix_describe_summary_mismatch"), "expected validation_matrix_describe_summary_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.mismatches) && issue.mismatches.some((entry) => entry.field === "aggregateEntrypoints")),
      "expected aggregateEntrypoints mismatch detail",
      result.json.issues
    );
  });

  record("matrix describe package script summary mismatch fails", () => {
    const result = runReadmeCheck(setupRepo("matrix-package-script-summary-mismatch", ({ matrixOptions }) => {
      matrixOptions.summaryPackageScriptCount = 1;
    }));
    expect(result.status !== 0, "expected matrix package script summary mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("validation_matrix_describe_summary_mismatch"), "expected validation_matrix_describe_summary_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.mismatches) && issue.mismatches.some((entry) => entry.field === "packageScriptCount")),
      "expected packageScriptCount mismatch detail",
      result.json.issues
    );
  });

  record("matrix describe missing package script classification coverage fails", () => {
    const result = runReadmeCheck(setupRepo("missing-package-script-classification-coverage", ({ matrixOptions, packageJson }) => {
      const scriptNames = Object.keys(packageJson.scripts).sort();
      matrixOptions.packageScriptClassifications = scriptNames
        .filter((script) => script !== "check:workspace")
        .map((script) => ({
          script,
          classification: "validation-matrix",
          resourceClass: "low",
          coveredBy: [script]
        }));
    }));
    expect(result.status !== 0, "expected package script classification coverage failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_package_script_classification_missing"),
      "expected validation_matrix_describe_package_script_classification_missing",
      result.json.issues
    );
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.scripts) && issue.scripts.includes("check:workspace")),
      "expected missing check:workspace classification detail",
      result.json.issues
    );
  });

  record("matrix describe unclassified package script mismatch fails", () => {
    const result = runReadmeCheck(setupRepo("unclassified-package-script-mismatch", ({ matrixOptions, packageJson }) => {
      const scriptNames = Object.keys(packageJson.scripts).sort();
      matrixOptions.packageScriptClassifications = scriptNames.map((script) => ({
        script,
        classification: script === "check:workspace" ? "unclassified" : "validation-matrix",
        resourceClass: script === "check:workspace" ? null : "low",
        coveredBy: script === "check:workspace" ? [] : [script]
      }));
    }));
    expect(result.status !== 0, "expected unclassified package script mismatch failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_unclassified_package_scripts_mismatch"),
      "expected validation_matrix_describe_unclassified_package_scripts_mismatch",
      result.json.issues
    );
  });

  record("matrix describe missing supporting package script classification fails", () => {
    const result = runReadmeCheck(setupRepo("missing-supporting-package-script-classification", ({ matrixOptions, packageJson }) => {
      const scriptNames = Object.keys(packageJson.scripts).sort();
      matrixOptions.supportingPackageScripts = [
        { script: "smoke:optional", role: "core-smoke-subcase", resourceClass: "medium", coveredBy: ["smoke"] }
      ];
      matrixOptions.packageScriptClassifications = scriptNames
        .filter((script) => script !== "smoke:optional")
        .map((script) => ({
          script,
          classification: "validation-matrix",
          resourceClass: "low",
          coveredBy: [script]
        }));
    }));
    expect(result.status !== 0, "expected missing supporting package script classification failure", { status: result.status, issues: result.json.issues });
    expect(
      issueCodes(result).includes("validation_matrix_describe_supporting_classification_missing"),
      "expected validation_matrix_describe_supporting_classification_missing",
      result.json.issues
    );
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.scripts) && issue.scripts.includes("smoke:optional")),
      "expected missing smoke:optional supporting classification detail",
      result.json.issues
    );
  });

  record("matrix describe supporting coverage summary mismatch fails", () => {
    const result = runReadmeCheck(setupRepo("matrix-supporting-coverage-summary-mismatch", ({ matrixOptions, packageJson }) => {
      const scriptNames = Object.keys(packageJson.scripts).sort();
      matrixOptions.supportingPackageScripts = [
        { script: "smoke:optional", role: "core-smoke-subcase", resourceClass: "medium", coveredBy: ["smoke"] }
      ];
      matrixOptions.packageScriptClassifications = scriptNames.map((script) => ({
        script,
        classification: script === "smoke:optional" ? "core-smoke-subcase" : "validation-matrix",
        resourceClass: script === "smoke:optional" ? "medium" : "low",
        coveredBy: [script],
        ...(script === "smoke:optional"
          ? { reachableCoveredBy: ["smoke"], reachableCoverageResourceClass: "medium" }
          : {})
      }));
      matrixOptions.summarySupportingPackageScriptReachableCoverageCount = 0;
    }));
    expect(result.status !== 0, "expected supporting coverage summary mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("validation_matrix_describe_summary_mismatch"), "expected validation_matrix_describe_summary_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.mismatches) && issue.mismatches.some((entry) => entry.field === "supportingPackageScriptReachableCoverageCount")),
      "expected supportingPackageScriptReachableCoverageCount mismatch detail",
      result.json.issues
    );
  });

  record("matrix describe missing resource policy fails", () => {
    const result = runReadmeCheck(setupRepo("missing-matrix-resource-policy", ({ matrixOptions }) => {
      matrixOptions.omitResourcePolicy = true;
    }));
    expect(result.status !== 0, "expected matrix describe missing resource policy failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("validation_matrix_describe_missing_resource_policy"), "expected validation_matrix_describe_missing_resource_policy", result.json.issues);
  });

  record("matrix describe resource policy mismatch fails", () => {
    const result = runReadmeCheck(setupRepo("matrix-resource-policy-mismatch", ({ matrixOptions }) => {
      matrixOptions.resourcePolicyHighRequiresRisk = "warn";
    }));
    expect(result.status !== 0, "expected matrix describe resource policy mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("validation_matrix_describe_resource_policy_mismatch"), "expected validation_matrix_describe_resource_policy_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.mismatches) && issue.mismatches.some((entry) => entry.field === "highRequiresRisk")),
      "expected highRequiresRisk mismatch detail",
      result.json.issues
    );
  });

  record("matrix describe resource max age mismatch fails", () => {
    const result = runReadmeCheck(setupRepo("matrix-resource-max-age-mismatch", ({ matrixOptions }) => {
      matrixOptions.resourcePolicySelfStateMaxAgeSeconds = 3600;
    }));
    expect(result.status !== 0, "expected matrix describe resource max age mismatch failure", { status: result.status, issues: result.json.issues });
    expect(issueCodes(result).includes("validation_matrix_describe_resource_policy_mismatch"), "expected validation_matrix_describe_resource_policy_mismatch", result.json.issues);
    expect(
      result.json.issues.some((issue) => Array.isArray(issue.mismatches) && issue.mismatches.some((entry) => entry.field === "selfStateMaxAgeSeconds")),
      "expected selfStateMaxAgeSeconds mismatch detail",
      result.json.issues
    );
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
