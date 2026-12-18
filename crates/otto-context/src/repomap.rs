//! Aider-style repo map: a ranked, concise list of a repository's most
//! important symbols, built with tree-sitter + a PageRank over the file
//! reference graph. Injected (opt-in) into the agent's context so it gets an
//! architectural overview without reading the whole tree.
//!
//! Design notes (deliberately defensive — this runs on the synchronous spawn
//! path):
//! - **panic-free**: every tree-sitter call is fallible-handled; a grammar/parse
//!   error skips the file, never unwinds.
//! - **bounded**: caps on file count, per-file size and a wall-clock budget, so a
//!   huge repo can't stall a session spawn.
//! - **grammar-agnostic extraction**: a single tree walk collects definitions
//!   (named nodes whose kind is a known def kind) and references (identifier
//!   nodes), so no per-language query has to compile.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tree_sitter::{Language, Node, Parser};

/// Tunables for [`build_repo_map`].
#[derive(Debug, Clone)]
pub struct RepoMapOptions {
    /// Max files to parse (cheapest cap; a huge repo stops here).
    pub max_files: usize,
    /// Skip files larger than this (generated/minified blobs).
    pub max_file_bytes: u64,
    /// Cap on emitted markdown lines (keeps the injected block small).
    pub max_lines: usize,
    /// Wall-clock budget; the walk stops early and returns a partial map.
    pub budget: Duration,
}

impl Default for RepoMapOptions {
    fn default() -> Self {
        Self {
            max_files: 400,
            max_file_bytes: 256 * 1024,
            max_lines: 100,
            budget: Duration::from_millis(400),
        }
    }
}

/// A definition discovered in a file.
struct Def {
    name: String,
    line: usize, // 0-based
    signature: String,
}

/// One file's extracted symbols.
struct FileSyms {
    rel: String,
    defs: Vec<Def>,
    refs: HashMap<String, usize>, // identifier -> occurrence count
}

/// Named-node kinds we treat as a definition across the supported grammars. A
/// kind that doesn't exist in a given grammar simply never matches.
#[inline]
fn is_def_kind(kind: &str) -> bool {
    matches!(
        kind,
        // Rust
        "function_item"
            | "struct_item"
            | "enum_item"
            | "trait_item"
            | "impl_item"
            | "mod_item"
            | "type_item"
            | "macro_definition"
            // TS / JS
            | "function_declaration"
            | "generator_function_declaration"
            | "class_declaration"
            | "abstract_class_declaration"
            | "method_definition"
            | "interface_declaration"
            | "type_alias_declaration"
            | "enum_declaration"
            // Python
            | "function_definition"
            | "class_definition"
            // Go
            | "method_declaration"
            | "type_spec"
    )
}

/// Node kinds that name a referenced symbol.
#[inline]
fn is_ident_kind(kind: &str) -> bool {
    matches!(
        kind,
        "identifier" | "type_identifier" | "field_identifier" | "property_identifier"
    )
}

#[derive(Clone, Copy)]
enum LangKind {
    Rust = 0,
    TypeScript = 1,
    Tsx = 2,
    JavaScript = 3,
    Python = 4,
    Go = 5,
}

impl LangKind {
    const COUNT: usize = 6;

    fn from_ext(ext: &str) -> Option<Self> {
        match ext {
            "rs" => Some(Self::Rust),
            "ts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "py" => Some(Self::Python),
            "go" => Some(Self::Go),
            _ => None,
        }
    }

    fn language(self) -> Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::Go => tree_sitter_go::LANGUAGE.into(),
        }
    }
}

thread_local! {
    /// Reused per-language tree-sitter `Parser`s on each worker thread so we
    /// never allocate/teardown a C parser or rebind grammar tables per file.
    static PARSERS: RefCell<[Option<Parser>; LangKind::COUNT]> =
        const { RefCell::new([None, None, None, None, None, None]) };
}

