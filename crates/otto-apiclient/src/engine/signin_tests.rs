use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use otto_core::auth::BoxFuture;
use otto_core::signin::{SigninCookies, SigninUsed};
use otto_state::{DbPool, NewApiEnvironment};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;

struct NoKeys;

impl SecretStore for NoKeys {
    fn put(&self, _: &str, _: &str) -> otto_core::Result<()> {
        Ok(())
    }
    fn get(&self, _: &str) -> otto_core::Result<Option<String>> {
        Ok(None)
    }
    fn delete(&self, _: &str) -> otto_core::Result<()> {
        Ok(())
    }
}

/// `me`'s sign-in for `url`. The gate takes pass 2, which a renewal gives.
struct Passes {
    url: String,
    asked: AtomicUsize,
    signed_out: bool,
    /// Without Cloudflare: the session of the service itself.
    own_session: bool,
}

fn pass(generation: u64) -> SigninCookies {
    let header = format!("CF_Authorization=pass-number-{generation}");
    SigninCookies::new(header, generation, "s1".into(), "Staging".into())
}

const SESSION: &str = "0123456789abcdef0123";

impl SigninSource for Passes {
    fn cookies<'a>(
        &'a self,
        _: SigninConsumer,
        _: &'a str,
        _: &'a Url,
    ) -> BoxFuture<'a, otto_core::Result<Option<SigninCookies>>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Ok(Some(match self.own_session {
                true => {
                    let header = format!("lang=en; SID={SESSION}");
                    SigninCookies::new(header, 1, "s1".into(), "Staging".into())
                }
                false => pass(1),
            }))
        })
    }
    fn renew<'a>(
        &'a self,
        _: SigninConsumer,
        _: &'a str,
        _: &'a Url,
        _: u64,
    ) -> BoxFuture<'a, otto_core::Result<SigninCookies>> {
        Box::pin(async {
            match self.signed_out {
                true => Err(signin::signed_out("Staging", "s1")),
                false => Ok(pass(2)),
            }
        })
    }
    fn used<'a>(
        &'a self,
        kind: SigninConsumer,
        _: &'a str,
    ) -> BoxFuture<'a, otto_core::Result<Option<SigninUsed>>> {
        assert_eq!(kind, SigninConsumer::ApiEnv);
        Box::pin(async {
            Ok(Some(SigninUsed {
                url: self.url.clone(),
                owner_id: "me".into(),
                tcp: false,
            }))
        })
    }
}

#[derive(Clone)]
struct Desk {
    repo: ApiClientRepo,
    secrets: Arc<dyn SecretStore>,
    passes: Arc<Passes>,
}

#[async_trait::async_trait]
impl ApiClientCtx for Desk {
    fn clone_arc(&self) -> Arc<dyn ApiClientCtx> {
        Arc::new(self.clone())
    }
    fn repo(&self) -> ApiClientRepo {
        self.repo.clone()
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    fn signins(&self) -> Option<Arc<dyn SigninSource>> {
        Some(self.passes.clone())
    }
    async fn workspace_settings(&self, _: &Id) -> Option<Value> {
        None
    }
    async fn require_editor(&self, _: &User, _: &Id) -> otto_core::Result<()> {
        Ok(())
    }
    async fn tunnel_connection(&self, _: &Id, _: &Id) -> Result<Connection, String> {
        Err("no tunnels here".into())
    }
    fn broadcast(&self, _: Event) {}
    fn park_body(&self, _: &Id, _: &Id, _: Option<String>, _: Vec<u8>) -> Id {
        "parked".into()
    }
}

type Heads = Arc<Mutex<Vec<String>>>;

/// A gate and its service, which repeats the request's head. `/away` leaves for
/// `other`; `/login` sets a cookie of the service and one of the gate.
async fn service(other: Option<String>) -> (String, Heads) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let heads = Heads::default();
    let seen = heads.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = vec![0u8; 16384];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).into_owned();
            seen.lock().unwrap().push(head.clone());
            let gated = other.is_some() && !head.contains("CF_Authorization=pass-number-2");
            let (status, extra) = if gated {
                let to = "https://team.cloudflareaccess.com/cdn-cgi/access/login/x";
                ("302 Found", format!("Location: {to}\r\n"))
            } else if head.starts_with("GET /away ") {
                let to = other.as_deref().unwrap_or_default();
                ("302 Found", format!("Location: {to}/steal\r\n"))
            } else if head.starts_with("GET /private ") {
                ("401 Unauthorized", String::new())
            } else if head.starts_with("GET /logo ") {
                // Its "body" has every word of the request, "en" included.
                ("200 OK", "Content-Type: image/png\r\n".into())
            } else if head.starts_with("GET /login ") {
                let own = "Set-Cookie: app=own-session\r\n";
                let gate = "Set-Cookie: CF_Authorization=fresh-one\r\n";
                ("200 OK", format!("{own}{gate}"))
            } else {
                ("200 OK", String::new())
            };
            let (head, extra) = if head.starts_with("GET /pixels ") {
                ("green pixels", "Content-Type: image/png\r\n".to_string())
            } else {
                (head.as_str(), extra)
            };
            let answer = format!(
                "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{head}",
                head.len()
            );
            let _ = socket.write_all(answer.as_bytes()).await;
        }
    });
    (base, heads)
}

