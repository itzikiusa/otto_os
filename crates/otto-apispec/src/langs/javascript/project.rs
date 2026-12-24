//! Files of a JavaScript or TypeScript repository and how they import each other.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use serde_json::Value;

use crate::ast::{self, Lang, Nd, SrcFile};
use crate::langs::script::value::{MapVal, Scope, Val};
use crate::langs::script::{clean_path, dir_of, Sources};

pub(super) const EXTENSIONS: &[&str] = &["js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx"];

/// Endings tried for an import without one, in order.
const ENDINGS: &[&str] = &[
    ".ts",
    ".tsx",
    ".mts",
    ".cts",
    ".js",
    ".jsx",
    ".mjs",
    ".cjs",
    ".d.ts",
    ".json",
    "/index.ts",
    "/index.tsx",
    "/index.mts",
    "/index.js",
    "/index.jsx",
    "/index.mjs",
    "/index.cjs",
    "/index.d.ts",
    "/index.json",
];

/// What an import leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Target {
    File(String),
    /// A package outside the repository, or part of one.
    Library(String),
}

pub(super) struct Module {
    pub id: usize,
    pub rel: String,
    pub root: Nd,
    pub scope: Rc<Scope>,
    /// Names given to exports, default included.
    pub exports: Rc<MapVal>,
    /// The value assigned to module.exports.
    pub whole: RefCell<Option<Val>>,
    /// Local name to import source and exported name; "*" for all of it.
    pub imports: HashMap<String, (String, String)>,
    /// Exported name to import source and name there.
    pub passed_on: HashMap<String, (String, String)>,
    /// Sources of which everything is exported again.
    pub stars: Vec<String>,
    /// Exported name to local name, for exports before the declaration.
    pub renamed: HashMap<String, String>,
    /// Interfaces, type aliases, classes and enums.
    pub types: HashMap<String, Nd>,
    pub started: Cell<bool>,
}

struct TsConfig {
    dir: String,
    base: Option<String>,
    paths: Vec<(String, Vec<String>)>,
    /// Decorators as TypeScript had them before the language got its own.
    legacy_decorators: bool,
}

pub(super) struct Project {
    pub sources: Sources,
    configs: Vec<TsConfig>,
    /// Folder and content of every package.json.
    pub packages: Vec<(String, Value)>,
    pub json: BTreeMap<String, Value>,
    /// What imports lead to, by the folder of the file and the text.
    resolved: RefCell<HashMap<(String, String), Target>>,
}

/// The name of a library behind an address: npm:hono@4, jsr:@hono/hono and
/// https://deno.land/x/hono@v4.1.0/mod.ts are all hono.
fn library_name(spec: &str) -> String {
    let spec = spec.strip_prefix("node:").unwrap_or(spec);
    let far = [
        "npm:",
        "jsr:",
        "https://deno.land/x/",
        "https://esm.sh/",
        "https://cdn.skypack.dev/",
    ]
    .iter()
    .find_map(|start| spec.strip_prefix(start));
    let Some(far) = far else {
        return spec.to_owned();
    };
    let mut parts: Vec<&str> = Vec::new();
    for (i, part) in far.trim_start_matches('/').split('/').enumerate() {
        // The version stands behind the name; a scope starts with the same sign.
        let named = i == 0 || i == 1 && parts[0].starts_with('@');
        let end = part
            .char_indices()
            .skip(1)
            .find(|(_, c)| *c == '@')
            .map(|(at, _)| at);
        parts.push(if named {
            &part[..end.unwrap_or(part.len())]
        } else {
            part
        });
    }
    if parts
        .last()
        .is_some_and(|p| matches!(*p, "mod.ts" | "mod.js" | "index.ts"))
    {
        parts.pop();
    }
    match parts.join("/").as_str() {
        "@hono/hono" => "hono".to_owned(),
        other => other
            .strip_prefix("@hono/hono/")
            .map_or_else(|| other.to_owned(), |rest| format!("hono/{rest}")),
    }
}

