use std::io::{self, BufRead, Read, Write};

use serde_json::{Value, json};
use wcm_core::{
    Runtime, SERVER_VERSION, TOOL_ERROR_CODES, ToolDefinition, apply_evidence_level, failure,
    now_ms,
};

use crate::schema_validation::{validate_mcp_tool_arguments, validation_failure_evidence};

pub const DEFAULT_MAX_STDIO_LINE_BYTES: usize = 4 * 1024 * 1024;

pub struct Server<'a> {
    runtime: &'a Runtime,
    max_line_bytes: usize,
}

impl<'a> Server<'a> {
    pub fn new(runtime: &'a Runtime) -> Self {
        Self {
            runtime,
            max_line_bytes: DEFAULT_MAX_STDIO_LINE_BYTES,
        }
    }

    pub fn with_max_line_bytes(mut self, max_line_bytes: usize) -> Self {
        self.max_line_bytes = max_line_bytes.max(128);
        self
    }

    pub fn serve<R: BufRead, W: Write>(&self, mut reader: R, mut writer: W) -> io::Result<()> {
        loop {
            let line = match read_bounded_stdio_line(&mut reader, self.max_line_bytes)? {
                StdioLine::Eof => break,
                StdioLine::TooLong => {
                    let resp = error_response(
                        Value::Null,
                        -32600,
                        "Invalid Request",
                        json!(format!(
                            "JSON-RPC request line exceeds maximum allowed size ({} bytes).",
                            self.max_line_bytes
                        )),
                    );
                    write_json_line(&mut writer, &resp)?;
                    continue;
                }
                StdioLine::InvalidUtf8 => {
                    let resp = error_response(
                        Value::Null,
                        -32700,
                        "Parse error",
                        json!("Invalid UTF-8 in JSON-RPC request line."),
                    );
                    write_json_line(&mut writer, &resp)?;
                    continue;
                }
                StdioLine::Line(line) => line,
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let request: Value = match serde_json::from_str(trimmed) {
                Ok(val) => val,
                Err(err) => {
                    let resp = error_response(Value::Null, -32700, "Parse error", json!(err.to_string()));
                    write_json_line(&mut writer, &resp)?;
                    continue;
                }
            };
            if let Some(response) = self.handle_message(&request) {
                write_json_line(&mut writer, &response)?;
            }
        }
        Ok(())
    }

    fn handle_message(&self, request: &Value) -> Option<Value> {
        // A reply must never start another request/response exchange.
        let has_reply_fields = request.get("result").is_some() || request.get("error").is_some();
        if request.get("method").is_none() && has_reply_fields {
            return None;
        }
        let id = request.get("id");
        let valid_id = id.filter(|v| v.is_string() || v.is_i64() || v.is_u64());
        let method = request.get("method").and_then(Value::as_str);
        if has_reply_fields
            || request.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || method.is_none()
            || (id.is_some() && valid_id.is_none())
        {
            return Some(error_response(
                valid_id.cloned().unwrap_or(Value::Null),
                -32600,
                "Invalid Request",
                json!("Expected JSON-RPC 2.0, a string method and an optional string or integer id."),
            ));
        }
        // Notifications have no id and require no response.
        let id = valid_id?.clone();
        let params = match request.get("params") {
            None => &json!({}),
            Some(value @ Value::Object(_)) => value,
            Some(_) => {
                return Some(error_response(
                    id,
                    -32602,
                    "Invalid params",
                    json!("MCP params must be an object."),
                ));
            }
        };
        Some(self.handle(id, method?, params))
    }

    pub fn handle(&self, id: Value, method: &str, params: &Value) -> Value {
        match method {
            "initialize" => success_response(
                id,
                json!({
                    "protocolVersion": protocol_version(params),
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "windows-control-mcp-native-rust",
                        "version": SERVER_VERSION
                    }
                }),
            ),
            "ping" => success_response(id, json!({})),
            "tools/list" => {
                let tools: Vec<Value> = self
                    .runtime
                    .list_mcp_tools()
                    .into_iter()
                    .map(|tool| to_mcp_tool(&tool))
                    .collect();
                success_response(id, json!({ "tools": tools }))
            }
            "tools/call" => self.handle_tool_call(id, params),
            _ => error_response(
                id,
                -32601,
                "Method not found",
                json!(format!("Unsupported method: {method}")),
            ),
        }
    }

