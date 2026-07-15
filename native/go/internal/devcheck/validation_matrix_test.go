package devcheck

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"
)

func TestValidationMatrixCheckContract(t *testing.T) {
	baseDefinition := DefaultValidationMatrixDefinition()
	now := time.Date(2026, 7, 8, 12, 0, 0, 0, time.UTC)

	tests := []struct {
		name          string
		definition    func() ValidationMatrixDefinition
		mutatePackage func(map[string]any)
		writeExpected bool
		options       func(root string, packageJSONPath string) ValidationMatrixOptions
		wantOK        bool
		want          []string
		verify        func(t *testing.T, result map[string]any)
	}{
		{
			name:          "describe exposes matrix phase entrypoints and supporting coverage",
			writeExpected: true,
			options: func(root string, packageJSONPath string) ValidationMatrixOptions {
				return ValidationMatrixOptions{Root: root, PackageJSONPath: packageJSONPath, Describe: true}
			},
			wantOK: true,
			verify: func(t *testing.T, result map[string]any) {
				if !validationMatrixMapSliceHasString(result, "validationPhases", "script", "check:lightweight") {
					t.Fatalf("describe missing check:lightweight phase: %#v", result["validationPhases"])
				}
				if !validationMatrixMapSliceHasString(result, "validationPhases", "script", "check:host-provider") {
					t.Fatalf("describe missing check:host-provider phase: %#v", result["validationPhases"])
				}
				if !validationMatrixMapSliceHasString(result, "aggregateValidationEntrypoints", "script", "check:all") {
					t.Fatalf("describe missing check:all aggregate: %#v", result["aggregateValidationEntrypoints"])
				}
				if !validationMatrixStringFieldContains(result, "phaseReachableCommands", "check:diff-whitespace") {
					t.Fatalf("phaseReachableCommands missing check:diff-whitespace: %#v", result["phaseReachableCommands"])
				}
				if !validationMatrixStringFieldContains(result, "validationEntrypointCommands", "check:all") {
					t.Fatalf("validationEntrypointCommands missing check:all: %#v", result["validationEntrypointCommands"])
				}
				if !validationMatrixTrackAcceptanceContains(result, "check:readme-commands") || !validationMatrixTrackAcceptanceContains(result, "smoke:install-rollback") {
					t.Fatalf("track acceptance missing expected commands: %#v", result["tracks"])
				}
				summary, _ := result["summary"].(map[string]any)
				if validationMatrixInt(summary["trackCount"]) != len(baseDefinition.Tracks) {
					t.Fatalf("trackCount = %#v, want %d", summary["trackCount"], len(baseDefinition.Tracks))
				}
				if validationMatrixInt(summary["phaseCount"]) != len(baseDefinition.ValidationPhases) {
					t.Fatalf("phaseCount = %#v, want %d", summary["phaseCount"], len(baseDefinition.ValidationPhases))
				}
				if validationMatrixInt(summary["supportingPackageScriptReachableCoverageCount"]) != len(baseDefinition.SupportingPackageScripts) {
					t.Fatalf("reachable supporting coverage count = %#v, want %d", summary["supportingPackageScriptReachableCoverageCount"], len(baseDefinition.SupportingPackageScripts))
				}
				if validationMatrixInt(summary["unclassifiedPackageScriptCount"]) != 0 {
					t.Fatalf("unclassifiedPackageScriptCount = %#v, want 0", summary["unclassifiedPackageScriptCount"])
				}
			},
		},
		{
			name:          "bom self-state is accepted",
			writeExpected: true,
			options: func(root string, packageJSONPath string) ValidationMatrixOptions {
				statePath := filepath.Join(root, "state-ok.json")
				writeValidationMatrixState(t, statePath, "ok", now.Add(-time.Minute))
				return ValidationMatrixOptions{Root: root, PackageJSONPath: packageJSONPath, SelfStatePath: statePath, Now: now}
			},
			wantOK: true,
			verify: func(t *testing.T, result map[string]any) {
				resourceState, _ := result["resourceState"].(map[string]any)
				if resourceState["available"] != true || resourceState["risk"] != "ok" || resourceState["fresh"] != true {
					t.Fatalf("unexpected resourceState: %#v", resourceState)
				}
				if validationMatrixInt(resourceState["readAttempts"]) != 1 {
					t.Fatalf("readAttempts = %#v, want 1", resourceState["readAttempts"])
				}
			},
		},
		{
			name:          "invalid self-state reports retry attempts without blocking low-resource matrix",
			writeExpected: true,
			options: func(root string, packageJSONPath string) ValidationMatrixOptions {
				statePath := filepath.Join(root, "invalid-state.json")
				writeText(t, statePath, `{"generatedAt":"2026-06-07T00:00:00.000Z",`)
				return ValidationMatrixOptions{Root: root, PackageJSONPath: packageJSONPath, SelfStatePath: statePath, Now: now}
			},
			wantOK: true,
			verify: func(t *testing.T, result map[string]any) {
				resourceState, _ := result["resourceState"].(map[string]any)
				if resourceState["available"] != false {
					t.Fatalf("available = %#v, want false", resourceState["available"])
				}
				if validationMatrixInt(resourceState["readAttempts"]) != 3 {
					t.Fatalf("readAttempts = %#v, want 3", resourceState["readAttempts"])
				}
				if _, ok := resourceState["readError"].(string); !ok {
					t.Fatalf("readError = %#v, want string", resourceState["readError"])
				}
			},
		},
		{
			name:          "medium phase requires self-state evidence",
			writeExpected: true,
			options: func(root string, packageJSONPath string) ValidationMatrixOptions {
				return ValidationMatrixOptions{Root: root, PackageJSONPath: packageJSONPath, Phase: "go-unit", Run: true, AllowResource: "medium", SelfStatePath: filepath.Join(root, "missing-state.json"), Now: now}
			},
			want: []string{"resource_state_missing"},
			verify: func(t *testing.T, result map[string]any) {
				if validationMatrixSliceLength(result["runResults"]) != 0 {
					t.Fatalf("runResults = %#v, want empty", result["runResults"])
				}
			},
		},
		{
			name:          "invalid medium self-state carries retry evidence in issue",
			writeExpected: true,
			options: func(root string, packageJSONPath string) ValidationMatrixOptions {
				statePath := filepath.Join(root, "invalid-state.json")
				writeText(t, statePath, `{"generatedAt":"2026-06-07T00:00:00.000Z",`)
				return ValidationMatrixOptions{Root: root, PackageJSONPath: packageJSONPath, Phase: "go-unit", Run: true, AllowResource: "medium", SelfStatePath: statePath, Now: now}
			},
			want: []string{"resource_state_missing"},
			verify: func(t *testing.T, result map[string]any) {
				if !validationMatrixHasIssue(result, func(issue map[string]any) bool {
					return issue["code"] == "resource_state_missing" && validationMatrixInt(issue["readAttempts"]) == 3
				}) {
					t.Fatalf("missing retry evidence issue: %#v", result["issues"])
				}
			},
		},
		{
			name:          "stale medium self-state blocks before commands",
			writeExpected: true,
			options: func(root string, packageJSONPath string) ValidationMatrixOptions {
				statePath := filepath.Join(root, "stale-state.json")
				writeValidationMatrixState(t, statePath, "ok", now.Add(-time.Hour))
				return ValidationMatrixOptions{Root: root, PackageJSONPath: packageJSONPath, Phase: "go-unit", Run: true, AllowResource: "medium", SelfStatePath: statePath, Now: now}
			},
			want: []string{"resource_state_stale"},
		},
		{
			name:          "danger risk blocks non-low phase before commands",
			writeExpected: true,
			options: func(root string, packageJSONPath string) ValidationMatrixOptions {
				statePath := filepath.Join(root, "danger-state.json")
				writeValidationMatrixState(t, statePath, "danger", now.Add(-time.Minute))
				return ValidationMatrixOptions{Root: root, PackageJSONPath: packageJSONPath, Phase: "go-unit", Run: true, AllowResource: "medium", SelfStatePath: statePath, Now: now}
			},
			want: []string{"resource_risk_blocks_phase"},
		},
		{
			name:          "high phase requires ok risk before commands",
			writeExpected: true,
			options: func(root string, packageJSONPath string) ValidationMatrixOptions {
				statePath := filepath.Join(root, "low-memory-state.json")
				writeValidationMatrixState(t, statePath, "low-memory", now.Add(-time.Minute))
				return ValidationMatrixOptions{Root: root, PackageJSONPath: packageJSONPath, Phase: "host-provider-smoke", Run: true, AllowResource: "high", SelfStatePath: statePath, Now: now}
			},
			want: []string{"resource_risk_blocks_phase"},
			verify: func(t *testing.T, result map[string]any) {
				if !validationMatrixHasIssue(result, func(issue map[string]any) bool {
					return issue["code"] == "resource_risk_blocks_phase" && issue["phase"] == "host-provider-smoke"
				}) {
					t.Fatalf("missing high-phase risk issue: %#v", result["issues"])
				}
			},
		},
		{
			name:          "run-all rejects phase run mode conflicts before commands",
			writeExpected: true,
			options: func(root string, packageJSONPath string) ValidationMatrixOptions {
				return ValidationMatrixOptions{Root: root, PackageJSONPath: packageJSONPath, Phase: "lightweight", Run: true, RunAll: true, Now: now}
			},
			want: []string{"run_mode_conflict"},
		},
		{
			name: "missing matrix package script fails before phase execution",
			mutatePackage: func(manifest map[string]any) {
				delete(manifest["scripts"].(map[string]any), "check:client-config")
			},
			writeExpected: true,
			want:          []string{"missing_package_script"},
		},
		{
			name: "unclassified package script fails before phase execution",
			mutatePackage: func(manifest map[string]any) {
				manifest["scripts"].(map[string]any)["smoke:unclassified"] = "go version"
			},
			writeExpected: true,
			want:          []string{"unclassified_package_script"},
			verify: func(t *testing.T, result map[string]any) {
				if !validationMatrixHasIssue(result, func(issue map[string]any) bool {
					return issue["code"] == "unclassified_package_script" && slices.Contains(validationMatrixStringSlice(issue["scripts"]), "smoke:unclassified")
				}) {
					t.Fatalf("missing smoke:unclassified detail: %#v", result["issues"])
				}
			},
		},
		{
			name: "missing supporting package script fails before phase execution",
			mutatePackage: func(manifest map[string]any) {
				delete(manifest["scripts"].(map[string]any), "smoke:performance")
			},
			writeExpected: true,
			want:          []string{"missing_supporting_package_script"},
		},
		{
			name: "untracked check script file fails before phase execution",
			mutatePackage: func(manifest map[string]any) {
				manifest["scripts"].(map[string]any)["check:workspace"] = "node scripts/untracked-check.mjs"
			},
			writeExpected: true,
			want:          []string{"untracked_check_script_file"},
			verify: func(t *testing.T, result map[string]any) {
				if !validationMatrixHasIssue(result, func(issue map[string]any) bool {
					for _, reference := range validationMatrixMapSlice(issue["references"]) {
						if reference["scriptName"] == "check:workspace" && reference["path"] == "scripts/untracked-check.mjs" {
							return true
						}
					}
					return false
				}) {
					t.Fatalf("missing untracked reference detail: %#v", result["issues"])
				}
			},
		},
		{
			name: "missing supporting package coverage fails",
			definition: func() ValidationMatrixDefinition {
				definition := DefaultValidationMatrixDefinition()
				for index := range definition.SupportingPackageScripts {
					if definition.SupportingPackageScripts[index].Script == "smoke:performance" {
						definition.SupportingPackageScripts[index].CoveredBy = []string{"smoke:missing-performance-coverage"}
					}
				}
				return definition
			},
			writeExpected: true,
			want:          []string{"supporting_package_script_coverage_missing"},
		},
		{
			name: "unreachable supporting package coverage fails",
			definition: func() ValidationMatrixDefinition {
				definition := DefaultValidationMatrixDefinition()
				for index := range definition.SupportingPackageScripts {
					if definition.SupportingPackageScripts[index].Script == "smoke:performance" {
						definition.SupportingPackageScripts[index].CoveredBy = []string{"smoke:agent-lifecycle"}
					}
				}
				return definition
			},
			writeExpected: true,
			want:          []string{"supporting_package_script_coverage_unreachable"},
		},
		{
			name: "insufficient supporting package coverage resource class fails",
			definition: func() ValidationMatrixDefinition {
				definition := DefaultValidationMatrixDefinition()
				for index := range definition.SupportingPackageScripts {
					if definition.SupportingPackageScripts[index].Script == "smoke:performance" {
						definition.SupportingPackageScripts[index].CoveredBy = []string{"smoke"}
					}
				}
				return definition
			},
			writeExpected: true,
			want:          []string{"supporting_package_script_coverage_resource_class_insufficient"},
		},
		{
			name: "matrix phase package script mismatch fails",
			mutatePackage: func(manifest map[string]any) {
				manifest["scripts"].(map[string]any)["check:core-smoke"] = "go -C native\\go run ./cmd/windows-control-dev validation-matrix-check --phase lightweight --run --allow-resource medium"
			},
			writeExpected: true,
			want:          []string{"phase_script_mismatch"},
		},
		{
			name: "matrix aggregate package script mismatch fails",
			mutatePackage: func(manifest map[string]any) {
				manifest["scripts"].(map[string]any)["check:all"] = "go -C native\\go run ./cmd/windows-control-dev validation-matrix-check --run-all --allow-resource medium"
			},
			writeExpected: true,
			want:          []string{"aggregate_script_mismatch"},
		},
		{
			name: "unreachable track acceptance command fails",
			definition: func() ValidationMatrixDefinition {
				definition := DefaultValidationMatrixDefinition()
				definition.Tracks[len(definition.Tracks)-1].Acceptance = append(definition.Tracks[len(definition.Tracks)-1].Acceptance, "check:unreachable-acceptance")
				return definition
			},
			mutatePackage: func(manifest map[string]any) {
				manifest["scripts"].(map[string]any)["check:unreachable-acceptance"] = "go version"
			},
			writeExpected: true,
			want:          []string{"acceptance_command_unreachable"},
		},
		{
			name: "duplicate track and phase ids fail",
			definition: func() ValidationMatrixDefinition {
				definition := DefaultValidationMatrixDefinition()
				definition.Tracks[len(definition.Tracks)-1].ID = definition.Tracks[1].ID
				definition.ValidationPhases[len(definition.ValidationPhases)-1].ID = definition.ValidationPhases[2].ID
				return definition
			},
			writeExpected: true,
			want:          []string{"duplicate_track_id", "duplicate_phase_id"},
		},
		{
			name: "duplicate phase scripts fail",
			definition: func() ValidationMatrixDefinition {
				definition := DefaultValidationMatrixDefinition()
				definition.ValidationPhases[len(definition.ValidationPhases)-1].Script = definition.ValidationPhases[2].Script
				return definition
			},
			writeExpected: true,
			want:          []string{"duplicate_phase_script"},
		},
		{
			name: "duplicate phase commands fail",
			definition: func() ValidationMatrixDefinition {
				definition := DefaultValidationMatrixDefinition()
				definition.ValidationPhases[0].Commands = append(definition.ValidationPhases[0].Commands, "check:workspace")
				return definition
			},
			writeExpected: true,
			want:          []string{"duplicate_phase_command"},
		},
		{
			name: "missing protocol annotations marker fails",
			definition: func() ValidationMatrixDefinition {
				definition := DefaultValidationMatrixDefinition()
				for index := range definition.Tracks {
					if definition.Tracks[index].ID == "p1-mcp-protocol-contract" {
						definition.Tracks[index].DefaultBehavior = "Treat structuredContent, outputSchema, and error codes as protocol contract changes requiring unit, stdio smoke, and smoke-contract coverage."
					}
				}
				return definition
			},
			writeExpected: true,
			want:          []string{"track_default_behavior_marker_missing"},
		},
		{
			name: "missing expected validation script files fail",
			definition: func() ValidationMatrixDefinition {
				definition := baseDefinition
				definition.ExpectedScriptFiles = []string{"native/go/internal/devcheck/missing_validation_check.go"}
				return definition
			},
			writeExpected: false,
			want:          []string{"missing_script_file"},
			verify: func(t *testing.T, result map[string]any) {
				firstExpectedPath := "native/go/internal/devcheck/missing_validation_check.go"
				if !validationMatrixHasIssue(result, func(issue map[string]any) bool {
					return issue["code"] == "missing_script_file" && slices.Contains(validationMatrixStringSlice(issue["paths"]), firstExpectedPath)
				}) {
					t.Fatalf("missing expected script path %q in issues: %#v", firstExpectedPath, result["issues"])
				}
			},
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			definition := baseDefinition
			if tt.definition != nil {
				definition = tt.definition()
			}
			root, packageJSONPath := setupValidationMatrixRepo(t, tt.name, definition, tt.mutatePackage, tt.writeExpected)
			options := ValidationMatrixOptions{Root: root, PackageJSONPath: packageJSONPath, Definition: &definition, Now: now}
			if tt.options != nil {
				options = tt.options(root, packageJSONPath)
				options.Definition = &definition
				if options.Now.IsZero() {
					options.Now = now
				}
			}
			result := runValidationMatrixCheckForTest(t, options)
			if result["ok"] != tt.wantOK {
				t.Fatalf("ok = %#v, want %v; issues=%#v", result["ok"], tt.wantOK, result["issues"])
			}
			codes := validationMatrixIssueCodes(result)
			for _, code := range tt.want {
				if !slices.Contains(codes, code) {
					t.Fatalf("issue codes %v do not include %q; issues=%#v", codes, code, result["issues"])
				}
			}
			if tt.verify != nil {
				tt.verify(t, result)
			}
		})
	}
}

