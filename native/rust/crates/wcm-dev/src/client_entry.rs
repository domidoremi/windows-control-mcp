use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

pub const SERVER_NAME: &str = "windows-control-mcp";
pub const MANIFEST_REL_PATH: &str = "native/rust/Cargo.toml";
pub const MCP_ENTRYPOINT_REL_PATH: &str = "native/rust/crates/wcm-mcp/src/main.rs";
pub const MCP_BIN_NAME: &str = "windows-control-mcp-native";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryPaths {
    pub root: PathBuf,
    pub manifest_path: PathBuf,
    pub entrypoint_path: PathBuf,
    pub binary_mode: bool,
}

impl EntryPaths {
    pub(crate) fn missing_cargo_manifest(&self) -> bool {
        !self.binary_mode && !self.manifest_path.is_file()
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandSpec {
    pub runtime: String,
    pub command: String,
    pub args: Vec<String>,
    pub command_resolved_from_path: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntrypointInspection {
    pub path: String,
    pub exists: bool,
    pub is_file: bool,
    pub valid: bool,
    pub size_bytes: u64,
    pub missing_markers: Vec<String>,
    pub read_error: Option<String>,
}

pub fn default_root() -> PathBuf {
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if let Some(found) = find_repo_root(&cwd) {
        return found;
    }
    cwd
}

pub fn find_repo_root(start: &Path) -> Option<PathBuf> {
    let raw = fs::canonicalize(start).unwrap_or_else(|_| start.to_path_buf());
    let mut current = strip_extended_prefix(&raw);
    loop {
        if current.join("native").join("rust").join("Cargo.toml").is_file() {
            return Some(current);
        }
        if !current.pop() {
            return None;
        }
    }
}

fn strip_extended_prefix(path: &Path) -> PathBuf {
    let Some(tail) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) else {
        return path.to_owned();
    };
    if tail.get(..4).is_some_and(|s| s.eq_ignore_ascii_case(r"UNC\")) {
        return PathBuf::from(format!(r"\\{}", &tail[4..]));
    }
    match tail.as_bytes() {
        [b'A'..=b'Z' | b'a'..=b'z', b':', b'\\', ..] => PathBuf::from(tail),
        // Other device paths may only be absolute with their verbatim prefix.
        _ => path.to_owned(),
    }
}

pub fn resolve_paths(
    root: Option<&Path>,
    entrypoint_override: Option<&Path>,
) -> Result<EntryPaths, String> {
    let base_root = match root {
        Some(path) if !path.as_os_str().is_empty() => absolutize(path),
        _ => default_root(),
    };
    let manifest_path = base_root.join("native").join("rust").join("Cargo.toml");
    let (entrypoint_path, binary_mode) = match entrypoint_override {
        Some(path) if !path.as_os_str().is_empty() => {
            let resolved = if path.is_absolute() {
                path.to_path_buf()
            } else {
                base_root.join(path)
            };
            let is_binary = resolved
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.eq_ignore_ascii_case("exe"))
                .unwrap_or(false);
            (resolved, is_binary)
        }
        _ => (
            base_root
                .join("native")
                .join("rust")
                .join("crates")
                .join("wcm-mcp")
                .join("src")
                .join("main.rs"),
            false,
        ),
    };
    Ok(EntryPaths {
        root: base_root,
        manifest_path,
        entrypoint_path,
        binary_mode,
    })
}

pub fn resolve_cargo_command() -> (String, bool) {
    let candidates = if cfg!(windows) {
        vec!["cargo.exe", "cargo"]
    } else {
        vec!["cargo"]
    };
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            for candidate in &candidates {
                let full = dir.join(candidate);
                if full.is_file() {
                    return (full.to_string_lossy().to_string(), true);
                }
            }
        }
    }
    ("cargo".to_owned(), false)
}

pub fn command_spec(paths: &EntryPaths) -> CommandSpec {
    if paths.binary_mode {
        return CommandSpec {
            runtime: "native-rust".to_owned(),
            command: paths.entrypoint_path.to_string_lossy().to_string(),
            args: Vec::new(),
            command_resolved_from_path: paths.entrypoint_path.is_file(),
        };
    }
    let (cargo_cmd, resolved) = resolve_cargo_command();
    CommandSpec {
        runtime: "native-rust".to_owned(),
        command: cargo_cmd,
        args: vec![
            "run".to_owned(),
            "--quiet".to_owned(),
            "--manifest-path".to_owned(),
            paths.manifest_path.to_string_lossy().to_string(),
            "--bin".to_owned(),
            MCP_BIN_NAME.to_owned(),
        ],
        command_resolved_from_path: resolved,
    }
}

