//! The declarations of a Zig file.

use std::rc::Rc;

use crate::langs::tokens::lex::{lex, Dialect, Tok, K};
use crate::langs::tokens::parse::{expr, params_of};
use crate::langs::tokens::syn::{Field, Func, Global, Kind, Program, TypeDecl, Variant};
use crate::langs::tokens::types::ty;

const D: Dialect = Dialect::Zig;

/// Add everything a file declares to the program.
pub(crate) fn add_file(p: &mut Program, rel: &str, text: &str) {
    let lexed = lex(D, text);
    let file = p.add_file(rel, &lexed.toks);
    let stem = rel.strip_suffix(".zig").unwrap_or(rel).replace('/', ".");
    let mut items = Items {
        p,
        file,
        dir: rel.rsplit_once('/').map_or("", |(dir, _)| dir).to_owned(),
        fields: Vec::new(),
        variants: Vec::new(),
        choice: false,
    };
    if is_struct(&lexed.toks) {
        // The file itself is a type.
        let name: Rc<str> = Rc::from(stem.as_str());
        items.container(&name, "struct", &lexed.toks, 0);
    } else {
        items.list(&lexed.toks, None, 0);
    }
}

/// The word that marks a file as using a package.
pub(super) fn package(name: &str) -> String {
    format!("package:{name}")
}

struct Items<'p> {
    p: &'p mut Program,
    file: u32,
    /// Folder of the file.
    dir: String,
    /// Members of the type that is being read.
    fields: Vec<Field>,
    variants: Vec<Variant>,
    /// Whether that type is an enum or a union.
    choice: bool,
}

const MODIFIERS: &[&str] = &[
    "pub",
    "export",
    "extern",
    "inline",
    "noinline",
    "threadlocal",
];

/// Whether a file has fields or refers to itself as a type.
fn is_struct(toks: &[Tok]) -> bool {
    let mut start = true;
    for (i, t) in toks.iter().enumerate() {
        let next = toks.get(i + 1);
        let field = start && t.id().is_some() && next.is_some_and(|n| n.is(":"));
        if field || (t.is("@This") && next.is_some_and(|n| n.group("("))) {
            return true;
        }
        start = t.is(";") || t.is(",") || t.group("{");
    }
    false
}

/// `struct { .. }`, `packed struct(u8) { .. }`, `union(enum) { .. }`: the kind
/// and where the braces are.
fn container_at(toks: &[Tok], i: usize) -> Option<(&str, usize)> {
    let mut j = i;
    if toks
        .get(j)
        .is_some_and(|t| t.is("packed") || t.is("extern"))
    {
        j += 1;
    }
    let word = toks.get(j)?.id()?;
    if !matches!(word, "struct" | "enum" | "union" | "opaque") {
        return None;
    }
    j += 1;
    if toks.get(j).is_some_and(|g| g.group("(")) {
        j += 1;
    }
    toks.get(j).filter(|g| g.group("{")).map(|_| (word, j))
}

fn with_kids(t: &Tok, kids: Vec<Tok>) -> Tok {
    Tok {
        sub: Some(Rc::from(kids)),
        ..t.clone()
    }
}

fn word(t: &Tok, name: &Rc<str>) -> Tok {
    Tok {
        k: K::Id,
        s: Rc::clone(name),
        sub: None,
        ..t.clone()
    }
}

/// The names a type gives itself: `const Self = @This();`.
fn aliases(toks: &[Tok]) -> Vec<Rc<str>> {
    let mut out = Vec::new();
    for i in 0..toks.len().saturating_sub(3) {
        let named = toks[i].is("const") && toks[i + 2].is("=") && toks[i + 3].is("@This");
        if named {
            out.push(Rc::clone(&toks[i + 1].s));
        }
    }
    out
}

/// Put the name of the type wherever the type refers to itself.
fn own_name(toks: &[Tok], from: &[Rc<str>], to: &Rc<str>) -> Vec<Tok> {
    let mut out = Vec::with_capacity(toks.len());
    let mut i = 0;
    while i < toks.len() {
        let t = &toks[i];
        if t.is("@This") {
            out.push(word(t, to));
            i += 1 + usize::from(toks.get(i + 1).is_some_and(|g| g.group("(")));
            continue;
        }
        // A type inside may use the same word for itself.
        let inner = t.k == K::G
            && !aliases(t.kids()).is_empty()
            && (i.saturating_sub(2)..i)
                .any(|k| container_at(toks, k).is_some_and(|(_, at)| at == i));
        if inner {
            out.push(t.clone());
        } else if t.k == K::G {
            out.push(with_kids(t, own_name(t.kids(), from, to)));
        } else if t.k == K::Id && from.contains(&t.s) {
            out.push(word(t, to));
        } else {
            out.push(t.clone());
        }
        i += 1;
    }
    out
}

