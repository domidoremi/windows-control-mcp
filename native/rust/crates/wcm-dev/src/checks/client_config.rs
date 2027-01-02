use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value, json};
use wcm_core::catalog::parse_automation_profile;
use wcm_core::{AUTOMATION_PROFILE_NAMES, RuntimeEnv, is_trusted_full_auto, resolve_automation_profile};

use crate::client_entry::{
    MCP_BIN_NAME, SERVER_NAME, absolutize, args_match, command_spec, default_root, inspect_entrypoint,
    normalize_path_text, resolve_paths, CommandSpec, EntryPaths,
};
use crate::install::{
    client_target, codex_client_target, config_file_exists, default_claude_config_path, default_codex_config_path,
    ensure_json_servers, parse_json_object,
};

use super::{
    ClientConfigCheckResult, ClientConfigOptions, ConfigClient, Issue, NextAction, parse_codex_toml_entry,
};

const PROFILE_KEY: &str = "WINDOWS_CONTROL_MCP_PROFILE";
const TRUSTED_KEY: &str = "WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO";

fn powershell_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn client_profile_env(entry: &Map<String, Value>, issues: &mut Vec<Issue>) -> RuntimeEnv {
    let mut settings = RuntimeEnv::new();
    let Some(env) = entry.get("env") else {
        return settings;
    };
    let Some(env) = env.as_object() else {
        issues.push(Issue::new("profile_invalid", "Client env must be an object.", None));
        return settings;
    };
    for (key, value) in env {
        let automation_setting = matches!(key.as_str(), PROFILE_KEY | TRUSTED_KEY);
        if let Some(text) = value.as_str() {
            if automation_setting {
                settings.insert(key.to_owned(), text.to_owned());
            }
        } else {
            let kind = match value {
                Value::Null => "null",
                Value::Bool(_) => "boolean",
                Value::Number(_) => "number",
                Value::String(_) => "string",
                Value::Array(_) => "array",
                Value::Object(_) => "object",
            };
            issues.push(Issue::new(
                if automation_setting { "profile_invalid" } else { "entry_invalid" },
                if automation_setting {
                    "Client automation settings must be strings."
                } else {
                    "Client environment values must be strings."
                },
                Some(json!({ "key": key, "type": kind })),
            ));
        }
    }
    settings
}

fn parse_json_entry(path: &Path, text: &str) -> Result<Option<Map<String, Value>>, String> {
    let mut config = parse_json_object(path, text)?;
    match ensure_json_servers(&mut config)?.remove(SERVER_NAME) {
        None => Ok(None),
        Some(Value::Object(entry)) => Ok(Some(entry)),
        Some(_) => Err(format!("mcpServers.{SERVER_NAME} must be a JSON object.")),
    }
}

// Infer only the documented build outputs. Never inspect an arbitrary client command.
fn project_binary(root: &Path, entry: &Map<String, Value>) -> Option<PathBuf> {
    let command = normalize_path_text(entry.get("command")?.as_str()?);
    // Resolve an explicit --root . before comparing with a client's full build path.
    let target = std::path::absolute(root).ok()?.join("native").join("rust").join("target");
    let filename = format!("{MCP_BIN_NAME}.exe");
    ["debug", "release"]
        .into_iter()
        .map(|profile| target.join(profile).join(&filename))
        .find(|path| normalize_path_text(&path.to_string_lossy()) == command)
}

pub fn check_client_config(options: ClientConfigOptions) -> ClientConfigCheckResult {
    check_client_config_with_command(options, command_spec)
}

fn check_client_config_with_command(
    options: ClientConfigOptions, resolve_command: impl FnOnce(&EntryPaths) -> CommandSpec,
) -> ClientConfigCheckResult {
    check_client_config_with_resolvers(options, resolve_command, default_codex_config_path)
}

