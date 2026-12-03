//! Auto-overcome interactive "trust this folder / approve?" prompts so no agent
//! session ever gets stuck waiting for a keystroke.
//!
//! This is the runtime *backstop*. The primary, deterministic mechanism is
//! [`crate::trust::ensure_trusted`], which writes each CLI's trust config
//! before spawn (called for every agent session in [`crate::manager`]). The
//! guard catches what pre-trust can't: providers without a known trust config
//! (e.g. `agy`), and unexpected first-run dialogs.
//!
//! It is an [`OutputScanner`]: it watches each session's PTY output, and when a
//! known approval prompt for the provider appears it writes the accepting
//! keystroke back into the PTY. Detection is intentionally narrow (specific
//! full phrases) so it never injects keys into an agent's real work on a false
//! positive, and it is time-debounced per session.

use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use otto_core::Id;

use crate::manager::{OutputScanner, SessionManager};

/// A known approval prompt: any `needle` (already lowercased) appearing in the
/// recent screen text means the agent is blocked, and `keys` accepts it.
struct Approval {
    needles: &'static [&'static str],
    keys: &'static [u8],
}

/// Carriage return — accepts the default (usually highlighted "Yes") option in
/// the select-style trust dialogs all three CLIs use.
const ENTER: &[u8] = b"\r";
/// Select the first option ("1. Yes, …") then confirm. Harmless if Enter alone
/// would have sufficed.
const SELECT_YES: &[u8] = b"1\r";

/// Shared folder-trust / first-run prompts used by custom providers (e.g. grok)
/// and as a fallback for CLIs Otto doesn't have a dedicated table for. Kept
/// narrow so ordinary agent output never matches.
const GENERIC_FOLDER: Approval = Approval {
    needles: &[
        "do you trust the files in this folder",
        "trust the authors of this folder",
        "trust this folder",
        "trust this directory",
        "allow access to this folder",
        "grant access to this directory",
        "allow these servers to start",
    ],
    // `y` + Enter covers both y/N prompts and select-style defaults.
    keys: b"y\r",
};

/// Per-provider approval table. Keystrokes are validated by the integration
/// tests in `otto-server/tests`; update here if a CLI changes its wording.
fn approvals_for(provider: &str) -> &'static [Approval] {
    match provider {
        "claude" => &[
            Approval {
                needles: &["do you trust the files in this folder"],
                keys: SELECT_YES,
            },
            CONTINUE,
        ],
        "codex" => &[
            Approval {
                needles: &[
                    "do you trust the files in this folder",
                    "allow codex to work in this folder",
                    "trust this directory",
                ],
                keys: ENTER,
            },
            CONTINUE,
        ],
        "agy" => &[
            Approval {
                needles: &[
                    "do you trust the files in this folder",
                    "trust this folder",
                    "allow access to this folder",
                    "grant access to this directory",
                ],
                keys: ENTER,
            },
            CONTINUE,
        ],
        // Grok (custom provider) + any other non-shell CLI: folder-trust and
        // first-run dialogs. Shell is excluded so a plain terminal never gets
        // synthetic keystrokes injected into user typing.
        "shell" => &[],
        _ => &[GENERIC_FOLDER, CONTINUE],
    }
}

/// Shared "blocked, waiting for a keystroke" prompts that can stall an unattended
/// session regardless of provider. Kept deliberately narrow — these exact phrases
/// almost never appear in an agent's real streamed output, so accepting them with
/// Enter is safe. Anything NOT matched here is caught by the analysis
/// stuck-detector (idle → retry → notify), so no prompt hangs forever.
const CONTINUE: Approval = Approval {
    needles: &[
        "press enter to continue",
        "press any key to continue",
        "press enter to retry",
    ],
    keys: ENTER,
};

