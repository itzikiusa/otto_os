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
    load_lockfile_graph, lockfile_kind_for_name, manifest_fallback_kind_for_name, manifest_family,
    normalize_pep503, safe_read_contained_lockfile, LockfileEcosystem, LockfileGraph,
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
        LockfileEcosystem::Npm
        | LockfileEcosystem::Pnpm
        | LockfileEcosystem::Yarn
        | LockfileEcosystem::Bun => "npm",
        LockfileEcosystem::Go => "go",
        LockfileEcosystem::Python => "pypi",
        LockfileEcosystem::Maven | LockfileEcosystem::Gradle => "maven",
        LockfileEcosystem::NuGet => "nuget",
        LockfileEcosystem::Ruby => "rubygems",
        LockfileEcosystem::Php => "packagist",
    }
}

/// Release ordering stage across SemVer, PEP 440, Maven, and Go.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum VersionStage {
    Dev(u64),
    Alpha(u64),
    Beta(u64),
    Milestone(u64),
    Rc(u64),
    OtherPre(String),
    Release,
    Post(u64),
}

/// A parsed version supporting SemVer, PEP 440 (epochs, `a`/`b`/`rc`/`dev`/`post`),
/// Maven qualifiers (`.Final`, `.RELEASE`, `.GA`, `-jre`, `-SP1`, `-M1`), Go `v`-prefixes
/// & non-zero base pseudo-versions, and npm/pip range prefixes (`^`, `~`, `>=`, `==`, `~=`).
/// Returns `None` for non-versions (git URLs, `latest`, `link:`, Go `0.0.0-<timestamp>-<hash>`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Version {
    epoch: u64,
    numbers: [u64; 4],
    stage: VersionStage,
    raw_pre: Option<String>,
}

fn parse_stage_token(token: &str) -> VersionStage {
    let lower = token.trim().to_ascii_lowercase();
    if lower.is_empty()
        || matches!(
            lower.as_str(),
            "final" | "release" | "ga" | "jre" | "android" | "rel"
        )
    {
        return VersionStage::Release;
    }
    // Jetty / OSGi timestamp qualifiers like `v20240826` are release variants.
    if let Some(rest) = lower.strip_prefix('v') {
        if rest.len() >= 6 && rest.bytes().all(|b| b.is_ascii_digit()) {
            return VersionStage::Release;
        }
    }
    let parse_num = |s: &str| -> u64 {
        let trimmed = s.trim_start_matches(['.', '-', '_']);
        let end = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
        trimmed[..end].parse::<u64>().unwrap_or(0)
    };
    if let Some(rest) = lower.strip_prefix("dev") {
        return VersionStage::Dev(parse_num(rest));
    }
    if let Some(rest) = lower.strip_prefix("alpha").or_else(|| {
        lower
            .strip_prefix('a')
            .filter(|r| r.is_empty() || r.as_bytes()[0].is_ascii_digit() || r.starts_with('.'))
    }) {
        return VersionStage::Alpha(parse_num(rest));
    }
    if let Some(rest) = lower.strip_prefix("beta").or_else(|| {
        lower
            .strip_prefix('b')
            .filter(|r| r.is_empty() || r.as_bytes()[0].is_ascii_digit() || r.starts_with('.'))
    }) {
        return VersionStage::Beta(parse_num(rest));
    }
    if let Some(rest) = lower.strip_prefix("milestone").or_else(|| {
        lower
            .strip_prefix('m')
            .filter(|r| !r.is_empty() && r.as_bytes()[0].is_ascii_digit())
    }) {
        return VersionStage::Milestone(parse_num(rest));
    }
    if let Some(rest) = lower
        .strip_prefix("rc")
        .or_else(|| lower.strip_prefix("cr"))
        .or_else(|| {
            lower
                .strip_prefix('c')
                .filter(|r| !r.is_empty() && r.as_bytes()[0].is_ascii_digit())
        })
    {
        return VersionStage::Rc(parse_num(rest));
    }
    if let Some(rest) = lower
        .strip_prefix("post")
        .or_else(|| lower.strip_prefix("sp"))
    {
        return VersionStage::Post(parse_num(rest));
    }
    VersionStage::OtherPre(lower)
}

