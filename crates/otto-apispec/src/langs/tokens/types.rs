//! Types as they are written in each language.

use std::rc::Rc;

use super::lex::{angle_len, show, split, Dialect, Tok, K};
use super::parse::pattern_names;
use super::syn::Ty;

/// The type at the start of these tokens.
pub(crate) fn ty(d: Dialect, toks: &[Tok]) -> Ty {
    read(d, toks, 0).0
}

/// How many tokens the type at the start takes; 0 when there is none.
pub(crate) fn ty_len(d: Dialect, toks: &[Tok]) -> usize {
    read(d, toks, 0).1
}

fn read(d: Dialect, toks: &[Tok], depth: u8) -> (Ty, usize) {
    if depth > 30 || toks.is_empty() {
        return (Ty::default(), 0);
    }
    match d {
        Dialect::Rust => rust(toks, depth),
        Dialect::Cpp => cpp(toks, depth),
        Dialect::Swift => swift(toks, depth),
        Dialect::Dart => dart(toks, depth),
        Dialect::Zig => zig(toks, depth),
        Dialect::Php => php(toks),
    }
}

fn skip_words(toks: &[Tok], words: &[&str]) -> usize {
    toks.iter()
        .take_while(|t| words.iter().any(|w| t.is(w)))
        .count()
}

/// `a::b<C>::d` with this separator.
fn path(d: Dialect, toks: &[Tok], sep: &str, depth: u8) -> (Ty, usize) {
    let mut names: Vec<&str> = Vec::new();
    let mut args = Vec::new();
    let mut i = 0;
    if toks.first().is_some_and(|t| t.is(sep)) {
        i += 1;
    }
    while let Some(id) = toks.get(i).and_then(Tok::id) {
        names.push(id);
        i += 1;
        let mut at = i;
        // The turbofish form of the same.
        if toks.get(at).is_some_and(|t| t.is("::")) && toks.get(at + 1).is_some_and(|t| t.is("<")) {
            at += 1;
        }
        if toks.get(at).is_some_and(|t| t.is("<")) {
            if let Some(len) = angle_len(&toks[at..]) {
                args = split(&toks[at + 1..at + len - 1], ",")
                    .into_iter()
                    .filter(|part| !part[0].s.starts_with('\''))
                    .map(|part| {
                        // `Item = T` names an associated type.
                        let from = part.iter().position(|t| t.is("=")).map_or(0, |p| p + 1);
                        read(d, &part[from.min(part.len() - 1)..], depth + 1).0
                    })
                    .collect();
                i = at + len;
            }
        }
        let more = toks.get(i).is_some_and(|t| t.is(sep))
            && toks.get(i + 1).is_some_and(|t| t.id().is_some());
        if !more {
            break;
        }
        args.clear();
        i += 1;
    }
    let Some(last) = names.last() else {
        return (Ty::default(), 0);
    };
    let ty = Ty {
        name: (*last).to_owned(),
        path: names.join("."),
        args,
    };
    (ty, i)
}

/// Parameter types, then the result.
fn function(d: Dialect, params: &Tok, ret: Option<Ty>, depth: u8) -> Ty {
    let mut args: Vec<Ty> = split(params.kids(), ",")
        .into_iter()
        .map(|part| {
            // Swift may name the parameters of a function type.
            let from = part.iter().position(|t| t.is(":")).map_or(0, |p| p + 1);
            read(d, &part[from.min(part.len() - 1)..], depth + 1).0
        })
        .collect();
    args.push(ret.unwrap_or_default());
    Ty::new("fn", args)
}

fn tuple(d: Dialect, group: &Tok, depth: u8) -> Ty {
    let mut args: Vec<Ty> = split(group.kids(), ",")
        .into_iter()
        .map(|part| {
            let from = part.iter().position(|t| t.is(":")).map_or(0, |p| p + 1);
            read(d, &part[from.min(part.len() - 1)..], depth + 1).0
        })
        .collect();
    let single = args.len() == 1 && !group.kids().last().is_some_and(|t| t.is(","));
    if single {
        return args.remove(0);
    }
    Ty::new("()", args)
}

