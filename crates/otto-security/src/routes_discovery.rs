//! Multi-repo static HTTP route and OpenAPI specification discovery.
//!
//! Scans one or more local project roots for existing OpenAPI/Swagger specs and
//! framework route declarations (Go Fiber/Gin/Chi/Echo/`net/http`, Express/Fastify/Hono,
//! Rust Axum/Actix, Java Spring/JAX-RS) and synthesizes a unified OpenAPI 3.0.3
//! JSON specification even when repositories have no `openapi.yaml`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use ignore::WalkBuilder;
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
    /// Synthesized OpenAPI 3.0.3 document aggregating all discovered routes.
    pub openapi_spec: Value,
}

/// Discover HTTP routes and OpenAPI specs across all provided local roots.
pub fn discover_routes(
    roots: &[PathBuf],
    project_name: &str,
    settings: &ScanSettings,
) -> RouteDiscoveryReport {
    let mut roots_scanned = Vec::with_capacity(roots.len());
    let mut files_scanned = 0u32;
    let mut openapi_files = Vec::new();
    let mut endpoints = Vec::new();
    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    let mut truncated = false;

    for root in roots {
        if settings.is_root_excluded(root) {
            continue;
        }
        let root_str = root.to_string_lossy().into_owned();
        let repo = repo_name(root);
        roots_scanned.push(root_str.clone());

        let excludes = settings.effective_excludes_for_root(root);
        let exclude_set = exclude_globs_for_patterns(&excludes).ok();

        let mut walker = WalkBuilder::new(root);
        walker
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
                        if BASE_EXCLUDED_DIRS.contains(&name) || name == "vendor" || name == "dist"
                        {
                            return false;
                        }
                    }
                }
                true
            });

        let mut root_files = 0usize;
        for entry in walker.build().flatten() {
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            if root_files >= MAX_FILES_PER_ROOT || endpoints.len() >= MAX_ENDPOINTS {
                truncated = true;
                break;
            }
            let path = entry.path();
            let Ok(rel_path) = path.strip_prefix(root) else {
                continue;
            };
            if exclude_set
                .as_ref()
                .is_some_and(|set| set.is_match(rel_path))
            {
                continue;
            }
            let Some(kind) = classify_file(path) else {
                continue;
            };
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.len() == 0 || meta.len() > MAX_FILE_BYTES {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(path) else {
                continue;
            };
            root_files += 1;
            files_scanned = files_scanned.saturating_add(1);
            let rel_str = rel_path.to_string_lossy().replace('\\', "/");

            match kind {
                FileKind::YamlOrJson => {
                    if let Some((spec_info, spec_endpoints)) =
                        extract_openapi_spec(&content, &root_str, &repo, &rel_str)
                    {
                        openapi_files.push(spec_info);
                        for ep in spec_endpoints {
                            push_unique(&mut endpoints, &mut seen, ep, &mut truncated);
                        }
                    }
                }
                FileKind::Go => {
                    for ep in extract_go_routes(&content, &root_str, &repo, &rel_str) {
                        push_unique(&mut endpoints, &mut seen, ep, &mut truncated);
                    }
                }
                FileKind::JsTs => {
                    for ep in extract_js_routes(&content, &root_str, &repo, &rel_str) {
                        push_unique(&mut endpoints, &mut seen, ep, &mut truncated);
                    }
                }
                FileKind::Rust => {
                    for ep in extract_rust_routes(&content, &root_str, &repo, &rel_str) {
                        push_unique(&mut endpoints, &mut seen, ep, &mut truncated);
                    }
                }
                FileKind::Jvm => {
                    for ep in extract_jvm_routes(&content, &root_str, &repo, &rel_str) {
                        push_unique(&mut endpoints, &mut seen, ep, &mut truncated);
                    }
                }
            }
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
    seen: &mut HashSet<(String, String, String)>,
    ep: DiscoveredEndpoint,
    truncated: &mut bool,
) {
    if endpoints.len() >= MAX_ENDPOINTS {
        *truncated = true;
        return;
    }
    let key = (ep.root.clone(), ep.method.clone(), ep.path.clone());
    if seen.insert(key) {
        endpoints.push(ep);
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

fn detect_auth_hint(lines: &[&str], idx: usize, extra_context: Option<&str>) -> Option<String> {
    let start = idx.saturating_sub(3);
    let end = (idx + 3).min(lines.len());
    let mut combined = lines[start..end].join(" ").to_ascii_lowercase();
    if let Some(ctx) = extra_context {
        combined.push(' ');
        combined.push_str(&ctx.to_ascii_lowercase());
    }
    let auth_markers = [
        "auth",
        "jwt",
        "bearer",
        "rbac",
        "require_auth",
        "requireauth",
        "authenticated",
        "preauthorize",
        "rolesallowed",
        "security",
        "oauth",
        "session",
        "token",
        "protect",
        "guard",
    ];
    if auth_markers.iter().any(|m| combined.contains(m)) {
        Some("auth_middleware_or_annotation".to_owned())
    } else {
        None
    }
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
    let bytes = line.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && (in_single || in_double) {
            i += 2;
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
        } else if b == b'"' && !in_single {
            in_double = !in_double;
        } else if !in_single && !in_double && b == b'/' && bytes[i + 1] == b'/' {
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
// Go routes (Fiber, Gin, Echo, Chi, net/http)
// ---------------------------------------------------------------------------

fn extract_go_routes(content: &str, root: &str, repo: &str, file: &str) -> Vec<DiscoveredEndpoint> {
    let lines: Vec<&str> = content.lines().collect();
    let mut group_prefixes: HashMap<String, (String, Option<String>)> = HashMap::new();
    let mut out = Vec::new();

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

    for (idx, raw_line) in lines.iter().enumerate() {
        let line = strip_line_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }

        // Track router groups: `v1 := app.Group("/api/v1", authMw)`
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
                let after = &line[group_pos + ".Group(".len()..];
                if let Some(group_path) = first_quoted_literal(after) {
                    if !var_name.is_empty() && looks_like_route_path(group_path) {
                        let parent_prefix = group_prefixes
                            .get(parent_var)
                            .map(|(p, _)| p.as_str())
                            .unwrap_or("");
                        if let Some(full) = normalize_path(parent_prefix, group_path) {
                            let hint = detect_auth_hint(&lines, idx, Some(line));
                            group_prefixes.insert(var_name.to_owned(), (full, hint));
                        }
                    }
                }
            }
            continue;
        }

        // HandleFiber/Gin/Chi/Echo method calls
        let mut matched = false;
        for &(needle, method, framework) in GO_METHODS {
            if let Some(pos) = line.find(needle) {
                let receiver = line[..pos]
                    .trim()
                    .split([' ', '\t', '(', ','])
                    .next_back()
                    .unwrap_or("");
                let after = &line[pos + needle.len()..];
                if let Some(raw_path) = first_quoted_literal(after) {
                    if looks_like_route_path(raw_path) || raw_path.is_empty() {
                        let (prefix, group_auth) = group_prefixes
                            .get(receiver)
                            .map(|(p, a)| (p.as_str(), a.as_deref()))
                            .unwrap_or(("", None));
                        if let Some(norm) = normalize_path(prefix, raw_path) {
                            let auth_hint = detect_auth_hint(&lines, idx, group_auth);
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
                break;
            }
        }
        if matched {
            continue;
        }

        // Standard library net/http / gorilla mux: HandleFunc("/path", ...) or HandleFunc("GET /path", ...)
        for needle in [".HandleFunc(", ".Handle("] {
            if let Some(pos) = line.find(needle) {
                let after = &line[pos + needle.len()..];
                if let Some(raw_spec) = first_quoted_literal(after) {
                    let (method, raw_path) = split_go_122_pattern(raw_spec);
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
                                framework: "go-net-http".to_owned(),
                                auth_hint,
                            });
                        }
                    }
                }
                break;
            }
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
                let after = &line[pos + needle.len()..];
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
                                framework: "express".to_owned(),
                                auth_hint,
                            });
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

        // Axum `.route("/path", get(h).post(h2))` (may span 1–4 lines)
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
            if let Some(raw_path) = first_quoted_literal(after) {
                if looks_like_route_path(raw_path) {
                    if let Some(norm) = normalize_path("", raw_path) {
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
    // Limit search to the current `.route(...)` call by stopping at the next `.route(`.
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
            if let Some(raw_path) = first_quoted_literal(after) {
                if !seen_class {
                    if let Some(norm) = normalize_path("", raw_path) {
                        class_prefix = norm;
                    }
                } else if let Some(norm) = normalize_path(&class_prefix, raw_path) {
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
                let raw_path = first_quoted_literal(after).unwrap_or("");
                if !seen_class && ann == "@RequestMapping" {
                    if let Some(norm) = normalize_path("", raw_path) {
                        class_prefix = norm;
                    }
                } else if let Some(norm) = normalize_path(&class_prefix, raw_path) {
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
                if !inner.is_empty() && !params.contains(&inner.to_owned()) {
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
}
