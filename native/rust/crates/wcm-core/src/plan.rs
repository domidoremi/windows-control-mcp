use std::collections::HashSet;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::catalog::DEFAULT_TOOL_NAMES;
use crate::runtime::strip_response_control_args;
use crate::types::JsonObject;

pub const WORKFLOW_MAX_STEPS: usize = 20;

pub fn is_workflow_allowlisted(tool_name: &str) -> bool {
    if DEFAULT_TOOL_NAMES.contains(&tool_name) {
        return true;
    }
    matches!(
        tool_name,
        "clipboard.set"
            | "window.focus"
            | "window.restore"
            | "action.setValue"
            | "action.select"
            | "dom.find"
            | "input.type"
            | "input.key"
            | "pointer.move"
            | "pointer.click"
            | "exec.run"
            | "admin.request"
            | "audit.query"
            | "maa.run"
    )
}

pub fn stable_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .filter_map(|k| {
                    let v = map.get(k)?;
                    let k_json = serde_json::to_string(k).ok()?;
                    Some(format!("{k_json}:{}", stable_json(v)))
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(stable_json).collect();
            format!("[{}]", parts.join(","))
        }
        _ => serde_json::to_string(value).unwrap_or_else(|_| "null".to_string()),
    }
}

pub fn plan_id(plan_input: &Value) -> String {
    let canonical = stable_json(plan_input);
    let digest = Sha256::digest(canonical.as_bytes());
    let mut hex = String::with_capacity(24);
    for byte in &digest[..12] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    format!("plan_{hex}")
}

#[allow(clippy::too_many_arguments)]
pub fn plan_diff(
    status: &str,
    tool_name: &str,
    current_plan_id: &str,
    expected_plan_id: &str,
    idempotency_key: &str,
    planned_tools: &[String],
    plan_input_fields: &[String],
    reason: &str,
    next_input_path: &str,
    next_input_value: Value,
    next_input_feasible: bool,
) -> JsonObject {
    let comparison = if reason == "idempotencyKey" {
        "idempotencyKey"
    } else if !expected_plan_id.is_empty() {
        "expectedPlanId"
    } else {
        "none"
    };
    let mut out = JsonObject::new();
    out.insert("status".to_string(), json!(status));
    out.insert("tool".to_string(), json!(tool_name));
    out.insert("comparison".to_string(), json!(comparison));
    out.insert("reason".to_string(), json!(reason));
    out.insert("changed".to_string(), json!(status == "changed"));
    out.insert("currentPlanId".to_string(), json!(current_plan_id));
    out.insert(
        "expectedPlanId".to_string(),
        if expected_plan_id.is_empty() {
            Value::Null
        } else {
            json!(expected_plan_id)
        },
    );
    out.insert(
        "expectedPlanKnown".to_string(),
        json!(!expected_plan_id.is_empty()),
    );
    out.insert("fieldDiffAvailable".to_string(), json!(false));
    out.insert(
        "expectedPlanRefreshRequired".to_string(),
        json!(status == "changed"),
    );
    out.insert("submitPlanRequired".to_string(), json!(status == "baseline"));
    out.insert(
        "idempotencyBindingAffected".to_string(),
        json!(status == "changed" && !idempotency_key.is_empty()),
    );
    out.insert("responseControlExcluded".to_string(), json!(true));
    out.insert(
        "responseControlArgsExcluded".to_string(),
        json!(["evidenceLevel", "maxOutputTokens"]),
    );
    out.insert("planInputFields".to_string(), json!(plan_input_fields));
    out.insert("plannedTools".to_string(), json!(planned_tools));
    out.insert("nextInputPath".to_string(), json!(next_input_path));
    out.insert("nextInputValue".to_string(), next_input_value);
    out.insert("nextInputFeasible".to_string(), json!(next_input_feasible));
    out
}

#[derive(Debug, Clone)]
pub struct AutomationPlan {
    pub action_type: String,
    pub action_tool_name: String,
    pub max_steps: usize,
    pub max_screenshots: usize,
    pub planned_steps: usize,
    pub planned_screenshots: usize,
    pub planned_tools: Vec<String>,
    pub planned_step_results: Vec<JsonObject>,
    pub plan_input_fields: Vec<String>,
    pub current_plan_id: String,
}

