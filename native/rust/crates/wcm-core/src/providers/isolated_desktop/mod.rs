//! Owned non-input desktops and bounded process lifetimes. This is not a
//! security sandbox or a proxy for the existing desktop interaction tools.

use serde_json::{Value, json};

use super::ProviderError;
use crate::types::JsonObject;

mod control;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::IsolationSessions;

pub(super) const MAX_SESSIONS: usize = 2;
pub(super) const MAX_LAUNCHES: usize = 8;
pub(super) const ACTIVE_PROCESS_LIMIT: u32 = 16;

#[derive(Debug)]
enum Request {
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
    StartWorker {
        id: String,
    },
    Control {
        id: String,
        hash: String,
        action: String,
        command: control::ControlCommand,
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
            "startWorker" => Ok(Self::StartWorker { id: id()? }),
            "capture" | "find" | "interact" => {
                let hash = args.get("windowHandleHash").and_then(Value::as_str)
                    .filter(|hash| hash.len() == 16 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
                    .ok_or_else(|| invalid("Owned control requires the 16-digit windowHandleHash returned by this session's inspect."))?;
                Ok(Self::Control {
                    id: id()?,
                    hash: hash.to_ascii_lowercase(),
                    action: action.to_string(),
                    command: control::ControlCommand::parse(action, args)?,
                })
            }
            _ => Err(invalid(
                "isolation.session action must be create, launch, inspect, close, startWorker, capture, find, or interact.",
            )),
        }
    }

    pub(super) fn id(&self) -> Option<&str> {
        match self {
            Self::Create { id, .. }
            | Self::Launch { id, .. }
            | Self::Close { id }
            | Self::StartWorker { id }
            | Self::Control { id, .. } => Some(id),
            Self::Inspect { id } => id.as_deref(),
        }
    }

    pub(super) fn action(&self) -> &'static str {
        match self {
            Self::Create { .. } => "create",
            Self::Launch { .. } => "launch",
            Self::Inspect { .. } => "inspect",
            Self::Close { .. } => "close",
            Self::StartWorker { .. } => "startWorker",
            Self::Control { action, .. } => match action.as_str() {
                "capture" => "capture",
                "find" => "find",
                _ => "interact",
            },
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
            .as_f64()
            .filter(|number| number.fract() == 0.0 && (min as f64..=max as f64).contains(number))
            .map(|number| number as u64)
            .ok_or_else(|| {
                let mut error = invalid(&format!("{key} must be an integer in {min}..={max}."));
                error.payload.insert("inputPath".to_string(), json!(format!("$.{key}")));
                for field in [
                    "captureAttempted", "captureProduced",
                    "minimizedWakeAttempted", "minimizedWakeApplied",
                ] {
                    error.payload.insert(field.to_string(), json!(false));
                }
                error
            }),
    }
}

pub(crate) fn evidence(action: &str, id: Option<&str>) -> JsonObject {
    json!({
        "action": action,
        "sessionId": id,
        "route": "win32-owned-desktop",
        "isolatedExecutionPlane": "owned-desktop-processes-and-bounded-native-worker",
        "isolatedInteractionImplemented": cfg!(windows),
        "isolatedCaptureImplemented": cfg!(windows),
        "isolatedSystemInputImplemented": false,
        "isolatedMessageInputImplemented": false,
        "workerReady": false,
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
        "requestExecutionStarted": false,
        "requestExpiredBeforeExecution": false,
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
    pub(crate) fn with_worker_executable(_executable: Option<std::path::PathBuf>) -> Self {
        Self
    }

    pub(crate) fn execute(&self, args: &JsonObject) -> Result<JsonObject, ProviderError> {
        let request = Request::parse(args)?;
        Err(ProviderError::new(
            "provider_unavailable",
            "Owned desktops require Windows.",
            evidence(request.action(), request.id()),
        ))
    }
}

pub(crate) fn serve_worker(desktop: &str, job: &str) -> Result<(), ProviderError> {
    #[cfg(windows)]
    {
        windows::serve_worker(desktop, job)
    }
    #[cfg(not(windows))]
    {
        let _ = (desktop, job);
        Err(ProviderError::unavailable(
            "Owned desktop workers require Windows.",
        ))
    }
}

pub(crate) fn default_worker_executable() -> Option<std::path::PathBuf> {
    let current = std::env::current_exe().ok()?;
    let name = current.file_name()?.to_str()?;
    if name.eq_ignore_ascii_case("windows-control-mcp-native.exe") {
        Some(current)
    } else if name.eq_ignore_ascii_case("windows-control-agent.exe") {
        let sibling = current.parent()?.join("windows-control-mcp-native.exe");
        sibling.is_file().then_some(sibling)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolation_integer_settings_preserve_integral_json_and_omission_defaults() {
        for (key, default, min, max) in [
            ("ttlMs", 60_000, 1_000, 600_000),
            ("memoryLimitMiB", 512, 128, 1_024),
            ("units", 3, 1, 20),
            ("timeoutMs", 1_000, 0, 2_000),
        ] {
            assert_eq!(bounded_integer(&JsonObject::new(), key, default, min, max).unwrap(), default);
            for expected in [min, default, max] {
                for value in [json!(expected), json!(expected as f64)] {
                    let args = json!({key:value}).as_object().unwrap().clone();
                    assert_eq!(
                        bounded_integer(&args, key, default, min, max).unwrap(),
                        expected,
                        "{key}/{value}",
                    );
                }
            }
        }
        let create = Request::parse(
            json!({"action":"create","ttlMs":1_000.0,"memoryLimitMiB":128.0})
                .as_object().unwrap(),
        ).unwrap();
        assert!(matches!(create, Request::Create { ttl_ms: 1_000, memory_mib: 128, .. }));
    }

    #[test]
    fn isolation_integer_setting_failures_retain_input_path_and_no_submission() {
        for (key, default, min, max) in [
            ("ttlMs", 60_000, 1_000, 600_000),
            ("memoryLimitMiB", 512, 128, 1_024),
            ("units", 3, 1, 20),
            ("timeoutMs", 1_000, 0, 2_000),
        ] {
            for value in [
                Value::Null, json!(true), json!("1"), json!([]), json!({}),
                json!(-1), json!(min as f64 - 0.5), json!(min as f64 + 0.5),
                json!(max + 1), json!(u64::MAX),
            ] {
                let args = json!({key:value}).as_object().unwrap().clone();
                let failure = bounded_integer(&args, key, default, min, max).unwrap_err();
                assert_eq!(failure.code, "validation_failed");
                assert_eq!(failure.payload["inputPath"], json!(format!("$.{key}")));
                for field in [
                    "requestSubmitted", "requestExecutionStarted", "captureAttempted",
                    "captureProduced", "minimizedWakeAttempted", "minimizedWakeApplied",
                    "dispatched", "verified",
                ] {
                    assert_eq!(failure.payload[field], json!(false), "{key}/{value}/{field}");
                }
                assert_eq!(failure.payload["dispatchPrimitiveAttempts"], json!(0));
                assert_eq!(failure.payload["dispatchPrimitiveAcknowledgements"], json!(0));
                assert_eq!(failure.payload["visualChangeObserved"], Value::Null);
            }
        }
    }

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
