use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::types::JsonObject;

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
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let timed_out = loop {
        match child.try_wait() {
            Ok(Some(_)) => break false,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    break true;
                }
                thread::sleep(Duration::from_millis(15));
            }
            Err(e) => {
                return Err((
                    "internal_error".to_string(),
                    format!("exec.run wait failed: {e}"),
                ));
            }
        }
    };

    let output = child
        .wait_with_output()
        .map_err(|e| ("internal_error".to_string(), format!("exec.run output failed: {e}")))?;
    let exit_code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    let mut data = JsonObject::new();
    data.insert("argv".to_string(), json!(argv));
    data.insert("exitCode".to_string(), json!(exit_code));
    data.insert("timedOut".to_string(), json!(timed_out));
    data.insert("stdout".to_string(), json!(stdout));
    data.insert("stderr".to_string(), json!(stderr));
    Ok(data)
}
