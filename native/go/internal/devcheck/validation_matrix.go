package devcheck

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"time"
)

type ValidationMatrixOptions struct {
	Root          string
	Tasks         []TaskDefinition
	Phase         string
	Run           bool
	RunAll        bool
	Describe      bool
	AllowResource string
	SelfStatePath string
	Now           time.Time
	Definition    *ValidationMatrixDefinition
}

type ValidationMatrixDefinition struct {
	Tracks                        []ValidationTrack
	ValidationPhases              []ValidationPhase
	AggregateValidationEntrypoint []ValidationAggregateEntrypoint
	SupportingPackageScripts      []ValidationSupportingPackageScript
	RequiredTrackBehaviorMarkers  []ValidationTrackBehaviorRequirement
	ExpectedScriptFiles           []string
}

type ValidationTrack struct {
	ID              string   `json:"id"`
	Objective       string   `json:"objective"`
	DefaultBehavior string   `json:"defaultBehavior"`
	Acceptance      []string `json:"acceptance"`
}

type ValidationPhase struct {
	ID            string   `json:"id"`
	Script        string   `json:"script"`
	ResourceClass string   `json:"resourceClass"`
	Cadence       string   `json:"cadence"`
	Commands      []string `json:"commands"`
}

type ValidationAggregateEntrypoint struct {
	ID            string   `json:"id"`
	Script        string   `json:"script"`
	ResourceClass string   `json:"resourceClass"`
	Mode          string   `json:"mode"`
	Phases        []string `json:"phases"`
}

type ValidationSupportingPackageScript struct {
	Script          string   `json:"script"`
	Role            string   `json:"role"`
	ResourceClass   string   `json:"resourceClass"`
	CoveredBy       []string `json:"coveredBy"`
	DefaultBehavior string   `json:"defaultBehavior"`
}

type ValidationTrackBehaviorRequirement struct {
	TrackID string
	Markers []string
}

var validationResourceClassRanks = map[string]int{
	"low":    1,
	"medium": 2,
	"high":   3,
}

const validationLongTermGoal = "Keep windows-control-mcp shippable as a local Windows MCP automation platform with stable protocol contracts, bounded evidence, reliable local installation, recoverable providers, auditable workflows, and a clean publication boundary."

