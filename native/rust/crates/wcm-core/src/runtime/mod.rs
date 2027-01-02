mod core_tools;
mod desktop_tools;
mod isolation_tools;
mod orchestration_tools;
mod target_tools;

pub use core_tools::observation_schema_message;

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, RwLock, Weak};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::catalog::{
    is_explicit_env_only_tool_name, is_tool_enabled, is_tool_enabled_by_profile,
    is_trusted_full_auto, list_mcp_tool_definitions, list_profile_gate_profiles, list_visible_tool_definitions,
    resolve_automation_profile, tool_by_name_ref, TOOL_CATALOG,
};
use crate::providers::ProviderError;
use crate::result::{failure, now_ms};
use crate::types::{JsonObject, RuntimeEnv, ToolDefinition, ToolRisk};

pub const SCREENSHOT_MIN_INTERVAL_MS: i64 = 1000;
pub const MAX_IDEMPOTENCY_KEYS: usize = 100;
pub const MAX_TARGETS: usize = 512;
pub const MAX_SESSIONS: usize = 64;
// A failed native UIA removal keeps a lease alive so `observe.stop` can retry.
// Bound those retry leases just like live sessions; otherwise repeated failures
// can retain an unbounded number of callbacks and native handles.
pub const MAX_PENDING_NATIVE_CLEANUPS: usize = MAX_SESSIONS;
pub const MAX_OBSERVATION_START_REQUEST_KEYS: usize = 128;
pub const AUTOMATION_STEP_REPLAY_PREFIX: &str = "automation.step:";
pub const WORKFLOW_RUN_REPLAY_PREFIX: &str = "workflow.run:";

#[derive(Debug)]
enum SessionStoreFailure {
    Unavailable(Box<ObservationSession>),
    Expired(Box<ObservationSession>),
    CleanupCapacity(Box<ObservationSession>),
}

#[derive(Debug, Clone)]
pub struct ObservationSession {
    pub id: String,
    pub created_at: i64,
    pub last_refreshed_at: i64,
    pub expires_at: i64,
    pub cursor: usize,
    pub dropped_events: usize,
    pub events: Vec<JsonObject>,
    pub hints: JsonObject,
    pub window_summary: Vec<JsonObject>,
    pub window_summary_complete: bool,
    pub last_window_observed_at: Option<std::time::Instant>,
    pub active_window_hash: Option<String>,
    pub last_frame_hash: Option<String>,
    pub last_frame_window_hash: Option<String>,
    pub(crate) last_frame_route: Option<&'static str>,
    #[cfg(windows)]
    pub(crate) last_frame_identity: Option<crate::providers::window::FrameIdentity>,
    // WGC ordering belongs to the target identity, not the current pixel route.
    pub(crate) last_frame_composed_100ns: Option<i64>,
    pub last_frame_observed_at: Option<std::time::Instant>,
    pub screenshots_started: u64,
    pub(crate) capture_attempts: u64,
    pub(crate) capture_attempts_unknown: u64,
    pub(crate) native_uia: Option<crate::providers::uia_events::NativeSubscription>,
}

impl ObservationSession {
    pub const MAX_EVENTS: usize = 256;

    pub fn push_event(&mut self, event: JsonObject) {
        self.push_events([event], None);
    }

    fn push_events(
        &mut self,
        events: impl IntoIterator<Item = JsonObject>,
        snapshot_delta: Option<&mut Vec<JsonObject>>,
    ) {
        let first = self.events.len();
        for mut event in events {
            event.insert("seq".to_string(), json!(self.cursor));
            self.cursor = self.cursor.saturating_add(1);
            self.events.push(event);
        }
        // A snapshot includes the entire batch, even when the cache only keeps its tail.
        if let Some(delta) = snapshot_delta {
            delta.extend_from_slice(&self.events[first..]);
        }
        if self.events.len() > Self::MAX_EVENTS {
            let overflow = self.events.len() - Self::MAX_EVENTS;
            self.events.drain(0..overflow);
            self.dropped_events = self.dropped_events.saturating_add(overflow);
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompletedIdempotencyRecord {
    pub plan_id: String,
    pub data: JsonObject,
    pub source_audit_id: String,
}

enum CachedPlan {
    Completed {
        record: CompletedIdempotencyRecord,
        // A receipt must not keep evicted UIA or DOM payloads alive.
        target: Option<Weak<JsonObject>>,
    },
    FailedAfterExec { plan_id: String, prior_failure: JsonObject },
    FailedStep { plan_id: String, prior_failure: JsonObject },
    FailedWorkflow { plan_id: String, prior_failure: JsonObject },
}

impl CachedPlan {
    fn plan_id(&self) -> &str {
        match self {
            Self::Completed { record, .. } => &record.plan_id,
            Self::FailedAfterExec { plan_id, .. } => plan_id,
            Self::FailedWorkflow { plan_id, .. } | Self::FailedStep { plan_id, .. } => plan_id,
        }
    }
}

#[derive(Clone)]
struct CachedTarget {
    value: Arc<JsonObject>,
    stored_at: Instant,
}

#[derive(Default)]
struct RuntimeState {
    targets: HashMap<String, CachedTarget>,
    target_order: VecDeque<String>,
    sessions: HashMap<String, ObservationSession>,
    pending_native_cleanup: HashMap<String, PendingNativeCleanup>,
    reserved_native_cleanup: usize,
    observation_start_requests: HashMap<String, ObservationStartRequest>,
    in_flight_plans: HashMap<String, String>,
    cached_plans: HashMap<String, CachedPlan>,
    cached_plan_order: Vec<String>,
    last_screenshot_at: i64,
    last_screenshot_completed: Option<Instant>,
    screenshot_in_flight: bool,
}

struct PendingNativeCleanup {
    expires_at: i64,
    subscription: crate::providers::uia_events::NativeSubscription,
}

struct ObservationStartRequest {
    fingerprint: JsonObject,
    session_id: String,
    expires_at: i64,
    result: Option<JsonObject>,
    retain_until_expiry: bool,
}

impl RuntimeState {
    fn prune_completed_native_cleanup(&mut self) {
        self.pending_native_cleanup
            .retain(|_, pending| !pending.subscription.cleanup_complete());
    }

    fn native_cleanup_leases_in_use(&self) -> usize {
        self.pending_native_cleanup.len()
            + self.reserved_native_cleanup
            + self
                .sessions
                .values()
                .filter(|session| {
                    session
                        .native_uia
                        .as_ref()
                        .is_some_and(|subscription| !subscription.cleanup_complete())
                })
                .count()
    }

    fn reserve_native_cleanup(&mut self) -> bool {
        self.prune_completed_native_cleanup();
        if self.native_cleanup_leases_in_use() >= MAX_PENDING_NATIVE_CLEANUPS {
            return false;
        }
        self.reserved_native_cleanup += 1;
        true
    }

    fn retain_native_cleanup(
        &mut self,
        session_id: String,
        expires_at: i64,
        subscription: crate::providers::uia_events::NativeSubscription,
        reservation: Option<&mut NativeCleanupReservation<'_>>,
    ) -> bool {
        self.prune_completed_native_cleanup();
        subscription.cancel();
        if !subscription.cleanup_complete() {
            if let Some(reservation) = reservation {
                if !reservation.consume_locked(self) {
                    return false;
                }
            } else if self.native_cleanup_leases_in_use() >= MAX_PENDING_NATIVE_CLEANUPS {
                // Do not silently grow the retry lease set. The caller reports
                // that an explicit retry is unavailable and the dropped lease
                // still performs its best-effort cancellation.
                return false;
            }
            self.pending_native_cleanup.insert(session_id, PendingNativeCleanup { expires_at, subscription });
            return true;
        }
        false
    }

    fn retire_session(&mut self, session: ObservationSession) {
        if let Some(subscription) = session.native_uia {
            // Release observation buffers; retain only the cancelled lease until handler removal.
            self.retain_native_cleanup(session.id, session.expires_at, subscription, None);
        }
    }

    fn prune_expired_sessions(&mut self, now: i64) {
        let expired_ids: Vec<_> = self.sessions.values()
            .filter(|session| session.expires_at <= now)
            .map(|session| session.id.clone()).collect();
        for id in expired_ids {
            if let Some(expired) = self.sessions.remove(&id) {
                self.retire_session(expired);
            }
        }
    }

    fn prune_observation_start_requests(&mut self, now: i64) {
        self.prune_completed_native_cleanup();
        let sessions = &self.sessions;
        let pending_native_cleanup = &self.pending_native_cleanup;
        self.observation_start_requests.retain(|_, request| {
            if request.result.is_none() {
                return true;
            }
            if request.retain_until_expiry && now < request.expires_at {
                return true;
            }
            sessions.contains_key(&request.session_id)
                || pending_native_cleanup.get(&request.session_id)
                    .is_some_and(|pending| !pending.subscription.cleanup_complete())
        });
    }
}

pub struct Runtime {
    env: RuntimeEnv,
    agent_hosted: bool,
    state: RwLock<RuntimeState>,
    isolated_sessions: crate::providers::isolated_desktop::IsolationSessions,
}

pub(super) struct NativeCleanupReservation<'a> {
    runtime: &'a Runtime,
    held: bool,
}

pub(super) enum ObservationStartAdmission<'a> {
    Reserved(ObservationStartReservation<'a>),
    Replay(JsonObject),
    InProgress,
    Conflict,
    Capacity,
    Unavailable,
}

pub(super) struct ObservationStartReservation<'a> {
    runtime: &'a Runtime,
    request_key: String,
    session_id: String,
    finalized: bool,
}

#[derive(Debug)]
pub(super) enum NativeCleanupReservationError {
    StateUnavailable,
}

impl NativeCleanupReservation<'_> {
    fn consume_locked(&mut self, state: &mut RuntimeState) -> bool {
        if !self.held || state.reserved_native_cleanup == 0 {
            return false;
        }
        state.reserved_native_cleanup -= 1;
        self.held = false;
        true
    }

