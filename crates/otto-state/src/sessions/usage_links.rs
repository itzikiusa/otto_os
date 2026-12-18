//! Durable child/nested provider-session attribution links
//! (`session_usage_links`).
//!
//! When an Otto session (e.g. a Claude Code session running a multi-agent
//! Codex review via `codex exec`, or any session spawning nested `codex`,
//! `agy`, or `claude` processes) produces provider transcripts whose IDs are
//! distinct from the parent session's own `provider_session_id`, those child
//! IDs are stored here so `SessionsRepo::list_usage_attribution` maps their
//! token usage back to the initiating Otto workspace and session — even after
//! the initiating session exits or is deleted.

use otto_core::Result;

use super::{bump_attribution_generation, SessionsRepo};
use crate::convert::dberr;

impl SessionsRepo {
    /// Record a durable attribution link from a child/nested provider session
    /// (`provider_family`, `provider_session_id`) to the initiating Otto
    /// `session_id` / `workspace_id`. First-owner-wins (`INSERT OR IGNORE`).
    /// Returns `true` when a new row was inserted (and bumps the attribution
    /// generation so the usage tailer refreshes on its next miss).
    pub async fn record_usage_link(
        &self,
        session_id: &str,
        workspace_id: &str,
        provider: &str,
        provider_family: &str,
        provider_session_id: &str,
    ) -> Result<bool> {
        if session_id.is_empty()
            || workspace_id.is_empty()
            || provider.is_empty()
            || provider_family.is_empty()
            || provider_session_id.is_empty()
        {
            return Ok(false);
        }
        let res = sqlx::query(
            "INSERT OR IGNORE INTO session_usage_links \
             (provider_family, provider_session_id, session_id, workspace_id, provider) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(provider_family)
        .bind(provider_session_id)
        .bind(session_id)
        .bind(workspace_id)
        .bind(provider)
        .execute(&self.pool)
        .await
        .map_err(dberr("record session usage link"))?;
        let inserted = res.rows_affected() > 0;
        if inserted {
            bump_attribution_generation();
        }
        Ok(inserted)
    }

    /// Every `provider_session_id` already claimed in `session_usage_links`
    /// (for a specific family) so child-agent scanners never double-claim a
    /// rollout already attributed to another Otto session.
    pub async fn linked_provider_session_ids(&self, provider_family: &str) -> Result<Vec<String>> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT provider_session_id FROM session_usage_links WHERE provider_family = ?",
        )
        .bind(provider_family)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("linked provider session ids"))?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::attribution_generation;

    #[tokio::test]
    async fn usage_links_are_idempotent_and_included_in_list_usage_attribution() {
        let dir = tempfile::tempdir().unwrap();
        let pool = crate::open(&dir.path().join("state.db")).await.unwrap();
        let repo = SessionsRepo::new(pool.clone());

        let g0 = attribution_generation();
        let first = repo
            .record_usage_link("s-claude", "ws-1", "codex", "codex", "codex-child-1")
            .await
            .unwrap();
        assert!(first, "first insert should return true");
        let g1 = attribution_generation();
        assert!(g1 > g0, "new link must bump attribution generation");

        // Duplicate insert for another session is ignored (first-owner-wins) and does not bump generation.
        let dup = repo
            .record_usage_link("s-other", "ws-2", "codex", "codex", "codex-child-1")
            .await
            .unwrap();
        assert!(!dup);
        assert_eq!(attribution_generation(), g1);

        let linked = repo.linked_provider_session_ids("codex").await.unwrap();
        assert_eq!(linked, vec!["codex-child-1".to_string()]);

        let attr = repo.list_usage_attribution().await.unwrap();
        let row = attr
            .iter()
            .find(|r| r.provider_session_id.as_deref() == Some("codex-child-1"))
            .expect("linked child session must appear in list_usage_attribution");
        assert_eq!(row.id, "s-claude");
        assert_eq!(row.workspace_id, "ws-1");
        assert_eq!(row.provider, "codex");

        pool.close().await;
    }
}
