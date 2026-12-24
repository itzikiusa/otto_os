//! What a plan does not settle. The values it depends on that nobody could
//! read are looked up once more, beside the build: the plan does not wait for
//! them and says what to do for either value. What stays unknown is an open
//! risk. Every serious confirmed finding has a task, or a reason that the plan
//! reviewer accepted. The plan and the summary name what is left.
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;

use otto_core::{Error, Id, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::agents::Call;
use super::blueprint::Blueprint;
use super::depth::count;
use super::discovery::CANDIDATE;
use super::facts::{Ask, SecondLook};
use super::{PlannedTask, Stage, null_as_default};
use crate::service::{FlowsService, checkpoint};
use crate::token_opt::{clip, context_file};
use crate::types::*;

/// What the run's plan leaves open, by checkpoint key.
const GAPS: &str = "plan-gaps";
/// The turns that close a plan's gaps, besides the collectors'.
pub(super) const TURNS: [&str; 3] = ["left-out-review", "task-list-gaps", "left-out-review-2"];
/// The most unknowns one plan has looked up.
const MAX_UNKNOWNS: usize = 24;
/// The risk of a finding that says so without an entry of its own.
const NO_VALUE: &str = "The production value it depends on is unknown";
/// The longest list a prompt holds; a longer one is a file.
const LIST_BYTES: usize = 12_000;
/// What a scanner or a skeptic writes when a claim hangs on a setting.
pub(super) const UNKNOWN_VALUE: &str = "production value unknown";
const UNKNOWNS: &str = "unknowns: every value that a finding or a task depends on and that nobody established (what the fact sheet lists under NOT FOUND, above all a production value): {what, needed_by: the task or finding, collector: git|settings|database|logs|tickets, question: one question for it}. Leave out what the fact sheet lists as still being looked up. Otto looks each up once more while the run goes on: the plan is not changed for the answers, builders and reviewers that start later get them on the fact sheet. What stays unknown is an open risk. Never present a code default as the production value: say in the task's notes what to do for either value.";

const LEFT_OUT: &str = "Every confirmed finding of severity blocker or major gets a task (the task's findings lists its id), or an entry in left_out: [{finding: its id, reason: why this run does not fix it, gain: the expected gain given up, with its unit}]. Another agent judges each reason: \"later\", \"small\" or \"risky\" alone is not one. When you expect another task's change to remove its cause, list its id in that task's findings instead: the review after the build looks whether it is gone. List a smaller finding there too when no task fixes it. Never leave one out in silence; an id in a task's text does not count.";

/// Something the plan depends on without knowing it.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Unknown {
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) what: String,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) needed_by: String,
    #[serde(deserialize_with = "null_as_default")]
    collector: String,
    #[serde(deserialize_with = "null_as_default")]
    question: String,
}

/// A confirmed finding the plan does not fix.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct LeftOut {
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) finding: String,
    #[serde(deserialize_with = "null_as_default")]
    reason: String,
    #[serde(deserialize_with = "null_as_default")]
    gain: Value,
}

/// The plan reviewer's no to such a reason.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Refused {
    #[serde(deserialize_with = "null_as_default")]
    finding: String,
    #[serde(deserialize_with = "null_as_default")]
    why: String,
}

/// What the plan reviewer said to the reasons it was asked about, by finding
/// and reason: `Some` holds why it refused.
type Verdicts = HashMap<(Id, String), Option<String>>;

/// One line of what the summary lists as left out.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Skipped {
    finding: Id,
    /// The plan reviewer accepted the reason: the review rounds leave it too.
    accepted: bool,
    title: String,
    reason: String,
    gain: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Gaps {
    risks: Vec<Unknown>,
    /// Questions answered after the plan was written, without a change to it.
    late: Vec<String>,
    left_out: Vec<Skipped>,
    /// Smaller confirmed findings without a task or a word on why.
    unnamed: Vec<Id>,
    /// What to look up while the run goes on.
    #[serde(skip)]
    pub(super) asks: Vec<Ask>,
    /// Somebody does.
    #[serde(skip)]
    looking: bool,
}

