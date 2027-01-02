use std::time::{Duration, Instant};

use serde_json::{Value, json};
use wcm_dev::checks::{ClientConfigOptions, check_client_config};

use crate::mcp_client::McpStdioClient;
use crate::suites::{CoreSmokeOptions, SmokeReport, SmokeStep, initialized_server_info};

/// Select a standalone server using the static client check, then probe it independently.
/// Client environment, working directory and third-party launch behavior are not reproduced.
pub fn run_client_handshake_smoke(options: ClientConfigOptions) -> Result<SmokeReport, String> {
    run_client_handshake_with(options, run_handshake_smoke)
}

fn run_client_handshake_with(
    options: ClientConfigOptions,
    probe: impl FnOnce(CoreSmokeOptions) -> Result<SmokeReport, String>,
) -> Result<SmokeReport, String> {
    let started = Instant::now();
    // Require an explicit config for library callers too. A missing CLI flag must
    // not discover a user's real client configuration and start its entrypoint.
    if options.config_path.as_ref().is_none_or(|path| path.as_os_str().is_empty()) {
        return Err("client-handshake requires --config-path pointing to a client TOML or JSON file".into());
    }
    let checked = check_client_config(options);
    // The checker emits no arguments for its standalone EXE spec, and a fixed
    // cargo-run argument list for its source spec. Its runtime label is shared.
    let standalone = checked.args.is_empty();
    let eligible = checked.ok && standalone;
    let config_duration = started.elapsed().as_millis();
    let mut detail = json!({
        "configurationValid":checked.ok, "configStatus":checked.config_status,
        "configPath":checked.config_path, "runtime":checked.runtime,
        "entrypointMode":if standalone { "standalone" } else { "cargo" },
        "issueCodes":checked.issues.iter().map(|issue| issue.code.as_str()).collect::<Vec<_>>(),
        "stdioProbeAttempted":false, "stdioProbePassed":false,
        "realClientVerified":false, "clientEnvironmentApplied":false, "toolsCalled":0
    });
    if !eligible {
        detail["probeBlockedReason"] = json!(if checked.ok {
            "standalone_binary_required"
        } else { "client_configuration_invalid" });
    }
    let mut passed = false;
    let mut steps = Vec::new();
    if eligible {
        let probe_started = Instant::now();
        detail["stdioProbeAttempted"] = json!(true);
        // Use only the checker-selected absolute EXE. Never execute an arbitrary
        // config command, build via Cargo or copy the client's environment values.
        match probe(CoreSmokeOptions {
            root: Some(checked.project_root.into()), server_bin: Some(checked.command.clone().into()),
        }) {
            Ok(handshake) => {
                passed = handshake.ok;
                detail["stdioProbePassed"] = json!(handshake.ok);
                steps.extend(handshake.steps);
            }
            Err(error) => steps.push(SmokeStep {
                name: "client.stdio".into(), ok: false,
                duration_ms: probe_started.elapsed().as_millis(),
                detail: Some(json!({"error":error})),
            }),
        }
    }
    steps.insert(0, SmokeStep {
        name: "client.entrypoint".into(), ok: eligible,
        duration_ms: config_duration, detail: Some(detail),
    });
    Ok(SmokeReport {
        ok: passed, suite: "client-handshake".into(), server: checked.command,
        duration_ms: started.elapsed().as_millis(), step_count: steps.len(), steps,
    })
}

/// Check an already built server without issuing tools/call or inspecting the desktop.
pub fn run_handshake_smoke(options: CoreSmokeOptions) -> Result<SmokeReport, String> {
    if options
        .server_bin
        .as_ref()
        .is_none_or(|path| path.as_os_str().is_empty())
    {
        return Err("handshake requires --server-bin pointing to an already built server".into());
    }
    let started = Instant::now();
    let mut client = McpStdioClient::spawn_with_timeout(
        options.root.as_deref(),
        options.server_bin.as_deref(),
        &[
            ("WINDOWS_CONTROL_MCP_PROFILE", "manual"),
            ("WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO", "0"),
            ("WINDOWS_CONTROL_MCP_ENABLE_AUDIT", "0"),
        ],
        Duration::from_secs(5),
    )?;
    let server = client.server_desc.clone();
    let result = check_handshake(&mut client);
    let cleanup_started = Instant::now();
    let cleanup = client.finish_checked(result.is_err());
    let steps = match (result, cleanup) {
        (Ok(steps), Ok(cleanup)) => {
            validate_clean_shutdown(&cleanup)?;
            let mut steps = steps;
            steps.push(SmokeStep {
                name: "mcp.shutdown".into(),
                ok: true,
                duration_ms: cleanup_started.elapsed().as_millis(),
                detail: Some(cleanup),
            });
            steps
        }
        (Err(error), Ok(cleanup)) => return Err(format!("{error}; cleanup={cleanup}")),
        (Ok(_), Err(cleanup)) => return Err(cleanup),
        (Err(error), Err(cleanup)) => return Err(format!("{error}; {cleanup}")),
    };
    Ok(SmokeReport {
        ok: true,
        suite: "handshake".into(),
        server,
        duration_ms: started.elapsed().as_millis(),
        step_count: steps.len(),
        steps,
    })
}

