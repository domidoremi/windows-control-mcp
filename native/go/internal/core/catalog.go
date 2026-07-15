package core

var AutomationProfileNames = []string{
	"manual",
	"desktop-auto",
	"input-auto",
	"system-auto",
	"dev-auto",
}

var DefaultToolNames = []string{
	"health",
	"capabilities.list",
	"provider.health",
	"observe.start",
	"observe.snapshot",
	"observe.events",
	"observe.stop",
	"automation.step",
	"target.resolve",
	"target.preview",
	"action.click",
	"action.scroll",
	"screenshot.capture",
	"window.list",
	"window.active",
	"clipboard.get",
}

var HiddenToolNames = []string{
	"clipboard.set",
	"window.focus",
	"window.restore",
	"input.type",
	"input.key",
	"pointer.move",
	"pointer.click",
	"exec.run",
	"admin.request",
	"maa.run",
	"workflow.run",
	"dom.find",
	"action.setValue",
	"action.select",
}

var AuditRequiredToolNames = []string{
	"exec.run",
	"admin.request",
	"workflow.run",
	"maa.run",
}

var InternalQueryToolNames = []string{
	"audit.query",
}

var ExplicitEnvOnlyToolNames = []string{
	"audit.query",
}

func objectSchema(properties JSONObject, required []string) JSONObject {
	if properties == nil {
		properties = JSONObject{}
	}
	if required == nil {
		required = []string{}
	}
	return JSONObject{
		"type":                 "object",
		"properties":           properties,
		"required":             required,
		"additionalProperties": false,
	}
}

func stringEnum(values []string) JSONObject {
	return JSONObject{"type": "string", "enum": values}
}

var boundsSchema = JSONObject{
	"type": "object",
	"properties": JSONObject{
		"left":   JSONObject{"type": "number"},
		"top":    JSONObject{"type": "number"},
		"width":  JSONObject{"type": "number", "minimum": 0},
		"height": JSONObject{"type": "number", "minimum": 0},
	},
	"required":             []string{"left", "top", "width", "height"},
	"additionalProperties": false,
}

var expectedImpactSchema = JSONObject{
	"type":    "array",
	"items":   JSONObject{"type": "string"},
	"default": []string{},
}

var evidenceLevelSchema = JSONObject{
	"type":        "string",
	"enum":        []string{"summary", "standard", "debug"},
	"default":     "summary",
	"description": "Controls MCP response detail. summary omits bulky data, standard includes data and evidence, debug preserves full runtime detail.",
}

var maxOutputTokensSchema = JSONObject{
	"type":        "number",
	"minimum":     1,
	"maximum":     200000,
	"description": "Optional client output budget hint. Results are not truncated; outputBudget reports whether the selected evidenceLevel exceeded this estimate.",
}

func WithMCPResponseControlProperties(schema JSONObject) JSONObject {
	next := JSONObject{}
	for key, value := range schema {
		next[key] = value
	}
	properties := JSONObject{}
	if existing, ok := schema["properties"].(JSONObject); ok {
		for key, value := range existing {
			properties[key] = value
		}
	} else if existing, ok := schema["properties"].(map[string]any); ok {
		for key, value := range existing {
			properties[key] = value
		}
	}
	properties["evidenceLevel"] = evidenceLevelSchema
	properties["maxOutputTokens"] = maxOutputTokensSchema
	next["properties"] = properties
	return next
}

