package devcheck

import "path/filepath"

type AgentReadinessResult struct {
	OK                  bool               `json:"ok"`
	ProjectRoot         string             `json:"projectRoot"`
	RequiredFileCount   int                `json:"requiredFileCount"`
	RequiredMarkerCount int                `json:"requiredMarkerCount"`
	Files               []FileMarkerResult `json:"files"`
	IssueCount          int                `json:"issueCount"`
	Issues              []Issue            `json:"issues"`
}

var requiredAgentReadinessFiles = []FileMarkerRequirement{
	{
		Path: "native/go/internal/core/catalog.go",
		Markers: []MarkerRequirement{
			{
				ID:          "default-health-entry",
				Text:        `"health"`,
				Requirement: "agent discovery must expose a cheap health entrypoint by default",
			},
			{
				ID:          "default-capabilities-entry",
				Text:        `"capabilities.list"`,
				Requirement: "agent discovery must expose capabilities.list by default",
			},
			{
				ID:          "default-provider-health-entry",
				Text:        `"provider.health"`,
				Requirement: "agent diagnostics must expose provider.health by default",
			},
			{
				ID:          "response-control-evidence-level",
				Text:        "var evidenceLevelSchema",
				Requirement: "agent calls must expose summary/standard/debug response detail control",
			},
			{
				ID:          "response-control-output-budget",
				Text:        "var maxOutputTokensSchema",
				Requirement: "agent calls must expose output budget hints",
			},
			{
				ID:          "automation-plan-gate",
				Text:        `"expectedPlanId": JSONObject{"type": "string"}`,
				Requirement: "agent action flows must retain dry-run plan confirmation",
			},
			{
				ID:          "automation-replay-key",
				Text:        `"idempotencyKey": JSONObject{"type": "string"}`,
				Requirement: "agent action flows must retain idempotency replay support",
			},
			{
				ID:          "dangerous-exec-hidden",
				Text:        `"exec.run"`,
				Requirement: "dangerous execution tools must stay hidden until explicitly enabled",
			},
			{
				ID:          "workflow-hidden",
				Text:        `"workflow.run"`,
				Requirement: "multi-step workflow execution must stay hidden until explicitly enabled",
			},
		},
	},
	{
		Path: "native/go/internal/core/runtime.go",
		Markers: []MarkerRequirement{
			{
				ID:          "agent-no-autostart",
				Text:        `"agentAutoStart":        false`,
				Requirement: "MCP adapter must not silently start the local HTTP agent",
			},
			{
				ID:          "capabilities-policy-manifest",
				Text:        `"policyManifest": runtime.policyManifest`,
				Requirement: "capabilities.list must expose policy and gate state for agents",
			},
			{
				ID:          "unknown-tool-discovery-hint",
				Text:        "Use capabilities.list or tools/list to inspect supported tools.",
				Requirement: "unknown tools must route agents back to discovery",
			},
			{
				ID:          "provider-diagnostic-hint",
				Text:        "Check provider.health",
				Requirement: "provider failures must route agents toward provider diagnostics",
			},
			{
				ID:          "summary-recovery-object",
				Text:        `"recoverySummary"`,
				Requirement: "summary evidence must preserve compact recovery summaries for agents",
			},
			{
				ID:          "recovery-summary-next-evidence",
				Text:        "nextEvidenceLevel",
				Requirement: "recoverable failures must expose the next evidence level when useful",
			},
			{
				ID:          "recovery-summary-next-input",
				Text:        "nextInputPath",
				Requirement: "recoverable failures must expose the next input path when repairable",
			},
		},
	},
	{
		Path: "native/go/internal/core/plan.go",
		Markers: []MarkerRequirement{
			{
				ID:          "summary-next-tool",
				Text:        `"nextTool"`,
				Requirement: "summary evidence must retain nextTool when recovery can name a tool",
			},
			{
				ID:          "summary-next-evidence-level",
				Text:        `"nextEvidenceLevel"`,
				Requirement: "summary evidence must retain nextEvidenceLevel when recovery needs more detail",
			},
			{
				ID:          "summary-next-input-path",
				Text:        `"nextInputPath"`,
				Requirement: "summary evidence must retain nextInputPath for repairable inputs",
			},
		},
	},
	{
		Path: "native/go/internal/mcpstdio/server.go",
		Markers: []MarkerRequirement{
			{
				ID:          "mcp-structured-content",
				Text:        "structuredContent",
				Requirement: "MCP calls must return structuredContent for agent parsing",
			},
			{
				ID:          "mcp-output-budget-schema",
				Text:        "outputBudget",
				Requirement: "MCP output schema must publish output budget evidence",
			},
			{
				ID:          "mcp-evidence-normalization",
				Text:        "ApplyEvidenceLevel",
				Requirement: "MCP adapter must normalize evidenceLevel for every call",
			},
			{
				ID:          "mcp-token-budget-argument",
				Text:        "maxOutputTokens",
				Requirement: "MCP adapter must read maxOutputTokens from tool arguments",
			},
			{
				ID:          "mcp-risk-annotations",
				Text:        "annotations",
				Requirement: "MCP tools/list must publish risk annotations for agent tool selection",
			},
		},
	},
	{
		Path: "native/go/internal/core/runtime_test.go",
		Markers: []MarkerRequirement{
			{
				ID:          "unit-summary-default",
				Text:        "TestHealthDebugResultIncludesOutputBudget",
				Requirement: "unit coverage must prove summary defaults do not flood agent context",
			},
			{
				ID:          "unit-max-output-tokens",
				Text:        "recommended evidence =",
				Requirement: "unit coverage must prove output budget arguments reach the adapter",
			},
			{
				ID:          "unit-risk-annotations",
				Text:        "TestDefaultToolListMatchesContract",
				Requirement: "unit coverage must prove risk annotations match catalog risk",
			},
			{
				ID:          "unit-provider-diagnostic-recovery",
				Text:        "Use capabilities.list or tools/list to inspect supported tools.",
				Requirement: "unit coverage must prove provider recovery hints stay compact",
			},
			{
				ID:          "unit-workflow-plan-gate",
				Text:        "expectedPlanId",
				Requirement: "unit coverage must prove workflow plan gates stay agent-readable",
			},
			{
				ID:          "unit-workflow-replay",
				Text:        "idempotencyKey",
				Requirement: "unit coverage must prove workflow replay stays agent-readable",
			},
		},
	},
	{
		Path: "native/go/internal/smoke/core.go",
		Markers: []MarkerRequirement{
			{
				ID:          "smoke-stdio-agent-client",
				Text:        "StartMCPClient",
				Requirement: "smoke must exercise the built MCP server through a real stdio client",
			},
			{
				ID:          "smoke-agent-decision-flow",
				Text:        "func runMCPAgentDecisionSmoke(",
				Requirement: "smoke must validate a real agent-style discovery, recovery, diagnostic, and plan-retry flow",
			},
			{
				ID:          "smoke-agent-decision-log",
				Text:        "mcp-agent-decision-smoke-ok",
				Requirement: "smoke must emit a distinct agent decision success marker",
			},
			{
				ID:          "smoke-output-budget",
				Text:        "outputBudget",
				Requirement: "smoke must validate output budget schema and results",
			},
			{
				ID:          "smoke-response-control-args",
				Text:        "maxOutputTokens",
				Requirement: "smoke must validate agent response-control arguments",
			},
			{
				ID:          "smoke-no-agent-autostart",
				Text:        "agentAutoStart",
				Requirement: "smoke must validate that MCP calls do not auto-start the agent",
			},
			{
				ID:          "smoke-plan-first-action",
				Text:        "plannedArguments[\"dryRun\"] = true",
				Requirement: "smoke must validate plan-first action flow",
			},
			{
				ID:          "smoke-plan-retry-idempotency",
				Text:        `acceptedArguments["idempotencyKey"] = "agent-decision-preview"`,
				Requirement: "smoke must validate a plan retry carrying expectedPlanId and idempotencyKey",
			},
			{
				ID:          "smoke-gated-recovery-input",
				Text:        "env.WINDOWS_CONTROL_MCP_ENABLE_EXEC",
				Requirement: "smoke must validate gated-tool recovery input hints for agent repair",
			},
		},
	},
}

