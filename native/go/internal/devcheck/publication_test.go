package devcheck

import (
	"encoding/json"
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
			name:   "allowed localized README docs pass",
			wantOK: true,
			verify: func(t *testing.T, result PublicationResult) {
				if len(result.TrackedDocs) != 3 {
					t.Fatalf("trackedDocs length = %d, want 3: %#v", len(result.TrackedDocs), result.TrackedDocs)
				}
				if len(result.IgnoredPaths) != 8 {
					t.Fatalf("ignoredPaths length = %d, want 8: %#v", len(result.IgnoredPaths), result.IgnoredPaths)
				}
				if len(result.TrackedInternalPaths) != 0 {
					t.Fatalf("trackedInternalPaths = %#v, want empty", result.TrackedInternalPaths)
				}
				if len(result.PackageManifestBoundary) != 4 {
					t.Fatalf("packageManifestBoundary length = %d, want 4", len(result.PackageManifestBoundary))
				}
				for _, entry := range result.PackageManifestBoundary {
					if entry.Private != true || entry.MainEntrypoint != nil || entry.TypesEntrypoint != nil || entry.RootExportEntrypoints != nil {
						t.Fatalf("expected private archived package without public entrypoints: %#v", entry)
					}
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
			verify: func(t *testing.T, result PublicationResult) {
				if !publicationIssueHasPath(result, "internal_paths_not_ignored", "paths", "docs/evidence/RECOVERY_EVIDENCE.md") {
					t.Fatalf("expected RECOVERY_EVIDENCE path evidence: %#v", result.Issues)
				}
			},
		},
		{
			name:    "unignored codex context path fails",
			options: publicationFixtureOptions{unignoredCodexPath: true},
			want:    []string{"internal_paths_not_ignored"},
			verify: func(t *testing.T, result PublicationResult) {
				if !publicationIssueHasPath(result, "internal_paths_not_ignored", "paths", ".codex/config.toml") {
					t.Fatalf("expected .codex/config.toml path evidence: %#v", result.Issues)
				}
			},
		},
		{
			name:    "tracked internal path fails even when ignored",
			options: publicationFixtureOptions{trackedInternalPath: true},
			want:    []string{"internal_paths_tracked"},
			verify: func(t *testing.T, result PublicationResult) {
				if !publicationIssueHasPath(result, "internal_paths_tracked", "paths", ".env") {
					t.Fatalf("expected .env tracked evidence: %#v", result.Issues)
				}
			},
		},
		{
			name:    "root package must stay private",
			options: publicationFixtureOptions{rootPackageNotPrivate: true},
			want:    []string{"root_package_not_private"},
		},
		{
			name:    "root package must declare publication metadata source",
			options: publicationFixtureOptions{rootPackageRepositoryMissing: true},
			want:    []string{"root_package_repository_invalid"},
		},
		{
			name:    "root package node engine must match publication policy",
			options: publicationFixtureOptions{rootPackageNodeEngineMismatch: true},
			want:    []string{"root_package_node_engine_mismatch"},
		},
		{
			name:    "workspace package private flag is required",
			options: publicationFixtureOptions{missingPackagePrivate: true},
			want:    []string{"package_private_flag_missing", "package_private_flag_must_be_true"},
		},
		{
			name:    "workspace package must remain private",
			options: publicationFixtureOptions{privatePackageNotPrivate: true},
			want:    []string{"package_private_flag_must_be_true"},
		},
		{
			name:    "archived package must not publish entrypoints",
			options: publicationFixtureOptions{privatePackageHasPublicEntrypoint: true},
			want:    []string{"private_package_public_entrypoint_present"},
			verify: func(t *testing.T, result PublicationResult) {
				if !publicationIssueHasFields(result, "packages/core/package.json", "exports", "publishConfig") {
					t.Fatalf("expected public-surface field evidence: %#v", result.Issues)
				}
			},
		},
		{
			name:    "archived package must not expose files scripts or dependencies",
			options: publicationFixtureOptions{archivedPackageForbiddenMetadata: true},
			want:    []string{"private_package_public_entrypoint_present"},
			verify: func(t *testing.T, result PublicationResult) {
				if !publicationIssueHasFields(result, "packages/core/package.json", "files", "scripts", "dependencies") {
					t.Fatalf("expected forbidden metadata field evidence: %#v", result.Issues)
				}
			},
		},
		{
			name:    "new workspace packages are checked dynamically",
			options: publicationFixtureOptions{extraPackageMissingFiles: true},
			want:    []string{"package_private_flag_must_be_true", "private_package_public_entrypoint_present"},
			verify: func(t *testing.T, result PublicationResult) {
				if !slices.ContainsFunc(result.PackageManifestBoundary, func(entry PackageManifestSummary) bool {
					return entry.Path == "packages/extra/package.json"
				}) {
					t.Fatalf("expected extra package in boundary: %#v", result.PackageManifestBoundary)
				}
			},
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			repoPath := setupPublicationRepo(t, tt.name, tt.options)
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
	unexpectedDoc                     bool
	unignoredInternalPath             bool
	unignoredCodexPath                bool
	trackedInternalPath               bool
	rootPackageNotPrivate             bool
	rootPackageNodeEngineMismatch     bool
	rootPackageRepositoryMissing      bool
	missingPackagePrivate             bool
	privatePackageNotPrivate          bool
	privatePackageHasPublicEntrypoint bool
	archivedPackageForbiddenMetadata  bool
	extraPackageMissingFiles          bool
}

func setupPublicationRepo(t *testing.T, name string, options publicationFixtureOptions) string {
	t.Helper()
	repoPath := filepath.Join(t.TempDir(), filesystemSafeName(name))
	if err := os.MkdirAll(repoPath, 0o755); err != nil {
		t.Fatalf("mkdir %s: %v", repoPath, err)
	}
	runGitForTest(t, repoPath, "init", "-q")
	runGitForTest(t, repoPath, "config", "core.autocrlf", "false")
	writeText(t, filepath.Join(repoPath, ".gitignore"), publicationGitignore(options))
	writeText(t, filepath.Join(repoPath, "README.md"), "# readme\n")
	writeText(t, filepath.Join(repoPath, "README.zh-CN.md"), "# readme\n")
	writeText(t, filepath.Join(repoPath, "README.ja.md"), "# readme\n")

	rootPackage := map[string]any{
		"name":    "fixture",
		"private": true,
		"engines": map[string]any{
			"node": ">=22 <25",
		},
		"repository": map[string]any{
			"type": "git",
			"url":  "https://github.com/domidoremi/windows-control-mcp.git",
		},
	}
	if options.rootPackageNotPrivate {
		rootPackage["private"] = false
	}
	if options.rootPackageNodeEngineMismatch {
		rootPackage["engines"].(map[string]any)["node"] = ">=20"
	}
	if options.rootPackageRepositoryMissing {
		delete(rootPackage, "repository")
	}
	writeJSON(t, filepath.Join(repoPath, "package.json"), rootPackage)

	for _, packageName := range []string{"agent", "core", "maa-provider", "mcp"} {
		manifest := archivedPackageManifest(packageName)
		if options.missingPackagePrivate && packageName == "core" {
			delete(manifest, "private")
		}
		if options.privatePackageNotPrivate && packageName == "mcp" {
			manifest["private"] = false
		}
		if options.privatePackageHasPublicEntrypoint && packageName == "core" {
			manifest["main"] = "./dist/src/index.js"
			manifest["types"] = "./dist/src/index.d.ts"
			manifest["exports"] = map[string]any{
				".": map[string]any{
					"types":  "./dist/src/index.d.ts",
					"import": "./dist/src/index.js",
				},
			}
			manifest["bin"] = map[string]any{
				"windows-control-core": "./dist/src/index.js",
			}
			manifest["publishConfig"] = map[string]any{"access": "public"}
		}
		if options.archivedPackageForbiddenMetadata && packageName == "core" {
			manifest["files"] = []any{"dist/"}
			manifest["scripts"] = map[string]any{"build": "node scripts/build.mjs"}
			manifest["dependencies"] = map[string]any{"zod": "4.0.0"}
		}
		writeJSON(t, filepath.Join(repoPath, "packages", packageName, "package.json"), manifest)
	}
	if options.extraPackageMissingFiles {
		writeJSON(t, filepath.Join(repoPath, "packages", "extra", "package.json"), map[string]any{
			"name":    "@windows-control-mcp/extra",
			"version": "0.1.0",
			"private": false,
			"main":    "./dist/src/index.js",
		})
	}
	if options.unexpectedDoc {
		writeText(t, filepath.Join(repoPath, "docs", "public.md"), "# internal\n")
	}
	if options.trackedInternalPath {
		writeText(t, filepath.Join(repoPath, ".env"), "SECRET=local-only\n")
	}

	filesToAdd := []string{
		".gitignore",
		"README.md",
		"README.zh-CN.md",
		"README.ja.md",
		"package.json",
		"packages/agent/package.json",
		"packages/core/package.json",
		"packages/maa-provider/package.json",
		"packages/mcp/package.json",
	}
	if options.extraPackageMissingFiles {
		filesToAdd = append(filesToAdd, "packages/extra/package.json")
	}
	if options.unexpectedDoc {
		filesToAdd = append(filesToAdd, "docs/public.md")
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
	return stringsJoinLines(lines)
}

func archivedPackageManifest(packageName string) map[string]any {
	return map[string]any{
		"name":    "@windows-control-mcp/" + packageName,
		"version": "0.1.0",
		"private": true,
		"type":    "module",
		"engines": map[string]any{
			"node": ">=22 <25",
		},
		"repository": map[string]any{
			"type":      "git",
			"url":       "https://github.com/domidoremi/windows-control-mcp.git",
			"directory": "packages/" + packageName,
		},
	}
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

func publicationIssueHasFields(result PublicationResult, manifestPath string, required ...string) bool {
	for _, issue := range result.Issues {
		if issue["path"] != manifestPath {
			continue
		}
		values, ok := issue["fields"].([]any)
		if !ok {
			continue
		}
		fieldSet := map[string]struct{}{}
		for _, value := range values {
			if text, ok := value.(string); ok {
				fieldSet[text] = struct{}{}
			}
		}
		if slices.ContainsFunc(required, func(field string) bool {
			_, ok := fieldSet[field]
			return !ok
		}) {
			continue
		}
		return true
	}
	return false
}

func stringsJoinLines(lines []string) string {
	return strings.Join(append(lines, ""), "\n")
}
