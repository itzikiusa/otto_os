//! Handlers that take the rest of the path apart themselves.
//!
//! A listener of the C++ REST SDK gets every address below its own. The handler
//! splits what follows into segments and looks at their number and at their
//! text. Such a handler is read once for each form the rest can have.

use std::collections::BTreeSet;

use crate::langs::tokens::out::{text_of, Locals};
use crate::langs::tokens::prune::reached;
use crate::langs::tokens::syn::{walk_all, Func, Program, E, X};

/// One segment: a text the handler asks for, or any other.
#[derive(Clone, PartialEq)]
enum Seg {
    Is(String),
    Any,
}

pub(super) struct Shape {
    /// What follows the address of the listener.
    pub path: String,
    /// What the handler does with such a path.
    pub body: Vec<X>,
}

/// Whether a function gives the segments of a path: that of the library, or one
/// of the program that ends in it.
fn splits(p: &Program, name: &str) -> bool {
    name == "split_path"
        || p.named(name).any(|f| {
            f.body().last().is_some_and(|x| {
            let E::Return(Some(x)) = &x.e else {
                return false;
            };
            let E::Call(f, _) = &x.e else { return false };
            matches!(&f.e, E::Name(parts, _) if parts.last().is_some_and(|n| &**n == "split_path"))
        })
        })
}

struct Rest<'a> {
    p: &'a Program,
    l: Locals,
}

impl Rest<'_> {
    /// What a variable was set to.
    fn origin<'x>(&'x self, x: &'x X) -> &'x X {
        let mut x = x;
        for _ in 0..5 {
            let E::Name(parts, _) = &x.e else { break };
            match self.l.vars.get(&parts[0]) {
                Some((_, Some(v))) if parts.len() == 1 => x = v,
                _ => break,
            }
        }
        x
    }

    /// Whether a value is the list of segments.
    fn list(&self, x: &X) -> bool {
        match &self.origin(x).e {
            E::Call(f, _) => match &f.e {
                E::Name(parts, _) => parts.last().is_some_and(|n| splits(self.p, n)),
                _ => false,
            },
            _ => false,
        }
    }

    /// A question about the list as a whole: `paths.size()`.
    fn asked(&self, x: &X, names: &[&str]) -> bool {
        let E::Call(f, args) = &self.origin(x).e else {
            return false;
        };
        let E::Dot(Some(on), name, _) = &f.e else {
            return false;
        };
        args.is_empty() && names.contains(&&**name) && self.list(on)
    }

    /// The index when an expression is one segment.
    fn segment(&self, x: &X) -> Option<usize> {
        let (on, at) = match &self.origin(x).e {
            E::Index(on, args) => (on, args.first()?),
            E::Call(f, args) => match &f.e {
                E::Dot(Some(on), name, _) if &**name == "at" => (on, args.first()?),
                E::Dot(Some(on), name, _) if &**name == "front" && self.list(on) => return Some(0),
                _ => return None,
            },
            _ => return None,
        };
        let E::Num(n) = at.v.e else { return None };
        self.list(on).then(|| usize::try_from(n).ok()).flatten()
    }

    /// A comparison of the number of segments, with that number on the left.
    fn counted<'x>(&self, x: &'x X) -> Option<(&'x str, usize)> {
        let E::Bin(op, a, b) = &x.e else { return None };
        let (n, op) = match (&a.e, &b.e) {
            (_, E::Num(n)) if self.asked(a, &["size", "length"]) => (n, &**op),
            (E::Num(n), _) if self.asked(b, &["size", "length"]) => {
                let turned = match &**op {
                    "<" => ">",
                    ">" => "<",
                    "<=" => ">=",
                    ">=" => "<=",
                    same => same,
                };
                (n, turned)
            }
            _ => return None,
        };
        Some((op, usize::try_from(*n).ok()?))
    }

    /// A comparison of one segment with a text.
    fn named(&self, x: &X) -> Option<(bool, usize, String)> {
        let E::Bin(op, a, b) = &x.e else { return None };
        let yes = match &**op {
            "==" => true,
            "!=" => false,
            _ => return None,
        };
        let (i, other) = match (self.segment(a), self.segment(b)) {
            (Some(i), None) => (i, b),
            (None, Some(i)) => (i, a),
            _ => return None,
        };
        Some((yes, i, text_of(self.p, other, &self.l)?))
    }

    fn holds(&self, shape: &[Seg], x: &X) -> Option<bool> {
        if self.asked(x, &["empty"]) {
            return Some(shape.is_empty());
        }
        if let Some((op, n)) = self.counted(x) {
            let len = shape.len();
            return Some(match op {
                "==" => len == n,
                "!=" => len != n,
                "<" => len < n,
                ">" => len > n,
                "<=" => len <= n,
                ">=" => len >= n,
                _ => return None,
            });
        }
        let (yes, i, text) = self.named(x)?;
        let same = match shape.get(i) {
            Some(Seg::Is(s)) => *s == text,
            Some(Seg::Any) | None => false,
        };
        Some(same == yes)
    }

    /// The name of a segment: that of the variable it is kept in.
    fn name(&self, i: usize) -> String {
        let mut names: Vec<&str> = self
            .l
            .vars
            .iter()
            .filter(|(_, (_, v))| v.as_ref().is_some_and(|v| self.segment(v) == Some(i)))
            .map(|(name, _)| &**name)
            .collect();
        names.sort_unstable();
        match names.first() {
            Some(name) => (*name).to_owned(),
            None if i == 0 => "path".to_owned(),
            None => format!("path{}", i + 1),
        }
    }
}

/// Every form of the path a handler tells apart; none when it does not split
/// the path.
pub(super) fn shapes(p: &Program, f: &Func) -> Vec<Shape> {
    let body = f.body();
    let rest = Rest {
        p,
        l: Locals::of(f),
    };
    let mut longest = 0;
    let mut texts: BTreeSet<(usize, String)> = BTreeSet::new();
    walk_all(&body, &mut |x| {
        if rest.asked(x, &["empty"]) {
            longest = longest.max(1);
        }
        if let Some((_, n)) = rest.counted(x) {
            longest = longest.max(n);
        }
        if let Some(i) = rest.segment(x) {
            longest = longest.max(i + 1);
        }
        if let Some((_, i, text)) = rest.named(x) {
            texts.insert((i, text));
        }
    });
    if longest == 0 {
        return Vec::new();
    }
    let mut all: Vec<Vec<Seg>> = vec![Vec::new()];
    let mut last = all.clone();
    for i in 0..longest.min(4) {
        let known = texts
            .iter()
            .filter(|(at, _)| *at == i)
            .map(|(_, t)| Seg::Is(t.clone()));
        let ways: Vec<Seg> = std::iter::once(Seg::Any).chain(known).collect();
        last = last
            .iter()
            .flat_map(|shape| {
                ways.iter().map(|way| {
                    let mut next = shape.clone();
                    next.push(way.clone());
                    next
                })
            })
            .take(60)
            .collect();
        all.extend(last.iter().cloned());
    }
    all.into_iter()
        .map(|shape| {
            let (body, _) = reached(&body, &|x| rest.holds(&shape, x));
            let path = shape.iter().enumerate().map(|(i, seg)| match seg {
                Seg::Is(text) => format!("/{text}"),
                Seg::Any => format!("/{{{}}}", rest.name(i)),
            });
            Shape {
                path: path.collect(),
                body,
            }
        })
        .collect()
}
