use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::RwLock;

use serde_json::{Value, json};

use crate::SERVER_VERSION;
use crate::catalog::{
    DEFAULT_TOOL_NAMES, EXPLICIT_ENV_ONLY_TOOL_NAMES, HIDDEN_TOOL_NAMES, is_explicit_env_only_tool_name,
    is_tool_enabled, is_tool_enabled_by_profile, is_trusted_full_auto, list_capability_states,
    list_mcp_tool_definitions, list_profile_gate_manifests, list_profile_gate_profiles,
    list_visible_tool_definitions, profile_gate_manifest, resolve_automation_profile, tool_by_name,
    tool_catalog,
};
use crate::result::{failure, now_ms, success, trace_id};
use crate::types::{JsonObject, RuntimeEnv, ToolDefinition, ToolRisk};

pub const SCREENSHOT_MIN_INTERVAL_MS: i64 = 1000;
pub const MAX_IDEMPOTENCY_KEYS: usize = 100;
pub const AUTOMATION_STEP_REPLAY_PREFIX: &str = "automation.step:";
pub const WORKFLOW_RUN_REPLAY_PREFIX: &str = "workflow.run:";

#[derive(Debug, Clone)]
pub struct ObservationSession {
    pub id: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub cursor: usize,
    pub events: Vec<JsonObject>,
    pub hints: JsonObject,
    pub window_summary: Vec<JsonObject>,
}

#[derive(Debug, Clone)]
pub struct CompletedIdempotencyRecord {
    pub plan_id: String,
    pub data: JsonObject,
    pub source_audit_id: String,
}

#[derive(Default)]
struct RuntimeState {
    targets: HashMap<String, JsonObject>,
    sessions: HashMap<String, ObservationSession>,
    completed_idempotency_keys: HashMap<String, CompletedIdempotencyRecord>,
    completed_idempotency_order: Vec<String>,
    last_screenshot_at: i64,
}

pub struct Runtime {
    env: RuntimeEnv,
    state: RwLock<RuntimeState>,
}

impl Runtime {
    pub fn new(env: RuntimeEnv) -> Self {
        Self {
            env,
            state: RwLock::new(RuntimeState::default()),
        }
    }

    pub fn from_os_env() -> Self {
        Self::new(runtime_env_from_os())
    }

    pub fn env(&self) -> &RuntimeEnv {
        &self.env
    }

    pub fn list_tools(&self) -> Vec<ToolDefinition> {
        list_visible_tool_definitions(&self.env)
    }

    pub fn list_mcp_tools(&self) -> Vec<ToolDefinition> {
        list_mcp_tool_definitions(&self.env)
    }

    pub fn get_target(&self, target_id: &str) -> Option<JsonObject> {
        let guard = self.state.read().ok()?;
        guard.targets.get(target_id).cloned()
    }

    pub fn set_target(&self, target_id: impl Into<String>, target: JsonObject) {
        if let Ok(mut guard) = self.state.write() {
            guard.targets.insert(target_id.into(), target);
        }
    }

    pub fn last_screenshot_timestamp(&self) -> i64 {
        self.state
            .read()
            .map_or(0, |guard| guard.last_screenshot_at)
    }

    pub fn set_last_screenshot_timestamp(&self, timestamp: i64) {
        if let Ok(mut guard) = self.state.write() {
            guard.last_screenshot_at = timestamp;
        }
    }

    pub fn get_completed_idempotency_record(
        &self,
        replay_key: &str,
    ) -> Option<CompletedIdempotencyRecord> {
        let guard = self.state.read().ok()?;
        guard.completed_idempotency_keys.get(replay_key).cloned()
    }

