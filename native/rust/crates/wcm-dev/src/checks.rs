use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Serialize;
use serde_json::{Map, Value, json};
use wcm_core::catalog::tool_catalog;

use crate::client_entry::{
    EntrypointInspection, MANIFEST_REL_PATH, MCP_ENTRYPOINT_REL_PATH, SERVER_NAME, absolutize,
    args_match, command_spec, default_root, inspect_entrypoint, normalize_path_text,
    resolve_cargo_command, resolve_paths,
};
use crate::install::{
    ClientTargetInfo, client_target, default_claude_config_path, default_codex_config_path,
    read_json_object,
};

const EXPECTED_WORKSPACE_MEMBERS: [&str; 5] = [
    "crates/wcm-core",
    "crates/wcm-mcp",
    "crates/wcm-agent",
    "crates/wcm-dev",
    "crates/wcm-smoke",
];

const EXPECTED_TRACKED_DOCS: [&str; 3] = ["README.ja.md", "README.md", "README.zh-CN.md"];

const REQUIRED_IGNORED_PATHS: [&str; 6] = [
    ".env",
    ".env.local",
    ".codex/config.toml",
    "AGENTS.md",
    "docs/evidence/client-config-backups/claude_desktop_config.example.json",
    "docs/evidence/RECOVERY_EVIDENCE.md",
];

const FORBIDDEN_LEGACY_WORKSPACE_PATHS: [&str; 18] = [
    "package.json",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "pnpm-lock.yaml",
    "pnpm-workspace.yaml",
    "yarn.lock",
    "bun.lock",
    "bun.lockb",
    "go.work",
    "go.work.sum",
    "tsconfig.base.json",
    "tsconfig.json",
    "node_modules",
    "native/go",
    "native/dotnet",
    "native/host",
    "packages",
    "scripts",
];

const ALLOWED_CLIENT_PROFILES: [&str; 5] = [
    "manual",
    "desktop-auto",
    "input-auto",
    "system-auto",
    "dev-auto",
];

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

