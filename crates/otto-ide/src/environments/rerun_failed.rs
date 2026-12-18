//! "Rerun Failed Tests": narrow a run configuration to the tests an earlier run failed, in
//! each runner's own selection syntax. Runners left out refuse rather than rerun everything.

use std::collections::BTreeMap;

use otto_core::{Error, Result};

use crate::types::{IdeRunConfig, IdeRunnerKind, IdeTestCaseResult};

/// Whether [`select_failed`] can narrow this runner (the UI offers the action for these).
pub(super) fn supports(runner: IdeRunnerKind) -> bool {
    matches!(
        runner,
        IdeRunnerKind::GoTest
            | IdeRunnerKind::CargoTest
            | IdeRunnerKind::Pytest
            | IdeRunnerKind::Vitest
            | IdeRunnerKind::Jest
            | IdeRunnerKind::Maven
    )
}

/// Point `cfg` at `failed` only.
pub(super) fn select_failed(cfg: &mut IdeRunConfig, failed: &[IdeTestCaseResult]) -> Result<()> {
    if !supports(cfg.runner) {
        return Err(Error::Invalid(format!(
            "Rerun failed tests isn't available for {:?} runs",
            cfg.runner
        )));
    }
    if failed.is_empty() {
        return Err(Error::Invalid("That run has no failed tests".into()));
    }
    let mut names: Vec<String> = Vec::new();
    let mut push = |n: String| {
        if !n.is_empty() && !names.contains(&n) {
            names.push(n);
        }
    };
    match cfg.runner {
        // `-run ^(TestA|TestB)$`: a failed subtest reruns its top-level test.
        IdeRunnerKind::GoTest => {
            for t in failed {
                push(regex::escape(t.name.split('/').next().unwrap_or_default()));
            }
            drop_flag_with_value(&mut cfg.args, "-run");
            cfg.test_filter = Some(format!("^({})$", names.join("|")));
        }
        // libtest takes several exact names after `--`.
        IdeRunnerKind::CargoTest => {
            for t in failed {
                push(t.name.clone());
            }
            cfg.test_filter = None;
            if !cfg.args.iter().any(|a| a == "--") {
                cfg.args.push("--".into());
            }
            cfg.args.extend(names);
            if !cfg.args.iter().any(|a| a == "--exact") {
                cfg.args.push("--exact".into());
            }
        }
        // `-k "(TestC and test_a) or test_b"`; parameters (`[1]`) rerun the whole test.
        IdeRunnerKind::Pytest => {
            for t in failed {
                let bare = t.name.split('[').next().unwrap_or_default();
                let parts: Vec<&str> = bare.split("::").filter(|p| !p.is_empty()).collect();
                push(match parts.len() {
                    0 => String::new(),
                    1 => parts[0].to_string(),
                    _ => format!("({})", parts.join(" and ")),
                });
            }
            drop_flag_with_value(&mut cfg.args, "-k");
            cfg.test_filter = Some(names.join(" or "));
        }
        // `-t` is a regex over the full name (describe blocks + title).
        IdeRunnerKind::Vitest | IdeRunnerKind::Jest => {
            for t in failed {
                push(regex::escape(&js_full_name(&t.name)));
            }
            drop_flag_with_value(&mut cfg.args, "-t");
            drop_flag_with_value(&mut cfg.args, "--testNamePattern");
            cfg.test_filter = Some(format!("({})", names.join("|")));
        }
        // Surefire `-Dtest=pkg.ATest#one+two,pkg.BTest`.
        _ => {
            let mut by_class: BTreeMap<&str, (Vec<&str>, std::collections::HashSet<&str>)> =
                BTreeMap::new();
            for t in failed {
                let class = t.suite.as_deref().unwrap_or(t.name.as_str());
                let method = t.name.split(['(', '[']).next().unwrap_or_default().trim();
                let (methods, seen) = by_class.entry(class).or_default();
                if method != class && !method.is_empty() && seen.insert(method) {
                    methods.push(method);
                }
            }
            cfg.args.retain(|a| !a.starts_with("-Dtest="));
            let mut sel = String::new();
            for (i, (c, (m, _))) in by_class.into_iter().enumerate() {
                if i > 0 {
                    sel.push(',');
                }
                sel.push_str(c);
                if !m.is_empty() {
                    sel.push('#');
                    for (j, name) in m.into_iter().enumerate() {
                        if j > 0 {
                            sel.push('+');
                        }
                        sel.push_str(name);
                    }
                }
            }
            cfg.test_filter = Some(sel);
        }
    }
    Ok(())
}

/// A Vitest/Jest result row's name as `-t` matches it: the file segment and duration
/// dropped, the `>` / `›` chain joined by spaces.
fn js_full_name(name: &str) -> String {
    let mut parts: Vec<&str> = name
        .split(" > ")
        .flat_map(|p| p.split(" › "))
        .map(str::trim)
        .collect();
    if parts.len() > 1 && parts[0].contains('.') && !parts[0].contains(' ') {
        parts.remove(0);
    }
    let joined = parts.join(" ");
    let t = joined.trim_end();
    // `adds (3 ms)` (Jest), `adds 3ms` (Vitest)
    let t = match t.strip_suffix(')').and_then(|s| s.rsplit_once(" (")) {
        Some((n, d)) if is_duration(&d.replace(' ', "")) => n,
        _ => match t.rsplit_once(' ') {
            Some((n, d)) if is_duration(d) => n,
            _ => t,
        },
    };
    t.trim().to_string()
}

fn is_duration(tok: &str) -> bool {
    let num = tok.strip_suffix("ms").or_else(|| tok.strip_suffix('s'));
    num.is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit() || c == '.'))
}

/// Remove `flag value` and `flag=value` from `args`.
fn drop_flag_with_value(args: &mut Vec<String>, flag: &str) {
    let eq = format!("{flag}=");
    let mut out = Vec::with_capacity(args.len());
    let mut it = std::mem::take(args).into_iter();
    while let Some(a) = it.next() {
        if a == flag {
            it.next();
        } else if !a.starts_with(&eq) {
            out.push(a);
        }
    }
    *args = out;
}