    pub fn remember_completed_idempotency_record(
        &self,
        replay_key: impl Into<String>,
        record: CompletedIdempotencyRecord,
    ) {
        let replay_key = replay_key.into();
        let Ok(mut guard) = self.state.write() else {
            return;
        };
        if !guard.completed_idempotency_keys.contains_key(&replay_key) {
            guard.completed_idempotency_order.push(replay_key.clone());
        }
        guard
            .completed_idempotency_keys
            .insert(replay_key.clone(), record);

        let replay_prefix = replay_key
            .find(':')
            .map(|idx| &replay_key[..=idx])
            .unwrap_or("");

        let mut namespace_count = guard
            .completed_idempotency_keys
            .keys()
            .filter(|k| replay_prefix.is_empty() || k.starts_with(replay_prefix))
            .count();

        while namespace_count > MAX_IDEMPOTENCY_KEYS {
            let oldest_pos = guard
                .completed_idempotency_order
                .iter()
                .position(|k| replay_prefix.is_empty() || k.starts_with(replay_prefix));
            let Some(pos) = oldest_pos else {
                break;
            };
            let oldest_key = guard.completed_idempotency_order.remove(pos);
            guard.completed_idempotency_keys.remove(&oldest_key);
            namespace_count = namespace_count.saturating_sub(1);
        }
    }

    fn store_session(&self, session: ObservationSession) {
        if let Ok(mut guard) = self.state.write() {
            guard.sessions.insert(session.id.clone(), session);
        }
    }

    fn delete_session(&self, session_id: &str) -> bool {
        self.state
            .write()
            .is_ok_and(|mut guard| guard.sessions.remove(session_id).is_some())
    }

    fn live_session(&self, session_id: &str) -> Option<ObservationSession> {
        let mut guard = self.state.write().ok()?;
        let session = guard.sessions.get(session_id)?;
        if now_ms() >= session.expires_at {
            guard.sessions.remove(session_id);
            return None;
        }
        Some(session.clone())
    }

    pub fn run_tool(&self, name: &str, raw_args: &Value) -> JsonObject {
        let started_at = now_ms();
        let args = strip_response_control_args(raw_args);
        let Some(tool) = tool_by_name(name) else {
            let unknown = unknown_tool();
            let mut ev = JsonObject::new();
            ev.insert("name".to_string(), json!(name));
            return failure(
                &unknown,
                started_at,
                "validation_failed",
                format!("Unknown tool: {name}"),
                "Use capabilities.list or tools/list to inspect supported tools.",
                ev,
                false,
            );
        };

        if !is_tool_enabled(&tool, &self.env) {
            let enable_env = tool.enable_env.unwrap_or("");
            let profile_gate_profiles = list_profile_gate_profiles(tool.name);
            let recovery_summary = json!({
                "action": "refresh-plan",
                "nextTool": "same-tool",
                "nextEvidenceLevel": "summary",
                "nextInputPath": format!("env.{enable_env}"),
                "nextInputValue": "1",
                "nextInputFeasible": false,
                "nextRetryClass": "plan-refresh",
                "profileGateProfiles": profile_gate_profiles,
                "profileGateProfileCount": profile_gate_profiles.len(),
            });
            let mut ev = JsonObject::new();
            ev.insert("enableEnv".to_string(), json!(enable_env));
            ev.insert("defaultVisible".to_string(), json!(tool.default_visible));
            ev.insert(
                "automationProfile".to_string(),
                json!(resolve_automation_profile(&self.env)),
            );
            ev.insert(
                "explicitEnvOnly".to_string(),
                json!(is_explicit_env_only_tool_name(tool.name)),
            );
            ev.insert(
                "profileGateable".to_string(),
                json!(!profile_gate_profiles.is_empty()),
            );
            ev.insert("profileGateProfiles".to_string(), json!(profile_gate_profiles));
            ev.insert("recoverySummary".to_string(), recovery_summary);
            ev.insert(
                "executionSummary".to_string(),
                json!({
                    "state": "blocked",
                    "stepsRun": 0,
                    "failedStep": tool.name,
                    "errorCode": "capability_disabled",
                }),
            );
            return failure(
                &tool,
                started_at,
                "capability_disabled",
                format!("{} is hidden because {} is disabled.", tool.name, tool.capability),
                format!("Set {enable_env}=1 only for a trusted profile, then retry."),
                ev,
                true,
            );
        }

        match name {
            "health" => self.health(&tool, started_at),
            "capabilities.list" => self.capabilities(&tool, started_at, &args),
            "provider.health" => self.provider_health(&tool, started_at, &args),
            "observe.start" => self.observe_start(&tool, started_at, &args),
            "observe.snapshot" => self.observe_snapshot(&tool, started_at, &args),
            "observe.events" => self.observe_events(&tool, started_at, &args),
            "observe.stop" => self.observe_stop(&tool, started_at, &args),
            _ => self.dispatch_provider_tool(&tool, started_at, &args),
        }
    }