    fn handle_tool_call(&self, id: Value, params: &Value) -> Value {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let arguments = match params.get("arguments") {
            None | Some(Value::Null) => json!({}),
            Some(val) => val.clone(),
        };
        let evidence_level = arguments.get("evidenceLevel").and_then(Value::as_str);
        let max_output_tokens = arguments.get("maxOutputTokens");

        if let Some(visible_tool) = self.visible_tool(name)
            && let Some(issue) = validate_mcp_tool_arguments(&visible_tool, &arguments)
        {
            let raw = failure(
                &visible_tool,
                now_ms(),
                "validation_failed",
                "MCP tool arguments do not match the published input schema.",
                "Fix the reported input path and retry the tool call.",
                validation_failure_evidence(&visible_tool, &arguments, &issue),
                false,
            );
            let result = apply_evidence_level(raw, evidence_level, max_output_tokens);
            let payload = serde_json::to_string_pretty(&result).unwrap_or_default();
            return success_response(
                id,
                json!({
                    "isError": true,
                    "structuredContent": Value::Object(result),
                    "content": [{ "type": "text", "text": payload }]
                }),
            );
        }

        let raw = self.runtime.run_tool(name, &arguments);
        let result = apply_evidence_level(raw, evidence_level, max_output_tokens);
        let is_error = result.get("ok") == Some(&Value::Bool(false));
        let payload = serde_json::to_string_pretty(&result).unwrap_or_default();
        success_response(
            id,
            json!({
                "isError": is_error,
                "structuredContent": Value::Object(result),
                "content": [{ "type": "text", "text": payload }]
            }),
        )
    }

    fn visible_tool(&self, name: &str) -> Option<ToolDefinition> {
        self.runtime
            .list_tools()
            .into_iter()
            .find(|tool| tool.name == name)
    }
}

pub fn to_mcp_tool(tool: &ToolDefinition) -> Value {
    let risk_read_only = tool.risk.is_read_only();
    let read_only = risk_read_only
        && !matches!(
            tool.name,
            "target.resolve" | "observe.snapshot" | "observe.waitFor" | "screenshot.capture"
        );
    let mut meta = serde_json::Map::new();
    meta.insert(
        "windows-control-mcp/capability".to_string(),
        json!(tool.capability),
    );
    meta.insert(
        "windows-control-mcp/provider".to_string(),
        json!(tool.provider),
    );
    meta.insert(
        "windows-control-mcp/risk".to_string(),
        json!(tool.risk.as_str()),
    );
    meta.insert(
        "windows-control-mcp/defaultVisible".to_string(),
        json!(tool.default_visible),
    );
    if let Some(enable_env) = tool.enable_env {
        meta.insert("windows-control-mcp/enableEnv".to_string(), json!(enable_env));
    }
    json!({
        "name": tool.name,
        "title": tool.title,
        "description": tool.description,
        "inputSchema": Value::Object(tool.input_schema.clone()),
        "outputSchema": tool_result_output_schema(),
        "_meta": Value::Object(meta),
        "annotations": {
            "readOnlyHint": read_only,
            "destructiveHint": !risk_read_only,
            "idempotentHint": read_only,
            "openWorldHint": tool.provider != "core"
        }
    })
}

