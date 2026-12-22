use super::*;
use crate::machine::WantedGate;

async fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let pool = otto_state::open(&dir.path().join("f.db")).await.unwrap();
    let now = Utc::now().to_rfc3339();
    for ws in ["w1", "w2"] {
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at)
             VALUES (?, ?, '/tmp', '{}', 0, ?)",
        )
        .bind(ws)
        .bind(ws)
        .bind(&now)
        .execute(pool.writer())
        .await
        .unwrap();
    }
    (dir, Store::new(pool))
}

fn new(ws: &str) -> NewItem {
    NewItem {
        id: new_id(),
        workspace_id: ws.into(),
        title: "Add export".into(),
        kind: FactoryKind::Feature,
        request: "Add CSV export".into(),
        repo_id: Some("repo".into()),
        repo_name: "app".into(),
        base_branch: Some("main".into()),
        depth: FactoryDepth::Quick,
        autonomy: FactoryAutonomy::HandsOff,
        source: FactorySource::default(),
        provider: None,
        model: None,
        created_by: "u1".into(),
        flow_id: None,
        config: None,
        extras: Extras::default(),
        folder: None,
        auto_start: false,
    }
}

#[tokio::test]
async fn items_are_numbered_per_workspace_and_never_reuse_a_number() {
    let (_d, s) = store().await;
    let a = s.create(new("w1")).await.unwrap();
    let b = s.create(new("w1")).await.unwrap();
    let c = s.create(new("w2")).await.unwrap();
    assert_eq!(
        (a.key(), b.key(), c.key()),
        ("F-1".into(), "F-2".into(), "F-1".into())
    );
    assert_eq!(
        (b.depth, b.autonomy, b.rev),
        (FactoryDepth::Quick, FactoryAutonomy::HandsOff, 1)
    );
    s.settle_without_run(&b.id, FactoryState::Stopped, None)
        .await
        .unwrap();
    s.archive(&b.id).await.unwrap();
    assert!(matches!(s.item(&b.id).await, Err(Error::NotFound(_))));
    assert_eq!(s.create(new("w1")).await.unwrap().key(), "F-3");
}

#[tokio::test]
async fn the_list_filters_by_state_and_puts_active_first() {
    let (_d, s) = store().await;
    let a = s.create(new("w1")).await.unwrap();
    let b = s.create(new("w1")).await.unwrap();
    s.settle_without_run(&a.id, FactoryState::Failed, Some("x".into()))
        .await
        .unwrap();
    let all = s.items("w1", ListFilter::All, 10).await.unwrap();
    assert_eq!(
        all.iter().map(|i| i.id.clone()).collect::<Vec<_>>(),
        [b.id.clone(), a.id.clone()]
    );
    assert_eq!(
        s.items("w1", ListFilter::Active, 10).await.unwrap().len(),
        1
    );
    let done = s.items("w1", ListFilter::Done, 10).await.unwrap();
    assert_eq!((done.len(), done[0].error.as_deref()), (1, Some("x")));
    assert!(s.items("w2", ListFilter::All, 10).await.unwrap().is_empty());
}

#[tokio::test]
async fn caches_gates_logs_and_marks_round_trip_and_bump_rev() {
    let (_d, s) = store().await;
    let item = s.create(new("w1")).await.unwrap();
    let mut cached = Cached::default();
    cached.derived.now = "Building".into();
    cached.open_gates = 1;
    let rev = s.save_cache(&item.id, &cached).await.unwrap();
    assert_eq!(rev, 2);
    let back = s.item(&item.id).await.unwrap();
    assert_eq!((back.cached, back.rev), (cached, 2));
    let gate = WantedGate {
        key: "question:q".into(),
        stage: FactoryStage::Spec,
        kind: GateKind::Question,
        title: "Which?".into(),
        body: String::new(),
        reference: Some(GateRef {
            kind: "question".into(),
            id: "q".into(),
        }),
        actions: Vec::new(),
    };
    let id = s.insert_gate(&item.id, &gate).await.unwrap();
    assert!(
        s.close_gate(&id, GateStatus::Resolved, Some("Ann"), "Answer: A")
            .await
            .unwrap()
    );
    assert!(
        !s.close_gate(&id, GateStatus::Resolved, Some("Ann"), "again")
            .await
            .unwrap()
    );
    let gates = s.gates(&item.id).await.unwrap();
    assert_eq!(gates[0].key, "question:q");
    assert_eq!(gates[0].gate.resolved_by.as_deref(), Some("Ann"));
    assert_eq!(gates[0].gate.reference.as_ref().unwrap().id, "q");
    s.log(&item.id, "you", Some("Ann"), "Created", None)
        .await
        .unwrap();
    s.log(&item.id, "otto", None, "Moved", Some(FactoryStage::Build))
        .await
        .unwrap();
    let log = s.logs(&item.id).await.unwrap();
    assert_eq!(
        log.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
        ["Created", "Moved"]
    );
    s.set_mark(&item.id, "f1", Mark::Dismissed, None, "u1")
        .await
        .unwrap();
    s.set_mark(&item.id, "f1", Mark::Accepted, Some("ok"), "u1")
        .await
        .unwrap();
    assert_eq!(s.marks(&item.id).await.unwrap()["f1"], Mark::Accepted);
    s.set_run(&item.id, "run-1").await.unwrap();
    assert_eq!(
        s.items_for_run("run-1").await.unwrap(),
        std::slice::from_ref(&item.id)
    );
    assert_eq!(s.active_with_run().await.unwrap(), [item.id]);
}

