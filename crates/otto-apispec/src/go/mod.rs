//! Go reader.
//!
//! `GoRepo` loads packages on demand, from the repository and from the module
//! cache for the dependencies its `go.mod` pins, so that a type or a wrapper
//! defined in another package can be followed. Nothing is ever downloaded.

mod beego;
mod calls;
mod contexts;
mod ctx;
mod entries;
mod eval;
mod exec;
mod gozero;
mod gozero_api;
mod handler;
mod helpers;
mod huma;
mod idl;
mod iris_mvc;
mod proto;
mod restful;
mod routes;
mod schema;
#[cfg(test)]
mod shapes;
mod static_types;
mod stdlib;
mod swag;
#[cfg(test)]
mod tests;
mod types;
mod value;

pub use routes::{find_go_routes, may_hold_routes, GoFinding, GoRoutes, GoSource};

pub(crate) use handler::GoReader;
pub(crate) use stdlib::status_text;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use ignore::WalkBuilder;

use crate::ast::{self, Lang, Nd, SrcFile};

/// Largest dependency package that is read.
const MAX_PACKAGE_BYTES: u64 = 6 * 1024 * 1024;

/// A function or method declaration.
pub(crate) struct FnDecl {
    pub nd: Nd,
    pub name: String,
    /// Receiver variable and type name.
    pub recv: Option<(String, String)>,
}

/// One name of a `const` or `var` declaration.
#[derive(Clone)]
pub(crate) struct ValueDecl {
    pub name: String,
    pub ty: Option<Nd>,
    pub value: Option<Nd>,
    /// Position among the names when one call yields several values.
    pub index: usize,
    pub names: usize,
    pub iota: i64,
    pub is_const: bool,
    /// The `const_spec` or `var_spec`, for its comment.
    pub spec: Nd,
}

pub(crate) struct Pkg {
    pub name: String,
    pub files: Vec<Rc<SrcFile>>,
    pub types: HashMap<String, Nd>,
    pub funcs: HashMap<String, Rc<FnDecl>>,
    /// Methods by receiver type name.
    pub methods: HashMap<String, HashMap<String, Rc<FnDecl>>>,
    pub values: HashMap<String, ValueDecl>,
    /// Constant names in declaration order.
    pub const_order: Vec<String>,
}

struct GoMod {
    path: String,
    dir: String,
    requires: Vec<(String, String)>,
    replaces: Vec<(String, String, String)>,
}

type KnownFields = Rc<Vec<(types::Field, bool)>>;

pub(crate) struct GoRepo {
    root: PathBuf,
    mods: Vec<GoMod>,
    dirs: BTreeMap<String, Vec<GoSource>>,
    cache: Option<PathBuf>,
    pkgs: RefCell<HashMap<String, Option<Rc<Pkg>>>>,
    methods_by_name: RefCell<Option<HashMap<String, Vec<Rc<FnDecl>>>>>,
    /// Fields by struct body, and what a named type is by package and name.
    fields: RefCell<HashMap<(usize, u32), KnownFields>>,
    shapes: RefCell<HashMap<String, HashMap<String, types::Ty>>>,
    /// The names a function declares, by function.
    locals: RefCell<HashMap<(usize, u32), static_types::Locals>>,
    /// Only routes are wanted: stay inside the repository and do not load every
    /// package to find which type implements an interface.
    pub light: bool,
    /// Set when a dependency's pinned version is absent and an earlier patch of
    /// the same minor version was read instead: module -> (pinned, read).
    pub substituted: RefCell<BTreeMap<String, (String, String)>>,
    /// A dependency the repository names could not be found on this computer.
    pub missing: RefCell<BTreeMap<String, String>>,
    /// Whether a library names a framework, by package.
    with_framework: RefCell<HashMap<String, bool>>,
}

