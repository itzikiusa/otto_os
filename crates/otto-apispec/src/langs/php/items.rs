//! The declarations of a PHP file.

use std::rc::Rc;

use crate::langs::tokens::lex::{lex, split, Dialect, Tok, K};
use crate::langs::tokens::parse::{attributes, block, expr, params_of};
use crate::langs::tokens::syn::{Attr, Field, Func, Global, Kind, Program, Ty, TypeDecl, Variant};
use crate::langs::tokens::types::ty;

const D: Dialect = Dialect::Php;

const MODIFIERS: &[&str] = &[
    "public",
    "private",
    "protected",
    "static",
    "abstract",
    "final",
    "readonly",
    "var",
];

pub(super) fn add_file(p: &mut Program, rel: &str, text: &str) -> u32 {
    let toks = lex(D, text).toks;
    let file = p.add_file(rel, &toks);
    let mut r = Reader { p, file };
    r.list(&toks, 0);
    file
}

/// What stands before a declaration.
#[derive(Default)]
struct Head {
    attrs: Vec<Attr>,
    mods: Vec<Rc<str>>,
    doc: Option<Rc<str>>,
}

struct Reader<'p> {
    p: &'p mut Program,
    file: u32,
}

/// `App\Http\Controllers` in parts.
fn parts(name: &str) -> Vec<Rc<str>> {
    name.split('\\')
        .filter(|p| !p.is_empty())
        .map(Rc::from)
        .collect()
}

/// The token behind the next semicolon.
fn statement_end(toks: &[Tok], from: usize) -> usize {
    (from..toks.len())
        .find(|i| toks[*i].is(";"))
        .map_or(toks.len(), |i| i + 1)
}

fn head(toks: &[Tok], from: usize) -> (Head, usize) {
    let mut head = Head {
        doc: toks.get(from).and_then(|t| t.doc.clone()),
        ..Head::default()
    };
    let (attrs, used) = attributes(D, &toks[from..]);
    head.attrs = attrs;
    let mut i = from + used;
    while let Some(word) = toks.get(i).and_then(Tok::id) {
        if head.doc.is_none() {
            head.doc = toks[i].doc.clone();
        }
        if !MODIFIERS.contains(&word) {
            break;
        }
        head.mods.push(Rc::from(word));
        i += 1;
    }
    (head, i)
}

