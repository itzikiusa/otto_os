//! Path patterns of the JavaScript frameworks, turned into plain templates.

use serde_json::{json, Value};

/// One path a pattern stands for.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Form {
    /// With {name} for parameters.
    pub path: String,
    /// What the pattern says about its parameters.
    pub types: Vec<(String, Value)>,
    /// What the router demands of them: a regular expression or its own word.
    pub patterns: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Dialect {
    /// path-to-regexp up to 6: :id?, :id(\\d+), *, (.*).
    Colon,
    /// path-to-regexp 8: {/:id}, *rest.
    Braces,
    /// find-my-way: :id(\\d+), :a-:b, a star at the end; :: is a colon.
    Radix,
    /// Restify up to 6: a segment is a parameter or text, :id(\\d+).
    Segments,
    /// Hono: :id{[0-9]+}, :id?, *.
    Hono,
    /// Hapi: {id}, {id?}, {rest*}, {pair*2}.
    Hapi,
    /// h3 and Nitro: :id, *, **, **:rest.
    H3,
}

/// Pieces of a path, each with the texts it can be.
type Parts = Vec<Vec<String>>;

pub(super) fn forms(dialect: Dialect, raw: &str) -> Result<Vec<Form>, String> {
    let mut read = Reader {
        chars: raw.chars().collect(),
        at: 0,
        dialect,
        types: Vec::new(),
        patterns: Vec::new(),
        wild: 0,
        pieces: 0,
    };
    let parts = read.parts(false)?;
    let types = read.types;
    let demanded = read.patterns;
    let mut out: Vec<Form> = Vec::new();
    let has_optional = parts.iter().any(|p| p.len() > 1);
    for path in products(&parts) {
        let mut path = if path.starts_with('/') {
            path
        } else {
            format!("/{path}")
        };
        while path.contains("//") {
            path = path.replace("//", "/");
        }
        if has_optional && path.len() > 1 {
            path = path.trim_end_matches('/').to_owned();
            if path.is_empty() {
                path.push('/');
            }
        }
        let used = types
            .iter()
            .filter(|(name, _)| path.contains(&format!("{{{name}}}")))
            .cloned()
            .collect();
        let form = Form {
            path,
            types: used,
            patterns: Vec::new(),
        };
        if !out.contains(&form) {
            out.push(form);
        }
    }
    for form in &mut out {
        form.patterns = demanded
            .iter()
            .filter(|(name, _)| form.path.contains(&format!("{{{name}}}")))
            .cloned()
            .collect();
    }
    Ok(out)
}

/// Marks around the name and the pattern of a group, and a slash inside it.
const GROUP: char = '\u{1}';
const RULE: char = '\u{2}';
const GROUP_END: char = '\u{3}';
const RULE_SLASH: char = '\u{4}';

/// The path of a regular expression that a server compares by itself:
/// ^/pens/(\d+)$ is /pens/{p0}.
pub(super) fn regex_template(rule: &str) -> Option<String> {
    let marked = plain_regex(rule)?;
    let mut out = String::new();
    let mut rest = marked.as_str();
    while let Some((before, group)) = rest.split_once(GROUP) {
        let (name, after) = group.split_once(RULE)?;
        out.push_str(before);
        let own = if name.chars().all(|c| c.is_ascii_digit()) {
            format!("p{name}")
        } else {
            name.to_owned()
        };
        out.push_str(&format!("{{{own}}}"));
        rest = after.split_once(GROUP_END)?.1;
    }
    out.push_str(rest);
    out.starts_with('/').then_some(out)
}

