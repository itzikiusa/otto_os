//! Pipeline advice — design `jenkins-devops.md` §4 "Layer 2", the first
//! slice's six rules, live in the editor (the project-wide Security-view source
//! is a later release):
//!
//! | ID | Finds | Quick fix |
//! |---|---|---|
//! | JX001 | a credential variable interpolated by Groovy into a `sh` / `bat` / `powershell` / `pwsh` script | single-quote the script (only when every interpolation is an environment variable) |
//! | JX002 | `params.X` interpolated into such a script (injection) | the same |
//! | JX003 | a Declarative pipeline without `options { timeout(…) }` (on the pipeline or on every stage) | add `timeout(time: 1, unit: 'HOURS')` |
//! | JX005 | an image without a tag, or tagged `latest` (`agent { docker }`, `docker.image()`, agent pod YAML) | pin it to its current digest (a registry lookup the daemon makes, not this crate's pure code) |
//! | JX008 | two or more consecutive `sh` (or `echo`) steps with equal options | merge them into one step |
//! | JX009 | a Declarative pipeline without `buildDiscarder` | add `buildDiscarder(logRotator(numToKeepStr: '30'))` |
//!
//! Pure, deterministic functions over the parsed file ([`crate::dsl`]); IDs are
//! stable. A finding is suppressed with a reason by a comment on its line or the
//! line above: `// otto-ignore JX003: builds are bounded by the agent's own limit`
//! (several IDs: `JX001, JX002: …`; no reason, no suppression).

pub mod lsp;
mod shell;
#[cfg(test)]
mod tests;

use crate::dsl::{Call, Expr, Parsed, Pipeline, Span, Stage, Stmt, StrLit};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Warning,
    Info,
}

/// Replace `span` with `text` (an empty span inserts).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub span: Span,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fix {
    /// Edits applied together.
    Edits { title: String, edits: Vec<Edit> },
    /// Replace `span` (the image reference) with the image pinned to the digest
    /// its registry reports now — the daemon looks it up (`GET /jenkins/image-digest`);
    /// `registry`: the host a `docker.withRegistry` / `registryUrl` pulls it from.
    PinImage {
        title: String,
        image: String,
        registry: Option<String>,
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub rule: &'static str,
    pub severity: Severity,
    pub message: String,
    pub span: Span,
    pub fix: Option<Fix>,
}

/// The "why" page of a rule (the official guide its advice comes from).
pub fn doc_url(rule: &str) -> &'static str {
    match rule {
        "JX001" => "https://www.jenkins.io/doc/book/pipeline/jenkinsfile/#interpolation-of-sensitive-environment-variables",
        "JX002" => "https://www.jenkins.io/doc/book/pipeline/jenkinsfile/#injection-via-interpolation",
        "JX003" => "https://www.jenkins.io/doc/book/pipeline/syntax/#options",
        "JX005" => "https://docs.docker.com/build/building/best-practices/#pin-base-image-versions",
        "JX008" => "https://www.jenkins.io/doc/book/pipeline/pipeline-best-practices/#running-shell-scripts-in-jenkins-pipeline",
        _ => "https://www.jenkins.io/doc/book/pipeline/pipeline-best-practices/#cleaning-up-old-jenkins-builds",
    }
}

/// Every unsuppressed finding of the file, in source order. A file with a
/// syntax error gets none: its tree is a guess until the brackets close.
pub fn check(p: &Parsed) -> Vec<Finding> {
    let mut out = Vec::new();
    if !p.errors.is_empty() {
        return out;
    }
    shell::check(p, &mut out);
    images(p, &mut out);
    if let Some(pl) = p.pipeline() {
        timeout(p, &pl, &mut out);
        discarder(p, &pl, &mut out);
    }
    if !out.is_empty() && !p.comments.is_empty() {
        let ignores = collect_ignores(p);
        if !ignores.is_empty() {
            out.retain(|f| !is_suppressed(p, &ignores, f));
        }
    }
    out.sort_by_key(|f| (f.span.start, f.rule));
    out
}

/// Pre-parse `// otto-ignore ID[, ID2]: reason` comments once per file so
/// suppression checks don't re-scan every comment for every finding.
fn collect_ignores(p: &Parsed) -> Vec<(u32, &str)> {
    p.comments
        .iter()
        .filter_map(|c| {
            let body = p.slice(*c).trim_start_matches('/').trim_start_matches('*');
            let body = body.trim_end_matches('/').trim_end_matches('*').trim();
            let (ids, reason) = body
                .strip_prefix("otto-ignore")
                .and_then(|r| r.split_once(':'))?;
            if reason.trim().is_empty() {
                return None;
            }
            Some((p.line_col(c.start).0, ids))
        })
        .collect()
}