impl Reader<'_> {
    /// The statements and declarations of a file or a namespace.
    fn list(&mut self, toks: &[Tok], depth: u32) {
        let mut i = 0;
        let mut plain = 0;
        while i < toks.len() {
            let (head, at) = head(toks, i);
            let word = toks.get(at).and_then(Tok::id).unwrap_or("");
            let named = toks.get(at + 1).is_some_and(|t| t.id().is_some());
            let declares = match word {
                "class" | "interface" | "trait" | "enum" | "namespace" | "use" => named,
                "function" => named || toks.get(at + 1).is_some_and(|t| t.is("&")),
                "const" => named,
                _ => false,
            };
            if !declares || depth > 20 {
                i = statement(toks, i);
                continue;
            }
            self.run(&toks[plain..i]);
            i = match word {
                "namespace" => match toks.get(at + 2).filter(|g| g.group("{")) {
                    Some(g) => {
                        self.list(g.kids(), depth + 1);
                        at + 3
                    }
                    None => statement_end(toks, at),
                },
                "use" => {
                    let end = statement_end(toks, at);
                    self.imports(&toks[at + 1..end]);
                    end
                }
                "function" => self.function(toks, at, head, None),
                "const" => self.constants(toks, at, None),
                _ => self.declared(toks, at, head),
            };
            i = i.max(at + 1).min(toks.len());
            plain = i;
        }
        self.run(&toks[plain..]);
    }

    /// Statements that run when the file is loaded.
    fn run(&mut self, toks: &[Tok]) {
        for x in block(D, self.file, toks) {
            self.p.top.push((self.file, x));
        }
    }

    /// `use A\B, A\C as D, A\{E, F as G};`
    fn imports(&mut self, toks: &[Tok]) {
        let toks = match toks.first() {
            Some(t) if t.is("function") || t.is("const") => &toks[1..],
            _ => toks,
        };
        for part in split(toks, ",") {
            let Some(name) = part.first().and_then(Tok::id) else {
                continue;
            };
            if let Some(g) = part.iter().find(|g| g.group("{")) {
                for inner in split(g.kids(), ",") {
                    if let Some(own) = inner.first().and_then(Tok::id) {
                        let mut full = parts(name);
                        full.extend(parts(own));
                        self.import(full, inner);
                    }
                }
                continue;
            }
            self.import(parts(name), part);
        }
    }

    fn import(&mut self, full: Vec<Rc<str>>, toks: &[Tok]) {
        let alias = toks
            .iter()
            .position(|t| t.is("as"))
            .and_then(|at| toks.get(at + 1)?.id())
            .map(Rc::from)
            .or_else(|| full.last().cloned());
        if let Some(alias) = alias {
            self.p.import(self.file, &alias, full);
        }
    }

    fn declared(&mut self, toks: &[Tok], i: usize, head: Head) -> usize {
        let Some(open) = (i..toks.len()).find(|k| toks[*k].group("{")) else {
            return toks.len();
        };
        let word = toks[i].id().unwrap_or("");
        let kind = match word {
            "enum" => Kind::Enum,
            "interface" => Kind::Open,
            _ => Kind::Struct,
        };
        let name = toks[i + 1].id().unwrap_or("");
        let mut d = TypeDecl::new(name, kind, self.file, toks[i].line);
        let owner = Rc::clone(&d.name);
        for t in &toks[i + 2..open] {
            let of = t.id().filter(|w| !matches!(*w, "extends" | "implements"));
            if let Some(name) = of.filter(|w| !matches!(*w, "string" | "int")) {
                d.supers.push(named(name));
            }
        }
        d.attrs = head.attrs;
        d.mods = head.mods;
        d.mods.push(Rc::from(word));
        d.doc = head.doc;
        d.src = Rc::from(toks[open].kids());
        self.members(toks[open].kids(), &owner, &mut d);
        self.p.add_type(d);
        open + 1
    }

    fn members(&mut self, toks: &[Tok], owner: &Rc<str>, d: &mut TypeDecl) {
        let mut i = 0;
        while i < toks.len() {
            let (head, at) = head(toks, i);
            let next = match toks.get(at).and_then(Tok::id).unwrap_or("") {
                // The methods of a trait become those of the class.
                "use" => {
                    let end = (at..toks.len())
                        .find(|k| toks[*k].is(";") || toks[*k].group("{"))
                        .unwrap_or(toks.len());
                    let names = toks[at + 1..end].iter().filter_map(Tok::id);
                    d.supers.extend(names.map(named));
                    end + 1
                }
                "case" => {
                    let end = statement_end(toks, at);
                    self.case(&toks[at + 1..end], head, d);
                    end
                }
                "const" => self.constants(toks, at, Some(owner)),
                "function" => {
                    let from = self.p.funcs.len();
                    let end = self.function(toks, at, head, Some(owner));
                    if let Some(f) = self.p.funcs.get(from).filter(|f| &*f.name == "__construct") {
                        let given = toks[at..end].iter().find(|g| g.group("("));
                        d.fields.extend(promoted(f, given.map_or(&[], Tok::kids)));
                    }
                    end
                }
                _ => self.property(toks, at, head, owner, d),
            };
            i = next.max(i + 1);
        }
    }

    fn case(&mut self, toks: &[Tok], head: Head, d: &mut TypeDecl) {
        let Some(name) = toks.first().and_then(Tok::id) else {
            return;
        };
        let end = toks.iter().position(|t| t.is(";")).unwrap_or(toks.len());
        let value = (toks.get(1).is_some_and(|t| t.is("=")) && end > 2)
            .then(|| expr(D, self.file, &toks[2..end]));
        d.variants.push(Variant {
            name: Rc::from(name),
            attrs: head.attrs,
            tuple: Vec::new(),
            fields: Vec::new(),
            value,
        });
    }

    fn constants(&mut self, toks: &[Tok], i: usize, owner: Option<&Rc<str>>) -> usize {
        let end = statement_end(toks, i);
        let last = if toks[end - 1].is(";") { end - 1 } else { end };
        for part in split(&toks[(i + 1).min(last)..last], ",") {
            let Some(at) = part.iter().position(|t| t.is("=")) else {
                continue;
            };
            let name = at.checked_sub(1).and_then(|n| part[n].id());
            if let Some(name) = name.filter(|_| at + 1 < part.len()) {
                self.p.add_global(Global {
                    name: Rc::from(name),
                    owner: owner.cloned(),
                    ty: None,
                    value: Some(expr(D, self.file, &part[at + 1..])),
                    file: self.file,
                });
            }
        }
        end
    }

    /// `?User $user = null;`
    fn property(
        &mut self,
        toks: &[Tok],
        i: usize,
        head: Head,
        owner: &Rc<str>,
        d: &mut TypeDecl,
    ) -> usize {
        let end = statement_end(toks, i);
        let part = &toks[i.min(end)..end];
        let Some(at) = part
            .iter()
            .position(|t| t.id().is_some_and(|w| w.starts_with('$')))
        else {
            return end;
        };
        let value = part.get(at + 1).filter(|t| t.is("=")).map(|_| {
            let last = part.len() - usize::from(part[part.len() - 1].is(";"));
            expr(D, self.file, &part[(at + 2).min(last)..last])
        });
        let of = ty(D, &part[..at]);
        let name = part[at].id().unwrap_or("");
        if head.mods.iter().any(|m| &**m == "static") {
            self.p.add_global(Global {
                name: Rc::from(name),
                owner: Some(Rc::clone(owner)),
                ty: Some(of.clone()),
                value: value.clone(),
                file: self.file,
            });
        }
        d.fields.push(Field {
            name: Rc::from(name.trim_start_matches('$')),
            ty: documented(&of, head.doc.as_deref()),
            attrs: head.attrs,
            mods: head.mods,
            doc: head.doc,
            default: value,
        });
        // A property with hooks ends with a brace.
        match (i..end).find(|k| toks[*k].group("{")) {
            Some(hooks) => hooks + 1,
            None => end,
        }
    }

    fn function(&mut self, toks: &[Tok], i: usize, head: Head, owner: Option<&Rc<str>>) -> usize {
        let mut j = i + 1;
        if toks.get(j).is_some_and(|t| t.is("&")) {
            j += 1;
        }
        let name = toks.get(j).and_then(Tok::id).unwrap_or("");
        let mut f = Func::new(D, self.file, toks[i].line, name);
        j += 1;
        f.owner = owner.cloned();
        if owner.is_some() && !head.mods.iter().any(|m| &**m == "static") {
            f.mods.push(Rc::from("self"));
        }
        f.mods.extend(head.mods);
        f.attrs = head.attrs;
        f.doc = head.doc;
        if let Some(g) = toks.get(j).filter(|g| g.group("(")) {
            f.params = params_of(D, self.file, g.kids());
            j += 1;
        }
        let end = (j..toks.len())
            .find(|k| toks[*k].group("{") || toks[*k].is(";"))
            .unwrap_or(toks.len());
        if toks.get(j).is_some_and(|t| t.is(":")) && j + 1 < end {
            f.ret = Some(ty(D, &toks[j + 1..end]));
        }
        let given = f.doc.as_deref().and_then(|d| d.split("@return").nth(1));
        if given.is_some() {
            let ret = told(&f.ret.take().unwrap_or_default(), given);
            f.ret = Some(ret).filter(|t| !t.name.is_empty());
        }
        if let Some(g) = toks.get(end).filter(|g| g.group("{")) {
            f.src = Rc::from(g.kids());
        }
        self.p.add_func(f);
        (end + 1).min(toks.len())
    }
}

