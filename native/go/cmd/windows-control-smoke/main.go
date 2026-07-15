package main

import (
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"strings"
	"time"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/devcheck"
	"github.com/domidoremi/windows-control-mcp/native-go/internal/smoke"
)

func main() {
	if len(os.Args) < 2 {
		printUsage()
		os.Exit(2)
	}
	switch os.Args[1] {
	case "core":
		os.Exit(runCore(os.Args[2:]))
	case "native-go":
		os.Exit(runNativeGo(os.Args[2:]))
	case "install-rollback":
		os.Exit(runInstallRollback(os.Args[2:]))
	case "maa-native-health":
		os.Exit(runMaaNativeHealth(os.Args[2:]))
	case "maa-provider":
		os.Exit(runMaaProvider(os.Args[2:]))
	case "optional":
		os.Exit(runOptional(os.Args[2:]))
	case "maa-native-win32":
		os.Exit(runMaaNativeWin32(os.Args[2:]))
	case "minimized-window":
		os.Exit(runMinimizedWindow(os.Args[2:]))
	case "uia-action":
		os.Exit(runUIAAction(os.Args[2:]))
	case "performance":
		os.Exit(runPerformance(os.Args[2:]))
	case "dom-provider":
		os.Exit(runDOMProvider(os.Args[2:]))
	case "desktop-diagnostics":
		os.Exit(runDesktopDiagnostics(os.Args[2:]))
	case "fixture-window":
		os.Exit(runFixtureWindow(os.Args[2:]))
	case "echo":
		fmt.Fprintln(os.Stdout, strings.Join(os.Args[2:], " "))
		os.Exit(0)
	case "-h", "--help", "help":
		printUsage()
		os.Exit(0)
	default:
		fmt.Fprintf(os.Stderr, "unknown smoke command: %s\n", os.Args[1])
		printUsage()
		os.Exit(2)
	}
}

func runInstallRollback(args []string) int {
	flags := flag.NewFlagSet("install-rollback", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root containing native/go")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	if flags.NArg() != 0 {
		fmt.Fprintln(os.Stderr, "install-rollback does not accept positional arguments")
		return 2
	}
	result, err := smoke.RunInstallRollback(*root)
	if err != nil {
		fmt.Fprintf(os.Stderr, "install-rollback: %v\n", err)
		return 1
	}
	if err := json.NewEncoder(os.Stdout).Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode install rollback result: %v\n", err)
		return 2
	}
	return 0
}

func runNativeGo(args []string) int {
	flags := flag.NewFlagSet("native-go", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root containing native/go")
	timeout := flags.Duration("timeout", 4*time.Minute, "overall smoke timeout")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	if flags.NArg() != 0 {
		fmt.Fprintln(os.Stderr, "native-go does not accept positional arguments")
		return 2
	}
	smokeExecutable, err := os.Executable()
	if err != nil {
		fmt.Fprintf(os.Stderr, "resolve smoke executable: %v\n", err)
		return 1
	}
	ctx, cancel := context.WithTimeout(context.Background(), *timeout)
	defer cancel()
	result, err := smoke.RunNativeGo(ctx, *root, smokeExecutable)
	if err != nil {
		fmt.Fprintf(os.Stderr, "native-go: %v\n", err)
		return 1
	}
	if err := json.NewEncoder(os.Stdout).Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode native Go smoke result: %v\n", err)
		return 2
	}
	return 0
}

