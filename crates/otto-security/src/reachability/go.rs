//! Match existing govulncheck diagnostics to the precise Go SCA dependency
//! (across Trivy, OSV-Scanner, Grype, and govulncheck, including nested
//! monorepo `**/go.mod` modules).
//! Never infer absence from an OSV catalogue entry, incomplete output, a
//! different module version, an unrelated sibling module, or a package-level scan.
use super::MAX_STEPS;
use crate::report::text;
use crate::{Check, Finding, FindingRelevance, ReachState, ReachStep, Reachability, Severity};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::Path, sync::Arc};

struct Advisory {
    ids: Vec<String>,
    summary: String,
    details: String,
    references: Vec<String>,
}

/// A vulnerable package that is compiled into the build.
struct InBuild {
    advisory: String,
    module: String,
    version: String,
    fixed: Option<String>,
    reach: Arc<Reachability>,
}

#[derive(Default)]
pub(crate) struct GovulncheckReport {
    pub complete: bool,
    /// True when produced by `govulncheck -scan=package`: proves package-import reachability
    /// (so unimported vulnerable packages are soundly `Unreachable`), without symbol call-graph
    /// checks (so imported packages keep full severity and are never marked `NoCallFound`).
    package_only: bool,
    advisories: HashMap<String, Advisory>,
    in_build: Vec<InBuild>,
    /// Module-level Go VulnDB matches collected when `govulncheck ./...` could not
    /// build the module. Kept separate from `in_build` so `complete` stays `false`
    /// (preventing any severity demotion) while still reporting missed Go advisories.
    fallback_hits: Vec<InBuild>,
    // Advisory aliases share one trace. Index by ID first, never scan every
    // advisory for every installed package.
    by_id: HashMap<String, HashMap<String, Versions>>,
}

impl GovulncheckReport {
    pub(crate) fn from_vulndb_fallback(matches: &[crate::govulndb::GoVulnMatch]) -> Self {
        let mut report = Self::default();
        let dep_only = Arc::new(Reachability {
            state: ReachState::DependencyOnly,
            truncated: false,
            steps: Vec::new(),
        });
        for m in matches {
            let id = normalized(&m.id);
            if id.is_empty() {
                continue;
            }
            report
                .advisories
                .entry(id.clone())
                .or_insert_with(|| Advisory {
                    ids: m.aliases.iter().map(|a| normalized(a)).collect(),
                    summary: m.summary.clone(),
                    details: m.details.clone(),
                    references: m.references.clone(),
                });
            report.fallback_hits.push(InBuild {
                advisory: id,
                module: m.module.clone(),
                version: m.version.clone(),
                fixed: m.fixed.clone(),
                reach: Arc::clone(&dep_only),
            });
        }
        report
    }
}

struct Evidence {
    reach: Arc<Reachability>,
    /// The vulnerable package is compiled into this build, called or not. A module can be
    /// required without any of its vulnerable packages being imported.
    in_build: bool,
}

#[derive(Default)]
struct Versions {
    exact: HashMap<String, Evidence>,
    unversioned_call: Option<Arc<Reachability>>,
}

fn normalized(id: &str) -> String {
    id.trim().to_ascii_uppercase()
}
fn version(s: &str) -> &str {
    s.strip_prefix('v').unwrap_or(s)
}

fn frame(frame: &Value) -> Option<ReachStep> {
    let function = frame["function"].as_str()?.trim();
    if function.is_empty() {
        return None;
    }
    let symbol = ["package", "receiver", "function"]
        .iter()
        .filter_map(|key| frame[key].as_str())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(".");
    if symbol.len() > 240 || symbol.chars().any(char::is_control) {
        return None;
    }
    // Go positions can be absolute, cache-relative, or relative to a different
    // module. Don't turn them into unsafe or misleading workspace links.
    Some(ReachStep {
        root_index: None,
        symbol: Some(symbol),
        path: None,
        line: None,
    })
}

