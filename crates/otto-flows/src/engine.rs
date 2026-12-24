use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use otto_core::{Error, Id, Result, cancel_signal::CancelSignal, new_id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::service::{FlowsService, checkpoint};
use crate::token_opt::{blobs, build_context_digest, clip, git_root, is_owned, tree};
use crate::types::*;

mod agents;
mod blueprint;
mod check_runner;
mod depth;
mod directions;
mod discovery;
mod early;
mod facts;
mod gaps;
mod governor;
mod moonshot;
mod old_errors;
mod onward;
pub(crate) mod outcome;
mod pentest;
mod permission;
mod plan_change;
mod plan_words;
mod record;
pub(crate) mod repos;
mod reuse;
pub(crate) mod review;
mod scheduling;
mod signs;
pub(crate) mod tasks;
mod verify;
mod waits;

pub use waits::Ended;
pub(crate) use waits::{Pace, end as end_wait};

pub use check_runner::CheckHost;
pub(crate) use check_runner::asked_again_key;

pub(crate) use facts::FACTS_STEP;
pub(crate) use plan_change::{left_behind, stands_again};
pub(crate) use record::RECORD_STEP;
pub(crate) use repos::READING;
pub(crate) use verify::{evidence_type, recount};

fn null_as_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Report {
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) summary: String,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) tasks: Vec<PlannedTask>,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) questions: Vec<QuestionDraft>,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) findings: Vec<ReportFlowFindingReq>,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) skill_checks: Vec<SkillCheckResult>,
    pub(crate) approved: Option<bool>,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) checks: Vec<GateCheck>,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) verifications: Vec<Verification>,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) comparison: Vec<ComparisonMetric>,
    pub(crate) answer: Option<String>,
    /// A worker's subject line for the commit of its change (`COMMIT_RULE`).
    pub(crate) commit: Option<Value>,
    /// Blueprint fields (`task_list` steps).
    pub(crate) goal: Option<String>,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) checklist: Vec<CheckDraft>,
    pub(crate) stages: Option<StageChoices>,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) triage: Vec<TriageDraft>,
    /// The blueprint's links and relevance for the preset's checks.
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) preset_checks: Vec<PresetLink>,
    /// The coverage turn: indexes of checks that would pass with the change reverted.
    #[serde(deserialize_with = "crate::types::lenient_strings")]
    pub(crate) revert: Vec<String>,
    /// A lens reviewer's 0–10 score of the change and its one-line reason.
    pub(crate) score: Option<Value>,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) score_note: String,
    /// The Record step: the command that will run a port, when it is not the original's.
    pub(crate) replay_subject: Option<String>,
    /// The Record step: the speedup the request asks for.
    pub(crate) speedup_target: Option<Value>,
    /// A Security Review agent that will not do its part: `{reason}`.
    pub(crate) declined: Option<Value>,
    /// The repositories that have to change besides the picked one.
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) repos: Vec<repos::RepoDraft>,
    /// A worker's request to change the plan (`plan_change::wanted`), and the
    /// short form that asks for repositories only.
    pub(crate) plan_change: Option<Value>,
    pub(crate) needs_repos: Option<Value>,
    /// A task review: the changes its fix needs in files that are not the
    /// task's, as `{file, change}`.
    pub(crate) outside: Option<Value>,
    /// The lead's answer to such requests.
    pub(crate) change: Option<plan_change::Decision>,
    /// The Collect facts step: the lead's questions, then a collector's answers.
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) collect: Vec<facts::Ask>,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) answers: Vec<facts::Answered>,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) conflicts: Vec<Value>,
    /// A blueprint: what it depends on without knowing it.
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) unknowns: Vec<gaps::Unknown>,
    /// Its correction: `tasks` and `checklist` are the whole new lists.
    pub(crate) replace_all: Option<bool>,
    /// The confirmed findings it leaves alone, and those of them whose
    /// reason the plan reviewer refuses; none = it did not judge them.
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) left_out: Vec<gaps::LeftOut>,
    pub(crate) refused: Option<Vec<gaps::Refused>>,
    /// The errors a comparison says are new; none = it was not judged.
    pub(crate) new: Option<Vec<old_errors::NewError>>,
}

/// A blueprint task: the task plus what its worker should know.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct PlannedTask {
    #[serde(flatten)]
    pub(crate) task: TaskDraft,
    #[serde(deserialize_with = "crate::types::lenient_strings")]
    pub(crate) read_first: Vec<String>,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) notes: String,
    /// Indexes into the blueprint's `checklist`.
    #[serde(deserialize_with = "crate::types::lenient_strings")]
    pub(crate) checks: Vec<String>,
    /// A Moonshot bet: `{hypothesis, expected, cost, kill_if}`.
    pub(crate) bet: Option<Value>,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) group: String,
    /// The repository's folder, when the flow folder holds several.
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) repo: String,
    /// The confirmed findings it fixes, by id.
    #[serde(deserialize_with = "crate::types::lenient_strings")]
    pub(crate) findings: Vec<String>,
    /// A repair turn: the index of the task this one changes, or removes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) replaces: Option<Value>,
    #[serde(
        deserialize_with = "null_as_default",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub(crate) drop: bool,
}

/// A blueprint's word on one preset check: the tasks it concerns, or why it
/// is not relevant to this run.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct PresetLink {
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) id: String,
    #[serde(deserialize_with = "crate::types::lenient_strings")]
    pub(crate) tasks: Vec<String>,
    pub(crate) relevant: Option<bool>,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) reason: String,
}

/// A blueprint check; words the engine does not know fall back to defaults.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct CheckDraft {
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) title: String,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) detail: String,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) kind: String,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) priority: String,
    pub(crate) command: Option<String>,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) how: String,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) expect: String,
    pub(crate) skill: Option<String>,
    pub(crate) metric: Option<Value>,
    /// An `api` check's requests; dropped when they do not parse.
    pub(crate) requests: Option<Value>,
    /// The verification ladder's rung; defaults from `kind`.
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) method: String,
    /// Why no tool can decide a `judgment` check.
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) why_judgment: String,
    /// How long the command should take, when the plan knows it, and from what.
    pub(crate) expected_minutes: Option<Value>,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) expected_why: String,
    /// The coverage turn: 0-based task indexes, and the existing check this
    /// one replaces (a repair turn: changes).
    #[serde(deserialize_with = "crate::types::lenient_strings")]
    pub(crate) tasks: Vec<String>,
    pub(crate) replaces: Option<Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct StageChoices {
    pub(crate) build: StageChoice,
    pub(crate) task_review: StageChoice,
    pub(crate) review: StageChoice,
    #[serde(deserialize_with = "crate::types::lenient_strings")]
    pub(crate) lenses: Vec<String>,
}

/// `true`, `false` or `{run, reason}`; `run` is unset when not stated.
#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct StageChoice {
    pub(crate) run: Option<bool>,
    pub(crate) reason: String,
}

impl<'de> Deserialize<'de> for StageChoice {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        Ok(match Option::<Value>::deserialize(d)? {
            Some(Value::Bool(run)) => Self {
                run: Some(run),
                reason: String::new(),
            },
            Some(Value::Object(map)) => Self {
                run: map.get("run").and_then(Value::as_bool),
                reason: map
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            },
            _ => Self::default(),
        })
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct TaskDraft {
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) title: String,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) description: String,
    #[serde(
        alias = "owned_paths",
        alias = "files",
        deserialize_with = "crate::types::lenient_strings"
    )]
    pub(crate) owned_files: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct QuestionDraft {
    pub(crate) question: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub(crate) context: String,
    #[serde(default, deserialize_with = "crate::types::lenient_strings")]
    pub(crate) options: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct GateCheck {
    /// A checklist check's id (verifier replies); empty for gate checks.
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) id: String,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) command: String,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) passed: bool,
    #[serde(alias = "note", deserialize_with = "null_as_default")]
    pub(crate) evidence: String,
    /// Evidence files under `.otto-flow-evidence/<check id>/`.
    #[serde(deserialize_with = "crate::types::lenient_strings")]
    pub(crate) files: Vec<String>,
}

/// A triage row for a stuck check.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct TriageDraft {
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) id: String,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) why: String,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) to_fix: String,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) effort: String,
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) risk: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Verification {
    pub(crate) id: Id,
    pub(crate) status: FindingStatus,
    #[serde(
        default,
        alias = "reason",
        alias = "evidence",
        deserialize_with = "null_as_default"
    )]
    pub(crate) note: String,
    /// The earlier finding with the same root cause.
    #[serde(default)]
    pub(crate) duplicate_of: Option<Id>,
    /// A Security Review's triage verdict.
    #[serde(default, deserialize_with = "crate::security::lenient_verdict")]
    pub(crate) verdict: Option<crate::security::Verdict>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Receipt {
    report: Report,
    session: Option<Id>,
    #[serde(default)]
    completed_commands: Vec<String>,
    /// Every command observed, with exit code and output (verifier turns).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    commands: Vec<crate::executor::ObservedCommand>,
}

/// One repository of a run: its root and the trees the run started from.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub(crate) struct Repo {
    pub(crate) root: String,
    pub(crate) baseline: String,
    #[serde(default)]
    pub(crate) clean_head: Option<String>,
    #[serde(default)]
    pub(crate) head_ref: Option<String>,
    /// An own-branch run's repository: the person's checkout (the Git
    /// root). `root` is then the run's own worktree of `branch`, which the
    /// run integrates into and commits on; the checkout is never read again
    /// unless the person asks (apply, pull request). `None` for a run that
    /// worked in the checkout itself (before own branches, or read-only).
    #[serde(default)]
    pub(crate) checkout: Option<String>,
    #[serde(default)]
    pub(crate) branch: Option<String>,
    #[serde(default)]
    pub(crate) base_branch: Option<String>,
    #[serde(default)]
    pub(crate) base_sha: Option<String>,
    /// Why the plan works here too (never for the repository the person picked).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
}