func CheckValidationMatrix(options ValidationMatrixOptions) map[string]any {
	root := options.Root
	if root == "" {
		root = DefaultRoot()
	}
	if absoluteRoot, err := filepath.Abs(root); err == nil {
		root = absoluteRoot
	}
	root = filepath.Clean(root)
	allowedResourceClass := options.AllowResource
	if allowedResourceClass == "" {
		allowedResourceClass = "low"
	}
	now := options.Now
	if now.IsZero() {
		now = time.Now()
	}
	selfStatePath := options.SelfStatePath
	if selfStatePath == "" {
		selfStatePath = defaultValidationSelfStatePath()
	}
	definition := DefaultValidationMatrixDefinition()
	if options.Definition != nil {
		definition = *options.Definition
	}

	issues := []Issue{}
	addIssue := func(code string, message string, details map[string]any) {
		issue := Issue{"code": code, "message": message}
		for key, value := range details {
			issue[key] = value
		}
		issues = append(issues, issue)
	}

	var taskDefinitions []TaskDefinition
	if options.Tasks == nil {
		taskDefinitions = DefaultTaskDefinitions()
	} else {
		taskDefinitions = append([]TaskDefinition{}, options.Tasks...)
	}
	tasks := validationTaskMap(taskDefinitions)
	scripts := validationTaskCommandStrings(tasks)
	duplicateTaskIDs := validationDuplicateValues(validationTaskIDs(taskDefinitions))
	for _, task := range taskDefinitions {
		if task.ID == "" || (task.Executable != "go" && task.Executable != "git") || len(task.Args) == 0 || validationResourceClassRanks[task.ResourceClass] == 0 {
			addIssue("invalid_task_definition", "Go task definitions must declare an id, an allowed direct executable, arguments, and a valid resource class.", map[string]any{
				"task": task,
			})
		}
	}
	if len(duplicateTaskIDs) > 0 {
		addIssue("duplicate_task_id", "Go task ids must be unique.", map[string]any{"ids": duplicateTaskIDs})
	}

	tracks := definition.Tracks
	validationPhases := definition.ValidationPhases
	aggregateEntrypoints := definition.AggregateValidationEntrypoint
	supportingPackageScripts := definition.SupportingPackageScripts
	expectedScriptFiles := definition.ExpectedScriptFiles

	matrixCommands := validationUniqueSorted(append(append(append(
		validationTrackAcceptanceCommands(tracks),
		validationAggregateScripts(aggregateEntrypoints)...),
		validationPhaseScripts(validationPhases)...),
		validationPhaseCommands(validationPhases)...))
	phaseReachableCommands := validationUniqueSorted(append(validationPhaseScripts(validationPhases), validationPhaseCommands(validationPhases)...))
	validationEntrypointCommands := validationUniqueSorted(append(phaseReachableCommands, validationAggregateScripts(aggregateEntrypoints)...))
	acceptanceCommands := validationUniqueSorted(validationTrackAcceptanceCommands(tracks))
	packageScriptNames := validationSortedKeys(scripts)
	validationResourceClassByCommand := validationCommandResourceClasses(validationPhases, aggregateEntrypoints)
	supportingPackageScriptMap := map[string]ValidationSupportingPackageScript{}
	for _, entry := range supportingPackageScripts {
		supportingPackageScriptMap[entry.Script] = entry
	}
	duplicateSupportingPackageScripts := validationDuplicateValues(validationSupportingScriptNames(supportingPackageScripts))
	classifiedPackageScriptNames := validationUniqueSorted(append(matrixCommands, validationSupportingScriptNames(supportingPackageScripts)...))
	unclassifiedPackageScripts := []string{}
	for _, scriptName := range packageScriptNames {
		if !validationContains(classifiedPackageScriptNames, scriptName) {
			unclassifiedPackageScripts = append(unclassifiedPackageScripts, scriptName)
		}
	}
	supportingReachableCoverage := validationSupportingReachableCoverage(supportingPackageScripts, validationEntrypointCommands)
	supportingCoverageResourceClass := validationSupportingCoverageResourceClasses(supportingPackageScripts, supportingReachableCoverage, validationResourceClassByCommand)
	packageScriptClassifications := validationPackageScriptClassifications(packageScriptNames, supportingPackageScriptMap, matrixCommands, validationEntrypointCommands, validationPhases, validationResourceClassByCommand, supportingReachableCoverage, supportingCoverageResourceClass)
	packageCheckScriptFileReferences := validationPackageCheckScriptFileReferences(scripts)
	expectedScriptFileSet := validationStringSet(expectedScriptFiles)
	untrackedCheckScriptFileReferences := []map[string]any{}
	for _, reference := range packageCheckScriptFileReferences {
		if _, ok := expectedScriptFileSet[fmt.Sprint(reference["path"])]; !ok {
			untrackedCheckScriptFileReferences = append(untrackedCheckScriptFileReferences, reference)
		}
	}

	validationSummary := map[string]any{
		"trackCount":                                     len(tracks),
		"phaseCount":                                     len(validationPhases),
		"aggregateEntrypointCount":                       len(aggregateEntrypoints),
		"acceptanceCommandCount":                         len(acceptanceCommands),
		"phaseReachableCommandCount":                     len(phaseReachableCommands),
		"matrixCommandCount":                             len(matrixCommands),
		"packageScriptCount":                             len(packageScriptNames),
		"classifiedPackageScriptCount":                   validationClassifiedPackageScriptCount(packageScriptClassifications),
		"supportingPackageScriptCount":                   len(supportingPackageScripts),
		"supportingPackageScriptReachableCoverageCount":  validationSupportingReachableCoverageCount(supportingPackageScripts, supportingReachableCoverage),
		"supportingPackageScriptSufficientCoverageCount": validationSupportingSufficientCoverageCount(supportingPackageScripts, supportingCoverageResourceClass),
		"unclassifiedPackageScriptCount":                 len(unclassifiedPackageScripts),
		"resourceClassCounts":                            validationCountValues(validationPhaseResourceClasses(validationPhases), []string{"low", "medium", "high"}),
		"serialPhaseOrder":                               validationPhaseIDs(validationPhases),
		"aggregateEntrypoints":                           validationAggregateSummary(aggregateEntrypoints),
	}
	duplicateTrackIDs := validationDuplicateValues(validationTrackIDs(tracks))
	duplicatePhaseIDs := validationDuplicateValues(validationPhaseIDs(validationPhases))
	duplicatePhaseScripts := validationDuplicateValues(validationPhaseScripts(validationPhases))
	duplicatePhaseCommands := validationDuplicatePhaseCommands(validationPhases)

	if options.Describe {
		return map[string]any{
			"ok":                                 true,
			"projectRoot":                        root,
			"taskRegistry":                       "go-native",
			"longTermGoal":                       validationLongTermGoal,
			"summary":                            validationSummary,
			"tracks":                             tracks,
			"validationPhases":                   validationPhases,
			"aggregateValidationEntrypoints":     aggregateEntrypoints,
			"phaseReachableCommands":             phaseReachableCommands,
			"validationEntrypointCommands":       validationEntrypointCommands,
			"matrixCommands":                     matrixCommands,
			"supportingPackageScripts":           supportingPackageScripts,
			"packageScriptClassifications":       packageScriptClassifications,
			"unclassifiedPackageScripts":         unclassifiedPackageScripts,
			"expectedScriptFiles":                expectedScriptFiles,
			"packageCheckScriptFileReferences":   packageCheckScriptFileReferences,
			"untrackedCheckScriptFileReferences": untrackedCheckScriptFileReferences,
			"duplicateTrackIds":                  duplicateTrackIDs,
			"duplicatePhaseIds":                  duplicatePhaseIDs,
			"duplicatePhaseScripts":              duplicatePhaseScripts,
			"duplicatePhaseCommands":             duplicatePhaseCommands,
			"duplicateSupportingPackageScripts":  duplicateSupportingPackageScripts,
			"resourcePolicy":                     validationResourcePolicy(allowedResourceClass),
			"issueCount":                         0,
			"issues":                             []Issue{},
		}
	}

	if len(duplicateTrackIDs) > 0 {
		addIssue("duplicate_track_id", "Validation matrix track ids must be unique.", map[string]any{"ids": duplicateTrackIDs})
	}
	if len(duplicatePhaseIDs) > 0 {
		addIssue("duplicate_phase_id", "Validation matrix phase ids must be unique.", map[string]any{"ids": duplicatePhaseIDs})
	}
	if len(duplicatePhaseScripts) > 0 {
		addIssue("duplicate_phase_script", "Validation matrix phase scripts must be unique.", map[string]any{"scripts": duplicatePhaseScripts})
	}
	for _, entry := range duplicatePhaseCommands {
		addIssue("duplicate_phase_command", "Validation matrix phase commands must be unique within each phase.", entry)
	}
	if len(duplicateSupportingPackageScripts) > 0 {
		addIssue("duplicate_supporting_package_script", "Supporting package script classifications must be unique.", map[string]any{
			"scripts": duplicateSupportingPackageScripts,
		})
	}
	for _, command := range matrixCommands {
		if scripts[command] == "" {
			addIssue("missing_package_script", "Validation matrix references a missing package script.", map[string]any{"command": command})
		}
	}
	for _, entry := range supportingPackageScripts {
		if entry.Role == "" {
			addIssue("supporting_package_script_role_missing", "Supporting package script classifications must declare a role.", map[string]any{"script": entry.Script})
		}
		if _, ok := validationResourceClassRanks[entry.ResourceClass]; !ok {
			addIssue("supporting_package_script_resource_class_invalid", "Supporting package script classifications must declare a valid resource class.", map[string]any{
				"script":        entry.Script,
				"role":          entry.Role,
				"resourceClass": entry.ResourceClass,
			})
		}
		if len(entry.CoveredBy) == 0 {
			addIssue("supporting_package_script_coverage_missing", "Supporting package script classifications must declare coverage commands.", map[string]any{
				"script": entry.Script,
				"role":   entry.Role,
			})
			continue
		}
		if entry.DefaultBehavior == "" {
			addIssue("supporting_package_script_behavior_missing", "Supporting package script classifications must describe default behavior.", map[string]any{
				"script": entry.Script,
				"role":   entry.Role,
			})
		}
		if scripts[entry.Script] == "" {
			addIssue("missing_supporting_package_script", "Supporting package script classification references a missing package script.", map[string]any{
				"script": entry.Script,
				"role":   entry.Role,
			})
		}
		for _, coveredBy := range entry.CoveredBy {
			if scripts[coveredBy] == "" {
				addIssue("supporting_package_script_coverage_missing", "Supporting package script coverage must reference an existing package script.", map[string]any{
					"script":    entry.Script,
					"role":      entry.Role,
					"coveredBy": coveredBy,
				})
			}
		}
		reachableCoveredBy := supportingReachableCoverage[entry.Script]
		if len(reachableCoveredBy) == 0 {
			addIssue("supporting_package_script_coverage_unreachable", "Supporting package scripts must have at least one coveredBy command reachable through the validation matrix.", map[string]any{
				"script":                       entry.Script,
				"role":                         entry.Role,
				"coveredBy":                    entry.CoveredBy,
				"validationEntrypointCommands": validationEntrypointCommands,
			})
		}
		reachableCoverageResourceClass := supportingCoverageResourceClass[entry.Script]
		if reachableCoverageResourceClass != "" && validationResourceClassRanks[reachableCoverageResourceClass] < validationResourceClassRanks[entry.ResourceClass] {
			addIssue("supporting_package_script_coverage_resource_class_insufficient", "Supporting package script reachable coverage must be at least as strong as the script resource class.", map[string]any{
				"script":                         entry.Script,
				"role":                           entry.Role,
				"resourceClass":                  entry.ResourceClass,
				"reachableCoverageResourceClass": reachableCoverageResourceClass,
				"reachableCoveredBy":             reachableCoveredBy,
			})
		}
	}
	if len(unclassifiedPackageScripts) > 0 {
		addIssue("unclassified_package_script", "Every package script must be declared as a validation matrix command or supporting manual entrypoint.", map[string]any{
			"scripts": unclassifiedPackageScripts,
		})
	}
	for _, track := range tracks {
		unreachableAcceptance := []string{}
		for _, command := range track.Acceptance {
			if !validationContains(validationEntrypointCommands, command) {
				unreachableAcceptance = append(unreachableAcceptance, command)
			}
		}
		if len(unreachableAcceptance) > 0 {
			addIssue("acceptance_command_unreachable", "Track acceptance commands must be reachable through a validation phase or aggregate entrypoint.", map[string]any{
				"track":                        track.ID,
				"commands":                     unreachableAcceptance,
				"validationEntrypointCommands": validationEntrypointCommands,
			})
		}
	}
	for _, requirement := range definition.RequiredTrackBehaviorMarkers {
		track, ok := validationFindTrack(tracks, requirement.TrackID)
		if !ok {
			addIssue("required_track_missing", "Validation matrix is missing a required long-term track.", map[string]any{"track": requirement.TrackID})
			continue
		}
		missingMarkers := []string{}
		for _, marker := range requirement.Markers {
			if !strings.Contains(track.DefaultBehavior, marker) {
				missingMarkers = append(missingMarkers, marker)
			}
		}
		if len(missingMarkers) > 0 {
			addIssue("track_default_behavior_marker_missing", "Validation matrix track default behavior is missing required long-term contract markers.", map[string]any{
				"track":   requirement.TrackID,
				"markers": missingMarkers,
			})
		}
	}
	for _, phase := range validationPhases {
		command := scripts[phase.Script]
		if command == "" {
			continue
		}
		requiredSequences := []string{"validation-matrix-check", "--phase " + phase.ID, "--run"}
		if validationResourceClassRanks[phase.ResourceClass] > validationResourceClassRanks["low"] {
			requiredSequences = append(requiredSequences, "--allow-resource "+phase.ResourceClass)
		}
		missingSequences := validationMissingCommandSequences(command, requiredSequences)
		if len(missingSequences) > 0 {
			addIssue("phase_script_mismatch", "Validation phase package script must run its declared matrix phase.", map[string]any{
				"scriptName":       phase.Script,
				"phase":            phase.ID,
				"resourceClass":    phase.ResourceClass,
				"command":          command,
				"missingSequences": missingSequences,
			})
		}
	}
	for _, entrypoint := range aggregateEntrypoints {
		command := scripts[entrypoint.Script]
		if command == "" {
			continue
		}
		requiredSequences := []string{"validation-matrix-check", "--run-all", "--allow-resource " + entrypoint.ResourceClass}
		missingSequences := validationMissingCommandSequences(command, requiredSequences)
		if len(missingSequences) > 0 {
			addIssue("aggregate_script_mismatch", "Aggregate validation package script must run the declared matrix mode.", map[string]any{
				"scriptName":       entrypoint.Script,
				"mode":             entrypoint.Mode,
				"resourceClass":    entrypoint.ResourceClass,
				"command":          command,
				"missingSequences": missingSequences,
			})
		}
	}
	missingScriptFiles := []string{}
	for _, path := range expectedScriptFiles {
		if !fileExists(filepath.Join(root, filepath.FromSlash(path))) {
			missingScriptFiles = append(missingScriptFiles, path)
		}
	}
	if len(missingScriptFiles) > 0 {
		addIssue("missing_script_file", "Required validation script files are missing.", map[string]any{"paths": missingScriptFiles})
	}
	if len(untrackedCheckScriptFileReferences) > 0 {
		addIssue("untracked_check_script_file", "Package check scripts that run repository validation files must be listed in expectedScriptFiles.", map[string]any{
			"references": untrackedCheckScriptFileReferences,
		})
	}
	var selectedPhase any
	phasesToRun := []ValidationPhase{}
	if options.Phase != "" {
		if phase, ok := validationFindPhase(validationPhases, options.Phase); ok {
			selectedPhase = phase
			if options.Run {
				phasesToRun = append(phasesToRun, phase)
			}
		} else {
			addIssue("unknown_phase", "Requested validation phase does not exist.", map[string]any{
				"phase":           options.Phase,
				"availablePhases": validationPhaseIDs(validationPhases),
			})
		}
	}
	if options.RunAll && (options.Run || options.Phase != "") {
		addIssue("run_mode_conflict", "--run-all must not be combined with --run or --phase.", map[string]any{
			"selectedPhaseId":  options.Phase,
			"runSelectedPhase": options.Run,
		})
	}
	if _, ok := validationResourceClassRanks[allowedResourceClass]; !ok {
		addIssue("invalid_allowed_resource_class", "Allowed resource class must be low, medium, or high.", map[string]any{
			"allowedResourceClass": allowedResourceClass,
		})
	}
	if options.RunAll {
		phasesToRun = append(phasesToRun, validationPhases...)
	}
	resourceState := validationReadResourceState(selfStatePath, allowedResourceClass, now)
	for _, phase := range phasesToRun {
		if _, ok := validationResourceClassRanks[allowedResourceClass]; ok && validationResourceClassRanks[phase.ResourceClass] > validationResourceClassRanks[allowedResourceClass] {
			addIssue("resource_class_not_allowed", "Requested validation phase requires a higher resource allowance.", map[string]any{
				"phase":                phase.ID,
				"resourceClass":        phase.ResourceClass,
				"allowedResourceClass": allowedResourceClass,
				"nextAction":           "Re-run with --allow-resource " + phase.ResourceClass + " after resource preflight allows this phase.",
			})
		}
		resourceAvailable, _ := resourceState["available"].(bool)
		resourceFresh, _ := resourceState["fresh"].(bool)
		resourceRisk, _ := resourceState["risk"].(string)
		if validationResourceClassRanks[phase.ResourceClass] > validationResourceClassRanks["low"] && !resourceAvailable {
			addIssue("resource_state_missing", "Medium and high resource phases require current Codex self-state evidence.", map[string]any{
				"phase":         phase.ID,
				"resourceClass": phase.ResourceClass,
				"selfStatePath": selfStatePath,
				"readAttempts":  nullableMapValue(resourceState, "readAttempts"),
				"readError":     nullableMapValue(resourceState, "readError"),
				"nextAction":    "Run Codex preflight, then retry the phase.",
			})
		}
		if validationResourceClassRanks[phase.ResourceClass] > validationResourceClassRanks["low"] && resourceAvailable && !resourceFresh {
			addIssue("resource_state_stale", "Medium and high resource phases require fresh Codex self-state evidence.", map[string]any{
				"phase":         phase.ID,
				"resourceClass": phase.ResourceClass,
				"selfStatePath": selfStatePath,
				"generatedAt":   nullableMapValue(resourceState, "generatedAt"),
				"ageSeconds":    nullableMapValue(resourceState, "ageSeconds"),
				"maxAgeSeconds": 600,
				"nextAction":    "Run Codex preflight immediately before retrying the phase.",
			})
		}
		if resourceRisk == "danger" && validationResourceClassRanks[phase.ResourceClass] > validationResourceClassRanks["low"] {
			addIssue("resource_risk_blocks_phase", "Current memory risk blocks this validation phase.", map[string]any{
				"phase":          phase.ID,
				"resourceClass":  phase.ResourceClass,
				"risk":           resourceRisk,
				"freePhysicalGB": nullableMapValue(resourceState, "freePhysicalGB"),
				"nextAction":     "Clean expired registered Codex-owned processes or wait for memory headroom before retrying.",
			})
		}
		if phase.ResourceClass == "high" && resourceAvailable && resourceRisk != "ok" {
			addIssue("resource_risk_blocks_phase", "High resource validation requires current memory risk to be ok.", map[string]any{
				"phase":          phase.ID,
				"resourceClass":  phase.ResourceClass,
				"risk":           resourceRisk,
				"freePhysicalGB": nullableMapValue(resourceState, "freePhysicalGB"),
				"nextAction":     "Re-run provider validation only after resource preflight reports risk=ok.",
			})
		}
	}
	runResults := []map[string]any{}
	if len(phasesToRun) > 0 && len(issues) == 0 {
		for _, phase := range phasesToRun {
			for _, command := range phase.Commands {
				runResult := validationRunTask(root, tasks, command)
				runResult["phase"] = phase.ID
				runResults = append(runResults, runResult)
				if runResult["status"] != 0 {
					addIssue("phase_command_failed", "Validation phase command failed.", map[string]any{
						"phase":         phase.ID,
						"command":       command,
						"status":        runResult["status"],
						"stdoutPreview": nullableMapValue(runResult, "stdoutPreview"),
						"stderrPreview": nullableMapValue(runResult, "stderrPreview"),
						"error":         nullableMapValue(runResult, "error"),
					})
					break
				}
			}
			if len(issues) > 0 {
				break
			}
		}
	}
	result := map[string]any{
		"ok":                                 len(issues) == 0,
		"projectRoot":                        root,
		"taskRegistry":                       "go-native",
		"longTermGoal":                       validationLongTermGoal,
		"summary":                            validationSummary,
		"tracks":                             tracks,
		"validationPhases":                   validationPhases,
		"aggregateValidationEntrypoints":     aggregateEntrypoints,
		"phaseReachableCommands":             phaseReachableCommands,
		"validationEntrypointCommands":       validationEntrypointCommands,
		"matrixCommands":                     matrixCommands,
		"supportingPackageScripts":           supportingPackageScripts,
		"packageScriptClassifications":       packageScriptClassifications,
		"unclassifiedPackageScripts":         unclassifiedPackageScripts,
		"expectedScriptFiles":                expectedScriptFiles,
		"packageCheckScriptFileReferences":   packageCheckScriptFileReferences,
		"untrackedCheckScriptFileReferences": untrackedCheckScriptFileReferences,
		"duplicateTrackIds":                  duplicateTrackIDs,
		"duplicatePhaseIds":                  duplicatePhaseIDs,
		"duplicatePhaseScripts":              duplicatePhaseScripts,
		"duplicatePhaseCommands":             duplicatePhaseCommands,
		"duplicateSupportingPackageScripts":  duplicateSupportingPackageScripts,
		"resourcePolicy":                     validationResourcePolicy(allowedResourceClass),
		"resourceState":                      resourceState,
		"selectedPhase":                      selectedPhase,
		"selectedPhases":                     validationPhaseIDs(phasesToRun),
		"run":                                len(phasesToRun) > 0,
		"runAll":                             options.RunAll,
		"allowedResourceClass":               allowedResourceClass,
		"runResults":                         runResults,
		"issueCount":                         len(issues),
		"issues":                             issues,
	}
	if selectedPhase == nil {
		result["selectedPhase"] = nil
	}
	return result
}