impl Project {
    pub fn new(sources: Sources) -> Self {
        let mut packages = Vec::new();
        let mut json = BTreeMap::new();
        let mut names = Vec::new();
        for (rel, text) in &sources.texts {
            if !rel.ends_with(".json") {
                continue;
            }
            let Some(value) = parse_loose_json(text) else {
                continue;
            };
            let name = rel.rsplit('/').next().unwrap_or(rel);
            if name == "package.json" {
                packages.push((dir_of(rel).to_owned(), value.clone()));
            }
            if name.starts_with("tsconfig") || name == "jsconfig.json" {
                names.push(rel.clone());
            }
            json.insert(rel.clone(), value);
        }
        let mut project = Self {
            sources,
            configs: Vec::new(),
            packages,
            json,
            resolved: RefCell::new(HashMap::new()),
        };
        // The plain name wins over variants such as tsconfig.build.json.
        names.sort_by_key(|n| {
            (
                usize::MAX - dir_of(n).len(),
                !(n.ends_with("tsconfig.json") || n.ends_with("jsconfig.json")),
                n.clone(),
            )
        });
        for name in names {
            if let Some(config) = project.read_config(&name, 0) {
                project.configs.push(config);
            }
        }
        project
    }

    fn read_config(&self, rel: &str, depth: u32) -> Option<TsConfig> {
        let value = self.json.get(rel)?;
        let dir = dir_of(rel).to_owned();
        let options = value.get("compilerOptions");
        let mut out = TsConfig {
            dir: dir.clone(),
            base: None,
            paths: Vec::new(),
            legacy_decorators: false,
        };
        if depth < 6 {
            let parents: Vec<String> = match value.get("extends") {
                Some(Value::String(one)) => vec![one.clone()],
                Some(Value::Array(many)) => many
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect(),
                _ => Vec::new(),
            };
            for parent in parents.iter().filter(|p| p.starts_with('.')) {
                let mut at = clean_path(&format!("{dir}/{parent}")).unwrap_or_default();
                if !at.ends_with(".json") {
                    at.push_str(".json");
                }
                if let Some(from) = self.read_config(&at, depth + 1) {
                    out.base = from.base;
                    out.paths = from.paths;
                    out.legacy_decorators = from.legacy_decorators;
                }
            }
        }
        if let Some(legacy) = options
            .and_then(|o| o.get("experimentalDecorators"))
            .and_then(Value::as_bool)
        {
            out.legacy_decorators = legacy;
        }
        if let Some(base) = options
            .and_then(|o| o.get("baseUrl"))
            .and_then(Value::as_str)
        {
            out.base = clean_path(&format!("{dir}/{base}"));
        }
        if let Some(paths) = options
            .and_then(|o| o.get("paths"))
            .and_then(Value::as_object)
        {
            let from = out.base.clone().unwrap_or_else(|| dir.clone());
            out.paths = paths
                .iter()
                .map(|(pattern, to)| {
                    let to = to
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .filter_map(|t| clean_path(&format!("{from}/{t}")))
                                .collect()
                        })
                        .unwrap_or_default();
                    (pattern.clone(), to)
                })
                .collect();
        }
        Some(out)
    }

    /// Whether the decorators of a file are the older kind.
    pub fn legacy_decorators(&self, rel: &str) -> bool {
        self.configs
            .iter()
            .find(|c| c.dir.is_empty() || rel.starts_with(&format!("{}/", c.dir)))
            .is_some_and(|c| c.legacy_decorators)
            // The settings may come from a package; this library needs them.
            || rel.ends_with("ts") && self.depends_on(rel, "reflect-metadata")
    }

    /// The nearest package.json above a file.
    pub fn package_of(&self, rel: &str) -> Option<&(String, Value)> {
        self.packages
            .iter()
            .filter(|(dir, _)| dir.is_empty() || rel.starts_with(&format!("{dir}/")))
            .max_by_key(|(dir, _)| dir.len())
    }

    /// Whether the package a file belongs to, or the root, depends on a library.
    pub fn depends_on(&self, rel: &str, library: &str) -> bool {
        self.version_of(rel, library).is_some()
    }

    /// The version range of a library as package.json gives it.
    pub fn version_of(&self, rel: &str, library: &str) -> Option<String> {
        let own = self.package_of(rel);
        let root = self.packages.iter().find(|(dir, _)| dir.is_empty());
        own.into_iter().chain(root).find_map(|(_, package)| {
            [
                "dependencies",
                "devDependencies",
                "peerDependencies",
                "optionalDependencies",
            ]
            .iter()
            .find_map(|group| package.get(group)?.get(library)?.as_str())
            .map(str::to_owned)
        })
    }

    pub fn resolve(&self, spec: &str, from: &str) -> Target {
        let key = (dir_of(from).to_owned(), spec.to_owned());
        if let Some(known) = self.resolved.borrow().get(&key) {
            return known.clone();
        }
        let target = self.resolve_new(spec, from);
        self.resolved.borrow_mut().insert(key, target.clone());
        target
    }

    fn resolve_new(&self, spec: &str, from: &str) -> Target {
        let spec = spec.split(['?', '!']).next().unwrap_or(spec);
        if spec.starts_with('.') {
            let joined = clean_path(&format!("{}/{spec}", dir_of(from)));
            if let Some(found) = joined.and_then(|p| self.file(&p)) {
                return Target::File(found);
            }
            return Target::Library(spec.to_owned());
        }
        if let Some(path) = spec.strip_prefix('/') {
            if let Some(found) = clean_path(path).and_then(|p| self.file(&p)) {
                return Target::File(found);
            }
        }
        if spec.starts_with('#') {
            if let Some((dir, package)) = self.package_of(from) {
                if let Some(found) = self.private_import(dir, package, spec) {
                    return Target::File(found);
                }
            }
        }
        for config in &self.configs {
            if !config.dir.is_empty() && !from.starts_with(&format!("{}/", config.dir)) {
                continue;
            }
            for (pattern, targets) in &config.paths {
                let Some(rest) = star_match(pattern, spec) else {
                    continue;
                };
                for target in targets {
                    if let Some(found) = self.file(&target.replacen('*', &rest, 1)) {
                        return Target::File(found);
                    }
                }
            }
            if let Some(base) = &config.base {
                if let Some(found) =
                    clean_path(&format!("{base}/{spec}")).and_then(|p| self.file(&p))
                {
                    return Target::File(found);
                }
            }
        }
        if let Some(found) = self.workspace(spec) {
            return Target::File(found);
        }
        // Aliases that frameworks and bundlers set up without a tsconfig.
        for (alias, places) in [
            ("$lib/", &["src/lib/"][..]),
            ("~~/", &[""][..]),
            ("@@/", &[""][..]),
            ("@/", &["src/", "app/", ""][..]),
            ("~/", &["src/", "app/", ""][..]),
            ("src/", &["src/"][..]),
        ] {
            let Some(rest) = spec.strip_prefix(alias) else {
                continue;
            };
            let mut dir = dir_of(from);
            loop {
                for place in places {
                    if let Some(found) =
                        clean_path(&format!("{dir}/{place}{rest}")).and_then(|p| self.file(&p))
                    {
                        return Target::File(found);
                    }
                }
                if dir.is_empty() {
                    break;
                }
                dir = dir_of(dir);
            }
        }
        Target::Library(library_name(spec))
    }

    /// The file a path without a sure ending stands for.
    pub fn file(&self, path: &str) -> Option<String> {
        let has = |p: &str| self.sources.contains(p);
        if has(path) {
            return Some(path.to_owned());
        }
        for (built, source) in [
            (".js", &[".ts", ".tsx"][..]),
            (".jsx", &[".tsx"][..]),
            (".mjs", &[".mts"][..]),
            (".cjs", &[".cts"][..]),
        ] {
            if let Some(stem) = path.strip_suffix(built) {
                for ending in source {
                    let candidate = format!("{stem}{ending}");
                    if has(&candidate) {
                        return Some(candidate);
                    }
                }
            }
        }
        for ending in ENDINGS {
            let candidate = if path.is_empty() {
                ending.trim_start_matches('/').to_owned()
            } else {
                format!("{path}{ending}")
            };
            if has(&candidate) {
                return Some(candidate);
            }
        }
        None
    }

    /// An import of the package's own "imports" table.
    fn private_import(&self, dir: &str, package: &Value, spec: &str) -> Option<String> {
        let table = package.get("imports")?.as_object()?;
        for (pattern, target) in table {
            let Some(rest) = star_match(pattern, spec) else {
                continue;
            };
            let target = first_text(target)?;
            let path = clean_path(&format!("{dir}/{}", target.replacen('*', &rest, 1)))?;
            if let Some(found) = self.built_file(&path) {
                return Some(found);
            }
        }
        None
    }

    /// A package of the same repository.
    fn workspace(&self, spec: &str) -> Option<String> {
        for (dir, package) in &self.packages {
            let Some(name) = package.get("name").and_then(Value::as_str) else {
                continue;
            };
            let rest = if spec == name {
                ""
            } else if let Some(rest) = spec.strip_prefix(&format!("{name}/")) {
                rest
            } else {
                continue;
            };
            let at = |path: &str| clean_path(&format!("{dir}/{path}"));
            if let Some(exports) = package.get("exports") {
                let key = if rest.is_empty() {
                    ".".to_owned()
                } else {
                    format!("./{rest}")
                };
                let found = match exports {
                    Value::Object(table) if table.keys().any(|k| k.starts_with('.')) => {
                        table.iter().find_map(|(pattern, target)| {
                            let star = star_match(pattern, &key)?;
                            Some(first_text(target)?.replacen('*', &star, 1))
                        })
                    }
                    other if rest.is_empty() => first_text(other),
                    _ => None,
                };
                if let Some(file) = found.and_then(|t| at(&t)).and_then(|p| self.built_file(&p)) {
                    return Some(file);
                }
            }
            if rest.is_empty() {
                for key in ["source", "types", "module", "main"] {
                    if let Some(file) = package
                        .get(key)
                        .and_then(Value::as_str)
                        .and_then(at)
                        .and_then(|p| self.built_file(&p))
                    {
                        return Some(file);
                    }
                }
                for guess in ["src/index", "index", "src/main", "lib/index"] {
                    if let Some(file) = at(guess).and_then(|p| self.file(&p)) {
                        return Some(file);
                    }
                }
            } else {
                for guess in [rest.to_owned(), format!("src/{rest}")] {
                    if let Some(file) = at(&guess).and_then(|p| self.file(&p)) {
                        return Some(file);
                    }
                }
            }
        }
        None
    }

    /// A file by the place it is built to: build output is not in a repository,
    /// its source usually is.
    fn built_file(&self, path: &str) -> Option<String> {
        if let Some(found) = self.file(path) {
            if !found.ends_with(".d.ts") {
                return Some(found);
            }
        }
        let stem = path
            .strip_suffix(".d.ts")
            .or_else(|| path.rsplit_once('.').map(|(s, _)| s))
            .unwrap_or(path);
        for built in ["dist/src/", "dist/", "build/", "lib/", "out/"] {
            let Some(at) = stem.find(built) else { continue };
            if at != 0 && !stem[..at].ends_with('/') {
                continue;
            }
            for source in ["src/", ""] {
                let guess = format!("{}{source}{}", &stem[..at], &stem[at + built.len()..]);
                if let Some(found) = self.file(&guess) {
                    return Some(found);
                }
            }
        }
        self.file(stem)
    }

    /// Parse a file and note what it declares, imports and exports.
    pub fn parse(&self, rel: &str, id: usize) -> Option<Module> {
        let text = self
            .sources
            .text(rel)
            .filter(|t| !super::built(t))?
            .to_owned();
        let lang = if rel.ends_with(".tsx") {
            Lang::Tsx
        } else if rel.ends_with("ts") {
            Lang::Ts
        } else {
            Lang::Js
        };
        let mut file = ast::parse(lang, text.clone(), rel, "", false)?;
        // Flow types and decorators in plain JavaScript need the wider grammar.
        if lang == Lang::Js && has_errors(&file) {
            if let Some(other) = ast::parse(Lang::Tsx, text, rel, "", false) {
                if !has_errors(&other) {
                    file = other;
                }
            }
        }
        let root = ast::root(&file);
        let mut module = Module {
            id,
            rel: rel.to_owned(),
            root: root.clone(),
            scope: Scope::new(None, id),
            exports: Rc::new(MapVal::default()),
            whole: RefCell::new(None),
            imports: HashMap::new(),
            passed_on: HashMap::new(),
            stars: Vec::new(),
            renamed: HashMap::new(),
            types: HashMap::new(),
            started: Cell::new(false),
        };
        for item in root.kids() {
            index(&item, &mut module);
        }
        Some(module)
    }
}

