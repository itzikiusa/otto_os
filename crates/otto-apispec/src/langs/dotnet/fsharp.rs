//! Handlers put together from functions, as F#'s web frameworks do it.

use std::rc::Rc;

use crate::langs::oo::common::{register, Spot};
use crate::langs::oo::eval::{Args, CallIn, Frame, Sym, Val, Vm};
use crate::langs::oo::handler::{mime_named, untold, Reading, HTML};
use crate::langs::oo::ir::{Param, Type};
use crate::langs::oo::program::Scope;
use crate::langs::oo::routes::{text, Kept, Login, Origin, Web};
use crate::model::Place;

/// A piece of a handler or a group of routes.
pub(crate) const PART: &str = "fsharp.part";
/// What a handler calls to go on with the rest of its chain.
pub(crate) const NEXT: &str = "fsharp.next";
/// Kind of the note that a handler asks for a login.
const LOGIN: &str = "fsharp.login";

pub(crate) struct Part {
    pub name: String,
    pub args: Vec<Val>,
    pub ty: Option<Type>,
    pub file: String,
    pub line: u32,
}

impl Part {
    pub fn arg(&self, i: usize) -> Val {
        self.args.get(i).cloned().unwrap_or(Val::Unknown)
    }
}

pub(crate) fn plain(list: Vec<Val>) -> Args {
    list.into_iter().map(|v| (None, v)).collect()
}

/// Make a piece out of a call.
pub(crate) fn part(w: &mut Web<'_>, frame: &Frame, line: u32, name: &str, args: Vec<Val>) -> Val {
    let k = w.keep(Kept {
        text: Some(name.to_owned()),
        paths: vec![frame.file().to_string()],
        methods: vec![PART.to_owned()],
        vals: args,
        line,
        ..Kept::default()
    });
    Val::Host(PART, k)
}

/// The piece behind a value. A library's function that got no arguments is one
/// as well; `owner` says which name it then has.
pub(crate) fn view(
    w: &Web<'_>,
    val: &Val,
    owner: fn(&str, &str) -> Option<String>,
) -> Option<Part> {
    match val {
        Val::Host(PART, k) => {
            let k = &w.kept[*k];
            let mut args = k.vals.clone();
            let ty = match args.last() {
                Some(Val::Type(t)) => Some(t.clone()),
                _ => None,
            };
            if ty.is_some() {
                args.pop();
            }
            Some(Part {
                name: k.text.clone()?,
                args,
                ty,
                file: k.paths.first().cloned().unwrap_or_default(),
                line: k.line,
            })
        }
        Val::Sym(s) => Some(Part {
            name: owner(owner_of(s.recv.as_ref())?, &s.name)?,
            args: s.args.iter().map(|(_, v)| v.clone()).collect(),
            ty: s.types.first().cloned(),
            file: String::new(),
            line: s.line,
        }),
        _ => None,
    }
}

/// The module a library function is named with, or nothing.
pub(crate) fn owner_of(recv: Option<&Val>) -> Option<&str> {
    match recv {
        None => Some(""),
        Some(Val::Sym(m)) if !m.is_call => Some(&m.name),
        Some(_) => None,
    }
}

/// A call that still waits for arguments.
pub(crate) fn waiting(c: &CallIn<'_>) -> Val {
    Val::Sym(Rc::new(Sym {
        name: c.name.to_owned(),
        recv: c.recv.cloned(),
        args: c.args.clone(),
        types: c.types.to_vec(),
        is_call: true,
        line: c.line,
    }))
}

// ---- parameters in the path ----

/// A path such as `/orders/%i` as a template, with the type of each value.
/// `%i:id` names its value.
pub(crate) fn formatted(raw: &str) -> Vec<(String, Option<Slot>)> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            text.push(c);
            continue;
        }
        let Some(kind) = chars.next() else { break };
        let ty = match kind {
            'b' => "bool",
            'i' => "int",
            'd' => "long",
            'f' => "double",
            'O' => "Guid",
            'u' => "ulong",
            's' | 'c' => "String",
            other => {
                text.push(other);
                continue;
            }
        };
        let mut name = String::new();
        if chars.peek() == Some(&':') {
            chars.next();
            while let Some(c) = chars.next_if(|c| c.is_alphanumeric() || *c == '_') {
                name.push(c);
            }
        }
        out.push((std::mem::take(&mut text), Some(Slot { kind, ty, name })));
    }
    out.push((text, None));
    out
}

