//! Private secret requests (T3 Code #15907, #30257) and purpose-scoped
//! opaque credential leases (OT-07.27): `otto.request_secret` lets a thread's
//! agent ask its owner for a token or password in a private card instead of
//! the chat.
//!
//! Two delivery modes are supported:
//! - **Handle / lease mode** (default whenever `purpose` is supplied or
//!   `mode`/`delivery` is `"handle"` / `"lease"` / `"reference"`): the daemon
//!   keeps the credential strictly in memory under an opaque handle
//!   (`otto-secret://<lease_id>`), scoped by `session_id`, `purpose`, TTL, and
//!   `max_uses` (default `1`, single-use). The agent receives ONLY the opaque
//!   handle — never the raw secret bytes — and the handle expires automatically
//!   after use or TTL. Conversation transcripts, exports, and activity history
//!   record only the scoped handle and outcome.
//! - **Legacy value mode** (when neither `purpose` nor handle mode is
//!   requested): keeps backward compatibility for callers expecting the raw
//!   value in the tool result while registering redaction on the session,
//!   including short (`< 4` char) secret protection.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use otto_core::event::Event;
use otto_core::{Error, Id, Result};
use serde_json::{json, Value};
use tokio::sync::{broadcast, oneshot};

use super::AgentRuntime;

/// Nobody watches a workflow step or a review: its agent cannot wait 170 s
/// for a secret only its owner could type.
pub const ENGINE_SECRET_REFUSED: &str = "an unattended workflow step cannot ask for a secret — \
     store it as a connection or a workflow secret";
/// Prefix for opaque, purpose-scoped credential lease handles.
pub const SECRET_HANDLE_PREFIX: &str = "otto-secret://";
/// Mask token used when redacting secrets from session text.
const SECRET_MASK: &str = "••••••";
/// How long a request waits for the person (inside the governed run budget).
const WAIT: Duration = Duration::from_secs(170);
const PROMPT_MAX: usize = 300;
const NAME_MAX: usize = 60;
const PURPOSE_MAX: usize = 120;
/// A secret longer than this is refused (a token, not a file).
const VALUE_MAX: usize = 8 * 1024;
/// Default lease TTL (5 minutes); bounded between 1 s and 1 hour.
const DEFAULT_LEASE_TTL_SECS: u64 = 300;
const MIN_LEASE_TTL_SECS: u64 = 1;
const MAX_LEASE_TTL_SECS: u64 = 3600;
/// Default single-use lease (`max_uses = 1`); bounded to `1..=16`.
const DEFAULT_MAX_USES: u32 = 1;
const MAX_LEASE_USES: u32 = 16;
/// Maximum audit history entries retained per session in memory.
const AUDIT_MAX_PER_SESSION: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeliveryMode {
    Handle,
    Value,
}

impl DeliveryMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Handle => "handle",
            Self::Value => "value",
        }
    }
}

struct Pending {
    owner: Id,
    session_id: Id,
    workspace_id: Id,
    prompt: String,
    name: Option<String>,
    purpose: Option<String>,
    delivery: DeliveryMode,
    /// Taken by the answer; the request itself goes when the call ends.
    tx: Option<oneshot::Sender<Option<String>>>,
}

/// In-memory credential lease. Never persisted to SQLite or emitted in events.
/// Overwrites its secret bytes on `Drop` so expired/revoked secrets do not
/// linger in heap allocations.
struct SecretLease {
    lease_id: Id,
    session_id: Id,
    purpose: String,
    value: String,
    expires_at: Instant,
    max_uses: u32,
    uses: u32,
}

impl Drop for SecretLease {
    fn drop(&mut self) {
        // Best-effort in-place wipe of secret bytes before freeing (100% safe Rust).
        let mut raw = std::mem::take(&mut self.value).into_bytes();
        raw.fill(0);
        std::hint::black_box(&raw);
    }
}

/// Safe audit record for conversation exports and activity history.
/// Guaranteed to NEVER carry raw credential bytes.
#[derive(Debug, Clone)]
struct SecretLeaseAudit {
    lease_id: Id,
    handle: String,
    session_id: Id,
    workspace_id: Id,
    owner: Id,
    purpose: String,
    name: Option<String>,
    outcome: String,
    uses: u32,
    max_uses: u32,
    active: bool,
    expires_in_secs: u64,
}

