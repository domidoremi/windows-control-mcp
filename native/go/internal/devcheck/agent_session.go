package devcheck

import (
	"bytes"
	"encoding/json"
	"os/exec"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/cliententry"
)

type AgentSessionOptions struct {
	Root                string
	Client              string
	ConfigPath          string
	EntrypointPath      string
	ServerPath          string
	CheckerOutputPath   string
	ProcessListPath     string
	ClientToolListPath  string
	ProcessPreviewLimit int
	Strict              bool
	RequireRunning      bool
}

var agentSessionRequiredClientSurfaceTools = []string{"health", "capabilities.list", "provider.health"}

func CheckAgentSession(options AgentSessionOptions) map[string]any {
	root := options.Root
	if root == "" {
		root = DefaultRoot()
	}
	if absoluteRoot, err := filepath.Abs(root); err == nil {
		root = absoluteRoot
	}
	root = filepath.Clean(root)
	client := options.Client
	if client == "" {
		client = "codex"
	}
	entrypointPath := options.EntrypointPath
	if entrypointPath == "" {
		entrypointPath = options.ServerPath
	}
	entryPaths, err := cliententry.ResolvePaths(root, entrypointPath)
	if err != nil {
		entryPaths = cliententry.Paths{Root: root, NativeGoDir: filepath.Join(root, "native", "go"), EntrypointPath: entrypointPath}
	}
	serverPath := entryPaths.EntrypointPath
	processPreviewLimit := options.ProcessPreviewLimit
	if processPreviewLimit < 1 {
		processPreviewLimit = 8
	}
	if processPreviewLimit > 50 {
		processPreviewLimit = 50
	}

	issues := []Issue{}
	warnings := []Issue{}
	nextActions := []Issue{}
	addIssue := func(code string, message string, details map[string]any) {
		issue := Issue{"code": code, "message": message}
		for key, value := range details {
			issue[key] = value
		}
		issues = append(issues, issue)
	}
	addWarning := func(code string, message string, details map[string]any) {
		warning := Issue{"code": code, "message": message}
		for key, value := range details {
			warning[key] = value
		}
		warnings = append(warnings, warning)
	}
	addNextAction := func(action string, command string, reason string) {
		for _, item := range nextActions {
			if item["action"] == action {
				return
			}
		}
		nextActions = append(nextActions, Issue{"action": action, "command": command, "reason": reason})
	}

	clientConfig := agentSessionClientConfig(root, options)
	if clientConfig["ok"] != true {
		addIssue("client_config_not_ready", "Client config diagnostic is not ready.", map[string]any{
			"configStatus": clientConfig["configStatus"],
			"issueCodes":   agentSessionIssueCodes(clientConfig["issues"]),
		})
	}

	processList := agentSessionReadProcessList(root, options.ProcessListPath)
	if processList["inspected"] != true {
		addIssue("runtime_process_inspection_failed", "Runtime process list could not be inspected.", map[string]any{
			"source": processList["source"],
			"error":  nullableMapValue(processList, "error"),
		})
	}
	processes := agentSessionProcessSlice(processList["processes"])
	serverPathProcesses := agentSessionFindServerPathProcesses(processes, serverPath)
	runtimeProcesses := []agentSessionProcess{}
	launcherProcesses := []agentSessionProcess{}
	for _, process := range serverPathProcesses {
		if agentSessionIsNativeGoRuntimeProcess(process) {
			runtimeProcesses = append(runtimeProcesses, process)
		} else {
			launcherProcesses = append(launcherProcesses, process)
		}
	}
	clientToolList := agentSessionInspectClientToolList(options.ClientToolListPath)
	runtimeProcessStatus := "not-inspected"
	if processList["inspected"] == true {
		if len(runtimeProcesses) > 1 {
			runtimeProcessStatus = "multiple-running"
		} else if len(runtimeProcesses) > 0 {
			runtimeProcessStatus = "running"
		} else {
			runtimeProcessStatus = "not-running"
		}
	}

	if options.RequireRunning && len(runtimeProcesses) == 0 {
		addIssue("runtime_process_not_observed", "No running windows-control-mcp stdio server process was observed.", map[string]any{
			"serverPath":              serverPath,
			"processInspectionSource": processList["source"],
		})
	}
	if processList["inspected"] == true && len(runtimeProcesses) == 0 {
		addWarning("runtime_process_not_observed", "No running windows-control-mcp stdio server process was observed.", map[string]any{
			"serverPath":              serverPath,
			"processInspectionSource": processList["source"],
		})
	}
	if clientToolList["status"] == "invalid-json" {
		addIssue("client_tool_list_invalid", "Client tool-list evidence could not be parsed as JSON.", map[string]any{
			"source":     clientToolList["source"],
			"parseError": clientToolList["parseError"],
		})
	} else if clientToolList["inspected"] == true && clientToolList["requiredToolsPresent"] != true {
		addIssue("client_surface_required_tools_missing", "Client tool-list evidence is missing required windows-control-mcp entry tools.", map[string]any{
			"source":               clientToolList["source"],
			"requiredTools":        clientToolList["requiredTools"],
			"matchedTools":         clientToolList["matchedTools"],
			"missingTools":         clientToolList["missingTools"],
			"observedToolCount":    clientToolList["observedToolCount"],
			"observedToolsPreview": clientToolList["observedToolsPreview"],
		})
	}
	if clientToolList["inspected"] != true || clientToolList["requiredToolsPresent"] != true {
		reason := "current_session_tool_list_not_inspectable"
		if clientToolList["inspected"] == true {
			reason = "client_surface_required_tools_missing"
		}
		addNextAction("restart-current-agent-session", "Restart the AI/agent client or start a new session after config changes.", reason)
		addNextAction("verify-tool-namespace", "Capture the active AI/agent tool list and re-run go -C native\\go run ./cmd/windows-control-dev agent-session-check --client-tool-list-json <path>.", reason)
	}
	if len(runtimeProcesses) > 1 {
		addWarning("duplicate_runtime_processes_observed", "Multiple windows-control-mcp stdio server runtime processes were observed.", map[string]any{
			"runtimeProcessCount":         len(runtimeProcesses),
			"launcherProcessCount":        len(launcherProcesses),
			"expectedRuntimeProcessCount": 1,
		})
		addNextAction("review-duplicate-runtime-processes", "Review active AI/agent sessions and close stale sessions from the owning client instead of killing unknown processes.", "multiple_runtime_processes_observed")
	}

	sessionReadinessStatus := agentSessionReadinessStatus(clientConfig, processList, runtimeProcesses)
	currentSessionToolListStatus := "not-inspectable-from-repo-process"
	if clientToolList["inspected"] == true {
		if clientToolList["status"] == "invalid-json" {
			currentSessionToolListStatus = "client-surface-tool-list-invalid"
		} else if clientToolList["requiredToolsPresent"] == true {
			currentSessionToolListStatus = "client-surface-required-tools-observed"
		} else {
			currentSessionToolListStatus = "client-surface-required-tools-missing"
		}
	}
	currentSessionToolListReason := "A repository child process can inspect config files and OS processes, but it cannot read the running AI/agent conversation's MCP tool registry."
	if clientToolList["inspected"] == true {
		currentSessionToolListReason = "Client-surface tool-list evidence was supplied by the caller and checked against required windows-control-mcp entry tools."
	}

	currentSession := map[string]any{
		"client":                                       client,
		"sessionReadinessStatus":                       sessionReadinessStatus,
		"sessionReadinessSummary":                      agentSessionReadinessSummary(sessionReadinessStatus),
		"clientSurfaceVerificationRequired":            clientToolList["inspected"] != true || clientToolList["requiredToolsPresent"] != true,
		"currentSessionInspected":                      clientToolList["inspected"],
		"currentSessionToolListInspected":              clientToolList["inspected"],
		"currentSessionToolListStatus":                 currentSessionToolListStatus,
		"currentSessionToolListReason":                 currentSessionToolListReason,
		"currentSessionToolListSource":                 clientToolList["source"],
		"currentSessionToolListRequiredTools":          clientToolList["requiredTools"],
		"currentSessionToolListMatchedTools":           clientToolList["matchedTools"],
		"currentSessionToolListMissingTools":           clientToolList["missingTools"],
		"currentSessionToolListObservedToolCount":      clientToolList["observedToolCount"],
		"currentSessionToolListObservedToolsPreview":   clientToolList["observedToolsPreview"],
		"currentSessionToolListObservedToolsTruncated": clientToolList["observedToolsTruncated"],
		"currentSessionToolListNamespaceObserved":      clientToolList["namespaceObserved"],
		"currentSessionToolListParseError":             clientToolList["parseError"],
		"sessionReloadRequired":                        agentSessionBool(agentSessionMapValue(clientConfig, "clientTarget", "sessionReloadRequired")),
		"runtimeProcessInspected":                      processList["inspected"],
		"runtimeProcessInspectionSource":               processList["source"],
		"runtimeProcessStatus":                         runtimeProcessStatus,
		"runtimeProcessCount":                          len(runtimeProcesses),
		"processPreviewLimit":                          processPreviewLimit,
		"runtimeProcessListTruncated":                  len(runtimeProcesses) > processPreviewLimit,
		"runtimeProcesses":                             agentSessionSummarizeProcesses(runtimeProcesses, serverPath, processPreviewLimit),
		"launcherProcessCount":                         len(launcherProcesses),
		"launcherProcessListTruncated":                 len(launcherProcesses) > processPreviewLimit,
		"launcherProcesses":                            agentSessionSummarizeProcesses(launcherProcesses, serverPath, processPreviewLimit),
		"duplicateRuntimeProcessRisk": map[string]any{
			"status":                      agentSessionDuplicateRuntimeStatus(len(runtimeProcesses)),
			"runtimeProcessCount":         len(runtimeProcesses),
			"launcherProcessCount":        len(launcherProcesses),
			"expectedRuntimeProcessCount": 1,
			"reviewRecommended":           len(runtimeProcesses) > 1,
		},
	}

	return map[string]any{
		"ok":             len(issues) == 0,
		"strict":         options.Strict,
		"requireRunning": options.RequireRunning,
		"projectRoot":    root,
		"serverPath":     serverPath,
		"entryPath":      serverPath,
		"nativeGoDir":    entryPaths.NativeGoDir,
		"clientConfig": map[string]any{
			"ok":                   clientConfig["ok"] == true,
			"configStatus":         nullableMapValue(clientConfig, "configStatus"),
			"clientTarget":         nullableMapValue(clientConfig, "clientTarget"),
			"serverEntry":          nullableMapValue(clientConfig, "serverEntry"),
			"hasWindowsControlMcp": clientConfig["hasWindowsControlMcp"] == true,
			"automationProfile":    nullableMapValue(clientConfig, "automationProfile"),
			"issueCount":           agentSessionInt(clientConfig["issueCount"]),
			"issues":               agentSessionAnySliceOrEmpty(clientConfig["issues"]),
			"nextActionCount":      agentSessionInt(clientConfig["nextActionCount"]),
			"nextActions":          agentSessionAnySliceOrEmpty(clientConfig["nextActions"]),
		},
		"currentSession":  currentSession,
		"warningCount":    len(warnings),
		"warnings":        warnings,
		"issueCount":      len(issues),
		"issues":          issues,
		"nextActionCount": len(nextActions),
		"nextActions":     nextActions,
	}
}