/// Pull the defined name out of a def node: prefer the `name` field, fall back
/// to the `type` field (Rust `impl`) or the first identifier-ish named child.
fn def_name<'a>(node: Node<'a>, src: &'a [u8]) -> Option<(String, Node<'a>)> {
    let name_node = node
        .child_by_field_name("name")
        .or_else(|| node.child_by_field_name("type"))
        .or_else(|| {
            (0..node.named_child_count())
                .filter_map(|i| node.named_child(u32::try_from(i).ok()?))
                .find(|c| is_ident_kind(c.kind()))
        })?;
    let text = name_node.utf8_text(src).ok()?;
    if text.trim().is_empty() {
        return None;
    }
    Some((text.to_string(), name_node))
}

/// Extract the trimmed source line containing `byte_offset`, truncated to at
/// most 120 UTF-8 bytes with a trailing `…`, without eagerly splitting the
/// entire file into a `Vec<&str>`.
fn signature_at_byte(src: &[u8], byte_offset: usize) -> String {
    let pos = byte_offset.min(src.len());
    let line_start = src[..pos]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    let line_end = src[pos..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(src.len(), |i| pos + i);
    let line = std::str::from_utf8(&src[line_start..line_end]).unwrap_or("");
    let t = line.trim();
    if t.len() > 120 {
        format!("{}…", &t[..t.floor_char_boundary(120)])
    } else {
        t.to_string()
    }
}

/// Walk a parsed tree collecting definitions + references with a single
/// reusable `TreeCursor` (zero per-node `node.walk()` or stack allocations).
/// Node-count bounded so a pathological tree can't run away.
fn collect(root: Node, src: &[u8]) -> (Vec<Def>, HashMap<String, usize>) {
    let mut defs: Vec<Def> = Vec::new();
    let mut refs: HashMap<String, usize> = HashMap::new();
    let mut cursor = root.walk();
    let mut visited = 0usize;

    'dfs: loop {
        let node = cursor.node();
        if node.is_named() {
            visited += 1;
            if visited > 200_000 {
                break;
            }
            let kind = node.kind();
            if is_def_kind(kind) {
                if let Some((name, name_node)) = def_name(node, src) {
                    let line = name_node.start_position().row;
                    let sig = signature_at_byte(src, name_node.start_byte());
                    defs.push(Def {
                        name,
                        line,
                        signature: sig,
                    });
                }
            } else if is_ident_kind(kind) {
                if let Ok(t) = node.utf8_text(src) {
                    if !t.is_empty() {
                        if let Some(cnt) = refs.get_mut(t) {
                            *cnt += 1;
                        } else {
                            refs.insert(t.to_string(), 1);
                        }
                    }
                }
            }
        }

        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break 'dfs;
            }
        }
    }
    (defs, refs)
}

/// Parse `source` for `kind` using the thread-local cached `Parser`.
fn extract_with_kind(kind: LangKind, source: &str) -> Option<(Vec<Def>, HashMap<String, usize>)> {
    let tree = PARSERS.with(|cell| {
        let mut parsers = cell.borrow_mut();
        let slot = &mut parsers[kind as usize];
        let parser = match slot.as_mut() {
            Some(p) => p,
            None => {
                let mut p = Parser::new();
                if p.set_language(&kind.language()).is_err() {
                    return None;
                }
                slot.insert(p)
            }
        };
        parser.parse(source, None)
    })?;
    Some(collect(tree.root_node(), source.as_bytes()))
}

/// Parse `source` for `ext`, returning its definitions + references. Returns
/// `None` (no panic) on any unsupported language or parse failure.
#[cfg_attr(not(test), allow(dead_code))]
fn extract(ext: &str, source: &str) -> Option<(Vec<Def>, HashMap<String, usize>)> {
    extract_with_kind(LangKind::from_ext(ext)?, source)
}

