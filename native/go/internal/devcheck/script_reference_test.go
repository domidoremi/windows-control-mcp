package devcheck

import (
	"encoding/json"
	"path/filepath"
	"slices"
	"testing"
)

func TestScriptReferenceCheckContract(t *testing.T) {
	tests := []struct {
		name      string
		mutate    func(*scriptReferenceFixture)
		wantOK    bool
		want      []string
		wantIssue func(Issue) bool
		verify    func(t *testing.T, result ScriptReferenceResult)
	}{
		{
			name:   "valid package script references pass",
			wantOK: true,
			verify: func(t *testing.T, result ScriptReferenceResult) {
				if result.CheckedReferenceCount != 24 {
					t.Fatalf("checkedReferenceCount = %d, want 24; references=%#v", result.CheckedReferenceCount, result.CheckedReferences)
				}
				for _, expectation := range []struct {
					script string
					path   string
				}{
					{"chain:ok", "scripts/chained.mjs"},
					{"exec:ok", "scripts/exec-check.mjs"},
					{"exec:filter-path", "packages/core/scripts/package-filter-exec.mjs"},
					{"exec:filter-name", "packages/core/scripts/package-filter-name-exec.mjs"},
					{"exec:dir-short", "packages/core/scripts/package-dir-exec.mjs"},
					{"exec:dir-long", "packages/core/scripts/package-dir-long-exec.mjs"},
					{"exec:dir-inline", "packages/core/scripts/package-dir-inline-exec.mjs"},
					{"ps-command:node", "scripts/powershell-command.mjs"},
					{"ps-command:file", "scripts/command-install.ps1"},
					{"test", "scripts/go-test-native.cmd"},
					{"start:agent", "scripts/windows-control-agent-native.cmd"},
					{"packages/core:package-check", "packages/core/scripts/package-check.mjs"},
					{"packages/core:build", "packages/core/scripts/package-build.mjs"},
					{"packages/core:package-exec", "packages/core/scripts/package-exec.mjs"},
					{"packages/core:package-command", "packages/core/scripts/package-command.mjs"},
				} {
					if !scriptReferenceHasPath(result, expectation.script, expectation.path) {
						t.Fatalf("missing checked reference script=%q path=%q; references=%#v", expectation.script, expectation.path, result.CheckedReferences)
					}
				}
				for _, expectation := range []struct {
					script      string
					scope       string
					packageDir  string
					packageName string
					referenced  string
				}{
					{"run:dir-short", "package", "core", "", "package-check"},
					{"run:dir-long", "package", "", "@fixture/core", "package-check"},
					{"run:dir-inline", "package", "", "@fixture/core", "package-check"},
				} {
					if !scriptReferenceHasPackageScript(result, expectation.script, expectation.scope, expectation.packageDir, expectation.packageName, expectation.referenced) {
						t.Fatalf("missing package-script reference %#v; references=%#v", expectation, result.CheckedReferences)
					}
				}
			},
		},
		{
			name: "missing node script file fails",
			mutate: func(fixture *scriptReferenceFixture) {
				delete(fixture.files, "scripts/smoke.mjs")
			},
			want: []string{"script_reference_missing"},
		},
		{
			name: "missing chained node script file fails",
			mutate: func(fixture *scriptReferenceFixture) {
				delete(fixture.files, "scripts/chained.mjs")
			},
			want: []string{"script_reference_missing"},
			wantIssue: func(issue Issue) bool {
				return issue["scriptName"] == "chain:ok" && issue["path"] == "scripts/chained.mjs"
			},
		},
		{
			name: "missing pnpm exec node script file fails",
			mutate: func(fixture *scriptReferenceFixture) {
				delete(fixture.files, "scripts/exec-check.mjs")
			},
			want: []string{"script_reference_missing"},
			wantIssue: func(issue Issue) bool {
				return issue["scriptName"] == "exec:ok" && issue["path"] == "scripts/exec-check.mjs"
			},
		},
		{
			name: "missing filtered pnpm exec path node script file fails",
			mutate: func(fixture *scriptReferenceFixture) {
				delete(fixture.files, "packages/core/scripts/package-filter-exec.mjs")
			},
			want: []string{"script_reference_missing"},
			wantIssue: func(issue Issue) bool {
				return issue["scriptName"] == "exec:filter-path" && issue["path"] == "packages/core/scripts/package-filter-exec.mjs"
			},
		},
		{
			name: "missing filtered pnpm exec package-name node script file fails",
			mutate: func(fixture *scriptReferenceFixture) {
				delete(fixture.files, "packages/core/scripts/package-filter-name-exec.mjs")
			},
			want: []string{"script_reference_missing"},
			wantIssue: func(issue Issue) bool {
				return issue["scriptName"] == "exec:filter-name" && issue["path"] == "packages/core/scripts/package-filter-name-exec.mjs"
			},
		},
		{
			name: "missing pnpm -C exec node script file fails",
			mutate: func(fixture *scriptReferenceFixture) {
				delete(fixture.files, "packages/core/scripts/package-dir-exec.mjs")
			},
			want: []string{"script_reference_missing"},
			wantIssue: func(issue Issue) bool {
				return issue["scriptName"] == "exec:dir-short" && issue["path"] == "packages/core/scripts/package-dir-exec.mjs"
			},
		},
		{
			name: "missing pnpm --dir exec node script file fails",
			mutate: func(fixture *scriptReferenceFixture) {
				delete(fixture.files, "packages/core/scripts/package-dir-long-exec.mjs")
			},
			want: []string{"script_reference_missing"},
			wantIssue: func(issue Issue) bool {
				return issue["scriptName"] == "exec:dir-long" && issue["path"] == "packages/core/scripts/package-dir-long-exec.mjs"
			},
		},
		{
			name: "missing pnpm --dir= exec node script file fails",
			mutate: func(fixture *scriptReferenceFixture) {
				delete(fixture.files, "packages/core/scripts/package-dir-inline-exec.mjs")
			},
			want: []string{"script_reference_missing"},
			wantIssue: func(issue Issue) bool {
				return issue["scriptName"] == "exec:dir-inline" && issue["path"] == "packages/core/scripts/package-dir-inline-exec.mjs"
			},
		},
		{
			name: "missing pnpm -C package script reference fails",
			mutate: func(fixture *scriptReferenceFixture) {
				delete(fixture.workspacePackageScripts("core"), "package-check")
			},
			want: []string{"package_script_reference_missing"},
			wantIssue: func(issue Issue) bool {
				return issue["scriptName"] == "run:dir-short" && issue["scope"] == "package" && issue["packageDir"] == "core" && issue["referencedScript"] == "package-check"
			},
		},
		{
			name: "missing PowerShell command node script file fails",
			mutate: func(fixture *scriptReferenceFixture) {
				delete(fixture.files, "scripts/powershell-command.mjs")
			},
			want: []string{"script_reference_missing"},
			wantIssue: func(issue Issue) bool {
				return issue["scriptName"] == "ps-command:node" && issue["path"] == "scripts/powershell-command.mjs"
			},
		},
		{
			name: "missing PowerShell command script file fails",
			mutate: func(fixture *scriptReferenceFixture) {
				delete(fixture.files, "scripts/command-install.ps1")
			},
			want: []string{"script_reference_missing"},
			wantIssue: func(issue Issue) bool {
				return issue["scriptName"] == "ps-command:file" && issue["path"] == "scripts/command-install.ps1"
			},
		},
		{
			name: "missing chained PowerShell script file fails",
			mutate: func(fixture *scriptReferenceFixture) {
				fixture.rootScripts()["chain:powershell"] = "node scripts/smoke.mjs && powershell -NoProfile -ExecutionPolicy Bypass -File scripts/chained-install.ps1"
			},
			want: []string{"script_reference_missing"},
			wantIssue: func(issue Issue) bool {
				return issue["scriptName"] == "chain:powershell" && issue["path"] == "scripts/chained-install.ps1"
			},
		},
		{
			name: "missing PowerShell script file fails",
			mutate: func(fixture *scriptReferenceFixture) {
				delete(fixture.files, "scripts/install-dev.ps1")
			},
			want: []string{"script_reference_missing"},
		},
		{
			name: "missing workspace package node script file fails",
			mutate: func(fixture *scriptReferenceFixture) {
				delete(fixture.files, "packages/core/scripts/package-check.mjs")
			},
			want: []string{"script_reference_missing"},
			wantIssue: func(issue Issue) bool {
				return issue["scriptName"] == "packages/core:package-check" && issue["path"] == "packages/core/scripts/package-check.mjs"
			},
		},
		{
			name: "missing workspace package pnpm exec node script file fails",
			mutate: func(fixture *scriptReferenceFixture) {
				delete(fixture.files, "packages/core/scripts/package-exec.mjs")
			},
			want: []string{"script_reference_missing"},
			wantIssue: func(issue Issue) bool {
				return issue["scriptName"] == "packages/core:package-exec" && issue["path"] == "packages/core/scripts/package-exec.mjs"
			},
		},
		{
			name: "missing workspace package PowerShell command node script file fails",
			mutate: func(fixture *scriptReferenceFixture) {
				delete(fixture.files, "packages/core/scripts/package-command.mjs")
			},
			want: []string{"script_reference_missing"},
			wantIssue: func(issue Issue) bool {
				return issue["scriptName"] == "packages/core:package-command" && issue["path"] == "packages/core/scripts/package-command.mjs"
			},
		},
		{
			name: "missing package script reference fails",
			mutate: func(fixture *scriptReferenceFixture) {
				fixture.rootScripts()["check:all"] = "corepack pnpm check:missing"
			},
			want: []string{"package_script_reference_missing"},
		},
		{
			name: "root package script cannot borrow workspace-only script name",
			mutate: func(fixture *scriptReferenceFixture) {
				fixture.rootScripts()["check:workspace-only"] = "corepack pnpm workspace-only"
			},
			want: []string{"package_script_reference_missing"},
			wantIssue: func(issue Issue) bool {
				return issue["scope"] == "root" && issue["existsInWorkspace"] == true
			},
		},
		{
			name: "outside root script reference fails",
			mutate: func(fixture *scriptReferenceFixture) {
				fixture.rootScripts()["smoke"] = "node ../outside.mjs"
			},
			want: []string{"script_reference_outside_root"},
		},
		{
			name: "outside root pnpm working directory fails",
			mutate: func(fixture *scriptReferenceFixture) {
				fixture.rootScripts()["exec:outside-dir"] = "corepack pnpm -C ../outside exec node scripts/exec-check.mjs"
			},
			want: []string{"pnpm_dir_outside_root"},
		},
		{
			name: "outside root inline pnpm working directory fails",
			mutate: func(fixture *scriptReferenceFixture) {
				fixture.rootScripts()["exec:outside-dir-inline"] = "corepack pnpm --dir=../outside exec node scripts/exec-check.mjs"
			},
			want: []string{"pnpm_dir_outside_root"},
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			repoPath := setupScriptReferenceRepo(t, tt.name, tt.mutate)
			result := runScriptReferenceCheck(t, repoPath)
			if result.OK != tt.wantOK {
				t.Fatalf("ok = %v, want %v; issues=%#v", result.OK, tt.wantOK, result.Issues)
			}
			codes := scriptReferenceIssueCodes(result)
			for _, code := range tt.want {
				if !slices.Contains(codes, code) {
					t.Fatalf("issue codes %v do not include %q; issues=%#v", codes, code, result.Issues)
				}
			}
			if tt.wantIssue != nil && !scriptReferenceIssueMatches(result, tt.wantIssue) {
				t.Fatalf("expected matching issue; issues=%#v", result.Issues)
			}
			if tt.verify != nil {
				tt.verify(t, result)
			}
		})
	}
}

