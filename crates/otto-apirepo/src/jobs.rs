//! Readings in the background. A job belongs to the person who started it,
//! outlives the dialog that showed it and ends in a review. Kept in memory
//! only: a daemon restart forgets it, and nothing was made yet. The reader has
//! a process of its own ([`reader`]); cancelling the job or stopping the daemon
//! ends it at once.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::Utc;
use otto_apispec::{ProgressFn, ReadProgress, ReadStep};
use otto_core::domain::User;
use otto_core::event::Event;
use otto_core::{new_id, Error, Id, Result};
use tokio::sync::{Notify, Semaphore};

use crate::make::Desk;
use crate::plan::{base_url, generate, variables, Naming};
use crate::read::{blocking, docs_file, git_state, Found, Place, Reading};
use crate::spec::{operations, Operation};
use crate::store::Store;
use crate::types::{Job, Review, Stage};
use crate::{reader, update, view, ApiRepoCtx, CUE};

/// Repositories read at the same time; the next one waits.
static READERS: Semaphore = Semaphore::const_new(2);
/// Unfinished readings one person may have.
const MAX_RUNNING: usize = 4;
/// Finished readings kept per person, and for how long.
const MAX_KEPT: usize = 12;
const KEEP: Duration = Duration::from_secs(4 * 60 * 60);

struct Entry {
    owner: Id,
    job: Job,
    place: Place,
    started: Instant,
    ended: Option<Instant>,
    reading: Option<Arc<Reading>>,
    /// Stops the work and the reader's process with it.
    cancel: Arc<Notify>,
    /// Its result is being saved right now.
    applying: bool,
}

impl Entry {
    fn shown(&self, with_review: bool) -> Job {
        let end = self.ended.unwrap_or_else(Instant::now);
        Job {
            elapsed_ms: end.duration_since(self.started).as_millis() as u64,
            review: self.job.review.clone().filter(|_| with_review),
            ..self.job.clone()
        }
    }
}

static JOBS: LazyLock<Mutex<HashMap<Id, Entry>>> = LazyLock::new(Default::default);

fn jobs() -> MutexGuard<'static, HashMap<Id, Entry>> {
    JOBS.lock().unwrap_or_else(|e| e.into_inner())
}

fn missing() -> Error {
    Error::NotFound("this reading is over; start it again".into())
}

/// Start reading `place`. The same folder already being read for the same
/// purpose is that job, not a second one.
pub fn start(
    ctx: Arc<dyn ApiRepoCtx>,
    user: User,
    ws: Id,
    place: Place,
    collection_id: Option<Id>,
) -> Result<Job> {
    let root_path = place.root.to_string_lossy().into_owned();
    let mut all = jobs();
    let mine = |e: &Entry| e.owner == user.id;
    if let Some(e) = all.values().find(|e| {
        mine(e)
            && !e.job.stage.over()
            && e.job.root_path == root_path
            && e.job.collection_id == collection_id
    }) {
        return Ok(e.shown(false));
    }
    if all
        .values()
        .filter(|e| mine(e) && !e.job.stage.over())
        .count()
        >= MAX_RUNNING
    {
        return Err(Error::Conflict(
            "Otto is already reading several repositories; wait for one or cancel it".into(),
        ));
    }
    prune(&mut all, &user.id);
    let id = new_id();
    let entry = Entry {
        owner: user.id.clone(),
        job: Job {
            id: id.clone(),
            workspace_id: ws,
            name: place.name.clone(),
            root_path,
            repo_id: place.repo_id.clone(),
            collection_id,
            stage: Stage::Opening,
            percent: None,
            files_done: 0,
            files_total: 0,
            started_at: Utc::now(),
            elapsed_ms: 0,
            error: None,
            review: None,
        },
        place: place.clone(),
        started: Instant::now(),
        ended: None,
        reading: None,
        cancel: Arc::default(),
        applying: false,
    };
    let job = entry.shown(false);
    let cancel = entry.cancel.clone();
    all.insert(id.clone(), entry);
    drop(all);
    tokio::spawn(async move {
        let result = tokio::select! {
            result = run(&ctx, &id, &user, place) => result,
            () = cancel.notified() => Ok(None),
            () = ctx.stopping() => Ok(None),
        };
        finish(ctx.as_ref(), &id, result);
    });
    Ok(job)
}