/// A route given as a regular expression that is plain text and groups, each
/// inside one segment: /^\/pens\/(\d+)$/. The groups are marked, so that a prefix
/// can be put before it like before any other path. None for everything else,
/// also when the expression fits in the middle of a path.
pub(super) fn plain_regex(rule: &str) -> Option<String> {
    let core: Vec<char> = rule.strip_prefix('^')?.strip_suffix('$')?.chars().collect();
    let mut out = String::new();
    let mut number = 0;
    let mut at = 0;
    while at < core.len() {
        let c = core[at];
        at += 1;
        match c {
            '\\' => {
                let next = *core.get(at)?;
                if next.is_alphanumeric() {
                    return None;
                }
                out.push(next);
                at += 1;
            }
            '(' => {
                if out.ends_with(GROUP_END) {
                    return None;
                }
                let length = core[at..].iter().position(|c| *c == ')')?;
                let mut inner: String = core[at..at + length].iter().collect();
                at += length + 1;
                let mut name = number.to_string();
                number += 1;
                if let Some(rest) = inner.strip_prefix("?<") {
                    let (own, rule) = rest.split_once('>')?;
                    name = own.to_owned();
                    inner = rule.to_owned();
                }
                if !one_segment(&inner) || name.is_empty() || name.contains(['=', '!']) {
                    return None;
                }
                let inner = inner.replace('/', &RULE_SLASH.to_string());
                out.extend([
                    GROUP.to_string(),
                    name,
                    RULE.to_string(),
                    inner,
                    GROUP_END.to_string(),
                ]);
            }
            '/' | '-' | '_' | '~' => out.push(c),
            c if c.is_alphanumeric() => out.push(c),
            _ => return None,
        }
    }
    (out.starts_with('/') && !core.is_empty()).then_some(out)
}

/// \d+, [a-z]{2}, [^/]+: one kind of character, never a slash.
fn one_segment(rule: &str) -> bool {
    let (kind, times) = if let Some(rest) = rule.strip_prefix('[') {
        let Some((set, times)) = rest.split_once(']') else {
            return false;
        };
        let excluded = set.strip_prefix('^');
        let slash = set.contains('/');
        if excluded.is_some() != slash || set.contains(['[', '\\']) && set.contains("\\S") {
            return false;
        }
        ("[", times)
    } else {
        match rule.get(..2) {
            Some("\\d" | "\\w") => ("\\", &rule[2..]),
            _ => return false,
        }
    };
    let counted = times
        .strip_prefix('{')
        .and_then(|t| t.strip_suffix('}'))
        .is_some_and(|t| !t.starts_with('0') && t.chars().all(|c| c.is_ascii_digit() || c == ','));
    !kind.is_empty() && (matches!(times, "" | "+") || counted)
}

struct Reader {
    chars: Vec<char>,
    at: usize,
    dialect: Dialect,
    types: Vec<(String, Value)>,
    patterns: Vec<(String, String)>,
    wild: u32,
    pieces: u32,
}

impl Reader {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn name(&mut self) -> String {
        // path-to-regexp 8 allows a quoted name.
        if self.dialect == Dialect::Braces && self.peek() == Some('"') {
            self.at += 1;
            let start = self.at;
            while self.peek().is_some_and(|c| c != '"') {
                self.at += 1;
            }
            let name = self.chars[start..self.at].iter().collect();
            self.at += 1;
            return name;
        }
        let start = self.at;
        if matches!(self.dialect, Dialect::Radix | Dialect::Segments) {
            // Everything up to a mark belongs to the name.
            let whole = self.dialect == Dialect::Segments;
            while self.peek().is_some_and(|c| {
                !matches!(c, '/' | '(' | '?') && (whole || !matches!(c, '-' | '.'))
            }) {
                self.at += 1;
            }
            let name: String = self.chars[start..self.at].iter().collect();
            return name.split(':').next().unwrap_or_default().to_owned();
        }
        while self
            .peek()
            .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$')
        {
            self.at += 1;
        }
        self.chars[start..self.at].iter().collect()
    }

    /// The text up to the closing bracket that belongs to this opening one.
    fn enclosed(&mut self, open: char, close: char) -> Option<String> {
        if self.peek() != Some(open) {
            return None;
        }
        let start = self.at + 1;
        let mut depth = 0;
        while let Some(c) = self.peek() {
            if c == '\\' {
                self.at += 2;
                continue;
            }
            if c == open {
                depth += 1;
            } else if c == close {
                depth -= 1;
            }
            self.at += 1;
            if depth == 0 {
                return Some(self.chars[start..self.at - 1].iter().collect());
            }
        }
        None
    }

    fn wildcard(&mut self) -> String {
        self.wild += 1;
        if self.wild == 1 {
            "wildcard".to_owned()
        } else {
            format!("wildcard_{}", self.wild)
        }
    }