struct Room {
    desk: Desk,
    w: Id,
}

async fn room(url: &str, signed_out: bool) -> Room {
    let pool = DbPool::connect("sqlite::memory:").await.unwrap();
    otto_state::migrator().run(&pool).await.unwrap();
    // The jar is per workspace: one of its own for each test.
    let w = otto_core::new_id();
    sqlx::query(
        "INSERT INTO workspaces (id, name, root_path, settings_json, created_at) \
         VALUES (?, 'w', '/tmp', '{\"api_client\":{\"allow_local\":true}}', '2026-01-01T00:00:00Z')",
    )
    .bind(&w)
    .execute(&pool)
    .await
    .unwrap();
    let repo = ApiClientRepo::new(pool);
    let env = NewApiEnvironment {
        workspace_id: w.clone(),
        name: "Staging".into(),
        variables: json!({}),
        secret_keys: vec![],
        k8s_route: None,
    };
    let env = repo.create_environment(env).await.unwrap();
    repo.set_active(&w, &env.id).await.unwrap();
    let desk = Desk {
        repo,
        secrets: Arc::new(NoKeys),
        passes: Arc::new(Passes {
            url: format!("{url}/"),
            asked: AtomicUsize::new(0),
            signed_out,
            own_session: false,
        }),
    };
    Room { desk, w }
}

/// A sign-in without Cloudflare in front of the service.
async fn own_session_room(url: &str) -> Room {
    let mut room = room(url, false).await;
    room.desk.passes = Arc::new(Passes {
        url: format!("{url}/"),
        asked: AtomicUsize::new(0),
        signed_out: false,
        own_session: true,
    });
    room
}

fn person(id: &str) -> User {
    User {
        id: id.into(),
        username: id.into(),
        display_name: id.into(),
        is_root: false,
        disabled: false,
        created_at: chrono::Utc::now(),
    }
}

impl Room {
    async fn send(&self, who: &str, url: String, agent: bool) -> EngineResult<ApiResponse> {
        let user = person(who);
        let mut headers = HeaderMap::new();
        if agent {
            headers.insert("x-otto-agent", "mcp".parse().unwrap());
        }
        let auth = AuthContext::automation(&user, "test");
        let req = serde_json::from_value(json!({"method": "GET", "url": url})).unwrap();
        execute_service(&self.desk, &self.w, &user, &auth, &headers, req).await
    }
}