/// Where a declaration without braces ends.
fn line_end(toks: &[Tok], from: usize) -> usize {
    (from..toks.len())
        .find(|k| toks[*k].is(";"))
        .unwrap_or(toks.len())
}

/// `createUser` as `CreateUser`.
fn camel(name: &str) -> String {
    let mut out = String::new();
    let mut up = true;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(if up { c.to_ascii_uppercase() } else { c });
        }
        up = !c.is_ascii_alphanumeric();
    }
    out
}

impl Items<'_> {
    fn list(&mut self, toks: &[Tok], owner: Option<&Rc<str>>, depth: u32) {
        if depth > 40 {
            return;
        }
        let mut i = 0;
        while i < toks.len() {
            let mut doc = toks[i].doc.clone();
            let mut j = i;
            let mut public = false;
            while toks
                .get(j)
                .and_then(Tok::id)
                .is_some_and(|w| MODIFIERS.contains(&w))
            {
                public |= toks[j].is("pub");
                j += 1;
                // `extern "c"`
                if toks.get(j).is_some_and(|t| t.k == K::Str) {
                    j += 1;
                }
            }
            let Some(t) = toks.get(j) else { break };
            doc = doc.or_else(|| t.doc.clone());
            let next = toks.get(j + 1);
            let end = match t.id() {
                Some("fn") => self.function(toks, j, doc, public, owner, depth),
                Some("const" | "var") => self.value(toks, j, doc, owner, depth),
                Some("test") => {
                    let open = (j..toks.len()).find(|k| toks[*k].group("{"));
                    open.map_or(toks.len(), |k| k + 1)
                }
                Some("comptime") if next.is_some_and(|n| n.group("{")) => j + 2,
                Some("usingnamespace") => line_end(toks, j) + 1,
                Some(name) if owner.is_some() => self.member(toks, j, name, doc, depth),
                _ => j + 1,
            };
            i = end.max(i + 1);
        }
    }

    /// A field, or a case of an enum or union.
    fn member(
        &mut self,
        toks: &[Tok],
        i: usize,
        name: &str,
        doc: Option<Rc<str>>,
        depth: u32,
    ) -> usize {
        let end = (i..toks.len())
            .find(|k| toks[*k].is(",") || toks[*k].is(";"))
            .unwrap_or(toks.len());
        let part = &toks[i + 1..end];
        let eq = part.iter().position(|t| t.is("="));
        let value = eq
            .filter(|at| at + 1 < part.len())
            .map(|at| expr(D, self.file, &self.anonymous(&part[at + 1..], name, depth)));
        let declared = part.first().filter(|t| t.is(":")).map(|_| {
            ty(
                D,
                &self.anonymous(&part[1..eq.unwrap_or(part.len())], name, depth),
            )
        });
        if self.choice {
            self.variants.push(Variant {
                name: Rc::from(name),
                attrs: Vec::new(),
                tuple: declared.into_iter().filter(|t| !t.is(&["void"])).collect(),
                fields: Vec::new(),
                value,
            });
        } else if let Some(ty) = declared {
            self.fields.push(Field {
                name: Rc::from(name),
                ty,
                attrs: Vec::new(),
                mods: Vec::new(),
                doc,
                default: value,
            });
        }
        end + 1
    }

    /// A type with its members.
    fn container(&mut self, name: &Rc<str>, kind: &str, toks: &[Tok], depth: u32) {
        let line = toks.first().map_or(1, |t| t.line);
        let shape = match kind {
            "enum" | "union" => Kind::Enum,
            _ => Kind::Struct,
        };
        let toks = own_name(toks, &aliases(toks), name);
        let outer = (
            std::mem::take(&mut self.fields),
            std::mem::take(&mut self.variants),
            std::mem::replace(&mut self.choice, shape == Kind::Enum),
        );
        self.list(&toks, Some(name), depth + 1);
        let mut d = TypeDecl::new(name, shape, self.file, line);
        d.fields = std::mem::replace(&mut self.fields, outer.0);
        d.variants = std::mem::replace(&mut self.variants, outer.1);
        self.choice = outer.2;
        d.mods.push(Rc::from(kind));
        d.src = Rc::from(toks);
        self.p.add_type(d);
    }

    /// The same code with every type that has no name declared under one.
    fn anonymous(&mut self, toks: &[Tok], hint: &str, depth: u32) -> Vec<Tok> {
        let mut out: Vec<Tok> = Vec::with_capacity(toks.len());
        if depth > 40 {
            return toks.to_vec();
        }
        let mut i = 0;
        while i < toks.len() {
            let t = &toks[i];
            if let Some((kind, at)) = container_at(toks, i) {
                // `const H = struct { .. };` has a name after all.
                let name = match &out[..] {
                    [.., c, n, e] if (c.is("const") || c.is("var")) && e.is("=") => Rc::clone(&n.s),
                    _ => self.fresh(hint),
                };
                self.container(&name, kind, toks[at].kids(), depth + 1);
                out.push(word(t, &name));
                i = at + 1;
                continue;
            }
            if t.k == K::G {
                let kids = self.anonymous(t.kids(), hint, depth + 1);
                out.push(with_kids(t, kids));
            } else {
                out.push(t.clone());
            }
            i += 1;
        }
        out
    }

    fn fresh(&self, hint: &str) -> Rc<str> {
        let base = format!("{}Data", camel(hint));
        let mut name = base.clone();
        let mut n = 2;
        while self.p.types.contains_key(name.as_str()) {
            name = format!("{base}{n}");
            n += 1;
        }
        Rc::from(name.as_str())
    }

    fn function(
        &mut self,
        toks: &[Tok],
        i: usize,
        doc: Option<Rc<str>>,
        public: bool,
        owner: Option<&Rc<str>>,
        depth: u32,
    ) -> usize {
        let Some(name) = toks.get(i + 1).and_then(Tok::id) else {
            return i + 1;
        };
        let Some(params) = toks.get(i + 2).filter(|g| g.group("(")) else {
            return i + 2;
        };
        let from = i + 3;
        let mut end = from;
        while let Some(t) = toks.get(end) {
            let inner = end > from
                && (toks[end - 1].is("error")
                    || (from..end).any(|k| container_at(toks, k).is_some_and(|(_, at)| at == end)));
            if t.is(";") || (t.group("{") && !inner) {
                break;
            }
            end += 1;
        }
        let mut f = Func::new(D, self.file, toks[i].line, name);
        f.owner = owner.cloned();
        f.doc = doc;
        let given = self.anonymous(params.kids(), name, depth);
        f.params = params_of(D, self.file, &given);
        let mut ret = Vec::new();
        let mut k = from;
        while k < end {
            // `callconv(.C)` and the like
            if ["callconv", "align", "linksection"]
                .iter()
                .any(|w| toks[k].is(w))
            {
                k += 2;
                continue;
            }
            ret.push(toks[k].clone());
            k += 1;
        }
        f.ret = Some(ty(D, &self.anonymous(&ret, name, depth)));
        let own = f.params.first().is_some_and(|p| {
            p.name() == "self" || owner.is_some_and(|o| p.ty.path == **o || p.ty.name == **o)
        });
        if own && owner.is_some() {
            f.mods.push(Rc::from("self"));
        }
        if public {
            f.mods.push(Rc::from("pub"));
        }
        if let Some(g) = toks.get(end).filter(|g| g.group("{")) {
            f.src = Rc::from(self.anonymous(g.kids(), name, depth));
        }
        self.p.add_func(f);
        end + 1
    }

    /// `const name: T = value;`
    fn value(
        &mut self,
        toks: &[Tok],
        i: usize,
        doc: Option<Rc<str>>,
        owner: Option<&Rc<str>>,
        depth: u32,
    ) -> usize {
        let end = line_end(toks, i);
        let Some(name) = toks.get(i + 1).filter(|t| t.k == K::Id) else {
            return end + 1;
        };
        let part = &toks[(i + 2).min(end)..end];
        let eq = part.iter().position(|t| t.is("="));
        let declared = part.first().filter(|t| t.is(":")).map(|_| {
            ty(
                D,
                &self.anonymous(&part[1..eq.unwrap_or(part.len())], &name.s, depth),
            )
        });
        let value = eq.map_or(&[][..], |at| &part[at + 1..]);
        if let Some((kind, at)) = container_at(value, 0) {
            if at + 1 == value.len() {
                self.container(&name.s, kind, value[at].kids(), depth + 1);
                self.describe(&name.s, doc);
                return end + 1;
            }
        }
        if declared.is_none() && toks[i].is("const") {
            if let Some(path) = self.path(value) {
                self.p.import(self.file, &name.s, path);
                return end + 1;
            }
        }
        if value.first().is_some_and(|t| t.is("error")) && value.len() == 2 {
            return end + 1;
        }
        let value = self.anonymous(value, &name.s, depth);
        self.p.add_global(Global {
            name: Rc::clone(&name.s),
            owner: owner.cloned(),
            ty: declared,
            value: (!value.is_empty()).then(|| expr(D, self.file, &value)),
            file: self.file,
        });
        end + 1
    }

    /// Documentation stands before the name, not the braces.
    fn describe(&mut self, name: &Rc<str>, doc: Option<Rc<str>>) {
        let last = self.p.types.get_mut(name).and_then(|all| all.last_mut());
        if let (Some(d), Some(doc)) = (last.and_then(Rc::get_mut), doc) {
            d.doc = Some(doc);
        }
    }

    /// `@import("users.zig").User` and `users.User` as what they stand for.
    fn path(&mut self, value: &[Tok]) -> Option<Vec<Rc<str>>> {
        let (mut parts, mut i) = match value {
            [t, g, ..] if t.is("@import") && g.group("(") => {
                (self.imported(g.kids().first()?.text()?), 2)
            }
            [t, ..] if t.k == K::Id => {
                let word = !t.s.starts_with('@')
                    && !matches!(
                        &*t.s,
                        "undefined" | "null" | "true" | "false" | "try" | "comptime"
                    );
                if !word {
                    return None;
                }
                (self.p.expand(self.file, &[Rc::clone(&t.s)]), 1)
            }
            _ => return None,
        };
        while i < value.len() {
            let name = value
                .get(i + 1)
                .filter(|t| value[i].is(".") && t.k == K::Id)?;
            parts.push(Rc::clone(&name.s));
            i += 2;
        }
        Some(parts)
    }

    /// A file is written as one name with dots, from the root of the project.
    fn imported(&mut self, target: &str) -> Vec<Rc<str>> {
        let Some(stem) = target.strip_suffix(".zig") else {
            if let Some(f) = self.p.files.get_mut(self.file as usize) {
                f.words.insert(Rc::from(package(target).as_str()));
            }
            return vec![Rc::from(target)];
        };
        let mut dirs: Vec<&str> = self.dir.split('/').filter(|d| !d.is_empty()).collect();
        for part in stem.split('/') {
            match part {
                "." | "" => {}
                ".." => {
                    dirs.pop();
                }
                part => dirs.push(part),
            }
        }
        vec![Rc::from(dirs.join(".").as_str())]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_of_a_file() {
        let mut p = Program::default();
        add_file(
            &mut p,
            "src/api/users.zig",
            r#"
const std = @import("std");
const httpz = @import("httpz");
const models = @import("../models.zig");
const User = models.User;
pub const prefix = "/v1";
/// A new user.
const Create = struct {
    const Self = @This();
    name: []const u8,
    age: ?u32 = null,
    kind: enum { admin, guest } = .guest,
    pub fn ok(self: *const Self) bool { return self.name.len > 0; }
};
pub fn list(req: *httpz.Request, res: *httpz.Response) !void {
    const H = struct { fn run() void {} };
    H.run();
}
fn make(a: u8) callconv(.C) !struct { id: u32 } { return .{ .id = a }; }
test "x" { }
"#,
        );
        assert_eq!(&*p.expand(0, &[Rc::from("models")])[0], "src.models");
        assert_eq!(p.expand(0, &[Rc::from("User")]).len(), 2);
        assert!(p.uses(0, &["package:httpz"]));
        let create = p.decl("Create", 0).unwrap();
        assert_eq!(create.fields.len(), 3);
        assert_eq!(create.doc.as_deref(), Some("A new user."));
        assert_eq!(create.fields[2].ty.name, "KindData");
        assert_eq!(p.decl("KindData", 0).unwrap().variants.len(), 2);
        let ok = p.method("Create", "ok").unwrap();
        assert!(ok.has("self") && ok.has("pub"));
        assert!(p.method("H", "run").is_some());
        let make = p.func(None, "make", 0).unwrap();
        assert_eq!(make.ret.as_ref().unwrap().args[0].name, "MakeData");
        assert!(p.globals.contains_key("prefix"));
    }

    #[test]
    fn a_file_that_is_a_type() {
        let mut p = Program::default();
        add_file(
            &mut p,
            "src/stop.zig",
            "const zap = @import(\"zap\");\npath: []const u8,\npub const Self = @This();\npub fn init(path: []const u8) Self { return .{ .path = path }; }\npub fn get(_: *Self, r: zap.Request) !void {}\n",
        );
        let d = p.decl("src.stop", 0).unwrap();
        assert_eq!(d.fields.len(), 1);
        assert_eq!(p.methods("src.stop").count(), 2);
        assert!(p.method("src.stop", "get").unwrap().has("self"));
    }
}
