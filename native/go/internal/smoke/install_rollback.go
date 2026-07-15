package smoke

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"strings"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/cliententry"
	"github.com/domidoremi/windows-control-mcp/native-go/internal/devcheck"
	"github.com/domidoremi/windows-control-mcp/native-go/internal/devinstall"
)

// RunInstallRollback validates the Go installer and client diagnostics against
// temporary client state. It does not modify the current user's MCP config.
func RunInstallRollback(root string) (map[string]any, error) {
	absoluteRoot, err := filepath.Abs(root)
	if err != nil {
		return nil, fmt.Errorf("resolve install rollback root: %w", err)
	}
	root = filepath.Clean(absoluteRoot)
	runtimeDir, err := os.MkdirTemp("", "wcm-install-")
	if err != nil {
		return nil, fmt.Errorf("create install rollback directory: %w", err)
	}
	defer os.RemoveAll(runtimeDir)

	configPath := filepath.Join(runtimeDir, "claude_desktop_config.json")
	serverPath := filepath.Join(root, "native", "go", "cmd", "windows-control-mcp-native", "main.go")
	nativeGoDir := filepath.Join(root, "native", "go")
	goResolution := cliententry.ResolveGoCommand()
	if goResolution.LookupError != "" {
		return nil, fmt.Errorf("resolve Go command: %s", goResolution.LookupError)
	}
	expectedArgs := cliententry.CommandArgs(nativeGoDir)
	backupDir := filepath.Join(runtimeDir, "backups")
	installOptions := devinstall.InstallOptions{
		Root:           root,
		ConfigPath:     configPath,
		EntrypointPath: serverPath,
		BackupDir:      backupDir,
	}

	installDryRun, err := devinstall.Install(installOptions)
	if err != nil {
		return nil, fmt.Errorf("install dry-run: %w", err)
	}
	if err := installRollbackFields(installDryRun, map[string]any{
		"ok":      true,
		"dryRun":  true,
		"runtime": "native-go",
		"profile": "desktop-auto",
	}); err != nil {
		return nil, fmt.Errorf("install dry-run: %w", err)
	}
	if installDryRun["serverPath"] != serverPath {
		return nil, fmt.Errorf("install dry-run serverPath=%v, want %s", installDryRun["serverPath"], serverPath)
	}
	clientTarget, err := installRollbackObject(installDryRun, "clientTarget")
	if err != nil {
		return nil, err
	}
	if err := installRollbackFields(clientTarget, map[string]any{
		"client":                  "custom-mcpServers-json",
		"configFormat":            "mcpServers-json",
		"serverName":              "windows-control-mcp",
		"sessionReloadRequired":   true,
		"currentSessionInspected": false,
	}); err != nil {
		return nil, fmt.Errorf("install clientTarget: %w", err)
	}
	if err := installRollbackValidServerEntry(installDryRun); err != nil {
		return nil, err
	}

	installOptions.Apply = true
	installed, err := devinstall.Install(installOptions)
	if err != nil {
		return nil, fmt.Errorf("install apply: %w", err)
	}
	if err := installRollbackFields(installed, map[string]any{"ok": true, "dryRun": false}); err != nil {
		return nil, fmt.Errorf("install apply: %w", err)
	}
	if err := installRollbackValidServerEntry(installed); err != nil {
		return nil, err
	}
	config, err := installRollbackReadJSON(configPath)
	if err != nil {
		return nil, err
	}
	servers, err := installRollbackObject(config, "mcpServers")
	if err != nil {
		return nil, err
	}
	entry, err := installRollbackObject(servers, devinstall.ServerName)
	if err != nil {
		return nil, err
	}
	if entry["command"] != goResolution.Command || !installRollbackStringSliceEqual(entry["args"], expectedArgs) {
		return nil, fmt.Errorf("unexpected installed entry: %#v", entry)
	}
	env, err := installRollbackObject(entry, "env")
	if err != nil {
		return nil, err
	}
	if env["WINDOWS_CONTROL_MCP_PROFILE"] != "desktop-auto" || len(env) != 1 {
		return nil, fmt.Errorf("unexpected installed environment: %#v", env)
	}

	configured := devcheck.CheckClientConfig(devcheck.ClientConfigOptions{
		Root:           root,
		ConfigPath:     configPath,
		EntrypointPath: serverPath,
		Strict:         true,
	})
	if err := installRollbackConfigured(configured, "desktop-auto"); err != nil {
		return nil, fmt.Errorf("configured JSON diagnostic: %w", err)
	}

	codexConfigPath := filepath.Join(runtimeDir, "codex_config.toml")
	if err := os.WriteFile(codexConfigPath, []byte(installRollbackCodexTOML(goResolution.Command, expectedArgs, "dev-auto")), 0o600); err != nil {
		return nil, fmt.Errorf("write Codex TOML fixture: %w", err)
	}
	codexCheck := devcheck.CheckClientConfig(devcheck.ClientConfigOptions{
		Root:            root,
		Client:          "codex",
		ConfigPath:      codexConfigPath,
		EntrypointPath:  serverPath,
		ExpectedProfile: "dev-auto",
		Strict:          true,
	})
	if err := installRollbackConfigured(codexCheck, "dev-auto"); err != nil {
		return nil, fmt.Errorf("configured Codex diagnostic: %w", err)
	}
	codexTarget, err := installRollbackObject(codexCheck, "clientTarget")
	if err != nil {
		return nil, err
	}
	if err := installRollbackFields(codexTarget, map[string]any{"client": "codex", "configFormat": "codex-toml"}); err != nil {
		return nil, err
	}

	processListPath := filepath.Join(runtimeDir, "agent_session_processes.json")
	if err := installRollbackWriteJSON(processListPath, []map[string]any{
		{
			"ProcessId":       2101,
			"ParentProcessId": 2001,
			"ExecutablePath":  goResolution.Command,
			"CommandLine":     fmt.Sprintf(`%q -C %q run %s`, goResolution.Command, nativeGoDir, cliententry.RunPackage),
		},
		{
			"ProcessId":       2102,
			"ParentProcessId": 2002,
			"ExecutablePath":  `C:\Users\user\AppData\Local\Temp\go-build\windows-control-mcp-native.exe`,
			"CommandLine":     `C:\Users\user\AppData\Local\Temp\go-build\windows-control-mcp-native.exe`,
		},
	}); err != nil {
		return nil, err
	}
	agentSession := devcheck.CheckAgentSession(devcheck.AgentSessionOptions{
		Root:                root,
		Client:              "codex",
		ConfigPath:          codexConfigPath,
		EntrypointPath:      serverPath,
		ProcessListPath:     processListPath,
		ProcessPreviewLimit: 1,
		Strict:              true,
	})
	if agentSession["ok"] != true {
		return nil, fmt.Errorf("agent-session-check failed: %#v", agentSession)
	}
	currentSession, err := installRollbackObject(agentSession, "currentSession")
	if err != nil {
		return nil, err
	}
	if err := installRollbackFields(currentSession, map[string]any{
		"sessionReadinessStatus":            "client-config-ready-multiple-runtime-processes",
		"clientSurfaceVerificationRequired": true,
		"runtimeProcessStatus":              "multiple-running",
		"runtimeProcessCount":               2,
		"processPreviewLimit":               1,
		"runtimeProcessListTruncated":       true,
		"launcherProcessCount":              0,
		"launcherProcessListTruncated":      false,
		"currentSessionToolListInspected":   false,
	}); err != nil {
		return nil, fmt.Errorf("agent session evidence: %w", err)
	}
	if installRollbackSliceLen(currentSession["runtimeProcesses"]) != 1 || agentSession["warningCount"] != 1 {
		return nil, fmt.Errorf("unexpected bounded agent process evidence: %#v", agentSession)
	}
	duplicateRisk, err := installRollbackObject(currentSession, "duplicateRuntimeProcessRisk")
	if err != nil {
		return nil, err
	}
	if duplicateRisk["reviewRecommended"] != true || !installRollbackContainsField(agentSession["warnings"], "code", "duplicate_runtime_processes_observed") {
		return nil, fmt.Errorf("duplicate runtime warning missing: %#v", agentSession)
	}
	if !installRollbackContainsField(agentSession["nextActions"], "action", "review-duplicate-runtime-processes") {
		return nil, fmt.Errorf("duplicate runtime next action missing: %#v", agentSession["nextActions"])
	}

	clientToolListPath := filepath.Join(runtimeDir, "agent_session_client_tools.json")
	if err := installRollbackWriteJSON(clientToolListPath, map[string]any{
		"tools": []map[string]any{
			{"name": "mcp__windows_control_mcp__health"},
			{"name": "mcp__windows_control_mcp__capabilities_list"},
			{"name": "mcp__windows_control_mcp__provider_health"},
		},
	}); err != nil {
		return nil, err
	}
	agentSessionWithClientSurface := devcheck.CheckAgentSession(devcheck.AgentSessionOptions{
		Root:               root,
		Client:             "codex",
		ConfigPath:         codexConfigPath,
		EntrypointPath:     serverPath,
		ProcessListPath:    processListPath,
		ClientToolListPath: clientToolListPath,
		Strict:             true,
	})
	if agentSessionWithClientSurface["ok"] != true {
		return nil, fmt.Errorf("agent session client-surface check failed: %#v", agentSessionWithClientSurface)
	}
	clientSurface, err := installRollbackObject(agentSessionWithClientSurface, "currentSession")
	if err != nil {
		return nil, err
	}
	if err := installRollbackFields(clientSurface, map[string]any{
		"clientSurfaceVerificationRequired":            false,
		"currentSessionToolListInspected":              true,
		"currentSessionToolListStatus":                 "client-surface-required-tools-observed",
		"currentSessionToolListNamespaceObserved":      true,
		"currentSessionToolListObservedToolsTruncated": false,
	}); err != nil {
		return nil, fmt.Errorf("client-surface evidence: %w", err)
	}
	if !installRollbackStringSliceEqual(clientSurface["currentSessionToolListRequiredTools"], []string{"health", "capabilities.list", "provider.health"}) || installRollbackSliceLen(clientSurface["currentSessionToolListMissingTools"]) != 0 {
		return nil, fmt.Errorf("unexpected client-surface tools: %#v", clientSurface)
	}

	_, err = devinstall.Install(devinstall.InstallOptions{
		Root:           root,
		Apply:          true,
		ConfigPath:     codexConfigPath,
		EntrypointPath: serverPath,
		BackupDir:      backupDir,
	})
	if err == nil || !strings.Contains(err.Error(), "writes mcpServers JSON only") {
		return nil, fmt.Errorf("Codex install refusal error=%v", err)
	}

	legacyFullAutoPath := filepath.Join(runtimeDir, "legacy_full_auto.json")
	if err := installRollbackWriteClientConfig(legacyFullAutoPath, goResolution.Command, expectedArgs, map[string]any{"WINDOWS_CONTROL_MCP_PROFILE": "full-auto"}); err != nil {
		return nil, err
	}
	legacyFullAuto := devcheck.CheckClientConfig(devcheck.ClientConfigOptions{Root: root, ConfigPath: legacyFullAutoPath, EntrypointPath: serverPath, ExpectedProfile: "dev-auto", Strict: true})
	if err := installRollbackConfigured(legacyFullAuto, "dev-auto"); err != nil || legacyFullAuto["trustedFullAuto"] != true {
		return nil, fmt.Errorf("legacy full-auto diagnostic: result=%#v err=%v", legacyFullAuto, err)
	}

	trustedFullAutoPath := filepath.Join(runtimeDir, "trusted_full_auto.json")
	if err := installRollbackWriteClientConfig(trustedFullAutoPath, goResolution.Command, expectedArgs, map[string]any{"WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO": "1"}); err != nil {
		return nil, err
	}
	trustedFullAuto := devcheck.CheckClientConfig(devcheck.ClientConfigOptions{Root: root, ConfigPath: trustedFullAutoPath, EntrypointPath: serverPath, ExpectedProfile: "dev-auto", Strict: true})
	if err := installRollbackConfigured(trustedFullAuto, "dev-auto"); err != nil || trustedFullAuto["trustedFullAuto"] != true {
		return nil, fmt.Errorf("trusted full-auto diagnostic: result=%#v err=%v", trustedFullAuto, err)
	}

	if err := installRollbackWithPath(runtimeDir, func() error {
		result := devcheck.CheckClientConfig(devcheck.ClientConfigOptions{Root: root, ConfigPath: configPath, EntrypointPath: serverPath, Strict: true})
		return assertStrictFailure(result, "go-command-unresolved", []string{"go_command_unresolved"}, []string{"fix-go-path"})
	}); err != nil {
		return nil, err
	}
	if err := assertStrictFailure(
		devcheck.CheckClientConfig(devcheck.ClientConfigOptions{Root: root, ConfigPath: configPath, EntrypointPath: serverPath, ExpectedProfile: "dev-auto", Strict: true}),
		"entry-invalid", []string{"profile_mismatch"}, []string{"reinstall-client-config"},
	); err != nil {
		return nil, err
	}
	if err := assertStrictFailure(
		devcheck.CheckClientConfig(devcheck.ClientConfigOptions{Root: root, ConfigPath: filepath.Join(runtimeDir, "missing", "client.json"), EntrypointPath: serverPath, Strict: true}),
		"missing-config", []string{"config_missing"}, []string{"install-client-config"},
	); err != nil {
		return nil, err
	}

	oldOpenClawPath := filepath.Join("G:", "dev", "workspaces", "openclaw")
	staleConfigPath := filepath.Join(runtimeDir, "stale.json")
	if err := installRollbackWriteClientEntry(staleConfigPath, map[string]any{
		"command": "node",
		"args":    []string{filepath.Join(oldOpenClawPath, "packages", "mcp", "dist", "src", "server.js")},
		"env":     map[string]any{"WINDOWS_CONTROL_MCP_PROFILE": "desktop-auto"},
	}); err != nil {
		return nil, err
	}
	stale := devcheck.CheckClientConfig(devcheck.ClientConfigOptions{Root: root, ConfigPath: staleConfigPath, EntrypointPath: serverPath, Strict: true})
	if err := assertStrictFailure(stale, "entry-invalid", []string{"old_client_source_path"}, []string{"reinstall-client-config"}); err != nil || stale["clientConfigHasOldOpenClawPath"] != true {
		return nil, fmt.Errorf("stale config diagnostic: result=%#v err=%v", stale, err)
	}

	missingEntryPath := filepath.Join(runtimeDir, "missing_entry.json")
	if err := installRollbackWriteJSON(missingEntryPath, map[string]any{"mcpServers": map[string]any{}}); err != nil {
		return nil, err
	}
	if err := assertStrictFailure(
		devcheck.CheckClientConfig(devcheck.ClientConfigOptions{Root: root, ConfigPath: missingEntryPath, EntrypointPath: serverPath, Strict: true}),
		"missing-entry", []string{"entry_missing"}, []string{"install-client-config"},
	); err != nil {
		return nil, err
	}
	invalidConfigPath := filepath.Join(runtimeDir, "invalid.json")
	if err := os.WriteFile(invalidConfigPath, []byte("{ invalid-json"), 0o600); err != nil {
		return nil, err
	}
	if err := assertStrictFailure(
		devcheck.CheckClientConfig(devcheck.ClientConfigOptions{Root: root, ConfigPath: invalidConfigPath, EntrypointPath: serverPath, Strict: true}),
		"parse-error", []string{"config_parse_failed"}, nil,
	); err != nil {
		return nil, err
	}

	invalidProfilePath := filepath.Join(runtimeDir, "invalid_profile.json")
	if err := installRollbackWriteClientConfig(invalidProfilePath, goResolution.Command, expectedArgs, map[string]any{"WINDOWS_CONTROL_MCP_PROFILE": "manual"}); err != nil {
		return nil, err
	}
	if err := assertStrictFailure(
		devcheck.CheckClientConfig(devcheck.ClientConfigOptions{Root: root, ConfigPath: invalidProfilePath, EntrypointPath: serverPath, Strict: true}),
		"entry-invalid", []string{"profile_invalid"}, []string{"reinstall-client-config"},
	); err != nil {
		return nil, err
	}

	missingExpectedServerPath := filepath.Join(runtimeDir, "missing", "native", "go", "cmd", "windows-control-mcp-native", "main.go")
	if err := assertStrictFailure(
		devcheck.CheckClientConfig(devcheck.ClientConfigOptions{Root: root, ConfigPath: configPath, EntrypointPath: missingExpectedServerPath, Strict: true}),
		"entry-invalid", []string{"server_missing", "server_path_mismatch"}, []string{"restore-go-entrypoint", "reinstall-client-config"},
	); err != nil {
		return nil, err
	}
	missingEntryPaths, err := cliententry.ResolvePaths(root, missingExpectedServerPath)
	if err != nil {
		return nil, err
	}
	missingExpectedArgs := cliententry.CommandArgs(missingEntryPaths.NativeGoDir)
	missingServerConfigPath := filepath.Join(runtimeDir, "missing_server.json")
	if err := installRollbackWriteClientConfig(missingServerConfigPath, goResolution.Command, missingExpectedArgs, map[string]any{"WINDOWS_CONTROL_MCP_PROFILE": "desktop-auto"}); err != nil {
		return nil, err
	}
	if err := assertStrictFailure(
		devcheck.CheckClientConfig(devcheck.ClientConfigOptions{Root: root, ConfigPath: missingServerConfigPath, EntrypointPath: missingExpectedServerPath, Strict: true}),
		"server-missing", []string{"server_missing"}, []string{"restore-go-entrypoint"},
	); err != nil {
		return nil, err
	}

	invalidServerPath := filepath.Join(runtimeDir, "invalid", "native", "go", "cmd", "windows-control-mcp-native", "main.go")
	if err := os.MkdirAll(filepath.Dir(invalidServerPath), 0o755); err != nil {
		return nil, err
	}
	if err := os.WriteFile(invalidServerPath, []byte("package main\n"), 0o600); err != nil {
		return nil, err
	}
	invalidInstallConfigPath := filepath.Join(runtimeDir, "invalid_install.json")
	_, invalidInstallErr := devinstall.Install(devinstall.InstallOptions{Root: root, Apply: true, ConfigPath: invalidInstallConfigPath, EntrypointPath: invalidServerPath, BackupDir: backupDir})
	if invalidInstallErr == nil || !strings.Contains(invalidInstallErr.Error(), "not a runnable stdio server") {
		return nil, fmt.Errorf("invalid entrypoint install error=%v", invalidInstallErr)
	}
	if _, statErr := os.Stat(invalidInstallConfigPath); !os.IsNotExist(statErr) {
		return nil, fmt.Errorf("invalid entrypoint install created config: %v", statErr)
	}
	invalidEntryPaths, err := cliententry.ResolvePaths(root, invalidServerPath)
	if err != nil {
		return nil, err
	}
	invalidServerConfigPath := filepath.Join(runtimeDir, "invalid_server.json")
	if err := installRollbackWriteClientConfig(invalidServerConfigPath, goResolution.Command, cliententry.CommandArgs(invalidEntryPaths.NativeGoDir), map[string]any{"WINDOWS_CONTROL_MCP_PROFILE": "desktop-auto"}); err != nil {
		return nil, err
	}
	invalidServer := devcheck.CheckClientConfig(devcheck.ClientConfigOptions{Root: root, ConfigPath: invalidServerConfigPath, EntrypointPath: invalidServerPath, Strict: true})
	if err := assertStrictFailure(invalidServer, "server-entry-invalid", []string{"server_entry_invalid"}, []string{"restore-go-entrypoint"}); err != nil {
		return nil, err
	}
	invalidServerEntry, err := installRollbackObject(invalidServer, "serverEntry")
	if err != nil {
		return nil, err
	}
	if invalidServerEntry["exists"] != true || invalidServerEntry["valid"] != false || !installRollbackStringSliceContains(invalidServerEntry["missingMarkers"], "mcpStdioServer") {
		return nil, fmt.Errorf("invalid server entry evidence changed: %#v", invalidServerEntry)
	}

	uninstalled, err := devinstall.Uninstall(devinstall.UninstallOptions{
		Root:       root,
		Apply:      true,
		ConfigPath: configPath,
		BackupDir:  backupDir,
	})
	if err != nil {
		return nil, fmt.Errorf("uninstall apply: %w", err)
	}
	if err := installRollbackFields(uninstalled, map[string]any{"ok": true, "changed": true, "dryRun": false}); err != nil {
		return nil, err
	}
	after, err := installRollbackReadJSON(configPath)
	if err != nil {
		return nil, err
	}
	afterServers, err := installRollbackObject(after, "mcpServers")
	if err != nil {
		return nil, err
	}
	if _, present := afterServers[devinstall.ServerName]; present {
		return nil, fmt.Errorf("uninstall retained %s entry", devinstall.ServerName)
	}

	return map[string]any{
		"step":            "install-rollback-smoke-ok",
		"runtime":         "go",
		"configStatus":    configured["configStatus"],
		"diagnosticCases": 12,
	}, nil
}

