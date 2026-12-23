//! Shared parts of the readers for JavaScript, TypeScript and Python.
//!
//! Both languages register routes by running code: a loop over a table, a
//! function that is given the application, a class that builds a router. Their
//! readers therefore follow the code with values that may be unknown, collect
//! what is registered into a graph of routers, and then follow each handler with
//! a stand-in for the request to see what it reads and answers.

pub(crate) mod graph;
pub(crate) mod record;
pub(crate) mod value;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::{Found, RepoFiles};

/// Room for deeply nested code; only touched pages are really used.
const STACK_BYTES: usize = 512 * 1024 * 1024;

/// The part of a repository one reader works on, free to move to a thread.
pub(crate) struct Sources {
    pub texts: BTreeMap<String, String>,
    pub paths: BTreeSet<String>,
}

impl Sources {
    /// Every path, and the text of the files that wanted accepts.
    pub fn load(repo: &RepoFiles, wanted: &[&str]) -> Self {
        let mut texts = BTreeMap::new();
        for rel in wanted {
            if let Some(text) = repo.text(rel) {
                texts.insert((*rel).to_owned(), text);
            }
        }
        Self {
            texts,
            paths: repo.paths().map(str::to_owned).collect(),
        }
    }

    pub fn text(&self, rel: &str) -> Option<&str> {
        self.texts.get(rel).map(String::as_str)
    }

    pub fn contains(&self, rel: &str) -> bool {
        self.paths.contains(rel)
    }

    /// Names directly inside a folder.
    pub fn names_in(&self, dir: &str) -> Vec<String> {
        let start = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        let mut out: Vec<String> = Vec::new();
        for path in self.paths.range(start.clone()..) {
            let Some(rest) = path.strip_prefix(&start) else {
                break;
            };
            let name = rest.split('/').next().unwrap_or(rest);
            if out.last().map(String::as_str) != Some(name) {
                out.push(name.to_owned());
            }
        }
        out.dedup();
        out
    }

    pub fn is_dir(&self, dir: &str) -> bool {
        let start = format!("{dir}/");
        self.paths
            .range(start.clone()..)
            .next()
            .is_some_and(|p| p.starts_with(&start))
    }
}

/// What is said of code that is nested too deep.
pub(crate) const TOO_DEEP: &str =
    "The code is nested too deep here; what is inside could not be followed.";

/// Types and values that are gone through for one handler, and for everything
/// else together.
pub(crate) const HANDLER_SIZES: u64 = 200_000;
pub(crate) const LOAD_SIZES: u64 = 3_000_000;

/// The remark when a type or a value was not gone through to its end.
pub(crate) const CUT: &str =
    "A type or a value contains itself, or is nested too deep; its inner parts are not shown.";

/// What is said where a list is added to itself again and again.
pub(crate) const TOO_LONG: &str = "This list grows too long to be followed; its items are not all read.";

/// What is said of a router that is mounted again below itself.
pub(crate) const INSIDE_ITSELF: &str =
    "This router is mounted inside itself, or below too many others; the routes that come from that are not listed.";

thread_local! {
    /// Where the stack of the reader starts; 0 on any other thread.
    static STACK_START: Cell<usize> = const { Cell::new(0) };
}

/// Where on the stack the caller is.
#[inline(never)]
fn stack_place() -> usize {
    let here = 0u8;
    std::ptr::from_ref(std::hint::black_box(&here)) as usize
}

/// Whether half of the stack is used. Code nested that deep is not followed any
/// further: running out of stack cannot be caught and ends the whole process.
/// Every way through the reader that calls itself asks this at one place.
pub(crate) fn out_of_stack() -> bool {
    let start = STACK_START.with(Cell::get);
    start != 0 && start.abs_diff(stack_place()) > STACK_BYTES / 2
}

/// Levels of a schema that are kept. What is written and dropped later on runs
/// on threads with a small stack.
const SCHEMA_LEVELS: u32 = 100;

/// Cut a schema where it is nested too deep.
fn cut_deep(schema: &mut Value, left: u32) -> bool {
    match schema {
        Value::Object(_) | Value::Array(_) if left == 0 => {
            *schema = crate::model::unknown_schema();
            true
        }
        Value::Object(map) => map.iter_mut().fold(false, |cut, (_, v)| cut_deep(v, left - 1) || cut),
        Value::Array(list) => list.iter_mut().fold(false, |cut, v| cut_deep(v, left - 1) || cut),
        _ => false,
    }
}

/// Cut the schemas of everything that was found.
fn cut_found(mut found: Found) -> Found {
    let mut cut = false;
    for schema in found.components.schemas.values_mut() {
        cut |= cut_deep(schema, SCHEMA_LEVELS);
    }
    for op in &mut found.ops {
        for param in &mut op.params {
            cut |= cut_deep(&mut param.schema, SCHEMA_LEVELS);
        }
        if let crate::model::Request::Bodies { bodies, .. } = &mut op.request {
            for body in bodies {
                cut |= cut_deep(&mut body.schema, SCHEMA_LEVELS);
            }
        }
        for reply in &mut op.replies {
            cut |= reply.schema.as_mut().is_some_and(|s| cut_deep(s, SCHEMA_LEVELS));
        }
    }
    if cut {
        found.notes.push("A type is nested too deep; its inner parts are left out.".to_owned());
    }
    found
}

/// Run a reader on a thread with a large stack. Code that breaks the reader
/// costs that language's result, never the whole reading.
pub(crate) fn on_large_stack(work: impl FnOnce() -> Found + Send) -> Found {
    let done = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("api-reader".to_owned())
            .stack_size(STACK_BYTES)
            .spawn_scoped(scope, || {
                STACK_START.with(|start| start.set(stack_place()));
                cut_found(work())
            })
            .ok()
            .and_then(|handle| handle.join().ok())
    });
    done.unwrap_or_else(|| Found {
        notes: vec!["The code could not be read to the end.".to_owned()],
        truncated: true,
        ..Found::default()
    })
}

/// The folder of a file, without a slash at the end.
pub(crate) fn dir_of(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// A finished template in the form the core reads: a colon, or a star or plus
/// at the start of a segment, is text there and not the start of a parameter.
pub(crate) fn op_path(template: &str) -> String {
    let mut out = String::with_capacity(template.len() + 1);
    let mut depth = 0u32;
    let mut start = true;
    for c in template.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ':' if depth == 0 => out.push(':'),
            '*' | '+' if depth == 0 && start => out.push('\\'),
            _ => {}
        }
        out.push(c);
        start = c == '/';
    }
    out
}

/// Resolve . and .. in a path relative to the root. None above the root.
pub(crate) fn clean_path(path: &str) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                out.pop()?;
            }
            other => out.push(other),
        }
    }
    Some(out.join("/"))
}
