//! Puts what the readers found, the repository's own spec and an outside spec
//! together into one document.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value};

use crate::doc::{find_own_specs, import, prune, resolve, Names, OwnSpec, METHODS};
use crate::langs::{Found, RepoFiles};
use crate::model::{
    any_of, component_name, is_unknown_schema, unknown_schema, Auth, Op, Reply, Request, Scheme,
};
use crate::text::{optional_paths, path_shape, plain_pattern, template_and_patterns};
use crate::{FieldOrigin, NeedsLook, OperationReport, RepoApi, SpecOrigin};

/// What a route for every method becomes in the document.
const ANY_METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE"];
/// Where operations go that an OpenAPI path item cannot hold.
const EXTRA: &str = "x-otto-operations";
/// Host and patterns an operation answers for, beside its method and path.
const MATCH: &str = "x-otto-match";

struct Entry {
    /// Upper case.
    method: String,
    path: String,
    host: Option<String>,
    /// What the router demands of each path parameter, in their order.
    patterns: Vec<String>,
    op: Map<String, Value>,
    file: Option<String>,
    line: Option<u32>,
    framework: Option<String>,
    request: FieldOrigin,
    response: FieldOrigin,
    auth: FieldOrigin,
    /// Comes from a route that takes every method.
    any: bool,
    /// The path ends in a part that matches everything.
    wildcard: bool,
    in_code: bool,
    in_spec: bool,
}

impl Entry {
    fn key(&self) -> String {
        let named = param_names(&self.path).into_iter();
        let patterns = named.zip(self.patterns.iter().cloned());
        key_of(&self.method, &self.path, self.host.as_deref(), patterns)
    }

    /// Whether both answer for the same host and the same values.
    fn same_match(&self, other: &Entry) -> bool {
        self.host == other.host && self.patterns == other.patterns
    }

    /// Host and patterns for the document; `None` when there are none.
    fn matches(&self) -> Option<Value> {
        let named = param_names(&self.path).into_iter().zip(&self.patterns);
        let patterns: Map<String, Value> = named
            .filter(|(_, p)| !p.is_empty())
            .map(|(name, p)| (name, json!(p)))
            .collect();
        let mut out = Map::new();
        if let Some(host) = &self.host {
            out.insert("host".to_owned(), json!(host));
        }
        if !patterns.is_empty() {
            out.insert("patterns".to_owned(), Value::Object(patterns));
        }
        (!out.is_empty()).then_some(Value::Object(out))
    }
}

/// Names of the parameters in a path template.
fn param_names(path: &str) -> Vec<String> {
    path.split('{')
        .skip(1)
        .filter_map(|s| s.split_once('}').map(|(n, _)| n.to_owned()))
        .collect()
}

/// `GET /seeds/{id} [shop.example; id=[0-9]+]`: what is demanded beside method
/// and path follows in brackets.
fn key_of(
    method: &str,
    path: &str,
    host: Option<&str>,
    patterns: impl Iterator<Item = (String, String)>,
) -> String {
    let patterns = patterns
        .filter(|(_, pattern)| !pattern.is_empty())
        .map(|(name, pattern)| format!("{name}={pattern}"));
    let demands: Vec<String> = host
        .map(str::to_owned)
        .into_iter()
        .chain(patterns)
        .collect();
    let method = method.to_ascii_uppercase();
    if demands.is_empty() {
        format!("{method} {path}")
    } else {
        format!("{method} {path} [{}]", demands.join("; "))
    }
}

/// The name of an operation of the document that stays the same across
/// readings. It depends on nothing but the operation itself: two operations
/// with one method and path differ in their host or their patterns.
pub fn operation_key(method: &str, path: &str, op: &Value) -> String {
    let demands = &op[MATCH];
    let patterns = param_names(path).into_iter().map(|name| {
        let pattern = demands["patterns"][name.as_str()].as_str().unwrap_or("");
        let pattern = pattern.to_owned();
        (name, pattern)
    });
    key_of(method, path, demands["host"].as_str(), patterns)
}

/// Two paths that differ only in a closing slash are two routes.
fn exact_shape(path: &str) -> String {
    let slash = path.len() > 1 && path.ends_with('/');
    format!("{}{}", path_shape(path), if slash { "/" } else { "" })
}

pub(crate) fn build(repo: &RepoFiles, found: Vec<Found>, docs: Option<&Value>) -> RepoApi {
    let title = repo
        .root()
        .canonicalize()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "API".to_owned());
    let mut doc = json!({
        "openapi": "3.0.3",
        "info": {"title": title, "version": "0.0.0"},
        "paths": {},
        "components": {},
    });
    let mut needs_look = Vec::new();
    let mut truncated = repo.truncated();
    let mut notes = Vec::new();
    let mut code: Vec<Entry> = Vec::new();
    for mut one in found {
        truncated |= one.truncated;
        needs_look.append(&mut one.needs_look);
        notes.append(&mut one.notes);
        code.extend(code_entries(one, &mut doc));
    }
    let mut code = unique(code, &mut needs_look);

    let own = find_own_specs(repo);
    let mut entries: Vec<Entry> = Vec::new();
    let mut origin = SpecOrigin::Code;
    for spec in own {
        let Some(base) = belongs(&spec, &code) else {
            needs_look.push(NeedsLook {
                file: spec.file.clone(),
                line: 1,
                text: spec.spec["info"]["title"]
                    .as_str()
                    .unwrap_or("API")
                    .to_owned(),
                reason: "None of the operations of this spec is registered in the code. It may \
                         describe another service, so it was left out."
                    .to_owned(),
            });
            continue;
        };
        if origin == SpecOrigin::Code {
            origin = SpecOrigin::RepoSpec {
                file: spec.file.clone(),
            };
            doc["info"] = spec.spec["info"].clone();
            for key in ["servers", "tags", "externalDocs"] {
                // With the base path in the paths, the servers would repeat it.
                if let Some(value) = spec
                    .spec
                    .get(key)
                    .filter(|_| key != "servers" || base.is_empty())
                {
                    doc[key] = value.clone();
                }
            }
        }
        for entry in spec_entries(&spec, &base, &mut doc) {
            let known = entries.iter().any(|e| {
                e.method == entry.method && exact_shape(&e.path) == exact_shape(&entry.path)
            });
            if !known {
                entries.push(entry);
            }
        }
    }

    add_lost_prefixes(&mut code, &entries);
    let has_spec = origin != SpecOrigin::Code;
    let mut only_in_code = Vec::new();
    let documented: BTreeSet<String> = entries.iter().map(|e| path_shape(&e.path)).collect();
    for entry in code {
        match position(&entries, &entry) {
            Some(at) => join(&mut entries[at], entry),
            None => {
                // The other methods of a route for all of them are no news when
                // the spec lists the ones that matter.
                let news = !entry.any || !documented.contains(&path_shape(&entry.path));
                if has_spec && news {
                    only_in_code.push(entries.len());
                }
                entries.push(entry);
            }
        }
    }
    if let Some(docs) = docs {
        fill_from_docs(docs, &mut entries, &mut doc);
        needs_look.extend(only_in_docs(docs, &entries));
    }
    same_names(&mut entries);
    operation_ids(&mut entries);
    let only_in_code = only_in_code.into_iter().map(|i| entries[i].key()).collect();
    let only_in_spec = entries
        .iter()
        .filter(|e| has_spec && !e.in_code)
        .map(Entry::key)
        .collect();
    let operations = entries
        .iter()
        .map(|e| OperationReport {
            key: e.key(),
            method: e.method.clone(),
            path: e.path.clone(),
            file: e.file.clone(),
            line: e.line,
            request: e.request,
            response: e.response,
            auth: e.auth,
        })
        .collect();
    place_all(entries, &mut doc);
    prune(&mut doc);
    if !notes.is_empty() {
        notes.sort();
        notes.dedup();
        doc["x-otto-notes"] = json!(notes);
    }
    needs_look.sort_by(|a, b| {
        (&a.file, a.line, &a.text, &a.reason).cmp(&(&b.file, b.line, &b.text, &b.reason))
    });
    needs_look.dedup();
    RepoApi {
        spec: doc,
        origin,
        operations,
        needs_look,
        only_in_spec,
        only_in_code,
        files_scanned: repo.files_read(),
        truncated,
    }
}

