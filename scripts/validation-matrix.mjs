import { existsSync, readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { isAbsolute, join, resolve } from "node:path";

const defaultRoot = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const argv = process.argv.slice(2);
const root = resolveAgainstDefault(readOption("--root") ?? defaultRoot);
const packageJsonPath = resolveInputPath(readOption("--package-json-path") ?? "package.json");
const packageJson = JSON.parse(readFileSync(packageJsonPath, "utf8").replace(/^\uFEFF/, ""));
const scripts = packageJson.scripts ?? {};
const selectedPhaseId = readOption("--phase");
const runSelectedPhase = argv.includes("--run");
const runAllPhases = argv.includes("--run-all");
const describeOnly = argv.includes("--describe");
const allowedResourceClass = readOption("--allow-resource") ?? "low";
const selfStatePath = readOption("--self-state-path") ?? defaultSelfStatePath();
const issues = [];
const longTermGoal = "Keep windows-control-mcp shippable as a local Windows MCP automation platform with stable protocol contracts, bounded evidence, reliable local installation, recoverable providers, auditable workflows, and a clean publication boundary.";
const resourceClassRanks = {
  low: 1,
  medium: 2,
  high: 3
};

const tracks = [
  {
    id: "p0-delivery-stability",
    objective: "Keep the MCP hardening branch shippable and bounded.",
    defaultBehavior: "Run lightweight checks first, classify every package script, then serial heavy validation when memory allows.",
    acceptance: ["check:validation-matrix", "check:validation-self-test", "check:diff-whitespace", "check:workspace", "check:workspace-self-test", "check:script-references", "check:script-references-self-test", "check:readme-commands", "check:readme-commands-self-test", "check:lightweight", "check:all", "check:publication", "check:publication-self-test", "build:ts", "test", "smoke"]
  },
  {
    id: "p0-doc-command-boundary",
    objective: "Keep localized README validation commands synchronized with package scripts.",
    defaultBehavior: "Fail lightweight validation when README command surfaces drift or reference missing package scripts.",
    acceptance: ["check:readme-commands", "check:readme-commands-self-test"]
  },
  {
    id: "p1-mcp-protocol-contract",
    objective: "Keep MCP tools/list, tools/call, structuredContent, outputSchema, annotations, and error codes stable.",
    defaultBehavior: "Treat structuredContent, outputSchema, annotations, error codes, and response metadata changes as protocol contract changes requiring unit, stdio smoke, and smoke-contract coverage.",
    acceptance: ["check:smoke-contract", "check:smoke-contract-self-test", "build:ts", "test", "smoke"]
  },
  {
    id: "p1-agent-integration-readiness",
    objective: "Keep real AI/agent clients able to discover safe entrypoints, control output size, diagnose providers, and recover from plan or tool failures.",
    defaultBehavior: "Treat capabilities.list discovery, provider.health diagnostics, evidenceLevel and maxOutputTokens response-control arguments, risk annotations, summary evidence, recoverySummary hints, stdio agent decision simulation, dry-run plan gates, accepted plan retries, and idempotency replay keys as agent-facing contract changes.",
    acceptance: ["check:agent-readiness", "check:agent-readiness-self-test", "check:smoke-contract", "build:ts", "test", "smoke"]
  },
  {
    id: "p0-workspace-boundary",
    objective: "Keep package manager, root type=module, Node engine, lockfile, workspace selector, shared NodeNext tsconfig, validated dependency versions, workspace package versions/manifests, package tsconfig output shape, internal dependency protocol, and root/workspace/package/chained package-script references stable.",
    defaultBehavior: "Fail lightweight validation when package manager, root type=module, Node engine, workspace shape, shared NodeNext tsconfig compiler options, validated dependency versions, package versions, package tsconfig extends/output/include patterns, internal workspace dependency targets/specs, direct/chained/filtered-pnpm-exec/pnpm-dir/powershell-command script file references, or root/workspace/package package-script invocation references drift.",
    acceptance: ["check:workspace", "check:workspace-self-test", "check:script-references", "check:script-references-self-test", "build:ts"]
  },
  {
    id: "p2-install-diagnostics",
    objective: "Keep local client install, rollback, server-entry detection, and config diagnostics machine-readable.",
    defaultBehavior: "Preserve install, rollback, server-entry detection, configStatus, issues, warnings, nextActions, strict-mode failures, Codex TOML target diagnostics, agent session runtime process diagnostics, bounded process previews, sessionReadinessStatus, duplicate runtime process warnings, currentSessionToolListInspected=false evidence, caller-supplied client tool-list evidence, required client surface tools, missing client surface tools, namespace observed evidence, and Node/PowerShell checker status and evidence-shape parity.",
    acceptance: ["smoke:install-rollback", "check:client-config", "check:client-config-parity-self-test", "check:agent-session-self-test", "check:install-diagnostics-contract", "check:install-diagnostics-contract-self-test"]
  },
  {
    id: "p3-provider-host-stability",
    objective: "Keep Windows Host, DOM, Maa, UIA, screenshot, and minimized-window behavior observable and recoverable.",
    defaultBehavior: "Preserve provider.health diagnostics, Windows Host status evidence, DOM and Maa provider health, native Go host-backed window/clipboard/screenshot/UIA probes, captureReliable/fallbackRequired reliability fields, bounded recovery hints, minimized-window policy, and host/provider smoke entrypoints before action fallback.",
    acceptance: [
      "check:provider-host-contract",
      "check:provider-host-contract-self-test",
      "smoke:host-exec-probe",
      "smoke:host-named-pipe",
      "smoke:native-go",
      "smoke:desktop-diagnostics",
      "smoke:uia-action",
      "smoke:minimized-window",
      "smoke:dom-provider",
      "smoke:maa-provider",
      "smoke:maa-native-health",
      "smoke:maa-native-win32"
    ]
  },
  {
    id: "p4-workflow-recovery",
    objective: "Keep automation.step and workflow.run plan identity, replay, audit, and recovery patch behavior resumable.",
    defaultBehavior: "Preserve plan identity, replay, audit behavior, recovery patch behavior, summary evidence, and inner recovery workflow patch hints before requiring debug output.",
    acceptance: ["check:workflow-recovery-contract", "check:workflow-recovery-contract-self-test", "test", "smoke:optional", "smoke"]
  },
  {
    id: "p5-publication-boundary",
    objective: "Keep public repository contents and package metadata free of local evidence, machine paths, client backups, secrets, agent instructions, and publish-surface drift.",
    defaultBehavior: "Fail fast when tracked docs, ignored internal paths, package files, approved bin commands, entrypoints, types entrypoint consistency, exports consistency, entrypoint source mappings, type=module, repository metadata, Node engine metadata, or publishConfig boundaries drift.",
    acceptance: ["check:publication", "check:publication-self-test"]
  }
];

const validationPhases = [
  {
    id: "lightweight",
    script: "check:lightweight",
    resourceClass: "low",
    cadence: "every change",
    commands: ["check:validation-matrix", "check:validation-self-test", "check:diff-whitespace", "check:workspace-self-test", "check:workspace", "check:script-references-self-test", "check:script-references", "check:smoke-contract-self-test", "check:smoke-contract", "check:agent-readiness-self-test", "check:agent-readiness", "check:workflow-recovery-contract-self-test", "check:workflow-recovery-contract", "check:provider-host-contract-self-test", "check:provider-host-contract", "check:readme-commands-self-test", "check:readme-commands", "check:client-config-parity-self-test", "check:agent-session-self-test", "check:install-diagnostics-contract-self-test", "check:install-diagnostics-contract", "check:publication-self-test", "check:publication", "check:client-config"]
  },
  {
    id: "typescript-and-unit",
    script: "check:typescript-unit",
    resourceClass: "medium",
    cadence: "before commit",
    commands: ["build:ts", "test"]
  },
  {
    id: "core-smoke",
    script: "check:core-smoke",
    resourceClass: "medium",
    cadence: "before handoff",
    commands: ["smoke", "smoke:install-rollback", "smoke:optional"]
  },
  {
    id: "host-provider-smoke",
    script: "check:host-provider",
    resourceClass: "high",
    cadence: "before release or host/provider changes",
    commands: [
      "build:host",
      "smoke:host-named-pipe",
      "smoke:host-exec-probe",
      "smoke:native-go",
      "smoke:desktop-diagnostics",
      "smoke:uia-action",
      "smoke:minimized-window",
      "smoke:dom-provider",
      "smoke:maa-provider",
      "smoke:maa-native-health",
      "smoke:maa-native-win32"
    ]
  }
];

const aggregateValidationEntrypoints = [
  {
    id: "all",
    script: "check:all",
    resourceClass: "high",
    mode: "run-all",
    phases: validationPhases.map((phase) => phase.id)
  }
];

const supportingPackageScripts = [
  {
    script: "build",
    role: "workspace-build-alias",
    resourceClass: "high",
    coveredBy: ["build:ts", "build:host"],
    defaultBehavior: "Manual full workspace build alias; validation phases keep TypeScript and Host builds serial and separately observable."
  },
  {
    script: "test:unit",
    role: "test-alias",
    resourceClass: "medium",
    coveredBy: ["test"],
    defaultBehavior: "Manual unit-test alias for the canonical test command."
  },
  {
    script: "smoke:agent-lifecycle",
    role: "core-smoke-subcase",
    resourceClass: "medium",
    coveredBy: ["smoke"],
    defaultBehavior: "Manual agent lifecycle smoke entrypoint; core smoke must retain agent lifecycle coverage."
  },
  {
    script: "smoke:maa-win32",
    role: "provider-variant",
    resourceClass: "high",
    coveredBy: ["smoke:maa-provider", "smoke:maa-native-win32"],
    defaultBehavior: "Manual Maa Win32 provider variant for provider-specific investigation."
  },
  {
    script: "smoke:maa-action",
    role: "provider-variant",
    resourceClass: "high",
    coveredBy: ["smoke:maa-provider"],
    defaultBehavior: "Manual Maa action provider variant for provider-specific investigation."
  },
  {
    script: "smoke:maa-workflow",
    role: "provider-variant",
    resourceClass: "high",
    coveredBy: ["smoke:maa-provider", "smoke:optional"],
    defaultBehavior: "Manual Maa workflow provider variant for provider-specific investigation."
  },
  {
    script: "smoke:performance",
    role: "manual-release-smoke",
    resourceClass: "high",
    coveredBy: ["smoke:host-named-pipe", "smoke:host-exec-probe", "smoke:uia-action"],
    defaultBehavior: "Manual performance smoke for release or regression investigation; it must not run inside lightweight validation."
  },
  {
    script: "start:agent",
    role: "manual-agent-lifecycle",
    resourceClass: "medium",
    coveredBy: ["smoke:agent-lifecycle", "smoke"],
    defaultBehavior: "Manual agent lifecycle command; MCP adapter must not auto-start the HTTP agent."
  },
  {
    script: "status:agent",
    role: "manual-agent-lifecycle",
    resourceClass: "low",
    coveredBy: ["smoke:agent-lifecycle", "smoke"],
    defaultBehavior: "Manual agent lifecycle command; MCP adapter must not auto-start the HTTP agent."
  },
  {
    script: "stop:agent",
    role: "manual-agent-lifecycle",
    resourceClass: "medium",
    coveredBy: ["smoke:agent-lifecycle", "smoke"],
    defaultBehavior: "Manual agent lifecycle command; MCP adapter must not auto-start the HTTP agent."
  },
  {
    script: "install:dev",
    role: "manual-local-install",
    resourceClass: "medium",
    coveredBy: ["smoke:install-rollback"],
    defaultBehavior: "Manual local client install command covered by install/rollback smoke."
  },
  {
    script: "uninstall:dev",
    role: "manual-local-install",
    resourceClass: "medium",
    coveredBy: ["smoke:install-rollback"],
    defaultBehavior: "Manual local client uninstall command covered by install/rollback smoke."
  },
  {
    script: "check:codex-config",
    role: "manual-agent-client-diagnostic",
    resourceClass: "low",
    coveredBy: ["smoke:install-rollback", "check:client-config-parity-self-test"],
    defaultBehavior: "Manual Codex TOML client diagnostic for the current machine; it must not run in generic lightweight validation because Codex config is local user state."
  },
  {
    script: "check:agent-session",
    role: "manual-agent-client-diagnostic",
    resourceClass: "low",
    coveredBy: ["check:agent-session-self-test"],
    defaultBehavior: "Manual agent session diagnostic for the current machine; it reports config readiness, runtime process evidence, an explicit current-session tool-list inspection boundary, and optional caller-supplied client tool-list verification."
  }
];

const resourcePolicy = {
  defaultAllowedResourceClass: "low",
  allowedResourceClass,
  mediumRequiresSelfState: true,
  selfStateMaxAgeSeconds: 600,
  highRequiresRisk: "ok",
  dangerBlocksNonLow: true,
  serialExecution: true
};
const requiredTrackBehaviorMarkers = [
  {
    trackId: "p0-delivery-stability",
    markers: ["lightweight checks", "classify every package script", "serial heavy validation"]
  },
  {
    trackId: "p1-mcp-protocol-contract",
    markers: ["structuredContent", "outputSchema", "annotations", "error codes"]
  },
  {
    trackId: "p1-agent-integration-readiness",
    markers: ["capabilities.list", "provider.health", "evidenceLevel", "maxOutputTokens", "recoverySummary", "dry-run plan gates", "idempotency replay"]
  },
  {
    trackId: "p2-install-diagnostics",
    markers: ["server-entry detection", "configStatus", "issues, warnings, nextActions", "nextActions", "strict-mode", "Codex TOML", "agent session runtime process", "bounded process previews", "sessionReadinessStatus", "duplicate runtime process", "currentSessionToolListInspected=false", "caller-supplied client tool-list evidence", "required client surface tools", "missing client surface tools", "namespace observed evidence", "Node/PowerShell"]
  },
  {
    trackId: "p3-provider-host-stability",
    markers: ["provider.health", "Windows Host status", "DOM", "Maa", "captureReliable/fallbackRequired", "smoke entrypoints"]
  },
  {
    trackId: "p4-workflow-recovery",
    markers: ["plan identity", "replay", "audit", "recovery patch", "summary evidence", "inner recovery"]
  },
  {
    trackId: "p0-workspace-boundary",
    markers: ["filtered-pnpm-exec", "pnpm-dir", "root/workspace/package"]
  },
  {
    trackId: "p5-publication-boundary",
    markers: ["approved bin commands", "types entrypoint consistency", "entrypoint source mappings"]
  }
];

function addIssue(code, message, details = {}) {
  issues.push({ code, message, ...details });
}

function readOption(name) {
  const index = argv.indexOf(name);
  if (index !== -1) {
    return argv[index + 1] ?? null;
  }
  const prefix = `${name}=`;
  const inline = argv.find((item) => item.startsWith(prefix));
  return inline ? inline.slice(prefix.length) : null;
}

function resolveAgainstDefault(path) {
  return isAbsolute(path) ? path : join(defaultRoot, path);
}

function resolveInputPath(path) {
  return isAbsolute(path) ? path : join(root, path);
}

function unique(values) {
  return [...new Set(values)];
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

function preview(text) {
  const normalized = String(text ?? "").replace(/\s+/g, " ").trim();
  return normalized.length > 240 ? `${normalized.slice(0, 240)}...` : normalized;
}

function commandHasSequence(command, sequence) {
  return String(command ?? "").replace(/\s+/g, " ").includes(sequence);
}

function sleepMs(milliseconds) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, milliseconds);
}

