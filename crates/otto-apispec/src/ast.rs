//! Owned syntax trees.
//!
//! Tree-sitter nodes borrow their tree, which makes it awkward to keep a node
//! next to the file it came from or to load further files while walking one.
//! Every parsed file is therefore copied into a flat, pre-ordered table, and a
//! node is a cheap handle ([`Nd`]) that keeps its file alive.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

use tree_sitter::Parser;

/// Languages the reader parses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lang {
    Go,
    Js,
    Ts,
    Tsx,
    Java,
    Python,
    Kotlin,
    CSharp,
}

struct Rec {
    kind: &'static str,
    field: Option<&'static str>,
    named: bool,
    start: u32,
    end: u32,
    row: u32,
    /// First child, next sibling and parent; 0 means none (0 is the root).
    first: u32,
    next: u32,
    parent: u32,
    /// Index just past the last descendant.
    stop: u32,
}

/// One parsed source file.
pub(crate) struct SrcFile {
    /// Path relative to the repository root (or the import path of a dependency).
    pub rel: String,
    /// True for a file outside the repository, such as a module-cache dependency.
    pub external: bool,
    /// Key of the package the file belongs to.
    pub pkg: String,
    pub src: String,
    /// The file lies outside what was asked to be read, so its comments are not
    /// passed on.
    pub quiet: Cell<bool>,
    nodes: Vec<Rec>,
    /// Import qualifiers already resolved for this file.
    pub qualifiers: RefCell<HashMap<String, Option<String>>>,
}

/// A node of a [`SrcFile`].
#[derive(Clone)]
pub(crate) struct Nd {
    pub f: Rc<SrcFile>,
    pub i: u32,
}

impl std::fmt::Debug for Nd {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "{}:{} {}", self.f.rel, self.line(), self.kind())
    }
}

impl PartialEq for Nd {
    fn eq(&self, other: &Self) -> bool {
        self.i == other.i && Rc::ptr_eq(&self.f, &other.f)
    }
}

/// Grammar kinds and field names are a small closed set, so each distinct one
/// is kept once for the life of the process.
fn intern(text: &str) -> &'static str {
    static NAMES: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut names = NAMES
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(known) = names.get(text) {
        return known;
    }
    let kept: &'static str = Box::leak(text.to_owned().into_boxed_str());
    names.insert(kept);
    kept
}

/// Parse `src`. `None` only when the grammar cannot be loaded.
pub(crate) fn parse(
    lang: Lang,
    src: String,
    rel: &str,
    pkg: &str,
    external: bool,
) -> Option<Rc<SrcFile>> {
    let language: tree_sitter::Language = match lang {
        Lang::Go => tree_sitter_go::LANGUAGE.into(),
        Lang::Js => tree_sitter_javascript::LANGUAGE.into(),
        Lang::Ts => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
        Lang::Java => tree_sitter_java::LANGUAGE.into(),
        Lang::Python => tree_sitter_python::LANGUAGE.into(),
        Lang::Kotlin => tree_sitter_kotlin_ng::LANGUAGE.into(),
        Lang::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
    };
    let mut parser = Parser::new();
    parser.set_language(&language).ok()?;
    let tree = parser.parse(&src, None)?;

    // By their numbers in the grammar, which are small.
    let mut kinds: Vec<Option<&'static str>> = Vec::new();
    let mut fields: Vec<Option<&'static str>> = Vec::new();
    fn known(
        names: &mut Vec<Option<&'static str>>,
        id: u16,
        name: impl FnOnce() -> &'static str,
    ) -> &'static str {
        let id = usize::from(id);
        if names.len() <= id {
            names.resize(id + 1, None);
        }
        names[id].get_or_insert_with(name)
    }
    let mut nodes: Vec<Rec> = Vec::with_capacity(src.len() / 4 + 8);
    // Open ancestors, each with its most recent child.
    let mut open: Vec<(u32, u32)> = Vec::new();
    let mut cursor = tree.walk();
    'walk: loop {
        let node = cursor.node();
        let idx = nodes.len() as u32;
        let kind = known(&mut kinds, node.kind_id(), || intern(node.kind()));
        let field = cursor.field_id().map(|id| {
            known(&mut fields, id.get(), || {
                intern(cursor.field_name().unwrap_or(""))
            })
        });
        let parent = open.last().map_or(0, |(p, _)| *p);
        nodes.push(Rec {
            kind,
            field,
            named: node.is_named(),
            start: node.start_byte() as u32,
            end: node.end_byte() as u32,
            row: node.start_position().row as u32,
            first: 0,
            next: 0,
            parent,
            stop: idx + 1,
        });
        if let Some((p, last)) = open.last_mut() {
            if *last == 0 {
                nodes[*p as usize].first = idx;
            } else {
                nodes[*last as usize].next = idx;
            }
            *last = idx;
        }
        if cursor.goto_first_child() {
            open.push((idx, 0));
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                break 'walk;
            }
            if let Some((closed, _)) = open.pop() {
                nodes[closed as usize].stop = nodes.len() as u32;
            }
        }
    }
    Some(Rc::new(SrcFile {
        rel: rel.to_owned(),
        external,
        pkg: pkg.to_owned(),
        src,
        quiet: Cell::new(false),
        nodes,
        qualifiers: RefCell::new(HashMap::new()),
    }))
}

/// The root node of a file.
pub(crate) fn root(file: &Rc<SrcFile>) -> Nd {
    Nd {
        f: Rc::clone(file),
        i: 0,
    }
}

