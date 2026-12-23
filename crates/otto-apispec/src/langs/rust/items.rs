//! The declarations of a Rust file.

use std::rc::Rc;

use crate::langs::tokens::lex::{angle_len, lex, show, split, Dialect, Tok, K};
use crate::langs::tokens::parse::{attributes, expr, from_crate, params_of};
use crate::langs::tokens::syn::{Attr, Field, Func, Global, Kind, Program, Ty, TypeDecl, Variant};
use crate::langs::tokens::types::{ty, ty_len};

const D: Dialect = Dialect::Rust;

/// Add everything a file declares to the program.
pub(crate) fn add_file(p: &mut Program, rel: &str, text: &str) {
    let toks = lex(D, text).toks;
    let file = p.add_file(rel, &toks);
    let mut items = Items {
        p,
        file,
        globs: Vec::new(),
    };
    items.list(&toks, &Around::default(), 0);
    let globs = std::mem::take(&mut items.globs);
    for module in &globs {
        for name in known_names(module) {
            // What the file declares or names itself goes first.
            let own = p.named(name).any(|f| f.file == file);
            if !own && !p.imported(file, name) {
                let mut path = module.clone();
                path.push(Rc::from(*name));
                p.import(file, name, path);
            }
        }
    }
}

/// Take the names a `Cargo.toml` gives its crate for names of the program.
pub(crate) fn add_crate(p: &mut Program, rel: &str, manifest: &str) {
    let folder = rel.trim_end_matches("Cargo.toml");
    let mut part = "";
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            part = line;
        } else if let ("[package]" | "[lib]", Some((key, value))) = (part, line.split_once('=')) {
            let value = value.trim().trim_matches(['"', '\'']);
            if key.trim() == "name" && !value.is_empty() {
                p.add_home(value, &format!("{folder}src"));
            }
        }
    }
}

/// What the items of a block belong to.
#[derive(Default, Clone)]
struct Around {
    owner: Option<Rc<str>>,
    /// The trait an `impl` is for.
    of: Option<String>,
}

struct Items<'p> {
    p: &'p mut Program,
    file: u32,
    /// Modules of which every name is taken in.
    globs: Vec<Vec<Rc<str>>>,
}

/// The names that count in the modules of the frameworks that are usually taken
/// in as a whole.
fn known_names(module: &[Rc<str>]) -> &'static [&'static str] {
    let path: Vec<&str> = module.iter().map(|m| &**m).collect();
    match path[..] {
        ["actix_web" | "ntex", "web"] => &[
            "scope", "resource", "route", "method", "to", "redirect", "get", "post", "put",
            "patch", "delete", "head", "trace",
        ],
        ["actix_web" | "ntex"] => &["web", "guard", "App", "HttpServer", "Scope", "Resource"],
        ["axum"] => &["routing", "Router"],
        _ => &[],
    }
}

/// The parts of an item before its name.
struct Head {
    attrs: Vec<Attr>,
    mods: Vec<Rc<str>>,
    doc: Option<Rc<str>>,
}

fn next_group(toks: &[Tok], from: usize, open: &str) -> Option<usize> {
    (from..toks.len()).find(|i| toks[*i].group(open))
}

/// The end of an item: after its `;` or its braces.
fn item_end(toks: &[Tok], from: usize) -> usize {
    (from..toks.len())
        .find(|i| toks[*i].is(";") || toks[*i].group("{"))
        .map_or(toks.len(), |i| i + 1)
}

fn semicolon(toks: &[Tok], from: usize) -> usize {
    (from..toks.len())
        .find(|i| toks[*i].is(";"))
        .unwrap_or(toks.len())
}

/// Names of the type parameters in `<..>`.
fn generics(toks: &[Tok]) -> Vec<Rc<str>> {
    split(toks, ",")
        .into_iter()
        .filter(|part| !part[0].is("const"))
        .filter_map(|part| part[0].id())
        .filter(|id| !id.starts_with('\''))
        .map(Rc::from)
        .collect()
}

fn angles(toks: &[Tok], i: usize) -> (Vec<Rc<str>>, usize) {
    match toks.get(i..).and_then(angle_len) {
        Some(len) if toks[i].is("<") => (generics(&toks[i + 1..i + len - 1]), i + len),
        _ => (Vec::new(), i),
    }
}

