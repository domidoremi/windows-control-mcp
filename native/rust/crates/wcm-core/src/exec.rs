use std::io::Read;
use std::process::{Command, Stdio};
#[cfg(windows)]
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::types::JsonObject;

const MAX_CAPTURE_BYTES: usize = 2 * 1024 * 1024;

#[cfg(windows)]
#[path = "exec/owned_tree.rs"]
mod owned_tree;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProcessScope {
    DirectChild,
    OwnedTree,
}

pub(crate) const PROCESS_DIAGNOSTIC_FIELDS: &[&str] = &[
    "processScope", "processCreationAttempted", "processCreationSucceeded",
    "jobAssignmentAttempted", "jobAssignmentAcknowledged", "jobMembershipVerified",
    "processResumeAttempted", "processResumeAcknowledged",
    "processResumePreviousCount",
    "treeCleanupAttempted", "treeTerminationAttempted", "treeTerminationAcknowledged",
    "treeCleanupCompleted", "remainingOwnedProcesses", "childExitConfirmed",
    "treeFailureStage", "treeNativeErrorCode",
    "treeCleanupFailureStage", "treeCleanupNativeErrorCode",
    "treeCleanupDeadlineExceeded", "treeCleanupTimeoutMs",
    "unassignedChildTerminationAttempted", "unassignedChildTerminationAcknowledged",
];

// A descendant can keep a copy of the write end long after the direct child exits.
#[cfg(windows)]
struct ChildPipe<R> {
    reader: R,
    finished: Arc<AtomicBool>,
    tail: Option<usize>,
}

#[cfg(windows)]
impl<R> ChildPipe<R> {
    fn new(reader: R, finished: &Arc<AtomicBool>) -> Self {
        Self {
            reader,
            finished: finished.clone(),
            tail: None,
        }
    }
}

#[cfg(windows)]
impl<R: Read + std::os::windows::io::AsRawHandle> Read for ChildPipe<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use windows::Win32::Foundation::{ERROR_BROKEN_PIPE, HANDLE};
        use windows::Win32::System::Pipes::PeekNamedPipe;
        use windows::core::HRESULT;

        if buf.is_empty() {
            return Ok(0);
        }
        let pipe = HANDLE(self.reader.as_raw_handle());
        let mut idle_ms = 1;
        loop {
            let finished = self.finished.load(Ordering::Acquire);
            let mut available = 0;
            // This thread owns the only reader, so a read up to the peeked size cannot
            // block waiting for a writer. A broken pipe is normal EOF, not truncation.
            match unsafe { PeekNamedPipe(pipe, None, 0, None, Some(&mut available), None) } {
                Ok(()) => {}
                Err(e) if e.code() == HRESULT::from_win32(ERROR_BROKEN_PIPE.0) => return Ok(0),
                Err(e) => return Err(std::io::Error::other(e)),
            }
            let mut count = (available as usize).min(buf.len());
            if finished {
                // Only drain the bytes already queued at exit, even if another writer
                // keeps producing output. An open pipe beyond that point is incomplete.
                let left = self
                    .tail
                    .get_or_insert((available as usize).min(MAX_CAPTURE_BYTES + 1));
                count = count.min(*left);
                if count == 0 {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                }
            }
            if count != 0 {
                let n = self.reader.read(&mut buf[..count])?;
                if let Some(left) = &mut self.tail {
                    *left -= n;
                }
                return Ok(n);
            }
            thread::sleep(Duration::from_millis(idle_ms));
            idle_ms = (idle_ms * 2).min(10);
        }
    }
}

fn spawn_pipe_reader<R: Read + Send + 'static>(
    pipe: Option<R>,
    max_bytes: usize,
) -> thread::JoinHandle<(Vec<u8>, bool)> {
    thread::spawn(move || {
        let Some(mut reader) = pipe else {
            return (Vec::new(), true);
        };
        let mut captured = Vec::new();
        let mut truncated = false;
        let mut chunk = [0u8; 8192];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if captured.len() < max_bytes {
                        let remaining = max_bytes - captured.len();
                        let take = remaining.min(n);
                        captured.extend_from_slice(&chunk[..take]);
                        if take < n {
                            truncated = true;
                        }
                    } else {
                        truncated = true;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return (captured, true),
            }
        }
        (captured, truncated)
    })
}

pub(crate) struct ValidatedExecArgs {
    pub argv: Vec<String>,
    pub cwd: Option<String>,
    pub timeout_ms: u64,
    pub process_scope: ProcessScope,
}

