#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod schema_validation;
pub mod server;

pub use server::{Server, to_mcp_tool, tool_result_output_schema};

pub fn server_version() -> &'static str {
    wcm_core::SERVER_VERSION
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use serde_json::{Value, json};
    use wcm_core::{Runtime, RuntimeEnv};

    use super::*;

    #[test]
    fn mcp_reports_core_version() {
        assert_eq!(server_version(), wcm_core::SERVER_VERSION);
    }

    #[test]
    fn mcp_default_annotations_preserve_risk_for_explicit_background_wake() {
        let definitions = wcm_core::list_mcp_tool_definitions(&RuntimeEnv::new());
        let tools: Vec<Value> = definitions.iter().map(to_mcp_tool).collect();
        assert_eq!(tools.len(), 19);
        for (name, risk, read_only, destructive) in [
            ("health", "read", true, false),
            ("capabilities.list", "read", true, false),
            ("provider.health", "read", true, false),
            ("observe.start", "observe", true, false),
            ("observe.snapshot", "observe", true, false),
            ("observe.events", "observe", true, false),
            ("observe.stop", "observe", true, false),
            ("observe.waitFor", "observe", false, false),
            ("automation.step", "low-impact", false, true),
            ("target.resolve", "observe", false, false),
            ("target.preview", "observe", true, false),
            ("action.click", "low-impact", false, true),
            ("action.scroll", "low-impact", false, true),
            ("action.interact", "low-impact", false, true),
            ("screenshot.capture", "observe", false, false),
            ("window.list", "read", true, false),
            ("window.active", "read", true, false),
            ("window.isolation", "low-impact", false, true),
            ("clipboard.get", "read", true, false),
        ] {
            let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
            assert_eq!(
                tool["_meta"]["windows-control-mcp/risk"],
                json!(risk),
                "{name}",
            );
            assert_eq!(
                tool["annotations"]["readOnlyHint"],
                json!(read_only),
                "{name}",
            );
            assert_eq!(
                tool["annotations"]["idempotentHint"],
                json!(read_only),
                "{name}",
            );
            assert_eq!(
                tool["annotations"]["destructiveHint"],
                json!(destructive),
                "{name}",
            );
        }
    }

    #[test]
    fn stdio_initialize_ping_tools_list_and_call() {
        let mut env = RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_PROFILE".to_string(),
            "desktop-auto".to_string(),
        );
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);

        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/list\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"health\",\"arguments\":{\"evidenceLevel\":\"standard\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"observe.snapshot\",\"arguments\":{\"unknownProp\":1}}}\n"
        );
        let mut output = Vec::new();
        server.serve(Cursor::new(input), &mut output).unwrap();

        let lines: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 5);

        // initialize
        assert_eq!(
            lines[0]["result"]["serverInfo"]["name"],
            json!("windows-control-mcp-native-rust")
        );
        assert_eq!(
            lines[0]["result"]["serverInfo"]["version"],
            json!(wcm_core::SERVER_VERSION)
        );

        // tools/list uses injected RuntimeEnv (desktop-auto => 25 tools)
        let tools = lines[2]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 25);
        assert!(tools[0].get("outputSchema").is_some());
        assert!(tools[0].get("annotations").is_some());
        let isolation = tools.iter().find(|tool| tool["name"] == "window.isolation").unwrap();
        assert_eq!(isolation["annotations"]["readOnlyHint"], json!(false));
        assert_eq!(isolation["annotations"]["idempotentHint"], json!(false));
        assert_eq!(isolation["_meta"]["windows-control-mcp/risk"], json!("low-impact"));
        assert_eq!(isolation["_meta"]["windows-control-mcp/capability"], json!("window.isolation"));
        let observe_start = tools.iter().find(|tool| tool["name"] == "observe.start").unwrap();
        assert_eq!(
            observe_start["inputSchema"]["properties"]["includeUiaEvents"]["default"],
            json!(false)
        );
        assert_eq!(
            observe_start["inputSchema"]["properties"]["windowHandleHash"]["type"],
            json!("string")
        );
        let wait = tools.iter().find(|tool| tool["name"] == "observe.waitFor").unwrap();
        assert_eq!(wait["inputSchema"]["properties"]["sessionId"]["type"], json!("string"));
        assert_eq!(wait["inputSchema"]["properties"]["eventFallbackMs"]["default"], json!(2000));
        let wait_error_codes = wait["outputSchema"]["properties"]["error"]["properties"]["code"]["enum"]
            .as_array().unwrap();
        for code in ["observation_cancelled", "timeout"] {
            assert!(wait_error_codes.contains(&json!(code)), "native wait outcome must fit the advertised schema");
        }

        // tools/call health
        assert_eq!(lines[3]["result"]["isError"], json!(false));
        assert_eq!(
            lines[3]["result"]["structuredContent"]["data"]["nativeRuntime"],
            json!("rust")
        );

        // tools/call schema validation failure
        assert_eq!(lines[4]["result"]["isError"], json!(true));
        assert_eq!(
            lines[4]["result"]["structuredContent"]["error"]["code"],
            json!("validation_failed")
        );
    }

    #[test]
    fn stdio_owned_desktop_tool_has_exec_metadata_and_explicit_lifecycle_contract() {
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION".to_string(), "1".to_string());
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"isolation.session\",\"arguments\":{\"action\":\"inspect\",\"evidenceLevel\":\"standard\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"isolation.session\",\"arguments\":{\"action\":\"launch\",\"sessionId\":\"missing\",\"executable\":\"missing.exe\",\"arguments\":[1]}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"isolation.session\",\"arguments\":{\"action\":\"launch\",\"sessionId\":\"missing\",\"executable\":\"missing.exe\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"isolation.session\",\"arguments\":{\"action\":\"startWorker\",\"sessionId\":\"missing\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"tools/call\",\"params\":{\"name\":\"isolation.session\",\"arguments\":{\"action\":\"interact\",\"sessionId\":\"missing\",\"executionMode\":\"intrusive\"}}}\n",
        );
        let mut output = Vec::new();
        server.serve(Cursor::new(input), &mut output).unwrap();
        let responses: Vec<Value> = String::from_utf8(output).unwrap().lines()
            .map(|line| serde_json::from_str(line).unwrap()).collect();
        let tools = responses[0]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 20);
        let tool = tools.iter().find(|tool| tool["name"] == "isolation.session").unwrap();
        assert_eq!(tool["_meta"]["windows-control-mcp/risk"], json!("exec"));
        assert_eq!(tool["annotations"]["readOnlyHint"], json!(false));
        assert_eq!(tool["annotations"]["idempotentHint"], json!(false));
        assert_eq!(tool["inputSchema"]["properties"]["memoryLimitMiB"]["default"], json!(512));
        assert_eq!(tool["inputSchema"]["properties"]["arguments"]["maxItems"], json!(64));
        assert_eq!(tool["inputSchema"]["properties"]["selectors"]["additionalProperties"], json!(false));
        assert_eq!(
            tool["inputSchema"]["properties"]["minimizedStrategy"]["enum"],
            json!(["report_only", "background_wake"]),
        );
        assert_eq!(
            tool["inputSchema"]["properties"]["minimizedStrategy"]["default"],
            json!("report_only"),
        );
        assert!(tool["inputSchema"]["properties"]["action"]["enum"].as_array().unwrap().contains(&json!("capture")));
        let inspected = &responses[1]["result"]["structuredContent"];
        if cfg!(windows) {
            assert_eq!(responses[1]["result"]["isError"], json!(false));
            assert_eq!(inspected["data"]["managerStarted"], json!(false));
            assert_eq!(inspected["evidence"]["route"], json!("win32-owned-desktop"));
            assert_eq!(inspected["evidence"]["verified"], json!(false));
            assert_eq!(inspected["evidence"]["securityBoundary"], json!(false));
            assert_eq!(inspected["evidence"]["isolatedCaptureImplemented"], json!(true));
            assert_eq!(inspected["evidence"]["workerReady"], json!(false));
        } else {
            assert_eq!(inspected["error"]["code"], json!("provider_unavailable"));
        }
        assert_eq!(responses[2]["result"]["structuredContent"]["error"]["code"], json!("validation_failed"));
        let blocked = &responses[3]["result"]["structuredContent"];
        assert_eq!(blocked["error"]["code"], json!("intrusive_ack_required"));
        assert_eq!(blocked["evidence"]["dispatched"], json!(false));
        assert_eq!(blocked["evidence"]["requestSubmitted"], json!(false));
        let worker_blocked = &responses[4]["result"]["structuredContent"];
        assert_eq!(worker_blocked["error"]["code"], json!("intrusive_ack_required"));
        assert_eq!(worker_blocked["evidence"]["action"], json!("startWorker"));
        assert_eq!(worker_blocked["evidence"]["requestSubmitted"], json!(false));
        assert_eq!(responses[5]["result"]["structuredContent"]["error"]["code"], json!("validation_failed"));
    }

    #[test]
    fn stdio_native_observation_validates_opt_in_and_target_before_registration() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"observe.start\",\"arguments\":{\"includeUiaEvents\":true,\"includeWindowSummary\":false,\"evidenceLevel\":\"standard\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"observe.start\",\"arguments\":{\"includeUiaEvents\":\"true\",\"windowHandleHash\":\"not-a-target\"}}}\n"
        );
        let mut output = Vec::new();
        server.serve(Cursor::new(input), &mut output).unwrap();
        let responses: Vec<Value> = String::from_utf8(output).unwrap().lines()
            .map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(responses.len(), 2);
        for response in responses {
            assert_eq!(response["result"]["isError"], json!(true));
            assert_eq!(
                response["result"]["structuredContent"]["error"]["code"],
                json!("validation_failed")
            );
        }
    }

    #[test]
    fn stdio_isolation_failure_preserves_before_dispatch_and_unknown_desktop_evidence() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        let input = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"window.isolation\",\"arguments\":{\"action\":\"move_to_desktop\",\"windowHandleHash\":\"nonexistent-isolation-target\",\"desktopId\":\"12345678-9abc-def0-1234-56789abcdef0\"}}}\n";
        let mut output = Vec::new();
        server.serve(Cursor::new(input), &mut output).unwrap();
        let response: Value = serde_json::from_slice(&output).unwrap();
        let result = &response["result"]["structuredContent"];
        assert_eq!(response["result"]["isError"], json!(true));
        if cfg!(windows) {
            assert_eq!(result["error"]["code"], json!("target_not_found"));
            assert_eq!(result["evidence"]["route"], json!("windows-virtual-desktop"));
            assert_eq!(result["evidence"]["dispatched"], json!(false));
            assert_eq!(result["evidence"]["expectedDesktopObserved"], Value::Null);
            assert_eq!(result["evidence"]["desktopChanged"], Value::Null);
            assert_eq!(result["evidence"]["verified"], json!(false));
            assert_eq!(result["evidence"]["minimizedWakeAttempted"], json!(false));
            assert!(result["evidence"].get("foregroundPreserved").is_some());
            assert!(result["evidence"].get("cursorPreserved").is_some());
        } else {
            assert_eq!(result["error"]["code"], json!("provider_unavailable"));
        }
    }

    #[test]
    fn stdio_native_wait_validates_selector_types_and_recheck_bounds() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"observe.waitFor\",\"arguments\":{\"condition\":\"uia_present\",\"sessionId\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"observe.waitFor\",\"arguments\":{\"condition\":\"frame_changed\",\"sessionId\":\"missing\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"observe.waitFor\",\"arguments\":{\"condition\":\"uia_present\",\"sessionId\":\"missing\",\"eventFallbackMs\":10001}}}\n"
        );
        let mut output = Vec::new();
        server.serve(Cursor::new(input), &mut output).unwrap();
        let responses: Vec<Value> = String::from_utf8(output).unwrap().lines()
            .map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(responses.len(), 3);
        for response in responses {
            assert_eq!(response["result"]["isError"], json!(true));
            assert_eq!(response["result"]["structuredContent"]["error"]["code"], json!("validation_failed"));
        }
    }

    #[test]
    fn stdio_handles_notifications_invalid_json_oversized_lines_and_non_object_args() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime).with_max_line_bytes(160);

        let oversized = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"ping\",\"params\":{{\"pad\":\"{}\"}}}}\n",
            "x".repeat(300)
        );
        let input = format!(
            "{}{}{}{}{}{}",
            // Notification (no id) -> no response
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            // Malformed JSON -> -32700 Parse error
            "{not-valid-json\n",
            // Oversized line -> -32600 Invalid Request, must drain and recover!
            oversized,
            // Unknown method -> -32601 Method not found
            "{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"unknown/op\"}\n",
            // Non-object arguments -> validation_failed
            "{\"jsonrpc\":\"2.0\",\"id\":11,\"method\":\"tools/call\",\"params\":{\"name\":\"health\",\"arguments\":\"bad\"}}\n",
            // Recovery ping -> ok
            "{\"jsonrpc\":\"2.0\",\"id\":12,\"method\":\"ping\"}\n",
        );

        let mut output = Vec::new();
        server.serve(Cursor::new(input), &mut output).unwrap();
        let lines: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();

        assert_eq!(lines.len(), 5);
        assert_eq!(lines[0]["error"]["code"], json!(-32700));
        assert_eq!(lines[1]["error"]["code"], json!(-32600));
        assert_eq!(lines[2]["id"], json!(10));
        assert_eq!(lines[2]["error"]["code"], json!(-32601));
        assert_eq!(lines[3]["id"], json!(11));
        assert_eq!(lines[3]["result"]["isError"], json!(true));
        assert_eq!(
            lines[3]["result"]["structuredContent"]["error"]["code"],
            json!("validation_failed")
        );
        assert_eq!(lines[4]["id"], json!(12));
        assert_eq!(lines[4]["result"], json!({}));
    }
}