func DefaultValidationMatrixDefinition() ValidationMatrixDefinition {
	tracks := []ValidationTrack{
		{ID: "p0-delivery-stability", Objective: "Keep the MCP hardening branch shippable and bounded.", DefaultBehavior: "Run lightweight checks first, classify every package script, then serial heavy validation when memory allows.", Acceptance: []string{"check:validation-matrix", "check:validation-self-test", "check:diff-whitespace", "check:workspace", "check:workspace-self-test", "check:script-references", "check:script-references-self-test", "check:readme-commands", "check:readme-commands-self-test", "check:lightweight", "check:all", "check:publication", "check:publication-self-test", "test", "smoke"}},
		{ID: "p0-doc-command-boundary", Objective: "Keep localized README validation commands synchronized with package scripts.", DefaultBehavior: "Fail lightweight validation when README command surfaces drift or reference missing package scripts.", Acceptance: []string{"check:readme-commands", "check:readme-commands-self-test"}},
		{ID: "p1-mcp-protocol-contract", Objective: "Keep MCP tools/list, tools/call, structuredContent, outputSchema, annotations, and error codes stable.", DefaultBehavior: "Treat structuredContent, outputSchema, annotations, error codes, and response metadata changes as protocol contract changes requiring unit, stdio smoke, and smoke-contract coverage.", Acceptance: []string{"check:smoke-contract", "check:smoke-contract-self-test", "test", "smoke"}},
		{ID: "p1-agent-integration-readiness", Objective: "Keep real AI/agent clients able to discover safe entrypoints, control output size, diagnose providers, and recover from plan or tool failures.", DefaultBehavior: "Treat capabilities.list discovery, provider.health diagnostics, evidenceLevel and maxOutputTokens response-control arguments, risk annotations, summary evidence, recoverySummary hints, stdio agent decision simulation, dry-run plan gates, accepted plan retries, and idempotency replay keys as agent-facing contract changes.", Acceptance: []string{"check:agent-readiness", "check:agent-readiness-self-test", "check:smoke-contract", "test", "smoke"}},
		{ID: "p0-workspace-boundary", Objective: "Keep package manager, root type=module, Node engine, lockfile, workspace selector, absence of root external Node dependencies, archived metadata-only workspace package manifests, forbidden TypeScript toolchain/build/config/source surfaces, Go-native root build/test aliases, and root/workspace/package/chained package-script references stable.", DefaultBehavior: "Fail lightweight validation when package manager, root type=module, Node engine, workspace shape, root external Node dependencies, package versions, archived metadata-only workspace package manifests, forbidden TypeScript toolchain dependencies, build:ts aliases, root TypeScript config files, package source/test/dist/config directories, Go-native root build/test aliases, direct/chained/filtered-pnpm-exec/pnpm-dir/powershell-command script file references, or root/workspace/package package-script invocation references drift.", Acceptance: []string{"check:workspace", "check:workspace-self-test", "check:script-references", "check:script-references-self-test"}},
		{ID: "p2-install-diagnostics", Objective: "Keep local client install, rollback, server-entry detection, and config diagnostics machine-readable.", DefaultBehavior: "Preserve Go install, rollback, server-entry detection, configStatus, issues, warnings, nextActions, strict-mode failures, Codex TOML target diagnostics, agent session runtime process diagnostics, bounded process previews, sessionReadinessStatus, duplicate runtime process warnings, currentSessionToolListInspected=false evidence, caller-supplied client tool-list evidence, required client surface tools, missing client surface tools, namespace observed evidence, and Go installer/checker status and evidence shapes.", Acceptance: []string{"smoke:install-rollback", "check:client-config", "check:client-config-self-test", "check:agent-session-self-test", "check:install-diagnostics-contract", "check:install-diagnostics-contract-self-test"}},
		{ID: "p3-provider-host-stability", Objective: "Keep Windows Host, DOM, Maa, UIA, screenshot, and minimized-window behavior observable and recoverable.", DefaultBehavior: "Preserve provider.health diagnostics, Go in-process Windows Host status evidence, DOM and Maa provider health, native Go window/clipboard/screenshot/UIA probes, captureReliable/fallbackRequired reliability fields, bounded recovery hints, minimized-window policy, and provider smoke entrypoints before action fallback.", Acceptance: []string{"check:provider-host-contract", "check:provider-host-contract-self-test", "smoke:native-go", "smoke:desktop-diagnostics", "smoke:uia-action", "smoke:minimized-window", "smoke:dom-provider", "smoke:maa-provider", "smoke:maa-native-health", "smoke:maa-native-win32"}},
		{ID: "p4-workflow-recovery", Objective: "Keep automation.step and workflow.run plan identity, replay, audit, and recovery patch behavior resumable.", DefaultBehavior: "Preserve plan identity, replay, audit behavior, recovery patch behavior, summary evidence, and inner recovery workflow patch hints before requiring debug output.", Acceptance: []string{"check:workflow-recovery-contract", "check:workflow-recovery-contract-self-test", "test", "smoke:optional", "smoke"}},
		{ID: "p5-publication-boundary", Objective: "Keep public repository contents and package metadata free of local evidence, machine paths, client backups, secrets, agent instructions, and publish-surface drift.", DefaultBehavior: "Fail fast when tracked docs, ignored internal paths, workspace package privacy, archived package manifests, public entrypoints, publish metadata, or package surface boundaries drift.", Acceptance: []string{"check:publication", "check:publication-self-test"}},
	}
	phases := []ValidationPhase{
		{ID: "lightweight", Script: "check:lightweight", ResourceClass: "low", Cadence: "every change", Commands: []string{"check:validation-matrix", "check:validation-self-test", "check:diff-whitespace", "check:workspace-self-test", "check:workspace", "check:script-references-self-test", "check:script-references", "check:smoke-contract-self-test", "check:smoke-contract", "check:agent-readiness-self-test", "check:agent-readiness", "check:workflow-recovery-contract-self-test", "check:workflow-recovery-contract", "check:provider-host-contract-self-test", "check:provider-host-contract", "check:readme-commands-self-test", "check:readme-commands", "check:client-config-self-test", "check:agent-session-self-test", "check:install-diagnostics-contract-self-test", "check:install-diagnostics-contract", "check:publication-self-test", "check:publication", "check:client-config"}},
		{ID: "go-unit", Script: "check:go-unit", ResourceClass: "medium", Cadence: "before commit", Commands: []string{"build", "test"}},
		{ID: "core-smoke", Script: "check:core-smoke", ResourceClass: "medium", Cadence: "before handoff", Commands: []string{"smoke", "smoke:install-rollback", "smoke:optional"}},
		{ID: "host-provider-smoke", Script: "check:host-provider", ResourceClass: "high", Cadence: "before release or provider changes", Commands: []string{"smoke:native-go", "smoke:desktop-diagnostics", "smoke:uia-action", "smoke:minimized-window", "smoke:dom-provider", "smoke:maa-provider", "smoke:maa-native-health", "smoke:maa-native-win32"}},
	}
	aggregates := []ValidationAggregateEntrypoint{{ID: "all", Script: "check:all", ResourceClass: "high", Mode: "run-all", Phases: validationPhaseIDs(phases)}}
	supporting := []ValidationSupportingPackageScript{
		{Script: "test:unit", Role: "test-alias", ResourceClass: "medium", CoveredBy: []string{"test"}, DefaultBehavior: "Manual unit-test alias for the canonical test command."},
		{Script: "smoke:agent-lifecycle", Role: "core-smoke-subcase", ResourceClass: "medium", CoveredBy: []string{"smoke"}, DefaultBehavior: "Manual agent lifecycle smoke entrypoint; core smoke must retain agent lifecycle coverage."},
		{Script: "smoke:maa-win32", Role: "provider-variant", ResourceClass: "high", CoveredBy: []string{"smoke:maa-provider", "smoke:maa-native-win32"}, DefaultBehavior: "Manual Maa Win32 provider variant for provider-specific investigation."},
		{Script: "smoke:maa-action", Role: "provider-variant", ResourceClass: "high", CoveredBy: []string{"smoke:maa-provider"}, DefaultBehavior: "Manual Maa action provider variant for provider-specific investigation."},
		{Script: "smoke:maa-workflow", Role: "provider-variant", ResourceClass: "high", CoveredBy: []string{"smoke:maa-provider", "smoke:optional"}, DefaultBehavior: "Manual Maa workflow provider variant for provider-specific investigation."},
		{Script: "smoke:performance", Role: "manual-release-smoke", ResourceClass: "high", CoveredBy: []string{"smoke:native-go", "smoke:desktop-diagnostics", "smoke:uia-action"}, DefaultBehavior: "Manual performance smoke for release or regression investigation; it must not run inside lightweight validation."},
		{Script: "start:agent", Role: "manual-agent-lifecycle", ResourceClass: "medium", CoveredBy: []string{"smoke:agent-lifecycle", "smoke"}, DefaultBehavior: "Manual agent lifecycle command; MCP adapter must not auto-start the HTTP agent."},
		{Script: "status:agent", Role: "manual-agent-lifecycle", ResourceClass: "low", CoveredBy: []string{"smoke:agent-lifecycle", "smoke"}, DefaultBehavior: "Manual agent lifecycle command; MCP adapter must not auto-start the HTTP agent."},
		{Script: "stop:agent", Role: "manual-agent-lifecycle", ResourceClass: "medium", CoveredBy: []string{"smoke:agent-lifecycle", "smoke"}, DefaultBehavior: "Manual agent lifecycle command; MCP adapter must not auto-start the HTTP agent."},
		{Script: "install:dev", Role: "manual-local-install", ResourceClass: "medium", CoveredBy: []string{"smoke:install-rollback"}, DefaultBehavior: "Manual local client install command covered by install/rollback smoke."},
		{Script: "uninstall:dev", Role: "manual-local-install", ResourceClass: "medium", CoveredBy: []string{"smoke:install-rollback"}, DefaultBehavior: "Manual local client uninstall command covered by install/rollback smoke."},
		{Script: "check:codex-config", Role: "manual-agent-client-diagnostic", ResourceClass: "low", CoveredBy: []string{"smoke:install-rollback", "check:client-config-self-test"}, DefaultBehavior: "Manual Codex TOML client diagnostic for the current machine; it must not run in generic lightweight validation because Codex config is local user state."},
		{Script: "check:agent-session", Role: "manual-agent-client-diagnostic", ResourceClass: "low", CoveredBy: []string{"check:agent-session-self-test"}, DefaultBehavior: "Manual agent session diagnostic for the current machine; it reports config readiness, runtime process evidence, an explicit current-session tool-list inspection boundary, and optional caller-supplied client tool-list verification."},
	}
	requirements := []ValidationTrackBehaviorRequirement{
		{TrackID: "p0-delivery-stability", Markers: []string{"lightweight checks", "classify every package script", "serial heavy validation"}},
		{TrackID: "p1-mcp-protocol-contract", Markers: []string{"structuredContent", "outputSchema", "annotations", "error codes"}},
		{TrackID: "p1-agent-integration-readiness", Markers: []string{"capabilities.list", "provider.health", "evidenceLevel", "maxOutputTokens", "recoverySummary", "dry-run plan gates", "idempotency replay"}},
		{TrackID: "p2-install-diagnostics", Markers: []string{"Go install", "server-entry detection", "configStatus", "issues, warnings, nextActions", "nextActions", "strict-mode", "Codex TOML", "agent session runtime process", "bounded process previews", "sessionReadinessStatus", "duplicate runtime process", "currentSessionToolListInspected=false", "caller-supplied client tool-list evidence", "required client surface tools", "missing client surface tools", "namespace observed evidence", "Go installer/checker"}},
		{TrackID: "p3-provider-host-stability", Markers: []string{"provider.health", "Go in-process Windows Host status", "DOM", "Maa", "captureReliable/fallbackRequired", "smoke entrypoints"}},
		{TrackID: "p4-workflow-recovery", Markers: []string{"plan identity", "replay", "audit", "recovery patch", "summary evidence", "inner recovery"}},
		{TrackID: "p0-workspace-boundary", Markers: []string{"filtered-pnpm-exec", "pnpm-dir", "root/workspace/package", "Go-native root build/test aliases", "forbidden TypeScript toolchain", "archived metadata-only workspace package manifests"}},
		{TrackID: "p5-publication-boundary", Markers: []string{"workspace package privacy", "archived package manifests", "public entrypoints", "publish metadata"}},
	}
	return ValidationMatrixDefinition{
		Tracks:                        tracks,
		ValidationPhases:              phases,
		AggregateValidationEntrypoint: aggregates,
		SupportingPackageScripts:      supporting,
		RequiredTrackBehaviorMarkers:  requirements,
		ExpectedScriptFiles:           []string{},
	}
}