function parseTimestampMs(value) {
  if (typeof value !== "string" || value.length === 0) {
    return null;
  }
  const milliseconds = Date.parse(value);
  return Number.isFinite(milliseconds) ? milliseconds : null;
}

function parseJsonFileWithRetry(path, attempts = 3, retryDelayMs = 25) {
  let lastError = null;
  for (let attempt = 1; attempt <= attempts; attempt += 1) {
    try {
      return {
        ok: true,
        attempts: attempt,
        value: JSON.parse(readFileSync(path, "utf8").replace(/^\uFEFF/, ""))
      };
    } catch (error) {
      lastError = error;
      if (attempt < attempts) {
        sleepMs(retryDelayMs);
      }
    }
  }
  return {
    ok: false,
    attempts,
    error: lastError
  };
}

function defaultSelfStatePath() {
  const localAppData = process.env.LOCALAPPDATA;
  return localAppData
    ? join(localAppData, "Codex", "process-registry", "state", "codex-self-state.json")
    : null;
}

function readResourceState(path) {
  const unavailable = {
    available: false,
    source: path,
    risk: "unknown",
    freePhysicalGB: null,
    usedPercent: null,
    requiredBehavior: []
  };
  if (!path || !existsSync(path)) {
    return unavailable;
  }
  const parsed = parseJsonFileWithRetry(path);
  if (!parsed.ok) {
    return {
      ...unavailable,
      readAttempts: parsed.attempts,
      readError: parsed.error instanceof Error ? parsed.error.message : String(parsed.error)
    };
  }
  const state = parsed.value;
  const generatedAt = typeof state.generatedAt === "string" ? state.generatedAt : null;
  const generatedAtMs = parseTimestampMs(generatedAt);
  const ageSeconds = generatedAtMs === null
    ? null
    : Math.max(0, Math.ceil((Date.now() - generatedAtMs) / 1000));
  return {
    available: true,
    source: path,
    readAttempts: parsed.attempts,
    generatedAt,
    generatedAtValid: generatedAtMs !== null,
    ageSeconds,
    fresh: ageSeconds !== null && ageSeconds <= resourcePolicy.selfStateMaxAgeSeconds,
    mode: typeof state.mode === "string" ? state.mode : null,
    risk: typeof state.memory?.risk === "string" ? state.memory.risk : "unknown",
    freePhysicalGB: typeof state.memory?.freePhysicalGB === "number" ? state.memory.freePhysicalGB : null,
    usedPercent: typeof state.memory?.usedPercent === "number" ? state.memory.usedPercent : null,
    registeredRunning: typeof state.registered?.running === "number" ? state.registered.running : null,
    unattributedCodexRelated: typeof state.codexRelated?.unattributed === "number" ? state.codexRelated.unattributed : null,
    requiredBehavior: Array.isArray(state.requiredBehavior)
      ? state.requiredBehavior.filter((item) => typeof item === "string")
      : []
  };
}

