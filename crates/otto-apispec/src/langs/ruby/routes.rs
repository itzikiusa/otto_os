//! What the three routers of Ruby have in common.

use std::rc::Rc;

use super::parse::{ask, Ruby};
use crate::langs::tokens::out::{text_of, Locals, Login, Sink};
use crate::langs::tokens::syn::{Arg, Func, E, X};
use crate::langs::tokens::value::source;
use crate::model::{Param, Reply, Request, Scheme};

/// A route with everything that was said about it outside of its handler.
#[derive(Clone, Default)]
pub(super) struct Route {
    pub fw: &'static str,
    pub methods: Vec<String>,
    pub path: String,
    pub file: u32,
    pub line: u32,
    pub handler: Option<Rc<Func>>,
    /// The handler as people name it.
    pub name: String,
    /// Functions that run before it.
    pub before: Vec<Rc<Func>>,
    pub logins: Vec<Login>,
    /// Patterns of its parameters.
    pub hints: Vec<(String, String)>,
    pub params: Vec<Param>,
    pub request: Option<Request>,
    pub replies: Vec<Reply>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub deprecated: bool,
    /// Whether values are answered as JSON when nothing else is said.
    pub json: bool,
    /// The type of what is answered when nothing else is said.
    pub mime: Option<String>,
    /// The host the route is bound to.
    pub host: Option<String>,
    /// `params` also holds the fields of a JSON body.
    pub parsed: bool,
    /// What a mounted API was given.
    pub config: Option<X>,
    /// Variables of the code around the handler, such as that of a loop.
    pub vars: Locals,
    /// Conditions the route names: `login: true`.
    pub asked: Vec<String>,
}

/// A place whose routes could not be read.
pub(super) struct Unread {
    pub file: u32,
    pub line: u32,
    pub text: String,
    pub why: &'static str,
}

#[derive(Default)]
pub(super) struct Routes {
    pub all: Vec<Route>,
    pub unread: Vec<Unread>,
}

impl Routes {
    pub fn look(&mut self, file: u32, x: &X, why: &'static str) {
        let mut text = source(x);
        if let Some(line) = text.find('\n') {
            text.truncate(line);
        }
        self.unread.push(Unread {
            file,
            line: x.line,
            text,
            why,
        });
    }
}

pub(super) const RUN_TIME: &str = "The path of this route is only known at run time.";

/// An application below a path, with what stands in front of it.
#[derive(Clone)]
pub(super) struct Mount {
    pub class: String,
    pub at: String,
    /// Classes of middleware.
    pub guards: Vec<String>,
}

/// The login a middleware asks for.
pub(super) fn guard(r: &Ruby, sink: &Sink<'_>, name: &str) -> Login {
    if name == "Rack.Auth.Basic" {
        return Login::Needs(vec![Scheme::Basic]);
    }
    let class = r.class(name, "").map(|c| c.name.clone());
    let call = class.and_then(|c| r.method(&c, "call").cloned());
    match call {
        Some(f) => sink.login_in(name, &[&f.src]),
        None => sink.login_in(name, &[]),
    }
}

/// Middleware that puts the fields of a JSON body into `params`.
pub(super) fn parses_json(name: &str) -> bool {
    let last = name.rsplit('.').next().unwrap_or(name);
    matches!(
        last,
        "JSONBodyParser" | "PostBodyContentTypeParser" | "JsonBodyParser"
    )
}

pub(super) fn verb(name: &str) -> Option<&'static str> {
    Some(match name {
        "get" => "GET",
        "post" => "POST",
        "put" => "PUT",
        "patch" => "PATCH",
        "delete" => "DELETE",
        "options" => "OPTIONS",
        "head" => "HEAD",
        _ => return None,
    })
}

/// The text of an expression, with what loops and constants give.
pub(super) fn text(r: &Ruby, x: &X, l: &Locals) -> Option<String> {
    text_at(r, x, l, 0)
}

/// Names that may stand for each other in a circle, or for very long texts.
const MAX_DEPTH: u32 = 40;

