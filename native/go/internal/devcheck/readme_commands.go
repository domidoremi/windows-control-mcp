package devcheck

import (
	"bytes"
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"regexp"
	"sort"
	"strings"
)

type ReadmeCommandOptions struct {
	Root              string
	MatrixDescription map[string]any
	MatrixDefinition  *ValidationMatrixDefinition
}

type readmeProseRequirement struct {
	ID      string
	Markers []string
}

var readmeFiles = []string{"README.md", "README.zh-CN.md", "README.ja.md"}
var readmeAllowedPnpmBuiltins = []string{"install"}
var readmeBaseRequiredCommands = []string{
	"install",
	"check:validation-matrix",
	"check:validation-self-test",
	"check:workspace",
	"check:workspace-self-test",
	"check:script-references",
	"check:script-references-self-test",
	"check:readme-commands",
	"check:readme-commands-self-test",
	"check:client-config-self-test",
	"check:install-diagnostics-contract",
	"check:install-diagnostics-contract-self-test",
	"check:codex-config",
	"check:agent-session",
	"check:agent-session-self-test",
	"check:agent-readiness",
	"check:agent-readiness-self-test",
	"check:workflow-recovery-contract",
	"check:workflow-recovery-contract-self-test",
	"check:provider-host-contract",
	"check:provider-host-contract-self-test",
	"check:publication",
	"check:publication-self-test",
	"check:client-config",
	"check:go-unit",
}

var readmeRequiredProseRequirements = []readmeProseRequirement{
	{ID: "matrix-resource-policy-contract", Markers: []string{"validation-matrix", "summary contract", "resource policy", "resource_state_stale", "direct-process", "shell_operator_not_supported", "package script classification", "unclassified package scripts", "reachable validation coverage", "sufficient resource coverage", "expectedScriptFiles", "packageCheckScriptFileReferences", "untrackedCheckScriptFileReferences", "untracked_check_script_file"}},
	{ID: "go-native-workspace-contract", Markers: []string{"Go-native workspace", "build:ts", "TypeScript toolchain", "root TypeScript config", "archived metadata-only", "package scripts", "dependencies", "source directory", "external Node dependencies"}},
	{ID: "script-reference-pnpm-cwd-contract", Markers: []string{"pnpm -C/--dir/--dir=", "package scope", "outside-pnpm-dir"}},
	{ID: "mcp-protocol-smoke-contract", Markers: []string{"check:smoke-contract", "structuredContent", "outputSchema", "annotations", "validation_failed", "internal_error"}},
	{ID: "install-diagnostics-contract", Markers: []string{"smoke:install-rollback", "clientTarget", "sessionReloadRequired", "codex-toml", "runtime process", "win32-native-process-snapshot", "sessionReadinessStatus", "processPreviewLimit", "runtimeProcessListTruncated", "launcherProcessListTruncated", "warningCount", "duplicate runtime process", "currentSessionToolListInspected=false", "--client-tool-list-json", "client-surface-required-tools-observed", "currentSessionToolListRequiredTools", "currentSessionToolListMissingTools", "currentSessionToolListNamespaceObserved", "go-command-unresolved", "restore-go-entrypoint", "missing-entry", "server-entry-invalid", "strict-mode non-zero"}},
	{ID: "agent-integration-readiness-contract", Markers: []string{"check:agent-readiness", "agent integration", "agent decision", "capabilities.list", "provider.health", "evidenceLevel", "maxOutputTokens", "recoverySummary", "dry-run", "expectedPlanId", "idempotencyKey"}},
	{ID: "workflow-recovery-contract", Markers: []string{"check:workflow-recovery-contract", "workflow.run", "expectedPlanId", "idempotencyKey", "recoveryPatches", "innerRecoveryWorkflowInputPatches"}},
	{ID: "provider-host-contract", Markers: []string{"check:provider-host-contract", "provider.health", "windows-host", "DOM", "Maa", "captureReliable", "fallbackRequired"}},
	{ID: "publication-metadata-contract", Markers: []string{"packageManifestBoundary", "private=true", "archived private package manifests", "public entrypoints", "publish metadata", "scripts", "dependencies", "files", "main", "types", "exports", "bin"}},
}

type readmeMatrixDescription struct {
	PhaseScripts                       []string
	AggregateScripts                   []string
	AcceptanceCommands                 []string
	Summary                            any
	ResourcePolicy                     any
	PackageScriptClassifications       []map[string]any
	SupportingPackageScripts           []map[string]any
	UnclassifiedPackageScripts         []string
	ExpectedScriptFiles                []string
	PackageCheckScriptFileReferences   []map[string]any
	UntrackedCheckScriptFileReferences []map[string]any
}

