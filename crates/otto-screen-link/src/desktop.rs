//! The daemon and the desktop app on one Mac: newline-delimited JSON over the
//! Unix socket `<data dir>/desktop.sock`. The daemon checks who connects (same
//! user, and Otto's own code signature when it is signed itself).

use serde::{Deserialize, Serialize};

pub const SOCKET: &str = "desktop.sock";
/// The `code` of a session that ended because the same computer opened another:
/// the page there must not open its own again.
pub const REPLACED: &str = "replaced";
/// Longest line either side accepts.
pub const MAX_LINE: usize = 64 * 1024;

/// What macOS lets Otto do on this Mac.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Permissions {
    /// Screen Recording.
    pub capture: bool,
    /// Mouse and keyboard.
    pub control: bool,
    /// Where macOS keeps the second one: `accessibility`, or `override`
    /// (System & App Protection Override, macOS 27.3 and later).
    pub control_place: String,
    /// This Mac does not go to sleep by itself while on power.
    pub stays_awake: bool,
    pub locked: bool,
    /// Connected displays.
    pub screens: u32,
    /// macOS 14 or later, with a hardware encoder.
    pub supported: bool,
    /// Local Network, by the last real attempt of the app; none = not known yet.
    /// A way over Tailscale does not need it.
    pub network: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    Capture,
    Control,
    StayAwake,
    Network,
}

/// App to daemon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FromApp {
    Hello {
        version: String,
        protocol: u32,
        permissions: Permissions,
    },
    Permissions {
        permissions: Permissions,
    },
    /// The answer to `ToApp::Start`.
    Started {
        session: String,
        port: u16,
    },
    Refused {
        session: String,
        why: String,
    },
    /// A session on this Mac is over, whoever ended it.
    /// `shown`: the names of the screens and apps that were on view, for the audit.
    Ended {
        session: String,
        why: String,
        #[serde(default)]
        shown: Vec<String>,
    },
    /// The person here pressed Stop: nobody controls this Mac until someone at
    /// it allows it again.
    Stopped {
        session: String,
    },
    /// macOS asked the person here (Touch ID or password).
    Confirmed {
        id: String,
        ok: bool,
        error: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

/// Daemon to app.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToApp {
    /// Let a computer control this Mac. `key` is 32 bytes, base64, used once.
    Start {
        session: String,
        key: String,
        client: String,
        /// Which computer that is: names can be the same.
        #[serde(default)]
        client_id: String,
        /// Bundle ids; none = every screen and app.
        apps: Option<Vec<String>>,
        relock: bool,
    },
    Stop {
        session: String,
        why: String,
        /// For programs: `REPLACED`, or none.
        #[serde(default)]
        code: Option<String>,
    },
    Confirm {
        id: String,
        reason: String,
    },
    /// Open System Settings at the right place, or keep this Mac awake.
    Ask {
        what: Ask,
    },
    /// This Mac may view and control another one: what the room's window needs.
    Grant {
        session: String,
        key: String,
        address: String,
        port: u16,
        name: String,
    },
    Revoke {
        session: String,
        /// For programs: `REPLACED`, or none.
        #[serde(default)]
        code: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

/// The key never reaches a log.
impl std::fmt::Debug for ToApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (kind, session) = match self {
            Self::Start { session, .. } => ("Start", session.as_str()),
            Self::Stop { session, .. } => ("Stop", session.as_str()),
            Self::Confirm { id, .. } => ("Confirm", id.as_str()),
            Self::Ask { .. } => ("Ask", ""),
            Self::Grant { session, .. } => ("Grant", session.as_str()),
            Self::Revoke { session, .. } => ("Revoke", session.as_str()),
            Self::Unknown => ("Unknown", ""),
        };
        write!(f, "ToApp::{kind}({session})")
    }
}
