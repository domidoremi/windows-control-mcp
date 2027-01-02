use std::io::{self, BufRead, Read, Write};

use serde_json::{Value, json};
use wcm_core::catalog::{mcp_tool_definition, visible_mcp_tool_by_name};
use wcm_core::{
    IncomingJson, Runtime, SERVER_VERSION, TOOL_ERROR_CODES, ToolDefinition, apply_evidence_level, failure,
    now_ms,
};

use crate::schema_validation::{validate_against_schema, validation_failure_evidence};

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
            let trimmed = line.trim_matches([' ', '\t', '\r', '\n']);
            if trimmed.is_empty() {
                continue;
            }
            let request: IncomingJson = match serde_json::from_str(trimmed) {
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

    fn handle_message(&self, incoming: &IncomingJson) -> Option<Value> {
        let request = &incoming.value;
        // A reply must never start another request/response exchange.
        let has_reply_fields = request.get("result").is_some() || request.get("error").is_some();
        if request.get("method").is_none() && has_reply_fields {
            return None;
        }
        let id = request.get("id");
        let valid_id = id.filter(|v| v.is_string() || v.is_i64() || v.is_u64());
        let method = request.get("method").and_then(Value::as_str);
        if incoming.duplicate {
            // Do not reply to notifications or include client-provided keys in diagnostics.
            if id.is_none() && request.get("method").is_some() {
                return None;
            }
            return Some(error_response(
                valid_id.cloned().unwrap_or(Value::Null),
                -32600,
                "Invalid Request",
                json!("JSON object field names must be unique within each object."),
            ));
        }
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
                    .map(into_mcp_tool)
                    .collect();
                let mut result = json!({});
                result["tools"] = Value::Array(tools);
                success_response(id, result)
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
        let Some(name) = params
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
        else {
            return error_response(
                id,
                -32602,
                "Invalid params",
                json!("tools/call params.name must be a non-blank string."),
            );
        };
        let arguments = match params.get("arguments") {
            None | Some(Value::Null) => &json!({}),
            Some(val) => val,
        };
        let image = name == "screenshot.capture" && arguments.get("includeImage") == Some(&Value::Bool(true));

        let raw = if let Some(tool) = visible_mcp_tool_by_name(name, self.runtime.env())
            && let Some(issue) = validate_against_schema(arguments, &tool.input_schema, "$")
        {
            let message = wcm_core::runtime::observation_schema_message(name, &issue, "$")
                .unwrap_or_else(|| "MCP tool arguments do not match the published input schema.".into());
            failure(
                tool,
                now_ms(),
                "validation_failed",
                message,
                "Fix the reported input path and retry the tool call.",
                validation_failure_evidence(tool, arguments, &issue),
                false,
            )
        } else if name == "screenshot.capture" && arguments.get("includeImage").is_some() {
            // Reuse the capture provider's bounded and verified inline readback.
            let mut capture = arguments.clone();
            if let Some(args) = capture.as_object_mut() {
                args.remove("includeImage");
                if image {
                    args.insert("includePixels".into(), Value::Bool(true));
                }
            }
            self.runtime.run_tool(name, &capture)
        } else {
            self.runtime.run_tool(name, arguments)
        };
        Self::tool_response(id, raw, arguments, image)
    }

    fn tool_response(id: Value, mut raw: wcm_core::JsonObject, arguments: &Value, image: bool) -> Value {
        // Move the PNG before summarizing or measuring JSON. Never serialize the
        // image data into both structuredContent and the text fallback.
        let mut attachment = None;
        if image && raw.get("ok") == Some(&Value::Bool(true))
            && let Some(data) = raw.get_mut("data").and_then(Value::as_object_mut)
            && let Some(Value::String(encoded)) = data.remove("pngBase64")
        {
            data.insert("pngBase64Length".into(), json!(encoded.len()));
            data.insert("imageContent".into(), Value::Bool(true));
            let mut block = json!({"type":"image", "mimeType":"image/png"});
            block["data"] = Value::String(encoded);
            attachment = Some(block);
        }
        let evidence_level = arguments.get("evidenceLevel").and_then(Value::as_str);
        let max_output_tokens = arguments.get("maxOutputTokens");
        let result = apply_evidence_level(raw, evidence_level, max_output_tokens);
        let is_error = result.get("ok") == Some(&Value::Bool(false));
        let payload = serde_json::to_string_pretty(&result).unwrap_or_default();
        // Move both representations into the reply; json! reserializes interpolated values.
        let mut text = json!({ "type": "text" });
        text["text"] = Value::String(payload);
        let mut reply = json!({ "isError": is_error });
        reply["structuredContent"] = Value::Object(result);
        let mut content = vec![text];
        content.extend(attachment);
        reply["content"] = Value::Array(content);
        success_response(id, reply)
    }
}