func CheckReadmeCommands(options ReadmeCommandOptions) map[string]any {
	root := options.Root
	if root == "" {
		root = DefaultRoot()
	}
	if absoluteRoot, err := filepath.Abs(root); err == nil {
		root = absoluteRoot
	}
	root = filepath.Clean(root)

	issues := []Issue{}
	addIssue := func(code string, message string, details map[string]any) {
		issue := Issue{"code": code, "message": message}
		for key, value := range details {
			issue[key] = value
		}
		issues = append(issues, issue)
	}

	packageJSONPath := filepath.Join(root, "package.json")
	scripts, packageIssues := readValidationPackageScripts(packageJSONPath)
	issues = append(issues, packageIssues...)
	scriptNames := validationSortedKeys(scripts)
	scriptNameSet := validationStringSet(scriptNames)

	matrixDescription := readmeReadMatrixDescription(root, packageJSONPath, scripts, options, addIssue)
	requiredReadmeCommands := validationUniqueSorted(append(append(append([]string{}, readmeBaseRequiredCommands...), matrixDescription.PhaseScripts...), append(matrixDescription.AggregateScripts, matrixDescription.AcceptanceCommands...)...))

	allowedBuiltinSet := validationStringSet(readmeAllowedPnpmBuiltins)
	readmes := []map[string]any{}
	for _, file := range readmeFiles {
		path := filepath.Join(root, file)
		text, err := os.ReadFile(path)
		if err != nil {
			addIssue("readme_missing", "Localized README file is missing.", map[string]any{"file": file})
			continue
		}
		commands := readmeExtractPnpmCommands(string(bytes.TrimPrefix(text, []byte{0xEF, 0xBB, 0xBF})))
		missingProse := readmeMissingProseRequirements(string(text))
		readmes = append(readmes, map[string]any{
			"file":                     file,
			"commands":                 commands,
			"missingProseRequirements": missingProse,
		})
		unknownCommands := []string{}
		for _, command := range commands {
			if _, allowed := allowedBuiltinSet[command]; allowed {
				continue
			}
			if _, ok := scriptNameSet[command]; !ok {
				unknownCommands = append(unknownCommands, command)
			}
		}
		if len(unknownCommands) > 0 {
			addIssue("unknown_readme_command", "README references a pnpm command that is not a package script or allowed builtin.", map[string]any{
				"file":     file,
				"commands": unknownCommands,
			})
		}
		if len(missingProse) > 0 {
			addIssue("missing_required_readme_prose", "README is missing required validation contract prose markers.", map[string]any{
				"file":         file,
				"requirements": missingProse,
			})
		}
	}

	commandSets := []string{}
	for _, readme := range readmes {
		commandSets = append(commandSets, strings.Join(readmeStringSlice(readme["commands"]), "\n"))
	}
	firstCommandSet := ""
	if len(commandSets) > 0 {
		firstCommandSet = commandSets[0]
	}
	mismatchedReadmes := []string{}
	for index, readme := range readmes {
		if commandSets[index] != firstCommandSet {
			if file, ok := readme["file"].(string); ok {
				mismatchedReadmes = append(mismatchedReadmes, file)
			}
		}
	}
	if len(mismatchedReadmes) > 0 {
		commandSetMap := map[string]any{}
		for _, readme := range readmes {
			if file, ok := readme["file"].(string); ok {
				commandSetMap[file] = readme["commands"]
			}
		}
		var expectedFrom any
		if len(readmes) > 0 {
			expectedFrom = readmes[0]["file"]
		}
		addIssue("readme_command_set_mismatch", "Localized README pnpm command sets must stay synchronized.", map[string]any{
			"expectedFrom": expectedFrom,
			"mismatched":   mismatchedReadmes,
			"commandSets":  commandSetMap,
		})
	}

	allCommandSet := map[string]struct{}{}
	for _, readme := range readmes {
		for _, command := range readmeStringSlice(readme["commands"]) {
			allCommandSet[command] = struct{}{}
		}
	}
	missingRequiredCommands := []string{}
	for _, command := range requiredReadmeCommands {
		if _, ok := allCommandSet[command]; !ok {
			missingRequiredCommands = append(missingRequiredCommands, command)
		}
	}
	if len(missingRequiredCommands) > 0 {
		addIssue("missing_required_readme_command", "README validation command surface is missing required entries.", map[string]any{
			"commands": missingRequiredCommands,
		})
	}

	result := map[string]any{
		"ok":                                       len(issues) == 0,
		"projectRoot":                              root,
		"allowedPnpmBuiltins":                      validationUniqueSorted(readmeAllowedPnpmBuiltins),
		"matrixPhaseScripts":                       matrixDescription.PhaseScripts,
		"matrixAggregateScripts":                   matrixDescription.AggregateScripts,
		"matrixAcceptanceCommands":                 matrixDescription.AcceptanceCommands,
		"matrixSummary":                            matrixDescription.Summary,
		"matrixResourcePolicy":                     matrixDescription.ResourcePolicy,
		"matrixExpectedScriptFiles":                matrixDescription.ExpectedScriptFiles,
		"matrixPackageCheckScriptFileReferences":   matrixDescription.PackageCheckScriptFileReferences,
		"matrixUntrackedCheckScriptFileReferences": matrixDescription.UntrackedCheckScriptFileReferences,
		"requiredReadmeCommands":                   requiredReadmeCommands,
		"requiredReadmeProseRequirements":          readmeProseRequirementsForOutput(),
		"readmes":                                  readmes,
		"packageScriptCount":                       len(scriptNames),
		"issueCount":                               len(issues),
		"issues":                                   issues,
	}
	return result
}