// ---------------------------------------------------------------- from code

fn code_entries(found: Found, doc: &mut Value) -> Vec<Entry> {
    let schemas: Map<String, Value> = found.components.schemas.into_iter().collect();
    let from = json!({ "components": { "schemas": schemas } });
    let mut names = Names::default();
    let mut out = Vec::new();
    for op in found.ops {
        let wildcard = ends_open(&op.path);
        for path in optional_paths(&op.path) {
            let (path, demanded) = template_and_patterns(&path);
            let (in_path, mut patterns): (Vec<String>, Vec<String>) = demanded.into_iter().unzip();
            for (name, pattern) in in_path.iter().zip(&mut patterns) {
                if let Some(given) = op.patterns.get(name).filter(|_| pattern.is_empty()) {
                    *pattern = plain_pattern(given);
                }
            }
            let path = if path.starts_with('/') {
                path
            } else {
                format!("/{path}")
            };
            let raw = Value::Object(operation(&op, &path, &in_path, doc));
            let Value::Object(value) = import(&from, &raw, doc, &mut names) else {
                continue;
            };
            let any = matches!(op.method.as_str(), "ANY" | "ALL" | "*" | "");
            let methods = if any {
                ANY_METHODS.iter().map(|m| (*m).to_owned()).collect()
            } else {
                vec![op.method.to_uppercase()]
            };
            for method in methods {
                let mut value = value.clone();
                if any {
                    value.insert("x-otto-any".to_owned(), json!(true));
                }
                out.push(Entry {
                    method,
                    path: path.clone(),
                    host: op.host.clone().filter(|h| !h.is_empty()),
                    patterns: patterns.clone(),
                    op: value,
                    file: Some(op.file.clone()),
                    line: Some(op.line),
                    framework: Some(op.framework.clone()).filter(|f| !f.is_empty()),
                    request: match op.request {
                        Request::Unknown => FieldOrigin::Unknown,
                        _ => FieldOrigin::Code,
                    },
                    response: if op.replies.iter().any(is_known_answer) {
                        FieldOrigin::Code
                    } else {
                        FieldOrigin::Unknown
                    },
                    auth: match op.auth {
                        Auth::Unknown => FieldOrigin::Unknown,
                        _ => FieldOrigin::Code,
                    },
                    any,
                    wildcard,
                    in_code: true,
                    in_spec: false,
                });
            }
        }
    }
    out
}

/// Whether the last part of a path matches any number of segments.
fn ends_open(raw: &str) -> bool {
    let last = raw.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    last.contains('*') || last.contains("...") || last == "+" || last.ends_with(":.*}")
}

/// A reply that says what the operation gives when it works.
fn is_known_answer(reply: &Reply) -> bool {
    !reply.unknown
        && reply
            .status
            .is_some_and(|s| s == 101 || (200..400).contains(&s))
}

fn operation(op: &Op, path: &str, in_path: &[String], doc: &mut Value) -> Map<String, Value> {
    let mut out = Map::new();
    let tags = if op.tags.is_empty() {
        default_tag(path).into_iter().collect()
    } else {
        op.tags.clone()
    };
    if !tags.is_empty() {
        out.insert("tags".to_owned(), json!(tags));
    }
    for (key, value) in [("summary", &op.summary), ("description", &op.description)] {
        if let Some(text) = value.as_ref().filter(|t| !t.trim().is_empty()) {
            out.insert(key.to_owned(), json!(text));
        }
    }
    if let Some(id) = op.operation_id.as_ref().filter(|i| !i.is_empty()) {
        out.insert("operationId".to_owned(), json!(id));
    } else if !op.handler.is_empty() {
        out.insert("x-handler".to_owned(), json!(op.handler));
    }
    if op.deprecated {
        out.insert("deprecated".to_owned(), json!(true));
    }
    let mut params: Vec<Value> = Vec::new();
    let mut seen: BTreeSet<(&str, String)> = BTreeSet::new();
    for name in in_path {
        let known = op
            .params
            .iter()
            .find(|p| p.place == crate::model::Place::Path && same_param(&p.name, name));
        seen.insert(("path", name.clone()));
        params.push(parameter(
            "path",
            name,
            known.map_or_else(|| json!({"type": "string"}), |p| p.schema.clone()),
            true,
            known.and_then(|p| p.description.as_deref()),
        ));
    }
    for param in &op.params {
        let place = param.place.name();
        // OpenAPI describes these three headers elsewhere.
        let elsewhere = place == "header"
            && ["accept", "content-type", "authorization"]
                .contains(&param.name.to_ascii_lowercase().as_str());
        if place == "path" || elsewhere || param.name.is_empty() {
            continue;
        }
        let key = if place == "header" {
            param.name.to_ascii_lowercase()
        } else {
            param.name.clone()
        };
        if seen.insert((place, key)) {
            params.push(parameter(
                place,
                &param.name,
                param.schema.clone(),
                param.required,
                param.description.as_deref(),
            ));
        }
    }
    if !params.is_empty() {
        out.insert("parameters".to_owned(), Value::Array(params));
    }
    if let Request::Bodies { bodies, required } = &op.request {
        let mut content: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for body in bodies {
            content
                .entry(body.mime.clone())
                .or_default()
                .push(body.schema.clone());
        }
        if !content.is_empty() {
            let content: Map<String, Value> = content
                .into_iter()
                .map(|(mime, schemas)| (mime, json!({ "schema": any_of(schemas) })))
                .collect();
            out.insert(
                "requestBody".to_owned(),
                json!({ "content": content, "required": required }),
            );
        }
    }
    out.insert("responses".to_owned(), responses(&op.replies));
    match &op.auth {
        Auth::None => {
            out.insert("security".to_owned(), json!([]));
        }
        Auth::Schemes { any_of, optional } => {
            let security = security(any_of, *optional, doc);
            out.insert("security".to_owned(), security);
        }
        Auth::Unknown => {}
    }
    if !op.notes.is_empty() {
        out.insert("x-otto-notes".to_owned(), json!(op.notes));
    }
    out
}