func TestValidationMatrixCheckContractDirectProcess(t *testing.T) {
	executable, err := os.Executable()
	if err != nil {
		t.Fatalf("resolve test executable: %v", err)
	}
	helperCommand := func(mode string) string {
		return fmt.Sprintf("\"%s\" -test.run=^TestValidationMatrixCommandHelper$ -- %s", executable, mode)
	}

	tests := []struct {
		name       string
		script     string
		wantStatus int
		wantError  string
		wantStdout string
	}{
		{name: "success", script: helperCommand("success"), wantStatus: 0, wantStdout: "direct-process-ok"},
		{name: "exit code", script: helperCommand("failure"), wantStatus: 7, wantError: "exit status 7"},
		{name: "workspace filter empty", script: helperCommand("no-projects"), wantStatus: 1, wantError: "workspace_filter_matched_no_projects"},
		{name: "shell operator rejected", script: "go version && go env", wantStatus: 1, wantError: "shell_operator_not_supported: &&"},
		{name: "attached shell operator rejected", script: "go version&&go env", wantStatus: 1, wantError: "shell_operator_not_supported: &&"},
		{name: "unterminated quote rejected", script: "go \"version", wantStatus: 1, wantError: "direct_command_parse_failed: unterminated quote"},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			result := validationRunPackageScript(t.TempDir(), map[string]string{"check:test": tt.script}, "check:test")
			if result["executionMode"] != "direct-process" {
				t.Fatalf("executionMode = %#v", result["executionMode"])
			}
			if validationMatrixInt(result["status"]) != tt.wantStatus {
				t.Fatalf("status = %#v, want %d; result=%#v", result["status"], tt.wantStatus, result)
			}
			if tt.wantError != "" && !strings.Contains(fmt.Sprint(result["error"]), tt.wantError) {
				t.Fatalf("error = %#v, want substring %q", result["error"], tt.wantError)
			}
			if tt.wantStdout != "" && !strings.Contains(fmt.Sprint(result["stdoutPreview"]), tt.wantStdout) {
				t.Fatalf("stdoutPreview = %#v, want substring %q", result["stdoutPreview"], tt.wantStdout)
			}
		})
	}
}