type scriptReferenceFixture struct {
	packageJSON       map[string]any
	files             map[string]bool
	workspacePackages map[string]map[string]any
}

func newScriptReferenceFixture() *scriptReferenceFixture {
	fixture := &scriptReferenceFixture{
		packageJSON: map[string]any{
			"name":    "fixture",
			"private": true,
			"scripts": map[string]any{
				"smoke":               "node scripts/smoke.mjs",
				"check:client-config": "node scripts/check-client-config.mjs",
				"check:all":           "corepack pnpm smoke",
				"build:workspace":     "corepack pnpm -r --workspace-concurrency=1 --filter ./packages/* build",
				"install:dev":         "powershell -NoProfile -ExecutionPolicy Bypass -File scripts/install-dev.ps1",
				"chain:ok":            "node scripts/smoke.mjs && node scripts/chained.mjs",
				"exec:ok":             "corepack pnpm exec node scripts/exec-check.mjs",
				"exec:filter-path":    "corepack pnpm --filter ./packages/core exec node scripts/package-filter-exec.mjs",
				"exec:filter-name":    "corepack pnpm --filter @fixture/core exec node scripts/package-filter-name-exec.mjs",
				"exec:dir-short":      "corepack pnpm -C packages/core exec node scripts/package-dir-exec.mjs",
				"exec:dir-long":       "corepack pnpm --dir packages/core exec node scripts/package-dir-long-exec.mjs",
				"exec:dir-inline":     "corepack pnpm --dir=packages/core exec node scripts/package-dir-inline-exec.mjs",
				"run:dir-short":       "corepack pnpm -C packages/core package-check",
				"run:dir-long":        "corepack pnpm --dir packages/core run package-check",
				"run:dir-inline":      "corepack pnpm --dir=packages/core run package-check",
				"ps-command:node":     `powershell -NoProfile -Command "node scripts/powershell-command.mjs"`,
				"ps-command:file":     `pwsh -NoProfile -Command "& scripts/command-install.ps1"`,
				"test":                `scripts\go-test-native.cmd`,
				"start:agent":         `scripts\windows-control-agent-native.cmd start`,
			},
		},
		files: map[string]bool{
			"scripts/smoke.mjs":                                  true,
			"scripts/chained.mjs":                                true,
			"scripts/exec-check.mjs":                             true,
			"scripts/go-test-native.cmd":                         true,
			"scripts/powershell-command.mjs":                     true,
			"scripts/check-client-config.mjs":                    true,
			"scripts/install-dev.ps1":                            true,
			"scripts/command-install.ps1":                        true,
			"scripts/windows-control-agent-native.cmd":           true,
			"packages/core/scripts/package-check.mjs":            true,
			"packages/core/scripts/package-exec.mjs":             true,
			"packages/core/scripts/package-filter-exec.mjs":      true,
			"packages/core/scripts/package-filter-name-exec.mjs": true,
			"packages/core/scripts/package-dir-exec.mjs":         true,
			"packages/core/scripts/package-dir-long-exec.mjs":    true,
			"packages/core/scripts/package-dir-inline-exec.mjs":  true,
			"packages/core/scripts/package-command.mjs":          true,
			"packages/core/scripts/package-build.mjs":            true,
		},
		workspacePackages: map[string]map[string]any{
			"core": {
				"name":    "@fixture/core",
				"private": false,
				"scripts": map[string]any{
					"build":           "node scripts/package-build.mjs",
					"workspace-only":  "echo workspace-only",
					"package-check":   "node scripts/package-check.mjs",
					"package-exec":    "corepack pnpm exec node scripts/package-exec.mjs",
					"package-command": `powershell -NoProfile -Command "node scripts/package-command.mjs"`,
				},
			},
		},
	}
	return fixture
}