pub(crate) struct ExecValidationError {
    pub input_path: String,
    pub message: String,
}

pub(crate) fn validate_exec_run_args(
    args: &JsonObject,
) -> Result<ValidatedExecArgs, ExecValidationError> {
    let process_scope = match args.get("processScope") {
        None => ProcessScope::DirectChild,
        Some(Value::String(scope)) if scope == "direct_child" => ProcessScope::DirectChild,
        Some(Value::String(scope)) if scope == "owned_tree" => ProcessScope::OwnedTree,
        _ => return Err(ExecValidationError {
            input_path: "$.processScope".into(),
            message: "exec.run.processScope must be direct_child or owned_tree.".into(),
        }),
    };
    let Some(items) = args.get("argv").and_then(Value::as_array) else {
        return Err(ExecValidationError {
            input_path: "$.argv".to_string(),
            message: "exec.run requires a non-empty argv array.".to_string(),
        });
    };
    if items.is_empty() {
        return Err(ExecValidationError {
            input_path: "$.argv".to_string(),
            message: "exec.run requires a non-empty argv array.".to_string(),
        });
    }
    let mut argv = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let Some(arg) = item.as_str() else {
            return Err(ExecValidationError {
                input_path: format!("$.argv[{idx}]"),
                message: format!("exec.run argv[{idx}] must be a string."),
            });
        };
        argv.push(arg.to_string());
    }
    if argv[0].trim().is_empty() {
        return Err(ExecValidationError {
            input_path: "$.argv[0]".to_string(),
            message: "exec.run requires a non-empty executable in argv[0].".to_string(),
        });
    }
    let cwd = match args.get("cwd") {
        None => None,
        Some(Value::String(raw)) => {
            if raw.trim().is_empty() {
                None
            } else {
                Some(raw.clone())
            }
        }
        Some(_) => {
            return Err(ExecValidationError {
                input_path: "$.cwd".to_string(),
                message: "exec.run.cwd must be a string.".to_string(),
            });
        }
    };
    let timeout_ms = match args.get("timeoutMs") {
        None => 5_000u64,
        Some(val) => {
            let Some(parsed) = crate::plan::integral_json_i64(val, 100..=60_000) else {
                return Err(ExecValidationError {
                    input_path: "$.timeoutMs".to_string(),
                    message: "exec.run.timeoutMs must be an integer between 100 and 60000."
                        .to_string(),
                });
            };
            parsed as u64
        }
    };
    Ok(ValidatedExecArgs {
        argv,
        cwd,
        timeout_ms,
        process_scope,
    })
}

pub fn run_argv_command(args: &JsonObject) -> Result<JsonObject, (String, String)> {
    let validated = validate_exec_run_args(args)
        .map_err(|err| ("validation_failed".to_string(), err.message))?;
    run_validated_command(validated).map_err(|err| (err.code.to_string(), err.message))
}

pub(crate) struct ProcessError {
    pub code: &'static str,
    pub message: String,
    pub dispatched: bool,
    pub diagnostics: JsonObject,
}

