//! Specs a repository keeps itself, with their other files brought in.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use super::parse::{parse_document, parse_spec};
use super::refs::resolve;
use crate::langs::RepoFiles;
use crate::model::component_name;

/// Bytes looked at to tell a spec from any other YAML or JSON.
const HEAD: u64 = 8 * 1024;
/// Most specs of one repository that are read.
const MAX_SPECS: usize = 40;

pub(crate) struct OwnSpec {
    pub file: String,
    pub spec: Value,
    text: String,
}

impl OwnSpec {
    /// Line of an operation in the file.
    pub fn line_of(&self, path: &str, method: &str) -> Option<u32> {
        let names = [path.to_owned(), format!("\"{path}\""), format!("'{path}'")];
        let mut lines = self.text.lines().enumerate();
        let (at, _) = lines.find(|(_, line)| {
            let key = line.trim_start().split(": ").next().unwrap_or("");
            let key = key
                .trim_end()
                .trim_end_matches(['{', ' '])
                .trim_end_matches(':');
            names.iter().any(|n| n == key)
        })?;
        for (i, line) in lines.take(400) {
            let key = line.trim().trim_start_matches(['"', '\'']);
            if key.starts_with('/') {
                break;
            }
            let rest = key.strip_prefix(method);
            if rest.is_some_and(|r| r.trim_start_matches(['"', '\'']).starts_with(':')) {
                return u32::try_from(i + 1).ok();
            }
        }
        u32::try_from(at + 1).ok()
    }
}

/// Every readable OpenAPI or Swagger file, tests and samples left out.
pub(crate) fn find_own_specs(repo: &RepoFiles) -> Vec<OwnSpec> {
    let mut out = Vec::new();
    for rel in repo.paths().filter(|p| may_hold_spec(p)) {
        if out.len() >= MAX_SPECS || repo.cancelled() {
            break;
        }
        let Some(head) = repo.head(rel, HEAD) else {
            continue;
        };
        if !looks_like_spec(&head) {
            continue;
        }
        let Some(text) = repo.text(rel) else { continue };
        let Ok(mut doc) = parse_document(&text) else {
            continue;
        };
        if doc.get("paths").is_none() {
            continue;
        }
        bundle(repo, rel, &mut doc);
        if let Ok(spec) = parse_spec(&doc.to_string()) {
            out.push(OwnSpec {
                file: rel.to_owned(),
                spec,
                text,
            });
        }
    }
    out
}

/// Specs often live in folders such as `spec` that route finders leave out.
fn may_hold_spec(rel: &str) -> bool {
    let ext = rel.rsplit_once('.').map_or("", |(_, e)| e);
    matches!(ext, "yaml" | "yml" | "json")
        && !crate::langs::lines::is_test_path(std::path::Path::new(rel))
        && !rel
            .split('/')
            .any(|p| matches!(p, "test" | "mocks" | "mock" | "e2e" | "examples" | "vendor"))
}

fn looks_like_spec(head: &str) -> bool {
    head.lines().any(|line| {
        let line = line.trim_start().trim_start_matches(['{', ' ']);
        ["openapi", "swagger"].iter().any(|word| {
            let line = line.trim_start_matches(['"', '\'']);
            line.strip_prefix(word).is_some_and(|r| {
                r.trim_start_matches(['"', '\''])
                    .trim_start()
                    .starts_with(':')
            })
        })
    })
}

struct Bundler<'r> {
    repo: &'r RepoFiles,
    files: BTreeMap<String, Option<Value>>,
    /// `file#pointer` to the name it was hoisted under.
    hoisted: BTreeMap<String, String>,
    schemas: Map<String, Value>,
    prefix: &'static str,
    left: usize,
}

