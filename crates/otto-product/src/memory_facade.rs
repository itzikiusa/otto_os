//! Product → memory façade: ingest a story's structured artifacts (answered
//! questions, learnings, latest analysis, latest version) into the memory layer,
//! and recall a compact background brief. Best-effort; dedup/embedding happen
//! inside `MemoryService::save`.

use std::sync::Arc;

use otto_core::domain::User;
use otto_core::{Id, Result};
use otto_memory::{MemoryService, RecallBrief, RecallOpts};
use otto_state::ProductRepo;

use crate::extract;

pub struct ProductMemory {
    mem: Arc<MemoryService>,
}

impl ProductMemory {
    pub fn new(mem: Arc<MemoryService>) -> Self {
        Self { mem }
    }

    /// Extract a story's structured artifacts into memory. Returns the number of
    /// candidate memories submitted (exact-dups are deduped inside `save`).
    pub async fn ingest_story(
        &self,
        repo: &ProductRepo,
        ws: &Id,
        story_id: &Id,
        by: &Id,
    ) -> Result<usize> {
        let (questions, learnings, analyses, versions) = tokio::try_join!(
            repo.list_questions(story_id),
            repo.list_learnings(true),
            repo.list_analyses(story_id),
            repo.list_versions(story_id),
        )?;
        let mut items = Vec::with_capacity(questions.len() + learnings.len() + 4);
        for q in questions {
            if let Some(m) = extract::from_answered_question(story_id, &q) {
                items.push(m);
            }
        }
        for l in learnings {
            items.push(extract::from_learning(&l));
        }
        // Latest analysis with a non-empty summary.
        if let Some(a) = analyses.into_iter().find(|a| !a.summary.trim().is_empty()) {
            items.extend(extract::from_analysis_summary(story_id, &a));
        }
        // Newest version (highest version_no).
        if let Some(v) = versions.into_iter().max_by_key(|v| v.version_no) {
            if let Some(m) = extract::from_version(story_id, &v) {
                items.push(m);
            }
        }
        let n = items.len();
        self.mem.save(ws, by, items).await?;
        Ok(n)
    }

    /// Recall a compact background brief for a story (replaces re-reading raw
    /// artifacts on every agent run), scoped to `viewer` for ACL enforcement
    /// (`Some(user_id)` restricts private memories to `user_id`; `None` is
    /// reserved for root/internal callers).
    pub async fn recall_brief(
        &self,
        ws: &Id,
        story_id: &Id,
        focus: Option<&str>,
        viewer: Option<&str>,
    ) -> Result<RecallBrief> {
        self.mem
            .recall_brief(
                ws,
                story_id,
                RecallOpts {
                    focus: focus.map(|s| s.to_string()),
                    token_budget: 4000,
                    kinds: vec![],
                    viewer: viewer.map(str::to_string),
                },
            )
            .await
    }

    /// ACL-safe recall for an authenticated `User`: non-root callers are
    /// always scoped to their own `viewer` id so another user's private
    /// memories are never leaked into Story Chat or planning briefs.
    pub async fn recall_brief_for_user(
        &self,
        ws: &Id,
        story_id: &Id,
        focus: Option<&str>,
        user: &User,
    ) -> Result<RecallBrief> {
        let viewer = (!user.is_root).then_some(user.id.as_str());
        self.recall_brief(ws, story_id, focus, viewer).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use otto_state::memory::{NewMemory, Scope};

    fn test_user(id: &str, is_root: bool) -> User {
        User {
            id: id.into(),
            username: id.into(),
            display_name: id.into(),
            is_root,
            disabled: false,
            created_at: Utc::now(),
        }
    }

    fn memory_item(story_id: &str, title: &str, body: &str, visibility: &str) -> NewMemory {
        NewMemory {
            collection: "product".into(),
            record_type: "item".into(),
            visibility: visibility.into(),
            scope: Scope::Story,
            story_id: Some(story_id.into()),
            kind: "decision".into(),
            title: title.into(),
            body: body.into(),
            entities: vec![],
            tags: vec![],
            source_kind: "note".into(),
            source_ref: None,
            refs: vec![],
            confidence: Some(0.9),
            salience: Some(0.8),
        }
    }

    #[tokio::test]
    async fn recall_brief_for_user_enforces_private_viewer_acl() {
        let pool = otto_state::db::test_pool().await;
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, created_at) \
             VALUES ('ws1', 'WS', '/tmp/ws', '2026-06-19T00:00:00+00:00')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let mem = Arc::new(MemoryService::with_defaults(pool));
        let pm = ProductMemory::new(Arc::clone(&mem));
        let ws: Id = "ws1".into();
        let story: Id = "story-acl".into();

        mem.save(
            &ws,
            "alice",
            vec![
                memory_item(
                    &story,
                    "Shared rollout rule",
                    "Feature flag defaults to off in production",
                    "shared",
                ),
                memory_item(
                    &story,
                    "Alice private note",
                    "TOP_SECRET_ALICE_DRAFT_PRICING",
                    "private",
                ),
            ],
        )
        .await
        .unwrap();

        let alice = test_user("alice", false);
        let bob = test_user("bob", false);
        let root = test_user("root", true);

        let alice_brief = pm
            .recall_brief_for_user(&ws, &story, None, &alice)
            .await
            .unwrap();
        let alice_text: String = alice_brief
            .sections
            .iter()
            .map(|s| s.body_md.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            alice_text.contains("TOP_SECRET_ALICE_DRAFT_PRICING"),
            "creator should see own private memory: {alice_text}"
        );
        assert!(alice_text.contains("Feature flag defaults to off"));

        let bob_brief = pm
            .recall_brief_for_user(&ws, &story, None, &bob)
            .await
            .unwrap();
        let bob_text: String = bob_brief
            .sections
            .iter()
            .map(|s| s.body_md.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !bob_text.contains("TOP_SECRET_ALICE_DRAFT_PRICING"),
            "non-owner viewer must never receive another user's private memory: {bob_text}"
        );
        assert!(
            bob_text.contains("Feature flag defaults to off"),
            "shared story memories remain visible to other workspace viewers"
        );

        let root_brief = pm
            .recall_brief_for_user(&ws, &story, None, &root)
            .await
            .unwrap();
        let root_text: String = root_brief
            .sections
            .iter()
            .map(|s| s.body_md.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(root_text.contains("TOP_SECRET_ALICE_DRAFT_PRICING"));
    }
}
