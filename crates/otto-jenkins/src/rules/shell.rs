//! The rules about shell steps: JX001 credentials and JX002 parameters
//! interpolated by Groovy into a script, JX008 consecutive `sh` / `echo` steps.

use std::collections::{HashMap, HashSet};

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
        let at = s.span.start;
        let exprs: Vec<&str> = s
            .interpolations
            .iter()
            .map(|i| StrLit::interpolation_expr(*i, text))
            .collect();
        let mut creds: Vec<&str> = exprs
            .iter()
            .map(|e| root(e.strip_prefix("env.").unwrap_or(e)))
            .filter(|r| scope.has(r, at, &[Kind::Cred]))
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
        let step = c.name.as_str();
        // Only `sh` is rewritten: cmd.exe and PowerShell read other variable
        // syntax, and cmd expands %X% before it parses the line.
        let quoted = if step == "sh" {
            single_quoted(text, s, &scope)
        } else {
            Err(NoFix::NotSh)
        };
        let how = match &quoted {
            Ok(_) => String::new(),
            Err(NoFix::NotSh) => format!(" Otto does not rewrite {step} scripts: change the quotes and the variable syntax by hand."),
            Err(NoFix::ShellQuoted) => " Otto offers no fix here: the value sits inside the shell's single quotes (or a quoted heredoc), where the shell would not expand a variable; use double quotes there first.".into(),
            Err(NoFix::Groovy) => " Pass the other Groovy values in with withEnv([\"NAME=${value}\"]) and read them as $NAME too.".into(),
        };
        let fix = quoted.ok().map(|q| Fix::Edits {
            title: SINGLE_QUOTE_FIX.into(),
            edits: vec![Edit { span: s.span, text: q }],
        });
        let read = |names: &[&str]| {
            names
                .iter()
                .map(|n| match step {
                    "sh" => format!("${n}"),
                    "bat" => format!("%{n}%"),
                    _ => format!("$env:{n}"),
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        if !creds.is_empty() {
            out.push(Finding {
                rule: "JX001",
                severity: Severity::Warning,
                message: format!(
                    "Groovy interpolates the credential {} into this {step} script, so the secret lands in the process arguments (visible with ps) and any shell metacharacters in it run. Use a single-quoted script and let the shell read {} from the environment.{how}",
                    creds.join(", "),
                    read(&creds),
                ),
                span: s.span,
                fix: fix.clone(),
            });
        }
        if !params.is_empty() {
            // cmd expands %X% before it parses the line, so a value's & | < > would
            // still run: delayed expansion (!X!) reads it after parsing.
            let reads = if step == "bat" {
                format!(
                    "{} after setlocal EnableDelayedExpansion (cmd expands %X% before it parses the line, so its metacharacters would still run)",
                    params.iter().map(|p| format!("!{p}!")).collect::<Vec<_>>().join(", ")
                )
            } else {
                read(&params)
            };
            out.push(Finding {
                rule: "JX002",
                severity: Severity::Warning,
                message: format!(
                    "Groovy interpolates {} into this {step} script: a value with shell metacharacters (; | $( )) runs as a command. Use a single-quoted script and read {reads} — Jenkins exposes every parameter as an environment variable.{how}",
                    params.iter().map(|p| format!("params.{p}")).collect::<Vec<_>>().join(", "),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// An environment variable.
    Env,
    /// An environment variable holding a secret.
    Cred,
    /// A Groovy variable: `${X}` reads it, not the environment.
    Groovy,
}

/// The names bound around the steps, each for the part of the file it holds in:
/// `environment { }` entries for the block they are written in (nested stages
/// and `post` included), `withEnv` / `withCredentials` variables for their
/// body, `def X` for the rest of its block and a bare `X = …` everywhere.
/// `env_set`: names a script assigns as `env.X = …` (they hide a parameter).
struct Scope {
    bound: HashMap<String, Vec<(Span, Kind)>>,
    env_set: HashSet<String>,
}

impl Scope {
    fn of(p: &Parsed) -> Scope {
        let text = p.text();
        let mut bound: HashMap<String, Vec<(Span, Kind)>> = HashMap::new();
        let mut add_bound = |name: String, region: Span, kind: Kind| {
            bound.entry(name).or_default().push((region, kind));
        };
        let mut env_set = HashSet::new();
        let mut env_bodies = Vec::new();
        p.for_each_call(&mut |c| {
            let Some(body) = c.closure.as_ref().map(|b| b.span) else {
                return;
            };
            match c.name.as_str() {
                "environment" => env_bodies.push(body),
                "withCredentials" => {
                    for b in items(c) {
                        let Expr::Call(b) = b else { continue };
                        for a in &b.args {
                            let var = a
                                .name
                                .as_deref()
                                .is_some_and(|n| n == "variable" || n.ends_with("Variable"));
                            if let (true, Expr::Str(s)) = (var, &a.value) {
                                add_bound(s.value(text).to_string(), body, Kind::Cred);
                            }
                        }
                    }
                }
                "withEnv" => {
                    for e in items(c) {
                        if let Expr::Str(s) = e {
                            if let Some((name, _)) = s.value(text).split_once('=') {
                                add_bound(name.trim().to_string(), body, Kind::Env);
                            }
                        }
                    }
                }
                _ => {}
            }
        });
        let whole = Span::new(0, text.len());
        for_each_list(&p.body, &mut |stmts| {
            let (Some(first), Some(last)) = (stmts.first(), stmts.last()) else {
                return;
            };
            let block = Span::new(first.span().start, last.span().end);
            for st in stmts {
                match st {
                    Stmt::Call(c) if c.name == "environment" && c.receiver.is_none() => {
                        for e in c.body() {
                            let Stmt::Assign {
                                target: Expr::Ident { name, .. },
                                value,
                                ..
                            } = e
                            else {
                                continue;
                            };
                            if matches!(value, Expr::Call(v) if v.name == "credentials") {
                                for n in
                                    [name.clone(), format!("{name}_USR"), format!("{name}_PSW")]
                                {
                                    add_bound(n, block, Kind::Cred);
                                }
                            } else {
                                add_bound(name.clone(), block, Kind::Env);
                            }
                        }
                    }
                    Stmt::Assign {
                        target: Expr::Ident { name, .. },
                        declared,
                        span,
                        ..
                    } if !env_bodies.iter().any(|b| b.contains(span.start)) => {
                        let region = if *declared {
                            Span::new(span.start, block.end)
                        } else {
                            whole
                        };
                        add_bound(name.clone(), region, Kind::Groovy);
                    }
                    Stmt::Assign {
                        target: Expr::Property { receiver, name, .. },
                        ..
                    } if matches!(receiver.as_ref(), Expr::Ident { name: r, .. } if r == "env") => {
                        env_set.insert(name.clone());
                    }
                    _ => {}
                }
            }
        });
        Scope { bound, env_set }
    }

    /// `name` is bound as one of `kinds` at offset `at`.
    fn has(&self, name: &str, at: usize, kinds: &[Kind]) -> bool {
        self.bound.get(name).is_some_and(|entries| {
            entries
                .iter()
                .any(|(region, k)| region.contains(at) && kinds.contains(k))
        })
    }

    /// `${name}` at `at` reads an environment variable.
    fn env_at(&self, name: &str, at: usize) -> bool {
        self.has(name, at, &[Kind::Env, Kind::Cred]) && !self.has(name, at, &[Kind::Groovy])
    }

    /// The environment variable an interpolated expression at `at` surely reads:
    /// `env.X`, `params.X` unless `environment` / `withEnv` / `env.X = …` sets
    /// another X, or a bound environment name no Groovy variable hides.
    fn env_name<'e>(&self, e: &'e str, at: usize) -> Option<&'e str> {
        let name = if let Some(n) = e.strip_prefix("env.") {
            n
        } else if let Some(n) = e.strip_prefix("params.") {
            (!self.has(n, at, &[Kind::Env, Kind::Cred]) && !self.env_set.contains(n))
                .then_some(n)?
        } else {
            self.env_at(e, at).then_some(e)?
        };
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

/// Why a script gets no single-quote fix.
enum NoFix {
    /// Not `sh`.
    NotSh,
    /// An interpolation the shell would not expand where it stands.
    ShellQuoted,
    /// An interpolation that is not surely an environment variable (or a quote
    /// form that is not a plain GString).
    Groovy,
}

/// A POSIX shell's quoting state, fed the script one character at a time.
#[derive(Default)]
struct ShQuote {
    single: bool,
    double: bool,
    escaped: bool,
}

impl ShQuote {
    fn feed(&mut self, c: char) {
        if self.escaped {
            self.escaped = false;
        } else if self.single {
            self.single = c != '\'';
        } else if c == '\\' {
            self.escaped = true;
        } else if c == '"' {
            self.double = !self.double;
        } else if c == '\'' && !self.double {
            self.single = true;
        }
    }
}

/// `<<'EOF'`, `<<"EOF"`, `<<\EOF`: a heredoc whose body the shell does not expand.
fn quoted_heredoc(v: &str) -> bool {
    v.match_indices("<<").any(|(i, _)| {
        v[i + 2..]
            .trim_start_matches('-')
            .trim_start()
            .starts_with(['\'', '"', '\\'])
    })
}

/// `s` rewritten as a single-quoted string whose `${NAME}` the shell expands —
/// only when every interpolation surely is an environment variable and stands
/// where the shell expands variables.
fn single_quoted(text: &str, s: &StrLit, scope: &Scope) -> Result<String, NoFix> {
    let quote = match s.quote {
        Quote::Double => "'",
        Quote::TripleDouble => "'''",
        _ => return Err(NoFix::Groovy),
    };
    if quoted_heredoc(s.value(text)) {
        return Err(NoFix::ShellQuoted);
    }
    let mut out = String::new();
    let mut shell = ShQuote::default();
    let mut i = s.inner.start;
    let mut interps = s.interpolations.iter().peekable();
    while i < s.inner.end {
        if let Some(sp) = interps.next_if(|sp| sp.start == i) {
            let name = scope
                .env_name(StrLit::interpolation_expr(*sp, text), s.span.start)
                .ok_or(NoFix::Groovy)?;
            if shell.single {
                return Err(NoFix::ShellQuoted);
            }
            out.push_str(&format!("${{{name}}}"));
            i = sp.end;
            continue;
        }
        let ch = text[i..].chars().next().ok_or(NoFix::Groovy)?;
        i += ch.len_utf8();
        match ch {
            '\\' => {
                let next = text[i..].chars().next().ok_or(NoFix::Groovy)?;
                i += next.len_utf8();
                shell.feed(match next {
                    'n' => '\n',
                    't' => '\t',
                    c => c,
                });
                match next {
                    '$' | '"' => out.push(next),
                    _ => {
                        out.push('\\');
                        out.push(next);
                    }
                }
            }
            '\'' => {
                shell.feed(ch);
                out.push_str("\\'");
            }
            _ => {
                shell.feed(ch);
                out.push(ch);
            }
        }
    }
    Ok(format!("{quote}{out}{quote}"))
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
            && text
                .get(stmts[j - 1].span().end..stmts[j].span().start)
                .is_some_and(|gap| gap.chars().all(|c| c.is_whitespace() || c == ';'))
        {
            j += 1;
        }
        if j - i >= 2 {
            if let Some(finding) = merge(p, &stmts[i..j]) {
                out.push(finding);
            }
        }
        i = j;
    }
}

fn merge(p: &Parsed, run: &[Stmt]) -> Option<Finding> {
    let text = p.text();
    let parts: Vec<(&Call, &StrLit)> = run
        .iter()
        .filter_map(|st| mergeable(p, st).map(|(c, s, _)| (c, s)))
        .collect();
    let first_part = parts.first()?;
    let (first_stmt, last_stmt) = (run.first()?, run.last()?);
    let name = first_part.0.name.as_str();
    let span = Span::new(first_stmt.span().start, last_stmt.span().end);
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
        ("sh", Some(Some(_))) if unsafe_merge(&parts, text).is_some() => None,
        ("sh", Some(Some(gstring))) => {
            // Each script in its own ( … ) subshell: a cd, export, set, exit or
            // variable stays inside it, as it did in its own sh step, and under
            // the step's -e a failing script still stops the rest.
            let q = if *gstring { "\"\"\"" } else { "'''" };
            let indent = indent_at(text, first_stmt.span().start);
            let mut lines = Vec::new();
            for (_, s) in &parts {
                lines.push(format!("{indent}    ("));
                lines.extend(script_lines(s, text).into_iter().map(|l| {
                    if l.is_empty() {
                        l
                    } else {
                        format!("{indent}        {l}")
                    }
                }));
                lines.push(format!("{indent}    )"));
            }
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
                span: first_part.1.span,
                text: m,
            },
            Edit {
                span: Span::new(first_stmt.span().end, span.end),
                text: String::new(),
            },
        ],
    });
    let what = if name == "sh" {
        "starts its own shell process on the agent and its own log block"
    } else {
        "is its own step in the log and the build's flow graph"
    };
    let why = match unsafe_merge(&parts, text).filter(|_| name == "sh") {
        Some(reason) => format!(" Otto offers no automatic merge: {reason}."),
        None => String::new(),
    };
    Some(Finding {
        rule: "JX008",
        severity: Severity::Info,
        message: format!(
            "{} consecutive {name} steps: each one {what}. Merge them into one {name} step.{why}",
            parts.len()
        ),
        span,
        fix,
    })
}

/// Why the scripts cannot be merged without changing what they run: the
/// merge re-indents their lines and wraps them in `( … )`.
fn unsafe_merge(parts: &[(&Call, &StrLit)], text: &str) -> Option<&'static str> {
    for (_, s) in parts {
        let v = s.value(text);
        if v.trim_start().starts_with("#!") {
            return Some("a script names its interpreter (#!)");
        }
        if v.contains("<<") {
            return Some("a script has a heredoc, whose lines must stay as written");
        }
        if v.lines().any(|l| l.trim_end().ends_with('\\')) {
            return Some("a script continues a line with a backslash");
        }
        let mut shell = ShQuote::default();
        for ch in v.chars() {
            if ch == '\n' && (shell.single || shell.double) {
                return Some("a script has a quoted string over several lines");
            }
            shell.feed(ch);
        }
    }
    None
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