/// Readers may keep the framework's marks on a name; the template does not.
fn same_param(given: &str, name: &str) -> bool {
    given.trim_matches(['*', '?', ':', '+']) == name
        || (given.trim_matches(['*', '+']).is_empty() && name.starts_with("wildcard"))
}

fn parameter(
    place: &str,
    name: &str,
    schema: Value,
    required: bool,
    description: Option<&str>,
) -> Value {
    let mut out = json!({ "name": name, "in": place, "required": required, "schema": schema });
    if let Some(text) = description {
        out["description"] = json!(text);
    }
    out
}

/// The first part of a path that says something.
fn default_tag(path: &str) -> Option<String> {
    path.split('/')
        .find(|p| {
            let version = p.strip_prefix(['v', 'V']).unwrap_or(p);
            !p.is_empty()
                && !p.contains('{')
                && !p.eq_ignore_ascii_case("api")
                && !version.chars().all(|c| c.is_ascii_digit() || c == '.')
        })
        .map(str::to_owned)
}

fn responses(replies: &[Reply]) -> Value {
    let mut out: BTreeMap<String, BTreeMap<String, Vec<Value>>> = BTreeMap::new();
    for reply in replies {
        let status = match reply.status {
            Some(s) if (100..600).contains(&s) => s.to_string(),
            Some(s) if (1..6).contains(&s) => format!("{s}XX"),
            _ => "default".to_owned(),
        };
        let content = out.entry(status).or_default();
        let schema = match (&reply.schema, reply.unknown) {
            (Some(schema), _) => schema.clone(),
            (None, true) => unknown_schema(),
            (None, false) => continue,
        };
        let mime = reply
            .mime
            .clone()
            .unwrap_or_else(|| "application/json".to_owned());
        content.entry(mime).or_default().push(schema);
    }
    if out.is_empty() {
        return json!({"default": {
            "description": "Not known from the code.", "x-otto-unknown": true,
        }});
    }
    let mut map = Map::new();
    for (status, content) in out {
        let description = match status.parse::<i64>() {
            Ok(code) => crate::go::status_text(code).unwrap_or_else(|| "Response".to_owned()),
            Err(_) if status == "default" => "Any other answer".to_owned(),
            Err(_) => format!("Any {status} answer"),
        };
        let mut value = json!({ "description": description });
        if !content.is_empty() {
            let content: Map<String, Value> = content
                .into_iter()
                .map(|(mime, schemas)| (mime, json!({ "schema": any_of(schemas) })))
                .collect();
            value["content"] = Value::Object(content);
        }
        map.insert(status, value);
    }
    Value::Object(map)
}

fn security(alternatives: &[Vec<Scheme>], optional: bool, doc: &mut Value) -> Value {
    let mut out = Vec::new();
    for set in alternatives {
        let mut entry = Map::new();
        for scheme in set {
            let (name, definition) = scheme.component();
            if !doc["components"]["securitySchemes"].is_object() {
                doc["components"]["securitySchemes"] = json!({});
            }
            doc["components"]["securitySchemes"][name.as_str()] = definition;
            entry.insert(name, json!([]));
        }
        let entry = Value::Object(entry);
        if !out.contains(&entry) {
            out.push(entry);
        }
    }
    if optional && !out.contains(&json!({})) {
        out.push(json!({}));
    }
    Value::Array(out)
}

/// Keep the first of several registrations of one operation. Another host or
/// another pattern makes another operation: both answer.
fn unique(code: Vec<Entry>, needs_look: &mut Vec<NeedsLook>) -> Vec<Entry> {
    let identity = |e: &Entry| {
        (
            e.method.clone(),
            exact_shape(&e.path),
            e.host.clone(),
            e.patterns.clone(),
        )
    };
    let exact: BTreeSet<_> = code.iter().filter(|e| !e.any).map(identity).collect();
    let mut at: BTreeMap<_, usize> = BTreeMap::new();
    let mut out: Vec<Entry> = Vec::new();
    for entry in code {
        // A route for every method leaves room for the exact ones.
        if entry.any && exact.contains(&identity(&entry)) {
            continue;
        }
        let key = identity(&entry);
        let Some(first) = at.get(&key).map(|i| &out[*i]) else {
            at.insert(key, out.len());
            out.push(entry);
            continue;
        };
        if first.file == entry.file && first.line == entry.line {
            continue;
        }
        let method = if entry.any { "ANY" } else { &entry.method };
        needs_look.push(NeedsLook {
            file: entry.file.clone().unwrap_or_default(),
            line: entry.line.unwrap_or(0),
            text: format!("{method} {}", entry.path),
            reason: format!(
                "This route is already registered at {}:{}; only that one is listed.",
                first.file.as_deref().unwrap_or(""),
                first.line.unwrap_or(0)
            ),
        });
    }
    out
}

// ---------------------------------------------------------------- own spec

/// Path of the first server, which may or may not be part of the routes.
fn base_path(spec: &Value) -> String {
    let url = spec["servers"][0]["url"].as_str().unwrap_or("");
    let path = match url.split_once("://") {
        Some((_, rest)) => rest.find('/').map_or("", |i| &rest[i..]),
        None => url,
    };
    if path.contains('{') || !path.starts_with('/') {
        return String::new();
    }
    path.trim_end_matches('/').to_owned()
}

/// A prefix that the paths of a spec do not have in the code: the spec may
/// have none, or one that is filled in when it is served.
fn missing_prefix(spec: &OwnSpec, shapes: &BTreeSet<String>) -> Option<(String, usize)> {
    let paths = spec.spec["paths"].as_object()?;
    let mut votes: BTreeMap<&str, usize> = BTreeMap::new();
    for path in paths.keys() {
        let path = path_shape(path).to_ascii_lowercase();
        // `/` or `/{id}` ends too many of them.
        if path.split('/').all(|s| s.is_empty() || s.contains('{')) {
            continue;
        }
        for shape in shapes {
            let prefix = shape.strip_suffix(&path).unwrap_or("");
            if !prefix.is_empty() && prefix.starts_with('/') && !prefix.contains('{') {
                *votes.entry(prefix).or_default() += 1;
            }
        }
    }
    let (prefix, count) = votes.into_iter().max_by_key(|(_, n)| *n)?;
    (count > 1 && count * 2 > paths.len()).then(|| (prefix.to_owned(), count))
}

