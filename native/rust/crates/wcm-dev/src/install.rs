use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::value::{RawValue, to_raw_value};
use serde_json::{Map, Value, json};
use wcm_core::{AUTOMATION_PROFILE_NAMES, IncomingJson};

use crate::client_entry::{
    EntrypointInspection, SERVER_NAME, absolutize, command_spec, inspect_entrypoint,
    normalize_path_text, resolve_paths,
};

#[derive(Debug, Clone, Default)]
pub struct InstallOptions {
    pub root: Option<PathBuf>,
    pub apply: bool,
    pub profile: Option<String>,
    pub config_path: Option<PathBuf>,
    pub entrypoint_path: Option<PathBuf>,
    pub backup_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct UninstallOptions {
    pub root: Option<PathBuf>,
    pub apply: bool,
    pub config_path: Option<PathBuf>,
    pub backup_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientTargetInfo {
    pub client: String,
    pub config_format: String,
    pub server_name: String,
    pub default_config_path: bool,
    pub default_config_path_kind: String,
    pub config_path: String,
    pub session_reload_required: bool,
    pub current_session_inspected: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallResult {
    pub ok: bool,
    pub dry_run: bool,
    pub config_path: String,
    pub client_target: ClientTargetInfo,
    pub server_path: String,
    pub manifest_path: String,
    pub server_entry: EntrypointInspection,
    pub runtime: String,
    pub command: String,
    pub args: Vec<String>,
    pub profile: String,
    pub backup_path: Option<String>,
    pub backup_dir: Option<String>,
    pub message: Option<String>,
    pub template: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UninstallResult {
    pub ok: bool,
    pub dry_run: bool,
    pub changed: bool,
    pub would_remove: bool,
    pub config_path: String,
    pub backup_path: Option<String>,
    pub backup_dir: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RollbackResult {
    pub ok: bool,
    pub config_path: String,
    pub restored_from: String,
}

pub fn default_claude_config_path() -> PathBuf {
    let appdata = env::var("APPDATA").unwrap_or_default();
    PathBuf::from(appdata)
        .join("Claude")
        .join("claude_desktop_config.json")
}

pub fn default_codex_config_path() -> PathBuf {
    let home = env::var("USERPROFILE")
        .or_else(|_| env::var("HOME"))
        .unwrap_or_default();
    PathBuf::from(home).join(".codex").join("config.toml")
}

pub fn client_target(config_path: &Path) -> ClientTargetInfo {
    let default_claude = default_claude_config_path();
    let default_codex = default_codex_config_path();
    let norm = normalize_path_text(&config_path.to_string_lossy());
    let default_claude_selected = !default_claude.as_os_str().is_empty()
        && norm == normalize_path_text(&default_claude.to_string_lossy());
    let default_codex_selected = !default_codex.as_os_str().is_empty()
        && norm == normalize_path_text(&default_codex.to_string_lossy());
    let is_toml = config_path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("toml"))
        .unwrap_or(false);
    let codex_selected = default_codex_selected || is_toml;

    let (client, format, default_kind, default_selected) = if codex_selected {
        (
            "codex".to_owned(),
            "codex-toml".to_owned(),
            "codex-config-toml".to_owned(),
            default_codex_selected,
        )
    } else if default_claude_selected {
        (
            "claude-desktop".to_owned(),
            "mcpServers-json".to_owned(),
            "claude-desktop-config-json".to_owned(),
            true,
        )
    } else {
        (
            "custom-mcpServers-json".to_owned(),
            "mcpServers-json".to_owned(),
            "claude-desktop-config-json".to_owned(),
            false,
        )
    };

    ClientTargetInfo {
        client,
        config_format: format,
        server_name: SERVER_NAME.to_owned(),
        default_config_path: default_selected,
        default_config_path_kind: default_kind,
        config_path: config_path.to_string_lossy().to_string(),
        session_reload_required: true,
        current_session_inspected: false,
    }
}

pub(crate) fn config_file_exists(path: &Path) -> Result<bool, String> {
    let inspect_error = |err: io::Error| format!("inspect client config {}: {err}", path.display());
    let metadata = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() => fs::metadata(path).map_err(inspect_error)?,
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(inspect_error(err)),
    };
    if !metadata.is_file() {
        return Err(format!("client config must be a regular file: {}", path.display()));
    }
    Ok(true)
}

pub(crate) fn ensure_json_servers(
    config: &mut Map<String, Value>,
) -> Result<&mut Map<String, Value>, String> {
    config
        .entry("mcpServers".to_owned())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| "mcpServers must be a JSON object; client config was not modified".to_owned())
}

type RawFields = BTreeMap<String, Box<RawValue>>;

#[derive(Default, Serialize)]
struct EditableConfig {
    #[serde(rename = "mcpServers")]
    servers: RawFields,
    #[serde(flatten)]
    other: RawFields,
}

impl EditableConfig {
    fn read(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path)
            .map_err(|err| format!("read {}: {err}", path.display()))?;
        // Validate nested duplicates and object shape before treating any values as opaque.
        ensure_json_servers(&mut parse_json_object(path, &raw)?)?;
        // Value can round numbers. Only decode the two sets of keys we edit.
        let fields = |text: &str| serde_json::from_str::<RawFields>(text)
            .map_err(|err| format!("parse JSON {}: {err}", path.display()));
        let mut other = fields(raw.trim_start_matches('\u{feff}'))?;
        let servers = match other.remove("mcpServers") {
            Some(value) => fields(value.get())?,
            None => RawFields::new(),
        };
        Ok(Self { servers, other })
    }
}

pub fn install_client(options: InstallOptions) -> Result<InstallResult, String> {
    let entry_paths = resolve_paths(options.root.as_deref(), options.entrypoint_path.as_deref())?;
    let profile = options
        .profile
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| "desktop-auto".to_owned());
    if !AUTOMATION_PROFILE_NAMES.contains(&profile.as_str()) {
        return Err(format!("unsupported automation profile {profile:?}"));
    }