    fn retain(
        &mut self,
        session_id: &str,
        expires_at: i64,
        subscription: crate::providers::uia_events::NativeSubscription,
    ) -> bool {
        let runtime = self.runtime;
        let Ok(mut state) = runtime.state.write() else { return false; };
        state.retain_native_cleanup(session_id.to_string(), expires_at, subscription, Some(self))
    }
}

impl Drop for NativeCleanupReservation<'_> {
    fn drop(&mut self) {
        if !self.held {
            return;
        }
        if let Ok(mut state) = self.runtime.state.write() {
            debug_assert!(state.reserved_native_cleanup > 0);
            state.reserved_native_cleanup = state.reserved_native_cleanup.saturating_sub(1);
            self.held = false;
        }
    }
}

impl ObservationStartReservation<'_> {
    pub(super) fn finish(&mut self, result: JsonObject, retain_until_expiry: bool) {
        self.runtime.finish_observation_start_request(
            &self.request_key,
            &self.session_id,
            result,
            retain_until_expiry,
        );
        self.finalized = true;
    }
}

impl Drop for ObservationStartReservation<'_> {
    fn drop(&mut self) {
        if !self.finalized {
            self.runtime.release_observation_start_request(&self.request_key, &self.session_id);
        }
    }
}

impl Runtime {
    pub fn new(env: RuntimeEnv) -> Self {
        let worker_executable = env.get("WINDOWS_CONTROL_MCP_ISOLATED_WORKER_BIN")
            .map(std::path::PathBuf::from)
            .or_else(crate::providers::isolated_desktop::default_worker_executable);
        Self {
            env,
            agent_hosted: false,
            state: RwLock::new(RuntimeState::default()),
            isolated_sessions: crate::providers::isolated_desktop::IsolationSessions::with_worker_executable(worker_executable),
        }
    }

    pub fn from_os_env() -> Self {
        Self::new(runtime_env_from_os())
    }

    /// Marks this runtime as serving requests for a bound Agent listener.
    pub fn with_agent_host(mut self) -> Self {
        self.agent_hosted = true;
        self
    }

    pub fn env(&self) -> &RuntimeEnv {
        &self.env
    }

