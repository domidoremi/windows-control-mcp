use std::collections::VecDeque;
use std::env;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use wcm_dev::client_entry::{MCP_BIN_NAME, default_root, resolve_cargo_command};

pub const MAX_RESPONSE_LINE_BYTES: usize = 16 * 1024 * 1024;
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(120);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
const CLEANUP_RECHECK: Duration = Duration::from_secs(1);
const EXIT_GRACE: Duration = Duration::from_millis(250);
const MAX_STDERR_BYTES: usize = 8 * 1024;

#[derive(Default)]
struct StderrTail {
    bytes: VecDeque<u8>,
    observed: u64,
    complete: bool,
    read_error: Option<String>,
}

impl StderrTail {
    fn append(&mut self, bytes: &[u8]) {
        self.observed = self.observed.saturating_add(bytes.len() as u64);
        let excess = (self.bytes.len() + bytes.len()).saturating_sub(MAX_STDERR_BYTES);
        self.bytes.drain(..excess.min(self.bytes.len()));
        self.bytes.extend(bytes.iter().rev().take(MAX_STDERR_BYTES).rev().copied());
    }

    fn snapshot(&self) -> Value {
        let bytes: Vec<_> = self.bytes.iter().copied().collect();
        json!({
            "tail":String::from_utf8_lossy(&bytes), "bytesObserved":self.observed,
            "bytesRetained":bytes.len(), "maxBytes":MAX_STDERR_BYTES,
            "truncated":self.observed > bytes.len() as u64,
            "readComplete":self.complete, "readError":self.read_error,
        })
    }
}

