//! The functions of a Go project, found by the package they are in. When a call hands input to one
//! of them, what comes back is judged by what the function does with it, not by its name.

mod calls;
mod chars;
#[cfg(test)]
mod tests;

use super::eval::AbstractValue;
use super::flows::type_name;
use super::frameworks::go::is_go_scalar_type;
use super::polyglot::{
    collect_file_context, is_function_node, parse_poly, PolyEvaluator, PolyLang,
};
use super::polyglot_detectors::is_plain_ident;
use super::url_safety::compiled_patterns;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tree_sitter::Node;

/// A package with more files is not read.
const MAX_FILES: usize = 600;
const MAX_FUNCTION_BYTES: usize = 20_000;
/// How many calls deep a value is followed.
const MAX_DEPTH: u8 = 4;
/// Words of a function that collects text where the evaluator doesn't follow it.
const COLLECTS: [&str; 6] = [
    "Buffer",
    "Builder",
    ".Write",
    "Fprint",
    "Decode",
    "Unmarshal",
];

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

enum Files {
    Disk(PathBuf),
    #[cfg(test)]
    Memory(HashMap<PathBuf, String>),
}

impl Files {
    fn read(&self, path: &Path) -> Option<String> {
        match self {
            Self::Disk(root) => {
                let full = root.join(path);
                let meta = std::fs::symlink_metadata(&full).ok()?;
                if !meta.is_file() || meta.len() > super::MAX_SOURCE_BYTES {
                    return None;
                }
                std::fs::read_to_string(full).ok()
            }
            #[cfg(test)]
            Self::Memory(files) => files.get(path).cloned(),
        }
    }

    /// The Go files directly in `folder`, without tests.
    #[allow(clippy::disallowed_methods)] // the verifier runs in spawn_blocking
    fn go_files(&self, folder: &Path) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = match self {
            Self::Disk(root) => {
                let full = root.join(folder);
                // A link can lead out of the project.
                let inside = match (full.canonicalize(), root.canonicalize()) {
                    (Ok(full), Ok(root)) => full.starts_with(root),
                    _ => false,
                };
                let entries = std::fs::read_dir(&full).ok().filter(|_| inside);
                entries
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|entry| folder.join(entry.file_name()))
                    .collect()
            }
            #[cfg(test)]
            Self::Memory(files) => files
                .keys()
                .filter(|path| path.parent() == Some(folder))
                .cloned()
                .collect(),
        };
        found.retain(|path| {
            path.to_str()
                .is_some_and(|name| name.ends_with(".go") && !name.ends_with("_test.go"))
        });
        if found.len() > MAX_FILES {
            found.clear();
        }
        found.sort();
        found
    }
}

struct GoFile {
    source: String,
    /// The import declarations as written.
    import_text: String,
    imports: Arc<HashMap<String, String>>,
    patterns: HashMap<String, String>,
}

#[derive(Default)]
struct Package {
    files: Vec<GoFile>,
    /// The file and place of each function. `None` for a name with more than one.
    functions: HashMap<String, Option<(usize, Range<usize>)>>,
}

/// One function of the project: `name`, or `Type.name` for a method.
struct Place {
    folder: PathBuf,
    name: String,
}

/// A function, what its arguments are already safe for (`None` holds no input), and the depth.
type Question = (PathBuf, String, Vec<Option<u32>>, u8);
/// What a yes-or-no function answers for single characters.
type Accepted = HashMap<char, bool>;

/// What a function does with the arguments it was asked about.
#[derive(Debug, Clone, Default)]
struct Answer {
    /// The first result. `None` when it can't be told.
    value: Option<AbstractValue>,
    /// What each argument is safe for after the answer `false`, and after `true` or no error.
    checks: [Vec<u32>; 2],
}

/// All packages of one project, each read when a call first needs it.
pub(super) struct GoProject {
    files: Files,
    packages: Mutex<HashMap<PathBuf, Arc<Package>>>,
    modules: Mutex<HashMap<PathBuf, Option<(String, PathBuf)>>>,
    answers: Mutex<HashMap<Question, Option<Answer>>>,
    accepted: Mutex<HashMap<(PathBuf, String, u8), Arc<Accepted>>>,
}

impl GoProject {
    pub(super) fn on_disk(root: &Path) -> Arc<Self> {
        Self::with_files(Files::Disk(root.to_path_buf()))
    }

    #[cfg(test)]
    fn in_memory(files: HashMap<PathBuf, String>) -> Arc<Self> {
        Self::with_files(Files::Memory(files))
    }

    fn with_files(files: Files) -> Arc<Self> {
        Arc::new(Self {
            files,
            packages: Mutex::default(),
            modules: Mutex::default(),
            answers: Mutex::default(),
            accepted: Mutex::default(),
        })
    }