impl Repo {
    /// Fail before paying for new work, and check again under the integration
    /// lock. Never switch branches or discard the worker's private result.
    /// An own-branch run only checks that its own worktree is still on its
    /// branch: the person's checkout may change freely.
    async fn check_branch(&self) -> Result<()> {
        if let Some(branch) = &self.branch {
            return crate::branch::on_branch(Path::new(&self.root), branch).await;
        }
        let Some(expected) = self.head_ref.as_deref() else {
            return Ok(());
        };
        let current = crate::token_opt::head_ref(Path::new(&self.root)).await?;
        if current == expected {
            return Ok(());
        }
        let describe = |r: &str| match r.split_once('\n') {
            Some((sha, branch)) => format!("{branch} at {}", clip(sha, 12)),
            None => r.to_owned(),
        };
        Err(Error::Conflict(format!(
            "This run started before flows worked on their own branch: it integrates into your checkout {}, whose branch or HEAD changed. Expected {}, found {}. Its finished work is uncommitted there, so it cannot move to a branch of its own safely: return to that branch to continue it, or start a new run (new runs never touch your checkout). Worker results are kept.",
            self.root,
            describe(expected),
            describe(&current)
        )))
    }
}

/// The run's repositories by folder relative to the flow folder: `""` alone
/// when the flow folder is inside one (stored in the shape single-repository
/// builds wrote), several side by side, none outside Git.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(from = "RepoWire", into = "RepoWire")]
pub(crate) struct RepoCheckpoint {
    pub(crate) repos: BTreeMap<String, Repo>,
    /// A run whose plan may add repositories (`planner_picks_repos`): the
    /// folder of the one the person picked. Even alone it has a folder of its
    /// own, so that nothing the run recorded moves when another joins it.
    pub(crate) picked: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(untagged)]
enum RepoWire {
    Many {
        repos: BTreeMap<String, Repo>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        picked: Option<String>,
    },
    One {
        root: Option<String>,
        baseline: Option<String>,
        #[serde(default)]
        clean_head: Option<String>,
        #[serde(default)]
        head_ref: Option<String>,
    },
}

impl From<RepoWire> for RepoCheckpoint {
    fn from(wire: RepoWire) -> Self {
        let mut home = None;
        let repos = match wire {
            RepoWire::Many { repos, picked } => {
                home = picked;
                repos
            }
            RepoWire::One {
                root,
                baseline,
                clean_head,
                head_ref,
            } => (root.zip(baseline).into_iter())
                .map(|(root, baseline)| {
                    let repo = Repo {
                        root,
                        baseline,
                        clean_head: clean_head.clone(),
                        head_ref: head_ref.clone(),
                        checkout: None,
                        branch: None,
                        base_branch: None,
                        base_sha: None,
                        reason: None,
                    };
                    (String::new(), repo)
                })
                .collect(),
        };
        Self {
            repos,
            picked: home,
        }
    }
}

impl From<RepoCheckpoint> for RepoWire {
    fn from(checkpoint: RepoCheckpoint) -> Self {
        // The single-repository shape predates own branches: they keep theirs.
        if checkpoint.multi() || checkpoint.own_branch() {
            return Self::Many {
                repos: checkpoint.repos,
                picked: checkpoint.picked,
            };
        }
        let one = checkpoint.repos.into_values().next();
        Self::One {
            root: one.as_ref().map(|r| r.root.clone()),
            baseline: one.as_ref().map(|r| r.baseline.clone()),
            clean_head: one.as_ref().and_then(|r| r.clean_head.clone()),
            head_ref: one.and_then(|r| r.head_ref),
        }
    }
}

impl RepoCheckpoint {
    /// The repository holding the flow folder.
    pub(crate) fn one(&self) -> Option<&Repo> {
        self.repos.get("")
    }

    /// Several repositories side by side under the flow folder.
    pub(crate) fn multi(&self) -> bool {
        !self.repos.is_empty() && self.one().is_none()
    }

    /// The trees the run started from, as one stamp.
    pub(crate) fn baseline(&self) -> Option<String> {
        (!self.repos.is_empty()).then(|| {
            join_stamp(
                self.repos
                    .iter()
                    .map(|(rel, r)| (rel.as_str(), r.baseline.as_str())),
            )
        })
    }

    /// The repository that holds every one of `files` (flow-relative).
    pub(crate) fn holding(&self, files: &[String]) -> Option<(&str, &Repo)> {
        if let Some(one) = self.one() {
            return Some(("", one));
        }
        (self.repos.iter())
            .find(|(rel, _)| {
                !files.is_empty() && files.iter().all(|f| is_owned(f, std::slice::from_ref(rel)))
            })
            .map(|(rel, repo)| (rel.as_str(), repo))
    }

    /// The run works on its own branch in its own worktree(s).
    pub(crate) fn own_branch(&self) -> bool {
        self.repos.values().any(|r| r.branch.is_some())
    }

    /// Where checks of repository `rel` run and what they see: the root of
    /// the run's own worktree (the person's checkout for runs from before
    /// own branches).
    pub(crate) fn run_root(&self, rel: &str) -> Option<&Path> {
        self.repos.get(rel).map(|r| Path::new(&r.root))
    }

    /// An own-branch run's flow folder `cwd` (the person's) inside its own
    /// worktree: the folder its agents work in and its checks run from.
    pub(crate) fn work_dir(&self, cwd: &str) -> Option<PathBuf> {
        if !self.own_branch() {
            return None;
        }
        if let Some(one) = self.one() {
            let rel = Path::new(cwd)
                .strip_prefix(one.checkout.as_deref().unwrap_or(&one.root))
                .unwrap_or(Path::new(""));
            return Some(Path::new(&one.root).join(rel));
        }
        // Several repositories: each one's worktree sits at its folder in
        // the run's own copy of the flow folder.
        let (rel, repo) = self.repos.iter().next()?;
        let mut folder = Path::new(&repo.root);
        for _ in Path::new(rel).components() {
            folder = folder.parent()?;
        }
        Some(folder.to_path_buf())
    }

    /// Re-attach an own-branch run to its worktrees, checking each branch
    /// out again where its folder went away (`own`: Otto's worktree folder).
    pub(crate) async fn attach(&self, own: &Path) -> Result<()> {
        for repo in self.repos.values() {
            if let (Some(branch), Some(checkout)) = (&repo.branch, &repo.checkout) {
                crate::branch::attach(Path::new(checkout), Path::new(&repo.root), branch, own)
                    .await?;
            }
        }
        Ok(())
    }

    /// Where Git commands about repository `rel`'s objects and refs can run:
    /// the run's worktree while it exists, else the person's checkout.
    pub(crate) fn git_cwd(&self, rel: &str) -> Option<PathBuf> {
        let repo = self.repos.get(rel)?;
        let root = Path::new(&repo.root);
        Some(match &repo.checkout {
            Some(checkout) if !root.join(".git").exists() => PathBuf::from(checkout),
            _ => root.to_path_buf(),
        })
    }

    /// The run's branch per repository, for the run row: the picked one first.
    pub(crate) fn branches(&self) -> Vec<FlowBranch> {
        let mut branches: Vec<FlowBranch> = (self.repos.iter())
            .filter_map(|(rel, r)| {
                Some(FlowBranch {
                    repo: rel.clone(),
                    branch: r.branch.clone()?,
                    base_branch: r.base_branch.clone(),
                    base_sha: r.base_sha.clone().unwrap_or_default(),
                    checkout: r.checkout.clone().unwrap_or_default(),
                    worktree_path: Path::new(&r.root)
                        .join(".git")
                        .exists()
                        .then(|| r.root.clone()),
                    reason: r.reason.clone(),
                })
            })
            .collect();
        if let Some(picked) = &self.picked {
            branches.sort_by_key(|b| &b.repo != picked);
        }
        branches
    }
}

/// The folder of a run's own worktree(s), beside its per-task worktrees.
pub(crate) const INTEGRATION_DIR: &str = "integration";