/// Review F-S1: a claimed gate whose effect failed opens again, unless a new
/// open gate of the same key was raised meanwhile (one open gate per key).
#[tokio::test]
async fn a_failed_claim_reopens_its_gate_but_never_beside_a_newer_one() {
    let (_d, s) = store().await;
    let item = s.create(new("w1")).await.unwrap();
    let gate = WantedGate {
        key: "resume".into(),
        stage: FactoryStage::Build,
        kind: GateKind::Resume,
        title: "Paused".into(),
        body: String::new(),
        reference: None,
        actions: Vec::new(),
    };
    let id = s.insert_gate(&item.id, &gate).await.unwrap();
    assert!(
        s.close_gate(&id, GateStatus::Resolved, Some("Ann"), "Resume")
            .await
            .unwrap()
    );
    assert!(s.reopen_gate(&id).await.unwrap());
    let back = s.gates(&item.id).await.unwrap();
    assert_eq!(back[0].gate.status, GateStatus::Open);
    assert_eq!(back[0].gate.resolved_by, None);
    // Claimed again, and meanwhile the reconciler raised a fresh one.
    assert!(
        s.close_gate(&id, GateStatus::Resolved, Some("Ann"), "Resume")
            .await
            .unwrap()
    );
    let fresh = s.insert_gate(&item.id, &gate).await.unwrap();
    assert!(!s.reopen_gate(&id).await.unwrap());
    let open: Vec<_> = (s.gates(&item.id).await.unwrap().into_iter())
        .filter(|g| g.gate.status == GateStatus::Open)
        .map(|g| g.gate.id)
        .collect();
    assert_eq!(open, [fresh]);
}

fn queued(ws: &str) -> NewItem {
    NewItem {
        auto_start: true,
        ..new(ws)
    }
}

#[tokio::test]
async fn the_queue_gives_free_slots_to_the_oldest_and_never_twice() {
    let (_d, s) = store().await;
    let mut ids = Vec::new();
    for _ in 0..6 {
        ids.push(s.create(queued("w1")).await.unwrap().id);
    }
    let by_hand = s.create(new("w1")).await.unwrap().id;
    let elsewhere = s.create(queued("w2")).await.unwrap().id;
    // Many settles at once: exactly the free slots are given, in order.
    let claims = (0..20).map(|n| {
        let s = s.clone();
        tokio::spawn(async move {
            s.claim_next("w1", &format!("run{n}"), 3, &[])
                .await
                .unwrap()
        })
    });
    let mut got = Vec::new();
    for claim in claims.collect::<Vec<_>>() {
        got.extend(claim.await.unwrap());
    }
    got.sort();
    let mut oldest = ids[..3].to_vec();
    oldest.sort();
    assert_eq!(got, oldest);
    assert_eq!(s.holding("w1").await.unwrap(), 3);
    assert_eq!(s.waiting("w1").await.unwrap(), ids[3..]);
    assert_eq!(s.holding("w2").await.unwrap(), 0);

    // A start that fails gives its slot to the next one.
    s.settle_without_run(&ids[0], FactoryState::Failed, Some("x".into()))
        .await
        .unwrap();
    let next = s.claim_next("w1", "next", 3, &[]).await.unwrap();
    assert_eq!(next.as_ref(), Some(&ids[3]));
    assert_eq!(s.claim_next("w1", "none", 3, &[]).await.unwrap(), None);

    // "Start now" ignores the limit, once; a claimed item is neither
    // claimable nor stoppable.
    assert!(s.claim(&by_hand, "now").await.unwrap());
    assert!(!s.claim(&by_hand, "again").await.unwrap());
    assert!(!s.stop_waiting(&by_hand).await.unwrap());
    assert!(!s.enqueue(&by_hand, &StartAs::default()).await.unwrap());
    assert_eq!(s.claimed().await.unwrap().len(), 4);

    // A claim given back keeps its place before the younger ones.
    assert!(!s.requeue(&ids[3], "another").await.unwrap());
    assert!(!s.adopt(&ids[3], "another").await.unwrap());
    assert!(s.requeue(&ids[3], "next").await.unwrap());
    assert!(
        !s.requeue(&ids[3], "next").await.unwrap(),
        "settled already"
    );
    assert_eq!(s.waiting("w1").await.unwrap(), ids[3..]);
    assert!(s.stop_waiting(&ids[4]).await.unwrap());
    assert_eq!(
        s.waiting("w1").await.unwrap(),
        [ids[3].clone(), ids[5].clone()]
    );
    assert_eq!(s.queues().await.unwrap().len(), 2);
    assert_eq!(s.waiting("w2").await.unwrap(), [elsewhere]);
}

