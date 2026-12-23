//! The re module on texts that are known, such as a path that is changed into
//! another notation before its route is added.

use super::interp::{Given, Py};
use crate::ast::Nd;
use crate::langs::script::pattern::{filled_python, Match, Pattern};
use crate::langs::script::value::{Http, Val};

/// Where the groups of a match are kept.
pub(super) const MATCH: &str = "%match";

fn match_value(one: Match) -> Val {
    let group = |g: &Option<String>| g.as_ref().map_or(Val::Null, Val::str);
    let mut out = vec![
        (MATCH.to_owned(), Val::Bool(true)),
        ("0".to_owned(), Val::str(&one.whole)),
    ];
    for (i, text) in one.groups.iter().enumerate() {
        out.push(((i + 1).to_string(), group(text)));
    }
    for (name, i) in &one.names {
        out.push((name.clone(), group(&one.groups[*i])));
    }
    Val::map(out)
}

impl Py {
    /// re.compile(rule).sub(...): the pattern and the word.
    pub(super) fn compiled_call(
        &self,
        callee: &Val,
        given: &Given,
        at: Option<&Nd>,
    ) -> Option<Val> {
        let (of, word) = callee.as_member()?;
        let (maker, args, named) = of.as_call()?;
        let (pkg, name) = maker.ext_name()?;
        if !matches!(pkg, "re" | "regex")
            || !name.ends_with("compile")
            || args.len() + named.len() > 1
        {
            return None;
        }
        let mut whole = vec![args.first()?.clone()];
        whole.extend(given.args.iter().cloned());
        let given = Given {
            args: whole,
            named: given.named.clone(),
        };
        self.pattern_call(word, &given, at)
    }

    /// re.sub(rule, to, text) and the like. None when something is not known.
    pub(super) fn pattern_call(&self, word: &str, given: &Given, at: Option<&Nd>) -> Option<Val> {
        let rule = given.text(0, "pattern")?;
        let flags = given.name("flags").is_some();
        if flags {
            return None;
        }
        let read = |rule: &str| Pattern::read(rule, "");
        match word {
            "sub" | "subn" => {
                let text = given.text(2, "string")?;
                let to = given.get(1, "repl")?;
                let most = given
                    .get(3, "count")
                    .and_then(|c| c.as_int())
                    .filter(|c| *c > 0);
                let most = most.map_or(1_000, |c| c as usize);
                let made = read(&rule)?.replaced(&text, most, |one| match to.as_str() {
                    Some(to) => filled_python(&to, one),
                    None => {
                        let found = match_value(Match {
                            start: one.start,
                            end: one.end,
                            whole: one.whole.clone(),
                            groups: one.groups.clone(),
                            names: one.names.clone(),
                        });
                        self.call_val(
                            &to,
                            Given {
                                args: vec![found],
                                ..Given::default()
                            },
                            at,
                        )
                        .as_str()
                    }
                })?;
                (word == "sub").then(|| Val::str(made))
            }
            "match" | "search" | "fullmatch" => {
                if given.get(1, "string")?.as_http() == Some(&Http::Method) {
                    return None;
                }
                let text = given.text(1, "string")?;
                let rule = match word {
                    "match" => format!("^(?:{rule})"),
                    "fullmatch" => format!("^(?:{rule})$"),
                    _ => rule,
                };
                let found = read(&rule)?.places(&text, 1)?;
                Some(found.into_iter().next().map_or(Val::Null, match_value))
            }
            "findall" => {
                let text = given.text(1, "string")?;
                let found = read(&rule)?.places(&text, 1_000)?;
                let group = |g: &Option<String>| Val::str(g.as_deref().unwrap_or(""));
                let one = |m: Match| match m.groups.as_slice() {
                    [] => Val::str(&m.whole),
                    [only] => group(only),
                    many => Val::tuple(many.iter().map(group).collect()),
                };
                Some(Val::list(found.into_iter().map(one).collect()))
            }
            "split" => {
                let text = given.text(1, "string")?;
                let found = read(&rule)?.places(&text, 1_000)?;
                if found
                    .iter()
                    .any(|m| m.end == m.start || !m.groups.is_empty())
                {
                    return None;
                }
                let chars: Vec<char> = text.chars().collect();
                let mut out = Vec::new();
                let mut from = 0;
                for one in found {
                    out.push(Val::str(chars[from..one.start].iter().collect::<String>()));
                    from = one.end;
                }
                out.push(Val::str(chars[from..].iter().collect::<String>()));
                Some(Val::list(out))
            }
            _ => None,
        }
    }

    /// m.group(1), m.groups() and m.groupdict().
    pub(super) fn match_call(&self, found: &Val, name: &str, given: &Given) -> Option<Val> {
        found.entry(MATCH)?;
        let rows: Vec<(String, Val)> = found
            .entries()
            .into_iter()
            .filter(|(k, _)| k != MATCH)
            .collect();
        let number = |key: &str| key.parse::<usize>().is_ok();
        Some(match name {
            "group" => {
                let mut out: Vec<Val> = Vec::new();
                for key in &given.args {
                    out.push(found.entry(&key.display()?).unwrap_or(Val::Null));
                }
                match out.len() {
                    0 => found.entry("0")?,
                    1 => out.remove(0),
                    _ => Val::tuple(out),
                }
            }
            "groups" => Val::tuple(
                rows.into_iter()
                    .filter(|(k, _)| number(k) && k != "0")
                    .map(|(_, v)| v)
                    .collect(),
            ),
            "groupdict" => Val::map(rows.into_iter().filter(|(k, _)| !number(k)).collect()),
            _ => return None,
        })
    }
}
