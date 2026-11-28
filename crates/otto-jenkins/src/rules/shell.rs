//! The rules about shell steps: JX001 credentials and JX002 parameters
//! interpolated by Groovy into a script, JX008 consecutive `sh` / `echo` steps.

use std::collections::HashSet;

use super::{indent_at, Edit, Finding, Fix, Severity};
use crate::dsl::{Call, Expr, Parsed, Quote, Span, Stmt, StrLit};

const SHELLS: [&str; 4] = ["sh", "bat", "powershell", "pwsh"];
const SINGLE_QUOTE_FIX: &str = "Use a single-quoted script (the shell reads the variables)";

pub(super) fn check(p: &Parsed, out: &mut Vec<Finding>) {
    let scope = Scope::of(p);
    let text = p.text();
    p.for_each_call(&mut |c| {
        if c.receiver.is_some() || !SHELLS.contains(&c.name.as_str()) {
            return;
        }
        let Some(s) = script(c) else { return };
        let exprs: Vec<&str> = s
            .interpolations
            .iter()
            .map(|i| StrLit::interpolation_expr(*i, text))
            .collect();
        let mut creds: Vec<&str> = exprs
            .iter()
            .map(|e| root(e.strip_prefix("env.").unwrap_or(e)))
            .filter(|r| scope.creds.contains(*r))
            .collect();
        creds.dedup();
        let params: Vec<&str> = exprs
            .iter()
            .filter_map(|e| e.strip_prefix("params."))
            .map(root)
            .collect();
        if creds.is_empty() && params.is_empty() {
            return;
        }
        let fix = single_quoted(text, s, &scope).map(|q| Fix::Edits {
            title: SINGLE_QUOTE_FIX.into(),
            edits: vec![Edit { span: s.span, text: q }],
        });
        let step = &c.name;
        let how = if fix.is_some() {
            String::new()
        } else {
            " Pass the other Groovy values in with withEnv([\"NAME=${value}\"]) and read them as $NAME too.".into()
        };
        if !creds.is_empty() {
            out.push(Finding {
                rule: "JX001",
                severity: Severity::Warning,
                message: format!(
                    "Groovy interpolates the credential {} into this {step} script, so the secret lands in the process arguments (visible with ps) and any shell metacharacters in it run. Use a single-quoted script and let the shell read {} from the environment.{how}",
                    creds.join(", "),
                    creds.iter().map(|c| format!("${c}")).collect::<Vec<_>>().join(", "),
                ),
                span: s.span,
                fix: fix.clone(),
            });
        }
        if !params.is_empty() {
            out.push(Finding {
                rule: "JX002",
                severity: Severity::Warning,
                message: format!(
                    "Groovy interpolates {} into this {step} script: a value with shell metacharacters (; | $( )) runs as a command. Use a single-quoted script and read {} — Jenkins exposes every parameter as an environment variable.{how}",
                    params.iter().map(|p| format!("params.{p}")).collect::<Vec<_>>().join(", "),
                    params.iter().map(|p| format!("${p}")).collect::<Vec<_>>().join(", "),
                ),
                span: s.span,
                fix,
            });
        }
    });
    for_each_list(&p.body, &mut |stmts| merge_runs(p, stmts, out));
}

/// The script of a shell step: its first string, or `script:`.
fn script(c: &Call) -> Option<&StrLit> {
    c.first_string().or(match c.named("script") {
        Some(Expr::Str(s)) => Some(s),
        _ => None,
    })
}

/// The leading identifier of an expression (`TOKEN` of `TOKEN.length()`).
fn root(e: &str) -> &str {
    let end = e
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(e.len());
    &e[..end]
}

/// The names a script can read from the environment: `environment { }`
/// entries, `withCredentials` and `withEnv` variables; `creds` are the secret ones.
struct Scope {
    creds: HashSet<String>,
    env: HashSet<String>,
}

impl Scope {
    fn of(p: &Parsed) -> Scope {
        let text = p.text();
        let mut creds = HashSet::new();
        let mut env = HashSet::new();
        p.for_each_call(&mut |c| match c.name.as_str() {
            "environment" => {
                for st in c.body() {
                    let Stmt::Assign {
                        target: Expr::Ident { name, .. },
                        value,
                        ..
                    } = st
                    else {
                        continue;
                    };
                    env.insert(name.clone());
                    if matches!(value, Expr::Call(v) if v.name == "credentials") {
                        for n in [name.clone(), format!("{name}_USR"), format!("{name}_PSW")] {
                            env.insert(n.clone());
                            creds.insert(n);
                        }
                    }
                }
            }
            "withCredentials" => {
                for b in items(c) {
                    let Expr::Call(b) = b else { continue };
                    for a in &b.args {
                        let var = a
                            .name
                            .as_deref()
                            .is_some_and(|n| n == "variable" || n.ends_with("Variable"));
                        if let (true, Expr::Str(s)) = (var, &a.value) {
                            env.insert(s.value(text).to_string());
                            creds.insert(s.value(text).to_string());
                        }
                    }
                }
            }
            "withEnv" => {
                for e in items(c) {
                    if let Expr::Str(s) = e {
                        if let Some((name, _)) = s.value(text).split_once('=') {
                            env.insert(name.trim().to_string());
                        }
                    }
                }
            }
            _ => {}
        });
        Scope { creds, env }
    }

