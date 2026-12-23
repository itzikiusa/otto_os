//! Questions that one file does not answer: which routes the program serves, and which names a
//! package checks.

use std::path::Path;

use super::super::Sources;
use super::{arguments, code_only, Function};

/// More Go files than this are not read. The answer is then the careful one.
const MAX_FILES: usize = 20_000;
const SKIPPED: &[&str] = &["vendor", "node_modules", "testdata", "target"];
/// Calls that serve Go's default routes when their handler is `nil`.
const SERVERS: &[&str] = &[
    "http.ListenAndServe(",
    "http.ListenAndServeTLS(",
    "http.Serve(",
    "http.ServeTLS(",
];

/// Some Go file of the project serves the default routes, or it can't be told.
pub(super) fn serves_default_routes(root: &Path) -> bool {
    any_go_file(root, uses_default_routes).unwrap_or(true)
}

/// A middleware of the project limits the body and then calls the next handler.
pub(super) fn limits_bodies(root: &Path) -> bool {
    any_go_file(root, has_limiting_middleware) == Some(true)
}

fn has_limiting_middleware(source: &str) -> bool {
    const LIMIT: &str = ".Body = http.MaxBytesReader(";
    const GOES_ON: &[&str] = &[".ServeHTTP(", ".Next()", "next(c)"];
    let after = source.split(LIMIT).skip(1);
    after
        .map(|rest| rest.lines().take(5))
        .any(|mut lines| lines.any(|l| GOES_ON.iter().any(|call| l.contains(call))))
}

/// Gorilla's router cleans a path before it matches it, and nobody turned that off.
pub(super) fn cleans_routes(src: &mut Sources<'_>, path: &str) -> bool {
    let keeps = |text: &str| text.contains("SkipClean(true)") || text.contains("UseEncodedPath()");
    let source = src.lines(path).join("\n");
    if !source.contains("/gorilla/mux\"") {
        return false;
    }
    if source.contains("mux.NewRouter(") {
        return !keeps(&source);
    }
    any_go_file(src.root, keeps) == Some(false)
}

/// Some Go file of the project passes `test`. `None`: not every file could be read.
#[allow(clippy::disallowed_methods)] // the notes are made in spawn_blocking
pub(super) fn any_go_file(root: &Path, test: impl Fn(&str) -> bool) -> Option<bool> {
    let mut folders = vec![root.to_path_buf()];
    let mut files = 0;
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).ok()?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let kind = entry.file_type().ok()?;
            if kind.is_dir() {
                if !name.starts_with('.') && !SKIPPED.contains(&name.as_str()) {
                    folders.push(entry.path());
                }
            } else if kind.is_file() && name.ends_with(".go") && !name.ends_with("_test.go") {
                files += 1;
                if files > MAX_FILES {
                    return None;
                }
                if test(&std::fs::read_to_string(entry.path()).ok()?) {
                    return Some(true);
                }
            }
        }
    }
    Some(false)
}

/// The Go files of `folder` that are no tests, as paths below `root`.
#[allow(clippy::disallowed_methods)] // the notes are made in spawn_blocking
pub(super) fn files_in(root: &Path, folder: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root.join(folder)) else {
        return Vec::new();
    };
    let mut files: Vec<String> = entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".go") && !name.ends_with("_test.go"))
        .map(|name| {
            if folder.is_empty() {
                name
            } else {
                format!("{folder}/{name}")
            }
        })
        .collect();
    files.sort();
    files
}

/// Some Go file next to `path`, or `path` itself, passes `test`.
#[allow(clippy::disallowed_methods)] // the notes are made in spawn_blocking
pub(super) fn any_in_folder(root: &Path, path: &str, test: impl Fn(&str) -> bool) -> bool {
    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    files_in(root, folder)
        .iter()
        .any(|file| std::fs::read_to_string(root.join(file)).is_ok_and(|text| test(&text)))
}