fn validate_clean_shutdown(cleanup: &Value) -> Result<(), String> {
    if cleanup["serverExitCode"] != 0 || cleanup["serverTerminationAttempted"] != false {
        return Err(format!(
            "handshake replied but server did not exit normally; cleanup={cleanup}"
        ));
    }
    Ok(())
}

fn check_handshake(client: &mut McpStdioClient) -> Result<Vec<SmokeStep>, String> {
    let mut steps = Vec::new();
    let started = Instant::now();
    // initialize also sends notifications/initialized through the bounded transport.
    let response = client.initialize()?;
    let mut info = initialized_server_info(&response)?;
    info["protocolVersion"] = response["result"]["protocolVersion"].clone();
    steps.push(SmokeStep {
        name: "initialize".into(),
        ok: true,
        duration_ms: started.elapsed().as_millis(),
        detail: Some(info),
    });
    let started = Instant::now();
    let response = client.ping()?;
    if response.get("result").and_then(Value::as_object).is_none() {
        return Err("ping did not return a result object".into());
    }
    steps.push(SmokeStep {
        name: "ping".into(),
        ok: true,
        duration_ms: started.elapsed().as_millis(),
        detail: None,
    });
    let started = Instant::now();
    let response = client.tools_list()?;
    let count = tool_count(&response)?;
    steps.push(SmokeStep {
        name: "tools/list".into(),
        ok: true,
        duration_ms: started.elapsed().as_millis(),
        detail: Some(json!({"toolCount":count,"toolsCalled":0})),
    });
    Ok(steps)
}