func readmeReadMatrixDescription(root string, packageJSONPath string, scripts map[string]string, options ReadmeCommandOptions, addIssue func(string, string, map[string]any)) readmeMatrixDescription {
	matrixSource := filepath.Join(root, "native", "go", "internal", "devcheck", "validation_matrix.go")
	var matrix map[string]any
	if options.MatrixDescription != nil {
		matrix = options.MatrixDescription
	} else {
		matrixOptions := ValidationMatrixOptions{
			Root:            root,
			PackageJSONPath: packageJSONPath,
			Describe:        true,
		}
		if options.MatrixDefinition != nil {
			matrixOptions.Definition = options.MatrixDefinition
		}
		matrix = readmeMapFromValue(CheckValidationMatrix(matrixOptions))
	}
	if matrix == nil {
		addIssue("validation_matrix_describe_invalid", "validation matrix describe output must be JSON-compatible.", map[string]any{
			"path": matrixSource,
		})
		return readmeMatrixDescription{}
	}

	validationPhases, ok := readmeMapSliceWithPresence(matrix, "validationPhases")
	if !ok {
		addIssue("validation_matrix_describe_missing_phases", "validation matrix describe must expose validationPhases.", map[string]any{"path": matrixSource})
		return readmeMatrixDescription{}
	}
	tracks, ok := readmeMapSliceWithPresence(matrix, "tracks")
	if !ok {
		addIssue("validation_matrix_describe_missing_tracks", "validation matrix describe must expose tracks.", map[string]any{"path": matrixSource})
		return readmeMatrixDescription{}
	}
	summary, hasSummary := matrix["summary"].(map[string]any)
	if !hasSummary || summary == nil {
		addIssue("validation_matrix_describe_missing_summary", "validation matrix describe must expose summary counts.", map[string]any{"path": matrixSource})
		return readmeMatrixDescription{}
	}
	packageScriptClassifications, hasPackageScriptClassifications := readmeMapSliceWithPresence(matrix, "packageScriptClassifications")
	if !hasPackageScriptClassifications {
		addIssue("validation_matrix_describe_missing_package_script_classifications", "validation matrix describe must expose packageScriptClassifications.", map[string]any{"path": matrixSource})
	}
	supportingPackageScripts, hasSupportingPackageScripts := readmeMapSliceWithPresence(matrix, "supportingPackageScripts")
	if !hasSupportingPackageScripts {
		addIssue("validation_matrix_describe_missing_supporting_package_scripts", "validation matrix describe must expose supportingPackageScripts.", map[string]any{"path": matrixSource})
	}
	unclassifiedPackageScripts, hasUnclassifiedPackageScripts := readmeStringSliceWithPresence(matrix, "unclassifiedPackageScripts")
	if !hasUnclassifiedPackageScripts {
		addIssue("validation_matrix_describe_missing_unclassified_package_scripts", "validation matrix describe must expose unclassifiedPackageScripts.", map[string]any{"path": matrixSource})
	}
	expectedScriptFiles, hasExpectedScriptFiles := readmeStringSliceWithPresence(matrix, "expectedScriptFiles")
	if !hasExpectedScriptFiles {
		addIssue("validation_matrix_describe_missing_expected_script_files", "validation matrix describe must expose expectedScriptFiles.", map[string]any{"path": matrixSource})
	}
	packageCheckScriptFileReferences, hasPackageCheckScriptFileReferences := readmeMapSliceWithPresence(matrix, "packageCheckScriptFileReferences")
	if !hasPackageCheckScriptFileReferences {
		addIssue("validation_matrix_describe_missing_package_check_script_file_references", "validation matrix describe must expose packageCheckScriptFileReferences.", map[string]any{"path": matrixSource})
	}
	untrackedCheckScriptFileReferences, hasUntrackedCheckScriptFileReferences := readmeMapSliceWithPresence(matrix, "untrackedCheckScriptFileReferences")
	if !hasUntrackedCheckScriptFileReferences {
		addIssue("validation_matrix_describe_missing_untracked_check_script_file_references", "validation matrix describe must expose untrackedCheckScriptFileReferences.", map[string]any{"path": matrixSource})
	}

	phaseScripts := validationUniqueSorted(readmeMapStringFields(validationPhases, "script"))
	aggregateEntrypointMaps := readmeMapSlice(matrix["aggregateValidationEntrypoints"])
	aggregateScripts := validationUniqueSorted(readmeMapStringFields(aggregateEntrypointMaps, "script"))
	acceptanceCommands := validationUniqueSorted(readmeTrackAcceptanceCommands(tracks))
	phaseCommands := validationUniqueSorted(readmePhaseCommands(validationPhases))
	phaseReachableCommands := validationUniqueSorted(append(phaseScripts, phaseCommands...))
	matrixCommands := validationUniqueSorted(append(append(append(acceptanceCommands, aggregateScripts...), phaseScripts...), phaseCommands...))
	resourceClassCounts := validationCountValues(readmeMapStringFields(validationPhases, "resourceClass"), []string{"low", "medium", "high"})
	serialPhaseOrder := readmeMapStringFields(validationPhases, "id")
	aggregateEntrypoints := readmeAggregateSummaries(aggregateEntrypointMaps)
	scriptNames := validationSortedKeys(scripts)
	scriptNameSet := validationStringSet(scriptNames)
	expectedScriptFileSet := validationStringSet(expectedScriptFiles)
	supportingPackageScriptNames := validationStringSet(readmeMapStringFields(supportingPackageScripts, "script"))
	classificationsByScript := map[string]map[string]any{}
	classificationScriptList := []string{}
	for _, entry := range packageScriptClassifications {
		if script, ok := entry["script"].(string); ok && script != "" {
			classificationScriptList = append(classificationScriptList, script)
			classificationsByScript[script] = entry
		}
	}
	classificationScriptNames := validationStringSet(classificationScriptList)
	supportingReachableCoverageCount := 0
	supportingSufficientCoverageCount := 0
	for _, entry := range supportingPackageScripts {
		script, _ := entry["script"].(string)
		classification := classificationsByScript[script]
		if len(readmeStringSlice(classification["reachableCoveredBy"])) > 0 {
			supportingReachableCoverageCount++
		}
		supportingRank := readmeResourceClassRank(entry["resourceClass"])
		coverageRank := readmeResourceClassRank(classification["reachableCoverageResourceClass"])
		if coverageRank != 0 && supportingRank != 0 && coverageRank >= supportingRank {
			supportingSufficientCoverageCount++
		}
	}

	summaryMismatches := []map[string]any{}
	readmeAddMismatch := func(field string, expected any, actual any) {
		if !readmeValuesMatch(actual, expected) {
			summaryMismatches = append(summaryMismatches, map[string]any{"field": field, "expected": expected, "actual": actual})
		}
	}
	readmeAddMismatch("trackCount", len(tracks), summary["trackCount"])
	readmeAddMismatch("phaseCount", len(validationPhases), summary["phaseCount"])
	readmeAddMismatch("aggregateEntrypointCount", len(aggregateEntrypointMaps), summary["aggregateEntrypointCount"])
	readmeAddMismatch("acceptanceCommandCount", len(acceptanceCommands), summary["acceptanceCommandCount"])
	readmeAddMismatch("phaseReachableCommandCount", len(phaseReachableCommands), summary["phaseReachableCommandCount"])
	readmeAddMismatch("matrixCommandCount", len(matrixCommands), summary["matrixCommandCount"])
	readmeAddMismatch("packageScriptCount", len(scriptNames), summary["packageScriptCount"])
	readmeAddMismatch("classifiedPackageScriptCount", readmeClassifiedPackageScriptCount(packageScriptClassifications), summary["classifiedPackageScriptCount"])
	readmeAddMismatch("supportingPackageScriptCount", len(supportingPackageScripts), summary["supportingPackageScriptCount"])
	readmeAddMismatch("supportingPackageScriptReachableCoverageCount", supportingReachableCoverageCount, summary["supportingPackageScriptReachableCoverageCount"])
	readmeAddMismatch("supportingPackageScriptSufficientCoverageCount", supportingSufficientCoverageCount, summary["supportingPackageScriptSufficientCoverageCount"])
	readmeAddMismatch("unclassifiedPackageScriptCount", len(unclassifiedPackageScripts), summary["unclassifiedPackageScriptCount"])
	readmeAddMismatch("resourceClassCounts", resourceClassCounts, summary["resourceClassCounts"])
	readmeAddMismatch("serialPhaseOrder", serialPhaseOrder, summary["serialPhaseOrder"])
	readmeAddMismatch("aggregateEntrypoints", aggregateEntrypoints, summary["aggregateEntrypoints"])
	if len(summaryMismatches) > 0 {
		addIssue("validation_matrix_describe_summary_mismatch", "validation matrix describe summary counts must match exposed matrix content.", map[string]any{
			"path":       matrixSource,
			"mismatches": summaryMismatches,
		})
	}

	duplicateClassificationScripts := validationDuplicateValues(classificationScriptList)
	if len(duplicateClassificationScripts) > 0 {
		addIssue("validation_matrix_describe_duplicate_package_script_classification", "validation matrix describe packageScriptClassifications must contain one entry per package script.", map[string]any{
			"path":    matrixSource,
			"scripts": duplicateClassificationScripts,
		})
	}
	unknownClassificationScripts := []string{}
	for scriptName := range classificationScriptNames {
		if _, ok := scriptNameSet[scriptName]; !ok {
			unknownClassificationScripts = append(unknownClassificationScripts, scriptName)
		}
	}
	sort.Strings(unknownClassificationScripts)
	if len(unknownClassificationScripts) > 0 {
		addIssue("validation_matrix_describe_unknown_package_script_classification", "validation matrix describe packageScriptClassifications must not reference unknown package scripts.", map[string]any{
			"path":    matrixSource,
			"scripts": unknownClassificationScripts,
		})
	}
	for index, entry := range packageScriptClassifications {
		script := readmeNullableString(entry["script"])
		classification, _ := entry["classification"].(string)
		isUnclassified := classification == "unclassified"
		if classification == "" {
			addIssue("validation_matrix_describe_package_script_classification_missing_role", "validation matrix describe packageScriptClassifications entries must declare a classification role.", map[string]any{
				"path":   matrixSource,
				"index":  index,
				"script": script,
			})
		}
		if behavior, ok := entry["defaultBehavior"].(string); !ok || behavior == "" {
			addIssue("validation_matrix_describe_package_script_classification_missing_behavior", "validation matrix describe packageScriptClassifications entries must describe default behavior.", map[string]any{
				"path":           matrixSource,
				"index":          index,
				"script":         script,
				"classification": readmeNullableString(classification),
			})
		}
		if isUnclassified {
			if entry["resourceClass"] != nil {
				addIssue("validation_matrix_describe_package_script_classification_resource_class_invalid", "validation matrix describe unclassified package script entries must use resourceClass=null.", map[string]any{
					"path":          matrixSource,
					"index":         index,
					"script":        script,
					"resourceClass": readmeNullableAny(entry["resourceClass"]),
				})
			}
			coveredBy, hasCoveredBy := entry["coveredBy"].([]any)
			if !hasCoveredBy || len(coveredBy) > 0 {
				addIssue("validation_matrix_describe_package_script_classification_coverage_invalid", "validation matrix describe unclassified package script entries must expose an empty coveredBy array.", map[string]any{
					"path":      matrixSource,
					"index":     index,
					"script":    script,
					"coveredBy": readmeNullableAny(entry["coveredBy"]),
				})
			}
			continue
		}
		if readmeResourceClassRank(entry["resourceClass"]) == 0 {
			addIssue("validation_matrix_describe_package_script_classification_resource_class_invalid", "validation matrix describe classified package script entries must expose a valid resource class.", map[string]any{
				"path":           matrixSource,
				"index":          index,
				"script":         script,
				"classification": readmeNullableString(classification),
				"resourceClass":  readmeNullableAny(entry["resourceClass"]),
			})
		}
		coveredBy := readmeStringSlice(entry["coveredBy"])
		if len(coveredBy) == 0 {
			addIssue("validation_matrix_describe_package_script_classification_coverage_invalid", "validation matrix describe classified package script entries must expose non-empty coveredBy package script references.", map[string]any{
				"path":           matrixSource,
				"index":          index,
				"script":         script,
				"classification": readmeNullableString(classification),
				"coveredBy":      readmeNullableAny(entry["coveredBy"]),
			})
			continue
		}
		unknownCoveredBy := []string{}
		for _, command := range coveredBy {
			if _, ok := scriptNameSet[command]; !ok {
				unknownCoveredBy = append(unknownCoveredBy, command)
			}
		}
		if len(unknownCoveredBy) > 0 {
			addIssue("validation_matrix_describe_package_script_classification_coverage_unknown", "validation matrix describe packageScriptClassifications coveredBy entries must reference existing package scripts.", map[string]any{
				"path":           matrixSource,
				"index":          index,
				"script":         script,
				"classification": readmeNullableString(classification),
				"coveredBy":      unknownCoveredBy,
			})
		}
	}
	missingClassificationScripts := []string{}
	for _, scriptName := range scriptNames {
		if _, ok := classificationScriptNames[scriptName]; !ok {
			missingClassificationScripts = append(missingClassificationScripts, scriptName)
		}
	}
	if len(missingClassificationScripts) > 0 {
		addIssue("validation_matrix_describe_package_script_classification_missing", "validation matrix describe packageScriptClassifications must cover every package script.", map[string]any{
			"path":    matrixSource,
			"scripts": missingClassificationScripts,
		})
	}
	missingSupportingClassifications := []string{}
	for scriptName := range supportingPackageScriptNames {
		if _, ok := classificationsByScript[scriptName]; !ok {
			missingSupportingClassifications = append(missingSupportingClassifications, scriptName)
		}
	}
	sort.Strings(missingSupportingClassifications)
	if len(missingSupportingClassifications) > 0 {
		addIssue("validation_matrix_describe_supporting_classification_missing", "validation matrix describe packageScriptClassifications must include each supporting package script.", map[string]any{
			"path":    matrixSource,
			"scripts": missingSupportingClassifications,
		})
	}
	unclassifiedClassificationScripts := []string{}
	for _, entry := range packageScriptClassifications {
		if entry["classification"] == "unclassified" {
			if script, ok := entry["script"].(string); ok && script != "" {
				unclassifiedClassificationScripts = append(unclassifiedClassificationScripts, script)
			}
		}
	}
	sort.Strings(unclassifiedClassificationScripts)
	unclassifiedScriptNames := validationStringSet(unclassifiedPackageScripts)
	unknownUnclassifiedScripts := []string{}
	for _, scriptName := range unclassifiedPackageScripts {
		if _, ok := scriptNameSet[scriptName]; !ok {
			unknownUnclassifiedScripts = append(unknownUnclassifiedScripts, scriptName)
		}
	}
	if len(unknownUnclassifiedScripts) > 0 {
		addIssue("validation_matrix_describe_unknown_unclassified_package_script", "validation matrix describe unclassifiedPackageScripts must not reference unknown package scripts.", map[string]any{
			"path":    matrixSource,
			"scripts": unknownUnclassifiedScripts,
		})
	}
	missingUnclassifiedScripts := []string{}
	for _, scriptName := range unclassifiedClassificationScripts {
		if _, ok := unclassifiedScriptNames[scriptName]; !ok {
			missingUnclassifiedScripts = append(missingUnclassifiedScripts, scriptName)
		}
	}
	extraUnclassifiedScripts := []string{}
	classificationUnclassifiedSet := validationStringSet(unclassifiedClassificationScripts)
	for _, scriptName := range unclassifiedPackageScripts {
		if _, ok := classificationUnclassifiedSet[scriptName]; !ok {
			extraUnclassifiedScripts = append(extraUnclassifiedScripts, scriptName)
		}
	}
	if len(missingUnclassifiedScripts) > 0 || len(extraUnclassifiedScripts) > 0 {
		addIssue("validation_matrix_describe_unclassified_package_scripts_mismatch", "validation matrix describe unclassifiedPackageScripts must match packageScriptClassifications entries marked unclassified.", map[string]any{
			"path":    matrixSource,
			"missing": missingUnclassifiedScripts,
			"extra":   extraUnclassifiedScripts,
		})
	}
	if readmeHasInvalidStringEntries(matrix["expectedScriptFiles"]) {
		addIssue("validation_matrix_describe_invalid_expected_script_file", "validation matrix describe expectedScriptFiles entries must be non-empty strings.", map[string]any{
			"path":    matrixSource,
			"entries": matrix["expectedScriptFiles"],
		})
	}
	if len(untrackedCheckScriptFileReferences) > 0 {
		addIssue("validation_matrix_describe_untracked_check_script_file_reference", "validation matrix describe must not expose untracked check script file references.", map[string]any{
			"path":       matrixSource,
			"references": untrackedCheckScriptFileReferences,
		})
	}
	validMatrixCheckScriptFileReferences := []map[string]any{}
	for index, entry := range packageCheckScriptFileReferences {
		scriptName, scriptOK := entry["scriptName"].(string)
		scriptPath, pathOK := entry["path"].(string)
		if !scriptOK || scriptName == "" || !pathOK || scriptPath == "" {
			addIssue("validation_matrix_describe_check_script_file_reference_invalid", "validation matrix describe packageCheckScriptFileReferences entries must expose non-empty scriptName and path.", map[string]any{
				"path":      matrixSource,
				"index":     index,
				"reference": entry,
			})
			continue
		}
		validMatrixCheckScriptFileReferences = append(validMatrixCheckScriptFileReferences, map[string]any{"scriptName": scriptName, "path": scriptPath})
		if !strings.HasPrefix(scriptName, "check:") {
			addIssue("validation_matrix_describe_check_script_file_reference_non_check_script", "validation matrix describe packageCheckScriptFileReferences must only reference check:* package scripts.", map[string]any{
				"path":       matrixSource,
				"index":      index,
				"scriptName": scriptName,
				"scriptPath": scriptPath,
			})
		}
		if _, ok := scriptNameSet[scriptName]; !ok {
			addIssue("validation_matrix_describe_check_script_file_reference_unknown_script", "validation matrix describe packageCheckScriptFileReferences must reference existing package scripts.", map[string]any{
				"path":       matrixSource,
				"index":      index,
				"scriptName": scriptName,
				"scriptPath": scriptPath,
			})
		}
		if _, ok := expectedScriptFileSet[scriptPath]; !ok {
			addIssue("validation_matrix_describe_check_script_file_reference_unexpected_path", "validation matrix describe packageCheckScriptFileReferences paths must be listed in expectedScriptFiles.", map[string]any{
				"path":       matrixSource,
				"index":      index,
				"scriptName": scriptName,
				"scriptPath": scriptPath,
			})
		}
	}
	actualPackageCheckScriptFileReferences := readmePackageCheckScriptFileReferences(scripts)
	matrixReferenceKeys := readmeReferenceKeySet(validMatrixCheckScriptFileReferences)
	actualReferenceKeys := readmeReferenceKeySet(actualPackageCheckScriptFileReferences)
	missingMatrixReferences := []map[string]any{}
	for _, reference := range actualPackageCheckScriptFileReferences {
		if _, ok := matrixReferenceKeys[readmeReferenceKey(reference)]; !ok {
			missingMatrixReferences = append(missingMatrixReferences, reference)
		}
	}
	extraMatrixReferences := []map[string]any{}
	for _, reference := range validMatrixCheckScriptFileReferences {
		scriptName, _ := reference["scriptName"].(string)
		if _, ok := scriptNameSet[scriptName]; ok && strings.HasPrefix(scriptName, "check:") {
			if _, found := actualReferenceKeys[readmeReferenceKey(reference)]; !found {
				extraMatrixReferences = append(extraMatrixReferences, reference)
			}
		}
	}
	if len(missingMatrixReferences) > 0 || len(extraMatrixReferences) > 0 {
		addIssue("validation_matrix_describe_check_script_file_references_mismatch", "validation matrix describe packageCheckScriptFileReferences must match check:* package scripts that call node scripts/*.mjs.", map[string]any{
			"path":    matrixSource,
			"missing": missingMatrixReferences,
			"extra":   extraMatrixReferences,
		})
	}
	resourcePolicy, hasResourcePolicy := matrix["resourcePolicy"].(map[string]any)
	if !hasResourcePolicy || resourcePolicy == nil {
		addIssue("validation_matrix_describe_missing_resource_policy", "validation matrix describe must expose resource policy.", map[string]any{"path": matrixSource})
		return readmeMatrixDescription{
			PhaseScripts:                       phaseScripts,
			AggregateScripts:                   aggregateScripts,
			AcceptanceCommands:                 acceptanceCommands,
			Summary:                            summary,
			ResourcePolicy:                     nil,
			PackageScriptClassifications:       packageScriptClassifications,
			SupportingPackageScripts:           supportingPackageScripts,
			UnclassifiedPackageScripts:         unclassifiedPackageScripts,
			ExpectedScriptFiles:                expectedScriptFiles,
			PackageCheckScriptFileReferences:   packageCheckScriptFileReferences,
			UntrackedCheckScriptFileReferences: untrackedCheckScriptFileReferences,
		}
	}
	resourcePolicyMismatches := []map[string]any{}
	for _, entry := range []struct {
		field    string
		expected any
	}{
		{"defaultAllowedResourceClass", "low"},
		{"mediumRequiresSelfState", true},
		{"selfStateMaxAgeSeconds", 600},
		{"highRequiresRisk", "ok"},
		{"dangerBlocksNonLow", true},
		{"serialExecution", true},
	} {
		if !readmeValuesMatch(resourcePolicy[entry.field], entry.expected) {
			resourcePolicyMismatches = append(resourcePolicyMismatches, map[string]any{
				"field":    entry.field,
				"expected": entry.expected,
				"actual":   resourcePolicy[entry.field],
			})
		}
	}
	if len(resourcePolicyMismatches) > 0 {
		addIssue("validation_matrix_describe_resource_policy_mismatch", "validation matrix describe resource policy must match runnable phase safety defaults.", map[string]any{
			"path":       matrixSource,
			"mismatches": resourcePolicyMismatches,
		})
	}
	return readmeMatrixDescription{
		PhaseScripts:                       phaseScripts,
		AggregateScripts:                   aggregateScripts,
		AcceptanceCommands:                 acceptanceCommands,
		Summary:                            summary,
		ResourcePolicy:                     resourcePolicy,
		PackageScriptClassifications:       packageScriptClassifications,
		SupportingPackageScripts:           supportingPackageScripts,
		UnclassifiedPackageScripts:         unclassifiedPackageScripts,
		ExpectedScriptFiles:                expectedScriptFiles,
		PackageCheckScriptFileReferences:   packageCheckScriptFileReferences,
		UntrackedCheckScriptFileReferences: untrackedCheckScriptFileReferences,
	}
}

