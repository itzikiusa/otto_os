//! Multi-repo static HTTP route and OpenAPI specification discovery.
//!
//! Scans one or more local project roots (excluding test files and fixtures) for
//! existing OpenAPI/Swagger specs and framework route declarations (Go
//! Fiber/Gin/Chi/Echo/`net/http`, Express/Fastify/Hono, Rust Axum/Actix, Java
//! Spring/JAX-RS), resolving package/local `const`/`var` path expressions,
//! string concatenations, router groups, and local route-registration helpers,
//! and synthesizes a unified OpenAPI 3.0.3 JSON specification.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use ignore::{WalkBuilder, WalkState};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::engine::BASE_EXCLUDED_DIRS;
use crate::incremental::exclude_globs_for_patterns;
use crate::ScanSettings;

const MAX_FILES_PER_ROOT: usize = 5_000;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_ENDPOINTS: usize = 2_500;

const EXTRA_EXCLUDED_DIRS: &[&str] = &[
    "vendor",
    "dist",
    "tests",
    "test",
    "__tests__",
    "__mocks__",
    "testdata",
    "fixtures",
    "e2e",
    "spec",
    "specs",
    "mocks",
    "mock",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredEndpoint {
    pub method: String,
    pub path: String,
    pub root: String,
    pub repo: String,
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    pub framework: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredOpenApiFile {
    pub root: String,
    pub repo: String,
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub endpoint_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteDiscoveryReport {
    pub generated_at: String,
    pub roots_scanned: Vec<String>,
    pub files_scanned: u32,
    pub openapi_files: Vec<DiscoveredOpenApiFile>,
    pub endpoints: Vec<DiscoveredEndpoint>,
    #[serde(default)]
    pub truncated: bool,
    /// Synthesized OpenAPI 3.0.3 document aggregating all discovered routes.
    pub openapi_spec: Value,
}

struct GoPackageFile {
    rel_str: String,
    content: String,
}

struct RootScanResult {
    root_str: String,
    files_scanned: u32,
    openapi_files: Vec<DiscoveredOpenApiFile>,
    endpoints: Vec<DiscoveredEndpoint>,
    truncated: bool,
}

#[derive(Default)]
struct ParallelRootAcc {
    openapi_files: Vec<DiscoveredOpenApiFile>,
    endpoints: Vec<DiscoveredEndpoint>,
    /// Route-bearing `.go` files buffered during the parallel pass, keyed by package dir.
    go_route_packages: BTreeMap<PathBuf, Vec<GoPackageFile>>,
    /// Lightweight `(rel_str, abs_path)` index for non-route `.go` siblings.
    /// Read from disk on demand ONLY for package dirs that contain >= 1 route-bearing file.
    go_sibling_paths: BTreeMap<PathBuf, Vec<(String, PathBuf)>>,
}

impl ParallelRootAcc {
    fn merge_from(&mut self, other: &mut ParallelRootAcc) {
        self.openapi_files.append(&mut other.openapi_files);
        self.endpoints.append(&mut other.endpoints);
        for (dir, mut files) in std::mem::take(&mut other.go_route_packages) {
            self.go_route_packages
                .entry(dir)
                .or_default()
                .append(&mut files);
        }
        for (dir, mut paths) in std::mem::take(&mut other.go_sibling_paths) {
            self.go_sibling_paths
                .entry(dir)
                .or_default()
                .append(&mut paths);
        }
    }
}

struct ThreadLocalRootAcc<'a> {
    local: ParallelRootAcc,
    shared: &'a Mutex<ParallelRootAcc>,
}

impl Drop for ThreadLocalRootAcc<'_> {
    fn drop(&mut self) {
        if !self.local.openapi_files.is_empty()
            || !self.local.endpoints.is_empty()
            || !self.local.go_route_packages.is_empty()
            || !self.local.go_sibling_paths.is_empty()
        {
            let mut guard = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            guard.merge_from(&mut self.local);
        }
    }
}

fn scan_single_root(root: &Path, settings: &ScanSettings, walk_threads: usize) -> RootScanResult {
    let root_str = root.to_string_lossy().into_owned();
    let repo = repo_name(root);
    let excludes = settings.effective_excludes_for_root(root);
    let exclude_set = exclude_globs_for_patterns(&excludes).ok();

    let mut walker = WalkBuilder::new(root);
    walker
        .threads(walk_threads.max(1))
        .hidden(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(true)
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            if entry.file_type().is_some_and(|ft| ft.is_dir()) {
                if let Some(name) = entry.file_name().to_str() {
                    let lower = name.to_ascii_lowercase();
                    if BASE_EXCLUDED_DIRS.contains(&name)
                        || EXTRA_EXCLUDED_DIRS.contains(&lower.as_str())
                    {
                        return false;
                    }
                }
            }
            true
        });

    let root_files = AtomicUsize::new(0);
    let files_scanned_atomic = AtomicUsize::new(0);
    let endpoints_count = AtomicUsize::new(0);
    let truncated_atomic = AtomicBool::new(false);
    let acc = Mutex::new(ParallelRootAcc::default());

    let root_ref = root;
    let root_str_ref = root_str.as_str();
    let repo_ref = repo.as_str();
    let exclude_set_ref = exclude_set.as_ref();
    let root_files_ref = &root_files;
    let files_scanned_ref = &files_scanned_atomic;
    let endpoints_count_ref = &endpoints_count;
    let truncated_ref = &truncated_atomic;
    let acc_ref = &acc;

    walker.build_parallel().run(|| {
        let mut flusher = ThreadLocalRootAcc {
            local: ParallelRootAcc::default(),
            shared: acc_ref,
        };
        Box::new(move |entry_res| {
            if truncated_ref.load(Ordering::Relaxed) {
                return WalkState::Quit;
            }
            let Ok(entry) = entry_res else {
                return WalkState::Continue;
            };
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                return WalkState::Continue;
            }
            let path = entry.path();
            let Ok(rel_path) = path.strip_prefix(root_ref) else {
                return WalkState::Continue;
            };
            if is_test_path(rel_path) {
                return WalkState::Continue;
            }
            if exclude_set_ref.is_some_and(|set| set.is_match(rel_path)) {
                return WalkState::Continue;
            }
            let Some(kind) = classify_file(path) else {
                return WalkState::Continue;
            };
            let Ok(meta) = entry.metadata() else {
                return WalkState::Continue;
            };
            if meta.len() == 0 || meta.len() > MAX_FILE_BYTES {
                return WalkState::Continue;
            }
            if root_files_ref.fetch_add(1, Ordering::Relaxed) >= MAX_FILES_PER_ROOT {
                truncated_ref.store(true, Ordering::Relaxed);
                return WalkState::Quit;
            }
            let Ok(content) = std::fs::read_to_string(path) else {
                return WalkState::Continue;
            };
            files_scanned_ref.fetch_add(1, Ordering::Relaxed);
            let rel_str = rel_path.to_string_lossy().replace('\\', "/");

            match kind {
                FileKind::YamlOrJson => {
                    if let Some((spec_info, spec_endpoints)) =
                        extract_openapi_spec(&content, root_str_ref, repo_ref, &rel_str)
                    {
                        let added = spec_endpoints.len();
                        flusher.local.openapi_files.push(spec_info);
                        flusher.local.endpoints.extend(spec_endpoints);
                        if endpoints_count_ref.fetch_add(added, Ordering::Relaxed) + added
                            >= MAX_ENDPOINTS
                        {
                            truncated_ref.store(true, Ordering::Relaxed);
                        }
                    }
                }
                FileKind::Go => {
                    let pkg_dir = rel_path.parent().map(Path::to_path_buf).unwrap_or_default();
                    if has_go_route_token(&content) {
                        flusher
                            .local
                            .go_route_packages
                            .entry(pkg_dir)
                            .or_default()
                            .push(GoPackageFile { rel_str, content });
                    } else {
                        // Drop file content immediately; record only path so sibling
                        // constants/helpers are read on demand if this package has routes.
                        drop(content);
                        flusher
                            .local
                            .go_sibling_paths
                            .entry(pkg_dir)
                            .or_default()
                            .push((rel_str, path.to_path_buf()));
                    }
                }
                FileKind::JsTs => {
                    if has_js_route_token(&content) {
                        let extracted = collapse_any_middleware(extract_js_routes(
                            &content,
                            root_str_ref,
                            repo_ref,
                            &rel_str,
                        ));
                        if !extracted.is_empty() {
                            let added = extracted.len();
                            flusher.local.endpoints.extend(extracted);
                            if endpoints_count_ref.fetch_add(added, Ordering::Relaxed) + added
                                >= MAX_ENDPOINTS
                            {
                                truncated_ref.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                }
                FileKind::Rust => {
                    if has_rust_route_token(&content) {
                        let extracted =
                            extract_rust_routes(&content, root_str_ref, repo_ref, &rel_str);
                        if !extracted.is_empty() {
                            let added = extracted.len();
                            flusher.local.endpoints.extend(extracted);
                            if endpoints_count_ref.fetch_add(added, Ordering::Relaxed) + added
                                >= MAX_ENDPOINTS
                            {
                                truncated_ref.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                }
                FileKind::Jvm => {
                    if has_jvm_route_token(&content) {
                        let extracted =
                            extract_jvm_routes(&content, root_str_ref, repo_ref, &rel_str);
                        if !extracted.is_empty() {
                            let added = extracted.len();
                            flusher.local.endpoints.extend(extracted);
                            if endpoints_count_ref.fetch_add(added, Ordering::Relaxed) + added
                                >= MAX_ENDPOINTS
                            {
                                truncated_ref.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                }
            }
            WalkState::Continue
        })
    });

    let mut acc = acc.into_inner().unwrap_or_else(|e| e.into_inner());
    let mut endpoints = Vec::with_capacity(acc.endpoints.len().min(MAX_ENDPOINTS));
    let mut seen: HashMap<(String, String, String), usize> =
        HashMap::with_capacity(acc.endpoints.len().min(MAX_ENDPOINTS));
    let mut truncated = truncated_atomic.load(Ordering::Relaxed);

    for ep in acc.endpoints {
        push_unique(&mut endpoints, &mut seen, ep, &mut truncated);
    }

    for batch in scan_go_route_packages(
        acc.go_route_packages,
        &mut acc.go_sibling_paths,
        &root_str,
        &repo,
    ) {
        for ep in batch {
            push_unique(&mut endpoints, &mut seen, ep, &mut truncated);
        }
    }

    RootScanResult {
        root_str,
        files_scanned: files_scanned_atomic.load(Ordering::Relaxed) as u32,
        openapi_files: acc.openapi_files,
        endpoints,
        truncated,
    }
}

struct GoPkgWork {
    idx: usize,
    dir: PathBuf,
    files: Vec<GoPackageFile>,
    siblings: Vec<(String, PathBuf)>,
}

fn scan_go_route_packages(
    go_route_packages: BTreeMap<PathBuf, Vec<GoPackageFile>>,
    go_sibling_paths: &mut BTreeMap<PathBuf, Vec<(String, PathBuf)>>,
    root_str: &str,
    repo: &str,
) -> Vec<Vec<DiscoveredEndpoint>> {
    let mut work: Vec<GoPkgWork> = go_route_packages
        .into_iter()
        .map(|(dir, files)| {
            let siblings = go_sibling_paths.remove(&dir).unwrap_or_default();
            GoPkgWork {
                idx: 0,
                dir,
                files,
                siblings,
            }
        })
        .collect();
    work.sort_by(|a, b| a.dir.cmp(&b.dir));
    for (i, w) in work.iter_mut().enumerate() {
        w.idx = i;
    }

    if work.len() <= 1 {
        return work
            .into_iter()
            .map(|mut w| {
                for (rel_str, abs_path) in w.siblings {
                    if let Ok(content) = std::fs::read_to_string(&abs_path) {
                        w.files.push(GoPackageFile { rel_str, content });
                    }
                }
                w.files.sort_by(|a, b| a.rel_str.cmp(&b.rel_str));
                collapse_any_middleware(extract_go_package_routes(&w.files, root_str, repo))
            })
            .collect();
    }

    let workers = work.len().min(4);
    let chunk_size = work.len().div_ceil(workers);
    let mut results: Vec<(usize, Vec<DiscoveredEndpoint>)> = Vec::with_capacity(work.len());
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for chunk in work.chunks(chunk_size) {
            handles.push(scope.spawn(move || {
                let mut local_out = Vec::with_capacity(chunk.len());
                for w in chunk {
                    let mut merged = Vec::with_capacity(w.files.len() + w.siblings.len());
                    for f in &w.files {
                        merged.push(GoPackageFile {
                            rel_str: f.rel_str.clone(),
                            content: f.content.clone(),
                        });
                    }
                    for (rel_str, abs_path) in &w.siblings {
                        if let Ok(content) = std::fs::read_to_string(abs_path) {
                            merged.push(GoPackageFile {
                                rel_str: rel_str.clone(),
                                content,
                            });
                        }
                    }
                    merged.sort_by(|a, b| a.rel_str.cmp(&b.rel_str));
                    local_out.push((
                        w.idx,
                        collapse_any_middleware(extract_go_package_routes(&merged, root_str, repo)),
                    ));
                }
                local_out
            }));
        }
        for h in handles {
            if let Ok(part) = h.join() {
                results.extend(part);
            }
        }
    });
    results.sort_by_key(|(idx, _)| *idx);
    results.into_iter().map(|(_, eps)| eps).collect()
}

/// Fast single-pass byte pre-filters to skip full multi-pass parsing on files/packages
/// containing zero framework router registration tokens.
fn has_go_route_token(content: &str) -> bool {
    let bytes = content.as_bytes();
    let mut i = 0;
    while let Some(rel) = bytes[i..].iter().position(|&b| b == b'.') {
        let pos = i + rel + 1;
        let rest = &bytes[pos..];
        let matched = match rest.first().copied() {
            Some(b'G') => rest.starts_with(b"Get(") || rest.starts_with(b"GET("),
            Some(b'P') => {
                rest.starts_with(b"Post(")
                    || rest.starts_with(b"POST(")
                    || rest.starts_with(b"Put(")
                    || rest.starts_with(b"PUT(")
                    || rest.starts_with(b"Patch(")
                    || rest.starts_with(b"PATCH(")
            }
            Some(b'D') => rest.starts_with(b"Delete(") || rest.starts_with(b"DELETE("),
            Some(b'H') => {
                rest.starts_with(b"Head(")
                    || rest.starts_with(b"HEAD(")
                    || rest.starts_with(b"HandleFunc(")
                    || rest.starts_with(b"Handle(")
            }
            Some(b'O') => rest.starts_with(b"Options(") || rest.starts_with(b"OPTIONS("),
            Some(b'A') => {
                rest.starts_with(b"All(") || rest.starts_with(b"Any(") || rest.starts_with(b"Add(")
            }
            _ => false,
        };
        if matched {
            return true;
        }
        i = pos;
    }
    false
}

fn has_js_route_token(content: &str) -> bool {
    let bytes = content.as_bytes();
    let mut i = 0;
    while let Some(rel) = bytes[i..].iter().position(|&b| b == b'.') {
        let pos = i + rel + 1;
        let rest = &bytes[pos..];
        let matched = match rest.first().copied() {
            Some(b'g') => rest.starts_with(b"get("),
            Some(b'p') => {
                rest.starts_with(b"post(")
                    || rest.starts_with(b"put(")
                    || rest.starts_with(b"patch(")
            }
            Some(b'd') => rest.starts_with(b"delete("),
            Some(b'h') => rest.starts_with(b"head("),
            Some(b'o') => rest.starts_with(b"options("),
            Some(b'a') => rest.starts_with(b"all("),
            _ => false,
        };
        if matched {
            return true;
        }
        i = pos;
    }
    false
}

fn has_rust_route_token(content: &str) -> bool {
    let bytes = content.as_bytes();
    let mut i = 0;
    while let Some(rel) = bytes[i..].iter().position(|&b| b == b'.' || b == b'#') {
        let pos = i + rel;
        let rest = &bytes[pos..];
        let matched = if bytes[pos] == b'.' {
            rest.starts_with(b".route(")
        } else {
            rest.starts_with(b"#[get(")
                || rest.starts_with(b"#[post(")
                || rest.starts_with(b"#[put(")
                || rest.starts_with(b"#[delete(")
                || rest.starts_with(b"#[patch(")
                || rest.starts_with(b"#[head(")
        };
        if matched {
            return true;
        }
        i = pos + 1;
    }
    false
}

fn has_jvm_route_token(content: &str) -> bool {
    let bytes = content.as_bytes();
    let mut i = 0;
    while let Some(rel) = bytes[i..].iter().position(|&b| b == b'@') {
        let pos = i + rel + 1;
        let rest = &bytes[pos..];
        let matched = match rest.first().copied() {
            Some(b'G') => rest.starts_with(b"GetMapping"),
            Some(b'P') => {
                rest.starts_with(b"PostMapping")
                    || rest.starts_with(b"PutMapping")
                    || rest.starts_with(b"PatchMapping")
                    || rest.starts_with(b"Path(")
            }
            Some(b'D') => rest.starts_with(b"DeleteMapping"),
            Some(b'R') => rest.starts_with(b"RequestMapping"),
            _ => false,
        };
        if matched {
            return true;
        }
        i = pos;
    }
    false
}

/// Discover HTTP routes and OpenAPI specs across all provided local roots.
pub fn discover_routes(
    roots: &[PathBuf],
    project_name: &str,
    settings: &ScanSettings,
) -> RouteDiscoveryReport {
    let active_roots: Vec<&PathBuf> = roots
        .iter()
        .filter(|root| !settings.is_root_excluded(root))
        .collect();

    let max_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 8);

    let per_root: Vec<RootScanResult> = if active_roots.len() <= 1 {
        active_roots
            .into_iter()
            .map(|root| scan_single_root(root, settings, max_threads))
            .collect()
    } else {
        let slots: Mutex<Vec<Option<RootScanResult>>> = Mutex::new(
            (0..active_roots.len())
                .map(|_| None)
                .collect::<Vec<Option<RootScanResult>>>(),
        );
        let next_idx = AtomicUsize::new(0);
        let worker_count = active_roots.len().min(max_threads);
        let walk_threads_per_root = (max_threads / worker_count).max(2);
        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(|| loop {
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= active_roots.len() {
                        break;
                    }
                    let res = scan_single_root(active_roots[idx], settings, walk_threads_per_root);
                    slots.lock().unwrap_or_else(|e| e.into_inner())[idx] = Some(res);
                });
            }
        });
        slots
            .into_inner()
            .unwrap_or_else(|e| e.into_inner())
            .into_iter()
            .flatten()
            .collect()
    };

    let mut roots_scanned = Vec::with_capacity(per_root.len());
    let mut files_scanned = 0u32;
    let mut openapi_files = Vec::new();
    let mut endpoints = Vec::new();
    let mut seen: HashMap<(String, String, String), usize> = HashMap::new();
    let mut truncated = false;

    for res in per_root {
        roots_scanned.push(res.root_str);
        files_scanned = files_scanned.saturating_add(res.files_scanned);
        openapi_files.extend(res.openapi_files);
        truncated |= res.truncated;
        for ep in res.endpoints {
            push_unique(&mut endpoints, &mut seen, ep, &mut truncated);
        }
    }

    endpoints.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then_with(|| a.method.cmp(&b.method))
            .then_with(|| a.repo.cmp(&b.repo))
            .then_with(|| a.file.cmp(&b.file))
    });
    openapi_files.sort_by(|a, b| a.repo.cmp(&b.repo).then_with(|| a.file.cmp(&b.file)));

    let openapi_spec = synthesize_openapi(project_name, &endpoints, &roots_scanned);

    RouteDiscoveryReport {
        generated_at: crate::store::now(),
        roots_scanned,
        files_scanned,
        openapi_files,
        endpoints,
        truncated,
        openapi_spec,
    }
}

