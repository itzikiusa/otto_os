//! The declarations of a C++ or C file.

use std::rc::Rc;

use crate::langs::tokens::lex::{angle_len, lex, split, Dialect, Tok, K};
use crate::langs::tokens::parse::{attributes, block, expr, params_of};
use crate::langs::tokens::syn::{
    Attr, Field, Func, Global, Kind, Prm, Program, Ty, TypeDecl, Variant, E,
};
use crate::langs::tokens::types::{ty, ty_len};

const D: Dialect = Dialect::Cpp;

/// Add everything a file declares to the program.
pub(crate) fn add_file(p: &mut Program, rel: &str, text: &str) {
    let lexed = lex(D, text);
    let file = p.add_file(rel, &lexed.toks);
    for (name, value) in &lexed.defines {
        if !value.is_empty() {
            p.add_global(Global {
                name: Rc::from(name.as_str()),
                owner: None,
                ty: None,
                value: Some(expr(D, file, value)),
                file,
            });
        }
    }
    for pair in lexed.toks.windows(2) {
        if let Some((name, value)) = setting(&pair[0], &pair[1]) {
            p.add_global(Global {
                name: Rc::from(format!("FLAGS_{name}")),
                owner: None,
                ty: None,
                value: Some(expr(D, file, value)),
                file,
            });
        }
    }
    let mut items = Items {
        p,
        file,
        fields: Vec::new(),
        gens: Vec::new(),
        doc: None,
    };
    items.list(&lexed.toks, &Around::default(), 0);
}

/// A setting of the command line with what it is unless told otherwise:
/// `DEFINE_string(port, "8080", "..")`, `ABSL_FLAG(int, port, 8080, "..")`.
fn setting<'t>(word: &Tok, args: &'t Tok) -> Option<(&'t str, &'t [Tok])> {
    let word = word.id()?;
    let absl = word == "ABSL_FLAG";
    if !args.group("(") || !(absl || word.starts_with("DEFINE_")) {
        return None;
    }
    let args = split(args.kids(), ",");
    let at = usize::from(absl);
    Some((args.get(at)?.first()?.id()?, *args.get(at + 1)?))
}

/// What the items of a block belong to.
#[derive(Default, Clone)]
struct Around {
    owner: Option<Rc<str>>,
    /// The namespaces, joined by dots.
    space: String,
    /// Members are hidden until told otherwise.
    hidden: bool,
}

struct Items<'p> {
    p: &'p mut Program,
    file: u32,
    /// Members of the class that is being read.
    fields: Vec<Field>,
    /// Type parameters of the template that follows.
    gens: Vec<Rc<str>>,
    doc: Option<Rc<str>>,
}

fn semicolon(toks: &[Tok], from: usize) -> usize {
    (from..toks.len())
        .find(|i| toks[*i].is(";"))
        .unwrap_or(toks.len())
}

