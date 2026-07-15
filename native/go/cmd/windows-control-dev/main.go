package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"os"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/devcheck"
	"github.com/domidoremi/windows-control-mcp/native-go/internal/devinstall"
)

func main() {
	if len(os.Args) < 2 {
		printUsage()
		os.Exit(2)
	}

	switch os.Args[1] {
	case "install-client":
		os.Exit(runInstallClient(os.Args[2:]))
	case "uninstall-client":
		os.Exit(runUninstallClient(os.Args[2:]))
	case "workspace-check":
		os.Exit(runWorkspaceCheck(os.Args[2:]))
	case "publication-check":
		os.Exit(runPublicationCheck(os.Args[2:]))
	case "smoke-contract-check":
		os.Exit(runSmokeContractCheck(os.Args[2:]))
	case "workflow-recovery-contract-check":
		os.Exit(runWorkflowRecoveryContractCheck(os.Args[2:]))
	case "provider-host-contract-check":
		os.Exit(runProviderHostContractCheck(os.Args[2:]))
	case "install-diagnostics-contract-check":
		os.Exit(runInstallDiagnosticsContractCheck(os.Args[2:]))
	case "agent-readiness-check":
		os.Exit(runAgentReadinessCheck(os.Args[2:]))
	case "script-reference-check":
		os.Exit(runScriptReferenceCheck(os.Args[2:]))
	case "client-config-check":
		os.Exit(runClientConfigCheck(os.Args[2:]))
	case "validation-matrix-check":
		os.Exit(runValidationMatrixCheck(os.Args[2:]))
	case "readme-command-check":
		os.Exit(runReadmeCommandCheck(os.Args[2:]))
	case "agent-session-check":
		os.Exit(runAgentSessionCheck(os.Args[2:]))
	case "agent-lifecycle-smoke":
		os.Exit(runAgentLifecycleSmoke(os.Args[2:]))
	case "task":
		os.Exit(runTask(os.Args[2:]))
	case "-h", "--help", "help":
		printUsage()
		os.Exit(0)
	default:
		fmt.Fprintf(os.Stderr, "unknown command: %s\n", os.Args[1])
		printUsage()
		os.Exit(2)
	}
}

func runInstallClient(args []string) int {
	flags := flag.NewFlagSet("install-client", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root")
	apply := false
	profile := "desktop-auto"
	configPath := ""
	entrypointPath := ""
	backupDir := ""
	flags.BoolVar(&apply, "apply", apply, "write the client config")
	flags.BoolVar(&apply, "Apply", apply, "apply alias")
	flags.StringVar(&profile, "profile", profile, "automation profile")
	flags.StringVar(&profile, "Profile", profile, "profile alias")
	flags.StringVar(&configPath, "config-path", configPath, "client config path")
	flags.StringVar(&configPath, "ConfigPath", configPath, "client config path alias")
	flags.StringVar(&entrypointPath, "entrypoint-path", entrypointPath, "native Go main.go entrypoint path")
	flags.StringVar(&entrypointPath, "server-path", entrypointPath, "entrypoint path compatibility alias")
	flags.StringVar(&entrypointPath, "ServerPath", entrypointPath, "entrypoint path compatibility alias")
	flags.StringVar(&backupDir, "backup-dir", backupDir, "client config backup directory")
	if err := flags.Parse(discardArgumentSeparators(args)); err != nil {
		return 2
	}
	if flags.NArg() != 0 {
		fmt.Fprintln(os.Stderr, "install-client does not accept positional arguments")
		return 2
	}
	result, err := devinstall.Install(devinstall.InstallOptions{
		Root:           *root,
		Apply:          apply,
		Profile:        profile,
		ConfigPath:     configPath,
		EntrypointPath: entrypointPath,
		BackupDir:      backupDir,
	})
	if err != nil {
		fmt.Fprintf(os.Stderr, "install-client: %v\n", err)
		return 1
	}
	if err := json.NewEncoder(os.Stdout).Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode install-client result: %v\n", err)
		return 2
	}
	return 0
}

