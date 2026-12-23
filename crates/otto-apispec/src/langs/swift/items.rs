//! The declarations of a Swift file.

use std::rc::Rc;

use crate::langs::tokens::lex::{angle_len, lex, split, Dialect, Tok, K};
use crate::langs::tokens::parse::{attributes, block, expr, params_of};
use crate::langs::tokens::syn::{Attr, Field, Func, Global, Kind, Program, TypeDecl, Variant};
use crate::langs::tokens::types::{ty, ty_len};

const D: Dialect = Dialect::Swift;

/// Add everything a file declares to the program.
pub(crate) fn add_file(p: &mut Program, rel: &str, text: &str) {
    let lexed = lex(D, text);
    let file = p.add_file(rel, &lexed.toks);
    let mut items = Items {
        p,
        file,
        fields: Vec::new(),
        variants: Vec::new(),
    };
    items.list(&lexed.toks, None, 0);
}

struct Items<'p> {
    p: &'p mut Program,
    file: u32,
    /// Members of the type that is being read.
    fields: Vec<Field>,
    variants: Vec<Variant>,
}

const MODIFIERS: &[&str] = &[
    "public",
    "private",
    "fileprivate",
    "internal",
    "open",
    "package",
    "static",
    "final",
    "override",
    "mutating",
    "nonmutating",
    "convenience",
    "required",
    "lazy",
    "weak",
    "unowned",
    "dynamic",
    "optional",
    "indirect",
    "nonisolated",
    "isolated",
    "async",
    "distributed",
    "prefix",
    "postfix",
    "infix",
];

const DECLARES: &[&str] = &[
    "struct",
    "class",
    "actor",
    "enum",
    "protocol",
    "extension",
    "func",
    "init",
    "let",
    "var",
    "typealias",
    "associatedtype",
    "subscript",
    "deinit",
    "case",
    "import",
    "operator",
];

/// What stands before a declaration.
#[derive(Default)]
struct Head {
    attrs: Vec<Attr>,
    mods: Vec<Rc<str>>,
    doc: Option<Rc<str>>,
}

/// Where the statement or stored value that starts at `from` ends: at a line
/// that does not go on with it.
fn line_end(toks: &[Tok], from: usize) -> usize {
    let open = |t: &Tok| {
        t.k == K::P
            && [
                "=", ",", "+", "-", "*", "/", "&&", "||", "??", ":", "->", ".", "==", "!=", "<",
                "&",
            ]
            .contains(&&*t.s)
    };
    (from + 1..toks.len())
        .find(|i| {
            let t = &toks[*i];
            if t.is(";") {
                return true;
            }
            let starts = (t.k == K::Id && !t.is("else")) || t.is("@") || t.is("#");
            t.nl && starts && !open(&toks[*i - 1])
        })
        .unwrap_or(toks.len())
}