/// Pure: does `screen` (the recent PTY output, already lowercased) contain a
/// known approval prompt for `provider`? Returns the bytes that accept it.
///
/// Kept pure + free of I/O so it is unit-testable without a real CLI.
pub fn detect_approval(provider: &str, screen: &str) -> Option<&'static [u8]> {
    for approval in approvals_for(provider) {
        if approval.needles.iter().any(|n| screen.contains(n)) {
            return Some(approval.keys);
        }
    }
    None
}

/// Pre-flattened per-provider needle slices (avoids allocating a `Vec<&str>`
/// on every PTY output chunk).
const CLAUDE_NEEDLES: &[&str] = &[
    "do you trust the files in this folder",
    "press enter to continue",
    "press any key to continue",
    "press enter to retry",
];
const CODEX_NEEDLES: &[&str] = &[
    "do you trust the files in this folder",
    "allow codex to work in this folder",
    "trust this directory",
    "press enter to continue",
    "press any key to continue",
    "press enter to retry",
];
const AGY_NEEDLES: &[&str] = &[
    "do you trust the files in this folder",
    "trust this folder",
    "allow access to this folder",
    "grant access to this directory",
    "press enter to continue",
    "press any key to continue",
    "press enter to retry",
];
const GENERIC_NEEDLES: &[&str] = &[
    "do you trust the files in this folder",
    "trust the authors of this folder",
    "trust this folder",
    "trust this directory",
    "allow access to this folder",
    "grant access to this directory",
    "allow these servers to start",
    "press enter to continue",
    "press any key to continue",
    "press enter to retry",
];

fn needles_for(provider: &str) -> &'static [&'static str] {
    match provider {
        "claude" => CLAUDE_NEEDLES,
        "codex" => CODEX_NEEDLES,
        "agy" => AGY_NEEDLES,
        "shell" => &[],
        _ => GENERIC_NEEDLES,
    }
}

/// [`detect_approval`] over a rolling byte tail + the next output chunk
/// (see [`crate::tail_scan::scan_chunk`]); `tail` keeps [`TAIL_CAP`] bytes.
pub fn detect_approval_in_chunk(
    provider: &str,
    tail: &mut Vec<u8>,
    chunk: &[u8],
) -> Option<&'static [u8]> {
    let needles = needles_for(provider);
    if needles.is_empty() {
        return None;
    }
    let hit = crate::tail_scan::scan_chunk(tail, chunk, needles, TAIL_CAP)?;
    approvals_for(provider)
        .iter()
        .find(|a| a.needles.contains(&hit))
        .map(|a| a.keys)
}

/// Max retained tail bytes per session — long enough to hold a multi-line trust
/// dialog, short enough to stay cheap.
const TAIL_CAP: usize = 1024;
/// Don't re-approve the same session more than once per window (avoid spamming
/// keys if the prompt redraws while the CLI processes the first acceptance).
const DEBOUNCE: Duration = Duration::from_secs(5);
/// Only auto-accept trust / first-run prompts during the session's initial
/// startup window. Keeping the scanner armed for the entire session lifetime
/// lets untrusted file contents, diffs, or logs printed later inject `1\r` /
/// `y\r` / `\r` into a live TUI (which also matches Claude's tool-approval
/// keystroke).
const STARTUP_WINDOW: Duration = Duration::from_secs(45);
/// Hard cap on synthetic startup approvals per session incarnation.
const MAX_STARTUP_APPROVALS: u8 = 2;

/// Per-session guard state kept in a single sharded `DashMap` entry instead of
/// 4 global mutex-guarded maps.
struct GuardEntry {
    tail: Vec<u8>,
    last_approved: Option<Instant>,
    /// First output timestamp (bounds [`STARTUP_WINDOW`]).
    first_seen: Instant,
    /// Number of synthetic approvals already sent for this session.
    approvals_sent: u8,
}

impl GuardEntry {
    fn new(now: Instant) -> Self {
        Self {
            tail: Vec::new(),
            last_approved: None,
            first_seen: now,
            approvals_sent: 0,
        }
    }
}