function runPackageScript(command) {
  if (command === "check:validation-matrix") {
    return {
      command,
      skipped: true,
      status: 0,
      reason: "self-check already completed before phase execution"
    };
  }
  const script = scripts[command];
  const result = process.platform === "win32"
    ? spawnSync("cmd.exe", ["/d", "/s", "/c", script], {
      cwd: root,
      encoding: "utf8",
      windowsHide: true
    })
    : spawnSync("sh", ["-c", script], {
      cwd: root,
      encoding: "utf8",
      windowsHide: true
    });
  const stdout = result.stdout ?? "";
  const stderr = result.stderr ?? "";
  const noProjectsMatched = `${stdout}\n${stderr}`.includes("No projects matched the filters");
  const status = noProjectsMatched ? 1 : (result.status ?? 1);
  return {
    command,
    script,
    skipped: false,
    status,
    stdoutPreview: preview(stdout),
    stderrPreview: preview(stderr),
    stdoutBytes: Buffer.byteLength(stdout, "utf8"),
    stderrBytes: Buffer.byteLength(stderr, "utf8"),
    error: noProjectsMatched
      ? "workspace_filter_matched_no_projects"
      : (result.error ? String(result.error.message ?? result.error) : null)
  };
}

const matrixCommands = unique([
  ...tracks.flatMap((track) => track.acceptance),
  ...aggregateValidationEntrypoints.map((entrypoint) => entrypoint.script),
  ...validationPhases.map((phase) => phase.script),
  ...validationPhases.flatMap((phase) => phase.commands)
]).sort();
const phaseReachableCommands = unique([
  ...validationPhases.map((phase) => phase.script),
  ...validationPhases.flatMap((phase) => phase.commands)
]).sort();
const validationEntrypointCommands = unique([
  ...phaseReachableCommands,
  ...aggregateValidationEntrypoints.map((entrypoint) => entrypoint.script)
]).sort();
const acceptanceCommands = unique(tracks.flatMap((track) => track.acceptance)).sort();
const packageScriptNames = Object.keys(scripts).sort();
const supportingPackageScriptMap = new Map(supportingPackageScripts.map((entry) => [entry.script, entry]));
const duplicateSupportingPackageScripts = duplicateValues(supportingPackageScripts.map((entry) => entry.script));
const validationResourceClassByCommand = new Map();
for (const phase of validationPhases) {
  validationResourceClassByCommand.set(phase.script, phase.resourceClass);
  for (const command of phase.commands) {
    validationResourceClassByCommand.set(command, phase.resourceClass);
  }
}
for (const entrypoint of aggregateValidationEntrypoints) {
  validationResourceClassByCommand.set(entrypoint.script, entrypoint.resourceClass);
}
const classifiedPackageScriptNames = unique([
  ...matrixCommands,
  ...supportingPackageScripts.map((entry) => entry.script)
]).sort();
const unclassifiedPackageScripts = packageScriptNames.filter((scriptName) => !classifiedPackageScriptNames.includes(scriptName));
const supportingPackageScriptReachableCoverage = new Map(supportingPackageScripts.map((entry) => [
  entry.script,
  entry.coveredBy.filter((command) => validationEntrypointCommands.includes(command))
]));
const supportingPackageScriptCoverageResourceClass = new Map(supportingPackageScripts.map((entry) => {
  const reachableCoveredBy = supportingPackageScriptReachableCoverage.get(entry.script) ?? [];
  const resourceClass = reachableCoveredBy
    .map((command) => validationResourceClassByCommand.get(command) ?? "low")
    .sort((left, right) => resourceClassRanks[right] - resourceClassRanks[left])[0] ?? null;
  return [entry.script, resourceClass];
}));
const packageScriptClassifications = packageScriptNames.map((scriptName) => {
  const supporting = supportingPackageScriptMap.get(scriptName);
  if (supporting) {
    const reachableCoverageResourceClass = supportingPackageScriptCoverageResourceClass.get(scriptName) ?? null;
    return {
      script: scriptName,
      classification: supporting.role,
      resourceClass: supporting.resourceClass,
      coveredBy: supporting.coveredBy,
      reachableCoveredBy: supportingPackageScriptReachableCoverage.get(scriptName) ?? [],
      reachableCoverageResourceClass,
      defaultBehavior: supporting.defaultBehavior
    };
  }
  if (matrixCommands.includes(scriptName)) {
    return {
      script: scriptName,
      classification: "validation-matrix",
      resourceClass: validationResourceClassByCommand.get(scriptName) ?? "low",
      coveredBy: validationEntrypointCommands.includes(scriptName) ? [scriptName] : validationPhases
        .filter((phase) => phase.commands.includes(scriptName))
        .map((phase) => phase.script),
      defaultBehavior: "Declared by the validation matrix as an acceptance command, phase command, phase entrypoint, or aggregate entrypoint."
    };
  }
  return {
    script: scriptName,
    classification: "unclassified",
    resourceClass: null,
    coveredBy: [],
    defaultBehavior: "Unclassified package scripts fail validation-matrix until assigned a validation or supporting role."
  };
});

