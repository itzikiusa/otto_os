//! One reader per language, all giving the same description of an API.
//!
//! A reader only turns source into [`Found`]. Putting several readers together,
//! comparing with a spec the repository keeps, filling gaps and making the
//! document valid happen once, in the core.
//!
//! To add a language: put it in `langs/<language>/`, implement
//! [`LanguageReader`] and add it to [`readers`].

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ignore::WalkBuilder;

use crate::model::{Components, Op};
use crate::{NeedsLook, ReadControl, ReadProgress, ReadStep};

pub(crate) mod cpp;
pub(crate) mod dart;
pub(crate) mod dotnet;
pub(crate) mod javascript;
pub(crate) mod jvm;
pub(crate) mod lines;
pub(crate) mod oo;
pub(crate) mod php;
pub(crate) mod python;
pub(crate) mod ruby;
pub(crate) mod rust;
pub(crate) mod script;
pub(crate) mod silent;
pub(crate) mod swift;
pub(crate) mod tokens;
pub(crate) mod zig;

/// Most files looked at in one repository.
const MAX_FILES: usize = 60_000;
/// Largest source file that is read; a bigger one is generated or data.
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Most source text one reading loads.
const MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;

/// Directories that never hold the repository's own source.
const SKIPPED_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "bower_components",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".gradle",
    ".idea",
    "vendor",
];

/// Reads one language, with all the frameworks known for it.
pub(crate) trait LanguageReader {
    /// Shown in remarks and by [`crate::languages`], for example `Go`. A reader
    /// for several languages names them all: `Java, Kotlin`.
    fn name(&self) -> &'static str;
    /// A quick test on file names; `read` is not called when it is false.
    fn applies(&self, repo: &RepoFiles) -> bool;
    fn read(&self, repo: &RepoFiles) -> Found;
}

/// What one reader found.
///
/// The origin of the request, the response and the login of an operation is
/// not stated by the reader: it follows from `Op::request`, `Op::replies` and
/// `Op::auth`, which each have a way to say that something is not known.
#[derive(Default)]
pub(crate) struct Found {
    pub ops: Vec<Op>,
    /// Schemas the operations refer to with `model::reference`.
    pub components: Components,
    /// Routes that were seen but could not be resolved.
    pub needs_look: Vec<NeedsLook>,
    /// Facts about the whole reading, such as a library read at another version.
    pub notes: Vec<String>,
    /// Something was left out because of a limit.
    pub truncated: bool,
    /// File and line of each route registration that was followed and serves
    /// nothing, because the program takes the route away again. A line that
    /// could not be read belongs in `needs_look`, never here.
    pub settled: Vec<(String, u32)>,
}

/// Every reader, in the order their operations are listed.
pub(crate) fn readers() -> Vec<Box<dyn LanguageReader>> {
    vec![
        Box::new(crate::go::GoReader),
        Box::new(javascript::JavaScriptReader),
        Box::new(python::PythonReader),
        Box::new(jvm::JvmReader),
        Box::new(dotnet::DotnetReader),
        Box::new(rust::RustReader),
        Box::new(cpp::CppReader),
        Box::new(swift::SwiftReader),
        Box::new(dart::DartReader),
        Box::new(zig::ZigReader),
        Box::new(php::PhpReader),
        Box::new(ruby::RubyReader),
    ]
}

/// The repository's files: names up front, text on demand.
pub(crate) struct RepoFiles {
    root: PathBuf,
    /// Paths relative to the root, with `/`, sorted.
    paths: BTreeSet<String>,
    read: RefCell<BTreeSet<String>>,
    bytes: Cell<u64>,
    truncated: Cell<bool>,
    control: ReadControl,
    /// Files that look like source, for the progress report.
    total: u32,
    reported: Cell<Option<Instant>>,
}

/// Extensions counted as source in progress reports.
const SOURCE_EXTENSIONS: &[&str] = &[
    "go", "api", "proto", "js", "mjs", "cjs", "ts", "mts", "cts", "tsx", "jsx", "py", "java", "kt",
    "kts", "cs", "fs", "rs", "c", "cc", "cpp", "cxx", "h", "hpp", "swift", "dart", "zig", "php",
    "rb", "vue", "svelte",
];

/// Shortest time between two progress reports.
const REPORT_EVERY: Duration = Duration::from_millis(200);

