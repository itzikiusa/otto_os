//! The `check` step's deterministic half (goal.md §2.1): its params, the
//! command criteria through otto-automation's `verify_command` (exit status
//! is ground truth; the evidence keeps an 8 KiB tail, every byte goes to
//! `<step base>.<criterion id>.log`), the rule criteria over the iteration
//! context, and the evaluator's and completion review's handoffs. The
//! decisions themselves are [`crate::criteria`]; otto-server's
//! `nodes/check.rs` only runs the agent turns and waits for a person.

use crate::criteria::{self, Assessed, Evaluation};
use crate::goal_progress::format_num;
use crate::script_run::{ScriptHost, ScriptRun};
use otto_automation::verify_command::{self, End, Spec};
use otto_core::agent_runtime::{Attention, AttentionKind};
use otto_core::workflows::{Criterion, CriterionProgress, HumanEntry, VerifyKind};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// A `check` node's params.
#[derive(Debug, Clone)]
pub struct CheckParams {
    pub criteria: Vec<Criterion>,
    /// `evaluator.{provider, model, effort}` (empty = the run default).
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub instructions: Option<String>,
    pub final_review: bool,
}

impl CheckParams {
    pub fn parse(p: &Value) -> Result<Self, String> {
        let criteria: Vec<Criterion> =
            serde_json::from_value(p.get("criteria").cloned().unwrap_or(Value::Null))
                .map_err(|e| format!("check: criteria: {e}"))?;
        if criteria.is_empty() {
            return Err("check: needs at least one criterion".into());
        }
        if criteria.iter().all(|c| c.advisory) {
            return Err("check: at least one criterion must be required".into());
        }
        let text = |v: Option<&Value>| {
            v.and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let ev = p.get("evaluator");
        Ok(Self {
            provider: text(ev.and_then(|e| e.get("provider"))),
            model: text(ev.and_then(|e| e.get("model"))),
            effort: text(ev.and_then(|e| e.get("effort"))),
            instructions: text(p.get("instructions")),
            final_review: p.get("final_review").and_then(Value::as_bool) == Some(true),
            criteria,
        })
    }

    pub fn needs_agent(&self) -> bool {
        self.criteria.iter().any(|c| c.verify == VerifyKind::Agent)
    }
}

/// The command and rule criteria, decided before any agent runs; `ictx` is
/// the loop's iteration context `{iteration, steps, last, input}`. `Err`
/// only when a command could not run at all.
pub async fn decide_commands_and_rules(
    host: &dyn ScriptHost,
    at: &ScriptRun<'_>,
    criteria: &[Criterion],
    ictx: &Value,
) -> Result<Vec<Assessed>, String> {
    let mut out = vec![];
    for c in criteria {
        let (met, evidence, progress, by) = match c.verify {
            VerifyKind::Command => {
                let (met, evidence, progress) = match run_command(host, at, c).await {
                    Err(reason) if c.advisory => (false, reason, None),
                    other => other?,
                };
                (met, evidence, progress, "command")
            }
            VerifyKind::Expr => {
                let (met, evidence, progress) = rule(c, ictx);
                (met, evidence, progress, "rule")
            }
            _ => continue,
        };
        out.push(Assessed {
            id: c.id.clone(),
            met,
            evidence,
            verified_by: Some(by.into()),
            progress,
        });
    }
    Ok(out)
}

async fn run_command(
    host: &dyn ScriptHost,
    at: &ScriptRun<'_>,
    c: &Criterion,
) -> Result<(bool, String, Option<CriterionProgress>), String> {
    let command = c.command.as_deref().unwrap_or("").trim();
    if command.is_empty() {
        return Ok((false, format!("{}: no command to run", c.id), None));
    }
    let mut vars = vec![
        ("OTTO_RUN_ID".to_string(), at.run_id.to_string()),
        (
            "OTTO_CONTEXT_DIR".to_string(),
            at.files.dir_str().unwrap_or_default(),
        ),
        ("OTTO_WORKTREE".to_string(), at.run_cwd.to_string()),
    ];
    if let Some(path) = host.login_path() {
        vars.push(("PATH".into(), path));
    }
    let log = at
        .files
        .step_md_path(at.step_base)
        .map(|p| p.with_extension(format!("{}.log", c.id)));
    let sandbox = host.sandbox(at.run_cwd).await;
    let timeout = criteria::command_timeout_s(c);
    let spec = Spec {
        env: &vars,
        sandbox: sandbox.as_ref(),
        cache_tag: Some(at.run_id),
        output_cap: criteria::VERIFY_OUTPUT_TAIL_BYTES,
        log_file: log.as_deref(),
        ..Spec::new(at.run_cwd, command, Duration::from_secs(timeout))
    };
    // Cancel drops this future, which kills the process group.
    let done = Box::pin(verify_command::execute(&spec, std::future::pending())).await;
    match done.end {
        End::Exited(code) => {
            let (met, ev) = criteria::command_evidence(code, &done.output);
            let prog = criteria::command_progress(code, &done.output);
            Ok((met, ev, (!prog.is_empty()).then_some(prog)))
        }
        End::TimedOut => {
            let mut values = BTreeMap::new();
            values.insert("timed_out".into(), json!(true));
            if let Some(line) = criteria::last_meaningful_line(&done.output) {
                values.insert("last_line".into(), json!(line));
            }
            let prog = CriterionProgress {
                label: Some(format!("timed out after {timeout} s")),
                values,
                ..CriterionProgress::default()
            };
            Ok((
                false,
                criteria::with_output(
                    &format!("verify command timed out after {timeout} s"),
                    &done.output,
                ),
                Some(prog),
            ))
        }
        End::Canceled => Err(format!("{}: canceled", c.id)),
        End::Failed(m) => Err(format!("{}: could not run the command: {m}", c.id)),
    }
}

/// A rule criterion: `expr` over the iteration context, recording the
/// inspected identifiers and values — and when it reads a review step's
/// output, its score, threshold, must-fix and should-fix counts.
pub(crate) fn rule(c: &Criterion, ictx: &Value) -> (bool, String, Option<CriterionProgress>) {
    let expr = c.expr.as_deref().unwrap_or("").trim();
    let insp = otto_core::expr::inspect_bool(expr, ictx);
    let met = insp.met;
    let mut values: BTreeMap<String, Value> = BTreeMap::new();
    for (path, val) in &insp.paths {
        values.insert(path.clone(), compact_value(val));
    }

    let referenced_steps = find_referenced_steps(&insp.paths, expr, ictx);
    let expr_num_value = insp.numeric_target.map(|(v, _)| v);
    let expr_num_target = insp.numeric_target.map(|(_, t)| t);
    let mut value = insp.numeric_is_floor.then_some(expr_num_value).flatten();
    let mut target = insp.numeric_is_floor.then_some(expr_num_target).flatten();
    let mut label: Option<String> = None;
    let mut review_evidence_note: Option<String> = None;
    let mut review_step: Option<&Value> = None;

    for step_out in &referenced_steps {
        if let Some(rev) = extract_review_progress(step_out, met, value, target) {
            for (k, v) in rev.values {
                values.insert(k, v);
            }
            value = value.or(rev.value);
            target = target.or(rev.target);
            label = rev.label;
            review_evidence_note = rev.evidence_note;
            review_step = Some(*step_out);
            break;
        }
    }

    if !met && label.is_none() {
        label = fallback_rule_label(&insp.paths, expr_num_value, expr_num_target);
    }

    let summary_step = review_step.or_else(|| {
        referenced_steps
            .iter()
            .copied()
            .find(|s| crate::step_util::brief_summary(s).is_some())
    });

    let mut evidence = format!("{expr} is {met}");
    if let Some(brief) = summary_step.and_then(crate::step_util::brief_summary) {
        evidence.push_str(" — ");
        evidence.push_str(&crate::step_util::truncate_sentences(&brief, 300));
    } else if let Some(note) = review_evidence_note {
        evidence.push_str(" — ");
        evidence.push_str(&note);
    }

    let progress = CriterionProgress {
        value,
        target,
        unit: None,
        label,
        values,
    };
    (met, evidence, (!progress.is_empty()).then_some(progress))
}

struct ReviewExtracted {
    value: Option<f64>,
    target: Option<f64>,
    label: Option<String>,
    evidence_note: Option<String>,
    values: Vec<(String, Value)>,
}

fn push_unique<'a>(found: &mut Vec<&'a Value>, out: &'a Value) {
    if !found.iter().any(|existing| std::ptr::eq(*existing, out)) {
        found.push(out);
    }
}