/// Trees by repository folder as one stamp: a lone repository's bare tree
/// id, else one `folder=tree` line per repository.
pub(crate) fn join_stamp<'a>(trees: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    let trees: Vec<_> = trees.into_iter().collect();
    match trees.as_slice() {
        [("", tree)] => (*tree).to_string(),
        _ => (trees.iter().map(|(rel, tree)| format!("{rel}={tree}")))
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// A stamp's tree per repository folder.
pub(crate) fn split_stamp(stamp: &str) -> BTreeMap<String, String> {
    (stamp.lines())
        .map(|line| match line.rsplit_once('=') {
            Some((rel, tree)) => (rel.to_string(), tree.to_string()),
            None => (String::new(), line.to_string()),
        })
        .collect()
}

/// A stamp short enough to name a folder or a job: a bare tree id as it is.
pub(crate) fn stamp_tag(stamp: &str) -> String {
    use sha2::{Digest, Sha256};
    if !stamp.contains('=') {
        return stamp.to_string();
    }
    (Sha256::digest(stamp.as_bytes()).iter().take(20))
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `rel` inside `path` (`path` itself for `""`).
pub(crate) fn at(path: &Path, rel: &str) -> PathBuf {
    if rel.is_empty() {
        path.to_path_buf()
    } else {
        path.join(rel)
    }
}

pub(crate) async fn drive(
    service: &Arc<FlowsService>,
    id: &str,
    cancel: &CancelSignal,
) -> Result<()> {
    service
        .store
        .change(id, |snap, _| {
            if snap.run.status == RunStatus::Queued && !cancel.is_cancelled() {
                snap.run.status = RunStatus::Running;
            }
            Ok(())
        })
        .await?;
    let initial = service.store.snapshot(id).await?;
    if initial.run.status != RunStatus::Running || cancel.is_cancelled() {
        return Ok(());
    }
    // Step rows and specs are immutable after insertion. Validate their
    // alignment once before using the persisted order as an index.
    if initial.steps.len() != initial.run.config.steps.len()
        || initial
            .steps
            .iter()
            .zip(&initial.run.config.steps)
            .enumerate()
            .any(|(index, (row, spec))| row.step_order != index || row.step_key != spec.key)
    {
        return Err(Error::Conflict(
            "stored steps do not match the flow configuration".into(),
        ));
    }
    if !service.admit(id, cancel).await? {
        return Ok(());
    }
    let governor = governor::Governor::new(service, id, cancel);
    // The plan may first choose repositories, a turn the budgets hold for too.
    let steps = async {
        match otto_core::heap(|| prepare(service, &initial, cancel)).await? {
            Some(repo) => {
                otto_core::heap(|| drive_steps(service, id, cancel, &initial, &repo)).await
            }
            None => Ok(()),
        }
    };
    tokio::select! {
        result = steps => result,
        () = governor.watch() => Ok(()),
    }
}

/// Make step `index` the run's current one. `false` when the run stopped or
/// the step was skipped meanwhile.
async fn enter(
    service: &FlowsService,
    id: &str,
    index: usize,
    cancel: &CancelSignal,
) -> Result<bool> {
    service
        .store
        .change(id, |s, _| {
            if s.run.status != RunStatus::Running || cancel.is_cancelled() {
                return Ok(false);
            }
            let step = &mut s.steps[index];
            if step.status == StepStatus::Skipped {
                return Ok(false);
            }
            step.status = StepStatus::Running;
            step.started_at.get_or_insert_with(Utc::now);
            s.run.current_step_id = Some(step.id.clone());
            Ok(true)
        })
        .await
}

async fn drive_steps(
    service: &Arc<FlowsService>,
    id: &str,
    cancel: &CancelSignal,
    initial: &FlowRunSnapshot,
    repo: &RepoCheckpoint,
) -> Result<()> {
    let mut recorder = record::Recorder::default();
    let mut facts = facts::Collecting::default();
    let steps = otto_core::heap(|| {
        steps_in_order(
            service,
            id,
            cancel,
            initial,
            repo,
            &mut recorder,
            &mut facts,
        )
    });
    let result = steps.await;
    // Nothing goes on recording or looking up for a run that stopped here.
    tokio::join!(recorder.stop(), facts.stop());
    result
}

/// The run as it is now, in the folder `work` its stages see.
async fn working(
    service: &FlowsService,
    id: &str,
    work: Option<&PathBuf>,
) -> Result<FlowRunSnapshot> {
    let mut snap = service.store.snapshot(id).await?;
    if let Some(work) = work {
        snap.run.cwd = work.to_string_lossy().into_owned();
    }
    Ok(snap)
}

async fn steps_in_order(
    service: &Arc<FlowsService>,
    id: &str,
    cancel: &CancelSignal,
    initial: &FlowRunSnapshot,
    repo: &RepoCheckpoint,
    recorder: &mut record::Recorder,
    facts: &mut facts::Collecting,
) -> Result<()> {
    let repo = repo.clone();
    // An own-branch run's agents work, and its checks run, in the flow
    // folder inside the run's own worktree: every stage sees that folder as
    // the run's. The stored run keeps the person's folder.
    let work = repo.work_dir(&initial.run.cwd);
    for index in 0..initial.steps.len() {
        let mut snap = working(service, id, work.as_ref()).await?;
        if snap.run.status != RunStatus::Running || cancel.is_cancelled() {
            return Ok(());
        }
        Box::pin(facts.start_beside(service, &snap, &repo, cancel)).await?;
        if facts.busy() && facts::needed_by(snap.run.config.steps[index].kind) {
            // What checks the finished work has every fact.
            facts.finished(service, id, cancel).await?;
            snap = working(service, id, work.as_ref()).await?;
            if snap.run.status != RunStatus::Running || cancel.is_cancelled() {
                return Ok(());
            }
        }
        if facts::goes_beside(&snap, index) {
            continue;
        }
        if matches!(
            snap.steps[index].status,
            StepStatus::Completed | StepStatus::Skipped
        ) {
            continue;
        }
        if !service.admit(id, cancel).await? {
            return Ok(());
        }
        if !enter(service, id, index, cancel).await? {
            let latest = service.store.run(id).await?;
            if latest.status == RunStatus::Running && !cancel.is_cancelled() {
                continue;
            }
            return Ok(());
        }
        let stage = Stage {
            service,
            run: &snap.run,
            step: &snap.steps[index],
            spec: &snap.run.config.steps[index],
            repo: &repo,
            cancel,
            deciding: otto_core::keyed_lock::KeyedLocks::new(),
        };
        otto_core::heap(|| recorder.start_beside(&stage)).await?;
        if stage.spec.key == RECORD_STEP {
            // What it recorded beside the scan is this step's result.
            recorder.finished().await;
        }
        // Also resolves questions imported from a failed turn, including
        // stages that have no new agent call on resume.
        let pending = snap
            .questions
            .iter()
            .filter(|q| {
                q.status == QuestionStatus::Open
                    && !q.blocking
                    && q.step_key.as_deref() == Some(stage.spec.key.as_str())
            })
            .cloned()
            .collect::<Vec<_>>();
        if !pending.is_empty() && !otto_core::heap(|| stage.answer_delegated(pending)).await? {
            return Ok(());
        }
        if !otto_core::heap(|| stage.plan_changes()).await? {
            return Ok(());
        }
        // Quick's unchanged Plan step is left to the blueprint after it.
        let one_step = crate::presets::one_step_plan(&snap.run.config);
        let ran = match one_step {
            Some((plan, _)) if plan == index => Some(depth::ONE_STEP.to_string()),
            _ => {
                // Named as a box: a step nests too deep for the compiler otherwise.
                let step: futures_util::future::BoxFuture<'_, Result<Option<String>>> =
                    otto_core::heap(|| stage.run());
                step.await?
            }
        };
        let Some(summary) = ran else {
            return Ok(());
        };
        // A question the recorder asked meanwhile holds the run, not its end.
        if recorder.busy() && stage.when_runnable().await?.is_none() {
            return Ok(());
        }
        let note = format!(
            "✓ {} done.\n{}",
            snap.steps[index].title,
            clip(&summary, 1_500)
        );
        let completed = service
            .store
            .change(id, |s, _| {
                if stage.live(s) && s.run.status == RunStatus::Running {
                    // The last step ends the run: what was asked for meanwhile
                    // is decided first.
                    let settled = |st: &ThreadFlowStep| {
                        matches!(st.status, StepStatus::Completed | StepStatus::Skipped)
                    };
                    let last =
                        (s.steps.iter().enumerate()).all(|(i, st)| i == index || settled(st));
                    if last && plan_change::open(&s.run) {
                        return Ok(false);
                    }
                    let step = &mut s.steps[index];
                    step.status = StepStatus::Completed;
                    step.output_summary = Some(summary);
                    step.finished_at = Some(Utc::now());
                    return Ok(true);
                }
                Ok(false)
            })
            .await?;
        if completed {
            service.notify_root(&snap.run, &note).await;
        }
    }
    // The last step can leave questions too.
    let snap = working(service, id, work.as_ref()).await?;
    Box::pin(facts.start_beside(service, &snap, &repo, cancel)).await?;
    facts.finished(service, id, cancel).await?;
    service
        .store
        .change(id, |snap, _| {
            if snap.run.status == RunStatus::Running
                && !cancel.is_cancelled()
                && snap
                    .steps
                    .iter()
                    .all(|s| matches!(s.status, StepStatus::Completed | StepStatus::Skipped))
            {
                snap.run.status = RunStatus::Completed;
                snap.run.current_step_id = None;
                snap.run.finished_at = Some(Utc::now());
            }
            if snap.run.status == RunStatus::Completed {
                plan_change::too_late(&mut snap.run);
            }
            Ok(())
        })
        .await
}

/// The run's repositories, each with its worktree there. `None` when the run
/// stopped while its plan chose them.
async fn prepare(
    service: &Arc<FlowsService>,
    initial: &FlowRunSnapshot,
    cancel: &CancelSignal,
) -> Result<Option<RepoCheckpoint>> {
    let run = &initial.run;
    let cwd = tokio::fs::canonicalize(&run.cwd)
        .await
        .map_err(|e| Error::Conflict(format!("flow checkout is unavailable: {e}")))?;
    if cwd != Path::new(&run.cwd) {
        return Err(Error::Conflict(
            "the flow directory changed after admission".into(),
        ));
    }
    if let Some(check) = service.store.checkpoint(&run.id, "repo").await? {
        let saved: RepoCheckpoint = serde_json::from_value(check)?;
        if saved.own_branch() {
            // The run's own worktrees, never the person's checkout.
            saved.attach(&service.worktrees).await?;
            if let Some(work) = saved.work_dir(&run.cwd) {
                tokio::fs::create_dir_all(&work)
                    .await
                    .map_err(|e| Error::Internal(format!("the flow's folder: {e}")))?;
            }
            return Ok(Some(saved));
        }
        let root = git_root(&cwd).await?;
        if saved.one().map(|r| &r.root) != root.as_ref() {
            return Err(Error::Conflict(
                "the Git checkout root changed after admission".into(),
            ));
        }
        if !run.config.read_only {
            for repo in saved.repos.values() {
                repo.check_branch().await?;
            }
        }
        return Ok(Some(saved));
    }
    let root = git_root(&cwd).await?;
    if let Some(root) = root.as_ref().filter(|root| cwd == Path::new(root))
        && repos::picks(&run.config)
    {
        let Some(change) = repos::choose(service, initial, root, cancel).await? else {
            return Ok(None);
        };
        let mut roots = vec![(repos::folder_name(root, std::iter::empty()), root.clone())];
        roots.extend((change.repos.iter()).map(|r| (r.name.clone(), r.path.clone())));
        let cut = own_branches(service, run, &cwd, roots, Some(change), cancel);
        return Box::pin(cut).await.map(Some);
    }
    // Outside a repository, the repositories side by side under the folder.
    let roots: Vec<(String, String)> = match root {
        Some(root) => vec![(String::new(), root)],
        None => (crate::token_opt::nested_roots(&cwd, &service.worktrees)
            .await?
            .into_iter())
        .map(|rel| {
            let root = cwd.join(&rel).to_string_lossy().into_owned();
            (rel, root)
        })
        .collect(),
    };
    // A run that writes works on its own branch; a read-only one reads the
    // checkout as it is, uncommitted edits included.
    if !run.config.read_only && !roots.is_empty() {
        return otto_core::heap(|| own_branches(service, run, &cwd, roots, None, cancel))
            .await
            .map(Some);
    }
    let mut repo = RepoCheckpoint::default();
    for (rel, root) in roots {
        let path = Path::new(&root);
        let (head, baseline, head_ref) = tokio::try_join!(
            crate::token_opt::head_tree(path),
            tree(path),
            crate::token_opt::head_ref(path)
        )?;
        let state = Repo {
            root,
            baseline,
            clean_head: Some(head),
            head_ref: Some(head_ref),
            checkout: None,
            branch: None,
            base_branch: None,
            base_sha: None,
            reason: None,
        };
        repo.repos.insert(rel, state);
    }
    let digest = digest(run, &run.cwd, &repo).await?;
    service
        .store
        .change(&run.id, |snap, out| {
            if snap.run.status == RunStatus::Running && !cancel.is_cancelled() {
                snap.run.context_digest = digest;
                checkpoint(out, "repo", &repo);
            }
            Ok(())
        })
        .await?;
    Ok(Some(repo))
}

/// The shared context digest of the flow folder `cwd` (when the run asks).
async fn digest(run: &ThreadFlowRun, cwd: &str, repo: &RepoCheckpoint) -> Result<Option<Value>> {
    if !run.config.shared_context_digest {
        return Ok(None);
    }
    if repo.multi() {
        let repos: Vec<_> = (repo.repos.iter())
            .map(|(rel, r)| (rel.as_str(), r.root.as_str()))
            .collect();
        return Ok(Some(
            crate::token_opt::build_multi_digest(cwd, &repos).await?,
        ));
    }
    Ok(Some(
        build_context_digest(cwd, repo.one().map(|r| r.root.as_str())).await?,
    ))
}

/// Start an own-branch run: in every repository (`roots`, folder relative
/// to the flow folder `cwd` → Git root) cut the run's branch from the base
/// and check it out in the run's own worktree. Fails here, before any agent
/// works, when a branch or worktree cannot be made. The person's checkout
/// is only read (its HEAD and whether it has uncommitted changes).
///
/// `chosen`: the plan's choice of repositories, whose first root is the one
/// the person picked. One of the others that cannot be checked out is left
/// out with a note.
async fn own_branches(
    service: &FlowsService,
    run: &ThreadFlowRun,
    cwd: &Path,
    roots: Vec<(String, String)>,
    mut chosen: Option<FlowPlanChange>,
    cancel: &CancelSignal,
) -> Result<RepoCheckpoint> {
    let work = service.worktrees.join(&run.id).join(INTEGRATION_DIR);
    let mut repo = RepoCheckpoint {
        picked: (chosen.as_ref()).and_then(|_| roots.first().map(|(rel, _)| rel.clone())),
        ..RepoCheckpoint::default()
    };
    let mut dirty = Vec::new();
    for (rel, root) in roots {
        let first = repo.repos.is_empty() && (rel.is_empty() || chosen.is_some());
        let mut base =
            (run.base_sha.clone().filter(|_| first)).map(|sha| (sha, run.base_branch.clone()));
        if !first && let Some(change) = &mut chosen {
            let (start, note) = repos::start_of(&rel, &root, repo.base()).await;
            base = start;
            change.notes.extend(note);
        }
        let (mut state, changes) = match cut(service, run, &rel, &root, base).await {
            Ok(cut) => cut,
            Err(error) if !first && let Some(change) = &mut chosen => {
                tracing::warn!(run_id = %run.id, %root, %error, "adding a repository");
                change.repos.retain(|r| r.name != rel);
                change.notes.push(format!(
                    "Left out: {root} could not be checked out ({}).",
                    clip(&error.public_message(), 300)
                ));
                continue;
            }
            Err(error) => return Err(error),
        };
        if changes > 0 {
            dirty.push(match rel.as_str() {
                "" => format!("{changes} uncommitted change(s)"),
                rel => format!("{changes} uncommitted change(s) in {rel}"),
            });
        }
        state.reason = (chosen.iter().flat_map(|c| &c.repos))
            .find(|r| r.name == rel)
            .map(|r| r.reason.clone());
        repo.repos.insert(rel, state);
    }
    if repo.multi() && repo.picked.is_none() {
        let rels: Vec<&str> = repo.repos.keys().map(String::as_str).collect();
        crate::token_opt::copy_loose(cwd, &work, &rels).await?;
    }
    let folder = repo
        .work_dir(&run.cwd)
        .ok_or_else(|| Error::Internal("own-branch run without a folder".into()))?;
    // A flow folder Git does not track yet exists only in the checkout.
    tokio::fs::create_dir_all(&folder)
        .await
        .map_err(|e| Error::Internal(format!("the flow's folder: {e}")))?;
    let branches = repo.branches();
    let first = branches.first().cloned();
    let notice = (!dirty.is_empty()).then(|| {
        format!(
            "Your checkout had {} when this run started. They are not on the run's branch, which starts from the last commit; commit them and apply the branch afterwards, or redo them there.",
            dirty.join(", ")
        )
    });
    let digest = digest(run, &folder.to_string_lossy(), &repo).await?;
    // Recorded even for a run cancelled meanwhile: its worktrees must be
    // found to be removed.
    service
        .store
        .change(&run.id, |snap, out| {
            if snap.run.status == RunStatus::Running && !cancel.is_cancelled() {
                snap.run.context_digest = digest;
            }
            snap.run.branch = first.as_ref().map(|b| b.branch.clone());
            snap.run.base_branch = first.as_ref().and_then(|b| b.base_branch.clone());
            snap.run.base_sha = first.as_ref().map(|b| b.base_sha.clone());
            snap.run.worktree_path = Some(folder.to_string_lossy().into_owned());
            snap.run.branches = branches;
            snap.run.branch_notice = notice.clone();
            if let (Some(home), Some(change)) = (&repo.picked, &chosen) {
                // Written for the repository; they run beside the others now.
                for check in &mut snap.checks {
                    if let Some(command) = &mut check.command {
                        *command = repos::in_repo(home, command);
                    }
                }
                snap.run.plan_changes.push(change.clone());
            }
            checkpoint(out, "repo", &repo);
            Ok(())
        })
        .await?;
    if let Some(first) = repo.branches().first() {
        let base = first.base_branch.as_deref().unwrap_or("HEAD");
        let mut note = format!(
            "⎇ Working on branch {} (from {base} at {}) in its own worktree; your checkout is left alone.",
            first.branch,
            clip(&first.base_sha, 12)
        );
        if let Some(notice) = notice {
            note = format!("{note}\n{notice}");
        }
        if let Some(change) = &chosen {
            for r in &change.repos {
                note = format!("{note}\n+ {} ({}): {}", r.name, r.path, r.reason);
            }
            for left in &change.notes {
                note = format!("{note}\n{left}");
            }
        }
        service.notify_root(run, &note).await;
    }
    Ok(repo)
}

/// Cut the run's branch in the repository at `root` from `base` (its commit
/// and branch; the checked-out HEAD without one) and check it out as `rel` in
/// the run's folder. Also returns how many uncommitted changes the person's
/// checkout has.
async fn cut(
    service: &FlowsService,
    run: &ThreadFlowRun,
    rel: &str,
    root: &str,
    base: Option<(String, Option<String>)>,
) -> Result<(Repo, usize)> {
    let name = (run.branch.clone()).unwrap_or_else(|| crate::branch::default_name(&run.id));
    let checkout = Path::new(root);
    let path = at(&service.worktrees.join(&run.id).join(INTEGRATION_DIR), rel);
    // What an attempt that failed half-way left: never the person's.
    if path.exists() {
        let _ = crate::token_opt::remove_worktree(checkout, &path).await;
        let _ = tokio::fs::remove_dir_all(&path).await;
        crate::branch::prune_own(checkout, &service.worktrees).await;
    }
    let (base_sha, base_branch) = match base {
        Some(base) => base,
        None => crate::branch::resolve_base(checkout, None).await?,
    };
    let changes = crate::branch::dirty_count(checkout).await.unwrap_or(0);
    let branch = crate::branch::create(checkout, &path, &name, &base_sha).await?;
    let (head, baseline) = tokio::try_join!(crate::token_opt::head_tree(&path), tree(&path),)?;
    let state = Repo {
        root: path.to_string_lossy().into_owned(),
        baseline,
        clean_head: Some(head),
        head_ref: None,
        checkout: Some(root.to_string()),
        branch: Some(branch),
        base_branch,
        base_sha: Some(base_sha),
        reason: None,
    };
    Ok((state, changes))
}

struct Stage<'a> {
    service: &'a Arc<FlowsService>,
    run: &'a ThreadFlowRun,
    step: &'a ThreadFlowStep,
    spec: &'a FlowStepSpec,
    repo: &'a RepoCheckpoint,
    cancel: &'a CancelSignal,
    deciding: otto_core::keyed_lock::KeyedLocks<Id>,
}

impl Stage<'_> {
    fn live(&self, snap: &FlowRunSnapshot) -> bool {
        !self.cancel.is_cancelled()
            && matches!(
                snap.run.status,
                RunStatus::Running | RunStatus::WaitingInput
            )
            && (snap.run.current_step_id.as_ref() == Some(&self.step.id)
                || self.spec.key == FACTS_STEP
                || (self.spec.key == RECORD_STEP && record::beside(snap)))
            && snap.steps.iter().any(|s| {
                s.id == self.step.id
                    && matches!(s.status, StepStatus::Running | StepStatus::WaitingInput)
            })
    }

    fn parallel_agents(&self) -> usize {
        // Providers report complete usage at turn settlement. When a cap is
        // configured, keep at most one in-flight turn with unreported usage.
        if self.run.config.max_total_tokens.is_some() {
            1
        } else {
            self.run.config.max_parallel_agents
        }
    }

    // Finished worker threads close and release their slot. Keep excess
    // linked jobs pending instead of bursting past that limit at startup.
    async fn linked_parallel_agents(&self) -> usize {
        let requested = self.parallel_agents();
        if self.run.root_session_id.is_some() {
            requested.min(self.service.executor.linked_capacity().await.max(1))
        } else {
            requested
        }
    }

    fn key(&self, job: &str) -> String {
        format!("{}:{job}", self.step.id)
    }

    async fn run(&self) -> Result<Option<String>> {
        use StepKind::*;
        match self.spec.kind {
            Scan if self.spec.key == FACTS_STEP => otto_core::heap(|| self.collect_facts()).await,
            Scan if self.spec.key == RECORD_STEP => otto_core::heap(|| self.record()).await,
            Scan if self.spec.key == "perf_scan"
                && (self.run.config.finding_target > 0 || self.run.config.discovery_passes > 1) =>
                otto_core::heap(|| self.discover()).await,
            Scan if self.spec.key == crate::security::PENTEST_STEP => otto_core::heap(|| self.pentest()).await,
            Scan if self.spec.key == "security_scan" && self.run.config.security.is_some() => {
                otto_core::heap(|| self.security_scan()).await
            }
            Plan | Scan => otto_core::heap(|| self.plan_or_scan()).await,
            PlanReview => otto_core::heap(|| async move { self.one(AgentRole::PlanReviewer, "review-plan",
                &format!("Review the plan or diagnosis against the actual repository. Give a corrected plan and evidence. Then answer these questions from the code, each answer a numbered point that the blueprint has to answer: {}", tasks::PLAN_QUESTIONS)).await }).await,
            // On the heap: their nested task futures are deep enough to
            // overflow a thread's stack inline.
            TaskList => otto_core::heap(|| self.make_tasks()).await,
            Implement => otto_core::heap(|| self.beside_changes(self.implement())).await,
            TaskReview => otto_core::heap(|| self.review_tasks()).await,
            Summary => otto_core::heap(|| self.one(AgentRole::Summarizer, "summary",
                "Summarize the implemented changes, validations, risks, and pending items.")).await,
            FullReview => {
                let round = if let Some(prior) = self.kept("full-review-round").await? {
                    serde_json::from_value(prior)?
                } else {
                    let latest = self.service.store.run(&self.run.id).await?.current_iteration;
                    let round = latest.saturating_add(1);
                    self.mark("full-review-round", json!(round)).await?;
                    round
                };
                let snap = self.service.store.snapshot(&self.run.id).await?;
                if !otto_core::heap(|| self.review_round(round, self.need_gate(&snap))).await? {
                    return Ok(None);
                }
                let has_skeptic_step = self.run.config.steps.iter().skip(self.step.step_order + 1)
                    .take_while(|s| !s.enabled || !matches!(s.kind, FullReview | FixLoop | FinalSummary))
                    .any(|s| s.enabled && s.kind == VerifyFindings);
                if !has_skeptic_step && !self.verify(round, &format!("verify-{round}")).await? {
                    return Ok(None);
                }
                Ok(Some(format!("Review round {round} recorded.")))
            }
            VerifyFindings => {
                let round = self.service.store.run(&self.run.id).await?.current_iteration.max(1);
                if self.run.config.security.is_some() {
                    return otto_core::heap(|| self.security_triage(round)).await;
                }
                Ok(self.verify(round, &format!("verify-{round}")).await?.then(|| format!("Review round {round} verified.")))
            }
            FixLoop => otto_core::heap(|| self.fix_loop()).await,
            FinalSummary => {
                if !otto_core::heap(|| self.checklist_settled()).await? {
                    return Ok(None);
                }
                otto_core::heap(|| self.final_summary()).await
            }
            VerifyGate => otto_core::heap(|| self.verify_gate()).await,
        }
    }

    /// The checklist loop when the run has checks, else the build gate.
    async fn verify_gate(&self) -> Result<Option<String>> {
        if !self
            .service
            .store
            .snapshot(&self.run.id)
            .await?
            .checks
            .is_empty()
        {
            return otto_core::heap(|| self.verify_checks(false)).await;
        }
        match self.gate("gate").await? {
            review::GateOutcome::Passed => Ok(Some("Build/test gate passed.".into())),
            review::GateOutcome::SkippedNoCheckout => Ok(Some(
                "Build/test gate skipped (read-only flow outside a Git checkout).".into(),
            )),
            review::GateOutcome::PreExisting(reason) => Ok(Some(format!(
                "Build/test gate: checks already fail on the working copy this flow started from; continuing. {reason}"
            ))),
            review::GateOutcome::Cancelled => Ok(None),
        }
    }

    async fn plan_or_scan(&self) -> Result<Option<String>> {
        let role = if self.spec.kind == StepKind::Plan {
            AgentRole::Planner
        } else {
            AgentRole::Scanner
        };
        let assignment = self.run.config.roles.get(role);
        let mut planners = vec![assignment.clone()];
        if self.spec.multi_model {
            planners.extend(self.run.config.extra_planners.iter().cloned());
        }
        let prompt = if self.spec.key == "security_scan" {
            "Perform defensive static source and configuration review only. Return findings with file_path, line_start, title, claim, evidence, lens and severity. Do not probe targets, develop exploits, reproduce attacks or perform intrusion."
        } else if self.run.config.capture_before_after {
            "Establish measured baselines and their commands, units and conditions. Check required tool versions and record the exact working command including its interpreter path or environment prefix for a fresh shell. Cite supplied evidence. Include baseline evidence in the summary for the final comparison. Do not modify repository source files during this baseline scan."
        } else {
            "Produce a concrete plan or diagnosis based on evidence in the repository. Describe risks and verification."
        };
        let prompt = match self.spec.key.as_str() {
            "security_scan" => prompt.to_string(),
            _ => format!("{prompt} {}", self.production_rule().await?),
        };
        let prompt = prompt.trim_end();
        // Non-security Scan steps (e.g. baseline performance measurement, bug
        // reproduction, coverage scan) need shell/tool access when the flow is
        // not read-only; read-only security scans stay confined without a shell.
        // Run shell-enabled scans in isolated detached worktrees so commands
        // cannot mutate the user's live checkout or collide across planners.
        let needs_shell = self.spec.kind == StepKind::Scan
            && !self.run.config.read_only
            && self.spec.key != "security_scan";
        let performance = matches!(self.spec.key.as_str(), "perf_scan" | "moonshot_scan");
        let linked = self.linked_parallel_agents().await;
        let concurrency = if !needs_shell || performance {
            linked
        } else if self.repo.repos.is_empty() {
            1
        } else {
            linked.min(self.run.config.max_worktrees)
        };
        let scan_path = |n: usize| {
            self.service
                .worktrees
                .join(&self.run.id)
                .join(format!("scan-{}-{n}", self.spec.key))
        };
        let planner_count = planners.len();
        if planner_count > concurrency {
            let reason = if self.run.config.max_total_tokens.is_some() {
                "token budget"
            } else if needs_shell && self.repo.repos.is_empty() {
                "shared folder without Git"
            } else if concurrency == self.parallel_agents() {
                "parallel agent limit"
            } else if needs_shell {
                "worktree limit"
            } else {
                "linked thread limit"
            };
            self.service.notify_root(self.run, &format!(
                "{} uses {planner_count} workers, up to {concurrency} at a time ({reason}). Remaining jobs wait for a free slot. One synthesis follows.",
                self.spec.title,
            )).await;
        }
        self.keep_sheet().await?;
        // Refill a slot whenever any planner settles, even when the
        // first one is waiting for approval. Restore order on handoff.
        use futures_util::{StreamExt, stream};
        let alike = |who: &FlowRoleAssignment| planners.iter().filter(|a| *a == who).count();
        let mut replies = stream::iter(planners.iter().cloned().enumerate().map(
            |(n, assignment)| {
                let readers = alike(&assignment);
                async move {
                let key = format!("planner-{n}");
                let shell = needs_shell && (!performance || n == 0);
                let isolated_cwd = if shell && let Some(stamp) = self.repo.baseline() {
                    let path = scan_path(n);
                    self.ready_checkout(&path, self.workspace(&path, &stamp))
                        .await?;
                    Some(self.subdir(&path))
                } else {
                    None
                };
                // Baseline measurements compete for the machine like builds.
                let prompt = if performance && !shell {
                    "Independently trace high-cost user paths from source. Identify bottlenecks, file and line, guardrails, reproducible measurement commands and likely confounders. A separate worker owns timed measurements. Do not invent baseline numbers."
                } else { prompt };
                let mut call = agents::Call::new(role, &key, prompt)
                    .assignment(assignment)
                    .one_of(readers)
                    .heavy(performance && shell);
                // In a Git repo, require an isolated worktree before granting
                // shell/write access so measurements never mutate the live tree.
                if shell && (isolated_cwd.is_some() || self.repo.repos.is_empty()) {
                    call = call.write().isolated(isolated_cwd.as_deref());
                }
                self.call(call).await.map(|reply| (n, reply))
                }
            },
        ))
        .buffer_unordered(concurrency)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
        replies.sort_unstable_by_key(|(n, _)| *n);
        if replies.iter().any(|(_, reply)| reply.is_none()) {
            return Ok(None);
        }
        // Every planner reply is checkpointed, so the scan checkouts are done.
        if needs_shell && !self.repo.repos.is_empty() {
            for n in 0..planner_count {
                let path = scan_path(n);
                if path.is_dir() {
                    self.remove_workspace(&path).await;
                }
            }
        }
        let replies: Vec<_> = replies.into_iter().filter_map(|(_, reply)| reply).collect();
        let summary = if replies.len() > 1 {
            // Clipping the concatenated text lets the first long plan erase
            // everyone after it. Divide the budget across all plans and give
            // unused space from short replies back to the remaining long ones.
            let mut lengths: Vec<_> = replies.iter().map(|r| r.report.summary.len()).collect();
            lengths.sort_unstable();
            let mut budget = 24_000usize.saturating_sub(48usize.saturating_mul(replies.len())); // headers and ellipses
            let mut share = 0;
            for (i, &len) in lengths.iter().enumerate() {
                share = budget / (lengths.len() - i);
                if len >= share {
                    break;
                }
                budget = budget.saturating_sub(len);
            }
            use std::fmt::Write as _;
            let mut prompt = String::with_capacity(
                80 + replies
                    .iter()
                    .map(|r| r.report.summary.len().min(share) + 32)
                    .sum::<usize>(),
            );
            prompt
                .push_str("Reconcile the plans below and produce a single evidence-based plan.\n");
            for (i, reply) in replies.iter().enumerate() {
                let summary = &reply.report.summary;
                let _ = writeln!(prompt, "\nPlanner {}", i + 1);
                prompt.push_str(clip(summary, share));
                if summary.len() > share {
                    prompt.push_str("… [truncated]");
                }
                prompt.push('\n');
            }
            let Some(receipt) = self
                .call(agents::Call::new(
                    AgentRole::Conductor,
                    "synthesis",
                    &prompt,
                ))
                .await?
            else {
                return Ok(None);
            };
            receipt.report.summary
        } else {
            replies
                .first()
                .map(|r| r.report.summary.clone())
                .unwrap_or_default()
        };
        if self.spec.key == "security_scan" {
            self.service
                .store
                .change(&self.run.id, |snap, out| {
                    if self.live(snap) {
                        if let Some(tree) = self.repo.baseline() {
                            checkpoint(out, "review:1:tree", tree);
                        }
                        for r in replies {
                            for mut f in r.report.findings {
                                f.lens = "security".into();
                                f.round = Some(1);
                                f.reviewer_session_id = r.session.clone();
                                if let Some(clean) = sanitize_llm_finding(f) {
                                    crate::service::record_finding(snap, clean)?;
                                }
                            }
                        }
                        snap.run.current_iteration = 1;
                    }
                    Ok(())
                })
                .await?;
        }
        Ok(Some(summary))
    }

    async fn one(&self, role: AgentRole, key: &str, instructions: &str) -> Result<Option<String>> {
        let brief = self.prior_summaries().await?;
        let prompt = format!("{instructions}\n{brief}");
        Ok(self
            .call(agents::Call::new(role, key, &prompt))
            .await?
            .map(|r| r.report.summary))
    }

    /// Earlier phases' summaries in order, within about 60 000 bytes. The
    /// first phase (usually the plan) anchors the rest, so it keeps at least
    /// a third of the budget; the others share what remains evenly.
    async fn prior_summaries(&self) -> Result<String> {
        self.summaries_but(None).await
    }

    /// [`Self::prior_summaries`] without the one of step `known`.
    async fn summaries_but(&self, known: Option<&Id>) -> Result<String> {
        const BUDGET: usize = 60_000;
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let items: Vec<(&str, &str)> = snap
            .steps
            .iter()
            // The fact sheet goes to the roles that read it by itself.
            .filter(|s| s.step_key != FACTS_STEP && Some(&s.id) != known)
            .filter_map(|s| {
                s.output_summary
                    .as_deref()
                    .filter(|v| !v.trim().is_empty())
                    .map(|v| (s.title.as_str(), v))
            })
            .collect();
        let Some(((title, first), rest)) = items.split_first() else {
            return Ok(String::new());
        };
        let head = format!(
            "{title}: {}",
            clip(first, (BUDGET / items.len()).max(BUDGET / 3))
        );
        let share = BUDGET.saturating_sub(head.len()) / rest.len().max(1);
        let mut reports = vec![head];
        reports.extend(rest.iter().map(|(title, summary)| {
            format!(
                "{title}: {}",
                clip(summary, share.saturating_sub(title.len() + 3))
            )
        }));
        Ok(reports.join("\n"))
    }

    /// Steps whose only durable output is their summary.
    fn summary_only(&self) -> bool {
        summary_only(self.spec.kind, &self.spec.key)
    }

    /// The flow folder relative to the Git root (empty at the root).
    fn rel(&self) -> &Path {
        self.repo
            .one()
            .and_then(|one| Path::new(&self.run.cwd).strip_prefix(&one.root).ok())
            .unwrap_or(Path::new(""))
    }

    /// The flow folder inside a checkout of its repository.
    fn subdir(&self, checkout: &Path) -> PathBuf {
        let rel = self.rel();
        let target = checkout.join(rel);
        if rel.as_os_str().is_empty() || !target.is_dir() {
            checkout.to_path_buf()
        } else {
            target
        }
    }

    /// Who a fix for work on `owned` file lists owns: the flow folder (`.`),
    /// or with several repositories each repository holding one of the
    /// lists (every repository when none does). A fix owns one repository.
    fn fix_owners<'b>(&self, owned: impl IntoIterator<Item = &'b [String]>) -> Vec<String> {
        if !self.repo.multi() {
            return vec![".".into()];
        }
        let mut rels: Vec<String> = (owned.into_iter())
            .filter_map(|files| self.repo.holding(files).map(|(rel, _)| rel.to_string()))
            .collect();
        rels.sort();
        rels.dedup();
        if rels.is_empty() {
            rels = self.repo.repos.keys().cloned().collect();
        }
        rels
    }

    /// The agent's folder in task checkout `path` of repository `rel`: the
    /// flow folder, which with several repositories is the checkout itself.
    fn task_cwd(&self, path: &Path, rel: &str) -> PathBuf {
        if rel.is_empty() {
            self.subdir(path)
        } else {
            path.to_path_buf()
        }
    }

    /// Task ownership (relative to the flow folder) as repository paths. A
    /// path an agent already wrote from the repository root (`ui/src/app.ts`
    /// in a `ui` flow) is kept, never prefixed twice.
    fn repo_paths(&self, repo: &str, files: &[String]) -> Vec<String> {
        if repo.is_empty() {
            return repo_paths(&self.rel().to_string_lossy(), files);
        }
        (files.iter())
            .map(|file| match file.strip_prefix(repo) {
                Some("") => ".".to_string(),
                Some(rest) if rest.starts_with('/') => rest[1..].to_string(),
                _ => file.clone(),
            })
            .collect()
    }

    /// The run's current trees as one stamp (`None` outside Git). With
    /// several repositories it is taken holding all their integration locks,
    /// in root order, so no integration lands between two trees.
    async fn stamp(&self) -> Result<Option<String>> {
        if let Some(one) = self.repo.one() {
            return Ok(Some(tree(Path::new(&one.root)).await?));
        }
        if self.repo.repos.is_empty() {
            return Ok(None);
        }
        let mut roots: Vec<&str> = self.repo.repos.values().map(|r| r.root.as_str()).collect();
        roots.sort_unstable();
        let mut locks = Vec::new();
        for root in roots {
            locks.push(self.service.integrate(root).await);
        }
        let trees = futures_util::future::try_join_all(
            (self.repo.repos.values()).map(|r| tree(Path::new(&r.root))),
        )
        .await?;
        Ok(Some(join_stamp(
            (self.repo.repos.keys().map(String::as_str)).zip(trees.iter().map(String::as_str)),
        )))
    }

    /// The current stamp with repository `rel` at `tree`.
    async fn stamp_with(&self, rel: &str, tree: String) -> Result<String> {
        if !self.repo.multi() {
            return Ok(tree);
        }
        let mut trees = split_stamp(&self.stamp().await?.unwrap_or_default());
        trees.insert(rel.to_string(), tree);
        Ok(join_stamp(
            trees.iter().map(|(r, t)| (r.as_str(), t.as_str())),
        ))
    }

    /// Check `stamp` out at `path`: the repository's worktree, or with
    /// several repositories a copy of the flow folder's layout, one worktree
    /// per repository, and the loose files beside them read-only.
    async fn workspace(&self, path: &Path, stamp: &str) -> Result<()> {
        if let Some(one) = self.repo.one() {
            return crate::token_opt::prepare_worktree(Path::new(&one.root), path, stamp).await;
        }
        for (rel, tree) in split_stamp(stamp) {
            if let Some(repo) = self.repo.repos.get(&rel) {
                crate::token_opt::prepare_worktree(Path::new(&repo.root), &at(path, &rel), &tree)
                    .await?;
            }
        }
        if self.repo.picked.is_some() {
            return Ok(());
        }
        let rels: Vec<&str> = self.repo.repos.keys().map(String::as_str).collect();
        crate::token_opt::copy_loose(Path::new(&self.run.cwd), path, &rels).await
    }

    /// Run `prepare` for checkout `path` unless an earlier pass finished it:
    /// an existing folder alone may be a half-made checkout of a pass that was
    /// interrupted (G-305), as task worktrees already guard.
    async fn ready_checkout(
        &self,
        path: &Path,
        prepare: impl std::future::Future<Output = Result<()>>,
    ) -> Result<()> {
        let ready = format!("checkout-ready-{}", path.display());
        if path.is_dir() && self.prior(&ready).await?.is_some_and(|v| !v.is_null()) {
            return Ok(());
        }
        prepare.await?;
        self.mark(&ready, json!(true)).await
    }

    async fn remove_workspace(&self, path: &Path) {
        self.service.remove_workspace(self.repo, path).await;
    }

    /// Whether tracked files in checkout `path` differ from `stamp`.
    async fn tracked_changed(&self, path: &Path, stamp: &str) -> Result<bool> {
        for (rel, tree) in split_stamp(stamp) {
            if crate::token_opt::tracked_changed(&at(path, &rel), &tree).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Earlier steps of `kind` exist and every one of them was skipped.
    fn skipped_before(&self, steps: &[ThreadFlowStep], kind: StepKind) -> bool {
        let mut earlier = steps
            .iter()
            .take(self.step.step_order)
            .filter(|s| self.run.config.steps[s.step_order].kind == kind)
            .peekable();
        earlier.peek().is_some() && earlier.all(|s| s.status == StepStatus::Skipped)
    }

    /// Reviews wait for a build gate unless the flow's gate step was skipped.
    /// A run with a checklist reviews the tree Verify passed instead.
    fn need_gate(&self, snap: &FlowRunSnapshot) -> bool {
        self.run.config.require_build_gate_before_review
            && snap.checks.is_empty()
            && !self.skipped_before(&snap.steps, StepKind::VerifyGate)
    }

    async fn final_summary(&self) -> Result<Option<String>> {
        let previous = self.prior_summaries().await?;
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let known = self.known_issues().await?;
        let findings = snap.findings.iter().filter(|f| f.duplicate_of.is_none()).map(|f| json!({
            "id":f.id, "title": f.title, "status": f.status, "severity": f.severity, "note": f.verifier_note,
            "file": f.file_path, "line":f.line_start, "evidence": f.evidence,
            "known_issue": known.contains(&f.id),
        })).collect::<Vec<_>>();
        let checks = snap
            .checks
            .iter()
            .map(|c| {
                json!({
                    "title": c.title, "kind": c.kind, "priority": c.priority, "status": c.status,
                    "attempts": c.attempts, "preexisting": c.preexisting, "decision": c.decision,
                    "evidence": c.evidence.last().map(|e| &e.summary),
                })
            })
            .collect::<Vec<_>>();
        // Replaying the exact workload is a verifier's job. Once it has
        // run on the integrated tree, writing prose needs no build slot.
        let replayed =
            discovery::replay(&snap).is_some_and(|c| c.evidence.iter().any(|e| e.round > 0));
        let measure = self.run.config.capture_before_after
            && !self.run.config.read_only
            && !replayed
            && self.run.config.speedup_target.is_none();
        let final_isolated = if measure && let Ok(Some(stamp)) = self.stamp().await {
            let path = self
                .service
                .worktrees
                .join(&self.run.id)
                .join(format!("final-measure-{}", stamp_tag(&stamp)));
            self.ready_checkout(&path, self.workspace(&path, &stamp))
                .await?;
            Some(self.subdir(&path))
        } else {
            None
        };
        // The summarizer runs there when isolated, else in the run's folder.
        // A small change's checklist fits the prompt: no file to open.
        let quick = self.run.config.depth == FlowDepth::Quick;
        let checks = if quick && serde_json::to_vec(&checks)?.len() <= 8_000 {
            json!(checks).to_string()
        } else {
            crate::token_opt::context_file(
                final_isolated
                    .as_deref()
                    .unwrap_or(Path::new(&self.run.cwd)),
                &self.run.id,
                "summary-checklist.json",
                &checks,
                "index",
            )
            .await?
        };
        let findings = if serde_json::to_vec(&findings)?.len() > 8_000 {
            crate::token_opt::context_file(
                final_isolated
                    .as_deref()
                    .unwrap_or(Path::new(&self.run.cwd)),
                &snap.run.id,
                "summary-findings.json",
                &findings,
                "id",
            )
            .await?
        } else {
            json!(findings).to_string()
        };
        let measured = measured(&snap.checks);
        let bets = moonshot::ledger(&snap);
        let bets = if bets.is_empty() {
            String::new()
        } else {
            format!(
                "\nLedger (Moonshot bets; add a Ledger section after Measurements: each bet, its measured value and multiplier, kept or discarded and why, then the cumulative result):\n{}",
                clip(&json!(bets).to_string(), 8000)
            )
        };
        let goals = discovery::goals(&snap);
        let discovery = if !goals.is_empty() {
            format!(
                "\nAuthoritative goal status, already displayed above your report. {goals}\nDisclose any shortfall. Distinguish candidates from verified results. Show a concrete before/after user journey and the evidence supporting each improvement.\n"
            )
        } else {
            String::new()
        };
        let perf = if measure {
            "Run the same baseline measurement commands in the same conditions when available, using the recorded process and evidence. Populate the top-level JSON `comparison` array with rows `{metric,baseline,after,delta,improved,unit}` (in addition to Markdown `summary`). Document where comparable measurements are unavailable."
        } else if self.run.config.capture_before_after {
            "Use only integrated measurements below. Do not rerun commands or supply unobserved numbers. Explain gaps in the evidence."
        } else {
            ""
        };
        let limits = match self.measures() && !self.run.config.read_only && !quick {
            true => format!(
                "Add a section \"{}\": partitions and replicas, data size and distribution, network and load, as far as they differ from production, and whether each number was measured with production settings or with the code defaults.",
                facts::CANNOT_SHOW
            ),
            false => String::new(),
        };
        let shape = if quick {
            "Write a final summary in Markdown of a small change: at most 120 words, nothing said twice. Sections: What changed (at most 4 bullets, each a file and what it now does); Tested (what ran and its result, in one or two lines); Open (only when a check failed or did not run, or a finding stands). The records below hold all you need to say it."
        } else {
            "Write a final summary in Markdown, including what was verified, what remains, and any limits. Use these sections: Goal; What changed; Checklist (each check with its status, priority and evidence); Skipped or not relevant (each with who decided and why); Findings and what became of each (fixed, refuted, accepted as a known issue, open); Review (each round's score per lens, labelled as the reviewers' own opinion, and why review stopped as the prior phases say); Measurements (baseline against after, from the measured checks); Open risks (skipped checks, known issues, anything unverified). Report only what the records below show; leave out a section with nothing in it."
        };
        let prompt = format!(
            "{shape} {perf} {limits}\nGoal: {}\nPrior phases:\n{previous}\nChecklist: {checks}\nFindings:\n{}\nMeasured:\n{}\nReview scores:\n{}",
            snap.run.goal.as_deref().unwrap_or(&snap.run.prompt),
            findings,
            json!(measured),
            clip(&json!(snap.run.review_scores).to_string(), 4000),
        ) + &bets
            + &discovery
            + &plan_change::told(&snap.run);
        let mut final_call = agents::Call::new(AgentRole::Summarizer, "final", &prompt);
        if measure && (final_isolated.is_some() || self.repo.repos.is_empty()) {
            final_call = final_call
                .write()
                .isolated(final_isolated.as_deref())
                .heavy(true);
        }
        // A Security Review's report stands without its summarizer.
        let sec = self.run.config.security.is_some();
        let (summary, rows) = match self.call(final_call).await {
            Ok(None) => return Ok(None),
            Ok(Some(r)) if !sec || pentest::declined_reason(&r.report).is_none() => {
                (r.report.summary, r.report.comparison)
            }
            Ok(Some(_)) => (String::new(), Vec::new()),
            Err(error) if sec => {
                tracing::warn!(run_id = %self.run.id, %error, "security summarizer failed; the records stand in");
                (String::new(), Vec::new())
            }
            Err(error) => return Err(error),
        };
        let summary = if sec {
            self.security_summary(summary).await?
        } else if !goals.is_empty() {
            format!("{goals}\n\n{summary}")
        } else {
            summary
        };
        let silent =
            !summary.contains(facts::CANNOT_SHOW) && (!measured.is_empty() || !rows.is_empty());
        let summary = match !limits.is_empty() && silent {
            true => format!(
                "{summary}\n\n## {}\n{}",
                facts::CANNOT_SHOW,
                facts::CANNOT_SHOW_NOTE
            ),
            false => summary,
        };
        let summary = summary + &gaps::told(self.service, &self.run.id).await?;
        // The pull request carries this tree: the run's work as it ended.
        let end = match self.run.config.read_only {
            false => self.stamp().await?,
            true => None,
        };
        // Measured checks come first; the agent's rows add what they lack.
        let mut comparison = measured;
        if measure {
            let mut seen_metrics: std::collections::HashSet<String> =
                comparison.iter().map(|c| c.metric.clone()).collect();
            for row in rows {
                if seen_metrics.insert(row.metric.clone()) {
                    comparison.push(row);
                }
            }
        }
        self.service
            .store
            .change(&self.run.id, |snap, out| {
                if self.live(snap) {
                    snap.run.summary_markdown = Some(summary.clone());
                    if self.run.config.capture_before_after || !comparison.is_empty() {
                        snap.run.comparison = Some(comparison);
                    }
                    if let Some(end) = end {
                        checkpoint(out, FINAL_TREE, end);
                    }
                }
                Ok(())
            })
            .await?;
        Ok(Some(summary))
    }

    async fn mark(&self, job: &str, value: Value) -> Result<()> {
        let key = self.key(job);
        self.service
            .store
            .change(&self.run.id, |snap, out| {
                if self.live(snap) {
                    checkpoint(out, &key, value);
                }
                Ok(())
            })
            .await
    }

    /// Mark task `key` (started from tree `base`) integrated, recording for
    /// each path it wrote into the checkout the blob it left there, or
    /// [`MIXED`] when it built on content that was neither the run's start
    /// nor the run's own last write: the person's edit.
    async fn integrated(
        &self,
        key: &str,
        rel: &str,
        base: &str,
        (end, paths): (String, Vec<String>),
    ) -> Result<()> {
        let written_key = written_blobs(rel);
        let mut written: BTreeMap<String, String> = self
            .service
            .store
            .checkpoint(&self.run.id, &written_key)
            .await?
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        if let Some(repo) = self.repo.repos.get(rel) {
            let (root, start) = (Path::new(&repo.root), &repo.baseline);
            let (start, before, after) = tokio::try_join!(
                blobs(root, start, &paths),
                blobs(root, base, &paths),
                blobs(root, &end, &paths)
            )?;
            for path in paths {
                let blob = |m: &HashMap<String, String>| m.get(&path).cloned().unwrap_or_default();
                let ours =
                    blob(&before) == blob(&start) || written.get(&path) == Some(&blob(&before));
                let left = if ours { blob(&after) } else { MIXED.into() };
                written.insert(path, left);
            }
        }
        // An own-branch run commits each integration on its branch before
        // recording it, so a recorded integration is always a commit.
        if let Some(repo) = self.repo.repos.get(rel)
            && repo.branch.is_some()
        {
            let message = self.integration_message(key).await?;
            crate::branch::commit_all(Path::new(&repo.root), &message).await?;
        }
        let key = self.key(&format!("{key}-integrated"));
        self.service
            .store
            .change(&self.run.id, |snap, out| {
                if self.live(snap) {
                    checkpoint(out, &key, &end);
                    checkpoint(out, &written_key, &written);
                }
                Ok(())
            })
            .await
    }

    /// The commit message of integration `key` on the run's branch.
    /// The worker names it, as the repository's own commits are named; without
    /// that it is the task's title.
    async fn integration_message(&self, key: &str) -> Result<String> {
        if let Some(receipt) = self.kept(key).await? {
            let named = receipt["report"]["commit"].as_str().unwrap_or_default();
            if let Some(subject) = named.trim().lines().next() {
                return Ok(clip(subject.trim_end(), 200).to_string());
            }
        }
        let task = key
            .strip_prefix("task-")
            .and_then(|rest| rest.rsplit_once('-'));
        let snap = self.service.store.snapshot(&self.run.id).await?;
        // People read these in their pull request. Which run and task a commit
        // came from is in the run's own checkpoints.
        let subject = match task.and_then(|(id, attempt)| {
            let row = snap.tasks.iter().find(|t| t.id == id)?;
            Some((row.title.lines().next()?.trim(), attempt))
        }) {
            Some(("", _)) | None => "Apply the planned changes".to_string(),
            Some((title, "0")) => title.to_string(),
            Some((title, _)) => format!("Address review of: {title}"),
        };
        let mut chars = clip(&subject, 200).chars();
        let first = chars.next().into_iter().flat_map(char::to_uppercase);
        Ok(first.chain(chars).collect())
    }

    /// Where checks of repository `rel` (`""` when the flow folder is inside
    /// it) run and what they see: the repository's root in the run's own
    /// worktree, or the person's checkout for runs from before own branches.
    #[allow(dead_code)] // for the daemon-run checks
    pub(crate) fn run_root(&self, rel: &str) -> Option<&Path> {
        self.repo.run_root(rel)
    }

    async fn prior(&self, job: &str) -> Result<Option<Value>> {
        self.service
            .store
            .checkpoint(&self.run.id, &self.key(job))
            .await
    }

    /// [`Self::prior`], but nothing for one a plan change took back.
    async fn kept(&self, job: &str) -> Result<Option<Value>> {
        Ok(self.prior(job).await?.filter(|v| !v.is_null()))
    }

    fn question(&self, task_id: Option<&Id>, draft: QuestionDraft) -> ThreadFlowQuestion {
        ThreadFlowQuestion {
            id: new_id(),
            run_id: self.run.id.clone(),
            task_id: task_id.cloned(),
            step_key: Some(self.step.step_key.clone()),
            // The asker's first option stands as its recommendation.
            recommended: draft.options.first().cloned(),
            question: draft.question,
            context: draft.context,
            options: draft.options,
            status: QuestionStatus::Open,
            answer: None,
            answered_by: None,
            blocking: true,
            created_at: Utc::now(),
            answered_at: None,
            auto_answer_at: None,
        }
    }
}

/// The checkpoint of the tree a run ended on, which its pull request carries.
pub(crate) const FINAL_TREE: &str = "final-tree";
/// The checkpoint of the repository paths the run's integrations wrote,
/// each with the blob the run last left there (`""` when it deleted it).
pub(crate) const WRITTEN_BLOBS: &str = "written-blobs";
/// The written-blobs checkpoint of repository `rel`.
pub(crate) fn written_blobs(rel: &str) -> String {
    if rel.is_empty() {
        WRITTEN_BLOBS.into()
    } else {
        format!("{WRITTEN_BLOBS}:{rel}")
    }
}
/// A written path's blob when the run built on the person's edit of it.
pub(crate) const MIXED: &str = "mixed";

/// Before and after of every metric check that measured a value.
fn measured(checks: &[ThreadFlowCheck]) -> Vec<ComparisonMetric> {
    checks
        .iter()
        .filter_map(|c| {
            let m = c.metric.as_ref()?;
            let after = c.evidence.iter().rev().find(|e| e.round > 0)?.value?;
            let number = |v: Option<f64>| v.map_or_else(MetricValue::default, MetricValue::Number);
            Some(ComparisonMetric {
                metric: m.name.clone(),
                baseline: number(m.baseline),
                after: MetricValue::Number(after),
                delta: number(m.baseline.map(|b| after - b)),
                improved: m.baseline.is_some_and(|b| match m.direction {
                    MetricDirection::Lower => after < b,
                    MetricDirection::Higher => after > b,
                }),
                unit: Some(m.unit.clone()).filter(|u| !u.is_empty()),
            })
        })
        .collect()
}

/// Flow-folder paths (`rel` from the repository root) as repository paths.
pub(crate) fn repo_paths(rel: &str, files: &[String]) -> Vec<String> {
    files
        .iter()
        .map(|file| match file.as_str() {
            _ if rel.is_empty() => file.clone(),
            "." => rel.to_string(),
            _ if is_owned(file, &[rel.to_string()]) => file.clone(),
            _ => format!("{rel}/{file}"),
        })
        .collect()
}

/// Steps whose only durable output is their summary: a prose reply can
/// stand in for the JSON report, and Resume can adopt a thread reply.
pub(crate) fn summary_only(kind: StepKind, key: &str) -> bool {
    match kind {
        StepKind::Plan | StepKind::PlanReview | StepKind::Summary | StepKind::FinalSummary => true,
        StepKind::Scan => key != "security_scan" && key != crate::security::PENTEST_STEP,
        _ => false,
    }
}

pub(crate) fn sanitize_llm_finding(mut f: ReportFlowFindingReq) -> Option<ReportFlowFindingReq> {
    if !f.file_path.trim().is_empty() {
        f.file_path = crate::token_opt::normalize_owned_path(&f.file_path);
    } else {
        f.file_path.clear();
    }
    if f.claim.trim().is_empty() {
        if !f.evidence.trim().is_empty() {
            f.claim = f.evidence.trim().to_string();
        } else if !f.title.trim().is_empty() {
            f.claim = f.title.trim().to_string();
        }
    }
    if f.title.trim().is_empty() && !f.claim.trim().is_empty() {
        let first_line = f.claim.lines().next().unwrap_or(&f.claim).trim();
        f.title = clip(first_line, 120).to_string();
    }
    if f.title.trim().is_empty() || f.claim.trim().is_empty() || f.lens.trim().is_empty() {
        return None;
    }
    Some(f)
}

pub(crate) fn parse_report(text: &str) -> Result<Report> {
    parse_report_impl(text, true)
}

/// Stricter report parser used when adopting a manual reply on Continue:
/// accepts only a standalone JSON object or a fenced JSON block carrying
/// recognized report fields (never a loose `{...}` snippet embedded in prose).
pub(crate) fn parse_report_strict(text: &str) -> Result<Report> {
    parse_report_impl(text, false)
}

fn parse_report_impl(text: &str, allow_prose_fallback: bool) -> Result<Report> {
    if text.len() > 120 * 1024 {
        return Err(Error::PayloadTooLarge(
            "Thread Flow agent report exceeds 120 KiB".into(),
        ));
    }
    let trimmed = text.trim();
    let value = extract_report_value(trimmed, allow_prose_fallback).ok_or_else(|| {
        Error::Upstream("the flow agent did not return the requested JSON report".into())
    })?;
    if !value.is_object() {
        return Err(Error::Upstream(
            "the flow agent report must be an object".into(),
        ));
    }
    serde_json::from_value(value)
        .map_err(|e| Error::Upstream(format!("invalid flow agent report: {e}")))
}

fn has_report_keys(v: &Value) -> bool {
    v.as_object().is_some_and(|obj| {
        [
            "summary",
            "questions",
            "tasks",
            "findings",
            "checks",
            "verifications",
            "comparison",
            "answer",
            "approved",
            "skill_checks",
            "goal",
            "checklist",
            "stages",
            "triage",
            "declined",
            "repos",
            "plan_change",
            "needs_repos",
            "change",
            "collect",
            "answers",
            "refused",
            "left_out",
            "new",
        ]
        .iter()
        .any(|k| obj.contains_key(*k))
    })
}

fn extract_report_value(trimmed: &str, allow_prose_fallback: bool) -> Option<Value> {
    find_report(trimmed, allow_prose_fallback).or_else(|| {
        let repaired = repair_json(trimmed);
        if repaired == trimmed {
            return None;
        }
        find_report(&repaired, allow_prose_fallback)
    })
}

/// Fix the slips models make most in hand-written JSON: raw newlines or
/// tabs inside strings and trailing commas before `}` or `]`.
fn repair_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut in_string, mut escaped) = (false, false);
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if in_string {
            match c {
                _ if escaped => {
                    escaped = false;
                    out.push(c);
                }
                '\\' => {
                    escaped = true;
                    out.push(c);
                }
                '"' => {
                    in_string = false;
                    out.push(c);
                }
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                _ => out.push(c),
            }
        } else if c == '"' {
            in_string = true;
            out.push(c);
        } else if c != ','
            || !matches!(
                chars.clone().find(|next| !next.is_whitespace()),
                Some('}' | ']')
            )
        {
            out.push(c);
        }
    }
    out
}