pub fn build_automation_plan(args: &JsonObject) -> Result<AutomationPlan, String> {
    let Some(resolve_args) = args.get("resolve").and_then(Value::as_object) else {
        return Err("automation.step requires resolve.".to_string());
    };
    if resolve_args.is_empty() {
        return Err("automation.step requires non-empty resolve.".to_string());
    }
    let action_args = args
        .get("action")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let action_type = action_args
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("preview")
        .to_string();
    let action_tool_name = match action_type.as_str() {
        "preview" => "target.preview",
        "click" => "action.click",
        "scroll" => "action.scroll",
        "setValue" => {
            if !action_args.get("value").is_some_and(Value::is_string) {
                return Err("automation.step action setValue requires action.value.".to_string());
            }
            "action.setValue"
        }
        "select" => {
            if !action_args.get("value").is_some_and(Value::is_string) {
                return Err("automation.step action select requires action.value.".to_string());
            }
            "action.select"
        }
        _ => return Err(format!("Unsupported automation.step action type: {action_type}")),
    }
    .to_string();

    let verify_args = args
        .get("verify")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let expected_verification = verify_args
        .get("expected")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let budget_args = args
        .get("budget")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let max_steps = budget_args
        .get("maxSteps")
        .and_then(Value::as_u64)
        .unwrap_or(4)
        .clamp(1, 4) as usize;
    let max_screenshots = budget_args
        .get("maxScreenshots")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .clamp(0, 1) as usize;
    let want_screenshot = verify_args
        .get("screenshot")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let want_preview = verify_args
        .get("preview")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let planned_screenshots = usize::from(want_screenshot);

    let mut planned_tools = vec!["target.resolve".to_string(), action_tool_name.clone()];
    if want_preview && action_type != "preview" {
        planned_tools.push("target.preview".to_string());
    }
    if planned_screenshots > 0 {
        planned_tools.push("screenshot.capture".to_string());
    }
    if !expected_verification.is_empty() {
        planned_tools.push("automation.verify".to_string());
    }

    let planned_step_results: Vec<JsonObject> = planned_tools
        .iter()
        .enumerate()
        .map(|(index, tool)| {
            let mut obj = JsonObject::new();
            obj.insert("index".to_string(), json!(index));
            obj.insert("tool".to_string(), json!(tool));
            obj.insert("planned".to_string(), json!(true));
            obj
        })
        .collect();

    let mut plan_input = JsonObject::new();
    plan_input.insert("resolve".to_string(), Value::Object(resolve_args.clone()));
    plan_input.insert("action".to_string(), Value::Object(action_args));
    plan_input.insert("verify".to_string(), Value::Object(verify_args));
    plan_input.insert(
        "budget".to_string(),
        json!({
            "maxSteps": max_steps,
            "maxScreenshots": max_screenshots,
            "plannedSteps": planned_tools.len(),
            "plannedScreenshots": planned_screenshots,
        }),
    );
    let mut plan_input_fields: Vec<String> = plan_input.keys().cloned().collect();
    plan_input_fields.sort();
    let current_plan_id = plan_id(&Value::Object(plan_input));

    Ok(AutomationPlan {
        action_type,
        action_tool_name,
        max_steps,
        max_screenshots,
        planned_steps: planned_tools.len(),
        planned_screenshots,
        planned_tools,
        planned_step_results,
        plan_input_fields,
        current_plan_id,
    })
}

#[derive(Debug, Clone)]
pub struct WorkflowStep {
    pub tool: String,
    pub arguments: JsonObject,
}

#[derive(Debug, Clone)]
pub struct WorkflowPlan {
    pub steps: Vec<WorkflowStep>,
    pub planned_tools: Vec<String>,
    pub plan_input_fields: Vec<String>,
    pub current_plan_id: String,
    pub applied_patch_count: usize,
}

