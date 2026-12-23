//! What `utoipa` and Salvo's `#[endpoint]` say about an operation in words.

use std::rc::Rc;

use serde_json::json;

use super::handler::Handler;
use super::schema::pairs;
use crate::langs::tokens::lex::{split, Dialect, Tok, K};
use crate::langs::tokens::out::{
    add_param, add_reply, body, empty, param, reply, status_code, unread, Login, JSON,
};
use crate::langs::tokens::syn::{Func, Program, Ty};
use crate::langs::tokens::types::ty;
use crate::model::{self, Op, Place, Reply, Scheme};

type Set = [(String, Rc<[Tok]>)];

fn get<'s>(set: &'s Set, key: &str) -> Option<&'s [Tok]> {
    set.iter().find(|(k, _)| k == key).map(|(_, v)| &**v)
}

fn text(set: &Set, key: &str) -> Option<String> {
    let t = get(set, key)?.first()?;
    t.text().or_else(|| t.id()).map(str::to_owned)
}

/// The type in `body = [Todo]`, `body = inline(Todo)` or `body(content = Todo)`.
fn type_in(toks: &[Tok]) -> Ty {
    match toks {
        [name, g] if name.is("inline") && g.group("(") => ty(Dialect::Rust, g.kids()),
        _ => {
            let mut set = Vec::new();
            pairs(toks, &mut set);
            match get(&set, "content") {
                Some(inner) => type_in(inner),
                None => ty(Dialect::Rust, toks),
            }
        }
    }
}

impl Handler<'_, '_> {
    /// Put what the attribute states over what was read from the code.
    pub fn stated(&mut self, op: &mut Op, set: &Set) {
        let file = self.l.file;
        if let Some(id) = text(set, "operation_id") {
            op.operation_id = Some(id);
        }
        for key in ["tag", "tags"] {
            for t in get(set, key).unwrap_or(&[]) {
                match t.k {
                    K::Str => op.tags.push(t.s.to_string()),
                    K::G => op
                        .tags
                        .extend(t.kids().iter().filter_map(Tok::text).map(str::to_owned)),
                    _ => {}
                }
            }
        }
        if let Some(s) = text(set, "summary") {
            op.summary = Some(s);
        }
        if let Some(s) = text(set, "description") {
            op.description = Some(s);
        }
        op.deprecated |= get(set, "deprecated").is_some();
        if let Some(of) = get(set, "request_body") {
            let mut inner = Vec::new();
            pairs(of, &mut inner);
            let mime = text(&inner, "content_type").unwrap_or_else(|| JSON.to_owned());
            let of = type_in(of);
            if !of.name.is_empty() {
                let schema = self.sink.schema(&of, file);
                op.request = body(&mime, schema);
            }
        }
        for key in ["params", "parameters"] {
            for part in split(get(set, key).unwrap_or(&[]), ",") {
                self.stated_param(op, part);
            }
        }
        let stated = get(set, "responses").map(|all| self.stated_replies(all));
        if let Some(all) = stated.filter(|a| !a.is_empty()) {
            op.replies = all;
        }
        // Salvo names the statuses its types may give.
        if let Some(codes) = get(set, "status_codes") {
            let codes: Vec<i64> = codes.iter().filter_map(|t| t.s.parse().ok()).collect();
            op.replies.retain(|r| r.status.is_none_or(|s| codes.contains(&s)));
            for code in &codes {
                if !op.replies.iter().any(|r| r.status == Some(*code)) {
                    let mut r = unread(Some(*code));
                    self.caught(&mut r);
                    add_reply(&mut op.replies, r);
                }
            }
        }
    }

    /// What Salvo's own document adds to a function with `#[endpoint]`: an
    /// error of its type may have any status, and a response it is handed may
    /// be filled with anything.
    pub fn by_salvo(&mut self, op: &mut Op, f: &Func) {
        if f.ret.as_ref().is_some_and(|t| t.find(&["StatusError"]).is_some()) {
            let word = || json!({"type": "string"});
            let error = json!({
                "type": "object",
                "properties": {
                    "code": {"type": "integer", "format": "uint16", "minimum": 0},
                    "name": word(),
                    "brief": word(),
                    "detail": word(),
                    "cause": word(),
                },
                "required": ["code", "name", "brief"],
            });
            let whole = model::object_schema(vec![("error".to_owned(), error)], vec!["error".to_owned()]);
            for status in ERRORS {
                add_reply(&mut op.replies, reply(*status, JSON, whole.clone()));
            }
        }
        if f.params.iter().any(|p| p.ty.is(&["Response"])) {
            op.replies.push(unread(None));
        }
    }