func validationTaskMap(definitions []TaskDefinition) map[string]TaskDefinition {
	tasks := map[string]TaskDefinition{}
	for _, definition := range definitions {
		tasks[definition.ID] = TaskDefinition{
			ID:            definition.ID,
			Executable:    definition.Executable,
			Args:          append([]string{}, definition.Args...),
			ResourceClass: definition.ResourceClass,
		}
	}
	return tasks
}

func validationTaskCommandStrings(tasks map[string]TaskDefinition) map[string]string {
	commands := map[string]string{}
	for id, task := range tasks {
		commands[id] = strings.Join(append([]string{task.Executable}, task.Args...), " ")
	}
	return commands
}

func validationTaskIDs(definitions []TaskDefinition) []string {
	ids := make([]string, 0, len(definitions))
	for _, definition := range definitions {
		ids = append(ids, definition.ID)
	}
	return ids
}

func readValidationPackageScripts(path string) (map[string]string, []Issue) {
	issues := []Issue{}
	text, err := os.ReadFile(path)
	if err != nil {
		return map[string]string{}, []Issue{{"code": "json_parse_failed", "message": "Required JSON file could not be parsed.", "path": path, "error": err.Error()}}
	}
	text = bytes.TrimPrefix(text, []byte{0xEF, 0xBB, 0xBF})
	var manifest map[string]any
	if err := json.Unmarshal(text, &manifest); err != nil {
		return map[string]string{}, []Issue{{"code": "json_parse_failed", "message": "Required JSON file could not be parsed.", "path": path, "error": err.Error()}}
	}
	scripts := map[string]string{}
	if object, ok := manifest["scripts"].(map[string]any); ok {
		for key, value := range object {
			if text, ok := value.(string); ok {
				scripts[key] = text
			}
		}
	}
	return scripts, issues
}