#[derive(Debug, Clone, Default)]
pub struct ClientConfigOptions {
    pub root: Option<PathBuf>,
    pub client: String,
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

pub fn check_workspace(root: Option<&Path>) -> WorkspaceCheckResult {
    let base_root = match root {
        Some(path) if !path.as_os_str().is_empty() => absolutize(path),
        _ => default_root(),
    };
    let mut issues = Vec::new();

    let manifest_abs = base_root.join("native").join("rust").join("Cargo.toml");
    let cargo_workspace = inspect_cargo_workspace(&manifest_abs, &mut issues);

    let legacy_paths_present = existing_relative_paths(&base_root, &FORBIDDEN_LEGACY_WORKSPACE_PATHS);
    if !legacy_paths_present.is_empty() {
        issues.push(Issue::new(
            "legacy_workspace_path_present",
            "Rust-only workspace must not retain legacy runtime or external script surfaces.",
            Some(json!({ "paths": legacy_paths_present })),
        ));
    }

    let catalog_tools = tool_catalog();
    let catalog = CatalogSummary {
        expected_tool_count: 31,
        actual_tool_count: catalog_tools.len(),
    };
    if catalog.actual_tool_count != catalog.expected_tool_count {
        issues.push(Issue::new(
            "catalog_count_mismatch",
            "Tool catalog must expose exactly 31 native Rust tools.",
            Some(json!({
                "expected": catalog.expected_tool_count,
                "actual": catalog.actual_tool_count,
            })),
        ));
    }

    let entry_paths = match resolve_paths(Some(&base_root), None) {
        Ok(paths) => paths,
        Err(err) => {
            issues.push(Issue::new("entrypoint_resolve_failed", &err, None));
            return WorkspaceCheckResult {
                ok: false,
                project_root: base_root.to_string_lossy().to_string(),
                architecture: "rust-only".to_owned(),
                cargo_workspace,
                catalog,
                client_entrypoint: EntrypointInspection {
                    path: MCP_ENTRYPOINT_REL_PATH.to_owned(),
                    exists: false,
                    is_file: false,
                    valid: false,
                    size_bytes: 0,
                    missing_markers: vec!["resolve_failed".to_owned()],
                    read_error: Some(err),
                },
                forbidden_legacy_paths: FORBIDDEN_LEGACY_WORKSPACE_PATHS
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect(),
                legacy_paths_present,
                issue_count: issues.len(),
                issues,
            };
        }
    };
    let client_entrypoint = inspect_entrypoint(&entry_paths);
    if !client_entrypoint.valid {
        issues.push(Issue::new(
            "client_entrypoint_invalid",
            "The MCP client entrypoint must be a runnable native Rust stdio server.",
            Some(json!({
                "path": client_entrypoint.path,
                "exists": client_entrypoint.exists,
                "missingMarkers": client_entrypoint.missing_markers,
            })),
        ));
    }

    WorkspaceCheckResult {
        ok: issues.is_empty(),
        project_root: base_root.to_string_lossy().to_string(),
        architecture: "rust-only".to_owned(),
        cargo_workspace,
        catalog,
        client_entrypoint,
        forbidden_legacy_paths: FORBIDDEN_LEGACY_WORKSPACE_PATHS
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
        legacy_paths_present,
        issue_count: issues.len(),
        issues,
    }
}

pub fn check_publication(root: Option<&Path>) -> PublicationCheckResult {
    let base_root = match root {
        Some(path) if !path.as_os_str().is_empty() => absolutize(path),
        _ => default_root(),
    };
    let mut issues = Vec::new();

    let tracked_paths = run_git_lines(&base_root, &["ls-files"], &mut issues);
    let tracked_set: BTreeSet<String> = tracked_paths.iter().cloned().collect();

    let mut tracked_docs: Vec<String> = tracked_paths
        .iter()
        .filter(|path| path.starts_with("docs/") || path.ends_with(".md"))
        .cloned()
        .collect();
    tracked_docs.sort();
    let expected_docs: Vec<String> = EXPECTED_TRACKED_DOCS
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let missing_docs: Vec<String> = expected_docs
        .iter()
        .filter(|doc| !tracked_docs.contains(doc))
        .cloned()
        .collect();
    let unexpected_docs: Vec<String> = tracked_docs
        .iter()
        .filter(|doc| !expected_docs.contains(doc))
        .cloned()
        .collect();
    if !missing_docs.is_empty() || !unexpected_docs.is_empty() {
        issues.push(Issue::new(
            "tracked_docs_mismatch",
            "Tracked Markdown/docs boundary does not match the publication allowlist.",
            Some(json!({
                "expected": expected_docs,
                "actual": tracked_docs,
                "missing": missing_docs,
                "unexpected": unexpected_docs,
            })),
        ));
    }

    let mut ls_internal_args = vec!["ls-files", "--"];
    ls_internal_args.extend(REQUIRED_IGNORED_PATHS.iter().copied());
    let mut tracked_internal_paths = run_git_lines(&base_root, &ls_internal_args, &mut issues);
    tracked_internal_paths.sort();
    if !tracked_internal_paths.is_empty() {
        issues.push(Issue::new(
            "internal_paths_tracked",
            "Internal-only paths must not be tracked by git.",
            Some(json!({ "paths": tracked_internal_paths })),
        ));
    }

    let mut check_ignore_args = vec!["check-ignore", "-v", "--"];
    check_ignore_args.extend(REQUIRED_IGNORED_PATHS.iter().copied());
    let ignore_lines = run_git_lines(&base_root, &check_ignore_args, &mut issues);
    let mut ignored_map: BTreeMap<String, Option<String>> = BTreeMap::new();
    for line in ignore_lines {
        if let Some((source, path)) = line.split_once('\t') {
            let pattern = source.rsplit(':').next().map(|s| s.to_owned());
            ignored_map.insert(path.replace('\\', "/"), pattern);
        }
    }
    let mut ignored_paths = Vec::new();
    let mut unignored = Vec::new();
    for required in REQUIRED_IGNORED_PATHS {
        if let Some(pattern) = ignored_map.get(required) {
            ignored_paths.push(IgnoreEntry {
                path: required.to_owned(),
                ignored: true,
                pattern: pattern.clone(),
            });
        } else {
            unignored.push(required.to_owned());
        }
    }
    if !unignored.is_empty() {
        issues.push(Issue::new(
            "internal_paths_not_ignored",
            "Required internal-only paths are not ignored by git.",
            Some(json!({ "paths": unignored })),
        ));
    }

    let mut legacy_workspace_paths: Vec<String> = tracked_paths
        .iter()
        .filter(|path| {
            FORBIDDEN_LEGACY_WORKSPACE_PATHS.iter().any(|legacy| {
                path.as_str() == *legacy || path.starts_with(&format!("{legacy}/"))
            })
        })
        .cloned()
        .collect();
    legacy_workspace_paths.sort();
    if !legacy_workspace_paths.is_empty() {
        issues.push(Issue::new(
            "legacy_workspace_surface_tracked",
            "Rust-only publication boundary must not track legacy workspace metadata or runtimes.",
            Some(json!({ "paths": legacy_workspace_paths })),
        ));
    }

    if !tracked_set.contains(MANIFEST_REL_PATH) {
        issues.push(Issue::new(
            "cargo_manifest_not_tracked",
            "Rust workspace Cargo.toml must be tracked by git.",
            Some(json!({ "path": MANIFEST_REL_PATH })),
        ));
    }
    if !tracked_set.contains(MCP_ENTRYPOINT_REL_PATH) {
        issues.push(Issue::new(
            "client_entrypoint_not_tracked",
            "Native Rust MCP stdio entrypoint must be tracked by git.",
            Some(json!({ "path": MCP_ENTRYPOINT_REL_PATH })),
        ));
    }

    let client_entrypoint = match resolve_paths(Some(&base_root), None) {
        Ok(paths) => inspect_entrypoint(&paths),
        Err(err) => EntrypointInspection {
            path: MCP_ENTRYPOINT_REL_PATH.to_owned(),
            exists: false,
            is_file: false,
            valid: false,
            size_bytes: 0,
            missing_markers: vec!["resolve_failed".to_owned()],
            read_error: Some(err),
        },
    };
    if !client_entrypoint.valid {
        issues.push(Issue::new(
            "client_entrypoint_invalid",
            "The published MCP client entrypoint must be a runnable native Rust stdio server.",
            Some(json!({
                "path": client_entrypoint.path,
                "exists": client_entrypoint.exists,
            })),
        ));
    }

    PublicationCheckResult {
        ok: issues.is_empty(),
        project_root: base_root.to_string_lossy().to_string(),
        architecture: "rust-only".to_owned(),
        tracked_docs,
        expected_tracked_docs: expected_docs,
        tracked_internal_paths,
        ignored_paths,
        required_ignored_paths: REQUIRED_IGNORED_PATHS
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
        legacy_workspace_paths,
        client_entrypoint,
        issue_count: issues.len(),
        issues,
    }
}

pub fn check_client_config(options: ClientConfigOptions) -> ClientConfigCheckResult {
    let base_root = match options.root.as_deref() {
        Some(path) if !path.as_os_str().is_empty() => absolutize(path),
        _ => default_root(),
    };
    let entry_paths = resolve_paths(Some(&base_root), options.entrypoint_path.as_deref())
        .unwrap_or_else(|_| crate::client_entry::EntryPaths {
            root: base_root.clone(),
            manifest_path: base_root.join("native").join("rust").join("Cargo.toml"),
            entrypoint_path: base_root
                .join("native")
                .join("rust")
                .join("crates")
                .join("wcm-mcp")
                .join("src")
                .join("main.rs"),
            binary_mode: false,
        });

    let config_path = match options.config_path {
        Some(path) if !path.as_os_str().is_empty() => absolutize(&path),
        _ => {
            if options.client.eq_ignore_ascii_case("codex") {
                default_codex_config_path()
            } else {
                default_claude_config_path()
            }
        }
    };

    let target = client_target(&config_path);
    let spec = command_spec(&entry_paths);
    let server_entry = inspect_entrypoint(&entry_paths);

    let mut issues = Vec::new();
    let mut next_actions = Vec::new();

    if !entry_paths.binary_mode && !spec.command_resolved_from_path {
        issues.push(Issue::new(
            "cargo_command_unresolved",
            "Cargo command could not be resolved from PATH.",
            Some(json!({ "fallback": spec.command })),
        ));
    }

    if !server_entry.exists {
        issues.push(Issue::new(
            "server_missing",
            "Native Rust MCP entrypoint is missing.",
            Some(json!({ "path": server_entry.path })),
        ));
    } else if !server_entry.valid {
        issues.push(Issue::new(
            "server_entry_invalid",
            "Native Rust MCP entrypoint is not a runnable stdio server.",
            Some(json!({
                "path": server_entry.path,
                "missingMarkers": server_entry.missing_markers,
            })),
        ));
    }

    let expected_profile = options
        .expected_profile
        .clone()
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| "desktop-auto".to_owned());