    /// `("id" = u32, Path, description = "..")` or a type with one per field.
    fn stated_param(&mut self, op: &mut Op, part: &[Tok]) {
        let file = self.l.file;
        let group = match part {
            [g] if g.group("(") => Some(g),
            _ => None,
        };
        let Some(g) = group else {
            let of = ty(Dialect::Rust, part);
            let decl = self.sink.p.decl(&of.name, file).cloned();
            let set = decl.map(|d| super::schema::Settings::from(&d.attrs, &["into_params"]));
            let place = set
                .as_ref()
                .and_then(|s| s.toks("parameter_in")?.first()?.id().map(str::to_owned));
            let place = place.as_deref().map_or(Place::Query, place_of);
            for one in self.sink.params_of(&of, place, file).unwrap_or_default() {
                add_param(&mut op.params, one);
            }
            return;
        };
        let parts = split(g.kids(), ",");
        let Some((first, rest)) = parts.split_first() else {
            return;
        };
        let Some(name) = first[0].text() else { return };
        let place = rest
            .iter()
            .find_map(|p| match p {
                [t] => t.id(),
                _ => None,
            })
            .map_or(Place::Path, place_of);
        let of = match first {
            [_, eq, of @ ..] if eq.is("=") => ty(Dialect::Rust, of),
            _ => Ty::new("String", Vec::new()),
        };
        let optional = of.is(&["Option"]);
        let schema = self.sink.schema(&of, file);
        let mut one = param(place, name, schema, !optional);
        let mut set = Vec::new();
        for p in rest {
            pairs(p, &mut set);
        }
        one.description = text(&set, "description");
        op.params.retain(|p| p.place != place || p.name != name);
        op.params.push(one);
    }

    fn stated_replies(&mut self, all: &[Tok]) -> Vec<Reply> {
        let file = self.l.file;
        let mut out = Vec::new();
        for part in split(all, ",") {
            let group = match part {
                [g] if g.group("(") => g.kids(),
                _ => {
                    // A type that lists its own replies.
                    let of = ty(Dialect::Rust, part);
                    out.extend(self.statuses_of(&of, None));
                    continue;
                }
            };
            let mut set = Vec::new();
            pairs(group, &mut set);
            let status = get(&set, "status").or_else(|| get(&set, "status_code"));
            let status = status.and_then(|t| {
                let last = t.last()?;
                last.s.parse().ok().or_else(|| status_code(&last.s))
            });
            let mime = text(&set, "content_type").unwrap_or_else(|| JSON.to_owned());
            let r = match get(&set, "body") {
                Some(of) if !of.is_empty() => {
                    let of = type_in(of);
                    let schema = self.sink.schema(&of, file);
                    let mime = if of.is(&["String", "str"]) && get(&set, "content_type").is_none() {
                        "text/plain".to_owned()
                    } else {
                        mime
                    };
                    Reply {
                        status,
                        ..reply(200, &mime, schema)
                    }
                }
                _ => Reply {
                    status,
                    ..empty(200)
                },
            };
            add_reply(&mut out, r);
        }
        out
    }
}

/// The statuses of Salvo's `StatusError`.
const ERRORS: &[i64] = &[
    400, 401, 402, 403, 404, 405, 406, 407, 408, 409, 410, 411, 412, 413, 414, 415, 416, 417, 418,
    421, 422, 423, 424, 426, 428, 429, 431, 451, 500, 501, 502, 503, 504, 505, 506, 507, 508, 510,
    511,
];

fn place_of(name: &str) -> Place {
    match name.to_ascii_lowercase().as_str() {
        "query" => Place::Query,
        "header" => Place::Header,
        "cookie" => Place::Cookie,
        _ => Place::Path,
    }
}

/// `security(("api_key" = []), ("bearer" = []))`: any of these.
pub(crate) fn security(p: &Program, set: &Set) -> Option<Login> {
    let mut ways = Vec::new();
    let mut optional = false;
    for part in split(get(set, "security")?, ",") {
        let kids = part.first().map_or(&[][..], Tok::kids);
        match kids.first().and_then(Tok::text) {
            Some(name) => ways.push(scheme(p, name)),
            None => optional = true,
        }
    }
    if ways.is_empty() {
        return Some(Login::No);
    }
    Some(if optional {
        Login::Optional(ways)
    } else {
        Login::Needs(ways)
    })
}

/// The scheme registered under this name.
fn scheme(p: &Program, name: &str) -> Scheme {
    for f in &p.funcs {
        if let Some(found) = scheme_in(&f.src, name) {
            return found;
        }
    }
    let lower = name.to_ascii_lowercase();
    if lower.contains("basic") {
        Scheme::Basic
    } else if lower.contains("key") {
        Scheme::Header(name.to_owned())
    } else {
        Scheme::Bearer
    }
}

fn scheme_in(toks: &[Tok], name: &str) -> Option<Scheme> {
    for (i, t) in toks.iter().enumerate() {
        if t.is("add_security_scheme") {
            let g = toks.get(i + 1).filter(|g| g.group("("))?;
            if g.kids().first().and_then(Tok::text) == Some(name) {
                let mut words = Vec::new();
                flat(&g.kids()[1..], &mut words);
                let has = |w: &str| words.iter().any(|t| t.is(w));
                let key = words.iter().find_map(|t| t.text()).unwrap_or(name);
                return Some(if has("ApiKey") {
                    if has("Cookie") {
                        Scheme::Cookie(key.to_owned())
                    } else if has("Query") {
                        Scheme::Query(key.to_owned())
                    } else {
                        Scheme::Header(key.to_owned())
                    }
                } else if has("Basic") {
                    Scheme::Basic
                } else {
                    Scheme::Bearer
                });
            }
        }
        if let Some(found) = scheme_in(t.kids(), name) {
            return Some(found);
        }
    }
    None
}

fn flat<'t>(toks: &'t [Tok], out: &mut Vec<&'t Tok>) {
    for t in toks {
        out.push(t);
        flat(t.kids(), out);
    }
}
