#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use serde_json::{Value, json};

struct Fixture {
    root: PathBuf,
    server: PathBuf,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = std::env::temp_dir().join(format!(
            "wcm codex Team's $home {}", wcm_core::trace_id()
        ));
        let fixture = Self { server: root.join("synthetic server.exe"), root };
        fs::create_dir(&fixture.root)?;
        // Inspected only, never executed. No Cargo workspace is present.
        fs::write(&fixture.server, b"synthetic server fixture")?;
        Ok(fixture)
    }

    fn write_config(&self, relative: &str, toml: bool) -> io::Result<PathBuf> {
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().unwrap())?;
        let contents = if toml {
            format!("[mcp_servers.windows-control-mcp]\ncommand = {}\nargs = []\n",
                serde_json::to_string(&self.server.to_string_lossy())?)
        } else {
            json!({"mcpServers": {"windows-control-mcp": {
                "command": self.server, "args": []
            }}}).to_string()
        };
        fs::write(&path, contents)?;
        Ok(path)
    }

    fn check(&self, client: &str, codex_home: Option<&OsStr>, config: Option<&Path>, code: i32) -> io::Result<Value> {
        let before = snapshot(&self.root)?;
        let mut command = Command::new(env!("CARGO_BIN_EXE_windows-control-dev"));
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        command.current_dir(&self.root)
            .arg("client-config-check").arg("--client").arg(client).arg("--strict")
            .arg("--root").arg(&self.root).arg("--entrypoint-path").arg(&self.server)
            // Never consult the user's home or application configuration.
            .env("USERPROFILE", self.root.join("user-home"))
            .env("HOME", self.root.join("user-home"))
            .env("APPDATA", self.root.join("appdata"));
        match codex_home {
            Some(value) => { command.env("CODEX_HOME", value); }
            None => { command.env_remove("CODEX_HOME"); }
        }
        if let Some(config) = config { command.arg("--config-path").arg(config); }
        let output = command.output()?;
        assert_eq!(output.status.code(), Some(code), "stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        let result: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(snapshot(&self.root)?, before, "read-only check changed fixture files");
        Ok(result)
    }

    fn cleanup(self) -> io::Result<()> {
        fs::remove_dir_all(&self.root)?;
        assert!(!self.root.exists());
        Ok(())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Also remove synthetic input on assertion failure or an early I/O error.
        if self.root.exists() && let Err(err) = fs::remove_dir_all(&self.root) {
            eprintln!("failed to remove Codex fixture {}: {err}", self.root.display());
        }
    }
}

fn snapshot(root: &Path) -> io::Result<BTreeMap<PathBuf, Option<Vec<u8>>>> {
    fn visit(root: &Path, dir: &Path, files: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let relative = path.strip_prefix(root).unwrap().to_owned();
            if entry.file_type()?.is_dir() {
                files.insert(relative, None);
                visit(root, &path, files)?;
            } else {
                files.insert(relative, Some(fs::read(&path)?));
            }
        }
        Ok(())
    }
    let mut files = BTreeMap::new();
    visit(root, root, &mut files)?;
    Ok(files)
}

fn assert_codex(result: &Value, config: &Path, default_selected: bool) {
    assert_eq!(result["configPath"], config.to_string_lossy().as_ref());
    assert_eq!(result["clientTarget"]["configPath"], result["configPath"]);
    assert_eq!(result["clientTarget"]["client"], "codex");
    assert_eq!(result["clientTarget"]["configFormat"], "codex-toml");
    assert_eq!(result["clientTarget"]["defaultConfigPath"], default_selected);
    assert_eq!(result["clientTarget"]["currentSessionInspected"], false);
}

#[test]
fn codex_home_selects_absolute_and_child_cwd_relative_directories() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let config = fixture.write_config("custom Team's $home/config.toml", true)?;
    let home = config.parent().unwrap();
    let expected = home.canonicalize()?.join("config.toml");
    for value in [home.as_os_str(), OsStr::new("custom Team's $home")] {
        let result = fixture.check("codex", Some(value), None, 0)?;
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(result["configStatus"], "configured");
        assert_codex(&result, &expected, true);
        assert_eq!(result["nextActions"], json!([]));
    }
    fixture.cleanup()
}

