//! Reads real repositories and prints one table about them.
//!
//! Run by hand, with the folders in a file that is not part of this repository:
//!
//! ```text
//! OTTO_APISPEC_REPOS=/path/to/list.txt OTTO_APISPEC_DOCS=/path/to/docs \
//!   cargo test -p otto-apispec --test repos -- --ignored --nocapture
//! ```
//!
//! The list has one folder per line. The optional docs folder holds
//! `<repository>/api-openapi.yaml`, a spec to compare with; it is compared only
//! and does not fill any gaps. Set `OTTO_APISPEC_DETAILS=1` for the differences.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use otto_apispec::{deref, parse_spec, read_repo, validate, FieldOrigin, ReadOptions, RepoApi};
use serde_json::Value;

const METHODS: &[&str] = &["get", "put", "post", "delete", "patch", "options", "head"];

fn shape(path: &str) -> String {
    otto_apispec::text::path_shape(path)
}

/// Operations of a spec by method and path without parameter names.
fn operations(spec: &Value) -> BTreeMap<(String, String), Value> {
    let mut out = BTreeMap::new();
    for (path, item) in spec["paths"].as_object().into_iter().flatten() {
        for method in METHODS {
            if let Some(op) = item.get(*method) {
                out.insert((method.to_uppercase(), shape(path)), op.clone());
            }
        }
    }
    out
}

fn fields(spec: &Value, schema: &Value) -> BTreeSet<String> {
    let whole = deref(spec, schema);
    let whole = whole.get("items").cloned().unwrap_or(whole);
    let mut out: BTreeSet<String> = whole["properties"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, _)| name.clone())
        .collect();
    for part in whole["allOf"].as_array().into_iter().flatten() {
        out.extend(fields(spec, part));
    }
    out
}

fn body(spec: &Value, holder: &Value) -> BTreeSet<String> {
    let holder = deref(spec, holder);
    holder["content"]
        .as_object()
        .and_then(|c| c.values().next())
        .map(|m| fields(spec, &m["schema"]))
        .unwrap_or_default()
}

fn success(op: &Value) -> &Value {
    op["responses"]
        .as_object()
        .into_iter()
        .flatten()
        .find(|(status, _)| status.starts_with('2'))
        .map_or(&Value::Null, |(_, response)| response)
}

struct Differences {
    only_docs: Vec<String>,
    only_code: Vec<String>,
    fields: Vec<String>,
}

fn against_docs(api: &RepoApi, docs: &Value) -> Differences {
    let ours = operations(&api.spec);
    let theirs = operations(docs);
    let missing = |a: &BTreeMap<(String, String), Value>, b: &BTreeMap<(String, String), Value>| {
        a.keys()
            .filter(|k| !b.contains_key(*k))
            .map(|(method, path)| format!("{method} {path}"))
            .collect::<Vec<_>>()
    };
    let mut different = Vec::new();
    for (key, op) in &ours {
        let Some(other) = theirs.get(key) else {
            continue;
        };
        let pairs = [
            (
                "request",
                body(&api.spec, &op["requestBody"]),
                body(docs, &other["requestBody"]),
            ),
            (
                "response",
                body(&api.spec, success(op)),
                body(docs, success(other)),
            ),
        ];
        for (what, a, b) in pairs {
            if !a.is_empty() && !b.is_empty() && a != b {
                let extra: Vec<_> = a.difference(&b).collect();
                let lacking: Vec<_> = b.difference(&a).collect();
                different.push(format!(
                    "{} {} {what}: only in code {extra:?}, only in docs {lacking:?}",
                    key.0, key.1
                ));
            }
        }
    }
    Differences {
        only_docs: missing(&theirs, &ours),
        only_code: missing(&ours, &theirs),
        fields: different,
    }
}

fn percent(api: &RepoApi, origin: impl Fn(&otto_apispec::OperationReport) -> FieldOrigin) -> usize {
    let known = api
        .operations
        .iter()
        .filter(|o| origin(o) != FieldOrigin::Unknown)
        .count();
    (known * 100)
        .checked_div(api.operations.len())
        .unwrap_or(100)
}

#[test]
#[ignore = "needs a list of repositories on this computer"]
fn read_real_repositories() {
    let list = std::env::var("OTTO_APISPEC_REPOS").expect("OTTO_APISPEC_REPOS names a file");
    let docs = std::env::var("OTTO_APISPEC_DOCS").ok().map(PathBuf::from);
    let details = std::env::var("OTTO_APISPEC_DETAILS").is_ok();
    let list = std::fs::read_to_string(list).expect("the list of repositories");
    let mut invalid = Vec::new();
    println!(
        "{:<36}{:>7}{:>7}{:>7}{:>7}{:>7}{:>7}{:>10}{:>10}{:>8}{:>6}{:>8}",
        "repository",
        "routes",
        "look",
        "req%",
        "resp%",
        "login%",
        "valid",
        "only docs",
        "only code",
        "fields",
        "cut",
        "ms"
    );
    let mut total = 0;
    for line in list.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let root = Path::new(line);
        let name = root
            .file_name()
            .map_or_else(|| line.to_owned(), |n| n.to_string_lossy().into_owned());
        let start = Instant::now();
        let api = match read_repo(root, &ReadOptions::default()) {
            Ok(api) => api,
            Err(error) => {
                println!("{name:<36}{error}");
                continue;
            }
        };
        let took = start.elapsed().as_millis();
        total += api.operations.len();
        let problems = validate(&api.spec);
        let compared = docs
            .as_ref()
            .map(|d| d.join(&name).join("api-openapi.yaml"))
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| parse_spec(&t).ok())
            .map(|d| against_docs(&api, &d));
        let count = |f: fn(&Differences) -> &Vec<String>| {
            compared
                .as_ref()
                .map_or_else(|| "-".to_owned(), |d| f(d).len().to_string())
        };
        println!(
            "{:<36}{:>7}{:>7}{:>7}{:>7}{:>7}{:>7}{:>10}{:>10}{:>8}{:>6}{:>8}",
            name,
            api.operations.len(),
            api.needs_look.len(),
            percent(&api, |o| o.request),
            percent(&api, |o| o.response),
            percent(&api, |o| o.auth),
            if problems.is_empty() { "yes" } else { "NO" },
            count(|d| &d.only_docs),
            count(|d| &d.only_code),
            count(|d| &d.fields),
            if api.truncated { "yes" } else { "" },
            took
        );
        if details {
            for n in &api.needs_look {
                println!("    look {}:{} {} ({})", n.file, n.line, n.text, n.reason);
            }
            if let Some(d) = &compared {
                for (what, items) in [
                    ("only docs", &d.only_docs),
                    ("only code", &d.only_code),
                    ("fields", &d.fields),
                ] {
                    for item in items {
                        println!("    {what}: {item}");
                    }
                }
            }
        }
        for problem in problems.iter().take(10) {
            println!("    invalid: {problem}");
        }
        if !problems.is_empty() {
            invalid.push(name);
        }
        // The old finder stopped here without saying so.
        assert!(
            api.truncated || api.files_scanned < 60_000,
            "a limit was reached without truncated = true"
        );
    }
    println!("{total} operations");
    assert!(invalid.is_empty(), "invalid spec for {invalid:?}");
}
