mod client_config;
mod publication;
mod toml_parse;
mod workspace;

use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Serialize;
use serde_json::Value;

use crate::client_entry::{
    EntrypointInspection, absolutize, default_root, resolve_cargo_command,
};
use crate::install::ClientTargetInfo;

pub use client_config::check_client_config;
pub use publication::check_publication;
pub use toml_parse::parse_codex_toml_entry;
pub use workspace::check_workspace;
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl Issue {
    fn new(code: &str, message: &str, details: Option<Value>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.to_owned(),
            details,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CargoWorkspaceSummary {
    pub path: String,
    pub exists: bool,
    pub members_present: Vec<String>,
    pub missing_members: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogSummary {
    pub expected_tool_count: usize,
    pub actual_tool_count: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceCheckResult {
    pub ok: bool,
    pub project_root: String,
    pub architecture: String,
    pub cargo_workspace: CargoWorkspaceSummary,
    pub catalog: CatalogSummary,
    pub client_entrypoint: EntrypointInspection,
    pub forbidden_legacy_paths: Vec<String>,
    pub legacy_paths_present: Vec<String>,
    pub issue_count: usize,
    pub issues: Vec<Issue>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IgnoreEntry {
    pub path: String,
    pub ignored: bool,
    pub pattern: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicationCheckResult {
    pub ok: bool,
    pub project_root: String,
    pub architecture: String,
    pub tracked_docs: Vec<String>,
    pub expected_tracked_docs: Vec<String>,
    pub tracked_internal_paths: Vec<String>,
    pub ignored_paths: Vec<IgnoreEntry>,
    pub required_ignored_paths: Vec<String>,
    pub legacy_workspace_paths: Vec<String>,
    pub client_entrypoint: EntrypointInspection,
    pub issue_count: usize,
    pub issues: Vec<Issue>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ConfigClient {
    #[default]
    Auto,
    Codex,
}

impl std::str::FromStr for ConfigClient {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.eq_ignore_ascii_case("auto") {
            Ok(Self::Auto)
        } else if value.eq_ignore_ascii_case("codex") {
            Ok(Self::Codex)
        } else {
            Err(format!("unsupported --client {value:?}; use auto or codex"))
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ClientConfigOptions {
    pub root: Option<PathBuf>,
    pub client: ConfigClient,
    pub config_path: Option<PathBuf>,
    pub entrypoint_path: Option<PathBuf>,
    pub expected_profile: Option<String>,
    pub strict: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NextAction {
    pub action: String,
    pub command: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientConfigCheckResult {
    pub ok: bool,
    pub strict: bool,
    pub project_root: String,
    pub runtime: String,
    pub command: String,
    pub args: Vec<String>,
    pub config_path: String,
    pub client_target: ClientTargetInfo,
    pub server_entry: EntrypointInspection,
    pub config_exists: bool,
    pub config_status: String,
    pub has_windows_control_mcp: bool,
    pub automation_profile: Option<String>,
    pub issue_count: usize,
    pub issues: Vec<Issue>,
    pub next_actions: Vec<NextAction>,
    pub expected_entry: Value,
    pub observed_entry: Option<Value>,
}


pub fn run_smoke_command(root: Option<&Path>, smoke_args: &[String]) -> Result<i32, String> {
    let base_root = match root {
        Some(path) if !path.as_os_str().is_empty() => absolutize(path),
        _ => default_root(),
    };
    let smoke_args = smoke_args_with_default_root(smoke_args, &base_root);
    let manifest_path = base_root.join("native").join("rust").join("Cargo.toml");

    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling_name = if cfg!(windows) {
            "windows-control-smoke.exe"
        } else {
            "windows-control-smoke"
        };
        let sibling = dir.join(sibling_name);
        if sibling.is_file() {
            let status = Command::new(&sibling)
                .args(&smoke_args)
                .stdin(Stdio::inherit())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .status()
                .map_err(|err| format!("spawn {}: {err}", sibling.display()))?;
            return Ok(status.code().unwrap_or(1));
        }
    }

    let (cargo_cmd, _) = resolve_cargo_command();
    let mut cmd = Command::new(cargo_cmd);
    cmd.args([
        "run",
        "--quiet",
        "--manifest-path",
        &manifest_path.to_string_lossy(),
        "--bin",
        "windows-control-smoke",
        "--",
    ]);
    cmd.args(&smoke_args);
    let status = cmd
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .map_err(|err| format!("spawn cargo smoke-run: {err}"))?;
    Ok(status.code().unwrap_or(1))
}

fn smoke_args_with_default_root(args: &[String], root: &Path) -> Vec<String> {
    let mut forwarded = args.to_vec();
    if args.first().is_some_and(|command| matches!(command.as_str(),
        "core" | "handshake" | "client-handshake" | "install-rollback" | "win32-fixture" | "charmap" | "agent-lifecycle"))
        && !args.iter().skip(1).any(|arg| arg == "--root")
    {
        // Keep the caller's cwd for relative --server-bin and explicit smoke roots.
        // The wrapper root supplies only the smoke command's otherwise missing root.
        forwarded.extend(["--root".to_owned(), root.to_string_lossy().into_owned()]);
    }
    forwarded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoke_run_supplies_selected_root_without_changing_relative_arguments_or_parent_cwd() -> Result<(), String> {
        let parent = env::current_dir().map_err(|err| err.to_string())?;
        let root = parent.join("selected project with spaces");
        for command in ["core", "handshake", "install-rollback", "win32-fixture", "charmap", "agent-lifecycle"] {
            let mut args = vec![command.to_owned()];
            if matches!(command, "core" | "handshake" | "win32-fixture" | "charmap") {
                args.extend(["--server-bin".into(), "relative server.exe".into()]);
            }
            let forwarded = smoke_args_with_default_root(&args, &root);
            assert_eq!(&forwarded[..args.len()], &args);
            assert_eq!(&forwarded[args.len()..], &["--root".to_owned(), root.to_string_lossy().into_owned()]);
            assert_eq!(Path::new(&forwarded[args.len() + 1]), root);
        }
        assert_eq!(env::current_dir().map_err(|err| err.to_string())?, parent);
        Ok(())
    }

    #[test]
    fn smoke_run_forwards_client_handshake_default_root_without_changing_config_arguments() {
        let root = PathBuf::from("C:/selected project");
        let args = ["client-handshake","--config-path","relative client.toml","--client","codex",
            "--entrypoint-path","relative server.exe","--expected-profile","manual"]
            .map(str::to_owned).to_vec();
        let mut expected = args.clone();
        expected.extend(["--root".to_owned(),root.to_string_lossy().into_owned()]);
        assert_eq!(smoke_args_with_default_root(&args,&root),expected);
        for child_root in [vec!["--root","child project"],vec!["--root"],
            vec!["--root","first","--root","second"]] {
            let mut selected = args.clone();
            selected.extend(child_root.into_iter().map(str::to_owned));
            assert_eq!(smoke_args_with_default_root(&selected,&root),selected);
        }
    }

    #[test]
    fn smoke_run_preserves_explicit_child_roots_and_child_validation() -> Result<(), String> {
        let parent = env::current_dir().map_err(|err| err.to_string())?;
        let root = parent.join("wrapper root");
        for args in [
            vec!["core".into(), "--root".into(), "child project".into()],
            vec!["handshake".into(), "--server-bin".into(), "relative server.exe".into(),
                "--root".into(), parent.to_string_lossy().into_owned()],
            vec!["core".into(), "--root".into()],
            vec!["core".into(), "--root".into(), "-h".into()],
            vec!["core".into(), "--root".into(), "--unknown".into()],
            vec!["core".into(), "--root".into(), "first".into(), "--root".into(), "second".into()],
            vec!["fixture-window".into(), "--title".into(), "child project".into()],
            vec!["help".into()],
            vec!["unknown".into()],
            vec![],
        ] {
            assert_eq!(smoke_args_with_default_root(&args, &root), args);
        }
        assert_eq!(env::current_dir().map_err(|err| err.to_string())?, parent);
        Ok(())
    }
}