func readmeProseRequirementsForOutput() []map[string]any {
	result := []map[string]any{}
	for _, requirement := range readmeRequiredProseRequirements {
		result = append(result, map[string]any{"id": requirement.ID, "markers": requirement.Markers})
	}
	return result
}

func readmeExtractPnpmCommands(text string) []string {
	pattern := regexp.MustCompile(`(?m)^\s*corepack\s+pnpm\s+([^\s` + "`" + `]+)`)
	matches := pattern.FindAllStringSubmatch(text, -1)
	commands := []string{}
	for _, match := range matches {
		if len(match) > 1 {
			commands = append(commands, match[1])
		}
	}
	return validationUniqueSorted(commands)
}

func readmeMissingProseRequirements(text string) []map[string]any {
	normalized := strings.Join(strings.Fields(text), " ")
	result := []map[string]any{}
	for _, requirement := range readmeRequiredProseRequirements {
		missingMarkers := []string{}
		for _, marker := range requirement.Markers {
			if !strings.Contains(normalized, marker) {
				missingMarkers = append(missingMarkers, marker)
			}
		}
		if len(missingMarkers) > 0 {
			result = append(result, map[string]any{"id": requirement.ID, "missingMarkers": missingMarkers})
		}
	}
	return result
}

func readmeMapFromValue(value any) map[string]any {
	payload, err := json.Marshal(value)
	if err != nil {
		return nil
	}
	var decoded map[string]any
	if err := json.Unmarshal(payload, &decoded); err != nil {
		return nil
	}
	return decoded
}