var ToolCatalog = []ToolDefinition{
	{Name: "health", Title: "Health", Description: "Return MCP adapter health without starting the agent or heavy providers.", Capability: "core.health", Provider: "core", Risk: RiskRead, DefaultVisible: true, InputSchema: objectSchema(nil, nil)},
	{Name: "capabilities.list", Title: "List Capabilities", Description: "List default and optional capabilities, gates, visible tools, risk levels, and the active profile policy manifest.", Capability: "core.capabilities", Provider: "core", Risk: RiskRead, DefaultVisible: true, InputSchema: objectSchema(JSONObject{"includeHidden": JSONObject{"type": "boolean", "default": false}}, nil)},
	{Name: "provider.health", Title: "Provider Health", Description: "Return provider health for core, Win32 probe, agent, Windows host, Maa, and DOM providers.", Capability: "provider.health", Provider: "core", Risk: RiskRead, DefaultVisible: true, InputSchema: objectSchema(JSONObject{"providers": JSONObject{"type": "array", "items": JSONObject{"type": "string"}, "description": "Optional provider names to filter."}}, nil)},
	{Name: "observe.start", Title: "Start Observation", Description: "Create a bounded in-memory observation session without screenshot, OCR, or full UIA scan.", Capability: "observe.session", Provider: "core", Risk: RiskObserve, DefaultVisible: true, InputSchema: objectSchema(JSONObject{"ttlMs": JSONObject{"type": "number", "minimum": 1000, "maximum": 1800000, "default": 300000}, "hints": JSONObject{"type": "object", "additionalProperties": true}, "includeWindowSummary": JSONObject{"type": "boolean", "default": true}}, nil)},
	{Name: "observe.snapshot", Title: "Observation Snapshot", Description: "Read incremental observation state for a session.", Capability: "observe.session", Provider: "core", Risk: RiskObserve, DefaultVisible: true, InputSchema: objectSchema(JSONObject{"sessionId": JSONObject{"type": "string"}}, []string{"sessionId"})},
	{Name: "observe.events", Title: "Observation Events", Description: "Read bounded observation events from a cursor.", Capability: "observe.session", Provider: "core", Risk: RiskObserve, DefaultVisible: true, InputSchema: objectSchema(JSONObject{"sessionId": JSONObject{"type": "string"}, "cursor": JSONObject{"type": "number", "minimum": 0, "default": 0}, "limit": JSONObject{"type": "number", "minimum": 1, "maximum": 100, "default": 25}}, []string{"sessionId"})},
	{Name: "observe.stop", Title: "Stop Observation", Description: "Release an observation session and its bounded buffers.", Capability: "observe.session", Provider: "core", Risk: RiskObserve, DefaultVisible: true, InputSchema: objectSchema(JSONObject{"sessionId": JSONObject{"type": "string"}}, []string{"sessionId"})},
	{Name: "automation.step", Title: "Automation Step", Description: "Run one bounded closed-loop automation step: resolve a target, optionally act, and optionally verify.", Capability: "automation.step", Provider: "automation", Risk: RiskLowImpact, DefaultVisible: true, InputSchema: objectSchema(JSONObject{"goal": JSONObject{"type": "string"}, "reason": JSONObject{"type": "string"}, "dryRun": JSONObject{"type": "boolean", "default": false}, "expectedPlanId": JSONObject{"type": "string"}, "idempotencyKey": JSONObject{"type": "string"}, "resolve": JSONObject{"type": "object", "properties": JSONObject{"kind": stringEnum([]string{"uia", "dom", "text", "image", "window-region", "point"}), "query": JSONObject{"type": "object", "additionalProperties": true}, "bounds": boundsSchema, "guardBounds": boundsSchema, "windowHandleHash": JSONObject{"type": "string"}, "sessionId": JSONObject{"type": "string"}, "timeoutMs": JSONObject{"type": "number", "minimum": 50, "maximum": 5000, "default": 800}}, "required": []string{"kind"}, "additionalProperties": false}, "action": JSONObject{"type": "object", "properties": JSONObject{"type": stringEnum([]string{"preview", "click", "scroll", "setValue", "select"}), "value": JSONObject{"type": "string"}, "direction": stringEnum([]string{"up", "down", "left", "right"}), "amount": JSONObject{"type": "number", "minimum": 1, "maximum": 20, "default": 3}, "timeoutMs": JSONObject{"type": "number", "minimum": 50, "maximum": 5000, "default": 800}}, "required": []string{"type"}, "additionalProperties": false}, "verify": JSONObject{"type": "object", "additionalProperties": true}, "budget": JSONObject{"type": "object", "additionalProperties": false, "properties": JSONObject{"maxSteps": JSONObject{"type": "number", "minimum": 1, "maximum": 4, "default": 4}, "maxScreenshots": JSONObject{"type": "number", "minimum": 0, "maximum": 1, "default": 1}}}}, []string{"resolve"})},
	{Name: "target.resolve", Title: "Resolve Target", Description: "Resolve UIA, DOM, OCR, image, guarded point, or window-region targets with evidence.", Capability: "target.resolve", Provider: "resolver", Risk: RiskObserve, DefaultVisible: true, InputSchema: objectSchema(JSONObject{"kind": stringEnum([]string{"uia", "dom", "text", "image", "window-region", "point"}), "query": JSONObject{"type": "object", "additionalProperties": true}, "bounds": boundsSchema, "guardBounds": boundsSchema, "sessionId": JSONObject{"type": "string"}, "timeoutMs": JSONObject{"type": "number", "minimum": 50, "maximum": 5000, "default": 800}}, []string{"kind"})},
	{Name: "target.preview", Title: "Preview Target", Description: "Return read-only target preview evidence without executing an action.", Capability: "target.preview", Provider: "resolver", Risk: RiskObserve, DefaultVisible: true, InputSchema: objectSchema(JSONObject{"targetId": JSONObject{"type": "string"}, "includeScreenshot": JSONObject{"type": "boolean", "default": false}}, []string{"targetId"})},
	{Name: "action.click", Title: "Click Target", Description: "Execute a low-impact semantic click when available; otherwise return an explicit fallback error.", Capability: "action.click", Provider: "action-router", Risk: RiskLowImpact, DefaultVisible: true, InputSchema: objectSchema(JSONObject{"targetId": JSONObject{"type": "string"}, "timeoutMs": JSONObject{"type": "number", "minimum": 50, "maximum": 5000, "default": 800}, "acknowledgeIntrusive": JSONObject{"type": "boolean", "default": false}, "expectedImpact": expectedImpactSchema, "reason": JSONObject{"type": "string"}}, []string{"targetId"})},
	{Name: "action.scroll", Title: "Scroll Target", Description: "Execute a low-impact semantic scroll when available; otherwise return an explicit fallback error.", Capability: "action.scroll", Provider: "action-router", Risk: RiskLowImpact, DefaultVisible: true, InputSchema: objectSchema(JSONObject{"targetId": JSONObject{"type": "string"}, "direction": stringEnum([]string{"up", "down", "left", "right"}), "amount": JSONObject{"type": "number", "minimum": 1, "maximum": 20, "default": 3}, "timeoutMs": JSONObject{"type": "number", "minimum": 50, "maximum": 5000, "default": 800}, "acknowledgeIntrusive": JSONObject{"type": "boolean", "default": false}, "expectedImpact": expectedImpactSchema, "reason": JSONObject{"type": "string"}}, []string{"targetId", "direction"})},
	{Name: "screenshot.capture", Title: "Capture Screenshot", Description: "Capture screenshot evidence through the Go Win32, DOM, or Maa provider routes with reliability metadata.", Capability: "screenshot.capture", Provider: "capture-router", Risk: RiskObserve, DefaultVisible: true, InputSchema: objectSchema(JSONObject{"windowHandleHash": JSONObject{"type": "string"}, "targetId": JSONObject{"type": "string"}, "includePixels": JSONObject{"type": "boolean", "default": false}, "reason": JSONObject{"type": "string"}}, nil)},
	{Name: "window.list", Title: "List Windows", Description: "List top-level windows through the Go Win32 provider.", Capability: "window.read", Provider: "windows-go", Risk: RiskRead, DefaultVisible: true, InputSchema: objectSchema(JSONObject{"limit": JSONObject{"type": "number", "minimum": 1, "maximum": 200, "default": 50}, "includeUntitled": JSONObject{"type": "boolean", "default": false}}, nil)},
	{Name: "window.active", Title: "Active Window", Description: "Return foreground window metadata and permission boundary evidence through the Go Win32 provider.", Capability: "window.read", Provider: "windows-go", Risk: RiskRead, DefaultVisible: true, InputSchema: objectSchema(nil, nil)},
	{Name: "clipboard.get", Title: "Read Clipboard", Description: "Read clipboard metadata through the Go Win32 provider. Clipboard text is returned only when includeText=true and is not logged.", Capability: "clipboard.read", Provider: "windows-go", Risk: RiskRead, DefaultVisible: true, InputSchema: objectSchema(JSONObject{"includeText": JSONObject{"type": "boolean", "default": false}, "maxChars": JSONObject{"type": "number", "minimum": 0, "maximum": 200000, "default": 200000}}, nil)},
	{Name: "clipboard.set", Title: "Write Clipboard", Description: "Write clipboard text through the Go Win32 provider when clipboard write capability is explicitly enabled.", Capability: "clipboard.write", Provider: "windows-go", Risk: RiskOptional, DefaultVisible: false, EnableEnv: "WINDOWS_CONTROL_MCP_ENABLE_CLIPBOARD_WRITE", InputSchema: objectSchema(JSONObject{"text": JSONObject{"type": "string"}}, []string{"text"})},
	{Name: "window.focus", Title: "Focus Window", Description: "Focus a top-level window through the Go Win32 provider; intrusive and hidden by default.", Capability: "window.foreground", Provider: "windows-go", Risk: RiskIntrusive, DefaultVisible: false, EnableEnv: "WINDOWS_CONTROL_MCP_ENABLE_WINDOW_FOREGROUND", InputSchema: objectSchema(JSONObject{"windowHandleHash": JSONObject{"type": "string"}, "acknowledgeIntrusive": JSONObject{"type": "boolean"}, "expectedImpact": expectedImpactSchema, "reason": JSONObject{"type": "string"}}, []string{"windowHandleHash"})},
	{Name: "window.restore", Title: "Restore Window", Description: "Restore a minimized top-level window through the Go Win32 provider; intrusive and hidden by default.", Capability: "window.restore", Provider: "windows-go", Risk: RiskIntrusive, DefaultVisible: false, EnableEnv: "WINDOWS_CONTROL_MCP_ENABLE_WINDOW_RESTORE", InputSchema: objectSchema(JSONObject{"windowHandleHash": JSONObject{"type": "string"}, "acknowledgeIntrusive": JSONObject{"type": "boolean"}, "expectedImpact": expectedImpactSchema, "reason": JSONObject{"type": "string"}}, []string{"windowHandleHash"})},
	{Name: "input.type", Title: "Type Text", Description: "Intrusive keyboard fallback through the Go Win32 provider; hidden by default.", Capability: "input.keyboard", Provider: "windows-go", Risk: RiskIntrusive, DefaultVisible: false, EnableEnv: "WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_KEYBOARD", InputSchema: objectSchema(JSONObject{"text": JSONObject{"type": "string"}, "acknowledgeIntrusive": JSONObject{"type": "boolean"}, "expectedImpact": expectedImpactSchema, "reason": JSONObject{"type": "string"}}, []string{"text"})},
	{Name: "input.key", Title: "Press Key", Description: "Intrusive keyboard fallback through the Go Win32 provider; hidden by default.", Capability: "input.keyboard", Provider: "windows-go", Risk: RiskIntrusive, DefaultVisible: false, EnableEnv: "WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_KEYBOARD", InputSchema: objectSchema(JSONObject{"key": JSONObject{"type": "string"}, "acknowledgeIntrusive": JSONObject{"type": "boolean"}, "expectedImpact": expectedImpactSchema, "reason": JSONObject{"type": "string"}}, []string{"key"})},
	{Name: "pointer.move", Title: "Move Pointer", Description: "Intrusive pointer fallback through the Go Win32 provider; hidden by default.", Capability: "input.pointer", Provider: "windows-go", Risk: RiskIntrusive, DefaultVisible: false, EnableEnv: "WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_POINTER", InputSchema: objectSchema(JSONObject{"x": JSONObject{"type": "number"}, "y": JSONObject{"type": "number"}, "acknowledgeIntrusive": JSONObject{"type": "boolean"}, "expectedImpact": expectedImpactSchema, "reason": JSONObject{"type": "string"}}, []string{"x", "y"})},
	{Name: "pointer.click", Title: "Pointer Click", Description: "Intrusive pointer fallback through the Go Win32 provider; hidden by default.", Capability: "input.pointer", Provider: "windows-go", Risk: RiskIntrusive, DefaultVisible: false, EnableEnv: "WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_POINTER", InputSchema: objectSchema(JSONObject{"x": JSONObject{"type": "number"}, "y": JSONObject{"type": "number"}, "acknowledgeIntrusive": JSONObject{"type": "boolean"}, "expectedImpact": expectedImpactSchema, "reason": JSONObject{"type": "string"}}, []string{"x", "y"})},
	{Name: "exec.run", Title: "Run Command", Description: "Argv-only local execution plane; hidden by default.", Capability: "exec.run", Provider: "exec", Risk: RiskExec, DefaultVisible: false, EnableEnv: "WINDOWS_CONTROL_MCP_ENABLE_EXEC", InputSchema: objectSchema(JSONObject{"argv": JSONObject{"type": "array", "items": JSONObject{"type": "string"}, "minItems": 1}, "cwd": JSONObject{"type": "string"}, "timeoutMs": JSONObject{"type": "number", "minimum": 100, "maximum": 60000, "default": 5000}, "acknowledgeIntrusive": JSONObject{"type": "boolean"}, "reason": JSONObject{"type": "string"}}, []string{"argv"})},
	{Name: "admin.request", Title: "Admin Request", Description: "Create a pending admin request without elevating the agent.", Capability: "admin.request", Provider: "admin-broker", Risk: RiskAdmin, DefaultVisible: false, EnableEnv: "WINDOWS_CONTROL_MCP_ENABLE_ADMIN_REQUEST", InputSchema: objectSchema(JSONObject{"action": JSONObject{"type": "string"}, "reason": JSONObject{"type": "string"}, "acknowledgeIntrusive": JSONObject{"type": "boolean"}, "expectedImpact": expectedImpactSchema}, []string{"action"})},
	{Name: "maa.run", Title: "Run Maa Pipeline", Description: "Run a gated Maa pipeline after dry-run scan; hidden by default.", Capability: "maa.pipeline", Provider: "maa", Risk: RiskWorkflow, DefaultVisible: false, EnableEnv: "WINDOWS_CONTROL_MCP_ENABLE_MAA_PIPELINE", InputSchema: objectSchema(JSONObject{"pipeline": JSONObject{"type": "object", "additionalProperties": true}, "windowHandleHash": JSONObject{"type": "string"}, "dryRun": JSONObject{"type": "boolean", "default": true}, "execute": JSONObject{"type": "boolean", "default": false}, "acknowledgeIntrusive": JSONObject{"type": "boolean"}, "expectedImpact": expectedImpactSchema, "reason": JSONObject{"type": "string"}}, []string{"pipeline"})},
	{Name: "workflow.run", Title: "Run Workflow", Description: "Run a gated serial workflow of allowlisted Windows Control MCP tools.", Capability: "workflow.run", Provider: "workflow", Risk: RiskWorkflow, DefaultVisible: false, EnableEnv: "WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW", InputSchema: objectSchema(JSONObject{"steps": JSONObject{"type": "array", "maxItems": 20, "items": JSONObject{"type": "object", "additionalProperties": true}}, "recoveryPatches": JSONObject{"type": "array", "maxItems": 8, "items": JSONObject{"type": "object", "additionalProperties": false}}, "dryRun": JSONObject{"type": "boolean"}, "expectedPlanId": JSONObject{"type": "string"}, "idempotencyKey": JSONObject{"type": "string"}, "recoveryPatchSourceAuditId": JSONObject{"type": "string"}, "acknowledgeIntrusive": JSONObject{"type": "boolean"}, "reason": JSONObject{"type": "string"}}, []string{"steps"})},
	{Name: "audit.query", Title: "Query Audit", Description: "Query compact local audit records; hidden by default.", Capability: "audit.query", Provider: "audit", Risk: RiskRead, DefaultVisible: false, EnableEnv: "WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY", InputSchema: objectSchema(JSONObject{"auditId": JSONObject{"type": "string"}, "planId": JSONObject{"type": "string"}, "idempotencyKey": JSONObject{"type": "string"}, "sourceAuditId": JSONObject{"type": "string"}, "recoveryPatchSourceAuditId": JSONObject{"type": "string"}, "action": JSONObject{"type": "string"}, "outcome": stringEnum([]string{"success", "failure"}), "since": JSONObject{"type": "string"}, "limit": JSONObject{"type": "number", "minimum": 1, "maximum": 50, "default": 10}, "maxScan": JSONObject{"type": "number", "minimum": 1, "maximum": 1000, "default": 200}, "includeSummary": JSONObject{"type": "boolean", "default": false}}, nil)},
	{Name: "dom.find", Title: "Find DOM Node", Description: "Optional CDP DOM resolver; hidden unless DOM provider is enabled.", Capability: "dom.provider", Provider: "dom", Risk: RiskOptional, DefaultVisible: false, EnableEnv: "WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER", InputSchema: objectSchema(JSONObject{"selector": JSONObject{"type": "string"}, "text": JSONObject{"type": "string"}, "role": JSONObject{"type": "string"}, "pageId": JSONObject{"type": "string"}, "pageUrl": JSONObject{"type": "string"}, "pageTitle": JSONObject{"type": "string"}}, nil)},
	{Name: "action.setValue", Title: "Set Value", Description: "Optional semantic set-value action; hidden by default.", Capability: "action.semantic.optional", Provider: "action-router", Risk: RiskOptional, DefaultVisible: false, EnableEnv: "WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS", InputSchema: objectSchema(JSONObject{"targetId": JSONObject{"type": "string"}, "value": JSONObject{"type": "string"}, "timeoutMs": JSONObject{"type": "number", "minimum": 50, "maximum": 5000, "default": 800}}, []string{"targetId", "value"})},
	{Name: "action.select", Title: "Select", Description: "Optional semantic select action; hidden by default.", Capability: "action.semantic.optional", Provider: "action-router", Risk: RiskOptional, DefaultVisible: false, EnableEnv: "WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS", InputSchema: objectSchema(JSONObject{"targetId": JSONObject{"type": "string"}, "value": JSONObject{"type": "string"}, "timeoutMs": JSONObject{"type": "number", "minimum": 50, "maximum": 5000, "default": 800}}, []string{"targetId", "value"})},
}