fn is_suppressed(p: &Parsed, ignores: &[(u32, &str)], f: &Finding) -> bool {
    let line = p.line_col(f.span.start).0;
    ignores.iter().any(|&(l, ids)| {
        (l == line || l + 1 == line)
            && ids
                .split(|ch: char| ch == ',' || ch.is_whitespace())
                .any(|id| id == f.rule)
    })
}

/// The edit that suppresses `f`: a comment line above it, the reason left to write.
pub fn suppress_edit(p: &Parsed, f: &Finding) -> Edit {
    let start = line_start(p.text(), f.span.start);
    Edit {
        span: Span::new(start, start),
        text: format!(
            "{}// otto-ignore {}: \n",
            indent_at(p.text(), start),
            f.rule
        ),
    }
}

/// JX003: no `timeout` in the pipeline's `options`, and not every stage bounded.
fn timeout(p: &Parsed, pl: &Pipeline, out: &mut Vec<Finding>) {
    fn has_timeout(options: Option<&crate::dsl::Section>) -> bool {
        options.is_some_and(|s| s.call.body().iter().any(|st| is_call(st, "timeout")))
    }
    fn bounded(s: &Stage) -> bool {
        has_timeout(s.section("options"))
            || (!s.children.is_empty() && s.children.iter().all(bounded))
            || (!s.steps.is_empty()
                && s.steps.iter().all(
                    |st| matches!(st, Stmt::Call(c) if c.name == "timeout" && c.closure.is_some()),
                ))
    }
    if has_timeout(pl.section("options"))
        || (!pl.stages.is_empty() && pl.stages.iter().all(bounded))
    {
        return;
    }
    // A pipeline-wide limit also counts a wait for approval, and caps the
    // stages that already chose their own: no one-hour fix for those.
    let (mut input, mut timed) = (false, false);
    p.for_each_call(&mut |c| {
        input |= c.name == "input";
        timed |= c.name == "timeout" && over_an_hour(c, p.text());
    });
    let why = if input {
        " It waits for input, so a pipeline-wide timeout would also abort a build waiting for approval: add timeout(…) to the options of each stage that does not wait."
    } else if timed {
        " Some stages set their own timeout, which a pipeline-wide one would cap: add timeout(…) to the options of each stage that has none."
    } else {
        ""
    };
    out.push(Finding {
        rule: "JX003",
        severity: Severity::Warning,
        message: format!("This pipeline has no timeout: a hung step holds its executor until someone aborts the build. Add timeout(…) to options {{ }} (of the pipeline, or of every stage).{why}"),
        span: pl.call.name_span,
        fix: why.is_empty().then(|| Fix::Edits {
            title: "Add timeout(time: 1, unit: 'HOURS') to options".into(),
            edits: vec![add_option(p, pl, "timeout(time: 1, unit: 'HOURS')")],
        }),
    });
}

/// A `timeout(…)` longer than an hour, or one whose length Otto cannot read.
fn over_an_hour(c: &Call, text: &str) -> bool {
    let time = c.named("time").or_else(|| {
        c.args
            .first()
            .filter(|a| a.name.is_none())
            .map(|a| &a.value)
    });
    let Some(Expr::Number(n)) = time else {
        return true;
    };
    let minutes = match c.named("unit") {
        None => 1.0,
        Some(Expr::Str(s)) => match s.value(text) {
            "NANOSECONDS" | "MICROSECONDS" | "MILLISECONDS" => 0.0,
            "SECONDS" => 1.0 / 60.0,
            "MINUTES" => 1.0,
            "HOURS" => 60.0,
            "DAYS" => 1440.0,
            _ => return true,
        },
        Some(_) => return true,
    };
    n.of(text)
        .parse::<f64>()
        .map_or(true, |t| t * minutes > 60.0)
}

/// JX009: no `buildDiscarder` anywhere in a Declarative pipeline.
fn discarder(p: &Parsed, pl: &Pipeline, out: &mut Vec<Finding>) {
    let mut found = false;
    p.for_each_call(&mut |c| found |= c.name == "buildDiscarder");
    if found {
        return;
    }
    out.push(Finding {
        rule: "JX009",
        severity: Severity::Warning,
        message: "Old builds of this pipeline are never discarded (unless the controller or its folder discards them): their logs and artifacts keep filling the controller's disk. Add buildDiscarder(logRotator(…)) to options { }.".into(),
        span: pl.call.name_span,
        fix: Some(Fix::Edits {
            title: "Add buildDiscarder(logRotator(numToKeepStr: '30')) to options".into(),
            edits: vec![add_option(p, pl, "buildDiscarder(logRotator(numToKeepStr: '30'))")],
        }),
    });
}