impl SecretLeaseAudit {
    fn to_json(&self) -> Value {
        json!({
            "lease_id": self.lease_id,
            "handle": self.handle,
            "session_id": self.session_id,
            "workspace_id": self.workspace_id,
            "owner": self.owner,
            "purpose": self.purpose,
            "name": self.name,
            "outcome": self.outcome,
            "uses": self.uses,
            "max_uses": self.max_uses,
            "active": self.active,
            "expires_in_secs": self.expires_in_secs,
        })
    }
}

static PENDING: LazyLock<Mutex<HashMap<Id, Pending>>> = LazyLock::new(Default::default);
static LEASES: LazyLock<Mutex<HashMap<Id, SecretLease>>> = LazyLock::new(Default::default);
static LEASE_AUDIT: LazyLock<Mutex<HashMap<Id, Vec<SecretLeaseAudit>>>> =
    LazyLock::new(Default::default);
/// Per-session short (`1..=3` char) secrets tracked for token-boundary-aware
/// redaction (where naive substring masking would mangle normal prose).
static SHORT_SECRETS: LazyLock<Mutex<HashMap<Id, Vec<String>>>> = LazyLock::new(Default::default);

fn pending() -> std::sync::MutexGuard<'static, HashMap<Id, Pending>> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner())
}

fn leases() -> std::sync::MutexGuard<'static, HashMap<Id, SecretLease>> {
    LEASES.lock().unwrap_or_else(|e| e.into_inner())
}

fn lease_audit() -> std::sync::MutexGuard<'static, HashMap<Id, Vec<SecretLeaseAudit>>> {
    LEASE_AUDIT.lock().unwrap_or_else(|e| e.into_inner())
}

fn short_secrets() -> std::sync::MutexGuard<'static, HashMap<Id, Vec<String>>> {
    SHORT_SECRETS.lock().unwrap_or_else(|e| e.into_inner())
}

fn clip(s: &str, max: usize) -> String {
    s.trim().chars().take(max).collect()
}

fn normalize_lease_id(handle_or_id: &str) -> &str {
    let trimmed = handle_or_id.trim();
    trimmed
        .strip_prefix(SECRET_HANDLE_PREFIX)
        .unwrap_or(trimmed)
}