#[derive(Clone, Copy)]
enum FileKind {
    YamlOrJson,
    Go,
    JsTs,
    Rust,
    Jvm,
}

fn is_test_path(rel_path: &Path) -> bool {
    let rel_lower = rel_path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    if rel_lower.contains("/src/test/")
        || rel_lower.starts_with("src/test/")
        || rel_lower.contains("/tests/")
        || rel_lower.starts_with("tests/")
        || rel_lower.contains("/__tests__/")
        || rel_lower.contains("/__mocks__/")
        || rel_lower.contains("/testdata/")
        || rel_lower.contains("/fixtures/")
    {
        return true;
    }
    let Some(name) = rel_path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    lower.ends_with("_test.go")
        || lower.ends_with("_test.rs")
        || lower.ends_with("_tests.rs")
        || lower.ends_with(".test.ts")
        || lower.ends_with(".test.tsx")
        || lower.ends_with(".test.js")
        || lower.ends_with(".test.jsx")
        || lower.ends_with(".test.mjs")
        || lower.ends_with(".test.cjs")
        || lower.ends_with(".spec.ts")
        || lower.ends_with(".spec.tsx")
        || lower.ends_with(".spec.js")
        || lower.ends_with(".spec.jsx")
        || lower.ends_with(".spec.mjs")
        || lower.ends_with(".spec.cjs")
        || lower.ends_with(".stories.ts")
        || lower.ends_with(".stories.tsx")
        || lower.ends_with(".stories.js")
        || lower.ends_with(".mock.ts")
        || lower.ends_with(".mock.js")
        || lower.ends_with("test.java")
        || lower.ends_with("tests.java")
        || lower.ends_with("it.java")
        || lower.ends_with("itcase.java")
        || lower.ends_with("ctcase.java")
        || lower.ends_with("test.kt")
        || lower.ends_with("tests.kt")
        || lower.ends_with("spec.kt")
}