func runUninstallClient(args []string) int {
	flags := flag.NewFlagSet("uninstall-client", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root")
	apply := false
	configPath := ""
	backupDir := ""
	flags.BoolVar(&apply, "apply", apply, "write the client config")
	flags.BoolVar(&apply, "Apply", apply, "apply alias")
	flags.StringVar(&configPath, "config-path", configPath, "client config path")
	flags.StringVar(&configPath, "ConfigPath", configPath, "client config path alias")
	flags.StringVar(&backupDir, "backup-dir", backupDir, "client config backup directory")
	if err := flags.Parse(discardArgumentSeparators(args)); err != nil {
		return 2
	}
	if flags.NArg() != 0 {
		fmt.Fprintln(os.Stderr, "uninstall-client does not accept positional arguments")
		return 2
	}
	result, err := devinstall.Uninstall(devinstall.UninstallOptions{
		Root:       *root,
		Apply:      apply,
		ConfigPath: configPath,
		BackupDir:  backupDir,
	})
	if err != nil {
		fmt.Fprintf(os.Stderr, "uninstall-client: %v\n", err)
		return 1
	}
	if err := json.NewEncoder(os.Stdout).Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode uninstall-client result: %v\n", err)
		return 2
	}
	return 0
}

func runWorkspaceCheck(args []string) int {
	flags := flag.NewFlagSet("workspace-check", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root to validate")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	result := devcheck.CheckWorkspace(*root)
	encoder := json.NewEncoder(os.Stdout)
	if err := encoder.Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode workspace-check result: %v\n", err)
		return 2
	}
	if !result.OK {
		return 1
	}
	return 0
}

func runPublicationCheck(args []string) int {
	flags := flag.NewFlagSet("publication-check", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root to validate")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	result := devcheck.CheckPublication(*root)
	encoder := json.NewEncoder(os.Stdout)
	if err := encoder.Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode publication-check result: %v\n", err)
		return 2
	}
	if !result.OK {
		return 1
	}
	return 0
}

func runSmokeContractCheck(args []string) int {
	flags := flag.NewFlagSet("smoke-contract-check", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root to validate")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	result := devcheck.CheckSmokeContract(*root)
	encoder := json.NewEncoder(os.Stdout)
	if err := encoder.Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode smoke-contract-check result: %v\n", err)
		return 2
	}
	if !result.OK {
		return 1
	}
	return 0
}

func runWorkflowRecoveryContractCheck(args []string) int {
	flags := flag.NewFlagSet("workflow-recovery-contract-check", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root to validate")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	result := devcheck.CheckWorkflowRecoveryContract(*root)
	encoder := json.NewEncoder(os.Stdout)
	if err := encoder.Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode workflow-recovery-contract-check result: %v\n", err)
		return 2
	}
	if !result.OK {
		return 1
	}
	return 0
}

func runProviderHostContractCheck(args []string) int {
	flags := flag.NewFlagSet("provider-host-contract-check", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root to validate")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	result := devcheck.CheckProviderHostContract(*root)
	encoder := json.NewEncoder(os.Stdout)
	if err := encoder.Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode provider-host-contract-check result: %v\n", err)
		return 2
	}
	if !result.OK {
		return 1
	}
	return 0
}

func runInstallDiagnosticsContractCheck(args []string) int {
	flags := flag.NewFlagSet("install-diagnostics-contract-check", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root to validate")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	result := devcheck.CheckInstallDiagnosticsContract(*root)
	encoder := json.NewEncoder(os.Stdout)
	if err := encoder.Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode install-diagnostics-contract-check result: %v\n", err)
		return 2
	}
	if !result.OK {
		return 1
	}
	return 0
}

func runAgentReadinessCheck(args []string) int {
	flags := flag.NewFlagSet("agent-readiness-check", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root to validate")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	result := devcheck.CheckAgentReadiness(*root)
	encoder := json.NewEncoder(os.Stdout)
	if err := encoder.Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode agent-readiness-check result: %v\n", err)
		return 2
	}
	if !result.OK {
		return 1
	}
	return 0
}

func runScriptReferenceCheck(args []string) int {
	flags := flag.NewFlagSet("script-reference-check", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root to validate")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	result := devcheck.CheckScriptReferences(*root)
	encoder := json.NewEncoder(os.Stdout)
	if err := encoder.Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode script-reference-check result: %v\n", err)
		return 2
	}
	if !result.OK {
		return 1
	}
	return 0
}

