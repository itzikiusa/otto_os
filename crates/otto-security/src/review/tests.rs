//! Security Review targets, profiles and the guarded send, against the
//! two-origin [`fixture`].

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use otto_core::secrets::SecretStore;
use otto_core::Error;
use otto_state::DbPool;

use super::fixture::{Fixture, ALICE, BOB, PARTNER_TOKEN};
use super::profiles::{
    self, Extract, Inject, InjectAs, Kind, LoginSpec, ProfileSpec, Role, Secret, Source,
};
use super::send::{SecurityClient, SendOutcome, SendRequest};
use super::targets::{self, ConfirmTarget, Environment, SecurityTarget, TargetSpec};

#[derive(Default)]
struct MemSecrets(Mutex<HashMap<String, String>>);

impl SecretStore for MemSecrets {
    fn put(&self, key: &str, value: &str) -> otto_core::Result<()> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn get(&self, key: &str) -> otto_core::Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn delete(&self, key: &str) -> otto_core::Result<()> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

struct Env {
    pool: DbPool,
    secrets: Arc<dyn SecretStore>,
    dir: tempfile::TempDir,
    client: SecurityClient,
    fixture: Fixture,
}

async fn env() -> Env {
    let pool = otto_state::db::test_pool().await;
    sqlx::query(
        "INSERT INTO workspaces (id, name, root_path, created_at) VALUES ('w', 'w', '/tmp', '')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemSecrets::default());
    let dir = tempfile::tempdir().unwrap();
    let client = SecurityClient::new(pool.clone(), secrets.clone(), dir.path().to_path_buf());
    Env {
        pool,
        secrets,
        dir,
        client,
        fixture: Fixture::start().await,
    }
}

impl Env {
    /// A local target, created and confirmed as the person would.
    async fn target(
        &self,
        name: &str,
        base_url: &str,
        edit: impl FnOnce(&mut TargetSpec),
    ) -> SecurityTarget {
        let mut spec = TargetSpec {
            name: name.into(),
            base_url: base_url.into(),
            environment: Environment::Local,
            allow_private: true,
            ..TargetSpec::default()
        };
        edit(&mut spec);
        let target = targets::create(&self.pool, "w", "owner", spec)
            .await
            .unwrap();
        let seen = targets::resolve(&target.spec).await.unwrap();
        let confirm = ConfirmTarget {
            addresses: seen.addresses,
            allow_private: true,
            acknowledged: true,
            typed_host: None,
        };
        targets::confirm(&self.pool, &target.id, "owner", confirm)
            .await
            .unwrap()
    }

    async fn login_profile(
        &self,
        target: &SecurityTarget,
        name: &str,
        account: (&str, &str),
        from: Source,
        inject: Inject,
    ) -> profiles::SecurityProfile {
        let extract_name = match from {
            Source::Json => "$.data.token",
            Source::Header => "x-auth-token",
            Source::Cookie => "SESSION",
        };
        let spec = ProfileSpec {
            name: name.into(),
            kind: Kind::Login,
            login: Some(LoginSpec {
                path: "/api/login".into(),
                body_template: r#"{"username":"{{username}}","password":"{{password}}"}"#.into(),
                extract: Extract {
                    from,
                    name: extract_name.into(),
                },
                ..LoginSpec::default()
            }),
            inject,
            ..ProfileSpec::default()
        };
        let secret = Secret::Login {
            username: account.0.into(),
            password: account.1.into(),
        };
        profiles::create(&self.pool, &self.secrets, &target.id, spec, secret)
            .await
            .unwrap()
    }

    async fn send(
        &self,
        target: &SecurityTarget,
        profile: Option<&str>,
        method: &str,
        path: &str,
    ) -> otto_core::Result<SendOutcome> {
        self.client
            .send(SendRequest {
                run_id: "run-1".into(),
                caller: "thread-1".into(),
                target_id: target.id.clone(),
                profile: profile.map(String::from),
                method: method.into(),
                path: path.into(),
                headers: BTreeMap::new(),
                body: None,
                note: None,
            })
            .await
    }
}

fn bearer() -> Inject {
    Inject {
        as_: InjectAs::Bearer,
        name: String::new(),
    }
}

#[test]
fn a_path_outside_the_scope_is_refused() {
    let spec = targets::normalize(TargetSpec {
        name: "gw".into(),
        base_url: "https://gw.example.com/api".into(),
        ..TargetSpec::default()
    })
    .unwrap();
    assert_eq!(
        spec.scoped_url("/api/orders/1?x=1", true).unwrap().as_str(),
        "https://gw.example.com/api/orders/1?x=1"
    );
    for path in [
        "//evil.example.com/api/x",
        "https://evil.example.com/api/x",
        "api/x",
        "/other",
        "/api/../admin",
        "/api/%2e%2e/admin",
        "/api\\..\\admin",
        "/api/x#frag",
        "/api/user/logout",
        "/api/log%6fut",
        "/api/ACCOUNT/Delete/1",
    ] {
        assert!(
            matches!(spec.scoped_url(path, true), Err(Error::Forbidden(_))),
            "accepted {path}"
        );
    }
    // The person's own login path is never refused by the excludes.
    assert!(spec.scoped_url("/api/password/login", false).is_ok());
}

#[test]
fn spec_rules_production_and_unsafe_methods() {
    let base = TargetSpec {
        name: "p".into(),
        base_url: "https://gw.example.com".into(),
        ..TargetSpec::default()
    };
    let posts = TargetSpec {
        allowed_methods: vec!["GET".into(), "post".into()],
        ..base.clone()
    };
    assert!(
        targets::normalize(posts.clone()).is_err(),
        "POST without the opt-in"
    );
    let opted = targets::normalize(TargetSpec {
        unsafe_methods_ok: true,
        ..posts.clone()
    })
    .unwrap();
    assert!(opted.method_allowed("POST") && !opted.method_allowed("DELETE"));
    let prod = TargetSpec {
        environment: Environment::Production,
        unsafe_methods_ok: true,
        ..posts
    };
    assert!(
        targets::normalize(prod).is_err(),
        "production takes safe methods only"
    );
    let prod = targets::normalize(TargetSpec {
        environment: Environment::Production,
        rate_rps: 3.0,
        ..base.clone()
    })
    .unwrap();
    assert_eq!(prod.rate_rps, 1.0);
    let remote = targets::normalize(base).unwrap();
    assert_eq!(
        (
            remote.rate_rps,
            remote.max_concurrency,
            remote.request_budget
        ),
        (3.0, 2, 2_000)
    );
    let public_http = TargetSpec {
        name: "h".into(),
        base_url: "http://gw.example.com".into(),
        ..TargetSpec::default()
    };
    assert!(
        targets::normalize(public_http).is_err(),
        "a public host needs https"
    );
}

#[tokio::test]
async fn unsafe_methods_and_excluded_paths_are_refused_before_sending() {
    let e = env().await;
    let api = e.target("api", &e.fixture.api_url(), |_| {}).await;
    for (method, path) in [
        ("POST", "/api/login"),
        ("DELETE", "/api/orders/1"),
        ("GET", "/api/logout"),
        ("GET", "//evil.example.com/"),
    ] {
        assert!(
            matches!(
                e.send(&api, None, method, path).await,
                Err(Error::Forbidden(_))
            ),
            "{method} {path}"
        );
    }
    let mut headers = BTreeMap::new();
    headers.insert("Authorization".to_string(), "Bearer forged".to_string());
    let forged = e.client.send(SendRequest {
        run_id: "run-1".into(),
        caller: "t".into(),
        target_id: api.id.clone(),
        profile: None,
        method: "GET".into(),
        path: "/api/me".into(),
        headers,
        body: None,
        note: None,
    });
    assert!(matches!(forged.await, Err(Error::Forbidden(_))));
    // Headers that re-route or re-frame a request past the method rule, the
    // excludes or the scope.
    for header in [
        "X-HTTP-Method-Override",
        "X-Method-Override",
        "X-Original-URL",
        "X-Rewrite-URL",
        "X-Forwarded-Host",
        "Transfer-Encoding",
        "Content-Length",
        "Connection",
    ] {
        let sent = e.client.send(SendRequest {
            run_id: "run-1".into(),
            caller: "t".into(),
            target_id: api.id.clone(),
            profile: None,
            method: "GET".into(),
            path: "/api/me".into(),
            headers: BTreeMap::from([(header.to_string(), "DELETE".to_string())]),
            body: None,
            note: None,
        });
        assert!(matches!(sent.await, Err(Error::Forbidden(_))), "{header}");
    }
    // A profile's logout path, though the target's excludes miss it.
    let ops = ProfileSpec {
        name: "ops".into(),
        kind: Kind::Static,
        inject: bearer(),
        logout_paths: vec!["/api/session/end".into()],
        ..ProfileSpec::default()
    };
    let secret = Secret::Static { value: "v".into() };
    profiles::create(&e.pool, &e.secrets, &api.id, ops, secret)
        .await
        .unwrap();
    assert!(matches!(
        e.send(&api, None, "GET", "/api/Session/End").await,
        Err(Error::Forbidden(ref m)) if m.contains("logout")
    ));
    assert!(
        e.fixture.arrivals().is_empty(),
        "nothing reached the target"
    );
}

#[tokio::test]
async fn the_request_past_the_budget_is_refused() {
    let e = env().await;
    let api = e
        .target("api", &e.fixture.api_url(), |s| s.request_budget = 2)
        .await;
    for _ in 0..2 {
        e.send(&api, None, "GET", "/api/public/orders")
            .await
            .unwrap();
    }
    let spent = e.send(&api, None, "GET", "/api/public/orders").await;
    assert!(
        matches!(spent, Err(Error::Forbidden(ref m)) if m.contains("budget")),
        "{spent:?}"
    );
    assert_eq!(e.client.budget_left("run-1", &api.id).await.unwrap(), 0);
    assert_eq!(e.fixture.arrivals().len(), 2, "the third never left");
}

#[tokio::test]
async fn a_dns_answer_outside_the_confirmed_set_is_refused_and_pauses_the_target() {
    let e = env().await;
    let url = format!("http://localhost:{}", e.fixture.api.port());
    let api = e.target("api", &url, |_| {}).await;
    // The host "moved": the confirmation holds an address localhost never answers.
    let mut conf = api.confirmation.clone().unwrap();
    conf.addresses = vec!["127.0.0.2".parse().unwrap()];
    targets::set_confirmation(&e.pool, &api.id, None, Some(&conf))
        .await
        .unwrap();
    let refused = e.send(&api, None, "GET", "/api/public/orders").await;
    assert!(
        matches!(refused, Err(Error::Conflict(ref m)) if m.contains("outside the confirmed addresses")),
        "{refused:?}"
    );
    assert!(e.fixture.arrivals().is_empty());
    let paused = targets::get(&e.pool, &api.id).await.unwrap().unwrap();
    assert!(
        paused.confirmation.is_none(),
        "the target waits for a new confirmation"
    );
    assert!(matches!(
        e.send(&api, None, "GET", "/api/public/orders").await,
        Err(Error::Forbidden(_))
    ));
}

#[tokio::test]
async fn confirming_binds_a_fresh_resolve_and_a_scope_edit_clears_it() {
    let e = env().await;
    let api = e.target("api", &e.fixture.api_url(), |_| {}).await;
    assert_eq!(
        api.confirmation.as_ref().unwrap().addresses,
        vec!["127.0.0.1".parse::<std::net::IpAddr>().unwrap()]
    );
    let wrong = ConfirmTarget {
        addresses: vec!["10.0.0.9".parse().unwrap()],
        allow_private: true,
        acknowledged: true,
        typed_host: None,
    };
    assert!(matches!(
        targets::confirm(&e.pool, &api.id, "owner", wrong).await,
        Err(Error::Conflict(_))
    ));
    let mut spec = api.spec.clone();
    spec.rate_rps = 5.0;
    assert!(
        targets::update(&e.pool, &api.id, spec.clone())
            .await
            .unwrap()
            .confirmation
            .is_some(),
        "a rate edit keeps it"
    );
    spec.base_url = e.fixture.partner_url();
    assert!(
        targets::update(&e.pool, &api.id, spec)
            .await
            .unwrap()
            .confirmation
            .is_none(),
        "a URL edit clears it"
    );
    let prod = targets::create(
        &e.pool,
        "w",
        "owner",
        TargetSpec {
            name: "prod".into(),
            base_url: e.fixture.api_url(),
            environment: Environment::Production,
            allow_private: true,
            ..TargetSpec::default()
        },
    )
    .await
    .unwrap();
    let seen = targets::resolve(&prod.spec).await.unwrap().addresses;
    let untyped = ConfirmTarget {
        addresses: seen.clone(),
        allow_private: true,
        acknowledged: true,
        typed_host: None,
    };
    assert!(matches!(
        targets::confirm(&e.pool, &prod.id, "owner", untyped).await,
        Err(Error::Forbidden(_))
    ));
    let typed = ConfirmTarget {
        addresses: seen,
        allow_private: true,
        acknowledged: true,
        typed_host: Some("127.0.0.1".into()),
    };
    assert!(targets::confirm(&e.pool, &prod.id, "owner", typed)
        .await
        .unwrap()
        .confirmation
        .is_some());
}

#[tokio::test]
async fn login_injects_the_session_as_bearer_header_and_cookie() {
    let e = env().await;
    let api = e.target("api", &e.fixture.api_url(), |_| {}).await;
    e.login_profile(&api, "as-bearer", ALICE, Source::Json, bearer())
        .await;
    e.login_profile(
        &api,
        "as-header",
        BOB,
        Source::Header,
        Inject {
            as_: InjectAs::Header,
            name: "x-auth".into(),
        },
    )
    .await;
    e.login_profile(
        &api,
        "as-cookie",
        ALICE,
        Source::Cookie,
        Inject {
            as_: InjectAs::Cookie,
            name: "SESSION".into(),
        },
    )
    .await;
    for (profile, id, via) in [
        ("as-bearer", 1, "bearer"),
        ("as-header", 2, "header"),
        ("as-cookie", 1, "cookie"),
    ] {
        let me = e.send(&api, Some(profile), "GET", "/api/me").await.unwrap();
        assert_eq!(me.status, 200, "{profile}: {}", me.body);
        let body: serde_json::Value = serde_json::from_str(&me.body).unwrap();
        assert_eq!(
            (body["id"].as_u64(), body["via"].as_str()),
            (Some(id), Some(via)),
            "{profile}"
        );
    }
    assert_eq!(e.fixture.logins(), 3);
    e.send(&api, Some("as-bearer"), "GET", "/api/me")
        .await
        .unwrap();
    assert_eq!(e.fixture.logins(), 3, "a live session is reused");
    let review = e.fixture.review_headers();
    assert!(
        !review.is_empty() && review.iter().all(|h| h == "run-1"),
        "{review:?}"
    );
}

#[tokio::test]
async fn a_401_logs_in_again_once() {
    let e = env().await;
    let api = e.target("api", &e.fixture.api_url(), |_| {}).await;
    e.login_profile(&api, "alice", ALICE, Source::Json, bearer())
        .await;
    assert_eq!(
        e.send(&api, Some("alice"), "GET", "/api/me")
            .await
            .unwrap()
            .status,
        200
    );
    e.fixture.expire_tokens();
    let again = e.send(&api, Some("alice"), "GET", "/api/me").await.unwrap();
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(e.fixture.logins(), 2, "exactly one re-login");
}

#[tokio::test]
async fn a_failed_login_is_never_retried() {
    let e = env().await;
    let api = e.target("api", &e.fixture.api_url(), |_| {}).await;
    let p = e
        .login_profile(
            &api,
            "alice",
            (ALICE.0, "wrong-password"),
            Source::Json,
            bearer(),
        )
        .await;
    for _ in 0..3 {
        let err = e
            .send(&api, Some("alice"), "GET", "/api/me")
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::Conflict(ref m) if m.contains("Login failed for alice")),
            "{err:?}"
        );
    }
    assert_eq!(e.fixture.logins(), 1, "one attempt, no automatic retry");
    let last = profiles::get(&e.pool, &p.id)
        .await
        .unwrap()
        .unwrap()
        .last_login
        .unwrap();
    assert!(!last.ok && last.status == Some(401));
    // The person fixes the password; that edit lifts the stop.
    let secret = Secret::Login {
        username: ALICE.0.into(),
        password: ALICE.1.into(),
    };
    profiles::update(&e.pool, &e.secrets, &p.id, p.spec.clone(), Some(secret))
        .await
        .unwrap();
    assert_eq!(
        e.send(&api, Some("alice"), "GET", "/api/me")
            .await
            .unwrap()
            .status,
        200
    );
}

