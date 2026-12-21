//! Deterministic remediation-proof verification for SCA vulnerability findings.
//!
//! Refuses to mark a dependency vulnerability remediated until ALL of the
//! following hold on a clean build of the intended dependency graph:
//! 1. Clean checkout (`clean_checkout == true` and no dirty VCS provenance).
//! 2. Observed workspace dependency-graph digest matches the intended graph
//!    digest (when supplied), computed deterministically over every lockfile's
//!    normalized content and canonicalized dependency DAG.
//! 3. Clean re-scan completed without truncation or failed/skipped
//!    vulnerability engines, and no matching vulnerability finding remains.
//! 4. **Zero** vulnerable packaged copies of the affected package remain across
//!    **every** dependency path and **every** lockfile in the workspace.
//!
//! If one of two affected dependency paths is upgraded while another packaged
//! copy remains vulnerable, the verdict keeps the issue open
//! (`RemediationStatus::StillOpenPartialFix`, `keep_open: true`) and identifies
//! every remaining packaged copy, its install location, lockfile line, and full
//! dependency chain.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::engine::BASE_EXCLUDED_DIRS;
use crate::sca_graph::{
    load_lockfile_graph, lockfile_kind_for_name, safe_read_contained_lockfile, LockfileEcosystem,
    LockfileGraph, PackageNode, PackagedCopy,
};
use crate::{Check, Finding, ScanDetail, ScanStatus, WorkingTreeStatus};

const MAX_LOCKFILES_PER_ROOT: usize = 256;
const MAX_PATHS_PER_COPY: usize = 16;

/// Verification verdict for a candidate dependency remediation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemediationStatus {
    /// Clean build of the intended dependency graph + clean re-scan confirmed
    /// zero remaining vulnerable packaged copies across every dependency path.
    VerifiedRemediated,
    /// One or more paths may have been updated, but at least one vulnerable
    /// packaged copy still exists in the resolved dependency graph or re-scan.
    StillOpenPartialFix,
    /// Preconditions for clean-build / intended-graph / clean-rescan proof
    /// were not met; issue must remain open.
    StillOpenUnverified,
}

/// One vulnerable packaged copy still present in the resolved dependency graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemainingPackagedCopy {
    pub lockfile_path: String,
    pub package_name: String,
    pub installed_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_version: Option<String>,
    /// Ecosystem-specific install location (e.g. `node_modules/pkg-b/node_modules/lodash`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packaged_location: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lockfile_line: Option<u64>,
    pub dependency_paths: Vec<String>,
    pub direct_parents: Vec<String>,
}

/// Cryptographic & execution evidence tying the proof to a clean build and
/// complete re-scan of the intended dependency graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanBuildProof {
    pub clean_checkout: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intended_graph_digest: Option<String>,
    pub observed_graph_digest: String,
    pub observed_lockfile_digests: BTreeMap<String, String>,
    pub rescan_id: String,
    pub rescan_complete: bool,
    pub vuln_scanner_ran: bool,
}

/// Full deterministic remediation-proof report for one vulnerability finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemediationProof {
    pub finding_fingerprint: String,
    pub rule: String,
    pub package_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_installed_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_version: Option<String>,
    pub status: RemediationStatus,
    pub keep_open: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub updated_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remaining_copies: Vec<RemainingPackagedCopy>,
    pub build_proof: CleanBuildProof,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocking_reasons: Vec<String>,
    pub summary: String,
}

/// Snapshot of one parsed lockfile within a workspace.
#[derive(Debug, Clone)]
pub struct LockfileSnapshot {
    pub root_index: usize,
    pub rel_path: String,
    pub ecosystem: LockfileEcosystem,
    pub lockfile_sha256: String,
    pub graph_sha256: String,
    pub graph: LockfileGraph,
}

/// Deterministic snapshot of all parsed lockfiles and their combined
/// dependency-graph digest across workspace roots.
#[derive(Debug, Clone)]
pub struct WorkspaceGraphSnapshot {
    pub lockfiles: Vec<LockfileSnapshot>,
    pub combined_graph_digest: String,
}

impl WorkspaceGraphSnapshot {
    /// Return every `(lockfile_rel_path, PackagedCopy)` for `pkg_name` across
    /// all parsed workspace lockfiles.
    pub fn all_packaged_copies(&self, pkg_name: &str) -> Vec<(String, PackagedCopy)> {
        let mut out = Vec::new();
        for lf in &self.lockfiles {
            for copy in lf.graph.packaged_copies(pkg_name, MAX_PATHS_PER_COPY) {
                out.push((lf.rel_path.clone(), copy));
            }
        }
        out
    }

    /// Return the sorted, deduplicated list of installed non-root package names
    /// across all parsed workspace lockfiles (OT-18.07).
    pub fn installed_package_names(&self) -> Vec<String> {
        let mut names = BTreeSet::new();
        for lf in &self.lockfiles {
            for node in &lf.graph.nodes {
                if !node.is_root && !node.name.trim().is_empty() {
                    names.insert(node.name.trim().to_owned());
                }
            }
        }
        names.into_iter().collect()
    }
}

