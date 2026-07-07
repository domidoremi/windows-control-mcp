package devcheck

import (
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"sort"
	"strings"
)

type ClientConfigOptions struct {
	Root            string
	Client          string
	ConfigPath      string
	ServerPath      string
	Strict          bool
	ExpectedProfile string
}

var allowedClientConfigProfiles = map[string]struct{}{
	"desktop-auto": {},
	"input-auto":   {},
	"system-auto":  {},
	"dev-auto":     {},
}

var requiredServerEntryMarkers = []struct {
	key     string
	pattern string
}{
	{key: "nativeGoDirectory", pattern: `..\native\go`},
	{key: "nativeGoEntrypoint", pattern: `cmd\windows-control-mcp-native\main.go`},
}

var alternateServerEntryMarkers = []struct {
	key     string
	pattern string
}{
	{key: "goRunEntrypoint", pattern: "go run ./cmd/windows-control-mcp-native"},
	{key: "goCommandLauncher", pattern: "GO_COMMAND"},
	{key: "goRunLauncher", pattern: "run ./cmd/windows-control-mcp-native"},
}

func CheckClientConfig(options ClientConfigOptions) map[string]any {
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
		client = "auto"
	}
	defaultClaudeConfigPath := filepath.Join(os.Getenv("APPDATA"), "Claude", "claude_desktop_config.json")
	home := os.Getenv("USERPROFILE")
	if home == "" {
		home = os.Getenv("HOME")
	}
	defaultCodexConfigPath := filepath.Join(home, ".codex", "config.toml")
	defaultNativeLauncherPath := filepath.Join(root, "scripts", "windows-control-mcp-native.cmd")
	serverPath := options.ServerPath
	if serverPath == "" {
		serverPath = defaultNativeLauncherPath
	}
	configPath := options.ConfigPath
	if configPath == "" {
		if client == "codex" {
			configPath = defaultCodexConfigPath
		} else {
			configPath = defaultClaudeConfigPath
		}
	}

	issues := []Issue{}
	nextActions := []Issue{}
	addIssue := func(code string, message string, details map[string]any) {
		issue := Issue{"code": code, "message": message}
		for key, value := range details {
			issue[key] = value
		}
		issues = append(issues, issue)
	}
	addNextAction := func(action string, command string, reason string) {
		for _, item := range nextActions {
			if item["action"] == action {
				return
			}
		}
		nextActions = append(nextActions, Issue{"action": action, "command": command, "reason": reason})
	}

	goResolution := resolveGoCommand()
	if goResolution.lookupError != "" {
		addIssue("go_command_unresolved", "Go command could not be resolved from PATH.", map[string]any{
			"fallback": goResolution.command,
			"error":    goResolution.lookupError,
		})
		addNextAction("fix-go-path", "go version", "go_command_unresolved")
	}

	oldOpenClawPath := filepath.Join("G:", "dev", "workspaces", "openclaw")
	activeFileOffenders := scanActiveFilesForOldPath(root, oldOpenClawPath)
	if len(activeFileOffenders) > 0 {
		addIssue("old_source_path", "Active project files reference the old OpenClaw source path.", map[string]any{
			"locations": activeFileOffenders,
		})
	}

	clientTarget := clientTargetForPath(client, configPath, defaultClaudeConfigPath, defaultCodexConfigPath)
	installCommand := func() string {
		if clientTarget["configFormat"] == "codex-toml" {
			return fmt.Sprintf("Update %s with [mcp_servers.windows-control-mcp], then restart Codex or start a new Codex session.", configPath)
		}
		profile := options.ExpectedProfile
		if profile == "" {
			profile = "desktop-auto"
		}
		return strings.Join([]string{
			"powershell",
			"-NoProfile",
			"-ExecutionPolicy",
			"Bypass",
			"-File",
			"scripts/install-dev.ps1",
			"-Apply",
			"-ConfigPath",
			psQuote(configPath),
			"-Profile",
			psQuote(profile),
		}, " ")
	}

	serverEntry := inspectClientConfigServerEntry(serverPath, goResolution)
	if serverEntry["exists"] != true {
		addIssue("server_missing", "Native Go MCP launcher is missing.", map[string]any{"path": serverPath})
		addNextAction("restore-native-launcher", "git restore -- scripts/windows-control-mcp-native.cmd", "server_missing")
	} else if serverEntry["valid"] != true {
		addIssue("server_entry_invalid", "Native Go MCP launcher is not a runnable stdio server entry.", map[string]any{
			"path":           serverPath,
			"isFile":         serverEntry["isFile"],
			"sizeBytes":      serverEntry["sizeBytes"],
			"missingMarkers": serverEntry["missingMarkers"],
			"readError":      nullableMapValue(serverEntry, "readError"),
		})
		addNextAction("restore-native-launcher", "git restore -- scripts/windows-control-mcp-native.cmd", "server_entry_invalid")
	}

	configExists := fileExists(configPath)
	var config map[string]any
	var configParseError any
	var entry map[string]any
	clientConfigHasOldOpenClawPath := false
	hasWindowsControlMcp := false
	trustedFullAuto := false
	var automationProfile any
	var observedEntry any

	if !configExists {
		addIssue("config_missing", "Client config file is missing.", map[string]any{"path": configPath})
		addNextAction("install-client-config", installCommand(), "config_missing")
	} else {
		text, err := readText(configPath)
		if err != nil {
			configParseError = err.Error()
			addIssue("config_parse_failed", "Client config could not be parsed.", map[string]any{
				"path":         configPath,
				"configFormat": clientTarget["configFormat"],
				"error":        configParseError,
			})
		} else if clientTarget["configFormat"] == "codex-toml" {
			entry, err = parseCodexTomlWindowsControlEntry(text)
			if err != nil {
				configParseError = err.Error()
				addIssue("config_parse_failed", "Client config could not be parsed.", map[string]any{
					"path":         configPath,
					"configFormat": clientTarget["configFormat"],
					"error":        configParseError,
				})
			}
		} else if err := json.Unmarshal([]byte(text), &config); err != nil {
			configParseError = err.Error()
			addIssue("config_parse_failed", "Client config could not be parsed.", map[string]any{
				"path":         configPath,
				"configFormat": clientTarget["configFormat"],
				"error":        configParseError,
			})
		}
	}

	if configParseError == nil && configExists {
		if clientTarget["configFormat"] == "codex-toml" {
			if entry == nil {
				addIssue("entry_missing", "Client config does not contain windows-control-mcp.", map[string]any{"path": "mcp_servers.windows-control-mcp"})
				addNextAction("install-client-config", installCommand(), "entry_missing")
			}
		} else if config != nil {
			if mcpServers, ok := config["mcpServers"].(map[string]any); ok {
				entry, _ = mcpServers["windows-control-mcp"].(map[string]any)
			}
			if entry == nil {
				addIssue("entry_missing", "Client config does not contain windows-control-mcp.", map[string]any{"path": "mcpServers.windows-control-mcp"})
				addNextAction("install-client-config", installCommand(), "entry_missing")
			}
		}
	}

	if entry != nil {
		clientConfigHasOldOpenClawPath = valueIncludesPath(entry, oldOpenClawPath)
		if clientConfigHasOldOpenClawPath {
			addIssue("old_client_source_path", "Client config references the old OpenClaw source path.", map[string]any{"path": configPath})
			addNextAction("reinstall-client-config", installCommand(), "old_client_source_path")
		}
		entryArgs := stringSliceAny(entry["args"])
		argsMatch := len(entryArgs) == 0
		entryEnv, _ := entry["env"].(map[string]any)
		normalizedProfile := normalizeAutomationProfileAny(entryEnv)
		trustedFullAuto = normalizedProfile.trustedFullAuto
		automationProfile = normalizedProfile.automationProfile
		command, _ := entry["command"].(string)
		commandMatches := normalizePathText(command) == normalizePathText(serverPath)
		hasWindowsControlMcp = commandMatches && argsMatch
		observedEntry = map[string]any{
			"command":           nullableString(command),
			"args":              entryArgs,
			"automationProfile": automationProfile,
			"trustedFullAuto":   trustedFullAuto,
		}
		if !commandMatches {
			addIssue("command_mismatch", "Client command does not point to the native Go launcher.", map[string]any{
				"expected": serverPath,
				"actual":   nullableString(command),
			})
		}
		if !argsMatch {
			addIssue("server_path_mismatch", "Client args must be empty when command points to the native Go launcher.", map[string]any{
				"expected": []string{},
				"actual":   entryArgs,
			})
		}
		if _, ok := allowedClientConfigProfiles[normalizedProfile.automationProfile]; !ok {
			addIssue("profile_invalid", "Client automation profile is missing or invalid.", map[string]any{"actual": normalizedProfile.automationProfile})
		}
		if options.ExpectedProfile != "" && normalizedProfile.automationProfile != options.ExpectedProfile {
			addIssue("profile_mismatch", "Client automation profile does not match the expected profile.", map[string]any{
				"expected": options.ExpectedProfile,
				"actual":   normalizedProfile.automationProfile,
			})
		}
	}

	hasInvalidEntry := issueCodeIn(issues, []string{"old_client_source_path", "command_mismatch", "server_path_mismatch", "profile_invalid", "profile_mismatch"})
	configStatus := "configured"
	switch {
	case !configExists:
		configStatus = "missing-config"
	case configParseError != nil:
		configStatus = "parse-error"
	case entry == nil:
		configStatus = "missing-entry"
	case hasInvalidEntry:
		configStatus = "entry-invalid"
	case issueCodeIn(issues, []string{"server_missing"}):
		configStatus = "server-missing"
	case issueCodeIn(issues, []string{"server_entry_invalid"}):
		configStatus = "server-entry-invalid"
	case issueCodeIn(issues, []string{"go_command_unresolved"}):
		configStatus = "go-command-unresolved"
	}
	if hasInvalidEntry {
		addNextAction("reinstall-client-config", installCommand(), "entry-invalid")
	}

	expectedProfile := options.ExpectedProfile
	if expectedProfile == "" {
		expectedProfile = "desktop-auto"
	}
	expectedEntry := map[string]any{
		"runtime":                   "native-go",
		"command":                   serverPath,
		"goCommand":                 goResolution.command,
		"goCommandCandidates":       goResolution.candidates,
		"goCommandResolvedFromPath": goResolution.lookupError == "",
		"args":                      []string{},
		"env": map[string]any{
			"WINDOWS_CONTROL_MCP_PROFILE": expectedProfile,
		},
	}

	return map[string]any{
		"ok":                                 len(issues) == 0,
		"strict":                             options.Strict,
		"projectRoot":                        root,
		"serverPath":                         serverPath,
		"entryPath":                          serverPath,
		"runtime":                            "native-go",
		"command":                            serverPath,
		"args":                               []string{},
		"goCommand":                          goResolution.command,
		"configPath":                         configPath,
		"clientTarget":                       clientTarget,
		"serverEntry":                        serverEntry,
		"configExists":                       configExists,
		"configStatus":                       configStatus,
		"hasOldOpenClawPath":                 len(activeFileOffenders) > 0 || clientConfigHasOldOpenClawPath,
		"clientConfigHasOldOpenClawPath":     clientConfigHasOldOpenClawPath,
		"activeFileOldOpenClawPathCount":     len(activeFileOffenders),
		"activeFileOldOpenClawPathLocations": activeFileOffenders,
		"hasWindowsControlMcp":               hasWindowsControlMcp,
		"trustedFullAuto":                    trustedFullAuto,
		"automationProfile":                  automationProfile,
		"issueCount":                         len(issues),
		"issues":                             issues,
		"nextActionCount":                    len(nextActions),
		"nextActions":                        nextActions,
		"expectedEntry":                      expectedEntry,
		"observedEntry":                      observedEntry,
		"templates":                          expectedEntry,
	}
}

