use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};
use windows::Win32::System::JobObjects::OpenJobObjectW;
use windows::Win32::System::StationsAndDesktops::{OpenDesktopW, SetThreadDesktop};
use windows::Win32::System::Threading::GetCurrentProcess;

use crate::providers::capture_budget::MAX_PNG_BYTES;
use crate::providers::screenshot::MinimizedStrategy;
use crate::providers::window::{BackgroundWakeOutcome, SessionObservation, TargetIdentity, VisualTarget};

use super::super::control::{
    ControlCommand, MAX_REPLY_BYTES, MAX_REQUEST_BYTES, OwnedWindow, PROTOCOL_VERSION, WORKER_FLAG,
    WireReply, WireRequest, read_packet, write_packet,
};
use super::*;

const CALL_TIMEOUT: Duration = Duration::from_secs(5);
const GRACEFUL_EXIT_MS: u32 = 250;
const MAX_FRAME_BYTES: u64 = 64 * 1024 * 1024;
// WinNT.h JOB_OBJECT_QUERY; not emitted by windows 0.61.3 metadata.
const JOB_OBJECT_QUERY: u32 = 0x0004;

#[derive(Clone, Copy)]
struct OwnedDesktopContext<'a> {
    desktop: HDESK,
    expected_name: &'a str,
}

impl OwnedDesktopContext<'_> {
    fn check(self, checks: &mut JsonObject, stage: &str) -> Result<(), ProviderError> {
        let result = verify_owned_capture_desktop(
            self.expected_name,
            thread_desktop_name(unsafe { GetCurrentThreadId() }),
            object_name(HANDLE(self.desktop.0)),
            desktop_is_input(self.desktop),
        );
        let data = match &result {
            Ok(data) => data,
            Err(error) => &error.payload,
        };
        checks.insert(stage.to_string(), json!(data));
        result.map(|_| ())
    }
}

fn verify_owned_capture_desktop(
    expected: &str,
    thread_name: Result<String, ProviderError>,
    owned_name: Result<String, ProviderError>,
    input: Result<bool, ProviderError>,
) -> Result<JsonObject, ProviderError> {
    let mut data = json!({
        "expectedDesktopName": expected,
        "threadDesktopName": thread_name.as_ref().ok(),
        "ownedDesktopName": owned_name.as_ref().ok(),
        "desktopIsInput": input.as_ref().ok(),
        "queryErrors": {
            "threadDesktopName": thread_name.as_ref().err().map(error_detail),
            "ownedDesktopName": owned_name.as_ref().err().map(error_detail),
            "desktopIsInput": input.as_ref().err().map(error_detail),
        },
    }).as_object().cloned().unwrap_or_default();
    let checked = (|| {
        let thread_name = thread_name?;
        let owned_name = owned_name?;
        let input = input?;
        if thread_name != expected || owned_name != expected || input {
            return Err(ProviderError::new(
                "verification_failed",
                "Owned wake capture requires the worker thread and retained handle to name the expected non-input desktop.",
                JsonObject::new(),
            ));
        }
        Ok(())
    })();
    data.insert("checkPassed".to_string(), json!(checked.is_ok()));
    match checked {
        Ok(()) => Ok(data),
        Err(mut error) => {
            data.insert("failure".to_string(), json!(error_detail(&error)));
            error.payload.extend(data);
            Err(error)
        }
    }
}

/// This admits a capture route on a separately checked owned non-input desktop.
/// Unavailable worker samples do not establish user-session preservation.
fn owned_wake_boundary_confirmed(wake: &BackgroundWakeOutcome) -> bool {
    wake.restored_at_background_boundary()
        && wake.foreground_preserved != Some(false)
        && wake.cursor_preserved != Some(false)
}

fn require_owned_wake_boundary(wake: &BackgroundWakeOutcome) -> Result<(), ProviderError> {
    if owned_wake_boundary_confirmed(wake) {
        return Ok(());
    }
    Err(ProviderError::new(
        "provider_unavailable",
        "Owned wake could not confirm target identity or restored placement, or observed a foreground or cursor change. Capture was not attempted.",
        json!({"backgroundSafe":false, "degradedReason":"minimized_wake_failed"})
            .as_object().cloned().unwrap_or_default(),
    ))
}

struct IoCommand {
    request: WireRequest,
    reply: mpsc::SyncSender<Result<WireReply, String>>,
}

#[derive(Default)]
struct StderrObservation {
    bytes: u64,
    preview: Vec<u8>,
    read_error: Option<String>,
}

#[derive(Default)]
struct WorkerThread {
    handle: Option<thread::JoinHandle<()>>,
    panicked: Option<bool>,
}

impl WorkerThread {
    // A later close can finish releasing resources without losing a prior join failure.
    fn join_until(&mut self, deadline: Instant) -> bool {
        while self.handle.as_ref().is_some_and(|handle| !handle.is_finished())
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(10));
        }
        let Some(handle) = self.handle.take_if(|handle| handle.is_finished()) else {
            return false;
        };
        let panicked = handle.join().is_err();
        self.panicked = Some(panicked);
        panicked
    }
}

#[derive(Default)]
struct WorkerTermination {
    acknowledged: bool,
}

impl WorkerTermination {
    fn begin_attempt(&self, data: &mut JsonObject) {
        data.insert("workerTerminationPreviouslyAcknowledged".into(), json!(self.acknowledged));
        data.insert("workerTerminationAttempted".into(), json!(false));
        data.insert("workerTerminationAcknowledged".into(), json!(false));
    }

    fn request(
        &mut self,
        data: &mut JsonObject,
        dispatch: &mut CloseDispatch,
        kill: impl FnOnce() -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        if self.acknowledged {
            return Ok(());
        }
        dispatch.attempts += 1;
        data.insert("workerTerminationAttempted".into(), json!(true));
        let result = kill();
        self.acknowledged = result.is_ok();
        dispatch.acknowledgements += usize::from(self.acknowledged);
        data.insert("workerTerminationAcknowledged".into(), json!(self.acknowledged));
        result
    }
}

pub(super) struct ControlWorker {
    child: Child,
    termination: WorkerTermination,
    sender: Option<mpsc::SyncSender<IoCommand>>,
    io_thread: WorkerThread,
    stderr_thread: WorkerThread,
    stderr: Arc<Mutex<StderrObservation>>,
    ready: bool,
    failed: bool,
    shutdown: Arc<AtomicBool>,
}

impl ControlWorker {
    pub(super) fn start(
        executable: &Path,
        desktop: &str,
        job_name: &str,
        job: HANDLE,
        expires: Instant,
        shutdown: &Arc<AtomicBool>,
    ) -> Result<(Self, Result<JsonObject, ProviderError>), ProviderError> {
        let mut data = evidence("startWorker", None);
        data.insert("workerExecutable".to_string(), json!(executable));
        data.insert("workerProcessCreationAttempted".to_string(), json!(true));
        data.insert("dispatchPrimitiveAttempts".to_string(), json!(1));
        data.insert("workerStartupPrimitiveAttempts".to_string(), json!(1));
        data.insert("workerStartupPrimitiveAcknowledgements".to_string(), json!(0));
        // This exact worker reads a parent packet before it initializes any
        // automation. Arbitrary application launches remain suspended.
        let child = Command::new(executable)
            .args([WORKER_FLAG, desktop, job_name])
            .creation_flags(CREATE_NO_WINDOW.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| {
                ProviderError::new(
                    "provider_unavailable",
                    format!("Owned worker process creation failed: {err}"),
                    data.clone(),
                )
            })?;
        let mut worker = Self {
            child,
            termination: WorkerTermination::default(),
            sender: None,
            io_thread: WorkerThread::default(),
            stderr_thread: WorkerThread::default(),
            stderr: Arc::new(Mutex::new(StderrObservation::default())),
            ready: false,
            failed: false,
            shutdown: Arc::clone(shutdown),
        };
        data.insert("workerProcessCreationSucceeded".to_string(), json!(true));
        data.insert("workerProcessId".to_string(), json!(worker.child.id()));
        data.insert("dispatched".to_string(), json!(true));
        data.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(1));
        data.insert(
            "workerStartupPrimitiveAcknowledgements".to_string(),
            json!(1),
        );
        let started = (|| -> Result<JsonObject, ProviderError> {
            data.insert("dispatchPrimitiveAttempts".to_string(), json!(2));
            data.insert("workerStartupPrimitiveAttempts".to_string(), json!(2));
            unsafe { AssignProcessToJobObject(job, worker.handle()) }
                .map_err(|err| native_error("AssignProcessToJobObject(worker)", err))?;
            data.insert("dispatchPrimitiveAcknowledgements".to_string(), json!(2));
            data.insert(
                "workerStartupPrimitiveAcknowledgements".to_string(),
                json!(2),
            );
            let admitted = in_job(worker.handle(), job)?;
            data.insert("workerJobAdmissionVerified".to_string(), json!(admitted));
            if !admitted {
                return Err(ProviderError::new(
                    "verification_failed",
                    "Owned worker was not admitted to this job.",
                    JsonObject::new(),
                ));
            }
            if shutdown.load(Ordering::Acquire) || Instant::now() >= expires {
                return Err(ProviderError::new(
                    "observation_cancelled",
                    "Worker initialization was cancelled before automation.",
                    JsonObject::new(),
                ));
            }
            worker.start_io()?;
            let id = crate::trace_id();
            let reply = worker.exchange(
                WireRequest {
                    protocol_version: PROTOCOL_VERSION,
                    request_id: id.clone(),
                    remaining_ttl_ms: remaining_ms(expires),
                    window: None,
                    command: ControlCommand::Initialize,
                },
                expires,
            )?;
            finish_initialization(&mut data, reply, desktop, worker.child.id())?;
            worker.ready = true;
            data.extend(worker.summary());
            Ok(data.clone())
        })();
        let result = match started {
            Ok(data) => Ok(data),
            Err(err) => {
                worker.failed = true;
                // The parent already observed process creation and any job assignment.
                // An unavailable initialization reply only leaves the exchange unknown.
                for (key, value) in err.payload {
                    data.entry(key).or_insert(value);
                }
                data.entry("workerRequestSubmitted".to_string()).or_insert(json!(false));
                data.entry("workerRequestCompleted".to_string()).or_insert(json!(false));
                data.entry("workerInitializationVerified".to_string()).or_insert(Value::Null);
                data.insert("backgroundSafe".into(), json!(false));
                data.insert("partialDispatchPossible".to_string(), json!(true));
                worker.stop_after_failure(&mut data);
                data.extend(worker.summary());
                Err(ProviderError::new(err.code, err.message, data))
            }
        };
        // Even failed admission retains the exact child handle for cleanup.
        Ok((worker, result))
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.child.as_raw_handle())
    }

    pub(super) fn is_ready(&self) -> bool {
        self.ready && !self.failed && process_alive(self.handle()).ok() == Some(true)
    }

    fn start_io(&mut self) -> Result<(), ProviderError> {
        let mut stdin = self
            .child
            .stdin
            .take()
            .ok_or_else(|| ProviderError::unavailable("Worker stdin is unavailable."))?;
        let mut stdout = self
            .child
            .stdout
            .take()
            .ok_or_else(|| ProviderError::unavailable("Worker stdout is unavailable."))?;
        let mut stderr = self
            .child
            .stderr
            .take()
            .ok_or_else(|| ProviderError::unavailable("Worker stderr is unavailable."))?;
        let stderr_state = Arc::clone(&self.stderr);
        self.stderr_thread.handle = Some(
            thread::Builder::new()
                .name("wcm-owned-worker-stderr".to_string())
                .stack_size(256 * 1024)
                .spawn(move || {
                    let mut chunk = [0u8; 512];
                    loop {
                        match stderr.read(&mut chunk) {
                            Ok(0) => break,
                            Ok(size) => {
                                if let Ok(mut state) = stderr_state.lock() {
                                    state.bytes = state.bytes.saturating_add(size as u64);
                                    let capacity = 4096usize.saturating_sub(state.preview.len());
                                    if capacity > 0 {
                                        state
                                            .preview
                                            .extend_from_slice(&chunk[..size.min(capacity)]);
                                    }
                                }
                            }
                            Err(err) => {
                                if let Ok(mut state) = stderr_state.lock() {
                                    state.read_error = Some(err.to_string());
                                }
                                break;
                            }
                        }
                    }
                })
                .map_err(|err| {
                    ProviderError::unavailable(format!("Worker stderr reader start failed: {err}"))
                })?,
        );
        let (sender, receive) = mpsc::sync_channel::<IoCommand>(1);
        self.io_thread.handle = Some(
            thread::Builder::new()
                .name("wcm-owned-worker-io".to_string())
                .stack_size(1024 * 1024)
                .spawn(move || {
                    while let Ok(command) = receive.recv() {
                        let result = write_packet(&mut stdin, &command.request, MAX_REQUEST_BYTES)
                            .and_then(|_| read_packet::<WireReply>(&mut stdout, MAX_REPLY_BYTES))
                            .and_then(|reply| {
                                reply.ok_or_else(|| {
                                    std::io::Error::other(
                                        "Worker closed its output before replying.",
                                    )
                                })
                            })
                            .map_err(|err| err.to_string());
                        let failed = result.is_err();
                        let _ = command.reply.send(result);
                        if failed {
                            break;
                        }
                    }
                    // Closing these private pipes releases a worker waiting for EOF.
                })
                .map_err(|err| {
                    ProviderError::unavailable(format!("Worker I/O thread start failed: {err}"))
                })?,
        );
        self.sender = Some(sender);
        Ok(())
    }

    fn exchange(&self, request: WireRequest, expires: Instant) -> Result<WireReply, ProviderError> {
        let id = request.request_id.clone();
        let (reply, receive) = mpsc::sync_channel(1);
        self.sender
            .as_ref()
            .ok_or_else(|| ProviderError::unavailable("Worker transport is unavailable."))?
            .try_send(IoCommand { request, reply })
            .map_err(|err| {
                ProviderError::unavailable(format!("Worker request was not queued: {err}"))
            })?;
        let wait = expires
            .saturating_duration_since(Instant::now())
            .min(CALL_TIMEOUT);
        let deadline = Instant::now() + wait;
        let received = loop {
            let stopping = self.shutdown.load(Ordering::Acquire);
            let expired = Instant::now() >= expires;
            if stopping || expired {
                let mut error = unknown_worker_completion(
                    "observation_cancelled",
                    "Worker completion was cancelled by Runtime shutdown or TTL; native dispatch is unknown.",
                );
                error.payload.insert("runtimeStopping".into(), json!(stopping));
                error.payload.insert("sessionExpired".into(), json!(expired));
                return Err(error);
            }
            let wait = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(25));
            match receive.recv_timeout(wait) {
                Ok(response) => break Ok(response),
                Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
                Err(err) => break Err(err),
            }
        };
        let response = received.map_err(|err| unknown_worker_completion(
            if matches!(err, mpsc::RecvTimeoutError::Timeout) { "timeout" } else { "provider_unavailable" },
            format!("Worker completion is unknown: {err}"),
        ))?.map_err(|err| unknown_worker_completion("provider_unavailable", format!("Worker transport failed: {err}")))?;
        if response.protocol_version != PROTOCOL_VERSION || response.request_id != id {
            return Err(unknown_worker_completion("verification_failed", "Worker reply identity or protocol version did not match."));
        }
        Ok(response)
    }

    pub(super) fn execute(
        &mut self,
        command: ControlCommand,
        target: OwnedWindow,
        id: &str,
        expires: Instant,
    ) -> Result<JsonObject, ProviderError> {
        let capture_strategy = match &command {
            ControlCommand::Capture { minimized_strategy, .. } => Some(*minimized_strategy),
            _ => None,
        };
        if !self.is_ready() {
            let mut error = ProviderError::new(
                "observation_cancelled",
                "Worker is not ready; interaction is not replayed.",
                self.summary(),
            );
            if let Some(strategy) = capture_strategy {
                attach_failed_worker_capture(&mut error, strategy);
            }
            return Err(error);
        }
        let capturing = capture_strategy.is_some();
        let result = self.exchange(
            WireRequest {
                protocol_version: PROTOCOL_VERSION,
                request_id: id.to_string(),
                remaining_ttl_ms: remaining_ms(expires),
                window: Some(target),
                command,
            },
            expires,
        );
        match result {
            Ok(reply) => finish_worker_reply(self.summary(), reply, capturing),
            Err(mut err) => {
                if let Some(strategy) = capture_strategy {
                    attach_failed_worker_capture(&mut err, strategy);
                }
                self.failed = true;
                self.ready = false;
                self.stop_after_failure(&mut err.payload);
                err.payload.extend(self.summary());
                err.payload.insert("workerFailed".to_string(), json!(true));
                Err(err)
            }
        }
    }

    pub(super) fn summary(&self) -> JsonObject {
        let alive = process_alive(self.handle());
        let mut data = json!({
            "workerReady": self.ready && !self.failed && alive.as_ref().ok() == Some(&true),
            "workerProcessId": self.child.id(), "workerProcessAlive": alive.as_ref().ok(),
            "workerFailed": self.failed, "workerProcessHandleRetained": true,
            "workerTransport": "private-length-prefixed-stdio",
            "workerCallTimeoutMs": 5000, "workerMaxReplyBytes": MAX_REPLY_BYTES,
            "isolatedSystemInputImplemented": false, "isolatedMessageInputImplemented": false
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        if let Err(err) = alive {
            data.insert(
                "workerProcessQueryFailure".to_string(),
                json!(error_detail(&err)),
            );
        }
        match self.stderr.lock() {
            Ok(stderr) => {
                data.insert("workerStderrBytesObserved".to_string(), json!(stderr.bytes));
                data.insert(
                    "workerStderrPreview".to_string(),
                    json!(String::from_utf8_lossy(&stderr.preview)),
                );
                data.insert(
                    "workerStderrPreviewTruncated".to_string(),
                    json!(stderr.bytes > stderr.preview.len() as u64),
                );
                data.insert(
                    "workerStderrReadError".to_string(),
                    json!(stderr.read_error),
                );
            }
            Err(_) => {
                data.insert("workerStderrObservationFailed".to_string(), json!(true));
            }
        }
        data
    }

    fn disconnect(&mut self) {
        self.ready = false;
        self.sender.take();
        self.child.stdin.take();
    }

    pub(super) fn before_job_cleanup(&mut self) -> (JsonObject, Option<Instant>) {
        // Closing the request channel lets the worker see EOF. Never join the
        // I/O threads here: another process in the job may hold a pipe open.
        let allow_grace = self.ready && !self.termination.acknowledged;
        self.disconnect();
        let mut sample = JsonObject::new();
        let timeout = if allow_grace { GRACEFUL_EXIT_MS } else { 0 };
        let deadline = Instant::now() + Duration::from_millis(u64::from(timeout));
        let observed = match unsafe { WaitForSingleObject(self.handle(), timeout) } {
            WAIT_OBJECT_0 => Some(true),
            WAIT_TIMEOUT => Some(false),
            _ => {
                sample.insert("workerPreCleanupWaitFailure".into(), json!(windows::core::Error::from_win32().to_string()));
                None
            }
        };
        sample.insert("workerExitObservedBeforeJobCleanup".into(), json!(observed));
        let settle = (allow_grace && observed == Some(true)).then_some(deadline);
        (sample, settle)
    }

    fn stop_after_failure(&mut self, data: &mut JsonObject) {
        let cleanup = self.stop_inner(true, JsonObject::new(), &mut CloseDispatch::default()).unwrap_or_else(|err| {
            data.insert("workerCleanupFailure".into(), json!(error_detail(&err)));
            err.payload
        });
        data.insert("workerCleanup".into(), Value::Object(cleanup));
    }

    fn record_thread_cleanup(&self, data: &mut JsonObject) {
        let request_released = self.io_thread.handle.is_none();
        let stderr_released = self.stderr_thread.handle.is_none();
        data.insert("workerRequestThreadReleased".into(), json!(request_released));
        data.insert("workerStderrThreadReleased".into(), json!(stderr_released));
        data.insert("workerRequestThreadPanicked".into(), json!(self.io_thread.panicked));
        data.insert("workerStderrThreadPanicked".into(), json!(self.stderr_thread.panicked));
        data.insert("workerIoReleased".into(), json!(request_released && stderr_released));
    }

    pub(super) fn stop(
        &mut self,
        before_job: Option<JsonObject>,
        dispatch: &mut CloseDispatch,
    ) -> Result<JsonObject, ProviderError> {
        self.stop_inner(before_job.is_some(), before_job.unwrap_or_default(), dispatch)
    }

    fn stop_inner(
        &mut self,
        skip_grace: bool,
        mut data: JsonObject,
        dispatch: &mut CloseDispatch,
    ) -> Result<JsonObject, ProviderError> {
        self.disconnect();
        data.extend(self.summary());
        self.termination.begin_attempt(&mut data);
        data.insert("workerStopAttempted".to_string(), json!(true));
        data.insert("workerExitObserved".into(), json!(false));
        self.record_thread_cleanup(&mut data);
        let graceful_deadline = Instant::now()
            + if skip_grace || self.termination.acknowledged {
                Duration::ZERO
            } else {
                Duration::from_millis(u64::from(GRACEFUL_EXIT_MS))
            };
        let query_error = |err| ProviderError::new(
            "provider_unavailable", format!("Worker exit query failed: {err}"), data.clone(),
        );
        let mut status = self.child.try_wait().map_err(query_error)?;
        while status.is_none() && Instant::now() < graceful_deadline {
            thread::sleep(Duration::from_millis(10));
            status = self.child.try_wait().map_err(query_error)?;
        }
        // Child::kill uses the retained process handle, not a reopened PID.
        if status.is_none()
            && let Err(err) = self.termination.request(&mut data, dispatch, || self.child.kill())
        {
            data.insert("workerTerminationFailure".into(), json!(err.to_string()));
            // Exit can race termination. Keep its failure and read back the outcome.
            status = self.child.try_wait().map_err(|query| {
                ProviderError::new(
                    "provider_unavailable",
                    format!("Worker exit readback after termination failure failed: {query}"),
                    data.clone(),
                )
            })?;
            if status.is_none() {
                return Err(ProviderError::new(
                    "provider_unavailable",
                    format!("Owned worker termination failed: {err}"),
                    data,
                ));
            }
        }
        let deadline = Instant::now() + CLEANUP_TIMEOUT;
        while status.is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
            status = self.child.try_wait().map_err(|err| {
                ProviderError::new(
                    "provider_unavailable",
                    format!("Worker exit query failed: {err}"),
                    data.clone(),
                )
            })?;
        }
        data.insert("workerExitObserved".to_string(), json!(status.is_some()));
        data.insert(
            "workerExitCode".to_string(),
            json!(status.and_then(|status| status.code())),
        );
        let request_panicked = self.io_thread.join_until(deadline);
        let stderr_panicked = self.stderr_thread.join_until(deadline);
        self.failed |= request_panicked || stderr_panicked;
        data.extend(self.summary());
        self.record_thread_cleanup(&mut data);
        if status.is_none() || self.io_thread.handle.is_some() || self.stderr_thread.handle.is_some() {
            return Err(ProviderError::new(
                "timeout",
                "Worker cleanup is not yet independently observed.",
                data,
            ));
        }
        if request_panicked || stderr_panicked {
            return Err(ProviderError::new(
                "provider_unavailable",
                "A worker I/O thread panicked during cleanup.",
                data,
            ));
        }
        Ok(data)
    }
}

