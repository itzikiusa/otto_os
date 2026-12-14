use super::*;
use crate::{store, ScanTrigger};

#[tokio::test]
async fn bulk_review_is_atomic_and_preserves_concurrent_work() {
    let pool = otto_state::db::test_pool().await;
    sqlx::query("INSERT INTO ide_named_projects (id) VALUES ('p')")
        .execute(&pool)
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("a.txt"), "first\nsecond\n").unwrap();
    let scan = store::insert(&pool, "p", ScanTrigger::Manual, &[])
        .await
        .unwrap();
    let findings = remember(
        &pool,
        &scan.id,
        vec![root.clone()],
        vec![row(&root, 1), row(&root, 2)],
    )
    .await
    .unwrap();
    let ids: Vec<_> = findings.iter().map(|f| f.fingerprint.clone()).collect();
    store::finish(
        &pool,
        &scan.id,
        Ok(store::JobOutput {
            findings,
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    review(
        &pool,
        "p",
        &scan.id,
        &ids[1],
        FindingDecision::InProgress {
            repo_id: "r".into(),
            number: 9,
        },
        None,
    )
    .await
    .unwrap();
    for stale in [
        FindingDecision::NotRelevant {
            reason: "old tab".into(),
            false_positive: false,
        },
        FindingDecision::InProgress {
            repo_id: "r".into(),
            number: 10,
        },
    ] {
        assert!(matches!(
            review(&pool, "p", &scan.id, &ids[1], stale, None).await,
            Err(Error::Conflict(_))
        ));
    }
    review(
        &pool,
        "p",
        &scan.id,
        &ids[1],
        FindingDecision::InProgress {
            repo_id: "r".into(),
            number: 9,
        },
        None,
    )
    .await
    .unwrap();
    assert!(matches!(
        dismiss(&pool, "p", &scan.id, &ids, "dismiss", false).await,
        Err(Error::Conflict(_))
    ));
    let a = store::detail(&pool, "p", &scan.id)
        .await
        .unwrap()
        .annotations;
    assert!(a.suppressions.is_empty());
    assert_eq!(a.in_progress[&ids[1]].number, 9);
    dismiss(&pool, "p", &scan.id, &ids[..1], "reviewed", true)
        .await
        .unwrap();
    let a = store::detail(&pool, "p", &scan.id)
        .await
        .unwrap()
        .annotations;
    assert_eq!(a.suppressions[&ids[0]], "reviewed");
    assert!(a.false_positives.contains(&ids[0]));
    let counts = review_status(&pool, "p", &scan.id, &[root]).await.unwrap();
    assert_eq!(
        (
            counts.total,
            counts.open,
            counts.in_progress,
            counts.not_relevant,
            counts.false_positives
        ),
        (2, 0, 1, 1, 1)
    );
    assert!(!counts.scope_changed);
}

#[tokio::test]
async fn reports_without_occurrence_keys_cannot_share_new_decisions_by_fingerprint() {
    let pool = otto_state::db::test_pool().await;
    sqlx::query("INSERT INTO ide_named_projects (id) VALUES ('p')")
        .execute(&pool)
        .await
        .unwrap();
    let mut ids = Vec::new();
    let original = row(Path::new("/example"), 1);
    let fp = original.fingerprint.clone();
    for version in ["1", "2"] {
        let scan = store::insert(&pool, "p", ScanTrigger::Manual, &[])
            .await
            .unwrap();
        let mut finding = original.clone();
        finding.installed_version = Some(version.to_string());
        store::finish(
            &pool,
            &scan.id,
            Ok(store::JobOutput {
                findings: vec![finding],
                ..Default::default()
            }),
        )
        .await
        .unwrap();
        ids.push(scan.id);
    }
    dismiss(
        &pool,
        "p",
        &ids[0],
        std::slice::from_ref(&fp),
        "fixture",
        true,
    )
    .await
    .unwrap();
    let next = store::detail(&pool, "p", &ids[1])
        .await
        .unwrap()
        .annotations;
    assert!(next.suppressions.is_empty() && next.false_positives.is_empty());
    review(
        &pool,
        "p",
        &ids[1],
        &fp,
        FindingDecision::InProgress {
            repo_id: "repo".into(),
            number: 77,
        },
        None,
    )
    .await
    .unwrap();
    let first = store::detail(&pool, "p", &ids[0])
        .await
        .unwrap()
        .annotations;
    assert_eq!(first.suppressions[&fp], "fixture");
    assert!(first.false_positives.contains(&fp) && first.in_progress.is_empty());
    review(
        &pool,
        "p",
        &ids[0],
        &fp,
        FindingDecision::Reopen,
        Some(FindingDecision::NotRelevant {
            reason: "fixture".into(),
            false_positive: true,
        }),
    )
    .await
    .unwrap();
    let next = store::detail(&pool, "p", &ids[1])
        .await
        .unwrap()
        .annotations;
    assert_eq!(next.in_progress[&fp].number, 77);
    let first = store::detail(&pool, "p", &ids[0])
        .await
        .unwrap()
        .annotations;
    assert!(first.false_positives.is_empty() && first.suppressions.is_empty());
}

#[test]
fn ordinary_reasons_never_imply_a_false_positive() {
    let legacy: FindingDecision =
        serde_json::from_str(r#"{"state":"not_relevant","reason":"false positive?"}"#).unwrap();
    assert!(matches!(
        legacy,
        FindingDecision::NotRelevant {
            false_positive: false,
            ..
        }
    ));
}

fn row(root: &Path, line: u64) -> Finding {
    serde_json::from_value(serde_json::json!({
        "fingerprint":format!("{line:064x}"), "check":"sast","engine":"fixture","severity":"medium",
        "root":root,"path":"a.txt","line":line,"rule":"fixture", "title":"Example", "description":"","fix":""
    })).unwrap()
}

#[test]
fn ambiguous_or_missing_evidence_never_auto_matches() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("a.txt"), "repeat\nrepeat\n").unwrap();
    let rows = vec![row(&root, 1), row(&root, 2), row(&root, 8)];
    let roots = vec![root];
    let first = keys("first", &roots, &rows);
    let second = keys("second", &roots, &rows);
    for f in rows {
        assert_ne!(first[&f.fingerprint], second[&f.fingerprint]);
    }
}

#[test]
fn review_identity_tracks_reported_version_and_evidence_across_repo_reordering() {
    let mut f = row(Path::new("/mock"), 1);
    f.check = Check::Vulnerability;
    f.package_name = Some("fixture".into());
    f.installed_version = Some("1.0".into());
    f.cwe_ids = vec!["A".into(), "B".into()];
    f.reachability = Some(crate::Reachability {
        state: crate::ReachState::Called,
        truncated: false,
        steps: vec![crate::ReachStep {
            root_index: Some(1),
            symbol: Some("f".into()),
            path: Some("example".into()),
            line: Some(8),
        }],
    });
    let mut roots = vec![PathBuf::from("/mock"), PathBuf::from("/other")];
    let key = |roots: &[PathBuf], f: &Finding| {
        keys("saved", roots, std::slice::from_ref(f))[&f.fingerprint].clone()
    };
    let before = key(&roots, &f);
    roots.reverse();
    assert_ne!(key(&roots, &f), before);
    f.cwe_ids.reverse();
    let step = &mut f.reachability.as_mut().unwrap().steps[0];
    step.line = Some(65);
    step.root_index = Some(0);
    assert_eq!(key(&roots, &f), before);
    let mut changed = f.clone();
    changed.installed_version = Some("1.1".into());
    assert_ne!(key(&roots, &changed), before);
    f.reachability.as_mut().unwrap().state = crate::ReachState::DependencyOnly;
    assert_ne!(key(&roots, &f), before);
}

#[cfg(unix)]
#[test]
fn source_decisions_do_not_follow_links_or_parent_components() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("target"), "fixture").unwrap();
    std::os::unix::fs::symlink("target", root.join("alias")).unwrap();
    let mut remaining = 1024;
    for path in ["alias", "../target", "/target"] {
        assert!(reported_file(&root, path, &mut remaining).is_none());
    }
    assert_eq!(remaining, 1024);
}

