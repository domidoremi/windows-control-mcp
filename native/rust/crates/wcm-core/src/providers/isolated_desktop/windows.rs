use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_SUCCESS, FILETIME, GetLastError, HANDLE, HWND, LPARAM, SetLastError,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_LIMIT_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, DESKTOP_CONTROL_FLAGS, DESKTOP_CREATEWINDOW, DESKTOP_ENUMERATE,
    DESKTOP_READOBJECTS, DESKTOP_WRITEOBJECTS, EnumDesktopWindows, GetProcessWindowStation,
    GetThreadDesktop, GetUserObjectInformationW, HDESK, OpenInputDesktop, UOI_IO, UOI_NAME,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW, GetCurrentThreadId, GetExitCodeProcess,
    GetProcessId, GetProcessTimes, OpenProcess, PROCESS_INFORMATION, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, ResumeThread,
    STARTF_USESHOWWINDOW, STARTUPINFOW, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_SHOWNOACTIVATE,
};
use windows::core::{BOOL, PCWSTR, PWSTR};

use super::{
    ACTIVE_PROCESS_LIMIT, MAX_LAUNCHES, MAX_SESSIONS, ProviderError, Request, evidence, invalid,
};
use crate::providers::screenshot::MinimizedStrategy;
use crate::providers::window::{SessionObservation, SessionSnapshot};
use crate::types::JsonObject;

mod control;
use super::control::{ControlCommand, OwnedWindow};
use control::ControlWorker;

pub(crate) fn serve_worker(desktop: &str, job: &str) -> Result<(), ProviderError> {
    control::serve(desktop, job)
}

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const CLEANUP_TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_CLOSED_RECEIPTS: usize = 8;
const MAX_EXPIRED_REQUEST_RECEIPTS: usize = 8;
const MAX_WINDOWS: usize = 256;

#[derive(Default)]
pub(crate) struct IsolationSessions {
    manager: Mutex<Option<Manager>>,
    worker_executable: Option<PathBuf>,
}

impl IsolationSessions {
    pub(crate) fn with_worker_executable(worker_executable: Option<PathBuf>) -> Self {
        Self {
            manager: Mutex::new(None),
            worker_executable,
        }
    }

    pub(crate) fn execute(&self, args: &JsonObject) -> Result<JsonObject, ProviderError> {
        let before = SessionSnapshot::capture();
        let caller_before = thread_desktop_name(unsafe { GetCurrentThreadId() });
        let mut result = self.execute_inner(args);
        let caller_after = thread_desktop_name(unsafe { GetCurrentThreadId() });
        let after = SessionSnapshot::capture();
        let payload = match &mut result {
            Ok(data) => data,
            Err(err) => &mut err.payload,
        };
        let caller_preserved = caller_before
            .as_ref()
            .ok()
            .zip(caller_after.as_ref().ok())
            .map(|(before, after)| before == after);
        let host_observation = after.observation_since(before);
        attach_host_session_observation(payload, host_observation, caller_preserved);
        payload.insert(
            "callerDesktopBefore".to_string(),
            json!(caller_before.as_ref().ok()),
        );
        payload.insert(
            "callerDesktopAfter".to_string(),
            json!(caller_after.as_ref().ok()),
        );
        payload.insert(
            "callerDesktopPreserved".to_string(),
            json!(caller_preserved),
        );
        let errors: Vec<_> = [caller_before, caller_after]
            .into_iter()
            .filter_map(Result::err)
            .map(|err| err.payload)
            .collect();
        if !errors.is_empty() {
            payload.insert("callerDesktopQueryErrors".to_string(), json!(errors));
        }
        if caller_preserved != Some(true) {
            payload
                .entry("degradedReason".to_string())
                .or_insert_with(|| json!("caller_desktop_not_preserved_or_unknown"));
        }
        if let Err(err) = &mut result {
            err.payload
                .entry("degradedReason".to_string())
                .or_insert_with(|| json!(err.code));
        }
        result
    }

    fn execute_inner(&self, args: &JsonObject) -> Result<JsonObject, ProviderError> {
        let request = Request::parse(args).map_err(|mut err| {
            let mut base = evidence(
                args.get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("inspect"),
                args.get("sessionId").and_then(Value::as_str),
            );
            base.extend(err.payload);
            base.insert(
                "action".to_string(),
                args.get("action")
                    .cloned()
                    .unwrap_or_else(|| json!("inspect")),
            );
            err.payload = base;
            err
        })?;
        let control = ControlKind::from_request(&request);
        self.submit(request, control).map_err(|mut error| {
            if error.payload.get("requestSubmitted") == Some(&json!(false))
                && let Some(kind) = control
            {
                kind.not_submitted(&mut error);
            }
            error
        })
    }

    fn submit(&self, request: Request, control: Option<ControlKind>) -> Result<JsonObject, ProviderError> {
        let mut base = evidence(request.action(), request.id());
        if let Some(plan) = interaction_plan(&request) {
            base.insert("interactionPlan".to_string(), plan);
        }
        let request_id = crate::trace_id();
        base.insert("requestId".to_string(), json!(request_id));
        let sender = {
            let mut guard = self.manager.lock().map_err(|_| {
                ProviderError::new(
                    "internal_error",
                    "Isolation manager state lock failed.",
                    base.clone(),
                )
            })?;
            if guard.is_none() {
                if !matches!(request, Request::Create { .. }) {
                    return if matches!(request, Request::Inspect { id: None }) {
                        base.extend(registry_evidence(false, 0, 0));
                        Ok(base)
                    } else {
                        Err(ProviderError::new(
                            "target_not_found",
                            "No owned session matches this sessionId.",
                            base,
                        ))
                    };
                }
                *guard = Some(Manager::start(self.worker_executable.clone())?);
            }
            let Some(manager) = guard.as_ref() else {
                return Err(ProviderError::new(
                    "internal_error",
                    "Isolation manager was not stored.",
                    base,
                ));
            };
            manager.sender.clone()
        };
        let (reply, receive) = mpsc::sync_channel(1);
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        sender
            .try_send(Envelope {
                request,
                request_id: request_id.clone(),
                deadline,
                reply,
            })
            .map_err(|err| {
                let code = if matches!(err, mpsc::TrySendError::Full(_)) {
                    "budget_exceeded"
                } else {
                    "provider_unavailable"
                };
                ProviderError::new(
                    code,
                    "Isolation manager is busy or stopped; no request was queued.",
                    base.clone(),
                )
            })?;
        base.insert("requestSubmitted".to_string(), json!(true));
        match receive.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(mut result) => {
                let payload = match &mut result {
                    Ok(data) => data,
                    Err(err) => &mut err.payload,
                };
                for (key, value) in base {
                    payload.entry(key).or_insert(value);
                }
                payload.insert("requestSubmitted".to_string(), json!(true));
                payload.insert("requestCompleted".to_string(), json!(true));
                result
            }
            Err(error) => Err(manager_reply_failure(base, error, control)),
        }
    }
}

fn interaction_plan(request: &Request) -> Option<Value> {
    let Request::Control { command: ControlCommand::Interact {
        operation, direction, units, timeout_ms, ..
    }, .. } = request else { return None };
    let mut plan = json!({"operation":operation, "timeoutMs":timeout_ms});
    if operation == "scroll" {
        plan["direction"] = json!(direction);
        plan["units"] = json!(units);
    }
    Some(plan)
}

#[derive(Clone, Copy)]
enum ControlKind {
    Capture(MinimizedStrategy),
    Semantic,
}

impl ControlKind {
    fn from_request(request: &Request) -> Option<Self> {
        match request {
            Request::Control { command: ControlCommand::Capture { minimized_strategy, .. }, .. } => {
                Some(Self::Capture(*minimized_strategy))
            }
            Request::Control { .. } => Some(Self::Semantic),
            _ => None,
        }
    }

    fn not_submitted(self, error: &mut ProviderError) {
        error.payload.insert("workerRequestSubmitted".into(), json!(false));
        error.payload.insert("workerRequestCompleted".into(), json!(false));
        error.payload.insert("partialDispatchPossible".into(), json!(false));
        if let Self::Capture(strategy) = self {
            error.payload.insert("captureReliable".into(), json!(false));
            control::attach_failed_worker_capture(error, strategy);
        }
    }
}