/// R1: an edit that fails (the new name is taken) leaves the stored secret
/// and the row as they were; a good edit retires the superseded secret.
#[tokio::test]
async fn a_failed_profile_edit_keeps_the_old_secret() {
    let e = env().await;
    let api = e.target("api", &e.fixture.api_url(), |_| {}).await;
    let a = e
        .login_profile(&api, "alice", ALICE, Source::Json, bearer())
        .await;
    e.login_profile(&api, "bob", ALICE, Source::Json, bearer())
        .await;
    let before = profiles::get(&e.pool, &a.id).await.unwrap().unwrap();
    let stored = |r: String| {
        let s = e.secrets.clone();
        async move { otto_core::secrets::get_async(&s, &r).await.unwrap() }
    };
    let old_secret = stored(before.secret_ref.clone()).await;
    assert!(old_secret.is_some());
    let mut renamed = a.spec.clone();
    renamed.name = "bob".into();
    let new = Secret::Login {
        username: "mallory".into(),
        password: "other".into(),
    };
    let err = profiles::update(&e.pool, &e.secrets, &a.id, renamed, Some(new.clone()))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Conflict(_)), "{err:?}");
    let after = profiles::get(&e.pool, &a.id).await.unwrap().unwrap();
    assert_eq!(after.secret_ref, before.secret_ref);
    assert_eq!(stored(after.secret_ref.clone()).await, old_secret);

    profiles::update(&e.pool, &e.secrets, &a.id, a.spec.clone(), Some(new))
        .await
        .unwrap();
    let saved = profiles::get(&e.pool, &a.id).await.unwrap().unwrap();
    assert_ne!(saved.secret_ref, before.secret_ref);
    assert_eq!(stored(before.secret_ref).await, None);
    assert!(stored(saved.secret_ref).await.unwrap().contains("mallory"));
}

