//! The declarations of a Dart file.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::langs::tokens::lex::{angle_len, lex, split, Dialect, Tok, K};
use crate::langs::tokens::parse::{attributes, expr, params_of};
use crate::langs::tokens::syn::{
    Attr, Field, Func, Global, Kind, Program, Toks, Ty, TypeDecl, Variant, X,
};
use crate::langs::tokens::types::{ty, ty_len};

const D: Dialect = Dialect::Dart;

/// Add everything a file declares to the program.
pub(crate) fn add_file(p: &mut Program, rel: &str, text: &str) {
    let lexed = lex(D, text);
    let file = p.add_file(rel, &lexed.toks);
    imports(p, file, &lexed.toks);
    let mut items = Items {
        p,
        file,
        fields: Vec::new(),
        variants: Vec::new(),
    };
    items.list(&lexed.toks, None);
}

/// Remember the packages a file imports, and the names it gives to files.
fn imports(p: &mut Program, file: u32, toks: &[Tok]) {
    for (i, t) in toks.iter().enumerate() {
        let how = ["import", "export", "part"].into_iter().find(|w| t.is(w));
        let Some(how) = how.filter(|_| t.nl) else {
            continue;
        };
        let Some(uri) = toks.get(i + 1).and_then(Tok::text) else {
            continue;
        };
        p.links.push((file, Rc::from(how), uri.to_owned()));
        if let Some(rest) = uri.strip_prefix("package:") {
            let package = rest.split('/').next().unwrap_or(rest);
            p.files[file as usize]
                .words
                .insert(Rc::from(format!("package:{package}").as_str()));
        }
        let end = (i..toks.len())
            .find(|k| toks[*k].is(";"))
            .unwrap_or(toks.len());
        let name = (i..end)
            .find(|k| toks[*k].is("as"))
            .and_then(|k| toks.get(k + 1)?.id());
        if let Some(name) = name {
            let stem = uri.rsplit('/').next().unwrap_or(uri);
            let stem = stem.strip_suffix(".dart").unwrap_or(stem);
            p.import(file, name, vec![Rc::from(stem)]);
        }
    }
}

/// A file that takes in another file of the program also has the packages that
/// one exports, and a part has those of its library. `own` holds the packages of
/// the program with their folders.
pub(crate) fn hand_on(p: &mut Program, own: &[(String, String)]) {
    let at: HashMap<&str, usize> = p
        .files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.rel.as_str(), i))
        .collect();
    let mut taken: Vec<(usize, usize)> = Vec::new();
    let mut exports: Vec<(usize, usize)> = Vec::new();
    let mut parts: Vec<(usize, usize)> = Vec::new();
    let mut given: Vec<HashSet<Rc<str>>> = vec![HashSet::new(); p.files.len()];
    for (file, how, uri) in &p.links {
        let from = *file as usize;
        let inside = uri.strip_prefix("package:").and_then(|r| r.split_once('/'));
        let rel = match inside {
            Some((name, rest)) => own
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, dir)| format!("{dir}lib/{rest}")),
            None => Some(beside(&p.files[from].rel, uri)),
        };
        let to = rel.and_then(|rel| at.get(rel.as_str()).copied());
        match (how.as_ref(), to) {
            ("export", Some(to)) => exports.push((from, to)),
            ("export", None) => {
                given[from].extend(inside.map(|(n, _)| Rc::from(format!("package:{n}").as_str())));
            }
            ("part", Some(to)) => parts.push((to, from)),
            (_, Some(to)) => taken.push((from, to)),
            _ => {}
        }
    }
    // Exports of exports; every round adds a package or is the last.
    loop {
        let mut more = false;
        for (to, by) in &exports {
            let new: Vec<Rc<str>> = given[*by].difference(&given[*to]).cloned().collect();
            more |= !new.is_empty();
            given[*to].extend(new);
        }
        if !more {
            break;
        }
    }
    for (to, by) in taken.iter().chain(&exports) {
        p.files[*to].words.extend(given[*by].iter().cloned());
    }
    for (to, library) in parts {
        let all: Vec<Rc<str>> = p.files[library]
            .words
            .iter()
            .filter(|w| w.starts_with("package:"))
            .cloned()
            .collect();
        p.files[to].words.extend(all);
    }
}

