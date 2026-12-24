//! Line-based route finders for JavaScript/TypeScript, Rust and the JVM.
//!
//! They only see a method, a path and a hint about login, but they are quick and
//! work on files a parser cannot read. The security scan uses them directly; the
//! spec reader uses them to notice a route its own readers missed.

use std::collections::HashMap;
use std::path::Path;

use crate::text::{
    call_text, detect_auth_hint, extract_call_args, first_quoted_literal, is_identifier,
    looks_like_route_path, normalize_path, resolve_string_expr, strip_line_comment,
};

/// Directories that hold tests, build output or third-party code.
pub const EXCLUDED_DIRS: &[&str] = &[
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

/// One route registration.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FoundRoute {
    /// Upper-case HTTP method, or `ANY`.
    pub method: String,
    /// The path as the framework writes it, always with a leading slash.
    pub path: String,
    /// File relative to the repository root.
    pub file: String,
    /// 1-based line.
    pub line: u32,
    pub framework: String,
    /// `auth_middleware_or_annotation`, `optional_auth` or nothing.
    pub auth_hint: Option<String>,
}

/// Whether a file is a test, a fixture or a mock.
pub fn is_test_path(rel_path: &Path) -> bool {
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

pub fn has_js_route_token(content: &str) -> bool {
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

pub fn has_rust_route_token(content: &str) -> bool {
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

pub fn has_jvm_route_token(content: &str) -> bool {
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

pub fn extract_js_routes(content: &str, file: &str) -> Vec<FoundRoute> {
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
                let args = extract_call_args(&call_text(&lines, idx, line, pos + needle.len()));
                if let Some(first_arg) = args.first() {
                    if let Some(raw_path) = resolve_string_expr(first_arg, &bindings, &empty) {
                        // `app.get('title')` reads a setting; a route also has a handler.
                        if looks_like_route_path(&raw_path)
                            && (raw_path.starts_with('/') || args.len() >= 2)
                        {
                            if let Some(norm) = normalize_path("", &raw_path) {
                                let auth_hint = detect_auth_hint(&lines, idx, None);
                                out.push(FoundRoute {
                                    method: method.to_owned(),
                                    path: norm,
                                    file: file.to_owned(),
                                    line: (idx + 1) as u32,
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

pub fn extract_rust_routes(content: &str, file: &str) -> Vec<FoundRoute> {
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
                            out.push(FoundRoute {
                                method: method.to_owned(),
                                path: norm,
                                file: file.to_owned(),
                                line: (idx + 1) as u32,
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
                            out.push(FoundRoute {
                                method: method.to_owned(),
                                path: norm.clone(),
                                file: file.to_owned(),
                                line: (idx + 1) as u32,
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

pub fn extract_axum_methods(snippet: &str) -> Vec<&'static str> {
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

pub fn extract_jvm_routes(content: &str, file: &str) -> Vec<FoundRoute> {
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
                    out.push(FoundRoute {
                        method: method.to_owned(),
                        path: norm,
                        file: file.to_owned(),
                        line: (idx + 1) as u32,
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
                    out.push(FoundRoute {
                        method: method.to_owned(),
                        path: norm,
                        file: file.to_owned(),
                        line: (idx + 1) as u32,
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

pub fn extract_spring_request_method(after: &str) -> Option<&'static str> {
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