fn text_at(r: &Ruby, x: &X, l: &Locals, depth: u32) -> Option<String> {
    if depth > MAX_DEPTH {
        return None;
    }
    let text = |r: &Ruby, x: &X, l: &Locals| text_at(r, x, l, depth + 1);
    match &x.e {
        E::Cat(all) => all.iter().map(|x| text(r, x, l)).collect(),
        E::Num(n) => Some(n.to_string()),
        E::Call(..) | E::Dot(..) => match ask(x)? {
            (Some(on), "to_s" | "to_sym" | "freeze" | "dup" | "strip" | "html_safe", _) => {
                text(r, on, l)
            }
            (Some(on), "downcase" | "underscore", _) => Some(text(r, on, l)?.to_lowercase()),
            (Some(on), "upcase", _) => Some(text(r, on, l)?.to_uppercase()),
            (Some(on), "dasherize", _) => Some(text(r, on, l)?.replace('_', "-")),
            (Some(on), "tr" | "gsub" | "sub" | "delete_prefix" | "delete_suffix", args) => {
                let on = text(r, on, l)?;
                let mut args = super::parse::plain(args).map(|x| text(r, x, l));
                let first = args.next()??;
                Some(match (ask(x)?.1, args.next()) {
                    ("delete_prefix", _) => on.strip_prefix(&*first).unwrap_or(&on).to_owned(),
                    ("delete_suffix", _) => on.strip_suffix(&*first).unwrap_or(&on).to_owned(),
                    ("sub", Some(to)) => on.replacen(&*first, &to?, 1),
                    // More than one letter each would be a table of letters.
                    ("tr", Some(to)) if first.chars().count() > 1 && to.is_some() => return None,
                    (_, Some(to)) => on.replace(&*first, &to?),
                    _ => return None,
                })
            }
            (Some(on), "join", args) if on.path().as_deref() == Some("File") => {
                let all: Option<Vec<String>> =
                    super::parse::plain(args).map(|x| text(r, x, l)).collect();
                let mut out = String::new();
                for (i, part) in all?.iter().enumerate() {
                    if i == 0 {
                        out.push_str(part);
                    } else {
                        out.truncate(out.trim_end_matches('/').len());
                        out.push('/');
                        out.push_str(part.trim_start_matches('/'));
                    }
                }
                Some(out)
            }
            (Some(on), "join", args) => {
                let by = match super::parse::plain(args).next() {
                    Some(x) => text(r, x, l)?,
                    None => String::new(),
                };
                let all: Option<Vec<String>> =
                    items(r, on, l)?.iter().map(|x| text(r, x, l)).collect();
                Some(all?.join(&by))
            }
            (Some(on), "pluralize", _) => Some(r.plural(&text(r, on, l)?)),
            (Some(on), "singularize", _) => Some(r.singular(&text(r, on, l)?)),
            // `ENV.fetch('FEED', '/feed')`: what holds when nothing is set.
            (Some(on), "fetch", args) if on.path().as_deref() == Some("ENV") => {
                let usual = super::parse::plain(args).nth(1).cloned();
                let block = || super::parse::block_of(args)?.body().last().cloned();
                text(r, &usual.or_else(block)?, l)
            }
            _ => None,
        },
        // `row[:path]` of a hash that is written out.
        E::Index(on, args) => {
            let name = on
                .path()
                .or_else(|| ask(on).map(|(_, name, _)| name.to_owned()))?;
            let (_, Some(v)) = l.vars.get(name.as_str())? else {
                return None;
            };
            let key = text(r, &args.first()?.v, l)?;
            let E::Map(all) = &v.e else { return None };
            let (_, v) = all
                .iter()
                .find(|(k, _)| text(r, k, l).as_ref() == Some(&key))?;
            text(r, v, l)
        }
        E::Bin(op, a, b) if &**op == "||" => text(r, a, l).or_else(|| text(r, b, l)),
        E::Name(parts, _) => {
            let own = || text(r, &meant(r, x, l)?, l);
            if parts.len() > 1 {
                own().or_else(|| text_of(&r.p, x, l))
            } else {
                text_of(&r.p, x, l).or_else(own)
            }
        }
        _ => text_of(&r.p, x, l),
    }
}

