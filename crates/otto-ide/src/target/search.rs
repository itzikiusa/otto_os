//! Fast multi-file search (`files`, `text`, `symbols`, `all`) across primary and
//! attached project roots on local and SSH targets.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use otto_core::{Error, Result};
use regex::{Regex, RegexBuilder};

use crate::types::{IdeSearchItem, IdeSearchItemKind, IdeSearchMode, IdeSearchReq, IdeSearchResp};

use super::fs_ops::resolve_local_existing_in_roots;
pub(super) use super::search_replace::{replace_local_sync, replace_remote_ssh, search_remote_ssh};
use super::{enforce_non_root_path, MAX_SEARCH_FILE_BYTES};

/// Bounded TTL fallback for cached per-root file lists. FS watcher events and
/// local IDE file mutations invalidate immediately; this bounds staleness for
/// unwatched roots.
const FILE_INDEX_TTL: Duration = Duration::from_secs(15);
/// Hard cap on cached roots so long-lived daemons cannot grow memory unbounded.
const FILE_INDEX_MAX_ROOTS: usize = 64;

#[derive(Clone, Hash, PartialEq, Eq)]
struct FileIndexKey {
    raw_root: PathBuf,
    canon_root: PathBuf,
    restricted: bool,
}

struct FileIndexEntry {
    /// `(canonical_dedup_path, display_or_full_path)` per indexed file.
    files: Arc<Vec<(PathBuf, String)>>,
    walked_cap: usize,
    built_at: Instant,
}

fn file_index_cache() -> &'static Mutex<HashMap<FileIndexKey, FileIndexEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<FileIndexKey, FileIndexEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
static FILE_INDEX_WALKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Drop cached file indexes covering `path` (an FS watcher root or mutated
/// project root). Matches both exact roots and parent/child relationships so
/// a change inside a subdirectory or at a root always invalidates cleanly.
#[allow(clippy::disallowed_methods)]
pub(crate) fn invalidate_file_index_cache(path: &Path) {
    let canon = path.canonicalize().ok();
    let mut cache = file_index_cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|k, _| {
        let overlaps = |a: &Path, b: &Path| a == b || a.starts_with(b) || b.starts_with(a);
        let matches_raw = overlaps(&k.raw_root, path) || overlaps(&k.canon_root, path);
        let matches_canon = canon
            .as_deref()
            .is_some_and(|c| overlaps(&k.raw_root, c) || overlaps(&k.canon_root, c));
        !(matches_raw || matches_canon)
    });
}

#[allow(clippy::disallowed_methods)]
fn cached_root_files(root: &Path, restricted: bool, cap: usize) -> Arc<Vec<(PathBuf, String)>> {
    let canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let key = FileIndexKey {
        raw_root: root.to_path_buf(),
        canon_root: canon,
        restricted,
    };
    {
        let mut cache = file_index_cache().lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|_, v| v.built_at.elapsed() < FILE_INDEX_TTL);
        if let Some(entry) = cache.get(&key) {
            let sufficient = entry.walked_cap >= cap || entry.files.len() < entry.walked_cap;
            if sufficient {
                return Arc::clone(&entry.files);
            }
        }
    }

    #[cfg(test)]
    FILE_INDEX_WALKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    let walked_cap = cap.max(15_000);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    walk_one_root(root, root, restricted, walked_cap, &mut seen, &mut out);
    let files = Arc::new(out);

    let mut cache = file_index_cache().lock().unwrap_or_else(|e| e.into_inner());
    if !cache.contains_key(&key) && cache.len() >= FILE_INDEX_MAX_ROOTS {
        if let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, e)| e.built_at)
            .map(|(k, _)| k.clone())
        {
            cache.remove(&oldest);
        }
    }
    cache.insert(
        key,
        FileIndexEntry {
            files: Arc::clone(&files),
            walked_cap,
            built_at: Instant::now(),
        },
    );
    files
}

