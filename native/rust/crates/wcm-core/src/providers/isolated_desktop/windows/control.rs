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

use super::super::control::{
    ControlCommand, MAX_REPLY_BYTES, MAX_REQUEST_BYTES, OwnedWindow, PROTOCOL_VERSION, WORKER_FLAG,
    WireReply, WireRequest, read_packet, write_packet,
};
use super::*;

const CALL_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_FRAME_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PNG_BYTES: usize = 16 * 1024 * 1024;
// WinNT.h JOB_OBJECT_QUERY; not emitted by windows 0.61.3 metadata.
const JOB_OBJECT_QUERY: u32 = 0x0004;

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

pub(super) struct ControlWorker {
    child: Child,
    sender: Option<mpsc::SyncSender<IoCommand>>,
    io_thread: Option<thread::JoinHandle<()>>,
    stderr_thread: Option<thread::JoinHandle<()>>,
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
            sender: None,
            io_thread: None,
            stderr_thread: None,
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
            if let Some(error) = reply.error {
                return Err(ProviderError::new(error.code, error.message, reply.data));
            }
            if reply.data.get("workerDesktopName") != Some(&json!(desktop))
                || reply.data.get("workerDesktopVerified") != Some(&json!(true))
                || reply.data.get("workerProcessJobVerified") != Some(&json!(true))
                || reply.data.get("workerProcessId") != Some(&json!(worker.child.id()))
                || reply.data.get("workerVersion") != Some(&json!(crate::SERVER_VERSION))
            {
                return Err(ProviderError::new(
                    "verification_failed",
                    "Worker desktop, job, process or version readback did not match.",
                    reply.data,
                ));
            }
            worker.ready = true;
            data.extend(reply.data);
            data.extend(worker.summary());
            Ok(data.clone())
        })();
        let result = match started {
            Ok(data) => Ok(data),
            Err(err) => {
                worker.failed = true;
                data.extend(err.payload);
                let cleanup = worker.stop_inner(true);
                data.insert("workerCleanup".to_string(), json!(cleanup.as_ref().ok()));
                if let Err(cleanup) = cleanup {
                    data.insert(
                        "workerCleanupFailure".to_string(),
                        json!(error_detail(&cleanup)),
                    );
                }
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
        self.stderr_thread = Some(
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
        self.io_thread = Some(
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
                return Err(ProviderError::new(
                    "observation_cancelled",
                    "Worker completion was cancelled by Runtime shutdown or TTL; native dispatch is unknown.",
                    json!({"runtimeStopping":stopping,"sessionExpired":expired,"workerRequestSubmitted":true,
                        "workerRequestCompleted":false,"dispatched":null,"partialDispatchPossible":true,
                        "dispatchPrimitiveAttempts":null,"dispatchPrimitiveAcknowledgements":null})
                        .as_object().cloned().unwrap_or_default(),
                ));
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
        let response = received.map_err(|err| ProviderError::new(
            if matches!(err, mpsc::RecvTimeoutError::Timeout) { "timeout" } else { "provider_unavailable" },
            format!("Worker completion is unknown: {err}"),
            json!({"workerRequestSubmitted":true,"workerRequestCompleted":false,"dispatched":null,"partialDispatchPossible":true,
                "dispatchPrimitiveAttempts":null,"dispatchPrimitiveAcknowledgements":null})
                .as_object().cloned().unwrap_or_default(),
        ))?.map_err(|err| ProviderError::new("provider_unavailable", format!("Worker transport failed: {err}"),
            json!({"workerRequestSubmitted":true,"workerRequestCompleted":false,"dispatched":null,"partialDispatchPossible":true,
                "dispatchPrimitiveAttempts":null,"dispatchPrimitiveAcknowledgements":null})
                .as_object().cloned().unwrap_or_default()))?;
        if response.protocol_version != PROTOCOL_VERSION || response.request_id != id {
            return Err(ProviderError::new("verification_failed", "Worker reply identity or protocol version did not match.",
                json!({"workerRequestSubmitted":true,"workerRequestCompleted":false,"dispatched":null,"partialDispatchPossible":true,
                    "dispatchPrimitiveAttempts":null,"dispatchPrimitiveAcknowledgements":null})
                    .as_object().cloned().unwrap_or_default()));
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
        if !self.is_ready() {
            return Err(ProviderError::new(
                "observation_cancelled",
                "Worker is not ready; interaction is not replayed.",
                self.summary(),
            ));
        }
        let capturing = matches!(command, ControlCommand::Capture { .. });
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
            Ok(reply) => {
                let mut data = self.summary();
                data.insert("route".to_string(), json!("win32-owned-desktop-worker"));
                data.insert("workerRequestSubmitted".to_string(), json!(true));
                data.insert("workerRequestCompleted".to_string(), json!(true));
                data.insert("workerResult".to_string(), json!(reply.data));
                for key in [
                    "dispatched",
                    "dispatchPrimitiveAttempts",
                    "dispatchPrimitiveAcknowledgements",
                    "partialDispatchPossible",
                    "captureReliable",
                    "visualChangeObserved",
                    "degradedReason",
                    "intrusiveFallbackRequired",
                    "windowMinimizedBefore",
                    "windowMinimizedAfter",
                    "windowStateChanged",
                ] {
                    if let Some(value) = reply.data.get(key) {
                        data.insert(key.to_string(), value.clone());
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
            Err(mut err) => {
                self.failed = true;
                self.ready = false;
                let cleanup = self.stop_inner(true);
                err.payload
                    .insert("workerCleanup".to_string(), json!(cleanup.as_ref().ok()));
                if let Err(cleanup) = cleanup {
                    err.payload.insert(
                        "workerCleanupFailure".to_string(),
                        json!(error_detail(&cleanup)),
                    );
                }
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

    pub(super) fn stop(&mut self) -> Result<JsonObject, ProviderError> {
        self.stop_inner(false)
    }

    fn stop_inner(&mut self, force: bool) -> Result<JsonObject, ProviderError> {
        self.ready = false;
        self.sender.take();
        self.child.stdin.take();
        let mut data = self.summary();
        data.insert("workerStopAttempted".to_string(), json!(true));
        let graceful_deadline = Instant::now()
            + if force {
                Duration::ZERO
            } else {
                Duration::from_millis(250)
            };
        let mut status = self.child.try_wait().map_err(|err| {
            ProviderError::unavailable(format!("Worker exit query failed: {err}"))
        })?;
        while status.is_none() && Instant::now() < graceful_deadline {
            thread::sleep(Duration::from_millis(10));
            status = self.child.try_wait().map_err(|err| {
                ProviderError::unavailable(format!("Worker exit query failed: {err}"))
            })?;
        }
        if status.is_none() {
            // Child::kill uses the retained process handle, not a reopened PID.
            match self.child.kill() {
                Ok(()) => {
                    data.insert("workerTerminationAcknowledged".to_string(), json!(true));
                }
                Err(err) => {
                    data.insert("workerTerminationAcknowledged".to_string(), json!(false));
                    data.insert(
                        "workerTerminationFailure".to_string(),
                        json!(err.to_string()),
                    );
                    // Exit can race the retained-handle termination call. Keep
                    // its failure and independently read the actual outcome.
                    status = self.child.try_wait().map_err(|query| {
                        ProviderError::new(
                            "provider_unavailable",
                            format!(
                                "Worker exit readback after termination failure failed: {query}"
                            ),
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
            }
        } else {
            data.insert("workerTerminationAcknowledged".to_string(), json!(false));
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
        for handle in [&mut self.io_thread, &mut self.stderr_thread] {
            while handle.as_ref().is_some_and(|thread| !thread.is_finished())
                && Instant::now() < deadline
            {
                thread::sleep(Duration::from_millis(10));
            }
            if handle.as_ref().is_some_and(thread::JoinHandle::is_finished)
                && let Some(thread) = handle.take()
            {
                let _ = thread.join();
            }
        }
        data.extend(self.summary());
        data.insert(
            "workerIoReleased".to_string(),
            json!(self.io_thread.is_none() && self.stderr_thread.is_none()),
        );
        if status.is_none() || self.io_thread.is_some() || self.stderr_thread.is_some() {
            return Err(ProviderError::new(
                "timeout",
                "Worker cleanup is not yet independently observed.",
                data,
            ));
        }
        Ok(data)
    }
}

impl Drop for ControlWorker {
    fn drop(&mut self) {
        let _ = self.stop();
    }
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
            run_native_worker(
                HDESK(raw as *mut _),
                &expected_desktop,
                &expected_job,
                initial,
            )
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
    let mut lease = Instant::now() + Duration::from_millis(initial.remaining_ttl_ms);
    let mut previous_frames = VecDeque::<(String, String)>::new();
    let mut stdin = std::io::stdin().lock();
    while let Some(request) = read_packet::<WireRequest>(&mut stdin, MAX_REQUEST_BYTES)
        .map_err(|err| ProviderError::unavailable(format!("Worker request read failed: {err}")))?
    {
        let id = request.request_id.clone();
        let result = (|| {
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
            let hwnd = verify_window(target, job.raw())?;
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
            let mut result = execute_native(command, target, hwnd, &mut previous_frames);
            let identity = verify_window(target, job.raw());
            let payload = match &mut result {
                Ok(data) => data,
                Err(err) => &mut err.payload,
            };
            payload.insert(
                "postDispatchWindowIdentityVerified".to_string(),
                json!(identity.is_ok()),
            );
            if let Err(err) = identity {
                payload.remove("pngBase64");
                if payload.contains_key("captureReliable") {
                    payload.insert("captureReliable".to_string(), json!(false));
                }
                payload.insert(
                    "postDispatchWindowIdentityFailure".to_string(),
                    json!(error_detail(&err)),
                );
                return match result {
                    Ok(data) => Err(ProviderError::new(err.code, err.message, data)),
                    Err(original) => Err(original),
                };
            }
            result
        })();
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

fn execute_native(
    command: ControlCommand,
    target: &OwnedWindow,
    hwnd: HWND,
    previous: &mut VecDeque<(String, String)>,
) -> Result<JsonObject, ProviderError> {
    match command {
        ControlCommand::Capture { include_pixels } => {
            let bounds = crate::providers::dpi::dwm_extended_frame_bounds(hwnd)
                .or_else(|| {
                    crate::providers::window::window_rect(hwnd).map(|rect| {
                        crate::providers::dpi::ScreenRect::new(
                            rect.left,
                            rect.top,
                            rect.right,
                            rect.bottom,
                        )
                    })
                })
                .ok_or_else(|| {
                    ProviderError::unavailable("Owned capture bounds could not be read.")
                })?;
            let bytes = u64::from(bounds.width())
                .saturating_mul(u64::from(bounds.height()))
                .saturating_mul(4);
            if bytes > MAX_FRAME_BYTES {
                return Err(ProviderError::new("budget_exceeded", "Owned capture exceeds the 64 MiB frame budget.",
                    json!({"captureAttempted":false,"captureReliable":false,"captureFrameByteBudget":MAX_FRAME_BYTES})
                        .as_object().cloned().unwrap_or_default()));
            }
            let frame = crate::providers::screenshot::capture_window_rgba(&target.hash)?;
            let mut data = frame.capture_evidence();
            data.insert("captureAttempted".to_string(), json!(true));
            data.insert("captureProduced".to_string(), json!(true));
            data.insert("width".to_string(), json!(frame.width));
            data.insert("height".to_string(), json!(frame.height));
            data.insert("dispatched".to_string(), json!(false));
            let hash = hash_owned_frame(frame.width, frame.height, &frame.rgba);
            let key = format!(
                "{}:{}:{}:{}",
                target.hash, target.process_id, target.thread_id, target.process_creation_time
            );
            let changed = previous
                .iter()
                .find(|(previous, _)| previous == &key)
                .map(|(_, previous)| previous != &hash);
            previous.retain(|(previous, _)| previous != &key);
            previous.push_back((key, hash.clone()));
            while previous.len() > 16 {
                previous.pop_front();
            }
            data.insert("frameHash".to_string(), json!(hash));
            data.insert("visualChangeObserved".to_string(), json!(changed));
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
                if let Err(err) = encoded {
                    data.insert("pngEncodingCompleted".to_string(), json!(false));
                    return Err(ProviderError::new(
                        "budget_exceeded",
                        format!("Owned PNG encoding failed: {err}"),
                        data,
                    ));
                }
                data.insert("pngEncodingCompleted".to_string(), json!(true));
                data.insert("pngBase64".to_string(), json!(STANDARD.encode(&output.0)));
            }
            Ok(data)
        }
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
    fn owned_job_cleanup_continues_after_worker_io_release_timeout() {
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
        assert!(worker.io_thread.is_none());
        let (release, blocked) = mpsc::sync_channel(1);
        // Hold a task-owned thread, not a real pipe or input desktop. The
        // production stop method must report its bounded release timeout.
        worker.io_thread = Some(thread::spawn(move || {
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
        assert_eq!(failed.payload["cleanupPending"], json!(true));
        assert_eq!(failed.payload["processCleanupVerified"], json!(true));
        assert_eq!(
            failed.payload["workerCleanup"]["workerIoReleased"],
            json!(false)
        );
        assert_eq!(
            failed.payload["workerCleanupFailure"]["errorCode"],
            json!("timeout")
        );
        assert_eq!(retried["closed"], json!(true));
        assert_eq!(retried["cleanupErrors"].as_array().unwrap().len(), 1);
        assert_eq!(retried["workerCleanup"]["workerIoReleased"], json!(true));
        assert_eq!(retried["verified"], json!(false));
    }
}
