#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::env;
use std::io::{self, BufRead, Write};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use wcm_smoke::mcp_client::McpStdioClient;

const FIXTURE_MODE_ENV: &str = "WCM_SMOKE_MCP_STDIO_FIXTURE";
const FIXTURE_MARKER: &str = "wcm-smoke-mcp-stdio";
const RESPONSE_TIMEOUT: Duration = Duration::from_millis(500);
const CLEANUP_BUDGET: Duration = Duration::from_secs(5);
const SCHEDULING_ALLOWANCE: Duration = Duration::from_secs(3);
const FIXTURE_LIFETIME: Duration = Duration::from_secs(60);
const INVALID_JSON: &str = r#"{"jsonrpc":"2.0","id":1,"result":}"#;

fn main() {
    match env::var(FIXTURE_MODE_ENV) {
        Ok(mode) => fixture(&mode),
        Err(env::VarError::NotPresent) => acceptance(),
        Err(error) => panic!("read fixture mode: {error}"),
    }
}

fn read_message(input: &mut impl BufRead, method: &str) -> Value {
    let mut line = String::new();
    assert_ne!(
        input.read_line(&mut line).expect("read fixture request"),
        0,
        "fixture requires a request before producing its response"
    );
    let request: Value = serde_json::from_str(&line).expect("parse fixture request");
    assert_eq!(request["jsonrpc"], json!("2.0"), "{request}");
    assert_eq!(request["method"], json!(method), "{request}");
    request
}

fn read_ping(input: &mut impl BufRead, expected_id: u64) -> Value {
    let request = read_message(input, "ping");
    assert_eq!(request["id"], json!(expected_id), "{request}");
    request
}

fn write_response(output: &mut impl Write, id: Value) {
    let response = json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "fixture": FIXTURE_MARKER,
            "requestId": id,
        },
    });
    serde_json::to_writer(&mut *output, &response).expect("write fixture response");
    output.write_all(b"\n").expect("terminate fixture response");
    output.flush().expect("flush fixture response");
}

fn fixture(mode: &str) {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let stdout = io::stdout();
    let mut output = stdout.lock();
    if mode.starts_with("initialize-") {
        let first = read_message(&mut input, "initialize");
        assert_eq!(first["id"], 1);
        let response = if mode == "initialize-error" {
            json!({"jsonrpc":"2.0", "id":1, "error":{"code":-32602, "message":"rejected"}})
        } else {
            json!({"jsonrpc":"2.0", "id":1, "result":{
                "protocolVersion":mode.trim_start_matches("initialize-"), "capabilities":{},
                "serverInfo":{"name":"windows-control-mcp-native-rust", "version":"fixture"}
            }})
        };
        writeln!(output, "{response}").expect("write initialize response");
        output.flush().expect("flush initialize response");
        if mode == "initialize-unknown" {
            thread::sleep(FIXTURE_LIFETIME);
            return;
        }
        if mode != "initialize-error" {
            let notification = read_message(&mut input, "notifications/initialized");
            assert!(notification.get("id").is_none(), "{notification}");
        }
        // No notification response: the next request must still have id 2.
        let ping = read_ping(&mut input, 2);
        write_response(&mut output, ping["id"].clone());
        return;
    }
    let first = read_ping(&mut input, 1);

    match mode {
        "success" => {
            output.write_all(b" \t").expect("write valid JSON padding");
            write_response(&mut output, first["id"].clone());
            let second = read_ping(&mut input, 2);
            write_response(&mut output, second["id"].clone());
        }
        "silent" => {}
        "partial-json" => {
            output
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":")
                .expect("write partial fixture response");
            output.flush().expect("flush partial fixture response");
        }
        // Only the EOF case exits intentionally; the other cases require parent cleanup.
        "eof" => return,
        "invalid-json" => {
            writeln!(output, "{INVALID_JSON}").expect("write invalid fixture JSON");
            output.flush().expect("flush invalid fixture JSON");
        }
        "invalid-padding" => {
            let response = json!({"jsonrpc": "2.0", "id": first["id"], "result": {}});
            writeln!(output, "{response}\u{a0}").expect("write invalid JSON padding");
            output.flush().expect("flush padded response");
        }
        "wrong-id" => write_response(&mut output, json!(2)),
        "ambiguous-response" => {
            let response = json!({
                "jsonrpc": "2.0", "id": first["id"], "result": {},
                "error": {"code": -32603, "message": "fixture error"},
            });
            writeln!(output, "{response}").expect("write ambiguous response");
            output.flush().expect("flush ambiguous response");
        }
        _ => panic!("unknown fixture mode: {mode}"),
    }

    // Keep stdout open and the process alive well beyond every acceptance deadline.
    thread::sleep(FIXTURE_LIFETIME);
}

