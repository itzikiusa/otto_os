//! Sign-ins as their consumers see them: a Jenkins or Argo CD connection, a
//! Kubernetes cluster or an API-client environment that sits behind an access
//! gate (Cloudflare Access) borrows the cookies of a sign-in the owner set up.
//!
//! The engine is `otto-signin`; this module holds only what a consumer needs, so
//! none of them depends on it:
//!
//! * [`SigninSource`]: hands out cookies for one exact https host, renews once.
//! * [`Gate`]: a consumer's own handle on that source.
//! * [`who_answered`]: whether an answer came from the gate, the service, or a
//!   service whose own session ended.
//!
//! Cookies are secrets. They go into a request header of the one host they were
//! asked for and nowhere else: never into a log, an API response or an agent.

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use url::Url;

use crate::auth::BoxFuture;
use crate::{Error, Id, Result};

/// How every "the gate wants you to sign in" message starts. [`Error::code`]
/// reads it, so the problem has its own code in every module's responses.
pub const SIGNED_OUT_PREFIX: &str = "Signed out of ";

/// What a consumer reports when its sign-in no longer passes the gate.
pub fn signed_out(name: &str, id: &str) -> Error {
    Error::Upstream(signed_out_message(name, id))
}

/// The end of the id tells two sign-ins of one name apart, a colleague's from
/// the reader's own: the text is all that survives kubectl's output. The UI
/// takes it out of what it shows (`signedOut`, ui/src/lib/signinModel.ts).
pub fn signed_out_message(name: &str, id: &str) -> String {
    let end = id.char_indices().rev().nth(5).map_or(0, |(at, _)| at);
    format!(
        "{SIGNED_OUT_PREFIX}“{name}” ({}). Sign in again to continue.",
        &id[end..]
    )
}

/// The [`signed_out_message`] inside a tool's output (kubectl wraps it).
pub fn signed_out_in(output: &str) -> Option<&str> {
    const END: &str = "Sign in again to continue.";
    let from = &output[output.find(SIGNED_OUT_PREFIX)?..];
    Some(&from[..from.find(END)? + END.len()])
}

/// What a consumer without a sign-in reports when a gate answers instead of
/// the service.
pub const GATE_WITHOUT_SIGNIN: &str =
    "This address is behind an access gate that asks for a sign-in. Choose a sign-in for this connection.";

/// Who may use a sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SigninConsumer {
    Jenkins,
    Argocd,
    K8s,
    ApiEnv,
}

impl SigninConsumer {
    pub const ALL: [Self; 4] = [Self::Jenkins, Self::Argocd, Self::K8s, Self::ApiEnv];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Jenkins => "jenkins",
            Self::Argocd => "argocd",
            Self::K8s => "k8s",
            Self::ApiEnv => "api_env",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// The `Cookie` header value for one host, and which sign-in it came from.
#[derive(Clone)]
pub struct SigninCookies {
    header: String,
    /// Grows with every successful sign-in or renewal: a consumer that was
    /// refused names the one it used, so ten parallel refusals renew once.
    pub generation: u64,
    /// The sign-in itself, for messages.
    pub id: Id,
    pub name: String,
    /// Where this sign-in's pages live: a redirect there is the gate's.
    pub identity_hosts: Arc<[String]>,
    /// The person signed in a moment ago: a 401 now is about something else.
    pub fresh: bool,
    /// For what outlives the request these cookies open (a tunnel, a stream).
    pub session: Session,
}

/// The session some cookies belong to. A renewal goes on with it; signing out,
/// deleting the sign-in and losing the right to use it end it.
#[derive(Clone, Default)]
pub struct Session(Option<watch::Receiver<()>>);

impl Session {
    /// It is over when `owner` is dropped.
    pub fn of(owner: &watch::Sender<()>) -> Self {
        Self(Some(owner.subscribe()))
    }

