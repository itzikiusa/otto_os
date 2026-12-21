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
mod directions;
mod discovery;
pub(crate) mod integration;
mod moonshot;
mod pentest;
mod record;
mod review;
mod scheduling;
mod tasks;
mod verify;

pub(crate) use integration::{INTEGRATION_JOURNAL, SEMANTIC_CONFLICTS_KEY};
pub(crate) use record::{
    HELD_OUT_BASELINE_KEY, HELD_OUT_SUBDIR, RECORD_STEP, REPLAY_BASELINE_KEY,
    verify_recording_dir_against_fingerprint,
};
pub(crate) use tasks::validate_task_graph;
pub(crate) use verify::{
    check_inputs_digest, evidence_type, is_replay_check, validate_evidence_binding,
};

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
    /// The coverage turn: 0-based task indexes, and the existing check this one replaces.
    #[serde(deserialize_with = "crate::types::lenient_strings")]
    pub(crate) tasks: Vec<String>,
    pub(crate) replaces: Option<Value>,
    /// Independent behavioral check withheld from builders and executed on the
    /// final integrated revision.
    #[serde(default)]
    pub(crate) held_out: bool,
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
    /// Optional short planner key/id referenced by another task's `depends_on`.
    #[serde(default, alias = "id", deserialize_with = "null_as_default")]
    pub(crate) key: String,
    /// Prerequisite tasks (planner `key`, 0-based task index, or exact title)
    /// that must integrate before this task launches.
    #[serde(default, deserialize_with = "crate::types::lenient_strings")]
    pub(crate) depends_on: Vec<String>,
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
    /// A Security Review's triage verdict.
    #[serde(default, deserialize_with = "crate::security::lenient_verdict")]
    pub(crate) verdict: Option<crate::security::Verdict>,
    /// OT-06.07: True when the skeptic independently reproduced the failure
    /// rather than only inspecting source code.
    #[serde(default)]
    pub(crate) reproduced: Option<bool>,
    /// OT-06.07: Concrete command/input that reproduced the failure.
    #[serde(default)]
    pub(crate) repro_command: Option<String>,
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
}

impl Repo {
    /// Fail before paying for new work, and check again under the integration
    /// lock. Never switch branches or discard the worker's private result.
    async fn check_branch(&self) -> Result<()> {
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
            "The caller's Git branch or HEAD changed in {}. Expected {}, found {}. Return to the original branch and commit before continuing. Worker results are kept.",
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
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(untagged)]
enum RepoWire {
    Many {
        repos: BTreeMap<String, Repo>,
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
        let repos = match wire {
            RepoWire::Many { repos } => repos,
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
                    };
                    (String::new(), repo)
                })
                .collect(),
        };
        Self { repos }
    }
}