fn rust(toks: &[Tok], depth: u8) -> (Ty, usize) {
    let mut i = 0;
    while let Some(t) = toks.get(i) {
        let skipped = [
            "&", "&&", "*", "mut", "dyn", "impl", "const", "for", "'", "?",
        ]
        .iter()
        .any(|w| t.is(w))
            || t.id().is_some_and(|w| w.starts_with('\''));
        if !skipped {
            break;
        }
        i += 1;
        if t.is("for") {
            i += toks.get(i..).and_then(angle_len).unwrap_or(0);
        }
    }
    let Some(t) = toks.get(i) else {
        return (Ty::default(), i);
    };
    if t.group("(") {
        return (tuple(Dialect::Rust, t, depth), i + 1);
    }
    if t.group("[") {
        let end = t
            .kids()
            .iter()
            .position(|k| k.is(";"))
            .unwrap_or(t.kids().len());
        let inner = read(Dialect::Rust, &t.kids()[..end], depth + 1).0;
        return (Ty::new("[]", vec![inner]), i + 1);
    }
    if t.is("<") {
        // `<T as Trait>::Output`
        let len = angle_len(&toks[i..]).unwrap_or(1);
        let mut used = i + len;
        let mut ty = Ty::new("", Vec::new());
        while toks.get(used).is_some_and(|t| t.is("::")) {
            if let Some(name) = toks.get(used + 1).and_then(Tok::id) {
                ty = Ty::new(name, Vec::new());
            }
            used += 2;
        }
        return (ty, used.min(toks.len()));
    }
    let (mut ty, len) = path(Dialect::Rust, &toks[i..], "::", depth);
    if len == 0 {
        return (Ty::default(), i);
    }
    i += len;
    if let Some(g) = toks.get(i).filter(|g| g.group("(")) {
        if ty.is(&["Fn", "FnMut", "FnOnce", "fn"]) {
            i += 1;
            let mut ret = None;
            if toks.get(i).is_some_and(|t| t.is("->")) {
                let (r, len) = read(Dialect::Rust, &toks[i + 1..], depth + 1);
                ret = Some(r);
                i += 1 + len;
            }
            ty = function(Dialect::Rust, g, ret, depth);
        }
    }
    while toks.get(i).is_some_and(|t| t.is("+")) {
        i += 1;
        if toks
            .get(i)
            .and_then(Tok::id)
            .is_some_and(|w| w.starts_with('\''))
        {
            i += 1;
        } else {
            i += read(Dialect::Rust, &toks[i.min(toks.len())..], depth + 1).1;
        }
    }
    (ty, i.min(toks.len()))
}

const CPP_WORDS: &[&str] = &[
    "const",
    "static",
    "constexpr",
    "inline",
    "struct",
    "class",
    "enum",
    "typename",
    "volatile",
    "mutable",
    "virtual",
    "explicit",
    "extern",
    "friend",
    "thread_local",
    "register",
    "consteval",
];
const CPP_BASIC: &[&str] = &[
    "unsigned", "signed", "long", "short", "int", "char", "double", "float", "auto", "bool", "void",
];

fn cpp(toks: &[Tok], depth: u8) -> (Ty, usize) {
    let mut i = skip_words(toks, CPP_WORDS);
    let mut basic: Vec<&str> = Vec::new();
    while let Some(word) = toks.get(i).and_then(Tok::id) {
        if CPP_BASIC.contains(&word) {
            basic.push(word);
        } else if basic.is_empty() || !CPP_WORDS.contains(&word) {
            break;
        }
        i += 1;
    }
    let of = toks.get(i + 1).filter(|g| g.group("("));
    let mut ty = if let (Some(of), true) = (of, toks.get(i).is_some_and(|t| t.is("decltype"))) {
        // The type of an expression, which is kept as it is written.
        i += 2;
        Ty {
            path: show(of.kids()),
            ..Ty::new("decltype", Vec::new())
        }
    } else if basic.is_empty() {
        let (ty, len) = path(Dialect::Cpp, &toks[i.min(toks.len())..], "::", depth);
        if len == 0 {
            return (Ty::default(), 0);
        }
        i += len;
        ty
    } else {
        let kind = if basic.contains(&"double") || basic.contains(&"float") {
            "double"
        } else if basic.contains(&"char") {
            "char"
        } else if basic.contains(&"long") {
            "long"
        } else if basic.contains(&"bool") || basic.contains(&"auto") || basic.contains(&"void") {
            basic[0]
        } else {
            "int"
        };
        Ty::new(kind, Vec::new())
    };
    // `std::function<R(A, B)>`
    if let Some(g) = toks.get(i).filter(|g| g.group("(") && depth > 0) {
        ty = function(Dialect::Cpp, g, Some(ty), depth);
        i += 1;
    }
    let mut pointer = false;
    while let Some(t) = toks.get(i) {
        if !(t.is("*") || t.is("&") || t.is("&&") || t.is("const")) {
            break;
        }
        pointer |= t.is("*");
        i += 1;
    }
    if pointer && ty.is(&["char"]) {
        ty = Ty::new("string", Vec::new());
    }
    (ty, i)
}

