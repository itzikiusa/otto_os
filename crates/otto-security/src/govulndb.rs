//! Static offline-index Go Vulnerability Database (`https://vuln.go.dev`) matcher.
//!
//! Follows the official Go VulnDB v1 privacy protocol (the same protocol `govulncheck`
//! itself uses):
//! 1. Downloads the compact public module index (`https://vuln.go.dev/index/modules.json.gz`,
//!    ~71 KiB) once per 6 hours into `<toolchains>/security-govulncheck/vulndb/`. No user
//!    dependency list ever leaves the machine.
//! 2. Matches a `go.mod`'s `require` + `replace` graph locally in <2 ms.
//!    - When zero third-party dependencies match (for Go 1.17+ modules without `go.work`),
//!      lets `govulncheck` fast-skip the expensive SSA symbol build completely.
//!    - When `govulncheck ./...` cannot compile a module (e.g. `missing go.sum entry`,
//!      unfetched private modules, missing CGo `pkg-config` headers, or Go not installed),
//!      fetches and caches only the matched public `ID/<GO-XXXX-YYYY>.json` advisories
//!      and verifies exact OSV `SEMVER` affected ranges so Go SCA recall never silently drops.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::engine::{fresh, read_json, write_json};
use crate::report::{sanitize_references, text, MAX_REFERENCES};

const VULNDB_MODULES_URL: &str = "https://vuln.go.dev/index/modules.json.gz";
const VULNDB_ADVISORY_BASE: &str = "https://vuln.go.dev/ID/";
const INDEX_REFRESH_HOURS: i64 = 6;
const MAX_INDEX_COMPRESSED_BYTES: usize = 4 * 1024 * 1024;
const MAX_INDEX_UNCOMPRESSED_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ADVISORY_BYTES: usize = 512 * 1024;
const MAX_CONCURRENT_ADVISORY_FETCHES: usize = 4;

/// A verified Go VulnDB match against a specific module and version in `go.mod`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct GoVulnMatch {
    pub(crate) id: String,
    pub(crate) aliases: Vec<String>,
    pub(crate) summary: String,
    pub(crate) details: String,
    pub(crate) module: String,
    pub(crate) version: String,
    pub(crate) fixed: Option<String>,
    pub(crate) references: Vec<String>,
}

/// Parsed `go.mod` metadata relevant to Go VulnDB matching.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ParsedGoMod {
    /// `(major, minor)` from the `go X.Y[.Z]` directive, if present.
    pub(crate) go_version: Option<(u64, u64)>,
    /// Effective `(module_path, version)` pairs after applying `replace` directives.
    /// Modules replaced by local filesystem paths (`./`, `../`, `/`) are omitted.
    pub(crate) requires: Vec<(String, String)>,
}

#[derive(Debug, Clone, Deserialize)]
struct IndexModuleEntry {
    path: String,
    #[serde(default)]
    vulns: Vec<IndexModuleVuln>,
}