    let install_hint = if target.config_format == "codex-toml" {
        format!(
            "Update {} with [mcp_servers.windows-control-mcp], then restart Codex or start a new Codex session.",
            config_path.display()
        )
    } else {
        format!(
            "cargo run --manifest-path native/rust/Cargo.toml --bin windows-control-dev -- install-client --apply --config-path \"{}\" --profile \"{}\"",
            config_path.display(),
            expected_profile
        )
    };

    let config_exists = config_path.is_file();
    let mut config_parse_error: Option<String> = None;
    let mut parsed_entry: Option<Map<String, Value>> = None;

    if !config_exists {
        issues.push(Issue::new(
            "config_missing",
            "Client config file is missing.",
            Some(json!({ "path": config_path.to_string_lossy() })),
        ));
        next_actions.push(NextAction {
            action: "install-client-config".to_owned(),
            command: install_hint.clone(),
            reason: "config_missing".to_owned(),
        });
    } else if target.config_format == "codex-toml" {
        match fs::read_to_string(&config_path) {
            Ok(text) => match parse_codex_toml_entry(&text) {
                Ok(entry) => parsed_entry = entry,
                Err(err) => {
                    config_parse_error = Some(err.clone());
                    issues.push(Issue::new(
                        "config_parse_failed",
                        "Codex TOML client config could not be parsed.",
                        Some(json!({ "path": config_path.to_string_lossy(), "error": err })),
                    ));
                }
            },
            Err(err) => {
                config_parse_error = Some(err.to_string());
                issues.push(Issue::new(
                    "config_parse_failed",
                    "Client config could not be read.",
                    Some(json!({ "path": config_path.to_string_lossy(), "error": err.to_string() })),
                ));
            }
        }
    } else {
        match read_json_object(&config_path) {
            Ok(obj) => {
                parsed_entry = obj
                    .get("mcpServers")
                    .and_then(Value::as_object)
                    .and_then(|servers| servers.get(SERVER_NAME))
                    .and_then(Value::as_object)
                    .cloned();
            }
            Err(err) => {
                config_parse_error = Some(err.clone());
                issues.push(Issue::new(
                    "config_parse_failed",
                    "JSON client config could not be parsed.",
                    Some(json!({ "path": config_path.to_string_lossy(), "error": err })),
                ));
            }
        }
    }