fn swift(toks: &[Tok], depth: u8) -> (Ty, usize) {
    let mut i = 0;
    loop {
        let words = skip_words(
            &toks[i.min(toks.len())..],
            &[
                "inout",
                "some",
                "any",
                "borrowing",
                "consuming",
                "sending",
                "isolated",
            ],
        );
        i += words;
        if toks.get(i).is_some_and(|t| t.is("@")) {
            i += 2;
        } else if words == 0 {
            break;
        }
    }
    let Some(t) = toks.get(i) else {
        return (Ty::default(), i.min(toks.len()));
    };
    let mut ty = if t.group("[") {
        i += 1;
        let kids = t.kids();
        match kids.iter().position(|k| k.is(":")) {
            Some(at) => Ty::new(
                "{}",
                vec![
                    read(Dialect::Swift, &kids[..at], depth + 1).0,
                    read(Dialect::Swift, &kids[at + 1..], depth + 1).0,
                ],
            ),
            None => Ty::new("[]", vec![read(Dialect::Swift, kids, depth + 1).0]),
        }
    } else if t.group("(") {
        i += 1;
        let after = skip_words(&toks[i..], &["async", "throws", "rethrows"]);
        if toks.get(i + after).is_some_and(|t| t.is("->")) {
            i += after + 1;
            let (ret, len) = read(Dialect::Swift, &toks[i..], depth + 1);
            i += len;
            function(Dialect::Swift, t, Some(ret), depth)
        } else {
            tuple(Dialect::Swift, t, depth)
        }
    } else {
        let (ty, len) = path(Dialect::Swift, &toks[i..], ".", depth);
        if len == 0 {
            return (Ty::default(), 0);
        }
        i += len;
        ty
    };
    while let Some(t) = toks.get(i) {
        if t.is("?") {
            ty = Ty::new("?", vec![ty]);
        } else if !(t.is("!") && !t.sp) {
            break;
        }
        i += 1;
    }
    while toks.get(i).is_some_and(|t| t.is("&")) && toks.get(i + 1).is_some() {
        i += 1 + read(Dialect::Swift, &toks[i + 1..], depth + 1).1;
    }
    (ty, i.min(toks.len()))
}

fn dart(toks: &[Tok], depth: u8) -> (Ty, usize) {
    let mut i = skip_words(
        toks,
        &[
            "final",
            "const",
            "late",
            "static",
            "required",
            "covariant",
            "external",
            "abstract",
        ],
    );
    let Some(t) = toks.get(i) else {
        return (Ty::default(), 0);
    };
    let mut ty = if t.group("(") {
        i += 1;
        tuple(Dialect::Dart, t, depth)
    } else {
        let (ty, len) = path(Dialect::Dart, &toks[i..], ".", depth);
        if len == 0 {
            return (Ty::default(), 0);
        }
        i += len;
        ty
    };
    while let Some(t) = toks.get(i) {
        if t.is("?") {
            ty = Ty::new("?", vec![ty]);
            i += 1;
        } else if t.is("Function") && toks.get(i + 1).is_some_and(|g| g.group("(")) {
            ty = function(Dialect::Dart, &toks[i + 1], Some(ty), depth);
            i += 2;
        } else {
            break;
        }
    }
    (ty, i)
}

