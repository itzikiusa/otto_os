//! The database-change review routes enforce each step's authority over HTTP
//! (test-quality-6-02). The repo only knows approver ≠ author; who may
//! approve, reject, execute or read an old revision is decided by the route
//! handlers in `routes/database_changes.rs`, so these drive them end to end:
//! three users on one Prod connection policy — `author` (submit), `reviewer`
//! (submit + approve) and `peer` (submit) — with root as the executor. Every
//! refusal below happens before any driver call (the executor gate refuses
//! before network, and nothing here reaches it).
use otto_core::access::{AccessActor, AccessRule, ResourceKind, RuleEffect, SubjectKind};
use otto_core::domain::{Capability, ConnectionKind, Environment, Feature};
use otto_server::ServerCtx;
use otto_state::{ConnectionsRepo, GrantsRepo, NewConnection, ResourceAccessRepo, UsersRepo};
use serde_json::{json, Value};

/// A Prod MySQL connection owned by `root`, whose policy grants each
/// `(user, operations)` pair on the `shop` database.
async fn prod_connection(
    pool: &otto_state::DbPool,
    root: &otto_core::domain::User,
    name: &str,
    grants: &[(&str, &[&str])],
) -> String {
    let conn = ConnectionsRepo::new(pool.clone())
        .create(NewConnection {
            workspace_id: None,
            name: name.into(),
            kind: ConnectionKind::Mysql,
            params: json!({"host": "127.0.0.1", "port": 1}),
            secret_ref: Some("fixture-secret".into()),
            first_command: None,
            section_id: None,
            environment: Environment::Prod,
            read_only: false,
            created_by: root.id.clone(),
        })
        .await
        .unwrap();
    let repo = ResourceAccessRepo::new(pool.clone());
    let mut policy = repo
        .get_policy(ResourceKind::Connection, &conn.id)
        .await
        .unwrap();
    policy.rules = grants
        .iter()
        .map(|(user, ops)| AccessRule {
            id: format!("grant-{user}"),
            subject_kind: SubjectKind::User,
            subject_id: (*user).to_string(),
            effect: RuleEffect::Allow,
            operations: ops.iter().map(|o| (*o).to_string()).collect(),
            children: Some(vec!["shop".into()]),
            grantable_operations: vec![],
            credential_connection_id: None,
            metadata: None,
        })
        .collect();
    let actor = AccessActor {
        real_user_id: root.id.clone(),
        effective_user_id: None,
    };
    repo.put_policy(&policy, policy.revision, &actor)
        .await
        .unwrap();
    conn.id
}

struct Api {
    origin: String,
    client: reqwest::Client,
}

impl Api {
    async fn post(&self, token: &str, path: &str, body: Value) -> (u16, Value) {
        let r = self
            .client
            .post(format!("{}{path}", self.origin))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }
    async fn get(&self, token: &str, path: &str) -> (u16, Value) {
        let r = self
            .client
            .get(format!("{}{path}", self.origin))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        (status, r.json().await.unwrap_or(Value::Null))
    }
}

