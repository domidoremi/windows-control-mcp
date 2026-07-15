package main

import (
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"os"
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
	case "maa-native-health":
		os.Exit(runMaaNativeHealth(os.Args[2:]))
	case "maa-provider":
		os.Exit(runMaaProvider(os.Args[2:]))
	case "-h", "--help", "help":
		printUsage()
		os.Exit(0)
	default:
		fmt.Fprintf(os.Stderr, "unknown smoke command: %s\n", os.Args[1])
		printUsage()
		os.Exit(2)
	}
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
	fmt.Fprintln(os.Stderr, "  windows-control-smoke maa-native-health [--root <repo-root>] [--timeout <duration>]")
	fmt.Fprintln(os.Stderr, "  windows-control-smoke maa-provider [--root <repo-root>] [--timeout <duration>] [win32|action|workflow]")
}