func TestValidationMatrixCommandHelper(t *testing.T) {
	separator := slices.Index(os.Args, "--")
	if separator < 0 || separator+1 >= len(os.Args) {
		return
	}
	switch os.Args[separator+1] {
	case "success":
		fmt.Println("direct-process-ok")
	case "failure":
		os.Exit(7)
	case "no-projects":
		fmt.Println("No projects matched the filters")
	}
}

func setupValidationMatrixRepo(t *testing.T, name string, definition ValidationMatrixDefinition, mutatePackage func(map[string]any), writeExpected bool) (string, string) {
	t.Helper()
	root := filepath.Join(t.TempDir(), filesystemSafeName(name))
	manifest := map[string]any{
		"name":    "validation-matrix-fixture",
		"private": true,
		"scripts": validationMatrixFixtureScripts(definition),
	}
	if mutatePackage != nil {
		mutatePackage(manifest)
	}
	packageJSONPath := filepath.Join(root, "package.json")
	writeJSON(t, packageJSONPath, manifest)
	if writeExpected {
		for _, path := range definition.ExpectedScriptFiles {
			writeText(t, filepath.Join(root, filepath.FromSlash(path)), "")
		}
	}
	return root, packageJSONPath
}

func validationMatrixFixtureScripts(definition ValidationMatrixDefinition) map[string]any {
	scripts := map[string]any{}
	for _, phase := range definition.ValidationPhases {
		command := fmt.Sprintf("go -C native\\go run ./cmd/windows-control-dev validation-matrix-check --phase %s --run", phase.ID)
		if validationResourceClassRanks[phase.ResourceClass] > validationResourceClassRanks["low"] {
			command += " --allow-resource " + phase.ResourceClass
		}
		scripts[phase.Script] = command
		for _, phaseCommand := range phase.Commands {
			if _, ok := scripts[phaseCommand]; !ok {
				scripts[phaseCommand] = "go version"
			}
		}
	}
	for _, entrypoint := range definition.AggregateValidationEntrypoint {
		scripts[entrypoint.Script] = "go -C native\\go run ./cmd/windows-control-dev validation-matrix-check --run-all --allow-resource " + entrypoint.ResourceClass
	}
	for _, entry := range definition.SupportingPackageScripts {
		if _, ok := scripts[entry.Script]; !ok {
			scripts[entry.Script] = "go version"
		}
	}
	return scripts
}

