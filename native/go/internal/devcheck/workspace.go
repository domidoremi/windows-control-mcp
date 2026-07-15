package devcheck

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"sort"
)

const (
	requiredPackageManager = "pnpm@10.12.1"
	requiredNodeEngine     = ">=22 <25"
	expectedBuildScript    = `go -C native\go build ./...`
)

var (
	forbiddenRootFiles = []string{
		"package-lock.json",
		"npm-shrinkwrap.json",
		"yarn.lock",
		"bun.lock",
		"bun.lockb",
	}
	dependencyFields = []string{
		"dependencies",
		"devDependencies",
		"optionalDependencies",
		"peerDependencies",
	}
	forbiddenTypeScriptDependencies = []string{
		"@types/node",
		"ts-node",
		"tsx",
		"typescript",
	}
	forbiddenTypeScriptDependencySet = map[string]struct{}{
		"@types/node": {},
		"ts-node":     {},
		"tsx":         {},
		"typescript":  {},
	}
	forbiddenTypeScriptConfigPaths = []string{
		"tsconfig.base.json",
		"tsconfig.json",
	}
	workspaceHeaderPattern  = regexp.MustCompile(`(?m)^\s*packages:\s*$`)
	workspacePackagePattern = regexp.MustCompile(`(?m)^\s*-\s*["']?packages/\*["']?\s*$`)
)

type Issue map[string]any

type DependencyEntry struct {
	Field          string `json:"field"`
	DependencyName string `json:"dependencyName"`
	DependencySpec any    `json:"dependencySpec"`
}

type GoNativeWorkspace struct {
	RootBuildScript                 any      `json:"rootBuildScript"`
	BuildTsPresent                  bool     `json:"buildTsPresent"`
	RootTypeScriptConfigPaths       []string `json:"rootTypeScriptConfigPaths"`
	ForbiddenTypeScriptDependencies []string `json:"forbiddenTypeScriptDependencies"`
}

type PackageSummary struct {
	Dir             string `json:"dir"`
	Path            string `json:"path"`
	Name            any    `json:"name"`
	Version         any    `json:"version"`
	Private         any    `json:"private"`
	DependencyCount int    `json:"dependencyCount"`
	HasScripts      bool   `json:"hasScripts"`
	HasTsconfig     bool   `json:"hasTsconfig"`
	HasTestDir      bool   `json:"hasTestDir"`
	HasDistDir      bool   `json:"hasDistDir"`
	HasSourceDir    bool   `json:"hasSourceDir"`
}

type WorkspaceResult struct {
	OK                          bool              `json:"ok"`
	ProjectRoot                 string            `json:"projectRoot"`
	PackageManager              any               `json:"packageManager"`
	RootPackageType             any               `json:"rootPackageType"`
	NodeEngine                  any               `json:"nodeEngine"`
	RootExternalDependencyCount int               `json:"rootExternalDependencyCount"`
	GoNativeWorkspace           GoNativeWorkspace `json:"goNativeWorkspace"`
	WorkspaceVersion            any               `json:"workspaceVersion"`
	WorkspacePattern            string            `json:"workspacePattern"`
	Lockfile                    any               `json:"lockfile"`
	ForbiddenLockfiles          []string          `json:"forbiddenLockfiles"`
	PackageCount                int               `json:"packageCount"`
	Packages                    []PackageSummary  `json:"packages"`
	IssueCount                  int               `json:"issueCount"`
	Issues                      []Issue           `json:"issues"`
}

type workspaceChecker struct {
	root   string
	issues []Issue
}

func DefaultRoot() string {
	cwd, err := os.Getwd()
	if err != nil {
		return "."
	}
	if root, ok := findRepoRoot(cwd); ok {
		return root
	}
	return filepath.Clean(filepath.Join(cwd, "..", ".."))
}

func CheckWorkspace(root string) WorkspaceResult {
	if root == "" {
		root = DefaultRoot()
	}
	absoluteRoot, err := filepath.Abs(root)
	if err == nil {
		root = absoluteRoot
	}
	checker := &workspaceChecker{
		root:   filepath.Clean(root),
		issues: []Issue{},
	}
	return checker.check()
}