fn parse_delivery_mode(args: &Value, has_purpose: bool) -> Result<DeliveryMode> {
    let raw = args
        .get("delivery")
        .or_else(|| args.get("mode"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase());
    match raw.as_deref() {
        None => Ok(if has_purpose {
            DeliveryMode::Handle
        } else {
            DeliveryMode::Value
        }),
        Some("handle") | Some("lease") | Some("reference") => Ok(DeliveryMode::Handle),
        Some("value") if has_purpose => Err(Error::Invalid(
            "purpose-scoped secret requests must use 'handle' delivery; raw value mode is forbidden when 'purpose' is set".into(),
        )),
        Some("value") => Ok(DeliveryMode::Value),
        Some(other) => Err(Error::Invalid(format!(
            "unsupported secret delivery mode '{other}'; expected 'handle' or 'value'"
        ))),
    }
}

fn parse_ttl_secs(args: &Value) -> u64 {
    args.get("ttl_seconds")
        .or_else(|| args.get("ttl_secs"))
        .and_then(Value::as_u64)
        .map(|v| v.clamp(MIN_LEASE_TTL_SECS, MAX_LEASE_TTL_SECS))
        .unwrap_or(DEFAULT_LEASE_TTL_SECS)
}

fn parse_max_uses(args: &Value) -> u32 {
    args.get("max_uses")
        .and_then(Value::as_u64)
        .map(|v| v.clamp(1, MAX_LEASE_USES as u64) as u32)
        .unwrap_or(DEFAULT_MAX_USES)
}

fn record_audit(entry: SecretLeaseAudit) {
    let mut map = lease_audit();
    let list = map.entry(entry.session_id.clone()).or_default();
    if let Some(existing) = list.iter_mut().find(|a| a.lease_id == entry.lease_id) {
        *existing = entry;
    } else {
        if list.len() >= AUDIT_MAX_PER_SESSION {
            list.remove(0);
        }
        list.push(entry);
    }
}

fn update_audit_outcome(session_id: &Id, lease_id: &str, outcome: &str, uses: u32, active: bool) {
    let mut map = lease_audit();
    if let Some(list) = map.get_mut(session_id) {
        if let Some(entry) = list.iter_mut().find(|a| a.lease_id == lease_id) {
            entry.outcome = outcome.to_string();
            entry.uses = uses;
            entry.active = active;
        }
    }
}

/// Remove any expired leases from memory and mark their audit entries expired.
fn sweep_expired_leases(now: Instant) {
    let mut expired: Vec<(Id, Id, u32)> = Vec::new();
    {
        let mut map = leases();
        let expired_ids: Vec<Id> = map
            .iter()
            .filter(|(_, lease)| now >= lease.expires_at)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired_ids {
            if let Some(lease) = map.remove(&id) {
                expired.push((lease.session_id.clone(), lease.lease_id.clone(), lease.uses));
            }
        }
    }
    for (session_id, lease_id, uses) in expired {
        update_audit_outcome(&session_id, &lease_id, "expired", uses, false);
    }
}

#[allow(clippy::too_many_arguments)]
fn issue_secret_lease(
    owner: Id,
    session_id: Id,
    workspace_id: Id,
    purpose: String,
    name: Option<String>,
    value: String,
    ttl: Duration,
    max_uses: u32,
    now: Instant,
) -> (Id, String) {
    sweep_expired_leases(now);
    let lease_id = otto_core::new_id();
    let handle = format!("{SECRET_HANDLE_PREFIX}{lease_id}");
    let expires_in_secs = ttl.as_secs();
    let lease = SecretLease {
        lease_id: lease_id.clone(),
        session_id: session_id.clone(),
        purpose: purpose.clone(),
        value,
        expires_at: now + ttl,
        max_uses,
        uses: 0,
    };
    leases().insert(lease_id.clone(), lease);
    record_audit(SecretLeaseAudit {
        lease_id: lease_id.clone(),
        handle: handle.clone(),
        session_id,
        workspace_id,
        owner,
        purpose,
        name,
        outcome: "issued".to_string(),
        uses: 0,
        max_uses,
        active: true,
        expires_in_secs,
    });
    (lease_id, handle)
}

fn redeem_lease_at(
    session_id: &Id,
    handle_or_id: &str,
    expected_purpose: &str,
    now: Instant,
) -> Result<String> {
    sweep_expired_leases(now);
    let lease_id = normalize_lease_id(handle_or_id);
    if lease_id.is_empty() {
        return Err(Error::Invalid("secret handle is required".into()));
    }
    let expected = expected_purpose.trim();
    if expected.is_empty() {
        return Err(Error::Invalid("expected purpose is required".into()));
    }

    let mut map = leases();
    let lease = map
        .get_mut(lease_id)
        .ok_or_else(|| Error::NotFound("secret lease".into()))?;
    if &lease.session_id != session_id {
        return Err(Error::Forbidden(
            "secret lease does not belong to this session".into(),
        ));
    }
    if now >= lease.expires_at {
        let dead = map.remove(lease_id);
        drop(map);
        if let Some(dead) = dead {
            update_audit_outcome(
                &dead.session_id,
                &dead.lease_id,
                "expired",
                dead.uses,
                false,
            );
        }
        return Err(Error::Invalid("secret lease has expired".into()));
    }
    if !lease.purpose.eq_ignore_ascii_case(expected) {
        return Err(Error::Forbidden(format!(
            "secret lease is scoped to purpose '{}', not '{}'",
            lease.purpose, expected
        )));
    }
    if lease.uses >= lease.max_uses {
        let dead = map.remove(lease_id);
        drop(map);
        if let Some(dead) = dead {
            update_audit_outcome(
                &dead.session_id,
                &dead.lease_id,
                "expired",
                dead.uses,
                false,
            );
        }
        return Err(Error::Invalid("secret lease has no remaining uses".into()));
    }

    lease.uses += 1;
    let uses = lease.uses;
    let exhausted = lease.uses >= lease.max_uses;
    let secret = lease.value.clone();
    let sid = lease.session_id.clone();
    let lid = lease.lease_id.clone();
    if exhausted {
        map.remove(lease_id);
    }
    drop(map);

    let outcome = if exhausted {
        "redeemed_and_expired"
    } else {
        "redeemed"
    };
    update_audit_outcome(&sid, &lid, outcome, uses, !exhausted);
    Ok(secret)
}

fn revoke_lease_inner(session_id: &Id, handle_or_id: &str) -> Result<bool> {
    let lease_id = normalize_lease_id(handle_or_id);
    let mut map = leases();
    let Some(existing) = map.get(lease_id) else {
        return Ok(false);
    };
    if &existing.session_id != session_id {
        return Err(Error::Forbidden(
            "secret lease does not belong to this session".into(),
        ));
    }
    let Some(removed) = map.remove(lease_id) else {
        return Ok(false);
    };
    drop(map);
    update_audit_outcome(
        &removed.session_id,
        &removed.lease_id,
        "revoked",
        removed.uses,
        false,
    );
    Ok(true)
}

fn revoke_session_leases_inner(session_id: &Id) -> usize {
    let removed: Vec<(Id, u32)> = {
        let mut map = leases();
        let ids: Vec<Id> = map
            .iter()
            .filter(|(_, l)| &l.session_id == session_id)
            .map(|(id, _)| id.clone())
            .collect();
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(l) = map.remove(&id) {
                out.push((l.lease_id.clone(), l.uses));
            }
        }
        out
    };
    for (lid, uses) in &removed {
        update_audit_outcome(session_id, lid, "revoked", *uses, false);
    }
    short_secrets().remove(session_id);
    removed.len()
}