fn has_errors(file: &Rc<SrcFile>) -> bool {
    !ast::root(file).all("ERROR").is_empty()
}

fn index(item: &Nd, module: &mut Module) {
    match item.kind() {
        "import_statement" => index_import(item, module),
        "export_statement" => {
            let source = item.field("source").and_then(|s| ast::string_value(&s));
            for kid in item.kids() {
                match kid.kind() {
                    "export_clause" => {
                        for spec in kid.kids() {
                            let name = plain_name(&spec.field_text("name"));
                            let alias = plain_name(&spec.field_text("alias"));
                            let public = if alias.is_empty() {
                                name.clone()
                            } else {
                                alias
                            };
                            match &source {
                                Some(source) => {
                                    module.passed_on.insert(public, (source.clone(), name));
                                }
                                None => {
                                    module.renamed.insert(public, name);
                                }
                            }
                        }
                    }
                    "namespace_export" => {
                        if let (Some(source), Some(name)) = (&source, kid.kids().first()) {
                            module
                                .passed_on
                                .insert(plain_name(name.text()), (source.clone(), "*".to_owned()));
                        }
                    }
                    _ => index(&kid, module),
                }
            }
            if let Some(source) = source {
                let named =
                    item.kid("export_clause").is_some() || item.kid("namespace_export").is_some();
                if !named && item.has_token("*") {
                    module.stars.push(source);
                }
            }
        }
        "ambient_declaration" => {
            for kid in item.kids() {
                index(&kid, module);
            }
        }
        "interface_declaration"
        | "type_alias_declaration"
        | "class_declaration"
        | "abstract_class_declaration"
        | "enum_declaration" => {
            module.types.insert(item.field_text("name"), item.clone());
        }
        _ => {}
    }
}