type agentReadinessChecker struct {
	root   string
	issues []Issue
}

func CheckAgentReadiness(root string) AgentReadinessResult {
	if root == "" {
		root = DefaultRoot()
	}
	absoluteRoot, err := filepath.Abs(root)
	if err == nil {
		root = absoluteRoot
	}
	checker := &agentReadinessChecker{
		root:   filepath.Clean(root),
		issues: []Issue{},
	}
	return checker.check()
}

func (checker *agentReadinessChecker) check() AgentReadinessResult {
	fileResults := make([]FileMarkerResult, 0, len(requiredAgentReadinessFiles))
	for _, fileRequirement := range requiredAgentReadinessFiles {
		path := filepath.Join(checker.root, filepath.FromSlash(fileRequirement.Path))
		text, present := readOptionalUTF8(path)
		if !present {
			checker.addIssue("agent_readiness_file_missing", "Agent-readiness contract source file is missing.", map[string]any{
				"path": fileRequirement.Path,
			})
		}
		markerResults := make([]MarkerStatus, 0, len(fileRequirement.Markers))
		for _, marker := range fileRequirement.Markers {
			markerPresent := present && containsText(text, marker.Text)
			if present && !markerPresent {
				checker.addIssue("agent_readiness_marker_missing", "Agent-readiness contract marker is missing.", map[string]any{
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
	return AgentReadinessResult{
		OK:                  len(checker.issues) == 0,
		ProjectRoot:         checker.root,
		RequiredFileCount:   len(requiredAgentReadinessFiles),
		RequiredMarkerCount: agentReadinessMarkerCount(),
		Files:               fileResults,
		IssueCount:          len(checker.issues),
		Issues:              checker.issues,
	}
}

func (checker *agentReadinessChecker) addIssue(code string, message string, details map[string]any) {
	issue := Issue{
		"code":    code,
		"message": message,
	}
	for key, value := range details {
		issue[key] = value
	}
	checker.issues = append(checker.issues, issue)
}

func agentReadinessMarkerCount() int {
	count := 0
	for _, file := range requiredAgentReadinessFiles {
		count += len(file.Markers)
	}
	return count
}
