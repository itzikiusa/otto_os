//! The Declarative model over the generic tree: `pipeline` → sections →
//! stages → steps, nested (`stages`), `parallel` and `matrix` stages, `post`.

use super::{Call, Parsed, Span, Stmt};

/// A top-level `pipeline { … }`.
#[derive(Debug, Clone)]
pub struct Pipeline<'a> {
    pub call: &'a Call,
    /// Every directive / section directly inside `pipeline`, in source order
    /// (`agent`, `environment`, `options`, `parameters`, `triggers`, `tools`,
    /// `libraries`, `stages`, `post`, and any name Jenkins would reject).
    pub sections: Vec<Section<'a>>,
    /// The stages of `stages { }`.
    pub stages: Vec<Stage<'a>>,
    /// The conditions of the pipeline's `post { }` (`always`, `failure`, …).
    pub post: Vec<Section<'a>>,
}

/// A named block or directive: `agent any`, `options { … }`, `always { … }`.
#[derive(Debug, Clone)]
pub struct Section<'a> {
    pub name: &'a str,
    pub call: &'a Call,
}

/// How a stage holds other stages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nesting {
    /// Steps only.
    None,
    /// `stages { }`: run in order.
    Sequential,
    /// `parallel { }`.
    Parallel,
    /// `matrix { … stages { } }`.
    Matrix,
}

/// `stage('Name') { … }`.
#[derive(Debug, Clone)]
pub struct Stage<'a> {
    /// The name as written (a GString keeps its `${…}`); empty when missing.
    pub name: String,
    /// The name's string literal, or the `stage` word when there is none.
    pub name_span: Span,
    pub call: &'a Call,
    /// The stage's own directives (`agent`, `when`, `environment`, `options`,
    /// `input`, `tools`, `steps`, `stages`, `parallel`, `matrix`, `post`).
    pub sections: Vec<Section<'a>>,
    /// The statements of `steps { }` (empty without one).
    pub steps: &'a [Stmt],
    pub nesting: Nesting,
    pub children: Vec<Stage<'a>>,
    pub post: Vec<Section<'a>>,
}

impl<'a> Pipeline<'a> {
    /// A section by name (`options`, `agent`…).
    pub fn section(&self, name: &str) -> Option<&Section<'a>> {
        self.sections.iter().find(|s| s.name == name)
    }

    /// Every stage, depth first (nested, parallel and matrix stages included).
    pub fn all_stages(&self) -> Vec<&Stage<'a>> {
        fn walk<'s, 'a>(stages: &'s [Stage<'a>], out: &mut Vec<&'s Stage<'a>>) {
            for s in stages {
                out.push(s);
                walk(&s.children, out);
            }
        }
        let mut out = Vec::new();
        walk(&self.stages, &mut out);
        out
    }
}

impl<'a> Stage<'a> {
    pub fn section(&self, name: &str) -> Option<&Section<'a>> {
        self.sections.iter().find(|s| s.name == name)
    }
}

pub(super) fn pipeline(p: &Parsed) -> Option<Pipeline<'_>> {
    let call = p.body.iter().find_map(|s| {
        let s = match s {
            Stmt::Annotated { stmt, .. } => stmt,
            s => s,
        };
        match s {
            Stmt::Call(c)
                if c.name == "pipeline" && c.receiver.is_none() && c.closure.is_some() =>
            {
                Some(c)
            }
            _ => None,
        }
    })?;
    let sections = sections_of(call);
    let stages = sections
        .iter()
        .find(|s| s.name == "stages")
        .map(|s| stages_of(s.call, p.text()))
        .unwrap_or_default();
    let post = sections
        .iter()
        .find(|s| s.name == "post")
        .map(|s| sections_of(s.call))
        .unwrap_or_default();
    Some(Pipeline {
        call,
        sections,
        stages,
        post,
    })
}

fn sections_of(c: &Call) -> Vec<Section<'_>> {
    c.body()
        .iter()
        .filter_map(|s| match s {
            Stmt::Call(c) if c.receiver.is_none() => Some(Section {
                name: c.name.as_str(),
                call: c,
            }),
            _ => None,
        })
        .collect()
}

fn stages_of<'a>(c: &'a Call, text: &str) -> Vec<Stage<'a>> {
    c.body()
        .iter()
        .filter_map(|s| match s {
            Stmt::Call(c) if c.name == "stage" && c.receiver.is_none() => Some(stage(c, text)),
            _ => None,
        })
        .collect()
}

fn stage<'a>(c: &'a Call, text: &str) -> Stage<'a> {
    let (name, name_span) = match c.first_string() {
        Some(s) => (s.value(text).to_string(), s.span),
        None => match c.args.first() {
            Some(a) => (a.value.span().of(text).to_string(), a.value.span()),
            None => (String::new(), c.name_span),
        },
    };
    let sections = sections_of(c);
    let find = |n: &str| sections.iter().find(|s| s.name == n).map(|s| s.call);
    let steps = find("steps").map_or(&[][..], Call::body);
    let (nesting, children) = if let Some(s) = find("stages") {
        (Nesting::Sequential, stages_of(s, text))
    } else if let Some(s) = find("parallel") {
        (Nesting::Parallel, stages_of(s, text))
    } else if let Some(m) = find("matrix") {
        let inner = sections_of(m)
            .into_iter()
            .find(|s| s.name == "stages")
            .map(|s| stages_of(s.call, text))
            .unwrap_or_default();
        (Nesting::Matrix, inner)
    } else {
        (Nesting::None, Vec::new())
    };
    let post = find("post").map(sections_of).unwrap_or_default();
    Stage {
        name,
        name_span,
        call: c,
        sections,
        steps,
        nesting,
        children,
        post,
    }
}