/// Discover and parse all lockfiles under `roots`, computing per-lockfile
/// SHA-256 digests and a combined canonical dependency-graph digest.
pub fn compute_workspace_graph_digest(roots: &[PathBuf]) -> WorkspaceGraphSnapshot {
    let mut lockfiles = Vec::new();
    for (root_index, root) in roots.iter().enumerate() {
        let Ok(root_canon) = std::fs::canonicalize(root) else {
            continue;
        };
        let mut discovered: Vec<(String, PathBuf, LockfileEcosystem)> = Vec::new();
        let walker = WalkBuilder::new(&root_canon)
            .hidden(false)
            .follow_links(false)
            .filter_entry(|entry| {
                let name = entry.file_name().to_str().unwrap_or("");
                if entry.file_type().is_some_and(|ft| ft.is_dir())
                    && BASE_EXCLUDED_DIRS.contains(&name)
                {
                    return false;
                }
                true
            })
            .build();
        for entry in walker.flatten() {
            if discovered.len() >= MAX_LOCKFILES_PER_ROOT {
                break;
            }
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            let Some(fname) = entry.file_name().to_str() else {
                continue;
            };
            let Some(eco) = lockfile_kind_for_name(fname) else {
                continue;
            };
            // Avoid double-counting `go.sum` when sibling `go.mod` is present.
            if fname.eq_ignore_ascii_case("go.sum")
                && entry
                    .path()
                    .parent()
                    .is_some_and(|dir| dir.join("go.mod").is_file())
            {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(&root_canon) else {
                continue;
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            discovered.push((rel_str, entry.path().to_path_buf(), eco));
        }
        discovered.sort_by(|a, b| a.0.cmp(&b.0));

        for (rel_path, abs_path, eco) in discovered {
            let Some(raw) = safe_read_contained_lockfile(&root_canon, &abs_path) else {
                continue;
            };
            let normalized = raw.replace("\r\n", "\n");
            let lockfile_sha256 = hex::encode(Sha256::digest(normalized.as_bytes()));
            let Some(graph) = load_lockfile_graph(&root_canon, &rel_path, &abs_path, eco) else {
                continue;
            };
            let graph_sha256 = graph.canonical_graph_digest();
            lockfiles.push(LockfileSnapshot {
                root_index,
                rel_path,
                ecosystem: eco,
                lockfile_sha256,
                graph_sha256,
                graph,
            });
        }
    }

    lockfiles.sort_by(|a, b| {
        a.root_index
            .cmp(&b.root_index)
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });

    let mut hasher = Sha256::new();
    hasher.update(b"otto-workspace-dep-graph-v1\0");
    for lf in &lockfiles {
        hasher.update(
            format!(
                "{}:{}:{}:{}\n",
                lf.root_index, lf.rel_path, lf.lockfile_sha256, lf.graph_sha256
            )
            .as_bytes(),
        );
    }
    let combined_graph_digest = hex::encode(hasher.finalize());

    WorkspaceGraphSnapshot {
        lockfiles,
        combined_graph_digest,
    }
}

/// Verify whether `original_finding` is genuinely remediated on a clean build
/// of the intended dependency graph.
pub fn verify_remediation(
    roots: &[PathBuf],
    original_finding: &Finding,
    baseline_snapshot: Option<&WorkspaceGraphSnapshot>,
    clean_rescan: &ScanDetail,
    intended_graph_digest: Option<&str>,
    clean_checkout: bool,
) -> RemediationProof {
    let current_snapshot = compute_workspace_graph_digest(roots);
    let pkg_name = original_finding
        .package_name
        .clone()
        .unwrap_or_else(|| original_finding.rule.clone());
    let fixed_version = original_finding.fixed_version.clone();

    let mut blocking_reasons = Vec::new();
    let vcs_dirty = clean_rescan
        .scan
        .vcs_provenance
        .iter()
        .any(|v| v.effective_working_tree_status() == WorkingTreeStatus::Dirty);
    let vcs_unavailable = clean_rescan.scan.vcs_provenance.is_empty()
        || clean_rescan.scan.vcs_provenance.len() < clean_rescan.scan.scanned_roots.len()
        || clean_rescan
            .scan
            .vcs_provenance
            .iter()
            .any(|v| v.effective_working_tree_status() == WorkingTreeStatus::Unavailable);
    let effective_clean = clean_checkout && !vcs_dirty && !vcs_unavailable;
    if !clean_checkout || vcs_dirty {
        blocking_reasons.push(
            "Remediation requires a clean build checkout without uncommitted or dirty changes."
                .into(),
        );
    } else if vcs_unavailable {
        blocking_reasons.push(
            "Clean build checkout cannot be certified because Git working-tree provenance is missing or unavailable."
                .into(),
        );
    }
    if current_snapshot.lockfiles.is_empty() {
        blocking_reasons.push(
            "No parseable lockfiles were found in workspace roots to verify the intended dependency graph."
                .into(),
        );
    }

    // Bind the clean re-scan to the exact workspace roots being verified so an
    // empty completed scan of an unrelated directory can never certify a fix.
    let scanned_roots_cover_all = !roots.is_empty()
        && !clean_rescan.scan.scanned_roots.is_empty()
        && roots.iter().all(|root| {
            let want = canonical_root_key(root);
            clean_rescan
                .scan
                .scanned_roots
                .iter()
                .any(|scanned| canonical_root_key(std::path::Path::new(scanned)) == want)
        });
    if !scanned_roots_cover_all {
        blocking_reasons.push(
            "Clean re-scan scanned_roots do not cover all workspace roots being verified.".into(),
        );
    }

    // Require an explicit intended dependency-graph digest so verification is
    // cryptographically bound to the intended build graph (OT-18.02).
    let intended_norm = intended_graph_digest
        .map(|d| d.trim().to_ascii_lowercase())
        .filter(|d| !d.is_empty());
    match intended_norm {
        None => {
            blocking_reasons.push(
                "Intended dependency graph digest is required to bind remediation proof to the intended build graph."
                    .into(),
            );
        }
        Some(ref intended) => {
            if current_snapshot.combined_graph_digest != *intended {
                blocking_reasons.push(format!(
                    "Observed dependency graph digest '{}' does not match intended graph digest '{}'.",
                    current_snapshot.combined_graph_digest, intended
                ));
            }
        }
    }

    let vuln_engine_failed = clean_rescan
        .scan
        .skipped
        .iter()
        .any(|note| matches!(note.engine.as_str(), "trivy" | "govulncheck"));
    let vuln_scanner_ran = !vuln_engine_failed
        && clean_rescan
            .scan
            .engines
            .iter()
            .any(|e| matches!(e.name.as_str(), "trivy" | "govulncheck"));
    let rescan_complete = clean_rescan.scan.status == ScanStatus::Completed
        && !clean_rescan.truncated
        && !clean_rescan.scan.truncated
        && !vuln_engine_failed;

    if !rescan_complete {
        blocking_reasons.push(
            "Clean re-scan did not complete cleanly (failed, cancelled, truncated, or vulnerability scanner skipped)."
                .into(),
        );
    }
    if !vuln_scanner_ran {
        blocking_reasons.push(
            "No vulnerability scanner engine (e.g. trivy or govulncheck) completed in the clean re-scan."
                .into(),
        );
    }

    // Inspect EVERY packaged copy of the affected package across ALL workspace lockfiles.
    let current_copies = current_snapshot.all_packaged_copies(&pkg_name);
    let mut remaining_copies = Vec::new();
    let mut updated_paths_set = BTreeSet::new();

    for (lockfile_path, copy) in &current_copies {
        let installed = copy.node.version.trim();
        let is_fixed = if let Some(ref fixed_spec) = fixed_version {
            version_is_at_least_fixed(installed, fixed_spec)
        } else {
            // Without an explicit fixed version, a copy is still suspect if it
            // matches the originally vulnerable installed version.
            original_finding
                .installed_version
                .as_deref()
                .is_some_and(|orig| normalize_ver_str(installed) != normalize_ver_str(orig))
        };

        let dep_paths: Vec<String> = copy.paths.iter().map(|p| p.chain_label.clone()).collect();
        let direct_parents: Vec<String> = copy
            .paths
            .iter()
            .filter_map(|p| p.direct_parent.as_ref().map(PackageNode::label))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();

        if is_fixed {
            for path in dep_paths {
                updated_paths_set.insert(format!("{lockfile_path}: {path}"));
            }
        } else {
            remaining_copies.push(RemainingPackagedCopy {
                lockfile_path: lockfile_path.clone(),
                package_name: copy.node.name.clone(),
                installed_version: copy.node.version.clone(),
                fixed_version: fixed_version.clone(),
                packaged_location: copy.packaged_location.clone(),
                lockfile_line: copy.node.line,
                dependency_paths: dep_paths,
                direct_parents,
            });
        }
    }

    // Track baseline vulnerable paths that disappeared entirely (removed or upgraded).
    if let Some(base_snap) = baseline_snapshot {
        let remaining_keys: BTreeSet<(String, Option<String>, String)> = remaining_copies
            .iter()
            .map(|c| {
                (
                    c.lockfile_path.clone(),
                    c.packaged_location.clone(),
                    c.installed_version.clone(),
                )
            })
            .collect();
        for (lockfile_path, copy) in base_snap.all_packaged_copies(&pkg_name) {
            let key = (
                lockfile_path.clone(),
                copy.packaged_location.clone(),
                copy.node.version.clone(),
            );
            if !remaining_keys.contains(&key) {
                for p in &copy.paths {
                    updated_paths_set.insert(format!(
                        "{lockfile_path}: {} (removed/upgraded)",
                        p.chain_label
                    ));
                }
            }
        }
    }

    // Cross-check clean re-scan findings for any surviving vulnerability match.
    for finding in &clean_rescan.findings {
        if finding.check != Check::Vulnerability {
            continue;
        }
        if !finding_matches_vulnerability(original_finding, finding) {
            continue;
        }
        let installed = finding
            .installed_version
            .clone()
            .unwrap_or_else(|| "unknown".into());
        let already_recorded = remaining_copies.iter().any(|c| {
            c.lockfile_path == finding.path
                && normalize_ver_str(&c.installed_version) == normalize_ver_str(&installed)
        });
        if !already_recorded {
            remaining_copies.push(RemainingPackagedCopy {
                lockfile_path: finding.path.clone(),
                package_name: finding
                    .package_name
                    .clone()
                    .unwrap_or_else(|| pkg_name.clone()),
                installed_version: installed,
                fixed_version: finding
                    .fixed_version
                    .clone()
                    .or_else(|| fixed_version.clone()),
                packaged_location: None,
                lockfile_line: finding.line,
                dependency_paths: finding
                    .reachability
                    .as_ref()
                    .map(|r| {
                        r.steps
                            .iter()
                            .filter_map(|s| s.symbol.clone())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default(),
                direct_parents: Vec::new(),
            });
        }
    }

    let updated_paths: Vec<String> = updated_paths_set.into_iter().collect();
    let observed_lockfile_digests: BTreeMap<String, String> = current_snapshot
        .lockfiles
        .iter()
        .map(|lf| (lf.rel_path.clone(), lf.lockfile_sha256.clone()))
        .collect();

    let (status, keep_open, summary) = if !remaining_copies.is_empty() {
        let copy_descs: Vec<String> = remaining_copies
            .iter()
            .map(|c| {
                let loc = match c.packaged_location.as_deref() {
                    Some(pkg_loc) if !pkg_loc.is_empty() && pkg_loc != c.lockfile_path => {
                        format!("{} ({pkg_loc})", c.lockfile_path)
                    }
                    _ => c.lockfile_path.clone(),
                };
                let via = c
                    .dependency_paths
                    .first()
                    .map(|p| format!(" via {p}"))
                    .unwrap_or_default();
                format!(
                    "{}@{} at {}{}",
                    c.package_name, c.installed_version, loc, via
                )
            })
            .collect();
        let summary = format!(
            "Keeping {} open: {} vulnerable packaged copy/copies of '{}' remain ({}).",
            original_finding.rule,
            remaining_copies.len(),
            pkg_name,
            copy_descs.join("; ")
        );
        (RemediationStatus::StillOpenPartialFix, true, summary)
    } else if !blocking_reasons.is_empty() {
        let summary = format!(
            "Keeping {} open: clean-build remediation proof incomplete ({}).",
            original_finding.rule,
            blocking_reasons.join(" ")
        );
        (RemediationStatus::StillOpenUnverified, true, summary)
    } else {
        let summary = format!(
            "Verified remediated: {} in '{}' has 0 remaining vulnerable copies on clean dependency graph {} (re-scan {}).",
            original_finding.rule,
            pkg_name,
            &current_snapshot.combined_graph_digest[..12],
            clean_rescan.scan.id
        );
        (RemediationStatus::VerifiedRemediated, false, summary)
    };

    RemediationProof {
        finding_fingerprint: original_finding.fingerprint.clone(),
        rule: original_finding.rule.clone(),
        package_name: pkg_name,
        original_installed_version: original_finding.installed_version.clone(),
        fixed_version,
        status,
        keep_open,
        updated_paths,
        remaining_copies,
        build_proof: CleanBuildProof {
            clean_checkout: effective_clean,
            intended_graph_digest: intended_norm,
            observed_graph_digest: current_snapshot.combined_graph_digest,
            observed_lockfile_digests,
            rescan_id: clean_rescan.scan.id.clone(),
            rescan_complete,
            vuln_scanner_ran,
        },
        blocking_reasons,
        summary,
    }
}

fn canonical_root_key(path: &std::path::Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    resolved
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_owned()
}

/// Evaluate remediation proofs for every vulnerability finding in `baseline_scan`
/// against a `target_scan` on `roots`, keeping partial fixes open and surfacing
/// every remaining packaged copy (OT-18.02).
pub fn verify_scan_remediations(
    roots: &[PathBuf],
    baseline_scan: &ScanDetail,
    baseline_snapshot: Option<&WorkspaceGraphSnapshot>,
    target_scan: &ScanDetail,
    intended_graph_digest: Option<&str>,
    clean_checkout: bool,
) -> Vec<RemediationProof> {
    baseline_scan
        .findings
        .iter()
        .filter(|f| f.check == Check::Vulnerability && f.package_name.is_some())
        .map(|finding| {
            verify_remediation(
                roots,
                finding,
                baseline_snapshot,
                target_scan,
                intended_graph_digest,
                clean_checkout,
            )
        })
        .collect()
}

/// Inspect live workspace lockfiles for a saved scan's vulnerability findings to
/// surface partial remediations (where one dependency path was updated while
/// another packaged copy remains vulnerable, e.g. `service-b`).
///
/// Uses the scan's independently recorded `workspace_graph_digest` (never
/// substituting the live graph as its own intended digest) and prefers
/// baseline-linked `scan.remediation_proofs` when already verified (OT-18.02).
pub fn assess_partial_dependency_remediations(
    roots: &[PathBuf],
    scan: &ScanDetail,
) -> Vec<RemediationProof> {
    if !scan.remediation_proofs.is_empty() {
        return scan.remediation_proofs.clone();
    }
    if roots.is_empty() {
        return Vec::new();
    }
    let snapshot = compute_workspace_graph_digest(roots);
    if snapshot.lockfiles.is_empty() {
        return Vec::new();
    }
    let clean_checkout = !scan.scan.vcs_provenance.is_empty()
        && scan.scan.vcs_provenance.len() >= scan.scan.scanned_roots.len()
        && scan
            .scan
            .vcs_provenance
            .iter()
            .all(|v| v.effective_working_tree_status() == WorkingTreeStatus::Clean);
    let intended_digest = scan.scan.workspace_graph_digest.as_deref();
    let mut seen_pkgs = BTreeSet::new();
    let mut proofs = Vec::new();
    for finding in &scan.findings {
        if finding.check != Check::Vulnerability {
            continue;
        }
        let Some(pkg) = finding.package_name.as_deref() else {
            continue;
        };
        let key = (pkg.to_ascii_lowercase(), finding.rule.to_ascii_lowercase());
        if !seen_pkgs.insert(key) {
            continue;
        }
        let proof = verify_remediation(roots, finding, None, scan, intended_digest, clean_checkout);
        if !proof.remaining_copies.is_empty() || !proof.updated_paths.is_empty() || proof.keep_open
        {
            proofs.push(proof);
        }
    }
    proofs
}

fn finding_matches_vulnerability(orig: &Finding, candidate: &Finding) -> bool {
    if orig.fingerprint == candidate.fingerprint {
        return true;
    }
    let same_pkg = match (&orig.package_name, &candidate.package_name) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => false,
    };
    if !same_pkg {
        return false;
    }
    if orig.rule.eq_ignore_ascii_case(&candidate.rule) {
        return true;
    }
    orig.cve_ids
        .iter()
        .any(|id| candidate.cve_ids.iter().any(|o| o.eq_ignore_ascii_case(id)))
}

fn normalize_ver_str(raw: &str) -> &str {
    raw.trim().strip_prefix('v').unwrap_or(raw.trim())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedVersion {
    nums: Vec<u64>,
    prerelease: Option<String>,
}

fn parse_version(raw: &str) -> Option<ParsedVersion> {
    let s = normalize_ver_str(raw);
    if s.is_empty() {
        return None;
    }
    let without_build = s.split('+').next().unwrap_or(s);
    let (core, prerelease) = match without_build.split_once('-') {
        Some((c, pre)) => (c, Some(pre.to_owned())),
        None => (without_build, None),
    };
    let mut nums = Vec::new();
    for part in core.split('.') {
        let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            return None;
        }
        nums.push(digits.parse::<u64>().ok()?);
    }
    (!nums.is_empty()).then_some(ParsedVersion { nums, prerelease })
}

fn cmp_parsed_version(a: &ParsedVersion, b: &ParsedVersion) -> std::cmp::Ordering {
    let max_len = a.nums.len().max(b.nums.len());
    for i in 0..max_len {
        let av = a.nums.get(i).copied().unwrap_or(0);
        let bv = b.nums.get(i).copied().unwrap_or(0);
        match av.cmp(&bv) {
            std::cmp::Ordering::Equal => continue,
            ord => return ord,
        }
    }
    match (&a.prerelease, &b.prerelease) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(ap), Some(bp)) => ap.cmp(bp),
    }
}

/// Returns `true` when `installed` satisfies the Trivy/advisory `fixed_spec`
/// (supporting single versions and comma-separated multi-branch fixes like
/// `"1.2.4, 2.0.1"`). Fail-safe: unparseable versions return `false`.
pub fn version_is_at_least_fixed(installed: &str, fixed_spec: &str) -> bool {
    let inst_norm = normalize_ver_str(installed);
    let Some(inst) = parse_version(inst_norm) else {
        return fixed_spec
            .split([',', ';'])
            .any(|b| normalize_ver_str(b) == inst_norm && !inst_norm.is_empty());
    };
    let branches: Vec<ParsedVersion> = fixed_spec
        .split([',', ';'])
        .filter_map(|part| {
            let trimmed = part.trim().trim_start_matches(">=");
            parse_version(trimmed)
        })
        .collect();
    if branches.is_empty() {
        return false;
    }
    // If multiple release branches exist, evaluate against the matching major
    // branch (e.g., `1.2.5` against `"1.2.4, 2.0.1"` -> compare with `1.2.4`).
    if branches.len() > 1 {
        let inst_major = inst.nums.first().copied();
        let same_major: Vec<&ParsedVersion> = branches
            .iter()
            .filter(|b| b.nums.first().copied() == inst_major)
            .collect();
        if !same_major.is_empty() {
            return same_major
                .iter()
                .all(|req| cmp_parsed_version(&inst, req) != std::cmp::Ordering::Less);
        }
    }
    // Otherwise require installed >= the lowest fixed version across branches.
    let lowest = branches
        .iter()
        .min_by(|a, b| cmp_parsed_version(a, b))
        .expect("non-empty branches");
    cmp_parsed_version(&inst, lowest) != std::cmp::Ordering::Less
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::{
        EngineNote, EngineRun, EngineVersion, FindingAnnotations, ScanMetrics, ScanMode,
        ScanSummary, ScanTrigger, Severity, VcsProvenance,
    };

    fn make_vuln_finding(
        root: &Path,
        path: &str,
        pkg: &str,
        installed: &str,
        fixed: Option<&str>,
    ) -> Finding {
        Finding {
            sarif_source: None,
            fingerprint: format!("fp-{pkg}-{installed}"),
            engine: "trivy".into(),
            check: Check::Vulnerability,
            severity: Severity::High,
            root: root.to_string_lossy().into_owned(),
            path: path.into(),
            line: Some(15),
            end_line: Some(15),
            rule: "CVE-2021-23337".into(),
            title: format!("Command injection in {pkg}"),
            description: format!("{pkg} {installed} is vulnerable"),
            fix: format!("Upgrade {pkg}"),
            cve_ids: vec!["CVE-2021-23337".into()],
            cwe_ids: vec!["CWE-78".into()],
            package_name: Some(pkg.into()),
            installed_version: Some(installed.into()),
            fixed_version: fixed.map(str::to_owned),
            references: Vec::new(),
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: None,
            suppressions: Vec::new(),
        }
    }

    fn make_rescan(
        id: &str,
        roots: &[PathBuf],
        status: ScanStatus,
        findings: Vec<Finding>,
        trivy_ran: bool,
        dirty: bool,
    ) -> ScanDetail {
        let engines = if trivy_ran {
            vec![EngineRun {
                name: "trivy".into(),
                version: EngineVersion {
                    version: "0.77.0".into(),
                    updated_at: "2026-12-20T00:00:00Z".into(),
                    checked_at: "2026-12-20T00:00:00Z".into(),
                },
                metrics: ScanMetrics::default(),
                mode: ScanMode::Full,
                provenance: None,
            }]
        } else {
            Vec::new()
        };
        ScanDetail {
            scan: ScanSummary {
                id: id.into(),
                status,
                created_at: "2026-12-20T10:00:00Z".into(),
                started_at: Some("2026-12-20T10:00:01Z".into()),
                finished_at: Some("2026-12-20T10:00:05Z".into()),
                engine: None,
                metrics: None,
                error: None,
                count: findings.len() as u32,
                engines,
                trigger: ScanTrigger::Manual,
                skipped: Vec::new(),
                scanned_roots: roots
                    .iter()
                    .map(|r| r.to_string_lossy().into_owned())
                    .collect(),
                truncated: false,
                progress: None,
                vcs_provenance: vec![VcsProvenance {
                    repository_uri: Some("https://github.com/acme/web".into()),
                    revision_id: Some("a".repeat(40)),
                    branch: Some("main".into()),
                    dirty,
                    dirty_status: Some(if dirty {
                        WorkingTreeStatus::Dirty
                    } else {
                        WorkingTreeStatus::Clean
                    }),
                }],
                workspace_graph_digest: None,
                manifest_health: Vec::new(),
                workspaces: Vec::new(),
                installed_packages: None,
            },
            findings,
            annotations: FindingAnnotations::default(),
            progress: None,
            truncated: false,
            by_severity: None,
            finding_count: None,
            remediation_proofs: Vec::new(),
        }
    }

    fn npm_lock_two_paths(ver_a: &str, ver_b: &str) -> String {
        format!(
            r#"{{
  "name": "acme-web",
  "version": "1.0.0",
  "lockfileVersion": 3,
  "packages": {{
    "": {{
      "name": "acme-web",
      "version": "1.0.0",
      "dependencies": {{
        "service-a": "^1.0.0",
        "service-b": "^1.0.0"
      }}
    }},
    "node_modules/service-a": {{
      "version": "1.0.0",
      "dependencies": {{
        "lodash": "{ver_a}"
      }}
    }},
    "node_modules/service-a/node_modules/lodash": {{
      "version": "{ver_a}"
    }},
    "node_modules/service-b": {{
      "version": "1.0.0",
      "dependencies": {{
        "lodash": "{ver_b}"
      }}
    }},
    "node_modules/service-b/node_modules/lodash": {{
      "version": "{ver_b}"
    }}
  }}
}}"#
        )
    }

    /// OT-18.02 verify: Update one of two affected dependency paths.
    /// Keep the issue open and identify the remaining packaged copy.
    #[test]
    fn updating_one_of_two_npm_dependency_paths_keeps_issue_open_and_identifies_remaining_packaged_copy(
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let lock_path = root.join("package-lock.json");

        // Baseline: BOTH service-a and service-b package vulnerable lodash@4.17.20.
        std::fs::write(&lock_path, npm_lock_two_paths("4.17.20", "4.17.20")).unwrap();
        let baseline_snap = compute_workspace_graph_digest(std::slice::from_ref(&root));
        assert_eq!(baseline_snap.all_packaged_copies("lodash").len(), 2);

        let orig = make_vuln_finding(
            &root,
            "package-lock.json",
            "lodash",
            "4.17.20",
            Some("4.17.21"),
        );

        // Developer updates ONLY path 1 (service-a -> lodash@4.17.21), leaving
        // path 2 (service-b -> lodash@4.17.20) untouched.
        std::fs::write(&lock_path, npm_lock_two_paths("4.17.21", "4.17.20")).unwrap();
        let partial_snap = compute_workspace_graph_digest(std::slice::from_ref(&root));
        assert_ne!(
            baseline_snap.combined_graph_digest,
            partial_snap.combined_graph_digest
        );

        // Even if the original finding's fingerprint vanished from the re-scan,
        // remediation proof inspects the full lockfile graph and keeps it OPEN.
        let clean_rescan = make_rescan(
            "rescan-1",
            std::slice::from_ref(&root),
            ScanStatus::Completed,
            Vec::new(),
            true,
            false,
        );
        let proof = verify_remediation(
            std::slice::from_ref(&root),
            &orig,
            Some(&baseline_snap),
            &clean_rescan,
            Some(&partial_snap.combined_graph_digest),
            true,
        );

        assert_eq!(proof.status, RemediationStatus::StillOpenPartialFix);
        assert!(proof.keep_open, "issue MUST stay open when a copy remains");
        assert!(
            !proof.updated_paths.is_empty(),
            "upgraded path must be recorded"
        );
        assert_eq!(proof.remaining_copies.len(), 1);
        let rem = &proof.remaining_copies[0];
        assert_eq!(rem.package_name, "lodash");
        assert_eq!(rem.installed_version, "4.17.20");
        assert_eq!(
            rem.packaged_location.as_deref(),
            Some("node_modules/service-b/node_modules/lodash")
        );
        assert!(rem.lockfile_line.is_some());
        assert!(
            rem.dependency_paths
                .iter()
                .any(|p| p.contains("service-b@1.0.0 -> lodash@4.17.20")),
            "expected service-b chain, got: {:?}",
            rem.dependency_paths
        );
        assert!(proof
            .summary
            .contains("node_modules/service-b/node_modules/lodash"));
    }

    #[test]
    fn updating_both_npm_dependency_paths_with_clean_build_and_rescan_proves_remediation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let lock_path = root.join("package-lock.json");

        std::fs::write(&lock_path, npm_lock_two_paths("4.17.20", "4.17.20")).unwrap();
        let baseline_snap = compute_workspace_graph_digest(std::slice::from_ref(&root));
        let orig = make_vuln_finding(
            &root,
            "package-lock.json",
            "lodash",
            "4.17.20",
            Some("4.17.21"),
        );

        // Now BOTH paths are upgraded to lodash@4.17.21.
        std::fs::write(&lock_path, npm_lock_two_paths("4.17.21", "4.17.21")).unwrap();
        let fixed_snap = compute_workspace_graph_digest(std::slice::from_ref(&root));
        let clean_rescan = make_rescan(
            "rescan-2",
            std::slice::from_ref(&root),
            ScanStatus::Completed,
            Vec::new(),
            true,
            false,
        );

        let proof = verify_remediation(
            std::slice::from_ref(&root),
            &orig,
            Some(&baseline_snap),
            &clean_rescan,
            Some(&fixed_snap.combined_graph_digest),
            true,
        );

        assert_eq!(proof.status, RemediationStatus::VerifiedRemediated);
        assert!(!proof.keep_open);
        assert!(proof.remaining_copies.is_empty());
        assert!(proof.blocking_reasons.is_empty());
        assert_eq!(
            proof.build_proof.observed_graph_digest,
            fixed_snap.combined_graph_digest
        );

        // Missing intended digest MUST keep issue open (OT-18.02).
        let missing_digest = verify_remediation(
            std::slice::from_ref(&root),
            &orig,
            Some(&baseline_snap),
            &clean_rescan,
            None,
            true,
        );
        assert_eq!(
            missing_digest.status,
            RemediationStatus::StillOpenUnverified
        );
        assert!(missing_digest.keep_open);

        // Completed empty scan of an unrelated root MUST keep issue open (OT-18.02).
        let other_dir = tempfile::tempdir().unwrap();
        let unrelated_rescan = make_rescan(
            "rescan-other",
            &[other_dir.path().to_path_buf()],
            ScanStatus::Completed,
            Vec::new(),
            true,
            false,
        );
        let unbound_root = verify_remediation(
            &[root],
            &orig,
            Some(&baseline_snap),
            &unrelated_rescan,
            Some(&fixed_snap.combined_graph_digest),
            true,
        );
        assert_eq!(unbound_root.status, RemediationStatus::StillOpenUnverified);
        assert!(unbound_root.keep_open);
    }

    #[test]
    fn updating_one_of_two_cargo_dependency_paths_keeps_issue_open_and_identifies_remaining_crate()
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let cargo_lock = r#"version = 4