impl Items<'_> {
    fn list(&mut self, toks: &[Tok], owner: Option<&Rc<str>>, depth: u32) {
        if depth > 40 {
            return;
        }
        let mut i = 0;
        while i < toks.len() {
            if toks[i].is(";") || toks[i].is(",") {
                i += 1;
                continue;
            }
            let start = i;
            let mut head = Head {
                doc: toks[i].doc.clone(),
                ..Head::default()
            };
            let (attrs, used) = attributes(D, &toks[i..]);
            head.attrs = attrs;
            i += used;
            while let Some(word) = toks.get(i).and_then(Tok::id) {
                // `class func` is a static one.
                let next = toks.get(i + 1);
                let class = word == "class"
                    && next.is_some_and(|n| {
                        ["func", "var", "let", "override"].iter().any(|w| n.is(w))
                    });
                if !class && !MODIFIERS.contains(&word) {
                    break;
                }
                head.mods
                    .push(Rc::from(if class { "static" } else { word }));
                i += 1;
                // `private(set)`
                if toks.get(i).is_some_and(|g| g.group("(") && !g.nl) {
                    i += 1;
                }
                if head.doc.is_none() {
                    head.doc = toks.get(i).and_then(|t| t.doc.clone());
                }
            }
            let word = toks.get(i).and_then(Tok::id).unwrap_or("");
            let next = if DECLARES.contains(&word) {
                self.item(toks, i, head, owner, depth)
            } else if owner.is_none() && i < toks.len() {
                let end = line_end(toks, start);
                for x in block(D, self.file, &toks[start..end]) {
                    self.p.top.push((self.file, x));
                }
                end
            } else {
                i + 1
            };
            i = next.max(start + 1);
        }
    }

    fn item(
        &mut self,
        toks: &[Tok],
        i: usize,
        head: Head,
        owner: Option<&Rc<str>>,
        depth: u32,
    ) -> usize {
        match toks[i].id().unwrap_or("") {
            "import" | "operator" | "associatedtype" => line_end(toks, i),
            "func" | "init" | "subscript" | "deinit" => self.function(toks, i, head, owner),
            "let" | "var" => self.variable(toks, i, head, owner),
            "typealias" => self.alias(toks, i),
            "case" => self.cases(toks, i),
            _ => self.declared(toks, i, head, depth),
        }
    }

    fn alias(&mut self, toks: &[Tok], i: usize) -> usize {
        let end = line_end(toks, i);
        let part = &toks[i..end];
        if let (Some(name), Some(at)) = (
            part.get(1).and_then(Tok::id),
            part.iter().position(|t| t.is("=")),
        ) {
            let mut d = TypeDecl::new(name, Kind::Alias, self.file, toks[i].line);
            d.tuple = vec![ty(D, &part[at + 1..])];
            self.p.add_type(d);
        }
        end
    }

    /// A type with its members.
    fn declared(&mut self, toks: &[Tok], i: usize, head: Head, depth: u32) -> usize {
        let Some(open) = (i..toks.len()).find(|k| toks[*k].group("{")) else {
            return toks.len();
        };
        let word = toks[i].id().unwrap_or("");
        let kind = match word {
            "enum" => Kind::Enum,
            "protocol" | "extension" => Kind::Open,
            _ => Kind::Struct,
        };
        // `extension Outer.Inner` adds to the inner type.
        let mut j = i + 1;
        let mut name = "";
        while let Some(id) = toks.get(j).and_then(Tok::id) {
            name = id;
            j += 1;
            if !toks.get(j).is_some_and(|t| t.is(".")) {
                break;
            }
            j += 1;
        }
        let mut d = TypeDecl::new(name, kind, self.file, toks[i].line);
        if toks.get(j).is_some_and(|t| t.is("<")) {
            let len = angle_len(&toks[j..]).unwrap_or(1);
            d.generics = split(
                &toks[(j + 1).min(open)..(j + len - 1).clamp(j + 1, open)],
                ",",
            )
            .into_iter()
            .filter_map(|part| part.first()?.id().map(Rc::from))
            .collect();
            j += len;
        }
        if toks.get(j).is_some_and(|t| t.is(":")) {
            let end = (j..open).find(|k| toks[*k].is("where")).unwrap_or(open);
            d.supers = split(&toks[j + 1..end], ",")
                .into_iter()
                .map(|t| ty(D, t))
                .collect();
        }
        d.attrs = head.attrs;
        d.mods = head.mods;
        d.mods.push(Rc::from(word));
        d.doc = head.doc;
        d.src = Rc::from(toks[open].kids());
        let outer = (
            std::mem::take(&mut self.fields),
            std::mem::take(&mut self.variants),
        );
        self.list(toks[open].kids(), Some(&Rc::clone(&d.name)), depth + 1);
        d.fields = std::mem::replace(&mut self.fields, outer.0);
        d.variants = std::mem::replace(&mut self.variants, outer.1);
        self.p.add_type(d);
        open + 1
    }

    fn cases(&mut self, toks: &[Tok], i: usize) -> usize {
        let end = line_end(toks, i);
        for part in split(&toks[i + 1..end], ",") {
            let Some(name) = part.first().and_then(Tok::id) else {
                continue;
            };
            let values = part.get(1).filter(|g| g.group("("));
            let mut tuple = Vec::new();
            let mut fields = Vec::new();
            for p in values.map(|g| split(g.kids(), ",")).unwrap_or_default() {
                match p.iter().position(|t| t.is(":")) {
                    Some(at) => fields.push(Field {
                        name: Rc::from(p.first().and_then(Tok::id).unwrap_or("")),
                        ty: ty(D, &p[at + 1..]),
                        attrs: Vec::new(),
                        mods: Vec::new(),
                        doc: None,
                        default: None,
                    }),
                    None => tuple.push(ty(D, p)),
                }
            }
            let value = part
                .iter()
                .position(|t| t.is("="))
                .filter(|at| at + 1 < part.len())
                .map(|at| expr(D, self.file, &part[at + 1..]));
            self.variants.push(Variant {
                name: Rc::from(name),
                attrs: Vec::new(),
                tuple,
                fields,
                value,
            });
        }
        end
    }

    fn function(&mut self, toks: &[Tok], i: usize, head: Head, owner: Option<&Rc<str>>) -> usize {
        let word = toks[i].id().unwrap_or("");
        let mut j = i + 1;
        let name = match toks.get(j) {
            Some(t) if word == "func" => {
                j += 1;
                t.s.to_string()
            }
            _ => word.to_owned(),
        };
        // `init?` and type parameters
        while let Some(t) = toks.get(j) {
            if t.group("(") || t.group("{") {
                break;
            }
            j += if t.is("<") {
                angle_len(&toks[j..]).unwrap_or(1)
            } else {
                1
            };
        }
        let mut f = Func::new(D, self.file, toks[i].line, &name);
        f.owner = owner.cloned();
        f.attrs = head.attrs;
        f.doc = head.doc;
        if owner.is_some() && !head.mods.iter().any(|m| &**m == "static") {
            f.mods.push(Rc::from("self"));
        }
        f.mods.extend(head.mods);
        if let Some(g) = toks.get(j).filter(|g| g.group("(")) {
            f.params = params_of(D, self.file, g.kids());
            j += 1;
        }
        while toks
            .get(j)
            .is_some_and(|t| ["async", "throws", "rethrows"].iter().any(|w| t.is(w)))
        {
            j += 1;
            // `throws(MyError)`
            if toks.get(j).is_some_and(|g| g.group("(")) {
                j += 1;
            }
        }
        if toks.get(j).is_some_and(|t| t.is("->")) {
            let len = ty_len(D, &toks[j + 1..]);
            f.ret = Some(ty(D, &toks[j + 1..]));
            j += 1 + len;
        }
        if toks.get(j).is_some_and(|t| t.is("where")) {
            j = (j..toks.len())
                .find(|k| toks[*k].group("{") || (toks[*k].nl && *k > j && toks[*k].k == K::Id))
                .unwrap_or(toks.len());
        }
        if let Some(g) = toks.get(j).filter(|g| g.group("{")) {
            f.src = Rc::from(g.kids());
            j += 1;
        }
        self.p.add_func(f);
        j
    }

    /// A stored or computed value.
    fn variable(&mut self, toks: &[Tok], i: usize, head: Head, owner: Option<&Rc<str>>) -> usize {
        let Some(name) = toks.get(i + 1).and_then(Tok::id) else {
            // `let (a, b) = ..`
            let end = line_end(toks, i);
            if owner.is_none() {
                for x in block(D, self.file, &toks[i..end]) {
                    self.p.top.push((self.file, x));
                }
            }
            return end;
        };
        let fixed = head.mods.iter().any(|m| &**m == "static");
        let mut j = i + 2;
        let mut of = None;
        if toks.get(j).is_some_and(|t| t.is(":")) {
            let len = ty_len(D, &toks[j + 1..]);
            of = Some(ty(D, &toks[j + 1..]));
            j += 1 + len;
        }
        if let Some(g) = toks.get(j).filter(|g| g.group("{")) {
            // Computed when it is read.
            let mut f = Func::new(D, self.file, toks[i].line, name);
            f.owner = owner.cloned();
            f.ret = of;
            f.attrs = head.attrs;
            f.doc = head.doc;
            f.mods.push(Rc::from("get"));
            if owner.is_some() && !fixed {
                f.mods.push(Rc::from("self"));
            }
            let kids = g.kids();
            let getter = kids
                .iter()
                .position(|t| t.is("get"))
                .and_then(|at| kids[at + 1..].iter().take(3).find(|g| g.group("{")));
            let watched = kids
                .first()
                .is_some_and(|t| t.is("get") || t.is("set") || t.is("@"));
            f.src = match getter {
                Some(g) => Rc::from(g.kids()),
                None if watched => Rc::from(Vec::new()),
                None => Rc::from(kids),
            };
            self.p.add_func(f);
            return j + 1;
        }
        let end = line_end(toks, i);
        let value = toks
            .get(j)
            .filter(|t| t.is("=") && j + 1 < end)
            .map(|_| expr(D, self.file, &toks[j + 1..end]));
        if owner.is_none() || fixed {
            self.p.add_global(Global {
                name: Rc::from(name),
                owner: owner.cloned(),
                ty: of,
                value,
                file: self.file,
            });
        } else {
            self.fields.push(Field {
                name: Rc::from(name),
                ty: of.unwrap_or_default(),
                attrs: head.attrs,
                mods: head.mods,
                doc: head.doc,
                default: value,
            });
        }
        // `var x = 1 { didSet { .. } }`
        end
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
            "Sources/App/User.swift",
            r#"
import Vapor
let api = "v1"
/// A person.
final class User: Model, Content {
    static let schema = "users"
    @ID(key: .id) var id: UUID?
    @Field(key: "full_name")
    var name: String
    var short: String { String(name.prefix(3)) }
    init() { }
    init(id: UUID? = nil, name: String) { self.id = id }
    enum Role: String { case admin = "a", guest }
}
extension User {
    func rename(to new: String) async throws -> User where Int: Sendable { return self }
    class func make() -> User { User() }
}
configure(app)
    .again()
other()
"#,
        );
        let user = p.decl("User", 0).unwrap();
        assert_eq!(user.fields.len(), 2);
        assert_eq!(user.fields[1].attrs[0].name, "Field");
        assert_eq!(user.doc.as_deref(), Some("A person."));
        assert_eq!(p.decl("Role", 0).unwrap().variants.len(), 2);
        let rename = p.method("User", "rename").unwrap();
        assert_eq!(rename.ret.as_ref().unwrap().name, "User");
        assert!(rename.has("self") && !rename.src.is_empty());
        assert!(p.method("User", "make").unwrap().has("static"));
        assert!(p.method("User", "short").unwrap().has("get"));
        assert!(p.globals.contains_key("schema") && p.globals.contains_key("api"));
        assert_eq!(p.top.len(), 2);
    }
}
