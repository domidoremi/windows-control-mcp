package devcheck

import (
	"encoding/json"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestReadmeCommandCheckContract(t *testing.T) {
	tests := []struct {
		name   string
		mutate func(*readmeCommandFixture)
		wantOK bool
		want   []string
		verify func(t *testing.T, result map[string]any)
	}{
		{
			name:   "valid synchronized README command sets pass",
			wantOK: true,
			verify: func(t *testing.T, result map[string]any) {
				if validationMatrixSliceLength(result["readmes"]) != 3 {
					t.Fatalf("readmes = %#v, want three entries", result["readmes"])
				}
				if validationMatrixSliceLength(result["requiredReadmeCommands"]) == 0 {
					t.Fatalf("requiredReadmeCommands must not be empty")
				}
			},
		},
		{
			name: "unknown README task command fails",
			mutate: func(fixture *readmeCommandFixture) {
				fixture.commandsByReadme["README.md"] = append(fixture.commandsByReadme["README.md"], "check:typo")
			},
			want: []string{"unknown_readme_command"},
		},
		{
			name: "localized README command mismatch fails",
			mutate: func(fixture *readmeCommandFixture) {
				fixture.commandsByReadme["README.ja.md"] = removeString(fixture.commandsByReadme["README.ja.md"], "check:workspace")
			},
			want: []string{"readme_command_set_mismatch"},
		},
		{
			name: "required command missing from all READMEs fails",
			mutate: func(fixture *readmeCommandFixture) {
				for file, commands := range fixture.commandsByReadme {
					fixture.commandsByReadme[file] = removeString(commands, "check:readme-commands")
				}
			},
			want: []string{"missing_required_readme_command"},
			verify: func(t *testing.T, result map[string]any) {
				if !validationMatrixHasIssue(result, func(issue map[string]any) bool {
					return issue["code"] == "missing_required_readme_command" && slices.Contains(validationMatrixStringSlice(issue["commands"]), "check:readme-commands")
				}) {
					t.Fatalf("missing required command detail: %#v", result["issues"])
				}
			},
		},
		{
			name: "required README prose marker missing fails",
			mutate: func(fixture *readmeCommandFixture) {
				fixture.proseByReadme["README.md"] = strings.ReplaceAll(fixture.proseByReadme["README.md"], "legacy_workspace_surface_tracked", "legacy_surface_tracked")
			},
			want: []string{"missing_required_readme_prose"},
		},
		{
			name: "matrix describe missing tracks fails",
			mutate: func(fixture *readmeCommandFixture) {
				delete(fixture.matrixDescription, "tracks")
			},
			want: []string{"validation_matrix_describe_missing_tracks"},
		},
		{
			name: "matrix describe missing summary fails",
			mutate: func(fixture *readmeCommandFixture) {
				delete(fixture.matrixDescription, "summary")
			},
			want: []string{"validation_matrix_describe_missing_summary"},
		},
		{
			name: "matrix describe task classification missing role fails",
			mutate: func(fixture *readmeCommandFixture) {
				classifications := validationMatrixMapSlice(fixture.matrixDescription["taskClassifications"])
				delete(classifications[0], "classification")
				fixture.matrixDescription["taskClassifications"] = classifications
			},
			want: []string{"validation_matrix_describe_task_classification_missing_role"},
		},
		{
			name: "matrix describe duplicate task classification fails",
			mutate: func(fixture *readmeCommandFixture) {
				classifications := validationMatrixMapSlice(fixture.matrixDescription["taskClassifications"])
				classifications = append(classifications, classifications[0])
				fixture.matrixDescription["taskClassifications"] = classifications
			},
			want: []string{"validation_matrix_describe_duplicate_task_classification"},
		},
		{
			name: "matrix describe unknown task classification fails",
			mutate: func(fixture *readmeCommandFixture) {
				classifications := validationMatrixMapSlice(fixture.matrixDescription["taskClassifications"])
				classifications[0]["task"] = "missing-task"
				fixture.matrixDescription["taskClassifications"] = classifications
			},
			want: []string{"validation_matrix_describe_unknown_task_classification"},
		},
		{
			name: "matrix describe resource policy mismatch fails",
			mutate: func(fixture *readmeCommandFixture) {
				resourcePolicy := fixture.matrixDescription["resourcePolicy"].(map[string]any)
				resourcePolicy["selfStateMaxAgeSeconds"] = 300
			},
			want: []string{"validation_matrix_describe_resource_policy_mismatch"},
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newReadmeCommandFixture(t, tt.name)
			if tt.mutate != nil {
				tt.mutate(fixture)
			}
			root := fixture.write(t)
			result := runReadmeCommandCheckForTest(t, ReadmeCommandOptions{
				Root:              root,
				MatrixDescription: fixture.matrixDescription,
			})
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

type readmeCommandFixture struct {
	name              string
	definition        ValidationMatrixDefinition
	commandsByReadme  map[string][]string
	proseByReadme     map[string]string
	matrixDescription map[string]any
}

func newReadmeCommandFixture(t *testing.T, name string) *readmeCommandFixture {
	t.Helper()
	definition := DefaultValidationMatrixDefinition()
	tasks := DefaultTaskDefinitions()
	commands := readmeRequiredCommandsForDefinition(definition)
	prose := readmeCommandFixtureProse()
	matrixRoot := filepath.Join(t.TempDir(), "matrix")
	matrixDescription := readmeMapFromValue(CheckValidationMatrix(ValidationMatrixOptions{
		Root:       matrixRoot,
		Tasks:      tasks,
		Describe:   true,
		Definition: &definition,
	}))
	return &readmeCommandFixture{
		name:       name,
		definition: definition,
		commandsByReadme: map[string][]string{
			"README.md":       append([]string{}, commands...),
			"README.zh-CN.md": append([]string{}, commands...),
			"README.ja.md":    append([]string{}, commands...),
		},
		proseByReadme: map[string]string{
			"README.md":       prose,
			"README.zh-CN.md": prose,
			"README.ja.md":    prose,
		},
		matrixDescription: matrixDescription,
	}
}

func (fixture *readmeCommandFixture) write(t *testing.T) string {
	t.Helper()
	root := filepath.Join(t.TempDir(), filesystemSafeName(fixture.name))
	for file, commands := range fixture.commandsByReadme {
		writeText(t, filepath.Join(root, file), readmeCommandFixtureText(commands, fixture.proseByReadme[file]))
	}
	return root
}

func readmeRequiredCommandsForDefinition(definition ValidationMatrixDefinition) []string {
	commands := append([]string{}, readmeBaseRequiredCommands...)
	commands = append(commands, validationPhaseTasks(definition.ValidationPhases)...)
	commands = append(commands, validationAggregateTasks(definition.AggregateValidationEntrypoint)...)
	commands = append(commands, validationTrackAcceptanceCommands(definition.Tracks)...)
	return validationUniqueSorted(commands)
}

func readmeCommandFixtureText(commands []string, prose string) string {
	lines := []string{"# README", "", prose, "", "```console"}
	for _, command := range commands {
		lines = append(lines, "go -C native\\go run ./cmd/windows-control-dev task "+command)
	}
	lines = append(lines, "```", "")
	return strings.Join(lines, "\n")
}

func readmeCommandFixtureProse() string {
	return strings.Join([]string{
		"`check:validation-matrix` returns summary counts, the matrix summary contract, taskRegistry evidence, task classification, unclassified tasks, reachable validation coverage, and sufficient resource coverage.",
		"`check:validation-matrix --describe` exposes the runnable resource policy, uses direct-process execution, rejects invalid task definitions as invalid_task_definition, and returns `resource_state_stale` for stale evidence.",
		"`check:workspace` validates the Go-only workspace at the native/go/go.mod module boundary, returns goModulePaths, nonGoSourcePaths, runtimeMigrationMarkers, nativeHandlers, and clientEntrypoint, and rejects legacy workspace metadata or external script surfaces as legacy_workspace_path_present, module drift as go_module_boundary_mismatch, source drift as non_go_source_present, runtime markers as runtime_migration_status_present, handler drift as catalog_handler_mismatch, and invalid entrypoints as client_entrypoint_invalid.",
		"`check:smoke-contract` validates structuredContent parity, outputSchema stability, annotations, validation_failed error-code evidence, and internal_error adapter failure coverage.",
		"`smoke:install-rollback` validates clientTarget metadata, sessionReloadRequired diagnostics, codex-toml target diagnostics, runtime process diagnostics from win32-native-process-snapshot, sessionReadinessStatus diagnostics, processPreviewLimit diagnostics, runtimeProcessListTruncated diagnostics, launcherProcessListTruncated diagnostics, warningCount diagnostics, duplicate runtime process diagnostics, currentSessionToolListInspected=false boundary evidence, --client-tool-list-json client-surface-required-tools-observed evidence, currentSessionToolListRequiredTools, currentSessionToolListMissingTools, currentSessionToolListNamespaceObserved, go-command-unresolved diagnostics, restore-go-entrypoint diagnostics, missing-entry diagnostics, server-entry-invalid diagnostics, and strict-mode non-zero failure behavior.",
		"`check:agent-readiness` validates agent integration readiness markers for agent decision stdio simulation, capabilities.list, provider.health, evidenceLevel, maxOutputTokens, recoverySummary, dry-run plan gates, expectedPlanId, and idempotencyKey.",
		"`check:workflow-recovery-contract` validates workflow.run expectedPlanId, idempotencyKey, recoveryPatches, and innerRecoveryWorkflowInputPatches contract markers.",
		"`check:provider-host-contract` validates provider.health, windows-host, DOM, Maa, captureReliable, and fallbackRequired contract markers.",
		"`check:publication` returns trackedDocs, trackedInternalPaths, ignoredPaths, goModuleBoundary, goModulePaths, nonGoSourcePaths, runtimeMigrationMarkers, nativeHandlers, clientEntrypoint, and legacyWorkspacePaths while rejecting legacy_workspace_surface_tracked, non_go_source_tracked, runtime_migration_status_tracked, and client_entrypoint_not_tracked.",
	}, "\n")
}

func runReadmeCommandCheckForTest(t *testing.T, options ReadmeCommandOptions) map[string]any {
	t.Helper()
	result := CheckReadmeCommands(options)
	payload, err := json.Marshal(result)
	if err != nil {
		t.Fatalf("readme command result must marshal as JSON: %v", err)
	}
	var decoded map[string]any
	if err := json.Unmarshal(payload, &decoded); err != nil {
		t.Fatalf("readme command output must unmarshal as JSON: %v", err)
	}
	return decoded
}

func removeString(values []string, remove string) []string {
	result := []string{}
	for _, value := range values {
		if value != remove {
			result = append(result, value)
		}
	}
	return result
}
