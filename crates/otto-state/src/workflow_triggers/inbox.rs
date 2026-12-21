//! Durable event inbox. A receipt becomes an admitted run reference in the same
//! transaction as the run insert. Replaying a stale receipt cannot start a run.
use super::{dberr, Error, Id, Result, TriggersRepo, Value, Workflow, WorkflowTrigger};
use chrono::Utc;
use otto_core::workflows::WorkflowRun;
use serde::{Deserialize, Serialize};
use sqlx::Row;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventStats {
    pub waiting: i64,
    pub expired: i64,
    pub overflow: i64,
    pub duplicates: i64,
    pub overlap_sha: Option<String>,
    pub no_op_runs: i64,
}

#[derive(Debug, Serialize)]
struct ReviewIdentity<'a> {
    workspace_id: &'a str,
    review_id: &'a str,
    repo_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pr: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    head_sha: Option<&'a str>,
}

pub enum Delivery<'a> {
    Incoming {
        digest: &'a str,
        review_id: Option<&'a str>,
    },
    Waiting(i64),
}

pub enum Admission {
    Started(Box<WorkflowRun>),
    Waiting,
    Duplicate,
    Rejected(&'static str),
}

impl TriggersRepo {
    /// The listener checks once on restart and sleeps when its inbox empties.
    pub async fn has_waiting_events(&self) -> Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM workflow_event_deliveries WHERE run_id IS NULL)",
        )
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("check event inbox"))
    }

    /// Only the oldest eligible delivery per workflow. Clean up obsolete
    /// receipts even while a long-running workflow still holds its slot.
    pub async fn waiting_events(&self) -> Result<Vec<(i64, Id)>> {
        let now = Utc::now().timestamp();
        let rows = sqlx::query_as::<_, (i64, Id, bool)>(
            "SELECT d.seq,t.id,d.expires_at<=? FROM workflow_event_deliveries d
             JOIN workflow_triggers t ON d.trigger_id=t.id JOIN workflows w ON w.id=t.workflow_id
             WHERE d.run_id IS NULL AND (d.expires_at<=? OR d.generation!=t.admission_generation
               OR t.enabled=0 OR d.workflow_version!=w.version) ORDER BY d.seq LIMIT 128",
        )
        .bind(now)
        .bind(now)
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("find stale events"))?;
        if !rows.is_empty() {
            let mut tx = self
                .pool
                .begin_with("BEGIN IMMEDIATE")
                .await
                .map_err(dberr("expire events"))?;
            for (seq, id, expired) in rows {
                if sqlx::query(
                    "DELETE FROM workflow_event_deliveries WHERE seq=? AND run_id IS NULL",
                )
                .bind(seq)
                .execute(&mut *tx)
                .await
                .map_err(dberr("expire event"))?
                .rows_affected()
                    == 1
                {
                    sqlx::query(
                        "UPDATE workflow_triggers SET event_expired=event_expired+?,
                         last_fired_at=?, last_outcome='rejected', last_detail=? WHERE id=?",
                    )
                    .bind(expired)
                    .bind(Utc::now().to_rfc3339())
                    .bind(if expired {
                        "Queued event expired"
                    } else {
                        "Queued event discarded after trigger or workflow change"
                    })
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(dberr("record stale event"))?;
                }
            }
            tx.commit().await.map_err(dberr("commit expired events"))?;
        }
        // SQLite's single MIN selects the corresponding trigger id.
        sqlx::query_as(
            "SELECT MIN(d.seq),t.id FROM workflow_event_deliveries d
             JOIN workflow_triggers t ON d.trigger_id=t.id
             WHERE d.run_id IS NULL AND t.enabled=1 AND d.generation=t.admission_generation
               AND NOT EXISTS (SELECT 1 FROM workflow_runs r WHERE r.workflow_id=t.workflow_id
                   AND r.status IN ('pending','running'))
             GROUP BY t.workflow_id ORDER BY MIN(d.seq) LIMIT 32",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("find waiting events"))
    }

    pub async fn admit_event(
        &self,
        trigger: &WorkflowTrigger,
        wf: &Workflow,
        mut input: Value,
        delivery: Delivery<'_>,
    ) -> Result<Admission> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(dberr("begin event admission"))?;
        let valid: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM workflow_triggers t
            JOIN workflows w ON w.id=t.workflow_id WHERE t.id=? AND t.kind='event' AND t.enabled=1
            AND t.admission_generation=? AND w.id=? AND w.workspace_id=? AND w.version=?)",
        )
        .bind(&trigger.id)
        .bind(trigger.admission_generation)
        .bind(&wf.id)
        .bind(&wf.workspace_id)
        .bind(wf.version)
        .fetch_one(&mut *tx)
        .await
        .map_err(dberr("check event settings"))?;
        if !valid {
            return Err(Error::Conflict(
                "Trigger or workflow changed before admission".into(),
            ));
        }
        let now = Utc::now().timestamp();
        let queue = trigger.spec["queue_if_busy"] == true;
        let (seq, digest, review_id, expires, saved_repo, saved_head) = match delivery {
            Delivery::Incoming { digest, review_id } => {
                let age = trigger.spec["max_queue_minutes"]
                    .as_i64()
                    .or(queue.then_some(60));
                (
                    None,
                    digest.to_owned(),
                    review_id.map(str::to_owned),
                    age.map(|m| now + m.clamp(1, 1440) * 60),
                    None,
                    None,
                )
            }
            Delivery::Waiting(seq) => {
                let Some(row) = sqlx::query(
                    "SELECT digest,review_id,expires_at,repo_id,head_sha
                  FROM workflow_event_deliveries WHERE seq=? AND run_id IS NULL AND trigger_id=?
                    AND generation=? AND workflow_version=? AND expires_at>?",
                )
                .bind(seq)
                .bind(&trigger.id)
                .bind(trigger.admission_generation)
                .bind(wf.version)
                .bind(now)
                .fetch_optional(&mut *tx)
                .await
                .map_err(dberr("revalidate waiting event"))?
                else {
                    return Ok(Admission::Waiting);
                };
                (
                    Some(seq),
                    row.get("digest"),
                    row.get("review_id"),
                    row.get("expires_at"),
                    row.get::<Option<String>, _>("repo_id"),
                    row.get::<Option<String>, _>("head_sha"),
                )
            }
        };
        let mut repo = None;
        let mut head = None;
        // Scope the exact review through its CURRENT registered repository.
        // A deleted/moved review must never be substituted with a recent PR.
        if let Some(id) = &review_id {
            // A review_run node emits its own status events. Replaying them
            // after this workflow finishes would create an endless run chain.
            // Match the launch checkpoint via idx_wf_checkpoints_review_id.
            let self_generated: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM workflow_checkpoints c JOIN workflow_runs w ON w.id=c.run_id
                 WHERE json_valid(c.checkpoint_json) AND json_extract(c.checkpoint_json,'$.output.review_id') IS NOT NULL
                   AND (CASE WHEN json_valid(c.checkpoint_json) THEN json_extract(c.checkpoint_json,'$.output.review_id') END)=?
                   AND c.node_id LIKE '%#review.%' AND w.workflow_id=?)")
                .bind(id).bind(&wf.id).fetch_one(&mut *tx).await.map_err(dberr("check review origin"))?;
            let target = sqlx::query_as::<_, (Id, i64, Option<String>)>(
                "SELECT r.repo_id,r.pr_number,c.head_sha FROM pr_reviews r
                 JOIN repos g ON g.id=r.repo_id LEFT JOIN review_run_context c ON c.review_id=r.id
                 WHERE r.id=? AND g.workspace_id=?",
            )
            .bind(id)
            .bind(&wf.workspace_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(dberr("resolve event review"))?
            .map(|(repo, pr, sha)| {
                (
                    repo,
                    pr,
                    sha.filter(|s| {
                        (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
                    }),
                )
            })
            .filter(|(repo, _, head)| {
                !self_generated
                    && (seq.is_none() || (saved_repo.as_ref() == Some(repo) && &saved_head == head))
            });
            let Some((repo_id, pr, sha)) = target else {
                if let Some(seq) = seq {
                    sqlx::query("DELETE FROM workflow_event_deliveries WHERE seq=?")
                        .bind(seq)
                        .execute(&mut *tx)
                        .await
                        .map_err(dberr("remove unavailable review"))?;
                    tx.commit()
                        .await
                        .map_err(dberr("commit unavailable review"))?;
                }
                return Ok(Admission::Rejected(if self_generated {
                    "This workflow started the review. Recursive trigger skipped"
                } else {
                    "Review is unavailable or changed in this workspace"
                }));
            };
            input["event"] = serde_json::json!(ReviewIdentity {
                workspace_id: &wf.workspace_id,
                review_id: id,
                repo_id: &repo_id,
                pr: (pr > 0).then_some(pr),
                head_sha: sha.as_deref()
            });
            repo = Some(repo_id);
            head = sha;
        }
        let busy: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM workflow_runs
            WHERE workflow_id=? AND status IN ('pending','running'))",
        )
        .bind(&wf.id)
        .fetch_one(&mut *tx)
        .await
        .map_err(dberr("check workflow overlap"))?;
        if busy && seq.is_some() {
            return Ok(Admission::Waiting);
        }
        if seq.is_none() && head.is_some() {
            // Record both sides even if the second delivery is refused as busy.
            sqlx::query("UPDATE workflow_triggers SET event_overlap=?1 WHERE workflow_id=?2 AND enabled=1
                AND (id=?3 OR id IN (SELECT trigger_id FROM workflow_event_deliveries
                  WHERE repo_id=?4 AND head_sha=?1 AND workflow_version=?5
                  AND generation=workflow_triggers.admission_generation))
                AND EXISTS(SELECT 1 FROM workflow_event_deliveries d JOIN workflow_triggers t ON t.id=d.trigger_id
                  WHERE t.workflow_id=?2 AND t.id!=?3 AND t.enabled=1 AND d.repo_id=?4 AND d.head_sha=?1
                  AND d.generation=t.admission_generation AND d.workflow_version=?5)")
                .bind(&head).bind(&wf.id).bind(&trigger.id).bind(&repo).bind(wf.version)
                .execute(&mut *tx).await.map_err(dberr("record revision overlap"))?;
        }
        let mut waiting = false;
        if seq.is_none() && queue {
            let duplicate: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM workflow_event_deliveries d
                 LEFT JOIN workflow_runs r ON r.id=d.run_id WHERE d.trigger_id=? AND d.generation=?
                 AND d.workflow_version=? AND d.digest=? AND d.head_sha IS ?
                 AND ((d.run_id IS NULL AND d.expires_at>?) OR r.status IN ('pending','running')))",
            )
            .bind(&trigger.id)
            .bind(trigger.admission_generation)
            .bind(wf.version)
            .bind(&digest)
            .bind(&head)
            .bind(now)
            .fetch_one(&mut *tx)
            .await
            .map_err(dberr("check duplicate event"))?;
            if duplicate {
                sqlx::query(
                    "UPDATE workflow_triggers SET event_duplicates=event_duplicates+1 WHERE id=?",
                )
                .bind(&trigger.id)
                .execute(&mut *tx)
                .await
                .map_err(dberr("record duplicate"))?;
                tx.commit().await.map_err(dberr("commit duplicate"))?;
                return Ok(Admission::Duplicate);
            }
            let depth: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM workflow_event_deliveries WHERE trigger_id=? AND run_id IS NULL")
                .bind(&trigger.id).fetch_one(&mut *tx).await.map_err(dberr("check inbox capacity"))?;
            if depth >= 16 {
                sqlx::query(
                    "UPDATE workflow_triggers SET event_overflow=event_overflow+1 WHERE id=?",
                )
                .bind(&trigger.id)
                .execute(&mut *tx)
                .await
                .map_err(dberr("record overflow"))?;
                tx.commit().await.map_err(dberr("commit overflow"))?;
                return Ok(Admission::Rejected(
                    "Event inbox full (16 waiting). New delivery skipped",
                ));
            }
            waiting = busy || depth > 0;
        } else if busy {
            tx.commit().await.map_err(dberr("commit overlap"))?;
            return Ok(Admission::Rejected(
                "previous run of this workflow still active",
            ));
        }
        let seq = if let Some(seq) = seq {
            seq
        } else {
            sqlx::query("INSERT INTO workflow_event_deliveries
                (trigger_id,generation,workflow_version,digest,review_id,repo_id,head_sha,expires_at)
                VALUES (?,?,?,?,?,?,?,?)")
                .bind(&trigger.id).bind(trigger.admission_generation).bind(wf.version).bind(digest)
                .bind(review_id).bind(repo).bind(head).bind(expires)
                .execute(&mut *tx).await.map_err(dberr("receive event"))?.last_insert_rowid()
        };
        if waiting {
            tx.commit().await.map_err(dberr("commit waiting event"))?;
            return Ok(Admission::Waiting);
        }
        if let Some(deadline) = expires {
            input["trigger_deadline"] = deadline.into();
        }
        let run = crate::WorkflowsRepo::insert_run_scoped(
            &mut tx,
            &wf.id,
            &wf.workspace_id,
            &input,
            None,
            Some(wf.version),
            None,
        )
        .await?;
        sqlx::query("UPDATE workflow_event_deliveries SET run_id=? WHERE seq=?")
            .bind(&run.id)
            .bind(seq)
            .execute(&mut *tx)
            .await
            .map_err(dberr("consume event"))?;
        sqlx::query("DELETE FROM workflow_event_deliveries WHERE seq IN (SELECT seq FROM workflow_event_deliveries
                    WHERE trigger_id=? AND run_id IS NOT NULL ORDER BY seq DESC LIMIT -1 OFFSET 20)")
            .bind(&trigger.id).execute(&mut *tx).await.map_err(dberr("trim event history"))?;
        tx.commit().await.map_err(dberr("commit event admission"))?;
        Ok(Admission::Started(Box::new(run)))
    }

    pub(super) async fn load_event_stats(
        &self,
        workflow_id: &Id,
        triggers: &mut [WorkflowTrigger],
    ) -> Result<()> {
        // Require successful runs with at least one skipped action and no
        // executed actions, comparing only the current graph and trigger revision.
        // A conflicting delivery can be refused while busy, leaving a stamp
        // but no receipt of its own. Require two live stamps and at least one
        // current receipt. Edits reset that trigger's stamp in the same write
        // as its generation. Deleting or pausing it clears the peer's warning.
        let rows = sqlx::query("WITH actions AS MATERIALIZED (
                SELECT n.value->>'$.id' AS id FROM workflows w, json_each(w.graph_json,'$.nodes') n
                WHERE w.id=?1 AND n.value->>'$.kind' NOT IN ('manual_trigger','condition','loop','end'))
            , overlaps AS MATERIALIZED (
                SELECT a.event_overlap AS sha
                FROM workflow_triggers a JOIN workflows w ON w.id=a.workflow_id
                LEFT JOIN workflow_event_deliveries d ON d.trigger_id=a.id
                    AND d.generation=a.admission_generation AND d.workflow_version=w.version
                    AND d.head_sha=a.event_overlap
                WHERE a.workflow_id=?1 AND a.kind='event' AND a.enabled=1 AND a.event_overlap IS NOT NULL
                GROUP BY a.event_overlap HAVING COUNT(DISTINCT a.id)>1 AND COUNT(d.seq)>0)
            SELECT t.id,t.event_overflow,t.event_expired,t.event_duplicates,
            CASE WHEN t.enabled=1 AND t.event_overlap IN (SELECT sha FROM overlaps)
                THEN t.event_overlap END AS event_overlap,
            COUNT(CASE WHEN d.seq IS NOT NULL AND d.run_id IS NULL THEN 1 END) AS waiting,
            SUM(CASE WHEN r.status='success' AND d.generation=t.admission_generation AND d.workflow_version=w.version
                AND json_valid(r.progress_json) THEN (SELECT COUNT(*)>0 AND MIN(p.value->>'$.status'='skipped')
                    FROM json_each(r.progress_json) p WHERE p.value->>'$.node_id' IN (SELECT id FROM actions))
                ELSE 0 END) AS no_ops
            FROM workflow_triggers t JOIN workflows w ON w.id=t.workflow_id
            LEFT JOIN workflow_event_deliveries d ON d.trigger_id=t.id
            LEFT JOIN workflow_runs r ON r.id=d.run_id
            WHERE t.workflow_id=?1 AND t.kind='event' GROUP BY t.id")
            .bind(workflow_id).fetch_all(&self.pool).await.map_err(dberr("read event history"))?;
        for row in rows {
            if let Some(t) = triggers
                .iter_mut()
                .find(|t| t.id == row.get::<String, _>("id"))
            {
                t.event_stats = Some(EventStats {
                    waiting: row.get("waiting"),
                    overflow: row.get("event_overflow"),
                    expired: row.get("event_expired"),
                    duplicates: row.get("event_duplicates"),
                    overlap_sha: row.get("event_overlap"),
                    no_op_runs: row.get("no_ops"),
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GitStore, NewRepo, NewWorkflowTrigger, ReviewsRepo, WorkflowsRepo};
    use otto_core::workflows::RunStatus;
    use serde_json::json;

    async fn fixture(queue: bool) -> (TriggersRepo, Workflow, WorkflowTrigger) {
        let pool = super::super::tests::mem_pool().await;
        let wf = WorkflowsRepo::new(pool.clone()).create(&"ws".into(), "test", "", "",
            &serde_json::from_value(json!({"nodes":[{"id":"start","kind":"manual_trigger"},{"id":"write","kind":"api_run"}]})).unwrap(),
            &"user".into()).await.unwrap();
        let repo = TriggersRepo::new(pool);
        let trigger = repo
            .create(NewWorkflowTrigger {
                workflow_id: wf.id.clone(),
                kind: "event".into(),
                enabled: true,
                spec: json!({"event_kind":"review_changed", "queue_if_busy": queue}),
            })
            .await
            .unwrap();
        (repo, wf, trigger)
    }

    fn incoming(id: &str) -> Delivery<'_> {
        Delivery::Incoming {
            digest: id,
            review_id: Some(id),
        }
    }

    async fn review(repo: &TriggersRepo, ws: &str, pr: u64) -> Id {
        let git = GitStore::new(repo.pool.clone())
            .create_repo(NewRepo {
                workspace_id: ws.into(),
                name: "demo".into(),
                path: format!("/demo/{ws}"),
                provider: None,
                remote_url: None,
                git_account_id: None,
            })
            .await
            .unwrap();
        let reviews = ReviewsRepo::new(repo.pool.clone());
        let review = reviews.create_review(&git.id, pr).await.unwrap();
        reviews
            .set_run_context(
                &review.id,
                &crate::ReviewRunContext {
                    head_sha: Some("0123456789abcdef".into()),
                    cwd: Some("/secret".into()),
                    source_branch: Some("private".into()),
                },
            )
            .await
            .unwrap();
        review.id
    }

    #[tokio::test]
    async fn exact_review_identity_is_scoped_and_not_a_copy_of_the_payload() {
        let (repo, wf, trigger) = fixture(false).await;
        let a = review(&repo, "ws", 7).await;
        let b = review(&repo, "ws", 8).await;
        let c = review(&repo, "ws", 7).await;
        let other = review(&repo, "elsewhere", 9).await;
        for (id, pr) in [(&a, 7), (&b, 8), (&c, 7)] {
            let Admission::Started(run) = repo
                .admit_event(&trigger, &wf, json!({}), incoming(id))
                .await
                .unwrap()
            else {
                panic!("missing run")
            };
            assert_eq!(run.input["event"]["review_id"], *id);
            assert_eq!(run.input["event"]["workspace_id"], "ws");
            assert_eq!(run.input["event"]["pr"], pr);
            assert_eq!(run.input["event"].as_object().unwrap().len(), 5);
            assert!(!run.input.to_string().contains("private"));
            assert!(matches!(
                repo.admit_event(&trigger, &wf, json!({}), incoming(&b))
                    .await
                    .unwrap(),
                Admission::Rejected(_)
            ));
            let skipped =
                serde_json::from_value(json!({"node_id":"write", "status":"skipped"})).unwrap();
            WorkflowsRepo::new(repo.pool.clone())
                .update_run(&run.id, RunStatus::Success, &[skipped], None, true)
                .await
                .unwrap();
        }
        assert!(matches!(
            repo.admit_event(&trigger, &wf, json!({}), incoming(&other))
                .await
                .unwrap(),
            Admission::Rejected(_)
        ));
        assert_eq!(
            repo.list(&wf.id).await.unwrap()[0]
                .event_stats
                .as_ref()
                .unwrap()
                .no_op_runs,
            3
        );
    }

    #[tokio::test]
    async fn event_inbox_deduplicates_recovers_and_never_replays_a_receipt() {
        let (repo, wf, t) = fixture(true).await;
        let a = review(&repo, "ws", 3).await;
        let b = review(&repo, "ws", 4).await;
        let Admission::Started(run) = repo
            .admit_event(&t, &wf, json!({}), incoming(&a))
            .await
            .unwrap()
        else {
            panic!()
        };
        for (id, duplicate) in [(&a, true), (&b, false), (&b, true)] {
            let outcome = repo
                .admit_event(&t, &wf, json!({}), incoming(id))
                .await
                .unwrap();
            assert!(matches!(
                (outcome, duplicate),
                (Admission::Waiting, false) | (Admission::Duplicate, true)
            ));
        }
        let stats = repo
            .list(&wf.id)
            .await
            .unwrap()
            .remove(0)
            .event_stats
            .unwrap();
        assert_eq!((stats.waiting, stats.duplicates), (1, 2));
        assert!(repo.waiting_events().await.unwrap().is_empty());
        WorkflowsRepo::new(repo.pool.clone())
            .update_run(&run.id, RunStatus::Success, &[], None, true)
            .await
            .unwrap();
        let repo = TriggersRepo::new(repo.pool.clone());
        let seq = repo.waiting_events().await.unwrap()[0].0;
        let Admission::Started(run) = repo
            .admit_event(&t, &wf, json!({}), Delivery::Waiting(seq))
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(run.input["event"]["review_id"], b);
        assert!(run.input["trigger_deadline"].is_i64());
        assert!(matches!(
            repo.admit_event(&t, &wf, json!({}), Delivery::Waiting(seq))
                .await
                .unwrap(),
            Admission::Waiting
        ));
        assert_eq!(
            WorkflowsRepo::new(repo.pool.clone())
                .list_runs(&wf.id)
                .await
                .unwrap()
                .len(),
            2
        );
    }

    #[tokio::test]
    async fn own_review_event_never_feeds_the_inbox() {
        let (repo, wf, t) = fixture(true).await;
        let id = review(&repo, "ws", 8).await;
        let run = crate::WorkflowsRepo::new(repo.pool.clone())
            .create_run(&wf.id, &wf.workspace_id, &json!({}), None)
            .await
            .unwrap();
        sqlx::query("INSERT INTO workflow_checkpoints(run_id,node_id,checkpoint_json) VALUES (?, 'a#review.1', ?)")
            .bind(run.id).bind(json!({"output":{"review_id":id}}).to_string())
            .execute(&repo.pool).await.unwrap();
        assert!(
            matches!(repo.admit_event(&t,&wf,json!({}),incoming(&id)).await.unwrap(),
            Admission::Rejected(reason) if reason.contains("Recursive"))
        );
        assert!(!repo.has_waiting_events().await.unwrap());
    }

    #[tokio::test]
    async fn revision_overlap_requires_two_live_triggers_even_when_busy() {
        let (repo, wf, first) = fixture(false).await;
        let id = review(&repo, "ws", 2).await;
        assert!(matches!(
            repo.admit_event(&first, &wf, json!({}), incoming(&id))
                .await
                .unwrap(),
            Admission::Started(_)
        ));
        let second = repo
            .create(NewWorkflowTrigger {
                workflow_id: wf.id.clone(),
                kind: "event".into(),
                spec: first.spec.clone(),
                enabled: true,
            })
            .await
            .unwrap();
        let warnings = || async {
            repo.list(&wf.id)
                .await
                .unwrap()
                .into_iter()
                .filter_map(|t| t.event_stats.unwrap().overlap_sha)
                .count()
        };
        assert!(matches!(
            repo.admit_event(&second, &wf, json!({}), incoming(&id))
                .await
                .unwrap(),
            Admission::Rejected(_)
        ));
        assert_eq!(warnings().await, 2);
        let mut spec = second.spec.clone();
        spec["filter_json"] = json!({"status":"done"});
        let edited = repo.update(&second.id, Some(spec), None).await.unwrap();
        assert_eq!(warnings().await, 0);
        assert!(matches!(
            repo.admit_event(&edited, &wf, json!({}), incoming(&id))
                .await
                .unwrap(),
            Admission::Rejected(_)
        ));
        assert_eq!(warnings().await, 2);
        repo.delete(&edited.id).await.unwrap();
        assert_eq!(warnings().await, 0);
    }

    #[tokio::test]
    async fn bounded_queue_records_revision_overlap_overflow_expiry_and_pause() {
        let (repo, wf, t) = fixture(true).await;
        let b = repo
            .create(NewWorkflowTrigger {
                workflow_id: wf.id.clone(),
                kind: "event".into(),
                spec: t.spec.clone(),
                enabled: true,
            })
            .await
            .unwrap();
        let a = review(&repo, "ws", 1).await;
        let Admission::Started(run) = repo
            .admit_event(&t, &wf, json!({}), incoming(&a))
            .await
            .unwrap()
        else {
            panic!()
        };
        for i in 0..17 {
            let outcome = repo
                .admit_event(
                    &b,
                    &wf,
                    json!({}),
                    Delivery::Incoming {
                        digest: &format!("event-{i}"),
                        review_id: Some(&a),
                    },
                )
                .await
                .unwrap();
            if i < 16 {
                assert!(matches!(outcome, Admission::Waiting));
            } else {
                assert!(matches!(outcome, Admission::Rejected(_)));
            }
        }
        let stats = repo
            .list(&wf.id)
            .await
            .unwrap()
            .into_iter()
            .find(|tr| tr.id == b.id)
            .unwrap()
            .event_stats
            .unwrap();
        assert_eq!((stats.waiting, stats.overflow), (16, 1));
        assert_eq!(stats.overlap_sha.as_deref(), Some("0123456789abcdef"));
        sqlx::query("UPDATE workflow_event_deliveries SET expires_at=0 WHERE seq=(SELECT MIN(seq) FROM workflow_event_deliveries WHERE run_id IS NULL)")
            .execute(&repo.pool).await.unwrap();
        assert!(repo.waiting_events().await.unwrap().is_empty());
        repo.update(&b.id, None, Some(false)).await.unwrap();
        assert!(repo.waiting_events().await.unwrap().is_empty());
        let stats = repo
            .list(&wf.id)
            .await
            .unwrap()
            .into_iter()
            .find(|tr| tr.id == b.id)
            .unwrap()
            .event_stats
            .unwrap();
        assert_eq!((stats.waiting, stats.expired), (0, 1));
        assert!(repo.list(&wf.id).await.unwrap().iter().all(|tr| tr
            .event_stats
            .as_ref()
            .unwrap()
            .overlap_sha
            .is_none()));
        repo.update(&b.id, None, Some(true)).await.unwrap();
        assert!(repo.list(&wf.id).await.unwrap().iter().all(|tr| tr
            .event_stats
            .as_ref()
            .unwrap()
            .overlap_sha
            .is_none()));
        assert_eq!(
            WorkflowsRepo::new(repo.pool.clone())
                .get_run(&run.id)
                .await
                .unwrap()
                .status,
            RunStatus::Pending
        );
    }
}
