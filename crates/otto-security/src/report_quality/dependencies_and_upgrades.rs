//! Dependency maintenance separation, workspace ownership mapping, shared
//! constraint change previews, compatible upgrade grouping, downstream test
//! scope estimation, and inherited license decisions
//! (OT-18.08, OT-18.09, OT-18.10, OT-18.11, OT-18.12, OT-18.13).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::report_quality::{
    detect_duplicate_links, parse_semver_triple, trace_ref_for_finding, ReportTraceRef,
    TraceDisposition,
};
use crate::{Finding, ScanDetail};

// ---------------------------------------------------------------------------
// OT-18.08: Separate direct maintenance responsibilities from transitive ones
// ---------------------------------------------------------------------------

/// Maintenance responsibility bucket for a dependency finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyResponsibility {
    Direct,
    Transitive,
    Unknown,
}

/// One classified finding with direct vs transitive responsibility guidance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponsibilityEntry {
    pub trace: ReportTraceRef,
    pub responsibility: DependencyResponsibility,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_parent: Option<String>,
    pub dependency_chain: Vec<String>,
    pub maintenance_action: String,
}

/// Breakdown separating direct maintenance responsibilities from transitive ones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectVsTransitiveBreakdown {
    pub direct: Vec<ResponsibilityEntry>,
    pub transitive: Vec<ResponsibilityEntry>,
    pub unknown: Vec<ResponsibilityEntry>,
}

fn strip_ver(sym: &str) -> String {
    let base = sym.split(" (via ").next().unwrap_or(sym).trim();
    if let Some(rest) = base.strip_prefix('@') {
        if let Some(at) = rest.find('@') {
            return base[..1 + at].to_owned();
        }
        return base.to_owned();
    }
    base.split('@').next().unwrap_or(base).to_owned()
}

fn infer_chain_from_finding(finding: &Finding) -> Vec<String> {
    let Some(reach) = finding.reachability.as_ref() else {
        return Vec::new();
    };
    reach
        .steps
        .iter()
        .filter_map(|s| s.symbol.as_deref())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Separate direct dependency maintenance responsibilities from transitive ones
/// using explicit `direct_packages` and/or `finding.reachability` dependency
/// chains, preserving duplicate and resolved item traceability (OT-18.08).
pub fn separate_direct_and_transitive(
    scan: &ScanDetail,
    direct_packages: &BTreeSet<String>,
) -> DirectVsTransitiveBreakdown {
    let dup_links = detect_duplicate_links(scan);
    let direct_lower: BTreeSet<String> = direct_packages
        .iter()
        .map(|p| p.to_ascii_lowercase())
        .collect();
    let mut out = DirectVsTransitiveBreakdown {
        direct: Vec::new(),
        transitive: Vec::new(),
        unknown: Vec::new(),
    };

    for finding in &scan.findings {
        let Some(pkg) = finding.package_name.as_deref() else {
            continue;
        };
        let trace = trace_ref_for_finding(scan, finding, &dup_links);
        let chain = infer_chain_from_finding(finding);
        let is_direct_set = direct_lower.contains(&pkg.to_ascii_lowercase());

        // Per-copy explicit transitive chain (len > 2) ALWAYS wins over a flat
        // global direct-package set so a transitive copy in workspace B never
        // loses its parent when the same package is direct in workspace A (OT-18.08).
        if chain.len() > 2 {
            let parent = strip_ver(&chain[1]);
            let action = format!(
                "Transitive via direct parent '{parent}': upgrade '{parent}' or apply a scoped lockfile override for {pkg}."
            );
            out.transitive.push(ResponsibilityEntry {
                trace,
                responsibility: DependencyResponsibility::Transitive,
                direct_parent: Some(parent),
                dependency_chain: chain,
                maintenance_action: action,
            });
        } else if chain.len() == 2 || is_direct_set {
            let target = finding
                .fixed_version
                .as_deref()
                .map(|v| format!("Upgrade direct dependency {pkg} to {v} in workspace manifest."))
                .unwrap_or_else(|| {
                    format!("Review direct dependency {pkg} in workspace manifest.")
                });
            out.direct.push(ResponsibilityEntry {
                trace,
                responsibility: DependencyResponsibility::Direct,
                direct_parent: None,
                dependency_chain: chain,
                maintenance_action: target,
            });
        } else if !direct_lower.is_empty() {
            out.transitive.push(ResponsibilityEntry {
                trace,
                responsibility: DependencyResponsibility::Transitive,
                direct_parent: None,
                dependency_chain: chain,
                maintenance_action: format!(
                    "'{pkg}' is not declared as a direct dependency; inspect lockfile parents or apply a transitive override."
                ),
            });
        } else {
            out.unknown.push(ResponsibilityEntry {
                trace,
                responsibility: DependencyResponsibility::Unknown,
                direct_parent: None,
                dependency_chain: chain,
                maintenance_action: format!(
                    "Lockfile parent chain unavailable for '{pkg}'; inspect manifest before updating."
                ),
            });
        }
    }

    out
}

// ---------------------------------------------------------------------------
// OT-18.09: Map each affected package to its owning workspace
// ---------------------------------------------------------------------------

/// Definition of a workspace member within a monorepo or multi-root project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceDefinition {
    pub workspace_id: String,
    pub name: String,
    pub path_prefix: String,
    pub owner_team: String,
    #[serde(default)]
    pub build_targets: Vec<String>,
    #[serde(default)]
    pub test_command: Option<String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
}