fn is_comment(kind: &str) -> bool {
    matches!(kind, "comment" | "line_comment" | "block_comment")
}

impl Nd {
    fn rec(&self) -> &Rec {
        &self.f.nodes[self.i as usize]
    }

    fn at(&self, i: u32) -> Nd {
        Nd {
            f: Rc::clone(&self.f),
            i,
        }
    }

    pub fn kind(&self) -> &'static str {
        self.rec().kind
    }

    pub fn is(&self, kind: &str) -> bool {
        self.rec().kind == kind
    }

    pub fn text(&self) -> &str {
        let r = self.rec();
        self.f
            .src
            .get(r.start as usize..r.end as usize)
            .unwrap_or("")
    }

    /// 1-based line of the first character.
    pub fn line(&self) -> u32 {
        self.rec().row + 1
    }

    /// Identity of the node for recursion guards and caches.
    pub fn id(&self) -> (usize, u32) {
        (Rc::as_ptr(&self.f) as usize, self.i)
    }

    pub fn parent(&self) -> Option<Nd> {
        (self.i != 0).then(|| self.at(self.rec().parent))
    }

    fn children(&self) -> Vec<u32> {
        let mut out = Vec::new();
        let mut i = self.rec().first;
        while i != 0 {
            out.push(i);
            i = self.f.nodes[i as usize].next;
        }
        out
    }

    /// Named children without comments.
    pub fn kids(&self) -> Vec<Nd> {
        self.children()
            .into_iter()
            .filter(|i| {
                let r = &self.f.nodes[*i as usize];
                r.named && !is_comment(r.kind)
            })
            .map(|i| self.at(i))
            .collect()
    }

    /// The first child with this field name.
    pub fn field(&self, name: &str) -> Option<Nd> {
        self.children()
            .into_iter()
            .find(|i| self.f.nodes[*i as usize].field == Some(name))
            .map(|i| self.at(i))
    }

    /// Every named child with this field name.
    pub fn fields(&self, name: &str) -> Vec<Nd> {
        self.children()
            .into_iter()
            .filter(|i| {
                let r = &self.f.nodes[*i as usize];
                r.named && r.field == Some(name)
            })
            .map(|i| self.at(i))
            .collect()
    }

    /// Text of the child with this field name, or "".
    pub fn field_text(&self, name: &str) -> String {
        self.field(name)
            .map(|n| n.text().to_owned())
            .unwrap_or_default()
    }

    /// The first named child of this kind.
    pub fn kid(&self, kind: &str) -> Option<Nd> {
        self.kids().into_iter().find(|k| k.is(kind))
    }

    /// Every descendant of this kind, in source order.
    pub fn all(&self, kind: &str) -> Vec<Nd> {
        let mut out = Vec::new();
        for i in self.i + 1..self.rec().stop {
            if self.f.nodes[i as usize].kind == kind {
                out.push(self.at(i));
            }
        }
        out
    }

    /// Whether an unnamed token such as a keyword is a direct child.
    pub fn has_token(&self, token: &str) -> bool {
        self.children()
            .into_iter()
            .any(|i| self.f.nodes[i as usize].kind == token)
    }

    /// The comment directly above the node, without its markers.
    pub fn doc(&self) -> Option<String> {
        if self.f.quiet.get() {
            return None;
        }
        let lines: Vec<&str> = self.f.src.lines().take(self.rec().row as usize).collect();
        let mut taken: Vec<String> = Vec::new();
        let mut in_block = false;
        for raw in lines.iter().rev().take(80) {
            let line = raw.trim();
            if in_block || line.ends_with("*/") {
                in_block = !line.starts_with("/*");
                let text = line
                    .trim_start_matches("/**")
                    .trim_start_matches("/*")
                    .trim_end_matches("*/")
                    .trim_start_matches('*')
                    .trim();
                taken.push(text.to_owned());
                if !in_block {
                    break;
                }
            } else if let Some(text) = line.strip_prefix("//") {
                taken.push(text.trim_start_matches(['/', '!']).trim().to_owned());
            } else if taken.is_empty() && (line.starts_with('@') || line.starts_with("#[")) {
                // Annotations sit between a comment and its declaration.
                continue;
            } else {
                break;
            }
        }
        taken.reverse();
        let text = taken.join("\n").trim().to_owned();
        (!text.is_empty()).then_some(text)
    }

    /// The comment that ends the node's last line.
    pub fn trailing_comment(&self) -> Option<String> {
        if self.f.quiet.get() {
            return None;
        }
        let rest = self.f.src.get(self.rec().end as usize..)?;
        let line = rest.lines().next()?.trim();
        let text = line.trim_start_matches([',', ';']).trim();
        let text = text.strip_prefix("//")?.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}

/// The value of a plain string literal node in any of the parsed languages.
pub(crate) fn string_value(node: &Nd) -> Option<String> {
    let text = node.text();
    let quote = text.chars().next()?;
    if !matches!(quote, '"' | '\'' | '`') || text.len() < 2 || !text.ends_with(quote) {
        return None;
    }
    let inner = text.trim_matches(quote);
    if quote == '`' || !inner.contains('\\') {
        return text.get(1..text.len() - 1).map(str::to_owned);
    }
    let mut out = String::new();
    let mut chars = text[1..text.len() - 1].chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            'u' => {
                let hex: String = chars.by_ref().take(4).collect();
                out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
            }
            'x' => {
                let hex: String = chars.by_ref().take(2).collect();
                out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
            }
            other => out.push(other),
        }
    }
    Some(out)
}