func writeValidationMatrixState(t *testing.T, path string, risk string, generatedAt time.Time) {
	t.Helper()
	payload := map[string]any{
		"generatedAt": generatedAt.Format(time.RFC3339Nano),
		"mode":        "PreHeavy",
		"memory": map[string]any{
			"risk":           risk,
			"freePhysicalGB": validationMatrixFreePhysicalGB(risk),
			"usedPercent":    validationMatrixUsedPercent(risk),
		},
		"registered": map[string]any{
			"running": 0,
		},
		"codexRelated": map[string]any{
			"unattributed": 0,
		},
		"requiredBehavior": []string{"self-test"},
	}
	text, err := json.Marshal(payload)
	if err != nil {
		t.Fatalf("marshal self-state: %v", err)
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatalf("mkdir %s: %v", filepath.Dir(path), err)
	}
	if err := os.WriteFile(path, append([]byte{0xEF, 0xBB, 0xBF}, text...), 0o644); err != nil {
		t.Fatalf("write %s: %v", path, err)
	}
}

func validationMatrixFreePhysicalGB(risk string) int {
	if risk == "ok" {
		return 16
	}
	return 2
}

func validationMatrixUsedPercent(risk string) int {
	if risk == "ok" {
		return 50
	}
	return 93
}

func runValidationMatrixCheckForTest(t *testing.T, options ValidationMatrixOptions) map[string]any {
	t.Helper()
	result := CheckValidationMatrix(options)
	payload, err := json.Marshal(result)
	if err != nil {
		t.Fatalf("validation matrix result must marshal as JSON: %v", err)
	}
	var decoded map[string]any
	if err := json.Unmarshal(payload, &decoded); err != nil {
		t.Fatalf("validation matrix output must unmarshal as JSON: %v", err)
	}
	return decoded
}