func installRollbackConfigured(result map[string]any, profile string) error {
	if err := installRollbackFields(result, map[string]any{
		"ok":                   true,
		"configStatus":         "configured",
		"hasWindowsControlMcp": true,
		"automationProfile":    profile,
		"issueCount":           0,
		"nextActionCount":      0,
	}); err != nil {
		return err
	}
	serverEntry, err := installRollbackObject(result, "serverEntry")
	if err != nil {
		return err
	}
	if serverEntry["valid"] != true || installRollbackSliceLen(serverEntry["missingMarkers"]) != 0 {
		return fmt.Errorf("server entry is not valid: %#v", serverEntry)
	}
	observedEntry, err := installRollbackObject(result, "observedEntry")
	if err != nil {
		return err
	}
	if observedEntry["automationProfile"] != profile {
		return fmt.Errorf("observed profile=%v, want %s", observedEntry["automationProfile"], profile)
	}
	return nil
}

func assertStrictFailure(result map[string]any, configStatus string, issueCodes []string, nextActions []string) error {
	if result["strict"] != true || result["ok"] != false || result["configStatus"] != configStatus {
		return fmt.Errorf("strict diagnostic status changed: %#v", result)
	}
	for _, code := range issueCodes {
		if !installRollbackContainsField(result["issues"], "code", code) {
			return fmt.Errorf("strict diagnostic missing issue %s: %#v", code, result["issues"])
		}
	}
	for _, action := range nextActions {
		if !installRollbackContainsField(result["nextActions"], "action", action) {
			return fmt.Errorf("strict diagnostic missing action %s: %#v", action, result["nextActions"])
		}
	}
	return nil
}