/// The token behind one statement; a block ends it as well.
fn statement(toks: &[Tok], from: usize) -> usize {
    for i in from..toks.len() {
        let t = &toks[i];
        if t.is(";") {
            return i + 1;
        }
        let goes_on = toks.get(i + 1).is_some_and(|n| {
            (n.k == K::P && !n.is("#"))
                || (n.k == K::G && !n.nl)
                || n.is("else")
                || n.is("elseif")
                || n.is("catch")
                || n.is("finally")
        });
        if t.group("{") && !goes_on {
            return i + 1;
        }
    }
    toks.len()
}

fn named(name: &str) -> Ty {
    let mut ty = Ty::new(name.rsplit('\\').next().unwrap_or(name), Vec::new());
    ty.path = name.trim_start_matches('\\').replace('\\', ".");
    ty
}

/// Parameters of a constructor that are properties at the same time.
fn promoted(f: &Func, toks: &[Tok]) -> Vec<Field> {
    let given = split(toks, ",");
    let mods = |name: &str| {
        let part = given.iter().find(|part| part.iter().any(|t| t.is(name)));
        part.into_iter()
            .flat_map(|part| part.iter())
            .filter_map(Tok::id)
            .filter(|w| MODIFIERS.contains(w))
            .map(Rc::from)
            .collect()
    };
    f.params
        .iter()
        .filter(|p| p.label.is_some())
        .map(|p| Field {
            name: Rc::from(p.name().trim_start_matches('$')),
            ty: documented_param(&p.ty, f.doc.as_deref(), p.name()),
            attrs: p.attrs.clone(),
            mods: mods(p.name()),
            doc: None,
            default: p.default.clone(),
        })
        .collect()
}

