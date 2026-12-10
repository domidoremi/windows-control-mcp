use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::RwLock;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde_json::{Value, json};

use crate::SERVER_VERSION;
use crate::admin::create_admin_request;
use crate::audit::{query_audit_records, write_audit_record};
use crate::catalog::{
    DEFAULT_TOOL_NAMES, EXPLICIT_ENV_ONLY_TOOL_NAMES, HIDDEN_TOOL_NAMES, is_explicit_env_only_tool_name,
    is_tool_enabled, is_tool_enabled_by_profile, is_trusted_full_auto, list_capability_states,
    list_mcp_tool_definitions, list_profile_gate_manifests, list_profile_gate_profiles,
    list_visible_tool_definitions, profile_gate_manifest, resolve_automation_profile, tool_by_name,
    tool_catalog,
};
use crate::exec::run_argv_command;
use crate::plan::{build_automation_plan, build_workflow_plan, plan_diff};
use crate::providers::{ProviderError, clipboard, dom, input, maa, screenshot, uia, window};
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
            "window.list" => self.window_list(&tool, started_at, &args),
            "window.active" => self.window_active(&tool, started_at),
            "window.focus" => self.window_focus(&tool, started_at, &args),
            "window.restore" => self.window_restore(&tool, started_at, &args),
            "clipboard.get" => self.clipboard_get(&tool, started_at, &args),
            "clipboard.set" => self.clipboard_set(&tool, started_at, &args),
            "pointer.move" => self.pointer_move(&tool, started_at, &args),
            "pointer.click" => self.pointer_click(&tool, started_at, &args),
            "input.type" => self.input_type(&tool, started_at, &args),
            "input.key" => self.input_key(&tool, started_at, &args),
            "screenshot.capture" => self.screenshot_capture(&tool, started_at, &args),
            "target.resolve" => self.target_resolve(&tool, started_at, &args),
            "target.preview" => self.target_preview(&tool, started_at, &args),
            "action.click" => self.action_click(&tool, started_at, &args),
            "action.scroll" => self.action_scroll(&tool, started_at, &args),
            "action.setValue" => self.action_set_value(&tool, started_at, &args),
            "action.select" => self.action_select(&tool, started_at, &args),
            "dom.find" => self.dom_find(&tool, started_at, &args),
            "maa.run" => self.maa_run(&tool, started_at, &args),
            "exec.run" => self.exec_run(&tool, started_at, &args),
            "admin.request" => self.admin_request(&tool, started_at, &args),
            "audit.query" => self.audit_query(&tool, started_at, &args),
            "automation.step" => self.automation_step(&tool, started_at, &args),
            "workflow.run" => self.workflow_run(&tool, started_at, &args),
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
            (
                "dom",
                if dom::cdp_endpoint(&self.env).is_some() {
                    "configured"
                } else {
                    "unconfigured"
                },
            ),
            ("maa", if maa::maa_mode(&self.env) == "mock" { "mock" } else if cfg!(windows) { "available" } else { "unavailable" }),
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

    fn window_list(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(50)
            .clamp(1, 200) as usize;
        let include_untitled = args
            .get("includeUntitled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        match window::window_list(limit, include_untitled) {
            Ok(payload) => {
                let windows = payload
                    .get("windows")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                let count = payload.get("count").cloned().unwrap_or_else(|| json!(0));
                let mut data = JsonObject::new();
                data.insert("windows".to_string(), windows);
                data.insert("count".to_string(), count);
                data.insert("limitedTo".to_string(), json!(limit));
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("windows-rust"));
                ev.insert("rawHandlesRedacted".to_string(), json!(true));
                ev.insert("boundsProvider".to_string(), json!("rust-win32"));
                ev.insert("mode".to_string(), json!("rust-win32"));
                ev.insert("windowsStatus".to_string(), json!("available"));
                ev.insert("hostTransport".to_string(), json!("in-process"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                ev.insert("nativeHostRoute".to_string(), json!(true));
                ev.insert("limit".to_string(), json!(limit));
                ev.insert("includeUntitled".to_string(), json!(include_untitled));
                success(tool, started_at, data, ev)
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Run this tool on Windows with the Rust in-process Windows provider.",
            ),
        }
    }

    fn window_active(&self, tool: &ToolDefinition, started_at: i64) -> JsonObject {
        match window::window_active() {
            Ok(payload) => {
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("windows-rust"));
                ev.insert("mode".to_string(), json!("rust-win32"));
                ev.insert("hostTransport".to_string(), json!("in-process"));
                ev.insert("windowsStatus".to_string(), json!("available"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                ev.insert("nativeHostRoute".to_string(), json!(true));
                success(tool, started_at, payload, ev)
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Run this tool on Windows with the Rust in-process Windows provider.",
            ),
        }
    }

    fn window_focus(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let hash = args
            .get("windowHandleHash")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if hash.is_empty() {
            return self.validation_failure(tool, started_at, "window.focus requires windowHandleHash.");
        }
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        match window::window_focus(hash) {
            Ok(payload) => {
                let mut data = JsonObject::new();
                data.insert("action".to_string(), Value::Object(payload.clone()));
                data.insert("windowHandleHash".to_string(), json!(hash));
                success(tool, started_at, data, self.intrusive_action_evidence(&payload))
            }
            Err(err) => {
                let next = if err.code == "intrusive_fallback_required" {
                    "Run window.restore before retrying window.focus."
                } else {
                    "Run window.list to obtain a valid windowHandleHash."
                };
                self.windows_provider_failure(tool, started_at, &err, next)
            }
        }
    }

    fn window_restore(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let hash = args
            .get("windowHandleHash")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if hash.is_empty() {
            return self.validation_failure(tool, started_at, "window.restore requires windowHandleHash.");
        }
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        match window::window_restore(hash) {
            Ok(payload) => {
                let mut data = JsonObject::new();
                data.insert("action".to_string(), Value::Object(payload.clone()));
                data.insert("windowHandleHash".to_string(), json!(hash));
                success(tool, started_at, data, self.intrusive_action_evidence(&payload))
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Run window.list to obtain a valid windowHandleHash.",
            ),
        }
    }

    fn clipboard_get(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let include_text = args
            .get("includeText")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let max_chars = args
            .get("maxChars")
            .and_then(Value::as_u64)
            .unwrap_or(200_000)
            .min(200_000) as usize;
        match clipboard::clipboard_get(max_chars, include_text) {
            Ok(payload) => {
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("windows-rust"));
                ev.insert("mode".to_string(), json!("rust-win32"));
                ev.insert("hostTransport".to_string(), json!("in-process"));
                ev.insert("includeText".to_string(), json!(include_text));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                ev.insert("nativeHostRoute".to_string(), json!(true));
                success(tool, started_at, payload, ev)
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Verify clipboard access on Windows and retry.",
            ),
        }
    }

    fn clipboard_set(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let Some(text) = args.get("text").and_then(Value::as_str) else {
            let mut ev = JsonObject::new();
            ev.insert("provider".to_string(), json!("windows-rust"));
            ev.insert("wroteText".to_string(), json!(false));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                "validation_failed",
                "clipboard.set requires string text.",
                "Pass a string text argument.",
                ev,
                false,
            );
        };
        match clipboard::clipboard_set(text) {
            Ok(payload) => {
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("windows-rust"));
                ev.insert("mode".to_string(), json!("rust-win32"));
                ev.insert("hostTransport".to_string(), json!("in-process"));
                ev.insert("wroteText".to_string(), json!(true));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                ev.insert("nativeHostRoute".to_string(), json!(true));
                success(tool, started_at, payload, ev)
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Verify clipboard access on Windows and retry.",
            ),
        }
    }

    fn pointer_move(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let Some((x, y)) = extract_xy(args) else {
            return self.validation_failure(tool, started_at, "pointer.move requires numeric x and y.");
        };
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        match input::pointer_move(x, y) {
            Ok(payload) => {
                let mut data = JsonObject::new();
                data.insert("action".to_string(), Value::Object(payload.clone()));
                data.insert("x".to_string(), json!(x));
                data.insert("y".to_string(), json!(y));
                success(tool, started_at, data, self.intrusive_action_evidence(&payload))
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Check provider.health for Windows availability, then retry with visible screen coordinates.",
            ),
        }
    }

    fn pointer_click(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let Some((x, y)) = extract_xy(args) else {
            return self.validation_failure(tool, started_at, "pointer.click requires numeric x and y.");
        };
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        match input::pointer_click(x, y) {
            Ok(payload) => {
                let mut data = JsonObject::new();
                data.insert("action".to_string(), Value::Object(payload.clone()));
                data.insert("x".to_string(), json!(x));
                data.insert("y".to_string(), json!(y));
                success(tool, started_at, data, self.intrusive_action_evidence(&payload))
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Check provider.health for Windows availability, then retry with visible screen coordinates.",
            ),
        }
    }

    fn input_type(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let text = args.get("text").and_then(Value::as_str).unwrap_or("");
        if text.is_empty() {
            return self.validation_failure(tool, started_at, "input.type requires non-empty text.");
        }
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        match input::keyboard_type(text) {
            Ok(payload) => {
                let mut data = JsonObject::new();
                data.insert("action".to_string(), Value::Object(payload.clone()));
                data.insert("textLength".to_string(), json!(text.len()));
                success(tool, started_at, data, self.intrusive_action_evidence(&payload))
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Focus the target control through a trusted profile, then retry keyboard fallback.",
            ),
        }
    }

    fn input_key(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let key = args
            .get("key")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if key.is_empty() {
            return self.validation_failure(tool, started_at, "input.key requires key.");
        }
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        match input::keyboard_key(key) {
            Ok(payload) => {
                let mut data = JsonObject::new();
                data.insert("action".to_string(), Value::Object(payload.clone()));
                data.insert("key".to_string(), json!(key));
                success(tool, started_at, data, self.intrusive_action_evidence(&payload))
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Focus the target control through a trusted profile, then retry keyboard fallback.",
            ),
        }
    }

    fn screenshot_capture(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let now = now_ms();
        let last = self.last_screenshot_timestamp();
        let bypass_throttle = self
            .env
            .get("WINDOWS_CONTROL_MCP_DISABLE_SCREENSHOT_THROTTLE")
            .is_some_and(|v| v == "1");
        if !bypass_throttle && last > 0 && now.saturating_sub(last) < SCREENSHOT_MIN_INTERVAL_MS {
            let mut ev = JsonObject::new();
            ev.insert("provider".to_string(), json!("windows-rust"));
            ev.insert("minIntervalMs".to_string(), json!(SCREENSHOT_MIN_INTERVAL_MS));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                "budget_exceeded",
                "screenshot.capture is throttled to at most once per second.",
                "Wait briefly before requesting another screenshot.",
                ev,
                true,
            );
        }

        let include_pixels = args
            .get("includePixels")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut window_hash = args
            .get("windowHandleHash")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if window_hash.is_empty()
            && let Some(target_id) = args.get("targetId").and_then(Value::as_str)
            && let Some(target) = self.get_target(target_id)
        {
            if target.get("route").and_then(Value::as_str) == Some("dom") {
                let runtime_dir = crate::audit::runtime_dir(&self.env);
                let out_path = runtime_dir
                    .join("screenshots")
                    .join(format!("dom_{}.png", trace_id()));
                return match dom::dom_screenshot(&target, &out_path) {
                    Ok(mut payload) => {
                        self.set_last_screenshot_timestamp(now_ms());
                        if include_pixels && let Ok(bytes) = std::fs::read(&out_path) {
                            payload.insert(
                                "pngBase64".to_string(),
                                json!(BASE64_STANDARD.encode(&bytes)),
                            );
                        }
                        let mut ev = JsonObject::new();
                        ev.insert("provider".to_string(), json!("dom"));
                        ev.insert("nativeRuntime".to_string(), json!("rust"));
                        success(tool, started_at, payload, ev)
                    }
                    Err(err) => self.windows_provider_failure(
                        tool,
                        started_at,
                        &err,
                        "Verify CDP page connection and retry.",
                    ),
                };
            }
            if let Some(h) = target.get("windowHandleHash").and_then(Value::as_str) {
                window_hash = h.to_string();
            }
        }
        if window_hash.is_empty()
            && let Ok(active) = window::window_active()
            && let Some(h) = active
                .get("active")
                .and_then(|a| a.get("handleHash"))
                .and_then(Value::as_str)
        {
            window_hash = h.to_string();
        }
        if window_hash.is_empty() {
            return self.validation_failure(
                tool,
                started_at,
                "screenshot.capture requires windowHandleHash, targetId, or an active foreground window.",
            );
        }

        let runtime_dir = self
            .env
            .get("WINDOWS_CONTROL_MCP_RUNTIME_DIR")
            .cloned()
            .unwrap_or_else(|| std::env::temp_dir().join("windows-control-mcp").display().to_string());
        let out_path = std::path::PathBuf::from(runtime_dir)
            .join("screenshots")
            .join(format!("shot_{}.png", trace_id()));

        match screenshot::screenshot_capture(&window_hash, &out_path) {
            Ok(mut payload) => {
                self.set_last_screenshot_timestamp(now_ms());
                if include_pixels && let Ok(bytes) = std::fs::read(&out_path) {
                    payload.insert(
                        "pngBase64".to_string(),
                        json!(BASE64_STANDARD.encode(&bytes)),
                    );
                }
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("windows-rust"));
                ev.insert("mode".to_string(), json!("rust-win32"));
                ev.insert("hostTransport".to_string(), json!("in-process"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                ev.insert("nativeHostRoute".to_string(), json!(true));
                if let Some(m) = payload.get("captureMethod") {
                    ev.insert("captureMethod".to_string(), m.clone());
                }
                if let Some(r) = payload.get("captureReliable") {
                    ev.insert("captureReliable".to_string(), r.clone());
                }
                success(tool, started_at, payload, ev)
            }
            Err(err) => self.windows_provider_failure(
                tool,
                started_at,
                &err,
                "Verify the target window handle with window.list and retry.",
            ),
        }
    }

    fn target_resolve(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let kind = args.get("kind").and_then(Value::as_str).unwrap_or("");
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(800)
            .clamp(50, 5000);

        match kind {
            "uia" => {
                let query = args
                    .get("query")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                match uia::uia_find(&query, timeout_ms) {
                    Ok(payload) => {
                        let mut target = payload
                            .get("target")
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default();
                        target.insert("kind".to_string(), json!("uia"));
                        target.insert("route".to_string(), json!("uia"));
                        let target_id = target
                            .get("targetId")
                            .and_then(Value::as_str)
                            .map(ToString::to_string)
                            .unwrap_or_else(|| format!("uia:{}", trace_id()));
                        target.insert("targetId".to_string(), json!(target_id));
                        self.set_target(target_id.clone(), target.clone());

                        let mut data = JsonObject::new();
                        data.insert("targetId".to_string(), json!(target_id));
                        data.insert("kind".to_string(), json!("uia"));
                        data.insert("target".to_string(), Value::Object(target));
                        if let Some(lat) = payload.get("latencyMs") {
                            data.insert("latencyMs".to_string(), lat.clone());
                        }
                        let mut ev = JsonObject::new();
                        ev.insert("provider".to_string(), json!("windows-rust"));
                        ev.insert("mode".to_string(), json!("rust-uia"));
                        ev.insert("route".to_string(), json!("uia"));
                        ev.insert("hostTransport".to_string(), json!("in-process"));
                        ev.insert("nativeRuntime".to_string(), json!("rust"));
                        ev.insert("nativeHostRoute".to_string(), json!(true));
                        success(tool, started_at, data, ev)
                    }
                    Err(err) => self.windows_provider_failure(
                        tool,
                        started_at,
                        &err,
                        "Verify the UIA selector or target windowHandleHash and retry.",
                    ),
                }
            }
            "dom" => {
                let query = args
                    .get("query")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                self.resolve_dom_target(tool, started_at, &query)
            }
            "point" | "window-region" => {
                let Some(bounds) = args.get("bounds").and_then(Value::as_object) else {
                    return self.validation_failure(
                        tool,
                        started_at,
                        &format!("target.resolve(kind={kind}) requires bounds."),
                    );
                };
                let target_id = format!("{kind}:{}", trace_id());
                let mut target = JsonObject::new();
                target.insert("targetId".to_string(), json!(target_id));
                target.insert("kind".to_string(), json!(kind));
                target.insert("route".to_string(), json!(kind));
                target.insert("bounds".to_string(), Value::Object(bounds.clone()));
                if let Some(guard) = args.get("guardBounds") {
                    target.insert("guardBounds".to_string(), guard.clone());
                }
                if let Some(query) = args.get("query").and_then(Value::as_object)
                    && let Some(h) = query.get("windowHandleHash")
                {
                    target.insert("windowHandleHash".to_string(), h.clone());
                }
                self.set_target(target_id.clone(), target.clone());

                let mut data = JsonObject::new();
                data.insert("targetId".to_string(), json!(target_id));
                data.insert("kind".to_string(), json!(kind));
                data.insert("target".to_string(), Value::Object(target));
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("resolver"));
                ev.insert("route".to_string(), json!(kind));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                success(tool, started_at, data, ev)
            }
            _ => {
                let mut ev = JsonObject::new();
                ev.insert("kind".to_string(), json!(kind));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                failure(
                    tool,
                    started_at,
                    "provider_unavailable",
                    format!("Target resolver for kind={kind} is not yet configured."),
                    "Use kind=uia, kind=point, or kind=window-region, or configure the DOM/OCR provider.",
                    ev,
                    true,
                )
            }
        }
    }

    fn target_preview(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let target_id = args.get("targetId").and_then(Value::as_str).unwrap_or("");
        let Some(target) = self.get_target(target_id) else {
            let mut ev = JsonObject::new();
            ev.insert("targetId".to_string(), json!(target_id));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                "target_not_found",
                "Target was not found in the current runtime session.",
                "Call target.resolve to obtain a fresh targetId.",
                ev,
                true,
            );
        };
        let mut data = JsonObject::new();
        data.insert("targetId".to_string(), json!(target_id));
        data.insert("target".to_string(), Value::Object(target));
        data.insert("previewOnly".to_string(), json!(true));
        let mut ev = JsonObject::new();
        ev.insert("provider".to_string(), json!("resolver"));
        ev.insert("previewOnly".to_string(), json!(true));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, ev)
    }

    fn action_click(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let target_id = args.get("targetId").and_then(Value::as_str).unwrap_or("");
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(800)
            .clamp(50, 5000);
        let Some(target) = self.get_target(target_id) else {
            return self.missing_target_failure(tool, started_at, target_id);
        };
        let route = target.get("route").and_then(Value::as_str).unwrap_or("");
        if route == "dom" {
            return match dom::dom_action(&target, "click", None, None, 1) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("dom"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(tool, started_at, &err, "Re-resolve DOM target."),
            };
        }
        if route == "maa" {
            return match maa::native_maa_click(&target) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("maa"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(tool, started_at, &err, "Verify Maa target bounds."),
            };
        }
        if route == "uia" {
            return match uia::uia_invoke(&target, timeout_ms) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("windows-rust"));
                    ev.insert("mode".to_string(), json!("rust-uia"));
                    ev.insert("hostTransport".to_string(), json!("in-process"));
                    ev.insert("foregroundChanged".to_string(), json!(false));
                    ev.insert("pointerMoved".to_string(), json!(false));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    if let Some(p) = payload.get("pattern") {
                        ev.insert("pattern".to_string(), p.clone());
                    }
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(
                    tool,
                    started_at,
                    &err,
                    "Re-resolve the target or use an intrusive fallback tool when authorized.",
                ),
            };
        }
        let mut ev = JsonObject::new();
        ev.insert("targetId".to_string(), json!(target_id));
        ev.insert("route".to_string(), json!(route));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        failure(
            tool,
            started_at,
            "intrusive_fallback_required",
            format!("Target route '{route}' does not support low-impact semantic click."),
            "Use pointer.click with explicit intrusive acknowledgement or resolve a UIA/DOM target.",
            ev,
            true,
        )
    }

    fn action_scroll(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let target_id = args.get("targetId").and_then(Value::as_str).unwrap_or("");
        let direction = args.get("direction").and_then(Value::as_str).unwrap_or("down");
        let amount = args
            .get("amount")
            .and_then(Value::as_u64)
            .unwrap_or(3)
            .clamp(1, 20) as usize;
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(800)
            .clamp(50, 5000);
        let Some(target) = self.get_target(target_id) else {
            return self.missing_target_failure(tool, started_at, target_id);
        };
        let route = target.get("route").and_then(Value::as_str).unwrap_or("");
        if route == "dom" {
            return match dom::dom_action(&target, "scroll", None, Some(direction), amount) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("dom"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(tool, started_at, &err, "Re-resolve DOM target."),
            };
        }
        if route == "maa" {
            return match maa::native_maa_scroll(&target, direction, amount) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("maa"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(tool, started_at, &err, "Verify Maa target window."),
            };
        }
        if route == "uia" {
            return match uia::uia_scroll(&target, direction, amount, timeout_ms) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("windows-rust"));
                    ev.insert("mode".to_string(), json!("rust-uia"));
                    ev.insert("hostTransport".to_string(), json!("in-process"));
                    ev.insert("direction".to_string(), json!(direction));
                    ev.insert("amount".to_string(), json!(amount));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(
                    tool,
                    started_at,
                    &err,
                    "Re-resolve the target or use an intrusive fallback tool when authorized.",
                ),
            };
        }
        let mut ev = JsonObject::new();
        ev.insert("targetId".to_string(), json!(target_id));
        ev.insert("route".to_string(), json!(route));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        failure(
            tool,
            started_at,
            "intrusive_fallback_required",
            format!("Target route '{route}' does not support low-impact semantic scroll."),
            "Resolve a UIA or DOM scrollable target.",
            ev,
            true,
        )
    }

    fn action_set_value(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let target_id = args.get("targetId").and_then(Value::as_str).unwrap_or("");
        let value = args.get("value").and_then(Value::as_str).unwrap_or("");
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(800)
            .clamp(50, 5000);
        let Some(target) = self.get_target(target_id) else {
            return self.missing_target_failure(tool, started_at, target_id);
        };
        let route = target.get("route").and_then(Value::as_str).unwrap_or("");
        if route == "dom" {
            return match dom::dom_action(&target, "setValue", Some(value), None, 1) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("dom"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(tool, started_at, &err, "Re-resolve DOM target."),
            };
        }
        if route == "uia" {
            return match uia::uia_set_value(&target, value, timeout_ms) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("windows-rust"));
                    ev.insert("mode".to_string(), json!("rust-uia"));
                    ev.insert("hostTransport".to_string(), json!("in-process"));
                    ev.insert("pattern".to_string(), json!("ValuePattern"));
                    ev.insert("valueLength".to_string(), json!(value.len()));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(
                    tool,
                    started_at,
                    &err,
                    "Re-resolve the target or use input.type when authorized.",
                ),
            };
        }
        let mut ev = JsonObject::new();
        ev.insert("targetId".to_string(), json!(target_id));
        ev.insert("route".to_string(), json!(route));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        failure(
            tool,
            started_at,
            "intrusive_fallback_required",
            format!("Target route '{route}' does not support semantic setValue."),
            "Resolve a UIA ValuePattern or DOM input target.",
            ev,
            true,
        )
    }

    fn action_select(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let target_id = args.get("targetId").and_then(Value::as_str).unwrap_or("");
        let value = args.get("value").and_then(Value::as_str).unwrap_or("");
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(800)
            .clamp(50, 5000);
        let Some(target) = self.get_target(target_id) else {
            return self.missing_target_failure(tool, started_at, target_id);
        };
        let route = target.get("route").and_then(Value::as_str).unwrap_or("");
        if route == "dom" {
            return match dom::dom_action(&target, "select", Some(value), None, 1) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("dom"));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(tool, started_at, &err, "Re-resolve DOM target."),
            };
        }
        if route == "uia" {
            return match uia::uia_select(&target, value, timeout_ms) {
                Ok(payload) => {
                    let mut ev = JsonObject::new();
                    ev.insert("provider".to_string(), json!("windows-rust"));
                    ev.insert("mode".to_string(), json!("rust-uia"));
                    ev.insert("hostTransport".to_string(), json!("in-process"));
                    ev.insert("pattern".to_string(), json!("SelectionItemPattern"));
                    ev.insert("valueLength".to_string(), json!(value.len()));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    success(tool, started_at, payload, ev)
                }
                Err(err) => self.windows_provider_failure(
                    tool,
                    started_at,
                    &err,
                    "Re-resolve the target and verify selectable child items.",
                ),
            };
        }
        let mut ev = JsonObject::new();
        ev.insert("targetId".to_string(), json!(target_id));
        ev.insert("route".to_string(), json!(route));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        failure(
            tool,
            started_at,
            "intrusive_fallback_required",
            format!("Target route '{route}' does not support semantic select."),
            "Resolve a UIA SelectionItemPattern or DOM select target.",
            ev,
            true,
        )
    }

    fn missing_target_failure(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        target_id: &str,
    ) -> JsonObject {
        let mut ev = JsonObject::new();
        ev.insert("targetId".to_string(), json!(target_id));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        failure(
            tool,
            started_at,
            "target_not_found",
            "Target was not found in the current runtime session.",
            "Call target.resolve before invoking actions.",
            ev,
            true,
        )
    }

    fn validation_failure(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        message: &str,
    ) -> JsonObject {
        let mut ev = JsonObject::new();
        ev.insert("provider".to_string(), json!(tool.provider));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        failure(
            tool,
            started_at,
            "validation_failed",
            message,
            "Fix the invalid argument and retry.",
            ev,
            false,
        )
    }

    fn intrusive_action_evidence(&self, action: &JsonObject) -> JsonObject {
        let mut ev = JsonObject::new();
        ev.insert("provider".to_string(), json!("windows-rust"));
        ev.insert("hostTransport".to_string(), json!("in-process"));
        ev.insert(
            "trustedFullAuto".to_string(),
            json!(is_trusted_full_auto(&self.env)),
        );
        ev.insert(
            "automationProfile".to_string(),
            json!(resolve_automation_profile(&self.env)),
        );
        ev.insert("nativeStatus".to_string(), json!("rust-win32-intrusive-action"));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        ev.insert("nativeHostRoute".to_string(), json!(true));
        ev.insert(
            "mode".to_string(),
            action
                .get("mode")
                .cloned()
                .unwrap_or_else(|| json!("rust-win32")),
        );
        for key in [
            "action",
            "windowHandleHash",
            "restoreRecommended",
            "restoreApplied",
            "foregroundChanged",
            "boundsChanged",
            "pointerMoved",
            "pointerClicked",
            "keyboardInput",
            "alreadyForeground",
            "x",
            "y",
            "from",
            "position",
            "textLength",
            "key",
        ] {
            if let Some(v) = action.get(key) {
                ev.insert(key.to_string(), v.clone());
            }
        }
        ev
    }

    fn windows_provider_failure(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        err: &ProviderError,
        next_action: &str,
    ) -> JsonObject {
        let mut ev = err.payload.clone();
        ev.insert("provider".to_string(), json!("windows-rust"));
        ev.insert("hostTransport".to_string(), json!("in-process"));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        ev.insert("nativeHostRoute".to_string(), json!(true));
        failure(
            tool,
            started_at,
            &err.code,
            err.message.clone(),
            next_action,
            ev,
            true,
        )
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
fn extract_xy(args: &JsonObject) -> Option<(i32, i32)> {
    let x = args.get("x").and_then(Value::as_f64)?;
    let y = args.get("y").and_then(Value::as_f64)?;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    Some((x.trunc() as i32, y.trunc() as i32))
}

impl Runtime {
    fn dom_find(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        self.resolve_dom_target(tool, started_at, args)
    }

    fn resolve_dom_target(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        query: &JsonObject,
    ) -> JsonObject {
        match dom::dom_find(&self.env, query) {
            Ok(payload) => {
                let target = payload
                    .get("target")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let target_id = target
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !target_id.is_empty() {
                    self.set_target(target_id.clone(), target.clone());
                }
                let mut data = JsonObject::new();
                data.insert("targetId".to_string(), json!(target_id));
                data.insert("kind".to_string(), json!("dom"));
                data.insert("target".to_string(), Value::Object(target));
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("dom"));
                ev.insert("route".to_string(), json!("dom"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                success(tool, started_at, data, ev)
            }
            Err(err) => {
                let mut ev = err.payload.clone();
                ev.insert("provider".to_string(), json!("dom"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                failure(
                    tool,
                    started_at,
                    &err.code,
                    err.message,
                    "Configure WINDOWS_CONTROL_MCP_DOM_CDP_URL on loopback and verify the target selector.",
                    ev,
                    true,
                )
            }
        }
    }

    fn maa_run(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        if !is_trusted_full_auto(&self.env) {
            let has_impact = args
                .get("expectedImpact")
                .and_then(Value::as_array)
                .is_some_and(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|i| i == "maaPipelineTask" || i == "appAutomation")
                });
            if !has_impact {
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("maa"));
                ev.insert(
                    "requiredImpact".to_string(),
                    json!(["maaPipelineTask", "appAutomation"]),
                );
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                return failure(
                    tool,
                    started_at,
                    "intrusive_ack_required",
                    "maa.run requires expectedImpact to include maaPipelineTask or appAutomation.",
                    "Add the required expectedImpact after reviewing the automation scope.",
                    ev,
                    true,
                );
            }
        }
        match maa::maa_run_pipeline(args, &self.env) {
            Ok(pipeline) => {
                let mut audit_rec = JsonObject::new();
                audit_rec.insert("action".to_string(), json!(tool.name));
                audit_rec.insert("capability".to_string(), json!(tool.capability));
                audit_rec.insert(
                    "profile".to_string(),
                    json!(resolve_automation_profile(&self.env)),
                );
                audit_rec.insert("summary".to_string(), Value::Object(pipeline.clone()));
                let audit_id = write_audit_record(&self.env, audit_rec)
                    .ok()
                    .and_then(|r| r.get("auditId").and_then(Value::as_str).map(ToString::to_string));
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("maa"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                if let Some(id) = audit_id {
                    ev.insert("auditId".to_string(), json!(id));
                }
                success(tool, started_at, pipeline, ev)
            }
            Err(err) => {
                let mut ev = err.payload.clone();
                ev.insert("provider".to_string(), json!("maa"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                failure(
                    tool,
                    started_at,
                    &err.code,
                    err.message,
                    "Use a safe Maa pipeline and provide a valid windowHandleHash when executing.",
                    ev,
                    true,
                )
            }
        }
    }

    fn exec_run(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        match run_argv_command(args) {
            Ok(data) => {
                let mut audit_rec = JsonObject::new();
                audit_rec.insert("action".to_string(), json!(tool.name));
                audit_rec.insert("capability".to_string(), json!(tool.capability));
                audit_rec.insert(
                    "profile".to_string(),
                    json!(resolve_automation_profile(&self.env)),
                );
                audit_rec.insert("summary".to_string(), json!({ "exitCode": data.get("exitCode") }));
                let audit_id = write_audit_record(&self.env, audit_rec)
                    .ok()
                    .and_then(|r| r.get("auditId").and_then(Value::as_str).map(ToString::to_string));
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("exec"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                if let Some(id) = audit_id {
                    ev.insert("auditId".to_string(), json!(id));
                }
                success(tool, started_at, data, ev)
            }
            Err((code, msg)) => {
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("exec"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                failure(tool, started_at, &code, msg, "Verify argv and cwd, then retry.", ev, true)
            }
        }
    }

    fn admin_request(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        if let Some(blocked) = self.intrusive_action_preflight(tool, started_at, args) {
            return blocked;
        }
        match create_admin_request(&self.env, args) {
            Ok(data) => {
                let mut audit_rec = JsonObject::new();
                audit_rec.insert("action".to_string(), json!(tool.name));
                audit_rec.insert("capability".to_string(), json!(tool.capability));
                audit_rec.insert(
                    "profile".to_string(),
                    json!(resolve_automation_profile(&self.env)),
                );
                audit_rec.insert("summary".to_string(), Value::Object(data.clone()));
                let audit_id = write_audit_record(&self.env, audit_rec)
                    .ok()
                    .and_then(|r| r.get("auditId").and_then(Value::as_str).map(ToString::to_string));
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("admin-broker"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                if let Some(id) = audit_id {
                    ev.insert("auditId".to_string(), json!(id));
                }
                success(tool, started_at, data, ev)
            }
            Err((code, msg)) => {
                let mut ev = JsonObject::new();
                ev.insert("provider".to_string(), json!("admin-broker"));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                failure(
                    tool,
                    started_at,
                    &code,
                    msg,
                    "Check WINDOWS_CONTROL_MCP_RUNTIME_DIR permissions and arguments.",
                    ev,
                    true,
                )
            }
        }
    }

    fn audit_query(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let data = query_audit_records(&self.env, args);
        let mut ev = JsonObject::new();
        ev.insert("provider".to_string(), json!("audit"));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, ev)
    }

    fn automation_step(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> JsonObject {
        let plan = match build_automation_plan(args) {
            Ok(p) => p,
            Err(msg) => return self.validation_failure(tool, started_at, &msg),
        };
        if plan.planned_steps > plan.max_steps || plan.planned_screenshots > plan.max_screenshots {
            let mut ev = JsonObject::new();
            ev.insert("planId".to_string(), json!(plan.current_plan_id));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                "budget_exceeded",
                "automation.step plan exceeded maxSteps or maxScreenshots budget.",
                "Adjust budget.maxSteps or budget.maxScreenshots and retry.",
                ev,
                true,
            );
        }

        let dry_run = args.get("dryRun").and_then(Value::as_bool).unwrap_or(false);
        let expected_plan_id = args
            .get("expectedPlanId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let idempotency_key = args
            .get("idempotencyKey")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();

        if !expected_plan_id.is_empty() && expected_plan_id != plan.current_plan_id {
            let diff = plan_diff(
                "changed",
                tool.name,
                &plan.current_plan_id,
                expected_plan_id,
                idempotency_key,
                &plan.planned_tools,
                &plan.plan_input_fields,
                "expectedPlanId",
                "expectedPlanId",
                json!(plan.current_plan_id),
                true,
            );
            let mut ev = JsonObject::new();
            ev.insert("planId".to_string(), json!(plan.current_plan_id));
            ev.insert("planDiff".to_string(), Value::Object(diff));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                "validation_failed",
                "expectedPlanId does not match the current automation.step planId.",
                "Update expectedPlanId to the current planId from dryRun and retry.",
                ev,
                true,
            );
        }

        if dry_run {
            let diff = plan_diff(
                if expected_plan_id.is_empty() {
                    "baseline"
                } else {
                    "matched"
                },
                tool.name,
                &plan.current_plan_id,
                expected_plan_id,
                idempotency_key,
                &plan.planned_tools,
                &plan.plan_input_fields,
                "dryRun",
                "expectedPlanId",
                json!(plan.current_plan_id),
                true,
            );
            let mut data = JsonObject::new();
            data.insert("dryRun".to_string(), json!(true));
            data.insert("planId".to_string(), json!(plan.current_plan_id));
            data.insert("plannedTools".to_string(), json!(plan.planned_tools));
            data.insert(
                "steps".to_string(),
                Value::Array(
                    plan.planned_step_results
                        .into_iter()
                        .map(Value::Object)
                        .collect(),
                ),
            );
            let mut ev = JsonObject::new();
            ev.insert("planDiff".to_string(), Value::Object(diff));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return success(tool, started_at, data, ev);
        }

        if !idempotency_key.is_empty() {
            let replay_key = format!("{AUTOMATION_STEP_REPLAY_PREFIX}{idempotency_key}");
            if let Some(record) = self.get_completed_idempotency_record(&replay_key) {
                if record.plan_id != plan.current_plan_id {
                    let mut ev = JsonObject::new();
                    ev.insert("planId".to_string(), json!(plan.current_plan_id));
                    ev.insert("recordedPlanId".to_string(), json!(record.plan_id));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    return failure(
                        tool,
                        started_at,
                        "validation_failed",
                        "idempotencyKey was already used for a different automation.step plan.",
                        "Use a new idempotencyKey for the updated plan.",
                        ev,
                        true,
                    );
                }
                let mut data = record.data;
                data.insert("replayed".to_string(), json!(true));
                let mut ev = JsonObject::new();
                ev.insert("replayed".to_string(), json!(true));
                ev.insert("planId".to_string(), json!(plan.current_plan_id));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                return success(tool, started_at, data, ev);
            }
        }

        // Execute resolve -> action
        let resolve_args = args.get("resolve").cloned().unwrap_or_else(|| json!({}));
        let resolve_res = self.run_tool("target.resolve", &resolve_args);
        if resolve_res.get("ok") != Some(&json!(true)) {
            let mut ev = JsonObject::new();
            ev.insert("failedStep".to_string(), json!("target.resolve"));
            ev.insert("planId".to_string(), json!(plan.current_plan_id));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            let code = resolve_res
                .get("error")
                .and_then(|e| e.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("target_not_found");
            return failure(
                tool,
                started_at,
                code,
                "automation.step target.resolve failed.",
                "Refine resolve criteria and retry.",
                ev,
                true,
            );
        }
        let target_id = resolve_res
            .get("data")
            .and_then(|d| d.get("targetId"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let mut action_call = args
            .get("action")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        action_call.remove("type");
        action_call.insert("targetId".to_string(), json!(target_id));
        let action_res = self.run_tool(&plan.action_tool_name, &Value::Object(action_call));
        if action_res.get("ok") != Some(&json!(true)) {
            let code = action_res
                .get("error")
                .and_then(|e| e.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("internal_error");
            let mut ev = JsonObject::new();
            ev.insert("failedStep".to_string(), json!(plan.action_tool_name));
            ev.insert("planId".to_string(), json!(plan.current_plan_id));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                code,
                format!("automation.step {} failed.", plan.action_tool_name),
                "Inspect step result and retry.",
                ev,
                true,
            );
        }

        let mut data = JsonObject::new();
        data.insert("planId".to_string(), json!(plan.current_plan_id));
        data.insert("actionType".to_string(), json!(plan.action_type));
        data.insert("targetId".to_string(), json!(target_id));
        data.insert("replayed".to_string(), json!(false));
        data.insert("stepsRun".to_string(), json!(2));

        if !idempotency_key.is_empty() {
            let replay_key = format!("{AUTOMATION_STEP_REPLAY_PREFIX}{idempotency_key}");
            self.remember_completed_idempotency_record(
                replay_key,
                CompletedIdempotencyRecord {
                    plan_id: plan.current_plan_id.clone(),
                    data: data.clone(),
                    source_audit_id: String::new(),
                },
            );
        }
        let mut ev = JsonObject::new();
        ev.insert("planId".to_string(), json!(plan.current_plan_id));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, ev)
    }

    fn workflow_run(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
        let plan = match build_workflow_plan(args) {
            Ok(p) => p,
            Err(msg) => return self.validation_failure(tool, started_at, &msg),
        };
        let dry_run = args.get("dryRun").and_then(Value::as_bool).unwrap_or(false);
        let expected_plan_id = args
            .get("expectedPlanId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let idempotency_key = args
            .get("idempotencyKey")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let patch_source_audit_id = args
            .get("recoveryPatchSourceAuditId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();

        if !expected_plan_id.is_empty() && expected_plan_id != plan.current_plan_id {
            let diff = plan_diff(
                "changed",
                tool.name,
                &plan.current_plan_id,
                expected_plan_id,
                idempotency_key,
                &plan.planned_tools,
                &plan.plan_input_fields,
                "expectedPlanId",
                "expectedPlanId",
                json!(plan.current_plan_id),
                true,
            );
            let mut ev = JsonObject::new();
            ev.insert("planId".to_string(), json!(plan.current_plan_id));
            ev.insert("planDiff".to_string(), Value::Object(diff));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return failure(
                tool,
                started_at,
                "validation_failed",
                "expectedPlanId does not match the current workflow.run planId.",
                "Refresh expectedPlanId from dryRun and retry.",
                ev,
                true,
            );
        }

        if dry_run {
            let mut data = JsonObject::new();
            data.insert("dryRun".to_string(), json!(true));
            data.insert("planId".to_string(), json!(plan.current_plan_id));
            data.insert("plannedTools".to_string(), json!(plan.planned_tools));
            data.insert(
                "appliedRecoveryPatchCount".to_string(),
                json!(plan.applied_patch_count),
            );
            let mut ev = JsonObject::new();
            ev.insert("planId".to_string(), json!(plan.current_plan_id));
            ev.insert("nativeRuntime".to_string(), json!("rust"));
            return success(tool, started_at, data, ev);
        }

        if !idempotency_key.is_empty() {
            let replay_key = format!("{WORKFLOW_RUN_REPLAY_PREFIX}{idempotency_key}");
            if let Some(record) = self.get_completed_idempotency_record(&replay_key) {
                if record.plan_id != plan.current_plan_id {
                    let mut ev = JsonObject::new();
                    ev.insert("planId".to_string(), json!(plan.current_plan_id));
                    ev.insert("recordedPlanId".to_string(), json!(record.plan_id));
                    ev.insert("nativeRuntime".to_string(), json!("rust"));
                    return failure(
                        tool,
                        started_at,
                        "validation_failed",
                        "idempotencyKey was already used for a different workflow.run plan.",
                        "Use a new idempotencyKey for the updated workflow.",
                        ev,
                        true,
                    );
                }
                let mut data = record.data;
                data.insert("replayed".to_string(), json!(true));
                let mut ev = JsonObject::new();
                ev.insert("replayed".to_string(), json!(true));
                ev.insert("sourceAuditId".to_string(), json!(record.source_audit_id));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                return success(tool, started_at, data, ev);
            }
        }

        let mut step_results: Vec<Value> = Vec::with_capacity(plan.steps.len());
        for (idx, step) in plan.steps.iter().enumerate() {
            let step_res = self.run_tool(&step.tool, &Value::Object(step.arguments.clone()));
            let ok = step_res.get("ok") == Some(&json!(true));
            step_results.push(json!({
                "index": idx,
                "tool": step.tool,
                "ok": ok,
            }));
            if !ok {
                let code = step_res
                    .get("error")
                    .and_then(|e| e.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("internal_error");
                let mut audit_rec = JsonObject::new();
                audit_rec.insert("action".to_string(), json!(tool.name));
                audit_rec.insert("capability".to_string(), json!(tool.capability));
                audit_rec.insert(
                    "profile".to_string(),
                    json!(resolve_automation_profile(&self.env)),
                );
                audit_rec.insert("outcome".to_string(), json!("failure"));
                audit_rec.insert("planId".to_string(), json!(plan.current_plan_id));
                if !idempotency_key.is_empty() {
                    audit_rec.insert("idempotencyKey".to_string(), json!(idempotency_key));
                }
                if !patch_source_audit_id.is_empty() {
                    audit_rec.insert(
                        "recoveryPatchSourceAuditId".to_string(),
                        json!(patch_source_audit_id),
                    );
                }
                let _ = write_audit_record(&self.env, audit_rec);
                let mut ev = JsonObject::new();
                ev.insert("planId".to_string(), json!(plan.current_plan_id));
                ev.insert("failedStepIndex".to_string(), json!(idx));
                ev.insert("failedStep".to_string(), json!(step.tool));
                ev.insert("nativeRuntime".to_string(), json!("rust"));
                return failure(
                    tool,
                    started_at,
                    code,
                    format!("workflow.run failed at step {idx} ({}).", step.tool),
                    "Inspect failed step or supply recoveryPatches and retry.",
                    ev,
                    true,
                );
            }
        }

        let mut audit_rec = JsonObject::new();
        audit_rec.insert("action".to_string(), json!(tool.name));
        audit_rec.insert("capability".to_string(), json!(tool.capability));
        audit_rec.insert(
            "profile".to_string(),
            json!(resolve_automation_profile(&self.env)),
        );
        audit_rec.insert("outcome".to_string(), json!("success"));
        audit_rec.insert("planId".to_string(), json!(plan.current_plan_id));
        if !idempotency_key.is_empty() {
            audit_rec.insert("idempotencyKey".to_string(), json!(idempotency_key));
        }
        if !patch_source_audit_id.is_empty() {
            audit_rec.insert(
                "recoveryPatchSourceAuditId".to_string(),
                json!(patch_source_audit_id),
            );
        }
        let audit_id = write_audit_record(&self.env, audit_rec)
            .ok()
            .and_then(|r| r.get("auditId").and_then(Value::as_str).map(ToString::to_string))
            .unwrap_or_default();

        let mut data = JsonObject::new();
        data.insert("planId".to_string(), json!(plan.current_plan_id));
        data.insert("stepsRun".to_string(), json!(step_results.len()));
        data.insert("steps".to_string(), Value::Array(step_results));
        data.insert("replayed".to_string(), json!(false));
        data.insert("auditId".to_string(), json!(audit_id));

        if !idempotency_key.is_empty() {
            let replay_key = format!("{WORKFLOW_RUN_REPLAY_PREFIX}{idempotency_key}");
            self.remember_completed_idempotency_record(
                replay_key,
                CompletedIdempotencyRecord {
                    plan_id: plan.current_plan_id.clone(),
                    data: data.clone(),
                    source_audit_id: audit_id.clone(),
                },
            );
        }
        let mut ev = JsonObject::new();
        ev.insert("planId".to_string(), json!(plan.current_plan_id));
        ev.insert("auditId".to_string(), json!(audit_id));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        success(tool, started_at, data, ev)
    }
}
