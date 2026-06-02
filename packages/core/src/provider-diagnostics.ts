import type { JsonObject, ProviderStatus, RuntimeEnv } from "./types.js";
import { createWindowsHostProviderStatus } from "./windows-host-status.js";

const DIRECT_PROVIDER_HEALTH_TARGETS = new Set(["core", "powershell-probe", "agent", "windows-host", "maa", "dom"]);

export type ProviderHealthSummary = {
  data: JsonObject;
  warnings: string[];
};

export function createProviderHealthBaseStatuses(input: {
  env: RuntimeEnv;
  hostBuilt: boolean;
  hostSupported: boolean;
  maaStatus: ProviderStatus;
  domStatus: ProviderStatus;
  pid?: number;
  platform?: string;
}): ProviderStatus[] {
  const platform = input.platform ?? process.platform;
  return [
    {
      provider: "core",
      status: "available",
      latencyMs: 0,
      warnings: [],
      evidence: { pid: input.pid ?? process.pid, adapterOnly: true }
    },
    {
      provider: "powershell-probe",
      status: input.hostSupported ? "available" : "unavailable",
      latencyMs: 0,
      warnings: input.hostSupported ? [] : ["PowerShell Windows probes require win32 platform."],
      evidence: { platform }
    },
    {
      provider: "agent",
      status: "disabled",
      latencyMs: 0,
      warnings: ["MCP adapter does not auto-start the agent."],
      evidence: { port: Number(input.env.WINDOWS_CONTROL_MCP_AGENT_PORT ?? 43127) }
    },
    createWindowsHostProviderStatus({
      env: input.env,
      hostBuilt: input.hostBuilt,
      hostSupported: input.hostSupported
    }),
    input.maaStatus,
    input.domStatus
  ];
}

export function createProviderActionHint(status: ProviderStatus, env: RuntimeEnv): JsonObject | undefined {
  if (status.status === "available") {
    return undefined;
  }
  if (status.provider === "agent") {
    return {
      provider: status.provider,
      action: "start-agent",
      inputPath: "external.agent",
      inputValue: Number(env.WINDOWS_CONTROL_MCP_AGENT_PORT ?? 43127),
      feasible: false
    };
  }
  if (status.provider === "dom") {
    return {
      provider: status.provider,
      action: "configure-endpoint",
      inputPath: "WINDOWS_CONTROL_MCP_CDP_ENDPOINT",
      inputValue: Boolean(env.WINDOWS_CONTROL_MCP_CDP_ENDPOINT),
      feasible: false
    };
  }
  if (status.provider === "maa") {
    return {
      provider: status.provider,
      action: "enable-provider-or-mock",
      inputPath: "WINDOWS_CONTROL_MCP_MAA_MOCK",
      inputValue: env.WINDOWS_CONTROL_MCP_MAA_MOCK === "1",
      feasible: false
    };
  }
  if (status.provider === "windows-host") {
    return {
      provider: status.provider,
      action: "build-host-probe",
      inputPath: "WINDOWS_CONTROL_MCP_HOST_TRANSPORT",
      inputValue: env.WINDOWS_CONTROL_MCP_HOST_TRANSPORT ?? "named-pipe",
      feasible: false
    };
  }
  if (status.provider === "powershell-probe") {
    return {
      provider: status.provider,
      action: "run-on-windows",
      inputPath: "process.platform",
      inputValue: process.platform,
      feasible: false
    };
  }
  return {
    provider: status.provider,
    action: "inspect-provider",
    inputPath: "provider.health.providers",
    inputValue: status.provider,
    feasible: false
  };
}

export function attachProviderActionHints(statuses: ProviderStatus[], env: RuntimeEnv): ProviderStatus[] {
  return statuses.map((status) => {
    const actionHint = createProviderActionHint(status, env);
    return actionHint ? { ...status, actionHint } : status;
  });
}

export function providerHealthTargets(provider: string, failedStep: string, resolveKind: string): string[] {
  if (DIRECT_PROVIDER_HEALTH_TARGETS.has(provider)) {
    return [provider];
  }
  if (provider === "action-router" || provider === "capture-router") {
    return ["windows-host", "dom", "maa"];
  }
  if (failedStep === "target.resolve") {
    if (resolveKind === "dom") {
      return ["dom"];
    }
    if (resolveKind === "uia") {
      return ["windows-host"];
    }
    if (resolveKind === "text" || resolveKind === "image" || resolveKind === "window-region") {
      return ["maa"];
    }
  }
  return [];
}

export function providerHealthRecoveryHint(provider: string, failedStep: string, resolveKind: string): JsonObject {
  const providers = providerHealthTargets(provider, failedStep, resolveKind);
  return {
    nextDiagnosticTool: "provider.health",
    nextDiagnosticEvidenceLevel: "summary",
    nextDiagnosticInputPath: providers.length > 0 ? "providers" : null,
    nextDiagnosticInputValue: providers.length === 1 ? providers[0] : null,
    nextDiagnosticInputFeasible: providers.length > 0,
    nextDiagnosticProviders: providers
  };
}

export function summarizeProviderHealth(statuses: ProviderStatus[], requestedProviders: string[]): ProviderHealthSummary {
  const requested = new Set(requestedProviders);
  const include = (name: string) => requested.size === 0 || requested.has(name);
  const knownProviders = new Set(statuses.map((status) => status.provider));
  const unknownRequestedProviders = requestedProviders.filter((provider) => !knownProviders.has(provider));
  const providers = statuses.filter((status) => include(status.provider));
  const issueProviders = providers
    .filter((status) => status.status !== "available")
    .map((status) => status.provider);
  const providerActionHints = providers
    .map((status) => status.actionHint)
    .filter((hint): hint is JsonObject => Boolean(hint));

  return {
    data: {
      providers,
      requestedProviderCount: requestedProviders.length,
      unknownRequestedProviderCount: unknownRequestedProviders.length,
      unknownRequestedProviders,
      providerAvailableCount: providers.filter((status) => status.status === "available").length,
      providerIssueCount: issueProviders.length,
      providerDisabledCount: providers.filter((status) => status.status === "disabled").length,
      providerUnavailableCount: providers.filter((status) => status.status === "unavailable").length,
      providerWarningCount: providers.filter((status) => status.status === "warning").length,
      issueProviders,
      providerActionHints
    },
    warnings: [
      ...providers.flatMap((status) => status.warnings),
      ...unknownRequestedProviders.map((provider) => `Unknown requested provider: ${provider}`)
    ]
  };
}