pub fn build_workflow_plan(args: &JsonObject) -> Result<WorkflowPlan, String> {
    let Some(raw_steps) = args.get("steps").and_then(Value::as_array) else {
        return Err("workflow.run requires 1-20 steps.".to_string());
    };
    if raw_steps.is_empty() || raw_steps.len() > WORKFLOW_MAX_STEPS {
        return Err("workflow.run requires 1-20 steps.".to_string());
    }

    let mut steps = Vec::with_capacity(raw_steps.len());
    for raw in raw_steps {
        let Some(obj) = raw.as_object() else {
            return Err("Each workflow step must be an object.".to_string());
        };
        let tool = obj
            .get("tool")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !is_workflow_allowlisted(&tool) {
            return Err(format!("Workflow step tool '{tool}' is not allowlisted."));
        }
        let arguments = obj
            .get("arguments")
            .map(strip_response_control_args)
            .unwrap_or_default();
        steps.push(WorkflowStep { tool, arguments });
    }

    let mut applied_patch_count = 0usize;
    if let Some(patches) = args.get("recoveryPatches").and_then(Value::as_array) {
        let mut patched_indices = HashSet::new();
        for patch in patches {
            let Some(pobj) = patch.as_object() else {
                return Err("Each recoveryPatch must be an object.".to_string());
            };
            let Some(idx) = pobj.get("stepIndex").and_then(Value::as_u64) else {
                return Err("recoveryPatch requires numeric stepIndex.".to_string());
            };
            let idx = idx as usize;
            if idx >= steps.len() {
                return Err(format!("recoveryPatch stepIndex {idx} is out of range."));
            }
            if !patched_indices.insert(idx) {
                return Err(format!("Duplicate recoveryPatch for stepIndex {idx}."));
            }
            if let Some(arg_updates) = pobj.get("arguments").and_then(Value::as_object) {
                for (k, v) in arg_updates {
                    steps[idx].arguments.insert(k.clone(), v.clone());
                }
            }
            applied_patch_count += 1;
        }
    }

    let planned_tools: Vec<String> = steps.iter().map(|s| s.tool.clone()).collect();
    let plan_steps: Vec<Value> = steps
        .iter()
        .map(|s| json!({ "tool": s.tool, "arguments": Value::Object(s.arguments.clone()) }))
        .collect();
    let mut plan_input = JsonObject::new();
    plan_input.insert("steps".to_string(), Value::Array(plan_steps));
    plan_input.insert("serial".to_string(), json!(true));
    plan_input.insert("maxSteps".to_string(), json!(WORKFLOW_MAX_STEPS));
    plan_input.insert(
        "appliedRecoveryPatchCount".to_string(),
        json!(applied_patch_count),
    );
    let mut plan_input_fields: Vec<String> = plan_input.keys().cloned().collect();
    plan_input_fields.sort();
    let current_plan_id = plan_id(&Value::Object(plan_input));

    Ok(WorkflowPlan {
        steps,
        planned_tools,
        plan_input_fields,
        current_plan_id,
        applied_patch_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_json_and_plan_id_are_key_order_independent() {
        let a = json!({ "b": 1, "a": { "z": true, "m": [1, 2] } });
        let b = json!({ "a": { "m": [1, 2], "z": true }, "b": 1 });
        assert_eq!(stable_json(&a), stable_json(&b));
        assert_eq!(plan_id(&a), plan_id(&b));
    }

    #[test]
    fn plan_diff_builds_structured_mismatch_and_match_evidence() {
        let tools = vec!["observe.snapshot".to_string()];
        let fields = vec!["steps".to_string()];
        let mismatch = plan_diff(
            "changed",
            "workflow.run",
            "plan_curr",
            "plan_old",
            "idem_1",
            &tools,
            &fields,
            "plan changed",
            "expectedPlanId",
            json!("plan_curr"),
            true,
        );
        assert_eq!(mismatch["status"], json!("changed"));
        assert_eq!(mismatch["changed"], json!(true));
        assert_eq!(mismatch["currentPlanId"], json!("plan_curr"));
        assert_eq!(mismatch["expectedPlanId"], json!("plan_old"));
        assert_eq!(mismatch["idempotencyBindingAffected"], json!(true));
        assert_eq!(mismatch["nextInputFeasible"], json!(true));

        let matched = plan_diff(
            "matched",
            "workflow.run",
            "plan_curr",
            "plan_curr",
            "idem_1",
            &tools,
            &fields,
            "matched",
            "",
            Value::Null,
            false,
        );
        assert_eq!(matched["status"], json!("matched"));
        assert_eq!(matched["changed"], json!(false));
    }

    #[test]
    fn workflow_allowlist_and_empty_steps_validation() {
        assert!(is_workflow_allowlisted("observe.snapshot"));
        assert!(is_workflow_allowlisted("exec.run"));
        assert!(is_workflow_allowlisted("automation.step"));
        assert!(!is_workflow_allowlisted("workflow.run"));
        assert!(!is_workflow_allowlisted("nonexistent.tool"));
        let mut args = JsonObject::new();
        args.insert("steps".to_string(), json!([]));
        let err = build_workflow_plan(&args).unwrap_err();
        assert!(!err.is_empty());
    }
}