pub(super) fn build_matcher(
    query: &str,
    use_regex: bool,
    case_sensitive: bool,
    whole_word: bool,
) -> Result<Regex> {
    let core = if use_regex {
        query.to_string()
    } else {
        regex::escape(query)
    };
    let pattern = if whole_word {
        let lead_word = use_regex
            || query
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        let tail_word = use_regex
            || query
                .chars()
                .last()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        let prefix = if lead_word { r"\b" } else { "" };
        let suffix = if tail_word { r"\b" } else { "" };
        format!("{prefix}(?:{core}){suffix}")
    } else {
        core
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(!case_sensitive)
        .multi_line(true)
        .crlf(true)
        .build()
        .map_err(|e| Error::Invalid(format!("invalid search pattern: {e}")))
}

enum CompiledMask {
    Any,
    Ext(String),
    Regex { full_path: bool, re: Regex },
    Never,
}

impl CompiledMask {
    fn compile(mask: &str) -> Self {
        if mask == "*" || mask == "**" || mask == "**/*" {
            return Self::Any;
        }
        if let Some(ext) = mask.strip_prefix("*.") {
            if !ext.contains('*') && !ext.contains('/') && !ext.contains('?') {
                return Self::Ext(ext.to_ascii_lowercase());
            }
        }
        let full_path = mask.contains('/');
        let mut rx = String::from("^");
        let chars: Vec<char> = mask.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '*' && i + 1 < chars.len() && chars[i + 1] == '*' {
                rx.push_str(".*");
                i += 2;
                if i < chars.len() && chars[i] == '/' {
                    i += 1;
                }
            } else if chars[i] == '*' {
                rx.push_str("[^/]*");
                i += 1;
            } else if chars[i] == '?' {
                rx.push('.');
                i += 1;
            } else {
                rx.push_str(&regex::escape(&chars[i].to_string()));
                i += 1;
            }
        }
        rx.push('$');
        match RegexBuilder::new(&rx).case_insensitive(true).build() {
            Ok(re) => Self::Regex { full_path, re },
            Err(_) => Self::Never,
        }
    }

    fn matches(&self, rel_path: &str) -> bool {
        let base = rel_path.rsplit('/').next().unwrap_or(rel_path);
        match self {
            Self::Any => true,
            Self::Ext(ext) => base
                .rsplit_once('.')
                .is_some_and(|(_, e)| e.eq_ignore_ascii_case(ext)),
            Self::Regex { full_path, re } => {
                let target = if *full_path { rel_path } else { base };
                re.is_match(target)
            }
            Self::Never => false,
        }
    }
}

pub(super) struct CompiledFileGlob {
    positives: Vec<CompiledMask>,
    negatives: Vec<CompiledMask>,
}

impl CompiledFileGlob {
    pub(super) fn compile(file_glob: Option<&str>) -> Self {
        let Some(glob) = file_glob.map(str::trim).filter(|g| !g.is_empty()) else {
            return Self {
                positives: Vec::new(),
                negatives: Vec::new(),
            };
        };
        let mut positives = Vec::new();
        let mut negatives = Vec::new();
        for raw_part in glob
            .split([',', ';'])
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            if let Some(neg) = raw_part.strip_prefix('!').map(str::trim) {
                if !neg.is_empty() {
                    negatives.push(CompiledMask::compile(neg));
                }
            } else {
                positives.push(CompiledMask::compile(raw_part));
            }
        }
        Self {
            positives,
            negatives,
        }
    }

    pub(super) fn matches(&self, rel_path: &str) -> bool {
        if self.negatives.iter().any(|m| m.matches(rel_path)) {
            return false;
        }
        if self.positives.is_empty() {
            return true;
        }
        self.positives.iter().any(|m| m.matches(rel_path))
    }
}

/// Distinguish generated root/module build output directories (`target/`, `build/`,
/// `dist/`) from tracked source packages like `internal/target/` or `pkg/build/`.
#[allow(clippy::disallowed_methods)]
pub(crate) fn is_generated_build_dir(dir_path: &Path, dir_name: &str, owning_root: &Path) -> bool {
    if dir_path.parent() == Some(owning_root) {
        return matches!(dir_name, "target" | "build" | "dist");
    }
    let Some(parent) = dir_path.parent() else {
        return false;
    };
    match dir_name {
        "target" => {
            dir_path.join("CACHEDIR.TAG").is_file()
                || dir_path.join(".rustc_info.json").is_file()
                || parent.join("Cargo.toml").is_file()
                || parent.join("pom.xml").is_file()
        }
        "build" => [
            "build.gradle",
            "build.gradle.kts",
            "CMakeLists.txt",
            "package.json",
        ]
        .iter()
        .any(|m| parent.join(m).is_file()),
        "dist" => ["package.json", "tsconfig.json", "pyproject.toml"]
            .iter()
            .any(|m| parent.join(m).is_file()),
        _ => false,
    }
}

