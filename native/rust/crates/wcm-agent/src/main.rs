#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use serde_json::json;

fn start(env: &wcm_core::RuntimeEnv, port: u16) -> std::io::Result<wcm_agent::AgentSession> {
    #[cfg(windows)]
    {
        use std::io::{stderr, stdin, stdout};
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{
            HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation,
        };
        use windows::Win32::Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType};

        // Stdio::null redirects the new standard streams, but a Windows child can
        // still inherit the original CLI pipes and keep the caller waiting for EOF.
        for raw in [
            stdin().as_raw_handle(),
            stdout().as_raw_handle(),
            stderr().as_raw_handle(),
        ] {
            let pipe = HANDLE(raw);
            // The CLI owns these standard handles until exit; do not close or redirect them.
            if !pipe.is_invalid() && unsafe { GetFileType(pipe) } == FILE_TYPE_PIPE {
                unsafe { SetHandleInformation(pipe, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)) }?;
            }
        }
    }
    wcm_agent::start_background(env, port)
}

enum Command {
    Start { port: u16 },
    Serve { port: u16, token: Option<String> },
    Status,
    Stop,
}

fn parse_command(mut args: impl Iterator<Item = String>) -> Result<Command, &'static str> {
    let name = args.next();
    let name = name.as_deref().unwrap_or("status");
    let mut port = None;
    let mut token = None;
    while let Some(flag) = args.next() {
        match (name, flag.as_str()) {
            ("start" | "serve", "--port") if port.is_none() => {
                let value = args.next().ok_or("missing value for --port")?;
                port = Some(
                    value
                        .parse::<u16>()
                        .map_err(|_| "expected --port in 0..=65535")?,
                );
            }
            ("serve", "--token") if token.is_none() => {
                let value = args.next().ok_or("missing value for --token")?;
                if value.trim().is_empty() || value.starts_with("--") {
                    return Err("missing value for --token");
                }
                token = Some(value);
            }
            _ => return Err("unexpected or duplicate argument"),
        }
    }
    let port = port.unwrap_or(wcm_agent::DEFAULT_AGENT_PORT);
    match name {
        "start" => Ok(Command::Start { port }),
        "serve" => Ok(Command::Serve { port, token }),
        "status" => Ok(Command::Status),
        "stop" => Ok(Command::Stop),
        _ => Err("unknown command"),
    }
}

fn report_failure<T>(result: std::io::Result<T>) -> T {
    result.unwrap_or_else(|err| {
        eprintln!("{}", json!({ "ok": false, "error": err.to_string() }));
        std::process::exit(1);
    })
}

fn main() {
    let cmd = parse_command(std::env::args().skip(1)).unwrap_or_else(|message| {
        eprintln!("windows-control-agent: {message}");
        eprintln!("usage: windows-control-agent start [--port N] | serve [--port N] [--token VALUE] | status | stop");
        std::process::exit(2);
    });
    let _ = wcm_core::providers::dpi::ensure_per_monitor_v2_dpi_awareness();
    let env = wcm_core::runtime_env_from_os();
    match cmd {
        Command::Serve { port, token } => {
            let token = token.unwrap_or_else(wcm_core::trace_id);
            let runtime = wcm_core::Runtime::new(env.clone());
            let srv = match wcm_agent::server::AgentServer::bind(
                wcm_agent::DEFAULT_AGENT_HOST,
                port,
                runtime,
                token.clone(),
            ) {
                Ok(s) => s,
                Err(err) => {
                    eprintln!("windows-control-agent bind failed: {err}");
                    std::process::exit(1);
                }
            };
            let session = wcm_agent::AgentSession {
                pid: std::process::id(),
                host: wcm_agent::DEFAULT_AGENT_HOST.to_string(),
                port: srv.local_addr().port(),
                token,
                started_at_ms: wcm_core::now_ms(),
            };
            let _owner = wcm_agent::claim_session(&env, &session).unwrap_or_else(|err| {
                eprintln!("windows-control-agent cannot claim session: {err}");
                std::process::exit(1);
            });
            if let Err(err) = srv.serve() {
                eprintln!("windows-control-agent serve error: {err}");
                std::process::exit(1);
            }
        }
        Command::Start { port } => {
            let session = report_failure(start(&env, port));
            println!("{}", json!({ "ok": true, "session": session }));
        }
        Command::Status => {
            let (running, session) = report_failure(wcm_agent::status_result(&env));
            println!(
                "{}",
                json!({ "ok": true, "running": running, "session": session })
            );
        }
        Command::Stop => {
            let stopped = report_failure(wcm_agent::stop_result(&env));
            println!("{}", json!({ "ok": true, "stopped": stopped }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, &'static str> {
        parse_command(args.iter().copied().map(str::to_owned))
    }

    #[test]
    fn defaults_and_explicit_port_boundaries_are_distinct() {
        assert!(matches!(parse(&[]), Ok(Command::Status)));
        assert!(matches!(parse(&["stop"]), Ok(Command::Stop)));
        assert!(matches!(
            parse(&["start"]),
            Ok(Command::Start {
                port: wcm_agent::DEFAULT_AGENT_PORT
            })
        ));
        assert!(matches!(
            parse(&["start", "--port", "0"]),
            Ok(Command::Start { port: 0 })
        ));
        assert!(matches!(
            parse(&["serve"]),
            Ok(Command::Serve {
                port: wcm_agent::DEFAULT_AGENT_PORT,
                token: None
            })
        ));
        assert!(matches!(
            parse(&["serve", "--token", "fixture", "--port", "65535"]),
            Ok(Command::Serve { port: 65535, token: Some(value) }) if value == "fixture"
        ));
    }

    #[test]
    fn malformed_options_never_select_a_default_action_or_echo_values() {
        for args in [
            &["start", "--port"][..],
            &["start", "--port", "65536"],
            &["serve", "--port", "-1"],
            &["start", "--port", "fixture"],
            &["start", "--port", "0", "--port", "1"],
            &["start", "--token", "fixture"],
            &["serve", "--token"],
            &["serve", "--token", "   "],
            &["serve", "--token", "--port", "0"],
            &["serve", "--token", "fixture", "--token", "other"],
            &["stop", "--port", "1234"],
            &["status", "fixture"],
            &["fixture"],
        ] {
            let error = parse(args).err().expect("invalid arguments accepted");
            assert!(!error.contains("fixture"));
        }
    }
}