    if config_exists && config_parse_error.is_none() && parsed_entry.is_none() {
        let missing_path = if target.config_format == "codex-toml" {
            "mcp_servers.windows-control-mcp"
        } else {
            "mcpServers.windows-control-mcp"
        };
        issues.push(Issue::new(
            "entry_missing",
            "Client config does not contain windows-control-mcp.",
            Some(json!({ "path": missing_path })),
        ));
        next_actions.push(NextAction {
            action: "install-client-config".to_owned(),
            command: install_hint.clone(),
            reason: "entry_missing".to_owned(),
        });
    }

    let mut has_windows_control_mcp = false;
    let mut automation_profile: Option<String> = None;
    let mut observed_entry: Option<Value> = None;

    if let Some(entry) = parsed_entry.as_ref() {
        let command = entry
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let entry_args: Vec<String> = entry
            .get("args")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let env_map = entry.get("env").and_then(Value::as_object);
        let raw_profile = env_map
            .and_then(|env| env.get("WINDOWS_CONTROL_MCP_PROFILE"))
            .and_then(Value::as_str)
            .unwrap_or("manual")
            .to_ascii_lowercase();
        let trusted_full_auto = raw_profile == "full-auto"
            || env_map
                .and_then(|env| env.get("WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO"))
                .and_then(Value::as_str)
                .map(|v| v == "1")
                .unwrap_or(false);
        let effective_profile = if trusted_full_auto {
            "dev-auto".to_owned()
        } else {
            raw_profile
        };
        automation_profile = Some(effective_profile.clone());

        let command_matches = !spec.command_resolved_from_path
            || normalize_path_text(command) == normalize_path_text(&spec.command)
            || (!entry_paths.binary_mode
                && (command.eq_ignore_ascii_case("cargo")
                    || command.eq_ignore_ascii_case("cargo.exe")));
        let args_matched = args_match(&entry_args, &spec.args);
        has_windows_control_mcp = command_matches && args_matched;

        observed_entry = Some(json!({
            "command": command,
            "args": entry_args,
            "automationProfile": effective_profile,
            "trustedFullAuto": trusted_full_auto,
        }));

        if !command_matches {
            issues.push(Issue::new(
                "command_mismatch",
                "Client command does not point to the expected Rust runtime command.",
                Some(json!({
                    "expected": spec.command,
                    "actual": command,
                })),
            ));
        }
        if !args_matched {
            issues.push(Issue::new(
                "server_path_mismatch",
                "Client args do not match the expected native Rust stdio entrypoint.",
                Some(json!({
                    "expected": spec.args,
                    "actual": entry_args,
                })),
            ));
        }
        if !ALLOWED_CLIENT_PROFILES.contains(&effective_profile.as_str()) {
            issues.push(Issue::new(
                "profile_invalid",
                "Client automation profile is missing or invalid.",
                Some(json!({ "actual": effective_profile })),
            ));
        }
        if let Some(expected) = options.expected_profile.as_deref()
            && !expected.is_empty()
            && effective_profile != expected
        {
            issues.push(Issue::new(
                "profile_mismatch",
                "Client automation profile does not match the expected profile.",
                Some(json!({
                    "expected": expected,
                    "actual": effective_profile,
                })),
            ));
        }
    }