func agentSessionClientConfig(root string, options AgentSessionOptions) map[string]any {
	if options.CheckerOutputPath != "" {
		parsed, _, err := validationParseJSONFileWithRetry(options.CheckerOutputPath, 1, 0)
		if err == nil {
			if object, ok := parsed.(map[string]any); ok {
				return object
			}
		}
		return map[string]any{"ok": false, "configStatus": "checker-output-invalid", "issues": []any{map[string]any{"code": "checker_output_invalid"}}}
	}
	result := CheckClientConfig(ClientConfigOptions{
		Root:           root,
		Client:         options.Client,
		ConfigPath:     options.ConfigPath,
		EntrypointPath: options.EntrypointPath,
		ServerPath:     options.ServerPath,
		Strict:         options.Strict,
	})
	return readmeMapFromValue(result)
}

func agentSessionReadProcessList(root string, path string) map[string]any {
	if path != "" {
		parsed, _, err := validationParseJSONFileWithRetry(path, 1, 0)
		if err != nil {
			return map[string]any{"inspected": false, "source": path, "error": err.Error(), "processes": []any{}}
		}
		if items, ok := parsed.([]any); ok {
			return map[string]any{"inspected": true, "source": path, "processes": items}
		}
		return map[string]any{"inspected": true, "source": path, "processes": []any{parsed}}
	}
	if runtime.GOOS != "windows" {
		return map[string]any{"inspected": false, "source": nil, "error": "process_inspection_unsupported_on_non_windows", "processes": []any{}}
	}
	command := strings.Join([]string{
		"$OutputEncoding = [Console]::OutputEncoding = [Text.UTF8Encoding]::UTF8;",
		"Get-CimInstance Win32_Process |",
		"Select-Object ProcessId,ParentProcessId,ExecutablePath,CommandLine |",
		"ConvertTo-Json -Compress -Depth 3",
	}, " ")
	cmd := exec.Command("powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", command)
	cmd.Dir = root
	output, err := cmd.Output()
	if err != nil {
		return map[string]any{"inspected": false, "source": "Win32_Process", "error": err.Error(), "processes": []any{}}
	}
	output = bytes.TrimSpace(bytes.TrimPrefix(output, []byte{0xEF, 0xBB, 0xBF}))
	if len(output) == 0 {
		return map[string]any{"inspected": true, "source": "Win32_Process", "processes": []any{}}
	}
	var parsed any
	if err := json.Unmarshal(output, &parsed); err != nil {
		return map[string]any{"inspected": false, "source": "Win32_Process", "error": err.Error(), "processes": []any{}}
	}
	if items, ok := parsed.([]any); ok {
		return map[string]any{"inspected": true, "source": "Win32_Process", "processes": items}
	}
	return map[string]any{"inspected": true, "source": "Win32_Process", "processes": []any{parsed}}
}

