//! Managed summarizer lifecycle. The session is published before waiting for its
//! result, and its PTY is released even when publication, cancellation or the
//! absolute deadline ends the attempt.

use std::{future::Future, path::PathBuf, time::Duration};
use tokio::{sync::oneshot, time::Instant};

pub const DEADLINE_EXCEEDED: &str = "summarizer absolute deadline exceeded";

/// Largest summarizer brief pasted into the terminal as is; longer ones go
/// through [`Attempt::instructions_path`].
pub use crate::handoff::PASTE_INLINE_MAX;

pub struct Attempt {
    dir: Option<tempfile::TempDir>,
    path: PathBuf,
    pub provider: String,
    pub meta: serde_json::Value,
}

impl Attempt {
    pub fn new(provider: &str, model: &str) -> Result<Self, String> {
        let dir = tempfile::Builder::new()
            .prefix("otto-summary-")
            .tempdir()
            .map_err(|e| e.to_string())?;
        let path = dir.path().to_path_buf();
        let provider = provider.trim();
        if provider.is_empty() {
            return Err("summarizer provider is not configured".into());
        }
        // Confined + no project settings, like every reviewer (see
        // `session::review_session_meta`): it runs in the same checkout.
        let mut meta = serde_json::json!({
            "source": "review_summarizer",
            "read_only": true,
            "project_settings": false,
        });
        if !model.trim().is_empty() {
            meta["model"] = model.trim().into();
        }
        Ok(Self {
            dir: Some(dir),
            path,
            provider: provider.into(),
            meta,
        })
    }
    /// Disarm `TempDir` drop-cleanup so a daemon restart does not delete the
    /// directory while a detached held summarizer CLI is still writing to it.
    /// Call [`Self::cleanup`] once the attempt finishes in this process.
    pub fn persist_for_restart(&mut self) {
        if let Some(dir) = self.dir.take() {
            let _ = dir.keep();
        }
    }
    /// Remove a directory previously kept via [`Self::persist_for_restart`].
    #[allow(clippy::disallowed_methods)]
    pub fn cleanup(&self) {
        if self.dir.is_none() {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
    pub fn result_path(&self) -> PathBuf {
        self.path.join("result.json")
    }
    pub fn temporary_path(&self) -> PathBuf {
        self.path.join("result.json.tmp")
    }
    pub fn instructions_path(&self) -> PathBuf {
        self.path.join("instructions.md")
    }
    /// The text typed into the summarizer's terminal. A large brief (every raw
    /// claim plus the run's context — 100+ KB on a big PR) is written to
    /// [`Self::instructions_path`] and only a short pointer is pasted: a
    /// terminal paste that size can outlast the PTY write deadline on a busy
    /// daemon, and then the summarizer never starts. If the file cannot be
    /// written the brief is pasted whole, as before. Same hand-off as the
    /// reviewers ([`crate::handoff::typed_prompt`]); the brief's file lives in
    /// this attempt's own directory.
    pub fn prompt(&self, prompt: &str) -> String {
        let handoff = format!("Return the final draft comments as a JSON array. Each item must include a string body. \
This run is unattended. Do not ask questions or wait for input. {} {} as your last action. \
Otto validates and finalizes the file. Do not rename files, run shell commands, or publish comments. A chat reply alone does not complete this task.",
            otto_core::finding::VERIFIER_PATH_INTRO, self.temporary_path().display());
        crate::handoff::typed_prompt(
            &format!("{prompt}\n\n{handoff}"),
            &self.instructions_path(),
            &format!(" Every raw claim it lists needs its own disposition.\n\n{handoff}"),
        )
    }
}

/// The handoff file is complete when it parses through the same reader as
/// the comments themselves ([`crate::engine::draft_comments_from_json`]).
pub fn valid_result(text: &str) -> bool {
    crate::engine::draft_comments_from_json(text).is_ok()
}

/// Publish the validated bytes, never a path that an agent could swap for a
/// symlink between validation and rename. The private scratch file is on the
/// same filesystem. The attempt owns cleanup, including the agent's input.
pub fn finalize_result(path: &std::path::Path, text: String) -> Result<String, String> {
    if !valid_result(&text) {
        return Err("the summarizer wrote no valid result file".into());
    }
    // A thread started by an earlier build already wrote the final file.
    if path
        .file_name()
        .is_some_and(|name| name == "result.json.tmp")
    {
        use std::io::Write;
        let dir = path.parent().ok_or("missing summarizer directory")?;
        let mut checked = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
        checked
            .write_all(text.as_bytes())
            .map_err(|e| e.to_string())?;
        checked
            .persist(dir.join("result.json"))
            .map_err(|e| e.to_string())?;
    }
    Ok(text)
}

pub async fn read_handoff(path: &std::path::Path) -> Result<String, String> {
    let text = tokio::fs::read_to_string(path)
        .await
        .map_err(|_| "the summarizer wrote no valid result file")?;
    finalize_result(path, text)
}

/// Extract a held summarizer thread's persisted `result_path` from its `meta`.
pub fn held_result_path(meta: Option<&serde_json::Value>) -> Option<PathBuf> {
    let p = meta?.get("result_path")?.as_str()?;
    (!p.is_empty()).then(|| PathBuf::from(p))
}

/// Remove a persisted `otto-summary-*` temp directory after resuming a held
/// summarizer turn.
pub async fn cleanup_summary_dir(result_path: &std::path::Path) {
    if let Some(dir) = result_path.parent().filter(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("otto-summary-"))
    }) {
        let _ = tokio::fs::remove_dir_all(dir).await;
    }
}