/// A router of a library that is not on this computer can put a prefix before
/// its routes. Where the spec of the repository has several of them with the same
/// prefix, and the code has nothing for those paths, they are the same routes.
fn add_lost_prefixes(code: &mut [Entry], spec: &[Entry]) {
    let shape = |e: &Entry| (e.method.clone(), path_shape(&e.path).to_ascii_lowercase());
    let known: BTreeSet<_> = spec.iter().map(shape).collect();
    let found: BTreeSet<_> = code.iter().map(shape).collect();
    let open: Vec<_> = spec.iter().filter(|e| !found.contains(&shape(e))).collect();
    let mut votes: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, entry) in code.iter().enumerate() {
        let (method, path) = shape(entry);
        let general = path.split('/').all(|s| s.is_empty() || s.contains('{'));
        if general || known.contains(&(method.clone(), path.clone())) {
            continue;
        }
        let mut prefixes = open.iter().filter_map(|other| {
            let (theirs, whole) = shape(other);
            let prefix = whole.strip_suffix(&path).filter(|_| theirs == method)?;
            let fits = prefix.starts_with('/') && !prefix.contains('{');
            fits.then(|| other.path.get(..prefix.len()).unwrap_or(prefix).to_owned())
        });
        if let (Some(prefix), None) = (prefixes.next(), prefixes.next()) {
            votes.entry(prefix).or_default().push(i);
        }
    }
    for (prefix, entries) in votes {
        if entries.len() > 2 {
            for i in entries {
                code[i].path.insert_str(0, &prefix);
            }
        }
    }
}

/// Whether a spec describes this code, and the prefix its paths need.
fn belongs(spec: &OwnSpec, code: &[Entry]) -> Option<String> {
    if code.is_empty() {
        return Some(String::new());
    }
    let shape = |path: &str| path_shape(path).to_ascii_lowercase();
    let shapes: BTreeSet<String> = code.iter().map(|e| shape(&e.path)).collect();
    let base = base_path(&spec.spec);
    let count = |prefix: &str| {
        spec.spec["paths"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(p, _)| shapes.contains(&shape(&format!("{prefix}{p}"))))
            .count()
    };
    let (plain, prefixed) = (count(""), count(&base));
    if let Some((prefix, found)) = missing_prefix(spec, &shapes) {
        if found > plain.max(prefixed) * 2 {
            // As the code writes it.
            let mut paths = code.iter().map(|e| e.path.as_str());
            let written = paths.find(|p| p.to_ascii_lowercase().starts_with(&prefix));
            return written
                .and_then(|p| p.get(..prefix.len()))
                .map(str::to_owned);
        }
    }
    match (plain, prefixed) {
        (0, 0) => None,
        _ if prefixed > plain => Some(base),
        _ => Some(String::new()),
    }
}

fn spec_entries(spec: &OwnSpec, base: &str, doc: &mut Value) -> Vec<Entry> {
    let mut names = Names::default();
    let mut out = Vec::new();
    let paths = spec.spec["paths"].as_object().cloned().unwrap_or_default();
    for (path, item) in &paths {
        if path.starts_with("x-") {
            continue;
        }
        for (method, op) in operations_of(&spec.spec, item) {
            let op = localise(&spec.spec, &op, doc, &mut names);
            let has_request = op.contains_key("requestBody");
            let has_login = op.contains_key("security");
            out.push(Entry {
                path: format!("{base}{path}"),
                host: None,
                patterns: Vec::new(),
                file: Some(spec.file.clone()),
                line: spec.line_of(path, &method),
                method: method.to_uppercase(),
                framework: None,
                request: if has_request || !takes_body(&method) {
                    FieldOrigin::RepoSpec
                } else {
                    FieldOrigin::Unknown
                },
                response: if describes_answer(&spec.spec, &op) {
                    FieldOrigin::RepoSpec
                } else {
                    FieldOrigin::Unknown
                },
                auth: if has_login {
                    FieldOrigin::RepoSpec
                } else {
                    FieldOrigin::Unknown
                },
                op,
                any: false,
                wildcard: false,
                in_code: false,
                in_spec: true,
            });
        }
    }
    out
}

fn takes_body(method: &str) -> bool {
    matches!(
        method.to_ascii_lowercase().as_str(),
        "post" | "put" | "patch" | "delete"
    )
}

/// Operations of a path item, each with the item's shared parameters and the
/// document's own login rule.
fn operations_of(spec: &Value, item: &Value) -> Vec<(String, Map<String, Value>)> {
    let item = item
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|r| resolve(spec, r))
        .unwrap_or(item);
    let mut out = Vec::new();
    for method in METHODS {
        let Some(op) = item.get(*method).and_then(Value::as_object) else {
            continue;
        };
        let mut op = op.clone();
        let shared = item.get("parameters").and_then(Value::as_array);
        if let Some(shared) = shared {
            let mut params = op
                .get("parameters")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let key = |p: &Value| {
                let p = p
                    .get("$ref")
                    .and_then(Value::as_str)
                    .and_then(|r| resolve(spec, r))
                    .unwrap_or(p);
                (p["in"].clone(), p["name"].clone())
            };
            let own: Vec<_> = params.iter().map(key).collect();
            params.extend(shared.iter().filter(|p| !own.contains(&key(p))).cloned());
            op.insert("parameters".to_owned(), Value::Array(params));
        }
        if !op.contains_key("security") {
            if let Some(global) = spec.get("security") {
                op.insert("security".to_owned(), global.clone());
            }
        }
        out.push(((*method).to_owned(), op));
    }
    out
}

/// Bring an operation and everything it uses into the document.
fn localise(
    from: &Value,
    op: &Map<String, Value>,
    doc: &mut Value,
    names: &mut Names,
) -> Map<String, Value> {
    let op = import(from, &Value::Object(op.clone()), doc, names);
    let Value::Object(mut op) = op else {
        return Map::new();
    };
    if let Some(security) = op.get("security").cloned() {
        let security = bring_security(from, &security, doc);
        op.insert("security".to_owned(), security);
    }
    op
}

fn bring_security(from: &Value, security: &Value, doc: &mut Value) -> Value {
    let mut out = Vec::new();
    for entry in security.as_array().into_iter().flatten() {
        let mut new = Map::new();
        for (name, scopes) in entry.as_object().into_iter().flatten() {
            let scheme = &from["components"]["securitySchemes"][name.as_str()];
            if !scheme.is_object() {
                continue;
            }
            if !doc["components"]["securitySchemes"].is_object() {
                doc["components"]["securitySchemes"] = json!({});
            }
            let known = &mut doc["components"]["securitySchemes"];
            let base = component_name(name);
            let mut chosen = base.clone();
            let mut n = 2;
            while known.get(&chosen).is_some_and(|k| k != scheme) {
                chosen = format!("{base}_{n}");
                n += 1;
            }
            known[chosen.as_str()] = scheme.clone();
            new.insert(chosen, scopes.clone());
        }
        // An entry left empty would say that no login is needed.
        let lost = new.is_empty() && entry.as_object().is_some_and(|e| !e.is_empty());
        if !lost {
            out.push(Value::Object(new));
        }
    }
    Value::Array(out)
}

