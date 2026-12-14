use super::*;

fn change(value: Value) -> Option<Change> {
    Some(serde_json::from_value(value).unwrap())
}

fn propose(revision: i64, limit: i64) -> Option<Change> {
    change(
        json!({"action":"propose", "revision":revision, "limits":{"version":1,"max_open":limit}}),
    )
}

fn select(action: &str, revision: i64, id: i64) -> Option<Change> {
    change(json!({"action":action,"revision":revision,"version_id":id}))
}

fn with_rationale(revision: i64, limit: i64, rationale: &str) -> Option<Change> {
    change(
        json!({"action":"propose", "revision":revision, "limits":{"version":1,"max_open":limit},
        "rationale":rationale}),
    )
}

fn decision(action: &str, revision: i64, id: i64, note: &str) -> Option<Change> {
    change(json!({"action":action,"revision":revision,"version_id":id,"review_note":note}))
}

async fn projects(pool: &DbPool) {
    sqlx::query(
        "INSERT INTO ide_named_projects(id,owner_user_id) VALUES ('p','alice'),('q','bob')",
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn fixture() -> DbPool {
    let pool = otto_state::db::test_pool().await;
    projects(&pool).await;
    pool
}

async fn owner(pool: &DbPool, req: Option<Change>) -> Result<Value> {
    state(pool, "p", "alice", true, false, req).await
}

async fn admin(pool: &DbPool, req: Option<Change>) -> Result<Value> {
    state(pool, "p", "admin", true, true, req).await
}

#[test]
fn request_is_strict_about_shape_and_safe_integers() {
    for limits in [
        json!(null),
        json!({}),
        json!({"version":1}),
        json!({"version":2,"max_open":0}),
        json!({"max_open":0}),
        json!({"version":1,"max_open":true}),
        json!({"version":1,"max_open":1.5}),
        json!({"version":1,"max_open":0,"max_closed":0}),
        json!({"version":1,"max_open":null,"max_in_progress":1}),
        json!({"version":1,"max_open":0,"max_in_progress":null}),
        json!({"version":1,"max_open":0,"max_unreviewed_growth":null}),
        json!({"version":1,"max_open":-1}),
        json!({"version":1,"max_in_progress":MAX_SAFE+1}),
        json!({"version":1,"max_unreviewed_growth":MAX_SAFE+1}),
    ] {
        let value = json!({"action":"propose","revision":0,"limits":limits});
        assert!(serde_json::from_value::<Change>(value).is_err(), "{limits}");
    }
    for bad in [
        json!({"action":"propose","revision":0,"limits":{"version":1,"max_open":0},"version_id":null}),
        json!({"action":"unpin","revision":0,"version_id":1}),
        json!({"action":"unpin","revision":0,"limits":null}),
        json!({"action":"unpin","revision":0,"actor_id":"other"}),
        json!({"action":"unpin","revision":-1}),
        json!({"action":"unpin","revision":MAX_SAFE+1}),
        json!({"action":"pin","revision":0,"version_id":0}),
        json!({"action":"restore","revision":0,"version_id":MAX_SAFE+1}),
        json!({"action":"pin","revision":0,"version_id":null}),
        json!({"action":"promote","revision":0}),
        json!({"action":"remove","revision":0}),
        json!({"action":"unpin"}),
    ] {
        assert!(
            serde_json::from_value::<Change>(bad.clone()).is_err(),
            "{bad}"
        );
    }
    assert!(serde_json::from_str::<Change>(
        r#"{"action":"propose","revision":0,"limits":{"version":1,"max_open":1,"max_open":2}}"#
    )
    .is_err());
    let _ = change(json!({"action":"propose","revision":0,"limits":{
        "version":1,"max_open":0,"max_in_progress":MAX_SAFE,"max_unreviewed_growth":99
    }}));
}

#[test]
fn notes_are_bounded_plain_text_and_specific_to_their_action() {
    fn reject(request: Value) {
        let Err(err) = serde_json::from_value::<Change>(request) else {
            panic!("Unexpected valid policy request");
        };
        assert!(!err.to_string().contains("marker"));
    }
    let proposal = json!({"action":"propose","revision":0,"limits":{"version":1,"max_open":0}});
    let promotion = json!({"action":"promote","revision":1,"version_id":1});
    let restore = json!({"action":"restore","revision":2,"version_id":1});
    for (base, field) in [
        (&proposal, "rationale"),
        (&promotion, "review_note"),
        (&restore, "review_note"),
    ] {
        let mut request = base.clone();
        request[field] = json!("🟢".repeat(500));
        assert!(serde_json::from_value::<Change>(request.clone()).is_ok());
        for invalid in [
            json!(null),
            json!(17),
            json!({"marker":1}),
            json!("marker\0"),
            json!("marker\u{7f}"),
            json!(format!("marker{}", "🟢".repeat(495))),
        ] {
            request[field] = invalid;
            reject(request.clone());
        }
    }
    for (mut request, field) in [
        (proposal, "review_note"),
        (promotion, "rationale"),
        (restore, "rationale"),
        (
            json!({"action":"pin","revision":3,"version_id":1}),
            "review_note",
        ),
        (json!({"action":"unpin","revision":4}), "rationale"),
    ] {
        request[field] = json!("marker");
        reject(request);
    }
}

#[tokio::test]
async fn notes_are_private_event_data_and_cannot_rewrite_an_earlier_decision() {
    let pool = fixture().await;
    let proposal = owner(&pool, with_rationale(0, 9, "  Target\r\n2027  "))
        .await
        .unwrap();
    assert_eq!(proposal["history"][0]["rationale"], "Target\n2027");
    assert_eq!(proposal["history"][0]["actor_id"], Value::Null);
    assert!(!proposal["versions"].to_string().contains("Target"));
    let promoted = admin(&pool, decision("promote", 1, 1, "  Accepted  "))
        .await
        .unwrap();
    assert_eq!(promoted["history"][0]["review_note"], "Accepted");
    assert_eq!(promoted["history"][1]["rationale"], "Target\n2027");
    let next = owner(&pool, with_rationale(2, 10, " \n\t ")).await.unwrap();
    // A blank note and an omitted one both keep the legacy shape.
    assert_eq!(next["history"][0].as_object().unwrap().len(), 4);
    let approved = admin(&pool, select("promote", 3, 2)).await.unwrap();
    assert_eq!(approved["history"][0].as_object().unwrap().len(), 4);
    assert!(matches!(
        admin(&pool, decision("restore", 3, 1, "Stale")).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        admin(&pool, decision("restore", 4, 2, "No change")).await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        owner(&pool, with_rationale(4, 9, "Edited")).await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(admin(&pool, None).await.unwrap(), approved);
    let restored = admin(&pool, decision("restore", 4, 1, "Restored"))
        .await
        .unwrap();
    assert_eq!(restored["history"][0]["review_note"], "Restored");
    assert_eq!(restored["history"][3]["review_note"], "Accepted");
    assert_eq!(restored, admin(&pool, None).await.unwrap());
    let own = owner(&pool, None).await.unwrap();
    assert_eq!(own["history"][4]["rationale"], "Target\n2027");
    assert!(!own.to_string().contains("review_note"));

    // Another project's owner can edit the shared collection. That alone
    // grants no access to notes, nor does a non-person request as the author.
    for (project, actor, person, root) in [
        ("q", "bob", true, false),
        ("p", "bob", true, false),
        ("p", "alice", false, false),
        ("p", "admin", false, true),
    ] {
        let data = state(&pool, project, actor, person, root, None)
            .await
            .unwrap();
        let raw = data.to_string();
        for hidden in ["rationale", "review_note", "Target", "Accepted", "Restored"] {
            assert!(!raw.contains(hidden));
        }
    }
    let other_admin = state(&pool, "q", "other", true, true, None).await.unwrap();
    assert_eq!(other_admin["history"], restored["history"]);
    admin(&pool, select("restore", 5, 2)).await.unwrap();
    let repeated = admin(&pool, decision("restore", 6, 1, "Revisited"))
        .await
        .unwrap();
    assert_eq!(repeated["history"][0]["review_note"], "Revisited");
    assert_eq!(repeated["history"][2]["review_note"], "Restored");
    assert_eq!(repeated["history"][5]["review_note"], "Accepted");
    assert_eq!(repeated["versions"], restored["versions"]);
}

#[tokio::test]
async fn checks_current_owner_and_person_inside_transaction() {
    let pool = fixture().await;
    let initial = owner(&pool, None).await.unwrap();
    assert_eq!(
        initial,
        json!({"revision":0,"default_id":null,"pin_id":null,"can_edit":true,
        "can_promote":false,"versions":[],"history":[]})
    );
    for (actor, person, root) in [
        ("bob", true, false),
        ("alice", false, false),
        ("admin", false, true),
    ] {
        let view = state(&pool, "p", actor, person, root, None).await.unwrap();
        assert_eq!(view["can_edit"], false);
        assert_eq!(view["can_promote"], false);
        assert!(matches!(
            state(&pool, "p", actor, person, root, propose(0, 1)).await,
            Err(Error::Forbidden(_))
        ));
    }
    assert!(matches!(
        state(&pool, "missing", "admin", true, true, propose(0, 1)).await,
        Err(Error::NotFound(_))
    ));
    sqlx::query("UPDATE ide_named_projects SET owner_user_id='bob' WHERE id='p'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        owner(&pool, propose(0, 1)).await,
        Err(Error::Forbidden(_))
    ));
    let created = state(&pool, "p", "bob", true, false, propose(0, 1))
        .await
        .unwrap();
    assert_eq!(created["revision"], 1);
    assert_eq!(created["history"][0]["actor_id"], Value::Null);
    let view = owner(&pool, None).await.unwrap();
    assert_eq!(view["can_edit"], false);
    assert_eq!(view["versions"][0]["mine"], false);
    assert!(!view.to_string().contains("bob"));
    let privileged = admin(&pool, None).await.unwrap();
    assert_eq!(privileged["history"][0]["actor_id"], "bob");
    assert_eq!(privileged["can_promote"], true);
}

#[tokio::test]
async fn cannot_self_approve_or_replay_a_noop() {
    let pool = fixture().await;
    admin(&pool, propose(0, 0)).await.unwrap();
    assert!(matches!(
        admin(&pool, select("promote", 1, 1)).await,
        Err(Error::Forbidden(_))
    ));
    for action in ["promote", "restore"] {
        assert!(matches!(
            owner(&pool, select(action, 1, 1)).await,
            Err(Error::Forbidden(_))
        ));
    }
    for action in ["pin", "restore"] {
        assert!(matches!(
            admin(&pool, select(action, 1, 1)).await,
            Err(Error::Invalid(_))
        ));
    }
    assert!(matches!(
        admin(&pool, select("pin", 1, 99)).await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        admin(&pool, propose(1, 0)).await,
        Err(Error::Invalid(_))
    ));
    // Another owner may independently submit the same pending counts.
    let next = owner(&pool, propose(1, 0)).await.unwrap();
    assert_eq!(next["versions"][0]["mine"], true);
    assert_eq!(next["versions"][1]["mine"], false);
    assert_eq!(
        next["versions"][0]["limits"],
        json!({"version":1,"max_open":0})
    );
    admin(&pool, select("promote", 2, 2)).await.unwrap();
    for action in ["promote", "restore"] {
        assert!(matches!(
            admin(&pool, select(action, 3, 2)).await,
            Err(Error::Invalid(_))
        ));
    }
    assert!(matches!(
        owner(&pool, change(json!({"action":"unpin","revision":3}))).await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        state(&pool, "q", "bob", true, false, propose(3, 0)).await,
        Err(Error::Invalid(_))
    ));
    owner(&pool, select("pin", 3, 2)).await.unwrap();
    assert!(matches!(
        owner(&pool, select("pin", 4, 2)).await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(owner(&pool, None).await.unwrap()["revision"], 4);
}

#[tokio::test]
async fn approval_restore_and_project_isolation_survive_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("policy.db");
    let pool = otto_state::open(&path).await.unwrap();
    projects(&pool).await;
    owner(&pool, with_rationale(0, MAX_SAFE, "First target"))
        .await
        .unwrap();
    admin(&pool, decision("promote", 1, 1, "Initial review"))
        .await
        .unwrap();
    owner(&pool, select("pin", 2, 1)).await.unwrap();
    state(&pool, "q", "bob", true, false, propose(3, 10))
        .await
        .unwrap();
    let updated = admin(&pool, select("promote", 4, 2)).await.unwrap();
    assert_eq!(updated["default_id"], 2);
    assert_eq!(updated["pin_id"], 1);
    assert_eq!(updated["history"][0]["actor_id"], "admin");
    pool.close().await;
    let pool = otto_state::open(&path).await.unwrap();
    assert_eq!(updated, admin(&pool, None).await.unwrap());
    let other = state(&pool, "q", "admin", true, true, None).await.unwrap();
    assert_eq!(other["pin_id"], Value::Null);
    assert_eq!(other["default_id"], 2);
    assert_eq!(other["history"].as_array().unwrap().len(), 4);
    assert_eq!(other["versions"], updated["versions"]);
    assert_eq!(other["versions"][1]["limits"]["max_open"], MAX_SAFE);
    assert_eq!(other["versions"][1]["approved"], true);
    owner(&pool, select("pin", 5, 2)).await.unwrap();
    let restored = admin(&pool, select("restore", 6, 1)).await.unwrap();
    assert_eq!(restored["default_id"], 1);
    assert_eq!(restored["pin_id"], 2);
    assert_eq!(restored["versions"], updated["versions"]);
    let last = owner(&pool, change(json!({"revision":7,"action":"unpin"})))
        .await
        .unwrap();
    assert_eq!(last["pin_id"], Value::Null);
    assert_eq!(last["history"][0]["action"], "unpin");
    assert_eq!(last["history"][0]["version_id"], 2);
    for event in last["history"].as_array().unwrap() {
        assert_eq!(event["actor_id"], Value::Null);
        let when =
            chrono::DateTime::parse_from_rfc3339(event["created_at"].as_str().unwrap()).unwrap();
        assert_eq!(when.offset().local_minus_utc(), 0);
    }
    owner(&pool, select("pin", 8, 2)).await.unwrap();
    sqlx::query("DELETE FROM ide_named_projects WHERE id='p'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(admin(&pool, None).await, Err(Error::NotFound(_))));
    sqlx::query("INSERT INTO ide_named_projects(id,owner_user_id) VALUES ('p','new')")
        .execute(&pool)
        .await
        .unwrap();
    let replaced = admin(&pool, None).await.unwrap();
    assert_eq!(replaced["pin_id"], Value::Null);
    assert_eq!(replaced["revision"], 9);
    assert_eq!(replaced["history"].as_array().unwrap().len(), 5);
    assert_eq!(replaced["default_id"], 1);
    assert!(matches!(
        admin(&pool, select("pin", 8, 2)).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(
        admin(&pool, select("pin", 9, 2)).await.unwrap()["revision"],
        10
    );
    pool.close().await;
}

#[tokio::test]
async fn competing_writers_and_failed_event_insertion_cannot_split_a_change() {
    let dir = tempfile::tempdir().unwrap();
    let pool = otto_state::open(&dir.path().join("race.db")).await.unwrap();
    projects(&pool).await;
    let (a, b) = tokio::join!(
        owner(&pool, propose(0, 2)),
        state(&pool, "q", "bob", true, false, propose(0, 3))
    );
    assert!(matches!(
        (a, b),
        (Ok(_), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(_))
    ));
    let old = admin(&pool, None).await.unwrap();
    assert_eq!(old["revision"], 1);
    assert_eq!(old["versions"].as_array().unwrap().len(), 1);
    sqlx::query("CREATE TRIGGER reject_event BEFORE INSERT ON ide_review_policy_events BEGIN SELECT RAISE(ABORT,'test error'); END")
        .execute(&pool).await.unwrap();
    assert!(matches!(
        owner(&pool, propose(1, 4)).await,
        Err(Error::Internal(_))
    ));
    assert_eq!(admin(&pool, None).await.unwrap(), old);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM ide_review_policy_versions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
    pool.close().await;
}

const LAZY_HEAD: &str =
    include_str!("../../../../otto-state/migrations/0296_review_policy_lazy_head.sql");

async fn head(pool: &DbPool) -> Option<i64> {
    sqlx::query_scalar("SELECT revision FROM ide_review_policy_head WHERE singleton=1")
        .fetch_optional(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn fresh_archive_rows_are_conflict_free_and_old_seeded_restores_can_advance() {
    use otto_state::archive_schema as archive;
    use std::collections::BTreeSet;

    let source = fixture().await;
    owner(&source, with_rationale(0, 17, "Archived target"))
        .await
        .unwrap();
    admin(&source, decision("promote", 1, 1, "Archived review"))
        .await
        .unwrap();
    let expected = owner(&source, select("pin", 2, 1)).await.unwrap();
    let reviewed = admin(&source, None).await.unwrap();
    let mut snapshot = source.begin_read().await.unwrap();
    let schema = archive::schema(&mut snapshot).await.unwrap();
    for seeded in [false, true] {
        let target = fixture().await;
        assert_eq!(owner(&target, None).await.unwrap()["revision"], 0);
        assert_eq!(head(&target).await, None);
        if seeded {
            // Emulate a target migrated only through 0295, before a
            // skip-existing restore imported the events but not the head.
            sqlx::query("INSERT INTO ide_review_policy_head VALUES (1,0)")
                .execute(&target)
                .await
                .unwrap();
        }
        let mut tx = target.begin().await.unwrap();
        sqlx::query("PRAGMA defer_foreign_keys=ON")
            .execute(&mut *tx)
            .await
            .unwrap();
        let mut skipped = Vec::new();
        let mut reconnect = BTreeSet::new();
        for table in [
            "ide_review_policy_events",
            "ide_review_policy_head",
            "ide_review_policy_versions",
        ] {
            assert!(!archive::excluded_table(table, false));
            let spec = &schema[table];
            for mut row in archive::read_rows(&mut snapshot, table).await.unwrap() {
                archive::sanitize(table, spec, &mut row, &mut reconnect);
                if !archive::insert_row(&mut tx, table, spec, &row)
                    .await
                    .unwrap()
                {
                    skipped.push(table);
                }
            }
        }
        tx.commit().await.unwrap();
        assert!(reconnect.is_empty());
        if seeded {
            assert_eq!(skipped, ["ide_review_policy_head"]);
        } else {
            assert!(skipped.is_empty());
        }
        // A migration over an already-used collection must retain even a
        // stale zero row. Reads use the latest event when it is newer.
        sqlx::query(LAZY_HEAD).execute(&target).await.unwrap();
        assert_eq!(head(&target).await, Some(if seeded { 0 } else { 3 }));
        assert_eq!(owner(&target, None).await.unwrap(), expected);
        assert_eq!(admin(&target, None).await.unwrap(), reviewed);
        let other = state(&target, "q", "bob", true, false, None).await.unwrap();
        assert_eq!(other["revision"], 3);
        assert_eq!(other["pin_id"], Value::Null);
        state(&target, "q", "bob", true, false, propose(3, 18))
            .await
            .unwrap();
        assert_eq!(head(&target).await, Some(4));
        assert_eq!(owner(&target, None).await.unwrap()["pin_id"], 1);
    }
    snapshot.commit().await.unwrap();
}