var ToolByName = func() map[string]ToolDefinition {
	byName := map[string]ToolDefinition{}
	for _, tool := range ToolCatalog {
		byName[tool.Name] = tool
	}
	return byName
}()

func ResolveAutomationProfile(env RuntimeEnv) string {
	if env["WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO"] == "1" {
		return "dev-auto"
	}
	profile := lower(env["WINDOWS_CONTROL_MCP_PROFILE"])
	if profile == "" {
		return "manual"
	}
	if profile == "full-auto" {
		return "dev-auto"
	}
	for _, name := range AutomationProfileNames {
		if profile == name {
			return profile
		}
	}
	return "manual"
}

func IsTrustedFullAuto(env RuntimeEnv) bool {
	return ResolveAutomationProfile(env) != "manual"
}

func IsToolEnabledByProfile(tool ToolDefinition, env RuntimeEnv) bool {
	if IsExplicitEnvOnlyToolName(tool.Name) {
		return false
	}
	profile := ResolveAutomationProfile(env)
	return stringSet(ListAutomationProfileToolNames(profile))[tool.Name]
}

func IsToolEnabled(tool ToolDefinition, env RuntimeEnv) bool {
	if IsExplicitEnvOnlyToolName(tool.Name) {
		return tool.DefaultVisible || (tool.EnableEnv != "" && env[tool.EnableEnv] == "1")
	}
	return tool.DefaultVisible || IsToolEnabledByProfile(tool, env) || (tool.EnableEnv != "" && env[tool.EnableEnv] == "1")
}

