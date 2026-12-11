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
        let resolved_bin = resolve_server_binary(&base_root, server_bin)?;

        let (mut cmd, desc) = if let Some(bin) = resolved_bin {
            let label = bin.to_string_lossy().to_string();
            (Command::new(bin), label)
        } else {
            cargo_server_command(&base_root)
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

fn resolve_server_binary(root: &Path, explicit: Option<&Path>) -> Result<Option<PathBuf>, String> {
    if let Some(path) = explicit {
        let metadata = std::fs::metadata(path).map_err(|error| {
            format!(
                "inspect explicit MCP server binary ({}): {error}",
                path.display()
            )
        })?;
        if !metadata.is_file() {
            return Err(format!(
                "explicit MCP server binary is not a file: {}",
                path.display()
            ));
        }
        return Ok(Some(path.to_path_buf()));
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
            return Ok(Some(sibling));
        }
    }
    let debug_bin = root
        .join("native")
        .join("rust")
        .join("target")
        .join("debug")
        .join(&bin_name);
    if debug_bin.is_file() {
        return Ok(Some(debug_bin));
    }
    let release_bin = root
        .join("native")
        .join("rust")
        .join("target")
        .join("release")
        .join(&bin_name);
    if release_bin.is_file() {
        return Ok(Some(release_bin));
    }
    Ok(None)
}

fn cargo_server_command(root: &Path) -> (Command, String) {
    let manifest = root.join("native").join("rust").join("Cargo.toml");
    let (cargo_cmd, _) = resolve_cargo_command();
    let mut command = Command::new(&cargo_cmd);
    command
        .args(["run", "--quiet", "-j", "1", "--manifest-path"])
        .arg(&manifest)
        .args(["--bin", MCP_BIN_NAME]);
    let description = format!(
        "{cargo_cmd} run --quiet -j 1 --manifest-path {} --bin {MCP_BIN_NAME}",
        manifest.display(),
    );
    (command, description)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn explicit_binary_errors_do_not_select_a_fallback_or_spawn_another_server() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = env::temp_dir().join(format!("wcm-smoke-binary-{}-{nanos}", std::process::id()));
        let native = root.join("native");
        let rust = native.join("rust");
        let target = rust.join("target");
        let debug = target.join("debug");
        fs::create_dir_all(&debug).unwrap();
        let fallback = debug.join(if cfg!(windows) {
            format!("{MCP_BIN_NAME}.exe")
        } else {
            MCP_BIN_NAME.to_string()
        });
        let explicit = root.join("explicit-server");
        fs::write(&fallback, b"metadata-only fixture; never executed").unwrap();
        fs::write(&explicit, b"metadata-only fixture; never executed").unwrap();
        let missing = root.join("missing-server");

        let selected = resolve_server_binary(&root, Some(&explicit));
        let missing_resolution = resolve_server_binary(&root, Some(&missing));
        let directory_resolution = resolve_server_binary(&root, Some(&debug));
        let missing_spawn = McpStdioClient::spawn(Some(&root), Some(&missing), &[]).map(drop);
        let directory_spawn = McpStdioClient::spawn(Some(&root), Some(&debug), &[]).map(drop);
        let missing_core = crate::suites::run_core_smoke(crate::suites::CoreSmokeOptions {
            root: Some(root.clone()),
            server_bin: Some(missing.clone()),
        });
        let missing_fixture =
            crate::suites::run_win32_fixture_smoke(crate::suites::CoreSmokeOptions {
                root: Some(root.clone()),
                server_bin: Some(missing.clone()),
            });

        fs::remove_file(&explicit).unwrap();
        fs::remove_file(&fallback).unwrap();
        for directory in [&debug, &target, &rust, &native, &root] {
            fs::remove_dir(directory).unwrap();
        }
        assert_eq!(selected.unwrap(), Some(explicit));
        for failure in [
            missing_resolution.unwrap_err(),
            missing_spawn.unwrap_err(),
            missing_core.unwrap_err(),
            missing_fixture.unwrap_err(),
        ] {
            assert!(failure.contains("inspect explicit MCP server binary"));
            assert!(failure.contains(missing.to_str().unwrap()));
            assert!(!failure.contains("spawn MCP server"));
        }
        for failure in [
            directory_resolution.unwrap_err(),
            directory_spawn.unwrap_err(),
        ] {
            assert!(failure.contains("explicit MCP server binary is not a file"));
            assert!(failure.contains(debug.to_str().unwrap()));
            assert!(!failure.contains("spawn MCP server"));
        }
        assert!(!root.exists());
    }

    #[test]
    fn cargo_fallback_limits_jobs_and_preserves_manifest_argument_boundaries() {
        let root = Path::new("workspace with spaces");
        let (command, description) = cargo_server_command(root);
        let args: Vec<_> = command.get_args().map(|arg| arg.to_owned()).collect();
        let manifest = root.join("native").join("rust").join("Cargo.toml");
        assert_eq!(
            args,
            [
                std::ffi::OsString::from("run"),
                std::ffi::OsString::from("--quiet"),
                std::ffi::OsString::from("-j"),
                std::ffi::OsString::from("1"),
                std::ffi::OsString::from("--manifest-path"),
                manifest.as_os_str().to_owned(),
                std::ffi::OsString::from("--bin"),
                std::ffi::OsString::from(MCP_BIN_NAME),
            ]
        );
        assert!(description.contains("run --quiet -j 1"));
        assert!(description.contains(&manifest.display().to_string()));
    }
}