async fn save(pool: &DbPool, root: &Path, line: u64, text: &str) -> String {
    std::fs::write(root.join("a.txt"), text).unwrap();
    let id = store::insert(pool, "p", ScanTrigger::Manual, &[])
        .await
        .unwrap()
        .id;
    let findings = remember(pool, &id, vec![root.into()], vec![row(root, line)])
        .await
        .unwrap();
    store::finish(
        pool,
        &id,
        Ok(store::JobOutput {
            findings,
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    id
}

#[tokio::test]
async fn decisions_follow_moved_text_but_not_edits_or_other_projects() {
    let pool = otto_state::db::test_pool().await;
    sqlx::query("INSERT INTO ide_named_projects (id) VALUES ('p'),('other')")
        .execute(&pool)
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let first = save(&pool, &root, 1, "same\n").await;
    let fp = row(&root, 1).fingerprint;
    assert!(
        review(&pool, "other", &first, &fp, FindingDecision::Reopen, None)
            .await
            .is_err()
    );
    assert!(
        review(&pool, "p", &first, "missing", FindingDecision::Reopen, None)
            .await
            .is_err()
    );
    review(
        &pool,
        "p",
        &first,
        &fp,
        FindingDecision::NotRelevant {
            reason: "example".into(),
            false_positive: true,
        },
        None,
    )
    .await
    .unwrap();
    let moved = save(&pool, &root, 2, "other\nsame\n").await;
    let next = row(&root, 2).fingerprint;
    let annotations = store::detail(&pool, "p", &moved).await.unwrap().annotations;
    assert_eq!(annotations.suppressions[&next], "example");
    assert!(annotations.false_positives.contains(&next));
    for stale in [
        FindingDecision::Reopen,
        FindingDecision::NotRelevant {
            reason: "another review".into(),
            false_positive: false,
        },
        FindingDecision::InProgress {
            repo_id: "repo".into(),
            number: 41,
        },
    ] {
        assert!(matches!(
            review(&pool, "p", &moved, &next, stale, None).await,
            Err(Error::Conflict(_))
        ));
    }
    review(
        &pool,
        "p",
        &moved,
        &next,
        FindingDecision::InProgress {
            repo_id: "repo".into(),
            number: 42,
        },
        Some(FindingDecision::NotRelevant {
            reason: "example".into(),
            false_positive: true,
        }),
    )
    .await
    .unwrap();
    let a = store::detail(&pool, "p", &first).await.unwrap().annotations;
    assert!(a.suppressions.is_empty());
    assert_eq!(a.in_progress[&fp].number, 42);
    assert!(a.false_positives.is_empty());
    let changed = save(&pool, &root, 2, "other\nchanged\n").await;
    let a = store::detail(&pool, "p", &changed)
        .await
        .unwrap()
        .annotations;
    assert!(a.in_progress.is_empty() && a.suppressions.is_empty());
    for stale in [
        FindingDecision::NotRelevant {
            reason: "example".into(),
            false_positive: true,
        },
        FindingDecision::InProgress {
            repo_id: "repo".into(),
            number: 41,
        },
    ] {
        assert!(matches!(
            review(
                &pool,
                "p",
                &first,
                &fp,
                FindingDecision::Reopen,
                Some(stale)
            )
            .await,
            Err(Error::Conflict(_))
        ));
    }
    review(
        &pool,
        "p",
        &first,
        &fp,
        FindingDecision::Reopen,
        Some(FindingDecision::InProgress {
            repo_id: "repo".into(),
            number: 42,
        }),
    )
    .await
    .unwrap();
    assert!(store::detail(&pool, "p", &moved)
        .await
        .unwrap()
        .annotations
        .in_progress
        .is_empty());
}

#[tokio::test]
async fn counts_include_each_authorized_occurrence_and_reject_incomplete_scope() {
    let pool = otto_state::db::test_pool().await;
    sqlx::query("INSERT INTO ide_named_projects (id) VALUES ('p'),('other')")
        .execute(&pool)
        .await
        .unwrap();
    let visible = PathBuf::from("/sample");
    let removed = PathBuf::from("/removed");
    let scan = store::insert(
        &pool,
        "p",
        ScanTrigger::Manual,
        &["/sample".into(), "/removed".into(), "/empty".into()],
    )
    .await
    .unwrap();
    let roots = [visible.clone(), removed.clone(), PathBuf::from("/empty")];
    let status = |project, roots| review_status(&pool, project, &scan.id, roots);
    assert!(matches!(status("p", &roots).await, Err(Error::Conflict(_))));
    let rows = vec![
        row(&visible, 1),
        row(&visible, 1),
        row(&visible, 2),
        row(&visible, 3),
        row(&visible, 4),
        row(&removed, 5),
    ];
    let ids: Vec<_> = rows.iter().map(|f| f.fingerprint.clone()).collect();
    store::finish(
        &pool,
        &scan.id,
        Ok(store::JobOutput {
            findings: rows,
            truncated: true,
            skipped: vec![crate::EngineNote {
                engine: "example".into(),
                reason: "fixture".into(),
                failed: true,
            }],
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    assert!(matches!(
        status("other", &roots).await,
        Err(Error::NotFound(_))
    ));
    let initial = status("p", &roots[..1]).await.unwrap();
    assert!(initial.scope_changed);
    assert_eq!(
        (
            initial.total,
            initial.open,
            initial.in_progress,
            initial.not_relevant
        ),
        (5, 5, 0, 0)
    );
    dismiss(&pool, "p", &scan.id, &ids[..1], "example", true)
        .await
        .unwrap();
    review(
        &pool,
        "p",
        &scan.id,
        &ids[2],
        FindingDecision::InProgress {
            repo_id: "test".into(),
            number: 7,
        },
        None,
    )
    .await
    .unwrap();
    for fp in [&ids[2], &ids[3]] {
        crate::preferences::set_suppression(&pool, "p", fp, Some("legacy"))
            .await
            .unwrap();
    }
    let all = status("p", &roots).await.unwrap();
    assert_eq!(
        (
            all.total,
            all.open,
            all.in_progress,
            all.not_relevant,
            all.false_positives
        ),
        (6, 2, 1, 3, 2)
    );
    assert!(all.truncated && !all.scope_changed);
    assert_eq!(all.skipped_engines, 1);
    let missing_empty = status("p", &roots[..2]).await.unwrap();
    assert!(missing_empty.scope_changed);
    assert_eq!(missing_empty.total, 6);
    let subset = status("p", &roots[..1]).await.unwrap();
    assert!(subset.scope_changed);
    assert_eq!(
        (subset.total, subset.open, subset.false_positives),
        (5, 1, 2)
    );
}

fn example_decision() -> FindingDecision {
    FindingDecision::NotRelevant {
        reason: "test record".into(),
        false_positive: true,
    }
}

#[tokio::test]
async fn history_survives_manual_restore_retention_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let db = root.join("reviews.sqlite");
    let pool = otto_state::db::open(&db).await.unwrap();
    sqlx::query("INSERT INTO ide_named_projects (id) VALUES ('p')")
        .execute(&pool)
        .await
        .unwrap();
    let first = save(&pool, &root, 1, "one\n").await;
    let fp = row(&root, 1).fingerprint;
    let roots = std::slice::from_ref(&root);
    let due = chrono::Utc::now() + chrono::Duration::days(7);
    let opts = || ReviewOptions {
        actor: Some("reviewer"),
        expires_at: Some(due),
        ..Default::default()
    };
    for _ in 0..2 {
        review_by(&pool, "p", &first, &fp, example_decision(), None, opts())
            .await
            .unwrap();
    }
    assert!(matches!(
        review(&pool, "p", &first, &fp, example_decision(), None).await,
        Err(Error::Conflict(_))
    ));
    review_by(
        &pool,
        "p",
        &first,
        &fp,
        FindingDecision::Reopen,
        Some(example_decision()),
        ReviewOptions {
            actor: Some("owner"),
            expires_at: None,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let second = save(&pool, &root, 2, "intro\none\n").await;
    sqlx::query("DELETE FROM ide_security_scans WHERE id=?")
        .bind(&first)
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    let pool = otto_state::db::open(&db).await.unwrap();
    let fp = row(&root, 2).fingerprint;
    assert!(history(&pool, "p", &second, &fp, &[], None).await.is_err());
    let log = history(&pool, "p", &second, &fp, roots, None)
        .await
        .unwrap();
    assert_eq!(log.events.len(), 2);
    assert_eq!(log.events[0].previous, Some(example_decision()));
    assert_eq!(log.events[0].decision, FindingDecision::Reopen);
    assert_eq!(log.events[0].actor_id.as_deref(), Some("owner"));
    assert_eq!(log.events[1].scope, "occurrence");
    assert_eq!(log.events[1].scan_id.as_deref(), Some(first.as_str()));
    assert_eq!(log.events[1].actor_id.as_deref(), Some("reviewer"));
    assert!(log.events[1].expires_at.is_some());
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM ide_security_review_deadlines")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
    assert_eq!(
        review_status(&pool, "p", &second, roots)
            .await
            .unwrap()
            .open,
        1
    );
    pool.close().await;
}

#[tokio::test]
async fn due_review_is_reopened_once_across_concurrent_readers() {
    let pool = otto_state::db::test_pool().await;
    sqlx::query("INSERT INTO ide_named_projects (id) VALUES ('p')")
        .execute(&pool)
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let id = save(&pool, &root, 1, "one\n").await;
    let fp = row(&root, 1).fingerprint;
    let roots = std::slice::from_ref(&root);
    let at = chrono::Utc::now();
    let opts = |at| ReviewOptions {
        actor: Some("one"),
        expires_at: Some(at),
        ..Default::default()
    };
    assert!(
        review_by(&pool, "p", &id, &fp, example_decision(), None, opts(at))
            .await
            .is_err()
    );
    let future = at + chrono::Duration::days(2);
    assert!(review_by(
        &pool,
        "p",
        &id,
        &fp,
        FindingDecision::Reopen,
        None,
        opts(future)
    )
    .await
    .is_err());
    review_by(&pool, "p", &id, &fp, example_decision(), None, opts(future))
        .await
        .unwrap();
    assert_eq!(review_status(&pool, "p", &id, roots).await.unwrap().open, 0);
    // Move only the synthetic deadline. No sleep or host clock changes.
    sqlx::query("UPDATE ide_security_review_deadlines SET due_ms=0")
        .execute(&pool)
        .await
        .unwrap();
    let (a, b) = tokio::join!(
        history(&pool, "p", &id, &fp, roots, None),
        review_status(&pool, "p", &id, roots)
    );
    assert_eq!(b.unwrap().open, 1);
    let events = a.unwrap().events;
    assert_eq!(events.len(), 2);
    assert!(events[0].expired);
    assert_eq!(events[0].actor_id, None);
    assert_eq!(events[0].previous, Some(example_decision()));
    assert_eq!(events[0].decision, FindingDecision::Reopen);
    assert_eq!(
        history(&pool, "p", &id, &fp, roots, None)
            .await
            .unwrap()
            .events
            .len(),
        2
    );
}

#[tokio::test]
async fn history_pages_cover_legacy_and_bulk_transitions_without_partial_writes() {
    let pool = otto_state::db::test_pool().await;
    sqlx::query("INSERT INTO ide_named_projects (id) VALUES ('p')")
        .execute(&pool)
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let id = save(&pool, &root, 1, "one\n").await;
    let fp = row(&root, 1).fingerprint;
    let roots = std::slice::from_ref(&root);
    let log = |cursor| history(&pool, "p", &id, &fp, roots, cursor);
    assert!(dismiss_by(
        &pool,
        "p",
        &id,
        &[fp.clone(), "absent".into()],
        "test record",
        true,
        Some("two")
    )
    .await
    .is_err());
    assert!(log(None).await.unwrap().events.is_empty());
    crate::preferences::set_suppression_by(&pool, "p", &fp, Some("legacy"), Some("old"))
        .await
        .unwrap();
    crate::preferences::set_suppression_by(&pool, "p", &fp, None, Some("old"))
        .await
        .unwrap();
    for _ in 0..20 {
        dismiss_by(
            &pool,
            "p",
            &id,
            std::slice::from_ref(&fp),
            "test record",
            true,
            Some("two"),
        )
        .await
        .unwrap();
        review(
            &pool,
            "p",
            &id,
            &fp,
            FindingDecision::Reopen,
            Some(example_decision()),
        )
        .await
        .unwrap();
    }
    let first = log(None).await.unwrap();
    assert_eq!(first.events.len(), 40);
    assert_eq!(first.events[1].actor_id.as_deref(), Some("two"));
    let second = log(first.next_before).await.unwrap();
    assert_eq!(second.events.len(), 2);
    assert!(second.next_before.is_none());
    assert!(second.events[0].id < first.events[39].id);
    assert_eq!(second.events[1].scope, "project");
    assert_eq!(second.events[1].actor_id.as_deref(), Some("old"));
}

#[tokio::test]
async fn explicit_outcomes_keep_old_clients_compatible_and_reject_stale_reviewers() {
    use crate::ReviewOutcome::*;
    let pool = otto_state::db::test_pool().await;
    sqlx::query("INSERT INTO ide_named_projects (id) VALUES ('p')")
        .execute(&pool)
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let id = save(&pool, &root, 1, "item\n").await;
    let fp = row(&root, 1).fingerprint;
    let roots = std::slice::from_ref(&root);
    let opts = |outcome, version| ReviewOptions {
        actor: Some("reviewer"),
        outcome: Some(outcome),
        expected_event: Some(version),
        expires_at: None,
    };
    let act = |decision, options| review_by(&pool, "p", &id, &fp, decision, None, options);
    let inspect = || history(&pool, "p", &id, &fp, roots, None);
    let dismissed = || FindingDecision::NotRelevant {
        reason: "Already recorded elsewhere".into(),
        false_positive: false,
    };
    assert!(matches!(
        act(example_decision(), opts(AcceptedRisk, 0)).await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        act(dismissed(), opts(Deferred, 0)).await,
        Err(Error::Invalid(_))
    ));
    act(FindingDecision::Reopen, opts(Confirmed, 0))
        .await
        .unwrap();
    let log = inspect().await.unwrap();
    assert_eq!(log.outcome, Some(Confirmed));
    assert!(log.current.is_none());
    let counts = review_status(&pool, "p", &id, roots).await.unwrap();
    assert_eq!((counts.open, counts.false_positives), (1, 0));
    let mut annotations = FindingAnnotations::default();
    apply(&pool, "p", &id, &mut annotations).await.unwrap();
    assert_eq!(annotations.outcomes[&fp], Confirmed);
    assert!(matches!(
        act(dismissed(), opts(Duplicate, 0)).await,
        Err(Error::Conflict(_))
    ));
    act(FindingDecision::Reopen, opts(Open, log.latest_event))
        .await
        .unwrap();
    for outcome in [Duplicate, AcceptedRisk, Deferred] {
        let mut options = opts(outcome, inspect().await.unwrap().latest_event);
        if outcome == Deferred {
            options.expires_at = Some(chrono::Utc::now() + chrono::Duration::days(1));
        }
        act(dismissed(), options).await.unwrap();
        let counts = review_status(&pool, "p", &id, roots).await.unwrap();
        assert_eq!(
            (counts.open, counts.not_relevant, counts.false_positives),
            (0, 1, 0)
        );
        let log = inspect().await.unwrap();
        assert_eq!(log.current, Some(dismissed()));
        assert_eq!(log.outcome, Some(outcome));
        review(
            &pool,
            "p",
            &id,
            &fp,
            FindingDecision::Reopen,
            Some(dismissed()),
        )
        .await
        .unwrap();
        let log = inspect().await.unwrap();
        assert!(log.outcome.is_none());
        assert_eq!(log.events[0].previous_outcome, Some(outcome));
        let mut notes = FindingAnnotations::default();
        apply(&pool, "p", &id, &mut notes).await.unwrap();
        assert!(notes.outcomes.is_empty());
    }
}