func runCore(args []string) int {
	flags := flag.NewFlagSet("core", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root containing native/go")
	timeout := flags.Duration("timeout", 4*time.Minute, "overall smoke timeout")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	if flags.NArg() != 0 {
		fmt.Fprintln(os.Stderr, "core does not accept positional arguments")
		return 2
	}
	smokeExecutable, err := os.Executable()
	if err != nil {
		fmt.Fprintf(os.Stderr, "resolve smoke executable: %v\n", err)
		return 1
	}
	ctx, cancel := context.WithTimeout(context.Background(), *timeout)
	defer cancel()
	events, err := smoke.RunCore(ctx, *root, smokeExecutable)
	if err != nil {
		fmt.Fprintf(os.Stderr, "core: %v\n", err)
		return 1
	}
	encoder := json.NewEncoder(os.Stdout)
	for _, event := range events {
		if err := encoder.Encode(event); err != nil {
			fmt.Fprintf(os.Stderr, "encode core smoke event: %v\n", err)
			return 2
		}
	}
	return 0
}

func runDesktopDiagnostics(args []string) int {
	flags := flag.NewFlagSet("desktop-diagnostics", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root containing native/go")
	timeout := flags.Duration("timeout", 3*time.Minute, "overall smoke timeout")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	fixtureExecutable, err := os.Executable()
	if err != nil {
		fmt.Fprintf(os.Stderr, "resolve smoke executable: %v\n", err)
		return 1
	}
	ctx, cancel := context.WithTimeout(context.Background(), *timeout)
	defer cancel()
	events, err := smoke.RunDesktopDiagnostics(ctx, *root, fixtureExecutable)
	if err != nil {
		fmt.Fprintf(os.Stderr, "desktop-diagnostics: %v\n", err)
		return 1
	}
	encoder := json.NewEncoder(os.Stdout)
	for _, event := range events {
		if err := encoder.Encode(event); err != nil {
			fmt.Fprintf(os.Stderr, "encode desktop diagnostics event: %v\n", err)
			return 2
		}
	}
	return 0
}

func runDOMProvider(args []string) int {
	flags := flag.NewFlagSet("dom-provider", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root containing native/go")
	timeout := flags.Duration("timeout", 2*time.Minute, "overall smoke timeout")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	ctx, cancel := context.WithTimeout(context.Background(), *timeout)
	defer cancel()
	events, err := smoke.RunDOMProvider(ctx, *root)
	if err != nil {
		fmt.Fprintf(os.Stderr, "dom-provider: %v\n", err)
		return 1
	}
	encoder := json.NewEncoder(os.Stdout)
	for _, event := range events {
		if err := encoder.Encode(event); err != nil {
			fmt.Fprintf(os.Stderr, "encode DOM provider event: %v\n", err)
			return 2
		}
	}
	return 0
}

func runPerformance(args []string) int {
	flags := flag.NewFlagSet("performance", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root containing native/go")
	timeout := flags.Duration("timeout", 3*time.Minute, "overall smoke timeout")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	fixtureExecutable, err := os.Executable()
	if err != nil {
		fmt.Fprintf(os.Stderr, "resolve smoke executable: %v\n", err)
		return 1
	}
	ctx, cancel := context.WithTimeout(context.Background(), *timeout)
	defer cancel()
	events, err := smoke.RunPerformance(ctx, *root, fixtureExecutable)
	if err != nil {
		fmt.Fprintf(os.Stderr, "performance: %v\n", err)
		return 1
	}
	encoder := json.NewEncoder(os.Stdout)
	for _, event := range events {
		if err := encoder.Encode(event); err != nil {
			fmt.Fprintf(os.Stderr, "encode performance event: %v\n", err)
			return 2
		}
	}
	return 0
}

func runUIAAction(args []string) int {
	flags := flag.NewFlagSet("uia-action", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root containing native/go")
	timeout := flags.Duration("timeout", 2*time.Minute, "overall smoke timeout")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	fixtureExecutable, err := os.Executable()
	if err != nil {
		fmt.Fprintf(os.Stderr, "resolve smoke executable: %v\n", err)
		return 1
	}
	ctx, cancel := context.WithTimeout(context.Background(), *timeout)
	defer cancel()
	events, err := smoke.RunUIAAction(ctx, *root, fixtureExecutable)
	if err != nil {
		fmt.Fprintf(os.Stderr, "uia-action: %v\n", err)
		return 1
	}
	encoder := json.NewEncoder(os.Stdout)
	for _, event := range events {
		if err := encoder.Encode(event); err != nil {
			fmt.Fprintf(os.Stderr, "encode uia-action event: %v\n", err)
			return 2
		}
	}
	return 0
}

func runMinimizedWindow(args []string) int {
	flags := flag.NewFlagSet("minimized-window", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root containing native/go")
	timeout := flags.Duration("timeout", 2*time.Minute, "overall smoke timeout")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	fixtureExecutable, err := os.Executable()
	if err != nil {
		fmt.Fprintf(os.Stderr, "resolve smoke executable: %v\n", err)
		return 1
	}
	ctx, cancel := context.WithTimeout(context.Background(), *timeout)
	defer cancel()
	events, err := smoke.RunMinimizedWindow(ctx, *root, fixtureExecutable)
	if err != nil {
		fmt.Fprintf(os.Stderr, "minimized-window: %v\n", err)
		return 1
	}
	encoder := json.NewEncoder(os.Stdout)
	for _, event := range events {
		if err := encoder.Encode(event); err != nil {
			fmt.Fprintf(os.Stderr, "encode minimized-window event: %v\n", err)
			return 2
		}
	}
	return 0
}

func runMaaNativeWin32(args []string) int {
	flags := flag.NewFlagSet("maa-native-win32", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root containing native/go")
	timeout := flags.Duration("timeout", 2*time.Minute, "overall smoke timeout")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	fixtureExecutable, err := os.Executable()
	if err != nil {
		fmt.Fprintf(os.Stderr, "resolve smoke executable: %v\n", err)
		return 1
	}
	ctx, cancel := context.WithTimeout(context.Background(), *timeout)
	defer cancel()
	events, err := smoke.RunMaaNativeWin32(ctx, *root, fixtureExecutable)
	if err != nil {
		fmt.Fprintf(os.Stderr, "maa-native-win32: %v\n", err)
		return 1
	}
	encoder := json.NewEncoder(os.Stdout)
	for _, event := range events {
		if err := encoder.Encode(event); err != nil {
			fmt.Fprintf(os.Stderr, "encode maa-native-win32 event: %v\n", err)
			return 2
		}
	}
	return 0
}

func runFixtureWindow(args []string) int {
	flags := flag.NewFlagSet("fixture-window", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	title := flags.String("title", "Windows Control MCP Smoke", "fixture window title")
	minimized := flags.Bool("minimized", false, "start the fixture minimized")
	uiaControls := flags.Bool("uia-controls", false, "create UIA list and button controls")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	if err := smoke.RunFixtureWindow(smoke.WindowFixtureOptions{Title: *title, Minimized: *minimized, UIAControls: *uiaControls}); err != nil {
		fmt.Fprintf(os.Stderr, "fixture-window: %v\n", err)
		return 1
	}
	return 0
}

func runOptional(args []string) int {
	flags := flag.NewFlagSet("optional", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root containing native/go")
	timeout := flags.Duration("timeout", 2*time.Minute, "overall smoke timeout")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	if flags.NArg() != 0 {
		fmt.Fprintln(os.Stderr, "optional does not accept positional arguments")
		return 2
	}
	echoCommand, err := os.Executable()
	if err != nil {
		fmt.Fprintf(os.Stderr, "resolve smoke executable: %v\n", err)
		return 1
	}
	ctx, cancel := context.WithTimeout(context.Background(), *timeout)
	defer cancel()
	events, err := smoke.RunOptional(ctx, *root, echoCommand)
	if err != nil {
		fmt.Fprintf(os.Stderr, "optional: %v\n", err)
		return 1
	}
	encoder := json.NewEncoder(os.Stdout)
	for _, event := range events {
		if err := encoder.Encode(event); err != nil {
			fmt.Fprintf(os.Stderr, "encode optional event: %v\n", err)
			return 2
		}
	}
	return 0
}

func runMaaProvider(args []string) int {
	flags := flag.NewFlagSet("maa-provider", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root containing native/go")
	timeout := flags.Duration("timeout", 2*time.Minute, "overall smoke timeout")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	if flags.NArg() > 1 {
		fmt.Fprintln(os.Stderr, "maa-provider accepts at most one compatibility mode")
		return 2
	}
	if flags.NArg() == 1 {
		switch flags.Arg(0) {
		case "win32", "action", "workflow":
		default:
			fmt.Fprintf(os.Stderr, "unknown Maa provider compatibility mode: %s\n", flags.Arg(0))
			return 2
		}
	}
	ctx, cancel := context.WithTimeout(context.Background(), *timeout)
	defer cancel()
	events, err := smoke.RunMaaProvider(ctx, *root)
	if err != nil {
		fmt.Fprintf(os.Stderr, "maa-provider: %v\n", err)
		return 1
	}
	encoder := json.NewEncoder(os.Stdout)
	for _, event := range events {
		if err := encoder.Encode(event); err != nil {
			fmt.Fprintf(os.Stderr, "encode maa-provider event: %v\n", err)
			return 2
		}
	}
	return 0
}

func runMaaNativeHealth(args []string) int {
	flags := flag.NewFlagSet("maa-native-health", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	root := flags.String("root", devcheck.DefaultRoot(), "repository root containing native/go")
	timeout := flags.Duration("timeout", 2*time.Minute, "overall smoke timeout")
	if err := flags.Parse(args); err != nil {
		return 2
	}
	ctx, cancel := context.WithTimeout(context.Background(), *timeout)
	defer cancel()
	result, err := smoke.RunMaaNativeHealth(ctx, *root)
	if err != nil {
		fmt.Fprintf(os.Stderr, "maa-native-health: %v\n", err)
		return 1
	}
	if err := json.NewEncoder(os.Stdout).Encode(result); err != nil {
		fmt.Fprintf(os.Stderr, "encode maa-native-health result: %v\n", err)
		return 2
	}
	return 0
}

func printUsage() {
	fmt.Fprintln(os.Stderr, "usage:")
	fmt.Fprintln(os.Stderr, "  windows-control-smoke core [--root <repo-root>] [--timeout <duration>]")
	fmt.Fprintln(os.Stderr, "  windows-control-smoke native-go [--root <repo-root>] [--timeout <duration>]")
	fmt.Fprintln(os.Stderr, "  windows-control-smoke install-rollback [--root <repo-root>]")
	fmt.Fprintln(os.Stderr, "  windows-control-smoke maa-native-health [--root <repo-root>] [--timeout <duration>]")
	fmt.Fprintln(os.Stderr, "  windows-control-smoke maa-provider [--root <repo-root>] [--timeout <duration>] [win32|action|workflow]")
	fmt.Fprintln(os.Stderr, "  windows-control-smoke optional [--root <repo-root>] [--timeout <duration>]")
	fmt.Fprintln(os.Stderr, "  windows-control-smoke maa-native-win32 [--root <repo-root>] [--timeout <duration>]")
	fmt.Fprintln(os.Stderr, "  windows-control-smoke minimized-window [--root <repo-root>] [--timeout <duration>]")
	fmt.Fprintln(os.Stderr, "  windows-control-smoke uia-action [--root <repo-root>] [--timeout <duration>]")
	fmt.Fprintln(os.Stderr, "  windows-control-smoke performance [--root <repo-root>] [--timeout <duration>]")
	fmt.Fprintln(os.Stderr, "  windows-control-smoke dom-provider [--root <repo-root>] [--timeout <duration>]")
	fmt.Fprintln(os.Stderr, "  windows-control-smoke desktop-diagnostics [--root <repo-root>] [--timeout <duration>]")
}
