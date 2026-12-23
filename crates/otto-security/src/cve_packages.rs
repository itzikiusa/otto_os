//! Dependency vulnerabilities that CVE records name directly.
//!
//! Trivy's database links a CVE to an npm, PyPI, crates.io or Go package only once an
//! advisory for it has been reviewed, which can take months. Many CVE records already name
//! the package and its affected versions; `scripts/build-cve-packages.py` collects those into
//! a small bundled file. It is matched against the project's lockfiles here, offline, so no
//! dependency list ever leaves the machine.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::engine::BASE_EXCLUDED_DIRS;
use crate::report::merge_advisory_ids;
use crate::sca_graph::{
    lockfile_kind_for_name, normalize_pep503, safe_read_contained_lockfile, LockfileEcosystem,
    LockfileGraph,
};
use crate::{Check, Finding, ReachState, Reachability, ScanSettings, Severity};

pub(crate) const ENGINE_NAME: &str = "otto-advisories";

const DATA: &[u8] = include_bytes!("../data/cve-packages.json.gz");
const MAX_DATA_BYTES: u64 = 64 * 1024 * 1024;
const MAX_LOCKFILES_PER_ROOT: usize = 256;
const MAX_DEPTH: usize = 12;

#[derive(Debug, Clone, Deserialize)]
struct Advisory {
    id: String,
    eco: String,
    pkg: String,
    /// `[low, high, high is affected]`
    ranges: Vec<(String, String, bool)>,
    sev: char,
    cwe: Vec<String>,
    alias: Vec<String>,
    title: String,
    text: String,
}

type Index = HashMap<(String, String), Vec<Advisory>>;

fn index(rows: Vec<Advisory>) -> Index {
    let mut by_package = Index::new();
    for row in rows {
        let key = (row.eco.clone(), package_key(&row.eco, &row.pkg));
        by_package.entry(key).or_default().push(row);
    }
    by_package
}

fn bundled() -> &'static Index {
    static INDEX: OnceLock<Index> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut json = Vec::new();
        let read = flate2::read::GzDecoder::new(DATA)
            .take(MAX_DATA_BYTES)
            .read_to_end(&mut json);
        match read
            .map_err(|e| e.to_string())
            .and_then(|_| serde_json::from_slice::<Vec<Advisory>>(&json).map_err(|e| e.to_string()))
        {
            Ok(rows) => index(rows),
            Err(error) => {
                tracing::error!(%error, "bundled CVE package data is unreadable");
                Index::new()
            }
        }
    })
}

fn package_key(eco: &str, name: &str) -> String {
    match eco {
        "pypi" => normalize_pep503(name),
        "cargo" => name.to_ascii_lowercase().replace('_', "-"),
        _ => name.to_ascii_lowercase(),
    }
}

fn eco_of(kind: LockfileEcosystem) -> &'static str {
    match kind {
        LockfileEcosystem::Cargo => "cargo",
        LockfileEcosystem::Npm | LockfileEcosystem::Pnpm | LockfileEcosystem::Yarn => "npm",
        LockfileEcosystem::Go => "go",
        LockfileEcosystem::Python => "pypi",
    }
}

/// A release number as SemVer orders it. `None` for anything else (a git revision, a Go
/// pseudo-version, a PEP 440 `rc1`), which is never guessed at.
#[derive(Debug, PartialEq, Eq)]
struct Version {
    numbers: [u64; 4],
    pre: Option<String>,
}

fn parse_version(raw: &str) -> Option<Version> {
    let raw = raw.trim();
    let raw = raw.strip_prefix('v').unwrap_or(raw);
    let raw = raw.split('+').next()?;
    let (release, pre) = match raw.split_once('-') {
        Some((release, pre)) => (release, Some(pre.to_owned())),
        None => (raw, None),
    };
    // `v0.0.0-20240102150405-abcdef123456` names a commit, not a release.
    if pre.as_deref().is_some_and(|p| {
        p.split(['.', '-'])
            .any(|part| part.len() == 14 && part.bytes().all(|b| b.is_ascii_digit()))
    }) {
        return None;
    }
    let mut numbers = [0u64; 4];
    for (i, part) in release.split('.').enumerate() {
        *numbers.get_mut(i)? = part.parse().ok()?;
    }
    Some(Version { numbers, pre })
}