fn index_import(item: &Nd, module: &mut Module) {
    if let Some(require) = item.kid("import_require_clause") {
        let source = require.field("source").and_then(|s| ast::string_value(&s));
        let name = require.kid("identifier");
        if let (Some(source), Some(name)) = (source, name) {
            module
                .imports
                .insert(name.text().to_owned(), (source, "=".to_owned()));
        }
        return;
    }
    let Some(source) = item.field("source").and_then(|s| ast::string_value(&s)) else {
        return;
    };
    let Some(clause) = item.kid("import_clause") else {
        return;
    };
    for kid in clause.kids() {
        match kid.kind() {
            "identifier" => {
                module.imports.insert(
                    kid.text().to_owned(),
                    (source.clone(), "default".to_owned()),
                );
            }
            "namespace_import" => {
                if let Some(name) = kid.kid("identifier") {
                    module
                        .imports
                        .insert(name.text().to_owned(), (source.clone(), "*".to_owned()));
                }
            }
            "named_imports" => {
                for spec in kid.kids() {
                    let name = plain_name(&spec.field_text("name"));
                    let alias = spec.field_text("alias");
                    let local = if alias.is_empty() {
                        name.clone()
                    } else {
                        alias
                    };
                    module.imports.insert(local, (source.clone(), name));
                }
            }
            _ => {}
        }
    }
}

