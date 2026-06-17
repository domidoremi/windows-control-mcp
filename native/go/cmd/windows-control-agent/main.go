package main

import (
	"os"
	"strings"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/agentcli"
)

func main() {
	os.Exit(agentcli.Main(os.Args[1:], envMapFromOS(), os.Stdout, os.Stderr))
}

func envMapFromOS() map[string]string {
	env := map[string]string{}
	for _, item := range os.Environ() {
		if key, value, ok := strings.Cut(item, "="); ok {
			env[key] = value
		}
	}
	return env
}
