//! The Structure tree of a Jenkinsfile or Groovy file: the Declarative
//! `pipeline` → sections, stages (nested / parallel / matrix) → steps, `post`
//! conditions; for Scripted files and shared-library code, `node` / `stage` /
//! `parallel` branches → steps, plus functions and classes.

use super::{Call, Nesting, Parsed, Pipeline, Section, Span, Stage, Stmt};

/// One entry of the outline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineNode {
    pub name: String,
    /// `pipeline`, `section`, `stage`, `step`, `post`, `parallel`, `branch`,
    /// `function`, `method`, `class`.
    pub kind: &'static str,
    pub detail: Option<String>,
    /// The whole construct.
    pub span: Span,
    /// The part to select when it is picked (the name).
    pub selection: Span,
    pub children: Vec<OutlineNode>,
}

const DETAIL_MAX: usize = 60;

/// The outline of a parsed file.
pub fn outline(p: &Parsed) -> Vec<OutlineNode> {
    let pipeline = p.pipeline();
    let mut out = Vec::new();
    for s in &p.body {
        let inner = match s {
            Stmt::Annotated { stmt, .. } => stmt,
            s => s,
        };
        match (&pipeline, inner) {
            (Some(pl), Stmt::Call(c)) if std::ptr::eq(c, pl.call) => out.push(pipeline_node(p, pl)),
            _ => out.extend(scripted(p, std::slice::from_ref(s), false)),
        }
    }
    out
}

fn node(name: String, kind: &'static str, call: &Call, selection: Span) -> OutlineNode {
    OutlineNode {
        name,
        kind,
        detail: None,
        span: call.span,
        selection,
        children: Vec::new(),
    }
}

fn pipeline_node(p: &Parsed, pl: &Pipeline<'_>) -> OutlineNode {
    let mut root = node("pipeline".into(), "pipeline", pl.call, pl.call.name_span);
    for sec in &pl.sections {
        match sec.name {
            "stages" => root
                .children
                .extend(pl.stages.iter().map(|s| stage_node(p, s))),
            "post" => root.children.push(post_node(sec, &pl.post)),
            _ => {
                let mut n = node(
                    sec.name.to_string(),
                    "section",
                    sec.call,
                    sec.call.name_span,
                );
                n.detail = (sec.call.closure.is_none())
                    .then(|| detail_of(p, sec.call))
                    .flatten();
                root.children.push(n);
            }
        }
    }
    root
}

fn post_node(sec: &Section<'_>, conditions: &[Section<'_>]) -> OutlineNode {
    let mut n = node("post".into(), "post", sec.call, sec.call.name_span);
    n.children = conditions
        .iter()
        .map(|c| node(c.name.to_string(), "post", c.call, c.call.name_span))
        .collect();
    n
}

fn stage_node(p: &Parsed, s: &Stage<'_>) -> OutlineNode {
    let name = if s.name.is_empty() {
        "stage".to_string()
    } else {
        s.name.clone()
    };
    let mut n = node(name, "stage", s.call, s.name_span);
    n.detail = match s.nesting {
        Nesting::Parallel => Some("parallel".into()),
        Nesting::Matrix => Some("matrix".into()),
        Nesting::Sequential | Nesting::None => None,
    };
    n.children = steps(p, s.steps);
    n.children
        .extend(s.children.iter().map(|c| stage_node(p, c)));
    if let Some(sec) = s.section("post") {
        n.children.push(post_node(sec, &s.post));
    }
    n
}

/// The steps among statements: calls (block steps with their own steps inside),
/// with control blocks (`if`, `try`…) looked through.
fn steps(p: &Parsed, stmts: &[Stmt]) -> Vec<OutlineNode> {
    let mut out = Vec::new();
    for s in stmts {
        match s {
            Stmt::Call(c) => {
                let mut n = node(label(p, c), "step", c, c.name_span);
                n.detail = detail_of(p, c);
                n.children = steps(p, c.body());
                out.push(n);
            }
            Stmt::Control { blocks, .. } => {
                for b in blocks {
                    out.extend(steps(p, &b.body));
                }
            }
            Stmt::Annotated { stmt, .. } => out.extend(steps(p, std::slice::from_ref(stmt))),
            _ => {}
        }
    }
    out
}