#[tokio::test]
async fn test_login_describes_the_token_without_its_value() {
    let e = env().await;
    let api = e.target("api", &e.fixture.api_url(), |_| {}).await;
    let p = e
        .login_profile(&api, "alice", ALICE, Source::Json, bearer())
        .await;
    let test = e.client.test_login(&p.id).await.unwrap();
    assert!(
        test.ok && test.token_kind.as_deref() == Some("jwt") && test.status == Some(200),
        "{test:?}"
    );
    assert_eq!(test.jwt.as_ref().unwrap().alg, "HS256");
    let shown = serde_json::to_string(&test).unwrap();
    assert!(e
        .fixture
        .issued_tokens()
        .iter()
        .all(|t| !shown.contains(t.as_str())));
}

#[tokio::test]
async fn profile_reads_never_carry_the_secret() {
    let e = env().await;
    let api = e.target("api", &e.fixture.api_url(), |_| {}).await;
    e.login_profile(
        &api,
        "alice",
        ("alice@example.com", ALICE.1),
        Source::Json,
        bearer(),
    )
    .await;
    let listed = profiles::list(&e.pool, &api.id).await.unwrap();
    let json = serde_json::to_string(&listed).unwrap();
    assert!(
        !json.contains(ALICE.1) && !json.contains("alice@example.com"),
        "{json}"
    );
    assert!(listed[0].has_secret && listed[0].username_hint == "al…@…");
    // One secondary account per target.
    let secondary = ProfileSpec {
        name: "b".into(),
        role: Role::Secondary,
        kind: Kind::Static,
        inject: bearer(),
        ..ProfileSpec::default()
    };
    let value = || Secret::Static {
        value: "x".repeat(8),
    };
    profiles::create(&e.pool, &e.secrets, &api.id, secondary.clone(), value())
        .await
        .unwrap();
    let again = ProfileSpec {
        name: "c".into(),
        ..secondary
    };
    assert!(matches!(
        profiles::create(&e.pool, &e.secrets, &api.id, again, value()).await,
        Err(Error::Conflict(_))
    ));
    // Deleting the target removes the Keychain items with it.
    targets::delete(&e.pool, &e.secrets, &api.id).await.unwrap();
    assert!(profiles::list(&e.pool, &api.id).await.unwrap().is_empty());
    for p in &listed {
        let key = profiles::secret_key(&p.id);
        let left = otto_core::secrets::get_async(&e.secrets, &key)
            .await
            .unwrap();
        assert!(left.is_none(), "{key} left in the Keychain");
    }
}

