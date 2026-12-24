//! What need not wait until everything is built. In a run over several
//! repositories, the command checks of one whose tasks are all done are run
//! while the others are still built. Verify keeps what is still true. The
//! review lenses read each repository as soon as it is written, and what they
//! find is fixed before Build ends. The Review step reads only what is new.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::Utc;
use futures_util::future::{BoxFuture, join_all};
use otto_core::event::Event;
use otto_core::{Error, Id, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{Mutex, Notify, watch};

use super::check_runner::ran_tree_key;
use super::old_errors::OLD_ERRORS;
use super::verify::{Scope, otto_runs};
use super::{Stage, at, join_stamp, split_stamp};
use crate::service::checkpoint;
use crate::token_opt::{clip, delta_review, diff_stat, stat_in, tree};
use crate::types::*;

/// The checkpoint holding the trees check `id` was verified on during Build;
/// null once Verify looked at it.
pub(super) fn early_key(id: &str) -> String {
    format!("early-check-{id}")
}

/// How often the checks look whether a repository's review is over.
const LOOK: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 1_000 });

/// The jobs that judge what the lenses found during Build.
pub(super) const JUDGES: &str = "early-verify-";

/// What the lenses read of one repository during Build.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Reviewed {
    /// The built tasks whose work was read.
    covered: BTreeSet<String>,
    /// The review that is not over yet.
    open: Option<Open>,
    /// What was known when the lenses first read it, while more was still
    /// being looked up.
    facts: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Open {
    round: u32,
    /// The repository's tree it reads.
    tree: String,
    tasks: BTreeSet<String>,
    /// What the lenses found, once all of them reported.
    found: Option<Vec<Id>>,
    fix: Option<Id>,
}

/// Whether a repository's review may start or go on.
enum Due {
    Now,
    /// Only a plan change that waits for the lead holds it up.
    Held,
    /// The run waits for a person.
    Paused,
    Stopped,
    No,
}

fn reviewed_key(rel: &str) -> String {
    format!("early-review:{rel}")
}

/// The checkpoint naming the repositories that review round `round` read
/// during Build. A round of the Review step has none.
fn round_key(round: u32) -> String {
    format!("review:{round}:early")
}

fn finished(task: &ThreadFlowTask) -> bool {
    matches!(task.status, TaskStatus::Done | TaskStatus::Skipped)
}

/// One state of a task's work: a task that is built again is read again.
fn work_of(task: &ThreadFlowTask) -> String {
    format!("{}:{}", task.id, task.fix_attempts)
}

/// The task only makes a mockup: no lens reads it and no review waits for it.
pub(super) fn mockup(task: &ThreadFlowTask) -> bool {
    let named = |text: &str| text.to_lowercase().contains("mockup");
    !task.owned_files.is_empty()
        && task.owned_files.iter().all(|f| {
            match Path::new(f).extension().and_then(|e| e.to_str()) {
                None | Some("js") => named(f),
                Some("html" | "css" | "svg" | "png" | "jpg" | "jpeg" | "webp") => {
                    named(f) || named(&task.title)
                }
                Some(_) => false,
            }
        })
}

/// The task fixes what a review found in repository `rel`: it owns all of it.
/// A planned task that takes up a scan's finding owns only its files.
pub(super) fn fixes_review(snap: &FlowRunSnapshot, task: &ThreadFlowTask, rel: &str) -> bool {
    task.owned_files.iter().any(|f| f == "." || f == rel)
        && (snap.findings.iter()).any(|f| f.assigned_task_id.as_ref() == Some(&task.id))
}

/// Its last result, if any, is only its own task's.
fn unverified(c: &ThreadFlowCheck) -> bool {
    match c.status {
        CheckStatus::Pending => true,
        CheckStatus::Passed | CheckStatus::Failed => {
            c.evidence.last().is_some_and(|e| e.round == 0)
        }
        _ => false,
    }
}