fn classify_file(path: &Path) -> Option<FileKind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "go" => Some(FileKind::Go),
        "ts" | "tsx" | "js" | "mjs" | "cjs" => Some(FileKind::JsTs),
        "rs" => Some(FileKind::Rust),
        "java" | "kt" => Some(FileKind::Jvm),
        "yaml" | "yml" | "json" => {
            let name = path.file_name()?.to_str()?.to_ascii_lowercase();
            if name.contains("openapi")
                || name.contains("swagger")
                || name == "api.yaml"
                || name == "api.yml"
                || name == "api.json"
            {
                Some(FileKind::YamlOrJson)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn repo_name(root: &Path) -> String {
    root.file_name()
        .and_then(|n| n.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| root.to_string_lossy().into_owned())
}

fn push_unique(
    endpoints: &mut Vec<DiscoveredEndpoint>,
    seen: &mut HashMap<(String, String, String), usize>,
    ep: DiscoveredEndpoint,
    truncated: &mut bool,
) {
    if endpoints.len() >= MAX_ENDPOINTS {
        *truncated = true;
        return;
    }
    let key = (ep.root.clone(), ep.method.clone(), ep.path.clone());
    match seen.entry(key) {
        std::collections::hash_map::Entry::Vacant(slot) => {
            slot.insert(endpoints.len());
            endpoints.push(ep);
        }
        std::collections::hash_map::Entry::Occupied(occ) => {
            if ep.auth_hint.is_some() {
                // Upgrade an earlier duplicate's auth hint in O(1) if a later
                // registration had stronger auth metadata.
                let idx = *occ.get();
                if let Some(existing) = endpoints.get_mut(idx) {
                    existing.auth_hint =
                        merge_auth_hints(existing.auth_hint.as_deref(), ep.auth_hint.as_deref());
                }
            }
        }
    }
}

/// When Fiber `app.All(path, middleware)` or Express `router.all(path, mw)` is
/// registered on the same path as concrete HTTP methods (`GET`/`POST`/etc.),
/// treat `ANY` as middleware: merge its `auth_hint` into the concrete endpoints
/// and drop the redundant `ANY` row. Keep `ANY` only when no concrete method
/// exists on that path (e.g. catch-all proxy routes like `/gateway/pspweb/**`).
fn collapse_any_middleware(endpoints: Vec<DiscoveredEndpoint>) -> Vec<DiscoveredEndpoint> {
    let mut concrete_paths: HashSet<(String, String)> = HashSet::new();
    let mut any_auth_by_path: HashMap<(String, String), String> = HashMap::new();

    for ep in &endpoints {
        let key = (ep.root.clone(), ep.path.clone());
        if ep.method == "ANY" {
            if let Some(hint) = ep.auth_hint.as_deref() {
                let merged =
                    merge_auth_hints(any_auth_by_path.get(&key).map(String::as_str), Some(hint));
                if let Some(m) = merged {
                    any_auth_by_path.insert(key, m);
                }
            }
        } else {
            concrete_paths.insert(key);
        }
    }

    let mut out = Vec::with_capacity(endpoints.len());
    for mut ep in endpoints {
        let key = (ep.root.clone(), ep.path.clone());
        if ep.method == "ANY" && concrete_paths.contains(&key) {
            continue;
        }
        if let Some(extra_auth) = any_auth_by_path.get(&key) {
            ep.auth_hint = merge_auth_hints(ep.auth_hint.as_deref(), Some(extra_auth.as_str()));
        }
        out.push(ep);
    }
    out
}

fn merge_auth_hints(a: Option<&str>, b: Option<&str>) -> Option<String> {
    fn rank(hint: &str) -> u8 {
        match hint {
            "openapi_security" | "auth_middleware_or_annotation" => 3,
            "optional_auth" => 2,
            "explicitly_public" => 1,
            _ => 1,
        }
    }
    match (a, b) {
        (Some(x), Some(y)) => {
            if rank(y) > rank(x) {
                Some(y.to_owned())
            } else {
                Some(x.to_owned())
            }
        }
        (Some(x), None) => Some(x.to_owned()),
        (None, Some(y)) => Some(y.to_owned()),
        (None, None) => None,
    }
}

fn normalize_path(prefix: &str, segment: &str) -> Option<String> {
    let seg = segment.trim();
    if seg.is_empty() && prefix.is_empty() {
        return None;
    }
    let combined = if prefix.is_empty() {
        seg.to_owned()
    } else if seg.is_empty() || seg == "/" {
        prefix.to_owned()
    } else {
        format!(
            "{}/{}",
            prefix.trim_end_matches('/'),
            seg.trim_start_matches('/')
        )
    };
    let mut path = if combined.starts_with('/') {
        combined
    } else {
        format!("/{combined}")
    };
    while path.contains("//") {
        path = path.replace("//", "/");
    }
    if path.len() > 1 {
        path = path.trim_end_matches('/').to_owned();
    }
    if path.len() > 240 || path.contains('\n') || path.contains('\r') || path.contains(' ') {
        return None;
    }
    Some(path)
}

fn detect_auth_hint_from_text(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("extractplayeridoptional") || lower.contains("optionalauth") {
        return Some("optional_auth".to_owned());
    }
    const REQUIRED_AUTH_MARKERS: &[&str] = &[
        "extractplayerid",
        "addtokenfiltertoroute",
        "addcbojwtfiltertoroute",
        "jwtvalidation",
        "jwtauth",
        "require_auth",
        "requireauth",
        "authenticated",
        "preauthorize",
        "rolesallowed",
        "authmiddleware",
        "auth_middleware",
        "bearerauth",
        "oauth",
        "rbac",
        "verifyjwt",
        "verifytoken",
        "checkauth",
        "withauth",
        "protected",
        "authguard",
        "useguards",
    ];
    if REQUIRED_AUTH_MARKERS.iter().any(|m| lower.contains(m)) {
        return Some("auth_middleware_or_annotation".to_owned());
    }
    None
}

fn detect_auth_hint(lines: &[&str], idx: usize, extra_context: Option<&str>) -> Option<String> {
    let start = idx.saturating_sub(3);
    let end = (idx + 2).min(lines.len());
    let mut combined = lines[start..end]
        .iter()
        .map(|l| strip_line_comment(l).trim())
        .collect::<Vec<_>>()
        .join(" ");
    if let Some(ctx) = extra_context {
        combined.push(' ');
        combined.push_str(ctx);
    }
    detect_auth_hint_from_text(&combined)
}

/// Extract the first quoted string literal (`"..."`, `'...'`, or `` `...` ``) from `input`.
fn first_quoted_literal(input: &str) -> Option<&str> {
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let quote = bytes[i];
        if quote == b'"' || quote == b'\'' || quote == b'`' {
            let start = i + 1;
            let mut j = start;
            while j < bytes.len() {
                if bytes[j] == b'\\' && quote != b'`' {
                    j += 2;
                    continue;
                }
                if bytes[j] == quote {
                    return input.get(start..j);
                }
                j += 1;
            }
            return None;
        }
        i += 1;
    }
    None
}

/// Parse an exact quoted string literal (the whole trimmed expression is a single string literal).
fn exact_quoted_literal(expr: &str) -> Option<String> {
    let s = expr.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let quote = bytes[0];
    if quote != b'"' && quote != b'\'' && quote != b'`' {
        return None;
    }
    let mut j = 1;
    while j < bytes.len() {
        if bytes[j] == b'\\' && quote != b'`' {
            j += 2;
            continue;
        }
        if bytes[j] == quote {
            if j == bytes.len() - 1 {
                return Some(s[1..j].to_owned());
            }
            return None;
        }
        j += 1;
    }
    None
}

/// Split a `+`-concatenated expression outside of quotes/parens.
fn split_top_level(input: &str, sep: u8) -> Vec<&str> {
    let bytes = input.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth_paren = 0i32;
    let mut depth_brack = 0i32;
    let mut depth_brace = 0i32;
    let mut in_quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && q != b'`' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' | b'`' => in_quote = Some(b),
                b'(' => depth_paren += 1,
                b')' => depth_paren -= 1,
                b'[' => depth_brack += 1,
                b']' => depth_brack -= 1,
                b'{' => depth_brace += 1,
                b'}' => depth_brace -= 1,
                _ if b == sep && depth_paren == 0 && depth_brack == 0 && depth_brace == 0 => {
                    parts.push(input[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    parts.push(input[start..].trim());
    parts
}

/// Extract balanced call arguments from the slice starting right AFTER `(`.
fn extract_call_args(after_open_paren: &str) -> Vec<String> {
    let bytes = after_open_paren.as_bytes();
    let mut depth = 1i32;
    let mut in_quote: Option<u8> = None;
    let mut end = bytes.len();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && q != b'`' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' | b'`' => in_quote = Some(b),
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = i;
                        break;
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    let inside = &after_open_paren[..end];
    split_top_level(inside, b',')
        .into_iter()
        .map(str::to_owned)
        .collect()
}

fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}

/// Evaluate a string literal, identifier lookup, or `+`-concatenation against
/// known local and package-level string bindings.
fn resolve_string_expr(
    expr: &str,
    local: &HashMap<String, String>,
    pkg: &HashMap<String, String>,
) -> Option<String> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(lit) = exact_quoted_literal(trimmed) {
        return Some(lit);
    }
    // Simple identifier or qualified constant (`pkg.ConstName`)
    if is_identifier(trimmed) {
        if let Some(val) = local.get(trimmed).or_else(|| pkg.get(trimmed)) {
            return Some(val.clone());
        }
        if let Some((_, short)) = trimmed.rsplit_once('.') {
            if let Some(val) = local.get(short).or_else(|| pkg.get(short)) {
                return Some(val.clone());
            }
        }
        return None;
    }
    // String concatenation (`basePath + "/:id/select"`)
    let parts = split_top_level(trimmed, b'+');
    if parts.len() > 1 {
        let mut combined = String::new();
        for part in parts {
            let resolved = resolve_string_expr(part, local, pkg)?;
            combined.push_str(&resolved);
        }
        return Some(combined);
    }
    // `fmt.Sprintf("%s/sub", basePath)`
    if let Some(rest) = trimmed.strip_prefix("fmt.Sprintf(") {
        let args = extract_call_args(rest);
        if args.len() >= 2 {
            let fmt_str = resolve_string_expr(&args[0], local, pkg)?;
            let mut result = fmt_str;
            for arg in &args[1..] {
                let replacement = resolve_string_expr(arg, local, pkg)?;
                let pos = result.find("%s")?;
                result.replace_range(pos..pos + 2, &replacement);
            }
            return Some(result);
        }
    }
    None
}

