//! Role-specific annotations for the immutable revision and its attempt ledger.
use super::*;
use otto_core::Id;
use serde::Deserialize;

#[derive(Deserialize)]
pub struct Review {
    pub revision: i64,
    #[serde(flatten)]
    action: ReviewAction,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum ReviewAction {
    Question {
        start: usize,
        end: usize,
        note: String,
    },
    Resolve {
        event_id: Id,
    },
    Window {
        start: i64,
        end: i64,
    },
    Inspect {
        attempt_id: Id,
    },
    Attest {
        attempt_id: Id,
        note: String,
    },
    Aftercare {
        due: i64,
        note: String,
    },
    Complete {
        event_id: Id,
        note: String,
    },
}

fn text_range(sql: &str, start: usize, end: usize) -> otto_core::Result<String> {
    if end <= start || end - start > 2048 || end > sql.encode_utf16().count() {
        return Err(Error::Invalid(
            "Select 1–2,048 characters of this revision.".into(),
        ));
    }
    String::from_utf16(
        &sql.encode_utf16()
            .skip(start)
            .take(end - start)
            .collect::<Vec<_>>(),
    )
    .map_err(|_| Error::Invalid("Select a complete SQL range.".into()))
}

impl Review {
    pub fn operation(&self) -> &'static str {
        match &self.action {
            ReviewAction::Inspect { .. }
            | ReviewAction::Attest { .. }
            | ReviewAction::Aftercare { .. }
            | ReviewAction::Complete { .. } => "change_execute",
            _ => "change_approve",
        }
    }
}
pub async fn record(
    pool: &otto_state::DbPool,
    viewer: &crate::DbViewerService,
    change: &DatabaseChange,
    auth: &AuthContext,
    req: Review,
) -> Result<DatabaseChange> {
    use serde_json::json;
    let id = &change.id;
    if change.revision != req.revision {
        return Err(Error::Conflict("Review revision is stale.".into()));
    }
    authorize_targets(pool, &auth.effective_user, &change.targets, req.operation()).await?;
    let actor = &auth.effective_user.id;
    let real = &auth.real_user.id;
    let repo = DatabaseChangesRepo::new(pool.clone());
    let terminal = matches!(
        change.status.as_str(),
        "partially_applied" | "succeeded" | "failed" | "outcome_unknown"
    );
    let now = chrono::Utc::now().timestamp_millis();
    let valid_note = |s: &str| s.trim().len() >= 3 && s.len() <= 2048;
    let (action, data) = match req.action {
        ReviewAction::Question { start, end, note }
            if change.status == "awaiting_review" && valid_note(&note) =>
        {
            let quote = text_range(&change.script, start, end)?;
            (
                "question",
                json!({"start":start,"end":end,"quote":quote,"note":note}),
            )
        }
        ReviewAction::Resolve { event_id } => {
            let events = repo.history(id).await?;
            if !events.iter().any(|e| {
                e.id == event_id
                    && e.action == "question"
                    && &e.actor_id == actor
                    && &e.real_actor_id == real
            }) || events
                .iter()
                .any(|e| e.action == "resolved" && e.data["event_id"] == event_id)
            {
                return Err(Error::Conflict(
                    "Only the original reviewer can resolve an open question.".into(),
                ));
            }
            ("resolved", json!({"event_id":event_id}))
        }
        ReviewAction::Window { start, end }
            if change.status == "approved"
                && change.approved_by.as_ref() == Some(actor)
                && change.approved_real_by.as_ref() == Some(real)
                && start < end
                && end > now
                && chrono::DateTime::from_timestamp_millis(end).is_some()
                && chrono::DateTime::from_timestamp_millis(start).is_some() =>
        {
            ("window", json!({"start":start,"end":end}))
        }
        ReviewAction::Inspect { attempt_id } if terminal => {
            let attempt = repo
                .attempts(id)
                .await?
                .into_iter()
                .find(|a| a.id == attempt_id && a.started_at.is_some())
                .ok_or_else(|| Error::Invalid("Select a dispatched attempt.".into()))?;
            let checks = recovery::inspect(viewer, change, &attempt, actor).await?;
            authorize_targets(
                pool,
                &auth.effective_user,
                &change.targets,
                "change_execute",
            )
            .await?;
            (
                "inspected",
                json!({"attempt_id":attempt_id,"checks":checks}),
            )
        }
        ReviewAction::Attest { attempt_id, note }
            if terminal && valid_note(&note) && note.trim().len() >= 10 =>
        {
            let involved = |id: &Id| {
                id == &change.author_id
                    || id == &change.real_author_id
                    || change.executor_id.as_ref() == Some(id)
            };
            let events = repo.history(id).await?;
            if involved(actor)
                || involved(real)
                || !events.iter().any(|e| e.action == "claimed")
                || events.iter().any(|e| {
                    matches!(e.action.as_str(), "claimed" | "reconciled")
                        && [actor, real]
                            .iter()
                            .any(|id| *id == &e.actor_id || *id == &e.real_actor_id)
                })
            {
                return Err(Error::Forbidden(
                    "An independent operator must attest the read-only evidence.".into(),
                ));
            }
            if !repo.attempts(id).await?.iter().any(|a| {
                a.id == attempt_id && a.started_at.is_some() && a.state != "outcome_unknown"
            }) {
                return Err(Error::Invalid(
                    "Reconcile this dispatched attempt before attesting.".into(),
                ));
            }
            ("attested", json!({"attempt_id":attempt_id,"note":note}))
        }
        ReviewAction::Aftercare { due, note }
            if terminal
                && valid_note(&note)
                && chrono::DateTime::from_timestamp_millis(due).is_some() =>
        {
            ("aftercare", json!({"due":due,"note":note}))
        }
        ReviewAction::Complete { event_id, note } if terminal && valid_note(&note) => {
            let events = repo.history(id).await?;
            if !events
                .iter()
                .any(|e| e.id == event_id && e.action == "aftercare")
                || events
                    .iter()
                    .any(|e| e.action == "checked" && e.data["event_id"] == event_id)
            {
                return Err(Error::Conflict("This check is no longer open.".into()));
            }
            ("checked", json!({"event_id":event_id,"note":note}))
        }
        _ => {
            return Err(Error::Invalid(
                "Check this revision, your role, the dates and the length of your note.".into(),
            ))
        }
    };

    repo.review_event(change, action, data, actor, real).await
}

#[cfg(test)]
mod review_tests {
    #[test]
    fn range_is_in_editor_units_and_cannot_split_surrogates() {
        let sql = "-- 👋\nUPDATE t";
        assert_eq!(super::text_range(sql, 6, 12).unwrap(), "UPDATE");
        assert!(super::text_range(sql, 3, 4).is_err());
        assert!(super::text_range(sql, 12, 88).is_err());
    }
}
