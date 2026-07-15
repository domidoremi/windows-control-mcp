package smoke

import (
	"bufio"
	"bytes"
	"context"
	"fmt"
	"os/exec"
	"strings"
	"time"
)

type WindowFixture struct {
	command *exec.Cmd
	lines   chan string
	done    chan struct{}
	stderr  bytes.Buffer
	waitErr error
}

type WindowFixtureOptions struct {
	Title       string
	Minimized   bool
	UIAControls bool
}

func StartWindowFixture(ctx context.Context, executable string, title string) (*WindowFixture, error) {
	return StartWindowFixtureWithOptions(ctx, executable, WindowFixtureOptions{Title: title})
}

func StartWindowFixtureWithOptions(ctx context.Context, executable string, options WindowFixtureOptions) (*WindowFixture, error) {
	arguments := []string{"fixture-window", "--title", options.Title}
	if options.Minimized {
		arguments = append(arguments, "--minimized")
	}
	if options.UIAControls {
		arguments = append(arguments, "--uia-controls")
	}
	command := exec.CommandContext(ctx, executable, arguments...)
	stdout, err := command.StdoutPipe()
	if err != nil {
		return nil, fmt.Errorf("open window fixture stdout: %w", err)
	}
	fixture := &WindowFixture{
		command: command,
		lines:   make(chan string, 16),
		done:    make(chan struct{}),
	}
	command.Stderr = &fixture.stderr
	if err := command.Start(); err != nil {
		return nil, fmt.Errorf("start window fixture: %w", err)
	}
	go func() {
		scanner := bufio.NewScanner(stdout)
		for scanner.Scan() {
			line := strings.TrimSpace(scanner.Text())
			if line != "" {
				fixture.lines <- line
			}
		}
		close(fixture.lines)
		fixture.waitErr = command.Wait()
		close(fixture.done)
	}()
	if _, err := fixture.WaitForLine("READY", 10*time.Second); err != nil {
		_ = fixture.Close()
		return nil, err
	}
	return fixture, nil
}

func (fixture *WindowFixture) WaitForLine(expected string, timeout time.Duration) (string, error) {
	timer := time.NewTimer(timeout)
	defer timer.Stop()
	for {
		select {
		case line, ok := <-fixture.lines:
			if !ok {
				<-fixture.done
				return "", fixture.exitError("window fixture exited before " + expected)
			}
			if line == expected {
				return line, nil
			}
		case <-fixture.done:
			for line := range fixture.lines {
				if line == expected {
					return line, nil
				}
			}
			return "", fixture.exitError("window fixture exited before " + expected)
		case <-timer.C:
			return "", fmt.Errorf("window fixture timed out waiting for %s", expected)
		}
	}
}

func (fixture *WindowFixture) Wait() error {
	<-fixture.done
	if fixture.waitErr != nil {
		return fixture.exitError("window fixture failed")
	}
	return nil
}

func (fixture *WindowFixture) Close() error {
	if fixture == nil {
		return nil
	}
	select {
	case <-fixture.done:
		return nil
	default:
	}
	_ = fixture.command.Process.Kill()
	<-fixture.done
	return nil
}

func (fixture *WindowFixture) exitError(message string) error {
	return fmt.Errorf("%s: %v: %s", message, fixture.waitErr, strings.TrimSpace(fixture.stderr.String()))
}