fn prune(all: &mut HashMap<Id, Entry>, owner: &Id) {
    let old = |e: &Entry| e.ended.is_some_and(|t| t.elapsed() > KEEP);
    all.retain(|_, e| e.applying || !old(e));
    let mut done: Vec<(Instant, Id)> = all
        .iter()
        .filter(|(_, e)| e.owner == *owner && !e.applying)
        .filter_map(|(id, e)| Some((e.ended?, id.clone())))
        .collect();
    done.sort();
    let extra = done.len().saturating_sub(MAX_KEPT);
    for (_, id) in done.into_iter().take(extra) {
        all.remove(&id);
    }
}

/// Move the job on; `false` when the person cancelled it.
fn stage(ctx: &dyn ApiRepoCtx, id: &Id, to: Stage) -> bool {
    let ws = {
        let mut all = jobs();
        let Some(e) = all.get_mut(id).filter(|e| !e.job.stage.over()) else {
            return false;
        };
        e.job.stage = to;
        e.job.percent = None;
        e.job.workspace_id.clone()
    };
    cue(ctx, &ws, id);
    true
}

/// How much of the files is read; the steps around that have no honest number.
fn percent(p: ReadProgress) -> Option<u8> {
    if p.step != ReadStep::Reading || p.files_total == 0 {
        return None;
    }
    let done = u64::from(p.files_done.min(p.files_total)) * 100;
    u8::try_from(done / u64::from(p.files_total)).ok()
}

/// Note a report of the reader. The page hears of it when the step or the
/// percentage changed, not at every file.
fn moved(ctx: &dyn ApiRepoCtx, id: &Id, p: ReadProgress) {
    let to = match p.step {
        ReadStep::Listing | ReadStep::Reading => Stage::Reading,
        ReadStep::Assembling | ReadStep::Checking => Stage::Checking,
    };
    let ws = {
        let mut all = jobs();
        let Some(e) = all.get_mut(id).filter(|e| !e.job.stage.over()) else {
            return;
        };
        let shown = (e.job.stage, e.job.percent);
        e.job.stage = to;
        e.job.percent = percent(p);
        e.job.files_done = p.files_done.min(p.files_total);
        e.job.files_total = p.files_total;
        if shown == (e.job.stage, e.job.percent) {
            return;
        }
        e.job.workspace_id.clone()
    };
    cue(ctx, &ws, id);
}

fn cue(ctx: &dyn ApiRepoCtx, ws: &Id, id: &Id) {
    ctx.engine().broadcast(Event::resource_updated(CUE, ws, id));
}

/// `None`: cancelled on the way.
async fn run(
    shared: &Arc<dyn ApiRepoCtx>,
    id: &Id,
    user: &User,
    place: Place,
) -> Result<Option<(Reading, Review)>> {
    let ctx = shared.as_ref();
    let _turn = READERS
        .acquire()
        .await
        .map_err(|e| Error::Internal(e.to_string()))?;
    let git = git_state(&place.root).await;
    if !stage(ctx, id, Stage::Docs) {
        return Ok(None);
    }
    let (ws, collection_id) = {
        let all = jobs();
        let Some(e) = all.get(id) else {
            return Ok(None);
        };
        (e.job.workspace_id.clone(), e.job.collection_id.clone())
    };
    let docs = docs_file(ctx, user, &ws, &place).await;
    if !stage(ctx, id, Stage::Reading) {
        return Ok(None);
    }
    let progress: Arc<ProgressFn> = {
        let (ctx, id) = (shared.clone(), id.clone());
        Arc::new(move |p| moved(ctx.as_ref(), &id, p))
    };
    let Found {
        spec,
        sources,
        report,
    } = reader::repo(&place.root, docs, progress).await?;
    let reading = Reading {
        spec,
        sources,
        report,
        git,
    };
    if !stage(ctx, id, Stage::Checking) {
        return Ok(None);
    }
    let changes = match &collection_id {
        None => None,
        Some(c) => {
            let desk = Desk::open(ctx, user).await?;
            let store = Store::new(ctx.pool());
            let source = store.get(c).await?;
            let records = store.operations(c).await?;
            Some(update::preview(&desk, &source, records, &reading).await?)
        }
    };
    let name = place.name.clone();
    let (reading, mut review) = blocking(move || {
        let review = review(&reading, &name);
        (reading, review)
    })
    .await?;
    review.changes = changes;
    Ok(Some((reading, review)))
}