#[allow(clippy::disallowed_methods)] // runs inside spawn_blocking
pub(super) fn collect_local_files_multi(
    root: &Path,
    additional_roots: &[PathBuf],
    restricted: bool,
    scope_path: Option<&str>,
    cap: usize,
) -> Result<Vec<String>> {
    if let Some(sp) = scope_path.map(str::trim).filter(|s| !s.is_empty()) {
        let (canon_scope, matched_root) =
            resolve_local_existing_in_roots(root, additional_roots, !restricted, sp)?;
        if canon_scope.is_file() {
            return Ok(vec![canon_scope.to_string_lossy().into_owned()]);
        }
        let canon_matched = matched_root
            .canonicalize()
            .unwrap_or_else(|_| matched_root.clone());
        if canon_scope == canon_matched {
            let cached = cached_root_files(&matched_root, restricted, cap);
            return Ok(cached.iter().take(cap).map(|(_, p)| p.clone()).collect());
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        walk_one_root(
            &canon_scope,
            &matched_root,
            restricted,
            cap,
            &mut seen,
            &mut out,
        );
        return Ok(out.into_iter().map(|(_, p)| p).collect());
    }

    if additional_roots.is_empty() {
        let cached = cached_root_files(root, restricted, cap);
        return Ok(cached.iter().take(cap).map(|(_, p)| p.clone()).collect());
    }

    let mut out = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for r in std::iter::once(root).chain(additional_roots.iter().map(PathBuf::as_path)) {
        if out.len() >= cap {
            break;
        }
        let cached = cached_root_files(r, restricted, cap);
        for (canon, full) in cached.iter() {
            if out.len() >= cap {
                break;
            }
            if seen.insert(canon.clone()) {
                out.push(full.clone());
            }
        }
    }
    Ok(out)
}

#[allow(clippy::disallowed_methods)]
fn walk_one_root(
    scan_dir: &Path,
    owning_root: &Path,
    restricted: bool,
    cap: usize,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<(PathBuf, String)>,
) {
    let root_buf = owning_root.to_path_buf();
    // The walk follows no symlinks, so a file's canonical path is the canonical scan
    // dir joined with its relative path: one realpath per root, not one per file.
    let canon_scan = scan_dir
        .canonicalize()
        .unwrap_or_else(|_| scan_dir.to_path_buf());
    let walker = ignore::WalkBuilder::new(scan_dir)
        .hidden(false)
        .git_ignore(true)
        .filter_entry(move |entry| {
            if entry.depth() == 0 {
                return true;
            }
            if !entry.file_type().is_some_and(|ft| ft.is_dir()) {
                return true;
            }
            let name = entry.file_name().to_string_lossy();
            match name.as_ref() {
                ".git" | "node_modules" | ".svelte-kit" | "__pycache__" | ".venv" => false,
                "target" | "build" | "dist" => {
                    !is_generated_build_dir(entry.path(), name.as_ref(), &root_buf)
                }
                _ => true,
            }
        })
        .build();

    for entry in walker.flatten() {
        if out.len() >= cap {
            break;
        }
        let Some(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let p = entry.path();
        if restricted {
            let Ok(canon) = p.canonicalize() else {
                continue;
            };
            if !canon.starts_with(owning_root) || enforce_non_root_path(&canon).is_err() {
                continue;
            }
            if seen.insert(canon.clone()) {
                let path_str = canon.to_string_lossy().into_owned();
                out.push((canon, path_str));
            }
        } else {
            let canon = p
                .strip_prefix(scan_dir)
                .map_or_else(|_| p.to_path_buf(), |rel| canon_scan.join(rel));
            if seen.insert(canon.clone()) {
                out.push((canon, p.to_string_lossy().into_owned()));
            }
        }
    }
}

pub(super) fn display_rel_path(p: &Path, root: &Path, additional_roots: &[PathBuf]) -> String {
    if let Ok(r) = p.strip_prefix(root) {
        return r.to_string_lossy().replace('\\', "/");
    }
    for extra in additional_roots {
        if let Ok(r) = p.strip_prefix(extra) {
            let prefix = extra
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("attached");
            return format!("{prefix}/{}", r.to_string_lossy().replace('\\', "/"));
        }
    }
    p.to_string_lossy().into_owned()
}

/// Separate per-kind quotas in `All` mode (target 25 files / 25 symbols / 30 text
/// at limit = 80), scaling proportionally with `limit` so one noisy kind never
/// crowds out another.
fn all_mode_quotas(limit: usize) -> (usize, usize, usize) {
    match limit {
        0 => (0, 0, 0),
        1 => (1, 0, 0),
        2 => (1, 1, 0),
        3 => (1, 1, 1),
        _ => {
            let files_q = ((limit * 25) / 80).max(1).min(limit);
            let symbols_q = ((limit * 25) / 80).max(1).min(limit - files_q);
            let text_q = limit.saturating_sub(files_q + symbols_q);
            (files_q, symbols_q, text_q)
        }
    }
}

/// Fast O(n) check whether `q` is a subsequence of `c`, returning `false`
/// immediately for non-matching candidates before allocating DP buffers.
fn is_subsequence(q: &[char], c: &[char]) -> bool {
    if q.is_empty() || q.len() > c.len() {
        return false;
    }
    let mut qi = 0;
    for &ch in c {
        if ch == q[qi] {
            qi += 1;
            if qi == q.len() {
                return true;
            }
        }
    }
    false
}

fn is_word_boundary(orig: &[char], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = orig[idx - 1];
    let cur = orig[idx];
    matches!(prev, '/' | '\\' | '_' | '-' | '.' | ' ')
        || (prev.is_lowercase() && cur.is_uppercase())
}

/// Fuzzy subsequence match + alignment score. Rewards consecutive characters,
/// word/CamelCase boundaries (so `ideed` → `IdeEditorArea.svelte` and `wfpage` →
/// `WorkflowPage.svelte`), exact case matches, and shorter candidates.
pub(crate) fn fuzzy_subsequence_score(
    query: &str,
    candidate: &str,
    case_sensitive: bool,
) -> Option<i32> {
    if query.is_empty() || candidate.is_empty() {
        return None;
    }
    let orig_q: Vec<char> = query.chars().collect();
    let orig_c: Vec<char> = candidate.chars().collect();
    let q: Vec<char> = if case_sensitive {
        orig_q.clone()
    } else {
        orig_q.iter().flat_map(|c| c.to_lowercase()).collect()
    };
    let c: Vec<char> = if case_sensitive {
        orig_c.clone()
    } else {
        orig_c.iter().flat_map(|ch| ch.to_lowercase()).collect()
    };
    if !is_subsequence(&q, &c) {
        return None;
    }

    let q_len = q.len();
    let c_len = c.len();
    // Use O(q * c) DP for typical filenames/identifiers; fall back to greedy for
    // unusually long strings so memory and CPU stay tightly bounded.
    if q_len.saturating_mul(c_len) <= 16_384 && orig_c.len() == c_len && orig_q.len() == q_len {
        const NEG_INF: i32 = i32::MIN / 4;
        let mut prev_row = vec![NEG_INF; c_len];
        let mut curr_row = vec![NEG_INF; c_len];

        for j in 0..c_len {
            if c[j] == q[0] {
                let mut bonus = -(j as i32);
                if is_word_boundary(&orig_c, j) {
                    bonus += 20;
                }
                if orig_c[j] == orig_q[0] {
                    bonus += 2;
                }
                prev_row[j] = bonus;
            }
        }

        for i in 1..q_len {
            curr_row.fill(NEG_INF);
            let mut best_before = NEG_INF;
            for j in 0..c_len {
                if j > 0 && prev_row[j - 1] > best_before {
                    best_before = prev_row[j - 1];
                }
                if c[j] == q[i] && best_before > NEG_INF {
                    let mut bonus = 0;
                    if is_word_boundary(&orig_c, j) {
                        bonus += 20;
                    }
                    if orig_c[j] == orig_q[i] {
                        bonus += 2;
                    }
                    let gap_score = best_before - 1 + bonus;
                    let consec_score = if j > 0 && prev_row[j - 1] > NEG_INF {
                        prev_row[j - 1] + 15 + bonus
                    } else {
                        NEG_INF
                    };
                    curr_row[j] = gap_score.max(consec_score);
                }
            }
            std::mem::swap(&mut prev_row, &mut curr_row);
        }

        let best = prev_row.into_iter().max().unwrap_or(NEG_INF);
        if best <= NEG_INF / 2 {
            return None;
        }
        return Some(best - (c_len as i32 / 2));
    }

    // Greedy fallback for very long strings.
    let mut qi = 0;
    let mut score = 0i32;
    let mut last_match: Option<usize> = None;
    for (ci, &ch) in c.iter().enumerate() {
        if ch == q[qi] {
            if last_match == Some(ci.saturating_sub(1)) {
                score += 15;
            } else if last_match.is_some() {
                score -= 1;
            }
            if ci < orig_c.len() && is_word_boundary(&orig_c, ci) {
                score += 20;
            }
            last_match = Some(ci);
            qi += 1;
            if qi == q.len() {
                break;
            }
        }
    }
    Some(score - (c_len as i32 / 2))
}

/// Rank a file candidate against a plain (non-regex, non-whole-word) query.
/// Tiers are strictly non-overlapping:
/// exact basename > exact stem > prefix basename > substring basename >
/// fuzzy basename > path substring > fuzzy path.
pub(crate) fn score_file_match(query: &str, rel_path: &str, case_sensitive: bool) -> Option<i32> {
    if query.is_empty() {
        return None;
    }
    let base = rel_path.rsplit('/').next().unwrap_or(rel_path);
    let stem = base.rsplit_once('.').map_or(base, |(s, _)| s);

    let (q_cmp, base_cmp, stem_cmp, rel_cmp);
    let (q_s, b_s, s_s, r_s) = if case_sensitive {
        (query, base, stem, rel_path)
    } else {
        q_cmp = query.to_lowercase();
        base_cmp = base.to_lowercase();
        stem_cmp = stem.to_lowercase();
        rel_cmp = rel_path.to_lowercase();
        (
            q_cmp.as_str(),
            base_cmp.as_str(),
            stem_cmp.as_str(),
            rel_cmp.as_str(),
        )
    };

    if b_s == q_s {
        return Some(600_000);
    }
    if s_s == q_s {
        return Some(550_000);
    }
    if b_s.starts_with(q_s) {
        return Some(500_000 - (base.len() as i32).min(10_000));
    }
    if let Some(pos) = b_s.find(q_s) {
        return Some(400_000 - (pos as i32 * 4).min(10_000) - (base.len() as i32).min(10_000));
    }
    if let Some(fz) = fuzzy_subsequence_score(query, base, case_sensitive) {
        return Some(300_000 + fz.clamp(-50_000, 50_000));
    }
    if let Some(pos) = r_s.find(q_s) {
        return Some(200_000 - (pos as i32 * 2).min(10_000) - (rel_path.len() as i32).min(10_000));
    }
    fuzzy_subsequence_score(query, rel_path, case_sensitive)
        .map(|fz| 100_000 + fz.clamp(-50_000, 50_000))
}

/// Rank a symbol name against a plain (non-regex, non-whole-word) query.
/// exact > prefix > substring > fuzzy subsequence.
pub(crate) fn score_symbol_match(query: &str, sym_name: &str, case_sensitive: bool) -> Option<i32> {
    if query.is_empty() || sym_name.is_empty() {
        return None;
    }
    let (q_cmp, s_cmp);
    let (q_s, s_s) = if case_sensitive {
        (query, sym_name)
    } else {
        q_cmp = query.to_lowercase();
        s_cmp = sym_name.to_lowercase();
        (q_cmp.as_str(), s_cmp.as_str())
    };
    if s_s == q_s {
        return Some(600_000);
    }
    if s_s.starts_with(q_s) {
        return Some(500_000 - (sym_name.len() as i32).min(10_000));
    }
    if let Some(pos) = s_s.find(q_s) {
        return Some(400_000 - (pos as i32 * 4).min(10_000) - (sym_name.len() as i32).min(10_000));
    }
    fuzzy_subsequence_score(query, sym_name, case_sensitive)
        .map(|fz| 300_000 + fz.clamp(-50_000, 50_000))
}

#[allow(clippy::disallowed_methods)] // runs inside spawn_blocking
pub(super) fn search_local_sync(
    root: &Path,
    additional_roots: &[PathBuf],
    restricted: bool,
    req: &IdeSearchReq,
    limit: usize,
) -> Result<IdeSearchResp> {
    let files = collect_local_files_multi(
        root,
        additional_roots,
        restricted,
        req.scope_path.as_deref(),
        15_000,
    )?;
    let matcher = build_matcher(&req.query, req.regex, req.case_sensitive, req.whole_word)?;
    let compiled_glob = CompiledFileGlob::compile(req.file_glob.as_deref());
    let use_fuzzy = !req.regex && !req.whole_word;
    let want_files = matches!(req.mode, IdeSearchMode::Files | IdeSearchMode::All);
    let want_symbols = matches!(req.mode, IdeSearchMode::Symbols | IdeSearchMode::All);
    let want_text = matches!(req.mode, IdeSearchMode::Text | IdeSearchMode::All);

    let (files_quota, symbols_quota, text_quota) = if matches!(req.mode, IdeSearchMode::All) {
        all_mode_quotas(limit)
    } else {
        (
            if want_files { limit } else { 0 },
            if want_symbols { limit } else { 0 },
            if want_text { limit } else { 0 },
        )
    };

    // Pre-filter files by compiled glob once so both passes see the exact same
    // candidate set.
    let mut eligible: Vec<(&str, String)> = Vec::with_capacity(files.len());
    for full_path in &files {
        let rel = display_rel_path(Path::new(full_path), root, additional_roots);
        if compiled_glob.matches(&rel) {
            eligible.push((full_path.as_str(), rel));
        }
    }

    // Pass 1 (cheap, in-memory): score and rank ALL matching filenames before
    // scanning any file bodies, so noisy text/symbol hits can never drop files.
    let mut file_items: Vec<IdeSearchItem> = Vec::new();
    let mut files_truncated = false;
    if want_files && files_quota > 0 {
        let mut scored_files: Vec<(i32, usize, IdeSearchItem)> = Vec::new();
        for (full_path, rel) in &eligible {
            let score = if use_fuzzy {
                score_file_match(&req.query, rel, req.case_sensitive)
            } else if matcher.is_match(rel) {
                Some(0)
            } else {
                None
            };
            if let Some(score) = score {
                scored_files.push((
                    score,
                    rel.len(),
                    IdeSearchItem {
                        kind: IdeSearchItemKind::File,
                        path: (*full_path).to_string(),
                        line: None,
                        column: None,
                        preview: rel.clone(),
                        symbol_kind: None,
                        container: None,
                    },
                ));
            }
        }
        if use_fuzzy {
            scored_files.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.2.preview.cmp(&b.2.preview))
            });
        }
        if scored_files.len() > files_quota {
            files_truncated = true;
            scored_files.truncate(files_quota);
        }
        file_items = scored_files.into_iter().map(|(_, _, item)| item).collect();
    }

    // Pass 2: scan file bodies with independent per-kind quotas for symbols and text.
    let mut symbol_candidates: Vec<(i32, IdeSearchItem)> = Vec::new();
    let mut symbols_truncated = false;
    let symbol_collect_cap = if use_fuzzy {
        symbols_quota.saturating_mul(8).max(200)
    } else {
        symbols_quota
    };

    let mut text_items: Vec<IdeSearchItem> = Vec::new();
    let mut text_truncated = false;

    if (want_symbols && symbols_quota > 0) || (want_text && text_quota > 0) {
        for (full_path, _) in &eligible {
            let need_symbols = want_symbols && symbols_quota > 0 && !symbols_truncated;
            let need_text = want_text && text_quota > 0 && !text_truncated;
            if !need_symbols && !need_text {
                break;
            }
            let p = Path::new(*full_path);
            let Ok(meta) = std::fs::metadata(p) else {
                continue;
            };
            if meta.len() > MAX_SEARCH_FILE_BYTES {
                continue;
            }
            let Ok(bytes) = std::fs::read(p) else {
                continue;
            };
            if bytes[..bytes.len().min(4096)].contains(&0) {
                continue;
            }
            let Ok(text) = std::str::from_utf8(&bytes) else {
                continue;
            };

            // Whole-file literal prefilter: safe for text (plain query) and for
            // non-fuzzy symbol queries. Fuzzy symbol queries (e.g. `ordeng` ->
            // `OrderEngine`) don't appear literally in the file body, so only
            // skip the text pass on a prefilter miss.
            let literal_hit = req.regex || matcher.is_match(text);
            if !literal_hit && (!need_symbols || !use_fuzzy) {
                continue;
            }

            if need_symbols {
                scan_symbols_in_file(
                    full_path,
                    text,
                    &req.query,
                    req.case_sensitive,
                    use_fuzzy,
                    &matcher,
                    symbol_collect_cap,
                    &mut symbol_candidates,
                    &mut symbols_truncated,
                );
            }
            if need_text && literal_hit {
                scan_text_in_file(
                    full_path,
                    text,
                    &matcher,
                    text_quota,
                    &mut text_items,
                    &mut text_truncated,
                );
            }
        }
    }

    if use_fuzzy && !symbol_candidates.is_empty() {
        symbol_candidates.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.path.cmp(&b.1.path))
                .then_with(|| a.1.line.cmp(&b.1.line))
        });
    }
    if symbol_candidates.len() > symbols_quota {
        symbols_truncated = true;
        symbol_candidates.truncate(symbols_quota);
    }

    let mut items =
        Vec::with_capacity(file_items.len() + symbol_candidates.len() + text_items.len());
    items.extend(file_items);
    items.extend(symbol_candidates.into_iter().map(|(_, item)| item));
    items.extend(text_items);

    Ok(IdeSearchResp {
        items,
        truncated: files_truncated || symbols_truncated || text_truncated,
    })
}