impl RepoFiles {
    /// List the files of a folder. Links are not followed.
    pub fn open(root: &Path, control: &ReadControl) -> Self {
        if let Some(report) = &control.progress {
            report(ReadProgress {
                files_done: 0,
                files_total: 0,
                step: ReadStep::Listing,
            });
        }
        let mut paths = BTreeSet::new();
        let mut truncated = false;
        // A repository may ignore generated code that still holds its routes,
        // so its ignore files do not apply; the skipped folders are fixed.
        let walk = WalkBuilder::new(root)
            .standard_filters(false)
            .follow_links(false)
            .filter_entry(|entry| {
                let name = entry.file_name().to_string_lossy();
                entry.depth() == 0
                    || !entry.file_type().is_some_and(|t| t.is_dir())
                    || !SKIPPED_DIRS.contains(&name.as_ref())
                    || is_package(entry.path())
            })
            .build();
        for entry in walk.flatten() {
            if control.cancel.load(Ordering::Relaxed) {
                break;
            }
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(root) else {
                continue;
            };
            if paths.len() >= MAX_FILES {
                truncated = true;
                break;
            }
            paths.insert(rel.to_string_lossy().replace('\\', "/"));
        }
        let total = paths
            .iter()
            .filter(|p| {
                p.rsplit_once('.')
                    .is_some_and(|(_, ext)| SOURCE_EXTENSIONS.contains(&ext))
            })
            .count();
        Self {
            root: root.to_path_buf(),
            total: u32::try_from(total).unwrap_or(u32::MAX),
            control: control.clone(),
            reported: Cell::new(None),
            paths,
            read: RefCell::new(BTreeSet::new()),
            bytes: Cell::new(0),
            truncated: Cell::new(truncated),
        }
    }

    /// Whether the reading was cancelled. A reader with long work of its own
    /// checks this; everyone else stops because no file has text any more.
    pub fn cancelled(&self) -> bool {
        self.control.cancel.load(Ordering::Relaxed)
    }

    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.control.cancel)
    }

    pub fn report(&self, step: ReadStep) {
        if let Some(report) = &self.control.progress {
            let done = self.files_read();
            report(ReadProgress {
                files_done: done,
                files_total: self.total.max(done),
                step,
            });
            self.reported.set(Some(Instant::now()));
        }
    }

    /// The first bytes of a file, to tell what it is without reading it all.
    pub fn head(&self, rel: &str, bytes: u64) -> Option<String> {
        use std::io::Read;
        if !self.contains(rel) || self.cancelled() {
            return None;
        }
        let file = std::fs::File::open(self.root.join(rel)).ok()?;
        let mut out = Vec::new();
        file.take(bytes).read_to_end(&mut out).ok()?;
        Some(String::from_utf8_lossy(&out).into_owned())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Every file, tests included; see [`RepoFiles::sources`].
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.paths.iter().map(String::as_str)
    }

    pub fn contains(&self, rel: &str) -> bool {
        self.paths.contains(rel)
    }

    /// Whether any file has this name, in any folder.
    pub fn has_name(&self, name: &str) -> bool {
        self.paths().any(|p| p.rsplit('/').next() == Some(name))
    }

    /// Files with one of these extensions (without the dot) that are not tests,
    /// fixtures or mocks.
    pub fn sources(&self, extensions: &[&str]) -> Vec<&str> {
        self.paths()
            .filter(|p| {
                let name = p.rsplit('/').next().unwrap_or(p);
                name.rsplit_once('.')
                    .is_some_and(|(_, ext)| extensions.contains(&ext))
                    && !lines::is_test_path(Path::new(without_package(p).as_ref()))
                    && !in_excluded_dir(&without_package(p))
            })
            .collect()
    }

    /// Text of a file by its relative path. `None` when it is absent, not text or
    /// over the size limit; a limit marks the reading as cut.
    pub fn text(&self, rel: &str) -> Option<String> {
        if !self.contains(rel) || self.cancelled() {
            return None;
        }
        let path = self.root.join(rel);
        let size = path.metadata().ok()?.len();
        let first = self.read.borrow_mut().insert(rel.to_owned());
        if size > MAX_FILE_BYTES {
            self.truncated.set(true);
            return None;
        }
        if first {
            self.bytes.set(self.bytes.get() + size);
            if self
                .reported
                .get()
                .is_none_or(|t| t.elapsed() >= REPORT_EVERY)
            {
                self.report(ReadStep::Reading);
            }
        }
        if self.bytes.get() > MAX_TOTAL_BYTES {
            self.truncated.set(true);
            return None;
        }
        String::from_utf8(std::fs::read(path).ok()?).ok()
    }

    /// How many files were read so far.
    pub fn files_read(&self) -> u32 {
        u32::try_from(self.read.borrow().len()).unwrap_or(u32::MAX)
    }

    pub fn truncated(&self) -> bool {
        self.truncated.get()
    }
}