func readmeMapSliceWithPresence(value map[string]any, field string) ([]map[string]any, bool) {
	raw, ok := value[field]
	if !ok {
		return []map[string]any{}, false
	}
	if maps, ok := raw.([]map[string]any); ok {
		return append([]map[string]any{}, maps...), true
	}
	items, ok := raw.([]any)
	if !ok {
		return []map[string]any{}, false
	}
	result := []map[string]any{}
	for _, item := range items {
		if entry, ok := item.(map[string]any); ok {
			result = append(result, entry)
		}
	}
	return result, true
}

func readmeStringSliceWithPresence(value map[string]any, field string) ([]string, bool) {
	raw, ok := value[field]
	if !ok {
		return []string{}, false
	}
	if stringsValue, ok := raw.([]string); ok {
		return append([]string{}, stringsValue...), true
	}
	items, ok := raw.([]any)
	if !ok {
		return []string{}, false
	}
	return readmeStringSlice(items), true
}

func readmeMapSlice(value any) []map[string]any {
	if maps, ok := value.([]map[string]any); ok {
		return append([]map[string]any{}, maps...)
	}
	items, ok := value.([]any)
	if !ok {
		return []map[string]any{}
	}
	result := []map[string]any{}
	for _, item := range items {
		if entry, ok := item.(map[string]any); ok {
			result = append(result, entry)
		}
	}
	return result
}