const expectedScriptFiles = [
  "scripts/agent-readiness-check.mjs",
  "scripts/agent-readiness-check-self-test.mjs",
  "scripts/agent-session-diagnostics.mjs",
  "scripts/agent-session-diagnostics-self-test.mjs",
  "scripts/check-client-config.mjs",
  "scripts/check-client-config-parity-self-test.mjs",
  "scripts/contract-output-shape.mjs",
  "scripts/install-diagnostics-contract-check.mjs",
  "scripts/install-diagnostics-contract-check-self-test.mjs",
  "scripts/provider-host-contract-check-self-test.mjs",
  "scripts/provider-host-contract-check.mjs",
  "scripts/publication-check.mjs",
  "scripts/publication-check-self-test.mjs",
  "scripts/readme-command-check-self-test.mjs",
  "scripts/readme-command-check.mjs",
  "scripts/script-reference-check-self-test.mjs",
  "scripts/script-reference-check.mjs",
  "scripts/smoke-contract-check-self-test.mjs",
  "scripts/smoke-contract-check.mjs",
  "scripts/validation-matrix-self-test.mjs",
  "scripts/validation-matrix.mjs",
  "scripts/workflow-recovery-contract-check-self-test.mjs",
  "scripts/workflow-recovery-contract-check.mjs",
  "scripts/workspace-check-self-test.mjs",
  "scripts/workspace-check.mjs",
  "scripts/install-rollback-smoke.mjs",
  "scripts/smoke.mjs"
];
const expectedScriptFileSet = new Set(expectedScriptFiles);
const packageCheckScriptFileReferences = Object.entries(scripts)
  .filter(([scriptName, command]) => scriptName.startsWith("check:") && typeof command === "string")
  .flatMap(([scriptName, command]) => extractNodeScriptFileReferences(command)
    .map((path) => ({ scriptName, path })));