/// Insert `option` into the pipeline's `options { }`, or a new `options` block
/// after `agent` (else first in the pipeline).
fn add_option(p: &Parsed, pl: &Pipeline, option: &str) -> Edit {
    let text = p.text();
    if let Some(block) = pl.section("options").and_then(|s| s.call.closure.as_ref()) {
        return insert_in_block(text, block, option);
    }
    let open = pl
        .call
        .closure
        .as_ref()
        .map_or(pl.call.span.end, |b| b.span.start);
    let unit = indent_unit(text, pl);
    let (at, indent) = match pl.section("agent") {
        Some(a) => (
            a.call.span.end,
            indent_at(text, a.call.span.start).to_string(),
        ),
        None => (open + 1, format!("{}{unit}", indent_at(text, open))),
    };
    Edit {
        span: Span::new(at, at),
        text: format!("\n{indent}options {{\n{indent}{unit}{option}\n{indent}}}"),
    }
}

/// Insert `stmt` as the first statement of `block`, on its own line.
fn insert_in_block(text: &str, block: &crate::dsl::Block, stmt: &str) -> Edit {
    let open = block.span.start;
    let outer = indent_at(text, open);
    match block.body.first().map(Stmt::span) {
        Some(first) if line_start(text, first.start) > open => {
            let at = line_start(text, first.start);
            Edit {
                span: Span::new(at, at),
                text: format!("{}{stmt}\n", indent_at(text, first.start)),
            }
        }
        // `options { a() }` on one line, or an empty block.
        first => {
            let inner = format!("{outer}    ");
            let tail = if first.is_some() {
                inner.as_str()
            } else {
                outer
            };
            let end = first.map_or(block.span.end.saturating_sub(1), |f| f.start);
            Edit {
                span: Span::new(open + 1, end),
                text: format!("\n{inner}{stmt}\n{tail}"),
            }
        }
    }
}

/// JX005: unpinned images in `agent { docker }`, `docker.image()` and agent pod YAML.
fn images(p: &Parsed, out: &mut Vec<Finding>) {
    let text = p.text();
    // `docker.withRegistry(url[, credentialsId]) { … }`: the bodies and where they pull from.
    let mut registries: Vec<(Span, Pull)> = Vec::new();
    p.for_each_call(&mut |c| {
        if let (true, Some(b)) = (c.name == "withRegistry" && is_docker(c), &c.closure) {
            let mut pos = c.args.iter().filter(|a| a.name.is_none());
            let url = pos.next().map(|a| &a.value);
            registries.push((b.span, pull(url, pos.next().is_some(), text)));
        }
    });
    let mut check = |image: &str, span: Span, from: &Pull| {
        if let Some(f) = unpinned(image, span, from) {
            out.push(f);
        }
    };
    let literal = |s: &StrLit| s.interpolations.is_empty().then_some(s.inner);
    p.for_each_call(&mut |c| match c.name.as_str() {
        "docker" if c.receiver.is_none() => {
            // `agent { docker { image 'x'; registryUrl 'u'; registryCredentialsId 'c' } }`.
            let field = |name: &str| {
                c.named(name).or_else(|| {
                    c.body().iter().find_map(|st| match st {
                        Stmt::Call(i) if i.name == name => i.args.first().map(|a| &a.value),
                        _ => None,
                    })
                })
            };
            let from = pull(
                field("registryUrl"),
                field("registryCredentialsId").is_some(),
                text,
            );
            let inner = c.body().iter().filter_map(|st| match st {
                Stmt::Call(i) if i.name == "image" => i.first_string(),
                _ => None,
            });
            for s in c.first_string().into_iter().chain(inner) {
                if let Some(span) = literal(s) {
                    check(span.of(text), span, &from);
                }
            }
        }
        "image" if is_docker(c) => {
            let from = registries
                .iter()
                .filter(|(body, _)| body.contains(c.span.start))
                .max_by_key(|(body, _)| body.start)
                .map_or(Pull::Hub, |(_, from)| from.clone());
            if let Some(span) = c.first_string().and_then(literal) {
                check(span.of(text), span, &from);
            }
        }
        "kubernetes" if c.receiver.is_none() => {
            let inner = c.body().iter().filter_map(|st| match st {
                Stmt::Call(y) if y.name == "yaml" => y.first_string(),
                _ => None,
            });
            let named = match c.named("yaml") {
                Some(Expr::Str(s)) => Some(s),
                _ => None,
            };
            for s in named.into_iter().chain(inner) {
                if let Some(span) = literal(s) {
                    for (image, at) in yaml_images(text, span) {
                        check(image, at, &Pull::Hub);
                    }
                }
            }
        }
        _ => {}
    });
}