fn lease_history_inner(session_id: &Id, now: Instant) -> Vec<Value> {
    sweep_expired_leases(now);
    let map = lease_audit();
    map.get(session_id)
        .map(|list| list.iter().map(SecretLeaseAudit::to_json).collect())
        .unwrap_or_default()
}

/// Build safe live-event redaction patterns for short (`1..=3` char) secrets so
/// even `< 4` char credentials cannot leak in `KEY=val`, `Bearer val`, or
/// quoted forms, and non-alphabetic PINs/codes (e.g. `"42"`, `"9!x"`, `"007"`)
/// are masked directly.
fn short_secret_event_patterns(value: &str, name: Option<&str>) -> Vec<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut patterns = Vec::new();
    let has_non_alpha = trimmed.chars().any(|c| !c.is_ascii_alphabetic());
    if has_non_alpha {
        patterns.push(trimmed.to_string());
    }
    if let Some(n) = name.map(str::trim).filter(|s| !s.is_empty()) {
        patterns.push(format!("{n}={trimmed}"));
        patterns.push(format!("{n}: {trimmed}"));
    }
    patterns.push(format!("Bearer {trimmed}"));
    patterns.push(format!("\"{trimmed}\""));
    patterns.push(format!("'{trimmed}'"));
    patterns.sort();
    patterns.dedup();
    patterns
}

fn register_short_secret_memory(session_id: &Id, value: &str) {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return;
    }
    let mut map = short_secrets();
    let list = map.entry(session_id.clone()).or_default();
    if !list.iter().any(|s| s == trimmed) {
        list.push(trimmed.to_string());
    }
}

/// Mask `secret` in `text`.
/// - Secrets with `>= 4` chars are replaced everywhere (matching `mask.rs`).
/// - Short secrets (`1..=3` chars) are masked at token boundaries (so `"pin"`
///   masks `"code=pin"` and `"use pin!"` -> `"code=••••••"` / `"use ••••••!"`
///   without corrupting `"spinning"` or `"alpine"`).
pub(crate) fn mask_secret_in_text(text: &str, secret: &str) -> String {
    let secret = secret.trim();
    if secret.is_empty() {
        return text.to_string();
    }
    if secret.chars().count() >= 4 {
        return text.replace(secret, SECRET_MASK);
    }
    mask_short_secret_in_text(text, secret)
}

fn mask_short_secret_in_text(text: &str, secret: &str) -> String {
    if secret.is_empty() || !text.contains(secret) {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let s_bytes = secret.as_bytes();
    let s_starts_word = s_bytes
        .first()
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
    let s_ends_word = s_bytes
        .last()
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');

    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(rel) = text[cursor..].find(secret) {
        let start = cursor + rel;
        let end = start + secret.len();
        let left_ok = !s_starts_word
            || start == 0
            || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
        let right_ok = !s_ends_word
            || end >= bytes.len()
            || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if left_ok && right_ok {
            out.push_str(&text[cursor..start]);
            out.push_str(SECRET_MASK);
            cursor = end;
        } else {
            // Advance past one UTF-8 char to avoid infinite loop.
            let step = text[start..]
                .chars()
                .next()
                .map(char::len_utf8)
                .unwrap_or(1);
            out.push_str(&text[cursor..start + step]);
            cursor = start + step;
        }
    }
    out.push_str(&text[cursor..]);
    out
}

/// Removes the request (and its card + attention notice) however the call ends.
struct Settle<'a> {
    inner: &'a super::Inner,
    thread: &'a otto_core::agent_runtime::RuntimeSession,
    events: &'a broadcast::Sender<Event>,
    id: Id,
}