fn find_referenced_steps<'a>(
    paths: &[(String, Value)],
    expr: &str,
    ictx: &'a Value,
) -> Vec<&'a Value> {
    let mut found: Vec<&'a Value> = Vec::new();
    if let Some(steps) = ictx.get("steps").and_then(Value::as_object) {
        for (p, _) in paths {
            if let Some(rest) = p.strip_prefix("steps.") {
                let name = rest.split(['.', '[']).next().unwrap_or("");
                if let Some(out) = steps.get(name) {
                    push_unique(&mut found, out);
                }
            } else if let Some(rest) = p.strip_prefix("steps[") {
                // Match against actual step keys (longest match first) so step
                // names with spaces, dots or brackets resolve cleanly.
                let matched = steps
                    .iter()
                    .filter(|(name, _)| {
                        rest.strip_prefix(name.as_str()).is_some_and(|after| {
                            after == "]" || after.starts_with("].") || after.starts_with("][")
                        })
                    })
                    .max_by_key(|(name, _)| name.len())
                    .map(|(_, out)| out);
                if let Some(out) = matched {
                    push_unique(&mut found, out);
                }
            }
        }
        if found.is_empty() {
            for (name, out) in steps {
                let mentioned = expr.match_indices("steps").any(|(idx, _)| {
                    let after = &expr[idx + 5..];
                    after
                        .strip_prefix('.')
                        .is_some_and(|r| r.starts_with(name.as_str()))
                        || after
                            .strip_prefix("[\"")
                            .and_then(|r| r.strip_prefix(name.as_str()))
                            .is_some_and(|r| r.starts_with("\"]"))
                        || after
                            .strip_prefix("['")
                            .and_then(|r| r.strip_prefix(name.as_str()))
                            .is_some_and(|r| r.starts_with("']"))
                });
                if mentioned {
                    push_unique(&mut found, out);
                }
            }
        }
    }
    if paths
        .iter()
        .any(|(p, _)| p == "last" || p.starts_with("last.") || p.starts_with("last["))
    {
        if let Some(out) = ictx.get("last").filter(|v| v.is_object()) {
            push_unique(&mut found, out);
        }
    }
    found
}