/// What a variable or a constant was set to. `Shop::Api::PATH` is that of the
/// class with this name, seen from the classes of the file.
fn meant(r: &Ruby, x: &X, l: &Locals) -> Option<X> {
    let E::Name(parts, _) = &x.e else { return None };
    let (last, outer) = parts.split_last()?;
    if outer.is_empty() {
        if let Some((_, Some(v))) = l.vars.get(last) {
            return Some(Rc::clone(v));
        }
        return r.p.global(None, last, l.file)?.value.clone();
    }
    let here = r.classes.iter().filter(|c| c.file == l.file);
    let here = here.max_by_key(|c| c.name.len());
    let class = r.class(&outer.join("."), here.map_or("", |c| &c.name));
    let class = class.map(|c| c.name.as_str());
    let all = r.p.globals.get(last)?;
    let own = all
        .iter()
        .find(|g| class.is_some() && g.owner.as_deref() == class);
    let g = own.or_else(|| r.p.global(outer.last().map(|o| &**o), last, l.file))?;
    g.value.clone()
}

/// Code given in place of an application: `->(env) { [200, {}, []] }`, also by
/// the name of a constant.
pub(super) fn code(r: &Ruby, x: &X, l: &Locals) -> Option<Rc<Func>> {
    if let E::Fun(f) = &x.e {
        return Some(Rc::clone(f));
    }
    if let Some((_, "proc" | "lambda" | "new", args)) = ask(x) {
        return super::parse::block_of(args).cloned();
    }
    let E::Name(parts, _) = &x.e else { return None };
    let (last, outer) = parts.split_last()?;
    let g = r.p.global(outer.last().map(|o| &**o), last, l.file)?;
    match &g.value.as_ref()?.e {
        E::Fun(f) => Some(Rc::clone(f)),
        E::Call(..) => {
            let (_, name, args) = ask(g.value.as_ref()?)?;
            let block = super::parse::block_of(args).cloned();
            block.filter(|_| matches!(name, "proc" | "lambda" | "new"))
        }
        _ => None,
    }
}

/// The elements of a list that is written out.
pub(super) fn items(r: &Ruby, x: &X, l: &Locals) -> Option<Vec<X>> {
    items_at(r, x, l, 0)
}

fn items_at(r: &Ruby, x: &X, l: &Locals, depth: u32) -> Option<Vec<X>> {
    if depth > MAX_DEPTH {
        return None;
    }
    let items = |r: &Ruby, x: &X, l: &Locals| items_at(r, x, l, depth + 1);
    match &x.e {
        E::List(all) => Some(all.clone()),
        // `*names`
        E::Other(all) if all.len() == 1 => items(r, &all[0], l),
        E::Map(all) => Some(
            all.iter()
                .map(|(k, v)| {
                    let e = E::List(vec![Rc::clone(k), Rc::clone(v)]);
                    Rc::new(crate::langs::tokens::syn::Ex { e, line: x.line })
                })
                .collect(),
        ),
        E::Name(..) => items(r, &meant(r, x, l)?, l),
        E::Bin(op, a, b) if &**op == "+" || &**op == "|" => {
            let mut all = items(r, a, l)?;
            all.extend(items(r, b, l)?);
            Some(all)
        }
        E::Call(..) | E::Dot(..) => match ask(x)? {
            (Some(on), "freeze" | "to_a" | "dup" | "uniq" | "sort" | "compact" | "reverse", _) => {
                items(r, on, l)
            }
            (Some(on), which @ ("keys" | "values"), _) => {
                let at = usize::from(which == "values");
                let part = |x: &X| match &x.e {
                    E::List(pair) => pair.get(at).cloned(),
                    _ => None,
                };
                items(r, on, l)?.iter().map(part).collect()
            }
            _ => None,
        },
        _ => None,
    }
}

/// The texts of one value or of a list.
pub(super) fn texts(r: &Ruby, x: &X, l: &Locals) -> Vec<String> {
    match items(r, x, l) {
        Some(all) => all.iter().filter_map(|x| text(r, x, l)).collect(),
        None => text(r, x, l).into_iter().collect(),
    }
}

