//! Helpers of the readers' tests: read a few files and describe what was found
//! in short lines.

use serde_json::Value;

use crate::langs::{Found, LanguageReader, RepoFiles};
use crate::model::{is_unknown_schema, Auth, Op, Request, Scheme};
use crate::text::to_openapi_path;
use crate::ReadControl;

pub(crate) struct Api {
    pub found: Found,
}

fn read(reader: &dyn LanguageReader, files: &[(&str, &str)]) -> Api {
    let dir = tempfile::tempdir().expect("a folder for the test");
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("folders");
        std::fs::write(path, text).expect("a file");
    }
    let repo = RepoFiles::open(dir.path(), &ReadControl::default());
    assert!(reader.applies(&repo), "the reader takes these files");
    Api {
        found: reader.read(&repo),
    }
}

/// Read Java or Kotlin files.
pub(crate) fn java(files: &[(&str, &str)]) -> Api {
    read(&crate::langs::jvm::JvmReader, files)
}

/// Read C# or F# files.
pub(crate) fn dotnet(files: &[(&str, &str)]) -> Api {
    read(&crate::langs::dotnet::DotnetReader, files)
}

fn line(op: &Op) -> String {
    format!("{} {}", op.method, to_openapi_path(&op.path).0)
}

impl Api {
    /// Every operation as `GET /path/{id}`, sorted.
    pub fn lines(&self) -> Vec<String> {
        let mut out: Vec<String> = self.found.ops.iter().map(line).collect();
        out.sort();
        out
    }

    pub fn op(&self, name: &str) -> &Op {
        self.found
            .ops
            .iter()
            .find(|o| line(o) == name)
            .unwrap_or_else(|| panic!("no {name} in {:?}", self.lines()))
    }

    /// Where something could not be read.
    pub fn needs(&self) -> Vec<String> {
        let list = &self.found.needs_look;
        list.iter()
            .map(|n| format!("{}:{}", n.file, n.line))
            .collect()
    }

    /// Everything known of every operation, a line each, and what needs a look.
    pub fn told(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .found
            .ops
            .iter()
            .map(|op| {
                let mut told = format!("{} ({})", line(op), params(op).join(", "));
                let body = body(op);
                if body != "none" {
                    told.push_str(&format!(" < {body}"));
                }
                told.push_str(&format!(" > {}", statuses(op).join(", ")));
                let auth = auth(op);
                if auth != "none" {
                    told.push_str(&format!(" [{auth}]"));
                }
                told
            })
            .collect();
        out.sort();
        out.extend(self.needs().iter().map(|n| format!("look {n}")));
        out
    }

    /// A schema by its component name.
    pub fn schema(&self, name: &str) -> &Value {
        self.found
            .components
            .schemas
            .get(name)
            .unwrap_or_else(|| panic!("no schema {name}"))
    }
}

fn label(schema: &Value) -> String {
    if is_unknown_schema(schema) {
        return "?".to_owned();
    }
    if let Some(name) = schema.get("$ref").and_then(Value::as_str) {
        return name.rsplit('/').next().unwrap_or("").to_owned();
    }
    if schema.get("anyOf").is_some() {
        return "any-of".to_owned();
    }
    schema
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("any")
        .to_owned()
}

/// `query page integer`, with `!` when it is required.
pub(crate) fn params(op: &Op) -> Vec<String> {
    let mut out: Vec<String> = op
        .params
        .iter()
        .map(|p| {
            let must = if p.required { "!" } else { "" };
            format!("{} {} {}{must}", p.place.name(), p.name, label(&p.schema))
        })
        .collect();
    out.sort();
    out
}

pub(crate) fn body(op: &Op) -> String {
    match &op.request {
        Request::None => "none".to_owned(),
        Request::Unknown => "unknown".to_owned(),
        Request::Bodies { bodies, required } => {
            let list: Vec<String> = bodies
                .iter()
                .map(|b| format!("{} {}", b.mime, label(&b.schema)))
                .collect();
            format!("{}{}", list.join(" | "), if *required { "!" } else { "" })
        }
    }
}

/// `200 application/json Order`, `404 ?` for an unknown body, `204` for none.
pub(crate) fn statuses(op: &Op) -> Vec<String> {
    op.replies
        .iter()
        .map(|r| {
            let status = r.status.map_or("?".to_owned(), |s| s.to_string());
            match (&r.schema, r.unknown) {
                (Some(s), _) => {
                    format!("{status} {} {}", r.mime.as_deref().unwrap_or("-"), label(s))
                }
                (None, true) => format!("{status} ?"),
                (None, false) => status,
            }
        })
        .collect()
}

pub(crate) fn auth(op: &Op) -> String {
    match &op.auth {
        Auth::None => "none".to_owned(),
        Auth::Unknown => "unknown".to_owned(),
        Auth::Schemes { any_of, optional } => {
            let list: Vec<String> = any_of
                .iter()
                .flatten()
                .map(|s| match s {
                    Scheme::Bearer => "bearer".to_owned(),
                    Scheme::Basic => "basic".to_owned(),
                    Scheme::Header(n) => format!("header {n}"),
                    Scheme::Cookie(n) => format!("cookie {n}"),
                    Scheme::Query(n) => format!("query {n}"),
                })
                .collect();
            format!(
                "{}{}",
                if *optional { "optional " } else { "" },
                list.join("|")
            )
        }
    }
}