/// A type written in a comment says more than `array`: `@var list<User>`.
pub(super) fn documented(of: &Ty, doc: Option<&str>) -> Ty {
    told(of, doc.and_then(|d| d.split("@var").nth(1)))
}

/// `@param list<string> $tags` for the parameter `$tags`.
fn documented_param(of: &Ty, doc: Option<&str>, name: &str) -> Ty {
    let line = doc
        .into_iter()
        .flat_map(|d| d.split("@param").skip(1))
        .find(|rest| {
            let line = rest.lines().next().unwrap_or("");
            line.split_whitespace()
                .any(|w| w.trim_start_matches("...") == name)
        });
    told(of, line)
}

fn told(of: &Ty, said: Option<&str>) -> Ty {
    let vague = of.name.is_empty() || of.inside(&["?"]).is(&["array", "iterable", "Collection"]);
    let written = said
        .filter(|_| vague)
        .and_then(|rest| written(rest.trim_start()));
    written.unwrap_or_else(|| of.clone())
}

/// The type at the start of a line of a comment.
pub(super) fn written(text: &str) -> Option<Ty> {
    let mut depth = 0;
    let end = text
        .find(|c: char| {
            match c {
                '<' | '{' | '(' => depth += 1,
                '>' | '}' | ')' => depth -= 1,
                _ => {}
            }
            c == '\n' || (c.is_whitespace() && depth == 0)
        })
        .unwrap_or(text.len());
    let ty = in_comment(text[..end].trim(), 0);
    (!ty.name.is_empty()).then_some(ty)
}