    let has_invalid_entry = issues.iter().any(|issue| {
        matches!(
            issue.code.as_str(),
            "command_mismatch" | "server_path_mismatch" | "profile_invalid" | "profile_mismatch"
        )
    });
    if has_invalid_entry {
        next_actions.push(NextAction {
            action: "reinstall-client-config".to_owned(),
            command: install_hint,
            reason: "entry-invalid".to_owned(),
        });
    }

    let config_status = if !config_exists {
        "missing-config"
    } else if config_parse_error.is_some() {
        "parse-error"
    } else if parsed_entry.is_none() {
        "missing-entry"
    } else if has_invalid_entry {
        "entry-invalid"
    } else if issues.iter().any(|i| i.code == "server_missing") {
        "server-missing"
    } else if issues.iter().any(|i| i.code == "server_entry_invalid") {
        "server-entry-invalid"
    } else {
        "configured"
    };

    let expected_entry = json!({
        "runtime": spec.runtime,
        "command": spec.command,
        "args": spec.args,
        "env": {
            "WINDOWS_CONTROL_MCP_PROFILE": expected_profile,
        }
    });

    ClientConfigCheckResult {
        ok: issues.is_empty(),
        strict: options.strict,
        project_root: base_root.to_string_lossy().to_string(),
        runtime: spec.runtime,
        command: spec.command,
        args: spec.args,
        config_path: config_path.to_string_lossy().to_string(),
        client_target: target,
        server_entry,
        config_exists,
        config_status: config_status.to_owned(),
        has_windows_control_mcp,
        automation_profile,
        issue_count: issues.len(),
        issues,
        next_actions,
        expected_entry,
        observed_entry,
    }
}

