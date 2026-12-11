//! Owned non-input desktops and bounded process lifetimes. This is not a
//! security sandbox or a proxy for the existing desktop interaction tools.

use serde_json::{Value, json};

use super::ProviderError;
use crate::types::JsonObject;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::IsolationSessions;

pub(super) const MAX_SESSIONS: usize = 2;
pub(super) const MAX_LAUNCHES: usize = 8;
pub(super) const ACTIVE_PROCESS_LIMIT: u32 = 16;

#[derive(Debug)]
pub(super) enum Request {
    Create {
        id: String,
        ttl_ms: u64,
        memory_mib: u64,
    },
    Launch {
        id: String,
        executable: String,
        arguments: Vec<String>,
        cwd: Option<String>,
    },
    Inspect {
        id: Option<String>,
    },
    Close {
        id: String,
    },
}

impl Request {
    pub(super) fn parse(args: &JsonObject) -> Result<Self, ProviderError> {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("inspect");
        let id = || -> Result<String, ProviderError> {
            args.get("sessionId")
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty() && id.len() <= 128 && !id.contains('\0'))
                .map(ToString::to_string)
                .ok_or_else(|| {
                    invalid("This action requires a non-empty sessionId of at most 128 bytes.")
                })
        };
        match action {
            "create" => Ok(Self::Create {
                id: format!("isolated:{}", crate::trace_id()),
                ttl_ms: bounded_integer(args, "ttlMs", 60_000, 1_000, 600_000)?,
                memory_mib: bounded_integer(args, "memoryLimitMiB", 512, 128, 1_024)?,
            }),
            "launch" => {
                let id = id()?;
                let executable = args
                    .get("executable")
                    .and_then(Value::as_str)
                    .filter(|path| !path.is_empty() && !path.contains('\0'))
                    .ok_or_else(|| invalid("launch requires an absolute local executable path."))?
                    .to_string();
                let arguments = match args.get("arguments") {
                    None => Vec::new(),
                    Some(Value::Array(items)) if items.len() <= 64 => items
                        .iter()
                        .map(|item| {
                            item.as_str()
                                .filter(|s| !s.contains('\0'))
                                .map(ToString::to_string)
                                .ok_or_else(|| {
                                    invalid(
                                        "Every argument must be a string without NUL characters.",
                                    )
                                })
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                    _ => return Err(invalid("arguments must be an array of at most 64 strings.")),
                };
                let cwd = match args.get("cwd") {
                    None => None,
                    Some(Value::String(s)) if !s.is_empty() && !s.contains('\0') => Some(s.clone()),
                    _ => {
                        return Err(invalid(
                            "cwd must be a non-empty absolute local directory path.",
                        ));
                    }
                };
                if executable.encode_utf16().count()
                    + arguments
                        .iter()
                        .map(|s| s.encode_utf16().count() * 2 + 3)
                        .sum::<usize>()
                    > 30_000
                {
                    return Err(invalid(
                        "The encoded command line exceeds the 30,000 UTF-16-unit budget.",
                    ));
                }
                Ok(Self::Launch {
                    id,
                    executable,
                    arguments,
                    cwd,
                })
            }
            "inspect" => Ok(Self::Inspect {
                id: if args.contains_key("sessionId") {
                    Some(id()?)
                } else {
                    None
                },
            }),
            "close" => Ok(Self::Close { id: id()? }),
            _ => Err(invalid(
                "isolation.session action must be create, launch, inspect, or close.",
            )),
        }
    }

    pub(super) fn id(&self) -> Option<&str> {
        match self {
            Self::Create { id, .. } | Self::Launch { id, .. } | Self::Close { id } => Some(id),
            Self::Inspect { id } => id.as_deref(),
        }
    }

    pub(super) fn action(&self) -> &'static str {
        match self {
            Self::Create { .. } => "create",
            Self::Launch { .. } => "launch",
            Self::Inspect { .. } => "inspect",
            Self::Close { .. } => "close",
        }
    }
}

fn bounded_integer(
    args: &JsonObject,
    key: &str,
    default: u64,
    min: u64,
    max: u64,
) -> Result<u64, ProviderError> {
    match args.get(key) {
        None => Ok(default),
        Some(value) => value
            .as_u64()
            .filter(|value| (min..=max).contains(value))
            .ok_or_else(|| invalid(&format!("{key} must be an integer in {min}..={max}."))),
    }
}

pub(crate) fn evidence(action: &str, id: Option<&str>) -> JsonObject {
    json!({
        "action": action,
        "sessionId": id,
        "route": "win32-owned-desktop",
        "isolatedExecutionPlane": "owned-desktop-process-lifecycle-only",
        "isolatedInteractionImplemented": false,
        "isolatedCaptureImplemented": false,
        "securityBoundary": false,
        "desktopSwitchAttempted": false,
        "systemInputDispatched": false,
        "continuousSessionSafetyVerified": false,
        "dispatched": false,
        "dispatchPrimitiveAttempts": 0,
        "dispatchPrimitiveAcknowledgements": 0,
        "verified": false,
        "visualChangeObserved": null,
        "captureReliable": null,
        "intrusiveFallbackRequired": false,
        "fallbackAttempted": false,
        "requestSubmitted": false,
        "verificationMethod": "owned-process-and-desktop-readback-only"
    })
    .as_object()
    .cloned()
    .unwrap_or_default()
}

pub(super) fn invalid(message: &str) -> ProviderError {
    ProviderError::new("validation_failed", message, evidence("validation", None))
}

#[cfg(not(windows))]
#[derive(Default)]
pub(crate) struct IsolationSessions;

#[cfg(not(windows))]
impl IsolationSessions {
    pub(crate) fn execute(&self, args: &JsonObject) -> Result<JsonObject, ProviderError> {
        let request = Request::parse(args)?;
        Err(ProviderError::new(
            "provider_unavailable",
            "Owned desktops require Windows.",
            evidence(request.action(), request.id()),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolation_requests_validate_numbers_and_arguments_without_silent_filtering() {
        for bad in [
            json!({"action":"create","ttlMs":999}),
            json!({"action":"create","ttlMs":1.5}),
            json!({"action":"create","memoryLimitMiB":1025}),
            json!({"action":"launch","sessionId":"s","executable":"x","arguments":[1]}),
            json!({"action":"launch","sessionId":"s","executable":"x","arguments":["\0"]}),
            json!({"action":"close","sessionId":""}),
            json!({"action":"inspect","sessionId":null}),
            json!({"action":"unknown"}),
        ] {
            assert_eq!(
                Request::parse(bad.as_object().unwrap()).unwrap_err().code,
                "validation_failed"
            );
        }
        let create = Request::parse(json!({"action":"create"}).as_object().unwrap()).unwrap();
        assert!(matches!(
            create,
            Request::Create {
                ttl_ms: 60_000,
                memory_mib: 512,
                ..
            }
        ));
        let empty_argument = Request::parse(
            json!({
                "action":"launch","sessionId":"s","executable":"x","arguments":[""]
            })
            .as_object()
            .unwrap(),
        )
        .unwrap();
        assert!(matches!(empty_argument, Request::Launch { arguments, .. } if arguments == [""]));
    }
}