/// Run something for every element of `list.each do |x| .. end`. Gives false
/// when this is no such loop.
pub(super) fn each(r: &Ruby, x: &X, l: &Locals, run: &mut dyn FnMut(&Rc<Func>, &Locals)) -> bool {
    let Some((Some(on), how @ ("each" | "each_pair" | "map" | "each_with_index"), args)) = ask(x)
    else {
        return false;
    };
    let (Some(f), Some(all)) = (super::parse::block_of(args), items(r, on, l)) else {
        return false;
    };
    for one in all.iter().take(200) {
        let mut inner = l.clone();
        let mut set = |name: &Rc<str>, v: &X| {
            inner
                .vars
                .insert(Rc::clone(name), (None, Some(Rc::clone(v))));
        };
        let counted = how == "each_with_index";
        let params = &f.params[..f.params.len().min(if counted { 1 } else { usize::MAX })];
        match (params, &one.e) {
            ([only], _) => {
                if let Some(name) = only.names.first() {
                    set(name, one);
                }
            }
            (many, E::List(parts)) => {
                for (prm, v) in many.iter().zip(parts) {
                    if let Some(name) = prm.names.first() {
                        set(name, v);
                    }
                }
            }
            _ => {}
        }
        run(f, &inner);
    }
    true
}

/// `id: /\d+/` and the like as pairs of a name and a pattern.
pub(super) fn patterns<'a>(args: impl Iterator<Item = (&'a str, &'a X)>) -> Vec<(String, String)> {
    args.filter_map(|(name, x)| {
        let pattern = pattern(x)?;
        Some((name.to_owned(), pattern))
    })
    .collect()
}

/// The text of a pattern between slashes.
pub(super) fn pattern(x: &X) -> Option<String> {
    let E::Call(f, args) = &x.e else { return None };
    if f.path().as_deref() != Some("Regexp") {
        return None;
    }
    match &args.first()?.v.e {
        E::Str(s) => Some(s.to_string()),
        _ => None,
    }
}

pub(super) fn labels(args: &[Arg]) -> impl Iterator<Item = (&str, &X)> {
    args.iter()
        .filter_map(|a| Some((a.label.as_deref()?, &a.v)))
        .filter(|(name, _)| *name != "&")
}

/// Both parts of a path with one slash between them.
pub(super) fn under(prefix: &str, path: &str) -> String {
    let path = path.trim_matches('/');
    let prefix = prefix.trim_end_matches('/');
    match (prefix.is_empty(), path.is_empty()) {
        (true, true) => String::new(),
        (false, true) => prefix.to_owned(),
        // `(/:locale)/posts` starts with a slash of its own.
        _ if path.starts_with("(/") => format!("{prefix}{path}"),
        _ => format!("{prefix}/{path}"),
    }
}

/// Every path one with `(..)` parts stands for, without `(.:format)`.
pub(super) fn optional(path: &str) -> Vec<String> {
    let path = path
        .replace("(.:format)", "")
        .replace("(.json)", "")
        .replace("(.:format", "(");
    let mut out = vec![path];
    for _ in 0..6 {
        let Some(at) = out.iter().position(|p| p.contains('(') && p.contains(')')) else {
            break;
        };
        let one = out.remove(at);
        let Some(close) = one.find(')') else { break };
        let Some(open) = one[..close].rfind('(') else {
            out.push(one.replacen(')', "", 1));
            continue;
        };
        let with = format!(
            "{}{}{}",
            &one[..open],
            &one[open + 1..close],
            &one[close + 1..]
        );
        let without = format!("{}{}", &one[..open], &one[close + 1..]);
        for p in [without, with] {
            let p = p.replace("//", "/");
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_parts() {
        assert_eq!(optional("/posts/:id(.:format)"), ["/posts/:id"]);
        assert_eq!(optional("(/:locale)/a"), ["/a", "/:locale/a"]);
        assert_eq!(optional("/a(/:b(/:c))"), ["/a", "/a/:b", "/a/:b/:c"]);
    }
}