#[tokio::test]
async fn sends_hold_3_requests_a_second_under_10_concurrent_callers() {
    let e = env().await;
    let api = e
        .target("api", &e.fixture.api_url(), |s| {
            s.rate_rps = 3.0;
            s.max_concurrency = 4;
        })
        .await;
    let client = Arc::new(SecurityClient::new(
        e.pool.clone(),
        e.secrets.clone(),
        e.dir.path().into(),
    ));
    let req = SendRequest {
        run_id: "run-1".into(),
        caller: "t".into(),
        target_id: api.id.clone(),
        profile: None,
        method: "GET".into(),
        path: "/api/public/orders".into(),
        headers: BTreeMap::new(),
        body: None,
        note: None,
    };
    let tasks: Vec<_> = (0..10)
        .map(|_| {
            let (client, req) = (client.clone(), req.clone());
            tokio::spawn(async move { client.send(req).await })
        })
        .collect();
    for t in tasks {
        assert_eq!(t.await.unwrap().unwrap().status, 200);
    }
    let mut at = e.fixture.arrivals();
    at.sort();
    assert_eq!(at.len(), 10);
    for w in at.windows(4) {
        assert!(
            w[3] - w[0] >= std::time::Duration::from_millis(950),
            "4 requests within a second: {:?}",
            w[3] - w[0]
        );
    }
}

/// Records every span and event field, at every level.
struct Capture(Arc<Mutex<String>>);
struct Visit(Arc<Mutex<String>>);

impl tracing::field::Visit for Visit {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0
            .lock()
            .unwrap()
            .push_str(&format!("{}={value:?} ", field.name()));
    }
}