    fn param(&mut self, out: &mut Parts, name: &str, regex: Option<&str>, optional: bool) {
        if let Some(regex) = regex {
            self.patterns.push((name.to_owned(), regex.to_owned()));
        }
        if let Some(schema) = regex.and_then(regex_schema) {
            self.types.push((name.to_owned(), schema));
        }
        let mut text = format!("{{{name}}}");
        if optional {
            // The slash before an optional parameter goes with it.
            if let Some([last]) = out.last_mut().map(Vec::as_mut_slice) {
                if last.ends_with('/') {
                    last.pop();
                    text.insert(0, '/');
                }
            }
            out.push(vec![String::new(), text]);
            return;
        }
        out.push(vec![text]);
    }

    fn parts(&mut self, inside: bool) -> Result<Parts, String> {
        let mut out: Parts = Vec::new();
        while let Some(c) = self.peek() {
            if c == GROUP {
                let rest: String = self.chars[self.at + 1..]
                    .iter()
                    .take_while(|c| **c != GROUP_END)
                    .collect();
                self.at += rest.chars().count() + 2;
                if let Some((name, rule)) = rest.split_once(RULE) {
                    let rule = rule.replace(RULE_SLASH, "/");
                    self.param(&mut out, name, Some(&rule), false);
                }
                continue;
            }
            match (self.dialect, c) {
                (Dialect::Hapi, '{') => {
                    let inner = self.enclosed('{', '}').ok_or("An open bracket.")?;
                    if let Some((name, count)) = inner.split_once('*') {
                        match count.parse::<usize>() {
                            // Several segments, which the handler gets as one.
                            Ok(count) if count > 0 => {
                                self.param(&mut out, name, None, false);
                            }
                            _ => {
                                let name = if name.is_empty() {
                                    self.wildcard()
                                } else {
                                    name.to_owned()
                                };
                                self.param(&mut out, &name, None, false);
                            }
                        }
                    } else {
                        let optional = inner.ends_with('?');
                        self.param(&mut out, inner.trim_end_matches('?'), None, optional);
                    }
                }
                (Dialect::Hapi, _) => self.literal(&mut out, c),
                (Dialect::Braces, '{') => {
                    self.at += 1;
                    let group = self.parts(true)?;
                    // A group is there as a whole or not at all.
                    let mut choices = vec![String::new()];
                    choices.extend(products(&group));
                    out.push(choices);
                }
                (Dialect::Braces, '}') if inside => {
                    self.at += 1;
                    return Ok(out);
                }
                (Dialect::Braces, '*') => {
                    self.at += 1;
                    let name = self.name();
                    let name = if name.is_empty() {
                        self.wildcard()
                    } else {
                        name
                    };
                    self.param(&mut out, &name, None, false);
                }
                (Dialect::Braces, '(' | ')' | '[' | ']' | '?' | '+' | '!') => {
                    return Err("The path is a pattern without an OpenAPI form.".to_owned());
                }
                (Dialect::Segments, _) if c != '[' && (c != ':' || !out_ends_open(&out)) => {
                    if "*+?()[]|\\".contains(c) {
                        return Err("The path is a pattern without an OpenAPI form.".to_owned());
                    }
                    self.literal(&mut out, c);
                }
                (Dialect::Colon | Dialect::Braces, '\\') => {
                    self.at += 1;
                    if let Some(next) = self.peek() {
                        self.literal(&mut out, next);
                    }
                }
                (Dialect::Radix, ':') if self.chars.get(self.at + 1) == Some(&':') => {
                    self.at += 1;
                    self.literal(&mut out, ':');
                }
                (_, ':') => {
                    self.at += 1;
                    let name = self.name();
                    if name.is_empty() {
                        push_text(&mut out, ':');
                        continue;
                    }
                    let regex = match self.dialect {
                        Dialect::Hono => self.enclosed('{', '}'),
                        Dialect::Braces => None,
                        _ => self.enclosed('(', ')'),
                    };
                    let mut optional = false;
                    if self.dialect != Dialect::Braces {
                        match self.peek() {
                            Some('?') => {
                                optional = true;
                                self.at += 1;
                            }
                            Some('*' | '+') if self.dialect == Dialect::Colon => self.at += 1,
                            _ => {}
                        }
                    }
                    self.param(&mut out, &name, regex.as_deref(), optional);
                }
                (_, '*') => {
                    while self.peek() == Some('*') {
                        self.at += 1;
                    }
                    let mut name = String::new();
                    if self.dialect == Dialect::H3 && self.peek() == Some(':') {
                        self.at += 1;
                        name = self.name();
                    }
                    if name.is_empty() {
                        name = self.wildcard();
                    }
                    self.param(&mut out, &name, None, false);
                }
                (Dialect::Colon, '(') => {
                    let inner = self.enclosed('(', ')').unwrap_or_default();
                    if inner != ".*" && inner != ".+" {
                        return Err("The path is a pattern without an OpenAPI form.".to_owned());
                    }
                    let name = self.wildcard();
                    self.param(&mut out, &name, None, false);
                }
                // [a-f0-9]{8}: any text of some kind, without a name for it
                (Dialect::Colon | Dialect::Segments, '[') => {
                    let Some(text) = self.piece() else {
                        return Err("The path is a pattern without an OpenAPI form.".to_owned());
                    };
                    self.pieces += 1;
                    let name = format!("part_{}", self.pieces);
                    self.param(&mut out, &name, Some(&text), false);
                }
                (Dialect::Colon, '?' | '+' | ']') => {
                    return Err("The path is a pattern without an OpenAPI form.".to_owned());
                }
                _ => self.literal(&mut out, c),
            }
        }
        Ok(out)
    }

