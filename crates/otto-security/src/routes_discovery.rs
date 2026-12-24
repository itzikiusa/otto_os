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
use std::sync::{Mutex, OnceLock};

use ignore::{WalkBuilder, WalkState};
use otto_apispec::routes::{
    extract_js_routes, extract_jvm_routes, extract_rust_routes, find_go_routes, has_js_route_token,
    has_jvm_route_token, has_rust_route_token, is_test_path, FoundRoute, GoRoutes, GoSource,
    EXCLUDED_DIRS,
};
use otto_apispec::text::{merge_auth_hints, normalize_path, to_openapi_path};
use otto_core::cancel_signal::CancelSignal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::engine::BASE_EXCLUDED_DIRS;
use crate::incremental::exclude_globs_for_patterns;
use crate::ScanSettings;

const MAX_FILES_PER_ROOT: usize = 5_000;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_ENDPOINTS: usize = 2_500;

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
    /// What could not be read, so its routes are missing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Synthesized OpenAPI 3.0.3 document aggregating all discovered routes.
    pub openapi_spec: Value,
}

/// Finds the routes that a repository's Go files, given by their paths in it,
/// register, until the signal stops it. The error is the reason in words.
pub type GoFinder = fn(&Path, Vec<String>, &CancelSignal) -> Result<GoRoutes, String>;

/// The same for one discovery, with its signal.
type FindGo<'a> = dyn Fn(&Path, Vec<String>) -> Result<GoRoutes, String> + Sync + 'a;

static GO_FINDER: OnceLock<GoFinder> = OnceLock::new();

/// Name what reads Go files. Reading them evaluates code of the scanned
/// repository, so the daemon hands over a finder that runs in a process of its
/// own. The first call wins.
pub fn set_go_finder(find: GoFinder) {
    let _ = GO_FINDER.set(find);
}

/// Tests have no daemon binary to start. A release daemon never reads Go files
/// in its own process.
pub(crate) fn go_finder() -> GoFinder {
    match GO_FINDER.get() {
        Some(find) => *find,
        None if cfg!(any(test, debug_assertions)) => find_in_process,
        None => find_nothing,
    }
}

fn find_in_process(root: &Path, files: Vec<String>, _: &CancelSignal) -> Result<GoRoutes, String> {
    let sources = files.into_iter().map(|rel| GoSource { rel, text: None });
    Ok(find_go_routes(root, sources.collect()))
}

fn find_nothing(_: &Path, _: Vec<String>, _: &CancelSignal) -> Result<GoRoutes, String> {
    Err("the reader could not be started".into())
}

struct RootScanResult {
    root_str: String,
    files_scanned: u32,
    openapi_files: Vec<DiscoveredOpenApiFile>,
    endpoints: Vec<DiscoveredEndpoint>,
    truncated: bool,
    note: Option<String>,
}

#[derive(Default)]
struct ParallelRootAcc {
    openapi_files: Vec<DiscoveredOpenApiFile>,
    endpoints: Vec<DiscoveredEndpoint>,
    /// Go files, read together once the walk is over: a path may be a constant
    /// of another package.
    go_files: Vec<String>,
}

impl ParallelRootAcc {
    fn merge_from(&mut self, other: &mut ParallelRootAcc) {
        self.openapi_files.append(&mut other.openapi_files);
        self.endpoints.append(&mut other.endpoints);
        self.go_files.append(&mut other.go_files);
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
            || !self.local.go_files.is_empty()
        {
            let mut guard = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            guard.merge_from(&mut self.local);
        }
    }
}

