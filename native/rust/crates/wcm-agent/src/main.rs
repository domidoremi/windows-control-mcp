#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use serde_json::json;

fn main() {
    let _ = wcm_core::providers::dpi::ensure_per_monitor_v2_dpi_awareness();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("status");
    let env = wcm_core::runtime_env_from_os();
    let mut port = wcm_agent::DEFAULT_AGENT_PORT;
    let mut token = wcm_core::trace_id();

    let mut i = 1;
    while i < args.len() {
        if args[i] == "--port" && i + 1 < args.len() {
            if let Ok(p) = args[i + 1].parse::<u16>() {
                port = p;
            }
            i += 2;
        } else if args[i] == "--token" && i + 1 < args.len() {
            token = args[i + 1].clone();
            i += 2;
        } else {
            i += 1;
        }
    }

    match cmd {
        "serve" => {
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
            let _ = wcm_agent::write_session(&env, &session);
            if let Err(err) = srv.serve() {
                eprintln!("windows-control-agent serve error: {err}");
                std::process::exit(1);
            }
        }
        "start" => match wcm_agent::start_background(&env, port) {
            Ok(session) => println!("{}", json!({ "ok": true, "session": session })),
            Err(err) => {
                eprintln!("{}", json!({ "ok": false, "error": err.to_string() }));
                std::process::exit(1);
            }
        },
        "status" => {
            let (running, session) = wcm_agent::status(&env);
            println!("{}", json!({ "ok": true, "running": running, "session": session }));
        }
        "stop" => {
            let stopped = wcm_agent::stop(&env);
            println!("{}", json!({ "ok": true, "stopped": stopped }));
        }
        other => {
            eprintln!("Unknown command: {other}. Expected: start | status | stop | serve");
            std::process::exit(2);
        }
    }
}
