//! Review queue and scoped unlock notices. No script or credential in a notice.
use super::*;
use otto_core::domain::{NoticeKind, NoticeSeverity};
use otto_state::{DbPool, NewNotice};
use serde::Serialize;
use sqlparser::{
    ast::visit_relations,
    dialect::{MySqlDialect, PostgreSqlDialect},
    parser::Parser,
};
use std::{collections::BTreeSet, ops::ControlFlow};

#[derive(Serialize)]
pub struct Overlap {
    pub title: String,
    pub objects: Vec<String>,
}

fn relations(sql: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let Ok(ast) = Parser::parse_sql(&MySqlDialect {}, sql)
        .or_else(|_| Parser::parse_sql(&PostgreSqlDialect {}, sql))
    {
        let _: ControlFlow<()> = visit_relations(&ast, |name| {
            if let Some(id) = name.0.last().and_then(|part| part.as_ident()) {
                out.insert(id.value.to_lowercase());
            }
            ControlFlow::Continue(())
        });
    }
    out
}

pub async fn visible(pool: &DbPool, user: &User, change: &DatabaseChange) -> bool {
    for target in &change.targets {
        let mut allowed = false;
        for op in ["change_submit", "change_approve", "change_execute"] {
            if authorize_targets(pool, user, std::slice::from_ref(target), op)
                .await
                .is_ok()
            {
                allowed = true;
                break;
            }
        }
        if !allowed {
            return false;
        }
    }
    !change.targets.is_empty()
}

pub async fn list(pool: &DbPool, user: &User, change: &DatabaseChange) -> Result<Vec<Overlap>> {
    let repo = DatabaseChangesRepo::new(pool.clone());
    let names = relations(&change.script);
    let mut cursor = String::new();
    let mut out = Vec::new();
    if names.is_empty() {
        return Ok(out);
    }
    loop {
        let peers = repo.queue_peers(change, &cursor, false).await?;
        let last = peers.len() < 32;
        for peer in peers {
            cursor.clone_from(&peer.id);
            let objects: Vec<_> = names
                .intersection(&relations(&peer.script))
                .cloned()
                .collect();
            if !objects.is_empty() && visible(pool, user, &peer).await {
                out.push(Overlap {
                    title: peer.title,
                    objects,
                });
            }
        }
        if last {
            break;
        }
    }
    Ok(out)
}

/// A completed or reconciled rollout can make several authors' drafts
/// dispatchable. Re-check the entire target set and the author's current grant.
pub async fn unlocked(pool: &DbPool, change: &DatabaseChange) -> Result<Vec<NewNotice>> {
    let repo = DatabaseChangesRepo::new(pool.clone());
    let users = UsersRepo::new(pool.clone());
    let mut cursor = String::new();
    let mut out = Vec::new();
    loop {
        let peers = repo.queue_peers(change, &cursor, true).await?;
        let last = peers.len() < 32;
        for peer in peers {
            cursor.clone_from(&peer.id);
            if repo.target_locked(&peer).await? {
                continue;
            }
            let Ok(user) = users.get(&peer.author_id).await else {
                continue;
            };
            if authorize_targets(pool, &user, &peer.targets, "change_submit")
                .await
                .is_err()
            {
                continue;
            }
            out.push(NewNotice {
                user_id: Some(peer.author_id),
                kind: NoticeKind::System,
                severity: NoticeSeverity::Info,
                source_key: Some(format!("db-target-unlocked:{}:{}", peer.id, change.id)),
                title: "Database target available".into(),
                body: format!(
                    "All targets for “{}” are available. Review revision {} in Database changes.",
                    peer.title, peer.revision
                ),
                action: None,
            });
        }
        if last {
            break;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn different_quoting_and_qualification_still_match() {
        let a = relations("UPDATE shop.orders SET active=1 WHERE id=7");
        let b = relations("DELETE FROM \"orders\" WHERE id=10");
        assert!(a.contains("orders"));
        assert_eq!(a, b);
    }

    #[tokio::test]
    async fn notices_are_scoped_and_wait_for_reconciliation() {
        use otto_core::domain::Environment;
        use otto_state::{database_changes::TargetSnapshot, NewConnection};
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("locks.db"))
            .await
            .unwrap();
        let author = UsersRepo::new(pool.clone())
            .create("author", "hash", "Author", true)
            .await
            .unwrap();
        let conn = ConnectionsRepo::new(pool.clone())
            .create(NewConnection {
                workspace_id: None,
                name: "Fixture".into(),
                kind: ConnectionKind::Mysql,
                params: serde_json::json!({"host":"fixture.invalid"}),
                secret_ref: None,
                first_command: None,
                section_id: None,
                environment: Environment::Prod,
                read_only: false,
                created_by: author.id.clone(),
            })
            .await
            .unwrap();
        let target = ChangeTarget {
            connection_id: conn.id,
            node: "db:shop".into(),
        };
        let input = ChangeInput {
            title: "Stock".into(),
            description: String::new(),
            targets: vec![target.clone()],
            script: "UPDATE orders SET active=1".into(),
        };
        let snapshots = [TargetSnapshot {
            target,
            environment: "prod".into(),
            policy_revision: 1,
            connection_fingerprint: "fixture".into(),
        }];
        let repo = DatabaseChangesRepo::new(pool.clone());
        let peer = repo.create(&input, &author.id, &author.id).await.unwrap();
        let change = repo.create(&input, "a", "a").await.unwrap();
        let change = repo
            .validate(&change, "exec", &snapshots, "a", "a")
            .await
            .unwrap();
        let change = repo
            .transition(&change, "awaiting_review", "a", "a", "")
            .await
            .unwrap();
        let change = repo
            .transition(&change, "approved", "b", "b", "")
            .await
            .unwrap();
        assert_eq!(
            list(&pool, &author, &peer).await.unwrap()[0].objects,
            ["orders"]
        );
        let attempts = repo
            .claim(&change, &snapshots, "exec", "exec")
            .await
            .unwrap();
        let attempt = &attempts[0].id;
        repo.start_attempt(attempt).await.unwrap();
        repo.finish_attempt(attempt, false).await.unwrap();
        let unknown = repo.finish(&change.id, "exec", "exec").await.unwrap();
        assert!(unlocked(&pool, &unknown).await.unwrap().is_empty());
        let done = repo
            .reconcile(
                &unknown,
                attempt,
                "failed",
                "Verified no change",
                "exec",
                "exec",
            )
            .await
            .unwrap();
        let notices = unlocked(&pool, &done).await.unwrap();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].user_id.as_deref(), Some(author.id.as_str()));
        assert!(!notices[0].body.contains("UPDATE"));
    }
}
