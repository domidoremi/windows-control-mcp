package main

import (
	"fmt"
	"os"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/core"
	"github.com/domidoremi/windows-control-mcp/native-go/internal/mcpstdio"
)

func main() {
	runtime := core.NewRuntime(core.RuntimeEnvFromOS())
	server := mcpstdio.New(runtime, os.Stdin, os.Stdout)
	if err := server.Serve(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
