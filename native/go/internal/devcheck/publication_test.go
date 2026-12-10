package devcheck

import (
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestPublicationCheckContract(t *testing.T) {
	tests := []struct {
		name    string
		options publicationFixtureOptions
		wantOK  bool
		want    []string
		verify  func(t *testing.T, result PublicationResult)
	}{
		{
			name:   "allowed localized README and Go module boundary pass",
			wantOK: true,
			verify: func(t *testing.T, result PublicationResult) {
				if len(result.TrackedDocs) != 3 || len(result.IgnoredPaths) != 8 || len(result.TrackedInternalPaths) != 0 {
					t.Fatalf("unexpected publication boundary: %#v", result)
				}
				if result.GoModuleBoundary.ModulePath != expectedGoModulePath || result.GoModuleBoundary.GoVersion != expectedGoVersion {
					t.Fatalf("unexpected goModuleBoundary: %#v", result.GoModuleBoundary)
				}
				if len(result.LegacyWorkspacePaths) != 0 {
					t.Fatalf("legacyWorkspacePaths = %#v, want empty", result.LegacyWorkspacePaths)
				}
				if len(result.GoModulePaths) != 1 || len(result.NonGoSourcePaths) != 0 || len(result.RuntimeMigrationMarkers) != 0 {
					t.Fatalf("unexpected Go-only publication source boundary: %#v", result)
				}
				if !result.ClientEntrypoint.Valid || result.NativeHandlers.CatalogToolCount != result.NativeHandlers.HandlerCount {
					t.Fatalf("unexpected native Go publication runtime boundary: %#v", result)
				}
			},
		},
		{
			name:    "unexpected tracked docs fail",
			options: publicationFixtureOptions{unexpectedDoc: true},
			want:    []string{"tracked_docs_mismatch"},
			verify: func(t *testing.T, result PublicationResult) {
				if !publicationIssueHasPath(result, "tracked_docs_mismatch", "unexpected", "docs/public.md") {
					t.Fatalf("expected docs/public.md unexpected evidence: %#v", result.Issues)
				}
			},
		},
		{
			name:    "unignored internal path fails",
			options: publicationFixtureOptions{unignoredInternalPath: true},
			want:    []string{"internal_paths_not_ignored"},
		},
		{
			name:    "unignored Codex context path fails",
			options: publicationFixtureOptions{unignoredCodexPath: true},
			want:    []string{"internal_paths_not_ignored"},
		},
		{
			name:    "tracked internal path fails even when ignored",
			options: publicationFixtureOptions{trackedInternalPath: true},
			want:    []string{"internal_paths_tracked"},
		},
		{
			name:    "untracked Go module fails",
			options: publicationFixtureOptions{goModuleNotTracked: true},
			want:    []string{"go_module_not_tracked"},
		},
		{
			name:    "missing Go module fails",
			options: publicationFixtureOptions{goModuleMissing: true},
			want:    []string{"go_module_not_tracked", "go_module_missing"},
		},
		{
			name:    "Go module path mismatch fails",
			options: publicationFixtureOptions{goModulePathMismatch: true},
			want:    []string{"go_module_path_mismatch"},
		},
		{
			name:    "legacy package metadata fails",
			options: publicationFixtureOptions{legacyPackageMetadata: true},
			want:    []string{"legacy_workspace_surface_tracked"},
			verify: func(t *testing.T, result PublicationResult) {
				if !slices.Contains(result.LegacyWorkspacePaths, "package.json") || !slices.Contains(result.LegacyWorkspacePaths, "packages/core/package.json") {
					t.Fatalf("missing legacy workspace evidence: %#v", result.LegacyWorkspacePaths)
				}
			},
		},
		{
			name:    "nested Go module fails",
			options: publicationFixtureOptions{nestedGoModule: true},
			want:    []string{"go_module_boundary_mismatch"},
		},
		{
			name:    "tracked non-Go implementation source fails",
			options: publicationFixtureOptions{nonGoSource: true},
			want:    []string{"non_go_source_tracked"},
		},
		{
			name:    "tracked runtime migration marker fails",
			options: publicationFixtureOptions{runtimeMigrationMarker: true},
			want:    []string{"runtime_migration_status_tracked"},
		},
		{
			name:    "untracked native Go client entrypoint fails",
			options: publicationFixtureOptions{clientEntrypointNotTracked: true},
			want:    []string{"client_entrypoint_not_tracked"},
		},
		{
			name:    "invalid native Go client entrypoint fails",
			options: publicationFixtureOptions{clientEntrypointInvalid: true},
			want:    []string{"client_entrypoint_invalid"},
		},
	}

	baseDir, err := os.MkdirTemp("", "pub-*")
	if err != nil {
		t.Fatalf("create publication test temp dir: %v", err)
	}
	t.Cleanup(func() {
		_ = os.RemoveAll(baseDir)
	})

	for idx, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			repoPath := setupPublicationRepo(t, filepath.Join(baseDir, fmt.Sprintf("c%02d", idx)), tt.options)
			result := runPublicationCheck(t, repoPath)
			if result.OK != tt.wantOK {
				t.Fatalf("ok = %v, want %v; issues=%#v", result.OK, tt.wantOK, result.Issues)
			}
			codes := publicationIssueCodes(result)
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

type publicationFixtureOptions struct {
	unexpectedDoc              bool
	unignoredInternalPath      bool
	unignoredCodexPath         bool
	trackedInternalPath        bool
	goModuleNotTracked         bool
	goModuleMissing            bool
	goModulePathMismatch       bool
	legacyPackageMetadata      bool
	nestedGoModule             bool
	nonGoSource                bool
	runtimeMigrationMarker     bool
	clientEntrypointNotTracked bool
	clientEntrypointInvalid    bool
}

func setupPublicationRepo(t *testing.T, repoPath string, options publicationFixtureOptions) string {
	t.Helper()
	if err := os.MkdirAll(repoPath, 0o755); err != nil {
		t.Fatalf("mkdir %s: %v", repoPath, err)
	}
	runGitForTest(t, repoPath, "-c", "core.longpaths=true", "init", "-q")
	runGitForTest(t, repoPath, "config", "core.longpaths", "true")
	runGitForTest(t, repoPath, "config", "core.autocrlf", "false")
	writeText(t, filepath.Join(repoPath, ".gitignore"), publicationGitignore(options))
	writeText(t, filepath.Join(repoPath, "README.md"), "# readme\n")
	writeText(t, filepath.Join(repoPath, "README.zh-CN.md"), "# readme\n")
	writeText(t, filepath.Join(repoPath, "README.ja.md"), "# readme\n")

	entrypoint := "package main\nfunc main() { server := mcpstdio.New(nil, nil, nil); _ = server.Serve() }\n"
	if options.clientEntrypointInvalid {
		entrypoint = "package main\nfunc main() {}\n"
	}
	writeText(t, filepath.Join(repoPath, filepath.FromSlash(expectedClientEntrypointPath)), entrypoint)
	filesToAdd := []string{".gitignore", "README.md", "README.zh-CN.md", "README.ja.md"}
	if !options.clientEntrypointNotTracked {
		filesToAdd = append(filesToAdd, expectedClientEntrypointPath)
	}
	if !options.goModuleMissing {
		modulePath := expectedGoModulePath
		if options.goModulePathMismatch {
			modulePath = "example.com/legacy"
		}
		writeText(t, filepath.Join(repoPath, "native", "go", "go.mod"), "module "+modulePath+"\n\ngo "+expectedGoVersion+"\n")
		if !options.goModuleNotTracked {
			filesToAdd = append(filesToAdd, "native/go/go.mod")
		}
	}
	if options.legacyPackageMetadata {
		writeText(t, filepath.Join(repoPath, "package.json"), "{}\n")
		writeText(t, filepath.Join(repoPath, "packages", "core", "package.json"), "{}\n")
		filesToAdd = append(filesToAdd, "package.json", "packages/core/package.json")
	}
	if options.nestedGoModule {
		writeText(t, filepath.Join(repoPath, "tools", "legacy", "go.mod"), "module example.com/legacy\n\ngo "+expectedGoVersion+"\n")
		filesToAdd = append(filesToAdd, "tools/legacy/go.mod")
	}
	if options.nonGoSource {
		writeText(t, filepath.Join(repoPath, "native", "go", "internal", "core", "legacy.ts"), "export const legacy = true;\n")
		filesToAdd = append(filesToAdd, "native/go/internal/core/legacy.ts")
	}
	if options.runtimeMigrationMarker {
		writeText(t, filepath.Join(repoPath, "native", "go", "internal", "core", "runtime.go"), "package core\nvar runtimeStatus = \"not-ported\"\n")
		filesToAdd = append(filesToAdd, "native/go/internal/core/runtime.go")
	}
	if options.unexpectedDoc {
		writeText(t, filepath.Join(repoPath, "docs", "public.md"), "# public\n")
		filesToAdd = append(filesToAdd, "docs/public.md")
	}
	if options.trackedInternalPath {
		writeText(t, filepath.Join(repoPath, ".env"), "SECRET=local-only\n")
	}
	runGitForTest(t, repoPath, append([]string{"add", "--"}, filesToAdd...)...)
	if options.trackedInternalPath {
		runGitForTest(t, repoPath, "add", "--force", "--", ".env")
	}
	return repoPath
}

func publicationGitignore(options publicationFixtureOptions) string {
	lines := []string{
		"/.env",
		"/.env.local",
		"/.codex/",
		"/AGENTS.md",
		"/WINDOWS_CONTROL_MCP_FUNCTION_SPEC.md",
		"/docs/evidence/client-config-backups/claude_desktop_config.example.json",
	}
	if !options.unignoredInternalPath {
		lines = append(lines, "/docs/evidence/RECOVERY_EVIDENCE.md")
	}
	if options.unignoredCodexPath {
		lines = slices.DeleteFunc(lines, func(line string) bool { return line == "/.codex/" })
	}
	return strings.Join(append(lines, ""), "\n")
}

func runPublicationCheck(t *testing.T, repoPath string) PublicationResult {
	t.Helper()
	result := CheckPublication(repoPath)
	payload, err := json.Marshal(result)
	if err != nil {
		t.Fatalf("publication check result must marshal as JSON: %v", err)
	}
	var decoded PublicationResult
	if err := json.Unmarshal(payload, &decoded); err != nil {
		t.Fatalf("publication check output must unmarshal as JSON: %v", err)
	}
	return decoded
}

func runGitForTest(t *testing.T, cwd string, args ...string) {
	t.Helper()
	command := exec.Command("git", args...)
	command.Dir = cwd
	output, err := command.CombinedOutput()
	if err != nil {
		t.Fatalf("git %v failed: %v\n%s", args, err, string(output))
	}
}

func publicationIssueCodes(result PublicationResult) []string {
	codes := make([]string, 0, len(result.Issues))
	for _, issue := range result.Issues {
		if code, ok := issue["code"].(string); ok {
			codes = append(codes, code)
		}
	}
	return codes
}

func publicationIssueHasPath(result PublicationResult, code string, field string, path string) bool {
	for _, issue := range result.Issues {
		if issue["code"] != code {
			continue
		}
		if values, ok := issue[field].([]any); ok {
			for _, value := range values {
				if value == path {
					return true
				}
			}
		}
	}
	return false
}