pub fn run_smoke_command(root: Option<&Path>, smoke_args: &[String]) -> Result<i32, String> {
    let base_root = match root {
        Some(path) if !path.as_os_str().is_empty() => absolutize(path),
        _ => default_root(),
    };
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
                .args(smoke_args)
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
    cmd.args(smoke_args);
    let status = cmd
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .map_err(|err| format!("spawn cargo smoke-run: {err}"))?;
    Ok(status.code().unwrap_or(1))
}

fn inspect_cargo_workspace(
    manifest_abs: &Path,
    issues: &mut Vec<Issue>,
) -> CargoWorkspaceSummary {
    if !manifest_abs.is_file() {
        issues.push(Issue::new(
            "cargo_workspace_missing",
            "Rust workspace Cargo.toml is missing.",
            Some(json!({ "path": MANIFEST_REL_PATH })),
        ));
        return CargoWorkspaceSummary {
            path: MANIFEST_REL_PATH.to_owned(),
            exists: false,
            members_present: Vec::new(),
            missing_members: EXPECTED_WORKSPACE_MEMBERS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
        };
    }

    let content = match fs::read_to_string(manifest_abs) {
        Ok(text) => text,
        Err(err) => {
            issues.push(Issue::new(
                "cargo_workspace_read_failed",
                "Rust workspace Cargo.toml could not be read.",
                Some(json!({ "path": MANIFEST_REL_PATH, "error": err.to_string() })),
            ));
            return CargoWorkspaceSummary {
                path: MANIFEST_REL_PATH.to_owned(),
                exists: true,
                members_present: Vec::new(),
                missing_members: EXPECTED_WORKSPACE_MEMBERS
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect(),
            };
        }
    };

    let mut present = Vec::new();
    let mut missing = Vec::new();
    for member in EXPECTED_WORKSPACE_MEMBERS {
        if content.contains(&format!("\"{member}\"")) {
            present.push(member.to_owned());
        } else {
            missing.push(member.to_owned());
        }
    }
    if !missing.is_empty() {
        issues.push(Issue::new(
            "cargo_workspace_members_missing",
            "Rust workspace Cargo.toml is missing required member crates.",
            Some(json!({ "missing": missing })),
        ));
    }

    CargoWorkspaceSummary {
        path: MANIFEST_REL_PATH.to_owned(),
        exists: true,
        members_present: present,
        missing_members: missing,
    }
}

fn existing_relative_paths(root: &Path, rel_paths: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    for rel in rel_paths {
        if root.join(rel).exists() {
            found.push((*rel).to_owned());
        }
    }
    found.sort();
    found
}

fn run_git_lines(root: &Path, args: &[&str], issues: &mut Vec<Issue>) -> Vec<String> {
    let output = match Command::new("git").args(args).current_dir(root).output() {
        Ok(out) => out,
        Err(err) => {
            issues.push(Issue::new(
                "git_command_failed",
                "Git command failed while checking publication boundary.",
                Some(json!({ "args": args, "error": err.to_string() })),
            ));
            return Vec::new();
        }
    };
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| line.replace('\\', "/"))
        .collect()
}