func installRollbackValidServerEntry(result map[string]any) error {
	serverEntry, err := installRollbackObject(result, "serverEntry")
	if err != nil {
		return err
	}
	if serverEntry["valid"] != true || installRollbackSliceLen(serverEntry["missingMarkers"]) != 0 {
		return fmt.Errorf("serverEntry is invalid: %#v", serverEntry)
	}
	return nil
}

func installRollbackFields(object map[string]any, expected map[string]any) error {
	for field, want := range expected {
		if !reflect.DeepEqual(object[field], want) {
			return fmt.Errorf("%s=%#v, want %#v", field, object[field], want)
		}
	}
	return nil
}

func installRollbackObject(object map[string]any, key string) (map[string]any, error) {
	value, ok := object[key].(map[string]any)
	if !ok {
		return nil, fmt.Errorf("%s=%#v, want object", key, object[key])
	}
	return value, nil
}

func installRollbackSliceLen(value any) int {
	if value == nil {
		return 0
	}
	reflected := reflect.ValueOf(value)
	if reflected.Kind() != reflect.Slice && reflected.Kind() != reflect.Array {
		return -1
	}
	return reflected.Len()
}

func installRollbackContainsField(value any, field string, expected any) bool {
	reflected := reflect.ValueOf(value)
	if reflected.Kind() != reflect.Slice && reflected.Kind() != reflect.Array {
		return false
	}
	for index := 0; index < reflected.Len(); index++ {
		item := reflected.Index(index)
		if item.Kind() == reflect.Interface {
			item = item.Elem()
		}
		if item.Kind() != reflect.Map {
			continue
		}
		for _, key := range item.MapKeys() {
			if fmt.Sprint(key.Interface()) != field {
				continue
			}
			if reflect.DeepEqual(item.MapIndex(key).Interface(), expected) {
				return true
			}
		}
	}
	return false
}

