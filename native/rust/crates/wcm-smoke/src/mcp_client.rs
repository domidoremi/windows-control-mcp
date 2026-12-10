use std::env;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};
use wcm_dev::client_entry::{MCP_BIN_NAME, default_root, resolve_cargo_command};

pub struct McpStdioClient {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    pub server_desc: String,
}

impl McpStdioClient {
    pub fn spawn(
        root: Option<&Path>,
        server_bin: Option<&Path>,
        env_vars: &[(&str, &str)],
    ) -> Result<Self, String> {
        let base_root = root.map(Path::to_path_buf).unwrap_or_else(default_root);
        let resolved_bin = resolve_server_binary(&base_root, server_bin);

        let (mut cmd, desc) = if let Some(bin) = resolved_bin {
            let label = bin.to_string_lossy().to_string();
            (Command::new(bin), label)
        } else {
            let manifest = base_root.join("native").join("rust").join("Cargo.toml");
            let (cargo_cmd, _) = resolve_cargo_command();
            let mut c = Command::new(&cargo_cmd);
            c.args([
                "run",
                "--quiet",
                "--manifest-path",
                &manifest.to_string_lossy(),
                "--bin",
                MCP_BIN_NAME,
            ]);
            (
                c,
                format!("{cargo_cmd} run --manifest-path {} --bin {MCP_BIN_NAME}", manifest.display()),
            )
        };

        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (key, value) in env_vars {
            cmd.env(key, value);
        }

        let mut child = cmd
            .spawn()
            .map_err(|err| format!("spawn MCP server ({desc}): {err}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "MCP server stdin pipe unavailable".to_owned())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "MCP server stdout pipe unavailable".to_owned())?;

        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
            next_id: 1,
            server_desc: desc,
        })
    }

    pub fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let serialized =
            serde_json::to_string(&payload).map_err(|err| format!("serialize request: {err}"))?;
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| "MCP server stdin already closed".to_owned())?;
        stdin
            .write_all(serialized.as_bytes())
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.flush())
            .map_err(|err| format!("write request {method}: {err}"))?;

        let mut line = String::new();
        let read = self
            .stdout
            .read_line(&mut line)
            .map_err(|err| format!("read response for {method}: {err}"))?;
        if read == 0 {
            return Err(format!("MCP server closed stdout before replying to {method}"));
        }
        let response: Value = serde_json::from_str(line.trim())
            .map_err(|err| format!("parse response JSON for {method}: {err}"))?;
        if response.get("id").and_then(Value::as_u64) != Some(id) {
            return Err(format!(
                "mismatched JSON-RPC response id for {method}: expected {id}, got {:?}",
                response.get("id")
            ));
        }
        Ok(response)
    }

    pub fn initialize(&mut self) -> Result<Value, String> {
        self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": {
                    "name": "windows-control-smoke",
                    "version": wcm_core::SERVER_VERSION,
                }
            }),
        )
    }

    pub fn ping(&mut self) -> Result<Value, String> {
        self.request("ping", json!({}))
    }

    pub fn tools_list(&mut self) -> Result<Value, String> {
        self.request("tools/list", json!({}))
    }

    pub fn tools_call(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
        self.request(
            "tools/call",
            json!({
                "name": name,
                "arguments": arguments,
            }),
        )
    }
}

impl Drop for McpStdioClient {
    fn drop(&mut self) {
        let _ = self.stdin.take();
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

fn resolve_server_binary(root: &Path, explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = explicit
        && path.is_file()
    {
        return Some(path.to_path_buf());
    }
    let bin_name = if cfg!(windows) {
        format!("{MCP_BIN_NAME}.exe")
    } else {
        MCP_BIN_NAME.to_owned()
    };
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(&bin_name);
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    let debug_bin = root
        .join("native")
        .join("rust")
        .join("target")
        .join("debug")
        .join(&bin_name);
    if debug_bin.is_file() {
        return Some(debug_bin);
    }
    let release_bin = root
        .join("native")
        .join("rust")
        .join("target")
        .join("release")
        .join(&bin_name);
    if release_bin.is_file() {
        return Some(release_bin);
    }
    None
}
