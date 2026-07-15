package devcheck

import (
	"bytes"
	"os"
	"path/filepath"
)

type MarkerRequirement struct {
	ID          string `json:"id"`
	Text        string `json:"-"`
	Requirement string `json:"requirement"`
}

type MarkerStatus struct {
	ID          string `json:"id"`
	Requirement string `json:"requirement"`
	Present     bool   `json:"present"`
}

type SmokeContractResult struct {
	OK                             bool           `json:"ok"`
	ProjectRoot                    string         `json:"projectRoot"`
	SmokePath                      string         `json:"smokePath"`
	CatalogTestPath                string         `json:"catalogTestPath"`
	RequiredMarkerCount            int            `json:"requiredMarkerCount"`
	RequiredMarkers                []MarkerStatus `json:"requiredMarkers"`
	RequiredCatalogTestMarkerCount int            `json:"requiredCatalogTestMarkerCount"`
	RequiredCatalogTestMarkers     []MarkerStatus `json:"requiredCatalogTestMarkers"`
	IssueCount                     int            `json:"issueCount"`
	Issues                         []Issue        `json:"issues"`
}

var requiredSmokeMarkers = []MarkerRequirement{
	{
		ID:          "stdio-client-transport",
		Text:        "StartMCPClient",
		Requirement: "smoke must exercise the built MCP stdio server through the local stdio client",
	},
	{
		ID:          "default-stdio-smoke",
		Text:        "func runMCPStdioSmoke(",
		Requirement: "smoke must keep a default-profile stdio client flow",
	},
	{
		ID:          "full-auto-stdio-smoke",
		Text:        "func runMCPStdioFullAutoSmoke(",
		Requirement: "smoke must keep a dev/full-auto stdio client flow",
	},
	{
		ID:          "agent-decision-stdio-smoke",
		Text:        "func runMCPAgentDecisionSmoke(",
		Requirement: "smoke must keep a real stdio agent decision flow",
	},
	{
		ID:          "agent-decision-recovery-log",
		Text:        "mcp-agent-decision-smoke-ok",
		Requirement: "agent decision smoke must report a distinct success marker",
	},
	{
		ID:          "agent-decision-plan-retry",
		Text:        "\"idempotencyKey\"] = \"agent-decision-preview\"",
		Requirement: "agent decision smoke must retry a dry-run plan with expectedPlanId and idempotencyKey",
	},
	{
		ID:          "tools-list-schema",
		Text:        "assertToolResultOutputSchema",
		Requirement: "tools/list smoke must validate stable ToolResult output schemas",
	},
	{
		ID:          "tools-list-metadata",
		Text:        "windows-control-mcp/capability",
		Requirement: "tools/list smoke must validate windows-control-mcp metadata",
	},
	{
		ID:          "tools-list-annotations",
		Text:        "readOnlyHint",
		Requirement: "tools/list smoke must validate MCP annotations",
	},
	{
		ID:          "structured-content-parity",
		Text:        "callSmokeTool",
		Requirement: "tools/call smoke must validate text and structuredContent parity",
	},
	{
		ID:          "unknown-tool-validation",
		Text:        "missing.tool",
		Requirement: "tools/call smoke must validate unknown tool failures",
	},
	{
		ID:          "argument-validation",
		Text:        "validationReason",
		Requirement: "tools/call smoke must validate published input schema failures",
	},
	{
		ID:          "hidden-tool-gating",
		Text:        "capability_disabled",
		Requirement: "smoke must validate hidden tool gating in the default profile",
	},
	{
		ID:          "full-auto-exec",
		Text:        "mcp-full-auto",
		Requirement: "smoke must validate dev/full-auto exec visibility and execution",
	},
	{
		ID:          "agent-lifecycle",
		Text:        "RunAgentLifecycleSmoke",
		Requirement: "smoke must keep agent lifecycle coverage",
	},
}