impl tracing::Subscriber for Capture {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn register_callsite(
        &self,
        _: &'static tracing::Metadata<'static>,
    ) -> tracing::subscriber::Interest {
        tracing::subscriber::Interest::always()
    }
    fn max_level_hint(&self) -> Option<tracing::level_filters::LevelFilter> {
        Some(tracing::level_filters::LevelFilter::TRACE)
    }
    fn new_span(&self, span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        span.record(&mut Visit(self.0.clone()));
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, values: &tracing::span::Record<'_>) {
        values.record(&mut Visit(self.0.clone()));
    }
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        event.record(&mut Visit(self.0.clone()));
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[tokio::test]
async fn credentials_never_reach_the_log_a_response_or_tracing() {
    // The process-wide subscriber: a thread-scoped one misses callsites whose
    // interest another test thread cached first.
    static TRACED: std::sync::OnceLock<Arc<Mutex<String>>> = std::sync::OnceLock::new();
    let traced = TRACED
        .get_or_init(|| {
            let buffer = Arc::new(Mutex::new(String::new()));
            tracing::subscriber::set_global_default(Capture(buffer.clone()))
                .expect("no other subscriber");
            buffer
        })
        .clone();
    let e = env().await;
    let api = e.target("api", &e.fixture.api_url(), |_| {}).await;
    let partner = e
        .target("partner", &e.fixture.partner_url(), |s| {
            s.expected = vec![targets::Expected {
                method: "HEAD".into(),
                status: 405,
                note: "session guard".into(),
            }];
        })
        .await;
    e.login_profile(&api, "alice", ALICE, Source::Json, bearer())
        .await;
    let ops = ProfileSpec {
        name: "ops".into(),
        kind: Kind::Static,
        inject: Inject {
            as_: InjectAs::Header,
            name: "x-partner-key".into(),
        },
        ..ProfileSpec::default()
    };
    profiles::create(
        &e.pool,
        &e.secrets,
        &partner.id,
        ops,
        Secret::Static {
            value: PARTNER_TOKEN.into(),
        },
    )
    .await
    .unwrap();

    let mut outcomes = vec![e
        .send(&api, Some("alice"), "GET", "/api/echo")
        .await
        .unwrap()];
    e.fixture.expire_tokens();
    outcomes.push(
        e.send(&api, Some("alice"), "GET", "/api/echo")
            .await
            .unwrap(),
    );
    outcomes.push(
        e.send(&api, Some("alice"), "GET", "/api/orders/2")
            .await
            .unwrap(),
    );
    outcomes.push(
        e.send(&partner, Some("ops"), "GET", "/v1/me")
            .await
            .unwrap(),
    );
    outcomes.push(
        e.send(&partner, Some("ops"), "HEAD", "/v1/me")
            .await
            .unwrap(),
    );
    let statuses: Vec<u16> = outcomes.iter().map(|o| o.status).collect();
    assert_eq!(statuses, [200, 200, 200, 200, 405]);
    assert!(
        outcomes[0].body.contains("[redacted]") && outcomes[0].body.contains("[credential:"),
        "{}",
        outcomes[0].body
    );
    let issued = e.fixture.issued_tokens();
    assert_eq!(issued.len(), 2, "a login and one re-login");

    let log = std::fs::read_to_string(super::log::path(e.dir.path(), "run-1").unwrap()).unwrap();
    assert_eq!(log.lines().count(), 5);
    let first: super::log::RequestRecord =
        serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(
        super::log::find(e.dir.path(), "run-1", &first.request_id)
            .await
            .unwrap(),
        Some(first)
    );
    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT spec_json, username_hint, last_login_json FROM security_auth_profiles",
    )
    .fetch_all(&e.pool)
    .await
    .unwrap();
    let sinks = [
        ("responses", serde_json::to_string(&outcomes).unwrap()),
        ("request log", log),
        ("tracing", traced.lock().unwrap().clone()),
        ("profile rows", format!("{rows:?}")),
    ];
    let secrets = [ALICE.1, PARTNER_TOKEN]
        .into_iter()
        .map(String::from)
        .chain(issued);
    for secret in secrets {
        for (sink, text) in &sinks {
            assert!(!text.contains(&secret), "{secret} leaked into the {sink}");
        }
    }
    assert!(
        sinks[2].1.contains("security review request"),
        "the capture saw the daemon's tracing: {:.2000}",
        sinks[2].1
    );
}

/// D5–D8 and agent cases against the fixture, with no agent at all.
mod checks_and_cases {
    use serde_json::json;

    use super::super::cases::{self, CaseVerdict, Picks};
    use super::super::checks::{self, CheckFinding, Verdict};
    use super::super::log;
    use super::super::probes::{self, Family, Member};
    use super::super::targets::Expected;
    use super::*;
    use crate::routes_discovery::DiscoveredEndpoint;

    fn route(method: &str, path: &str) -> DiscoveredEndpoint {
        DiscoveredEndpoint {
            method: method.into(),
            path: path.into(),
            root: String::new(),
            repo: String::new(),
            file: String::new(),
            line: None,
            framework: String::new(),
            auth_hint: None,
        }
    }

    impl Env {
        async fn profile(
            &self,
            target: &SecurityTarget,
            name: &str,
            role: Role,
            kind: Kind,
            secret: Secret,
            inject: Inject,
        ) {
            let spec = ProfileSpec {
                name: name.into(),
                role,
                kind,
                login: (kind == Kind::Login).then(|| LoginSpec {
                    path: "/api/login".into(),
                    body_template: r#"{"username":"{{username}}","password":"{{password}}"}"#
                        .into(),
                    extract: Extract {
                        from: Source::Json,
                        name: "$.data.token".into(),
                    },
                    ..LoginSpec::default()
                }),
                inject,
                ..ProfileSpec::default()
            };
            profiles::create(&self.pool, &self.secrets, &target.id, spec, secret)
                .await
                .unwrap();
        }

        /// The fixture's api origin with alice (primary) and bob (secondary).
        async fn api(&self) -> SecurityTarget {
            self.api_with(|_| {}).await
        }

