#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::io;
use std::os::windows::process::CommandExt;
use std::process::Command;

use serde_json::{Value, json};

#[test]
fn standalone_diagnostic_repair_runs_in_powershell_and_preserves_existing_settings() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("wcm repair Team's $tool {}", wcm_core::trace_id()));
    fs::create_dir(&root)?;
    let dev = root.join("Team's $tool dev.exe");
    fs::copy(env!("CARGO_BIN_EXE_windows-control-dev"), &dev)?;
    let server = root.join("Team's $tool server.exe");
    // Inspected only, never executed. No Cargo workspace is present.
    fs::write(&server, b"synthetic server fixture")?;
    let config = root.join("Team's $tool client.json");
    let original = json!({"mcpServers":{
        "windows-control-mcp":{"command":"old.exe","args":["old"],"disabled":false,
            "env":{"WINDOWS_CONTROL_MCP_PROFILE":"desktop-auto","CUSTOM":"synthetic-private-setting"}},
        "other":{"command":"unchanged.exe"}},"top":true});
    let check = |profile: Option<&str>| -> io::Result<Value> {
        let mut command = Command::new(&dev);
        command.creation_flags(0x08000000).arg("client-config-check")
            .arg("--root").arg(&root).arg("--config-path").arg(&config)
            .arg("--entrypoint-path").arg(&server);
        if let Some(profile) = profile { command.arg("--expected-profile").arg(profile); }
        let output = command.output()?;
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        Ok(serde_json::from_slice(&output.stdout)?)
    };
    for requested in [None, Some("input-auto")] {
        fs::write(&config, original.to_string())?;
        let diagnosis = check(requested)?;
        assert_eq!(diagnosis["configStatus"], "entry-invalid");
        let hint = diagnosis["nextActions"][0]["command"].as_str().unwrap();
        let quoted_dev = dev.to_string_lossy().replace('\'', "''");
        assert!(hint.starts_with(&format!("& '{quoted_dev}' install-client")));
        assert!(!hint.contains("cargo run") && !hint.contains("--manifest-path"));
        assert_eq!(hint.contains("--profile '"), requested.is_some());
        assert!(!hint.contains("synthetic-private-setting"));
        let output = Command::new("powershell.exe").creation_flags(0x08000000)
            .args(["-NoProfile", "-NonInteractive", "-Command", hint]).output()?;
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let result: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(result["changed"], true);
        assert!(!String::from_utf8_lossy(&output.stdout).contains("synthetic-private-setting"));
        let after: Value = serde_json::from_slice(&fs::read(&config)?)?;
        let mut expected = original.clone();
        expected["mcpServers"]["windows-control-mcp"]["command"] = json!(server);
        expected["mcpServers"]["windows-control-mcp"]["args"] = json!([]);
        if let Some(profile) = requested {
            expected["mcpServers"]["windows-control-mcp"]["env"]["WINDOWS_CONTROL_MCP_PROFILE"] = json!(profile);
        }
        assert_eq!(after, expected);
        let checked = check(requested)?;
        assert_eq!(checked["ok"], true, "{checked}");
        assert_eq!(checked["configStatus"], "configured");
    }
    fs::remove_dir_all(&root)?;
    assert!(!root.exists());
    Ok(())
}
