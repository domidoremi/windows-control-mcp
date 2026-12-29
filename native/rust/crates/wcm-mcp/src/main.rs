#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::io;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [arg] if matches!(arg.as_str(), "--help" | "-h") => {
            println!(
                "windows-control-mcp-native {version}

Local stdio MCP server for Windows application inspection and automation.

Usage: windows-control-mcp-native [OPTIONS]

Options:
  -h, --help     Print help and exit
  -V, --version  Print version and exit

With no options, reads newline-delimited JSON-RPC from stdin and writes replies to stdout.
Native automation requires Windows 10 or 11.",
                version = wcm_mcp::server_version(),
            );
            return;
        }
        [arg] if matches!(arg.as_str(), "--version" | "-V") => {
            println!("windows-control-mcp-native {}", wcm_mcp::server_version());
            return;
        }
        _ => {}
    }
    #[cfg(windows)]
    if args.first().map(String::as_str) == Some("--print-window-capture-worker") {
        if let Err(err) = wcm_core::run_print_window_capture_worker(&args[1..]) {
            eprintln!("PrintWindow capture worker failed: {err}");
            std::process::exit(1);
        }
        return;
    }
    if args.first().map(String::as_str) == Some("--owned-desktop-worker") {
        if args.len() != 3 {
            eprintln!("Owned desktop worker requires desktop and job names.");
            std::process::exit(2);
        }
        if let Err(err) = wcm_core::run_owned_desktop_worker(&args[1], &args[2]) {
            eprintln!("Owned desktop worker failed: {err}");
            std::process::exit(1);
        }
        return;
    }
    let _ = wcm_core::providers::dpi::ensure_per_monitor_v2_dpi_awareness();
    let runtime = wcm_core::Runtime::from_os_env();
    let server = wcm_mcp::Server::new(&runtime);
    let stdin = io::stdin();
    let stdout = io::stdout();
    let result = server.serve(stdin.lock(), stdout.lock());
    #[cfg(windows)]
    wcm_core::providers::wgc::release_device_on_shutdown();
    if let Err(err) = result {
        eprintln!("windows-control-mcp-native stdio error: {err}");
        std::process::exit(1);
    }
}