    /// Returns when the session is over, at once when it already is.
    pub async fn over(self) {
        match self.0 {
            Some(mut owner) => while owner.changed().await.is_ok() {},
            None => std::future::pending().await,
        }
    }
}

/// Cloudflare Access' own cookie.
const ACCESS_COOKIE: &str = "CF_Authorization";

impl SigninCookies {
    pub fn new(header: String, generation: u64, id: Id, name: String) -> Self {
        Self {
            header,
            generation,
            id,
            name,
            identity_hosts: [].into(),
            fresh: false,
            session: Session::default(),
        }
    }

    /// This pass is Cloudflare Access'. Without its cookie the pass is a session
    /// of the service itself, and only the service can say that it ended.
    pub fn passes_access(&self) -> bool {
        self.value(ACCESS_COOKIE).is_some()
    }

    pub fn signed_out_message(&self) -> String {
        signed_out_message(&self.name, &self.id)
    }

    /// The secret itself, for the request it was asked for.
    pub fn header(&self) -> &str {
        &self.header
    }

    /// The value of one cookie of the header (`cloudflared` takes the token bare).
    pub fn value(&self, name: &str) -> Option<&str> {
        self.header.split("; ").find_map(|pair| {
            let (n, v) = pair.split_once('=')?;
            (n == name).then_some(v)
        })
    }

    /// Every cookie value, for a caller that scrubs what it stores.
    pub fn values(&self) -> impl Iterator<Item = &str> {
        self.header
            .split("; ")
            .filter_map(|pair| pair.split_once('=').map(|(_, v)| v))
    }
}

impl fmt::Debug for SigninCookies {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SigninCookies")
            .field("name", &self.name)
            .field("generation", &self.generation)
            .field("header", &"<redacted>")
            .finish()
    }
}

/// Where consumers get cookies (`otto-signin`'s service).
pub trait SigninSource: Send + Sync {
    /// Cookies for `url`: `Ok(None)` when this consumer has no sign-in, a
    /// [`signed_out`] error when it has one that is not signed in. An address
    /// other than the sign-in's own https host is refused, never answered.
    fn cookies<'a>(
        &'a self,
        kind: SigninConsumer,
        id: &'a str,
        url: &'a Url,
    ) -> BoxFuture<'a, Result<Option<SigninCookies>>>;

    /// The gate refused the cookies of `refused`: renew once, silently (never a
    /// password, never a prompt on the person's phone), or say signed out.
    fn renew<'a>(
        &'a self,
        kind: SigninConsumer,
        id: &'a str,
        url: &'a Url,
        refused: u64,
    ) -> BoxFuture<'a, Result<SigninCookies>>;

    /// Which sign-in this consumer uses, for one that sets up its own way
    /// through the gate (a Kubernetes cluster). `None`: it uses none.
    fn used<'a>(
        &'a self,
        kind: SigninConsumer,
        id: &'a str,
    ) -> BoxFuture<'a, Result<Option<SigninUsed>>>;
}

/// The sign-in a consumer uses. Nothing secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigninUsed {
    /// The https page the sign-in is for.
    pub url: String,
    /// Whose sign-in it is.
    pub owner_id: Id,
    /// The service is published as TCP: its bytes travel in a WebSocket.
    pub tcp: bool,
}

/// One consumer's handle on the source.
#[derive(Clone)]
pub struct Gate {
    source: Arc<dyn SigninSource>,
    kind: SigninConsumer,
    id: Arc<str>,
}

impl fmt::Debug for Gate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Gate({}, {})", self.kind.as_str(), self.id)
    }
}

impl Gate {
    pub fn new(source: Arc<dyn SigninSource>, kind: SigninConsumer, id: &str) -> Self {
        Self {
            source,
            kind,
            id: id.into(),
        }
    }

    pub async fn cookies(&self, url: &Url) -> Result<Option<SigninCookies>> {
        self.source.cookies(self.kind, &self.id, url).await
    }

    pub async fn renew(&self, url: &Url, refused: &SigninCookies) -> Result<SigninCookies> {
        self.source
            .renew(self.kind, &self.id, url, refused.generation)
            .await
    }

