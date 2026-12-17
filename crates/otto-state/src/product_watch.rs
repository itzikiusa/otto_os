//! Atomic acknowledgement of a fully reconciled remote-comment batch.
use super::*;

impl ProductRepo {
    /// Cursor ownership, question effects and events commit together. A failed
    /// provider/parse never calls this; a failed SQL write rolls back the cursor.
    pub async fn commit_watch_reconcile(
        &self,
        story: &Id,
        expected_cursor: Option<&str>,
        next_cursor: &str,
        answers: &[(Id, String)],
        questions: &[NewQuestion],
        events: &[NewEvent],
    ) -> Result<()> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("begin watch reconciliation"))?;
        let now = fmt(Utc::now());
        let changed = sqlx::query("UPDATE product_stories SET watch_cursor = ?, updated_at = ? WHERE id = ? AND watch_cursor IS ?")
            .bind(next_cursor).bind(&now).bind(story).bind(expected_cursor)
            .execute(&mut *tx).await.map_err(dberr("claim watch cursor"))?;
        if changed.rows_affected() != 1 {
            return Err(otto_core::Error::Conflict(
                "story or watch cursor changed during reconciliation".into(),
            ));
        }
        for (id, answer) in answers {
            // Do not overwrite a human answer/discard that arrived during the turn.
            sqlx::query("UPDATE product_questions SET status = 'answered', answer = ?, updated_at = ? WHERE id = ? AND story_id = ? AND status IN ('open', 'posted')")
                .bind(answer).bind(&now).bind(id).bind(story)
                .execute(&mut *tx).await.map_err(dberr("reconcile answer"))?;
        }
        // Validate story ownership upfront before batched writes so invalid input fails cleanly.
        if questions.iter().any(|q| &q.story_id != story) {
            return Err(otto_core::Error::Invalid(
                "reconcile question belongs to another story".into(),
            ));
        }
        if events.iter().any(|e| &e.story_id != story) {
            return Err(otto_core::Error::Invalid(
                "reconcile event belongs to another story".into(),
            ));
        }
        for chunk in questions.chunks(80) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "INSERT INTO product_questions \
                 (id, story_id, analysis_id, text, rationale, category, status, answer, posted_ref, created_by, created_at, updated_at) ",
            );
            qb.push_values(chunk, |mut b, q| {
                b.push_bind(new_id())
                    .push_bind(story)
                    .push_bind(&q.analysis_id)
                    .push_bind(&q.text)
                    .push_bind(&q.rationale)
                    .push_bind(&q.category)
                    .push("'open'")
                    .push("NULL")
                    .push("NULL")
                    .push_bind(&q.created_by)
                    .push_bind(&now)
                    .push_bind(&now);
            });
            qb.build()
                .execute(&mut *tx)
                .await
                .map_err(dberr("reconcile new question"))?;
        }
        for chunk in events.chunks(100) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "INSERT INTO product_events \
                 (id, story_id, section, kind, summary, actor_id, meta_json, created_at) ",
            );
            qb.push_values(chunk, |mut b, event| {
                b.push_bind(new_id())
                    .push_bind(story)
                    .push_bind(&event.section)
                    .push_bind(&event.kind)
                    .push_bind(&event.summary)
                    .push_bind(&event.actor_id)
                    .push_bind(&event.meta_json)
                    .push_bind(&now);
            });
            qb.build()
                .execute(&mut *tx)
                .await
                .map_err(dberr("reconcile event"))?;
        }
        tx.commit()
            .await
            .map_err(dberr("commit watch reconciliation"))
    }
}