fn manager_reply_failure(
    mut payload: JsonObject,
    error: mpsc::RecvTimeoutError,
    control: Option<ControlKind>,
) -> ProviderError {
    payload.insert("requestCompleted".to_string(), json!(false));
    payload.insert("requestExecutionStarted".to_string(), Value::Null);
    payload.insert("requestExpiredBeforeExecution".to_string(), Value::Null);
    payload.insert("dispatched".to_string(), Value::Null);
    payload.insert("partialDispatchPossible".to_string(), json!(true));
    payload.insert("dispatchPrimitiveAttempts".to_string(), Value::Null);
    payload.insert("dispatchPrimitiveAcknowledgements".to_string(), Value::Null);
    payload.insert("backgroundSafe".to_string(), json!(false));
    payload.insert("degradedReason".to_string(), json!("isolation_request_completion_unknown"));
    let mut failure = ProviderError::new(
        if matches!(error, mpsc::RecvTimeoutError::Timeout) {
            "timeout"
        } else {
            "provider_unavailable"
        },
        "Isolation request completion is unknown. Inspect sessionId and lastOperation. Do not replay the request automatically.",
        payload,
    );
    if let Some(kind) = control {
        // The manager accepted this request, not necessarily the native worker.
        for key in ["workerRequestSubmitted", "workerReady", "workerNativeRoute",
            "workerForegroundPreserved", "workerCursorPreserved", "workerBackgroundSafe"] {
            failure.payload.insert(key.to_string(), Value::Null);
        }
        failure.payload.insert("workerRequestCompleted".into(), json!(false));
        if let ControlKind::Capture(strategy) = kind {
            failure.payload.insert("captureReliable".into(), json!(false));
            control::attach_failed_worker_capture(&mut failure, strategy);
        }
    }
    failure
}

fn attach_host_session_observation(
    payload: &mut JsonObject,
    observation: SessionObservation,
    caller_preserved: Option<bool>,
) {
    let native_safe = payload
        .get("backgroundSafe")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    observation.attach(payload, native_safe && caller_preserved == Some(true));
    payload.insert(
        "foregroundChanged".to_string(),
        json!(observation.foreground_preserved.map(|preserved| !preserved)),
    );
    payload.insert(
        "pointerMoved".to_string(),
        json!(observation.cursor_preserved.map(|preserved| !preserved)),
    );
}

struct Envelope {
    request: Request,
    request_id: String,
    deadline: Instant,
    reply: mpsc::SyncSender<Result<JsonObject, ProviderError>>,
}