fn scan_single_root(
    root: &Path,
    settings: &ScanSettings,
    walk_threads: usize,
    find_go: &FindGo<'_>,
) -> RootScanResult {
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
                    if BASE_EXCLUDED_DIRS.contains(&name) || EXCLUDED_DIRS.contains(&lower.as_str())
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
                FileKind::Go => flusher.local.go_files.push(rel_str),
                FileKind::JsTs => {
                    if has_js_route_token(&content) {
                        let extracted = collapse_any_middleware(endpoints_of(
                            extract_js_routes(&content, &rel_str),
                            root_str_ref,
                            repo_ref,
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
                        let extracted = endpoints_of(
                            extract_rust_routes(&content, &rel_str),
                            root_str_ref,
                            repo_ref,
                        );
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
                        let extracted = endpoints_of(
                            extract_jvm_routes(&content, &rel_str),
                            root_str_ref,
                            repo_ref,
                        );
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

    acc.go_files.sort();
    let mut note = None;
    let go = if acc.go_files.is_empty() {
        GoRoutes::default()
    } else {
        find_go(root, acc.go_files).unwrap_or_else(|why| {
            note = Some(format!("The Go routes of {repo} are missing: {why}."));
            GoRoutes::default()
        })
    };
    truncated |= go.truncated;
    for ep in collapse_any_middleware(endpoints_of(go.routes, &root_str, &repo)) {
        push_unique(&mut endpoints, &mut seen, ep, &mut truncated);
    }

    RootScanResult {
        root_str,
        files_scanned: files_scanned_atomic.load(Ordering::Relaxed) as u32,
        openapi_files: acc.openapi_files,
        endpoints,
        truncated,
        note,
    }
}

/// The report's rows for the routes found in one repository.
fn endpoints_of(found: Vec<FoundRoute>, root: &str, repo: &str) -> Vec<DiscoveredEndpoint> {
    found
        .into_iter()
        .map(|route| DiscoveredEndpoint {
            method: route.method,
            path: route.path,
            root: root.to_owned(),
            repo: repo.to_owned(),
            file: route.file,
            line: Some(u64::from(route.line)),
            framework: route.framework,
            auth_hint: route.auth_hint,
        })
        .collect()
}

/// Discover HTTP routes and OpenAPI specs across all provided local roots.
pub fn discover_routes(
    roots: &[PathBuf],
    project_name: &str,
    settings: &ScanSettings,
) -> RouteDiscoveryReport {
    let stop = CancelSignal::new();
    discover_routes_with(roots, project_name, settings, &|root, files| {
        go_finder()(root, files, &stop)
    })
}

/// [`discover_routes`] with its reader of Go files. Where that fails, the
/// report has every other route and says what is missing.
pub(crate) fn discover_routes_with(
    roots: &[PathBuf],
    project_name: &str,
    settings: &ScanSettings,
    find_go: &FindGo<'_>,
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
            .map(|root| scan_single_root(root, settings, max_threads, find_go))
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
                    let res = scan_single_root(
                        active_roots[idx],
                        settings,
                        walk_threads_per_root,
                        find_go,
                    );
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
    let mut notes = Vec::new();

    for res in per_root {
        notes.extend(res.note);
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
        notes,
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
    #[test]
    fn finds_go_routes_with_paths_that_are_not_plain_literals() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("shelf-service");
        std::fs::create_dir_all(repo.join("paths")).unwrap();
        std::fs::create_dir_all(repo.join("api")).unwrap();
        std::fs::write(
            repo.join("go.mod"),
            "module example.test/shelf\n\ngo 1.22\n",
        )
        .unwrap();
        std::fs::write(
            repo.join("paths/paths.go"),
            "package paths\n\nconst Base = \"/shelves\"\nconst Books = Base + \"/:shelf/books\"\n",
        )
        .unwrap();
        std::fs::write(
            repo.join("api/routes.go"),
            r#"package api

import (
	"example.test/shelf/paths"
	"github.com/gofiber/fiber/v2"
)

func Register(app *fiber.App) {
	app.Get("catalog/:version/:region/titles", listTitles)
	app.Get(paths.Books, listBooks)
	app.Put(
		"/shelves/:shelf/label",
		changeLabel,
	)
	for _, path := range []string{"/lamps", "/ladders"} {
		app.Delete(path, remove)
	}
	table := []struct {
		method string
		path   string
	}{
		{fiber.MethodPost, "/loans"},
		{fiber.MethodPatch, "/loans/:id"},
	}
	for _, row := range table {
		app.Add(row.method, row.path, handle)
	}
}
"#,
        )
        .unwrap();
        let report = discover_routes(&[repo], "Shelves", &ScanSettings::default());
        let mut found: Vec<String> = report
            .endpoints
            .iter()
            .map(|e| format!("{} {}", e.method, e.path))
            .collect();
        found.sort();
        assert_eq!(
            found,
            [
                "DELETE /ladders",
                "DELETE /lamps",
                "GET /catalog/:version/:region/titles",
                "GET /shelves/:shelf/books",
                "PATCH /loans/:id",
                "POST /loans",
                "PUT /shelves/:shelf/label",
            ]
        );
        assert!(!report.truncated);
        assert!(report.notes.is_empty());
    }

    #[test]
    fn a_scan_goes_on_without_the_go_routes_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let (shop, site) = (dir.path().join("shop"), dir.path().join("site"));
        std::fs::create_dir_all(shop.join("api")).unwrap();
        std::fs::create_dir_all(&site).unwrap();
        std::fs::write(shop.join("main.go"), "package main\n").unwrap();
        std::fs::write(shop.join("api/api.go"), "package api\n").unwrap();
        let js = "app.get('/items', listItems);\n";
        std::fs::write(shop.join("server.js"), js).unwrap();
        std::fs::write(site.join("server.js"), js).unwrap();

        let asked = Mutex::new(Vec::new());
        let report = discover_routes_with(
            &[shop.clone(), site],
            "Shop",
            &ScanSettings::default(),
            &|root, files| {
                asked.lock().unwrap().push((root.to_path_buf(), files));
                Err("it took too long".into())
            },
        );
        let found: Vec<_> = report
            .endpoints
            .iter()
            .map(|e| (&*e.repo, &*e.path))
            .collect();
        assert_eq!(found, [("shop", "/items"), ("site", "/items")]);
        assert_eq!(
            report.notes,
            ["The Go routes of shop are missing: it took too long."]
        );
        let sent = serde_json::to_value(&report).unwrap();
        assert_eq!(sent["notes"][0], report.notes[0]);
        // Only a repository with Go files is asked about.
        let files = vec!["api/api.go".to_owned(), "main.go".to_owned()];
        assert_eq!(*asked.lock().unwrap(), [(shop, files)]);
    }
}