/// Whether a success answer says what it holds.
fn describes_answer(spec: &Value, op: &Map<String, Value>) -> bool {
    let responses = op.get("responses").and_then(Value::as_object);
    responses.into_iter().flatten().any(|(status, response)| {
        let response = response
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|r| resolve(spec, r))
            .unwrap_or(response);
        let empty =
            matches!(status.as_str(), "204" | "205" | "304" | "101") || status.starts_with('3');
        (empty || status.starts_with('2'))
            && (empty
                || response["content"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .any(|(_, media)| {
                        media["schema"].as_object().is_some_and(|s| !s.is_empty())
                            && !is_unknown_schema(&media["schema"])
                    }))
    })
}

/// The entry of the spec for the same operation, a closing slash aside. One
/// that already has its route is not the place for another route.
fn position(entries: &[Entry], code: &Entry) -> Option<usize> {
    let exact = exact_shape(&code.path);
    let loose = path_shape(&code.path);
    let of = |same: &dyn Fn(&Entry) -> bool| {
        entries.iter().position(|e| {
            let free = !e.in_code || e.same_match(code);
            e.in_spec && free && e.method == code.method && same(e)
        })
    };
    of(&|e| exact_shape(&e.path) == exact)
        .or_else(|| of(&|e| !e.in_code && path_shape(&e.path) == loose))
        // Many servers take `/Books` and `/books` for the same.
        .or_else(|| of(&|e| !e.in_code && path_shape(&e.path).eq_ignore_ascii_case(&loose)))
}

/// Complete an operation of the spec with what the code says.
fn join(spec: &mut Entry, code: Entry) {
    spec.in_code = true;
    spec.file = code.file;
    spec.line = code.line;
    spec.framework = code.framework;
    spec.wildcard = code.wildcard;
    spec.host = code.host;
    spec.patterns = code.patterns;
    let mut from_code = code.op;
    // The code's names for path parameters give way to the spec's.
    let mut params = spec
        .op
        .shift_remove("parameters")
        .and_then(|p| p.as_array().cloned())
        .unwrap_or_default();
    let have: BTreeSet<(String, String)> = params.iter().map(param_key).collect();
    for param in from_code
        .get("parameters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if param["in"] != "path" && !have.contains(&param_key(param)) {
            params.push(param.clone());
        }
    }
    if !params.is_empty() {
        spec.op.insert("parameters".to_owned(), json!(params));
    }
    if !spec.op.contains_key("requestBody") {
        spec.request = code.request;
        if let Some(body) = from_code.shift_remove("requestBody") {
            spec.op.insert("requestBody".to_owned(), body);
        }
    }
    if code.response == FieldOrigin::Code {
        let fill = spec.response == FieldOrigin::Unknown;
        if fill {
            spec.response = FieldOrigin::Code;
        }
        add_responses(&mut spec.op, from_code.shift_remove("responses"), fill);
    }
    if spec.auth == FieldOrigin::Unknown {
        spec.auth = code.auth;
        if let Some(security) = from_code.shift_remove("security") {
            spec.op.insert("security".to_owned(), security);
        }
    }
    for key in [
        "summary",
        "description",
        "tags",
        "deprecated",
        "x-otto-notes",
    ] {
        if let Some(value) = from_code.shift_remove(key) {
            spec.op.entry(key).or_insert(value);
        }
    }
}

fn param_key(param: &Value) -> (String, String) {
    (
        param["in"].as_str().unwrap_or("").to_owned(),
        param["name"].as_str().unwrap_or("").to_ascii_lowercase(),
    )
}

/// Add answers that are missing; with `fill` also bodies of answers that have none.
fn add_responses(op: &mut Map<String, Value>, from: Option<Value>, fill: bool) {
    let Some(Value::Object(from)) = from else {
        return;
    };
    let responses = op.entry("responses").or_insert_with(|| json!({}));
    let Some(responses) = responses.as_object_mut() else {
        return;
    };
    if fill && responses.len() == 1 && responses.contains_key("default") {
        let blank = responses["default"].get("content").is_none();
        if blank && !from.contains_key("default") {
            responses.shift_remove("default");
        }
    }
    for (status, response) in from {
        match responses.get_mut(&status) {
            None => {
                responses.insert(status, response);
            }
            Some(have) if fill && have.get("content").is_none() && have.get("$ref").is_none() => {
                if let Some(content) = response.get("content") {
                    have["content"] = content.clone();
                }
            }
            Some(_) => {}
        }
    }
}

// ------------------------------------------------------------- outside spec

/// Fill what neither the code nor the repository's spec says.
fn fill_from_docs(docs: &Value, entries: &mut [Entry], doc: &mut Value) {
    let base = base_path(docs);
    let mut known: BTreeMap<(String, String), Map<String, Value>> = BTreeMap::new();
    for (path, item) in docs["paths"].as_object().into_iter().flatten() {
        for (method, op) in operations_of(docs, item) {
            for path in [path.clone(), format!("{base}{path}")] {
                known
                    .entry((method.to_uppercase(), path_shape(&path)))
                    .or_insert_with(|| op.clone());
            }
        }
    }
    let mut routes: BTreeMap<(String, String), usize> = BTreeMap::new();
    for entry in entries.iter() {
        let key = (entry.method.clone(), exact_shape(&entry.path));
        *routes.entry(key).or_default() += 1;
    }
    let mut names = Names::default();
    for entry in entries {
        let Some(op) = known.get(&(entry.method.clone(), path_shape(&entry.path))) else {
            continue;
        };
        // Which of several routes with other hosts or patterns it describes is
        // not said.
        if routes[&(entry.method.clone(), exact_shape(&entry.path))] > 1 {
            continue;
        }
        let has_body = op.contains_key("requestBody");
        let has_login = op.contains_key("security");
        let has_answer = describes_answer(docs, op);
        let gaps = (entry.request == FieldOrigin::Unknown && has_body)
            || (entry.response == FieldOrigin::Unknown && has_answer)
            || (entry.auth == FieldOrigin::Unknown && has_login);
        for key in ["summary", "description"] {
            if let Some(text) = op.get(key).filter(|t| t.is_string()) {
                entry.op.entry(key).or_insert_with(|| text.clone());
            }
        }
        if !gaps {
            continue;
        }
        let mut op = localise(docs, op, doc, &mut names);
        if entry.request == FieldOrigin::Unknown {
            if let Some(body) = op.shift_remove("requestBody") {
                entry.op.insert("requestBody".to_owned(), body);
                entry.request = FieldOrigin::Docs;
            }
        }
        if entry.response == FieldOrigin::Unknown && has_answer {
            // What the code did not say is dropped in favour of the docs.
            if let Some(Value::Object(responses)) = entry.op.get_mut("responses") {
                responses.retain(|_, r| !says_nothing(r));
            }
            add_responses(&mut entry.op, op.shift_remove("responses"), true);
            entry.response = FieldOrigin::Docs;
        }
        if entry.auth == FieldOrigin::Unknown {
            if let Some(security) = op.shift_remove("security") {
                entry.op.insert("security".to_owned(), security);
                entry.auth = FieldOrigin::Docs;
            }
        }
    }
}

