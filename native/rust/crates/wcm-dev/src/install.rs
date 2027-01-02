use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::value::{RawValue, to_raw_value};
use serde_json::{Map, Value, json};
use wcm_core::{AUTOMATION_PROFILE_NAMES, IncomingJson, RuntimeEnv, resolve_automation_profile};

use crate::client_entry::{
    CommandSpec, EntryPaths, EntrypointInspection, SERVER_NAME, absolutize, command_spec, inspect_entrypoint,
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
    pub changed: bool,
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

pub fn default_codex_config_path() -> Result<PathBuf, String> {
    let codex_home = env::var("CODEX_HOME").ok();
    let home = env::var("USERPROFILE")
        .or_else(|_| env::var("HOME"))
        .ok();
    codex_config_path_from_env(codex_home.as_deref(), home.as_deref())
}

fn codex_config_path_from_env(codex_home: Option<&str>, home: Option<&str>) -> Result<PathBuf, String> {
    if let Some(value) = codex_home.filter(|value| !value.is_empty()) {
        let path = Path::new(value);
        let metadata = fs::metadata(path).map_err(|err| format!("inspect CODEX_HOME: {err}"))?;
        if !metadata.is_dir() {
            return Err("CODEX_HOME must point to an existing directory".to_owned());
        }
        return path.canonicalize().map(|path| path.join("config.toml"))
            .map_err(|err| format!("canonicalize CODEX_HOME: {err}"));
    }
    let home = home.filter(|value| !value.is_empty())
        .ok_or_else(|| "Could not find the Codex home directory".to_owned())?;
    std::path::absolute(Path::new(home).join(".codex").join("config.toml"))
        .map_err(|err| format!("resolve default Codex config path: {err}"))
}

pub(crate) fn codex_client_target(config_path: &Path, default_selected: bool) -> ClientTargetInfo {
    ClientTargetInfo {
        client: "codex".to_owned(),
        config_format: "codex-toml".to_owned(),
        server_name: SERVER_NAME.to_owned(),
        default_config_path: default_selected,
        default_config_path_kind: "codex-config-toml".to_owned(),
        config_path: config_path.to_string_lossy().to_string(),
        session_reload_required: true,
        current_session_inspected: false,
    }
}

pub fn client_target(config_path: &Path) -> ClientTargetInfo {
    let default_claude = default_claude_config_path();
    let default_codex = default_codex_config_path().ok();
    let norm = normalize_path_text(&config_path.to_string_lossy());
    let default_claude_selected = !default_claude.as_os_str().is_empty()
        && norm == normalize_path_text(&default_claude.to_string_lossy());
    let default_codex_selected = default_codex.as_ref().is_some_and(|path|
        norm == normalize_path_text(&path.to_string_lossy()));
    let is_toml = config_path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("toml"))
        .unwrap_or(false);
    if default_codex_selected || is_toml {
        return codex_client_target(config_path, default_codex_selected);
    }

    let (client, format, default_kind, default_selected) = if default_claude_selected {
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
    #[serde(skip)]
    original: Option<String>,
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
        Ok(Self { original: Some(raw), servers, other })
    }

    fn save(&self, path: &Path, backup_dir: &Path, prefix: &str) -> Result<Option<String>, String> {
        let mut rendered = serde_json::to_vec_pretty(self)
            .map_err(|err| format!("serialize JSON: {err}"))?;
        rendered.push(b'\n');
        let (intent, backup_path) = match &self.original {
            Some(raw) => {
                let backup = backup_config(raw.as_bytes(), backup_dir, prefix)?;
                (ConfigWrite::Edit(raw.as_bytes()), Some(backup.to_string_lossy().into_owned()))
            }
            None => (ConfigWrite::Create, None),
        };
        write_config(path, &rendered, intent)?;
        Ok(backup_path)
    }
}

pub fn install_client(options: InstallOptions) -> Result<InstallResult, String> {
    install_client_with_command(options, command_spec)
}

fn set_entry_field(fields: &mut RawFields, key: &str, value: Value) -> Result<bool, String> {
    let previous = fields.get(key).map(|raw| serde_json::from_str::<Value>(raw.get()))
        .transpose().map_err(|_| format!("invalid client entry field {key}"))?;
    if previous.as_ref() == Some(&value) {
        return Ok(false);
    }
    fields.insert(key.to_owned(), to_raw_value(&value).map_err(|err| format!("serialize JSON: {err}"))?);
    Ok(true)
}

