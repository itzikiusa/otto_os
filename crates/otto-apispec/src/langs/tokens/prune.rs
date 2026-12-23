//! Reads code for one address: the branches it can't take are left out.

use std::cell::Cell;
use std::rc::Rc;

use super::out::{authy, scheme_text, text_of, Locals};
use super::syn::{walk_all, Arg, Arm, Ex, Func, Program, E, X};

/// Whether a condition holds, as far as it is known.
pub(crate) type Judge<'a> = &'a dyn Fn(&X) -> Option<bool>;

fn holds(x: &X, leaf: Judge<'_>) -> Option<bool> {
    match &x.e {
        E::Not(a) => holds(a, leaf).map(|b| !b),
        E::Bool(b) => Some(*b),
        E::Bin(op, a, b) if matches!(&**op, "&&" | "and") => match (holds(a, leaf), holds(b, leaf))
        {
            (Some(false), _) | (_, Some(false)) => Some(false),
            (Some(true), Some(true)) => Some(true),
            _ => None,
        },
        E::Bin(op, a, b) if matches!(&**op, "||" | "or") => {
            match (holds(a, leaf), holds(b, leaf)) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            }
        }
        _ => leaf(x),
    }
}

/// The statements that can run, and whether the last one leaves the function.
pub(crate) fn reached(body: &[X], leaf: Judge<'_>) -> (Vec<X>, bool) {
    let mut out = Vec::new();
    for x in body {
        match &x.e {
            E::Branch(Some(head), arms) if is_if(arms) => {
                let arm = match holds(head, leaf) {
                    Some(true) => arms.first(),
                    Some(false) => arms.get(1),
                    None => {
                        let arms = arms
                            .iter()
                            .map(|a| Arm {
                                pat: Rc::clone(&a.pat),
                                body: Rc::new(reached(&a.body, leaf).0),
                            })
                            .collect();
                        let e = E::Branch(Some(Rc::clone(head)), arms);
                        out.push(Rc::new(Ex { e, line: x.line }));
                        continue;
                    }
                };
                let (inner, ended) = arm.map(|a| reached(&a.body, leaf)).unwrap_or_default();
                out.extend(inner);
                if ended {
                    return (out, true);
                }
            }
            E::Block(inner) => {
                let (inner, ended) = reached(inner, leaf);
                out.extend(inner);
                if ended {
                    return (out, true);
                }
            }
            E::Return(_) => {
                out.push(chosen(x, leaf, 0));
                return (out, true);
            }
            _ => out.push(chosen(x, leaf, 0)),
        }
    }
    (out, false)
}

fn is_if(arms: &[Arm]) -> bool {
    match arms {
        [one] => !one.pat.is_empty(),
        [one, two] => !one.pat.is_empty() && two.pat.is_empty(),
        _ => false,
    }
}

/// An expression with only the side of `a ? b : c` that is taken.
fn chosen(x: &X, leaf: Judge<'_>, depth: u32) -> X {
    if depth > 60 {
        return Rc::clone(x);
    }
    let of = |x: &X| chosen(x, leaf, depth + 1);
    let args = |all: &[Arg]| {
        all.iter()
            .map(|a| Arg {
                label: a.label.clone(),
                v: of(&a.v),
            })
            .collect()
    };
    let e = match &x.e {
        E::Branch(Some(head), arms) => {
            let one = match holds(head, leaf) {
                Some(true) => arms.first(),
                Some(false) => arms.get(1),
                None => None,
            };
            return match one.map(|a| &a.body[..]) {
                Some([only]) => of(only),
                _ => Rc::clone(x),
            };
        }
        E::Call(f, all) => E::Call(of(f), args(all)),
        E::Dot(Some(base), name, gens) => E::Dot(Some(of(base)), Rc::clone(name), gens.clone()),
        E::Return(Some(v)) => E::Return(Some(of(v))),
        E::Let(names, ty, Some(v)) => E::Let(names.clone(), ty.clone(), Some(of(v))),
        E::Assign(to, v) => E::Assign(Rc::clone(to), of(v)),
        E::Other(all) => E::Other(all.iter().map(of).collect()),
        _ => return Rc::clone(x),
    };
    Rc::new(Ex { e, line: x.line })
}

/// The part of a path before its first parameter, and whether there is one.
fn known_part(path: &str) -> (&str, bool) {
    match path.find(['{', ':', '<', '*', '(', '[', '$']) {
        Some(at) => (&path[..at], true),
        None => (path, false),
    }
}

fn starts(path: &str, with: &str) -> Option<bool> {
    let (known, open) = known_part(path);
    if known.len() >= with.len() || !open {
        return Some(known.starts_with(with));
    }
    if with.starts_with(known) {
        None
    } else {
        Some(false)
    }
}

fn equals(path: &str, other: &str) -> Option<bool> {
    let (known, open) = known_part(path);
    if !open {
        return Some(known == other || known.trim_end_matches('/') == other.trim_end_matches('/'));
    }
    if other.starts_with(known) {
        None
    } else {
        Some(false)
    }
}