fn extract_review_progress(
    out: &Value,
    met: bool,
    expr_value: Option<f64>,
    expr_target: Option<f64>,
) -> Option<ReviewExtracted> {
    let looks_like_review = out.get("threshold").and_then(Value::as_f64).is_some()
        || (out.get("score").is_some()
            && (out.get("severity").is_some()
                || out.get("blocking").is_some()
                || out.get("must_fix").is_some()
                || out.get("outcome").is_some()));
    if !looks_like_review {
        return None;
    }

    let score = out
        .get("score")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite());
    let threshold = out
        .get("threshold")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite());
    let must_fix = out
        .pointer("/severity/bug")
        .and_then(Value::as_u64)
        .or_else(|| out.get("must_fix").and_then(Value::as_u64))
        .or_else(|| out.get("blocking").and_then(Value::as_u64));
    let should_fix = out
        .pointer("/severity/warn")
        .and_then(Value::as_u64)
        .or_else(|| out.get("should_fix").and_then(Value::as_u64))
        .or_else(|| out.get("advisory").and_then(Value::as_u64));

    let mut values = Vec::new();
    if let Some(s) = score {
        values.push(("score".into(), json_number(s)));
    }
    if let Some(t) = threshold {
        values.push(("threshold".into(), json_number(t)));
    }
    if let Some(m) = must_fix {
        values.push(("must_fix".into(), json!(m)));
    }
    if let Some(sf) = should_fix {
        values.push(("should_fix".into(), json!(sf)));
    }

    let val = expr_value.or(score);
    let tgt = expr_target.or(threshold);

    let label = if met {
        None
    } else if out.get("outcome").and_then(Value::as_str) == Some("incomplete")
        || out.get("complete").and_then(Value::as_bool) == Some(false)
    {
        Some("review incomplete".into())
    } else if out.get("no_changes").and_then(Value::as_bool) == Some(true) {
        Some("empty diff — nothing reviewed".into())
    } else {
        match (must_fix.unwrap_or(0), should_fix.unwrap_or(0)) {
            (m, s) if m > 0 && s > 0 => Some(format!(
                "{m} must-fix, {s} should-fix {} left",
                if m + s == 1 { "finding" } else { "findings" }
            )),
            (m, 0) if m > 0 => Some(format!(
                "{m} must-fix {} left",
                if m == 1 { "finding" } else { "findings" }
            )),
            (0, s) if s > 0 => Some(format!(
                "{s} should-fix {} left",
                if s == 1 { "finding" } else { "findings" }
            )),
            _ => match (val, tgt) {
                (Some(v), Some(t)) if v < t => Some(format!(
                    "score {} below target {}",
                    format_num(v),
                    format_num(t)
                )),
                _ => out
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| otto_core::agent_runtime::clip(s, 120)),
            },
        }
    };

    let evidence_note = match (val, tgt, label.as_deref()) {
        (Some(v), Some(t), Some(l)) => Some(format!("{} / {}, {l}", format_num(v), format_num(t))),
        (Some(v), Some(t), None) => Some(format!("{} / {}", format_num(v), format_num(t))),
        (_, _, Some(l)) => Some(l.to_string()),
        _ => None,
    };

    Some(ReviewExtracted {
        value: val,
        target: tgt,
        label,
        evidence_note,
        values,
    })
}