fn drain_stderr(mut stderr: impl Read, capture: &Mutex<StderrTail>) {
    let mut buffer = [0; 4096];
    loop {
        match stderr.read(&mut buffer) {
            Ok(0) => { capture.lock().unwrap().complete = true; return; }
            Ok(count) => capture.lock().unwrap().append(&buffer[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => { capture.lock().unwrap().read_error = Some(error.to_string()); return; }
        }
    }
}

enum IoCommand {
    Request(IoRequest),
    Initialized {
        deadline: Instant,
        reply: mpsc::SyncSender<Result<(), String>>,
    },
}

struct IoRequest {
    serialized: String,
    method: String,
    id: u64,
    deadline: Instant,
    written: Arc<AtomicBool>,
    reply: mpsc::SyncSender<Result<String, String>>,
}

pub struct McpStdioClient {
    child: Child,
    sender: Option<mpsc::SyncSender<IoCommand>>,
    io_thread: Option<thread::JoinHandle<()>>,
    stderr: Arc<Mutex<StderrTail>>,
    cleanup: StdioCleanup,
    response_timeout: Duration,
    next_id: u64,
    pub server_desc: String,
}

impl McpStdioClient {
    pub fn spawn(
        root: Option<&Path>,
        server_bin: Option<&Path>,
        env_vars: &[(&str, &str)],
    ) -> Result<Self, String> {
        Self::spawn_with_timeout(root, server_bin, env_vars, RESPONSE_TIMEOUT)
    }

    pub fn spawn_with_timeout(
        root: Option<&Path>,
        server_bin: Option<&Path>,
        env_vars: &[(&str, &str)],
        response_timeout: Duration,
    ) -> Result<Self, String> {
        let base_root = root.map(Path::to_path_buf).unwrap_or_else(default_root);
        let resolved_bin = resolve_server_binary(&base_root, server_bin)?;

        let (mut cmd, desc) = if let Some(bin) = resolved_bin {
            let label = bin.to_string_lossy().to_string();
            (Command::new(bin), label)
        } else {
            cargo_server_command(&base_root)
        };

        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in env_vars {
            cmd.env(key, value);
        }

        let child = cmd
            .spawn()
            .map_err(|err| format!("spawn MCP server ({desc}): {err}"))?;
        let mut client = Self {
            child,
            sender: None,
            io_thread: None,
            stderr: Arc::default(),
            cleanup: StdioCleanup::default(),
            response_timeout,
            next_id: 1,
            server_desc: desc,
        };
        if let Err(error) = client.start_io() {
            let cleanup = client.shutdown(true);
            return Err(format!("{error}; cleanup={cleanup}"));
        }
        Ok(client)
    }

    fn start_io(&mut self) -> Result<(), String> {
        let stdin = self
            .child
            .stdin
            .take()
            .ok_or_else(|| "MCP server stdin pipe unavailable".to_owned())?;
        let stdout = self
            .child
            .stdout
            .take()
            .ok_or_else(|| "MCP server stdout pipe unavailable".to_owned())?;
        let stderr = self.child.stderr.take()
            .ok_or_else(|| "MCP server stderr pipe unavailable".to_owned())?;
        let capture = Arc::clone(&self.stderr);
        let (sender, receive) = mpsc::sync_channel(1);
        self.io_thread = Some(
            thread::Builder::new()
                .name("wcm-smoke-stdio".to_string())
                .stack_size(256 * 1024)
                .spawn(move || {
                    let reader_capture = Arc::clone(&capture);
                    let reader = thread::Builder::new().name("wcm-smoke-stderr".into())
                        .stack_size(256 * 1024)
                        .spawn(move || drain_stderr(stderr, &reader_capture));
                    let reader = match reader {
                        Ok(reader) => reader,
                        Err(error) => {
                            capture.lock().unwrap().read_error = Some(format!("start stderr reader: {error}"));
                            return;
                        }
                    };
                    run_io(stdin, stdout, receive);
                    // The existing bounded cleanup owns this supervisor. An inherited
                    // stderr pipe cannot turn its bounded join into an unbounded wait.
                    reader.join().expect("MCP stderr reader panicked");
                })
                .map_err(|error| format!("start MCP server I/O thread: {error}"))?,
        );
        self.sender = Some(sender);
        Ok(())
    }

    pub fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let sender = self
            .sender
            .as_ref()
            .ok_or_else(|| "MCP server transport is stopped; request not queued".to_string())?;
        let id = self.next_id;
        self.next_id += 1;
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let mut serialized =
            serde_json::to_string(&payload).map_err(|err| format!("serialize request: {err}"))?;
        serialized.push('\n');
        let written = Arc::new(AtomicBool::new(false));
        let (reply, receive) = mpsc::sync_channel(1);
        let deadline = response_deadline(self.response_timeout)?;
        if let Err(error) = sender.try_send(IoCommand::Request(IoRequest {
            serialized,
            method: method.to_string(),
            id,
            deadline,
            written: Arc::clone(&written),
            reply,
        })) {
            return Err(self.request_failure(
                method,
                id,
                &written,
                false,
                false,
                format!("queue MCP request: {error}"),
            ));
        }
        let line = match receive.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Ok(line)) if Instant::now() < deadline => line,
            Ok(Err(error)) => {
                return Err(self.request_failure(method, id, &written, true, false, error));
            }
            Ok(Ok(_)) => {
                return Err(self.request_failure(
                    method,
                    id,
                    &written,
                    true,
                    true,
                    "timed out waiting: MCP response was received after the waiting deadline"
                        .to_string(),
                ));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(self.request_failure(
                    method,
                    id,
                    &written,
                    true,
                    false,
                    format!(
                        "timed out waiting for MCP response after {} ms",
                        self.response_timeout.as_millis()
                    ),
                ));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(self.request_failure(
                    method,
                    id,
                    &written,
                    true,
                    false,
                    "MCP server I/O thread stopped before replying".to_string(),
                ));
            }
        };
        let response: Value = match serde_json::from_str(&line) {
            Ok(response) => response,
            Err(error) => {
                return Err(self.request_failure(
                    method,
                    id,
                    &written,
                    true,
                    true,
                    format!("parse response JSON for {method}: {error}"),
                ));
            }
        };
        if let Err(error) = validate_response(&response, method, id) {
            return Err(self.request_failure(method, id, &written, true, true, error));
        }
        Ok(response)
    }

    fn request_failure(
        &mut self,
        method: &str,
        id: u64,
        written: &AtomicBool,
        queued: bool,
        received: bool,
        error: String,
    ) -> String {
        let written_at_failure = written.load(Ordering::Acquire);
        let cleanup = self.shutdown(true);
        let request_written = written.load(Ordering::Acquire);
        format!(
            "{error}; method={method}; id={id}; requestQueued={queued}; \
             requestWrittenAtFailure={written_at_failure}; requestWritten={request_written}; \
             responseReceived={received}; requestOutcomeUnknown={queued}; cleanup={cleanup}"
        )
    }

    pub fn initialize(&mut self) -> Result<Value, String> {
        let response = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": {
                    "name": "windows-control-smoke",
                    "version": wcm_core::SERVER_VERSION,
                }
            }),
        )?;
        if let Some(result) = response.get("result") {
            if !matches!(
                result["protocolVersion"].as_str(),
                Some("2025-03-26" | "2025-06-18")
            ) {
                let cleanup = self.shutdown(true);
                return Err(format!("unsupported initialize protocolVersion; cleanup={cleanup}"));
            }
            if let Err(error) = self.notify_initialized() {
                let cleanup = self.shutdown(true);
                return Err(format!("send notifications/initialized: {error}; cleanup={cleanup}"));
            }
        }
        Ok(response)
    }

    fn notify_initialized(&self) -> Result<(), String> {
        let (reply, receive) = mpsc::sync_channel(1);
        let deadline = response_deadline(self.response_timeout)?;
        self.sender
            .as_ref()
            .ok_or("MCP server transport is stopped")?
            .try_send(IoCommand::Initialized { deadline, reply })
            .map_err(|error| format!("queue notification: {error}"))?;
        match receive.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Ok(())) if Instant::now() >= deadline => {
                Err("timed out waiting for notification write".to_string())
            }
            Ok(result) => result,
            Err(error) => Err(format!("wait for notification write: {error}")),
        }
    }

    pub fn ping(&mut self) -> Result<Value, String> {
        self.request("ping", json!({}))
    }

    pub fn tools_list(&mut self) -> Result<Value, String> {
        self.request("tools/list", json!({}))
    }

    pub fn tools_call(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
        self.request(
            "tools/call",
            json!({
                "name": name,
                "arguments": arguments,
            }),
        )
    }

    pub fn finish(&mut self) -> Result<Value, String> {
        self.finish_checked(false)
    }

    pub(crate) fn finish_checked(&mut self, check_failed: bool) -> Result<Value, String> {
        let mut report = self.finish_report();
        if check_failed && report.get("serverStderr").is_none() {
            report["serverStderr"] = self.stderr.lock().unwrap().snapshot();
            self.cleanup.initial = Some(report.clone());
        }
        if cleanup_complete(&report) {
            Ok(report)
        } else {
            Err(format!(
                "MCP server cleanup is not complete; cleanup={report}"
            ))
        }
    }

    pub(crate) fn finish_report(&mut self) -> Value {
        self.shutdown(false)
    }

    fn shutdown(&mut self, force: bool) -> Value {
        if let Some(report) = &self.cleanup.initial {
            return report.clone();
        }
        self.sender.take();
        let mut report = shutdown_stdio_child(
            &mut self.child,
            &mut self.io_thread,
            if force { Duration::ZERO } else { EXIT_GRACE },
        );
        report["cleanupCompleted"] = json!(cleanup_complete(&report));
        if force || !cleanup_complete(&report) || report["serverExitCode"] != 0
            || report["serverTerminationAttempted"] == true
        {
            report["serverStderr"] = self.stderr.lock().unwrap().snapshot();
        }
        self.cleanup.initial = Some(report.clone());
        report
    }

    pub(crate) fn recheck_shutdown(&mut self) -> Option<Value> {
        self.cleanup.recheck(&mut self.child, &mut self.io_thread)
    }
}

