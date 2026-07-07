package devcheck

import (
	"encoding/json"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

const completeSmokeContractText = `import { Client, StdioClientTransport } from './mcp-stdio-client.mjs';
function assertToolResultOutputSchema() {}
async function mcpStdioSmoke() {
  console.log('windows-control-mcp/capability');
  console.log('readOnlyHint');
  console.log('structuredContent');
  console.log('missing.tool');
  console.log('validationReason');
  console.log('capability_disabled');
}
async function mcpAgentDecisionSmoke() {
  console.log('mcp-agent-decision-smoke-ok');
  console.log('idempotencyKey: "agent-decision-preview"');
}
async function mcpStdioFullAutoSmoke() {
  console.log('mcp-full-auto');
}
async function agentLifecycleSmoke() {}
`

const completeCatalogTestContractText = `func TestDefaultToolListMatchesContract(t *testing.T) {}
func TestHealthDebugResultIncludesOutputBudget(t *testing.T) {
  t.Fatalf("recommended evidence = %v", "standard")
}
func TestUnknownToolGuidance(t *testing.T) {
  t.Fatalf("Use capabilities.list or tools/list to inspect supported tools.")
}
`

func TestSmokeContractCheckContract(t *testing.T) {
	tests := []struct {
		name        string
		smokeText   *string
		catalogText *string
		wantOK      bool
		want        []string
		wantMarker  string
		verify      func(t *testing.T, result SmokeContractResult)
	}{
		{
			name:        "complete smoke contract passes",
			smokeText:   stringPointer(completeSmokeContractText),
			catalogText: stringPointer(completeCatalogTestContractText),
			wantOK:      true,
			verify: func(t *testing.T, result SmokeContractResult) {
				if result.RequiredMarkerCount != 15 {
					t.Fatalf("requiredMarkerCount = %d, want 15", result.RequiredMarkerCount)
				}
				if result.RequiredCatalogTestMarkerCount != 4 {
					t.Fatalf("requiredCatalogTestMarkerCount = %d, want 4", result.RequiredCatalogTestMarkerCount)
				}
			},
		},
		{
			name:        "missing smoke script fails",
			smokeText:   nil,
			catalogText: stringPointer(completeCatalogTestContractText),
			want:        []string{"smoke_script_missing"},
		},
		{
			name:        "missing stdio marker fails",
			smokeText:   stringPointer(strings.ReplaceAll(completeSmokeContractText, "StdioClientTransport", "ClientTransport")),
			catalogText: stringPointer(completeCatalogTestContractText),
			want:        []string{"smoke_contract_marker_missing"},
			wantMarker:  "stdio-client-transport",
		},
		{
			name:        "missing structured content marker fails",
			smokeText:   stringPointer(strings.ReplaceAll(completeSmokeContractText, "structuredContent", "textOnly")),
			catalogText: stringPointer(completeCatalogTestContractText),
			want:        []string{"smoke_contract_marker_missing"},
			wantMarker:  "structured-content-parity",
		},
		{
			name:        "missing agent decision smoke marker fails",
			smokeText:   stringPointer(strings.ReplaceAll(completeSmokeContractText, "mcpAgentDecisionSmoke", "mcpClientSmoke")),
			catalogText: stringPointer(completeCatalogTestContractText),
			want:        []string{"smoke_contract_marker_missing"},
			wantMarker:  "agent-decision-stdio-smoke",
		},
		{
			name:        "missing annotations marker fails",
			smokeText:   stringPointer(strings.ReplaceAll(completeSmokeContractText, "readOnlyHint", "annotationHint")),
			catalogText: stringPointer(completeCatalogTestContractText),
			want:        []string{"smoke_contract_marker_missing"},
			wantMarker:  "tools-list-annotations",
		},
		{
			name:        "missing catalog test file fails",
			smokeText:   stringPointer(completeSmokeContractText),
			catalogText: nil,
			want:        []string{"mcp_catalog_test_missing"},
		},
		{
			name:        "missing internal error unit marker fails",
			smokeText:   stringPointer(completeSmokeContractText),
			catalogText: stringPointer(strings.ReplaceAll(completeCatalogTestContractText, "TestHealthDebugResultIncludesOutputBudget", "TestBudgetContract")),
			want:        []string{"mcp_catalog_test_marker_missing"},
			wantMarker:  "adapter-internal-error",
		},
		{
			name:        "missing onerror unit marker fails",
			smokeText:   stringPointer(completeSmokeContractText),
			catalogText: stringPointer(strings.ReplaceAll(completeCatalogTestContractText, "TestDefaultToolListMatchesContract", "TestDefaultToolContract")),
			want:        []string{"mcp_catalog_test_marker_missing"},
			wantMarker:  "adapter-onerror-reporting",
		},
		{
			name:        "missing unknown-tool nextAction unit marker fails",
			smokeText:   stringPointer(completeSmokeContractText),
			catalogText: stringPointer(strings.ReplaceAll(completeCatalogTestContractText, "Use capabilities.list or tools/list", "Inspect available tools")),
			want:        []string{"mcp_catalog_test_marker_missing"},
			wantMarker:  "unknown-tool-next-action",
		},
		{
			name:        "missing schema validation evidence unit marker fails",
			smokeText:   stringPointer(completeSmokeContractText),
			catalogText: stringPointer(strings.ReplaceAll(completeCatalogTestContractText, "recommended evidence =", "recommended budget =")),
			want:        []string{"mcp_catalog_test_marker_missing"},
			wantMarker:  "schema-validation-evidence",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			repoPath := setupSmokeContractRepo(t, tt.name, tt.smokeText, tt.catalogText)
			result := runSmokeContractCheck(t, repoPath)
			if result.OK != tt.wantOK {
				t.Fatalf("ok = %v, want %v; issues=%#v", result.OK, tt.wantOK, result.Issues)
			}
			codes := smokeIssueCodes(result)
			for _, code := range tt.want {
				if !slices.Contains(codes, code) {
					t.Fatalf("issue codes %v do not include %q; issues=%#v", codes, code, result.Issues)
				}
			}
			if tt.wantMarker != "" && !smokeIssueHasMarker(result, tt.wantMarker) {
				t.Fatalf("expected marker %q issue; issues=%#v", tt.wantMarker, result.Issues)
			}
			if tt.verify != nil {
				tt.verify(t, result)
			}
		})
	}
}