pub fn inspect_entrypoint(paths: &EntryPaths) -> EntrypointInspection {
    let path_str = paths.entrypoint_path.to_string_lossy().to_string();
    let metadata = match fs::metadata(&paths.entrypoint_path) {
        Ok(meta) => meta,
        Err(_) => {
            return EntrypointInspection {
                path: path_str,
                exists: false,
                is_file: false,
                valid: false,
                size_bytes: 0,
                missing_markers: vec!["file_missing".to_owned()],
                read_error: None,
            };
        }
    };
    if !metadata.is_file() {
        return EntrypointInspection {
            path: path_str,
            exists: true,
            is_file: false,
            valid: false,
            size_bytes: 0,
            missing_markers: vec!["not_a_file".to_owned()],
            read_error: None,
        };
    }
    if paths.binary_mode {
        return EntrypointInspection {
            path: path_str,
            exists: true,
            is_file: true,
            valid: metadata.len() > 0,
            size_bytes: metadata.len(),
            missing_markers: if metadata.len() > 0 {
                Vec::new()
            } else {
                vec!["empty_binary".to_owned()]
            },
            read_error: None,
        };
    }
    match fs::read_to_string(&paths.entrypoint_path) {
        Ok(content) => {
            let mut missing = Vec::new();
            for marker in ["fn main", "serve"] {
                if !content.contains(marker) {
                    missing.push(marker.to_owned());
                }
            }
            EntrypointInspection {
                path: path_str,
                exists: true,
                is_file: true,
                valid: missing.is_empty(),
                size_bytes: metadata.len(),
                missing_markers: missing,
                read_error: None,
            }
        }
        Err(err) => EntrypointInspection {
            path: path_str,
            exists: true,
            is_file: true,
            valid: false,
            size_bytes: metadata.len(),
            missing_markers: Vec::new(),
            read_error: Some(err.to_string()),
        },
    }
}

pub fn normalize_path_text(input: &str) -> String {
    let windows_path = input.trim().replace('/', "\\");
    let path = strip_extended_prefix(Path::new(&windows_path));
    let text = path.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
    // --root . can leave dot components in absolute commands and manifest paths.
    // Keep relative commands, parent components and trailing separators distinct.
    if path.is_absolute() && text.contains("/./") {
        text.split_inclusive('/').filter(|part| *part != "./").collect()
    } else {
        text
    }
}

pub fn args_match(actual: &[String], expected: &[String]) -> bool {
    // The binary accepts --stdio directly. With cargo run it must follow --.
    let actual = match (expected, actual) {
        ([], [flag]) if flag == "--stdio" => return true,
        ([run, .., bin, name], [cargo @ .., separator, flag])
            if run == "run" && bin == "--bin" && name == MCP_BIN_NAME
                && separator == "--" && flag == "--stdio" => cargo,
        _ => actual,
    };
    if actual.len() != expected.len() {
        return false;
    }
    actual.iter().zip(expected).enumerate().all(|(i, (left, right))| {
        left == right
            || (i > 0
                && expected[i - 1] == "--manifest-path"
                && normalize_path_text(left) == normalize_path_text(right))
    })
}

pub fn absolutize(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_paths_keep_their_drive_or_share_root() {
        for (input, expected) in [
            (r"\\?\UNC\server\share\项目", r"\\server\share\项目"),
            (r"\\server\share\项目", r"\\server\share\项目"),
            (r"\\?\C:\repo", r"C:\repo"),
            (r"\\?\Volume{example}\repo", r"\\?\Volume{example}\repo"),
        ] {
            let path = strip_extended_prefix(Path::new(input));
            assert_eq!(path.as_os_str(), expected);
            #[cfg(windows)]
            assert!(path.is_absolute(), "{path:?}");
        }
    }

    #[test]
    fn manifest_paths_distinguish_network_shares_from_relative_paths() {
        let expected = ["--manifest-path", r"\\server\share\Cargo.toml"].map(str::to_owned);
        let extended = ["--manifest-path", r"\\?\UNC\SERVER\share\Cargo.toml"].map(str::to_owned);
        let relative = ["--manifest-path", "UNC/server/share/Cargo.toml"].map(str::to_owned);
        let other = ["--manifest-path", "//?/unc/server/other/Cargo.toml"].map(str::to_owned);
        assert!(args_match(&extended, &expected));
        assert!(!args_match(&extended, &relative));
        assert!(!args_match(&other, &expected));
    }

    #[test]
    fn explicit_stdio_matches_only_at_the_server_argument_boundary() {
        let cargo = ["run", "--quiet", "--manifest-path", "Cargo.toml", "--bin", MCP_BIN_NAME]
            .map(str::to_owned);
        assert!(args_match(&["--stdio".to_owned()], &[]));
        for (tail, valid) in [
            (&["--", "--stdio"][..], true),
            (&["--stdio"], false),
            (&["--", "--help"], false),
            (&["--", "--stdio", "--stdio"], false),
        ] {
            let mut args = cargo.to_vec();
            args.extend(tail.iter().map(|s| s.to_string()));
            assert_eq!(args_match(&args, &cargo), valid, "{tail:?}");
        }
        for flags in [&["--help"][..], &["--version"], &["--", "--stdio"], &["--stdio", "--stdio"]] {
            let args: Vec<_> = flags.iter().map(|s| s.to_string()).collect();
            assert!(!args_match(&args, &[]));
        }
        let other = ["run", "--bin", "other", "--", "--stdio"].map(str::to_owned);
        assert!(!args_match(&other, &other[..3]));
    }

    #[test]
    fn args_match_normalizes_only_the_manifest_path() {
        let expected = [
            "run",
            "--manifest-path",
            r"C:\repo\Cargo.toml",
            "--bin",
            MCP_BIN_NAME,
        ]
        .map(str::to_owned);
        let mut actual = expected.clone();
        actual[2] = r"\\?\c:\Repo/Cargo.toml".to_owned();
        assert!(args_match(&actual, &expected));
        for (index, value) in [
            (0, "RUN"),
            (1, "--manifest-path "),
            (3, "--BIN"),
            (4, "WINDOWS-CONTROL-MCP-NATIVE"),
        ] {
            let mut changed = actual.clone();
            changed[index] = value.to_owned();
            assert!(!args_match(&changed, &expected), "accepted {value:?}");
        }
    }
}