/// PageRank over the file reference graph. `edges[i]` maps target file -> weight.
/// Returns a rank per file (higher = more depended-upon).
fn pagerank(n: usize, edges: &[HashMap<usize, f64>]) -> Vec<f64> {
    if n == 0 {
        return Vec::new();
    }
    const DAMPING: f64 = 0.85;
    const ITERS: usize = 30;
    let out_weight: Vec<f64> = edges.iter().map(|e| e.values().sum::<f64>()).collect();
    let mut rank = vec![1.0 / n as f64; n];
    for _ in 0..ITERS {
        let mut next = vec![(1.0 - DAMPING) / n as f64; n];
        for (i, e) in edges.iter().enumerate() {
            if out_weight[i] <= 0.0 {
                continue;
            }
            let share = DAMPING * rank[i] / out_weight[i];
            for (&j, &w) in e {
                next[j] += share * w;
            }
        }
        rank = next;
    }
    rank
}

/// Render the ranked map to markdown, capped at `max_lines`.
fn render(
    files: Vec<FileSyms>,
    ranks: Vec<f64>,
    ref_totals: &HashMap<String, usize>,
    max_lines: usize,
) -> String {
    let mut order: Vec<usize> = (0..files.len())
        .filter(|&i| !files[i].defs.is_empty())
        .collect();
    order.sort_by(|&a, &b| {
        let ra = if ranks[a].is_finite() {
            ranks[a]
        } else {
            f64::NEG_INFINITY
        };
        let rb = if ranks[b].is_finite() {
            ranks[b]
        } else {
            f64::NEG_INFINITY
        };
        rb.total_cmp(&ra)
            .then_with(|| files[a].rel.cmp(&files[b].rel))
    });

    use std::fmt::Write as _;
    let mut out = String::with_capacity(max_lines.saturating_mul(48));
    let mut lines = 0usize;
    for fi in order {
        if lines >= max_lines {
            break;
        }
        let f = &files[fi];
        // Top defs within the file by how widely the symbol is referenced.
        let mut defs: Vec<&Def> = f.defs.iter().collect();
        defs.sort_by(|a, b| {
            ref_totals
                .get(&b.name)
                .unwrap_or(&0)
                .cmp(ref_totals.get(&a.name).unwrap_or(&0))
                .then_with(|| a.line.cmp(&b.line))
        });
        defs.dedup_by(|a, b| a.name == b.name && a.line == b.line);
        let _ = writeln!(out, "{}:", f.rel);
        lines += 1;
        for d in defs.into_iter().take(8) {
            if lines >= max_lines {
                break;
            }
            let _ = writeln!(out, "  {}: {}", d.line + 1, d.signature);
            lines += 1;
        }
    }
    let trimmed_len = out.trim_end().len();
    out.truncate(trimmed_len);
    out
}

/// Fast-path candidate collection for git repositories and git worktrees
/// (where `.git` is a file pointing to `gitdir: ...`) via `git ls-files`.
#[allow(clippy::disallowed_methods)] // sync helper inside build_repo_map (runs on blocking pool)
fn git_ls_files_candidates(
    root: &Path,
    opts: &RepoMapOptions,
    start: Instant,
) -> Option<Vec<(PathBuf, String, LangKind)>> {
    resolve_git_dir(root)?;
    let mut cmd = otto_git_cmd::hardened_command().into_std();
    let output = cmd
        .arg("-C")
        .arg(root)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let mut candidates = Vec::with_capacity(opts.max_files.min(256));
    for raw in output.stdout.split(|&b| b == 0) {
        if raw.is_empty() {
            continue;
        }
        if start.elapsed() > opts.budget || candidates.len() >= opts.max_files {
            break;
        }
        let Ok(rel) = std::str::from_utf8(raw) else {
            continue;
        };
        let Some(ext) = Path::new(rel).extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let Some(kind) = LangKind::from_ext(ext) else {
            continue;
        };
        let path = root.join(rel);
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > opts.max_file_bytes {
            continue;
        }
        candidates.push((path, rel.to_string(), kind));
    }
    Some(candidates)
}