func findRepoRoot(start string) (string, bool) {
	current, err := filepath.Abs(start)
	if err != nil {
		current = filepath.Clean(start)
	}
	for {
		if fileExists(filepath.Join(current, "package.json")) && fileExists(filepath.Join(current, "pnpm-workspace.yaml")) {
			return current, true
		}
		parent := filepath.Dir(current)
		if parent == current {
			return "", false
		}
		current = parent
	}
}

func (checker *workspaceChecker) check() WorkspaceResult {
	packageJSONPath := filepath.Join(checker.root, "package.json")
	var rootPackage map[string]any
	if fileExists(packageJSONPath) {
		rootPackage = checker.readJSON(packageJSONPath)
	}
	if rootPackage == nil {
		checker.addIssue("root_package_missing", "Root package.json is missing or unreadable.", map[string]any{
			"path": packageJSONPath,
		})
	}

	if stringField(rootPackage, "packageManager") != requiredPackageManager {
		checker.addIssue("package_manager_mismatch", "Root packageManager must stay pinned to pnpm.", map[string]any{
			"expected": requiredPackageManager,
			"actual":   valueOrNil(stringField(rootPackage, "packageManager")),
		})
	}

	if boolField(rootPackage, "private") != true {
		checker.addIssue("root_package_not_private", "Root workspace package must stay private.", map[string]any{
			"actual": fieldOrNil(rootPackage, "private"),
		})
	}

	if stringField(rootPackage, "type") != "module" {
		checker.addIssue("root_package_type_mismatch", "Root workspace package must stay ESM for local validation scripts.", map[string]any{
			"expected": "module",
			"actual":   valueOrNil(stringField(rootPackage, "type")),
		})
	}

	if nodeEngine(rootPackage) != requiredNodeEngine {
		checker.addIssue("node_engine_mismatch", "Root package must keep the validated Node engine range.", map[string]any{
			"expected": requiredNodeEngine,
			"actual":   valueOrNil(nodeEngine(rootPackage)),
		})
	}

	checker.validateNoRootExternalDependencies(rootPackage)
	checker.validateNoTypeScriptToolchain(rootPackage, ".")

	buildScript := scriptValue(rootPackage, "build")
	if buildScript != expectedBuildScript {
		checker.addIssue("go_build_script_mismatch", "Root build script must run the native Go build directly.", map[string]any{
			"expected": expectedBuildScript,
			"actual":   valueOrNil(buildScript),
		})
	}

	_, buildTsPresent := scriptField(rootPackage, "build:ts")
	if buildTsPresent {
		checker.addIssue("typescript_build_script_present", "Root package must not expose build:ts after Go-native migration.", map[string]any{
			"actual": scriptFieldValue(rootPackage, "build:ts"),
		})
	}

	rootTypeScriptConfigPaths := existingRelativePaths(checker.root, forbiddenTypeScriptConfigPaths)
	if len(rootTypeScriptConfigPaths) > 0 {
		checker.addIssue("typescript_config_present", "Go-native workspace must not keep root TypeScript config files.", map[string]any{
			"paths": rootTypeScriptConfigPaths,
		})
	}

	lockfilePath := filepath.Join(checker.root, "pnpm-lock.yaml")
	if !fileExists(lockfilePath) {
		checker.addIssue("pnpm_lockfile_missing", "pnpm-lock.yaml must be present as the only package lockfile.", map[string]any{
			"path": lockfilePath,
		})
	}

	forbiddenLockfiles := existingRelativePaths(checker.root, forbiddenRootFiles)
	if len(forbiddenLockfiles) > 0 {
		checker.addIssue("foreign_lockfile_present", "Only pnpm-lock.yaml is allowed at the workspace root.", map[string]any{
			"paths": forbiddenLockfiles,
		})
	}

	checker.validateWorkspaceFile()
	packageSummaries := checker.validateWorkspacePackages(rootPackage)

	result := WorkspaceResult{
		OK:                          len(checker.issues) == 0,
		ProjectRoot:                 checker.root,
		PackageManager:              fieldOrNil(rootPackage, "packageManager"),
		RootPackageType:             fieldOrNil(rootPackage, "type"),
		NodeEngine:                  valueOrNil(nodeEngine(rootPackage)),
		RootExternalDependencyCount: len(dependencyEntries(rootPackage)),
		GoNativeWorkspace: GoNativeWorkspace{
			RootBuildScript:                 valueOrNil(buildScript),
			BuildTsPresent:                  buildTsPresent,
			RootTypeScriptConfigPaths:       rootTypeScriptConfigPaths,
			ForbiddenTypeScriptDependencies: append([]string{}, forbiddenTypeScriptDependencies...),
		},
		WorkspaceVersion:   fieldOrNil(rootPackage, "version"),
		WorkspacePattern:   "packages/*",
		Lockfile:           nil,
		ForbiddenLockfiles: forbiddenLockfiles,
		PackageCount:       len(packageSummaries),
		Packages:           packageSummaries,
		IssueCount:         len(checker.issues),
		Issues:             checker.issues,
	}
	if fileExists(lockfilePath) {
		result.Lockfile = "pnpm-lock.yaml"
	}
	return result
}

