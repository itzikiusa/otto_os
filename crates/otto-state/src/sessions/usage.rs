//! Display names for the usage summary and report.
use super::SessionsRepo;
use std::collections::{HashMap, HashSet};

pub struct UsageDisplayNames {
    pub provider: String,
    pub workspace_name: Option<String>,
    pub account_label: Option<String>,
}

impl SessionsRepo {
    /// One indexed lookup over the already scoped leaderboard (50 usual,
    /// 1,000 export). Account labels require both the session and the profile
    /// to belong to this caller. No provider account ids enter analytics.
    pub async fn usage_display_names(
        &self,
        caller: &str,
        ids: &HashSet<&str>,
    ) -> sqlx::Result<HashMap<String, UsageDisplayNames>> {
        let rows = sqlx::query_as::<_, (String, String, Option<String>, Option<String>)>(
            "WITH visible(id) AS (SELECT value FROM json_each(?)),
             ranked AS (
                SELECT id, workspace_id, created_by, provider, meta_json AS meta
                  FROM sessions WHERE id IN visible
                UNION ALL
                SELECT id, workspace_id, created_by, provider, meta
                  FROM agent_runtime_sessions WHERE id IN visible
                UNION ALL
                SELECT id, workspace_id, created_by, provider, json_object('account_id', account_id)
                  FROM usage_session_history WHERE id IN visible
             )
             SELECT s.id, s.provider, w.name, a.label FROM ranked s
             LEFT JOIN workspaces w ON w.id = s.workspace_id
             LEFT JOIN provider_accounts a
               ON a.id = CASE WHEN json_valid(s.meta) THEN json_extract(s.meta, '$.account_id') END
              AND a.provider = s.provider AND a.user_id = s.created_by AND a.user_id = ?",
        )
        .bind(serde_json::json!(ids).to_string())
        .bind(caller)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, provider, workspace_name, account_label)| {
                (
                    id,
                    UsageDisplayNames {
                        provider,
                        workspace_name,
                        account_label,
                    },
                )
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn account_labels_require_the_same_owner_and_provider() {
        let dir = tempfile::tempdir().unwrap();
        let pool = crate::open(&dir.path().join("state.db")).await.unwrap();
        sqlx::raw_sql(
            r#"INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
                 VALUES ('a', 'alice', 'x', 'A', 0, 'time'), ('b', 'bob', 'x', 'B', 0, 'time');
               INSERT INTO workspaces (id, name, root_path, created_at) VALUES ('w', 'W', '/tmp', 'time');
               INSERT INTO provider_accounts (id, user_id, provider, label, created_at)
                 VALUES ('one', 'a', 'codex', 'Work', 'time'),
                        ('two', 'a', 'codex', 'Private', 'time'),
                        ('three', 'a', 'claude', 'Team', 'time'),
                        ('four', 'b', 'codex', 'Other', 'time');
               INSERT INTO sessions (id,workspace_id,kind,provider,title,status,cwd,created_by,created_at,last_active_at,meta_json)
                 VALUES ('pty','w','agent','codex','T','running','/tmp','a','time','time','{"account_id":"one"}');
               INSERT INTO agent_runtime_sessions (id,workspace_id,provider,title,cwd,created_by,created_at,last_active_at,meta)
                 VALUES ('t1','w','codex','T','/tmp','a','time','time','{"account_id":"two"}'),
                        ('t2','w','claude','T','/tmp','a','time','time','{"account_id":"three"}'),
                        ('t3','w','claude','T','/tmp','a','time','time','{"account_id":"one"}'),
                        ('t4','w','codex','T','/tmp','a','time','time','{"account_id":"four"}'),
                        ('t5','w','codex','T','/tmp','b','time','time','{"account_id":"two"}'),
                        ('t6','w','claude','T','/tmp','a','time','time','{}');"#,
        )
        .execute(&pool)
        .await
        .unwrap();
        let ids = ["pty", "t1", "t2", "t3", "t4", "t5", "t6"]
            .into_iter()
            .collect();
        let repo = SessionsRepo::new(pool.clone());
        let rows = repo.usage_display_names("a", &ids).await.unwrap();
        assert_eq!(rows.len(), 7);
        assert_eq!(rows["pty"].workspace_name.as_deref(), Some("W"));
        assert_eq!(rows["pty"].account_label.as_deref(), Some("Work"));
        assert_eq!(rows["t1"].account_label.as_deref(), Some("Private"));
        assert_eq!(rows["t2"].account_label.as_deref(), Some("Team"));
        sqlx::raw_sql("DELETE FROM sessions; DELETE FROM agent_runtime_sessions;")
            .execute(&pool)
            .await
            .unwrap();
        let rows = repo.usage_display_names("a", &ids).await.unwrap();
        assert_eq!(rows["pty"].account_label.as_deref(), Some("Work"));
        assert_eq!(rows["t1"].account_label.as_deref(), Some("Private"));
        assert!(repo
            .usage_display_names("b", &ids)
            .await
            .unwrap()
            .values()
            .all(|r| r.account_label.is_none()));
        for id in ["t3", "t4", "t5", "t6"] {
            assert!(rows[id].account_label.is_none());
        }
        let none = repo.usage_display_names("b", &ids).await.unwrap();
        assert!(none.values().all(|row| row.account_label.is_none()));
    }
}