fn parse_version(raw: &str) -> Option<Version> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    // Strip optional manifest range prefixes (`^`, `~`, `>=`, `~=`, `==`, `=`) and `v`/`V`.
    let raw = raw
        .strip_prefix("===")
        .or_else(|| raw.strip_prefix("=="))
        .or_else(|| raw.strip_prefix(">="))
        .or_else(|| raw.strip_prefix("~="))
        .or_else(|| raw.strip_prefix('^'))
        .or_else(|| raw.strip_prefix('~'))
        .or_else(|| raw.strip_prefix('='))
        .unwrap_or(raw)
        .trim();
    let raw = raw
        .strip_prefix('v')
        .or_else(|| raw.strip_prefix('V'))
        .unwrap_or(raw);
    let raw = raw.split('+').next()?.trim();
    if raw.is_empty() || !raw.as_bytes()[0].is_ascii_digit() {
        return None;
    }

    // Optional PEP 440 epoch (`1!2.3.4`).
    let (epoch, rest) = match raw.split_once('!') {
        Some((ep, after)) => (ep.parse::<u64>().ok()?, after),
        None => (0u64, raw),
    };

    let (release_raw, dash_suffix) = match rest.split_once('-') {
        Some((release, pre)) => (release, Some(pre)),
        None => (rest, None),
    };

    // Parse dot-separated release numbers, allowing PEP 440 / Maven trailing qualifiers
    // such as `1.4rc1`, `1.4.dev0`, `1.4.post1`, `2.14.1.Final`, `9.4.56.v20240826`.
    let mut numbers = [0u64; 4];
    let mut num_idx = 0usize;
    let mut dot_qualifier: Option<String> = None;

    for part in release_raw.split('.') {
        if part.is_empty() {
            return None;
        }
        if dot_qualifier.is_some() {
            // Extra dot-separated qualifier piece (e.g. `.RELEASE.1`).
            if let Some(q) = dot_qualifier.as_mut() {
                q.push('.');
                q.push_str(part);
            }
            continue;
        }
        if let Ok(n) = part.parse::<u64>() {
            if num_idx < 4 {
                numbers[num_idx] = n;
                num_idx += 1;
            }
        } else {
            // Check for PEP 440 attached suffix like `4rc1`, `0a2`, `2b1`, `3post1`, `1dev0`.
            let digits = part.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits > 0 {
                if num_idx < 4 {
                    numbers[num_idx] = part[..digits].parse::<u64>().ok()?;
                    num_idx += 1;
                }
                dot_qualifier = Some(part[digits..].to_owned());
            } else if num_idx > 0 {
                dot_qualifier = Some(part.to_owned());
            } else {
                return None;
            }
        }
    }
    if num_idx == 0 {
        return None;
    }

    // `0.0.0-20240102150405-abcdef123456` has no base release tag and cannot be ordered
    // reliably against semver advisory bounds; non-zero Go pseudo-versions like
    // `1.2.4-0.20240102150405-abcdef123456` are pre-releases strictly `< 1.2.4` and `> 1.2.3`.
    if numbers == [0; 4]
        && dash_suffix.is_some_and(|p| {
            p.split(['.', '-'])
                .any(|part| part.len() == 14 && part.bytes().all(|b| b.is_ascii_digit()))
        })
    {
        return None;
    }

    let combined_suffix = match (dot_qualifier, dash_suffix) {
        (Some(dq), Some(ds)) => Some(format!("{dq}-{ds}")),
        (Some(dq), None) => Some(dq),
        (None, Some(ds)) => Some(ds.to_owned()),
        (None, None) => None,
    };

    let (stage, raw_pre) = match combined_suffix {
        None => (VersionStage::Release, None),
        Some(suf) => {
            let st = parse_stage_token(&suf);
            let keep_raw = (st != VersionStage::Release).then_some(suf);
            (st, keep_raw)
        }
    };

    Some(Version {
        epoch,
        numbers,
        stage,
        raw_pre,
    })
}