impl Gaps {
    /// Keep this with the plan it is of, in the change that stores the plan:
    /// the open questions in `look` are looked up beside the build, which does
    /// not wait for them. Returns what the plan says about it.
    pub(super) fn settle(
        &mut self,
        look: Option<&SecondLook>,
        snap: &mut FlowRunSnapshot,
        out: &mut Vec<(&'static str, Value)>,
    ) -> String {
        self.looking = look.is_some_and(|look| look.open(snap, out));
        checkpoint(out, GAPS, &*self);
        self.mark(&mut snap.findings);
        self.told()
    }

    /// Mark what the plan leaves out for an accepted reason: a graver report
    /// of it is a finding of its own.
    fn mark(&self, findings: &mut [ThreadFlowFinding]) {
        for f in findings {
            f.leave_out(
                self.left_out
                    .iter()
                    .any(|s| s.accepted && s.finding == f.id),
            );
        }
    }

    /// As the plan and the summary show it; empty when there is nothing.
    pub(super) fn told(&self) -> String {
        let mut out = String::new();
        if !self.risks.is_empty() {
            out.push_str("\n\n## Open risks: not established\nThe run depends on these and nobody could read them");
            out.push_str(match self.looking {
                true => " so far. Otto looks once more while the run goes on:",
                false => ":",
            });
        }
        for risk in &self.risks {
            let _ = write!(out, "\n- {}", clip(risk.what.trim(), 400));
            if !risk.needed_by.trim().is_empty() {
                let _ = write!(out, " (needed by: {})", clip(risk.needed_by.trim(), 200));
            }
        }
        if !self.late.is_empty() {
            out.push_str("\n\n## Answered after the plan was written\nThe plan was not changed for these answers. The builders and reviewers that started after an answer had it on the run's fact sheet:");
        }
        for question in &self.late {
            let _ = write!(out, "\n- {}", clip(question.trim(), 400));
        }
        if !self.left_out.is_empty() || !self.unnamed.is_empty() {
            out.push_str("\n\n## Confirmed but not fixed here");
        }
        for skipped in &self.left_out {
            let gain = match skipped.gain.trim() {
                "" => "not estimated",
                gain => gain,
            };
            let _ = write!(
                out,
                "\n- {}: {} Expected gain: {}.",
                clip(skipped.title.trim(), 200),
                clip(skipped.reason.trim(), 400),
                clip(gain, 200).trim_end_matches('.')
            );
        }
        if !self.unnamed.is_empty() {
            let _ = write!(
                out,
                "\n- {} that no task names",
                count(self.unnamed.len(), "smaller finding")
            );
        }
        out
    }
}

async fn saved(service: &FlowsService, id: &Id) -> Result<Gaps> {
    let saved = service.store.checkpoint(id, GAPS).await?;
    Ok(saved
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default())
}

/// What run `id` left open, for its summary: by the state it ends in.
pub(super) async fn told(service: &FlowsService, id: &Id) -> Result<String> {
    let mut gaps = saved(service, id).await?;
    let snap = service.store.snapshot(id).await?;
    let stands = |id: &Id| {
        (snap.findings.iter()).any(|f| {
            f.id == *id && matches!(f.status, FindingStatus::Verified | FindingStatus::Assigned)
        })
    };
    // By now some of it was looked up.
    let answered = super::facts::answered(service, id).await?;
    let (found, risks): (Vec<_>, Vec<_>) =
        (gaps.risks.into_iter()).partition(|u| answered.contains(u.question.trim()));
    gaps.risks = risks;
    gaps.risks.retain(|u| {
        let about = (snap.findings.iter())
            .find(|f| u.what == NO_VALUE && f.title.trim() == u.needed_by.trim());
        about.is_none_or(|f| !settles(f, &found))
    });
    (gaps.late).extend(found.into_iter().map(|u| u.question));
    gaps.left_out.retain(|s| stands(&s.finding));
    gaps.unnamed.retain(stands);
    let mut out = gaps.told();
    let unjudged: Vec<_> = (snap.findings.iter())
        .filter(|f| {
            f.lens == CANDIDATE
                && f.status == FindingStatus::Unverified
                && f.duplicate_of.is_none()
                && serious(f)
        })
        .collect();
    if !unjudged.is_empty() {
        out.push_str("\n\n## Not judged\nNo reviewer confirmed or refuted these serious findings:");
    }
    for f in unjudged {
        let _ = write!(out, "\n- {}", clip(f.title.trim(), 200));
    }
    Ok(out)
}

/// Whether `u` is about `f`.
fn about(u: &Unknown, f: &ThreadFlowFinding) -> bool {
    [&u.what, &u.needed_by]
        .iter()
        .any(|t| t.contains(f.id.as_str()) || t.contains(f.title.trim()))
}

/// Whether `found` holds the values `f` names as unknown: another one that
/// was found settles nothing.
fn settles(f: &ThreadFlowFinding, found: &[Unknown]) -> bool {
    let texts = [&f.claim, &f.evidence].map(|t| t.to_lowercase());
    let mut names = (texts.iter())
        .flat_map(|t| t.split(UNKNOWN_VALUE).skip(1))
        .filter_map(|rest| rest.strip_prefix(':')?.split_whitespace().next())
        .map(|name| name.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|name| !name.is_empty())
        .peekable();
    let asked = |name: &str| {
        (found.iter()).any(|u| {
            format!("{} {}", u.what, u.question)
                .to_lowercase()
                .contains(name)
        })
    };
    match names.peek() {
        Some(_) => names.all(asked),
        None => found.iter().any(|u| about(u, f)),
    }
}

/// The findings that say they hang on a value nobody read. `open`: the
/// unknowns that are told anyway; `found`: those that were looked up.
pub(super) fn unread_values(
    findings: &[ThreadFlowFinding],
    open: &[Unknown],
    found: &[Unknown],
) -> Vec<Unknown> {
    let says = |text: &str| text.to_lowercase().contains(UNKNOWN_VALUE);
    let named = |f: &ThreadFlowFinding| settles(f, found) || open.iter().any(|u| about(u, f));
    (findings.iter())
        .filter(|f| f.status == FindingStatus::Verified && f.duplicate_of.is_none())
        .filter(|f| {
            [&f.claim, &f.evidence].iter().any(|t| says(t))
                || f.verifier_note.as_deref().is_some_and(says)
        })
        .filter(|f| !named(f))
        .map(|f| Unknown {
            what: NO_VALUE.into(),
            needed_by: f.title.trim().into(),
            ..Unknown::default()
        })
        .collect()
}

fn confirmed(snap: &FlowRunSnapshot) -> impl Iterator<Item = &ThreadFlowFinding> {
    (snap.findings.iter()).filter(|f| {
        f.status == FindingStatus::Verified && f.duplicate_of.is_none() && !f.accepted()
    })
}

fn serious(f: &ThreadFlowFinding) -> bool {
    matches!(f.severity, Severity::Blocker | Severity::Major)
}

/// Whether a task of `plan` fixes `f`. A task can name it for another reason.
fn planned(plan: &Blueprint, f: &ThreadFlowFinding) -> bool {
    (plan.tasks.iter()).any(|t| t.findings.iter().any(|id| id.trim() == f.id))
}

/// The plan's word on why it leaves `f` alone.
fn left<'a>(plan: &'a Blueprint, f: &ThreadFlowFinding) -> Option<&'a LeftOut> {
    (plan.left_out.iter()).find(|e| e.finding.trim() == f.id && !e.reason.trim().is_empty())
}