/// Build the repo map for `root`. Returns `None` when there's nothing worth
/// mapping (no parseable definitions) or on any failure.
pub fn build_repo_map(root: &Path, opts: &RepoMapOptions) -> Option<String> {
    let start = Instant::now();
    let candidates: Vec<(PathBuf, String, LangKind)> =
        match git_ls_files_candidates(root, opts, start) {
            Some(c) if !c.is_empty() => c,
            _ => {
                let mut walked = Vec::new();
                let walker = ignore::WalkBuilder::new(root)
                    .standard_filters(true) // .gitignore, hidden, .git
                    .max_filesize(Some(opts.max_file_bytes))
                    .build();

                for entry in walker {
                    if start.elapsed() > opts.budget || walked.len() >= opts.max_files {
                        break;
                    }
                    let Ok(entry) = entry else { continue };
                    if !entry.file_type().is_some_and(|t| t.is_file()) {
                        continue;
                    }
                    let path = entry.path();
                    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                        continue;
                    };
                    let Some(kind) = LangKind::from_ext(ext) else {
                        continue;
                    };
                    let meta = entry.metadata().ok();
                    if meta.map(|m| m.len() > opts.max_file_bytes).unwrap_or(false) {
                        continue;
                    }
                    let rel = path
                        .strip_prefix(root)
                        .unwrap_or(path)
                        .to_string_lossy()
                        .to_string();
                    walked.push((path.to_path_buf(), rel, kind));
                }
                walked
            }
        };

    if candidates.is_empty() {
        return None;
    }

    let parse_one = |path: &Path, rel: &str, kind: LangKind| -> Option<FileSyms> {
        let source = std::fs::read_to_string(path).ok()?;
        let (defs, refs) = extract_with_kind(kind, &source)?;
        if defs.is_empty() && refs.is_empty() {
            return None;
        }
        Some(FileSyms {
            rel: rel.to_string(),
            defs,
            refs,
        })
    };

    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .clamp(1, 6)
        .min(candidates.len());

    let files: Vec<FileSyms> = if threads <= 1 || candidates.len() < 8 {
        let mut out = Vec::with_capacity(candidates.len());
        for (path, rel, kind) in &candidates {
            if start.elapsed() > opts.budget {
                break;
            }
            if let Some(f) = parse_one(path, rel, *kind) {
                out.push(f);
            }
        }
        out
    } else {
        let next = AtomicUsize::new(0);
        let budget = opts.budget;
        let candidates_ref = &candidates;
        let mut indexed: Vec<(usize, FileSyms)> = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(threads);
            for _ in 0..threads {
                let next = &next;
                handles.push(scope.spawn(move || {
                    let mut local = Vec::new();
                    loop {
                        if start.elapsed() > budget {
                            break;
                        }
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some((path, rel, kind)) = candidates_ref.get(i) else {
                            break;
                        };
                        if let Some(f) = parse_one(path, rel, *kind) {
                            local.push((i, f));
                        }
                    }
                    local
                }));
            }
            let mut merged = Vec::with_capacity(candidates_ref.len());
            for h in handles {
                if let Ok(chunk) = h.join() {
                    merged.extend(chunk);
                }
            }
            merged
        });
        indexed.sort_unstable_by_key(|(i, _)| *i);
        indexed.into_iter().map(|(_, f)| f).collect()
    };

    if files.iter().all(|f| f.defs.is_empty()) {
        return None;
    }

    let mut def_files: HashMap<String, HashSet<usize>> = HashMap::new();
    for (idx, f) in files.iter().enumerate() {
        for d in &f.defs {
            def_files.entry(d.name.clone()).or_default().insert(idx);
        }
    }

    // Build the file reference graph + global reference totals (excluding a
    // symbol's own defining files, so self-references don't inflate rank).
    let mut edges: Vec<HashMap<usize, f64>> = vec![HashMap::new(); files.len()];
    let mut ref_totals: HashMap<String, usize> = HashMap::new();
    for (i, f) in files.iter().enumerate() {
        for (sym, &cnt) in &f.refs {
            if let Some(defs) = def_files.get(sym) {
                let mut external = false;
                for &j in defs {
                    if j != i {
                        *edges[i].entry(j).or_insert(0.0) += cnt as f64;
                        external = true;
                    }
                }
                if external {
                    *ref_totals.entry(sym.clone()).or_insert(0) += cnt;
                }
            }
        }
    }

    let ranks = pagerank(files.len(), &edges);
    let map = render(files, ranks, &ref_totals, opts.max_lines);
    if map.trim().is_empty() {
        None
    } else {
        Some(map)
    }
}