func (fixture *scriptReferenceFixture) rootScripts() map[string]any {
	return fixture.packageJSON["scripts"].(map[string]any)
}

func (fixture *scriptReferenceFixture) workspacePackageScripts(packageDir string) map[string]any {
	return fixture.workspacePackages[packageDir]["scripts"].(map[string]any)
}

func setupScriptReferenceRepo(t *testing.T, name string, mutate func(*scriptReferenceFixture)) string {
	t.Helper()
	repoPath := filepath.Join(t.TempDir(), filesystemSafeName(name))
	fixture := newScriptReferenceFixture()
	if mutate != nil {
		mutate(fixture)
	}
	writeJSON(t, filepath.Join(repoPath, "package.json"), fixture.packageJSON)
	for packageDir, manifest := range fixture.workspacePackages {
		writeJSON(t, filepath.Join(repoPath, "packages", packageDir, "package.json"), manifest)
	}
	for file := range fixture.files {
		writeText(t, filepath.Join(repoPath, filepath.FromSlash(file)), "")
	}
	return repoPath
}

func runScriptReferenceCheck(t *testing.T, repoPath string) ScriptReferenceResult {
	t.Helper()
	result := CheckScriptReferences(repoPath)
	payload, err := json.Marshal(result)
	if err != nil {
		t.Fatalf("script reference result must marshal as JSON: %v", err)
	}
	var decoded ScriptReferenceResult
	if err := json.Unmarshal(payload, &decoded); err != nil {
		t.Fatalf("script reference output must unmarshal as JSON: %v", err)
	}
	return decoded
}

func scriptReferenceIssueCodes(result ScriptReferenceResult) []string {
	codes := make([]string, 0, len(result.Issues))
	for _, issue := range result.Issues {
		if code, ok := issue["code"].(string); ok {
			codes = append(codes, code)
		}
	}
	return codes
}

func scriptReferenceIssueMatches(result ScriptReferenceResult, predicate func(Issue) bool) bool {
	for _, issue := range result.Issues {
		if predicate(issue) {
			return true
		}
	}
	return false
}

func scriptReferenceHasPath(result ScriptReferenceResult, scriptName string, path string) bool {
	for _, reference := range result.CheckedReferences {
		if reference["scriptName"] == scriptName && reference["path"] == path {
			return true
		}
	}
	return false
}

func scriptReferenceHasPackageScript(result ScriptReferenceResult, scriptName string, scope string, packageDir string, packageName string, referenced string) bool {
	for _, reference := range result.CheckedReferences {
		if reference["scriptName"] != scriptName || reference["kind"] != "package-script" || reference["scope"] != scope || reference["script"] != referenced {
			continue
		}
		if packageDir != "" && reference["packageDir"] != packageDir {
			continue
		}
		if packageName != "" && reference["packageName"] != packageName {
			continue
		}
		return true
	}
	return false
}
