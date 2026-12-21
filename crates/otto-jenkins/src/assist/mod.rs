//! Completion, hover and go-to-definition of the Jenkinsfile language server
//! (design `jenkins-devops.md` §4 "Layer 1").
//!
//! Context comes from the parsed file: the chain of blocks around the caret
//! (`pipeline` → `stages` → `stage` → `steps` → `withCredentials` …) says what
//! may be written there, and the tokens before the caret say whether a name, a
//! parameter of a call or a member of `env` / `params` is being typed. Steps,
//! their parameters and the controller-specific directive values come from the
//! [`Catalog`] (the bound controller's, else the bundled baseline); every item's
//! detail names that source. Library steps and classes come from the project
//! ([`library`]).

pub mod library;
pub mod tables;

use std::path::PathBuf;

use serde_json::{json, Value};

use crate::catalog::{self, CatStep, Catalog};
use crate::dsl::{Call, Expr, Parsed, Span, Stmt, StrLit, TokenKind};

/// LSP `CompletionItemKind`s.
const FUNCTION: u8 = 3;
const VARIABLE: u8 = 6;
const PROPERTY: u8 = 10;
const KEYWORD: u8 = 14;

/// What the language server knows besides the open files.
pub struct Assist {
    /// `<data_dir>/jenkins`, from `initializationOptions.catalogs`.
    catalogs: Option<PathBuf>,
    controller: Option<String>,
    pub catalog: Catalog,
    /// The workspace folders (`rootUri`, `workspaceFolders`).
    roots: Vec<PathBuf>,
}

