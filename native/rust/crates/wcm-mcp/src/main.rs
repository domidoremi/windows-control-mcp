#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::io;

fn main() {
    let _ = wcm_core::providers::dpi::ensure_per_monitor_v2_dpi_awareness();
    let runtime = wcm_core::Runtime::from_os_env();
    let server = wcm_mcp::Server::new(&runtime);
    let stdin = io::stdin();
    let stdout = io::stdout();
    if let Err(err) = server.serve(stdin.lock(), stdout.lock()) {
        eprintln!("windows-control-mcp-native stdio error: {err}");
        std::process::exit(1);
    }
}
