//! Development packages in pnpm lockfiles.
//!
//! Trivy leaves them out and has no option to bring them back. A project that scans its tests
//! wants them, so every package the lockfile names is written to an npm lockfile in the scan's
//! scratch folder, Trivy reads that, and its findings go back to the pnpm lockfile.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use otto_core::{Error, Result};
use serde_json::{json, Map, Value};

use crate::sca_graph::{safe_read_contained_lockfile, LockfileEcosystem, LockfileGraph};
use crate::{Check, Finding, ScanSettings};

const LOCKFILE: &str = "package-lock.json";

pub(crate) struct Staged {
    pub(crate) dir: PathBuf,
    /// The pnpm lockfile behind the folder of the same number.
    paths: Vec<String>,
}

/// Writes one npm lockfile per pnpm lockfile below `dir`. `None` when there is nothing to scan.
pub(crate) fn stage(root: &Path, settings: &ScanSettings, dir: &Path) -> Result<Option<Staged>> {
    if !settings.include_tests || !settings.checks.contains(&Check::Vulnerability) {
        return Ok(None);
    }
    let Ok(root_canon) = std::fs::canonicalize(root) else {
        return Ok(None);
    };
    let failed = |e: std::io::Error| Error::Internal(format!("pnpm lockfile staging: {e}"));
    let mut paths = Vec::new();
    for (path, kind) in crate::cve_packages::lockfiles(root, settings) {
        if kind != LockfileEcosystem::Pnpm {
            continue;
        }
        let Some(content) = safe_read_contained_lockfile(&root_canon, &root.join(&path)) else {
            continue;
        };
        let lock = npm_lockfile(&LockfileGraph::parse_pnpm_lock_yaml(&path, &content));
        let folder = dir.join(paths.len().to_string());
        std::fs::create_dir_all(&folder).map_err(failed)?;
        std::fs::write(folder.join(LOCKFILE), lock.to_string()).map_err(failed)?;
        paths.push(path);
    }
    Ok((!paths.is_empty()).then(|| Staged {
        dir: dir.to_path_buf(),
        paths,
    }))
}

fn npm_lockfile(graph: &LockfileGraph) -> Value {
    let mut packages = Map::new();
    packages.insert(String::new(), json!({ "name": "pnpm" }));
    let released = |v: &str| v.starts_with(|c: char| c.is_ascii_digit());
    for node in graph
        .nodes
        .iter()
        .filter(|n| !n.is_root && released(&n.version))
    {
        // One parent per package keeps two versions of one name apart.
        packages.insert(
            format!("node_modules/p{}/node_modules/{}", node.id, node.name),
            json!({ "version": node.version }),
        );
    }
    json!({ "name": "pnpm", "lockfileVersion": 3, "requires": true, "packages": packages })
}

/// Adds what Trivy found in the staged lockfiles and did not already report itself.
pub(crate) fn merge(
    staged: &Staged,
    report: &[u8],
    root: &Path,
    findings: &mut Vec<Finding>,
) -> Result<()> {
    let mut report: Value = serde_json::from_slice(report)
        .map_err(|_| Error::internal_public("Trivy returned an unreadable report."))?;
    // Named after the real lockfile first, so a finding has the identity it would have had there.
    for target in report["Results"].as_array_mut().into_iter().flatten() {
        let path = target["Target"]
            .as_str()
            .and_then(|t| {
                t.strip_suffix(LOCKFILE)?
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
            })
            .and_then(|number| staged.paths.get(number.parse::<usize>().ok()?));
        target["Target"] = json!(path.map_or("", String::as_str));
    }
    let data = crate::store::encode(&report)?;
    let key = |f: &Finding| {
        (
            f.path.clone(),
            f.rule.clone(),
            f.package_name.clone(),
            f.installed_version.clone(),
        )
    };
    let mut known: HashSet<_> = findings.iter().map(key).collect();
    for finding in crate::report::parse_report(data.as_ref(), root)? {
        if known.insert(key(&finding)) {
            findings.push(finding);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCK: &str = "lockfileVersion: '9.0'

importers:

  .:
    dependencies:
      left:
        specifier: ^1.0.0
        version: 1.0.0
    devDependencies:
      braces:
        specifier: ^3.0.0
        version: 3.0.2

packages:

  left@1.0.0:
    resolution: {integrity: sha512-a}

  braces@3.0.2:
    resolution: {integrity: sha512-b}

  braces@2.3.0:
    resolution: {integrity: sha512-c}

snapshots:

  left@1.0.0: {}

  braces@3.0.2: {}

  braces@2.3.0: {}
";

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("web")).unwrap();
        std::fs::write(dir.path().join("web/pnpm-lock.yaml"), LOCK).unwrap();
        dir
    }

    #[test]
    fn development_packages_of_pnpm_lockfiles_are_scanned_as_an_npm_lockfile() {
        let (dir, out) = (project(), tempfile::tempdir().unwrap());
        let staged = stage(dir.path(), &ScanSettings::default(), out.path())
            .unwrap()
            .unwrap();
        let lock: Value =
            serde_json::from_slice(&std::fs::read(staged.dir.join("0/package-lock.json")).unwrap())
                .unwrap();
        let mut packages: Vec<_> = lock["packages"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(path, _)| !path.is_empty())
            .map(|(path, p)| {
                let name = path.rsplit("node_modules/").next().unwrap();
                format!("{name}@{}", p["version"].as_str().unwrap())
            })
            .collect();
        packages.sort();
        assert_eq!(packages, ["braces@2.3.0", "braces@3.0.2", "left@1.0.0"]);

        let production = ScanSettings {
            include_tests: false,
            ..ScanSettings::default()
        };
        assert!(stage(dir.path(), &production, out.path())
            .unwrap()
            .is_none());
    }

    #[test]
    fn staged_findings_point_at_the_pnpm_lockfile_and_are_added_once() {
        let (dir, out) = (project(), tempfile::tempdir().unwrap());
        let staged = stage(dir.path(), &ScanSettings::default(), out.path())
            .unwrap()
            .unwrap();
        let report = |target: &str| {
            json!({ "Results": [{ "Target": target, "Vulnerabilities": [{
                "VulnerabilityID": "CVE-2024-4068", "PkgName": "braces",
                "InstalledVersion": "3.0.2", "FixedVersion": "3.0.3", "Severity": "HIGH",
                "Title": "braces" }] }] })
            .to_string()
        };
        let (staged_report, own) = (report("0/package-lock.json"), report("web/pnpm-lock.yaml"));
        let mut findings = Vec::new();
        merge(&staged, staged_report.as_bytes(), dir.path(), &mut findings).unwrap();
        merge(&staged, staged_report.as_bytes(), dir.path(), &mut findings).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].path, "web/pnpm-lock.yaml");
        // The same finding Trivy would make itself.
        let direct = crate::report::parse_report(own.as_bytes(), dir.path()).unwrap();
        assert_eq!(findings[0].fingerprint, direct[0].fingerprint);
        // A folder that was never staged is dropped.
        let other = report("7/package-lock.json");
        merge(&staged, other.as_bytes(), dir.path(), &mut findings).unwrap();
        assert_eq!(findings.len(), 1);
    }
}
