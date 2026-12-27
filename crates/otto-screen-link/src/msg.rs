//! What the two Macs tell each other beside pictures and input: JSON over the
//! reliable channel of the link. Unknown fields and kinds are ignored, so a
//! newer Otto can talk to an older one of the same [`crate::PROTOCOL`].

use serde::{Deserialize, Serialize};

/// What is shown: `screen:<display id>` or `app:<bundle id>`.
pub type Target = String;

/// A connected display of the controlled Mac.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Screen {
    pub id: Target,
    /// The name macOS shows, such as "Built-in Retina Display".
    pub name: String,
    /// Where it is and how large, in points, in the desktop's coordinates.
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub main: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppWindow {
    pub id: Target,
    pub name: String,
}

/// The controlled Mac, sent whole whenever something in it changes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostState {
    /// Every connected display, left to right. Empty while only apps are allowed.
    pub screens: Vec<Screen>,
    /// Running apps with a window, by name.
    pub apps: Vec<AppWindow>,
    /// What the pictures show now, and their size in pixels.
    pub showing: Target,
    pub width: u32,
    pub height: u32,
    pub locked: bool,
    /// False: macOS on that Mac has not allowed Otto to do this.
    pub can_control: bool,
    pub can_capture: bool,
    /// The person at that Mac uses it now: input from here waits.
    pub paused: bool,
    /// Why there is no picture of what was asked for, as a sentence.
    pub note: Option<String>,
    pub encoder: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ViewerMsg {
    /// Show this. An unknown target answers with a note and the main screen.
    Show {
        target: Target,
        max_side: u32,
    },
    /// Text copied on the viewing Mac. Never sent for concealed items.
    Clipboard {
        text: String,
    },
    Options {
        clipboard: bool,
    },
    Bye,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HostMsg {
    State(HostState),
    /// The pointer's picture (PNG, base64) with its hot spot and size in points.
    Cursor {
        png: String,
        hot_x: f64,
        hot_y: f64,
        width: f64,
        height: f64,
    },
    Clipboard {
        text: String,
    },
    /// The session is over, and why, as a sentence. `code` is for programs
    /// (`desktop::REPLACED`).
    Bye {
        why: String,
        #[serde(default)]
        code: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

/// Copied text, the pointer's picture and window names never reach a log.
impl std::fmt::Debug for ViewerMsg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Show { .. } => "ViewerMsg::Show",
            Self::Clipboard { .. } => "ViewerMsg::Clipboard",
            Self::Options { .. } => "ViewerMsg::Options",
            Self::Bye => "ViewerMsg::Bye",
            Self::Unknown => "ViewerMsg::Unknown",
        })
    }
}

impl std::fmt::Debug for HostMsg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::State(_) => "HostMsg::State",
            Self::Cursor { .. } => "HostMsg::Cursor",
            Self::Clipboard { .. } => "HostMsg::Clipboard",
            Self::Bye { .. } => "HostMsg::Bye",
            Self::Unknown => "HostMsg::Unknown",
        })
    }
}

/// Longest clipboard text that is synced.
pub const MAX_CLIPBOARD: usize = 256 * 1024;
