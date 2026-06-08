import { existsSync, readFileSync } from "node:fs";
import { isAbsolute, join, resolve } from "node:path";

const defaultRoot = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const argv = process.argv.slice(2);
const root = resolveInputPath(readOption("--root") ?? defaultRoot);
const issues = [];

const requiredFiles = [
  {
    path: "packages/core/src/provider-diagnostics.ts",
    markers: [
      {
        id: "provider-health-direct-targets",
        text: "DIRECT_PROVIDER_HEALTH_TARGETS",
        requirement: "provider.health must keep direct provider filters stable"
      },
      {
        id: "provider-health-base-statuses",
        text: "createProviderHealthBaseStatuses",
        requirement: "provider.health must compose base core, host, Maa, and DOM statuses"
      },
      {
        id: "provider-action-hints",
        text: "createProviderActionHint",
        requirement: "provider.health must expose machine-readable action hints for unavailable providers"
      },
      {
        id: "windows-host-action-hint",
        text: 'action: "build-host-probe"',
        requirement: "windows-host health issues must include a build-host-probe action hint"
      },
      {
        id: "dom-action-hint",
        text: 'action: "configure-endpoint"',
        requirement: "DOM health issues must include endpoint configuration guidance"
      },
      {
        id: "maa-action-hint",
        text: 'action: "enable-provider-or-mock"',
        requirement: "Maa health issues must include provider or mock enablement guidance"
      },
      {
        id: "provider-health-targets",
        text: "providerHealthTargets(provider",
        requirement: "provider failures must map to provider.health filter inputs"
      },
      {
        id: "provider-health-recovery-hint",
        text: 'nextDiagnosticTool: "provider.health"',
        requirement: "provider failures must expose provider.health as the next diagnostic tool"
      }
    ]
  },
  {
    path: "packages/core/src/windows-host-status.ts",
    markers: [
      {
        id: "windows-host-status-enum",
        text: "WINDOWS_HOST_STATUSES",
        requirement: "Windows Host status values must stay bounded"
      },
      {
        id: "windows-host-transport-error-map",
        text: "windowsHostStatusFromTransportError",
        requirement: "Windows Host transport errors must map to stable status values"
      },
      {
        id: "windows-host-status-evidence",
        text: "windowsHostStatusEvidence",
        requirement: "Windows Host calls must expose compact status evidence"
      },
      {
        id: "windows-host-error-evidence",
        text: "windowsHostErrorEvidence",
        requirement: "Windows Host failures must preserve status evidence"
      },
      {
        id: "windows-host-provider-status",
        text: "createWindowsHostProviderStatus",
        requirement: "provider.health must include Windows Host provider status"
      },
      {
        id: "windows-host-named-pipe-default",
        text: 'WINDOWS_CONTROL_MCP_HOST_TRANSPORT ?? "named-pipe"',
        requirement: "Windows Host provider evidence must retain named-pipe as the default transport"
      }
    ]
  },
  {
    path: "packages/core/src/runtime.ts",
    markers: [
      {
        id: "runtime-provider-health-tool",
        text: "private async providerHealth",
        requirement: "runtime must keep provider.health as a first-class tool implementation"
      },
      {
        id: "runtime-provider-health-base-statuses",
        text: "createProviderHealthBaseStatuses({",
        requirement: "provider.health must assemble all provider statuses"
      },
      {
        id: "runtime-provider-action-hints",
        text: "attachProviderActionHints(baseStatuses, this.env)",
        requirement: "provider.health must attach action hints before summarizing"
      },
      {
        id: "runtime-provider-summary",
        text: "summarizeProviderHealth(statuses, requestedProviders)",
        requirement: "provider.health must return bounded counts and provider issue summaries"
      },
      {
        id: "runtime-provider-recovery-hint",
        text: "providerHealthRecoveryHint(result.provider, failedStepTool",
        requirement: "automation failures must route provider_unavailable recovery toward provider.health"
      },
      {
        id: "runtime-capture-router",
        text: 'provider: "capture-router"',
        requirement: "screenshot failures must identify capture-router fallback state"
      },
      {
        id: "runtime-capture-reliable-false",
        text: "captureReliable: false,",
        requirement: "unreliable capture paths must not claim captureReliable=true"
      },
      {
        id: "runtime-fallback-required",
        text: "fallbackRequired: true",
        requirement: "unreliable capture paths must mark fallbackRequired"
      },
      {
        id: "runtime-capture-best-provider",
        text: "private async captureWithBestProvider",
        requirement: "screenshot capture must continue routing through the provider selection boundary"
      },
      {
        id: "runtime-maa-provider-status",
        text: "private async maaProviderStatus",
        requirement: "provider.health must preserve Maa provider status evidence"
      }
    ]
  },
  {
    path: "packages/core/test/catalog.test.ts",
    markers: [
      {
        id: "test-provider-summary",
        text: 'test("summary evidence level exposes compact provider health issue counts"',
        requirement: "core tests must cover compact provider.health summary counts"
      },
      {
        id: "test-provider-diagnostics-summary",
        text: 'test("provider diagnostics summarize provider.health data and warnings"',
        requirement: "core tests must cover provider health summaries and warnings"
      },
      {
        id: "test-provider-health-targets",
        text: 'test("provider diagnostics map failures to provider.health inputs"',
        requirement: "core tests must cover provider failure to diagnostic input mapping"
      },
      {
        id: "test-provider-retry-class",
        text: 'automationFailureRetryClass("inspect-step-results", "provider_unavailable")',
        requirement: "core tests must keep provider_unavailable retry class mapped to provider-health"
      },
      {
        id: "test-uia-capture-reliability",
        text: 'test("UIA targets without a window scope do not claim reliable capture evidence"',
        requirement: "core tests must cover UIA capture reliability boundaries"
      },
      {
        id: "test-automation-provider-health-hints",
        text: 'test("automation.step exposes provider-health retry hints for provider failures"',
        requirement: "core tests must cover automation recovery provider diagnostic hints"
      },
      {
        id: "test-windows-host-action-failure",
        text: "windowsHostActionFailure",
        requirement: "core tests must cover Windows Host action failure status evidence"
      }
    ]
  },
  {
    path: "packages/mcp/test/catalog.test.ts",
    markers: [
      {
        id: "mcp-provider-diagnostic-hints",
        text: 'test("mcp summary evidence level exposes scalar provider diagnostic input hints"',
        requirement: "MCP adapter tests must cover provider diagnostic hints in summary evidence"
      },
      {
        id: "mcp-provider-health-next-tool",
        text: 'nextDiagnosticTool, "provider.health"',
        requirement: "MCP summary evidence must retain provider.health as the diagnostic next tool"
      },
      {
        id: "mcp-summary-capture-reliable",
        text: "summaryAction.captureReliable, false",
        requirement: "MCP summary action evidence must preserve captureReliable=false"
      }
    ]
  },
  {
    path: "scripts/host-exec-probe-smoke.mjs",
    markers: [
      {
        id: "host-exec-health",
        text: "host-health-ok",
        requirement: "host exec-probe smoke must cover Windows Host health"
      },
      {
        id: "host-exec-screenshot",
        text: "host-screenshot-ok",
        requirement: "host exec-probe smoke must cover screenshot capture"
      },
      {
        id: "host-exec-fallback-required",
        text: "fallbackRequired, true",
        requirement: "host exec-probe smoke must verify unreliable screenshot fallback evidence"
      }
    ]
  },
  {
    path: "scripts/host-named-pipe-smoke.mjs",
    markers: [
      {
        id: "host-named-pipe-server",
        text: "serve-named-pipe",
        requirement: "named-pipe smoke must start the Windows Host named-pipe server"
      },
      {
        id: "host-named-pipe-ok",
        text: "host-named-pipe-smoke-ok",
        requirement: "named-pipe smoke must keep an explicit success marker"
      }
    ]
  },
  {
    path: "scripts/desktop-diagnostics-smoke.mjs",
    markers: [
      {
        id: "desktop-provider-hint",
        text: "desktop-diagnostics-provider-hint-ok",
        requirement: "desktop diagnostics smoke must cover provider.health action hints"
      },
      {
        id: "desktop-provider-health",
        text: "desktop-diagnostics-provider-health-ok",
        requirement: "desktop diagnostics smoke must cover available Windows Host provider health"
      },
      {
        id: "desktop-windows-host-evidence",
        text: "assertWindowsHostEvidence",
        requirement: "desktop diagnostics smoke must validate Windows Host status evidence"
      }
    ]
  },
  {
    path: "scripts/uia-action-smoke.mjs",
    markers: [
      {
        id: "uia-window-ready",
        text: "uia-smoke-window-ready",
        requirement: "UIA smoke must create a live test window"
      },
      {
        id: "uia-action-click",
        text: "action.click",
        requirement: "UIA smoke must exercise low-impact action routing"
      }
    ]
  },
  {
    path: "scripts/minimized-window-smoke.mjs",
    markers: [
      {
        id: "minimized-capture-policy",
        text: "minimized-capture-policy-ok",
        requirement: "minimized-window smoke must validate captureReliable=false and fallbackRequired=true"
      },
      {
        id: "minimized-focus-preflight",
        text: "minimized-window-focus-preflight-ok",
        requirement: "minimized-window smoke must block focus before restore"
      },
      {
        id: "minimized-restore",
        text: "minimized-window-restore-ok",
        requirement: "minimized-window smoke must validate restore behavior"
      }
    ]
  },
  {
    path: "scripts/dom-provider-smoke.mjs",
    markers: [
      {
        id: "dom-health",
        text: "dom-health-ok",
        requirement: "DOM smoke must cover provider.health availability"
      },
      {
        id: "dom-capture",
        text: "dom-capture-ok",
        requirement: "DOM smoke must cover reliable CDP screenshot capture"
      },
      {
        id: "dom-ambiguous-validation",
        text: "validation_failed",
        requirement: "DOM smoke must cover ambiguous page validation failure"
      }
    ]
  },
  {
    path: "scripts/maa-provider-smoke.mjs",
    markers: [
      {
        id: "maa-health",
        text: "maa-health-ok",
        requirement: "Maa smoke must cover provider.health availability"
      },
      {
        id: "maa-risk-block",
        text: "maa-pipeline-risk-block-ok",
        requirement: "Maa smoke must cover pipeline risk blocking"
      },
      {
        id: "maa-low-impact-env",
        text: "WINDOWS_CONTROL_MCP_ENABLE_MAA_LOW_IMPACT_ACTION",
        requirement: "Maa smoke must explicitly enable the low-impact action route"
      }
    ]
  },
  {
    path: "scripts/maa-native-health-smoke.mjs",
    markers: [
      {
        id: "maa-native-health",
        text: "maa-native-health-ok",
        requirement: "Maa native health smoke must keep an explicit success marker"
      },
      {
        id: "maa-native-loaded",
        text: "nativeLoaded",
        requirement: "Maa native health smoke must verify native provider loading"
      }
    ]
  },
  {
    path: "scripts/maa-native-win32-smoke.mjs",
    markers: [
      {
        id: "maa-native-capture",
        text: "maa-native-capture-ok",
        requirement: "Maa native Win32 smoke must cover background capture"
      },
      {
        id: "maa-native-click-boundary",
        text: "maa-native-click-permission-boundary-ok",
        requirement: "Maa native Win32 smoke must cover isolated permission-boundary failure"
      },
      {
        id: "maa-native-contained-failure",
        text: "maa-native-capture-contained-failure-ok",
        requirement: "Maa native Win32 smoke must cover contained provider_unavailable failure"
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
    addIssue("provider_host_contract_file_missing", "Required provider/host contract source file is missing.", {
      path: fileRequirement.path
    });
  }
  const markerResults = fileRequirement.markers.map((marker) => {
    const present = text === null ? false : text.includes(marker.text);
    if (!present) {
      addIssue("provider_host_contract_marker_missing", "Provider/host contract marker is missing.", {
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
