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
        workspace_id: ws.into(),
        title: "Add export".into(),
        kind: FactoryKind::Feature,
        request: "Add CSV export".into(),
        repo_id: "repo".into(),
        repo_name: "app".into(),
        base_branch: Some("main".into()),
        depth: FactoryDepth::Quick,
        autonomy: FactoryAutonomy::HandsOff,
        source: FactorySource::default(),
        provider: None,
        model: None,
        created_by: "u1".into(),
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