fn install_client_with_command(
    options: InstallOptions, resolve_command: impl FnOnce(&EntryPaths) -> CommandSpec,
) -> Result<InstallResult, String> {
    let entry_paths = resolve_paths(options.root.as_deref(), options.entrypoint_path.as_deref())?;
    let requested_profile = options
        .profile
        .filter(|p| !p.trim().is_empty());
    if let Some(profile) = &requested_profile
        && !AUTOMATION_PROFILE_NAMES.contains(&profile.as_str()) {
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

    if entry_paths.missing_cargo_manifest() {
        return Err(format!(
            "Cargo launch requires a workspace Cargo.toml file at {}; check --root or specify the server executable with --entrypoint-path",
            entry_paths.manifest_path.display()
        ));
    }
    let spec = resolve_command(&entry_paths);
    if !entry_paths.binary_mode && !spec.command_resolved_from_path {
        return Err(
            "cargo_command_unresolved: Cargo command could not be resolved from PATH. Make Cargo available to the client process or specify the standalone server executable with --entrypoint-path, then restart the client. No client config was modified.".to_owned(),
        );
    }
    let mut config_obj = if config_file_exists(&config_path)? {
        EditableConfig::read(&config_path)?
    } else {
        EditableConfig::default()
    };
    let current = config_obj.servers.get(SERVER_NAME);
    let new_entry = current.is_none();
    let mut entry: RawFields = match current {
        Some(raw) => serde_json::from_str(raw.get()).map_err(|_|
            format!("mcpServers.{SERVER_NAME} must be a JSON object; client config was not modified"))?,
        None => RawFields::new(),
    };
    let mut environment: RawFields = match entry.get("env") {
        Some(raw) => serde_json::from_str(raw.get()).map_err(|_|
            "Client env must be a JSON object; client config was not modified".to_owned())?,
        None => RawFields::new(),
    };
    let mut profile_env = RuntimeEnv::new();
    for (key, raw) in &environment {
        let value = serde_json::from_str::<String>(raw.get()).map_err(|_|
            "Client environment values must be strings; client config was not modified".to_owned())?;
        profile_env.insert(key.clone(), value);
    }
    let profile_update = requested_profile.as_deref().or(new_entry.then_some("manual"));
    let mut changed = new_entry;
    changed |= set_entry_field(&mut entry, "command", json!(spec.command))?;
    changed |= set_entry_field(&mut entry, "args", json!(spec.args))?;
    if let Some(profile) = profile_update {
        if set_entry_field(&mut environment, "WINDOWS_CONTROL_MCP_PROFILE", json!(profile))? {
            entry.insert("env".to_owned(), to_raw_value(&environment)
                .map_err(|err| format!("serialize JSON: {err}"))?);
            changed = true;
        }
        profile_env.insert("WINDOWS_CONTROL_MCP_PROFILE".to_owned(), profile.to_owned());
    }
    let profile = resolve_automation_profile(&profile_env).to_owned();
    // Preview only owned fields; never echo preserved custom fields or env values.
    let mut entry_patch = json!({
        "command": spec.command,
        "args": spec.args
    });
    if let Some(profile) = profile_update {
        entry_patch["env"] = json!({"WINDOWS_CONTROL_MCP_PROFILE":profile});
    }
    let template = json!({
        "mcpServers": {
            SERVER_NAME: entry_patch
        }
    });

    if !options.apply {
        return Ok(InstallResult {
            ok: true,
            dry_run: true,
            changed: false,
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
            message: Some("No client config was modified. Template contains launch fields and an explicitly requested or new-entry profile only; existing client fields and environment are preserved, not shown. Re-run with --apply to update the mcpServers JSON client config.".to_owned()),
            template: Some(template),
        });
    }

    let backup_path = if changed {
        let entry = to_raw_value(&entry).map_err(|err| format!("serialize JSON: {err}"))?;
        config_obj.servers.insert(SERVER_NAME.to_owned(), entry);
        config_obj.save(&config_path, &backup_dir, "claude_desktop_config")?
    } else {
        None
    };

    Ok(InstallResult {
        ok: true,
        dry_run: false,
        changed,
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
        message: (!changed).then(|| {
            "The windows-control-mcp entry already matches. No client config was modified.".to_owned()
        }),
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

    let backup_path = if has_entry {
        config_obj.servers.remove(SERVER_NAME);
        config_obj.save(
            &config_path,
            &backup_dir,
            "claude_desktop_config.before-uninstall",
        )?
    } else {
        None
    };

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
    // Capture bytes, not JSON: rollback must also be able to repair a damaged config.
    let original = rollback_snapshot(config_path)
        .map_err(|err| format!("read client config {}: {err}", config_path.display()))?;
    restore_backup(backup_path, config_path, original.as_deref())?;
    Ok(RollbackResult {
        ok: true,
        config_path: config_path.to_string_lossy().to_string(),
        restored_from: backup_path.to_string_lossy().to_string(),
    })
}

fn rollback_snapshot(path: &Path) -> io::Result<Option<Vec<u8>>> {
    if writable_config_exists(path)? {
        // A removal after the metadata check is an error, not permission to recreate the file.
        Ok(Some(fs::read(path)?))
    } else {
        Ok(None)
    }
}

fn restore_backup(backup_path: &Path, config_path: &Path, original: Option<&[u8]>) -> Result<(), String> {
    let raw = fs::read_to_string(backup_path)
        .map_err(|err| format!("read backup JSON {}: {err}", backup_path.display()))?;
    let mut validated = parse_json_object(backup_path, &raw)?;
    ensure_json_servers(&mut validated)?;
    // Restore the exact snapshot we validated, including the original numeric literals.
    let intent = original.map_or(ConfigWrite::Create, ConfigWrite::Edit);
    write_config(config_path, raw.as_bytes(), intent)
}

fn backup_config(original: &[u8], backup_dir: &Path, prefix: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(backup_dir)
        .map_err(|err| format!("create client config backup directory: {err}"))?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    write_backup(backup_dir, &format!("{prefix}.{nanos}"), |file| file.write_all(original))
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

enum ConfigWrite<'a> {
    Create,
    Edit(&'a [u8]),
}

fn write_config(path: &Path, contents: &[u8], intent: ConfigWrite<'_>) -> Result<(), String> {
    if matches!(intent, ConfigWrite::Create) && let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("create parent directory {}: {err}", parent.display()))?;
    }
    replace_config(path, intent, |file| file.write_all(contents))
        .map_err(|err| format!("write {}: {err}", path.display()))
}

fn replace_config(
    path: &Path, intent: ConfigWrite<'_>, write: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    let pending = path.with_file_name(format!(".wcm-config-{}.tmp", wcm_core::trace_id()));
    let file = create_config_file(&pending)?;
    write_and_sync(file, write)
        .and_then(|()| {
            // Check after syncing the temporary file. External editors can still race the final rename.
            let existing = check_config_target(path, intent)?;
            commit_config(&pending, path, existing)
        })
        .map_err(|err| remove_incomplete(&pending, err))
}

fn writable_config_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular config file; specify the target path for links",
        )),
        Ok(meta) if meta.permissions().readonly() => {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "config is read-only"))
        }
        Ok(_) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

