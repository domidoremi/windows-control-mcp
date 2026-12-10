package core

import (
	"fmt"
	"sync"
	"testing"
)

func TestRuntimeConcurrentToolCalls(t *testing.T) {
	rt := NewRuntime(RuntimeEnv{
		"WINDOWS_CONTROL_MCP_AUTOMATION_PROFILE": "desktop-auto",
		"WINDOWS_CONTROL_MCP_MAA_MOCK":           "1",
	})

	const workers = 16
	const iterations = 15
	var wg sync.WaitGroup
	errCh := make(chan string, workers*iterations)

	for worker := 0; worker < workers; worker++ {
		workerID := worker
		wg.Add(1)
		go func() {
			defer wg.Done()
			for iter := 0; iter < iterations; iter++ {
				startRes := rt.RunTool("observe.start", JSONObject{"includeWindowSummary": false})
				if ok, _ := startRes["ok"].(bool); !ok {
					errCh <- fmt.Sprintf("worker %d iter %d observe.start failed: %#v", workerID, iter, startRes)
					return
				}
				data := objectValue(startRes["data"])
				sessionID := stringValue(data["sessionId"], "")
				snapRes := rt.RunTool("observe.snapshot", JSONObject{"sessionId": sessionID})
				if ok, _ := snapRes["ok"].(bool); !ok {
					errCh <- fmt.Sprintf("worker %d iter %d observe.snapshot failed: %#v", workerID, iter, snapRes)
					return
				}
				stopRes := rt.RunTool("observe.stop", JSONObject{"sessionId": sessionID})
				if ok, _ := stopRes["ok"].(bool); !ok {
					errCh <- fmt.Sprintf("worker %d iter %d observe.stop failed: %#v", workerID, iter, stopRes)
					return
				}

				resolveRes := rt.RunTool("target.resolve", JSONObject{
					"kind": "text",
					"query": JSONObject{
						"text":        "Start",
						"windowTitle": fmt.Sprintf("Mock Window %d", workerID),
					},
				})
				if ok, _ := resolveRes["ok"].(bool); !ok {
					errCh <- fmt.Sprintf("worker %d iter %d target.resolve failed: %#v", workerID, iter, resolveRes)
					return
				}
				targetID := stringValue(objectValue(resolveRes["data"])["targetId"], "")
				previewRes := rt.RunTool("target.preview", JSONObject{"targetId": targetID})
				if ok, _ := previewRes["ok"].(bool); !ok {
					errCh <- fmt.Sprintf("worker %d iter %d target.preview failed: %#v", workerID, iter, previewRes)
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