#[tokio::test]
async fn a_persons_send_passes_the_gate_and_the_cookie_stays_inside() {
    let (other, other_heads) = service(None).await;
    let (base, heads) = service(Some(other.clone())).await;
    let room = room(&base, false).await;

    // The service repeats what it got; the answer does not.
    let ok = room
        .send("me", format!("{base}/echo"), false)
        .await
        .unwrap();
    assert_eq!(ok.status, 200);
    assert!(ok.body.starts_with("GET /echo "), "{}", ok.body);
    assert!(!serde_json::to_string(&ok).unwrap().contains("pass-number"));
    assert_eq!(heads.lock().unwrap().len(), 2, "refused, renewed, repeated");
    let kept = room.desk.repo.list_history(&room.w, 50).await.unwrap();
    assert!(!serde_json::to_string(&kept)
        .unwrap()
        .contains("pass-number"));

    // The service's own cookie is kept and sent beside the gate's.
    let login = room.send("me", format!("{base}/login"), false).await;
    assert!(!login.unwrap().headers.to_string().contains("fresh-one"));
    room.send("me", format!("{base}/echo"), false)
        .await
        .unwrap();
    let last = heads.lock().unwrap().last().unwrap().clone();
    assert!(
        last.contains("app=own-session; CF_Authorization=pass-number-2"),
        "{last}"
    );
    let jar = cookie_jar(&jar_scope(&room.w, &"me".to_string()));
    let names: Vec<String> = jar
        .lock()
        .unwrap()
        .iter_any()
        .map(|c| c.name().to_string())
        .collect();
    assert_eq!(names, ["app"], "the person can list this jar");

    // A redirect to another host is shown, never followed.
    let away = room
        .send("me", format!("{base}/away"), false)
        .await
        .unwrap();
    assert_eq!(away.status, 302);
    assert!(other_heads.lock().unwrap().is_empty());
}

#[tokio::test]
async fn nobody_else_and_no_other_host_gets_the_sign_in() {
    let (other, other_heads) = service(None).await;
    let (base, heads) = service(Some(other.clone())).await;
    let room = room(&base, false).await;
    // An agent, somebody else of the workspace, another host.
    let _ = room.send("me", format!("{base}/echo"), true).await;
    let _ = room.send("you", format!("{base}/echo"), false).await;
    let _ = room.send("me", format!("{other}/echo"), false).await;
    assert_eq!(room.desk.passes.asked.load(Ordering::SeqCst), 0);
    for heads in [heads, other_heads] {
        let heads = heads.lock().unwrap();
        assert!(!heads.is_empty());
        assert!(!heads.iter().any(|h| h.contains("CF_Authorization")));
    }
}

#[tokio::test]
async fn signed_out_has_its_own_code() {
    let (base, _) = service(Some("http://127.0.0.1:9".into())).await;
    let room = room(&base, true).await;
    let e = room.send("me", format!("{base}/echo"), false).await;
    let e: otto_core::Error = e.unwrap_err().into();
    assert_eq!(e.code(), "signed_out", "{e}");
}

/// A 401 is the answer the person asked for: shown as it came, sent once, with
/// the way back in beside it.
#[tokio::test]
async fn an_ended_session_of_the_service_keeps_its_answer() {
    let (base, heads) = service(None).await;
    let room = own_session_room(&base).await;
    let sent = room.send("me", format!("{base}/private"), false).await;
    let resp = sent.unwrap();
    assert_eq!(resp.status, 401);
    assert_eq!(heads.lock().unwrap().len(), 1);
    let said = resp.trace.iter().find(|s| s.label == SESSION_ENDED);
    assert_eq!(
        said.unwrap().detail,
        signin::signed_out_message("Staging", "s1")
    );
    let fine = room.send("me", format!("{base}/echo"), false).await;
    assert!(!fine.unwrap().trace.iter().any(|s| s.label == SESSION_ENDED));
}

#[test]
fn a_setting_in_a_cookie_is_not_a_secret() {
    let of = |header: &str| secret_values(header).collect::<Vec<_>>();
    assert_eq!(
        of(&format!("lang=en; theme=light; SID={SESSION}")),
        [SESSION]
    );
    assert_eq!(
        of("CF_Authorization=short; CF_Binding=abcd"),
        ["short", "abcd"]
    );
}

#[tokio::test]
async fn a_download_is_dropped_only_when_it_holds_the_session() {
    let (base, _) = service(None).await;
    let room = own_session_room(&base).await;
    // It repeats the request, session included.
    let echoed = room.send("me", format!("{base}/logo"), false).await;
    assert!(echoed.unwrap().body_base64.is_empty());
    // The same bytes without the session: "lang=en" does not cost the image.
    let plain = room.send("me", format!("{base}/pixels"), false).await;
    assert!(!plain.unwrap().body_base64.is_empty());
}