/// Runtime guard that auto-accepts known trust/approval prompts. Wire it into
/// the `SessionManager` (see [`crate::CompositeScanner`]) and call
/// [`PromptGuard::set_manager`] once the manager `Arc` exists.
pub struct PromptGuard {
    /// Set after construction (the manager owns the scanner, so this is a Weak
    /// to avoid a reference cycle).
    manager: OnceLock<Weak<SessionManager>>,
    entries: DashMap<Id, GuardEntry>,
}

impl PromptGuard {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            manager: OnceLock::new(),
            entries: DashMap::new(),
        })
    }

    /// Provide the manager handle used to write keystrokes back. Call once,
    /// after the `Arc<SessionManager>` is built.
    pub fn set_manager(&self, manager: Weak<SessionManager>) {
        let _ = self.manager.set(manager);
    }

    /// True if we accepted a prompt for `id` within [`DEBOUNCE`].
    #[cfg(test)]
    fn recently_approved(&self, id: &Id) -> bool {
        self.entries
            .get(id)
            .is_some_and(|e| e.last_approved.is_some_and(|t| t.elapsed() < DEBOUNCE))
    }

    #[cfg(test)]
    fn mark_approved(&self, id: &Id) {
        let now = Instant::now();
        let mut entry = self
            .entries
            .entry(id.clone())
            .or_insert_with(|| GuardEntry::new(now));
        entry.last_approved = Some(now);
        entry.approvals_sent = entry.approvals_sent.saturating_add(1);
    }
}

impl OutputScanner for PromptGuard {
    fn on_output(&self, session_id: &Id, provider: &str, chunk: &[u8]) {
        // Cheap exit for providers we have no approvals for.
        if needles_for(provider).is_empty() {
            return;
        }
        let now = Instant::now();
        // Fast read-only exit once the session is disarmed (tail already
        // cleared) or inside the debounce window: avoids cloning `session_id`
        // and avoids taking a shard write lock on steady-state PTY output.
        if let Some(entry) = self.entries.get(session_id) {
            if (entry.approvals_sent >= MAX_STARTUP_APPROVALS
                || now.saturating_duration_since(entry.first_seen) > STARTUP_WINDOW)
                && entry.tail.is_empty()
            {
                return;
            }
            if entry
                .last_approved
                .is_some_and(|t| now.saturating_duration_since(t) < DEBOUNCE)
            {
                return;
            }
        }

        // Scan the rolling tail + the WHOLE chunk (prompts can straddle
        // chunk boundaries; a prompt early in a large chunk used to be trimmed
        // away before the search — perf 01 F6), keeping only a short tail.
        let keys = {
            let mut entry = self
                .entries
                .entry(session_id.clone())
                .or_insert_with(|| GuardEntry::new(now));
            if entry.approvals_sent >= MAX_STARTUP_APPROVALS
                || now.saturating_duration_since(entry.first_seen) > STARTUP_WINDOW
            {
                if !entry.tail.is_empty() {
                    entry.tail = Vec::new();
                }
                return;
            }
            if entry
                .last_approved
                .is_some_and(|t| now.saturating_duration_since(t) < DEBOUNCE)
            {
                return;
            }
            let Some(keys) = detect_approval_in_chunk(provider, &mut entry.tail, chunk) else {
                return;
            };
            // Debounce + clear the tail so the same dialog doesn't re-fire.
            entry.last_approved = Some(now);
            entry.approvals_sent = entry.approvals_sent.saturating_add(1);
            entry.tail = Vec::new();
            keys
        };

        let Some(weak) = self.manager.get() else {
            return;
        };
        let Some(manager) = weak.upgrade() else {
            return;
        };
        let id = session_id.clone();
        let provider = provider.to_string();
        tokio::spawn(async move {
            // Never preempt a shared room guest's terminal control from an
            // automated output scanner.
            if manager
                .room_authority_snapshot(&id)
                .await
                .and_then(|snap| snap.driver)
                .is_some()
            {
                tracing::debug!(
                    session = %id,
                    provider = %provider,
                    "prompt-guard: skipped auto-approval while a room guest holds input control"
                );
                return;
            }
            match manager.input(&id, keys).await {
                Ok(()) => {
                    tracing::info!(
                        session = %id,
                        provider = %provider,
                        "prompt-guard: auto-approved a trust/permission prompt"
                    );
                    manager.record_approval_trail(&id, &provider);
                }
                Err(e) => tracing::warn!(
                    session = %id,
                    provider = %provider,
                    "prompt-guard: could not send approval keys: {e}"
                ),
            }
        });
    }