/// Replace references to other files by what they hold.
fn bundle(repo: &RepoFiles, file: &str, doc: &mut Value) {
    let old = doc.get("swagger").is_some();
    let holder = if old { "definitions" } else { "components" };
    let existing = if old {
        doc.get("definitions")
    } else {
        doc.get("components").and_then(|c| c.get("schemas"))
    };
    let mut bundler = Bundler {
        repo,
        files: BTreeMap::new(),
        hoisted: BTreeMap::new(),
        schemas: existing
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        prefix: if old {
            "#/definitions/"
        } else {
            "#/components/schemas/"
        },
        left: 200_000,
    };
    let known = bundler.schemas.len();
    bundler.walk(file, true, doc, 0);
    if bundler.schemas.len() == known {
        return;
    }
    // Only what was added; the document's own schemas were walked in place.
    let added: Map<String, Value> = bundler.schemas.into_iter().collect();
    let target = if old {
        &mut doc[holder]
    } else {
        if !doc[holder].is_object() {
            doc[holder] = json!({});
        }
        &mut doc[holder]["schemas"]
    };
    if !target.is_object() {
        *target = json!({});
    }
    if let Some(map) = target.as_object_mut() {
        for (name, value) in added {
            map.entry(name).or_insert(value);
        }
    }
}

impl Bundler<'_> {
    fn walk(&mut self, file: &str, main: bool, node: &mut Value, depth: usize) {
        if depth > 80 || self.left == 0 {
            return;
        }
        self.left -= 1;
        let reference = node.get("$ref").and_then(Value::as_str).map(str::to_owned);
        if let Some(reference) = reference {
            self.follow(file, main, &reference, node, depth);
            return;
        }
        match node {
            Value::Object(map) => {
                for value in map.values_mut() {
                    self.walk(file, main, value, depth + 1);
                }
            }
            Value::Array(items) => {
                for value in items {
                    self.walk(file, main, value, depth + 1);
                }
            }
            _ => {}
        }
    }

    fn follow(&mut self, file: &str, main: bool, reference: &str, node: &mut Value, depth: usize) {
        let (other, pointer) = reference.split_once('#').unwrap_or((reference, ""));
        if other.is_empty() && main {
            return;
        }
        if other.contains("://") {
            *node = crate::model::unknown_schema();
            return;
        }
        let target_file = if other.is_empty() {
            file.to_owned()
        } else {
            sibling(file, other)
        };
        let key = format!("{target_file}#{pointer}");
        if let Some(name) = self.hoisted.get(&key) {
            *node = json!({ "$ref": format!("{}{name}", self.prefix) });
            return;
        }
        if !self.files.contains_key(&target_file) {
            let doc = self
                .repo
                .text(&target_file)
                .and_then(|t| parse_document(&t).ok());
            self.files.insert(target_file.clone(), doc);
        }
        let found = self
            .files
            .get(&target_file)
            .and_then(Option::as_ref)
            .and_then(|doc| {
                if pointer.is_empty() {
                    Some(doc)
                } else {
                    resolve(doc, &format!("#{pointer}"))
                }
            })
            .cloned();
        let Some(mut value) = found else {
            *node = crate::model::unknown_schema();
            return;
        };
        let is_schema = value.as_object().is_some_and(|m| {
            ["type", "properties", "allOf", "oneOf", "anyOf", "enum"]
                .iter()
                .any(|k| m.contains_key(*k))
                && !m.contains_key("in")
        });
        if !is_schema {
            self.walk(&target_file, false, &mut value, depth + 1);
            *node = value;
            return;
        }
        let last = if pointer.is_empty() {
            let stem = target_file.rsplit('/').next().unwrap_or("Schema");
            stem.split('.').next().unwrap_or("Schema")
        } else {
            pointer.rsplit('/').next().unwrap_or("Schema")
        };
        let base = component_name(last);
        let mut name = base.clone();
        let mut n = 2;
        while self.schemas.contains_key(&name) {
            name = format!("{base}_{n}");
            n += 1;
        }
        self.hoisted.insert(key, name.clone());
        self.schemas.insert(name.clone(), json!({}));
        self.walk(&target_file, false, &mut value, depth + 1);
        self.schemas.insert(name.clone(), value);
        *node = json!({ "$ref": format!("{}{name}", self.prefix) });
    }
}

/// A path relative to another file of the repository.
fn sibling(file: &str, other: &str) -> String {
    let mut parts: Vec<&str> = file.split('/').collect();
    parts.pop();
    for part in other.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/")
}