/// Parse the summarizer's raw JSON output into draft comments, applying any
/// lens score to `row` and rejecting an empty list when findings existed.
pub fn parse_summarizer_comments(
    review_id: &otto_core::Id,
    row: &mut otto_core::domain::ReviewAgentState,
    total_findings: usize,
    text: &str,
) -> Result<Vec<crate::engine::DraftComment>, String> {
    let parsed = crate::engine::parse_draft_comments(review_id, text);
    crate::prompts::apply_lens_score(row, text);
    if parsed.is_empty() && total_findings > 0 {
        return Err(format!(
            "returned no comments for {total_findings} findings"
        ));
    }
    Ok(parsed)
}

#[cfg(test)]
async fn read_result(path: &std::path::Path) -> Option<String> {
    tokio::fs::read_to_string(path)
        .await
        .ok()
        .filter(|text| valid_result(text))
}

/// The slow safety recheck of a review's stored status while it summarizes.
const CANCEL_RECHECK: Duration = Duration::from_secs(5);

/// Resolves once the review is cancelled — event- and flag-driven: the cheap
/// in-memory flag every 100 ms, the stored status on this review's
/// `ReviewChanged`, and a slow safety recheck. A 100 ms DB poll used to load
/// the whole review (agents JSON plus every comment) 3,000–18,000 times per
/// summarizer turn.
pub async fn until_cancelled<F, C, CF>(
    mut events: tokio::sync::broadcast::Receiver<otto_core::event::Event>,
    review_id: &otto_core::Id,
    flag_tripped: F,
    stored_cancelled: C,
) where
    F: Fn() -> bool,
    C: Fn() -> CF,
    CF: Future<Output = bool>,
{
    use tokio::sync::broadcast::error::RecvError;
    let mut events_open = true;
    let mut flag_tick = tokio::time::interval(Duration::from_millis(100));
    let mut recheck = tokio::time::interval(CANCEL_RECHECK);
    loop {
        let check_db = tokio::select! {
            _ = flag_tick.tick() => false,
            _ = recheck.tick() => true,
            ev = events.recv(), if events_open => match ev {
                Ok(otto_core::event::Event::ReviewChanged { review_id: rid, .. }) => rid == *review_id,
                Ok(_) => false,
                Err(RecvError::Lagged(_)) => true,
                Err(RecvError::Closed) => {
                    events_open = false;
                    false
                }
            },
        };
        if flag_tripped() || (check_db && stored_cancelled().await) {
            return;
        }
    }
}

