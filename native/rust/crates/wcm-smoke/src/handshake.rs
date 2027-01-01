use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::mcp_client::McpStdioClient;
use crate::suites::{CoreSmokeOptions, SmokeReport, SmokeStep, initialized_server_info};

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