#[allow(clippy::too_many_arguments)]
fn scan_symbols_in_file(
    full_path: &str,
    text: &str,
    query: &str,
    case_sensitive: bool,
    use_fuzzy: bool,
    matcher: &Regex,
    cap: usize,
    items: &mut Vec<(i32, IdeSearchItem)>,
    truncated: &mut bool,
) {
    static SYM_RE: OnceLock<Regex> = OnceLock::new();
    static GO_METHOD_RE: OnceLock<Regex> = OnceLock::new();
    static SHELL_FN_RE: OnceLock<Regex> = OnceLock::new();

    let sym_re = SYM_RE.get_or_init(|| {
        Regex::new(
            r"^\s*(?:pub(?:\([^)]*\))?\s+|public\s+|private\s+|protected\s+|export\s+|default\s+|async\s+|static\s+|final\s+|abstract\s+)*(?P<kw>fn|func|function|def|class|struct|enum|trait|interface|type|record|const)\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
        )
        .unwrap()
    });
    let go_method_re = GO_METHOD_RE.get_or_init(|| {
        Regex::new(r"^\s*func\s*\([^)]+\)\s*(?P<name>[A-Za-z_][A-Za-z0-9_]*)\s*\(").unwrap()
    });
    let is_shell =
        full_path.ends_with(".sh") || full_path.ends_with(".bash") || full_path.ends_with(".zsh");
    let shell_fn_re = SHELL_FN_RE.get_or_init(|| {
        Regex::new(r"^\s*(?:function\s+)?(?P<name>[A-Za-z_][A-Za-z0-9_-]*)\s*\(\s*\)").unwrap()
    });

    for (idx, line) in text.lines().enumerate() {
        let found: Option<(&str, &str)> = if let Some(cap) = sym_re.captures(line) {
            Some((
                cap.name("kw").map_or("symbol", |m| m.as_str()),
                cap.name("name").map_or("", |m| m.as_str()),
            ))
        } else if let Some(cap) = go_method_re.captures(line) {
            Some(("method", cap.name("name").map_or("", |m| m.as_str())))
        } else if is_shell {
            shell_fn_re
                .captures(line)
                .map(|cap| ("function", cap.name("name").map_or("", |m| m.as_str())))
        } else {
            None
        };

        let Some((kw, sym_name)) = found else {
            continue;
        };
        if sym_name.is_empty() {
            continue;
        }
        let score = if use_fuzzy {
            match score_symbol_match(query, sym_name, case_sensitive) {
                Some(s) => s,
                None => continue,
            }
        } else if matcher.is_match(sym_name) {
            0
        } else {
            continue;
        };
        if items.len() >= cap {
            *truncated = true;
            return;
        }
        items.push((
            score,
            IdeSearchItem {
                kind: IdeSearchItemKind::Symbol,
                path: full_path.to_string(),
                line: Some((idx + 1) as u32),
                column: Some(1),
                preview: line.trim().chars().take(180).collect(),
                symbol_kind: Some(kw.to_string()),
                container: None,
            },
        ));
    }
}