func validationMatrixIssueCodes(result map[string]any) []string {
	issues, _ := result["issues"].([]any)
	codes := make([]string, 0, len(issues))
	for _, item := range issues {
		issue, _ := item.(map[string]any)
		if code, ok := issue["code"].(string); ok {
			codes = append(codes, code)
		}
	}
	return codes
}

func validationMatrixHasIssue(result map[string]any, predicate func(map[string]any) bool) bool {
	for _, issue := range validationMatrixMapSlice(result["issues"]) {
		if predicate(issue) {
			return true
		}
	}
	return false
}

func validationMatrixMapSliceHasString(result map[string]any, field string, key string, value string) bool {
	for _, item := range validationMatrixMapSlice(result[field]) {
		if item[key] == value {
			return true
		}
	}
	return false
}

func validationMatrixStringFieldContains(result map[string]any, field string, value string) bool {
	return slices.Contains(validationMatrixStringSlice(result[field]), value)
}

func validationMatrixTrackAcceptanceContains(result map[string]any, command string) bool {
	for _, track := range validationMatrixMapSlice(result["tracks"]) {
		if slices.Contains(validationMatrixStringSlice(track["acceptance"]), command) {
			return true
		}
	}
	return false
}

func validationMatrixMapSlice(value any) []map[string]any {
	items, _ := value.([]any)
	result := make([]map[string]any, 0, len(items))
	for _, item := range items {
		if entry, ok := item.(map[string]any); ok {
			result = append(result, entry)
		}
	}
	return result
}

func validationMatrixStringSlice(value any) []string {
	items, _ := value.([]any)
	result := make([]string, 0, len(items))
	for _, item := range items {
		if text, ok := item.(string); ok {
			result = append(result, text)
		}
	}
	return result
}

func validationMatrixSliceLength(value any) int {
	if items, ok := value.([]any); ok {
		return len(items)
	}
	return 0
}

func validationMatrixInt(value any) int {
	switch typed := value.(type) {
	case int:
		return typed
	case int64:
		return int(typed)
	case float64:
		return int(typed)
	default:
		return 0
	}
}