        async fn api_with(&self, edit: impl FnOnce(&mut TargetSpec)) -> SecurityTarget {
            let api = self.target("api", &self.fixture.api_url(), edit).await;
            for (name, role, (u, p)) in [
                ("alice", Role::Primary, ALICE),
                ("bob", Role::Secondary, BOB),
            ] {
                let secret = Secret::Login {
                    username: u.into(),
                    password: p.into(),
                };
                self.profile(&api, name, role, Kind::Login, secret, bearer())
                    .await;
            }
            api
        }
    }

    /// The run's picks: alice as primary, bob as secondary.
    fn alice_and_bob() -> Picks {
        Picks {
            primary: Some("alice".into()),
            secondary: Some("bob".into()),
        }
    }

    fn of<'a>(report: &'a [CheckFinding], check: &str) -> Vec<&'a CheckFinding> {
        report.iter().filter(|f| f.check == check).collect()
    }

    #[tokio::test]
    async fn deterministic_checks_confirm_the_fixture_flaws_without_an_agent() {
        let e = env().await;
        let api = e.api().await;
        let routes = [
            route("GET", "/api/public/orders"),
            route("GET", "/api/my/orders"),
            route("GET", "/api/legacy/me"),
            route("GET", "/api/orders/:id"),
            route("POST", "/api/orders"),
        ];
        let report = checks::run(&e.client, "run-1", &api, &alice_and_bob(), &routes)
            .await
            .unwrap();
        assert!(report.skipped.is_empty(), "every request sent: {report:?}");
        for check in ["D3", "D4", "D5", "D6", "D7", "D8"] {
            assert!(
                report.ran.iter().any(|c| c == check),
                "{check} ran: {report:?}"
            );
        }

        let d5 = of(&report.findings, "D5");
        assert_eq!(d5.len(), 1, "only the public route: {d5:?}");
        assert!(d5[0].finding.path.ends_with("/api/public/orders"));
        assert_eq!(d5[0].verdict, Some(Verdict::Confirmed));
        assert_eq!(d5[0].request_ids.len(), 2);

        let d6 = of(&report.findings, "D6");
        assert_eq!(d6.len(), 1, "{d6:?}");
        assert_eq!(d6[0].verdict, Some(Verdict::Confirmed));
        assert!(
            d6[0].finding.path.contains("/api/orders/"),
            "{}",
            d6[0].finding.path
        );
        assert!(
            !d6[0].finding.path.ends_with("/2"),
            "bob's own order is no evidence"
        );
        assert_eq!(d6[0].request_ids.len(), 2);
        assert!(!d6[0].rule.is_empty(), "the verdict names its rule");

        let d8 = of(&report.findings, "D8");
        assert_eq!(d8.len(), 1, "only alg none on the legacy route: {d8:?}");
        assert!(d8[0].finding.path.ends_with("/api/legacy/me"));
        assert!(d8[0].finding.title.contains("alg: none"));
        assert_eq!(d8[0].verdict, Some(Verdict::Confirmed));
        assert_eq!(d8[0].finding.severity, crate::Severity::Critical);

        // The log is part of the run's evidence (otto-flows removes that
        // folder with the run).
        let log_path = log::path(e.dir.path(), "run-1").unwrap();
        assert!(log_path.starts_with(e.dir.path().join("otto-runs/thread-flow-evidence/run-1")));
        // Every request id the findings cite is in the run's request log.
        let logged = std::fs::read_to_string(log::path(e.dir.path(), "run-1").unwrap()).unwrap();
        for f in &report.findings {
            for id in &f.request_ids {
                assert!(logged.contains(id.as_str()), "{id} logged");
            }
        }
    }

    #[tokio::test]
    async fn nuclei_and_zap_run_only_with_the_unsafe_opt_in_and_never_on_production() {
        let e = env().await;
        let url = e.fixture.api_url();
        let plain = e.target("plain", &url, |_| {}).await;
        let opted = e
            .target("opted", &url, |s| {
                s.unsafe_methods_ok = true;
                s.allowed_methods = vec!["GET".into(), "POST".into()];
            })
            .await;
        // A confirmed production target needs the typed host; the rule reads the spec.
        let mut prod = plain.clone();
        prod.spec.environment = Environment::Production;
        assert!(checks::engines_refused(&plain)
            .unwrap()
            .contains("safe methods only"));
        assert!(checks::engines_refused(&prod)
            .unwrap()
            .contains("a production target"));
        assert_eq!(checks::engines_refused(&opted), None);
        // The engines refuse before anything spawns.
        let scans = crate::SecurityScans::new(&e.dir.path().join("tools"));
        for target in [&plain, &prod] {
            let cancel = tokio_util::sync::CancellationToken::new();
            let settings = crate::ScanSettings::default();
            let n = checks::nuclei(
                &scans,
                &e.client,
                "run-1",
                target,
                &Picks::default(),
                e.dir.path(),
                &[],
                &settings,
                &cancel,
            )
            .await;
            let z = checks::zap(
                &scans,
                &e.client,
                "run-1",
                target,
                &Picks::default(),
                e.dir.path(),
                None,
                &settings,
                &cancel,
            )
            .await;
            for res in [n.map(|_| ()), z.map(|_| ())] {
                assert!(
                    matches!(res, Err(otto_core::Error::Forbidden(_))),
                    "{res:?}"
                );
            }
        }
    }

    /// D9 logs in as the run's picked account, never the target's role
    /// primary, and its `-l` list holds only paths the engine may request:
    /// no exclude, no logout path, nothing outside the base path.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn nuclei_runs_as_the_picked_account_on_in_scope_paths_only() {
        let e = env().await;
        let base = format!("{}/api", e.fixture.api_url());
        let target = e
            .target("engines", &base, |s| {
                s.unsafe_methods_ok = true;
                s.allowed_methods = vec!["GET".into(), "POST".into()];
                s.path_excludes = vec!["/api/admin/*".into()];
            })
            .await;
        let header = || Inject {
            as_: InjectAs::Header,
            name: "x-otto-probe".into(),
        };
        for (name, role, value, logout) in [
            ("admin", Role::Primary, "role-primary-9f1", vec![]),
            (
                "member",
                Role::Secondary,
                "picked-member-3c7",
                vec!["/api/session/logout".to_string()],
            ),
        ] {
            let spec = ProfileSpec {
                name: name.into(),
                role,
                kind: Kind::Static,
                inject: header(),
                logout_paths: logout,
                ..ProfileSpec::default()
            };
            let secret = Secret::Static {
                value: value.into(),
            };
            profiles::create(&e.pool, &e.secrets, &target.id, spec, secret)
                .await
                .unwrap();
        }
        // Fails (no finding) on a missing list, an out-of-scope path in it,
        // or a secret file without the picked account's value.
        let script = r#"#!/bin/sh