impl From<RepoCheckpoint> for RepoWire {
    fn from(checkpoint: RepoCheckpoint) -> Self {
        if checkpoint.multi() {
            return Self::Many {
                repos: checkpoint.repos,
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
}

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

/// Snapshot the run's current Git trees as one stamp (`None` outside Git).
async fn stamp_repos(service: &FlowsService, repo: &RepoCheckpoint) -> Result<Option<String>> {
    if let Some(one) = repo.one() {
        return Ok(Some(tree(Path::new(&one.root)).await?));
    }
    if repo.repos.is_empty() {
        return Ok(None);
    }
    let mut roots: Vec<&str> = repo.repos.values().map(|r| r.root.as_str()).collect();
    roots.sort_unstable();
    let mut locks = Vec::new();
    for root in roots {
        locks.push(service.integrate(root).await);
    }
    let trees =
        futures_util::future::try_join_all((repo.repos.values()).map(|r| tree(Path::new(&r.root))))
            .await?;
    Ok(Some(join_stamp(
        (repo.repos.keys().map(String::as_str)).zip(trees.iter().map(String::as_str)),
    )))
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
    let repo = prepare(service, &initial.run, cancel).await?;
    for index in 0..initial.steps.len() {
        let snap = service.store.snapshot(id).await?;
        if snap.run.status != RunStatus::Running || cancel.is_cancelled() {
            return Ok(());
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
        let running = service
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
            .await?;
        if !running {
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
        if !pending.is_empty() && !stage.answer_delegated(pending).await? {
            return Ok(());
        }
        if !stage.rethink().await? {
            return Ok(());
        }
        let Some(summary) = stage.run().await? else {
            return Ok(());
        };
        let note = format!(
            "✓ {} done.\n{}",
            snap.steps[index].title,
            clip(&summary, 1_500)
        );
        let completed = service
            .store
            .change(id, |s, _| {
                if stage.live(s) && s.run.status == RunStatus::Running {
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
    service.clear_retry_stagger(id);
    // Record FINAL_TREE on completion even when a flow has no Summary step
    // (so pull-request preview/create can always inspect the recorded end tree
    // without falling back to the live checkout).
    let fallback_end = if !initial.run.config.read_only
        && service.store.checkpoint(id, FINAL_TREE).await?.is_none()
    {
        stamp_repos(service, &repo).await?
    } else {
        None
    };
    service
        .store
        .change(id, |snap, out| {
            if snap.run.status == RunStatus::Running
                && !cancel.is_cancelled()
                && snap
                    .steps
                    .iter()
                    .all(|s| matches!(s.status, StepStatus::Completed | StepStatus::Skipped))
            {
                if let Some(end) = &fallback_end {
                    checkpoint(out, FINAL_TREE, end);
                }
                snap.run.status = RunStatus::Completed;
                snap.run.current_step_id = None;
                snap.run.finished_at = Some(Utc::now());
            }
            Ok(())
        })
        .await
}

async fn prepare(
    service: &FlowsService,
    run: &ThreadFlowRun,
    cancel: &CancelSignal,
) -> Result<RepoCheckpoint> {
    let cwd = tokio::fs::canonicalize(&run.cwd)
        .await
        .map_err(|e| Error::Conflict(format!("flow checkout is unavailable: {e}")))?;
    if cwd != Path::new(&run.cwd) {
        return Err(Error::Conflict(
            "the flow directory changed after admission".into(),
        ));
    }
    let root = git_root(&cwd).await?;
    if let Some(check) = service.store.checkpoint(&run.id, "repo").await? {
        let saved: RepoCheckpoint = serde_json::from_value(check)?;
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
        return Ok(saved);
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
        };
        repo.repos.insert(rel, state);
    }
    let digest = if !run.config.shared_context_digest {
        None
    } else if repo.multi() {
        let repos: Vec<_> = (repo.repos.iter())
            .map(|(rel, r)| (rel.as_str(), r.root.as_str()))
            .collect();
        Some(crate::token_opt::build_multi_digest(&run.cwd, &repos).await?)
    } else {
        Some(build_context_digest(&run.cwd, repo.one().map(|r| r.root.as_str())).await?)
    };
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
    Ok(repo)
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
            && snap.run.current_step_id.as_ref() == Some(&self.step.id)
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
            Scan if self.spec.key == RECORD_STEP => Box::pin(self.record()).await,
            Scan if self.spec.key == "perf_scan"
                && (self.run.config.finding_target > 0 || self.run.config.discovery_passes > 1) =>
                Box::pin(self.discover()).await,
            Scan if self.spec.key == crate::security::PENTEST_STEP => Box::pin(self.pentest()).await,
            Scan if self.spec.key == "security_scan" && self.run.config.security.is_some() => {
                Box::pin(self.security_scan()).await
            }
            Plan | Scan => self.plan_or_scan().await,
            PlanReview => self.one(AgentRole::PlanReviewer, "review-plan",
                "Review the plan or diagnosis against the actual repository. Give a corrected plan and evidence.").await,
            // Boxed: their nested task futures are deep enough to overflow
            // a test thread's stack inline.
            TaskList => Box::pin(self.make_tasks()).await,
            Implement => Box::pin(self.implement()).await,
            TaskReview => Box::pin(self.review_tasks()).await,
            Summary => self.one(AgentRole::Summarizer, "summary",
                "Summarize the implemented changes, validations, risks, and pending items.").await,
            FullReview => {
                let round = if let Some(prior) = self.prior("full-review-round").await? {
                    serde_json::from_value(prior)?
                } else {
                    let latest = self.service.store.run(&self.run.id).await?.current_iteration;
                    let round = latest.saturating_add(1);
                    self.mark("full-review-round", json!(round)).await?;
                    round
                };
                let snap = self.service.store.snapshot(&self.run.id).await?;
                if !self.review_round(round, self.need_gate(&snap)).await? {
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
                    return Box::pin(self.security_triage(round)).await;
                }
                Ok(self.verify(round, &format!("verify-{round}")).await?.then(|| format!("Review round {round} verified.")))
            }
            FixLoop => Box::pin(self.fix_loop()).await,
            FinalSummary => {
                if !Box::pin(self.checklist_settled()).await? {
                    return Ok(None);
                }
                self.final_summary().await
            }
            VerifyGate => Box::pin(self.verify_gate()).await,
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
            return Box::pin(self.verify_checks(false)).await;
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
        // Refill a slot whenever any planner settles, even when the
        // first one is waiting for approval. Restore order on handoff.
        use futures_util::{StreamExt, stream};
        let mut replies = stream::iter(planners.into_iter().enumerate().map(
            |(n, assignment)| async move {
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
                    .heavy(performance && shell);
                // In a Git repo, require an isolated worktree before granting
                // shell/write access so measurements never mutate the live tree.
                if shell && (isolated_cwd.is_some() || self.repo.repos.is_empty()) {
                    call = call.write().isolated(isolated_cwd.as_deref());
                }
                self.call(call).await.map(|reply| (n, reply))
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
        const BUDGET: usize = 60_000;
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let items: Vec<(&str, &str)> = snap
            .steps
            .iter()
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
        stamp_repos(self.service, self.repo).await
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
        let checks = crate::token_opt::context_file(
            final_isolated
                .as_deref()
                .unwrap_or(Path::new(&self.run.cwd)),
            &self.run.id,
            "summary-checklist.json",
            &checks,
            "index",
        )
        .await?;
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
        let prompt = format!(
            "Write a final summary in Markdown, including what was verified, what remains, and any limits. Use these sections: Goal; What changed; Checklist (each check with its status, priority and evidence); Skipped or not relevant (each with who decided and why); Findings and what became of each (fixed, refuted, accepted as a known issue, open); Review (each round's score per lens, labelled as the reviewers' own opinion, and why review stopped as the prior phases say); Measurements (baseline against after, from the measured checks); Open risks (skipped checks, known issues, anything unverified). Report only what the records below show; leave out a section with nothing in it. {perf}\nGoal: {}\nPrior phases:\n{previous}\nChecklist: {checks}\nFindings:\n{}\nMeasured:\n{}\nReview scores:\n{}",
            snap.run.goal.as_deref().unwrap_or(&snap.run.prompt),
            findings,
            json!(measured),
            clip(&json!(snap.run.review_scores).to_string(), 4000),
        ) + &bets
            + &discovery;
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

    async fn load_integration_journal(&self) -> Result<Vec<TaskIntegrationRecord>> {
        Ok(self
            .service
            .store
            .checkpoint(&self.run.id, INTEGRATION_JOURNAL)
            .await?
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default())
    }

    /// OT-06.03: Atomically allocate the next per-run journal sequence number
    /// and append `record` under the run's journal lock so simultaneous
    /// integrations across multiple repositories never overwrite each other.
    async fn append_integration_record(
        &self,
        mut record: TaskIntegrationRecord,
    ) -> Result<TaskIntegrationRecord> {
        let _guard = self.service.journal_locks.lock(&self.run.id).await;
        let mut journal = self.load_integration_journal().await?;
        record.seq = journal.iter().map(|r| r.seq).max().unwrap_or(0) + 1;
        journal.push(record.clone());
        self.service
            .store
            .change(&self.run.id, |snap, out| {
                if self.live(snap) {
                    checkpoint(out, INTEGRATION_JOURNAL, &journal);
                }
                Ok(())
            })
            .await?;
        Ok(record)
    }

    async fn upsert_integration_record(&self, record: TaskIntegrationRecord) -> Result<()> {
        let _guard = self.service.journal_locks.lock(&self.run.id).await;
        let mut journal = self.load_integration_journal().await?;
        if let Some(slot) = journal
            .iter_mut()
            .find(|r| r.seq == record.seq && r.task_id == record.task_id)
        {
            *slot = record;
        } else {
            journal.push(record);
        }
        self.service
            .store
            .change(&self.run.id, |snap, out| {
                if self.live(snap) {
                    checkpoint(out, INTEGRATION_JOURNAL, &journal);
                }
                Ok(())
            })
            .await
    }

    async fn record_semantic_conflict_report(&self, report: SemanticConflictReport) -> Result<()> {
        let _guard = self.service.journal_locks.lock(&self.run.id).await;
        let mut reports: Vec<SemanticConflictReport> = self
            .service
            .store
            .checkpoint(&self.run.id, SEMANTIC_CONFLICTS_KEY)
            .await?
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        reports.push(report);
        self.service
            .store
            .change(&self.run.id, |snap, out| {
                if self.live(snap) {
                    checkpoint(out, SEMANTIC_CONFLICTS_KEY, &reports);
                }
                Ok(())
            })
            .await
    }

    /// OT-06.21: Record scheduler queue wait (time a ready task waited behind
    /// active workers, excluding dependency-blocked intervals).
    async fn record_scheduler_queue_wait(&self, task_id: &Id, queued_ms: u64) -> Result<()> {
        if queued_ms == 0 {
            return Ok(());
        }
        let _guard = self.service.journal_locks.lock(&self.run.id).await;
        let mut queue: crate::insights::SchedulerQueueMetrics = self
            .service
            .store
            .checkpoint(&self.run.id, crate::insights::SCHEDULER_QUEUE_KEY)
            .await?
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        queue.total_queue_wait_ms = queue.total_queue_wait_ms.saturating_add(queued_ms);
        *queue
            .by_step_ms
            .entry(self.step.step_key.clone())
            .or_insert(0) += queued_ms;
        *queue.by_task_ms.entry(task_id.clone()).or_insert(0) += queued_ms;
        self.service
            .store
            .change(&self.run.id, |snap, out| {
                if self.live(snap) {
                    checkpoint(out, crate::insights::SCHEDULER_QUEUE_KEY, &queue);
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

    async fn prior(&self, job: &str) -> Result<Option<Value>> {
        self.service
            .store
            .checkpoint(&self.run.id, &self.key(job))
            .await
    }

    fn question(&self, task_id: Option<&Id>, draft: QuestionDraft) -> ThreadFlowQuestion {
        ThreadFlowQuestion {
            id: new_id(),
            run_id: self.run.id.clone(),
            task_id: task_id.cloned(),
            step_key: Some(self.step.step_key.clone()),
            question: draft.question,
            context: draft.context,
            options: draft.options,
            status: QuestionStatus::Open,
            answer: None,
            answered_by: None,
            blocking: true,
            created_at: Utc::now(),
            answered_at: None,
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
