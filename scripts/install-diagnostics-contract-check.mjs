import { existsSync, readFileSync } from "node:fs";
import { isAbsolute, join, resolve } from "node:path";

const defaultRoot = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const argv = process.argv.slice(2);
const root = resolveInputPath(readOption("--root") ?? defaultRoot);
const issues = [];

const requiredMarkers = [
  {
    id: "install-apply",
    text: "install-dev.ps1",
    requirement: "install rollback smoke must exercise the local install script"
  },
  {
    id: "rollback-apply",
    text: "uninstall-dev.ps1",
    requirement: "install rollback smoke must exercise rollback through the uninstall script"
  },
  {
    id: "powershell-client-config",
    text: "check-client-config.ps1",
    requirement: "install rollback smoke must validate the PowerShell client-config checker"
  },
  {
    id: "node-client-config",
    text: "check-client-config.mjs",
    requirement: "install rollback smoke must validate the Node client-config checker"
  },
  {
    id: "agent-session-diagnostics",
    text: "agent-session-diagnostics.mjs",
    requirement: "install rollback smoke must validate agent-session diagnostics"
  },
  {
    id: "configured-status",
    text: 'configStatus, "configured"',
    requirement: "install rollback smoke must validate configured-state diagnostics"
  },
  {
    id: "client-target",
    text: "clientTarget",
    requirement: "install rollback smoke must validate client target metadata"
  },
  {
    id: "session-reload-required",
    text: "sessionReloadRequired",
    requirement: "install diagnostics must tell agent clients that config changes require a client session reload"
  },
  {
    id: "codex-toml-target",
    text: "codex-toml",
    requirement: "install diagnostics must distinguish Codex TOML MCP config from mcpServers JSON targets"
  },
  {
    id: "runtime-process-status",
    text: "runtimeProcessStatus",
    requirement: "agent session diagnostics must report runtime process status"
  },
  {
    id: "session-readiness-status",
    text: "sessionReadinessStatus",
    requirement: "agent session diagnostics must report machine-readable readiness status"
  },
  {
    id: "process-preview-limit",
    text: "processPreviewLimit",
    requirement: "agent session diagnostics must report the bounded process preview limit"
  },
  {
    id: "runtime-process-list-truncated",
    text: "runtimeProcessListTruncated",
    requirement: "agent session diagnostics must report whether runtime process previews were truncated"
  },
  {
    id: "launcher-process-list-truncated",
    text: "launcherProcessListTruncated",
    requirement: "agent session diagnostics must report whether launcher process previews were truncated"
  },
  {
    id: "warning-count",
    text: "warningCount",
    requirement: "agent session diagnostics must report non-failing warnings"
  },
  {
    id: "duplicate-runtime-process",
    text: "duplicate_runtime_processes_observed",
    requirement: "agent session diagnostics must warn about duplicate runtime processes"
  },
  {
    id: "current-session-tool-list-boundary",
    text: "currentSessionToolListInspected",
    requirement: "agent session diagnostics must preserve the current-session tool-list inspection boundary"
  },
  {
    id: "client-tool-list-input",
    text: "--client-tool-list-json",
    requirement: "agent session diagnostics must accept caller-supplied client tool-list evidence"
  },
  {
    id: "client-surface-tool-list-observed",
    text: "client-surface-required-tools-observed",
    requirement: "agent session diagnostics must verify required tools when client-surface evidence is supplied"
  },
  {
    id: "client-surface-required-tools",
    text: "currentSessionToolListRequiredTools",
    requirement: "agent session diagnostics must report required client-surface entry tools"
  },
  {
    id: "client-surface-missing-tools",
    text: "currentSessionToolListMissingTools",
    requirement: "agent session diagnostics must report missing required client-surface entry tools"
  },
  {
    id: "client-surface-namespace-observed",
    text: "currentSessionToolListNamespaceObserved",
    requirement: "agent session diagnostics must report whether client-surface evidence included the windows-control-mcp namespace"
  },
  {
    id: "go-command-unresolved",
    text: '"go-command-unresolved"',
    requirement: "install rollback smoke must validate go-command-unresolved diagnostics"
  },
  {
    id: "missing-config",
    text: '"missing-config"',
    requirement: "install rollback smoke must validate missing-config diagnostics"
  },
  {
    id: "missing-entry",
    text: '"missing-entry"',
    requirement: "install rollback smoke must validate missing-entry diagnostics"
  },
  {
    id: "parse-error",
    text: '"parse-error"',
    requirement: "install rollback smoke must validate parse-error diagnostics"
  },
  {
    id: "stale-path",
    text: '"old_client_source_path"',
    requirement: "install rollback smoke must validate stale source-path diagnostics"
  },
  {
    id: "invalid-profile",
    text: '"profile_invalid"',
    requirement: "install rollback smoke must validate invalid automation profile diagnostics"
  },
  {
    id: "invalid-host-transport",
    text: '"host_transport_invalid"',
    requirement: "install rollback smoke must validate invalid host transport diagnostics"
  },
  {
    id: "profile-mismatch",
    text: '"profile_mismatch"',
    requirement: "install rollback smoke must validate expected profile mismatch diagnostics"
  },
  {
    id: "host-transport-mismatch",
    text: '"host_transport_mismatch"',
    requirement: "install rollback smoke must validate expected host transport mismatch diagnostics"
  },
  {
    id: "server-missing",
    text: '"server-missing"',
    requirement: "install rollback smoke must validate server-missing diagnostics"
  },
  {
    id: "server-entry-invalid",
    text: '"server-entry-invalid"',
    requirement: "install rollback smoke must validate server-entry-invalid diagnostics"
  },
  {
    id: "restore-native-launcher",
    text: '"restore-native-launcher"',
    requirement: "install rollback smoke must direct native launcher repair instead of TypeScript rebuild"
  },
  {
    id: "strict-nonzero",
    text: "assert.notEqual(result.code, 0)",
    requirement: "install rollback smoke must validate strict-mode non-zero checker failures"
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

const smokePath = join(root, "scripts", "install-rollback-smoke.mjs");
const text = existsSync(smokePath) ? readFileSync(smokePath, "utf8").replace(/^\uFEFF/, "") : null;

if (text === null) {
  addIssue("install_rollback_smoke_missing", "Install rollback smoke script is missing.", { path: smokePath });
} else {
  for (const marker of requiredMarkers) {
    if (!text.includes(marker.text)) {
      addIssue("install_diagnostics_marker_missing", "Install rollback smoke script is missing required diagnostics coverage.", {
        marker: marker.id,
        requirement: marker.requirement
      });
    }
  }
}

const result = {
  ok: issues.length === 0,
  projectRoot: root,
  smokePath,
  requiredMarkerCount: requiredMarkers.length,
  requiredMarkers: requiredMarkers.map((marker) => ({
    id: marker.id,
    requirement: marker.requirement,
    present: text === null ? false : text.includes(marker.text)
  })),
  issueCount: issues.length,
  issues
};

console.log(JSON.stringify(result));

if (!result.ok) {
  process.exit(1);
}
