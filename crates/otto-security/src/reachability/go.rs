//! Match existing govulncheck diagnostics to the precise Go SCA dependency
//! (across Trivy, OSV-Scanner, Grype, and govulncheck, including nested
//! monorepo `**/go.mod` modules).
//! Never infer absence from an OSV catalogue entry, incomplete output, a
//! different module version, an unrelated sibling module, or a package-level scan.
use super::MAX_STEPS;
use crate::{Check, Finding, FindingRelevance, ReachState, ReachStep, Reachability, Severity};
use serde_json::Value;
use std::{collections::HashMap, path::Path, sync::Arc};

#[derive(Default)]
pub(crate) struct GovulncheckReport {
    pub complete: bool,
    // Advisory aliases share one trace. Index by ID first, never scan every
    // advisory for every installed package.
    by_id: HashMap<String, HashMap<String, Versions>>,
}

#[derive(Default)]
struct Versions {
    exact: HashMap<String, Arc<Reachability>>,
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
            valid &=
                !configured && config["scan_level"] == "symbol" && config["scan_mode"] == "source";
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
            if ids.iter().any(|s| s.len() > 128) || aliases.insert(normalized(id), ids).is_some() {
                valid = false;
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
                matches.push((
                    normalized(id),
                    module.to_owned(),
                    installed.map(str::to_owned),
                    Arc::new(reach),
                ));
            }
        } else if !v["progress"].is_object() && !v["sbom"].is_object() {
            valid = false;
        }
    }
    report.complete = configured && valid;
    if !report.complete {
        return report;
    }
    let mut remaining = 250_000usize;
    for (id, module, installed, reach) in matches {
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
                let current = versions
                    .exact
                    .entry(v.clone())
                    .or_insert_with(|| reach.clone());
                if current.state != ReachState::Called {
                    *current = reach.clone();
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

fn is_supported_go_sca_engine(engine: &str) -> bool {
    matches!(
        engine.trim().to_ascii_lowercase().as_str(),
        "trivy" | "osv-scanner" | "osv" | "grype" | "govulncheck"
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
        for key in std::iter::once(&f.rule).chain(&f.cve_ids) {
            let Some(versions) = report.by_id.get(&normalized(key)).and_then(|m| m.get(pkg)) else {
                continue;
            };
            if let Some(ev) = versions.unversioned_call.as_deref() {
                called = Some(ev);
            }
            if let Some(ev) = installed.and_then(|v| versions.exact.get(v)) {
                if ev.state == ReachState::Called {
                    called = Some(ev.as_ref());
                } else {
                    no_call = Some(ev.as_ref());
                }
            }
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
            f.mitigation_reason = Some(NO_CALL_REASON.into());
            lowered += 1;
        }
    }
    lowered
}