    /// The environment variable an interpolated expression reads, if it is one.
    fn env_name<'e>(&self, e: &'e str) -> Option<&'e str> {
        let name = e
            .strip_prefix("env.")
            .or_else(|| e.strip_prefix("params."))
            .or_else(|| self.env.contains(e).then_some(e))?;
        (!name.is_empty() && root(name) == name).then_some(name)
    }
}

/// The expressions of a step's first argument list (`withCredentials([a, b])`).
fn items(c: &Call) -> impl Iterator<Item = &Expr> {
    c.args.first().into_iter().flat_map(|a| match &a.value {
        Expr::List { items, .. } => items.iter().collect::<Vec<_>>(),
        e => vec![e],
    })
}

/// `s` rewritten as a single-quoted string whose `${NAME}` the shell expands —
/// `None` unless every interpolation is an environment variable.
fn single_quoted(text: &str, s: &StrLit, scope: &Scope) -> Option<String> {
    let quote = match s.quote {
        Quote::Double => "'",
        Quote::TripleDouble => "'''",
        _ => return None,
    };
    let mut out = String::new();
    let mut i = s.inner.start;
    let mut interps = s.interpolations.iter().peekable();
    while i < s.inner.end {
        if let Some(sp) = interps.next_if(|sp| sp.start == i) {
            let name = scope.env_name(StrLit::interpolation_expr(*sp, text))?;
            out.push_str(&format!("${{{name}}}"));
            i = sp.end;
            continue;
        }
        let ch = text[i..].chars().next()?;
        i += ch.len_utf8();
        match ch {
            '\\' => {
                let next = text[i..].chars().next()?;
                i += next.len_utf8();
                match next {
                    '$' | '"' => out.push(next),
                    _ => {
                        out.push('\\');
                        out.push(next);
                    }
                }
            }
            '\'' => out.push_str("\\'"),
            _ => out.push(ch),
        }
    }
    Some(format!("{quote}{out}{quote}"))
}

/// Every statement list of the file: bodies of closures, methods, classes, control blocks.
fn for_each_list<'a>(stmts: &'a [Stmt], f: &mut dyn FnMut(&'a [Stmt])) {
    f(stmts);
    for s in stmts {
        match s {
            Stmt::Call(c) => call_lists(c, f),
            Stmt::Def { body, .. } => body.iter().for_each(|b| for_each_list(&b.body, f)),
            Stmt::Class { body, .. } => for_each_list(&body.body, f),
            Stmt::Control { blocks, .. } => blocks.iter().for_each(|b| for_each_list(&b.body, f)),
            Stmt::Annotated { stmt, .. } => for_each_list(std::slice::from_ref(stmt.as_ref()), f),
            Stmt::Assign { value, .. } | Stmt::Expr(value) => expr_lists(value, f),
            _ => {}
        }
    }
}

fn call_lists<'a>(c: &'a Call, f: &mut dyn FnMut(&'a [Stmt])) {
    c.args.iter().for_each(|a| expr_lists(&a.value, f));
    if let Some(b) = &c.closure {
        for_each_list(&b.body, f);
    }
}

fn expr_lists<'a>(e: &'a Expr, f: &mut dyn FnMut(&'a [Stmt])) {
    match e {
        Expr::Closure(b) => for_each_list(&b.body, f),
        Expr::Call(c) => call_lists(c, f),
        Expr::Map { entries, .. } => entries.iter().for_each(|a| expr_lists(&a.value, f)),
        Expr::List { items, .. } => items.iter().for_each(|i| expr_lists(i, f)),
        _ => {}
    }
}

