use std::fs;

use serde::Deserialize;
use serde_json::{Map, Value, json};
use wcm_core::{AUTOMATION_PROFILE_NAMES, RuntimeEnv, is_trusted_full_auto, resolve_automation_profile};

use crate::client_entry::{
    SERVER_NAME, absolutize, args_match, command_spec, default_root, inspect_entrypoint,
    normalize_path_text, resolve_paths,
};
use crate::install::{
    client_target, default_claude_config_path, default_codex_config_path, read_json_object,
};

use super::{
    ClientConfigCheckResult, ClientConfigOptions, Issue, NextAction, parse_codex_toml_entry,
};

const PROFILE_KEY: &str = "WINDOWS_CONTROL_MCP_PROFILE";
const TRUSTED_KEY: &str = "WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO";

fn client_profile_env(entry: &Map<String, Value>, issues: &mut Vec<Issue>) -> RuntimeEnv {
    let mut settings = RuntimeEnv::new();
    let Some(env) = entry.get("env") else {
        return settings;
    };
    let Some(env) = env.as_object() else {
        issues.push(Issue::new("profile_invalid", "Client env must be an object.", None));
        return settings;
    };
    for key in [PROFILE_KEY, TRUSTED_KEY] {
        let Some(value) = env.get(key) else { continue };
        if let Some(text) = value.as_str() {
            settings.insert(key.to_owned(), text.to_owned());
        } else {
            issues.push(Issue::new(
                "profile_invalid",
                "Client automation settings must be strings.",
                Some(json!({ "key": key })),
            ));
        }
    }
    settings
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
        let entry_args = match entry.get("args") {
            None => Some(Vec::new()),
            Some(value) => Vec::<String>::deserialize(value).ok(),
        };
        let profile_env = client_profile_env(entry, &mut issues);
        let effective_profile = resolve_automation_profile(&profile_env);
        automation_profile = Some(effective_profile.to_owned());

        let command_matches = !spec.command_resolved_from_path
            || normalize_path_text(command) == normalize_path_text(&spec.command)
            || (!entry_paths.binary_mode
                && (command.eq_ignore_ascii_case("cargo")
                    || command.eq_ignore_ascii_case("cargo.exe")));
        let args_matched = entry_args
            .as_deref()
            .is_some_and(|args| args_match(args, &spec.args));
        has_windows_control_mcp = command_matches && args_matched;

        observed_entry = Some(json!({
            "command": command,
            "args": entry_args,
            "automationProfile": effective_profile,
            "trustedFullAuto": is_trusted_full_auto(&profile_env),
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
                if entry_args.is_none() {
                    "Client args must be an array of strings."
                } else {
                    "Client args do not match the expected native Rust stdio entrypoint."
                },
                Some(json!({
                    "expected": spec.args,
                    "actual": entry_args,
                })),
            ));
        }
        if let Some(raw) = profile_env.get(PROFILE_KEY)
            && !raw.eq_ignore_ascii_case("full-auto")
            && !AUTOMATION_PROFILE_NAMES.iter().any(|name| raw.eq_ignore_ascii_case(name))
        {
            issues.push(Issue::new(
                "profile_invalid",
                "Client automation profile is invalid.",
                Some(json!({ "actual": raw })),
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