#[test]
fn absent_or_empty_codex_home_uses_user_home_without_creating_or_rewriting_config() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let config = fixture.root.join("user-home").join(".codex").join("config.toml");
    for value in [None, Some(OsStr::new(""))] {
        let result = fixture.check("codex", value, None, 1)?;
        assert_eq!(result["configStatus"], "missing-config");
        assert_eq!(result["configExists"], false);
        assert_codex(&result, &config, true);
        assert!(!fixture.root.join("user-home").exists());
    }
    fixture.write_config("user-home/.codex/config.toml", true)?;
    for value in [None, Some(OsStr::new(""))] {
        let result = fixture.check("codex", value, None, 0)?;
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(result["configStatus"], "configured");
        assert_codex(&result, &config, true);
    }
    fixture.cleanup()
}

#[test]
fn invalid_codex_home_reports_path_error_without_fallback_or_install_hint() -> io::Result<()> {
    let fixture = Fixture::new()?;
    fixture.write_config("user-home/.codex/config.toml", true)?;
    let missing = fixture.root.join("missing-home");
    for value in [missing.as_os_str(), fixture.server.as_os_str(), OsStr::new("  ")] {
        let result = fixture.check("codex", Some(value), None, 1)?;
        assert_eq!(result["ok"], false);
        assert_eq!(result["configStatus"], "path-error");
        assert_codex(&result, Path::new(""), false);
        assert_eq!(result["configExists"], false);
        assert_eq!(result["hasWindowsControlMcp"], false);
        assert!(result["observedEntry"].is_null());
        assert_eq!(result["issues"].as_array().unwrap().len(), 1, "{result}");
        assert_eq!(result["issues"][0]["code"], "config_path_invalid");
        let actions = result["nextActions"].as_array().unwrap();
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0]["action"], "resolve-client-config-path");
        assert_eq!(actions[0]["reason"], "config_path_invalid");
        assert!(!actions[0]["command"].as_str().unwrap().contains("install-client"));
    }
    fixture.cleanup()
}

#[test]
fn explicit_json_and_toml_paths_work_despite_invalid_codex_home_for_both_clients() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let toml = fixture.write_config("explicit/config.toml", true)?;
    let json = fixture.write_config("explicit/client.json", false)?;
    for client in ["auto", "codex"] {
        for config in [&toml, &json] {
            let result = fixture.check(client, Some(fixture.server.as_os_str()), Some(config), 0)?;
            assert_eq!(result["ok"], true, "{result}");
            assert_eq!(result["configStatus"], "configured");
            assert_eq!(result["configPath"], config.to_string_lossy().as_ref());
            assert_eq!(result["clientTarget"]["defaultConfigPath"], false);
            assert_eq!(result["clientTarget"]["configFormat"],
                if config == &toml { "codex-toml" } else { "mcpServers-json" });
            assert_eq!(result["nextActions"], json!([]));
        }
    }
    fixture.cleanup()
}

#[test]
fn auto_default_keeps_claude_path_despite_invalid_codex_home() -> io::Result<()> {
    let fixture = Fixture::new()?;
    fixture.write_config("appdata/Claude/claude_desktop_config.json", false)?;
    let config = fixture.root.join("appdata").join("Claude").join("claude_desktop_config.json");
    let result = fixture.check("auto", Some(fixture.server.as_os_str()), None, 0)?;
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["configStatus"], "configured");
    assert_eq!(result["configPath"], config.to_string_lossy().as_ref());
    assert_eq!(result["clientTarget"]["client"], "claude-desktop");
    assert_eq!(result["clientTarget"]["defaultConfigPath"], true);
    assert_eq!(result["nextActions"], json!([]));
    fixture.cleanup()
}