impl GoRepo {
    pub fn new(root: &Path, sources: Vec<GoSource>, light: bool) -> Self {
        let mut dirs: BTreeMap<String, Vec<GoSource>> = BTreeMap::new();
        for source in sources {
            let dir = match source.rel.rsplit_once('/') {
                Some((dir, _)) => dir.to_owned(),
                None => String::new(),
            };
            dirs.entry(dir).or_default().push(source);
        }
        for files in dirs.values_mut() {
            files.sort_by(|a, b| a.rel.cmp(&b.rel));
        }
        let mut mods = Vec::new();
        let mut candidates: Vec<String> = vec![String::new()];
        for dir in dirs.keys() {
            let mut at = dir.as_str();
            loop {
                if !candidates.iter().any(|c| c == at) {
                    candidates.push(at.to_owned());
                }
                match at.rsplit_once('/') {
                    Some((up, _)) => at = up,
                    None => break,
                }
            }
        }
        for dir in candidates {
            if let Ok(text) = std::fs::read_to_string(root.join(&dir).join("go.mod")) {
                mods.extend(parse_go_mod(&text, &dir));
            }
        }
        // The innermost module owns a directory.
        mods.sort_by_key(|m| std::cmp::Reverse(m.dir.len()));
        Self {
            root: root.to_path_buf(),
            mods,
            dirs,
            cache: module_cache(),
            pkgs: RefCell::new(HashMap::new()),
            methods_by_name: RefCell::new(None),
            fields: RefCell::default(),
            locals: RefCell::default(),
            shapes: RefCell::default(),
            light,
            substituted: RefCell::new(BTreeMap::new()),
            missing: RefCell::new(BTreeMap::new()),
            with_framework: RefCell::default(),
        }
    }