fn in_comment(text: &str, depth: u8) -> Ty {
    if depth > 8 {
        return Ty::default();
    }
    if let Some(inner) = text.strip_prefix('?') {
        return Ty::new("?", vec![in_comment(inner, depth + 1)]);
    }
    if let Some(inner) = text.strip_suffix("[]") {
        return Ty::new("[]", vec![in_comment(inner, depth + 1)]);
    }
    if let Some((name, rest)) = text.split_once('<') {
        let inner = rest.rsplit_once('>').map_or(rest, |(i, _)| i);
        let last = |s: &str| {
            let mut level = 0;
            let at = s.char_indices().filter(|(_, c)| {
                level += match c {
                    '<' => 1,
                    '>' => -1,
                    _ => 0,
                };
                *c == ',' && level == 0
            });
            at.last().map(|(i, _)| i)
        };
        let cut = last(inner);
        let of = in_comment(inner[cut.map_or(0, |c| c + 1)..].trim(), depth + 1);
        let texts = cut.is_some_and(|c| inner[..c].trim() == "string");
        let listed = [
            "array",
            "list",
            "iterable",
            "Collection",
            "non-empty-list",
            "non-empty-array",
            "ArrayCollection",
            "EloquentCollection",
        ];
        let short = name.rsplit('\\').next().unwrap_or(name);
        return if listed.contains(&short) {
            Ty::new(if texts { "{}" } else { "[]" }, vec![of])
        } else {
            let mut ty = named(name);
            ty.args = vec![of];
            ty
        };
    }
    if text.contains(['{', '(', '$', '&']) {
        return Ty::default();
    }
    let all: Vec<&str> = text.split('|').map(str::trim).collect();
    let real: Vec<Ty> = all
        .iter()
        .filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("null"))
        .map(|t| {
            if all.len() > 1 {
                in_comment(t, depth + 1)
            } else {
                named(t)
            }
        })
        .collect();
    let null = real.len() < all.len();
    let ty = match real.len() {
        0 => Ty::default(),
        1 => real.into_iter().next().unwrap_or_default(),
        _ => Ty::new("|", real),
    };
    if null && !ty.name.is_empty() {
        return Ty::new("?", vec![ty]);
    }
    ty
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_of_a_file() {
        let mut p = Program::default();
        add_file(
            &mut p,
            "app/Http/Controllers/UserController.php",
            r#"<?php
declare(strict_types=1);

namespace App\Http\Controllers;

use App\Models\{User, Post as Article};
use Illuminate\Http\Request;

/** People. */
#[Route('/users')]
final class UserController extends Controller implements Shown
{
    use Helps;

    public const PAGE = 20;
    /** @var array<string, Article> */
    protected array $all = [];

    public function __construct(private readonly UserRepository $users) {}

    /** One user. */
    #[Get('/{id}')]
    public function show(Request $request, int $id): ?User
    {
        return $this->users->find($id);
    }
}
enum Role: string { case Admin = 'admin'; case Guest = 'guest'; }
Route::get('/x', [UserController::class, 'show']);
"#,
        );
        let d = p.decl("UserController", 0).unwrap();
        assert_eq!(d.supers.len(), 3);
        assert_eq!(d.fields.len(), 2);
        assert_eq!(d.fields[0].ty.show(), "{}<Article>");
        let show = p.method("UserController", "show").unwrap();
        assert_eq!(show.ret.as_ref().unwrap().show(), "?<User>");
        assert_eq!(show.attrs[0].name, "Get");
        assert_eq!(show.doc.as_deref().map(str::trim), Some("One user."));
        assert_eq!(p.decl("Role", 0).unwrap().variants.len(), 2);
        assert!(p.globals.contains_key("PAGE"));
        let name = [Rc::from("Article")];
        assert_eq!(p.expand(0, &name).join("."), "App.Models.Post");
        assert_eq!(p.top.len(), 2);
    }

    #[test]
    fn types_in_comments() {
        for (text, want) in [
            ("list<User> the users", "[]<User>"),
            ("User[]|null", "?<[]<User>>"),
            ("array<int, array<string, int>>", "[]<{}<int>>"),
            ("\\App\\User $x", "App.User"),
        ] {
            assert_eq!(written(text).unwrap().show(), want, "{text}");
        }
    }
}
