use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use serde_json::json;

use crate::client_entry::{
    EntrypointInspection, MANIFEST_REL_PATH, MCP_ENTRYPOINT_REL_PATH, absolutize, default_root,
    inspect_entrypoint, resolve_paths,
};

use super::workspace::FORBIDDEN_LEGACY_WORKSPACE_PATHS;
use super::{IgnoreEntry, Issue, PublicationCheckResult};
const EXPECTED_TRACKED_DOCS: [&str; 4] = [
    "CHANGELOG.md",
    "README.ja.md",
    "README.md",
    "README.zh-CN.md",
];

const REQUIRED_IGNORED_PATHS: [&str; 6] = [
    ".env",
    ".env.local",
    ".codex/config.toml",
    "AGENTS.md",
    "docs/evidence/client-config-backups/claude_desktop_config.example.json",
    "docs/evidence/RECOVERY_EVIDENCE.md",
];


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

