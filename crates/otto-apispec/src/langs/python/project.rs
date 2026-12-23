//! Modules of a Python repository and how they import each other.

use std::cell::Cell;
use std::rc::Rc;

use crate::ast::{self, Lang, Nd};
use crate::langs::script::value::Scope;
use crate::langs::script::{clean_path, dir_of, Sources};

/// What an import leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Target {
    File(String),
    /// A folder without an __init__.py.
    Folder(String),
    /// Something outside the repository, with its dotted name.
    Library(String),
}

pub(super) struct Module {
    pub id: usize,
    pub rel: String,
    pub root: Nd,
    pub scope: Rc<Scope>,
    pub started: Cell<bool>,
}

pub(super) struct Project {
    pub sources: Sources,
}

/// Names that belong to Python or a library also when a file is called that.
const OUTSIDE: &[&str] = &[
    "json",
    "typing",
    "types",
    "enum",
    "datetime",
    "uuid",
    "decimal",
    "http",
    "logging",
    "os",
    "sys",
    "re",
    "functools",
    "dataclasses",
    "collections",
    "abc",
    "asyncio",
    "time",
    "flask",
    "fastapi",
    "starlette",
    "django",
    "rest_framework",
    "aiohttp",
    "tornado",
    "sanic",
    "falcon",
    "bottle",
    "litestar",
    "ninja",
    "pyramid",
    "cornice",
    "pydantic",
    "marshmallow",
    "webargs",
    "flask_restful",
    "flask_restx",
    "flask_smorest",
    "sqlalchemy",
    "inspect",
    "importlib",
];

impl Project {
    pub fn new(sources: Sources) -> Self {
        Self { sources }
    }

    /// The file or folder a path without an ending stands for.
    pub fn at(&self, path: &str) -> Option<Target> {
        // A package goes before a module of the same name.
        let package = if path.is_empty() {
            "__init__.py".to_owned()
        } else {
            format!("{path}/__init__.py")
        };
        if self.sources.contains(&package) {
            return Some(Target::File(package));
        }
        let file = format!("{path}.py");
        if self.sources.contains(&file) {
            return Some(Target::File(file));
        }
        (!path.is_empty() && self.sources.is_dir(path)).then(|| Target::Folder(path.to_owned()))
    }

    /// Resolve a dotted name; level is the number of leading dots.
    pub fn resolve(&self, dotted: &str, level: usize, from: &str) -> Target {
        match self.found(dotted, level, from) {
            Target::File(rel) => match self.carried(&rel) {
                Some(name) => Target::Library(name),
                None => Target::File(rel),
            },
            other => other,
        }
    }

    /// The dotted name of a file in a copy of a library that a project carries
    /// along: acme/lib/cornice/service.py is cornice.service.
    pub fn carried(&self, rel: &str) -> Option<String> {
        let at = rel.find("/cornice/")?;
        if !self
            .sources
            .contains(&format!("{}/cornice/pyramidhook.py", &rel[..at]))
        {
            return None;
        }
        let name = rel[at + 1..]
            .trim_end_matches(".py")
            .trim_end_matches("/__init__");
        Some(name.replace('/', "."))
    }

    fn found(&self, dotted: &str, level: usize, from: &str) -> Target {
        let path = dotted.replace('.', "/");
        if level > 0 {
            let mut dir = dir_of(from).to_owned();
            for _ in 1..level {
                dir = dir_of(&dir).to_owned();
            }
            let full = clean_path(&format!("{dir}/{path}")).unwrap_or_default();
            return self
                .at(&full)
                .unwrap_or_else(|| Target::Library(format!(".{dotted}")));
        }
        let first = dotted.split('.').next().unwrap_or(dotted);
        let mut folder = None;
        let mut dir = dir_of(from);
        loop {
            for place in ["", "src/", "app/"] {
                // A folder named app is only a root for what is run inside it.
                if place == "app/" && !dir.is_empty() {
                    continue;
                }
                let full = if dir.is_empty() {
                    format!("{place}{path}")
                } else {
                    format!("{dir}/{place}{path}")
                };
                match self.at(&full) {
                    Some(Target::File(file)) => {
                        // A file next to the code does not hide a library.
                        let hidden = OUTSIDE.contains(&first) && first == dotted;
                        // from acme.core import urls in acme/core/__init__.py
                        let itself = file == from && !file.ends_with("__init__.py");
                        if !hidden && !itself {
                            return Target::File(file);
                        }
                    }
                    Some(found) if folder.is_none() && !OUTSIDE.contains(&first) => {
                        folder = Some(found);
                    }
                    _ => {}
                }
            }
            if dir.is_empty() {
                break;
            }
            dir = dir_of(dir);
        }
        folder.unwrap_or_else(|| Target::Library(dotted.to_owned()))
    }

    pub fn parse(&self, rel: &str, id: usize) -> Option<Module> {
        let text = self.sources.text(rel)?;
        let file = ast::parse(Lang::Python, text.to_owned(), rel, "", false)?;
        Some(Module {
            id,
            rel: rel.to_owned(),
            root: ast::root(&file),
            scope: Scope::new(None, id),
            started: Cell::new(false),
        })
    }
}