var requiredCatalogTestMarkers = []MarkerRequirement{
	{
		ID:          "adapter-internal-error",
		Text:        "TestHealthDebugResultIncludesOutputBudget",
		Requirement: "MCP adapter unit coverage must validate structured internal_error failures",
	},
	{
		ID:          "adapter-onerror-reporting",
		Text:        "TestDefaultToolListMatchesContract",
		Requirement: "MCP adapter unit coverage must validate server.onerror reporting for uncaught runtime failures",
	},
	{
		ID:          "unknown-tool-next-action",
		Text:        "Use capabilities.list or tools/list",
		Requirement: "MCP adapter unit coverage must validate unknown-tool nextAction guidance",
	},
	{
		ID:          "schema-validation-evidence",
		Text:        "recommended evidence =",
		Requirement: "MCP adapter unit coverage must validate input schema failure evidence",
	},
}

type smokeContractChecker struct {
	root   string
	issues []Issue
}

func CheckSmokeContract(root string) SmokeContractResult {
	if root == "" {
		root = DefaultRoot()
	}
	absoluteRoot, err := filepath.Abs(root)
	if err == nil {
		root = absoluteRoot
	}
	checker := &smokeContractChecker{
		root:   filepath.Clean(root),
		issues: []Issue{},
	}
	return checker.check()
}

func (checker *smokeContractChecker) check() SmokeContractResult {
	smokePath := filepath.Join(checker.root, "native", "go", "internal", "smoke", "core.go")
	catalogTestPath := filepath.Join(checker.root, "native", "go", "internal", "core", "runtime_test.go")
	smokeText, smokePresent := readOptionalUTF8(smokePath)
	catalogTestText, catalogTestPresent := readOptionalUTF8(catalogTestPath)

	if !smokePresent {
		checker.addIssue("smoke_source_missing", "Go core smoke source is missing.", map[string]any{
			"path": smokePath,
		})
	} else {
		checker.validateMarkers(smokeText, requiredSmokeMarkers, "smoke_contract_marker_missing", "Go core smoke source is missing required MCP delivery coverage.")
	}

	if !catalogTestPresent {
		checker.addIssue("mcp_catalog_test_missing", "MCP catalog test file is missing.", map[string]any{
			"path": catalogTestPath,
		})
	} else {
		checker.validateMarkers(catalogTestText, requiredCatalogTestMarkers, "mcp_catalog_test_marker_missing", "MCP catalog tests are missing required adapter failure coverage.")
	}

	return SmokeContractResult{
		OK:                             len(checker.issues) == 0,
		ProjectRoot:                    checker.root,
		SmokePath:                      smokePath,
		CatalogTestPath:                catalogTestPath,
		RequiredMarkerCount:            len(requiredSmokeMarkers),
		RequiredMarkers:                markerStatuses(smokeText, smokePresent, requiredSmokeMarkers),
		RequiredCatalogTestMarkerCount: len(requiredCatalogTestMarkers),
		RequiredCatalogTestMarkers:     markerStatuses(catalogTestText, catalogTestPresent, requiredCatalogTestMarkers),
		IssueCount:                     len(checker.issues),
		Issues:                         checker.issues,
	}
}

func (checker *smokeContractChecker) validateMarkers(text string, markers []MarkerRequirement, code string, message string) {
	for _, marker := range markers {
		if !containsText(text, marker.Text) {
			checker.addIssue(code, message, map[string]any{
				"marker":      marker.ID,
				"requirement": marker.Requirement,
			})
		}
	}
}

func (checker *smokeContractChecker) addIssue(code string, message string, details map[string]any) {
	issue := Issue{
		"code":    code,
		"message": message,
	}
	for key, value := range details {
		issue[key] = value
	}
	checker.issues = append(checker.issues, issue)
}

func markerStatuses(text string, present bool, markers []MarkerRequirement) []MarkerStatus {
	statuses := make([]MarkerStatus, 0, len(markers))
	for _, marker := range markers {
		statuses = append(statuses, MarkerStatus{
			ID:          marker.ID,
			Requirement: marker.Requirement,
			Present:     present && containsText(text, marker.Text),
		})
	}
	return statuses
}

func readOptionalUTF8(path string) (string, bool) {
	text, err := os.ReadFile(path)
	if err != nil {
		return "", false
	}
	text = bytes.TrimPrefix(text, []byte{0xEF, 0xBB, 0xBF})
	return string(text), true
}

func containsText(text string, marker string) bool {
	return bytes.Contains([]byte(text), []byte(marker))
}