func ListVisibleToolDefinitions(env RuntimeEnv) []ToolDefinition {
	visible := []ToolDefinition{}
	for _, tool := range ToolCatalog {
		if IsToolEnabled(tool, env) {
			visible = append(visible, tool)
		}
	}
	return visible
}

func ListMCPToolDefinitions(env RuntimeEnv) []ToolDefinition {
	visible := ListVisibleToolDefinitions(env)
	next := make([]ToolDefinition, 0, len(visible))
	for _, tool := range visible {
		tool.InputSchema = WithMCPResponseControlProperties(tool.InputSchema)
		next = append(next, tool)
	}
	return next
}

func ListAutomationProfileToolNames(profile string) []string {
	desktop := []string{"clipboard.set", "window.focus", "window.restore", "dom.find", "action.setValue", "action.select"}
	input := append(append([]string{}, desktop...), "input.type", "input.key", "pointer.move", "pointer.click")
	system := append(append([]string{}, desktop...), "exec.run", "admin.request", "maa.run", "workflow.run")
	switch profile {
	case "desktop-auto":
		return desktop
	case "input-auto":
		return input
	case "system-auto":
		return system
	case "dev-auto":
		return append([]string{}, HiddenToolNames...)
	default:
		return nil
	}
}

func IsExplicitEnvOnlyToolName(name string) bool {
	return stringSet(ExplicitEnvOnlyToolNames)[name]
}