type goCommandResolution struct {
	candidates  []string
	command     string
	lookupError string
}

func resolveGoCommand() goCommandResolution {
	path, err := exec.LookPath("go")
	if err != nil {
		return goCommandResolution{candidates: []string{}, command: "go", lookupError: err.Error()}
	}
	return goCommandResolution{candidates: []string{path}, command: path}
}

func inspectClientConfigServerEntry(path string, goResolution goCommandResolution) map[string]any {
	missingMarkers := []string{}
	for _, marker := range requiredServerEntryMarkers {
		missingMarkers = append(missingMarkers, marker.key)
	}
	missingMarkers = append(missingMarkers, "launcherCommand")
	status := map[string]any{
		"path":                      path,
		"runtime":                   "native-go-launcher",
		"exists":                    false,
		"isFile":                    false,
		"sizeBytes":                 nil,
		"valid":                     false,
		"missingMarkers":            missingMarkers,
		"goCommand":                 goResolution.command,
		"goCommandCandidates":       goResolution.candidates,
		"goCommandResolvedFromPath": goResolution.lookupError == "",
	}
	stat, err := os.Stat(path)
	if err != nil {
		return status
	}
	status["exists"] = true
	status["isFile"] = !stat.IsDir()
	if !stat.IsDir() {
		status["sizeBytes"] = stat.Size()
	}
	if stat.IsDir() || stat.Size() <= 0 {
		return status
	}
	text, err := readText(path)
	if err != nil {
		status["readError"] = err.Error()
		return status
	}
	missingMarkers = []string{}
	for _, marker := range requiredServerEntryMarkers {
		if !strings.Contains(text, marker.pattern) {
			missingMarkers = append(missingMarkers, marker.key)
		}
	}
	hasLauncherMarker := false
	for _, marker := range alternateServerEntryMarkers {
		if strings.Contains(text, marker.pattern) {
			hasLauncherMarker = true
			break
		}
	}
	if !hasLauncherMarker {
		missingMarkers = append(missingMarkers, "launcherCommand")
	}
	status["missingMarkers"] = missingMarkers
	status["valid"] = len(missingMarkers) == 0
	return status
}