impl Default for Assist {
    fn default() -> Self {
        Assist {
            catalogs: None,
            controller: None,
            catalog: catalog::baseline().clone(),
            roots: Vec::new(),
        }
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

impl Assist {
    /// From the `initialize` params.
    pub fn new(params: &Value) -> Self {
        let mut roots: Vec<PathBuf> = params
            .get("workspaceFolders")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|f| f.get("uri").and_then(Value::as_str))
            .chain(params.get("rootUri").and_then(Value::as_str))
            .filter_map(library::uri_to_path)
            .collect();
        roots.dedup();
        Assist {
            catalogs: params
                .pointer("/initializationOptions/catalogs")
                .and_then(Value::as_str)
                .map(PathBuf::from),
            roots,
            ..Assist::default()
        }
    }

    /// `workspace/didChangeConfiguration` `{ settings: { jenkins: { controller } } }`:
    /// (re)load that controller's cached catalogue, or the baseline for none.
    pub fn configure(&mut self, params: &Value) {
        let Some(jenkins) = params.pointer("/settings/jenkins") else {
            return;
        };
        self.controller = jenkins
            .get("controller")
            .and_then(Value::as_str)
            .map(str::to_string);
        self.catalog = catalog::load(self.catalogs.as_deref(), self.controller.as_deref());
    }

    fn label(&self) -> String {
        self.catalog.label(now())
    }

    /// The result of `textDocument/completion` / `hover` / `definition` on `p`.
    pub fn answer(&self, method: &str, p: &Parsed, params: &Value) -> Value {
        let at = |k: &str| {
            params
                .pointer(&format!("/position/{k}"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32
        };
        let offset = p.offset_of_lsp(at("line"), at("character"));
        match method {
            "textDocument/completion" => {
                items_json_for_origin(self.complete(p, offset), &self.catalog.origin)
            }
            "textDocument/hover" => self.hover(p, offset).map_or(
                Value::Null,
                |md| json!({ "contents": { "kind": "markdown", "value": md } }),
            ),
            _ => self
                .definition(
                    p,
                    offset,
                    params.pointer("/textDocument/uri").and_then(Value::as_str),
                )
                .unwrap_or(Value::Null),
        }
    }

    fn libraries(&self) -> Vec<PathBuf> {
        library::library_roots(&self.roots)
    }
}

/// Where the caret is, in Declarative terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ctx {
    /// Outside any block: a Scripted file or a library's `vars/*.groovy`.
    Top,
    Pipeline,
    Stages,
    Stage,
    Matrix,
    Axes,
    Axis,
    Excludes,
    Exclude,
    /// Steps: `steps { }`, `script { }`, `post` conditions, `node { }`, a block step's body.
    Steps,
    Options {
        stage: bool,
    },
    /// `agent { }`, or the body of one agent type (`node { }`, `docker { }`).
    Agent(Option<&'static str>),
    Post,
    When,
    Parameters,
    Triggers,
    Tools,
    Libraries,
    Input,
    /// `environment { }` and anything not completed.
    Other,
}

fn section(name: &str, stage: bool) -> Ctx {
    match name {
        "stages" => Ctx::Stages,
        "options" => Ctx::Options { stage },
        "agent" => Ctx::Agent(None),
        "post" => Ctx::Post,
        "when" if stage => Ctx::When,
        "input" if stage => Ctx::Input,
        "parameters" if !stage => Ctx::Parameters,
        "triggers" if !stage => Ctx::Triggers,
        "libraries" if !stage => Ctx::Libraries,
        "tools" => Ctx::Tools,
        _ => Ctx::Other,
    }
}

/// The context inside the innermost of `chain` (outermost first).
pub fn context(chain: &[&Call]) -> Ctx {
    let mut ctx = Ctx::Top;
    for c in chain {
        let n = c.name.as_str();
        ctx = match ctx {
            Ctx::Top if n == "pipeline" && c.receiver.is_none() => Ctx::Pipeline,
            Ctx::Top | Ctx::Steps | Ctx::Post | Ctx::Options { .. } => Ctx::Steps,
            Ctx::Pipeline => section(n, false),
            Ctx::Stages if n == "stage" => Ctx::Stage,
            Ctx::Stage | Ctx::Matrix => match n {
                "steps" => Ctx::Steps,
                "stages" | "parallel" => Ctx::Stages,
                "matrix" if ctx == Ctx::Stage => Ctx::Matrix,
                "axes" if ctx == Ctx::Matrix => Ctx::Axes,
                "excludes" if ctx == Ctx::Matrix => Ctx::Excludes,
                _ => section(n, true),
            },
            Ctx::Axes | Ctx::Exclude if n == "axis" => Ctx::Axis,
            Ctx::Excludes if n == "exclude" => Ctx::Exclude,
            Ctx::Agent(None) => Ctx::Agent(
                tables::AGENT_FIELDS
                    .iter()
                    .map(|(k, _)| *k)
                    .find(|k| *k == n),
            ),
            Ctx::When if matches!(n, "not" | "allOf" | "anyOf") => Ctx::When,
            Ctx::When if n == "expression" => Ctx::Steps,
            _ => Ctx::Other,
        };
    }
    ctx
}

/// The calls whose `{ }` contains `offset`, outermost first.
pub fn block_chain(p: &Parsed, offset: usize) -> Vec<&Call> {
    let text = p.text();
    let mut chain = Vec::new();
    p.for_each_call(&mut |c| {
        if let Some(b) = &c.closure {
            let unclosed = b.span.end == text.len() && !text.ends_with('}');
            if b.span.start < offset && (offset < b.span.end || unclosed) {
                chain.push(c);
            }
        }
    });
    chain
}

/// What is being typed at the caret.
#[derive(Debug, PartialEq, Eq)]
pub enum Spot {
    /// A step / directive name at the start of a statement.
    Statement,
    /// An argument of `call` (`call(a: 1, |`, `call a: 1, |`); `used` names given so far.
    Arg { call: String, used: Vec<String> },
    /// `receiver.|`.
    Member { receiver: String },
    /// Inside a string, a comment, after `:`…
    Nothing,
}

fn op(p: &Parsed, i: usize) -> &str {
    match p.tokens.get(i).map(|t| &t.kind) {
        Some(TokenKind::Op) => p.slice(p.tokens[i].span),
        _ => "",
    }
}

fn ident(p: &Parsed, i: usize) -> Option<&str> {
    match p.tokens.get(i).map(|t| &t.kind) {
        Some(TokenKind::Ident) => Some(p.slice(p.tokens[i].span)),
        _ => None,
    }
}

/// Classify the caret; also returns where the typed word starts.
pub fn spot(p: &Parsed, offset: usize) -> (Spot, usize) {
    if p.comments
        .iter()
        .any(|c| c.start < offset && offset <= c.end)
    {
        return (Spot::Nothing, offset);
    }
    let toks = &p.tokens;
    let mut k = toks.partition_point(|t| t.span.start < offset);
    let mut from = offset;
    if k > 0 {
        let t = &toks[k - 1];
        if t.span.end > offset {
            if let TokenKind::Str(s) = &t.kind {
                if let Some(member) = interpolated_member(p, s, offset) {
                    return member;
                }
            }
            return (Spot::Nothing, offset); // inside a string or a word
        }
        if t.kind == TokenKind::Ident && t.span.end == offset {
            k -= 1;
            from = t.span.start;
        }
    }
    let starts = |i: usize| -> bool {
        i == 0
            || matches!(toks[i - 1].kind, TokenKind::Newline)
            || matches!(op(p, i - 1), "{" | "}" | ";" | "->")
    };
    if starts(k) {
        return (Spot::Statement, from);
    }
    let prev = k - 1;
    if matches!(op(p, prev), "." | "?.") {
        return match prev.checked_sub(1).and_then(|r| ident(p, r)) {
            Some(r) => (
                Spot::Member {
                    receiver: r.to_string(),
                },
                from,
            ),
            None => (Spot::Nothing, from),
        };
    }
    // The open `(` of the call around the caret, or the statement's first token.
    let mut depth = 0usize;
    let mut j = k;
    let call_at = loop {
        if j == 0 {
            break Some(0);
        }
        j -= 1;
        match op(p, j) {
            ")" | "]" => depth += 1,
            "(" | "[" if depth > 0 => depth -= 1,
            "(" if j > 0 => break ident(p, j - 1).map(|_| j - 1),
            "(" | "[" => break None,
            "{" | "}" | ";" if depth == 0 => break Some(j + 1),
            _ if depth == 0 && toks[j].kind == TokenKind::Newline => break Some(j + 1),
            _ => {}
        }
    };
    let Some(call_at) = call_at else {
        return (Spot::Nothing, from);
    };
    let Some(name) = ident(p, call_at) else {
        return (Spot::Nothing, from);
    };
    // At an argument start: right after `(`, `,` or a command call's name.
    if !(matches!(op(p, prev), "(" | ",") || prev == call_at) {
        return (Spot::Nothing, from);
    }
    let used = (call_at..k)
        .filter(|&i| op(p, i + 1) == ":")
        .filter_map(|i| ident(p, i))
        .map(str::to_string)
        .collect();
    (
        Spot::Arg {
            call: name.to_string(),
            used,
        },
        from,
    )
}

/// `env.` / `params.` typed inside a GString's `${…}`: a member, like outside strings.
fn interpolated_member(p: &Parsed, s: &StrLit, offset: usize) -> Option<(Spot, usize)> {
    let sp = s
        .interpolations
        .iter()
        .find(|sp| sp.start < offset && offset <= sp.end)?;
    let before = p.text().get(sp.start..offset)?;
    let head = before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
    let receiver = head
        .strip_suffix('.')?
        .rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
        .next()?;
    matches!(receiver, "env" | "params").then(|| {
        (
            Spot::Member {
                receiver: receiver.to_string(),
            },
            offset.saturating_sub(before.len().saturating_sub(head.len())),
        )
    })
}

/// The span of the name of a method the file itself declares at the top level
/// (`def helper() { … }`): Groovy calls it, not a library step of that name.
fn own_def<'a>(p: &'a Parsed, name: &str) -> Option<(Span, &'a str)> {
    p.body.iter().find_map(|s| {
        let s = match s {
            Stmt::Annotated { stmt, .. } => stmt.as_ref(),
            s => s,
        };
        match s {
            Stmt::Def {
                name: n,
                name_span,
                params,
                ..
            } if n == name => Some((*name_span, p.slice(*params))),
            _ => None,
        }
    })
}

/// One completion item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    pub kind: u8,
    pub detail: String,
    /// Inserted instead of the label (`name: ` for a parameter).
    pub insert: Option<String>,
    /// Sorted after the others (advanced steps).
    pub late: bool,
}

fn item(label: &str, kind: u8, detail: String) -> Item {
    Item {
        label: label.to_string(),
        kind,
        detail,
        insert: None,
        late: false,
    }
}

fn param_item(name: &str, detail: String) -> Item {
    Item {
        insert: Some(format!("{name}: ")),
        ..item(name, PROPERTY, detail)
    }
}

/// Names a directive list's items, skipping what the block already has.
fn names(list: &[String], present: &[String], what: &str, src: &str) -> Vec<Item> {
    list.iter()
        .filter(|n| !present.contains(n))
        .map(|n| item(n, KEYWORD, format!("{what} · {src}")))
        .collect()
}

fn static_names(list: &[(&str, &str)], present: &[String]) -> Vec<Item> {
    list.iter()
        .filter(|(n, _)| !present.iter().any(|p| p == n))
        .map(|(n, d)| item(n, KEYWORD, format!("{d} · Declarative syntax")))
        .collect()
}

fn fields_items(fields: &[&str], used: &[String], what: &str) -> Vec<Item> {
    fields
        .iter()
        .filter(|f| !used.iter().any(|u| u == *f))
        .map(|f| param_item(f, format!("{what} · Declarative syntax")))
        .collect()
}

/// Statement names already written directly in the innermost block.
fn present(chain: &[&Call]) -> Vec<String> {
    chain
        .last()
        .map(|c| {
            c.body()
                .iter()
                .filter_map(|s| match s {
                    Stmt::Call(c) => Some(c.name.clone()),
                    Stmt::Expr(Expr::Ident { name, .. }) => Some(name.clone()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn step_detail(s: &CatStep, src: &str) -> String {
    if s.title.is_empty() {
        src.to_string()
    } else {
        format!("{} · {src}", s.title)
    }
}

impl Assist {
    fn steps(&self, src: &str) -> Vec<Item> {
        let mut out: Vec<Item> = self
            .catalog
            .steps
            .iter()
            .map(|s| Item {
                late: s.advanced,
                ..item(&s.name, FUNCTION, step_detail(s, src))
            })
            .collect();
        let mut seen: std::collections::HashSet<String> =
            out.iter().map(|i| i.label.clone()).collect();
        for (name, file) in library::var_files(&self.libraries()) {
            if seen.insert(name.clone()) {
                let sig = library::call_signature(&file).unwrap_or_default();
                out.push(item(
                    &name,
                    FUNCTION,
                    format!("vars/{name}.groovy{sig} · project library"),
                ));
            }
        }
        for g in &self.catalog.globals {
            if g.name != "pipeline" && seen.insert(g.name.clone()) {
                out.push(item(&g.name, VARIABLE, format!("global variable · {src}")));
            }
        }
        out
    }

    fn step_params(&self, name: &str, used: &[String], src: &str) -> Vec<Item> {
        let Some(step) = self.catalog.step(name) else {
            return Vec::new();
        };
        let mut params: Vec<&catalog::Param> = step
            .params
            .iter()
            .filter(|p| !used.contains(&p.name))
            .collect();
        params.sort_by_key(|p| !p.required);
        params
            .into_iter()
            .map(|p| {
                let ty = if p.ty.is_empty() { "" } else { p.ty.as_str() };
                let need = if p.required { "required" } else { "optional" };
                let ty = if ty.is_empty() {
                    need.to_string()
                } else {
                    format!("{ty}, {need}")
                };
                param_item(&p.name, format!("{name} · {ty} · {src}"))
            })
            .collect()
    }

    /// The items for the caret at `offset`.
    pub fn complete(&self, p: &Parsed, offset: usize) -> Vec<Item> {
        let src = self.label();
        let chain = block_chain(p, offset);
        let ctx = context(&chain);
        let d = &self.catalog.directives;
        match spot(p, offset).0 {
            Spot::Nothing => Vec::new(),
            Spot::Member { receiver } if receiver == "env" => env_names(p, &self.catalog, &src),
            Spot::Member { receiver } if receiver == "params" => param_names(p),
            Spot::Member { .. } => Vec::new(),
            Spot::Statement => {
                let here = present(&chain);
                match ctx {
                    Ctx::Top => {
                        let mut out = vec![item(
                            "pipeline",
                            KEYWORD,
                            "Declarative Pipeline · Declarative syntax".into(),
                        )];
                        out.extend(self.steps(&src));
                        out
                    }
                    Ctx::Pipeline => static_names(tables::PIPELINE, &here),
                    Ctx::Stages => vec![item(
                        "stage",
                        KEYWORD,
                        "A stage · Declarative syntax".into(),
                    )],
                    Ctx::Stage => static_names(tables::STAGE, &here),
                    Ctx::Matrix => static_names(tables::MATRIX, &here),
                    Ctx::Axes | Ctx::Exclude => {
                        vec![item("axis", KEYWORD, "An axis · Declarative syntax".into())]
                    }
                    Ctx::Axis => fields_items(&["name", "values"], &here, "axis")
                        .into_iter()
                        .map(|i| Item { insert: None, ..i })
                        .collect(),
                    Ctx::Excludes => vec![item(
                        "exclude",
                        KEYWORD,
                        "A combination to skip · Declarative syntax".into(),
                    )],
                    Ctx::Steps => self.steps(&src),
                    Ctx::Options { stage } => {
                        let list = if stage { &d.stage_options } else { &d.options };
                        list.iter()
                            .filter(|n| !here.contains(n))
                            .map(|n| {
                                let title = self
                                    .catalog
                                    .step(n)
                                    .map(|s| s.title.as_str())
                                    .filter(|t| !t.is_empty());
                                item(n, KEYWORD, format!("{} · {src}", title.unwrap_or("option")))
                            })
                            .collect()
                    }
                    Ctx::Agent(None) => {
                        let mut kinds: Vec<String> = d
                            .agents
                            .iter()
                            .filter(|a| !matches!(a.as_str(), "any" | "none"))
                            .cloned()
                            .collect();
                        if !kinds.iter().any(|k| k == "node") {
                            kinds.push("node".into());
                        }
                        names(&kinds, &here, "agent type", &src)
                    }
                    Ctx::Agent(Some(kind)) => {
                        fields_items(tables::fields(tables::AGENT_FIELDS, kind), &here, kind)
                            .into_iter()
                            .map(|i| Item { insert: None, ..i })
                            .collect()
                    }
                    Ctx::Post => names(&d.post, &here, "post condition", &src),
                    Ctx::When => {
                        let mut out = names(&d.when, &[], "condition", &src);
                        out.extend(
                            tables::WHEN_OPTIONS
                                .iter()
                                .filter(|o| !here.iter().any(|h| h == *o))
                                .map(|o| {
                                    item(o, KEYWORD, "when option · Declarative syntax".into())
                                }),
                        );
                        out
                    }
                    Ctx::Parameters => names(&d.parameters, &[], "parameter type", &src),
                    Ctx::Triggers => names(&d.triggers, &here, "trigger", &src),
                    Ctx::Tools => names(&d.tools, &here, "tool type", &src),
                    Ctx::Libraries => vec![item(
                        "lib",
                        FUNCTION,
                        "Load a shared library · Declarative syntax".into(),
                    )],
                    Ctx::Input => fields_items(tables::INPUT_FIELDS, &here, "input")
                        .into_iter()
                        .map(|i| Item { insert: None, ..i })
                        .collect(),
                    Ctx::Other => Vec::new(),
                }
            }
            Spot::Arg { call, used } => match (ctx, call.as_str()) {
                (Ctx::Pipeline | Ctx::Stage | Ctx::Matrix, "agent") if used.is_empty() => vec![
                    item(
                        "any",
                        KEYWORD,
                        "Run on any agent · Declarative syntax".into(),
                    ),
                    item(
                        "none",
                        KEYWORD,
                        "No agent for the whole pipeline · Declarative syntax".into(),
                    ),
                ],
                (Ctx::Parameters, t) => {
                    fields_items(tables::fields(tables::PARAMETER_FIELDS, t), &used, t)
                }
                (Ctx::Triggers, "upstream") => {
                    fields_items(tables::UPSTREAM_FIELDS, &used, "upstream")
                }
                (Ctx::When, c) => fields_items(tables::fields(tables::WHEN_FIELDS, c), &used, c),
                (Ctx::Options { .. }, "buildDiscarder") => {
                    vec![item(
                        "logRotator",
                        FUNCTION,
                        "Keep builds by count or age · Declarative syntax".into(),
                    )]
                }
                (_, c)
                    if !tables::fields(tables::OPTION_FIELDS, c).is_empty()
                        && self.catalog.step(c).is_none() =>
                {
                    fields_items(tables::fields(tables::OPTION_FIELDS, c), &used, c)
                }
                (_, c) => self.step_params(c, &used, &src),
            },
        }
    }

    /// Markdown for the word at `offset`.
    pub fn hover(&self, p: &Parsed, offset: usize) -> Option<String> {
        let i = p.tokens.iter().position(|t| {
            t.span.start <= offset && offset <= t.span.end && t.kind == TokenKind::Ident
        })?;
        let name = p.slice(p.tokens[i].span);
        if i >= 2 && matches!(op(p, i - 1), "." | "?.") {
            return match ident(p, i - 2)? {
                "env" => env_hover(p, &self.catalog, name),
                "params" => param_hover(p, name),
                _ => None,
            };
        }
        if let Some(step) = self.catalog.step(name) {
            return Some(step_markdown(
                step,
                &self.label(),
                &self.catalog.origin.jenkins,
            ));
        }
        if let Some((at, params)) = own_def(p, name) {
            return Some(format!(
                "```groovy\ndef {name}{params}\n```\n\nDefined in this file, line {}.",
                p.line_col(at.start).0
            ));
        }
        let libs = self.libraries();
        if let Some(file) = library::var_file(&libs, name) {
            let sig = library::call_signature(&file).unwrap_or_default();
            let help =
                library::var_help(&file).map(|h| format!("\n{}\n", catalog::html::to_markdown(&h)));
            return Some(format!(
                "```groovy\n{name}{sig}\n```\n\nProject library step — `vars/{name}.groovy`.\n{}",
                help.unwrap_or_default()
            ));
        }
        self.catalog
            .globals
            .iter()
            .find(|g| g.name == name)
            .map(|g| {
                format!(
                    "```groovy\n{name}\n```\n\nGlobal variable — from the {}.\n\n{}",
                    self.label(),
                    g.doc
                )
            })
    }

    /// Go to a method of the file itself (in `uri`, the open document), a library
    /// step (`vars/<name>.groovy`) or class (`src/…`).
    pub fn definition(&self, p: &Parsed, offset: usize, uri: Option<&str>) -> Option<Value> {
        let i = p.tokens.iter().position(|t| {
            t.span.start <= offset && offset <= t.span.end && t.kind == TokenKind::Ident
        })?;
        // The dotted name around the caret: `com.acme.Utils.helper`, `deployApp.rollback`.
        let (mut start, mut end) = (i, i);
        while start >= 2 && op(p, start - 1) == "." && ident(p, start - 2).is_some() {
            start -= 2;
        }
        while op(p, end + 1) == "." && ident(p, end + 2).is_some() {
            end += 2;
        }
        let parts: Vec<&str> = (start..=end)
            .step_by(2)
            .filter_map(|j| ident(p, j))
            .collect();
        let cur = (i - start) / 2;
        if let (1, Some((at, _)), Some(uri)) = (parts.len(), own_def(p, parts[0]), uri) {
            let (line, character) = p.lsp_position(at.start);
            let pos = json!({ "line": line, "character": character });
            return Some(json!({ "uri": uri, "range": { "start": pos, "end": pos } }));
        }
        let libs = self.libraries();
        let target = if let Some(file) = library::var_file(&libs, parts[0]) {
            // A library step, or one of the other methods of its vars file.
            let member = parts.get(1).filter(|_| parts.len() == 2).copied();
            let t = library::target_in(file.clone(), Some(member.unwrap_or("call")));
            Some(if member.is_some() && (t.line, t.character) == (0, 0) {
                library::target_in(file, Some("call"))
            } else {
                t
            })
        } else if parts.len() >= 2 && parts[0].starts_with(char::is_lowercase) {
            // `com.acme.Utils` (+ `.member`): the longest prefix that is a class file.
            (1..=parts.len()).rev().find_map(|n| {
                let file = library::class_file(&libs, &parts[..n].join("."))?;
                Some(library::target_in(file, Some(parts[cur.max(n - 1)])))
            })
        } else if parts[0].starts_with(char::is_uppercase) {
            // `Utils` / `Utils.helper`: through the file's imports, else by name under `src/`.
            let class = parts[0];
            let imported = p.body.iter().find_map(|s| match s {
                Stmt::Import { path, .. } if path.rsplit('.').next() == Some(class) => {
                    Some(path.clone())
                }
                _ => None,
            });
            imported
                .and_then(|q| library::class_file(&libs, &q))
                .or_else(|| library::find_class(&libs, class))
                .map(|f| library::target_in(f, Some(parts[cur])))
        } else {
            None
        }?;
        let pos = json!({ "line": target.line, "character": target.character });
        Some(
            json!({ "uri": library::path_to_uri(&target.path), "range": { "start": pos, "end": pos } }),
        )
    }
}

/// A step's hover: its signature as the first code block (the IDE's hover card shows it
/// as the signature), then its title and source, its help and one paragraph per parameter.
fn step_markdown(s: &CatStep, src: &str, jenkins: &str) -> String {
    let required: Vec<String> = s
        .params
        .iter()
        .filter(|p| p.required)
        .map(|p| {
            if p.ty.is_empty() {
                p.name.clone()
            } else {
                format!("{}: {}", p.name, p.ty)
            }
        })
        .collect();
    let more = match (s.params.iter().any(|p| !p.required), required.is_empty()) {
        (false, _) => "",
        (true, true) => "…",
        (true, false) => ", …",
    };
    let body = if s.block { " { … }" } else { "" };
    let version = if jenkins.is_empty() || src.contains(jenkins) {
        String::new()
    } else {
        format!(", Jenkins {jenkins}")
    };
    let mut md = format!(
        "```groovy\n{}({}{more}){body}\n```\n\n{} — from the {src}{version}.\n",
        s.name,
        required.join(", "),
        if s.title.is_empty() {
            &s.name
        } else {
            &s.title
        },
    );
    if !s.doc.is_empty() {
        md.push_str(&format!("\n{}\n", s.doc));
    }
    for p in &s.params {
        let need = if p.required { "required" } else { "optional" };
        let ty = if p.ty.is_empty() {
            need.to_string()
        } else {
            format!("{}, {need}", p.ty)
        };
        let doc = p.doc.replace('\n', " ");
        let sep = if doc.is_empty() { "" } else { " — " };
        md.push_str(&format!("\n`{}` ({ty}){sep}{doc}\n", p.name));
    }
    if s.node {
        md.push_str("\nNeeds an agent (a node workspace).\n");
    }
    md
}

/// Environment variables the file defines (`environment { X = … }`,
/// `credentials()` adding `X_USR` / `X_PSW`, `withEnv(['X=…'])`), with their line.
fn file_env(p: &Parsed) -> Vec<(String, u32, bool)> {
    let mut out: Vec<(String, u32, bool)> = Vec::new();
    p.for_each_call(&mut |c| match c.name.as_str() {
        "environment" => {
            for s in c.body() {
                if let Stmt::Assign {
                    target: Expr::Ident { name, span },
                    value,
                    ..
                } = s
                {
                    let line = p.line_col(span.start).0;
                    let creds = matches!(value, Expr::Call(v) if v.name == "credentials");
                    out.push((name.clone(), line, creds));
                    if creds {
                        out.push((format!("{name}_USR"), line, true));
                        out.push((format!("{name}_PSW"), line, true));
                    }
                }
            }
        }
        "withEnv" => {
            if let Some(Expr::List { items, .. }) = c.args.first().map(|a| &a.value) {
                for it in items {
                    if let Expr::Str(s) = it {
                        if let Some((name, _)) = s.value(p.text()).split_once('=') {
                            out.push((name.trim().to_string(), p.line_col(s.span.start).0, false));
                        }
                    }
                }
            }
        }
        _ => {}
    });
    out
}

fn env_names(p: &Parsed, cat: &Catalog, src: &str) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (name, line, creds) in file_env(p) {
        if seen.insert(name.clone()) {
            let what = if creds { "credentials" } else { "environment" };
            out.push(item(&name, VARIABLE, format!("{what} · line {line}")));
        }
    }
    for e in &cat.env_vars {
        if seen.insert(e.name.clone()) {
            out.push(item(&e.name, VARIABLE, format!("Jenkins · {src}")));
        }
    }
    out
}

/// Build parameters the file defines (`parameters { string(name: 'X', …) }`).
fn file_params(p: &Parsed) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    p.for_each_call(&mut |c| {
        if c.name == "parameters" {
            for s in c.body() {
                if let Stmt::Call(t) = s {
                    if let Some(Expr::Str(n)) = t.named("name") {
                        let desc = match t.named("description") {
                            Some(Expr::Str(d)) => d.value(p.text()).to_string(),
                            _ => String::new(),
                        };
                        out.push((n.value(p.text()).to_string(), t.name.clone(), desc));
                    }
                }
            }
        }
    });
    out
}

fn param_names(p: &Parsed) -> Vec<Item> {
    file_params(p)
        .into_iter()
        .map(|(name, ty, _)| item(&name, VARIABLE, format!("{ty} parameter · this file")))
        .collect()
}

fn env_hover(p: &Parsed, cat: &Catalog, name: &str) -> Option<String> {
    if let Some((_, line, creds)) = file_env(p).into_iter().find(|(n, ..)| n == name) {
        let what = if creds {
            "credentials binding"
        } else {
            "environment variable"
        };
        return Some(format!("`env.{name}` — {what} defined on line {line}."));
    }
    cat.env_vars
        .iter()
        .find(|e| e.name == name)
        .map(|e| format!("`env.{name}` — set by Jenkins.\n\n{}", e.doc))
}

fn param_hover(p: &Parsed, name: &str) -> Option<String> {
    file_params(p)
        .into_iter()
        .find(|(n, ..)| n == name)
        .map(|(n, ty, desc)| {
            format!("`params.{n}` — `{ty}` parameter.\n\n{desc}")
                .trim()
                .to_string()
        })
}

/// Supplying-controller attribution attached to a Jenkinsfile LSP completion (OT-25.25).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionSource {
    /// `controller`, `baseline`, `library`, `file`, or `syntax`.
    pub kind: String,
    pub controller_name: String,
    pub controller_url: String,
    pub jenkins_version: String,
    pub badge: String,
}

/// Infer the exact supplying controller / source attribution for one completion item
/// using its `detail` text and the active catalogue [`catalog::Origin`] (OT-25.25).
pub fn completion_source_for(detail: &str, origin: &catalog::Origin) -> CompletionSource {
    if detail.contains("project library") {
        return CompletionSource {
            kind: "library".into(),
            controller_name: "project library".into(),
            controller_url: String::new(),
            jenkins_version: String::new(),
            badge: "project library".into(),
        };
    }
    if detail.contains("Declarative syntax") {
        return CompletionSource {
            kind: "syntax".into(),
            controller_name: "Declarative syntax".into(),
            controller_url: String::new(),
            jenkins_version: String::new(),
            badge: "Declarative syntax".into(),
        };
    }
    if detail.contains("this file") || detail.contains(" · line ") {
        return CompletionSource {
            kind: "file".into(),
            controller_name: "Jenkinsfile".into(),
            controller_url: String::new(),
            jenkins_version: String::new(),
            badge: "this file".into(),
        };
    }
    if origin.kind == "controller" && !origin.name.is_empty() {
        return CompletionSource {
            kind: "controller".into(),
            controller_name: origin.name.clone(),
            controller_url: origin.url.clone(),
            jenkins_version: origin.jenkins.clone(),
            badge: format!("controller: {}", origin.name),
        };
    }
    let ver = if origin.jenkins.is_empty() {
        "baseline".to_string()
    } else {
        format!("baseline ({})", origin.jenkins)
    };
    CompletionSource {
        kind: "baseline".into(),
        controller_name: if origin.name.is_empty() {
            "bundled baseline".into()
        } else {
            origin.name.clone()
        },
        controller_url: origin.url.clone(),
        jenkins_version: origin.jenkins.clone(),
        badge: ver,
    }
}

/// LSP `CompletionItem`s (using bundled baseline origin metadata).
pub fn items_json(items: Vec<Item>) -> Value {
    items_json_for_origin(items, &catalog::baseline().origin)
}

/// LSP `CompletionItem`s carrying LSP 3.17 `labelDetails.description` and
/// structured `data.sourceController` showing the exact controller that supplied
/// each completion (OT-25.25).
pub fn items_json_for_origin(items: Vec<Item>, origin: &catalog::Origin) -> Value {
    Value::Array(
        items
            .into_iter()
            .enumerate()
            .map(|(i, it)| {
                let src = completion_source_for(&it.detail, origin);
                let mut v = json!({
                    "label": it.label,
                    "labelDetails": {
                        "description": src.badge,
                    },
                    "kind": it.kind,
                    "detail": it.detail,
                    "sortText": format!("{}{i:04}", if it.late { "1" } else { "0" }),
                    "data": {
                        "sourceController": {
                            "kind": src.kind,
                            "name": src.controller_name,
                            "url": src.controller_url,
                            "jenkinsVersion": src.jenkins_version,
                            "badge": src.badge,
                        }
                    },
                });
                if let Some(ins) = it.insert {
                    v["insertText"] = json!(ins);
                }
                v
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests;
