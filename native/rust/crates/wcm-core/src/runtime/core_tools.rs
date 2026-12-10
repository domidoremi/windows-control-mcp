use std::collections::HashSet;

use serde_json::{Value, json};

use crate::SERVER_VERSION;
use crate::catalog::{
    DEFAULT_TOOL_NAMES, EXPLICIT_ENV_ONLY_TOOL_NAMES, HIDDEN_TOOL_NAMES, list_capability_states,
    is_trusted_full_auto, list_profile_gate_manifests, profile_gate_manifest,
    resolve_automation_profile,
};
use crate::providers::{dom, maa};
use crate::result::{failure, now_ms, success, trace_id};
use crate::types::{JsonObject, ToolDefinition};

use super::{ObservationSession, Runtime};

impl Runtime {
    pub(super) fn health(&self, tool: &ToolDefinition, started_at: i64) -> JsonObject {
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

    pub(super) fn capabilities(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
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

    pub(super) fn provider_health(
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

    pub(super) fn observe_start(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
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

    pub(super) fn observe_snapshot(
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

    pub(super) fn observe_events(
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

    pub(super) fn observe_stop(&self, tool: &ToolDefinition, started_at: i64, args: &JsonObject) -> JsonObject {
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
}