    /// Whether a package of a library names a framework, by a look at its text.
    /// Most do not, and are then never parsed.
    fn library_names_framework(&self, import: &str) -> bool {
        if let Some(known) = self.with_framework.borrow().get(import) {
            return *known;
        }
        let before = (
            self.missing.borrow().clone(),
            self.substituted.borrow().clone(),
        );
        let dir = self.dependency_dir(import);
        // Only looking is no need for it.
        self.missing.replace(before.0);
        self.substituted.replace(before.1);
        let walk = |dir: PathBuf| {
            let mut walk = WalkBuilder::new(dir);
            let walk = walk.max_depth(Some(1)).standard_filters(false);
            walk.follow_links(false).build().flatten()
        };
        let names = dir.into_iter().flat_map(walk).any(|entry| {
            let path = entry.path();
            let code = path.extension().is_some_and(|e| e == "go");
            let small = entry
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() < MAX_PACKAGE_BYTES);
            let text = (code && small).then(|| std::fs::read_to_string(path).ok());
            text.flatten().is_some_and(|text| {
                let head = text.split("\nfunc ").next().unwrap_or(&text);
                let mut imports = head.lines().filter_map(|l| l.split('"').nth(1));
                imports.any(stdlib::is_framework) || text.contains("http.ServeMux")
            })
        });
        let mut known = self.with_framework.borrow_mut();
        known.insert(import.to_owned(), names);
        names
    }

    /// File and line where a `go.mod` names a module, with its version.
    pub fn required_at(&self, module: &str) -> Option<(String, u32, String)> {
        self.mods.iter().find_map(|m| {
            let rel = match m.dir.as_str() {
                "" => "go.mod".to_owned(),
                dir => format!("{dir}/go.mod"),
            };
            let text = std::fs::read_to_string(self.root.join(&rel)).ok()?;
            let named = |l: &str| l.split_whitespace().any(|word| word == module);
            let at = text.lines().position(named)?;
            let version = m.requires.iter().find(|(name, _)| name == module);
            let version = version.map(|(_, v)| v.clone()).unwrap_or_default();
            Some((rel, at as u32 + 1, version))
        })
    }

    /// A framework this repository uses: the module of it that a `go.mod` names.
    pub fn framework_module(&self) -> Option<&str> {
        let named = self.mods.iter().flat_map(|m| m.requires.iter());
        let mut names = named.map(|(name, _)| name.as_str());
        names.find(|name| stdlib::is_framework_module(name))
    }

    /// File and line where the repository starts a server of the standard library.
    pub fn plain_server(&self) -> Option<(String, u32)> {
        let starts = |l: &str| l.contains("http.ListenAndServe") || l.contains("http.Server{");
        self.dirs.values().flatten().find_map(|source| {
            let text = self.source_text(source)?;
            let at = text.lines().position(starts)?;
            Some((source.rel.clone(), at as u32 + 1))
        })
    }

    /// Look for every library that the repository imports, so that `missing`
    /// has those that are not on this computer.
    pub fn look_for_libraries(&self) {
        let mut paths: std::collections::BTreeSet<String> = Default::default();
        for source in self.dirs.values().flatten() {
            let text = self.source_text(source).unwrap_or_default();
            let head = text.split("\nfunc ").next().unwrap_or(&text);
            let quoted = head.lines().filter_map(|l| l.split('"').nth(1));
            paths.extend(quoted.filter(|p| p.contains('.')).map(str::to_owned));
        }
        for path in paths.iter().filter(|p| !self.is_own(p)) {
            self.dependency_dir(path);
        }
    }
    pub fn is_empty(&self) -> bool {
        self.dirs.is_empty()
    }

    /// Directories of the repository that hold Go files.
    pub fn own_dirs(&self) -> Vec<String> {
        self.dirs.keys().cloned().collect()
    }

    /// Text of one of the repository's files.
    fn source_text(&self, source: &GoSource) -> Option<String> {
        match &source.text {
            Some(text) => Some(text.clone()),
            None => std::fs::read_to_string(self.root.join(&source.rel)).ok(),
        }
    }

    /// Whether any file of a directory satisfies `test`.
    pub fn dir_has(&self, dir: &str, test: impl Fn(&str) -> bool) -> bool {
        self.dirs.get(dir).is_some_and(|files| {
            files.iter().any(|f| match &f.text {
                Some(text) => test(text),
                None => self.source_text(f).is_some_and(|t| test(&t)),
            })
        })
    }

    /// Package key of a directory: its import path, or `./dir` outside a module.
    pub fn dir_key(&self, dir: &str) -> String {
        for m in &self.mods {
            if m.dir.is_empty() {
                return if dir.is_empty() {
                    m.path.clone()
                } else {
                    format!("{}/{dir}", m.path)
                };
            }
            if dir == m.dir {
                return m.path.clone();
            }
            if let Some(rest) = dir.strip_prefix(&format!("{}/", m.dir)) {
                return format!("{}/{rest}", m.path);
            }
        }
        format!("./{dir}")
    }

    /// The repository directory an import path names, if it is one of ours.
    fn own_dir(&self, import: &str) -> Option<String> {
        if let Some(dir) = import.strip_prefix("./") {
            return Some(dir.to_owned());
        }
        for m in &self.mods {
            let rest = if import == m.path {
                ""
            } else if let Some(rest) = import.strip_prefix(&format!("{}/", m.path)) {
                rest
            } else {
                continue;
            };
            let dir = match (m.dir.is_empty(), rest.is_empty()) {
                (_, true) => m.dir.clone(),
                (true, false) => rest.to_owned(),
                (false, false) => format!("{}/{rest}", m.dir),
            };
            if self.dirs.contains_key(&dir) {
                return Some(dir);
            }
        }
        None
    }

    pub fn is_own(&self, import: &str) -> bool {
        self.own_dir(import).is_some()
    }

    /// Load a package by its import path.
    pub fn pkg(&self, import: &str) -> Option<Rc<Pkg>> {
        if let Some(known) = self.pkgs.borrow().get(import) {
            return known.clone();
        }
        // Reserve the entry first: a package never needs itself to load.
        self.pkgs.borrow_mut().insert(import.to_owned(), None);
        let loaded = self.load(import).map(Rc::new);
        self.pkgs
            .borrow_mut()
            .insert(import.to_owned(), loaded.clone());
        loaded
    }

    fn load(&self, import: &str) -> Option<Pkg> {
        if let Some(dir) = self.own_dir(import) {
            let mut files = Vec::new();
            for source in self.dirs.get(&dir)? {
                if let Some(text) = self.source_text(source) {
                    files.extend(ast::parse(Lang::Go, text, &source.rel, import, false));
                }
            }
            return Some(index_package(import, files));
        }
        // The standard library has no dot in its first path element.
        if !import.split('/').next().unwrap_or("").contains('.') {
            return None;
        }
        let dir = self.dependency_dir(import)?;
        // A folder that a replacement names lies wherever the author keeps it,
        // so only the shape of its code is used.
        let quiet = !dir.starts_with(&self.root) && self.replacement(import).is_some();
        let mut files: Vec<Rc<SrcFile>> = Vec::new();
        let mut total = 0u64;
        // The dependency is read in place, so its own ignore files do not apply.
        let walk = WalkBuilder::new(&dir)
            .max_depth(Some(1))
            .standard_filters(false)
            .follow_links(false)
            .build();
        for entry in walk.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".go")
                || name.ends_with("_test.go")
                || !entry.file_type().is_some_and(|t| t.is_file())
            {
                continue;
            }
            total += entry.metadata().map(|m| m.len()).unwrap_or(0);
            if total > MAX_PACKAGE_BYTES {
                return None;
            }
            if let Ok(text) = std::fs::read_to_string(entry.path()) {
                let rel = format!("{import}/{name}");
                let file = ast::parse(Lang::Go, text, &rel, import, true);
                if let Some(file) = &file {
                    file.quiet.set(quiet);
                }
                files.extend(file);
            }
        }
        if files.is_empty() {
            return None;
        }
        files.sort_by(|a, b| a.rel.cmp(&b.rel));
        Some(index_package(import, files))
    }

    /// Where a dependency's package lives: `vendor/` or the module cache.
    fn dependency_dir(&self, import: &str) -> Option<PathBuf> {
        if self.light || !is_plain_path(import) {
            return None;
        }
        if let Some(dir) = plain_folder(&self.root.join("vendor"), import) {
            return Some(dir);
        }
        if let Some((m, from, to)) = self.replacement(import) {
            let rest = import[from.len()..].trim_start_matches('/');
            let dir = self.replaced_dir(&self.root.join(&m.dir).join(to), rest);
            if dir.is_none() {
                // Another version from the module cache would not be the code
                // that runs.
                self.missing
                    .borrow_mut()
                    .insert(from.to_owned(), format!("(replaced by {to})"));
            }
            return dir;
        }
        let cache = self.cache.as_ref()?;
        let mut best: Option<(&str, &str)> = None;
        for m in &self.mods {
            for (module, version) in &m.requires {
                let covers = import == module
                    || import
                        .strip_prefix(module.as_str())
                        .is_some_and(|r| r.starts_with('/'));
                if covers && best.is_none_or(|(b, _)| module.len() > b.len()) {
                    best = Some((module.as_str(), version.as_str()));
                }
            }
        }
        let (module, version) = best?;
        let mut target = module.to_owned();
        let mut wanted = version.to_owned();
        for m in &self.mods {
            for (from, to, to_version) in &m.replaces {
                if from == module && !to_version.is_empty() {
                    target.clone_from(to);
                    wanted.clone_from(to_version);
                }
            }
        }
        if !is_plain_path(&target) || !is_plain_path(&wanted) {
            return None;
        }
        let rest = import[module.len()..].trim_start_matches('/');
        let found = cached_module(cache, &target, &wanted);
        let Some((dir, read)) = found else {
            self.missing.borrow_mut().insert(target, wanted);
            return None;
        };
        if read != wanted {
            self.substituted.borrow_mut().insert(target, (wanted, read));
        }
        let dir = if rest.is_empty() { dir } else { dir.join(rest) };
        // Stay inside the cache whatever go.mod or a link says.
        let real = dir.canonicalize().ok()?;
        let base = cache.canonicalize().ok()?;
        (real.is_dir() && real.starts_with(base)).then_some(real)
    }

    /// The `replace x => ../y` that covers an import path: the module file, x and
    /// ../y. A replacement with a version is one from the module cache.
    fn replacement(&self, import: &str) -> Option<(&GoMod, &str, &str)> {
        let all = self.mods.iter().flat_map(|m| {
            m.replaces.iter().filter_map(move |(from, to, version)| {
                let rest = import.strip_prefix(from.as_str())?;
                let covers = rest.is_empty() || rest.starts_with('/');
                (version.is_empty() && covers).then_some((m, from.as_str(), to.as_str()))
            })
        });
        // The longest name wins, as it does for the Go command.
        all.max_by_key(|(_, from, _)| from.len())
    }

    /// A package of a module that a replacement takes from a folder. The folder
    /// is in the repository or in the one around it; nothing further away is
    /// opened, and no link leads out of the module.
    fn replaced_dir(&self, module: &Path, rest: &str) -> Option<PathBuf> {
        let around = self.root.canonicalize().ok()?.parent()?.to_path_buf();
        let module = module.canonicalize().ok()?;
        if !module.starts_with(&around) || module == around || !module.join("go.mod").is_file() {
            return None;
        }
        if rest.is_empty() {
            return Some(module);
        }
        plain_folder(&module, rest)
    }

    /// The import path behind `qualifier` in a file, or the qualifier itself
    /// when the file does not import it.
    pub fn qualifier(&self, file: &Rc<SrcFile>, qualifier: &str) -> Option<String> {
        if let Some(known) = file.qualifiers.borrow().get(qualifier) {
            return known.clone();
        }
        let found = self.find_qualifier(file, qualifier);
        file.qualifiers
            .borrow_mut()
            .insert(qualifier.to_owned(), found.clone());
        found
    }

    /// The imports of a file. They stand at its top, so nothing is searched for
    /// them inside the functions, which can be long.
    pub(crate) fn imports(file: &Rc<SrcFile>) -> Vec<Nd> {
        let code = |k: &Nd| k.kind().ends_with("_declaration") && !k.is("import_declaration");
        let top = ast::root(file).kids().into_iter().filter(|k| !code(k));
        top.flat_map(|k| k.all("import_spec")).collect()
    }

    /// The import path in front of `kit.New`. Only a plain name can stand for a
    /// package, and the text of a long chain of calls is not looked at.
    pub(crate) fn package_of(&self, selector: &Nd) -> Option<String> {
        let operand = selector.field("operand").filter(|o| o.is("identifier"))?;
        self.qualifier(&selector.f, operand.text())
    }

    fn find_qualifier(&self, file: &Rc<SrcFile>, qualifier: &str) -> Option<String> {
        let mut plain = Vec::new();
        for spec in Self::imports(file) {
            let Some(path) = spec.field("path").and_then(|p| ast::string_value(&p)) else {
                continue;
            };
            match spec.field("name") {
                Some(alias) if alias.text() == qualifier => return Some(path),
                Some(_) => {}
                None => plain.push(path),
            }
        }
        // Our own packages say their name themselves.
        for path in &plain {
            if self.is_own(path) && self.pkg(path).is_some_and(|p| p.name == qualifier) {
                return Some(path.clone());
            }
        }
        if let Some(path) = plain
            .iter()
            .find(|p| !self.is_own(p) && default_name(p) == qualifier)
        {
            return Some(path.clone());
        }
        // `go-json`, `json-go` and `yaml.v3` style names.
        if let Some(path) = plain.iter().find(|p| {
            !self.is_own(p)
                && default_name(p)
                    .split(['-', '.'])
                    .any(|part| part == qualifier)
        }) {
            return Some(path.clone());
        }
        plain
            .iter()
            .find(|p| {
                !self.is_own(p)
                    && p.split('/').next().unwrap_or("").contains('.')
                    && self.pkg(p).is_some_and(|k| k.name == qualifier)
            })
            .cloned()
    }

    /// Methods of the repository's own types, by name, without test doubles.
    pub fn methods_named(&self, name: &str) -> Vec<Rc<FnDecl>> {
        if self.light {
            return Vec::new();
        }
        if self.methods_by_name.borrow().is_none() {
            let mut all: HashMap<String, Vec<Rc<FnDecl>>> = HashMap::new();
            for dir in self.own_dirs() {
                let Some(pkg) = self.pkg(&self.dir_key(&dir)) else {
                    continue;
                };
                let mut types: Vec<&String> = pkg.methods.keys().collect();
                types.sort();
                for ty in types {
                    let lower = ty.to_ascii_lowercase();
                    if ["mock", "fake", "stub"].iter().any(|m| lower.contains(m)) {
                        continue;
                    }
                    for (method, decl) in &pkg.methods[ty] {
                        all.entry(method.clone()).or_default().push(Rc::clone(decl));
                    }
                }
            }
            *self.methods_by_name.borrow_mut() = Some(all);
        }
        self.methods_by_name
            .borrow()
            .as_ref()
            .and_then(|all| all.get(name).cloned())
            .unwrap_or_default()
    }
}