impl Drop for McpStdioClient {
    fn drop(&mut self) {
        if self.cleanup.initial.is_none() {
            let report = self.shutdown(false);
            if !cleanup_complete(&report) {
                eprintln!("MCP smoke cleanup is not complete: {report}");
            }
        }
        if self.cleanup.recheck.is_none() && let Some(report) = self.recheck_shutdown() {
            eprintln!("MCP smoke cleanup recheck: {report}");
        }
    }
}

#[derive(Default)]
pub(crate) struct StdioCleanup {
    pub(crate) initial: Option<Value>,
    pub(crate) recheck: Option<Value>,
}

impl StdioCleanup {
    // A late exit can release the runtime directory but cannot erase a failed first close.
    pub(crate) fn recheck(
        &mut self,
        child: &mut Child,
        io_thread: &mut Option<thread::JoinHandle<()>>,
    ) -> Option<Value> {
        let first = self.initial.as_ref()?;
        if first["serverExitObserved"] == true && first["ioThreadReleased"] == true {
            return None;
        }
        let report = self.recheck.get_or_insert_with(|| {
            let deadline = Instant::now() + CLEANUP_RECHECK;
            let mut report = json!({
                "processId": child.id(), "cleanupTimeoutMs": CLEANUP_RECHECK.as_millis(),
                "serverTerminationAttempted":false, "serverTerminationAcknowledged":null,
                "serverTerminationFailure":null, "serverExitQueryFailure":null,
                "serverExitObserved":first["serverExitObserved"], "serverExitCode":first["serverExitCode"],
            });
            if let Some(role) = first.get("processRole") {
                report["processRole"] = role.clone();
            }
            if first["serverExitObserved"] != true {
                let mut failure = None;
                let status = wait_for_exit(child, deadline, &mut failure);
                report["serverExitObserved"] = json!(status.is_some());
                report["serverExitCode"] = json!(status.and_then(|exit| exit.code()));
                report["serverExitQueryFailure"] = json!(failure);
            }
            let panicked = join_finished_io(io_thread, deadline);
            report["ioThreadReleased"] = json!(io_thread.is_none());
            report["ioThreadPanicked"] = json!(first["ioThreadPanicked"] == true || panicked);
            report["cleanupCompleted"] = json!(cleanup_complete(&report));
            report
        });
        Some(report.clone())
    }
}

