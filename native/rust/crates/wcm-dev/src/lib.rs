#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod checks;
pub mod client_entry;
pub mod install;

pub fn workspace_version() -> &'static str {
    wcm_core::SERVER_VERSION
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    use serde_json::{Value, json};

    use crate::checks::{
        ClientConfigCheckResult, ClientConfigOptions, ConfigClient, check_client_config, check_workspace,
    };
    use crate::install::{
        InstallOptions, UninstallOptions, install_client, rollback_client, uninstall_client,
    };

    fn make_temp_dir(label: &str) -> Result<PathBuf, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "wcm-dev-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok(dir)
    }

    fn seed_rust_repo(root: &Path) -> Result<(), String> {
        let rust_dir = root.join("native").join("rust");
        let mcp_src = rust_dir.join("crates").join("wcm-mcp").join("src");
        fs::create_dir_all(&mcp_src).map_err(|e| e.to_string())?;
        fs::write(
            rust_dir.join("Cargo.toml"),
            "[workspace]\nmembers = [\n\"crates/wcm-core\",\n\"crates/wcm-mcp\",\n\"crates/wcm-agent\",\n\"crates/wcm-dev\",\n\"crates/wcm-smoke\",\n]\n",
        )
        .map_err(|e| e.to_string())?;
        fs::write(
            mcp_src.join("main.rs"),
            "fn main() { let _ = server.serve(); }\n",
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    #[test]
    fn install_preserves_non_object_server_lists() -> Result<(), String> {
        let temp = make_temp_dir("install-invalid-servers")?;
        seed_rust_repo(&temp)?;
        let config_path = temp.join("claude_desktop_config.json");
        let backup_dir = temp.join("backups");
        let options = InstallOptions {
            root: Some(temp.clone()),
            apply: true,
            config_path: Some(config_path.clone()),
            backup_dir: Some(backup_dir.clone()),
            ..Default::default()
        };
        let created = install_client(options.clone())?;
        assert!(created.changed);
        assert!(created.backup_path.is_none());
        assert_eq!(created.profile, "manual");
        let config = crate::install::read_json_object(&config_path)?;
        assert!(config["mcpServers"]["windows-control-mcp"].is_object());
        assert_eq!(
            config["mcpServers"]["windows-control-mcp"]["env"]["WINDOWS_CONTROL_MCP_PROFILE"],
            "manual"
        );

        for servers in [json!([{"command": "other"}]), json!("other"), json!(null)] {
            let original = json!({"mcpServers": servers, "other": true}).to_string();
            fs::write(&config_path, &original).map_err(|e| e.to_string())?;
            let error = install_client(options.clone()).unwrap_err();
            assert!(error.contains("mcpServers"), "{error}");
            let unchanged = fs::read_to_string(&config_path).map_err(|e| e.to_string())?;
            assert_eq!(unchanged, original);
            assert!(!backup_dir.exists());
        }

        fs::write(&config_path, r#"{"other":true}"#).map_err(|e| e.to_string())?;
        let installed = install_client(options)?;
        assert!(installed.backup_path.is_some());
        let config = crate::install::read_json_object(&config_path)?;
        assert_eq!(config["other"], true);
        assert!(config["mcpServers"]["windows-control-mcp"].is_object());
        fs::remove_dir_all(&temp).map_err(|e| e.to_string())
    }

    #[test]
    fn client_config_distinguishes_missing_paths_from_directories() -> Result<(), String> {
        let temp = make_temp_dir("config-path")?;
        seed_rust_repo(&temp)?;
        let config = temp.join("config.json");
        let backup = temp.join("backups");
        let uninstall = |apply| uninstall_client(UninstallOptions {
            root: Some(temp.clone()),
            apply,
            config_path: Some(config.clone()),
            backup_dir: Some(backup.clone()),
        });
        let check = |path: &Path| check_client_config(ClientConfigOptions {
            root: Some(temp.clone()),
            config_path: Some(path.to_owned()),
            ..Default::default()
        });

        let missing = check(&config);
        assert_eq!(missing.config_status, "missing-config");
        assert_eq!(missing.next_actions[0].reason, "config_missing");
        let result = uninstall(true)?;
        assert!(result.ok && !result.changed && !result.would_remove);

        let toml = temp.join("config.toml");
        for path in [&config, &toml] {
            fs::create_dir(path).map_err(|e| e.to_string())?;
        }
        let checks = [check(&config), check(&toml)];
        let removals = [uninstall(false), uninstall(true)];
        assert!(config.is_dir() && toml.is_dir() && !backup.exists());
        fs::remove_dir_all(&temp).map_err(|e| e.to_string())?;
        for checked in checks {
            assert!(!checked.ok && !checked.config_exists);
            assert_eq!(checked.config_status, "read-error");
            assert!(checked.issues.iter().any(|i| i.code == "config_read_failed"));
            assert!(checked.next_actions.is_empty());
        }
        for removed in removals {
            assert!(removed.unwrap_err().contains("regular file"));
        }
        Ok(())
    }

    #[test]
    fn client_config_invalid_contents_do_not_suggest_install() -> Result<(), String> {
        let temp = make_temp_dir("config-invalid-servers")?;
        seed_rust_repo(&temp)?;
        let config = temp.join("config.json");
        let options = ClientConfigOptions {
            root: Some(temp.clone()),
            config_path: Some(config.clone()),
            ..Default::default()
        };
        for (bytes, status) in [
            (&[0xff][..], "read-error"),
            (br#"{"mcpServers":{"windows-control-mcp":false}}"#, "parse-error"),
        ] {
            fs::write(&config, bytes).map_err(|e| e.to_string())?;
            let checked = check_client_config(options.clone());
            assert!(checked.config_exists && !checked.ok);
            assert_eq!(checked.config_status, status);
            assert!(checked.next_actions.is_empty());
        }
        let original = br#"{"mcpServers":null}"#;
        fs::write(&config, original).map_err(|e| e.to_string())?;
        let checked = check_client_config(options);
        assert_eq!(checked.config_status, "parse-error");
        assert!(checked.next_actions.is_empty());
        let backup = temp.join("backups");
        let removed = uninstall_client(UninstallOptions {
            root: Some(temp.clone()),
            apply: true,
            config_path: Some(config.clone()),
            backup_dir: Some(backup.clone()),
        });
        assert!(!backup.exists());
        assert_eq!(fs::read(config).map_err(|e| e.to_string())?, original);
        fs::remove_dir_all(&temp).map_err(|e| e.to_string())?;
        assert!(removed.unwrap_err().contains("mcpServers"));
        Ok(())
    }

    #[test]
    fn client_config_rejects_duplicate_fields_before_modifying_files() -> Result<(), String> {
        let temp = make_temp_dir("config-ambiguous")?;
        seed_rust_repo(&temp)?;
        let config = temp.join("client.json");
        let backups = temp.join("backups");
        let original = br#"{"other":[{"mode":1,"m\u006fde":2}],"mcpServers":{"windows-control-mcp":{}}}"#;
        let reset = || fs::write(&config, original).map_err(|e| e.to_string());
        reset()?;
        let checked = check_client_config(ClientConfigOptions {
            root: Some(temp.clone()),
            config_path: Some(config.clone()),
            ..Default::default()
        });
        let install = install_client(InstallOptions {
            root: Some(temp.clone()),
            config_path: Some(config.clone()),
            backup_dir: Some(backups.clone()),
            apply: true,
            ..Default::default()
        });
        let installed = fs::read(&config).map_err(|e| e.to_string())?;
        reset()?;
        let uninstall = uninstall_client(UninstallOptions {
            root: Some(temp.clone()),
            config_path: Some(config.clone()),
            backup_dir: Some(backups.clone()),
            apply: true,
        });
        let uninstalled = fs::read(&config).map_err(|e| e.to_string())?;
        let created_backup = backups.exists();
        fs::remove_dir_all(&temp).map_err(|e| e.to_string())?;

        assert_eq!(installed, original);
        assert_eq!(uninstalled, original);
        assert!(install.unwrap_err().starts_with("duplicate JSON field"));
        assert!(uninstall.unwrap_err().starts_with("duplicate JSON field"));
        assert!(!created_backup);
        assert_eq!(checked.config_status, "parse-error");
        assert!(checked.next_actions.is_empty());
        Ok(())
    }

    #[test]
    fn client_edits_preserve_unrelated_numeric_literals() -> Result<(), String> {
        let temp = make_temp_dir("config-numbers")?;
        seed_rust_repo(&temp)?;
        let config = temp.join("client.json");
        let backups = temp.join("backups");
        let original = concat!(
            "\u{feff}",
            r#"{"id":18446744073709551617,"mcp\u0053ervers":{"other":{"args":[-18446744073709551619,0.123456789012345678901,1.00e-12]},"windows-control-mcp":{"command":"old"}}}"#,
        );
        let reset = || fs::write(&config, original).map_err(|e| e.to_string());
        reset()?;
        let install = install_client(InstallOptions {
            root: Some(temp.clone()),
            config_path: Some(config.clone()),
            backup_dir: Some(backups.clone()),
            apply: true,
            ..Default::default()
        })?;
        let installed = fs::read_to_string(&config).map_err(|e| e.to_string())?;
        reset()?;
        let uninstall = uninstall_client(UninstallOptions {
            root: Some(temp.clone()),
            config_path: Some(config.clone()),
            backup_dir: Some(backups),
            apply: true,
        })?;
        let removed = fs::read_to_string(&config).map_err(|e| e.to_string())?;
        fs::remove_dir_all(&temp).map_err(|e| e.to_string())?;

        assert!(uninstall.changed);
        for (action, output) in [("install", &installed), ("uninstall", &removed)] {
            let parsed: Value = serde_json::from_str(output).map_err(|e| e.to_string())?;
            assert!(parsed["mcpServers"]["other"]["args"].is_array());
            for literal in ["18446744073709551617", "-18446744073709551619", "0.123456789012345678901", "1.00e-12"] {
                assert!(output.contains(literal), "{action} changed {literal}: {output}");
            }
            let servers = &parsed["mcpServers"];
            if action == "install" {
                assert_eq!(servers["windows-control-mcp"]["command"], install.command);
            } else {
                assert!(servers.get("windows-control-mcp").is_none());
            }
        }
        Ok(())
    }

    #[test]
    fn rollback_rejects_ambiguous_or_malformed_server_lists() -> Result<(), String> {
        let temp = make_temp_dir("rollback-invalid")?;
        let config = temp.join("client.json");
        let backup = temp.join("backup.json");
        let original = br#"{"preserve":true}"#;
        fs::write(&config, original).map_err(|e| e.to_string())?;
        for (invalid, reason) in [
            (r#"{"mcpServers":{"other":{}},"mcpServers":{}}"#, "duplicate JSON field"),
            (r#"{"mcpServers":[]}"#, "mcpServers must be a JSON object"),
            (r#"{"mcpServers":null}"#, "mcpServers must be a JSON object"),
        ] {
            fs::write(&backup, invalid).map_err(|e| e.to_string())?;
            let err = rollback_client(&backup, &config).unwrap_err();
            assert!(err.contains(reason), "{err}");
            assert_eq!(fs::read(&config).map_err(|e| e.to_string())?, original);
        }
        fs::remove_dir_all(&temp).map_err(|e| e.to_string())
    }

    #[test]
    fn rollback_restores_the_validated_bytes_without_reserializing() -> Result<(), String> {
        let temp = make_temp_dir("rollback-exact")?;
        let config = temp.join("client.json");
        let backup = temp.join("backup.json");
        let original = "\u{feff}{\r\n  \"other\": 18446744073709551617\r\n}";
        fs::write(&backup, original).map_err(|e| e.to_string())?;
        rollback_client(&backup, &config)?;
        let restored = fs::read_to_string(&config).map_err(|e| e.to_string())?;
        fs::remove_dir_all(&temp).map_err(|e| e.to_string())?;
        assert_eq!(restored, original);
        Ok(())
    }

    #[test]
    fn reapplying_a_matching_client_entry_preserves_the_file_and_original_backup() -> Result<(), String> {
        let temp = make_temp_dir("install-retry")?;
        seed_rust_repo(&temp)?;
        let config = temp.join("client.json");
        let backup_dir = temp.join("backups");
        let mut options = InstallOptions {
            root: Some(temp.clone()),
            apply: true,
            config_path: Some(config.clone()),
            backup_dir: Some(backup_dir.clone()),
            ..InstallOptions::default()
        };
        let original = br#"{"mcpServers":{"other":{"command":"other"}}}"#;
        fs::write(&config, original).map_err(|e| e.to_string())?;
        let first = install_client(options.clone())?;
        let first_backup = first.backup_path.as_ref().ok_or("missing initial backup")?;
        // The client rewrote its JSON, but the installed entry still matches.
        let parsed: Value = serde_json::from_slice(&fs::read(&config).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let formatted = format!("\u{feff}{parsed:#}\r\n");
        fs::write(&config, &formatted).map_err(|e| e.to_string())?;
        let retry = install_client(options.clone())?;
        let after = fs::read_to_string(&config).map_err(|e| e.to_string())?;
        let backups = fs::read_dir(&backup_dir).map_err(|e| e.to_string())?.count();
        let preserved = fs::read(first_backup).map_err(|e| e.to_string())?;

        options.profile = Some("input-auto".to_owned());
        let update = install_client(options)?;
        let updated = fs::read_to_string(&config).map_err(|e| e.to_string())?;
        let previous = fs::read_to_string(update.backup_path.as_ref().ok_or("missing update backup")?)
            .map_err(|e| e.to_string())?;
        fs::remove_dir_all(&temp).map_err(|e| e.to_string())?;
        assert_eq!(backups, 1);
        assert_eq!(preserved, original);
        assert_eq!(after, formatted);
        assert!(first.changed && update.changed);
        assert!(retry.ok && !retry.dry_run && !retry.changed);
        assert!(retry.backup_path.is_none());
        assert!(retry.message.as_deref().unwrap_or_default().contains("already matches"));
        assert_eq!(previous, formatted);
        assert!(updated.contains("input-auto"));
        Ok(())
    }

    #[test]
    fn install_uninstall_rollback_roundtrip_and_rejects_toml() -> Result<(), String> {
        let temp = make_temp_dir("install-roundtrip")?;
        seed_rust_repo(&temp)?;

        let toml_path = temp.join("config.toml");
        let toml_err = install_client(InstallOptions {
            root: Some(temp.clone()),
            apply: true,
            profile: Some("desktop-auto".to_owned()),
            config_path: Some(toml_path.clone()),
            entrypoint_path: None,
            backup_dir: Some(temp.join("backups")),
        });
        assert!(toml_err.is_err());
        assert!(!toml_path.exists());

        let config_path = temp.join("claude_desktop_config.json");
        let backup_dir = temp.join("backups");
        let original = json!({
            "mcpServers": {
                "other-server": { "command": "other" }
            }
        });
        fs::write(
            &config_path,
            serde_json::to_string_pretty(&original).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;

        let dry = install_client(InstallOptions {
            root: Some(temp.clone()),
            apply: false,
            profile: Some("input-auto".to_owned()),
            config_path: Some(config_path.clone()),
            entrypoint_path: None,
            backup_dir: Some(backup_dir.clone()),
        })?;
        assert!(dry.ok && dry.dry_run && !dry.changed);
        assert!(dry.template.is_some());

        let applied = install_client(InstallOptions {
            root: Some(temp.clone()),
            apply: true,
            profile: Some("input-auto".to_owned()),
            config_path: Some(config_path.clone()),
            entrypoint_path: None,
            backup_dir: Some(backup_dir.clone()),
        })?;
        assert!(applied.ok && !applied.dry_run);
        let first_backup = applied
            .backup_path
            .clone()
            .ok_or_else(|| "expected backup path".to_owned())?;

        let checked = check_client_config(ClientConfigOptions {
            root: Some(temp.clone()),
            client: ConfigClient::Auto,
            config_path: Some(config_path.clone()),
            entrypoint_path: None,
            expected_profile: Some("input-auto".to_owned()),
            strict: true,
        });
        assert!(checked.ok, "unexpected issues: {:?}", checked.issues);
        assert_eq!(checked.config_status, "configured");

        let removed = uninstall_client(UninstallOptions {
            root: Some(temp.clone()),
            apply: true,
            config_path: Some(config_path.clone()),
            backup_dir: Some(backup_dir.clone()),
        })?;
        assert!(removed.ok && removed.changed);

        let after_uninstall = check_client_config(ClientConfigOptions {
            root: Some(temp.clone()),
            client: ConfigClient::Auto,
            config_path: Some(config_path.clone()),
            entrypoint_path: None,
            expected_profile: None,
            strict: false,
        });
        assert!(!after_uninstall.ok);
        assert_eq!(after_uninstall.config_status, "missing-entry");
        let install_hint = after_uninstall
            .next_actions
            .iter()
            .find(|action| action.action == "install-client-config")
            .ok_or_else(|| "expected install-client-config action".to_owned())?;
        assert!(
            install_hint.command.contains("--profile 'manual'"),
            "default install hint should use the manual profile: {}",
            install_hint.command
        );

        let restored = rollback_client(Path::new(&first_backup), &config_path)?;
        assert!(restored.ok);
        let restored_text = fs::read_to_string(&config_path).map_err(|e| e.to_string())?;
        assert!(restored_text.contains("other-server"));
        assert!(!restored_text.contains("windows-control-mcp"));

        let _ = fs::remove_dir_all(&temp);
        Ok(())
    }

    #[test]
    #[cfg(windows)]
    fn rollback_preserves_both_files_when_replacement_is_blocked() -> Result<(), String> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

        let temp = make_temp_dir("rollback-locked")?;
        let config = temp.join("client.json");
        let backup = temp.join("backup.json");
        let original = br#"{"current":true}"#;
        let saved = br#"{"backup":true}"#;
        fs::write(&config, original).map_err(|e| e.to_string())?;
        fs::write(&backup, saved).map_err(|e| e.to_string())?;

        // Allow reads and writes, but not replacement while a client holds the file.
        let handle = fs::OpenOptions::new()
            .read(true)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
            .open(&config)
            .map_err(|e| e.to_string())?;
        let result = rollback_client(&backup, &config);
        drop(handle);
        let after = fs::read(&config).map_err(|e| e.to_string())?;
        let backup_after = fs::read(&backup).map_err(|e| e.to_string())?;
        let count = fs::read_dir(&temp).map_err(|e| e.to_string())?.count();
        fs::remove_dir_all(&temp).map_err(|e| e.to_string())?;

        assert!(result.is_err());
        assert_eq!(after, original);
        assert_eq!(backup_after, saved);
        assert_eq!(count, 2);
        Ok(())
    }

    #[test]
    fn workspace_check_enforces_rust_only_boundary() -> Result<(), String> {
        let temp = make_temp_dir("workspace-boundary")?;
        seed_rust_repo(&temp)?;

        let clean = check_workspace(Some(&temp));
        assert!(clean.ok, "expected clean rust-only workspace, got: {:?}", clean.issues);
        assert_eq!(clean.architecture, "rust-only");
        assert_eq!(clean.catalog.actual_tool_count, 41);

        fs::create_dir_all(temp.join("native").join("go")).map_err(|e| e.to_string())?;
        let with_legacy = check_workspace(Some(&temp));
        assert!(!with_legacy.ok);
        assert!(with_legacy.legacy_paths_present.contains(&"native/go".to_owned()));

        let _ = fs::remove_dir_all(&temp);
        Ok(())
    }

    fn check_binary_entry(entry: Value) -> Result<ClientConfigCheckResult, String> {
        check_binary_profile(entry, None)
    }

    fn check_binary_profile(mut entry: Value, expected: Option<&str>) -> Result<ClientConfigCheckResult, String> {
        let temp = make_temp_dir("client-binary")?;
        let binary = temp.join("server.exe");
        fs::write(&binary, b"fixture").map_err(|e| e.to_string())?;
        let config = temp.join("client.json");
        entry["command"] = json!(binary);
        let body = json!({ "mcpServers": { "windows-control-mcp": entry } });
        fs::write(&config, body.to_string()).map_err(|e| e.to_string())?;
        let result = check_client_config(ClientConfigOptions {
            root: Some(temp.clone()),
            config_path: Some(config.clone()),
            entrypoint_path: Some(binary),
            expected_profile: expected.map(str::to_owned),
            strict: true,
            ..Default::default()
        });
        assert_eq!(fs::read_to_string(&config).map_err(|e| e.to_string())?, body.to_string());
        fs::remove_dir_all(&temp).map_err(|e| e.to_string())?;
        Ok(result)
    }

    #[test]
    fn client_config_recognizes_project_binaries_in_json_and_toml() -> Result<(), String> {
        let root = make_temp_dir("project binary")?;
        seed_rust_repo(&root)?;
        for profile in ["debug", "release"] {
            let dir = root.join("native/rust/target").join(profile);
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let exe = dir.join("windows-control-mcp-native.exe");
            fs::write(&exe, b"fixture").map_err(|e| e.to_string())?;
            let command = exe.to_string_lossy().replace('\\', "/");
            let json = json!({"mcpServers":{"windows-control-mcp":{
                "command":command, "args":[], "env":{"WINDOWS_CONTROL_MCP_PROFILE":"manual"}
            }}});
            let toml = format!(
                "[mcp_servers.windows-control-mcp]\ncommand = {}\nargs = ['--stdio']\n",
                json!(command),
            );
            for (name, text, project) in [
                ("client.json", json.to_string(), root.clone()),
                ("config.toml", toml, root.join(".")),
            ] {
                let path = root.join(name);
                fs::write(&path, &text).map_err(|e| e.to_string())?;
                let checked = check_client_config(ClientConfigOptions {
                    root: Some(project), config_path: Some(path.clone()),
                    expected_profile: Some("manual".to_owned()), strict: true, ..Default::default()
                });
                assert!(checked.ok && checked.has_windows_control_mcp, "{:?}", checked.issues);
                assert_eq!(checked.config_status, "configured");
                assert_eq!(Path::new(&checked.command), exe);
                assert!(checked.server_entry.valid && checked.args.is_empty());
                assert!(checked.next_actions.is_empty());
                assert_eq!(fs::read_to_string(&path).map_err(|e| e.to_string())?, text);
            }
        }
        fs::remove_dir_all(root).map_err(|e| e.to_string())
    }

    #[test]
    fn client_config_checks_the_project_binary_without_trusting_other_paths() -> Result<(), String> {
        let root = make_temp_dir("binary-source")?;
        seed_rust_repo(&root)?;
        let dir = root.join("native").join("rust").join("target").join("debug");
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let exe = dir.join("windows-control-mcp-native.exe");
        let custom = root.join("windows-control-mcp-native.exe");
        fs::write(&custom, b"fixture").map_err(|e| e.to_string())?;
        let path = root.join("client.json");
        let check = |command: &Path, args: Value, entrypoint_path| -> Result<ClientConfigCheckResult, String> {
            let json = json!({"mcpServers":{"windows-control-mcp":{"command":command, "args":args}}});
            fs::write(&path, json.to_string()).map_err(|e| e.to_string())?;
            Ok(check_client_config(ClientConfigOptions {
                root: Some(root.clone()), config_path: Some(path.clone()), entrypoint_path,
                ..Default::default()
            }))
        };
        let missing = check(&exe, json!([]), None)?;
        fs::write(&exe, b"").map_err(|e| e.to_string())?;
        let empty = check(&exe, json!([]), None)?;
        fs::write(&exe, b"fixture").map_err(|e| e.to_string())?;
        let bad_args = check(&exe, json!(["--version"]), None)?;
        let unrelated = check(&custom, json!([]), None)?;
        let conflict = check(&exe, json!([]), Some(custom.clone()))?;
        let explicit = check(&custom, json!([]), Some(custom.clone()))?;
        fs::remove_dir_all(&root).map_err(|e| e.to_string())?;

        assert_eq!(missing.config_status, "server-missing");
        assert_eq!(empty.config_status, "server-entry-invalid");
        for report in [missing, empty] {
            assert!(!report.ok && report.has_windows_control_mcp && report.next_actions.is_empty());
            assert_eq!(Path::new(&report.server_entry.path), exe);
        }
        assert_eq!(bad_args.issues[0].code, "server_path_mismatch");
        let hint = &bad_args.next_actions[0].command;
        assert!(hint.contains(&format!("--entrypoint-path '{}'", exe.display())), "{hint}");
        assert_eq!(Path::new(&conflict.command), custom);
        for report in [unrelated, conflict] {
            assert!(!report.ok && !report.has_windows_control_mcp);
            assert!(report.issues.iter().any(|issue| issue.code == "command_mismatch"));
        }
        assert!(explicit.ok);
        Ok(())
    }

    #[test]
    fn cargo_client_requires_the_launch_manifest_before_install_or_repair() -> Result<(), String> {
        let root = make_temp_dir("client-manifest")?;
        seed_rust_repo(&root)?;
        let manifest = root.join("native").join("rust").join("Cargo.toml");
        let config = root.join("client.json");
        let backup = root.join("backups");
        let install = InstallOptions {
            root: Some(root.clone()), config_path: Some(config.clone()), backup_dir: Some(backup.clone()),
            ..Default::default()
        };
        let check = ClientConfigOptions {
            root: Some(root.clone()), config_path: Some(config.clone()), strict: true,
            ..Default::default()
        };
        let template = install_client(install.clone())?.template.unwrap().to_string();
        fs::remove_file(&manifest).map_err(|e| e.to_string())?;
        let missing = check_client_config(check.clone());
        assert_eq!(missing.config_status, "missing-config");
        assert!(missing.next_actions.is_empty());
        fs::write(&config, &template).map_err(|e| e.to_string())?;
        for directory in [false, true] {
            if directory {
                fs::create_dir(&manifest).map_err(|e| e.to_string())?;
            }
            let report = check_client_config(check.clone());
            assert!(!report.ok && report.server_entry.valid && report.has_windows_control_mcp);
            assert_eq!(report.config_status, "server-missing");
            assert!(report.issues.iter().any(|issue| issue.code == "cargo_workspace_missing"));
            assert!(report.next_actions.is_empty());
            for apply in [false, true] {
                let err = install_client(InstallOptions { apply, ..install.clone() }).unwrap_err();
                assert!(err.contains(&manifest.display().to_string()), "{err}");
                assert_eq!(fs::read_to_string(&config).map_err(|e| e.to_string())?, template);
                assert!(!backup.exists());
            }
        }
        let binary = root.join("standalone.exe");
        fs::write(&binary, b"fixture").map_err(|e| e.to_string())?;
        let installed = install_client(InstallOptions {
            apply: true, entrypoint_path: Some(binary.clone()), ..install
        })?;
        assert!(installed.changed && installed.args.is_empty());
        assert!(check_client_config(ClientConfigOptions { entrypoint_path: Some(binary), ..check }).ok);
        fs::remove_dir_all(root).map_err(|e| e.to_string())
    }

    #[test]
    fn client_config_accepts_dot_root_for_cargo_and_relative_override() -> Result<(), String> {
        let root = make_temp_dir("dot-root")?;
        seed_rust_repo(&root)?;
        let config = root.join("client.json");
        let exe = root.join("server.exe");
        fs::write(&exe, b"fixture").map_err(|e| e.to_string())?;
        let cargo = json!({
            "command": "cargo",
            "args": ["run", "--quiet", "--manifest-path", root.join("native/rust/Cargo.toml"),
                "--bin", "windows-control-mcp-native"]
        });
        for (entry, override_path, valid) in [
            (cargo, None, true),
            (json!({"command": exe}), Some("./server.exe"), true),
            (json!({"command": "./server.exe"}), Some("server.exe"), false),
            (json!({"command": root.join("./server.exe/")}), Some("server.exe"), false),
        ] {
            let source = json!({"mcpServers":{"windows-control-mcp":entry}}).to_string();
            fs::write(&config, source).map_err(|e| e.to_string())?;
            let checked = check_client_config(ClientConfigOptions {
                root: Some(root.join(".")),
                config_path: Some(config.clone()),
                entrypoint_path: override_path.map(PathBuf::from),
                strict: true,
                ..Default::default()
            });
            assert_eq!(checked.ok, valid, "{:?}", checked.issues);
            assert_eq!(checked.has_windows_control_mcp, valid);
        }
        fs::remove_dir_all(root).map_err(|e| e.to_string())
    }

    #[test]
    fn client_config_checks_command_even_when_binary_is_missing() -> Result<(), String> {
        let temp = make_temp_dir("missing-binary")?;
        let config = temp.join("client.json");
        let binary = temp.join("missing.exe");
        let check = |entry: Value| -> Result<ClientConfigCheckResult, String> {
            let body = json!({"mcpServers": {"windows-control-mcp": entry}});
            fs::write(&config, body.to_string()).map_err(|e| e.to_string())?;
            Ok(check_client_config(ClientConfigOptions {
                root: Some(temp.clone()),
                config_path: Some(config.clone()),
                entrypoint_path: Some(binary.clone()),
                ..Default::default()
            }))
        };
        let matched = check(json!({"command": binary}))?;
        let missing = check(json!({}))?;
        let wrong = check(json!({"command": "other.exe"}))?;
        fs::remove_dir_all(&temp).map_err(|e| e.to_string())?;

        assert!(!matched.ok && matched.has_windows_control_mcp);
        assert_eq!(matched.config_status, "server-missing");
        assert!(matched.next_actions.is_empty());
        for checked in [missing, wrong] {
            assert!(!checked.ok && !checked.has_windows_control_mcp);
            assert_eq!(checked.config_status, "entry-invalid");
            assert!(checked.issues.iter().any(|i| i.code == "server_missing"));
            assert!(checked.issues.iter().any(|i| i.code == "command_mismatch"));
        }
        Ok(())
    }

    #[test]
    fn client_repair_preserves_custom_root_and_binary_arguments() -> Result<(), String> {
        let temp = make_temp_dir("binary-hint")?;
        let binary = "Team's $tool.exe";
        fs::write(temp.join(binary), b"fixture").map_err(|e| e.to_string())?;
        let config = temp.join("client settings.json");
        let options = ClientConfigOptions {
            root: Some(temp.clone()),
            config_path: Some(config.clone()),
            entrypoint_path: Some(binary.into()),
            expected_profile: Some("manual".to_owned()),
            ..Default::default()
        };
        let missing = check_client_config(options.clone());
        let body = json!({"mcpServers": {"windows-control-mcp": {"command": "other.exe"}}});
        fs::write(&config, body.to_string()).map_err(|e| e.to_string())?;
        let invalid = check_client_config(options);
        fs::remove_dir_all(&temp).map_err(|e| e.to_string())?;

        for checked in [missing, invalid] {
            let hint = &checked.next_actions[0].command;
            let dev = std::env::current_exe().map_err(|e| e.to_string())?;
            assert!(hint.starts_with(&format!("& '{}' install-client", dev.display().to_string().replace('\'', "''"))), "{hint}");
            assert!(!hint.contains("cargo run") && !hint.contains("--manifest-path"), "{hint}");
            assert!(hint.contains(&format!("--root '{}'", temp.display())), "{hint}");
            assert!(hint.contains(&format!("--config-path '{}'", config.display())), "{hint}");
            assert!(hint.contains("--profile 'manual'"), "{hint}");
            let quoted = temp.join("Team''s $tool.exe");
            assert!(hint.contains(&format!("--entrypoint-path '{}'", quoted.display())), "{hint}");
        }
        Ok(())
    }

    #[test]
    fn client_config_check_rejects_malformed_binary_args() -> Result<(), String> {
        assert!(check_binary_entry(json!({}))?.ok);
        assert!(check_binary_entry(json!({"args": []}))?.ok);
        for args in [json!(null), json!("--stdio"), json!([1]), json!([{}])] {
            let checked = check_binary_entry(json!({"args": args}))?;
            assert!(!checked.ok && !checked.has_windows_control_mcp);
            assert_eq!(checked.config_status, "entry-invalid");
            assert_eq!(checked.issues[0].code, "server_path_mismatch");
            assert!(checked.observed_entry.unwrap()["args"].is_null());
        }
        Ok(())
    }

    #[test]
    fn client_profile_diagnostics_match_runtime_settings() -> Result<(), String> {
        for (profile, flag, effective, trusted) in [
            ("manual", "0", "manual", false),
            ("desktop-auto", "0", "desktop-auto", true),
            ("INPUT-AUTO", "0", "input-auto", true),
            ("system-auto", "0", "system-auto", true),
            ("dev-auto", "0", "dev-auto", true),
            ("full-auto", "0", "dev-auto", true),
            ("manual", "1", "dev-auto", true),
        ] {
            let checked = check_binary_entry(json!({"env": {
                "WINDOWS_CONTROL_MCP_PROFILE": profile,
                "WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO": flag,
            }}))?;
            assert!(checked.ok, "{:?}", checked.issues);
            assert_eq!(checked.automation_profile.as_deref(), Some(effective));
            let observed = checked.observed_entry.unwrap();
            assert_eq!(observed["automationProfile"], effective);
            assert_eq!(observed["trustedFullAuto"], trusted, "{profile}");
        }
        Ok(())
    }

    #[test]
    fn client_expected_profile_matches_runtime_and_uses_installable_names() -> Result<(), String> {
        for (actual, expected, canonical) in [
            ("INPUT-AUTO", "Input-Auto", "input-auto"),
            ("dev-auto", "FULL-AUTO", "dev-auto"),
            ("full-auto", "DEV-AUTO", "dev-auto"),
        ] {
            let entry = json!({"env":{"WINDOWS_CONTROL_MCP_PROFILE":actual}});
            let matched = check_binary_profile(entry, Some(expected))?;
            assert!(matched.ok && matched.next_actions.is_empty(), "{:?}", matched.issues);
            assert_eq!(matched.expected_entry["env"]["WINDOWS_CONTROL_MCP_PROFILE"], canonical);

            let mismatch = check_binary_profile(json!({}), Some(expected))?;
            assert!(!mismatch.ok);
            assert_eq!(mismatch.config_status, "entry-invalid");
            assert_eq!(mismatch.issues[0].code, "profile_mismatch");
            assert_eq!(mismatch.issues[0].details.as_ref().unwrap()["expected"], canonical);
            assert!(mismatch.next_actions[0].command.contains(&format!("--profile '{canonical}'")));
        }
        let overridden = check_binary_profile(json!({"env":{
            "WINDOWS_CONTROL_MCP_PROFILE":"manual", "WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO":"1"
        }}), Some("MANUAL"))?;
        assert_eq!(overridden.issues[0].code, "profile_mismatch");
        assert_eq!(overridden.automation_profile.as_deref(), Some("dev-auto"));
        Ok(())
    }

    #[test]
    fn client_expected_profile_invalid_does_not_blame_or_reinstall_the_entry() -> Result<(), String> {
        for expected in ["unknown", " manual ", ""] {
            let checked = check_binary_profile(json!({}), Some(expected))?;
            assert!(!checked.ok && checked.has_windows_control_mcp);
            assert_eq!(checked.config_status, "configured");
            assert_eq!(checked.issue_count, 1);
            assert_eq!(checked.issues[0].code, "expected_profile_invalid");
            assert_eq!(checked.expected_entry["env"], json!({}));
            assert!(checked.next_actions.is_empty());
        }
        let invalid = check_binary_profile(json!({"args":[1]}), Some("unknown"))?;
        assert_eq!(invalid.config_status, "entry-invalid");
        assert!(invalid.next_actions.is_empty());
        Ok(())
    }

    #[test]
    fn client_profile_diagnostics_keep_invalid_input_separate_from_fallback() -> Result<(), String> {
        for profile in ["", "Unknown-Profile"] {
            let checked = check_binary_entry(json!({"env": {"WINDOWS_CONTROL_MCP_PROFILE": profile}}))?;
            assert_eq!(checked.config_status, "entry-invalid");
            assert_eq!(checked.issues[0].code, "profile_invalid");
            assert_eq!(checked.issues[0].details.as_ref().unwrap()["actual"], profile);
            assert_eq!(checked.automation_profile.as_deref(), Some("manual"));
            assert_eq!(checked.observed_entry.unwrap()["trustedFullAuto"], false);
        }
        for env in [
            json!([]),
            json!({"WINDOWS_CONTROL_MCP_PROFILE": 1}),
            json!({"WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO": true}),
        ] {
            let checked = check_binary_entry(json!({"env": env}))?;
            assert!(!checked.ok);
            assert_eq!(checked.issues[0].code, "profile_invalid");
        }
        Ok(())
    }

    #[test]
    fn client_config_reports_codex_enabled_state_without_rewriting_settings() -> Result<(), String> {
        let temp = make_temp_dir("codex-enabled")?;
        let binary = temp.join("server.exe");
        fs::write(&binary, b"fixture").map_err(|e| e.to_string())?;
        let config = temp.join("config.toml");
        for (setting, status, enabled, action) in [
            ("", "configured", json!(true), None),
            ("enabled = true\n", "configured", json!(true), None),
            ("enabled = false\n", "entry-disabled", json!(false), Some("enable-client-config")),
            ("enabled = 'false'\n", "entry-invalid", json!("false"), Some("fix-client-enabled")),
            ("enabled = 1\n", "entry-invalid", json!(1), Some("fix-client-enabled")),
            ("enabled = []\n", "entry-invalid", json!([]), Some("fix-client-enabled")),
        ] {
            let body = format!("[mcp_servers.windows-control-mcp]\ncommand = '{}'\n{setting}", binary.display());
            fs::write(&config, &body).map_err(|e| e.to_string())?;
            let checked = check_client_config(ClientConfigOptions {
                root: Some(temp.clone()), config_path: Some(config.clone()),
                entrypoint_path: Some(binary.clone()), strict: true, ..Default::default()
            });
            assert_eq!(checked.config_status, status, "{:?}", checked.issues);
            assert_eq!(checked.ok, status == "configured");
            assert!(checked.has_windows_control_mcp); // command and args still match
            assert_eq!(checked.observed_entry.unwrap()["enabled"], enabled);
            match action {
                Some(action) => {
                    assert_eq!(checked.next_actions.len(), 1);
                    assert_eq!(checked.next_actions[0].action, action);
                    assert!(checked.next_actions[0].command.contains("enabled = true"));
                    assert!(!checked.next_actions[0].command.contains("install-client"));
                }
                None => assert!(checked.next_actions.is_empty()),
            }
            assert_eq!(fs::read_to_string(&config).map_err(|e| e.to_string())?, body);
        }
        // Do not assign Codex's enabled semantics to other clients' JSON entries.
        let json_entry = check_binary_entry(json!({"enabled": false}))?;
        assert!(json_entry.ok);
        assert!(json_entry.observed_entry.unwrap().get("enabled").is_none());
        fs::remove_dir_all(temp).map_err(|e| e.to_string())
    }

    #[test]
    fn client_config_explicit_path_preserves_format_for_both_client_choices() -> Result<(), String> {
        let temp = make_temp_dir("client-path-format")?;
        let binary = temp.join("server.exe");
        fs::write(&binary, b"fixture").map_err(|e| e.to_string())?;
        let json = json!({"mcpServers":{"windows-control-mcp":{"command":binary, "args":[]}}}).to_string();
        let toml = format!("[mcp_servers.windows-control-mcp]\ncommand = '{}'\nargs = []\n", binary.display());
        for (filename, body, format) in [("client.json", json, "mcpServers-json"),
            ("config.toml", toml, "codex-toml")] {
            let config = temp.join(filename);
            fs::write(&config, &body).map_err(|e| e.to_string())?;
            for client in [ConfigClient::Auto, ConfigClient::Codex] {
                let checked = check_client_config(ClientConfigOptions {
                    root: Some(temp.clone()), client, config_path: Some(config.clone()),
                    entrypoint_path: Some(binary.clone()), strict: true, ..Default::default()
                });
                assert!(checked.ok, "{client:?}/{filename}: {:?}", checked.issues);
                assert_eq!(checked.config_status, "configured");
                assert_eq!(checked.client_target.config_format, format);
                assert_eq!(checked.config_path, config.to_string_lossy());
                assert_eq!(fs::read_to_string(&config).map_err(|e| e.to_string())?, body);
            }
        }
        fs::remove_dir_all(temp).map_err(|e| e.to_string())
    }

    #[test]
    fn client_config_check_parses_codex_toml_readonly() -> Result<(), String> {
        let temp = make_temp_dir("codex-toml")?;
        seed_rust_repo(&temp)?;
        let manifest = temp.join("native").join("rust").join("Cargo.toml");
        let toml_path = temp.join("config.toml");
        let toml_body = format!(
            "[mcp_servers.windows-control-mcp]\ncommand = 'cargo'\nargs = ['run', '--quiet', '--manifest-path', '{}', '--bin', 'windows-control-mcp-native']\nenv = {{ WINDOWS_CONTROL_MCP_PROFILE = 'desktop-auto' }}\n",
            manifest.display()
        );
        fs::write(&toml_path, &toml_body).map_err(|e| e.to_string())?;

        let checked = check_client_config(ClientConfigOptions {
            root: Some(temp.clone()),
            client: ConfigClient::Codex,
            config_path: Some(toml_path.clone()),
            entrypoint_path: None,
            expected_profile: Some("DESKTOP-AUTO".to_owned()),
            strict: true,
        });
        assert!(checked.ok, "unexpected issues: {:?}", checked.issues);
        assert_eq!(checked.client_target.config_format, "codex-toml");
        assert_eq!(checked.expected_entry["env"]["WINDOWS_CONTROL_MCP_PROFILE"], "desktop-auto");
        assert_eq!(checked.automation_profile.as_deref(), Some("desktop-auto"));
        assert_eq!(checked.observed_entry.unwrap()["trustedFullAuto"], true);
        fs::remove_file(&manifest).map_err(|e| e.to_string())?;
        let missing = check_client_config(ClientConfigOptions {
            root: Some(temp.clone()), client: ConfigClient::Codex, config_path: Some(toml_path.clone()),
            strict: true, ..Default::default()
        });
        assert!(!missing.ok && missing.has_windows_control_mcp);
        assert_eq!(missing.config_status, "server-missing");
        assert!(missing.issues.iter().any(|issue| issue.code == "cargo_workspace_missing"));
        assert_eq!(fs::read_to_string(&toml_path).map_err(|e| e.to_string())?, toml_body);

        let _ = fs::remove_dir_all(&temp);
        Ok(())
    }
}