func validationResourcePolicy(allowedResourceClass string) map[string]any {
	return map[string]any{
		"defaultAllowedResourceClass": "low",
		"allowedResourceClass":        allowedResourceClass,
		"mediumRequiresSelfState":     true,
		"selfStateMaxAgeSeconds":      600,
		"highRequiresRisk":            "ok",
		"dangerBlocksNonLow":          true,
		"serialExecution":             true,
	}
}

func validationRunTask(root string, tasks map[string]TaskDefinition, command string) map[string]any {
	if command == "check:validation-matrix" {
		return map[string]any{
			"command": command,
			"skipped": true,
			"status":  0,
			"reason":  "self-check already completed before phase execution",
		}
	}
	task, ok := tasks[command]
	if !ok {
		return map[string]any{
			"command":       command,
			"taskCommand":   nil,
			"executionMode": "direct-process",
			"skipped":       false,
			"status":        1,
			"stdoutPreview": "",
			"stderrPreview": "",
			"stdoutBytes":   0,
			"stderrBytes":   0,
			"error":         "task_not_registered",
		}
	}
	stdoutBuffer := &bytes.Buffer{}
	stderrBuffer := &bytes.Buffer{}
	runResult, err := RunTaskDefinition(root, task, nil, stdoutBuffer, stderrBuffer)
	stdout := stdoutBuffer.String()
	stderr := stderrBuffer.String()
	status := runResult.Status
	noProjectsMatched := strings.Contains(stdout+"\n"+stderr, "No projects matched the filters")
	var errorText any
	if noProjectsMatched {
		status = 1
		errorText = "workspace_filter_matched_no_projects"
	} else if err != nil {
		errorText = err.Error()
	}
	return map[string]any{
		"command":       command,
		"taskCommand":   runResult.Command,
		"executionMode": "direct-process",
		"skipped":       false,
		"status":        status,
		"stdoutPreview": validationPreview(stdout),
		"stderrPreview": validationPreview(stderr),
		"stdoutBytes":   len([]byte(stdout)),
		"stderrBytes":   len([]byte(stderr)),
		"error":         errorText,
	}
}

