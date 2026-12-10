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
            return (Vec::new(), false);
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
                Err(_) => break,
            }
        }
        (captured, truncated)
    })
}

pub fn run_argv_command(args: &JsonObject) -> Result<JsonObject, (String, String)> {
    let argv: Vec<String> = args
        .get("argv")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    if argv.is_empty() || argv[0].trim().is_empty() {
        return Err((
            "validation_failed".to_string(),
            "exec.run requires a non-empty argv array.".to_string(),
        ));
    }
    let timeout_ms = args
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .unwrap_or(5_000)
        .clamp(100, 60_000);

    let mut cmd = Command::new(&argv[0]);
    if argv.len() > 1 {
        cmd.args(&argv[1..]);
    }
    if let Some(cwd) = args.get("cwd").and_then(Value::as_str)
        && !cwd.trim().is_empty()
    {
        cmd.current_dir(cwd);
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| ("provider_unavailable".to_string(), format!("exec.run spawn failed: {e}")))?;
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
                return Err((
                    "internal_error".to_string(),
                    format!("exec.run wait failed: {e}"),
                ));
            }
        }
    };

    let (stdout_bytes, stdout_truncated) = stdout_handle.join().unwrap_or_default();
    let (stderr_bytes, stderr_truncated) = stderr_handle.join().unwrap_or_default();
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
