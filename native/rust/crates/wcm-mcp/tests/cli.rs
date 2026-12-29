#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::ffi::OsStr;
use std::fmt::Debug;
use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

fn run_cli(args: &[impl AsRef<OsStr> + Debug], input: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_windows-control-mcp-native"));
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("WINDOWS_CONTROL_MCP_")
        {
            command.env_remove(key);
        }
    }
    let mut child = command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(input) = input {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    // Keep stdin open for informational flags: they must not wait for MCP input.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            status => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("CLI did not exit for {args:?}: {status:?}");
            }
        }
    }
    child.wait_with_output().unwrap()
}

#[test]
fn help_flags_exit_without_waiting_for_stdin() {
    for flag in ["--help", "-h", "help"] {
        let output = run_cli(&[flag], None);
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let help = String::from_utf8(output.stdout).unwrap();
        assert!(help.contains("Usage: windows-control-mcp-native"));
        assert!(help.contains("--stdio") && help.contains("--help") && help.contains("--version"));
        assert!(help.contains("stdin") && help.contains("stdout"));
    }
}

#[test]
fn version_flags_exit_without_waiting_for_stdin() {
    for flag in ["--version", "-V"] {
        let output = run_cli(&[flag], None);
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("windows-control-mcp-native {}\n", wcm_mcp::server_version())
        );
    }
}

#[test]
fn unsupported_or_mixed_options_fail_without_echoing_values() {
    for args in [
        &["--unknown=private-value"][..],
        &["--version", "private-value"],
        &["--help", "private-value"],
        &["--stdio", "--help"],
        &["--stdio", "--stdio"],
    ] {
        let output = run_cli(args, None);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert_eq!(
            String::from_utf8(output.stderr).unwrap().trim(),
            "windows-control-mcp-native: invalid arguments. Run with --help for usage."
        );
    }
}

#[cfg(windows)]
#[test]
fn non_unicode_arguments_return_a_usage_error_instead_of_panicking() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    let output = run_cli(&[OsString::from_wide(&[0xd800])], None);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8(output.stderr).unwrap().trim(),
        "windows-control-mcp-native: invalid arguments. Run with --help for usage."
    );
}

#[test]
fn default_startup_preserves_json_rpc_without_a_cli_banner() {
    let initialize = json!({"jsonrpc":"2.0", "id":1, "method":"initialize",
        "params":{"protocolVersion":"2025-03-26", "capabilities":{},
            "clientInfo":{"name":"cli-test", "version":"1"}}});
    let ping = json!({"jsonrpc":"2.0", "id":2, "method":"ping"});
    let input = format!("{initialize}\n{ping}\n");
    for args in [&[][..], &["--stdio"][..]] {
        let output = run_cli(args, Some(&input));
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let stdout = String::from_utf8(output.stdout).unwrap();
        let replies: Vec<Value> = stdout
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0]["id"], 1);
        assert_eq!(
            replies[0]["result"]["serverInfo"]["version"],
            wcm_mcp::server_version()
        );
        assert_eq!(replies[1], json!({"jsonrpc":"2.0", "id":2, "result":{}}));
    }
}

#[test]
fn malformed_worker_arguments_keep_the_worker_error_path() {
    let output = run_cli(&["--owned-desktop-worker", "--help"], None);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8(output.stderr).unwrap().trim(),
        "Owned desktop worker requires desktop and job names."
    );
}