func defaultValidationSelfStatePath() string {
	localAppData := os.Getenv("LOCALAPPDATA")
	if localAppData == "" {
		return ""
	}
	return filepath.Join(localAppData, "Codex", "process-registry", "state", "codex-self-state.json")
}

func validationReadResourceState(path string, allowedResourceClass string, now time.Time) map[string]any {
	unavailable := map[string]any{
		"available":        false,
		"source":           nullableString(path),
		"risk":             "unknown",
		"freePhysicalGB":   nil,
		"usedPercent":      nil,
		"requiredBehavior": []string{},
	}
	if path == "" || !fileExists(path) {
		return unavailable
	}
	parsed, attempts, parseErr := validationParseJSONFileWithRetry(path, 3, 25*time.Millisecond)
	if parseErr != nil {
		result := validationCopyMap(unavailable)
		result["readAttempts"] = attempts
		result["readError"] = parseErr.Error()
		return result
	}
	state, _ := parsed.(map[string]any)
	generatedAt, _ := state["generatedAt"].(string)
	generatedAtMs, timeErr := time.Parse(time.RFC3339Nano, generatedAt)
	generatedAtValid := generatedAt != "" && timeErr == nil
	var ageSeconds any
	fresh := false
	if generatedAtValid {
		age := int(now.Sub(generatedAtMs).Seconds())
		if age < 0 {
			age = 0
		}
		if now.Sub(generatedAtMs)%time.Second != 0 {
			age++
		}
		ageSeconds = age
		fresh = age <= 600
	}
	memory, _ := state["memory"].(map[string]any)
	registered, _ := state["registered"].(map[string]any)
	codexRelated, _ := state["codexRelated"].(map[string]any)
	requiredBehavior := []string{}
	if items, ok := state["requiredBehavior"].([]any); ok {
		for _, item := range items {
			if text, ok := item.(string); ok {
				requiredBehavior = append(requiredBehavior, text)
			}
		}
	}
	return map[string]any{
		"available":                true,
		"source":                   path,
		"readAttempts":             attempts,
		"generatedAt":              nullableString(generatedAt),
		"generatedAtValid":         generatedAtValid,
		"ageSeconds":               ageSeconds,
		"fresh":                    fresh,
		"mode":                     nullableString(stringField(state, "mode")),
		"risk":                     validationStringOrDefault(memory["risk"], "unknown"),
		"freePhysicalGB":           nullableMapValue(memory, "freePhysicalGB"),
		"usedPercent":              nullableMapValue(memory, "usedPercent"),
		"registeredRunning":        nullableMapValue(registered, "running"),
		"unattributedCodexRelated": nullableMapValue(codexRelated, "unattributed"),
		"requiredBehavior":         requiredBehavior,
	}
}

