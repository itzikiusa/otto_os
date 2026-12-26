//! The decisions of one sign-in run, apart from any browser: page facts and the
//! clock go in, the next step comes out.
//!
//! The hard rules live here and are tested here:
//! * the password goes out at most once per run, whatever the pages do;
//! * nothing is typed or pressed on a second-factor, consent, bot-check or
//!   unknown page;
//! * a second factor is passed on to the person only from a host they confirmed:
//!   a number from anywhere else could approve somebody else's sign-in;
//! * once a person has the page, Otto only watches;
//! * a silent renewal types nothing at all.

use std::collections::HashMap;
use std::time::Duration;

use crate::page::{Facts, Kind, PageError, Press, Refusal, Target};
use crate::types::{Reason, SigninState, TwoFactor, TwoFactorKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The person pressed Sign in: Otto may type and may cause a 2FA prompt.
    Interactive,
    /// Background renewal: only the provider button, never a prompt.
    Silent,
}

/// What to do on the page next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Act {
    Username,
    Password,
    Press(Press),
}

/// What the person sees while the run goes on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub state: SigninState,
    pub two_factor: Option<TwoFactor>,
    pub reason: Option<Reason>,
    pub at_host: Option<String>,
    pub error_code: Option<String>,
    pub options: Vec<String>,
}

impl Shown {
    pub fn working() -> Self {
        Self {
            state: SigninState::SigningIn,
            two_factor: None,
            reason: None,
            at_host: None,
            error_code: None,
            options: Vec::new(),
        }
    }