fn find_report(trimmed: &str, allow_prose_fallback: bool) -> Option<Value> {
    // A bare object must look like a report; `{}` is an empty report.
    if let Ok(v) = serde_json::from_str::<Value>(trimmed)
        && (has_report_keys(&v) || v.as_object().is_some_and(serde_json::Map::is_empty))
    {
        return Some(v);
    }
    // Try fenced blocks (```json, ```JSON, or bare ```) from last to first;
    // prefer objects carrying recognized report keys so a trailing diagnostic
    // JSON example cannot displace an earlier valid report.
    // Also handle a report whose JSON string itself contains ```json fences
    // by trying the full span between the first ```json and last ``` first.
    let lower = trimmed.to_ascii_lowercase();
    if let Some(pos) = lower.find("```json") {
        let after = &trimmed[pos + 7..];
        if let Some((inside, _)) = after.rsplit_once("```")
            && let Ok(v) = serde_json::from_str::<Value>(inside.trim())
            && has_report_keys(&v)
        {
            return Some(v);
        }
    }
    let mut fence_candidates: Vec<&str> = Vec::new();
    let mut rest = trimmed;
    while let Some(open) = rest.find("```") {
        let after_open = &rest[open + 3..];
        let body_start = after_open.find('\n').map_or(after_open.len(), |i| i + 1);
        let body = &after_open[body_start..];
        let Some(close) = body.find("```") else {
            break;
        };
        fence_candidates.push(body[..close].trim());
        rest = &body[close + 3..];
    }
    for cand in fence_candidates.into_iter().rev() {
        if let Ok(v) = serde_json::from_str::<Value>(cand)
            && has_report_keys(&v)
        {
            return Some(v);
        }
    }
    if !allow_prose_fallback {
        return None;
    }
    // Fallback: extract a balanced JSON object embedded in prose (preferring
    // the last object that carries a known report key).
    let mut best: Option<Value> = None;
    let bytes = trimmed.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'{' {
            let mut stream =
                serde_json::Deserializer::from_str(&trimmed[idx..]).into_iter::<Value>();
            if let Some(Ok(v)) = stream.next()
                && v.is_object()
            {
                let offset = stream.byte_offset();
                if has_report_keys(&v) {
                    best = Some(v);
                }
                idx = idx.saturating_add(offset.max(1));
                continue;
            }
        }
        idx += 1;
    }
    best
}

#[cfg(test)]
mod tests;