#[tokio::test]
async fn a_try_takes_an_item_that_has_not_failed_while_there_is_one() {
    let (_d, s) = store().await;
    let a = s.create(queued("w1")).await.unwrap().id;
    let b = s.create(queued("w1")).await.unwrap().id;
    let failed = std::slice::from_ref(&a);
    let next = s.claim_next("w1", "r1", 9, failed).await.unwrap();
    assert_eq!(next, Some(b));
    let next = s.claim_next("w1", "r2", 9, failed).await.unwrap();
    assert_eq!(next, Some(a));
}

#[tokio::test]
async fn an_item_queued_later_waits_behind_the_ones_before_it() {
    let (_d, s) = store().await;
    let old = s.create(new("w1")).await.unwrap().id;
    let first = s.create(queued("w1")).await.unwrap().id;
    assert_eq!(s.waiting("w1").await.unwrap(), std::slice::from_ref(&first));
    assert!(s.enqueue(&old, &StartAs::default()).await.unwrap());
    let both = [first, old.clone()];
    assert_eq!(s.waiting("w1").await.unwrap(), both);
    // Asking twice does not lose the place.
    let third = s.create(queued("w1")).await.unwrap().id;
    assert!(s.enqueue(&old, &StartAs::default()).await.unwrap());
    assert_eq!(s.waiting("w1").await.unwrap()[2], third);
}

#[tokio::test]
async fn only_a_run_that_is_there_and_not_paused_by_a_person_holds_a_slot() {
    let (_d, s) = store().await;
    let item = s.create(queued("w1")).await.unwrap().id;
    s.claim_next("w1", "r1", 1, &[]).await.unwrap();
    s.set_run(&item, "r1").await.unwrap();
    let interrupted = otto_flows::factory_hooks::INTERRUPTED;
    for (state, run, holds) in [
        ("needs_you", None, 0),
        ("needs_you", Some(("completed", None)), 1),
        ("paused", Some(("paused", None)), 0),
        ("paused", Some(("paused", Some("Paused by you"))), 0),
        ("paused", Some(("paused", Some(interrupted))), 1),
        ("stopped", Some(("cancelled", Some(interrupted))), 0),
    ] {
        sqlx::query("DELETE FROM thread_flow_runs")
            .execute(s.pool.writer())
            .await
            .unwrap();
        if let Some((status, error)) = run {
            sqlx::query(
                "INSERT INTO thread_flow_runs (id, workspace_id, preset_id, preset_name, title,
                   prompt, cwd, status, config_json, error_message, created_by, created_at,
                   updated_at) VALUES ('r1','w1','p','P','t','p','/r',?,'{}',?,'u','x','x')",
            )
            .bind(status)
            .bind(error)
            .execute(s.pool.writer())
            .await
            .unwrap();
        }
        sqlx::query("UPDATE factory_items SET state = ?")
            .bind(state)
            .execute(s.pool.writer())
            .await
            .unwrap();
        assert_eq!(s.holding("w1").await.unwrap(), holds, "{state} {run:?}");
        assert_eq!(s.orphans().await.unwrap().is_empty(), run.is_some());
        assert_eq!(s.run_exists("r1").await.unwrap(), run.is_some());
    }
}