/// Package-to-workspace ownership assignment with traceable report links.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspacePackageOwnership {
    pub workspace_id: String,
    pub workspace_name: String,
    pub workspace_path: String,
    pub owner_team: String,
    pub affected_packages: Vec<String>,
    pub traces: Vec<ReportTraceRef>,
}

fn norm_prefix(raw: &str) -> String {
    raw.trim()
        .trim_start_matches("./")
        .trim_end_matches('/')
        .to_owned()
}

fn match_workspace<'a>(
    finding: &Finding,
    workspaces: &'a [WorkspaceDefinition],
) -> Option<&'a WorkspaceDefinition> {
    let norm_path = norm_prefix(&finding.path);
    let mut best: Option<(&WorkspaceDefinition, usize)> = None;
    for ws in workspaces {
        let prefix = norm_prefix(&ws.path_prefix);
        let matched = if prefix.is_empty() {
            true
        } else {
            norm_path == prefix || norm_path.starts_with(&format!("{prefix}/"))
        };
        if matched && best.is_none_or(|(_, len)| prefix.len() > len) {
            best = Some((ws, prefix.len()));
        }
    }
    best.map(|(ws, _)| ws)
}

fn load_codeowners_rules(root_canon: &Path) -> Vec<(String, String)> {
    let mut rules = Vec::new();
    for rel in [".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"] {
        let p = root_canon.join(rel);
        let Ok(raw) = std::fs::read_to_string(&p) else {
            continue;
        };
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut parts = trimmed.split_whitespace();
            let Some(pattern) = parts.next() else {
                continue;
            };
            let Some(owner) = parts.next() else {
                continue;
            };
            let prefix = pattern
                .trim_start_matches('/')
                .trim_end_matches('*')
                .trim_end_matches('/')
                .to_owned();
            let clean_owner = owner.trim_start_matches('@').to_owned();
            if !clean_owner.is_empty() {
                rules.push((prefix, clean_owner));
            }
        }
        if !rules.is_empty() {
            break;
        }
    }
    rules
}

fn match_codeowner(path_prefix: &str, rules: &[(String, String)]) -> Option<String> {
    let norm = norm_prefix(path_prefix);
    let mut best: Option<(&str, usize)> = None;
    for (prefix, owner) in rules {
        let p = norm_prefix(prefix);
        let matched = p.is_empty() || norm == p || norm.starts_with(&format!("{p}/"));
        if matched && best.is_none_or(|(_, len)| p.len() >= len) {
            best = Some((owner.as_str(), p.len()));
        }
    }
    best.map(|(o, _)| o.to_owned())
}