fn compare_pre(a: &str, b: &str) -> Ordering {
    let (mut left, mut right) = (a.split('.'), b.split('.'));
    loop {
        let order = match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(x), Some(y)) => match (x.parse::<u64>(), y.parse::<u64>()) {
                (Ok(x), Ok(y)) => x.cmp(&y),
                (Ok(_), Err(_)) => Ordering::Less,
                (Err(_), Ok(_)) => Ordering::Greater,
                _ => x.cmp(y),
            },
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

fn compare(a: &Version, b: &Version) -> Ordering {
    a.numbers
        .cmp(&b.numbers)
        .then_with(|| match (&a.pre, &b.pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(x), Some(y)) => compare_pre(x, y),
        })
}

impl Advisory {
    /// The affected range `version` falls in.
    fn affected_range(&self, version: &Version) -> Option<&(String, String, bool)> {
        self.ranges.iter().find(|(low, high, inclusive)| {
            let (Some(low_v), Some(high_v)) = (parse_version(low), parse_version(high)) else {
                return false;
            };
            // A lower bound of 0 means "every earlier version", pre-releases included.
            let from_start = low_v.numbers == [0; 4] && low_v.pre.is_none();
            (from_start || compare(version, &low_v) != Ordering::Less)
                && match compare(version, &high_v) {
                    Ordering::Less => true,
                    Ordering::Equal => *inclusive,
                    Ordering::Greater => false,
                }
        })
    }

    fn severity(&self) -> Severity {
        match self.sev {
            'c' => Severity::Critical,
            'h' => Severity::High,
            'm' => Severity::Medium,
            'l' => Severity::Low,
            _ => Severity::Unknown,
        }
    }

    fn is_known_by(&self, id: &str) -> bool {
        self.id.eq_ignore_ascii_case(id) || self.alias.iter().any(|a| a.eq_ignore_ascii_case(id))
    }
}