func validationParseJSONFileWithRetry(path string, attempts int, delay time.Duration) (any, int, error) {
	var lastErr error
	for attempt := 1; attempt <= attempts; attempt++ {
		text, err := os.ReadFile(path)
		if err == nil {
			text = bytes.TrimPrefix(text, []byte{0xEF, 0xBB, 0xBF})
			var value any
			err = json.Unmarshal(text, &value)
			if err == nil {
				return value, attempt, nil
			}
		}
		lastErr = err
		if attempt < attempts {
			time.Sleep(delay)
		}
	}
	return nil, attempts, lastErr
}

func validationPackageCheckScriptFileReferences(scripts map[string]string) []map[string]any {
	references := []map[string]any{}
	for _, scriptName := range validationSortedKeys(scripts) {
		if !strings.HasPrefix(scriptName, "check:") {
			continue
		}
		for _, path := range validationExtractNodeScriptFileReferences(scripts[scriptName]) {
			references = append(references, map[string]any{"scriptName": scriptName, "path": path})
		}
	}
	return references
}

func validationExtractNodeScriptFileReferences(command string) []string {
	fields := shellWords(command)
	references := []string{}
	for index, word := range fields {
		executable := executableName(word)
		if executable != "node" {
			continue
		}
		for _, arg := range fields[index+1:] {
			if strings.HasPrefix(arg, "-") {
				continue
			}
			normalized := normalizeScriptPath(arg)
			if strings.HasPrefix(normalized, "scripts/") && strings.HasSuffix(normalized, ".mjs") {
				references = append(references, normalized)
				break
			}
		}
	}
	return validationUniqueSorted(references)
}

func validationPackageScriptClassifications(packageScriptNames []string, supportingPackageScriptMap map[string]ValidationSupportingPackageScript, matrixCommands []string, validationEntrypointCommands []string, validationPhases []ValidationPhase, validationResourceClassByCommand map[string]string, supportingReachableCoverage map[string][]string, supportingCoverageResourceClass map[string]string) []map[string]any {
	result := []map[string]any{}
	for _, scriptName := range packageScriptNames {
		if supporting, ok := supportingPackageScriptMap[scriptName]; ok {
			reachableCoverageResourceClass := supportingCoverageResourceClass[scriptName]
			var coverageClass any
			if reachableCoverageResourceClass != "" {
				coverageClass = reachableCoverageResourceClass
			}
			result = append(result, map[string]any{
				"script":                         scriptName,
				"classification":                 supporting.Role,
				"resourceClass":                  supporting.ResourceClass,
				"coveredBy":                      supporting.CoveredBy,
				"reachableCoveredBy":             supportingReachableCoverage[scriptName],
				"reachableCoverageResourceClass": coverageClass,
				"defaultBehavior":                supporting.DefaultBehavior,
			})
			continue
		}
		if validationContains(matrixCommands, scriptName) {
			coveredBy := []string{}
			if validationContains(validationEntrypointCommands, scriptName) {
				coveredBy = append(coveredBy, scriptName)
			} else {
				for _, phase := range validationPhases {
					if validationContains(phase.Commands, scriptName) {
						coveredBy = append(coveredBy, phase.Script)
					}
				}
			}
			resourceClass := validationResourceClassByCommand[scriptName]
			if resourceClass == "" {
				resourceClass = "low"
			}
			result = append(result, map[string]any{
				"script":          scriptName,
				"classification":  "validation-matrix",
				"resourceClass":   resourceClass,
				"coveredBy":       coveredBy,
				"defaultBehavior": "Declared by the validation matrix as an acceptance command, phase command, phase entrypoint, or aggregate entrypoint.",
			})
			continue
		}
		result = append(result, map[string]any{
			"script":          scriptName,
			"classification":  "unclassified",
			"resourceClass":   nil,
			"coveredBy":       []string{},
			"defaultBehavior": "Unclassified package scripts fail validation-matrix until assigned a validation or supporting role.",
		})
	}
	return result
}

func validationSupportingReachableCoverage(supporting []ValidationSupportingPackageScript, validationEntrypointCommands []string) map[string][]string {
	result := map[string][]string{}
	for _, entry := range supporting {
		for _, coveredBy := range entry.CoveredBy {
			if validationContains(validationEntrypointCommands, coveredBy) {
				result[entry.Script] = append(result[entry.Script], coveredBy)
			}
		}
		if result[entry.Script] == nil {
			result[entry.Script] = []string{}
		}
	}
	return result
}

