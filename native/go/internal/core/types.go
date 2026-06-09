package core

type JSONObject map[string]any

type RuntimeEnv map[string]string

type ToolRisk string

const (
	RiskRead      ToolRisk = "read"
	RiskObserve   ToolRisk = "observe"
	RiskLowImpact ToolRisk = "low-impact"
	RiskOptional  ToolRisk = "optional"
	RiskIntrusive ToolRisk = "intrusive"
	RiskAdmin     ToolRisk = "admin"
	RiskExec      ToolRisk = "exec"
	RiskWorkflow  ToolRisk = "workflow"
)

var ToolErrorCodes = []string{
	"capability_disabled",
	"intrusive_ack_required",
	"intrusive_fallback_required",
	"permission_boundary",
	"target_not_found",
	"stale_target",
	"provider_unavailable",
	"budget_exceeded",
	"verification_failed",
	"validation_failed",
	"internal_error",
}

type ToolDefinition struct {
	Name           string
	Title          string
	Description    string
	Capability     string
	Provider       string
	Risk           ToolRisk
	DefaultVisible bool
	EnableEnv      string
	InputSchema    JSONObject
}
