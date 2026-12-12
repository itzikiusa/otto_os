//! "Resume at reset": a thread whose turn ended on the provider's usage
//! limit continues ONCE when the window resets (T3 Code's
//! UsageLimitRecoveryWorker, MIT). The time lives in the session's meta
//! (`resume_at`, RFC 3339), so it survives a daemon restart (`recover`
//! re-arms it); clearing it cancels, and a resume is skipped when the time
//! was changed or cleared meanwhile or the thread was closed.

use chrono::{DateTime, Utc};
use otto_core::agent_runtime::{
    RuntimePromptReq, RuntimeSession, RuntimeSessionStatus, ERROR_CLASS_USAGE_LIMIT,
};
use otto_core::{Id, Result};
use serde_json::Value;

use super::super::{AgentRuntime, Starting};

/// The session-meta key holding the armed resume time (sent to clients
/// with the thread meta, `provider_session.updated` `thread`).
pub use otto_core::agent_runtime::RESUME_AT;
/// What the agent is told when the limit has reset.
pub const RESUME_TEXT: &str = "Your usage limit has reset. Continue where you left off.";

/// The armed resume time of `s`, if any.
pub fn resume_at_of(s: &RuntimeSession) -> Option<DateTime<Utc>> {
    resume_at_in(s.meta.as_ref())
}

/// The armed resume time in a session `meta`, if any.
pub fn resume_at_in(meta: Option<&Value>) -> Option<DateTime<Utc>> {
    let v = meta?.get(RESUME_AT)?.as_str()?;
    DateTime::parse_from_rfc3339(v)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

pub(in crate::runtime) fn clear_resume_meta(session: &mut RuntimeSession) {
    if let Some(Value::Object(meta)) = session.meta.as_mut() {
        if meta.remove(RESUME_AT).is_some() && meta.is_empty() {
            session.meta = None;
        }
    }
}

impl AgentRuntime {
    /// Arm the thread's one resume at `at`, or cancel it (`None`).
    pub async fn set_resume_at(
        &self,
        id: &Id,
        at: Option<DateTime<Utc>>,
    ) -> Result<RuntimeSession> {
        let mut patch = serde_json::Map::new();
        patch.insert(
            RESUME_AT.into(),
            at.map_or(Value::Null, |t| Value::String(t.to_rfc3339())),
        );
        // Under the timers' lock: the old timer goes, and none of them can
        // check-and-clear between this write and the new arm.
        let mut timers = self.inner.resume_timers.lock().await;
        if at.is_some() && self.get(id).await?.status == RuntimeSessionStatus::Closed {
            return Err(otto_core::Error::Conflict("the session is closed".into()));
        }
        let s = self.update_thread_meta(id, patch).await?;
        if let Some(old) = timers.remove(id) {
            old.abort();
        }
        if let Some(t) = at {
            timers.insert(id.clone(), self.arm_resume(id.clone(), t));
        }
        Ok(s)
    }

    /// Cancel an armed resume: the person stopped the thread, or sent it
    /// something (a provider switch, a fresh start, any message). A meta
    /// write only when one is armed.
    pub(in crate::runtime) async fn cancel_resume(&self, id: &Id) {
        if self.get(id).await.is_ok_and(|s| resume_at_of(&s).is_some()) {
            let _ = self.set_resume_at(id, None).await;
        }
    }

    /// Sleep until `at`, then resume if it is still the armed time. The task
    /// holds the runtime weakly; the caller keeps its abort handle.
    fn arm_resume(&self, id: Id, at: DateTime<Utc>) -> tokio::task::AbortHandle {
        let me = self.inner.me.clone();
        tokio::spawn(async move {
            tokio::time::sleep((at - Utc::now()).to_std().unwrap_or_default()).await;
            let Some(inner) = me.upgrade() else { return };
            let rt = AgentRuntime { inner };
            let Ok(live) = rt.live(&id).await else { return };
            // Order the timer with manual prompts and close/reopen before
            // consuming the durable arm. A re-arm can still cancel this task
            // while it waits for prompt admission.
            let _prompt = live.prompt_lock.lock().await;
            let starting = {
                let mut timers = rt.inner.resume_timers.lock().await;
                let Ok(rec) = rt.inner.repo.get(&id).await else {
                    return;
                };
                if rec.closed || resume_at_of(&rec.session) != Some(at) {
                    return;
                }
                let limited = live.lock().session.last_error_class.as_deref()
                    == Some(ERROR_CLASS_USAGE_LIMIT);
                // Stop can still interrupt admission after the arm clears.
                let starting = limited.then(|| Starting::new(&live));
                let clear = serde_json::Map::from_iter([(RESUME_AT.into(), Value::Null)]);
                timers.remove(&id);
                if rt.update_thread_meta(&id, clear).await.is_err() {
                    return;
                }
                starting
            };
            if starting.is_some() {
                let req = RuntimePromptReq::of(RESUME_TEXT);
                // The arm was consumed above. The ordinary prompt entry point
                // could cancel a newer arm the person just set.
                let _ = otto_telemetry::context::measure_result(
                    "threads.prompt",
                    otto_core::heap(|| rt.prompt_locked(&id, &live, &req, None)),
                )
                .await;
            }
        })
        .abort_handle()
    }

    /// Re-arm persisted resumes after recovery. An overdue timer fires now,
    /// so the daemon calls this once it can issue new session credentials.
    pub fn arm_resumes(&self) {
        let rt = self.clone();
        tokio::spawn(async move {
            let Ok(ids) = rt.inner.repo.armed_resume_ids().await else {
                return;
            };
            for sid in ids {
                // Read under the lock: a resume set meanwhile is not replaced.
                let mut timers = rt.inner.resume_timers.lock().await;
                if let Ok(rec) = rt.inner.repo.get(&sid).await {
                    if let (false, Some(at)) = (rec.closed, resume_at_of(&rec.session)) {
                        if let Some(old) = timers.insert(sid.clone(), rt.arm_resume(sid, at)) {
                            old.abort();
                        }
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_armed_time_from_the_meta() {
        assert_eq!(resume_at_in(None), None);
        let at = serde_json::json!({ RESUME_AT: "2026-11-23T14:00:00Z" });
        assert_eq!(
            resume_at_in(Some(&at)).map(|t| t.to_rfc3339()),
            Some("2026-11-23T14:00:00+00:00".into())
        );
        assert_eq!(
            resume_at_in(Some(&serde_json::json!({ RESUME_AT: "soon" }))),
            None
        );
    }
}
