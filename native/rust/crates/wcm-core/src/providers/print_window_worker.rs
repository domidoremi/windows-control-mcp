//! Single-request PrintWindow process and bounded, overlapped local IPC.
//! Pending process handles and pinned I/O storage stay in the single worker slot.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, TryLockError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::json;
use windows::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED,
    ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, HWND, WAIT_FAILED,
    WAIT_OBJECT_0, WAIT_TIMEOUT as WAIT_STATUS_TIMEOUT, WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
    FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, DESKTOP_WRITEOBJECTS,
    GetThreadDesktop, GetUserObjectInformationW, HDESK, OpenDesktopW, SetThreadDesktop, UOI_NAME,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateEventW, GetCurrentThreadId, ResetEvent, WaitForMultipleObjects,
};
use windows::core::{HRESULT, PCWSTR};

use super::ProviderError;
use super::capture_budget::FrameByteBudget;
use super::window::{TargetIdentity, VisualTarget};
use crate::types::JsonObject;

pub(crate) const WORKER_FLAG: &str = "--print-window-capture-worker";
const WORKER_ENV: &str = "WINDOWS_CONTROL_MCP_PRINT_WINDOW_WORKER_BIN";
const WORKER_NAME: &str = "windows-control-mcp-native.exe";
const WAIT_TIMEOUT: Duration = Duration::from_millis(2_500);
const CLEANUP_TIMEOUT: Duration = Duration::from_millis(1_500);
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_PROGRESS_RECORDS: u8 = 8;
const IO_BYTES: usize = 64 * 1024;
const MAX_DIMENSION: u32 = 16_384;
static NEXT_PIPE: AtomicU64 = AtomicU64::new(1);
static WORKER: Mutex<WorkerState> = Mutex::new(WorkerState {
    job: None,
    active: None,
});

#[derive(Debug)]
pub(crate) struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub left: i32,
    pub top: i32,
    pub source_width: u32,
    pub source_height: u32,
    pub all_black: bool,
    pub rgba: Vec<u8>,
}

#[derive(Debug)]
pub(crate) struct WorkerFrame {
    pub frame: CapturedFrame,
    pub evidence: JsonObject,
}

#[derive(Clone, Copy)]
struct Target {
    hwnd: isize,
    process: u32,
    thread: u32,
}