    fn health(&self, tool: &ToolDefinition, started_at: i64) -> JsonObject {
        let visible: Vec<&str> = self.list_tools().into_iter().map(|t| t.name).collect();
        let profile = resolve_automation_profile(&self.env);
        let mut data = JsonObject::new();
        data.insert("name".to_string(), json!("windows-control-mcp"));
        data.insert("version".to_string(), json!(SERVER_VERSION));
        data.insert("nativeRuntime".to_string(), json!("rust"));
        data.insert("pid".to_string(), json!(std::process::id()));
        data.insert("platform".to_string(), json!(std::env::consts::OS));
        data.insert("arch".to_string(), json!(std::env::consts::ARCH));
        data.insert("defaultTools".to_string(), json!(DEFAULT_TOOL_NAMES));
        data.insert("visibleTools".to_string(), json!(visible));
        data.insert("hiddenTools".to_string(), json!(HIDDEN_TOOL_NAMES));
        data.insert(
            "trustedFullAuto".to_string(),
            json!(is_trusted_full_auto(&self.env)),
        );
        data.insert("automationProfile".to_string(), json!(profile));
        data.insert("agentAutoStart".to_string(), json!(false));
        data.insert("heavyProvidersStarted".to_string(), json!(false));

        let cwd = std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let mut evidence = JsonObject::new();
        evidence.insert("cwd".to_string(), json!(cwd));
        evidence.insert("automationProfile".to_string(), json!(profile));
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        evidence.insert(
            "policy".to_string(),
            json!("Native Rust adapter does not auto-start the agent or native providers."),
        );
        success(tool, started_at, data, evidence)
    }

    fn capabilities(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let include_hidden = args
            .get("includeHidden")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut visible_tools: Vec<&str> = Vec::new();
        let mut enabled_optional_tools: Vec<&str> = Vec::new();
        for item in self.list_tools() {
            visible_tools.push(item.name);
            if !item.default_visible {
                enabled_optional_tools.push(item.name);
            }
        }
        let tools: Vec<&str> = if include_hidden {
            let mut seen = HashSet::new();
            let mut all = Vec::new();
            for &name in DEFAULT_TOOL_NAMES
                .iter()
                .chain(HIDDEN_TOOL_NAMES.iter())
                .chain(visible_tools.iter())
            {
                if seen.insert(name) {
                    all.push(name);
                }
            }
            all
        } else {
            visible_tools.clone()
        };

        let hidden_for_response: Vec<&str> = if include_hidden {
            HIDDEN_TOOL_NAMES.to_vec()
        } else {
            Vec::new()
        };

        let profile = resolve_automation_profile(&self.env);
        let active_manifest = profile_gate_manifest(profile);
        let mut policy_manifest = JsonObject::new();
        policy_manifest.insert("activeProfile".to_string(), json!(profile));
        policy_manifest.insert(
            "trustedFullAuto".to_string(),
            json!(is_trusted_full_auto(&self.env)),
        );
        policy_manifest.insert("visibleToolCount".to_string(), json!(visible_tools.len()));
        policy_manifest.insert(
            "enabledOptionalTools".to_string(),
            json!(enabled_optional_tools),
        );
        policy_manifest.insert(
            "explicitEnvOnlyTools".to_string(),
            json!(EXPLICIT_ENV_ONLY_TOOL_NAMES),
        );
        policy_manifest.insert("activeProfileGate".to_string(), Value::Object(active_manifest));
        policy_manifest.insert(
            "profiles".to_string(),
            Value::Array(
                list_profile_gate_manifests()
                    .into_iter()
                    .map(Value::Object)
                    .collect(),
            ),
        );

        let mut data = JsonObject::new();
        data.insert("tools".to_string(), json!(tools));
        data.insert("defaultTools".to_string(), json!(DEFAULT_TOOL_NAMES));
        data.insert("hiddenTools".to_string(), json!(hidden_for_response));
        data.insert(
            "capabilities".to_string(),
            Value::Array(
                list_capability_states(&self.env)
                    .into_iter()
                    .map(Value::Object)
                    .collect(),
            ),
        );
        data.insert("policyManifest".to_string(), Value::Object(policy_manifest));

        let mut evidence = JsonObject::new();
        evidence.insert(
            "trustedFullAuto".to_string(),
            json!(is_trusted_full_auto(&self.env)),
        );
        evidence.insert("automationProfile".to_string(), json!(profile));
        evidence.insert(
            "enabledOptionalTools".to_string(),
            json!(enabled_optional_tools),
        );
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        evidence.insert("heavyProvidersStarted".to_string(), json!(false));

        success(tool, started_at, data, evidence)
    }

