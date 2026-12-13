use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{ProviderError, bounded_integer, invalid_at};
use crate::providers::screenshot::MinimizedStrategy;
use crate::types::JsonObject;

pub(super) const WORKER_FLAG: &str = "--owned-desktop-worker";
pub(super) const MAX_REQUEST_BYTES: usize = 32 * 1024;
pub(super) const MAX_REPLY_BYTES: usize = 24 * 1024 * 1024;
pub(super) const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct OwnedWindow {
    pub hash: String,
    pub process_id: u32,
    pub thread_id: u32,
    pub process_creation_time: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(super) enum ControlCommand {
    Initialize,
    Capture {
        include_pixels: bool,
        #[serde(default)]
        minimized_strategy: MinimizedStrategy,
    },
    Find {
        selectors: JsonObject,
        timeout_ms: u64,
    },
    Interact {
        operation: String,
        selectors: JsonObject,
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        direction: String,
        units: usize,
        timeout_ms: u64,
    },
}

impl ControlCommand {
    pub(super) fn parse(action: &str, args: &JsonObject) -> Result<Self, ProviderError> {
        let selectors = || -> Result<JsonObject, ProviderError> {
            let source = match args.get("selectors") {
                None => return Ok(JsonObject::new()),
                Some(Value::Object(source)) => source,
                _ => return Err(invalid_at("$.selectors", "selectors must be an object.")),
            };
            for (key, value) in source {
                if !matches!(
                    key.as_str(),
                    "name" | "automationId" | "controlType" | "className" | "runtimeIdHash"
                ) || !value
                    .as_str()
                    .is_some_and(|text| text.len() <= 1024 && !text.contains('\0'))
                {
                    return Err(invalid_at(
                        format!("$.selectors.{key}"),
                        "selectors only accepts bounded UIA string selectors; the window scope is supplied by the owned session.",
                    ));
                }
            }
            Ok(source.clone())
        };
        match action {
            "capture" => {
                let minimized_strategy = match args.get("minimizedStrategy") {
                    None => MinimizedStrategy::ReportOnly,
                    Some(Value::String(value)) if value == "report_only" => {
                        MinimizedStrategy::ReportOnly
                    }
                    Some(Value::String(value)) if value == "background_wake" => {
                        MinimizedStrategy::BackgroundWake
                    }
                    _ => {
                        return Err(invalid_at(
                            "$.minimizedStrategy",
                            "minimizedStrategy must be report_only or background_wake.",
                        ));
                    }
                };
                let include_pixels = match args.get("includePixels") {
                    None => false,
                    Some(Value::Bool(value)) => *value,
                    _ => return Err(invalid_at("$.includePixels", "includePixels must be a boolean.")),
                };
                Ok(Self::Capture {
                    include_pixels,
                    minimized_strategy,
                })
            }
            "find" => Ok(Self::Find {
                selectors: selectors()?,
                timeout_ms: bounded_integer(args, "timeoutMs", 1_000, 0, 2_000)?,
            }),
            "interact" => {
                if args
                    .get("executionMode")
                    .is_some_and(|value| value.as_str() != Some("semantic"))
                {
                    return Err(invalid_at(
                        "$.executionMode",
                        "The isolated worker only accepts executionMode=semantic; system input and message fallback are not available.",
                    ));
                }
                let operation = match args.get("operation") {
                    None => "invoke",
                    Some(Value::String(value)) => value.as_str(),
                    Some(_) => {
                        return Err(invalid_at(
                            "$.operation",
                            "Isolated interaction supports invoke, setValue, scroll, or select.",
                        ));
                    }
                };
                if !matches!(operation, "invoke" | "setValue" | "scroll" | "select") {
                    return Err(invalid_at(
                        "$.operation",
                        "Isolated interaction supports invoke, setValue, scroll, or select.",
                    ));
                }
                let text = match args.get("text") {
                    None => None,
                    Some(Value::String(text)) if text.len() <= 16_384 && !text.contains('\0') => {
                        Some(text.clone())
                    }
                    _ => {
                        return Err(invalid_at(
                            "$.text",
                            "text must be a string without NUL characters, at most 16,384 bytes.",
                        ));
                    }
                };
                if operation == "setValue" && text.is_none() {
                    return Err(invalid_at(
                        "$.text",
                        "setValue requires explicit text; an empty string clears the value.",
                    ));
                }
                if operation == "select" && text.as_ref().is_none_or(|text| text.is_empty()) {
                    return Err(invalid_at("$.text", "select requires non-empty text."));
                }
                let direction = match args.get("direction") {
                    None => "down",
                    Some(Value::String(value)) => value.as_str(),
                    Some(_) => {
                        return Err(invalid_at(
                            "$.direction",
                            "direction must be up, down, left, or right.",
                        ));
                    }
                };
                if !matches!(direction, "up" | "down" | "left" | "right") {
                    return Err(invalid_at(
                        "$.direction",
                        "direction must be up, down, left, or right.",
                    ));
                }
                Ok(Self::Interact {
                    operation: operation.to_string(),
                    selectors: selectors()?,
                    text,
                    direction: direction.to_string(),
                    units: bounded_integer(args, "units", 3, 1, 20)? as usize,
                    timeout_ms: bounded_integer(args, "timeoutMs", 1_000, 0, 2_000)?,
                })
            }
            _ => Err(invalid_at("$.action", "Unsupported isolated control action.")),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct WireRequest {
    pub protocol_version: u32,
    pub request_id: String,
    pub remaining_ttl_ms: u64,
    pub window: Option<OwnedWindow>,
    pub command: ControlCommand,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct WireError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct WireReply {
    pub protocol_version: u32,
    pub request_id: String,
    pub data: JsonObject,
    pub error: Option<WireError>,
}

impl WireReply {
    pub(super) fn from_result(
        request_id: String,
        result: Result<JsonObject, ProviderError>,
    ) -> Self {
        let (data, error) = match result {
            Ok(data) => (data, None),
            Err(error) => (
                error.payload,
                Some(WireError {
                    code: error.code,
                    message: error.message,
                }),
            ),
        };
        Self {
            protocol_version: PROTOCOL_VERSION,
            request_id,
            data,
            error,
        }
    }
}

pub(super) fn write_packet<T: Serialize>(
    writer: &mut impl Write,
    value: &T,
    limit: usize,
) -> io::Result<()> {
    let encoded = serde_json::to_vec(value).map_err(io::Error::other)?;
    if encoded.is_empty() || encoded.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Owned worker packet exceeds its byte budget.",
        ));
    }
    writer.write_all(&(encoded.len() as u32).to_le_bytes())?;
    writer.write_all(&encoded)?;
    writer.flush()
}

pub(super) fn read_packet<T: for<'de> Deserialize<'de>>(
    reader: &mut impl Read,
    limit: usize,
) -> io::Result<Option<T>> {
    let mut header = [0u8; 4];
    if reader.read(&mut header[..1])? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..])?;
    let length = u32::from_le_bytes(header) as usize;
    if length == 0 || length > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Owned worker packet has an invalid byte length.",
        ));
    }
    let mut encoded = vec![0u8; length];
    reader.read_exact(&mut encoded)?;
    serde_json::from_slice(&encoded)
        .map(Some)
        .map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn isolation_integer_control_commands_preserve_integral_json() {
        for timeout in [0.0, 1_000.0, 2_000.0] {
            let find = ControlCommand::parse(
                "find", json!({"timeoutMs":timeout}).as_object().unwrap(),
            ).unwrap();
            assert!(matches!(find, ControlCommand::Find { timeout_ms, .. } if timeout_ms == timeout as u64));
            for units in [1.0, 3.0, 20.0] {
                let interact = ControlCommand::parse(
                    "interact", json!({"units":units,"timeoutMs":timeout}).as_object().unwrap(),
                ).unwrap();
                assert!(matches!(
                    interact, ControlCommand::Interact { units: actual_units, timeout_ms, .. }
                        if actual_units == units as usize && timeout_ms == timeout as u64
                ));
            }
        }
    }

    #[test]
    fn owned_worker_protocol_preserves_unicode_and_rejects_incomplete_or_oversized_packets() {
        let request = WireRequest {
            protocol_version: PROTOCOL_VERSION,
            request_id: "r1".to_string(),
            remaining_ttl_ms: 1000,
            window: None,
            command: ControlCommand::Interact {
                operation: "setValue".to_string(),
                selectors: JsonObject::new(),
                text: Some("中文".to_string()),
                direction: "down".to_string(),
                units: 3,
                timeout_ms: 1000,
            },
        };
        let mut bytes = Vec::new();
        write_packet(&mut bytes, &request, MAX_REQUEST_BYTES).unwrap();
        let decoded: WireRequest = read_packet(&mut bytes.as_slice(), MAX_REQUEST_BYTES)
            .unwrap()
            .unwrap();
        assert_eq!(decoded.request_id, "r1");
        assert!(
            matches!(decoded.command, ControlCommand::Interact { text: Some(text), .. } if text == "中文")
        );
        assert!(read_packet::<WireRequest>(&mut [1, 0].as_slice(), MAX_REQUEST_BYTES).is_err());
        assert!(
            read_packet::<WireRequest>(
                &mut ((MAX_REQUEST_BYTES + 1) as u32).to_le_bytes().as_slice(),
                MAX_REQUEST_BYTES
            )
            .is_err()
        );
        assert!(
            read_packet::<WireRequest>(&mut [].as_slice(), MAX_REQUEST_BYTES)
                .unwrap()
                .is_none()
        );
        let no_text = serde_json::to_value(ControlCommand::Interact {
            operation: "invoke".to_string(),
            selectors: JsonObject::new(),
            text: None,
            direction: "down".to_string(),
            units: 3,
            timeout_ms: 1000,
        })
        .unwrap();
        assert!(no_text.get("text").is_none());
        assert!(ControlCommand::parse("interact", no_text.as_object().unwrap()).is_ok());
    }

    #[test]
    fn owned_worker_control_preserves_explicit_empty_set_value() {
        let command = ControlCommand::parse(
            "interact",
            json!({"operation":"setValue","text":""})
                .as_object()
                .unwrap(),
        )
        .unwrap();
        assert!(matches!(
            &command,
            ControlCommand::Interact { text: Some(text), .. } if text.is_empty()
        ));
        let encoded = serde_json::to_value(command).unwrap();
        assert_eq!(encoded["text"], json!(""));
        let reparsed = ControlCommand::parse("interact", encoded.as_object().unwrap()).unwrap();
        assert!(matches!(
            reparsed,
            ControlCommand::Interact { text: Some(text), .. } if text.is_empty()
        ));
        for args in [
            json!({"operation":"setValue"}),
            json!({"operation":"setValue","text":null}),
            json!({"operation":"select","text":""}),
        ] {
            assert_eq!(
                ControlCommand::parse("interact", args.as_object().unwrap())
                    .unwrap_err()
                    .code,
                "validation_failed"
            );
        }
    }

    #[test]
    fn owned_worker_capture_strategy_is_explicit_and_survives_wire_validation() {
        for (args, expected) in [
            (json!({}), MinimizedStrategy::ReportOnly),
            (
                json!({"minimizedStrategy":"report_only"}),
                MinimizedStrategy::ReportOnly,
            ),
            (
                json!({"minimizedStrategy":"background_wake","includePixels":true}),
                MinimizedStrategy::BackgroundWake,
            ),
        ] {
            let command = ControlCommand::parse("capture", args.as_object().unwrap()).unwrap();
            let request = WireRequest {
                protocol_version: PROTOCOL_VERSION,
                request_id: "capture".to_string(),
                remaining_ttl_ms: 1000,
                window: None,
                command,
            };
            let mut bytes = Vec::new();
            write_packet(&mut bytes, &request, MAX_REQUEST_BYTES).unwrap();
            let decoded: WireRequest = read_packet(&mut bytes.as_slice(), MAX_REQUEST_BYTES)
                .unwrap()
                .unwrap();
            let encoded = serde_json::to_value(&decoded.command).unwrap();
            assert_eq!(encoded["minimizedStrategy"], json!(expected.as_str()));
            let reparsed = ControlCommand::parse("capture", encoded.as_object().unwrap()).unwrap();
            assert!(
                matches!(reparsed, ControlCommand::Capture { minimized_strategy, .. } if minimized_strategy == expected)
            );
        }
        let legacy: ControlCommand = serde_json::from_value(json!({
            "kind":"capture","includePixels":false,
        }))
        .unwrap();
        assert!(matches!(
            legacy,
            ControlCommand::Capture {
                minimized_strategy: MinimizedStrategy::ReportOnly,
                ..
            },
        ));
    }

    #[test]
    fn owned_worker_control_rejects_unscoped_and_intrusive_arguments() {
        for (action, value) in [
            ("find", json!({"selectors":{"windowHandleHash":"other"}})),
            ("find", json!({"selectors":{"name":123}})),
            ("capture", json!({"includePixels":"yes"})),
            ("capture", json!({"minimizedStrategy":"restore"})),
            ("capture", json!({"minimizedStrategy":null})),
            ("capture", json!({"minimizedStrategy":true})),
            ("interact", json!({"executionMode":"intrusive"})),
            ("interact", json!({"operation":"typeText"})),
            ("interact", json!({"operation":"setValue","text":"\0"})),
            ("interact", json!({"units":1.5})),
        ] {
            assert_eq!(
                ControlCommand::parse(action, value.as_object().unwrap())
                    .unwrap_err()
                    .code,
                "validation_failed"
            );
        }
    }
}