fn looks_like_route_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 200 {
        return false;
    }
    if !trimmed.starts_with('/') {
        return false;
    }
    if trimmed.starts_with("//") {
        return false;
    }
    !trimmed.contains('\n') && !trimmed.contains('\r') && !trimmed.contains(' ')
}

fn strip_line_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut in_backtick = false;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && (in_single || in_double) {
            i += 2;
            continue;
        }
        if b == b'`' && !in_single && !in_double {
            in_backtick = !in_backtick;
        } else if b == b'\'' && !in_double && !in_backtick {
            in_single = !in_single;
        } else if b == b'"' && !in_single && !in_backtick {
            in_double = !in_double;
        } else if !in_single && !in_double && !in_backtick && b == b'/' && bytes[i + 1] == b'/' {
            return &line[..i];
        }
        i += 1;
    }
    line
}

// ---------------------------------------------------------------------------
// OpenAPI / Swagger spec extraction
// ---------------------------------------------------------------------------

fn extract_openapi_spec(
    content: &str,
    root: &str,
    repo: &str,
    file: &str,
) -> Option<(DiscoveredOpenApiFile, Vec<DiscoveredEndpoint>)> {
    let parsed: Value = if file.ends_with(".json") {
        serde_json::from_str(content).ok()?
    } else {
        serde_yaml::from_str(content).ok()?
    };
    let obj = parsed.as_object()?;
    if !obj.contains_key("openapi") && !obj.contains_key("swagger") {
        return None;
    }
    let paths = obj.get("paths")?.as_object()?;
    let root_has_security = obj
        .get("security")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty());
    let title = obj
        .get("info")
        .and_then(|v| v.get("title"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let version = obj
        .get("info")
        .and_then(|v| v.get("version"))
        .and_then(Value::as_str)
        .map(str::to_owned);

    const HTTP_METHODS: &[&str] = &[
        "get", "post", "put", "delete", "patch", "head", "options", "trace",
    ];
    let mut endpoints = Vec::new();
    for (raw_path, item) in paths {
        let Some(item_obj) = item.as_object() else {
            continue;
        };
        let Some(norm_path) = normalize_path("", raw_path) else {
            continue;
        };
        for &m in HTTP_METHODS {
            let Some(op) = item_obj.get(m).and_then(Value::as_object) else {
                continue;
            };
            let op_security = op.get("security").and_then(Value::as_array);
            let auth_hint = match op_security {
                Some(arr) if arr.is_empty() => Some("explicitly_public".to_owned()),
                Some(_) => Some("openapi_security".to_owned()),
                None if root_has_security => Some("openapi_security".to_owned()),
                None => None,
            };
            endpoints.push(DiscoveredEndpoint {
                method: m.to_ascii_uppercase(),
                path: norm_path.clone(),
                root: root.to_owned(),
                repo: repo.to_owned(),
                file: file.to_owned(),
                line: None,
                framework: "openapi".to_owned(),
                auth_hint,
            });
        }
    }
    let info = DiscoveredOpenApiFile {
        root: root.to_owned(),
        repo: repo.to_owned(),
        file: file.to_owned(),
        title,
        version,
        endpoint_count: endpoints.len() as u32,
    };
    Some((info, endpoints))
}

// ---------------------------------------------------------------------------
// Go routes (Fiber, Gin, Echo, Chi, net/http) — package-aware
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct GoRouteHelper {
    name: String,
    method_param: Option<usize>,
    fixed_method: Option<&'static str>,
    path_param: usize,
    framework: &'static str,
    auth_hint: Option<String>,
}

const GO_METHODS: &[(&str, &str, &str)] = &[
    (".Get(", "GET", "go-fiber"),
    (".Post(", "POST", "go-fiber"),
    (".Put(", "PUT", "go-fiber"),
    (".Delete(", "DELETE", "go-fiber"),
    (".Patch(", "PATCH", "go-fiber"),
    (".Head(", "HEAD", "go-fiber"),
    (".Options(", "OPTIONS", "go-fiber"),
    (".All(", "ANY", "go-fiber"),
    (".GET(", "GET", "go-gin"),
    (".POST(", "POST", "go-gin"),
    (".PUT(", "PUT", "go-gin"),
    (".DELETE(", "DELETE", "go-gin"),
    (".PATCH(", "PATCH", "go-gin"),
    (".HEAD(", "HEAD", "go-gin"),
    (".OPTIONS(", "OPTIONS", "go-gin"),
    (".Any(", "ANY", "go-gin"),
];

const NON_ROUTER_RECEIVERS: &[&str] = &[
    "viper",
    "ctx",
    "c",
    "header",
    "headers",
    "query",
    "params",
    "cookie",
    "cookies",
    "env",
    "os",
    "config",
    "cfg",
    "cache",
    "redis",
    "client",
    "httpclient",
    "restclient",
    "metrics",
    "counter",
    "atomic",
    "req",
    "resp",
    "request",
    "response",
    "session",
    "store",
    "url",
    "values",
    "form",
];

fn is_non_router_receiver(receiver: &str) -> bool {
    let base = receiver
        .rsplit('.')
        .next()
        .unwrap_or(receiver)
        .trim()
        .to_ascii_lowercase();
    NON_ROUTER_RECEIVERS.contains(&base.as_str())
        || base.ends_with("client")
        || base.ends_with("header")
        || base.ends_with("headers")
        || base.ends_with("cache")
        || base.ends_with("count")
        || base.ends_with("counter")
}

fn parse_go_binding(line: &str, in_block: bool) -> Option<(String, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("type ")
        || trimmed.starts_with("func ")
        || trimmed.starts_with("return ")
        || trimmed.starts_with("if ")
        || trimmed.starts_with("for ")
    {
        return None;
    }

    let body = if let Some(rest) = trimmed.strip_prefix("const ") {
        rest.trim()
    } else if let Some(rest) = trimmed.strip_prefix("var ") {
        rest.trim()
    } else if in_block {
        trimmed
    } else if let Some((lhs, rhs)) = trimmed.split_once(":=") {
        let name = lhs.trim();
        if is_identifier(name) && !name.contains('.') {
            return Some((name.to_owned(), rhs.trim().to_owned()));
        }
        return None;
    } else {
        return None;
    };

    let (lhs, rhs) = body.split_once('=')?;
    // Handle `const foo string = "/bar"` as well as `const foo = "/bar"`.
    let name = lhs.split_whitespace().next()?.trim();
    if is_identifier(name) && !name.contains('.') {
        return Some((name.to_owned(), rhs.trim().to_owned()));
    }
    None
}

/// Collect raw `(name, rhs_expr)` bindings from top-level declarations across a Go file,
/// and resolve them via fixed-point evaluation (handling `a + "/suffix"` chains).
fn collect_go_top_level_bindings(files: &[GoPackageFile]) -> HashMap<String, String> {
    let mut raw_bindings: Vec<(String, String)> = Vec::new();
    for file in files {
        let mut brace_depth = 0i32;
        let mut in_const_or_var_block = false;
        for raw_line in file.content.lines() {
            let line = strip_line_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            if brace_depth == 0 {
                if line == "const ("
                    || line == "var ("
                    || line.starts_with("const (")
                    || line.starts_with("var (")
                {
                    in_const_or_var_block = true;
                    if let Some(after) = line.split_once('(').map(|(_, r)| r.trim()) {
                        if after.ends_with(')') {
                            in_const_or_var_block = false;
                        }
                    }
                    continue;
                }
                if in_const_or_var_block {
                    if line == ")" || line.starts_with(')') {
                        in_const_or_var_block = false;
                        continue;
                    }
                    if let Some(binding) = parse_go_binding(line, true) {
                        raw_bindings.push(binding);
                    }
                    continue;
                }
                if let Some(binding) = parse_go_binding(line, false) {
                    raw_bindings.push(binding);
                }
            }
            brace_depth += count_braces(line);
            if brace_depth < 0 {
                brace_depth = 0;
            }
        }
    }

    let empty = HashMap::new();
    let mut resolved = HashMap::new();
    for _ in 0..8 {
        let mut changed = false;
        for (name, expr) in &raw_bindings {
            if let Some(val) = resolve_string_expr(expr, &resolved, &empty) {
                if resolved.get(name).map(String::as_str) != Some(val.as_str()) {
                    resolved.insert(name.clone(), val);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    resolved
}

fn count_braces(line: &str) -> i32 {
    let mut delta = 0i32;
    let mut in_quote: Option<u8> = None;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' && q != b'`' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' | b'`' => in_quote = Some(b),
                b'{' => delta += 1,
                b'}' => delta -= 1,
                _ => {}
            }
        }
        i += 1;
    }
    delta
}

fn parse_go_func_params(sig_after_open_paren: &str) -> Vec<String> {
    let mut depth = 1i32;
    let mut end = sig_after_open_paren.len();
    for (i, b) in sig_after_open_paren.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    end = i;
                    break;
                }
            }
            _ => {}
        }
    }
    let inside = &sig_after_open_paren[..end];
    let mut params = Vec::new();
    for group in split_top_level(inside, b',') {
        let tokens: Vec<&str> = group.split_whitespace().collect();
        if let Some(name) = tokens.first() {
            if is_identifier(name) {
                params.push((*name).to_owned());
            }
        }
    }
    params
}