pub(crate) fn run_validated_command(args: ValidatedExecArgs) -> Result<JsonObject, ProcessError> {
    let ValidatedExecArgs {
        argv,
        cwd,
        timeout_ms,
        process_scope,
    } = args;
    #[cfg(not(windows))]
    if process_scope == ProcessScope::OwnedTree {
        return Err(ProcessError {
            code: "not_supported", message: "owned_tree execution requires Windows.".into(),
            dispatched: false, diagnostics: json!({"processScope":"owned_tree",
                "processSpawnAttempted":false,"processCreationAttempted":false,
                "processCreationSucceeded":false}).as_object().cloned().unwrap_or_default(),
        });
    }
    #[cfg(windows)]
    let mut tree = if process_scope == ProcessScope::OwnedTree {
        Some(owned_tree::OwnedTree::new().map_err(|error| ProcessError {
            code: "provider_unavailable",
            message: format!("exec.run owned job creation failed: {error}"),
            dispatched: false,
            diagnostics: serde_json::from_value(json!({"processScope":"owned_tree",
                "treeFailureStage":"prepare_job","treeNativeErrorCode":error.code().0,
                "processSpawnAttempted":false,
                "processCreationAttempted":false,"processCreationSucceeded":false})).unwrap_or_default(),
        })?)
    } else { None };

    let mut cmd = Command::new(&argv[0]);
    if argv.len() > 1 {
        cmd.args(&argv[1..]);
    }
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    // The MCP host owns stdin; exec.run accepts argv only.
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    if tree.is_some() {
        use std::os::windows::process::CommandExt;
        use windows::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
        cmd.creation_flags((CREATE_SUSPENDED | CREATE_NO_WINDOW).0);
    }

    let mut child = cmd.spawn().map_err(|e| ProcessError {
        code: "provider_unavailable",
        message: format!("exec.run spawn failed: {e}"),
        dispatched: false,
        diagnostics: {
            #[cfg(windows)]
            { tree.as_ref().map_or_else(JsonObject::new, |tree| {
                let mut diagnostics = tree.diagnostics();
                diagnostics.insert("processCreationAttempted".into(), json!(true));
                diagnostics
            }) }
            #[cfg(not(windows))]
            { JsonObject::new() }
        },
    })?;
    #[cfg(windows)]
    if let Some(tree) = &mut tree {
        if let Err(error) = tree.admit_and_resume(&child) {
            tree.cleanup(&mut child);
            return Err(ProcessError { code: "provider_unavailable",
                message: format!("exec.run owned job admission failed: {error}"),
                dispatched: true, diagnostics: tree.diagnostics() });
        }
    }
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    #[cfg(windows)]
    let finished = Arc::new(AtomicBool::new(false));
    #[cfg(windows)]
    let stdout = stdout.map(|reader| ChildPipe::new(reader, &finished));
    #[cfg(windows)]
    let stderr = stderr.map(|reader| ChildPipe::new(reader, &finished));
    let stdout_handle = spawn_pipe_reader(stdout, MAX_CAPTURE_BYTES);
    let stderr_handle = spawn_pipe_reader(stderr, MAX_CAPTURE_BYTES);

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let result = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok((false, Some(status))),
            Ok(None) => {
                if Instant::now() >= deadline {
                    #[cfg(windows)]
                    if tree.is_some() { break Ok((true, None)); }
                    let _ = child.kill();
                    let status = child.wait().ok();
                    break Ok((true, status));
                }
                thread::sleep(Duration::from_millis(15));
            }
            Err(e) => {
                #[cfg(windows)]
                let direct_child = tree.is_none();
                #[cfg(not(windows))]
                let direct_child = true;
                if direct_child {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                break Err(ProcessError {
                    code: "internal_error",
                    message: format!("exec.run wait failed: {e}"),
                    dispatched: true,
                    diagnostics: JsonObject::new(),
                });
            }
        }
    };
    #[cfg(windows)]
    if let Some(tree) = &mut tree { tree.cleanup(&mut child); }

    #[cfg(windows)]
    finished.store(true, Ordering::Release);
    let (stdout_bytes, stdout_truncated) = stdout_handle.join().unwrap_or((Vec::new(), true));
    let (stderr_bytes, stderr_truncated) = stderr_handle.join().unwrap_or((Vec::new(), true));
    let (timed_out, status) = result.map_err(|mut error| {
        #[cfg(windows)]
        if let Some(tree) = &tree { error.diagnostics = tree.diagnostics(); }
        error
    })?;
    #[cfg(windows)]
    let status = if tree.is_some() && status.is_none() { child.try_wait().ok().flatten() } else { status };
    let exit_code = status.and_then(|s| s.code()).unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&stdout_bytes).to_string();
    let stderr = String::from_utf8_lossy(&stderr_bytes).to_string();

    let mut data = JsonObject::new();
    data.insert("argv".to_string(), json!(argv));
    data.insert("exitCode".to_string(), json!(exit_code));
    data.insert("timedOut".to_string(), json!(timed_out));
    data.insert("stdout".to_string(), json!(stdout));
    data.insert("stderr".to_string(), json!(stderr));
    #[cfg(windows)]
    if let Some(tree) = tree { data.extend(tree.diagnostics()); }
    if stdout_truncated {
        data.insert("stdoutTruncated".to_string(), json!(true));
    }
    if stderr_truncated {
        data.insert("stderrTruncated".to_string(), json!(true));
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_scope_is_explicit_and_defaults_to_direct_child() {
        for scope in [None, Some(json!("direct_child")), Some(json!("owned_tree"))] {
            let mut args = json!({"argv":["fixture.exe"]});
            if let Some(scope) = scope { args["processScope"] = scope; }
            let validated = validate_exec_run_args(args.as_object().unwrap()).ok().unwrap();
            assert!(validated.process_scope == if args["processScope"] == "owned_tree" {
                ProcessScope::OwnedTree
            } else { ProcessScope::DirectChild });
        }
        for scope in [Value::Null, json!(true), json!(17), json!(""), json!("tree")] {
            let args = json!({"argv":["fixture.exe"],"processScope":scope});
            let error = validate_exec_run_args(args.as_object().unwrap()).err().unwrap();
            assert_eq!(error.input_path, "$.processScope");
        }
    }

    #[test]
    fn pipe_reader_retries_interrupted_reads_and_marks_incomplete_output() {
        struct FailOnce(Option<std::io::ErrorKind>);
        impl Read for FailOnce {
            fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
                match self.0.take() {
                    Some(kind) => Err(kind.into()),
                    None => Ok(0),
                }
            }
        }
        let capture = |kind| {
            let pipe = b"prefix"
                .as_slice()
                .chain(FailOnce(Some(kind)))
                .chain(b"tail".as_slice());
            spawn_pipe_reader(Some(pipe), 10).join().unwrap()
        };
        assert_eq!(
            capture(std::io::ErrorKind::Interrupted),
            (b"prefixtail".to_vec(), false)
        );
        assert_eq!(
            capture(std::io::ErrorKind::Other),
            (b"prefix".to_vec(), true)
        );
    }

    #[cfg(windows)]
    #[test]
    fn run_argv_command_preserves_host_stdin() {
        use std::io::Write;

        const HOST: &str = "WCM_TEST_EXEC_STDIN_HOST";
        const NEXT_LINE: &str = "next-request\n";
        if std::env::var_os(HOST).is_some() {
            let mut args = JsonObject::new();
            args.insert("argv".to_string(), json!(["findstr", "next-request"]));
            args.insert("timeoutMs".to_string(), json!(2000));
            let result = run_argv_command(&args).unwrap();
            assert_eq!(result["timedOut"], false);
            assert_eq!(result["stdout"], "");

            let mut next = String::new();
            std::io::stdin().read_line(&mut next).unwrap();
            assert_eq!(next, NEXT_LINE);
            return;
        }

        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("exec::tests::run_argv_command_preserves_host_stdin")
            .env(HOST, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(NEXT_LINE.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "stdout={stdout}\nstderr={stderr}");
        assert!(stdout.contains("1 passed"), "{stdout}");
    }

    #[cfg(windows)]
    #[test]
    fn run_argv_command_drains_large_stdout_without_pipe_deadlock() {
        let mut args = JsonObject::new();
        // Emit ~40 KB to stdout (far above Windows' ~4 KB default pipe buffer).
        args.insert(
            "argv".to_string(),
            json!([
                "cmd",
                "/C",
                "for /L %i in (1,1,500) do @echo 01234567890123456789012345678901234567890123456789012345678901234567890123456789"
            ]),
        );
        args.insert("timeoutMs".to_string(), json!(5000));
        let res = run_argv_command(&args).unwrap();
        assert_eq!(res["timedOut"], json!(false));
        assert_eq!(res["exitCode"], json!(0));
        assert!(res["stdout"].as_str().unwrap().len() >= 40_000);
        assert!(!res.contains_key("stdoutTruncated"));
        assert!(!res.contains_key("stderrTruncated"));
    }

    #[cfg(windows)]
    #[test]
    fn child_pipe_finishes_with_queued_output_when_a_writer_stays_open() {
        use std::io::Write;

        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"prefix").unwrap();
        let pipe = ChildPipe::new(reader, &Arc::new(AtomicBool::new(true)));
        let handle = spawn_pipe_reader(Some(pipe), MAX_CAPTURE_BYTES);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !handle.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        drop(writer);
        assert_eq!(handle.join().unwrap(), (b"prefix".to_vec(), true));
    }

    #[cfg(windows)]
    #[test]
    fn child_pipe_does_not_extend_final_drain_for_later_writes() {
        use std::io::Write;

        let (reader, mut writer) = std::io::pipe().unwrap();
        let finished = Arc::new(AtomicBool::new(false));
        let mut pipe = ChildPipe::new(reader, &finished);
        writer.write_all(b"abc").unwrap();
        let mut byte = [0];
        pipe.read_exact(&mut byte).unwrap();
        assert_eq!(byte, [b'a']);
        finished.store(true, Ordering::Release);
        pipe.read_exact(&mut byte).unwrap();
        assert_eq!(byte, [b'b']);
        writer.write_all(b"late").unwrap();
        drop(writer);
        let capture = spawn_pipe_reader(Some(pipe), MAX_CAPTURE_BYTES);
        assert_eq!(capture.join().unwrap(), (b"c".to_vec(), true));
    }
}