[[package]]
name = "app"
version = "0.1.0"
dependencies = [
 "crate-a",
 "crate-b",
]

[[package]]
name = "crate-a"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = [
 "vulnlib 1.2.1",
]

[[package]]
name = "crate-b"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = [
 "vulnlib 1.2.0",
]

[[package]]
name = "vulnlib"
version = "1.2.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "vulnlib"
version = "1.2.1"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;
        std::fs::write(root.join("Cargo.lock"), cargo_lock).unwrap();
        let snap = compute_workspace_graph_digest(std::slice::from_ref(&root));
        let orig = make_vuln_finding(&root, "Cargo.lock", "vulnlib", "1.2.0", Some("1.2.1"));
        let rescan = make_rescan(
            "rescan-cargo",
            std::slice::from_ref(&root),
            ScanStatus::Completed,
            Vec::new(),
            true,
            false,
        );

        let proof = verify_remediation(
            &[root],
            &orig,
            None,
            &rescan,
            Some(&snap.combined_graph_digest),
            true,
        );

        assert_eq!(proof.status, RemediationStatus::StillOpenPartialFix);
        assert!(proof.keep_open);
        assert_eq!(proof.remaining_copies.len(), 1);
        assert_eq!(proof.remaining_copies[0].installed_version, "1.2.0");
        assert!(proof.remaining_copies[0]
            .dependency_paths
            .iter()
            .any(|p| p.contains("crate-b@1.0.0 -> vulnlib@1.2.0")));
    }

    #[test]
    fn mismatched_intended_graph_digest_or_dirty_build_or_failed_rescan_refuses_remediation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::write(
            root.join("package-lock.json"),
            npm_lock_two_paths("4.17.21", "4.17.21"),
        )
        .unwrap();
        let snap = compute_workspace_graph_digest(std::slice::from_ref(&root));
        let orig = make_vuln_finding(
            &root,
            "package-lock.json",
            "lodash",
            "4.17.20",
            Some("4.17.21"),
        );

        // 1. Wrong intended graph digest
        let clean = make_rescan(
            "r1",
            std::slice::from_ref(&root),
            ScanStatus::Completed,
            Vec::new(),
            true,
            false,
        );
        let bad_digest = verify_remediation(
            std::slice::from_ref(&root),
            &orig,
            None,
            &clean,
            Some(&"0".repeat(64)),
            true,
        );
        assert_eq!(bad_digest.status, RemediationStatus::StillOpenUnverified);
        assert!(bad_digest.keep_open);

        // 2. Dirty checkout
        let dirty = verify_remediation(
            std::slice::from_ref(&root),
            &orig,
            None,
            &clean,
            Some(&snap.combined_graph_digest),
            false,
        );
        assert_eq!(dirty.status, RemediationStatus::StillOpenUnverified);
        assert!(dirty.keep_open);

        // 3. Vulnerability engine failed during re-scan
        let mut failed_trivy = make_rescan(
            "r2",
            std::slice::from_ref(&root),
            ScanStatus::Completed,
            Vec::new(),
            true,
            false,
        );
        failed_trivy.scan.skipped.push(EngineNote {
            engine: "trivy".into(),
            reason: "db unavailable".into(),
            failed: true,
        });
        let failed = verify_remediation(
            &[root],
            &orig,
            None,
            &failed_trivy,
            Some(&snap.combined_graph_digest),
            true,
        );
        assert_eq!(failed.status, RemediationStatus::StillOpenUnverified);
        assert!(failed.keep_open);
    }

    #[test]
    fn version_comparison_handles_semver_prerelease_and_multi_branch_fixed_versions() {
        assert!(version_is_at_least_fixed("4.17.21", "4.17.21"));
        assert!(version_is_at_least_fixed("4.17.22", "4.17.21"));
        assert!(!version_is_at_least_fixed("4.17.20", "4.17.21"));
        assert!(!version_is_at_least_fixed("4.17.21-rc.1", "4.17.21"));
        assert!(version_is_at_least_fixed("v1.2.5", "1.2.4, 2.0.1"));
        assert!(!version_is_at_least_fixed("v1.2.3", "1.2.4, 2.0.1"));
        assert!(version_is_at_least_fixed("2.0.1", "1.2.4, 2.0.1"));
        assert!(!version_is_at_least_fixed("2.0.0", "1.2.4, 2.0.1"));
    }
}
