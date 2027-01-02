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
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use serde_json::{Value, json};
    use wcm_core::{Runtime, RuntimeEnv};

    use super::*;

    const INTERACT_INTEGER_BOUNDS: [(&str, i64, i64); 10] = [
        ("x", -2147483648, 2147483647),
        ("y", -2147483648, 2147483647),
        ("toX", -2147483648, 2147483647),
        ("toY", -2147483648, 2147483647),
        ("deltaX", -2147483648, 2147483647),
        ("deltaY", -2147483648, 2147483647),
        ("durationMs", 0, 10000),
        ("steps", 1, 200),
        ("timeoutMs", 50, 5000),
        ("verifyDelayMs", 20, 1000),
    ];

    #[test]
    fn mcp_reports_core_version() {
        assert_eq!(server_version(), wcm_core::SERVER_VERSION);
    }

    #[test]
    fn image_min_score_schema_rejects_malformed_and_out_of_range_values() {
        let query = json!({"futureQueryField": true});
        for (name, arguments, query_path, error_path) in [
            ("target.resolve", json!({"kind": "image", "query": query}), "/query", "$.query.minScore"),
            ("observe.waitFor", json!({"condition": "image_absent", "query": query}), "/query", "$.query.minScore"),
            ("automation.step", json!({"resolve": {"kind": "image", "query": query}}),
                "/resolve/query", "$.resolve.query.minScore"),
        ] {
            let tool = wcm_core::tool_by_name(name).unwrap();
            assert!(schema_validation::validate_mcp_tool_arguments(&tool, &arguments).is_none());
            for score in [json!(0.1), json!(0.9), json!(1), json!(1.0)] {
                let mut valid = arguments.clone();
                valid.pointer_mut(query_path).unwrap().as_object_mut().unwrap()
                    .insert("minScore".to_string(), score);
                assert!(schema_validation::validate_mcp_tool_arguments(&tool, &valid).is_none());
            }
            for (score, reason) in [
                (Value::Null, "type"), (json!(true), "type"), (json!("0.9"), "type"),
                (json!([]), "type"), (json!({}), "type"), (json!(-1), "minimum"),
                (json!(0), "minimum"), (json!(0.099), "minimum"),
                (json!(1.001), "maximum"), (json!(u64::MAX), "maximum"),
            ] {
                let mut invalid = arguments.clone();
                invalid.pointer_mut(query_path).unwrap().as_object_mut().unwrap()
                    .insert("minScore".to_string(), score);
                let issue = schema_validation::validate_mcp_tool_arguments(&tool, &invalid).unwrap();
                assert_eq!(issue.path, error_path, "{name}");
                assert_eq!(issue.reason, reason, "{name}");
            }
        }
    }

    #[test]
    fn image_min_score_stdio_schema_rejection_retains_non_execution_evidence() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        let query = json!({
            "windowHandleHash": "not-a-window", "minimizedStrategy": "background_wake",
            "templateBase64": "!", "minScore": "0.9",
        });
        for (name, mut arguments, error_path) in [
            ("target.resolve", json!({"kind": "image", "query": query}), "$.query.minScore"),
            ("observe.waitFor", json!({"condition": "image_absent", "query": query}), "$.query.minScore"),
            ("automation.step", json!({"resolve": {"kind": "image", "query": query}}), "$.resolve.query.minScore"),
        ] {
            arguments["evidenceLevel"] = json!("debug");
            let request = json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": name, "arguments": arguments},
            });
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let reply: Value = serde_json::from_slice(&output).unwrap();
            let failure = &reply["result"]["structuredContent"];
            assert_eq!(reply["result"]["isError"], json!(true));
            assert_eq!(failure["ok"], json!(false));
            assert_eq!(failure["error"]["code"], json!("validation_failed"));
            let evidence = &failure["evidence"];
            assert_eq!(evidence["inputPath"], json!(error_path), "{name}");
            assert_eq!(evidence["validationReason"], json!("type"));
            assert_eq!(evidence["route"], json!("none"));
            assert_eq!(evidence["captureRoute"], json!("none"));
            assert_eq!(evidence["observationStatus"], json!("unavailable"));
            for key in [
                "templatePngReadAttempted", "templatePngDecodeAttempted", "templatePngValidationAttempted",
                "captureAttempted", "captureProduced", "captureReliable",
                "minimizedWakeAttempted", "minimizedWakeApplied", "dispatched",
                "observationCompleted", "intrusiveFallbackRequired", "verified",
            ] {
                assert_eq!(evidence[key], json!(false), "{name}/{key}");
            }
            assert!(evidence.get("templatePngStage").is_none());
            assert!(evidence.get("foregroundPreserved").is_none_or(Value::is_null));
            assert!(evidence.get("cursorPreserved").is_none_or(Value::is_null));
            if name == "observe.waitFor" {
                assert_eq!(evidence["matched"], json!(false));
                assert_eq!(evidence["conditionVerified"], json!(false));
            }
            assert!(failure.get("data").is_none());
        }
    }

    #[test]
    fn mcp_default_annotations_cover_background_wake_and_session_mutations() {
        let definitions = wcm_core::list_mcp_tool_definitions(&RuntimeEnv::new());
        let tools: Vec<Value> = definitions.iter().map(to_mcp_tool).collect();
        assert_eq!(tools.len(), 24);
        for (name, risk, read_only, destructive) in [
            ("health", "read", true, false),
            ("capabilities.list", "read", true, false),
            ("target.read", "read", true, false),
            ("provider.health", "read", true, false),
            ("observe.list", "read", true, false),
            ("observe.start", "observe", false, true),
            ("observe.snapshot", "observe", false, true),
            ("observe.events", "observe", false, true),
            ("observe.stop", "observe", false, true),
            ("observe.waitFor", "observe", false, false),
            ("automation.step", "low-impact", false, true),
            ("target.list", "read", true, false),
            ("target.resolve", "observe", false, false),
            ("target.preview", "observe", true, false),
            ("action.click", "low-impact", false, true),
            ("action.scroll", "low-impact", false, true),
            ("action.interact", "low-impact", false, true),
            ("screenshot.capture", "observe", false, false),
            ("ocr.read", "read", true, false),
            ("window.list", "read", true, false),
            ("window.active", "read", true, false),
            ("window.setBounds", "low-impact", false, true),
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
    fn mcp_catalog_preserves_partial_clipboard_write_warning() {
        let mut env = RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_ENABLE_CLIPBOARD_WRITE".into(),
            "1".into(),
        );
        let tool = wcm_core::list_mcp_tool_definitions(&env)
            .into_iter()
            .find(|tool| tool.name == "clipboard.set")
            .unwrap();
        let mcp_tool = to_mcp_tool(&tool);

        assert!(
            mcp_tool["description"]
                .as_str()
                .unwrap()
                .contains("clipboardEmptied=true")
        );
        assert!(
            mcp_tool["description"]
                .as_str()
                .unwrap()
                .contains("non-recoverable")
        );
    }

    #[test]
    fn initialize_negotiates_only_supported_protocol_versions() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        for (params, expected) in [
            (json!({"protocolVersion":"2025-03-26"}), "2025-03-26"),
            (json!({"protocolVersion":"2025-06-18"}), "2025-06-18"),
            (json!({"protocolVersion":"2099-01-01"}), "2025-06-18"),
            (json!({"protocolVersion":" "}), "2025-06-18"),
            (json!({}), "2025-06-18"),
        ] {
            let response = server.handle(json!(1), "initialize", &params);
            assert_eq!(response["result"]["protocolVersion"], expected, "{params}");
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
            "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"observe.snapshot\",\"arguments\":{\"unknownProp\":1}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"tools/call\",\"params\":{\"name\":\"target.resolve\",\"arguments\":{\"kind\":\"point\",\"sessionId\":\"   \",\"bounds\":{\"left\":0,\"top\":0,\"width\":1,\"height\":1}}}}\n"
        );
        let mut output = Vec::new();
        server.serve(Cursor::new(input), &mut output).unwrap();

        let lines: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 6);

        // initialize
        assert_eq!(
            lines[0]["result"]["serverInfo"]["name"],
            json!("windows-control-mcp-native-rust")
        );
        assert_eq!(
            lines[0]["result"]["serverInfo"]["version"],
            json!(wcm_core::SERVER_VERSION)
        );

        // tools/list uses injected RuntimeEnv (desktop-auto => 31 tools)
        let tools = lines[2]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 31);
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
        let target_resolve = tools.iter().find(|tool| tool["name"] == "target.resolve").unwrap();
        assert_eq!(target_resolve["inputSchema"]["properties"]["sessionId"]["minLength"], json!(1));
        assert!(target_resolve["inputSchema"]["properties"]["sessionId"]["description"]
            .as_str().unwrap().contains("non-DOM resolution scope"));
        let automation = tools.iter().find(|tool| tool["name"] == "automation.step").unwrap();
        assert_eq!(
            automation["inputSchema"]["properties"]["resolve"]["properties"]["sessionId"]["minLength"],
            json!(1),
        );
        assert!(automation["inputSchema"]["properties"]["resolve"]["properties"]["sessionId"]["description"]
            .as_str().unwrap().contains("non-DOM resolution scope"));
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
        assert_eq!(lines[5]["result"]["isError"], json!(true));
        assert_eq!(
            lines[5]["result"]["structuredContent"]["error"]["code"],
            json!("validation_failed")
        );
        assert_eq!(
            lines[5]["result"]["structuredContent"]["evidence"]["inputPath"],
            json!("$.sessionId")
        );
        assert_eq!(
            lines[5]["result"]["structuredContent"]["evidence"]["route"],
            json!("none")
        );
        assert_eq!(
            lines[5]["result"]["structuredContent"]["evidence"]["targetStored"],
            json!(false)
        );

        for response in &lines[3..=5] {
            let result = &response["result"];
            let content = result["content"].as_array().unwrap();
            assert_eq!(content.len(), 1);
            assert_eq!(content[0]["type"], "text");
            assert_eq!(
                content[0]["text"],
                serde_json::to_string_pretty(&result["structuredContent"]).unwrap()
            );
        }
    }

    #[test]
    fn tool_calls_accept_missing_or_null_arguments_and_preserve_runtime_errors() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        for params in [
            json!({"name": "health"}),
            json!({"name": "health", "arguments": null}),
        ] {
            let response = server.handle(json!("health-id"), "tools/call", &params);
            assert_eq!(response["id"], "health-id");
            assert_eq!(response["result"]["isError"], false);
            assert_eq!(response["result"]["structuredContent"]["ok"], true);
        }
        let params = json!({"name": "observe.stop", "arguments": {
            "sessionId": "  ", "evidenceLevel": "standard", "maxOutputTokens": 1,
        }});
        let response = server.handle(json!(7), "tools/call", &params);
        let result = &response["result"];
        let failure = &result["structuredContent"];
        assert_eq!(result["isError"], true);
        assert_eq!(failure["error"]["code"], "validation_failed");
        assert_eq!(
            failure["error"]["message"],
            "observe.stop requires a non-empty string sessionId."
        );
        assert_eq!(failure["evidence"]["inputPath"], "$.sessionId");
        assert_eq!(failure["evidence"]["releasedBuffers"], false);
        assert_eq!(failure["outputBudget"]["status"], "over-budget");
        assert_eq!(
            result["content"][0]["text"],
            serde_json::to_string_pretty(failure).unwrap()
        );
    }

    #[test]
    fn capabilities_summary_lists_optional_gates_only_on_request_and_matches_tools_list() {
        for (profile, explicit, workflow, audit) in [
            ("manual", false, false, false),
            ("dev-auto", false, true, false),
            ("manual", true, true, true),
        ] {
            let mut env = RuntimeEnv::new();
            env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), profile.into());
            if explicit {
                env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
                env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".into(), "1".into());
            }
            let runtime = Runtime::new(env);
            let server = Server::new(&runtime);
            let list = |args: Value| {
                let params = json!({"name":"capabilities.list", "arguments":args});
                let response = server.handle(json!(1), "tools/call", &params);
                let reply = &response["result"];
                assert_eq!(reply["isError"], false);
                let text: Value = serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
                assert_eq!(text, reply["structuredContent"]);
                text
            };
            assert!(list(json!({}))["summary"].get("optionalTools").is_none());
            let summary = list(json!({"includeHidden":true}));
            assert!(summary.get("data").is_none());
            let optional = &summary["summary"]["optionalTools"];
            assert_eq!(optional["workflow.run"], json!({
                "enabled":workflow, "enableEnv":"WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW"
            }));
            assert_eq!(optional["audit.query"]["enabled"], audit);
            assert_eq!(optional["isolation.session"]["enabled"], false);
            assert!(optional.get("health").is_none());
            let standard = list(json!({"includeHidden":true, "evidenceLevel":"standard"}));
            assert_eq!(&standard["data"]["optionalTools"], optional);
            assert!(standard["data"]["capabilities"].is_array());
            let published = server.handle(json!(2), "tools/list", &json!({}));
            let tools = published["result"]["tools"].as_array().unwrap();
            for (name, gate) in optional.as_object().unwrap() {
                assert_eq!(gate["enabled"], tools.iter().any(|tool| tool["name"] == name.as_str()), "{name}");
                assert!(gate["enableEnv"].as_str().unwrap().starts_with("WINDOWS_CONTROL_MCP_ENABLE_"));
            }
        }
    }

    #[test]
    fn tool_calls_use_the_current_runtime_visibility_before_schema_validation() {
        let mut profile = RuntimeEnv::new();
        profile.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        let automatic = Runtime::new(profile.clone());
        profile.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".into(), "1".into());
        let explicit = Runtime::new(profile);
        let manual = Runtime::new(RuntimeEnv::new());

        for (runtime, focus_visible, audit_visible) in [
            (&automatic, true, false),
            (&explicit, true, true),
            (&manual, false, false),
            (&automatic, true, false),
        ] {
            let server = Server::new(runtime);
            let health = runtime.run_tool("health", &json!({}));
            let visible = health["data"]["visibleTools"].as_array().unwrap();
            for (name, enabled) in [("window.focus", focus_visible), ("audit.query", audit_visible)] {
                assert_eq!(visible.contains(&json!(name)), enabled, "{name}");
                let params = json!({"name": name, "arguments": {"unexpected": true, "evidenceLevel": "standard"}});
                let reply = server.handle(json!(1), "tools/call", &params);
                let result = &reply["result"]["structuredContent"];
                if enabled {
                    assert_eq!(result["error"]["code"], "validation_failed", "{name}");
                    assert_eq!(result["evidence"]["requestedTool"], name);
                } else {
                    assert_eq!(result["error"]["code"], "capability_disabled", "{name}");
                }
            }
        }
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
        assert_eq!(tools.len(), 25);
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
    fn window_list_schema_preserves_integer_limit_bounds() {
        let tool = wcm_core::tool_by_name("window.list").unwrap();
        let property = &tool.input_schema["properties"]["limit"];
        assert_eq!(property["type"], json!("integer"));
        assert_eq!(property["minimum"], json!(1));
        assert_eq!(property["maximum"], json!(200));
        assert_eq!(property["default"], json!(50));
        for value in [json!(1), json!(1.0), json!(17.0), json!(200), json!(200.0)] {
            assert!(schema_validation::validate_mcp_tool_arguments(
                &tool, &json!({"limit": value}),
            ).is_none(), "{value}");
        }
        for (value, reason) in [
            (Value::Null, "type"), (json!(true), "type"), (json!("1"), "type"),
            (json!(1.5), "type"), (json!(0), "minimum"), (json!(201), "maximum"),
        ] {
            let issue = schema_validation::validate_mcp_tool_arguments(
                &tool, &json!({"limit": value}),
            ).unwrap();
            assert_eq!(issue.path, "$.limit");
            assert_eq!(issue.reason, reason, "{value}");
        }
    }

    #[test]
    fn window_list_offset_schema_accepts_zero_and_rejects_invalid_pages() {
        let tool = wcm_core::tool_by_name("window.list").unwrap();
        assert_eq!(tool.input_schema["properties"]["offset"]["default"], 0);
        for offset in [json!(0), json!(1.0), json!(u32::MAX)] {
            assert!(schema_validation::validate_mcp_tool_arguments(
                &tool, &json!({"offset":offset, "limit":10, "processId":42}),
            ).is_none());
        }
        for offset in [json!(-1), json!(1.5), json!(4294967296u64), json!("0"), Value::Null] {
            let issue = schema_validation::validate_mcp_tool_arguments(&tool, &json!({"offset":offset})).unwrap();
            assert_eq!(issue.path, "$.offset");
        }
    }

    #[test]
    fn window_list_accepts_process_ids_and_rejects_invalid_filters_before_enumeration() {
        let tool = wcm_core::tool_by_name("window.list").unwrap();
        for id in [json!(1), json!(42.0), json!(u32::MAX)] {
            let args = json!({"processId": id, "titleContains": "Report", "limit": 1});
            assert!(schema_validation::validate_mcp_tool_arguments(&tool, &args).is_none(), "{args}");
        }
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        for (id, reason) in [
            (json!(0), "minimum"), (json!(4294967296_u64), "maximum"),
            (json!(1.5), "type"), (json!("42"), "type"), (Value::Null, "type"),
        ] {
            let params = json!({"name": "window.list", "arguments": {"processId": id}});
            let response = server.handle(json!(1), "tools/call", &params);
            let failure = &response["result"]["structuredContent"];
            assert_eq!(failure["error"]["code"], "validation_failed");
            assert_eq!(failure["evidence"]["inputPath"], "$.processId");
            assert_eq!(failure["evidence"]["validationReason"], reason, "{id}");
            assert_eq!(failure["evidence"]["windowEnumerationAttempted"], false);
        }
    }

    #[test]
    fn window_list_exact_title_validates_before_enumeration() {
        let tool = wcm_core::tool_by_name("window.list").unwrap();
        let args = json!({"titleExact":" Save ", "className":"Dialog", "processId":42});
        assert!(schema_validation::validate_mcp_tool_arguments(&tool, &args).is_none());
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        for args in [
            json!({"titleExact":"Save", "titleContains":"Save"}), json!({"titleExact":""}),
            json!({"titleExact":"  "}), json!({"titleExact":true}), json!({"titleExact":null}),
        ] {
            let params = json!({"name":"window.list", "arguments":args});
            let response = server.handle(json!(1), "tools/call", &params);
            let failure = &response["result"]["structuredContent"];
            assert_eq!(failure["error"]["code"], "validation_failed", "{args}");
            assert_eq!(failure["evidence"]["inputPath"], "$.titleExact");
            assert_eq!(failure["evidence"]["windowEnumerationAttempted"], false);
        }
    }

    #[test]
    fn window_list_accepts_handle_class_and_process_names_and_rejects_invalid_values_before_enumeration() {
        let tool = wcm_core::tool_by_name("window.list").unwrap();
        for args in [
            json!({"className": "#32770"}),
            json!({"className": "Report Window", "processId": 42, "titleContains": "Report"}),
            json!({"processName": " Report Editor "}),
            json!({"windowHandleHash":" ABC "}),
            json!({"windowHandleHash":"abc", "processId":42, "className":"Editor", "includeUntitled":true}),
            json!({"className": "Report Window", "processName": "Editor", "processId": 42, "titleContains": "Report"}),
        ] {
            assert!(schema_validation::validate_mcp_tool_arguments(&tool, &args).is_none(), "{args}");
        }
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        for field in ["className", "processName", "windowHandleHash"] {
            let path = format!("$.{field}");
            for value in [json!(""), json!(" \t "), json!(42), json!(false), Value::Null] {
                let args = json!({(field): value});
                let issue = schema_validation::validate_mcp_tool_arguments(&tool, &args).unwrap();
                assert_eq!(issue.path, path, "{args}");
                let params = json!({"name": "window.list", "arguments": args});
                let response = server.handle(json!(1), "tools/call", &params);
                let failure = &response["result"]["structuredContent"];
                assert_eq!(failure["error"]["code"], "validation_failed", "{args}");
                assert_eq!(failure["evidence"]["inputPath"], path);
                assert_eq!(failure["evidence"]["windowEnumerationAttempted"], false);
            }
        }
    }

    #[test]
    fn stdio_window_list_rejects_invalid_limits_before_runtime() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        for level in ["summary", "standard"] {
            for value in [
                Value::Null, json!(true), json!("1"), json!(1.5),
                json!(0), json!(-1), json!(201), json!(u64::MAX),
            ] {
                let request = json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": {"name": "window.list", "arguments": {
                        "limit": value, "includeUntitled": true, "evidenceLevel": level,
                    }},
                });
                let mut output = Vec::new();
                server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
                let response: Value = serde_json::from_slice(&output).unwrap();
                let failure = &response["result"]["structuredContent"];
                assert_eq!(failure["error"]["code"], json!("validation_failed"), "{value}");
                assert_eq!(failure["evidence"]["inputPath"], json!("$.limit"));
                for key in [
                    "windowEnumerationAttempted", "captureAttempted", "captureProduced",
                    "dispatched", "verified", "observationCompleted",
                ] {
                    assert_eq!(failure["evidence"][key], json!(false), "{level}/{value}/{key}");
                }
                assert_eq!(failure["evidence"].get("visualChangeObserved"), Some(&Value::Null));
            }
        }
    }

    #[test]
    fn dom_wait_stdio_schema_and_workflow_preflight_validate_before_execution() {
        let audit_dir = WorkflowAuditDir::new();
        let mut env = audit_dir.runtime_env();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "manual".into());
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER".into(), "0".into());
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);
        for condition in ["dom_present","dom_absent"] {
            for dry in [true,false] {
                let response = server.handle(json!(1), "tools/call", &json!({"name":"workflow.run","arguments":{
                    "dryRun":dry,"steps":[
                        {"tool":"health"},
                        {"tool":"observe.waitFor","arguments":{"condition":condition,"query":{"selector":"#saved"}}}
                    ]}}));
                let result = &response["result"]["structuredContent"];
                assert_eq!(result["error"]["code"], "capability_disabled", "{result}");
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["failedStepIndex"], 1);
            }
        }
        let mut env = audit_dir.runtime_env();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER".into(), "1".into());
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);
        for arguments in [json!({"condition":"dom_present"}),
            json!({"condition":"dom_absent","query":{}}),
            json!({"condition":"dom_absent","query":{"selector":" "}}),
            json!({"condition":"dom_present","query":{"selector":true}}),
            json!({"condition":"dom_present","query":{"selector":"#saved","windowHandleHash":"unrelated"}}),
            json!({"condition":"dom_present","query":{"selector":"#saved"},"sessionId":"unrelated"}),
            json!({"condition":"dom_present","query":{"selector":"#saved"},"expectedValue":"private"})] {
            let response = server.handle(json!(2), "tools/call", &json!({"name":"observe.waitFor","arguments":arguments}));
            assert_eq!(response["result"]["structuredContent"]["error"]["code"], "validation_failed");
        }
        for patch in [json!({"query":{"selector":null}}), json!({"windowHandleHash":"unrelated"}),
            json!({"expectedToggleState":"on"}), json!({"query":{"selector":"#saved","extra":true}})] {
            let response = server.handle(json!(3), "tools/call", &json!({"name":"workflow.run","arguments":{
                "steps":[{"tool":"observe.waitFor","arguments":{"condition":"dom_present","query":{"selector":"#saved"}}}],
                "recoveryPatches":[{"stepIndex":0,"arguments":patch}]
            }}));
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["error"]["code"], "validation_failed", "{result}");
            assert_eq!(result["evidence"]["stepsRun"], 0);
        }
        for condition in ["dom_present","dom_absent"] {
            let response = server.handle(json!(4), "tools/call", &json!({"name":"workflow.run","arguments":{
                "dryRun":true,"steps":[{"tool":"observe.waitFor","arguments":{"condition":condition,"query":{"selector":"#saved","pageId":"fixture"}}}]
            }}));
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["ok"], true, "{result}");
            assert_eq!(result["evidence"]["stepsRun"], 0);
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn dom_value_wait_stdio_validates_expectations_and_effective_workflow_arguments() {
        let audit_dir = WorkflowAuditDir::new();
        let mut env = audit_dir.runtime_env();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER".into(), "1".into());
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);
        let call = |name: &str, arguments: Value| {
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":name,"arguments":arguments}});
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            response["result"]["structuredContent"].clone()
        };
        let base = json!({"condition":"dom_value_equals","expectedValue":"private-expected-sentinel",
            "query":{"selector":"#entry","pageId":"fixture"}});
        for expected in [String::new(), " \t".into(), "中文🦀".into(), "🦀".repeat(16384)] {
            let mut args = base.clone(); args["expectedValue"] = json!(expected);
            let preview = call("workflow.run", json!({"dryRun":true,"steps":[{"tool":"observe.waitFor","arguments":args}]}));
            assert_eq!(preview["ok"], true, "{preview}");
            assert_eq!(preview["evidence"]["stepsRun"], 0);
            assert!(!preview.to_string().contains("🦀"));
        }
        let mut missing = base.clone(); missing.as_object_mut().unwrap().remove("expectedValue");
        for args in [missing,
            json!({"condition":"dom_value_equals","expectedValue":false,"query":{"selector":"#entry"}}),
            json!({"condition":"dom_value_equals","expectedValue":"🦀".repeat(16385),"query":{"selector":"#entry"}}),
            json!({"condition":"dom_absent","expectedValue":"private-expected-sentinel","query":{"selector":"#entry"}}),
        ] {
            let result = call("observe.waitFor", args);
            assert_eq!(result["error"]["code"], "validation_failed", "{result}");
            assert!(!result.to_string().contains("private-expected-sentinel"));
        }
        for patch in [json!({"expectedValue":null}), json!({"condition":"dom_present"}),
            json!({"windowHandleHash":"unrelated"}),json!({"sessionId":"unrelated"}),
            json!({"query":{"selector":"#entry","extra":true}})] {
            for dry in [true, false] {
                let result = call("workflow.run", json!({"dryRun":dry,"steps":[
                    {"tool":"health"},{"tool":"observe.waitFor","arguments":base}],
                    "recoveryPatches":[{"stepIndex":1,"arguments":patch}]}));
                assert_eq!(result["error"]["code"], "validation_failed", "{result}");
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert!(!result.to_string().contains("private-expected-sentinel"));
            }
        }
        let repaired = call("workflow.run", json!({"dryRun":true,"steps":[{"tool":"observe.waitFor",
            "arguments":{"condition":"dom_value_equals","query":{"selector":"#entry"}}}],
            "recoveryPatches":[{"stepIndex":0,"arguments":{"expectedValue":"private-expected-sentinel"}}]}));
        assert_eq!(repaired["ok"], true, "{repaired}");
        assert!(!repaired.to_string().contains("private-expected-sentinel"));
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn window_set_bounds_stdio_schema_and_preflight_reject_invalid_rectangles_without_dispatch() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let list = server.handle(json!(0), "tools/list", &json!({}));
        let tool = list["result"]["tools"].as_array().unwrap().iter()
            .find(|tool| tool["name"] == "window.setBounds").unwrap();
        let schema = &tool["inputSchema"];
        assert_eq!(schema["required"], json!(["windowHandleHash","left","top","width","height"]));
        for field in ["left", "top", "width", "height"] {
            assert_eq!(schema["properties"][field]["type"], "integer");
            assert_eq!(schema["properties"][field]["maximum"], i32::MAX);
            assert_eq!(schema["properties"][field]["minimum"], if matches!(field, "width" | "height") { 1 } else { i32::MIN });
        }
        let call = |name: &str, arguments: Value| {
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":name,"arguments":arguments}});
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            response["result"]["structuredContent"].clone()
        };
        let valid = json!({"windowHandleHash":"fixture","left":-100,"top":40,"width":800,"height":600});
        let mut invalid = Vec::new();
        for field in ["windowHandleHash","left","top","width","height"] {
            let mut args = valid.clone();
            args.as_object_mut().unwrap().remove(field);
            invalid.push(args);
        }
        for (field, value) in [
            ("windowHandleHash", json!(1)), ("windowHandleHash", json!(" \t")),
            ("left", json!(1.5)), ("top", json!("40")),
            ("width", Value::Null), ("height", json!(false)),
            ("left", json!(-2147483649_i64)), ("top", json!(2147483648_i64)),
            ("width", json!(0)), ("height", json!(-1)),
            ("width", json!(2147483648_i64)), ("height", json!(2147483648_i64)),
            ("left", json!(i32::MAX)), ("top", json!(i32::MAX)),
        ] {
            let mut args = valid.clone();
            args[field] = value;
            invalid.push(args);
        }
        for arguments in invalid {
            let result = call("window.setBounds", arguments.clone());
            assert_eq!(result["error"]["code"], "validation_failed", "{arguments}: {result}");
            for flag in ["dispatched","boundsSetAcknowledged","boundsVerified","verified"] {
                assert_eq!(result["evidence"][flag], false, "{flag}: {result}");
            }
            for dry_run in [false, true] {
                let workflow = call("workflow.run", json!({"dryRun":dry_run,"steps":[
                    {"tool":"health"},{"tool":"window.setBounds","arguments":arguments}
                ]}));
                assert_eq!(workflow["error"]["code"], "validation_failed", "{workflow}");
                assert_eq!(workflow["evidence"]["stepsRun"], 0);
                assert_eq!(workflow["evidence"]["dispatched"], false);
            }
        }
        let preview = call("workflow.run", json!({"dryRun":true,"steps":[
            {"tool":"window.setBounds","arguments":valid}
        ]}));
        assert_eq!(preview["ok"], true, "{preview}");
        assert_eq!(preview["evidence"]["stepsRun"], 0);
        assert_eq!(preview["evidence"]["dispatched"], false);
        for dry_run in [false, true] {
            for patch in [json!({"width":0}), json!({"height":null}), json!({"left":i32::MAX}), json!({"windowHandleHash":" "})] {
                let result = call("workflow.run", json!({"dryRun":dry_run,"steps":[
                    {"tool":"health"},{"tool":"window.setBounds","arguments":valid}
                ],"recoveryPatches":[{"stepIndex":1,"arguments":patch}]}));
                assert_eq!(result["error"]["code"], "validation_failed", "{result}");
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["dispatched"], false);
            }
            let selector_conflict = call("workflow.run", json!({"dryRun":dry_run,"steps":[
                {"tool":"window.list","arguments":{"titleExact":"fixture"}},
                {"tool":"window.setBounds","windowFromStep":0,"arguments":valid}
            ]}));
            assert_eq!(selector_conflict["error"]["code"], "validation_failed", "{selector_conflict}");
            assert_eq!(selector_conflict["evidence"]["stepsRun"], 0);
            assert_eq!(selector_conflict["evidence"]["inputPath"], "$.steps[1].arguments.windowHandleHash");
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn workflow_window_bounds_binding_previews_and_preflights_effective_arguments() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let call = |args: &Value| {
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"workflow.run","arguments":args}});
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            let result = response["result"]["structuredContent"].clone();
            assert_eq!(result["evidence"]["stepsRun"], 0, "{result}");
            assert_eq!(result["evidence"]["dispatched"], false, "{result}");
            result
        };
        let base = json!({"dryRun":true,"evidenceLevel":"standard","steps":[
            {"tool":"window.list","arguments":{"titleExact":"Layout","offset":0}},
            {"tool":"window.setBounds","windowFromStep":0,"arguments":{
                "left":-100,"top":40,"width":800,"height":600
            }}
        ]});
        let present = json!({"tool":"observe.waitFor","arguments":{
            "condition":"window_present","query":{"className":"Layout"}
        }});
        for source in [base["steps"][0].clone(), present.clone()] {
            let mut args = base.clone();
            args["steps"][0] = source;
            let result = call(&args);
            assert_eq!(result["ok"], true, "{result}");
            assert_eq!(result["data"]["windowBindings"], json!({"1":0}));
            args["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{"left":-200,"width":1024}}]);
            let patched = call(&args);
            assert_eq!(patched["ok"], true, "{patched}");
            assert_eq!(patched["data"]["windowBindings"], json!({"1":0}));
        }
        let mut repaired = base.clone();
        repaired["steps"][0] = present.clone();
        repaired["steps"][0]["arguments"]["condition"] = json!("window_absent");
        repaired["recoveryPatches"] = json!([{"stepIndex":0,"arguments":{"condition":"window_present"}}]);
        assert_eq!(call(&repaired)["ok"], true);
        for dry_run in [false, true] {
            for (patch, field) in [
                (json!({"targetId":"other"}), "targetId"),
                (json!({"sessionId":"other"}), "sessionId"),
                (json!({"windowHandleHash":"window_pending"}), "windowHandleHash"),
                (json!({"hints":{"windowHandleHash":"other"}}), "hints.windowHandleHash"),
                (json!({"query":{"windowHandleHash":"other"}}), "query.windowHandleHash"),
                (json!({"width":0}), "width"), (json!({"height":-1}), "height"),
                (json!({"left":1.5}), "left"), (json!({"top":2147483648_i64}), "top"),
                (json!({"left":i32::MAX}), "width"), (json!({"top":i32::MAX}), "height"),
                (json!({"width":null}), "width"),
            ] {
                for via_patch in [false, true] {
                    let mut args = base.clone();
                    args["dryRun"] = json!(dry_run);
                    if via_patch {
                        args["recoveryPatches"] = json!([{"stepIndex":1,"arguments":patch}]);
                    } else {
                        args["steps"][1]["arguments"].as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
                    }
                    let result = call(&args);
                    assert_eq!(result["error"]["code"], "validation_failed", "{result}");
                    assert_eq!(result["evidence"]["inputPath"], format!("$.steps[1].arguments.{field}"), "{result}");
                }
            }
            for (source, patch, path) in [
                (base["steps"][0].clone(), json!({"offset":1}), "$.steps[0].arguments.offset"),
                (base["steps"][0].clone(), json!({"titleExact":" "}), "$.steps[0].arguments.titleExact"),
                (json!({"tool":"window.list","arguments":{"limit":1}}), json!({"limit":2}), "$.steps[1].windowFromStep"),
                (present.clone(), json!({"condition":"window_absent"}), "$.steps[1].windowFromStep"),
                (present.clone(), json!({"query":{"className":" "}}), "$.steps[0].arguments.query.className"),
            ] {
                let mut args = base.clone();
                args["dryRun"] = json!(dry_run);
                args["steps"][0] = source;
                args["recoveryPatches"] = json!([{"stepIndex":0,"arguments":patch}]);
                let result = call(&args);
                assert_eq!(result["error"]["code"], "validation_failed", "{result}");
                assert_eq!(result["evidence"]["inputPath"], path, "{result}");
            }
            for field in ["left", "top", "width", "height"] {
                let mut args = base.clone();
                args["dryRun"] = json!(dry_run);
                args["steps"][1]["arguments"].as_object_mut().unwrap().remove(field);
                assert_eq!(call(&args)["error"]["code"], "validation_failed");
            }
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn set_scroll_percent_stdio_schema_and_workflow_preflight_validate_before_dispatch() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let list = server.handle(json!(0), "tools/list", &json!({}));
        let tool = list["result"]["tools"].as_array().unwrap().iter()
            .find(|tool| tool["name"] == "action.interact").unwrap();
        assert!(tool["inputSchema"]["properties"]["action"]["enum"].as_array().unwrap().contains(&json!("setScrollPercent")));
        for axis in ["horizontalPercent", "verticalPercent"] {
            assert_eq!(tool["inputSchema"]["properties"][axis]["type"], "number");
            assert_eq!(tool["inputSchema"]["properties"][axis]["minimum"], 0);
            assert_eq!(tool["inputSchema"]["properties"][axis]["maximum"], 100);
        }
        let call = |name: &str, arguments: Value| {
            let request = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
                "params":{"name":name,"arguments":arguments}});
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            response["result"]["structuredContent"].clone()
        };
        for (arguments, expected) in [
            (json!({"action":"setScrollPercent","targetId":"missing"}), "validation_failed"),
            (json!({"action":"setScrollPercent","horizontalPercent":0}), "validation_failed"),
            (json!({"action":"setScrollPercent","targetId":"missing","horizontalPercent":null}), "validation_failed"),
            (json!({"action":"setScrollPercent","targetId":"missing","horizontalPercent":"50"}), "validation_failed"),
            (json!({"action":"setScrollPercent","targetId":"missing","verticalPercent":false}), "validation_failed"),
            (json!({"action":"setScrollPercent","targetId":"missing","horizontalPercent":-0.1}), "validation_failed"),
            (json!({"action":"setScrollPercent","targetId":"missing","verticalPercent":100.1}), "validation_failed"),
            (json!({"action":"setScrollPercent","targetId":"missing","horizontalPercent":50,"verticalPercent":null}), "validation_failed"),
            (json!({"action":"setScrollPercent","targetId":"missing","verticalPercent":50,"executionMode":"background"}), "validation_failed"),
            (json!({"action":"setScrollPercent","targetId":"missing","verticalPercent":50,"executionMode":"intrusive"}), "validation_failed"),
            (json!({"action":"click","targetId":"missing","horizontalPercent":50}), "validation_failed"),
            (json!({"action":"scroll","targetId":"missing","verticalPercent":50}), "validation_failed"),
            (json!({"action":"setScrollPercent","targetId":"missing","horizontalPercent":0,"rangeValue":50}), "validation_failed"),
            (json!({"action":"setScrollPercent","targetId":"missing","verticalPercent":100,"toggleState":"on"}), "validation_failed"),
            (json!({"action":"setScrollPercent","targetId":"missing","horizontalPercent":0}), "target_not_found"),
            (json!({"action":"setScrollPercent","targetId":"missing","verticalPercent":100,"executionMode":"semantic"}), "target_not_found"),
            (json!({"action":"setScrollPercent","targetId":"missing","horizontalPercent":25.5,"verticalPercent":75.25}), "target_not_found"),
        ] {
            let result = call("action.interact", arguments);
            assert_eq!(result["error"]["code"], expected, "{result}");
            assert_eq!(result["evidence"]["dispatched"], false);
            assert_eq!(result["evidence"]["fallbackAttempted"], false);
        }
        for (arguments, valid) in [
            (json!({"action":"setScrollPercent","horizontalPercent":0}), true),
            (json!({"action":"setScrollPercent","verticalPercent":100,"executionMode":"semantic"}), true),
            (json!({"action":"setScrollPercent","horizontalPercent":25.5,"verticalPercent":75.25,"executionMode":"auto"}), true),
            (json!({"action":"setScrollPercent"}), false),
            (json!({"action":"setScrollPercent","horizontalPercent":null}), false),
            (json!({"action":"setScrollPercent","verticalPercent":101}), false),
            (json!({"action":"setScrollPercent","verticalPercent":50,"executionMode":"background"}), false),
            (json!({"action":"click","verticalPercent":50}), false),
        ] {
            let result = call("workflow.run", json!({"dryRun":true,"steps":[
                {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}},
                {"tool":"action.interact","targetFromStep":0,"arguments":arguments}
            ]}));
            assert_eq!(result["ok"], valid, "{result}");
            assert_eq!(result["evidence"]["stepsRun"], 0);
            assert_eq!(result["evidence"]["dispatched"], false);
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn set_scroll_percent_workflow_rejects_patched_values_and_sources_before_execution() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let call = |arguments: Value| {
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"workflow.run","arguments":arguments}});
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            response["result"]["structuredContent"].clone()
        };
        let base = json!({"steps":[
            {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}},
            {"tool":"action.interact","targetFromStep":0,"arguments":{"action":"setScrollPercent","horizontalPercent":50}}
        ]});
        for patch in [json!({"horizontalPercent":null}), json!({"horizontalPercent":-1}),
            json!({"verticalPercent":101}), json!({"verticalPercent":"50"}),
            json!({"executionMode":"background"}), json!({"executionMode":"intrusive"}),
            json!({"action":"click"}), json!({"rangeValue":0}), json!({"toggleState":"on"})] {
            for dry in [false, true] {
                let mut args = base.clone();
                args["dryRun"] = json!(dry);
                args["recoveryPatches"] = json!([{"stepIndex":1,"arguments":patch}]);
                let result = call(args);
                assert_eq!(result["error"]["code"], "validation_failed", "{result}");
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["dispatched"], false);
            }
        }
        for resolve in [json!({"kind":"dom","query":{"selector":"#fixture"}}),
            json!({"kind":"point"}), json!({"kind":"uia"})] {
            for dry in [false, true] {
                let mut args = base.clone();
                args["dryRun"] = json!(dry);
                args["steps"][0]["arguments"] = resolve.clone();
                let result = call(args);
                assert_eq!(result["error"]["code"], "validation_failed", "{result}");
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["dispatched"], false);
            }
        }
        for dry in [false, true] {
            let mut args = base.clone();
            args["dryRun"] = json!(dry);
            args["recoveryPatches"] = json!([{"stepIndex":0,"arguments":{"kind":"dom"}}]);
            let result = call(args);
            assert_eq!(result["error"]["code"], "validation_failed", "{result}");
            assert_eq!(result["evidence"]["stepsRun"], 0);
            assert_eq!(result["evidence"]["dispatched"], false);
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn set_toggle_state_stdio_schema_and_workflow_preflight_validate_before_dispatch() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let list = server.handle(json!(0), "tools/list", &json!({}));
        let tool = list["result"]["tools"].as_array().unwrap().iter()
            .find(|tool| tool["name"] == "action.interact").unwrap();
        assert!(tool["inputSchema"]["properties"]["action"]["enum"].as_array().unwrap().contains(&json!("setToggleState")));
        assert_eq!(tool["inputSchema"]["properties"]["toggleState"]["enum"], json!(["on","off"]));
        for (args, code) in [
            (json!({"action":"setToggleState","targetId":"missing"}), "validation_failed"),
            (json!({"action":"setToggleState","toggleState":"on"}), "validation_failed"),
            (json!({"action":"setToggleState","targetId":"missing","toggleState":true}), "validation_failed"),
            (json!({"action":"setToggleState","targetId":"missing","toggleState":"indeterminate"}), "validation_failed"),
            (json!({"action":"click","targetId":"missing","toggleState":"on"}), "validation_failed"),
            (json!({"action":"setRangeValue","targetId":"missing","rangeValue":1,"toggleState":"on"}), "validation_failed"),
            (json!({"action":"setToggleState","targetId":"missing","toggleState":"on","executionMode":"background"}), "validation_failed"),
            (json!({"action":"setToggleState","targetId":"missing","toggleState":"on"}), "target_not_found"),
        ] {
            let response = server.handle(json!(1), "tools/call", &json!({"name":"action.interact","arguments":args}));
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["error"]["code"], code, "{result}");
            assert_eq!(result["evidence"]["dispatched"], false);
        }
        for (arguments, valid) in [
            (json!({"action":"setToggleState","toggleState":"on"}), true),
            (json!({"action":"setToggleState","toggleState":"off","executionMode":"semantic"}), true),
            (json!({"action":"setToggleState"}), false),
            (json!({"action":"setToggleState","toggleState":"ON"}), false),
            (json!({"action":"setToggleState","toggleState":"on","executionMode":"intrusive"}), false),
            (json!({"action":"expand","toggleState":"on"}), false),
        ] {
            let response = server.handle(json!(2), "tools/call", &json!({"name":"workflow.run",
                "arguments":{"dryRun":true,"steps":[
                    {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}},
                    {"tool":"action.interact","targetFromStep":0,"arguments":arguments}
                ]}}));
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["ok"], valid, "{result}");
            assert_eq!(result["evidence"]["stepsRun"], 0);
            assert_eq!(result["evidence"]["dispatched"], false);
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn set_toggle_state_workflow_rejects_invalid_recovery_patches_before_execution() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        for patch in [json!({"toggleState":null}), json!({"toggleState":"indeterminate"}),
            json!({"executionMode":"background"}), json!({"executionMode":"intrusive"}),
            json!({"action":"click"}), json!({"rangeValue":0})] {
            for dry in [false, true] {
                let response = server.handle(json!(1), "tools/call", &json!({"name":"workflow.run",
                    "arguments":{"dryRun":dry,"steps":[
                        {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}},
                        {"tool":"action.interact","targetFromStep":0,"arguments":{"action":"setToggleState","toggleState":"on"}}
                    ],"recoveryPatches":[{"stepIndex":1,"arguments":patch}]}}));
                let result = &response["result"]["structuredContent"];
                assert_eq!(result["error"]["code"], "validation_failed", "{result}");
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["dispatched"], false);
            }
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn expansion_stdio_schema_and_workflow_preflight_require_semantic_targets() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let list = server.handle(json!(0), "tools/list", &json!({}));
        let tool = list["result"]["tools"].as_array().unwrap().iter()
            .find(|tool| tool["name"] == "action.interact").unwrap();
        for action in ["expand", "collapse"] {
            assert!(tool["inputSchema"]["properties"]["action"]["enum"].as_array().unwrap().contains(&json!(action)));
            for (args, code) in [
                (json!({"action":action}), "validation_failed"),
                (json!({"action":action,"targetId":"missing","executionMode":"background"}), "validation_failed"),
                (json!({"action":action,"targetId":"missing","executionMode":"intrusive"}), "validation_failed"),
                (json!({"action":action,"targetId":"missing","rangeValue":25}), "validation_failed"),
                (json!({"action":action,"targetId":"missing"}), "target_not_found"),
            ] {
                let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                    "params":{"name":"action.interact","arguments":args}});
                let mut output = Vec::new();
                server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
                let response: Value = serde_json::from_slice(&output).unwrap();
                let result = &response["result"]["structuredContent"];
                assert_eq!(result["error"]["code"], code, "{result}");
                assert_eq!(result["evidence"]["dispatched"], false);
                assert_eq!(result["evidence"]["fallbackAttempted"], false);
            }
            for (arguments, valid) in [
                (json!({"action":action}), true),
                (json!({"action":action,"executionMode":"semantic"}), true),
                (json!({"action":action,"executionMode":"background"}), false),
                (json!({"action":action,"executionMode":"intrusive"}), false),
                (json!({"action":action,"rangeValue":25}), false),
            ] {
                let response = server.handle(json!(2), "tools/call", &json!({"name":"workflow.run",
                    "arguments":{"dryRun":true,"steps":[
                        {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}},
                        {"tool":"action.interact","targetFromStep":0,"arguments":arguments}
                    ]}}));
                let result = &response["result"]["structuredContent"];
                assert_eq!(result["ok"], valid, "{result}");
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["dispatched"], false);
            }
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn set_range_value_stdio_schema_and_workflow_preflight_validate_before_dispatch() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        let list = server.handle(json!(0), "tools/list", &json!({}));
        let tool = list["result"]["tools"].as_array().unwrap().iter()
            .find(|tool| tool["name"] == "action.interact").unwrap();
        assert!(tool["inputSchema"]["properties"]["action"]["enum"].as_array().unwrap().contains(&json!("setRangeValue")));
        assert_eq!(tool["inputSchema"]["properties"]["rangeValue"]["type"], "number");
        for (args, code) in [
            (json!({"action":"setRangeValue","targetId":"missing"}), "validation_failed"),
            (json!({"action":"setRangeValue","rangeValue":25}), "validation_failed"),
            (json!({"action":"setRangeValue","targetId":"missing","rangeValue":"25"}), "validation_failed"),
            (json!({"action":"setRangeValue","targetId":"missing","rangeValue":null}), "validation_failed"),
            (json!({"action":"click","targetId":"missing","rangeValue":25}), "validation_failed"),
            (json!({"action":"setRangeValue","targetId":"missing","rangeValue":25,"executionMode":"background"}), "validation_failed"),
            (json!({"action":"setRangeValue","targetId":"missing","rangeValue":0}), "target_not_found"),
        ] {
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"action.interact","arguments":args}});
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["error"]["code"], code, "{result}");
            assert_eq!(result["evidence"]["dispatched"], false);
            assert_eq!(result["evidence"]["fallbackAttempted"], false);
        }
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        for (arguments, valid) in [
            (json!({"action":"setRangeValue","rangeValue":-23.75}), true),
            (json!({"action":"setRangeValue"}), false),
            (json!({"action":"setRangeValue","rangeValue":"25"}), false),
            (json!({"action":"setRangeValue","rangeValue":25,"executionMode":"intrusive"}), false),
        ] {
            let response = server.handle(json!(2), "tools/call", &json!({"name":"workflow.run",
                "arguments":{"dryRun":true,"steps":[
                    {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}},
                    {"tool":"action.interact","targetFromStep":0,"arguments":arguments}
                ]}}));
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["ok"], valid, "{result}");
            assert_eq!(result["evidence"]["stepsRun"], 0);
            assert_eq!(result["evidence"]["dispatched"], false);
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn target_read_stdio_validates_before_live_reads_and_previews_in_workflows() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        let list = server.handle(json!(0), "tools/list", &json!({}));
        let read_tool = list["result"]["tools"].as_array().unwrap().iter()
            .find(|tool| tool["name"] == "target.read").unwrap();
        assert_eq!(read_tool["inputSchema"]["properties"]["includeText"]["type"], "boolean");
        assert_eq!(read_tool["inputSchema"]["properties"]["includeText"]["default"], false);
        assert_eq!(read_tool["inputSchema"]["properties"]["textScope"]["type"], "string");
        assert_eq!(read_tool["inputSchema"]["properties"]["textScope"]["enum"], json!(["document","selection"]));
        assert_eq!(read_tool["inputSchema"]["properties"]["textScope"]["default"], "document");
        assert_eq!(read_tool["inputSchema"]["if"]["required"], json!(["textScope"]));
        assert_eq!(read_tool["inputSchema"]["if"]["properties"]["textScope"]["const"], "selection");
        assert_eq!(read_tool["inputSchema"]["then"]["required"], json!(["includeText"]));
        assert_eq!(read_tool["inputSchema"]["then"]["properties"]["includeText"]["const"], true);
        assert_eq!(read_tool["inputSchema"]["properties"]["includeRangeValue"]["type"], "boolean");
        assert_eq!(read_tool["inputSchema"]["properties"]["includeRangeValue"]["default"], false);
        assert_eq!(read_tool["inputSchema"]["properties"]["includeScroll"]["type"], "boolean");
        assert_eq!(read_tool["inputSchema"]["properties"]["includeScroll"]["default"], false);
        for (args, code) in [(json!({}), "validation_failed"),
            (json!({"targetId":" "}), "validation_failed"),
            (json!({"targetId":"missing","includeValue":null}), "validation_failed"),
            (json!({"targetId":"missing","includeText":null}), "validation_failed"),
            (json!({"targetId":"missing","textScope":"selection"}), "validation_failed"),
            (json!({"targetId":"missing","textScope":"selection","includeText":false}), "validation_failed"),
            (json!({"targetId":"missing","textScope":"selection","includeText":null}), "validation_failed"),
            (json!({"targetId":"missing","textScope":"invalid","includeText":true}), "validation_failed"),
            (json!({"targetId":"missing","includeRangeValue":1}), "validation_failed"),
            (json!({"targetId":"missing","includeScroll":null}), "validation_failed"),
            (json!({"targetId":"missing","includeScroll":1}), "validation_failed"),
            (json!({"targetId":"missing","maxChars":0}), "validation_failed"),
            (json!({"targetId":"missing","timeoutMs":5001}), "validation_failed"),
            (json!({"targetId":"missing","includeText":true}), "target_not_found"),
            (json!({"targetId":"missing","textScope":"document","includeText":true}), "target_not_found"),
            (json!({"targetId":"missing","textScope":"document","includeText":false}), "target_not_found"),
            (json!({"targetId":"missing","textScope":"selection","includeText":true}), "target_not_found"),
            (json!({"targetId":"missing","includeRangeValue":true}), "target_not_found"),
            (json!({"targetId":"missing","includeScroll":true}), "target_not_found"),
            (json!({"targetId":"missing"}), "target_not_found")] {
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"target.read","arguments":args}});
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["error"]["code"], code, "{result}");
            if args["textScope"] == "selection" && args["includeText"] != true {
                assert_eq!(result["evidence"]["inputPath"], "$.includeText");
            }
            for key in ["liveReadAttempted","valueReadAttempted","textReadAttempted","rangeValueReadAttempted","scrollReadAttempted","captureAttempted","dispatched","verified"] {
                assert_eq!(result["evidence"][key], false, "{result}");
            }
        }
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        for (max, valid) in [(json!(16384.0),true), (json!(16385),false)] {
            let response = server.handle(json!(2), "tools/call", &json!({"name":"workflow.run",
                "arguments":{"dryRun":true,"steps":[{"tool":"target.read",
                    "arguments":{"targetId":"fixture","maxChars":max,"includeValue":true,"includeText":true}}]}}));
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["ok"], valid, "{result}");
            assert_eq!(result["evidence"]["stepsRun"], 0);
            assert_eq!(result["evidence"]["dispatched"], false);
        }
        for (arguments, valid) in [
            (json!({"textScope":"selection","includeText":true}), true),
            (json!({"textScope":"selection"}), false),
            (json!({"textScope":"selection","includeText":false}), false),
            (json!({"textScope":"selection","includeText":null}), false),
        ] {
            let response = server.handle(json!(3), "tools/call", &json!({"name":"workflow.run",
                "arguments":{"dryRun":true,"steps":[
                    {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}},
                    {"tool":"target.read","targetFromStep":0,"arguments":arguments}
                ]}}));
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["ok"], valid, "{result}");
            assert_eq!(result["evidence"]["stepsRun"], 0);
            assert_eq!(result["evidence"]["dispatched"], false);
            if !valid {
                assert_eq!(result["error"]["code"], "validation_failed");
                assert_eq!(result["evidence"]["inputPath"], "$.steps[1].arguments.includeText");
            }
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn target_read_document_text_offset_stdio_schema_and_workflow_preflight() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let tools = server.handle(json!(0), "tools/list", &json!({}));
        let read = tools["result"]["tools"].as_array().unwrap().iter()
            .find(|tool| tool["name"] == "target.read").unwrap();
        let offset = &read["inputSchema"]["properties"]["textOffset"];
        assert_eq!(offset["type"], "integer");
        assert_eq!(offset["minimum"], 0);
        assert_eq!(offset["maximum"], 65536);
        let call = |name: &str, arguments: Value| {
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":name,"arguments":arguments}});
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            response["result"]["structuredContent"].clone()
        };
        let mut invalid = Vec::new();
        for offset in [json!(-1),json!(65537),json!(0.5),json!("0"),Value::Null,json!(false),json!([])] {
            invalid.push((json!({"includeText":true,"textOffset":offset}), "textOffset"));
        }
        for offset in [0,65536] {
            invalid.push((json!({"textOffset":offset}), "includeText"));
            invalid.push((json!({"textOffset":offset,"includeText":false}), "includeText"));
            invalid.push((json!({"textOffset":offset,"includeText":null}), "includeText"));
            invalid.push((json!({"textOffset":offset,"includeText":true,"textScope":"selection"}), "textOffset"));
        }
        for (arguments, field) in invalid {
            let mut direct = arguments.clone();
            direct["targetId"] = json!("missing");
            let rejected = call("target.read", direct);
            assert_eq!(rejected["error"]["code"], "validation_failed", "{rejected}");
            assert_eq!(rejected["evidence"]["inputPath"], format!("$.{field}"));
            assert_eq!(rejected["evidence"]["liveReadAttempted"], false);
            assert_eq!(rejected["evidence"]["textReadAttempted"], false);
            assert_eq!(rejected["evidence"]["dispatched"], false);
            for dry_run in [false,true] {
                let result = call("workflow.run", json!({"dryRun":dry_run,"steps":[
                    {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}},
                    {"tool":"target.read","targetFromStep":0,"arguments":arguments}
                ]}));
                assert_eq!(result["error"]["code"], "validation_failed", "{result}");
                assert_eq!(result["evidence"]["inputPath"], format!("$.steps[1].arguments.{field}"));
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["dispatched"], false);
            }
        }
        for offset in [json!(0),json!(3.0),json!(65536)] {
            for scope in [None,Some("document")] {
                let mut arguments = json!({"includeText":true,"textOffset":offset});
                if let Some(scope) = scope { arguments["textScope"] = json!(scope); }
                let preview = call("workflow.run", json!({"dryRun":true,"evidenceLevel":"standard","steps":[
                    {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}},
                    {"tool":"target.read","targetFromStep":0,"arguments":arguments}
                ]}));
                assert_eq!(preview["ok"], true, "{preview}");
                assert_eq!(preview["evidence"]["stepsRun"], 0);
                assert_eq!(preview["data"]["targetBindings"], json!({"1":0}));
            }
        }
        for offset in [0,65536] {
            for source_patch in [false,true] {
                for read_patch in [false,true] {
                    for dry_run in [false,true] {
                        let mut args = json!({"dryRun":dry_run,"steps":[
                            {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture"}},
                            {"tool":"target.read","targetFromStep":0,"arguments":{"includeText":true}}
                        ]});
                        let mut patches = Vec::new();
                        if source_patch {
                            patches.push(json!({"stepIndex":0,"arguments":{"kind":"dom","query":{"selector":"#article"}}}));
                        } else {
                            args["steps"][0]["arguments"] = json!({"kind":"dom","query":{"selector":"#article"}});
                        }
                        if read_patch {
                            patches.push(json!({"stepIndex":1,"arguments":{"textOffset":offset}}));
                        } else {
                            args["steps"][1]["arguments"]["textOffset"] = json!(offset);
                        }
                        args["recoveryPatches"] = json!(patches);
                        let rejected = call("workflow.run", args);
                        assert_eq!(rejected["error"]["code"], "validation_failed", "{rejected}");
                        assert_eq!(rejected["evidence"]["inputPath"], "$.steps[1].arguments.textOffset");
                        assert_eq!(rejected["evidence"]["stepsRun"], 0);
                        assert_eq!(rejected["evidence"]["dispatched"], false);
                    }
                }
            }
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn target_read_dom_document_binding_preflights_patched_scope_over_stdio() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let base = json!({"dryRun":true,"evidenceLevel":"standard","steps":[
            {"tool":"target.resolve","arguments":{"kind":"dom","query":{"selector":"#article"}}},
            {"tool":"target.read","targetFromStep":0,"arguments":{"includeText":false}}
        ]});
        for (patch, error_field) in [
            (json!({"includeText":true}), None),
            (json!({"includeText":true,"textScope":"document","maxChars":3}), None),
            (json!({"includeText":true,"textScope":"selection"}), Some("textScope")),
            (json!({"includeText":true,"includeRangeValue":true}), Some("includeRangeValue")),
            (json!({"includeText":true,"includeScroll":true}), None),
            (json!({"includeText":null}), Some("includeText")),
        ] {
            for dry_run in [false, true] {
                // Valid bindings are previewed only; invalid final arguments must
                // reject even execution requests before resolving or accessing a page.
                if error_field.is_none() && !dry_run { continue; }
                let mut args = base.clone();
                args["dryRun"] = json!(dry_run);
                args["recoveryPatches"] = json!([{"stepIndex":1,"arguments":patch}]);
                let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                    "params":{"name":"workflow.run","arguments":args}});
                let mut output = Vec::new();
                server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
                let response: Value = serde_json::from_slice(&output).unwrap();
                let result = &response["result"]["structuredContent"];
                assert_eq!(result["ok"], error_field.is_none(), "{result}");
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["dispatched"], false);
                if let Some(field) = error_field {
                    assert_eq!(result["error"]["code"], "validation_failed");
                    assert_eq!(result["evidence"]["inputPath"], format!("$.steps[1].arguments.{field}"));
                } else {
                    assert_eq!(result["data"]["targetBindings"], json!({"1":0}));
                }
            }
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn target_read_scroll_workflow_accepts_dom_and_rejects_invalid_final_flags_before_dispatch() {
        let mut env = RuntimeEnv::new();
        for (key, value) in [("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW", "1"),
            ("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER", "1"), ("WINDOWS_CONTROL_MCP_ENABLE_AUDIT", "0")] {
            env.insert(key.into(), value.into());
        }
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);
        for (kind, include, valid) in [("uia", json!(true), true), ("dom", json!(false), true),
            ("dom", json!(true), true), ("uia", Value::Null, false),
            ("dom", Value::Null, false), ("dom", json!(1), false)] {
            for preview in [false, true] {
                if valid && !preview { continue; }
                for patched in [false, true] {
                    let mut arguments = json!({"dryRun":preview,"steps":[
                        {"tool":"target.resolve","arguments":if kind == "dom" {json!({"kind":"dom","query":{"selector":"#fixture"}})}
                            else {json!({"kind":"uia","windowHandleHash":"fixture"})}},
                        {"tool":"target.read","targetFromStep":0,"arguments":{"includeScroll":false}}]});
                    if patched {
                        arguments["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{"includeScroll":include}}]);
                    } else {
                        arguments["steps"][1]["arguments"]["includeScroll"] = include.clone();
                    }
                    let response = server.handle(json!(1), "tools/call", &json!({"name":"workflow.run",
                        "arguments":arguments}));
                    let result = &response["result"]["structuredContent"];
                    assert_eq!(result["ok"], valid, "{result}");
                    assert_eq!(result["evidence"]["stepsRun"], 0);
                    assert_eq!(result["evidence"]["dispatched"], false);
                    if !valid {
                        assert_eq!(result["error"]["code"], "validation_failed");
                        assert_eq!(result["evidence"]["inputPath"], "$.steps[1].arguments.includeScroll");
                    }
                }
            }
        }
    }

    #[test]
    fn target_list_requires_one_scope_and_rejects_invalid_options_before_search() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        let list = server.handle(json!(1), "tools/list", &json!({}));
        let tool = list["result"]["tools"].as_array().unwrap().iter()
            .find(|tool| tool["name"] == "target.list").unwrap();
        let schema = &tool["inputSchema"];
        assert_eq!(schema["required"], json!([]));
        assert_eq!(schema["if"]["required"], json!(["rootTargetId"]));
        assert_eq!(schema["then"]["not"]["required"], json!(["windowHandleHash"]));
        assert_eq!(schema["else"]["required"], json!(["windowHandleHash"]));
        for key in ["name", "nameExact", "automationId", "className", "rootTargetId"] {
            let field = &schema["properties"][key];
            assert_eq!(field["type"], "string");
            assert_eq!(field["minLength"], 1);
            assert_eq!(field["pattern"], r"\S");
        }
        assert_eq!(schema["not"]["required"], json!(["nameExact", "name"]));
        for key in ["isEnabled", "isOffscreen"] {
            let field = &schema["properties"][key];
            assert_eq!(field["type"], "boolean");
            assert!(field.get("default").is_none());
        }
        for (key, min, max, default) in [("offset", 0, 1998, 0), ("limit", 1, 50, 20), ("timeoutMs", 50, 5000, 1000)] {
            let field = &schema["properties"][key];
            assert_eq!(field["type"], "integer");
            assert_eq!(field["minimum"], min);
            assert_eq!(field["maximum"], max);
            assert_eq!(field["default"], default);
        }
        for (args, field) in [
            (json!({}), "windowHandleHash"),
            (json!({"rootTargetId":""}), "rootTargetId"),
            (json!({"rootTargetId":" \t "}), "rootTargetId"),
            (json!({"rootTargetId":null}), "rootTargetId"),
            (json!({"rootTargetId":1}), "rootTargetId"),
            (json!({"rootTargetId":"container", "windowHandleHash":"fixture"}), "windowHandleHash"),
            (json!({"windowHandleHash":" \t "}), "windowHandleHash"),
            (json!({"windowHandleHash":"fixture", "controlType":" "}), "controlType"),
            (json!({"windowHandleHash":"fixture", "controlType":1}), "controlType"),
            (json!({"windowHandleHash":"fixture", "name":""}), "name"),
            (json!({"windowHandleHash":"fixture", "name":" \t "}), "name"),
            (json!({"windowHandleHash":"fixture", "name":false}), "name"),
            (json!({"windowHandleHash":"fixture", "nameExact":""}), "nameExact"),
            (json!({"windowHandleHash":"fixture", "nameExact":" \t "}), "nameExact"),
            (json!({"windowHandleHash":"fixture", "nameExact":null}), "nameExact"),
            (json!({"windowHandleHash":"fixture", "automationId":""}), "automationId"),
            (json!({"windowHandleHash":"fixture", "automationId":" \t "}), "automationId"),
            (json!({"windowHandleHash":"fixture", "automationId":false}), "automationId"),
            (json!({"windowHandleHash":"fixture", "automationId":null}), "automationId"),
            (json!({"windowHandleHash":"fixture", "className":""}), "className"),
            (json!({"windowHandleHash":"fixture", "className":" \t "}), "className"),
            (json!({"windowHandleHash":"fixture", "className":null}), "className"),
            (json!({"windowHandleHash":"fixture", "className":1}), "className"),
            (json!({"windowHandleHash":"fixture", "className":["Button"]}), "className"),
            (json!({"windowHandleHash":"fixture", "name":"Save", "nameExact":"Save"}), "nameExact"),
            (json!({"windowHandleHash":"fixture", "isEnabled":null}), "isEnabled"),
            (json!({"windowHandleHash":"fixture", "isEnabled":"false"}), "isEnabled"),
            (json!({"windowHandleHash":"fixture", "isOffscreen":0}), "isOffscreen"),
            (json!({"windowHandleHash":"fixture", "offset":-1}), "offset"),
            (json!({"windowHandleHash":"fixture", "offset":0.5}), "offset"),
            (json!({"windowHandleHash":"fixture", "offset":1999}), "offset"),
            (json!({"windowHandleHash":"fixture", "limit":0}), "limit"),
            (json!({"windowHandleHash":"fixture", "limit":1.5}), "limit"),
            (json!({"windowHandleHash":"fixture", "limit":51}), "limit"),
            (json!({"windowHandleHash":"fixture", "timeoutMs":49}), "timeoutMs"),
            (json!({"windowHandleHash":"fixture", "timeoutMs":5001}), "timeoutMs"),
        ] {
            let params = json!({"name":"target.list", "arguments":args});
            let response = server.handle(json!(2), "tools/call", &params);
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["error"]["code"], "validation_failed", "{args}");
            assert_eq!(result["evidence"]["inputPath"], format!("$.{field}"), "{args}");
            for flag in ["uiaSearchAttempted", "targetStored", "dispatched"] {
                assert_eq!(result["evidence"][flag], false, "{args}/{flag}");
            }
        }
    }

    #[test]
    fn target_list_workflow_dry_run_validates_scopes_and_accepts_bounded_queries() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let preview = |args: Value| {
            let mut response = server.handle(json!(1), "tools/call", &json!({
                "name":"workflow.run", "arguments":{"dryRun":true, "steps":[
                    {"tool":"target.list", "arguments":args}
                ]}
            }));
            let result = response["result"]["structuredContent"].take();
            assert_eq!(result["evidence"]["stepsRun"], 0, "{result}");
            assert_eq!(result["evidence"]["dispatched"], false);
            result
        };
        let missing = preview(json!({"controlType":"Button"}));
        assert_eq!(missing["error"]["code"], "validation_failed");
        assert_eq!(missing["evidence"]["inputPath"], "$.steps[0].arguments.windowHandleHash");
        let invalid = preview(json!({"windowHandleHash":"fixture", "offset":-1}));
        assert_eq!(invalid["evidence"]["inputPath"], "$.steps[0].arguments.offset");
        let invalid_id = preview(json!({"windowHandleHash":"fixture", "automationId":" \t"}));
        assert_eq!(invalid_id["error"]["code"], "validation_failed");
        assert_eq!(invalid_id["evidence"]["inputPath"], "$.steps[0].arguments.automationId");
        let invalid_class = preview(json!({"windowHandleHash":"fixture", "className":null}));
        assert_eq!(invalid_class["error"]["code"], "validation_failed");
        assert_eq!(invalid_class["evidence"]["inputPath"], "$.steps[0].arguments.className");
        let unknown = preview(json!({"windowHandleHash":"fixture", "isOffscreen":null}));
        assert_eq!(unknown["evidence"]["inputPath"], "$.steps[0].arguments.isOffscreen");
        let conflict = preview(json!({"windowHandleHash":"fixture", "name":"Save", "nameExact":"Save"}));
        assert_eq!(conflict["error"]["code"], "validation_failed");
        assert_eq!(conflict["evidence"]["inputPath"], "$.steps[0].arguments.nameExact");
        for args in [
            json!({"rootTargetId":"container", "nameExact":"Save", "limit":1}),
            json!({"windowHandleHash":"fixture", "className":" bUtToN ", "controlType":"Button", "offset":1, "limit":1}),
            json!({"windowHandleHash":"fixture", "name":" SaV ", "controlType":"Button", "limit":1}),
            json!({"windowHandleHash":"fixture", "nameExact":" Save ", "isEnabled":true}),
            json!({"windowHandleHash":"fixture", "automationId":" SaveCommand ", "nameExact":"Save", "controlType":"Button", "isEnabled":true, "offset":1, "limit":1}),
            json!({"windowHandleHash":"fixture", "isEnabled":false}),
            json!({"windowHandleHash":"fixture", "controlType":"Button", "isEnabled":true, "isOffscreen":false}),
            json!({"windowHandleHash":"fixture", "offset":1998.0}),
            json!({"windowHandleHash":"fixture"}),
            json!({"windowHandleHash":"fixture", "controlType":"bUtToN", "limit":1.0, "timeoutMs":50.0}),
            json!({"windowHandleHash":"fixture", "limit":50, "timeoutMs":5000, "evidenceLevel":"standard"}),
        ] {
            let plan = preview(args);
            assert_eq!(plan["ok"], true, "{plan}");
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn uia_name_exact_is_exported_and_preserves_selector_identity_in_dry_runs() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        let list = server.handle(json!(1), "tools/list", &json!({}));
        let tools = list["result"]["tools"].as_array().unwrap();
        for (name, path) in [
            ("target.resolve", "/then/properties/query"),
            ("automation.step", "/properties/resolve/then/properties/query"),
            // Value equality wraps the existing range, toggle and other state branches.
            ("observe.waitFor", "/then/properties/query"),
            ("observe.waitFor", "/else/then/then/properties/query"),
            ("observe.waitFor", "/else/then/else/properties/query"),
            ("observe.waitFor", "/else/else/then/properties/query"),
            ("observe.waitFor", "/else/else/else/then/properties/query"),
            ("observe.waitFor", "/else/else/else/else/else/then/properties/query"),
            ("observe.waitFor", "/else/else/else/else/else/else/then/properties/query"),
        ] {
            let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
            // Clipboard and DOM waiting wrap the existing native condition branches.
            let path = if name == "observe.waitFor" { format!("/else/else{path}") } else { path.to_owned() };
            let query = tool["inputSchema"].pointer(&path).unwrap();
            let exact = &query["properties"]["nameExact"];
            assert_eq!(exact["type"], "string", "{name}/{path}");
            assert_eq!(exact["pattern"], r"\S", "{name}/{path}");
        }

        let plan_id = |query: Value| {
            let response = server.handle(json!(2), "tools/call", &json!({
                "name":"automation.step", "arguments":{
                    "dryRun":true, "evidenceLevel":"standard", "action":{"type":"preview"},
                    "resolve":{"kind":"uia", "windowHandleHash":"fixture-window", "query":query}
                }
            }));
            let plan = &response["result"]["structuredContent"];
            assert_eq!(plan["ok"], true, "{plan}");
            assert_eq!(plan["evidence"]["stepsRun"], 0);
            plan["data"]["planId"].as_str().unwrap().to_owned()
        };
        let exact = plan_id(json!({"nameExact":"Save"}));
        for other in [
            json!({"name":"Save"}), json!({"nameExact":"save"}),
            json!({"nameExact":" Save"}), json!({"nameExact":"Save "}),
        ] {
            assert_ne!(exact, plan_id(other.clone()), "{other}");
        }
    }

    #[test]
    fn stdio_uia_rejects_unknown_and_blank_selectors_before_workflow_dispatch() {
        let audit_dir = WorkflowAuditDir::new();
        let mut env = audit_dir.runtime_env();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);
        let reject = |name: &str, arguments: &Value, path: &str| {
            let request = json!({
                "jsonrpc":"2.0", "id":1, "method":"tools/call",
                "params":{"name":name, "arguments":arguments}
            });
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(response["result"]["isError"], true, "{arguments}");
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["error"]["code"], "validation_failed", "{arguments}");
            let evidence = &result["evidence"];
            assert_eq!(evidence["inputPath"], path, "{arguments}");
            assert_eq!(evidence["dispatched"], false);
            if matches!(name, "workflow.run" | "automation.step") {
                assert_eq!(evidence["stepsRun"], 0);
            }
        };
        for (field, mut query) in [
            ("nameContains", json!({"nameContains":"Save"})),
            ("name", json!({"name":" \t "})),
            ("nameExact", json!({"nameExact":""})),
            ("nameExact", json!({"nameExact":" \t "})),
            ("nameExact", json!({"nameExact":42})),
            ("nameExact", json!({"name":"Save", "nameExact":"Save"})),
        ] {
            query["windowHandleHash"] = json!("unresolved-uia-selector-fixture");
            let resolve = json!({"kind":"uia", "query":query});
            for (tool, args, prefix) in [
                ("target.resolve", resolve.clone(), ""),
                ("automation.step", json!({"dryRun":true, "resolve":resolve, "action":{"type":"preview"}}), ".resolve"),
                ("observe.waitFor", json!({"condition":"uia_present", "query":query}), ""),
                ("observe.waitFor", json!({"condition":"uia_absent", "query":query}), ""),
                ("observe.waitFor", json!({"condition":"uia_toggle_state", "expectedToggleState":"on", "query":query}), ""),
            ] {
                let field_path = format!("{prefix}.query.{field}");
                reject(tool, &args, &format!("${field_path}"));
                let workflow = json!({"steps":[
                    {"tool":"observe.start", "arguments":{"includeWindowSummary":false}},
                    {"tool":tool, "arguments":args}
                ]});
                reject("workflow.run", &workflow, &format!("$.steps[1].arguments{field_path}"));
            }
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn uia_index_preflight_checks_effective_selectors_before_start_or_dispatch() {
        let audit_dir = WorkflowAuditDir::new();
        let mut env = audit_dir.runtime_env();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "dev-auto".into());
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);
        let call = |tool: &str, args: &Value| {
            let response = server.handle(json!(1), "tools/call", &json!({"name":tool, "arguments":args}));
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["evidence"]["stepsRun"], 0, "{result}");
            assert_eq!(result["evidence"]["dispatched"], false);
            result.clone()
        };
        let mut automation = json!({
            "resolve":{"kind":"uia","windowHandleHash":"fixture","query":{"name":"Save"}},
            "action":{"type":"preview"}, "dryRun":true
        });
        let mut wait = json!({"dryRun":true,"steps":[
            {"tool":"observe.start","arguments":{"includeWindowSummary":false}},
            {"tool":"observe.waitFor","arguments":{"condition":"uia_enabled","windowHandleHash":"fixture","query":{"name":"Save"}}}
        ]});
        for index in [Value::Null, json!("1"), json!(-1), json!(0.5), json!(2.0_f64.powi(usize::BITS as i32))] {
            automation["resolve"]["query"]["index"] = index.clone();
            wait["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{"query":{"name":"Save","index":index}}}]);
            for preview in [true, false] {
                automation["dryRun"] = json!(preview);
                wait["dryRun"] = json!(preview);
                for (result, path) in [
                    (call("automation.step", &automation), "$.resolve.query.index"),
                    (call("workflow.run", &wait), "$.steps[1].arguments.query.index"),
                ] {
                    assert_eq!(result["error"]["code"], "validation_failed", "{result}");
                    assert_eq!(result["evidence"]["inputPath"], path);
                }
            }
        }
        automation["dryRun"] = json!(true);
        wait["dryRun"] = json!(true);
        wait["steps"][1]["arguments"]["query"]["index"] = json!(-1);
        for index in [json!(0), json!(1.0), json!(usize::MAX)] {
            automation["resolve"]["query"]["index"] = index.clone();
            wait["recoveryPatches"][0]["arguments"]["query"]["index"] = index;
            assert_eq!(call("automation.step", &automation)["ok"], true);
            assert_eq!(call("workflow.run", &wait)["ok"], true);
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[cfg(windows)]
    #[test]
    fn stdio_uia_query_index_rejections_preserve_before_search_evidence() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        for level in ["summary", "standard"] {
            for (value, value_type) in [
                (Value::Null, "null"), (json!(true), "boolean"), (json!("1"), "string"),
                (json!([]), "array"), (json!([1]), "array"), (json!({}), "object"),
                (json!(-1), "number"), (json!(0.5), "number"),
                (json!(2.0_f64.powi(usize::BITS as i32)), "number"),
            ] {
                let request = json!({
                    "jsonrpc":"2.0","id":1,"method":"tools/call",
                    "params":{"name":"target.resolve","arguments":{
                        "kind":"uia","query":{
                            "name":"Index fixture","windowHandleHash":"unresolved-index-fixture",
                            "index":value,
                        },"timeoutMs":50,"evidenceLevel":level,
                    }},
                });
                let mut output = Vec::new();
                server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
                let response: Value = serde_json::from_slice(&output).unwrap();
                assert_eq!(response["result"]["isError"], json!(true));
                let failure = &response["result"]["structuredContent"];
                assert_eq!(failure["error"]["code"], json!("validation_failed"), "{value}: {failure}");
                assert_eq!(failure["evidence"]["inputPath"], json!("$.query.index"));
                assert_eq!(failure["evidence"]["requestedIndexType"], json!(value_type));
                if level == "summary" && let Some(items) = value.as_array() {
                    assert!(failure["evidence"].get("requestedIndex").is_none());
                    assert_eq!(failure["evidence"]["requestedIndexCount"], json!(items.len()));
                } else {
                    assert_eq!(failure["evidence"]["requestedIndex"], value);
                }
                assert_eq!(failure["evidence"]["route"], json!("uia"));
                for key in [
                    "uiaInitializationAttempted", "uiaSearchAttempted", "targetResolved",
                    "searchComplete", "observationCompleted", "captureAttempted",
                    "captureProduced", "dispatched", "verified",
                    "minimizedWakeAttempted", "minimizedWakeApplied",
                ] {
                    assert_eq!(failure["evidence"][key], json!(false), "{level}/{value}/{key}");
                }
                assert_eq!(failure["evidence"]["visitedNodes"], json!(0));
                assert_eq!(failure["evidence"]["observationStatus"], json!("unavailable"));
                assert_eq!(failure["evidence"].get("visualChangeObserved"), Some(&Value::Null));
                assert!(failure["evidence"].get("foregroundPreserved").is_some());
                assert!(failure["evidence"].get("cursorPreserved").is_some());
            }
        }
    }

    #[test]
    fn target_resolve_timeout_schema_preserves_integer_bounds_for_both_entry_points() {
        for (name, timeout_path, arguments) in [
            ("target.resolve", "/properties/timeoutMs", json!({"kind":"point"})),
            ("automation.step", "/properties/resolve/properties/timeoutMs",
                json!({"resolve":{"kind":"point"}})),
        ] {
            let tool = wcm_core::tool_by_name(name).unwrap();
            let schema = Value::Object(tool.input_schema.clone());
            let property = schema.pointer(timeout_path).unwrap();
            assert_eq!(property["type"], json!("integer"), "{name}");
            assert_eq!(property["minimum"], json!(50), "{name}");
            assert_eq!(property["maximum"], json!(5000), "{name}");
            assert_eq!(property["default"], json!(800), "{name}");
            assert!(schema_validation::validate_mcp_tool_arguments(&tool, &arguments).is_none());
            for value in [json!(50), json!(50.0), json!(5000), json!(5000.0), json!(800.0)] {
                let mut arguments = arguments.clone();
                let target = if name == "target.resolve" {
                    &mut arguments
                } else {
                    &mut arguments["resolve"]
                };
                target["timeoutMs"] = value;
                assert!(schema_validation::validate_mcp_tool_arguments(&tool, &arguments).is_none());
            }
        }
    }

    #[test]
    fn isolation_integer_schemas_preserve_bounds_defaults_and_integral_json() {
        let tool = wcm_core::tool_by_name("isolation.session").unwrap();
        for (key, min, max, default) in [
            ("ttlMs", 1_000, 600_000, 60_000),
            ("memoryLimitMiB", 128, 1_024, 512),
            ("units", 1, 20, 3),
            ("timeoutMs", 0, 2_000, 1_000),
        ] {
            let property = &tool.input_schema["properties"][key];
            assert_eq!(property["type"], json!("integer"), "{key}");
            assert_eq!(property["minimum"], json!(min), "{key}");
            assert_eq!(property["maximum"], json!(max), "{key}");
            assert_eq!(property["default"], json!(default), "{key}");
            for expected in [min, default, max] {
                for value in [json!(expected), json!(expected as f64)] {
                    let arguments = json!({"action":"inspect",key:value});
                    assert!(schema_validation::validate_mcp_tool_arguments(&tool, &arguments).is_none());
                }
            }
        }
    }

    #[test]
    fn isolation_integer_stdio_rejection_retains_unsubmitted_stages() {
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION".to_string(), "1".to_string());
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);
        for level in ["summary", "standard"] {
            for (key, min, max) in [
                ("ttlMs", 1_000, 600_000), ("memoryLimitMiB", 128, 1_024),
                ("units", 1, 20), ("timeoutMs", 0, 2_000),
            ] {
                for value in [
                    json!(min as f64 + 0.5), Value::Null, json!(true), json!("1"),
                    json!([]), json!({}), json!(-1), json!(max + 1), json!(u64::MAX),
                ] {
                    let arguments = json!({"action":"inspect",key:value,"evidenceLevel":level});
                    let request = json!({
                        "jsonrpc":"2.0","id":1,"method":"tools/call",
                        "params":{"name":"isolation.session","arguments":arguments},
                    });
                    let mut output = Vec::new();
                    server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
                    let response: Value = serde_json::from_slice(&output).unwrap();
                    assert_eq!(response["result"]["isError"], json!(true), "{key}/{value}");
                    let failure = &response["result"]["structuredContent"];
                    assert_eq!(failure["error"]["code"], json!("validation_failed"));
                    assert_eq!(failure["evidence"]["inputPath"], json!(format!("$.{key}")));
                    assert_eq!(failure["evidence"]["route"], json!("none"));
                    for field in [
                        "requestSubmitted", "requestExecutionStarted", "captureAttempted",
                        "captureProduced", "minimizedWakeAttempted", "minimizedWakeApplied",
                        "dispatched", "verified",
                    ] {
                        assert_eq!(failure["evidence"][field], json!(false), "{key}/{value}/{field}");
                    }
                    assert_eq!(failure["evidence"]["dispatchPrimitiveAttempts"], json!(0));
                    assert_eq!(failure["evidence"]["dispatchPrimitiveAcknowledgements"], json!(0));
                    assert_eq!(failure["evidence"]["visualChangeObserved"], Value::Null);
                }
            }
        }
        #[cfg(windows)]
        {
            let idle = runtime.run_tool("isolation.session", &json!({"action":"inspect"}));
            assert_eq!(idle["data"]["managerStarted"], json!(false));
        }
    }

    #[test]
    fn uia_search_timing_survives_summary_and_standard_failure_formatting() {
        let tool = wcm_core::tool_by_name("target.resolve").unwrap();
        let timing = json!({
            "budgetMs":50,"rootResolutionMs":60,"walkerInitializationMs":0,
            "traversalMs":0,"elapsedMs":60,"budgetExpiredBeforeTraversal":true,
            "scope":"synthetic",
        });
        let raw = wcm_core::failure(
            &tool, wcm_core::now_ms(), "timeout", "Synthetic bounded search.",
            "Inspect the retained search budget.",
            json!({"route":"uia","uiaSearchTiming":timing,"uiaFailureStage":"root_resolution","observationCompleted":false,
                "observationStatus":"incomplete","verified":false})
                .as_object().cloned().unwrap(),
            true,
        );
        for level in ["summary", "standard"] {
            let formatted = wcm_core::apply_evidence_level(raw.clone(), Some(level), None);
            assert_eq!(formatted["error"]["code"], json!("timeout"));
            assert_eq!(formatted["evidence"]["uiaFailureStage"], "root_resolution");
            assert_eq!(formatted["evidence"]["uiaSearchTiming"], timing);
            assert_eq!(formatted["evidence"]["observationCompleted"], json!(false));
            assert_eq!(formatted["evidence"]["observationStatus"], json!("incomplete"));
            assert_eq!(formatted["evidence"]["verified"], json!(false));
        }
    }

    #[test]
    fn stdio_target_resolve_timeout_rejection_retains_non_resolution_evidence() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        for level in ["summary", "standard"] {
            for name in ["target.resolve", "automation.step"] {
                for value in [
                    json!(50.5), Value::Null, json!(true), json!("50"),
                    json!([]), json!({}), json!(49), json!(5001), json!(u64::MAX),
                ] {
                    let resolve = json!({
                        "kind":"point","bounds":{"left":0,"top":0,"width":1,"height":1},
                        "timeoutMs":value,
                    });
                    let mut arguments = if name == "target.resolve" {
                        resolve
                    } else {
                        json!({"resolve":resolve,"action":{"type":"preview"}})
                    };
                    arguments["evidenceLevel"] = json!(level);
                    let request = json!({
                        "jsonrpc":"2.0","id":1,"method":"tools/call",
                        "params":{"name":name,"arguments":arguments},
                    });
                    let mut output = Vec::new();
                    server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
                    let response: Value = serde_json::from_slice(&output).unwrap();
                    assert_eq!(response["result"]["isError"], json!(true), "{name}/{value}");
                    let failure = &response["result"]["structuredContent"];
                    assert_eq!(failure["error"]["code"], json!("validation_failed"));
                    let path = if name == "target.resolve" { "$.timeoutMs" } else { "$.resolve.timeoutMs" };
                    assert_eq!(failure["evidence"]["inputPath"], json!(path), "{name}/{value}");
                    assert_eq!(failure["evidence"]["route"], json!("none"));
                    for key in [
                        "resolverAttempted", "targetResolved", "targetStored",
                        "uiaInitializationAttempted", "uiaSearchAttempted",
                        "templatePngReadAttempted", "templatePngDecodeAttempted",
                        "templatePngValidationAttempted", "captureAttempted", "captureProduced",
                        "minimizedWakeAttempted", "minimizedWakeApplied", "dispatched", "verified",
                    ] {
                        assert_eq!(failure["evidence"][key], json!(false), "{name}/{level}/{value}/{key}");
                    }
                    assert_eq!(failure["evidence"].get("visualChangeObserved"), Some(&Value::Null));
                    assert!(failure.get("data").is_none());
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn stdio_target_resolve_timeout_keeps_normalized_budget_and_route_scope() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        for level in ["summary", "standard"] {
            for kind in ["uia", "point", "window-region"] {
                for (value, expected) in [
                    (Some(json!(50.0)), 50), (Some(json!(5000.0)), 5000), (None, 800),
                ] {
                    let mut arguments = json!({
                        "kind":kind,"bounds":{"left":0,"top":0,"width":1,"height":1},
                        "query":{"windowHandleHash":"unresolved-budget-fixture","name":"Budget fixture"},
                        "evidenceLevel":level,
                    });
                    if let Some(value) = value {
                        arguments["timeoutMs"] = value;
                    }
                    let request = json!({
                        "jsonrpc":"2.0","id":1,"method":"tools/call",
                        "params":{"name":"target.resolve","arguments":arguments},
                    });
                    let mut output = Vec::new();
                    server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
                    let response: Value = serde_json::from_slice(&output).unwrap();
                    let content = &response["result"]["structuredContent"];
                    let expected_ok = kind != "uia";
                    assert_eq!(content["ok"], json!(expected_ok), "{content}");
                    if !expected_ok {
                        assert_eq!(content["error"]["code"], json!("target_not_found"));
                    }
                    for section in if level == "standard" && expected_ok { vec!["data","evidence"] } else { vec!["evidence"] } {
                        assert_eq!(content[section]["timeoutMs"], json!(expected), "{content}");
                        assert_eq!(content[section]["timeoutScope"], json!(
                            if kind == "uia" { "uia_search" } else { "not_applied" }
                        ));
                    }
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn stdio_uia_query_index_preserves_integral_values_in_lookup_failure_evidence() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        for level in ["summary", "standard"] {
            for (value, expected) in [
                (json!(0), 0), (json!(0.0), 0),
                (json!(1), 1), (json!(1.0), 1), (json!(1999.0), 1999),
            ] {
                let request = json!({
                    "jsonrpc":"2.0","id":1,"method":"tools/call",
                    "params":{"name":"target.resolve","arguments":{
                        "kind":"uia","query":{
                            "name":"Index fixture","windowHandleHash":"unresolved-index-fixture",
                            "index":value,
                        },"timeoutMs":50,"evidenceLevel":level,
                    }},
                });
                let mut output = Vec::new();
                server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
                let response: Value = serde_json::from_slice(&output).unwrap();
                let failure = &response["result"]["structuredContent"];
                assert_eq!(failure["error"]["code"], json!("target_not_found"), "{failure}");
                assert_eq!(failure["evidence"]["requestedIndex"], json!(expected));
                assert_eq!(failure["evidence"]["observationCompleted"], json!(false));
                assert_eq!(failure["evidence"]["observationStatus"], json!("unavailable"));
                assert_eq!(failure["evidence"]["route"], json!("uia"));
                assert!(failure.get("targetId").is_none());
            }
        }
    }

    #[test]
    fn observation_list_preserves_summary_ids_and_rejects_invalid_pages_before_dispatch() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        let start = server.handle(json!(1), "tools/call", &json!({
            "name":"observe.start", "arguments":{"includeWindowSummary":false, "evidenceLevel":"standard"}
        }));
        let id = start["result"]["structuredContent"]["data"]["sessionId"].as_str().unwrap();
        let request = json!({"jsonrpc":"2.0", "id":2, "method":"tools/call",
            "params":{"name":"observe.list", "arguments":{}}});
        let mut output = Vec::new();
        server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
        let response: Value = serde_json::from_slice(&output).unwrap();
        let result = &response["result"]["structuredContent"];
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(result["summary"]["sessions"][id]["state"], "unexpired");
        assert_eq!(result["summary"]["sessions"][id]["nativeSubscriptionRetained"], false);
        assert_eq!(result["evidence"]["sessionRegistryRead"], true);
        for args in [json!({"limit":0}), json!({"limit":65}), json!({"limit":1.5}),
            json!({"offset":-1}), json!({"offset":129}), json!({"offset":null}), json!({"unknown":true})] {
            let response = server.handle(json!(3), "tools/call", &json!({"name":"observe.list", "arguments":args}));
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["error"]["code"], "validation_failed", "{args}");
            assert_eq!(result["evidence"]["sessionRegistryRead"], false);
            for flag in ["liveReadAttempted", "nativeEventBufferDrained", "nativeCleanupAttempted",
                "ttlExtended", "captureAttempted", "dispatched", "verified"] {
                assert_eq!(result["evidence"][flag], false, "{flag}/{result}");
            }
        }
        let stop = server.handle(json!(4), "tools/call", &json!({"name":"observe.stop", "arguments":{"sessionId":id}}));
        assert_eq!(stop["result"]["structuredContent"]["ok"], true);
    }

    #[test]
    fn observation_list_workflow_preview_checks_pages_without_reading_registry() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        for (args, valid) in [(json!({}), true), (json!({"limit":64.0,"offset":128.0}), true),
            (json!({"limit":0}), false), (json!({"offset":129}), false)] {
            let response = server.handle(json!(1), "tools/call", &json!({
                "name":"workflow.run", "arguments":{"dryRun":true,"steps":[
                    {"tool":"observe.list", "arguments":args}
                ]}
            }));
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["ok"], valid, "{result}");
            assert_eq!(result["evidence"]["stepsRun"], 0);
            assert_eq!(result["evidence"]["dispatched"], false);
            if !valid { assert_eq!(result["error"]["code"], "validation_failed"); }
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn observation_start_schema_preserves_integer_ttl_bounds() {
        let tool = wcm_core::tool_by_name("observe.start").unwrap();
        let property = &tool.input_schema["properties"]["ttlMs"];
        assert_eq!(property["type"], json!("integer"));
        assert_eq!(property["minimum"], json!(1000));
        assert_eq!(property["maximum"], json!(1800000));
        assert_eq!(property["default"], json!(300000));
        for value in [json!(1000), json!(1000.0), json!(37500.0), json!(1800000), json!(1800000.0)] {
            let args = json!({"ttlMs": value, "includeWindowSummary": false});
            assert!(schema_validation::validate_mcp_tool_arguments(&tool, &args).is_none(), "{value}");
        }
        for (value, reason) in [
            (Value::Null, "type"), (json!(true), "type"), (json!("1000"), "type"),
            (json!(1000.5), "type"), (json!(999), "minimum"),
            (json!(1800001), "maximum"),
        ] {
            let args = json!({"ttlMs": value, "includeWindowSummary": false});
            let issue = schema_validation::validate_mcp_tool_arguments(&tool, &args).unwrap();
            assert_eq!(issue.path, "$.ttlMs");
            assert_eq!(issue.reason, reason);
        }
    }

    #[test]
    fn observation_start_schema_preserves_request_key_length_bounds() {
        let tool = wcm_core::tool_by_name("observe.start").unwrap();
        let property = &tool.input_schema["properties"]["requestKey"];
        assert_eq!(property["type"], json!("string"));
        assert_eq!(property["minLength"], json!(1));
        assert_eq!(property["maxLength"], json!(128));
        assert_eq!(property["pattern"], json!(r"\S"));

        assert!(schema_validation::validate_mcp_tool_arguments(
            &tool,
            &json!({"includeWindowSummary": false}),
        )
        .is_none());
        for request_key in [
            "x".to_string(),
            "x".repeat(128),
            "键".repeat(128),
        ] {
            let args = json!({"requestKey": request_key});
            assert!(
                schema_validation::validate_mcp_tool_arguments(&tool, &args).is_none(),
                "{args}"
            );
        }
        for (request_key, reason) in [
            (Value::Null, "type"),
            (json!(true), "type"),
            (json!(""), "minLength"),
            (json!(" "), "pattern"),
            (json!("x".repeat(129)), "maxLength"),
            (json!("键".repeat(129)), "maxLength"),
        ] {
            let args = json!({"requestKey": request_key});
            let issue = schema_validation::validate_mcp_tool_arguments(&tool, &args).unwrap();
            assert_eq!(issue.path, "$.requestKey");
            assert_eq!(issue.reason, reason);
        }
    }

    #[test]
    fn stdio_observation_start_ttl_rejection_retains_non_creation_evidence() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        for value in [
            Value::Null, json!(true), json!("1000"), json!(1000.5),
            json!(999), json!(1800001), json!(u64::MAX),
        ] {
            let request = json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "observe.start", "arguments": {
                    "ttlMs": value, "includeWindowSummary": true, "includeUiaEvents": true,
                    "windowHandleHash": "must-not-be-used", "evidenceLevel": "standard",
                }},
            });
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            let failure = &response["result"]["structuredContent"];
            assert_eq!(failure["error"]["code"], json!("validation_failed"), "{value}");
            assert_eq!(failure["evidence"]["inputPath"], json!("$.ttlMs"));
            for key in [
                "sessionStored", "windowEnumerationAttempted", "nativeUiaSubscriptionAttempted",
                "captureAttempted", "captureProduced", "dispatched", "verified",
            ] {
                assert_eq!(failure["evidence"][key], json!(false), "{value}/{key}");
            }
        }
        for value in [json!(1000), json!(1000.0)] {
            let request = json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "observe.start", "arguments": {
                    "ttlMs": value, "includeWindowSummary": false, "includeUiaEvents": false,
                    "evidenceLevel": "standard",
                }},
            });
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            let started = &response["result"]["structuredContent"];
            assert_eq!(started["ok"], json!(true), "{started}");
            assert_eq!(started["data"]["ttlMs"], json!(1000));
            let session_id = started["data"]["sessionId"].as_str().unwrap();
            let stopped = runtime.run_tool("observe.stop", &json!({"sessionId": session_id}));
            assert_eq!(stopped["data"]["stopped"], json!(true));
        }
    }

    #[test]
    fn stdio_wait_rejects_fractional_integer_settings_before_runtime() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        let wait = wcm_core::list_mcp_tool_definitions(&RuntimeEnv::new())
            .into_iter().find(|tool| tool.name == "observe.waitFor").unwrap();
        for (name, minimum, maximum) in [
            ("timeoutMs", 50, 30000),
            ("intervalMs", 50, 2000),
            ("eventFallbackMs", 50, 10000),
            ("channelThreshold", 1, 255),
        ] {
            assert_eq!(wait.input_schema["properties"][name]["type"], json!("integer"));
            for value in [json!(minimum), json!(maximum), json!(minimum as f64), json!(maximum as f64)] {
                let mut arguments = json!({"condition":"frame_changed"}).as_object().cloned().unwrap();
                arguments.insert(name.to_string(), value);
                assert!(schema_validation::validate_mcp_tool_arguments(&wait, &Value::Object(arguments)).is_none());
            }
            let mut arguments = json!({"condition":"frame_changed"}).as_object().cloned().unwrap();
            arguments.insert(name.to_string(), json!(minimum as f64 + 0.5));
            let request = json!({
                "jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"observe.waitFor","arguments":arguments},
            });
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(response["result"]["isError"], json!(true));
            let failure = &response["result"]["structuredContent"];
            assert_eq!(failure["error"]["code"], json!("validation_failed"));
            assert_eq!(failure["evidence"]["inputPath"], json!(format!("$.{name}")));
            assert_eq!(failure["evidence"]["captureAttempted"], json!(false));
            assert_eq!(failure["evidence"]["dispatched"], json!(false));
        }
    }

    #[test]
    fn scroll_into_view_schema_and_stdio_reject_non_semantic_routes_before_dispatch() {
        let tool = wcm_core::tool_by_name("action.interact").unwrap();
        assert!(tool.input_schema["properties"]["action"]["enum"].as_array().unwrap().contains(&json!("scrollIntoView")));
        let valid = json!({"action":"scrollIntoView", "targetId":"resolved-item", "executionMode":"semantic"});
        assert!(schema_validation::validate_mcp_tool_arguments(&tool, &valid).is_none());
        for mode in ["background", "intrusive"] {
            let runtime = Runtime::new(RuntimeEnv::new());
            let server = Server::new(&runtime);
            let request = json!({
                "jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"action.interact","arguments":{
                    "action":"scrollIntoView","executionMode":mode,"windowHandleHash":"not-a-window"
                }}
            });
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(response["result"]["isError"], true);
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["error"]["code"], "validation_failed", "{result}");
            assert_eq!(result["evidence"]["dispatched"], false);
            assert_eq!(result["evidence"]["fallbackAttempted"], false);
        }
    }

    #[test]
    fn action_interact_integer_schema_preserves_bounds_and_accepts_integral_floats() {
        let interact = wcm_core::tool_by_name("action.interact").unwrap();
        for (name, minimum, maximum) in INTERACT_INTEGER_BOUNDS {
            let property = &interact.input_schema["properties"][name];
            assert_eq!(property["type"], json!("integer"), "{name}");
            assert_eq!(property["minimum"], json!(minimum), "{name}");
            assert_eq!(property["maximum"], json!(maximum), "{name}");
            for value in [
                json!(minimum), json!(maximum),
                json!(minimum as f64), json!(maximum as f64),
            ] {
                let mut arguments = json!({ "action": "scroll" });
                arguments[name] = value;
                assert!(
                    schema_validation::validate_mcp_tool_arguments(&interact, &arguments).is_none(),
                    "{name}: {arguments}",
                );
            }
            for (value, reason) in [
                (json!(minimum as f64 + 0.5), "type"),
                (Value::Null, "type"),
                (json!(true), "type"),
                (json!("1"), "type"),
                (json!([]), "type"),
                (json!({}), "type"),
                (json!(minimum - 1), "minimum"),
                (json!(maximum + 1), "maximum"),
                (json!((minimum - 1) as f64), "minimum"),
                (json!((maximum + 1) as f64), "maximum"),
            ] {
                let mut arguments = json!({ "action": "scroll" });
                arguments[name] = value;
                let issue = schema_validation::validate_mcp_tool_arguments(&interact, &arguments).unwrap();
                assert_eq!(issue.path, format!("$.{name}"), "{arguments}");
                assert_eq!(issue.reason, reason, "{arguments}");
            }
        }
        let integral_arguments = json!({
            "action": "drag", "x": 0.0, "y": -1.0, "toX": -10.0, "toY": 20.0,
            "deltaX": 0.0, "deltaY": 0.0, "durationMs": 0.0, "steps": 10.0,
            "timeoutMs": 50.0, "verifyDelayMs": 80.0,
        });
        assert!(
            schema_validation::validate_mcp_tool_arguments(&interact, &integral_arguments).is_none(),
        );
    }

    #[test]
    fn stdio_action_interact_rejects_invalid_integer_arguments_before_runtime() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        let mut cases = Vec::new();
        for (name, minimum, maximum) in INTERACT_INTEGER_BOUNDS {
            for (value, reason) in [
                (json!(minimum as f64 + 0.5), "type"),
                (Value::Null, "type"),
                (json!(true), "type"),
                (json!("1"), "type"),
                (json!(minimum - 1), "minimum"),
                (json!(maximum + 1), "maximum"),
            ] {
                cases.push((name, value, reason));
            }
        }
        cases.extend([
            ("unexpectedField", json!(1), "additionalProperties"),
            ("minimizedStrategy", json!("activate"), "enum"),
            ("verifyVisualChange", json!("true"), "type"),
        ]);
        for (index, (name, value, reason)) in cases.into_iter().enumerate() {
            let mut arguments = json!({
                "action": "scroll", "executionMode": "background", "windowHandleHash": "not-a-window",
                "coordSpace": "screen", "x": 1, "y": 2, "deltaY": -120,
                "minimizedStrategy": "background_wake", "verifyVisualChange": true,
                "evidenceLevel": "standard",
            });
            arguments[name] = value;
            let request = json!({
                "jsonrpc": "2.0", "id": index, "method": "tools/call",
                "params": { "name": "action.interact", "arguments": arguments },
            });
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(response["id"], json!(index));
            assert_eq!(response["result"]["isError"], json!(true), "{name}");
            let failure = &response["result"]["structuredContent"];
            assert_eq!(failure["ok"], json!(false), "{name}");
            assert_eq!(failure["error"]["code"], json!("validation_failed"), "{name}");
            let evidence = failure["evidence"].as_object().unwrap();
            assert_eq!(evidence["requestedTool"], json!("action.interact"), "{name}");
            assert_eq!(evidence["inputPath"], json!(format!("$.{name}")), "{name}");
            assert_eq!(evidence["validationReason"], json!(reason), "{name}");
            assert_interaction_not_started(evidence, name);
        }
    }

    fn assert_interaction_not_started(evidence: &wcm_core::JsonObject, case: &str) {
        assert_eq!(evidence["route"], "none", "{case}");
        assert_eq!(evidence["dispatchStage"], "before_dispatch", "{case}");
        assert_eq!(evidence["captureRoute"], "none", "{case}");
        for key in [
            "dispatched", "partialDispatchPossible", "fallbackAttempted", "verified",
            "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
            "captureOutputDelivered", "printWindowFallbackAttempted", "captureReliable",
        ] {
            assert_eq!(evidence[key], false, "{case}/{key}");
        }
        for key in ["dispatchPrimitiveAttempts", "dispatchPrimitiveAcknowledgements"] {
            assert_eq!(evidence[key], 0, "{case}/{key}");
        }
        assert_eq!(evidence["visualChangeObserved"], Value::Null, "{case}");
    }

    #[test]
    fn intrusive_click_rejects_other_buttons_and_non_screen_points_before_approval() {
        let runtime = Runtime::new(RuntimeEnv::new());
        for route in ["dom", "uia"] {
            let target = json!({"route":route, "bounds":{"left":5, "top":7, "width":16, "height":12}});
            runtime.set_target(route.to_string(), target.as_object().unwrap().clone());
        }
        let server = Server::new(&runtime);
        // No acknowledgement: supported requests must stop at the ordinary approval gate.
        let call = |mut args: Value| {
            args["action"] = json!("click");
            args["executionMode"] = json!("intrusive");
            let params = json!({"name":"action.interact", "arguments":args});
            let response = server.handle(json!(1), "tools/call", &params);
            assert_eq!(response["result"]["isError"], true);
            let result = &response["result"]["structuredContent"];
            assert_interaction_not_started(result["evidence"].as_object().unwrap(), "intrusive click");
            result.clone()
        };
        for (args, path) in [
            (json!({"x":10,"y":20,"button":"right"}), "$.button"),
            (json!({"targetId":"uia","button":"middle"}), "$.button"),
            (json!({"x":10,"y":20,"coordSpace":"client"}), "$.coordSpace"),
            (json!({"targetId":"dom"}), "$.x"),
            (json!({"targetId":"dom","x":10}), "$.y"),
        ] {
            let result = call(args);
            assert_eq!(result["error"]["code"], "validation_failed", "{path}");
            assert_eq!(result["evidence"]["inputPath"], path);
            assert!(result["evidence"].get("recoverySummary").is_none());
        }
        for args in [
            json!({"targetId":"uia"}),
            json!({"targetId":"dom", "x":-10, "y":15, "button":"left", "coordSpace":"screen"}),
        ] {
            assert_eq!(call(args)["error"]["code"], "intrusive_ack_required");
        }
    }

    #[test]
    fn intrusive_impact_suggestion_in_a_step_summary_matches_the_mcp_schema() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let tool = wcm_core::tool_by_name("action.interact").unwrap();
        let mut args = json!({
            "action":"typeText", "text":"sample", "executionMode":"intrusive",
            "acknowledgeIntrusive":true, "reason":"fixture"
        });
        // Exercise the permission check and schema only, never the input provider.
        let blocked = runtime.intrusive_action_preflight(&tool, 0, args.as_object().unwrap()).unwrap();
        let evidence = json!({"stepReceipts":{"0":{"result":blocked}}});
        let summary = wcm_core::result::summarize_evidence(Some(&evidence));
        let recovery = &summary["stepReceipts"]["0"]["result"]["evidence"]["recoverySummary"];
        assert_eq!(recovery["retryable"], false);
        args["expectedImpact"] = recovery["nextInputValue"].clone();
        assert_eq!(args["expectedImpact"], json!(["keyboardInput"]));
        assert!(schema_validation::validate_mcp_tool_arguments(&tool, &args).is_none());
    }

    #[test]
    fn intrusive_hotkey_stdio_valid_chords_stop_at_the_acknowledgement_gate() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        for chord in [json!({"keys":["Ctrl","A"]}), json!({"combo":"Ctrl+Shift+S"})] {
            let mut args = chord;
            args["action"] = json!("hotkey");
            args["executionMode"] = json!("intrusive");
            args["evidenceLevel"] = json!("standard");
            // Never provide acknowledgement: even a regression cannot authorize system input.
            let request = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
                "params":{"name":"action.interact", "arguments":args}});
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(response["result"]["isError"], true);
            let blocked = &response["result"]["structuredContent"];
            assert_eq!(blocked["error"]["code"], "intrusive_ack_required");
            let evidence = blocked["evidence"].as_object().unwrap();
            assert_eq!(evidence["requiredImpact"], "keyboardInput");
            assert_eq!(evidence["recoverySummary"]["nextInputPath"], "acknowledgeIntrusive");
            assert_eq!(evidence["executionSummary"]["stepsRun"], 0);
            assert_interaction_not_started(evidence, "unacknowledged intrusive hotkey");
        }
    }

    #[test]
    fn intrusive_hotkey_stdio_bad_chords_fail_validation_before_approval_or_dispatch() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        for (mut args, path) in [
            (json!({"keys":["A"]}), "$.keys"),
            (json!({"keys":["A","Ctrl"]}), "$.keys"),
            (json!({"keys":["Ctrl","Shift"]}), "$.keys"),
            (json!({"keys":["Ctrl","RCtrl","A"]}), "$.keys"),
            (json!({"keys":["Ctrl","unsupported"]}), "$.keys"),
            (json!({"keys":["Ctrl","A"],"combo":"Ctrl+A"}), "$.keys"),
            (json!({"combo":"Ctrl++A"}), "$.combo"),
            (json!({"combo":"Ctrl+A+B"}), "$.combo"),
            (json!({}), "$.combo"),
        ] {
            args["action"] = json!("hotkey");
            args["executionMode"] = json!("intrusive");
            args["evidenceLevel"] = json!("standard");
            let request = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
                "params":{"name":"action.interact", "arguments":args}});
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(response["result"]["isError"], true);
            let rejected = &response["result"]["structuredContent"];
            assert_eq!(rejected["error"]["code"], "validation_failed", "{args}");
            let evidence = rejected["evidence"].as_object().unwrap();
            assert_eq!(evidence["inputPath"], path, "{args}");
            assert_interaction_not_started(evidence, "invalid intrusive hotkey");
            assert!(evidence.get("recoverySummary").is_none());
        }
    }

    #[test]
    fn intrusive_hotkey_impact_suggestion_and_authorization_remain_schema_compatible() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let tool = wcm_core::tool_by_name("action.interact").unwrap();
        for chord in [json!({"keys":["Ctrl","A"]}), json!({"combo":"Ctrl+Shift+S"})] {
            let mut args = chord;
            args["action"] = json!("hotkey");
            args["executionMode"] = json!("intrusive");
            args["acknowledgeIntrusive"] = json!(true);
            args["reason"] = json!("synthetic permission-check fixture");
            // Only call the permission checker, never run_tool or the MCP dispatcher.
            let blocked = runtime.intrusive_action_preflight(&tool, 0, args.as_object().unwrap()).unwrap();
            assert_eq!(blocked["error"]["code"], "intrusive_ack_required");
            assert_eq!(blocked["evidence"]["requiredImpact"], "keyboardInput");
            assert_eq!(blocked["evidence"]["recoverySummary"]["nextInputPath"], "expectedImpact");
            assert_eq!(blocked["evidence"]["recoverySummary"]["nextInputValue"], json!(["keyboardInput"]));
            assert_interaction_not_started(blocked["evidence"].as_object().unwrap(), "missing hotkey impact");
            args["expectedImpact"] = json!(["pointerClicked"]);
            let wrong = runtime.intrusive_action_preflight(&tool, 0, args.as_object().unwrap()).unwrap();
            assert_eq!(wrong["evidence"]["requiredImpact"], "keyboardInput");
            assert_eq!(wrong["evidence"]["recoverySummary"]["nextInputFeasible"], false);
            assert_interaction_not_started(wrong["evidence"].as_object().unwrap(), "incorrect hotkey impact");
            args["expectedImpact"] = blocked["evidence"]["recoverySummary"]["nextInputValue"].clone();
            assert!(schema_validation::validate_mcp_tool_arguments(&tool, &args).is_none());
            assert!(runtime.intrusive_action_preflight(&tool, 0, args.as_object().unwrap()).is_none());
        }
    }

    #[test]
    fn action_interact_intrusive_preflight_preserves_block_reason_and_dispatch_state() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        let mut args = json!({"executionMode": "intrusive", "action": "click", "x": 10, "y": 20});
        let params = json!({"name": "action.interact", "arguments": args});
        let response = server.handle(json!(1), "tools/call", &params);
        let blocked = &response["result"]["structuredContent"];
        assert_eq!(blocked["error"]["code"], "intrusive_ack_required");
        let evidence = blocked["evidence"].as_object().unwrap();
        assert_eq!(evidence["planSummary"]["willExecute"], false);
        assert_eq!(evidence["executionSummary"]["stepsRun"], 0);
        assert_eq!(evidence["risk"], "intrusive");
        assert_eq!(evidence["requiredImpact"], "pointerClicked");
        assert_interaction_not_started(evidence, "missing acknowledgement");

        // Direct runtime callers do not go through the MCP schema validator.
        args["acknowledgeIntrusive"] = json!("yes");
        let invalid = runtime.run_tool("action.interact", &args);
        assert_eq!(invalid["error"]["code"], "validation_failed");
        let evidence = invalid["evidence"].as_object().unwrap();
        assert_eq!(evidence["inputPath"], "$.acknowledgeIntrusive");
        assert_interaction_not_started(evidence, "invalid acknowledgement");
    }

    #[cfg(windows)]
    #[test]
    fn stdio_action_interact_integral_floats_reach_screen_wheel_preflight_without_dispatch() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        let request = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {
                "name": "action.interact",
                "arguments": {
                    "action": "scroll", "executionMode": "background", "windowHandleHash": "not-a-window",
                    "coordSpace": "screen", "x": 40000.0, "y": -40000.0, "deltaY": -120.0,
                    "minimizedStrategy": "background_wake", "verifyVisualChange": true,
                    "evidenceLevel": "standard",
                },
            },
        });
        let mut output = Vec::new();
        server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
        let response: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(response["result"]["isError"], json!(true));
        let failure = &response["result"]["structuredContent"];
        assert_eq!(failure["ok"], json!(false));
        assert_eq!(failure["error"]["code"], json!("validation_failed"));
        let evidence = failure["evidence"].as_object().unwrap();
        assert_eq!(evidence["route"], json!("win32-bg-message"));
        assert_eq!(evidence["degradedReason"], json!("message_coordinate_out_of_range"));
        assert_eq!(evidence["messagePoint"], json!({ "x": 40000, "y": -40000 }));
        assert_eq!(evidence["messageCoordSpace"], json!("screen"));
        for key in ["dispatched", "minimizedWakeAttempted", "verified"] {
            assert_eq!(evidence[key], json!(false), "{key}");
        }
        for key in ["dispatchPrimitiveAttempts", "dispatchPrimitiveAcknowledgements"] {
            assert_eq!(evidence[key], json!(0), "{key}");
        }
        for key in ["windowMinimizedBefore", "windowMinimizedAfter", "windowStateChanged", "wokeFromMinimized"] {
            assert_eq!(evidence[key], Value::Null, "{key}");
        }
        let verification = evidence["verification"].as_object().unwrap();
        assert_eq!(verification["status"], json!("not_performed"));
        assert_eq!(verification["visualChangeObserved"], Value::Null);
        assert!(!verification.contains_key("beforeCapture"));
    }

    #[test]
    fn observe_events_schema_preserves_integer_pagination_bounds() {
        let tool = wcm_core::tool_by_name("observe.events").unwrap();
        for (field, minimum, maximum, default) in [
            ("cursor", 0, None, 0), ("limit", 1, Some(100), 25),
        ] {
            let property = &tool.input_schema["properties"][field];
            assert_eq!(property["type"], json!("integer"));
            assert_eq!(property["minimum"], json!(minimum));
            assert_eq!(property["default"], json!(default));
            if let Some(maximum) = maximum {
                assert_eq!(property["maximum"], json!(maximum));
            } else {
                assert!(property.get("maximum").is_none());
            }
            for value in [json!(minimum), json!(minimum as f64), json!(100), json!(100.0)] {
                let mut args = json!({ "sessionId": "test" });
                args[field] = value;
                assert!(schema_validation::validate_mcp_tool_arguments(&tool, &args).is_none(), "{args}");
            }
            for (value, reason) in [
                (Value::Null, "type"), (json!(true), "type"), (json!("1"), "type"),
                (json!(minimum as f64 + 0.5), "type"), (json!(minimum - 1), "minimum"),
            ] {
                let mut args = json!({ "sessionId": "test" });
                args[field] = value;
                let issue = schema_validation::validate_mcp_tool_arguments(&tool, &args).unwrap();
                assert_eq!(issue.path, format!("$.{field}"));
                assert_eq!(issue.reason, reason);
            }
        }
        let invalid_limit = json!({ "sessionId": "test", "limit": 101 });
        assert_eq!(
            schema_validation::validate_mcp_tool_arguments(&tool, &invalid_limit).unwrap().reason,
            "maximum",
        );
    }

    #[test]
    fn stdio_observe_events_rejects_invalid_pagination_before_runtime() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        for (field, value) in [
            ("cursor", json!(0.5)), ("cursor", Value::Null), ("cursor", json!(-1)),
            ("limit", json!(1.5)), ("limit", Value::Null), ("limit", json!(0)), ("limit", json!(101)),
        ] {
            let mut args = json!({ "sessionId": "must-not-be-read", "refresh": true, "evidenceLevel": "standard" });
            args[field] = value;
            let request = json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "observe.events", "arguments": args },
            });
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(response["result"]["isError"], json!(true));
            let failure = &response["result"]["structuredContent"];
            assert_eq!(failure["error"]["code"], json!("validation_failed"));
            assert_eq!(failure["evidence"]["inputPath"], json!(format!("$.{field}")));
            for key in [
                "windowRefreshApplied", "nativeEventBufferDrained", "captureAttempted",
                "captureProduced", "dispatched", "verified",
            ] {
                assert_eq!(failure["evidence"][key], json!(false), "{field}/{key}");
            }
        }
        for value in [json!(1), json!(1.0)] {
            let request = json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "observe.events", "arguments": {
                    "sessionId": "missing-session", "cursor": value, "limit": value, "refresh": false,
                } },
            });
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(response["result"]["structuredContent"]["error"]["code"], json!("target_not_found"));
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
    fn stdio_rejects_invalid_envelopes_and_recovers_without_answering_notifications_or_replies() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let input = [
            json!(null),
            json!({}),
            json!({"id": 1, "method": "ping"}),
            json!({"jsonrpc": "1.0", "id": 2, "method": "tools/call", "params": {"name": "health"}}),
            json!({"jsonrpc": "2.0", "id": 3, "method": false}),
            json!({"jsonrpc": "2.0", "id": 4, "method": "ping", "result": {}}),
            json!({"jsonrpc": "2.0", "id": null, "method": "ping"}),
            json!({"jsonrpc": "2.0", "id": {}, "method": "ping"}),
            json!({"jsonrpc": "2.0", "id": 1.5, "method": "ping"}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 4, "result": {}}),
            json!({"jsonrpc": "2.0", "id": 5, "error": {"code": -32601, "message": "Unknown"}}),
            json!({"jsonrpc": "2.0", "id": "bad", "method": "tools/call", "params": []}),
            json!({"jsonrpc": "2.0", "id": "ok", "method": "ping"}),
        ];
        let mut output = Vec::new();
        let lines = input.map(|request| request.to_string()).join("\n");
        Server::new(&runtime).serve(Cursor::new(lines), &mut output).unwrap();
        let replies: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let expected_ids = [None, None, Some(1), Some(2), Some(3), Some(4), None, None, None];
        assert_eq!(replies.len(), expected_ids.len() + 2);
        for (reply, id) in replies.iter().zip(expected_ids) {
            assert_eq!(reply["error"]["code"], -32600, "{reply}");
            assert_eq!(reply.get("id"), Some(&json!(id)));
            assert!(reply.get("result").is_none());
        }
        let tail = &replies[expected_ids.len()..];
        assert_eq!(tail[0]["id"], "bad");
        assert_eq!(tail[0]["error"]["code"], -32602);
        assert_eq!(tail[1], json!({"jsonrpc": "2.0", "id": "ok", "result": {}}));
    }

    #[test]
    fn stdio_rejects_duplicate_fields_without_dispatch_and_keeps_reading() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let input = [
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"unknown","name":"health"}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"health","arguments":{"evidenceLevel":"full","\u0065videnceLevel":"summary"}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"ping","params":{"steps":[{"id":1,"id":2}]}}"#,
            r#"{"jsonrpc":"2.0","id":4,"id":5,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized","params":{"a":1,"a":2}}"#,
            r#"{"jsonrpc":"2.0","id":6,"result":{"a":1,"a":2}}"#,
            r#"{"jsonrpc":"2.0","id":"ok","method":"ping","params":{"steps":[{"id":1},{"id":2}]}}"#,
        ];
        let mut output = Vec::new();
        Server::new(&runtime)
            .serve(Cursor::new(input.join("\n")), &mut output)
            .unwrap();
        let replies: Vec<Value> = serde_json::Deserializer::from_slice(&output)
            .into_iter()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(replies.len(), 5);
        for (reply, id) in replies.iter().zip([json!(1), json!(2), json!(3), Value::Null]) {
            assert_eq!(reply.get("id"), Some(&id));
            assert_eq!(reply["error"]["code"], -32600, "id={id}");
            assert!(reply.get("result").is_none());
        }
        assert_eq!(replies[4], json!({"jsonrpc":"2.0","id":"ok","result":{}}));
    }

    #[test]
    fn stdio_rejects_invalid_tool_names_before_dispatch_and_recovers() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let requests = [
            json!({"jsonrpc":"2.0","id":"missing","method":"tools/call"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":null}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":42}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"  "}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"unknown.tool"}}),
            json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"health"}}),
        ];
        let mut output = Vec::new();
        let input = requests.each_ref().map(Value::to_string).join("\n");
        Server::new(&runtime).serve(Cursor::new(input), &mut output).unwrap();
        let replies: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();

        assert_eq!(replies.len(), requests.len());
        for (reply, request) in replies.iter().zip(&requests) {
            assert_eq!(reply["id"], request["id"]);
        }
        for reply in &replies[..4] {
            assert_eq!(reply["error"]["code"], -32602);
            assert!(reply["error"]["data"].as_str().unwrap().contains("params.name"));
            assert!(reply.get("result").is_none());
        }
        assert_eq!(replies[4]["result"]["isError"], true);
        assert_eq!(replies[5]["result"]["isError"], false);
    }

    #[test]
    fn stdio_only_skips_json_whitespace_and_recovers_after_invalid_padding() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        let valid = json!({"jsonrpc": "2.0", "id": "\u{a0}", "method": "ping"});
        let input = format!("\u{a0}{ping}\n{ping}\u{3000}\n\u{a0}\n\t \r\n \t{valid} \r\n");
        let mut output = Vec::new();
        Server::new(&runtime).serve(Cursor::new(input), &mut output).unwrap();
        let replies: Vec<Value> = serde_json::Deserializer::from_slice(&output)
            .into_iter()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(replies.len(), 4);
        for reply in &replies[..3] {
            assert_eq!(reply.get("id"), Some(&Value::Null));
            assert_eq!(reply["error"]["code"], -32700);
        }
        assert_eq!(replies[3], json!({"jsonrpc": "2.0", "id": "\u{a0}", "result": {}}));
    }

    #[test]
    fn stdio_maximum_line_limit_still_reads_requests() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let input = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n";
        let mut output = Vec::new();
        Server::new(&runtime)
            .with_max_line_bytes(usize::MAX)
            .serve(Cursor::new(input), &mut output)
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&output).unwrap(),
            json!({"jsonrpc": "2.0", "id": 1, "result": {}})
        );
    }

    #[test]
    fn stdio_oversized_line_drain_retries_only_interrupted_reads() {
        use std::io::{self, BufReader, ErrorKind, Read};

        struct Tail {
            error: Option<ErrorKind>,
            bytes: &'static [u8],
        }
        impl Read for Tail {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if let Some(kind) = self.error.take() {
                    return Err(kind.into());
                }
                self.bytes.read(buf)
            }
        }

        // The first read exceeds the limit by one byte. The next read starts the drain.
        let input = |kind| {
            BufReader::new(Cursor::new([b'x'; 129]).chain(Tail {
                error: Some(kind),
                bytes: b"tail\n\xff\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n",
            }))
        };
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime).with_max_line_bytes(128);
        let mut output = Vec::new();
        server.serve(input(ErrorKind::Interrupted), &mut output).unwrap();
        let replies: Vec<Value> = serde_json::Deserializer::from_slice(&output)
            .into_iter()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(replies.len(), 3);
        assert_eq!(replies[0]["error"]["code"], -32600);
        assert_eq!(replies[1]["error"]["code"], -32700);
        assert_eq!(replies[2], json!({"jsonrpc": "2.0", "id": 2, "result": {}}));

        output.clear();
        let error = server.serve(input(ErrorKind::BrokenPipe), &mut output).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::BrokenPipe);
        assert!(output.is_empty());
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

    struct WorkflowAuditDir {
        path: PathBuf,
    }

    impl WorkflowAuditDir {
        fn new() -> Self {
            static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);
            let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
            let path = std::env::temp_dir().join(format!(
                "wcm-mcp-workflow-stdio-{}-{timestamp}-{}",
                std::process::id(),
                NEXT_DIR.fetch_add(1, Ordering::Relaxed),
            ));
            // Exclusive creation ensures cleanup never owns an existing directory.
            std::fs::create_dir(&path).unwrap();
            Self { path }
        }

        fn runtime_env(&self) -> RuntimeEnv {
            let mut env = RuntimeEnv::new();
            env.insert(
                "WINDOWS_CONTROL_MCP_PROFILE".to_string(),
                "system-auto".to_string(),
            );
            env.insert(
                "WINDOWS_CONTROL_MCP_RUNTIME_DIR".to_string(),
                self.path.to_str().unwrap().to_string(),
            );
            env
        }
    }

    impl Drop for WorkflowAuditDir {
        fn drop(&mut self) {
            let cleanup = (|| -> std::io::Result<()> {
                match std::fs::remove_file(self.path.join("audit.jsonl")) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
                // remove_dir only removes an empty directory; never delete unknown entries.
                std::fs::remove_dir(&self.path)
            })();
            if let Err(error) = cleanup {
                if std::thread::panicking() {
                    eprintln!("workflow test audit cleanup failed at {}: {error}", self.path.display());
                } else {
                    panic!("workflow test audit cleanup failed at {}: {error}", self.path.display());
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn stdio_visual_input_failures_report_no_capture_in_standard_and_summary() {
        let runtime_dir = WorkflowAuditDir::new();
        let mut env = runtime_dir.runtime_env();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".to_string(), "manual".to_string());
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);
        let cases = [
            (
                "image", json!({}),
                "Image target.resolve requires query.windowHandleHash.", None,
            ),
            (
                "image", json!({ "windowHandleHash": "not-a-visual-window" }),
                "Image query requires either query.templateBase64 or query.templatePath.", None,
            ),
            (
                "image", json!({ "windowHandleHash": "not-a-visual-window", "templateBase64": "!" }),
                "Invalid base64 in templateBase64:", Some("base64_decode"),
            ),
            (
                "image", json!({ "windowHandleHash": "not-a-visual-window", "templateBase64": "bm90IGEgcG5n" }),
                "Invalid PNG template header:", Some("png_validation"),
            ),
            (
                "ocr", json!({ "windowHandleHash": "not-a-visual-window" }),
                "OCR target.resolve requires query.windowHandleHash and query.text.", None,
            ),
            (
                "text", json!({ "text": "Synthetic text" }),
                "OCR target.resolve requires query.windowHandleHash and query.text.", None,
            ),
        ];
        for level in ["standard", "summary"] {
            for (index, (kind, query, message, stage)) in cases.iter().enumerate() {
                let request = json!({
                    "jsonrpc": "2.0", "id": index, "method": "tools/call",
                    "params": {
                        "name": "target.resolve",
                        "arguments": { "kind": kind, "query": query, "evidenceLevel": level },
                    },
                });
                let mut output = Vec::new();
                server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
                let response: Value = serde_json::from_slice(&output).unwrap();
                assert_eq!(response["id"], json!(index));
                assert_eq!(response["result"]["isError"], json!(true));
                let result = &response["result"]["structuredContent"];
                assert_eq!(result["ok"], json!(false));
                assert_eq!(result["evidenceLevel"], json!(level));
                assert_eq!(result["error"]["code"], json!("validation_failed"));
                assert!(result["error"]["message"].as_str().unwrap().starts_with(*message));
                let evidence = result["evidence"].as_object().unwrap();
                assert_eq!(evidence["captureRoute"], json!("none"));
                assert_eq!(evidence["route"], json!(if *kind == "image" { "image-template" } else { "winrt-ocr" }));
                for key in [
                    "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
                    "captureOutputDelivered", "printWindowFallbackAttempted", "captureReliable", "verified",
                ] {
                    assert_eq!(evidence[key], json!(false), "{kind}/{level}/{key}");
                }
                assert_eq!(evidence["observationCompleted"], json!(false));
                assert_eq!(evidence["observationStatus"], json!("unavailable"));
                for key in [
                    "captureFrameDimensions", "captureFrameByteCount", "captureOutputCompleted",
                    "wgcCleanup", "target",
                ] {
                    assert!(!evidence.contains_key(key), "{kind}/{level}/{key}");
                }
                if let Some(stage) = stage {
                    assert_eq!(evidence["templatePngStage"], json!(stage));
                    assert_eq!(evidence["templatePngSource"], json!("base64"));
                    assert_eq!(evidence["templatePngValidationAttempted"], json!(*stage == "png_validation"));
                    assert_eq!(evidence["templatePngDecodeCompleted"], json!(*stage == "png_validation"));
                    assert!(evidence["templatePngByteBudget"].as_u64().unwrap() > 0);
                    if *stage == "base64_decode" {
                        assert_eq!(evidence["templatePngBytesDecoded"], Value::Null);
                        assert!(result["error"]["nextAction"].as_str().unwrap().contains("templatePngStage"));
                    } else {
                        assert_eq!(evidence["templatePngBytesDecoded"], json!(9));
                    }
                } else {
                    assert!(!evidence.contains_key("templatePngStage"));
                }
                for key in ["foregroundPreserved", "cursorPreserved"] {
                    assert!(evidence[key].is_boolean() || evidence[key].is_null(), "{key}");
                }
                if evidence["foregroundPreserved"] != json!(true)
                    || evidence["cursorPreserved"] != json!(true)
                {
                    assert_eq!(evidence["backgroundSafe"], json!(false));
                }
                assert!(result.get("data").is_none());
                assert!(std::fs::read_dir(&runtime_dir.path).unwrap().next().is_none());
            }
        }
    }

    #[test]
    fn audit_query_exports_before_and_rejects_invalid_patched_filters_before_any_step() {
        let dir = WorkflowAuditDir::new();
        let mut env = dir.runtime_env();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".into(), "1".into());
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);
        let list = server.handle(json!(1), "tools/list", &json!({}));
        let audit = list["result"]["tools"].as_array().unwrap().iter()
            .find(|tool| tool["name"] == "audit.query").unwrap();
        let before = &audit["inputSchema"]["properties"]["before"];
        assert_eq!(before["type"], "string");
        assert!(before["description"].as_str().unwrap().to_ascii_lowercase().contains("exclusive"));

        let since = "2026-05-30T00:00:00Z";
        let preview = server.handle(json!(2), "tools/call", &json!({
            "name":"workflow.run", "arguments":{"dryRun":true, "steps":[
                {"tool":"audit.query", "arguments":{"since":since, "before":" \t "}},
                {"tool":"audit.query", "arguments":{"since":since, "before":"2026-05-30T08:00:01+08:00"}}
            ]}
        }));
        assert_eq!(preview["result"]["structuredContent"]["ok"], true, "{preview}");
        for (args, field) in [
            (json!({"since":since, "before":"2026-05-30T08:00:00+08:00"}), "before"),
            (json!({"since":since, "before":"2026-05-29T23:59:59Z"}), "before"),
            (json!({"before":"2026-05-30T12:00:00"}), "before"),
            (json!({"since":"2026-02-30T00:00:00Z"}), "since"),
            (json!({"cursor":"invalid"}), "cursor"),
        ] {
            let workflow = |dry_run: bool| json!({
                "dryRun":dry_run, "steps":[{"tool":"health"}, {"tool":"audit.query"}],
                "recoveryPatches":[{"stepIndex":1, "arguments":args}]
            });
            for (name, arguments, prefix) in [
                ("audit.query", args.clone(), "$"),
                ("workflow.run", workflow(true), "$.steps[1].arguments"),
                ("workflow.run", workflow(false), "$.steps[1].arguments"),
            ] {
                let params = json!({"name":name, "arguments":arguments});
                let reply = server.handle(json!(3), "tools/call", &params);
                let failure = &reply["result"]["structuredContent"];
                assert_eq!(failure["error"]["code"], "validation_failed", "{params}");
                let ev = &failure["evidence"];
                assert_eq!(ev["inputPath"], format!("{prefix}.{field}"), "{params}");
                assert_eq!(ev["auditScanAttempted"], false, "{params}");
                assert_eq!(ev["dispatched"], false, "{params}");
                if name == "workflow.run" {
                    assert_eq!(ev["stepsRun"], 0, "{params}");
                }
            }
        }
        assert!(!dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn ocr_and_frame_regions_are_checked_in_direct_calls_and_patched_workflows() {
        let dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(dir.runtime_env());
        let server = Server::new(&runtime);
        let query = json!({"windowHandleHash":"fixture", "text":"Save", "minimizedStrategy":"background_wake",
            "region":{"left":0, "top":2.0, "width":30, "height":10}});
        for (tool, mut args, path) in [
            ("target.resolve", json!({"kind":"ocr","query":query}), "query"),
            ("target.resolve", json!({"kind":"text","query":query}), "query"),
            ("observe.waitFor", json!({"condition":"text_present","query":query}), "query"),
            ("observe.waitFor", json!({"condition":"text_absent","query":query}), "query"),
            ("observe.waitFor", json!({"condition":"frame_changed","query":query}), "query"),
            ("automation.step", json!({"resolve":{"kind":"ocr","query":query}}), "resolve.query"),
        ] {
            let definition = wcm_core::tool_by_name(tool).unwrap();
            assert!(schema_validation::validate_mcp_tool_arguments(&definition, &args).is_none(), "{args}");
            let valid = args.clone();
            let pointer = if tool == "automation.step" { "/resolve/query/region/width" } else { "/query/region/width" };
            *args.pointer_mut(pointer).unwrap() = json!(0);
            let issue = schema_validation::validate_mcp_tool_arguments(&definition, &args).unwrap();
            assert_eq!(issue.path, format!("$.{path}.region.width"));
            let reply = server.handle(json!(1), "tools/call", &json!({"name":tool,"arguments":args}));
            let failure = &reply["result"]["structuredContent"];
            assert_eq!(failure["error"]["code"], "validation_failed", "{tool}");
            assert_eq!(failure["evidence"]["inputPath"], issue.path);
            for preview in [true, false] {
                let params = json!({"name":"workflow.run", "arguments":{"dryRun":preview,
                    "steps":[{"tool":"health"}, {"tool":tool,"arguments":valid}],
                    "recoveryPatches":[{"stepIndex":1,"arguments":args}]
                }});
                let reply = server.handle(json!(2), "tools/call", &params);
                let result = &reply["result"]["structuredContent"];
                assert_eq!(result["error"]["code"], "validation_failed", "{tool}");
                assert_eq!(result["evidence"]["inputPath"], format!("$.steps[1].arguments.{path}.region.width"));
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["dispatched"], false);
            }
        }
        assert!(!dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn ocr_read_exports_window_scope_and_previews_bounded_line_and_word_pages() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let list = Server::new(&runtime).handle(json!(1), "tools/list", &json!({}));
        let tool = list["result"]["tools"].as_array().unwrap().iter()
            .find(|tool| tool["name"] == "ocr.read").unwrap();
        assert_eq!(tool["_meta"]["windows-control-mcp/capability"], "ocr.read");
        assert_eq!(tool["_meta"]["windows-control-mcp/provider"], "windows-rust");
        let schema = &tool["inputSchema"];
        assert_eq!(schema["properties"]["granularity"]["enum"], json!(["line", "word"]));
        assert_eq!(schema["properties"]["granularity"]["default"], "line");
        assert_eq!(schema["required"], json!(["windowHandleHash"]));
        assert_eq!(schema["additionalProperties"], false);
        for (key, min, max, default) in [("offset", 0, u32::MAX, 0), ("limit", 1, 50, 20)] {
            let field = &schema["properties"][key];
            assert_eq!(field["type"], "integer");
            assert_eq!(field["minimum"], min);
            assert_eq!(field["maximum"], max);
            assert_eq!(field["default"], default);
        }

        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        for args in [
            json!({"windowHandleHash":"fixture"}),
            json!({"windowHandleHash":"fixture", "granularity":"line"}),
            json!({"windowHandleHash":"fixture", "granularity":"word", "limit":1, "offset":2}),
            json!({"windowHandleHash":"fixture", "language":"en-US", "offset":u32::MAX, "limit":50.0,
                   "region":{"left":0.0, "top":1, "width":2, "height":1}}),
        ] {
            let response = server.handle(json!(2), "tools/call", &json!({
                "name":"workflow.run", "arguments":{"dryRun":true, "steps":[{"tool":"ocr.read", "arguments":args}]}
            }));
            let plan = &response["result"]["structuredContent"];
            assert_eq!(plan["ok"], true, "{plan}");
            assert_eq!(plan["evidence"]["stepsRun"], 0);
            assert_eq!(plan["evidence"]["dispatched"], false);
        }
    }

    #[test]
    fn workflow_ocr_read_window_binding_stdio_previews_line_and_word_pages_without_capture() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let tools = server.handle(json!(0), "tools/list", &json!({}));
        let workflow = tools["result"]["tools"].as_array().unwrap().iter()
            .find(|tool| tool["name"] == "workflow.run").unwrap();
        let binding = workflow["inputSchema"]["properties"]["steps"]["items"]["properties"]
            ["windowFromStep"]["description"].as_str().unwrap();
        assert!(binding.contains("ocr.read"));
        let description = workflow["description"].as_str().unwrap();
        assert!(description.contains("ocrReads"));
        assert!(description.contains("ocrReadSummaries"));
        for source in [
            json!({"tool":"window.list","arguments":{"processName":"Editor","offset":0}}),
            json!({"tool":"observe.waitFor","arguments":{
                "condition":"window_present","query":{"titleExact":"Report"}
            }}),
        ] {
            for granularity in ["line", "word"] {
                let args = json!({"dryRun":true,"evidenceLevel":"standard","steps":[source,
                    {"tool":"ocr.read","windowFromStep":0,"arguments":{
                        "granularity":granularity,"language":"en-US","offset":2,"limit":10,
                        "region":{"left":0,"top":5,"width":100,"height":50}
                    }}
                ]});
                let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                    "params":{"name":"workflow.run","arguments":args}});
                let mut output = Vec::new();
                server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
                let response: Value = serde_json::from_slice(&output).unwrap();
                assert_eq!(response["result"]["isError"], false, "{response}");
                let result = &response["result"]["structuredContent"];
                assert_eq!(result["ok"], true, "{result}");
                assert_eq!(result["data"]["windowBindings"], json!({"1":0}));
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["dispatched"], false);
                assert_ne!(result["evidence"]["captureAttempted"], true);
                assert!(result["data"].get("ocrReads").is_none());
            }
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn workflow_ocr_read_window_binding_stdio_preflights_patched_arguments_before_steps() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let base = json!({"evidenceLevel":"standard","steps":[
            {"tool":"window.list","arguments":{"titleExact":"Report"}},
            {"tool":"ocr.read","windowFromStep":0,"arguments":{
                "granularity":"line","offset":0,"limit":10,
                "region":{"left":0,"top":0,"width":100,"height":50}
            }}
        ]});
        for dry_run in [true, false] {
            for (invalid, path) in [
                (json!({"granularity":"words"}), "granularity"),
                (json!({"granularity":null}), "granularity"),
                (json!({"offset":-1}), "offset"),
                (json!({"offset":0.5}), "offset"),
                (json!({"offset":u64::from(u32::MAX) + 1}), "offset"),
                (json!({"region":null}), "region"),
                (json!({"region":{"left":0,"top":0,"width":0,"height":50}}), "region.width"),
                (json!({"region":{"left":-1,"top":0,"width":100,"height":50}}), "region.left"),
            ] {
                for via_patch in [false, true] {
                    let mut args = base.clone();
                    args["dryRun"] = json!(dry_run);
                    if via_patch {
                        args["recoveryPatches"] = json!([{"stepIndex":1,"arguments":invalid}]);
                    } else {
                        args["steps"][1]["arguments"].as_object_mut().unwrap()
                            .extend(invalid.as_object().unwrap().clone());
                    }
                    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                        "params":{"name":"workflow.run","arguments":args}});
                    let mut output = Vec::new();
                    server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
                    let response: Value = serde_json::from_slice(&output).unwrap();
                    assert_eq!(response["result"]["isError"], true);
                    let rejected = &response["result"]["structuredContent"];
                    assert_eq!(rejected["error"]["code"], "validation_failed", "{rejected}");
                    let evidence = &rejected["evidence"];
                    assert_eq!(evidence["inputPath"], format!("$.steps[1].arguments.{path}"), "{rejected}");
                    assert_eq!(evidence["stepsRun"], 0);
                    assert_eq!(evidence["dispatched"], false);
                    assert_eq!(evidence["captureAttempted"], false);
                    assert_eq!(evidence["minimizedWakeAttempted"], false);
                }
            }
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn ocr_read_rejects_invalid_direct_and_workflow_inputs_before_capture() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        for (args, field) in [
            (json!({}), "windowHandleHash"),
            (json!({"windowHandleHash":" \t "}), "windowHandleHash"),
            (json!({"windowHandleHash":"fixture", "language":" "}), "language"),
            (json!({"windowHandleHash":"fixture", "language":false}), "language"),
            (json!({"windowHandleHash":"fixture", "granularity":"words"}), "granularity"),
            (json!({"windowHandleHash":"fixture", "granularity":null}), "granularity"),
            (json!({"windowHandleHash":"fixture", "offset":-1}), "offset"),
            (json!({"windowHandleHash":"fixture", "offset":0.5}), "offset"),
            (json!({"windowHandleHash":"fixture", "offset":u64::from(u32::MAX) + 1}), "offset"),
            (json!({"windowHandleHash":"fixture", "limit":0}), "limit"),
            (json!({"windowHandleHash":"fixture", "limit":51}), "limit"),
            (json!({"windowHandleHash":"fixture", "region":{"left":0,"top":1,"width":0,"height":1}}), "region.width"),
            (json!({"windowHandleHash":"fixture", "minimizedStrategy":"background_wake"}), "minimizedStrategy"),
        ] {
            let workflow = json!({"dryRun":true, "steps":[{"tool":"ocr.read", "arguments":args}]});
            for (name, arguments, prefix) in [
                ("ocr.read", args, "$"), ("workflow.run", workflow, "$.steps[0].arguments"),
            ] {
                let params = json!({"name":name, "arguments":arguments});
                let response = server.handle(json!(1), "tools/call", &params);
                let result = &response["result"]["structuredContent"];
                assert_eq!(result["error"]["code"], "validation_failed", "{params}");
                let evidence = &result["evidence"];
                assert_eq!(evidence["inputPath"], format!("{prefix}.{field}"), "{params}");
                assert_eq!(evidence["captureAttempted"], false, "{params}");
                assert_eq!(evidence["minimizedWakeAttempted"], false, "{params}");
                if name == "workflow.run" {
                    assert_eq!(evidence["stepsRun"], 0);
                }
            }
        }
    }

    #[test]
    fn screenshot_memory_options_preflight_direct_and_patched_workflows() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let tool = wcm_core::tool_by_name("screenshot.capture").unwrap();
        assert_eq!(tool.input_schema["properties"]["saveFile"]["default"], true);
        for option in ["includeImage", "includePixels"] {
            assert!(schema_validation::validate_mcp_tool_arguments(&tool,
                &json!({"saveFile":false, (option):true, "windowHandleHash":"fixture"})).is_none());
        }
        let mut invalid = vec![];
        for save in [json!(false), json!(null), json!("false")] {
            invalid.push(("screenshot.capture", json!({"saveFile":save,"windowHandleHash":"fixture"}), "$.saveFile"));
        }
        for dry_run in [true, false] {
            for patched in [false, true] {
                let mut workflow = json!({"dryRun":dry_run,"steps":[
                    {"tool":"health"},
                    {"tool":"screenshot.capture","arguments":{"windowHandleHash":"fixture","saveFile":true,"includePixels":true}}
                ]});
                if patched {
                    workflow["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{"saveFile":false}}]);
                } else {
                    workflow["steps"][1]["arguments"]["saveFile"] = json!(false);
                }
                invalid.push(("workflow.run", workflow, "$.steps[1].arguments.saveFile"));
            }
        }
        let automation = json!({"dryRun":true,"resolve":{"kind":"point"},
            "verify":{"screenshot":true,"saveFile":false}});
        invalid.push(("automation.step", automation.clone(), "$.verify.saveFile"));
        invalid.push(("workflow.run", json!({"steps":[{"tool":"health"},
            {"tool":"automation.step","arguments":automation}]}), "$.steps[1].arguments.verify.saveFile"));
        for (name, arguments, path) in invalid {
            let response = server.handle(json!(1), "tools/call", &json!({"name":name,"arguments":arguments}));
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["error"]["code"], "validation_failed", "{arguments}");
            assert_eq!(result["evidence"]["inputPath"], path);
            if name == "workflow.run" {
                // Plan and nested-schema rejection share zero steps; capture telemetry is optional.
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["dispatched"], false);
                if let Some(attempted) = result["evidence"].get("captureAttempted") {
                    assert_eq!(attempted, false);
                }
            } else {
                assert_eq!(result["evidence"]["captureAttempted"], false, "{arguments}");
            }
            assert!(response["result"]["content"].as_array().unwrap().iter().all(|item| item["type"] != "image"));
        }
        assert!(std::fs::read_dir(&audit_dir.path).unwrap().next().is_none());
    }

    #[test]
    fn screenshot_region_schema_accepts_integral_pixels_with_each_inline_format() {
        let tool = wcm_core::tool_by_name("screenshot.capture").unwrap();
        for option in ["includeImage", "includePixels"] {
            let args = json!({
                "targetId":"fixture", (option):true,
                "region":{"left":0.0, "top":0, "width":1.0, "height":1}
            });
            assert!(schema_validation::validate_mcp_tool_arguments(&tool, &args).is_none(), "{option}");
        }
    }

    #[test]
    fn screenshot_region_rejected_before_capture_in_direct_calls_and_workflow_dry_runs() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let reject = |region: Value, suffix: &str| {
            let args = json!({"targetId":"missing-fixture", "region":region});
            let mut direct = args.clone();
            direct["includeImage"] = json!(true);
            let workflow = json!({"dryRun":true, "steps":[{"tool":"screenshot.capture", "arguments":args}]});
            for (name, arguments, prefix) in [
                ("screenshot.capture", direct, "$.region"),
                ("workflow.run", workflow, "$.steps[0].arguments.region"),
            ] {
                let params = json!({"name":name, "arguments":arguments});
                let response = server.handle(json!(1), "tools/call", &params);
                let reply = &response["result"];
                assert_eq!(reply["isError"], true, "{params}");
                assert!(reply["content"].as_array().unwrap().iter().all(|block| block["type"] != "image"));
                let failure = &reply["structuredContent"];
                assert_eq!(failure["error"]["code"], "validation_failed", "{params}");
                let evidence = &failure["evidence"];
                assert_eq!(evidence["inputPath"], format!("{prefix}{suffix}"), "{params}");
                assert_eq!(evidence["captureAttempted"], false);
                if name == "workflow.run" {
                    assert_eq!(evidence["stepsRun"], 0);
                } else {
                    assert_eq!(evidence["captureProduced"], false);
                }
            }
        };
        reject(Value::Null, "");
        let valid = json!({"left":0, "top":0, "width":1, "height":1});
        for (key, below_min) in [("left", -1), ("top", -1), ("width", 0), ("height", 0)] {
            let path = format!(".{key}");
            let mut missing = valid.clone();
            missing.as_object_mut().unwrap().remove(key);
            reject(missing, &path);
            for value in [json!(below_min), json!(1.5), json!(u64::from(u32::MAX) + 1)] {
                let mut invalid = valid.clone();
                invalid[key] = value;
                reject(invalid, &path);
            }
        }
        let mut extra = valid;
        extra["right"] = json!(1);
        reject(extra, ".right");
    }

    #[test]
    fn screenshot_image_is_capture_only_and_invalid_options_fail_before_capture() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        let tools = server.handle(json!(1), "tools/list", &json!({}));
        let mut exporters = tools["result"]["tools"].as_array().unwrap().iter()
            .filter(|tool| tool["inputSchema"]["properties"].get("includeImage").is_some());
        let capture = exporters.next().unwrap();
        assert_eq!(capture["name"], "screenshot.capture");
        assert!(exporters.next().is_none());
        let option = &capture["inputSchema"]["properties"]["includeImage"];
        assert_eq!(option["type"], "boolean");
        assert_eq!(option["default"], false);

        for (image, pixels) in [(json!("true"), false), (Value::Null, false), (json!(true), true)] {
            let response = server.handle(json!(2), "tools/call", &json!({
                "name":"screenshot.capture", "arguments":{
                    "windowHandleHash":"not-a-stdio-capture-window", "includeImage":image, "includePixels":pixels
                }
            }));
            let reply = &response["result"];
            assert_eq!(reply["isError"], true);
            assert!(reply["content"].as_array().unwrap().iter().all(|block| block["type"] != "image"));
            let failure = &reply["structuredContent"];
            assert_eq!(failure["error"]["code"], "validation_failed", "{failure}");
            let evidence = &failure["evidence"];
            let path = &evidence["inputPath"];
            assert!(path == "$.includeImage" || (pixels && path == "$.includePixels"), "{failure}");
            assert_eq!(evidence["captureAttempted"], false);
            assert_eq!(evidence["captureProduced"], false);
        }
    }

    #[cfg(windows)]
    #[test]
    fn stdio_unknown_window_capture_reports_no_frame_or_file_in_standard_and_summary() {
        assert_unknown_window_capture_failure("includePixels", None);
    }

    #[cfg(windows)]
    #[test]
    fn stdio_screenshot_image_unknown_window_returns_no_image_or_file() {
        assert_unknown_window_capture_failure("includeImage", None);
    }

    #[cfg(windows)]
    #[test]
    fn stdio_screenshot_memory_unknown_window_returns_no_inline_image_or_file() {
        for option in ["includeImage", "includePixels"] {
            assert_unknown_window_capture_failure(option, Some(false));
        }
    }

    #[cfg(windows)]
    fn assert_unknown_window_capture_failure(option: &str, save_file: Option<bool>) {
        let runtime_dir = WorkflowAuditDir::new();
        for level in ["standard", "summary"] {
            let mut env = runtime_dir.runtime_env();
            env.insert("WINDOWS_CONTROL_MCP_PROFILE".to_string(), "manual".to_string());
            // Each request gets a new runtime; throttling must not replace the target error.
            let runtime = Runtime::new(env);
            let server = Server::new(&runtime);
            let mut request = json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {
                    "name": "screenshot.capture",
                    "arguments": {
                        "windowHandleHash": "not-a-stdio-capture-window", (option): true,
                        "evidenceLevel": level,
                    },
                },
            });
            if let Some(save_file) = save_file {
                request["params"]["arguments"]["saveFile"] = json!(save_file);
            }
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(response["result"]["isError"], json!(true));
            assert!(response["result"]["content"].as_array().unwrap().iter().all(|block| block["type"] != "image"));
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["ok"], json!(false));
            assert_eq!(result["evidenceLevel"], json!(level));
            assert_eq!(result["error"]["code"], json!("target_not_found"));
            assert_eq!(
                result["error"]["message"],
                json!("windowHandleHash did not match a current top-level window."),
            );
            let evidence = result["evidence"].as_object().unwrap();
            assert_eq!(evidence["saveFileRequested"], save_file.unwrap_or(true));
            assert_eq!(evidence["fileSaved"], false);
            assert_eq!(evidence["route"], json!("none"));
            assert_eq!(evidence["captureRoute"], json!("none"));
            for key in [
                "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
                "captureOutputDelivered", "printWindowFallbackAttempted", "captureReliable",
                "minimizedWakeAttempted", "minimizedWakeApplied",
            ] {
                assert_eq!(evidence[key], json!(false), "{level}/{key}");
            }
            for key in [
                "path", "bytes", "captureFrameDimensions", "captureFrameByteCount",
                "captureOutputCompleted", "pngReadAttempted", "wgcCleanup",
            ] {
                assert!(!evidence.contains_key(key), "{level}/{key}");
            }
            assert!(result.get("data").is_none());
            assert!(std::fs::read_dir(&runtime_dir.path).unwrap().next().is_none());
        }
    }

    #[test]
    fn stdio_workflow_rejects_invalid_nested_arguments_before_dispatch() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        for level in ["summary", "standard"] {
            let request = json!({
                "jsonrpc":"2.0", "id":1, "method":"tools/call",
                "params":{"name":"workflow.run", "arguments":{
                    "evidenceLevel":level,
                    "steps":[
                        {"tool":"health"},
                        {"tool":"target.resolve", "arguments":{"kind":"image", "query":{
                            "windowHandleHash":"not-a-window", "minimizedStrategy":"restore",
                            "templateBase64":"invalid"
                        }}}
                    ]
                }}
            });
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(response["result"]["isError"], true);
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["evidenceLevel"], level);
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["error"]["recoverable"], false);
            let evidence = &result["evidence"];
            assert_eq!(evidence["failedStepIndex"], 1);
            assert_eq!(evidence["failedStep"], "target.resolve");
            assert_eq!(evidence["inputPath"], "$.steps[1].arguments.query.minimizedStrategy");
            assert_eq!(evidence["validationReason"], "enum");
            assert_eq!(evidence["stepsRun"], 0);
            assert_eq!(evidence["dispatched"], false);
            assert!(evidence.get("stepReceipts").is_none());
            assert!(!audit_dir.path.join("audit.jsonl").exists());
        }
    }

    #[test]
    fn stdio_workflow_image_preflight_uses_patched_region_before_dispatch() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        for (level, preview) in [("summary", false), ("standard", true)] {
            let request = json!({
                "jsonrpc":"2.0", "id":1, "method":"tools/call",
                "params":{"name":"workflow.run", "arguments":{
                    "evidenceLevel":level, "dryRun":preview,
                    "steps":[
                        {"tool":"health"},
                        {"tool":"target.resolve", "arguments":{"kind":"image", "windowHandleHash":"w",
                            "query":{"templatePath":"missing.png"}}}
                    ],
                    "recoveryPatches":[{"stepIndex":1, "arguments":{"query":{
                        "region":null, "templateBase64":"invalid"
                    }}}]
                }}
            });
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(response["result"]["isError"], true);
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["evidenceLevel"], level);
            assert_eq!(result["error"]["code"], "validation_failed");
            assert!(result["error"]["message"].as_str().unwrap().contains(
                "query.region must be an object with left, top, width and height."
            ));
            let ev = &result["evidence"];
            assert_eq!(ev["failedStepIndex"], 1);
            assert_eq!(ev["failedStep"], "target.resolve");
            assert_eq!(ev["inputPath"], "$.steps[1].arguments.query.region");
            assert_eq!(ev["stepsRun"], 0);
            assert_eq!(ev["dispatched"], false);
            assert!(ev.get("stepReceipts").is_none());
            assert!(!audit_dir.path.join("audit.jsonl").exists());
        }
    }

    #[test]
    fn stdio_workflow_visual_preflight_checks_patched_ocr_waits_and_nested_resolution() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let wait = |text: &str| json!({
            "condition":"text_absent", "windowHandleHash":"fixture", "query":{"text":text}
        });
        let nested = |mode: &str| json!({
            "resolve":{"kind":"ocr", "windowHandleHash":"fixture", "query":{"text":"Save", "matchMode":mode}},
            "action":{"type":"preview"}
        });
        for (tool, valid, invalid, field) in [
            ("observe.waitFor", wait("Save"), wait(" \t "), "query.text"),
            ("automation.step", nested("exact"), nested("invalid"), "resolve.query.matchMode"),
        ] {
            let call = |args: &Value, patch: &Value, dry_run: bool| {
                let request = json!({
                    "jsonrpc":"2.0", "id":1, "method":"tools/call",
                    "params":{"name":"workflow.run", "arguments":{
                        "evidenceLevel":"standard", "dryRun":dry_run,
                        "steps":[{"tool":"health"}, {"tool":tool, "arguments":args}],
                        "recoveryPatches":[{"stepIndex":1, "arguments":patch}]
                    }}
                });
                let mut output = Vec::new();
                server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
                let mut response: Value = serde_json::from_slice(&output).unwrap();
                let result = response["result"]["structuredContent"].take();
                let ev = &result["evidence"];
                assert_eq!(ev["stepsRun"], 0, "{result}");
                assert_eq!(ev["dispatched"], false);
                assert!(ev.get("stepReceipts").is_none());
                result
            };
            for dry_run in [true, false] {
                let failure = call(&valid, &invalid, dry_run);
                assert_eq!(failure["error"]["code"], "validation_failed", "{failure}");
                let ev = &failure["evidence"];
                assert_eq!(ev["failedStepIndex"], 1);
                assert_eq!(ev["failedStep"], tool);
                assert_eq!(ev["inputPath"], format!("$.steps[1].arguments.{field}"));
            }
            let repaired = call(&invalid, &valid, true);
            assert_eq!(repaired["ok"], true, "{repaired}");
            assert_eq!(repaired["data"]["appliedRecoveryPatchCount"], 1);
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[cfg(windows)]
    #[test]
    fn stdio_workflow_failure_preserves_step_receipts_in_standard_and_summary() {
        let audit_dir = WorkflowAuditDir::new();
        let mut env = audit_dir.runtime_env();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".into(), "1".into());
        let runtime = Runtime::new(env);
        assert!(runtime.list_mcp_tools().iter().any(|tool| tool.name == "workflow.run"));
        let server = Server::new(&runtime);
        let resolve_tool = wcm_core::tool_by_name("target.resolve").unwrap();
        let arguments = json!({
            "steps": [
                {
                    "tool": "target.resolve",
                    "arguments": {
                        "kind": "point",
                        "bounds": { "left": 10, "top": 20, "width": 30, "height": 40 }
                    }
                },
                {
                    "tool": "target.resolve",
                    "arguments": {
                        "kind": "image",
                        "query": {
                            "windowHandleHash": "not-a-window",
                            "region": {"left":0,"top":0,"width":1,"height":1},
                            "templateBase64": "bm90IGEgcG5n"
                        }
                    }
                },
                { "tool": "health", "arguments": {} }
            ]
        });
        let mut standard = arguments.clone();
        standard["evidenceLevel"] = json!("standard");
        let requests = [
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "workflow.run", "arguments": standard }
            }),
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": { "name": "workflow.run", "arguments": arguments }
            }),
        ];
        let input = format!("{}\n{}\n", requests[0], requests[1]);
        let mut output = Vec::new();
        server.serve(Cursor::new(input), &mut output).unwrap();
        assert!(audit_dir.path.join("audit.jsonl").is_file());
        let responses: Vec<Value> = String::from_utf8(output).unwrap().lines()
            .map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(responses.len(), 2);
        for (offset, response) in responses.iter().enumerate() {
            assert_eq!(response["id"], json!(offset + 1));
            assert_eq!(response["result"]["isError"], json!(true));
            let result = &response["result"]["structuredContent"];
            assert_eq!(result["ok"], json!(false));
            assert_eq!(result["error"]["code"], json!("validation_failed"));
            assert_eq!(result["evidenceLevel"], json!(if offset == 0 { "standard" } else { "summary" }));
            let evidence = &result["evidence"];
            assert_eq!(evidence["failedStepIndex"], json!(1));
            assert_eq!(evidence["failedStep"], json!("target.resolve"));
            assert_eq!(evidence["auditRecorded"], true);
            let audit_id = evidence["auditId"].as_str().unwrap();
            assert!(!audit_id.is_empty());
            let query = runtime.run_tool("audit.query", &json!({
                "auditId":audit_id, "action":"workflow.run", "outcome":"failure", "includeSummary":true
            }));
            assert_eq!(query["data"]["count"], 1);
            let record = &query["data"]["records"][0];
            assert_eq!(record["planId"], evidence["planId"]);
            assert_eq!(record["summary"]["failedStepIndex"], 1);
            assert_eq!(record["summary"]["failedStep"], "target.resolve");
            if offset > 0 {
                assert_ne!(responses[0]["result"]["structuredContent"]["evidence"]["auditId"], audit_id);
            }
            assert_eq!(evidence["stepsRun"], json!(2));
            assert_eq!(evidence["verified"], json!(false));
            for key in [
                "route", "captureRoute", "dispatched", "captureAttempted",
                "minimizedWakeApplied", "foregroundPreserved", "cursorPreserved", "backgroundSafe",
            ] {
                assert!(evidence.get(key).is_none(), "workflow must not flatten step state: {key}");
            }
            let receipts = evidence["stepReceipts"].as_object().unwrap();
            assert_eq!(receipts.len(), 2);
            assert!(!receipts.contains_key("2"), "health must not execute after the failed resolver");
            for (index, ok) in [(0, true), (1, false)] {
                let receipt = receipts.get(&index.to_string()).unwrap();
                assert_eq!(receipt["index"], json!(index));
                assert_eq!(receipt["tool"], json!("target.resolve"));
                let step_result = &receipt["result"];
                assert_eq!(step_result["ok"], json!(ok));
                assert_eq!(step_result["capability"], json!(resolve_tool.capability));
                assert_eq!(step_result["provider"], json!(resolve_tool.provider));
                assert!(step_result["durationMs"].is_number());
                assert!(step_result["traceId"].as_str().is_some_and(|id| !id.is_empty()));
                assert!(step_result.get("data").is_none());
                assert!(receipt.get("data").is_none());
                if offset == 0 {
                    assert_eq!(step_result["warnings"], json!([]));
                } else {
                    assert_eq!(step_result["warningsCount"], json!(0));
                }
            }
            assert_eq!(receipts["0"]["result"]["evidence"]["route"], json!("point"));
            let failed = &receipts["1"]["result"];
            assert_eq!(failed["error"]["code"], json!("validation_failed"));
            assert!(failed["error"]["message"].as_str().unwrap().starts_with("Invalid PNG template header:"));
            assert_eq!(failed["evidence"]["degradedReason"], "template_png_validation_failed");
            assert_eq!(failed["evidence"]["dispatched"], json!(false));
            assert_eq!(failed["evidence"]["captureAttempted"], json!(false));
            assert_eq!(failed["evidence"]["captureProduced"], json!(false));
            assert_eq!(failed["evidence"]["minimizedWakeAttempted"], json!(false));
            assert_eq!(failed["evidence"]["verified"], json!(false));
            assert_eq!(failed["evidence"]["templatePngStage"], "png_validation");
        }
    }

    #[test]
    fn workflow_audit_write_failure_does_not_change_execution_or_replay() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let log = audit_dir.path.join("audit.jsonl");
        std::fs::create_dir(&log).unwrap();
        let args = json!({"steps":[{"tool":"health"}], "idempotencyKey":"health-once"});
        let executed = runtime.run_tool("workflow.run", &args);
        let failed = runtime.run_tool("workflow.run", &json!({
            "steps":[{"tool":"target.preview", "arguments":{"targetId":"point:missing"}}]
        }));
        std::fs::remove_dir(&log).unwrap();
        let replay = runtime.run_tool("workflow.run", &args);

        assert_eq!(executed["ok"], true);
        assert_eq!(executed["data"]["auditId"], "");
        assert_eq!(executed["evidence"]["auditRecorded"], false);
        assert_eq!(failed["error"]["code"], "target_not_found");
        assert_eq!(failed["evidence"]["stepsRun"], 1);
        assert_eq!(failed["evidence"]["failedStepIndex"], 0);
        assert_eq!(failed["evidence"]["auditRecorded"], false);
        assert!(failed["evidence"].get("auditId").is_none());
        assert_eq!(replay["data"]["replayed"], true);
        assert_eq!(replay["evidence"]["stepsRun"], 0);
        assert_eq!(replay["evidence"]["sourceAuditId"], "");
        assert!(!log.exists());
    }

    fn workflow_audit_summary(runtime: &Runtime, plan_id: &Value) -> Value {
        let mut query = json!({"action": "workflow.run", "planId": plan_id});
        let default = runtime.run_tool("audit.query", &query);
        assert_eq!(default["data"]["count"], 1);
        assert!(default["data"]["records"][0].get("summary").is_none());
        query["includeSummary"] = json!(true);
        let audit = runtime.run_tool("audit.query", &query);
        assert_eq!(audit["data"]["count"], 1);
        audit["data"]["records"][0]["summary"].clone()
    }

    #[test]
    fn stdio_observe_start_request_key_reuses_only_the_live_session() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let request = |id| json!({
            "jsonrpc":"2.0", "id":id, "method":"tools/call",
            "params":{"name":"observe.start", "arguments":{
                "requestKey":"stdio-observe-start", "includeWindowSummary":false,
                "ttlMs":60000, "evidenceLevel":"standard"
            }}
        });
        let mut output = Vec::new();
        server.serve(Cursor::new(format!("{}\n{}\n", request(1), request(2))), &mut output).unwrap();
        let responses: Vec<Value> = String::from_utf8(output).unwrap().lines()
            .map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(responses.len(), 2);
        let first = &responses[0]["result"]["structuredContent"];
        let reused = &responses[1]["result"]["structuredContent"];
        assert_eq!(first["ok"], true);
        assert_eq!(reused["ok"], true);
        let session_id = first["data"]["sessionId"].as_str().unwrap();
        assert!(!session_id.is_empty());
        assert_eq!(reused["data"]["sessionId"], session_id);
        assert_eq!(reused["data"]["expiresAt"], first["data"]["expiresAt"]);
        assert_eq!(reused["evidence"]["idempotentReplay"], true);
        let stop = runtime.run_tool("observe.stop", &json!({"sessionId":session_id}));
        assert_eq!(stop["data"]["stopped"], true);

        let mut output = Vec::new();
        server.serve(Cursor::new(format!("{}\n", request(3))), &mut output).unwrap();
        let response: Value = serde_json::from_slice(&output).unwrap();
        let restarted = &response["result"]["structuredContent"];
        assert_eq!(restarted["ok"], true);
        assert_ne!(restarted["data"]["sessionId"], session_id);
        let stop = runtime.run_tool("observe.stop", &json!({"sessionId":restarted["data"]["sessionId"]}));
        assert_eq!(stop["data"]["stopped"], true);
    }

    #[test]
    fn workflow_target_binding_preflights_effective_arguments_without_desktop_access() {
        let dir = WorkflowAuditDir::new();
        let mut env = dir.runtime_env();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS".into(), "1".into());
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);
        let check = |args: &Value| {
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"workflow.run","arguments":args}});
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let mut response: Value = serde_json::from_slice(&output).unwrap();
            let result = response["result"]["structuredContent"].take();
            assert_eq!(result["evidence"]["stepsRun"], 0, "{result}");
            assert_eq!(result["evidence"]["dispatched"], false);
            result
        };
        let args = json!({"dryRun":true,"evidenceLevel":"standard","steps":[
            {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"fixture","query":{"automationId":"Save"}}},
            {"tool":"target.read","targetFromStep":0,"arguments":{"includeValue":true}},
            {"tool":"target.preview","targetFromStep":0},
            {"tool":"screenshot.capture","targetFromStep":0},
            {"tool":"action.interact","targetFromStep":0,"arguments":{"action":"scrollIntoView","executionMode":"semantic"}},
            {"tool":"action.setValue","targetFromStep":0,"arguments":{"value":""}},
            {"tool":"action.select","targetFromStep":0,"arguments":{"value":"choice"}}
        ]});
        assert_eq!(check(&args)["data"]["targetBindings"], json!({"1":0,"2":0,"3":0,"4":0,"5":0,"6":0}));
        for patch in [
            json!({"stepIndex":1,"arguments":{"targetId":"other"}}),
            json!({"stepIndex":3,"arguments":{"windowHandleHash":"other"}}),
            json!({"stepIndex":1,"arguments":{"maxChars":0}}),
            json!({"stepIndex":0,"arguments":{"kind":"point"}}),
            json!({"stepIndex":4,"arguments":{"action":"invalid"}}),
            json!({"stepIndex":4,"arguments":{"targetId":"other"}}),
        ] {
            for dry_run in [false,true] {
                let mut invalid = args.clone();
                invalid["dryRun"] = json!(dry_run);
                invalid["recoveryPatches"] = json!([patch]);
                let rejected = check(&invalid);
                assert_eq!(rejected["error"]["code"], "validation_failed", "{rejected}");
            }
        }
        // A session or dynamically selected window can scope the UIA resolve source.
        let scoped = json!({"dryRun":true,"evidenceLevel":"standard","steps":[
            {"tool":"window.list","arguments":{"processId":42}},
            {"tool":"observe.start","windowFromStep":0,"arguments":{"includeWindowSummary":false}},
            {"tool":"target.resolve","sessionFromStep":1,"arguments":{"kind":"uia"}},
            {"tool":"target.read","targetFromStep":2}
        ]});
        assert_eq!(check(&scoped)["data"]["targetBindings"], json!({"3":2}));
        let mut disabled_env = dir.runtime_env();
        disabled_env.insert("WINDOWS_CONTROL_MCP_PROFILE".into(), "manual".into());
        disabled_env.insert("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW".into(), "1".into());
        disabled_env.insert("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER".into(), "1".into());
        disabled_env.insert("WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS".into(), "0".into());
        let disabled_runtime = Runtime::new(disabled_env);
        let disabled_server = Server::new(&disabled_runtime);
        for tool in ["action.setValue", "action.select"] {
            for source in [
                json!({"kind":"uia","windowHandleHash":"fixture"}),
                json!({"kind":"dom","query":{"selector":"#entry"}}),
            ] {
                let form = json!({"dryRun":true,"evidenceLevel":"standard","steps":[
                    {"tool":"target.resolve","arguments":source},
                    {"tool":tool,"targetFromStep":0,"arguments":{"value":""}}
                ]});
                assert_eq!(check(&form)["data"]["targetBindings"], json!({"1":0}));
                // Validate the final patched arguments, not an invalid initial value.
                let mut corrected = form.clone();
                corrected["steps"][1]["arguments"]["value"] = Value::Null;
                corrected["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{"value":""}}]);
                assert_eq!(check(&corrected)["ok"], true);
                for dry_run in [false, true] {
                    let mut disabled = form.clone();
                    disabled["dryRun"] = json!(dry_run);
                    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                        "params":{"name":"workflow.run","arguments":disabled}});
                    let mut output = Vec::new();
                    disabled_server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
                    let response: Value = serde_json::from_slice(&output).unwrap();
                    let result = &response["result"]["structuredContent"];
                    assert_eq!(result["error"]["code"], "capability_disabled", "{result}");
                    assert_eq!(result["evidence"]["failedStepIndex"], 1);
                    assert_eq!(result["evidence"]["stepsRun"], 0);
                    assert_eq!(result["evidence"]["dispatched"], false);
                    for patch in [
                        json!({"value":null}), json!({"value":7}), json!({"value":false}),
                        json!({"timeoutMs":49}), json!({"timeoutMs":5001}),
                        json!({"targetId":"other"}), json!({"windowHandleHash":"other"}),
                    ] {
                        let field = patch.as_object().unwrap().keys().next().unwrap().clone();
                        let mut invalid = form.clone();
                        invalid["dryRun"] = json!(dry_run);
                        invalid["recoveryPatches"] = json!([{"stepIndex":1,"arguments":patch}]);
                        let result = check(&invalid);
                        assert_eq!(result["error"]["code"], "validation_failed", "{result}");
                        assert_eq!(result["evidence"]["inputPath"], format!("$.steps[1].arguments.{field}"));
                    }
                    let mut missing = form.clone();
                    missing["dryRun"] = json!(dry_run);
                    missing["steps"][1]["arguments"] = json!({});
                    let result = check(&missing);
                    assert_eq!(result["error"]["code"], "validation_failed", "{result}");
                    assert_eq!(result["evidence"]["inputPath"], "$.steps[1].arguments.value");
                }
            }
        }
        assert!(!dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn workflow_window_capture_preflights_effective_selectors_before_any_dispatch() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let check = |args: &Value| {
            let params = json!({"name":"workflow.run", "arguments":args});
            let mut response = server.handle(json!(1), "tools/call", &params);
            let result = response["result"]["structuredContent"].take();
            assert_eq!(result["evidence"]["stepsRun"], 0, "{result}");
            assert_eq!(result["evidence"]["dispatched"], false);
            result
        };
        let mut args = json!({"dryRun":true, "evidenceLevel":"standard", "steps":[
            {"tool":"window.list", "arguments":{"titleExact":"Report"}},
            {"tool":"screenshot.capture", "windowFromStep":0, "arguments":{
                "region":{"left":0,"top":0,"width":48,"height":16}
            }}
        ]});
        let list = check(&args);
        assert_eq!(list["data"]["windowBindings"], json!({"1":0}), "{list}");
        args["steps"][0] = json!({"tool":"observe.waitFor", "arguments":{
            "condition":"window_present", "query":{"className":"Report"}
        }});
        let wait = check(&args);
        assert_eq!(wait["data"]["windowBindings"], json!({"1":0}), "{wait}");
        for field in ["targetId", "windowHandleHash"] {
            let mut conflict = args.clone();
            conflict["recoveryPatches"] = json!([{"stepIndex":1,"arguments":{(field):"other"}}]);
            let path = format!("$.steps[1].arguments.{field}");
            assert_eq!(check(&conflict)["evidence"]["inputPath"], path);
            conflict["steps"][1]["arguments"][field] = json!("other");
            conflict.as_object_mut().unwrap().remove("recoveryPatches");
            assert_eq!(check(&conflict)["evidence"]["inputPath"], path);
        }
        args["steps"][0] = json!({"tool":"health"});
        args["steps"][1] = json!({"tool":"screenshot.capture"});
        assert_eq!(check(&args)["evidence"]["inputPath"], "$.steps[1].arguments.windowHandleHash");
        for field in ["targetId", "windowHandleHash"] {
            args["steps"][1]["arguments"] = json!({(field):"fixture"});
            assert_eq!(check(&args)["ok"], true);
            args["steps"][1]["arguments"][field] = json!("  ");
            assert_eq!(check(&args)["evidence"]["inputPath"], format!("$.steps[1].arguments.{field}"));
        }
    }

    #[test]
    fn workflow_window_polling_preflights_the_effective_query_without_a_session() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let preview = |args: &Value| {
            let params = json!({"name":"workflow.run", "arguments":args});
            let mut response = server.handle(json!(1), "tools/call", &params);
            let result = response["result"]["structuredContent"].take();
            assert_eq!(result["evidence"]["stepsRun"], 0, "{result}");
            assert_eq!(result["evidence"]["dispatched"], false);
            result
        };
        let mut args = json!({"dryRun":true,"evidenceLevel":"standard","steps":[
            {"tool":"window.list","arguments":{"titleExact":"Report"}},
            {"tool":"observe.waitFor","windowFromStep":0}
        ]});
        for source in [args["steps"][0].clone(), json!({"tool":"observe.waitFor","arguments":{
            "condition":"window_present","query":{"processId":42,"titleExact":"Report"}
        }})] {
            args["steps"][0] = source;
            for query in [
                json!({"condition":"text_present","query":{"text":"OK"}}),
                json!({"condition":"image_present","query":{"templatePath":"missing.png"}}),
                json!({"condition":"frame_changed","query":{"region":{"left":0,"top":0,"width":8,"height":8}}}),
                json!({"condition":"uia_enabled","query":{"automationId":"save"}}),
            ] {
                args["steps"][1]["arguments"] = query;
                let result = preview(&args);
                assert_eq!(result["ok"], true, "{result}");
                assert_eq!(result["data"]["windowBindings"], json!({"1":0}));
                assert!(result["data"].get("sessionBindings").is_none());
            }
        }
        for (patch, field) in [
            (json!({"sessionId":"other"}), "sessionId"),
            (json!({"windowHandleHash":"other"}), "windowHandleHash"),
            (json!({"query":{"windowHandleHash":"other","automationId":"save"}}), "query.windowHandleHash"),
            (json!({"condition":"window_present"}), "condition"),
            (json!({"condition":"window_absent"}), "condition"),
            (json!({"condition":"image_absent","query":{"templatePath":" "}}), "query.templatePath"),
            (json!({"condition":"frame_changed","query":{"region":null}}), "query.region"),
        ] {
            let mut patched = args.clone();
            patched["recoveryPatches"] = json!([{"stepIndex":1,"arguments":patch}]);
            let failure = preview(&patched);
            assert_eq!(failure["error"]["code"], "validation_failed", "{failure}");
            assert_eq!(failure["evidence"]["inputPath"], format!("$.steps[1].arguments.{field}"), "{failure}");
        }
        args["steps"][1]["sessionFromStep"] = json!(0);
        assert_eq!(preview(&args)["evidence"]["inputPath"], "$.steps[1].windowFromStep");
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn workflow_previews_filtered_window_bindings_and_rejects_conflicting_scopes() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let tools = server.handle(json!(1), "tools/list", &json!({}));
        let workflow = tools["result"]["tools"].as_array().unwrap().iter()
            .find(|tool| tool["name"] == "workflow.run").unwrap();
        let binding = &workflow["inputSchema"]["properties"]["steps"]["items"]["properties"]["windowFromStep"];
        assert_eq!(binding["type"], "integer");
        assert_eq!(binding["minimum"], 0);
        assert_eq!(binding["maximum"], 18);
        assert!(binding["description"].as_str().unwrap().contains("non-DOM target.resolve"));
        assert!(binding["description"].as_str().unwrap().contains("window.setBounds"));

        let preview = |args: &Value| {
            let params = json!({"name":"workflow.run", "arguments":args});
            let mut response = server.handle(json!(2), "tools/call", &params);
            let result = response["result"]["structuredContent"].take();
            assert_eq!(result["evidence"]["stepsRun"], 0, "{result}");
            assert_eq!(result["evidence"]["dispatched"], false);
            result
        };
        let mut args = json!({"dryRun":true, "evidenceLevel":"standard", "steps":[
            {"tool":"window.list"},
            {"tool":"observe.start", "windowFromStep":0, "arguments":{"includeUiaEvents":true}},
            {"tool":"observe.waitFor", "sessionFromStep":1, "arguments":{
                "condition":"uia_present", "query":{"name":"Save"}
            }},
            {"tool":"observe.stop", "sessionFromStep":1}
        ]});
        assert_eq!(preview(&args)["error"]["code"], "validation_failed");
        for filter in [
            json!({"processId":42}), json!({"titleContains":"Report"}),
            json!({"titleExact":"Report"}), json!({"processName":"Editor"}), json!({"className":"#32770"}),
            json!({"windowHandleHash":"abc"}),
        ] {
            args["steps"][0]["arguments"] = filter;
            let plan = preview(&args);
            assert_eq!(plan["ok"], true, "{plan}");
            assert_eq!(plan["data"]["windowBindings"], json!({"1":0}));
            assert_eq!(plan["data"]["sessionBindings"], json!({"2":1, "3":1}));
        }
        let mut wait = args.clone();
        wait["steps"][0] = json!({"tool":"observe.waitFor", "arguments":{
            "condition":"window_absent", "query":{"className":"Dialog"}
        }});
        assert_eq!(preview(&wait)["evidence"]["inputPath"], "$.steps[1].windowFromStep");
        wait["recoveryPatches"] = json!([{"stepIndex":0,"arguments":{"condition":"window_present"}}]);
        let patched = preview(&wait);
        assert_eq!(patched["ok"], true, "{patched}");
        assert_eq!(patched["data"]["windowBindings"], json!({"1":0}));
        assert_eq!(patched["data"]["sessionBindings"], json!({"2":1, "3":1}));
        let mut direct = json!({"dryRun":true,"evidenceLevel":"standard","steps":[
            {"tool":"window.list","arguments":{"titleExact":"Report"}},
            {"tool":"target.resolve","windowFromStep":0,"arguments":{"kind":"uia","query":{"automationId":"save"}}}
        ]});
        for source in [direct["steps"][0].clone(), json!({"tool":"observe.waitFor","arguments":{
            "condition":"window_present","query":{"className":"Dialog"}
        }})] {
            direct["steps"][0] = source;
            let result = preview(&direct);
            assert_eq!(result["ok"], true, "{result}");
            assert_eq!(result["data"]["windowBindings"], json!({"1":0}));
            assert!(result["data"].get("sessionBindings").is_none());
            assert!(result["data"].get("targetIds").is_none());
        }
        for (patch, field) in [
            (json!({"sessionId":"other"}), "sessionId"),
            (json!({"windowHandleHash":"other"}), "windowHandleHash"),
            (json!({"query":{"windowHandleHash":"other"}}), "query.windowHandleHash"),
            (json!({"kind":"dom"}), "kind"),
            (json!({"kind":"point"}), "bounds"),
        ] {
            direct["recoveryPatches"] = json!([{"stepIndex":1,"arguments":patch}]);
            let result = preview(&direct);
            assert_eq!(result["error"]["code"], "validation_failed", "{result}");
            assert_eq!(result["evidence"]["inputPath"], format!("$.steps[1].arguments.{field}"));
        }
        direct.as_object_mut().unwrap().remove("recoveryPatches");
        direct["steps"][1]["sessionFromStep"] = json!(0);
        assert_eq!(preview(&direct)["evidence"]["inputPath"], "$.steps[1].windowFromStep");
        let mut blank = args.clone();
        blank["steps"][0]["arguments"] = json!({"processName":" \t "});
        let rejected = preview(&blank);
        assert_eq!(rejected["error"]["code"], "validation_failed");
        assert_eq!(rejected["evidence"]["inputPath"], "$.steps[0].arguments.processName");
        for field in ["requestKey", "windowHandleHash"] {
            let mut conflict = args.clone();
            conflict["steps"][1]["arguments"][field] = json!("fixture");
            assert_eq!(preview(&conflict)["error"]["code"], "validation_failed", "{field}");
        }
        args["recoveryPatches"] = json!([{
            "stepIndex":2, "arguments":{"query":{"windowHandleHash":"fixture", "name":"Save"}}
        }]);
        let rejected = preview(&args);
        assert_eq!(rejected["error"]["code"], "validation_failed");
        assert_eq!(rejected["evidence"]["inputPath"], "$.steps[2].arguments.query.windowHandleHash");
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn stdio_workflow_previews_native_wait_binding_and_rejects_a_patched_window_mismatch() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let tools = server.handle(json!(1), "tools/list", &json!({}));
        let workflow = tools["result"]["tools"].as_array().unwrap().iter()
            .find(|tool| tool["name"] == "workflow.run").unwrap();
        let binding = &workflow["inputSchema"]["properties"]["steps"]["items"]["properties"]["sessionFromStep"];
        assert!(binding["description"].as_str().unwrap().contains("observe.waitFor"));

        let mut request = json!({
            "jsonrpc":"2.0", "id":2, "method":"tools/call",
            "params":{"name":"workflow.run", "arguments":{
                "dryRun":true, "evidenceLevel":"standard", "steps":[
                    {"tool":"observe.start", "arguments":{
                        "includeUiaEvents":true, "includeWindowSummary":false, "windowHandleHash":"fixture-window"
                    }},
                    {"tool":"observe.waitFor", "sessionFromStep":0, "arguments":{
                        "condition":"uia_present", "query":{"windowHandleHash":"fixture-window", "name":"Save"}
                    }},
                    {"tool":"observe.stop", "sessionFromStep":0}
                ]
            }}
        });
        let preview = request.to_string();
        request["id"] = json!(3);
        request["params"]["arguments"]["recoveryPatches"] = json!([{
            "stepIndex":1, "arguments":{"query":{"windowHandleHash":"other-fixture", "name":"Save"}}
        }]);
        let input = format!("{preview}\n{request}\n");
        let mut output = Vec::new();
        server.serve(Cursor::new(input), &mut output).unwrap();
        let replies: Vec<Value> = String::from_utf8(output).unwrap().lines()
            .map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(replies.len(), 2);
        let plan = &replies[0]["result"]["structuredContent"];
        assert_eq!(plan["ok"], true, "{plan}");
        assert_eq!(plan["data"]["sessionBindings"], json!({"1":0, "2":0}));
        let rejected = &replies[1]["result"]["structuredContent"];
        assert_eq!(replies[1]["result"]["isError"], true);
        assert_eq!(rejected["error"]["code"], "validation_failed");
        assert_eq!(rejected["evidence"]["inputPath"], "$.steps[1].arguments.query.windowHandleHash");
        for result in [plan, rejected] {
            assert_eq!(result["evidence"]["stepsRun"], 0);
            assert_eq!(result["evidence"]["dispatched"], false);
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn stdio_workflow_binds_observation_reads_and_stop_to_an_earlier_start() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let call = |id: i32, name: &str, arguments: &Value| {
            let request = json!({
                "jsonrpc":"2.0", "id":id, "method":"tools/call",
                "params":{"name":name, "arguments":arguments}
            });
            let mut output = Vec::new();
            server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
            let mut reply: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(reply["id"], id);
            let content = reply["result"]["structuredContent"].take();
            assert_eq!(reply["result"]["isError"], !content["ok"].as_bool().unwrap());
            content
        };
        let mut args = json!({
            "evidenceLevel":"standard", "idempotencyKey":"workflow-bound-session",
            "steps":[
                {"tool":"observe.start", "arguments":{"includeWindowSummary":false}},
                {"tool":"observe.snapshot", "sessionFromStep":0, "arguments":{"cachedOnly":true}},
                {"tool":"observe.events", "sessionFromStep":0, "arguments":{"cachedOnly":true}},
                {"tool":"observe.stop", "sessionFromStep":0}
            ]
        });
        let mut conflict = args.clone();
        conflict["steps"][3]["arguments"] = json!({"sessionId":"explicit-session"});
        let rejected = call(1, "workflow.run", &conflict);
        assert_eq!(rejected["error"]["code"], "validation_failed");
        assert_eq!(rejected["evidence"]["stepsRun"], 0);
        assert_eq!(rejected["evidence"]["dispatched"], false);
        assert!(rejected["evidence"].get("stepReceipts").is_none());

        args["dryRun"] = json!(true);
        let plan = call(2, "workflow.run", &args);
        assert_eq!(plan["ok"], true, "{}", plan["error"]);
        assert_eq!(plan["data"]["sessionBindings"], json!({"1":0, "2":0, "3":0}));
        assert_eq!(plan["evidence"]["stepsRun"], 0);
        assert!(!audit_dir.path.join("audit.jsonl").exists());

        args["dryRun"] = json!(false);
        args["expectedPlanId"] = plan["data"]["planId"].clone();
        let fresh = call(3, "workflow.run", &args);
        assert_eq!(fresh["ok"], true, "{}", fresh["error"]);
        let session_id = fresh["data"]["observationSessionIds"]["0"].as_str().unwrap();
        assert!(!session_id.is_empty());
        assert_eq!(fresh["evidence"]["stepsRun"], 4);
        let receipts = &fresh["evidence"]["stepReceipts"];
        for (index, step) in args["steps"].as_array().unwrap().iter().enumerate() {
            let receipt = &receipts[index.to_string()];
            assert_eq!(receipt["tool"], step["tool"]);
            assert_eq!(receipt["result"]["ok"], true);
        }
        // The initial session_started event is retained even without window enumeration.
        assert_eq!(receipts["1"]["eventCursor"], 1);
        assert_eq!(receipts["2"]["nextCursor"], 1);
        assert_eq!(receipts["2"]["missedEvents"], 0);
        assert_eq!(receipts["2"]["totalEvents"], 1);
        assert_eq!(receipts["1"]["result"]["evidence"]["cacheOnly"], true);
        for index in ["1", "2"] {
            assert_eq!(receipts[index]["sessionFromStep"], 0);
            let evidence = &receipts[index]["result"]["evidence"];
            assert_eq!(evidence["nativeEventBufferDrained"], false);
            assert_eq!(evidence["windowRefreshApplied"], false);
        }
        assert_eq!(receipts["3"]["result"]["evidence"]["releasedBuffers"], true);

        args["replayOnly"] = json!(true);
        let replay = call(4, "workflow.run", &args);
        assert_eq!(replay["data"]["replayed"], true);
        assert_eq!(replay["data"]["observationSessionIds"]["0"], session_id);
        assert_eq!(replay["evidence"]["stepsRun"], 0);
        assert!(replay["evidence"].get("stepReceipts").is_none());
        let read = call(5, "observe.snapshot", &json!({"sessionId":session_id, "cachedOnly":true}));
        assert_eq!(read["error"]["code"], "target_not_found");
        assert_eq!(read["evidence"]["degradedReason"], "observation_session_unavailable");
        assert_eq!(std::fs::read_to_string(audit_dir.path.join("audit.jsonl")).unwrap().lines().count(), 1);
    }

    #[test]
    fn stdio_workflow_returns_a_bound_target_for_preview_after_stop_without_auditing_it() {
        let audit_dir = WorkflowAuditDir::new();
        let mut env = audit_dir.runtime_env();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".into(), "1".into());
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);
        let mut request = json!({
            "jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params":{"name":"workflow.run", "arguments":{
                "evidenceLevel":"standard", "idempotencyKey":"workflow-bound-point", "steps":[
                    {"tool":"observe.start", "arguments":{"includeWindowSummary":false, "windowHandleHash":"fixture-window"}},
                    {"tool":"target.resolve", "sessionFromStep":0, "arguments":{
                        "kind":"point", "bounds":{"left":12, "top":34, "width":0, "height":0}
                    }},
                    {"tool":"observe.stop", "sessionFromStep":0}
                ]
            }}
        });
        let first = request.to_string();
        request["id"] = json!(2);
        request["params"]["arguments"]["evidenceLevel"] = json!("summary");
        request["params"]["arguments"]["replayOnly"] = json!(true);
        let mut output = Vec::new();
        server.serve(Cursor::new(format!("{first}\n{request}\n")), &mut output).unwrap();
        let replies: Vec<Value> = String::from_utf8(output).unwrap().lines()
            .map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(replies.len(), 2);
        let fresh = &replies[0]["result"]["structuredContent"];
        assert_eq!(fresh["ok"], true, "{}", fresh["error"]);
        let target_id = fresh["data"]["targetIds"]["1"].as_str().unwrap();
        assert!(!target_id.is_empty());
        assert_eq!(fresh["evidence"]["stepReceipts"]["2"]["result"]["evidence"]["releasedBuffers"], true);
        let replay = &replies[1]["result"]["structuredContent"];
        assert_eq!(replay["summary"]["replayed"], true);
        assert_eq!(replay["summary"]["targetIds"], json!({"1":target_id}));
        assert_eq!(replay["evidence"]["stepsRun"], 0);
        assert!(replay["evidence"].get("stepReceipts").is_none());

        let preview = server.handle(json!(3), "tools/call", &json!({
            "name":"target.preview", "arguments":{"targetId":target_id}
        }));
        let content = &preview["result"]["structuredContent"];
        assert_eq!(content["evidenceLevel"], "summary");
        let target = &content["summary"]["target"];
        assert_eq!(target["windowHandleHash"], "fixture-window");
        assert_eq!(target["bounds"]["left"], 12);
        let audit = workflow_audit_summary(&runtime, &fresh["data"]["planId"]);
        assert_eq!(audit, json!({"observationSessionIds":fresh["data"]["observationSessionIds"]}));

        let workflow = server.handle(json!(4), "tools/call", &json!({
            "name":"workflow.run", "arguments":{"steps":[
                {"tool":"target.preview", "arguments":{"targetId":target_id}}
            ]}
        }));
        let receipt = &workflow["result"]["structuredContent"]["evidence"]["stepReceipts"]["0"]["result"];
        assert_eq!(receipt["ok"], true);
        assert!(receipt.get("data").is_none());
        assert!(receipt["evidence"].get("target").is_none());
        for fields in [&content["summary"], &content["evidence"], &receipt["evidence"]] {
            assert_eq!(fields["cacheOnly"], true);
            assert_eq!(fields["liveReadAttempted"], false);
            assert!(fields["cacheAgeMs"].is_u64());
        }
    }

    #[test]
    fn workflow_observation_ids_allow_stop_and_replay_without_reopening() {
        let audit_dir = WorkflowAuditDir::new();
        let mut env = audit_dir.runtime_env();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".into(), "1".into());
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);
        let start = json!({"tool":"observe.start","arguments":{"includeWindowSummary":false}});
        let mut call = json!({
            "name": "workflow.run",
            "arguments": {
                "steps": [start, {"tool":"health"}, start],
                "idempotencyKey": "workflow-observe",
            }
        });
        let fresh = server.handle(json!(1), "tools/call", &call);
        let result = &fresh["result"]["structuredContent"];
        assert_eq!(result["ok"], true);
        let ids = &result["summary"]["observationSessionIds"];
        assert_eq!(ids.as_object().map(|map| map.len()), Some(2));
        assert_ne!(ids["0"], ids["2"]);
        let audit = workflow_audit_summary(&runtime, &result["summary"]["planId"]);
        assert_eq!(audit, json!({"observationSessionIds": ids}));
        for index in ["0", "2"] {
            let stop = runtime.run_tool("observe.stop", &json!({"sessionId":audit["observationSessionIds"][index]}));
            assert_eq!(stop["data"]["stopped"], true);
        }

        call["arguments"]["evidenceLevel"] = json!("standard");
        let replay = server.handle(json!(2), "tools/call", &call);
        let result = &replay["result"]["structuredContent"];
        assert_eq!(result["data"]["observationSessionIds"], *ids);
        assert_eq!(result["data"]["replayed"], true);
        assert_eq!(result["evidence"]["stepsRun"], 0);
        assert!(result["evidence"].get("stepReceipts").is_none());
        let stop = runtime.run_tool("observe.stop", &json!({"sessionId":ids["0"]}));
        assert_eq!(stop["data"]["stopped"], false);
    }

    #[test]
    fn workflow_always_run_stops_only_its_session_and_preserves_the_first_error() {
        let audit_dir = WorkflowAuditDir::new();
        let mut env = audit_dir.runtime_env();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".into(), "1".into());
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);
        let start = json!({"tool":"observe.start","arguments":{"includeWindowSummary":false}});
        let mut call = json!({"name":"workflow.run", "arguments":{
            "idempotencyKey":"stop-on-error", "steps":[start, start,
                {"tool":"target.preview", "arguments":{"targetId":"point:missing"}},
                start,
                {"tool":"observe.stop", "sessionFromStep":0},
                {"tool":"observe.stop", "sessionFromStep":1, "alwaysRun":true},
                {"tool":"observe.stop", "sessionFromStep":3, "alwaysRun":true}
            ]
        }});
        let failed = server.handle(json!(1), "tools/call", &call);
        let result = &failed["result"]["structuredContent"];
        assert_eq!(result["error"]["code"], "target_not_found");
        let ev = &result["evidence"];
        assert_eq!(ev["failedStepIndex"], 2);
        assert_eq!(ev["stepsRun"], 4);
        assert_eq!(ev["stepReceipts"]["5"]["afterFailure"], true);
        assert_eq!(ev["stepReceipts"]["5"]["sessionFromStep"], 1);
        let stops = json!({"5":{"sessionFromStep":1,"afterFailure":true,"ok":true,"releasedBuffers":true}});
        assert_eq!(ev["observationStops"], stops);
        let ids = &ev["observationSessionIds"];
        assert_eq!(ids.as_object().unwrap().len(), 2);
        for (id, replay) in [(2, false), (3, true)] {
            call["arguments"]["replayOnly"] = json!(replay);
            let retry = server.handle(json!(id), "tools/call", &call);
            let evidence = &retry["result"]["structuredContent"]["evidence"];
            assert_eq!(evidence["stepsRun"], 0);
            assert_eq!(evidence["priorFailure"]["observationStops"], stops);
            assert_eq!(evidence["priorFailure"]["observationSessionIds"], *ids);
        }
        let audit = workflow_audit_summary(&runtime, &ev["planId"]);
        assert_eq!(audit["observationStops"], stops);
        assert_eq!(audit["failedStepIndex"], 2);
        for (source, active) in [("0", true), ("1", false)] {
            let stop = runtime.run_tool("observe.stop", &json!({"sessionId":ids[source]}));
            assert_eq!(stop["data"]["stopped"], active);
        }
    }

    #[test]
    fn workflow_observation_ids_allow_cleanup_after_later_failure() {
        let audit_dir = WorkflowAuditDir::new();
        let mut env = audit_dir.runtime_env();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".into(), "1".into());
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);
        let start = json!({"tool":"observe.start","arguments":{"includeWindowSummary":false}});
        let call = json!({
            "name": "workflow.run",
            "arguments": {"idempotencyKey":"workflow-observe-failure", "steps": [
                start,
                {"tool":"target.preview","arguments":{"targetId":"point:missing"}},
                start
            ]}
        });
        let failed = server.handle(json!(1), "tools/call", &call);
        let result = &failed["result"]["structuredContent"];
        assert_eq!(result["ok"], false);
        let evidence = &result["evidence"];
        assert_eq!(evidence["failedStepIndex"], 1);
        assert!(evidence["stepReceipts"]["0"]["result"].get("data").is_none());
        let missing = &evidence["stepReceipts"]["1"]["result"];
        assert_eq!(missing["error"]["code"], "target_not_found");
        assert!(missing["evidence"].get("cacheAgeMs").is_none());
        let ids = &evidence["observationSessionIds"];
        assert_eq!(ids.as_object().map(|map| map.len()), Some(1));
        let audit = workflow_audit_summary(&runtime, &evidence["planId"]);
        assert_eq!(audit, json!({
            "failedStepIndex": 1, "failedStep": "target.preview", "sideEffectObserved": true,
            "observationSessionIds": ids,
        }));
        let stop = runtime.run_tool("observe.stop", &json!({"sessionId":audit["observationSessionIds"]["0"]}));
        assert_eq!(stop["data"]["stopped"], true);

        let retry = server.handle(json!(2), "tools/call", &call);
        let result = &retry["result"]["structuredContent"];
        assert_eq!(result["ok"], false);
        assert_eq!(result["evidence"]["stepsRun"], 0);
        assert_eq!(result["evidence"]["priorFailure"]["observationSessionIds"], *ids);
        assert_eq!(workflow_audit_summary(&runtime, &evidence["planId"]), audit);
        let stop = runtime.run_tool("observe.stop", &json!({"sessionId":ids["0"]}));
        assert_eq!(stop["data"]["stopped"], false);
    }

    #[test]
    fn stdio_replay_only_reports_a_missing_receipt_without_starting_workflow() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let request = json!({
            "jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params":{"name":"workflow.run", "arguments":{
                "steps":[{"tool":"health", "arguments":{}}],
                "idempotencyKey":"lost-response", "replayOnly":true
            }}
        });
        let mut output = Vec::new();
        Server::new(&runtime).serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
        let response: Value = serde_json::from_slice(&output).unwrap();
        let result = &response["result"];
        assert_eq!(result["isError"], true);
        let receipt = &result["structuredContent"];
        assert_eq!(receipt["error"]["recoverable"], false);
        assert_eq!(receipt["evidence"]["degradedReason"], "idempotency_receipt_unavailable");
        assert_eq!(receipt["evidence"]["stepsRun"], 0);
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn stdio_workflow_health_summary_and_replay_keep_existing_data_without_new_receipts() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        assert!(runtime.list_mcp_tools().iter().any(|tool| tool.name == "workflow.run"));
        let server = Server::new(&runtime);
        let health_tool = wcm_core::tool_by_name("health").unwrap();
        let arguments = json!({
            "steps": [{ "tool": "health", "arguments": {} }],
            "idempotencyKey": "stdio-workflow-health-replay"
        });
        let mut replay_arguments = arguments.clone();
        replay_arguments["evidenceLevel"] = json!("standard");
        let requests = [
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "workflow.run", "arguments": arguments }
            }),
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": { "name": "workflow.run", "arguments": replay_arguments }
            }),
        ];
        let input = format!("{}\n{}\n", requests[0], requests[1]);
        let mut output = Vec::new();
        server.serve(Cursor::new(input), &mut output).unwrap();
        assert!(audit_dir.path.join("audit.jsonl").is_file());
        let responses: Vec<Value> = String::from_utf8(output).unwrap().lines()
            .map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(responses.len(), 2);
        for (offset, response) in responses.iter().enumerate() {
            assert_eq!(response["id"], json!(offset + 1));
            assert_eq!(response["result"]["isError"], json!(false));
            assert_eq!(response["result"]["structuredContent"]["ok"], json!(true));
        }
        let fresh = &responses[0]["result"]["structuredContent"];
        assert_eq!(fresh["evidenceLevel"], json!("summary"));
        assert!(fresh.get("data").is_none());
        assert_eq!(fresh["summary"]["replayed"], json!(false));
        assert_eq!(fresh["summary"]["stepsCount"], json!(1));
        assert_eq!(fresh["evidence"]["stepsRun"], json!(1));
        assert_eq!(fresh["evidence"]["verified"], json!(false));
        for key in ["route", "foregroundPreserved", "cursorPreserved", "backgroundSafe"] {
            assert!(fresh["evidence"].get(key).is_none(), "workflow must not assert endpoint safety");
        }
        let receipts = fresh["evidence"]["stepReceipts"].as_object().unwrap();
        assert_eq!(receipts.len(), 1);
        let receipt = receipts.get("0").unwrap();
        assert_eq!(receipt["index"], json!(0));
        assert_eq!(receipt["tool"], json!("health"));
        assert_eq!(receipt["result"]["ok"], json!(true));
        assert_eq!(receipt["result"]["capability"], json!(health_tool.capability));
        assert_eq!(receipt["result"]["provider"], json!(health_tool.provider));
        assert!(receipt["result"].get("data").is_none());
        assert!(receipt["result"].get("error").is_none());
        assert_eq!(receipt["result"]["warningsCount"], json!(0));
        let replay = &responses[1]["result"]["structuredContent"];
        assert_eq!(replay["evidenceLevel"], json!("standard"));
        assert_eq!(replay["data"]["replayed"], json!(true));
        assert_eq!(replay["evidence"]["replayed"], json!(true));
        assert_eq!(replay["evidence"]["sourceAuditId"], fresh["evidence"]["auditId"]);
        assert_eq!(replay["evidence"]["stepsRun"], 0);
        assert_eq!(replay["evidence"]["dispatched"], false);
        assert_eq!(replay["evidence"]["verified"], false);
        assert_eq!(replay["evidence"]["visualChangeObserved"], Value::Null);
        assert!(replay["evidence"].get("stepReceipts").is_none());
        assert!(replay["data"].get("stepReceipts").is_none());
        // Replay keeps historical data.steps; it does not collect fresh tool receipts.
        assert_eq!(replay["data"]["stepsRun"], json!(1));
        assert_eq!(
            replay["data"]["steps"],
            json!([{ "index": 0, "tool": "health", "ok": true }]),
        );
    }

    fn stdio_point_preview(server: &Server<'_>, mut args: Value) -> Value {
        args["resolve"] = json!({"kind":"point", "bounds":{"left":1,"top":1,"width":0,"height":0}});
        args["action"] = json!({"type":"preview"});
        let request = json!({
            "jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params":{"name":"automation.step", "arguments":args},
        });
        let mut output = Vec::new();
        server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
        let mut reply: Value = serde_json::from_slice(&output).unwrap();
        let content = reply["result"]["structuredContent"].take();
        assert_eq!(reply["result"]["isError"], !content["ok"].as_bool().unwrap());
        content
    }

    #[test]
    fn stdio_automation_step_audit_is_opt_in_queryable_and_not_repeated_on_replay() {
        let audit_dir = WorkflowAuditDir::new();
        let mut env = audit_dir.runtime_env();
        env.insert("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY".into(), "1".into());
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);
        let tools = server.handle(json!(1), "tools/list", &json!({}));
        let step = tools["result"]["tools"].as_array().unwrap().iter()
            .find(|tool| tool["name"] == "automation.step").unwrap();
        let option = &step["inputSchema"]["properties"]["recordAudit"];
        assert_eq!(option["type"], "boolean");
        assert_eq!(option["default"], false);

        let path = audit_dir.path.join("audit.jsonl");
        let default = stdio_point_preview(&server, json!({"idempotencyKey":"preview-default"}));
        assert_eq!(default["ok"], true, "{default}");
        assert!(!path.exists());

        let mut args = json!({
            "recordAudit":true, "evidenceLevel":"standard", "idempotencyKey":"audited-preview",
            "goal":"private-goal-fixture", "reason":"private-reason-fixture"
        });
        let fresh = stdio_point_preview(&server, args.clone());
        assert_eq!(fresh["ok"], true, "{fresh}");
        assert_eq!(fresh["evidence"]["auditRecorded"], true);
        let audit_id = fresh["evidence"]["auditId"].as_str().unwrap();
        assert!(!audit_id.is_empty());
        assert_eq!(fresh["data"]["auditId"], audit_id);
        let log = std::fs::read_to_string(&path).unwrap();
        for field in ["goal", "reason"] {
            assert!(!log.contains(args[field].as_str().unwrap()));
        }

        args["replayOnly"] = json!(true);
        let replay = stdio_point_preview(&server, args.clone());
        assert_eq!(replay["data"]["replayed"], true);
        assert_eq!(replay["evidence"]["stepsRun"], 0);
        assert_eq!(replay["evidence"]["sourceAuditId"], audit_id);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), log);

        let query = server.handle(json!(2), "tools/call", &json!({
            "name":"audit.query", "arguments":{
                "action":"automation.step", "idempotencyKey":args["idempotencyKey"],
                "includeSummary":true, "evidenceLevel":"standard"
            }
        }));
        let result = &query["result"]["structuredContent"];
        assert_eq!(result["data"]["count"], 1, "{result}");
        let record = &result["data"]["records"][0];
        assert_eq!(record["auditId"], audit_id);
        assert_eq!(record["summary"]["actionDispatched"], false);
    }

    #[test]
    fn value_equals_wait_schema_requires_exact_bounded_string_and_scoped_control() {
        let tool = wcm_core::tool_by_name("observe.waitFor").unwrap();
        let validate = |args: &Value| schema_validation::validate_mcp_tool_arguments(&tool, args);
        for expected in [String::new(), " \t\n".into(), "中文🪟".into(), "🪟".repeat(16384)] {
            for scope in [
                json!({"windowHandleHash":"w", "query":{"automationId":"Entry"}}),
                json!({"query":{"windowHandleHash":"w", "nameExact":"Entry"}}),
                json!({"sessionId":"native-session", "query":{"controlType":"Edit"}}),
            ] {
                let mut args = scope;
                args["condition"] = json!("uia_value_equals");
                args["expectedValue"] = json!(expected);
                assert!(validate(&args).is_none());
            }
        }
        let query = json!({"windowHandleHash":"w", "automationId":"Entry"});
        for (args, path) in [
            (json!({"condition":"uia_value_equals", "query":query}), "$.expectedValue"),
            (json!({"condition":"uia_value_equals", "query":query, "expectedValue":null}), "$.expectedValue"),
            (json!({"condition":"uia_value_equals", "query":query, "expectedValue":1}), "$.expectedValue"),
            (json!({"condition":"uia_value_equals", "query":query, "expectedValue":"🪟".repeat(16385)}), "$.expectedValue"),
            (json!({"condition":"uia_value_equals", "expectedValue":"", "query":{"automationId":"Entry"}}), "$.windowHandleHash"),
            (json!({"condition":"uia_value_equals", "expectedValue":"", "windowHandleHash":"w"}), "$.query"),
            (json!({"condition":"uia_value_equals", "expectedValue":"", "query":{"windowHandleHash":"w"}}), "$.query"),
            (json!({"condition":"uia_value_equals", "expectedValue":"", "sessionId":"s", "query":{"index":0}}), "$.query"),
            (json!({"condition":"uia_value_equals", "query":query, "expectedValue":"", "expectedToggleState":"on"}), "$.expectedToggleState"),
            (json!({"condition":"uia_value_equals", "query":query, "expectedValue":"", "expectedExpansionState":"expanded"}), "$.expectedExpansionState"),
            (json!({"condition":"uia_value_equals", "query":query, "expectedValue":"", "minimumRangeValue":0}), "$.minimumRangeValue"),
            (json!({"condition":"uia_present", "query":query, "expectedValue":""}), "$.expectedValue"),
            (json!({"condition":"uia_range_value", "query":query, "minimumRangeValue":0, "expectedValue":""}), "$.expectedValue"),
        ] {
            assert_eq!(validate(&args).unwrap().path, path);
        }
    }

    #[test]
    fn stdio_value_equals_wait_plans_bind_private_expectation_without_echoing_it() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let marker = "fixture-private-expected-中文🪟";
        let expected = json!({"condition":"uia_value_equals", "expectedValue":marker,
            "query":{"windowHandleHash":"fixture-window", "automationId":"Entry"}});
        let first = stdio_point_preview(&server, json!({"dryRun":true, "evidenceLevel":"standard",
            "verify":{"expected":expected}}));
        assert_eq!(first["ok"], true, "{first}");
        assert_eq!(first["data"]["plannedTools"], json!(["target.resolve", "target.preview", "observe.waitFor"]));
        assert!(!first.to_string().contains(marker));
        let mut changed = expected.clone();
        changed["expectedValue"] = json!("fixture-other-private-expected");
        let mismatch = stdio_point_preview(&server, json!({"dryRun":true, "evidenceLevel":"standard",
            "expectedPlanId":first["data"]["planId"], "verify":{"expected":changed}}));
        assert_eq!(mismatch["error"]["code"], "validation_failed");
        assert_eq!(mismatch["evidence"]["planDiff"]["changed"], true);
        assert!(!mismatch.to_string().contains(marker));
        assert!(!mismatch.to_string().contains("fixture-other-private-expected"));
        let replay_missing = stdio_point_preview(&server, json!({"replayOnly":true,
            "idempotencyKey":"value-wait-not-cached", "evidenceLevel":"standard",
            "verify":{"expected":expected}}));
        assert_eq!(replay_missing["error"]["code"], "observation_cancelled");
        assert_eq!(replay_missing["evidence"]["degradedReason"], "idempotency_receipt_unavailable");
        assert_eq!(replay_missing["evidence"]["stepsRun"], 0);
        assert_eq!(replay_missing["evidence"]["dispatched"], false);
        assert!(!replay_missing.to_string().contains(marker));
        for invalid in [Value::Null, json!(false), json!("🪟".repeat(16385))] {
            let mut invalid_expected = expected.clone();
            invalid_expected["expectedValue"] = invalid;
            let rejected = stdio_point_preview(&server, json!({
                "verify":{"expected":invalid_expected}, "evidenceLevel":"standard"
            }));
            assert_eq!(rejected["error"]["code"], "validation_failed");
            assert_eq!(rejected["evidence"]["inputPath"], "$.verify.expected.expectedValue");
            assert_eq!(rejected["evidence"]["stepsRun"], 0);
        }
        let workflow = json!({"dryRun":true, "evidenceLevel":"standard", "steps":[
            {"tool":"observe.start", "arguments":{"includeUiaEvents":true, "windowHandleHash":"fixture-window"}},
            {"tool":"observe.waitFor", "sessionFromStep":0, "arguments":expected},
            {"tool":"observe.stop", "sessionFromStep":0}
        ]});
        let call = |args: &Value| {
            let mut reply = server.handle(json!(1), "tools/call", &json!({"name":"workflow.run", "arguments":args}));
            let result = reply["result"]["structuredContent"].take();
            assert_eq!(result["evidence"]["stepsRun"], 0);
            assert_eq!(result["evidence"]["dispatched"], false);
            assert!(!result.to_string().contains(marker));
            result
        };
        let plan = call(&workflow);
        assert_eq!(plan["ok"], true, "{plan}");
        assert_eq!(plan["data"]["sessionBindings"], json!({"1":0, "2":0}));
        for (patch, field) in [
            (json!({"expectedValue":null}), "expectedValue"),
            (json!({"expectedValue":"🪟".repeat(16385)}), "expectedValue"),
            (json!({"query":{"windowHandleHash":"fixture-window"}}), "query"),
            (json!({"condition":"uia_present"}), "expectedValue"),
        ] {
            let mut patched = workflow.clone();
            patched["recoveryPatches"] = json!([{"stepIndex":1, "arguments":patch}]);
            let result = call(&patched);
            assert_eq!(result["error"]["code"], "validation_failed");
            assert_eq!(result["evidence"]["inputPath"], format!("$.steps[1].arguments.{field}"));
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn expansion_state_wait_schema_requires_scoped_controls_and_exclusive_expectations() {
        let tool = wcm_core::tool_by_name("observe.waitFor").unwrap();
        let validate = |args: &Value| schema_validation::validate_mcp_tool_arguments(&tool, args);
        for expected in ["collapsed", "expanded", "partiallyExpanded", "leafNode"] {
            for scope in [
                json!({"windowHandleHash":"w", "query":{"automationId":"Tree"}}),
                json!({"query":{"windowHandleHash":"w", "nameExact":"Tree"}}),
                json!({"sessionId":"native-session", "query":{"controlType":"TreeItem"}}),
            ] {
                let mut args = scope;
                args["condition"] = json!("uia_expansion_state");
                args["expectedExpansionState"] = json!(expected);
                assert!(validate(&args).is_none(), "{args}");
            }
        }
        // Adding expansion-state waits must not narrow the existing toggle schema.
        assert!(validate(&json!({"condition":"uia_toggle_state", "expectedToggleState":"on"})).is_none());
        let query = json!({"windowHandleHash":"w", "automationId":"Tree"});
        for (args, path) in [
            (json!({"condition":"uia_expansion_state", "query":query}), "$.expectedExpansionState"),
            (json!({"condition":"uia_expansion_state", "query":query, "expectedExpansionState":"on"}), "$.expectedExpansionState"),
            (json!({"condition":"uia_expansion_state", "query":query, "expectedExpansionState":null}), "$.expectedExpansionState"),
            (json!({"condition":"uia_expansion_state", "query":query, "expectedExpansionState":1}), "$.expectedExpansionState"),
            (json!({"condition":"uia_expansion_state", "expectedExpansionState":"expanded", "query":{"automationId":"Tree"}}), "$.windowHandleHash"),
            (json!({"condition":"uia_expansion_state", "expectedExpansionState":"expanded", "windowHandleHash":"w"}), "$.query"),
            (json!({"condition":"uia_expansion_state", "expectedExpansionState":"expanded", "query":{"windowHandleHash":"w"}}), "$.query"),
            (json!({"condition":"uia_expansion_state", "expectedExpansionState":"expanded", "windowHandleHash":"w", "query":{"index":0}}), "$.query"),
            (json!({"condition":"uia_expansion_state", "expectedExpansionState":"expanded", "query":{"windowHandleHash":"w", "name":" "}}), "$.query.name"),
            (json!({"condition":"uia_expansion_state", "query":query, "expectedExpansionState":"expanded", "expectedToggleState":"on"}), "$.expectedToggleState"),
            (json!({"condition":"uia_present", "query":query, "expectedExpansionState":"expanded"}), "$.expectedExpansionState"),
            (json!({"condition":"uia_enabled", "query":query, "expectedExpansionState":"expanded"}), "$.expectedExpansionState"),
            (json!({"condition":"window_present", "query":{"titleExact":"Tree"}, "expectedExpansionState":"expanded"}), "$.expectedExpansionState"),
            (json!({"condition":"uia_toggle_state", "expectedToggleState":"on", "query":query, "expectedExpansionState":"expanded"}), "$.expectedExpansionState"),
        ] {
            let issue = validate(&args).unwrap();
            assert_eq!(issue.path, path, "{args}");
        }
    }

    #[test]
    fn stdio_workflow_preflights_expansion_state_waits_with_native_session_binding() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        let call = |args: &Value| {
            let mut response = server.handle(json!(1), "tools/call", &json!({"name":"workflow.run", "arguments":args}));
            let result = response["result"]["structuredContent"].take();
            assert_eq!(result["evidence"]["stepsRun"], 0, "{result}");
            assert_eq!(result["evidence"]["dispatched"], false, "{result}");
            result
        };
        let args = json!({"dryRun":true, "evidenceLevel":"standard", "steps":[
            {"tool":"observe.start", "arguments":{"includeUiaEvents":true, "windowHandleHash":"fixture-window"}},
            {"tool":"observe.waitFor", "sessionFromStep":0, "arguments":{
                "condition":"uia_expansion_state", "expectedExpansionState":"expanded",
                "query":{"windowHandleHash":"fixture-window", "automationId":"Tree"}
            }},
            {"tool":"observe.stop", "sessionFromStep":0}
        ]});
        let mut plans = std::collections::HashSet::new();
        for expected in ["collapsed", "expanded", "partiallyExpanded", "leafNode"] {
            let mut valid = args.clone();
            valid["steps"][1]["arguments"]["expectedExpansionState"] = json!(expected);
            let plan = call(&valid);
            assert_eq!(plan["ok"], true, "{plan}");
            assert_eq!(plan["data"]["sessionBindings"], json!({"1":0, "2":0}));
            assert!(plans.insert(plan["data"]["planId"].as_str().unwrap().to_owned()));
        }
        let mut missing = args.clone();
        missing["steps"][1]["arguments"].as_object_mut().unwrap().remove("expectedExpansionState");
        assert_eq!(call(&missing)["evidence"]["inputPath"], "$.steps[1].arguments.expectedExpansionState");
        for (patch, field) in [
            (json!({"expectedExpansionState":"unknown"}), "expectedExpansionState"),
            (json!({"expectedToggleState":"on"}), "expectedToggleState"),
            (json!({"query":{"windowHandleHash":"fixture-window"}}), "query"),
        ] {
            let mut invalid = args.clone();
            invalid["recoveryPatches"] = json!([{"stepIndex":1, "arguments":patch}]);
            let rejected = call(&invalid);
            assert_eq!(rejected["error"]["code"], "validation_failed", "{rejected}");
            assert_eq!(rejected["evidence"]["inputPath"], format!("$.steps[1].arguments.{field}"));
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn stdio_automation_uia_state_conditions_require_scoped_controls_before_resolution() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        let query = json!({"windowHandleHash":"not-a-window-hash", "automationId":"save"});
        let enabled = json!({"condition":"uia_enabled", "query":query});
        let toggle = json!({"condition":"uia_toggle_state", "query":query});
        let mut plans = std::collections::HashSet::new();
        for expected in [
            enabled.clone(),
            json!({"condition":"uia_present", "query":query}),
            json!({"condition":"uia_absent", "query":query}),
            json!({"condition":"uia_disabled", "query":query}),
            json!({"condition":"uia_onscreen", "query":query}),
            json!({"condition":"uia_offscreen", "query":query}),
            json!({"condition":"uia_selected", "query":query}),
            json!({"condition":"uia_unselected", "query":query}),
            json!({"condition":"uia_toggle_state", "query":query, "expectedToggleState":"off"}),
            json!({"condition":"uia_toggle_state", "query":query, "expectedToggleState":"on"}),
            json!({"condition":"uia_toggle_state", "query":query, "expectedToggleState":"indeterminate"}),
            json!({"condition":"uia_expansion_state", "query":query, "expectedExpansionState":"collapsed"}),
            json!({"condition":"uia_expansion_state", "query":query, "expectedExpansionState":"expanded"}),
            json!({"condition":"uia_expansion_state", "query":query, "expectedExpansionState":"partiallyExpanded"}),
            json!({"condition":"uia_expansion_state", "query":query, "expectedExpansionState":"leafNode"}),
            json!({"condition":"uia_enabled", "timeoutMs":100, "intervalMs":50,
                   "query":{"windowHandleHash":"w", "nameExact":"Save", "index":u32::MAX}}),
        ] {
            let plan = stdio_point_preview(&server, json!({
                "dryRun":true, "evidenceLevel":"standard", "verify":{"expected":expected}
            }));
            assert_eq!(plan["ok"], true, "{plan}");
            assert_eq!(plan["data"]["plannedTools"], json!(["target.resolve", "target.preview", "observe.waitFor"]));
            assert!(plans.insert(plan["data"]["planId"].as_str().unwrap().to_owned()), "{expected}");
            assert_eq!(plan["evidence"]["stepsRun"], 0);
            assert!(plan["evidence"].get("conditionResult").is_none());
        }

        let mut invalid = vec![
            (toggle, "expectedToggleState"),
            (json!({"condition":"uia_expansion_state", "query":query}), "expectedExpansionState"),
            (json!({"condition":"uia_expansion_state", "query":query, "expectedExpansionState":"on"}), "expectedExpansionState"),
            (json!({"condition":"uia_expansion_state", "query":query, "expectedExpansionState":"expanded", "expectedToggleState":"on"}), "expectedToggleState"),
            (json!({"condition":"uia_expansion_state", "query":{"automationId":"Tree"}, "expectedExpansionState":"expanded"}), "query.windowHandleHash"),
            (json!({"condition":"uia_expansion_state", "query":{"windowHandleHash":"w"}, "expectedExpansionState":"expanded"}), "query"),
            (json!({"condition":"uia_expansion_state", "query":query, "expectedExpansionState":"expanded", "sessionId":"s"}), "sessionId"),
            (json!({"condition":"uia_enabled", "query":query, "expectedExpansionState":"expanded"}), "expectedExpansionState"),
            (json!({"condition":"uia_toggle_state", "query":query, "expectedToggleState":"on", "expectedExpansionState":"expanded"}), "expectedExpansionState"),
            (json!({"condition":"uia_offscreen", "query":{"name":"Save"}}), "query.windowHandleHash"),
            (json!({"condition":"uia_selected", "query":{"name":"Tab"}}), "query.windowHandleHash"),
            (json!({"condition":"uia_unselected", "query":{"windowHandleHash":"w"}}), "query"),
            (json!({"condition":"uia_selected", "query":query, "expectedToggleState":"on"}), "expectedToggleState"),
            (json!({"condition":"uia_onscreen", "query":{"windowHandleHash":"w"}}), "query"),
            (json!({"condition":"uia_absent", "query":{"windowHandleHash":"w"}}), "query"),
            (json!({"condition":"uia_present", "query":{"automationId":"save"}}), "query.windowHandleHash"),
            (json!({"condition":"uia_absent", "query":query, "expectedToggleState":"off"}), "expectedToggleState"),
            (json!({"condition":"uia_toggle_state", "query":query, "expectedToggleState":"mixed"}), "expectedToggleState"),
            (json!({"condition":"uia_enabled", "query":query, "expectedToggleState":"on"}), "expectedToggleState"),
            (json!({"condition":"uia_enabled", "query":query, "sessionId":"s"}), "sessionId"),
            (json!({"condition":"uia_disabled", "query":{"name":"Save"}}), "query.windowHandleHash"),
            (json!({"condition":"uia_disabled", "query":{"windowHandleHash":"w", "index":0}}), "query"),
            (json!({"condition":"uia_toggle_state", "expectedToggleState":"off", "query":{"windowHandleHash":"w"}}), "query"),
        ];
        for index in [json!(-1), json!(0.5), json!(u64::from(u32::MAX) + 1)] {
            let mut expected = enabled.clone();
            expected["query"]["index"] = index;
            invalid.push((expected, "query.index"));
        }
        for (expected, field) in invalid {
            let result = stdio_point_preview(&server, json!({"verify":{"expected":expected}}));
            assert_eq!(result["error"]["code"], "validation_failed", "{expected}");
            let ev = &result["evidence"];
            assert_eq!(ev["inputPath"], format!("$.verify.expected.{field}"), "{expected}");
            assert_eq!(ev["stepsRun"], 0);
            assert_eq!(ev["dispatched"], false);
            assert_eq!(ev["verified"], false);
            assert!(ev.get("resolveResult").is_none());
        }
    }

    #[cfg(windows)]
    #[test]
    fn stdio_automation_uia_state_never_treats_a_missing_window_as_disabled() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        // No real window can match this non-hash. The point preview dispatches no input.
        let result = stdio_point_preview(&server, json!({
            "evidenceLevel":"standard", "verify":{"expected":{
                "condition":"uia_disabled", "query":{"windowHandleHash":"not-a-window-hash", "name":"Save"}
            }}
        }));
        assert_eq!(result["error"]["code"], "stale_target", "{result}");
        let ev = &result["evidence"];
        assert_eq!(ev["stepsRun"], 3);
        assert_eq!(ev["failedStep"], "observe.waitFor");
        assert_eq!(ev["actionResult"]["evidence"]["dispatched"], false);
        assert_eq!(ev["conditionVerified"], false);
        assert_eq!(ev["verified"], false);
        let wait = &ev["conditionResult"]["evidence"];
        assert_eq!(wait["uiaStateIdentityMatched"], false);
        assert_eq!(wait["enabledObservation"]["readAttempted"], false);
        assert_eq!(wait.get("isEnabled"), Some(&Value::Null));
        assert_eq!(wait["captureAttempted"], false);
        assert_eq!(wait["dispatched"], false);
        assert_eq!(wait["conditionVerified"], false);
    }

    #[test]
    fn stdio_automation_window_condition_plans_and_rejects_invalid_selectors_before_resolution() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        let mut args = json!({"dryRun":true, "evidenceLevel":"standard", "verify":{"expected":{}}});
        let empty = stdio_point_preview(&server, args.clone());
        assert_eq!(empty["data"]["plannedTools"], json!(["target.resolve", "target.preview"]));
        args["verify"]["expected"] = json!({"condition":"window_absent", "query":{"titleExact":"Report"}});
        let exact = stdio_point_preview(&server, args.clone());
        assert_eq!(exact["data"]["plannedTools"], json!(["target.resolve", "target.preview", "observe.waitFor"]));
        args["verify"]["expected"] = json!({
            "condition":"window_present", "query":{"processId":42, "titleContains":"test"}
        });
        let plan = stdio_point_preview(&server, args);
        assert_eq!(plan["ok"], true, "{plan}");
        assert_eq!(plan["data"]["plannedTools"], json!(["target.resolve", "target.preview", "observe.waitFor"]));
        assert_eq!(plan["evidence"]["stepsRun"], 0);
        assert!(plan["evidence"].get("conditionResult").is_none());

        for (expected, path) in [
            (json!(true), "$.verify.expected"),
            (json!({"condition":"window_present", "query":{}}), "$.verify.expected.query"),
            (json!({"condition":"window_absent", "query":{"processId":0}}), "$.verify.expected.query.processId"),
            (json!({"condition":"window_present", "query":{"titleContains":"  "}}), "$.verify.expected.query.titleContains"),
            (json!({"condition":"window_present", "query":{"titleExact":"  "}}), "$.verify.expected.query.titleExact"),
            (json!({"condition":"window_absent", "query":{"titleExact":"A", "titleContains":"A"}}), "$.verify.expected.query.titleExact"),
        ] {
            let result = stdio_point_preview(&server, json!({"verify":{"expected":expected}}));
            assert_eq!(result["error"]["code"], "validation_failed", "{expected}");
            let evidence = &result["evidence"];
            assert_eq!(evidence["inputPath"], path, "{expected}");
            assert_eq!(evidence["stepsRun"], 0);
            assert_eq!(evidence["dispatched"], false);
            assert_eq!(evidence["verified"], false);
            assert!(evidence.get("resolveResult").is_none());
        }
    }

    #[cfg(windows)]
    #[test]
    fn stdio_automation_window_condition_separates_observation_from_action_and_replay() {
        let runtime = Runtime::new(RuntimeEnv::new());
        let server = Server::new(&runtime);
        // A non-hash cannot identify a live window. No test window, focus change or input is needed.
        let mut args = json!({
            "evidenceLevel":"standard", "idempotencyKey":"preview-absence",
            "verify":{"expected":{
                "condition":"window_absent", "query":{"windowHandleHash":"not-a-window-hash"},
                "timeoutMs":3000, "intervalMs":50
            }}
        });
        let fresh = stdio_point_preview(&server, args.clone());
        assert_eq!(fresh["ok"], true, "{}", fresh["error"]);
        assert_eq!(fresh["data"]["condition"], "window_absent");
        assert_eq!(fresh["data"]["conditionVerified"], true);

        let mut lookup = args.clone();
        lookup["replayOnly"] = json!(true);
        let replay = stdio_point_preview(&server, lookup);
        assert_eq!(replay["data"]["replayed"], true);
        assert_eq!(replay["data"]["condition"], "window_absent");
        assert_eq!(replay["data"]["conditionVerified"], true);
        assert_eq!(replay["data"]["stepsRun"], 3);
        assert_eq!(replay["evidence"]["stepsRun"], 0);
        assert_eq!(replay["evidence"]["verified"], false);
        assert!(replay["evidence"].get("conditionResult").is_none());
        assert_ne!(replay["evidence"]["conditionVerified"], true);

        args["evidenceLevel"] = json!("summary");
        args["idempotencyKey"] = json!("preview-presence");
        args["verify"]["expected"]["condition"] = json!("window_present");
        args["verify"]["expected"]["timeoutMs"] = json!(100);
        let timeout = stdio_point_preview(&server, args);
        assert_eq!(timeout["error"]["code"], "timeout");
        assert_eq!(timeout["evidence"]["failedStep"], "observe.waitFor");
        assert_eq!(timeout["evidence"]["conditionResult"]["error"]["code"], "timeout");
        for (result, condition, matched) in [(&fresh, "window_absent", true), (&timeout, "window_present", false)] {
            let ev = &result["evidence"];
            assert_eq!(ev["stepsRun"], 3);
            assert_eq!(ev["actionResult"]["evidence"]["dispatched"], false);
            assert_eq!(ev["conditionVerified"], matched);
            assert_eq!(ev["verified"], false);
            let wait = &ev["conditionResult"];
            assert_eq!(wait["ok"], matched);
            assert_eq!(wait["evidence"]["condition"], condition);
            assert_eq!(wait["evidence"]["conditionVerified"], matched);
            assert_eq!(wait["evidence"]["verified"], false);
        }
    }

    #[test]
    fn stdio_invalid_idempotency_keys_never_start_a_plan() {
        let audit_dir = WorkflowAuditDir::new();
        let runtime = Runtime::new(audit_dir.runtime_env());
        let server = Server::new(&runtime);
        for (name, mut args) in [
            ("automation.step", json!({"resolve":{"kind":"point","bounds":{"left":1,"top":1,"width":1,"height":1}}})),
            ("workflow.run", json!({"steps":[{"tool":"health"}]})),
        ] {
            for key in [json!(""), json!(" \t "), Value::Null, json!(false)] {
                args["idempotencyKey"] = key;
                let request = json!({
                    "jsonrpc":"2.0", "id":1, "method":"tools/call",
                    "params":{"name":name, "arguments":args},
                });
                let mut output = Vec::new();
                server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
                let reply: Value = serde_json::from_slice(&output).unwrap();
                let result = &reply["result"]["structuredContent"];
                assert_eq!(result["error"]["code"], "validation_failed", "{name}: {args}");
                assert_eq!(result["evidence"]["inputPath"], "$.idempotencyKey");
                assert_eq!(result["evidence"]["stepsRun"], 0);
                assert_eq!(result["evidence"]["dispatched"], false);
                assert_eq!(result["evidence"]["verified"], false);
            }
        }
        assert!(!audit_dir.path.join("audit.jsonl").exists());
    }

    #[test]
    fn semantic_actions_and_automation_step_integer_schemas_preserve_bounds_and_reject_before_runtime() {
        let mut env = RuntimeEnv::new();
        env.insert(
            "WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS".to_string(),
            "1".to_string(),
        );
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);

        for (tool_name, prop_ptr, error_path, min, max, default, base_args) in [
            (
                "action.click",
                "/properties/timeoutMs",
                "$.timeoutMs",
                50_i64,
                5000_i64,
                800_i64,
                json!({ "targetId": "missing" }),
            ),
            (
                "action.scroll",
                "/properties/amount",
                "$.amount",
                1,
                20,
                3,
                json!({ "targetId": "missing", "direction": "down" }),
            ),
            (
                "action.scroll",
                "/properties/timeoutMs",
                "$.timeoutMs",
                50,
                5000,
                800,
                json!({ "targetId": "missing", "direction": "down" }),
            ),
            (
                "action.setValue",
                "/properties/timeoutMs",
                "$.timeoutMs",
                50,
                5000,
                800,
                json!({ "targetId": "missing", "value": "x" }),
            ),
            (
                "action.select",
                "/properties/timeoutMs",
                "$.timeoutMs",
                50,
                5000,
                800,
                json!({ "targetId": "missing", "value": "x" }),
            ),
            (
                "automation.step",
                "/properties/action/properties/amount",
                "$.action.amount",
                1,
                20,
                3,
                json!({ "resolve": { "kind": "point" }, "action": { "type": "scroll", "direction": "down" } }),
            ),
            (
                "automation.step",
                "/properties/action/properties/timeoutMs",
                "$.action.timeoutMs",
                50,
                5000,
                800,
                json!({ "resolve": { "kind": "point" }, "action": { "type": "click" } }),
            ),
            (
                "automation.step",
                "/properties/budget/properties/maxSteps",
                "$.budget.maxSteps",
                1,
                4,
                4,
                json!({ "resolve": { "kind": "point" }, "budget": {} }),
            ),
            (
                "automation.step",
                "/properties/budget/properties/maxScreenshots",
                "$.budget.maxScreenshots",
                0,
                1,
                1,
                json!({ "resolve": { "kind": "point" }, "budget": {} }),
            ),
        ] {
            let tool = wcm_core::tool_by_name(tool_name).unwrap();
            let schema = Value::Object(tool.input_schema.clone());
            let prop = schema.pointer(prop_ptr).unwrap();
            assert_eq!(prop["type"], json!("integer"), "{tool_name} {prop_ptr}");
            assert_eq!(prop["minimum"], json!(min), "{tool_name} {prop_ptr}");
            assert_eq!(prop["maximum"], json!(max), "{tool_name} {prop_ptr}");
            assert_eq!(prop["default"], json!(default), "{tool_name} {prop_ptr}");

            let arg_ptr = error_path.strip_prefix('$').unwrap().replace('.', "/");
            for valid in [json!(min), json!(max), json!(min as f64), json!(max as f64)] {
                let mut args = base_args.clone();
                let leaf_pos = arg_ptr.rfind('/').unwrap();
                let parent_ptr = &arg_ptr[..leaf_pos];
                let field_name = &arg_ptr[leaf_pos + 1..];
                let parent = if parent_ptr.is_empty() {
                    &mut args
                } else {
                    args.pointer_mut(parent_ptr).unwrap()
                };
                parent.as_object_mut().unwrap().insert(field_name.to_string(), valid);
                assert!(
                    schema_validation::validate_mcp_tool_arguments(&tool, &args).is_none(),
                    "{tool_name} {error_path}: {args}",
                );
            }

            for (invalid, reason) in [
                (json!(min as f64 + 0.5), "type"),
                (Value::Null, "type"),
                (json!(true), "type"),
                (json!("1"), "type"),
                (json!(min - 1), "minimum"),
                (json!(max + 1), "maximum"),
            ] {
                let mut args = base_args.clone();
                let leaf_pos = arg_ptr.rfind('/').unwrap();
                let parent_ptr = &arg_ptr[..leaf_pos];
                let field_name = &arg_ptr[leaf_pos + 1..];
                let parent = if parent_ptr.is_empty() {
                    &mut args
                } else {
                    args.pointer_mut(parent_ptr).unwrap()
                };
                parent.as_object_mut().unwrap().insert(field_name.to_string(), invalid);
                args["evidenceLevel"] = json!("standard");
                let request = json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": { "name": tool_name, "arguments": args },
                });
                let mut output = Vec::new();
                server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
                let reply: Value = serde_json::from_slice(&output).unwrap();
                assert_eq!(reply["result"]["isError"], json!(true), "{tool_name} {error_path}");
                let failure = &reply["result"]["structuredContent"];
                assert_eq!(failure["error"]["code"], json!("validation_failed"));
                let evidence = &failure["evidence"];
                assert_eq!(evidence["inputPath"], json!(error_path));
                assert_eq!(evidence["validationReason"], json!(reason));
                assert_eq!(evidence["route"], json!("none"));
                assert_eq!(evidence["dispatched"], json!(false));
                assert_eq!(evidence["verified"], json!(false));
                assert_eq!(evidence["visualChangeObserved"], Value::Null);
                if tool_name != "automation.step" {
                    assert_eq!(evidence["dispatchStage"], json!("before_dispatch"));
                    assert_eq!(evidence["dispatchPrimitiveAttempts"], json!(0));
                    assert_eq!(evidence["dispatchPrimitiveAcknowledgements"], json!(0));
                    assert_eq!(evidence["partialDispatchPossible"], json!(false));
                }
            }
        }
    }

    #[test]
    fn remaining_integer_tool_schemas_and_workflow_recovery_patches_validate_over_stdio() {
        let audit_dir = WorkflowAuditDir::new();
        let mut env = audit_dir.runtime_env();
        for flag in [
            "WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_POINTER",
            "WINDOWS_CONTROL_MCP_ENABLE_EXEC",
            "WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW",
            "WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY",
            "WINDOWS_CONTROL_MCP_ENABLE_CLIPBOARD_WRITE",
        ] {
            env.insert(flag.to_string(), "1".to_string());
        }
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);

        for (tool_name, prop_ptr, error_path, min, max, default, base_args, non_dispatch_flag) in [
            (
                "window.isolation",
                "/properties/timeoutMs",
                "$.timeoutMs",
                50_i64,
                2000_i64,
                Some(150_i64),
                json!({ "action": "discover_cdp", "cdpPorts": [9222] }),
                "cdpDiscoveryAttempted",
            ),
            (
                "clipboard.get",
                "/properties/maxChars",
                "$.maxChars",
                0,
                200000,
                Some(200000),
                json!({ "includeText": false }),
                "clipboardReadAttempted",
            ),
            (
                "clipboard.set",
                "/properties/expectedSequenceNumber",
                "$.expectedSequenceNumber",
                1,
                4294967295_i64,
                None,
                json!({ "text": "not dispatched" }),
                "wroteText",
            ),
            (
                "pointer.move",
                "/properties/x",
                "$.x",
                -2147483648_i64,
                2147483647_i64,
                None,
                json!({ "x": 0, "y": 0 }),
                "pointerMoved",
            ),
            (
                "pointer.move",
                "/properties/y",
                "$.y",
                -2147483648_i64,
                2147483647_i64,
                None,
                json!({ "x": 0, "y": 0 }),
                "pointerMoved",
            ),
            (
                "pointer.click",
                "/properties/x",
                "$.x",
                -2147483648_i64,
                2147483647_i64,
                None,
                json!({ "x": 0, "y": 0 }),
                "pointerClicked",
            ),
            (
                "pointer.click",
                "/properties/y",
                "$.y",
                -2147483648_i64,
                2147483647_i64,
                None,
                json!({ "x": 0, "y": 0 }),
                "pointerClicked",
            ),
            (
                "exec.run",
                "/properties/timeoutMs",
                "$.timeoutMs",
                100,
                60000,
                Some(5000),
                json!({ "argv": ["cmd.exe", "/c", "echo", "ok"] }),
                "processSpawnAttempted",
            ),
            (
                "audit.query",
                "/properties/limit",
                "$.limit",
                1,
                50,
                Some(10),
                json!({}),
                "auditScanAttempted",
            ),
            (
                "audit.query",
                "/properties/maxScan",
                "$.maxScan",
                1,
                1000,
                Some(200),
                json!({}),
                "auditScanAttempted",
            ),
        ] {
            let tool = wcm_core::tool_by_name(tool_name).unwrap();
            let schema = Value::Object(tool.input_schema.clone());
            let prop = schema.pointer(prop_ptr).unwrap();
            assert_eq!(prop["type"], json!("integer"), "{tool_name} {prop_ptr}");
            assert_eq!(prop["minimum"], json!(min), "{tool_name} {prop_ptr}");
            assert_eq!(prop["maximum"], json!(max), "{tool_name} {prop_ptr}");
            if let Some(def) = default {
                assert_eq!(prop["default"], json!(def), "{tool_name} {prop_ptr}");
            } else {
                assert!(prop.get("default").is_none(), "{tool_name} {prop_ptr}");
            }

            let field_name = error_path.strip_prefix("$.").unwrap();
            for valid in [json!(min), json!(max), json!(min as f64), json!(max as f64)] {
                let mut args = base_args.clone();
                args[field_name] = valid;
                assert!(
                    schema_validation::validate_mcp_tool_arguments(&tool, &args).is_none(),
                    "{tool_name} {error_path}: {args}",
                );
            }

            for (invalid, reason) in [
                (json!(0.5), "type"),
                (Value::Null, "type"),
                (json!(true), "type"),
                (json!("1"), "type"),
                (json!(min - 1), "minimum"),
                (json!(max + 1), "maximum"),
            ] {
                let mut args = base_args.clone();
                args[field_name] = invalid;
                args["evidenceLevel"] = json!("standard");
                let request = json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": { "name": tool_name, "arguments": args },
                });
                let mut output = Vec::new();
                server.serve(Cursor::new(format!("{request}\n")), &mut output).unwrap();
                let reply: Value = serde_json::from_slice(&output).unwrap();
                assert_eq!(reply["result"]["isError"], json!(true), "{tool_name} {error_path}");
                let failure = &reply["result"]["structuredContent"];
                assert_eq!(failure["error"]["code"], json!("validation_failed"));
                let evidence = &failure["evidence"];
                assert_eq!(evidence["inputPath"], json!(error_path));
                assert_eq!(evidence["validationReason"], json!(reason));
                assert_eq!(evidence[non_dispatch_flag], json!(false), "{tool_name} {non_dispatch_flag}");
                assert_eq!(evidence["dispatched"], json!(false));
                assert_eq!(evidence["verified"], json!(false));
            }
        }

        let isolation_tool = wcm_core::tool_by_name("window.isolation").unwrap();
        let port_schema = Value::Object(isolation_tool.input_schema.clone());
        assert_eq!(port_schema["properties"]["cdpPorts"]["items"]["type"], json!("integer"));
        assert_eq!(port_schema["properties"]["cdpPorts"]["items"]["minimum"], json!(1));
        assert_eq!(port_schema["properties"]["cdpPorts"]["items"]["maximum"], json!(65535));
        assert!(
            schema_validation::validate_mcp_tool_arguments(
                &isolation_tool,
                &json!({ "action": "discover_cdp", "cdpPorts": [1, 9222.0, 65535] }),
            )
            .is_none()
        );
        let bad_port_req = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "window.isolation",
                "arguments": {
                    "action": "discover_cdp",
                    "cdpPorts": [9222, 65536],
                    "evidenceLevel": "standard"
                }
            }
        });
        let mut port_out = Vec::new();
        server.serve(Cursor::new(format!("{bad_port_req}\n")), &mut port_out).unwrap();
        let port_reply: Value = serde_json::from_slice(&port_out).unwrap();
        assert_eq!(port_reply["result"]["isError"], json!(true));
        let port_ev = &port_reply["result"]["structuredContent"]["evidence"];
        assert_eq!(port_ev["inputPath"], json!("$.cdpPorts[1]"));
        assert_eq!(port_ev["validationReason"], json!("maximum"));
        assert_eq!(port_ev["cdpDiscoveryAttempted"], json!(false));
        assert_eq!(port_ev["dispatched"], json!(false));

        let workflow_ok_req = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "workflow.run",
                "arguments": {
                    "steps": [{
                        "tool": "target.resolve",
                        "arguments": { "kind": "point" }
                    }],
                    "recoveryPatches": [{
                        "stepIndex": 0.0,
                        "arguments": {
                            "bounds": { "left": 10, "top": 20, "width": 30, "height": 40 }
                        }
                    }],
                    "evidenceLevel": "standard"
                }
            }
        });
        let mut wf_out = Vec::new();
        server.serve(Cursor::new(format!("{workflow_ok_req}\n")), &mut wf_out).unwrap();
        let wf_reply: Value = serde_json::from_slice(&wf_out).unwrap();
        assert_eq!(wf_reply["result"]["isError"], json!(false), "{wf_reply}");
        let wf_sc = &wf_reply["result"]["structuredContent"];
        assert_eq!(wf_sc["ok"], json!(true));
        assert_eq!(wf_sc["data"]["stepsRun"], json!(1));
        assert_eq!(
            wf_sc["evidence"]["stepReceipts"]["0"]["result"]["evidence"]["route"],
            json!("point"),
        );

        for (bad_patches, expected_path, expected_reason) in [
            (json!([{}]), "$.recoveryPatches[0].stepIndex", "required"),
            (json!([{ "stepIndex": 0.5 }]), "$.recoveryPatches[0].stepIndex", "type"),
            (json!([{ "stepIndex": 20 }]), "$.recoveryPatches[0].stepIndex", "maximum"),
            (json!([{ "stepIndex": 0, "extra": true }]), "$.recoveryPatches[0].extra", "additionalProperties"),
        ] {
            let bad_wf_req = json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "workflow.run",
                    "arguments": {
                        "steps": [{ "tool": "health", "arguments": {} }],
                        "recoveryPatches": bad_patches,
                        "evidenceLevel": "standard"
                    }
                }
            });
            let mut bad_wf_out = Vec::new();
            server.serve(Cursor::new(format!("{bad_wf_req}\n")), &mut bad_wf_out).unwrap();
            let bad_wf_reply: Value = serde_json::from_slice(&bad_wf_out).unwrap();
            assert_eq!(bad_wf_reply["result"]["isError"], json!(true));
            let wf_ev = &bad_wf_reply["result"]["structuredContent"]["evidence"];
            assert_eq!(wf_ev["inputPath"], json!(expected_path));
            assert_eq!(wf_ev["validationReason"], json!(expected_reason));
            assert_eq!(wf_ev["stepsRun"], json!(0));
            assert_eq!(wf_ev["dispatched"], json!(false));
            assert_eq!(wf_ev["verified"], json!(false));
        }
    }

    #[test]
    fn stdio_schema_and_runtime_rejections_attach_non_execution_evidence_across_v87_surfaces() {
        let mut env = RuntimeEnv::new();
        env.insert("WINDOWS_CONTROL_MCP_PROFILE".to_string(), "dev-auto".to_string());
        let runtime = Runtime::new(env);
        let server = Server::new(&runtime);

        for (tool_name, args, expected_path, expected_flag) in [
            ("target.preview", json!({ "targetId": "x", "includeScreenshot": "false" }), "$.includeScreenshot", "captureAttempted"),
            ("target.preview", json!({ "targetId": "x", "includeScreenshot": true }), "$.includeScreenshot", "captureAttempted"),
            ("target.preview", json!({ "targetId": " \t " }), "$.targetId", "liveReadAttempted"),
            ("automation.step", json!({ "resolve": { "kind": "point" }, "verify": { "unknown": 1 } }), "$.verify.unknown", "dispatched"),
            ("automation.step", json!({ "resolve": { "kind": "point" }, "verify": { "expected": { "a": 1 } } }), "$.verify.expected", "dispatched"),
            ("clipboard.set", json!({ "text": 1 }), "$.text", "wroteText"),
            ("window.focus", json!({ "windowHandleHash": 1 }), "$.windowHandleHash", "foregroundChanged"),
            ("window.restore", json!({ "windowHandleHash": false }), "$.windowHandleHash", "restoreApplied"),
            ("input.type", json!({ "text": 123 }), "$.text", "keyboardInput"),
            ("input.key", json!({ "key": [] }), "$.key", "keyboardInput"),
            ("admin.request", json!({ "action": 1 }), "$.action", "requestCreated"),
            ("maa.run", json!({ "pipeline": "bad" }), "$.pipeline", "pipelineExecuted"),
            ("dom.find", json!({ "selector": 123 }), "$.selector", "domEvaluateAttempted"),
            ("dom.list", json!({ "selector": 123 }), "$.selector", "domEvaluateAttempted"),
            ("dom.list", json!({ "selector": "input", "offset": 2000 }), "$.offset", "domEvaluateAttempted"),
            ("dom.list", json!({ "selector": "input", "limit": 0 }), "$.limit", "domEvaluateAttempted"),
            ("observe.snapshot", json!({ "sessionId": 1 }), "$.sessionId", "windowRefreshApplied"),
            ("observe.snapshot", json!({ "sessionId": "missing", "cachedOnly": "true" }), "$.cachedOnly", "nativeEventBufferDrained"),
            ("observe.snapshot", json!({ "sessionId": "missing", "cachedOnly": true, "refresh": true }), "$.cachedOnly", "windowRefreshApplied"),
            ("observe.snapshot", json!({ "sessionId": "missing", "cachedOnly": true, "includeFrameDiff": true }), "$.cachedOnly", "captureAttempted"),
            ("observe.snapshot", json!({ "sessionId": "missing", "minimizedStrategy": "background_wake" }), "$.minimizedStrategy", "minimizedWakeAttempted"),
            ("observe.events", json!({ "sessionId": "missing", "cachedOnly": true, "refresh": true }), "$.cachedOnly", "nativeEventBufferDrained"),
            ("observe.snapshot", json!({ "sessionId": "  " }), "$.sessionId", "windowRefreshApplied"),
            ("observe.events", json!({ "sessionId": "  " }), "$.sessionId", "nativeEventBufferDrained"),
            ("observe.stop", json!({ "sessionId": "  " }), "$.sessionId", "releasedBuffers"),
            ("observe.start", json!({ "includeUiaEvents": true }), "$.windowHandleHash", "nativeUiaSubscriptionAttempted"),
            ("observe.start", json!({ "windowHandleHash": "", "hints": {"windowHandleHash": "hint"} }), "$.windowHandleHash", "sessionStored"),
            ("observe.start", json!({ "hints": {"windowHandleHash": ""} }), "$.hints.windowHandleHash", "nativeUiaSubscriptionAttempted"),
            ("observe.snapshot", json!({ "sessionId": "missing", "windowHandleHash": " " }), "$.windowHandleHash", "captureAttempted"),
            ("observe.stop", json!({ "sessionId": true }), "$.sessionId", "releasedBuffers"),
            ("provider.health", json!({ "providers": [1] }), "$.providers[0]", "dispatched"),
            ("capabilities.list", json!({ "includeHidden": "true" }), "$.includeHidden", "dispatched"),
            ("target.resolve", json!({ "kind": "window-region", "bounds": { "left": 0, "top": 0, "width": 0, "height": 5 } }), "$.bounds.width", "targetStored"),
            ("target.resolve", json!({ "kind": "point", "bounds": { "left": 80, "top": 80, "width": 10, "height": 10 }, "guardBounds": { "left": 0, "top": 0, "width": 50, "height": 50 } }), "$.bounds", "targetStored"),
            ("automation.step", json!({ "resolve": { "kind": "ocr", "query": "bad" } }), "$.resolve.query", "targetStored"),
        ] {
            let req = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": tool_name,
                    "arguments": args
                }
            });
            let mut out = Vec::new();
            server.serve(Cursor::new(format!("{req}\n")), &mut out).unwrap();
            let reply: Value = serde_json::from_slice(&out).unwrap();
            assert_eq!(reply["result"]["isError"], json!(true), "{tool_name}: {reply}");
            let sc = &reply["result"]["structuredContent"];
            assert_eq!(sc["error"]["code"], json!("validation_failed"), "{tool_name}: {sc}");
            let ev = &sc["evidence"];
            assert_eq!(ev["inputPath"], json!(expected_path), "{tool_name}: {ev}");
            assert_eq!(ev[expected_flag], json!(false), "{tool_name}/{expected_flag}: {ev}");
            assert_eq!(ev["dispatched"], json!(false), "{tool_name}: {ev}");
            assert_eq!(ev["verified"], json!(false), "{tool_name}: {ev}");
        }
    }
}
