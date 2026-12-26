//! The API shapes of `/signins*` (docs/contracts/api.md, "Sign-ins").

use otto_core::signin::SigninConsumer;
use otto_core::Id;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SigninState {
    SignedOut,
    SigningIn,
    #[serde(rename = "waiting_2fa")]
    Waiting2fa,
    NeedsYou,
    SignedIn,
    Failed,
}

impl SigninState {
    /// The states a row may rest in; a run in progress is never stored.
    pub fn as_stored(self) -> Option<&'static str> {
        match self {
            Self::SignedOut => Some("signed_out"),
            Self::NeedsYou => Some("needs_you"),
            Self::SignedIn => Some("signed_in"),
            Self::Failed => Some("failed"),
            Self::SigningIn | Self::Waiting2fa => None,
        }
    }

    pub fn from_stored(s: &str) -> Self {
        match s {
            "needs_you" => Self::NeedsYou,
            "signed_in" => Self::SignedIn,
            "failed" => Self::Failed,
            _ => Self::SignedOut,
        }
    }
}

/// What the person's second factor asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TwoFactorKind {
    /// Approve on the phone.
    Push,
    /// Approve on the phone by entering `number`.
    Number,
    /// Type a code (from the app or an SMS) into Otto.
    Code,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TwoFactor {
    pub kind: TwoFactorKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    /// The last code was refused: another one is needed.
    pub refused: bool,
}

/// Why a sign-in stopped or waits for the person. The code is the contract;
/// [`Reason::message`] is what the person reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    // needs_you
    BotCheck,
    Consent,
    MoreInfo,
    ChooseMethod,
    Passkey,
    NewPassword,
    ChooseProvider,
    HostNotAllowed,
    UnsafeForm,
    UnknownPage,
    Stuck,
    // failed
    WrongPassword,
    AccountLocked,
    PasswordAskedAgain,
    UsernameRefused,
    TwofaDenied,
    TwofaExpired,
    NoAccess,
    Blocked,
    TimedOut,
    PageClosed,
    BrowserUnavailable,
    Unreachable,
    CredentialMissing,
    // signed_out
    Expired,
    RenewalNeedsYou,
    SignedOutByYou,
    Changed,
}

impl Reason {
    pub fn code(self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default()
    }

    pub fn parse(s: &str) -> Option<Self> {
        serde_json::from_value(serde_json::Value::String(s.to_string())).ok()
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::BotCheck => "The page checks that a person is there. Open the page and answer it.",
            Self::Consent => "The page asks for your consent. Open the page and decide.",
            Self::MoreInfo => "Your organization asks for more information about your account. Open the page to go on.",
            Self::ChooseMethod => "Choose how you want to verify. Open the page and pick a method.",
            Self::Passkey => "The page asks for a passkey or security key. This browser cannot use one: open the page and pick another method.",
            Self::NewPassword => "The page asks for a new password. Change it there, then update the password here.",
            Self::ChooseProvider => "The page offers more than one way to sign in. Choose the one Otto should press.",
            Self::HostNotAllowed => "The sign-in moved to a host you have not allowed. Otto typed nothing there. Check the host, then add it to this sign-in or open the page.",
            Self::UnsafeForm => "The page would send the password somewhere you have not allowed. Otto typed nothing.",
            Self::UnknownPage => "Otto does not know this page. Open the page to go on.",
            Self::Stuck => "The page did not move on. Open the page to see why.",
            Self::WrongPassword => "The password was refused. Otto tried it once and stopped. Update the password, then sign in again.",
            Self::AccountLocked => "The account is locked. Otto stopped: try again later or ask your administrator.",
            Self::PasswordAskedAgain => "The page asked for the password a second time. Otto types it only once.",
            Self::UsernameRefused => "The user name was refused. Check the site credential.",
            Self::TwofaDenied => "The request on your phone was denied.",
            Self::TwofaExpired => "The request on your phone was not answered in time.",
            Self::NoAccess => "You are signed in, but this account has no access to the service.",
            Self::Blocked => "Your organization blocked this sign-in, for example because it allows managed devices only.",
            Self::TimedOut => "The sign-in took too long.",
            Self::PageClosed => "The sign-in page was closed.",
            Self::BrowserUnavailable => "Otto's browser could not start. Check Settings > Browser.",
            Self::Unreachable => "The address of the service could not be opened.",
            Self::CredentialMissing => "The site credential of this sign-in is gone, or you may no longer use it. Choose another one.",
            Self::Expired => "The session ended.",
            Self::RenewalNeedsYou => "The session could not be renewed without you.",
            Self::SignedOutByYou => "You signed out.",
            Self::Changed => "The sign-in changed. Sign in again.",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SigninCredential {
    pub id: Id,
    pub workspace_id: Id,
    pub domain: String,
    pub username: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SigninUse {
    pub kind: SigninConsumer,
    pub id: String,
    pub name: String,
}

/// One sign-in as its owner sees it. No secret, no cookie, no page address.
#[derive(Debug, Clone, Serialize)]
pub struct SigninView {
    pub id: Id,
    pub name: String,
    pub url: String,
    pub credential: Option<SigninCredential>,
    pub hosts: Vec<String>,
    pub provider: Option<String>,
    pub state: SigninState,
    pub two_factor: Option<TwoFactor>,
    pub reason: Option<Reason>,
    pub message: Option<String>,
    /// The host the page is on, when that is what stopped it.
    pub at_host: Option<String>,
    /// The identity provider's own error code (`AADSTS…`).
    pub error_code: Option<String>,
    /// The sign-in choices to pick `provider` from (`choose_provider`).
    pub options: Vec<String>,
    /// Live-view id of the open page (`/browser/tabs/{page_id}/live`).
    pub page_id: Option<String>,
    /// Otto is renewing in the background.
    pub renewing: bool,
    pub last_success_at: Option<String>,
    pub expires_at: Option<String>,
    pub used_by: Vec<SigninUse>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSignin {
    pub name: String,
    pub url: String,
    pub credential_id: Id,
    /// The exact hosts that may get the password, as the person confirmed them.
    pub hosts: Vec<String>,
    #[serde(default)]
    pub provider: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct UpdateSignin {
    pub name: Option<String>,
    pub url: Option<String>,
    pub credential_id: Option<Id>,
    pub hosts: Option<Vec<String>>,
    /// `""` clears it.
    pub provider: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct StartSignin {
    /// Type a password that was already refused once more: only on the
    /// person's explicit word.
    pub retry_refused_password: bool,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SigninCode {
    pub code: String,
}

impl std::fmt::Debug for SigninCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SigninCode(<redacted>)")
    }
}

/// How a consumer uses its sign-in, beyond "which one".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct BindingOptions {
    /// Kubernetes only: the cluster is published as TCP, reached through
    /// a WebSocket as `cloudflared access tcp` does (default: an HTTPS API).
    pub tcp: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutBinding {
    pub signin_id: Id,
    #[serde(default)]
    pub options: BindingOptions,
}

/// Which sign-in a consumer uses. Someone else's sign-in shows its name and
/// state, never its details.
#[derive(Debug, Clone, Serialize)]
pub struct BindingView {
    pub kind: SigninConsumer,
    pub consumer_id: String,
    pub signin_id: Id,
    pub signin_name: String,
    pub state: SigninState,
    /// Whether the caller owns the sign-in (only its owner can sign in).
    pub yours: bool,
    pub options: BindingOptions,
}