    fn provider_health(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let requested: Vec<String> = args
            .get("providers")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();

        let mut providers = JsonObject::new();
        let all_statuses = [
            ("core", "available"),
            ("windows-rust", if cfg!(windows) { "available" } else { "unavailable" }),
            ("uia", if cfg!(windows) { "available" } else { "unavailable" }),
            ("dom", "unconfigured"),
            ("maa", "unconfigured"),
            ("agent", "stopped"),
        ];
        for (provider_name, status) in all_statuses {
            if requested.is_empty() || requested.iter().any(|r| r == provider_name) {
                providers.insert(
                    provider_name.to_string(),
                    json!({
                        "provider": provider_name,
                        "status": status,
                        "nativeRuntime": "rust",
                    }),
                );
            }
        }

        let mut data = JsonObject::new();
        data.insert("providers".to_string(), Value::Object(providers));
        let mut evidence = JsonObject::new();
        evidence.insert("requested".to_string(), json!(requested));
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, evidence)
    }

    fn observe_start(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let ttl_ms = args
            .get("ttlMs")
            .and_then(Value::as_i64)
            .unwrap_or(300_000)
            .clamp(1_000, 1_800_000);
        let include_window_summary = args
            .get("includeWindowSummary")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let hints = args
            .get("hints")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let now = now_ms();
        let session_id = format!("obs_{}", trace_id());
        let expires_at = now.saturating_add(ttl_ms);
        let session = ObservationSession {
            id: session_id.clone(),
            created_at: now,
            expires_at,
            cursor: 0,
            events: Vec::new(),
            hints,
            window_summary: Vec::new(),
        };
        self.store_session(session);

        let mut data = JsonObject::new();
        data.insert("sessionId".to_string(), json!(session_id));
        data.insert("ttlMs".to_string(), json!(ttl_ms));
        data.insert("expiresAt".to_string(), json!(expires_at));
        data.insert("providerState".to_string(), json!("lightweight"));
        data.insert("initialWindowSummary".to_string(), json!([]));
        data.insert(
            "budget".to_string(),
            json!({
                "screenshotsStarted": 0,
                "fullUiaScansStarted": 0,
                "ocrJobsStarted": 0,
            }),
        );

        let mut evidence = JsonObject::new();
        evidence.insert(
            "policy".to_string(),
            json!("No screenshot, OCR, or full UIA scan was started."),
        );
        evidence.insert(
            "includeWindowSummary".to_string(),
            json!(include_window_summary),
        );
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, evidence)
    }

    fn observe_snapshot(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let session_id = args.get("sessionId").and_then(Value::as_str).unwrap_or("");
        let Some(session) = self.live_session(session_id) else {
            let mut ev = JsonObject::new();
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                "target_not_found",
                "Observation session was not found or expired.",
                "Call observe.start to create a fresh session.",
                ev,
                false,
            );
        };
        let mut data = JsonObject::new();
        data.insert("sessionId".to_string(), json!(session.id));
        data.insert("createdAt".to_string(), json!(session.created_at));
        data.insert("expiresAt".to_string(), json!(session.expires_at));
        data.insert(
            "knownWindows".to_string(),
            Value::Array(session.window_summary.into_iter().map(Value::Object).collect()),
        );
        data.insert("eventCursor".to_string(), json!(session.cursor));
        data.insert(
            "budgetUsage".to_string(),
            json!({
                "eventsBuffered": session.events.len(),
                "screenshotsStarted": 0,
                "fullUiaScansStarted": 0,
                "ocrJobsStarted": 0,
            }),
        );
        let mut evidence = JsonObject::new();
        evidence.insert("cacheOnly".to_string(), json!(true));
        evidence.insert(
            "stalenessMs".to_string(),
            json!(now_ms().saturating_sub(session.created_at)),
        );
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, evidence)
    }

    fn observe_events(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let session_id = args.get("sessionId").and_then(Value::as_str).unwrap_or("");
        let Some(session) = self.live_session(session_id) else {
            let mut ev = JsonObject::new();
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                "target_not_found",
                "Observation session was not found or expired.",
                "Call observe.start to create a fresh session.",
                ev,
                false,
            );
        };
        let cursor = args
            .get("cursor")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(session.events.len() as u64) as usize;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(25)
            .clamp(1, 100) as usize;
        let end = cursor.saturating_add(limit).min(session.events.len());
        let events: Vec<Value> = session.events[cursor..end]
            .iter()
            .cloned()
            .map(Value::Object)
            .collect();
        let next_cursor = cursor + events.len();

        let mut data = JsonObject::new();
        data.insert("sessionId".to_string(), json!(session.id));
        data.insert("cursor".to_string(), json!(cursor));
        data.insert("nextCursor".to_string(), json!(next_cursor));
        data.insert("events".to_string(), Value::Array(events));
        data.insert("bounded".to_string(), json!(true));

        let mut evidence = JsonObject::new();
        evidence.insert("bufferSize".to_string(), json!(session.events.len()));
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, evidence)
    }

    fn observe_stop(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let session_id = args.get("sessionId").and_then(Value::as_str).unwrap_or("");
        let existed = self.delete_session(session_id);
        let mut data = JsonObject::new();
        data.insert("sessionId".to_string(), json!(session_id));
        data.insert("stopped".to_string(), json!(existed));
        let mut evidence = JsonObject::new();
        evidence.insert("releasedBuffers".to_string(), json!(existed));
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, evidence)
    }

    pub fn intrusive_action_preflight(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> Option<JsonObject> {
        if is_tool_enabled_by_profile(tool, &self.env) {
            return None;
        }
        if args.get("acknowledgeIntrusive").and_then(Value::as_bool) != Some(true) {
            return Some(self.intrusive_preflight_failure(
                tool,
                started_at,
                "acknowledgeIntrusive",
                "acknowledgeIntrusive",
                json!(true),
                true,
                None,
                format!("{} requires acknowledgeIntrusive=true.", tool.name),
                "Provide acknowledgeIntrusive=true, reason, and expectedImpact after reviewing the risk.",
            ));
        }
        let reason = args
            .get("reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if reason.is_empty() {
            return Some(self.intrusive_preflight_failure(
                tool,
                started_at,
                "reason",
                "reason",
                Value::Null,
                false,
                None,
                format!("{} requires a reason.", tool.name),
                "Provide a concise reason for the intrusive operation.",
            ));
        }
        if tool.risk == ToolRisk::Intrusive {
            let required_impact = required_intrusive_impact(tool);
            let has_impact = args
                .get("expectedImpact")
                .and_then(Value::as_array)
                .is_some_and(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|item| item == required_impact)
                });
            if !has_impact {
                return Some(self.intrusive_preflight_failure(
                    tool,
                    started_at,
                    "expectedImpact",
                    "expectedImpact",
                    json!(required_impact),
                    true,
                    Some(required_impact),
                    format!(
                        "{} requires expectedImpact to include {}.",
                        tool.name, required_impact
                    ),
                    "Add the required expectedImpact after reviewing the visible side effect.",
                ));
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn intrusive_preflight_failure(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        reason: &str,
        next_input_path: &str,
        next_input_value: Value,
        next_input_feasible: bool,
        required_impact: Option<&str>,
        message: String,
        next_action: &str,
    ) -> JsonObject {
        let mut evidence = JsonObject::new();
        evidence.insert("risk".to_string(), json!(tool.risk.as_str()));
        evidence.insert(
            "automationProfile".to_string(),
            json!(resolve_automation_profile(&self.env)),
        );
        evidence.insert(
            "trustedFullAuto".to_string(),
            json!(is_trusted_full_auto(&self.env)),
        );
        evidence.insert(
            "planSummary".to_string(),
            json!({
                "status": "plan-blocked",
                "readyToRun": false,
                "willExecute": false,
                "blockedReason": reason,
                "recommendedAction": "submit-plan",
            }),
        );
        evidence.insert(
            "auditSummary".to_string(),
            json!({
                "state": "skipped-plan-blocked",
                "required": false,
                "willWrite": false,
                "written": false,
                "reason": reason,
            }),
        );
        evidence.insert(
            "recoverySummary".to_string(),
            json!({
                "status": "recommended",
                "action": "submit-plan",
                "recoveryState": "ready-to-submit",
                "nextTool": "same-tool",
                "nextEvidenceLevel": "summary",
                "retryable": true,
                "reason": reason,
                "nextPlanRequired": false,
                "nextInputPath": next_input_path,
                "nextInputValue": next_input_value,
                "nextInputFeasible": next_input_feasible,
                "nextRetryClass": "input-refinement",
            }),
        );
        evidence.insert(
            "executionSummary".to_string(),
            json!({
                "state": "blocked",
                "serial": true,
                "plannedSteps": 1,
                "stepsRun": 0,
                "stoppedAt": Value::Null,
                "failedStep": tool.name,
                "errorCode": "intrusive_ack_required",
            }),
        );
        evidence.insert("provider".to_string(), json!(tool.provider));
        evidence.insert("nativeRuntime".to_string(), json!("rust"));
        evidence.insert("acknowledgementVia".to_string(), json!("tool-arguments"));
        if let Some(impact) = required_impact {
            evidence.insert("requiredImpact".to_string(), json!(impact));
        }
        failure(
            tool,
            started_at,
            "intrusive_ack_required",
            message,
            next_action,
            evidence,
            true,
        )
    }

    fn dispatch_provider_tool(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        if matches!(
            tool.risk,
            ToolRisk::Intrusive | ToolRisk::Exec | ToolRisk::Admin
        ) && let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args)
        {
            return blocked;
        }
        let mut ev = JsonObject::new();
        ev.insert("provider".to_string(), json!(tool.provider));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        ev.insert("requestedTool".to_string(), json!(tool.name));
        failure(
            tool,
            started_at,
            "provider_unavailable",
            format!("Provider {} for {} is not yet wired in this phase.", tool.provider, tool.name),
            "Check provider.health for available providers.",
            ev,
            true,
        )
    }
}

