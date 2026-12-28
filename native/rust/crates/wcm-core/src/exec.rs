use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::types::JsonObject;

const MAX_CAPTURE_BYTES: usize = 2 * 1024 * 1024;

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
}

pub(crate) struct ExecValidationError {
    pub input_path: String,
    pub message: String,
}

pub(crate) fn validate_exec_run_args(
    args: &JsonObject,
) -> Result<ValidatedExecArgs, ExecValidationError> {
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
}

pub(crate) fn run_validated_command(args: ValidatedExecArgs) -> Result<JsonObject, ProcessError> {
    let ValidatedExecArgs {
        argv,
        cwd,
        timeout_ms,
    } = args;

    let mut cmd = Command::new(&argv[0]);
    if argv.len() > 1 {
        cmd.args(&argv[1..]);
    }
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| ProcessError {
        code: "provider_unavailable",
        message: format!("exec.run spawn failed: {e}"),
        dispatched: false,
    })?;
    let stdout_handle = spawn_pipe_reader(child.stdout.take(), MAX_CAPTURE_BYTES);
    let stderr_handle = spawn_pipe_reader(child.stderr.take(), MAX_CAPTURE_BYTES);

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let (timed_out, status) = loop {
        match child.try_wait() {
            Ok(Some(status)) => break (false, Some(status)),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let status = child.wait().ok();
                    break (true, status);
                }
                thread::sleep(Duration::from_millis(15));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(ProcessError {
                    code: "internal_error",
                    message: format!("exec.run wait failed: {e}"),
                    dispatched: true,
                });
            }
        }
    };

    let (stdout_bytes, stdout_truncated) = stdout_handle.join().unwrap_or((Vec::new(), true));
    let (stderr_bytes, stderr_truncated) = stderr_handle.join().unwrap_or((Vec::new(), true));
    let exit_code = status.and_then(|s| s.code()).unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&stdout_bytes).to_string();
    let stderr = String::from_utf8_lossy(&stderr_bytes).to_string();

    let mut data = JsonObject::new();
    data.insert("argv".to_string(), json!(argv));
    data.insert("exitCode".to_string(), json!(exit_code));
    data.insert("timedOut".to_string(), json!(timed_out));
    data.insert("stdout".to_string(), json!(stdout));
    data.insert("stderr".to_string(), json!(stderr));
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
    }
}