    /// The module that `folder` belongs to: its name, and the folder of its `go.mod`.
    fn module(&self, folder: &Path) -> Option<(String, PathBuf)> {
        if let Some(known) = lock(&self.modules).get(folder) {
            return known.clone();
        }
        let found = folder.ancestors().find_map(|at| {
            let text = self.files.read(&at.join("go.mod"))?;
            let name = text
                .lines()
                .find_map(|line| line.trim().strip_prefix("module "))?;
            let name = name.split("//").next()?.trim().trim_matches('"');
            Some((name.to_owned(), at.to_path_buf()))
        });
        lock(&self.modules).insert(folder.to_path_buf(), found.clone());
        found
    }

    /// The folder of an imported package, when it is part of the same module.
    fn folder_of(&self, from: &Path, import: &str) -> Option<PathBuf> {
        let (module, base) = self.module(from)?;
        let rest = import.strip_prefix(module.as_str())?;
        let rest = match rest {
            "" => rest,
            _ => rest.strip_prefix('/')?,
        };
        Path::new(rest)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
            .then(|| base.join(rest))
    }

    fn package(&self, folder: &Path) -> Arc<Package> {
        if let Some(known) = lock(&self.packages).get(folder) {
            return Arc::clone(known);
        }
        let package = Arc::new(self.read_package(folder));
        lock(&self.packages).insert(folder.to_path_buf(), Arc::clone(&package));
        package
    }

    fn read_package(&self, folder: &Path) -> Package {
        let mut package = Package::default();
        for path in self.files.go_files(folder) {
            let Some(source) = self.files.read(&path) else {
                continue;
            };
            let index = package.files.len();
            for (name, range) in functions(&source) {
                package
                    .functions
                    .entry(name)
                    .and_modify(|known| *known = None)
                    .or_insert(Some((index, range)));
            }
            let import_text = import_text(&source);
            package.files.push(GoFile {
                imports: Arc::new(imported(&import_text)),
                patterns: compiled_patterns(&source),
                import_text,
                source,
            });
        }
        package
    }
}

/// The import declarations of a file.
fn import_text(source: &str) -> String {
    let mut text = String::new();
    let mut inside = false;
    for line in source.lines() {
        let starts = !inside && line.starts_with("import");
        if starts {
            inside = line.contains('(') && !line.contains(')');
        } else if !inside {
            if line.starts_with("func ") {
                break;
            }
            continue;
        } else if line.starts_with(')') {
            inside = false;
        }
        text.push_str(line);
        text.push('\n');
    }
    text
}

/// The names a file uses for its packages, and the path of each.
fn imported(text: &str) -> HashMap<String, String> {
    let is_version = |part: &str| {
        part.strip_prefix('v')
            .is_some_and(|number| number.bytes().all(|b| b.is_ascii_digit()))
    };
    let mut found = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        let line = line.strip_prefix("import").unwrap_or(line);
        let mut parts = line.splitn(3, '"');
        let (Some(alias), Some(path)) = (parts.next(), parts.next()) else {
            continue;
        };
        let alias = alias.trim_matches(['(', ' ', '\t']);
        let name = if alias.is_empty() {
            path.rsplit('/').find(|part| !is_version(part))
        } else {
            Some(alias).filter(|alias| is_plain_ident(alias))
        };
        if let Some(name) = name {
            found.insert(name.to_owned(), path.to_owned());
        }
    }
    found
}

/// Every function of a formatted file, and where its text is.
fn functions(source: &str) -> Vec<(String, Range<usize>)> {
    let mut found = Vec::new();
    let mut open = None;
    let mut at = 0;
    for line in source.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let text = line.trim_end();
        if text.starts_with("func ") {
            open = function_key(text).map(|name| (name, start));
        }
        let one_line = text.starts_with("func ") && text.contains('{') && text.ends_with('}');
        if one_line || text == "}" {
            if let Some((name, start)) = open.take() {
                found.push((name, start..at));
            }
        }
    }
    found
}

/// The name in `func name(` or `func (s *Type) name(`.
fn function_key(line: &str) -> Option<String> {
    let rest = line.strip_prefix("func ")?;
    let (receiver, rest) = match rest.strip_prefix('(') {
        Some(rest) => {
            let (receiver, rest) = rest.split_once(')')?;
            (Some(receiver.trim()), rest.trim_start())
        }
        None => (None, rest),
    };
    let name = rest.split(['(', '[']).next()?.trim();
    if !is_plain_ident(name) {
        return None;
    }
    Some(match receiver {
        Some(receiver) => {
            let ty = receiver.split_once(' ').map_or(receiver, |(_, ty)| ty);
            format!("{}.{name}", type_name(ty))
        }
        None => name.to_owned(),
    })
}