pub(crate) fn cleanup_complete(report: &Value) -> bool {
    report["serverExitObserved"] == true
        && report["ioThreadReleased"] == true
        && report["ioThreadPanicked"] == false
}

pub(crate) fn shutdown_stdio_child(
    child: &mut Child,
    io_thread: &mut Option<thread::JoinHandle<()>>,
    grace: Duration,
) -> Value {
    let deadline = Instant::now() + CLEANUP_TIMEOUT;
    let graceful_deadline = Instant::now() + grace;
    let mut query_failure = None;
    let mut status = match child.try_wait() {
        Ok(status) => status,
        Err(error) => {
            query_failure = Some(error.to_string());
            None
        }
    };
    while status.is_none() && query_failure.is_none() && Instant::now() < graceful_deadline {
        thread::sleep(Duration::from_millis(10));
        match child.try_wait() {
            Ok(observed) => status = observed,
            Err(error) => query_failure = Some(error.to_string()),
        }
    }
    let termination_attempted = status.is_none();
    let exited_before_termination = query_failure.is_none().then_some(status.is_some());
    let mut termination_acknowledged = None;
    let mut termination_failure = None;
    if termination_attempted {
        // The retained Child handle identifies only the process we spawned.
        match child.kill() {
            Ok(()) => termination_acknowledged = Some(true),
            Err(error) => {
                termination_acknowledged = Some(false);
                termination_failure = Some(error.to_string());
            }
        }
    }
    if status.is_none() {
        status = wait_for_exit(child, deadline, &mut query_failure);
    }
    let io_panicked = join_finished_io(io_thread, deadline);
    json!({
        "processId": child.id(),
        "serverExitGraceMs": grace.as_millis(),
        "serverExitObservedBeforeTermination": exited_before_termination,
        "serverExitObserved": status.is_some(),
        "serverExitCode": status.as_ref().and_then(|status| status.code()),
        "serverTerminationAttempted": termination_attempted,
        "serverTerminationAcknowledged": termination_acknowledged,
        "serverTerminationFailure": termination_failure,
        "serverExitQueryFailure": query_failure,
        "ioThreadReleased": io_thread.is_none(),
        "ioThreadPanicked": io_panicked,
        "cleanupTimeoutMs": CLEANUP_TIMEOUT.as_millis(),
    })
}

pub(crate) fn wait_for_exit(
    child: &mut Child,
    deadline: Instant,
    query_failure: &mut Option<String>,
) -> Option<std::process::ExitStatus> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() >= deadline => return None,
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(error) => {
                query_failure.get_or_insert_with(|| error.to_string());
                return None;
            }
        }
    }
}

fn join_finished_io(io_thread: &mut Option<thread::JoinHandle<()>>, deadline: Instant) -> bool {
    while io_thread
        .as_ref()
        .is_some_and(|thread| !thread.is_finished())
        && Instant::now() < deadline
    {
        thread::sleep(Duration::from_millis(10));
    }
    if io_thread
        .as_ref()
        .is_some_and(thread::JoinHandle::is_finished)
        && let Some(thread) = io_thread.take()
    {
        return thread.join().is_err();
    }
    false
}

fn validate_response(response: &Value, method: &str, id: u64) -> Result<(), String> {
    if response.get("id").and_then(Value::as_u64) != Some(id) {
        return Err(format!(
            "mismatched JSON-RPC response id for {method}: expected {id}, got {:?}",
            response.get("id")
        ));
    }
    let invalid = |reason: &str| format!("invalid JSON-RPC response for {method}: {reason}");
    if response.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(invalid("expected jsonrpc 2.0"));
    }
    if response.get("method").is_some() {
        return Err(invalid("unexpected method field"));
    }
    match (response.get("result"), response.get("error")) {
        (Some(Value::Object(_)), None) => Ok(()),
        (None, Some(error)) => {
            if error.get("code").is_some_and(|v| v.is_i64() || v.is_u64())
                && error.get("message").is_some_and(Value::is_string)
            {
                Ok(())
            } else {
                Err(invalid("expected integer error code and string message"))
            }
        }
        _ => Err(invalid("expected exactly one result or error object")),
    }
}