    let config_path = match options.config_path {
        Some(path) if !path.as_os_str().is_empty() => absolutize(&path),
        _ => default_claude_config_path(),
    };
    let backup_dir = match options.backup_dir {
        Some(path) if !path.as_os_str().is_empty() => absolutize(&path),
        _ => entry_paths
            .root
            .join("docs")
            .join("evidence")
            .join("client-config-backups"),
    };

    let target = client_target(&config_path);
    if target.config_format != "mcpServers-json" {
        return Err(format!(
            "install-client writes mcpServers JSON only; Codex uses TOML at {}; update [mcp_servers.windows-control-mcp] manually, then restart Codex or start a new Codex session",
            config_path.display()
        ));
    }

    let server_entry = inspect_entrypoint(&entry_paths);
    if !server_entry.exists {
        return Err(format!(
            "native Rust MCP entrypoint is missing at {}",
            entry_paths.entrypoint_path.display()
        ));
    }
    if !server_entry.valid {
        return Err(format!(
            "native Rust MCP entrypoint is not a runnable stdio server; missing markers: {}",
            server_entry.missing_markers.join(", ")
        ));
    }

    let spec = command_spec(&entry_paths);
    let entry_value = json!({
        "command": spec.command,
        "args": spec.args,
        "env": {
            "WINDOWS_CONTROL_MCP_PROFILE": profile
        }
    });
    let template = json!({
        "mcpServers": {
            SERVER_NAME: entry_value
        }
    });

    if !options.apply {
        return Ok(InstallResult {
            ok: true,
            dry_run: true,
            config_path: config_path.to_string_lossy().to_string(),
            client_target: target,
            server_path: entry_paths.entrypoint_path.to_string_lossy().to_string(),
            manifest_path: entry_paths.manifest_path.to_string_lossy().to_string(),
            server_entry,
            runtime: spec.runtime,
            command: spec.command,
            args: spec.args,
            profile,
            backup_path: None,
            backup_dir: None,
            message: Some("No client config was modified. Re-run with --apply to write the mcpServers JSON client config.".to_owned()),
            template: Some(template),
        });
    }

    let existing = config_file_exists(&config_path)?;
    let mut config_obj = if existing {
        EditableConfig::read(&config_path)?
    } else {
        EditableConfig::default()
    };
    let entry = to_raw_value(&entry_value).map_err(|err| format!("serialize JSON: {err}"))?;
    config_obj.servers.insert(SERVER_NAME.to_owned(), entry);