    pub async fn used(&self) -> Result<Option<SigninUsed>> {
        self.source.used(self.kind, &self.id).await
    }
}

/// Why [`through`] has no answer of the service.
#[derive(Debug)]
pub enum GateError<E> {
    /// The request itself failed.
    Send(E),
    /// The gate answered, and this consumer has no sign-in to pass it.
    NoSignin,
    /// Its sign-in is signed out, and a silent renewal did not help.
    SignedOut(String),
    /// Its sign-in cannot be used for this address.
    Refused(String),
}

impl<E> GateError<E> {
    pub fn of(e: Error) -> Self {
        if e.code() == "signed_out" {
            Self::SignedOut(e.public_message())
        } else {
            Self::Refused(e.public_message())
        }
    }
}

/// Who sent an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Service,
    /// The access gate: the request never reached the service.
    Gate,
    /// The service, which no longer knows the session of a sign-in that is not
    /// Cloudflare Access'. It may have seen the request.
    LoggedOut,
}

/// Send one request with the sign-in's `Cookie` header, and once more after one
/// silent renewal when the gate refused it. A request the gate refused never
/// reached the service, so the repeat is safe for a write too; after any other
/// answer nothing is repeated.
///
/// `who` is [`who_answered`] over the caller's own response type.
pub async fn through<R, E, F, Fut>(
    gate: Option<&Gate>,
    url: &Url,
    who: impl Fn(&R, Option<&SigninCookies>) -> Answer,
    mut send: F,
) -> std::result::Result<R, GateError<E>>
where
    F: FnMut(Option<String>) -> Fut,
    Fut: std::future::Future<Output = std::result::Result<R, E>>,
{
    let used = match gate {
        Some(g) => g.cookies(url).await.map_err(GateError::of)?,
        None => None,
    };
    let first = send(used.as_ref().map(|c| c.header().to_string()))
        .await
        .map_err(GateError::Send)?;
    match (who(&first, used.as_ref()), &used) {
        (Answer::Gate, _) => {}
        (Answer::LoggedOut, Some(used)) => {
            return Err(GateError::SignedOut(used.signed_out_message()))
        }
        _ => return Ok(first),
    }
    let (Some(g), Some(used)) = (gate, used) else {
        return Err(GateError::NoSignin);
    };
    let fresh = g.renew(url, &used).await.map_err(GateError::of)?;
    let again = send(Some(fresh.header().to_string()))
        .await
        .map_err(GateError::Send)?;
    match who(&again, Some(&fresh)) {
        Answer::Service => Ok(again),
        Answer::Gate | Answer::LoggedOut => Err(GateError::SignedOut(fresh.signed_out_message())),
    }
}

/// Who sent this answer. `asked`: the address of the request; `request`: the one
/// that answered, after any redirect that was followed. `header` looks a
/// response header up by its lower-case name.
///
/// A 401 or a redirect to a login page of the service itself means a lost
/// session only for a sign-in without Cloudflare's cookie, and not right after
/// the person signed in: then it is about the connection's own token.
pub fn who_answered(
    status: u16,
    asked: &Url,
    request: &Url,
    header: impl Fn(&str) -> Option<String>,
    used: Option<&SigninCookies>,
) -> Answer {
    let hosts = used.map_or(&[][..], |c| &c.identity_hosts[..]);
    if refused_by_gate(status, request, &header, hosts) {
        return Answer::Gate;
    }
    let own_session = used.is_some_and(|c| !c.passes_access() && !c.fresh);
    let to_login = match status {
        300..=399 => header("location").is_some_and(|l| {
            request
                .join(&l)
                .is_ok_and(|to| to.host_str() == request.host_str() && is_login(&to))
        }),
        _ => is_login(request),
    };
    if own_session && (status == 401 || to_login && !is_login(asked)) {
        Answer::LoggedOut
    } else {
        Answer::Service
    }
}