func readmeStringSlice(value any) []string {
	items, ok := value.([]any)
	if !ok {
		if stringsValue, ok := value.([]string); ok {
			return append([]string{}, stringsValue...)
		}
		return []string{}
	}
	result := []string{}
	for _, item := range items {
		if text, ok := item.(string); ok {
			result = append(result, text)
		}
	}
	return result
}

func readmeMapStringFields(items []map[string]any, field string) []string {
	result := []string{}
	for _, item := range items {
		if text, ok := item[field].(string); ok && text != "" {
			result = append(result, text)
		}
	}
	return result
}

func readmeTrackAcceptanceCommands(tracks []map[string]any) []string {
	result := []string{}
	for _, track := range tracks {
		result = append(result, readmeStringSlice(track["acceptance"])...)
	}
	return result
}

func readmePhaseCommands(phases []map[string]any) []string {
	result := []string{}
	for _, phase := range phases {
		result = append(result, readmeStringSlice(phase["commands"])...)
	}
	return result
}

func readmeAggregateSummaries(aggregates []map[string]any) []map[string]any {
	result := []map[string]any{}
	for _, entrypoint := range aggregates {
		result = append(result, map[string]any{
			"id":            readmeNullableString(entrypoint["id"]),
			"script":        readmeNullableString(entrypoint["script"]),
			"resourceClass": readmeNullableString(entrypoint["resourceClass"]),
			"mode":          readmeNullableString(entrypoint["mode"]),
			"phaseCount":    len(readmeStringSlice(entrypoint["phases"])),
		})
	}
	return result
}