struct Manager {
    sender: mpsc::SyncSender<Envelope>,
    shutdown: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Manager {
    fn start(worker_executable: Option<PathBuf>) -> Result<Self, ProviderError> {
        let (sender, receive) = mpsc::sync_channel::<Envelope>(4);
        let shutdown = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&shutdown);
        let worker = thread::Builder::new()
            .name("wcm-owned-desktops".to_string())
            .stack_size(1024 * 1024)
            .spawn(move || {
                // All owned native handles stay on this thread. Desktop creation
                // uses another short-lived thread; the MCP's threads never attach.
                let mut registry = Registry {
                    shutdown: Arc::clone(&stop),
                    worker_executable,
                    ..Default::default()
                };
                while !stop.load(Ordering::Acquire) {
                    registry.expire();
                    match receive.recv_timeout(Duration::from_millis(250)) {
                        Ok(envelope) => {
                            if stop.load(Ordering::Acquire) {
                                break;
                            }
                            let result = registry.handle(
                                envelope.request, &envelope.request_id, envelope.deadline,
                            );
                            let _ = envelope.reply.send(result);
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                for session in registry.sessions.values_mut() {
                    let _ = session.close("runtime_dropped");
                }
            })
            .map_err(|err| {
                ProviderError::new(
                    "provider_unavailable",
                    format!("Isolation manager start failed: {err}"),
                    evidence("create", None),
                )
            })?;
        Ok(Self {
            sender,
            shutdown,
            thread: Some(worker),
        })
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(worker) = self.thread.take() {
            let deadline = Instant::now() + Duration::from_secs(4);
            while !worker.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            if worker.is_finished() {
                let _ = worker.join();
            }
            // Do not join an unbounded native call. The noninheritable job
            // handles still enforce kill-on-close when the parent exits.
        }
    }
}

#[derive(Default)]
struct Registry {
    sessions: HashMap<String, NativeSession>,
    closed: VecDeque<(String, JsonObject)>,
    expired_requests: VecDeque<(String, JsonObject)>,
    shutdown: Arc<AtomicBool>,
    worker_executable: Option<PathBuf>,
}

impl Registry {
    fn handle(
        &mut self, request: Request, request_id: &str, deadline: Instant,
    ) -> Result<JsonObject, ProviderError> {
        let id = request.id().map(ToString::to_string);
        let action = request.action();
        let control = ControlKind::from_request(&request);
        let plan = interaction_plan(&request);
        // This is only an admission gate. A request admitted before its deadline
        // may still finish after the caller stops waiting; native calls are not cancelled.
        let expired = Instant::now() >= deadline;
        let mut result = if expired {
            let mut error = ProviderError::new(
                "timeout",
                "Isolation request expired in the manager queue; no native operation was started.",
                evidence(action, id.as_deref()),
            );
            error.payload.insert("partialDispatchPossible".to_string(), json!(false));
            error.payload.insert(
                "degradedReason".to_string(), json!("isolation_request_expired_before_execution"),
            );
            Err(error)
        } else {
            self.handle_request(request, request_id)
        };
        // Both matched replies and failures after worker admission carry the submission flag.
        if let (Some(kind), Err(error)) = (control, &mut result)
            && !error.payload.contains_key("workerRequestSubmitted")
        {
            kind.not_submitted(error);
        }
        let error_code = result.as_ref().err().map(|error| error.code.clone());
        let payload = match &mut result {
            Ok(data) => data,
            Err(err) => &mut err.payload,
        };
        payload.insert("action".to_string(), json!(action));
        payload.insert("sessionId".to_string(), json!(id));
        payload.insert("requestId".to_string(), json!(request_id));
        payload.insert("requestSubmitted".to_string(), json!(true));
        payload.insert("requestCompleted".to_string(), json!(true));
        payload.insert("requestExecutionStarted".to_string(), json!(!expired));
        payload.insert("requestExpiredBeforeExecution".to_string(), json!(expired));
        if let Some(plan) = plan {
            payload.insert("interactionPlan".to_string(), plan);
        }
        let operation = last_operation(payload, error_code.as_deref());
        if action != "inspect"
            && let Some(id) = id
        {
            if let Some(session) = self.sessions.get_mut(&id) {
                session.last_operation = Some(operation.clone());
            } else if let Some((_, receipt)) = self.closed.iter_mut().find(|(key, _)| key == &id) {
                receipt.insert("lastOperation".to_string(), json!(&operation));
            }
        }
        if expired {
            self.expired_requests.push_back((request_id.to_string(), operation));
            while self.expired_requests.len() > MAX_EXPIRED_REQUEST_RECEIPTS {
                self.expired_requests.pop_front();
            }
        }
        result
    }

    fn handle_request(&mut self, request: Request, request_id: &str) -> Result<JsonObject, ProviderError> {
        let action = request.action();
        match request {
            Request::Create {
                id,
                ttl_ms,
                memory_mib,
            } => {
                if self.sessions.len() >= MAX_SESSIONS {
                    return Err(ProviderError::new(
                        "budget_exceeded",
                        "At most two owned desktop sessions may remain active or cleanup-pending.",
                        evidence(action, Some(&id)),
                    ));
                }
                let mut session = NativeSession::create(&id, ttl_ms, memory_mib)?;
                session.shutdown = Arc::clone(&self.shutdown);
                let result = session
                    .verify_desktop()
                    .map(|_| {
                        let mut data = session.summary("create");
                        data.insert("desktopAdmissionVerified".to_string(), json!(true));
                        data.insert("desktopIsInput".to_string(), json!(false));
                        data.insert(
                            "observedDesktopName".to_string(),
                            json!(session.desktop_name),
                        );
                        data.insert("dispatched".to_string(), json!(true));
                        data.insert("dispatchPrimitiveAttempts".to_string(), json!(3));
                        data.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(3));
                        data
                    })
                    .map_err(|mut err| {
                        // The desktop and job already exist even when readback fails.
                        err.payload.insert("dispatched".to_string(), json!(true));
                        err.payload
                            .insert("dispatchPrimitiveAttempts".to_string(), json!(3));
                        err.payload
                            .insert("dispatchPrimitiveAcknowledgements".to_string(), json!(3));
                        err
                    });
                self.sessions.insert(id.clone(), session);
                if result.is_err() {
                    self.cleanup_after_failure(&id, "desktop_admission_failed", result)
                } else {
                    result
                }
            }
            Request::Inspect { id: None } => {
                let mut data = registry_evidence(true, self.sessions.len(), self.closed.len());
                data.insert("expiredRequestReceiptCount".to_string(), json!(self.expired_requests.len()));
                data.insert("expiredRequestReceipts".to_string(), json!(
                    self.expired_requests.iter()
                        .map(|(id, receipt)| (id.clone(), Value::Object(receipt.clone())))
                        .collect::<JsonObject>()
                ));
                let sessions: Vec<_> = self
                    .sessions
                    .values()
                    .map(|session| session.summary("inspect"))
                    .collect();
                data.insert("sessions".to_string(), json!(sessions));
                Ok(data)
            }
            Request::Inspect { id: Some(id) } => match self.sessions.get(&id) {
                Some(session) => session.inspect(),
                None => self.closed_receipt(&id, action),
            },
            Request::Launch {
                id,
                executable,
                arguments,
                cwd,
            } => {
                let Some(session) = self.sessions.get_mut(&id) else {
                    return Err(missing(&id));
                };
                let was_sealed = session.sealed;
                let result = session.launch(&executable, &arguments, cwd.as_deref());
                // A previously sealed session has already recorded its failed
                // cleanup. Its explicit launch rejection must not retry close,
                // overwrite the original reason, or archive the session.
                if !was_sealed && session.sealed && result.is_err() {
                    let reason = match &result {
                        Err(err) if err.payload.get("runtimeStopping") == Some(&json!(true)) => {
                            "runtime_stopping_during_admission"
                        }
                        Err(err) if err.payload.get("sessionExpired") == Some(&json!(true)) => {
                            "ttl_expired_during_admission"
                        }
                        _ => "process_admission_failed",
                    };
                    self.cleanup_after_failure(&id, reason, result)
                } else {
                    result
                }
            }
            Request::Close { id } => {
                if let Some(session) = self.sessions.get_mut(&id) {
                    let result = session.close("explicit_close");
                    self.archive_if_closed(&id, &result);
                    result
                } else {
                    self.closed_receipt(&id, action)
                }
            }
            Request::StartWorker { id } => {
                match (
                    self.sessions.get_mut(&id),
                    self.worker_executable.as_deref(),
                ) {
                    (Some(session), Some(executable)) => session.start_worker(executable),
                    (Some(session), None) => Err(ProviderError::new(
                        "provider_unavailable",
                        "No owned worker executable is configured for this host.",
                        session.summary(action),
                    )),
                    (None, _) => Err(missing(&id)),
                }
            }
            Request::Control {
                id, hash, command, ..
            } => {
                let Some(session) = self.sessions.get_mut(&id) else {
                    return Err(missing(&id));
                };
                session.control(&hash, command, request_id)
            }
        }
    }

    fn closed_receipt(&self, id: &str, action: &str) -> Result<JsonObject, ProviderError> {
        let (_, receipt) = self
            .closed
            .iter()
            .find(|(key, _)| key == id)
            .ok_or_else(|| missing(id))?;
        let mut data = receipt.clone();
        // Keep the original cleanup observations, but report this request's work separately.
        data.insert("action".to_string(), json!(action));
        if action == "close" {
            data.insert("alreadyClosed".to_string(), json!(true));
        }
        data.insert("cleanupAttempted".to_string(), json!(false));
        CloseDispatch::default().record(&mut data);
        Ok(data)
    }

    fn cleanup_after_failure(
        &mut self,
        id: &str,
        reason: &str,
        mut original: Result<JsonObject, ProviderError>,
    ) -> Result<JsonObject, ProviderError> {
        let Some(session) = self.sessions.get_mut(id) else {
            return original;
        };
        let cleanup = session.close(reason);
        if let Err(err) = &mut original {
            let report = match &cleanup {
                Ok(data) => data,
                Err(err) => &err.payload,
            };
            err.payload
                .insert("cleanupReport".to_string(), json!(report));
            err.payload.insert(
                "cleanupPending".to_string(),
                report.get("cleanupPending").cloned().unwrap_or(Value::Null),
            );
            err.payload.insert(
                "sessionStateBeforeCleanup".to_string(),
                err.payload.get("state").cloned().unwrap_or(Value::Null),
            );
            for key in [
                "state",
                "closed",
                "cleanupAttempted",
                "cleanupReason",
                "desktopHandleClosed",
                "processCleanupVerified",
                "workerProcessHandleRetained",
                "workerProcessAlive",
                "workerReady",
                "workerCleanup",
                "workerCleanupFailure",
            ] {
                if let Some(value) = report.get(key) {
                    err.payload.insert(key.to_string(), value.clone());
                }
            }
            err.payload.insert("sessionSealed".to_string(), json!(true));
        }
        self.archive_if_closed(id, &cleanup);
        original
    }

    fn archive_if_closed(&mut self, id: &str, result: &Result<JsonObject, ProviderError>) {
        if let Ok(data) = result
            && data.get("closed") == Some(&json!(true))
        {
            self.sessions.remove(id);
            self.closed.push_back((id.to_string(), data.clone()));
            while self.closed.len() > MAX_CLOSED_RECEIPTS {
                self.closed.pop_front();
            }
        }
    }

    fn expire(&mut self) {
        let expired: Vec<_> = self
            .sessions
            .iter()
            .filter(|(_, session)| !session.sealed && Instant::now() >= session.expires)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            if let Some(session) = self.sessions.get_mut(&id) {
                let result = session.expire();
                self.archive_if_closed(&id, &result);
            }
        }
    }
}

fn copy_worker_search(source: &JsonObject, destination: &mut JsonObject) {
    for key in [
        "requestedIndex", "uiaSearchTiming", "uiaFailureStage", "searchComplete",
        "visitedNodes", "maxDepthReached", "truncated", "truncationReason",
    ] {
        if let Some(value) = source.get(key) {
            destination.insert(key.to_string(), value.clone());
        }
    }
}

fn last_operation(payload: &JsonObject, error_code: Option<&str>) -> JsonObject {
    let mut operation = JsonObject::new();
    copy_worker_search(payload, &mut operation);
    crate::providers::action_evidence::copy_dispatch_and_readback(payload, &mut operation);
    for key in [
        "action", "sessionId", "requestId", "route", "fallbackAttempted", "interactionPlan",
        "requestSubmitted", "requestCompleted", "requestExecutionStarted", "requestExpiredBeforeExecution",
        "processId", "processCreationSucceeded", "processResumeAcknowledged",
        "processAdmissionVerified", "expectedDesktopObserved", "closed",
        "cleanupAttempted", "cleanupPending", "cleanupReason", "processCleanupVerified", "activeJobProcesses",
        "workerProcessHandleRetained",
        "verified", "workerReady", "workerRequestSubmitted", "workerRequestCompleted",
        "workerFailed", "workerProcessId", "workerProcessCreationAttempted", "workerProcessCreationSucceeded",
        "workerJobAdmissionVerified", "workerInitializationVerified", "workerInitializationMismatch",
        "workerStartupPrimitiveAttempts", "workerStartupPrimitiveAcknowledgements",
        "workerTerminationAcknowledged", "workerCleanup", "workerCleanupFailure",
        "workerCaptureObservationStage", "workerNativeRoute", "workerBackgroundSafe",
        "workerForegroundPreserved", "workerCursorPreserved",
        "workerSessionObservationReason", "visualChangeObserved", "observationCompleted",
        "preDispatchWindowIdentityVerified", "postDispatchWindowIdentityVerified",
        "postDispatchWindowIdentityFailure",
        "observationStatus", "baselineReset", "baselineResetReason", "previousCaptureRoute",
        "baselineUnchanged", "discardedReason",
        "windowMinimizedBefore", "windowMinimizedAfter",
        "windowStateChanged", "minimizedStrategy", "minimizedWakeAttempted",
        "minimizedWakeApplied", "wokeFromMinimized", "zOrderLowered", "wakeZOrderAtBottom",
        "wakeZOrderAboveShell", "wakeZOrderBoundary", "wakeZOrderObservationScope", "wakeSettledZOrder",
        "wakeSettledMinimized", "wakeForegroundPreserved", "wakeCursorPreserved", "wakeError",
        "wakeTargetIdentityScope", "wakeTargetIdentityPhase", "wakeTargetIdentityMatched", "postWakeWindowIdentityVerified",
        "wakeCapturePolicy", "wakeCaptureAdmitted", "ownedWakeDesktopChecks",
    ] {
        if let Some(value) = payload.get(key) {
            operation.insert(key.to_string(), value.clone());
        }
    }
    crate::providers::screenshot::copy_native_capture_evidence(payload, &mut operation);
    if let Some(code) = error_code {
        operation.insert("errorCode".to_string(), json!(code));
    }
    operation
}

fn registry_evidence(started: bool, active: usize, closed: usize) -> JsonObject {
    let mut data = evidence("inspect", None);
    data.insert("managerStarted".to_string(), json!(started));
    data.insert("activeSessionCount".to_string(), json!(active));
    data.insert("closedReceiptCount".to_string(), json!(closed));
    data.insert("maxSessions".to_string(), json!(MAX_SESSIONS));
    data.insert("maxExpiredRequestReceipts".to_string(), json!(MAX_EXPIRED_REQUEST_RECEIPTS));
    data.insert("expiredRequestReceiptCount".to_string(), json!(0));
    data.insert("expiredRequestReceipts".to_string(), json!({}));
    data
}

fn missing(id: &str) -> ProviderError {
    ProviderError::new(
        "target_not_found",
        "No owned session matches this sessionId.",
        evidence("inspect", Some(id)),
    )
}

fn native_error(api: &str, error: windows::core::Error) -> ProviderError {
    let mut data = JsonObject::new();
    data.insert("api".to_string(), json!(api));
    data.insert(
        "hresult".to_string(),
        json!(format!("0x{:08X}", error.code().0 as u32)),
    );
    data.insert("nativeError".to_string(), json!(error.to_string()));
    ProviderError::new(
        "provider_unavailable",
        format!("{api} failed: {error}"),
        data,
    )
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn object_name(handle: HANDLE) -> Result<String, ProviderError> {
    let mut required = 0;
    let first =
        unsafe { GetUserObjectInformationW(handle, UOI_NAME, None, 0, Some(&mut required)) };
    if required == 0 || required > 8192 {
        return Err(first
            .err()
            .map(|err| native_error("GetUserObjectInformationW(size)", err))
            .unwrap_or_else(|| {
                ProviderError::new(
                    "verification_failed",
                    "Desktop/station name size was invalid.",
                    JsonObject::new(),
                )
            }));
    }
    let mut buffer = vec![0u16; (required as usize).div_ceil(2)];
    unsafe {
        GetUserObjectInformationW(
            handle,
            UOI_NAME,
            Some(buffer.as_mut_ptr().cast()),
            required,
            None,
        )
    }
    .map_err(|err| native_error("GetUserObjectInformationW(name)", err))?;
    let len = buffer.iter().position(|unit| *unit == 0).ok_or_else(|| {
        ProviderError::new(
            "verification_failed",
            "Desktop/station name was not NUL-terminated.",
            JsonObject::new(),
        )
    })?;
    Ok(String::from_utf16_lossy(&buffer[..len]))
}

fn thread_desktop_name(thread_id: u32) -> Result<String, ProviderError> {
    // GetThreadDesktop returns a borrowed handle, never closed here.
    let desktop = unsafe { GetThreadDesktop(thread_id) }
        .map_err(|err| native_error("GetThreadDesktop", err))?;
    object_name(HANDLE(desktop.0))
}

fn desktop_is_input(desktop: HDESK) -> Result<bool, ProviderError> {
    let mut input = BOOL(0);
    unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_IO,
            Some((&mut input as *mut BOOL).cast()),
            size_of::<BOOL>() as u32,
            None,
        )
    }
    .map_err(|err| native_error("GetUserObjectInformationW(input)", err))?;
    Ok(input.as_bool())
}