const untrackedCheckScriptFileReferences = packageCheckScriptFileReferences
  .filter((reference) => !expectedScriptFileSet.has(reference.path));

const validationSummary = {
  trackCount: tracks.length,
  phaseCount: validationPhases.length,
  aggregateEntrypointCount: aggregateValidationEntrypoints.length,
  acceptanceCommandCount: acceptanceCommands.length,
  phaseReachableCommandCount: phaseReachableCommands.length,
  matrixCommandCount: matrixCommands.length,
  packageScriptCount: packageScriptNames.length,
  classifiedPackageScriptCount: packageScriptClassifications.filter((entry) => entry.classification !== "unclassified").length,
  supportingPackageScriptCount: supportingPackageScripts.length,
  supportingPackageScriptReachableCoverageCount: supportingPackageScripts
    .filter((entry) => (supportingPackageScriptReachableCoverage.get(entry.script) ?? []).length > 0)
    .length,
  supportingPackageScriptSufficientCoverageCount: supportingPackageScripts
    .filter((entry) => {
      const coverageResourceClass = supportingPackageScriptCoverageResourceClass.get(entry.script);
      return Boolean(coverageResourceClass) && resourceClassRanks[coverageResourceClass] >= resourceClassRanks[entry.resourceClass];
    })
    .length,
  unclassifiedPackageScriptCount: unclassifiedPackageScripts.length,
  resourceClassCounts: countValues(validationPhases.map((phase) => phase.resourceClass), Object.keys(resourceClassRanks)),
  serialPhaseOrder: validationPhases.map((phase) => phase.id),
  aggregateEntrypoints: aggregateValidationEntrypoints.map((entrypoint) => ({
    id: entrypoint.id,
    script: entrypoint.script,
    resourceClass: entrypoint.resourceClass,
    mode: entrypoint.mode,
    phaseCount: entrypoint.phases.length
  }))
};
const duplicateTrackIds = duplicateValues(tracks.map((track) => track.id));
const duplicatePhaseIds = duplicateValues(validationPhases.map((phase) => phase.id));
const duplicatePhaseScripts = duplicateValues(validationPhases.map((phase) => phase.script));
const duplicatePhaseCommands = validationPhases
  .map((phase) => ({ phase: phase.id, commands: duplicateValues(phase.commands) }))
  .filter((entry) => entry.commands.length > 0);