fn response_deadline(timeout: Duration) -> Result<Instant, String> {
    Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| "MCP timeout exceeds clock range; message not queued".to_string())
}

fn write_frame(stdin: &mut impl Write, frame: &[u8], deadline: Instant) -> Result<(), String> {
    // Dropping the sender on timeout does not discard a command already in the queue.
    if Instant::now() >= deadline {
        return Err("timed out waiting to write MCP message".to_string());
    }
    stdin
        .write_all(frame)
        .and_then(|_| stdin.flush())
        .map_err(|error| error.to_string())
}

fn run_io(mut stdin: impl Write, stdout: impl Read, receive: mpsc::Receiver<IoCommand>) {
    let mut stdout = BufReader::new(stdout);
    while let Ok(command) = receive.recv() {
        let command = match command {
            IoCommand::Request(request) => request,
            IoCommand::Initialized { deadline, reply } => {
                // A notification completes on flush and has no response on stdout.
                let result = write_frame(
                    &mut stdin,
                    b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
                    deadline,
                );
                let failed = result.is_err();
                if reply.send(result).is_err() || failed {
                    break;
                }
                continue;
            }
        };
        let result = write_frame(&mut stdin, command.serialized.as_bytes(), command.deadline)
            .map_err(|error| {
                format!(
                    "write request {} id={}: {error}",
                    command.method, command.id
                )
            })
            .and_then(|()| {
                command.written.store(true, Ordering::Release);
                read_response_line(&mut stdout, MAX_RESPONSE_LINE_BYTES)
                    .and_then(|line| {
                        line.ok_or_else(|| {
                            format!(
                                "MCP server closed stdout before replying to {}",
                                command.method
                            )
                        })
                    })
                    .map_err(|error| {
                        format!(
                            "read response for {} id={}: {error}",
                            command.method, command.id
                        )
                    })
            });
        let failed = result.is_err();
        if command.reply.send(result).is_err() || failed {
            break;
        }
    }
}

fn read_response_line<R: BufRead>(
    reader: &mut R,
    maximum: usize,
) -> Result<Option<String>, String> {
    read_stdio_line(reader, maximum, "MCP response")
}

pub(crate) fn read_stdio_line<R: BufRead>(
    reader: &mut R,
    maximum: usize,
    label: &str,
) -> Result<Option<String>, String> {
    let mut bytes = Vec::new();
    let size = reader
        .by_ref()
        .take((maximum + 1) as u64)
        .read_until(b'\n', &mut bytes)
        .map_err(|error| error.to_string())?;
    if size == 0 {
        return Ok(None);
    }
    if size > maximum {
        return Err(format!("{label} line exceeds {maximum} byte limit"));
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|error| format!("{label} line is not UTF-8: {error}"))
}

fn resolve_server_binary(root: &Path, explicit: Option<&Path>) -> Result<Option<PathBuf>, String> {
    if let Some(path) = explicit {
        let metadata = std::fs::metadata(path).map_err(|error| {
            format!(
                "inspect explicit MCP server binary ({}): {error}",
                path.display()
            )
        })?;
        if !metadata.is_file() {
            return Err(format!(
                "explicit MCP server binary is not a file: {}",
                path.display()
            ));
        }
        return Ok(Some(path.to_path_buf()));
    }
    let bin_name = if cfg!(windows) {
        format!("{MCP_BIN_NAME}.exe")
    } else {
        MCP_BIN_NAME.to_owned()
    };
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(&bin_name);
        if sibling.is_file() {
            return Ok(Some(sibling));
        }
    }
    let debug_bin = root
        .join("native")
        .join("rust")
        .join("target")
        .join("debug")
        .join(&bin_name);
    if debug_bin.is_file() {
        return Ok(Some(debug_bin));
    }
    let release_bin = root
        .join("native")
        .join("rust")
        .join("target")
        .join("release")
        .join(&bin_name);
    if release_bin.is_file() {
        return Ok(Some(release_bin));
    }
    Ok(None)
}