    // Count active leases and pending retries against one bound. Moving an
    // active lease to pending cleanup keeps the count unchanged; a reservation
    // protects the slot while native subscription work runs outside this lock.
    pub(super) fn reserve_observation_cleanup(
        &self,
    ) -> Result<Option<NativeCleanupReservation<'_>>, NativeCleanupReservationError> {
        let mut state = self
            .state
            .write()
            .map_err(|_| NativeCleanupReservationError::StateUnavailable)?;
        if !state.reserve_native_cleanup() {
            return Ok(None);
        }
        Ok(Some(NativeCleanupReservation {
            runtime: self,
            held: true,
        }))
    }

    pub(super) fn reserve_observation_start(
        &self,
        request_key: String,
        fingerprint: JsonObject,
        session_id: String,
        expires_at: i64,
    ) -> ObservationStartAdmission<'_> {
        let Ok(mut state) = self.state.write() else {
            return ObservationStartAdmission::Unavailable;
        };
        let now = now_ms();
        state.prune_expired_sessions(now);
        state.prune_observation_start_requests(now);
        if let Some(existing) = state.observation_start_requests.get(&request_key) {
            if existing.fingerprint != fingerprint {
                return ObservationStartAdmission::Conflict;
            }
            return match &existing.result {
                Some(result) => ObservationStartAdmission::Replay(result.clone()),
                None => ObservationStartAdmission::InProgress,
            };
        }
        if state.observation_start_requests.len() >= MAX_OBSERVATION_START_REQUEST_KEYS {
            return ObservationStartAdmission::Capacity;
        }
        state.observation_start_requests.insert(request_key.clone(), ObservationStartRequest {
            fingerprint,
            session_id: session_id.clone(),
            expires_at,
            result: None,
            retain_until_expiry: false,
        });
        ObservationStartAdmission::Reserved(ObservationStartReservation {
            runtime: self,
            request_key,
            session_id,
            finalized: false,
        })
    }

    fn finish_observation_start_request(
        &self,
        request_key: &str,
        session_id: &str,
        result: JsonObject,
        retain_until_expiry: bool,
    ) {
        let Ok(mut state) = self.state.write() else { return; };
        if let Some(request) = state.observation_start_requests.get_mut(request_key)
            && request.session_id == session_id
            && request.result.is_none()
        {
            request.result = Some(result);
            request.retain_until_expiry = retain_until_expiry;
        }
        state.prune_observation_start_requests(now_ms());
    }

    fn release_observation_start_request(&self, request_key: &str, session_id: &str) {
        let Ok(mut state) = self.state.write() else { return; };
        if state.observation_start_requests.get(request_key)
            .is_some_and(|request| request.session_id == session_id && request.result.is_none())
        {
            state.observation_start_requests.remove(request_key);
        }
    }

    pub fn list_tools(&self) -> Vec<ToolDefinition> {
        list_visible_tool_definitions(&self.env)
    }

    pub fn list_mcp_tools(&self) -> Vec<ToolDefinition> {
        list_mcp_tool_definitions(&self.env)
    }

    pub fn get_target(&self, target_id: &str) -> Option<JsonObject> {
        self.cached_target(target_id).map(|entry| entry.value.as_ref().clone())
    }

    fn cached_target(&self, target_id: &str) -> Option<CachedTarget> {
        let guard = self.state.read().ok()?;
        guard.targets.get(target_id).cloned()
    }

    pub fn set_target(&self, target_id: impl Into<String>, target: JsonObject) {
        let target_id = target_id.into();
        if let Ok(mut guard) = self.state.write() {
            if guard.targets.contains_key(&target_id)
                && let Some(pos) = guard.target_order.iter().position(|k| k == &target_id)
            {
                guard.target_order.remove(pos);
            }
            guard.target_order.push_back(target_id.clone());
            guard.targets.insert(target_id, CachedTarget {
                value: Arc::new(target),
                stored_at: Instant::now(),
            });
            while guard.targets.len() > MAX_TARGETS {
                let Some(oldest) = guard.target_order.pop_front() else {
                    break;
                };
                guard.targets.remove(&oldest);
            }
        }
    }

    pub fn last_screenshot_timestamp(&self) -> i64 {
        self.state
            .read()
            .map_or(0, |guard| guard.last_screenshot_at)
    }

    pub fn set_last_screenshot_timestamp(&self, timestamp: i64) {
        // Translate an externally supplied wall timestamp once. Even a future
        // timestamp must not block the runtime for more than one interval.
        let age_ms = now_ms().saturating_sub(timestamp).max(0);
        let completed = if timestamp > 0 && age_ms < SCREENSHOT_MIN_INTERVAL_MS {
            Instant::now().checked_sub(Duration::from_millis(age_ms as u64))
        } else {
            None
        };
        self.set_screenshot_time(timestamp, completed);
    }

    fn set_screenshot_time(&self, timestamp: i64, completed: Option<Instant>) {
        if let Ok(mut guard) = self.state.write() {
            guard.last_screenshot_at = timestamp;
            guard.last_screenshot_completed = completed;
        }
    }

    pub fn get_completed_idempotency_record(
        &self,
        replay_key: &str,
    ) -> Option<CompletedIdempotencyRecord> {
        let guard = self.state.read().ok()?;
        match guard.cached_plans.get(replay_key)? {
            CachedPlan::Completed { record, .. } => Some(record.clone()),
            CachedPlan::FailedAfterExec { .. } | CachedPlan::FailedWorkflow { .. }
            | CachedPlan::FailedStep { .. } => None,
        }
    }

    pub fn remember_completed_idempotency_record(
        &self,
        replay_key: impl Into<String>,
        record: CompletedIdempotencyRecord,
    ) {
        self.remember_plan(replay_key.into(), CachedPlan::Completed { record, target: None });
    }

    fn remember_plan(&self, replay_key: String, record: CachedPlan) {
        let Ok(mut guard) = self.state.write() else {
            return;
        };
        if !guard.cached_plans.contains_key(&replay_key) {
            guard.cached_plan_order.push(replay_key.clone());
        }
        guard.cached_plans.insert(replay_key.clone(), record);

        let replay_prefix = replay_key
            .find(':')
            .map(|idx| &replay_key[..=idx])
            .unwrap_or("");

        let mut namespace_count = guard
            .cached_plans
            .keys()
            .filter(|k| replay_prefix.is_empty() || k.starts_with(replay_prefix))
            .count();

        while namespace_count > MAX_IDEMPOTENCY_KEYS {
            let oldest_pos = guard
                .cached_plan_order
                .iter()
                .position(|k| replay_prefix.is_empty() || k.starts_with(replay_prefix));
            let Some(pos) = oldest_pos else {
                break;
            };
            let oldest_key = guard.cached_plan_order.remove(pos);
            guard.cached_plans.remove(&oldest_key);
            namespace_count = namespace_count.saturating_sub(1);
        }
    }

    #[cfg(test)]
    fn store_session(&self, session: ObservationSession) -> Result<(), SessionStoreFailure> {
        self.store_session_with_reservation(session, None)
    }

    fn store_session_with_reservation(
        &self,
        session: ObservationSession,
        mut reservation: Option<&mut NativeCleanupReservation<'_>>,
    ) -> Result<(), SessionStoreFailure> {
        let Ok(mut guard) = self.state.write() else {
            return Err(SessionStoreFailure::Unavailable(Box::new(session)));
        };
        let now = now_ms();
        guard.prune_expired_sessions(now);
        guard.prune_observation_start_requests(now);
        let new_session_has_native_lease = session
            .native_uia
            .as_ref()
            .is_some_and(|subscription| !subscription.cleanup_complete());
        let has_reservation = reservation.as_deref().is_some_and(|reservation| reservation.held);
        if new_session_has_native_lease && !has_reservation {
            return Err(SessionStoreFailure::CleanupCapacity(Box::new(session)));
        }
        // Enumeration, registration and waiting for the lock consume the new session's TTL.
        if session.expires_at <= now_ms() {
            return Err(SessionStoreFailure::Expired(Box::new(session)));
        }
        if new_session_has_native_lease {
            if let Some(reservation) = reservation.as_deref_mut() {
                if !reservation.consume_locked(&mut guard) {
                    return Err(SessionStoreFailure::Unavailable(Box::new(session)));
                }
            }
        }
        let new_id = session.id.clone();
        guard.sessions.insert(new_id.clone(), session);
        while guard.sessions.len() > MAX_SESSIONS {
            let oldest_id = guard
                .sessions
                .values()
                .filter(|session| session.id != new_id)
                .min_by_key(|s| (s.expires_at, s.created_at))
                .map(|s| s.id.clone());
            let Some(id) = oldest_id else {
                break;
            };
            if let Some(evicted) = guard.sessions.remove(&id) {
                guard.retire_session(evicted);
            }
        }
        guard.prune_observation_start_requests(now_ms());
        Ok(())
    }

    // Return the TTL state of the released session or acknowledged cleanup entry.
    fn delete_session(&self, session_id: &str) -> Result<Option<bool>, ()> {
        let mut guard = self.state.write().map_err(|_| ())?;
        if let Some(session) = guard.sessions.remove(session_id) {
            let expired = now_ms() >= session.expires_at;
            guard.retire_session(session);
            return Ok(Some(expired));
        }
        if guard.pending_native_cleanup.get(session_id)
            .is_some_and(|pending| pending.subscription.cleanup_complete())
        {
            return Ok(guard.pending_native_cleanup.remove(session_id)
                .map(|pending| now_ms() >= pending.expires_at));
        }
        Ok(None)
    }

    fn live_session(&self, session_id: &str) -> Option<ObservationSession> {
        self.with_live_session(session_id, |session| session.clone())
    }

    pub(super) fn update_session<F>(&self, session_id: &str, f: F) -> Option<ObservationSession>
    where
        F: FnOnce(&mut ObservationSession),
    {
        self.with_live_session(session_id, |session| {
            f(session);
            session.clone()
        })
    }

    fn with_live_session<T>(&self, session_id: &str, f: impl FnOnce(&mut ObservationSession) -> T) -> Option<T> {
        let mut guard = self.state.write().ok()?;
        let expired = guard
            .sessions
            .get(session_id)
            .is_some_and(|s| now_ms() >= s.expires_at);
        if expired {
            if let Some(expired) = guard.sessions.remove(session_id) {
                guard.retire_session(expired);
            }
            guard.prune_observation_start_requests(now_ms());
            return None;
        }
        guard.sessions.get_mut(session_id).map(f)
    }

    pub fn run_tool(&self, name: &str, raw_args: &Value) -> JsonObject {
        let started_at = now_ms();
        let Some(tool) = tool_by_name_ref(name) else {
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

        if !is_tool_enabled(tool, &self.env) {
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
                tool,
                started_at,
                "capability_disabled",
                format!("{} is hidden because {} is disabled.", tool.name, tool.capability),
                format!("Set {enable_env}=1 only for a trusted profile, then retry."),
                ev,
                true,
            );
        }
        if !raw_args.is_object() && !raw_args.is_null() {
            let mut res = self.validation_failure(
                tool,
                started_at,
                &format!("{name} requires a JSON object arguments payload."),
            );
            if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                ev.insert("inputPath".to_string(), json!("$"));
                populate_pre_dispatch_validation_evidence(tool, raw_args, "$", ev);
            }
            return res;
        }
        let args = tool_arguments(raw_args);
        if !matches!(
            name,
            "target.resolve"
                | "action.interact"
                | "observe.waitFor"
                | "dom.find"
                | "isolation.session"
                | "automation.step"
                | "workflow.run"
        ) && let Some(allowed) = tool.input_schema.get("properties").and_then(Value::as_object)
            && let Some(unknown_key) = args.keys().find(|key| !allowed.contains_key(*key))
        {
            let input_path = format!("$.{unknown_key}");
            let mut res = self.validation_failure(
                tool,
                started_at,
                &format!("Unsupported {name} field '{unknown_key}'."),
            );
            if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                ev.insert("inputPath".to_string(), json!(input_path));
                populate_pre_dispatch_validation_evidence(tool, raw_args, &input_path, ev);
            }
            return res;
        }

        match name {
            "health" => self.health(tool, started_at),
            "capabilities.list" => self.capabilities(tool, started_at, &args),
            "provider.health" => self.provider_health(tool, started_at, &args),
            "observe.list" => self.observe_list(tool, started_at, &args),
            "observe.start" => self.observe_start(tool, started_at, &args),
            "observe.snapshot" => self.observe_snapshot(tool, started_at, &args),
            "observe.events" => self.observe_events(tool, started_at, &args),
            "observe.stop" => self.observe_stop(tool, started_at, &args),
            "observe.waitFor" => self.observe_wait_for(tool, started_at, &args),
            "window.list" => self.window_list(tool, started_at, &args),
            "window.active" => self.window_active(tool, started_at),
            "window.setBounds" => self.window_set_bounds(tool, started_at, &args),
            "window.isolation" => self.window_isolation(tool, started_at, &args),
            "isolation.session" => self.isolation_session(tool, started_at, &args),
            "window.focus" => self.window_focus(tool, started_at, &args),
            "window.restore" => self.window_restore(tool, started_at, &args),
            "clipboard.get" => self.clipboard_get(tool, started_at, &args),
            "clipboard.set" => self.clipboard_set(tool, started_at, &args),
            "pointer.move" => self.pointer_move(tool, started_at, &args),
            "pointer.click" => self.pointer_click(tool, started_at, &args),
            "input.type" => self.input_type(tool, started_at, &args),
            "input.key" => self.input_key(tool, started_at, &args),
            "screenshot.capture" => self.screenshot_capture(tool, started_at, &args),
            "ocr.read" => self.ocr_read(
                tool, started_at, &Value::Object(args.into_owned()), crate::providers::ocr::ocr_read_window,
            ),
            "target.list" => self.target_list(
                tool, started_at, &Value::Object(args.into_owned()), crate::providers::uia::uia_list,
            ),
            "target.resolve" => self.target_resolve(tool, started_at, &args),
            "target.preview" => self.target_preview(tool, started_at, &args),
            "target.read" => self.target_read(tool, started_at, &Value::Object(args.into_owned()),
                |target, value, text, selection, range, scroll, limit, timeout, offset| {
                    if target.get("kind").and_then(Value::as_str) == Some("dom") {
                        crate::providers::dom::dom_read(target, value, text, scroll, limit, timeout)
                    } else {
                        crate::providers::uia::uia_read_with_text_offset(target, value, text, selection, range, scroll, limit, timeout, offset)
                    }
                }),
            "action.click" => self.action_click(tool, started_at, &args),
            "action.scroll" => self.action_scroll(tool, started_at, &args),
            "action.interact" => self.action_interact(tool, started_at, &args),
            "action.setValue" => self.action_set_value(tool, started_at, &args),
            "action.select" => self.action_select(tool, started_at, &args),
            "dom.find" => self.dom_find(tool, started_at, &args),
            "dom.list" => self.dom_list(tool, started_at, &args, crate::providers::dom::dom_list),
            "maa.run" => self.maa_run(tool, started_at, &args),
            "exec.run" => self.exec_run(tool, started_at, &args),
            "admin.request" => self.admin_request(tool, started_at, &args),
            "audit.query" => self.audit_query(tool, started_at, &args),
            "automation.step" => self.automation_step(tool, started_at, &args),
            "workflow.run" => self.workflow_run(tool, started_at, &args),
            _ => self.dispatch_provider_tool(tool, started_at, &args),
        }
    }

    fn missing_target_failure(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        target_id: &str,
    ) -> JsonObject {
        let mut ev = JsonObject::new();
        if tool.name == "action.interact" {
            target_tools::mark_interaction_blocked(&mut ev);
        }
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
        crate::providers::action_evidence::copy_dispatch_and_readback(action, &mut ev);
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
            "restoreMaximized",
            "maximizedBefore",
            "maximizedAfter",
            "windowIdentityMatched",
            "foregroundChanged",
            "boundsChanged",
            "pointerMoved",
            "pointerClicked",
            "pointerWindowMatched",
            "pointerWindowCheckPhase",
            "keyboardInput",
            "keyboardForegroundMatched",
            "route",
            "verified",
            "inputEventsRequested",
            "inputEventsInserted",
            "keyStateSampledCount",
            "keysObservedDown",
            "hotkeyKeyCount",
            "cleanupInputEventsRequested",
            "cleanupInputEventsInserted",
            "cleanupAttempted",
            "cleanupPrimitiveAttempts",
            "cleanupPrimitiveAcknowledgements",
            "cleanupDispatchAcknowledged",
            "pendingReleaseCount",
            "inputStateVerified",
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
        let replay_warning = if tool.name == "isolation.session" {
            isolation_tools::replay_warning(&ev)
        } else if ev.get("dispatched") == Some(&Value::Bool(false)) {
            None
        } else if tool.name == "window.setBounds"
            || (matches!(tool.name, "window.focus" | "window.restore")
                && ev.get("dispatched") == Some(&Value::Bool(true)))
        {
            Some("Do not repeat the window action. Use window.list to inspect the target and foreground state first.")
        } else {
            match ev.get("route").and_then(Value::as_str) {
                Some("windows-virtual-desktop") if ev.contains_key("desktopId") =>
                    Some("Do not repeat the move. Use window.isolation with action=inspect and the same windowHandleHash to check the desktop ID."),
                Some("dom-script" | "uia-semantic") =>
                    Some("Do not repeat the action. Inspect the current control state and any application changes before continuing."),
                Some("win32-bg-message") =>
                    Some("Do not repeat the input. Messages may already be queued. Check the target and pendingReleaseCount before continuing."),
                Some("win32-intrusive-sendinput" | "win32-intrusive-setcursorpos" | "cdp-input") =>
                    Some("Do not repeat the input. Inspect the target, cursor and pressed key or button state before continuing."),
                _ => None,
            }
        };
        let window_unconfirmed = ["keyboardForegroundMatched", "pointerWindowMatched"].iter()
            .any(|key| ev.get(*key).is_some_and(|matched| matched != &Value::Bool(true)));
        ev.entry("provider".to_string()).or_insert_with(|| json!("windows-rust"));
        ev.insert("hostTransport".to_string(), json!("in-process"));
        ev.insert("nativeRuntime".to_string(), json!("rust"));
        ev.insert("nativeHostRoute".to_string(), json!(true));
        failure(
            tool,
            started_at,
            &err.code,
            err.message.clone(),
            replay_warning.unwrap_or(next_action),
            ev,
            replay_warning.is_none() && !window_unconfirmed,
        )
    }

    pub fn intrusive_action_preflight(
        &self,
        tool: &ToolDefinition,
        started_at: i64,
        args: &JsonObject,
    ) -> Option<JsonObject> {
        let invalid = |path: &str, message: &str| {
            let mut res = self.validation_failure(tool, started_at, message);
            if let Some(ev) = res.get_mut("evidence").and_then(Value::as_object_mut) {
                ev.insert("inputPath".to_string(), json!(path));
                mark_tool_not_dispatched(tool, ev);
            }
            Some(res)
        };
        if let Some(ack_val) = args.get("acknowledgeIntrusive")
            && !ack_val.is_boolean()
        {
            return invalid(
                "$.acknowledgeIntrusive",
                &format!("{}.acknowledgeIntrusive must be a boolean.", tool.name),
            );
        }
        if let Some(reason_val) = args.get("reason")
            && !reason_val.is_string()
        {
            return invalid("$.reason", &format!("{}.reason must be a string.", tool.name));
        }
        if let Some(impacts_val) = args.get("expectedImpact") {
            let Some(items) = impacts_val.as_array() else {
                return invalid(
                    "$.expectedImpact",
                    &format!("{}.expectedImpact must be an array of strings.", tool.name),
                );
            };
            for (idx, item) in items.iter().enumerate() {
                if !item.is_string() {
                    return invalid(
                        &format!("$.expectedImpact[{idx}]"),
                        &format!("{}.expectedImpact items must be strings.", tool.name),
                    );
                }
            }
        }
        if is_tool_enabled_by_profile(tool, &self.env) {
            return None;
        }
        // action.interact is low-impact by default. Only its explicit system-input
        // route enters this check and must declare the same effect as the direct tool.
        let required_impact = if tool.name == "action.interact" {
            match args.get("action").and_then(Value::as_str).map(str::trim) {
                Some("click") => Some("pointerClicked"),
                Some("typeText" | "pressKey" | "hotkey") => Some("keyboardInput"),
                _ => return invalid("$.action", "Unsupported intrusive action.interact action."),
            }
        } else if tool.risk == ToolRisk::Intrusive {
            Some(required_intrusive_impact(tool))
        } else {
            None
        };
        if args.get("acknowledgeIntrusive").and_then(Value::as_bool) != Some(true) {
            return Some(self.intrusive_preflight_failure(
                tool,
                started_at,
                "acknowledgeIntrusive",
                Value::Null,
                required_impact,
                format!("{} requires acknowledgeIntrusive=true.", tool.name),
                if required_impact.is_some() {
                    "Review the effect before providing acknowledgeIntrusive=true, reason, and expectedImpact."
                } else {
                    "Review the operation before providing acknowledgeIntrusive=true and a reason."
                },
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
                Value::Null,
                required_impact,
                format!("{} requires a reason.", tool.name),
                "Provide a concise reason for the intrusive operation.",
            ));
        }
        if let Some(impact) = required_impact {
            let declared = args.get("expectedImpact").and_then(Value::as_array);
            if !declared.is_some_and(|items| items.iter().any(|item| item == impact)) {
                // Never suggest overwriting a nonempty set of previously reviewed effects.
                let empty = declared.is_none_or(Vec::is_empty);
                return Some(self.intrusive_preflight_failure(
                    tool,
                    started_at,
                    "expectedImpact",
                    if empty { json!([impact]) } else { Value::Null },
                    required_impact,
                    format!(
                        "{} requires expectedImpact to include {}.",
                        tool.name, impact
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
        next_input_value: Value,
        required_impact: Option<&str>,
        message: String,
        next_action: &str,
    ) -> JsonObject {
        let mut evidence = JsonObject::new();
        mark_tool_not_dispatched(tool, &mut evidence);
        let risk = if required_impact.is_some() { ToolRisk::Intrusive } else { tool.risk };
        evidence.insert("risk".to_string(), json!(risk.as_str()));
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
                "recommendedAction": "review-input",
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
                "action": "review-input",
                "recoveryState": "review-required",
                "nextTool": "same-tool",
                "nextEvidenceLevel": "summary",
                "retryable": false,
                "reason": reason,
                "nextPlanRequired": false,
                "nextInputPath": reason,
                "nextInputValue": next_input_value,
                "nextInputFeasible": !next_input_value.is_null(),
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
    tool_arguments(raw_args).into_owned()
}

fn tool_arguments(raw_args: &Value) -> Cow<'_, JsonObject> {
    let Some(fields) = raw_args.as_object() else {
        return Cow::Owned(JsonObject::new());
    };
    // Workflow steps already have their response controls stripped during planning.
    let mut args = Cow::Borrowed(fields);
    for key in ["evidenceLevel", "maxOutputTokens"] {
        if fields.contains_key(key) {
            args.to_mut().remove(key);
        }
    }
    args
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
    TOOL_CATALOG.iter().map(|t| t.name).collect()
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

// Preflight can already have a provider route, e.g. an owned desktop.
// Only record effects that cannot have started before dispatch.
fn mark_tool_not_dispatched(tool: &ToolDefinition, evidence: &mut JsonObject) {
    let effects: &[&str] = match tool.name {
        "action.interact" => return target_tools::mark_interaction_blocked(evidence),
        "action.click" | "action.scroll" | "action.setValue" | "action.select" => {
            return target_tools::mark_action_blocked_before_dispatch(evidence);
        }
        "window.focus" => &["foregroundChanged"],
        "window.restore" => &["restoreApplied"],
        "window.setBounds" => &["boundsSetAcknowledged", "boundsAlreadyMatched", "boundsVerified"],
        "input.type" | "input.key" => &["keyboardInput"],
        "pointer.move" => &["pointerMoved"],
        "pointer.click" => &["pointerClicked"],
        "exec.run" => &["processSpawnAttempted"],
        "admin.request" => &["requestCreated", "elevated"],
        _ => &[],
    };
    evidence.insert("dispatched".to_string(), json!(false));
    evidence.insert("verified".to_string(), json!(false));
    for &field in effects {
        evidence.insert(field.to_string(), json!(false));
    }
}

/// Records only failures raised before routing, capture or dispatch starts.
/// Shared by the runtime argument checks and the MCP schema validator.
pub fn populate_pre_dispatch_validation_evidence(
    tool: &ToolDefinition,
    raw_args: &Value,
    input_path: &str,
    evidence: &mut JsonObject,
) {
    evidence.insert("requestedTool".to_string(), json!(tool.name));
    mark_tool_not_dispatched(tool, evidence);
    if matches!(
        tool.name,
        "target.resolve" | "observe.snapshot" | "observe.waitFor" | "automation.step" | "screenshot.capture" | "ocr.read"
    ) {
        evidence.insert("route".to_string(), json!("none"));
        evidence.insert("captureRoute".to_string(), json!("none"));
        evidence.insert("observationStatus".to_string(), json!("unavailable"));
        evidence.insert("visualChangeObserved".to_string(), Value::Null);
        for field in [
            "templatePngReadAttempted",
            "templatePngDecodeAttempted",
            "templatePngValidationAttempted",
            "captureAttempted",
            "captureProduced",
            "captureFrameReadbackCompleted",
            "captureOutputDelivered",
            "printWindowFallbackAttempted",
            "captureReliable",
            "minimizedWakeAttempted",
            "minimizedWakeApplied",
            "observationCompleted",
            "intrusiveFallbackRequired",
        ] {
            evidence.insert(field.to_string(), json!(false));
        }
        if tool.name == "ocr.read" {
            for key in ["ocrRecognitionAttempted", "ocrRecognitionCompleted", "ocrResultDelivered", "targetStored"] {
                evidence.insert(key.into(), json!(false));
            }
        }
        if tool.name == "observe.waitFor" {
            evidence.insert("matched".to_string(), json!(false));
            evidence.insert("conditionVerified".to_string(), json!(false));
        }
    }
    if tool.name == "observe.start" {
        evidence.insert("sessionStored".to_string(), json!(false));
        evidence.insert("windowEnumerationAttempted".to_string(), json!(false));
        evidence.insert("nativeUiaSubscriptionAttempted".to_string(), json!(false));
        evidence.insert("captureAttempted".to_string(), json!(false));
        evidence.insert("captureProduced".to_string(), json!(false));
    }
    if tool.name == "observe.list" {
        core_tools::mark_observation_list(evidence);
        evidence.insert("sessionRegistryRead".into(), json!(false));
    }
    if matches!(tool.name, "observe.snapshot" | "observe.events") {
        evidence.insert("windowRefreshApplied".to_string(), json!(false));
        evidence.insert("nativeEventBufferDrained".to_string(), json!(false));
        evidence.insert("captureAttempted".to_string(), json!(false));
        evidence.insert("captureProduced".to_string(), json!(false));
    }
    if tool.name == "observe.stop" {
        evidence.insert("releasedBuffers".to_string(), json!(false));
    }
    if tool.name == "target.preview" {
        target_tools::mark_cached_preview(evidence);
    }
    if tool.name == "target.read" {
        target_tools::mark_target_read_not_attempted(evidence);
    }
    if tool.name == "target.list" {
        evidence.insert("route".into(), json!("none"));
        for key in ["uiaInitializationAttempted", "uiaSearchAttempted", "targetStored", "searchComplete",
            "observationCompleted", "captureAttempted", "captureProduced"] {
            evidence.insert(key.into(), json!(false));
        }
    }
    if tool.name == "window.list" {
        evidence.insert("route".to_string(), json!("none"));
        evidence.insert("windowEnumerationAttempted".to_string(), json!(false));
        evidence.insert("observationCompleted".to_string(), json!(false));
        evidence.insert("captureAttempted".to_string(), json!(false));
        evidence.insert("captureProduced".to_string(), json!(false));
        evidence.insert("visualChangeObserved".to_string(), Value::Null);
    }
    if tool.name == "window.isolation" {
        evidence.insert("route".to_string(), json!("none"));
        evidence.insert("cdpDiscoveryAttempted".to_string(), json!(false));
        evidence.insert("dispatchPrimitiveAttempts".to_string(), json!(0));
        evidence.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(0));
        evidence.insert("minimizedWakeAttempted".to_string(), json!(false));
    }
    if tool.name == "clipboard.get" {
        evidence.insert("clipboardReadAttempted".to_string(), json!(false));
    }
    if tool.name == "clipboard.set" {
        evidence.insert("wroteText".to_string(), json!(false));
    }
    if tool.name == "maa.run" {
        evidence.insert("pipelineExecuted".to_string(), json!(false));
    }
    if matches!(tool.name, "dom.find" | "dom.list") {
        evidence.insert("domPageMatched".to_string(), json!(false));
        evidence.insert("domEvaluateAttempted".to_string(), json!(false));
        evidence.insert("domEvaluateResultReceived".to_string(), json!(false));
    }
    if tool.name == "dom.list" {
        evidence.insert("route".into(), json!("none"));
        for key in ["targetStored", "observationCompleted", "dispatched", "verified", "captureAttempted", "captureProduced"] {
            evidence.insert(key.into(), json!(false));
        }
        evidence.insert("observationStatus".into(), json!("unavailable"));
        evidence.insert("visualChangeObserved".into(), Value::Null);
    }
    if tool.name == "audit.query" {
        evidence.insert("auditScanAttempted".to_string(), json!(false));
    }
    if matches!(tool.name, "automation.step" | "workflow.run") {
        evidence.insert("stepsRun".to_string(), json!(0));
    }
    if tool.name == "isolation.session" {
        evidence.insert("route".to_string(), json!("none"));
        evidence.insert("captureRoute".to_string(), json!("none"));
        for field in [
            "requestSubmitted",
            "requestExecutionStarted",
            "requestExpiredBeforeExecution",
            "captureAttempted",
            "captureProduced",
            "minimizedWakeAttempted",
            "minimizedWakeApplied",
            "desktopSwitchAttempted",
            "systemInputDispatched",
            "observationCompleted",
        ] {
            evidence.insert(field.to_string(), json!(false));
        }
        evidence.insert("dispatchPrimitiveAttempts".to_string(), json!(0));
        evidence.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(0));
        evidence.insert("observationStatus".to_string(), json!("unavailable"));
        evidence.insert("visualChangeObserved".to_string(), Value::Null);
    }
    if tool.name == "target.resolve"
        || (tool.name == "automation.step"
            && (input_path == "$.resolve" || input_path.starts_with("$.resolve.")))
    {
        let resolve_args = if tool.name == "target.resolve" {
            Some(raw_args)
        } else {
            raw_args.get("resolve")
        };
        let kind = resolve_args
            .and_then(Value::as_object)
            .and_then(|o| o.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or("");
        evidence.insert("kind".to_string(), json!(kind));
        for key in [
            "resolverAttempted",
            "targetResolved",
            "targetStored",
            "uiaInitializationAttempted",
            "uiaSearchAttempted",
            "backgroundSafe",
        ] {
            evidence.insert(key.to_string(), json!(false));
        }
    }
}
fn extract_xy(args: &JsonObject) -> Result<(i32, i32), &'static str> {
    let coord_range = i64::from(i32::MIN)..=i64::from(i32::MAX);
    let Some(x) = args
        .get("x")
        .and_then(|v| crate::plan::integral_json_i64(v, coord_range.clone()))
    else {
        return Err("$.x");
    };
    let Some(y) = args
        .get("y")
        .and_then(|v| crate::plan::integral_json_i64(v, coord_range))
    else {
        return Err("$.y");
    };
    Ok((x as i32, y as i32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::tool_by_name;

    fn test_session(id: &str, expires_at: i64) -> ObservationSession {
        let now = now_ms();
        ObservationSession {
            id: id.to_string(), created_at: now, last_refreshed_at: now, expires_at,
            cursor: 0, dropped_events: 0, events: Vec::new(), hints: JsonObject::new(),
            window_summary: Vec::new(), window_summary_complete: false, active_window_hash: None,
            last_window_observed_at: None, last_frame_hash: None, last_frame_window_hash: None,
            last_frame_route: None,
            #[cfg(windows)]
            last_frame_identity: None,
            last_frame_composed_100ns: None, last_frame_observed_at: None,
            screenshots_started: 0, capture_attempts: 0, capture_attempts_unknown: 0, native_uia: None,
        }
    }

    #[cfg(windows)]
    fn store_native_session(runtime: &Runtime, session: ObservationSession) {
        let mut reservation = runtime.reserve_observation_cleanup().unwrap().unwrap();
        runtime.store_session_with_reservation(session, Some(&mut reservation)).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn concurrent_native_cleanup_reservations_cannot_claim_the_same_slot() {
        let runtime = std::sync::Arc::new(Runtime::new(RuntimeEnv::new()));
        for index in 0..(MAX_PENDING_NATIVE_CLEANUPS - 1) {
            assert!(runtime.retain_observation_cleanup(
                &format!("pending-{index}"), 0,
                crate::providers::uia_events::NativeSubscription::test_only_lease(),
            ));
        }

        let start = std::sync::Arc::new(std::sync::Barrier::new(3));
        let attempted = std::sync::Arc::new(std::sync::Barrier::new(3));
        let release = std::sync::Arc::new(std::sync::Barrier::new(3));
        let (tx, rx) = std::sync::mpsc::channel();
        let workers: Vec<_> = (0..2).map(|_| {
            let runtime = runtime.clone();
            let start = start.clone();
            let attempted = attempted.clone();
            let release = release.clone();
            let tx = tx.clone();
            std::thread::spawn(move || {
                start.wait();
                let reservation = runtime.reserve_observation_cleanup();
                tx.send(reservation.as_ref().is_ok_and(Option::is_some)).unwrap();
                attempted.wait();
                release.wait();
                drop(reservation);
            })
        }).collect();
        drop(tx);
        start.wait();
        attempted.wait();
        let results: Vec<_> = (0..2).map(|_| rx.recv().unwrap()).collect();
        let (reserved, in_use) = {
            let state = runtime.state.read().unwrap();
            (state.reserved_native_cleanup, state.native_cleanup_leases_in_use())
        };
        release.wait();
        for worker in workers { worker.join().unwrap(); }
        assert_eq!(results.iter().filter(|reserved| **reserved).count(), 1);
        assert_eq!(reserved, 1);
        assert_eq!(in_use, MAX_PENDING_NATIVE_CLEANUPS);
        assert_eq!(runtime.state.read().unwrap().reserved_native_cleanup, 0);

        let dropped = runtime.reserve_observation_cleanup().unwrap().unwrap();
        drop(dropped);
        assert_eq!(runtime.state.read().unwrap().reserved_native_cleanup, 0);
        let mut converted = runtime.reserve_observation_cleanup().unwrap().unwrap();
        assert!(converted.retain(
            "reserved-cleanup", 0,
            crate::providers::uia_events::NativeSubscription::test_only_lease(),
        ));
        let state = runtime.state.read().unwrap();
        assert_eq!(state.reserved_native_cleanup, 0);
        assert_eq!(state.pending_native_cleanup.len(), MAX_PENDING_NATIVE_CLEANUPS);
        assert_eq!(state.native_cleanup_leases_in_use(), MAX_PENDING_NATIVE_CLEANUPS);
    }

    #[cfg(windows)]
    #[test]
    fn pruning_multiple_expired_native_sessions_preserves_all_retry_handles() {
        let runtime = Runtime::new(RuntimeEnv::new());
        for index in 0..(MAX_PENDING_NATIVE_CLEANUPS - 2) {
            assert!(runtime.retain_observation_cleanup(
                &format!("pending-{index}"), 0,
                crate::providers::uia_events::NativeSubscription::test_only_lease(),
            ));
        }
        for id in ["expired-a", "expired-b"] {
            let mut session = test_session(id, now_ms() + 60_000);
            session.native_uia = Some(
                crate::providers::uia_events::NativeSubscription::test_only_lease(),
            );
            store_native_session(&runtime, session);
        }
        {
            let mut state = runtime.state.write().unwrap();
            state.sessions.get_mut("expired-a").unwrap().expires_at = 0;
            state.sessions.get_mut("expired-b").unwrap().expires_at = 0;
        }
        runtime.store_session(test_session("fresh", now_ms() + 60_000)).unwrap();
        let state = runtime.state.read().unwrap();
        assert!(!state.sessions.contains_key("expired-a"));
        assert!(!state.sessions.contains_key("expired-b"));
        assert!(state.pending_native_cleanup.contains_key("expired-a"));
        assert!(state.pending_native_cleanup.contains_key("expired-b"));
        assert_eq!(state.pending_native_cleanup.len(), MAX_PENDING_NATIVE_CLEANUPS);
        assert_eq!(state.native_cleanup_leases_in_use(), MAX_PENDING_NATIVE_CLEANUPS);
    }

    #[test]
    fn tool_arguments_borrow_clean_payloads_and_only_strip_top_level_controls() {
        let payload = json!({"nested": {"evidenceLevel": "debug", "maxOutputTokens": 10}});
        let args = tool_arguments(&payload);
        assert!(std::ptr::eq(args.as_ref(), payload.as_object().unwrap()));
        for controls in [
            json!({"evidenceLevel": "summary"}),
            json!({"maxOutputTokens": 512}),
            json!({"evidenceLevel": "standard", "maxOutputTokens": 256}),
        ] {
            let mut request = controls.clone();
            request["nested"] = payload["nested"].clone();
            assert_eq!(tool_arguments(&request).as_ref(), args.as_ref());
            for (key, value) in controls.as_object().unwrap() {
                assert_eq!(&request[key], value);
            }
        }
        assert!(strip_response_control_args(&Value::Null).is_empty());
    }

    #[test]
    fn set_target_evicts_oldest_entries_beyond_max_targets() {
        let rt = Runtime::new(RuntimeEnv::new());
        for i in 0..(MAX_TARGETS + 10) {
            let mut t = JsonObject::new();
            t.insert("idx".to_string(), json!(i));
            rt.set_target(format!("t:{i}"), t);
        }
        assert!(rt.get_target("t:0").is_none());
        assert!(rt.get_target("t:9").is_none());
        assert!(rt.get_target("t:10").is_some());
        assert!(rt.get_target(&format!("t:{}", MAX_TARGETS + 9)).is_some());
    }

    #[test]
    fn store_session_prunes_expired_and_enforces_max_sessions() {
        let rt = Runtime::new(RuntimeEnv::new());
        let now = now_ms();
        rt.store_session(ObservationSession {
            id: "expired".to_string(),
            created_at: now - 20_000,
            last_refreshed_at: now - 20_000,
            expires_at: now + 60_000,
            cursor: 0,
            dropped_events: 0,
            events: Vec::new(),
            hints: JsonObject::new(),
            window_summary: Vec::new(),
            window_summary_complete: false,
            last_window_observed_at: None,
            active_window_hash: None,
            last_frame_hash: None,
            last_frame_window_hash: None,
            last_frame_route: None,
            #[cfg(windows)]
            last_frame_identity: None,
            last_frame_composed_100ns: None,
            last_frame_observed_at: None,
            screenshots_started: 0,
            capture_attempts: 0,
            capture_attempts_unknown: 0,
            native_uia: None,
        }).unwrap();
        rt.state.write().unwrap().sessions.get_mut("expired").unwrap().expires_at = now - 1_000;
        for i in 0..(MAX_SESSIONS + 5) {
            rt.store_session(ObservationSession {
                id: format!("s:{i}"),
                created_at: now + i as i64,
                last_refreshed_at: now + i as i64,
                expires_at: now + 60_000 + i as i64,
                cursor: 0,
                dropped_events: 0,
                events: Vec::new(),
                hints: JsonObject::new(),
                window_summary: Vec::new(),
                window_summary_complete: false,
                last_window_observed_at: None,
                active_window_hash: None,
                last_frame_hash: None,
                last_frame_window_hash: None,
                last_frame_route: None,
                #[cfg(windows)]
                last_frame_identity: None,
                last_frame_composed_100ns: None,
                last_frame_observed_at: None,
                screenshots_started: 0,
                capture_attempts: 0,
                capture_attempts_unknown: 0,
                native_uia: None,
            }).unwrap();
        }
        assert!(!rt.state.read().unwrap().sessions.contains_key("expired"));
        assert!(rt.live_session("s:0").is_none());
        assert!(rt.live_session("s:4").is_none());
        assert!(rt.live_session("s:5").is_some());
        assert!(rt.live_session(&format!("s:{}", MAX_SESSIONS + 4)).is_some());
        let mut newest = rt.live_session("s:5").unwrap();
        newest.id = "newest-short-ttl".to_string();
        newest.expires_at = now + 5_000;
        rt.store_session(newest).unwrap();
        assert!(rt.live_session("newest-short-ttl").is_some());
        assert!(rt.live_session("s:5").is_none());
        assert_eq!(rt.state.read().unwrap().sessions.len(), MAX_SESSIONS);
    }

    #[test]
    fn desktop_move_recovery_distinguishes_readback_failure_from_no_dispatch() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let tool = tool_by_name("window.isolation").unwrap();
        for (dispatch, observed, recoverable) in [
            (json!(true), Value::Null, false),
            (Value::Null, json!(true), false),
            (json!(false), Value::Null, true),
        ] {
            let payload = json!({
                "route":"windows-virtual-desktop", "dispatched":dispatch, "desktopId":"fixture",
                "expectedDesktopObserved":observed, "verified":observed == true,
            });
            let err = ProviderError::new("provider_unavailable", "fixture", payload.as_object().unwrap().clone());
            let result = runtime.windows_provider_failure(&tool, now_ms(), &err, "Inspect the window.");
            let view = crate::result::apply_evidence_level(result, Some("summary"), None);
            assert_eq!(view["error"]["recoverable"], recoverable);
            assert_eq!(view["error"]["nextAction"].as_str().unwrap().contains("Do not repeat"), !recoverable);
            assert_eq!(view["evidence"].get("expectedDesktopObserved"), Some(&observed));
            assert_eq!(view["evidence"].get("dispatched"), Some(&dispatch));
        }
    }

    #[test]
    fn input_receipts_keep_progress_and_do_not_recommend_repeating_effects() {
        let rt = Runtime::new(RuntimeEnv::new());
        for (name, route, dispatched, recoverable) in [
            ("window.focus", "rust-win32", json!(true), false),
            ("window.restore", "rust-win32", json!(true), false),
            ("window.restore", "rust-win32", json!(false), true),
            ("input.key", "win32-intrusive-sendinput", Value::Null, false),
            ("input.type", "win32-intrusive-sendinput", json!(false), true),
            ("pointer.click", "win32-intrusive-sendinput", json!(true), false),
            ("pointer.move", "win32-intrusive-setcursorpos", json!(true), false),
            ("action.interact", "win32-intrusive-sendinput", Value::Null, false),
            ("action.interact", "win32-bg-message", json!(false), true),
            ("action.interact", "win32-bg-message", Value::Null, false),
            ("action.click", "win32-bg-message", json!(true), false),
            ("action.select", "uia-semantic", Value::Null, false),
            ("action.setValue", "dom-script", Value::Null, false),
        ] {
            let tool = tool_by_name(name).unwrap();
            let payload = json!({"route":route, "dispatched":dispatched, "verified":false});
            let error = ProviderError::new("provider_unavailable", "fixture", payload.as_object().unwrap().clone());
            let response = rt.windows_provider_failure(&tool, now_ms(), &error, "Retry.");
            let response = crate::result::apply_evidence_level(response, Some("summary"), None);
            assert_eq!(response["error"]["recoverable"], recoverable, "{name}");
            assert_eq!(response["error"]["nextAction"] == "Retry.", recoverable, "{name}");
            assert_eq!(response["evidence"].get("dispatched"), Some(&dispatched));
            assert_eq!(response["evidence"]["verified"], false);
        }
        let receipt = json!({
            "route":"win32-intrusive-sendinput", "dispatched":true, "verified":false,
            "dispatchStage":"acknowledged", "dispatchPrimitiveAttempts":1,
            "dispatchPrimitiveAcknowledgements":1, "partialDispatchPossible":false,
            "inputEventsRequested":4, "inputEventsInserted":4, "keyboardInput":true,
            "keyboardForegroundMatched":true, "windowHandleHash":"fixture",
            "keyStateSampledCount":12, "keysObservedDown":0, "hotkeyKeyCount":2,
            "cleanupAttempted":false, "cleanupPrimitiveAttempts":0,
            "cleanupPrimitiveAcknowledgements":0, "cleanupDispatchAcknowledged":null,
            "cleanupInputEventsRequested":0, "cleanupInputEventsInserted":0,
            "pendingReleaseCount":0, "inputStateVerified":false
        });
        let evidence = rt.intrusive_action_evidence(receipt.as_object().unwrap());
        for (key, value) in receipt.as_object().unwrap() {
            assert_eq!(evidence.get(key), Some(value), "{key}");
        }
        for matched in [Value::Null, json!(false)] {
            let payload = json!({"route":"win32-intrusive-sendinput", "dispatched":false, "keyboardForegroundMatched":matched});
            let err = ProviderError::new("stale_target", "fixture", payload.as_object().unwrap().clone());
            let tool = tool_by_name("action.interact").unwrap();
            let response = rt.windows_provider_failure(&tool, now_ms(), &err, "Check the foreground window.");
            assert_eq!(response["error"]["recoverable"], false);
            assert_eq!(response["evidence"].get("keyboardForegroundMatched"), Some(&matched));
        }
    }

    #[test]
    fn restore_receipts_keep_requested_mode_and_identity_bound_maximized_state() {
        let rt = Runtime::new(RuntimeEnv::new());
        for after in [json!(false), Value::Null] {
            let receipt = json!({"action":"restore", "restoreMaximized":true,
                "restoreRecommended":true, "restoreApplied":after == false,
                "maximizedBefore":true, "maximizedAfter":after,
                "windowIdentityMatched":after == false, "dispatched":true, "verified":after == false});
            let evidence = rt.intrusive_action_evidence(receipt.as_object().unwrap());
            for (key, value) in receipt.as_object().unwrap() {
                assert_eq!(evidence.get(key), Some(value), "{key}");
            }
        }
    }

    #[test]
    fn intrusive_click_receipts_keep_the_window_check_and_block_blind_retries() {
        let rt = Runtime::new(RuntimeEnv::new());
        let tool = tool_by_name("action.interact").unwrap();
        let clicked = json!({
            "windowHandleHash":"fixture", "pointerWindowMatched":true,
            "pointerWindowCheckPhase":"before_click", "pointerClicked":true, "verified":false
        });
        let evidence = rt.intrusive_action_evidence(clicked.as_object().unwrap());
        for (key, value) in clicked.as_object().unwrap() {
            assert_eq!(evidence.get(key), Some(value), "{key}");
        }
        for (phase, dispatched) in [("before_move", json!(false)), ("before_click", Value::Null)] {
            for matched in [json!(false), Value::Null] {
                let payload = json!({
                    "route":"win32-intrusive-sendinput", "pointerWindowMatched":matched,
                    "pointerWindowCheckPhase":phase, "dispatched":dispatched, "pointerClicked":false
                });
                let err = ProviderError::new("stale_target", "fixture", payload.as_object().unwrap().clone());
                let response = rt.windows_provider_failure(&tool, now_ms(), &err, "Inspect the screen point.");
                let response = crate::result::apply_evidence_level(response, Some("summary"), None);
                assert_eq!(response["error"]["recoverable"], false);
                let ev = &response["evidence"];
                assert_eq!(ev.get("pointerWindowMatched"), Some(&matched));
                assert_eq!(ev["pointerWindowCheckPhase"], phase);
                assert_eq!(ev.get("dispatched"), Some(&dispatched));
                assert_eq!(ev["pointerClicked"], false);
            }
        }
    }

    #[test]
    fn intrusive_interaction_requires_the_effect_of_the_requested_action() {
        let tool = tool_by_name("action.interact").unwrap();
        for profile in ["manual", "input-auto", "dev-auto"] {
            let mut env = RuntimeEnv::new();
            env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), profile.into());
            let rt = Runtime::new(env);
            // Only call the permission check. No input provider is invoked even on regression.
            let preflight = |args: &Value| {
                rt.intrusive_action_preflight(&tool, now_ms(), args.as_object().unwrap())
            };
            for (action, required, other) in [
                ("click", "pointerClicked", "keyboardInput"),
                ("typeText", "keyboardInput", "pointerClicked"),
                (" pressKey ", "keyboardInput", "pointerMoved"),
                ("hotkey", "keyboardInput", "pointerClicked"),
            ] {
                let mut args = json!({
                    "executionMode":"intrusive", "action":action,
                    "acknowledgeIntrusive":true, "reason":"fixture"
                });
                let blocked = preflight(&args).expect("an acknowledgement alone cannot authorize an effect");
                assert_eq!(blocked["error"]["code"], "intrusive_ack_required");
                let summary = crate::result::apply_evidence_level(blocked, Some("summary"), None);
                let ev = &summary["evidence"];
                assert_eq!(ev["risk"], "intrusive");
                assert_eq!(ev["requiredImpact"], required);
                assert_eq!(ev["dispatched"], false);
                assert_eq!(ev["dispatchPrimitiveAttempts"], 0);
                assert_eq!(ev["recoverySummary"]["nextInputPath"], "expectedImpact");
                assert_eq!(ev["recoverySummary"]["nextInputValue"], json!([required]));
                args["expectedImpact"] = json!([other]);
                let wrong = preflight(&args).unwrap();
                assert_eq!(wrong["evidence"]["requiredImpact"], required);
                assert_eq!(wrong["evidence"]["recoverySummary"]["nextInputFeasible"], false);
                assert_eq!(wrong["evidence"]["recoverySummary"]["nextInputValue"], Value::Null);
                assert_eq!(wrong["evidence"]["recoverySummary"]["retryable"], false);
                args["expectedImpact"] = json!([]);
                assert_eq!(preflight(&args).unwrap()["evidence"]["requiredImpact"], required);
                args["expectedImpact"] = ev["recoverySummary"]["nextInputValue"].clone();
                assert!(preflight(&args).is_none());
                args["expectedImpact"] = json!([other, required]);
                assert!(preflight(&args).is_none());
            }
        }
    }

    #[test]
    fn intrusive_preflight_reports_unexecuted_effects_and_the_missing_input() {
        let rt = Runtime::new(RuntimeEnv::new());
        for (name, effect, impact) in [
            ("window.focus", "foregroundChanged", "foregroundMayChange"),
            ("window.restore", "restoreApplied", "windowMayRestore"),
            ("pointer.move", "pointerMoved", "pointerMoved"),
            ("pointer.click", "pointerClicked", "pointerClicked"),
            ("input.type", "keyboardInput", "keyboardInput"),
            ("input.key", "keyboardInput", "keyboardInput"),
        ] {
            let tool = tool_by_name(name).unwrap();
            for (args, missing) in [
                (json!({}), "acknowledgeIntrusive"),
                (json!({"acknowledgeIntrusive": true, "reason": " "}), "reason"),
                (json!({"acknowledgeIntrusive": true, "reason": "test"}), "expectedImpact"),
            ] {
                let res = rt
                    .intrusive_action_preflight(&tool, now_ms(), args.as_object().unwrap())
                    .unwrap();
                assert_eq!(res["error"]["code"], "intrusive_ack_required", "{name}");
                let ev = &res["evidence"];
                assert_eq!(ev["recoverySummary"]["nextInputPath"], missing, "{name}");
                assert_eq!(ev["recoverySummary"]["recoveryState"], "review-required");
                assert_eq!(ev["recoverySummary"]["retryable"], false);
                assert_eq!(ev["executionSummary"]["stepsRun"], 0, "{name}");
                if missing == "expectedImpact" {
                    assert_eq!(ev["requiredImpact"], impact, "{name}");
                    assert_eq!(ev["recoverySummary"]["nextInputValue"], json!([impact]), "{name}");
                    assert_eq!(ev["recoverySummary"]["nextInputFeasible"], true, "{name}");
                } else {
                    assert_eq!(ev["recoverySummary"]["nextInputValue"], Value::Null, "{name}");
                    assert_eq!(ev["recoverySummary"]["nextInputFeasible"], false, "{name}");
                }
                for key in ["dispatched", "verified", effect] {
                    assert_eq!(ev[key], false, "{name}/{missing}/{key}");
                }
            }
        }
        for (name, effects) in [
            ("exec.run", &["processSpawnAttempted"][..]),
            ("admin.request", &["requestCreated", "elevated"][..]),
        ] {
            let tool = tool_by_name(name).unwrap();
            let res = rt.intrusive_action_preflight(&tool, now_ms(), &JsonObject::new()).unwrap();
            assert_eq!(res["error"]["code"], "intrusive_ack_required");
            assert_eq!(res["evidence"]["recoverySummary"]["retryable"], false);
            assert_eq!(res["evidence"]["recoverySummary"]["nextInputFeasible"], false);
            assert!(!res["evidence"].as_object().unwrap().contains_key("requiredImpact"));
            for &key in effects {
                assert_eq!(res["evidence"][key], false, "{name}/{key}");
            }
        }
    }

    #[test]
    fn run_tool_rejects_non_object_arguments_and_validates_intrusive_envelope_types_in_auto_profiles() {
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".to_string(), "system-auto".to_string());
        let rt = Runtime::new(env);

        assert_eq!(rt.run_tool("health", &Value::Null)["ok"], json!(true));
        assert_eq!(rt.run_tool("health", &json!({}))["ok"], json!(true));
        for bad_raw in [json!(42), json!("bad"), json!(true), json!([1, 2])] {
            let res = rt.run_tool("health", &bad_raw);
            assert_eq!(res["ok"], json!(false), "{bad_raw}");
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{bad_raw}");
            assert_eq!(res["evidence"]["inputPath"], json!("$"), "{bad_raw}");
            assert_eq!(res["evidence"]["dispatched"], json!(false));
            assert_eq!(res["evidence"]["verified"], json!(false));
        }

        // Even under system-auto, malformed intrusive envelope fields must fail before provider calls.
        for (args, expected_path) in [
            (
                json!({ "windowHandleHash": "0000000000000000", "acknowledgeIntrusive": "true" }),
                "$.acknowledgeIntrusive",
            ),
            (
                json!({ "windowHandleHash": "0000000000000000", "reason": 123 }),
                "$.reason",
            ),
            (
                json!({ "windowHandleHash": "0000000000000000", "expectedImpact": "foregroundChange" }),
                "$.expectedImpact",
            ),
            (
                json!({ "windowHandleHash": "0000000000000000", "expectedImpact": ["foregroundChange", 7] }),
                "$.expectedImpact[1]",
            ),
        ] {
            let res = rt.run_tool("window.focus", &args);
            assert_eq!(res["ok"], json!(false), "{args}");
            assert_eq!(res["error"]["code"], json!("validation_failed"), "{args}");
            assert_eq!(res["evidence"]["inputPath"], json!(expected_path), "{args}");
            assert_eq!(res["evidence"]["foregroundChanged"], false, "{args}");
            assert_eq!(res["evidence"]["dispatched"], json!(false));
            assert_eq!(res["evidence"]["verified"], json!(false));
        }

        let mut full_env = RuntimeEnv::new();
        full_env.insert("WINDOWS_CONTROL_MCP_PROFILE".to_string(), "system-auto".to_string());
        for tool_def in crate::catalog::tool_catalog() {
            if let Some(enable_env) = tool_def.enable_env {
                full_env.insert(enable_env.to_string(), "1".to_string());
            }
        }
        let full_rt = Runtime::new(full_env);
        for tool_def in crate::catalog::tool_catalog() {
            let unknown_res = full_rt.run_tool(
                tool_def.name,
                &json!({ "__unexpectedTopField": 1, "evidenceLevel": "standard" }),
            );
            assert_eq!(unknown_res["ok"], json!(false), "{}", tool_def.name);
            assert_eq!(
                unknown_res["error"]["code"],
                json!("validation_failed"),
                "{}",
                tool_def.name
            );
            assert_eq!(
                unknown_res["evidence"]["inputPath"],
                json!("$.__unexpectedTopField"),
                "{}",
                tool_def.name
            );
            assert_eq!(
                unknown_res["evidence"]["dispatched"],
                json!(false),
                "{}",
                tool_def.name
            );
            assert_eq!(
                unknown_res["evidence"]["verified"],
                json!(false),
                "{}",
                tool_def.name
            );

            let non_obj_res = full_rt.run_tool(tool_def.name, &json!(["not", "an", "object"]));
            assert_eq!(non_obj_res["ok"], json!(false), "{}", tool_def.name);
            assert_eq!(
                non_obj_res["error"]["code"],
                json!("validation_failed"),
                "{}",
                tool_def.name
            );
            assert_eq!(non_obj_res["evidence"]["inputPath"], json!("$"), "{}", tool_def.name);
            assert_eq!(non_obj_res["evidence"]["dispatched"], json!(false), "{}", tool_def.name);
            assert_eq!(non_obj_res["evidence"]["verified"], json!(false), "{}", tool_def.name);
        }
        let screenshot_non_obj = full_rt.run_tool("screenshot.capture", &json!(123));
        assert_eq!(screenshot_non_obj["evidence"]["captureAttempted"], json!(false));
        assert_eq!(screenshot_non_obj["evidence"]["captureRoute"], json!("none"));
        let preview_unknown = full_rt.run_tool(
            "target.preview",
            &json!({ "targetId": "point:1", "includeSummary": "true" }),
        );
        assert_eq!(preview_unknown["evidence"]["inputPath"], json!("$.includeSummary"));
        assert_eq!(preview_unknown["evidence"]["previewOnly"], json!(true));
        assert_eq!(preview_unknown["evidence"]["captureAttempted"], json!(false));
    }
}