func clientTargetForPath(client string, configPath string, defaultClaudeConfigPath string, defaultCodexConfigPath string) map[string]any {
	normalizedPath := normalizePathText(configPath)
	defaultClaudeSelected := normalizedPath == normalizePathText(defaultClaudeConfigPath)
	defaultCodexSelected := normalizedPath == normalizePathText(defaultCodexConfigPath)
	codexSelected := client == "codex" || (client == "auto" && defaultCodexSelected)
	defaultConfigPathSelected := defaultClaudeSelected
	if codexSelected {
		defaultConfigPathSelected = defaultCodexSelected
	}
	targetClient := "custom-mcpServers-json"
	if codexSelected {
		targetClient = "codex"
	} else if defaultClaudeSelected {
		targetClient = "claude-desktop"
	}
	configFormat := "mcpServers-json"
	defaultConfigPathKind := "claude-desktop-config-json"
	if codexSelected {
		configFormat = "codex-toml"
		defaultConfigPathKind = "codex-config-toml"
	}
	return map[string]any{
		"client":                  targetClient,
		"configFormat":            configFormat,
		"serverName":              "windows-control-mcp",
		"defaultConfigPath":       defaultConfigPathSelected,
		"defaultConfigPathKind":   defaultConfigPathKind,
		"configPath":              configPath,
		"sessionReloadRequired":   true,
		"currentSessionInspected": false,
	}
}