/// Name of the outside spec when it does not say where it is from.
const DOCS_FILE: &str = "api-openapi.yaml";

/// Operations only the outside spec has. They stay out of the document: it may
/// be older than the code, or the route may be registered in a way that was
/// not seen. The caller can name the file in `x-otto-file`.
fn only_in_docs(docs: &Value, entries: &[Entry]) -> Vec<NeedsLook> {
    let file = docs["x-otto-file"].as_str().unwrap_or(DOCS_FILE);
    let base = base_path(docs);
    let known: BTreeSet<(&str, String)> = entries
        .iter()
        .map(|e| (e.method.as_str(), path_shape(&e.path)))
        .collect();
    // A route for every method also answers those that are not written out.
    let any: BTreeSet<String> = entries
        .iter()
        .filter(|e| e.any)
        .map(|e| path_shape(&e.path))
        .collect();
    let mut out = Vec::new();
    for (path, item) in docs["paths"].as_object().into_iter().flatten() {
        let shapes = [path_shape(path), path_shape(&format!("{base}{path}"))];
        for (method, _) in operations_of(docs, item) {
            let method = method.to_uppercase();
            let found = shapes
                .iter()
                .any(|s| any.contains(s) || known.contains(&(method.as_str(), s.clone())));
            if !found {
                out.push(NeedsLook {
                    file: file.to_owned(),
                    line: 1,
                    text: format!("{method} {path}"),
                    reason: "Documented, but not found in the code".to_owned(),
                });
            }
        }
    }
    out
}

fn says_nothing(response: &Value) -> bool {
    let content = response.get("content").and_then(Value::as_object);
    match content {
        Some(content) => content.values().all(|m| is_unknown_schema(&m["schema"])),
        None => response.get("x-otto-unknown").is_some(),
    }
}

// ------------------------------------------------------------- the document

/// One template per path: `/a/{id}` and `/a/{name}` are the same to OpenAPI.
fn same_names(entries: &mut [Entry]) {
    let mut chosen: BTreeMap<(String, bool), String> = BTreeMap::new();
    let mut taken: BTreeSet<(String, String, bool)> = BTreeSet::new();
    for entry in entries {
        let key = (exact_shape(&entry.path), entry.wildcard);
        // The second of two with one method is kept beside the first, and
        // there its parameters keep their own names.
        if !taken.insert((entry.method.clone(), key.0.clone(), key.1)) {
            continue;
        }
        let path = chosen
            .entry(key)
            .or_insert_with(|| entry.path.clone())
            .clone();
        if path == entry.path {
            continue;
        }
        let (old, new) = (param_names(&entry.path), param_names(&path));
        if let Some(Value::Array(params)) = entry.op.get_mut("parameters") {
            for param in params.iter_mut().filter(|p| p["in"] == "path") {
                let at = old.iter().position(|n| param["name"] == n.as_str());
                if let Some(name) = at.and_then(|i| new.get(i)) {
                    param["name"] = json!(name);
                }
            }
        }
        entry.path = path;
    }
}