func installRollbackStringSliceEqual(value any, expected []string) bool {
	reflected := reflect.ValueOf(value)
	if reflected.Kind() != reflect.Slice && reflected.Kind() != reflect.Array {
		return false
	}
	if reflected.Len() != len(expected) {
		return false
	}
	for index, want := range expected {
		if fmt.Sprint(reflected.Index(index).Interface()) != want {
			return false
		}
	}
	return true
}

func installRollbackStringSliceContains(value any, expected string) bool {
	reflected := reflect.ValueOf(value)
	if reflected.Kind() != reflect.Slice && reflected.Kind() != reflect.Array {
		return false
	}
	for index := 0; index < reflected.Len(); index++ {
		if fmt.Sprint(reflected.Index(index).Interface()) == expected {
			return true
		}
	}
	return false
}

func installRollbackReadJSON(path string) (map[string]any, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return nil, fmt.Errorf("read %s: %w", path, err)
	}
	value := map[string]any{}
	if err := json.Unmarshal(data, &value); err != nil {
		return nil, fmt.Errorf("parse %s: %w", path, err)
	}
	return value, nil
}

func installRollbackWriteJSON(path string, value any) error {
	data, err := json.Marshal(value)
	if err != nil {
		return fmt.Errorf("marshal %s: %w", path, err)
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return fmt.Errorf("create parent for %s: %w", path, err)
	}
	if err := os.WriteFile(path, data, 0o600); err != nil {
		return fmt.Errorf("write %s: %w", path, err)
	}
	return nil
}