/// A step JX008 may merge: `sh` / `echo` with a literal script and no result
/// option; the key is its name and its other arguments as written.
fn mergeable<'a>(p: &'a Parsed, st: &'a Stmt) -> Option<(&'a Call, &'a StrLit, String)> {
    let Stmt::Call(c) = st else { return None };
    if c.receiver.is_some() || c.closure.is_some() || !(c.name == "sh" || c.name == "echo") {
        return None;
    }
    let s = if c.name == "sh" {
        script(c)?
    } else {
        c.first_string()?
    };
    if c.args
        .iter()
        .any(|a| matches!(a.name.as_deref(), Some("returnStdout" | "returnStatus")))
    {
        return None;
    }
    let options: Vec<&str> = c
        .args
        .iter()
        .filter(|a| !matches!(&a.value, Expr::Str(v) if v.span == s.span))
        .map(|a| p.slice(a.span))
        .collect();
    Some((c, s, format!("{}({})", c.name, options.join(", "))))
}

fn merge_runs(p: &Parsed, stmts: &[Stmt], out: &mut Vec<Finding>) {
    let text = p.text();
    let mut i = 0;
    while i < stmts.len() {
        let Some((_, _, key)) = mergeable(p, &stmts[i]) else {
            i += 1;
            continue;
        };
        let mut j = i + 1;
        while j < stmts.len()
            && mergeable(p, &stmts[j]).is_some_and(|(_, _, k)| k == key)
            && text[stmts[j - 1].span().end..stmts[j].span().start]
                .chars()
                .all(|c| c.is_whitespace() || c == ';')
        {
            j += 1;
        }
        if j - i >= 2 {
            out.push(merge(p, &stmts[i..j]));
        }
        i = j;
    }
}

fn merge(p: &Parsed, run: &[Stmt]) -> Finding {
    let text = p.text();
    let parts: Vec<(&Call, &StrLit)> = run
        .iter()
        .filter_map(|st| mergeable(p, st).map(|(c, s, _)| (c, s)))
        .collect();
    let name = parts[0].0.name.as_str();
    let span = Span::new(run[0].span().start, run[run.len() - 1].span().end);
    let interpolating = |q: Quote| matches!(q, Quote::Double | Quote::TripleDouble);
    let family: HashSet<Option<bool>> = parts
        .iter()
        .map(|(_, s)| match s.quote {
            Quote::Slashy | Quote::DollarSlashy => None,
            q => Some(interpolating(q)),
        })
        .collect();
    let merged = match (name, family.iter().next()) {
        (_, Some(None)) | (_, None) => None,
        _ if family.len() > 1 => None,
        ("sh", Some(Some(gstring))) => {
            let q = if *gstring { "\"\"\"" } else { "'''" };
            let indent = indent_at(text, run[0].span().start);
            let lines: Vec<String> = parts
                .iter()
                .flat_map(|(_, s)| script_lines(s, text))
                .map(|l| {
                    if l.is_empty() {
                        l
                    } else {
                        format!("{indent}    {l}")
                    }
                })
                .collect();
            Some(format!("{q}\n{}\n{indent}{q}", lines.join("\n")))
        }
        // echo: one message, the lines joined with \n (single-line strings only).
        (_, Some(Some(gstring))) => {
            let q = if *gstring { "\"" } else { "'" };
            parts
                .iter()
                .all(|(_, s)| matches!(s.quote, Quote::Single | Quote::Double))
                .then(|| {
                    let body: Vec<&str> = parts.iter().map(|(_, s)| s.value(text)).collect();
                    format!("{q}{}{q}", body.join("\\n"))
                })
        }
    };
    let fix = merged.map(|m| Fix::Edits {
        title: format!("Merge the {} {name} steps into one", parts.len()),
        edits: vec![
            Edit {
                span: parts[0].1.span,
                text: m,
            },
            Edit {
                span: Span::new(run[0].span().end, span.end),
                text: String::new(),
            },
        ],
    });
    let what = if name == "sh" {
        "starts its own shell process on the agent and its own log block"
    } else {
        "is its own step in the log and the build's flow graph"
    };
    Finding {
        rule: "JX008",
        severity: Severity::Info,
        message: format!(
            "{} consecutive {name} steps: each one {what}. Merge them into one {name} step.",
            parts.len()
        ),
        span,
        fix,
    }
}

/// A script's lines: a one-line string as is, a triple-quoted one without its
/// first and last line breaks and its common indentation.
fn script_lines(s: &StrLit, text: &str) -> Vec<String> {
    let v = s.value(text);
    if matches!(s.quote, Quote::Single | Quote::Double) {
        return vec![v.to_string()];
    }
    let v = v
        .strip_prefix("\r\n")
        .or_else(|| v.strip_prefix('\n'))
        .unwrap_or(v)
        .trim_end();
    let common = v
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);
    v.lines()
        .map(|l| {
            if l.trim().is_empty() {
                String::new()
            } else {
                l[common..].trim_end().to_string()
            }
        })
        .collect()
}