/// A file named from another one.
fn beside(rel: &str, uri: &str) -> String {
    let mut dirs: Vec<&str> = rel.split('/').collect();
    dirs.pop();
    for part in uri.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                dirs.pop();
            }
            name => dirs.push(name),
        }
    }
    dirs.join("/")
}

struct Items<'p> {
    p: &'p mut Program,
    file: u32,
    /// Members of the class that is being read.
    fields: Vec<Field>,
    variants: Vec<Variant>,
}

/// What stands before a declaration.
#[derive(Default)]
struct Head {
    attrs: Vec<Attr>,
    mods: Vec<Rc<str>>,
    doc: Option<Rc<str>>,
}

impl Head {
    fn has(&self, word: &str) -> bool {
        self.mods.iter().any(|m| &**m == word)
    }
}

const MODIFIERS: &[&str] = &[
    "static",
    "final",
    "late",
    "const",
    "external",
    "abstract",
    "covariant",
    "factory",
    "var",
    "base",
    "interface",
    "sealed",
    "augment",
    "mixin",
];

/// The end of a statement: behind its semicolon.
fn statement(toks: &[Tok], from: usize) -> usize {
    (from..toks.len())
        .find(|k| toks[*k].is(";"))
        .map_or(toks.len(), |k| k + 1)
}