fn check_client_config_with_resolvers(
    options: ClientConfigOptions, resolve_command: impl FnOnce(&EntryPaths) -> CommandSpec,
    resolve_codex_config: impl FnOnce() -> Result<PathBuf, String>,
) -> ClientConfigCheckResult {
    let base_root = match options.root.as_deref() {
        Some(path) if !path.as_os_str().is_empty() => absolutize(path),
        _ => default_root(),
    };
    let explicit_config = options.config_path.filter(|path| !path.as_os_str().is_empty());
    let default_codex_selected = explicit_config.is_none() && options.client == ConfigClient::Codex;
    let resolved_config = match explicit_config {
        Some(path) => Ok(absolutize(&path)),
        _ => match options.client {
            ConfigClient::Auto => Ok(default_claude_config_path()),
            ConfigClient::Codex => resolve_codex_config(),
        },
    };
    let (config_path, path_error) = match resolved_config {
        Ok(path) => (path, None),
        Err(err) => (PathBuf::new(), Some(err)),
    };

    let target = if default_codex_selected {
        codex_client_target(&config_path, path_error.is_none())
    } else {
        client_target(&config_path)
    };
    let mut config_issue = None;
    let file = match &path_error {
        Some(err) => Err(err.clone()),
        None => config_file_exists(&config_path),
    };
    let config_exists = matches!(file, Ok(true));
    let contents = file.and_then(|exists| {
        if exists {
            fs::read_to_string(&config_path).map(Some).map_err(|err| err.to_string())
        } else {
            Ok(None)
        }
    });
    let (parsed_entry, config_error) = match contents {
        Err(err) => {
            config_issue = Some(Issue::new(
                if path_error.is_some() { "config_path_invalid" } else { "config_read_failed" },
                if path_error.is_some() {
                    "Codex config path could not be resolved. Fix CODEX_HOME or specify --config-path."
                } else {
                    "Client config could not be read."
                },
                Some(json!({ "path": config_path.to_string_lossy(), "error": err })),
            ));
            (None, Some(if path_error.is_some() { "path-error" } else { "read-error" }))
        }
        Ok(None) => {
            config_issue = Some(Issue::new(
                "config_missing",
                "Client config file is missing.",
                Some(json!({ "path": config_path.to_string_lossy() })),
            ));
            (None, None)
        }
        Ok(Some(text)) => {
            let parsed = if target.config_format == "codex-toml" {
                parse_codex_toml_entry(&text)
            } else {
                parse_json_entry(&config_path, &text)
            };
            match parsed {
                Ok(entry) => (entry, None),
                Err(err) => {
                    config_issue = Some(Issue::new(
                        "config_parse_failed",
                        "Client config could not be parsed.",
                        Some(json!({ "path": config_path.to_string_lossy(), "error": err })),
                    ));
                    (None, Some("parse-error"))
                }
            }
        }
    };

    let entrypoint = options.entrypoint_path
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| project_binary(&base_root, parsed_entry.as_ref()?));
    let entry_paths = resolve_paths(Some(&base_root), entrypoint.as_deref())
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
    let spec = resolve_command(&entry_paths);
    let server_entry = inspect_entrypoint(&entry_paths);

    let mut issues = Vec::new();
    let mut next_actions = Vec::new();

    let missing_manifest = entry_paths.missing_cargo_manifest();
    if missing_manifest {
        issues.push(Issue::new(
            "cargo_workspace_missing",
            "Cargo launch requires a workspace Cargo.toml file. Check --root or specify the server executable with --entrypoint-path.",
            Some(json!({ "path": entry_paths.manifest_path })),
        ));
    }
    if !entry_paths.binary_mode && !spec.command_resolved_from_path {
        issues.push(Issue::new(
            "cargo_command_unresolved",
            "Cargo command could not be resolved from PATH. Make Cargo available to the client process or configure the standalone server executable, then restart the client.",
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

    // New entries default to manual. Existing entries keep their profile unless requested.
    let expected_profile = parse_automation_profile(options.expected_profile.as_deref().unwrap_or("manual"));
    if expected_profile.is_none() {
        issues.push(Issue::new(
            "expected_profile_invalid",
            "Use a supported --expected-profile or omit it to skip profile comparison.",
            Some(json!({ "profiles": AUTOMATION_PROFILE_NAMES, "alias": { "full-auto": "dev-auto" } })),
        ));
    }

    let install_hint = |profile: Option<&str>| if target.config_format == "codex-toml" {
        format!(
            "Update {} with [mcp_servers.windows-control-mcp], then restart Codex or start a new Codex session.",
            config_path.display()
        )
    } else {
        let Ok(dev_executable) = std::env::current_exe() else {
            return "Locate windows-control-dev and run install-client with the reported root, config and entrypoint paths; preserve the existing environment unless a profile change was requested.".to_owned();
        };
        let mut command = format!(
            "& {} install-client --apply --root {} --config-path {}",
            powershell_literal(&dev_executable.to_string_lossy()),
            powershell_literal(&base_root.to_string_lossy()),
            powershell_literal(&config_path.to_string_lossy()),
        );
        if let Some(profile) = profile {
            command.push_str(&format!(" --profile {}", powershell_literal(profile)));
        }
        if entrypoint.is_some() {
            command.push_str(&format!(
                " --entrypoint-path {}",
                powershell_literal(&entry_paths.entrypoint_path.to_string_lossy()),
            ));
        }
        command
    };

    issues.extend(config_issue);

    if config_exists && config_error.is_none() && parsed_entry.is_none() {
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
    }

    let mut has_windows_control_mcp = false;
    let mut entry_enabled = Some(true);
    let mut automation_profile: Option<String> = None;
    let mut observed_entry: Option<Value> = None;
    let mut environment_requires_review = false;
    let mut trusted_profile_conflict = false;

    if let Some(entry) = parsed_entry.as_ref() {
        if target.config_format == "codex-toml" {
            entry_enabled = entry.get("enabled").map_or(Some(true), Value::as_bool);
            let issue = match entry_enabled {
                Some(false) => Some(("entry_disabled", "Codex has disabled this MCP server. Set enabled = true or remove enabled, then restart Codex or start a new Codex session.")),
                None => Some(("entry_invalid", "Codex MCP server enabled must be a boolean. Set enabled = true or false, or remove it to use the default true.")),
                Some(true) => None,
            };
            if let Some((code, message)) = issue {
                issues.push(Issue::new(code, message, Some(json!({
                    "path": "mcp_servers.windows-control-mcp.enabled",
                    "actual": entry.get("enabled"),
                }))));
            }
        }
        let command = entry
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let entry_args = match entry.get("args") {
            None => Some(Vec::new()),
            Some(value) => Vec::<String>::deserialize(value).ok(),
        };
        let profile_env = client_profile_env(entry, &mut issues);
        environment_requires_review = entry.get("env").is_some_and(|value|
            value.as_object().is_none_or(|env| env.values().any(|value| !value.is_string())))
            || (options.expected_profile.is_none() && profile_env.get(PROFILE_KEY)
                .is_some_and(|value| parse_automation_profile(value).is_none()));
        trusted_profile_conflict = options.expected_profile.is_some()
            && expected_profile.is_some_and(|profile| profile != "dev-auto")
            && profile_env.get(TRUSTED_KEY).is_some_and(|value| value == "1");
        let effective_profile = resolve_automation_profile(&profile_env);
        automation_profile = Some(effective_profile.to_owned());

        let command_matches = normalize_path_text(command) == normalize_path_text(&spec.command)
            || (!entry_paths.binary_mode
                && (command.eq_ignore_ascii_case("cargo")
                    || command.eq_ignore_ascii_case("cargo.exe")));
        let args_matched = entry_args
            .as_deref()
            .is_some_and(|args| args_match(args, &spec.args));
        has_windows_control_mcp = command_matches && args_matched;

        let mut observed = json!({
            "command": command,
            "args": entry_args,
            "automationProfile": effective_profile,
            "trustedFullAuto": is_trusted_full_auto(&profile_env),
        });
        if target.config_format == "codex-toml" {
            observed["enabled"] = entry.get("enabled").cloned().unwrap_or(json!(true));
        }
        observed_entry = Some(observed);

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
            && parse_automation_profile(raw).is_none()
        {
            issues.push(Issue::new(
                "profile_invalid",
                "Client automation profile is invalid.",
                Some(json!({ "actual": raw })),
            ));
        }
        if let Some(expected) = expected_profile
            && options.expected_profile.is_some()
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
            "command_mismatch" | "server_path_mismatch" | "profile_invalid" | "profile_mismatch" | "entry_invalid"
        )
    });

    let config_status = if let Some(error) = config_error {
        error
    } else if !config_exists {
        "missing-config"
    } else if parsed_entry.is_none() {
        "missing-entry"
    } else if has_invalid_entry {
        "entry-invalid"
    } else if entry_enabled == Some(false) {
        "entry-disabled"
    } else if missing_manifest || !server_entry.exists {
        "server-missing"
    } else if issues.iter().any(|i| i.code == "server_entry_invalid") {
        "server-entry-invalid"
    } else if issues.iter().any(|i| i.code == "cargo_command_unresolved") {
        "runtime-unavailable"
    } else {
        "configured"
    };

    let repair = match config_status {
        "missing-config" => Some(("install-client-config", "config_missing")),
        "missing-entry" => Some(("install-client-config", "entry_missing")),
        "entry-invalid" => Some(("reinstall-client-config", "entry-invalid")),
        _ => None,
    };
    if path_error.is_some() {
        next_actions.push(NextAction {
            action: "resolve-client-config-path".to_owned(),
            command: "Set CODEX_HOME to an existing directory, remove it to use the default home, or specify --config-path explicitly.".to_owned(),
            reason: "config_path_invalid".to_owned(),
        });
    } else if entry_enabled != Some(true) {
        next_actions.push(NextAction {
            action: if entry_enabled == Some(false) { "enable-client-config" } else { "fix-client-enabled" }.to_owned(),
            command: format!(
                "Edit {}: set enabled = true or remove enabled in [mcp_servers.windows-control-mcp], then restart Codex or start a new Codex session.",
                config_path.display()
            ),
            reason: if entry_enabled == Some(false) { "entry_disabled" } else { "entry_invalid" }.to_owned(),
        });
    } else if repair.is_some() && (environment_requires_review || trusted_profile_conflict) {
        next_actions.push(NextAction {
            action: "review-client-environment".to_owned(),
            command: if trusted_profile_conflict {
                "Review WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO in the selected client entry. It overrides the requested profile; install-client preserves this override and cannot resolve the mismatch by changing --profile alone."
            } else {
                "Correct the invalid environment shape, value types or automation profile in the selected client entry. install-client preserves existing fields and does not discard invalid environment data."
            }.to_owned(),
            reason: if trusted_profile_conflict { "trusted_profile_override" } else { "invalid_environment" }.to_owned(),
        });
    } else if !missing_manifest && let (Some(profile), Some((action, reason))) = (expected_profile, repair) {
        next_actions.push(NextAction {
            action: action.to_owned(),
            command: install_hint((options.expected_profile.is_some() || parsed_entry.is_none()).then_some(profile)),
            reason: reason.to_owned(),
        });
    }

    if config_status == "runtime-unavailable" {
        next_actions.push(NextAction {
            action: "resolve-cargo-runtime".to_owned(),
            command: "Get-Command cargo -ErrorAction Stop".to_owned(),
            reason: "cargo_command_unresolved".to_owned(),
        });
    }

    let expected_entry = json!({
        "runtime": spec.runtime,
        "command": spec.command,
        "args": spec.args,
        "env": expected_profile.map_or_else(|| json!({}), |profile| json!({ (PROFILE_KEY): profile }))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_home_check_uses_resolved_config_and_explicit_paths_bypass_default_resolution() -> Result<(), String> {
        let root = std::env::temp_dir().join(format!("wcm-dev-codex-home-{}", wcm_core::trace_id()));
        fs::create_dir(&root).map_err(|e| e.to_string())?;
        let binary = root.join("server.exe");
        fs::write(&binary, b"fixture").map_err(|e| e.to_string())?;
        let config = root.join("config.toml");
        let original = format!("[mcp_servers.windows-control-mcp]\ncommand = {}\n",
            serde_json::to_string(&binary.to_string_lossy()).map_err(|e| e.to_string())?);
        fs::write(&config, &original).map_err(|e| e.to_string())?;
        let command = |paths: &EntryPaths| CommandSpec {
            runtime: "native-rust".to_owned(), command: paths.entrypoint_path.to_string_lossy().into_owned(),
            args: Vec::new(), command_resolved_from_path: true,
        };
        let options = ClientConfigOptions {
            root: Some(root.clone()), client: ConfigClient::Codex,
            entrypoint_path: Some(binary), strict: true, ..Default::default()
        };
        let checked = check_client_config_with_resolvers(options.clone(), command, || Ok(config.clone()));
        assert!(checked.ok, "{checked:?}");
        assert_eq!(checked.config_status, "configured");
        assert_eq!(checked.config_path, config.to_string_lossy());
        assert_eq!(checked.client_target.client, "codex");
        assert!(checked.client_target.default_config_path);
        for client in [ConfigClient::Codex, ConfigClient::Auto] {
            let explicit = check_client_config_with_resolvers(ClientConfigOptions {
                client, config_path: Some(config.clone()), ..options.clone()
            }, command, || panic!("explicit config must not resolve CODEX_HOME"));
            assert!(explicit.ok, "{explicit:?}");
            assert_eq!(explicit.client_target.config_format, "codex-toml");
        }
        assert_eq!(fs::read_to_string(config).map_err(|e| e.to_string())?, original);
        fs::remove_dir_all(root).map_err(|e| e.to_string())
    }

    #[test]
    fn codex_home_check_reports_path_errors_without_config_fallback_or_install_hint() -> Result<(), String> {
        let root = std::env::temp_dir().join(format!("wcm-dev-codex-home-error-{}", wcm_core::trace_id()));
        fs::create_dir(&root).map_err(|e| e.to_string())?;
        let binary = root.join("server.exe");
        fs::write(&binary, b"fixture").map_err(|e| e.to_string())?;
        let checked = check_client_config_with_resolvers(ClientConfigOptions {
            root: Some(root.clone()), client: ConfigClient::Codex,
            entrypoint_path: Some(binary), strict: true, ..Default::default()
        }, |paths| CommandSpec {
            runtime: "native-rust".to_owned(), command: paths.entrypoint_path.to_string_lossy().into_owned(),
            args: Vec::new(), command_resolved_from_path: true,
        }, || Err("CODEX_HOME must point to an existing directory".to_owned()));
        assert!(!checked.ok);
        assert_eq!(checked.config_status, "path-error");
        assert!(checked.config_path.is_empty());
        assert_eq!(checked.client_target.client, "codex");
        assert!(!checked.client_target.default_config_path);
        assert!(!checked.config_exists);
        assert!(!checked.has_windows_control_mcp);
        assert!(checked.observed_entry.is_none());
        assert_eq!(checked.issues.len(), 1, "{checked:?}");
        assert_eq!(checked.issues[0].code, "config_path_invalid");
        assert_eq!(checked.next_actions.len(), 1);
        assert_eq!(checked.next_actions[0].action, "resolve-client-config-path");
        assert_eq!(fs::read_dir(&root).map_err(|e| e.to_string())?.count(), 1);
        fs::remove_dir_all(root).map_err(|e| e.to_string())
    }

    #[test]
    fn repair_hints_preserve_profiles_and_require_review_for_invalid_environment_or_override() -> Result<(), String> {
        let root = std::env::temp_dir().join(format!("wcm-dev-repair-hint-{}", wcm_core::trace_id()));
        fs::create_dir(&root).map_err(|e| e.to_string())?;
        let binary = root.join("server.exe");
        fs::write(&binary, b"fixture").map_err(|e| e.to_string())?;
        let config = root.join("client.json");
        for (environment, requested, expected_action, expected_profile) in [
            (json!({PROFILE_KEY:"desktop-auto","CUSTOM":"synthetic-private"}), None, "reinstall-client-config", None),
            (json!({PROFILE_KEY:"desktop-auto"}), Some("manual"), "reinstall-client-config", Some("manual")),
            (json!({PROFILE_KEY:"invalid"}), Some("input-auto"), "reinstall-client-config", Some("input-auto")),
            (json!({PROFILE_KEY:"invalid"}), None, "review-client-environment", None),
            (json!({PROFILE_KEY:"manual",TRUSTED_KEY:"1"}), Some("manual"), "review-client-environment", None),
            (json!({PROFILE_KEY:"manual",TRUSTED_KEY:"1"}), Some("dev-auto"), "reinstall-client-config", Some("dev-auto")),
            (json!({PROFILE_KEY:"manual",TRUSTED_KEY:"1"}), None, "reinstall-client-config", None),
            (json!({"CUSTOM":42}), Some("manual"), "review-client-environment", None),
            (Value::Null, None, "review-client-environment", None),
        ] {
            let original = json!({"mcpServers":{SERVER_NAME:{"command":"old.exe","env":environment}}}).to_string();
            fs::write(&config, &original).map_err(|e| e.to_string())?;
            let checked = check_client_config(ClientConfigOptions {
                root: Some(root.clone()), config_path: Some(config.clone()),
                entrypoint_path: Some(binary.clone()), expected_profile: requested.map(str::to_owned),
                ..Default::default()
            });
            assert_eq!(checked.next_actions.len(), 1, "{checked:?}");
            let action = &checked.next_actions[0];
            assert_eq!(action.action, expected_action);
            match expected_profile {
                Some(profile) => assert!(action.command.contains(&format!("--profile '{profile}'"))),
                None => assert!(!action.command.contains("--profile '")),
            }
            if expected_action == "review-client-environment" {
                assert!(!action.command.starts_with("& "));
            }
            assert!(!serde_json::to_string(&checked).map_err(|e| e.to_string())?.contains("synthetic-private"));
            assert_eq!(fs::read_to_string(&config).map_err(|e| e.to_string())?, original);
        }
        fs::remove_dir_all(root).map_err(|e| e.to_string())
    }

    #[test]
    fn client_config_validates_all_env_value_types_in_json_and_toml_without_exposing_values() -> Result<(), String> {
        let root = std::env::temp_dir().join(format!("wcm-dev-env-types-{}", wcm_core::trace_id()));
        fs::create_dir(&root).map_err(|e| e.to_string())?;
        let binary = root.join("server.exe");
        fs::write(&binary, b"fixture").map_err(|e| e.to_string())?;
        let private_value = "synthetic-private-custom-env-value";
        let cases = [
            (Value::Null, None, Some("null")),
            (json!(true), Some("true"), Some("boolean")),
            (json!(42), Some("42"), Some("number")),
            (json!(42.5), Some("42.5"), Some("number")),
            (json!([private_value]), Some("['synthetic-private-custom-env-value']"), Some("array")),
            (json!({"nested":private_value}), Some("{ nested = 'synthetic-private-custom-env-value' }"), Some("object")),
            (json!(private_value), Some("'synthetic-private-custom-env-value'"), None),
            (json!(""), Some("''"), None),
            (json!("  "), Some("'  '"), None),
            (json!("true"), Some("'true'"), None),
            (json!("42"), Some("'42'"), None),
        ];
        for (value, toml_value, invalid_type) in cases {
            let json = json!({"mcpServers":{SERVER_NAME:{
                "command":binary, "args":[], "env":{
                    PROFILE_KEY:"INPUT-AUTO", TRUSTED_KEY:"0", "EXTRA":value
                }
            }}}).to_string();
            let mut configs = vec![("client.json", json)];
            if let Some(value) = toml_value {
                let header = format!(
                    "[mcp_servers.windows-control-mcp]\ncommand = {}\nargs = []\n", json!(binary),
                );
                configs.push(("inline.toml", format!(
                    "{header}env = {{ {PROFILE_KEY} = 'INPUT-AUTO', {TRUSTED_KEY} = '0', EXTRA = {value} }}\n",
                )));
                configs.push(("table.toml", format!(
                    "{header}[mcp_servers.windows-control-mcp.env]\n{PROFILE_KEY} = 'INPUT-AUTO'\n{TRUSTED_KEY} = '0'\nEXTRA = {value}\n",
                )));
            }
            for (name, text) in configs {
                let config = root.join(name);
                fs::write(&config, &text).map_err(|e| e.to_string())?;
                let checked = check_client_config(ClientConfigOptions {
                    root: Some(root.clone()), config_path: Some(config.clone()),
                    entrypoint_path: Some(binary.clone()), expected_profile: Some("input-auto".into()),
                    strict: true, ..Default::default()
                });
                assert!(checked.has_windows_control_mcp && checked.strict, "{name}: {checked:?}");
                assert_eq!(checked.automation_profile.as_deref(), Some("input-auto"));
                if let Some(kind) = invalid_type {
                    assert!(!checked.ok, "{name} accepted {kind}");
                    assert_eq!(checked.config_status, "entry-invalid");
                    assert_eq!(checked.issue_count, 1, "{name}: {:?}", checked.issues);
                    let issue = &checked.issues[0];
                    assert_eq!(issue.code, "entry_invalid");
                    assert_eq!(issue.details, Some(json!({"key":"EXTRA","type":kind})));
                } else {
                    assert!(checked.ok, "{name}: {:?}", checked.issues);
                    assert_eq!(checked.config_status, "configured");
                    assert!(checked.issues.is_empty() && checked.next_actions.is_empty());
                }
                assert!(!serde_json::to_string(&checked).map_err(|e| e.to_string())?.contains(private_value));
                assert_eq!(fs::read_to_string(&config).map_err(|e| e.to_string())?, text);
            }
        }
        fs::remove_dir_all(root).map_err(|e| e.to_string())
    }

    #[test]
    fn client_profile_env_reports_every_invalid_member_and_keeps_profile_type_diagnostics() {
        let entry = json!({"env":{
            "CUSTOM_A":42, "CUSTOM_Z":false, "VALID_CUSTOM":"synthetic-private-custom-env-value",
            PROFILE_KEY:[], TRUSTED_KEY:{}
        }});
        let mut issues = Vec::new();
        let settings = client_profile_env(entry.as_object().unwrap(), &mut issues);
        assert!(settings.is_empty());
        assert_eq!(issues.len(), 4);
        for (key, kind, code) in [
            ("CUSTOM_A", "number", "entry_invalid"), ("CUSTOM_Z", "boolean", "entry_invalid"),
            (PROFILE_KEY, "array", "profile_invalid"), (TRUSTED_KEY, "object", "profile_invalid"),
        ] {
            let issue = issues.iter().find(|issue| issue.details.as_ref().unwrap()["key"] == key).unwrap();
            assert_eq!(issue.code, code);
            assert_eq!(issue.details, Some(json!({"key":key,"type":kind})));
        }
        assert!(!serde_json::to_string(&issues).unwrap().contains("synthetic-private-custom-env-value"));
    }

    #[test]
    fn client_config_reports_unavailable_cargo_without_changing_path_or_launching_programs() -> Result<(), String> {
        let root = std::env::temp_dir().join(format!("wcm-dev-cargo-status-{}", wcm_core::trace_id()));
        let rust = root.join("native/rust");
        let source = rust.join("crates/wcm-mcp/src");
        fs::create_dir_all(&source).map_err(|e| e.to_string())?;
        fs::write(rust.join("Cargo.toml"), "[workspace]\n").map_err(|e| e.to_string())?;
        fs::write(source.join("main.rs"), "fn main() { serve(); }").map_err(|e| e.to_string())?;
        let binary = root.join("server.exe");
        fs::write(&binary, b"fixture").map_err(|e| e.to_string())?;
        let config = root.join("client.json");
        let cargo_args = |paths: &EntryPaths| vec![
            "run".to_owned(), "--quiet".to_owned(), "--manifest-path".to_owned(),
            paths.manifest_path.to_string_lossy().into_owned(), "--bin".to_owned(), MCP_BIN_NAME.to_owned(),
        ];
        for (available, binary_mode, command_valid, expected_status) in [
            (false, false, true, "runtime-unavailable"),
            (true, false, true, "configured"),
            (false, true, true, "configured"),
            (false, false, false, "entry-invalid"),
        ] {
            let paths = resolve_paths(Some(&root), binary_mode.then_some(binary.as_path()))?;
            let args = if binary_mode { Vec::new() } else { cargo_args(&paths) };
            let command = if !command_valid { "other".to_owned() } else if binary_mode {
                binary.to_string_lossy().into_owned()
            } else { "cargo".to_owned() };
            fs::write(&config, json!({"mcpServers":{SERVER_NAME:{"command":command, "args":args}}}).to_string())
                .map_err(|e| e.to_string())?;
            let result = check_client_config_with_command(ClientConfigOptions {
                root: Some(root.clone()), config_path: Some(config.clone()),
                entrypoint_path: binary_mode.then_some(binary.clone()), strict: true, ..Default::default()
            }, |paths| CommandSpec {
                runtime: "native-rust".to_owned(),
                command: if paths.binary_mode { paths.entrypoint_path.to_string_lossy().into_owned() } else { "cargo".to_owned() },
                args: if paths.binary_mode { Vec::new() } else { cargo_args(paths) },
                command_resolved_from_path: available || paths.binary_mode,
            });
            assert_eq!(result.config_status, expected_status, "{:?}", result.issues);
            assert_eq!(result.ok, expected_status == "configured");
            assert_eq!(result.has_windows_control_mcp, command_valid);
            if expected_status == "runtime-unavailable" {
                assert_eq!(result.next_actions.len(), 1);
                assert_eq!(result.next_actions[0].action, "resolve-cargo-runtime");
                assert_eq!(result.next_actions[0].reason, "cargo_command_unresolved");
                assert_eq!(result.next_actions[0].command, "Get-Command cargo -ErrorAction Stop");
            } else {
                assert!(!result.next_actions.iter().any(|action| action.action == "resolve-cargo-runtime"));
            }
        }
        fs::remove_dir_all(root).map_err(|e| e.to_string())
    }
}