fn scan_text_in_file(
    full_path: &str,
    text: &str,
    matcher: &Regex,
    limit: usize,
    items: &mut Vec<IdeSearchItem>,
    truncated: &mut bool,
) {
    for (idx, line) in text.lines().enumerate() {
        let Some(m) = matcher.find(line) else {
            continue;
        };
        if items.len() >= limit {
            *truncated = true;
            return;
        }
        let col = (line[..m.start()].encode_utf16().count() + 1) as u32;
        items.push(IdeSearchItem {
            kind: IdeSearchItemKind::Text,
            path: full_path.to_string(),
            line: Some((idx + 1) as u32),
            column: Some(col),
            preview: line.trim().chars().take(200).collect(),
            symbol_kind: None,
            container: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::IdeTargetSpec;
    use std::sync::atomic::Ordering;

    fn make_req(root: &Path, query: &str, mode: IdeSearchMode, limit: usize) -> IdeSearchReq {
        IdeSearchReq {
            target: IdeTargetSpec::local(root.to_string_lossy().into_owned()),
            query: query.into(),
            mode,
            case_sensitive: false,
            regex: false,
            whole_word: false,
            file_glob: None,
            scope_path: None,
            limit: Some(limit),
        }
    }

    #[test]
    fn fuzzy_file_ranking_orders_exact_prefix_fuzzy_basename_before_path_substring() {
        let exact = score_file_match("editor.rs", "src/editor.rs", false).unwrap();
        let prefix = score_file_match("editor", "src/editor_area.rs", false).unwrap();
        let fuzzy_base = score_file_match("edta", "src/EditorArea.rs", false).unwrap();
        let path_sub = score_file_match("edta", "src/edta/readme.md", false).unwrap();
        assert!(exact > prefix);
        assert!(prefix > fuzzy_base);
        assert!(fuzzy_base > path_sub);

        assert!(
            score_file_match("ideed", "ui/src/modules/ide/IdeEditorArea.svelte", false).is_some()
        );
        assert!(score_file_match(
            "wfpage",
            "ui/src/modules/workflows/WorkflowPage.svelte",
            false
        )
        .is_some());
    }

    #[test]
    fn file_index_cache_reuses_walk_and_respects_invalidation() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        std::fs::write(
            tmp.path().join("src/IdeEditorArea.svelte"),
            "<script></script>",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("src/WorkflowPage.svelte"),
            "<script></script>",
        )
        .unwrap();

        invalidate_file_index_cache(tmp.path());
        let before = FILE_INDEX_WALKS.load(Ordering::Relaxed);

        let r1 = search_local_sync(
            tmp.path(),
            &[],
            false,
            &make_req(tmp.path(), "wfpage", IdeSearchMode::Files, 50),
            50,
        )
        .unwrap();
        assert_eq!(r1.items.len(), 1);
        assert!(r1.items[0].preview.ends_with("WorkflowPage.svelte"));
        let after_first = FILE_INDEX_WALKS.load(Ordering::Relaxed);
        assert!(after_first > before, "first search must walk the root");

        let r2 = search_local_sync(
            tmp.path(),
            &[],
            false,
            &make_req(tmp.path(), "ideed", IdeSearchMode::Files, 50),
            50,
        )
        .unwrap();
        assert_eq!(r2.items.len(), 1);
        assert!(r2.items[0].preview.ends_with("IdeEditorArea.svelte"));
        assert_eq!(
            FILE_INDEX_WALKS.load(Ordering::Relaxed),
            after_first,
            "second search on same root must hit the cached file index"
        );

        std::fs::write(tmp.path().join("src/NewPanel.svelte"), "<div/>").unwrap();
        invalidate_file_index_cache(tmp.path());
        let r3 = search_local_sync(
            tmp.path(),
            &[],
            false,
            &make_req(tmp.path(), "nwpan", IdeSearchMode::Files, 50),
            50,
        )
        .unwrap();
        assert_eq!(r3.items.len(), 1);
        assert!(r3.items[0].preview.ends_with("NewPanel.svelte"));
        assert!(FILE_INDEX_WALKS.load(Ordering::Relaxed) > after_first);
    }

    #[test]
    fn all_mode_uses_per_kind_quotas_and_runs_filename_pass_first() {
        let tmp = tempfile::tempdir().unwrap();
        // A file with 100 text matches alphabetically before the matching filename & symbol.
        let noisy = (0..100)
            .map(|i| format!("let line_{i} = \"needle\";"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(tmp.path().join("aaa_noisy.rs"), noisy).unwrap();
        std::fs::write(
            tmp.path().join("zzz_needle.rs"),
            "pub fn needle_runner() {}\n",
        )
        .unwrap();

        invalidate_file_index_cache(tmp.path());
        let resp = search_local_sync(
            tmp.path(),
            &[],
            false,
            &make_req(tmp.path(), "needle", IdeSearchMode::All, 80),
            80,
        )
        .unwrap();

        let files: Vec<_> = resp
            .items
            .iter()
            .filter(|i| i.kind == IdeSearchItemKind::File)
            .collect();
        let symbols: Vec<_> = resp
            .items
            .iter()
            .filter(|i| i.kind == IdeSearchItemKind::Symbol)
            .collect();
        let texts: Vec<_> = resp
            .items
            .iter()
            .filter(|i| i.kind == IdeSearchItemKind::Text)
            .collect();

        assert!(
            files.iter().any(|i| i.preview.ends_with("zzz_needle.rs")),
            "matching filename must not be dropped by noisy text hits"
        );
        assert!(
            symbols.iter().any(|i| i.preview.contains("needle_runner")),
            "matching symbol must not be dropped by noisy text hits"
        );
        assert_eq!(texts.len(), 30, "text quota at limit=80 should be 30");
        assert!(resp.truncated);
    }

    #[test]
    fn fuzzy_symbol_search_finds_camelcase_subsequence() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("engine.rs"),
            "pub struct OrderEngine {}\npub fn compute_total_amount() -> i32 { 0 }\n",
        )
        .unwrap();

        invalidate_file_index_cache(tmp.path());
        let resp = search_local_sync(
            tmp.path(),
            &[],
            false,
            &make_req(tmp.path(), "ordeng", IdeSearchMode::Symbols, 20),
            20,
        )
        .unwrap();
        assert_eq!(resp.items.len(), 1);
        assert_eq!(resp.items[0].kind, IdeSearchItemKind::Symbol);
        assert!(resp.items[0].preview.contains("OrderEngine"));
    }
}
