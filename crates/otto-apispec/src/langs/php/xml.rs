//! The XML files Symfony takes routes from, as the same values as its YAML files.

use std::collections::HashMap;

use serde_yaml::{Mapping, Value as Yaml};

/// One element with what is in it.
#[derive(Default)]
pub(super) struct Node {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub text: String,
    pub kids: Vec<Node>,
    pub line: u32,
}

impl Node {
    pub fn attr(&self, name: &str) -> Option<&str> {
        let one = self.attrs.iter().find(|(n, _)| n == name)?;
        Some(&one.1)
    }

    fn named<'n>(&'n self, name: &'n str) -> impl Iterator<Item = &'n Node> {
        self.kids.iter().filter(move |k| k.name == name)
    }

    /// `<default key="a">b</default>` as pairs.
    fn pairs(&self, name: &str) -> Mapping {
        let all = self.named(name).filter_map(|k| {
            let key = k.attr("key").or_else(|| k.attr("id"))?;
            Some((Yaml::from(key), Yaml::from(k.text.trim())))
        });
        all.collect()
    }
}

fn plain(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// The attributes in `route id="a" path="/b"`.
fn attributes(mut rest: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    while let Some((name, after)) = rest.split_once('=') {
        let after = after.trim_start();
        let Some(quote) = after.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            break;
        };
        let Some((value, next)) = after[1..].split_once(quote) else {
            break;
        };
        out.push((name.trim().to_owned(), plain(value)));
        rest = next;
    }
    out
}

/// The elements of a file, as far as it is well formed.
pub(super) fn elements(text: &str) -> Node {
    let mut open = vec![Node::default()];
    let mut at = 0;
    let mut line = 1;
    while let Some(start) = text[at..].find('<').map(|i| at + i) {
        let before = &text[at..start];
        line += before.matches('\n').count() as u32;
        if let Some(top) = open.last_mut() {
            top.text.push_str(&plain(before));
        }
        let rest = &text[start..];
        let end = ["<!--", "<![CDATA["]
            .iter()
            .zip(["-->", "]]>"])
            .find(|(mark, _)| rest.starts_with(**mark))
            .map_or(">", |(_, end)| end);
        let Some(len) = rest.find(end) else { break };
        let whole = &rest[..len + end.len()];
        if let (Some(inner), Some(top)) = (whole.strip_prefix("<![CDATA["), open.last_mut()) {
            top.text.push_str(inner.trim_end_matches("]]>"));
        } else if whole.starts_with("</") {
            if open.len() > 1 {
                let done = open.pop().unwrap_or_default();
                if let Some(top) = open.last_mut() {
                    top.kids.push(done);
                }
            }
        } else if !whole.starts_with("<!") && !whole.starts_with("<?") {
            let inner = whole.trim_start_matches('<').trim_end_matches('>');
            let closed = inner.ends_with('/');
            let inner = inner.trim_end_matches('/');
            let (name, attrs) = inner.split_once(char::is_whitespace).unwrap_or((inner, ""));
            let node = Node {
                name: name.rsplit(':').next().unwrap_or(name).to_owned(),
                attrs: attributes(attrs),
                line,
                ..Node::default()
            };
            if closed {
                if let Some(top) = open.last_mut() {
                    top.kids.push(node);
                }
            } else if open.len() < 40 {
                open.push(node);
            } else {
                break;
            }
        }
        line += whole.matches('\n').count() as u32;
        at = start + whole.len();
    }
    while open.len() > 1 {
        let done = open.pop().unwrap_or_default();
        if let Some(top) = open.last_mut() {
            top.kids.push(done);
        }
    }
    open.pop().unwrap_or_default()
}

/// A value that may be stated once, or once per language.
fn per_language(node: &Node, name: &str) -> Option<Yaml> {
    if let Some(one) = node.attr(name) {
        return Some(Yaml::from(one));
    }
    let all: Mapping = node
        .named(name)
        .filter_map(|k| Some((Yaml::from(k.attr("locale")?), Yaml::from(k.text.trim()))))
        .collect();
    (!all.is_empty()).then_some(Yaml::Mapping(all))
}

fn entries(node: &Node, all: &mut Mapping, lines: &mut HashMap<String, u32>) {
    for k in &node.kids {
        if k.name == "when" {
            entries(k, all, lines);
            continue;
        }
        if k.name != "route" && k.name != "import" {
            continue;
        }
        let mut one = Mapping::new();
        for (from, to) in [
            ("resource", "resource"),
            ("type", "type"),
            ("methods", "methods"),
            ("controller", "controller"),
            ("name-prefix", "name_prefix"),
            ("format", "format"),
            ("locale", "locale"),
            ("pattern", "pattern"),
        ] {
            if let Some(v) = k.attr(from) {
                one.insert(Yaml::from(to), Yaml::from(v));
            }
        }
        for name in ["path", "prefix", "host"] {
            if let Some(v) = per_language(k, name) {
                one.insert(Yaml::from(name), v);
            }
        }
        if k.attr("trailing-slash-on-root") == Some("false") {
            one.insert(Yaml::from("trailing_slash_on_root"), Yaml::from(false));
        }
        for (from, to) in [("default", "defaults"), ("requirement", "requirements")] {
            let pairs = k.pairs(from);
            if !pairs.is_empty() {
                one.insert(Yaml::from(to), Yaml::Mapping(pairs));
            }
        }
        let name = match k.attr("id") {
            Some(id) => id.to_owned(),
            None => format!("{}:{}", k.name, all.len()),
        };
        lines.insert(name.clone(), k.line);
        all.insert(Yaml::from(name), Yaml::Mapping(one));
    }
}

/// The routes of a file with the line of each.
pub(super) fn routes(text: &str) -> (Mapping, HashMap<String, u32>) {
    let mut all = Mapping::new();
    let mut lines = HashMap::new();
    for root in elements(text).kids.iter().filter(|k| k.name == "routes") {
        entries(root, &mut all, &mut lines);
    }
    (all, lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_and_imports() {
        let (all, lines) = routes(
            "<?xml version=\"1.0\"?>\n<!-- <route id=\"no\"/> -->\n<routes xmlns=\"x\">\n\
             <route id=\"a\" path=\"/a/{n}\" methods='GET|PUT'>\n<default key=\"_controller\">X::y</default>\n\
             <requirement key=\"n\">\\d+&lt;</requirement></route>\n\
             <import resource=\"b.xml\"><prefix locale=\"en\">/b</prefix></import></routes>",
        );
        let text = serde_yaml::to_string(&all).expect("text");
        assert_eq!(lines["a"], 4);
        assert_eq!(lines["import:1"], 7);
        assert!(text.contains("_controller: X::y"), "{text}");
        assert!(text.contains("\\d+<"), "{text}");
        assert!(text.contains("en: /b"), "{text}");
        assert!(!text.contains("no:"), "{text}");
        assert!(routes("<a><b").0.is_empty());
    }
}