func setupSmokeContractRepo(t *testing.T, name string, smokeText *string, catalogText *string) string {
	t.Helper()
	repoPath := filepath.Join(t.TempDir(), filesystemSafeName(name))
	if smokeText != nil {
		writeText(t, filepath.Join(repoPath, "scripts", "smoke.mjs"), *smokeText)
	}
	if catalogText != nil {
		writeText(t, filepath.Join(repoPath, "native", "go", "internal", "core", "runtime_test.go"), *catalogText)
	}
	return repoPath
}

func runSmokeContractCheck(t *testing.T, repoPath string) SmokeContractResult {
	t.Helper()
	result := CheckSmokeContract(repoPath)
	payload, err := json.Marshal(result)
	if err != nil {
		t.Fatalf("smoke contract result must marshal as JSON: %v", err)
	}
	var decoded SmokeContractResult
	if err := json.Unmarshal(payload, &decoded); err != nil {
		t.Fatalf("smoke contract output must unmarshal as JSON: %v", err)
	}
	return decoded
}

func smokeIssueCodes(result SmokeContractResult) []string {
	codes := make([]string, 0, len(result.Issues))
	for _, issue := range result.Issues {
		if code, ok := issue["code"].(string); ok {
			codes = append(codes, code)
		}
	}
	return codes
}

func smokeIssueHasMarker(result SmokeContractResult, marker string) bool {
	for _, issue := range result.Issues {
		if issue["marker"] == marker {
			return true
		}
	}
	return false
}

func stringPointer(value string) *string {
	return &value
}
