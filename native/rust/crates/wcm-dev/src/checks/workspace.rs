use std::fs;
use std::path::Path;

use serde_json::json;
use wcm_core::catalog::tool_catalog;

use crate::client_entry::{
    EntrypointInspection, MANIFEST_REL_PATH, MCP_ENTRYPOINT_REL_PATH, absolutize, default_root,
    inspect_entrypoint, resolve_paths,
};

use super::{CargoWorkspaceSummary, CatalogSummary, Issue, WorkspaceCheckResult};
const EXPECTED_WORKSPACE_MEMBERS: [&str; 5] = [
    "crates/wcm-core",
    "crates/wcm-mcp",
    "crates/wcm-agent",
    "crates/wcm-dev",
    "crates/wcm-smoke",
];


pub(super) const FORBIDDEN_LEGACY_WORKSPACE_PATHS: [&str; 18] = [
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