impl Stage<'_> {
    /// Drive `tasks` and, beside them, verify what they finished. A task
    /// that ends tells `ended`.
    pub(super) async fn beside_build(
        &self,
        ended: &Notify,
        tasks: impl Future<Output = Result<bool>>,
    ) -> Result<bool> {
        if !self.repo.multi()
            || !self.tracks_runs()
            || !self.run.config.checks_run_by_daemon
            || self.service.check_host().is_none()
        {
            return tasks.await;
        }
        let over = AtomicBool::new(false);
        let tasks = async {
            let out = tasks.await;
            over.store(true, Ordering::Release);
            ended.notify_one();
            out
        };
        let checks = async {
            let mut tried = HashSet::new();
            while !over.load(Ordering::Acquire) {
                let round = async {
                    let read = self.being_reviewed().await?;
                    let found = otto_core::heap(|| self.early_round(&mut tried, &read)).await?;
                    Ok::<_, Error>((found, read))
                };
                match round.await {
                    Ok((true, _)) => continue,
                    // Its review ends without a word here: look again.
                    Ok((false, read)) if !read.is_empty() => {
                        tokio::select! {
                            () = ended.notified() => {}
                            _ = self.cancel.sleep(LOOK) => {}
                        }
                        continue;
                    }
                    Ok((false, _)) => {}
                    // Verify runs them all the same.
                    Err(error) => {
                        tracing::warn!(run_id = %self.run.id, %error, "checking finished repositories during Build");
                    }
                }
                ended.notified().await;
            }
        };
        tokio::join!(tasks, checks).0
    }

    /// Verify the checks whose repositories are finished; false when there is
    /// none. Each is `tried` once: what Otto cannot decide waits for Verify.
    /// `read`: the repositories whose review is not over. What it finds is
    /// fixed first, so that a suite does not run on code about to change.
    async fn early_round(&self, tried: &mut HashSet<Id>, read: &BTreeSet<String>) -> Result<bool> {
        let ready: Vec<ThreadFlowCheck> = (self.service.store)
            .change(&self.run.id, |snap, _| {
                if !self.live(snap) || snap.run.status != RunStatus::Running {
                    return Ok(Vec::new());
                }
                // What the lead may still change is not verified yet.
                let Some(held) = self.repos_held(&snap.run) else {
                    return Ok(Vec::new());
                };
                let mut busy = BTreeSet::new();
                for task in snap.tasks.iter().filter(|t| !finished(t)) {
                    let Some((rel, _)) = self.repo.holding(&task.owned_files) else {
                        return Ok(Vec::new());
                    };
                    busy.insert(rel.to_string());
                }
                // With nothing left to build, Verify is next.
                if busy.is_empty() {
                    return Ok(Vec::new());
                }
                busy.extend(held);
                busy.extend(read.iter().cloned());
                let now = Utc::now();
                let mut ready = Vec::new();
                for c in &mut snap.checks {
                    if tried.contains(&c.id)
                        || !otto_runs(c)
                        || c.source == OLD_ERRORS
                        || !unverified(c)
                        || (snap.tasks.iter())
                            .any(|t| c.task_ids.contains(&t.id) && t.status != TaskStatus::Done)
                        || self
                            .check_repos(c, &snap.tasks)
                            .is_none_or(|on| !on.is_disjoint(&busy))
                    {
                        continue;
                    }
                    c.status = CheckStatus::Pending;
                    c.updated_at = now;
                    ready.push(c.clone());
                }
                Ok(ready)
            })
            .await?;
        if ready.is_empty() {
            return Ok(false);
        }
        tried.extend(ready.iter().map(|c| c.id.clone()));
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let scope = Scope::early(&ready)?;
        otto_core::heap(|| self.verify_round(&scope, ready, &snap)).await
    }

    /// The repositories the result of check `c` depends on: those of its
    /// tasks and those its command names. `None` when that is not known.
    pub(super) fn check_repos(
        &self,
        c: &ThreadFlowCheck,
        tasks: &[ThreadFlowTask],
    ) -> Option<BTreeSet<String>> {
        let command = c.command.as_deref().unwrap_or_default();
        // A name inside another word only makes it wait for that one too.
        let mut on: BTreeSet<String> = (self.repo.repos.keys())
            .filter(|rel| command.contains(rel.as_str()))
            .cloned()
            .collect();
        if on.is_empty() {
            return None;
        }
        for task in tasks.iter().filter(|t| c.task_ids.contains(&t.id)) {
            on.insert(self.repo.holding(&task.owned_files)?.0.to_string());
        }
        Some(on)
    }

    /// At the start of Verify: a result from Build stands when nothing in the
    /// check's repositories changed since. Any other check starts again, and
    /// what it spent then does not count.
    pub(super) async fn settle_early(&self) -> Result<()> {
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let mut early: HashMap<Id, Value> = HashMap::new();
        for c in &snap.checks {
            let key = early_key(&c.id);
            if let Some(then) = self.service.store.checkpoint(&self.run.id, &key).await?
                && !then.is_null()
            {
                early.insert(c.id.clone(), then);
            }
        }
        let now = match early.is_empty() {
            true => HashMap::new(),
            false => split_stamp(&self.stamp().await?.unwrap_or_default())
                .into_iter()
                .collect(),
        };
        (self.service.store)
            .change(&self.run.id, |snap, out| {
                if !self.live(snap) {
                    return Ok(());
                }
                for c in snap.checks.iter_mut().filter(|c| {
                    c.kind != CheckKind::Human
                        && matches!(c.status, CheckStatus::Passed | CheckStatus::Failed)
                }) {
                    let then = early.get(&c.id).and_then(Value::as_str);
                    let stands = then.is_some_and(|then| {
                        let then = split_stamp(then);
                        (self.check_repos(c, &snap.tasks))
                            .is_some_and(|on| on.iter().all(|rel| then.get(rel) == now.get(rel)))
                    });
                    if stands {
                        if c.status == CheckStatus::Passed {
                            checkpoint(out, &self.key(&ran_tree_key(&c.id)), then);
                        }
                    } else if then.is_some() || unverified(c) {
                        // A pass or failure of a task's own verification is not
                        // final: the integrated tree is verified again.
                        if then.is_some() {
                            c.rounds_allowed += 1;
                        }
                        c.status = CheckStatus::Pending;
                        c.updated_at = Utc::now();
                    }
                }
                for id in early.keys() {
                    checkpoint(out, &early_key(id), json!(null));
                }
                Ok(())
            })
            .await
    }

    /// Whether the lenses read each repository as soon as it is built: a
    /// Review step is still to come, and it would not wait for a build gate.
    pub(super) fn reviews_early(&self, snap: &FlowRunSnapshot) -> bool {
        let config = &self.run.config;
        if self.spec.kind != StepKind::Implement
            || self.repo.repos.is_empty()
            || config.read_only
            || config.security.is_some()
            || config.review_lenses.is_empty()
            || self.measures_bets()
            || self.need_gate(snap)
        {
            return false;
        }
        let reviews = self.later(snap, StepKind::FullReview);
        match reviews.is_empty() {
            false => reviews.iter().any(|s| *s != StepStatus::Skipped),
            // The fix loop reviews by itself then.
            true => (self.later(snap, StepKind::FixLoop).iter()).any(|s| *s != StepStatus::Skipped),
        }
    }

    /// How the enabled steps of `kind` after this one stand.
    fn later(&self, snap: &FlowRunSnapshot, kind: StepKind) -> Vec<StepStatus> {
        (self.run.config.steps.iter().zip(&snap.steps))
            .skip(self.step.step_order + 1)
            .filter(|(spec, _)| spec.enabled && spec.kind == kind)
            .map(|(_, row)| row.status)
            .collect()
    }

    /// `task` is the only one of its repository, and the lenses read that
    /// repository right after it: a review of the task alone adds nothing.
    pub(super) async fn read_as_a_whole(&self, task: &ThreadFlowTask) -> Result<bool> {
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let Some((rel, _)) = self.repo.holding(&task.owned_files) else {
            return Ok(false);
        };
        Ok(self.reviews_early(&snap)
            && self.run.config.depth != FlowDepth::Quick
            && !mockup(task)
            && !(snap.tasks.iter())
                .any(|t| t.id != task.id && t.status != TaskStatus::Skipped && self.counts(rel, t)))
    }

    /// Whether the review of repository `rel` waits for `task`. One that
    /// no single repository holds may write into this one too.
    fn counts(&self, rel: &str, task: &ThreadFlowTask) -> bool {
        !mockup(task) && (self.repo.holding(&task.owned_files)).is_none_or(|(at, _)| at == rel)
    }

    /// Only mockups were made in repository `rel`.
    pub(super) fn only_mockups(&self, rel: &str, snap: &FlowRunSnapshot) -> bool {
        let mut own = (snap.tasks.iter())
            .filter(|t| t.status == TaskStatus::Done)
            .filter(|t| (self.repo.holding(&t.owned_files)).is_none_or(|(at, _)| at == rel))
            .peekable();
        own.peek().is_some() && own.all(mockup)
    }

    /// The repositories that review round `round` read during Build.
    pub(super) async fn read_early(&self, round: u32) -> Result<Vec<String>> {
        let saved = (self.service.store)
            .checkpoint(&self.run.id, &round_key(round))
            .await?;
        Ok(saved
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default())
    }

    async fn reviewed(&self, rel: &str) -> Result<Reviewed> {
        let saved = (self.service.store)
            .checkpoint(&self.run.id, &reviewed_key(rel))
            .await?;
        Ok(saved
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default())
    }

    /// The facts that came after the lenses began to read during Build.
    pub(super) async fn late_facts(&self) -> Result<Vec<String>> {
        let mut late: Vec<String> = Vec::new();
        for rel in self.repo.repos.keys() {
            if let Some(known) = self.reviewed(rel).await?.facts {
                let since = self.facts_since(&known).await?;
                late.extend(
                    since
                        .into_iter()
                        .filter(|f| !late.contains(f))
                        .collect::<Vec<_>>(),
                );
            }
        }
        Ok(late)
    }

    /// The fixes that go on with their repository's review, not as tasks.
    pub(super) async fn early_fixes(&self) -> Result<Vec<Id>> {
        let mut fixes = Vec::new();
        for rel in self.repo.repos.keys() {
            fixes.extend(self.reviewed(rel).await?.open.and_then(|open| open.fix));
        }
        Ok(fixes)
    }

    /// Drive `build` and, beside it, the review of each repository that is
    /// finished. It ends when what the reviews found is fixed.
    pub(super) async fn beside_reviews(
        &self,
        build: impl Future<Output = Result<bool>>,
    ) -> Result<bool> {
        let snap = self.service.store.snapshot(&self.run.id).await?;
        if !self.reviews_early(&snap) {
            return build.await;
        }
        let (over, ended) = watch::channel(None);
        let turns = &Mutex::new(());
        let build = async {
            let out = build.await;
            over.send_replace(Some(matches!(out, Ok(true))));
            out
        };
        let mut reviews = Vec::new();
        for rel in self.repo.repos.keys() {
            let ended = ended.clone();
            // Named as a box: it nests too deep for the compiler otherwise.
            let review: BoxFuture<'_, Result<bool>> =
                otto_core::heap(move || self.reviews_of(rel, turns, ended));
            reviews.push(review);
        }
        let (built, reviewed) = tokio::join!(build, join_all(reviews));
        let mut all = built?;
        for out in reviewed {
            all &= out?;
        }
        Ok(all)
    }

    /// Review repository `rel` each time its tasks are all built. `ended`
    /// says how the build ended: after a failure or a stop nothing starts.
    async fn reviews_of(
        &self,
        rel: &str,
        turns: &Mutex<()>,
        mut ended: watch::Receiver<Option<bool>>,
    ) -> Result<bool> {
        let mut events = self.service.store.subscribe();
        let mut listens = true;
        loop {
            // Read first: what the last task did is seen below.
            let over = *ended.borrow_and_update();
            if over == Some(false) {
                return Ok(true);
            }
            match self.due(rel, over.is_some()).await? {
                Due::Stopped => return Ok(false),
                Due::Now => {
                    let done = otto_core::heap(|| self.deep_review(rel, turns, &ended)).await?;
                    // One that a request holds goes on once that is decided.
                    if done == Some(false) {
                        return Ok(false);
                    }
                    continue;
                }
                // The lead decides first, and Build goes on from there.
                Due::Held if over.is_some() => return Ok(false),
                Due::Paused if over.is_some() => {
                    if self.when_runnable().await?.is_none() {
                        return Ok(false);
                    }
                    continue;
                }
                Due::No if over.is_some() => return Ok(true),
                Due::Held | Due::Paused | Due::No => {}
            }
            loop {
                tokio::select! {
                    () = self.cancel.cancelled() => return Ok(false),
                    _ = ended.changed() => break,
                    event = events.recv(), if listens => match event {
                        Ok(Event::ThreadFlowUpdated { run_id, kind, .. })
                            if run_id == self.run.id && (kind == "run" || kind == "task") =>
                        {
                            break;
                        }
                        Err(RecvError::Lagged(_)) => break,
                        Err(RecvError::Closed) => listens = false,
                        Ok(_) => {}
                    }
                }
            }
        }
    }

    /// Whether an open request holds up the review of repository `rel`: one
    /// that is about it, or, with the build `over`, any, which is applied next.
    fn held_up(&self, run: &ThreadFlowRun, rel: &str, over: bool) -> bool {
        (over && super::plan_change::open(run))
            || self.repos_held(run).is_none_or(|held| held.contains(rel))
    }

    async fn due(&self, rel: &str, over: bool) -> Result<Due> {
        let state = self.reviewed(rel).await?;
        let snap = self.service.store.snapshot(&self.run.id).await?;
        if !self.live(&snap) {
            return Ok(Due::Stopped);
        }
        let fix = state.open.as_ref().and_then(|open| open.fix.as_ref());
        let built = (snap.tasks.iter())
            .filter(|t| fix != Some(&t.id) && self.counts(rel, t))
            .all(finished);
        let new = !self.built(rel, &snap, &state).is_empty();
        Ok(if !built || (state.open.is_none() && !new) {
            Due::No
        } else if snap.run.status != RunStatus::Running {
            Due::Paused
        } else if self.held_up(&snap.run, rel, over) {
            Due::Held
        } else {
            Due::Now
        })
    }

    /// The repositories with finished work that a review still has to read, or
    /// is reading now.
    async fn being_reviewed(&self) -> Result<BTreeSet<String>> {
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let mut read = BTreeSet::new();
        if self.reviews_early(&snap) {
            for rel in self.repo.repos.keys() {
                let state = self.reviewed(rel).await?;
                if state.open.is_some() || !self.built(rel, &snap, &state).is_empty() {
                    read.insert(rel.clone());
                }
            }
        }
        Ok(read)
    }

    /// The finished work in repository `rel` that no review covers yet.
    fn built(&self, rel: &str, snap: &FlowRunSnapshot, state: &Reviewed) -> BTreeSet<String> {
        (snap.tasks.iter())
            .filter(|t| t.status == TaskStatus::Done && self.counts(rel, t))
            .filter(|t| !fixes_review(snap, t, rel))
            .map(work_of)
            .filter(|work| !state.covered.contains(work))
            .collect()
    }

    /// Have the lenses read repository `rel`, the skeptic judge what they
    /// found, and one task fix it. Each part is kept, so a stopped run goes
    /// on where it was. `false` = the run stopped, or the build `ended` without
    /// its tasks; `None` = the lead decides first.
    async fn deep_review(
        &self,
        rel: &str,
        turns: &Mutex<()>,
        ended: &watch::Receiver<Option<bool>>,
    ) -> Result<Option<bool>> {
        let broke = || *ended.borrow() == Some(false);
        let Some(open) = self.begin_review(rel, turns).await? else {
            return Ok(Some(true));
        };
        // Without a verification step, blocker and major claims are fixed
        // unverified, as the Review step does.
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let judges = self.later(&snap, StepKind::VerifyFindings);
        let unverified = !judges.is_empty() && judges.iter().all(|s| *s == StepStatus::Skipped);
        if open.fix.is_none() {
            let read = async {
                Ok(self.read_lenses(rel, &open, turns).await?
                    && !broke()
                    && (unverified || self.judge_found(rel, open.round).await?))
            };
            let read: Result<bool> = read.await;
            match read {
                Ok(true) => {}
                Ok(false) => return Ok(Some(false)),
                // The Review step reads what was not read here.
                Err(error) => {
                    tracing::warn!(run_id = %self.run.id, rel, %error, "reviewing a finished repository during Build");
                    return self.close_review(rel).await.map(Some);
                }
            }
        }
        let run = self.service.store.run(&self.run.id).await?;
        if broke() {
            return Ok(Some(false));
        }
        if self.held_up(&run, rel, ended.borrow().is_some()) {
            return Ok(None);
        }
        if let Some(fix) = self.fix_found(rel, unverified).await? {
            let fixed = self.when_runnable().await?.is_some()
                && otto_core::heap(|| self.run_task(&fix, true, false)).await?
                && self.record_fixed(open.round).await?;
            if !fixed {
                return Ok(Some(false));
            }
        }
        self.close_review(rel).await.map(Some)
    }

    /// The review of repository `rel` that is open, or a new one. `None`
    /// when nothing in it changed since the last one, or the run stopped.
    async fn begin_review(&self, rel: &str, turns: &Mutex<()>) -> Result<Option<Open>> {
        // Repositories that are finished together share a round.
        let _turn = turns.lock().await;
        let mut state = self.reviewed(rel).await?;
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let tasks = self.built(rel, &snap, &state);
        let Some(repo) = self.repo.repos.get(rel) else {
            return Ok(None);
        };
        let now = {
            let _integrate = self.service.integrate(&repo.root).await;
            tree(Path::new(&repo.root)).await?
        };
        if let Some(open) = &state.open
            && (open.found.is_some() || open.tasks == tasks)
        {
            return Ok(Some(open.clone()));
        }
        let mut round = snap.run.current_iteration;
        let last = self.last_reviewed(round.saturating_add(1)).await?;
        if last.get(rel).unwrap_or(&repo.baseline) == &now {
            state.covered.extend(tasks);
            state.open = None;
            self.keep_review(rel, &state).await?;
            return Ok(None);
        }
        let mut together = self.read_early(round).await?;
        if together.is_empty() || together.iter().any(|r| r == rel) {
            round = round.saturating_add(1);
            together.clear();
        }
        together.push(rel.to_string());
        if state.facts.is_none() {
            state.facts = self.facts_so_far().await?;
        }
        let open = Open {
            round,
            tree: now,
            tasks,
            ..Open::default()
        };
        state.open = Some(open.clone());
        let begun = (self.service.store)
            .change(&self.run.id, |snap, out| {
                if !self.live(snap) {
                    return Ok(false);
                }
                snap.run.current_iteration = round;
                if let Some(step) = snap.steps.iter_mut().find(|s| s.id == self.step.id) {
                    step.iteration = round;
                }
                checkpoint(out, &round_key(round), &together);
                checkpoint(out, &reviewed_key(rel), &state);
                Ok(true)
            })
            .await?;
        Ok(begun.then_some(open))
    }

    async fn keep_review(&self, rel: &str, state: &Reviewed) -> Result<bool> {
        (self.service.store)
            .change(&self.run.id, |snap, out| {
                let live = self.live(snap);
                if live {
                    checkpoint(out, &reviewed_key(rel), state);
                }
                Ok(live)
            })
            .await
    }

    /// The open review of repository `rel` is over.
    async fn close_review(&self, rel: &str) -> Result<bool> {
        let mut state = self.reviewed(rel).await?;
        if let Some(open) = state.open.take() {
            state.covered.extend(open.tasks);
        }
        self.keep_review(rel, &state).await
    }

    /// What the jobs of this repository's review are told apart by.
    fn job_suffix(&self, rel: &str) -> String {
        match self.repo.multi() {
            true => format!("-{rel}"),
            false => String::new(),
        }
    }

    /// Have every lens read what `open` is about and record what they found.
    async fn read_lenses(&self, rel: &str, open: &Open, turns: &Mutex<()>) -> Result<bool> {
        let Some(repo) = self.repo.repos.get(rel).filter(|_| open.found.is_none()) else {
            return Ok(true);
        };
        let (round, now) = (open.round, open.tree.as_str());
        let folder = at(Path::new(&self.run.cwd), rel);
        let mut scope = match self.repo.multi() {
            true => format!(
                "Review repository {rel} only: its tasks are finished, others of this run may still be built. Every path you return starts with {rel}/."
            ),
            false => "Review the change to this repository: its tasks are finished.".to_string(),
        };
        let last = self.last_reviewed(round).await?;
        let (again, mut saved) = (last.contains_key(rel), 0);
        if let Some(prior) = last.get(rel) {
            let (part, spared) = delta_review(&folder, prior, now, &repo.baseline).await?;
            saved = spared;
            scope.push_str(" It was reviewed before: look at what changed since (paths below are inside the repository).\n");
            scope.push_str(&part);
        } else {
            use std::fmt::Write as _;
            let stat = diff_stat(&folder, &repo.baseline, now).await?;
            let _ = write!(
                scope,
                " The change is `git diff {} {now}` there. Its files (git diff --stat):\n{}",
                repo.baseline,
                stat_in(rel, &stat)
            );
            let earlier = self.prior_summaries().await?;
            if !earlier.trim().is_empty() {
                scope.push_str("\nEarlier flow phases:\n");
                scope.push_str(clip(&earlier, 8_000));
            }
        }
        let snap = self.service.store.snapshot(&self.run.id).await?;
        let inside = |t: &ThreadFlowTask| {
            (self.repo.holding(&t.owned_files)).is_some_and(|(held, _)| held == rel)
        };
        if snap.tasks.iter().any(|t| mockup(t) && inside(t)) {
            scope.push_str("\nLeave the mockups in it out.");
        }
        let reports: Vec<_> = (snap.tasks.iter())
            .filter(|t| open.tasks.contains(&work_of(t)))
            .filter_map(|t| {
                let report = clip(t.review_notes.as_deref()?.trim(), 3_000);
                (!report.is_empty()).then(|| json!({"task": t.title, "report": report}))
            })
            .collect();
        if !reports.is_empty() {
            use std::fmt::Write as _;
            let _ = write!(
                scope,
                "\nWhat its builders reported: {}\nAnswer each open point in it that falls under your lens: one that needs a fix is a finding; for any other, say in the summary why it is accepted or outside.",
                clip(&json!(reports).to_string(), 24_000)
            );
        }
        let lenses = self.run.config.review_lenses.clone();
        let read = lenses.len() as u64;
        let suffix = self.job_suffix(rel);
        let Some(receipts) = self
            .ask_lenses(round, &suffix, &scope, lenses, again)
            .await?
        else {
            return Ok(false);
        };
        // The round's trees are one stamp, written by one at a time.
        let _turn = turns.lock().await;
        let tree_key = format!("review:{round}:tree");
        let mut trees = match self
            .service
            .store
            .checkpoint(&self.run.id, &tree_key)
            .await?
        {
            Some(Value::String(stamp)) => split_stamp(&stamp),
            _ => Default::default(),
        };
        trees.insert(rel.to_string(), now.to_string());
        let stamp = join_stamp(trees.iter().map(|(r, t)| (r.as_str(), t.as_str())));
        let mut state = self.reviewed(rel).await?;
        (self.service.store)
            .change(&self.run.id, |snap, out| {
                if !self.live(snap) {
                    return Ok(false);
                }
                let found = super::review::record_lenses(snap, round, receipts, true)?;
                if let Some(open) = &mut state.open {
                    open.found = Some(found);
                }
                let m = &mut snap.run.metrics;
                m.tokens_saved_estimate =
                    (m.tokens_saved_estimate).saturating_add(saved.saturating_mul(read));
                checkpoint(out, &tree_key, &stamp);
                checkpoint(out, &reviewed_key(rel), &state);
                Ok(true)
            })
            .await
    }

    /// Have the skeptic judge what the lenses found in repository `rel`.
    /// What a verdict reopened is judged right after, once.
    async fn judge_found(&self, rel: &str, round: u32) -> Result<bool> {
        let found = (self.reviewed(rel).await?.open)
            .and_then(|open| open.found)
            .unwrap_or_default();
        let job = format!("{JUDGES}{round}{}", self.job_suffix(rel));
        for _ in 0..2 {
            let snap = self.service.store.snapshot(&self.run.id).await?;
            let claims: Vec<_> = (snap.findings.into_iter())
                .filter(|f| found.contains(&f.id) && f.duplicate_of.is_none())
                .filter(|f| f.status == FindingStatus::Unverified)
                .collect();
            match self.judge_claims(round, &job, claims).await? {
                None => return Ok(false),
                Some(true) => {}
                Some(false) => break,
            }
        }
        Ok(true)
    }

    /// The one task that fixes what the open review of `rel` confirmed;
    /// `None` when there is nothing to fix.
    async fn fix_found(&self, rel: &str, unverified: bool) -> Result<Option<Id>> {
        let mut state = self.reviewed(rel).await?;
        let Some(open) = &mut state.open else {
            return Ok(None);
        };
        if open.fix.is_some() || self.run.config.review_fix_iterations == 0 {
            return Ok(open.fix.clone());
        }
        let found = open.found.clone().unwrap_or_default();
        let known = self.settled().await?;
        (self.service.store)
            .change(&self.run.id, |snap, out| {
                if !self.live(snap) {
                    return Ok(None);
                }
                let fixable: Vec<usize> = (snap.findings.iter().enumerate())
                    .filter(|(_, f)| found.contains(&f.id))
                    .filter(|(_, f)| super::review::fixable(f, unverified, &known))
                    .map(|(index, _)| index)
                    .collect();
                if fixable.is_empty() {
                    return Ok(None);
                }
                let owner = match rel {
                    "" => ".",
                    rel => rel,
                };
                let fix = self.fix_task(snap, out, owner, &fixable);
                if let Some(open) = &mut state.open {
                    open.fix = Some(fix.clone());
                }
                checkpoint(out, &reviewed_key(rel), &state);
                Ok(Some(fix))
            })
            .await
    }
}