/// What decides the answer of a function.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Decides {
    /// The last result is a `bool`.
    Bool,
    /// The last result is an `error`.
    Error,
    Nothing,
}

/// The parameters and results of a function.
struct Signature {
    params: Vec<(String, bool)>,
    /// Name of the first result, if it has one.
    result_name: Option<String>,
    /// The first result is a number, a bool or a time.
    is_scalar: bool,
    decides: Decides,
}

/// Names in one parameter or result, each with its type.
fn declared(list: Node<'_>, source: &str) -> Vec<(Option<String>, String)> {
    let text = |node: Node<'_>| source.get(node.byte_range()).unwrap_or("").to_owned();
    if list.kind() != "parameter_list" {
        return vec![(None, text(list))];
    }
    let mut found = Vec::new();
    let mut cursor = list.walk();
    for part in list.named_children(&mut cursor) {
        if !part.kind().ends_with("parameter_declaration") {
            continue;
        }
        let ty = part
            .child_by_field_name("type")
            .map_or_else(String::new, text);
        let mut names = part.walk();
        let before = found.len();
        for name in part.children_by_field_name("name", &mut names) {
            found.push((Some(text(name)), ty.clone()));
        }
        if found.len() == before {
            found.push((None, ty));
        }
    }
    found
}

impl Signature {
    fn of(function: Node<'_>, source: &str) -> Self {
        let part = |field| {
            let node: Option<Node<'_>> = function.child_by_field_name(field);
            node.map_or_else(Vec::new, |list| declared(list, source))
        };
        let results = part("result");
        let decides = match results.last().map(|(_, ty)| ty.trim()) {
            Some("bool") => Decides::Bool,
            Some("error") => Decides::Error,
            _ => Decides::Nothing,
        };
        let first = results.into_iter().next();
        Self {
            params: part("parameters")
                .into_iter()
                .map(|(name, ty)| (name.unwrap_or_default(), is_go_scalar_type(&ty)))
                .collect(),
            is_scalar: first.as_ref().is_some_and(|(_, ty)| is_go_scalar_type(ty)),
            result_name: first.and_then(|(name, _)| name),
            decides,
        }
    }
}

/// What the evaluator notes while it reads a function to learn what it returns.
struct Probe {
    signature: Signature,
    /// What each parameter starts with.
    inputs: Vec<(String, AbstractValue)>,
    value: RefCell<Option<AbstractValue>>,
    checks: RefCell<[Option<Vec<u32>>; 2]>,
}

impl Probe {
    fn new(signature: Signature, seeds: &[Option<u32>]) -> Self {
        let last = signature.params.len().saturating_sub(1);
        let mut inputs = Vec::new();
        for (index, (name, is_scalar)) in signature.params.iter().enumerate() {
            // The last parameter can take several arguments.
            let seed = if index == last {
                let rest = seeds.iter().skip(index).flatten().copied();
                rest.reduce(|a, b| a & b)
            } else {
                seeds.get(index).copied().flatten()
            };
            let value = match seed.filter(|_| !is_scalar) {
                Some(0) => AbstractValue::Tainted,
                Some(mask) => AbstractValue::Sanitized(mask),
                None => continue,
            };
            inputs.push((name.clone(), value));
        }
        Self {
            signature,
            inputs,
            value: RefCell::default(),
            checks: RefCell::default(),
        }
    }

    /// The answer, once the function `text` was read to its end.
    fn answer(self, text: &str) -> Answer {
        let collects = COLLECTS.iter().any(|word| text.contains(word));
        let value = match self.value.into_inner() {
            Some(AbstractValue::Unknown) if collects => None,
            Some(value) if value.is_always_safe() => Some(AbstractValue::Clean),
            value => value,
        };
        let params = &self.signature.params;
        let checks = self.checks.into_inner().map(|masks| {
            let mut masks = masks.unwrap_or_default();
            for (mask, (name, _)) in masks.iter_mut().zip(params) {
                // The check was made on another value than the caller's.
                if is_reassigned(text, name) {
                    *mask = 0;
                }
            }
            masks
        });
        Answer { value, checks }
    }
}

/// `name` may get another value somewhere in `function`.
fn is_reassigned(function: &str, name: &str) -> bool {
    if function.contains(&format!("&{name}")) {
        return true;
    }
    function.lines().any(|line| {
        line.match_indices('=').any(|(at, _)| {
            let (before, after) = (&line[..at], &line[at + 1..]);
            if after.starts_with('=') || before.ends_with(['=', '!', '<', '>']) {
                return false;
            }
            let left = before.rsplit([';', '{']).next().unwrap_or(before);
            // `strings.Contains(name, "=")`
            if left.matches('(').count() > left.matches(')').count() {
                return false;
            }
            left.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .any(|word| word == name)
        })
    })
}