/// Attributes, with those behind `cfg_attr` taken as given.
fn all_attributes(toks: &[Tok]) -> (Vec<Attr>, usize) {
    let (attrs, used) = attributes(D, toks);
    let mut out = Vec::new();
    for a in attrs {
        if a.last() != "cfg_attr" {
            out.push(a);
            continue;
        }
        for part in split(&a.args, ",").into_iter().skip(1) {
            let args = part.iter().find(|t| t.k == K::G);
            if let Some(name) = part[0].id() {
                out.push(Attr {
                    name: name.to_owned(),
                    args: Rc::from(args.map_or(&[][..], Tok::kids)),
                    line: a.line,
                });
            }
        }
    }
    (out, used)
}

fn only_for_tests(attrs: &[Attr]) -> bool {
    attrs.iter().any(|a| {
        (a.last() == "cfg" && show(&a.args).trim() == "test")
            || matches!(a.last(), "test" | "rstest" | "bench")
    })
}

fn modifiers(toks: &[Tok], mut i: usize, head: &mut Head) -> usize {
    while let Some(t) = toks.get(i) {
        let next = toks.get(i + 1);
        let skip = match t.id() {
            Some("pub") => {
                head.mods.push(Rc::from("pub"));
                1 + usize::from(next.is_some_and(|n| n.group("(")))
            }
            Some("async") => {
                head.mods.push(Rc::from("async"));
                1
            }
            Some("unsafe" | "default") => 1,
            Some("const")
                if next.is_some_and(|n| {
                    ["fn", "async", "unsafe", "extern"].iter().any(|w| n.is(w))
                }) =>
            {
                1
            }
            Some("extern") if next.is_some_and(|n| n.k == K::Str) => 2,
            _ => return i,
        };
        i += skip;
    }
    i
}

fn fields(toks: &[Tok]) -> Vec<Field> {
    let mut out = Vec::new();
    for part in split(toks, ",") {
        let (attrs, used) = all_attributes(part);
        let mut head = Head {
            attrs,
            mods: Vec::new(),
            doc: None,
        };
        let at = modifiers(part, used, &mut head);
        let Some(name) = part.get(at).and_then(Tok::id) else {
            continue;
        };
        if !part.get(at + 1).is_some_and(|t| t.is(":")) {
            continue;
        }
        out.push(Field {
            name: Rc::from(name),
            ty: ty(D, &part[at + 2..]),
            attrs: head.attrs,
            mods: head.mods,
            doc: part[..=at].iter().find_map(|t| t.doc.clone()),
            default: None,
        });
    }
    out
}

fn unnamed(toks: &[Tok]) -> Vec<Ty> {
    split(toks, ",")
        .into_iter()
        .map(|part| {
            let (attrs, used) = all_attributes(part);
            let mut head = Head {
                attrs,
                mods: Vec::new(),
                doc: None,
            };
            let at = modifiers(part, used, &mut head);
            ty(D, &part[at..])
        })
        .collect()
}