pub fn to_mcp_tool(tool: &ToolDefinition) -> Value {
    into_mcp_tool(mcp_tool_definition(tool))
}

fn into_mcp_tool(tool: ToolDefinition) -> Value {
    // Session changes can evict a session, drain or replace buffered events, or
    // release the session. The observe risk class alone does not imply a safe retry.
    let destructive = !tool.risk.is_read_only()
        || matches!(
            tool.name,
            "observe.start" | "observe.snapshot" | "observe.events" | "observe.stop"
        );
    let read_only = !destructive
        && !matches!(
            tool.name,
            "target.resolve" | "observe.waitFor" | "screenshot.capture"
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
    let mut definition = json!({
        "name": tool.name,
        "title": tool.title,
        "description": tool.description,
        "annotations": {
            "readOnlyHint": read_only,
            "destructiveHint": destructive,
            "idempotentHint": read_only,
            "openWorldHint": tool.provider != "core"
        }
    });
    definition["inputSchema"] = Value::Object(tool.input_schema);
    definition["outputSchema"] = tool_result_output_schema();
    definition["_meta"] = Value::Object(meta);
    definition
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
    let mut response = json!({ "jsonrpc": "2.0" });
    response["id"] = id;
    response["result"] = result;
    response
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_memory_image_keeps_path_absent_in_every_response_level() {
        for level in ["summary", "standard", "debug"] {
            let raw = json!({"ok":true,"data":{"pngBase64":"YQ==","fileSaved":false,
                "pngSource":"memory","pngReadCompleted":false,"pngInlinePrepared":true}})
                .as_object().unwrap().clone();
            let response = Server::tool_response(json!(1), raw,
                &json!({"evidenceLevel":level,"includeImage":true,"saveFile":false}), true);
            let result = &response["result"];
            assert_eq!(result["content"][1]["type"], "image");
            assert_eq!(result["content"][1]["data"], "YQ==");
            assert_eq!(result["structuredContent"]["summary"]["fileSaved"], false);
            assert_eq!(result["structuredContent"]["summary"]["pngSource"], "memory");
            let metadata = serde_json::to_string(&result["structuredContent"]).unwrap();
            assert!(!metadata.contains("YQ=="));
            assert!(!metadata.contains("path"));
        }
    }

    #[test]
    fn screenshot_image_moves_pixels_once_and_keeps_text_equal_to_metadata() {
        let encoded = "YQ==".repeat(1024);
        let fixture = || json!({"ok":true, "data":{
            "pngBase64":encoded, "pngInlinePrepared":true, "pngPlaceholder":true,
            "captureReliable":false, "path":"fixture.png"
        }}).as_object().unwrap().clone();
        for level in ["summary", "standard", "debug"] {
            let args = json!({"evidenceLevel":level, "includeImage":true});
            let response = Server::tool_response(json!(1), fixture(), &args, true);
            let reply = &response["result"];
            let blocks = reply["content"].as_array().unwrap();
            assert_eq!(blocks.len(), 2);
            assert_eq!(blocks[0]["type"], "text");
            assert_eq!(blocks[1]["type"], "image");
            assert_eq!(blocks[1]["mimeType"], "image/png");
            assert_eq!(blocks[1]["data"], encoded);
            let metadata = &reply["structuredContent"];
            let text = blocks[0]["text"].as_str().unwrap();
            assert_eq!(&serde_json::from_str::<Value>(text).unwrap(), metadata);
            assert!(!text.contains(&encoded));
            assert_eq!(metadata["summary"]["imageContent"], true);
            assert_eq!(metadata["summary"]["pngBase64Length"], encoded.len());
            assert_eq!(metadata["summary"]["pngPlaceholder"], true);
            assert_eq!(metadata["summary"]["captureReliable"], false);
            assert_eq!(metadata.get("data").is_some(), level != "summary");
            assert!(metadata["outputBudget"]["estimatedTokens"].as_u64().unwrap() < 1024);
        }
        let legacy = Server::tool_response(json!(2), fixture(), &json!({"evidenceLevel":"standard"}), false);
        assert_eq!(legacy["result"]["content"].as_array().unwrap().len(), 1);
        assert_eq!(legacy["result"]["structuredContent"]["data"]["pngBase64"], encoded);
    }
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
        .take((max_bytes as u64).saturating_add(1))
        .read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(StdioLine::Eof);
    }
    if buf.len() > max_bytes {
        if !buf.ends_with(b"\n") {
            // Discard the tail without growing the buffer; skip_until retries Interrupted.
            reader.skip_until(b'\n')?;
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