type agentSessionProcess struct {
	PID            int
	ParentPID      int
	ExecutablePath any
	CommandLine    any
}

func agentSessionProcessSlice(value any) []agentSessionProcess {
	items, ok := value.([]any)
	if !ok {
		return []agentSessionProcess{}
	}
	processes := []agentSessionProcess{}
	for _, item := range items {
		object, ok := item.(map[string]any)
		if !ok {
			continue
		}
		processes = append(processes, agentSessionProcess{
			PID:            agentSessionInt(firstMapValue(object, "ProcessId", "pid", "processId")),
			ParentPID:      agentSessionInt(firstMapValue(object, "ParentProcessId", "parentPid", "parentProcessId")),
			ExecutablePath: firstMapValue(object, "ExecutablePath", "executablePath"),
			CommandLine:    firstMapValue(object, "CommandLine", "commandLine"),
		})
	}
	return processes
}

func agentSessionFindServerPathProcesses(processes []agentSessionProcess, serverPath string) []agentSessionProcess {
	normalizedServerPath := normalizePathText(serverPath)
	result := []agentSessionProcess{}
	for _, process := range processes {
		commandLine := normalizePathText(process.CommandLine)
		if strings.Contains(commandLine, normalizedServerPath) ||
			strings.Contains(commandLine, cliententry.RunPackage) ||
			strings.Contains(commandLine, "windows-control-mcp-native.exe") {
			result = append(result, process)
		}
	}
	return result
}