func (checker *workspaceChecker) validateWorkspaceFile() {
	workspacePath := filepath.Join(checker.root, "pnpm-workspace.yaml")
	workspaceText := ""
	if fileExists(workspacePath) {
		if text, err := readText(workspacePath); err == nil {
			workspaceText = text
		}
	}
	if workspaceText == "" {
		checker.addIssue("workspace_file_missing", "pnpm-workspace.yaml must be present while archived package manifests remain.", map[string]any{
			"path": workspacePath,
		})
	}
	normalizedWorkspaceText := filepath.ToSlash(workspaceText)
	if !workspaceHeaderPattern.MatchString(normalizedWorkspaceText) || !workspacePackagePattern.MatchString(normalizedWorkspaceText) {
		checker.addIssue("workspace_pattern_mismatch", "pnpm-workspace.yaml must include packages/* as the archived package boundary.", map[string]any{
			"expected": "packages/*",
		})
	}
}

func (checker *workspaceChecker) validateWorkspacePackages(rootPackage map[string]any) []PackageSummary {
	packagesDir := filepath.Join(checker.root, "packages")
	workspacePackages := listDirectories(packagesDir)
	if len(workspacePackages) == 0 {
		checker.addIssue("workspace_packages_missing", "Workspace must contain archived package manifests under packages/ until the archive is removed.", map[string]any{
			"path": "packages",
		})
	}

	packageSummaries := []PackageSummary{}
	for _, packageDirName := range workspacePackages {
		manifestPath := filepath.Join(packagesDir, packageDirName, "package.json")
		packageDirPath := filepath.Join(packagesDir, packageDirName)
		relativeManifestPath := fmt.Sprintf("packages/%s/package.json", packageDirName)
		var manifest map[string]any
		if fileExists(manifestPath) {
			manifest = checker.readJSON(manifestPath)
		}
		if manifest == nil {
			checker.addIssue("workspace_package_manifest_missing", "Archived workspace package must include package.json.", map[string]any{
				"packageDir": packageDirName,
				"path":       manifestPath,
			})
			continue
		}

		expectedName := fmt.Sprintf("@windows-control-mcp/%s", packageDirName)
		if stringField(manifest, "name") != expectedName {
			checker.addIssue("workspace_package_name_mismatch", "Archived workspace package name must match its directory.", map[string]any{
				"packageDir": packageDirName,
				"expected":   expectedName,
				"actual":     valueOrNil(stringField(manifest, "name")),
			})
		}
		if version := stringField(rootPackage, "version"); version != "" && stringField(manifest, "version") != version {
			checker.addIssue("workspace_package_version_mismatch", "Archived workspace package version must match the root workspace version.", map[string]any{
				"packageDir": packageDirName,
				"expected":   version,
				"actual":     valueOrNil(stringField(manifest, "version")),
			})
		}
		if boolField(manifest, "private") != true {
			checker.addIssue("workspace_package_private_mismatch", "Archived workspace package must remain private.", map[string]any{
				"packageDir": packageDirName,
				"expected":   true,
				"actual":     fieldOrNil(manifest, "private"),
			})
		}
		if stringField(manifest, "type") != "module" {
			checker.addIssue("workspace_package_type_mismatch", "Archived workspace package must stay ESM metadata only.", map[string]any{
				"packageDir": packageDirName,
				"expected":   "module",
				"actual":     valueOrNil(stringField(manifest, "type")),
			})
		}
		if nodeEngine(manifest) != requiredNodeEngine {
			checker.addIssue("workspace_package_node_engine_mismatch", "Archived workspace package must keep the validated Node engine range.", map[string]any{
				"packageDir": packageDirName,
				"expected":   requiredNodeEngine,
				"actual":     valueOrNil(nodeEngine(manifest)),
			})
		}
		scripts := objectField(manifest, "scripts")
		if len(scripts) > 0 {
			checker.addIssue("workspace_package_script_present", "Archived metadata-only workspace packages must not expose build, test, or runtime scripts.", map[string]any{
				"packageDir": packageDirName,
				"scripts":    scripts,
			})
		}
		dependencies := dependencyEntries(manifest)
		if len(dependencies) > 0 {
			checker.addIssue("workspace_package_dependency_present", "Archived metadata-only workspace packages must not keep runtime or toolchain dependencies.", map[string]any{
				"packageDir":   packageDirName,
				"dependencies": dependencies,
			})
		}
		checker.validateNoTypeScriptToolchain(manifest, packageDirName)

		packageTsconfigPath := filepath.Join(packageDirPath, "tsconfig.json")
		hasTsconfig := fileExists(packageTsconfigPath)
		hasTestDir := fileExists(filepath.Join(packageDirPath, "test"))
		hasDistDir := fileExists(filepath.Join(packageDirPath, "dist"))
		hasSourceDir := fileExists(filepath.Join(packageDirPath, "src"))
		if hasTsconfig {
			checker.addIssue("workspace_package_tsconfig_present", "Archived metadata-only workspace packages must not keep tsconfig build contracts.", map[string]any{
				"packageDir": packageDirName,
				"path":       fmt.Sprintf("packages/%s/tsconfig.json", packageDirName),
			})
		}
		if hasTestDir {
			checker.addIssue("workspace_package_test_dir_present", "Archived metadata-only workspace packages must not keep package-level tests.", map[string]any{
				"packageDir": packageDirName,
				"path":       fmt.Sprintf("packages/%s/test", packageDirName),
			})
		}
		if hasDistDir {
			checker.addIssue("workspace_package_dist_present", "Archived metadata-only workspace packages must not keep generated dist outputs.", map[string]any{
				"packageDir": packageDirName,
				"path":       fmt.Sprintf("packages/%s/dist", packageDirName),
			})
		}
		if hasSourceDir {
			checker.addIssue("workspace_package_source_dir_present", "Archived metadata-only workspace packages must not keep package source directories.", map[string]any{
				"packageDir": packageDirName,
				"path":       fmt.Sprintf("packages/%s/src", packageDirName),
			})
		}

		packageSummaries = append(packageSummaries, PackageSummary{
			Dir:             packageDirName,
			Path:            relativeManifestPath,
			Name:            fieldOrNil(manifest, "name"),
			Version:         fieldOrNil(manifest, "version"),
			Private:         fieldOrNil(manifest, "private"),
			DependencyCount: len(dependencies),
			HasScripts:      len(scripts) > 0,
			HasTsconfig:     hasTsconfig,
			HasTestDir:      hasTestDir,
			HasDistDir:      hasDistDir,
			HasSourceDir:    hasSourceDir,
		})
	}
	return packageSummaries
}