pub fn parse_codex_toml_entry(text: &str) -> Result<Option<Map<String, Value>>, String> {
    let mut entry = Map::new();
    let mut env_map = Map::new();
    let mut has_entry = false;

    #[derive(Clone, Copy)]
    enum Section {
        None,
        Root,
        Env,
    }

    let mut current = Section::None;
    for (line_idx, raw_line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let stripped = strip_toml_comment(raw_line).trim();
        if stripped.is_empty() {
            continue;
        }
        if stripped.starts_with('[') && stripped.ends_with(']') {
            let header = &stripped[1..stripped.len() - 1];
            let parts = parse_toml_table_path(header)?;
            current = Section::None;
            if parts.len() >= 2 && parts[0] == "mcp_servers" && parts[1] == SERVER_NAME {
                has_entry = true;
                if parts.len() == 2 {
                    current = Section::Root;
                } else if parts.len() == 3 && parts[2] == "env" {
                    current = Section::Env;
                }
            }
            continue;
        }
        if matches!(current, Section::None) {
            continue;
        }
        let Some((key, value_text)) = stripped.split_once('=') else {
            return Err(format!("Unsupported TOML assignment at line {}", line_idx + 1));
        };
        let key_trimmed = key.trim();
        if key_trimmed.is_empty() {
            return Err(format!("Empty TOML key at line {}", line_idx + 1));
        }
        let value = parse_toml_value(value_text)?;
        match current {
            Section::Root => {
                entry.insert(key_trimmed.to_owned(), value);
            }
            Section::Env => {
                env_map.insert(key_trimmed.to_owned(), value);
            }
            Section::None => {}
        }
    }

    if !has_entry {
        return Ok(None);
    }
    entry.insert("env".to_owned(), Value::Object(env_map));
    Ok(Some(entry))
}

fn strip_toml_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if let Some(q) = quote {
            if ch == q && !(q == '"' && escaped) {
                quote = None;
            }
            escaped = ch == '\\' && !escaped;
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            continue;
        }
        if ch == '#' {
            return &line[..idx];
        }
    }
    line
}

fn parse_toml_string(raw: &str) -> String {
    let text = raw.trim();
    if text.len() >= 2
        && ((text.starts_with('\'') && text.ends_with('\''))
            || (text.starts_with('"') && text.ends_with('"')))
    {
        let body = &text[1..text.len() - 1];
        if text.starts_with('\'') {
            return body.to_owned();
        }
        return body.replace("\\\"", "\"").replace("\\\\", "\\");
    }
    text.to_owned()
}

fn split_toml_list(raw: &str) -> Result<Vec<String>, String> {
    let mut items = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in raw.chars() {
        if let Some(q) = quote {
            current.push(ch);
            if ch == q && !(q == '"' && escaped) {
                quote = None;
            }
            escaped = ch == '\\' && !escaped;
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            current.push(ch);
            continue;
        }
        if ch == ',' {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                items.push(trimmed.to_owned());
            }
            current.clear();
            continue;
        }
        current.push(ch);
    }
    if quote.is_some() {
        return Err("Unterminated TOML string in array value.".to_owned());
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        items.push(trimmed.to_owned());
    }
    Ok(items)
}

fn parse_toml_value(raw: &str) -> Result<Value, String> {
    let text = strip_toml_comment(raw).trim();
    if text.starts_with('[') && text.ends_with(']') {
        let parts = split_toml_list(&text[1..text.len() - 1])?;
        let mut arr = Vec::with_capacity(parts.len());
        for part in parts {
            arr.push(parse_toml_value(&part)?);
        }
        return Ok(Value::Array(arr));
    }
    if text == "true" {
        return Ok(Value::Bool(true));
    }
    if text == "false" {
        return Ok(Value::Bool(false));
    }
    Ok(Value::String(parse_toml_string(text)))
}

fn parse_toml_table_path(raw: &str) -> Result<Vec<String>, String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in raw.chars() {
        if let Some(q) = quote {
            current.push(ch);
            if ch == q && !(q == '"' && escaped) {
                quote = None;
            }
            escaped = ch == '\\' && !escaped;
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            current.push(ch);
            continue;
        }
        if ch == '.' {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                parts.push(parse_toml_string(trimmed));
            }
            current.clear();
            continue;
        }
        current.push(ch);
    }
    if quote.is_some() {
        return Err("Unterminated TOML table path string.".to_owned());
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        parts.push(parse_toml_string(trimmed));
    }
    Ok(parts)
}