impl Drop for Settle<'_> {
    fn drop(&mut self) {
        super::attention::signal(self.inner, self.thread, None);
        if let Some(p) = pending().remove(&self.id) {
            let _ = self.events.send(Event::SecretRequestUpdated {
                user_id: p.owner,
                workspace_id: p.workspace_id,
                session_id: p.session_id,
                request_id: self.id.clone(),
                pending: false,
                prompt: String::new(),
                name: None,
            });
        }
    }
}

impl AgentRuntime {
    /// Register redaction on `session_id` for a privately supplied secret,
    /// including short (`< 4` char) credentials.
    async fn register_secret_redaction(
        &self,
        session_id: &Id,
        value: &str,
        name: Option<&str>,
    ) -> Result<()> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        if trimmed.chars().count() >= 4 {
            return self.redact_value(session_id, trimmed).await;
        }
        register_short_secret_memory(session_id, trimmed);
        let patterns = short_secret_event_patterns(trimmed, name);
        if !patterns.is_empty() {
            let live = self.live(session_id).await?;
            let mut st = live.lock();
            for pat in patterns {
                if !st.secrets.iter().any(|s| s == &pat) {
                    st.secrets.push(pat);
                }
            }
        }
        Ok(())
    }

    /// `otto.request_secret`, called by the agent of thread `session`;
    /// `events` carries the owner's card.
    ///
    /// When `purpose` is supplied or `delivery`/`mode` is `"handle"` (OT-07.27),
    /// returns ONLY a scoped opaque handle (`otto-secret://<lease_id>`) without
    /// ever exposing raw credential bytes to the agent or CLI transcript.
    pub async fn request_secret(
        &self,
        events: &broadcast::Sender<Event>,
        args: &Value,
        session: Option<&Id>,
    ) -> Result<Value> {
        let session_id = session.ok_or_else(|| {
            Error::Invalid("otto.request_secret is for an agent working in an Otto thread".into())
        })?;
        let thread = self
            .get(session_id)
            .await
            .map_err(|_| Error::Invalid("otto.request_secret works in Otto Threads only".into()))?;
        if otto_core::agent_runtime::is_engine_thread(thread.meta.as_ref()) {
            return Err(Error::Invalid(ENGINE_SECRET_REFUSED.into()));
        }
        let prompt = clip(
            args.get("prompt").and_then(Value::as_str).unwrap_or(""),
            PROMPT_MAX,
        );
        if prompt.is_empty() {
            return Err(Error::Invalid(
                "`prompt` is required: say what the secret is for".into(),
            ));
        }
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(|n| clip(n, NAME_MAX))
            .filter(|n| !n.is_empty());
        let purpose = args
            .get("purpose")
            .and_then(Value::as_str)
            .map(|p| clip(p, PURPOSE_MAX))
            .filter(|p| !p.is_empty());
        let delivery = parse_delivery_mode(args, purpose.is_some())?;
        let ttl_secs = parse_ttl_secs(args);
        let max_uses = parse_max_uses(args);
        let effective_purpose = purpose
            .clone()
            .or_else(|| name.clone())
            .unwrap_or_else(|| clip(&prompt, PURPOSE_MAX));

        let id = otto_core::new_id();
        let (tx, rx) = oneshot::channel();
        pending().insert(
            id.clone(),
            Pending {
                owner: thread.created_by.clone(),
                session_id: session_id.clone(),
                workspace_id: thread.workspace_id.clone(),
                prompt: prompt.clone(),
                name: name.clone(),
                purpose: Some(effective_purpose.clone()),
                delivery,
                tx: Some(tx),
            },
        );
        let _settle = Settle {
            inner: &self.inner,
            thread: &thread,
            events,
            id: id.clone(),
        };
        // Its card is off-screen too: the thread's waiting notice says so.
        let what = match delivery {
            DeliveryMode::Handle => {
                format!(
                    "asks for a scoped credential handle for {effective_purpose} (raw value withheld): {prompt}"
                )
            }
            DeliveryMode::Value => format!("asks for a secret (raw value): {prompt}"),
        };
        let card_prompt = match delivery {
            DeliveryMode::Handle => {
                format!(
                    "{prompt} [delivery_mode: handle · purpose: {effective_purpose} · raw value withheld]"
                )
            }
            DeliveryMode::Value => format!("{prompt} [delivery_mode: value]"),
        };
        super::attention::signal(&self.inner, &thread, Some(what.as_str()));
        let _ = events.send(Event::SecretRequestUpdated {
            user_id: thread.created_by.clone(),
            workspace_id: thread.workspace_id.clone(),
            session_id: session_id.clone(),
            request_id: id.clone(),
            pending: true,
            prompt: card_prompt,
            name: name.clone(),
        });
        let answer = tokio::time::timeout(WAIT, rx).await;
        super::attention::signal(&self.inner, &thread, None);
        Ok(match answer {
            Ok(Ok(Some(value))) => {
                self.register_secret_redaction(session_id, &value, name.as_deref())
                    .await?;
                match delivery {
                    DeliveryMode::Handle => {
                        let (lease_id, handle) = issue_secret_lease(
                            thread.created_by.clone(),
                            session_id.clone(),
                            thread.workspace_id.clone(),
                            effective_purpose.clone(),
                            name.clone(),
                            value,
                            Duration::from_secs(ttl_secs),
                            max_uses,
                            Instant::now(),
                        );
                        json!({
                            "status": "provided",
                            "delivery": "handle",
                            "handle": handle,
                            "lease_id": lease_id,
                            "purpose": effective_purpose,
                            "name": name,
                            "expires_in_secs": ttl_secs,
                            "max_uses": max_uses,
                            "note": "Scoped credential handle issued for the approved purpose. The raw value is withheld; pass this handle to Otto tools. It expires automatically after use."
                        })
                    }
                    DeliveryMode::Value => json!({
                        "status": "provided",
                        "value": value,
                        "note": "Use it for the task only; don't repeat it in your replies."
                    }),
                }
            }
            Ok(Ok(None)) => {
                if delivery == DeliveryMode::Handle {
                    record_audit(SecretLeaseAudit {
                        lease_id: id.clone(),
                        handle: String::new(),
                        session_id: session_id.clone(),
                        workspace_id: thread.workspace_id.clone(),
                        owner: thread.created_by.clone(),
                        purpose: effective_purpose,
                        name,
                        outcome: "declined".to_string(),
                        uses: 0,
                        max_uses,
                        active: false,
                        expires_in_secs: 0,
                    });
                }
                json!({"status": "declined", "note": "The person declined to give it."})
            }
            _ => {
                if delivery == DeliveryMode::Handle {
                    record_audit(SecretLeaseAudit {
                        lease_id: id.clone(),
                        handle: String::new(),
                        session_id: session_id.clone(),
                        workspace_id: thread.workspace_id.clone(),
                        owner: thread.created_by.clone(),
                        purpose: effective_purpose,
                        name,
                        outcome: "no_answer".to_string(),
                        uses: 0,
                        max_uses,
                        active: false,
                        expires_in_secs: 0,
                    });
                }
                json!({"status": "no_answer",
                        "note": "The person did not answer in time; ask again only if the task still needs it."})
            }
        })
    }

    /// Redeem an opaque credential handle (`otto-secret://<id>` or `<id>`) on
    /// the trusted host side for `expected_purpose`. Enforces session ownership,
    /// purpose matching, TTL, and `max_uses` — automatically expiring and wiping
    /// single-use leases immediately upon redemption (OT-07.27).
    pub fn redeem_secret_lease(
        &self,
        session_id: &Id,
        handle_or_id: &str,
        expected_purpose: &str,
    ) -> Result<String> {
        redeem_lease_at(session_id, handle_or_id, expected_purpose, Instant::now())
    }

    /// Explicitly revoke and wipe a single credential lease belonging to
    /// `session_id`.
    pub fn revoke_secret_lease(&self, session_id: &Id, handle_or_id: &str) -> Result<bool> {
        revoke_lease_inner(session_id, handle_or_id)
    }

    /// Revoke and wipe all active credential leases and short-secret redaction
    /// entries for `session_id` (e.g. when a session closes).
    pub fn revoke_session_secret_leases(&self, session_id: &Id) -> usize {
        revoke_session_leases_inner(session_id)
    }

    /// Sanitized credential-lease audit history for conversation exports and
    /// activity feeds: contains ONLY scoped references and outcomes, NEVER raw
    /// credential bytes.
    pub fn secret_lease_history(&self, session_id: &Id) -> Vec<Value> {
        lease_history_inner(session_id, Instant::now())
    }

    /// Redact any registered secrets for `session_id` — including short
    /// (`< 4` char) credentials using boundary-aware masking — from `text`.
    pub fn redact_text_for_session(&self, session_id: &Id, text: &str) -> String {
        let mut out = text.to_string();
        if let Some(live) = self.inner.live.get(session_id) {
            let secrets = live.lock().secrets.clone();
            for secret in &secrets {
                if !secret.is_empty() && out.contains(secret.as_str()) {
                    out = out.replace(secret.as_str(), SECRET_MASK);
                }
            }
        }
        let shorts = short_secrets().get(session_id).cloned().unwrap_or_default();
        for secret in &shorts {
            out = mask_secret_in_text(&out, secret);
        }
        out
    }
}

