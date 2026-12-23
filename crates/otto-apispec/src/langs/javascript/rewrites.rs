//! Paths a Next.js configuration maps to other routes of the application.

use super::interp::Js;
use crate::langs::script::value::Val;
use crate::model::Op;

/// A piece of a pattern of the configuration.
#[derive(Debug, Clone, PartialEq)]
enum Seg {
    Fixed(String),
    One(String),
    /// Any number of segments.
    Rest(String),
}

fn segments(pattern: &str) -> Vec<Seg> {
    pattern
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|seg| {
            let Some(name) = seg.strip_prefix(':') else {
                return Seg::Fixed(seg.to_owned());
            };
            let plain: String = name
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if name.ends_with(['*', '+']) || name.ends_with("(.*)") {
                Seg::Rest(plain)
            } else {
                Seg::One(plain)
            }
        })
        .collect()
}

/// The path under which a route can be reached through a rule, if it can.
fn mapped(source: &[Seg], destination: &[Seg], path: &str) -> Option<String> {
    let own: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let mut bound: Vec<(String, String)> = Vec::new();
    let mut at = 0;
    for seg in destination {
        match seg {
            Seg::Fixed(text) => {
                if own.get(at) != Some(&text.as_str()) {
                    return None;
                }
                at += 1;
            }
            Seg::One(name) => {
                bound.push((name.clone(), (*own.get(at)?).to_owned()));
                at += 1;
            }
            Seg::Rest(name) => {
                bound.push((name.clone(), own.get(at..)?.join("/")));
                at = own.len();
            }
        }
    }
    if at != own.len() {
        return None;
    }
    let mut out = String::new();
    for seg in source {
        let text = match seg {
            Seg::Fixed(text) => text.clone(),
            Seg::One(name) | Seg::Rest(name) => bound
                .iter()
                .find(|(n, _)| n == name)
                .map_or_else(|| format!("{{{name}}}"), |(_, text)| text.clone()),
        };
        if !text.is_empty() {
            out.push('/');
            out.push_str(&text);
        }
    }
    Some(if out.is_empty() { "/".to_owned() } else { out })
}

/// /:path* and nothing before it.
fn is_everything(to: &str) -> bool {
    let rest = to.trim_matches('/');
    rest.starts_with(':') && !rest.contains('/') && rest.ends_with(['*', '+'])
}

impl Js {
    /// The operations of the application under the paths of its rewrites.
    pub fn next_rewrites(&self, file: &str, config: &Val, known: &[Op]) -> Vec<Op> {
        let mut out: Vec<Op> = Vec::new();
        let given = |key: &str| match config.entry(key) {
            Some(run @ Val::Func(_)) => self.call_val(&run, Vec::new(), None),
            Some(other) => other,
            None => Val::Nothing,
        };
        if given("redirects")
            .items()
            .iter()
            .any(|r| r.entry("source").is_some())
        {
            self.notes
                .borrow_mut()
                .insert("Redirects of the Next.js configuration are not listed.".to_owned());
        }
        let rules = given("rewrites");
        let mut all = Vec::new();
        for group in ["beforeFiles", "afterFiles", "fallback"] {
            all.extend(rules.entry(group).map(|g| g.items()).unwrap_or_default());
        }
        if let Val::List(_) = rules {
            all.extend(rules.items());
        }
        let base = match config.entry("basePath") {
            Some(base) if !base.is_nothing() => self.path_text(&base).unwrap_or_default(),
            _ => String::new(),
        };
        for rule in all {
            let (Some(source), Some(destination)) =
                (rule.entry("source"), rule.entry("destination"))
            else {
                continue;
            };
            let own_base = match rule.entry("basePath").and_then(|b| b.as_bool()) {
                Some(false) => "",
                _ => base.as_str(),
            };
            let place = |val: &Val| {
                val.as_sym()
                    .and_then(|s| s.at.as_ref())
                    .map_or_else(|| (file.to_owned(), 1), |at| (at.f.rel.clone(), at.line()))
            };
            let from = match self.path_text(&source) {
                Ok(from) => from,
                Err(code) => {
                    let (rel, line) = place(&source);
                    self.look_at(&rel, line, &code, "The path is only known at run time.");
                    continue;
                }
            };
            let to = match self.path_text(&destination) {
                Ok(to) => to,
                Err(code) => {
                    let (rel, line) = place(&destination);
                    let text = format!("{from} -> {code}");
                    self.look_at(
                        &rel,
                        line,
                        &text,
                        "Where this path leads is only known at run time.",
                    );
                    continue;
                }
            };
            if !to.starts_with('/') {
                self.notes.borrow_mut().insert(
                    "Paths the Next.js configuration forwards to other servers are not listed."
                        .to_owned(),
                );
                continue;
            }
            let to = to.split('?').next().unwrap_or(&to).to_owned();
            if from.contains(['*', '+']) || is_everything(&to) {
                // The same application once more, not routes of its own.
                self.notes.borrow_mut().insert(format!(
                    "The Next.js configuration also answers paths of the form {from}, with the routes of {to}; these are not listed again."
                ));
                continue;
            }
            let from = segments(&format!("{own_base}{from}"));
            let to = segments(&format!("{own_base}{to}"));
            for op in known {
                let Some(path) = mapped(&from, &to, &op.path) else {
                    continue;
                };
                let there = |o: &Op| o.path == path && o.method == op.method;
                if known.iter().any(there) || out.iter().any(there) {
                    continue;
                }
                let mut op = op.clone();
                op.notes.push(format!(
                    "The Next.js configuration leads this path to {}.",
                    op.path
                ));
                op.path = path;
                op.operation_id = None;
                out.push(op);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_lead_to_routes() {
        let map = |from: &str, to: &str, path: &str| mapped(&segments(from), &segments(to), path);
        assert_eq!(
            map("/old/:rest*", "/api/:rest*", "/api/crates/{id}").as_deref(),
            Some("/old/crates/{id}")
        );
        assert_eq!(
            map("/c/:n", "/api/crates/:n", "/api/crates/{id}").as_deref(),
            Some("/c/{id}")
        );
        assert_eq!(map("/c/:n", "/api/crates/:n", "/api/crates"), None);
        assert_eq!(
            map("/feed", "/api/feed", "/api/feed").as_deref(),
            Some("/feed")
        );
    }
}