impl Items<'_> {
    fn list(&mut self, toks: &[Tok], around: &Around, depth: u32) {
        if depth > 40 {
            return;
        }
        let mut i = 0;
        while i < toks.len() {
            // `#![..]` speaks about the file.
            if toks[i].is("#") && toks.get(i + 1).is_some_and(|t| t.is("!")) {
                i += 3;
                continue;
            }
            let start = i;
            let (attrs, used) = all_attributes(&toks[i..]);
            i += used;
            let mut head = Head {
                attrs,
                mods: Vec::new(),
                doc: None,
            };
            i = modifiers(toks, i, &mut head);
            if i >= toks.len() {
                break;
            }
            head.doc = toks[start..=i].iter().find_map(|t| t.doc.clone());
            if only_for_tests(&head.attrs) {
                i = item_end(toks, i);
                continue;
            }
            i = self.item(toks, i, head, around, depth).max(i + 1);
        }
    }

    /// Read the item at `i` and give where the next one starts.
    fn item(&mut self, toks: &[Tok], i: usize, head: Head, around: &Around, depth: u32) -> usize {
        let word = toks[i].id().unwrap_or("");
        match word {
            "fn" => self.function(toks, i, head, around),
            "struct" | "union" => self.structure(toks, i, head),
            "enum" => self.enumeration(toks, i, head),
            "trait" => self.open(toks, i, head, depth),
            "impl" => self.implementation(toks, i, head, depth),
            "mod" => self.module(toks, i, head, depth),
            "use" => {
                let end = semicolon(toks, i);
                self.import(&toks[i + 1..end], &[]);
                end + 1
            }
            "type" => self.alias(toks, i, head, around),
            "const" | "static" => {
                let end = semicolon(toks, i);
                self.constant(&toks[i + 1..end], around);
                end + 1
            }
            "lazy_static" => {
                let end = next_group(toks, i, "{").unwrap_or(toks.len());
                if let Some(g) = toks.get(end) {
                    self.list(g.kids(), around, depth + 1);
                }
                end + 1
            }
            _ if toks.get(i + 1).is_some_and(|t| t.is("!") || t.is("::")) => {
                // A macro: up to its group.
                let end = (i..toks.len())
                    .find(|i| toks[*i].k == K::G)
                    .unwrap_or(toks.len());
                end + 1
            }
            _ => i + 1,
        }
    }

    fn function(&mut self, toks: &[Tok], i: usize, head: Head, around: &Around) -> usize {
        let Some(name) = toks.get(i + 1).and_then(Tok::id) else {
            return i + 1;
        };
        let mut f = Func::new(D, self.file, toks[i].line, name);
        f.owner.clone_from(&around.owner);
        f.attrs = head.attrs;
        f.mods = head.mods;
        f.doc = head.doc;
        if let Some(of) = &around.of {
            f.mods.push(Rc::from(format!("of:{of}")));
        }
        let (gens, at) = angles(toks, i + 2);
        f.generics = gens;
        let Some(params) = next_group(toks, at, "(") else {
            return i + 2;
        };
        let kids = toks[params].kids();
        let first = split(kids, ",").first().map_or(0, |part| {
            let own = part.iter().take(4).any(|t| t.is("self"));
            if own {
                part.len() + 1
            } else {
                0
            }
        });
        if first > 0 {
            f.mods.push(Rc::from("self"));
        }
        f.params = params_of(D, self.file, &kids[first.min(kids.len())..]);
        let end = item_end(toks, params + 1);
        if toks.get(params + 1).is_some_and(|t| t.is("->")) {
            f.ret = Some(ty(D, &toks[params + 2..end]));
        }
        if let Some(body) = toks.get(end - 1).filter(|t| t.group("{")) {
            f.src = Rc::from(body.kids());
        }
        self.p.add_func(f);
        end
    }

    fn structure(&mut self, toks: &[Tok], i: usize, head: Head) -> usize {
        let Some(name) = toks.get(i + 1).and_then(Tok::id) else {
            return i + 1;
        };
        let mut d = TypeDecl::new(name, Kind::Struct, self.file, toks[i].line);
        d.attrs = head.attrs;
        d.doc = head.doc;
        let (gens, at) = angles(toks, i + 2);
        d.generics = gens;
        let end = item_end(toks, at);
        if let Some(g) = toks.get(at).filter(|g| g.group("(")) {
            d.tuple = unnamed(g.kids());
            d.src = Rc::from(g.kids());
        } else if let Some(g) = toks.get(end - 1).filter(|g| g.group("{")) {
            d.fields = fields(g.kids());
            d.src = Rc::from(g.kids());
        }
        self.p.add_type(d);
        end
    }

    fn enumeration(&mut self, toks: &[Tok], i: usize, head: Head) -> usize {
        let Some(name) = toks.get(i + 1).and_then(Tok::id) else {
            return i + 1;
        };
        let mut d = TypeDecl::new(name, Kind::Enum, self.file, toks[i].line);
        d.attrs = head.attrs;
        d.doc = head.doc;
        let (gens, at) = angles(toks, i + 2);
        d.generics = gens;
        let end = item_end(toks, at);
        if let Some(g) = toks.get(end - 1).filter(|g| g.group("{")) {
            d.src = Rc::from(g.kids());
            for part in split(g.kids(), ",") {
                let (attrs, used) = all_attributes(part);
                let Some(name) = part.get(used).and_then(Tok::id) else {
                    continue;
                };
                let mut v = Variant {
                    name: Rc::from(name),
                    attrs,
                    tuple: Vec::new(),
                    fields: Vec::new(),
                    value: None,
                };
                match part.get(used + 1) {
                    Some(g) if g.group("(") => v.tuple = unnamed(g.kids()),
                    Some(g) if g.group("{") => v.fields = fields(g.kids()),
                    Some(t) if t.is("=") => v.value = Some(expr(D, self.file, &part[used + 2..])),
                    _ => {}
                }
                d.variants.push(v);
            }
        }
        self.p.add_type(d);
        end
    }

    fn open(&mut self, toks: &[Tok], i: usize, head: Head, depth: u32) -> usize {
        let Some(name) = toks.get(i + 1).and_then(Tok::id) else {
            return i + 1;
        };
        let mut d = TypeDecl::new(name, Kind::Open, self.file, toks[i].line);
        d.attrs = head.attrs;
        d.doc = head.doc;
        let (_, at) = angles(toks, i + 2);
        let end = item_end(toks, at);
        if toks.get(at).is_some_and(|t| t.is(":")) {
            d.supers = split(&toks[at + 1..end - 1], "+")
                .into_iter()
                .map(|t| ty(D, t))
                .collect();
        }
        d.mods.push(Rc::from("trait"));
        let around = Around {
            owner: Some(Rc::clone(&d.name)),
            of: None,
        };
        let body = toks.get(end - 1).filter(|g| g.group("{")).cloned();
        self.p.add_type(d);
        if let Some(g) = body {
            self.list(g.kids(), &around, depth + 1);
        }
        end
    }

    fn implementation(&mut self, toks: &[Tok], i: usize, head: Head, depth: u32) -> usize {
        let end = item_end(toks, i);
        let Some(body) = toks.get(end - 1).filter(|g| g.group("{")) else {
            return end;
        };
        let (_, mut at) = angles(toks, i + 1);
        if toks.get(at).is_some_and(|t| t.is("!")) {
            return end;
        }
        let mut of = ty(D, &toks[at..end - 1]);
        at += ty_len(D, &toks[at..end - 1]);
        let mut supers = Vec::new();
        if toks.get(at).is_some_and(|t| t.is("for")) {
            let target = ty(D, &toks[at + 1..end - 1]);
            supers.push(std::mem::replace(&mut of, target));
        }
        if of.name.is_empty() {
            return end;
        }
        let mut d = TypeDecl::new(&of.name, Kind::Open, self.file, toks[i].line);
        d.attrs = head.attrs;
        d.doc = head.doc;
        d.mods.push(Rc::from("impl"));
        let around = Around {
            owner: Some(Rc::clone(&d.name)),
            of: supers.first().map(|t: &Ty| t.name.clone()),
        };
        d.supers = supers;
        self.p.add_type(d);
        self.list(body.kids(), &around, depth + 1);
        end
    }

    fn module(&mut self, toks: &[Tok], i: usize, head: Head, depth: u32) -> usize {
        let end = item_end(toks, i);
        let (Some(name), Some(body)) = (
            toks.get(i + 1).and_then(Tok::id),
            toks.get(end - 1).filter(|g| g.group("{")),
        ) else {
            return end;
        };
        self.p.add_module(name);
        // An attribute may give every route in it a prefix.
        if head.attrs.iter().any(|a| a.last() == "scope") {
            let mut d = TypeDecl::new(name, Kind::Open, self.file, toks[i].line);
            d.attrs = head.attrs;
            d.mods.push(Rc::from("module"));
            self.p.add_type(d);
        }
        let around = Around {
            owner: Some(Rc::from(name)),
            of: None,
        };
        self.list(body.kids(), &around, depth + 1);
        end
    }

    fn alias(&mut self, toks: &[Tok], i: usize, head: Head, around: &Around) -> usize {
        let end = semicolon(toks, i);
        let Some(name) = toks.get(i + 1).and_then(Tok::id) else {
            return end + 1;
        };
        let (gens, at) = angles(toks, i + 2);
        // A type inside an `impl` only has meaning there.
        if around.of.is_none() && toks.get(at).is_some_and(|t| t.is("=")) {
            let mut d = TypeDecl::new(name, Kind::Alias, self.file, toks[i].line);
            d.generics = gens;
            d.doc = head.doc;
            d.tuple = vec![ty(D, &toks[at + 1..end])];
            self.p.add_type(d);
        }
        end + 1
    }

    fn constant(&mut self, toks: &[Tok], around: &Around) {
        let at = toks
            .iter()
            .take_while(|t| t.is("ref") || t.is("mut"))
            .count();
        let Some(name) = toks.get(at).and_then(Tok::id) else {
            return;
        };
        let equals = toks.iter().position(|t| t.is("=")).unwrap_or(toks.len());
        let typed = toks.get(at + 1).is_some_and(|t| t.is(":"));
        self.p.add_global(Global {
            name: Rc::from(name),
            owner: around.owner.clone(),
            ty: typed.then(|| ty(D, &toks[(at + 2).min(equals)..equals])),
            value: (equals + 1 < toks.len()).then(|| expr(D, self.file, &toks[equals + 1..])),
            file: self.file,
        });
    }

    /// `a::{b, c as d, e::{self, f}}`
    fn import(&mut self, toks: &[Tok], outer: &[Rc<str>]) {
        let mut path = outer.to_vec();
        for (i, t) in toks.iter().enumerate() {
            if t.group("{") {
                for part in split(t.kids(), ",") {
                    self.import(part, &path);
                }
                return;
            }
            if t.is("as") {
                if let Some(name) = toks.get(i + 1).and_then(Tok::id) {
                    self.bind(name, path);
                }
                return;
            }
            match t.id() {
                Some("self") if !path.is_empty() => {}
                Some(_) => path.push(Rc::clone(&t.s)),
                None if t.is("*") => {
                    self.globs.push(path);
                    return;
                }
                None => {}
            }
        }
        if let Some(last) = path.last().cloned() {
            self.bind(&last, path);
        }
    }

    fn bind(&mut self, name: &str, path: Vec<Rc<str>>) {
        if path.len() > 1 && name != "_" {
            self.p.import(self.file, name, from_crate(path));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(src: &str) -> Program {
        let mut p = Program::default();
        add_file(&mut p, "src/a.rs", src);
        p
    }

    #[test]
    fn functions_know_their_owner_and_trait() {
        let p = program(
            "impl<T: Clone> Shop<T> { pub async fn sell(&self, id: u32) -> Result<(), E> { x() } }
             impl IntoResponse for Error { fn into_response(self) -> Response { y() } }
             #[cfg(test)] mod tests { fn hidden() {} }
             mod inner { #[get(\"/x\")] pub fn seen() {} }",
        );
        let sell = p.method("Shop", "sell").expect("sell");
        assert!(sell.has("self") && sell.has("async"));
        assert_eq!(sell.params.len(), 1);
        assert_eq!(
            sell.ret.as_ref().map(Ty::show).as_deref(),
            Some("Result<(),E>")
        );
        let reply = p.method("Error", "into_response").expect("into_response");
        assert!(reply.has("of:IntoResponse"));
        assert!(p.is_a("Error", &["IntoResponse"]));
        assert!(p.named("hidden").next().is_none());
        let seen = p.named("seen").next().expect("seen");
        assert_eq!(seen.owner.as_deref(), Some("inner"));
        assert_eq!(seen.attrs[0].name, "get");
    }

    #[test]
    fn types_with_attributes_and_docs() {
        let p = program(
            "/// A thing.
             #[derive(Serialize)]
             pub struct Thing<T> { /// Its id.
               #[serde(rename = \"ID\")] pub id: T, tags: Vec<String> }
             enum Kind { #[default] A, B(u32), C { x: bool }, D = 4 }
             type Ids = Vec<u32>;
             const PREFIX: &str = \"/api\";",
        );
        let d = p.decl("Thing", 0).expect("Thing");
        assert_eq!(d.doc.as_deref(), Some("A thing."));
        assert_eq!(d.generics.len(), 1);
        assert_eq!(d.fields.len(), 2);
        assert_eq!(d.fields[0].attrs[0].name, "serde");
        let kind = p.decl("Kind", 0).expect("Kind");
        assert_eq!(kind.variants.len(), 4);
        assert_eq!(kind.variants[1].tuple.len(), 1);
        assert!(kind.variants[3].value.is_some());
        assert_eq!(p.decl("Ids", 0).map(|d| d.kind), Some(Kind::Alias));
        assert!(p.global(None, "PREFIX", 0).is_some());
    }

    #[test]
    fn imports_lead_to_the_module() {
        let mut p = Program::default();
        add_file(&mut p, "src/users.rs", "pub fn router() {}");
        add_file(&mut p, "src/orders.rs", "pub fn router() {}");
        add_file(
            &mut p,
            "src/main.rs",
            "use crate::{orders::{self as o, router}, users::router as people};",
        );
        let find = |name: &str| {
            let parts: Vec<Rc<str>> = name.split('.').map(Rc::from).collect();
            let full = p.expand(2, &parts);
            p.find(&full, 2).map(|f| p.rel(f.file).to_owned())
        };
        assert_eq!(find("router").as_deref(), Some("src/orders.rs"));
        assert_eq!(find("people").as_deref(), Some("src/users.rs"));
        assert_eq!(find("o.router").as_deref(), Some("src/orders.rs"));
    }
}