/// `ready` is delivered by the managed runner's synchronous on_ready callback.
/// Publication is awaited here, never spawned, so completion cannot race a
/// detached DB write. The deadline includes startup AND publication.
pub async fn drive<T, C, P, PF, S, SF>(
    turn: T,
    mut ready: oneshot::Receiver<String>,
    deadline: Instant,
    cancelled: C,
    publish: P,
    stop: S,
) -> Result<String, String>
where
    T: Future<Output = Result<String, String>>,
    C: Future<Output = ()>,
    P: FnOnce(String) -> PF,
    PF: Future<Output = Result<(), String>>,
    S: FnOnce(String) -> SF,
    SF: Future<Output = ()>,
{
    let mut session_id = None;
    let mut publish = Some(publish);
    let result = {
        tokio::pin!(turn);
        let work = async {
            let publishing: Option<PF> = None;
            tokio::pin!(publishing);
            loop {
                let has_publish = publishing.is_some();
                tokio::select! {
                    biased;
                    Ok(sid) = &mut ready, if session_id.is_none() => {
                        session_id = Some(sid.clone());
                        // Poll `publish` concurrently with `turn` instead of
                        // awaiting it inline: suspending `turn` while `publish`
                        // hits the DB deadlocks on a small/single-connection
                        // pool when `turn` itself is mid-query.
                        if let Some(p) = publish.take() {
                            publishing.set(Some(p(sid)));
                        }
                    }
                    pub_res = std::future::poll_fn(|cx| match publishing.as_mut().as_pin_mut() {
                        Some(f) => f.poll(cx),
                        None => std::task::Poll::Pending,
                    }), if has_publish => {
                        publishing.set(None);
                        pub_res?;
                    }
                    result = &mut turn => {
                        // A canned/immediately failing runner can send ready and
                        // return in the same poll, or finish while `publish` is
                        // still in flight. Finish publishing before returning it.
                        if let Some(f) = publishing.as_mut().as_pin_mut() {
                            let pub_res = f.await;
                            publishing.set(None);
                            pub_res?;
                        } else if session_id.is_none() {
                            if let Ok(sid) = ready.try_recv() {
                                session_id = Some(sid.clone());
                                if let Some(p) = publish.take() {
                                    p(sid).await?;
                                }
                            }
                        }
                        break result;
                    }
                }
            }
        };
        if Instant::now() >= deadline {
            Err(DEADLINE_EXCEEDED.into())
        } else {
            tokio::select! {
                biased;
                _ = cancelled => Err("review cancelled".into()),
                _ = tokio::time::sleep_until(deadline) => Err(DEADLINE_EXCEEDED.into()),
                result = work => result,
            }
        }
    }; // Drop the turn (including its live hold) BEFORE releasing the PTY.
       // Cancellation can win the select immediately after the callback fired.
    if session_id.is_none() {
        session_id = ready.try_recv().ok();
    }
    if let Some(sid) = session_id {
        stop(sid).await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_summarizer_provider_errors_instead_of_falling_back_to_claude() {
        let err = Attempt::new("", "")
            .err()
            .expect("empty provider must error, never silently default to claude");
        assert!(
            err.to_lowercase().contains("provider"),
            "error should name missing provider: {err}"
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn a_persisted_attempt_keeps_its_dir_across_drop_until_cleanup() {
        let mut attempt = Attempt::new("claude", "").unwrap();
        let path = attempt.result_path();
        let dir = path.parent().unwrap().to_path_buf();
        attempt.persist_for_restart();
        std::fs::write(&path, "[]").unwrap();
        let cleanup_dir = dir.clone();
        drop(attempt);
        assert!(
            path.exists(),
            "dropping a persisted Attempt must keep its dir for restart"
        );
        let _ = std::fs::remove_dir_all(cleanup_dir);
    }

    #[tokio::test]
    async fn a_cancel_is_heard_on_this_reviews_change_and_on_the_flag() {
        use otto_core::event::Event;
        let (tx, rx) = tokio::sync::broadcast::channel(8);
        let id: otto_core::Id = "r1".into();
        let checks = std::sync::atomic::AtomicUsize::new(0);
        let wait = until_cancelled(
            rx,
            &id,
            || false,
            || async { checks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 1 },
        );
        let send = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let change = |rid: &str| Event::ReviewChanged {
                workspace_id: "w".into(),
                session_id: None,
                review_id: rid.into(),
                status: "cancelled".into(),
            };
            let _ = tx.send(change("other"));
            let _ = tx.send(change("r1"));
        };
        let (done, ()) = tokio::join!(tokio::time::timeout(Duration::from_secs(2), wait), send);
        assert!(done.is_ok(), "this review's change ends the wait");
        // The first (interval) recheck said no; this review's change said yes.
        assert_eq!(checks.load(std::sync::atomic::Ordering::SeqCst), 2);
        let (_tx, rx) = tokio::sync::broadcast::channel(8);
        let flagged = until_cancelled(rx, &id, || true, || async { false });
        assert!(tokio::time::timeout(Duration::from_secs(1), flagged)
            .await
            .is_ok());
    }
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// The 2026-11-12 bo_common_ui failure: a ~100 KB brief pasted into the
    /// terminal never drained, the summarizer never started and the review
    /// ended in error. A big brief must reach the agent as a file.
    #[test]
    fn a_large_brief_is_handed_over_as_a_file_and_a_small_one_inline() {
        let attempt = Attempt::new("claude", "").unwrap();
        let small = attempt.prompt("Summarize these 2 claims.");
        assert_eq!(attempt.meta["read_only"], true);
        assert!(small.contains("Do not ask questions"));
        assert!(!small.contains("atomically rename"));
        assert!(small.starts_with("Summarize these 2 claims."));
        assert!(!attempt.instructions_path().exists());

        let brief = format!("BRIEF-START {}", "claim text ".repeat(10_000));
        let typed = attempt.prompt(&brief);
        assert!(
            typed.len() < 2048,
            "pasted text stays short: {}",
            typed.len()
        );
        let path = attempt.instructions_path();
        assert!(typed.contains(&path.display().to_string()));
        assert!(typed.contains(&attempt.temporary_path().display().to_string()));
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.starts_with("BRIEF-START"));
        assert!(written.contains(&attempt.temporary_path().display().to_string()));
    }

    #[tokio::test]
    async fn publishes_pending_sessions_and_cleans_up_for_every_provider() {
        for provider in ["claude", "codex", "agy"] {
            let spec = Attempt::new(provider, " chosen-model ").unwrap();
            assert_eq!(spec.provider, provider);
            assert_eq!(spec.meta["model"], "chosen-model");
            let events = Arc::new(Mutex::new(Vec::new()));
            let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
            let (finish_tx, finish_rx) = tokio::sync::oneshot::channel();
            let published = events.clone();
            let stopped = events.clone();
            let turn = async {
                ready_tx.send("session".to_string()).unwrap();
                finish_rx.await.unwrap();
                Ok("[]".to_string())
            };
            let result = drive(
                turn,
                ready_rx,
                Instant::now() + Duration::from_secs(1),
                std::future::pending(),
                |sid| async move {
                    published.lock().unwrap().push(format!("published {sid}"));
                    finish_tx.send(()).unwrap();
                    Ok(())
                },
                |sid| async move {
                    stopped.lock().unwrap().push(format!("stopped {sid}"));
                },
            )
            .await;
            assert_eq!(result.unwrap(), "[]");
            assert_eq!(
                *events.lock().unwrap(),
                ["published session", "stopped session"]
            );
        }
    }

    #[tokio::test]
    async fn timeout_cancel_and_errors_release_the_published_session() {
        for mode in ["timeout", "cancel", "error", "publish-error"] {
            let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
            let stopped = Arc::new(Mutex::new(Vec::new()));
            let stop = stopped.clone();
            let turn = async {
                ready_tx.send("session".to_string()).unwrap();
                if mode == "error" {
                    return Err("provider failed".into());
                }
                std::future::pending().await
            };
            let cancel = async {
                if mode != "cancel" {
                    std::future::pending::<()>().await;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            };
            let result = drive(
                turn,
                ready_rx,
                Instant::now() + Duration::from_millis(20),
                cancel,
                |_| async {
                    if mode == "publish-error" {
                        Err("DB failed".into())
                    } else {
                        Ok(())
                    }
                },
                |sid| async move {
                    stop.lock().unwrap().push(sid);
                },
            )
            .await;
            assert!(result.is_err(), "{mode}");
            assert_eq!(*stopped.lock().unwrap(), ["session"], "{mode}");
        }
    }

    #[tokio::test]
    async fn an_expired_deadline_does_not_start_an_attempt() {
        let (_ready_tx, ready_rx) = oneshot::channel();
        let result = drive(
            async { panic!("attempt started after its deadline") },
            ready_rx,
            Instant::now(),
            std::future::pending(),
            |_| async { unreachable!() },
            |_| async { unreachable!() },
        )
        .await;
        assert_eq!(result.unwrap_err(), DEADLINE_EXCEEDED);
    }

    #[tokio::test]
    async fn retry_results_are_isolated_and_partial_json_is_not_complete() {
        let first = Attempt::new("codex", "").unwrap();
        let retry = Attempt::new("codex", "").unwrap();
        assert_ne!(first.result_path(), retry.result_path());
        std::fs::write(first.result_path(), r#"[{"body":"old"}]"#).unwrap();
        assert!(read_result(&retry.result_path()).await.is_none());
        std::fs::write(retry.result_path(), r#"[{"body":"partial"}"#).unwrap();
        assert!(read_result(&retry.result_path()).await.is_none());
        std::fs::write(retry.temporary_path(), r#"[{"body":"fresh"}]"#).unwrap();
        assert!(finalize_result(&retry.temporary_path(), "[{".into()).is_err());
        assert!(read_result(&retry.result_path()).await.is_none());
        read_handoff(&retry.temporary_path()).await.unwrap();
        assert_eq!(
            read_result(&retry.result_path()).await.unwrap(),
            r#"[{"body":"fresh"}]"#
        );
        assert!(!valid_result(r#"[{"title":"no body"}]"#));
        assert!(!valid_result(r#"{"body":"not an array"}"#));
        assert!(valid_result("[]"));
        // Contract: the exact shape the verifier prompt asks for (a verified
        // comment with source_ids + evidence, a suppressed note, and the
        // mandatory overall score) must pass the handoff check AND yield the
        // comments. Two readers disagreeing here cost a release (2026-11-09).
        let example = r#"[
            {"path":"a.go","line":3,"severity":"warn","body":"x","disposition":"verified",
             "evidence":"a.go:3 traced","source_ids":["r0-0"]},
            {"body":"claim y","disposition":"not_relevant","evidence":"b.go:9","source_ids":["r1-0"]},
            {"lens_score":6,"score_reason":"one should-fix"}
        ]"#;
        assert!(valid_result(example));
        let id = otto_core::Id::from("r");
        assert_eq!(crate::engine::parse_draft_comments(&id, example).len(), 2);
        assert_eq!(
            crate::session::parse_lens_score(example).map(|s| s.0),
            Some(6)
        );
        assert!(valid_result(
            r#"[{"body":"x"},{"lens_score":7,"score_reason":"one should-fix"}]"#
        ));
        assert!(valid_result(
            r#"[{"lens_score":10,"score_reason":"clean"}]"#
        ));
        assert!(!valid_result(r#"[{"lens_score":7},{"title":"no body"}]"#));
    }

    /// Contract: every rejection word the verifier PROMPT offers is accepted
    /// by the completeness CHECK (as a suppressed note, never a PR comment).
    /// go_marketing #249 (2026-11-10) failed: the prompt offered `unverified`,
    /// the check knew only `not_relevant|duplicate`, so a finished review with
    /// 7 verified comments was marked incomplete and its workflow scored 0.
    #[test]
    fn contract_every_disposition_the_prompt_offers_passes_the_check() {
        let cfg = crate::engine::default_review_config("claude").summarizer;
        let prompt = crate::prompts::summarizer_prompt("ctx", &cfg, &[]);
        let offered = prompt
            .split("disposition=")
            .nth(2)
            .and_then(|rest| rest.split(',').next())
            .expect("prompt lists the rejection dispositions");
        assert_eq!(offered, "not_relevant|unverified|duplicate");
        for d in offered.split('|') {
            let c: crate::engine::DraftComment = serde_json::from_value(serde_json::json!(
                {"body":"claim","disposition":d,"evidence":"x.go:1 unreachable"}
            ))
            .unwrap();
            assert!(c.verification_complete(), "{d} rejected by the check");
            assert!(c.suppressed(), "{d} must never be published");
        }
    }

    /// The go_marketing #249 handoff, shape for shape (texts anonymised):
    /// 8 batches with 1,0,0,1,3,1,4,1 raw claims, one merged comment, an
    /// `unverified` rejection, two `not_relevant` notes and the score.
    #[test]
    fn contract_real_go_marketing_handoff_counts_as_complete() {
        let v = |ids: &[&str], d: &str| {
            serde_json::json!({"path":"a.go","line":1,"severity":"warn","body":"b",
                "evidence":"a.go:1 traced","disposition":d,"source_ids":ids})
        };
        let payload = serde_json::json!([
            v(&["batch:1:claim:1", "batch:4:claim:1"], "verified"),
            v(&["batch:6:claim:1"], "verified"),
            v(&["batch:5:claim:1"], "verified"),
            v(&["batch:5:claim:2"], "verified"),
            v(&["batch:7:claim:2"], "verified"),
            v(&["batch:7:claim:4"], "verified"),
            v(&["batch:7:claim:3"], "verified"),
            v(&["batch:7:claim:1"], "unverified"),
            v(&["batch:5:claim:3"], "not_relevant"),
            v(&["batch:8:claim:1"], "not_relevant"),
            {"lens_score":7,"score_reason":"should-fix only"}
        ])
        .to_string();
        assert!(valid_result(&payload));
        let comments = crate::engine::draft_comments_from_json(&payload).unwrap();
        assert!(crate::engine::verifier_covers_claims(
            &comments,
            &[1, 0, 0, 1, 3, 1, 4, 1]
        ));
        assert_eq!(comments.iter().filter(|c| !c.suppressed()).count(), 7);
    }

    #[tokio::test]
    async fn publish_polls_concurrently_with_turn_so_shared_resource_cannot_deadlock() {
        // Reproduces the 1-connection pool deadlock: `turn` acquires the only
        // permit, sends `ready`, and yields once before releasing the permit,
        // while `publish` needs that same permit. If `drive` awaited `publish`
        // without polling `turn`, this would hang until `deadline`.
        let pool = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let (tx, rx) = oneshot::channel();
        let turn_pool = std::sync::Arc::clone(&pool);
        let turn = async move {
            let permit = turn_pool.acquire_owned().await.unwrap();
            let _ = tx.send("s-1".to_string());
            tokio::task::yield_now().await;
            drop(permit);
            Ok("[]".to_string())
        };
        let pub_pool = std::sync::Arc::clone(&pool);
        let published = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
        let pub_seen = std::sync::Arc::clone(&published);
        let out = drive(
            turn,
            rx,
            Instant::now() + Duration::from_secs(2),
            std::future::pending(),
            move |sid| async move {
                let _permit = pub_pool.acquire_owned().await.unwrap();
                *pub_seen.lock().unwrap() = Some(sid);
                Ok(())
            },
            |_| async {},
        )
        .await;
        assert_eq!(out, Ok("[]".to_string()));
        assert_eq!(published.lock().unwrap().as_deref(), Some("s-1"));
    }
}