pub fn tool_result_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "ok": { "type": "boolean" },
            "capability": { "type": "string" },
            "provider": { "type": "string" },
            "durationMs": { "type": "number" },
            "traceId": { "type": "string" },
            "stalenessMs": { "type": ["number", "null"] },
            "warnings": { "type": "array", "items": { "type": "string" } },
            "warningCount": { "type": "number" },
            "evidence": { "type": "object", "additionalProperties": true },
            "evidenceLevel": { "type": "string", "enum": ["summary", "standard", "debug"] },
            "summary": { "type": "object", "additionalProperties": true },
            "data": { "type": "object", "additionalProperties": true },
            "outputBudget": {
                "type": "object",
                "properties": {
                    "evidenceLevel": { "type": "string", "enum": ["summary", "standard", "debug"] },
                    "payloadBytes": { "type": "number" },
                    "estimatedTokens": { "type": "number" },
                    "estimateMethod": { "type": "string", "const": "utf8-json-bytes-div-4" },
                    "dataIncluded": { "type": "boolean" },
                    "summaryBytes": { "type": "number" },
                    "evidenceBytes": { "type": "number" },
                    "dataBytes": { "type": "number" },
                    "errorBytes": { "type": "number" },
                    "warningBytes": { "type": "number" },
                    "warningCount": { "type": "number" },
                    "requestedMaxTokens": { "type": "number" },
                    "status": { "type": "string", "enum": ["within-budget", "over-budget", "not-requested"] },
                    "recommendedEvidenceLevel": { "type": "string", "enum": ["summary", "standard", "debug"] },
                    "canReduceEvidenceLevel": { "type": "boolean" },
                    "minimumEvidenceLevelReached": { "type": "boolean" }
                },
                "required": [
                    "evidenceLevel",
                    "payloadBytes",
                    "estimatedTokens",
                    "estimateMethod",
                    "dataIncluded",
                    "summaryBytes",
                    "evidenceBytes",
                    "dataBytes",
                    "errorBytes",
                    "warningBytes",
                    "warningCount",
                    "status",
                    "recommendedEvidenceLevel",
                    "canReduceEvidenceLevel",
                    "minimumEvidenceLevelReached"
                ],
                "additionalProperties": true
            },
            "error": {
                "type": "object",
                "properties": {
                    "code": { "type": "string", "enum": TOOL_ERROR_CODES },
                    "message": { "type": "string" },
                    "capability": { "type": "string" },
                    "provider": { "type": "string" },
                    "recoverable": { "type": "boolean" },
                    "nextAction": { "type": "string" }
                },
                "required": ["code", "recoverable"],
                "additionalProperties": true
            }
        },
        "required": [
            "ok",
            "capability",
            "provider",
            "durationMs",
            "traceId",
            "stalenessMs",
            "warnings",
            "outputBudget",
            "evidence",
            "evidenceLevel"
        ]
    })
}

fn protocol_version(params: &Value) -> &'static str {
    match params.get("protocolVersion").and_then(Value::as_str) {
        Some("2025-03-26") => "2025-03-26",
        _ => "2025-06-18",
    }
}

fn success_response(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn error_response(id: Value, code: i64, message: &str, data: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
            "data": data
        }
    })
}

enum StdioLine {
    Eof,
    Line(String),
    TooLong,
    InvalidUtf8,
}

fn read_bounded_stdio_line<R: BufRead>(reader: &mut R, max_bytes: usize) -> io::Result<StdioLine> {
    let mut buf = Vec::new();
    let n = reader
        .by_ref()
        .take((max_bytes + 1) as u64)
        .read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(StdioLine::Eof);
    }
    if buf.len() > max_bytes {
        if !buf.ends_with(b"\n") {
            // Drain remaining bytes of the oversized line without growing memory.
            loop {
                let available = reader.fill_buf()?;
                if available.is_empty() {
                    break;
                }
                if let Some(pos) = available.iter().position(|&b| b == b'\n') {
                    reader.consume(pos + 1);
                    break;
                }
                let len = available.len();
                reader.consume(len);
            }
        }
        return Ok(StdioLine::TooLong);
    }
    match String::from_utf8(buf) {
        Ok(line) => Ok(StdioLine::Line(line)),
        Err(_) => Ok(StdioLine::InvalidUtf8),
    }
}

fn write_json_line<W: Write>(writer: &mut W, value: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, value)?;
    writer.write_all(b"\n")?;
    writer.flush()
}
