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

        // tools/list uses injected RuntimeEnv (desktop-auto => 22 tools)
        let tools = lines[2]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 22);
        assert!(tools[0].get("outputSchema").is_some());
        assert!(tools[0].get("annotations").is_some());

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
}