pub(crate) fn parse_govulncheck_stream(bytes: &[u8]) -> GovulncheckReport {
    let mut report = GovulncheckReport::default();
    let mut aliases = HashMap::new();
    let mut matches = Vec::new();
    let mut valid = true;
    let mut configured = false;
    for item in serde_json::Deserializer::from_slice(bytes).into_iter::<Value>() {
        let Ok(v) = item else {
            return GovulncheckReport::default();
        };
        // Each JSON object is one event. A second field could hide an error
        // or a call and invalidate negative evidence for the entire build.
        if !v.as_object().is_some_and(|object| object.len() == 1) {
            return GovulncheckReport::default();
        }
        if let Some(config) = v.get("config") {
            let level = config["scan_level"].as_str();
            let supported_level = matches!(level, Some("symbol" | "package"));
            valid &= !configured && supported_level && config["scan_mode"] == "source";
            if level == Some("package") {
                report.package_only = true;
            }
            configured = true;
        } else if let Some(osv) = v.get("osv") {
            let Some(id) = osv["id"]
                .as_str()
                .filter(|s| !s.trim().is_empty() && s.len() <= 128)
            else {
                valid = false;
                continue;
            };
            if osv.get("aliases").is_some_and(|a| {
                !a.as_array().is_some_and(|ids| {
                    ids.iter()
                        .all(|id| id.as_str().is_some_and(|id| !id.trim().is_empty()))
                })
            }) {
                return GovulncheckReport::default();
            }
            let ids: Vec<_> = osv["aliases"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(normalized)
                .filter(|s| !s.is_empty())
                .collect();
            if ids.iter().any(|s| s.len() > 128) {
                valid = false;
            }
            report
                .advisories
                .entry(normalized(id))
                .or_insert_with(|| Advisory {
                    ids: Vec::new(),
                    summary: text(osv["summary"].as_str().unwrap_or_default(), 240),
                    details: text(osv["details"].as_str().unwrap_or_default(), 600),
                    references: Vec::new(),
                });
            // An advisory about the standard library and a module is listed once for each.
            let known: &mut Vec<String> = aliases.entry(normalized(id)).or_default();
            for alias in ids {
                if !known.contains(&alias) {
                    known.push(alias);
                }
            }
        } else if let Some(finding) = v.get("finding") {
            let (Some(id), Some(trace)) = (finding["osv"].as_str(), finding["trace"].as_array())
            else {
                valid = false;
                continue;
            };
            if trace.iter().any(|frame| {
                !frame.is_object() || frame.get("version").is_some_and(|v| !v.is_string())
            }) {
                return GovulncheckReport::default();
            }
            let Some(first) = trace.first() else {
                valid = false;
                continue;
            };
            let Some(module) = first["module"]
                .as_str()
                .filter(|m| !m.is_empty() && m.len() <= 512)
            else {
                valid = false;
                continue;
            };
            let called = first["function"]
                .as_str()
                .is_some_and(|f| !f.trim().is_empty());
            if !called && (trace.len() != 1 || first.get("function").is_some()) {
                valid = false;
                continue;
            }
            let steps: Vec<_> = trace
                .iter()
                .take(MAX_STEPS)
                .rev()
                .filter_map(frame)
                .collect();
            let reach = Reachability {
                state: if called {
                    ReachState::Called
                } else if report.package_only {
                    ReachState::DependencyOnly
                } else {
                    ReachState::NoCallFound
                },
                truncated: called && steps.len() < trace.len(),
                steps,
            };
            let installed = first["version"]
                .as_str()
                .map(version)
                .filter(|s| !s.is_empty());
            if id.trim().is_empty() || id.len() > 128 || installed.is_some_and(|v| v.len() > 256) {
                valid = false;
                continue;
            }
            if called || installed.is_some() {
                let in_build = called || first.get("package").is_some();
                if let Some(version) = first["version"].as_str().filter(|_| in_build) {
                    report.in_build.push(InBuild {
                        advisory: normalized(id),
                        module: module.to_owned(),
                        version: version.to_owned(),
                        fixed: finding["fixed_version"].as_str().map(str::to_owned),
                        reach: Arc::new(reach.clone()),
                    });
                }
                matches.push((
                    normalized(id),
                    module.to_owned(),
                    installed.map(str::to_owned),
                    Arc::new(reach),
                    in_build,
                ));
            }
        } else if !["progress", "sbom", "SBOM"]
            .iter()
            .any(|event| v[*event].is_object())
        {
            valid = false;
        }
    }
    report.complete = configured && valid;
    if !report.complete {
        return report;
    }
    for (id, advisory) in &mut report.advisories {
        advisory.ids = aliases.get(id).cloned().unwrap_or_default();
    }
    let mut remaining = 250_000usize;
    for (id, module, installed, reach, in_build) in matches {
        for key in std::iter::once(&id).chain(aliases.get(&id).into_iter().flatten()) {
            // Bound alias expansion for large or malformed scanner output.
            if remaining == 0 {
                return GovulncheckReport::default();
            }
            remaining -= 1;
            let versions = report
                .by_id
                .entry(key.clone())
                .or_default()
                .entry(module.clone())
                .or_default();
            if let Some(v) = &installed {
                let current = versions.exact.entry(v.clone()).or_insert_with(|| Evidence {
                    reach: reach.clone(),
                    in_build,
                });
                current.in_build |= in_build;
                if current.reach.state != ReachState::Called {
                    current.reach = reach.clone();
                }
            } else {
                versions.unversioned_call = Some(reach.clone());
            }
        }
    }
    report
}

const NO_CALL_REASON: &str =
    "govulncheck found no call in this build. Other build tags or dynamic dispatch may differ.";

const NOT_IN_BUILD_REASON: &str =
    "govulncheck found that this build doesn't import the vulnerable package. Other build tags or platforms may differ.";

fn is_supported_go_sca_engine(engine: &str) -> bool {
    matches!(
        engine.trim().to_ascii_lowercase().as_str(),
        "trivy" | "otto-advisories" | "osv-scanner" | "osv" | "grype" | "govulncheck"
    )
}

fn module_rel_prefix(root: &Path, module_dir: &Path) -> Option<String> {
    if module_dir == root {
        return Some(String::new());
    }
    if let Ok(rel) = module_dir.strip_prefix(root) {
        return Some(crate::consensus::normalize_path(&rel.to_string_lossy()));
    }
    let root_norm = crate::consensus::normalize_root(&root.to_string_lossy());
    let mod_norm = crate::consensus::normalize_root(&module_dir.to_string_lossy());
    if mod_norm == root_norm {
        return Some(String::new());
    }
    let prefix = format!("{root_norm}/");
    mod_norm
        .strip_prefix(&prefix)
        .map(crate::consensus::normalize_path)
}

fn finding_matches_go_module_manifest(finding_path: &str, mod_rel: &str) -> bool {
    let norm = crate::consensus::normalize_path(finding_path);
    if mod_rel.is_empty() {
        matches!(norm.as_str(), "go.mod" | "go.sum")
    } else {
        let Some(rest) = norm.strip_prefix(mod_rel).and_then(|s| s.strip_prefix('/')) else {
            return false;
        };
        matches!(rest, "go.mod" | "go.sum")
    }
}

#[cfg(test)]
pub(crate) fn apply_govulncheck_reachability(
    findings: &mut [Finding],
    root: &Path,
    report: &GovulncheckReport,
) -> usize {
    apply_govulncheck_reachability_for_module(findings, root, root, report)
}

pub(crate) fn apply_govulncheck_reachability_for_module(
    findings: &mut [Finding],
    root: &Path,
    module_dir: &Path,
    report: &GovulncheckReport,
) -> usize {
    if !report.complete {
        return 0;
    }
    let Some(mod_rel) = module_rel_prefix(root, module_dir) else {
        return 0;
    };
    let root_norm = crate::consensus::normalize_root(&root.to_string_lossy());
    let mut lowered = 0;
    for f in findings {
        if !is_supported_go_sca_engine(&f.engine)
            || f.check != Check::Vulnerability
            || crate::consensus::normalize_root(&f.root) != root_norm
            || !finding_matches_go_module_manifest(&f.path, &mod_rel)
            || f.relevance == Some(FindingRelevance::RuntimeMitigated)
        {
            continue;
        }
        let Some(pkg) = f.package_name.as_deref() else {
            continue;
        };
        let installed = f
            .installed_version
            .as_deref()
            .map(version)
            .filter(|v| !v.is_empty());
        let mut no_call = None;
        let mut called = None;
        let mut in_build = false;
        for key in std::iter::once(&f.rule).chain(&f.cve_ids) {
            let Some(versions) = report.by_id.get(&normalized(key)).and_then(|m| m.get(pkg)) else {
                continue;
            };
            if let Some(ev) = versions.unversioned_call.as_deref() {
                called = Some(ev);
            }
            if let Some(ev) = installed.and_then(|v| versions.exact.get(v)) {
                if ev.reach.state == ReachState::Called {
                    called = Some(ev.reach.as_ref());
                } else {
                    no_call = Some(ev.reach.as_ref());
                }
                in_build |= ev.in_build;
            }
        }
        if (called.is_some() || in_build) && f.relevance == Some(FindingRelevance::Unreachable) {
            f.relevance = Some(FindingRelevance::Applicable);
            if f.original_severity.is_some() {
                f.mitigation_reason = Some(NO_CALL_REASON.into());
            } else {
                f.mitigation_reason = None;
            }
        }
        if report.package_only {
            // Package-level scan proves import-graph reachability without symbol call graphs:
            // unimported vulnerable packages are soundly `Unreachable` (never lowering severity
            // or fabricating `NoCallFound`), while imported packages stay `Applicable`.
            if no_call.is_some()
                && !in_build
                && called.is_none()
                && f.reachability
                    .as_ref()
                    .is_none_or(|r| r.state != ReachState::Called)
                && matches!(f.relevance, None | Some(FindingRelevance::Applicable))
            {
                f.relevance = Some(FindingRelevance::Unreachable);
                f.mitigation_reason = Some(NOT_IN_BUILD_REASON.into());
            }
            continue;
        }
        if let Some(reach) = called {
            // Reprocessing a saved row must undo only our own prior reduction.
            if f.reachability
                .as_ref()
                .is_some_and(|r| r.state == ReachState::NoCallFound)
                && f.mitigation_reason.as_deref() == Some(NO_CALL_REASON)
            {
                if let Some(original) = f.original_severity.take() {
                    f.severity = original;
                    f.mitigation_reason = None;
                }
            }
            f.reachability = Some(reach.clone());
        } else if let Some(reach) = no_call {
            // Never let a subsequent no-call report overwrite a confirmed Called reachability.
            if f.reachability
                .as_ref()
                .is_some_and(|r| r.state == ReachState::Called)
            {
                continue;
            }
            f.reachability = Some(reach.clone());
            let reason = if in_build {
                NO_CALL_REASON
            } else {
                NOT_IN_BUILD_REASON
            };
            if !in_build && matches!(f.relevance, None | Some(FindingRelevance::Applicable)) {
                f.relevance = Some(FindingRelevance::Unreachable);
                f.mitigation_reason = Some(reason.into());
            }
            if f.original_severity.is_some() {
                continue;
            }
            let priority = match f.severity {
                Severity::Critical => Severity::High,
                Severity::High => Severity::Medium,
                Severity::Medium => Severity::Low,
                _ => continue,
            };
            f.original_severity = Some(f.severity);
            f.severity = priority;
            f.mitigation_reason = Some(reason.into());
            lowered += 1;
        }
    }
    lowered
}

/// Reports the vulnerable packages of this build that no other scanner reported. Their
/// advisories name a package inside a module, which a lookup by module name can't match.
pub(crate) fn add_govulncheck_findings(
    findings: &mut Vec<Finding>,
    root: &Path,
    module_dir: &Path,
    report: &GovulncheckReport,
) -> usize {
    let source_hits: &[InBuild] = if report.complete {
        &report.in_build
    } else if !report.fallback_hits.is_empty() {
        &report.fallback_hits
    } else {
        return 0;
    };
    let Some(mod_rel) = module_rel_prefix(root, module_dir) else {
        return 0;
    };
    let root = crate::consensus::normalize_root(&root.to_string_lossy());
    let path = if mod_rel.is_empty() {
        "go.mod".to_owned()
    } else {
        format!("{mod_rel}/go.mod")
    };
    let before = findings.len();
    // A call first: it is the stronger evidence for the same advisory.
    let mut in_build: Vec<&InBuild> = source_hits.iter().collect();
    in_build.sort_by_key(|hit| hit.reach.state != ReachState::Called);
    for hit in in_build {
        // Vulnerabilities of the Go toolchain on this machine aren't dependencies.
        if matches!(hit.module.as_str(), "stdlib" | "toolchain") {
            continue;
        }
        let Some(advisory) = report.advisories.get(&hit.advisory) else {
            continue;
        };
        let known = |id: &String| {
            let id = normalized(id);
            id == hit.advisory || advisory.ids.contains(&id)
        };
        if findings.iter().any(|f| {
            f.check == Check::Vulnerability
                && f.package_name.as_deref() == Some(hit.module.as_str())
                && finding_matches_go_module_manifest(&f.path, &mod_rel)
                && crate::consensus::normalize_root(&f.root) == root
                && std::iter::once(&f.rule).chain(&f.cve_ids).any(known)
        }) {
            continue;
        }
        let mut cve_ids: Vec<String> = Vec::new();
        let (cves, others): (Vec<&String>, Vec<&String>) =
            advisory.ids.iter().partition(|id| id.starts_with("CVE-"));
        crate::report::merge_advisory_ids(
            &mut cve_ids,
            cves.into_iter()
                .chain(others)
                .chain([&hit.advisory])
                .map(String::as_str),
        );
        let rule = cve_ids.first().unwrap_or(&hit.advisory).clone();
        let identity = format!(
            "{root}\0{path}\0{:?}\0{rule}\0{}\0{:?}",
            Check::Vulnerability,
            hit.module,
            None::<u64>
        );
        let fixed = hit.fixed.as_deref().map(|v| version(v).to_owned());
        findings.push(Finding {
            sarif_source: None,
            fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
            engine: "govulncheck".into(),
            check: Check::Vulnerability,
            // The Go vulnerability database doesn't rate severity.
            severity: Severity::Medium,
            root: root.clone(),
            path: path.clone(),
            line: None,
            end_line: None,
            title: if advisory.summary.is_empty() {
                rule.clone()
            } else {
                advisory.summary.clone()
            },
            rule,
            description: format!("{} {}. {}", hit.module, hit.version, advisory.details),
            fix: match &fixed {
                Some(fixed) => format!("Update {} to {fixed}.", hit.module),
                None => {
                    "Check for a patched version, a mitigation, or a replacement dependency.".into()
                }
            },
            cve_ids,
            cwe_ids: Vec::new(),
            package_name: Some(hit.module.clone()),
            installed_version: Some(hit.version.clone()),
            fixed_version: fixed,
            references: if advisory.references.is_empty() {
                vec![format!("https://pkg.go.dev/vuln/{}", hit.advisory)]
            } else {
                advisory.references.clone()
            },
            original_severity: None,
            relevance: Some(FindingRelevance::Applicable),
            mitigation_reason: None,
            reachability: Some(hit.reach.as_ref().clone()),
            suppressions: Vec::new(),
        });
    }
    findings.len() - before
}
