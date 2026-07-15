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
var readmeBaseRequiredCommands = []string{
	"install:dev",
	"check:validation-matrix",
	"check:validation-self-test",
	"check:workspace",
	"check:workspace-self-test",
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
	{ID: "matrix-resource-policy-contract", Markers: []string{"validation-matrix", "summary contract", "resource policy", "resource_state_stale", "direct-process", "taskRegistry", "invalid_task_definition", "task classification", "unclassified tasks", "reachable validation coverage", "sufficient resource coverage"}},
	{ID: "go-only-workspace-contract", Markers: []string{"Go-only workspace", "native/go/go.mod", "module boundary", "legacy_workspace_path_present", "legacy workspace metadata", "external script surfaces", "goModulePaths", "nonGoSourcePaths", "runtimeMigrationMarkers", "nativeHandlers", "clientEntrypoint", "go_module_boundary_mismatch", "non_go_source_present", "runtime_migration_status_present", "catalog_handler_mismatch", "client_entrypoint_invalid"}},
	{ID: "mcp-protocol-smoke-contract", Markers: []string{"check:smoke-contract", "structuredContent", "outputSchema", "annotations", "validation_failed", "internal_error"}},
	{ID: "install-diagnostics-contract", Markers: []string{"smoke:install-rollback", "clientTarget", "sessionReloadRequired", "codex-toml", "runtime process", "win32-native-process-snapshot", "sessionReadinessStatus", "processPreviewLimit", "runtimeProcessListTruncated", "launcherProcessListTruncated", "warningCount", "duplicate runtime process", "currentSessionToolListInspected=false", "--client-tool-list-json", "client-surface-required-tools-observed", "currentSessionToolListRequiredTools", "currentSessionToolListMissingTools", "currentSessionToolListNamespaceObserved", "go-command-unresolved", "restore-go-entrypoint", "missing-entry", "server-entry-invalid", "strict-mode non-zero"}},
	{ID: "agent-integration-readiness-contract", Markers: []string{"check:agent-readiness", "agent integration", "agent decision", "capabilities.list", "provider.health", "evidenceLevel", "maxOutputTokens", "recoverySummary", "dry-run", "expectedPlanId", "idempotencyKey"}},
	{ID: "workflow-recovery-contract", Markers: []string{"check:workflow-recovery-contract", "workflow.run", "expectedPlanId", "idempotencyKey", "recoveryPatches", "innerRecoveryWorkflowInputPatches"}},
	{ID: "provider-host-contract", Markers: []string{"check:provider-host-contract", "provider.health", "windows-host", "DOM", "Maa", "captureReliable", "fallbackRequired"}},
	{ID: "publication-metadata-contract", Markers: []string{"goModuleBoundary", "goModulePaths", "nonGoSourcePaths", "runtimeMigrationMarkers", "nativeHandlers", "clientEntrypoint", "legacyWorkspacePaths", "legacy_workspace_surface_tracked", "non_go_source_tracked", "runtime_migration_status_tracked", "client_entrypoint_not_tracked", "trackedDocs", "trackedInternalPaths", "ignoredPaths"}},
}

