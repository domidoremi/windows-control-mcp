package devcheck

import (
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
)

func RunSmokeCommand(root string, args []string, stdout io.Writer, stderr io.Writer) (int, error) {
	if len(args) == 0 {
		return 2, fmt.Errorf("smoke command is required")
	}
	if root == "" {
		root = DefaultRoot()
	}
	absoluteRoot, err := filepath.Abs(root)
	if err != nil {
		return 2, fmt.Errorf("resolve repository root: %w", err)
	}

	binaryPattern := "windows-control-mcp-smoke-*"
	if runtime.GOOS == "windows" {
		binaryPattern += ".exe"
	}
	tempFile, err := os.CreateTemp("", binaryPattern)
	if err != nil {
		return 1, fmt.Errorf("reserve smoke binary path: %w", err)
	}
	binaryPath := tempFile.Name()
	if err := tempFile.Close(); err != nil {
		return 1, fmt.Errorf("close smoke binary placeholder: %w", err)
	}
	if err := os.Remove(binaryPath); err != nil {
		return 1, fmt.Errorf("remove smoke binary placeholder: %w", err)
	}
	defer os.Remove(binaryPath)

	goRoot := filepath.Join(absoluteRoot, "native", "go")
	build := exec.Command("go", "-C", goRoot, "build", "-o", binaryPath, "./cmd/windows-control-smoke")
	build.Dir = absoluteRoot
	build.Stdout = stdout
	build.Stderr = stderr
	if err := build.Run(); err != nil {
		return commandExitCode(err), fmt.Errorf("build smoke binary: %w", err)
	}

	command := exec.Command(binaryPath, args...)
	command.Dir = goRoot
	command.Stdout = stdout
	command.Stderr = stderr
	if err := command.Run(); err != nil {
		return commandExitCode(err), err
	}
	return 0, nil
}

func commandExitCode(err error) int {
	if exitError, ok := err.(*exec.ExitError); ok {
		return exitError.ExitCode()
	}
	return 1
}