/// A folder below `base` that is reached without following a link and is not
/// part of another module.
fn plain_folder(base: &Path, rest: &str) -> Option<PathBuf> {
    if !is_plain_path(rest) {
        return None;
    }
    let mut dir = base.to_path_buf();
    if dir.is_symlink() {
        return None;
    }
    for part in rest.split('/') {
        dir.push(part);
        if dir.is_symlink() || dir.join("go.mod").exists() {
            return None;
        }
    }
    dir.is_dir().then_some(dir)
}

/// Import path elements never climb out of a directory.
fn is_plain_path(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

fn module_cache() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("GOMODCACHE") {
        return Some(PathBuf::from(dir));
    }
    if let Some(paths) = std::env::var_os("GOPATH") {
        if let Some(first) = std::env::split_paths(&paths).next() {
            return Some(first.join("pkg").join("mod"));
        }
    }
    let home = std::env::var_os("HOME")?;
    Some(Path::new(&home).join("go").join("pkg").join("mod"))
}

/// The module cache spells capitals as `!x`.
fn escape_module(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_ascii_uppercase() {
            out.push('!');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// The directory of a module at a version. When exactly that version is absent,
/// the latest earlier patch of the same minor version is used: a patch release
/// keeps the package's surface.
fn cached_module(cache: &Path, module: &str, version: &str) -> Option<(PathBuf, String)> {
    let escaped = escape_module(module);
    let exact = cache.join(format!("{escaped}@{}", escape_module(version)));
    if exact.is_dir() {
        return Some((exact, version.to_owned()));
    }
    let (major, minor, patch) = plain_version(version)?;
    let (parent, last) = match escaped.rsplit_once('/') {
        Some((parent, last)) => (cache.join(parent), last.to_owned()),
        None => (cache.to_path_buf(), escaped.clone()),
    };
    let mut best: Option<(u64, PathBuf, String)> = None;
    let walk = WalkBuilder::new(&parent)
        .max_depth(Some(1))
        .standard_filters(false)
        .build();
    for entry in walk.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(found) = name.strip_prefix(&format!("{last}@")) else {
            continue;
        };
        let Some((a, b, c)) = plain_version(found) else {
            continue;
        };
        if a == major && b == minor && c < patch && best.as_ref().is_none_or(|(p, _, _)| c > *p) {
            best = Some((c, entry.path().to_path_buf(), found.to_owned()));
        }
    }
    best.map(|(_, dir, found)| (dir, found))
}

fn plain_version(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.strip_prefix('v')?.split('.');
    let out = (
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    parts.next().is_none().then_some(out)
}

/// The package name an import path suggests.
fn default_name(path: &str) -> &str {
    let mut parts = path.rsplit('/');
    let last = parts.next().unwrap_or(path);
    let is_version = last
        .strip_prefix('v')
        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    if is_version {
        parts.next().unwrap_or(last)
    } else {
        last
    }
}

fn parse_go_mod(text: &str, dir: &str) -> Option<GoMod> {
    let mut path = None;
    let mut requires = Vec::new();
    let mut replaces = Vec::new();
    let mut block = "";
    for raw in text.lines() {
        let line = raw.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line == ")" {
            block = "";
            continue;
        }
        let (verb, rest) = if block.is_empty() {
            let (verb, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            let rest = rest.trim();
            if rest == "(" {
                block = match verb {
                    "require" => "require",
                    "replace" => "replace",
                    _ => "other",
                };
                continue;
            }
            (verb, rest)
        } else {
            (block, line)
        };
        let words: Vec<String> = rest
            .split_whitespace()
            .map(|w| w.trim_matches('"').to_owned())
            .collect();
        match verb {
            "module" => path = words.first().cloned(),
            "require" if words.len() >= 2 => {
                requires.push((words[0].clone(), words[1].clone()));
            }
            "replace" => {
                let Some(arrow) = words.iter().position(|w| w == "=>") else {
                    continue;
                };
                let to = words.get(arrow + 1).cloned().unwrap_or_default();
                let version = words.get(arrow + 2).cloned().unwrap_or_default();
                if let Some(from) = words.first() {
                    replaces.push((from.clone(), to, version));
                }
            }
            _ => {}
        }
    }
    Some(GoMod {
        path: path?,
        dir: dir.to_owned(),
        requires,
        replaces,
    })
}

fn index_package(path: &str, files: Vec<Rc<SrcFile>>) -> Pkg {
    let mut pkg = Pkg {
        name: default_name(path).to_owned(),
        files: Vec::new(),
        types: HashMap::new(),
        funcs: HashMap::new(),
        methods: HashMap::new(),
        values: HashMap::new(),
        const_order: Vec::new(),
    };
    for file in files {
        for decl in ast::root(&file).kids() {
            match decl.kind() {
                "package_clause" => {
                    if let Some(name) = decl.kids().first() {
                        pkg.name = name.text().to_owned();
                    }
                }
                "function_declaration" => {
                    let name = decl.field_text("name");
                    // A package can have many of these.
                    let key = if name == "init" {
                        format!("init {}", pkg.funcs.len())
                    } else {
                        name.clone()
                    };
                    pkg.funcs.insert(
                        key,
                        Rc::new(FnDecl {
                            nd: decl,
                            name,
                            recv: None,
                        }),
                    );
                }
                "method_declaration" => {
                    let name = decl.field_text("name");
                    let Some((var, ty)) = receiver(&decl) else {
                        continue;
                    };
                    pkg.methods.entry(ty.clone()).or_default().insert(
                        name.clone(),
                        Rc::new(FnDecl {
                            nd: decl,
                            name,
                            recv: Some((var, ty)),
                        }),
                    );
                }
                "type_declaration" => {
                    for spec in decl.kids() {
                        if spec.is("type_spec") || spec.is("type_alias") {
                            pkg.types.insert(spec.field_text("name"), spec);
                        }
                    }
                }
                "const_declaration" => index_consts(&decl, &mut pkg),
                "var_declaration" => {
                    let mut specs = Vec::new();
                    for kid in decl.kids() {
                        if kid.is("var_spec_list") {
                            specs.extend(kid.kids());
                        } else {
                            specs.push(kid);
                        }
                    }
                    for spec in specs {
                        for value in value_specs(&spec, 0, false, None) {
                            pkg.values.insert(value.name.clone(), value);
                        }
                    }
                }
                _ => {}
            }
        }
        pkg.files.push(file);
    }
    pkg
}

fn index_consts(decl: &Nd, pkg: &mut Pkg) {
    // An empty spec repeats the type and expressions of the one above it.
    let mut above: Option<Nd> = None;
    for (iota, spec) in decl.kids().into_iter().enumerate() {
        if !spec.is("const_spec") {
            continue;
        }
        let repeat = if spec.field("value").is_none() {
            above.clone()
        } else {
            None
        };
        for value in value_specs(&spec, iota as i64, true, repeat.as_ref()) {
            pkg.const_order.push(value.name.clone());
            pkg.values.insert(value.name.clone(), value);
        }
        if repeat.is_none() {
            above = Some(spec);
        }
    }
}

/// The names one `const_spec` or `var_spec` declares.
pub(crate) fn value_specs(
    spec: &Nd,
    iota: i64,
    is_const: bool,
    repeat: Option<&Nd>,
) -> Vec<ValueDecl> {
    let from = repeat.unwrap_or(spec);
    let ty = from.field("type");
    let values = from.field("value").map(|v| v.kids()).unwrap_or_default();
    let names: Vec<Nd> = spec
        .fields("name")
        .into_iter()
        .filter(|n| n.is("identifier"))
        .collect();
    let count = names.len();
    names
        .into_iter()
        .enumerate()
        .map(|(index, name)| {
            let value = if values.len() == count {
                values.get(index).cloned()
            } else {
                values.first().cloned()
            };
            ValueDecl {
                name: name.text().to_owned(),
                ty: ty.clone(),
                value,
                index: if values.len() == count { 0 } else { index },
                names: if values.len() == count { 1 } else { count },
                iota,
                is_const,
                spec: spec.clone(),
            }
        })
        .collect()
}

/// Receiver variable and base type name of a method.
fn receiver(decl: &Nd) -> Option<(String, String)> {
    let param = decl
        .field("receiver")?
        .kids()
        .into_iter()
        .find(|p| p.is("parameter_declaration"))?;
    let var = param.field_text("name");
    let mut ty = param.field("type")?;
    loop {
        match ty.kind() {
            "type_identifier" => return Some((var, ty.text().to_owned())),
            "generic_type" => ty = ty.field("type")?,
            "pointer_type" | "parenthesized_type" => ty = ty.kids().into_iter().next()?,
            _ => return None,
        }
    }
}