// ---------------------------------------------------------------------------
// Cache: building the map walks + parses the repo, so memoize per (root, opts)
// keyed by the repo's resolved git HEAD SHA (including packed-refs), bounded to
// 64 LRU entries (falls back to no-cache when HEAD can't be read, which is safe
// because the build is bounded).
// ---------------------------------------------------------------------------

const REPO_MAP_CACHE_CAP: usize = 64;

#[derive(Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    root: String,
    max_files: usize,
    max_file_bytes: u64,
    max_lines: usize,
}

struct RepoMapLru {
    entries: HashMap<CacheKey, (u64, String, String)>,
    tick: u64,
}

impl RepoMapLru {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            tick: 0,
        }
    }

    fn get(&mut self, key: &CacheKey, sig: &str) -> Option<String> {
        self.tick = self.tick.wrapping_add(1);
        let t = self.tick;
        let (last, cached_sig, cached_map) = self.entries.get_mut(key)?;
        if cached_sig == sig {
            *last = t;
            Some(cached_map.clone())
        } else {
            None
        }
    }

    fn insert(&mut self, key: CacheKey, sig: String, map: String) {
        self.tick = self.tick.wrapping_add(1);
        let t = self.tick;
        if !self.entries.contains_key(&key) && self.entries.len() >= REPO_MAP_CACHE_CAP {
            if let Some(evict) = self
                .entries
                .iter()
                .min_by_key(|(_, (last, _, _))| *last)
                .map(|(k, _)| k.clone())
            {
                self.entries.remove(&evict);
            }
        }
        self.entries.insert(key, (t, sig, map));
    }
}

static CACHE: Mutex<Option<RepoMapLru>> = Mutex::new(None);

/// Resolve `(git_dir, common_dir)` for both normal repos (`.git/` directory)
/// and linked git worktrees (`.git` file containing `gitdir: ...`).
fn resolve_git_dir(root: &Path) -> Option<(PathBuf, PathBuf)> {
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        return Some((dot_git.clone(), dot_git));
    }
    if dot_git.is_file() {
        let raw = std::fs::read_to_string(&dot_git).ok()?;
        let rel = raw.trim().strip_prefix("gitdir:")?.trim();
        let git_dir = if Path::new(rel).is_absolute() {
            PathBuf::from(rel)
        } else {
            root.join(rel)
        };
        let common_dir = std::fs::read_to_string(git_dir.join("commondir"))
            .ok()
            .map(|c| {
                let c = c.trim();
                if Path::new(c).is_absolute() {
                    PathBuf::from(c)
                } else {
                    git_dir.join(c)
                }
            })
            .unwrap_or_else(|| git_dir.clone());
        return Some((git_dir, common_dir));
    }
    None
}

/// Resolve a symbolic ref inside `<common_dir>/packed-refs`.
fn resolve_packed_ref(common_dir: &Path, refname: &str) -> Option<String> {
    let content = std::fs::read_to_string(common_dir.join("packed-refs")).ok()?;
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
            continue;
        }
        if let Some((oid, name)) = line.split_once(' ') {
            if name.trim() == refname && !oid.is_empty() {
                return Some(oid.to_string());
            }
        }
    }
    None
}

/// A cheap signature of the repo's current state — the git HEAD commit (loose
/// ref, `packed-refs`, or detached OID). `None` (→ recompute, no caching) when
/// it can't be determined.
fn repo_signature(root: &Path) -> Option<String> {
    let (git_dir, common_dir) = resolve_git_dir(root)?;
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    if let Some(refname) = head.strip_prefix("ref: ") {
        if let Ok(oid) = std::fs::read_to_string(git_dir.join(refname))
            .or_else(|_| std::fs::read_to_string(common_dir.join(refname)))
        {
            return Some(oid.trim().to_string());
        }
        if let Some(oid) = resolve_packed_ref(&common_dir, refname) {
            return Some(oid);
        }
        return None;
    }
    Some(head.to_string()) // detached HEAD = the oid itself
}