/// Scripted pipelines and library code.
fn scripted(p: &Parsed, stmts: &[Stmt], in_class: bool) -> Vec<OutlineNode> {
    let mut out = Vec::new();
    for s in stmts {
        match s {
            Stmt::Call(c) if c.receiver.is_none() && c.name == "stage" => {
                let (name, sel) = c.first_string().map_or_else(
                    || ("stage".to_string(), c.name_span),
                    |s| (s.value(p.text()).to_string(), s.span),
                );
                let mut n = node(name, "stage", c, sel);
                n.children = scripted(p, c.body(), false);
                out.push(n);
            }
            Stmt::Call(c) if c.receiver.is_none() && c.name == "parallel" => {
                let mut n = node("parallel".into(), "parallel", c, c.name_span);
                for a in &c.args {
                    if let (Some(name), super::Expr::Closure(b)) = (&a.name, &a.value) {
                        n.children.push(OutlineNode {
                            name: name.clone(),
                            kind: "branch",
                            detail: None,
                            span: a.span,
                            selection: a.name_span.unwrap_or(a.span),
                            children: scripted(p, &b.body, false),
                        });
                    }
                }
                n.children.extend(scripted(p, c.body(), false));
                out.push(n);
            }
            Stmt::Call(c) => {
                let mut n = node(label(p, c), "step", c, c.name_span);
                n.detail = detail_of(p, c);
                n.children = scripted(p, c.body(), false);
                out.push(n);
            }
            Stmt::Def {
                name,
                name_span,
                params,
                body,
                span,
                ..
            } => out.push(OutlineNode {
                name: name.clone(),
                kind: if in_class { "method" } else { "function" },
                detail: Some(clip(params.of(p.text()))),
                span: *span,
                selection: *name_span,
                children: body
                    .as_ref()
                    .map(|b| scripted(p, &b.body, false))
                    .unwrap_or_default(),
            }),
            Stmt::Class {
                name,
                name_span,
                body,
                span,
            } => out.push(OutlineNode {
                name: name.clone(),
                kind: "class",
                detail: None,
                span: *span,
                selection: *name_span,
                children: scripted(p, &body.body, true),
            }),
            Stmt::Control { blocks, .. } => {
                for b in blocks {
                    out.extend(scripted(p, &b.body, in_class));
                }
            }
            Stmt::Annotated { stmt, .. } => {
                out.extend(scripted(p, std::slice::from_ref(stmt), in_class))
            }
            _ => {}
        }
    }
    out
}

/// `sh`, or `docker.image('node:20').inside` for a call on something.
fn label(p: &Parsed, c: &Call) -> String {
    match &c.receiver {
        Some(r) => clip(&format!("{}.{}", r.span().of(p.text()), c.name)),
        None => c.name.clone(),
    }
}

/// What a step does, from its first string (`sh 'make build'` → `make build`),
/// `script:` / `message:`, or a directive's words (`agent any` → `any`).
fn detail_of(p: &Parsed, c: &Call) -> Option<String> {
    let text = p.text();
    if let Some(s) = c.first_string() {
        return Some(clip(s.value(text)));
    }
    for key in ["script", "message", "credentialsId", "label", "image"] {
        if let Some(super::Expr::Str(s)) = c.named(key) {
            return Some(clip(s.value(text)));
        }
    }
    match c.args.first().map(|a| &a.value) {
        Some(super::Expr::Str(s)) => Some(clip(s.value(text))),
        Some(v) if !c.parens && c.closure.is_none() => Some(clip(v.span().of(text))),
        _ => None,
    }
}

/// The first line, whitespace collapsed, at most [`DETAIL_MAX`] characters.
fn clip(s: &str) -> String {
    let line = s
        .trim()
        .lines()
        .next()
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if line.chars().count() > DETAIL_MAX {
        let mut cut: String = line.chars().take(DETAIL_MAX - 1).collect();
        cut.push('…');
        cut
    } else {
        line
    }
}