if (describeOnly) {
  console.log(JSON.stringify({
    ok: true,
    projectRoot: root,
    packageJsonPath,
    longTermGoal,
    summary: validationSummary,
    tracks,
    validationPhases,
    aggregateValidationEntrypoints,
    phaseReachableCommands,
    validationEntrypointCommands,
    matrixCommands,
    supportingPackageScripts,
    packageScriptClassifications,
    unclassifiedPackageScripts,
    expectedScriptFiles,
    packageCheckScriptFileReferences,
    untrackedCheckScriptFileReferences,
    duplicateTrackIds,
    duplicatePhaseIds,
    duplicatePhaseScripts,
    duplicatePhaseCommands,
    duplicateSupportingPackageScripts,
    resourcePolicy,
    issueCount: 0,
    issues: []
  }));
  process.exit(0);
}

if (duplicateTrackIds.length > 0) {
  addIssue("duplicate_track_id", "Validation matrix track ids must be unique.", { ids: duplicateTrackIds });
}

if (duplicatePhaseIds.length > 0) {
  addIssue("duplicate_phase_id", "Validation matrix phase ids must be unique.", { ids: duplicatePhaseIds });
}

if (duplicatePhaseScripts.length > 0) {
  addIssue("duplicate_phase_script", "Validation matrix phase scripts must be unique.", { scripts: duplicatePhaseScripts });
}

for (const entry of duplicatePhaseCommands) {
  addIssue("duplicate_phase_command", "Validation matrix phase commands must be unique within each phase.", entry);
}

if (duplicateSupportingPackageScripts.length > 0) {
  addIssue("duplicate_supporting_package_script", "Supporting package script classifications must be unique.", {
    scripts: duplicateSupportingPackageScripts
  });
}

for (const command of matrixCommands) {
  if (typeof scripts[command] !== "string" || scripts[command].length === 0) {
    addIssue("missing_package_script", "Validation matrix references a missing package script.", { command });
  }
}