fn tool_count(response: &Value) -> Result<usize, String> {
    let tools = response
        .pointer("/result/tools")
        .and_then(Value::as_array)
        .filter(|tools| !tools.is_empty())
        .ok_or("tools/list did not return a nonempty tools array")?;
    for tool in tools {
        if tool["name"]
            .as_str()
            .is_none_or(|name| name.trim().is_empty())
            || !tool["inputSchema"].is_object()
        {
            return Err("tools/list returned invalid tool metadata".into());
        }
    }
    Ok(tools.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_handshake_requires_an_explicit_config_before_any_probe() {
        let error = run_client_handshake_with(ClientConfigOptions::default(), |_| {
            panic!("missing config must not start a probe")
        }).unwrap_err();
        assert!(error.contains("--config-path"));
    }

    #[test]
    fn client_handshake_selects_only_statically_valid_standalone_entries() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("wcm-client-handshake-{}", wcm_core::trace_id()));
        fs::create_dir(&root).unwrap();
        let binary = root.join("server ' $ fixture.exe");
        let config = root.join("client.json");
        fs::write(&binary, b"nonempty synthetic binary").unwrap();
        let options = || ClientConfigOptions {
            root: Some(root.clone()), config_path: Some(config.clone()),
            entrypoint_path: Some(binary.clone()), ..Default::default()
        };
        for entry in [json!({"command":"other.exe","args":[]}),
            json!({"command":binary,"args":[],"env":{"CUSTOM":42}}),
            json!({"command":binary,"args":[],"env":{"WINDOWS_CONTROL_MCP_PROFILE":"invalid"}})] {
            fs::write(&config, json!({"mcpServers":{"windows-control-mcp":entry}}).to_string()).unwrap();
            let result = run_client_handshake_with(options(), |_| panic!("invalid entry must not be executed")).unwrap();
            assert!(!result.ok);
            let detail = result.steps[0].detail.as_ref().unwrap();
            assert_eq!(detail["configurationValid"], false);
            assert_eq!(detail["stdioProbeAttempted"], false);
            assert_eq!(detail["probeBlockedReason"], "client_configuration_invalid");
        }
        fs::write(&config, json!({"mcpServers":{"windows-control-mcp":{
            "command":binary,"args":["--stdio"],"env":{"CUSTOM":"private-config-value"}
        }}}).to_string()).unwrap();
        let result = run_client_handshake_with(options(), |selected| {
            assert_eq!(selected.server_bin, Some(binary.clone()));
            assert_eq!(selected.root, Some(root.clone()));
            Err("controlled spawn failure".into())
        }).unwrap();
        assert!(!result.ok);
        let detail = result.steps[0].detail.as_ref().unwrap();
        assert_eq!(detail["configurationValid"], true);
        assert_eq!(detail["stdioProbeAttempted"], true);
        assert_eq!(detail["stdioProbePassed"], false);
        assert_eq!(detail["realClientVerified"], false);
        assert_eq!(result.steps[1].detail.as_ref().unwrap()["error"], "controlled spawn failure");
        assert!(!serde_json::to_string(&result).unwrap().contains("private-config-value"));
        fs::remove_file(config).unwrap();
        fs::remove_file(binary).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn client_handshake_never_builds_a_cargo_entry() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("wcm-client-cargo-{}", wcm_core::trace_id()));
        let entry = root.join("native/rust/crates/wcm-mcp/src/main.rs");
        fs::create_dir_all(entry.parent().unwrap()).unwrap();
        fs::write(&entry, "fn main() { serve(); }").unwrap();
        fs::write(root.join("native/rust/Cargo.toml"), "[workspace]").unwrap();
        let paths = wcm_dev::client_entry::resolve_paths(Some(&root), None).unwrap();
        let spec = wcm_dev::client_entry::command_spec(&paths);
        let config = root.join("client.json");
        fs::write(&config, json!({"mcpServers":{"windows-control-mcp":{
            "command":spec.command,"args":spec.args
        }}}).to_string()).unwrap();
        let result = run_client_handshake_with(ClientConfigOptions {
            root: Some(root.clone()), config_path: Some(config.clone()), ..Default::default()
        }, |_| panic!("Cargo entries must not build or execute")).unwrap();
        assert!(!result.ok);
        let detail = result.steps[0].detail.as_ref().unwrap();
        assert_eq!(detail["entrypointMode"], "cargo");
        assert_eq!(detail["stdioProbeAttempted"], false);
        if detail["configurationValid"] == true {
            assert_eq!(detail["probeBlockedReason"], "standalone_binary_required");
        }
        fs::remove_file(config).unwrap();
        fs::remove_file(entry).unwrap();
        fs::remove_file(root.join("native/rust/Cargo.toml")).unwrap();
        for suffix in ["native/rust/crates/wcm-mcp/src", "native/rust/crates/wcm-mcp", "native/rust/crates", "native/rust", "native", ""] {
            fs::remove_dir(root.join(suffix)).unwrap();
        }
    }

    #[test]
    fn handshake_requires_normal_zero_exit_even_when_cleanup_completed() {
        assert!(
            validate_clean_shutdown(
                &json!({"serverExitCode":0,"serverTerminationAttempted":false})
            )
            .is_ok()
        );
        for cleanup in [
            json!({"cleanupCompleted":true,"serverExitCode":1,"serverTerminationAttempted":false}),
            json!({"cleanupCompleted":true,"serverExitCode":0,"serverTerminationAttempted":true}),
            json!({"cleanupCompleted":true,"serverExitCode":null,"serverTerminationAttempted":false}),
            json!({"cleanupCompleted":true}),
        ] {
            assert!(validate_clean_shutdown(&cleanup).is_err());
        }
    }

    #[test]
    fn handshake_requires_an_explicit_binary_before_any_startup() {
        for server_bin in [None, Some(std::path::PathBuf::new())] {
            let error = run_handshake_smoke(CoreSmokeOptions {
                server_bin,
                root: None,
            })
            .unwrap_err();
            assert!(error.contains("--server-bin"));
        }
    }

    #[test]
    fn handshake_reports_only_tool_count_and_rejects_incomplete_metadata() {
        let tools = json!({"result":{"tools":[{"name":"health","inputSchema":{"type":"object"}}]}});
        assert_eq!(tool_count(&tools).unwrap(), 1);
        for response in [
            json!({"error":{"code":-32601,"message":"unavailable"}}),
            json!({"result":{"tools":[]}}),
            json!({"result":{"tools":{}}}),
            json!({"result":{"tools":[{"name":" ","inputSchema":{}}]}}),
            json!({"result":{"tools":[{"name":"health","inputSchema":null}]}}),
        ] {
            assert!(tool_count(&response).is_err());
        }
    }
}