/// The path without the folders of a Java or Kotlin package, which may well be
/// called `vendor`, `spec` or `test`. Those of a source set for tests are.
fn without_package(rel: &str) -> std::borrow::Cow<'_, str> {
    if !(rel.ends_with(".java") || rel.ends_with(".kt")) {
        return rel.into();
    }
    let parts: Vec<&str> = rel.split('/').collect();
    let root = parts
        .windows(3)
        .position(|w| w[0] == "src" && matches!(w[2], "java" | "kotlin"));
    let Some(at) = root.filter(|at| at + 3 < parts.len()) else {
        return rel.into();
    };
    let set = parts[at + 1].to_ascii_lowercase();
    let tests = set.contains("test") || set == "it";
    let mut kept = parts[..at].to_vec();
    kept.push(if tests { "test" } else { "src" });
    kept.extend(parts.last());
    kept.join("/").into()
}

/// Whether a folder is a package of a Java or Kotlin source set, which may have any
/// name: `src/main/java/com/acme/vendor`.
fn is_package(folder: &Path) -> bool {
    let parts: Vec<_> = folder.iter().filter_map(|p| p.to_str()).collect();
    let packages = parts.get(..parts.len().saturating_sub(1)).unwrap_or(&[]);
    packages
        .windows(3)
        .any(|w| w[0] == "src" && matches!(w[2], "java" | "kotlin"))
}

/// Whether a folder on the way holds tests, build output or other people's code.
fn in_excluded_dir(rel: &str) -> bool {
    let mut parts: Vec<&str> = rel.split('/').collect();
    parts.pop();
    parts.iter().any(|p| lines::EXCLUDED_DIRS.contains(p))
}

/// Run every reader that applies.
pub(crate) fn read_all(repo: &RepoFiles) -> Vec<Found> {
    let mut out = Vec::new();
    for reader in readers() {
        if reader.applies(repo) {
            let mut found = reader.read(repo);
            for note in &mut found.notes {
                *note = format!("{}: {note}", reader.name());
            }
            out.push(found);
        }
    }
    let missed = missed_routes(repo, &out);
    if !missed.is_empty() {
        out.push(Found {
            needs_look: missed,
            ..Found::default()
        });
    }
    out
}