/// A service's own login page (`/login`, `/ci/login`, Jenkins' single sign-on).
fn is_login(url: &Url) -> bool {
    let last = url.path().trim_end_matches('/').rsplit('/').next();
    last.is_some_and(|s| {
        ["login", "commenceLogin"]
            .iter()
            .any(|l| s.eq_ignore_ascii_case(l))
    })
}

/// Whether the access gate answered instead of the service: a redirect to its
/// sign-in page, or a refusal that carries its headers. A plain 401/403 is the
/// service's own. So is a redirect to the service's own host, also when the
/// password may be typed there: a write that was done is often answered so.
fn refused_by_gate(
    status: u16,
    request: &Url,
    header: impl Fn(&str) -> Option<String>,
    identity_hosts: &[String],
) -> bool {
    match status {
        300..=399 => header("location")
            .and_then(|l| request.join(&l).ok())
            .is_some_and(|to| {
                let host = to.host_str().unwrap_or_default().to_ascii_lowercase();
                if to.host_str() == request.host_str() {
                    to.path().starts_with("/cdn-cgi/access/")
                } else {
                    is_access_host(&host) || identity_hosts.contains(&host)
                }
            }),
        401 | 403 => {
            header("www-authenticate")
                .is_some_and(|v| v.to_ascii_lowercase().contains("cloudflare-access"))
                || header("cf-access-domain").is_some()
                || header("cf-access-aud").is_some()
        }
        _ => false,
    }
}