    /// A set of characters and how many of them.
    fn piece(&mut self) -> Option<String> {
        let start = self.at;
        self.at += 2;
        while *self.chars.get(self.at)? != ']' {
            self.at += if self.chars[self.at] == '\\' { 2 } else { 1 };
        }
        self.at += 1;
        match self.peek() {
            Some('*' | '+') => self.at += 1,
            Some('{') => {
                while self.peek()? != '}' {
                    self.at += 1;
                }
                self.at += 1;
            }
            _ => {}
        }
        Some(self.chars.get(start..self.at)?.iter().collect())
    }

    fn literal(&mut self, out: &mut Parts, c: char) {
        push_text(out, c);
        self.at += 1;
    }
}

/// Every text the pieces can make together, shortest choice first.
fn products(parts: &Parts) -> Vec<String> {
    let mut out = vec![String::new()];
    for choices in parts {
        let mut next: Vec<String> = Vec::new();
        for base in &out {
            for choice in choices {
                next.push(format!("{base}{choice}"));
            }
        }
        next.truncate(64);
        out = next;
    }
    out
}

/// Whether a new segment starts here.
fn out_ends_open(out: &Parts) -> bool {
    out.last()
        .is_none_or(|p| p.last().is_none_or(|text| text.ends_with('/')))
}

fn push_text(out: &mut Parts, c: char) {
    match out.last_mut().map(Vec::as_mut_slice) {
        Some([text]) if !text.ends_with('}') => text.push(c),
        _ => out.push(vec![c.to_string()]),
    }
}