/// `owner`'s unanswered requests (no values exist here), so a reloaded
/// window shows its cards again.
pub fn pending_secret_requests(owner: &Id) -> Vec<Value> {
    pending()
        .iter()
        .filter(|(_, p)| &p.owner == owner && p.tx.is_some())
        .map(|(id, p)| {
            json!({
                "request_id": id,
                "session_id": p.session_id,
                "workspace_id": p.workspace_id,
                "prompt": p.prompt,
                "name": p.name,
                "purpose": p.purpose,
                "delivery": p.delivery.as_str(),
                "delivery_mode": p.delivery.as_str(),
            })
        })
        .collect()
}

/// Answer request `id` with `value` (`None` declines). Only its owner
/// (`user`), signed in as themselves (`real_user`), may; **NotFound** once
/// settled or for anyone else.
pub fn answer_secret_request(
    id: &Id,
    user: &Id,
    real_user: &Id,
    value: Option<String>,
) -> Result<()> {
    if value.as_ref().is_some_and(|v| v.len() > VALUE_MAX) {
        return Err(Error::Invalid("the secret is too long".into()));
    }
    let tx = pending()
        .get_mut(id)
        .filter(|p| &p.owner == user && real_user == user)
        .and_then(|p| p.tx.take())
        .ok_or_else(|| Error::NotFound("secret request".into()))?;
    let _ = tx.send(value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn purpose_scoped_handle_lease_withholds_secret_redeems_once_and_expires() {
        let now = Instant::now();
        let owner: Id = "user-alice".into();
        let sid: Id = "sess-handle-1".into();
        let ws: Id = "ws-1".into();
        let synthetic_secret = "syn_tok_super_secret_987654";

        let (lease_id, handle) = issue_secret_lease(
            owner,
            sid.clone(),
            ws,
            "publish_release".into(),
            Some("RELEASE_TOKEN".into()),
            synthetic_secret.into(),
            Duration::from_secs(120),
            1,
            now,
        );

        // Opaque handle never embeds secret bytes.
        assert!(handle.starts_with(SECRET_HANDLE_PREFIX));
        assert!(!handle.contains(synthetic_secret));

        // Audit history exposes only scoped handle + outcome, zero secret bytes.
        let history_before = lease_history_inner(&sid, now);
        let history_json = serde_json::to_string(&history_before).unwrap();
        assert!(history_json.contains(&handle));
        assert!(history_json.contains("publish_release"));
        assert!(history_json.contains("\"outcome\":\"issued\""));
        assert!(!history_json.contains(synthetic_secret));

        // Wrong session is refused without consuming the lease.
        let other_sid: Id = "sess-other".into();
        assert!(matches!(
            redeem_lease_at(&other_sid, &handle, "publish_release", now),
            Err(Error::Forbidden(_))
        ));

        // Wrong purpose is refused without consuming the lease.
        assert!(matches!(
            redeem_lease_at(&sid, &handle, "delete_database", now),
            Err(Error::Forbidden(_))
        ));

        // Approved purpose redeems once and immediately expires the handle.
        let redeemed = redeem_lease_at(&sid, &handle, "publish_release", now).unwrap();
        assert_eq!(redeemed, synthetic_secret);

        // Second redemption fails because single-use lease expired after use.
        assert!(matches!(
            redeem_lease_at(&sid, &handle, "publish_release", now),
            Err(Error::NotFound(_))
        ));

        // Audit history records `redeemed_and_expired`, still zero secret bytes.
        let history_after = lease_history_inner(&sid, now);
        let entry = history_after
            .iter()
            .find(|v| v["lease_id"] == lease_id)
            .expect("audit entry present");
        assert_eq!(entry["outcome"], "redeemed_and_expired");
        assert_eq!(entry["uses"], 1);
        assert_eq!(entry["active"], false);
        assert!(!serde_json::to_string(&history_after)
            .unwrap()
            .contains(synthetic_secret));
    }

    #[test]
    fn ttl_expiry_and_explicit_revocation_invalidate_leases() {
        let now = Instant::now();
        let sid: Id = "sess-ttl-1".into();

        let (_id1, h1) = issue_secret_lease(
            "u1".into(),
            sid.clone(),
            "ws1".into(),
            "http_call".into(),
            None,
            "secret-ttl-val".into(),
            Duration::from_secs(30),
            2,
            now,
        );
        // Past TTL => expired.
        let later = now + Duration::from_secs(31);
        assert!(matches!(
            redeem_lease_at(&sid, &h1, "http_call", later),
            Err(Error::NotFound(_)) | Err(Error::Invalid(_))
        ));

        let (id2, h2) = issue_secret_lease(
            "u1".into(),
            sid.clone(),
            "ws1".into(),
            "git_push".into(),
            None,
            "secret-revoke-val".into(),
            Duration::from_secs(300),
            2,
            later,
        );
        assert!(revoke_lease_inner(&sid, &h2).unwrap());
        assert!(matches!(
            redeem_lease_at(&sid, &h2, "git_push", later),
            Err(Error::NotFound(_))
        ));
        let hist = lease_history_inner(&sid, later);
        let revoked_entry = hist.iter().find(|v| v["lease_id"] == id2).unwrap();
        assert_eq!(revoked_entry["outcome"], "revoked");
        assert_eq!(revoked_entry["active"], false);
    }

    #[test]
    fn short_secrets_under_four_chars_are_masked_without_mangling_prose() {
        // Purely alphabetic 3-char secret masks at word boundaries only.
        assert_eq!(
            mask_secret_in_text("use pin in spinning alpine (code=pin)", "pin"),
            "use •••••• in spinning alpine (code=••••••)"
        );
        // 2-char numeric PIN masks cleanly.
        assert_eq!(
            mask_secret_in_text("PIN: 42 (not 420)", "42"),
            "PIN: •••••• (not 420)"
        );
        // 3-char mixed symbol secret masks cleanly.
        assert_eq!(
            mask_secret_in_text("token=9!x done", "9!x"),
            "token=•••••• done"
        );
        // Live-event patterns cover short PINs directly and named env/header forms.
        let pin_patterns = short_secret_event_patterns("42", Some("PIN"));
        assert!(pin_patterns.contains(&"42".to_string()));
        assert!(pin_patterns.contains(&"PIN=42".to_string()));
        assert!(pin_patterns.contains(&"Bearer 42".to_string()));

        let alpha_patterns = short_secret_event_patterns("abc", Some("KEY"));
        assert!(!alpha_patterns.contains(&"abc".to_string()));
        assert!(alpha_patterns.contains(&"KEY=abc".to_string()));
        assert!(alpha_patterns.contains(&"\"abc\"".to_string()));
    }

    #[test]
    fn delivery_mode_defaults_to_handle_when_purpose_present_and_keeps_legacy_value_compat() {
        assert_eq!(
            parse_delivery_mode(&json!({"prompt": "token"}), false).unwrap(),
            DeliveryMode::Value
        );
        assert_eq!(
            parse_delivery_mode(&json!({"prompt": "token", "purpose": "deploy"}), true).unwrap(),
            DeliveryMode::Handle
        );
        assert_eq!(
            parse_delivery_mode(&json!({"prompt": "token", "mode": "handle"}), false).unwrap(),
            DeliveryMode::Handle
        );
        assert!(
            matches!(
                parse_delivery_mode(
                    &json!({"prompt": "token", "purpose": "deploy", "delivery": "value"}),
                    true
                ),
                Err(Error::Invalid(_))
            ),
            "purpose-scoped secret requests must reject raw value mode"
        );
        assert!(parse_delivery_mode(&json!({"mode": "invalid"}), false).is_err());
    }
}
