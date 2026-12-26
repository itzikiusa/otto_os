//! One sign-in page: what is on it and the few things Otto may do there.
//!
//! `page/page.js` runs in an isolated world of the top document and
//! `page/rules.json` says how each page is recognised; both are tested against
//! local fixtures in a real Chromium (`ui/e2e/desktop-signin-pages.spec.ts`). The
//! engine sees only [`Facts`], never page text.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use otto_browser::live::{BrowserCookie, LiveRuntime, LiveSession};
use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const SCRIPT: &str = include_str!("page/page.js");
const RULES: &str = include_str!("page/rules.json");

fn rules() -> &'static Value {
    static R: OnceLock<Value> = OnceLock::new();
    R.get_or_init(|| serde_json::from_str(RULES).expect("page/rules.json is valid"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Loading,
    BotCheck,
    Push,
    TwofaDenied,
    TwofaExpired,
    Code,
    ChooseMethod,
    Passkey,
    MoreInfo,
    Consent,
    Blocked,
    StaySignedIn,
    NewPassword,
    Password,
    Provider,
    ProviderChoice,
    NoAccess,
    App,
    Username,
    Account,
    OtherAccount,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageError {
    Refused,
    Locked,
}

/// What `page.js` says about the page.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Facts {
    pub kind: Kind,
    pub host: String,
    pub https: bool,
    pub top: bool,
    pub number: Option<String>,
    pub code: Option<String>,
    pub error: Option<PageError>,
    pub options: Vec<String>,
    /// The app's own page offers the named sign-in choice.
    pub provider: bool,
}

/// What the script needs to know: where it may type, and as whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub app_host: String,
    pub hosts: Vec<String>,
    pub username: String,
    pub provider: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Press {
    Provider,
    Account,
    OtherAccount,
    StaySignedIn,
}

impl Press {
    fn name(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Account => "account",
            Self::OtherAccount => "other_account",
            Self::StaySignedIn => "stay_signed_in",
        }
    }
}

/// Everything Otto can do on a page. There is no action for a second factor
/// other than relaying the code the person typed.
#[derive(Clone, PartialEq, Eq)]
pub enum Input {
    Username,
    Password(String),
    Code(String),
    Press(Press),
}

impl std::fmt::Debug for Input {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Username => f.write_str("Username"),
            Self::Password(_) => f.write_str("Password(<redacted>)"),
            Self::Code(_) => f.write_str("Code(<redacted>)"),
            Self::Press(p) => write!(f, "Press({p:?})"),
        }
    }
}

/// Why the page did not get it: checked in the call that would have typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    Frame,
    Scheme,
    Host,
    Form,
    Field,
    Changed,
    Button,
    #[serde(other)]
    Op,
}

/// The page of a running sign-in (a fake one in tests).
#[async_trait]
pub trait SigninPage: Send + Sync {
    async fn open(&self, url: &str) -> Result<()>;
    /// `Err` while a navigation is under way: read again.
    async fn read(&self, target: &Target) -> Result<Facts>;
    async fn act(&self, target: &Target, input: &Input)
        -> Result<std::result::Result<(), Refusal>>;
    async fn cookies(&self) -> Result<Vec<BrowserCookie>>;
    async fn close(&self);
    fn alive(&self) -> bool;
    /// A person has the page open.
    fn watched(&self) -> bool;
}

/// The real page: a throwaway live session of Otto's own Chromium.
pub struct LivePage {
    pub runtime: Arc<LiveRuntime>,
    pub session: Arc<LiveSession>,
}

fn arg(target: &Target, input: Option<&Input>) -> Value {
    let mut arg = json!({
        "app_host": target.app_host,
        "hosts": target.hosts,
        "username": target.username,
        "provider": target.provider.as_deref().unwrap_or_default(),
    });
    match input {
        Some(Input::Password(p)) => arg["password"] = json!(p),
        Some(Input::Code(c)) => arg["code"] = json!(c),
        Some(Input::Press(p)) => arg["target"] = json!(p.name()),
        Some(Input::Username) | None => {}
    }
    arg
}

fn upstream(e: impl std::fmt::Display) -> Error {
    Error::Upstream(format!("sign-in page: {e}"))
}

#[async_trait]
impl SigninPage for LivePage {
    async fn open(&self, url: &str) -> Result<()> {
        self.session
            .navigate(otto_browser::live::NavAction::Goto, Some(url.to_string()))
            .await
            .map_err(upstream)
    }

    async fn read(&self, target: &Target) -> Result<Facts> {
        self.session.keep_alive();
        let v = self
            .session
            .call_isolated(SCRIPT, &[rules().clone(), json!("read"), arg(target, None)])
            .await
            .map_err(upstream)?;
        serde_json::from_value(v).map_err(upstream)
    }

    async fn act(
        &self,
        target: &Target,
        input: &Input,
    ) -> Result<std::result::Result<(), Refusal>> {
        let op = match input {
            Input::Username => "type_username",
            Input::Password(_) => "type_password",
            Input::Code(_) => "type_code",
            Input::Press(_) => "press",
        };
        let v = self
            .session
            .call_isolated(
                SCRIPT,
                &[rules().clone(), json!(op), arg(target, Some(input))],
            )
            .await
            .map_err(upstream)?;
        if v["ok"] == json!(true) {
            return Ok(Ok(()));
        }
        Ok(Err(
            serde_json::from_value(v["why"].clone()).unwrap_or(Refusal::Op)
        ))
    }

    async fn cookies(&self) -> Result<Vec<BrowserCookie>> {
        self.session.cookies().await.map_err(upstream)
    }

    async fn close(&self) {
        // This page and no other: a later run has the same tab id.
        self.runtime
            .close_session(&self.session, "sign-in finished")
            .await;
    }

    fn alive(&self) -> bool {
        self.session.is_live()
    }

    fn watched(&self) -> bool {
        self.session.viewer_count() > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facts_read_what_the_script_says() {
        let f: Facts = serde_json::from_value(json!({
            "kind": "push", "host": "login.microsoftonline.com", "https": true, "top": true,
            "number": "47",
        }))
        .unwrap();
        assert_eq!((f.kind, f.number.as_deref()), (Kind::Push, Some("47")));
        // A page kind this build does not know is an unknown page, not a crash.
        let f: Facts = serde_json::from_value(json!({"kind": "hologram"})).unwrap();
        assert_eq!(f.kind, Kind::Unknown);
        let f: Facts = serde_json::from_value(json!({"kind": "password", "error": null})).unwrap();
        assert_eq!((f.kind, f.error), (Kind::Password, None));
    }

    #[test]
    fn secrets_are_never_printed() {
        assert!(!format!("{:?}", Input::Password("hunter2".into())).contains("hunter2"));
        assert!(!format!("{:?}", Input::Code("123456".into())).contains("123456"));
    }

    #[test]
    fn the_script_gets_a_secret_only_for_the_call_that_types_it() {
        let target = Target {
            app_host: "a.example".into(),
            hosts: vec!["idp.example".into()],
            username: "p@example.com".into(),
            provider: None,
        };
        assert!(arg(&target, None).get("password").is_none());
        assert!(arg(&target, Some(&Input::Press(Press::Account)))
            .get("password")
            .is_none());
        assert_eq!(
            arg(&target, Some(&Input::Password("x".into())))["password"],
            "x"
        );
        assert!(rules()["password"].is_array());
    }
}