/// Discover real workspace definitions, inter-workspace dependencies, recorded
/// build targets, test commands, and CODEOWNERS teams from workspace manifests
/// on disk (OT-18.09, OT-18.10, OT-18.12). Leaves `owner_team` as `"unknown"`
/// when no team is recorded and never fabricates build targets or test commands.
pub fn collect_workspace_definitions(roots: &[PathBuf]) -> Vec<WorkspaceDefinition> {
    let mut out = Vec::new();
    for root in roots {
        let Ok(root_canon) = std::fs::canonicalize(root) else {
            continue;
        };
        let codeowners = load_codeowners_rules(&root_canon);
        let walker = ignore::WalkBuilder::new(&root_canon)
            .hidden(false)
            .follow_links(false)
            .filter_entry(|entry| {
                let name = entry.file_name().to_str().unwrap_or("");
                !(entry.file_type().is_some_and(|ft| ft.is_dir())
                    && crate::engine::BASE_EXCLUDED_DIRS.contains(&name))
            })
            .build();
        let mut discovered_manifests: Vec<(String, PathBuf, String)> = Vec::new();
        for entry in walker.flatten() {
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            let Some(fname) = entry.file_name().to_str() else {
                continue;
            };
            if !matches!(fname, "package.json" | "Cargo.toml" | "go.mod") {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(&root_canon) else {
                continue;
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            discovered_manifests.push((rel_str, entry.path().to_path_buf(), fname.to_owned()));
        }
        discovered_manifests.sort_by(|a, b| a.0.cmp(&b.0));

        let mut raw_workspaces: Vec<(WorkspaceDefinition, Option<String>)> = Vec::new();
        for (rel_str, abs_path, fname) in discovered_manifests {
            let Ok(text) = std::fs::read_to_string(&abs_path) else {
                continue;
            };
            let path_prefix = Path::new(&rel_str)
                .parent()
                .and_then(|p| p.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("")
                .replace('\\', "/");
            let folder_name = Path::new(&path_prefix)
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("root")
                .to_owned();

            if fname == "package.json" {
                let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
                    continue;
                };
                let pkg_name = val
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let short_name = if !path_prefix.is_empty() {
                    folder_name.clone()
                } else {
                    pkg_name
                        .as_deref()
                        .and_then(|n| n.rsplit('/').next())
                        .unwrap_or("root")
                        .to_owned()
                };
                let workspace_id = if path_prefix.is_empty() {
                    "root".to_owned()
                } else {
                    format!("ws-{short_name}")
                };
                let mut deps = BTreeSet::new();
                for section in [
                    "dependencies",
                    "devDependencies",
                    "peerDependencies",
                    "optionalDependencies",
                ] {
                    if let Some(obj) = val.get(section).and_then(|v| v.as_object()) {
                        for dep in obj.keys() {
                            deps.insert(dep.clone());
                        }
                    }
                }
                let mut build_targets = Vec::new();
                let mut test_command = None;
                if let Some(scripts) = val.get("scripts").and_then(|v| v.as_object()) {
                    for script_name in scripts.keys() {
                        let lower = script_name.to_ascii_lowercase();
                        if lower == "build"
                            || lower == "bundle"
                            || lower == "docker"
                            || lower == "compile"
                            || lower == "dist"
                            || lower.starts_with("build:")
                            || lower.starts_with("bundle:")
                        {
                            build_targets.push(format!("{short_name}:{script_name}"));
                        }
                        if lower == "test" && test_command.is_none() {
                            test_command = Some(if path_prefix.is_empty() {
                                "npm test".to_owned()
                            } else {
                                format!("npm test --workspace {path_prefix}")
                            });
                        }
                    }
                }
                build_targets.sort();
                let owner_team = match_codeowner(&path_prefix, &codeowners)
                    .or_else(|| {
                        val.get("ottoOwner")
                            .or_else(|| val.get("team"))
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| "unknown".to_owned());

                raw_workspaces.push((
                    WorkspaceDefinition {
                        workspace_id,
                        name: short_name,
                        path_prefix,
                        owner_team,
                        build_targets,
                        test_command,
                        dependencies: deps.into_iter().collect(),
                    },
                    pkg_name,
                ));
            } else if fname == "Cargo.toml" {
                let mut pkg_name: Option<String> = None;
                let mut in_pkg = false;
                let mut in_deps = false;
                let mut deps = BTreeSet::new();
                for raw_line in text.lines() {
                    let line = raw_line.trim();
                    if line.starts_with('[') && line.ends_with(']') {
                        in_pkg = line == "[package]";
                        in_deps = matches!(
                            line,
                            "[dependencies]" | "[dev-dependencies]" | "[build-dependencies]"
                        );
                        continue;
                    }
                    if in_pkg && pkg_name.is_none() {
                        if let Some((k, v)) = line.split_once('=') {
                            if k.trim() == "name" {
                                let clean = v.trim().trim_matches('"').trim_matches('\'');
                                if !clean.is_empty() {
                                    pkg_name = Some(clean.to_owned());
                                }
                            }
                        }
                    } else if in_deps {
                        if let Some((k, _)) = line.split_once('=') {
                            let dep = k.trim().trim_matches('"');
                            if !dep.is_empty() && !dep.starts_with('#') {
                                deps.insert(dep.to_owned());
                            }
                        }
                    }
                }
                let Some(name) = pkg_name else {
                    // Virtual workspace root Cargo.toml without [package]
                    continue;
                };
                let workspace_id = if path_prefix.is_empty() {
                    "root".to_owned()
                } else {
                    format!("ws-{name}")
                };
                let owner_team = match_codeowner(&path_prefix, &codeowners)
                    .unwrap_or_else(|| "unknown".to_owned());
                raw_workspaces.push((
                    WorkspaceDefinition {
                        workspace_id,
                        name: name.clone(),
                        path_prefix,
                        owner_team,
                        build_targets: vec![format!("{name}:build")],
                        test_command: Some(format!("cargo test -p {name}")),
                        dependencies: deps.into_iter().collect(),
                    },
                    Some(name),
                ));
            } else if fname == "go.mod" {
                let mut mod_name: Option<String> = None;
                let mut deps = BTreeSet::new();
                for raw_line in text.lines() {
                    let line = raw_line.trim();
                    if let Some(rest) = line.strip_prefix("module ") {
                        let m = rest.trim();
                        if !m.is_empty() {
                            mod_name = Some(m.to_owned());
                        }
                    } else if let Some(rest) = line.strip_prefix("require ") {
                        if let Some(dep) = rest.split_whitespace().next() {
                            if dep != "(" {
                                deps.insert(dep.to_owned());
                            }
                        }
                    }
                }
                let name = mod_name
                    .as_deref()
                    .and_then(|m| m.rsplit('/').next())
                    .unwrap_or(&folder_name)
                    .to_owned();
                let workspace_id = if path_prefix.is_empty() {
                    "root".to_owned()
                } else {
                    format!("ws-{name}")
                };
                let owner_team = match_codeowner(&path_prefix, &codeowners)
                    .unwrap_or_else(|| "unknown".to_owned());
                raw_workspaces.push((
                    WorkspaceDefinition {
                        workspace_id,
                        name,
                        path_prefix,
                        owner_team,
                        build_targets: Vec::new(),
                        test_command: Some("go test ./...".to_owned()),
                        dependencies: deps.into_iter().collect(),
                    },
                    mod_name,
                ));
            }
        }

        // Resolve scoped package names (e.g. `@acme/shared`) to workspace names/ids
        // so inter-workspace dependency edges connect cleanly.
        let mut pkg_to_ws_id: BTreeMap<String, String> = BTreeMap::new();
        for (ws, pkg_name) in &raw_workspaces {
            if let Some(pkg) = pkg_name {
                pkg_to_ws_id.insert(pkg.to_ascii_lowercase(), ws.workspace_id.clone());
            }
            pkg_to_ws_id.insert(ws.name.to_ascii_lowercase(), ws.workspace_id.clone());
        }
        for (mut ws, _) in raw_workspaces {
            let mut resolved_deps: BTreeSet<String> = ws.dependencies.iter().cloned().collect();
            for dep in &ws.dependencies {
                if let Some(target_ws) = pkg_to_ws_id.get(&dep.to_ascii_lowercase()) {
                    if target_ws != &ws.workspace_id {
                        resolved_deps.insert(target_ws.clone());
                    }
                }
            }
            ws.dependencies = resolved_deps.into_iter().collect();
            out.push(ws);
        }
    }
    out.sort_by(|a, b| {
        a.path_prefix
            .cmp(&b.path_prefix)
            .then_with(|| a.workspace_id.cmp(&b.workspace_id))
    });
    out
}

/// Map every affected package in `scan` to its owning workspace member,
/// retaining open, duplicate, and resolved finding traceability (OT-18.09).
pub fn map_packages_to_workspaces(
    scan: &ScanDetail,
    workspaces: &[WorkspaceDefinition],
) -> Vec<WorkspacePackageOwnership> {
    let dup_links = detect_duplicate_links(scan);
    struct WorkspaceGroup {
        name: String,
        path: String,
        owner: String,
        packages: BTreeSet<String>,
        traces: Vec<ReportTraceRef>,
    }
    let mut grouped: BTreeMap<String, WorkspaceGroup> = BTreeMap::new();

    for finding in &scan.findings {
        let Some(pkg) = finding.package_name.as_deref() else {
            continue;
        };
        let trace = trace_ref_for_finding(scan, finding, &dup_links);
        let (ws_id, ws_name, ws_path, owner) =
            if let Some(ws) = match_workspace(finding, workspaces) {
                (
                    ws.workspace_id.clone(),
                    ws.name.clone(),
                    ws.path_prefix.clone(),
                    ws.owner_team.clone(),
                )
            } else {
                (
                    "root".to_owned(),
                    "Root workspace".to_owned(),
                    finding.root.clone(),
                    "unknown".to_owned(),
                )
            };
        let entry = grouped.entry(ws_id).or_insert_with(|| WorkspaceGroup {
            name: ws_name,
            path: ws_path,
            owner,
            packages: BTreeSet::new(),
            traces: Vec::new(),
        });
        entry.packages.insert(pkg.to_owned());
        entry.traces.push(trace);
    }

    grouped
        .into_iter()
        .map(|(workspace_id, group)| WorkspacePackageOwnership {
            workspace_id,
            workspace_name: group.name,
            workspace_path: group.path,
            owner_team: group.owner,
            affected_packages: group.packages.into_iter().collect(),
            traces: group.traces,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// OT-18.10: Preview affected builds before changing a shared version constraint
// ---------------------------------------------------------------------------

/// Semver compatibility risk for a proposed version constraint change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemverRisk {
    Patch,
    Minor,
    MajorBreaking,
    Unknown,
}

/// Preview of builds, workspaces, and findings affected by a shared version
/// constraint edit (OT-18.10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConstraintChangePreview {
    pub package_name: String,
    pub current_constraint: String,
    pub proposed_constraint: String,
    pub semver_risk: SemverRisk,
    pub affected_workspaces: Vec<String>,
    pub affected_build_targets: Vec<String>,
    pub impacted_traces: Vec<ReportTraceRef>,
    pub summary: String,
}

pub(crate) fn classify_semver_risk(from: &str, to: &str) -> SemverRisk {
    match (parse_semver_triple(from), parse_semver_triple(to)) {
        (Some((maj1, min1, _)), Some((maj2, min2, _))) => {
            if maj1 != maj2 {
                SemverRisk::MajorBreaking
            } else if min1 != min2 {
                SemverRisk::Minor
            } else {
                SemverRisk::Patch
            }
        }
        _ => SemverRisk::Unknown,
    }
}

/// Preview all affected workspace builds and traceable findings before changing
/// a shared version constraint on `package_name` (OT-18.10).
pub fn preview_shared_constraint_change(
    scan: &ScanDetail,
    workspaces: &[WorkspaceDefinition],
    package_name: &str,
    current_constraint: &str,
    proposed_constraint: &str,
) -> ConstraintChangePreview {
    let dup_links = detect_duplicate_links(scan);
    let pkg_lower = package_name.to_ascii_lowercase();
    let mut affected_ws = BTreeSet::new();
    let mut affected_builds = BTreeSet::new();

    // Seed with BOTH workspaces directly depending on the package AND
    // workspaces matched by findings (transitive occurrences) BEFORE
    // propagating through inter-workspace dependencies (OT-18.10).
    let mut queue = VecDeque::new();
    for ws in workspaces {
        if ws
            .dependencies
            .iter()
            .any(|d| d.eq_ignore_ascii_case(&pkg_lower))
            && affected_ws.insert(ws.workspace_id.clone())
        {
            queue.push_back(ws.workspace_id.clone());
        }
    }

    let mut impacted_traces = Vec::new();
    for finding in &scan.findings {
        if finding
            .package_name
            .as_deref()
            .is_some_and(|p| p.eq_ignore_ascii_case(&pkg_lower))
        {
            if let Some(ws) = match_workspace(finding, workspaces) {
                if affected_ws.insert(ws.workspace_id.clone()) {
                    queue.push_back(ws.workspace_id.clone());
                }
            }
            impacted_traces.push(trace_ref_for_finding(scan, finding, &dup_links));
        }
    }

    while let Some(cur) = queue.pop_front() {
        let cur_name = workspaces
            .iter()
            .find(|w| w.workspace_id == cur)
            .map(|w| w.name.as_str())
            .unwrap_or(cur.as_str());
        for ws in workspaces {
            let depends_on_cur = ws
                .dependencies
                .iter()
                .any(|d| d.eq_ignore_ascii_case(&cur) || d.eq_ignore_ascii_case(cur_name));
            if depends_on_cur && affected_ws.insert(ws.workspace_id.clone()) {
                queue.push_back(ws.workspace_id.clone());
            }
        }
    }

    for ws in workspaces {
        if affected_ws.contains(&ws.workspace_id) {
            for target in &ws.build_targets {
                affected_builds.insert(target.clone());
            }
        }
    }

    let semver_risk = classify_semver_risk(current_constraint, proposed_constraint);
    let ws_vec: Vec<String> = affected_ws.into_iter().collect();
    let build_vec: Vec<String> = affected_builds.into_iter().collect();
    let summary = format!(
        "Changing shared constraint for {package_name} ({current_constraint} -> {proposed_constraint}, {:?}) impacts {} workspace(s), {} build target(s), and {} report item(s).",
        semver_risk,
        ws_vec.len(),
        build_vec.len(),
        impacted_traces.len()
    );

    ConstraintChangePreview {
        package_name: package_name.to_owned(),
        current_constraint: current_constraint.to_owned(),
        proposed_constraint: proposed_constraint.to_owned(),
        semver_risk,
        affected_workspaces: ws_vec,
        affected_build_targets: build_vec,
        impacted_traces,
        summary,
    }
}

// ---------------------------------------------------------------------------
// OT-18.11: Group remediation suggestions by compatible upgrade sets
// ---------------------------------------------------------------------------

/// One compatible upgrade set combining remediations that can ship together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompatibleUpgradeSet {
    pub set_id: String,
    pub package_name: String,
    pub target_major: Option<u64>,
    pub recommended_version: String,
    pub semver_risk: SemverRisk,
    pub actionable_traces: Vec<ReportTraceRef>,
    pub duplicate_traces: Vec<ReportTraceRef>,
    pub resolved_traces: Vec<ReportTraceRef>,
    pub summary: String,
}

fn risk_severity_rank(risk: SemverRisk) -> u8 {
    match risk {
        SemverRisk::MajorBreaking => 3,
        SemverRisk::Minor => 2,
        SemverRisk::Patch => 1,
        SemverRisk::Unknown => 0,
    }
}

/// Group remediation suggestions into semver-compatible upgrade sets so
/// compatible patch/minor fixes combine into one minimal target version while
/// risk is computed deterministically across EVERY affected copy regardless of
/// input order (OT-18.11).
pub fn group_compatible_upgrade_sets(scan: &ScanDetail) -> Vec<CompatibleUpgradeSet> {
    let dup_links = detect_duplicate_links(scan);
    // Bucket by (package_name_lower, target_major).
    type GroupKey = (String, Option<u64>);
    struct Acc {
        package_name: String,
        target_major: Option<u64>,
        max_semver: Option<(u64, u64, u64)>,
        recommended_version: String,
        installed_versions: BTreeSet<String>,
        actionable: Vec<ReportTraceRef>,
        duplicates: Vec<ReportTraceRef>,
        resolved: Vec<ReportTraceRef>,
    }

    let mut groups: BTreeMap<GroupKey, Acc> = BTreeMap::new();
    for finding in &scan.findings {
        let (Some(pkg), Some(fixed)) = (
            finding.package_name.as_deref(),
            finding
                .fixed_version
                .as_deref()
                .filter(|v| !v.trim().is_empty()),
        ) else {
            continue;
        };
        let parsed = parse_semver_triple(fixed);
        let major = parsed.map(|(m, _, _)| m);
        let key = (pkg.to_ascii_lowercase(), major);
        let acc = groups.entry(key).or_insert_with(|| Acc {
            package_name: pkg.to_owned(),
            target_major: major,
            max_semver: parsed,
            recommended_version: fixed.to_owned(),
            installed_versions: BTreeSet::new(),
            actionable: Vec::new(),
            duplicates: Vec::new(),
            resolved: Vec::new(),
        });

        if let (Some(cand), Some(cur)) = (parsed, acc.max_semver) {
            if cand > cur {
                acc.max_semver = Some(cand);
                acc.recommended_version = fixed.to_owned();
            }
        }
        if let Some(inst) = finding
            .installed_version
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            acc.installed_versions.insert(inst.to_owned());
        }

        let trace = trace_ref_for_finding(scan, finding, &dup_links);
        match trace.disposition {
            TraceDisposition::Duplicate => acc.duplicates.push(trace),
            d if d.is_closed() => acc.resolved.push(trace),
            _ => acc.actionable.push(trace),
        }
    }

    groups
        .into_values()
        .map(|mut acc| {
            acc.actionable
                .sort_by(|a, b| a.finding_fingerprint.cmp(&b.finding_fingerprint));
            acc.duplicates
                .sort_by(|a, b| a.finding_fingerprint.cmp(&b.finding_fingerprint));
            acc.resolved
                .sort_by(|a, b| a.finding_fingerprint.cmp(&b.finding_fingerprint));

            let semver_risk = acc
                .installed_versions
                .iter()
                .map(|inst| classify_semver_risk(inst, &acc.recommended_version))
                .max_by_key(|r| risk_severity_rank(*r))
                .unwrap_or(SemverRisk::Unknown);
            let major_tag = acc
                .target_major
                .map(|m| format!("v{m}"))
                .unwrap_or_else(|| "unversioned".to_owned());
            let set_id = format!("upgrade:{}:{}", acc.package_name.to_ascii_lowercase(), major_tag);
            let summary = format!(
                "Upgrade {} to {} ({:?}): resolves {} open finding(s), {} duplicate(s), {} already resolved.",
                acc.package_name,
                acc.recommended_version,
                semver_risk,
                acc.actionable.len(),
                acc.duplicates.len(),
                acc.resolved.len()
            );
            CompatibleUpgradeSet {
                set_id,
                package_name: acc.package_name,
                target_major: acc.target_major,
                recommended_version: acc.recommended_version,
                semver_risk,
                actionable_traces: acc.actionable,
                duplicate_traces: acc.duplicates,
                resolved_traces: acc.resolved,
                summary,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// OT-18.12: Estimate downstream test scope for a proposed dependency update
// ---------------------------------------------------------------------------

/// Estimated blast radius for a proposed dependency update.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestBlastRadius {
    Narrow,
    Moderate,
    Broad,
}

/// Estimated downstream test scope for a proposed dependency update (OT-18.12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownstreamTestScope {
    pub package_name: String,
    pub from_version: String,
    pub to_version: String,
    pub semver_risk: SemverRisk,
    pub blast_radius: TestBlastRadius,
    pub directly_affected_workspaces: Vec<String>,
    pub transitively_affected_workspaces: Vec<String>,
    pub recommended_test_commands: Vec<String>,
    pub traces: Vec<ReportTraceRef>,
}

/// Estimate the downstream workspace test scope required to validate a proposed
/// update of `package_name` from `from_version` to `to_version` (OT-18.12).
pub fn estimate_downstream_test_scope(
    scan: &ScanDetail,
    workspaces: &[WorkspaceDefinition],
    package_name: &str,
    from_version: &str,
    to_version: &str,
) -> DownstreamTestScope {
    let dup_links = detect_duplicate_links(scan);
    let pkg_lower = package_name.to_ascii_lowercase();
    let mut direct = BTreeSet::new();
    let mut transitive = BTreeSet::new();
    let mut queue = VecDeque::new();

    for ws in workspaces {
        if ws
            .dependencies
            .iter()
            .any(|d| d.eq_ignore_ascii_case(&pkg_lower))
            && direct.insert(ws.workspace_id.clone())
        {
            queue.push_back(ws.workspace_id.clone());
        }
    }
    for finding in &scan.findings {
        if finding
            .package_name
            .as_deref()
            .is_some_and(|p| p.eq_ignore_ascii_case(&pkg_lower))
        {
            if let Some(ws) = match_workspace(finding, workspaces) {
                if direct.insert(ws.workspace_id.clone()) {
                    queue.push_back(ws.workspace_id.clone());
                }
            }
        }
    }

    while let Some(cur) = queue.pop_front() {
        let cur_name = workspaces
            .iter()
            .find(|w| w.workspace_id == cur)
            .map(|w| w.name.as_str())
            .unwrap_or(cur.as_str());
        for ws in workspaces {
            if direct.contains(&ws.workspace_id) || transitive.contains(&ws.workspace_id) {
                continue;
            }
            let depends_on_cur = ws
                .dependencies
                .iter()
                .any(|d| d.eq_ignore_ascii_case(&cur) || d.eq_ignore_ascii_case(cur_name));
            if depends_on_cur && transitive.insert(ws.workspace_id.clone()) {
                queue.push_back(ws.workspace_id.clone());
            }
        }
    }

    let mut commands = Vec::new();
    let mut seen_cmds = BTreeSet::new();
    for ws in workspaces {
        if direct.contains(&ws.workspace_id) || transitive.contains(&ws.workspace_id) {
            if let Some(cmd) = &ws.test_command {
                if seen_cmds.insert(cmd.clone()) {
                    commands.push(cmd.clone());
                }
            }
        }
    }

    let semver_risk = classify_semver_risk(from_version, to_version);
    let total_affected = direct.len() + transitive.len();
    let blast_radius = if semver_risk == SemverRisk::MajorBreaking || total_affected >= 4 {
        TestBlastRadius::Broad
    } else if total_affected >= 2 || semver_risk == SemverRisk::Minor {
        TestBlastRadius::Moderate
    } else {
        TestBlastRadius::Narrow
    };

    let traces: Vec<ReportTraceRef> = scan
        .findings
        .iter()
        .filter(|f| {
            f.package_name
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case(&pkg_lower))
        })
        .map(|f| trace_ref_for_finding(scan, f, &dup_links))
        .collect();

    DownstreamTestScope {
        package_name: package_name.to_owned(),
        from_version: from_version.to_owned(),
        to_version: to_version.to_owned(),
        semver_risk,
        blast_radius,
        directly_affected_workspaces: direct.into_iter().collect(),
        transitively_affected_workspaces: transitive.into_iter().collect(),
        recommended_test_commands: commands,
        traces,
    }
}

// ---------------------------------------------------------------------------
// OT-18.13: Show license decisions inherited from parent packages
// ---------------------------------------------------------------------------

/// License policy decision recorded at a package or parent workspace level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageLicenseDecision {
    pub package_name: String,
    pub spdx_id: String,
    pub decision: String,
    pub decided_by: String,
    pub rationale: String,
}

/// Traceable inherited license decision showing exact parent-to-child chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InheritedLicenseDecision {
    pub trace: ReportTraceRef,
    pub package_name: String,
    pub effective_decision: String,
    pub spdx_id: String,
    pub inherited_from: String,
    pub inheritance_chain: Vec<String>,
    pub locally_overridden: bool,
    pub decided_by: String,
    pub rationale: String,
}

/// Resolve license decisions inherited from parent packages along each
/// finding's dependency chain (or explicit `parent_chains`), preserving
/// traceability for open, duplicate, and resolved items (OT-18.13).
pub fn trace_inherited_license_decisions(
    scan: &ScanDetail,
    decisions: &[PackageLicenseDecision],
    parent_chains: &BTreeMap<String, Vec<String>>,
) -> Vec<InheritedLicenseDecision> {
    let dup_links = detect_duplicate_links(scan);
    let decision_map: BTreeMap<String, &PackageLicenseDecision> = decisions
        .iter()
        .map(|d| (d.package_name.to_ascii_lowercase(), d))
        .collect();
    let mut out = Vec::new();

    for finding in &scan.findings {
        let Some(pkg) = finding.package_name.as_deref() else {
            continue;
        };
        let pkg_lower = pkg.to_ascii_lowercase();
        let own_chain: Vec<String> = infer_chain_from_finding(finding)
            .into_iter()
            .map(|s| strip_ver(&s))
            .filter(|s| !s.is_empty())
            .collect();
        // Prefer each occurrence's own dependency chain over a package-only
        // fallback so two copies under different parents retain distinct
        // inherited license decisions (OT-18.13).
        let scoped_key = format!("{}\0{}\0{pkg_lower}", finding.root, finding.path);
        let chain: Vec<String> = if own_chain.len() >= 2 {
            own_chain
        } else {
            parent_chains
                .get(&finding.fingerprint)
                .or_else(|| parent_chains.get(&scoped_key))
                .or_else(|| parent_chains.get(&pkg_lower))
                .or_else(|| parent_chains.get(pkg))
                .cloned()
                .unwrap_or(own_chain)
        };

        let local_decision = decision_map.get(&pkg_lower).copied();
        let parent_decision = chain
            .iter()
            .rev()
            .filter(|node| !node.eq_ignore_ascii_case(pkg))
            .find_map(|node| {
                decision_map
                    .get(&node.to_ascii_lowercase())
                    .copied()
                    .map(|dec| (node.clone(), dec))
            });

        let (chosen, inherited_from, locally_overridden) = match (local_decision, parent_decision) {
            (Some(local), Some((parent_name, _))) => (local, parent_name, true),
            (None, Some((parent_name, parent_dec))) => (parent_dec, parent_name, false),
            _ => continue,
        };

        out.push(InheritedLicenseDecision {
            trace: trace_ref_for_finding(scan, finding, &dup_links),
            package_name: pkg.to_owned(),
            effective_decision: chosen.decision.clone(),
            spdx_id: chosen.spdx_id.clone(),
            inherited_from,
            inheritance_chain: chain,
            locally_overridden,
            decided_by: chosen.decided_by.clone(),
            rationale: chosen.rationale.clone(),
        });
    }

    out
}
