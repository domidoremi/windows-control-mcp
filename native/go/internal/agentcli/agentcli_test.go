package agentcli

import (
	"bytes"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"sync"
	"testing"
	"time"

	"github.com/domidoremi/windows-control-mcp/native-go/internal/core"
)

func TestIsProcessAlive(t *testing.T) {
	if isProcessAlive(0) {
		t.Fatalf("expected pid 0 to be reported not alive")
	}
	if isProcessAlive(-1) {
		t.Fatalf("expected negative pid to be reported not alive")
	}
	if !isProcessAlive(os.Getpid()) {
		t.Fatalf("expected current process pid %d to be reported alive", os.Getpid())
	}

	exe, err := os.Executable()
	if err != nil {
		t.Fatalf("os.Executable: %v", err)
	}
	cmd := exec.Command(exe, "-test.run=^$")
	if err := cmd.Start(); err != nil {
		t.Fatalf("start short-lived child: %v", err)
	}
	childPID := cmd.Process.Pid
	if err := cmd.Wait(); err != nil {
		t.Fatalf("wait short-lived child: %v", err)
	}
	if isProcessAlive(childPID) {
		t.Fatalf("expected exited child pid %d to be reported not alive", childPID)
	}
}

func TestAgentHandlerConcurrentCalls(t *testing.T) {
	rt := core.NewRuntime(core.RuntimeEnv{
		"WINDOWS_CONTROL_MCP_AUTOMATION_PROFILE": "desktop-auto",
		"WINDOWS_CONTROL_MCP_MAA_MOCK":           "1",
	})
	const token = "test-agent-token"
	server := httptest.NewServer(newAgentHandler(rt, 43127, token, time.Now().UTC()))
	defer server.Close()

	client := server.Client()
	const workers = 12
	const iterations = 10
	var wg sync.WaitGroup
	errCh := make(chan string, workers*iterations)

	for worker := 0; worker < workers; worker++ {
		workerID := worker
		wg.Add(1)
		go func() {
			defer wg.Done()
			for iter := 0; iter < iterations; iter++ {
				payload, _ := json.Marshal(map[string]any{
					"name": "observe.start",
					"arguments": map[string]any{
						"includeWindowSummary": false,
					},
				})
				req, err := http.NewRequest(http.MethodPost, server.URL+"/call", bytes.NewReader(payload))
				if err != nil {
					errCh <- fmt.Sprintf("worker %d new request: %v", workerID, err)
					return
				}
				req.Header.Set("Authorization", "Bearer "+token)
				req.Header.Set("Content-Type", "application/json")
				resp, err := client.Do(req)
				if err != nil {
					errCh <- fmt.Sprintf("worker %d call failed: %v", workerID, err)
					return
				}
				var body map[string]any
				decodeErr := json.NewDecoder(resp.Body).Decode(&body)
				resp.Body.Close()
				if resp.StatusCode != http.StatusOK || decodeErr != nil {
					errCh <- fmt.Sprintf("worker %d status=%d err=%v", workerID, resp.StatusCode, decodeErr)
					return
				}
				if ok, _ := body["ok"].(bool); !ok {
					errCh <- fmt.Sprintf("worker %d observe.start returned !ok: %#v", workerID, body)
					return
				}
				data, _ := body["data"].(map[string]any)
				sessionID, _ := data["sessionId"].(string)
				stopPayload, _ := json.Marshal(map[string]any{
					"name":      "observe.stop",
					"arguments": map[string]any{"sessionId": sessionID},
				})
				stopReq, _ := http.NewRequest(http.MethodPost, server.URL+"/call", bytes.NewReader(stopPayload))
				stopReq.Header.Set("Authorization", "Bearer "+token)
				stopReq.Header.Set("Content-Type", "application/json")
				stopResp, err := client.Do(stopReq)
				if err != nil {
					errCh <- fmt.Sprintf("worker %d stop failed: %v", workerID, err)
					return
				}
				stopResp.Body.Close()
				if stopResp.StatusCode != http.StatusOK {
					errCh <- fmt.Sprintf("worker %d stop status=%d", workerID, stopResp.StatusCode)
					return
				}
			}
		}()
	}

	wg.Wait()
	close(errCh)
	for msg := range errCh {
		t.Fatal(msg)
	}
}