fn spawn_fixture(mode: &str) -> McpStdioClient {
    let binary = env::current_exe().expect("locate the integration test binary");
    McpStdioClient::spawn_with_timeout(
        None,
        Some(&binary),
        &[(FIXTURE_MODE_ENV, mode)],
        RESPONSE_TIMEOUT,
    )
    .unwrap_or_else(|error| panic!("spawn {mode} fixture: {error}"))
}

fn assert_cleanup(cleanup: &Value) {
    assert!(
        cleanup["processId"].as_u64().is_some_and(|id| id > 0),
        "{cleanup}"
    );
    assert_eq!(cleanup["serverExitObserved"], json!(true), "{cleanup}");
    assert_eq!(cleanup["ioThreadReleased"], json!(true), "{cleanup}");
    assert_eq!(cleanup["ioThreadPanicked"], json!(false), "{cleanup}");
}

fn assert_not_queued(result: Result<Value, String>) {
    let error = result.expect_err("a stopped transport must reject subsequent requests");
    assert!(error.contains("transport is stopped"), "{error}");
    assert!(error.contains("request not queued"), "{error}");
}

fn assert_elapsed(mode: &str, elapsed: Duration, request_count: u32) {
    let limit = RESPONSE_TIMEOUT * request_count + CLEANUP_BUDGET + SCHEDULING_ALLOWANCE;
    assert!(
        elapsed <= limit,
        "{mode} exceeded its request/cleanup deadline: elapsed={elapsed:?}, limit={limit:?}"
    );
}

fn cleanup_from_timeout(error: &str) -> Value {
    let start = error
        .find('{')
        .expect("timeout error must include cleanup JSON");
    serde_json::Deserializer::from_str(&error[start..])
        .into_iter::<Value>()
        .next()
        .expect("timeout cleanup JSON must be present")
        .expect("timeout cleanup JSON must be valid")
}

fn successful_case() {
    let mut client = spawn_fixture("success");
    let start = Instant::now();
    let first = client.ping();
    let second = client.ping();
    let cleanup = client.finish();
    let stopped = client.ping();
    let elapsed = start.elapsed();

    // Reclaim the child before asserting response details, including on failure.
    let cleanup = cleanup.expect("finish successful fixture");
    assert_cleanup(&cleanup);
    assert_elapsed("success", elapsed, 2);
    for (id, response) in [(1_u64, first), (2_u64, second)] {
        let response = response.expect("successful fixture must reply to each ping");
        assert_eq!(response["jsonrpc"], json!("2.0"), "{response}");
        assert_eq!(response["id"], json!(id), "{response}");
        assert_eq!(
            response["result"],
            json!({"fixture": FIXTURE_MARKER, "requestId": id}),
            "{response}"
        );
    }
    assert_not_queued(stopped);
}