/// Detect package-local helper functions that wrap `app.Add(method, path, ...)` or `app.<Method>(path, ...)`.
fn collect_go_route_helpers(files: &[GoPackageFile]) -> Vec<GoRouteHelper> {
    let mut helpers = Vec::new();
    for file in files {
        let lines: Vec<&str> = file.content.lines().collect();
        let mut idx = 0;
        while idx < lines.len() {
            let line = strip_line_comment(lines[idx]).trim();
            if let Some(rest) = line.strip_prefix("func ") {
                // Skip methods with receivers (`func (s *Svc) ...`) for now unless plain function
                if !rest.starts_with('(') {
                    if let Some(open) = rest.find('(') {
                        let name = rest[..open].trim();
                        if is_identifier(name) {
                            let params = parse_go_func_params(&rest[open + 1..]);
                            // Collect function body lines using brace depth.
                            let mut depth = count_braces(line);
                            let mut body_lines = Vec::new();
                            let mut j = idx + 1;
                            while j < lines.len() && depth > 0 {
                                let bl = strip_line_comment(lines[j]).trim();
                                body_lines.push(bl);
                                depth += count_braces(bl);
                                j += 1;
                            }
                            // Defer `body_lines.join("\n")` + `detect_auth_hint_from_text`
                            // until a route helper actually matches (99%+ of functions do not).
                            // Check for `<router>.Add(methodParam, pathParam, ...)`
                            let mut found = false;
                            for bl in &body_lines {
                                if let Some(pos) = bl.find(".Add(") {
                                    let args = extract_call_args(&bl[pos + ".Add(".len()..]);
                                    if args.len() >= 2 {
                                        let m_idx = params.iter().position(|p| p == args[0].trim());
                                        let p_idx = params.iter().position(|p| p == args[1].trim());
                                        if let (Some(mi), Some(pi)) = (m_idx, p_idx) {
                                            let body_text = body_lines.join("\n");
                                            let auth_hint = detect_auth_hint_from_text(&body_text);
                                            helpers.push(GoRouteHelper {
                                                name: name.to_owned(),
                                                method_param: Some(mi),
                                                fixed_method: None,
                                                path_param: pi,
                                                framework: "go-fiber",
                                                auth_hint,
                                            });
                                            found = true;
                                            break;
                                        }
                                    }
                                }
                            }
                            if !found {
                                for bl in &body_lines {
                                    for &(needle, method, framework) in GO_METHODS {
                                        if method == "ANY" {
                                            continue;
                                        }
                                        if let Some(pos) = bl.find(needle) {
                                            let args = extract_call_args(&bl[pos + needle.len()..]);
                                            if let Some(first_arg) = args.first() {
                                                if let Some(pi) = params
                                                    .iter()
                                                    .position(|p| p == first_arg.trim())
                                                {
                                                    let body_text = body_lines.join("\n");
                                                    let auth_hint =
                                                        detect_auth_hint_from_text(&body_text);
                                                    helpers.push(GoRouteHelper {
                                                        name: name.to_owned(),
                                                        method_param: None,
                                                        fixed_method: Some(method),
                                                        path_param: pi,
                                                        framework,
                                                        auth_hint,
                                                    });
                                                    found = true;
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                    if found {
                                        break;
                                    }
                                }
                            }
                            idx = j;
                            continue;
                        }
                    }
                }
            }
            idx += 1;
        }
    }
    helpers
}

fn parse_go_method_arg(
    expr: &str,
    local: &HashMap<String, String>,
    pkg: &HashMap<String, String>,
) -> Option<&'static str> {
    let trimmed = expr.trim();
    let upper = if let Some(val) = resolve_string_expr(trimmed, local, pkg) {
        val.to_ascii_uppercase()
    } else {
        match trimmed {
            "fiber.MethodGet" | "http.MethodGet" => "GET".to_owned(),
            "fiber.MethodPost" | "http.MethodPost" => "POST".to_owned(),
            "fiber.MethodPut" | "http.MethodPut" => "PUT".to_owned(),
            "fiber.MethodDelete" | "http.MethodDelete" => "DELETE".to_owned(),
            "fiber.MethodPatch" | "http.MethodPatch" => "PATCH".to_owned(),
            "fiber.MethodHead" | "http.MethodHead" => "HEAD".to_owned(),
            "fiber.MethodOptions" | "http.MethodOptions" => "OPTIONS".to_owned(),
            _ => return None,
        }
    };
    match upper.as_str() {
        "GET" => Some("GET"),
        "POST" => Some("POST"),
        "PUT" => Some("PUT"),
        "DELETE" => Some("DELETE"),
        "PATCH" => Some("PATCH"),
        "HEAD" => Some("HEAD"),
        "OPTIONS" => Some("OPTIONS"),
        _ => None,
    }
}

fn extract_go_package_routes(
    files: &[GoPackageFile],
    root: &str,
    repo: &str,
) -> Vec<DiscoveredEndpoint> {
    let pkg_bindings = collect_go_top_level_bindings(files);
    let helpers = collect_go_route_helpers(files);
    let mut out = Vec::new();

    for file in files {
        if !has_go_route_token(&file.content)
            && !helpers.iter().any(|h| file.content.contains(&h.name))
        {
            continue;
        }
        out.extend(extract_go_file_routes(
            &file.content,
            root,
            repo,
            &file.rel_str,
            &pkg_bindings,
            &helpers,
        ));
    }
    out
}

fn extract_go_file_routes(
    content: &str,
    root: &str,
    repo: &str,
    file: &str,
    pkg_bindings: &HashMap<String, String>,
    helpers: &[GoRouteHelper],
) -> Vec<DiscoveredEndpoint> {
    let lines: Vec<&str> = content.lines().collect();
    let mut group_prefixes: HashMap<String, (String, Option<String>)> = HashMap::new();
    let mut local_bindings: HashMap<String, String> = HashMap::new();
    let mut path_auth_hints: HashMap<String, String> = HashMap::new();
    let mut out = Vec::new();

    let mut brace_depth = 0i32;
    let mut in_local_block = false;

    for (idx, raw_line) in lines.iter().enumerate() {
        let line = strip_line_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }

        // Reset function-local bindings and groups at every top-level `func ` boundary.
        if brace_depth == 0 && line.starts_with("func ") {
            local_bindings.clear();
            group_prefixes.clear();
            in_local_block = false;
        }

        // Track function-local `const`/`var` declarations.
        if brace_depth > 0 {
            if line == "const ("
                || line == "var ("
                || line.starts_with("const (")
                || line.starts_with("var (")
            {
                in_local_block = true;
            } else if in_local_block && (line == ")" || line.starts_with(')')) {
                in_local_block = false;
            } else if let Some((name, rhs)) = parse_go_binding(line, in_local_block) {
                if let Some(val) = resolve_string_expr(&rhs, &local_bindings, pkg_bindings) {
                    local_bindings.insert(name, val);
                }
            }
        }

        // Track path-scoped auth filter calls like:
        // `web_filters.AddTokenFilterToRoute(pathVar, app)`
        // `cbo.AddCBOJwtFilterToRoute(pathVar, cboAuthService, app)`
        if let Some(hint) = detect_auth_hint_from_text(line) {
            if let Some(open) = line.find('(') {
                let args = extract_call_args(&line[open + 1..]);
                if let Some(first_arg) = args.first() {
                    if let Some(resolved) =
                        resolve_string_expr(first_arg, &local_bindings, pkg_bindings)
                    {
                        if looks_like_route_path(&resolved) {
                            if let Some(norm) = normalize_path("", &resolved) {
                                let merged = merge_auth_hints(
                                    path_auth_hints.get(&norm).map(String::as_str),
                                    Some(hint.as_str()),
                                );
                                if let Some(m) = merged {
                                    path_auth_hints.insert(norm, m);
                                }
                            }
                        }
                    }
                }
            }
        }

        // Track router groups: `v1 := app.Group("/api/v1", authMw)` or `v1 := app.Group(basePath)`
        if let Some(group_pos) = line.find(".Group(") {
            if let Some(assign_pos) = line[..group_pos]
                .find(":=")
                .or_else(|| line[..group_pos].find('='))
            {
                let lhs = line[..assign_pos].trim();
                let var_name = lhs.split_whitespace().last().unwrap_or("");
                let rhs_prefix = line[assign_pos..group_pos]
                    .trim_start_matches(":=")
                    .trim_start_matches('=')
                    .trim();
                let parent_var = rhs_prefix.split('.').next().unwrap_or("").trim();
                let args = extract_call_args(&line[group_pos + ".Group(".len()..]);
                if let Some(first_arg) = args.first() {
                    if let Some(group_path) =
                        resolve_string_expr(first_arg, &local_bindings, pkg_bindings)
                    {
                        if !var_name.is_empty() && looks_like_route_path(&group_path) {
                            let (parent_prefix, parent_auth) = group_prefixes
                                .get(parent_var)
                                .map(|(p, a)| (p.as_str(), a.as_deref()))
                                .unwrap_or(("", None));
                            if let Some(full) = normalize_path(parent_prefix, &group_path) {
                                let hint = merge_auth_hints(
                                    parent_auth,
                                    detect_auth_hint_from_text(line).as_deref(),
                                );
                                group_prefixes.insert(var_name.to_owned(), (full, hint));
                            }
                        }
                    }
                }
            }
            brace_depth += count_braces(line);
            if brace_depth < 0 {
                brace_depth = 0;
            }
            continue;
        }

        // Direct Fiber/Gin/Chi/Echo method calls (`.Get(`, `.Post(`, `.All(`, ...)
        let mut matched = false;
        for &(needle, method, framework) in GO_METHODS {
            if let Some(pos) = line.find(needle) {
                let receiver = line[..pos]
                    .trim()
                    .split([' ', '\t', '(', ',', ';'])
                    .next_back()
                    .unwrap_or("");
                if is_non_router_receiver(receiver) {
                    continue;
                }
                let args = extract_call_args(&line[pos + needle.len()..]);
                if let Some(first_arg) = args.first() {
                    if let Some(raw_path) =
                        resolve_string_expr(first_arg, &local_bindings, pkg_bindings)
                    {
                        let (prefix, group_auth) = group_prefixes
                            .get(receiver)
                            .map(|(p, a)| (p.as_str(), a.as_deref()))
                            .unwrap_or(("", None));
                        if looks_like_route_path(&raw_path)
                            || (raw_path.is_empty() && !prefix.is_empty())
                        {
                            if let Some(norm) = normalize_path(prefix, &raw_path) {
                                let auth_hint = merge_auth_hints(
                                    path_auth_hints.get(&norm).map(String::as_str),
                                    merge_auth_hints(
                                        group_auth,
                                        detect_auth_hint(&lines, idx, Some(line)).as_deref(),
                                    )
                                    .as_deref(),
                                );
                                out.push(DiscoveredEndpoint {
                                    method: method.to_owned(),
                                    path: norm,
                                    root: root.to_owned(),
                                    repo: repo.to_owned(),
                                    file: file.to_owned(),
                                    line: Some((idx + 1) as u64),
                                    framework: framework.to_owned(),
                                    auth_hint,
                                });
                                matched = true;
                            }
                        }
                    }
                }
                if matched {
                    break;
                }
            }
        }

        // Direct Fiber `.Add(method, path, ...)`
        if !matched {
            if let Some(pos) = line.find(".Add(") {
                let receiver = line[..pos]
                    .trim()
                    .split([' ', '\t', '(', ',', ';'])
                    .next_back()
                    .unwrap_or("");
                if !is_non_router_receiver(receiver) {
                    let args = extract_call_args(&line[pos + ".Add(".len()..]);
                    if args.len() >= 2 {
                        if let (Some(method), Some(raw_path)) = (
                            parse_go_method_arg(&args[0], &local_bindings, pkg_bindings),
                            resolve_string_expr(&args[1], &local_bindings, pkg_bindings),
                        ) {
                            let (prefix, group_auth) = group_prefixes
                                .get(receiver)
                                .map(|(p, a)| (p.as_str(), a.as_deref()))
                                .unwrap_or(("", None));
                            if looks_like_route_path(&raw_path)
                                || (raw_path.is_empty() && !prefix.is_empty())
                            {
                                if let Some(norm) = normalize_path(prefix, &raw_path) {
                                    let auth_hint = merge_auth_hints(
                                        path_auth_hints.get(&norm).map(String::as_str),
                                        merge_auth_hints(
                                            group_auth,
                                            detect_auth_hint(&lines, idx, Some(line)).as_deref(),
                                        )
                                        .as_deref(),
                                    );
                                    out.push(DiscoveredEndpoint {
                                        method: method.to_owned(),
                                        path: norm,
                                        root: root.to_owned(),
                                        repo: repo.to_owned(),
                                        file: file.to_owned(),
                                        line: Some((idx + 1) as u64),
                                        framework: "go-fiber".to_owned(),
                                        auth_hint,
                                    });
                                    matched = true;
                                }
                            }
                        }
                    }
                }
            }
        }

        // Package-local route-registration helper calls (e.g. `registerPlayerRoute(app, gw, fiber.MethodGet, vipPlayerPath, ...)`)
        if !matched && !line.starts_with("func ") {
            for helper in helpers {
                let call_token = format!("{}(", helper.name);
                if let Some(pos) = line.find(&call_token) {
                    let preceded_ok = pos == 0
                        || (!line.as_bytes()[pos - 1].is_ascii_alphanumeric()
                            && line.as_bytes()[pos - 1] != b'_');
                    if !preceded_ok {
                        continue;
                    }
                    let args = extract_call_args(&line[pos + call_token.len()..]);
                    let method = if let Some(mi) = helper.method_param {
                        args.get(mi)
                            .and_then(|a| parse_go_method_arg(a, &local_bindings, pkg_bindings))
                    } else {
                        helper.fixed_method
                    };
                    let raw_path = args
                        .get(helper.path_param)
                        .and_then(|a| resolve_string_expr(a, &local_bindings, pkg_bindings));
                    if let (Some(method), Some(raw_path)) = (method, raw_path) {
                        if looks_like_route_path(&raw_path) {
                            if let Some(norm) = normalize_path("", &raw_path) {
                                let auth_hint = merge_auth_hints(
                                    helper.auth_hint.as_deref(),
                                    merge_auth_hints(
                                        path_auth_hints.get(&norm).map(String::as_str),
                                        detect_auth_hint(&lines, idx, None).as_deref(),
                                    )
                                    .as_deref(),
                                );
                                out.push(DiscoveredEndpoint {
                                    method: method.to_owned(),
                                    path: norm,
                                    root: root.to_owned(),
                                    repo: repo.to_owned(),
                                    file: file.to_owned(),
                                    line: Some((idx + 1) as u64),
                                    framework: helper.framework.to_owned(),
                                    auth_hint,
                                });
                                matched = true;
                                break;
                            }
                        }
                    }
                }
            }
        }

        // Standard library net/http / gorilla mux: HandleFunc("/path", ...) or HandleFunc("GET /path", ...)
        if !matched {
            for needle in [".HandleFunc(", ".Handle("] {
                if let Some(pos) = line.find(needle) {
                    let args = extract_call_args(&line[pos + needle.len()..]);
                    if let Some(first_arg) = args.first() {
                        if let Some(raw_spec) =
                            resolve_string_expr(first_arg, &local_bindings, pkg_bindings)
                        {
                            let (method, raw_path) = split_go_122_pattern(&raw_spec);
                            if looks_like_route_path(raw_path) {
                                if let Some(norm) = normalize_path("", raw_path) {
                                    let auth_hint = merge_auth_hints(
                                        path_auth_hints.get(&norm).map(String::as_str),
                                        detect_auth_hint(&lines, idx, None).as_deref(),
                                    );
                                    out.push(DiscoveredEndpoint {
                                        method: method.to_owned(),
                                        path: norm,
                                        root: root.to_owned(),
                                        repo: repo.to_owned(),
                                        file: file.to_owned(),
                                        line: Some((idx + 1) as u64),
                                        framework: "go-net-http".to_owned(),
                                        auth_hint,
                                    });
                                }
                            }
                        }
                    }
                    break;
                }
            }
        }

        brace_depth += count_braces(line);
        if brace_depth < 0 {
            brace_depth = 0;
        }
    }

    // Backfill path-level auth hints discovered later in the same file.
    for ep in &mut out {
        if let Some(extra) = path_auth_hints.get(&ep.path) {
            ep.auth_hint = merge_auth_hints(ep.auth_hint.as_deref(), Some(extra.as_str()));
        }
    }

    out
}

fn split_go_122_pattern(raw: &str) -> (&str, &str) {
    let trimmed = raw.trim();
    if let Some((first, rest)) = trimmed.split_once(' ') {
        let upper = first.trim();
        if matches!(
            upper,
            "GET" | "POST" | "PUT" | "DELETE" | "PATCH" | "HEAD" | "OPTIONS"
        ) {
            return (upper, rest.trim());
        }
    }
    ("ANY", trimmed)
}

// ---------------------------------------------------------------------------
// JS / TS routes (Express, Fastify, Hono, Koa)
// ---------------------------------------------------------------------------

fn extract_js_routes(content: &str, root: &str, repo: &str, file: &str) -> Vec<DiscoveredEndpoint> {
    let lines: Vec<&str> = content.lines().collect();
    let mut bindings: HashMap<String, String> = HashMap::new();
    let empty = HashMap::new();
    let mut out = Vec::new();
    const JS_METHODS: &[(&str, &str)] = &[
        (".get(", "GET"),
        (".post(", "POST"),
        (".put(", "PUT"),
        (".delete(", "DELETE"),
        (".patch(", "PATCH"),
        (".head(", "HEAD"),
        (".options(", "OPTIONS"),
        (".all(", "ANY"),
    ];
    for (idx, raw_line) in lines.iter().enumerate() {
        let line = strip_line_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        // Track `const PATH = '/api/...'` / `let PATH = ...`
        if let Some(rest) = line
            .strip_prefix("export const ")
            .or_else(|| line.strip_prefix("const "))
            .or_else(|| line.strip_prefix("let "))
        {
            if let Some((lhs, rhs)) = rest.split_once('=') {
                let name = lhs.split(':').next().unwrap_or("").trim();
                let rhs = rhs.trim().trim_end_matches(';');
                if is_identifier(name) {
                    if let Some(val) = resolve_string_expr(rhs, &bindings, &empty) {
                        bindings.insert(name.to_owned(), val);
                    }
                }
            }
        }
        // Ignore common client HTTP calls like `api.get(...)`, `axios.get(...)`, `http.get(...)`, `fetch(...)`.
        let lower = line.to_ascii_lowercase();
        if lower.contains("axios.") || lower.contains("api.get(") || lower.contains("api.post(") {
            continue;
        }
        for &(needle, method) in JS_METHODS {
            if let Some(pos) = line.find(needle) {
                let receiver = line[..pos]
                    .trim()
                    .split([' ', '\t', '(', ';'])
                    .next_back()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if !(receiver.contains("app")
                    || receiver.contains("router")
                    || receiver.contains("route")
                    || receiver.contains("server")
                    || receiver.contains("fastify")
                    || receiver.contains("hono")
                    || receiver == "r")
                {
                    continue;
                }
                let args = extract_call_args(&line[pos + needle.len()..]);
                if let Some(first_arg) = args.first() {
                    if let Some(raw_path) = resolve_string_expr(first_arg, &bindings, &empty) {
                        if looks_like_route_path(&raw_path) {
                            if let Some(norm) = normalize_path("", &raw_path) {
                                let auth_hint = detect_auth_hint(&lines, idx, None);
                                out.push(DiscoveredEndpoint {
                                    method: method.to_owned(),
                                    path: norm,
                                    root: root.to_owned(),
                                    repo: repo.to_owned(),
                                    file: file.to_owned(),
                                    line: Some((idx + 1) as u64),
                                    framework: "express".to_owned(),
                                    auth_hint,
                                });
                            }
                        }
                    }
                }
                break;
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Rust routes (Axum, Actix)
// ---------------------------------------------------------------------------

fn extract_rust_routes(
    content: &str,
    root: &str,
    repo: &str,
    file: &str,
) -> Vec<DiscoveredEndpoint> {
    let lines: Vec<&str> = content.lines().collect();
    let mut bindings: HashMap<String, String> = HashMap::new();
    let empty = HashMap::new();
    let mut out = Vec::new();
    const ACTIX_ATTRS: &[(&str, &str)] = &[
        ("#[get(", "GET"),
        ("#[post(", "POST"),
        ("#[put(", "PUT"),
        ("#[delete(", "DELETE"),
        ("#[patch(", "PATCH"),
        ("#[head(", "HEAD"),
    ];

    for (idx, raw_line) in lines.iter().enumerate() {
        let line = strip_line_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        // Stop before inline `#[cfg(test)]` modules so test routes are never reported.
        if line.starts_with("#[cfg(test)]") {
            break;
        }
        // Track `const PATH: &str = "/api/...";`
        if let Some(rest) = line
            .strip_prefix("pub const ")
            .or_else(|| line.strip_prefix("const "))
        {
            if let Some((lhs, rhs)) = rest.split_once('=') {
                let name = lhs.split(':').next().unwrap_or("").trim();
                let rhs = rhs.trim().trim_end_matches(';');
                if is_identifier(name) {
                    if let Some(val) = resolve_string_expr(rhs, &bindings, &empty) {
                        bindings.insert(name.to_owned(), val);
                    }
                }
            }
        }

        // Actix / Rocket attribute macros
        for &(attr, method) in ACTIX_ATTRS {
            if let Some(pos) = line.find(attr) {
                let after = &line[pos + attr.len()..];
                if let Some(raw_path) = first_quoted_literal(after) {
                    if looks_like_route_path(raw_path) {
                        if let Some(norm) = normalize_path("", raw_path) {
                            let auth_hint = detect_auth_hint(&lines, idx, None);
                            out.push(DiscoveredEndpoint {
                                method: method.to_owned(),
                                path: norm,
                                root: root.to_owned(),
                                repo: repo.to_owned(),
                                file: file.to_owned(),
                                line: Some((idx + 1) as u64),
                                framework: "rust-actix".to_owned(),
                                auth_hint,
                            });
                        }
                    }
                }
            }
        }

        // Axum route registrations (may span 1–4 lines)
        if let Some(pos) = line.find(".route(") {
            let end_idx = (idx + 5).min(lines.len());
            let snippet = lines[idx..end_idx]
                .iter()
                .map(|l| strip_line_comment(l).trim())
                .collect::<Vec<_>>()
                .join(" ");
            let after_offset = snippet
                .find(".route(")
                .map(|p| p + ".route(".len())
                .unwrap_or(pos);
            let after = &snippet[after_offset..];
            let args = extract_call_args(after);
            let raw_path = args
                .first()
                .and_then(|a| resolve_string_expr(a, &bindings, &empty))
                .or_else(|| first_quoted_literal(after).map(str::to_owned));
            if let Some(raw_path) = raw_path {
                if looks_like_route_path(&raw_path) {
                    if let Some(norm) = normalize_path("", &raw_path) {
                        let methods = extract_axum_methods(after);
                        let auth_hint = detect_auth_hint(&lines, idx, None);
                        for method in methods {
                            out.push(DiscoveredEndpoint {
                                method: method.to_owned(),
                                path: norm.clone(),
                                root: root.to_owned(),
                                repo: repo.to_owned(),
                                file: file.to_owned(),
                                line: Some((idx + 1) as u64),
                                framework: "rust-axum".to_owned(),
                                auth_hint: auth_hint.clone(),
                            });
                        }
                    }
                }
            }
        }
    }
    out
}

fn extract_axum_methods(snippet: &str) -> Vec<&'static str> {
    let bounded = match snippet.find(".route(") {
        Some(next) => &snippet[..next],
        None => snippet,
    };
    const AXUM_HANDLERS: &[(&str, &str)] = &[
        ("get(", "GET"),
        ("post(", "POST"),
        ("put(", "PUT"),
        ("delete(", "DELETE"),
        ("patch(", "PATCH"),
        ("head(", "HEAD"),
        ("options(", "OPTIONS"),
    ];
    let mut found = Vec::new();
    for &(token, method) in AXUM_HANDLERS {
        let mut rest = bounded;
        while let Some(pos) = rest.find(token) {
            let preceded_ok = pos == 0
                || !rest.as_bytes()[pos - 1].is_ascii_alphanumeric()
                    && rest.as_bytes()[pos - 1] != b'_';
            if preceded_ok {
                found.push(method);
                break;
            }
            rest = &rest[pos + token.len()..];
        }
    }
    if found.is_empty() {
        found.push("ANY");
    }
    found
}

// ---------------------------------------------------------------------------
// Java / Kotlin routes (Spring MVC & JAX-RS)
// ---------------------------------------------------------------------------

fn extract_jvm_routes(
    content: &str,
    root: &str,
    repo: &str,
    file: &str,
) -> Vec<DiscoveredEndpoint> {
    let lines: Vec<&str> = content.lines().collect();
    let mut bindings: HashMap<String, String> = HashMap::new();
    let empty = HashMap::new();
    let mut out = Vec::new();
    let mut class_prefix = String::new();
    let mut seen_class = false;
    let mut pending_jaxrs_method: Option<&'static str> = None;

    const SPRING_MAPPINGS: &[(&str, &str)] = &[
        ("@GetMapping", "GET"),
        ("@PostMapping", "POST"),
        ("@PutMapping", "PUT"),
        ("@DeleteMapping", "DELETE"),
        ("@PatchMapping", "PATCH"),
        ("@RequestMapping", "ANY"),
    ];

    for (idx, raw_line) in lines.iter().enumerate() {
        let line = strip_line_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        // Track `static final String PATH = "/api/...";` / `val PATH = "/api/..."`
        if (line.contains(" String ") || line.starts_with("const val ") || line.starts_with("val "))
            && line.contains('=')
        {
            if let Some((lhs, rhs)) = line.split_once('=') {
                let name = lhs.split_whitespace().last().unwrap_or("").trim();
                let rhs = rhs.trim().trim_end_matches(';');
                if is_identifier(name) {
                    if let Some(val) = resolve_string_expr(rhs, &bindings, &empty) {
                        bindings.insert(name.to_owned(), val);
                    }
                }
            }
        }
        if !seen_class && (line.contains("class ") || line.contains("interface ")) {
            seen_class = true;
        }

        // JAX-RS HTTP method markers (`@GET`, `@POST`, ...)
        match line {
            "@GET" => {
                pending_jaxrs_method = Some("GET");
                continue;
            }
            "@POST" => {
                pending_jaxrs_method = Some("POST");
                continue;
            }
            "@PUT" => {
                pending_jaxrs_method = Some("PUT");
                continue;
            }
            "@DELETE" => {
                pending_jaxrs_method = Some("DELETE");
                continue;
            }
            "@PATCH" => {
                pending_jaxrs_method = Some("PATCH");
                continue;
            }
            _ => {}
        }

        if let Some(pos) = line.find("@Path(") {
            let after = &line[pos + "@Path(".len()..];
            let args = extract_call_args(after);
            let raw_path = args
                .first()
                .and_then(|a| resolve_string_expr(a, &bindings, &empty))
                .or_else(|| first_quoted_literal(after).map(str::to_owned));
            if let Some(raw_path) = raw_path {
                if !seen_class {
                    if let Some(norm) = normalize_path("", &raw_path) {
                        class_prefix = norm;
                    }
                } else if let Some(norm) = normalize_path(&class_prefix, &raw_path) {
                    let method = pending_jaxrs_method.take().unwrap_or("ANY");
                    out.push(DiscoveredEndpoint {
                        method: method.to_owned(),
                        path: norm,
                        root: root.to_owned(),
                        repo: repo.to_owned(),
                        file: file.to_owned(),
                        line: Some((idx + 1) as u64),
                        framework: "jax-rs".to_owned(),
                        auth_hint: detect_auth_hint(&lines, idx, None),
                    });
                }
            }
            continue;
        }

        for &(ann, default_method) in SPRING_MAPPINGS {
            if let Some(pos) = line.find(ann) {
                let after = &line[pos + ann.len()..];
                let raw_path = if let Some(rest) = after.strip_prefix('(') {
                    let args = extract_call_args(rest);
                    args.first()
                        .and_then(|a| {
                            let val_part = a.split_once('=').map(|(_, r)| r).unwrap_or(a);
                            resolve_string_expr(val_part, &bindings, &empty)
                        })
                        .or_else(|| first_quoted_literal(after).map(str::to_owned))
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                if !seen_class && ann == "@RequestMapping" {
                    if let Some(norm) = normalize_path("", &raw_path) {
                        class_prefix = norm;
                    }
                } else if let Some(norm) = normalize_path(&class_prefix, &raw_path) {
                    let method = if ann == "@RequestMapping" {
                        extract_spring_request_method(after).unwrap_or(default_method)
                    } else {
                        default_method
                    };
                    out.push(DiscoveredEndpoint {
                        method: method.to_owned(),
                        path: norm,
                        root: root.to_owned(),
                        repo: repo.to_owned(),
                        file: file.to_owned(),
                        line: Some((idx + 1) as u64),
                        framework: "spring".to_owned(),
                        auth_hint: detect_auth_hint(&lines, idx, None),
                    });
                }
                break;
            }
        }
    }
    out
}

fn extract_spring_request_method(after: &str) -> Option<&'static str> {
    for &(token, method) in &[
        ("RequestMethod.GET", "GET"),
        ("RequestMethod.POST", "POST"),
        ("RequestMethod.PUT", "PUT"),
        ("RequestMethod.DELETE", "DELETE"),
        ("RequestMethod.PATCH", "PATCH"),
    ] {
        if after.contains(token) {
            return Some(method);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// OpenAPI 3.0.3 Synthesis
// ---------------------------------------------------------------------------

fn to_openapi_path(raw_path: &str) -> (String, Vec<String>) {
    let mut params = Vec::new();
    let segments: Vec<String> = raw_path
        .split('/')
        .map(|seg| {
            if let Some(name) = seg.strip_prefix(':').or_else(|| seg.strip_prefix('*')) {
                let clean: String = name
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if !clean.is_empty() {
                    if !params.contains(&clean) {
                        params.push(clean.clone());
                    }
                    return format!("{{{clean}}}");
                }
            } else if seg.starts_with('{') && seg.ends_with('}') && seg.len() > 2 {
                let inner = seg[1..seg.len() - 1].split(':').next().unwrap_or("").trim();
                if !inner.is_empty() && !params.iter().any(|p| p == inner) {
                    params.push(inner.to_owned());
                }
                return format!("{{{inner}}}");
            }
            seg.to_owned()
        })
        .collect();
    (segments.join("/"), params)
}

fn synthesize_openapi(
    project_name: &str,
    endpoints: &[DiscoveredEndpoint],
    roots_scanned: &[String],
) -> Value {
    let mut paths_map: BTreeMap<String, Map<String, Value>> = BTreeMap::new();

    for ep in endpoints {
        let (oa_path, params) = to_openapi_path(&ep.path);
        let method_key = match ep.method.to_ascii_lowercase().as_str() {
            "get" => "get",
            "post" => "post",
            "put" => "put",
            "delete" => "delete",
            "patch" => "patch",
            "head" => "head",
            "options" => "options",
            _ => "get",
        };
        let mut op = Map::new();
        op.insert(
            "summary".into(),
            json!(format!("{} {}", ep.method, ep.path)),
        );
        op.insert("tags".into(), json!([ep.repo]));
        if !params.is_empty() {
            let param_list: Vec<Value> = params
                .iter()
                .map(|name| {
                    json!({
                        "name": name,
                        "in": "path",
                        "required": true,
                        "schema": { "type": "string" }
                    })
                })
                .collect();
            op.insert("parameters".into(), Value::Array(param_list));
        }
        op.insert(
            "responses".into(),
            json!({ "200": { "description": "Discovered endpoint response" } }),
        );
        op.insert(
            "x-otto-source".into(),
            json!({
                "repo": ep.repo,
                "file": ep.file,
                "line": ep.line,
                "framework": ep.framework,
                "auth_hint": ep.auth_hint,
            }),
        );
        paths_map
            .entry(oa_path)
            .or_default()
            .entry(method_key.to_owned())
            .or_insert_with(|| Value::Object(op));
    }

    let paths_obj: Map<String, Value> = paths_map
        .into_iter()
        .map(|(k, v)| (k, Value::Object(v)))
        .collect();

    json!({
        "openapi": "3.0.3",
        "info": {
            "title": format!("{project_name} (Otto Discovered API)"),
            "version": "0.1.0",
            "description": format!(
                "Statically discovered HTTP routes across {} repository root(s).",
                roots_scanned.len()
            ),
        },
        "paths": Value::Object(paths_obj),
    })
}

/// Return concrete (non-parameterized) safe read-only GET/HEAD paths suitable
/// for passive/baseline DAST auditing against a confirmed live service.
pub fn safe_audit_paths(report: &RouteDiscoveryReport, limit: usize) -> Vec<&DiscoveredEndpoint> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for ep in &report.endpoints {
        if !matches!(ep.method.as_str(), "GET" | "HEAD") {
            continue;
        }
        // Only concrete paths without dynamic placeholders or wildcards.
        if ep.path.contains(':') || ep.path.contains('{') || ep.path.contains('*') {
            continue;
        }
        if seen.insert(ep.path.as_str()) {
            out.push(ep);
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_multi_repo_go_rust_express_spring_and_existing_openapi() {
        let dir = tempfile::tempdir().unwrap();
        let go_repo = dir.path().join("go-gateway");
        let rust_repo = dir.path().join("rust-edge");
        let js_repo = dir.path().join("node-bff");
        let java_repo = dir.path().join("java-psp");
        std::fs::create_dir_all(go_repo.join("internal/http")).unwrap();
        std::fs::create_dir_all(rust_repo.join("src")).unwrap();
        std::fs::create_dir_all(js_repo.join("src")).unwrap();
        std::fs::create_dir_all(java_repo.join("src/main/java")).unwrap();

        std::fs::write(
            go_repo.join("internal/http/routes.go"),
            r#"package http
func Register(app *fiber.App) {
    v1 := app.Group("/api/v1", authMiddleware)
    v1.Get("/players/:id", getPlayer)
    v1.Post("/deposits", createDeposit)
    http.HandleFunc("GET /healthz", health)
}
"#,
        )
        .unwrap();

        std::fs::write(
            rust_repo.join("src/routes.rs"),
            r#"pub fn router() -> Router {
    Router::new()
        .route("/edge/status", get(status).post(refresh))
}
"#,
        )
        .unwrap();

        std::fs::write(
            js_repo.join("src/app.ts"),
            r#"const router = express.Router();
router.get('/bff/session', requireAuth, getSession);
api.get('/should-not-match-client-call');
"#,
        )
        .unwrap();

        std::fs::write(
            java_repo.join("src/main/java/PspController.java"),
            r#"@RestController
@RequestMapping("/psp/v2")
public class PspController {
    @PostMapping("/callback")
    public Response callback() { return null; }
}
"#,
        )
        .unwrap();

        std::fs::write(
            go_repo.join("openapi.yaml"),
            r#"openapi: 3.0.3
info:
  title: Gateway Spec
  version: 1.2.0
paths:
  /api/v1/webhooks:
    post:
      security:
        - bearerAuth: []
      responses:
        '200':
          description: ok
"#,
        )
        .unwrap();

        let report = discover_routes(
            &[go_repo, rust_repo, js_repo, java_repo],
            "Casino Platform",
            &ScanSettings::default(),
        );

        assert_eq!(report.roots_scanned.len(), 4);
        assert_eq!(report.openapi_files.len(), 1);
        assert_eq!(
            report.openapi_files[0].title.as_deref(),
            Some("Gateway Spec")
        );

        let pairs: Vec<(&str, &str, &str)> = report
            .endpoints
            .iter()
            .map(|e| (e.method.as_str(), e.path.as_str(), e.framework.as_str()))
            .collect();
        assert!(pairs.contains(&("GET", "/api/v1/players/:id", "go-fiber")));
        assert!(pairs.contains(&("POST", "/api/v1/deposits", "go-fiber")));
        assert!(pairs.contains(&("GET", "/healthz", "go-net-http")));
        assert!(pairs.contains(&("POST", "/api/v1/webhooks", "openapi")));
        assert!(pairs.contains(&("GET", "/edge/status", "rust-axum")));
        assert!(pairs.contains(&("POST", "/edge/status", "rust-axum")));
        assert!(pairs.contains(&("GET", "/bff/session", "express")));
        assert!(pairs.contains(&("POST", "/psp/v2/callback", "spring")));
        assert!(!pairs
            .iter()
            .any(|(_, path, _)| *path == "/should-not-match-client-call"));

        // Verify synthesized OpenAPI 3.0.3 path parameterization (`:id` -> `{id}`).
        assert_eq!(report.openapi_spec["openapi"], "3.0.3");
        let player_op = &report.openapi_spec["paths"]["/api/v1/players/{id}"]["get"];
        assert_eq!(player_op["parameters"][0]["name"], "id");
        assert_eq!(
            player_op["x-otto-source"]["auth_hint"],
            "auth_middleware_or_annotation"
        );
    }

    #[test]
    fn skips_tests_resolves_go_consts_concats_helpers_and_collapses_all_middleware() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("go_gateway");
        std::fs::create_dir_all(repo.join("resources/bonus")).unwrap();
        std::fs::create_dir_all(repo.join("resources/flows")).unwrap();
        std::fs::create_dir_all(repo.join("resources/psp")).unwrap();

        // Test file MUST be ignored even with inline routes.
        std::fs::write(
            repo.join("resources/bonus/bonus_controller_test.go"),
            r#"package bonus
func TestProbe(t *testing.T) {
    app := fiber.New()
    app.Get("/probe", okHandler)
}
"#,
        )
        .unwrap();

        // Local const + app.All middleware + concrete app.Get/app.Post + auth filters.
        std::fs::write(
            repo.join("resources/bonus/bonus_controller.go"),
            r#"package bonus
func InitBonusPaths(app *fiber.App, gw helpers.GatewayService) {
    const getValidateBonusPath = "/gateway/bonus/:version/validate/:brand_id/:coupon"
    web_filters.AddBrandFilterToRoute(getValidateBonusPath, app)
    app.All(getValidateBonusPath, filters.AddServiceUriToContext(clients.Bonus, gw))
    app.Get(getValidateBonusPath, validateHandler)

    const claimCashbackPath = "/gateway/bonus/:version/cashback/eligibility/:brand_id"
    web_filters.AddTokenFilterToRoute(claimCashbackPath, app)
    app.All(claimCashbackPath, filters.AddServiceUriToContext(clients.Bonus, gw))
    app.All(claimCashbackPath, filters.PlayerTokenMiddlewareInstance.ExtractPlayerID)
    app.Post(claimCashbackPath, claimHandler)
}
"#,
        )
        .unwrap();

        // Package const block + concatenation + local helper calling app.Add(method, path, ...).
        std::fs::write(
            repo.join("resources/flows/flows_controller.go"),
            r#"package flows
const (
    frbChoicesPath      = "/gateway/promotions/flows/player/:version/:brand_id/frb-choices"
    frbChoiceSelectPath = frbChoicesPath + "/:choice_id/select"
)
func InitFlowsPaths(app *fiber.App, gw helpers.GatewayService) {
    registerPlayerRoute(app, gw, fiber.MethodGet, frbChoicesPath, FRBChoicesTarget)
    registerPlayerRoute(app, gw, fiber.MethodPost, frbChoiceSelectPath, FRBChoiceSelectTarget)
}
func registerPlayerRoute(app *fiber.App, gw helpers.GatewayService, method string, path string, target targetPath) {
    app.All(path, filters.PlayerTokenMiddlewareInstance.ExtractPlayerID)
    app.Add(method, path, forwardHandler)
}
"#,
        )
        .unwrap();

        // Genuine catch-all proxy route (only app.All, no concrete method) MUST be kept as ANY.
        std::fs::write(
            repo.join("resources/psp/psp_controller.go"),
            r#"package psp
func InitPSPPaths(app *fiber.App, gw helpers.GatewayService) {
    const pspWebRouterPath = "/gateway/pspweb/**"
    app.All(pspWebRouterPath, filters.AddServiceUriToContext(clients.PSP, gw))
    app.All(pspWebRouterPath, RoutePSPWeb)
}
"#,
        )
        .unwrap();

        let report = discover_routes(&[repo], "Gateway", &ScanSettings::default());
        assert!(
            !report
                .endpoints
                .iter()
                .any(|e| e.file.ends_with("_test.go") || e.path == "/probe"),
            "test routes must never be included: {:?}",
            report.endpoints
        );

        let find = |method: &str, path: &str| {
            report
                .endpoints
                .iter()
                .find(|e| e.method == method && e.path == path)
        };

        let validate = find("GET", "/gateway/bonus/:version/validate/:brand_id/:coupon")
            .expect("missing const GET route");
        assert_eq!(
            validate.auth_hint, None,
            "brand filter alone is not player auth"
        );
        assert!(
            find("ANY", "/gateway/bonus/:version/validate/:brand_id/:coupon").is_none(),
            "app.All middleware must collapse when concrete method exists"
        );

        let cashback = find(
            "POST",
            "/gateway/bonus/:version/cashback/eligibility/:brand_id",
        )
        .expect("missing const POST route");
        assert_eq!(
            cashback.auth_hint.as_deref(),
            Some("auth_middleware_or_annotation")
        );

        let frb_get = find(
            "GET",
            "/gateway/promotions/flows/player/:version/:brand_id/frb-choices",
        )
        .expect("missing helper GET route");
        assert_eq!(
            frb_get.auth_hint.as_deref(),
            Some("auth_middleware_or_annotation")
        );

        let frb_post = find(
            "POST",
            "/gateway/promotions/flows/player/:version/:brand_id/frb-choices/:choice_id/select",
        )
        .expect("missing concatenated const helper POST route");
        assert_eq!(
            frb_post.auth_hint.as_deref(),
            Some("auth_middleware_or_annotation")
        );

        assert!(
            find("ANY", "/gateway/pspweb/**").is_some(),
            "genuine catch-all app.All route must be kept"
        );
    }
}