func (checker *workspaceChecker) readJSON(path string) map[string]any {
	text, err := os.ReadFile(path)
	if err != nil {
		checker.addIssue("json_parse_failed", "Required JSON file could not be parsed.", map[string]any{
			"path":  path,
			"error": err.Error(),
		})
		return nil
	}
	text = bytes.TrimPrefix(text, []byte{0xEF, 0xBB, 0xBF})
	var value any
	if err := json.Unmarshal(text, &value); err != nil {
		checker.addIssue("json_parse_failed", "Required JSON file could not be parsed.", map[string]any{
			"path":  path,
			"error": err.Error(),
		})
		return nil
	}
	if value == nil {
		return nil
	}
	if object, ok := value.(map[string]any); ok {
		return object
	}
	return map[string]any{}
}

func (checker *workspaceChecker) addIssue(code string, message string, details map[string]any) {
	issue := Issue{
		"code":    code,
		"message": message,
	}
	for key, value := range details {
		issue[key] = value
	}
	checker.issues = append(checker.issues, issue)
}

func (checker *workspaceChecker) validateNoTypeScriptToolchain(manifest map[string]any, packageDir string) {
	for _, entry := range dependencyEntries(manifest) {
		if _, forbidden := forbiddenTypeScriptDependencySet[entry.DependencyName]; forbidden {
			checker.addIssue("typescript_toolchain_dependency_present", "Go-native workspace must not keep TypeScript toolchain dependencies.", map[string]any{
				"packageDir":     packageDir,
				"field":          entry.Field,
				"dependencyName": entry.DependencyName,
				"dependencySpec": entry.DependencySpec,
			})
		}
	}
}