impl Drop for ControlWorker {
    fn drop(&mut self) {
        // A completed stop already observed the exit and joined both readers.
        if self.io_thread.handle.is_some()
            || self.stderr_thread.handle.is_some()
            || !matches!(self.child.try_wait(), Ok(Some(_)))
        {
            let _ = self.stop(None, &mut CloseDispatch::default());
        }
    }
}

fn finish_initialization(
    data: &mut JsonObject, reply: WireReply, desktop: &str, process_id: u32,
) -> Result<(), ProviderError> {
    // The exchange checked the request ID and protocol. Admission is a separate check.
    data.insert("workerRequestSubmitted".into(), json!(true));
    data.insert("workerRequestCompleted".into(), json!(true));
    data.insert("workerInitializationVerified".into(), json!(false));
    if let Some(error) = reply.error {
        let mut diagnostics = reply.data;
        diagnostics.retain(|key, _| matches!(key.as_str(), "api" | "hresult" | "nativeError"));
        return Err(ProviderError::new(error.code, error.message, diagnostics));
    }
    for (key, expected) in [
        ("workerReady", json!(true)),
        ("workerDesktopName", json!(desktop)),
        ("workerDesktopVerified", json!(true)),
        ("workerProcessJobVerified", json!(true)),
        ("workerProcessId", json!(process_id)),
        ("workerVersion", json!(crate::SERVER_VERSION)),
    ] {
        if reply.data.get(key) != Some(&expected) {
            data.insert("workerInitializationMismatch".into(), json!(key));
            return Err(ProviderError::new(
                "verification_failed",
                format!("Worker initialization readback did not match: {key}."),
                JsonObject::new(),
            ));
        }
    }
    data.insert("workerInitializationVerified".into(), json!(true));
    for (key, value) in reply.data {
        data.entry(key).or_insert(value);
    }
    Ok(())
}

// Queue admission alone cannot establish native progress or worker session safety.
fn unknown_worker_completion(code: &str, message: impl Into<String>) -> ProviderError {
    ProviderError::new(code, message, json!({
        "workerRequestSubmitted":true, "workerRequestCompleted":false, "workerNativeRoute":null,
        "dispatched":null, "partialDispatchPossible":true, "dispatchPrimitiveAttempts":null,
        "dispatchPrimitiveAcknowledgements":null, "visualChangeObserved":null, "verified":false,
        "workerForegroundPreserved":null, "workerCursorPreserved":null,
        "workerBackgroundSafe":null, "backgroundSafe":false,
    }).as_object().cloned().unwrap_or_default())
}

fn finish_worker_reply(
    mut data: JsonObject, reply: WireReply, capturing: bool,
) -> Result<JsonObject, ProviderError> {
    data.insert("route".to_string(), json!("win32-owned-desktop-worker"));
    data.insert("workerRequestSubmitted".to_string(), json!(true));
    data.insert("workerRequestCompleted".to_string(), json!(true));
    if capturing {
        // The exchange validated a matching reply, not the expected application result.
        data.insert("workerCaptureObservationStage".to_string(), json!("reply_received"));
    }
    data.insert("workerResult".to_string(), json!(reply.data));
    copy_worker_search(&reply.data, &mut data);
    crate::providers::screenshot::copy_native_capture_evidence(&reply.data, &mut data);
    crate::providers::action_evidence::copy_dispatch_and_readback(&reply.data, &mut data);
    for key in [
        "backgroundSafe", "visualChangeObserved",
        "observationCompleted", "observationStatus", "baselineReset",
        "baselineResetReason", "previousCaptureRoute", "baselineUnchanged", "discardedReason",
        "preDispatchWindowIdentityVerified", "postDispatchWindowIdentityVerified",
        "postDispatchWindowIdentityFailure",
        "windowMinimizedBefore", "windowMinimizedAfter", "windowStateChanged", "minimizedStrategy",
        "minimizedWakeAttempted", "minimizedWakeApplied", "wokeFromMinimized",
        "zOrderLowered", "wakeZOrderAtBottom", "wakeZOrderAboveShell", "wakeZOrderBoundary",
        "wakeZOrderObservationScope", "wakeSettledZOrder", "wakeSettledMinimized",
        "wakeForegroundPreserved", "wakeCursorPreserved", "wakeError",
        "wakeTargetIdentityScope", "wakeTargetIdentityPhase", "wakeTargetIdentityMatched",
        "postWakeWindowIdentityVerified", "wakeCapturePolicy", "wakeCaptureAdmitted",
        "ownedWakeDesktopChecks",
    ] {
        if let Some(value) = reply.data.get(key) {
            data.insert(key.to_string(), value.clone());
        }
    }
    for (source, worker_key) in [
        ("backgroundSafe", "workerBackgroundSafe"),
        ("sessionObservationReason", "workerSessionObservationReason"),
        ("foregroundPreserved", "workerForegroundPreserved"),
        ("cursorPreserved", "workerCursorPreserved"),
    ] {
        if let Some(value) = reply.data.get(source) {
            data.insert(worker_key.to_string(), value.clone());
        }
    }
    if let Some(route) = reply.data.get("route") {
        data.insert("workerNativeRoute".to_string(), route.clone());
        if capturing {
            data.insert("captureRoute".to_string(), route.clone());
        }
    }
    data.insert("verified".to_string(), json!(false));
    match reply.error {
        Some(err) => Err(ProviderError::new(err.code, err.message, data)),
        None => Ok(data),
    }
}

pub(super) fn attach_failed_worker_capture(error: &mut ProviderError, strategy: MinimizedStrategy) {
    let submission = error.payload.get("workerRequestSubmitted").map(Value::as_bool);
    let not_submitted = matches!(submission, None | Some(Some(false)));
    if not_submitted {
        // Missing submission is emitted before queueing on this exchange path.
        // Preserve any diagnostics already attached by the failing operation.
        let mut not_attempted = JsonObject::new();
        crate::providers::screenshot::mark_capture_not_attempted(&mut not_attempted);
        for (key, value) in not_attempted {
            error.payload.entry(key).or_insert(value);
        }
        error.payload.entry("workerRequestSubmitted".to_string()).or_insert(json!(false));
        error.payload.entry("degradedReason".to_string()).or_insert(json!("worker_capture_not_submitted"));
        error.payload.insert("workerCaptureObservationStage".to_string(), json!("not_submitted"));
        for key in ["minimizedWakeAttempted", "minimizedWakeApplied", "wokeFromMinimized"] {
            error.payload.entry(key.to_string()).or_insert(json!(false));
        }
    } else {
        for key in [
            "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
            "captureOutputDelivered", "printWindowFallbackAttempted",
            "captureFrameDimensions", "captureFrameByteCount", "captureFrameByteBudget",
            "captureRoute", "windowMinimizedBefore", "windowMinimizedAfter", "windowStateChanged",
            "minimizedWakeAttempted", "minimizedWakeApplied", "wokeFromMinimized",
            "zOrderLowered", "wakeZOrderAtBottom", "wakeZOrderAboveShell", "wakeForegroundPreserved", "wakeCursorPreserved",
            "wakeTargetIdentityScope", "wakeTargetIdentityPhase", "wakeTargetIdentityMatched",
            "postWakeWindowIdentityVerified", "wakeCaptureAdmitted", "ownedWakeDesktopChecks",
        ] {
            error.payload.entry(key.to_string()).or_insert(Value::Null);
        }
        error.payload.entry("captureReliable".to_string()).or_insert(json!(false));
        error.payload.entry("backgroundSafe".to_string()).or_insert(json!(false));
        error.payload.entry("workerBackgroundSafe".to_string()).or_insert(Value::Null);
        error.payload.entry("degradedReason".to_string()).or_insert(json!("worker_capture_completion_unknown"));
        error.payload.insert("workerCaptureObservationStage".to_string(), json!(
            if submission == Some(Some(true)) {
                "reply_unavailable"
            } else {
                "request_submission_unknown"
            }
        ));
    }
    error.payload.entry("workerRequestCompleted".to_string()).or_insert(json!(false));
    error.payload.entry("minimizedStrategy".to_string()).or_insert(json!(strategy.as_str()));
    error.payload.entry("wakeCapturePolicy".to_string()).or_insert(Value::Null);
    error.payload.entry("wakeCaptureAdmitted".to_string()).or_insert(Value::Null);
    error.payload.entry("ownedWakeDesktopChecks".to_string()).or_insert(Value::Null);
    error.payload.entry("observationCompleted".to_string()).or_insert(json!(false));
    error.payload.entry("observationStatus".to_string()).or_insert(json!("unavailable"));
    error.payload.entry("intrusiveFallbackRequired".to_string()).or_insert(json!(false));
    error.payload.insert("verified".to_string(), json!(false));
}

fn remaining_ms(expires: Instant) -> u64 {
    expires
        .saturating_duration_since(Instant::now())
        .as_millis()
        .min(600_000) as u64
}