/// Lockfiles under `root`, relative to it, with the folders and patterns Trivy skips.
pub(crate) fn lockfiles(root: &Path, settings: &ScanSettings) -> Vec<(String, LockfileEcosystem)> {
    let excludes =
        crate::incremental::exclude_globs_for_patterns(&settings.effective_excludes_for_root(root))
            .ok();
    let mut found = Vec::new();
    let walk = ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .follow_links(false)
        .max_depth(Some(MAX_DEPTH))
        .filter_entry(|entry| {
            entry.depth() == 0
                || !entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| BASE_EXCLUDED_DIRS.contains(&name))
        })
        .build();
    for entry in walk.flatten() {
        if found.len() >= MAX_LOCKFILES_PER_ROOT {
            break;
        }
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Some(kind) = entry.file_name().to_str().and_then(lockfile_kind_for_name) else {
            continue;
        };
        // go.sum lists every version ever considered, not the ones that are built.
        if entry.file_name().eq_ignore_ascii_case("go.sum") {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else {
            continue;
        };
        if excludes.as_ref().is_some_and(|set| {
            rel.ancestors()
                .any(|p| !p.as_os_str().is_empty() && set.is_match(p))
        }) {
            continue;
        }
        found.push((
            crate::consensus::normalize_path(&rel.to_string_lossy()),
            kind,
        ));
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// Modules a go.mod builds from somewhere else, so their required version says nothing.
fn replaced_go_modules(go_mod: &str) -> HashSet<String> {
    go_mod
        .lines()
        .filter_map(|line| line.split("//").next()?.split_once("=>"))
        .filter_map(|(left, _)| {
            left.split_whitespace()
                .find(|word| *word != "replace")
                .map(|module| module.trim_matches('"').to_ascii_lowercase())
        })
        .collect()
}

fn parent_dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Adds the vulnerable dependencies the other scanners don't know about yet, and gives the
/// findings they share the CVE id. Returns how many findings were added.
pub(crate) fn supplement(
    roots: &[PathBuf],
    settings: &ScanSettings,
    findings: &mut Vec<Finding>,
) -> usize {
    supplement_from(bundled(), roots, settings, findings)
}

fn supplement_from(
    advisories: &Index,
    roots: &[PathBuf],
    settings: &ScanSettings,
    findings: &mut Vec<Finding>,
) -> usize {
    // Lockfiles don't all say which packages are for development only, and those are left
    // out when tests are.
    if !settings.include_tests || !settings.checks.contains(&Check::Vulnerability) {
        return 0;
    }
    let before = findings.len();
    for root in roots {
        let Ok(root_canon) = std::fs::canonicalize(root) else {
            continue;
        };
        let root_key = crate::consensus::normalize_root(&root.to_string_lossy());
        for (path, kind) in lockfiles(root, settings) {
            let Some(content) = safe_read_contained_lockfile(&root_canon, &root.join(&path)) else {
                continue;
            };
            let mut replaced = HashSet::new();
            let graph = match kind {
                LockfileEcosystem::Cargo => LockfileGraph::parse_cargo_lock(&path, &content),
                LockfileEcosystem::Npm => LockfileGraph::parse_package_lock_json(&path, &content),
                LockfileEcosystem::Pnpm => LockfileGraph::parse_pnpm_lock_yaml(&path, &content),
                LockfileEcosystem::Yarn => LockfileGraph::parse_yarn_lock(&path, &content),
                LockfileEcosystem::Go => {
                    replaced = replaced_go_modules(&content);
                    LockfileGraph::parse_go_mod_and_sum(&path, &content, None)
                }
                LockfileEcosystem::Python => LockfileGraph::parse_python_lockfile(&path, &content),
            };
            let eco = eco_of(kind);
            let mut seen = HashSet::new();
            for node in graph.nodes.iter().filter(|n| !n.is_root) {
                let name = package_key(eco, &node.name);
                if replaced.contains(&name) {
                    continue;
                }
                let Some(known) = advisories.get(&(eco.to_owned(), name.clone())) else {
                    continue;
                };
                let Some(version) = parse_version(&node.version) else {
                    continue;
                };
                for advisory in known {
                    let Some(range) = advisory.affected_range(&version) else {
                        continue;
                    };
                    if !seen.insert((name.clone(), advisory.id.as_str())) {
                        continue;
                    }
                    let mut reported = false;
                    for f in findings.iter_mut().filter(|f| {
                        f.check == Check::Vulnerability
                            && f.package_name
                                .as_deref()
                                .is_some_and(|p| package_key(eco, p) == name)
                            && parent_dir(&f.path) == parent_dir(&path)
                            && crate::consensus::normalize_root(&f.root) == root_key
                            && std::iter::once(&f.rule)
                                .chain(&f.cve_ids)
                                .any(|id| advisory.is_known_by(id))
                    }) {
                        merge_advisory_ids(&mut f.cve_ids, [advisory.id.as_str()]);
                        reported = true;
                    }
                    if !reported {
                        findings.push(finding(
                            advisory,
                            range,
                            &root_key,
                            &path,
                            &node.name,
                            &node.version,
                        ));
                    }
                }
            }
        }
    }
    findings.len() - before
}

fn finding(
    advisory: &Advisory,
    (_, high, inclusive): &(String, String, bool),
    root: &str,
    path: &str,
    package: &str,
    version: &str,
) -> Finding {
    let check = Check::Vulnerability;
    let fixed = (!inclusive).then(|| high.clone());
    let mut cve_ids = vec![advisory.id.clone()];
    merge_advisory_ids(&mut cve_ids, advisory.alias.iter().map(String::as_str));
    // The same identity Trivy's findings use: a dismissal survives when Trivy catches up.
    let identity = format!(
        "{root}\0{path}\0{check:?}\0{}\0{package}\0{:?}",
        advisory.id, None::<u64>
    );
    Finding {
        sarif_source: None,
        fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
        engine: ENGINE_NAME.into(),
        check,
        severity: advisory.severity(),
        root: root.into(),
        path: path.into(),
        line: None,
        end_line: None,
        rule: advisory.id.clone(),
        title: advisory.title.clone(),
        description: format!("{package} {version}. {}", advisory.text),
        fix: match &fixed {
            Some(fixed) => format!("Update {package} to {fixed}."),
            None => {
                "Check for a patched version, a mitigation, or a replacement dependency.".into()
            }
        },
        cve_ids,
        cwe_ids: advisory.cwe.clone(),
        package_name: Some(package.into()),
        installed_version: Some(version.into()),
        fixed_version: fixed,
        references: vec![format!("https://www.cve.org/CVERecord?id={}", advisory.id)],
        original_severity: None,
        relevance: None,
        mitigation_reason: None,
        reachability: Some(Reachability {
            state: ReachState::DependencyOnly,
            steps: Vec::new(),
            truncated: false,
        }),
        suppressions: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn advisory(eco: &str, pkg: &str, ranges: &[(&str, &str, bool)]) -> Advisory {
        Advisory {
            id: "CVE-2026-1000".into(),
            eco: eco.into(),
            pkg: pkg.into(),
            ranges: ranges
                .iter()
                .map(|(l, h, i)| ((*l).into(), (*h).into(), *i))
                .collect(),
            sev: 'h',
            cwe: vec!["CWE-400".into()],
            alias: vec!["GHSA-2222-3333-4444".into()],
            title: "Demo before 2.0.0 hangs".into(),
            text: "A crafted value hangs the parser.".into(),
        }
    }

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, content) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        dir
    }

    fn npm_lock(package: &str, version: &str) -> String {
        format!(
            r#"{{"name":"app","version":"1.0.0","lockfileVersion":3,"packages":{{
              "":{{"name":"app","version":"1.0.0","dependencies":{{"{package}":"*"}}}},
              "node_modules/{package}":{{"version":"{version}"}}}}}}"#
        )
    }

    fn scan(dir: &tempfile::TempDir, row: Advisory, settings: &ScanSettings) -> Vec<Finding> {
        let mut found = Vec::new();
        let roots = [dir.path().to_path_buf()];
        let added = supplement_from(&index(vec![row]), &roots, settings, &mut found);
        assert_eq!(added, found.len());
        found
    }

    #[test]
    fn reports_a_locked_package_in_an_affected_range() {
        let dir = project(&[("web/package-lock.json", &npm_lock("Demo", "1.4.0"))]);
        let row = advisory("npm", "demo", &[("0", "2.0.0", false)]);
        let found = scan(&dir, row, &ScanSettings::default());
        assert_eq!(found.len(), 1);
        let f = &found[0];
        assert_eq!(
            (f.engine.as_str(), f.path.as_str()),
            (ENGINE_NAME, "web/package-lock.json")
        );
        assert_eq!(
            (f.check, f.severity),
            (Check::Vulnerability, Severity::High)
        );
        assert_eq!(f.installed_version.as_deref(), Some("1.4.0"));
        assert_eq!(f.fixed_version.as_deref(), Some("2.0.0"));
        assert_eq!(f.cve_ids, ["CVE-2026-1000", "GHSA-2222-3333-4444"]);
    }

    #[test]
    fn range_bounds_are_respected() {
        let hit = |version: &str, ranges: &[(&str, &str, bool)]| {
            let v = parse_version(version);
            v.is_some_and(|v| advisory("npm", "demo", ranges).affected_range(&v).is_some())
        };
        let before = [("1.2.0", "2.0.0", false)];
        for (version, expected) in [
            ("1.1.9", false),
            ("1.2.0", true),
            ("1.10.0", true),
            ("2.0.0-beta.1", true),
            ("2.0.0", false),
            ("2.0.1", false),
            ("v1.5.0", true),
            ("1.5.0+build.7", true),
        ] {
            assert_eq!(hit(version, &before), expected, "{version}");
        }
        assert!(hit("4.4.1", &[("0", "4.4.1", true)]));
        assert!(!hit("4.4.2", &[("0", "4.4.1", true)]));
        assert!(hit("0.0.0-alpha.1", &[("0", "1.0.0", false)]));
        // Two maintained lines: the gap between them is fixed.
        let lines = [("2.5.3", "2.5.8", true), ("3.1.3", "3.2.6", true)];
        assert!(hit("2.5.4", &lines) && hit("3.2.6", &lines) && !hit("3.0.0", &lines));
        // Not release numbers: never guessed.
        for version in [
            "",
            "latest",
            "link:../demo",
            "git+https://example.org/demo.git#abc",
            "0.0.0-20240102150405-abcdef123456",
            "v1.2.4-0.20240102150405-abcdef123456",
            "1.4rc1",
        ] {
            assert!(!hit(version, &[("0", "9.0.0", false)]), "{version}");
        }
    }

    #[test]
    fn a_finding_another_scanner_made_gets_the_cve_instead_of_a_twin() {
        let dir = project(&[("package-lock.json", &npm_lock("demo", "1.4.0"))]);
        let row = advisory("npm", "demo", &[("0", "2.0.0", false)]);
        let roots = [dir.path().to_path_buf()];
        let mut found = scan(&dir, row.clone(), &ScanSettings::default());
        found[0].engine = "trivy".into();
        found[0].rule = "GHSA-2222-3333-4444".into();
        found[0].cve_ids = vec!["GHSA-2222-3333-4444".into()];
        let rows = index(vec![row]);
        let settings = ScanSettings::default();
        assert_eq!(supplement_from(&rows, &roots, &settings, &mut found), 0);
        assert_eq!(found.len(), 1);
        assert!(found[0].cve_ids.contains(&"CVE-2026-1000".to_owned()));
        // The same advisory in another project folder is a separate finding.
        found[0].path = "other/package-lock.json".into();
        assert_eq!(supplement_from(&rows, &roots, &settings, &mut found), 1);
    }

    #[test]
    fn an_npm_alias_is_matched_by_the_package_it_installs() {
        let lock = r#"{"name":"app","lockfileVersion":3,"packages":{
            "":{"name":"app","dependencies":{"old":"npm:real@1.4.0"}},
            "node_modules/old":{"name":"real","version":"1.4.0"}}}"#;
        let dir = project(&[("package-lock.json", lock)]);
        let hits = |pkg: &str| {
            let row = advisory("npm", pkg, &[("0", "2.0.0", false)]);
            scan(&dir, row, &ScanSettings::default()).len()
        };
        assert_eq!((hits("real"), hits("old")), (1, 0));
    }

    #[test]
    fn go_uses_the_required_version_and_honours_replace() {
        let row = || advisory("go", "example.org/demo", &[("0", "1.5.0", false)]);
        let sum = "example.org/demo v1.4.0 h1:x=\nexample.org/demo v1.4.0/go.mod h1:y=\n";
        let settings = ScanSettings::default();
        let vulnerable = "module app\n\nrequire example.org/demo v1.4.0\n";
        let dir = project(&[("go.mod", vulnerable), ("go.sum", sum)]);
        assert_eq!(scan(&dir, row(), &settings).len(), 1);
        // go.sum still lists the old version after an upgrade.
        let dir = project(&[
            ("go.mod", "module app\n\nrequire example.org/demo v1.6.0\n"),
            ("go.sum", sum),
        ]);
        assert!(scan(&dir, row(), &settings).is_empty());
        for replace in [
            "replace example.org/demo => ../demo\n",
            "replace (\n\texample.org/demo v1.4.0 => example.org/fork v1.9.0\n)\n",
        ] {
            let dir = project(&[("go.mod", &format!("{vulnerable}{replace}"))]);
            assert!(scan(&dir, row(), &settings).is_empty(), "{replace}");
        }
    }

    #[test]
    fn excluded_folders_and_production_only_scans_add_nothing() {
        let lock = npm_lock("demo", "1.4.0");
        let row = || advisory("npm", "demo", &[("0", "2.0.0", false)]);
        let dir = project(&[
            ("node_modules/x/package-lock.json", &lock),
            ("legacy/package-lock.json", &lock),
        ]);
        let excluding = ScanSettings {
            excludes: vec!["legacy".into()],
            ..ScanSettings::default()
        };
        assert_eq!(scan(&dir, row(), &ScanSettings::default()).len(), 1);
        assert!(scan(&dir, row(), &excluding).is_empty());
        for settings in [
            ScanSettings {
                include_tests: false,
                ..ScanSettings::default()
            },
            ScanSettings {
                checks: vec![Check::Sast],
                ..ScanSettings::default()
            },
        ] {
            assert!(scan(&dir, row(), &settings).is_empty());
        }
    }

    #[test]
    fn bundled_data_is_readable_and_bounded() {
        let rows: Vec<&Advisory> = bundled().values().flatten().collect();
        assert!(rows.len() > 1000, "{}", rows.len());
        for row in rows {
            assert!(
                row.id.starts_with("CVE-") && !row.ranges.is_empty(),
                "{}",
                row.id
            );
            for (low, high, _) in &row.ranges {
                assert!(
                    parse_version(low).is_some() || low.contains('-'),
                    "{} {low} {high}",
                    row.id
                );
            }
        }
    }
}