type readmeMatrixDescription struct {
	PhaseTasks          []string
	AggregateTasks      []string
	AcceptanceCommands  []string
	Summary             any
	ResourcePolicy      any
	TaskClassifications []map[string]any
	SupportingTasks     []map[string]any
	UnclassifiedTasks   []string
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

	tasks := validationTaskMap(DefaultTaskDefinitions())
	taskCommands := validationTaskCommandStrings(tasks)
	taskNames := validationSortedKeys(taskCommands)
	taskNameSet := validationStringSet(taskNames)

	matrixDescription := readmeReadMatrixDescription(root, taskCommands, options, addIssue)
	requiredReadmeCommands := validationUniqueSorted(append(append(append([]string{}, readmeBaseRequiredCommands...), matrixDescription.PhaseTasks...), append(matrixDescription.AggregateTasks, matrixDescription.AcceptanceCommands...)...))

	readmes := []map[string]any{}
	for _, file := range readmeFiles {
		path := filepath.Join(root, file)
		text, err := os.ReadFile(path)
		if err != nil {
			addIssue("readme_missing", "Localized README file is missing.", map[string]any{"file": file})
			continue
		}
		commands := readmeExtractTaskCommands(string(bytes.TrimPrefix(text, []byte{0xEF, 0xBB, 0xBF})))
		missingProse := readmeMissingProseRequirements(string(text))
		readmes = append(readmes, map[string]any{
			"file":                     file,
			"commands":                 commands,
			"missingProseRequirements": missingProse,
		})
		unknownCommands := []string{}
		for _, command := range commands {
			if _, ok := taskNameSet[command]; !ok {
				unknownCommands = append(unknownCommands, command)
			}
		}
		if len(unknownCommands) > 0 {
			addIssue("unknown_readme_command", "README references a task id that is not registered by the Go task runner.", map[string]any{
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
		addIssue("readme_command_set_mismatch", "Localized README Go task command sets must stay synchronized.", map[string]any{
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
		"ok":                              len(issues) == 0,
		"projectRoot":                     root,
		"matrixPhaseTasks":                matrixDescription.PhaseTasks,
		"matrixAggregateTasks":            matrixDescription.AggregateTasks,
		"matrixAcceptanceCommands":        matrixDescription.AcceptanceCommands,
		"matrixSummary":                   matrixDescription.Summary,
		"matrixResourcePolicy":            matrixDescription.ResourcePolicy,
		"requiredReadmeCommands":          requiredReadmeCommands,
		"requiredReadmeProseRequirements": readmeProseRequirementsForOutput(),
		"readmes":                         readmes,
		"taskCount":                       len(taskNames),
		"issueCount":                      len(issues),
		"issues":                          issues,
	}
	return result
}

func readmeReadMatrixDescription(root string, taskCommands map[string]string, options ReadmeCommandOptions, addIssue func(string, string, map[string]any)) readmeMatrixDescription {
	matrixSource := filepath.Join(root, "native", "go", "internal", "devcheck", "validation_matrix.go")
	var matrix map[string]any
	if options.MatrixDescription != nil {
		matrix = options.MatrixDescription
	} else {
		matrixOptions := ValidationMatrixOptions{Root: root, Describe: true}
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
	taskClassifications, hasTaskClassifications := readmeMapSliceWithPresence(matrix, "taskClassifications")
	if !hasTaskClassifications {
		addIssue("validation_matrix_describe_missing_task_classifications", "validation matrix describe must expose taskClassifications.", map[string]any{"path": matrixSource})
	}
	supportingTasks, hasSupportingTasks := readmeMapSliceWithPresence(matrix, "supportingTasks")
	if !hasSupportingTasks {
		addIssue("validation_matrix_describe_missing_supporting_tasks", "validation matrix describe must expose supportingTasks.", map[string]any{"path": matrixSource})
	}
	unclassifiedTasks, hasUnclassifiedTasks := readmeStringSliceWithPresence(matrix, "unclassifiedTasks")
	if !hasUnclassifiedTasks {
		addIssue("validation_matrix_describe_missing_unclassified_tasks", "validation matrix describe must expose unclassifiedTasks.", map[string]any{"path": matrixSource})
	}

	phaseTasks := validationUniqueSorted(readmeMapStringFields(validationPhases, "task"))
	aggregateEntrypointMaps := readmeMapSlice(matrix["aggregateValidationEntrypoints"])
	aggregateTasks := validationUniqueSorted(readmeMapStringFields(aggregateEntrypointMaps, "task"))
	acceptanceCommands := validationUniqueSorted(readmeTrackAcceptanceCommands(tracks))
	phaseCommands := validationUniqueSorted(readmePhaseCommands(validationPhases))
	phaseReachableCommands := validationUniqueSorted(append(phaseTasks, phaseCommands...))
	matrixCommands := validationUniqueSorted(append(append(append(acceptanceCommands, aggregateTasks...), phaseTasks...), phaseCommands...))
	resourceClassCounts := validationCountValues(readmeMapStringFields(validationPhases, "resourceClass"), []string{"low", "medium", "high"})
	serialPhaseOrder := readmeMapStringFields(validationPhases, "id")
	aggregateEntrypoints := readmeAggregateSummaries(aggregateEntrypointMaps)
	taskNames := validationSortedKeys(taskCommands)
	taskNameSet := validationStringSet(taskNames)
	supportingTaskNames := validationStringSet(readmeMapStringFields(supportingTasks, "task"))
	classificationsByTask := map[string]map[string]any{}
	classificationTaskList := []string{}
	for _, entry := range taskClassifications {
		if task, ok := entry["task"].(string); ok && task != "" {
			classificationTaskList = append(classificationTaskList, task)
			classificationsByTask[task] = entry
		}
	}
	classificationTaskNames := validationStringSet(classificationTaskList)
	supportingReachableCoverageCount := 0
	supportingSufficientCoverageCount := 0
	for _, entry := range supportingTasks {
		task, _ := entry["task"].(string)
		classification := classificationsByTask[task]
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
	readmeAddMismatch("taskCount", len(taskNames), summary["taskCount"])
	readmeAddMismatch("classifiedTaskCount", readmeClassifiedTaskCount(taskClassifications), summary["classifiedTaskCount"])
	readmeAddMismatch("supportingTaskCount", len(supportingTasks), summary["supportingTaskCount"])
	readmeAddMismatch("supportingTaskReachableCoverageCount", supportingReachableCoverageCount, summary["supportingTaskReachableCoverageCount"])
	readmeAddMismatch("supportingTaskSufficientCoverageCount", supportingSufficientCoverageCount, summary["supportingTaskSufficientCoverageCount"])
	readmeAddMismatch("unclassifiedTaskCount", len(unclassifiedTasks), summary["unclassifiedTaskCount"])
	readmeAddMismatch("resourceClassCounts", resourceClassCounts, summary["resourceClassCounts"])
	readmeAddMismatch("serialPhaseOrder", serialPhaseOrder, summary["serialPhaseOrder"])
	readmeAddMismatch("aggregateEntrypoints", aggregateEntrypoints, summary["aggregateEntrypoints"])
	if len(summaryMismatches) > 0 {
		addIssue("validation_matrix_describe_summary_mismatch", "validation matrix describe summary counts must match exposed matrix content.", map[string]any{
			"path":       matrixSource,
			"mismatches": summaryMismatches,
		})
	}

	duplicateClassificationTasks := validationDuplicateValues(classificationTaskList)
	if len(duplicateClassificationTasks) > 0 {
		addIssue("validation_matrix_describe_duplicate_task_classification", "validation matrix describe taskClassifications must contain one entry per task.", map[string]any{
			"path":  matrixSource,
			"tasks": duplicateClassificationTasks,
		})
	}
	unknownClassificationTasks := []string{}
	for taskName := range classificationTaskNames {
		if _, ok := taskNameSet[taskName]; !ok {
			unknownClassificationTasks = append(unknownClassificationTasks, taskName)
		}
	}
	sort.Strings(unknownClassificationTasks)
	if len(unknownClassificationTasks) > 0 {
		addIssue("validation_matrix_describe_unknown_task_classification", "validation matrix describe taskClassifications must not reference unknown tasks.", map[string]any{
			"path":  matrixSource,
			"tasks": unknownClassificationTasks,
		})
	}
	for index, entry := range taskClassifications {
		task := readmeNullableString(entry["task"])
		classification, _ := entry["classification"].(string)
		isUnclassified := classification == "unclassified"
		if classification == "" {
			addIssue("validation_matrix_describe_task_classification_missing_role", "validation matrix describe taskClassifications entries must declare a classification role.", map[string]any{
				"path":  matrixSource,
				"index": index,
				"task":  task,
			})
		}
		if behavior, ok := entry["defaultBehavior"].(string); !ok || behavior == "" {
			addIssue("validation_matrix_describe_task_classification_missing_behavior", "validation matrix describe taskClassifications entries must describe default behavior.", map[string]any{
				"path":           matrixSource,
				"index":          index,
				"task":           task,
				"classification": readmeNullableString(classification),
			})
		}
		if isUnclassified {
			if entry["resourceClass"] != nil {
				addIssue("validation_matrix_describe_task_classification_resource_class_invalid", "validation matrix describe unclassified task entries must use resourceClass=null.", map[string]any{
					"path":          matrixSource,
					"index":         index,
					"task":          task,
					"resourceClass": readmeNullableAny(entry["resourceClass"]),
				})
			}
			coveredBy, hasCoveredBy := entry["coveredBy"].([]any)
			if !hasCoveredBy || len(coveredBy) > 0 {
				addIssue("validation_matrix_describe_task_classification_coverage_invalid", "validation matrix describe unclassified task entries must expose an empty coveredBy array.", map[string]any{
					"path":      matrixSource,
					"index":     index,
					"task":      task,
					"coveredBy": readmeNullableAny(entry["coveredBy"]),
				})
			}
			continue
		}
		if readmeResourceClassRank(entry["resourceClass"]) == 0 {
			addIssue("validation_matrix_describe_task_classification_resource_class_invalid", "validation matrix describe classified task entries must expose a valid resource class.", map[string]any{
				"path":           matrixSource,
				"index":          index,
				"task":           task,
				"classification": readmeNullableString(classification),
				"resourceClass":  readmeNullableAny(entry["resourceClass"]),
			})
		}
		coveredBy := readmeStringSlice(entry["coveredBy"])
		if len(coveredBy) == 0 {
			addIssue("validation_matrix_describe_task_classification_coverage_invalid", "validation matrix describe classified task entries must expose non-empty coveredBy task references.", map[string]any{
				"path":           matrixSource,
				"index":          index,
				"task":           task,
				"classification": readmeNullableString(classification),
				"coveredBy":      readmeNullableAny(entry["coveredBy"]),
			})
			continue
		}
		unknownCoveredBy := []string{}
		for _, command := range coveredBy {
			if _, ok := taskNameSet[command]; !ok {
				unknownCoveredBy = append(unknownCoveredBy, command)
			}
		}
		if len(unknownCoveredBy) > 0 {
			addIssue("validation_matrix_describe_task_classification_coverage_unknown", "validation matrix describe taskClassifications coveredBy entries must reference existing tasks.", map[string]any{
				"path":           matrixSource,
				"index":          index,
				"task":           task,
				"classification": readmeNullableString(classification),
				"coveredBy":      unknownCoveredBy,
			})
		}
	}
	missingClassificationTasks := []string{}
	for _, taskName := range taskNames {
		if _, ok := classificationTaskNames[taskName]; !ok {
			missingClassificationTasks = append(missingClassificationTasks, taskName)
		}
	}
	if len(missingClassificationTasks) > 0 {
		addIssue("validation_matrix_describe_task_classification_missing", "validation matrix describe taskClassifications must cover every task.", map[string]any{
			"path":  matrixSource,
			"tasks": missingClassificationTasks,
		})
	}
	missingSupportingClassifications := []string{}
	for taskName := range supportingTaskNames {
		if _, ok := classificationsByTask[taskName]; !ok {
			missingSupportingClassifications = append(missingSupportingClassifications, taskName)
		}
	}
	sort.Strings(missingSupportingClassifications)
	if len(missingSupportingClassifications) > 0 {
		addIssue("validation_matrix_describe_supporting_classification_missing", "validation matrix describe taskClassifications must include each supporting task.", map[string]any{
			"path":  matrixSource,
			"tasks": missingSupportingClassifications,
		})
	}
	unclassifiedClassificationTasks := []string{}
	for _, entry := range taskClassifications {
		if entry["classification"] == "unclassified" {
			if task, ok := entry["task"].(string); ok && task != "" {
				unclassifiedClassificationTasks = append(unclassifiedClassificationTasks, task)
			}
		}
	}
	sort.Strings(unclassifiedClassificationTasks)
	unclassifiedTaskNames := validationStringSet(unclassifiedTasks)
	unknownUnclassifiedTasks := []string{}
	for _, taskName := range unclassifiedTasks {
		if _, ok := taskNameSet[taskName]; !ok {
			unknownUnclassifiedTasks = append(unknownUnclassifiedTasks, taskName)
		}
	}
	if len(unknownUnclassifiedTasks) > 0 {
		addIssue("validation_matrix_describe_unknown_unclassified_task", "validation matrix describe unclassifiedTasks must not reference unknown tasks.", map[string]any{
			"path":  matrixSource,
			"tasks": unknownUnclassifiedTasks,
		})
	}
	missingUnclassifiedTasks := []string{}
	for _, taskName := range unclassifiedClassificationTasks {
		if _, ok := unclassifiedTaskNames[taskName]; !ok {
			missingUnclassifiedTasks = append(missingUnclassifiedTasks, taskName)
		}
	}
	extraUnclassifiedTasks := []string{}
	classificationUnclassifiedSet := validationStringSet(unclassifiedClassificationTasks)
	for _, taskName := range unclassifiedTasks {
		if _, ok := classificationUnclassifiedSet[taskName]; !ok {
			extraUnclassifiedTasks = append(extraUnclassifiedTasks, taskName)
		}
	}
	if len(missingUnclassifiedTasks) > 0 || len(extraUnclassifiedTasks) > 0 {
		addIssue("validation_matrix_describe_unclassified_tasks_mismatch", "validation matrix describe unclassifiedTasks must match taskClassifications entries marked unclassified.", map[string]any{
			"path":    matrixSource,
			"missing": missingUnclassifiedTasks,
			"extra":   extraUnclassifiedTasks,
		})
	}
	resourcePolicy, hasResourcePolicy := matrix["resourcePolicy"].(map[string]any)
	if !hasResourcePolicy || resourcePolicy == nil {
		addIssue("validation_matrix_describe_missing_resource_policy", "validation matrix describe must expose resource policy.", map[string]any{"path": matrixSource})
		return readmeMatrixDescription{
			PhaseTasks:          phaseTasks,
			AggregateTasks:      aggregateTasks,
			AcceptanceCommands:  acceptanceCommands,
			Summary:             summary,
			ResourcePolicy:      nil,
			TaskClassifications: taskClassifications,
			SupportingTasks:     supportingTasks,
			UnclassifiedTasks:   unclassifiedTasks,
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
		PhaseTasks:          phaseTasks,
		AggregateTasks:      aggregateTasks,
		AcceptanceCommands:  acceptanceCommands,
		Summary:             summary,
		ResourcePolicy:      resourcePolicy,
		TaskClassifications: taskClassifications,
		SupportingTasks:     supportingTasks,
		UnclassifiedTasks:   unclassifiedTasks,
	}
}

func readmeProseRequirementsForOutput() []map[string]any {
	result := []map[string]any{}
	for _, requirement := range readmeRequiredProseRequirements {
		result = append(result, map[string]any{"id": requirement.ID, "markers": requirement.Markers})
	}
	return result
}

func readmeExtractTaskCommands(text string) []string {
	pattern := regexp.MustCompile(`(?m)^\s*go\s+-C\s+native[\\/]go\s+run\s+\./cmd/windows-control-dev\s+task\s+([^\s` + "`" + `]+)`)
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
			"task":          readmeNullableString(entrypoint["task"]),
			"resourceClass": readmeNullableString(entrypoint["resourceClass"]),
			"mode":          readmeNullableString(entrypoint["mode"]),
			"phaseCount":    len(readmeStringSlice(entrypoint["phases"])),
		})
	}
	return result
}

func readmeClassifiedTaskCount(classifications []map[string]any) int {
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