fn zig(toks: &[Tok], depth: u8) -> (Ty, usize) {
    let mut i = 0;
    while let Some(t) = toks.get(i) {
        if t.is("?") {
            let (inner, len) = zig(&toks[i + 1..], depth + 1);
            return (Ty::new("?", vec![inner]), i + 1 + len);
        }
        if t.is("!") {
            let (inner, len) = zig(&toks[i + 1..], depth + 1);
            return (Ty::new("!", vec![inner]), i + 1 + len);
        }
        if t.group("[") {
            let (inner, len) = if depth < 30 {
                zig(&toks[i + 1..], depth + 1)
            } else {
                (Ty::default(), 0)
            };
            let ty = if inner.is(&["u8"]) {
                Ty::new("string", Vec::new())
            } else if t.kids().first().is_some_and(|k| k.is("*")) && inner.name.is_empty() {
                Ty::default()
            } else {
                Ty::new("[]", vec![inner])
            };
            return (ty, i + 1 + len);
        }
        let skipped = ["*", "&", "const", "comptime", "noalias", "volatile", "**"]
            .iter()
            .any(|w| t.is(w));
        if !skipped {
            break;
        }
        i += 1;
    }
    if toks.get(i).is_none() {
        return (Ty::default(), i);
    }
    let (mut ty, len) = path(Dialect::Zig, &toks[i..], ".", depth);
    if len == 0 {
        return (Ty::default(), i);
    }
    i += len;
    if let Some(g) = toks.get(i).filter(|g| g.group("(") && !g.sp) {
        ty.args = split(g.kids(), ",")
            .into_iter()
            .map(|p| read(Dialect::Zig, p, depth + 1).0)
            .collect();
        i += 1;
    }
    if ty.is(&["struct"]) && toks.get(i).is_some_and(|g| g.group("{")) {
        i += 1;
    }
    if toks.get(i).is_some_and(|t| t.is("!")) {
        let (inner, len) = read(Dialect::Zig, &toks[i + 1..], depth + 1);
        return (Ty::new("!", vec![inner]), i + 1 + len);
    }
    (ty, i)
}

fn php(toks: &[Tok]) -> (Ty, usize) {
    let mut i = 0;
    let mut null = false;
    let mut all: Vec<Ty> = Vec::new();
    while let Some(t) = toks.get(i) {
        if t.is("?") {
            null = true;
        } else if let Some(id) = t.id().filter(|id| !id.starts_with('$')) {
            if id.eq_ignore_ascii_case("null") {
                null = true;
            } else {
                let mut ty = Ty::new(id.rsplit('\\').next().unwrap_or(id), Vec::new());
                ty.path = id.trim_start_matches('\\').replace('\\', ".");
                all.push(ty);
            }
        } else if !(t.is("|") || t.is("&")) || toks.get(i + 1).is_some_and(starts_dollar) {
            break;
        }
        i += 1;
    }
    let ty = match all.len() {
        0 => Ty::default(),
        1 => all.remove(0),
        _ => Ty::new("|", all),
    };
    if null && !ty.name.is_empty() {
        return (Ty::new("?", vec![ty]), i);
    }
    (ty, i)
}

fn starts_dollar(t: &Tok) -> bool {
    t.id().is_some_and(|id| id.starts_with('$'))
}