LIST=""; FILE=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    -l) LIST="$2"; shift 2 ;;
    -secret-file) FILE="$2"; shift 2 ;;
    *) shift ;;
  esac
done
[ -n "$LIST" ] || exit 91
OK=""; FIRST=""
while IFS= read -r line || [ -n "$line" ]; do
  [ -n "$FIRST" ] || FIRST="$line"
  case "$line" in
    */api/admin*|*logout*|*/other*) exit 92 ;;
    */api/ok) OK=1 ;;
  esac
done < "$LIST"
[ -n "$OK" ] || exit 90
case "$(cat "$FILE")" in *role-primary-9f1*) exit 94 ;; *picked-member-3c7*) ;; *) exit 95 ;; esac
printf '%s\n' '{"template-id":"scoped","matched-at":"'"$FIRST"'","info":{"name":"Scoped","severity":"low","description":"d","tags":["exposure"]}}'
"#;
        let tools = e.dir.path().canonicalize().unwrap().join("tools");
        let (nuclei_dir, _) = crate::dast::tests::setup_cached_nuclei(&tools, script, true);
        crate::dast::tests::write_fresh_nuclei_markers(&nuclei_dir).await;
        let scans = crate::SecurityScans::new(&tools);
        let member = Picks {
            primary: Some("member".into()),
            secondary: None,
        };
        let paths: Vec<String> = [
            "/api/ok",
            "/api/admin/reset",
            "/api/session/logout",
            "/other/x",
        ]
        .map(String::from)
        .to_vec();
        let (_, findings) = checks::nuclei(
            &scans,
            &e.client,
            "run-1",
            &target,
            &member,
            &e.dir.path().canonicalize().unwrap(),
            &paths,
            &crate::ScanSettings::default(),
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            findings.len(),
            1,
            "the stub nuclei accepted its list and secret"
        );
    }

    /// ZAP's OpenAPI import keeps only the paths an engine may request.
    #[tokio::test]
    async fn the_zap_openapi_import_drops_excluded_logout_and_out_of_base_paths() {
        let e = env().await;
        let base = format!("{}/api", e.fixture.api_url());
        let target = e
            .target("zap-spec", &base, |s| {
                s.path_excludes = vec!["/api/admin/*".into()];
            })
            .await;
        let spec = json!({"openapi": "3.0.3", "paths": {
            "/api/ok": {}, "/api/orders/{id}": {}, "/api/admin/reset": {},
            "/api/session/logout": {}, "/other/x": {},
        }});
        let kept = checks::engine_openapi(&target, &["/api/session/logout".into()], &spec);
        let mut paths: Vec<&String> = kept["paths"].as_object().unwrap().keys().collect();
        paths.sort();
        assert_eq!(paths, ["/api/ok", "/api/orders/{id}"]);
    }

    #[tokio::test]
    async fn method_tampering_honours_the_targets_expected_behaviours() {
        let e = env().await;
        let mut found = Vec::new();
        for (name, expected) in [
            ("partner-plain", vec![]),
            (
                "partner",
                vec![Expected {
                    method: "HEAD".into(),
                    status: 405,
                    note: "PartnerSessionGuard".into(),
                }],
            ),
        ] {
            let partner = e
                .target(name, &e.fixture.partner_url(), |s| s.expected = expected)
                .await;
            let header = Inject {
                as_: InjectAs::Header,
                name: "x-partner-key".into(),
            };
            let secret = Secret::Static {
                value: PARTNER_TOKEN.into(),
            };
            e.profile(
                &partner,
                "operator",
                Role::Primary,
                Kind::Static,
                secret,
                header,
            )
            .await;
            let operator = Picks {
                primary: Some("operator".into()),
                secondary: None,
            };
            let report = checks::run(
                &e.client,
                "run-1",
                &partner,
                &operator,
                &[route("GET", "/v1/me")],
            )
            .await
            .unwrap();
            found.push(of(&report.findings, "D7").len());
        }
        assert_eq!(
            found,
            [1, 0],
            "HEAD 405 reported only where it is not expected"
        );
    }

    #[tokio::test]
    async fn agent_cases_run_through_the_scope_and_the_catalog_only() {
        let e = env().await;
        let api = e.api().await;
        let raw = vec![
            json!({"id": "idor", "lane": "access_control", "target": "api", "kind": "swap_identity",
                   "profile": "alice", "path": "/api/orders/{id}", "params": {"id": "1"},
                   "rationale": "no owner check"}),
            json!({"id": "own", "target": "api", "kind": "swap_identity", "profile": "alice",
                   "path": "/api/my/orders"}),
            json!({"id": "public", "target": "api", "kind": "request", "path": "/api/public/orders",
                   "expect": {"status": [401]}}),
            json!({"id": "probe", "target": "api", "kind": "probe", "profile": "alice",
                   "path": "/api/my/orders", "family": "sql", "param": "q"}),
            json!({"id": "own-payload", "target": "api", "kind": "probe", "path": "/api/my/orders",
                   "family": "sql", "param": "q", "payload": "' OR 1=1 --"}),
            json!({"id": "leave", "target": "api", "kind": "request", "path": "//evil.example.com/x",
                   "expect": {"status": [200]}}),
            json!({"id": "excluded", "target": "api", "kind": "drop_credential", "path": "/api/logout"}),
            json!({"id": "delete", "target": "api", "kind": "request", "method": "DELETE",
                   "path": "/api/orders/1", "expect": {"status": [403]}}),
            json!({"id": "elsewhere", "target": "other", "kind": "request", "path": "/",
                   "expect": {"status": [200]}}),
        ];
        let out = cases::run_cases(
            &e.client,
            "run-1",
            "thread-1",
            &[(api, alice_and_bob())],
            raw,
        )
        .await
        .unwrap();
        let by = |id: &str| out.results.iter().find(|r| r.id == id).unwrap();

        let idor = by("idor");
        assert_eq!(idor.verdict, CaseVerdict::Unexpected, "{idor:?}");
        assert_eq!(idor.request_ids.len(), 2);
        assert_eq!(
            by("own").verdict,
            CaseVerdict::Expected,
            "bob's own list differs"
        );
        assert_eq!(by("public").verdict, CaseVerdict::Unexpected);
        assert_eq!(
            by("probe").verdict,
            CaseVerdict::Expected,
            "{:?}",
            by("probe")
        );
        for id in ["own-payload", "leave", "excluded", "delete", "elsewhere"] {
            let r = by(id);
            assert_eq!(r.verdict, CaseVerdict::Refused, "{id}: {r:?}");
            assert!(
                !r.reason.is_empty() && r.request_ids.is_empty(),
                "{id}: {r:?}"
            );
        }
        assert!(by("own-payload").reason.contains("payload"));
        assert!(by("elsewhere").reason.contains("not part of this run"));
        assert!(by("delete").reason.contains("DELETE"));

        // The probe sent the baseline and the catalog's sql pair, nothing else.
        let mut allowed = vec!["1".to_string()];
        for m in probes::members(Family::Sql) {
            match m {
                Member::Differ { a, b, .. } => {
                    allowed.extend([a.replace("{v}", "1"), b.replace("{v}", "1")])
                }
                Member::Error { value, .. } => allowed.push(value.replace("{v}", "1")),
                Member::Marker { value, .. } => allowed.push(value.to_string()),
            }
        }
        let logged = std::fs::read_to_string(log::path(e.dir.path(), "run-1").unwrap()).unwrap();
        let probe = by("probe");
        assert_eq!(probe.request_ids.len(), 4);
        for line in logged.lines() {
            let rec: log::RequestRecord = serde_json::from_str(line).unwrap();
            if !probe.request_ids.contains(&rec.request_id) {
                continue;
            }
            let url = reqwest::Url::parse(&format!("http://x{}", rec.path)).unwrap();
            let sent: Vec<String> = url.query_pairs().map(|(_, v)| v.into_owned()).collect();
            assert_eq!(sent.len(), 1, "{}", rec.path);
            assert!(
                allowed.contains(&sent[0]),
                "{:?} is not a catalog payload",
                sent[0]
            );
        }
        assert!(out.budget_left["api"] < 2_000);
    }

    #[tokio::test]
    async fn only_the_accounts_picked_for_the_run_are_used() {
        let e = env().await;
        // The target holds alice (primary) and bob (secondary); the person
        // picked bob alone for this run.
        let api = e.api().await;
        let bob = Picks {
            primary: Some("bob".into()),
            secondary: None,
        };
        let raw = vec![
            json!({"id": "as-alice", "target": "api", "kind": "request", "profile": "alice",
                   "path": "/api/my/orders", "expect": {"status": [200]}}),
            json!({"id": "swap", "target": "api", "kind": "swap_identity", "path": "/api/my/orders"}),
            json!({"id": "drop", "target": "api", "kind": "drop_credential", "path": "/api/my/orders"}),
        ];
        let targets = [(api.clone(), bob.clone())];
        let out = cases::run_cases(&e.client, "run-1", "thread-1", &targets, raw)
            .await
            .unwrap();
        let by = |id: &str| out.results.iter().find(|r| r.id == id).unwrap();
        let alice = by("as-alice");
        assert_eq!(alice.verdict, CaseVerdict::Refused, "{alice:?}");
        assert!(alice.reason.contains("not one of the accounts") && alice.request_ids.is_empty());
        assert_eq!(
            by("swap").verdict,
            CaseVerdict::Refused,
            "no secondary was picked"
        );
        let drop = by("drop");
        assert_eq!(drop.verdict, CaseVerdict::Expected, "{drop:?}");

        let routes = [
            route("GET", "/api/my/orders"),
            route("GET", "/api/orders/:id"),
        ];
        let report = checks::run(&e.client, "run-2", &api, &bob, &routes)
            .await
            .unwrap();
        assert!(
            report.skipped.iter().any(|s| s.starts_with("D6")),
            "{report:?}"
        );
        for run in ["run-1", "run-2"] {
            let logged = std::fs::read_to_string(log::path(e.dir.path(), run).unwrap()).unwrap();
            for line in logged.lines() {
                let rec: log::RequestRecord = serde_json::from_str(line).unwrap();
                assert!(
                    matches!(rec.profile.as_deref(), None | Some("bob")),
                    "{rec:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn checks_cut_short_by_the_budget_say_so_in_coverage() {
        let e = env().await;
        let api = e.api_with(|s| s.request_budget = 3).await;
        let routes = [
            route("GET", "/api/public/orders"),
            route("GET", "/api/my/orders"),
            route("GET", "/api/legacy/me"),
        ];
        let report = checks::run(&e.client, "run-1", &api, &alice_and_bob(), &routes)
            .await
            .unwrap();
        assert!(
            report
                .skipped
                .iter()
                .any(|s| s.starts_with("D3:") && s.contains("not sent") && s.contains("budget")),
            "{report:?}"
        );
    }
}