func agentSessionIsNativeGoRuntimeProcess(process agentSessionProcess) bool {
	executable := strings.ToLower(filepath.Base(agentSessionString(process.ExecutablePath)))
	commandLeaf := agentSessionCommandLineLeaf(process)
	commandLine := normalizePathText(process.CommandLine)
	for _, candidate := range []string{"go", "go.exe", "windows-control-mcp-native", "windows-control-mcp-native.exe"} {
		if executable == candidate || commandLeaf == candidate {
			return true
		}
	}
	return strings.Contains(commandLine, cliententry.RunPackage) || strings.Contains(commandLine, "windows-control-mcp-native.exe")
}

func agentSessionInspectClientToolList(path string) map[string]any {
	if path == "" {
		return map[string]any{
			"inspected":              false,
			"source":                 nil,
			"status":                 "not-provided",
			"requiredTools":          agentSessionRequiredClientSurfaceTools,
			"requiredToolsPresent":   false,
			"matchedTools":           []string{},
			"missingTools":           agentSessionRequiredClientSurfaceTools,
			"observedToolCount":      0,
			"observedToolsPreview":   []string{},
			"observedToolsTruncated": false,
			"namespaceObserved":      false,
			"parseError":             nil,
		}
	}
	parsed, _, err := validationParseJSONFileWithRetry(path, 1, 0)
	if err != nil {
		return map[string]any{
			"inspected":              true,
			"source":                 path,
			"status":                 "invalid-json",
			"requiredTools":          agentSessionRequiredClientSurfaceTools,
			"requiredToolsPresent":   false,
			"matchedTools":           []string{},
			"missingTools":           agentSessionRequiredClientSurfaceTools,
			"observedToolCount":      0,
			"observedToolsPreview":   []string{},
			"observedToolsTruncated": false,
			"namespaceObserved":      false,
			"parseError":             err.Error(),
		}
	}
	observedTools := validationUniqueSorted(agentSessionCollectClientToolNames(parsed, 0))
	matchedTools := []string{}
	missingTools := []string{}
	for _, required := range agentSessionRequiredClientSurfaceTools {
		matched := false
		for _, observed := range observedTools {
			if agentSessionObservedNameMatchesRequiredTool(observed, required) {
				matched = true
				break
			}
		}
		if matched {
			matchedTools = append(matchedTools, required)
		} else {
			missingTools = append(missingTools, required)
		}
	}
	previewLimit := 20
	previewTools := observedTools
	if len(previewTools) > previewLimit {
		previewTools = previewTools[:previewLimit]
	}
	namespaceObserved := false
	for _, observed := range observedTools {
		if agentSessionHasWindowsControlNamespace(observed) {
			namespaceObserved = true
			break
		}
	}
	status := "required-tools-missing"
	if len(missingTools) == 0 {
		status = "required-tools-observed"
	}
	return map[string]any{
		"inspected":              true,
		"source":                 path,
		"status":                 status,
		"requiredTools":          agentSessionRequiredClientSurfaceTools,
		"requiredToolsPresent":   len(missingTools) == 0,
		"matchedTools":           matchedTools,
		"missingTools":           missingTools,
		"observedToolCount":      len(observedTools),
		"observedToolsPreview":   previewTools,
		"observedToolsTruncated": len(observedTools) > previewLimit,
		"namespaceObserved":      namespaceObserved,
		"parseError":             nil,
	}
}