func runClientConfigCheck(args []string) int {
	flags := flag.NewFlagSet("client-config-check", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root to validate")
	client := "auto"
	configPath := ""
	entrypointPath := ""
	expectedProfile := ""
	strict := false
	flags.StringVar(&client, "client", client, "client target: auto, codex, or custom JSON config")
	flags.StringVar(&client, "Client", client, "client target alias")
	flags.StringVar(&configPath, "config-path", configPath, "client config path")
	flags.StringVar(&configPath, "ConfigPath", configPath, "client config path alias")
	flags.StringVar(&entrypointPath, "entrypoint-path", entrypointPath, "native Go main.go entrypoint path")
	flags.StringVar(&entrypointPath, "server-path", entrypointPath, "entrypoint path compatibility alias")
	flags.StringVar(&entrypointPath, "ServerPath", entrypointPath, "entrypoint path compatibility alias")
	flags.StringVar(&expectedProfile, "expected-profile", expectedProfile, "expected WINDOWS_CONTROL_MCP_PROFILE")
	flags.StringVar(&expectedProfile, "ExpectedProfile", expectedProfile, "expected profile alias")
	flags.BoolVar(&strict, "strict", strict, "exit 1 when the client config is not OK")
	flags.BoolVar(&strict, "Strict", strict, "strict alias")
	if err := flags.Parse(discardArgumentSeparators(args)); err != nil {
		return 2
	}
	result := devcheck.CheckClientConfig(devcheck.ClientConfigOptions{
		Root:            *root,
		Client:          client,
		ConfigPath:      configPath,
		EntrypointPath:  entrypointPath,
		Strict:          strict,
		ExpectedProfile: expectedProfile,
	})
	encoder := json.NewEncoder(os.Stdout)
	if err := encoder.Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode client-config-check result: %v\n", err)
		return 2
	}
	if strict && result["ok"] != true {
		return 1
	}
	return 0
}

func discardArgumentSeparators(args []string) []string {
	filtered := make([]string, 0, len(args))
	for _, arg := range args {
		if arg != "--" {
			filtered = append(filtered, arg)
		}
	}
	return filtered
}

func runValidationMatrixCheck(args []string) int {
	flags := flag.NewFlagSet("validation-matrix-check", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root to validate")
	packageJSONPath := flags.String("package-json-path", "", "package.json path")
	phase := flags.String("phase", "", "validation phase to select")
	allowResource := flags.String("allow-resource", "low", "maximum allowed resource class")
	selfStatePath := flags.String("self-state-path", "", "Codex self-state JSON path")
	run := flags.Bool("run", false, "run the selected phase")
	runAll := flags.Bool("run-all", false, "run all phases serially")
	describe := flags.Bool("describe", false, "describe the matrix without validation gates")
	if err := flags.Parse(discardArgumentSeparators(args)); err != nil {
		return 2
	}
	result := devcheck.CheckValidationMatrix(devcheck.ValidationMatrixOptions{
		Root:            *root,
		PackageJSONPath: *packageJSONPath,
		Phase:           *phase,
		Run:             *run,
		RunAll:          *runAll,
		Describe:        *describe,
		AllowResource:   *allowResource,
		SelfStatePath:   *selfStatePath,
	})
	encoder := json.NewEncoder(os.Stdout)
	if err := encoder.Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode validation-matrix-check result: %v\n", err)
		return 2
	}
	if result["ok"] != true {
		return 1
	}
	return 0
}

func runReadmeCommandCheck(args []string) int {
	flags := flag.NewFlagSet("readme-command-check", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root to validate")
	if err := flags.Parse(discardArgumentSeparators(args)); err != nil {
		return 2
	}
	result := devcheck.CheckReadmeCommands(devcheck.ReadmeCommandOptions{Root: *root})
	encoder := json.NewEncoder(os.Stdout)
	if err := encoder.Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode readme-command-check result: %v\n", err)
		return 2
	}
	if result["ok"] != true {
		return 1
	}
	return 0
}