func ListEnvGatedToolNames() []string {
	names := []string{}
	for _, tool := range ToolCatalog {
		if tool.EnableEnv != "" {
			names = append(names, tool.Name)
		}
	}
	return names
}

func ProfileGateManifest(profile string) JSONObject {
	enabledHiddenTools := ListAutomationProfileToolNames(profile)
	enabledHiddenToolSet := stringSet(enabledHiddenTools)
	return JSONObject{
		"profile":                          profile,
		"profileGateToolScope":             "profile-gateable-hidden-tools",
		"toolCount":                        len(DefaultToolNames) + len(enabledHiddenTools),
		"enabledHiddenToolCount":           len(enabledHiddenTools),
		"enabledHiddenTools":               enabledHiddenTools,
		"excludedExplicitEnvOnlyToolCount": len(ExplicitEnvOnlyToolNames),
		"excludedExplicitEnvOnlyTools":     ExplicitEnvOnlyToolNames,
		"acknowledgementWaived":            profile != "manual",
		"physicalInputFallback":            intersects(enabledHiddenTools, []string{"input.type", "input.key", "pointer.move", "pointer.click"}),
		"systemExecution":                  intersects(enabledHiddenTools, []string{"exec.run", "admin.request"}),
		"workflowExecution":                enabledHiddenToolSet["workflow.run"],
		"maaPipeline":                      enabledHiddenToolSet["maa.run"],
		"allProfileGateableHiddenTools":    len(enabledHiddenTools) == len(HiddenToolNames),
		"allHiddenTools":                   len(enabledHiddenTools) == len(HiddenToolNames),
	}
}