/// An export name may be written as a string.
fn plain_name(text: &str) -> String {
    text.trim_matches(['"', '\'']).to_owned()
}

/// The part a * stands for when text has the form of pattern.
fn star_match(pattern: &str, text: &str) -> Option<String> {
    match pattern.split_once('*') {
        None => (pattern == text).then(String::new),
        Some((before, after)) => {
            let rest = text.strip_prefix(before)?;
            rest.strip_suffix(after).map(str::to_owned)
        }
    }
}

/// The first path in a table of conditions.
fn first_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => items.iter().find_map(first_text),
        Value::Object(table) => ["source", "types", "import", "default", "require", "node"]
            .iter()
            .find_map(|k| table.get(*k).and_then(first_text))
            .or_else(|| table.values().find_map(first_text)),
        _ => None,
    }
}

/// JSON with comments and commas at the end, as tsconfig files have it.
pub(super) fn parse_loose_json(text: &str) -> Option<Value> {
    let text = text.trim_start_matches('\u{feff}');
    if let Ok(value) = serde_json::from_str(text) {
        return Some(value);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        if quoted {
            out.push(c);
            if c == '\\' {
                out.extend(chars.next());
            } else if c == '"' {
                quoted = false;
            }
            continue;
        }
        match c {
            '"' => {
                quoted = true;
                out.push(c);
            }
            '/' if chars.peek() == Some(&'/') => {
                for next in chars.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for next in chars.by_ref() {
                    if last == '*' && next == '/' {
                        break;
                    }
                    last = next;
                }
            }
            '}' | ']' => {
                let kept = out.trim_end().len();
                if out[..kept].ends_with(',') {
                    out.truncate(kept - 1);
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    serde_json::from_str(&out).ok()
}