pub(crate) struct Slot {
    pub kind: char,
    pub ty: &'static str,
    /// Empty when the path does not name it.
    pub name: String,
}

/// Parameters a handler has for the framework, not for the path.
fn is_plumbing(p: &Param) -> bool {
    let ty = p.ty.as_ref().map(|t| t.simple());
    matches!(ty, Some("HttpFunc" | "HttpContext"))
        || matches!(
            p.name.trim_start_matches('_'),
            "next" | "ctx" | "context" | "httpContext" | "nxt" | "http"
        )
}

/// The names a function has for `count` values of the path. None when it takes
/// them as one tuple.
pub(crate) fn names_for(handler: &Val, count: usize) -> Option<Vec<String>> {
    let Val::Fn(f) = handler else {
        return (count == 1).then(Vec::new);
    };
    let params = f.params();
    let mut own = params.len();
    while own > 0 && (is_plumbing(&params[own - 1]) || own > count && params[own - 1].name == "_") {
        own -= 1;
    }
    if count > 1 && own < count {
        return None;
    }
    let named = |p: &Param| {
        let made = p.name == "_" || p.name.starts_with('$');
        if made {
            String::new()
        } else {
            p.name.clone()
        }
    };
    Some(params.iter().take(count).map(named).collect())
}

/// The template of a formatted path and its values: name and type of each.
pub(crate) fn slots(raw: &str, names: &[String]) -> (String, Vec<(String, &'static str)>) {
    let mut path = String::new();
    let mut found = Vec::new();
    for (text, slot) in formatted(raw) {
        path.push_str(&text);
        let Some(slot) = slot else { continue };
        let i = found.len();
        let name = if slot.name.is_empty() {
            let given = names.get(i).filter(|n| !n.is_empty()).cloned();
            given.unwrap_or_else(|| format!("{}{i}", slot.kind.to_ascii_lowercase()))
        } else {
            slot.name
        };
        path.push_str(&format!("{{{name}}}"));
        found.push((name, slot.ty));
    }
    (path, found)
}

/// Values of these types, handed over one by one or as one tuple.
pub(crate) fn values_for(handler: &Val, types: &[(String, &'static str)]) -> Args {
    let vals: Vec<Val> = types
        .iter()
        .map(|(_, t)| Val::Typed(Type::plain(t)))
        .collect();
    if names_for(handler, vals.len()).is_none() {
        return vec![(None, Val::List(vals))];
    }
    plain(vals)
}

// ---- running ----

/// Note that what runs now asks for a login.
pub(crate) fn need_login(w: &mut Web<'_>, scheme: Option<String>) {
    let login = match scheme {
        Some(name) => Login::Named {
            names: vec![name],
            optional: false,
        },
        None => Login::Need(Vec::new()),
    };
    w.keep(Kept {
        text: Some(LOGIN.to_owned()),
        login: Some(login),
        ..Kept::default()
    });
}

/// Read a handler by running `work`, and find whether it asked for a login.
pub(crate) fn collect(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    params: &[(String, &'static str)],
    work: impl FnOnce(&mut Web<'_>),
) -> (Reading, Option<Login>) {
    let before = vm.shallow.replace(true);
    let mut reading = Reading::new();
    for (name, ty) in params {
        reading.param(Place::Path, name, w.schemas.of(&Type::plain(ty)), true);
    }
    w.reads.push(reading);
    let from = w.kept.len();
    work(w);
    vm.shallow.set(before);
    let mut reading = w.reads.pop().unwrap_or_default();
    reading.finish(Some(200));
    let asks = w.kept[from..]
        .iter()
        .rev()
        .find(|k| k.text.as_deref() == Some(LOGIN));
    let login = asks.and_then(|k| k.login.clone());
    (reading, login)
}

/// Run a function that gets the request, and say so when nobody can tell what it
/// answers.
pub(crate) fn run_with(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, f: &Val, args: Vec<Val>) {
    let val = vm.give(w, frame, f, plain(args));
    let unclear = val.each().iter().any(|v| {
        matches!(v, Val::Unknown | Val::Typed(_)) || matches!(v, Val::Sym(s) if s.is_call)
    });
    if let Some(now) = w.now() {
        if unclear && !now.all_sent() {
            now.answer(untold(Some(200)));
        }
    }
}

/// Send text that is HTML, whatever it was made from.
pub(crate) fn send_html(w: &mut Web<'_>) {
    if let Some(now) = w.now() {
        now.send(200, HTML, text());
    }
}

/// The type a model is read as: stated, or that of the function's parameter.
pub(crate) fn model(vm: &Vm<'_>, stated: Option<Type>, f: &Val) -> Option<Type> {
    stated.filter(|t| t.name != "_").or_else(|| match f {
        Val::Fn(f) => {
            let ty = f.params().first()?.ty.as_ref()?;
            Some(vm.resolve(ty, &f.frame))
        }
        _ => None,
    })
}

/// What the `Content-Type` header is set to.
pub(crate) fn content_type(w: &mut Web<'_>, val: &Val) {
    let mime = val.word().and_then(|m| mime_named(&m));
    if let (Some(mime), Some(now)) = (mime, w.now()) {
        now.mime(&mime);
    }
}

/// Try each of several ways a request may take.
pub(crate) fn ways(w: &mut Web<'_>, list: &[Val], mut one: impl FnMut(&mut Web<'_>, &Val)) {
    if let Some(now) = w.now() {
        now.fork(true);
    }
    for val in list {
        one(w, val);
        if let Some(now) = w.now() {
            now.branch();
        }
    }
    if let Some(now) = w.now() {
        now.join(!list.is_empty());
    }
}

// ---- routes ----

/// A frame that stands in the file a piece was written in.
pub(crate) fn frame_in(vm: &Vm<'_>, frame: &Frame, file: &str) -> Frame {
    match vm.prog.unit(file) {
        Some(unit) => {
            let scope = Scope {
                unit: Rc::clone(unit),
                class: None,
            };
            Frame::new(scope, Vec::new())
        }
        None => frame.clone(),
    }
}

/// Where the routes of a value go: the application it is called on, or the only
/// one there is.
pub(crate) fn application(w: &mut Web<'_>, recv: Option<&Val>) -> usize {
    use super::minimal::{APP, NAME};
    if let Some(Val::Host(APP, id)) = recv {
        return *id;
    }
    let first = (0..w.nodes.len())
        .find(|i| w.nodes[*i].framework == NAME && w.nodes[*i].origin == Origin::Made);
    first.unwrap_or_else(|| w.node(NAME, Origin::Made))
}

/// Reads a handler for one method.
type ReadFor<'a> = dyn FnMut(&mut Web<'_>, &str) -> (Reading, Option<Login>) + 'a;

/// Add a route once for each method.
pub(crate) fn add(
    w: &mut Web<'_>,
    (frame, node, line): (&Frame, usize, u32),
    (methods, path): (&[String], &str),
    handler: &Val,
    read: &mut ReadFor<'_>,
) {
    for method in methods {
        let (reading, login) = read(w, method);
        let spot = Spot { frame, node, line };
        register(w, spot, (method, path), handler, reading, login);
    }
}

/// Routes that were written but never reached from an application.
pub(crate) fn leftovers(w: &mut Web<'_>) {
    let is_part = |k: &Kept| k.methods.first().is_some_and(|m| m == PART);
    let mut seen: Vec<(String, u32)> = Vec::new();
    for k in w.kept.iter().filter(|k| is_part(k) && k.flag) {
        seen.push((k.paths.first().cloned().unwrap_or_default(), k.line));
    }
    let mut lost: Vec<(String, u32, String)> = Vec::new();
    for k in w.kept.iter().filter(|k| is_part(k) && !k.flag) {
        let at = (k.paths.first().cloned().unwrap_or_default(), k.line);
        let path = k.vals.iter().find_map(|v| match v {
            Val::Str(s) => Some(s.clone()),
            _ => None,
        });
        let name = k.text.clone().unwrap_or_default();
        let is_route = name.starts_with("route") && name != "routeStartsWith";
        if let (true, Some(path), false) = (is_route, path, seen.contains(&at)) {
            lost.push((at.0, at.1, format!("{name} \"{path}\"")));
        }
    }
    for (file, line, text) in lost {
        w.need(
            &file,
            line,
            &text,
            "No application was found that uses this route.",
        );
    }
}

/// Note that a piece was found below an application.
pub(crate) fn reached(w: &mut Web<'_>, val: &Val) {
    if let Val::Host(PART, k) = val {
        w.kept[*k].flag = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_become_templates() {
        let (path, types) = slots("/a/%s/b/%i", &["name".to_owned()]);
        assert_eq!(path, "/a/{name}/b/{i1}");
        assert_eq!(
            types,
            [("name".to_owned(), "String"), ("i1".to_owned(), "int")]
        );
        assert_eq!(slots("/x/%O:id", &[]).0, "/x/{id}");
    }
}