func installRollbackWriteClientConfig(path string, command string, args []string, env map[string]any) error {
	return installRollbackWriteClientEntry(path, map[string]any{
		"command": command,
		"args":    args,
		"env":     env,
	})
}

func installRollbackWriteClientEntry(path string, entry map[string]any) error {
	return installRollbackWriteJSON(path, map[string]any{
		"mcpServers": map[string]any{devinstall.ServerName: entry},
	})
}

func installRollbackCodexTOML(command string, args []string, profile string) string {
	quotedArgs := make([]string, 0, len(args))
	for _, arg := range args {
		quotedArgs = append(quotedArgs, installRollbackTOMLQuote(arg))
	}
	return fmt.Sprintf("[mcp_servers.windows-control-mcp]\ntype = 'stdio'\ncommand = %s\nargs = [%s]\n\n[mcp_servers.windows-control-mcp.env]\nWINDOWS_CONTROL_MCP_PROFILE = %s\n", installRollbackTOMLQuote(command), strings.Join(quotedArgs, ", "), installRollbackTOMLQuote(profile))
}

func installRollbackTOMLQuote(value string) string {
	return "'" + strings.ReplaceAll(value, "'", "''") + "'"
}

func installRollbackWithPath(path string, run func() error) error {
	originalPath, present := os.LookupEnv("PATH")
	if err := os.Setenv("PATH", path); err != nil {
		return fmt.Errorf("set temporary PATH: %w", err)
	}
	defer func() {
		if present {
			_ = os.Setenv("PATH", originalPath)
		} else {
			_ = os.Unsetenv("PATH")
		}
	}()
	return run()
}