/// A Cloudflare Access team's own host.
pub fn is_access_host(host: &str) -> bool {
    host.strip_suffix(".cloudflareaccess.com")
        .is_some_and(|team| !team.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate(status: u16, headers: &[(&str, &str)]) -> bool {
        let headers: Vec<(String, String)> = headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        refused_by_gate(
            status,
            &Url::parse("https://jenkins.example.com/api/json").unwrap(),
            |name| {
                headers
                    .iter()
                    .find(|(k, _)| k == name)
                    .map(|(_, v)| v.clone())
            },
            &["login.example.net".to_string()],
        )
    }

    #[test]
    fn only_the_gates_own_answers_count() {
        for to in [
            "https://team.cloudflareaccess.com/cdn-cgi/access/login/jenkins.example.com",
            "/cdn-cgi/access/login",
            "https://login.example.net/oauth2/authorize",
        ] {
            assert!(gate(302, &[("location", to)]), "{to}");
        }
        for to in [
            "/login?from=%2F",
            "https://cloudflareaccess.com.evil.example/",
            "https://evil-cloudflareaccess.com/",
        ] {
            assert!(!gate(302, &[("location", to)]), "{to}");
        }
        assert!(gate(403, &[("cf-access-domain", "jenkins.example.com")]));
        assert!(gate(401, &[("www-authenticate", "Cloudflare-Access")]));
        // The service's own refusal: its token is wrong, not the sign-in.
        assert!(!gate(
            401,
            &[("www-authenticate", "Basic realm=\"Jenkins\"")]
        ));
        assert!(!gate(403, &[]));
        assert!(!gate(200, &[("cf-access-domain", "x")]));
    }

    #[test]
    fn a_redirect_to_the_services_own_host_is_not_the_gate() {
        // The service's own host may get the password (its own login form), so
        // it is among the hosts. A write it did is often answered with a
        // redirect: that must not send the write again.
        let own = &["jenkins.example.com".to_string()];
        let asked = Url::parse("https://jenkins.example.com/job/a/build").unwrap();
        for (to, gates) in [
            ("/queue/item/7/", false),
            ("https://jenkins.example.com/job/a/", false),
            ("http://jenkins.example.com:8080/job/a/", false),
            ("https://other.example.com/cdn-cgi/access/x", false),
            ("/cdn-cgi/access/login/jenkins.example.com", true),
        ] {
            let header = |n: &str| (n == "location").then(|| to.to_string());
            assert_eq!(refused_by_gate(302, &asked, header, own), gates, "{to}");
        }
    }

    #[test]
    fn a_lost_session_of_the_service_itself_is_seen() {
        let url = |p: &str| Url::parse(&format!("https://ci.example.com{p}")).unwrap();
        let pass = |header: &str| SigninCookies::new(header.into(), 1, "s1".into(), "CI".into());
        let own = pass("JSESSIONID=abc");
        let behind_access = pass("CF_Authorization=t");
        let mut fresh = own.clone();
        fresh.fresh = true;
        let who = |status, at: &str, to: Option<&str>, used: Option<&SigninCookies>| {
            let header = |n: &str| to.filter(|_| n == "location").map(str::to_string);
            who_answered(status, &url("/api/json"), &url(at), header, used)
        };
        for (status, at, to) in [
            (401, "/api/json", None),
            (302, "/api/json", Some("/login?from=%2Fapi%2Fjson")),
            (
                302,
                "/api/json",
                Some("/securityRealm/commenceLogin?from=x"),
            ),
            // The redirect was followed.
            (200, "/ci/login", None),
        ] {
            assert_eq!(who(status, at, to, Some(&own)), Answer::LoggedOut, "{at}");
            // Behind Access the gate speaks for itself; right after signing in,
            // and without a sign-in, it is the connection's own token.
            for other in [Some(&behind_access), Some(&fresh), None] {
                assert_eq!(who(status, at, to, other), Answer::Service, "{at}");
            }
        }
        for (status, to) in [
            (200, None),
            (403, None),
            (302, Some("/job/a/")),
            (302, Some("https://elsewhere.example/login")),
        ] {
            assert_eq!(who(status, "/api/json", to, Some(&own)), Answer::Service);
        }
        // The person asked for the login page itself.
        let login = who_answered(200, &url("/login"), &url("/login"), |_| None, Some(&own));
        assert_eq!(login, Answer::Service);
    }

    #[test]
    fn cookies_never_reach_debug_output() {
        let c = SigninCookies::new(
            "CF_Authorization=s3cret".into(),
            1,
            "s1".into(),
            "CI".into(),
        );
        assert!(!format!("{c:?}").contains("s3cret"));
        assert_eq!(c.value("CF_Authorization"), Some("s3cret"));
        assert_eq!(c.value("CF_Binding"), None);
    }

    /// Generation 1 is refused; a renewal hands out generation 2, or none.
    struct Source {
        renewals: std::sync::atomic::AtomicUsize,
        renews: bool,
    }

    fn pass(generation: u64) -> SigninCookies {
        SigninCookies::new(
            format!("CF_Authorization=pass{generation}"),
            generation,
            "01ABCDEFGH".into(),
            "CI".into(),
        )
    }

    impl SigninSource for Source {
        fn cookies<'a>(
            &'a self,
            _: SigninConsumer,
            id: &'a str,
            _: &'a Url,
        ) -> BoxFuture<'a, Result<Option<SigninCookies>>> {
            Box::pin(async move { Ok((id == "bound").then(|| pass(1))) })
        }
        fn renew<'a>(
            &'a self,
            _: SigninConsumer,
            _: &'a str,
            _: &'a Url,
            refused: u64,
        ) -> BoxFuture<'a, Result<SigninCookies>> {
            Box::pin(async move {
                assert_eq!(refused, 1);
                self.renewals
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if self.renews {
                    Ok(pass(2))
                } else {
                    Err(signed_out("CI", "01ABCDEFGH"))
                }
            })
        }
        fn used<'a>(
            &'a self,
            _: SigninConsumer,
            _: &'a str,
        ) -> BoxFuture<'a, Result<Option<SigninUsed>>> {
            Box::pin(async { Ok(None) })
        }
    }

    /// Requests sent (the cookie of each), and what came of it. The service
    /// lets `accepts` in; the gate answers the rest.
    async fn run(
        id: &str,
        renews: bool,
        accepts: &str,
    ) -> (
        Vec<Option<String>>,
        std::result::Result<bool, GateError<()>>,
        usize,
    ) {
        let source = Arc::new(Source {
            renewals: Default::default(),
            renews,
        });
        let gate = Gate::new(source.clone(), SigninConsumer::Jenkins, id);
        let sent = std::sync::Mutex::new(Vec::new());
        let out = through(
            Some(&gate),
            &Url::parse("https://ci.example.com/").unwrap(),
            |ok: &bool, _| if *ok { Answer::Service } else { Answer::Gate },
            |cookie| {
                let ok = cookie.as_deref() == Some(accepts);
                sent.lock().unwrap().push(cookie);
                async move { Ok::<_, ()>(ok) }
            },
        )
        .await;
        let renewals = source.renewals.load(std::sync::atomic::Ordering::SeqCst);
        (sent.into_inner().unwrap(), out, renewals)
    }

    #[tokio::test]
    async fn a_refused_pass_is_renewed_once_and_the_request_repeated_once() {
        let (sent, out, renewals) = run("bound", true, "CF_Authorization=pass1").await;
        assert!(matches!(out, Ok(true)));
        assert_eq!((sent.len(), renewals), (1, 0), "a good pass is just used");

        let (sent, out, renewals) = run("bound", true, "CF_Authorization=pass2").await;
        assert!(matches!(out, Ok(true)));
        assert_eq!(
            sent,
            [
                Some("CF_Authorization=pass1".to_string()),
                Some("CF_Authorization=pass2".to_string())
            ]
        );
        assert_eq!(renewals, 1);

        // Refused again: signed out, and no third request.
        let (sent, out, renewals) = run("bound", true, "nothing").await;
        assert!(matches!(out, Err(GateError::SignedOut(m)) if m.starts_with(SIGNED_OUT_PREFIX)));
        assert_eq!((sent.len(), renewals), (2, 1));
    }

    #[tokio::test]
    async fn without_a_pass_nothing_is_repeated() {
        let (sent, out, renewals) = run("bound", false, "CF_Authorization=pass2").await;
        assert!(matches!(out, Err(GateError::SignedOut(_))));
        assert_eq!((sent.len(), renewals), (1, 1));

        let (sent, out, renewals) = run("unbound", true, "CF_Authorization=pass1").await;
        assert!(matches!(out, Err(GateError::NoSignin)));
        assert_eq!((sent, renewals), (vec![None], 0));
    }

    #[tokio::test]
    async fn a_request_the_service_may_have_seen_is_not_repeated() {
        let source = Arc::new(Source {
            renewals: Default::default(),
            renews: true,
        });
        let gate = Gate::new(source.clone(), SigninConsumer::Jenkins, "bound");
        let mut sent = 0;
        let out = through(
            Some(&gate),
            &Url::parse("https://ci.example.com/").unwrap(),
            |(): &(), _| Answer::LoggedOut,
            |_| {
                sent += 1;
                async { Ok::<_, ()>(()) }
            },
        )
        .await;
        assert!(matches!(out, Err(GateError::SignedOut(m)) if m.contains("“CI” (CDEFGH)")));
        assert_eq!(sent, 1);
        let renewals = source.renewals.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(renewals, 0);
    }

    #[test]
    fn signed_out_has_its_own_code_and_no_technical_prefix() {
        let e = signed_out("Jenkins", "01KDABCDEF123456");
        assert_eq!(e.code(), "signed_out");
        assert_eq!(
            e.public_message(),
            "Signed out of “Jenkins” (123456). Sign in again to continue."
        );
        assert_eq!(Error::Upstream("boom".into()).code(), "upstream");
        let wrapped = format!(
            "Error from server: {}\nmore",
            signed_out_message("K8s", "s1")
        );
        assert_eq!(
            signed_out_in(&wrapped),
            Some("Signed out of “K8s” (s1). Sign in again to continue.")
        );
        assert_eq!(signed_out_in("Signed out of nothing"), None);
    }
}