func validationSupportingCoverageResourceClasses(supporting []ValidationSupportingPackageScript, reachable map[string][]string, resourceClassByCommand map[string]string) map[string]string {
	result := map[string]string{}
	for _, entry := range supporting {
		bestRank := 0
		bestClass := ""
		for _, command := range reachable[entry.Script] {
			class := resourceClassByCommand[command]
			if class == "" {
				class = "low"
			}
			if validationResourceClassRanks[class] > bestRank {
				bestRank = validationResourceClassRanks[class]
				bestClass = class
			}
		}
		result[entry.Script] = bestClass
	}
	return result
}

func validationCommandResourceClasses(phases []ValidationPhase, aggregates []ValidationAggregateEntrypoint) map[string]string {
	result := map[string]string{}
	for _, phase := range phases {
		result[phase.Script] = phase.ResourceClass
		for _, command := range phase.Commands {
			result[command] = phase.ResourceClass
		}
	}
	for _, aggregate := range aggregates {
		result[aggregate.Script] = aggregate.ResourceClass
	}
	return result
}

func validationFindTrack(tracks []ValidationTrack, id string) (ValidationTrack, bool) {
	for _, track := range tracks {
		if track.ID == id {
			return track, true
		}
	}
	return ValidationTrack{}, false
}

func validationFindPhase(phases []ValidationPhase, id string) (ValidationPhase, bool) {
	for _, phase := range phases {
		if phase.ID == id {
			return phase, true
		}
	}
	return ValidationPhase{}, false
}

func validationTrackAcceptanceCommands(tracks []ValidationTrack) []string {
	values := []string{}
	for _, track := range tracks {
		values = append(values, track.Acceptance...)
	}
	return values
}

func validationTrackIDs(tracks []ValidationTrack) []string {
	values := make([]string, 0, len(tracks))
	for _, track := range tracks {
		values = append(values, track.ID)
	}
	return values
}

func validationPhaseIDs(phases []ValidationPhase) []string {
	values := make([]string, 0, len(phases))
	for _, phase := range phases {
		values = append(values, phase.ID)
	}
	return values
}

func validationPhaseScripts(phases []ValidationPhase) []string {
	values := make([]string, 0, len(phases))
	for _, phase := range phases {
		values = append(values, phase.Script)
	}
	return values
}

func validationPhaseCommands(phases []ValidationPhase) []string {
	values := []string{}
	for _, phase := range phases {
		values = append(values, phase.Commands...)
	}
	return values
}

func validationPhaseResourceClasses(phases []ValidationPhase) []string {
	values := make([]string, 0, len(phases))
	for _, phase := range phases {
		values = append(values, phase.ResourceClass)
	}
	return values
}

func validationAggregateScripts(aggregates []ValidationAggregateEntrypoint) []string {
	values := make([]string, 0, len(aggregates))
	for _, aggregate := range aggregates {
		values = append(values, aggregate.Script)
	}
	return values
}

func validationAggregateSummary(aggregates []ValidationAggregateEntrypoint) []map[string]any {
	result := []map[string]any{}
	for _, entrypoint := range aggregates {
		result = append(result, map[string]any{
			"id":            entrypoint.ID,
			"script":        entrypoint.Script,
			"resourceClass": entrypoint.ResourceClass,
			"mode":          entrypoint.Mode,
			"phaseCount":    len(entrypoint.Phases),
		})
	}
	return result
}

func validationSupportingScriptNames(supporting []ValidationSupportingPackageScript) []string {
	values := make([]string, 0, len(supporting))
	for _, entry := range supporting {
		values = append(values, entry.Script)
	}
	return values
}

func validationClassifiedPackageScriptCount(classifications []map[string]any) int {
	count := 0
	for _, entry := range classifications {
		if entry["classification"] != "unclassified" {
			count++
		}
	}
	return count
}

func validationSupportingReachableCoverageCount(supporting []ValidationSupportingPackageScript, reachable map[string][]string) int {
	count := 0
	for _, entry := range supporting {
		if len(reachable[entry.Script]) > 0 {
			count++
		}
	}
	return count
}

func validationSupportingSufficientCoverageCount(supporting []ValidationSupportingPackageScript, coverageClass map[string]string) int {
	count := 0
	for _, entry := range supporting {
		class := coverageClass[entry.Script]
		if class != "" && validationResourceClassRanks[class] >= validationResourceClassRanks[entry.ResourceClass] {
			count++
		}
	}
	return count
}

func validationDuplicatePhaseCommands(phases []ValidationPhase) []map[string]any {
	result := []map[string]any{}
	for _, phase := range phases {
		duplicates := validationDuplicateValues(phase.Commands)
		if len(duplicates) > 0 {
			result = append(result, map[string]any{"phase": phase.ID, "commands": duplicates})
		}
	}
	return result
}

func validationMissingCommandSequences(command string, sequences []string) []string {
	normalized := strings.Join(strings.Fields(command), " ")
	missing := []string{}
	for _, sequence := range sequences {
		if !strings.Contains(normalized, sequence) {
			missing = append(missing, sequence)
		}
	}
	return missing
}

func validationParseTimestampMs(value any) (time.Time, bool) {
	text, ok := value.(string)
	if !ok || text == "" {
		return time.Time{}, false
	}
	parsed, err := time.Parse(time.RFC3339Nano, text)
	return parsed, err == nil
}

func validationStringOrDefault(value any, fallback string) string {
	if text, ok := value.(string); ok && text != "" {
		return text
	}
	return fallback
}

func validationCopyMap(value map[string]any) map[string]any {
	result := map[string]any{}
	for key, item := range value {
		result[key] = item
	}
	return result
}

func validationSortedKeys(values map[string]string) []string {
	keys := make([]string, 0, len(values))
	for key := range values {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	return keys
}

func validationUniqueSorted(values []string) []string {
	set := map[string]struct{}{}
	for _, value := range values {
		if value != "" {
			set[value] = struct{}{}
		}
	}
	result := make([]string, 0, len(set))
	for value := range set {
		result = append(result, value)
	}
	sort.Strings(result)
	return result
}

func validationDuplicateValues(values []string) []string {
	seen := map[string]struct{}{}
	duplicates := map[string]struct{}{}
	for _, value := range values {
		if _, ok := seen[value]; ok {
			duplicates[value] = struct{}{}
		} else {
			seen[value] = struct{}{}
		}
	}
	result := make([]string, 0, len(duplicates))
	for value := range duplicates {
		result = append(result, value)
	}
	sort.Strings(result)
	return result
}

func validationCountValues(values []string, knownKeys []string) map[string]int {
	result := map[string]int{}
	for _, key := range knownKeys {
		result[key] = 0
	}
	for _, value := range values {
		result[value]++
	}
	return result
}

func validationStringSet(values []string) map[string]struct{} {
	result := map[string]struct{}{}
	for _, value := range values {
		result[value] = struct{}{}
	}
	return result
}

func validationContains(values []string, value string) bool {
	for _, item := range values {
		if item == value {
			return true
		}
	}
	return false
}

func validationPreview(text string) string {
	normalized := strings.TrimSpace(strings.Join(strings.Fields(text), " "))
	if len(normalized) > 240 {
		return normalized[:240] + "..."
	}
	return normalized
}