fn is_docker(c: &Call) -> bool {
    matches!(c.receiver.as_deref(), Some(Expr::Ident { name, .. }) if name == "docker")
}

/// Where an image is pulled from.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pull {
    /// As its name says (Docker Hub, or the host it names).
    Hub,
    /// Prefixed with this registry host (`withRegistry` / `registryUrl`).
    On(String),
    /// With a login, or from an address Otto cannot read (computed, not https).
    Login,
}

/// The pull of a registry URL argument and whether credentials come with it.
fn pull(url: Option<&Expr>, creds: bool, text: &str) -> Pull {
    let url = match url {
        _ if creds => return Pull::Login,
        None => return Pull::Hub,
        Some(Expr::Str(s)) if s.interpolations.is_empty() => s.value(text).trim(),
        Some(_) => return Pull::Login,
    };
    if url.is_empty() {
        return Pull::Hub;
    }
    match url
        .strip_prefix("https://")
        .map(|h| h.split('/').next().unwrap_or(""))
    {
        Some(
            "index.docker.io" | "registry.hub.docker.com" | "registry-1.docker.io" | "docker.io",
        ) => Pull::Hub,
        Some(h) if !h.is_empty() && !h.contains('@') => Pull::On(h.to_string()),
        _ => Pull::Login,
    }
}

/// The `image:` values of a pod YAML inside `span`, with their spans.
fn yaml_images(text: &str, span: Span) -> Vec<(&str, Span)> {
    let mut out = Vec::new();
    let mut at = span.start;
    for line in span.of(text).split_inclusive('\n') {
        let start = at;
        at += line.len();
        let body = line.trim_start().trim_start_matches("- ").trim_start();
        let Some(value) = body.strip_prefix("image:") else {
            continue;
        };
        let value = value.split(" #").next().unwrap_or("").trim();
        let value = value.trim_matches(|c| c == '"' || c == '\'');
        if value.is_empty() {
            continue;
        }
        let offset = start + line.find(value).unwrap_or(0);
        out.push((value, Span::new(offset, offset + value.len())));
    }
    out
}

fn unpinned(image: &str, span: Span, from: &Pull) -> Option<Finding> {
    let image = image.trim();
    if image.is_empty() || image.contains('@') {
        return None;
    }
    let last = image.rsplit('/').next().unwrap_or(image);
    let message = match last.split_once(':') {
        Some((_, tag)) if tag != "latest" => return None,
        Some(_) => format!("The image {image} is tagged latest, so each build may run a different image. Pin it to a version tag or a digest."),
        None => format!("The image {image} has no tag, so it means {image}:latest and each build may run a different image. Pin it to a version tag or a digest."),
    };
    let (registry, on) = match from {
        Pull::Hub => (None, String::new()),
        Pull::On(host) => (Some(host.clone()), format!(" on {host}")),
        Pull::Login => {
            return Some(Finding {
                rule: "JX005",
                severity: Severity::Warning,
                message: format!("{message} It is pulled with a login (or from a registry address Otto cannot read), so Otto offers no digest: take it from that registry."),
                span,
                fix: None,
            })
        }
    };
    Some(Finding {
        rule: "JX005",
        severity: Severity::Warning,
        message,
        span,
        fix: Some(Fix::PinImage {
            title: format!("Pin {image} to its current digest{on}"),
            image: image.to_string(),
            registry,
            span,
        }),
    })
}

fn is_call(st: &Stmt, name: &str) -> bool {
    matches!(st, Stmt::Call(Call { name: n, .. }) if n == name)
}

fn line_start(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())]
        .rfind('\n')
        .map_or(0, |i| i + 1)
}

/// The leading whitespace of the line holding `offset`.
fn indent_at(text: &str, offset: usize) -> &str {
    let start = line_start(text, offset);
    let line = &text[start..];
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// One indentation step of the pipeline: its first section's indent minus its own.
fn indent_unit(text: &str, pl: &Pipeline) -> String {
    let outer = indent_at(text, pl.call.span.start).len();
    pl.sections
        .first()
        .map(|s| indent_at(text, s.call.span.start))
        .filter(|i| {
            i.len() > outer
                && line_start(text, pl.call.span.start)
                    != line_start(text, pl.sections[0].call.span.start)
        })
        .map_or("    ".to_string(), |i| i[outer..].to_string())
}