struct KernelHandle(Option<HANDLE>);

impl KernelHandle {
    fn raw(&self) -> HANDLE {
        self.0.unwrap_or_default()
    }
    fn close(&mut self) -> Result<(), ProviderError> {
        if let Some(handle) = self.0 {
            unsafe { CloseHandle(handle) }.map_err(|err| native_error("CloseHandle", err))?;
            self.0 = None;
        }
        Ok(())
    }
}

impl Drop for KernelHandle {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

struct OwnedProcess {
    process: KernelHandle,
    thread: KernelHandle,
    pid: u32,
    tid: u32,
    created: Option<u64>,
}

struct NativeSession {
    id: String,
    desktop_name: String,
    station_name: String,
    desktop: Option<HDESK>,
    job: KernelHandle,
    processes: Vec<OwnedProcess>,
    created_at: i64,
    expires_at: i64,
    expires: Instant,
    memory_mib: u64,
    sealed: bool,
    cleanup_reason: Option<String>,
    cleanup_errors: Vec<JsonObject>,
    ttl_cleanup: Option<JsonObject>,
    last_operation: Option<JsonObject>,
    process_cleanup_verified: bool,
    shutdown: Arc<AtomicBool>,
    job_name: String,
    worker: Option<ControlWorker>,
}

impl NativeSession {
    fn create(id: &str, ttl_ms: u64, memory_mib: u64) -> Result<Self, ProviderError> {
        let mut memory = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        unsafe { GlobalMemoryStatusEx(&mut memory) }
            .map_err(|err| native_error("GlobalMemoryStatusEx", err))?;
        if memory.ullAvailPhys < (memory_mib + 2048) * 1024 * 1024 {
            let mut data = evidence("create", Some(id));
            data.insert(
                "availablePhysicalBytes".to_string(),
                json!(memory.ullAvailPhys),
            );
            data.insert("memoryLimitMiB".to_string(), json!(memory_mib));
            return Err(ProviderError::new(
                "budget_exceeded",
                "Owned desktop admission requires its memory budget plus 2 GiB of available physical memory.",
                data,
            ));
        }
        let station = unsafe { GetProcessWindowStation() }
            .map_err(|err| native_error("GetProcessWindowStation", err))?;
        let station_name = object_name(HANDLE(station.0))?;
        let job_name = format!("wcm-owned-job-{}", crate::trace_id());
        let job_name_wide = wide(&job_name);
        unsafe { SetLastError(ERROR_SUCCESS) };
        let mut job = KernelHandle(Some(
            unsafe { CreateJobObjectW(None, PCWSTR(job_name_wide.as_ptr())) }
                .map_err(|err| allocation_error(native_error("CreateJobObjectW", err), id, 1, 0))?,
        ));
        if unsafe { GetLastError() } == windows::Win32::Foundation::ERROR_ALREADY_EXISTS {
            return Err(ProviderError::new(
                "verification_failed",
                "Owned job name already exists; no existing job is admitted.",
                evidence("create", Some(id)),
            ));
        }
        let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
            BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
                LimitFlags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                    | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
                    | JOB_OBJECT_LIMIT_JOB_MEMORY,
                ActiveProcessLimit: ACTIVE_PROCESS_LIMIT,
                ..Default::default()
            },
            JobMemoryLimit: memory_mib as usize * 1024 * 1024,
            ..Default::default()
        };
        if let Err(err) = unsafe {
            SetInformationJobObject(
                job.raw(),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        } {
            let mut original =
                allocation_error(native_error("SetInformationJobObject", err), id, 2, 1);
            if let Err(cleanup) = job.close() {
                original
                    .payload
                    .insert("cleanupError".to_string(), json!(cleanup.payload));
            }
            return Err(original);
        }
        let desktop_name = format!("wcm-isolated-{}", crate::trace_id());
        let name = wide(&desktop_name);
        let creator = thread::Builder::new()
            .name("wcm-create-desktop".to_string())
            .stack_size(512 * 1024)
            .spawn(move || {
                let access = DESKTOP_CREATEWINDOW.0
                    | DESKTOP_READOBJECTS.0
                    | DESKTOP_WRITEOBJECTS.0
                    | DESKTOP_ENUMERATE.0;
                unsafe {
                    CreateDesktopW(
                        PCWSTR(name.as_ptr()),
                        PCWSTR::null(),
                        None,
                        DESKTOP_CONTROL_FLAGS(0),
                        access,
                        None,
                    )
                }
                .map(|handle| handle.0 as isize)
                .map_err(|err| native_error("CreateDesktopW", err))
            })
            .map_err(|err| {
                allocation_error(
                    ProviderError::new(
                        "provider_unavailable",
                        format!("Desktop creator start failed: {err}"),
                        JsonObject::new(),
                    ),
                    id,
                    2,
                    2,
                )
            })?;
        let raw = creator
            .join()
            .map_err(|_| {
                allocation_error(
                    ProviderError::new(
                        "internal_error",
                        "Desktop creator stopped without returning a handle.",
                        JsonObject::new(),
                    ),
                    id,
                    3,
                    2,
                )
            })?
            .map_err(|err| allocation_error(err, id, 3, 2))?;
        let created_at = crate::now_ms();
        Ok(Self {
            id: id.to_string(),
            desktop_name,
            station_name,
            desktop: Some(HDESK(raw as *mut _)),
            job,
            processes: Vec::new(),
            created_at,
            expires_at: created_at + ttl_ms as i64,
            expires: Instant::now() + Duration::from_millis(ttl_ms),
            memory_mib,
            sealed: false,
            cleanup_reason: None,
            cleanup_errors: Vec::new(),
            ttl_cleanup: None,
            last_operation: None,
            process_cleanup_verified: false,
            shutdown: Arc::new(AtomicBool::new(false)),
            job_name,
            worker: None,
        })
    }