impl Target {
    fn checked((hwnd, owner): VisualTarget, current: Option<TargetIdentity>) -> Result<Self, ProviderError> {
        if current != Some(owner) {
            return Err(super::screenshot::fallback_identity_error(current.map(|_| false)));
        }
        let TargetIdentity { process, thread } = owner;
        if thread == unsafe { GetCurrentThreadId() } {
            return Err(failure(
                "print_window_same_thread_target",
                "PrintWindow requires a caller that does not own the target window thread.",
            ));
        }
        Ok(Self {
            hwnd: hwnd.0 as isize,
            process,
            thread,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FrameHeader {
    width: u32,
    height: u32,
    left: i32,
    top: i32,
    source_width: u32,
    source_height: u32,
    byte_count: usize,
    all_black: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Reply {
    Progress {
        progress: Progress,
    },
    Frame {
        frame: FrameHeader,
    },
    NoFrame,
    Error {
        code: String,
        message: String,
        payload: JsonObject,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    version: String,
    worker_process: u32,
    target_process: u32,
    target_thread: u32,
    target_window: isize,
    desktop: JsonObject,
    reply: Reply,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CaptureStage {
    TargetIdentityQuery,
    PhysicalGeometryQuery,
    NativeGeometryQuery,
    FrameAllocation,
    PrintWindowCall,
    GdiFlush,
    FrameReadback,
}

pub(crate) type ProgressCallback<'a> =
    dyn FnMut(CaptureStage) -> Result<(), ProviderError> + 'a;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Progress {
    stage: CaptureStage,
    sequence: u8,
    elapsed_ms: u64,
}

fn attach_progress(evidence: &mut JsonObject, progress: Option<&Progress>) {
    evidence.insert(
        "workerProgressScope".to_string(),
        json!("worker_reported_program_boundary"),
    );
    evidence.insert("workerProgressLimit".to_string(), json!(MAX_PROGRESS_RECORDS));
    evidence.insert(
        "workerProgressCount".to_string(),
        json!(progress.map_or(0, |progress| progress.sequence)),
    );
    evidence.insert(
        "workerLastStage".to_string(),
        json!(progress.map(|progress| progress.stage)),
    );
    evidence.insert(
        "workerLastStageSequence".to_string(),
        json!(progress.map(|progress| progress.sequence)),
    );
    evidence.insert(
        "workerLastStageElapsedMs".to_string(),
        json!(progress.map(|progress| progress.elapsed_ms)),
    );
}

struct ReplyReader {
    header: Vec<u8>,
    envelope: Option<Envelope>,
    identity_mismatch: Option<&'static str>,
    reported_version: Option<String>,
    progress: Option<Progress>,
    pixels: Vec<u8>,
    expected_bytes: usize,
    target: Target,
    worker_process: u32,
    budget: FrameByteBudget,
    expected_desktop: String,
}

impl ReplyReader {
    fn new(
        target: Target,
        worker_process: u32,
        budget: FrameByteBudget,
        expected_desktop: &str,
    ) -> Self {
        Self {
            header: Vec::new(),
            envelope: None,
            identity_mismatch: None,
            reported_version: None,
            progress: None,
            pixels: Vec::new(),
            expected_bytes: 0,
            target,
            worker_process,
            budget,
            expected_desktop: expected_desktop.to_string(),
        }
    }

    fn push(&mut self, mut bytes: &[u8]) -> Result<(), ProviderError> {
        while self.envelope.is_none() && !bytes.is_empty() {
            let end = bytes.iter().position(|byte| *byte == b'\n');
            let count = end.unwrap_or(bytes.len());
            if count > MAX_HEADER_BYTES.saturating_sub(self.header.len()) {
                return Err(failure(
                    "print_window_worker_reply_invalid",
                    "Worker header exceeds its byte limit.",
                ));
            }
            self.header.extend_from_slice(&bytes[..count]);
            let Some(end) = end else {
                return Ok(());
            };
            let envelope: Envelope = serde_json::from_slice(&self.header).map_err(|error| {
                failure(
                    "print_window_worker_reply_invalid",
                    format!("Worker header is invalid: {error}"),
                )
            })?;
            self.header.clear();
            bytes = &bytes[end + 1..];
            self.reported_version = Some(envelope.version.clone());
            let mismatch = if envelope.version != crate::SERVER_VERSION {
                Some("version")
            } else if envelope.worker_process != self.worker_process {
                Some("workerProcess")
            } else if envelope.target_process != self.target.process {
                Some("targetProcess")
            } else if envelope.target_thread != self.target.thread {
                Some("targetThread")
            } else if envelope.target_window != self.target.hwnd {
                Some("targetWindow")
            } else if envelope.desktop.get("expectedDesktopName").and_then(serde_json::Value::as_str)
                != Some(self.expected_desktop.as_str())
            {
                Some("expectedDesktopName")
            } else {
                None
            };
            if let Some(field) = mismatch {
                self.identity_mismatch = Some(field);
                return Err(failure(
                    "print_window_worker_identity_mismatch",
                    format!("PrintWindow worker reply does not match the requested {field}."),
                ));
            }
            if let Reply::Progress { progress } = &envelope.reply {
                if envelope.desktop.get("bindingVerified") != Some(&json!(true))
                    || envelope
                        .desktop
                        .get("threadDesktopName")
                        .and_then(serde_json::Value::as_str)
                        != Some(self.expected_desktop.as_str())
                {
                    return Err(failure(
                        "print_window_worker_desktop_unverified",
                        "Worker progress desktop binding was not confirmed.",
                    ));
                }
                if progress.sequence > MAX_PROGRESS_RECORDS
                    || progress.sequence
                        != self.progress.map_or(1, |previous| previous.sequence + 1)
                    || self
                        .progress
                        .is_some_and(|previous| progress.elapsed_ms < previous.elapsed_ms)
                {
                    return Err(failure(
                        "print_window_worker_progress_invalid",
                        "Worker progress exceeds its limit or has invalid sequence/timing.",
                    ));
                }
                self.progress = Some(*progress);
                continue;
            }
            if let Reply::Frame { frame } = &envelope.reply {
                if envelope.desktop.get("bindingVerified") != Some(&json!(true))
                    || envelope.desktop.get("cleanupCompleted") != Some(&json!(true))
                {
                    return Err(failure(
                        "print_window_worker_desktop_unverified",
                        "Worker frame desktop binding or cleanup was not confirmed.",
                    ));
                }
                self.expected_bytes = validate_header(frame, self.budget)?;
                self.pixels
                    .try_reserve_exact(self.expected_bytes)
                    .map_err(|error| {
                        failure(
                            "print_window_worker_allocation_failed",
                            format!("Worker frame allocation failed: {error}"),
                        )
                    })?;
            }
            self.envelope = Some(envelope);
        }
        if bytes.len() > self.expected_bytes.saturating_sub(self.pixels.len()) {
            return Err(failure(
                "print_window_worker_reply_invalid",
                "Worker sent bytes beyond its declared frame.",
            ));
        }
        self.pixels.extend_from_slice(bytes);
        Ok(())
    }

    fn produced(&self) -> Option<bool> {
        match &self.envelope.as_ref()?.reply {
            Reply::Progress { .. } => None,
            Reply::Frame { .. } => Some(true),
            Reply::NoFrame => Some(false),
            Reply::Error { payload, .. } => payload
                .get("printWindowFrameProduced")
                .or_else(|| payload.get("captureProduced"))
                .and_then(serde_json::Value::as_bool),
        }
    }

    fn readback_completed(&self) -> Option<bool> {
        match &self.envelope.as_ref()?.reply {
            Reply::Progress { .. } => None,
            Reply::Frame { .. } => Some(self.pixels.len() == self.expected_bytes),
            Reply::NoFrame => Some(false),
            Reply::Error { payload, .. } => payload
                .get("captureFrameReadbackCompleted")
                .and_then(serde_json::Value::as_bool),
        }
    }

    fn finish(self) -> Result<CapturedFrame, ProviderError> {
        let envelope = self.envelope.ok_or_else(|| {
            failure(
                "print_window_worker_reply_invalid",
                "Worker closed IPC without a final reply header.",
            )
        })?;
        match envelope.reply {
            Reply::Progress { .. } => Err(failure(
                "print_window_worker_reply_invalid",
                "Worker closed IPC without a final reply header.",
            )),
            Reply::Frame { frame } => {
                if self.pixels.len() != self.expected_bytes {
                    return Err(failure(
                        "print_window_worker_reply_invalid",
                        "Worker closed IPC before its full frame arrived.",
                    ));
                }
                Ok(CapturedFrame {
                    width: frame.width,
                    height: frame.height,
                    left: frame.left,
                    top: frame.top,
                    source_width: frame.source_width,
                    source_height: frame.source_height,
                    all_black: frame.all_black,
                    rgba: self.pixels,
                })
            }
            Reply::NoFrame => {
                let mut error = failure("print_window_no_frame", "PrintWindow returned no frame.");
                error
                    .payload
                    .insert("printWindowFrameProduced".to_string(), json!(false));
                error
                    .payload
                    .insert("captureProduced".to_string(), json!(false));
                error
                    .payload
                    .insert("captureFrameReadbackCompleted".to_string(), json!(false));
                Err(error)
            }
            Reply::Error {
                code,
                message,
                payload,
            } => Err(ProviderError::new(code, message, payload)),
        }
    }
}

fn validate_header(frame: &FrameHeader, budget: FrameByteBudget) -> Result<usize, ProviderError> {
    for (width, height) in [
        (frame.width, frame.height),
        (frame.source_width, frame.source_height),
    ] {
        if width == 0 || height == 0 || width > MAX_DIMENSION || height > MAX_DIMENSION {
            return Err(failure(
                "print_window_worker_reply_invalid",
                "Worker frame dimensions are invalid.",
            ));
        }
        budget
            .validate(width, height, "print_window_worker_reply")
            .map_err(|error| error.into_provider_error("print-window"))?;
    }
    let expected = u64::from(frame.width) * u64::from(frame.height) * 4;
    if u64::try_from(frame.byte_count).ok() != Some(expected)
        || i64::from(frame.left) + i64::from(frame.width) > i64::from(i32::MAX)
        || i64::from(frame.top) + i64::from(frame.height) > i64::from(i32::MAX)
    {
        return Err(failure(
            "print_window_worker_reply_invalid",
            "Worker frame extent or byte count is invalid.",
        ));
    }
    usize::try_from(expected).map_err(|_| {
        failure(
            "print_window_worker_reply_invalid",
            "Worker frame cannot fit this process address space.",
        )
    })
}

fn failure(reason: &str, message: impl Into<String>) -> ProviderError {
    let mut error = ProviderError::unavailable(message);
    error
        .payload
        .insert("route".to_string(), json!("print-window"));
    error
        .payload
        .insert("captureStage".to_string(), json!("print_window_worker"));
    error
        .payload
        .insert("degradedReason".to_string(), json!(reason));
    error
        .payload
        .insert("captureReliable".to_string(), json!(false));
    error
        .payload
        .insert("captureOutputDelivered".to_string(), json!(false));
    error.payload.insert("dispatched".to_string(), json!(false));
    error.payload.insert("verified".to_string(), json!(false));
    error
}

fn native_failure(operation: &str, error: windows::core::Error) -> ProviderError {
    failure(
        "print_window_worker_io_failed",
        format!("{operation} failed: {error}"),
    )
}

fn is_code(error: &windows::core::Error, code: WIN32_ERROR) -> bool {
    error.code() == HRESULT::from_win32(code.0)
}

fn handle(owner: &OwnedHandle) -> HANDLE {
    HANDLE(owner.as_raw_handle())
}

fn own(raw: HANDLE) -> OwnedHandle {
    // All callers pass newly created, valid, non-inherited handles exactly once.
    unsafe { OwnedHandle::from_raw_handle(raw.0) }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IoKind {
    Connect,
    Admit,
    Read,
}

struct IoCompletion {
    bytes: usize,
    eof: bool,
}

struct PipeIo {
    pipe: OwnedHandle,
    event: OwnedHandle,
    overlapped: Box<OVERLAPPED>,
    buffer: Box<[u8; IO_BYTES]>,
    pending: bool,
}

// The OVERLAPPED and buffer allocations never move, and WORKER serializes all
// access. A pending allocation is retained in that static slot until completion.
unsafe impl Send for PipeIo {}

impl PipeIo {
    fn create(name: &str) -> Result<Self, ProviderError> {
        let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let raw = unsafe {
            CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                IO_BYTES as u32,
                IO_BYTES as u32,
                0,
                None,
            )
        };
        if raw.is_invalid() {
            return Err(native_failure(
                "CreateNamedPipeW",
                windows::core::Error::from_win32(),
            ));
        }
        let pipe = own(raw);
        let event = own(unsafe { CreateEventW(None, true, false, None) }
            .map_err(|error| native_failure("CreateEventW", error))?);
        Ok(Self {
            pipe,
            event,
            overlapped: Box::default(),
            buffer: Box::new([0; IO_BYTES]),
            pending: false,
        })
    }

    fn start(&mut self, kind: IoKind) -> Result<Option<IoCompletion>, ProviderError> {
        unsafe { ResetEvent(handle(&self.event)) }
            .map_err(|error| native_failure("ResetEvent", error))?;
        *self.overlapped = OVERLAPPED {
            hEvent: handle(&self.event),
            ..Default::default()
        };
        self.buffer[0] = 1;
        let result = match kind {
            IoKind::Connect => unsafe {
                ConnectNamedPipe(handle(&self.pipe), Some(&mut *self.overlapped))
            },
            IoKind::Admit => unsafe {
                WriteFile(
                    handle(&self.pipe),
                    Some(&self.buffer[..1]),
                    None,
                    Some(&mut *self.overlapped),
                )
            },
            IoKind::Read => unsafe {
                ReadFile(
                    handle(&self.pipe),
                    Some(&mut self.buffer[..]),
                    None,
                    Some(&mut *self.overlapped),
                )
            },
        };
        match result {
            Ok(()) => {
                self.pending = true;
                Ok(None)
            }
            Err(error) if is_code(&error, ERROR_IO_PENDING) => {
                self.pending = true;
                Ok(None)
            }
            Err(error) if kind == IoKind::Connect && is_code(&error, ERROR_PIPE_CONNECTED) => {
                Ok(Some(IoCompletion {
                    bytes: 0,
                    eof: false,
                }))
            }
            Err(error) if kind == IoKind::Read && is_code(&error, ERROR_BROKEN_PIPE) => {
                Ok(Some(IoCompletion {
                    bytes: 0,
                    eof: true,
                }))
            }
            Err(error) => Err(native_failure("Overlapped pipe operation", error)),
        }
    }

    fn poll(&mut self) -> Result<Option<IoCompletion>, ProviderError> {
        let mut bytes = 0;
        match unsafe {
            GetOverlappedResult(handle(&self.pipe), &*self.overlapped, &mut bytes, false)
        } {
            Ok(()) => {
                self.pending = false;
                if bytes as usize > self.buffer.len() {
                    return Err(failure(
                        "print_window_worker_io_failed",
                        "Overlapped byte count exceeds its pinned buffer.",
                    ));
                }
                Ok(Some(IoCompletion {
                    bytes: bytes as usize,
                    eof: false,
                }))
            }
            Err(error) if is_code(&error, ERROR_IO_INCOMPLETE) => Ok(None),
            Err(error) if is_code(&error, ERROR_BROKEN_PIPE) => {
                self.pending = false;
                Ok(Some(IoCompletion {
                    bytes: 0,
                    eof: true,
                }))
            }
            Err(error) if is_code(&error, ERROR_OPERATION_ABORTED) => {
                self.pending = false;
                Err(native_failure("Cancelled pipe completion", error))
            }
            // Other query errors do not establish that kernel I/O has completed.
            Err(error) => Err(native_failure("GetOverlappedResult", error)),
        }
    }
}

struct CaptureChild {
    child: Child,
    io: PipeIo,
    status: Option<ExitStatus>,
    evidence: JsonObject,
    expected_desktop: String,
    wait_observation: WaitObservation,
}

#[derive(Default)]
struct WaitObservation {
    calls: u64,
    signals: u64,
    timeouts: u64,
}

impl CaptureChild {
    fn wait_for_progress(&mut self, deadline: Instant) -> Result<(), ProviderError> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        let mut handles = [HANDLE::default(); 2];
        let mut count = 0;
        if self.io.pending {
            handles[count] = handle(&self.io.event);
            count += 1;
        }
        // An observed exit must not repeatedly wake a still-pending pipe wait.
        if self.status.is_none() {
            handles[count] = HANDLE(self.child.as_raw_handle());
            count += 1;
        }
        if count == 0 {
            return Err(failure(
                "print_window_worker_wait_invalid",
                "No pending I/O or child exit remains to wait for.",
            ));
        }
        self.wait_observation.calls = self.wait_observation.calls.saturating_add(1);
        let timeout = remaining.as_millis().clamp(1, u128::from(u32::MAX - 1)) as u32;
        let result = unsafe { WaitForMultipleObjects(&handles[..count], false, timeout) };
        if result == WAIT_FAILED {
            return Err(native_failure(
                "WaitForMultipleObjects",
                windows::core::Error::from_win32(),
            ));
        }
        if result == WAIT_STATUS_TIMEOUT {
            self.wait_observation.timeouts = self.wait_observation.timeouts.saturating_add(1);
            return Ok(());
        }
        if (WAIT_OBJECT_0.0..WAIT_OBJECT_0.0 + count as u32).contains(&result.0) {
            self.wait_observation.signals = self.wait_observation.signals.saturating_add(1);
            return Ok(());
        }
        Err(failure(
            "print_window_worker_wait_failed",
            format!("Native worker wait returned unexpected status {}.", result.0),
        ))
    }

    fn query_exit(&mut self) -> Result<(), ProviderError> {
        if self.status.is_none() {
            self.status = self.child.try_wait().map_err(|error| {
                failure(
                    "print_window_worker_exit_query_failed",
                    format!("Worker exit query failed: {error}"),
                )
            })?;
        }
        Ok(())
    }

    fn wait_io(&mut self, kind: IoKind, deadline: Instant) -> Result<IoCompletion, ProviderError> {
        if Instant::now() >= deadline {
            return Err(failure(
                "print_window_worker_timeout",
                "PrintWindow worker wait deadline expired before IPC submission.",
            ));
        }
        if let Some(completed) = self.io.start(kind)? {
            return Ok(completed);
        }
        loop {
            if let Some(completed) = self.io.poll()? {
                return Ok(completed);
            }
            self.query_exit()?;
            if kind != IoKind::Read && self.status.is_some() {
                return Err(failure(
                    "print_window_worker_exited",
                    "Worker exited before IPC admission completed.",
                ));
            }
            if Instant::now() >= deadline {
                return Err(failure(
                    "print_window_worker_timeout",
                    "PrintWindow worker wait deadline expired.",
                ));
            }
            self.wait_for_progress(deadline)?;
        }
    }

    fn run(
        &mut self,
        target: Target,
        budget: FrameByteBudget,
        deadline: Instant,
    ) -> Result<CapturedFrame, ProviderError> {
        self.wait_io(IoKind::Connect, deadline)?;
        let mut client_process = 0;
        unsafe { GetNamedPipeClientProcessId(handle(&self.io.pipe), &mut client_process) }
            .map_err(|error| native_failure("GetNamedPipeClientProcessId", error))?;
        if client_process != self.child.id() {
            return Err(failure(
                "print_window_worker_identity_mismatch",
                "IPC client is not the retained worker process.",
            ));
        }
        self.evidence
            .insert("pipeClientProcessVerified".to_string(), json!(true));
        let admission = self.wait_io(IoKind::Admit, deadline)?;
        if admission.bytes != 1 {
            return Err(failure(
                "print_window_worker_io_failed",
                "Worker admission byte was not delivered.",
            ));
        }
        self.evidence
            .insert("workerRequestSubmitted".to_string(), json!(true));
        let mut reader = ReplyReader::new(target, self.child.id(), budget, &self.expected_desktop);
        loop {
            let completed = self.wait_io(IoKind::Read, deadline)?;
            if completed.eof {
                break;
            }
            let pushed = reader.push(&self.io.buffer[..completed.bytes]);
            attach_progress(&mut self.evidence, reader.progress.as_ref());
            self.evidence.insert(
                "workerReplyHeaderParsed".to_string(),
                json!(reader.reported_version.is_some()),
            );
            if let Some(version) = &reader.reported_version {
                self.evidence.insert(
                    "replyVersionExpected".to_string(),
                    json!(crate::SERVER_VERSION),
                );
                self.evidence
                    .insert("replyVersionReported".to_string(), json!(version));
            }
            if let Some(field) = reader.identity_mismatch {
                self.evidence.insert("replyIdentityMismatch".to_string(), json!(field));
            }
            self.evidence.insert(
                "workerReplyReceived".to_string(),
                json!(reader.envelope.is_some()),
            );
            self.evidence
                .insert("frameProduced".to_string(), json!(reader.produced()));
            self.evidence.insert(
                "frameReadbackCompleted".to_string(),
                json!(reader.readback_completed()),
            );
            if let Some(envelope) = &reader.envelope {
                self.evidence
                    .insert("desktop".to_string(), json!(envelope.desktop));
                if let Reply::Error { code, message, payload } = &envelope.reply {
                    self.evidence.insert("workerReportedError".to_string(), json!({
                        "code":code,"message":message,"payload":payload,
                    }));
                    if payload.get("workerProgressWriteFailed") == Some(&json!(true)) {
                        self.evidence.insert("workerProgressWriteFailure".to_string(), json!({
                            "stage":payload.get("workerProgressWriteStage"),
                            "sequence":payload.get("workerProgressWriteSequence"),
                            "code":code,"message":message,
                        }));
                    }
                }
            }
            pushed?;
        }
        self.evidence
            .insert("workerIpcEofObserved".to_string(), json!(true));
        self.evidence.insert(
            "workerReplyCompleted".to_string(),
            json!(reader.envelope.is_some() && reader.pixels.len() == reader.expected_bytes),
        );
        loop {
            self.query_exit()?;
            if self.status.is_some() {
                break;
            }
            if Instant::now() >= deadline {
                return Err(failure(
                    "print_window_worker_timeout",
                    "Worker replied but did not exit before its wait deadline.",
                ));
            }
            self.wait_for_progress(deadline)?;
        }
        if self.status.as_ref().and_then(ExitStatus::code) != Some(0) {
            return Err(failure(
                "print_window_worker_exited",
                "Worker did not exit successfully.",
            ));
        }
        reader.finish()
    }

    fn cleanup(&mut self) -> JsonObject {
        self.evidence
            .insert("workerCleanupAttempted".to_string(), json!(true));
        if self.io.pending {
            self.evidence
                .insert("ioCancellationAttempted".to_string(), json!(true));
            let cancellation =
                unsafe { CancelIoEx(handle(&self.io.pipe), Some(&*self.io.overlapped)) };
            self.evidence.insert(
                "ioCancellationAcknowledged".to_string(),
                json!(cancellation.is_ok()),
            );
            if let Err(error) = cancellation {
                self.evidence.insert(
                    "ioCancellationFailure".to_string(),
                    json!(error.to_string()),
                );
            }
        }
        if let Err(error) = self.query_exit() {
            self.evidence
                .insert("workerExitQueryFailure".to_string(), json!(error.message));
        }
        if self.status.is_none() {
            self.evidence
                .insert("workerTerminationAttempted".to_string(), json!(true));
            let terminated = self.child.kill();
            self.evidence.insert(
                "workerTerminationAcknowledged".to_string(),
                json!(terminated.is_ok()),
            );
            if let Err(error) = terminated {
                self.evidence.insert(
                    "workerTerminationFailure".to_string(),
                    json!(error.to_string()),
                );
            }
        }
        let deadline = Instant::now() + CLEANUP_TIMEOUT;
        while (self.status.is_none() || self.io.pending) && Instant::now() < deadline {
            if self.io.pending
                && let Err(error) = self.io.poll()
            {
                self.evidence
                    .insert("ioCompletionFailure".to_string(), json!(error.message));
                if self.io.pending {
                    // A signaled event plus an unconfirmed completion must not spin.
                    // Keep the pinned allocation for a later explicit cleanup attempt.
                    break;
                }
            }
            if let Err(error) = self.query_exit() {
                self.evidence
                    .insert("workerExitQueryFailure".to_string(), json!(error.message));
                break;
            }
            if (self.status.is_none() || self.io.pending)
                && let Err(error) = self.wait_for_progress(deadline)
            {
                self.evidence
                    .insert("workerCleanupWaitFailure".to_string(), json!(error.message));
                break;
            }
        }
        self.evidence.insert(
            "workerWaitMechanism".to_string(),
            json!("native_event_and_process"),
        );
        self.evidence.insert(
            "workerWaitCalls".to_string(),
            json!(self.wait_observation.calls),
        );
        self.evidence.insert(
            "workerWaitSignals".to_string(),
            json!(self.wait_observation.signals),
        );
        self.evidence.insert(
            "workerWaitTimeouts".to_string(),
            json!(self.wait_observation.timeouts),
        );
        self.evidence.insert(
            "workerExitObserved".to_string(),
            json!(self.status.is_some()),
        );
        self.evidence.insert(
            "workerExitCode".to_string(),
            json!(self.status.as_ref().and_then(ExitStatus::code)),
        );
        self.evidence
            .insert("ioCompleted".to_string(), json!(!self.io.pending));
        let complete = self.status.is_some() && !self.io.pending;
        self.evidence
            .insert("cleanupPending".to_string(), json!(!complete));
        self.evidence
            .insert("pendingProcessRetained".to_string(), json!(!complete));
        self.evidence.clone()
    }
}

struct WorkerState {
    job: Option<OwnedHandle>,
    active: Option<CaptureChild>,
}

impl WorkerState {
    fn ensure_idle(&mut self) -> Result<(), ProviderError> {
        if let Some(active) = &mut self.active {
            let evidence = active.cleanup();
            if active.status.is_none() || active.io.pending {
                return Err(pending_cleanup_error(evidence));
            }
            self.active.take();
        }
        Ok(())
    }

    fn job(&mut self) -> Result<HANDLE, ProviderError> {
        if self.job.is_none() {
            let job = own(unsafe { CreateJobObjectW(None, None) }
                .map_err(|error| native_failure("CreateJobObjectW", error))?);
            let information = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
                BasicLimitInformation:
                    windows::Win32::System::JobObjects::JOBOBJECT_BASIC_LIMIT_INFORMATION {
                        LimitFlags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
                        ActiveProcessLimit: 1,
                        ..Default::default()
                    },
                ..Default::default()
            };
            unsafe {
                SetInformationJobObject(
                    handle(&job),
                    JobObjectExtendedLimitInformation,
                    (&information as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of_val(&information) as u32,
                )
            }
            .map_err(|error| native_failure("SetInformationJobObject", error))?;
            self.job = Some(job);
        }
        Ok(handle(self.job.as_ref().ok_or_else(|| {
            failure(
                "print_window_worker_job_failed",
                "Capture job is unavailable.",
            )
        })?))
    }
}

fn resolve_executable() -> Result<PathBuf, ProviderError> {
    if let Some(configured) = std::env::var_os(WORKER_ENV) {
        let path = PathBuf::from(configured);
        if !path.is_absolute() {
            return Err(failure(
                "print_window_worker_executable_invalid",
                "Configured PrintWindow worker path must be absolute.",
            ));
        }
        inspect_executable(&path)?;
        return Ok(path);
    }
    let current = std::env::current_exe().map_err(|error| {
        failure(
            "print_window_worker_executable_unavailable",
            format!("Current executable is unavailable: {error}"),
        )
    })?;
    if current
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case(WORKER_NAME))
    {
        inspect_executable(&current)?;
        return Ok(current);
    }
    for directory in current.ancestors().skip(1).take(5) {
        let candidate = directory.join(WORKER_NAME);
        match fs::metadata(&candidate) {
            Ok(metadata) if metadata.is_file() => return Ok(candidate),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(failure(
                    "print_window_worker_executable_unavailable",
                    format!("Worker inspection failed: {error}"),
                ));
            }
        }
    }
    Err(failure(
        "print_window_worker_executable_unavailable",
        "Native PrintWindow worker executable is unavailable.",
    ))
}

fn inspect_executable(path: &std::path::Path) -> Result<(), ProviderError> {
    let metadata = fs::metadata(path).map_err(|error| {
        failure(
            "print_window_worker_executable_unavailable",
            format!("Worker inspection failed: {error}"),
        )
    })?;
    if !metadata.is_file() {
        return Err(failure(
            "print_window_worker_executable_invalid",
            "Worker executable must be a file.",
        ));
    }
    Ok(())
}

fn desktop_name(desktop: HDESK) -> Result<String, ProviderError> {
    let mut needed = 0;
    let sizing = unsafe {
        GetUserObjectInformationW(HANDLE(desktop.0), UOI_NAME, None, 0, Some(&mut needed))
    };
    if let Err(error) = sizing
        && !is_code(
            &error,
            windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER,
        )
    {
        return Err(native_failure("GetUserObjectInformationW(size)", error));
    }
    if needed == 0 || needed as usize > MAX_HEADER_BYTES || needed % 2 != 0 {
        return Err(failure(
            "print_window_worker_desktop_unavailable",
            "Desktop name size is invalid.",
        ));
    }
    let mut name = vec![0u16; needed as usize / 2];
    unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            needed,
            None,
        )
    }
    .map_err(|error| native_failure("GetUserObjectInformationW(name)", error))?;
    let length = name
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(name.len());
    let name = String::from_utf16(&name[..length]).map_err(|error| {
        failure(
            "print_window_worker_desktop_unavailable",
            format!("Desktop name is invalid UTF-16: {error}"),
        )
    })?;
    if name.is_empty() {
        return Err(failure(
            "print_window_worker_desktop_unavailable",
            "Desktop name is empty.",
        ));
    }
    Ok(name)
}

fn current_desktop_name() -> Result<String, ProviderError> {
    let desktop = unsafe { GetThreadDesktop(GetCurrentThreadId()) }
        .map_err(|error| native_failure("GetThreadDesktop", error))?;
    desktop_name(desktop)
}

fn desktop_cleanup_failure(frame: Option<&CapturedFrame>) -> ProviderError {
    let mut error = failure(
        "print_window_worker_desktop_cleanup_failed",
        "Worker desktop cleanup was not confirmed; frame output was withheld.",
    );
    for key in ["captureProduced", "captureFrameReadbackCompleted"] {
        error.payload.insert(key.into(), json!(frame.is_some()));
    }
    if let Some(frame) = frame {
        frame.attach_source_dimensions(&mut error);
    }
    error
}

impl CapturedFrame {
    fn attach_source_dimensions(&self, error: &mut ProviderError) {
        super::screenshot::attach_print_window_source_dimensions(
            &mut error.payload,
            (self.source_width, self.source_height),
            (self.width, self.height),
        );
    }
}

fn capture_on_desktop(
    expected: &str,
    capture: impl FnOnce(&JsonObject) -> Result<Option<CapturedFrame>, ProviderError>,
) -> (Result<Option<CapturedFrame>, ProviderError>, JsonObject) {
    let mut data = json!({
        "expectedDesktopName":expected,"threadDesktopName":null,
        "bindingAttempted":false,"bindingAcknowledged":null,"bindingVerified":false,
        "restoreAttempted":false,"restoreAcknowledged":null,"restoreVerified":null,
        "desktopHandleCloseAttempted":false,"desktopHandleClosed":null,
        "desktopHandleRetained":false,"cleanupCompleted":true,"desktopSwitchAttempted":false,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let previous = match unsafe { GetThreadDesktop(GetCurrentThreadId()) } {
        Ok(desktop) => desktop,
        Err(error) => return (Err(native_failure("GetThreadDesktop(worker)", error)), data),
    };
    let previous_name = match desktop_name(previous) {
        Ok(name) => name,
        Err(error) => return (Err(error), data),
    };
    data.insert("threadDesktopName".to_string(), json!(previous_name));
    if previous_name == expected {
        data.insert("bindingVerified".to_string(), json!(true));
        return (capture(&data), data);
    }
    let name: Vec<u16> = expected.encode_utf16().chain(Some(0)).collect();
    let opened = match unsafe {
        OpenDesktopW(
            PCWSTR(name.as_ptr()),
            DESKTOP_CONTROL_FLAGS(0),
            false,
            DESKTOP_READOBJECTS.0 | DESKTOP_WRITEOBJECTS.0,
        )
    } {
        Ok(opened) => opened,
        Err(error) => return (Err(native_failure("OpenDesktopW(worker)", error)), data),
    };
    data.insert("bindingAttempted".to_string(), json!(true));
    let bound = unsafe { SetThreadDesktop(opened) };
    data.insert("bindingAcknowledged".to_string(), json!(bound.is_ok()));
    if let Err(error) = bound {
        data.insert("desktopHandleCloseAttempted".to_string(), json!(true));
        let closed = unsafe { CloseDesktop(opened) };
        data.insert("desktopHandleClosed".to_string(), json!(closed.is_ok()));
        data.insert("desktopHandleRetained".to_string(), json!(closed.is_err()));
        data.insert("cleanupCompleted".to_string(), json!(closed.is_ok()));
        return (Err(native_failure("SetThreadDesktop(worker)", error)), data);
    }
    let mut result = current_desktop_name().and_then(|observed| {
        data.insert("threadDesktopName".to_string(), json!(observed));
        if observed != expected {
            return Err(failure(
                "print_window_worker_desktop_unverified",
                "Worker desktop readback does not match its caller.",
            ));
        }
        data.insert("bindingVerified".to_string(), json!(true));
        capture(&data)
    });
    data.insert("restoreAttempted".to_string(), json!(true));
    let restored = unsafe { SetThreadDesktop(previous) };
    data.insert("restoreAcknowledged".to_string(), json!(restored.is_ok()));
    let restored_name = if restored.is_ok() {
        current_desktop_name()
    } else {
        Err(failure(
            "print_window_worker_desktop_cleanup_failed",
            "Worker desktop restoration failed.",
        ))
    };
    let restore_verified = restored_name
        .as_ref()
        .is_ok_and(|name| *name == previous_name);
    data.insert("restoreVerified".to_string(), json!(restore_verified));
    let closed = if restore_verified {
        data.insert("desktopHandleCloseAttempted".to_string(), json!(true));
        unsafe { CloseDesktop(opened) }
            .map_err(|error| native_failure("CloseDesktop(worker)", error))
    } else {
        Err(failure(
            "print_window_worker_desktop_cleanup_failed",
            "Worker desktop handle remains retained until process exit.",
        ))
    };
    data.insert("desktopHandleClosed".to_string(), json!(closed.is_ok()));
    data.insert("desktopHandleRetained".to_string(), json!(closed.is_err()));
    let cleanup_complete = restore_verified && closed.is_ok();
    data.insert("cleanupCompleted".to_string(), json!(cleanup_complete));
    if !cleanup_complete && let Ok(frame) = &result {
        result = Err(desktop_cleanup_failure(frame.as_ref()));
    }
    if let Err(error) = restored {
        data.insert("restoreFailure".to_string(), json!(error.to_string()));
    }
    if let Err(error) = restored_name {
        data.insert("restoreReadbackFailure".to_string(), json!(error.message));
    }
    if let Err(error) = closed {
        data.insert(
            "desktopHandleCloseFailure".to_string(),
            json!(error.message),
        );
    }
    (result, data)
}

pub(crate) fn capture(bound: VisualTarget, budget: FrameByteBudget) -> Result<WorkerFrame, ProviderError> {
    let target = Target::checked(bound, TargetIdentity::capture(bound.0)).map_err(worker_not_created)?;
    let executable = resolve_executable().map_err(worker_not_created)?;
    capture_using(target, budget, |pipe, target, budget, desktop| {
        let mut command = Command::new(executable);
        command.args([
            WORKER_FLAG.to_string(),
            pipe.to_string(),
            std::process::id().to_string(),
            target.hwnd.to_string(),
            target.process.to_string(),
            target.thread.to_string(),
            budget.max_bytes().to_string(),
            desktop.to_string(),
        ]);
        command
    })
}

fn worker_not_created(mut error: ProviderError) -> ProviderError {
    for key in [
        "printWindowFrameProduced",
        "captureProduced",
        "captureFrameReadbackCompleted",
    ] {
        error.payload.insert(key.to_string(), json!(false));
    }
    let mut evidence = json!({
        "executionPolicy":"isolated_process_bounded_wait",
        "workerObservationScope":"current_request",
        "workerProcessCreationAttempted":false,"workerProcessCreationSucceeded":false,
        "workerRequestSubmitted":false,"workerReplyHeaderParsed":false,
        "workerReplyReceived":false,"workerReplyCompleted":false,
        "workerIpcEofObserved":false,
        "frameProduced":false,"frameReadbackCompleted":false,
        "cleanupPending":false,"pendingProcessRetained":false,
        "resourceReleaseVerified":false,
        "dispatched":false,"verified":false,"systemInputDispatched":false,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    attach_progress(&mut evidence, None);
    error
        .payload
        .entry("printWindowWorker".to_string())
        .or_insert(json!(evidence));
    error
}

fn pending_cleanup_error(previous: JsonObject) -> ProviderError {
    let mut error = worker_not_created(failure(
        "print_window_worker_cleanup_pending",
        "Previous worker cleanup is pending; no new worker was created.",
    ));
    error.payload["printWindowWorker"]["cleanupPending"] = json!(true);
    error.payload["printWindowWorker"]["pendingProcessRetained"] = json!(true);
    error.payload["printWindowWorker"]["previousWorkerCleanup"] = json!(previous);
    error
}

fn unavailable_worker_state(reason: &str, message: &str) -> ProviderError {
    let mut error = worker_not_created(failure(reason, message));
    error.payload["printWindowWorker"]["workerStateObserved"] = json!(false);
    error.payload["printWindowWorker"]["cleanupPending"] = serde_json::Value::Null;
    error.payload["printWindowWorker"]["pendingProcessRetained"] = serde_json::Value::Null;
    error
}

fn capture_using(
    target: Target,
    budget: FrameByteBudget,
    command: impl FnOnce(&str, Target, FrameByteBudget, &str) -> Command,
) -> Result<WorkerFrame, ProviderError> {
    let mut state = match WORKER.try_lock() {
        Ok(state) => state,
        Err(TryLockError::WouldBlock) => {
            return Err(unavailable_worker_state(
                "print_window_worker_busy",
                "Another PrintWindow worker request is active.",
            ));
        }
        Err(TryLockError::Poisoned(_)) => {
            return Err(unavailable_worker_state(
                "print_window_worker_state_failed",
                "PrintWindow worker state is unavailable; no worker was created.",
            ));
        }
    };
    state.ensure_idle()?;
    let expected_desktop = current_desktop_name().map_err(worker_not_created)?;
    let job = state.job().map_err(worker_not_created)?;
    let pipe_name = format!(
        r"\\.\pipe\wcm-print-{}-{}",
        std::process::id(),
        NEXT_PIPE.fetch_add(1, Ordering::Relaxed)
    );
    let io = PipeIo::create(&pipe_name).map_err(worker_not_created)?;
    let child = command(&pipe_name, target, budget, &expected_desktop)
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            let mut error = worker_not_created(failure(
                "print_window_worker_start_failed",
                format!("Worker process creation failed: {error}"),
            ));
            error.payload["printWindowWorker"]["workerProcessCreationAttempted"] = json!(true);
            error
        })?;
    let mut evidence = json!({
        "executionPolicy":"isolated_process_bounded_wait",
        "workerObservationScope":"current_request",
        "workerProcessCreationAttempted":true,"workerProcessCreationSucceeded":true,
        "workerProcessId":child.id(),"workerWaitTimeoutMs":WAIT_TIMEOUT.as_millis(),
        "workerCleanupTimeoutMs":CLEANUP_TIMEOUT.as_millis(),
        "workerRequestSubmitted":false,"workerReplyHeaderParsed":false,
        "workerReplyReceived":false,"workerReplyCompleted":false,
        "workerIpcEofObserved":false,
        "workerTerminationAttempted":false,"workerTerminationAcknowledged":null,
        "ioCancellationAttempted":false,"ioCancellationAcknowledged":null,
        "frameProduced":null,"frameReadbackCompleted":null,
        "ipcHandlesReleased":false,"resourceReleaseVerified":false,
        "dispatched":false,"verified":false,"systemInputDispatched":false,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    attach_progress(&mut evidence, None);
    let deadline = Instant::now() + WAIT_TIMEOUT;
    state.active = Some(CaptureChild {
        child,
        io,
        status: None,
        evidence: evidence.clone(),
        expected_desktop,
        wait_observation: WaitObservation::default(),
    });
    let active = state.active.as_mut().ok_or_else(|| {
        failure(
            "print_window_worker_state_failed",
            "Retained worker is unavailable.",
        )
    })?;
    let assigned = unsafe { AssignProcessToJobObject(job, HANDLE(active.child.as_raw_handle())) };
    active
        .evidence
        .insert("workerJobAssignmentAttempted".to_string(), json!(true));
    active.evidence.insert(
        "workerJobAssignmentAcknowledged".to_string(),
        json!(assigned.is_ok()),
    );
    let mut result = assigned
        .map_err(|error| native_failure("AssignProcessToJobObject", error))
        .and_then(|()| active.run(target, budget, deadline));
    evidence = active.cleanup();
    let cleanup_complete = active.status.is_some() && !active.io.pending;
    if cleanup_complete {
        state.active.take();
        evidence.insert("ipcHandlesReleased".to_string(), json!(true));
    } else if result.is_ok() {
        result = Err(failure(
            "print_window_worker_cleanup_pending",
            "Worker frame arrived but cleanup was not confirmed; output was withheld.",
        ));
    }
    match result {
        Ok(frame) => Ok(WorkerFrame { frame, evidence }),
        Err(mut error) => {
            error
                .payload
                .entry("captureProduced".to_string())
                .or_insert(evidence["frameProduced"].clone());
            error
                .payload
                .entry("captureFrameReadbackCompleted".to_string())
                .or_insert(evidence["frameReadbackCompleted"].clone());
            error
                .payload
                .insert("captureOutputDelivered".to_string(), json!(false));
            error
                .payload
                .insert("printWindowWorker".to_string(), json!(evidence));
            Err(error)
        }
    }
}

fn capture_bound_target(
    owner: TargetIdentity,
    mut identity: impl FnMut() -> Option<TargetIdentity>,
    capture: impl FnOnce() -> Result<Option<CapturedFrame>, ProviderError>,
) -> Result<Option<CapturedFrame>, ProviderError> {
    let mut check = |produced| {
        let current = identity();
        if current == Some(owner) {
            return Ok(());
        }
        Err(super::screenshot::worker_identity_error(current.map(|_| false), produced))
    };
    check(false)?;
    let frame = capture()?;
    if let Some(captured) = &frame {
        check(true).map_err(|mut error| {
            captured.attach_source_dimensions(&mut error);
            error
        })?;
    }
    Ok(frame)
}

pub(crate) fn serve(
    args: &[String],
    capture: impl FnOnce(
        HWND,
        FrameByteBudget,
        &mut ProgressCallback<'_>,
    ) -> Result<Option<CapturedFrame>, ProviderError>,
) -> Result<(), ProviderError> {
    if args.len() != 7 {
        return Err(failure(
            "print_window_worker_arguments_invalid",
            "Capture worker requires pipe, parent, target identity, frame budget and desktop.",
        ));
    }
    let parent: u32 = args[1].parse().map_err(|_| {
        failure(
            "print_window_worker_arguments_invalid",
            "Worker parent PID is invalid.",
        )
    })?;
    let hwnd: isize = args[2].parse().map_err(|_| {
        failure(
            "print_window_worker_arguments_invalid",
            "Worker window handle is invalid.",
        )
    })?;
    let process: u32 = args[3].parse().map_err(|_| {
        failure(
            "print_window_worker_arguments_invalid",
            "Worker target PID is invalid.",
        )
    })?;
    let thread: u32 = args[4].parse().map_err(|_| {
        failure(
            "print_window_worker_arguments_invalid",
            "Worker target thread is invalid.",
        )
    })?;
    let max_bytes: u64 = args[5].parse().map_err(|_| {
        failure(
            "print_window_worker_arguments_invalid",
            "Worker frame budget is invalid.",
        )
    })?;
    if parent == 0
        || process == 0
        || thread == 0
        || !args[0].starts_with(r"\\.\pipe\wcm-print-")
        || args[6].is_empty()
        || args[6].contains('\0')
    {
        return Err(failure(
            "print_window_worker_arguments_invalid",
            "Worker pipe or target identity is invalid.",
        ));
    }
    let mut pipe = open_worker_pipe(&args[0], parent)?;
    let mut admission = [0];
    pipe.read_exact(&mut admission).map_err(|error| {
        failure(
            "print_window_worker_admission_failed",
            format!("Worker admission failed: {error}"),
        )
    })?;
    if admission != [1] {
        return Err(failure(
            "print_window_worker_admission_failed",
            "Worker admission byte is invalid.",
        ));
    }
    let admitted = Instant::now();
    let (result, desktop) = capture_on_desktop(&args[6], |desktop| {
        let target = HWND(hwnd as *mut std::ffi::c_void);
        let mut progress = ProgressWriter {
            pipe: &mut pipe,
            target: Target { hwnd, process, thread },
            desktop: json!({
                "expectedDesktopName":desktop["expectedDesktopName"],
                "threadDesktopName":desktop["threadDesktopName"],
                "bindingVerified":desktop["bindingVerified"],
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            admitted,
            sequence: 0,
        };
        progress.report(CaptureStage::TargetIdentityQuery)?;
        capture_bound_target(
            TargetIdentity { process, thread },
            || TargetIdentity::capture(target),
            || capture(target, FrameByteBudget::new(max_bytes), &mut |stage| progress.report(stage)),
        )
    });
    let (reply, pixels) = capture_reply(result);
    write_reply(
        &mut pipe,
        Envelope {
            version: crate::SERVER_VERSION.to_string(),
            worker_process: std::process::id(),
            target_process: process,
            target_thread: thread,
            reply,
            target_window: hwnd,
            desktop,
        },
        &pixels,
    )
}

fn capture_reply(result: Result<Option<CapturedFrame>, ProviderError>) -> (Reply, Vec<u8>) {
    match result {
        Ok(Some(frame)) => (
            Reply::Frame {
                frame: FrameHeader {
                    width: frame.width,
                    height: frame.height,
                    left: frame.left,
                    top: frame.top,
                    source_width: frame.source_width,
                    source_height: frame.source_height,
                    byte_count: frame.rgba.len(),
                    all_black: frame.all_black,
                },
            },
            frame.rgba,
        ),
        Ok(None) => (Reply::NoFrame, Vec::new()),
        Err(error) => (
            Reply::Error {
                code: error.code,
                message: error.message,
                payload: error.payload,
            },
            Vec::new(),
        ),
    }
}

fn open_worker_pipe(name: &str, parent: u32) -> Result<File, ProviderError> {
    let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let pipe = own(unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map_err(|error| native_failure("Open worker pipe", error))?);
    let mut server_process = 0;
    unsafe { GetNamedPipeServerProcessId(handle(&pipe), &mut server_process) }
        .map_err(|error| native_failure("GetNamedPipeServerProcessId", error))?;
    if server_process != parent {
        return Err(failure(
            "print_window_worker_identity_mismatch",
            "Worker pipe server does not match its parent PID.",
        ));
    }
    Ok(File::from(pipe))
}

struct ProgressWriter<'a> {
    pipe: &'a mut dyn Write,
    target: Target,
    desktop: JsonObject,
    admitted: Instant,
    sequence: u8,
}

impl ProgressWriter<'_> {
    fn report(&mut self, stage: CaptureStage) -> Result<(), ProviderError> {
        if self.sequence >= MAX_PROGRESS_RECORDS {
            return Err(failure(
                "print_window_worker_progress_invalid",
                "Worker progress exceeds its record limit.",
            ));
        }
        let sequence = self.sequence + 1;
        write_reply(
            self.pipe,
            Envelope {
                version: crate::SERVER_VERSION.to_string(),
                worker_process: std::process::id(),
                target_process: self.target.process,
                target_thread: self.target.thread,
                target_window: self.target.hwnd,
                desktop: self.desktop.clone(),
                reply: Reply::Progress {
                    progress: Progress {
                        stage,
                        sequence,
                        elapsed_ms: u64::try_from(self.admitted.elapsed().as_millis())
                            .unwrap_or(u64::MAX),
                    },
                },
            },
            &[],
        )
        .map_err(|mut error| {
            error.payload.insert("workerProgressWriteFailed".to_string(), json!(true));
            error.payload.insert("workerProgressWriteStage".to_string(), json!(stage));
            error.payload.insert("workerProgressWriteSequence".to_string(), json!(sequence));
            error
        })?;
        self.sequence = sequence;
        Ok(())
    }
}

fn write_reply(pipe: &mut dyn Write, envelope: Envelope, pixels: &[u8]) -> Result<(), ProviderError> {
    let mut header = serde_json::to_vec(&envelope).map_err(|error| {
        failure(
            "print_window_worker_reply_failed",
            format!("Worker reply serialization failed: {error}"),
        )
    })?;
    if header.len() > MAX_HEADER_BYTES {
        return Err(failure(
            "print_window_worker_reply_failed",
            "Worker reply header exceeds its byte limit.",
        ));
    }
    header.push(b'\n');
    pipe.write_all(&header)
        .and_then(|()| pipe.write_all(pixels))
        .map_err(|error| {
            failure(
                "print_window_worker_reply_failed",
                format!("Worker reply write failed: {error}"),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE_ENV: &str = "WCM_PRINT_WORKER_TRANSPORT_FIXTURE";
    const PIPE_ENV: &str = "WCM_PRINT_WORKER_TRANSPORT_PIPE";
    const PARENT_ENV: &str = "WCM_PRINT_WORKER_TRANSPORT_PARENT";
    const TARGET_ENV: &str = "WCM_PRINT_WORKER_TRANSPORT_TARGET";
    const DESKTOP_ENV: &str = "WCM_PRINT_WORKER_TRANSPORT_DESKTOP";

    fn test_reader(budget: FrameByteBudget) -> ReplyReader {
        ReplyReader::new(target(), 43, budget, "fixture-desktop")
    }

    #[test]
    fn worker_binding_rejects_replacement_thread_or_process() {
        let owner = TargetIdentity { thread: 11, process: 22 };
        for current in [TargetIdentity { thread: 12, ..owner }, TargetIdentity { process: 23, ..owner }] {
            let error = Target::checked((HWND::default(), owner), Some(current)).err().unwrap();
            assert_eq!(error.code, "target_not_found");
            assert_eq!(error.payload["visualTargetIdentityMatched"], false);
            assert_eq!(error.payload["visualTargetIdentityPhase"], "before_fallback");
        }
    }

    fn target() -> Target {
        Target {
            hwnd: 42,
            process: 40,
            thread: 41,
        }
    }

    fn envelope(target: Target, worker_process: u32) -> Envelope {
        Envelope {
            version: crate::SERVER_VERSION.to_string(),
            worker_process,
            target_process: target.process,
            target_thread: target.thread,
            target_window: target.hwnd,
            desktop: json!({
                "expectedDesktopName": "fixture-desktop",
                "bindingVerified": true,
                "cleanupCompleted": true,
            })
            .as_object()
            .unwrap()
            .clone(),
            reply: Reply::Frame {
                frame: FrameHeader {
                    width: 2,
                    height: 2,
                    left: -20,
                    top: -10,
                    source_width: 2,
                    source_height: 2,
                    byte_count: 16,
                    all_black: false,
                },
            },
        }
    }

    fn packet(envelope: &Envelope, pixels: &[u8]) -> Vec<u8> {
        let mut packet = serde_json::to_vec(envelope).unwrap();
        packet.push(b'\n');
        packet.extend_from_slice(pixels);
        packet
    }

    fn progress_envelope(sequence: u8, elapsed_ms: u64) -> Envelope {
        let mut envelope = envelope(target(), 43);
        envelope.desktop.insert(
            "threadDesktopName".to_string(),
            json!("fixture-desktop"),
        );
        envelope.reply = Reply::Progress {
            progress: Progress {
                stage: CaptureStage::NativeGeometryQuery,
                sequence,
                elapsed_ms,
            },
        };
        envelope
    }

    #[test]
    fn worker_progress_and_final_frame_survive_split_and_coalesced_reads() {
        let mut bytes = packet(&progress_envelope(1, 0), &[]);
        bytes.extend(packet(&progress_envelope(2, 1), &[]));
        bytes.extend(packet(&envelope(target(), 43), &[12; 16]));
        for chunk_size in [1, 7, bytes.len()] {
            let mut reader = test_reader(FrameByteBudget::default());
            for chunk in bytes.chunks(chunk_size) {
                reader.push(chunk).unwrap();
            }
            assert_eq!(reader.progress.unwrap().sequence, 2);
            assert_eq!(reader.produced(), Some(true));
            assert_eq!(reader.readback_completed(), Some(true));
            assert_eq!(reader.finish().unwrap().rgba, [12; 16]);
        }
    }

    #[test]
    fn worker_progress_without_final_reply_never_establishes_frame_completion() {
        for suffix in [&b""[..], &b"{\"version\":"[..]] {
            let mut bytes = packet(&progress_envelope(1, 3), &[]);
            bytes.extend_from_slice(suffix);
            let mut reader = test_reader(FrameByteBudget::new(1));
            reader.push(&bytes).unwrap();
            assert_eq!(reader.progress.unwrap().sequence, 1);
            assert!(reader.envelope.is_none());
            assert_eq!(reader.pixels.capacity(), 0);
            assert_eq!(reader.expected_bytes, 0);
            assert_eq!(reader.produced(), None);
            assert_eq!(reader.readback_completed(), None);
            let mut evidence = JsonObject::new();
            attach_progress(&mut evidence, reader.progress.as_ref());
            assert_eq!(evidence["workerProgressCount"], json!(1));
            assert_eq!(evidence["workerLastStage"], json!("native_geometry_query"));
            assert_eq!(evidence["workerLastStageElapsedMs"], json!(3));
            let error = reader.finish().unwrap_err();
            assert_eq!(error.payload["captureOutputDelivered"], json!(false));
        }
        let bytes = packet(&progress_envelope(1, 0), &[]);
        let mut truncated = test_reader(FrameByteBudget::default());
        truncated.push(&bytes[..bytes.len() - 1]).unwrap();
        assert!(truncated.progress.is_none());
        assert!(truncated.finish().is_err());
    }

    #[test]
    fn worker_progress_requires_request_identity_and_reported_desktop_binding() {
        for index in 0..9 {
            let mut reply = progress_envelope(2, 4);
            match index {
                0 => reply.version = "0.0.0".to_string(),
                1 => reply.worker_process += 1,
                2 => reply.target_process += 1,
                3 => reply.target_thread += 1,
                4 => reply.target_window += 1,
                5 => {
                    reply.desktop.insert("expectedDesktopName".to_string(), json!("other"));
                }
                6 => {
                    reply.desktop.insert("threadDesktopName".to_string(), json!("other"));
                }
                7 => {
                    reply.desktop.insert("bindingVerified".to_string(), json!(false));
                }
                _ => {
                    reply.desktop.remove("bindingVerified");
                }
            }
            let mut reader = test_reader(FrameByteBudget::default());
            reader.push(&packet(&progress_envelope(1, 2), &[])).unwrap();
            let error = reader.push(&packet(&reply, &[])).unwrap_err();
            assert_eq!(
                error.payload["degradedReason"],
                json!(if index < 6 {
                    "print_window_worker_identity_mismatch"
                } else {
                    "print_window_worker_desktop_unverified"
                }),
            );
            assert_eq!(reader.progress.unwrap().sequence, 1);
            assert_eq!(reader.produced(), None);
            assert_eq!(reader.pixels.capacity(), 0);
        }
    }

    #[test]
    fn worker_progress_bounds_sequence_timing_and_each_header_without_allocating_pixels() {
        for (first, next) in [
            (None, (0, 0)),
            (None, (2, 0)),
            (Some((1, 2)), (1, 3)),
            (Some((1, 2)), (3, 3)),
            (Some((1, 2)), (2, 1)),
        ] {
            let mut reader = test_reader(FrameByteBudget::default());
            if let Some((sequence, elapsed)) = first {
                reader.push(&packet(&progress_envelope(sequence, elapsed), &[])).unwrap();
            }
            let error = reader.push(&packet(&progress_envelope(next.0, next.1), &[])).unwrap_err();
            assert_eq!(error.payload["degradedReason"], json!("print_window_worker_progress_invalid"));
            assert_eq!(reader.progress.map(|progress| progress.sequence), first.map(|first| first.0));
            assert_eq!(reader.pixels.capacity(), 0);
        }
        let mut reader = test_reader(FrameByteBudget::new(1));
        for sequence in 1..=MAX_PROGRESS_RECORDS {
            // Every header fits, even when the total stream exceeds one header's bound.
            let mut bytes = serde_json::to_vec(&progress_envelope(sequence, 3)).unwrap();
            bytes.extend_from_slice(&[b' '; 3_000]);
            bytes.push(b'\n');
            reader.push(&bytes).unwrap();
            assert!(reader.header.is_empty());
            assert_eq!(reader.pixels.capacity(), 0);
        }
        let error = reader.push(&packet(&progress_envelope(MAX_PROGRESS_RECORDS + 1, 3), &[])).unwrap_err();
        assert_eq!(error.payload["degradedReason"], json!("print_window_worker_progress_invalid"));
        assert_eq!(reader.progress.unwrap().sequence, MAX_PROGRESS_RECORDS);
        let error = reader.push(&vec![b' '; MAX_HEADER_BYTES + 1]).unwrap_err();
        assert_eq!(error.payload["degradedReason"], json!("print_window_worker_reply_invalid"));
        assert_eq!(reader.progress.unwrap().sequence, MAX_PROGRESS_RECORDS);
        assert!(reader.header.is_empty());
    }

    #[test]
    fn worker_progress_rejects_unknown_stages_and_data_after_final_frame() {
        for unknown_field in [false, true] {
            let mut value = serde_json::to_value(progress_envelope(1, 0)).unwrap();
            if unknown_field {
                value["reply"]["progress"]["unexpected"] = json!(true);
            } else {
                value["reply"]["progress"]["stage"] = json!("unknown_stage");
            }
            let mut bytes = serde_json::to_vec(&value).unwrap();
            bytes.push(b'\n');
            let mut reader = test_reader(FrameByteBudget::default());
            let error = reader.push(&bytes).unwrap_err();
            assert_eq!(error.payload["degradedReason"], json!("print_window_worker_reply_invalid"));
            assert!(reader.progress.is_none());
        }
        let mut reader = test_reader(FrameByteBudget::default());
        reader.push(&packet(&envelope(target(), 43), &[12; 16])).unwrap();
        let error = reader.push(&packet(&progress_envelope(1, 0), &[])).unwrap_err();
        assert_eq!(error.payload["degradedReason"], json!("print_window_worker_reply_invalid"));
        assert!(reader.progress.is_none());
        assert_eq!(reader.produced(), Some(true));
        assert_eq!(reader.reported_version.as_deref(), Some(crate::SERVER_VERSION));
    }

    #[test]
    fn worker_progress_writer_stops_on_limit_or_write_failure() {
        struct FailedWriter;
        impl Write for FailedWriter {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let desktop = progress_envelope(1, 0).desktop;
        let mut failed = FailedWriter;
        let mut reporter = ProgressWriter {
            pipe: &mut failed,
            target: target(),
            desktop: desktop.clone(),
            admitted: Instant::now(),
            sequence: 0,
        };
        let error = reporter.report(CaptureStage::FrameAllocation).unwrap_err();
        assert_eq!(error.payload["workerProgressWriteFailed"], json!(true));
        assert_eq!(error.payload["workerProgressWriteStage"], json!("frame_allocation"));
        assert_eq!(error.payload["workerProgressWriteSequence"], json!(1));
        assert_eq!(reporter.sequence, 0);
        let mut bytes = Vec::new();
        let mut reporter = ProgressWriter {
            pipe: &mut bytes,
            target: target(),
            desktop,
            admitted: Instant::now(),
            sequence: 0,
        };
        for _ in 0..MAX_PROGRESS_RECORDS {
            reporter.report(CaptureStage::FrameAllocation).unwrap();
        }
        let error = reporter.report(CaptureStage::FrameAllocation).unwrap_err();
        assert_eq!(error.payload["degradedReason"], json!("print_window_worker_progress_invalid"));
        assert_eq!(reporter.sequence, MAX_PROGRESS_RECORDS);
        assert_eq!(bytes.split(|byte| *byte == b'\n').filter(|part| !part.is_empty()).count(), 8);
    }

    #[test]
    fn split_worker_frame_preserves_exact_bytes_and_extent() {
        let pixels = vec![12; 16];
        let mut reader = test_reader(FrameByteBudget::default());
        for bytes in packet(&envelope(target(), 43), &pixels).chunks(7) {
            reader.push(bytes).unwrap();
        }
        assert_eq!(reader.produced(), Some(true));
        assert_eq!(reader.readback_completed(), Some(true));
        let frame = reader.finish().unwrap();
        assert_eq!(
            (frame.width, frame.height, frame.left, frame.top),
            (2, 2, -20, -10)
        );
        assert_eq!(frame.rgba, pixels);
    }

    #[test]
    fn worker_reply_requires_version_process_thread_window_and_desktop_identity() {
        for (index, field) in [
            "version", "workerProcess", "targetProcess", "targetThread", "targetWindow", "expectedDesktopName",
        ].into_iter().enumerate() {
            let mut reply = envelope(target(), 43);
            match index {
                0 => reply.version = "0.0.0".to_string(),
                1 => reply.worker_process += 1,
                2 => reply.target_process += 1,
                3 => reply.target_thread += 1,
                4 => reply.target_window += 1,
                _ => {
                    reply.desktop.insert(
                        "expectedDesktopName".to_string(),
                        json!("different-desktop"),
                    );
                }
            }
            let mut reader = test_reader(FrameByteBudget::default());
            let error = reader.push(&packet(&reply, &[0; 16])).unwrap_err();
            assert_eq!(
                error.payload["degradedReason"],
                json!("print_window_worker_identity_mismatch")
            );
            assert_eq!(reader.identity_mismatch, Some(field));
            assert_eq!(reader.reported_version.as_deref(), Some(reply.version.as_str()));
            assert_eq!(reader.produced(), None);
        }
    }

    #[test]
    fn worker_frame_requires_confirmed_desktop_binding_and_cleanup() {
        for key in ["bindingVerified", "cleanupCompleted"] {
            for value in [json!(false), serde_json::Value::Null] {
                let mut reply = envelope(target(), 43);
                reply.desktop.insert(key.to_string(), value);
                let mut reader = test_reader(FrameByteBudget::default());
                let error = reader.push(&packet(&reply, &[12; 16])).unwrap_err();
                assert_eq!(
                    error.payload["degradedReason"],
                    json!("print_window_worker_desktop_unverified"),
                );
                assert!(reader.pixels.is_empty());
                assert_eq!(reader.produced(), None);
            }
        }
    }

    #[test]
    fn worker_rejects_invalid_desktop_before_opening_pipe() {
        for desktop in ["", "fixture\0desktop"] {
            let args = [
                r"\\.\pipe\wcm-print-invalid-fixture",
                "1",
                "42",
                "40",
                "41",
                "64",
                desktop,
            ]
            .map(str::to_string);
            let error =
                serve(&args, |_, _, _| panic!("Invalid desktop must not capture.")).unwrap_err();
            assert_eq!(
                error.payload["degradedReason"],
                json!("print_window_worker_arguments_invalid"),
            );
            assert_eq!(error.payload["captureOutputDelivered"], json!(false));
        }
    }

    #[test]
    fn worker_frame_rejects_invalid_dimensions_counts_and_budget_before_pixels() {
        for index in 0..6 {
            let mut reply = envelope(target(), 43);
            let Reply::Frame { frame } = &mut reply.reply else {
                unreachable!();
            };
            match index {
                0 => frame.width = 0,
                1 => frame.source_height = MAX_DIMENSION + 1,
                2 => frame.byte_count = 15,
                3 => frame.left = i32::MAX,
                4 => frame.source_width = 500,
                _ => frame.height = 500,
            }
            let mut reader = test_reader(FrameByteBudget::new(100));
            assert!(reader.push(&packet(&reply, &[])).is_err());
            assert!(reader.pixels.is_empty());
            assert_eq!(reader.produced(), None);
        }
    }

    #[test]
    fn worker_reply_rejects_missing_short_surplus_and_overlong_data() {
        assert!(test_reader(FrameByteBudget::default()).finish().is_err());
        let mut short = test_reader(FrameByteBudget::default());
        short
            .push(&packet(&envelope(target(), 43), &[0; 15]))
            .unwrap();
        assert_eq!(short.produced(), Some(true));
        assert_eq!(short.readback_completed(), Some(false));
        assert!(short.finish().is_err());
        let mut surplus = test_reader(FrameByteBudget::default());
        assert!(
            surplus
                .push(&packet(&envelope(target(), 43), &[0; 17]))
                .is_err()
        );
        let mut long = test_reader(FrameByteBudget::default());
        assert!(long.push(&vec![b' '; MAX_HEADER_BYTES + 1]).is_err());
        assert!(long.header.is_empty());
    }

    #[test]
    fn worker_target_loss_survives_error_reply_without_claiming_a_frame() {
        let owner = TargetIdentity { thread: 11, process: 22 };
        for current in [None, Some(TargetIdentity { process: 23, ..owner }), Some(TargetIdentity { thread: 12, ..owner })] {
            let error = capture_bound_target(owner, || current, || panic!("unexpected capture")).unwrap_err();
            let mut reply = envelope(target(), 43);
            reply.reply = Reply::Error { code: error.code, message: error.message, payload: error.payload };
            let mut reader = test_reader(FrameByteBudget::default());
            reader.push(&packet(&reply, &[])).unwrap();
            assert_eq!(reader.produced(), Some(false));
            assert_eq!(reader.readback_completed(), Some(false));
            let error = reader.finish().unwrap_err();
            assert_eq!(error.code, "target_not_found");
            assert_eq!(error.payload["visualTargetIdentityPhase"], "worker_before_capture");
            assert_eq!(error.payload["visualTargetIdentityMatched"], json!(current.map(|_| false)));
            assert_eq!(error.payload["backgroundSafe"], false);
        }
    }

    #[test]
    fn worker_desktop_cleanup_failure_preserves_readback_geometry_without_pixels() {
        let frame = CapturedFrame {
            width: 2, height: 2, left: 0, top: 0, source_width: 1, source_height: 1,
            all_black: false, rgba: vec![255; 16],
        };
        for captured in [Some(&frame), None] {
            let mut reply = envelope(target(), 43);
            reply.desktop.insert("cleanupCompleted".into(), json!(false));
            let (error, pixels) = capture_reply(Err(desktop_cleanup_failure(captured)));
            assert!(pixels.is_empty());
            reply.reply = error;
            let mut reader = test_reader(FrameByteBudget::default());
            reader.push(&packet(&reply, &pixels)).unwrap();
            assert_eq!(reader.envelope.as_ref().unwrap().desktop["cleanupCompleted"], false);
            assert_eq!(reader.produced(), Some(captured.is_some()));
            assert_eq!(reader.readback_completed(), Some(captured.is_some()));
            let error = reader.finish().unwrap_err();
            assert_eq!(error.payload["degradedReason"], "print_window_worker_desktop_cleanup_failed");
            for key in ["captureOutputDelivered", "captureReliable", "dispatched", "verified"] {
                assert_eq!(error.payload[key], false, "{key}");
            }
            if captured.is_some() {
                assert_eq!(error.payload["printWindowSourceDimensions"], json!({"width":1,"height":1}));
                assert_eq!(error.payload["printWindowResampled"], true);
            } else {
                assert!(!error.payload.contains_key("printWindowSourceDimensions"));
                assert!(!error.payload.contains_key("printWindowResampled"));
            }
        }
    }

    #[test]
    fn worker_target_loss_after_readback_withholds_pixels_and_reports_progress() {
        let owner = TargetIdentity { thread: 11, process: 22 };
        let capture = || Ok(Some(CapturedFrame {
            width: 1, height: 1, left: 0, top: 0, source_width: 1, source_height: 1,
            all_black: false, rgba: vec![1, 2, 3, 255],
        }));
        let frame = capture_bound_target(owner, || Some(owner), capture).unwrap().unwrap();
        assert_eq!(frame.rgba, [1, 2, 3, 255]);
        for current in [None, Some(TargetIdentity { thread: 12, ..owner }), Some(TargetIdentity { process: 23, ..owner })] {
            let mut samples = [Some(owner), current].into_iter();
            let error = capture_bound_target(owner, || samples.next().unwrap(), capture).unwrap_err();
            let mut reply = envelope(target(), 43);
            reply.reply = Reply::Error { code: error.code, message: error.message, payload: error.payload };
            let mut reader = test_reader(FrameByteBudget::default());
            reader.push(&packet(&reply, &[])).unwrap();
            assert_eq!(reader.produced(), Some(true));
            assert_eq!(reader.readback_completed(), Some(true));
            let error = reader.finish().unwrap_err();
            assert_eq!(error.code, "target_not_found");
            assert_eq!(error.payload["visualTargetIdentityPhase"], "worker_after_readback");
            assert_eq!(error.payload["printWindowSourceDimensions"], json!({"width":1,"height":1}));
            assert_eq!(error.payload["printWindowResampled"], false);
            assert_eq!(error.payload["visualTargetIdentityMatched"], json!(current.map(|_| false)));
            for key in ["captureOutputDelivered", "captureReliable", "backgroundSafe", "dispatched", "verified"] {
                assert_eq!(error.payload[key], false, "{key}");
            }
        }
    }

    #[test]
    fn worker_original_error_and_no_frame_keep_failure_and_unknown_progress() {
        let mut error_reply = envelope(target(), 43);
        error_reply.reply = Reply::Error {
            code: "budget_exceeded".to_string(),
            message: "original fixture failure".to_string(),
            payload: json!({"captureProduced":null,"dpiContextRestored":false})
                .as_object()
                .unwrap()
                .clone(),
        };
        let mut reader = test_reader(FrameByteBudget::default());
        reader.push(&packet(&error_reply, &[])).unwrap();
        assert_eq!(reader.produced(), None);
        let error = reader.finish().unwrap_err();
        assert_eq!(error.code, "budget_exceeded");
        assert_eq!(error.message, "original fixture failure");
        assert_eq!(error.payload["dpiContextRestored"], json!(false));
        let mut no_frame = envelope(target(), 43);
        no_frame.reply = Reply::NoFrame;
        let mut reader = test_reader(FrameByteBudget::default());
        reader.push(&packet(&no_frame, &[])).unwrap();
        assert_eq!(reader.produced(), Some(false));
        assert_eq!(reader.readback_completed(), Some(false));
        let error = reader.finish().unwrap_err();
        assert_eq!(error.payload["captureProduced"], json!(false));
        assert_eq!(error.payload["captureOutputDelivered"], json!(false));
    }

    #[test]
    fn worker_same_thread_target_is_rejected_without_process_creation() {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WINDOW_STYLE,
        };
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class.as_ptr()),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                10,
                10,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        let result = capture((hwnd, TargetIdentity::capture(hwnd).unwrap()), FrameByteBudget::default());
        let destroyed = unsafe { DestroyWindow(hwnd) };
        assert!(destroyed.is_ok());
        let error = result.unwrap_err();
        assert_eq!(
            error.payload["degradedReason"],
            json!("print_window_same_thread_target")
        );
        assert_eq!(
            error.payload["printWindowWorker"]["workerProcessCreationAttempted"],
            json!(false)
        );
        assert_eq!(error.payload["captureProduced"], json!(false));
        assert_eq!(error.payload["captureFrameReadbackCompleted"], json!(false));
    }

    #[test]
    fn pending_cleanup_keeps_previous_frame_out_of_current_request_progress() {
        let previous = json!({
            "workerProcessId": 99, "workerObservationScope": "current_request",
            "workerRequestSubmitted": true, "workerReplyHeaderParsed": true,
            "workerReplyReceived": true,
            "frameProduced": true, "frameReadbackCompleted": null,
            "workerProgressCount": 3, "workerLastStage": "native_geometry_query",
            "workerLastStageSequence": 3, "workerLastStageElapsedMs": 7,
            "workerExitObserved": false, "ioCompleted": false,
            "cleanupPending": true, "resourceReleaseVerified": false,
        })
        .as_object()
        .unwrap()
        .clone();
        let error = pending_cleanup_error(previous.clone());
        assert_eq!(
            error.payload["degradedReason"],
            json!("print_window_worker_cleanup_pending"),
        );
        assert_eq!(error.payload["captureProduced"], json!(false));
        assert_eq!(error.payload["captureFrameReadbackCompleted"], json!(false));
        let current = &error.payload["printWindowWorker"];
        assert_eq!(current["workerObservationScope"], json!("current_request"));
        for key in [
            "workerProcessCreationAttempted",
            "workerProcessCreationSucceeded",
            "workerRequestSubmitted",
            "workerReplyHeaderParsed",
            "workerReplyReceived",
            "workerReplyCompleted",
            "workerIpcEofObserved",
            "frameProduced",
            "frameReadbackCompleted",
            "dispatched",
            "verified",
        ] {
            assert_eq!(current[key], json!(false), "{key}");
        }
        assert_eq!(current["cleanupPending"], json!(true));
        assert_eq!(current["pendingProcessRetained"], json!(true));
        assert_eq!(current["previousWorkerCleanup"], json!(previous));
        assert!(current.get("workerProcessId").is_none());
        assert_eq!(current["workerProgressCount"], json!(0));
        for key in ["workerLastStage", "workerLastStageSequence", "workerLastStageElapsedMs"] {
            assert_eq!(current[key], serde_json::Value::Null, "{key}");
        }
    }

    #[test]
    fn busy_worker_keeps_existing_resource_state_unknown_without_creating_child() {
        let _active_request = WORKER.lock().unwrap();
        let error = capture_using(target(), FrameByteBudget::default(), |_, _, _, _| {
            panic!("Busy worker must not create another process.")
        })
        .unwrap_err();
        assert_eq!(
            error.payload["degradedReason"],
            json!("print_window_worker_busy")
        );
        assert_eq!(error.payload["captureProduced"], json!(false));
        let worker = &error.payload["printWindowWorker"];
        assert_eq!(worker["workerProcessCreationAttempted"], json!(false));
        assert_eq!(worker["workerRequestSubmitted"], json!(false));
        assert_eq!(worker["workerReplyHeaderParsed"], json!(false));
        assert_eq!(worker["workerStateObserved"], json!(false));
        assert_eq!(worker["cleanupPending"], serde_json::Value::Null);
        assert_eq!(worker["pendingProcessRetained"], serde_json::Value::Null);
        assert_eq!(worker["workerProgressCount"], json!(0));
        assert_eq!(worker["workerLastStage"], serde_json::Value::Null);
    }

    fn transport_command(pipe: &str, target: Target, mode: &str, desktop: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "providers::print_window_worker::tests::transport_worker_fixture",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(FIXTURE_ENV, mode)
            .env(PIPE_ENV, pipe)
            .env(PARENT_ENV, std::process::id().to_string())
            .env(DESKTOP_ENV, desktop)
            .env(
                TARGET_ENV,
                format!("{},{},{}", target.hwnd, target.process, target.thread),
            );
        command
    }

    #[test]
    fn transport_worker_fixture() {
        let Ok(mode) = std::env::var(FIXTURE_ENV) else {
            return;
        };
        let parent = std::env::var(PARENT_ENV).unwrap().parse().unwrap();
        let mut pipe = open_worker_pipe(&std::env::var(PIPE_ENV).unwrap(), parent).unwrap();
        let mut admission = [0];
        pipe.read_exact(&mut admission).unwrap();
        assert_eq!(admission, [1]);
        let raw = std::env::var(TARGET_ENV).unwrap();
        let parts: Vec<_> = raw.split(',').collect();
        let target = Target {
            hwnd: parts[0].parse().unwrap(),
            process: parts[1].parse().unwrap(),
            thread: parts[2].parse().unwrap(),
        };
        if mode == "exit_without_reply" {
            return;
        }
        if matches!(mode.as_str(), "error_reply_then_eof_stall" | "error_reply_then_nonzero_exit") {
            // Synthetic error report only; no target query or native capture occurs.
            let mut reply = envelope(target, std::process::id());
            reply.desktop.insert(
                "expectedDesktopName".to_string(),
                json!(std::env::var(DESKTOP_ENV).unwrap()),
            );
            reply.reply = Reply::Error {
                code: "budget_exceeded".to_string(),
                message: "original worker frame budget error".to_string(),
                payload: json!({
                    "captureStage":"print_window_physical_size",
                    "requiredBytes":64,
                    "budgetBytes":16,
                    "printWindowFrameProduced":false,
                    "captureFrameReadbackCompleted":false,
                }).as_object().unwrap().clone(),
            };
            write_reply(&mut pipe, reply, &[]).unwrap();
            drop(pipe);
            if mode == "error_reply_then_nonzero_exit" {
                std::process::exit(23);
            }
            std::thread::sleep(Duration::from_secs(60));
            return;
        }
        if matches!(mode.as_str(),
            "progress_then_stall" | "progress_then_exit" | "progress_then_short_header" | "progress_error_reply"
                | "progress_version_mismatch"
        ) {
            // A wire-only boundary; this process never queries or captures the target.
            let mut reply = progress_envelope(1, 0);
            reply.worker_process = std::process::id();
            reply.target_window = target.hwnd;
            reply.target_process = target.process;
            reply.target_thread = target.thread;
            for key in ["expectedDesktopName", "threadDesktopName"] {
                reply.desktop.insert(key.to_string(), json!(std::env::var(DESKTOP_ENV).unwrap()));
            }
            if mode == "progress_version_mismatch" {
                reply.version = "0.0.0".to_string();
                reply.target_thread += 1;
                write_reply(&mut pipe, reply, &[]).unwrap();
                return;
            }
            write_reply(&mut pipe, reply, &[]).unwrap();
            if mode == "progress_then_exit" {
                return;
            }
            if mode == "progress_then_short_header" {
                pipe.write_all(b"{\"version\":").unwrap();
                return;
            }
            if mode == "progress_error_reply" {
                let mut reply = envelope(target, std::process::id());
                reply.desktop.insert(
                    "expectedDesktopName".to_string(),
                    json!(std::env::var(DESKTOP_ENV).unwrap()),
                );
                let mut error = failure(
                    "print_window_worker_reply_failed",
                    "original reported progress write failure",
                );
                error.payload.insert("workerProgressWriteFailed".to_string(), json!(true));
                error.payload.insert("workerProgressWriteStage".to_string(), json!("frame_allocation"));
                error.payload.insert("workerProgressWriteSequence".to_string(), json!(2));
                reply.reply = Reply::Error {
                    code: error.code,
                    message: error.message,
                    payload: error.payload,
                };
                write_reply(&mut pipe, reply, &[]).unwrap();
                return;
            }
        } else if matches!(mode.as_str(), "reply_then_stall" | "short_frame_then_exit") {
            // Synthetic wire frame only; this process does not call PrintWindow.
            let mut reply = envelope(target, std::process::id());
            reply.desktop.insert(
                "expectedDesktopName".to_string(),
                json!(std::env::var(DESKTOP_ENV).unwrap()),
            );
            let pixels: &[u8] = if mode == "short_frame_then_exit" { &[12; 15] } else { &[12; 16] };
            write_reply(&mut pipe, reply, pixels).unwrap();
            if mode == "short_frame_then_exit" {
                return;
            }
        } else {
            assert_eq!(mode, "no_reply");
        }
        std::thread::sleep(Duration::from_secs(60));
    }

    fn assert_transport_timeout(mode: &str, expected_produced: serde_json::Value) {
        let started = Instant::now();
        let error = capture_using(
            target(),
            FrameByteBudget::default(),
            |pipe, target, _, desktop| transport_command(pipe, target, mode, desktop),
        )
        .unwrap_err();
        let evidence = &error.payload["printWindowWorker"];
        eprintln!(
            "print-worker-transport-acceptance={}",
            json!({
                "fixture":mode,"nativeCapturePerformed":false,"expectedApplicationResultVerified":false,
                "strictSessionAcceptancePerformed":false,"elapsedMs":started.elapsed().as_millis(),
                "error":error.payload,
            })
        );
        assert_eq!(
            error.payload["degradedReason"],
            json!("print_window_worker_timeout")
        );
        assert_eq!(evidence["frameProduced"], expected_produced);
        assert_eq!(evidence["workerRequestSubmitted"], json!(true));
        assert_eq!(evidence["workerReplyHeaderParsed"], json!(mode != "no_reply"));
        assert_eq!(evidence["workerExitObserved"], json!(true));
        assert_eq!(evidence["ioCompleted"], json!(true));
        assert_eq!(evidence["ipcHandlesReleased"], json!(true));
        assert_eq!(evidence["cleanupPending"], json!(false));
        assert_eq!(evidence["pendingProcessRetained"], json!(false));
        assert_eq!(evidence["workerWaitMechanism"], json!("native_event_and_process"));
        assert!(evidence["workerWaitCalls"].as_u64().unwrap() > 0);
        assert!(evidence["workerWaitTimeouts"].as_u64().unwrap() > 0);
        assert_eq!(evidence["workerIpcEofObserved"], json!(false));
        assert_eq!(evidence["workerReplyCompleted"], json!(false));
        assert_eq!(evidence["workerProgressScope"], json!("worker_reported_program_boundary"));
        assert_eq!(evidence["workerProgressLimit"], json!(MAX_PROGRESS_RECORDS));
        if mode == "progress_then_stall" {
            assert_eq!(evidence["workerProgressCount"], json!(1));
            assert_eq!(evidence["workerLastStage"], json!("native_geometry_query"));
            assert_eq!(evidence["workerReplyReceived"], json!(false));
            assert_eq!(evidence["frameReadbackCompleted"], serde_json::Value::Null);
        } else {
            assert_eq!(evidence["workerProgressCount"], json!(0));
            assert_eq!(evidence["workerLastStage"], serde_json::Value::Null);
        }
        assert_eq!(error.payload["captureOutputDelivered"], json!(false));
        assert!(started.elapsed() < Duration::from_secs(6));
        assert!(WORKER.lock().unwrap().active.is_none());
    }

    #[test]
    fn unanswered_worker_wait_cancels_io_and_observes_process_exit() {
        assert_transport_timeout("no_reply", serde_json::Value::Null);
    }

    #[test]
    fn received_frame_is_withheld_until_worker_exit() {
        assert_transport_timeout("reply_then_stall", json!(true));
    }

    #[test]
    fn worker_progress_survives_timeout_without_a_final_reply_or_frame() {
        assert_transport_timeout("progress_then_stall", serde_json::Value::Null);
    }

    #[test]
    fn reported_progress_write_failure_keeps_original_error_and_completed_transport() {
        let error = capture_using(
            target(), FrameByteBudget::default(),
            |pipe, target, _, desktop| transport_command(pipe, target, "progress_error_reply", desktop),
        ).unwrap_err();
        assert_eq!(error.message, "original reported progress write failure");
        assert_eq!(error.payload["degradedReason"], json!("print_window_worker_reply_failed"));
        let worker = &error.payload["printWindowWorker"];
        for key in ["workerRequestSubmitted", "workerReplyHeaderParsed",
            "workerReplyReceived", "workerReplyCompleted",
            "workerIpcEofObserved", "workerExitObserved", "ioCompleted", "ipcHandlesReleased"] {
            assert_eq!(worker[key], json!(true), "{key}");
        }
        assert_eq!(worker["workerLastStageSequence"], json!(1));
        assert_eq!(worker["workerLastStage"], json!("native_geometry_query"));
        assert_eq!(worker["workerProgressWriteFailure"], json!({
            "stage":"frame_allocation","sequence":2,
            "code":"provider_unavailable","message":"original reported progress write failure",
        }));
        assert_eq!(worker["frameProduced"], serde_json::Value::Null);
        assert_eq!(worker["frameReadbackCompleted"], serde_json::Value::Null);
        assert_eq!(worker["workerExitCode"], json!(0));
        assert_eq!(error.payload["captureOutputDelivered"], json!(false));
        assert_eq!(worker["resourceReleaseVerified"], json!(false));
        assert_eq!(worker["verified"], json!(false));
        assert!(WORKER.lock().unwrap().active.is_none());
    }

    fn assert_reported_worker_error_survives_lifecycle_failure(mode: &str, reason: &str) {
        let started = Instant::now();
        let error = capture_using(
            target(), FrameByteBudget::default(),
            |pipe, target, _, desktop| transport_command(pipe, target, mode, desktop),
        ).unwrap_err();
        eprintln!("print-worker-reported-error-acceptance={}", json!({
            "fixture":mode,"nativeCapturePerformed":false,
            "expectedApplicationResultVerified":false,"strictSessionAcceptancePerformed":false,
            "elapsedMs":started.elapsed().as_millis(),
            "error":{"code":error.code,"message":error.message,"payload":error.payload},
        }));
        assert_eq!(error.code, "provider_unavailable");
        assert_eq!(error.payload["degradedReason"], reason);
        assert_eq!(error.payload["captureOutputDelivered"], false);
        assert_eq!(error.payload["dispatched"], false);
        assert_eq!(error.payload["verified"], false);
        let worker = &error.payload["printWindowWorker"];
        for key in ["workerRequestSubmitted", "workerReplyHeaderParsed",
            "workerReplyReceived", "workerReplyCompleted",
            "workerIpcEofObserved", "workerExitObserved", "ioCompleted", "ipcHandlesReleased"] {
            assert_eq!(worker[key], true, "{key}");
        }
        for key in ["frameProduced", "frameReadbackCompleted", "cleanupPending",
            "pendingProcessRetained", "resourceReleaseVerified", "verified"] {
            assert_eq!(worker[key], false, "{key}");
        }
        if mode == "error_reply_then_eof_stall" {
            assert_eq!(error.message, "Worker replied but did not exit before its wait deadline.");
            assert_eq!(worker["workerTerminationAttempted"], true);
            assert_eq!(worker["workerTerminationAcknowledged"], true);
        } else {
            assert_eq!(error.message, "Worker did not exit successfully.");
            assert_eq!(worker["workerTerminationAttempted"], false);
            assert_eq!(worker["workerTerminationAcknowledged"], serde_json::Value::Null);
            assert_eq!(worker["workerExitCode"], 23);
        }
        assert!(started.elapsed() < Duration::from_secs(6));
        assert!(WORKER.lock().unwrap().active.is_none());
        assert_eq!(worker["workerReportedError"], json!({
            "code":"budget_exceeded",
            "message":"original worker frame budget error",
            "payload":{
                "captureStage":"print_window_physical_size",
                "requiredBytes":64,
                "budgetBytes":16,
                "printWindowFrameProduced":false,
                "captureFrameReadbackCompleted":false,
            },
        }));
    }

    #[test]
    fn reported_worker_error_survives_exit_timeout_after_eof() {
        assert_reported_worker_error_survives_lifecycle_failure(
            "error_reply_then_eof_stall", "print_window_worker_timeout",
        );
    }

    #[test]
    fn reported_worker_error_survives_nonzero_exit_after_eof() {
        assert_reported_worker_error_survives_lifecycle_failure(
            "error_reply_then_nonzero_exit", "print_window_worker_exited",
        );
    }

    #[test]
    fn truncated_worker_frame_observes_eof_without_a_completed_reply_or_delivery() {
        let error = capture_using(
            target(), FrameByteBudget::default(),
            |pipe, target, _, desktop| transport_command(pipe, target, "short_frame_then_exit", desktop),
        ).unwrap_err();
        let worker = &error.payload["printWindowWorker"];
        assert_eq!(error.payload["degradedReason"], json!("print_window_worker_reply_invalid"));
        for key in ["workerReplyHeaderParsed", "workerReplyReceived",
            "workerIpcEofObserved", "workerExitObserved",
            "ioCompleted", "ipcHandlesReleased", "frameProduced"] {
            assert_eq!(worker[key], json!(true), "{key}");
        }
        for key in ["workerReplyCompleted", "frameReadbackCompleted", "cleanupPending",
            "pendingProcessRetained", "resourceReleaseVerified", "verified"] {
            assert_eq!(worker[key], json!(false), "{key}");
        }
        assert_eq!(worker["workerExitCode"], json!(0));
        assert_eq!(error.payload["captureProduced"], json!(true));
        assert_eq!(error.payload["captureFrameReadbackCompleted"], json!(false));
        assert_eq!(error.payload["captureOutputDelivered"], json!(false));
        assert!(WORKER.lock().unwrap().active.is_none());
    }

    #[test]
    fn worker_progress_version_mismatch_reports_first_field_without_accepting_a_frame() {
        let error = capture_using(
            target(),
            FrameByteBudget::default(),
            |pipe, target, _, desktop| {
                transport_command(pipe, target, "progress_version_mismatch", desktop)
            },
        )
        .unwrap_err();
        assert_eq!(
            error.payload["degradedReason"],
            "print_window_worker_identity_mismatch"
        );
        assert_eq!(error.payload["captureOutputDelivered"], false);
        assert_eq!(error.payload["dispatched"], false);
        assert_eq!(error.payload["verified"], false);
        let worker = &error.payload["printWindowWorker"];
        assert_eq!(worker["replyIdentityMismatch"], "version");
        assert_eq!(worker["replyVersionExpected"], crate::SERVER_VERSION);
        assert_eq!(worker["replyVersionReported"], "0.0.0");
        assert_eq!(worker["workerReplyHeaderParsed"], true);
        assert_eq!(worker["workerProgressCount"], 0);
        assert_eq!(worker["workerRequestSubmitted"], true);
        assert_eq!(worker["workerReplyReceived"], false);
        assert_eq!(worker["workerExitObserved"], true);
        assert_eq!(worker["ipcHandlesReleased"], true);
        assert_eq!(worker["cleanupPending"], false);
        assert_eq!(worker["frameProduced"], serde_json::Value::Null);
    }

    #[test]
    fn early_worker_exit_keeps_missing_reply_failure_and_completed_cleanup() {
        for mode in ["exit_without_reply", "progress_then_exit", "progress_then_short_header"] {
            let error = capture_using(
                target(), FrameByteBudget::default(),
                |pipe, target, _, desktop| transport_command(pipe, target, mode, desktop),
            ).unwrap_err();
            let evidence = &error.payload["printWindowWorker"];
            eprintln!("print-worker-early-exit-acceptance={}", json!({
                "fixture":mode,"nativeCapturePerformed":false,
                "expectedApplicationResultVerified":false,"strictSessionAcceptancePerformed":false,
                "error":error.payload,
            }));
            assert_eq!(error.payload["degradedReason"], json!("print_window_worker_reply_invalid"));
            assert_eq!(error.payload["captureOutputDelivered"], json!(false));
            for key in ["workerRequestSubmitted", "workerExitObserved", "ioCompleted", "ipcHandlesReleased"] {
                assert_eq!(evidence[key], json!(true), "{key}");
            }
            for key in ["workerTerminationAttempted", "cleanupPending", "pendingProcessRetained",
                "resourceReleaseVerified", "dispatched", "verified"] {
                assert_eq!(evidence[key], json!(false), "{key}");
            }
            assert_eq!(evidence["workerExitCode"], json!(0));
            assert_eq!(evidence["frameProduced"], serde_json::Value::Null);
            assert_eq!(evidence["workerWaitMechanism"], json!("native_event_and_process"));
            assert_eq!(evidence["workerReplyReceived"], json!(false));
            assert_eq!(
                evidence["workerReplyHeaderParsed"],
                json!(mode != "exit_without_reply"),
            );
            assert_eq!(evidence["workerReplyCompleted"], json!(false));
            assert_eq!(evidence["workerIpcEofObserved"], json!(true));
            assert_eq!(evidence["frameReadbackCompleted"], serde_json::Value::Null);
            if mode != "exit_without_reply" {
                assert_eq!(evidence["workerProgressCount"], json!(1));
                assert_eq!(evidence["workerLastStage"], json!("native_geometry_query"));
            } else {
                assert!(
                    !evidence
                        .as_object()
                        .unwrap()
                        .contains_key("replyVersionReported")
                );
                assert_eq!(evidence["workerProgressCount"], json!(0));
                assert_eq!(evidence["workerLastStage"], serde_json::Value::Null);
            }
            assert!(WORKER.lock().unwrap().active.is_none());
        }
    }
}
