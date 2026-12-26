//! The service against a scripted page: what it types, when it stops, and who
//! gets the cookies.
#![allow(clippy::disallowed_methods)] // the secret store here is a map in memory

use std::collections::{HashMap as Map, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use async_trait::async_trait;
use otto_state::NewBrowserCredential;

use super::*;
use crate::page::{PageError, Press, Refusal};
use crate::types::BindingOptions;

const APP: &str = "https://jenkins.example.com/";
const IDP: &str = "login.microsoftonline.com";
const PASSWORD: &str = "correct horse battery";

#[derive(Default)]
struct Mem {
    items: Mutex<Map<String, String>>,
    /// The Keychain does not open.
    locked: AtomicBool,
    /// Milliseconds a write takes.
    slow_put: AtomicU64,
    /// It opens, but takes nothing in.
    refuses: AtomicBool,
}

impl SecretStore for Mem {
    fn put(&self, k: &str, v: &str) -> Result<()> {
        std::thread::sleep(Duration::from_millis(self.slow_put.load(Ordering::SeqCst)));
        if self.refuses.load(Ordering::SeqCst) {
            return Err(Error::Internal("the keychain takes nothing".into()));
        }
        self.items.lock().unwrap().insert(k.into(), v.into());
        Ok(())
    }
    fn get(&self, k: &str) -> Result<Option<String>> {
        if self.locked.load(Ordering::SeqCst) {
            return Err(Error::Internal("the keychain is locked".into()));
        }
        Ok(self.items.lock().unwrap().get(k).cloned())
    }
    fn delete(&self, k: &str) -> Result<()> {
        self.items.lock().unwrap().remove(k);
        Ok(())
    }
}

/// Shows its pages in order; an action turns the page.
struct FakePage {
    pages: Mutex<VecDeque<Facts>>,
    acts: Arc<Mutex<Vec<Input>>>,
    unreachable: bool,
    /// Pages open now, over the whole room.
    open_now: Arc<AtomicUsize>,
    pass: String,
    /// Without Cloudflare: the service's own session cookie.
    own_session: bool,
}

fn access_cookie(value: &str) -> BrowserCookie {
    serde_json::from_value(json!({
        "name": "CF_Authorization", "value": value, "domain": "jenkins.example.com",
        "path": "/", "secure": true,
    }))
    .unwrap()
}

#[async_trait]
impl SigninPage for FakePage {
    async fn open(&self, _: &str) -> Result<()> {
        if self.unreachable {
            return Err(Error::Upstream("no network".into()));
        }
        Ok(())
    }
    async fn read(&self, _: &Target) -> Result<Facts> {
        Ok(self.pages.lock().unwrap().front().cloned().unwrap())
    }
    async fn act(&self, _: &Target, input: &Input) -> Result<std::result::Result<(), Refusal>> {
        self.acts.lock().unwrap().push(input.clone());
        let mut pages = self.pages.lock().unwrap();
        if pages.len() > 1 {
            pages.pop_front();
        }
        Ok(Ok(()))
    }
    async fn cookies(&self) -> Result<Vec<BrowserCookie>> {
        let on_app = self.pages.lock().unwrap().front().unwrap().kind == Kind::App;
        Ok(if on_app {
            let mut cookie = access_cookie(&self.pass);
            if self.own_session {
                cookie.name = "JSESSIONID".into();
            }
            vec![cookie]
        } else {
            vec![]
        })
    }
    async fn close(&self) {
        self.open_now.fetch_sub(1, Ordering::SeqCst);
    }
    fn alive(&self) -> bool {
        true
    }
    fn watched(&self) -> bool {
        false
    }
}

struct Host {
    pool: DbPool,
    keychain: Arc<Mem>,
    secrets: Arc<dyn SecretStore>,
    open_now: Arc<AtomicUsize>,
    /// Milliseconds the browser takes to start.
    slow_start: AtomicU64,
    /// Browsers starting at this moment, and the most there were at once.
    starting: AtomicUsize,
    most_starting: AtomicUsize,
    /// Milliseconds the audit log takes.
    slow_audit: AtomicU64,
    own_session: AtomicBool,
    cleared: Mutex<Vec<Id>>,
    /// One script per page the service opens.
    scripts: Mutex<VecDeque<Vec<Facts>>>,
    acts: Arc<Mutex<Vec<Input>>>,
    opened: Mutex<Vec<bool>>,
    unreachable: AtomicBool,
    allowed: AtomicBool,
    notices: Mutex<Vec<SigninNotice>>,
    audits: Mutex<Vec<String>>,
}

impl SigninHost for Host {
    fn pool(&self) -> DbPool {
        self.pool.clone()
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    fn open_page(&self, open: OpenPage) -> BoxFuture<'_, Result<Arc<dyn SigninPage>>> {
        let n = {
            let mut opened = self.opened.lock().unwrap();
            opened.push(open.policy.is_some());
            opened.len()
        };
        let script = self
            .scripts
            .lock()
            .unwrap()
            .pop_front()
            .expect("a page nobody expected");
        let page: Arc<dyn SigninPage> = Arc::new(FakePage {
            pages: Mutex::new(script.into()),
            acts: self.acts.clone(),
            unreachable: self.unreachable.load(Ordering::SeqCst),
            open_now: self.open_now.clone(),
            pass: format!("pass-{n}"),
            own_session: self.own_session.load(Ordering::SeqCst),
        });
        Box::pin(async move {
            let start = self.slow_start.load(Ordering::SeqCst);
            let now = self.starting.fetch_add(1, Ordering::SeqCst) + 1;
            self.most_starting.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(start)).await;
            self.starting.fetch_sub(1, Ordering::SeqCst);
            self.open_now.fetch_add(1, Ordering::SeqCst);
            Ok(page)
        })
    }
    fn may_use_credentials<'a>(&'a self, _: &'a Id, _: &'a Id) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async { Ok(self.allowed.load(Ordering::SeqCst)) })
    }
    fn changed(&self, _: &Id) {}
    fn notify(&self, n: SigninNotice) -> BoxFuture<'_, ()> {
        self.notices.lock().unwrap().push(n);
        Box::pin(async {})
    }
    fn clear_notice<'a>(&'a self, id: &'a Id, _: &'a Id) -> BoxFuture<'a, ()> {
        self.cleared.lock().unwrap().push(id.clone());
        Box::pin(async {})
    }
    fn audit(&self, e: NewAuditEntry) -> BoxFuture<'_, ()> {
        self.audits
            .lock()
            .unwrap()
            .push(format!("{} {:?}", e.action, e.detail));
        let takes = Duration::from_millis(self.slow_audit.load(Ordering::SeqCst));
        Box::pin(tokio::time::sleep(takes))
    }
}