for (const entry of supportingPackageScripts) {
  if (typeof entry.role !== "string" || entry.role.length === 0) {
    addIssue("supporting_package_script_role_missing", "Supporting package script classifications must declare a role.", {
      script: entry.script
    });
  }
  if (!(entry.resourceClass in resourceClassRanks)) {
    addIssue("supporting_package_script_resource_class_invalid", "Supporting package script classifications must declare a valid resource class.", {
      script: entry.script,
      role: entry.role,
      resourceClass: entry.resourceClass
    });
  }
  if (!Array.isArray(entry.coveredBy) || entry.coveredBy.length === 0) {
    addIssue("supporting_package_script_coverage_missing", "Supporting package script classifications must declare coverage commands.", {
      script: entry.script,
      role: entry.role
    });
    continue;
  }
  if (typeof entry.defaultBehavior !== "string" || entry.defaultBehavior.length === 0) {
    addIssue("supporting_package_script_behavior_missing", "Supporting package script classifications must describe default behavior.", {
      script: entry.script,
      role: entry.role
    });
  }
  if (typeof scripts[entry.script] !== "string" || scripts[entry.script].length === 0) {
    addIssue("missing_supporting_package_script", "Supporting package script classification references a missing package script.", {
      script: entry.script,
      role: entry.role
    });
  }
  for (const coveredBy of entry.coveredBy) {
    if (typeof scripts[coveredBy] !== "string" || scripts[coveredBy].length === 0) {
      addIssue("supporting_package_script_coverage_missing", "Supporting package script coverage must reference an existing package script.", {
        script: entry.script,
        role: entry.role,
        coveredBy
      });
    }
  }
  const reachableCoveredBy = supportingPackageScriptReachableCoverage.get(entry.script) ?? [];
  if (reachableCoveredBy.length === 0) {
    addIssue("supporting_package_script_coverage_unreachable", "Supporting package scripts must have at least one coveredBy command reachable through the validation matrix.", {
      script: entry.script,
      role: entry.role,
      coveredBy: entry.coveredBy,
      validationEntrypointCommands
    });
  }
  const reachableCoverageResourceClass = supportingPackageScriptCoverageResourceClass.get(entry.script);
  if (
    reachableCoverageResourceClass
    && resourceClassRanks[reachableCoverageResourceClass] < resourceClassRanks[entry.resourceClass]
  ) {
    addIssue("supporting_package_script_coverage_resource_class_insufficient", "Supporting package script reachable coverage must be at least as strong as the script resource class.", {
      script: entry.script,
      role: entry.role,
      resourceClass: entry.resourceClass,
      reachableCoverageResourceClass,
      reachableCoveredBy
    });
  }
}

if (unclassifiedPackageScripts.length > 0) {
  addIssue("unclassified_package_script", "Every package script must be declared as a validation matrix command or supporting manual entrypoint.", {
    scripts: unclassifiedPackageScripts
  });
}

for (const track of tracks) {
  const unreachableAcceptance = track.acceptance.filter((command) => !validationEntrypointCommands.includes(command));
  if (unreachableAcceptance.length > 0) {
    addIssue("acceptance_command_unreachable", "Track acceptance commands must be reachable through a validation phase or aggregate entrypoint.", {
      track: track.id,
      commands: unreachableAcceptance,
      validationEntrypointCommands
    });
  }
}

for (const requirement of requiredTrackBehaviorMarkers) {
  const track = tracks.find((item) => item.id === requirement.trackId);
  if (!track) {
    addIssue("required_track_missing", "Validation matrix is missing a required long-term track.", {
      track: requirement.trackId
    });
    continue;
  }
  const missingMarkers = requirement.markers.filter((marker) => !track.defaultBehavior.includes(marker));
  if (missingMarkers.length > 0) {
    addIssue("track_default_behavior_marker_missing", "Validation matrix track default behavior is missing required long-term contract markers.", {
      track: requirement.trackId,
      markers: missingMarkers
    });
  }
}

for (const phase of validationPhases) {
  const command = scripts[phase.script];
  if (typeof command !== "string" || command.length === 0) {
    continue;
  }
  const requiredSequences = [
    "scripts/validation-matrix.mjs",
    `--phase ${phase.id}`,
    "--run"
  ];
  if (resourceClassRanks[phase.resourceClass] > resourceClassRanks.low) {
    requiredSequences.push(`--allow-resource ${phase.resourceClass}`);
  }
  const missingSequences = requiredSequences.filter((sequence) => !commandHasSequence(command, sequence));
  if (missingSequences.length > 0) {
    addIssue("phase_script_mismatch", "Validation phase package script must run its declared matrix phase.", {
      scriptName: phase.script,
      phase: phase.id,
      resourceClass: phase.resourceClass,
      command,
      missingSequences
    });
  }
}

for (const entrypoint of aggregateValidationEntrypoints) {
  const command = scripts[entrypoint.script];
  if (typeof command !== "string" || command.length === 0) {
    continue;
  }
  const requiredSequences = [
    "scripts/validation-matrix.mjs",
    "--run-all",
    `--allow-resource ${entrypoint.resourceClass}`
  ];
  const missingSequences = requiredSequences.filter((sequence) => !commandHasSequence(command, sequence));
  if (missingSequences.length > 0) {
    addIssue("aggregate_script_mismatch", "Aggregate validation package script must run the declared matrix mode.", {
      scriptName: entrypoint.script,
      mode: entrypoint.mode,
      resourceClass: entrypoint.resourceClass,
      command,
      missingSequences
    });
  }
}

const missingScriptFiles = expectedScriptFiles.filter((path) => !existsSync(join(root, path)));
if (missingScriptFiles.length > 0) {
  addIssue("missing_script_file", "Required validation script files are missing.", { paths: missingScriptFiles });
}

if (untrackedCheckScriptFileReferences.length > 0) {
  addIssue(
    "untracked_check_script_file",
    "Package check scripts that run repository validation files must be listed in expectedScriptFiles.",
    { references: untrackedCheckScriptFileReferences }
  );
}

const selectedPhase = selectedPhaseId
  ? validationPhases.find((phase) => phase.id === selectedPhaseId)
  : null;