    let backup_path = if existing {
        fs::create_dir_all(&backup_dir)
            .map_err(|err| format!("create client config backup directory: {err}"))?;
        let created_backup = backup_config(&config_path, &backup_dir, "claude_desktop_config")?;
        Some(created_backup.to_string_lossy().to_string())
    } else {
        None
    };

    write_json_object(&config_path, &config_obj)?;

    Ok(InstallResult {
        ok: true,
        dry_run: false,
        config_path: config_path.to_string_lossy().to_string(),
        client_target: target,
        server_path: entry_paths.entrypoint_path.to_string_lossy().to_string(),
        manifest_path: entry_paths.manifest_path.to_string_lossy().to_string(),
        server_entry,
        runtime: spec.runtime,
        command: spec.command,
        args: spec.args,
        profile,
        backup_path,
        backup_dir: Some(backup_dir.to_string_lossy().to_string()),
        message: None,
        template: None,
    })
}

pub fn uninstall_client(options: UninstallOptions) -> Result<UninstallResult, String> {
    let entry_paths = resolve_paths(options.root.as_deref(), None)?;
    let config_path = match options.config_path {
        Some(path) if !path.as_os_str().is_empty() => absolutize(&path),
        _ => default_claude_config_path(),
    };
    let target = client_target(&config_path);
    if target.config_format != "mcpServers-json" {
        return Err(format!(
            "uninstall-client modifies mcpServers JSON only; refusing to write TOML at {}",
            config_path.display()
        ));
    }
    let backup_dir = match options.backup_dir {
        Some(path) if !path.as_os_str().is_empty() => absolutize(&path),
        _ => entry_paths
            .root
            .join("docs")
            .join("evidence")
            .join("client-config-backups"),
    };

    if !config_file_exists(&config_path)? {
        return Ok(UninstallResult {
            ok: true,
            dry_run: !options.apply,
            changed: false,
            would_remove: false,
            config_path: config_path.to_string_lossy().to_string(),
            backup_path: None,
            backup_dir: None,
            message: Some("Config file does not exist.".to_owned()),
        });
    }

    let mut config_obj = EditableConfig::read(&config_path)?;
    let has_entry = config_obj.servers.contains_key(SERVER_NAME);

    if !options.apply {
        return Ok(UninstallResult {
            ok: true,
            dry_run: true,
            changed: false,
            would_remove: has_entry,
            config_path: config_path.to_string_lossy().to_string(),
            backup_path: None,
            backup_dir: None,
            message: Some("No client config was modified. Re-run with --apply to remove windows-control-mcp.".to_owned()),
        });
    }

    let mut backup_path = None;
    if has_entry {
        fs::create_dir_all(&backup_dir)
            .map_err(|err| format!("create client config backup directory: {err}"))?;
        let created = backup_config(
            &config_path,
            &backup_dir,
            "claude_desktop_config.before-uninstall",
        )?;
        backup_path = Some(created.to_string_lossy().to_string());
        config_obj.servers.remove(SERVER_NAME);
        write_json_object(&config_path, &config_obj)?;
    }

    Ok(UninstallResult {
        ok: true,
        dry_run: false,
        changed: has_entry,
        would_remove: has_entry,
        config_path: config_path.to_string_lossy().to_string(),
        backup_path,
        backup_dir: Some(backup_dir.to_string_lossy().to_string()),
        message: None,
    })
}

pub fn rollback_client(backup_path: &Path, config_path: &Path) -> Result<RollbackResult, String> {
    let target = client_target(config_path);
    if target.config_format != "mcpServers-json" {
        return Err(format!(
            "rollback-client restores mcpServers JSON only; refusing to write TOML at {}",
            config_path.display()
        ));
    }
    let raw = fs::read_to_string(backup_path)
        .map_err(|err| format!("read backup JSON {}: {err}", backup_path.display()))?;
    let mut validated = parse_json_object(backup_path, &raw)?;
    ensure_json_servers(&mut validated)?;
    // Restore the exact snapshot we validated, including the original numeric literals.
    write_config(config_path, raw.as_bytes())?;
    Ok(RollbackResult {
        ok: true,
        config_path: config_path.to_string_lossy().to_string(),
        restored_from: backup_path.to_string_lossy().to_string(),
    })
}