fn check_config_target(path: &Path, intent: ConfigWrite<'_>) -> io::Result<bool> {
    let existing = writable_config_exists(path)?;
    match intent {
        ConfigWrite::Create if !existing => Ok(false),
        ConfigWrite::Edit(original) if existing && fs::read(path)? == original => Ok(true),
        _ => Err(io::Error::other(
            "client config changed since it was read; review the current file and retry",
        )),
    }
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
fn commit_config(pending: &Path, path: &Path, existing: bool) -> io::Result<()> {
    if existing {
        return fs::rename(pending, path);
    }
    // rename would replace a file created after the last existence check.
    fs::hard_link(pending, path)?;
    fs::remove_file(pending).map_err(|err| {
        io::Error::new(err.kind(), format!("config created, remove temporary link: {err}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_home_resolves_existing_directories_and_relative_paths_without_creating_config() -> io::Result<()> {
        let root = seed_install_root()?;
        let home = root.to_str().unwrap();
        let expected = root.canonicalize()?.join("config.toml");
        assert_eq!(codex_config_path_from_env(Some(home), None).unwrap(), expected);
        assert!(!expected.exists());
        assert_eq!(codex_config_path_from_env(Some("."), None).unwrap(),
            env::current_dir()?.canonicalize()?.join("config.toml"));
        let default_home = root.join("missing-user-home");
        for override_value in [None, Some("")] {
            assert_eq!(codex_config_path_from_env(override_value, default_home.to_str()).unwrap(),
                default_home.join(".codex/config.toml"));
        }
        assert!(!default_home.exists());
        fs::remove_dir_all(root)
    }

    #[test]
    fn codex_home_rejects_invalid_overrides_without_home_fallback() -> io::Result<()> {
        let root = seed_install_root()?;
        let file = root.join("not-a-directory");
        fs::write(&file, b"synthetic")?;
        let missing = root.join("missing");
        for value in [file.to_str().unwrap(), missing.to_str().unwrap(), "  "] {
            assert!(codex_config_path_from_env(Some(value), root.to_str()).unwrap_err().contains("CODEX_HOME"));
        }
        assert!(codex_config_path_from_env(None, None).is_err());
        assert!(codex_config_path_from_env(Some(""), Some("")).is_err());
        assert!(!root.join(".codex").exists());
        fs::remove_dir_all(root)
    }

    fn seed_install_root() -> io::Result<PathBuf> {
        let root = env::temp_dir().join(format!("wcm-install-runtime-{}", wcm_core::trace_id()));
        let rust = root.join("native/rust");
        let source = rust.join("crates/wcm-mcp/src");
        fs::create_dir_all(&source)?;
        fs::write(rust.join("Cargo.toml"), "[workspace]\n")?;
        fs::write(source.join("main.rs"), "fn main() { serve(); }")?;
        fs::write(root.join("server.exe"), b"fixture")?;
        Ok(root)
    }

    fn install_command(paths: &EntryPaths, cargo_available: bool) -> CommandSpec {
        CommandSpec {
            runtime: "native-rust".to_owned(),
            command: if paths.binary_mode {
                paths.entrypoint_path.to_string_lossy().into_owned()
            } else {
                "cargo".to_owned()
            },
            args: if paths.binary_mode { Vec::new() } else {
                vec![
                    "run".to_owned(), "--quiet".to_owned(), "--manifest-path".to_owned(),
                    paths.manifest_path.to_string_lossy().into_owned(),
                    "--bin".to_owned(), crate::client_entry::MCP_BIN_NAME.to_owned(),
                ]
            },
            command_resolved_from_path: cargo_available,
        }
    }

    #[test]
    fn install_client_rejects_unresolved_cargo_before_backup_or_config_write() -> io::Result<()> {
        for apply in [false, true] {
            for existing in [false, true] {
                let root = seed_install_root()?;
                let config = root.join("client.json");
                let backups = root.join("backups");
                let original = br#"{"mcpServers":{"windows-control-mcp":{"command":"previous.exe","args":[]}},"other":true}"#;
                if existing {
                    fs::write(&config, original)?;
                }
                let result = install_client_with_command(InstallOptions {
                    root: Some(root.clone()), apply, config_path: Some(config.clone()),
                    backup_dir: Some(backups.clone()), ..Default::default()
                }, |paths| install_command(paths, false));
                let after = config.exists().then(|| fs::read(&config)).transpose()?;
                let backup_created = backups.exists();
                fs::remove_dir_all(root)?;

                let error = result.unwrap_err();
                assert!(error.contains("cargo_command_unresolved"), "{error}");
                assert!(error.contains("client process"), "{error}");
                assert!(error.contains("--entrypoint-path"), "{error}");
                assert_eq!(after.as_deref(), existing.then_some(original.as_slice()));
                assert!(!backup_created);
            }
        }
        Ok(())
    }

    #[test]
    fn install_client_accepts_available_cargo_and_binary_without_cargo() -> io::Result<()> {
        for binary_mode in [false, true] {
            for apply in [false, true] {
                let root = seed_install_root()?;
                let config = root.join("client.json");
                let backups = root.join("backups");
                let result = install_client_with_command(InstallOptions {
                    root: Some(root.clone()), apply, config_path: Some(config.clone()),
                    entrypoint_path: binary_mode.then(|| root.join("server.exe")),
                    backup_dir: Some(backups.clone()), ..Default::default()
                }, |paths| install_command(paths, !binary_mode)).map_err(io::Error::other)?;
                let after = config.exists().then(|| fs::read_to_string(&config)).transpose()?;
                let backup_created = backups.exists();
                fs::remove_dir_all(&root)?;

                assert!(result.ok);
                assert_eq!(result.dry_run, !apply);
                assert_eq!(result.changed, apply);
                assert_eq!(after.is_some(), apply);
                assert!(result.backup_path.is_none());
                assert!(!backup_created);
                let expected_command = if binary_mode {
                    root.join("server.exe").to_string_lossy().into_owned()
                } else { "cargo".to_owned() };
                assert_eq!(result.command, expected_command);
                if let Some(after) = after {
                    let installed: Value = serde_json::from_str(&after)?;
                    assert_eq!(installed["mcpServers"][SERVER_NAME]["command"], expected_command);
                } else {
                    assert!(!apply);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn install_repairs_launch_fields_without_replacing_client_settings() -> io::Result<()> {
        for existing_profile in [false, true] {
            for explicit_profile in [false, true] {
                let root = seed_install_root()?;
                let config = root.join("client.json");
                let backups = root.join("backups");
                let profile_field = if existing_profile {
                    r#","WINDOWS_CONTROL_MCP_PROFILE":"Desktop-Auto""#
                } else { "" };
                let original = format!(r#"{{"mcpServers":{{"windows-control-mcp":{{"command":"old.exe","args":["old"],"env":{{"CUSTOM":"synthetic-private-setting"{profile_field}}},"disabled":true,"numbers":[18446744073709551617,0.123456789012345678901,1.00e-12]}},"other":{{"command":"unchanged"}}}},"top":{{"keep":true}}}}"#);
                fs::write(&config, &original)?;
                let options = InstallOptions {
                    root: Some(root.clone()), config_path: Some(config.clone()),
                    entrypoint_path: Some(root.join("server.exe")), backup_dir: Some(backups.clone()),
                    profile: explicit_profile.then(|| "input-auto".to_owned()), ..Default::default()
                };
                let install = |options| install_client_with_command(options, |paths| install_command(paths, false))
                    .map_err(io::Error::other);
                let preview = install(options.clone())?;
                assert!(preview.dry_run && !preview.changed);
                assert_eq!(fs::read_to_string(&config)?, original);
                assert!(!backups.exists());
                let rendered = serde_json::to_string(&preview)?;
                assert!(!rendered.contains("synthetic-private-setting"));
                assert!(!rendered.contains("numbers"));
                let patch = &preview.template.as_ref().unwrap()["mcpServers"][SERVER_NAME];
                assert_eq!(patch.get("env").is_some(), explicit_profile);
                let applied = install(InstallOptions { apply: true, ..options.clone() })?;
                assert!(applied.changed);
                let after = fs::read_to_string(&config)?;
                let document: Value = serde_json::from_str(&after)?;
                let entry = &document["mcpServers"][SERVER_NAME];
                assert_eq!(entry["command"], patch["command"]);
                assert_eq!(entry["args"], json!([]));
                assert_eq!(entry["env"]["CUSTOM"], "synthetic-private-setting");
                assert_eq!(entry["disabled"], true);
                let expected_profile = if explicit_profile { Some("input-auto") }
                    else if existing_profile { Some("Desktop-Auto") } else { None };
                assert_eq!(entry["env"]["WINDOWS_CONTROL_MCP_PROFILE"].as_str(), expected_profile);
                assert_eq!(applied.profile, if explicit_profile { "input-auto" }
                    else if existing_profile { "desktop-auto" } else { "manual" });
                assert_eq!(document["mcpServers"]["other"], json!({"command":"unchanged"}));
                assert_eq!(document["top"], json!({"keep":true}));
                for literal in ["18446744073709551617", "0.123456789012345678901", "1.00e-12"] {
                    assert!(after.contains(literal), "{literal}");
                }
                let backup = applied.backup_path.unwrap();
                assert_eq!(fs::read_to_string(&backup)?, original);
                let retry = install(InstallOptions { apply: true, ..options })?;
                assert!(!retry.changed && retry.backup_path.is_none());
                assert_eq!(fs::read_to_string(&config)?, after);
                assert_eq!(fs::read_dir(&backups)?.count(), 1);
                rollback_client(Path::new(&backup), &config).map_err(io::Error::other)?;
                assert_eq!(fs::read_to_string(&config)?, original);
                fs::remove_dir_all(root)?;
            }
        }
        Ok(())
    }

    #[test]
    fn install_preserves_absent_environment_and_trusted_profile_override() -> io::Result<()> {
        for environment in [None, Some(json!({"WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO":"1"}))] {
            let root = seed_install_root()?;
            let config = root.join("client.json");
            let mut entry = json!({"command":"old.exe"});
            if let Some(environment) = &environment { entry["env"] = environment.clone(); }
            fs::write(&config, json!({"mcpServers":{SERVER_NAME:entry}}).to_string())?;
            for profile in [None, Some("manual")] {
                let result = install_client_with_command(InstallOptions {
                    root: Some(root.clone()), config_path: Some(config.clone()), apply: true,
                    entrypoint_path: Some(root.join("server.exe")),
                    profile: profile.map(str::to_owned), ..Default::default()
                }, |paths| install_command(paths, false)).map_err(io::Error::other)?;
                let after: Value = serde_json::from_str(&fs::read_to_string(&config)?)?;
                let env = &after["mcpServers"][SERVER_NAME]["env"];
                if environment.is_some() {
                    assert_eq!(env["WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO"], "1");
                    assert_eq!(result.profile, "dev-auto");
                } else if profile.is_none() {
                    assert!(after["mcpServers"][SERVER_NAME].get("env").is_none());
                }
            }
            fs::remove_dir_all(root)?;
        }
        Ok(())
    }

    #[test]
    fn install_rejects_invalid_entry_or_environment_without_backup_or_write() -> io::Result<()> {
        let root = seed_install_root()?;
        let config = root.join("client.json");
        let backups = root.join("backups");
        for entry in [json!(null), json!([]), json!("invalid"),
            json!({"env":null}), json!({"env":[]}), json!({"env":"invalid"}),
            json!({"env":{"CUSTOM":42}}), json!({"env":{"WINDOWS_CONTROL_MCP_PROFILE":true}})] {
            let original = json!({"mcpServers":{SERVER_NAME:entry}}).to_string();
            fs::write(&config, &original)?;
            for apply in [false, true] {
                for profile in [None, Some("manual")] {
                    let result = install_client_with_command(InstallOptions {
                        root: Some(root.clone()), config_path: Some(config.clone()), apply,
                        entrypoint_path: Some(root.join("server.exe")), backup_dir: Some(backups.clone()),
                        profile: profile.map(str::to_owned), ..Default::default()
                    }, |paths| install_command(paths, false));
                    assert!(result.unwrap_err().contains("client config was not modified"));
                    assert_eq!(fs::read_to_string(&config)?, original);
                    assert!(!backups.exists());
                }
            }
        }
        fs::remove_dir_all(root)
    }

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
    fn stale_client_edits_do_not_overwrite_a_newer_save_or_recreate_a_deleted_file() -> io::Result<()> {
        let dir = env::temp_dir().join(format!("wcm-config-edit-{}", wcm_core::trace_id()));
        fs::create_dir(&dir)?;
        let path = dir.join("client.json");
        let original = br#"{"id":18446744073709551617,"mcpServers":{"windows-control-mcp":{}}}"#;
        let newer = br#"{"id":18446744073709551618,"mcpServers":{"other":{}}}"#;
        fs::write(&path, original)?;
        let mut edit = EditableConfig::read(&path).map_err(io::Error::other)?;
        edit.servers.remove(SERVER_NAME);

        fs::write(&path, newer)?;
        let backups = dir.join("backups");
        let changed = edit.save(&path, &backups, "edit");
        let after_change = fs::read(&path)?;
        let created = EditableConfig::default().save(&path, &backups, "create");
        let after_create = fs::read(&path)?;
        fs::remove_file(&path)?;
        let deleted = edit.save(&path, &backups, "edit");
        let saved = fs::read_dir(&backups)?
            .map(|entry| fs::read(entry?.path())).collect::<io::Result<Vec<_>>>()?;
        let remaining = fs::read_dir(&dir)?.count();
        fs::remove_dir_all(&dir)?;

        for result in [changed, created, deleted] {
            let error = result.unwrap_err();
            assert!(error.contains("config changed"), "{error}");
        }
        assert_eq!(after_change, newer);
        assert_eq!(after_create, newer);
        assert_eq!(saved, [original.as_slice(), original.as_slice()]);
        assert_eq!(remaining, 1); // Only the backup directory.
        Ok(())
    }

    #[test]
    fn rollback_refuses_a_later_save_creation_or_deletion() -> io::Result<()> {
        let dir = env::temp_dir().join(format!("wcm-rollback-{}", wcm_core::trace_id()));
        fs::create_dir(&dir)?;
        let path = dir.join("client.json");
        let backup = dir.join("backup.json");
        let saved = br#"{"restored":true}"#;
        let newer = br#"{"id":2}"#;
        fs::write(&backup, saved)?;

        let absent = rollback_snapshot(&path)?;
        fs::write(&path, br#"{"id":1}"#)?;
        let original = rollback_snapshot(&path)?;
        fs::write(&path, newer)?;
        let edited = restore_backup(&backup, &path, original.as_deref());
        let after_edit = fs::read(&path)?;
        let created = restore_backup(&backup, &path, absent.as_deref());
        let after_create = fs::read(&path)?;
        fs::remove_file(&path)?;
        let deleted = restore_backup(&backup, &path, original.as_deref());
        let remaining = fs::read_dir(&dir)?.count();
        let backup_after = fs::read(&backup)?;
        fs::remove_dir_all(&dir)?;

        for result in [edited, created, deleted] {
            let err = result.unwrap_err();
            assert!(err.contains("config changed"), "{err}");
        }
        assert_eq!(after_edit, newer);
        assert_eq!(after_create, newer);
        assert_eq!(remaining, 1); // Only the untouched backup; no new config or staging file.
        assert_eq!(backup_after, saved);
        Ok(())
    }

    #[test]
    fn rollback_can_repair_a_non_utf8_config() -> io::Result<()> {
        let dir = env::temp_dir().join(format!("wcm-rollback-{}", wcm_core::trace_id()));
        fs::create_dir(&dir)?;
        let path = dir.join("client.json");
        let backup = dir.join("backup.json");
        let saved = br#"{"mcpServers":{}}"#;
        fs::write(&path, b"\xff\xfe{")?;
        fs::write(&backup, saved)?;
        rollback_client(&backup, &path).map_err(io::Error::other)?;
        let repaired = fs::read(&path)?;
        fs::remove_dir_all(&dir)?;
        assert_eq!(repaired, saved);
        Ok(())
    }

    #[test]
    fn save_during_staging_prevents_the_final_replacement() -> io::Result<()> {
        let dir = env::temp_dir().join(format!("wcm-staging-{}", wcm_core::trace_id()));
        fs::create_dir(&dir)?;
        let path = dir.join("client.json");
        let original = br#"{"before":true}"#;
        let newer = br#"{"saved":true}"#;
        fs::write(&path, original)?;
        let result = replace_config(&path, ConfigWrite::Edit(original), |file| {
            file.write_all(b"{}")?;
            fs::write(&path, newer)
        });
        let after = fs::read(&path)?;
        let count = fs::read_dir(&dir)?.count();
        fs::remove_dir_all(&dir)?;
        assert!(result.unwrap_err().to_string().contains("config changed"));
        assert_eq!(after, newer);
        assert_eq!(count, 1);
        Ok(())
    }

    #[test]
    fn partial_config_write_preserves_original_and_cleans_up() -> io::Result<()> {
        let dir = env::temp_dir().join(format!("wcm-write-{}", wcm_core::trace_id()));
        fs::create_dir(&dir)?;
        let config = dir.join("client.json");
        let original = br#"{"current":true}"#;
        fs::write(&config, original)?;
        let result = replace_config(&config, ConfigWrite::Edit(original), |file| {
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