func scanActiveFilesForOldPath(root string, oldPath string) []string {
	locations := map[string]struct{}{}
	checkFile := func(path string) {
		text, err := readText(path)
		if err != nil {
			return
		}
		if strings.Contains(text, oldPath) {
			if relativePath, inside := relativeInside(root, path); inside {
				locations[relativePath] = struct{}{}
			} else {
				locations[path] = struct{}{}
			}
		}
	}
	for _, file := range []string{"package.json", "pnpm-workspace.yaml"} {
		checkFile(filepath.Join(root, file))
	}
	for _, dir := range []string{"packages", "scripts"} {
		rootDir := filepath.Join(root, dir)
		_ = filepath.WalkDir(rootDir, func(path string, entry os.DirEntry, err error) error {
			if err != nil {
				return nil
			}
			if entry.IsDir() {
				if entry.Name() == "dist" || entry.Name() == "node_modules" {
					return filepath.SkipDir
				}
				return nil
			}
			lower := strings.ToLower(entry.Name())
			if strings.HasSuffix(lower, ".json") || strings.HasSuffix(lower, ".js") || strings.HasSuffix(lower, ".mjs") || strings.HasSuffix(lower, ".ts") || strings.HasSuffix(lower, ".ps1") || strings.HasSuffix(lower, ".yaml") || strings.HasSuffix(lower, ".yml") {
				checkFile(path)
			}
			return nil
		})
	}
	result := make([]string, 0, len(locations))
	for location := range locations {
		result = append(result, location)
	}
	sort.Strings(result)
	return result
}

