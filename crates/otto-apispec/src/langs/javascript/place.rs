//! What code can tell from the address of a request. The operation that is
//! followed has a known path, so code that looks at the path can be decided.

use serde_json::json;

use super::interp::Js;
use super::ops::names_of;
use super::paths::{regex_template, Form};
use crate::ast::Nd;
use crate::langs::script::pattern::found;
use crate::langs::script::record::string_schema;
use crate::langs::script::value::Val;

/// Values put in the place of parameters. What holds for all of them holds for
/// the path itself.
const SAMPLES: &[&str] = &["0", "zq~w", "Q"];

/// Stands for a path that is not written in the code.
pub(super) const FOREIGN: &str = "/~elsewhere~";
/// Set while a server without a framework is followed.
pub(super) const PLAIN: &str = "%plain:server";

impl Js {
    /// Remember which paths are followed, in which kind of framework.
    pub fn set_place(&self, forms: &[Form], family: &'static str) {
        let mut names: Vec<String> = Vec::new();
        for form in forms {
            for name in names_of(&form.path) {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        let mut shared = self.shared.borrow_mut();
        // nextUrl leaves the base path of the application out.
        let base = shared
            .get("next:base")
            .and_then(Val::as_str)
            .unwrap_or_default();
        let paths = forms
            .iter()
            .map(|f| match f.path.strip_prefix(base.as_str()) {
                Some("") => Val::str("/"),
                Some(rest) if rest.starts_with('/') => Val::str(rest),
                _ => Val::str(&f.path),
            })
            .collect();
        shared.insert("local:%paths".to_owned(), Val::list(paths));
        shared.insert(
            "local:%names".to_owned(),
            Val::list(names.iter().map(Val::str).collect()),
        );
        shared.insert("local:%family".to_owned(), Val::str(family));
    }

    /// The framework whose handler is followed.
    pub fn family_now(&self) -> String {
        self.shared
            .borrow()
            .get("local:%family")
            .and_then(Val::as_str)
            .unwrap_or_default()
    }

    /// Names of the parameters in the path.
    pub fn path_names(&self) -> Vec<String> {
        let names = self.shared.borrow().get("local:%names").cloned();
        names
            .map(|n| n.items().iter().filter_map(Val::as_str).collect())
            .map(|mut names: Vec<String>| {
                // @koa/router only hands on groups that have a name.
                let koa = self.family_now() == "koa";
                names.retain(|n| !koa || !n.chars().all(|c| c.is_ascii_digit()));
                names
            })
            .unwrap_or_default()
    }

    /// Paths a request to the operation can have.
    fn sample_paths(&self) -> Vec<String> {
        let paths = self.shared.borrow().get("local:%paths").cloned();
        let mut out = Vec::new();
        for path in paths.map(|p| p.items()).unwrap_or_default() {
            let Some(path) = path.as_str() else { continue };
            for sample in SAMPLES {
                let mut made = path.clone();
                for name in names_of(&path) {
                    made = made.replace(&format!("{{{name}}}"), sample);
                }
                if !out.contains(&made) {
                    out.push(made);
                }
            }
        }
        out
    }

    /// The path is asked for something that other paths answer differently.
    fn path_open(&self) {
        self.shared
            .borrow_mut()
            .insert("local:%by_path".to_owned(), Val::Bool(true));
    }

    /// Whether the outcome of the last code hung on a path that is not known.
    pub fn take_path_open(&self) -> bool {
        self.shared.borrow_mut().remove("local:%by_path").is_some()
    }

    /// path === '/a' and the like.
    pub fn path_is(&self, other: &str) -> Option<bool> {
        let all = self.sample_paths();
        let same = all.iter().filter(|p| p.as_str() == other).count();
        if same == 0 && !all.is_empty() {
            return Some(false);
        }
        if same == all.len() && !all.is_empty() {
            return Some(true);
        }
        self.path_open();
        None
    }

    /// Whether the path is one that only the settings know.
    pub fn path_is_foreign(&self) -> Option<bool> {
        let paths = self.shared.borrow().get("local:%paths").cloned();
        let paths = paths.map(|p| p.items()).unwrap_or_default();
        if paths.is_empty() {
            return None;
        }
        Some(paths.iter().any(|p| p.as_str().as_deref() == Some(FOREIGN)))
    }

    /// A server that compares paths by itself asks for every path below one, or
    /// for those a regular expression fits. Both are routes with parameters.
    fn path_asked_below(&self, path: Option<String>, at: Option<&Nd>) {
        if !self.shared.borrow().contains_key(PLAIN) {
            return;
        }
        if let (Some(path), Some(nd)) = (path, at) {
            self.path_asked(&Val::str(path), nd.text(), &nd.f.rel, nd.line());
        }
    }

    /// A regular expression is tried on the path.
    pub fn path_fits(&self, pattern: &str, at: Option<&Nd>) -> Option<bool> {
        if self.shared.borrow().contains_key(PLAIN) {
            let own = regex_template(pattern);
            let paths = self
                .shared
                .borrow()
                .get("local:%paths")
                .map(|p| p.items())
                .unwrap_or_default();
            if own.is_some() && paths.iter().any(|p| p.as_str() == own) {
                return Some(true);
            }
            self.path_asked_below(own, at);
        }
        let all: Vec<Option<bool>> = self
            .sample_paths()
            .iter()
            .map(|p| found(pattern, p))
            .collect();
        match all.first() {
            Some(first) if first.is_some() && all.iter().all(|a| a == first) => *first,
            _ => {
                self.path_open();
                None
            }
        }
    }

    /// A method of the path as a text.
    pub fn path_method(&self, name: &str, args: &[Val], at: Option<&Nd>) -> Val {
        if let (Some(Val::Regex(rule)), "match" | "search") = (args.first(), name) {
            return match self.path_fits(rule, at) {
                Some(false) => Val::Null,
                Some(true) => Val::opaque(at),
                None => Js::boolean(),
            };
        }
        if let ("startsWith", Some(front)) = (name, args.first().and_then(Val::as_str)) {
            self.path_asked_below(
                Some(format!("{}/{{path}}", front.trim_end_matches('/'))),
                at,
            );
        }
        let done: Vec<Val> = self
            .sample_paths()
            .iter()
            .map(|p| self.builtin_method(&Val::str(p), name, args.to_vec(), at))
            .collect();
        if done.iter().any(Val::is_opaque) || done.is_empty() {
            self.path_open();
            return self.path_answer(name);
        }
        if let Some(val) = same(&done) {
            return val;
        }
        // The pieces that do not hang on a parameter are known.
        let lists: Vec<Vec<Val>> = done
            .iter()
            .filter(|d| matches!(d, Val::List(_)))
            .map(Val::items)
            .collect();
        if lists.len() == done.len() && lists.iter().all(|l| l.len() == lists[0].len()) {
            let pieces = (0..lists[0].len())
                .map(|i| {
                    let column: Vec<Val> = lists.iter().map(|l| l[i].clone()).collect();
                    same(&column).unwrap_or_else(|| Val::shaped(string_schema()))
                })
                .collect();
            return Val::list(pieces);
        }
        self.path_open();
        self.path_answer(name)
    }

    fn path_answer(&self, name: &str) -> Val {
        match name {
            "startsWith" | "endsWith" | "includes" => Js::boolean(),
            "split" => Val::shaped(json!({"type": "array", "items": {"type": "string"}})),
            "indexOf" | "lastIndexOf" => Val::shaped(json!({"type": "integer"})),
            _ => Val::shaped(string_schema()),
        }
    }
}

/// The value all of them have.
fn same(vals: &[Val]) -> Option<Val> {
    let first = vals.first()?;
    let json = first.to_json()?;
    vals.iter()
        .all(|v| v.to_json().as_ref() == Some(&json))
        .then(|| first.clone())
}