fn fallback_rule_label(
    paths: &[(String, Value)],
    value: Option<f64>,
    target: Option<f64>,
) -> Option<String> {
    if let (Some(v), Some(t), Some((p, _))) = (value, target, paths.first()) {
        return Some(format!(
            "{p} = {} (target {})",
            format_num(v),
            format_num(t)
        ));
    }
    let items: Vec<String> = paths
        .iter()
        .take(2)
        .map(|(p, v)| format!("{p} = {}", format_scalar(v)))
        .collect();
    (!items.is_empty()).then(|| items.join(", "))
}

fn compact_value(v: &Value) -> Value {
    match v {
        Value::Bool(_) | Value::Number(_) | Value::Null => v.clone(),
        Value::String(s) => Value::String(otto_core::agent_runtime::clip(s, 120)),
        other => Value::String(otto_core::agent_runtime::clip(&other.to_string(), 120)),
    }
}

fn format_scalar(v: &Value) -> String {
    match v {
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Null => "null".into(),
        Value::String(s) => otto_core::agent_runtime::clip(s, 60),
        other => otto_core::agent_runtime::clip(&other.to_string(), 60),
    }
}

fn json_number(n: f64) -> Value {
    // Every f64 >= 2^53 is "integral", so only values inside i64's range may
    // take the integer form; `1e20 as i64` would saturate to i64::MAX.
    if (n - n.round()).abs() < 1e-9 && n >= i64::MIN as f64 && n < i64::MAX as f64 {
        json!(n.round() as i64)
    } else {
        json!(n)
    }
}

/// The evaluator's answer: its handoff file, else its reply.
pub fn evaluation(handoff: Option<&str>, reply: &str) -> Option<Evaluation> {
    handoff
        .and_then(criteria::parse_evaluation)
        .or_else(|| criteria::parse_evaluation(reply))
}

/// The completion review's prompt: the goal (criteria and instructions) and
/// where its JSON goes.
pub fn review_prompt(p: &CheckParams, handoff: &str) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(
        criteria::COMPLETION_REVIEW_PROMPT.len() + 64 + p.criteria.len() * 64 + handoff.len(),
    );
    let _ = write!(
        s,
        "{}\n\nThe goal's criteria:\n",
        criteria::COMPLETION_REVIEW_PROMPT
    );
    for c in p.criteria.iter().filter(|c| !c.advisory) {
        let _ = writeln!(s, "- {}", c.text);
    }
    if let Some(i) = &p.instructions {
        let _ = writeln!(s, "\n{i}");
    }
    let _ = write!(s, "\nWrite the JSON to {handoff}.");
    s
}

/// The checkpoint id of this inner check in the previous iteration
/// (`<loop>#<i-1>.<k>`), whose output carries the repeat signature.
pub fn previous_iteration_id(node_id: &str) -> Option<String> {
    let (loop_id, rest) = node_id.split_once('#')?;
    let (i, k) = rest.split_once('.')?;
    let i: u64 = i.parse().ok()?;
    (i > 1).then(|| format!("{loop_id}#{}.{k}", i - 1))
}

/// The previous check's repeat signature and count (its output).
pub fn previous_progress(output: Option<&Value>) -> Option<(String, u32)> {
    let o = output?;
    let sig = o.get("repeat_signature")?.as_str()?.to_string();
    Some((sig, o.get("repeated_failures")?.as_u64()? as u32))
}