/// Where a piece of Go code stands in its project.
pub(super) struct GoHome {
    project: Arc<GoProject>,
    folder: PathBuf,
    imports: Arc<HashMap<String, String>>,
    depth: u8,
    probe: Option<Probe>,
}

impl GoHome {
    /// `path` is relative to the root of the project.
    pub(super) fn new(project: &Arc<GoProject>, path: &str, source: &str) -> Self {
        Self {
            project: Arc::clone(project),
            folder: Path::new(path).parent().unwrap_or(Path::new("")).into(),
            imports: Arc::new(imported(&import_text(source))),
            depth: 0,
            probe: None,
        }
    }

    /// A file without a project around it.
    #[cfg(test)]
    pub(super) fn alone(source: &str) -> Self {
        let files = HashMap::from([(PathBuf::from("main.go"), source.to_owned())]);
        Self::new(&GoProject::in_memory(files), "main.go", source)
    }

    /// What the parameters of the function being read start with.
    pub(super) fn inputs(&self) -> Option<&[(String, AbstractValue)]> {
        self.probe.as_ref().map(|probe| probe.inputs.as_slice())
    }

    /// The function that `callee` means: `name`, `package.Name`, or `value.Name` when the type of
    /// `value` is known.
    fn place(&self, callee: &str, type_of: impl Fn(&str) -> Option<String>) -> Option<Place> {
        let import = |name: &str| {
            let path = self.imports.get(name)?;
            self.project.folder_of(&self.folder, path)
        };
        let Some((owner, name)) = callee.rsplit_once('.') else {
            return is_plain_ident(callee).then(|| Place {
                folder: self.folder.clone(),
                name: callee.to_owned(),
            });
        };
        if !is_plain_ident(owner) || !is_plain_ident(name) {
            return None;
        }
        let Some(ty) = type_of(owner) else {
            return Some(Place {
                folder: import(owner)?,
                name: name.to_owned(),
            });
        };
        let (folder, ty) = match type_name(&ty).split_once('.') {
            Some((package, ty)) => (import(package)?, ty),
            None => (self.folder.clone(), type_name(&ty)),
        };
        Some(Place {
            folder,
            name: format!("{ty}.{name}"),
        })
    }

    /// Hands `read` the function at `place`, its text with the imports it needs, and where it is.
    fn open<R>(
        &self,
        place: &Place,
        read: impl FnOnce(Node<'_>, &str, &GoFile, GoHome) -> Option<R>,
    ) -> Option<R> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        let package = self.project.package(&place.folder);
        let (index, range) = package.functions.get(&place.name)?.clone()?;
        let file = &package.files[index];
        let text = file.source.get(range)?;
        if text.len() > MAX_FUNCTION_BYTES {
            return None;
        }
        let source = format!("package p\n{}\n{text}", file.import_text);
        let tree = parse_poly(PolyLang::Go, &source)?;
        let root = tree.root_node();
        if root.has_error() {
            return None;
        }
        let mut cursor = root.walk();
        let function = root
            .named_children(&mut cursor)
            .find(|node| is_function_node(node.kind()))?;
        let home = GoHome {
            project: Arc::clone(&self.project),
            folder: place.folder.clone(),
            imports: Arc::clone(&file.imports),
            depth: self.depth + 1,
            probe: None,
        };
        read(function, &source, file, home)
    }

    /// What the function at `place` does with arguments like `seeds`.
    fn ask(&self, place: &Place, seeds: Vec<Option<u32>>) -> Option<Answer> {
        let question = (place.folder.clone(), place.name.clone(), seeds, self.depth);
        if let Some(known) = lock(&self.project.answers).get(&question) {
            return known.clone();
        }
        let answer = self.open(place, |function, source, file, home| {
            read_answer(function, source, file, home, &question.2)
        });
        lock(&self.project.answers).insert(question, answer.clone());
        answer
    }
}

/// Runs a function on arguments like `seeds` and collects what it returns.
fn read_answer(
    function: Node<'_>,
    source: &str,
    file: &GoFile,
    mut home: GoHome,
    seeds: &[Option<u32>],
) -> Option<Answer> {
    let root = function.parent()?;
    let mut context = collect_file_context(PolyLang::Go, source, root);
    context.patterns = file.patterns.clone();
    home.probe = Some(Probe::new(Signature::of(function, source), seeds));
    context.go = Some(home);
    let analysis = PolyEvaluator::new(PolyLang::Go, source, 0, &context).analyze_fn(function);
    if analysis.out_of_budget || analysis.cut {
        return None;
    }
    let text = source.get(function.byte_range())?;
    Some(context.go?.probe?.answer(text))
}