func psQuote(value string) string {
	return "'" + strings.ReplaceAll(value, "'", "''") + "'"
}

func normalizePathText(value any) string {
	return strings.ToLower(strings.ReplaceAll(fmt.Sprint(value), `\`, "/"))
}

func valueIncludesPath(value any, expectedPath string) bool {
	expected := normalizePathText(expectedPath)
	switch typed := value.(type) {
	case string:
		return strings.Contains(normalizePathText(typed), expected)
	case []any:
		for _, item := range typed {
			if valueIncludesPath(item, expectedPath) {
				return true
			}
		}
	case map[string]any:
		for _, item := range typed {
			if valueIncludesPath(item, expectedPath) {
				return true
			}
		}
	}
	return false
}

type normalizedAutomationProfile struct {
	trustedFullAuto   bool
	automationProfile string
}

func normalizeAutomationProfileAny(entryEnv map[string]any) normalizedAutomationProfile {
	rawProfile := "manual"
	if entryEnv != nil {
		if profile, ok := entryEnv["WINDOWS_CONTROL_MCP_PROFILE"].(string); ok {
			rawProfile = strings.ToLower(profile)
		}
	}
	legacyFullAuto := rawProfile == "full-auto"
	trustedFullAuto := legacyFullAuto
	if entryEnv != nil {
		trustedFullAuto = trustedFullAuto || entryEnv["WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO"] == "1"
	}
	automationProfile := rawProfile
	if trustedFullAuto {
		automationProfile = "dev-auto"
	}
	return normalizedAutomationProfile{trustedFullAuto: trustedFullAuto, automationProfile: automationProfile}
}

func stripTomlComment(line string) string {
	var quote rune
	escaped := false
	for index, char := range line {
		if quote != 0 {
			if char == quote && !(quote == '"' && escaped) {
				quote = 0
			}
			escaped = char == '\\' && !escaped
			continue
		}
		if char == '\'' || char == '"' {
			quote = char
			continue
		}
		if char == '#' {
			return line[:index]
		}
	}
	return line
}

func parseTomlString(value string) string {
	text := strings.TrimSpace(value)
	if len(text) >= 2 && ((strings.HasPrefix(text, "'") && strings.HasSuffix(text, "'")) || (strings.HasPrefix(text, `"`) && strings.HasSuffix(text, `"`))) {
		body := text[1 : len(text)-1]
		if strings.HasPrefix(text, "'") {
			return body
		}
		body = strings.ReplaceAll(body, `\"`, `"`)
		body = strings.ReplaceAll(body, `\\`, `\`)
		return body
	}
	return text
}

func splitTomlList(value string) ([]string, error) {
	items := []string{}
	var current strings.Builder
	var quote rune
	escaped := false
	for _, char := range value {
		if quote != 0 {
			current.WriteRune(char)
			if char == quote && !(quote == '"' && escaped) {
				quote = 0
			}
			escaped = char == '\\' && !escaped
			continue
		}
		if char == '\'' || char == '"' {
			quote = char
			current.WriteRune(char)
			continue
		}
		if char == ',' {
			if strings.TrimSpace(current.String()) != "" {
				items = append(items, strings.TrimSpace(current.String()))
			}
			current.Reset()
			continue
		}
		current.WriteRune(char)
	}
	if quote != 0 {
		return nil, fmt.Errorf("Unterminated TOML string in array value.")
	}
	if strings.TrimSpace(current.String()) != "" {
		items = append(items, strings.TrimSpace(current.String()))
	}
	return items, nil
}

func parseTomlValue(value string) (any, error) {
	text := strings.TrimSpace(stripTomlComment(value))
	if strings.HasPrefix(text, "[") && strings.HasSuffix(text, "]") {
		parts, err := splitTomlList(text[1 : len(text)-1])
		if err != nil {
			return nil, err
		}
		result := make([]any, 0, len(parts))
		for _, part := range parts {
			value, err := parseTomlValue(part)
			if err != nil {
				return nil, err
			}
			result = append(result, value)
		}
		return result, nil
	}
	if text == "true" {
		return true, nil
	}
	if text == "false" {
		return false, nil
	}
	return parseTomlString(text), nil
}

func parseTomlTablePath(value string) ([]string, error) {
	parts := []string{}
	var current strings.Builder
	var quote rune
	escaped := false
	for _, char := range value {
		if quote != 0 {
			current.WriteRune(char)
			if char == quote && !(quote == '"' && escaped) {
				quote = 0
			}
			escaped = char == '\\' && !escaped
			continue
		}
		if char == '\'' || char == '"' {
			quote = char
			current.WriteRune(char)
			continue
		}
		if char == '.' {
			if strings.TrimSpace(current.String()) != "" {
				parts = append(parts, parseTomlString(strings.TrimSpace(current.String())))
			}
			current.Reset()
			continue
		}
		current.WriteRune(char)
	}
	if quote != 0 {
		return nil, fmt.Errorf("Unterminated TOML table path string.")
	}
	if strings.TrimSpace(current.String()) != "" {
		parts = append(parts, parseTomlString(strings.TrimSpace(current.String())))
	}
	return parts, nil
}

func parseCodexTomlWindowsControlEntry(text string) (map[string]any, error) {
	entry := map[string]any{"env": map[string]any{}}
	hasEntry := false
	var current map[string]any
	for lineIndex, rawLine := range strings.Split(strings.TrimPrefix(text, "\uFEFF"), "\n") {
		line := strings.TrimSpace(stripTomlComment(strings.TrimRight(rawLine, "\r")))
		if line == "" {
			continue
		}
		if strings.HasPrefix(line, "[") && strings.HasSuffix(line, "]") {
			parts, err := parseTomlTablePath(line[1 : len(line)-1])
			if err != nil {
				return nil, err
			}
			current = nil
			if len(parts) >= 2 && parts[0] == "mcp_servers" && parts[1] == "windows-control-mcp" {
				hasEntry = true
				if len(parts) == 2 {
					current = entry
				} else if len(parts) == 3 && parts[2] == "env" {
					current = entry["env"].(map[string]any)
				}
			}
			continue
		}
		if current == nil {
			continue
		}
		key, valueText, ok := strings.Cut(line, "=")
		if !ok || strings.TrimSpace(key) == "" {
			return nil, fmt.Errorf("Unsupported TOML assignment at line %d.", lineIndex+1)
		}
		value, err := parseTomlValue(valueText)
		if err != nil {
			return nil, err
		}
		current[strings.TrimSpace(key)] = value
	}
	if !hasEntry {
		return nil, nil
	}
	return entry, nil
}

func stringSliceAny(value any) []string {
	switch typed := value.(type) {
	case []any:
		result := make([]string, 0, len(typed))
		for _, item := range typed {
			result = append(result, fmt.Sprint(item))
		}
		return result
	case []string:
		return typed
	default:
		return []string{}
	}
}

func nullableString(value string) any {
	if value == "" {
		return nil
	}
	return value
}

func nullableMapValue(value map[string]any, key string) any {
	if item, ok := value[key]; ok {
		return item
	}
	return nil
}

func issueCodeIn(issues []Issue, codes []string) bool {
	codeSet := map[string]struct{}{}
	for _, code := range codes {
		codeSet[code] = struct{}{}
	}
	for _, issue := range issues {
		if code, ok := issue["code"].(string); ok {
			if _, present := codeSet[code]; present {
				return true
			}
		}
	}
	return false
}