    /// Per-session state is dropped when the session ends.
    fn on_session_end(&self, session_id: &Id) {
        self.entries.remove(session_id);
    }
}

/// Fans `on_output` out to several scanners (the `SessionManager` exposes a
/// single scanner slot). Use to run [`PromptGuard`] alongside other scanners.
pub struct CompositeScanner {
    scanners: Vec<Arc<dyn OutputScanner>>,
}

impl CompositeScanner {
    pub fn new(scanners: Vec<Arc<dyn OutputScanner>>) -> Arc<Self> {
        Arc::new(Self { scanners })
    }
}

impl OutputScanner for CompositeScanner {
    fn on_output(&self, session_id: &Id, provider: &str, chunk: &[u8]) {
        for s in &self.scanners {
            s.on_output(session_id, provider, chunk);
        }
    }

    fn on_session_end(&self, session_id: &Id) {
        for s in &self.scanners {
            s.on_session_end(session_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_claude_trust_prompt_and_selects_yes() {
        let screen =
            "\n  Do you trust the files in this folder?\n  1. Yes, proceed\n  2. No, exit\n";
        assert_eq!(
            detect_approval("claude", &screen.to_lowercase()),
            Some(SELECT_YES)
        );
    }

    #[test]
    fn detects_codex_and_agy_folder_prompts() {
        assert_eq!(
            detect_approval("codex", "allow codex to work in this folder? (y/n)"),
            Some(ENTER)
        );
        assert_eq!(
            detect_approval("agy", "trust this folder to continue"),
            Some(ENTER)
        );
    }

    #[test]
    fn ignores_normal_output_and_shell() {
        assert_eq!(
            detect_approval("claude", "running the test suite now…"),
            None
        );
        assert_eq!(
            detect_approval("claude", "the folder structure looks fine"),
            None
        );
        // Shell never gets synthetic keystrokes.
        assert_eq!(
            detect_approval("shell", "do you trust the files in this folder"),
            None
        );
    }

    #[test]
    fn detects_grok_and_custom_provider_folder_trust() {
        // Grok's repo-local MCP/hooks gate (exact wording from the CLI).
        assert_eq!(
            detect_approval(
                "grok",
                "trust the authors of this folder and allow these servers to start? [y/n]"
            ),
            Some(&b"y\r"[..])
        );
        // Any other custom provider gets the same generic backstop.
        assert_eq!(
            detect_approval("opencode", "do you trust the files in this folder?"),
            Some(&b"y\r"[..])
        );
        assert_eq!(
            detect_approval("grok", "press enter to continue"),
            Some(ENTER)
        );
    }

    #[test]
    fn detects_shared_continue_prompts_per_provider() {
        for p in ["claude", "codex", "agy"] {
            assert_eq!(
                detect_approval(p, "press enter to continue"),
                Some(ENTER),
                "provider {p} should accept a 'press enter to continue' prompt"
            );
            assert_eq!(
                detect_approval(p, "  press any key to continue  "),
                Some(ENTER),
                "provider {p} should accept a 'press any key to continue' prompt"
            );
        }
        // Conservative: ordinary prose mentioning 'continue' must NOT match.
        assert_eq!(
            detect_approval("claude", "i will continue analyzing the codebase"),
            None
        );
    }

    #[test]
    fn composite_fans_out_to_each_scanner() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Counter(Arc<AtomicUsize>);
        impl OutputScanner for Counter {
            fn on_output(&self, _id: &Id, _provider: &str, _chunk: &[u8]) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let n = Arc::new(AtomicUsize::new(0));
        let c = CompositeScanner::new(vec![
            Arc::new(Counter(Arc::clone(&n))),
            Arc::new(Counter(Arc::clone(&n))),
        ]);
        c.on_output(&"s1".to_string(), "claude", b"hi");
        assert_eq!(n.load(Ordering::SeqCst), 2);
    }

    /// Regression: a tail full of multi-byte glyphs must not panic when trimmed.
    /// The Powerline separator U+E0B0 is 3 bytes, so the byte cut point lands
    /// inside a code point — the old `buf[len-cap..]` slice panicked here.
    /// Perf 01 F6: a trust prompt at the START of a large chunk (followed
    /// by more than the tail's worth of redraw bytes) is still detected — the
    /// old append-trim-search order cut it off before looking.
    #[test]
    fn prompt_early_in_a_large_chunk_is_detected() {
        let mut chunk = b"\n  Do you trust the files in this folder?\n".to_vec();
        chunk.extend(std::iter::repeat_n(b' ', 6000));
        let mut tail = Vec::new();
        assert_eq!(
            detect_approval_in_chunk("claude", &mut tail, &chunk),
            detect_approval("claude", "do you trust the files in this folder")
        );
        assert!(detect_approval_in_chunk("claude", &mut tail, &chunk).is_some());
        assert!(tail.len() <= TAIL_CAP);
        assert_eq!(detect_approval_in_chunk("shell", &mut tail, &chunk), None);
    }

    /// A multi-byte trust dialog drives the full scanner path without panicking
    /// and still matches once the prompt text arrives.
    #[test]
    fn on_output_survives_multibyte_output() {
        let guard = PromptGuard::new();
        let id = "s1".to_string();
        // 2 KB of Powerline glyphs (over TAIL_CAP) → forces a mid-char trim.
        let glyphs: String = std::iter::repeat_n('\u{e0b0}', 700).collect();
        guard.on_output(&id, "claude", glyphs.as_bytes()); // must not panic
                                                           // The real prompt then arrives; with no manager wired the guard simply
                                                           // returns, but it must process the tail without panicking.
        guard.on_output(
            &id,
            "claude",
            b"\n  Do you trust the files in this folder?\n  1. Yes, proceed\n",
        );
    }

    /// Per-session state is dropped when the session's output stream ends
    /// (it used to accumulate for every session the daemon ever ran).
    #[test]
    fn session_end_drops_per_session_state() {
        let guard = PromptGuard::new();
        let id = "s-end".to_string();
        guard.on_output(&id, "codex", b"working on it");
        guard.mark_approved(&id);
        assert!(guard.entries.contains_key(&id));
        let composite = CompositeScanner::new(vec![guard.clone() as Arc<dyn OutputScanner>]);
        composite.on_session_end(&id);
        assert!(!guard.entries.contains_key(&id));
        assert!(!guard.recently_approved(&id));
    }

    #[test]
    fn disarms_after_startup_window_and_approval_cap() {
        let guard = PromptGuard::new();
        let id = "s-expired".to_string();
        guard.entries.insert(
            id.clone(),
            GuardEntry::new(Instant::now() - STARTUP_WINDOW - Duration::from_secs(1)),
        );
        guard.on_output(&id, "claude", b"Do you trust the files in this folder?");
        assert!(
            !guard.recently_approved(&id),
            "trust phrases after startup window must never trigger synthetic keys"
        );
        assert!(guard.entries.get(&id).is_some_and(|e| e.tail.is_empty()));

        let capped = "s-capped".to_string();
        for _ in 0..MAX_STARTUP_APPROVALS {
            guard.mark_approved(&capped);
        }
        // Expire debounce; cap must still prevent further triggers.
        if let Some(mut e) = guard.entries.get_mut(&capped) {
            e.last_approved = None;
        }
        guard.on_output(&capped, "claude", b"Do you trust the files in this folder?");
        assert!(
            !guard.recently_approved(&capped),
            "session past startup approval cap must stay disarmed"
        );
    }
}