pub(super) fn serve(desktop_name: &str, job_name: &str) -> Result<(), ProviderError> {
    if !desktop_name.starts_with("wcm-isolated-")
        || !job_name.starts_with("wcm-owned-job-")
        || [desktop_name, job_name].iter().any(|name| {
            name.len() > 128
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    {
        return Err(ProviderError::unavailable(
            "Owned worker requires bounded owned desktop/job names.",
        ));
    }
    // Wait for the parent to assign and verify the job before any automation.
    let initial: WireRequest = read_packet(&mut std::io::stdin().lock(), MAX_REQUEST_BYTES)
        .map_err(|err| {
            ProviderError::unavailable(format!("Worker initialization packet failed: {err}"))
        })?
        .ok_or_else(|| {
            ProviderError::unavailable("Worker initialization packet was not supplied.")
        })?;
    if initial.protocol_version != PROTOCOL_VERSION
        || initial.request_id.is_empty()
        || initial.request_id.len() > 128
        || !matches!(initial.command, ControlCommand::Initialize)
        || initial.window.is_some()
        || initial.remaining_ttl_ms == 0
        || initial.remaining_ttl_ms > 600_000
    {
        return Err(ProviderError::unavailable(
            "Worker initialization contract is invalid.",
        ));
    }
    let _ = crate::providers::dpi::ensure_per_monitor_v2_dpi_awareness();
    let name = wide(desktop_name);
    let access = DESKTOP_CREATEWINDOW.0
        | DESKTOP_ENUMERATE.0
        | DESKTOP_READOBJECTS.0
        | DESKTOP_WRITEOBJECTS.0;
    let desktop = unsafe {
        OpenDesktopW(
            PCWSTR(name.as_ptr()),
            DESKTOP_CONTROL_FLAGS(0),
            false,
            access,
        )
    }
    .map_err(|err| native_error("OpenDesktopW(worker)", err))?;
    let raw = desktop.0 as isize;
    let expected_desktop = desktop_name.to_string();
    let expected_job = job_name.to_string();
    let worker = thread::Builder::new()
        .name("wcm-owned-native-control".to_string())
        .stack_size(1024 * 1024)
        .spawn(move || {
            let result = run_native_worker(
                HDESK(raw as *mut _),
                &expected_desktop,
                &expected_job,
                initial,
            );
            crate::providers::wgc::release_device_on_shutdown();
            result
        });
    let result = match worker {
        Ok(worker) => worker.join().unwrap_or_else(|_| {
            Err(ProviderError::unavailable(
                "Owned native worker thread stopped unexpectedly.",
            ))
        }),
        Err(err) => Err(ProviderError::unavailable(format!(
            "Owned native worker thread start failed: {err}"
        ))),
    };
    // The associated thread has ended before releasing the process's own HDESK.
    let close =
        unsafe { CloseDesktop(desktop) }.map_err(|err| native_error("CloseDesktop(worker)", err));
    match result {
        Err(mut err) => {
            if let Err(close) = close {
                err.payload.insert(
                    "workerDesktopCloseFailure".to_string(),
                    json!(error_detail(&close)),
                );
            }
            Err(err)
        }
        Ok(()) => close,
    }
}

fn run_native_worker(
    desktop: HDESK,
    expected_desktop: &str,
    expected_job: &str,
    initial: WireRequest,
) -> Result<(), ProviderError> {
    let mut stdout = std::io::stdout().lock();
    let admitted = (|| {
        unsafe { SetThreadDesktop(desktop) }
            .map_err(|err| native_error("SetThreadDesktop(worker)", err))?;
        let name = thread_desktop_name(unsafe { GetCurrentThreadId() })?;
        if name != expected_desktop || desktop_is_input(desktop)? {
            return Err(ProviderError::unavailable(
                "Worker desktop is not its expected non-input desktop.",
            ));
        }
        let job_name = wide(expected_job);
        let job = KernelHandle(Some(
            unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, false, PCWSTR(job_name.as_ptr())) }
                .map_err(|err| native_error("OpenJobObjectW(worker-query)", err))?,
        ));
        if !in_job(unsafe { GetCurrentProcess() }, job.raw())? {
            return Err(ProviderError::unavailable(
                "Worker process is not in the expected owned job.",
            ));
        }
        Ok(job)
    })();
    let initialized = admitted
        .as_ref()
        .map(|_| {
            json!({
        "workerReady":true, "workerDesktopName": expected_desktop, "workerDesktopVerified":true,
        "workerProcessJobVerified":true, "workerProcessId":std::process::id(),
        "workerThreadId": unsafe { GetCurrentThreadId() }, "workerVersion":crate::SERVER_VERSION,
        "workerThreadDesktopAssignmentAttempted":true, "desktopSwitchAttempted":false,
        "systemInputDispatched":false, "verified":false
    }).as_object().cloned().unwrap_or_default()
        })
        .map_err(Clone::clone);
    let initial_id = initial.request_id.clone();
    write_packet(
        &mut stdout,
        &WireReply::from_result(initial_id, initialized),
        MAX_REPLY_BYTES,
    )
    .map_err(|err| {
        ProviderError::unavailable(format!("Worker initialization reply failed: {err}"))
    })?;
    let job = admitted?;
    let owned_desktop = OwnedDesktopContext { desktop, expected_name: expected_desktop };
    let mut lease = Instant::now() + Duration::from_millis(initial.remaining_ttl_ms);
    let mut previous_frames = VecDeque::new();
    let mut stdin = std::io::stdin().lock();
    while let Some(request) = read_packet::<WireRequest>(&mut stdin, MAX_REQUEST_BYTES)
        .map_err(|err| ProviderError::unavailable(format!("Worker request read failed: {err}")))?
    {
        let id = request.request_id.clone();
        let capturing = matches!(&request.command, ControlCommand::Capture { .. });
        let mut post_identity = None;
        let mut result = (|| {
            if request.protocol_version != PROTOCOL_VERSION
                || id.is_empty()
                || id.len() > 128
                || request.remaining_ttl_ms == 0
                || request.remaining_ttl_ms > 600_000
            {
                return Err(invalid(
                    "Worker request identity, protocol or lease is invalid.",
                ));
            }
            lease = lease.min(Instant::now() + Duration::from_millis(request.remaining_ttl_ms));
            if Instant::now() >= lease {
                return Err(ProviderError::new(
                    "observation_cancelled",
                    "Worker lease expired before native dispatch.",
                    JsonObject::new(),
                ));
            }
            let target = request
                .window
                .as_ref()
                .ok_or_else(|| invalid("Native worker requires an owned window identity."))?;
            let hwnd = verify_window(target, job.raw()).map_err(|mut error| {
                error.payload.insert(
                    "preDispatchWindowIdentityVerified".to_string(),
                    json!(false),
                );
                error
            })?;
            let (action, args) = match &request.command {
                ControlCommand::Capture { .. } => {
                    ("capture", serde_json::to_value(&request.command))
                }
                ControlCommand::Find { .. } => ("find", serde_json::to_value(&request.command)),
                ControlCommand::Interact { .. } => {
                    ("interact", serde_json::to_value(&request.command))
                }
                ControlCommand::Initialize => {
                    return Err(invalid("Worker initialization cannot be replayed."));
                }
            };
            let args = args.map_err(|err| invalid(&err.to_string()))?;
            let command = ControlCommand::parse(
                action,
                args.as_object()
                    .ok_or_else(|| invalid("Worker command must be an object."))?,
            )?;
            let result = execute_native(command, target, hwnd, job.raw(), lease, owned_desktop);
            post_identity = Some(verify_window(target, job.raw()).and_then(|current| same_window(hwnd, current)));
            result
        })();
        result = complete_native_operation(
            request.window.as_ref(),
            capturing,
            &mut previous_frames,
            result,
            post_identity,
        );
        let mut reply = WireReply::from_result(id, result);
        reply.data.remove("workerReady");
        if reply.data.get("route") == Some(&json!("win32-owned-desktop")) {
            reply.data.insert("route".to_string(), json!("none"));
        }
        reply.data.insert("verified".to_string(), json!(false));
        reply
            .data
            .insert("systemInputDispatched".to_string(), json!(false));
        reply
            .data
            .insert("desktopSwitchAttempted".to_string(), json!(false));
        write_packet(&mut stdout, &reply, MAX_REPLY_BYTES)
            .map_err(|err| ProviderError::unavailable(format!("Worker reply failed: {err}")))?;
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
struct OwnedFrameBaseline {
    route: String,
    hash: String,
    composed_100ns: Option<i64>,
}

// Worker-local only. Consume the timestamp before serializing either a success or a failure.
const FRAME_ORDER_STAMP: &str = "_ownedFrameComposed100ns";

fn complete_native_operation(
    target: Option<&OwnedWindow>,
    capturing: bool,
    previous: &mut VecDeque<(String, OwnedFrameBaseline)>,
    mut result: Result<JsonObject, ProviderError>,
    post_identity: Option<Result<HWND, ProviderError>>,
) -> Result<JsonObject, ProviderError> {
    if let Some(identity) = post_identity {
        let payload = match &mut result {
            Ok(data) => data,
            Err(error) => &mut error.payload,
        };
        payload.insert("preDispatchWindowIdentityVerified".to_string(), json!(true));
        payload.insert(
            "postDispatchWindowIdentityVerified".to_string(),
            json!(identity.is_ok()),
        );
        if let Err(error) = identity {
            payload.remove("pngBase64");
            if let Some("uia" | "uia-semantic") = payload.get("route").and_then(Value::as_str) {
                payload.remove("target");
                payload.insert("ok".to_string(), json!(false));
                if payload.get("route") == Some(&json!("uia")) {
                    payload.insert("observationCompleted".to_string(), json!(false));
                    payload.insert("observationStatus".to_string(), json!("unavailable"));
                }
            }
            if capturing {
                payload.insert("captureOutputDelivered".to_string(), json!(false));
            }
            payload.insert("backgroundSafe".to_string(), json!(false));
            for key in ["valueVerified", "selectionVerified", "scrollDirectionVerified", "toggleChangeVerified", "expansionVerified"] {
                if let Some(verified) = payload.get_mut(key) {
                    *verified = json!(false);
                }
            }
            if payload.contains_key("captureReliable") {
                payload.insert("captureReliable".to_string(), json!(false));
            }
            if payload.contains_key("windowMinimizedAfter") {
                payload.insert("windowMinimizedAfter".to_string(), serde_json::Value::Null);
                payload.insert("windowStateChanged".to_string(), serde_json::Value::Null);
            }
            payload.insert(
                "postDispatchWindowIdentityFailure".to_string(),
                json!(error_detail(&error)),
            );
            result = match result {
                Ok(data) => Err(ProviderError::new(error.code, error.message, data)),
                Err(original) => Err(original),
            };
        }
    } else if capturing {
        // The worker schedules this check only after execute_native returns.
        let payload = match &mut result {
            Ok(data) => data,
            Err(error) => &mut error.payload,
        };
        crate::providers::screenshot::mark_capture_not_attempted(payload);
    }
    if let Some(target) = target {
        apply_owned_frame_observation(target, capturing, &mut result, previous);
    }
    result
}

fn apply_owned_frame_observation(
    target: &OwnedWindow,
    capturing: bool,
    result: &mut Result<JsonObject, ProviderError>,
    previous: &mut VecDeque<(String, OwnedFrameBaseline)>,
) {
    let completed = result.is_ok();
    let data = match result {
        Ok(data) => data,
        Err(error) => &mut error.payload,
    };
    let composed_100ns = data.remove(FRAME_ORDER_STAMP).and_then(|stamp| stamp.as_i64());
    let identity_invalid = [
        "preDispatchWindowIdentityVerified",
        "postDispatchWindowIdentityVerified",
    ]
    .iter()
    .any(|field| data.get(*field) == Some(&json!(false)));
    if !capturing && !identity_invalid {
        return;
    }
    let key = owned_frame_key(target);
    let baseline = (capturing
        && completed
        && !identity_invalid
        && data.get("captureReliable") == Some(&json!(true))
        && data.get("postDispatchWindowIdentityVerified") == Some(&json!(true)))
    .then(|| Some(OwnedFrameBaseline {
        route: data.get("route")?.as_str()?.to_owned(),
        hash: data.get("frameHash")?.as_str()?.to_owned(),
        composed_100ns,
    })).flatten();
    let Some(mut baseline) = baseline else {
        let count = previous.len();
        previous.retain(|(previous, _)| previous != &key);
        data.insert("baselineReset".to_string(), json!(previous.len() != count));
        if capturing {
            data.insert("visualChangeObserved".to_string(), serde_json::Value::Null);
            data.insert("observationCompleted".to_string(), json!(false));
            data.insert("observationStatus".to_string(), json!("unavailable"));
        }
        return;
    };
    let changed = match previous.iter().find(|(previous, _)| previous == &key) {
        None => None,
        Some((_, previous)) => {
            if baseline.composed_100ns.zip(previous.composed_100ns)
                .is_some_and(|(current, prior)| current < prior)
            {
                data.insert("baselineUnchanged".to_string(), json!(true));
                data.insert("discardedReason".to_string(), json!("older_wgc_composition"));
                data.insert("visualChangeObserved".to_string(), Value::Null);
                data.insert("observationCompleted".to_string(), json!(false));
                data.insert("observationStatus".to_string(), json!("stale_observation"));
                return;
            }
            // Preserve WGC order for this owned identity even across PrintWindow fallback.
            baseline.composed_100ns = baseline.composed_100ns.or(previous.composed_100ns);
            if previous.route != baseline.route {
                data.insert("baselineReset".to_string(), json!(true));
                data.insert("baselineResetReason".to_string(), json!("capture_route_changed"));
                data.insert("previousCaptureRoute".to_string(), json!(previous.route));
                None
            } else {
                Some(previous.hash != baseline.hash)
            }
        }
    };
    previous.retain(|(previous, _)| previous != &key);
    previous.push_back((key, baseline));
    while previous.len() > 16 {
        previous.pop_front();
    }
    data.insert("visualChangeObserved".to_string(), json!(changed));
    data.insert("observationCompleted".to_string(), json!(true));
    data.insert(
        "observationStatus".to_string(),
        json!(match changed {
            None => "baseline_established",
            Some(true) => "change_observed",
            Some(false) => "no_change_observed",
        }),
    );
}

fn verify_window(target: &OwnedWindow, job: HANDLE) -> Result<HWND, ProviderError> {
    if target.hash.len() != 16
        || !target.hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        || target.process_id == 0
        || target.thread_id == 0
    {
        return Err(invalid(
            "Worker window identity must contain a bounded hash and nonzero process/thread IDs.",
        ));
    }
    let hwnd = crate::providers::window::find_window_by_hash(&target.hash).ok_or_else(|| {
        ProviderError::new(
            "stale_target",
            "Owned window disappeared from the worker's desktop.",
            JsonObject::new(),
        )
    })?;
    let mut pid = 0;
    let tid = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let process = KernelHandle(Some(
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
            .map_err(|err| native_error("OpenProcess(worker-window-query)", err))?,
    ));
    if pid != target.process_id
        || tid != target.thread_id
        || creation_time(process.raw())? != target.process_creation_time
        || !in_job(process.raw(), job)?
    {
        return Err(ProviderError::new(
            "stale_target",
            "Owned window process/thread identity or job membership changed.",
            JsonObject::new(),
        ));
    }
    Ok(hwnd)
}

fn same_window(expected: HWND, current: HWND) -> Result<HWND, ProviderError> {
    if current != expected {
        return Err(ProviderError::new(
            "stale_target",
            "Owned window handle changed during the operation.",
            JsonObject::new(),
        ));
    }
    Ok(current)
}

fn execute_native(
    command: ControlCommand,
    target: &OwnedWindow,
    hwnd: HWND,
    job: HANDLE,
    lease: Instant,
    owned_desktop: OwnedDesktopContext<'_>,
) -> Result<JsonObject, ProviderError> {
    match command {
        ControlCommand::Capture {
            include_pixels,
            minimized_strategy,
        } => execute_owned_capture(
            target, hwnd, include_pixels, minimized_strategy, job, lease, owned_desktop,
        ),
        ControlCommand::Find {
            mut selectors,
            timeout_ms,
        } => {
            selectors.insert("windowHandleHash".to_string(), json!(target.hash));
            crate::providers::uia::uia_find(&selectors, timeout_ms)
        }
        ControlCommand::Interact {
            operation,
            mut selectors,
            text,
            direction,
            units,
            timeout_ms,
        } => {
            selectors.insert("windowHandleHash".to_string(), json!(target.hash));
            match operation.as_str() {
                "invoke" => crate::providers::uia::uia_invoke(&selectors, timeout_ms),
                "setValue" => crate::providers::uia::uia_set_value(
                    &selectors,
                    text.as_deref().unwrap_or(""),
                    timeout_ms,
                ),
                "scroll" => {
                    crate::providers::uia::uia_scroll(&selectors, &direction, units, timeout_ms)
                }
                "select" => crate::providers::uia::uia_select(
                    &selectors,
                    text.as_deref().unwrap_or(""),
                    timeout_ms,
                ),
                _ => Err(invalid("Unsupported isolated semantic operation.")),
            }
        }
        ControlCommand::Initialize => Err(invalid("Initialize is not a native window operation.")),
    }
}

fn owned_visual_target(target: &OwnedWindow, hwnd: HWND) -> VisualTarget {
    (hwnd, TargetIdentity { thread: target.thread_id, process: target.process_id })
}

fn request_owned_wake(
    target: &OwnedWindow, hwnd: HWND, lease: Instant,
    restore: impl FnOnce(VisualTarget) -> BackgroundWakeOutcome,
) -> Result<BackgroundWakeOutcome, ProviderError> {
    check_owned_capture_lease(lease)?;
    Ok(restore(owned_visual_target(target, hwnd)))
}

fn execute_owned_capture(
    target: &OwnedWindow,
    hwnd: HWND,
    include_pixels: bool,
    minimized_strategy: MinimizedStrategy,
    job: HANDLE,
    lease: Instant,
    owned_desktop: OwnedDesktopContext<'_>,
) -> Result<JsonObject, ProviderError> {
    let before = SessionSnapshot::capture();
    let minimized_before = Some(unsafe { IsIconic(hwnd) }.as_bool());
    let mut wake = None;
    let mut post_wake_identity = None;
    let mut capture_attempted = false;
    let owned_wake = minimized_strategy == MinimizedStrategy::BackgroundWake
        && minimized_before == Some(true);
    let mut admitted = None;
    let mut desktop_checks = json!({
        "beforeWake": null, "beforeCapture": null, "afterOperation": null,
    }).as_object().cloned().unwrap_or_default();
    let result = (|| {
        check_owned_capture_lease(lease)?;
        if owned_wake {
            admitted = Some(false);
            owned_desktop.check(&mut desktop_checks, "beforeWake")?;
            let outcome = wake.insert(request_owned_wake(
                target, hwnd, lease, crate::providers::window::wake_owned_target,
            )?);
            require_owned_wake_boundary(outcome)?;
            if outcome.applied {
                thread::sleep(
                    Duration::from_millis(50).min(lease.saturating_duration_since(Instant::now())),
                );
            }
            let identity = verify_window(target, job).and_then(|current| same_window(hwnd, current));
            post_wake_identity = Some(identity.is_ok());
            identity?;
            check_owned_capture_lease(lease)?;
            owned_desktop.check(&mut desktop_checks, "beforeCapture")?;
            if outcome.applied {
                crate::providers::window::recheck_wake_target(outcome, owned_visual_target(target, hwnd), before);
                require_owned_wake_boundary(outcome)?;
            }
        }
        check_owned_capture_lease(lease)?;
        admitted = owned_wake.then_some(true);
        capture_attempted = true;
        let frame = crate::providers::screenshot::capture_checked_frame(
            &target.hash,
            owned_visual_target(target, hwnd),
            crate::providers::capture_budget::FrameByteBudget::new(MAX_FRAME_BYTES),
        )?;
        prepare_owned_capture(frame, include_pixels)
    })();
    let minimized_after = (post_wake_identity != Some(false))
        .then(|| unsafe { IsIconic(hwnd) }.as_bool());
    let observation = SessionSnapshot::capture().observation_since(before);
    let mut result = finish_owned_capture(
        result,
        minimized_strategy,
        minimized_before,
        minimized_after,
        observation,
        wake,
        capture_attempted,
    );
    let payload = match &mut result {
        Ok(data) => data,
        Err(error) => &mut error.payload,
    };
    payload.insert(
        "postWakeWindowIdentityVerified".to_string(),
        json!(post_wake_identity),
    );
    let post_desktop = owned_wake.then(|| {
        owned_desktop.check(&mut desktop_checks, "afterOperation")
    });
    finish_owned_wake_capture_policy(result, owned_wake, admitted, desktop_checks, post_desktop)
}

fn finish_owned_wake_capture_policy(
    mut result: Result<JsonObject, ProviderError>,
    owned_wake: bool,
    admitted: Option<bool>,
    desktop_checks: JsonObject,
    post_desktop: Option<Result<(), ProviderError>>,
) -> Result<JsonObject, ProviderError> {
    let payload = match &mut result {
        Ok(data) => data,
        Err(error) => &mut error.payload,
    };
    payload.insert(
        "wakeCapturePolicy".to_string(),
        json!(owned_wake.then_some("owned_non_input_desktop")),
    );
    // Historical route admission is independent of a later frame or desktop failure.
    payload.insert("wakeCaptureAdmitted".to_string(), json!(admitted));
    payload.insert("ownedWakeDesktopChecks".to_string(), json!(desktop_checks));
    if let Some(Err(error)) = post_desktop {
        payload.remove("pngBase64");
        payload.insert("captureReliable".to_string(), json!(false));
        payload.insert("captureOutputDelivered".to_string(), json!(false));
        payload.insert("backgroundSafe".to_string(), json!(false));
        payload.entry("degradedReason".to_string())
            .or_insert(json!("owned_wake_desktop_unconfirmed"));
        result = match result {
            Ok(data) => Err(ProviderError::new(error.code, error.message, data)),
            Err(original) => Err(original),
        };
    }
    result
}

fn check_owned_capture_lease(lease: Instant) -> Result<(), ProviderError> {
    if Instant::now() >= lease {
        Err(ProviderError::new(
            "observation_cancelled",
            "Worker lease expired before owned wake or frame capture.",
            json!({"sessionExpired":true})
                .as_object()
                .cloned()
                .unwrap_or_default(),
        ))
    } else {
        Ok(())
    }
}

fn finish_owned_capture(
    mut result: Result<JsonObject, ProviderError>,
    minimized_strategy: MinimizedStrategy,
    minimized_before: Option<bool>,
    minimized_after: Option<bool>,
    observation: SessionObservation,
    wake: Option<BackgroundWakeOutcome>,
    capture_attempted: bool,
) -> Result<JsonObject, ProviderError> {
    let payload = match &mut result {
        Ok(data) => data,
        Err(error) => &mut error.payload,
    };
    if !capture_attempted {
        crate::providers::screenshot::mark_capture_not_attempted(payload);
    }
    let route = payload
        .entry("route".to_string())
        .or_insert_with(|| json!("none"))
        .clone();
    payload.entry("captureRoute".to_string()).or_insert(route);
    payload
        .entry("captureAttempted".to_string())
        .or_insert_with(|| json!(capture_attempted));
    payload
        .entry("captureProduced".to_string())
        .or_insert_with(|| json!(false));
    payload
        .entry("captureReliable".to_string())
        .or_insert_with(|| json!(false));
    payload
        .entry("intrusiveFallbackRequired".to_string())
        .or_insert_with(|| json!(false));
    payload
        .entry("dispatched".to_string())
        .or_insert_with(|| json!(false));
    payload
        .entry("dispatchPrimitiveAttempts".to_string())
        .or_insert_with(|| json!(0));
    payload
        .entry("dispatchPrimitiveAcknowledgements".to_string())
        .or_insert_with(|| json!(0));
    payload
        .entry("partialDispatchPossible".to_string())
        .or_insert_with(|| json!(false));
    payload.insert(
        "minimizedStrategy".to_string(),
        json!(minimized_strategy.as_str()),
    );
    payload.insert("minimizedWakeAttempted".to_string(), json!(false));
    payload.insert("minimizedWakeApplied".to_string(), json!(false));
    payload.insert("wokeFromMinimized".to_string(), json!(false));
    payload.insert("zOrderLowered".to_string(), json!(false));
    payload.insert("wakeZOrderAtBottom".to_string(), serde_json::Value::Null);
    payload.insert("wakeZOrderAboveShell".to_string(), serde_json::Value::Null);
    payload.insert("wakeZOrderBoundary".to_string(), json!("unconfirmed"));
    payload.insert(
        "wakeZOrderObservationScope".to_string(),
        json!("non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot"),
    );
    payload.insert("wakeForegroundPreserved".to_string(), Value::Null);
    payload.insert("wakeCursorPreserved".to_string(), Value::Null);
    let minimized_after = minimized_after.filter(|_| !payload.contains_key("visualTargetIdentityPhase"));
    let minimized_after = if let Some(wake) = &wake {
        wake.attach(payload);
        wake.trusted_final_sample(minimized_after)
    } else { minimized_after };
    payload.insert("windowMinimizedBefore".to_string(), json!(minimized_before));
    payload.insert("windowMinimizedAfter".to_string(), json!(minimized_after));
    payload.insert(
        "windowStateChanged".to_string(),
        json!(
            minimized_before
                .zip(minimized_after)
                .map(|(before, after)| before != after)
        ),
    );
    let route_safe = payload
        .get("backgroundSafe")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true)
        && wake
            .as_ref()
            .is_none_or(BackgroundWakeOutcome::safe_to_continue);
    observation.attach(payload, route_safe);
    result
}

fn prepare_owned_capture(
    frame: crate::providers::screenshot::InMemoryFrame,
    include_pixels: bool,
) -> Result<JsonObject, ProviderError> {
    let mut data = frame.capture_evidence();
    data.insert("captureAttempted".to_string(), json!(true));
    data.insert("captureProduced".to_string(), json!(true));
    data.insert("width".to_string(), json!(frame.width));
    data.insert("height".to_string(), json!(frame.height));
    data.insert("captureFrameByteBudget".to_string(), json!(MAX_FRAME_BYTES));
    data.insert("captureFrameByteCount".to_string(), json!(frame.rgba.len()));
    data.insert("dispatched".to_string(), json!(false));
    let hash = hash_owned_frame(frame.width, frame.height, &frame.rgba);
    data.insert("frameHash".to_string(), json!(hash));
    data.insert(
        "frameComparisonScope".to_string(),
        json!("window-hash-process-creation-and-thread-within-worker-lifetime"),
    );
    if include_pixels {
        let mut output = LimitedBuffer(Vec::new());
        let encoded = (|| {
            let mut encoder = png::Encoder::new(&mut output, frame.width, frame.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut png = encoder.write_header().map_err(|err| err.to_string())?;
            png.write_image_data(&frame.rgba)
                .map_err(|err| err.to_string())?;
            png.finish().map_err(|err| err.to_string())
        })();
        if let Err(error) = encoded {
            data.insert("pngEncodingCompleted".to_string(), json!(false));
            data.insert("captureOutputDelivered".to_string(), json!(false));
            return Err(ProviderError::new(
                "budget_exceeded",
                format!("Owned PNG encoding failed: {error}"),
                data,
            ));
        }
        data.insert("pngEncodingCompleted".to_string(), json!(true));
        data.insert("pngBase64".to_string(), json!(STANDARD.encode(&output.0)));
    }
    if let Some(stamp) = frame.composition_time_100ns() {
        data.insert(FRAME_ORDER_STAMP.to_string(), json!(stamp));
    }
    Ok(data)
}

fn owned_frame_key(target: &OwnedWindow) -> String {
    format!(
        "{}:{}:{}:{}",
        target.hash, target.process_id, target.thread_id, target.process_creation_time,
    )
}

fn hash_owned_frame(width: u32, height: u32, rgba: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(width.to_le_bytes());
    hash.update(height.to_le_bytes());
    hash.update(rgba);
    format!("{:x}", hash.finalize())
}

struct LimitedBuffer(Vec<u8>);

impl Write for LimitedBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.0.len().saturating_add(bytes.len()) > MAX_PNG_BYTES {
            return Err(std::io::Error::other(
                "PNG exceeds the 16 MiB encoded budget.",
            ));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialization_reply_checks_readiness_and_identity_before_accepting_worker_evidence() {
        let valid = json!({
            "workerReady":true, "workerDesktopName":"owned", "workerDesktopVerified":true,
            "workerProcessJobVerified":true, "workerProcessId":42, "workerVersion":crate::SERVER_VERSION,
        });
        for (key, value) in [
            ("workerReady", json!(false)), ("workerDesktopName", json!("other")),
            ("workerDesktopVerified", json!(false)), ("workerProcessJobVerified", json!(false)),
            ("workerProcessId", json!(43)), ("workerVersion", json!("other")),
        ] {
            let mut fields = valid.clone();
            fields[key] = value;
            let reply = WireReply::from_result("init".into(), Ok(fields.as_object().unwrap().clone()));
            let mut data = evidence("startWorker", None);
            data.insert("workerProcessId".into(), json!(42));
            let error = finish_initialization(&mut data, reply, "owned", 42).unwrap_err();
            assert_eq!(error.code, "verification_failed");
            data.extend(error.payload);
            assert!(!data.contains_key("workerDesktopVerified"));
            for receipt in [&data, &last_operation(&data, Some(&error.code))] {
                assert_eq!(receipt["workerProcessId"], 42);
                assert_eq!(receipt["workerRequestSubmitted"], true);
                assert_eq!(receipt["workerRequestCompleted"], true);
                assert_eq!(receipt["workerInitializationVerified"], false);
                assert_eq!(receipt["workerInitializationMismatch"], key);
                assert_eq!(receipt["workerReady"], false);
                assert_eq!(receipt["verified"], false);
            }
        }
    }

    #[test]
    fn initialization_rejection_keeps_native_diagnostics_and_a_completed_exchange() {
        let mut rejection = ProviderError::unavailable("desktop admission failed");
        rejection.payload.insert("api".into(), json!("SetThreadDesktop(worker)"));
        rejection.payload.insert("workerDesktopVerified".into(), json!(true));
        let reply = WireReply::from_result("init".into(), Err(rejection));
        let mut data = evidence("startWorker", None);
        let error = finish_initialization(&mut data, reply, "owned", 42).unwrap_err();
        assert_eq!(error.code, "provider_unavailable");
        assert_eq!(error.payload["api"], "SetThreadDesktop(worker)");
        assert!(!error.payload.contains_key("workerDesktopVerified"));
        assert_eq!(data["workerRequestCompleted"], true);
        assert_eq!(data["workerInitializationVerified"], false);
        assert_eq!(data["workerReady"], false);
    }

    #[test]
    fn missing_worker_reply_cannot_be_made_safe_by_stable_host_endpoints() {
        for action in ["find", "interact", "capture"] {
            let mut failure = unknown_worker_completion("timeout", "missing reply");
            if action == "capture" {
                attach_failed_worker_capture(&mut failure, MinimizedStrategy::BackgroundWake);
                assert_eq!(failure.payload["workerCaptureObservationStage"], "reply_unavailable");
            }
            let mut data = evidence(action, Some("fixture"));
            data.extend(failure.payload);
            let last = last_operation(&data, Some(&failure.code));
            attach_host_session_observation(&mut data, SessionObservation {
                foreground_preserved: Some(true), cursor_preserved: Some(true),
            }, Some(true));
            assert_eq!(data["foregroundPreserved"], true);
            assert_eq!(data["cursorPreserved"], true);
            assert_eq!(data["backgroundSafe"], false);
            assert_eq!(last["errorCode"], "timeout");
            for receipt in [&data, &last] {
                assert_eq!(receipt["route"], "win32-owned-desktop");
                assert_eq!(receipt["workerRequestSubmitted"], true);
                assert_eq!(receipt["workerRequestCompleted"], false);
                assert_eq!(receipt["partialDispatchPossible"], true);
                assert_eq!(receipt["fallbackAttempted"], false);
                assert_eq!(receipt["verified"], false);
                for key in ["workerNativeRoute", "workerBackgroundSafe", "workerForegroundPreserved",
                    "workerCursorPreserved", "dispatched", "dispatchPrimitiveAttempts",
                    "dispatchPrimitiveAcknowledgements", "visualChangeObserved"] {
                    assert_eq!(receipt.get(key), Some(&Value::Null), "{action}: {key}");
                }
            }
        }
    }

    #[test]
    fn worker_search_retains_timing_and_endpoints_without_reusing_an_invalid_identity() {
        for stable in [true, false] {
            let native = json!({
                "ok":true, "route":"uia", "target":{"name":"fixture"}, "requestedIndex":2,
                "uiaSearchTiming":{"budgetMs":300,"elapsedMs":4}, "searchComplete":true,
                "visitedNodes":5, "foregroundPreserved":null, "cursorPreserved":false,
                "observationCompleted":true, "observationStatus":"found", "dispatched":false,
            });
            let identity = if stable { Ok(HWND::default()) } else { Err(invalid("changed")) };
            let result = complete_native_operation(None, false, &mut VecDeque::new(),
                Ok(native.as_object().unwrap().clone()), Some(identity));
            let host = json!({"foregroundPreserved":true,"cursorPreserved":true});
            let reply = WireReply::from_result("find".to_string(), result);
            let result = finish_worker_reply(host.as_object().unwrap().clone(), reply, false);
            assert_eq!(result.is_ok(), stable);
            let data = result.unwrap_or_else(|error| error.payload);
            assert_eq!(data["foregroundPreserved"], true);
            assert_eq!(data["cursorPreserved"], true);
            assert_eq!(data["workerResult"]["ok"], stable);
            assert_eq!(data["workerResult"].get("target").is_some(), stable);
            let last = super::super::last_operation(&data, None);
            assert!(!last.contains_key("target") && !last.contains_key("workerResult"));
            for receipt in [&data, &last] {
                assert_eq!(receipt["route"], "win32-owned-desktop-worker");
                assert_eq!(receipt["workerNativeRoute"], "uia");
                assert_eq!(receipt["workerForegroundPreserved"], serde_json::Value::Null);
                assert_eq!(receipt["workerCursorPreserved"], false);
                assert_eq!(receipt["observationCompleted"], stable);
                assert_eq!(receipt["observationStatus"], if stable { "found" } else { "unavailable" });
                assert_eq!(receipt["postDispatchWindowIdentityVerified"], stable);
                assert_eq!(receipt["dispatched"], false);
                assert_eq!(receipt["verified"], false);
                for key in ["uiaSearchTiming", "requestedIndex", "searchComplete", "visitedNodes"] {
                    assert_eq!(receipt[key], native[key]);
                }
            }
        }
    }

    #[test]
    fn worker_search_timeout_survives_inspection_without_target_or_error_text() {
        let native = json!({
            "route":"uia", "uiaFailureStage":"traversal", "truncated":true,
            "truncationReason":"timeout", "searchComplete":false, "visitedNodes":3,
            "providerReadError":{"message":"fixture"}, "observationCompleted":false,
        });
        let error = ProviderError::new("timeout", "Expired", native.as_object().unwrap().clone());
        let reply = WireReply::from_result("find".to_string(), Err(error));
        let err = finish_worker_reply(JsonObject::new(), reply, false).unwrap_err();
        let last = super::super::last_operation(&err.payload, Some(&err.code));
        assert_eq!(last["errorCode"], "timeout");
        assert!(!last.contains_key("providerReadError"));
        for key in ["uiaFailureStage", "truncated", "truncationReason", "searchComplete", "visitedNodes"] {
            assert_eq!(last[key], native[key]);
        }
    }

    #[test]
    fn worker_dispatch_summary_preserves_primitive_stage_and_unknowns() {
        for (stage, primitive, dispatched, attempts, acks) in [
            ("before_dispatch", None, Some(false), 0, 0),
            ("partial_or_unconfirmed", Some("SelectionItemPattern.Select"), None, 2, 1),
            ("acknowledged", Some("InvokePattern.Invoke"), Some(true), 1, 1),
        ] {
            let native = json!({
                "dispatchStage":stage, "lastDispatchPrimitive":primitive, "dispatched":dispatched,
                "dispatchPrimitiveAttempts":attempts, "dispatchPrimitiveAcknowledgements":acks,
                "partialDispatchPossible":dispatched.is_none()
            });
            let payload = native.as_object().unwrap().clone();
            let result = if dispatched == Some(true) { Ok(payload) } else {
                Err(ProviderError::new("provider_unavailable", "unconfirmed", payload))
            };
            let reply = WireReply::from_result("interact".to_string(), result);
            let data = finish_worker_reply(JsonObject::new(), reply, false).unwrap_or_else(|err| err.payload);
            let last = super::super::last_operation(&data, None);
            for receipt in [&data, &last] {
                for (key, value) in native.as_object().unwrap() {
                    assert_eq!(receipt.get(key), Some(value), "{stage} {key}");
                }
                assert_eq!(receipt["verified"], json!(false));
            }
        }
    }

    #[test]
    fn worker_expansion_preserves_observation_when_window_identity_changes() {
        let native = json!({
            "dispatched":true, "verificationMethod":"uia_expansion_readback",
            "expansionStateBefore":"collapsed", "expansionStateAfter":"expanded",
            "expectedExpansionState":"expanded", "expansionChangeObserved":true, "expansionVerified":true
        });
        let result = complete_native_operation(None, false, &mut VecDeque::new(),
            Ok(native.as_object().unwrap().clone()), Some(Err(invalid("changed"))));
        let reply = WireReply::from_result("invoke".to_string(), result);
        let data = finish_worker_reply(JsonObject::new(), reply, false).unwrap_err().payload;
        let last = super::super::last_operation(&data, None);
        for receipt in [&data, &last] {
            assert_eq!(receipt["expansionVerified"], json!(false));
            for key in ["expansionStateBefore", "expansionStateAfter", "expectedExpansionState", "expansionChangeObserved", "verificationMethod", "dispatched"] {
                assert_eq!(receipt[key], native[key]);
            }
        }
    }

    #[test]
    fn worker_toggle_preserves_state_change_but_requires_post_identity() {
        for stable in [true, false] {
            let native = json!({
                "ok":true, "route":"uia-semantic", "target":{"name":"fixture"},
                "dispatched":true, "verificationMethod":"uia_toggle_readback",
                "toggleStateBefore":"off", "toggleStateAfter":"on",
                "toggleChangeObserved":true, "toggleChangeVerified":true
            });
            let identity = if stable { Ok(HWND::default()) } else { Err(invalid("changed")) };
            let result = complete_native_operation(
                None, false, &mut VecDeque::new(), Ok(native.as_object().unwrap().clone()), Some(identity),
            );
            assert_eq!(result.is_ok(), stable);
            let reply = WireReply::from_result("invoke".to_string(), result);
            let data = finish_worker_reply(JsonObject::new(), reply, false).unwrap_or_else(|err| err.payload);
            assert_eq!(data["workerResult"]["ok"], stable);
            assert_eq!(data["workerResult"].get("target").is_some(), stable);
            let last = super::super::last_operation(&data, None);
            for receipt in [&data, &last] {
                assert_eq!(receipt["verified"], json!(false));
                assert_eq!(receipt["toggleChangeVerified"], json!(stable));
                for key in ["toggleStateBefore", "toggleStateAfter", "toggleChangeObserved", "verificationMethod", "dispatched"] {
                    assert_eq!(receipt[key], native[key]);
                }
            }
        }
    }

    #[test]
    fn worker_selection_observation_survives_identity_failure_without_verification() {
        let native = json!({
            "selectionMatchMode":"direct-target", "selectionSearchScope":"element",
            "itemSelectedBefore":false, "itemSelectedAfter":true, "selectionChangeObserved":true,
            "selectionVerified":true, "dispatched":true, "verificationMethod":"uia_selection_readback"
        });
        let result = complete_native_operation(
            None, false, &mut VecDeque::new(), Ok(native.as_object().unwrap().clone()), Some(Err(invalid("changed"))),
        );
        let reply = WireReply::from_result("select".to_string(), result);
        let failed = finish_worker_reply(JsonObject::new(), reply, false).unwrap_err();
        let last = super::super::last_operation(&failed.payload, Some(&failed.code));
        assert_eq!(last["selectionVerified"], json!(false));
        for key in ["itemSelectedBefore", "itemSelectedAfter", "selectionChangeObserved", "selectionMatchMode",
            "selectionSearchScope", "verificationMethod", "dispatched"] {
            assert_eq!(last[key], native[key]);
        }
    }

    #[test]
    fn worker_value_readback_retains_observations_but_requires_post_identity() {
        for stable in [true, false] {
            let native = json!({
                "route":"uia-semantic", "dispatched":true, "verificationMethod":"uia_value_readback",
                "valueReadBefore":"observed", "valueReadAfter":"observed", "valueChangeObserved":false,
                "expectedValueObserved":true, "valueVerified":true
            });
            let identity = if stable { Ok(HWND::default()) } else { Err(invalid("changed")) };
            let result = complete_native_operation(
                None, false, &mut VecDeque::new(), Ok(native.as_object().unwrap().clone()), Some(identity),
            );
            assert_eq!(result.is_ok(), stable);
            let reply = WireReply::from_result("value".to_string(), result);
            let data = finish_worker_reply(JsonObject::new(), reply, false).unwrap_or_else(|err| err.payload);
            let last = super::super::last_operation(&data, None);
            for receipt in [&data, &last] {
                assert_eq!(receipt["verified"], json!(false));
                assert_eq!(receipt["dispatched"], json!(true));
                assert_eq!(receipt["valueChangeObserved"], json!(false));
                assert_eq!(receipt["expectedValueObserved"], json!(true));
                assert_eq!(receipt["valueVerified"], json!(stable));
                assert_eq!(receipt["postDispatchWindowIdentityVerified"], json!(stable));
                assert_eq!(receipt["verificationMethod"], json!("uia_value_readback"));
            }
        }
    }

    #[test]
    fn worker_non_capture_reply_does_not_claim_capture_stage() {
        let data = finish_worker_reply(
            JsonObject::new(),
            WireReply {
                protocol_version: PROTOCOL_VERSION, request_id: "controlled".to_string(),
                data: json!({"verified":true}).as_object().unwrap().clone(), error: None,
            },
            false,
        ).unwrap();
        assert_eq!(data["workerRequestSubmitted"], json!(true));
        assert_eq!(data["workerRequestCompleted"], json!(true));
        assert!(!data.contains_key("workerCaptureObservationStage"));
        assert_eq!(data["verified"], json!(false));
    }

    #[test]
    fn worker_capture_reply_preserves_native_evidence_on_success_and_late_failure() {
        for code in [None, Some("budget_exceeded"), Some("png_encode_failed"), Some("wgc_cleanup_failed")] {
            let mut native = json!({
                "route": "wgc", "captureRoute": "wgc", "captureReliable": false,
                "captureAttempted": true, "captureProduced": false,
                "captureFrameReadbackCompleted": true, "captureOutputDelivered": false,
                "printWindowFallbackAttempted": false,
                "captureFrameDimensions": { "width": 3, "height": 2 },
                "captureFrameByteCount": 24, "captureFrameByteBudget": 16,
                "overBudgetFrameAllocationAttempted": false, "captureStage": "controlled_failure",
                "captureBounds": { "left": -20, "top": 30, "width": 3, "height": 2 },
                "captureDimensionLimit": 16384, "dpiContextRestored": null,
                "dpiContextError": { "code": "controlled_dpi_failure" },
                "printWindowFrameProduced": true,
                "printWindowSourceDimensions": { "width": 3, "height": 2 },
                "printWindowNativeBounds": { "left": 0, "top": 0, "width": 3, "height": 2 },
                "printWindowResampled": false, "wgcError": "controlled_wgc_failure",
                "wgcRuntimeLifetime": null,
                "wgcCleanup": { "apiAcknowledged": false, "resourceReleaseVerified": false },
                "wgcFrameTiming": {"withinCaptureInterval":false, "reason":"before_start_capture"},
                "printWindowWorker": {
                    "workerRequestSubmitted": true, "frameProduced": null,
                    "workerExitObserved": false, "ioCompleted": null,
                    "resourceReleaseVerified": false,
                },
                "wgcCleanupFailed": true, "degradedReason": "controlled_failure",
                "intrusiveFallbackRequired": false, "backgroundSafe": false,
                "foregroundPreserved": null, "cursorPreserved": false,
                "sessionObservationReason": "worker_sample",
                "windowMinimizedBefore": true, "windowMinimizedAfter": false,
                "windowStateChanged": true, "minimizedWakeApplied": true,
                "wakeSettledZOrder": {"atBottom":true,"aboveShell":null,"boundary":"absolute_bottom"},
                "visualChangeObserved": null, "verified": true, "pngBase64": "worker-only",
            }).as_object().unwrap().clone();
            native.extend(json!({
                "wakeSettledMinimized": false,
                "wakeCapturePolicy": "owned_non_input_desktop", "wakeCaptureAdmitted": true,
                "ownedWakeDesktopChecks": {
                    "beforeWake": {"checkPassed":true,"desktopIsInput":false},
                    "beforeCapture": {"checkPassed":true,"desktopIsInput":false},
                    "afterOperation": {"checkPassed":false,"desktopIsInput":null,
                        "failure":{"code":"controlled_desktop_query_failure"}},
                },
            }).as_object().unwrap().clone());
            let result = finish_worker_reply(
                json!({"foregroundPreserved":true,"cursorPreserved":true,
                    "sessionObservationReason":"parent_sample"}).as_object().unwrap().clone(),
                WireReply {
                    protocol_version: PROTOCOL_VERSION, request_id: "controlled".to_string(),
                    data: native.clone(),
                    error: code.map(|code| super::super::super::control::WireError {
                        code: code.to_string(), message: "Original controlled failure.".to_string(),
                    }),
                },
                true,
            );
            let data = match code {
                Some(code) => {
                    let error = result.unwrap_err();
                    assert_eq!(error.code, code);
                    assert_eq!(error.message, "Original controlled failure.");
                    error.payload
                }
                None => result.unwrap(),
            };
            for key in [
                "captureRoute", "captureReliable", "captureAttempted", "captureProduced",
                "captureFrameReadbackCompleted", "captureOutputDelivered", "printWindowFallbackAttempted",
                "captureFrameDimensions", "captureFrameByteCount", "captureFrameByteBudget",
                "overBudgetFrameAllocationAttempted", "captureStage", "captureBounds",
                "captureDimensionLimit", "dpiContextRestored", "dpiContextError",
                "printWindowFrameProduced", "printWindowSourceDimensions", "printWindowNativeBounds",
                "printWindowResampled", "wgcError", "wgcRuntimeLifetime", "wgcCleanup", "wgcCleanupFailed", "wgcFrameTiming",
                "printWindowWorker",
                "degradedReason", "intrusiveFallbackRequired", "windowStateChanged",
                "minimizedWakeApplied", "visualChangeObserved", "wakeSettledZOrder", "wakeSettledMinimized",
                "wakeCapturePolicy", "wakeCaptureAdmitted", "ownedWakeDesktopChecks",
            ] {
                assert_eq!(data.get(key), native.get(key), "{key}: {code:?}");
                assert_eq!(data["workerResult"].get(key), native.get(key), "{key}: {code:?}");
            }
            assert_eq!(data["route"], json!("win32-owned-desktop-worker"));
            assert_eq!(data["workerNativeRoute"], json!("wgc"));
            assert_eq!(data["workerRequestSubmitted"], json!(true));
            assert_eq!(data["workerRequestCompleted"], json!(true));
            assert_eq!(data["workerCaptureObservationStage"], json!("reply_received"));
            assert_eq!(data["workerBackgroundSafe"], json!(false));
            assert_eq!(data["workerSessionObservationReason"], json!("worker_sample"));
            assert_eq!(data["foregroundPreserved"], json!(true));
            assert_eq!(data["cursorPreserved"], json!(true));
            assert_eq!(data["sessionObservationReason"], json!("parent_sample"));
            assert_eq!(data["verified"], json!(false));
            assert!(!data.contains_key("pngBase64"));
        }
    }

    #[test]
    fn worker_capture_without_submission_reports_zero_native_attempts() {
        for submitted in [None, Some(json!(false))] {
            let mut error = ProviderError::unavailable("Not queued.");
            if let Some(submitted) = submitted {
                error.payload.insert("workerRequestSubmitted".to_string(), submitted);
            }
            attach_failed_worker_capture(&mut error, MinimizedStrategy::BackgroundWake);
            assert_eq!(error.code, "provider_unavailable");
            assert_eq!(error.message, "Not queued.");
            assert_eq!(error.payload["workerRequestSubmitted"], json!(false));
            assert_eq!(error.payload["workerRequestCompleted"], json!(false));
            assert_eq!(error.payload["workerCaptureObservationStage"], json!("not_submitted"));
            assert_eq!(error.payload["captureRoute"], json!("none"));
            for key in [
                "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
                "captureOutputDelivered", "printWindowFallbackAttempted",
                "minimizedWakeAttempted", "minimizedWakeApplied", "wokeFromMinimized", "verified",
            ] {
                assert_eq!(error.payload[key], json!(false), "{key}");
            }
            for key in ["captureFrameDimensions", "captureFrameByteCount", "captureFrameByteBudget"] {
                assert!(!error.payload.contains_key(key), "{key}");
            }
        }
    }

    #[test]
    fn worker_capture_missing_reply_keeps_native_and_wake_completion_unknown() {
        for (submitted, stage) in [
            (json!(true), "reply_unavailable"),
            (Value::Null, "request_submission_unknown"),
        ] {
            let mut error = ProviderError::new(
                "timeout", "Original no-reply failure.",
                json!({"workerRequestSubmitted":submitted}).as_object().unwrap().clone(),
            );
            attach_failed_worker_capture(&mut error, MinimizedStrategy::BackgroundWake);
            assert_eq!(error.code, "timeout");
            assert_eq!(error.message, "Original no-reply failure.");
            assert_eq!(error.payload["workerRequestSubmitted"], submitted);
            assert_eq!(error.payload["workerRequestCompleted"], json!(false));
            assert_eq!(error.payload["workerCaptureObservationStage"], json!(stage));
            for key in [
                "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
                "captureOutputDelivered", "printWindowFallbackAttempted", "captureRoute",
                "captureFrameDimensions", "captureFrameByteCount", "captureFrameByteBudget",
                "windowMinimizedBefore", "windowMinimizedAfter", "windowStateChanged",
                "minimizedWakeAttempted", "minimizedWakeApplied", "wokeFromMinimized",
                "zOrderLowered", "wakeZOrderAtBottom", "wakeZOrderAboveShell",
                "wakeForegroundPreserved", "wakeCursorPreserved", "postWakeWindowIdentityVerified", "workerBackgroundSafe",
            ] {
                assert_eq!(error.payload.get(key), Some(&Value::Null), "{key}: {stage}");
            }
            assert_eq!(error.payload["captureReliable"], json!(false));
            assert_eq!(error.payload["backgroundSafe"], json!(false));
            assert_eq!(error.payload["observationCompleted"], json!(false));
            assert_eq!(error.payload["observationStatus"], json!("unavailable"));
            assert_eq!(error.payload["verified"], json!(false));
        }
    }

    #[test]
    fn worker_capture_transport_failure_does_not_erase_known_partial_evidence() {
        let known = json!({
            "workerRequestSubmitted": true, "captureAttempted": true,
            "captureProduced": false, "captureFrameReadbackCompleted": true,
            "captureOutputDelivered": null, "printWindowFallbackAttempted": false,
            "captureFrameByteBudget": 16, "captureFrameByteCount": 24,
            "captureRoute": "wgc", "captureStage": "frame_budget",
            "backgroundSafe": false, "minimizedWakeApplied": true, "windowStateChanged": true,
            "wakeForegroundPreserved": null, "wgcCleanup": { "apiAcknowledged": false },
            "workerCleanup": { "workerExitObserved": true, "workerIoReleased": false },
            "workerCleanupFailure": { "errorCode": "timeout" },
            "degradedReason": "original_degradation",
        }).as_object().unwrap().clone();
        let mut error = ProviderError::new("timeout", "Original failure.", known.clone());
        attach_failed_worker_capture(&mut error, MinimizedStrategy::BackgroundWake);
        for (key, value) in known {
            assert_eq!(error.payload.get(&key), Some(&value), "{key}");
        }
        assert_eq!(error.payload["workerCaptureObservationStage"], json!("reply_unavailable"));
        assert_eq!(error.payload["verified"], json!(false));
    }

    fn frame_target(process_id: u32) -> OwnedWindow {
        OwnedWindow {
            hash: format!("{process_id:016x}"),
            process_id,
            thread_id: 1,
            process_creation_time: 2,
        }
    }

    fn frame_fixture(
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> crate::providers::screenshot::InMemoryFrame {
        crate::providers::screenshot::InMemoryFrame {
            route: "controlled-frame",
            degraded_reason: None,
            wgc_error: None,
            wgc_runtime_lifetime: None,
            wgc_cleanup: None,
            width,
            height,
            left: 0,
            top: 0,
            rgba,
            all_black: false,
            session_observation: crate::providers::window::SessionObservation::default(),
            window_minimized_before: Some(false),
            window_minimized_after: Some(false),
            minimized_strategy: MinimizedStrategy::ReportOnly,
            window_wake: None,
            print_window_source_dimensions: None,
            print_window_worker: None,
            frame_byte_budget: None,
            capture_cursor: false, wgc_observation: Default::default(),
        }
    }

    fn completed_frame(
        target: &OwnedWindow,
        previous: &mut VecDeque<(String, OwnedFrameBaseline)>,
        frame: crate::providers::screenshot::InMemoryFrame,
        include_pixels: bool,
        identity: Result<HWND, ProviderError>,
    ) -> Result<JsonObject, ProviderError> {
        let result = prepare_owned_capture(frame, include_pixels);
        complete_native_operation(Some(target), true, previous, result, Some(identity))
    }

    fn successful_wake() -> BackgroundWakeOutcome {
        BackgroundWakeOutcome {
            identity_phase: crate::providers::window::WakeIdentityPhase::Readback, identity_matched: Some(true),
            was_minimized: true,
            still_minimized: false,
            foreground_preserved: Some(true),
            cursor_preserved: Some(true),
            applied: true,
            z_order_lowered: true,
            z_order_at_bottom: Some(true),
            z_order_above_shell: None, settled_z_order: (None, None),
            error: None,
        }
    }

    fn owned_desktop_check() -> JsonObject {
        verify_owned_capture_desktop(
            "wcm-isolated-controlled",
            Ok("wcm-isolated-controlled".to_string()),
            Ok("wcm-isolated-controlled".to_string()),
            Ok(false),
        ).unwrap()
    }

    #[test]
    fn owned_wake_desktop_requires_matching_names_and_non_input_readback() {
        for thread_matches in [false, true] {
            for handle_matches in [false, true] {
                for input in [false, true] {
                    let result = verify_owned_capture_desktop(
                        "wcm-isolated-controlled",
                        Ok(if thread_matches { "wcm-isolated-controlled" } else { "other-thread" }.to_string()),
                        Ok(if handle_matches { "wcm-isolated-controlled" } else { "other-handle" }.to_string()),
                        Ok(input),
                    );
                    let passed = thread_matches && handle_matches && !input;
                    let data = if passed {
                        result.unwrap()
                    } else {
                        let error = result.unwrap_err();
                        assert_eq!(error.code, "verification_failed");
                        error.payload
                    };
                    assert_eq!(data["checkPassed"], json!(passed));
                    assert_eq!(data["desktopIsInput"], json!(input));
                    assert_eq!(data["expectedDesktopName"], json!("wcm-isolated-controlled"));
                    assert_eq!(data["queryErrors"]["threadDesktopName"], Value::Null);
                    assert_eq!(data["queryErrors"]["ownedDesktopName"], Value::Null);
                    assert_eq!(data["queryErrors"]["desktopIsInput"], Value::Null);
                }
            }
        }
    }

    #[test]
    fn owned_wake_desktop_query_failures_preserve_partial_samples_and_original_errors() {
        for failed_query in 0..3 {
            let error = ProviderError::new(
                "controlled_desktop_query_failure",
                format!("Original desktop query {failed_query}."),
                json!({"api":"controlled-query","hresult":"0x80070005","nativeError":"original error"})
                    .as_object().unwrap().clone(),
            );
            let failed = verify_owned_capture_desktop(
                "wcm-isolated-controlled",
                if failed_query == 0 { Err(error.clone()) } else { Ok("wcm-isolated-controlled".to_string()) },
                if failed_query == 1 { Err(error.clone()) } else { Ok("wcm-isolated-controlled".to_string()) },
                if failed_query == 2 { Err(error.clone()) } else { Ok(false) },
            ).unwrap_err();
            assert_eq!(failed.code, error.code);
            assert_eq!(failed.message, error.message);
            for key in ["api", "hresult", "nativeError"] {
                assert_eq!(failed.payload.get(key), error.payload.get(key), "{key}");
            }
            assert_eq!(failed.payload["checkPassed"], json!(false));
            for (index, key, sample) in [
                (0, "threadDesktopName", json!("wcm-isolated-controlled")),
                (1, "ownedDesktopName", json!("wcm-isolated-controlled")),
                (2, "desktopIsInput", json!(false)),
            ] {
                assert_eq!(failed.payload[key], if index == failed_query { Value::Null } else { sample });
                assert_eq!(
                    failed.payload["queryErrors"][key],
                    if index == failed_query { json!(error_detail(&error)) } else { Value::Null },
                );
            }
        }
        let first = ProviderError::unavailable("Original thread query failure.");
        let second = ProviderError::unavailable("Original handle query failure.");
        let failed = verify_owned_capture_desktop(
            "wcm-isolated-controlled", Err(first.clone()), Err(second.clone()), Ok(false),
        ).unwrap_err();
        assert_eq!(failed.message, first.message);
        assert_eq!(failed.payload["queryErrors"]["ownedDesktopName"], json!(error_detail(&second)));
        assert_eq!(failed.payload["desktopIsInput"], json!(false));
    }

    #[test]
    fn owned_wake_uses_verified_owner_and_skips_restore_after_lease_expiry() {
        let target = frame_target(42);
        let hwnd = HWND(std::ptr::without_provenance_mut(7));
        let expired = request_owned_wake(&target, hwnd, Instant::now(), |_| unreachable!()).unwrap_err();
        assert_eq!(expired.code, "observation_cancelled");
        assert_eq!(expired.payload["sessionExpired"], true);
        for matched in [None, Some(false)] {
            let wake = request_owned_wake(
                &target, hwnd, Instant::now() + Duration::from_secs(1), |(handle, owner)| {
                    assert_eq!(handle, hwnd);
                    assert_eq!(owner.thread, target.thread_id);
                    assert_eq!(owner.process, target.process_id);
                    BackgroundWakeOutcome {
                        identity_phase: crate::providers::window::WakeIdentityPhase::BeforeWake,
                        identity_matched: matched, was_minimized: false, applied: false,
                        z_order_lowered: false, z_order_at_bottom: None,
                        ..successful_wake()
                    }
                },
            ).unwrap();
            assert!(!owned_wake_boundary_confirmed(&wake));
            let error = finish_owned_capture(
                Err(ProviderError::unavailable("Unconfirmed owner")), MinimizedStrategy::BackgroundWake,
                Some(true), Some(false), SessionObservation::default(), Some(wake), false,
            ).unwrap_err();
            assert_eq!(error.payload["wakeTargetIdentityMatched"], json!(matched));
            assert_eq!(error.payload["wakeTargetIdentityPhase"], "before_wake");
            assert_eq!(error.payload["windowMinimizedAfter"], Value::Null);
            for key in ["minimizedWakeAttempted", "zOrderLowered", "captureAttempted", "dispatched", "backgroundSafe"] {
                assert_eq!(error.payload[key], false, "{key}");
            }
        }
    }

    #[test]
    fn owned_wake_settling_rejects_placement_loss_and_reminimization_before_capture() {
        for (minimized, bottom, admitted) in [
            (true, Some(true), false), (false, Some(false), false),
            (false, None, false), (false, Some(true), true),
        ] {
            let wake = BackgroundWakeOutcome {
                identity_phase: crate::providers::window::WakeIdentityPhase::AfterSettle,
                settled_z_order: (bottom, None), still_minimized: minimized,
                foreground_preserved: None, ..successful_wake()
            };
            let admission = require_owned_wake_boundary(&wake);
            assert_eq!(admission.is_ok(), admitted);
            assert!(!wake.safe_to_continue());
            if admitted { continue; }
            let failed = finish_owned_capture(
                Err(admission.unwrap_err()), MinimizedStrategy::BackgroundWake,
                Some(true), Some(minimized), SessionObservation::default(), Some(wake), false,
            ).unwrap_err();
            let last = last_operation(&failed.payload, Some(&failed.code));
            for data in [&failed.payload, &last] {
                assert_eq!(data["wakeZOrderBoundary"], "absolute_bottom");
                assert_eq!(data["wakeSettledZOrder"]["atBottom"], json!(bottom));
                assert_eq!(data["wakeSettledMinimized"], minimized);
                assert_eq!(data["minimizedWakeApplied"], true);
                assert_eq!(data["windowStateChanged"], !minimized);
                assert_eq!(data["captureAttempted"], false);
                assert_eq!(data["dispatched"], false);
            }
        }
    }

    #[test]
    fn owned_wake_blocks_changed_cursor_without_treating_missing_samples_as_safe() {
        for cursor_preserved in [Some(false), None, Some(true)] {
            let wake = BackgroundWakeOutcome { cursor_preserved, ..successful_wake() };
            assert_eq!(owned_wake_boundary_confirmed(&wake), cursor_preserved != Some(false));
            assert_eq!(wake.safe_to_continue(), cursor_preserved == Some(true));
        }
    }

    #[test]
    fn owned_wake_boundary_keeps_geometry_and_known_foreground_change_guards() {
        for foreground in [None, Some(false), Some(true)] {
            for (at_bottom, above_shell, confirmed) in [
                (Some(true), None, true),
                (Some(false), Some(true), true),
                (Some(false), Some(false), false),
                (Some(false), None, false),
                (None, Some(true), false),
                (None, None, false),
            ] {
                for lowered in [false, true] {
                    for minimized in [false, true] {
                        let wake = BackgroundWakeOutcome {
                            foreground_preserved: foreground,
                            still_minimized: minimized,
                            z_order_lowered: lowered,
                            z_order_at_bottom: at_bottom,
                            z_order_above_shell: above_shell,
                            ..successful_wake()
                        };
                        assert_eq!(
                            owned_wake_boundary_confirmed(&wake),
                            confirmed && lowered && !minimized && foreground != Some(false),
                        );
                        assert_eq!(
                            wake.safe_to_continue(),
                            confirmed && lowered && !minimized && foreground == Some(true),
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn owned_wake_capture_admission_preserves_unknown_session_and_observed_frame() {
        let wake = BackgroundWakeOutcome { foreground_preserved: None, ..successful_wake() };
        assert!(owned_wake_boundary_confirmed(&wake));
        assert!(!wake.safe_to_continue());
        let result = finish_owned_capture(
            prepare_owned_capture(frame_fixture(1, 1, vec![20, 200, 20, 255]), true),
            MinimizedStrategy::BackgroundWake, Some(true), Some(false),
            SessionObservation::default(), Some(wake), true,
        );
        let check = owned_desktop_check();
        let checks = json!({"beforeWake":check,"beforeCapture":check,"afterOperation":check})
            .as_object().unwrap().clone();
        let result = finish_owned_wake_capture_policy(result, true, Some(true), checks.clone(), Some(Ok(())));
        let captured = complete_native_operation(
            Some(&frame_target(1)), true, &mut VecDeque::new(), result, Some(Ok(HWND::default())),
        ).unwrap();
        assert_eq!(captured["wakeCapturePolicy"], json!("owned_non_input_desktop"));
        assert_eq!(captured["wakeCaptureAdmitted"], json!(true));
        assert_eq!(captured["ownedWakeDesktopChecks"], json!(checks));
        for key in ["wakeForegroundPreserved", "foregroundPreserved", "cursorPreserved"] {
            assert_eq!(captured[key], Value::Null, "{key}");
        }
        assert_eq!(captured["backgroundSafe"], json!(false));
        assert_eq!(captured["captureReliable"], json!(true));
        assert_eq!(captured["captureOutputDelivered"], json!(true));
        assert_eq!(captured["captureProduced"], json!(true));
        assert!(captured["pngBase64"].is_string());
        assert_eq!(captured["windowStateChanged"], json!(true));
        assert_eq!(captured["observationStatus"], json!("baseline_established"));
        assert_eq!(captured["visualChangeObserved"], Value::Null);
        assert_eq!(captured["dispatchPrimitiveAttempts"], json!(0));
    }

    #[test]
    fn owned_wake_late_desktop_failure_withdraws_output_and_resets_only_its_baseline() {
        let target = frame_target(1);
        let other = frame_target(2);
        for original_code in [None, Some("png_encode_failed")] {
            for query_failed in [false, true] {
                let mut previous = VecDeque::new();
                for window in [&target, &other] {
                    completed_frame(window, &mut previous, frame_fixture(1, 1, vec![255, 0, 0, 255]),
                        false, Ok(HWND::default())).unwrap();
                }
                let mut prepared = finish_owned_capture(
                    prepare_owned_capture(frame_fixture(1, 1, vec![20, 200, 20, 255]), true),
                    MinimizedStrategy::BackgroundWake, Some(true), Some(false),
                    SessionObservation::default(),
                    Some(BackgroundWakeOutcome { foreground_preserved: None, ..successful_wake() }),
                    true,
                ).unwrap();
                let result = if let Some(code) = original_code {
                    prepared.remove("pngBase64");
                    Err(ProviderError::new(code, "Original frame failure.", prepared))
                } else {
                    Ok(prepared)
                };
                let post = verify_owned_capture_desktop(
                    "wcm-isolated-controlled",
                    Ok("wcm-isolated-controlled".to_string()),
                    Ok("wcm-isolated-controlled".to_string()),
                    if query_failed {
                        Err(ProviderError::unavailable("Original non-input desktop query failure."))
                    } else {
                        Ok(true)
                    },
                ).unwrap_err();
                let check = owned_desktop_check();
                let checks = json!({
                    "beforeWake":check,"beforeCapture":check,"afterOperation":post.payload,
                }).as_object().unwrap().clone();
                let result = finish_owned_wake_capture_policy(
                    result, true, Some(true), checks, Some(Err(post.clone())),
                );
                let failed = complete_native_operation(
                    Some(&target), true, &mut previous, result, Some(Ok(HWND::default())),
                ).unwrap_err();
                assert_eq!(failed.code, original_code.unwrap_or(&post.code));
                assert_eq!(failed.message, if original_code.is_some() { "Original frame failure." } else { &post.message });
                assert_eq!(failed.payload["wakeCaptureAdmitted"], json!(true));
                assert_eq!(failed.payload["ownedWakeDesktopChecks"]["afterOperation"]["checkPassed"], json!(false));
                assert_eq!(failed.payload["captureProduced"], json!(true));
                assert_eq!(failed.payload["captureFrameReadbackCompleted"], json!(true));
                assert_eq!(failed.payload["minimizedWakeApplied"], json!(true));
                assert_eq!(failed.payload["windowStateChanged"], json!(true));
                assert_eq!(failed.payload["wakeForegroundPreserved"], Value::Null);
                assert_eq!(failed.payload["captureReliable"], json!(false));
                assert_eq!(failed.payload["captureOutputDelivered"], json!(false));
                assert_eq!(failed.payload["backgroundSafe"], json!(false));
                assert!(!failed.payload.contains_key("pngBase64"));
                assert_eq!(failed.payload["baselineReset"], json!(true));
                assert_eq!(failed.payload["visualChangeObserved"], Value::Null);
                assert_eq!(failed.payload["observationCompleted"], json!(false));
                assert_eq!(previous.len(), 1);
                assert_eq!(previous[0].0, owned_frame_key(&other));
            }
        }
    }

    fn woken_capture(
        result: Result<JsonObject, ProviderError>,
    ) -> Result<JsonObject, ProviderError> {
        finish_owned_capture(
            result,
            MinimizedStrategy::BackgroundWake,
            Some(true),
            Some(false),
            SessionObservation {
                foreground_preserved: Some(true),
                cursor_preserved: Some(true),
            },
            Some(successful_wake()),
            true,
        )
    }

    #[test]
    fn owned_capture_wake_failure_keeps_applied_restore_and_final_state() {
        let target = frame_target(1);
        for (at_bottom, above_shell, boundary) in [
            (Some(true), None, "absolute_bottom"),
            (Some(false), Some(true), "immediate_shell_predecessor"),
        ] {
            for (after, expected_change) in [
                (Some(false), json!(true)),
                (Some(true), json!(false)),
                (None, serde_json::Value::Null),
            ] {
                let mut previous = VecDeque::new();
                completed_frame(
                    &target,
                    &mut previous,
                    frame_fixture(1, 1, vec![255, 0, 0, 255]),
                    false,
                    Ok(HWND::default()),
                )
                .unwrap();
                let wake = BackgroundWakeOutcome {
                    foreground_preserved: None,
                    z_order_at_bottom: at_bottom,
                    z_order_above_shell: above_shell,
                    ..successful_wake()
                };
                assert!(!wake.safe_to_continue());
                let result = finish_owned_capture(
                    Err(ProviderError::new(
                        "provider_unavailable",
                        "Controlled unknown foreground after restore.",
                        json!({"backgroundSafe":false,"degradedReason":"minimized_wake_failed"})
                            .as_object()
                            .cloned()
                            .unwrap(),
                    )),
                    MinimizedStrategy::BackgroundWake,
                    Some(true),
                    after,
                    SessionObservation {
                        foreground_preserved: Some(true),
                        cursor_preserved: Some(true),
                    },
                    Some(wake),
                    false,
                );
                let failed = complete_native_operation(
                    Some(&target),
                    true,
                    &mut previous,
                    result,
                    Some(Ok(HWND::default())),
                )
                .unwrap_err();
                assert_eq!(
                    failed.payload["minimizedStrategy"],
                    json!("background_wake")
                );
                assert_eq!(failed.payload["minimizedWakeAttempted"], json!(true));
                assert_eq!(failed.payload["minimizedWakeApplied"], json!(true));
                assert_eq!(failed.payload["wokeFromMinimized"], json!(true));
                assert_eq!(failed.payload["zOrderLowered"], json!(true));
                assert_eq!(failed.payload["wakeZOrderAtBottom"], json!(at_bottom));
                assert_eq!(failed.payload["wakeZOrderAboveShell"], json!(above_shell));
                assert_eq!(failed.payload["wakeZOrderBoundary"], json!(boundary));
                assert_eq!(
                    failed.payload["wakeZOrderObservationScope"],
                    json!("non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot"),
                );
                assert_eq!(
                    failed.payload["wakeForegroundPreserved"],
                    serde_json::Value::Null
                );
                assert_eq!(failed.payload["windowMinimizedBefore"], json!(true));
                assert_eq!(failed.payload["windowMinimizedAfter"], json!(after));
                assert_eq!(failed.payload["windowStateChanged"], expected_change);
                assert_eq!(failed.payload["captureAttempted"], json!(false));
                assert_eq!(failed.payload["captureProduced"], json!(false));
                assert_eq!(failed.payload["captureReliable"], json!(false));
                assert_eq!(failed.payload["backgroundSafe"], json!(false));
                assert_eq!(failed.payload["dispatched"], json!(false));
                assert_eq!(failed.payload["dispatchPrimitiveAttempts"], json!(0));
                assert_eq!(failed.payload["dispatchPrimitiveAcknowledgements"], json!(0));
                assert_eq!(failed.payload["baselineReset"], json!(true));
                assert_eq!(failed.payload["observationStatus"], json!("unavailable"));
                assert_eq!(
                    failed.payload["visualChangeObserved"],
                    serde_json::Value::Null
                );
                assert!(previous.is_empty());
            }
        }
    }

    #[test]
    fn owned_capture_lease_and_late_failure_preserve_wake_diagnostics() {
        let expired =
            check_owned_capture_lease(Instant::now() - Duration::from_millis(1)).unwrap_err();
        assert_eq!(expired.code, "observation_cancelled");
        assert_eq!(expired.payload["sessionExpired"], json!(true));
        check_owned_capture_lease(Instant::now() + Duration::from_secs(1)).unwrap();
        let not_woken = finish_owned_capture(
            Err(ProviderError::new(
                expired.code.clone(),
                expired.message.clone(),
                expired.payload.clone(),
            )),
            MinimizedStrategy::BackgroundWake,
            Some(true),
            Some(true),
            SessionObservation::default(),
            None,
            false,
        )
        .unwrap_err();
        assert_eq!(not_woken.code, "observation_cancelled");
        assert_eq!(not_woken.payload["minimizedWakeAttempted"], json!(false));
        assert_eq!(not_woken.payload["minimizedWakeApplied"], json!(false));
        assert_eq!(not_woken.payload["wakeZOrderAtBottom"], serde_json::Value::Null);
        assert_eq!(not_woken.payload["wakeZOrderAboveShell"], serde_json::Value::Null);
        assert_eq!(not_woken.payload["wakeZOrderBoundary"], json!("unconfirmed"));
        assert_eq!(
            not_woken.payload["wakeZOrderObservationScope"],
            json!("non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot"),
        );
        assert_eq!(not_woken.payload["windowStateChanged"], json!(false));
        assert_eq!(not_woken.payload["captureAttempted"], json!(false));
        assert_eq!(not_woken.payload.get("captureFrameReadbackCompleted"), Some(&json!(false)));
        assert_eq!(not_woken.payload.get("captureOutputDelivered"), Some(&json!(false)));
        assert_eq!(not_woken.payload.get("printWindowFallbackAttempted"), Some(&json!(false)));
        assert_eq!(not_woken.payload["dispatched"], json!(false));
        let cancelled = finish_owned_capture(
            Err(expired),
            MinimizedStrategy::BackgroundWake,
            Some(true),
            Some(false),
            SessionObservation::default(),
            Some(successful_wake()),
            false,
        )
        .unwrap_err();
        assert_eq!(cancelled.payload["minimizedWakeApplied"], json!(true));
        assert_eq!(cancelled.payload["wakeZOrderAboveShell"], serde_json::Value::Null);
        assert_eq!(cancelled.payload["wakeZOrderBoundary"], json!("absolute_bottom"));
        assert_eq!(cancelled.payload["windowStateChanged"], json!(true));
        assert_eq!(cancelled.code, "observation_cancelled");
        assert_eq!(cancelled.payload.get("captureFrameReadbackCompleted"), Some(&json!(false)));
        assert_eq!(cancelled.payload.get("captureOutputDelivered"), Some(&json!(false)));
        assert_eq!(cancelled.payload.get("printWindowFallbackAttempted"), Some(&json!(false)));
        for (at_bottom, above_shell, boundary) in [
            (Some(true), None, "absolute_bottom"),
            (Some(false), Some(true), "immediate_shell_predecessor"),
        ] {
            let wake = BackgroundWakeOutcome {
                z_order_lowered: false,
                z_order_at_bottom: at_bottom,
                z_order_above_shell: above_shell,
                error: Some("Controlled Z-order rejection.".to_string()),
                ..successful_wake()
            };
            assert!(!wake.safe_to_continue());
            let failed = finish_owned_capture(
                Err(ProviderError::new(
                    "provider_unavailable",
                    "Controlled Z-order failure after restore.",
                    json!({"backgroundSafe":false,"degradedReason":"minimized_wake_failed"})
                        .as_object()
                        .cloned()
                        .unwrap(),
                )),
                MinimizedStrategy::BackgroundWake,
                Some(true),
                Some(false),
                SessionObservation::default(),
                Some(wake),
                false,
            )
            .unwrap_err();
            assert_eq!(
                failed.payload["wakeError"],
                json!("Controlled Z-order rejection.")
            );
            assert_eq!(failed.payload["minimizedWakeApplied"], json!(true));
            assert_eq!(failed.payload["zOrderLowered"], json!(false));
            assert_eq!(failed.payload["wakeZOrderAtBottom"], json!(at_bottom));
            assert_eq!(failed.payload["wakeZOrderAboveShell"], json!(above_shell));
            assert_eq!(failed.payload["wakeZOrderBoundary"], json!(boundary));
            assert_eq!(failed.payload["windowStateChanged"], json!(true));
            assert_eq!(failed.payload["backgroundSafe"], json!(false));
            assert_eq!(failed.payload["captureAttempted"], json!(false));
            assert_eq!(failed.payload["captureProduced"], json!(false));
            assert_eq!(failed.payload.get("captureFrameReadbackCompleted"), Some(&json!(false)));
            assert_eq!(failed.payload.get("captureOutputDelivered"), Some(&json!(false)));
            assert_eq!(failed.payload.get("printWindowFallbackAttempted"), Some(&json!(false)));
            assert_eq!(failed.payload["dispatched"], json!(false));
            assert_eq!(failed.payload["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(failed.code, "provider_unavailable");
            let relayed = finish_worker_reply(
                JsonObject::new(),
                WireReply::from_result("controlled-wake-rejection".to_string(), Err(failed)),
                true,
            )
            .unwrap_err();
            let recorded = super::super::last_operation(&relayed.payload, Some(&relayed.code));
            for key in [
                "captureFrameReadbackCompleted",
                "captureOutputDelivered",
                "printWindowFallbackAttempted",
            ] {
                assert_eq!(relayed.payload.get(key), Some(&json!(false)), "{key}");
                assert_eq!(relayed.payload["workerResult"].get(key), Some(&json!(false)), "{key}");
                assert_eq!(recorded.get(key), Some(&json!(false)), "{key}");
            }
            assert_eq!(relayed.payload["minimizedWakeApplied"], json!(true));
            assert_eq!(relayed.payload["windowStateChanged"], json!(true));
        }
    }

    #[test]
    fn owned_capture_worker_identity_loss_survives_relay_and_last_operation() {
        for (produced, phase) in [(false, "worker_before_capture"), (true, "worker_after_readback")] {
            let mut error = crate::providers::screenshot::worker_identity_error(Some(false), produced);
            error.payload.insert("printWindowFallbackAttempted".into(), json!(true));
            let failed = finish_owned_capture(
                Err(error), MinimizedStrategy::ReportOnly, Some(false), Some(false),
                SessionObservation::default(), None, true,
            );
            let result = complete_native_operation(
                Some(&frame_target(1)), true, &mut VecDeque::new(), failed, Some(Ok(HWND::default())),
            );
            let relayed = finish_worker_reply(
                JsonObject::new(), WireReply::from_result("controlled-worker-loss".into(), result), true,
            ).unwrap_err();
            assert_eq!(relayed.code, "target_not_found");
            let recorded = super::super::last_operation(&relayed.payload, Some(&relayed.code));
            for view in [&relayed.payload, &recorded] {
                assert_eq!(view["visualTargetIdentityPhase"], phase);
                assert_eq!(view["captureProduced"], produced);
                assert_eq!(view["captureFrameReadbackCompleted"], produced);
                assert_eq!(view["captureOutputDelivered"], false);
                assert_eq!(view["visualTargetIdentityMatched"], false);
                assert_eq!(view["captureRoute"], "print-window");
                assert_eq!(view["printWindowFallbackAttempted"], true);
                assert_eq!(view["windowMinimizedAfter"], Value::Null);
                assert_eq!(view["windowStateChanged"], Value::Null);
            }
        }
    }

    #[test]
    fn owned_capture_started_failure_preserves_unknown_substages_in_relay() {
        for marker in [None, Some(serde_json::Value::Null)] {
            let mut payload = JsonObject::new();
            for key in [
                "captureFrameReadbackCompleted",
                "captureOutputDelivered",
                "printWindowFallbackAttempted",
            ] {
                if let Some(value) = &marker {
                    payload.insert(key.to_string(), value.clone());
                }
            }
            let failed = finish_owned_capture(
                Err(ProviderError::new(
                    "provider_unavailable",
                    "Controlled native capture outcome unavailable.",
                    payload,
                )),
                MinimizedStrategy::ReportOnly,
                Some(false),
                Some(false),
                SessionObservation::default(),
                None,
                true,
            )
            .unwrap_err();
            assert_eq!(failed.payload["captureAttempted"], json!(true));
            let failed = complete_native_operation(
                Some(&frame_target(1)),
                true,
                &mut VecDeque::new(),
                Err(failed),
                Some(Ok(HWND::default())),
            )
            .unwrap_err();
            let relayed = finish_worker_reply(
                JsonObject::new(),
                WireReply::from_result("controlled-capture-unknown".to_string(), Err(failed)),
                true,
            )
            .unwrap_err();
            assert_eq!(relayed.code, "provider_unavailable");
            assert_eq!(relayed.message, "Controlled native capture outcome unavailable.");
            let recorded = super::super::last_operation(&relayed.payload, Some(&relayed.code));
            for key in [
                "captureFrameReadbackCompleted",
                "captureOutputDelivered",
                "printWindowFallbackAttempted",
            ] {
                assert_eq!(relayed.payload.get(key), marker.as_ref(), "{key}");
                assert_eq!(relayed.payload["workerResult"].get(key), marker.as_ref(), "{key}");
                assert_eq!(recorded.get(key), marker.as_ref(), "{key}");
            }
        }
    }

    #[test]
    fn owned_capture_keeps_unconfirmed_z_order_unsafe_even_when_host_is_preserved() {
        for (observed, above_shell) in [
            (None, None),
            (None, Some(false)),
            (None, Some(true)),
            (Some(false), None),
            (Some(false), Some(false)),
        ] {
            let wake = BackgroundWakeOutcome {
                z_order_at_bottom: observed,
                z_order_above_shell: above_shell,
                ..successful_wake()
            };
            assert!(!wake.safe_to_continue());
            let result = finish_owned_capture(
                Err(ProviderError::new(
                    "provider_unavailable",
                    "Controlled unconfirmed bottom placement after restore.",
                    json!({"backgroundSafe":false,"degradedReason":"minimized_wake_failed"})
                        .as_object()
                        .cloned()
                        .unwrap(),
                )),
                MinimizedStrategy::BackgroundWake,
                Some(true),
                Some(false),
                SessionObservation {
                    foreground_preserved: Some(true),
                    cursor_preserved: Some(true),
                },
                Some(wake),
                false,
            )
            .unwrap_err();
            assert_eq!(result.payload["zOrderLowered"], json!(true));
            assert_eq!(result.payload["wakeZOrderAtBottom"], json!(observed));
            assert_eq!(result.payload["wakeZOrderAboveShell"], json!(above_shell));
            assert_eq!(result.payload["wakeZOrderBoundary"], json!("unconfirmed"));
            assert_eq!(
                result.payload["wakeZOrderObservationScope"],
                json!("non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot"),
            );
            assert_eq!(result.payload["minimizedWakeApplied"], json!(true));
            assert_eq!(result.payload["windowStateChanged"], json!(true));
            assert_eq!(result.payload["backgroundSafe"], json!(false));
            assert_eq!(result.payload["foregroundPreserved"], json!(true));
            assert_eq!(result.payload["cursorPreserved"], json!(true));
            assert_eq!(result.payload["captureAttempted"], json!(false));
            assert_eq!(result.payload["captureProduced"], json!(false));
            assert_eq!(result.payload["dispatched"], json!(false));
            assert_eq!(result.payload["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(result.payload["dispatchPrimitiveAcknowledgements"], json!(0));
            assert_eq!(result.payload["partialDispatchPossible"], json!(false));
        }
    }

    #[test]
    fn owned_capture_success_retains_budgeted_frame_and_wake_observation() {
        let mut frame = frame_fixture(1, 1, vec![255, 0, 0, 255]);
        frame.session_observation = SessionObservation {
            foreground_preserved: Some(true),
            cursor_preserved: Some(true),
        };
        let prepared = prepare_owned_capture(frame, false).unwrap();
        for (at_bottom, above_shell, boundary) in [
            (Some(true), None, "absolute_bottom"),
            (Some(false), Some(true), "immediate_shell_predecessor"),
        ] {
            let wake = BackgroundWakeOutcome {
                z_order_at_bottom: at_bottom,
                z_order_above_shell: above_shell,
                ..successful_wake()
            };
            assert!(wake.safe_to_continue());
            let captured = finish_owned_capture(
                Ok(prepared.clone()),
                MinimizedStrategy::BackgroundWake,
                Some(true),
                Some(false),
                SessionObservation {
                    foreground_preserved: Some(true),
                    cursor_preserved: Some(true),
                },
                Some(wake),
                true,
            );
            let captured = complete_native_operation(
                Some(&frame_target(1)),
                true,
                &mut VecDeque::new(),
                captured,
                Some(Ok(HWND::default())),
            )
            .unwrap();
            assert_eq!(captured["captureReliable"], json!(true));
            assert_eq!(captured["captureProduced"], json!(true));
            assert_eq!(captured["captureFrameByteCount"], json!(4));
            assert_eq!(captured["captureFrameByteBudget"], json!(MAX_FRAME_BYTES));
            assert_eq!(captured["minimizedWakeApplied"], json!(true));
            assert_eq!(captured["wakeZOrderAtBottom"], json!(at_bottom));
            assert_eq!(captured["wakeZOrderAboveShell"], json!(above_shell));
            assert_eq!(captured["wakeZOrderBoundary"], json!(boundary));
            assert_eq!(
                captured["wakeZOrderObservationScope"],
                json!("non_topmost_top_level_absolute_or_immediate_shell_neighbor_snapshot"),
            );
            assert_eq!(captured["windowStateChanged"], json!(true));
            assert_eq!(captured["backgroundSafe"], json!(true));
            assert_eq!(captured["dispatchPrimitiveAttempts"], json!(0));
            assert_eq!(captured["captureRoute"], json!("controlled-frame"));
            assert_eq!(captured["observationCompleted"], json!(true));
            assert_eq!(captured["observationStatus"], json!("baseline_established"));
        }
    }

    #[test]
    fn owned_capture_png_failure_resets_only_its_target_baseline() {
        let target = frame_target(1);
        let other = frame_target(2);
        let mut previous = VecDeque::new();
        for target in [&target, &other] {
            completed_frame(
                target,
                &mut previous,
                frame_fixture(1, 1, vec![255, 0, 0, 255]),
                false,
                Ok(HWND::default()),
            )
            .unwrap();
        }
        // Exercise the real 16 MiB PNG cap with a valid synthetic 32 MiB
        // opaque RGBA plane; no native window or memory-pressure load is used.
        let (width, height) = (4096, 2048);
        let mut rgba = vec![0; width * height * 4];
        let mut state = 0x1234_5678u32;
        for pixel in rgba.as_chunks_mut::<4>().0 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            pixel.copy_from_slice(&state.to_le_bytes());
            pixel[3] = 255;
        }
        let changed = frame_fixture(width as u32, height as u32, rgba);
        let failed = complete_native_operation(
            Some(&target),
            true,
            &mut previous,
            woken_capture(prepare_owned_capture(changed.clone(), true)),
            Some(Ok(HWND::default())),
        )
        .unwrap_err();
        assert_eq!(failed.code, "budget_exceeded");
        assert_eq!(failed.payload["pngEncodingCompleted"], json!(false));
        let relayed = finish_worker_reply(
            JsonObject::new(),
            WireReply::from_result("controlled-png-budget".to_string(), Err(failed)),
            true,
        )
        .unwrap_err();
        let recorded = super::super::last_operation(&relayed.payload, Some(&relayed.code));
        for receipt in [
            relayed.payload["workerResult"].as_object().unwrap(),
            &relayed.payload,
            &recorded,
        ] {
            assert!(!receipt.contains_key("pngBase64"));
            assert_eq!(receipt["captureFrameReadbackCompleted"], true);
            assert_eq!(receipt["captureOutputDelivered"], false);
            assert_eq!(receipt["captureReliable"], true);
            assert_eq!(receipt["minimizedWakeApplied"], true);
            assert_eq!(receipt["windowStateChanged"], true);
            assert_eq!(receipt["baselineReset"], true);
            assert_eq!(receipt["visualChangeObserved"], serde_json::Value::Null);
            assert_eq!(receipt["observationCompleted"], false);
        }
        assert!(
            !previous
                .iter()
                .any(|(key, _)| key == &owned_frame_key(&target))
        );
        assert!(
            previous
                .iter()
                .any(|(key, _)| key == &owned_frame_key(&other))
        );
        let recovered = completed_frame(
            &target,
            &mut previous,
            changed.clone(),
            false,
            Ok(HWND::default()),
        )
        .unwrap();
        assert_eq!(recovered["visualChangeObserved"], serde_json::Value::Null);
        assert_eq!(
            recovered["observationStatus"],
            json!("baseline_established")
        );
        let stable =
            completed_frame(&target, &mut previous, changed, false, Ok(HWND::default())).unwrap();
        assert_eq!(stable["visualChangeObserved"], json!(false));
    }

    #[test]
    fn owned_capture_missing_target_reports_zero_attempts_without_resetting_history() {
        let history = VecDeque::from([1, 2].map(|id| (
            owned_frame_key(&frame_target(id)),
            OwnedFrameBaseline { route: "controlled-frame".to_string(), hash: format!("frame-{id}"), composed_100ns: None },
        )));
        for capturing in [true, false] {
            let mut previous = history.clone();
            let failed = complete_native_operation(
                None,
                capturing,
                &mut previous,
                Err(ProviderError::new(
                    "validation_failed",
                    "Native worker requires an owned window identity.",
                    json!({
                        "dispatched":false, "dispatchPrimitiveAttempts":0,
                        "dispatchPrimitiveAcknowledgements":0, "partialDispatchPossible":false,
                        "originalDiagnostic":"retained",
                    })
                    .as_object()
                    .cloned()
                    .unwrap(),
                )),
                None,
            )
            .unwrap_err();
            assert_eq!(failed.code, "validation_failed");
            assert_eq!(failed.message, "Native worker requires an owned window identity.");
            assert_eq!(failed.payload["originalDiagnostic"], json!("retained"));
            assert_eq!(previous, history);
            let relayed = finish_worker_reply(
                JsonObject::new(),
                WireReply::from_result("controlled-missing-target-rejection".to_string(), Err(failed)),
                capturing,
            )
            .unwrap_err();
            let recorded = super::super::last_operation(&relayed.payload, Some(&relayed.code));
            let native = relayed.payload["workerResult"].as_object().unwrap();
            for data in [native, &relayed.payload, &recorded] {
                for key in [
                    "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
                    "captureOutputDelivered", "printWindowFallbackAttempted", "captureReliable",
                ] {
                    if capturing {
                        assert_eq!(data.get(key), Some(&json!(false)), "{key}");
                    } else {
                        assert!(!data.contains_key(key), "{key}");
                    }
                }
                if capturing {
                    assert_eq!(data.get("captureRoute"), Some(&json!("none")));
                } else {
                    assert!(!data.contains_key("captureRoute"));
                }
                for key in [
                    "preDispatchWindowIdentityVerified", "postDispatchWindowIdentityVerified",
                    "postDispatchWindowIdentityFailure", "baselineReset", "frameHash",
                    "observationCompleted", "observationStatus", "visualChangeObserved",
                    "pngBase64", "pngEncodingCompleted", "captureFrameDimensions",
                    "captureFrameByteCount", "windowMinimizedBefore", "windowMinimizedAfter",
                    "minimizedWakeApplied", "windowStateChanged",
                ] {
                    assert!(!data.contains_key(key), "{key}");
                }
            }
            assert_eq!(relayed.code, "validation_failed");
            assert_eq!(relayed.message, "Native worker requires an owned window identity.");
            assert_eq!(recorded["errorCode"], json!("validation_failed"));
            for data in [&relayed.payload, &recorded] {
                assert_eq!(data.get("workerRequestSubmitted"), Some(&json!(true)));
                assert_eq!(data.get("workerRequestCompleted"), Some(&json!(true)));
                if capturing {
                    assert_eq!(data.get("workerCaptureObservationStage"), Some(&json!("reply_received")));
                } else {
                    assert!(!data.contains_key("workerCaptureObservationStage"));
                }
            }
            assert_eq!(relayed.payload["verified"], json!(false));
            assert!(!relayed.payload.contains_key("foregroundPreserved"));
            assert!(!relayed.payload.contains_key("cursorPreserved"));
        }
    }

    #[test]
    fn owned_capture_pre_dispatch_rejection_reports_zero_attempts_through_relay() {
        for (code, pre_identity) in [
            ("stale_target", Some(false)),
            ("observation_cancelled", None),
        ] {
            let target = frame_target(1);
            let other = frame_target(2);
            let mut previous = VecDeque::new();
            let frame = frame_fixture(1, 1, vec![255, 0, 0, 255]);
            for target in [&target, &other] {
                completed_frame(
                    target, &mut previous, frame.clone(), false, Ok(HWND::default()),
                )
                .unwrap();
            }
            let mut payload = json!({
                "dispatched":false, "dispatchPrimitiveAttempts":0,
                "dispatchPrimitiveAcknowledgements":0, "partialDispatchPossible":false,
                "originalDiagnostic":"retained",
            })
            .as_object()
            .cloned()
            .unwrap();
            if let Some(value) = pre_identity {
                payload.insert("preDispatchWindowIdentityVerified".to_string(), json!(value));
            }
            let failed = complete_native_operation(
                Some(&target),
                true,
                &mut previous,
                Err(ProviderError::new(code, "Controlled pre-executor rejection.", payload)),
                None,
            )
            .unwrap_err();
            assert_eq!(failed.code, code);
            assert_eq!(failed.message, "Controlled pre-executor rejection.");
            assert_eq!(failed.payload["originalDiagnostic"], json!("retained"));
            assert_eq!(failed.payload["baselineReset"], json!(true));
            assert_eq!(previous.len(), 1);
            assert_eq!(previous[0].0, owned_frame_key(&other));
            let relayed = finish_worker_reply(
                json!({
                    "foregroundPreserved":true, "cursorPreserved":true,
                    "sessionObservationReason":"parent_sample", "backgroundSafe":false,
                })
                .as_object()
                .cloned()
                .unwrap(),
                WireReply::from_result("controlled-pre-executor-rejection".to_string(), Err(failed)),
                true,
            )
            .unwrap_err();
            let recorded = super::super::last_operation(&relayed.payload, Some(&relayed.code));
            for data in [&relayed.payload, &recorded] {
                for key in [
                    "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
                    "captureOutputDelivered", "printWindowFallbackAttempted", "captureReliable",
                ] {
                    assert_eq!(data.get(key), Some(&json!(false)), "{key}: {code}");
                    assert_eq!(relayed.payload["workerResult"].get(key), Some(&json!(false)), "{key}: {code}");
                }
                assert_eq!(data.get("captureRoute"), Some(&json!("none")));
                assert_eq!(data.get("workerRequestSubmitted"), Some(&json!(true)));
                assert_eq!(data.get("workerRequestCompleted"), Some(&json!(true)));
                assert_eq!(data.get("workerCaptureObservationStage"), Some(&json!("reply_received")));
                assert_eq!(data.get("observationStatus"), Some(&json!("unavailable")));
                assert_eq!(data.get("observationCompleted"), Some(&json!(false)));
                assert_eq!(data.get("visualChangeObserved"), Some(&serde_json::Value::Null));
                assert_eq!(
                    data.get("preDispatchWindowIdentityVerified"), pre_identity.map(|value| json!(value)).as_ref(),
                );
                for key in [
                    "postDispatchWindowIdentityVerified", "postDispatchWindowIdentityFailure",
                    "pngBase64", "pngEncodingCompleted", "captureFrameDimensions",
                    "captureFrameByteCount", "windowMinimizedBefore", "windowMinimizedAfter",
                    "minimizedWakeApplied", "windowStateChanged",
                ] {
                    assert!(!data.contains_key(key), "{key}: {code}");
                    assert!(relayed.payload["workerResult"].get(key).is_none(), "{key}: {code}");
                }
            }
            assert_eq!(relayed.code, code);
            assert_eq!(relayed.message, "Controlled pre-executor rejection.");
            assert_eq!(recorded["errorCode"], json!(code));
            assert_eq!(relayed.payload["foregroundPreserved"], json!(true));
            assert_eq!(relayed.payload["cursorPreserved"], json!(true));
            assert_eq!(relayed.payload["sessionObservationReason"], json!("parent_sample"));
            assert_eq!(relayed.payload["backgroundSafe"], json!(false));
            assert_eq!(relayed.payload["verified"], json!(false));
            assert!(relayed.payload["workerResult"].get("foregroundPreserved").is_none());
            let other_stable = completed_frame(
                &other, &mut previous, frame.clone(), false, Ok(HWND::default()),
            )
            .unwrap();
            assert_eq!(other_stable["observationStatus"], json!("no_change_observed"));
            let recovered = completed_frame(
                &target, &mut previous, frame, false, Ok(HWND::default()),
            )
            .unwrap();
            assert_eq!(recovered["observationStatus"], json!("baseline_established"));
            assert_eq!(recovered["visualChangeObserved"], serde_json::Value::Null);
        }
    }

    #[test]
    fn owned_capture_post_identity_failure_resets_baseline_and_discards_pixels() {
        let target = frame_target(1);
        let hwnd = HWND(std::ptr::without_provenance_mut(1));
        let mut previous = VecDeque::new();
        completed_frame(
            &target,
            &mut previous,
            frame_fixture(1, 1, vec![255, 0, 0, 255]),
            false,
            same_window(hwnd, hwnd),
        )
        .unwrap();
        let changed = frame_fixture(1, 1, vec![0, 255, 0, 255]);
        let failed = complete_native_operation(
            Some(&target),
            true,
            &mut previous,
            woken_capture(prepare_owned_capture(changed.clone(), true)),
            Some(same_window(hwnd, HWND(std::ptr::without_provenance_mut(2)))),
        )
        .unwrap_err();
        assert_eq!(failed.code, "stale_target");
        assert_eq!(failed.payload["pngEncodingCompleted"], json!(true));
        assert_eq!(failed.payload["captureProduced"], json!(true));
        assert_eq!(failed.payload["captureFrameReadbackCompleted"], json!(true));
        assert_eq!(failed.payload["captureOutputDelivered"], json!(false));
        assert_eq!(failed.payload["captureReliable"], json!(false));
        assert_eq!(failed.payload["backgroundSafe"], json!(false));
        assert_eq!(failed.payload["minimizedWakeApplied"], json!(true));
        assert_eq!(failed.payload["windowMinimizedBefore"], json!(true));
        assert_eq!(
            failed.payload["windowMinimizedAfter"],
            serde_json::Value::Null
        );
        assert_eq!(
            failed.payload["windowStateChanged"],
            serde_json::Value::Null
        );
        assert_eq!(
            failed.payload["postDispatchWindowIdentityVerified"],
            json!(false)
        );
        assert!(!failed.payload.contains_key("pngBase64"));
        assert!(previous.is_empty());
        assert_eq!(failed.payload["baselineReset"], json!(true));
        assert_eq!(
            failed.payload["visualChangeObserved"],
            serde_json::Value::Null
        );
        let relayed = finish_worker_reply(
            JsonObject::new(),
            WireReply::from_result("controlled-capture-failure".to_string(), Err(failed)),
            true,
        )
        .unwrap_err();
        assert_eq!(relayed.code, "stale_target");
        assert_eq!(relayed.message, "Owned window handle changed during the operation.");
        let recorded = super::super::last_operation(&relayed.payload, Some(&relayed.code));
        for key in [
            "captureProduced",
            "captureFrameReadbackCompleted",
            "captureOutputDelivered",
            "captureReliable",
            "postDispatchWindowIdentityFailure",
            "preDispatchWindowIdentityVerified",
            "postDispatchWindowIdentityVerified",
        ] {
            assert_eq!(relayed.payload.get(key), relayed.payload["workerResult"].get(key), "{key}");
            assert_eq!(recorded.get(key), relayed.payload.get(key), "{key}");
        }
        assert_eq!(relayed.payload["captureOutputDelivered"], json!(false));
        assert!(relayed.payload["workerResult"].get("pngBase64").is_none());
        assert_eq!(recorded["errorCode"], json!("stale_target"));
        assert_eq!(relayed.payload["verified"], json!(false));
        let recovered =
            completed_frame(&target, &mut previous, changed, false, Ok(HWND::default())).unwrap();
        assert_eq!(recovered["visualChangeObserved"], serde_json::Value::Null);
    }

    #[test]
    fn owned_frame_history_preserves_semantic_failures_but_invalidates_stale_identity() {
        let target = frame_target(1);
        let other = frame_target(2);
        let mut previous = VecDeque::new();
        let frame = frame_fixture(1, 1, vec![255, 0, 0, 255]);
        for target in [&target, &other] {
            completed_frame(
                target,
                &mut previous,
                frame.clone(),
                false,
                Ok(HWND::default()),
            )
            .unwrap();
        }
        let semantic_failure = || {
            ProviderError::new(
                "provider_unavailable",
                "Controlled semantic failure.",
                json!({"dispatched":true, "dispatchPrimitiveAcknowledgements":1})
                    .as_object()
                    .cloned()
                    .unwrap(),
            )
        };
        let ordinary = complete_native_operation(
            Some(&target),
            false,
            &mut previous,
            Err(semantic_failure()),
            Some(Ok(HWND::default())),
        )
        .unwrap_err();
        assert_eq!(previous.len(), 2);
        assert!(!ordinary.payload.contains_key("baselineReset"));
        assert_eq!(ordinary.payload["dispatched"], json!(true));
        let unchanged = completed_frame(
            &target,
            &mut previous,
            frame.clone(),
            false,
            Ok(HWND::default()),
        )
        .unwrap();
        assert_eq!(unchanged["visualChangeObserved"], json!(false));

        let pre_failed = complete_native_operation(
            Some(&target),
            false,
            &mut previous,
            Err(ProviderError::new(
                "stale_target",
                "Controlled pre-dispatch failure.",
                json!({"preDispatchWindowIdentityVerified":false,"dispatched":false})
                    .as_object()
                    .cloned()
                    .unwrap(),
            )),
            None,
        )
        .unwrap_err();
        assert_eq!(pre_failed.payload["baselineReset"], json!(true));
        assert!(
            !pre_failed
                .payload
                .contains_key("postDispatchWindowIdentityVerified")
        );
        assert!(!pre_failed.payload.contains_key("visualChangeObserved"));
        let pre_failed = finish_worker_reply(
            JsonObject::new(),
            WireReply::from_result("controlled-semantic-pre-identity-failure".to_string(), Err(pre_failed)),
            false,
        )
        .unwrap_err();
        let pre_recorded = super::super::last_operation(&pre_failed.payload, Some(&pre_failed.code));
        assert_eq!(pre_failed.code, "stale_target");
        assert_eq!(pre_failed.message, "Controlled pre-dispatch failure.");
        for data in [&pre_failed.payload, &pre_recorded] {
            assert_eq!(data.get("preDispatchWindowIdentityVerified"), Some(&json!(false)));
            for key in [
                "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
                "captureOutputDelivered", "printWindowFallbackAttempted", "captureReliable",
                "postDispatchWindowIdentityVerified", "postDispatchWindowIdentityFailure",
            ] {
                assert!(!data.contains_key(key), "{key}");
                assert!(pre_failed.payload["workerResult"].get(key).is_none(), "{key}");
            }
        }
        completed_frame(
            &target,
            &mut previous,
            frame.clone(),
            false,
            Ok(HWND::default()),
        )
        .unwrap();
        let post_failed = complete_native_operation(
            Some(&target),
            false,
            &mut previous,
            Err(semantic_failure()),
            Some(Err(ProviderError::new(
                "stale_target",
                "Controlled post-dispatch failure.",
                JsonObject::new(),
            ))),
        )
        .unwrap_err();
        assert_eq!(post_failed.code, "provider_unavailable");
        assert_eq!(post_failed.message, "Controlled semantic failure.");
        assert_eq!(post_failed.payload["baselineReset"], json!(true));
        assert_eq!(post_failed.payload["dispatched"], json!(true));
        assert!(!post_failed.payload.contains_key("captureOutputDelivered"));
        assert!(!post_failed.payload.contains_key("captureReliable"));
        assert_eq!(
            post_failed.payload["postDispatchWindowIdentityFailure"]["errorCode"],
            json!("stale_target")
        );
        let relayed = finish_worker_reply(
            JsonObject::new(),
            WireReply::from_result("controlled-semantic-identity-failure".to_string(), Err(post_failed)),
            false,
        )
        .unwrap_err();
        assert_eq!(relayed.code, "provider_unavailable");
        assert_eq!(relayed.message, "Controlled semantic failure.");
        let recorded = super::super::last_operation(&relayed.payload, Some(&relayed.code));
        for key in [
            "preDispatchWindowIdentityVerified",
            "postDispatchWindowIdentityVerified",
            "postDispatchWindowIdentityFailure",
        ] {
            assert_eq!(relayed.payload.get(key), relayed.payload["workerResult"].get(key), "{key}");
            assert_eq!(recorded.get(key), relayed.payload.get(key), "{key}");
        }
        assert_eq!(recorded["preDispatchWindowIdentityVerified"], json!(true));
        assert_eq!(recorded["postDispatchWindowIdentityVerified"], json!(false));
        assert!(!relayed.payload.contains_key("captureOutputDelivered"));
        assert!(!recorded.contains_key("captureOutputDelivered"));
        let other_unchanged =
            completed_frame(&other, &mut previous, frame, false, Ok(HWND::default())).unwrap();
        assert_eq!(other_unchanged["visualChangeObserved"], json!(false));
    }

    #[test]
    fn owned_capture_provider_failure_retains_window_state_and_reestablishes_baseline() {
        let target = frame_target(1);
        let mut previous = VecDeque::new();
        let frame = frame_fixture(1, 1, vec![255, 0, 0, 255]);
        completed_frame(
            &target,
            &mut previous,
            frame.clone(),
            false,
            Ok(HWND::default()),
        )
        .unwrap();
        let failure = || {
            ProviderError::new(
                "provider_unavailable",
                "Controlled minimized frame failure.",
                json!({
                    "route":"none", "captureReliable":false, "dispatched":false,
                    "windowMinimizedBefore":true, "windowMinimizedAfter":true,
                    "windowStateChanged":false, "degradedReason":"minimized_no_frame",
                    "foregroundPreserved":null, "cursorPreserved":null,
                })
                .as_object()
                .cloned()
                .unwrap(),
            )
        };
        let failed = complete_native_operation(
            Some(&target),
            true,
            &mut previous,
            Err(failure()),
            Some(Ok(HWND::default())),
        )
        .unwrap_err();
        assert_eq!(failed.payload["baselineReset"], json!(true));
        assert_eq!(
            failed.payload["visualChangeObserved"],
            serde_json::Value::Null
        );
        assert_eq!(failed.payload["observationStatus"], json!("unavailable"));
        assert_eq!(
            failed.payload["degradedReason"],
            json!("minimized_no_frame")
        );
        assert_eq!(failed.payload["windowStateChanged"], json!(false));
        assert_eq!(
            failed.payload["foregroundPreserved"],
            serde_json::Value::Null
        );
        let again = complete_native_operation(
            Some(&target),
            true,
            &mut previous,
            Err(failure()),
            Some(Ok(HWND::default())),
        )
        .unwrap_err();
        assert_eq!(again.payload["baselineReset"], json!(false));
        let recovered =
            completed_frame(&target, &mut previous, frame, false, Ok(HWND::default())).unwrap();
        assert_eq!(recovered["visualChangeObserved"], serde_json::Value::Null);
    }

    #[test]
    fn owned_frame_older_composition_keeps_pixels_and_preserves_history_through_relay() {
        let target = frame_target(1);
        let mut history = VecDeque::new();
        let mut frame = frame_fixture(1, 1, vec![255, 0, 0, 255]);
        frame.route = "wgc-d3d11";
        frame.wgc_observation.composed_100ns = Some(100);
        for id in [1, 2] {
            completed_frame(&frame_target(id), &mut history, frame.clone(), false, Ok(HWND::default())).unwrap();
        }
        let initial = history.clone();
        let mut older = frame.clone();
        older.rgba[1] = 255;
        older.wgc_observation.composed_100ns = Some(99);
        older.session_observation.foreground_preserved = Some(true);
        older.session_observation.cursor_preserved = Some(false);
        let result = completed_frame(&target, &mut history, older.clone(), true, Ok(HWND::default()));
        let reply = WireReply::from_result("capture".to_string(), result);
        assert!(reply.data.contains_key("pngBase64"));
        assert!(!reply.data.contains_key(FRAME_ORDER_STAMP));
        let data = finish_worker_reply(JsonObject::new(), reply, true).unwrap();
        let last = super::super::last_operation(&data, None);
        for receipt in [&data, &last] {
            assert_eq!(receipt["captureRoute"], "wgc-d3d11");
            assert_eq!(receipt["observationStatus"], "stale_observation");
            assert_eq!(receipt["baselineUnchanged"], true);
            assert_eq!(receipt["discardedReason"], "older_wgc_composition");
            assert_eq!(receipt["visualChangeObserved"], Value::Null);
            assert_eq!(receipt["workerForegroundPreserved"], true);
            assert_eq!(receipt["workerCursorPreserved"], false);
            for key in ["observationCompleted", "dispatched", "verified"] {
                assert_eq!(receipt[key], false);
            }
        }
        assert_eq!(history, initial);
        frame.wgc_observation.composed_100ns = Some(101);
        let fresh = completed_frame(&target, &mut history, frame, false, Ok(HWND::default())).unwrap();
        assert_eq!(fresh["visualChangeObserved"], false);
        let failed = completed_frame(&target, &mut history, older, true,
            Err(ProviderError::unavailable("Controlled identity failure"))).unwrap_err();
        assert!(!failed.payload.contains_key(FRAME_ORDER_STAMP));
        assert!(!failed.payload.contains_key("pngBase64"));
        assert_eq!(failed.payload["baselineReset"], true);
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].0, owned_frame_key(&frame_target(2)));
    }

    #[test]
    fn owned_frame_keeps_order_across_an_untimed_pixel_change() {
        let target = frame_target(1);
        let mut history = VecDeque::new();
        let mut frame = frame_fixture(1, 1, vec![255, 0, 0, 255]);
        frame.route = "wgc-d3d11";
        for (stamp, green, expected) in [
            (Some(200), 0, "baseline_established"),
            (None, 255, "change_observed"),
            (Some(100), 0, "stale_observation"),
            (Some(201), 255, "no_change_observed"),
        ] {
            frame.rgba[1] = green;
            frame.wgc_observation.composed_100ns = stamp;
            let result = completed_frame(&target, &mut history, frame.clone(), false, Ok(HWND::default())).unwrap();
            assert_eq!(result["observationStatus"], expected);
            assert!(!result.contains_key(FRAME_ORDER_STAMP));
        }
    }

    #[test]
    fn owned_frame_keeps_wgc_order_across_fallback() {
        let mut history = VecDeque::new();
        let mut frame = frame_fixture(1, 1, vec![255, 0, 0, 255]);
        for (id, route, stamp, expected) in [
            (1, "wgc-d3d11", Some(200), "baseline_established"),
            (1, "print-window", Some(500), "baseline_established"),
            (2, "wgc-d3d11", Some(100), "baseline_established"),
            (1, "wgc-d3d11", Some(100), "stale_observation"),
            (1, "print-window", None, "no_change_observed"),
            (1, "wgc-d3d11", None, "baseline_established"),
            (1, "wgc-d3d11", Some(199), "stale_observation"),
            (1, "wgc-d3d11", Some(201), "no_change_observed"),
        ] {
            frame.route = route;
            frame.wgc_observation.composed_100ns = stamp;
            let before = history.clone();
            let data = completed_frame(&frame_target(id), &mut history, frame.clone(), true, Ok(HWND::default())).unwrap();
            assert_eq!(data["observationStatus"], expected);
            assert!(!data.contains_key(FRAME_ORDER_STAMP));
            if expected == "stale_observation" {
                assert_eq!(history, before);
                assert_eq!(data["discardedReason"], "older_wgc_composition");
                assert_eq!(data["visualChangeObserved"], Value::Null);
                assert!(data.contains_key("pngBase64"));
            }
        }
    }

    #[test]
    fn owned_frame_skips_order_check_without_two_wgc_timestamps() {
        for (route, first, next) in [
            ("print-window", Some(100), Some(99)),
            ("wgc-d3d11", Some(100), None),
            ("wgc-d3d11", None, Some(99)),
            ("wgc-d3d11", Some(100), Some(100)),
        ] {
            let mut history = VecDeque::new();
            let mut frame = frame_fixture(1, 1, vec![255, 0, 0, 255]);
            frame.route = route;
            frame.wgc_observation.composed_100ns = first;
            completed_frame(&frame_target(1), &mut history, frame.clone(), false, Ok(HWND::default())).unwrap();
            frame.rgba[1] = 255;
            frame.wgc_observation.composed_100ns = next;
            let receipt = completed_frame(&frame_target(1), &mut history, frame, false, Ok(HWND::default())).unwrap();
            assert_eq!(receipt["visualChangeObserved"], true);
            assert!(!receipt.contains_key("discardedReason"));
        }
    }

    #[test]
    fn owned_frame_route_switch_resets_only_one_target_and_reaches_last_operation() {
        let mut previous = VecDeque::new();
        let mut frame = frame_fixture(1, 1, vec![255, 0, 0, 255]);
        frame.route = "wgc-d3d11";
        for id in [1, 2] {
            completed_frame(&frame_target(id), &mut previous, frame.clone(), false, Ok(HWND::default())).unwrap();
        }
        let original = frame.clone();
        for route in ["print-window", "wgc-d3d11"] {
            let previous_route = frame.route;
            frame.route = route;
            let result = completed_frame(&frame_target(1), &mut previous, frame.clone(), false, Ok(HWND::default()));
            let reply = WireReply::from_result("capture".to_string(), result);
            let data = finish_worker_reply(JsonObject::new(), reply, true).unwrap();
            let last = super::super::last_operation(&data, None);
            for receipt in [&data, &last] {
                assert_eq!(receipt["captureRoute"], json!(route));
                assert_eq!(receipt["previousCaptureRoute"], json!(previous_route));
                assert_eq!(receipt["baselineReset"], json!(true));
                assert_eq!(receipt["baselineResetReason"], json!("capture_route_changed"));
                assert_eq!(receipt["visualChangeObserved"], Value::Null);
                assert_eq!(receipt["observationStatus"], json!("baseline_established"));
                assert_eq!(receipt["dispatched"], json!(false));
                assert_eq!(receipt["verified"], json!(false));
            }
            frame.rgba[1] += 1;
            let changed = completed_frame(&frame_target(1), &mut previous, frame.clone(), false, Ok(HWND::default())).unwrap();
            assert_eq!(changed["visualChangeObserved"], json!(true));
            assert_eq!(previous.len(), 2);
            frame.rgba[2] += 1;
        }
        let other = completed_frame(&frame_target(2), &mut previous, original, false, Ok(HWND::default())).unwrap();
        assert_eq!(other["visualChangeObserved"], json!(false));
    }

    #[test]
    fn owned_frame_history_is_bounded_and_process_identity_scoped() {
        let mut previous = VecDeque::new();
        let frame = frame_fixture(1, 1, vec![255, 0, 0, 255]);
        for process_id in 1..=17 {
            let target = frame_target(process_id);
            let captured = completed_frame(
                &target,
                &mut previous,
                frame.clone(),
                false,
                Ok(HWND::default()),
            )
            .unwrap();
            assert_eq!(captured["visualChangeObserved"], serde_json::Value::Null);
        }
        assert_eq!(previous.len(), 16);
        let target = frame_target(1);
        assert!(
            !previous
                .iter()
                .any(|(key, _)| key == &owned_frame_key(&target))
        );
        let restored = completed_frame(
            &target,
            &mut previous,
            frame.clone(),
            false,
            Ok(HWND::default()),
        )
        .unwrap();
        assert_eq!(restored["visualChangeObserved"], serde_json::Value::Null);
        let changed = completed_frame(
            &target,
            &mut previous,
            frame_fixture(1, 1, vec![0, 255, 0, 255]),
            false,
            Ok(HWND::default()),
        )
        .unwrap();
        assert_eq!(changed["visualChangeObserved"], json!(true));
        assert_eq!(changed["observationStatus"], json!("change_observed"));
        let mut newer = frame_target(1);
        newer.process_creation_time += 1;
        let fresh_process =
            completed_frame(&newer, &mut previous, frame, false, Ok(HWND::default())).unwrap();
        assert_eq!(
            fresh_process["visualChangeObserved"],
            serde_json::Value::Null
        );
        assert_eq!(previous.len(), 16);
    }

    #[test]
    fn owned_frame_hash_distinguishes_dimensions_and_pixel_changes() {
        let pixels = [1, 2, 3, 255].repeat(4);
        let baseline = hash_owned_frame(2, 2, &pixels);
        assert_eq!(baseline, hash_owned_frame(2, 2, &pixels));
        assert_ne!(baseline, hash_owned_frame(1, 4, &pixels));
        assert_ne!(baseline, hash_owned_frame(4, 1, &pixels));

        let mut changed = pixels;
        changed[0] = 2;
        assert_ne!(baseline, hash_owned_frame(2, 2, &changed));
    }

    #[test]
    fn worker_termination_retries_only_unacknowledged_calls() {
        let mut termination = WorkerTermination::default();
        let mut calls = 0;
        for (prior, attempted, acknowledged, dispatched) in [
            (false, true, false, None),
            (false, true, true, Some(true)),
            (true, false, false, Some(false)),
            (true, false, false, Some(false)),
        ] {
            let mut data = JsonObject::new();
            let mut dispatch = CloseDispatch::default();
            termination.begin_attempt(&mut data);
            let result = termination.request(&mut data, &mut dispatch, || {
                calls += 1;
                if calls == 1 { Err(std::io::ErrorKind::PermissionDenied.into()) } else { Ok(()) }
            });
            dispatch.record(&mut data);
            assert_eq!(result.is_ok(), prior || acknowledged);
            assert_eq!(data["workerTerminationPreviouslyAcknowledged"], prior);
            assert_eq!(data["workerTerminationAttempted"], attempted);
            assert_eq!(data["workerTerminationAcknowledged"], acknowledged);
            assert_eq!(data["dispatchPrimitiveAttempts"], usize::from(attempted));
            assert_eq!(data["dispatchPrimitiveAcknowledgements"], usize::from(acknowledged));
            assert_eq!(data["dispatched"], json!(dispatched));
            assert_eq!(data["partialDispatchPossible"], dispatched.is_none());
            assert!(!data.contains_key("workerExitObserved"));
        }
        assert_eq!(calls, 2);
    }

    #[test]
    fn worker_termination_adds_to_job_dispatch_even_on_failure() {
        for success in [false, true] {
            let mut termination = WorkerTermination::default();
            let mut dispatch = CloseDispatch { attempts: 1, acknowledgements: 1 };
            let mut data = JsonObject::new();
            termination.begin_attempt(&mut data);
            let result = termination.request(&mut data, &mut dispatch, || {
                if success { Ok(()) } else { Err(std::io::ErrorKind::PermissionDenied.into()) }
            });
            assert_eq!(result.is_ok(), success);
            dispatch.record(&mut data);
            assert_eq!(data["dispatchPrimitiveAttempts"], 2);
            assert_eq!(data["dispatchPrimitiveAcknowledgements"], 1 + usize::from(success));
            assert_eq!(data["dispatched"], json!(success.then_some(true)));
            assert_eq!(data["partialDispatchPossible"], !success);
        }
    }

    #[test]
    fn owned_job_termination_precedes_dependent_worker_io_release() {
        let mut native =
            NativeSession::create(&format!("isolated:{}", crate::trace_id()), 60_000, 512).unwrap();
        native.verify_desktop().unwrap();
        let executable = std::env::current_exe().unwrap();
        let startup = native.start_worker(&executable).unwrap_err();
        assert_eq!(startup.payload["workerCleanup"]["workerIoReleased"], json!(true));
        let launched = native.launch(
            &executable.to_string_lossy(),
            &[
                "--exact".to_string(),
                super::super::tests::FIXTURE_TEST.to_string(),
                "--nocapture".to_string(),
                "--test-threads=1".to_string(),
            ],
            None,
        ).unwrap();
        let process = KernelHandle(Some(unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION
                    | windows::Win32::System::Threading::PROCESS_SYNCHRONIZE,
                false,
                launched["processId"].as_u64().unwrap() as u32,
            )
        }.unwrap()));
        assert!(process_alive(process.raw()).unwrap());
        let process_raw = process.raw().0 as isize;
        let (ready, received) = mpsc::sync_channel(1);
        let (finished, wait_result) = mpsc::sync_channel(1);
        let worker = native.worker.as_mut().unwrap();
        assert!(worker.io_thread.handle.is_none());
        // A task-owned stand-in for I/O held by an owned process. Its retained
        // process handle outlives the helper; no desktop or input is switched.
        worker.io_thread.handle = Some(thread::spawn(move || {
            ready.send(()).unwrap();
            let outcome = unsafe { WaitForSingleObject(HANDLE(process_raw as *mut _), 5000) };
            let _ = finished.send(outcome.0);
        }));
        received.recv_timeout(Duration::from_secs(2)).unwrap();
        let first_close = native.close("explicit_close");
        let cleanup_retry = first_close.is_err().then(|| native.close("fixture_cleanup"));
        let wait_outcome = wait_result.recv_timeout(Duration::from_secs(2)).unwrap();
        let first_data = match &first_close {
            Ok(data) => data,
            Err(err) => &err.payload,
        };
        println!("owned-dependent-worker-cleanup={}", json!({
            "firstCloseOk":first_close.is_ok(),
            "firstCloseErrorCode":first_close.as_ref().err().map(|err| &err.code),
            "firstWorkerIoReleased":first_data["workerCleanup"]["workerIoReleased"],
            "firstWorkerExitObserved":first_data["workerCleanup"]["workerExitObserved"],
            "activeJobProcesses":first_data["activeJobProcesses"],
            "processCleanupVerified":first_data["processCleanupVerified"],
            "dependencyExitObserved":wait_outcome == WAIT_OBJECT_0.0,
            "fixtureCleanupRetryAttempted":cleanup_retry.is_some(),
            "fixtureCleanupRetrySucceeded":cleanup_retry.as_ref().map(Result::is_ok),
            "nativeCapturePerformed":false,"realApplicationAcceptancePerformed":false,"verified":false,
        }));
        if let Some(cleanup) = cleanup_retry {
            cleanup.unwrap();
        }
        let closed = first_close.unwrap();
        assert_eq!(wait_outcome, WAIT_OBJECT_0.0);
        assert_eq!(closed["closed"], json!(true));
        assert_eq!(closed["processCleanupVerified"], json!(true));
        assert_eq!(closed["activeJobProcesses"], json!(0));
        assert_eq!(closed["workerCleanup"]["workerExitObserved"], json!(true));
        assert_eq!(closed["workerCleanup"]["workerIoReleased"], json!(true));
        assert_eq!(closed["desktopHandleClosed"], json!(true));
        assert_eq!(closed["workerReady"], json!(false));
        assert_eq!(closed["workerProcessAlive"], json!(false));
        assert_eq!(closed["verified"], json!(false));
    }

    #[test]
    fn owned_job_cleanup_continues_after_worker_io_release_timeout() {
        verify_worker_thread_timeout(false);
    }

    #[test]
    fn owned_job_cleanup_records_blocked_stderr_separately() {
        verify_worker_thread_timeout(true);
    }

    fn verify_worker_thread_timeout(hold_stderr: bool) {
        let mut native =
            NativeSession::create(&format!("isolated:{}", crate::trace_id()), 60_000, 512).unwrap();
        native.verify_desktop().unwrap();
        let executable = std::env::current_exe().unwrap();
        // The unit-test executable rejects the worker CLI. Its child process
        // and original I/O readers must already have completed cleanup.
        let startup = native.start_worker(&executable).unwrap_err();
        assert_eq!(
            startup.payload["workerCleanup"]["workerIoReleased"],
            json!(true)
        );
        let worker = native.worker.as_mut().unwrap();
        let held = if hold_stderr { &mut worker.stderr_thread } else { &mut worker.io_thread };
        assert!(held.handle.is_none());
        let (release, blocked) = mpsc::sync_channel(1);
        // Hold a task-owned thread, not a real pipe or input desktop. The
        // production stop method must report its bounded release timeout.
        held.panicked = None;
        held.handle = Some(thread::spawn(move || {
            let _ = blocked.recv_timeout(Duration::from_secs(10));
        }));
        let launched = native
            .launch(
                &executable.to_string_lossy(),
                &[
                    "--exact".to_string(),
                    super::super::tests::FIXTURE_TEST.to_string(),
                    "--nocapture".to_string(),
                    "--test-threads=1".to_string(),
                ],
                None,
            )
            .unwrap();
        let process = KernelHandle(Some(
            unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION
                        | windows::Win32::System::Threading::PROCESS_SYNCHRONIZE,
                    false,
                    launched["processId"].as_u64().unwrap() as u32,
                )
            }
            .unwrap(),
        ));
        assert!(process_alive(process.raw()).unwrap());
        let failed = native.close("explicit_close").unwrap_err();
        let retained_for_retry = native.worker.is_some();
        let process_stopped_after_failure = !process_alive(process.raw()).unwrap();
        let active_after_failure = if native.job.0.is_some() {
            u64::from(active_processes(native.job.raw()).unwrap())
        } else {
            failed.payload["activeJobProcesses"].as_u64().unwrap()
        };
        // Finish the fixture even when the following regression assertions
        // fail, so a demonstrated defect does not leave an owned process.
        release.send(()).unwrap();
        let retried = native.close("explicit_close").unwrap();
        println!(
            "worker-cleanup-independent-job-evidence={}",
            json!({
                "firstCloseErrorCode":failed.code,
                "workerIoReleaseHeld":true,
                "workerRequestThreadReleased":failed.payload["workerCleanup"]["workerRequestThreadReleased"],
                "workerStderrThreadReleased":failed.payload["workerCleanup"]["workerStderrThreadReleased"],
                "workerHandleRetainedAfterFailure":failed.payload["workerProcessHandleRetained"],
                "workerHandleRetainedAfterRetry":retried["workerProcessHandleRetained"],
                "ownedProcessStoppedAfterFirstFailure":process_stopped_after_failure,
                "activeJobProcessesAfterFirstFailure":active_after_failure,
                "retryClosed":retried["closed"],
                "workerIoReleasedAfterRetry":retried["workerCleanup"]["workerIoReleased"],
                "realApplicationAcceptancePerformed":false,"verified":false
            })
        );
        assert!(process_stopped_after_failure);
        assert_eq!(active_after_failure, 0);
        assert_eq!(failed.code, "timeout");
        assert_eq!(failed.payload["closed"], json!(false));
        assert!(retained_for_retry);
        assert_eq!(failed.payload["workerProcessHandleRetained"], true);
        assert_eq!(failed.payload["cleanupAttempted"], true);
        assert_eq!(failed.payload["cleanupPending"], json!(true));
        assert_eq!(failed.payload["processCleanupVerified"], json!(true));
        let cleanup = &failed.payload["workerCleanup"];
        assert_eq!(cleanup["workerExitObservedBeforeJobCleanup"], true);
        assert_eq!(cleanup["workerTerminationAttempted"], false);
        assert_eq!(failed.payload["dispatchPrimitiveAttempts"], 1);
        assert_eq!(failed.payload["dispatched"], true);
        assert_eq!(retried["dispatchPrimitiveAttempts"], 0);
        assert_eq!(retried["dispatched"], false);
        assert_eq!(retried["cleanupErrors"][0]["workerExitObservedBeforeJobCleanup"], true);
        assert_eq!(cleanup["workerExitObserved"], true);
        assert_eq!(cleanup["workerRequestThreadReleased"], hold_stderr);
        assert_eq!(cleanup["workerStderrThreadReleased"], !hold_stderr);
        let held_panic = if hold_stderr { "workerStderrThreadPanicked" } else { "workerRequestThreadPanicked" };
        assert_eq!(cleanup.get(held_panic), Some(&Value::Null));
        assert_eq!(
            failed.payload["workerCleanup"]["workerIoReleased"],
            json!(false)
        );
        assert_eq!(
            failed.payload["workerCleanupFailure"]["errorCode"],
            json!("timeout")
        );
        assert_eq!(retried["closed"], json!(true));
        assert!(native.worker.is_none());
        assert_eq!(retried["workerProcessHandleRetained"], false);
        assert_eq!(retried["cleanupAttempted"], true);
        assert_eq!(retried["cleanupErrors"].as_array().unwrap().len(), 1);
        assert_eq!(retried["cleanupErrors"][0]["errorCode"], "timeout");
        assert_eq!(retried["cleanupErrors"][0]["workerIoReleased"], false);
        assert_eq!(retried["cleanupErrors"][0]["workerRequestThreadReleased"], hold_stderr);
        assert_eq!(retried["cleanupErrors"][0]["workerStderrThreadReleased"], !hold_stderr);
        assert_eq!(retried["workerCleanup"]["workerRequestThreadReleased"], true);
        assert_eq!(retried["workerCleanup"]["workerStderrThreadReleased"], true);
        assert_eq!(retried["workerCleanup"][held_panic], false);
        assert_eq!(retried["workerCleanup"]["workerIoReleased"], json!(true));
        assert_eq!(retried["verified"], json!(false));
    }

    #[test]
    fn worker_join_panic_is_reported_once_and_retained_after_release() {
        let mut native =
            NativeSession::create(&format!("isolated:{}", crate::trace_id()), 60_000, 512).unwrap();
        native.verify_desktop().unwrap();
        let startup = native.start_worker(&std::env::current_exe().unwrap()).unwrap_err();
        assert_eq!(startup.payload["workerCleanup"]["workerIoReleased"], true);
        let worker = native.worker.as_mut().unwrap();
        worker.stderr_thread.handle = Some(thread::spawn(|| panic!("controlled stderr failure")));
        let failed = native.close("explicit_close").unwrap_err();
        let retried = native.close("explicit_close").unwrap();
        assert_eq!(failed.code, "provider_unavailable");
        assert_eq!(failed.payload["cleanupPending"], true);
        assert_eq!(failed.payload["workerCleanup"]["workerIoReleased"], true);
        assert_eq!(failed.payload["workerCleanup"]["workerStderrThreadPanicked"], true);
        assert_eq!(retried["closed"], true);
        assert_eq!(retried["workerProcessHandleRetained"], false);
        assert_eq!(retried["workerCleanup"]["workerStderrThreadPanicked"], true);
        assert_eq!(retried["cleanupErrors"][0]["workerStderrThreadPanicked"], true);
        assert_eq!(retried["verified"], false);
    }
}
