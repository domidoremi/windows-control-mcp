package devcheck

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"testing"
)

type workspaceFixture struct {
	goMod      string
	entrypoint string
	extraFiles map[string]string
}

func TestWorkspaceCheckContract(t *testing.T) {
	tests := []struct {
		name   string
		mutate func(*workspaceFixture)
		wantOK bool
		want   []string
		verify func(t *testing.T, result WorkspaceResult)
	}{
		{
			name:   "complete Go-only workspace contract passes",
			wantOK: true,
			verify: func(t *testing.T, result WorkspaceResult) {
				if result.Architecture != "go-only" {
					t.Fatalf("architecture = %q, want go-only", result.Architecture)
				}
				if result.GoModule.ModulePath != expectedGoModulePath || result.GoModule.GoVersion != expectedGoVersion {
					t.Fatalf("unexpected goModule: %#v", result.GoModule)
				}
				if len(result.GoModulePaths) != 1 || result.GoModulePaths[0] != expectedGoModuleRelativePath || len(result.NonGoSourcePaths) != 0 || len(result.RuntimeMigrationMarkers) != 0 {
					t.Fatalf("unexpected Go-only source boundary: %#v", result)
				}
				if !result.ClientEntrypoint.Valid || result.NativeHandlers.CatalogToolCount != result.NativeHandlers.HandlerCount {
					t.Fatalf("unexpected Go runtime boundary: %#v", result)
				}
			},
		},
		{
			name: "missing Go module fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.goMod = ""
			},
			want: []string{"go_module_missing"},
		},
		{
			name: "malformed Go module fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.goMod = "module " + expectedGoModulePath + "\n"
			},
			want: []string{"go_module_parse_failed"},
		},
		{
			name: "Go module path mismatch fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.goMod = "module example.com/legacy\n\ngo " + expectedGoVersion + "\n"
			},
			want: []string{"go_module_path_mismatch"},
		},
		{
			name: "Go version mismatch fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.goMod = "module " + expectedGoModulePath + "\n\ngo 1.25\n"
			},
			want: []string{"go_version_mismatch"},
		},
		{
			name: "Node package manifest fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.extraFiles["package.json"] = "{}\n"
			},
			want: []string{"legacy_workspace_path_present"},
		},
		{
			name: "pnpm workspace files fail",
			mutate: func(fixture *workspaceFixture) {
				fixture.extraFiles["pnpm-lock.yaml"] = "lockfileVersion: '9.0'\n"
				fixture.extraFiles["pnpm-workspace.yaml"] = "packages: []\n"
			},
			want: []string{"legacy_workspace_path_present"},
		},
		{
			name: "archived package directory fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.extraFiles["packages/core/package.json"] = "{}\n"
			},
			want: []string{"legacy_workspace_path_present"},
		},
		{
			name: "external script directory fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.extraFiles["scripts/legacy.txt"] = "legacy\n"
			},
			want: []string{"legacy_workspace_path_present"},
		},
		{
			name: "Node modules directory fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.extraFiles["node_modules/.modules.yaml"] = "legacy\n"
			},
			want: []string{"legacy_workspace_path_present"},
		},
		{
			name: "nested Go module fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.extraFiles["tools/legacy/go.mod"] = "module example.com/legacy\n\ngo " + expectedGoVersion + "\n"
			},
			want: []string{"go_module_boundary_mismatch"},
		},
		{
			name: "non-Go implementation source fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.extraFiles["native/go/internal/core/legacy.ts"] = "export const legacy = true;\n"
			},
			want: []string{"non_go_source_present"},
		},
		{
			name: "runtime migration marker fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.extraFiles["native/go/internal/core/runtime.go"] = "package core\nvar runtimeStatus = \"not-ported\"\n"
			},
			want: []string{"runtime_migration_status_present"},
		},
		{
			name: "missing native Go client entrypoint fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.entrypoint = ""
			},
			want: []string{"client_entrypoint_invalid"},
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			repoPath := setupWorkspace(t, tt.name, tt.mutate)
			result := runWorkspaceCheck(t, repoPath)
			if result.OK != tt.wantOK {
				t.Fatalf("ok = %v, want %v; issues=%#v", result.OK, tt.wantOK, result.Issues)
			}
			codes := issueCodes(result)
			for _, code := range tt.want {
				if !slices.Contains(codes, code) {
					t.Fatalf("issue codes %v do not include %q; issues=%#v", codes, code, result.Issues)
				}
			}
			if tt.verify != nil {
				tt.verify(t, result)
			}
		})
	}
}

func TestFindRepoRootUsesGoModuleBoundary(t *testing.T) {
	root := setupWorkspace(t, "root detection", nil)
	nested := filepath.Join(root, "native", "go", "internal", "devcheck")
	if err := os.MkdirAll(nested, 0o755); err != nil {
		t.Fatalf("mkdir nested root: %v", err)
	}
	actual, ok := findRepoRoot(nested)
	if !ok || actual != root {
		t.Fatalf("findRepoRoot(%q) = %q, %v; want %q, true", nested, actual, ok, root)
	}
}

func setupWorkspace(t *testing.T, name string, mutate func(*workspaceFixture)) string {
	t.Helper()
	repoPath := filepath.Join(t.TempDir(), filesystemSafeName(name))
	fixture := workspaceFixture{
		goMod:      "module " + expectedGoModulePath + "\n\ngo " + expectedGoVersion + "\n",
		entrypoint: "package main\nfunc main() { server := mcpstdio.New(nil, nil, nil); _ = server.Serve() }\n",
		extraFiles: map[string]string{},
	}
	if mutate != nil {
		mutate(&fixture)
	}
	if fixture.goMod != "" {
		writeText(t, filepath.Join(repoPath, "native", "go", "go.mod"), fixture.goMod)
	}
	if fixture.entrypoint != "" {
		writeText(t, filepath.Join(repoPath, filepath.FromSlash(expectedClientEntrypointPath)), fixture.entrypoint)
	}
	for path, text := range fixture.extraFiles {
		writeText(t, filepath.Join(repoPath, path), text)
	}
	return repoPath
}

func runWorkspaceCheck(t *testing.T, repoPath string) WorkspaceResult {
	t.Helper()
	result := CheckWorkspace(repoPath)
	payload, err := json.Marshal(result)
	if err != nil {
		t.Fatalf("workspace check result must marshal as JSON: %v", err)
	}
	var decoded WorkspaceResult
	if err := json.Unmarshal(payload, &decoded); err != nil {
		t.Fatalf("workspace check output must unmarshal as JSON: %v", err)
	}
	return decoded
}

func issueCodes(result WorkspaceResult) []string {
	codes := make([]string, 0, len(result.Issues))
	for _, issue := range result.Issues {
		if code, ok := issue["code"].(string); ok {
			codes = append(codes, code)
		}
	}
	return codes
}

func writeJSON(t *testing.T, path string, value any) {
	t.Helper()
	payload, err := json.MarshalIndent(value, "", "  ")
	if err != nil {
		t.Fatalf("marshal %s: %v", path, err)
	}
	writeText(t, path, string(payload)+"\n")
}

func writeText(t *testing.T, path string, text string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatalf("mkdir %s: %v", filepath.Dir(path), err)
	}
	if err := os.WriteFile(path, []byte(text), 0o644); err != nil {
		t.Fatalf("write %s: %v", path, err)
	}
}

func filesystemSafeName(value string) string {
	output := []rune(value)
	for index, char := range output {
		switch char {
		case ' ', ':', '/', '\\':
			output[index] = '-'
		}
	}
	return string(output)
}