func agentSessionCollectClientToolNames(value any, depth int) []string {
	if depth > 5 || value == nil {
		return []string{}
	}
	if text, ok := value.(string); ok {
		text = strings.TrimSpace(text)
		if text != "" {
			return []string{text}
		}
		return []string{}
	}
	if items, ok := value.([]any); ok {
		names := []string{}
		for _, item := range items {
			names = append(names, agentSessionCollectClientToolNames(item, depth+1)...)
		}
		return names
	}
	object, ok := value.(map[string]any)
	if !ok {
		return []string{}
	}
	names := []string{}
	for _, key := range []string{"name", "tool", "toolName", "tool_name"} {
		if text, ok := object[key].(string); ok && strings.TrimSpace(text) != "" {
			names = append(names, strings.TrimSpace(text))
		}
	}
	for _, key := range []string{"tools", "toolNames", "tool_names", "availableTools", "functions", "result", "data"} {
		if nested, ok := object[key]; ok {
			names = append(names, agentSessionCollectClientToolNames(nested, depth+1)...)
		}
	}
	return names
}

func agentSessionObservedNameMatchesRequiredTool(observedName string, requiredToolName string) bool {
	observed := agentSessionNormalizeToolToken(observedName)
	if observed == "" {
		return false
	}
	variants := agentSessionRequiredToolVariants(requiredToolName)
	for _, variant := range variants {
		if observed == variant {
			return true
		}
	}
	if !agentSessionHasWindowsControlNamespace(observed) {
		return false
	}
	for _, variant := range variants {
		for _, suffix := range []string{"__" + variant, "." + variant, "/" + variant, ":" + variant, "_" + variant} {
			if strings.HasSuffix(observed, suffix) {
				return true
			}
		}
	}
	return false
}

func agentSessionRequiredToolVariants(toolName string) []string {
	return validationUniqueSorted([]string{
		agentSessionNormalizeToolToken(toolName),
		agentSessionNormalizeToolToken(strings.ReplaceAll(toolName, ".", "_")),
		agentSessionNormalizeToolToken(strings.ReplaceAll(toolName, ".", "-")),
	})
}

func agentSessionHasWindowsControlNamespace(value string) bool {
	token := agentSessionNormalizeToolToken(value)
	return strings.Contains(token, "windows-control-mcp") || strings.Contains(token, "windows_control_mcp")
}