func ListProfileGateManifests() []JSONObject {
	manifests := []JSONObject{}
	for _, profile := range AutomationProfileNames {
		manifests = append(manifests, ProfileGateManifest(profile))
	}
	return manifests
}

func intersects(left []string, right []string) bool {
	rightSet := stringSet(right)
	for _, value := range left {
		if rightSet[value] {
			return true
		}
	}
	return false
}

func ListCapabilityStates(env RuntimeEnv) []JSONObject {
	states := map[string]JSONObject{}
	order := []string{}
	for _, tool := range ToolCatalog {
		enabled := IsToolEnabled(tool, env)
		if existing, ok := states[tool.Capability]; ok {
			existing["enabled"] = existing["enabled"].(bool) || enabled
			existing["defaultVisible"] = existing["defaultVisible"].(bool) || tool.DefaultVisible
			existing["tools"] = append(existing["tools"].([]string), tool.Name)
			continue
		}
		order = append(order, tool.Capability)
		state := JSONObject{
			"capability":     tool.Capability,
			"enabled":        enabled,
			"defaultVisible": tool.DefaultVisible,
			"tools":          []string{tool.Name},
			"risk":           string(tool.Risk),
		}
		if tool.EnableEnv != "" {
			state["enableEnv"] = tool.EnableEnv
		}
		states[tool.Capability] = state
	}
	result := make([]JSONObject, 0, len(order))
	for _, capability := range order {
		result = append(result, states[capability])
	}
	return result
}

func lower(value string) string {
	b := []byte(value)
	for i, ch := range b {
		if ch >= 'A' && ch <= 'Z' {
			b[i] = ch + 32
		}
	}
	return string(b)
}

func stringSet(values []string) map[string]bool {
	set := map[string]bool{}
	for _, value := range values {
		set[value] = true
	}
	return set
}