#[tokio::test]
async fn each_review_step_is_refused_to_a_user_without_its_authority() {
    let tmp = tempfile::TempDir::new().unwrap();
    let pool = otto_server::test_support::mem_pool().await;
    let ctx = ServerCtx::for_tests(&pool, tmp.path().join("data")).await;
    ctx.secrets.put("fixture-secret", "pw").unwrap();
    let users = UsersRepo::new(pool.clone());
    let root = users.create("root", "unused", "Root", true).await.unwrap();
    let author = users
        .create("author", "unused", "Author", false)
        .await
        .unwrap();
    let reviewer = users
        .create("reviewer", "unused", "Reviewer", false)
        .await
        .unwrap();
    let peer = users.create("peer", "unused", "Peer", false).await.unwrap();
    let grants = GrantsRepo::new(pool.clone());
    for u in [&author, &reviewer, &peer] {
        grants
            .set_grants(&u.id, &[(Feature::Database, Capability::View)])
            .await
            .unwrap();
    }
    let auth = otto_rbac::AuthRepo::new(pool.clone());
    let root_t = auth.issue(&root.id).await.unwrap();
    let author_t = auth.issue(&author.id).await.unwrap();
    let reviewer_t = auth.issue(&reviewer.id).await.unwrap();
    let peer_t = auth.issue(&peer.id).await.unwrap();

    let submit: &[&str] = &["discover", "change_submit"];
    let approve: &[&str] = &["discover", "change_submit", "change_approve"];
    let conn = prod_connection(
        &pool,
        &root,
        "Prod",
        &[
            (author.id.as_str(), submit),
            (reviewer.id.as_str(), approve),
            (peer.id.as_str(), submit),
        ],
    )
    .await;
    // A second connection `peer` cannot discover at all.
    let hidden = prod_connection(
        &pool,
        &root,
        "Hidden",
        &[
            (author.id.as_str(), submit),
            (reviewer.id.as_str(), approve),
        ],
    )
    .await;

    let (api_extras, root_extras) = otto_server::modules::module_routers(&ctx);
    let app = otto_server::build_router(ctx.clone(), api_extras, root_extras);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let api = Api {
        origin,
        client: reqwest::Client::new(),
    };

    // The author drafts, validates (root executes) and submits.
    let target = |c: &str| json!([{"connection_id": c, "node": "shop"}]);
    let (s, change) = api
        .post(
            &author_t,
            "/database-changes",
            json!({"title": "Add column", "script": "ALTER TABLE shop.t ADD c INT",
                   "targets": target(&conn)}),
        )
        .await;
    assert_eq!(s, 200, "{change}");
    let id = change["id"].as_str().unwrap().to_string();
    let (s, change) = api
        .post(
            &author_t,
            &format!("/database-changes/{id}/validate"),
            json!({"revision": change["revision"], "executor_id": root.id}),
        )
        .await;
    assert_eq!(s, 200, "validate: {change}");
    let (s, change) = api
        .post(
            &author_t,
            &format!("/database-changes/{id}/submit"),
            json!({"revision": change["revision"]}),
        )
        .await;
    assert_eq!(s, 200, "submit: {change}");
    assert_eq!(change["status"], "awaiting_review");
    let rev = change["revision"].clone();

    // 1. `peer` holds change_submit only: it may see the change, never decide it.
    let (s, body) = api
        .post(
            &peer_t,
            &format!("/database-changes/{id}/approve"),
            json!({"revision": rev}),
        )
        .await;
    assert_eq!(s, 403, "peer approve: {body}");
    let (s, body) = api
        .post(
            &peer_t,
            &format!("/database-changes/{id}/reject"),
            json!({"revision": rev, "note": "looks risky"}),
        )
        .await;
    assert_eq!(s, 403, "peer reject: {body}");
    // Only the author may cancel a change that is not running.
    let (s, body) = api
        .post(
            &peer_t,
            &format!("/database-changes/{id}/cancel"),
            json!({"revision": rev}),
        )
        .await;
    assert_eq!(s, 403, "peer cancel of the author's change: {body}");
    let (s, detail) = api.get(&peer_t, &format!("/database-changes/{id}")).await;
    assert_eq!(s, 200, "{detail}");
    assert_eq!(detail["change"]["status"], "awaiting_review");

    // An annotation cannot borrow a different revision, alter an artifact,
    // or grant an approval capability to a submitter.
    let path = format!("/database-changes/{id}/review");
    let question = json!({"revision":rev,"action":"question","start":0,"end":5,"note":"Why alter this table?"});
    let (s, body) = api.post(&peer_t, &path, question.clone()).await;
    assert_eq!(s, 403, "submit only: {body}");
    let mut stale = question.clone();
    stale["revision"] = json!(0);
    let (s, body) = api.post(&reviewer_t, &path, stale).await;
    assert_eq!(s, 409, "stale review: {body}");
    let (s, body) = api.post(&reviewer_t, &path, question).await;
    assert_eq!(s, 200, "question: {body}");
    assert_eq!(body["content_hash"], change["content_hash"]);
    let (_, detail) = api
        .get(&reviewer_t, &format!("/database-changes/{id}"))
        .await;
    let event = detail["history"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["action"] == "question")
        .unwrap();
    assert_eq!(event["data"]["quote"], "ALTER");
    let resolution = json!({"revision":rev,"action":"resolve","event_id":event["id"]});
    let (s, body) = api.post(&root_t, &path, resolution.clone()).await;
    assert_eq!(s, 409, "only originating reviewer can resolve: {body}");
    let (s, body) = api.post(&reviewer_t, &path, resolution).await;
    assert_eq!(s, 200, "resolve question: {body}");

    // 2. The reviewer holds change_approve.
    let (s, change) = api
        .post(
            &reviewer_t,
            &format!("/database-changes/{id}/approve"),
            json!({"revision": rev, "note": "ok"}),
        )
        .await;
    assert_eq!(s, 200, "reviewer approve: {change}");
    assert_eq!(change["status"], "approved");

    // 3. The approver loses approval authority (the Database page, so the
    //    connection policy — and the approval's snapshot — stay unchanged):
    //    execute is refused at the approver re-check, before any claim.
    grants.set_grants(&reviewer.id, &[]).await.unwrap();
    let (s, body) = api
        .post(
            &root_t,
            &format!("/database-changes/{id}/execute"),
            json!({"revision": change["revision"]}),
        )
        .await;
    assert_eq!(s, 403, "execute after the approver lost authority: {body}");
    let (_, detail) = api.get(&root_t, &format!("/database-changes/{id}")).await;
    assert_eq!(detail["change"]["status"], "approved", "{detail}");
    // The detail names its people, not their ids (C-009).
    assert_eq!(detail["people"][author.id.as_str()], "Author", "{detail}");
    assert_eq!(
        detail["people"][reviewer.id.as_str()],
        "Reviewer",
        "{detail}"
    );
    assert_eq!(detail["people"][root.id.as_str()], "Root", "{detail}");
    assert_eq!(detail["attempts"], json!([]), "no attempt row: {detail}");

    // 4. History never shows `peer` a revision that targeted a connection it
    //    cannot discover, though the current revision is visible to it.
    let (s, moved) = api
        .post(
            &author_t,
            "/database-changes",
            json!({"title": "Move", "script": "ALTER TABLE shop.t ADD d INT",
                   "targets": target(&hidden)}),
        )
        .await;
    assert_eq!(s, 200, "{moved}");
    let moved_id = moved["id"].as_str().unwrap().to_string();
    let r = api
        .client
        .put(format!("{}/database-changes/{moved_id}", api.origin))
        .bearer_auth(&author_t)
        .json(&json!({"revision": moved["revision"], "title": "Move",
                      "script": "ALTER TABLE shop.t ADD d INT", "targets": target(&conn)}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200, "revise onto the shared connection");
    let names_hidden = |detail: &Value| {
        detail["history"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["data"].to_string().contains(&hidden))
    };
    let (s, mine) = api
        .get(&author_t, &format!("/database-changes/{moved_id}"))
        .await;
    assert_eq!(s, 200);
    assert!(names_hidden(&mine), "the author sees revision 1: {mine}");
    let (s, theirs) = api
        .get(&peer_t, &format!("/database-changes/{moved_id}"))
        .await;
    assert_eq!(s, 200, "{theirs}");
    assert!(
        !names_hidden(&theirs),
        "peer must not read revision 1's hidden target: {theirs}"
    );

    // 5. A running change is stopped only with change_execute. The state is
    //    set in the table (a real claim would start the driver task); the
    //    route decides on `status` alone. The reviewer gets its Database
    //    grant back, so a 403 below is the policy's, not the page's.
    grants
        .set_grants(&reviewer.id, &[(Feature::Database, Capability::View)])
        .await
        .unwrap();
    let set_status = |status: &'static str| {
        let (pool, id) = (pool.clone(), id.clone());
        async move {
            sqlx::query("UPDATE database_changes SET status = ? WHERE id = ?")
                .bind(status)
                .bind(&id)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    set_status("running").await;
    let (_, detail) = api.get(&root_t, &format!("/database-changes/{id}")).await;
    let rev = detail["change"]["revision"].clone();
    for (who, token) in [("peer", &peer_t), ("reviewer", &reviewer_t)] {
        let (s, body) = api
            .post(
                token,
                &format!("/database-changes/{id}/cancel"),
                json!({"revision": rev}),
            )
            .await;
        assert_eq!(s, 403, "{who} cancel of a running change: {body}");
    }
    let (_, detail) = api.get(&root_t, &format!("/database-changes/{id}")).await;
    assert_eq!(detail["change"]["status"], "running", "{detail}");
    assert_eq!(
        detail["change"]["cancellation_requested"], false,
        "{detail}"
    );

    // 6. Settling an unknown attempt needs change_execute too.
    set_status("outcome_unknown").await;
    sqlx::query(
        "INSERT INTO database_change_attempts(id,change_id,connection_id,node,script,state,\
         executor_id,content_hash,policy_revision,connection_fingerprint,ordinal) \
         VALUES('attempt-1',?,?,'shop','ALTER TABLE shop.t ADD c INT','outcome_unknown',?,'h',1,'f',0)",
    )
    .bind(&id)
    .bind(&conn)
    .bind(&root.id)
    .execute(&pool)
    .await
    .unwrap();
    let (s, body) = api
        .post(
            &peer_t,
            &format!("/database-changes/{id}/reconcile"),
            json!({"revision": rev, "attempt_id": "attempt-1", "outcome": "succeeded",
                   "note": "checked the table by hand"}),
        )
        .await;
    assert_eq!(s, 403, "peer reconcile: {body}");
    let (_, detail) = api.get(&root_t, &format!("/database-changes/{id}")).await;
    assert_eq!(detail["change"]["status"], "outcome_unknown", "{detail}");
    assert_eq!(
        detail["attempts"][0]["state"], "outcome_unknown",
        "{detail}"
    );
    let denied = json!({"revision":rev,"action":"aftercare","note":"Check count","due":chrono::Utc::now().timestamp_millis()});
    assert_eq!(api.post(&peer_t, &path, denied).await.0, 403);
    // The separate fixture needs an independent, unlocked synthetic target.
    let fixture_connection = prod_connection(&pool, &root, "Review fixture", &[]).await;
    review_ledger_fixture(&api, &pool, &fixture_connection).await;
    server.abort();
}

/// Exercise the actual HTTP handlers without a database driver. Seed and
/// advance the rollout ledger directly so no execution task can be spawned.
async fn review_ledger_fixture(api: &Api, pool: &otto_state::DbPool, connection_id: &str) {
    use otto_state::database_changes::{
        ChangeInput, ChangeTarget, DatabaseChangesRepo, TargetSnapshot,
    };
    let users = UsersRepo::new(pool.clone());
    let auth = otto_rbac::AuthRepo::new(pool.clone());
    let mut actors = Vec::new();
    for name in [
        "writer",
        "origin",
        "approver",
        "runner",
        "claimant",
        "settler",
        "inspector",
    ] {
        let user = users.create(name, "unused", name, true).await.unwrap();
        let token = auth.issue(&user.id).await.unwrap();
        actors.push((user.id, token));
    }
    let [writer, origin, approver, runner, claimant, settler, inspector] = actors.as_slice() else {
        unreachable!()
    };
    let target = ChangeTarget {
        connection_id: connection_id.into(),
        node: "db:shop".into(),
    };
    let mut input=ChangeInput{
        title:"Review synthetic columns".into(),
        description:String::new(),
        script:"-- 📦\r\nALTER TABLE orders ADD active INT; ALTER TABLE orders ADD verified INT; ALTER TABLE orders ADD id INT; DELETE FROM orders".into(),
        targets:vec![target.clone()],
    };
    let snapshots = [TargetSnapshot {
        target,
        environment: "prod".into(),
        policy_revision: 1,
        connection_fingerprint: "fixture".into(),
    }];
    let repo = DatabaseChangesRepo::new(pool.clone());
    let draft = repo.create(&input, &writer.0, &origin.0).await.unwrap();
    let url = format!("/database-changes/{}", draft.id);
    let review = format!("{url}/review");
    let ask = json!({"revision":draft.revision,"action":"question","start":7,"end":12,"note":"Why add these columns?"});
    assert_eq!(api.post(&approver.1, &review, ask.clone()).await.0, 400);
    let change = repo
        .validate(&draft, &runner.0, &snapshots, &writer.0, &origin.0)
        .await
        .unwrap();
    let change = repo
        .transition(&change, "awaiting_review", &writer.0, &origin.0, "")
        .await
        .unwrap();
    let (_, initial) = api.get(&approver.1, &url).await;
    let fixture = json!({"revision":change.revision,"tables":[{"name":"orders","columns":["id","customer"],"primary_key":"id","rows":[[1,"synthetic-value"]]}]});
    let (status, report) = api
        .post(&approver.1, &format!("{url}/rehearse"), fixture.clone())
        .await;
    assert_eq!(status, 200, "{report}");
    assert_eq!(report.as_array().unwrap().len(), 3);
    for i in 0..2 {
        assert_eq!(report[i]["verified"], true);
        assert_eq!(report[i]["affected"], 0);
        assert!(report[i]["lock_us"].is_u64());
    }
    assert_eq!(report[2]["failure"], "Column already exists.");
    assert!(report[2]["verified"].is_null());
    assert_eq!(api.post(&approver.1, &review, ask.clone()).await.0, 200);
    let (_, detail) = api.get(&approver.1, &url).await;
    assert_eq!(
        detail["change"]["content_hash"],
        initial["change"]["content_hash"]
    );
    assert!(!detail.to_string().contains("synthetic-value"));
    let events = detail["history"].as_array().unwrap();
    assert!(events
        .iter()
        .any(|e| e["action"] == "rehearsed" && e["data"]["observations"] == report));
    let question = events.iter().find(|e| e["action"] == "question").unwrap();
    assert_eq!(question["data"]["quote"], "ALTER");
    input.script.push(';');
    let revised = repo
        .revise(&change, &input, &writer.0, &origin.0)
        .await
        .unwrap();
    assert_eq!(api.post(&approver.1, &review, ask).await.0, 409);
    assert_eq!(
        api.post(&approver.1, &format!("{url}/rehearse"), fixture)
            .await
            .0,
        409
    );
    let rev = revised.revision;
    let resolve = json!({"revision":rev,"action":"resolve","event_id":question["id"]});
    let (_, detail) = api.get(&approver.1, &url).await;
    assert!(detail["history"].as_array().unwrap().contains(question));
    assert_eq!(
        api.post(&inspector.1, &review, resolve.clone()).await.0,
        409
    );
    assert_eq!(api.post(&approver.1, &review, resolve.clone()).await.0, 200);
    assert_eq!(api.post(&approver.1, &review, resolve).await.0, 409);
    let change = repo
        .validate(&revised, &runner.0, &snapshots, &writer.0, &origin.0)
        .await
        .unwrap();
    let change = repo
        .transition(&change, "awaiting_review", &writer.0, &origin.0, "")
        .await
        .unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    let window =
        |start: i64, end: i64| json!({"revision":rev,"action":"window","start":start,"end":end});
    let valid = window(now - 1000, now + 600_000);
    assert_eq!(api.post(&approver.1, &review, valid.clone()).await.0, 400);
    repo.transition(&change, "approved", &approver.0, &approver.0, "")
        .await
        .unwrap();
    assert_eq!(api.post(&writer.1, &review, valid.clone()).await.0, 400);
    let acted = auth
        .issue_impersonation_token(&inspector.0, &approver.0, chrono::Duration::minutes(5))
        .await
        .unwrap();
    assert_eq!(api.post(&acted, &review, valid.clone()).await.0, 400);
    for invalid in [
        window(now - 5000, now - 4000),
        window(now + 5000, now + 3000),
    ] {
        assert_eq!(api.post(&approver.1, &review, invalid).await.0, 400);
    }
    assert_eq!(api.post(&approver.1, &review, valid).await.0, 200);
    assert_eq!(
        api.post(&approver.1, &review, window(now - 1000, now + 800_000))
            .await
            .0,
        200
    );
    let aftercare = |due: i64| json!({"revision":rev,"action":"aftercare","note":"Verify replica count","due":due});
    assert_eq!(api.post(&runner.1, &review, aftercare(now)).await.0, 400);
    let approved = repo.get(&change.id).await.unwrap();
    let attempts = repo
        .claim(&approved, &snapshots, &runner.0, &claimant.0)
        .await
        .unwrap();
    let attempt = &attempts[0].id;
    repo.start_attempt(attempt).await.unwrap();
    repo.finish_attempt_progress(attempt, false, Some(2))
        .await
        .unwrap();
    let unknown = repo
        .finish(&change.id, &runner.0, &claimant.0)
        .await
        .unwrap();
    let peer = repo.create(&input, &writer.0, &origin.0).await.unwrap();
    let attest = |id: &str| json!({"revision":rev,"action":"attest","attempt_id":id,"note":"Verified columns independently"});
    assert_eq!(
        api.post(&inspector.1, &review, attest(attempt)).await.0,
        400
    );
    assert!(repo.target_locked(&peer).await.unwrap());
    repo.reconcile(
        &unknown,
        attempt,
        "partially_applied",
        "Verified first two columns",
        &settler.0,
        &settler.0,
    )
    .await
    .unwrap();
    assert_eq!(
        api.post(&inspector.1, &review, attest("never-started"))
            .await
            .0,
        400
    );
    for excluded in [writer, origin, runner, claimant, settler] {
        assert_eq!(api.post(&excluded.1, &review, attest(attempt)).await.0, 403);
        let borrowed = auth
            .issue_impersonation_token(&excluded.0, &inspector.0, chrono::Duration::minutes(5))
            .await
            .unwrap();
        assert_eq!(api.post(&borrowed, &review, attest(attempt)).await.0, 403);
    }
    assert_eq!(
        api.post(&inspector.1, &review, attest(attempt)).await.0,
        200
    );
    assert_eq!(
        api.post(&runner.1, &review, aftercare(i64::MAX)).await.0,
        400
    );
    assert_eq!(
        api.post(&runner.1, &review, aftercare(now + 60_000))
            .await
            .0,
        200
    );
    let events = repo.history(&approved.id).await.unwrap();
    let check = events.iter().find(|e| e.action == "aftercare").unwrap();
    let done =
        json!({"revision":rev,"action":"complete","event_id":check.id,"note":"Ten rows confirmed"});
    assert_eq!(api.post(&runner.1, &review, done.clone()).await.0, 200);
    assert_eq!(api.post(&runner.1, &review, done).await.0, 409);
    let events = repo.history(&approved.id).await.unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| e.action == "checked" && e.data["note"] == "Ten rows confirmed")
            .count(),
        1
    );
}