fn cargo_server_command(root: &Path) -> (Command, String) {
    let manifest = root.join("native").join("rust").join("Cargo.toml");
    let (cargo_cmd, _) = resolve_cargo_command();
    let mut command = Command::new(&cargo_cmd);
    command
        .args(["run", "--quiet", "-j", "1", "--manifest-path"])
        .arg(&manifest)
        .args(["--bin", MCP_BIN_NAME]);
    let description = format!(
        "{cargo_cmd} run --quiet -j 1 --manifest-path {} --bin {MCP_BIN_NAME}",
        manifest.display(),
    );
    (command, description)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::{self, Cursor, Read};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn exited_child() -> Child {
        let mut child = Command::new(env::current_exe().unwrap())
            .arg("--list")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        assert!(child.wait().unwrap().success());
        child
    }

    #[test]
    fn stderr_tail_retains_only_the_bounded_suffix_and_counts_all_bytes() {
        let mut capture = StderrTail::default();
        capture.append(b"discarded");
        capture.append(&vec![b'x'; MAX_STDERR_BYTES + 10]);
        capture.append(b"end");
        let report = capture.snapshot();
        assert_eq!(report["bytesRetained"], MAX_STDERR_BYTES);
        assert_eq!(report["bytesObserved"], MAX_STDERR_BYTES + 22);
        assert_eq!(report["tail"], format!("{}end", "x".repeat(MAX_STDERR_BYTES - 3)));
        assert_eq!(report["truncated"], true);
        assert_eq!(report["readComplete"], false);
    }

    #[test]
    fn stderr_reader_reports_empty_eof_and_read_failure_without_fabricating_completion() {
        let capture = Mutex::new(StderrTail::default());
        drain_stderr(io::empty(), &capture);
        let report = capture.lock().unwrap().snapshot();
        assert_eq!(report["tail"], "");
        assert_eq!(report["truncated"], false);
        assert_eq!(report["readComplete"], true);
        struct FailedRead;
        impl Read for FailedRead {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("controlled stderr failure"))
            }
        }
        let capture = Mutex::new(StderrTail::default());
        drain_stderr(FailedRead, &capture);
        let report = capture.lock().unwrap().snapshot();
        assert_eq!(report["readError"], "controlled stderr failure");
        assert_eq!(report["readComplete"], false);
    }

    #[test]
    fn expired_queued_request_never_reaches_the_server() {
        let (send, receive) = mpsc::sync_channel(1);
        let (reply, result) = mpsc::sync_channel(1);
        let written = Arc::new(AtomicBool::new(false));
        send.send(IoCommand::Request(IoRequest {
            serialized: "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n".into(),
            method: "ping".into(),
            id: 1,
            deadline: Instant::now(),
            written: Arc::clone(&written),
            reply,
        }))
        .unwrap();
        drop(send);
        let mut input = Vec::new();
        let mut output = Cursor::new(b"unread\n");
        run_io(&mut input, &mut output, receive);
        let error = result.try_recv().unwrap().unwrap_err();
        assert!(error.contains("timed out waiting"), "{error}");
        assert!(input.is_empty());
        assert_eq!(output.position(), 0);
        assert!(!written.load(Ordering::Acquire));
    }

    #[test]
    fn expired_initialized_notification_is_not_written() {
        let (send, receive) = mpsc::sync_channel(1);
        let (reply, result) = mpsc::sync_channel(1);
        send.send(IoCommand::Initialized {
            deadline: Instant::now(),
            reply,
        })
        .unwrap();
        drop(send);
        let mut input = Vec::new();
        run_io(&mut input, io::empty(), receive);
        let error = result.try_recv().unwrap().unwrap_err();
        assert!(error.contains("timed out waiting"), "{error}");
        assert!(input.is_empty());
    }

    #[test]
    fn unrepresentable_timeout_returns_an_error_instead_of_panicking() {
        let error = response_deadline(Duration::MAX).unwrap_err();
        assert!(error.contains("not queued"), "{error}");
    }

    #[test]
    fn response_validation_keeps_rpc_errors_distinct_from_transport_failures() {
        let error = json!({"code": -32601, "message": "Method not found", "data": {}});
        let valid = json!({"jsonrpc": "2.0", "id": 1, "error": error});
        assert!(validate_response(&valid, "ping", 1).is_ok());

        for response in [
            json!({"id": 1, "result": {}}),
            json!({"jsonrpc": "1.0", "id": 1, "result": {}}),
            json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "result": {}}),
            json!({"jsonrpc": "2.0", "id": 1}),
            json!({"jsonrpc": "2.0", "id": 1, "result": null}),
            json!({"jsonrpc": "2.0", "id": 1, "error": {"code": 1.5, "message": "invalid"}}),
            json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32601}}),
        ] {
            assert!(validate_response(&response, "ping", 1).is_err(), "{response}");
        }
    }

    #[test]
    fn shutdown_distinguishes_a_prior_exit_from_termination() {
        let report = shutdown_stdio_child(&mut exited_child(), &mut None, EXIT_GRACE);
        assert!(cleanup_complete(&report));
        assert_eq!(report["serverExitGraceMs"], 250);
        assert_eq!(report["serverExitObservedBeforeTermination"], true);
        assert_eq!(report["serverTerminationAttempted"], false);
        assert_eq!(report.get("serverTerminationAcknowledged"), Some(&Value::Null));
        assert_eq!(report["serverExitCode"], 0);
    }

    #[test]
    fn shutdown_recheck_joins_late_io_without_changing_the_initial_failure() {
        let (release, blocked) = mpsc::channel::<()>();
        let mut thread = Some(thread::spawn(move || blocked.recv().unwrap()));
        assert!(!join_finished_io(&mut thread, Instant::now()));
        assert!(thread.is_some());
        let mut client = McpStdioClient {
            child: exited_child(), sender: None, io_thread: thread,
            stderr: Arc::default(),
            cleanup: StdioCleanup {
                initial: Some(json!({"serverExitObserved":true,"serverExitCode":0,"cleanupCompleted":false,
                    "ioThreadReleased":false,"ioThreadPanicked":false})),
                ..Default::default()
            },
            response_timeout: Duration::ZERO, next_id: 1, server_desc: "controlled".into(),
        };
        let first = client.finish().unwrap_err();
        assert_eq!(client.finish_report()["cleanupCompleted"], false);
        assert_eq!(client.finish_report()["ioThreadReleased"], false);
        release.send(()).unwrap();
        let later = client.recheck_shutdown().unwrap();
        assert!(cleanup_complete(&later));
        assert_eq!(later["serverExitCode"], 0);
        assert_eq!(later["serverTerminationAttempted"], false);
        assert!(client.io_thread.is_none());
        assert_eq!(client.finish().unwrap_err(), first);
        assert_eq!(client.recheck_shutdown().unwrap(), later);
        assert!(client.ping().unwrap_err().contains("request not queued"));
    }

    #[test]
    fn shutdown_recheck_observes_exit_without_losing_a_previous_reader_panic() {
        let mut child = exited_child();
        for panicked in [true, false] {
            let mut cleanup = StdioCleanup {
                initial: Some(json!({"serverExitObserved":false,"ioThreadReleased":true,
                    "ioThreadPanicked":panicked, "processRole":"win32-fixture"})),
                ..Default::default()
            };
            let later = cleanup.recheck(&mut child, &mut None).unwrap();
            assert_eq!(later["processRole"], "win32-fixture");
            assert_eq!(later["serverExitObserved"], true);
            assert_eq!(later["ioThreadPanicked"], panicked);
            assert_eq!(later["cleanupCompleted"], !panicked);
            assert_eq!(later["serverTerminationAttempted"], false);
            let mut settled = StdioCleanup { initial: Some(later), ..Default::default() };
            assert!(settled.recheck(&mut child, &mut None).is_none());
        }
    }

    #[test]
    fn shutdown_recheck_remains_incomplete_when_the_reader_is_still_blocked() {
        let mut child = exited_child();
        let (release, blocked) = mpsc::channel::<()>();
        let mut reader = Some(thread::spawn(move || blocked.recv().unwrap()));
        let mut cleanup = StdioCleanup {
            initial: Some(json!({"serverExitObserved":true,"ioThreadReleased":false,
                "ioThreadPanicked":false})),
            ..Default::default()
        };
        let later = cleanup.recheck(&mut child, &mut reader).unwrap();
        assert_eq!(later["ioThreadReleased"], false);
        assert!(!cleanup_complete(&later));
        release.send(()).unwrap();
        reader.take().unwrap().join().unwrap();
        assert_eq!(cleanup.recheck(&mut child, &mut reader).unwrap(), later);
    }

    #[test]
    fn response_line_budget_includes_delimiter_and_preserves_the_next_line() {
        let first = b"{\"id\":1}\n";
        let second = b"{\"id\":2}\n";
        let mut bytes = first.to_vec();
        bytes.extend_from_slice(second);
        let mut reader = BufReader::with_capacity(1, Cursor::new(bytes));
        assert_eq!(
            read_response_line(&mut reader, first.len()).unwrap(),
            Some(String::from_utf8(first.to_vec()).unwrap())
        );
        assert_eq!(
            read_response_line(&mut reader, second.len()).unwrap(),
            Some(String::from_utf8(second.to_vec()).unwrap())
        );
    }

    #[test]
    fn oversized_response_stops_after_one_sentinel_without_draining_the_line() {
        let mut reader = Cursor::new(b"abcdef\n");
        let error = read_response_line(&mut reader, 4).unwrap_err();
        assert!(error.contains("exceeds 4 byte limit"));
        assert_eq!(reader.position(), 5);
    }

    #[test]
    fn response_line_reader_retains_eof_utf8_and_io_failures() {
        let mut empty = Cursor::new([]);
        assert_eq!(read_response_line(&mut empty, 16).unwrap(), None);
        let mut invalid_utf8 = Cursor::new([0xff, b'\n']);
        assert!(
            read_response_line(&mut invalid_utf8, 16)
                .unwrap_err()
                .contains("not UTF-8")
        );
        struct FailedRead;
        impl Read for FailedRead {
            fn read(&mut self, _bytes: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("controlled stdout read failure"))
            }
        }
        let mut failed = BufReader::new(FailedRead);
        assert_eq!(
            read_response_line(&mut failed, 16).unwrap_err(),
            "controlled stdout read failure"
        );
        let mut final_line = Cursor::new(b"{\"id\":1}");
        assert_eq!(
            read_response_line(&mut final_line, 8).unwrap(),
            Some("{\"id\":1}".to_string())
        );
    }

    #[test]
    fn explicit_binary_errors_do_not_select_a_fallback_or_spawn_another_server() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = env::temp_dir().join(format!("wcm-smoke-binary-{}-{nanos}", std::process::id()));
        let native = root.join("native");
        let rust = native.join("rust");
        let target = rust.join("target");
        let debug = target.join("debug");
        fs::create_dir_all(&debug).unwrap();
        let fallback = debug.join(if cfg!(windows) {
            format!("{MCP_BIN_NAME}.exe")
        } else {
            MCP_BIN_NAME.to_string()
        });
        let explicit = root.join("explicit-server");
        fs::write(&fallback, b"metadata-only fixture; never executed").unwrap();
        fs::write(&explicit, b"metadata-only fixture; never executed").unwrap();
        let missing = root.join("missing-server");

        let selected = resolve_server_binary(&root, Some(&explicit));
        let missing_resolution = resolve_server_binary(&root, Some(&missing));
        let directory_resolution = resolve_server_binary(&root, Some(&debug));
        let missing_spawn = McpStdioClient::spawn(Some(&root), Some(&missing), &[]).map(drop);
        let directory_spawn = McpStdioClient::spawn(Some(&root), Some(&debug), &[]).map(drop);
        let missing_core = crate::suites::run_core_smoke(crate::suites::CoreSmokeOptions {
            root: Some(root.clone()),
            server_bin: Some(missing.clone()),
        });
        let missing_fixture =
            crate::suites::run_win32_fixture_smoke(crate::suites::CoreSmokeOptions {
                root: Some(root.clone()),
                server_bin: Some(missing.clone()),
            });

        fs::remove_file(&explicit).unwrap();
        fs::remove_file(&fallback).unwrap();
        for directory in [&debug, &target, &rust, &native, &root] {
            fs::remove_dir(directory).unwrap();
        }
        assert_eq!(selected.unwrap(), Some(explicit));
        for failure in [
            missing_resolution.unwrap_err(),
            missing_spawn.unwrap_err(),
            missing_core.unwrap_err(),
            missing_fixture.unwrap_err(),
        ] {
            assert!(failure.contains("inspect explicit MCP server binary"));
            assert!(failure.contains(missing.to_str().unwrap()));
            assert!(!failure.contains("spawn MCP server"));
        }
        for failure in [
            directory_resolution.unwrap_err(),
            directory_spawn.unwrap_err(),
        ] {
            assert!(failure.contains("explicit MCP server binary is not a file"));
            assert!(failure.contains(debug.to_str().unwrap()));
            assert!(!failure.contains("spawn MCP server"));
        }
        assert!(!root.exists());
    }

    #[test]
    fn cargo_fallback_limits_jobs_and_preserves_manifest_argument_boundaries() {
        let root = Path::new("workspace with spaces");
        let (command, description) = cargo_server_command(root);
        let args: Vec<_> = command.get_args().map(|arg| arg.to_owned()).collect();
        let manifest = root.join("native").join("rust").join("Cargo.toml");
        assert_eq!(
            args,
            [
                std::ffi::OsString::from("run"),
                std::ffi::OsString::from("--quiet"),
                std::ffi::OsString::from("-j"),
                std::ffi::OsString::from("1"),
                std::ffi::OsString::from("--manifest-path"),
                manifest.as_os_str().to_owned(),
                std::ffi::OsString::from("--bin"),
                std::ffi::OsString::from(MCP_BIN_NAME),
            ]
        );
        assert!(description.contains("run --quiet -j 1"));
        assert!(description.contains(&manifest.display().to_string()));
    }
}
