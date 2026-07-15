package smoke

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"time"
)

type DOMProviderEvent struct {
	Step      string `json:"step"`
	PageCount int    `json:"pageCount,omitempty"`
	TargetID  string `json:"targetId,omitempty"`
	Bytes     int    `json:"bytes,omitempty"`
	Code      string `json:"code,omitempty"`
}

func RunDOMProvider(ctx context.Context, root string) ([]DOMProviderEvent, error) {
	mock := startMockCDPServer()
	defer mock.Close()
	runtimeDir, err := os.MkdirTemp("", "wcm-dom-provider-")
	if err != nil {
		return nil, fmt.Errorf("create DOM provider smoke runtime directory: %w", err)
	}
	defer os.RemoveAll(runtimeDir)

	serverPath, cleanupServer, err := BuildNativeServer(ctx, root)
	if err != nil {
		return nil, err
	}
	defer cleanupServer()
	client, err := StartMCPClient(
		ctx,
		serverPath,
		filepath.Dir(serverPath),
		mergedProcessEnv(map[string]string{
			"WINDOWS_CONTROL_MCP_RUNTIME_DIR":         runtimeDir,
			"WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER": "1",
			"WINDOWS_CONTROL_MCP_CDP_ENDPOINT":        mock.Endpoint(),
		}),
		"windows-control-mcp-dom-provider",
	)
	if err != nil {
		return nil, err
	}
	defer client.Close()
	events := []DOMProviderEvent{}

	providerPayload, err := callSmokeTool(client, "provider.health", map[string]any{
		"providers":     []string{"dom"},
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	providerData, err := smokeObject(providerPayload["data"], "provider.health DOM data")
	if err != nil {
		return nil, err
	}
	providers, err := smokeArray(providerData["providers"], "provider.health DOM providers")
	if err != nil || len(providers) != 1 {
		return nil, fmt.Errorf("provider.health DOM providers must contain one entry")
	}
	provider, err := smokeObject(providers[0], "provider.health DOM provider")
	if err != nil {
		return nil, err
	}
	providerEvidence, err := smokeObject(provider["evidence"], "provider.health DOM evidence")
	if err != nil {
		return nil, err
	}
	pageCount, err := smokeInt(providerEvidence["pageCount"], "provider.health DOM pageCount")
	if err != nil {
		return nil, err
	}
	if provider["status"] != "available" {
		return nil, fmt.Errorf("DOM provider status=%v, want available", provider["status"])
	}
	events = append(events, DOMProviderEvent{Step: "dom-health-ok", PageCount: pageCount})

	foundPayload, err := callSmokeTool(client, "dom.find", map[string]any{
		"selector":      "#save",
		"text":          "Save",
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	foundData, err := smokeObject(foundPayload["data"], "dom.find data")
	if err != nil {
		return nil, err
	}
	foundTarget, err := smokeObject(foundData["target"], "dom.find target")
	if err != nil {
		return nil, err
	}
	foundBounds, err := smokeObject(foundTarget["bounds"], "dom.find target bounds")
	if err != nil {
		return nil, err
	}
	foundWidth, err := smokeInt(foundBounds["width"], "dom.find target bounds width")
	if err != nil {
		return nil, err
	}
	foundTargetID, err := smokeString(foundTarget["targetId"], "dom.find targetId")
	if err != nil {
		return nil, err
	}
	if foundTarget["route"] != "dom" || foundWidth != 80 {
		return nil, fmt.Errorf("unexpected dom.find route=%v width=%d", foundTarget["route"], foundWidth)
	}
	events = append(events, DOMProviderEvent{Step: "dom-find-ok", TargetID: foundTargetID})

	resolvedPayload, err := callSmokeTool(client, "target.resolve", map[string]any{
		"kind": "dom",
		"query": map[string]any{
			"selector": "#save",
			"text":     "Save",
		},
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	resolvedData, err := smokeObject(resolvedPayload["data"], "target.resolve DOM data")
	if err != nil {
		return nil, err
	}
	resolvedTargetID, err := smokeString(resolvedData["targetId"], "target.resolve DOM targetId")
	if err != nil {
		return nil, err
	}
	if resolvedData["route"] != "dom" || resolvedData["actionEligible"] != true {
		return nil, fmt.Errorf("unexpected target.resolve DOM route=%v actionEligible=%v", resolvedData["route"], resolvedData["actionEligible"])
	}
	events = append(events, DOMProviderEvent{Step: "dom-resolve-ok", TargetID: resolvedTargetID})

	clickedPayload, err := callSmokeTool(client, "action.click", map[string]any{
		"targetId":      resolvedTargetID,
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	if err := validateDOMAction(clickedPayload, "click"); err != nil {
		return nil, err
	}
	events = append(events, DOMProviderEvent{Step: "dom-click-ok", TargetID: resolvedTargetID})

	scrolledPayload, err := callSmokeTool(client, "action.scroll", map[string]any{
		"targetId":      resolvedTargetID,
		"direction":     "down",
		"amount":        2,
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	if err := validateDOMAction(scrolledPayload, "scroll"); err != nil {
		return nil, err
	}
	events = append(events, DOMProviderEvent{Step: "dom-scroll-ok", TargetID: resolvedTargetID})

	capturedPayload, err := callSmokeTool(client, "screenshot.capture", map[string]any{
		"targetId":      resolvedTargetID,
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	capturedData, err := smokeObject(capturedPayload["data"], "screenshot.capture DOM data")
	if err != nil {
		return nil, err
	}
	bytes, err := smokeInt(capturedData["bytes"], "screenshot.capture DOM bytes")
	if err != nil {
		return nil, err
	}
	if capturedData["captureMethod"] != "cdp-page-capture" || capturedData["captureReliable"] != true || capturedData["fallbackRequired"] != false {
		return nil, fmt.Errorf("unexpected DOM capture policy: %#v", capturedData)
	}
	events = append(events, DOMProviderEvent{Step: "dom-capture-ok", Bytes: bytes})

	mock.SetPages([]mockCDPPage{
		{ID: "page-1", Title: "Mock Page", URL: "https://example.test/"},
		{ID: "page-2", Title: "Other Page", URL: "https://example.test/other"},
	})
	ambiguousPayload, err := callSmokeTool(client, "dom.find", map[string]any{
		"selector":      "#save",
		"text":          "Save",
		"evidenceLevel": "debug",
	}, true)
	if err != nil {
		return nil, err
	}
	ambiguousError, err := smokeObject(ambiguousPayload["error"], "ambiguous dom.find error")
	if err != nil {
		return nil, err
	}
	ambiguousEvidence, err := smokeObject(ambiguousPayload["evidence"], "ambiguous dom.find evidence")
	if err != nil {
		return nil, err
	}
	ambiguousPageCount, err := smokeInt(ambiguousEvidence["pageCount"], "ambiguous dom.find pageCount")
	if err != nil {
		return nil, err
	}
	if ambiguousError["code"] != "validation_failed" {
		return nil, fmt.Errorf("ambiguous dom.find code=%v, want validation_failed", ambiguousError["code"])
	}
	events = append(events, DOMProviderEvent{Step: "dom-ambiguous-page-block-ok", PageCount: ambiguousPageCount})

	constrainedPayload, err := callSmokeTool(client, "dom.find", map[string]any{
		"selector":      "#save",
		"text":          "Save",
		"pageId":        "page-1",
		"evidenceLevel": "debug",
	}, false)
	if err != nil {
		return nil, err
	}
	constrainedData, err := smokeObject(constrainedPayload["data"], "constrained dom.find data")
	if err != nil {
		return nil, err
	}
	constrainedTarget, err := smokeObject(constrainedData["target"], "constrained dom.find target")
	if err != nil {
		return nil, err
	}
	constrainedPage, err := smokeObject(constrainedTarget["page"], "constrained dom.find target page")
	if err != nil {
		return nil, err
	}
	constrainedTargetID, err := smokeString(constrainedTarget["targetId"], "constrained dom.find targetId")
	if err != nil {
		return nil, err
	}
	if constrainedPage["id"] != "page-1" {
		return nil, fmt.Errorf("constrained dom.find page id=%v, want page-1", constrainedPage["id"])
	}
	events = append(events, DOMProviderEvent{Step: "dom-page-constraint-ok", TargetID: constrainedTargetID})

	mock.SetPages([]mockCDPPage{{ID: "page-2", Title: "Other Page", URL: "https://example.test/other"}})
	if err := waitDOMContext(ctx, 1050*time.Millisecond); err != nil {
		return nil, err
	}
	stalePayload, err := callSmokeTool(client, "screenshot.capture", map[string]any{
		"targetId":      constrainedTargetID,
		"evidenceLevel": "debug",
	}, true)
	if err != nil {
		return nil, err
	}
	staleError, err := smokeObject(stalePayload["error"], "stale DOM capture error")
	if err != nil {
		return nil, err
	}
	staleEvidence, err := smokeObject(stalePayload["evidence"], "stale DOM capture evidence")
	if err != nil {
		return nil, err
	}
	if staleError["code"] != "stale_target" || staleEvidence["captureReliable"] != false {
		return nil, fmt.Errorf("unexpected stale DOM capture code=%v captureReliable=%v", staleError["code"], staleEvidence["captureReliable"])
	}
	events = append(events, DOMProviderEvent{Step: "dom-stale-page-block-ok", Code: "stale_target"})
	if err := mock.Err(); err != nil {
		return nil, err
	}
	events = append(events, DOMProviderEvent{Step: "dom-provider-smoke-ok"})

	if err := client.Close(); err != nil {
		return nil, err
	}
	return events, nil
}

func validateDOMAction(payload map[string]any, actionName string) error {
	data, err := smokeObject(payload["data"], "DOM "+actionName+" data")
	if err != nil {
		return err
	}
	action, err := smokeObject(data["action"], "DOM "+actionName+" action")
	if err != nil {
		return err
	}
	evidence, err := smokeObject(payload["evidence"], "DOM "+actionName+" evidence")
	if err != nil {
		return err
	}
	if data["route"] != "dom" || action["action"] != actionName || evidence["pointerMoved"] != false {
		return fmt.Errorf("unexpected DOM %s result data=%#v evidence=%#v", actionName, data, evidence)
	}
	return nil
}

func waitDOMContext(ctx context.Context, duration time.Duration) error {
	timer := time.NewTimer(duration)
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-timer.C:
		return nil
	}
}