func readmeClassifiedPackageScriptCount(classifications []map[string]any) int {
	count := 0
	for _, entry := range classifications {
		if entry["classification"] != "unclassified" {
			count++
		}
	}
	return count
}

func readmeResourceClassRank(value any) int {
	text, ok := value.(string)
	if !ok {
		return 0
	}
	return validationResourceClassRanks[text]
}

func readmeValuesMatch(left any, right any) bool {
	leftPayload, leftErr := json.Marshal(left)
	rightPayload, rightErr := json.Marshal(right)
	if leftErr == nil && rightErr == nil {
		return string(leftPayload) == string(rightPayload)
	}
	return reflect.DeepEqual(left, right)
}

func readmeHasInvalidStringEntries(value any) bool {
	items, ok := value.([]any)
	if !ok {
		return false
	}
	for _, item := range items {
		text, ok := item.(string)
		if !ok || text == "" {
			return true
		}
	}
	return false
}

func readmePackageCheckScriptFileReferences(scripts map[string]string) []map[string]any {
	references := []map[string]any{}
	for _, scriptName := range validationSortedKeys(scripts) {
		if !strings.HasPrefix(scriptName, "check:") {
			continue
		}
		for _, scriptPath := range validationExtractNodeScriptFileReferences(scripts[scriptName]) {
			references = append(references, map[string]any{"scriptName": scriptName, "path": scriptPath})
		}
	}
	return references
}

func readmeReferenceKeySet(references []map[string]any) map[string]struct{} {
	result := map[string]struct{}{}
	for _, reference := range references {
		result[readmeReferenceKey(reference)] = struct{}{}
	}
	return result
}

func readmeReferenceKey(reference map[string]any) string {
	return readmeStringValue(reference["scriptName"]) + "\n" + readmeStringValue(reference["path"])
}

func readmeStringValue(value any) string {
	if text, ok := value.(string); ok {
		return text
	}
	return ""
}

func readmeNullableString(value any) any {
	if text, ok := value.(string); ok && text != "" {
		return text
	}
	return nil
}

func readmeNullableAny(value any) any {
	if value == nil {
		return nil
	}
	return value
}