/// What was said to `plan`'s present reason to leave `f`, if it was judged.
fn verdict<'a>(
    verdicts: &'a Verdicts,
    plan: &Blueprint,
    f: &ThreadFlowFinding,
) -> Option<&'a Option<String>> {
    let entry = left(plan, f)?;
    verdicts.get(&(f.id.clone(), entry.reason.trim().to_string()))
}

impl Stage<'_> {
    /// What the blueprint's prompt says about the above.
    pub(super) async fn gap_rules(&self, snap: &FlowRunSnapshot) -> Result<String> {
        let mut out = String::new();
        let production = self.production_rule().await?;
        if !production.is_empty() {
            let _ = writeln!(out, "{production}");
        }
        if self.collects_facts() {
            let _ = writeln!(out, "{UNKNOWNS}");
        }
        if !self.run.config.read_only && confirmed(snap).next().is_some() {
            let _ = writeln!(out, "{LEFT_OUT}");
        }
        Ok(out)
    }

    /// The findings the review rounds leave alone: accepted by a person as
    /// known issues, or left out for a reason the plan reviewer accepted.
    pub(super) async fn settled(&self) -> Result<Vec<Id>> {
        let mut ids = self.known_issues().await?;
        let gaps = saved(self.service, &self.run.id).await?;
        let accepted = gaps.left_out.into_iter().filter(|s| s.accepted);
        ids.extend(accepted.map(|s| s.finding));
        Ok(ids)
    }

    /// Have the plan reviewer judge the reasons in `plan` that it has not
    /// seen. An answer that does not say which it refuses judges none.
    async fn judge_left_out(
        &self,
        plan: &Blueprint,
        snap: &FlowRunSnapshot,
        key: &str,
        verdicts: &mut Verdicts,
    ) -> Result<bool> {
        let open: Vec<_> = confirmed(snap)
            .filter(|f| !planned(plan, f) && verdict(verdicts, plan, f).is_none())
            .filter_map(|f| Some((f, left(plan, f)?)))
            .collect();
        if open.is_empty() {
            return Ok(true);
        }
        let rows: Vec<_> = (open.iter())
            .map(|(f, e)| {
                json!({"finding": f.id, "title": f.title, "file": f.file_path, "line": f.line_start,
                    "claim": clip(&f.claim, 600), "severity": f.severity,
                    "verifier_note": f.verifier_note.as_deref().map(|n| clip(n, 400)),
                    "reason": e.reason, "gain": e.gain})
            })
            .collect();
        let prompt = format!(
            "PLANNING ONLY — DO NOT edit, create, or delete any files. LEFT OUT: the plan of this run leaves these confirmed findings unfixed. Judge each reason against the request and the code. Accept one that is concrete and true: it is outside the request, a stated constraint forbids it, or its cost clearly exceeds the gain. Refuse one that is vague, false or only puts the work off, and one that says another task's change removes the cause: that task has to list the finding, so that the review after the build looks whether it is gone. \
             Return ONLY {{summary, refused: [{{finding: its id, why: one sentence}}]}}; an empty list accepts them all.\nLeft out (data): {}",
            json!(rows)
        );
        let call =
            Call::new(AgentRole::PlanReviewer, key, &prompt).assignment(self.plan_reviewer());
        let Some(receipt) = self.call(call).await? else {
            return Ok(false);
        };
        let Some(refused) = receipt.report.refused else {
            return Ok(true);
        };
        // A no to something else may be meant for any of them.
        let clear = (refused.iter()).all(|r| open.iter().any(|(f, _)| r.finding.trim() == f.id));
        for (f, entry) in open {
            let no = refused.iter().find(|r| r.finding.trim() == f.id);
            if no.is_some() || clear {
                let why = no.map(|r| r.why.trim().to_string());
                verdicts.insert((f.id.clone(), entry.reason.trim().to_string()), why);
            }
        }
        Ok(true)
    }

    /// Let the planner settle the findings `plan` says nothing about, and
    /// return the plan with what stays open and what to look up beside the
    /// build. `valid` checks the tasks of a changed plan.
    pub(super) async fn close_gaps(
        &self,
        mut plan: Blueprint,
        session: Option<Id>,
        snap: &FlowRunSnapshot,
        valid: impl Fn(Vec<PlannedTask>) -> Result<Vec<PlannedTask>>,
    ) -> Result<Option<(Blueprint, Gaps)>> {
        let mut unknowns = std::mem::take(&mut plan.unknowns);
        unknowns.retain(|u| !u.what.trim().is_empty());
        let mut asks: Vec<Ask> = Vec::new();
        for u in (unknowns.iter().take(MAX_UNKNOWNS))
            .filter(|u| self.collects_facts() && !u.question.trim().is_empty())
        {
            let who = u.collector.trim();
            let question = u.question.trim().to_string();
            match asks.iter_mut().find(|a| a.collector == who) {
                Some(ask) => ask.questions.push(question),
                None => asks.push(Ask {
                    collector: who.into(),
                    input: json!(
                        "These were not found the first time and the plan depends on them. Look in another place or under another spelling than before."
                    ),
                    questions: vec![question],
                    ..Ask::default()
                }),
            }
        }
        // A read-only run reports its findings and fixes none.
        let fixes = !self.run.config.read_only;
        let mut verdicts = Verdicts::new();
        if fixes
            && !(self
                .judge_left_out(&plan, snap, TURNS[0], &mut verdicts)
                .await?)
        {
            return Ok(None);
        }
        let open: Vec<(&ThreadFlowFinding, String)> = (confirmed(snap).filter(|f| serious(f)))
            .filter(|f| fixes && !planned(&plan, f))
            .filter_map(|f| {
                let why = match (left(&plan, f), verdict(&verdicts, &plan, f)) {
                    (None, _) => "it has no task and no reason".into(),
                    (_, Some(Some(why))) => {
                        format!("the reason to leave it out was refused: {why}")
                    }
                    _ => return None,
                };
                Some((f, why))
            })
            .collect();
        if !open.is_empty() {
            let list = (open.iter())
                .map(|(f, why)| format!("{} \"{}\" ({why})", f.id, clip(f.title.trim(), 200)))
                .collect::<Vec<_>>()
                .join("; ");
            let list = if list.len() > LIST_BYTES {
                let rows: Vec<Value> = (open.iter())
                    .map(|(f, why)| json!({"finding": f.id, "title": f.title, "why": why}))
                    .collect();
                let cwd = Path::new(&self.run.cwd);
                context_file(cwd, &self.run.id, "not-settled.json", &rows, "finding").await?
            } else {
                list
            };
            let why = format!(
                "these confirmed findings are not settled: {list}. Give each a task that fixes it, or whose change removes its cause, and lists its id in findings, or an entry in left_out: [{{finding, reason, gain}}] with a reason that holds. When nothing has to change, return {{\"tasks\": []}}"
            );
            match self.replanned(&plan, session, &why, valid).await? {
                None => return Ok(None),
                Some(Some(changed)) => plan = changed,
                Some(None) => {}
            }
            if fixes
                && !(self
                    .judge_left_out(&plan, snap, TURNS[2], &mut verdicts)
                    .await?)
            {
                return Ok(None);
            }
        }
        unknowns.extend(unread_values(&snap.findings, &unknowns, &[]));
        let mut gaps = Gaps {
            risks: unknowns,
            asks,
            ..Gaps::default()
        };
        for f in confirmed(snap).filter(|f| fixes && !planned(&plan, f)) {
            let said = verdict(&verdicts, &plan, f);
            let (reason, gain) = match left(&plan, f) {
                Some(e) => {
                    let reason = e.reason.trim();
                    let reason = match said {
                        Some(None) => reason.to_string(),
                        Some(Some(why)) => {
                            format!("{reason} The plan reviewer did not accept this: {why}")
                        }
                        None => format!("{reason} The plan reviewer did not judge this."),
                    };
                    (reason, &e.gain)
                }
                None if serious(f) => (
                    "The plan has no task for it and gives no reason.".into(),
                    &Value::Null,
                ),
                None => {
                    gaps.unnamed.push(f.id.clone());
                    continue;
                }
            };
            gaps.left_out.push(Skipped {
                finding: f.id.clone(),
                accepted: said == Some(&None),
                title: f.title.clone(),
                reason,
                gain: (gain.as_str()).map_or_else(
                    || match gain {
                        Value::Null => String::new(),
                        other => other.to_string(),
                    },
                    str::to_string,
                ),
            });
        }
        Ok(Some((plan, gaps)))
    }

    /// One planner turn that changes parts of `plan`; `Some(None)` when what
    /// it returned cannot be used.
    async fn replanned(
        &self,
        plan: &Blueprint,
        session: Option<Id>,
        why: &str,
        valid: impl Fn(Vec<PlannedTask>) -> Result<Vec<PlannedTask>>,
    ) -> Result<Option<Option<Blueprint>>> {
        let prompt = self.repair_prompt(plan, why).await?;
        let call = Call::new(AgentRole::Planner, TURNS[1], &prompt).continue_thread(session);
        let Some(receipt) = self.call(call).await? else {
            return Ok(None);
        };
        let changed = (plan.clone().repaired(Blueprint {
            // Its rest was never in question.
            replace_all: false,
            ..Blueprint::of(receipt.report)
        }))
        .and_then(|mut draft| {
            for task in &mut draft.tasks {
                self.homed(task);
            }
            draft.tasks = valid(draft.tasks)?;
            // What the first plan already lacked is no reason to refuse.
            match self.checklist_problem(&draft.checklist) {
                Some(why) if self.checklist_problem(&plan.checklist).is_none() => {
                    Err(Error::Invalid(why))
                }
                _ => Ok(draft),
            }
        });
        match changed {
            Ok(draft) => Ok(Some(Some(draft))),
            Err(error) => {
                tracing::warn!(run_id = %self.run.id, %error, "the changed plan is not valid");
                Ok(Some(None))
            }
        }
    }
}