fn operation_ids(entries: &mut [Entry]) {
    let mut used: BTreeSet<String> = entries
        .iter()
        .filter_map(|e| e.op.get("operationId").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    let mut stated: BTreeSet<String> = BTreeSet::new();
    for entry in entries {
        let handler = entry
            .op
            .shift_remove("x-handler")
            .and_then(|h| h.as_str().map(str::to_owned));
        if let Some(id) = entry.op.get("operationId").and_then(Value::as_str) {
            // The same stated id on several routes cannot be kept twice.
            if stated.insert(id.to_owned()) {
                continue;
            }
        }
        let method = entry.method.to_lowercase();
        let last = handler
            .as_deref()
            .map(|h| h.rsplit(['.', ':', '#']).next().unwrap_or(h))
            .filter(|h| {
                h.chars().next().is_some_and(char::is_alphabetic)
                    && h.chars().all(|c| c.is_alphanumeric() || c == '_')
            })
            .map(str::to_owned);
        let long = component_name(&format!("{method}_{}", entry.path));
        let mut id = match last {
            Some(name) if !used.contains(&name) => name,
            _ => long.clone(),
        };
        let mut n = 2;
        while used.contains(&id) {
            id = format!("{long}_{n}");
            n += 1;
        }
        used.insert(id.clone());
        entry.op.insert("operationId".to_owned(), json!(id));
    }
}

fn place_all(entries: Vec<Entry>, doc: &mut Value) {
    let mut paths = Map::new();
    let mut shapes: BTreeMap<String, String> = BTreeMap::new();
    for entry in entries {
        let demands = entry.matches();
        let mut op = entry.op;
        if let Some(demands) = demands {
            op.insert(MATCH.to_owned(), demands);
        }
        op.insert(
            "x-otto-source".to_owned(),
            json!({
                "file": entry.file,
                "line": entry.line,
                "framework": entry.framework,
                "request": entry.request,
                "response": entry.response,
                "auth": entry.auth,
            }),
        );
        let method = entry.method.to_lowercase();
        let shape = exact_shape(&entry.path);
        let path = shapes
            .entry(shape)
            .or_insert_with(|| entry.path.clone())
            .clone();
        let item = paths.entry(path.clone()).or_insert_with(|| json!({}));
        let fits =
            METHODS.contains(&method.as_str()) && path == entry.path && item.get(&method).is_none();
        if fits {
            item[method.as_str()] = Value::Object(op);
            continue;
        }
        // An own method such as PURGE, or a second path OpenAPI cannot tell from
        // the first, is kept beside the operations.
        if !item[EXTRA].is_array() {
            item[EXTRA] = json!([]);
        }
        if let Some(list) = item[EXTRA].as_array_mut() {
            list.push(json!({
                "method": entry.method, "path": entry.path, "operation": op,
            }));
        }
    }
    doc["paths"] = Value::Object(paths);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::langs::lines::is_test_path;
    use crate::model::{object_schema, reference, Body, Place};
    use crate::{validate, ReadControl};

    fn op(method: &str, path: &str, line: u32) -> Op {
        Op {
            method: method.to_owned(),
            path: path.to_owned(),
            file: "main.go".to_owned(),
            line,
            framework: "gin".to_owned(),
            auth: Auth::None,
            replies: vec![Reply {
                status: Some(200),
                mime: None,
                schema: None,
                unknown: false,
            }],
            ..Op::default()
        }
    }

    fn assemble(files: &[(&str, &str)], ops: Vec<Op>, docs: Option<&str>) -> RepoApi {
        let dir = tempfile::tempdir().expect("temp folder");
        for (name, text) in files {
            assert!(!is_test_path(std::path::Path::new(name)));
            std::fs::write(dir.path().join(name), text).expect("write");
        }
        let repo = RepoFiles::open(dir.path(), &ReadControl::default());
        let found = Found {
            ops,
            ..Found::default()
        };
        let docs = docs.map(|d| crate::parse_spec(d).expect("docs"));
        let mut api = build(&repo, vec![found], docs.as_ref());
        crate::doc::tidy(&mut api.spec);
        assert_eq!(validate(&api.spec), Vec::<String>::new());
        api
    }

    fn keys(api: &RepoApi) -> Vec<String> {
        api.operations
            .iter()
            .map(|o| format!("{} {}", o.method, o.path))
            .collect()
    }

    fn report_keys(api: &RepoApi) -> Vec<&str> {
        api.operations.iter().map(|o| o.key.as_str()).collect()
    }

    /// Every operation of the document by the key a collection gives it.
    fn document_keys(api: &RepoApi) -> Vec<String> {
        let mut out = Vec::new();
        for (path, item) in api.spec["paths"].as_object().expect("paths") {
            for method in METHODS {
                if let Some(op) = item.get(*method) {
                    out.push(operation_key(method, path, op));
                }
            }
            for extra in item[EXTRA].as_array().into_iter().flatten() {
                let text = |k: &str| extra[k].as_str().expect("text").to_owned();
                out.push(operation_key(
                    &text("method"),
                    &text("path"),
                    &extra["operation"],
                ));
            }
        }
        out
    }

    #[test]
    fn other_patterns_make_other_operations() {
        let ops = || {
            vec![
                op("GET", "/seeds/{word:popular|new}", 1),
                op("GET", "/seeds/{id:[0-9]+}", 2),
                op("GET", "/seeds/{name}", 3),
                op("GET", "/seeds/{number:[0-9]+}", 4),
                op("PUT", "/seeds/{id}", 5),
            ]
        };
        let api = assemble(&[], ops(), None);
        let wanted = [
            "GET /seeds/{word} [word=popular|new]",
            "GET /seeds/{id} [id=[0-9]+]",
            "GET /seeds/{name}",
            "PUT /seeds/{word}",
        ];
        assert_eq!(report_keys(&api), wanted);
        let mut found = document_keys(&api);
        found.sort();
        let mut sorted = wanted.to_vec();
        sorted.sort_unstable();
        assert_eq!(found, sorted);
        let beside = &api.spec["paths"]["/seeds/{word}"][EXTRA];
        assert_eq!(beside[0]["path"], "/seeds/{id}");
        assert_eq!(beside[0]["operation"]["parameters"][0]["name"], "id");
        assert_eq!(
            beside[0]["operation"][MATCH]["patterns"],
            json!({"id": "[0-9]+"})
        );
        // Only the same pattern is the same route.
        assert_eq!(api.needs_look.len(), 1, "{:?}", api.needs_look);
        assert_eq!(api.needs_look[0].line, 4);

        // The name of an operation does not follow the order in the code.
        let mut turned = ops();
        turned.reverse();
        let api = assemble(&[], turned, None);
        let mut keys = report_keys(&api);
        keys.retain(|k| k.starts_with("GET") && !k.contains("[0-9]"));
        keys.sort_unstable();
        assert_eq!(keys, [wanted[2], wanted[0]]);
    }

    #[test]
    fn a_pattern_a_reader_states_counts_like_one_in_the_path() {
        let with = |pattern: &str, line| Op {
            patterns: [("id".to_owned(), pattern.to_owned())].into(),
            ..op("GET", "/jars/{id}", line)
        };
        let ops = vec![
            with("<int>", 1),
            op("GET", "/jars/{id:int}", 2),
            with("slug", 3),
        ];
        let api = assemble(&[], ops, None);
        assert_eq!(
            report_keys(&api),
            ["GET /jars/{id} [id=int]", "GET /jars/{id} [id=slug]"]
        );
    }

    #[test]
    fn the_same_path_on_another_host_is_another_operation() {
        let on = |host: &str, line| Op {
            host: Some(host.to_owned()),
            ..op("GET", "/offers", line)
        };
        let ops = vec![
            on("www.a.example", 1),
            on("www.b.example", 2),
            on("www.a.example", 3),
            Op {
                method: "ANY".to_owned(),
                ..on("www.b.example", 4)
            },
            op("GET", "/offers", 5),
        ];
        let api = assemble(&[], ops, None);
        let mut gets = report_keys(&api);
        gets.retain(|k| k.starts_with("GET"));
        assert_eq!(
            gets,
            [
                "GET /offers [www.a.example]",
                "GET /offers [www.b.example]",
                "GET /offers"
            ]
        );
        let item = &api.spec["paths"]["/offers"];
        assert_eq!(item["get"][MATCH]["host"], "www.a.example");
        assert_eq!(item[EXTRA][0]["operation"][MATCH]["host"], "www.b.example");
        assert!(item[EXTRA][1]["operation"][MATCH].is_null());
        assert_eq!(api.needs_look.len(), 1);
        assert_eq!(api.needs_look[0].line, 3);
    }

    #[test]
    fn an_own_spec_and_docs_do_not_mix_up_two_hosts() {
        let spec = r#"{"openapi":"3.0.3","info":{"title":"Offers","version":"1"},"paths":{
            "/offers":{"get":{"summary":"All offers","responses":{"200":{"description":"ok"}}}}}}"#;
        let on = |host: &str, line| Op {
            host: Some(host.to_owned()),
            request: Request::Unknown,
            ..op("GET", "/offers", line)
        };
        let ops = || vec![on("www.a.example", 1), on("www.b.example", 2)];
        let api = assemble(&[("openapi.json", spec)], ops(), None);
        assert_eq!(
            report_keys(&api),
            ["GET /offers [www.a.example]", "GET /offers [www.b.example]"]
        );
        assert_eq!(api.only_in_code, ["GET /offers [www.b.example]"]);
        let item = &api.spec["paths"]["/offers"];
        assert_eq!(item["get"]["summary"], "All offers");
        assert!(item[EXTRA][0]["operation"]["summary"].is_null());

        let api = assemble(&[], ops(), Some(spec));
        assert!(api.spec["paths"]["/offers"]["get"]["summary"].is_null());
    }

    #[test]
    fn optional_parts_and_other_names_become_valid_paths() {
        let api = assemble(
            &[],
            vec![
                op("GET", "/shelves/:id?", 1),
                op("DELETE", "/shelves/{shelf}", 2),
                op("GET", "/shelves/", 3),
            ],
            None,
        );
        assert_eq!(
            keys(&api),
            [
                "GET /shelves",
                "GET /shelves/{id}",
                "DELETE /shelves/{id}",
                "GET /shelves/"
            ]
        );
    }

    #[test]
    fn any_leaves_room_for_exact_methods_and_repeats_need_a_look() {
        let api = assemble(
            &[],
            vec![
                op("ANY", "/books", 1),
                op("GET", "/books", 2),
                op("GET", "/books", 9),
                op("PURGE", "/cache", 3),
                op("GET", "/files/:name", 4),
                op("GET", "/files/*", 5),
            ],
            None,
        );
        let keys = keys(&api);
        assert_eq!(keys.iter().filter(|k| *k == "GET /books").count(), 1);
        assert!(keys.contains(&"PATCH /books".to_owned()));
        assert!(keys.contains(&"PURGE /cache".to_owned()));
        assert!(keys.contains(&"GET /files/{wildcard}".to_owned()));
        assert_eq!(api.spec["paths"]["/cache"][EXTRA][0]["method"], "PURGE");
        assert_eq!(api.needs_look.len(), 1);
        assert_eq!(api.needs_look[0].line, 9);
    }

    #[test]
    fn the_own_spec_leads_and_differences_are_listed_both_ways() {
        let spec = "openapi: 3.0.0\ninfo: {title: Shelves, version: '1'}\npaths:\n  /books/{bookId}:\n    get:\n      responses:\n        200:\n          description: ok\n          content:\n            application/json:\n              schema: {type: object}\n  /old:\n    get:\n      responses: {204: {description: gone}}\n";
        let api = assemble(
            &[("openapi.yaml", spec)],
            vec![op("GET", "/books/:id", 5), op("POST", "/books", 6)],
            None,
        );
        assert_eq!(api.only_in_spec, ["GET /old"]);
        assert_eq!(api.only_in_code, ["POST /books"]);
        let first = &api.operations[0];
        assert_eq!(first.path, "/books/{bookId}");
        assert_eq!(
            (first.file.as_deref(), first.line),
            (Some("main.go"), Some(5))
        );
        assert_eq!(first.response, FieldOrigin::RepoSpec);
        let old = api
            .operations
            .iter()
            .find(|o| o.path == "/old")
            .expect("old");
        assert_eq!(
            (old.file.as_deref(), old.line),
            (Some("openapi.yaml"), Some(13))
        );
    }

    #[test]
    fn a_spec_may_write_paths_in_small_letters() {
        let spec = r#"{"openapi":"3.0.3","info":{"title":"a","version":"1"},"paths":{"/api/seeds":{"get":{"responses":{"200":{"description":"ok"}}}}}}"#;
        let api = assemble(
            &[("openapi.json", spec)],
            vec![op("GET", "/api/Seeds", 1)],
            None,
        );
        assert_eq!(keys(&api), ["GET /api/seeds"]);
        assert_eq!((api.only_in_spec.len(), api.only_in_code.len()), (0, 0));
    }

    #[test]
    fn a_spec_of_another_service_is_left_out_and_said_so() {
        let spec = "openapi: 3.0.0\ninfo: {title: Weather, version: '1'}\npaths:\n  /rain:\n    get:\n      responses: {200: {description: ok}}\n";
        let api = assemble(
            &[("weather.yaml", spec)],
            vec![op("GET", "/books", 5)],
            None,
        );
        assert_eq!(keys(&api), ["GET /books"]);
        assert_eq!(api.needs_look[0].file, "weather.yaml");
    }

    #[test]
    fn docs_only_fill_what_is_not_known() {
        let mut unknown = op("POST", "/books", 5);
        unknown.request = Request::Unknown;
        unknown.auth = Auth::Unknown;
        let mut known = op("PUT", "/books", 6);
        known.request = Request::Bodies {
            bodies: vec![Body {
                mime: "application/json".to_owned(),
                schema: object_schema(vec![("code".to_owned(), json!({"type": "string"}))], vec![]),
            }],
            required: true,
        };
        let body = r##"{"content": {"application/json": {"schema": {"$ref": "#/components/schemas/Book"}}}}"##;
        let docs = format!(
            r#"{{"openapi": "3.0.0", "info": {{"title": "t", "version": "1"}},
            "components": {{"schemas": {{"Book": {{"type": "object", "properties": {{"title": {{"type": "string"}}}}}}}}}},
            "paths": {{"/books": {{
              "post": {{"requestBody": {body}, "responses": {{"200": {{"description": "ok"}}}}}},
              "put": {{"requestBody": {body}, "responses": {{"200": {{"description": "ok"}}}}}},
              "get": {{"responses": {{"200": {{"description": "ok"}}}}}}
            }}}}}}"#
        );
        let api = assemble(&[], vec![unknown, known], Some(&docs));
        assert_eq!(keys(&api), ["POST /books", "PUT /books"]);
        assert_eq!(
            api.needs_look,
            [NeedsLook {
                file: "api-openapi.yaml".to_owned(),
                line: 1,
                text: "GET /books".to_owned(),
                reason: "Documented, but not found in the code".to_owned(),
            }]
        );
        assert_eq!(api.operations[0].request, FieldOrigin::Docs);
        assert_eq!(api.operations[0].auth, FieldOrigin::Unknown);
        assert_eq!(api.operations[1].request, FieldOrigin::Code);
        let put = &api.spec["paths"]["/books"]["put"]["requestBody"]["content"];
        assert!(put["application/json"]["schema"]["properties"]["code"].is_object());
    }

    #[test]
    fn login_and_shared_types_are_carried_over() {
        let mut one = op("GET", "/books/:id", 5);
        one.auth = Auth::Schemes {
            any_of: vec![
                vec![Scheme::Bearer],
                vec![Scheme::Header("X-Key".to_owned())],
            ],
            optional: false,
        };
        one.params = vec![crate::model::Param {
            place: Place::Path,
            name: "id".to_owned(),
            schema: json!({"type": "integer"}),
            required: true,
            description: None,
        }];
        let mut found = Found {
            ops: vec![one],
            ..Found::default()
        };
        let (name, _) = found.components.claim("a.Book", "Book", "a");
        found.components.fill(
            &name,
            object_schema(vec![("next".to_owned(), reference(&name))], vec![]),
        );
        found.ops[0].replies[0].schema = Some(reference(&name));
        let dir = tempfile::tempdir().expect("temp folder");
        let repo = RepoFiles::open(dir.path(), &ReadControl::default());
        let api = build(&repo, vec![found], None);
        assert_eq!(validate(&api.spec), Vec::<String>::new());
        let get = &api.spec["paths"]["/books/{id}"]["get"];
        assert_eq!(get["security"], json!([{"bearerAuth": []}, {"X-Key": []}]));
        assert_eq!(get["parameters"][0]["schema"]["type"], "integer");
        assert!(api.spec["components"]["schemas"]["Book"].is_object());
    }
}