/// Cached [`build_repo_map`]: returns the memoized map when the repo HEAD and
/// options are unchanged, else rebuilds and stores it (LRU 64).
pub fn repo_map_cached(root: &Path, opts: &RepoMapOptions) -> Option<String> {
    let key = CacheKey {
        root: root.to_string_lossy().into_owned(),
        max_files: opts.max_files,
        max_file_bytes: opts.max_file_bytes,
        max_lines: opts.max_lines,
    };
    let sig = repo_signature(root);
    if let Some(sig) = &sig {
        if let Ok(mut guard) = CACHE.lock() {
            if let Some(lru) = guard.as_mut() {
                if let Some(hit) = lru.get(&key, sig) {
                    return Some(hit);
                }
            }
        }
    }
    let map = build_repo_map(root, opts)?;
    if let Some(sig) = sig {
        if let Ok(mut guard) = CACHE.lock() {
            guard
                .get_or_insert_with(RepoMapLru::new)
                .insert(key, sig, map.clone());
        }
    }
    Some(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(dir: &Path, rel: &str, content: &str) {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, content).unwrap();
    }

    #[test]
    fn ranks_the_widely_referenced_symbol_highest() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(root, "core.rs", "pub fn shared_helper() -> i32 { 42 }\n");
        write(root, "a.rs", "fn a() { let _ = shared_helper(); }\n");
        write(root, "b.rs", "fn b() { let _ = shared_helper(); }\n");

        let map = build_repo_map(root, &RepoMapOptions::default()).expect("a map");
        assert!(
            map.contains("shared_helper"),
            "map names the symbol:\n{map}"
        );
        // core.rs (2 incoming refs) must out-rank the leaf files.
        let core = map.find("core.rs").expect("core listed");
        let a = map.find("a.rs").unwrap_or(usize::MAX);
        assert!(core < a, "core.rs should rank before a.rs:\n{map}");
    }

    #[test]
    fn r02_unicode_signature_truncation_does_not_panic() {
        let source = format!("fn {}() {{}}", "é".repeat(59));
        let (defs, _) = extract("rs", &source).expect("valid Rust definition");
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].signature, format!("fn {}…", "é".repeat(58)));
    }

    #[test]
    fn empty_for_a_non_code_directory() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "notes.txt", "just prose, no code\n");
        write(tmp.path(), "data.json", "{\"a\":1}\n");
        assert!(build_repo_map(tmp.path(), &RepoMapOptions::default()).is_none());
    }

    #[test]
    fn output_respects_the_line_budget() {
        let tmp = tempfile::tempdir().unwrap();
        // Many symbols across many files.
        for i in 0..50 {
            let body = (0..20)
                .map(|j| format!("pub fn f_{i}_{j}() {{}}"))
                .collect::<Vec<_>>()
                .join("\n");
            write(tmp.path(), &format!("m{i}.rs"), &body);
        }
        let opts = RepoMapOptions {
            max_lines: 30,
            ..Default::default()
        };
        let map = build_repo_map(tmp.path(), &opts).expect("a map");
        assert!(
            map.lines().count() <= 30,
            "map exceeded the line budget: {} lines",
            map.lines().count()
        );
    }

    #[test]
    fn parses_multiple_languages_without_panicking() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "x.ts",
            "export function tsFn() {}\nexport class TsClass {}\n",
        );
        write(
            tmp.path(),
            "y.py",
            "def py_fn():\n    pass\nclass PyClass:\n    pass\n",
        );
        write(
            tmp.path(),
            "z.go",
            "package z\nfunc GoFn() {}\ntype GoType struct{}\n",
        );
        let map = build_repo_map(tmp.path(), &RepoMapOptions::default()).expect("a map");
        assert!(map.contains("tsFn") || map.contains("TsClass"));
        assert!(map.contains("py_fn") || map.contains("PyClass"));
        assert!(map.contains("GoFn") || map.contains("GoType"));
    }
}