/// What the person looks at before anything is made.
fn review(reading: &Reading, name: &str) -> Review {
    let names = Naming::new(name);
    let mut rows = Vec::new();
    let mut made = Vec::new();
    for Operation { key, .. } in operations(&reading.spec) {
        let source = reading.sources.get(&key).cloned().unwrap_or_default();
        if let Some(g) = generate(&reading.spec, &key, &names) {
            rows.push(view::row(
                &reading.spec,
                &key,
                &source,
                g.name.clone(),
                None,
            ));
            made.push(g);
        }
    }
    Review {
        branch: reading.git.branch.clone(),
        commit: reading.git.commit.clone(),
        dirty: reading.git.dirty,
        report: reading.report.clone(),
        counts: view::counts(rows.iter().map(|r| &r.source)),
        operations: rows,
        variables: variables(&names, &base_url(&reading.spec), made.iter()),
        changes: None,
    }
}

fn finish(ctx: &dyn ApiRepoCtx, id: &Id, result: Result<Option<(Reading, Review)>>) {
    let ws = {
        let mut all = jobs();
        let Some(e) = all.get_mut(id).filter(|e| !e.job.stage.over()) else {
            return;
        };
        e.ended = Some(Instant::now());
        e.job.percent = None;
        match result {
            Ok(Some((reading, review))) => {
                e.reading = Some(Arc::new(reading));
                e.job.review = Some(review);
                e.job.stage = Stage::Ready;
            }
            Ok(None) => e.job.stage = Stage::Cancelled,
            Err(err) => {
                e.job.stage = Stage::Failed;
                e.job.error = Some(err.public_message());
            }
        }
        e.job.workspace_id.clone()
    };
    cue(ctx, &ws, id);
}

/// The person's readings, newest first, without their reviews.
pub fn list(user: &User) -> Vec<Job> {
    let mut out: Vec<Job> = jobs()
        .values()
        .filter(|e| e.owner == user.id && e.job.stage != Stage::Cancelled)
        .map(|e| e.shown(false))
        .collect();
    out.sort_by_key(|job| std::cmp::Reverse(job.started_at));
    out
}

pub fn get(user: &User, id: &Id) -> Result<Job> {
    jobs()
        .get(id)
        .filter(|e| e.owner == user.id)
        .map(|e| e.shown(true))
        .ok_or_else(missing)
}

/// Cancel a running reading, or forget a finished one.
pub fn dismiss(user: &User, id: &Id) -> Result<()> {
    let mut all = jobs();
    let e = all
        .get_mut(id)
        .filter(|e| e.owner == user.id)
        .ok_or_else(missing)?;
    if e.applying {
        return Err(Error::Conflict("the collection is being saved".into()));
    }
    e.cancel.notify_one();
    all.remove(id);
    Ok(())
}

/// A ready reading, held for saving so a second click cannot save it twice.
pub struct Held {
    id: Id,
    pub job: Job,
    pub place: Place,
    pub reading: Arc<Reading>,
    done: bool,
}

impl Held {
    /// It was saved: the reading is over.
    pub fn done(mut self) {
        self.done = true;
        jobs().remove(&self.id);
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if !self.done {
            if let Some(e) = jobs().get_mut(&self.id) {
                e.applying = false;
            }
        }
    }
}

pub fn hold(user: &User, id: &Id) -> Result<Held> {
    let mut all = jobs();
    let e = all
        .get_mut(id)
        .filter(|e| e.owner == user.id)
        .ok_or_else(missing)?;
    if e.applying {
        return Err(Error::Conflict("this is already being saved".into()));
    }
    let reading = e
        .reading
        .clone()
        .ok_or_else(|| Error::Conflict("the reading is not ready".into()))?;
    e.applying = true;
    Ok(Held {
        id: id.clone(),
        job: e.shown(false),
        place: e.place.clone(),
        reading,
        done: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_percentage_is_shown_only_while_files_are_read() {
        let at = |files_done, files_total, step| {
            percent(ReadProgress {
                files_done,
                files_total,
                step,
            })
        };
        assert_eq!(at(0, 0, ReadStep::Listing), None);
        assert_eq!(at(0, 0, ReadStep::Reading), None);
        assert_eq!(at(1, 3, ReadStep::Reading), Some(33));
        // Files read that do not count as source never push it past the end.
        assert_eq!(at(9, 3, ReadStep::Reading), Some(100));
        assert_eq!(at(3, 3, ReadStep::Assembling), None);
        assert_eq!(at(3, 3, ReadStep::Checking), None);
    }
}