fn uses_default_routes(source: &str) -> bool {
    if !source.contains("http.") && !source.contains("pprof.") {
        return false;
    }
    let code = code_only(source);
    let without_handler = SERVERS.iter().any(|call| {
        code.match_indices(call)
            .any(|(at, _)| arguments(&code[at..], call).is_none_or(|args| args.contains(&"nil")))
    });
    let bare_server = !code.contains(".Handler = ")
        && code.match_indices("http.Server{").any(|(at, _)| {
            let mut depth = 0;
            let end = code[at..].find(|c: char| {
                depth += i32::from(c == '{') - i32::from(c == '}');
                c == '}' && depth == 0
            });
            end.is_none_or(|end| !code[at..at + end].contains("Handler:"))
        });
    let names = ["http.DefaultServeMux", "pprof.Index"];
    without_handler || bare_server || names.iter().any(|name| code.contains(name))
}

/// The package of `path` has a function that takes only `name` and refuses it unless every
/// character is a letter, a digit or the like.
#[allow(clippy::disallowed_methods)] // the notes are made in spawn_blocking
pub(super) fn checks_name(root: &Path, path: &str, name: &str) -> bool {
    let file = root.join(path);
    let Some(entries) = file.parent().and_then(|dir| std::fs::read_dir(dir).ok()) else {
        return false;
    };
    let sources: Vec<String> = entries
        .flatten()
        .filter(|entry| {
            let file = entry.file_name().to_string_lossy().into_owned();
            file.ends_with(".go") && !file.ends_with("_test.go")
        })
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .collect();
    let head = format!("({name} string) bool {{");
    sources.iter().any(|source| {
        source
            .split("\nfunc ")
            .skip(1)
            .filter_map(|function| function.split("\n}").next())
            .filter(|function| function.lines().next().is_some_and(|l| l.ends_with(&head)))
            .any(|body| {
                reads_every_character(body, name)
                    || sources
                        .iter()
                        .any(|source| matches_strictly(source, body, name))
            })
    })
}

/// `for _, c := range sid { if c < '0' || c > '9' { return false } }`
fn reads_every_character(body: &str, name: &str) -> bool {
    let walks = body.contains(&format!("range {name} ")) || body.contains(&format!("{name}[i]"));
    let ranges = ["'0'", "'9'", "'a'", "'z'"];
    let has_range = ranges.iter().filter(|c| body.contains(**c)).count() >= 2;
    let lets_out = ["'/'", "'.'", "'\\\\'"].iter().any(|c| body.contains(c));
    walks && has_range && body.contains("return false") && !lets_out
}

/// `code` matches `name` with a pattern of `source` that allows no dot and no slash.
fn matches_strictly(source: &str, code: &str, name: &str) -> bool {
    let call = format!(".MatchString({name})");
    code.match_indices(&call).any(|(at, _)| {
        let before = code[..at].chars().rev();
        let length = before.take_while(|c| c.is_alphanumeric() || *c == '_');
        let start = at - length.map(char::len_utf8).sum::<usize>();
        let declared = format!("{} = regexp.MustCompile(", &code[start..at]);
        start < at
            && source.lines().any(|l| {
                let l = l.trim_start();
                let l = l.strip_prefix("var ").unwrap_or(l);
                l.strip_prefix(declared.as_str())
                    .is_some_and(is_strict_pattern)
            })
    })
}

/// `` `^[a-z0-9_-]+$`) ``
fn is_strict_pattern(text: &str) -> bool {
    let quote = text.chars().next().filter(|c| matches!(c, '"' | '`'));
    let pattern = quote.and_then(|quote| text[1..].split_once(quote));
    pattern.is_some_and(|(pattern, _)| {
        let pattern = pattern.replace(r"\w", "").replace(r"\d", "");
        pattern.starts_with('^')
            && pattern.ends_with('$')
            && !pattern.contains(['.', '/', '|', '\\'])
            && !pattern.contains("[^")
    })
}

impl Function {
    /// The function itself matched `name` before the finding's line.
    pub(super) fn has_matched(&self, source: &str, name: &str) -> bool {
        matches_strictly(source, &self.code[..self.at].join("\n"), name)
    }
}