if (runAllPhases && (runSelectedPhase || selectedPhaseId)) {
  addIssue("run_mode_conflict", "--run-all must not be combined with --run or --phase.", {
    selectedPhaseId,
    runSelectedPhase
  });
}
if (selectedPhaseId && !selectedPhase) {
  addIssue("unknown_phase", "Requested validation phase does not exist.", {
    phase: selectedPhaseId,
    availablePhases: validationPhases.map((phase) => phase.id)
  });
}

if (!(allowedResourceClass in resourceClassRanks)) {
  addIssue("invalid_allowed_resource_class", "Allowed resource class must be low, medium, or high.", {
    allowedResourceClass
  });
}

const resourceState = readResourceState(selfStatePath);
const phasesToRun = runAllPhases
  ? validationPhases
  : (runSelectedPhase && selectedPhase ? [selectedPhase] : []);

for (const phase of phasesToRun) {
  if (
    allowedResourceClass in resourceClassRanks
    && resourceClassRanks[phase.resourceClass] > resourceClassRanks[allowedResourceClass]
  ) {
    addIssue("resource_class_not_allowed", "Requested validation phase requires a higher resource allowance.", {
      phase: phase.id,
      resourceClass: phase.resourceClass,
      allowedResourceClass,
      nextAction: `Re-run with --allow-resource ${phase.resourceClass} after resource preflight allows this phase.`
    });
  }

  if (
    resourceClassRanks[phase.resourceClass] > resourceClassRanks.low
    && !resourceState.available
  ) {
    addIssue("resource_state_missing", "Medium and high resource phases require current Codex self-state evidence.", {
      phase: phase.id,
      resourceClass: phase.resourceClass,
      selfStatePath,
      readAttempts: resourceState.readAttempts ?? null,
      readError: resourceState.readError ?? null,
      nextAction: "Run Codex preflight, then retry the phase."
    });
  }

  if (
    resourceClassRanks[phase.resourceClass] > resourceClassRanks.low
    && resourceState.available
    && !resourceState.fresh
  ) {
    addIssue("resource_state_stale", "Medium and high resource phases require fresh Codex self-state evidence.", {
      phase: phase.id,
      resourceClass: phase.resourceClass,
      selfStatePath,
      generatedAt: resourceState.generatedAt ?? null,
      ageSeconds: resourceState.ageSeconds ?? null,
      maxAgeSeconds: resourcePolicy.selfStateMaxAgeSeconds,
      nextAction: "Run Codex preflight immediately before retrying the phase."
    });
  }

  if (
    resourceState.risk === "danger"
    && resourceClassRanks[phase.resourceClass] > resourceClassRanks.low
  ) {
    addIssue("resource_risk_blocks_phase", "Current memory risk blocks this validation phase.", {
      phase: phase.id,
      resourceClass: phase.resourceClass,
      risk: resourceState.risk,
      freePhysicalGB: resourceState.freePhysicalGB,
      nextAction: "Clean expired registered Codex-owned processes or wait for memory headroom before retrying."
    });
  }

  if (
    phase.resourceClass === "high"
    && resourceState.available
    && resourceState.risk !== "ok"
  ) {
    addIssue("resource_risk_blocks_phase", "High resource validation requires current memory risk to be ok.", {
      phase: phase.id,
      resourceClass: phase.resourceClass,
      risk: resourceState.risk,
      freePhysicalGB: resourceState.freePhysicalGB,
      nextAction: "Re-run host/provider validation only after resource preflight reports risk=ok."
    });
  }
}

const runResults = [];
if (phasesToRun.length > 0 && issues.length === 0) {
  for (const phase of phasesToRun) {
    for (const command of phase.commands) {
      const runResult = { phase: phase.id, ...runPackageScript(command) };
      runResults.push(runResult);
      if (runResult.status !== 0) {
        addIssue("phase_command_failed", "Validation phase command failed.", {
          phase: phase.id,
          command,
          status: runResult.status,
          stdoutPreview: runResult.stdoutPreview ?? "",
          stderrPreview: runResult.stderrPreview ?? "",
          error: runResult.error ?? null
        });
        break;
      }
    }
    if (issues.length > 0) {
      break;
    }
  }
}

const result = {
  ok: issues.length === 0,
  projectRoot: root,
  packageJsonPath,
  longTermGoal,
  summary: validationSummary,
  tracks,
  validationPhases,
  aggregateValidationEntrypoints,
  phaseReachableCommands,
  validationEntrypointCommands,
  matrixCommands,
  supportingPackageScripts,
  packageScriptClassifications,
  unclassifiedPackageScripts,
  expectedScriptFiles,
  packageCheckScriptFileReferences,
  untrackedCheckScriptFileReferences,
  duplicateTrackIds,
  duplicatePhaseIds,
  duplicatePhaseScripts,
  duplicatePhaseCommands,
  duplicateSupportingPackageScripts,
  resourcePolicy,
  resourceState,
  selectedPhase: selectedPhase ?? null,
  selectedPhases: phasesToRun.map((phase) => phase.id),
  run: phasesToRun.length > 0,
  runAll: runAllPhases,
  allowedResourceClass,
  runResults,
  issueCount: issues.length,
  issues
};

console.log(JSON.stringify(result));

if (!result.ok) {
  process.exit(1);
}