fn is_macro(word: &str) -> bool {
    word.len() > 2
        && word
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// Macros that stand alone, without parentheses or a semicolon.
fn is_marker(word: &str) -> bool {
    is_macro(word) && (word.ends_with("_BEGIN") || word.ends_with("_END") || word == "Q_OBJECT")
}

const SPECIFIERS: &[&str] = &[
    "static",
    "virtual",
    "inline",
    "explicit",
    "constexpr",
    "extern",
    "friend",
    "consteval",
    "mutable",
    "thread_local",
];

impl Items<'_> {
    fn list(&mut self, toks: &[Tok], around: &Around, depth: u32) {
        if depth > 40 {
            return;
        }
        let mut around = around.clone();
        let mut i = 0;
        while i < toks.len() {
            let t = &toks[i];
            let next = toks.get(i + 1);
            if t.is(";") || t.is(",") {
                i += 1;
                continue;
            }
            let (_, used) = attributes(D, &toks[i..]);
            if used > 0 {
                i += used;
                continue;
            }
            if let Some(word) = t.id() {
                let access = matches!(word, "public" | "private" | "protected" | "signals");
                if access && next.is_some_and(|n| n.is(":")) {
                    around.hidden = word != "public";
                    i += 2;
                    continue;
                }
                if is_marker(word) && !next.is_some_and(|n| n.group("(")) {
                    i += 1;
                    continue;
                }
            }
            if t.doc.is_some() {
                self.doc.clone_from(&t.doc);
            }
            let end = self.item(toks, i, &around, depth).max(i + 1);
            if !t.is("template") {
                self.doc = None;
                self.gens.clear();
            }
            i = end;
        }
    }

    /// Read the item at `i` and give where the next one starts.
    fn item(&mut self, toks: &[Tok], i: usize, around: &Around, depth: u32) -> usize {
        let word = toks[i].id().unwrap_or("");
        let next = toks.get(i + 1);
        match word {
            "template" => match angle_len(&toks[i + 1..]) {
                Some(len) => {
                    self.gens = split(&toks[i + 2..i + len], ",")
                        .into_iter()
                        .filter_map(|part| {
                            let end = part.iter().position(|t| t.is("=")).unwrap_or(part.len());
                            part[..end].iter().rev().find_map(Tok::id).map(Rc::from)
                        })
                        .collect();
                    i + 1 + len
                }
                None => i + 1,
            },
            "inline" if next.is_some_and(|n| n.is("namespace")) => i + 1,
            "namespace" => self.namespace(toks, i, around, depth),
            "extern" if next.is_some_and(|n| n.k == K::Str) => match toks.get(i + 2) {
                Some(g) if g.group("{") => {
                    self.list(g.kids(), around, depth + 1);
                    i + 3
                }
                _ => i + 2,
            },
            "using" => self.using(toks, i),
            "typedef" => self.typedef(toks, i, around, depth),
            "class" | "struct" | "union" => self.class(toks, i, around, depth),
            "enum" => self.enumeration(toks, i),
            "friend" | "static_assert" => semicolon(toks, i) + 1,
            _ if is_macro(word)
                && next.is_some_and(|n| n.group("("))
                && around.owner.as_deref() != Some(word) =>
            {
                self.expansion(toks, i, around, depth)
            }
            _ => self.declaration(toks, i, around),
        }
    }

    fn namespace(&mut self, toks: &[Tok], i: usize, around: &Around, depth: u32) -> usize {
        let mut space = around.space.clone();
        let mut j = i + 1;
        while let Some(t) = toks.get(j) {
            if let Some(name) = t.id().filter(|n| *n != "inline") {
                self.p.add_module(name);
                if !space.is_empty() {
                    space.push('.');
                }
                space.push_str(name);
            } else if t.is("=") || t.is(";") {
                // Another name for a namespace.
                let end = semicolon(toks, j);
                let path: Vec<Rc<str>> = toks[j..end]
                    .iter()
                    .filter_map(Tok::id)
                    .map(Rc::from)
                    .collect();
                if let (Some(name), false) = (toks.get(i + 1).and_then(Tok::id), path.is_empty()) {
                    self.p.import(self.file, name, path);
                }
                return end + 1;
            } else if t.group("{") {
                let inner = Around {
                    space,
                    owner: None,
                    hidden: false,
                };
                self.list(t.kids(), &inner, depth + 1);
                return j + 1;
            }
            j += 1;
        }
        j
    }

    fn using(&mut self, toks: &[Tok], i: usize) -> usize {
        let end = semicolon(toks, i);
        let part = &toks[i + 1..end];
        if part.first().is_some_and(|t| t.is("namespace")) {
            return end + 1;
        }
        match part.iter().position(|t| t.is("=")) {
            Some(at) => {
                if let Some(name) = part[0].id() {
                    self.alias(name, ty(D, &part[at + 1..]), toks[i].line);
                }
            }
            None => {
                let path: Vec<Rc<str>> = part.iter().filter_map(Tok::id).map(Rc::from).collect();
                if let (Some(last), true) = (path.last().cloned(), path.len() > 1) {
                    self.p.import(self.file, &last, path);
                }
            }
        }
        end + 1
    }

    fn alias(&mut self, name: &str, of: Ty, line: u32) {
        let mut d = TypeDecl::new(name, Kind::Alias, self.file, line);
        d.generics = std::mem::take(&mut self.gens);
        d.tuple = vec![of];
        self.p.add_type(d);
    }

    fn typedef(&mut self, toks: &[Tok], i: usize, around: &Around, depth: u32) -> usize {
        let end = semicolon(toks, i);
        let name = toks[i..end].last().and_then(Tok::id).map(str::to_owned);
        let braces = toks[i..end].iter().any(|t| t.group("{"));
        if !braces {
            if let (Some(name), true) = (name, end > i + 2) {
                self.alias(&name, ty(D, &toks[i + 1..end - 1]), toks[i].line);
            }
            return end + 1;
        }
        // `typedef struct { .. } Name;`
        let inner = &toks[i + 1..end];
        let body = inner.iter().find(|t| t.group("{"));
        if let (Some(body), Some(last)) = (body, inner.last().filter(|t| t.id().is_some())) {
            let made = [inner[0].clone(), last.clone(), body.clone()];
            self.item(&made, 0, around, depth + 1);
        }
        end + 1
    }

    fn class(&mut self, toks: &[Tok], i: usize, around: &Around, depth: u32) -> usize {
        let mut j = i + 1;
        let mut name = None;
        while let Some(t) = toks.get(j) {
            if t.group("{") || t.is(":") || t.is(";") {
                break;
            }
            if t.is("<") {
                j += angle_len(&toks[j..]).unwrap_or(1);
                continue;
            }
            let called = t.group("(") && name.is_some();
            if called || t.is("=") || t.is("*") || t.is("&") {
                // A function or variable of the type.
                return self.declaration(toks, i, around);
            }
            if let Some(id) = t.id().filter(|id| *id != "final") {
                name = Some(id);
            }
            j += 1;
        }
        let Some(open) = (j..toks.len()).find(|k| toks[*k].group("{") || toks[*k].is(";")) else {
            return toks.len();
        };
        if toks[open].is(";") {
            return open + 1;
        }
        let body = &toks[open];
        let mut d = TypeDecl::new(name.unwrap_or(""), Kind::Struct, self.file, toks[i].line);
        d.generics = std::mem::take(&mut self.gens);
        d.doc = self.doc.take();
        d.mods.push(Rc::from(toks[i].id().unwrap_or("struct")));
        d.mods
            .push(Rc::from(format!("in:{}", around.space).as_str()));
        if toks[j].is(":") {
            d.supers = split(&toks[j + 1..open], ",")
                .into_iter()
                .map(|part| {
                    let from = part
                        .iter()
                        .take_while(|t| {
                            ["public", "private", "protected", "virtual"]
                                .iter()
                                .any(|w| t.is(w))
                        })
                        .count();
                    ty(D, &part[from..])
                })
                .collect();
        }
        d.src = Rc::from(body.kids());
        let outer = std::mem::take(&mut self.fields);
        let inner = Around {
            owner: Some(Rc::clone(&d.name)),
            space: around.space.clone(),
            hidden: toks[i].is("class"),
        };
        self.list(body.kids(), &inner, depth + 1);
        d.fields = std::mem::replace(&mut self.fields, outer);
        if !d.name.is_empty() {
            self.p.add_type(d);
        }
        let end = semicolon(toks, open);
        if end - open <= 3 {
            end + 1
        } else {
            open + 1
        }
    }

    fn enumeration(&mut self, toks: &[Tok], i: usize) -> usize {
        let end = semicolon(toks, i);
        let part = &toks[i..end];
        let Some(open) = part.iter().position(|t| t.group("{")) else {
            return end + 1;
        };
        let head = &part[1..open];
        let head = &head[..head.iter().position(|t| t.is(":")).unwrap_or(head.len())];
        let name = head.iter().rev().find_map(Tok::id).unwrap_or("");
        let mut d = TypeDecl::new(name, Kind::Enum, self.file, toks[i].line);
        d.doc = self.doc.take();
        for case in split(part[open].kids(), ",") {
            let Some(name) = case[0].id() else { continue };
            let value = case
                .iter()
                .position(|t| t.is("="))
                .filter(|at| at + 1 < case.len())
                .map(|at| expr(D, self.file, &case[at + 1..]));
            d.variants.push(Variant {
                name: Rc::from(name),
                attrs: Vec::new(),
                tuple: Vec::new(),
                fields: Vec::new(),
                value,
            });
        }
        if !d.name.is_empty() {
            self.p.add_type(d);
        }
        i + open + 1
    }

    /// A macro used like a declaration.
    fn expansion(&mut self, toks: &[Tok], i: usize, around: &Around, depth: u32) -> usize {
        let args = &toks[i + 1];
        let body = toks.get(i + 2).filter(|g| g.group("{"));
        let word = toks[i].id().unwrap_or("");
        let Some(body) = body else {
            return i + 2;
        };
        if word.starts_with("ENDPOINT") {
            let parts = split(args.kids(), ",");
            let at = if word == "ENDPOINT_INFO" { 0 } else { 2 };
            let name = parts.get(at).and_then(|p| p[0].id()).unwrap_or("");
            let mut f = Func::new(D, self.file, toks[i].line, name);
            f.owner.clone_from(&around.owner);
            f.doc = self.doc.take();
            f.mods.push(Rc::from("self"));
            f.attrs.push(Attr {
                name: word.to_owned(),
                args: Rc::from(args.kids()),
                line: toks[i].line,
            });
            if word == "ENDPOINT_ASYNC" {
                // The body is a class with the steps of a coroutine.
                let inner = Around {
                    owner: Some(Rc::from(name)),
                    space: around.space.clone(),
                    hidden: false,
                };
                let outer = std::mem::take(&mut self.fields);
                self.list(body.kids(), &inner, depth + 1);
                self.fields = outer;
            } else {
                f.src = Rc::from(body.kids());
            }
            // `BODY_DTO(Object<User>, user)` is a variable of the body.
            for part in parts.iter().skip(3) {
                let Some(g) = part.get(1).filter(|g| g.group("(")) else {
                    continue;
                };
                let inner = split(g.kids(), ",");
                if let [of, name, ..] = &inner[..] {
                    if let Some(name) = name.first().and_then(Tok::id) {
                        f.params.push(Prm {
                            names: vec![Rc::from(name)],
                            ty: ty(D, of),
                            ..Prm::default()
                        });
                    }
                }
            }
            self.p.add_func(f);
        }
        i + 3
    }

    /// A function or a variable.
    fn declaration(&mut self, toks: &[Tok], i: usize, around: &Around) -> usize {
        let mut j = i;
        while let Some(t) = toks.get(j) {
            if t.is(";") || t.is("=") || t.group("{") || t.is(":") {
                return self.variable(toks, i, around);
            }
            if t.is("operator") {
                let from = j + 1 + usize::from(toks.get(j + 1).is_some_and(|n| n.group("(")));
                let Some(at) = (from..toks.len()).find(|k| toks[*k].group("(")) else {
                    return semicolon(toks, i) + 1;
                };
                return self.function(toks, i, j, at, around);
            }
            if t.is("<") {
                j += angle_len(&toks[j..]).unwrap_or(1);
                continue;
            }
            if t.group("(") && j > i {
                let named = toks[j - 1].id().is_some_and(|w| {
                    !matches!(
                        w,
                        "decltype" | "alignas" | "noexcept" | "__attribute__" | "explicit"
                    )
                });
                if named {
                    if t.kids().first().is_some_and(|k| k.is("*")) {
                        return semicolon(toks, i) + 1;
                    }
                    let ends = toks.get(j + 1).is_some_and(|n| n.is(";"));
                    let values = t.kids().iter().enumerate().any(|(k, v)| {
                        matches!(v.k, K::Str | K::Num) && (k == 0 || !t.kids()[k - 1].is("="))
                    });
                    if ends && values && j > i + 1 {
                        return self.variable(toks, i, around);
                    }
                    return self.function(toks, i, j - 1, j, around);
                }
            }
            j += 1;
        }
        toks.len()
    }

    fn function(
        &mut self,
        toks: &[Tok],
        start: usize,
        name_at: usize,
        params: usize,
        around: &Around,
    ) -> usize {
        let name = toks[name_at].id().unwrap_or("");
        let mut from = name_at;
        let mut owner = around.owner.clone();
        let mut outer: Vec<&str> = Vec::new();
        // `Outer::Class<T>::name`
        while from > start + 1 && toks[from - 1].is("::") {
            let mut k = from - 2;
            if toks[k].is(">") {
                while k > start && !toks[k].is("<") {
                    k -= 1;
                }
                k = k.saturating_sub(1);
            }
            let Some(id) = toks[k].id() else { break };
            if from == name_at {
                owner = Some(Rc::from(id));
            } else {
                outer.insert(0, id);
            }
            from = k;
        }
        let gone = from > start && toks[from - 1].is("~");
        let mut f = Func::new(D, self.file, toks[name_at].line, name);
        let head = &toks[start..from];
        for t in head {
            if let Some(word) = t.id().filter(|w| SPECIFIERS.contains(w)) {
                f.mods.push(Rc::from(word));
            }
        }
        let ret: Vec<Tok> = head
            .iter()
            .filter(|t| !SPECIFIERS.iter().any(|w| t.is(w)))
            .cloned()
            .collect();
        f.ret = Some(ty(D, &ret)).filter(|t| !t.name.is_empty());
        if owner.is_some() && !f.has("static") {
            f.mods.push(Rc::from("self"));
        }
        if owner.is_some() {
            outer.insert(0, &around.space);
            let space = outer.join(".");
            let space = space.trim_matches('.');
            f.mods.push(Rc::from(format!("in:{space}").as_str()));
        }
        f.owner = owner;
        f.params = params_of(D, self.file, toks[params].kids());
        // `f(void)`
        f.params
            .retain(|p| !(p.names.is_empty() && p.ty.is(&["void"])));
        f.doc = self.doc.take();
        let mut src: Vec<Tok> = Vec::new();
        let mut k = params + 1;
        while let Some(t) = toks.get(k) {
            if t.is(";") {
                break;
            } else if t.is("=") {
                k = semicolon(toks, k);
                break;
            } else if t.group("{") {
                src.extend(t.kids().iter().cloned());
                f.src = Rc::from(src);
                break;
            } else if t.is(":") {
                k = initialisers(toks, k + 1, &mut src);
                continue;
            } else if t.is("->") {
                f.ret = Some(ty(D, &toks[k + 1..]));
                k += 1 + ty_len(D, &toks[k + 1..]).max(1);
                continue;
            }
            k += 1;
        }
        if !gone && !name.is_empty() && !is_macro(name) {
            self.p.add_func(f);
        }
        k + 1
    }

    fn variable(&mut self, toks: &[Tok], i: usize, around: &Around) -> usize {
        let end = semicolon(toks, i);
        let part = &toks[i..end];
        let fixed = part
            .iter()
            .take(4)
            .any(|t| t.is("static") || t.is("constexpr"));
        let from = part
            .iter()
            .take_while(|t| SPECIFIERS.iter().any(|w| t.is(w)))
            .count();
        let Some(first) = block(D, self.file, &part[from..]).into_iter().next() else {
            return end + 1;
        };
        let E::Let(names, of, value) = &first.e else {
            return end + 1;
        };
        let mut names = names.clone();
        // `int a, b;`
        names.extend(split(part, ",").iter().skip(1).filter_map(|p| match p {
            [one] => one.id().map(Rc::from),
            _ => None,
        }));
        for name in names {
            if around.owner.is_none() || fixed {
                // A namespace can be named in front of it like a class.
                let space = Some(&around.space).filter(|s| !s.is_empty());
                self.p.add_global(Global {
                    name: Rc::clone(&name),
                    owner: around
                        .owner
                        .clone()
                        .or_else(|| space.map(|s| Rc::from(s.as_str()))),
                    ty: of.clone(),
                    value: value.clone(),
                    file: self.file,
                });
            }
            if around.owner.is_some() {
                let mut mods: Vec<Rc<str>> = Vec::new();
                if fixed {
                    mods.push(Rc::from("static"));
                }
                if around.hidden {
                    mods.push(Rc::from("private"));
                }
                self.fields.push(Field {
                    name,
                    ty: of.clone().unwrap_or_default(),
                    attrs: Vec::new(),
                    mods,
                    doc: part[0].doc.clone(),
                    default: value.clone(),
                });
            }
        }
        end + 1
    }
}