/// The step's output: [`CheckOutput`](criteria::CheckOutput) plus a `summary` line.
pub fn output(out: &criteria::CheckOutput) -> Value {
    let mut v = serde_json::to_value(out).unwrap_or_default();
    v["summary"] = Value::String(format!("{} of {} criteria met", out.met, out.total));
    v
}

/// A check waiting for a person, keyed `(run, top-level node)` (DR-107).
#[derive(Clone)]
struct Parked {
    wait_id: String,
    criterion: Criterion,
    iteration: Option<u32>,
    tx: tokio::sync::mpsc::UnboundedSender<HumanEntry>,
}

type Key = (String, String);

fn waiting() -> &'static Mutex<HashMap<Key, Parked>> {
    static W: OnceLock<Mutex<HashMap<Key, Parked>>> = OnceLock::new();
    W.get_or_init(Default::default)
}

/// Forgets a parked check when its wait ends (a record, or a cancel).
pub struct Unpark(Key, String);
impl Drop for Unpark {
    fn drop(&mut self) {
        let mut waits = waiting().lock().unwrap_or_else(|e| e.into_inner());
        if waits.get(&self.0).is_some_and(|p| p.wait_id == self.1) {
            waits.remove(&self.0);
        }
    }
}

/// Park the check of `node_id` (the check, or the loop around it) on `c`:
/// the attention to raise, where the person's record arrives, and the guard.
pub fn park(
    run_id: &str,
    node_id: &str,
    c: &Criterion,
    iteration: Option<u32>,
) -> (
    Attention,
    tokio::sync::mpsc::UnboundedReceiver<HumanEntry>,
    Unpark,
) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let key = (run_id.to_string(), node_id.to_string());
    let wait_id = otto_core::new_id();
    let p = Parked {
        wait_id: wait_id.clone(),
        criterion: c.clone(),
        iteration,
        tx,
    };
    waiting()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.clone(), p);
    let text = format!("Check that {} — record what you verified", c.text);
    let mut a = Attention::new(AttentionKind::Verify, &text, chrono::Utc::now());
    a.criterion_id = Some(c.id.clone());
    a.request_id = Some(wait_id.clone());
    (a, rx, Unpark(key, wait_id))
}

/// A person's record for the criterion a check is parked on, bound to the
/// criterion's revision and the iteration. Conflict when that node's check
/// is not parked on that criterion.
pub async fn deliver(
    repo: &otto_state::WorkflowsRepo,
    run_id: &str,
    node_id: &str,
    criterion_id: &str,
    req: &otto_core::api::VerifyCriterionReq,
    by: &str,
) -> otto_core::Result<()> {
    let (parked, entry) = decision(
        run_id,
        node_id,
        criterion_id,
        req.wait_id.as_deref(),
        req.met,
        &req.evidence,
        by,
    )?;
    repo.record_verification(&run_id.to_string(), node_id, &parked.wait_id, &entry)
        .await?;
    let _ = parked.tx.send(entry);
    Ok(())
}

fn decision(
    run_id: &str,
    node_id: &str,
    criterion_id: &str,
    wait_id: Option<&str>,
    met: bool,
    evidence: &str,
    by: &str,
) -> otto_core::Result<(Parked, HumanEntry)> {
    let evidence = evidence.trim();
    if evidence.is_empty() || evidence.chars().nth(2_000).is_some() {
        return Err(otto_core::Error::Invalid(
            "evidence must be 1 to 2,000 characters".into(),
        ));
    }
    let key = (run_id.to_string(), node_id.to_string());
    let parked = waiting()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .filter(|p| p.criterion.id == criterion_id && wait_id.is_none_or(|id| id == p.wait_id))
        .cloned()
        .ok_or_else(|| {
            otto_core::Error::Conflict("that step is not waiting for this criterion".into())
        })?;
    let entry = HumanEntry {
        kind: "verify".into(),
        ask: Some(criterion_id.to_string()),
        text: evidence.to_string(),
        met: Some(met),
        revision: Some(criteria::revision(&parked.criterion)),
        iteration: parked.iteration,
        by: by.to_string(),
        at: chrono::Utc::now(),
    };
    Ok((parked, entry))
}

#[cfg(test)]
#[path = "check_run_tests.rs"]
mod tests;