func (checker *workspaceChecker) validateNoRootExternalDependencies(manifest map[string]any) {
	dependencies := dependencyEntries(manifest)
	if len(dependencies) > 0 {
		checker.addIssue("root_dependency_present", "Go-native workspace helper scripts must not require external Node package dependencies.", map[string]any{
			"packageDir":   ".",
			"dependencies": dependencies,
		})
	}
}

func dependencyEntries(manifest map[string]any) []DependencyEntry {
	entries := []DependencyEntry{}
	for _, field := range dependencyFields {
		dependencies := objectField(manifest, field)
		if len(dependencies) == 0 {
			continue
		}
		names := make([]string, 0, len(dependencies))
		for name := range dependencies {
			names = append(names, name)
		}
		sort.Strings(names)
		for _, name := range names {
			entries = append(entries, DependencyEntry{
				Field:          field,
				DependencyName: name,
				DependencySpec: dependencies[name],
			})
		}
	}
	return entries
}

func existingRelativePaths(root string, paths []string) []string {
	existing := []string{}
	for _, relativePath := range paths {
		if fileExists(filepath.Join(root, relativePath)) {
			existing = append(existing, relativePath)
		}
	}
	return existing
}

func listDirectories(path string) []string {
	entries, err := os.ReadDir(path)
	if err != nil {
		return []string{}
	}
	dirs := []string{}
	for _, entry := range entries {
		if entry.IsDir() {
			dirs = append(dirs, entry.Name())
		}
	}
	sort.Strings(dirs)
	return dirs
}

func readText(path string) (string, error) {
	text, err := os.ReadFile(path)
	if err != nil {
		return "", err
	}
	text = bytes.TrimPrefix(text, []byte{0xEF, 0xBB, 0xBF})
	return string(text), nil
}

func fileExists(path string) bool {
	_, err := os.Stat(path)
	return err == nil
}

func objectField(manifest map[string]any, field string) map[string]any {
	if manifest == nil {
		return nil
	}
	value, ok := manifest[field]
	if !ok || value == nil {
		return nil
	}
	object, ok := value.(map[string]any)
	if !ok {
		return nil
	}
	return object
}

func fieldOrNil(manifest map[string]any, field string) any {
	if manifest == nil {
		return nil
	}
	value, ok := manifest[field]
	if !ok {
		return nil
	}
	return value
}

func stringField(manifest map[string]any, field string) string {
	value, ok := fieldOrNil(manifest, field).(string)
	if !ok {
		return ""
	}
	return value
}

func boolField(manifest map[string]any, field string) bool {
	value, ok := fieldOrNil(manifest, field).(bool)
	return ok && value
}

func nodeEngine(manifest map[string]any) string {
	engines := objectField(manifest, "engines")
	return stringField(engines, "node")
}

func scriptField(manifest map[string]any, scriptName string) (any, bool) {
	scripts := objectField(manifest, "scripts")
	if scripts == nil {
		return nil, false
	}
	value, ok := scripts[scriptName]
	return value, ok
}

func scriptFieldValue(manifest map[string]any, scriptName string) any {
	value, _ := scriptField(manifest, scriptName)
	return value
}

func scriptValue(manifest map[string]any, scriptName string) string {
	value, ok := scriptField(manifest, scriptName)
	if !ok {
		return ""
	}
	text, ok := value.(string)
	if !ok {
		return ""
	}
	return text
}

func valueOrNil(value string) any {
	if value == "" {
		return nil
	}
	return value
}