impl Items<'_> {
    fn list(&mut self, toks: &[Tok], owner: Option<&Rc<str>>) {
        let mut i = 0;
        while i < toks.len() {
            let start = i;
            if toks[i].is(";") {
                i += 1;
                continue;
            }
            let mut head = Head {
                doc: toks[i].doc.clone(),
                ..Head::default()
            };
            let (attrs, used) = attributes(D, &toks[i..]);
            head.attrs = attrs;
            i += used;
            while let Some(word) = toks.get(i).and_then(Tok::id) {
                let next = toks.get(i + 1);
                // `final x = 1`, but a method may be called `base()`.
                let named = next.is_none_or(|n| n.group("(") || n.is("=") || n.is(";"));
                let own = word == "mixin" && !next.is_some_and(|n| n.is("class"));
                if named || own || !MODIFIERS.contains(&word) {
                    break;
                }
                head.mods.push(Rc::from(word));
                i += 1;
                if head.doc.is_none() {
                    head.doc = toks.get(i).and_then(|t| t.doc.clone());
                }
            }
            i = self.item(toks, i, head, owner).max(start + 1);
        }
    }

    fn item(&mut self, toks: &[Tok], i: usize, head: Head, owner: Option<&Rc<str>>) -> usize {
        let Some(t) = toks.get(i) else {
            return toks.len();
        };
        let named = toks.get(i + 1).is_some_and(|n| n.k == K::Id);
        match t.id().unwrap_or("") {
            "import" | "export" | "library" | "part" if owner.is_none() => statement(toks, i),
            "typedef" if owner.is_none() => self.alias(toks, i),
            "class" | "mixin" | "extension" if owner.is_none() => self.class(toks, i, head),
            "enum" if owner.is_none() && named => self.enumeration(toks, i, head),
            _ => self.member(toks, i, head, owner),
        }
    }

    fn alias(&mut self, toks: &[Tok], i: usize) -> usize {
        let end = statement(toks, i);
        let part = &toks[i..end];
        let at = part.iter().position(|t| t.is("="));
        if let (Some(name), Some(at)) = (part.get(1).and_then(Tok::id), at) {
            let mut d = TypeDecl::new(name, Kind::Alias, self.file, toks[i].line);
            d.tuple = vec![ty(D, &part[at + 1..])];
            self.p.add_type(d);
        }
        end
    }

    /// The types behind a word such as `extends` up to the next one.
    fn types_after(part: &[Tok], word: &str) -> Vec<Ty> {
        let Some(at) = part.iter().position(|t| t.is(word)) else {
            return Vec::new();
        };
        let words = ["extends", "with", "implements", "on"];
        let end = (at + 1..part.len())
            .find(|k| words.iter().any(|w| part[*k].is(w)))
            .unwrap_or(part.len());
        split(&part[at + 1..end], ",")
            .into_iter()
            .map(|t| ty(D, t))
            .collect()
    }

    fn class(&mut self, toks: &[Tok], i: usize, head: Head) -> usize {
        let Some(open) = (i..toks.len()).find(|k| toks[*k].group("{") || toks[*k].is(";")) else {
            return toks.len();
        };
        let part = &toks[i..open];
        let word = toks[i].id().unwrap_or("");
        let mut name = part.get(1).and_then(Tok::id).unwrap_or("");
        let on = Self::types_after(part, "on");
        let extension = word == "extension";
        if extension && (name == "on" || name == "type") {
            name = "";
        }
        let kind = if extension { Kind::Open } else { Kind::Struct };
        let mut d = TypeDecl::new(name, kind, self.file, toks[i].line);
        if let Some(len) = part.get(2..).and_then(angle_len) {
            d.generics = split(&part[3..len + 1], ",")
                .into_iter()
                .filter_map(|g| g.first()?.id().map(Rc::from))
                .collect();
        }
        for word in ["extends", "with", "implements"] {
            d.supers.extend(Self::types_after(part, word));
        }
        // `class A = B with C;`
        if let Some(at) = part.iter().position(|t| t.is("=")) {
            d.supers.push(ty(D, &part[at + 1..]));
        }
        d.attrs = head.attrs;
        d.mods = head.mods;
        d.doc = head.doc;
        d.src = Rc::from(toks[open].kids());
        // What an extension adds belongs to the type it is on.
        let owner = match on.first().filter(|_| extension) {
            Some(on) => Rc::from(on.name.as_str()),
            None => Rc::clone(&d.name),
        };
        let outer = std::mem::take(&mut self.fields);
        self.list(toks[open].kids(), Some(&owner));
        d.fields = std::mem::replace(&mut self.fields, outer);
        if !d.name.is_empty() {
            self.p.add_type(d);
        }
        open + 1
    }

    fn enumeration(&mut self, toks: &[Tok], i: usize, head: Head) -> usize {
        let Some(open) = (i..toks.len()).find(|k| toks[*k].group("{")) else {
            return toks.len();
        };
        let name = toks[i + 1].id().unwrap_or("");
        let mut d = TypeDecl::new(name, Kind::Enum, self.file, toks[i].line);
        d.attrs = head.attrs;
        d.doc = head.doc;
        let kids = toks[open].kids();
        let end = kids.iter().position(|t| t.is(";")).unwrap_or(kids.len());
        for part in split(&kids[..end], ",") {
            let (attrs, used) = attributes(D, part);
            let Some(name) = part.get(used).and_then(Tok::id) else {
                continue;
            };
            let value = part
                .get(used + 1)
                .filter(|g| g.group("("))
                .map(|g| expr(D, self.file, g.kids()));
            self.variants.push(Variant {
                name: Rc::from(name),
                attrs,
                tuple: Vec::new(),
                fields: Vec::new(),
                value,
            });
        }
        d.variants = std::mem::take(&mut self.variants);
        let owner = Rc::clone(&d.name);
        let outer = std::mem::take(&mut self.fields);
        self.list(&kids[(end + 1).min(kids.len())..], Some(&owner));
        d.fields = std::mem::replace(&mut self.fields, outer);
        self.p.add_type(d);
        open + 1
    }

    /// A function, constructor, getter, field or variable.
    fn member(&mut self, toks: &[Tok], i: usize, head: Head, owner: Option<&Rc<str>>) -> usize {
        let rest = &toks[i..];
        let line = rest[0].line;
        // `X(..)` and `X.named(..)`
        if owner.is_some_and(|o| rest[0].is(o)) {
            let named = rest.get(1).is_some_and(|t| t.is("."));
            let at = if named { 3 } else { 1 };
            if rest.get(at).is_some_and(|g| g.group("(")) {
                let name = if named { &rest[2].s } else { &rest[0].s };
                let mut f = Func::new(D, self.file, line, name);
                f.mods.push(Rc::from("ctor"));
                f.ret = owner.map(|o| Ty::new(o, Vec::new()));
                return i + at + self.function(&rest[at..], f, head, owner);
            }
        }
        let accessor = |t: &Tok, next: Option<&Tok>| {
            (t.is("get") || t.is("set")) && next.is_some_and(|n| n.k == K::Id)
        };
        let mut of = None;
        let mut at = 0;
        if !accessor(&rest[0], rest.get(1)) {
            let len = ty_len(D, rest);
            let typed = len > 0 && rest.get(len).is_some_and(|t| t.k == K::Id);
            if typed {
                of = Some(ty(D, rest));
                at = len;
            }
        }
        let Some(t) = rest.get(at) else {
            return toks.len();
        };
        if accessor(t, rest.get(at + 1)) {
            let name = &rest[at + 1].s;
            let mut f = Func::new(D, self.file, line, name);
            f.ret = of;
            if t.is("get") {
                f.mods.push(Rc::from("get"));
                return i + at + 2 + self.function(&rest[at + 2..], f, head, owner);
            }
            // A setter gives nothing that could be a route.
            return i + at + 2 + Self::body_end(&rest[at + 2..]);
        }
        if t.is("operator") {
            return i + at + 1 + Self::body_end(&rest[at + 1..]);
        }
        if t.k != K::Id {
            return i + 1;
        }
        let mut next = at + 1;
        if rest.get(next).is_some_and(|t| t.is("<")) {
            next += angle_len(&rest[next..]).unwrap_or(1);
        }
        if rest.get(next).is_some_and(|g| g.group("(")) {
            let mut f = Func::new(D, self.file, line, &t.s);
            f.ret = of;
            return i + next + self.function(&rest[next..], f, head, owner);
        }
        self.variable(toks, i + at, of, &head, owner)
    }

    /// Where the body that follows parameters ends.
    fn body_end(toks: &[Tok]) -> usize {
        for (k, t) in toks.iter().enumerate() {
            if t.is(";") || (t.group("{") && !(k > 0 && toks[k - 1].is("="))) {
                return k + 1;
            }
            if t.is("=>") {
                return statement(toks, k);
            }
        }
        toks.len()
    }

    /// Reads from the parameters on; gives how many tokens were used.
    fn function(
        &mut self,
        toks: &[Tok],
        mut f: Func,
        head: Head,
        owner: Option<&Rc<str>>,
    ) -> usize {
        let mut i = 0;
        if let Some(g) = toks.first().filter(|g| g.group("(")) {
            f.params = params_of(D, self.file, g.kids());
            i = 1;
        }
        f.owner = owner.cloned();
        let made = head.has("factory");
        if owner.is_some() && !head.has("static") && !made {
            f.mods.push(Rc::from("self"));
        }
        f.mods.extend(head.mods);
        f.attrs = head.attrs;
        f.doc = head.doc;
        // What a constructor sets before its body.
        let mut before: Vec<Tok> = Vec::new();
        while let Some(t) = toks.get(i) {
            if t.is(";") || t.is("=>") {
                break;
            }
            let value = i > 0
                && ["=", "(", ",", ":", "??", "?"]
                    .iter()
                    .any(|w| toks[i - 1].is(w));
            if t.group("{") && !(value && !before.is_empty()) {
                break;
            }
            // `factory X(..) = Y;`
            if t.is("=") && before.is_empty() {
                i = statement(toks, i).saturating_sub(1);
                break;
            }
            let word = ["async", "sync", "*", ":"].iter().any(|w| t.is(w));
            if !(word && before.is_empty()) {
                before.push(t.clone());
            }
            i += 1;
        }
        match toks.get(i) {
            Some(t) if t.is("=>") => {
                let end = statement(toks, i);
                let part = &toks[i + 1..end.saturating_sub(1).max(i + 1)];
                f.src = Rc::from(part);
                f.set_body(vec![expr(D, self.file, part)]);
                i = end;
            }
            Some(t) if t.group("{") => {
                f.src = if before.is_empty() {
                    Rc::from(t.kids())
                } else {
                    before.push(semicolon(t));
                    before.extend(t.kids().iter().cloned());
                    Rc::from(before)
                };
                i += 1;
            }
            Some(_) => {
                f.src = Rc::from(before);
                i += 1;
            }
            None => {}
        }
        self.p.add_func(f);
        i
    }

    /// `final int a = 1, b;` from the first name on.
    fn variable(
        &mut self,
        toks: &[Tok],
        i: usize,
        of: Option<Ty>,
        head: &Head,
        owner: Option<&Rc<str>>,
    ) -> usize {
        let end = statement(toks, i);
        let last = if end > i && toks[end - 1].is(";") {
            end - 1
        } else {
            end
        };
        for part in split(&toks[i..last], ",") {
            let Some(name) = part[0].id() else { continue };
            let value: Option<X> = part
                .get(1)
                .filter(|t| t.is("=") && part.len() > 2)
                .map(|_| expr(D, self.file, &part[2..]));
            if owner.is_none() || head.has("static") {
                self.p.add_global(Global {
                    name: Rc::from(name),
                    owner: owner.cloned(),
                    ty: of.clone(),
                    value,
                    file: self.file,
                });
            } else {
                self.fields.push(Field {
                    name: Rc::from(name),
                    ty: of.clone().unwrap_or_default(),
                    attrs: head.attrs.clone(),
                    mods: head.mods.clone(),
                    doc: head.doc.clone(),
                    default: value,
                });
            }
        }
        end
    }
}