fn initialize_case(mode: &str) {
    let mut client = spawn_fixture(mode);
    let start = Instant::now();
    let response = client.initialize();
    let ping = client.ping();
    let cleanup = client.finish().expect("finish initialize fixture");
    assert_cleanup(&cleanup);
    assert_elapsed(mode, start.elapsed(), 3);
    if mode == "initialize-unknown" {
        assert!(response.unwrap_err().contains("protocolVersion"));
        assert_not_queued(ping);
        return;
    }
    let response = response.expect("initialize response");
    if mode == "initialize-error" {
        assert_eq!(response["error"]["code"], -32602);
    } else {
        assert_eq!(response["result"]["protocolVersion"], mode.trim_start_matches("initialize-"));
    }
    assert_eq!(ping.expect("ping after initialize")["result"]["requestId"], 2);
}

fn failed_case(mode: &str) {
    let mut client = spawn_fixture(mode);
    let start = Instant::now();
    let response = client.ping();
    let request_elapsed = start.elapsed();
    let retry_start = Instant::now();
    let retry = client.ping();
    let retry_elapsed = retry_start.elapsed();
    let finish_start = Instant::now();
    let cleanup = client.finish();
    let finish_elapsed = finish_start.elapsed();
    let elapsed = start.elapsed();

    let cleanup = cleanup.unwrap_or_else(|error| panic!("finish {mode} fixture: {error}"));
    assert_cleanup(&cleanup);
    assert_elapsed(mode, elapsed, 1);
    assert!(
        finish_elapsed <= CLEANUP_BUDGET + SCHEDULING_ALLOWANCE,
        "{mode} finish exceeded its cleanup deadline: {finish_elapsed:?}"
    );
    assert!(
        retry_elapsed <= SCHEDULING_ALLOWANCE,
        "{mode} stopped transport waited on another request: {retry_elapsed:?}"
    );
    assert_not_queued(retry);

    let error = response.expect_err("failure fixture must not produce a successful response");
    match mode {
        "silent" | "partial-json" => {
            assert!(
                request_elapsed >= RESPONSE_TIMEOUT,
                "{mode} failed before its response deadline: {request_elapsed:?}; {error}"
            );
            for context in [
                "timed out waiting",
                "method=ping",
                "id=1",
                "requestQueued=true",
            ] {
                assert!(error.contains(context), "missing {context}: {error}");
            }
            assert!(
                error.contains("requestWritten=true") || error.contains("requestWritten=false"),
                "{error}"
            );
            let recorded_cleanup = cleanup_from_timeout(&error);
            assert_cleanup(&recorded_cleanup);
            assert_eq!(recorded_cleanup, cleanup, "{error}");
        }
        "eof" => {
            assert!(
                error.contains("MCP server closed stdout before replying to ping"),
                "{error}"
            );
        }
        "invalid-json" => {
            let original = serde_json::from_str::<Value>(INVALID_JSON)
                .expect_err("fixture JSON must remain invalid");
            let expected = format!("parse response JSON for ping: {original}");
            assert!(error.contains(&expected), "{error}");
        }
        "invalid-padding" => {
            assert!(error.contains("parse response JSON for ping"), "{error}");
            assert!(error.contains("responseReceived=true"), "{error}");
        }
        "wrong-id" => {
            let expected = format!(
                "mismatched JSON-RPC response id for ping: expected 1, got {:?}",
                Some(json!(2))
            );
            assert!(error.contains(&expected), "{error}");
        }
        "ambiguous-response" => {
            assert!(error.contains("invalid JSON-RPC response for ping"), "{error}");
            assert!(error.contains("responseReceived=true"), "{error}");
        }
        _ => panic!("unknown failure case: {mode}"),
    }
}

fn acceptance() {
    successful_case();
    let handshakes = [
        "initialize-2025-03-26", "initialize-2025-06-18", "initialize-error", "initialize-unknown",
    ];
    for mode in handshakes {
        initialize_case(mode);
    }
    let failures = [
        "silent", "partial-json", "eof", "invalid-json", "wrong-id", "ambiguous-response",
        "invalid-padding",
    ];
    for mode in failures {
        failed_case(mode);
    }
    let cases = failures.len() + handshakes.len() + 1;
    eprintln!("MCP stdio lifecycle acceptance passed ({cases} cases).");
}