pub fn runtime_env_from_os() -> RuntimeEnv {
    std::env::vars().collect::<BTreeMap<String, String>>()
}

pub fn strip_response_control_args(raw_args: &Value) -> JsonObject {
    let mut out = raw_args
        .as_object()
        .cloned()
        .unwrap_or_default();
    out.remove("evidenceLevel");
    out.remove("maxOutputTokens");
    out
}

pub fn required_intrusive_impact(tool: &ToolDefinition) -> &'static str {
    if tool.name == "window.focus" {
        return "foregroundMayChange";
    }
    if tool.name == "window.restore" {
        return "windowMayRestore";
    }
    if tool.name == "pointer.click" {
        return "pointerClicked";
    }
    if tool.capability == "input.keyboard" {
        return "keyboardInput";
    }
    "pointerMoved"
}

pub fn all_catalog_tool_names() -> Vec<&'static str> {
    tool_catalog().into_iter().map(|t| t.name).collect()
}

fn unknown_tool() -> ToolDefinition {
    ToolDefinition {
        name: "unknown",
        title: "Unknown",
        description: "Unknown tool",
        capability: "unknown",
        provider: "core",
        risk: ToolRisk::Read,
        default_visible: false,
        enable_env: None,
        input_schema: JsonObject::new(),
    }
}