fn compare_pre(a: &str, b: &str) -> Ordering {
    let (mut left, mut right) = (a.split(['.', '-']), b.split(['.', '-']));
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
    a.epoch
        .cmp(&b.epoch)
        .then_with(|| a.numbers.cmp(&b.numbers))
        .then_with(|| match (&a.stage, &b.stage) {
            (VersionStage::OtherPre(x), VersionStage::OtherPre(y)) => compare_pre(x, y),
            (x, y) => x.cmp(y).then_with(|| match (&a.raw_pre, &b.raw_pre) {
                (Some(px), Some(py)) => compare_pre(px, py),
                _ => Ordering::Equal,
            }),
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
            let from_start =
                low_v.epoch == 0 && low_v.numbers == [0; 4] && low_v.stage == VersionStage::Release;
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

/// Lockfiles (and manifest fallbacks when no sibling lockfile exists for that ecosystem
/// family in the same directory) under `root`, relative to it, with the folders and patterns
/// Trivy skips.
pub(crate) fn lockfiles(root: &Path, settings: &ScanSettings) -> Vec<(String, LockfileEcosystem)> {
    let excludes =
        crate::incremental::exclude_globs_for_patterns(&settings.effective_excludes_for_root(root))
            .ok();
    let mut primary = Vec::new();
    let mut fallbacks = Vec::new();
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
        if primary.len() + fallbacks.len() >= MAX_LOCKFILES_PER_ROOT * 2 {
            break;
        }
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Some(fname) = entry.file_name().to_str() else {
            continue;
        };
        // go.sum lists every version ever considered, not the ones that are built.
        if fname.eq_ignore_ascii_case("go.sum") {
            continue;
        }
        let primary_kind = lockfile_kind_for_name(fname);
        let fallback_kind = primary_kind
            .is_none()
            .then(|| manifest_fallback_kind_for_name(fname))
            .flatten();
        if primary_kind.is_none() && fallback_kind.is_none() {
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
        let norm = crate::consensus::normalize_path(&rel.to_string_lossy());
        if let Some(kind) = primary_kind {
            primary.push((norm, kind));
        } else if let Some(kind) = fallback_kind {
            fallbacks.push((norm, kind));
        }
    }
    let mut combined = combine_lockfiles_and_fallbacks(primary, fallbacks);
    dedup_colocated_js_lockfiles(root, &mut combined);
    combined
}

/// Canonical filename list for JavaScript/TypeScript lockfiles that govern the same
/// `package.json` / `node_modules` directory.
pub(crate) const JS_LOCKFILE_NAMES: &[&str] = &[
    "pnpm-lock.yaml",
    "yarn.lock",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "bun.lock",
];

/// Choose the single authoritative JS/TS lockfile when a directory contains multiple
/// competing lockfiles (for example a stale `pnpm-lock.yaml` alongside an active
/// `package-lock.json`).
///
/// Precedence:
/// 1. `package.json` `"packageManager"` field (`pnpm@...`, `yarn@...`, `npm@...`, `bun@...`).
/// 2. Installed `node_modules` marker (`.pnpm`, `.package-lock.json`, `.yarn-integrity`).
/// 3. `pnpm-workspace.yaml` sibling (selects `pnpm-lock.yaml`).
/// 4. `package.json` `"engines"` field naming a single JS package manager.
/// 5. Newest file mtime on disk when strictly distinguishable; otherwise deterministic
///    priority (`pnpm-lock.yaml > yarn.lock > package-lock.json > npm-shrinkwrap.json > bun.lock`).
#[allow(clippy::disallowed_methods)] // Runs inside spawn_blocking / sync consolidation
pub(crate) fn pick_authoritative_js_lockfile<'a>(
    dir_on_disk: &Path,
    candidates: &[&'a str],
) -> &'a str {
    debug_assert!(!candidates.is_empty());
    let find = |target: &str| {
        candidates
            .iter()
            .copied()
            .find(|c| c.eq_ignore_ascii_case(target))
    };

    let pkg_json: Option<serde_json::Value> =
        std::fs::read_to_string(dir_on_disk.join("package.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok());

    // 1. Installed node_modules markers in this directory reflect what is actually installed.
    let nm = dir_on_disk.join("node_modules");
    if nm.is_dir() {
        let has_pnpm = nm.join(".pnpm").exists();
        let has_npm = nm.join(".package-lock.json").exists();
        let has_yarn = nm.join(".yarn-integrity").exists();
        let count = usize::from(has_pnpm) + usize::from(has_npm) + usize::from(has_yarn);
        if count == 1 {
            if has_pnpm {
                if let Some(hit) = find("pnpm-lock.yaml") {
                    return hit;
                }
            } else if has_npm {
                if let Some(hit) = find("package-lock.json").or_else(|| find("npm-shrinkwrap.json"))
                {
                    return hit;
                }
            } else if has_yarn {
                if let Some(hit) = find("yarn.lock") {
                    return hit;
                }
            }
        }
    }

    // 2. Explicit `packageManager` field in package.json (authoritative on fresh checkouts).
    if let Some(pm) = pkg_json
        .as_ref()
        .and_then(|v| v.get("packageManager"))
        .and_then(serde_json::Value::as_str)
    {
        let pm_l = pm.to_ascii_lowercase();
        if pm_l.starts_with("pnpm") {
            if let Some(hit) = find("pnpm-lock.yaml") {
                return hit;
            }
        } else if pm_l.starts_with("yarn") {
            if let Some(hit) = find("yarn.lock") {
                return hit;
            }
        } else if pm_l.starts_with("npm") {
            if let Some(hit) = find("package-lock.json").or_else(|| find("npm-shrinkwrap.json")) {
                return hit;
            }
        } else if pm_l.starts_with("bun") {
            if let Some(hit) = find("bun.lock") {
                return hit;
            }
        }
    }

    // 3. pnpm-workspace.yaml sibling.
    if dir_on_disk.join("pnpm-workspace.yaml").is_file() {
        if let Some(hit) = find("pnpm-lock.yaml") {
            return hit;
        }
    }

    // 4. package.json `engines` naming a single JS package manager.
    if let Some(engines) = pkg_json
        .as_ref()
        .and_then(|v| v.get("engines"))
        .and_then(serde_json::Value::as_object)
    {
        let mut matched: Vec<&'a str> = Vec::new();
        if engines.contains_key("pnpm") {
            if let Some(hit) = find("pnpm-lock.yaml") {
                matched.push(hit);
            }
        }
        if engines.contains_key("yarn") {
            if let Some(hit) = find("yarn.lock") {
                matched.push(hit);
            }
        }
        if engines.contains_key("npm") {
            if let Some(hit) = find("package-lock.json").or_else(|| find("npm-shrinkwrap.json")) {
                matched.push(hit);
            }
        }
        if engines.contains_key("bun") {
            if let Some(hit) = find("bun.lock") {
                matched.push(hit);
            }
        }
        if matched.len() == 1 {
            return matched[0];
        }
    }

    // 5. Strict newest mtime if files exist on disk with distinct modification times.
    let mtimes: Vec<(&'a str, Option<std::time::SystemTime>)> = candidates
        .iter()
        .map(|&name| {
            let mt = std::fs::metadata(dir_on_disk.join(name))
                .and_then(|m| m.modified())
                .ok();
            (name, mt)
        })
        .collect();
    if let Some((_, Some(max_t))) = mtimes
        .iter()
        .filter(|(_, mt)| mt.is_some())
        .max_by_key(|(_, mt)| *mt)
    {
        let newest: Vec<&'a str> = mtimes
            .iter()
            .filter(|(_, mt)| mt.as_ref() == Some(max_t))
            .map(|(n, _)| *n)
            .collect();
        if newest.len() == 1 {
            return newest[0];
        }
    }

    // Deterministic tie-break.
    for &preferred in JS_LOCKFILE_NAMES {
        if let Some(hit) = find(preferred) {
            return hit;
        }
    }
    candidates[0]
}

fn dedup_colocated_js_lockfiles(root: &Path, items: &mut Vec<(String, LockfileEcosystem)>) {
    let mut by_dir: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for (rel, kind) in items.iter() {
        if *kind != LockfileEcosystem::Npm {
            continue;
        }
        let fname = rel.rsplit('/').next().unwrap_or(rel);
        if JS_LOCKFILE_NAMES
            .iter()
            .any(|k| k.eq_ignore_ascii_case(fname))
        {
            by_dir
                .entry(parent_dir(rel).to_owned())
                .or_default()
                .push(fname.to_owned());
        }
    }
    let mut keep_for_dir: HashMap<String, String> = HashMap::new();
    for (dir, fnames) in by_dir {
        if fnames.len() < 2 {
            continue;
        }
        let dir_on_disk = if dir.is_empty() {
            root.to_path_buf()
        } else {
            root.join(&dir)
        };
        let refs: Vec<&str> = fnames.iter().map(String::as_str).collect();
        let chosen = pick_authoritative_js_lockfile(&dir_on_disk, &refs).to_owned();
        keep_for_dir.insert(dir, chosen);
    }
    if keep_for_dir.is_empty() {
        return;
    }
    items.retain(|(rel, kind)| {
        if *kind != LockfileEcosystem::Npm {
            return true;
        }
        let fname = rel.rsplit('/').next().unwrap_or(rel);
        if !JS_LOCKFILE_NAMES
            .iter()
            .any(|k| k.eq_ignore_ascii_case(fname))
        {
            return true;
        }
        let dir = parent_dir(rel);
        keep_for_dir
            .get(dir)
            .is_none_or(|chosen| chosen.eq_ignore_ascii_case(fname))
    });
}

/// Filter manifest fallbacks so a manifest (`package.json`, `build.gradle`, `*.csproj`,
/// `composer.json`, `pyproject.toml`) is only included when no primary lockfile for the
/// same ecosystem family exists in the same directory or any ancestor directory (e.g., a
/// workspace root `pnpm-lock.yaml` covers every `packages/*/package.json` member).
pub(crate) fn combine_lockfiles_and_fallbacks(
    mut primary: Vec<(String, LockfileEcosystem)>,
    fallbacks: Vec<(String, LockfileEcosystem)>,
) -> Vec<(String, LockfileEcosystem)> {
    let locked_dirs: HashSet<(String, &'static str)> = primary
        .iter()
        .map(|(p, kind)| (parent_dir(p).to_owned(), manifest_family(*kind)))
        .collect();
    for (path, kind) in fallbacks {
        if primary.len() >= MAX_LOCKFILES_PER_ROOT {
            break;
        }
        let family = manifest_family(kind);
        let mut dir = parent_dir(&path);
        let mut covered = false;
        loop {
            if locked_dirs.contains(&(dir.to_owned(), family)) {
                covered = true;
                break;
            }
            if dir.is_empty() {
                break;
            }
            dir = parent_dir(dir);
        }
        if !covered {
            primary.push((path, kind));
        }
    }
    primary.sort_by(|a, b| a.0.cmp(&b.0));
    primary.truncate(MAX_LOCKFILES_PER_ROOT);
    primary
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
#[allow(dead_code)]
pub(crate) fn supplement(
    roots: &[PathBuf],
    settings: &ScanSettings,
    findings: &mut Vec<Finding>,
) -> usize {
    supplement_from(bundled(), roots, settings, None, None, findings)
}

/// Same as [`supplement`], reusing pre-discovered lockfile lists per root and populating
/// `graph_cache` for downstream `sca_graph::enrich_sca_findings_with_cache`.
pub(crate) fn supplement_with_lockfiles(
    roots: &[PathBuf],
    settings: &ScanSettings,
    precollected: &HashMap<PathBuf, Vec<(String, LockfileEcosystem)>>,
    graph_cache: &mut HashMap<(String, String), Option<LockfileGraph>>,
    findings: &mut Vec<Finding>,
) -> usize {
    supplement_from(
        bundled(),
        roots,
        settings,
        Some(precollected),
        Some(graph_cache),
        findings,
    )
}

fn supplement_from(
    advisories: &Index,
    roots: &[PathBuf],
    settings: &ScanSettings,
    precollected: Option<&HashMap<PathBuf, Vec<(String, LockfileEcosystem)>>>,
    mut graph_cache: Option<&mut HashMap<(String, String), Option<LockfileGraph>>>,
    findings: &mut Vec<Finding>,
) -> usize {
    if !settings.checks.contains(&Check::Vulnerability) {
        return 0;
    }
    let before = findings.len();
    for root in roots {
        let Ok(root_canon) = std::fs::canonicalize(root) else {
            continue;
        };
        let root_key = crate::consensus::normalize_root(&root.to_string_lossy());
        let root_lockfiles = match precollected.and_then(|map| map.get(root)) {
            Some(list) => list.clone(),
            None => lockfiles(root, settings),
        };
        for (path, kind) in root_lockfiles {
            let abs = root.join(&path);
            let mut replaced = HashSet::new();
            let graph = if kind == LockfileEcosystem::Go {
                // Never supplement from `go.sum` here: `go.sum` retains historical versions
                // that are no longer required by `go.mod` after an upgrade.
                let Some(content) = safe_read_contained_lockfile(&root_canon, &abs) else {
                    continue;
                };
                replaced = replaced_go_modules(&content);
                LockfileGraph::parse_go_mod_and_sum(&path, &content, None)
            } else {
                let Some(g) = load_lockfile_graph(&root_canon, &path, &abs, kind) else {
                    continue;
                };
                if let Some(cache) = graph_cache.as_deref_mut() {
                    cache.insert((root_key.clone(), path.clone()), Some(g.clone()));
                }
                g
            };
            let eco = eco_of(kind);
            let mut seen = HashSet::new();
            for node in graph.nodes.iter().filter(|n| !n.is_root) {
                if !settings.include_tests && node.is_dev {
                    continue;
                }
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
                let node_ver_norm = node.version.trim().trim_start_matches(['v', 'V']);
                for advisory in known {
                    let Some(range) = advisory.affected_range(&version) else {
                        continue;
                    };
                    if !seen.insert((
                        name.clone(),
                        node_ver_norm.to_ascii_lowercase(),
                        advisory.id.as_str(),
                    )) {
                        continue;
                    }
                    let mut reported = false;
                    for f in findings.iter_mut().filter(|f| {
                        f.check == Check::Vulnerability
                            && f.package_name
                                .as_deref()
                                .is_some_and(|p| package_key(eco, p) == name)
                            && f.installed_version.as_deref().is_none_or(|v| {
                                v.trim()
                                    .trim_start_matches(['v', 'V'])
                                    .eq_ignore_ascii_case(node_ver_norm)
                            })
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
    // The same identity Trivy's findings use: a dismissal survives when Trivy catches up,
    // and multiple installed versions of the same package in one lockfile stay distinct.
    let identity = if !version.is_empty() {
        format!(
            "{root}\0{path}\0{check:?}\0{}\0{package}\0{version}\0{:?}",
            advisory.id, None::<u64>
        )
    } else {
        format!(
            "{root}\0{path}\0{check:?}\0{}\0{package}\0{:?}",
            advisory.id, None::<u64>
        )
    };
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
        let added = supplement_from(&index(vec![row]), &roots, settings, None, None, &mut found);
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
        // PEP 440 pre/post/dev, Maven qualifiers, Go non-zero pseudo-versions, npm ranges.
        assert!(hit("1.4rc1", &[("0", "1.4.0", false)]));
        assert!(!hit("1.4.post1", &[("0", "1.4.0", true)]));
        assert!(hit("1.4.dev0", &[("0", "1.4a1", false)]));
        assert!(hit("2.14.1.Final", &[("2.0.0", "2.15.0", false)]));
        assert!(hit("2.14.1-jre", &[("2.0.0", "2.15.0", false)]));
        assert!(hit(
            "v1.2.4-0.20240102150405-abcdef123456",
            &[("1.2.0", "1.2.4", false)]
        ));
        assert!(!hit(
            "v1.2.4-0.20240102150405-abcdef123456",
            &[("0", "1.2.3", true)]
        ));
        assert!(hit("^1.5.0", &[("1.2.0", "2.0.0", false)]));
        assert!(hit("~1.5.0", &[("1.2.0", "2.0.0", false)]));
        // Not release numbers: never guessed.
        for version in [
            "",
            "latest",
            "link:../demo",
            "git+https://example.org/demo.git#abc",
            "0.0.0-20240102150405-abcdef123456",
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
        assert_eq!(
            supplement_from(&rows, &roots, &settings, None, None, &mut found),
            0
        );
        assert_eq!(found.len(), 1);
        assert!(found[0].cve_ids.contains(&"CVE-2026-1000".to_owned()));
        // The same advisory in another project folder is a separate finding.
        found[0].path = "other/package-lock.json".into();
        assert_eq!(
            supplement_from(&rows, &roots, &settings, None, None, &mut found),
            1
        );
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
    fn excluded_folders_and_dev_vs_production_scopes_are_respected() {
        let lock = r#"{"name":"app","version":"1.0.0","lockfileVersion":3,"packages":{
          "":{"name":"app","version":"1.0.0","dependencies":{"prod-demo":"*"},"devDependencies":{"dev-demo":"*"}},
          "node_modules/prod-demo":{"version":"1.4.0"},
          "node_modules/dev-demo":{"version":"1.4.0","dev":true}}}"#;
        let prod_row = || advisory("npm", "prod-demo", &[("0", "2.0.0", false)]);
        let dev_row = || advisory("npm", "dev-demo", &[("0", "2.0.0", false)]);
        let dir = project(&[
            ("node_modules/x/package-lock.json", lock),
            ("legacy/package-lock.json", lock),
        ]);
        let excluding = ScanSettings {
            excludes: vec!["legacy".into()],
            ..ScanSettings::default()
        };
        assert_eq!(scan(&dir, prod_row(), &ScanSettings::default()).len(), 1);
        assert_eq!(scan(&dir, dev_row(), &ScanSettings::default()).len(), 1);
        assert!(scan(&dir, prod_row(), &excluding).is_empty());

        // Production-only scan (`include_tests: false`) MUST still match production deps
        // while excluding dev-only deps!
        let prod_only = ScanSettings {
            include_tests: false,
            ..ScanSettings::default()
        };
        assert_eq!(scan(&dir, prod_row(), &prod_only).len(), 1);
        assert!(scan(&dir, dev_row(), &prod_only).is_empty());

        // Non-vulnerability scans add nothing.
        let sast_only = ScanSettings {
            checks: vec![Check::Sast],
            ..ScanSettings::default()
        };
        assert!(scan(&dir, prod_row(), &sast_only).is_empty());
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
