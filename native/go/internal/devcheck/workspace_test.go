package devcheck

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"testing"
)

type workspaceFixture struct {
	rootPackage     map[string]any
	packageManifest map[string]any
	workspaceText   string
	extraFiles      map[string]string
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
			name:   "complete Go-native workspace contract passes",
			wantOK: true,
			verify: func(t *testing.T, result WorkspaceResult) {
				if result.PackageCount != 1 {
					t.Fatalf("packageCount = %d, want 1", result.PackageCount)
				}
				if result.GoNativeWorkspace.BuildTsPresent {
					t.Fatalf("buildTsPresent = true, want false")
				}
			},
		},
		{
			name: "foreign lockfile fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.extraFiles["package-lock.json"] = "{}\n"
			},
			want: []string{"foreign_lockfile_present"},
		},
		{
			name: "package manager mismatch fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.rootPackage["packageManager"] = "npm@10.0.0"
			},
			want: []string{"package_manager_mismatch"},
		},
		{
			name: "node engine mismatch fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.rootPackage["engines"].(map[string]any)["node"] = ">=20"
			},
			want: []string{"node_engine_mismatch"},
		},
		{
			name: "workspace selector mismatch fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.workspaceText = "packages:\n  - \"packages/legacy\"\n"
			},
			want: []string{"workspace_pattern_mismatch"},
		},
		{
			name: "root external dependency fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.rootPackage["devDependencies"] = map[string]any{"left-pad": "1.3.0"}
			},
			want: []string{"root_dependency_present"},
		},
		{
			name: "root type mismatch fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.rootPackage["type"] = "commonjs"
			},
			want: []string{"root_package_type_mismatch"},
		},
		{
			name: "root TypeScript dependency fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.rootPackage["devDependencies"] = map[string]any{"typescript": "5.8.3"}
			},
			want: []string{"typescript_toolchain_dependency_present"},
		},
		{
			name: "root build:ts script fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.rootPackage["scripts"].(map[string]any)["build:ts"] = "node scripts/legacy-build.mjs"
			},
			want: []string{"typescript_build_script_present"},
		},
		{
			name: "root tsconfig fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.extraFiles["tsconfig.base.json"] = "{}\n"
			},
			want: []string{"typescript_config_present"},
		},
		{
			name: "workspace package version mismatch fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.packageManifest["version"] = "0.2.0"
			},
			want: []string{"workspace_package_version_mismatch"},
		},
		{
			name: "workspace package scripts fail",
			mutate: func(fixture *workspaceFixture) {
				fixture.packageManifest["scripts"] = map[string]any{"build": "node scripts/package-build.mjs"}
			},
			want: []string{"workspace_package_script_present"},
		},
		{
			name: "workspace package dependency fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.packageManifest["dependencies"] = map[string]any{"zod": "4.0.0"}
			},
			want: []string{"workspace_package_dependency_present"},
		},
		{
			name: "workspace package TypeScript toolchain dependency fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.packageManifest["devDependencies"] = map[string]any{"@types/node": "24.0.4"}
			},
			want: []string{"typescript_toolchain_dependency_present"},
		},
		{
			name: "workspace package tsconfig fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.extraFiles["packages/core/tsconfig.json"] = "{}\n"
			},
			want: []string{"workspace_package_tsconfig_present"},
		},
		{
			name: "workspace package test dir fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.extraFiles["packages/core/test/catalog.test.ts"] = "test\n"
			},
			want: []string{"workspace_package_test_dir_present"},
		},
		{
			name: "workspace package dist dir fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.extraFiles["packages/core/dist/index.js"] = "export {};\n"
			},
			want: []string{"workspace_package_dist_present"},
		},
		{
			name: "workspace package source dir fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.extraFiles["packages/core/src/index.ts"] = "export {};\n"
			},
			want: []string{"workspace_package_source_dir_present"},
		},
		{
			name: "root Go build command mismatch fails",
			mutate: func(fixture *workspaceFixture) {
				fixture.rootPackage["scripts"].(map[string]any)["build"] = "node scripts/build.mjs"
			},
			want: []string{"go_build_script_mismatch"},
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

func setupWorkspace(t *testing.T, name string, mutate func(*workspaceFixture)) string {
	t.Helper()
	repoPath := filepath.Join(t.TempDir(), filesystemSafeName(name))
	fixture := completeFixture()
	if mutate != nil {
		mutate(&fixture)
	}
	writeJSON(t, filepath.Join(repoPath, "package.json"), fixture.rootPackage)
	writeText(t, filepath.Join(repoPath, "pnpm-lock.yaml"), "lockfileVersion: '9.0'\n")
	writeText(t, filepath.Join(repoPath, "pnpm-workspace.yaml"), fixture.workspaceText)
	writeJSON(t, filepath.Join(repoPath, "packages", "core", "package.json"), fixture.packageManifest)
	for path, text := range fixture.extraFiles {
		writeText(t, filepath.Join(repoPath, path), text)
	}
	return repoPath
}

func completeFixture() workspaceFixture {
	return workspaceFixture{
		rootPackage: map[string]any{
			"name":           "windows-control-mcp-workspace",
			"version":        "0.1.0",
			"private":        true,
			"type":           "module",
			"packageManager": "pnpm@10.12.1",
			"engines": map[string]any{
				"node": ">=22 <25",
			},
			"scripts": map[string]any{
				"build": `go -C native\go build ./...`,
				"test":  `go -C native\go test ./...`,
			},
		},
		packageManifest: map[string]any{
			"name":    "@windows-control-mcp/core",
			"version": "0.1.0",
			"private": true,
			"type":    "module",
			"engines": map[string]any{
				"node": ">=22 <25",
			},
			"repository": map[string]any{
				"type":      "git",
				"url":       "https://github.com/domidoremi/windows-control-mcp.git",
				"directory": "packages/core",
			},
		},
		workspaceText: "packages:\n  - \"packages/*\"\n",
		extraFiles:    map[string]string{},
	}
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