#[derive(Debug, Clone, Deserialize)]
struct IndexModuleVuln {
    id: String,
    #[serde(default)]
    modified: String,
    #[serde(default)]
    fixed: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct GoVulnIndex {
    by_module: HashMap<String, Vec<IndexModuleVuln>>,
}

#[derive(Serialize, Deserialize)]
struct IndexMeta {
    fetched_at: String,
}

#[derive(Debug, Clone, Deserialize)]
struct OsvAdvisory {
    #[serde(default)]
    id: String,
    #[serde(default)]
    modified: String,
    #[serde(default)]
    withdrawn: Option<String>,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    details: String,
    #[serde(default)]
    affected: Vec<OsvAffected>,
    #[serde(default)]
    references: Vec<OsvRef>,
}

#[derive(Debug, Clone, Deserialize)]
struct OsvAffected {
    #[serde(default)]
    package: Option<OsvPackage>,
    #[serde(default)]
    ranges: Vec<OsvRange>,
}

#[derive(Debug, Clone, Deserialize)]
struct OsvPackage {
    #[serde(default)]
    name: String,
    #[serde(default)]
    ecosystem: String,
}

#[derive(Debug, Clone, Deserialize)]
struct OsvRange {
    #[serde(rename = "type", default)]
    range_type: String,
    #[serde(default)]
    events: Vec<OsvEvent>,
}

#[derive(Debug, Clone, Deserialize)]
struct OsvEvent {
    #[serde(default)]
    introduced: Option<String>,
    #[serde(default)]
    fixed: Option<String>,
    #[serde(default)]
    last_affected: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct OsvRef {
    #[serde(default)]
    url: String,
}

fn vulndb_dir(toolchains: &Path) -> PathBuf {
    toolchains.join("security-govulncheck").join("vulndb")
}

/// Parse `go`, `require`, and `replace` directives from a `go.mod` file.
pub(crate) fn parse_go_mod_deps(content: &str) -> ParsedGoMod {
    let mut go_version: Option<(u64, u64)> = None;
    let mut raw_requires: Vec<(String, String)> = Vec::new();
    // Map `(old_path, optional_old_version)` -> `Option<(new_path, new_version)>` (`None` = local path).
    let mut exact_replaces: HashMap<(String, String), Option<(String, String)>> = HashMap::new();
    let mut any_replaces: HashMap<String, Option<(String, String)>> = HashMap::new();

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Block {
        None,
        Require,
        Replace,
    }
    let mut block = Block::None;

    let parse_require_line = |line: &str, out: &mut Vec<(String, String)>| {
        let mut parts = line.split_whitespace();
        if let (Some(mod_path), Some(ver)) = (parts.next(), parts.next()) {
            let mod_path = mod_path.trim_matches('"');
            let ver = ver.trim_matches('"');
            if !mod_path.is_empty() && !ver.is_empty() {
                out.push((mod_path.to_owned(), ver.to_owned()));
            }
        }
    };

    let parse_replace_line =
        |line: &str,
         exact: &mut HashMap<(String, String), Option<(String, String)>>,
         any: &mut HashMap<String, Option<(String, String)>>| {
            let Some((lhs, rhs)) = line.split_once("=>") else {
                return;
            };
            let lhs_tokens: Vec<&str> = lhs.split_whitespace().collect();
            let rhs_tokens: Vec<&str> = rhs.split_whitespace().collect();
            if lhs_tokens.is_empty() || rhs_tokens.is_empty() {
                return;
            }
            let old_mod = lhs_tokens[0].trim_matches('"').to_owned();
            let old_ver = lhs_tokens.get(1).map(|v| v.trim_matches('"').to_owned());
            let rhs_first = rhs_tokens[0].trim_matches('"');
            let target = if rhs_tokens.len() >= 2
                && !rhs_first.starts_with("./")
                && !rhs_first.starts_with("../")
                && !rhs_first.starts_with('/')
            {
                Some((
                    rhs_first.to_owned(),
                    rhs_tokens[1].trim_matches('"').to_owned(),
                ))
            } else {
                // Local filesystem replacement (`./foo`, `../bar`, `/abs/path`): not the upstream release.
                None
            };
            match old_ver {
                Some(v) => {
                    exact.insert((old_mod, v), target);
                }
                None => {
                    any.insert(old_mod, target);
                }
            }
        };

    for raw_line in content.lines() {
        let code = raw_line.split("//").next().unwrap_or("").trim();
        if code.is_empty() {
            continue;
        }
        if block != Block::None {
            if code == ")" {
                block = Block::None;
                continue;
            }
            match block {
                Block::Require => parse_require_line(code, &mut raw_requires),
                Block::Replace => parse_replace_line(code, &mut exact_replaces, &mut any_replaces),
                Block::None => {}
            }
            continue;
        }
        if let Some(rest) = code.strip_prefix("go ") {
            let token = rest.split_whitespace().next().unwrap_or("");
            let mut nums = token.split('.');
            if let (Some(maj), Some(min)) = (
                nums.next().and_then(|s| s.parse::<u64>().ok()),
                nums.next().and_then(|s| s.parse::<u64>().ok()),
            ) {
                go_version = Some((maj, min));
            }
            continue;
        }
        if let Some(rest) = code.strip_prefix("require") {
            let after = rest.trim();
            if after.starts_with('(') {
                block = Block::Require;
            } else if !after.is_empty() && rest.starts_with(char::is_whitespace) {
                parse_require_line(after, &mut raw_requires);
            }
            continue;
        }
        if let Some(rest) = code.strip_prefix("replace") {
            let after = rest.trim();
            if after.starts_with('(') {
                block = Block::Replace;
            } else if !after.is_empty() && rest.starts_with(char::is_whitespace) {
                parse_replace_line(after, &mut exact_replaces, &mut any_replaces);
            }
        }
    }

    let mut seen = HashSet::new();
    let mut requires = Vec::with_capacity(raw_requires.len());
    for (mod_path, ver) in raw_requires {
        let resolved = if let Some(rep) = exact_replaces.get(&(mod_path.clone(), ver.clone())) {
            rep.clone()
        } else if let Some(rep) = any_replaces.get(&mod_path) {
            rep.clone()
        } else {
            Some((mod_path, ver))
        };
        if let Some((final_mod, final_ver)) = resolved {
            if !matches!(final_mod.as_str(), "stdlib" | "toolchain")
                && seen.insert((final_mod.clone(), final_ver.clone()))
            {
                requires.push((final_mod, final_ver));
            }
        }
    }

    ParsedGoMod {
        go_version,
        requires,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GoSemver {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Option<String>,
}

fn parse_go_semver(raw: &str) -> Option<GoSemver> {
    let s = raw.trim();
    let s = s
        .strip_prefix('v')
        .or_else(|| s.strip_prefix('V'))
        .unwrap_or(s);
    // Strip build metadata (`+incompatible`, `+dirty`, etc.).
    let s = s.split('+').next()?.trim();
    if s.is_empty() {
        return None;
    }
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, Some(p.to_owned())),
        None => (s, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = match parts.next() {
        Some(p) => p.parse::<u64>().ok()?,
        None => 0,
    };
    let patch = match parts.next() {
        Some(p) => p.parse::<u64>().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some(GoSemver {
        major,
        minor,
        patch,
        pre,
    })
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut ai = a.split('.');
    let mut bi = b.split('.');
    loop {
        match (ai.next(), bi.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let ord = match (
                    x.bytes()
                        .all(|c| c.is_ascii_digit())
                        .then(|| x.parse::<u64>().ok())
                        .flatten(),
                    y.bytes()
                        .all(|c| c.is_ascii_digit())
                        .then(|| y.parse::<u64>().ok())
                        .flatten(),
                ) {
                    (Some(xn), Some(yn)) => xn.cmp(&yn),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => x.cmp(y),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

/// Compare two Go SemVer strings following `golang.org/x/mod/semver` semantics.
pub(crate) fn compare_go_semver(a: &str, b: &str) -> Option<Ordering> {
    let va = parse_go_semver(a)?;
    let vb = parse_go_semver(b)?;
    Some(
        (va.major, va.minor, va.patch)
            .cmp(&(vb.major, vb.minor, vb.patch))
            .then_with(|| match (&va.pre, &vb.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(pa), Some(pb)) => compare_prerelease(pa, pb),
            }),
    )
}

#[derive(Debug, Clone)]
enum RangeEnd {
    Unbounded,
    Fixed(String),
    LastAffected(String),
}

/// Check if `installed` falls within any OSV `SEMVER` affected range.
/// Returns `Some(fixed_version)` if affected, or `None` if not affected.
fn version_in_osv_ranges(installed: &str, ranges: &[OsvRange]) -> Option<Option<String>> {
    parse_go_semver(installed)?;
    for range in ranges {
        if !range.range_type.eq_ignore_ascii_case("SEMVER") {
            continue;
        }
        let mut intervals: Vec<(String, RangeEnd)> = Vec::new();
        let mut cur_intro: Option<String> = None;
        for ev in &range.events {
            if let Some(intro) = ev
                .introduced
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(prev) = cur_intro.take() {
                    intervals.push((prev, RangeEnd::Unbounded));
                }
                cur_intro = Some(intro.to_owned());
            } else if let Some(fixed) = ev.fixed.as_deref().map(str::trim).filter(|s| !s.is_empty())
            {
                if let Some(intro) = cur_intro.take() {
                    intervals.push((intro, RangeEnd::Fixed(fixed.to_owned())));
                }
            } else if let Some(la) = ev
                .last_affected
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(intro) = cur_intro.take() {
                    intervals.push((intro, RangeEnd::LastAffected(la.to_owned())));
                }
            }
        }
        if let Some(intro) = cur_intro {
            intervals.push((intro, RangeEnd::Unbounded));
        }

        for (intro, end) in intervals {
            let ge_intro = intro == "0"
                || compare_go_semver(installed, &intro).is_some_and(|o| o != Ordering::Less);
            if !ge_intro {
                continue;
            }
            match end {
                RangeEnd::Unbounded => return Some(None),
                RangeEnd::Fixed(f) => {
                    if compare_go_semver(installed, &f) == Some(Ordering::Less) {
                        return Some(Some(f));
                    }
                }
                RangeEnd::LastAffected(la) => {
                    if compare_go_semver(installed, &la).is_some_and(|o| o != Ordering::Greater) {
                        return Some(None);
                    }
                }
            }
        }
    }
    None
}

impl GoVulnIndex {
    pub(crate) fn from_gzip_bytes(bytes: &[u8]) -> Option<Self> {
        let mut json = Vec::new();
        GzDecoder::new(bytes)
            .take(MAX_INDEX_UNCOMPRESSED_BYTES)
            .read_to_end(&mut json)
            .ok()?;
        let entries: Vec<IndexModuleEntry> = serde_json::from_slice(&json).ok()?;
        let mut by_module = HashMap::with_capacity(entries.len());
        for entry in entries {
            if !entry.path.is_empty() && !entry.vulns.is_empty() {
                by_module.insert(entry.path, entry.vulns);
            }
        }
        Some(Self { by_module })
    }

    /// Pre-filter candidate `(module_path, installed_ver, go_vuln_id, modified)` tuples
    /// in-memory in <1 ms.
    pub(crate) fn candidates_for(
        &self,
        requires: &[(String, String)],
    ) -> Vec<(String, String, String, String)> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for (mod_path, installed_ver) in requires {
            let Some(vulns) = self.by_module.get(mod_path) else {
                continue;
            };
            // Group entries by advisory ID (a single advisory can list multiple branch fixes).
            let mut by_id: HashMap<&str, (bool, &str)> = HashMap::new();
            for v in vulns {
                let maybe_affected = match v.fixed.as_deref() {
                    None | Some("") => true,
                    Some(fixed) => {
                        compare_go_semver(installed_ver, fixed).is_none_or(|o| o == Ordering::Less)
                    }
                };
                let entry = by_id
                    .entry(v.id.as_str())
                    .or_insert((false, v.modified.as_str()));
                entry.0 |= maybe_affected;
                if v.modified.as_str() > entry.1 {
                    entry.1 = v.modified.as_str();
                }
            }
            for (id, (maybe_affected, modified)) in by_id {
                if maybe_affected
                    && is_valid_go_vuln_id(id)
                    && seen.insert((mod_path.clone(), installed_ver.clone(), id.to_owned()))
                {
                    out.push((
                        mod_path.clone(),
                        installed_ver.clone(),
                        id.to_owned(),
                        modified.to_owned(),
                    ));
                }
            }
        }
        out
    }
}

fn is_valid_go_vuln_id(id: &str) -> bool {
    id.starts_with("GO-")
        && id.len() <= 32
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

struct CachedIndexSlot {
    path: PathBuf,
    mtime: Option<SystemTime>,
    len: u64,
    index: Arc<GoVulnIndex>,
}

fn mem_cache() -> &'static Mutex<Option<CachedIndexSlot>> {
    static CACHE: OnceLock<Mutex<Option<CachedIndexSlot>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn load_index_from_disk_cached(gz_path: &Path) -> Option<Arc<GoVulnIndex>> {
    let meta = std::fs::metadata(gz_path).ok()?;
    let mtime = meta.modified().ok();
    let len = meta.len();
    if let Ok(guard) = mem_cache().lock() {
        if let Some(slot) = guard.as_ref() {
            if slot.path == gz_path && slot.mtime == mtime && slot.len == len {
                return Some(Arc::clone(&slot.index));
            }
        }
    }
    let bytes = std::fs::read(gz_path).ok()?;
    let index = Arc::new(GoVulnIndex::from_gzip_bytes(&bytes)?);
    if let Ok(mut guard) = mem_cache().lock() {
        *guard = Some(CachedIndexSlot {
            path: gz_path.to_path_buf(),
            mtime,
            len,
            index: Arc::clone(&index),
        });
    }
    Some(index)
}

async fn download_bounded(
    url: &str,
    max_bytes: usize,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Option<Vec<u8>> {
    if cfg!(test) || cancel.is_cancelled() {
        return None;
    }
    let client = crate::download::client().ok()?;
    let req = async {
        let mut resp = client.get(url).send().await.ok()?.error_for_status().ok()?;
        if resp
            .content_length()
            .is_some_and(|n| n as usize > max_bytes)
        {
            return None;
        }
        let mut buf = Vec::new();
        while let Some(chunk) = resp.chunk().await.ok()? {
            if buf.len() + chunk.len() > max_bytes {
                return None;
            }
            buf.extend_from_slice(&chunk);
        }
        Some(buf)
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        _ = tokio::time::sleep(timeout) => None,
        res = req => res,
    }
}

async fn write_file_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let tmp = path.with_extension(format!(
        "tmp.{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    tokio::fs::write(&tmp, bytes).await?;
    if let Err(err) = tokio::fs::rename(&tmp, path).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(err);
    }
    Ok(())
}

/// Load the cached Go VulnDB `modules.json.gz` index, refreshing it from `https://vuln.go.dev`
/// at most once every 6 hours. Never touches the network in `#[cfg(test)]` or when offline
/// (gracefully falls back to any stale cached index).
pub(crate) async fn load_module_index(
    toolchains: &Path,
    cancel: &CancellationToken,
) -> Option<Arc<GoVulnIndex>> {
    let dir = vulndb_dir(toolchains);
    let gz_path = dir.join("modules.json.gz");
    let meta_path = dir.join("modules.meta.json");

    let is_fresh = gz_path.is_file()
        && read_json::<IndexMeta>(&meta_path)
            .await
            .is_some_and(|m| fresh(&m.fetched_at, INDEX_REFRESH_HOURS));
    if is_fresh {
        if let Some(idx) = load_index_from_disk_cached(&gz_path) {
            return Some(idx);
        }
    }

    if !cfg!(test) {
        if let Some(bytes) = download_bounded(
            VULNDB_MODULES_URL,
            MAX_INDEX_COMPRESSED_BYTES,
            Duration::from_secs(10),
            cancel,
        )
        .await
        {
            if GoVulnIndex::from_gzip_bytes(&bytes).is_some() {
                let _ = write_file_atomic(&gz_path, &bytes).await;
                let _ = write_json(
                    &meta_path,
                    &IndexMeta {
                        fetched_at: crate::store::now(),
                    },
                )
                .await;
                if let Some(idx) = load_index_from_disk_cached(&gz_path) {
                    return Some(idx);
                }
            }
        }
    }

    // Offline or test fallback: use whatever valid cached index exists on disk.
    load_index_from_disk_cached(&gz_path)
}

async fn load_advisory(
    toolchains: &Path,
    id: &str,
    expected_modified: &str,
    cancel: &CancellationToken,
) -> Option<OsvAdvisory> {
    if !is_valid_go_vuln_id(id) {
        return None;
    }
    let path = vulndb_dir(toolchains)
        .join("advisories")
        .join(format!("{id}.json"));
    if let Ok(raw) = tokio::fs::read(&path).await {
        if let Ok(adv) = serde_json::from_slice::<OsvAdvisory>(&raw) {
            if expected_modified.is_empty() || adv.modified.as_str() >= expected_modified {
                return Some(adv);
            }
        }
    }
    if cfg!(test) {
        return None;
    }
    let url = format!("{VULNDB_ADVISORY_BASE}{id}.json");
    let raw = download_bounded(&url, MAX_ADVISORY_BYTES, Duration::from_secs(10), cancel).await?;
    let adv: OsvAdvisory = serde_json::from_slice(&raw).ok()?;
    let _ = write_file_atomic(&path, &raw).await;
    Some(adv)
}

fn evaluate_advisory_against_module(
    adv: &OsvAdvisory,
    mod_path: &str,
    installed_ver: &str,
) -> Option<GoVulnMatch> {
    if adv
        .withdrawn
        .as_deref()
        .is_some_and(|w| !w.trim().is_empty())
        || adv
            .summary
            .trim_start()
            .to_ascii_uppercase()
            .starts_with("WITHDRAWN:")
    {
        return None;
    }
    let mut matched_fixed: Option<Option<String>> = None;
    for aff in &adv.affected {
        let Some(pkg) = aff.package.as_ref() else {
            continue;
        };
        if !pkg.ecosystem.eq_ignore_ascii_case("Go") || pkg.name != mod_path {
            continue;
        }
        if let Some(fixed) = version_in_osv_ranges(installed_ver, &aff.ranges) {
            matched_fixed = Some(fixed);
            break;
        }
    }
    let fixed = matched_fixed?;
    let id = if adv.id.trim().is_empty() {
        return None;
    } else {
        adv.id.trim().to_ascii_uppercase()
    };
    let mut references = vec![format!("https://pkg.go.dev/vuln/{id}")];
    references.extend(adv.references.iter().map(|r| r.url.clone()));
    let references = sanitize_references(references, MAX_REFERENCES);
    Some(GoVulnMatch {
        id,
        aliases: adv
            .aliases
            .iter()
            .map(|a| a.trim().to_ascii_uppercase())
            .filter(|a| !a.is_empty())
            .collect(),
        summary: text(adv.summary.trim(), 240),
        details: text(adv.details.trim(), 600),
        module: mod_path.to_owned(),
        version: installed_ver.to_owned(),
        fixed,
        references,
    })
}

/// Match all `require`d modules in `mod_dir/go.mod` against `index` and verify exact OSV
/// `SEMVER` affected ranges via cached/public `https://vuln.go.dev/ID/<ID>.json` advisories.
pub(crate) async fn match_go_mod(
    toolchains: &Path,
    mod_dir: &Path,
    index: &GoVulnIndex,
    cancel: &CancellationToken,
) -> Vec<GoVulnMatch> {
    let Ok(raw_mod) = tokio::fs::read_to_string(mod_dir.join("go.mod")).await else {
        return Vec::new();
    };
    let parsed = parse_go_mod_deps(&raw_mod);
    let candidates = index.candidates_for(&parsed.requires);
    if candidates.is_empty() {
        return Vec::new();
    }

    // Deduplicate unique advisory IDs to fetch/load in bounded parallel.
    let mut unique_ids: HashMap<String, String> = HashMap::new();
    for (_, _, id, modified) in &candidates {
        let entry = unique_ids.entry(id.clone()).or_default();
        if modified.as_str() > entry.as_str() {
            *entry = modified.clone();
        }
    }
    let futs: Vec<_> = unique_ids
        .into_iter()
        .map(|(id, modified)| async move {
            let adv = load_advisory(toolchains, &id, &modified, cancel).await;
            Ok::<_, otto_core::Error>((id, adv))
        })
        .collect();
    let loaded = crate::engine::try_join_bounded(futs, MAX_CONCURRENT_ADVISORY_FETCHES)
        .await
        .unwrap_or_default();
    let advisories: HashMap<String, OsvAdvisory> = loaded
        .into_iter()
        .filter_map(|(id, opt)| opt.map(|a| (id, a)))
        .collect();

    let mut matches = Vec::new();
    for (mod_path, installed_ver, id, _) in candidates {
        if let Some(adv) = advisories.get(&id) {
            if let Some(hit) = evaluate_advisory_against_module(adv, &mod_path, &installed_ver) {
                matches.push(hit);
            }
        }
    }
    matches
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn parse_go_mod_handles_requires_replaces_and_local_paths() {
        let content = r#"
module example.com/wallet

go 1.24.2

require (
    github.com/andybalholm/brotli v1.2.6 // indirect
    github.com/replaced/upstream v1.0.0
    github.com/local/fork v0.1.0
)

require github.com/single/dep v2.3.4

replace (
    github.com/replaced/upstream v1.0.0 => github.com/replaced/patched v1.2.0
    github.com/local/fork => ../local-fork
)
"#;
        let parsed = parse_go_mod_deps(content);
        assert_eq!(parsed.go_version, Some((1, 24)));
        assert!(parsed
            .requires
            .contains(&("github.com/andybalholm/brotli".into(), "v1.2.6".into())));
        assert!(parsed
            .requires
            .contains(&("github.com/replaced/patched".into(), "v1.2.0".into())));
        assert!(parsed
            .requires
            .contains(&("github.com/single/dep".into(), "v2.3.4".into())));
        assert!(!parsed
            .requires
            .iter()
            .any(|(m, _)| m == "github.com/local/fork" || m == "github.com/replaced/upstream"));
    }

    #[test]
    fn go_semver_and_osv_ranges_match_accurately() {
        assert_eq!(compare_go_semver("v1.2.6", "1.2.7"), Some(Ordering::Less));
        assert_eq!(compare_go_semver("v1.2.7", "1.2.7"), Some(Ordering::Equal));
        assert_eq!(
            compare_go_semver("v1.2.7-rc.1", "v1.2.7"),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_go_semver(
                "v0.0.0-20230101120000-abcdef123456",
                "v0.0.0-20240101120000-123456abcdef"
            ),
            Some(Ordering::Less)
        );

        let ranges = vec![OsvRange {
            range_type: "SEMVER".into(),
            events: vec![
                OsvEvent {
                    introduced: Some("0".into()),
                    fixed: None,
                    last_affected: None,
                },
                OsvEvent {
                    introduced: None,
                    fixed: Some("1.2.7".into()),
                    last_affected: None,
                },
            ],
        }];
        assert_eq!(
            version_in_osv_ranges("v1.2.6", &ranges),
            Some(Some("1.2.7".into()))
        );
        assert_eq!(version_in_osv_ranges("v1.2.7", &ranges), None);
        assert_eq!(version_in_osv_ranges("v1.3.0", &ranges), None);
    }

    #[tokio::test]
    async fn match_go_mod_uses_local_cached_index_and_advisories_offline() {
        let tmp = tempfile::tempdir().unwrap();
        let tc = tmp.path().join("tc");
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(vulndb_dir(&tc).join("advisories")).unwrap();
        std::fs::create_dir_all(&repo).unwrap();

        let index_json = serde_json::json!([
            {
                "path": "github.com/andybalholm/brotli",
                "vulns": [{"id": "GO-2026-6888", "modified": "2026-11-05T22:55:15Z", "fixed": "1.2.7"}]
            }
        ]);
        let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(index_json.to_string().as_bytes()).unwrap();
        let gz = enc.finish().unwrap();
        std::fs::write(vulndb_dir(&tc).join("modules.json.gz"), &gz).unwrap();

        let advisory_json = serde_json::json!({
            "id": "GO-2026-6888",
            "modified": "2026-11-05T22:55:15Z",
            "aliases": ["CVE-2026-111497", "GHSA-c9gr-gmg4-2vqv"],
            "summary": "Excessive memory allocation in brotli",
            "details": "Crafted brotli stream DoS.",
            "affected": [{
                "package": {"name": "github.com/andybalholm/brotli", "ecosystem": "Go"},
                "ranges": [{"type": "SEMVER", "events": [{"introduced": "0"}, {"fixed": "1.2.7"}]}]
            }],
            "references": [{"url": "https://github.com/andybalholm/brotli/security/advisories/GHSA-c9gr-gmg4-2vqv"}]
        });
        std::fs::write(
            vulndb_dir(&tc).join("advisories").join("GO-2026-6888.json"),
            advisory_json.to_string(),
        )
        .unwrap();

        std::fs::write(
            repo.join("go.mod"),
            "module example.com/wallet\n\ngo 1.24\n\nrequire github.com/andybalholm/brotli v1.2.6 // indirect\n",
        )
        .unwrap();

        let cancel = CancellationToken::new();
        let idx = load_module_index(&tc, &cancel).await.expect("cached index");
        let hits = match_go_mod(&tc, &repo, &idx, &cancel).await;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "GO-2026-6888");
        assert_eq!(hits[0].module, "github.com/andybalholm/brotli");
        assert_eq!(hits[0].version, "v1.2.6");
        assert_eq!(hits[0].fixed.as_deref(), Some("1.2.7"));
        assert!(hits[0].aliases.contains(&"CVE-2026-111497".to_owned()));

        // Upgrading to v1.2.7 produces 0 candidates and 0 hits.
        std::fs::write(
            repo.join("go.mod"),
            "module example.com/wallet\n\ngo 1.24\n\nrequire github.com/andybalholm/brotli v1.2.7\n",
        )
        .unwrap();
        assert!(match_go_mod(&tc, &repo, &idx, &cancel).await.is_empty());
    }

    #[test]
    fn withdrawn_advisories_are_skipped() {
        let withdrawn_field: OsvAdvisory = serde_json::from_value(serde_json::json!({
            "id": "GO-2026-6278",
            "withdrawn": "2026-12-09T18:45:06Z",
            "aliases": ["GHSA-w67g-5rqw-f597"],
            "summary": "WITHDRAWN: Gorilla WebSocket PRNG",
            "affected": [{
                "package": {"name": "github.com/gorilla/websocket", "ecosystem": "Go"},
                "ranges": [{"type": "SEMVER", "events": [{"introduced": "1.5.3"}, {"fixed": "1.5.4"}]}]
            }]
        }))
        .unwrap();
        assert!(evaluate_advisory_against_module(
            &withdrawn_field,
            "github.com/gorilla/websocket",
            "v1.5.3"
        )
        .is_none());

        let withdrawn_prefix: OsvAdvisory = serde_json::from_value(serde_json::json!({
            "id": "GO-2026-9999",
            "summary": "withdrawn: invalid report",
            "affected": [{
                "package": {"name": "example.com/foo", "ecosystem": "Go"},
                "ranges": [{"type": "SEMVER", "events": [{"introduced": "0"}, {"fixed": "2.0.0"}]}]
            }]
        }))
        .unwrap();
        assert!(
            evaluate_advisory_against_module(&withdrawn_prefix, "example.com/foo", "v1.0.0")
                .is_none()
        );
    }
}