func agentSessionNormalizeToolToken(value string) string {
	return strings.ToLower(strings.TrimSpace(value))
}

func agentSessionReadinessStatus(clientConfig map[string]any, processList map[string]any, runtimeProcesses []agentSessionProcess) string {
	if clientConfig["ok"] != true {
		return "client-config-not-ready"
	}
	if processList["inspected"] != true {
		return "runtime-process-not-inspected"
	}
	if len(runtimeProcesses) == 0 {
		return "client-config-ready-runtime-not-observed"
	}
	if len(runtimeProcesses) > 1 {
		return "client-config-ready-multiple-runtime-processes"
	}
	return "client-config-ready-runtime-observed"
}

func agentSessionReadinessSummary(status string) string {
	switch status {
	case "client-config-not-ready":
		return "Client configuration is not ready; fix configStatus issues before checking the active AI/agent session."
	case "runtime-process-not-inspected":
		return "Client configuration was checked, but runtime process evidence could not be inspected on this machine."
	case "client-config-ready-runtime-not-observed":
		return "Client configuration is ready, but no running stdio server process was observed for this server path."
	case "client-config-ready-multiple-runtime-processes":
		return "Client configuration is ready and multiple stdio server runtime processes were observed; close stale sessions from the owning client, then verify the active tool namespace."
	case "client-config-ready-runtime-observed":
		return "Client configuration is ready and one stdio server runtime process was observed; the active conversation tool list still requires client-surface verification."
	default:
		return "Session readiness could not be summarized."
	}
}

func agentSessionSummarizeProcesses(processes []agentSessionProcess, serverPath string, limit int) []map[string]any {
	if len(processes) > limit {
		processes = processes[:limit]
	}
	result := []map[string]any{}
	for _, process := range processes {
		commandLine := agentSessionString(process.CommandLine)
		executable := any(nil)
		if text := agentSessionString(process.ExecutablePath); text != "" {
			executable = filepath.Base(text)
		}
		result = append(result, map[string]any{
			"pid":                           process.PID,
			"parentPid":                     process.ParentPID,
			"executable":                    executable,
			"commandLinePreview":            validationPreview(commandLine),
			"commandLineContainsServerPath": strings.Contains(normalizePathText(commandLine), normalizePathText(serverPath)),
			"nativeGoRuntimeProcess":        agentSessionIsNativeGoRuntimeProcess(process),
		})
	}
	return result
}

func agentSessionCommandLineLeaf(process agentSessionProcess) string {
	fields := strings.Fields(agentSessionString(process.CommandLine))
	if len(fields) == 0 {
		return ""
	}
	return strings.ToLower(filepath.Base(strings.Trim(fields[0], `"`)))
}

func agentSessionDuplicateRuntimeStatus(count int) string {
	if count > 1 {
		return "review-recommended"
	}
	return "not-observed"
}

func agentSessionIssueCodes(value any) []string {
	items := agentSessionAnySliceOrEmpty(value)
	codes := []string{}
	for _, item := range items {
		if issue, ok := item.(map[string]any); ok {
			if code, ok := issue["code"].(string); ok {
				codes = append(codes, code)
			}
		}
	}
	return codes
}

func agentSessionAnySliceOrEmpty(value any) []any {
	if items, ok := value.([]any); ok {
		return items
	}
	return []any{}
}

func agentSessionMapValue(value map[string]any, objectKey string, field string) any {
	object, ok := value[objectKey].(map[string]any)
	if !ok {
		return nil
	}
	return object[field]
}

func agentSessionBool(value any) bool {
	if typed, ok := value.(bool); ok {
		return typed
	}
	return false
}

func agentSessionInt(value any) int {
	switch typed := value.(type) {
	case int:
		return typed
	case int64:
		return int(typed)
	case float64:
		return int(typed)
	case json.Number:
		parsed, _ := strconv.Atoi(string(typed))
		return parsed
	default:
		return 0
	}
}

func agentSessionString(value any) string {
	if text, ok := value.(string); ok {
		return text
	}
	return ""
}

func firstMapValue(value map[string]any, keys ...string) any {
	for _, key := range keys {
		if item, ok := value[key]; ok {
			return item
		}
	}
	return nil
}
