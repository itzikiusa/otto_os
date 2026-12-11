//! The Environments routes end to end (design §9): presets and job links
//! saved and validated, an agent's credential refused on every write, and
//! the environments read against a local bare repository (no network).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::extract::Request;
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::{Extension, Router};
use chrono::Utc;
use otto_core::auth::{with_request_credential, AuthUser, RequestCredential};
use otto_core::domain::User;
use otto_core::secrets::SecretStore;
use otto_jenkins::{controllers, CreateControllerReq, JenkinsCtx};
use otto_state::DbPool;
use serde_json::{json, Value};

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

struct Ctx {
    pool: DbPool,
    secrets: Arc<dyn SecretStore>,
    data: PathBuf,
}

impl JenkinsCtx for Ctx {
    fn pool(&self) -> DbPool {
        self.pool.clone()
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    fn data_dir(&self) -> &Path {
        &self.data
    }
}

fn g(dir: &Path, args: &[&str]) {
    let out = otto_git_cmd::test_git()
        .current_dir(dir)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A bare deploy repository with `eu/staging/shop/gateway` at version
/// `2.1.0-41-abc1234`; returns its file:// URL.
fn deploy_repo(root: &Path) -> String {
    let work = root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    g(&work, &["init", "-q", "-b", "eu/staging/shop/gateway"]);
    std::fs::write(
        work.join("values.yml"),
        "svc:\n  version: 2.1.0-41-abc1234\n",
    )
    .unwrap();
    g(&work, &["add", "values.yml"]);
    g(
        &work,
        &["commit", "-q", "-m", "gateway ver: 2.1.0-41-abc1234"],
    );
    let bare = root.join("deploy.git");
    g(
        root,
        &[
            "clone",
            "-q",
            "--bare",
            work.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );
    format!("file://{}", bare.display())
}

/// Otto's Jenkins routes for one person (`x-agent` = an agent session's
/// credential); returns the base URL and a controller id.
async fn otto(data: PathBuf) -> (String, String) {
    let pool = otto_state::db::test_pool().await;
    let user = User {
        id: "u1".into(),
        username: "person".into(),
        display_name: "Person".into(),
        is_root: true,
        disabled: false,
        created_at: Utc::now(),
    };
    sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES ('u1', 'person', 'x', 'Person', 1, ?)")
        .bind(Utc::now().to_rfc3339())
        .execute(&pool)
        .await
        .unwrap();
    let ctx = Arc::new(Ctx {
        pool,
        secrets: Arc::new(MemSecrets::default()),
        data,
    });
    let c = controllers::create(
        ctx.as_ref(),
        &user.id,
        CreateControllerReq {
            name: "ci".into(),
            url: "http://127.0.0.1:9/".into(),
            username: "otto".into(),
            token: "t".into(),
            allow_private: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    async fn caller(req: Request, next: Next) -> Response {
        let agent = req.headers().contains_key("x-agent");
        let cred = RequestCredential {
            agent,
            root_withheld: false,
        };
        with_request_credential(cred, next.run(req)).await
    }
    let app: Router = otto_jenkins::api_router(ctx)
        .layer(middleware::from_fn(caller))
        .layer(Extension(AuthUser(user)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, c.id)
}

#[tokio::test]
async fn presets_and_links_drive_the_environments_tab() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = deploy_repo(tmp.path());
    let (base, id) = otto(tmp.path().join("data")).await;
    let ctl = format!("{base}/jenkins/controllers/{id}");
    let web = reqwest::Client::new();

    // Nothing linked yet: no presets, no links, and no environments.
    let cfg: Value = web
        .get(format!("{ctl}/env-config"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cfg, json!({"presets": null, "links": {}}));
    let r = web
        .get(format!("{ctl}/environments?job=shop/gateway"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);

    let presets = json!({
        "name": "Shop", "deploy_repo": repo, "version_key": "svc.version",
        "presets": [
            {"name": "Staging", "branch": "eu/staging/{project}/{name}", "argocd_app": "{name}-stg-{project}"},
            {"name": "Production", "branch": "eu/production/{project}/{name}"}
        ]
    });
    // An agent's credential cannot save presets or a link.
    for (path, body) in [
        ("env-presets".to_string(), presets.clone()),
        (
            "env-link?job=shop/gateway".to_string(),
            json!({"deploy_name": "gateway"}),
        ),
    ] {
        let r = web
            .put(format!("{ctl}/{path}"))
            .header("x-agent", "1")
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "{path}");
    }
    let r = web
        .delete(format!("{ctl}/env-link?job=x"))
        .header("x-agent", "1")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);

    // A bad template is refused with the reason.
    let mut bad = presets.clone();
    bad["presets"][0]["branch"] = json!("eu/{env}/{name}");
    let r = web
        .put(format!("{ctl}/env-presets"))
        .json(&bad)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let saved: Value = web
        .put(format!("{ctl}/env-presets"))
        .json(&presets)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        saved["version_file"], "values.yml",
        "the default is filled in"
    );

    let r = web
        .put(format!("{ctl}/env-link?job=shop/gateway"))
        .json(&json!({"deploy_name": "gateway"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400, "the templates use {{project}}");
    let resolved: Value = web
        .put(format!("{ctl}/env-link?job=shop/gateway"))
        .json(&json!({"deploy_name": "gateway", "project": "shop", "releases_filter": "release"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        resolved["environments"][0]["branch"],
        "eu/staging/shop/gateway"
    );
    assert_eq!(
        resolved["environments"][0]["argocd_app"],
        "gateway-stg-shop"
    );

    let cfg: Value = web
        .get(format!("{ctl}/env-config"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cfg["presets"]["name"], "Shop");
    assert_eq!(cfg["links"]["shop/gateway"]["project"], "shop");

    let env: Value = web
        .get(format!("{ctl}/environments?job=shop/gateway"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(env["job"], "shop/gateway");
    assert_eq!(env["rows"][0]["version"], "2.1.0-41-abc1234");
    assert_eq!(env["rows"][0]["build"], 41);
    assert_eq!(env["rows"][0]["source_commit"], "abc1234");
    assert_eq!(
        env["rows"][0]["commit"]["subject"],
        "gateway ver: 2.1.0-41-abc1234"
    );
    assert!(env["rows"][1]["error"].is_string(), "{env}");
    assert!(env["read_at"].is_string());

    // Only `kept=1` (the tab's paint read) may get the saved answer while
    // the read runs behind; a plain read (`otto.ci_environments`) and
    // `kept=1&fresh=1` wait for git.
    let read = |q: &'static str| {
        let (web, url) = (
            web.clone(),
            format!("{ctl}/environments?job=shop/gateway{q}"),
        );
        async move {
            web.get(url)
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    let deploy = |build: u32| {
        let work = tmp.path().join("work");
        let v = format!("2.1.0-{build}-abc1234");
        std::fs::write(work.join("values.yml"), format!("svc:\n  version: {v}\n")).unwrap();
        g(
            &work,
            &["commit", "-q", "-am", &format!("gateway ver: {v}")],
        );
        let bare = tmp.path().join("deploy.git");
        g(&work, &["push", "-q", bare.to_str().unwrap(), "HEAD"]);
    };
    deploy(42);
    let env = read("").await;
    assert_eq!(
        (env["rows"][0]["build"].clone(), env["refreshing"].clone()),
        (json!(42), json!(false)),
        "{env}"
    );
    deploy(43);
    let env = read("&kept=1").await;
    assert_eq!(
        (env["rows"][0]["build"].clone(), env["refreshing"].clone()),
        (json!(42), json!(true)),
        "{env}"
    );
    let env = read("&kept=1&fresh=1").await;
    assert_eq!(
        (env["rows"][0]["build"].clone(), env["refreshing"].clone()),
        (json!(43), json!(false)),
        "{env}"
    );
    // The source card needs a source repository.
    let r = web
        .get(format!("{ctl}/environments/sources?job=shop/gateway"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);

    // With one, the source read names the commits asked for that its fetch
    // brought (whose change a row deploys); unknown ones are left out. The
    // first read answers before that fetch: `fresh=1` waits for it.
    let src = tmp.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    g(&src, &["init", "-q", "-b", "release/2.1"]);
    g(
        &src,
        &["commit", "-q", "--allow-empty", "-m", "faster checkout"],
    );
    let out = otto_git_cmd::test_git()
        .current_dir(&src)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let link = json!({"deploy_name": "gateway", "project": "shop", "releases_filter": "release",
        "source_repo": format!("file://{}", src.display())});
    let r = web
        .put(format!("{ctl}/env-link?job=shop/gateway"))
        .json(&link)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let short = &sha[..7];
    let s: Value = web
        .get(format!(
            "{ctl}/environments/sources?job=shop/gateway&commits={short},abc1234&fresh=1"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(s["commits"][short]["author"], "Test", "{s}");
    assert_eq!(s["commits"][short]["sha"], sha.as_str());
    assert!(s["commits"].get("abc1234").is_none(), "{s}");

    // The same rule for the source card: a new release branch shows on a
    // plain read; `kept=1` gets the saved list, marked; `kept=1&fresh=1` waits.
    let sources = |q: &'static str| {
        let (web, url) = (
            web.clone(),
            format!("{ctl}/environments/sources?job=shop/gateway{q}"),
        );
        async move {
            web.get(url)
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    let has = |s: &Value, branch: &str| s["refs"].to_string().contains(branch);
    g(&src, &["checkout", "-q", "-b", "release/2.2"]);
    let s = sources("").await;
    assert!(has(&s, "release/2.2") && s["refreshing"] == false, "{s}");
    g(&src, &["checkout", "-q", "-b", "release/2.3"]);
    let s = sources("&kept=1").await;
    assert!(!has(&s, "release/2.3") && s["refreshing"] == true, "{s}");
    let s = sources("&kept=1&fresh=1").await;
    assert!(has(&s, "release/2.3") && s["refreshing"] == false, "{s}");

    let r = web
        .delete(format!("{ctl}/env-link?job=shop/gateway"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    let cfg: Value = web
        .get(format!("{ctl}/env-config"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cfg["links"], json!({}));
    let r = web
        .delete(format!("{ctl}/env-presets"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
}