/// Routes the quick line-based finders see and no reader reported.
fn missed_routes(repo: &RepoFiles, found: &[Found]) -> Vec<NeedsLook> {
    let mut known = Known::default();
    for one in found {
        for op in &one.ops {
            let route = (method_key(&op.method), shape(&op.path));
            let lines = known.lines.entry(op.file.as_str()).or_default();
            lines.entry(op.line).or_default().push(route.clone());
            known.routes.insert(route);
        }
        for (file, line) in &one.settled {
            known.settled.insert((file.as_str(), *line));
        }
        for need in &one.needs_look {
            let lines = known.lines.entry(need.file.as_str()).or_default();
            lines.entry(need.line).or_default();
            known.pointed.insert((need.file.as_str(), need.line));
        }
    }
    let mut out = Vec::new();
    for rel in repo.sources(&[
        "js", "mjs", "cjs", "ts", "mts", "cts", "tsx", "jsx", "rs", "java", "kt", "py",
    ]) {
        let Some(text) = repo.text(rel) else { continue };
        let routes = if rel.ends_with(".rs") {
            if !lines::has_rust_route_token(&text) {
                continue;
            }
            lines::extract_rust_routes(&text, rel)
        } else if rel.ends_with(".java") || rel.ends_with(".kt") {
            if !lines::has_jvm_route_token(&text) {
                continue;
            }
            lines::extract_jvm_routes(&text, rel)
        } else if rel.ends_with(".py") {
            if !python::lines::has_route_token(&text) {
                continue;
            }
            python::lines::extract_routes(&text, rel)
        } else {
            if !lines::has_js_route_token(&text) {
                continue;
            }
            lines::extract_js_routes(&text, rel)
        };
        // Python's finder gives the very line of the reader, and lists of URLs have
        // a route on every line.
        let exact = rel.ends_with(".py");
        let seen: BTreeSet<u32> = routes.iter().map(|r| r.line).collect();
        for route in routes {
            if known.settled.contains(&(rel, route.line)) {
                continue;
            }
            if known.covers(rel, &route, if exact { 0 } else { 3 }, &seen) {
                continue;
            }
            // Every JAX-RS method names its verb: without one, `@Path` leads to an object
            // whose routes start with it.
            let line = text
                .lines()
                .nth(route.line.saturating_sub(1) as usize)
                .unwrap_or("");
            let leads = route.method == "ANY" && line.trim_start().starts_with("@Path(");
            if leads && known.starts(&route.path) {
                continue;
            }
            // Rust mounts a function by its name, and that line can be the one a reader
            // points at.
            let name = if rel.ends_with(".rs") {
                function_below(&text, route.line)
            } else {
                None
            };
            let mut pointed = found.iter().flat_map(|f| &f.needs_look);
            let mounts = |need: &NeedsLook, name: &str| {
                let code = repo.text(&need.file).unwrap_or_default();
                let line = code.lines().nth((need.line as usize).saturating_sub(1));
                has_word(&need.text, name) || line.is_some_and(|l| has_word(l, name))
            };
            if name.is_some_and(|name| pointed.any(|n| mounts(n, name))) {
                continue;
            }
            out.push(NeedsLook {
                file: rel.to_owned(),
                line: route.line,
                text: format!("{} {}", route.method, route.path),
                reason: "A route was seen here but what it does could not be read.".to_owned(),
            });
        }
    }
    out
}

/// The name of the function an attribute on this line belongs to.
fn function_below(text: &str, line: u32) -> Option<&str> {
    let below = text.lines().skip(line as usize).take(8);
    let name = below.filter_map(|l| l.split_once("fn ")).next()?.1;
    name.split(|c: char| !c.is_alphanumeric() && c != '_')
        .next()
        .filter(|n| !n.is_empty())
}

fn has_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|w| w == word)
}

/// Method and shape of the path.
type RouteKey = (String, String);

/// What the readers reported, for finding what they left out.
#[derive(Default)]
struct Known<'a> {
    /// Routes by file and line; a line that is only pointed at has none.
    lines: BTreeMap<&'a str, BTreeMap<u32, Vec<RouteKey>>>,
    pointed: BTreeSet<(&'a str, u32)>,
    settled: BTreeSet<(&'a str, u32)>,
    routes: BTreeSet<RouteKey>,
}

/// The method for comparing; empty when it can be any.
fn method_key(method: &str) -> String {
    match method {
        "ANY" | "ALL" | "*" => String::new(),
        method => method.to_ascii_uppercase(),
    }
}

impl Known<'_> {
    /// Whether a reported route goes on from this path.
    fn starts(&self, path: &str) -> bool {
        let part = format!("{}/", shape(after_inserted(path)).trim_end_matches('/'));
        part.len() > 1 && self.routes.iter().any(|(_, path)| path.contains(&part))
    }

    /// Whether a reader reported this route, or pointed at it. A call over several
    /// lines can be given another line within `reach`; `seen` are the lines of all
    /// routes the quick finder has in the file.
    fn covers(
        &self,
        rel: &str,
        route: &lines::FoundRoute,
        reach: u32,
        seen: &BTreeSet<u32>,
    ) -> bool {
        let method = method_key(&route.method);
        let tail = shape(after_inserted(&route.path));
        let same = |m: &str| m.is_empty() || method.is_empty() || *m == method;
        let telling = tail
            .split('/')
            .any(|part| !part.is_empty() && !part.starts_with('{'));
        // Next to each other the path is enough: the quick finder can take the method
        // or the path of a class for that of a route.
        let next_to = |(m, path): &RouteKey| match telling {
            true => format!("{path}/").contains(&format!("{tail}/")),
            false => same(m) && (tail == "/" || path.ends_with(&tail)),
        };
        if let Some(lines) = self.lines.get(rel) {
            if lines.contains_key(&route.line) {
                return true;
            }
            let around = route.line.saturating_sub(reach)..=route.line + reach;
            for (line, routes) in lines.range(around) {
                // That line belongs to the route next to this one.
                if seen.contains(line) {
                    continue;
                }
                if self.pointed.contains(&(rel, *line)) || routes.iter().any(next_to) {
                    return true;
                }
            }
        }
        // A reader may know the prefix the quick finder does not. `/` and `/{}` end
        // too many paths to say anything.
        let known = |(m, path): &RouteKey| same(m) && path.ends_with(&tail);
        reach > 0 && telling && self.routes.iter().any(known)
    }
}

