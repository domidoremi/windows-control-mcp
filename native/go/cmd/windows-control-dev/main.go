package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"os"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/devcheck"
)

func main() {
	if len(os.Args) < 2 {
		printUsage()
		os.Exit(2)
	}

	switch os.Args[1] {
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
	case "-h", "--help", "help":
		printUsage()
		os.Exit(0)
	default:
		fmt.Fprintf(os.Stderr, "unknown command: %s\n", os.Args[1])
		printUsage()
		os.Exit(2)
	}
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

func printUsage() {
	fmt.Fprintln(os.Stderr, "usage:")
	fmt.Fprintln(os.Stderr, "  windows-control-dev workspace-check [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev publication-check [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev smoke-contract-check [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev workflow-recovery-contract-check [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev provider-host-contract-check [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev install-diagnostics-contract-check [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev agent-readiness-check [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-dev script-reference-check [--root <repo-root>]")
}