fn contains(path: &str, other: &str) -> Option<bool> {
    let (known, open) = known_part(path);
    if known.contains(other) {
        return Some(true);
    }
    (!open).then_some(false)
}

/// Whether an expression is the path of the request.
pub(crate) fn is_path(x: &X) -> bool {
    let mut word = String::new();
    let mut at = Rc::clone(x);
    loop {
        let next = match &at.e {
            E::Name(parts, _) => {
                word = parts.last().map(ToString::to_string).unwrap_or(word);
                None
            }
            E::Dot(base, name, _) => {
                word = name.to_string();
                base.clone()
            }
            E::Call(f, _) => Some(Rc::clone(f)),
            E::Index(base, _) => Some(Rc::clone(base)),
            _ => None,
        };
        let lower = word.to_ascii_lowercase();
        let about = ["path", "uri", "url", "target"]
            .iter()
            .any(|w| lower.contains(w));
        // `path_params` is something else.
        if about && !lower.contains("param") && !lower.contains("quer") {
            return true;
        }
        match next {
            Some(next) => at = next,
            None => return false,
        }
    }
}

/// What a comparison of the request's path says about this path.
fn compared(p: &Program, l: &Locals, path: &str, x: &X) -> Option<bool> {
    let text = |x: &X| text_of(p, x, l).filter(|t| t.starts_with('/'));
    let any = |all: &[Option<bool>]| {
        if all.contains(&Some(true)) {
            Some(true)
        } else if all.iter().all(|a| *a == Some(false)) {
            Some(false)
        } else {
            None
        }
    };
    match &x.e {
        E::Bin(op, a, b) if matches!(&**op, "==" | "===" | "!=" | "!==") => {
            let yes = op.starts_with('=');
            // `path.rfind("/x", 0) == 0`, `strncmp(path, "/x", 2) == 0`
            if let (E::Call(..), E::Num(0)) = (&a.e, &b.e) {
                return called(p, l, path, a, true).map(|v| v == yes);
            }
            let (on, other) = if is_path(a) { (a, b) } else { (b, a) };
            let other = text(other).filter(|_| is_path(on))?;
            equals(path, &other).map(|v| v == yes)
        }
        E::Bin(op, a, b) if &**op == "in" && is_path(a) => {
            let (E::List(all) | E::Tuple(all)) = &b.e else {
                return None;
            };
            any(&all
                .iter()
                .map(|x| equals(path, &text(x)?))
                .collect::<Vec<_>>())
        }
        E::Call(..) => called(p, l, path, x, false),
        _ => None,
    }
}

fn called(p: &Program, l: &Locals, path: &str, x: &X, zero: bool) -> Option<bool> {
    let E::Call(f, args) = &x.e else { return None };
    let (on, name) = match &f.e {
        E::Dot(Some(on), name, _) => (Some(on), &**name),
        E::Name(parts, _) => (None, &**parts.last()?),
        _ => return None,
    };
    let texts: Vec<String> = args
        .iter()
        .filter_map(|a| text_of(p, &a.v, l))
        .filter(|t| t.starts_with('/'))
        .collect();
    let about = on.is_some_and(is_path) || args.iter().any(|a| is_path(&a.v));
    let one = texts.first().filter(|_| about && texts.len() == 1)?;
    let short: String = name
        .chars()
        .filter(|c| *c != '_')
        .collect::<String>()
        .to_ascii_lowercase();
    match (short.as_str(), zero) {
        ("startswith" | "hasprefix" | "strstartswith", false)
        | ("rfind" | "find" | "indexof" | "strncmp" | "compare" | "strpos", true) => {
            starts(path, one)
        }
        ("equals" | "eq", false) | ("strcmp", true) => equals(path, one),
        ("contains" | "includes" | "strcontains", false) => contains(path, one),
        _ => None,
    }
}

/// Whether code has something to do with logging in.
fn asks(body: &[X]) -> bool {
    let mut hit = false;
    walk_all(body, &mut |x| {
        hit |= match &x.e {
            E::Str(s) => scheme_text(s).is_some(),
            E::Num(n) => *n == 401,
            E::Name(parts, _) => parts.last().is_some_and(|n| about_login(n)),
            E::Dot(_, name, _) => about_login(name),
            _ => false,
        };
    });
    hit
}

fn about_login(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("unauthorized") || authy(&lower)
}

/// Whether what a function in front of the routes asks for concerns this path.
/// It may let some paths through, or look only at a part of them.
pub(crate) fn concerns(p: &Program, f: &Func, path: &str) -> bool {
    let body = f.body();
    let l = Locals::of(f);
    let told = Cell::new(false);
    let leaf = |x: &X| {
        let v = compared(p, &l, path, x);
        told.set(told.get() || v.is_some());
        v
    };
    let (left, _) = reached(&body, &leaf);
    !told.get() || asks(&left) || !asks(&body)
}