/// What follows the last text put into a path: `/{id}` of `/$ROOT/{id}` and of
/// `/${ROOT}/{id}`.
fn after_inserted(path: &str) -> &str {
    let Some(at) = path.rfind('$') else {
        return path;
    };
    let rest = &path[at..];
    let rest = rest
        .strip_prefix("${")
        .and_then(|r| r.split_once('}'))
        .map_or(rest, |r| r.1);
    rest.find('/').map_or("/", |slash| &rest[slash..])
}

/// A path without parameter names, for comparing.
fn shape(path: &str) -> String {
    let (template, _) = crate::text::to_openapi_path(path);
    crate::text::path_shape(&template)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines the check adds for `src/app.js`, where the reader found `known`.
    fn left_over(file: &str, text: &str, known: &[(&str, &str, u32)]) -> Vec<u32> {
        left_over_with(file, text, known, &[])
    }

    fn left_over_with(
        file: &str,
        text: &str,
        known: &[(&str, &str, u32)],
        settled: &[u32],
    ) -> Vec<u32> {
        let dir = tempfile::tempdir().expect("temp folder");
        std::fs::create_dir_all(dir.path().join("src")).expect("folder");
        std::fs::write(dir.path().join(file), text).expect("file");
        let repo = RepoFiles::open(dir.path(), &crate::ReadControl::default());
        let ops = known.iter().map(|(method, path, line)| crate::model::Op {
            method: (*method).to_owned(),
            path: (*path).to_owned(),
            file: file.to_owned(),
            line: *line,
            ..crate::model::Op::default()
        });
        let found = Found {
            ops: ops.collect(),
            settled: settled.iter().map(|l| (file.to_owned(), *l)).collect(),
            ..Found::default()
        };
        missed_routes(&repo, &[found])
            .iter()
            .map(|n| n.line)
            .collect()
    }

    const APP: &str = "const app = require('express')();\n\
        app.get('/plums', all);\n\
        app.post('/plums', add);\n\
        app.get('/:id', one);\n\
        app.get('/', home);\n";

    #[test]
    fn a_route_next_to_a_known_one_is_not_hidden() {
        let all = [
            ("GET", "/v1/plums", 2),
            ("POST", "/v1/plums", 3),
            ("GET", "/v1/{id}", 4),
            ("GET", "/v1", 5),
        ];
        assert_eq!(left_over("src/app.js", APP, &all), Vec::<u32>::new());
        for (left, route) in all.iter().enumerate() {
            let mut rest = all.to_vec();
            rest.remove(left);
            assert_eq!(left_over("src/app.js", APP, &rest), [route.2], "{route:?}");
        }
    }

    #[test]
    fn a_route_taken_away_again_explains_only_its_own_line() {
        assert_eq!(left_over_with("src/app.js", APP, &[], &[3]), [2, 4, 5]);
    }

    #[test]
    fn another_line_of_the_same_call_is_known() {
        let text = "const app = require('express')();\n\napp.get('/pears',\n  all);\n";
        assert_eq!(
            left_over("src/app.js", text, &[("GET", "/pears", 4)]),
            Vec::<u32>::new()
        );
        assert_eq!(left_over("src/app.js", text, &[("GET", "/figs", 4)]), [3]);
    }

    #[test]
    fn text_put_into_a_path_is_not_compared() {
        assert_eq!(after_inserted("/$ROOT/{id}"), "/{id}");
        assert_eq!(after_inserted("/${Paths.ROOT}/all"), "/all");
        assert_eq!(after_inserted("/$ROOT"), "/");
        assert_eq!(after_inserted("/all"), "/all");
    }

    #[test]
    fn a_function_is_found_below_its_attribute() {
        let text = "#[post(\"/\")]\npub async fn hook(a: u8) {}\n";
        assert_eq!(function_below(text, 1), Some("hook"));
        assert!(has_word("routes![hook, other]", "hook") && !has_word("hooks", "hook"));
    }
}