/// Names, outer label and type of one parameter, without its default.
pub(crate) fn name_and_type(d: Dialect, toks: &[Tok]) -> (Vec<Rc<str>>, Option<Rc<str>>, Ty) {
    let none = Ty::default();
    match d {
        Dialect::Rust | Dialect::Zig => {
            let Some(at) = toks.iter().position(|t| t.is(":")) else {
                if d == Dialect::Zig {
                    return (Vec::new(), None, ty(d, toks));
                }
                return (pattern_names(toks), None, none);
            };
            (pattern_names(&toks[..at]), None, ty(d, &toks[at + 1..]))
        }
        Dialect::Swift => {
            let at = toks.iter().position(|t| t.is(":"));
            let names = &toks[..at.unwrap_or(toks.len())];
            let of = at.map_or(none, |at| ty(d, &toks[at + 1..]));
            let ids: Vec<Rc<str>> = names
                .iter()
                .filter(|t| t.k == K::Id)
                .map(|t| Rc::clone(&t.s))
                .collect();
            let label = ids.first().cloned();
            let name = ids.last().cloned();
            (name.into_iter().collect(), label, of)
        }
        Dialect::Cpp => {
            let (of, len) = read(d, toks, 0);
            let name = toks
                .get(len)
                .filter(|t| t.k == K::Id)
                .map(|t| Rc::clone(&t.s));
            (name.into_iter().collect(), None, of)
        }
        Dialect::Dart => {
            let own =
                toks.len() > 2 && (toks[0].is("this") || toks[0].is("super")) && toks[1].is(".");
            if own {
                return (vec![Rc::clone(&toks[2].s)], Some(Rc::from("this")), none);
            }
            let ids = toks.iter().filter(|t| t.k == K::Id).count();
            if ids == 1 && toks.len() == 1 {
                return (vec![Rc::clone(&toks[0].s)], None, none);
            }
            let (of, len) = read(d, toks, 0);
            match toks.get(len).filter(|t| t.k == K::Id) {
                Some(t) => (vec![Rc::clone(&t.s)], None, of),
                None => (
                    toks.last()
                        .filter(|t| t.k == K::Id)
                        .map(|t| Rc::clone(&t.s))
                        .into_iter()
                        .collect(),
                    None,
                    none,
                ),
            }
        }
        Dialect::Php => {
            let mods = skip_words(
                toks,
                &["public", "private", "protected", "readonly", "static"],
            );
            let of = ty(d, &toks[mods..]);
            let name = toks
                .iter()
                .find(|t| starts_dollar(t))
                .map(|t| Rc::clone(&t.s));
            let label = (mods > 0).then(|| Rc::from("own"));
            (name.into_iter().collect(), label, of)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::lex::lex_part;
    use super::*;

    fn show(d: Dialect, src: &str) -> String {
        ty(d, &lex_part(d, src, 1)).show()
    }

    #[test]
    fn types_of_every_language() {
        for (d, src, want) in [
            (
                Dialect::Rust,
                "&'a mut Vec<Option<u32>>",
                "Vec<Option<u32>>",
            ),
            (
                Dialect::Rust,
                "web::Json<(u32, String)>",
                "web.Json<()<u32,String>>",
            ),
            (Dialect::Rust, "[u8; 4]", "[]<u8>"),
            (Dialect::Rust, "impl Fn(u8) -> bool + Send", "fn<u8,bool>"),
            (Dialect::Cpp, "const std::vector<User>&", "std.vector<User>"),
            (Dialect::Cpp, "unsigned long long", "long"),
            (Dialect::Cpp, "const char *", "string"),
            (Dialect::Swift, "[String: [Int]]?", "?<{}<String,[]<Int>>>"),
            (
                Dialect::Swift,
                "(User?, Error?) -> Void",
                "fn<?<User>,?<Error>,Void>",
            ),
            (
                Dialect::Dart,
                "Future<List<User?>>",
                "Future<List<?<User>>>",
            ),
            (Dialect::Zig, "!?[]const u8", "!<?<string>>"),
            (Dialect::Zig, "[]const User", "[]<User>"),
            (Dialect::Zig, "std.ArrayList(User)", "std.ArrayList<User>"),
            (Dialect::Php, "?\\App\\User", "?<App.User>"),
            (Dialect::Php, "int|null", "?<int>"),
        ] {
            assert_eq!(show(d, src), want, "{src}");
        }
    }

    #[test]
    fn parameters_of_every_language() {
        for (d, src, name, label, of) in [
            (
                Dialect::Rust,
                "Path(id): Path<u32>",
                "id",
                None,
                "Path<u32>",
            ),
            (Dialect::Cpp, "const User& user", "user", None, "User"),
            (Dialect::Swift, "for id: Int", "id", Some("for"), "Int"),
            (Dialect::Dart, "String name", "name", None, "String"),
            (Dialect::Dart, "this.name", "name", Some("this"), ""),
            (Dialect::Zig, "req: *Request", "req", None, "Request"),
            (
                Dialect::Php,
                "private readonly Foo $foo",
                "$foo",
                Some("own"),
                "Foo",
            ),
        ] {
            let (names, got, ty) = name_and_type(d, &lex_part(d, src, 1));
            assert_eq!(names.last().map(|n| &**n), Some(name), "{src}");
            assert_eq!(got.as_deref(), label, "{src}");
            assert_eq!(ty.show(), of, "{src}");
        }
    }
}