fn backup_config(config_path: &Path, backup_dir: &Path, prefix: &str) -> Result<PathBuf, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let data = fs::read(config_path)
        .map_err(|err| format!("read client config backup source: {err}"))?;
    write_backup(backup_dir, &format!("{prefix}.{nanos}"), |file| file.write_all(&data))
        .map_err(|err| format!("write client config backup: {err}"))
}

const BACKUP_NAME_ATTEMPTS: u32 = 32;

fn write_backup(
    dir: &Path,
    stem: &str,
    write: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<PathBuf> {
    // Multiple clients may share the same backup directory and clock tick.
    for attempt in 0..BACKUP_NAME_ATTEMPTS {
        let path = if attempt == 0 {
            dir.join(format!("{stem}.json"))
        } else {
            dir.join(format!("{stem}.{attempt}.json"))
        };
        let file = match create_config_file(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        };
        write_and_sync(file, write).map_err(|err| remove_incomplete(&path, err))?;
        return Ok(path);
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "all backup names are in use"))
}

pub fn read_json_object(path: &Path) -> Result<Map<String, Value>, String> {
    let raw = fs::read_to_string(path)
        .map_err(|err| format!("read {}: {err}", path.display()))?;
    parse_json_object(path, &raw)
}

pub(crate) fn parse_json_object(path: &Path, raw: &str) -> Result<Map<String, Value>, String> {
    let trimmed = raw.trim_start_matches('\u{feff}');
    let parsed: IncomingJson = serde_json::from_str(trimmed)
        .map_err(|err| format!("parse JSON {}: {err}", path.display()))?;
    if parsed.duplicate {
        return Err(format!(
            "duplicate JSON field in {}; remove duplicate keys before retrying",
            path.display()
        ));
    }
    match parsed.value {
        Value::Object(object) => Ok(object),
        _ => Err(format!("JSON root must be an object in {}", path.display())),
    }
}

fn write_json_object(path: &Path, value: &EditableConfig) -> Result<(), String> {
    let mut rendered = serde_json::to_vec_pretty(value)
        .map_err(|err| format!("serialize JSON: {err}"))?;
    rendered.push(b'\n');
    write_config(path, &rendered)
}

fn write_config(path: &Path, contents: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("create parent directory {}: {err}", parent.display()))?;
    }
    replace_config(path, |file| file.write_all(contents))
        .map_err(|err| format!("write {}: {err}", path.display()))
}

fn replace_config(path: &Path, write: impl FnOnce(&mut fs::File) -> io::Result<()>) -> io::Result<()> {
    let existing = match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular config file; specify the target path for links",
            ));
        }
        Ok(meta) if meta.permissions().readonly() => {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "config is read-only"));
        }
        Ok(_) => true,
        Err(err) if err.kind() == io::ErrorKind::NotFound => false,
        Err(err) => return Err(err),
    };
    let pending = path.with_file_name(format!(".wcm-config-{}.tmp", wcm_core::trace_id()));
    let file = create_config_file(&pending)?;
    write_and_sync(file, write)
        .and_then(|()| commit_config(&pending, path, existing))
        .map_err(|err| remove_incomplete(&pending, err))
}