    pub fn stopped(state: SigninState, reason: Reason) -> Self {
        Self {
            state,
            reason: Some(reason),
            ..Self::working()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Wait,
    Do(Act),
    /// The app is reached and the gate's cookies are there.
    Done,
    /// The run is over.
    Stop(Shown),
}

const STUCK_AFTER: Duration = Duration::from_secs(12);
const BOT_CHECK_AFTER: Duration = Duration::from_secs(8);
const UNKNOWN_AFTER: Duration = Duration::from_secs(8);
const LOADING_AFTER: Duration = Duration::from_secs(60);
const ASKED_AGAIN_AFTER: Duration = Duration::from_secs(5);
const APP_SETTLED: Duration = Duration::from_millis(1500);
/// How long an open page waits for the person before it is closed.
pub const PERSON_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const SILENT_TIMEOUT: Duration = Duration::from_secs(60);
/// The same page may come back once (a provider button after a time-out).
const REPEATS: u8 = 2;

pub struct Machine {
    mode: Mode,
    target: Target,
    kind: Option<Kind>,
    /// When this page appeared.
    since: Duration,
    /// Otto already acted on this appearance of the page.
    acted: Option<Duration>,
    last: Option<Act>,
    counts: HashMap<Act, u8>,
    password_sent: bool,
    /// The app stands behind Cloudflare Access: only its cookie is the end.
    behind_access: bool,
    /// Otto no longer acts: the person has the page.
    watching: Option<Shown>,
    waiting_since: Option<Duration>,
    pub shown: Shown,
}

impl Machine {
    pub fn new(mode: Mode, target: Target) -> Self {
        Self {
            mode,
            target,
            kind: None,
            since: Duration::ZERO,
            acted: None,
            last: None,
            counts: HashMap::new(),
            password_sent: false,
            behind_access: false,
            watching: None,
            waiting_since: None,
            shown: Shown::working(),
        }
    }

    /// This sign-in had Cloudflare's cookie before: a page of the app without
    /// one is not a pass.
    pub fn behind_access(mut self, yes: bool) -> Self {
        self.behind_access = yes;
        self
    }

    pub fn password_sent(&self) -> bool {
        self.password_sent
    }

    fn silent(&self) -> bool {
        self.mode == Mode::Silent
    }

    /// The person opened the page: from here on Otto only follows.
    pub fn person_took_over(&mut self) {
        if self.watching.is_none() {
            self.watching = Some(Shown {
                state: SigninState::NeedsYou,
                ..Shown::working()
            });
        }
    }

    /// Say what the person has to do and leave the page to them. A renewal
    /// has nobody to ask: it stops.
    fn needs_you(&mut self, facts: &Facts, reason: Reason) -> Step {
        let shown = Shown {
            at_host: Some(facts.host.clone()).filter(|h| !h.is_empty()),
            options: facts.options.clone(),
            ..Shown::stopped(SigninState::NeedsYou, reason)
        };
        if self.silent() {
            return self.renewal_stops();
        }
        self.watching = Some(shown.clone());
        self.shown = shown;
        Step::Wait
    }

    fn renewal_stops(&self) -> Step {
        Step::Stop(Shown::stopped(
            SigninState::SignedOut,
            Reason::RenewalNeedsYou,
        ))
    }

    fn fail(&self, facts: &Facts, reason: Reason) -> Step {
        if self.silent() {
            return self.renewal_stops();
        }
        Step::Stop(Shown {
            at_host: Some(facts.host.clone()).filter(|h| !h.is_empty()),
            error_code: facts.code.clone(),
            ..Shown::stopped(SigninState::Failed, reason)
        })
    }

    /// `passed`: the gate's cookie for the app is in the jar.
    pub fn step(&mut self, facts: &Facts, passed: bool, now: Duration) -> Step {
        if self.silent() && now > SILENT_TIMEOUT {
            return self.renewal_stops();
        }
        if self.kind != Some(facts.kind) {
            self.kind = Some(facts.kind);
            self.since = now;
            self.acted = None;
        }
        let here = now.saturating_sub(self.since);
        let on_app = facts.host == self.target.app_host && facts.https && facts.top;
        if on_app && passed && !matches!(facts.kind, Kind::Loading | Kind::BotCheck) {
            return Step::Done;
        }
        if let Some(over) = self.waited_too_long(facts, now) {
            return over;
        }

        // The person's part: shown the same whoever drives, never answered.
        if let Some(two_factor) = two_factor(facts) {
            if self.silent() {
                return self.renewal_stops();
            }
            if self.confirmed(facts) {
                self.shown = Shown {
                    two_factor: Some(two_factor),
                    state: SigninState::Waiting2fa,
                    at_host: Some(facts.host.clone()),
                    ..Shown::working()
                };
                return Step::Wait;
            }
            if self.watching.is_none() {
                return self.needs_you(facts, unconfirmed(facts));
            }
        }
        if on_app
            && facts.kind == Kind::App
            && !facts.provider
            && !self.behind_access
            && here >= APP_SETTLED
        {
            // An app without Cloudflare's cookie: its own session is the pass.
            return Step::Done;
        }
        if let Some(shown) = self.watching.clone() {
            // The page moves on under the person's hands; what Otto asked for
            // stays true until the app opens.
            self.shown = shown;
            return Step::Wait;
        }
        self.shown = Shown::working();
        self.decide(facts, on_app, here, now)
    }

    fn decide(&mut self, facts: &Facts, on_app: bool, here: Duration, now: Duration) -> Step {
        match facts.kind {
            Kind::Loading if here >= LOADING_AFTER => self.needs_you(facts, Reason::Stuck),
            Kind::Loading => Step::Wait,
            // A check that passes by itself does so in a moment. Otto waits, it
            // never answers one.
            Kind::BotCheck if here < BOT_CHECK_AFTER => Step::Wait,
            Kind::BotCheck => self.needs_you(facts, Reason::BotCheck),
            Kind::TwofaDenied => self.fail(facts, Reason::TwofaDenied),
            Kind::TwofaExpired => self.fail(facts, Reason::TwofaExpired),
            Kind::ChooseMethod => self.needs_you(facts, Reason::ChooseMethod),
            Kind::Passkey => self.needs_you(facts, Reason::Passkey),
            Kind::MoreInfo => self.needs_you(facts, Reason::MoreInfo),
            Kind::Consent => self.needs_you(facts, Reason::Consent),
            Kind::NewPassword => self.needs_you(facts, Reason::NewPassword),
            Kind::Blocked => self.fail(facts, Reason::Blocked),
            Kind::NoAccess => self.fail(facts, Reason::NoAccess),
            Kind::ProviderChoice => self.needs_you(facts, Reason::ChooseProvider),
            Kind::Provider => self.act(facts, Act::Press(Press::Provider), now),
            Kind::App if facts.provider => self.act(facts, Act::Press(Press::Provider), now),
            Kind::App => Step::Wait,
            Kind::Password => self.password(facts, here, now),
            Kind::Username if facts.error.is_some() => self.username_refused(facts),
            Kind::Username => self.typing(facts, Act::Username, now),
            Kind::Account => self.typing(facts, Act::Press(Press::Account), now),
            Kind::OtherAccount => self.typing(facts, Act::Press(Press::OtherAccount), now),
            Kind::StaySignedIn => self.typing(facts, Act::Press(Press::StaySignedIn), now),
            Kind::Push | Kind::Code => Step::Wait,
            Kind::Unknown if on_app || here < UNKNOWN_AFTER => Step::Wait,
            Kind::Unknown => self.needs_you(facts, Reason::UnknownPage),
        }
    }

    fn username_refused(&mut self, facts: &Facts) -> Step {
        if self.counts.contains_key(&Act::Username) || self.counts.contains_key(&Act::Password) {
            self.fail(facts, Reason::UsernameRefused)
        } else {
            self.needs_you(facts, Reason::UnknownPage)
        }
    }

    fn password(&mut self, facts: &Facts, here: Duration, now: Duration) -> Step {
        if facts.error == Some(PageError::Locked) {
            return self.fail(facts, Reason::AccountLocked);
        }
        if self.password_sent {
            if facts.error.is_some() {
                return self.fail(facts, Reason::WrongPassword);
            }
            return match self.acted {
                // Its own page is still on screen: the answer travels, or never
                // comes. That is a slow provider, not a refusal.
                Some(at) if now.saturating_sub(at) >= STUCK_AFTER => {
                    self.needs_you(facts, Reason::Stuck)
                }
                None if here >= ASKED_AGAIN_AFTER => self.fail(facts, Reason::PasswordAskedAgain),
                _ => Step::Wait,
            };
        }
        if facts.error.is_some() {
            // An error Otto did not cause: the page is not a fresh one.
            return self.needs_you(facts, Reason::UnknownPage);
        }
        self.typing(facts, Act::Password, now)
    }

    /// The page itself, over https, on a host the person confirmed.
    fn confirmed(&self, facts: &Facts) -> bool {
        facts.top && facts.https && self.target.hosts.contains(&facts.host)
    }

    /// This page comes only after the right password: the one that was typed
    /// was taken. A page that says nothing about it is no such evidence.
    pub fn password_taken(&self, facts: &Facts) -> bool {
        // Cloudflare knows the account and does not let it in.
        let turned_away = facts.kind == Kind::NoAccess
            && facts.top
            && facts.https
            && otto_core::signin::is_access_host(&facts.host);
        self.password_sent
            && (turned_away || self.confirmed(facts))
            && matches!(
                facts.kind,
                Kind::Push
                    | Kind::Code
                    | Kind::ChooseMethod
                    | Kind::Passkey
                    | Kind::MoreInfo
                    | Kind::Consent
                    | Kind::NewPassword
                    | Kind::StaySignedIn
                    | Kind::TwofaDenied
                    | Kind::TwofaExpired
                    | Kind::NoAccess
            )
    }

    /// An action on an identity page: only on a host the person confirmed.
    fn typing(&mut self, facts: &Facts, act: Act, now: Duration) -> Step {
        if self.silent() {
            return self.renewal_stops();
        }
        if !self.confirmed(facts) {
            return self.needs_you(facts, Reason::HostNotAllowed);
        }
        self.act(facts, act, now)
    }

    fn act(&mut self, facts: &Facts, act: Act, now: Duration) -> Step {
        if let Some(at) = self.acted {
            return if now.saturating_sub(at) >= STUCK_AFTER {
                self.needs_you(facts, Reason::Stuck)
            } else {
                Step::Wait
            };
        }
        let n = self.counts.entry(act).or_default();
        if *n >= REPEATS {
            return self.needs_you(facts, Reason::Stuck);
        }
        *n += 1;
        self.acted = Some(now);
        self.last = Some(act);
        // Before it goes out: a crash or a lost reply must not send it twice.
        if act == Act::Password {
            self.password_sent = true;
        }
        Step::Do(act)
    }

    /// The page refused the action: nothing was typed.
    pub fn refused(&mut self, facts: &Facts, why: Refusal) -> Step {
        match why {
            Refusal::Host | Refusal::Scheme | Refusal::Frame => {
                self.needs_you(facts, Reason::HostNotAllowed)
            }
            Refusal::Form => self.needs_you(facts, Reason::UnsafeForm),
            // The page changed before anything was typed: the script said so
            // itself, so the password did not go out.
            Refusal::Changed => {
                if self.last == Some(Act::Password) {
                    self.password_sent = false;
                }
                self.acted = None;
                Step::Wait
            }
            Refusal::Field | Refusal::Button | Refusal::Op => self.needs_you(facts, Reason::Stuck),
        }
    }

    fn waited_too_long(&mut self, facts: &Facts, now: Duration) -> Option<Step> {
        let waiting = self.watching.is_some() || two_factor(facts).is_some();
        if !waiting {
            self.waiting_since = None;
            return None;
        }
        let since = *self.waiting_since.get_or_insert(now);
        if now.saturating_sub(since) < PERSON_TIMEOUT {
            return None;
        }
        // What the person still has to do stays on the card.
        Some(Step::Stop(match &self.watching {
            Some(shown) if shown.reason.is_some() => shown.clone(),
            _ => Shown::stopped(SigninState::Failed, Reason::TimedOut),
        }))
    }
}

/// Why a second factor there is not passed on. Cloudflare's own page (a code by
/// e-mail) can never be one of the hosts: only the person can answer it there.
fn unconfirmed(facts: &Facts) -> Reason {
    if otto_core::signin::is_access_host(&facts.host) {
        Reason::UnknownPage
    } else {
        Reason::HostNotAllowed
    }
}

fn two_factor(facts: &Facts) -> Option<TwoFactor> {
    let kind = match facts.kind {
        Kind::Push if facts.number.is_some() => TwoFactorKind::Number,
        Kind::Push => TwoFactorKind::Push,
        Kind::Code => TwoFactorKind::Code,
        _ => return None,
    };
    Some(TwoFactor {
        kind,
        number: facts.number.clone(),
        refused: facts.error.is_some(),
    })
}

#[cfg(test)]
#[path = "flow_tests.rs"]
mod tests;
