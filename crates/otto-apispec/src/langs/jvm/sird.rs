//! Play: routers written in Scala, which a routes file includes by their class.
//! Only the patterns of their routes are read:
//! `case GET(p"/${int(id)}" ? q_o"full=$full") => ...`.

use serde_json::{json, Value};

use crate::langs::oo::handler::Reading;
use crate::langs::oo::ir::last_part;
use crate::model::Place;

const VERBS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

/// A value taken out of a request.
#[derive(Debug, PartialEq)]
struct Taken {
    place: Place,
    name: String,
    ty: &'static str,
    needed: bool,
    list: bool,
}

/// One route of a router, or the text of one whose path is worked out.
#[derive(Debug, PartialEq)]
pub(crate) struct Case {
    pub method: String,
    pub path: Option<String>,
    pub line: u32,
    /// What comes after the arrow, such as `controller.show(id)`.
    pub calls: String,
    taken: Vec<Taken>,
}

impl Case {
    pub fn read(&self, reading: &mut Reading) {
        for t in &self.taken {
            let mut schema: Value = json!({ "type": t.ty });
            if t.list {
                schema = json!({"type": "array", "items": schema});
            }
            reading.param(t.place, &t.name, schema, t.needed);
        }
    }
}

/// The file and the text of the class a routes file names, with the number of its
/// first line.
fn class<'a>(files: &'a [(String, String)], name: &str) -> Option<(&'a str, &'a str, usize)> {
    let short = last_part(name);
    let pkg = name.rsplit_once('.').map_or("", |(p, _)| p);
    let mut found: Vec<(&str, &str, usize, bool)> = Vec::new();
    for (rel, text) in files {
        let starts = ["class ", "object ", "trait "].iter().find_map(|word| {
            text.match_indices(word).find_map(|(at, _)| {
                let rest = text[at + word.len()..].strip_prefix(short)?;
                let ends = !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_');
                ends.then_some(at)
            })
        });
        let Some(at) = starts else { continue };
        let packages: Vec<&str> = text[..at]
            .lines()
            .filter_map(|l| l.trim().strip_prefix("package "))
            .map(str::trim)
            .collect();
        let line = text[..at].matches('\n').count() + 1;
        // The next class at the start of a line is another one.
        let end = text[at..]
            .match_indices('\n')
            .map(|(i, _)| at + i + 1)
            .find(|i| {
                let next = &text[*i..];
                let words = ["class ", "object ", "trait ", "final class ", "case class "];
                words.iter().any(|w| next.starts_with(w))
            })
            .unwrap_or(text.len());
        found.push((rel, &text[at..end], line, packages.join(".") == pkg));
    }
    let named = found.iter().find(|f| f.3);
    let only = || match found.as_slice() {
        [only] => Some(only),
        _ => None,
    };
    let (rel, text, line, _) = named.or_else(only)?;
    Some((*rel, *text, *line))
}

/// The routes of the class a routes file names. None when there is no such class.
pub(crate) fn routes(files: &[(String, String)], name: &str) -> Option<(String, Vec<Case>)> {
    let (rel, text, first) = class(files, name)?;
    let mut out = Vec::new();
    for (at, _) in text.match_indices("case ") {
        let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
        if text[start..at].contains("//") {
            continue;
        }
        let rest = &text[at + "case ".len()..];
        let Some((patterns, after)) = rest.split_once("=>") else {
            continue;
        };
        let line = first + text[..at].matches('\n').count();
        let calls = after.trim_start().lines().next().unwrap_or("").trim();
        for verb in VERBS {
            for (i, _) in patterns.match_indices(&format!("{verb}(")) {
                let begins = patterns[..i]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '"');
                if !begins {
                    continue;
                }
                let inner = inside(&patterns[i + verb.len()..]);
                out.push(one(verb, inner, u32::try_from(line).unwrap_or(1), calls));
            }
        }
    }
    Some((rel.to_owned(), out))
}

/// The text between a bracket at the start and the one that closes it.
fn inside(text: &str) -> &str {
    let mut depth = 0;
    for (i, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return &text[1.min(i)..i];
        }
    }
    text
}

fn one(verb: &str, inner: &str, line: u32, calls: &str) -> Case {
    let mut taken = Vec::new();
    let path = quoted(inner, "p").map(|text| template(text, &mut taken));
    let marks = [
        ("q", true, false),
        ("q_?", false, false),
        ("q_o", false, false),
        ("q_s", false, true),
    ];
    for (mark, needed, list) in marks {
        let mut rest = inner;
        while let Some(text) = quoted(rest, mark) {
            let mut own = Vec::new();
            if let Some((name, value)) = text.split_once('=') {
                template(value, &mut own);
                let ty = own.first().map_or("string", |t: &Taken| t.ty);
                taken.push(Taken {
                    place: Place::Query,
                    name: name.to_owned(),
                    ty,
                    needed,
                    list,
                });
            }
            let at = rest.find(text).map_or(rest.len(), |i| i + text.len());
            rest = &rest[at..];
        }
    }
    Case {
        method: verb.to_owned(),
        path,
        line,
        calls: calls.to_owned(),
        taken,
    }
}

/// The text of `p"..."`, with this mark before the quotes.
fn quoted<'a>(text: &'a str, mark: &str) -> Option<&'a str> {
    let start = format!("{mark}\"");
    let (at, _) = text.match_indices(&start).find(|(i, _)| {
        let before = text[..*i].chars().next_back();
        before.is_none_or(|c| !c.is_alphanumeric() && c != '_')
    })?;
    let rest = &text[at + start.len()..];
    rest.find('"').map(|end| &rest[..end])
}

/// `/$id/${int(page)}/$file*` with its values in braces.
fn template(text: &str, taken: &mut Vec<Taken>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let written = match rest.strip_prefix('{') {
            Some(inner) => {
                let end = inner.find('}').unwrap_or(inner.len());
                rest = inner.get(end + 1..).unwrap_or("");
                &inner[..end]
            }
            None => {
                let end = rest
                    .find(|c: char| !c.is_alphanumeric() && c != '_')
                    .unwrap_or(rest.len());
                let (name, tail) = rest.split_at(end);
                rest = tail;
                name
            }
        };
        let (kind, name) = match written.split_once('(') {
            Some((kind, name)) => (kind.trim(), name.trim_end_matches(')').trim()),
            None => ("", written.trim()),
        };
        let ty = match kind {
            "int" | "long" => "integer",
            "float" | "double" => "number",
            "bool" => "boolean",
            _ => "string",
        };
        out.push_str(&format!("{{{name}}}"));
        taken.push(Taken {
            place: Place::Path,
            name: name.to_owned(),
            ty,
            needed: true,
            list: false,
        });
        // A pattern the value has to fit, or the rest of the path.
        rest = rest.strip_prefix('*').unwrap_or(rest);
        if let Some(pattern) = rest.strip_prefix('<') {
            rest = pattern.split_once('>').map_or("", |(_, tail)| tail);
        }
    }
    out.push_str(rest);
    out
}