fn create_config_file(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

fn write_and_sync(
    mut file: fs::File,
    write: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    write(&mut file)?;
    file.sync_all()
}

fn remove_incomplete(path: &Path, err: io::Error) -> io::Error {
    if let Err(cleanup) = fs::remove_file(path)
        && cleanup.kind() != io::ErrorKind::NotFound
    {
        return io::Error::new(
            err.kind(),
            format!("{err}; remove incomplete file {}: {cleanup}", path.display()),
        );
    }
    err
}

#[cfg(windows)]
fn commit_config(pending: &Path, path: &Path, existing: bool) -> io::Result<()> {
    use windows::Win32::Storage::FileSystem::{
        MOVEFILE_WRITE_THROUGH, MoveFileExW, REPLACE_FILE_FLAGS, ReplaceFileW,
    };
    use windows::core::{HSTRING, PCWSTR};

    let source = HSTRING::from(pending);
    let target = HSTRING::from(path);
    // Both paths are NUL-terminated and live through the call. ReplaceFileW retains
    // the destination ACL; a new config must not overwrite a concurrently created file.
    unsafe {
        if existing {
            ReplaceFileW(&target, &source, PCWSTR::null(), REPLACE_FILE_FLAGS(0), None, None)
        } else {
            MoveFileExW(&source, &target, MOVEFILE_WRITE_THROUGH)
        }
    }
    .map_err(io::Error::from)
}

#[cfg(not(windows))]
fn commit_config(pending: &Path, path: &Path, _existing: bool) -> io::Result<()> {
    fs::rename(pending, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colliding_backups_can_be_rolled_back_independently() -> io::Result<()> {
        let dir = env::temp_dir().join(format!("wcm-backup-{}", wcm_core::trace_id()));
        fs::create_dir(&dir)?;
        let stem = "claude_desktop_config.123";
        let first = br#"{"name":"first"}"#;
        let second = br#"{"name":"second"}"#;
        let a = write_backup(&dir, stem, |file| file.write_all(first))?;
        let b = write_backup(&dir, stem, |file| file.write_all(second))?;
        assert_eq!(a, dir.join("claude_desktop_config.123.json"));
        assert_ne!(a, b);
        assert_eq!(fs::read(&a)?, first);
        assert_eq!(fs::read(&b)?, second);
        let config = dir.join("client.json");
        for (path, expected) in [(a, "first"), (b, "second")] {
            rollback_client(&path, &config).map_err(io::Error::other)?;
            assert_eq!(read_json_object(&config).map_err(io::Error::other)?["name"], expected);
        }
        fs::remove_dir_all(dir)
    }

    #[test]
    fn failed_backup_only_removes_its_own_incomplete_file() -> io::Result<()> {
        let dir = env::temp_dir().join(format!("wcm-backup-failure-{}", wcm_core::trace_id()));
        fs::create_dir(&dir)?;
        let existing = dir.join("backup.json");
        fs::write(&existing, b"original")?;
        let result = write_backup(&dir, "backup", |file| {
            file.write_all(b"partial")?;
            Err(io::Error::other("interrupted backup"))
        });
        assert_eq!(result.unwrap_err().to_string(), "interrupted backup");
        assert_eq!(fs::read(&existing)?, b"original");
        assert_eq!(fs::read_dir(&dir)?.count(), 1);
        fs::remove_dir_all(dir)
    }

    #[test]
    fn exhausted_backup_names_do_not_overwrite_any_file() -> io::Result<()> {
        let dir = env::temp_dir().join(format!("wcm-backup-full-{}", wcm_core::trace_id()));
        fs::create_dir(&dir)?;
        fs::write(dir.join("backup.json"), b"saved")?;
        for n in 1..BACKUP_NAME_ATTEMPTS {
            fs::write(dir.join(format!("backup.{n}.json")), b"saved")?;
        }
        let result = write_backup(&dir, "backup", |file| file.write_all(b"new"));
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        for entry in fs::read_dir(&dir)? {
            assert_eq!(fs::read(entry?.path())?, b"saved");
        }
        fs::remove_dir_all(dir)
    }

    #[test]
    fn partial_config_write_preserves_original_and_cleans_up() -> io::Result<()> {
        let dir = env::temp_dir().join(format!("wcm-write-{}", wcm_core::trace_id()));
        fs::create_dir(&dir)?;
        let config = dir.join("client.json");
        let original = br#"{"current":true}"#;
        fs::write(&config, original)?;
        let result = replace_config(&config, |file| {
            file.write_all(b"{\"partial\":")?;
            Err(io::Error::other("interrupted config write"))
        });
        let after = fs::read(&config)?;
        let count = fs::read_dir(&dir)?.count();
        fs::remove_dir_all(&dir)?;
        assert_eq!(result.unwrap_err().to_string(), "interrupted config write");
        assert_eq!(after, original);
        assert_eq!(count, 1);
        Ok(())
    }
}