struct Room {
    host: Arc<Host>,
    signins: Arc<Signins>,
    me: Id,
    id: Id,
}

fn page(host: &str, kind: Kind) -> Facts {
    Facts {
        kind,
        host: host.into(),
        https: true,
        top: true,
        ..Facts::default()
    }
}

fn whole_sign_in() -> Vec<Facts> {
    vec![
        page("example.cloudflareaccess.com", Kind::Provider),
        page(IDP, Kind::Username),
        page(IDP, Kind::Password),
        page(IDP, Kind::StaySignedIn),
        page("jenkins.example.com", Kind::App),
    ]
}

async fn room(scripts: Vec<Vec<Facts>>) -> Room {
    let pool = otto_state::db::test_pool().await;
    for sql in [
        "INSERT INTO users (id, username, display_name, password_hash, is_root, disabled, created_at)
         VALUES ('u', 'u', 'U', 'x', 0, 0, '2026-01-01T00:00:00Z')",
        "INSERT INTO workspaces (id, name, root_path, settings_json, created_at)
         VALUES ('w', 'W', '/tmp', '{}', '2026-01-01T00:00:00Z')",
        "INSERT INTO jenkins_controllers (id, name, url, username, created_at, updated_at)
         VALUES ('j', 'CI', 'https://jenkins.example.com', 'ci', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    let keychain = Arc::new(Mem::default());
    let secrets: Arc<dyn SecretStore> = keychain.clone();
    secrets.put("browser-cred-c", PASSWORD).unwrap();
    BrowserCredentialsRepo::new(pool.clone())
        .create(NewBrowserCredential {
            id: "c".into(),
            workspace_id: "w".into(),
            domain: "microsoftonline.com".into(),
            username: "p@example.com".into(),
            keychain_ref: "browser-cred-c".into(),
            allow_agent_use: false,
            notes: String::new(),
        })
        .await
        .unwrap();
    let host = Arc::new(Host {
        pool,
        keychain,
        secrets,
        open_now: Arc::default(),
        slow_start: AtomicU64::new(0),
        starting: AtomicUsize::new(0),
        most_starting: AtomicUsize::new(0),
        slow_audit: AtomicU64::new(0),
        own_session: AtomicBool::new(false),
        cleared: Mutex::default(),
        scripts: Mutex::new(scripts.into()),
        acts: Arc::default(),
        opened: Mutex::default(),
        unreachable: AtomicBool::new(false),
        allowed: AtomicBool::new(true),
        notices: Mutex::default(),
        audits: Mutex::default(),
    });
    let signins = Signins::new(host.clone());
    let me: Id = "u".into();
    let made = signins
        .create(
            &me,
            CreateSignin {
                name: "Jenkins".into(),
                url: APP.into(),
                credential_id: "c".into(),
                hosts: vec![IDP.into()],
                provider: None,
            },
        )
        .await
        .unwrap();
    let binding = Binding {
        kind: SigninConsumer::Jenkins,
        consumer_id: "j".into(),
        signin_id: made.id.clone(),
        options: BindingOptions::default(),
    };
    signins
        .bind(&me, binding, Some("https://jenkins.example.com/ci"))
        .await
        .unwrap();
    Room {
        host,
        signins,
        me,
        id: made.id,
    }
}

impl Room {
    /// As if [`NOT_NOW_PAUSE`] had gone by.
    fn after_the_pause(&self) {
        let entry = self.signins.entry(&self.id);
        let paused = entry.live().not_now.take();
        assert!(paused.is_some());
    }
    async fn view(&self) -> SigninView {
        self.signins.get(&self.me, &self.id).await.unwrap()
    }
    async fn start(&self) -> Result<SigninView> {
        self.signins
            .start(&self.me, &self.id, StartSignin::default())
            .await
    }
    async fn until(&self, state: SigninState) -> SigninView {
        for _ in 0..400 {
            let v = self.view().await;
            if v.state == state && (v.page_id.is_none() || state.as_stored().is_none()) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never {state:?}: {:?}", self.view().await);
    }
    fn typed(&self) -> Vec<Input> {
        self.host.acts.lock().unwrap().clone()
    }
    async fn cookies(&self) -> Result<Option<SigninCookies>> {
        let url = Url::parse("https://jenkins.example.com/api/json").unwrap();
        self.signins
            .cookies(SigninConsumer::Jenkins, "j", &url)
            .await
    }
    async fn renew(&self, refused: &SigninCookies) -> Result<SigninCookies> {
        let url = Url::parse(APP).unwrap();
        self.signins
            .renew(SigninConsumer::Jenkins, "j", &url, refused.generation)
            .await
    }
}

#[tokio::test]
async fn signs_in_and_gives_the_pass_to_its_own_connection_only() {
    let r = room(vec![whole_sign_in()]).await;
    assert_eq!(r.cookies().await.unwrap_err().code(), "signed_out");
    r.start().await.unwrap();
    let v = r.until(SigninState::SignedIn).await;
    assert_eq!(v.used_by[0].name, "CI");
    assert_eq!(
        r.typed(),
        [
            Input::Press(Press::Provider),
            Input::Username,
            Input::Password(PASSWORD.into()),
            Input::Press(Press::StaySignedIn),
        ]
    );
    let c = r.cookies().await.unwrap().unwrap();
    assert_eq!(c.header(), "CF_Authorization=pass-1");
    // Another connection has no sign-in; another host gets no cookie.
    let other = r
        .signins
        .cookies(SigninConsumer::Argocd, "j", &Url::parse(APP).unwrap())
        .await;
    assert!(other.unwrap().is_none());
    let elsewhere = Url::parse("https://evil.example/").unwrap();
    let refused = r
        .signins
        .cookies(SigninConsumer::Jenkins, "j", &elsewhere)
        .await;
    assert!(matches!(refused, Err(Error::Invalid(_))));
}

#[tokio::test]
async fn neither_the_password_nor_a_cookie_leaves_the_service() {
    let r = room(vec![whole_sign_in()]).await;
    r.start().await.unwrap();
    let v = r.until(SigninState::SignedIn).await;
    let mut said = serde_json::to_string(&v).unwrap();
    said += &format!("{:?}", r.host.notices.lock().unwrap());
    said += &r.host.audits.lock().unwrap().join("\n");
    assert!(
        !said.contains(PASSWORD) && !said.contains("pass-1"),
        "{said}"
    );
    // Nor does the database hold them.
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT hosts_json || url || name FROM signins
         UNION ALL SELECT secret_ref FROM signin_password_marks",
    )
    .fetch_all(&r.host.pool)
    .await
    .unwrap();
    let rows = format!("{rows:?}");
    assert!(!rows.contains("pass-1") && !rows.contains(PASSWORD));
}

#[tokio::test]
async fn a_refused_password_is_not_typed_again_until_it_changes() {
    let refused = Facts {
        error: Some(PageError::Refused),
        ..page(IDP, Kind::Password)
    };
    let r = room(vec![
        vec![page(IDP, Kind::Password), refused.clone()],
        vec![page(IDP, Kind::Password), refused],
    ])
    .await;
    r.start().await.unwrap();
    let v = r.until(SigninState::Failed).await;
    assert_eq!(v.reason, Some(Reason::WrongPassword));
    assert_eq!(r.typed().len(), 1);
    // Pressing the button again would be the second attempt of a lockout.
    assert!(matches!(r.start().await, Err(Error::Conflict(_))));
    assert_eq!(r.typed().len(), 1);
    // Only the person's explicit word sends it once more.
    let again = StartSignin {
        retry_refused_password: true,
    };
    r.signins.start(&r.me, &r.id, again).await.unwrap();
    r.until(SigninState::Failed).await;
    assert_eq!(r.typed().len(), 2);
}

#[tokio::test]
async fn the_number_to_match_is_shown_and_notified_and_never_answered() {
    let number = Facts {
        number: Some("47".into()),
        ..page(IDP, Kind::Push)
    };
    let r = room(vec![vec![number]]).await;
    r.start().await.unwrap();
    let v = r.until(SigninState::Waiting2fa).await;
    let two = v.two_factor.unwrap();
    assert_eq!(
        (two.kind, two.number.as_deref()),
        (TwoFactorKind::Number, Some("47"))
    );
    assert!(v.page_id.is_some());
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(r.typed().is_empty());
    let notices = r.host.notices.lock().unwrap().clone();
    assert_eq!(
        notices.len(),
        1,
        "one notice, not one per look: {notices:?}"
    );
    assert!(notices[0].title.contains("47"));
    assert!(notices[0].body.contains(IDP), "who asks: {notices:?}");
    assert_eq!(v.at_host.as_deref(), Some(IDP));
    // A code cannot be sent to a page that did not ask for one.
    let code = r.signins.code(&r.me, &r.id, "123456".into()).await;
    assert!(matches!(code, Err(Error::Conflict(_))));
    r.signins.cancel(&r.me, &r.id).await.unwrap();
    assert_eq!(r.view().await.state, SigninState::SignedOut);
}

#[tokio::test]
async fn a_code_the_person_typed_is_relayed_once() {
    let r = room(vec![vec![
        page(IDP, Kind::Code),
        page("jenkins.example.com", Kind::App),
    ]])
    .await;
    r.start().await.unwrap();
    r.until(SigninState::Waiting2fa).await;
    let bad = r.signins.code(&r.me, &r.id, "<script>".into()).await;
    assert!(matches!(bad, Err(Error::Invalid(_))));
    r.signins
        .code(&r.me, &r.id, "123 456".into())
        .await
        .unwrap();
    r.until(SigninState::SignedIn).await;
    assert_eq!(r.typed(), [Input::Code("123456".into())]);
}

#[tokio::test]
async fn ten_refusals_renew_once_and_silently() {
    let r = room(vec![
        whole_sign_in(),
        vec![
            page("example.cloudflareaccess.com", Kind::Provider),
            page("jenkins.example.com", Kind::App),
        ],
    ])
    .await;
    r.start().await.unwrap();
    r.until(SigninState::SignedIn).await;
    let typed = r.typed().len();
    let old = r.cookies().await.unwrap().unwrap();
    let all = futures_join(&r, &old).await;
    for c in all {
        assert_eq!(c.unwrap().header(), "CF_Authorization=pass-2");
    }
    // One more page, opened with the renewal rules; one button, no typing.
    assert_eq!(*r.host.opened.lock().unwrap(), [false, true]);
    assert_eq!(r.typed()[typed..], [Input::Press(Press::Provider)]);
    // A fresh pass that is refused too: no loop, the person is told.
    let new = r.cookies().await.unwrap().unwrap();
    assert_eq!(r.renew(&new).await.unwrap_err().code(), "signed_out");
    assert_eq!(r.host.opened.lock().unwrap().len(), 2);
    assert_eq!(r.view().await.state, SigninState::SignedOut);
}

async fn futures_join(r: &Room, old: &SigninCookies) -> Vec<Result<SigninCookies>> {
    let mut tasks = Vec::new();
    for _ in 0..10 {
        let (signins, generation) = (r.signins.clone(), old.generation);
        tasks.push(tokio::spawn(async move {
            let url = Url::parse(APP).unwrap();
            signins
                .renew(SigninConsumer::Jenkins, "j", &url, generation)
                .await
        }));
    }
    let mut out = Vec::new();
    for t in tasks {
        out.push(t.await.unwrap());
    }
    out
}

#[tokio::test]
async fn a_renewal_that_would_prompt_stops_and_says_so_once() {
    let r = room(vec![whole_sign_in(), vec![page(IDP, Kind::Password)]]).await;
    r.start().await.unwrap();
    r.until(SigninState::SignedIn).await;
    let typed = r.typed().len();
    let old = r.cookies().await.unwrap().unwrap();
    for _ in 0..3 {
        assert_eq!(r.renew(&old).await.unwrap_err().code(), "signed_out");
    }
    assert_eq!(r.typed().len(), typed, "a renewal typed something");
    assert_eq!(r.host.opened.lock().unwrap().len(), 2);
    let v = r.view().await;
    assert_eq!(
        (v.state, v.reason),
        (SigninState::SignedOut, Some(Reason::RenewalNeedsYou))
    );
    assert_eq!(r.host.notices.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn no_network_is_not_signed_out() {
    let r = room(vec![whole_sign_in(), vec![page(IDP, Kind::Loading)]]).await;
    r.start().await.unwrap();
    r.until(SigninState::SignedIn).await;
    let old = r.cookies().await.unwrap().unwrap();
    r.host.unreachable.store(true, Ordering::SeqCst);
    assert_eq!(r.renew(&old).await.unwrap_err().code(), "upstream");
    assert_eq!(r.view().await.state, SigninState::SignedIn);
    assert!(r.host.notices.lock().unwrap().is_empty());
}

#[tokio::test]
async fn signing_out_forgets_the_cookies_here() {
    let r = room(vec![whole_sign_in()]).await;
    r.start().await.unwrap();
    r.until(SigninState::SignedIn).await;
    let key = Jar::key(&r.id);
    assert!(r.host.secrets.get(&key).unwrap().is_some());
    r.signins.sign_out(&r.me, &r.id).await.unwrap();
    assert!(r.host.secrets.get(&key).unwrap().is_none());
    assert_eq!(r.view().await.reason, Some(Reason::SignedOutByYou));
    assert_eq!(r.cookies().await.unwrap_err().code(), "signed_out");
}

#[tokio::test]
async fn a_sign_in_belongs_to_one_person() {
    let r = room(vec![]).await;
    let other: Id = "someone".into();
    assert!(r.signins.list(&other).await.unwrap().is_empty());
    let start = r.signins.start(&other, &r.id, StartSignin::default()).await;
    assert!(matches!(start, Err(Error::NotFound(_))));
    // A workspace role taken away stops the use of its credential.
    r.host.allowed.store(false, Ordering::SeqCst);
    assert!(matches!(r.start().await, Err(Error::Invalid(_))));
    assert!(r.host.opened.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_sign_in_is_not_lent_to_another_address() {
    let r = room(vec![]).await;
    let binding = Binding {
        kind: SigninConsumer::Argocd,
        consumer_id: "a".into(),
        signin_id: r.id.clone(),
        options: BindingOptions::default(),
    };
    for url in ["https://argocd.example.com", "http://jenkins.example.com"] {
        let refused = r.signins.bind(&r.me, binding.clone(), Some(url)).await;
        assert!(matches!(refused, Err(Error::Invalid(_))), "{url}");
    }
}

#[test]
fn only_exact_hosts_are_accepted() {
    let ok = clean_hosts(&[" Login.MicrosoftOnline.com ".into(), IDP.into()]).unwrap();
    assert_eq!(ok, [IDP]);
    for bad in [
        "*.microsoftonline.com",
        "https://login.microsoftonline.com",
        "login.microsoftonline.com:8443",
        "login.microsoftonline.com/x",
        "user@login.microsoftonline.com",
        "localhost",
        "10.0.0.1",
        "login.microsoftonline.com.",
        "example.cloudflareaccess.com",
        "",
    ] {
        assert!(clean_hosts(&[bad.into()]).is_err(), "{bad}");
    }
    assert!(clean_hosts(&[]).is_err());
    for bad in [
        "http://a.example.com",
        "https://1.2.3.4",
        "https://u:p@a.example.com",
        "x",
    ] {
        assert!(clean_url(bad).is_err(), "{bad}");
    }
}

/// The owner's session serves a shared connection only while the owner may use
/// its credential.
#[tokio::test]
async fn a_right_taken_away_ends_the_session_for_everyone() {
    for renewing in [false, true] {
        let r = room(vec![whole_sign_in()]).await;
        r.start().await.unwrap();
        r.until(SigninState::SignedIn).await;
        let old = r.cookies().await.unwrap().unwrap();
        r.host.allowed.store(false, Ordering::SeqCst);
        let refused = match renewing {
            true => r.renew(&old).await.map(Some),
            false => r.cookies().await,
        };
        assert_eq!(refused.unwrap_err().code(), "signed_out");
        assert_eq!(r.host.opened.lock().unwrap().len(), 1, "no renewal");
        let v = r.view().await;
        assert_eq!(
            (v.state, v.reason),
            (SigninState::SignedOut, Some(Reason::CredentialMissing))
        );
        let stored = r.host.secrets.get(&Jar::key(&r.id)).unwrap();
        assert!(stored.is_none(), "the cookies are gone too");
    }
    // So does a credential that was deleted.
    let r = room(vec![whole_sign_in()]).await;
    r.start().await.unwrap();
    r.until(SigninState::SignedIn).await;
    sqlx::query("DELETE FROM browser_credentials")
        .execute(&r.host.pool)
        .await
        .unwrap();
    assert_eq!(r.cookies().await.unwrap_err().code(), "signed_out");
}

/// Both have one tab id: the renewal ends first, and says nothing.
#[tokio::test]
async fn signing_in_ends_a_renewal_that_is_under_way() {
    let r = room(vec![
        whole_sign_in(),
        vec![page(IDP, Kind::Loading)],
        whole_sign_in(),
    ])
    .await;
    r.start().await.unwrap();
    r.until(SigninState::SignedIn).await;
    let old = r.cookies().await.unwrap().unwrap();
    let signins = r.signins.clone();
    let renewal = tokio::spawn(async move {
        let url = Url::parse(APP).unwrap();
        signins
            .renew(SigninConsumer::Jenkins, "j", &url, old.generation)
            .await
    });
    while !r.view().await.renewing || r.host.open_now.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    r.start().await.unwrap();
    let v = r.view().await;
    assert!(!v.renewing);
    assert!(r.host.open_now.load(Ordering::SeqCst) <= 1);
    assert_eq!(renewal.await.unwrap().unwrap_err().code(), "signed_out");
    r.until(SigninState::SignedIn).await;
    assert_eq!(*r.host.opened.lock().unwrap(), [false, true, false]);
    assert_eq!(
        r.cookies().await.unwrap().unwrap().header(),
        "CF_Authorization=pass-3"
    );
    let notices = r.host.notices.lock().unwrap().clone();
    assert!(notices.is_empty(), "{notices:?}");
}

/// Another sign-in with the credential of the room's.
async fn second(r: &Room) -> Id {
    let made = r
        .signins
        .create(
            &r.me,
            CreateSignin {
                name: "Argo CD".into(),
                url: "https://argocd.example.com/".into(),
                credential_id: "c".into(),
                hosts: vec![IDP.into()],
                provider: None,
            },
        )
        .await;
    made.unwrap().id
}

#[tokio::test]
async fn one_account_is_tried_once_whatever_the_sign_in() {
    let refused = Facts {
        error: Some(PageError::Refused),
        ..page(IDP, Kind::Password)
    };
    let r = room(vec![vec![page(IDP, Kind::Password), refused]]).await;
    let other = second(&r).await;
    let start = |id: Id| {
        let (signins, me) = (r.signins.clone(), r.me.clone());
        async move { signins.start(&me, &id, StartSignin::default()).await }
    };
    r.host.slow_start.store(50, Ordering::SeqCst);
    r.start().await.unwrap();
    // Side by side: the second waits for its turn.
    let busy = start(other.clone()).await.unwrap_err();
    assert!(matches!(&busy, Error::Conflict(m) if m.contains("“Jenkins” is signing in")));
    r.until(SigninState::Failed).await;
    // After it: the same password, refused a moment ago.
    let marked = start(other.clone()).await.unwrap_err();
    assert!(matches!(&marked, Error::Conflict(m) if m == PASSWORD_MARKED));
    assert_eq!(r.typed().len(), 1);
    let v = r.signins.get(&r.me, &other).await.unwrap();
    assert_eq!((v.state, v.page_id), (SigninState::SignedOut, None));
}

#[tokio::test]
async fn a_password_nobody_answered_is_not_typed_again_by_itself() {
    // Cancelled while the provider still thinks about it.
    let r = room(vec![
        vec![page(IDP, Kind::Password), page(IDP, Kind::Loading)],
        whole_sign_in(),
    ])
    .await;
    r.start().await.unwrap();
    while r.typed().is_empty() {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    r.signins.cancel(&r.me, &r.id).await.unwrap();
    let marked = r.start().await.unwrap_err();
    assert!(matches!(&marked, Error::Conflict(m) if m == PASSWORD_MARKED));
    // A new password is another one.
    let repo = BrowserCredentialsRepo::new(r.host.pool.clone());
    let c = repo.get(&"c".to_string()).await.unwrap().unwrap();
    let new = Some("a new one".to_string());
    repo.update_with_password(c, Default::default(), new, r.host.secrets.clone())
        .await
        .unwrap();
    r.start().await.unwrap();
    r.until(SigninState::SignedIn).await;
}

#[tokio::test]
async fn a_password_the_page_took_leaves_no_mark() {
    // The second factor came: the password was right. Cancelled there.
    let r = room(vec![
        vec![page(IDP, Kind::Password), page(IDP, Kind::Push)],
        whole_sign_in(),
    ])
    .await;
    r.start().await.unwrap();
    r.until(SigninState::Waiting2fa).await;
    r.signins.cancel(&r.me, &r.id).await.unwrap();
    r.start().await.unwrap();
    r.until(SigninState::SignedIn).await;
}

/// The Keychain write of a finished sign-in and the sign-out meet: whoever is
/// first, nothing stays behind.
#[tokio::test]
async fn signing_out_while_a_session_is_kept_leaves_nothing() {
    for wait in [0, 5, 20, 40] {
        let r = room(vec![
            whole_sign_in(),
            vec![page("jenkins.example.com", Kind::App)],
        ])
        .await;
        r.start().await.unwrap();
        r.until(SigninState::SignedIn).await;
        let old = r.cookies().await.unwrap().unwrap();
        r.host.keychain.slow_put.store(30, Ordering::SeqCst);
        let signins = r.signins.clone();
        let renewal = tokio::spawn(async move {
            let url = Url::parse(APP).unwrap();
            let _ = signins
                .renew(SigninConsumer::Jenkins, "j", &url, old.generation)
                .await;
        });
        tokio::time::sleep(Duration::from_millis(wait)).await;
        r.signins.sign_out(&r.me, &r.id).await.unwrap();
        renewal.await.unwrap();
        let stored = r.host.secrets.get(&Jar::key(&r.id)).unwrap();
        assert!(stored.is_none(), "after {wait} ms");
        let v = r.view().await;
        assert_eq!(
            (v.state, v.reason),
            (SigninState::SignedOut, Some(Reason::SignedOutByYou)),
            "after {wait} ms"
        );
        assert_eq!(r.cookies().await.unwrap_err().code(), "signed_out");
    }
}

/// A run that brings its cookies after the sign-out is too late, whatever kept
/// it from ending in time.
#[tokio::test]
async fn cookies_that_come_after_the_sign_out_belong_to_nobody() {
    let r = room(vec![]).await;
    let row = r.signins.own(&r.me, &r.id).await.unwrap();
    let entry = r.signins.entry(&r.id);
    let before = entry.live().generation;
    r.signins.sign_out(&r.me, &r.id).await.unwrap();
    let jar = Jar {
        cookies: vec![access_cookie("late")],
    };
    let kept = r.signins.succeed(&row, &entry, before, jar).await.unwrap();
    assert!(!kept);
    let failed = Shown::stopped(SigninState::Failed, Reason::PageClosed);
    r.signins
        .stopped(&row, &entry, before, failed)
        .await
        .unwrap();
    assert!(r.host.secrets.get(&Jar::key(&r.id)).unwrap().is_none());
    assert_eq!(r.view().await.reason, Some(Reason::SignedOutByYou));
}

/// The same with the write under way: the sign-out waits for it, then deletes.
#[tokio::test]
async fn a_sign_out_during_the_keychain_write_deletes_what_it_wrote() {
    let r = room(vec![]).await;
    let row = r.signins.own(&r.me, &r.id).await.unwrap();
    let entry = r.signins.entry(&r.id);
    let before = entry.live().generation;
    r.host.keychain.slow_put.store(150, Ordering::SeqCst);
    let signins = r.signins.clone();
    let keeping = tokio::spawn(async move {
        let jar = Jar {
            cookies: vec![access_cookie("late")],
        };
        signins.succeed(&row, &entry, before, jar).await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    r.signins.sign_out(&r.me, &r.id).await.unwrap();
    keeping.await.unwrap().unwrap();
    assert!(r.host.secrets.get(&Jar::key(&r.id)).unwrap().is_none());
    assert_eq!(r.view().await.reason, Some(Reason::SignedOutByYou));
    assert_eq!(r.cookies().await.unwrap_err().code(), "signed_out");
}

#[tokio::test]
async fn a_locked_keychain_does_not_sign_out() {
    let r = room(vec![whole_sign_in()]).await;
    r.start().await.unwrap();
    r.until(SigninState::SignedIn).await;
    // As after a restart: nothing in memory yet.
    let again = Signins::new(r.host.clone());
    let url = Url::parse(APP).unwrap();
    r.host.keychain.locked.store(true, Ordering::SeqCst);
    let e = again
        .cookies(SigninConsumer::Jenkins, "j", &url)
        .await
        .unwrap_err();
    assert_eq!(e.code(), "upstream", "{e}");
    let e = again
        .renew(SigninConsumer::Jenkins, "j", &url, 0)
        .await
        .unwrap_err();
    assert_eq!(e.code(), "upstream", "{e}");
    assert_eq!(r.host.opened.lock().unwrap().len(), 1, "no renewal");
    assert_eq!(r.view().await.state, SigninState::SignedIn);
    r.host.keychain.locked.store(false, Ordering::SeqCst);
    let found = again.cookies(SigninConsumer::Jenkins, "j", &url).await;
    assert!(found.unwrap().is_some());
}

#[tokio::test]
async fn cancel_does_not_wait_for_the_browser() {
    let r = room(vec![vec![page(IDP, Kind::Loading)], whole_sign_in()]).await;
    r.host.slow_start.store(400, Ordering::SeqCst);
    r.start().await.unwrap();
    let started = Instant::now();
    let v = r.signins.cancel(&r.me, &r.id).await.unwrap();
    assert!(started.elapsed() < Duration::from_millis(300));
    assert_eq!((v.state, v.page_id), (SigninState::SignedOut, None));
    // The next one is a run of its own.
    r.host.slow_start.store(0, Ordering::SeqCst);
    r.start().await.unwrap();
    r.until(SigninState::SignedIn).await;
    // The browser came up after all: that page is closed too.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(r.host.open_now.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_notice_from_before_a_restart_is_cleared() {
    let r = room(vec![]).await;
    r.host.cleared.lock().unwrap().clear();
    let background = r.signins.spawn_renewals();
    for _ in 0..200 {
        if !r.host.cleared.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    background.abort();
    assert_eq!(*r.host.cleared.lock().unwrap(), std::slice::from_ref(&r.id));
}

/// Without Cloudflare the consumer learns that the pass is the service's own
/// session, and that it is a new one.
#[tokio::test]
async fn a_session_of_the_service_itself_is_handed_out_as_one() {
    let r = room(vec![vec![page("jenkins.example.com", Kind::App)]]).await;
    r.host.own_session.store(true, Ordering::SeqCst);
    r.start().await.unwrap();
    for _ in 0..400 {
        if r.view().await.state == SigninState::SignedIn {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let c = r.cookies().await.unwrap().unwrap();
    assert_eq!(c.header(), "JSESSIONID=pass-1");
    assert!(!c.passes_access() && c.fresh);
    assert_eq!(c.id, r.id);
    sqlx::query("UPDATE signins SET last_success_at = '2026-01-01T00:00:00+00:00'")
        .execute(&r.host.pool)
        .await
        .unwrap();
    assert!(!r.cookies().await.unwrap().unwrap().fresh);
}

/// The request goes away after a moment, as when the person closes the window.
async fn abandoned<T>(work: impl std::future::Future<Output = T>) {
    let gone = tokio::time::timeout(Duration::from_millis(60), work).await;
    assert!(gone.is_err(), "it was to be still under way");
}

async fn signed_in(scripts: Vec<Vec<Facts>>) -> Room {
    let r = room([vec![whole_sign_in()], scripts].concat()).await;
    r.start().await.unwrap();
    r.until(SigninState::SignedIn).await;
    r
}

/// Whoever asks next waits for the renewal that is under way, also when the one
/// who asked for it no longer does.
#[tokio::test]
async fn an_abandoned_request_leaves_its_renewal_to_the_next() {
    let r = signed_in(vec![vec![page("jenkins.example.com", Kind::App)]]).await;
    let old = r.cookies().await.unwrap().unwrap();
    r.host.slow_start.store(250, Ordering::SeqCst);
    abandoned(r.renew(&old)).await;
    assert!(r.view().await.renewing);
    let fresh = r.renew(&old).await.unwrap();
    assert_eq!(fresh.header(), "CF_Authorization=pass-2");
    assert_eq!(r.host.opened.lock().unwrap().len(), 2, "one renewal");
    assert_eq!(r.view().await.state, SigninState::SignedIn);
    assert!(r.host.notices.lock().unwrap().is_empty());
}

/// What a renewal found out is recorded without the request that asked.
#[tokio::test]
async fn an_abandoned_renewal_that_needs_the_person_says_so() {
    let r = signed_in(vec![vec![page(IDP, Kind::Password)]]).await;
    let old = r.cookies().await.unwrap().unwrap();
    r.host.slow_start.store(200, Ordering::SeqCst);
    abandoned(r.renew(&old)).await;
    let v = r.until(SigninState::SignedOut).await;
    assert_eq!(v.reason, Some(Reason::RenewalNeedsYou));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(r.host.notices.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_abandoned_start_blocks_nothing() {
    let r = room(vec![whole_sign_in()]).await;
    r.host.slow_audit.store(10_000, Ordering::SeqCst);
    abandoned(r.start()).await;
    let v = r.view().await;
    assert_eq!((v.state, v.page_id), (SigninState::SignedOut, None));
    r.host.slow_audit.store(0, Ordering::SeqCst);
    r.start().await.unwrap();
    r.until(SigninState::SignedIn).await;
}

/// A sign-out, a delete, an edit and a right that is gone: each has several
/// steps, and all of them happen.
#[tokio::test]
async fn an_abandoned_sign_out_is_finished() {
    for how in ["sign out", "delete", "edit", "access"] {
        let r = signed_in(vec![]).await;
        let entry = r.signins.entry(&r.id);
        // It has to wait in the middle.
        let busy = entry.commit.lock().await;
        let edited = UpdateSignin {
            url: Some("https://ci.example.com/".into()),
            ..UpdateSignin::default()
        };
        match how {
            "sign out" => abandoned(r.signins.sign_out(&r.me, &r.id)).await,
            "delete" => abandoned(r.signins.delete(&r.me, &r.id)).await,
            "edit" => abandoned(r.signins.update(&r.me, &r.id, edited)).await,
            _ => {
                r.host.allowed.store(false, Ordering::SeqCst);
                abandoned(r.cookies()).await;
            }
        }
        drop(busy);
        for _ in 0..200 {
            if r.host.secrets.get(&Jar::key(&r.id)).unwrap().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let stored = r.host.secrets.get(&Jar::key(&r.id)).unwrap();
        assert!(stored.is_none(), "{how}: the cookies are still there");
        tokio::time::sleep(Duration::from_millis(30)).await;
        let left = r.signins.get(&r.me, &r.id).await.map(|v| v.state).ok();
        let expected = (how != "delete").then_some(SigninState::SignedOut);
        assert_eq!(left, expected, "{how}");
    }
}

/// The provider renewed it; only this Mac could not keep it.
#[tokio::test]
async fn a_renewal_the_keychain_does_not_take_is_not_signed_out() {
    let app = || vec![page("jenkins.example.com", Kind::App)];
    let r = signed_in(vec![app(), app()]).await;
    let old = r.cookies().await.unwrap().unwrap();
    r.host.keychain.refuses.store(true, Ordering::SeqCst);
    let e = r.renew(&old).await.unwrap_err();
    assert_eq!(e.code(), "upstream", "{e}");
    assert!(e.to_string().contains("Unlock the Keychain"), "{e}");
    assert_eq!(r.view().await.state, SigninState::SignedIn);
    assert!(r.host.notices.lock().unwrap().is_empty());
    r.host.keychain.refuses.store(false, Ordering::SeqCst);
    r.after_the_pause();
    assert_eq!(
        r.renew(&old).await.unwrap().header(),
        "CF_Authorization=pass-3"
    );
}

/// The person did the work: they hear that it was lost.
#[tokio::test]
async fn a_sign_in_the_keychain_does_not_take_is_said() {
    let r = room(vec![whole_sign_in()]).await;
    r.host.keychain.refuses.store(true, Ordering::SeqCst);
    r.start().await.unwrap();
    r.until(SigninState::SignedOut).await;
    let notices = r.host.notices.lock().unwrap().clone();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].body.contains("Unlock the Keychain"));
}

/// A row that cannot be written changes nothing: neither is the old pass lost,
/// nor the new one kept.
#[tokio::test]
async fn a_renewal_the_database_does_not_take_keeps_the_old_pass() {
    let r = signed_in(vec![vec![page("jenkins.example.com", Kind::App)]]).await;
    let old = r.cookies().await.unwrap().unwrap();
    let stored = r.host.secrets.get(&Jar::key(&r.id)).unwrap();
    sqlx::query(
        "CREATE TRIGGER full BEFORE UPDATE OF last_success_at ON signins
         BEGIN SELECT RAISE(ABORT, 'disk full'); END",
    )
    .execute(&r.host.pool)
    .await
    .unwrap();
    assert_eq!(r.renew(&old).await.unwrap_err().code(), "upstream");
    assert_eq!(r.view().await.state, SigninState::SignedIn);
    assert_eq!(r.host.secrets.get(&Jar::key(&r.id)).unwrap(), stored);
    assert_eq!(r.cookies().await.unwrap().unwrap().header(), old.header());
}

/// The browser of a cancelled run comes up late: its page is closed before the
/// next run opens one under the same id.
#[tokio::test]
async fn a_late_page_and_the_next_one_do_not_meet() {
    let r = room(vec![vec![page(IDP, Kind::Loading)], whole_sign_in()]).await;
    r.host.slow_start.store(150, Ordering::SeqCst);
    r.start().await.unwrap();
    while r.host.starting.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    r.signins.cancel(&r.me, &r.id).await.unwrap();
    r.start().await.unwrap();
    r.until(SigninState::SignedIn).await;
    assert_eq!(r.host.most_starting.load(Ordering::SeqCst), 1);
    assert_eq!(r.host.open_now.load(Ordering::SeqCst), 0);
}

/// What the cookies opened (a tunnel) goes on over a renewal and ends with the
/// session, however it ends.
#[tokio::test]
async fn the_session_of_the_cookies_ends_with_the_sign_in() {
    for how in ["sign out", "delete", "edit", "access", "credential"] {
        let r = signed_in(vec![vec![page("jenkins.example.com", Kind::App)]]).await;
        let old = r.cookies().await.unwrap().unwrap();
        r.renew(&old).await.unwrap();
        let soon = Duration::from_millis(50);
        let over = tokio::time::timeout(soon, old.session.clone().over()).await;
        assert!(over.is_err(), "a renewal ends nothing");
        r.signins.renew_due().await;
        let over = tokio::time::timeout(soon, old.session.clone().over()).await;
        assert!(over.is_err(), "nor does the background pass");
        match how {
            "sign out" => drop(r.signins.sign_out(&r.me, &r.id).await.unwrap()),
            "delete" => r.signins.delete(&r.me, &r.id).await.unwrap(),
            "edit" => {
                let edited = UpdateSignin {
                    url: Some("https://ci.example.com/".into()),
                    ..UpdateSignin::default()
                };
                r.signins.update(&r.me, &r.id, edited).await.unwrap();
            }
            // Nobody asks for the cookies: the background pass finds it.
            "access" => {
                r.host.allowed.store(false, Ordering::SeqCst);
                r.signins.renew_due().await;
            }
            _ => {
                sqlx::query("DELETE FROM browser_credentials")
                    .execute(&r.host.pool)
                    .await
                    .unwrap();
                r.signins.renew_due().await;
            }
        }
        let over = tokio::time::timeout(soon, old.session.over()).await;
        assert!(over.is_ok(), "{how}");
    }
}

/// A tunnel outlives the pass that opened it. When the pass has run out, or a
/// later sign-in failed, the owner's right is still what it stands on.
#[tokio::test]
async fn a_right_taken_away_ends_what_an_old_pass_opened() {
    for (state, why, restarted) in [
        (SigninState::SignedOut, Reason::RenewalNeedsYou, false),
        (SigninState::Failed, Reason::TwofaDenied, false),
        (SigninState::SignedOut, Reason::RenewalNeedsYou, true),
    ] {
        let r = signed_in(vec![]).await;
        let old = r.cookies().await.unwrap().unwrap();
        r.signins.repo.rest(&r.id, state, Some(why)).await.unwrap();
        let signins = match restarted {
            true => Signins::new(r.host.clone()),
            false => r.signins.clone(),
        };
        let soon = Duration::from_millis(50);
        signins.renew_due().await;
        let over = tokio::time::timeout(soon, old.session.clone().over()).await;
        assert!(over.is_err(), "the owner may still use the account");
        r.host.allowed.store(false, Ordering::SeqCst);
        for _ in 0..2 {
            signins.renew_due().await;
        }
        if !restarted {
            let over = tokio::time::timeout(soon, old.session.over()).await;
            assert!(over.is_ok(), "{state:?}");
        }
        assert!(r.host.secrets.get(&Jar::key(&r.id)).unwrap().is_none());
        assert_eq!(r.view().await.reason, Some(Reason::CredentialMissing));
        let audits = r.host.audits.lock().unwrap().clone();
        let gone = audits.iter().filter(|a| a.contains("credential_gone"));
        assert_eq!(gone.count(), 1, "said once");
    }
}

/// The cookies go even when the row cannot be written.
#[tokio::test]
async fn a_sign_out_the_database_does_not_take_deletes_the_cookies() {
    let r = signed_in(vec![]).await;
    sqlx::query(
        "CREATE TRIGGER full BEFORE UPDATE OF state ON signins
         BEGIN SELECT RAISE(ABORT, 'disk full'); END",
    )
    .execute(&r.host.pool)
    .await
    .unwrap();
    assert!(r.signins.sign_out(&r.me, &r.id).await.is_err());
    assert!(r.host.secrets.get(&Jar::key(&r.id)).unwrap().is_none());
}

/// A page that polls does not start a browser each time.
#[tokio::test]
async fn a_renewal_that_did_not_work_now_is_not_repeated_at_once() {
    let app = || vec![page("jenkins.example.com", Kind::App)];
    let r = signed_in(vec![app(), app()]).await;
    let old = r.cookies().await.unwrap().unwrap();
    r.host.keychain.refuses.store(true, Ordering::SeqCst);
    let first = r.renew(&old).await.unwrap_err();
    let again = r.renew(&old).await.unwrap_err();
    assert_eq!(again.to_string(), first.to_string(), "the reason stays");
    assert_eq!(r.host.opened.lock().unwrap().len(), 2, "one renewal");
    assert_eq!(r.view().await.state, SigninState::SignedIn);
    assert!(r.host.notices.lock().unwrap().is_empty());
    r.host.keychain.refuses.store(false, Ordering::SeqCst);
    r.after_the_pause();
    r.renew(&old).await.unwrap();
}

#[tokio::test]
async fn an_edit_does_not_bring_a_deleted_sign_in_back() {
    let r = room(vec![]).await;
    let entry = r.signins.entry(&r.id);
    let busy = entry.commit.lock().await;
    let (signins, me, id) = (r.signins.clone(), r.me.clone(), r.id.clone());
    let editing = tokio::spawn(async move {
        let named = UpdateSignin {
            name: Some("Other".into()),
            ..UpdateSignin::default()
        };
        signins.update(&me, &id, named).await
    });
    // The edit has read the row and waits for its turn.
    tokio::time::sleep(Duration::from_millis(60)).await;
    r.signins.repo.delete(&r.id).await.unwrap();
    drop(busy);
    assert_eq!(editing.await.unwrap().unwrap_err().code(), "not_found");
    assert!(r.signins.list(&r.me).await.unwrap().is_empty());
}