/// `: Base(args), field(value)` as statements in front of the body.
fn initialisers(toks: &[Tok], from: usize, out: &mut Vec<Tok>) -> usize {
    let mark = |text: &str, like: &Tok| Tok {
        k: K::P,
        s: Rc::from(text),
        sub: None,
        doc: None,
        ..like.clone()
    };
    let mut k = from;
    loop {
        let start = k;
        while let Some(t) = toks.get(k) {
            if t.is("<") {
                k += angle_len(&toks[k..]).unwrap_or(1);
            } else if t.id().is_some() || t.is("::") {
                k += 1;
            } else {
                break;
            }
        }
        let Some(group) = toks.get(k).filter(|t| t.k == K::G && k > start) else {
            return k;
        };
        let name = &toks[start..k];
        let base = name.len() > 1 || name[0].s.starts_with(char::is_uppercase);
        let value = Tok {
            s: Rc::from("("),
            ..group.clone()
        };
        if base {
            out.extend(name.iter().cloned());
            out.push(value);
            out.push(mark(";", group));
        } else if !group.kids().is_empty() {
            out.extend(name.iter().cloned());
            out.push(mark("=", group));
            out.push(value);
            out.push(mark(";", group));
        }
        k += 1;
        if !toks.get(k).is_some_and(|t| t.is(",")) {
            return k;
        }
        k += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_functions_and_constants() {
        let mut p = Program::default();
        add_file(
            &mut p,
            "src/a.cpp",
            r#"
#define PREFIX "/api"
namespace shop { namespace v1 {
/// A thing.
template <typename T> struct Page { std::vector<T> items; int total = 0; };
class Cart : public Base<Cart>, Other {
public:
    explicit Cart(Mapper m, std::string at) : Base(m, "/cart"), at_(std::move(at)), n_{3} { start(); }
    ~Cart() {}
    static constexpr auto kName = "cart";
    virtual int size() const override { return n_; }
    void add(const Item& item);
private:
    std::string at_;
    int n_;
};
enum class Color : int { Red = 1, Blue };
}}
void shop::v1::Cart::add(const Item& item) { items.push_back(item); }
using Id = std::uint64_t;
int main(int argc, char** argv) { return 0; }
"#,
        );
        assert!(p.global(None, "PREFIX", 0).is_some());
        let cart = p.decl("Cart", 0).expect("the class");
        assert_eq!(cart.supers.len(), 2);
        assert_eq!(cart.fields.len(), 3);
        assert!(cart.fields[1].mods.iter().any(|m| &**m == "private"));
        let page = p.decl("Page", 0).expect("the template");
        assert_eq!(&*page.generics[0], "T");
        assert_eq!(page.doc.as_deref(), Some("A thing."));
        assert!(!p.method("Cart", "add").expect("the method").src.is_empty());
        let ctor = p.method("Cart", "Cart").expect("the constructor");
        assert_eq!(ctor.body().len(), 4);
        assert_eq!(p.decl("Color", 0).expect("the enum").variants.len(), 2);
        assert_eq!(p.decl("Id", 0).expect("the alias").kind, Kind::Alias);
        assert!(p.func(None, "main", 0).is_some());
    }
}