func runAgentSessionCheck(args []string) int {
	flags := flag.NewFlagSet("agent-session-check", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root to validate")
	client := flags.String("client", "codex", "client target to inspect")
	configPath := flags.String("config-path", "", "client config path")
	entrypointPath := flags.String("entrypoint-path", "", "expected native Go main.go entrypoint path")
	serverPath := flags.String("server-path", "", "entrypoint path compatibility alias")
	checkerOutputPath := flags.String("checker-output-json", "", "precomputed client-config diagnostic JSON")
	processListPath := flags.String("process-list-json", "", "process list evidence JSON")
	clientToolListPath := flags.String("client-tool-list-json", "", "client tool-list evidence JSON")
	processPreviewLimit := flags.Int("process-preview-limit", 8, "maximum process previews to include")
	strict := flags.Bool("strict", false, "return non-zero when diagnostics are not ok")
	requireRunning := flags.Bool("require-running", false, "require an observed runtime process")
	if err := flags.Parse(discardArgumentSeparators(args)); err != nil {
		return 2
	}
	result := devcheck.CheckAgentSession(devcheck.AgentSessionOptions{
		Root:                *root,
		Client:              *client,
		ConfigPath:          *configPath,
		EntrypointPath:      *entrypointPath,
		ServerPath:          *serverPath,
		CheckerOutputPath:   *checkerOutputPath,
		ProcessListPath:     *processListPath,
		ClientToolListPath:  *clientToolListPath,
		ProcessPreviewLimit: *processPreviewLimit,
		Strict:              *strict,
		RequireRunning:      *requireRunning,
	})
	encoder := json.NewEncoder(os.Stdout)
	if err := encoder.Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode agent-session-check result: %v\n", err)
		return 2
	}
	if result["ok"] != true && (*strict || *requireRunning) {
		return 1
	}
	return 0
}

func runAgentLifecycleSmoke(args []string) int {
	flags := flag.NewFlagSet("agent-lifecycle-smoke", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root containing native/go")
	if err := flags.Parse(discardArgumentSeparators(args)); err != nil {
		return 2
	}
	result, err := devcheck.RunAgentLifecycleSmoke(devcheck.AgentLifecycleSmokeOptions{Root: *root})
	if err != nil {
		fmt.Fprintf(os.Stderr, "agent-lifecycle-smoke: %v\n", err)
		return 1
	}
	encoder := json.NewEncoder(os.Stdout)
	if err := encoder.Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode agent-lifecycle-smoke result: %v\n", err)
		return 2
	}
	return 0
}

func runTask(args []string) int {
	flags := flag.NewFlagSet("task", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root")
	list := flags.Bool("list", false, "list registered tasks")
	if err := flags.Parse(discardArgumentSeparators(args)); err != nil {
		return 2
	}
	if *list {
		if flags.NArg() != 0 {
			fmt.Fprintln(os.Stderr, "task --list does not accept positional arguments")
			return 2
		}
		if err := json.NewEncoder(os.Stdout).Encode(devcheck.DefaultTaskDefinitions()); err != nil {
			fmt.Fprintf(os.Stderr, "encode task list: %v\n", err)
			return 2
		}
		return 0
	}
	if flags.NArg() == 0 {
		fmt.Fprintln(os.Stderr, "task requires a task id")
		return 2
	}
	result, err := devcheck.RunTask(*root, flags.Arg(0), flags.Args()[1:], os.Stdout, os.Stderr)
	if err != nil {
		fmt.Fprintf(os.Stderr, "task %s: %v\n", flags.Arg(0), err)
	}
	return result.Status
}

func printUsage() {
	fmt.Fprintln(os.Stderr, "usage:")
	fmt.Fprintln(os.Stderr, "  windows-control-dev install-client [--root <repo-root>] [--apply] [--profile <profile>] [--config-path <path>] [--entrypoint-path <main.go>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev uninstall-client [--root <repo-root>] [--apply] [--config-path <path>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev workspace-check [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev publication-check [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev smoke-contract-check [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev workflow-recovery-contract-check [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev provider-host-contract-check [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev install-diagnostics-contract-check [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev agent-readiness-check [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev script-reference-check [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev client-config-check [--root <repo-root>] [--client <auto|codex>] [--config-path <path>] [--entrypoint-path <main.go>] [--expected-profile <profile>] [--strict]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev validation-matrix-check [--root <repo-root>] [--phase <phase>] [--run] [--run-all] [--allow-resource <low|medium|high>] [--self-state-path <path>] [--describe]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev readme-command-check [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev agent-session-check [--root <repo-root>] [--client <client>] [--config-path <path>] [--entrypoint-path <main.go>] [--checker-output-json <path>] [--process-list-json <path>] [--client-tool-list-json <path>] [--process-preview-limit <n>] [--strict] [--require-running]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev agent-lifecycle-smoke [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev task [--root <repo-root>] <task-id> [-- <task-args>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev task --list")
}