fn semicolon(at: &Tok) -> Tok {
    Tok {
        k: K::P,
        s: Rc::from(";"),
        sub: None,
        line: at.line,
        nl: false,
        sp: false,
        doc: None,
    }
}

/// The classes that Serverpod generates from the models described in YAML, for
/// projects that do not keep the generated code.
pub(crate) fn add_model(p: &mut Program, rel: &str, text: &str) {
    let mut name = "";
    let mut kind = Kind::Struct;
    let mut section = "";
    let mut fields = Vec::new();
    let mut variants = Vec::new();
    let mut doc: Vec<&str> = Vec::new();
    let mut line = 1;
    let no_toks: Toks = Rc::from(Vec::new());
    let file = p.add_file(rel, &no_toks);
    for (n, raw) in text.lines().enumerate() {
        let trimmed = raw.trim();
        if let Some(text) = trimmed.strip_prefix("###") {
            doc.push(text.trim());
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let inner = raw.starts_with([' ', '\t', '-']);
        if !inner {
            let (key, value) = trimmed.split_once(':').unwrap_or((trimmed, ""));
            match key {
                "class" | "exception" => name = value.trim(),
                "enum" => {
                    name = value.trim();
                    kind = Kind::Enum;
                }
                _ => {}
            }
            if !value.trim().is_empty() && matches!(key, "class" | "exception" | "enum") {
                line = n as u32 + 1;
            }
            section = key;
            continue;
        }
        let told =
            (!doc.is_empty()).then(|| Rc::from(std::mem::take(&mut doc).join("\n").as_str()));
        if section == "values" {
            let value = trimmed.trim_start_matches('-').trim().trim_end_matches(':');
            variants.push(Variant {
                name: Rc::from(value),
                attrs: Vec::new(),
                tuple: Vec::new(),
                fields: Vec::new(),
                value: None,
            });
        } else if section == "fields" {
            let Some((key, value)) = trimmed.split_once(':') else {
                continue;
            };
            let toks = lex(D, value).toks;
            let of = split(&toks, ",");
            let hidden = value.contains("scope=serverOnly") || value.contains("scope=none");
            let Some(first) = of.first().filter(|_| !hidden) else {
                continue;
            };
            fields.push(Field {
                name: Rc::from(key.trim()),
                ty: ty(D, first),
                attrs: Vec::new(),
                mods: Vec::new(),
                doc: told,
                default: value
                    .contains("default")
                    .then(|| expr(D, file, &lex(D, "null").toks)),
            });
        }
    }
    if name.is_empty() || p.types.contains_key(name) {
        return;
    }
    let mut d = TypeDecl::new(name, kind, file, line);
    d.fields = fields;
    d.variants = variants;
    p.add_type(d);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_of_a_file() {
        let mut p = Program::default();
        add_file(
            &mut p,
            "lib/user.dart",
            r#"
import 'package:shelf_router/shelf_router.dart';
import 'src/api.dart' as api;

part 'user.g.dart';

typedef Json = Map<String, dynamic>;
const version = 'v1';
final Map<String, int> a = {'x': 1}, b = {};

/// A person.
@JsonSerializable()
class User<T> extends Base with Mixed implements Shown {
  User(this.id, {required this.name, int? age}) : _age = age ?? {}, super() { print(name); }
  const User.empty() : id = 0;
  factory User.fromJson(Json json) => _$UserFromJson(json);

  static const table = 'users';
  final int id;
  @JsonKey(name: 'full_name')
  final String name;
  int? _age, other;
  String get short => name;
  set short(String s) { name = s; }
  @override
  bool operator ==(Object o) => o is User;
  Map<String, dynamic> toJson() => {'id': id};
  Future<List<User>> all(Repo repo, [int page = 1]) async { return repo.all(); }
  void run<A>(void Function(int) cb) { cb(1); }
}

enum Role { @JsonValue('a') admin, guest('g'); const Role([this.code]); final String? code; }

extension Sayings on User { String hi() => 'hi'; }

void main(List<String> args) { final app = api.build(); app.run(); }
Response _ok(Request r) => Response.ok('');
"#,
        );
        assert!(p.uses(0, &["package:shelf_router"]));
        let user = p.decl("User", 0).unwrap();
        let names: Vec<&str> = user.fields.iter().map(|f| &*f.name).collect();
        assert_eq!(names, ["id", "name", "_age", "other"]);
        assert_eq!(user.doc.as_deref(), Some("A person."));
        assert_eq!(user.supers.len(), 3);
        assert_eq!(user.generics.len(), 1);
        assert_eq!(user.fields[1].attrs.len(), 1);
        for (name, params) in [
            ("User", 3),
            ("all", 2),
            ("run", 1),
            ("hi", 0),
            ("fromJson", 1),
        ] {
            let f = p.method("User", name).unwrap();
            assert_eq!(f.params.len(), params, "{name}");
        }
        assert!(p.method("User", "short").unwrap().has("get"));
        assert_eq!(p.decl("Role", 0).unwrap().variants.len(), 2);
        assert_eq!(p.decl("Role", 0).unwrap().fields.len(), 1);
        for name in ["version", "a", "b", "table"] {
            assert!(p.globals.contains_key(name), "{name}");
        }
        assert_eq!(p.func(None, "main", 0).unwrap().body().len(), 2);
        assert_eq!(p.func(None, "_ok", 0).unwrap().params.len(), 1);
    }

    #[test]
    fn a_model_in_yaml() {
        let mut p = Program::default();
        add_model(
            &mut p,
            "lib/src/company.spy.yaml",
            "### A company.\nclass: Company\ntable: company\nfields:\n  ### Its name.\n  name: String\n  staff: List<Person>?, relation\n  secret: String, scope=serverOnly\n",
        );
        let d = p.decl("Company", 0).unwrap();
        assert_eq!(d.fields.len(), 2);
        assert_eq!(d.fields[1].ty.show(), "?<List<Person>>");
    }
}