    fn verify_desktop(&self) -> Result<(), ProviderError> {
        let mut data = self.summary("inspect");
        data.insert("desktopAdmissionVerified".to_string(), json!(false));
        let result = (|| {
            let Some(desktop) = self.desktop else {
                return Err(missing(&self.id));
            };
            let observed = object_name(HANDLE(desktop.0))?;
            data.insert("observedDesktopName".to_string(), json!(observed));
            let input = desktop_is_input(desktop)?;
            data.insert("desktopIsInput".to_string(), json!(input));
            let input_desktop =
                unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) }
                    .map_err(|err| native_error("OpenInputDesktop", err))?;
            let current_input = object_name(HANDLE(input_desktop.0));
            let close = unsafe { CloseDesktop(input_desktop) }
                .map_err(|err| native_error("CloseDesktop(input-query)", err));
            let current_input = current_input.map_err(|mut err| {
                if let Err(cleanup) = &close {
                    err.payload
                        .insert("cleanupError".to_string(), json!(cleanup.payload));
                }
                err
            })?;
            data.insert("inputDesktopName".to_string(), json!(current_input));
            close?;
            if observed != self.desktop_name || input || current_input == self.desktop_name {
                return Err(ProviderError::new(
                    "verification_failed",
                    "Owned desktop identity or non-input admission failed.",
                    JsonObject::new(),
                ));
            }
            Ok(())
        })();
        result.map_err(|mut err| {
            data.extend(err.payload);
            err.payload = data;
            err
        })
    }

    fn summary(&self, action: &str) -> JsonObject {
        let mut data = evidence(action, Some(&self.id));
        data.insert("desktopName".to_string(), json!(self.desktop_name));
        data.insert("windowStationName".to_string(), json!(self.station_name));
        data.insert("createdAt".to_string(), json!(self.created_at));
        data.insert("expiresAt".to_string(), json!(self.expires_at));
        data.insert("memoryLimitMiB".to_string(), json!(self.memory_mib));
        data.insert(
            "activeProcessLimit".to_string(),
            json!(ACTIVE_PROCESS_LIMIT),
        );
        data.insert("maxLaunches".to_string(), json!(MAX_LAUNCHES));
        data.insert("launchCount".to_string(), json!(self.processes.len()));
        data.insert("breakawayAllowed".to_string(), json!(false));
        data.insert("jobKillOnClose".to_string(), json!(true));
        data.insert("sessionSealed".to_string(), json!(self.sealed));
        data.insert(
            "sessionExpired".to_string(),
            json!(Instant::now() >= self.expires),
        );
        data.insert(
            "runtimeStopping".to_string(),
            json!(self.shutdown.load(Ordering::Acquire)),
        );
        data.insert(
            "cleanupPending".to_string(),
            json!(self.sealed && (self.desktop.is_some() || self.job.0.is_some())),
        );
        data.insert("cleanupReason".to_string(), json!(self.cleanup_reason));
        data.insert(
            "processCleanupVerified".to_string(),
            json!(self.process_cleanup_verified),
        );
        data.insert("cleanupErrors".to_string(), json!(self.cleanup_errors));
        data.insert(
            "cleanupErrorDetails".to_string(),
            json!(indexed_errors(&self.cleanup_errors)),
        );
        data.insert("lastOperation".to_string(), json!(self.last_operation));
        if let Some(ttl) = &self.ttl_cleanup {
            data.insert("ttlCleanup".into(), json!(ttl));
        }
        data.insert(
            "state".to_string(),
            json!(if self.sealed {
                "cleanup_pending"
            } else {
                "ready"
            }),
        );
        if action == "create" {
            data.insert("dispatched".to_string(), json!(true));
            data.insert("dispatchPrimitiveAttempts".to_string(), json!(3));
            data.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(3));
        }
        if let Some(worker) = &self.worker {
            data.extend(worker.summary());
        }
        data
    }

    fn start_worker(&mut self, executable: &Path) -> Result<JsonObject, ProviderError> {
        self.ensure_launch_lease()?;
        if self.sealed {
            return Err(ProviderError::new(
                "observation_cancelled",
                "Owned session is sealed.",
                self.summary("startWorker"),
            ));
        }
        self.verify_desktop()?;
        if let Some(worker) = &self.worker {
            let mut data = self.summary("startWorker");
            data.insert("alreadyStarted".to_string(), json!(true));
            return if worker.is_ready() {
                Ok(data)
            } else {
                Err(ProviderError::new(
                    "observation_cancelled",
                    "Worker is no longer ready; close this session instead of replaying work.",
                    data,
                ))
            };
        }
        let executable = local_path(&executable.to_string_lossy(), false)?;
        let (worker, started) = ControlWorker::start(
            &executable,
            &self.desktop_name,
            &self.job_name,
            self.job.raw(),
            self.expires,
            &self.shutdown,
        )?;
        self.worker = Some(worker);
        let mut data = self.summary("startWorker");
        match started {
            Ok(started) => {
                data.extend(started);
                Ok(data)
            }
            Err(err) => {
                data.extend(err.payload);
                Err(ProviderError::new(err.code, err.message, data))
            }
        }
    }

    fn control(
        &mut self,
        hash: &str,
        command: ControlCommand,
        request_id: &str,
    ) -> Result<JsonObject, ProviderError> {
        self.ensure_launch_lease()?;
        if self.sealed {
            return Err(ProviderError::new(
                "observation_cancelled",
                "Owned session is sealed.",
                self.summary("interact"),
            ));
        }
        self.verify_desktop()?;
        let observed = self.windows()?;
        let owned = observed.windows.iter().find(|window| window.get("windowHandleHash") == Some(&json!(hash)))
            .ok_or_else(|| ProviderError::new(
                "target_not_found", "No independently observed owned-job window matches this hash.",
                json!({"windowDiscoveryComplete": observed.complete, "windowReadErrorDetails": indexed_errors(&observed.errors)})
                    .as_object().cloned().unwrap_or_default(),
            ))?;
        let target: OwnedWindow = serde_json::from_value(json!({
            "hash": hash, "processId": owned["processId"], "threadId": owned["threadId"],
            "processCreationTime": owned["processCreationTime"]
        }))
        .map_err(|err| {
            ProviderError::new(
                "verification_failed",
                format!("Owned window identity was incomplete: {err}"),
                JsonObject::new(),
            )
        })?;
        let mut data = self.summary("interact");
        let worker = self.worker.as_mut().ok_or_else(|| ProviderError::new(
            "provider_unavailable", "Explicitly startWorker with the exec acknowledgement before requesting isolated control.", data.clone(),
        ))?;
        let result = worker.execute(command, target, request_id, self.expires);
        data.extend(worker.summary());
        match result {
            Ok(payload) => {
                data.extend(payload);
                Ok(data)
            }
            Err(err) => {
                data.extend(err.payload);
                Err(ProviderError::new(err.code, err.message, data))
            }
        }
    }

    fn launch(
        &mut self,
        executable: &str,
        arguments: &[String],
        cwd: Option<&str>,
    ) -> Result<JsonObject, ProviderError> {
        if self.sealed {
            let mut data = self.summary("launch");
            data.insert("cleanupAttempted".to_string(), json!(false));
            return Err(ProviderError::new(
                "observation_cancelled",
                "This session is sealed; close it explicitly.",
                data,
            ));
        }
        self.ensure_launch_lease()?;
        if self.processes.len() >= MAX_LAUNCHES {
            return Err(ProviderError::new(
                "budget_exceeded",
                "This session reached its eight-launch lifetime budget.",
                self.summary("launch"),
            ));
        }
        self.verify_desktop()?;
        let executable = local_path(executable, false)?;
        let cwd = cwd.map(|path| local_path(path, true)).transpose()?;
        let image = wide(&executable.to_string_lossy());
        let mut command_line = wide(&command_line(&executable.to_string_lossy(), arguments));
        if command_line.len() > 32767 {
            return Err(invalid("Encoded command line exceeds the Win32 limit."));
        }
        let cwd_wide = cwd.as_ref().map(|path| wide(&path.to_string_lossy()));
        let mut desktop_path = wide(&format!("{}\\{}", self.station_name, self.desktop_name));
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(desktop_path.as_mut_ptr()),
            dwFlags: STARTF_USESHOWWINDOW,
            wShowWindow: SW_SHOWNOACTIVATE.0 as u16,
            ..Default::default()
        };
        let mut info = PROCESS_INFORMATION::default();
        let mut data = self.summary("launch");
        data.insert("processCreationAttempted".to_string(), json!(true));
        data.insert("dispatchPrimitiveAttempts".to_string(), json!(1));
        unsafe {
            CreateProcessW(
                PCWSTR(image.as_ptr()),
                Some(PWSTR(command_line.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_SUSPENDED | CREATE_NO_WINDOW,
                None,
                cwd_wide
                    .as_ref()
                    .map_or(PCWSTR::null(), |path| PCWSTR(path.as_ptr())),
                &startup,
                &mut info,
            )
        }
        .map_err(|err| {
            let native = native_error("CreateProcessW", err);
            data.extend(native.payload);
            ProviderError::new(native.code, native.message, data.clone())
        })?;
        let mut process = OwnedProcess {
            process: KernelHandle(Some(info.hProcess)),
            thread: KernelHandle(Some(info.hThread)),
            pid: info.dwProcessId,
            tid: info.dwThreadId,
            created: None,
        };
        data.insert("processCreationSucceeded".to_string(), json!(true));
        data.insert("processId".to_string(), json!(process.pid));
        data.insert("primaryThreadId".to_string(), json!(process.tid));
        data.insert("dispatched".to_string(), Value::Null);
        data.insert("partialDispatchPossible".to_string(), json!(true));
        data.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(1));
        let admission = (|| {
            data.insert("dispatchPrimitiveAttempts".to_string(), json!(2));
            unsafe { AssignProcessToJobObject(self.job.raw(), process.process.raw()) }
                .map_err(|err| native_error("AssignProcessToJobObject", err))?;
            data.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(2));
            let membership = in_job(process.process.raw(), self.job.raw())?;
            data.insert("jobMembershipVerified".to_string(), json!(membership));
            let created = creation_time(process.process.raw())?;
            let pid_matched = unsafe { GetProcessId(process.process.raw()) } == process.pid;
            let image_matched = process_image(process.process.raw())?
                .eq_ignore_ascii_case(&executable.to_string_lossy());
            process.created = Some(created);
            data.insert("processCreationTime".to_string(), json!(created));
            data.insert("processIdMatched".to_string(), json!(pid_matched));
            data.insert("processImageMatched".to_string(), json!(image_matched));
            if !membership || !pid_matched || !image_matched {
                return Err(ProviderError::new(
                    "verification_failed",
                    "Suspended process identity or job admission failed.",
                    JsonObject::new(),
                ));
            }
            // Creation/readback can outlive the initial admission check. Never
            // resume user code after TTL or Runtime teardown, even if the caller
            // already timed out. Keep the creation/job acknowledgements above.
            self.ensure_launch_lease()?;
            data.insert("dispatchPrimitiveAttempts".to_string(), json!(3));
            data.insert("processResumeAttempted".to_string(), json!(true));
            let previous = unsafe { ResumeThread(process.thread.raw()) };
            if previous == u32::MAX {
                return Err(native_error(
                    "ResumeThread",
                    windows::core::Error::from_win32(),
                ));
            }
            data.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(3));
            data.insert("processResumePreviousCount".to_string(), json!(previous));
            data.insert("processResumeAcknowledged".to_string(), json!(true));
            data.insert("dispatched".to_string(), json!(true));
            data.insert("partialDispatchPossible".to_string(), json!(false));
            if previous != 1 {
                return Err(ProviderError::new(
                    "verification_failed",
                    "New process did not have the expected single suspension.",
                    JsonObject::new(),
                ));
            }
            // Cross-desktop GetThreadDesktop returned access denied in the
            // controlled Win11 fixture even though explicit desktop enumeration
            // independently found its window. A non-GUI primary thread is not a
            // control target. Admission here verifies the exact process and job;
            // inspect verifies actual windows via EnumDesktopWindows.
            data.insert("processAdmissionVerified".to_string(), json!(true));
            data.insert(
                "processAdmissionScope".to_string(),
                json!("retained-process-identity-and-owned-job"),
            );
            data.insert(
                "requestedProcessDesktop".to_string(),
                json!(self.desktop_name),
            );
            data.insert("observedProcessDesktop".to_string(), Value::Null);
            data.insert("processDesktopVerified".to_string(), Value::Null);
            data.insert("expectedDesktopObserved".to_string(), Value::Null);
            let alive = process_alive(process.process.raw())?;
            data.insert("processAlive".to_string(), json!(alive));
            data.insert(
                "processExitCode".to_string(),
                json!(if alive {
                    None
                } else {
                    Some(exit_code(process.process.raw())?)
                }),
            );
            data.insert("isolatedWindowObserved".to_string(), Value::Null);
            data.insert(
                "observationStatus".to_string(),
                json!(if alive {
                    "process_admitted_window_not_yet_observed"
                } else {
                    "process_exited_after_admission"
                }),
            );
            Ok(())
        })();
        self.processes.push(process);
        data.insert("launchCount".to_string(), json!(self.processes.len()));
        if let Err(err) = admission {
            // A later observation failure must not erase completed process/job
            // admission. Failed admission seals; failed liveness readback does not.
            self.sealed = data.get("processAdmissionVerified") != Some(&json!(true));
            data.entry("processAdmissionVerified".to_string())
                .or_insert_with(|| json!(false));
            data.insert("sessionSealed".to_string(), json!(self.sealed));
            data.extend(err.payload);
            // An unassigned suspended process is still ours. Close must terminate
            // it through the retained creation handle as well as the owned job.
            return Err(ProviderError::new(err.code, err.message, data));
        }
        Ok(data)
    }

    fn ensure_launch_lease(&self) -> Result<(), ProviderError> {
        let expired = Instant::now() >= self.expires;
        let stopping = self.shutdown.load(Ordering::Acquire);
        if expired || stopping {
            return Err(ProviderError::new(
                "observation_cancelled",
                "Owned process resume is blocked because TTL expired or Runtime is stopping.",
                json!({
                    "sessionExpired": expired,
                    "runtimeStopping": stopping,
                    "processResumeAttempted": false,
                    "processResumeAcknowledged": false
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            ));
        }
        Ok(())
    }

    fn inspect(&self) -> Result<JsonObject, ProviderError> {
        let mut data = self.summary("inspect");
        if self.sealed {
            data.insert("cleanupAttempted".into(), json!(false));
            return Ok(data);
        }
        let result: Result<(), ProviderError> = (|| {
            self.verify_desktop()?;
            data.insert("desktopIsInput".to_string(), json!(false));
            data.insert("desktopAdmissionVerified".to_string(), json!(true));
            data.insert(
                "activeJobProcesses".to_string(),
                json!(active_processes(self.job.raw())?),
            );
            let mut processes = Vec::new();
            for process in &self.processes {
                let mut item = JsonObject::new();
                item.insert("processId".to_string(), json!(process.pid));
                item.insert("processCreationTime".to_string(), json!(process.created));
                let alive = process_alive(process.process.raw())?;
                item.insert("alive".to_string(), json!(alive));
                item.insert(
                    "exitCode".to_string(),
                    json!(if alive {
                        None
                    } else {
                        Some(exit_code(process.process.raw())?)
                    }),
                );
                item.insert(
                    "jobMembershipVerified".to_string(),
                    json!(in_job(process.process.raw(), self.job.raw())?),
                );
                processes.push(item);
            }
            data.insert("processes".to_string(), json!(processes));
            let observation = self.windows()?;
            data.insert(
                "isolatedWindowObserved".to_string(),
                json!(!observation.windows.is_empty()),
            );
            data.insert(
                "expectedDesktopObserved".to_string(),
                json!(if observation.windows.is_empty() {
                    None
                } else {
                    Some(true)
                }),
            );
            data.insert(
                "expectedDesktopObservationScope".to_string(),
                json!("enumerated-owned-windows"),
            );
            data.insert(
                "desktopVerificationMethod".to_string(),
                json!("EnumDesktopWindows+GetWindowThreadProcessId+IsProcessInJob"),
            );
            data.insert("windows".to_string(), json!(observation.windows));
            data.insert("windowReadErrors".to_string(), json!(observation.errors));
            data.insert(
                "windowReadErrorDetails".to_string(),
                json!(indexed_errors(&observation.errors)),
            );
            data.insert(
                "windowDiscoveryComplete".to_string(),
                json!(observation.complete),
            );
            data.insert(
                "windowEnumerationSucceeded".to_string(),
                json!(observation.enumeration_succeeded),
            );
            data.insert(
                "windowEnumerationTruncated".to_string(),
                json!(observation.truncated),
            );
            if !observation.complete {
                data.insert(
                    "degradedReason".to_string(),
                    json!("isolated_window_observation_incomplete"),
                );
            }
            data.insert(
                "observationStatus".to_string(),
                json!(if observation.complete {
                    "owned_windows_observed"
                } else {
                    "owned_window_observation_incomplete"
                }),
            );
            Ok(())
        })();
        match result {
            Ok(()) => Ok(data),
            Err(err) => {
                data.extend(err.payload);
                Err(ProviderError::new(err.code, err.message, data))
            }
        }
    }

    fn windows(&self) -> Result<WindowObservation, ProviderError> {
        // None means the owned handle has been released. Passing it through to
        // EnumDesktopWindows would silently enumerate the caller's desktop.
        let Some(desktop) = self.desktop else {
            return Err(ProviderError::new(
                "target_not_found",
                "Owned desktop handle has been released.",
                self.summary("inspect"),
            ));
        };
        struct Enumeration {
            handles: Vec<HWND>,
            truncated: bool,
        }
        unsafe extern "system" fn collect(hwnd: HWND, param: LPARAM) -> BOOL {
            let state = unsafe { &mut *(param.0 as *mut Enumeration) };
            if state.handles.len() == MAX_WINDOWS {
                state.truncated = true;
                unsafe { SetLastError(ERROR_SUCCESS) };
                return BOOL(0);
            }
            state.handles.push(hwnd);
            BOOL(1)
        }
        let mut enumeration = Enumeration {
            handles: Vec::new(),
            truncated: false,
        };
        unsafe { SetLastError(ERROR_SUCCESS) };
        let result = unsafe {
            EnumDesktopWindows(
                Some(desktop),
                Some(collect),
                LPARAM((&mut enumeration as *mut Enumeration) as isize),
            )
        };
        let enumeration_succeeded = result.is_ok();
        let mut windows = Vec::new();
        let mut errors = Vec::new();
        if !enumeration.truncated
            && let Err(error) = result
        {
            let no_native_error = error.code().0 == 0;
            let mut err = native_error("EnumDesktopWindows", error);
            if no_native_error {
                err.message = "EnumDesktopWindows returned false without a native error; window membership observation is incomplete.".to_string();
            }
            err.payload
                .insert("windowEnumerationSucceeded".to_string(), json!(false));
            // Win11 returned FALSE for a fresh empty desktop, with either a
            // stale size-query error or no error. Keep the cleared original
            // result incomplete; it does not prove an empty desktop.
            err.payload.insert(
                "windowsEnumerated".to_string(),
                json!(enumeration.handles.len()),
            );
            errors.push(error_detail(&err));
        }
        for hwnd in enumeration.handles {
            let mut pid = 0;
            let tid = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            let observation: Result<Option<JsonObject>, ProviderError> = (|| {
                let process = KernelHandle(Some(
                    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
                        .map_err(|err| native_error("OpenProcess(window-query)", err))?,
                ));
                if !in_job(process.raw(), self.job.raw())? {
                    return Ok(None);
                }
                // EnumDesktopWindows explicitly scopes these HWNDs to our held
                // desktop. Do not replace that independent observation with a
                // cross-desktop GetThreadDesktop query of a non-GUI primary thread.
                let mut title = [0u16; 512];
                unsafe { SetLastError(ERROR_SUCCESS) };
                let len = unsafe { GetWindowTextW(hwnd, &mut title) }.max(0) as usize;
                if len == 0 && unsafe { GetLastError() } != ERROR_SUCCESS {
                    return Err(native_error(
                        "GetWindowTextW",
                        windows::core::Error::from_win32(),
                    ));
                }
                let mut current_pid = 0;
                let current_tid = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut current_pid)) };
                if current_pid != pid || current_tid != tid {
                    return Err(ProviderError::new(
                        "stale_target",
                        "Window process/thread identity changed during isolated observation.",
                        JsonObject::new(),
                    ));
                }
                Ok(Some(json!({
                    "windowHandleHash": crate::providers::hash_handle(hwnd.0 as isize),
                    "windowHandleScope": "owned-desktop-session-only",
                    "processId": pid, "threadId": tid, "jobMembershipVerified": true,
                    "processCreationTime": creation_time(process.raw())?,
                    "expectedDesktopObserved": true,
                    "desktopVerificationMethod": "EnumDesktopWindows+GetWindowThreadProcessId+IsProcessInJob",
                    "title": String::from_utf16_lossy(&title[..len]),
                    "titleTruncated": len == title.len() - 1,
                    "visible": unsafe { IsWindowVisible(hwnd) }.as_bool(),
                    "minimized": unsafe { IsIconic(hwnd) }.as_bool(),
                    "verified": false
                }).as_object().cloned().unwrap_or_default()))
            })();
            match observation {
                Ok(Some(window)) => windows.push(window),
                Ok(None) => {}
                Err(mut err) => {
                    err.payload.insert(
                        "windowHandleHash".to_string(),
                        json!(crate::providers::hash_handle(hwnd.0 as isize)),
                    );
                    errors.push(error_detail(&err));
                }
            }
        }
        let complete = enumeration_succeeded && !enumeration.truncated && errors.is_empty();
        Ok(WindowObservation {
            windows,
            errors,
            complete,
            enumeration_succeeded,
            truncated: enumeration.truncated,
        })
    }

    fn expire(&mut self) -> Result<JsonObject, ProviderError> {
        // This close has no caller. Keep its observations separate from the last
        // request and from any later inspection or explicit cleanup retry.
        let before = SessionSnapshot::capture();
        let mut result = self.close("ttl_expired");
        let observation = SessionSnapshot::capture().observation_since(before);
        let (data, code) = match &mut result {
            Ok(data) => (data, None),
            Err(err) => (&mut err.payload, Some(err.code.as_str())),
        };
        let mut ttl = JsonObject::new();
        crate::providers::action_evidence::copy_dispatch_and_readback(data, &mut ttl);
        for key in [
            "action",
            "route",
            "state",
            "closed",
            "cleanupAttempted",
            "cleanupReason",
            "cleanupPending",
            "processCleanupVerified",
            "activeJobProcessesBeforeClose",
            "activeJobProcessesBeforeTermination",
            "activeJobProcesses",
            "retainedProcessAlive",
            "workerProcessHandleRetained",
            "workerProcessAlive",
            "workerCleanup",
            "workerCleanupFailure",
            "desktopHandleClosed",
            "desktopObjectDestroyed",
            "api",
            "hresult",
            "verified",
            "visualChangeObserved",
            "continuousSessionSafetyVerified",
        ] {
            if let Some(value) = data.get(key) {
                ttl.insert(key.into(), value.clone());
            }
        }
        if let Some(code) = code {
            ttl.insert("errorCode".into(), json!(code));
        }
        observation.attach(&mut ttl, true);
        // The registry archives only successful closes.
        if let Ok(data) = &mut result {
            data.insert("ttlCleanup".into(), Value::Object(ttl));
        } else {
            self.ttl_cleanup = Some(ttl);
        }
        result
    }

    fn close(&mut self, reason: &str) -> Result<JsonObject, ProviderError> {
        self.sealed = true;
        self.cleanup_reason = Some(reason.to_string());
        let mut data = self.summary("close");
        let (before_job, settle) = match &mut self.worker {
            Some(worker) if reason == "explicit_close" => {
                let (sample, deadline) = worker.before_job_cleanup();
                (Some(sample), deadline)
            }
            _ => (None, None),
        };
        let mut dispatch = CloseDispatch::default();
        // Owned processes can hold worker I/O. Terminate and observe them
        // before waiting for I/O release, without increasing either deadline.
        let process_cleanup = (|| {
            // Assignment can fail before resume. Never reopen a PID to kill it.
            for process in &self.processes {
                if process_alive(process.process.raw())?
                    && !in_job(process.process.raw(), self.job.raw())?
                {
                    dispatch.attempts += 1;
                    unsafe {
                        windows::Win32::System::Threading::TerminateProcess(
                            process.process.raw(),
                            1,
                        )
                    }
                    .map_err(|err| {
                        native_error("TerminateProcess(unadmitted-owned-process)", err)
                    })?;
                    dispatch.acknowledgements += 1;
                }
            }
            if self.job.0.is_some() {
                let mut active = active_processes(self.job.raw())?;
                data.insert("activeJobProcessesBeforeClose".to_string(), json!(active));
                // A signaled worker can still be counted by the job. Only a
                // worker-only session may spend the remainder of its grace here.
                if self.processes.is_empty() && let Some(deadline) = settle {
                    while active > 0 && Instant::now() < deadline {
                        thread::sleep(deadline.saturating_duration_since(Instant::now())
                            .min(Duration::from_millis(10)));
                        active = active_processes(self.job.raw())?;
                    }
                }
                data.insert("activeJobProcessesBeforeTermination".into(), json!(active));
                if active > 0 {
                    dispatch.attempts += 1;
                    unsafe { TerminateJobObject(self.job.raw(), 1) }
                        .map_err(|err| native_error("TerminateJobObject", err))?;
                    dispatch.acknowledgements += 1;
                }
                let deadline = Instant::now() + CLEANUP_TIMEOUT;
                loop {
                    let active = active_processes(self.job.raw())?;
                    let retained_alive = self
                        .processes
                        .iter()
                        .map(|process| process_alive(process.process.raw()))
                        .collect::<Result<Vec<_>, _>>()?
                        .into_iter()
                        .any(|alive| alive);
                    data.insert("activeJobProcesses".to_string(), json!(active));
                    data.insert("retainedProcessAlive".to_string(), json!(retained_alive));
                    if active == 0 && !retained_alive {
                        break;
                    }
                    if Instant::now() >= deadline {
                        return Err(ProviderError::new(
                            "timeout",
                            "Owned process termination is not yet observed.",
                            JsonObject::new(),
                        ));
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                data.insert("processCleanupVerified".to_string(), json!(true));
                self.process_cleanup_verified = true;
                self.processes.clear();
                self.job.close()?;
            }
            Ok(())
        })();
        // Process cleanup failures must not skip independent worker cleanup.
        let worker_failure = if let Some(worker) = &mut self.worker {
            let stopped = worker.stop(before_job, &mut dispatch);
            data.extend(worker.summary());
            match stopped {
                Ok(stopped) => {
                    data.insert("workerCleanup".to_string(), json!(stopped));
                    None
                }
                Err(err) => {
                    data.insert("workerCleanup".to_string(), json!(err.payload));
                    data.insert(
                        "workerCleanupFailure".to_string(),
                        json!(error_detail(&err)),
                    );
                    Some(err)
                }
            }
        } else {
            None
        };
        let cleanup = (|| {
            process_cleanup?;
            if let Some(err) = worker_failure {
                return Err(err);
            }
            if let Some(desktop) = self.desktop {
                unsafe { CloseDesktop(desktop) }
                    .map_err(|err| native_error("CloseDesktop(owned)", err))?;
                self.desktop = None;
            }
            Ok(())
        })();
        data.insert("cleanupReason".to_string(), json!(reason));
        data.insert("cleanupAttempted".to_string(), json!(true));
        dispatch.record(&mut data);
        data.insert(
            "desktopHandleClosed".to_string(),
            json!(self.desktop.is_none()),
        );
        // A released handle does not establish destruction of the USER object.
        data.insert("desktopObjectDestroyed".to_string(), Value::Null);
        data.insert("closed".to_string(), json!(cleanup.is_ok()));
        data.insert("cleanupPending".to_string(), json!(cleanup.is_err()));
        data.insert(
            "state".to_string(),
            json!(if cleanup.is_ok() {
                "closed"
            } else {
                "cleanup_pending"
            }),
        );
        if let Err(err) = cleanup {
            if self.cleanup_errors.len() == 8 {
                self.cleanup_errors.remove(0);
            }
            self.cleanup_errors.push(error_detail(&err));
            data.insert("cleanupErrors".to_string(), json!(self.cleanup_errors));
            data.insert(
                "cleanupErrorDetails".to_string(),
                json!(indexed_errors(&self.cleanup_errors)),
            );
            data.extend(err.payload);
            return Err(ProviderError::new(err.code, err.message, data));
        }
        if let Some(worker) = self.worker.take() {
            // workerCleanup describes the stop sample. This field only reports session ownership.
            drop(worker);
            data.insert("workerProcessHandleRetained".to_string(), json!(false));
        }
        Ok(data)
    }
}

#[derive(Default)]
struct CloseDispatch {
    attempts: usize,
    acknowledgements: usize,
}

impl CloseDispatch {
    fn record(&self, data: &mut JsonObject) {
        let complete = self.attempts == self.acknowledgements;
        data.insert("dispatchPrimitiveAttempts".into(), json!(self.attempts));
        data.insert("dispatchPrimitiveAcknowledgements".into(), json!(self.acknowledgements));
        data.insert("dispatched".into(), json!(complete.then_some(self.attempts > 0)));
        data.insert("partialDispatchPossible".into(), json!(!complete));
    }
}

impl Drop for NativeSession {
    fn drop(&mut self) {
        // Normal close reports failures and retains the session for an explicit
        // retry. Final teardown uses only these owned handles, never stored PIDs.
        for process in &self.processes {
            let _ = unsafe {
                windows::Win32::System::Threading::TerminateProcess(process.process.raw(), 1)
            };
        }
        let _ = self.job.close();
        if let Some(desktop) = self.desktop.take() {
            let _ = unsafe { CloseDesktop(desktop) };
        }
    }
}

struct WindowObservation {
    windows: Vec<JsonObject>,
    errors: Vec<JsonObject>,
    complete: bool,
    enumeration_succeeded: bool,
    truncated: bool,
}

fn allocation_error(
    mut err: ProviderError,
    id: &str,
    attempts: usize,
    acknowledgements: usize,
) -> ProviderError {
    let mut data = evidence("create", Some(id));
    data.insert("dispatchPrimitiveAttempts".to_string(), json!(attempts));
    data.insert(
        "dispatchPrimitiveAcknowledgements".to_string(),
        json!(acknowledgements),
    );
    data.insert(
        "dispatched".to_string(),
        json!(if acknowledgements == 0 {
            Some(false)
        } else {
            None
        }),
    );
    data.insert(
        "partialDispatchPossible".to_string(),
        json!(acknowledgements > 0),
    );
    data.extend(err.payload);
    err.payload = data;
    err
}

fn error_detail(err: &ProviderError) -> JsonObject {
    let mut data = err.payload.clone();
    data.insert("errorCode".to_string(), json!(err.code));
    data.insert("errorMessage".to_string(), json!(err.message));
    data
}

fn indexed_errors(errors: &[JsonObject]) -> JsonObject {
    errors
        .iter()
        .enumerate()
        .map(|(index, error)| (index.to_string(), json!(error)))
        .collect()
}

fn local_path(raw: &str, directory: bool) -> Result<PathBuf, ProviderError> {
    let path = Path::new(raw);
    if !path.is_absolute() || raw.starts_with("\\\\") {
        return Err(invalid(
            "Executable and cwd must be absolute local paths; UNC, PATH and shell lookup are not used.",
        ));
    }
    if !directory
        && !path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
    {
        return Err(invalid("Executable must name a local .exe file."));
    }
    let canonical = path
        .canonicalize()
        .map_err(|err| invalid(&format!("Local path resolution failed: {err}")))?;
    if (directory && !canonical.is_dir()) || (!directory && !canonical.is_file()) {
        return Err(invalid(
            "Executable must be a file and cwd must be a directory.",
        ));
    }
    Ok(canonical)
}

fn command_line(executable: &str, arguments: &[String]) -> String {
    // CRT quoting, including empty arguments, embedded quotes and trailing '\'.
    fn quote(value: &str) -> String {
        let mut result = String::from("\"");
        let mut slashes = 0;
        for ch in value.chars() {
            if ch == '\\' {
                slashes += 1;
                continue;
            }
            result.extend(std::iter::repeat_n(
                '\\',
                if ch == '"' { slashes * 2 + 1 } else { slashes },
            ));
            slashes = 0;
            result.push(ch);
        }
        result.extend(std::iter::repeat_n('\\', slashes * 2));
        result.push('"');
        result
    }
    std::iter::once(executable)
        .chain(arguments.iter().map(String::as_str))
        .map(quote)
        .collect::<Vec<_>>()
        .join(" ")
}

fn in_job(process: HANDLE, job: HANDLE) -> Result<bool, ProviderError> {
    let mut result = BOOL(0);
    unsafe { IsProcessInJob(process, Some(job), &mut result) }
        .map_err(|err| native_error("IsProcessInJob", err))?;
    Ok(result.as_bool())
}

fn active_processes(job: HANDLE) -> Result<u32, ProviderError> {
    let mut data = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    unsafe {
        QueryInformationJobObject(
            Some(job),
            JobObjectBasicAccountingInformation,
            (&mut data as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
            size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
            None,
        )
    }
    .map_err(|err| native_error("QueryInformationJobObject", err))?;
    Ok(data.ActiveProcesses)
}

fn creation_time(process: HANDLE) -> Result<u64, ProviderError> {
    let (mut created, mut exit, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    unsafe { GetProcessTimes(process, &mut created, &mut exit, &mut kernel, &mut user) }
        .map_err(|err| native_error("GetProcessTimes", err))?;
    Ok((created.dwHighDateTime as u64) << 32 | created.dwLowDateTime as u64)
}

fn process_image(process: HANDLE) -> Result<String, ProviderError> {
    let mut buffer = vec![0u16; 32768];
    let mut size = buffer.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut size,
        )
    }
    .map_err(|err| native_error("QueryFullProcessImageNameW", err))?;
    let path = String::from_utf16_lossy(&buffer[..size as usize]);
    Ok(Path::new(&path)
        .canonicalize()
        .map_err(|err| invalid(&format!("Process image resolution failed: {err}")))?
        .to_string_lossy()
        .into_owned())
}

fn process_alive(process: HANDLE) -> Result<bool, ProviderError> {
    match unsafe { WaitForSingleObject(process, 0) } {
        WAIT_TIMEOUT => Ok(true),
        WAIT_OBJECT_0 => Ok(false),
        _ => Err(native_error(
            "WaitForSingleObject(process)",
            windows::core::Error::from_win32(),
        )),
    }
}

fn exit_code(process: HANDLE) -> Result<u32, ProviderError> {
    let mut code = 0;
    unsafe { GetExitCodeProcess(process, &mut code) }
        .map_err(|err| native_error("GetExitCodeProcess", err))?;
    Ok(code)
}

#[cfg(test)]
mod tests;