/// What a regular expression on a parameter says about it.
pub(super) fn regex_schema(regex: &str) -> Option<Value> {
    let core = regex.trim_start_matches('^').trim_end_matches('$');
    match core {
        "\\d+" | "[0-9]+" | "\\d*" | "[1-9]\\d*" | "-?\\d+" => {
            return Some(json!({"type": "integer"}));
        }
        ".*" | ".+" | "[^/]+" | "" => return None,
        _ => {}
    }
    let words: Vec<&str> = core.split('|').collect();
    if words.len() > 1
        && words
            .iter()
            .all(|w| !w.is_empty() && w.chars().all(|c| c.is_alphanumeric() || "-_".contains(c)))
    {
        return Some(json!({"type": "string", "enum": words}));
    }
    Some(json!({"type": "string", "pattern": format!("^{core}$")}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_regular_expression_of_text_and_groups_is_a_path() {
        let read = |rule: &str| {
            Some(
                forms(Dialect::Colon, &format!("/dock{}", plain_regex(rule)?))
                    .unwrap()
                    .remove(0),
            )
        };
        let one = read(r"^\/pens\/(\d+)-(?<side>[a-z]{2})$").unwrap();
        assert_eq!(one.path, "/dock/pens/{0}-{side}");
        assert_eq!(one.patterns[0], ("0".to_owned(), r"\d+".to_owned()));
        assert_eq!(read(r"^/pens/([^/]+)/x$").unwrap().path, "/dock/pens/{0}/x");
        for other in [
            r"^\/pens",
            r"\/pens$",
            r"^\/(a|b)$",
            r"^\/pens(\/\d+)?$",
            r"^\/(\d+)(\w+)$",
            r"^\/pens\/(.+)$",
            r"^\/pe.s$",
        ] {
            assert!(plain_regex(other).is_none(), "{other}");
        }
    }

    fn paths(dialect: Dialect, raw: &str) -> Vec<String> {
        forms(dialect, raw)
            .unwrap()
            .into_iter()
            .map(|f| f.path)
            .collect()
    }

    #[test]
    fn the_older_express_forms_are_read() {
        let d = Dialect::Colon;
        assert_eq!(paths(d, "/users/:id"), ["/users/{id}"]);
        assert_eq!(paths(d, "/users/:id?"), ["/users", "/users/{id}"]);
        assert_eq!(paths(d, "/flights/:from-:to"), ["/flights/{from}-{to}"]);
        assert_eq!(paths(d, "/files/*"), ["/files/{wildcard}"]);
        assert_eq!(paths(d, "/files/(.*)"), ["/files/{wildcard}"]);
        assert!(forms(d, "/ab?cd").is_err());
        assert_eq!(paths(d, "/up/[0-f]+/:id"), ["/up/{part_1}/{id}"]);
        assert_eq!(paths(d, "/up/[a-f]{8}-[a-f]{4}"), ["/up/{part_1}-{part_2}"]);
        assert!(forms(d, "/up/[a-f").is_err());
        let typed = forms(d, "/orders/:id(\\d+)").unwrap();
        assert_eq!(typed[0].path, "/orders/{id}");
        assert_eq!(
            typed[0].types,
            [("id".to_owned(), json!({"type": "integer"}))]
        );
    }

    #[test]
    fn the_newer_express_forms_are_read() {
        let d = Dialect::Braces;
        assert_eq!(paths(d, "/files/*path"), ["/files/{path}"]);
        assert_eq!(paths(d, "/list{/:page}"), ["/list", "/list/{page}"]);
        assert_eq!(
            paths(d, "/f/:name{.:ext}"),
            ["/f/{name}", "/f/{name}.{ext}"]
        );
        assert_eq!(paths(d, "/a{/:b{/:c}}"), ["/a", "/a/{b}", "/a/{b}/{c}"]);
        assert!(forms(d, "/x(\\d+)").is_err());
    }

    #[test]
    fn hapi_hono_and_h3_have_their_own_forms() {
        assert_eq!(paths(Dialect::Hapi, "/a/{id?}"), ["/a", "/a/{id}"]);
        assert_eq!(paths(Dialect::Hapi, "/a/{rest*}"), ["/a/{rest}"]);
        assert_eq!(paths(Dialect::Hapi, "/a/{p*2}"), ["/a/{p}"]);
        assert_eq!(
            paths(Dialect::Hono, "/p/:date{[0-9]+}/:t?"),
            ["/p/{date}", "/p/{date}/{t}"]
        );
        assert_eq!(paths(Dialect::H3, "/docs/**:slug"), ["/docs/{slug}"]);
    }

    #[test]
    fn find_my_way_and_the_older_restify() {
        let d = Dialect::Radix;
        assert_eq!(paths(d, "/time/::now"), ["/time/:now"]);
        assert_eq!(paths(d, "/crates::batch"), ["/crates:batch"]);
        assert_eq!(paths(d, "/near/:lat-:lng"), ["/near/{lat}-{lng}"]);
        assert_eq!(
            paths(d, "/at/:hour(^\\d+)h:minute(^\\d+)m"),
            ["/at/{hour}h{minute}m"]
        );
        assert_eq!(paths(d, "/crates/:id?"), ["/crates", "/crates/{id}"]);
        assert_eq!(paths(d, "/files/*"), ["/files/{wildcard}"]);
        let d = Dialect::Segments;
        assert_eq!(
            paths(d, "/crates/:crate-id/a:b"),
            ["/crates/{crate-id}/a:b"]
        );
        assert_eq!(paths(d, "/crates/:id([0-9]+)"), ["/crates/{id}"]);
        assert!(forms(d, "/crates/.*").is_err());
    }
}
